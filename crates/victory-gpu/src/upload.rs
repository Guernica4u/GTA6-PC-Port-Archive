//! Memory `allocate_upload` (`list.rs`) hands out: the title's CPU writes
//! it and its shaders read it at the same address (the structure builder's
//! instance descriptions lie there).
//!
//! The console's GPU addresses have 40 bits, and a translated shader that
//! reads by address has no more (`victory_shader`'s `Lower::memory`): memory
//! from the process heap lies above 2^40 and was read at another address, as
//! zeros. So this memory is taken in blocks of 64 KiB out of arenas in
//! [4 GiB, 2^37), as upstream VIctory 0f637570 and 6d021fe3 place it (there
//! an allocation of its own each). An arena is a title buffer to the host
//! copies ([`crate::shadow`]) and lives as long as the process: the directory
//! of memory by address ([`crate::memory`]) keeps the copy it found at an
//! address for good, so the same addresses must stay the same copy.
//! `VICTORY_UPLOAD_LOW=0`: from the process heap, as before.
//!
//! With `VICTORY_UPLOAD_AHEAD_ARENAS` (on by default; `0`/`off` disables)
//! the next arena is made by `crate::ahead`'s parked thread when the arena
//! placed in is three quarters used, not by the title thread that needs it:
//! the reservation ([`reserve`]) and its registration in `crate::shadow` (the
//! copy of a title buffer to find its bytes by address) then happen off the
//! critical path, as larpcity/larp #3662 does for its upload arenas. One
//! arena of [`ARENA`] is made ahead at most; a request too big for it is
//! cut from an arena made inline, as before.

use std::sync::{Mutex, OnceLock};

/// What blocks are cut on: a page of the directory of memory by address.
const BLOCK: usize = 64 << 10;
/// An arena's size, if one request does not need more.
const ARENA: usize = 4 << 20;
/// An arena's blocks, and so the most one made ahead holds.
const ARENA_BLOCKS: usize = ARENA / BLOCK;

struct Arena {
    at: usize,
    /// Per block whether it is handed out.
    taken: Vec<bool>,
    /// Blocks handed out in it (of `taken.len()`): for the ask for the next
    /// when it is three quarters used.
    used: usize,
}

static ARENAS: Mutex<Vec<Arena>> = Mutex::new(Vec::new());

/// The arena made ahead (`crate::ahead`'s `Job::Arena`), for the `Upload::new`
/// that finds no room: reserved and registered by the parked thread, taken
/// here. `None`: none was made (its thread is off, or nothing was asked for
/// yet), and an arena is reserved inline as before.
static NEXT: Mutex<Option<Arena>> = Mutex::new(None);

/// Whether an arena made ahead is taken: one is there and it holds `blocks`.
fn take_ahead_from(next: &mut Option<Arena>, blocks: usize) -> Option<Arena> {
    let fits = next.as_ref().is_some_and(|a| a.taken.len() >= blocks);
    if fits { next.take() } else { None }
}

fn take_ahead(blocks: usize) -> Option<Arena> {
    let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    take_ahead_from(&mut next, blocks)
}

/// Whether an arena with `used` of `blocks` handed out is three quarters used:
/// time to have the next one made (`crate::ahead`).
fn nearly_full(used: usize, blocks: usize) -> bool {
    used * 4 > blocks * 3
}

/// Asks `crate::ahead`'s thread for the next arena (no lock is taken by the
/// ask: `want` may be called under any lock of the layer's).
fn ask_ahead() {
    if crate::ahead::flags::upload_arenas_ahead() {
        crate::ahead::want(crate::ahead::Job::Arena);
    }
}

/// `crate::ahead`'s `Job::Arena`: an arena, made and registered ahead, put in
/// [`NEXT`] if one is still wanted and the host has the memory to spare. It
/// never hands out blocks: the [`Upload::new`] that finds no room does.
pub(crate) fn make_ahead() -> crate::ahead::Step {
    use crate::ahead::Step;
    use crate::ahead::counter::{ARENA_AHEAD, ARENA_SURPLUS};
    if !crate::ahead::flags::upload_arenas_ahead() || !low() {
        return Step::Done;
    }
    if NEXT.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return Step::Done;
    }
    // The same floor the inline path leaves to the host: under pressure the
    // memory is made where it is needed, and let go with the request.
    if !crate::ahead::may_make() {
        return Step::Later;
    }
    let Some(at) = reserve(ARENA) else { return Step::Failed };
    crate::shadow::register(at, at as u64, ARENA as u64);
    tracing::info!(
        at = format_args!("{at:#x}"),
        bytes = ARENA,
        "memory for lists' uploads, where shaders reach it (made ahead)"
    );
    let surplus = NEXT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(Arena { at, taken: vec![false; ARENA_BLOCKS], used: 0 });
    match surplus {
        None => crate::ahead::count(ARENA_AHEAD),
        Some(mut surplus) => {
            // (Only this thread makes arenas ahead and none is put back: a
            // second one is a race's leftover. It is kept usable, not leaked.)
            surplus.used = 0;
            ARENAS.lock().unwrap_or_else(|e| e.into_inner()).push(surplus);
            crate::ahead::count(ARENA_SURPLUS);
        }
    }
    Step::Done
}

