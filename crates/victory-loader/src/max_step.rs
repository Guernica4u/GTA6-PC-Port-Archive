//! The title's longest simulation step (`VICTORY_MAX_STEP_MS`, 250 ms by
//! default; `off` leaves the title's own).
//!
//! The title takes each timer step as at most 1/15 s (`+0x2226040` and the
//! second step function at `+0x2226830`): below 15 frames a second it runs
//! slower than real time (at 12 fps, at 80 % of its speed), and with frame
//! generation a base rate under 15 is common. The clamp is two `vmovss` loads
//! of the constant at `+0x6159ec0` (1/15 s); both displacements are pointed at
//! an unused constant slot (`+0x6159ec8`, two zero floats nothing refers to)
//! where the longest step asked for is written instead. Frames longer than it,
//! such as loading hitches, still slow the program down rather than jump it
//! ahead. The stock bytes of both loads and of the slot are compared before
//! anything is written; a site whose bytes differ is left alone (another build
//! of the title).
//!
//! Title build: game_scarlett_master.exe 1.0.2.1 (image offsets).

/// The longest step when nothing asks for another, in milliseconds.
pub const DEFAULT_MS: f32 = 250.0;
/// The shortest and longest accepted (`67` keeps 15 fps games at full speed;
/// `1000` is a second).
pub const MIN_MS: f32 = 67.0;
pub const MAX_MS: f32 = 1000.0;

/// One load of the 1/15 s constant: where the `vmovss` starts (`at`), what its
/// eight bytes are, and where its RIP displacement sits.
struct Load {
    at: usize,
    bytes: &'static [u8; 8],
    disp_at: usize,
}

/// The two loads inside the step functions.
const LOADS: [Load; 2] = [
    // +0x2226045: vmovss xmm3, [rip+0x3f33e73] (1/15 s), then vminss with it.
    Load {
        at: 0x2226045,
        bytes: &[0xc5, 0xfa, 0x10, 0x1d, 0x73, 0x3e, 0xf3, 0x03],
        disp_at: 0x2226049,
    },
    // +0x2226833: vmovss xmm0, [rip+0x3f33685] (1/15 s), then vminss with it.
    Load {
        at: 0x2226833,
        bytes: &[0xc5, 0xfa, 0x10, 0x05, 0x85, 0x36, 0xf3, 0x03],
        disp_at: 0x2226837,
    },
];

/// The unused constant slot both loads are pointed at.
const SLOT: usize = 0x6159ec8;
/// Its bytes as the title has them (two zero floats).
const SLOT_STOCK: [u8; 8] = [0; 8];

/// The longest step asked for, in milliseconds: `VICTORY_MAX_STEP_MS` from 67
/// to 1000, 250 without it; `off` (or `0`) keeps the title's own 1/15 s.
pub fn asked_ms() -> Option<f32> {
    let Ok(spec) = std::env::var("VICTORY_MAX_STEP_MS") else {
        return Some(DEFAULT_MS);
    };
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("off") || spec == "0" {
        return None;
    }
    match spec.parse::<f32>() {
        Ok(ms) if ms.is_finite() && (MIN_MS..=MAX_MS).contains(&ms) => Some(ms),
        _ => {
            eprintln!(
                "VIctory: VICTORY_MAX_STEP_MS={spec}: expected milliseconds from {MIN_MS} to {MAX_MS}, or off; using {DEFAULT_MS}"
            );
            Some(DEFAULT_MS)
        }
    }
}

/// The seconds a longest step of `ms` milliseconds is.
pub fn seconds(ms: f32) -> f32 {
    ms / 1000.0
}

/// The RIP displacement that makes a load at `disp_at` read the constant at
/// `slot` (the displacement is counted from the end of the displacement).
pub fn displacement(slot: usize, disp_at: usize) -> i32 {
    (slot as i64 - (disp_at as i64 + 4)) as i32
}

/// What became of one site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    /// The displacement now reads the asked for step.
    Done,
    /// Another build of the title: the bytes there are not the ones expected.
    WrongBytes,
    /// The image is shorter than the site.
    NoRoom,
}

