//! What goes up to copies in the card's memory goes up as it was when its
//! submission was prepared (`VICTORY_SEND_OWN`, on by default; `0`: as
//! before).
//!
//! The sends were copies out of the copies' CPU sides, which the card makes
//! when it comes to the submission. By then later submissions are prepared
//! (two frames of them with `VICTORY_RELAY`), and their refreshes have
//! written the same CPU sides: the earlier submission's shaders then read a
//! later one's bytes. For what the title's CPU writes that is as on the
//! console (it does not write what the card still reads). But the title's
//! own buffer copies are commands in its lists, and those are done by us
//! when a submission is prepared: "a value to a buffer, a draw that reads
//! it" in one submission and the same with another value in the next is
//! ordinary, and both draws read the second value.
//!
//! So each submission's bytes are taken out of the CPU sides into memory of
//! the submission's own when they are taken from the dirty lists, and the
//! card copies them from there. Runs of a few words, which a refresh that
//! sends only what changed makes many of, go as pairs of offset and value,
//! stored by one dispatch per copy; the others as a copy each.
//!
//! A zero-staging direct window (`VICTORY_CARD_DIRECT=1`;
//! `crate::shadow::DirectWindow`) has no CPU side at all: its dirty ranges
//! are read out of title memory here, through the same title-memory read path
//! a refresh uses (`host::copy_mapped`), so a page the title has let go of
//! reads as zero rather than being used after it is freed. The card side is
//! brought up the same way — the submission's memory takes the bytes, and the
//! card copies them from it (`Own::record`) — so everything downstream of the
//! taking does not know the difference.

use super::*;
use crate::shadow::Shadow;

pub(super) const fn own() -> bool {
    true
}

/// Runs up to this many bytes go as pairs.
const SHORT: usize = 256;

/// Whether a run of `len` bytes at offset `at` of a copy goes as pairs.
fn short(at: usize, len: usize) -> bool {
    len <= SHORT && at.is_multiple_of(4) && len.is_multiple_of(4)
}

/// Whether a run of `len` bytes at offset `at` of a copy in the card's memory
/// is no copy command of its own, but pairs of one dispatch.
pub(crate) fn goes_as_words(at: usize, len: usize) -> bool {
    short(at, len)
}

/// Title bytes merged under flights' writes (`Shadow::merge_under_writes`) go
/// in by whole words so they dispatch as pairs instead of single-byte copies.
pub(crate) const fn words_under() -> bool {
    true
}

const SCATTER: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), UAV(u0)"
cbuffer Part : register(b0) { uint at; uint count; };
ByteAddressBuffer pairs : register(t0);
RWByteAddressBuffer card : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    uint2 p = pairs.Load2(at + id.x * 8u);
    card.Store(p.x, p.y);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn pass(host: &Host) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let code = compile(SCATTER, windows::core::s!("main"), windows::core::s!("cs_5_1")).ok()?;
        // SAFETY: the code lives through the calls; the root signature is
        // inside it.
        unsafe {
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &code).ok()?;
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .ok()?;
            name(&pso, || "victory: changed words sent to the card".into());
            Some(Pass { root, pso })
        }
    })
    .as_ref()
}

/// Memory a submission's sends come from, mapped.
pub(super) struct Memory {
    buffer: ID3D12Resource,
    data: usize,
    size: u64,
    /// When its submission came back (`crate::host::now_ms`).
    used: u64,
}

// SAFETY: a D3D12 object (free-threaded) and its mapping, with one owner.
unsafe impl Send for Memory {}

/// What submissions that have run gave back.
static SPARE: Mutex<Vec<Memory>> = Mutex::new(Vec::new());

/// At most this much is kept (of the card's memory, with [`on_card`]).
fn kept() -> u64 {
    if on_card() { 256 << 20 } else { 768 << 20 }
}

/// Whether the memory lies in the card's memory, written by the CPU through
/// the bus (`VICTORY_SEND_BAR=1`): the copies on the card's drawing queue, which
/// nothing overlaps, then cross no bus. In a captured frame they took 5.4 ms of
/// the card's 30 (342 copies), and take 0.4 this way; but filling it takes the
/// submitting thread 8-9 ms a frame instead of 3 (73-93 MB, run card-3 against
/// card-1), so it is a loss while the card waits for that thread: off by
/// default.
fn on_card() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_BAR").is_some_and(|v| v == "1"))
}