/// Upload memory of one request, zeroed, given back when dropped.
pub(crate) struct Upload(Kind);

enum Kind {
    /// Address, bytes.
    Low(usize, usize),
    Heap(Vec<u8>),
}

fn low() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_LOW").is_none_or(|v| v != "0"))
}

/// The first place of `n` free blocks side by side.
fn gap(taken: &[bool], n: usize) -> Option<usize> {
    let mut free = 0;
    for (i, &t) in taken.iter().enumerate() {
        free = if t { 0 } else { free + 1 };
        if free == n {
            return Some(i + 1 - n);
        }
    }
    None
}

/// Fresh zeroed memory in [4 GiB, 2^37) (where the directory of memory by
/// address reaches, `MEMORY_PAGES`), write-watched as the title's own
/// pools are (copies then take only written pages).
pub(crate) fn reserve(len: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        MEM_ADDRESS_REQUIREMENTS, MEM_COMMIT, MEM_EXTENDED_PARAMETER, MEM_RESERVE, MemExtendedParameterAddressRequirements,
        PAGE_READWRITE, VirtualAlloc2,
    };
    const MEM_WRITE_WATCH: u32 = 0x20_0000;
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: (1usize << 32) as *mut _,
        HighestEndingAddress: ((1usize << 37) - 1) as *mut _,
        Alignment: 0,
    };
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // SAFETY: a fresh allocation; the parameter points at `requirements`,
    // which outlives the call.
    let at = unsafe {
        VirtualAlloc2(
            std::ptr::null_mut(),
            std::ptr::null(),
            len,
            MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
            PAGE_READWRITE,
            &mut parameter,
            1,
        )
    } as usize;
    (at != 0).then_some(at)
}

impl Upload {
    pub(crate) fn new(len: usize) -> Option<Upload> {
        if !low() {
            return Some(Upload(Kind::Heap(vec![0; len])));
        }
        let n = len.max(1).div_ceil(BLOCK);
        let mut arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
        let found = arenas.iter().enumerate().find_map(|(a, arena)| Some((a, gap(&arena.taken, n)?)));
        let (a, first) = match found {
            Some(place) => place,
            None => {
                let blocks = n.max(ARENA_BLOCKS);
                // The arena made ahead, if the parked thread made one this big
                // (taken under the arenas' lock; the ask for the next is made
                // after it is let go: asking takes no lock).
                match take_ahead(blocks) {
                    Some(arena) => {
                        crate::ahead::count(crate::ahead::counter::ARENA_TAKEN);
                        arenas.push(arena);
                    }
                    None => {
                        let at = reserve(blocks * BLOCK)?;
                        crate::shadow::register(at, at as u64, (blocks * BLOCK) as u64);
                        tracing::info!(
                            at = format_args!("{at:#x}"),
                            bytes = blocks * BLOCK,
                            "memory for lists' uploads, where shaders reach it by address"
                        );
                        crate::ahead::count(crate::ahead::counter::ARENA_INLINE);
                        // A miss: nothing was ahead for it, so ask now (the
                        // caller is waiting; the ask takes no lock).
                        crate::ahead::want_now(crate::ahead::Job::Arena);
                        arenas.push(Arena { at, taken: vec![false; blocks], used: 0 });
                    }
                }
                (arenas.len() - 1, 0)
            }
        };
        let arena = &mut arenas[a];
        arena.taken[first..first + n].fill(true);
        arena.used += n;
        let at = arena.at + first * BLOCK;
        let full = nearly_full(arena.used, arena.taken.len());
        drop(arenas);
        if full {
            ask_ahead();
        }
        // SAFETY: the blocks are the arena's and nobody else's now.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, len) };
        Some(Upload(Kind::Low(at, len)))
    }

    pub(crate) fn start(&mut self) -> *mut u8 {
        match &mut self.0 {
            Kind::Low(at, _) => *at as *mut u8,
            Kind::Heap(block) => block.as_mut_ptr(),
        }
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let Kind::Low(at, len) = self.0 else { return };
        let mut arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arena) = arenas.iter_mut().find(|a| (a.at..a.at + a.taken.len() * BLOCK).contains(&at)) {
            let first = (at - arena.at) / BLOCK;
            let n = len.max(1).div_ceil(BLOCK);
            arena.taken[first..first + n].fill(false);
            arena.used -= n;
        }
    }
}

