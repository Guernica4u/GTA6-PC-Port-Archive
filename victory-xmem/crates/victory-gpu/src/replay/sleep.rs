//! The title's long sleeps last while a capture holds the frame (`snap`).
//! A title thread that counts its own sleeps of a second to find a hung
//! frame (this title's stops itself after thirty of them without a new
//! frame, and starts counting again when one sleep took over two seconds)
//! then sees one sleep as long as the capture, not thirty seconds without a
//! frame. With `VICTORY_RECORD` set, the title's `Sleep` is bound to
//! [`sleep`] ([`import`]); short sleeps, a frame's own waits among them,
//! are never held.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

/// Sleeps this long or longer are no part of a frame's work.
const LONG_MS: u32 = 500;

/// The system's `Sleep`.
static REAL: AtomicUsize = AtomicUsize::new(0);
static HELD: Mutex<bool> = Mutex::new(false);
static FREED: Condvar = Condvar::new();

/// What the title's import `name`, found at `address`, is bound to: our
/// [`sleep`] for `Sleep` while a recorder is asked for, else the address
/// itself.
pub fn import(name: &str, address: usize) -> usize {
    if name != "Sleep" || std::env::var_os("VICTORY_RECORD").is_none_or(|v| v.is_empty()) {
        return address;
    }
    bind(address)
}

fn bind(address: usize) -> usize {
    let _ = REAL.compare_exchange(0, address, Ordering::Relaxed, Ordering::Relaxed);
    sleep as *const () as usize
}

/// Long sleeps last while `on`.
pub(super) fn hold(on: bool) {
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = on;
    if !on {
        FREED.notify_all();
    }
}

fn while_held() {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    while *held {
        held = FREED.wait(held).unwrap_or_else(|e| e.into_inner());
    }
}

unsafe extern "system" fn sleep(ms: u32) {
    // SAFETY: the system's `Sleep`, stored by `bind` before the title could
    // call this.
    let real: unsafe extern "system" fn(u32) =
        unsafe { std::mem::transmute(REAL.load(Ordering::Relaxed)) };
    if ms < LONG_MS {
        // SAFETY: the caller's own call.
        return unsafe { real(ms) };
    }
    while_held();
    // SAFETY: as above.
    unsafe { real(ms) };
    while_held();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn long_sleeps_last_while_a_capture_holds_and_short_ones_do_not() {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: a module every process has, and a function it exports.
        let real = unsafe {
            GetProcAddress(
                GetModuleHandleA(c"kernel32.dll".as_ptr().cast()),
                c"Sleep".as_ptr().cast(),
            )
        }
        .expect("kernel32 exports Sleep");
        // SAFETY: our `sleep`, as `bind` answers it.
        let ours: unsafe extern "system" fn(u32) =
            unsafe { std::mem::transmute(bind(real as *const () as usize)) };
        hold(true);
        let long = std::thread::spawn(move || {
            let t = Instant::now();
            // SAFETY: a plain sleep.
            unsafe { ours(LONG_MS) };
            t.elapsed()
        });
        let t = Instant::now();
        // SAFETY: as above.
        unsafe { ours(10) };
        let short = t.elapsed();
        std::thread::sleep(Duration::from_millis(1500));
        hold(false);
        let long = long.join().expect("the sleeping thread");
        assert!(
            short < Duration::from_millis(400),
            "a short sleep was held: {short:?}"
        );
        assert!(
            long >= Duration::from_millis(2000),
            "a long sleep ended under the hold: {long:?}"
        );
    }
}
