//! The Agility SDK runtime larp needs beside it: `larp.exe` exports
//! `D3D12SDKVersion` = [`SDK_VERSION`] and makes no device without
//! `D3D12\D3D12Core.dll` of that version next to it (`apps/larp` `agility.rs`).
//! The launcher sits in the same folder, so this checks that folder.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The minor version larp exports (`Microsoft.Direct3D.D3D12` 1.620.2 → 620).
pub(crate) const SDK_VERSION: u32 = 620;

/// What is in `D3D12\` next to the launcher (and `larp.exe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Local {
    /// No `D3D12\D3D12Core.dll`: larp makes no device.
    Missing,
    /// A `D3D12Core.dll` of [`SDK_VERSION`].
    Enabled,
    /// A `D3D12Core.dll` of another version (`None`: no version resource
    /// could be read; `Some((major, minor))`: the DLL's file version).
    Mismatch(Option<(u16, u16)>),
}
pub fn local_dll() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .map(|dir| dir.join("D3D12").join("D3D12Core.dll"))
    })
}
pub fn local() -> Local {
    match local_dll() {
        Some(dll) if dll.is_file() => match dll_file_version(&dll) {
            Some((1, minor)) if u32::from(minor) == SDK_VERSION => Local::Enabled,
            other => Local::Mismatch(other),
        },
        _ => Local::Missing,
    }
}
pub fn dll_file_version(path: &Path) -> Option<(u16, u16)> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated; the buffer is sized by the
    // first call and outlives `VerQueryValueW`'s pointer into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let root: Vec<u16> = "\\".encode_utf16().chain([0]).collect();
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &mut info, &mut len) == 0
            || info.is_null()
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let fixed = std::ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>());
        (fixed.dwSignature == 0xFEEF_04BD).then_some((
            (fixed.dwFileVersionMS >> 16) as u16,
            (fixed.dwFileVersionMS & 0xFFFF) as u16,
        ))
    }
}
