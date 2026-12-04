//! Windows pagefile (virtual memory) detection and guided setup helper.
//!
//! The title reserves and commits large graphics/streaming heaps; when Windows'
//! total commit limit is tight (e.g., 32 GB RAM with a small 4–8 GB pagefile),
//! `VICTORY_COMMIT_VALVE` trips repeatedly and forces multi-second texture
//! evictions or out-of-memory crashes. A 32 GB+ pagefile gives Windows the
//! commit headroom needed for smooth gameplay.

use std::path::PathBuf;
use std::process::Command;
use std::ptr::{null, null_mut};

use victory_core::i18n::tr;
use victory_core::ui_format;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, HWND};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_MULTI_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDNO, IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MB_YESNOCANCEL, SW_HIDE,
};

use super::{message_box, wide};

/// Minimum recommended pagefile size in MiB (allows users who manually entered
/// 32,000 MB in Windows Virtual Memory settings to pass without nagging).
pub(super) const MIN_RECOMMENDED_MB: u64 = 32_000;
/// Recommended initial pagefile size (32 GiB).
pub(super) const TARGET_INITIAL_MB: u64 = 32_768;
/// Recommended maximum pagefile size (48 GiB).
pub(super) const TARGET_MAX_MB: u64 = 49_152;
/// Minimum free disk headroom (8 GiB) kept untouched on the OS drive.
const DISK_HEADROOM_MB: u64 = 8_192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PagefileHealth {
    /// Live pagefile meets the 32 GB+ recommendation.
    Ok,
    /// Registry already specifies >= 32 GB, waiting on a Windows restart.
    PendingReboot,
    /// Live pagefile is below 32 GB and not yet configured to 32 GB+.
    Low,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PagefileInfo {
    /// Live pagefile size currently active in Windows (`ullTotalPageFile - ullTotalPhys`), in MiB.
    pub(super) live_mb: u64,
    /// Installed physical RAM reported by Windows, in MiB.
    pub(super) phys_mb: u64,
    /// Sum of explicit initial sizes configured in `PagingFiles` (0 if system-managed / none).
    pub(super) configured_initial_mb: u64,
    /// Sum of explicit maximum sizes configured in `PagingFiles` (0 if system-managed / none).
    pub(super) configured_max_mb: u64,
    /// True if Windows is set to automatically / system-manage at least one pagefile.
    pub(super) system_managed: bool,
    /// System drive letter with colon (e.g. `"C:"`).
    pub(super) drive: String,
    /// Free space currently available on `drive`, in MiB.
    pub(super) free_mb: u64,
}

impl PagefileInfo {
    pub(super) fn health(&self) -> PagefileHealth {
        if self.live_mb >= MIN_RECOMMENDED_MB {
            PagefileHealth::Ok
        } else if self.configured_initial_mb >= MIN_RECOMMENDED_MB {
            PagefileHealth::PendingReboot
        } else {
            PagefileHealth::Low
        }
    }

    pub(super) fn needs_attention(&self) -> bool {
        self.health() != PagefileHealth::Ok
    }

    pub(super) fn live_gb_text(&self) -> String {
        fmt_gb(self.live_mb)
    }

    pub(super) fn configured_text(&self) -> String {
        if self.configured_initial_mb > 0 {
            if self.configured_max_mb > self.configured_initial_mb {
                format!("{} \u{2013} {}", fmt_gb(self.configured_initial_mb), fmt_gb(self.configured_max_mb))
            } else {
                fmt_gb(self.configured_initial_mb)
            }
        } else if self.system_managed {
            tr("launcher.system_managed").to_owned()
        } else {
            tr("launcher.disabled_custom").to_owned()
        }
    }

    /// Chooses a safe `(initial_mb, max_mb)` target for `self.drive` while
    /// keeping at least `DISK_HEADROOM_MB` free on disk. Returns `None` if the
    /// drive does not have enough space for a 32 GiB pagefile.
    pub(super) fn recommended_target(&self) -> Option<(u64, u64)> {
        recommended_target(self.free_mb, self.live_mb)
    }
}

pub(super) fn fmt_gb(mb: u64) -> String {
    let gb = mb as f64 / 1024.0;
    if (gb - gb.round()).abs() < 0.05 {
        format!("{:.0} GB", gb.round())
    } else {
        format!("{gb:.1} GB")
    }
}

/// Computes a safe `(initial_mb, max_mb)` target given free space on the target
/// drive and the current live pagefile size.
fn recommended_target(free_mb: u64, live_mb: u64) -> Option<(u64, u64)> {
    let needed_for = |max_mb: u64| max_mb.saturating_sub(live_mb).saturating_add(DISK_HEADROOM_MB);
    if free_mb >= needed_for(TARGET_MAX_MB) {
        Some((TARGET_INITIAL_MB, TARGET_MAX_MB))
    } else if free_mb >= needed_for(TARGET_INITIAL_MB) {
        Some((TARGET_INITIAL_MB, TARGET_INITIAL_MB))
    } else {
        None
    }
}

/// Parses `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PagingFiles`
/// entries into `(total_initial_mb, total_max_mb, system_managed)`.
pub(super) fn parse_paging_files(entries: &[String]) -> (u64, u64, bool) {
    let mut init_total = 0u64;
    let mut max_total = 0u64;
    let mut system_managed = false;
    for entry in entries {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("?:") {
            system_managed = true;
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 3 {
            let init = parts[parts.len() - 2].parse::<u64>().unwrap_or(0);
            let max = parts[parts.len() - 1].parse::<u64>().unwrap_or(0);
            if init == 0 && max == 0 {
                system_managed = true;
            } else {
                init_total = init_total.saturating_add(init);
                max_total = max_total.saturating_add(max.max(init));
            }
        } else {
            system_managed = true;
        }
    }
    (init_total, max_total, system_managed)
}

/// Probes live Windows pagefile size, physical RAM, configured `PagingFiles`
/// registry values, and free space on the system drive.
pub(super) fn probe() -> PagefileInfo {
    let (phys_mb, live_mb) = query_memory_mb();
    let entries = read_paging_files_registry();
    let (configured_initial_mb, configured_max_mb, system_managed) = parse_paging_files(&entries);
    let drive = system_drive();
    let free_mb = query_free_disk_mb(&drive);
    PagefileInfo {
        live_mb,
        phys_mb,
        configured_initial_mb,
        configured_max_mb,
        system_managed,
        drive,
        free_mb,
    }
}

fn system_drive() -> String {
    let raw = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let trimmed = raw.trim().trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
        trimmed.to_ascii_uppercase()
    } else {
        "C:".to_owned()
    }
}

fn query_memory_mb() -> (u64, u64) {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is initialized to the exact struct size.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return (0, 0);
    }
    let phys_mb = status.ullTotalPhys / (1024 * 1024);
    let live_mb = status.ullTotalPageFile.saturating_sub(status.ullTotalPhys) / (1024 * 1024);
    (phys_mb, live_mb)
}

