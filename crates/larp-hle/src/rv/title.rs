//! What ReVictory's cheats and benchmark tools ([`super::cheats`],
//! [`super::bench`]) read the title with, on larp: memory reads that cannot
//! fault ([`peek`]), checks of title code against its bytes in the file
//! ([`same_code`], which takes larp's rewritten TLS loads as the loads), the
//! title's TLS index, and the call-in on the game's task-queue function
//! ([`queue_hook`]).

/// Reads `n` (at most 8) bytes at `address` as a little-endian number;
/// `None` where nothing can be read.
pub(crate) fn peek(address: usize, n: usize) -> Option<u64> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if n > 8 || address == 0 {
        return None;
    }
    let mut value = [0u8; 8];
    // SAFETY: the kernel copies at most eight bytes into `value`, and fails
    // where there is nothing to read.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            value.as_mut_ptr().cast(),
            n,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then(|| u64::from_le_bytes(value))
}

/// The calling thread's id.
pub(crate) fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// The slot of the TLS array that holds the title's static TLS block
/// (`larp_loader::title_tls_index`; 0 before the image is mapped).
pub(crate) fn image_tls_index() -> u32 {
    larp_loader::title_tls_index().unwrap_or(0)
}

/// `mov r64, gs:[0x58]` is `65 REX 8B ModRM 25 58 00 00 00`.
const LOAD_LEN: usize = 9;

/// Whether `c` starts with a load of the thread's TLS array.
pub(crate) fn is_tls_load(c: &[u8]) -> bool {
    if c.len() < LOAD_LEN {
        return false;
    }
    let rex = c[1];
    let reg = usize::from((c[3] >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
    c[0] == 0x65
        && (rex == 0x48 || rex == 0x4C)
        && c[2] == 0x8B
        && c[3] & 0xC7 == 0x04
        && c[4..LOAD_LEN] == [0x25, 0x58, 0, 0, 0]
        && reg != 4
}

/// Whether `c` starts with what larp's loader writes in place of such a
/// load (`call thunk; nop4`, `larp_loader` `tls.rs`).
fn is_redirected_load(c: &[u8]) -> bool {
    c.len() >= LOAD_LEN && c[0] == 0xE8 && c[5..LOAD_LEN] == [0x0F, 0x1F, 0x40, 0x00]
}

/// Whether `live` (title code as it is in memory) holds `expected` (its
/// bytes in the file), each TLS-array load of `expected` taken either as it
/// is or as larp's loader rewrote it.
pub(crate) fn same_code(live: &[u8], expected: &[u8]) -> bool {
    if live.len() != expected.len() {
        return false;
    }
    let mut i = 0;
    while i < expected.len() {
        if is_tls_load(&expected[i..])
            && (live[i..i + LOAD_LEN] == expected[i..i + LOAD_LEN] || is_redirected_load(&live[i..]))
        {
            i += LOAD_LEN;
        } else if live[i] == expected[i] {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// The title's task-queue function calls ours first, so that the cheats
/// and benchmark tools have a call-in on the threads with the game's task
/// queues.
///
/// What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
/// `+0x2e5b80(phase, closure)` hands a closure to the calling thread's task
/// queue for `phase`, or runs it at once when the thread has none or is in
/// that phase. About 2,300 places call it, from the game's update and its
/// workers: a thread that calls it is one with the queues, which is what
/// the game's cheats need (queue 4). Its first five bytes (`push r14 ; push
/// rsi ; push rdi ; push rbx`) become a jump to larp's entry thunk
/// (`larp_loader::callhook::hook_entry`), which calls [`call`] first.
pub(crate) mod queue_hook {
    use std::sync::OnceLock;

    /// The function's offset in the image.
    pub(crate) const QUEUE_AT: usize = 0x2e_5b80;
    /// `push r14 ; push rsi ; push rdi ; push rbx`: the bytes replaced.
    pub(crate) const PROLOGUE: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];

    static HOOKED: OnceLock<Result<(), String>> = OnceLock::new();

    /// Whether the hook is in place (`None`: not tried).
    pub(crate) fn hooked() -> Option<Result<(), String>> {
        HOOKED.get().cloned()
    }

    /// What the task-queue function calls first: the cheats' and the
    /// benchmark tools' call-ins. Must not unwind.
    pub(crate) fn call(phase: i32, closure: usize) {
        super::super::cheats::queue_point(phase, closure);
        super::super::bench::queue_point();
    }

    /// The thunk's call: the function's arguments are `ecx` and `rdx`.
    unsafe extern "C" fn before(regs: *mut larp_loader::callhook::Regs) {
        // SAFETY: the thunk passes its saved registers.
        let (phase, closure) = unsafe { ((*regs).rcx as u32 as i32, (*regs).rdx as usize) };
        let _ = std::panic::catch_unwind(|| call(phase, closure));
    }

    /// Hooks the function in the image at `base`. Call before the title runs.
    pub(crate) fn install(base: usize) {
        let result = HOOKED.get_or_init(|| {
            // SAFETY: the title's mapped code, which no thread runs yet; the
            // prologue is checked before anything is written.
            unsafe { larp_loader::callhook::hook_entry(base + QUEUE_AT, &PROLOGUE, before) }
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => tracing::info!("ReVictory cheats: the game's task-queue function calls ours first"),
            Err(e) => tracing::warn!(error = %e, "ReVictory cheats: the task-queue hook is not in place; cheats wait for nothing"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewritten_tls_loads_are_the_same_code() {
        // mov rax, gs:[0x58] ; mov rax, [rax]
        let file = [0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0, 0, 0, 0x48, 0x8B, 0x00];
        let larp = [0xE8, 1, 2, 3, 4, 0x0F, 0x1F, 0x40, 0x00, 0x48, 0x8B, 0x00];
        assert!(same_code(&file, &file));
        assert!(same_code(&larp, &file));
        let mut other = larp;
        other[10] = 0x8D;
        assert!(!same_code(&other, &file));
        assert!(!same_code(&larp[..11], &file));
    }

    #[test]
    fn nothing_is_read_at_zero() {
        assert_eq!(peek(0, 8), None);
        let x = 0x1122_3344_5566_7788u64;
        assert_eq!(peek(&raw const x as usize, 8), Some(x));
        assert_eq!(peek(&raw const x as usize, 9), None);
    }
}
