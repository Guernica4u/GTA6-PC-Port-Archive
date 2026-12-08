//! Native `.dll`/`.asi` mod loader for `victory`.
//!
//! Ported from gamingwithhomie/larp mods.rs + #594 (GPL-3.0-or-later).
//!
//! **Off unless a session opts in.** With `VICTORY_MODS=1`, every `.dll` and
//! `.asi` in the game folder's `mods\` folder and then in
//! `%LOCALAPPDATA%\revictory\mods` is loaded into this process before the title
//! is mapped, so that a mod is already running while the title starts (a file
//! of the same name in both folders is loaded once, from the game folder).
//! Those files are arbitrary code that runs in the game's process with the
//! game's privileges, so nothing is loaded without that switch.
//!
//! `VICTORY_NO_MODS=1` is the master switch: it wins over every loader path —
//! the folder scan, the explicit `VICTORY_LOAD_DLLS` list and the
//! `victory_on_title_mapped` dispatch — even when `VICTORY_MODS=1` is also set.
//! `VICTORY_LOAD_DLLS` names full paths, which is its own explicit opt-in, so
//! it loads without `VICTORY_MODS=1`.
//!
//! The folders are scanned by [`scan`], which only returns paths; [`load_paths`]
//! hands those paths to a loader function, which [`load_mods`] sets to
//! [`load_library`]. The split keeps the folder rules — `.dll`/`.asi` only, a
//! missing folder is fine, one file per name — unit-testable without a real DLL
//! in the tree.
//!
//! Every module is opened with `LoadLibraryExW` under [`LOAD_FLAGS`]: its own
//! folder is searched for its dependencies, plus the default directories, and
//! nowhere else. That flag requires a fully qualified path, so [`scan`] and
//! [`host_dlls`] make every path absolute.
//!
//! Not every mod has to find the title itself: once the title is mapped and
//! before any of its code runs, every loaded mod and every DLL named in
//! `VICTORY_LOAD_DLLS` (`;`-separated, upstream's `LARP_LOAD_DLLS` read too)
//! that exports `victory_on_title_mapped` is told where the title was mapped
//! (the VIctory host ABI, version 1, [`title_mapped`]). ScriptHook VI's
//! `shvi_core.dll` uses that to install its hooks; a plain trainer can ignore
//! it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use victory_core::mods::{self as modset, Session, Status};

use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

/// The mods that loaded, as their paths and module handles, so that
/// [`title_mapped`] can find `victory_on_title_mapped` in them.
static LOADED_MODS: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

/// The search flags every mod and host DLL is opened with.
///
/// `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` puts the DLL's own folder at the front of
/// the list searched for its dependencies, so a mod's dependency resolves
/// beside it. `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` adds the application, user and
/// `System32` folders — and nothing else: the standard search path (the current
/// directory, `PATH`, ...) is not used. The two are documented to be combined,
/// and neither can be used with `LOAD_WITH_ALTERED_SEARCH_PATH`.
const LOAD_FLAGS: u32 = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;

/// `LoadLibraryExW` of a file under [`LOAD_FLAGS`], by its absolute path: the
/// module's handle, or the Windows error code.
fn load_library(path: &Path) -> Result<usize, u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `hFile` is
    // reserved and must be null; the flags pick the dependency search.
    let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_FLAGS) };
    if handle.is_null() {
        // SAFETY: `LoadLibraryExW` sets the thread's last error on failure.
        Err(unsafe { GetLastError() })
    } else {
        Ok(handle as usize)
    }
}

/// `path` as an absolute path: `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` requires a
/// fully qualified path, and an absolute one never goes through the process
/// search path.
fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// What one session's switches ask of this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mods {
    /// `VICTORY_MODS=1` and not `VICTORY_NO_MODS=1`: `mods\` is scanned.
    On,
    /// The default: `mods\` is not scanned. `VICTORY_LOAD_DLLS` names its
    /// paths itself, so that path is not affected.
    Off,
    /// `VICTORY_NO_MODS=1`: no loader path runs at all.
    Disabled,
}

/// A switch is on when its value, surrounding blanks trimmed, is exactly `1`
/// (upstream's spelling).
fn is_one(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim() == "1")
}

/// [`Mods`] from the two switches: `VICTORY_NO_MODS` wins over `VICTORY_MODS`,
/// and neither one set is off.
fn policy(mods: Option<&str>, no_mods: Option<&str>) -> Mods {
    if is_one(no_mods) {
        Mods::Disabled
    } else if is_one(mods) {
        Mods::On
    } else {
        Mods::Off
    }
}