fn query_free_disk_mb(drive: &str) -> u64 {
    let root = wide(&format!("{drive}\\"));
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    // SAFETY: NUL-terminated path and valid output pointers.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok == 0 { 0 } else { avail / (1024 * 1024) }
}

fn read_paging_files_registry() -> Vec<String> {
    let subkey = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management");
    let value = wide("PagingFiles");
    let mut key: HKEY = null_mut();
    // SAFETY: valid NUL-terminated subkey string and output HKEY.
    let open = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut key) };
    if open != 0 || key.is_null() {
        return Vec::new();
    }
    let mut kind = 0u32;
    let mut bytes = 0u32;
    // SAFETY: querying required byte length for `PagingFiles`.
    let probe = unsafe { RegQueryValueExW(key, value.as_ptr(), null(), &mut kind, null_mut(), &mut bytes) };
    let mut out = Vec::new();
    if probe == 0 && kind == REG_MULTI_SZ && bytes >= 2 {
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        let mut actual = (buf.len() * 2) as u32;
        // SAFETY: `buf` is sized to hold `actual` bytes.
        let read = unsafe { RegQueryValueExW(key, value.as_ptr(), null(), &mut kind, buf.as_mut_ptr().cast(), &mut actual) };
        if read == 0 {
            let units = (actual as usize / 2).min(buf.len());
            for slice in buf[..units].split(|&c| c == 0) {
                if !slice.is_empty() {
                    out.push(String::from_utf16_lossy(slice));
                }
            }
        }
    }
    // SAFETY: closing the key opened above.
    unsafe { RegCloseKey(key) };
    out
}