fn memory(host: &Host, size: u64) -> Option<Memory> {
    {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        let fit = spare.iter().enumerate().filter(|(_, m)| m.size >= size).min_by_key(|(_, m)| m.size).map(|(i, _)| i);
        if let Some(i) = fit {
            return Some(spare.swap_remove(i));
        }
    }
    // By doubles, so that the next of about this size finds it: what
    // submissions send differs from frame to frame.
    let size = size.max(8 << 20).next_power_of_two();
    let mapped = if on_card() { host.mapped_card_buffer(size, false) } else { None };
    let (buffer, data) = match mapped {
        Some(made) => made,
        None => host.upload_buffer(size)?,
    };
    name(&buffer, || "bytes a submission sends up".into());
    Some(Memory {
        buffer,
        data: data as usize,
        size,
        used: 0,
    })
}

/// The submission has run.
pub(super) fn give_back(mut memory: Memory) {
    memory.used = super::now_ms();
    let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
    spare.push(memory);
    spare.sort_by_key(|m| std::cmp::Reverse(m.size));
    while spare.iter().map(|m| m.size).sum::<u64>() > kept() {
        spare.remove(0);
    }
}

/// Lets go of memory no submission used for a while, past 64 MB of it
/// (`crate::vram::trim_idle`): a submission that sends more than 256 MB leaves
/// a buffer of 512 MB behind, kept for the run before.
pub(super) fn trim() {
    let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
    let now = super::now_ms();
    let things: Vec<(u64, u64)> = spare.iter().map(|m| (m.size, now.saturating_sub(m.used))).collect();
    let mut go = crate::vram::idle_beyond(&things, 64 << 20);
    go.sort_unstable_by_key(|&i| std::cmp::Reverse(i));
    for i in go {
        // (Not in use: its submission ran.)
        let gone = spare.remove(i);
        crate::vram::TRIMMED[usize::from(!on_card())].fetch_add(gone.size, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Since the last frame-rate line: bytes copied, runs copied, words stored,
/// microseconds of taking them out of the CPU sides.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Since the last frame-rate line, for the zero-staging direct windows
/// (`VICTORY_CARD_DIRECT=1`, no CPU side): bytes read out of title memory,
/// runs and word scatters they went in as, bytes of pages title memory did
/// not have (they read as zeros, as any copy's source does), and bytes a send
/// could not take and put back for the next one
/// (`Host::card_before`). The reads go through the same title-memory path a
/// refresh uses (`host::copy_mapped`), which the prefetch work (`#329`) reads
/// through too.
pub(super) static DIRECT_STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// One copy's sends: ranges copied (offset in the copy, in the memory,
/// bytes), and its pairs (where in the memory, how many).
struct Copy {
    runs: Vec<(usize, u64, usize)>,
    pairs: (u64, u32),
}

/// Where a submission's bytes are taken to.
pub(super) struct Own {
    memory: Memory,
    copies: Vec<Copy>,
    /// Bytes of memory used.
    used: u64,
}

/// Runs whose pairs are one piece of work.
const RUNS_AT_A_TIME: usize = 4096;

/// Takes what `dirty` sends up: out of the CPU sides of the copies in the
/// card's memory, or — for a zero-staging direct window, which has no CPU
/// side — out of title memory itself, through the read path the refreshes use
/// (`host::copy_mapped`; what a page does not have reads as zero, as any
/// copy's source does).
pub(super) fn take(host: &Host, dirty: &[(std::sync::Arc<Shadow>, Vec<(usize, usize)>)]) -> Option<Own> {
    let began = std::time::Instant::now();
    pass(host)?;
    // Runs of whole words of the copy: only those are pairs. (A byte beside
    // them in a word may be the card's.)
    let short = |&(a, b): &(usize, usize)| short(a, b - a);
    let mut at = 0u64;
    let mut copies = Vec::with_capacity(dirty.len());
    for (_, ranges) in dirty {
        let mut runs = Vec::new();
        for &(a, b) in ranges.iter().filter(|r| !short(r)) {
            runs.push((a, at, b - a));
            at += ((b - a) as u64).next_multiple_of(16);
        }
        let words: usize = ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
        copies.push(Copy { runs, pairs: (at, words as u32) });
        at += (words as u64 * 8).next_multiple_of(16);
    }
    if at == 0 {
        return None;
    }
    let memory = memory(host, at)?;
    let mut moves: Vec<(usize, usize, usize)> = Vec::new();
    let mut direct_moves: Vec<(usize, usize, usize)> = Vec::new();
    let mut work: Vec<(usize, bool, &[(usize, usize)], usize)> = Vec::new();
    for ((shadow, ranges), copy) in dirty.iter().zip(&copies) {
        let (from, direct) = shadow.send_source();
        if direct {
            direct_moves.extend(copy.runs.iter().map(|&(a, to, n)| (from + a, memory.data + to as usize, n)));
        } else {
            moves.extend(copy.runs.iter().map(|&(a, to, n)| (from + a, memory.data + to as usize, n)));
        }
        // (80,000 runs of some words a frame: in pieces of work.)
        let mut to = memory.data + copy.pairs.0 as usize;
        for ranges in ranges.chunks(RUNS_AT_A_TIME) {
            let words: usize = ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) / 4).sum();
            if words > 0 {
                work.push((from, direct, ranges, to));
                to += words * 8;
            }
        }
    }
    let one = |i: usize| {
        let (from, direct, ranges, to) = work[i];
        let mut to = to as *mut [u32; 2];
        if direct {
            // Title memory read a little at a time, into a buffer of this
            // thread's, then the words: the same bytes the refresh would have
            // copied into a CPU side, read only for the ones that changed.
            let mut scratch = [0u8; SHORT];
            for &(a, b) in ranges.iter().filter(|r| short(r)) {
                let len = b - a;
                crate::host::copy_mapped(scratch.as_mut_ptr(), (from + a) as *const u8, len, false);
                for (k, chunk) in scratch[..len].chunks_exact(4).enumerate() {
                    let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    // SAFETY: inside `memory`, room reserved for every pair
                    // (`Copy::pairs`), a piece of work's behind the last one's.
                    unsafe {
                        to.write([(a + k * 4) as u32, word]);
                        to = to.add(1);
                    }
                }
            }
        } else {
            for &(a, b) in ranges.iter().filter(|r| short(r)) {
                for offset in (a..b).step_by(4) {
                    // SAFETY: inside the copy's mapping (its CPU side, which
                    // the thread that asked, and waits, alone writes in these
                    // ranges) and inside the memory, which has room for every
                    // pair, a piece of work's behind the last one's.
                    unsafe {
                        let word = ((from + offset) as *const u32).read_unaligned();
                        to.write([offset as u32, word]);
                        to = to.add(1);
                    }
                }
            }
        }
    };
    crate::land::each_under(work.len(), &one);
    let direct_words: u64 = work
        .iter()
        .filter(|w| w.1)
        .map(|(_, _, ranges, _)| ranges.iter().filter(|r| short(r)).map(|r| (r.1 - r.0) as u64).sum::<u64>())
        .sum();
    let direct_bytes: u64 = direct_moves.iter().map(|m| m.2 as u64).sum();
    let direct_runs = direct_moves.len() as u64 + u64::from(direct_words > 0);
    let (moved, read_back) = (direct_bytes + direct_words, read_direct(direct_moves));
    STATS[0].fetch_add(moves.iter().map(|m| m.2 as u64).sum::<u64>() + moved, Ordering::Relaxed);
    STATS[1].fetch_add(moves.len() as u64 + direct_runs, Ordering::Relaxed);
    STATS[2].fetch_add(copies.iter().map(|c| u64::from(c.pairs.1)).sum(), Ordering::Relaxed);
    STATS[3].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    if moved > 0 {
        DIRECT_STATS[0].fetch_add(moved, Ordering::Relaxed);
        DIRECT_STATS[1].fetch_add(direct_runs, Ordering::Relaxed);
        DIRECT_STATS[2].fetch_add(read_back, Ordering::Relaxed);
    }
    crate::shadow::copy_all(moves);
    Some(Own { memory, copies, used: at })
}

/// Reads what a submission's sends take out of title memory itself, for its
/// zero-staging direct windows: `(title address, memory, bytes)`. Long runs
/// are read in pieces on several threads, as the refreshes read title memory
/// (`land::each_under`). Returns the bytes of pages title memory did not have
/// (they read as zeros, as any copy's source does). The read is the same
/// `host::copy_mapped` path a refresh of title memory takes (and that the
/// prefetch work, `#329`, reads through): nothing holds a title pointer
/// between a refresh and the send, so a window the title has since let go of
/// reads as zeros rather than being used after it is freed.
fn read_direct(moves: Vec<(usize, usize, usize)>) -> u64 {
    const CHUNK: usize = 64 << 10;
    if moves.is_empty() {
        return 0;
    }
    let mut parts: Vec<(usize, usize, usize)> = Vec::with_capacity(moves.len() + 1);
    for (src, dst, len) in moves {
        let mut off = 0;
        while off < len {
            let n = (len - off).min(CHUNK);
            parts.push((src + off, dst + off, n));
            off += n;
        }
    }
    if parts.len() == 1 {
        let (src, dst, n) = parts[0];
        return u64::from(!crate::host::copy_mapped(dst as *mut u8, src as *const u8, n, false)) * n as u64;
    }
    let missing = std::sync::atomic::AtomicU64::new(0);
    crate::land::each_under(parts.len(), &|i| {
        let (src, dst, n) = parts[i];
        if !crate::host::copy_mapped(dst as *mut u8, src as *const u8, n, false) {
            missing.fetch_add(n as u64, Ordering::Relaxed);
        }
    });
    missing.load(Ordering::Relaxed)
}

impl Own {
    /// Records the sends into `list`; the copies that `looked` says are in
    /// `COPY_DEST`, the others in the common state. Those with a "before" are
    /// left readable by compute shaders.
    ///
    /// # Safety
    /// An open list of ours, whose compute state is set anew behind this.
    pub(super) unsafe fn record(
        &self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        dirty: &[(std::sync::Arc<Shadow>, Vec<(usize, usize)>)],
        looked: impl Fn(&Shadow) -> bool,
        from: Option<&ID3D12Resource>,
    ) {
        // (With `crate::host::upq`: a copy of the memory in the card's.)
        let source = from.unwrap_or(&self.memory.buffer);
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let dest = D3D12_RESOURCE_STATE_COPY_DEST;
        // Multiple chunks of a reserved arena share one underlying `ID3D12Resource`,
        // so track transitions per unique resource pointer to avoid duplicate barriers.
        let mut by_buf: Vec<(*mut std::ffi::c_void, &ID3D12Resource, bool, bool, bool)> = Vec::new();
        for ((shadow, _), copy) in dirty.iter().zip(&self.copies) {
            let card_off = shadow.card_offset();
            for &(a, from, n) in &copy.runs {
                // SAFETY: the caller's; live buffers, ranges inside them.
                unsafe { list.CopyBufferRegion(&shadow.buffer, card_off + a as u64, source, from, n as u64) };
            }
            let has_dest = looked(shadow) || !copy.runs.is_empty();
            let has_pairs = copy.pairs.1 > 0;
            let hashed = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some())
                && (!copy.runs.is_empty() || has_pairs);
            let raw = shadow.buffer.as_raw();
            if let Some(entry) = by_buf.iter_mut().find(|e| e.0 == raw) {
                entry.2 |= has_dest;
                entry.3 |= has_pairs;
                entry.4 |= hashed;
            } else {
                by_buf.push((raw, &shadow.buffer, has_dest, has_pairs, hashed));
            }
        }
        let (mut first, mut last) = (Vec::new(), Vec::new());
        for &(_, buffer, has_dest, has_pairs, hashed) in &by_buf {
            let mut state = has_dest.then_some(dest);
            if has_pairs {
                if let Some(was) = state {
                    first.push(transition(buffer, was, write));
                }
                state = Some(write);
            }
            if let Some(was) = state
                && (hashed || has_pairs)
            {
                last.push(transition(buffer, was, read));
            }
        }
        // SAFETY: the caller's; live objects.
        unsafe {
            if !first.is_empty() {
                list.ResourceBarrier(&first);
            }
            if let Some(pass) = pass(host)
                && self.copies.iter().any(|c| c.pairs.1 > 0)
            {
                list.SetComputeRootSignature(&pass.root);
                list.SetPipelineState(&pass.pso);
                list.SetComputeRootShaderResourceView(1, source.GetGPUVirtualAddress());
                for ((shadow, _), copy) in dirty.iter().zip(&self.copies).filter(|(_, c)| c.pairs.1 > 0) {
                    list.SetComputeRootUnorderedAccessView(2, shadow.buffer.GetGPUVirtualAddress() + shadow.card_offset());
                    const MOST: u32 = 64 * D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
                    let (at, words) = copy.pairs;
                    let mut done = 0;
                    while done < words {
                        let n = (words - done).min(MOST);
                        let constants = [at as u32 + done * 8, n];
                        list.SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
                        list.Dispatch(n.div_ceil(64), 1, 1);
                        done += n;
                    }
                }
            }
            if !last.is_empty() {
                list.ResourceBarrier(&last);
            }
        }
    }

    /// The memory and the bytes of it used.
    pub(super) fn source(&self) -> (&ID3D12Resource, u64) {
        (&self.memory.buffer, self.used)
    }

    /// The memory, to be kept until the submission has run.
    pub(super) fn memory(self) -> Memory {
        self.memory
    }
}