/// [`policy`] from this process's environment.
fn env_policy() -> Mods {
    policy(
        std::env::var("VICTORY_MODS").ok().as_deref(),
        std::env::var("VICTORY_NO_MODS").ok().as_deref(),
    )
}

impl Mods {
    /// The same switches, as the shared mod catalogue in `victory-core` names
    /// them (the in-game Mods page explains what each means).
    fn session(self) -> Session {
        match self {
            Mods::On => Session::On,
            Mods::Off => Session::Off,
            Mods::Disabled => Session::Disabled,
        }
    }
}

/// The folders mods are loaded from, in order: the game folder's `mods`, then
/// `%LOCALAPPDATA%\revictory\mods` (upstream's `%LOCALAPPDATA%\larp\mods`).
///
/// Upstream also scans the folder above its `bin\`, where `larp.exe` lives.
/// `victory.exe` has no such root — the README has you drop it beside the
/// title — so the game folder and the user's folder are the two.
fn mod_dirs(game_dir: &Path) -> Vec<PathBuf> {
    mod_dirs_in(
        game_dir,
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    )
}

/// [`mod_dirs`] with `%LOCALAPPDATA%` passed in, so the per-user folder is
/// tested without touching the environment.
fn mod_dirs_in(game_dir: &Path, local: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = vec![game_dir.join("mods")];
    if let Some(local) = local {
        dirs.push(local.join("revictory").join("mods"));
    }
    dirs
}

/// Whether `path` ends in `.dll` or `.asi`, in any case.
#[cfg_attr(not(test), allow(dead_code))] // kept as the loader's documented folder rules, exercised by the tests; discovery now runs through `victory_core::mods`
fn is_mod(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("asi"))
}

/// The `.dll` and `.asi` files under `dirs`, in load order: folder by folder,
/// each sorted, one file per name (compared case-insensitively; the first
/// folder's wins). A folder that is missing or cannot be read is skipped, and
/// nothing is loaded here.
///
/// The paths are made absolute so that `LoadLibraryExW` opens exactly that
/// file: a relative path would either go through the process search path or be
/// refused by the [`LOAD_FLAGS`] it is opened with.
#[cfg_attr(not(test), allow(dead_code))] // as is_mod: kept as the loader's documented folder rules, exercised by the tests
fn scan(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut here: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| is_mod(path) && path.is_file())
            .collect();
        here.sort();
        for path in here {
            let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase())
            else {
                continue;
            };
            if seen.insert(name) {
                found.push(absolute(path));
            }
        }
    }
    found
}

/// The loader's flow with its impure ends passed in: `mods` (the session's
/// switches, read in [`load_mods`]) and `load` (`LoadLibraryExW`). Scans
/// `dirs` and, only when the folder scan is on, loads each path with `load`,
/// one by one. A mod that fails does not stop the rest. Returns the paths that
/// loaded.
#[cfg_attr(not(test), allow(dead_code))] // the tests drive this with a stand-in `load`
fn load_paths(
    mods: Mods,
    dirs: &[PathBuf],
    load: impl FnMut(&Path) -> Result<usize, u32>,
) -> Vec<(PathBuf, usize)> {
    load_files(mods, &scan(dirs), load)
}

/// [`load_paths`] on an already-discovered file list: the saved next-start
/// selection has been applied to it by [`modset::start`], so what is here is
/// exactly what this session loads. Each outcome is recorded for the in-game
/// Mods page (`victory-core` `mods`), which the host starts before this runs.
fn load_files(
    mods: Mods,
    files: &[PathBuf],
    mut load: impl FnMut(&Path) -> Result<usize, u32>,
) -> Vec<(PathBuf, usize)> {
    match mods {
        Mods::On => {}
        Mods::Off => {
            tracing::debug!("mods: VICTORY_MODS is not 1, mods\\ is not scanned");
            return Vec::new();
        }
        Mods::Disabled => {
            tracing::info!("mods: VICTORY_NO_MODS=1, none loaded");
            return Vec::new();
        }
    }
    let mut loaded = Vec::new();
    for dll in files {
        if !modset::enabled_by_selection(dll) {
            tracing::debug!(path = %dll.display(), "mods: left out by the saved selection");
            continue;
        }
        let name = dll
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        match load(dll) {
            Ok(module) => {
                tracing::info!(mod_name = %name, path = %dll.display(), "mod loaded");
                eprintln!("Mod {name} loaded ({}).", dll.display());
                if modset::started() {
                    modset::record(dll, Status::Loaded);
                }
                loaded.push((dll.clone(), module));
            }
            Err(code) => {
                tracing::warn!(
                    mod_name = %name,
                    path = %dll.display(),
                    error = code,
                    "mod failed to load"
                );
                eprintln!("Mod {name} did not load (Windows error {code}): running without it.");
                if modset::started() {
                    modset::record(dll, Status::Failed);
                }
            }
        }
    }
    loaded
}