/// Patches `image` (mapped at `base`, `size` bytes of image) to take each timer
/// step as at most `ms` milliseconds. What became of each site is returned.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(all(windows, target_arch = "x86_64"))]
pub unsafe fn apply(base: usize, size: usize, ms: f32) -> Vec<Patched> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let at = |off: usize| (base + off) as *mut u8;
    let in_image = |off: usize, len: usize| off.checked_add(len).is_some_and(|end| end <= size);
    if !in_image(SLOT, SLOT_STOCK.len()) || !LOADS.iter().all(|l| in_image(l.at, 8) && in_image(l.disp_at, 4)) {
        return vec![Patched::NoRoom; LOADS.len()];
    }
    // The slot must still be the unused zeros, and the stock loads what they
    // were; otherwise this is another build and nothing is written.
    let slot_ok = {
        // SAFETY: checked above; our own image.
        let stock = unsafe { std::slice::from_raw_parts(at(SLOT), SLOT_STOCK.len()) };
        stock == SLOT_STOCK
    };
    if !slot_ok {
        return vec![Patched::WrongBytes; LOADS.len()];
    }
    let mut done = Vec::with_capacity(LOADS.len());
    let write = |off: usize, bytes: &[u8], protect: u32| -> bool {
        let mut old = 0u32;
        // SAFETY: a page of our own image; the protection is restored below.
        if unsafe { VirtualProtect(at(off).cast(), bytes.len(), protect, &mut old) } == 0 {
            return false;
        }
        // SAFETY: the page is ours and writable now.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at(off), bytes.len()) };
        let mut restored = 0u32;
        // SAFETY: putting the old protection back.
        unsafe { VirtualProtect(at(off).cast(), bytes.len(), old, &mut restored) };
        true
    };
    // The new step goes into the slot first (data page, writable by us).
    if !write(SLOT, &seconds(ms).to_le_bytes(), PAGE_READWRITE) {
        return vec![Patched::WrongBytes; LOADS.len()];
    }
    for load in &LOADS {
        // SAFETY: checked above; our own image.
        let stock = unsafe { std::slice::from_raw_parts(at(load.at), load.bytes.len()) };
        if stock != load.bytes {
            done.push(Patched::WrongBytes);
            continue;
        }
        let disp = displacement(SLOT, load.disp_at).to_le_bytes();
        if !write(load.disp_at, &disp, PAGE_EXECUTE_READWRITE) {
            done.push(Patched::NoRoom);
            continue;
        }
        // SAFETY: the patched instructions, now written.
        unsafe {
            FlushInstructionCache(GetCurrentProcess(), at(load.at).cast(), 8);
        }
        done.push(Patched::Done);
    }
    done
}

/// [`apply`] for the switch: says in the log what became of the two loads.
///
/// # Safety
/// As [`apply`].
#[cfg(all(windows, target_arch = "x86_64"))]
pub unsafe fn apply_asked(base: usize, size: usize) {
    let Some(ms) = asked_ms() else {
        tracing::info!("the title's own longest timer step (1/15 s): VICTORY_MAX_STEP_MS=off");
        return;
    };
    // SAFETY: the caller's.
    let done = unsafe { apply(base, size, ms) };
    let patched = done.iter().filter(|d| **d == Patched::Done).count();
    // SAFETY: the caller's promise.
    if patched == done.len() {
        println!(
            "timer step: at most {ms} ms (VICTORY_MAX_STEP_MS; full speed down to {:.0} fps)",
            1000.0 / ms
        );
        tracing::info!(ms, patched, "the title's longest timer step raised");
    } else if patched > 0 {
        println!("timer step: {} of {} loads patched (another build of the title?)", patched, done.len());
        tracing::warn!(ms, patched, of = done.len(), "the longest timer step patched only in part");
    } else {
        println!("timer step: left at the title's 1/15 s (another build of the title?)");
        tracing::warn!(ms, "the title's longest timer step left as it was");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_takes_milliseconds_or_off() {
        // The parser is env based; here its shape only: the range and the
        // seconds it becomes.
        assert_eq!(seconds(DEFAULT_MS), 0.25);
        assert_eq!(seconds(MIN_MS), 0.067);
        assert!((seconds(1000.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_displacements_point_at_the_slot() {
        // The stock displacements of the two loads point at +0x6159ec0; the
        // patched ones must read +0x6159ec8, which is what these are.
        assert_eq!(displacement(SLOT, 0x2226049), 0x03f33e7b);
        assert_eq!(displacement(SLOT, 0x2226837), 0x03f3368d);
        // Both stock ones, for comparison.
        assert_eq!(displacement(0x6159ec0, 0x2226049), 0x03f33e73);
        assert_eq!(displacement(0x6159ec0, 0x2226837), 0x03f33685);
    }

    #[test]
    fn the_stock_loads_are_what_the_patch_checks() {
        assert_eq!(LOADS[0].bytes, &[0xc5, 0xfa, 0x10, 0x1d, 0x73, 0x3e, 0xf3, 0x03]);
        assert_eq!(LOADS[1].bytes, &[0xc5, 0xfa, 0x10, 0x05, 0x85, 0x36, 0xf3, 0x03]);
        assert_eq!(SLOT_STOCK, [0u8; 8]);
    }
}

