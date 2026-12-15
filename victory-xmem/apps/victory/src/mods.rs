//! Native mod DLL/ASI loader and VISE bootstrap for `victory`.
//!
//! - Built-in `mods/` loader: loads every `.dll` and `.asi` in
//!   `VICTORY_MODS_DIR` (set by `run.sh` to `local/mods`), `<exe-dir>/mods`,
//!   `<exe-parent>/mods`, and `%LOCALAPPDATA%/victory/mods` (deduplicated by
//!   lowercase filename). Set `VICTORY_NO_MODS=1` to disable all mod loading.
//! - Plugin host hand-off: `.asi` files beside `ViceHook.dll` in the same
//!   folder wait for `ViceHook.dll` and are left to it once it loads (if
//!   `ViceHook.dll` fails to load, `victory.exe` loads them directly).
//! - Built-in VISE bootstrap: when `vise_core.dll` is present in
//!   `VICTORY_VISE_DIR` (or `<mods-dir>/vise/`), loads it and invokes
//!   `vise_core_bootstrap(<vise-dir>)` directly so VISE plugins and Luau
//!   scripts work cleanly under Wine/Proton without requiring an `xinput1_4.dll`
//!   proxy next to `victory.exe`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Plugin hosts that load every `.asi` beside them themselves (lowercase names).
const ASI_HOSTS: &[&str] = &["vicehook.dll"];

/// Returns true when `VICTORY_NO_MODS` disables mod loading.
pub fn disabled() -> bool {
    std::env::var("VICTORY_NO_MODS").is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: NUL-terminated UTF-16 path.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn load_library(_path: &Path) -> Result<(), u32> {
    Err(0)
}

/// Outcome for one mod file processed by [`load_folders`].
#[derive(Debug, PartialEq, Eq)]
enum ModEvent {
    Loaded(PathBuf),
    Failed(PathBuf, u32),
    LeftToHost { asi: PathBuf, host: PathBuf },
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn is_disabled_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('_'))
}

/// Loads the `.dll` and `.asi` files of each folder in search order with
/// `load`, skipping filenames already seen in an earlier folder, symlinks,
/// and `_`-prefixed disabled files. Within each folder, `.dll` cores load
/// before `.asi` plugins so plugin imports resolve against their core. In a
/// folder holding a plugin host (`ASI_HOSTS`) that loads cleanly, `.asi` files
/// in that same folder are left to the host; if the host fails to load, they
/// are loaded directly after it.
fn load_folders(
    folders: Vec<Vec<PathBuf>>,
    mut load: impl FnMut(&Path) -> Result<(), u32>,
    mut event: impl FnMut(ModEvent),
) {
    let lower = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut load_one = |path: PathBuf, event: &mut dyn FnMut(ModEvent)| -> bool {
        match load(&path) {
            Ok(()) => {
                event(ModEvent::Loaded(path));
                true
            }
            Err(code) => {
                event(ModEvent::Failed(path, code));
                false
            }
        }
    };
    for mut files in folders {
        files.retain(|p| !is_disabled_name(p));
        // Load all `.dll` cores before `.asi` plugins, sorted alphabetically within each group.
        files.sort_by(|a, b| {
            let a_rank = u8::from(!has_ext(a, "dll"));
            let b_rank = u8::from(!has_ext(b, "dll"));
            a_rank.cmp(&b_rank).then_with(|| a.cmp(b))
        });
        let host = files
            .iter()
            .find(|p| {
                lower(p).is_some_and(|n| ASI_HOSTS.contains(&n.as_str()) && !seen.contains(&n))
            })
            .cloned();
        let mut waiting: Vec<PathBuf> = Vec::new();
        let mut host_loaded = false;
        for path in files {
            let Some(name) = lower(&path) else {
                continue;
            };
            if !seen.insert(name) {
                continue;
            }
            if host.is_some() && has_ext(&path, "asi") {
                waiting.push(path);
            } else if host.as_ref() == Some(&path) {
                host_loaded = load_one(path, &mut event);
            } else {
                load_one(path, &mut event);
            }
        }
        for asi in waiting {
            match &host {
                Some(host) if host_loaded => event(ModEvent::LeftToHost {
                    asi,
                    host: host.clone(),
                }),
                _ => {
                    load_one(asi, &mut event);
                }
            }
        }
    }
}