/// The block handed out that holds `address`: its start and bytes (whole
/// [`BLOCK`]s).
pub(crate) fn block(address: usize) -> Option<(usize, usize)> {
    let arenas = ARENAS.lock().unwrap_or_else(|e| e.into_inner());
    let arena = arenas.iter().find(|a| (a.at..a.at + a.taken.len() * BLOCK).contains(&address))?;
    let first = (address - arena.at) / BLOCK;
    let n = arena.taken[first..].iter().take_while(|t| **t).count();
    (n > 0).then_some((arena.at + first * BLOCK, n * BLOCK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_lie_below_40_bits_and_are_used_again_zeroed() {
        let mut a = Upload::new(100).unwrap();
        let mut b = Upload::new(BLOCK + 1).unwrap();
        let (pa, pb) = (a.start(), b.start());
        assert!((pa as usize) >= 1 << 32 && (pb as usize) + 2 * BLOCK <= 1 << 40);
        assert!((pa as usize).is_multiple_of(BLOCK) && pa != pb);
        // SAFETY: 100 bytes were handed out.
        unsafe { pa.write_bytes(0xab, 100) };
        drop(a);
        // The lowest free place (another test may have taken it meanwhile;
        // zeroed either way).
        let mut c = Upload::new(100).unwrap();
        // SAFETY: as above.
        assert!(unsafe { std::slice::from_raw_parts(c.start(), 100) }.iter().all(|&x| x == 0));
        // More than an arena.
        let mut d = Upload::new(ARENA + 1).unwrap();
        // SAFETY: the bytes were handed out.
        unsafe { d.start().add(ARENA).write(1) };
        drop(b);
    }

    #[test]
    fn a_gap_is_blocks_side_by_side() {
        assert_eq!(gap(&[true, false, true, false, false, true], 1), Some(1));
        assert_eq!(gap(&[true, false, true, false, false, true], 2), Some(3));
        assert_eq!(gap(&[true, false, true, false, false, true], 3), None);
    }

    /// The arena made ahead is taken for a request it holds, whole or in part,
    /// and kept for a later, smaller one when the request is bigger.
    #[test]
    fn an_arena_made_ahead_is_taken_only_when_it_holds_the_request() {
        let ahead = || Arena { at: 1 << 34, taken: vec![false; ARENA_BLOCKS], used: 0 };
        // The whole arena, one block of it, and a request just under it: taken.
        for blocks in [1, ARENA_BLOCKS - 1, ARENA_BLOCKS] {
            let mut next = Some(ahead());
            assert_eq!(take_ahead_from(&mut next, blocks).map(|a| a.at), Some(1 << 34), "{blocks} blocks");
            assert!(next.is_none());
        }
        // Bigger than it: kept for a smaller one.
        let mut next = Some(ahead());
        assert!(take_ahead_from(&mut next, ARENA_BLOCKS + 1).is_none());
        assert!(next.is_some());
        // None was made: nothing is taken.
        let mut none: Option<Arena> = None;
        assert!(take_ahead_from(&mut none, 1).is_none());
    }

    /// The next arena is asked for once the one placed in is three quarters
    /// used, and not before: the ask happens while there is still room.
    #[test]
    fn the_next_arena_is_asked_for_when_three_quarters_used() {
        assert!(!nearly_full(0, ARENA_BLOCKS));
        assert!(!nearly_full(ARENA_BLOCKS * 3 / 4, ARENA_BLOCKS));
        assert!(nearly_full(ARENA_BLOCKS * 3 / 4 + 1, ARENA_BLOCKS));
        assert!(nearly_full(ARENA_BLOCKS, ARENA_BLOCKS));
    }

    /// The blocks an arena hands out are given back when their upload goes, and
    /// cut again from the same arena (reuse: no reservation is made for them).
    #[test]
    fn an_arena_reuses_the_blocks_a_request_gave_back() {
        // An arena's `taken` bookkeeping, without a reservation: a request of
        // two blocks from the front, then handed back.
        let mut taken = vec![false; ARENA_BLOCKS];
        let first = gap(&taken, 2).unwrap();
        taken[first..first + 2].fill(true);
        // Two blocks find no room side by side in the rest of it.
        assert_eq!(gap(&taken, ARENA_BLOCKS), None);
        // Given back, the same place is cut again.
        taken[first..first + 2].fill(false);
        assert_eq!(gap(&taken, 2), Some(first));
    }
}