/// Loads the mods of the game folder that holds `title_exe`, before the title
/// is mapped: `.dll` and `.asi` files in its `mods\` folder, then in
/// `%LOCALAPPDATA%\revictory\mods` (see the module documentation). Nothing is
/// loaded unless the session set `VICTORY_MODS=1`, and the files the saved
/// selection (`disabled-mods.txt` in the user's data folder) keeps off are
/// left out.
///
/// This is `LoadLibraryExW`, so a mod's `DllMain` and the threads it starts run
/// in the game's process.
pub fn load_mods(title_exe: &Path) {
    let game_dir = title_exe
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let policy = env_policy();
    // Recorded so the in-game Mods page (in `victory-gpu`) discovers the same
    // folders this process loads from, without knowing the title's path.
    modset::set_game_dir(game_dir);
    let dirs = mod_dirs(game_dir);
    let files = modset::start(&dirs, policy.session());
    tracing::debug!(
        ?policy,
        dirs = dirs.len(),
        candidates = files.len(),
        "mods: folder scan done"
    );
    let loaded = load_files(policy, &files, load_library);
    // Kept for `title_mapped`: a mod is only told where the title went if its
    // module (and so its exports) can still be asked.
    LOADED_MODS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(loaded);
}

/// The size the VIctory host ABI gives `TitleInfo` version 1.
///
/// ScriptHook VI's `src/core/host_info.h` declares the same five fields with
/// `static_assert(sizeof(VictoryTitleInfo) == 32)`, and its
/// `victory_on_title_mapped` refuses a `struct_size` smaller than that, so the
/// value is the ABI's and not a recount of this file's fields.
const TITLE_INFO_V1_SIZE: u32 = 32;

/// The ABI version this module sends.
const TITLE_INFO_V1_VERSION: u32 = 1;

/// The mapped title image as `victory_on_title_mapped` receives it (VIctory
/// host ABI, version 1). The fields are `#[repr(C)]` in this order, matching
/// `shvi::VictoryTitleInfo`: `struct_size` and `version` let a later version
/// grow it.
#[repr(C)]
struct TitleInfo {
    struct_size: u32,
    version: u32,
    image_base: *mut core::ffi::c_void,
    image_size: u64,
    exe_path: *const u16,
}

// The ABI is the 64-bit layout above (the title is x86_64): a field added,
// reordered or retyped here must not change the size version 1 documents.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<TitleInfo>() == TITLE_INFO_V1_SIZE as usize);

/// [`TitleInfo`] for version 1: `struct_size` is the ABI's documented size, not
/// a second count of the fields.
fn title_info(image_base: usize, image_size: u64, exe_path: &'static [u16]) -> TitleInfo {
    TitleInfo {
        struct_size: TITLE_INFO_V1_SIZE,
        version: TITLE_INFO_V1_VERSION,
        image_base: image_base as *mut core::ffi::c_void,
        image_size,
        exe_path: exe_path.as_ptr(),
    }
}

/// `int victory_on_title_mapped(const TitleInfo*)`: 0 for accepted.
type TitleMapped = unsafe extern "C" fn(*const TitleInfo) -> i32;