/// Candidate `mods/` directories in search priority order.
fn mods_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(explicit) = env_path("VICTORY_MODS_DIR") {
        dirs.push(explicit);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        dirs.push(bin_dir.join("mods"));
        if let Some(root) = bin_dir.parent() {
            dirs.push(root.join("mods"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.push(local.join("victory").join("mods"));
    }
    // Deduplicate while preserving search order.
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            unique.push(dir);
        }
    }
    unique
}

/// Resolves the VISE root directory containing `vise_core.dll`, if installed.
fn find_vise_dir(explicit: Option<PathBuf>, search_mods_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(dir) = explicit
        && dir.join("vise_core.dll").is_file()
    {
        return Some(dir);
    }
    for mods_dir in search_mods_dirs {
        let candidate = mods_dir.join("vise");
        if candidate.join("vise_core.dll").is_file() {
            return Some(candidate);
        }
    }
    None
}

const VISE_CORE_STOPPED: i32 = 0;
const VISE_CORE_WAITING_FOR_IMAGE: i32 = 1;
const VISE_CORE_ACTIVE: i32 = 2;
const VISE_CORE_FAILED: i32 = 3;

/// Lock-free status snapshot matching `vise_core_status_info_t` in
/// `<vise/core_runtime.h>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ViseCoreStatusInfo {
    size: u32,
    state: i32,
    loaded_plugins: u32,
    failed_plugins: u32,
    matched_image_base: u64,
    tick_count: u64,
    luau_watch_active: u32,
    reserved: u32,
}

const _: () = assert!(std::mem::size_of::<ViseCoreStatusInfo>() == 40);

/// Returns true once VISE has finished attaching to the mapped title image
/// (or failed/stopped) so title threads can safely start without racing
/// VISE's `SuspendThread` hook installation loop.
fn vise_attach_finished(state: i32) -> bool {
    state != VISE_CORE_WAITING_FOR_IMAGE
}

/// Returns whether `VISE_STATUS_TOGGLE_VK` should be defaulted to `"0"` so
/// `vise-menu.asi` starts its diagnostic "VISE Overlay" status window hidden.
fn should_default_vise_status_vk(existing: Option<&std::ffi::OsStr>) -> bool {
    existing.is_none()
}

/// VISE `v0.6.0`'s bundled `vise-menu.asi` creates its own DX12 overlay with
/// `use_default_window = true` and leaves `status_visible_ = true` whenever
/// `VISE_STATUS_TOGGLE_VK` is unset. That draws a mostly-empty "VISE Overlay"
/// diagnostic box on startup and forces `ImGuiIO::MouseDrawCursor = true`,
/// pinning a visible ImGui arrow at screen center under VIctory's mouse
/// capture. Defaulting `VISE_STATUS_TOGGLE_VK=0` (when unset) hides that
/// status box and disables the stuck software cursor without stealing any
/// hotkey (preserving `HOME`/`END` for plugins like Custom Radio), while
/// keeping `vise-menu`'s real `Insert` trainer menu active.
#[cfg(windows)]
fn ensure_vise_status_default() {
    if should_default_vise_status_vk(std::env::var_os("VISE_STATUS_TOGGLE_VK").as_deref()) {
        // SAFETY: called during single-threaded mod bootstrap before VISE
        // spawns its worker thread and before the title starts.
        unsafe { std::env::set_var("VISE_STATUS_TOGGLE_VK", "0") };
    }
}