/// Builds the elevated PowerShell script that disables automatic pagefile
/// management and configures `<drive>\pagefile.sys` to `init_mb..max_mb`,
/// preserving any custom pagefiles already configured on other drives.
pub(super) fn build_apply_script(drive: &str, init_mb: u64, max_mb: u64) -> String {
    let target_path = format!(r"{drive}\pagefile.sys");
    let target_entry = format!("{target_path} {init_mb} {max_mb}");
    format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $target = '{target_path}'\r\n\
         $entry = '{target_entry}'\r\n\
         $regPath = 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management'\r\n\
         try {{\r\n\
             $cs = Get-CimInstance -ClassName Win32_ComputerSystem\r\n\
             if ($cs -and $cs.AutomaticManagedPagefile) {{\r\n\
                 $cs | Set-CimInstance -Property @{{ AutomaticManagedPagefile = $false }}\r\n\
             }}\r\n\
             $existing = Get-CimInstance -ClassName Win32_PageFileSetting | Where-Object {{ $_.Name -ieq $target }}\r\n\
             if ($existing) {{\r\n\
                 $existing | Set-CimInstance -Property @{{ InitialSize = {init_mb}; MaximumSize = {max_mb} }}\r\n\
             }} else {{\r\n\
                 New-CimInstance -ClassName Win32_PageFileSetting -Property @{{ Name = $target; InitialSize = {init_mb}; MaximumSize = {max_mb} }} | Out-Null\r\n\
             }}\r\n\
         }} catch {{\r\n\
             # Fall back to writing PagingFiles directly while preserving non-system drives.\r\n\
         }}\r\n\
         $cur = @((Get-ItemProperty -Path $regPath -Name PagingFiles -ErrorAction SilentlyContinue).PagingFiles)\r\n\
         $kept = @($cur | Where-Object {{ $_ -and ($_ -notmatch '^\\?:') -and ($_ -notmatch ('^' + [regex]::Escape($target) + '\\b')) }})\r\n\
         $next = @($entry) + $kept\r\n\
         Set-ItemProperty -Path $regPath -Name PagingFiles -Type MultiString -Value $next\r\n\
         exit 0\r\n"
    )
}

#[derive(Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Applied,
    Cancelled,
    Failed(String),
}

/// Runs the pagefile setup script elevated via Windows UAC (`ShellExecuteExW` `"runas"`).
fn apply_elevated(hwnd: HWND, drive: &str, init_mb: u64, max_mb: u64) -> ApplyOutcome {
    let script = build_apply_script(drive, init_mb, max_mb);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let script_path: PathBuf = std::env::temp_dir().join(format!("revictory-pagefile-{}-{stamp}.ps1", std::process::id()));
    if let Err(e) = std::fs::write(&script_path, script) {
        return ApplyOutcome::Failed(ui_format!("launcher.could_not_write_temporary_setup_script_e", e = e));
    }

    let ps_exe = std::env::var("SystemRoot")
        .map(|r| format!(r"{r}\System32\WindowsPowerShell\v1.0\powershell.exe"))
        .unwrap_or_else(|_| r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_owned());
    let params = format!(
        "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
        script_path.display()
    );

    let verb = wide("runas");
    let file = wide(&ps_exe);
    let args = wide(&params);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };

    // SAFETY: `sei` and all wide string pointers stay alive across `ShellExecuteExW`.
    let launched = unsafe { ShellExecuteExW(&mut sei) };
    let outcome = if launched == 0 {
        // SAFETY: reading last Win32 error on the calling thread.
        let err = unsafe { GetLastError() };
        if err == ERROR_CANCELLED {
            ApplyOutcome::Cancelled
        } else {
            ApplyOutcome::Failed(ui_format!("launcher.windows_could_not_start_elevated_setup_error_err", err = err))
        }
    } else if sei.hProcess.is_null() {
        ApplyOutcome::Applied
    } else {
        // SAFETY: valid process handle returned by `ShellExecuteExW` with `SEE_MASK_NOCLOSEPROCESS`.
        let mut exit_code = 1u32;
        unsafe {
            WaitForSingleObject(sei.hProcess, INFINITE);
            GetExitCodeProcess(sei.hProcess, &mut exit_code);
            CloseHandle(sei.hProcess);
        }
        if exit_code == 0 {
            ApplyOutcome::Applied
        } else {
            ApplyOutcome::Failed(ui_format!("launcher.elevated_setup_exited_with_code_exit_code", exit_code = exit_code))
        }
    };

    let _ = std::fs::remove_file(&script_path);
    outcome
}

