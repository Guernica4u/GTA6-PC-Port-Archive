//! `VICTORY_HOST_NAME=<file name>`: the name the process's main module goes by
//! while mods load.
//!
//! Some proxy DLLs and mods only initialize in a host executable name they
//! recognize (reading `GetModuleFileNameW(NULL)` inside `DllMain`). Windows
//! serves that path from the main module's `PEB.Ldr` entry (`FullDllName` and
//! `BaseDllName`). While `mods::load_early` and `mods::bootstrap_vise` load
//! `mods/` and VISE, that entry carries the configured file name in the same
//! directory; once the guard drops, the original name is restored so
//! `victory.exe` keeps its real path.
//! Unset (the default), nothing changes.

/// The configured file name, if set and valid.
pub fn configured() -> Option<String> {
    let value = std::env::var("VICTORY_HOST_NAME").ok()?;
    let name = value.trim();
    if name.is_empty() {
        return None;
    }
    if !valid(name) {
        tracing::warn!(
            value = name,
            "VICTORY_HOST_NAME is not a plain file name (e.g. `victory.exe`): ignored"
        );
        eprintln!("VICTORY_HOST_NAME={name} is not a plain file name: ignored.");
        return None;
    }
    Some(name.to_owned())
}

/// A plain file name only: no folder, drive, or stream separators, at most
/// 200 UTF-16 units, and not `.` or `..`.
pub fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= 200
        && name != "."
        && name != ".."
        && !name.chars().any(|c| {
            matches!(
                c,
                '\\' | '/' | ':' | '\0' | '<' | '>' | '"' | '|' | '?' | '*'
            )
        })
}

/// The directory prefix of `full` (up to and including its last separator)
/// followed by `name`.
pub fn with_file_name(full: &[u16], name: &str) -> Vec<u16> {
    let cut = full
        .iter()
        .rposition(|&c| c == u16::from(b'\\') || c == u16::from(b'/'))
        .map_or(0, |i| i + 1);
    let mut out = full[..cut].to_vec();
    out.extend(name.encode_utf16());
    out
}

/// Byte `(length, maximum_length)` for a NUL-terminated `UNICODE_STRING`
/// holding `units` UTF-16 code units, or `None` if it exceeds `u16::MAX`.
#[cfg_attr(not(windows), allow(dead_code))]
fn unicode_string_lengths(units: usize) -> Option<(u16, u16)> {
    let length = u16::try_from(units.checked_mul(2)?).ok()?;
    let maximum_length = length.checked_add(2)?;
    Some((length, maximum_length))
}

#[cfg(windows)]
use imp::rename_main_module;

#[cfg(not(windows))]
fn rename_main_module(_name: &str) -> Option<()> {
    None
}

/// Keeps the main module under `VICTORY_HOST_NAME` until dropped.
pub struct Guard {
    #[cfg(windows)]
    _renamed: Option<imp::Renamed>,
    name: Option<String>,
}