/// The text of `VICTORY_LOAD_DLLS` and upstream's `LARP_LOAD_DLLS`, in that
/// order, when either is set.
fn host_dll_lists() -> impl Iterator<Item = String> {
    ["VICTORY_LOAD_DLLS", "LARP_LOAD_DLLS"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
}

/// The DLLs the lists name, by path, `;`-separated: host DLLs that are not mods
/// in `mods\` but still want the title's image (a `shvi_core.dll` kept
/// elsewhere, say). The lists are an explicit opt-in of their own, so
/// `VICTORY_MODS` does not gate them; `VICTORY_NO_MODS=1` does, and is the one
/// thing that drops them.
fn host_dlls(mods: Mods, lists: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
    if mods == Mods::Disabled {
        tracing::info!("mods: VICTORY_NO_MODS=1, VICTORY_LOAD_DLLS is not read");
        return Vec::new();
    }
    lists
        .into_iter()
        .flat_map(|list| parse_host_dlls(&list))
        .map(absolute)
        .collect()
}

/// [`host_dlls`] from one variable's text: paths separated by `;`, trimmed,
/// empty ones dropped. Pure helper for testing.
fn parse_host_dlls(list: &str) -> Vec<PathBuf> {
    list.split(';')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Tells every loaded mod, and every DLL in `VICTORY_LOAD_DLLS`, where the
/// title was mapped: its image base, its image size and the title executable's
/// path, through `victory_on_title_mapped` if the module exports it. Called
/// after the image is mapped and bound, before any title code runs; a module
/// without the export is skipped, and one that returns non-zero is logged but
/// does not stop the others. `VICTORY_NO_MODS=1` skips this call entirely.
///
/// Ported from gamingwithhomie/larp #594 (`victory_on_title_mapped`, the
/// VIctory host ABI; GPL-3.0-or-later).
pub fn title_mapped(image_base: usize, image_size: u64, exe: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

    let mods = env_policy();
    if mods == Mods::Disabled {
        tracing::info!("mods: VICTORY_NO_MODS=1, victory_on_title_mapped is not called");
        return;
    }
    let mut modules = LOADED_MODS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for path in host_dlls(mods, host_dll_lists()) {
        match load_library(&path) {
            Ok(module) => modules.push((path, module)),
            Err(code) => {
                tracing::warn!(path = %path.display(), error = code, "host DLL failed to load");
                eprintln!(
                    "Host DLL {} did not load (Windows error {code}).",
                    path.display()
                );
            }
        }
    }
    // One mod named in both lists, or loaded twice, is told once.
    let mut seen = HashSet::new();
    modules.retain(|(_, module)| seen.insert(*module));
    if modules.is_empty() {
        return;
    }
    // The ABI lets a DLL keep the pointer for the whole run.
    let exe_wide: &'static [u16] = Vec::leak(
        exe.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<u16>>(),
    );
    let info = title_info(image_base, image_size, exe_wide);
    for (path, module) in modules {
        // SAFETY: `module` is a loaded module's handle and the name is a
        // NUL-terminated ASCII export name.
        let Some(entry) =
            (unsafe { GetProcAddress(module as _, c"victory_on_title_mapped".as_ptr().cast()) })
        else {
            continue;
        };
        // SAFETY: the export's ABI is `int(const TitleInfo*)`, as documented;
        // `info` and the path it points at outlive the call.
        let entry: TitleMapped = unsafe { std::mem::transmute(entry) };
        let rc = unsafe { entry(&info) };
        tracing::info!(path = %path.display(), rc, "victory_on_title_mapped");
        eprintln!(
            "Host DLL {}: victory_on_title_mapped returned {rc}.",
            path.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A file of `bytes` at `path`, making its folder.
    fn touch(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// The file names of `paths`, in order.
    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    /// The file names of what loaded, in order.
    fn loaded_names(loaded: &[(PathBuf, usize)]) -> Vec<String> {
        loaded
            .iter()
            .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn scan_finds_only_dll_and_asi_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        touch(&mods.join("b.asi"), b"");
        touch(&mods.join("a.dll"), b"");
        touch(&mods.join("c.DLL"), b"");
        touch(&mods.join("notes.txt"), b"");
        touch(&mods.join("data.dll.bak"), b"");
        // Not a mod, even though its name ends in `.dll`.
        fs::create_dir_all(mods.join("folder.dll")).unwrap();
        // Not scanned: the loader looks in `mods\` itself, not under it.
        touch(&mods.join("nested").join("inner.asi"), b"");

        assert_eq!(names(&scan(&[mods])), ["a.dll", "b.asi", "c.DLL"]);
    }

    #[test]
    fn scan_loads_one_file_per_name_from_the_first_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let user = tmp.path().join("user");
        touch(&game.join("mods").join("Mod.dll"), b"game");
        touch(&game.join("mods").join("shared.asi"), b"game");
        touch(&user.join("mods").join("mod.DLL"), b"user");
        touch(&user.join("mods").join("shared.ASI"), b"user");
        touch(&user.join("mods").join("only-user.dll"), b"user");

        let found = scan(&[game.join("mods"), user.join("mods")]);
        assert_eq!(
            names(&found),
            ["Mod.dll", "shared.asi", "only-user.dll"],
            "the first folder's copy of a name is kept, then the second folder's own"
        );
        assert_eq!(fs::read(&found[0]).unwrap(), b"game");
        assert_eq!(fs::read(&found[1]).unwrap(), b"game");
    }

    #[test]
    fn scan_skips_a_missing_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("no-such-folder");
        assert!(scan(std::slice::from_ref(&missing)).is_empty());
        touch(&tmp.path().join("mods").join("there.dll"), b"");
        assert_eq!(
            names(&scan(&[missing, tmp.path().join("mods")])),
            ["there.dll"]
        );
    }

    #[test]
    fn mods_load_nothing_by_default() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        touch(&mods.join("a.dll"), b"");
        assert_eq!(
            policy(None, None),
            Mods::Off,
            "an unset VICTORY_MODS is off"
        );
        let mut loads = 0;
        let loaded = load_paths(Mods::Off, &[mods], |_| {
            loads += 1;
            Ok(1)
        });
        assert_eq!(
            loads, 0,
            "the folder scan must not reach the loader by default"
        );
        assert!(loaded.is_empty());
    }

    #[test]
    fn mods_on_scans_and_loads() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        touch(&mods.join("a.dll"), b"");
        let mut loads = 0;
        let loaded = load_paths(Mods::On, &[mods], |_| {
            loads += 1;
            Ok(1)
        });
        assert_eq!(loads, 1);
        assert_eq!(loaded_names(&loaded), ["a.dll"]);
    }

    #[test]
    fn no_mods_beats_the_folder_scan_and_load_dlls() {
        // Both switches written as a session might: NO_MODS wins.
        let both = policy(Some("1"), Some("1"));
        assert_eq!(both, Mods::Disabled);

        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        touch(&mods.join("a.dll"), b"");
        let mut loads = 0;
        let loaded = load_paths(both, &[mods], |_| {
            loads += 1;
            Ok(1)
        });
        assert_eq!(loads, 0, "VICTORY_NO_MODS=1 must beat VICTORY_MODS=1");
        assert!(loaded.is_empty());

        assert!(
            host_dlls(both, [r"C:\shvi\shvi_core.dll".to_owned()]).is_empty(),
            "VICTORY_NO_MODS=1 must beat VICTORY_LOAD_DLLS too"
        );
    }

    #[test]
    fn load_dlls_is_its_own_explicit_opt_in() {
        let named = host_dlls(Mods::Off, [r"C:\shvi\shvi_core.dll".to_owned()]);
        assert_eq!(named, [PathBuf::from(r"C:\shvi\shvi_core.dll")]);
        assert!(
            host_dlls(Mods::Disabled, [r"C:\shvi\shvi_core.dll".to_owned()]).is_empty(),
            "the one thing that drops the list is VICTORY_NO_MODS=1"
        );
    }

    #[test]
    fn no_mods_loads_no_path_without_a_dll() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("mods").join("a.dll"), b"");
        let mut loads = 0;
        let loaded = load_paths(Mods::Disabled, &[tmp.path().join("mods")], |_| {
            loads += 1;
            Ok(0)
        });
        assert_eq!(loads, 0, "VICTORY_NO_MODS=1 must not load anything");
        assert!(loaded.is_empty());
    }

    #[test]
    fn load_paths_loads_the_scan_and_goes_on_after_a_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        touch(&mods.join("a.dll"), b"");
        touch(&mods.join("b.asi"), b"");
        touch(&mods.join("notes.txt"), b"");
        let mut tried = Vec::new();
        let loaded = load_paths(Mods::On, &[mods], |path| {
            tried.push(path.file_name().unwrap().to_string_lossy().into_owned());
            if path.extension().is_some_and(|ext| ext == "asi") {
                Err(5)
            } else {
                Ok(0)
            }
        });
        assert_eq!(tried, ["a.dll", "b.asi"]);
        assert_eq!(loaded_names(&loaded), ["a.dll"]);
    }

    #[test]
    fn host_dll_lists_are_semicolon_separated_paths() {
        assert!(parse_host_dlls("").is_empty());
        assert!(parse_host_dlls("  ;  ;; ").is_empty());
        assert_eq!(
            parse_host_dlls(r" C:\mods\shvi_core.dll ;; D:\x\a.dll "),
            [
                PathBuf::from(r"C:\mods\shvi_core.dll"),
                PathBuf::from(r"D:\x\a.dll")
            ]
        );
    }

    #[test]
    fn the_switches_are_read_as_upstream_spells_them() {
        for value in ["1", " 1 ", "\t1\r\n"] {
            assert!(is_one(Some(value)), "{value:?} is on");
        }
        for value in ["", "0", "2", "true", "no"] {
            assert!(!is_one(Some(value)), "{value:?} is off");
        }
        assert!(!is_one(None));
        assert_eq!(policy(Some("1"), None), Mods::On);
        assert_eq!(policy(None, None), Mods::Off);
        assert_eq!(policy(Some("0"), Some("0")), Mods::Off);
        assert_eq!(policy(Some("1"), Some("0")), Mods::On);
    }

    /// [`LOAD_FLAGS`] is the only flag word `LoadLibraryExW` is given, so
    /// pinning it pins what every mod and host DLL is opened with.
    #[test]
    fn mods_are_opened_with_the_dll_load_dir_search_flags() {
        use windows_sys::Win32::System::LibraryLoader::LOAD_WITH_ALTERED_SEARCH_PATH;

        assert_eq!(
            LOAD_FLAGS,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
        );
        // The values Microsoft documents, so a typo or a renamed constant
        // cannot quietly change the search.
        assert_eq!(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, 0x0000_0100);
        assert_eq!(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, 0x0000_1000);
        assert_eq!(
            LOAD_FLAGS & LOAD_WITH_ALTERED_SEARCH_PATH,
            0,
            "LOAD_LIBRARY_SEARCH_* cannot be combined with LOAD_WITH_ALTERED_SEARCH_PATH"
        );
    }

    /// The flags are accepted for a module opened by its own absolute path in a
    /// folder of its own, and its system dependencies still resolve through
    /// `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`.
    #[test]
    fn a_module_opens_from_its_own_folder_under_the_search_flags() {
        use windows_sys::Win32::Foundation::FreeLibrary;

        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let source = system.join("System32").join("version.dll");
        let tmp = tempfile::tempdir().unwrap();
        let probe = absolute(tmp.path().join("mods-probe.dll"));
        if fs::copy(&source, &probe).is_err() {
            return; // No system module to copy: nothing to prove here.
        }
        let module =
            load_library(&probe).expect("a module in its own folder loads under LOAD_FLAGS");
        assert_ne!(module, 0);
        // SAFETY: `module` is the handle `load_library` returned for our copy.
        assert_ne!(unsafe { FreeLibrary(module as _) }, 0);
    }

    #[test]
    fn title_info_is_the_size_and_layout_the_abi_documents() {
        use std::mem::{offset_of, size_of};

        assert_eq!(size_of::<TitleInfo>(), TITLE_INFO_V1_SIZE as usize);
        assert_eq!(TITLE_INFO_V1_SIZE, 32);
        // `shvi::VictoryTitleInfo`'s field order and offsets on the 64-bit title.
        assert_eq!(offset_of!(TitleInfo, struct_size), 0);
        assert_eq!(offset_of!(TitleInfo, version), 4);
        assert_eq!(offset_of!(TitleInfo, image_base), 8);
        assert_eq!(offset_of!(TitleInfo, image_size), 16);
        assert_eq!(offset_of!(TitleInfo, exe_path), 24);

        let exe: &'static [u16] = Vec::leak(vec![u16::from(b'x'), 0]);
        let info = title_info(0x1_4000_0000, 0x2000, exe);
        assert_eq!(info.struct_size, 32, "the ABI's version 1 size");
        assert_eq!(info.version, 1);
        assert_eq!(info.image_base as usize, 0x1_4000_0000);
        assert_eq!(info.image_size, 0x2000);
        assert_eq!(info.exe_path, exe.as_ptr());
    }

    #[test]
    fn the_user_folder_follows_the_game_folder() {
        let game = PathBuf::from(r"C:\Games\Title");
        let local = PathBuf::from(r"C:\Users\me\AppData\Local");
        assert_eq!(
            mod_dirs_in(&game, Some(local)),
            [
                game.join("mods"),
                PathBuf::from(r"C:\Users\me\AppData\Local\revictory\mods")
            ]
        );
        assert_eq!(mod_dirs_in(&game, None), [game.join("mods")]);
    }
}