/// Bootstraps VISE (`vise_core.dll`) directly when installed in
/// `VICTORY_VISE_DIR` or `<mods-dir>/vise/`, then waits (holding no locks or
/// heap allocations) until VISE finishes pattern-scanning, inline-hooking, and
/// loading its plugins before title/preload threads start.
///
/// VISE's `OtherThreadsSuspended::suspend()` calls `SuspendThread` on every
/// other thread and then `CreateToolhelp32Snapshot`, which deadlocks under
/// Wine if another active thread (`title-main` or `victory-pso-preload`) was
/// frozen while holding the Win32 process heap or loader lock.
#[cfg(windows)]
fn load_vise(search_mods_dirs: &[PathBuf]) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };

    type ViseBootstrapFn = unsafe extern "C" fn(*const u16) -> i32;
    type ViseGetStatusFn = unsafe extern "C" fn(*mut ViseCoreStatusInfo) -> i32;

    let Some(vise_dir) = find_vise_dir(env_path("VICTORY_VISE_DIR"), search_mods_dirs) else {
        return false;
    };
    ensure_vise_status_default();
    let core_dll = vise_dir.join("vise_core.dll");
    let wide_dll: Vec<u16> = core_dll
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: NUL-terminated UTF-16 path.
    let module = unsafe {
        LoadLibraryExW(
            wide_dll.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        let code = unsafe { GetLastError() };
        tracing::warn!(
            path = %core_dll.display(),
            error = code,
            "VISE failed to load vise_core.dll"
        );
        eprintln!("VISE did not load (Windows error {code}): running without it.");
        return false;
    }
    let Some(proc_addr) =
        (unsafe { GetProcAddress(module, c"vise_core_bootstrap".as_ptr().cast()) })
    else {
        tracing::warn!(
            path = %core_dll.display(),
            "VISE vise_core.dll missing vise_core_bootstrap export"
        );
        return false;
    };
    let bootstrap: ViseBootstrapFn = unsafe { std::mem::transmute(proc_addr) };
    let get_status: Option<ViseGetStatusFn> =
        unsafe { GetProcAddress(module, c"vise_core_get_status".as_ptr().cast()) }
            .map(|addr| unsafe { std::mem::transmute(addr) });
    let wide_root: Vec<u16> = vise_dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let started = Instant::now();
    let rc = unsafe { bootstrap(wide_root.as_ptr()) };
    if rc == 0 {
        tracing::warn!(dir = %vise_dir.display(), "VISE vise_core_bootstrap returned 0");
        eprintln!(
            "VISE did not bootstrap from {}: running without it.",
            vise_dir.display()
        );
        victory_core::qam::record_runtime_mod(victory_core::qam::RuntimeModStatus {
            name: "VISE (vise_core.dll)".into(),
            path: core_dll.display().to_string(),
            state: victory_core::qam::RuntimeModState::Failed(0),
            detail: "vise_core_bootstrap returned 0".into(),
        });
        return false;
    }
    if let Some(poll_status) = get_status {
        const WAIT_BUDGET: Duration = Duration::from_secs(15);
        let mut status = ViseCoreStatusInfo {
            size: std::mem::size_of::<ViseCoreStatusInfo>() as u32,
            state: VISE_CORE_WAITING_FOR_IMAGE,
            ..ViseCoreStatusInfo::default()
        };
        while started.elapsed() < WAIT_BUDGET {
            status.size = std::mem::size_of::<ViseCoreStatusInfo>() as u32;
            // SAFETY: lock-free snapshot into a valid 40-byte status struct.
            if unsafe { poll_status(&mut status) } == 0 || vise_attach_finished(status.state) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match status.state {
            VISE_CORE_ACTIVE => {
                tracing::info!(
                    dir = %vise_dir.display(),
                    elapsed_ms,
                    loaded_plugins = status.loaded_plugins,
                    failed_plugins = status.failed_plugins,
                    "VISE active before title start"
                );
            }
            VISE_CORE_WAITING_FOR_IMAGE => {
                tracing::warn!(
                    dir = %vise_dir.display(),
                    elapsed_ms,
                    "VISE still attaching after timeout; continuing title start"
                );
            }
            VISE_CORE_FAILED => {
                tracing::warn!(
                    dir = %vise_dir.display(),
                    elapsed_ms,
                    "VISE bootstrap reported failure"
                );
            }
            VISE_CORE_STOPPED => {
                tracing::warn!(
                    dir = %vise_dir.display(),
                    elapsed_ms,
                    "VISE stopped during bootstrap"
                );
            }
            other => {
                tracing::warn!(
                    dir = %vise_dir.display(),
                    state = other,
                    elapsed_ms,
                    "VISE ended bootstrap in unexpected state"
                );
            }
        }
    } else {
        tracing::info!(dir = %vise_dir.display(), "VISE bootstrapped");
    }
    eprintln!("Mod framework VISE loaded ({}).", vise_dir.display());
    victory_core::qam::record_runtime_mod(victory_core::qam::RuntimeModStatus {
        name: "VISE (vise_core.dll)".into(),
        path: core_dll.display().to_string(),
        state: victory_core::qam::RuntimeModState::ViseCore,
        detail: format!("Bootstrapped from {}", vise_dir.display()),
    });
    true
}

#[cfg(not(windows))]
fn load_vise(_search_mods_dirs: &[PathBuf]) -> bool {
    false
}

/// Loads `.dll` and `.asi` mods from the configured `mods/` folders.
/// Skips symlinks and `_`-prefixed filenames (disabled in place).
pub fn load_mods_from(dirs: &[PathBuf]) {
    let folders: Vec<Vec<PathBuf>> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|ft| ft.is_file()))
                .map(|e| e.path())
                .filter(|p| !is_disabled_name(p) && (has_ext(p, "dll") || has_ext(p, "asi")))
                .collect()
        })
        .collect();

    load_folders(folders, load_library, |event| match event {
        ModEvent::Loaded(dll) => {
            let name = file_stem(&dll);
            tracing::info!(mod_name = %name, path = %dll.display(), "mod loaded");
            eprintln!("Mod {name} loaded ({}).", dll.display());
            victory_core::qam::record_runtime_mod(victory_core::qam::RuntimeModStatus {
                name,
                path: dll.display().to_string(),
                state: victory_core::qam::RuntimeModState::Loaded,
                detail: "Loaded directly by victory.exe".into(),
            });
        }
        ModEvent::Failed(dll, code) => {
            let name = file_stem(&dll);
            tracing::warn!(
                mod_name = %name,
                path = %dll.display(),
                error = code,
                "mod failed to load"
            );
            eprintln!("Mod {name} did not load (Windows error {code}): running without it.");
            victory_core::qam::record_runtime_mod(victory_core::qam::RuntimeModStatus {
                name,
                path: dll.display().to_string(),
                state: victory_core::qam::RuntimeModState::Failed(code),
                detail: format!("Windows error {code}"),
            });
        }
        ModEvent::LeftToHost { asi, host } => {
            let name = file_stem(&asi);
            let host_file = host.file_name().unwrap_or_default().to_string_lossy();
            tracing::info!(
                mod_name = %name,
                path = %asi.display(),
                host = %host.display(),
                "mod left to its plugin host"
            );
            eprintln!("Mod {name}: left to {host_file}, which loads the .asi files beside it.");
            victory_core::qam::record_runtime_mod(victory_core::qam::RuntimeModStatus {
                name,
                path: asi.display().to_string(),
                state: victory_core::qam::RuntimeModState::HostDelegated,
                detail: format!("Delegated to {host_file}"),
            });
        }
    });
}