/// Opens Windows' built-in Performance Options dialog (`Advanced` -> `Virtual memory`).
pub(super) fn open_windows_virtual_memory() {
    let _ = Command::new("SystemPropertiesPerformance.exe").spawn();
}

/// Runs the interactive pagefile guidance / automated setup flow.
/// Returns the message ID for the status message if the launcher status line should update.
pub(super) fn assist(hwnd: HWND, info: &PagefileInfo) -> Option<&'static str> {
    match info.health() {
        PagefileHealth::Ok => {
            let msg = ui_format!(
                "launcher.pagefile.already_configured",
                info.live_gb_text(),
                info.configured_text(),
            );
            if message_box(hwnd, &msg, tr("launcher.re_victory_pagefile_check"), MB_YESNO | MB_ICONINFORMATION) == IDYES {
                open_windows_virtual_memory();
                return Some("launcher.opened_windows_virtual_memory_settings");
            }
            None
        }
        PagefileHealth::PendingReboot => {
            let msg = ui_format!(
                "launcher.pagefile.restart_prompt",
                info.configured_text(),
                info.live_gb_text(),
            );
            if message_box(hwnd, &msg, tr("launcher.re_victory_restart_required"), MB_YESNO | MB_ICONINFORMATION) == IDYES {
                open_windows_virtual_memory();
                return Some("launcher.opened_windows_virtual_memory_settings");
            }
            None
        }
        PagefileHealth::Low => {
            if let Some((init_mb, max_mb)) = info.recommended_target() {
                let target_desc = if max_mb > init_mb {
                    ui_format!("launcher.initial_max_init_mb_max_mb_mb", fmt_gb(init_mb), fmt_gb(max_mb), init_mb = init_mb, max_mb = max_mb)
                } else {
                    ui_format!("launcher.fixed_init_mb_mb", fmt_gb(init_mb), init_mb = init_mb)
                };
                let msg = ui_format!(
                    "launcher.pagefile.setup_prompt",
                    info.live_gb_text(),
                    info.configured_text(),
                    fmt_gb(info.phys_mb),
                    info.drive,
                    fmt_gb(info.free_mb),
                    info.drive, target_desc = target_desc
                );
                match message_box(hwnd, &msg, tr("launcher.re_victory_low_pagefile_warning"), MB_YESNOCANCEL | MB_ICONWARNING) {
                    IDYES => match apply_elevated(hwnd, &info.drive, init_mb, max_mb) {
                        ApplyOutcome::Applied => {
                            let done = ui_format!(
                                "launcher.pagefile.configured",
                                info.drive, target_desc = target_desc
                            );
                            message_box(hwnd, &done, tr("launcher.re_victory_pagefile_configured"), MB_OK | MB_ICONINFORMATION);
                            Some("launcher.pagefile_set_to_32_gb_restart_windows_to_apply")
                        }
                        ApplyOutcome::Cancelled => Some("launcher.pagefile_setup_cancelled_admin_prompt_declined"),
                        ApplyOutcome::Failed(err) => {
                            let fail = ui_format!(
                                "launcher.pagefile.manual_prompt", err = err
                            );
                            if message_box(hwnd, &fail, tr("launcher.re_victory_pagefile_setup_failed"), MB_YESNO | MB_ICONWARNING) == IDYES {
                                open_windows_virtual_memory();
                                message_box(hwnd, tr("launcher.pagefile.manual_steps"), tr("launcher.re_victory_manual_pagefile_steps"), MB_OK | MB_ICONINFORMATION);
                            }
                            Some("launcher.automatic_pagefile_setup_failed")
                        }
                    },
                    IDNO => {
                        open_windows_virtual_memory();
                        message_box(hwnd, tr("launcher.pagefile.manual_steps"), tr("launcher.re_victory_manual_pagefile_steps"), MB_OK | MB_ICONINFORMATION);
                        Some("launcher.opened_windows_virtual_memory_settings")
                    }
                    _ => None,
                }
            } else {
                let msg = ui_format!(
                    "launcher.pagefile.insufficient_space",
                    info.live_gb_text(),
                    info.drive,
                    fmt_gb(info.free_mb),
                );
                if message_box(hwnd, &msg, tr("launcher.re_victory_low_pagefile_and_disk_space"), MB_YESNO | MB_ICONWARNING) == IDYES {
                    open_windows_virtual_memory();
                    message_box(hwnd, tr("launcher.pagefile.manual_steps"), tr("launcher.re_victory_manual_pagefile_steps"), MB_OK | MB_ICONINFORMATION);
                    return Some("launcher.opened_windows_virtual_memory_settings");
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_paging_files_formats() {
        assert_eq!(parse_paging_files(&[r"?:\pagefile.sys".into()]), (0, 0, true));
        assert_eq!(parse_paging_files(&[r"C:\pagefile.sys 0 0".into()]), (0, 0, true));
        assert_eq!(parse_paging_files(&[r"c:\pagefile.sys 32768 32768".into()]), (32_768, 32_768, false));
        assert_eq!(parse_paging_files(&[r"C:\pagefile.sys 32768 49152".into()]), (32_768, 49_152, false));
        assert_eq!(
            parse_paging_files(&[r"C:\pagefile.sys 16384 16384".into(), r"D:\pagefile.sys 32768 49152".into()]),
            (49_152, 65_536, false)
        );
        assert_eq!(parse_paging_files(&[]), (0, 0, false));
    }

    #[test]
    fn classifies_pagefile_health_states() {
        let base = PagefileInfo {
            live_mb: 8_192,
            phys_mb: 32_768,
            configured_initial_mb: 0,
            configured_max_mb: 0,
            system_managed: true,
            drive: "C:".into(),
            free_mb: 120_000,
        };
        assert_eq!(base.health(), PagefileHealth::Low);
        assert!(base.needs_attention());

        let pending = PagefileInfo { configured_initial_mb: 32_768, configured_max_mb: 49_152, system_managed: false, ..base.clone() };
        assert_eq!(pending.health(), PagefileHealth::PendingReboot);
        assert!(pending.needs_attention());

        let ok_exact = PagefileInfo { live_mb: 32_768, ..pending };
        assert_eq!(ok_exact.health(), PagefileHealth::Ok);
        assert!(!ok_exact.needs_attention());

        let ok_decimal = PagefileInfo { live_mb: 32_000, ..base };
        assert_eq!(ok_decimal.health(), PagefileHealth::Ok);
    }

    #[test]
    fn recommends_target_respecting_free_disk_headroom() {
        // Plenty of free space -> 32–48 GB
        assert_eq!(recommended_target(100_000, 8_192), Some((TARGET_INITIAL_MB, TARGET_MAX_MB)));
        // Enough for 32 GB fixed (+ 8 GB headroom), not 48 GB max
        assert_eq!(recommended_target(36_000, 8_192), Some((TARGET_INITIAL_MB, TARGET_INITIAL_MB)));
        // Too tight for even 32 GB fixed (+ 8 GB headroom)
        assert_eq!(recommended_target(20_000, 8_192), None);
    }

    #[test]
    fn apply_script_targets_drive_and_preserves_other_drives() {
        let script = build_apply_script("C:", 32_768, 49_152);
        assert!(script.contains(r"C:\pagefile.sys 32768 49152"));
        assert!(script.contains("AutomaticManagedPagefile = $false"));
        assert!(script.contains("Win32_PageFileSetting"));
        assert!(script.contains("PagingFiles"));
    }

    #[test]
    fn live_probe_returns_physical_ram() {
        let info = probe();
        assert!(info.phys_mb > 0);
        assert!(info.drive.ends_with(':'));
    }
}