impl Guard {
    /// The alias the main module is shown under, if `VICTORY_HOST_NAME` took effect.
    #[allow(dead_code)]
    pub fn shown_as(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

/// Shows the main module as `VICTORY_HOST_NAME` when set and valid.
pub fn apply() -> Guard {
    let Some(name) = configured() else {
        return Guard {
            #[cfg(windows)]
            _renamed: None,
            name: None,
        };
    };
    let renamed = rename_main_module(&name);
    if renamed.is_some() {
        tracing::info!(
            name = %name,
            "main module shown under VICTORY_HOST_NAME while mods load"
        );
    } else {
        tracing::warn!(
            name = %name,
            "VICTORY_HOST_NAME: main module PEB entry not found, name unchanged"
        );
    }
    Guard {
        name: renamed.is_some().then_some(name),
        #[cfg(windows)]
        _renamed: renamed,
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    /// Windows `UNICODE_STRING`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    // x64 Windows & Wine PEB/LDR offsets.
    const PEB_IMAGE_BASE: usize = 0x10;
    const PEB_LDR: usize = 0x18;
    const LDR_IN_LOAD_ORDER: usize = 0x10;
    const ENTRY_DLL_BASE: usize = 0x30;
    const ENTRY_FULL_NAME: usize = 0x48;
    const ENTRY_BASE_NAME: usize = 0x58;

    type LockFn = unsafe extern "system" fn(u32, *mut u32, *mut usize) -> i32;
    type UnlockFn = unsafe extern "system" fn(u32, usize) -> i32;

    struct LoaderLock {
        unlock: UnlockFn,
        cookie: usize,
    }

    impl LoaderLock {
        unsafe fn acquire() -> Option<Self> {
            let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
            let module = unsafe { GetModuleHandleW(ntdll.as_ptr()) };
            if module.is_null() {
                return None;
            }
            let lock_ptr = unsafe { GetProcAddress(module, c"LdrLockLoaderLock".as_ptr().cast()) }?;
            let unlock_ptr =
                unsafe { GetProcAddress(module, c"LdrUnlockLoaderLock".as_ptr().cast()) }?;
            let lock: LockFn = unsafe { std::mem::transmute(lock_ptr) };
            let unlock: UnlockFn = unsafe { std::mem::transmute(unlock_ptr) };
            let mut disposition = 0u32;
            let mut cookie = 0usize;
            if unsafe { lock(0, &mut disposition, &mut cookie) } < 0 {
                return None;
            }
            Some(Self { unlock, cookie })
        }
    }

    impl Drop for LoaderLock {
        fn drop(&mut self) {
            unsafe {
                (self.unlock)(0, self.cookie);
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    unsafe fn peb() -> *const u8 {
        let ptr: *const u8;
        unsafe {
            std::arch::asm!(
                "mov {}, gs:[0x60]",
                out(reg) ptr,
                options(nostack, pure, readonly),
            );
        }
        ptr
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn peb() -> *const u8 {
        std::ptr::null()
    }

    unsafe fn main_ldr_entry() -> Option<*mut u8> {
        let p = unsafe { peb() };
        if p.is_null() {
            return None;
        }
        let image_base = unsafe { *(p.add(PEB_IMAGE_BASE) as *const usize) };
        let ldr = unsafe { *(p.add(PEB_LDR) as *const *const u8) };
        if ldr.is_null() || image_base == 0 {
            return None;
        }
        let head = unsafe { ldr.add(LDR_IN_LOAD_ORDER) as *const *mut u8 };
        let mut entry = unsafe { *head };
        for _ in 0..4096 {
            if entry.is_null() || entry == head as *mut u8 {
                break;
            }
            let dll_base = unsafe { *(entry.add(ENTRY_DLL_BASE) as *const usize) };
            if dll_base == image_base {
                return Some(entry);
            }
            entry = unsafe { *(entry as *const *mut u8) };
        }
        None
    }

    pub(super) struct Renamed {
        entry: *mut u8,
        orig_full: UnicodeString,
        orig_base: UnicodeString,
        _full_buf: Vec<u16>,
        _base_buf: Vec<u16>,
    }

    impl Drop for Renamed {
        fn drop(&mut self) {
            unsafe {
                let _lock = LoaderLock::acquire();
                *(self.entry.add(ENTRY_FULL_NAME) as *mut UnicodeString) = self.orig_full;
                *(self.entry.add(ENTRY_BASE_NAME) as *mut UnicodeString) = self.orig_base;
            }
        }
    }

    pub(super) fn rename_main_module(name: &str) -> Option<Renamed> {
        unsafe {
            let _lock = LoaderLock::acquire()?;
            let entry = main_ldr_entry()?;
            let orig_full = *(entry.add(ENTRY_FULL_NAME) as *const UnicodeString);
            let orig_base = *(entry.add(ENTRY_BASE_NAME) as *const UnicodeString);
            if orig_full.buffer.is_null() {
                return None;
            }
            let orig_units = usize::from(orig_full.length) / 2;
            let orig_slice = std::slice::from_raw_parts(orig_full.buffer, orig_units);
            let mut full_buf = super::with_file_name(orig_slice, name);
            let (full_len, full_max) = super::unicode_string_lengths(full_buf.len())?;
            full_buf.push(0);

            let mut base_buf: Vec<u16> = name.encode_utf16().collect();
            let (base_len, base_max) = super::unicode_string_lengths(base_buf.len())?;
            base_buf.push(0);

            let new_full = UnicodeString {
                length: full_len,
                maximum_length: full_max,
                buffer: full_buf.as_mut_ptr(),
            };
            let new_base = UnicodeString {
                length: base_len,
                maximum_length: base_max,
                buffer: base_buf.as_mut_ptr(),
            };
            *(entry.add(ENTRY_FULL_NAME) as *mut UnicodeString) = new_full;
            *(entry.add(ENTRY_BASE_NAME) as *mut UnicodeString) = new_base;
            Some(Renamed {
                entry,
                orig_full,
                orig_base,
                _full_buf: full_buf,
                _base_buf: base_buf,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_accepts_plain_names_and_rejects_paths() {
        assert!(valid("victory.exe"));
        assert!(valid("larp.exe"));
        assert!(!valid(""));
        assert!(!valid("."));
        assert!(!valid(".."));
        assert!(!valid("dir/victory.exe"));
        assert!(!valid(r"dir\victory.exe"));
        assert!(!valid("C:victory.exe"));
        assert!(!valid(&"a".repeat(201)));
    }

    #[test]
    fn with_file_name_keeps_directory_prefix() {
        let orig: Vec<u16> = r"Z:\home\user\victory\victory.exe".encode_utf16().collect();
        let replaced = with_file_name(&orig, "larp.exe");
        assert_eq!(
            String::from_utf16_lossy(&replaced),
            r"Z:\home\user\victory\larp.exe"
        );
    }

    #[test]
    fn unicode_string_lengths_checks_overflow() {
        assert_eq!(unicode_string_lengths(8), Some((16, 18)));
        assert_eq!(unicode_string_lengths(32_767), None);
    }
}