/// Loads standalone `.dll`/`.asi` mods from `mods/` early in startup (before
/// D3D12/title setup), then drops `host` to restore the main module's real name.
/// VISE is bootstrapped separately via [`bootstrap_vise`] once the title image
/// is mapped and VIctory's own patches have completed.
pub fn load_early(host: crate::host_name::Guard) {
    if disabled() {
        tracing::info!("mods: disabled by VICTORY_NO_MODS");
        drop(host);
        return;
    }
    let dirs = mods_dirs();
    if find_vise_dir(env_path("VICTORY_VISE_DIR"), &dirs).is_some()
        && dirs
            .iter()
            .any(|d| d.join("ViceHook.dll").is_file() || d.join("vicehook.dll").is_file())
    {
        tracing::warn!(
            "both VISE and ViceHook.dll are present; running two script hooks together may conflict"
        );
    }
    load_mods_from(&dirs);
    drop(host);
}

/// Bootstraps VISE (`vise_core.dll`) after the title image is mapped and all
/// VIctory patches are in place, waiting until VISE finishes hooking and
/// loading its plugins before title/preload threads start.
pub fn bootstrap_vise(host: crate::host_name::Guard) {
    if disabled() {
        drop(host);
        return;
    }
    let dirs = mods_dirs();
    let _ = load_vise(&dirs);
    drop(host);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(dir: &str, files: &[&str]) -> Vec<PathBuf> {
        files.iter().map(|f| Path::new(dir).join(f)).collect()
    }

    fn run(folders: Vec<Vec<PathBuf>>, failing: &[&str]) -> (Vec<PathBuf>, Vec<ModEvent>) {
        let mut asked = Vec::new();
        let mut events = Vec::new();
        load_folders(
            folders,
            |path| {
                asked.push(path.to_path_buf());
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if failing.iter().any(|f| f.eq_ignore_ascii_case(&name)) {
                    Err(126)
                } else {
                    Ok(())
                }
            },
            |event| events.push(event),
        );
        (asked, events)
    }

    fn loaded(path: &str) -> ModEvent {
        ModEvent::Loaded(PathBuf::from(path))
    }

    fn left(asi: &str, host: &str) -> ModEvent {
        ModEvent::LeftToHost {
            asi: PathBuf::from(asi),
            host: PathBuf::from(host),
        }
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn asi_beside_vicehook_are_left_to_it_regardless_of_sort_order() {
        let mods = folder(
            "/mods",
            &["ViceMenu.asi", "ViceHook.dll", "Kerosene.asi"],
        );
        let (asked, events) = run(vec![mods], &[]);
        assert_eq!(asked, paths(&["/mods/ViceHook.dll"]));
        assert_eq!(
            events,
            [
                loaded("/mods/ViceHook.dll"),
                left("/mods/Kerosene.asi", "/mods/ViceHook.dll"),
                left("/mods/ViceMenu.asi", "/mods/ViceHook.dll"),
            ]
        );
    }

    #[test]
    fn failed_vicehook_falls_back_to_loading_asi_directly() {
        let mods = folder("/mods", &["ViceMenu.asi", "ViceHook.dll", "Trainer.asi"]);
        let (asked, events) = run(vec![mods], &["ViceHook.dll"]);
        assert_eq!(
            asked,
            paths(&["/mods/ViceHook.dll", "/mods/Trainer.asi", "/mods/ViceMenu.asi"])
        );
        assert_eq!(
            events,
            [
                ModEvent::Failed(PathBuf::from("/mods/ViceHook.dll"), 126),
                loaded("/mods/Trainer.asi"),
                loaded("/mods/ViceMenu.asi"),
            ]
        );
    }

    #[test]
    fn duplicate_filenames_across_folders_are_skipped_case_insensitively() {
        let primary = folder("/primary/mods", &["ViceHook.dll", "Kerosene.asi"]);
        let secondary = folder("/secondary/mods", &["kerosene.asi", "protagonist-swap.dll"]);
        let (_, events) = run(vec![primary, secondary], &[]);
        assert_eq!(
            events,
            [
                loaded("/primary/mods/ViceHook.dll"),
                left("/primary/mods/Kerosene.asi", "/primary/mods/ViceHook.dll"),
                loaded("/secondary/mods/protagonist-swap.dll"),
            ]
        );
    }

    #[test]
    fn vicehook_leaves_only_asi_in_its_own_folder() {
        let primary = folder("/primary/mods", &["ViceHook.dll", "Kerosene.asi"]);
        let secondary = folder("/secondary/mods", &["Other.asi"]);
        let (_, events) = run(vec![primary, secondary], &[]);
        assert_eq!(
            events,
            [
                loaded("/primary/mods/ViceHook.dll"),
                left("/primary/mods/Kerosene.asi", "/primary/mods/ViceHook.dll"),
                loaded("/secondary/mods/Other.asi"),
            ]
        );
    }

    #[test]
    fn find_vise_dir_prefers_explicit_then_mods_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let explicit = tmp.path().join("explicit-vise");
        let fallback_mods = tmp.path().join("mods");
        let fallback_vise = fallback_mods.join("vise");
        std::fs::create_dir_all(&fallback_vise).unwrap();
        std::fs::write(fallback_vise.join("vise_core.dll"), b"").unwrap();

        assert_eq!(
            find_vise_dir(None, &[fallback_mods.clone()]),
            Some(fallback_vise.clone())
        );
        assert_eq!(
            find_vise_dir(Some(explicit.clone()), &[fallback_mods.clone()]),
            Some(fallback_vise)
        );

        std::fs::create_dir_all(&explicit).unwrap();
        std::fs::write(explicit.join("vise_core.dll"), b"").unwrap();
        assert_eq!(
            find_vise_dir(Some(explicit.clone()), &[fallback_mods]),
            Some(explicit)
        );
    }

    #[test]
    fn vise_status_vk_defaults_only_when_unset() {
        use std::ffi::OsStr;

        assert!(should_default_vise_status_vk(None));
        assert!(!should_default_vise_status_vk(Some(OsStr::new("HOME"))));
        assert!(!should_default_vise_status_vk(Some(OsStr::new("0"))));
        assert!(!should_default_vise_status_vk(Some(OsStr::new(""))));
    }

    #[test]
    fn vise_attach_wait_stops_once_not_waiting_for_image() {
        assert!(!vise_attach_finished(VISE_CORE_WAITING_FOR_IMAGE));
        assert!(vise_attach_finished(VISE_CORE_ACTIVE));
        assert!(vise_attach_finished(VISE_CORE_FAILED));
        assert!(vise_attach_finished(VISE_CORE_STOPPED));
    }

    #[test]
    fn dll_cores_load_before_asi_plugins_and_underscore_prefix_is_skipped() {
        let mods = folder(
            "/mods",
            &["Alpha.asi", "_Disabled.asi", "ZCore.dll", "_DisabledCore.dll"],
        );
        let (asked, events) = run(vec![mods], &[]);
        assert_eq!(asked, paths(&["/mods/ZCore.dll", "/mods/Alpha.asi"]));
        assert_eq!(
            events,
            [loaded("/mods/ZCore.dll"), loaded("/mods/Alpha.asi")]
        );
    }
}
