//! Windows' "Pro Audio" multimedia class (MMCSS) for our sound threads.
//!
//! On a PC whose cores are all busy, the title's mixer and our sound threads
//! are a few ordinary threads among dozens: the mixer hands Windows its sound
//! late and the output runs dry every few milliseconds. Windows has a class
//! for exactly these threads, "Pro Audio" (`avrt.dll`); LARP puts its XMA
//! decoder, the title's mixer and the threads that pace it in it (LARP #654),
//! and on an i5-9600K at 17 fps holes of 10 ms or more in 10 s of the title's
//! output fell from 130-190 to 6-22.
//!
//! Our sound threads are the XMA decoder, the Opus decoders
//! (`VICTORY_APU_ASYNC`) and the DSP convolution workers
//! (`VICTORY_DSP_ASYNC`). Each joins the class when it starts and reverts on
//! exit (`AvRevertMmThreadCharacteristics`). The render thread is not one of
//! them. `VICTORY_AUDIO_MMCSS=0` leaves every thread at its own priority; a
//! host without `avrt.dll`, or one that refuses the class, keeps the priority
//! it had and the refusal is ignored.
//!
//! LARP also places the title's own mixer, command and pacing threads
//! (`audio.rs`, `apu.rs` and `waits.rs` in its tree). Those are the title's
//! threads, not workers we spawn, so they are outside this port.

use std::sync::OnceLock;

/// Whether our sound threads join Windows' class for sound threads
/// (`VICTORY_AUDIO_MMCSS=0`: no, each keeps the priority it had). On unless
/// switched off, as LARP's `LARP_SOUND_THREADS`; never in unit tests, which
/// have no sound to keep on time.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = !cfg!(test) && asked(std::env::var("VICTORY_AUDIO_MMCSS").ok().as_deref());
        tracing::info!(
            on,
            "sound threads: Windows' Pro Audio class (VICTORY_AUDIO_MMCSS)"
        );
        on
    })
}

/// The switch's reading apart from the environment: on unless `0`.
fn asked(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

/// A thread placed in Windows' class for sound threads; dropping it takes the
/// thread out again. `!Send` because `AvRevertMmThreadCharacteristics` must
/// run on the same thread that registered the handle.
#[must_use = "the thread leaves Windows' class for sound threads when this drops"]
pub(crate) struct InClass {
    /// The handle `AvSetMmThreadCharacteristicsW` returned.
    #[cfg(windows)]
    handle: isize,
    _not_send: std::marker::PhantomData<*mut ()>,
}

impl Drop for InClass {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(avrt) = avrt::functions() {
            // SAFETY: the handle this thread got from
            // `AvSetMmThreadCharacteristicsW`, reverted on the same thread.
            unsafe { (avrt.revert)(self.handle as *mut _) };
        }
    }
}

/// Puts the calling thread in Windows' class for sound threads, at thread
/// start; `None` when switched off, in unit tests, or if Windows refused.
pub(crate) fn join() -> Option<InClass> {
    if !enabled() {
        return None;
    }
    #[cfg(windows)]
    {
        let name: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
        let mut task_index = 0u32;
        // SAFETY: a NUL-terminated task name and an output for its index.
        let handle = unsafe { (avrt::functions()?.set)(name.as_ptr(), &mut task_index) };
        if handle.is_null() {
            tracing::debug!(
                error = %std::io::Error::last_os_error(),
                "sound thread: Windows refused its Pro Audio class"
            );
            return None;
        }
        // SAFETY: the current thread's id.
        let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        tracing::info!(
            thread,
            task_index,
            "sound thread: in Windows' Pro Audio class (MMCSS)"
        );
        Some(InClass {
            handle: handle as isize,
            _not_send: std::marker::PhantomData,
        })
    }
    #[cfg(not(windows))]
    None
}

/// `avrt.dll`'s MMCSS entry points, loaded by name so a host without it keeps
/// running.
#[cfg(windows)]
mod avrt {
    use std::ffi::CStr;
    use std::sync::OnceLock;

    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    pub(super) type Set = unsafe extern "system" fn(*const u16, *mut u32) -> HANDLE;
    pub(super) type Revert = unsafe extern "system" fn(HANDLE) -> BOOL;

    pub(super) struct Avrt {
        pub(super) set: Set,
        pub(super) revert: Revert,
    }

    /// The two entry points, loaded once; `None` without `avrt.dll` (or when
    /// it has neither).
    pub(super) fn functions() -> Option<&'static Avrt> {
        static AVRT: OnceLock<Option<Avrt>> = OnceLock::new();
        AVRT.get_or_init(|| {
            let name: Vec<u16> = "avrt.dll\0".encode_utf16().collect();
            // SAFETY: a NUL-terminated system DLL name; System32-only to avoid
            // DLL search-order planting from the title or working directory.
            let module = unsafe {
                LoadLibraryExW(
                    name.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            if module.is_null() {
                tracing::debug!(
                    error = %std::io::Error::last_os_error(),
                    "sound threads: no avrt.dll"
                );
                return None;
            }
            let find = |name: &CStr| {
                // SAFETY: a loaded module and a NUL-terminated export name.
                unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            };
            let set = find(c"AvSetMmThreadCharacteristicsW")?;
            let revert = find(c"AvRevertMmThreadCharacteristics")?;
            // SAFETY: the exports' declared signatures (`avrt.h`); both stay
            // loaded for the process, and each is only called on the thread
            // it was got for.
            let set: Set = unsafe { std::mem::transmute(set) };
            let revert: Revert = unsafe { std::mem::transmute(revert) };
            Some(Avrt { set, revert })
        })
        .as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::asked;

    /// `VICTORY_AUDIO_MMCSS` reads as on unless it is `0` (LARP's switch
    /// reading).
    #[test]
    fn switch_reads_on_unless_zero() {
        assert!(asked(None));
        assert!(asked(Some("1")));
        assert!(asked(Some("true")));
        assert!(asked(Some("")));
        assert!(!asked(Some("0")));
        assert!(!asked(Some(" 0 ")));
    }
}
