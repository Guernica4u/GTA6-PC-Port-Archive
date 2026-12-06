//! Native `.dll`/`.asi` mod loader for `victory`.
//!
//! Ported from gamingwithhomie/larp mods.rs + #594 (GPL-3.0-or-later).
//!
//! Every `.dll` and `.asi` in the game folder's `mods\` folder and then in
//! `%LOCALAPPDATA%\revictory\mods` is loaded into this process before the
//! title is mapped, so that a mod is already running while the title starts
//! (a file of the same name in both folders is loaded once, from the game
//! folder). `VICTORY_NO_MODS=1` loads none of them.
//!
//! **Those files are arbitrary code and the loader is on by default:** whatever
//! they contain runs in the game's process with the game's privileges. That is
//! the feature, as upstream: the opt-out is `VICTORY_NO_MODS=1`, not an opt-in.
//!
//! The folders are scanned by [`scan`], which only returns paths; [`load_paths`]
//! hands those paths to a loader function, which [`load_mods`] sets to
//! `LoadLibraryW`. The split keeps the folder rules — `.dll`/`.asi` only, a
//! missing folder is fine, one file per name — unit-testable without a real DLL
//! in the tree.
//!
//! Not every mod has to find the title itself: once the title is mapped and
//! before any of its code runs, every loaded mod and every DLL named in
//! `VICTORY_LOAD_DLLS` (`;`-separated, `LARP_LOAD_DLLS` read too) that exports
//! `victory_on_title_mapped` is told where the title was mapped (the VIctory
//! host ABI, version 1, [`title_mapped`]). ScriptHook VI's `shvi_core.dll` uses
//! that to install its hooks; a plain trainer can ignore it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The mods that loaded, as their paths and module handles, so that
/// [`title_mapped`] can find `victory_on_title_mapped` in them.
static LOADED_MODS: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

/// `LoadLibraryW` of a file, by its path: the module's handle, or the Windows
/// error code.
fn load_library(path: &Path) -> Result<usize, u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        // SAFETY: `LoadLibraryW` sets the thread's last error on failure.
        Err(unsafe { GetLastError() })
    } else {
        Ok(handle as usize)
    }
}

/// `VICTORY_NO_MODS=1` (surrounding blanks allowed, as upstream): the opt-out.
/// No other value — `0`, an empty value, unset — disables mods.
fn disabled(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim() == "1")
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
fn is_mod(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("asi"))
}

/// The `.dll` and `.asi` files under `dirs`, in load order: folder by folder,
/// each sorted, one file per name (compared case-insensitively; the first
/// folder's wins). A folder that is missing or cannot be read is skipped, and
/// nothing is loaded here.
///
/// The paths are made absolute so that `LoadLibraryW` opens exactly that file:
/// a relative path would go through the DLL search path, where another copy of
/// the name could win.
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
                found.push(std::path::absolute(&path).unwrap_or(path));
            }
        }
    }
    found
}

/// The loader's flow with its two impure ends passed in: `no_mods` (the
/// environment's switch, read in [`load_mods`]) and `load` (`LoadLibraryW`).
/// Scans `dirs`, and unless `no_mods`, loads each path with `load`, one by
/// one. A mod that fails does not stop the rest. Returns the paths that
/// loaded.
fn load_paths(
    no_mods: bool,
    dirs: &[PathBuf],
    mut load: impl FnMut(&Path) -> Result<usize, u32>,
) -> Vec<(PathBuf, usize)> {
    if no_mods {
        tracing::info!("mods: VICTORY_NO_MODS=1, none loaded");
        return Vec::new();
    }
    let mut loaded = Vec::new();
    for dll in scan(dirs) {
        let name = dll
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        match load(&dll) {
            Ok(module) => {
                tracing::info!(mod_name = %name, path = %dll.display(), "mod loaded");
                eprintln!("Mod {name} loaded ({}).", dll.display());
                loaded.push((dll, module));
            }
            Err(code) => {
                tracing::warn!(
                    mod_name = %name,
                    path = %dll.display(),
                    error = code,
                    "mod failed to load"
                );
                eprintln!("Mod {name} did not load (Windows error {code}): running without it.");
            }
        }
    }
    loaded
}

/// Loads the mods of the game folder that holds `title_exe`, before the title
/// is mapped: `.dll` and `.asi` files in its `mods\` folder, then in
/// `%LOCALAPPDATA%\revictory\mods` (see the module documentation).
///
/// This is `LoadLibraryW`, so a mod's `DllMain` and the threads it starts run
/// in the game's process. `VICTORY_NO_MODS=1` loads none of them.
pub fn load_mods(title_exe: &Path) {
    let game_dir = title_exe
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let loaded = load_paths(
        disabled(std::env::var("VICTORY_NO_MODS").ok().as_deref()),
        &mod_dirs(game_dir),
        load_library,
    );
    // Kept for `title_mapped`: a mod is only told where the title went if its
    // module (and so its exports) can still be asked.
    LOADED_MODS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(loaded);
}

/// The mapped title image as `victory_on_title_mapped` receives it (VIctory
/// host ABI, version 1). The fields are `#[repr(C)]` in this order; `version`
/// is 1 and `struct_size` lets a later version grow.
#[repr(C)]
struct TitleInfo {
    struct_size: u32,
    version: u32,
    image_base: *mut core::ffi::c_void,
    image_size: u64,
    exe_path: *const u16,
}

/// `int victory_on_title_mapped(const TitleInfo*)`: 0 for accepted.
type TitleMapped = unsafe extern "C" fn(*const TitleInfo) -> i32;

/// The DLLs `VICTORY_LOAD_DLLS` (and upstream's `LARP_LOAD_DLLS`) name, by
/// path, `;`-separated: host DLLs that are not mods in `mods\` but still want
/// the title's image (a `shvi_core.dll` kept elsewhere, say).
fn extra_host_dlls() -> Vec<PathBuf> {
    ["VICTORY_LOAD_DLLS", "LARP_LOAD_DLLS"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
        .flat_map(|list| parse_host_dlls(&list))
        .collect()
}

/// [`extra_host_dlls`] from one variable's text: paths separated by `;`,
/// trimmed, empty ones dropped. Pure helper for testing.
fn parse_host_dlls(list: &str) -> Vec<PathBuf> {
    list.split(';')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Tells every loaded mod, and every DLL in [`extra_host_dlls`], where the
/// title was mapped: its image base, its image size and the title executable's
/// path, through `victory_on_title_mapped` if the module exports it. Called
/// after the image is mapped and bound, before any title code runs; a module
/// without the export is skipped, and one that returns non-zero is logged but
/// does not stop the others.
///
/// Ported from gamingwithhomie/larp #594 (`victory_on_title_mapped`, the
/// VIctory host ABI; GPL-3.0-or-later).
pub fn title_mapped(image_base: usize, image_size: u64, exe: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

    let mut modules = LOADED_MODS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for path in extra_host_dlls() {
        match load_library(&path) {
            Ok(module) => modules.push((path, module)),
            Err(code) => {
                tracing::warn!(path = %path.display(), error = code, "host DLL failed to load");
                eprintln!("Host DLL {} did not load (Windows error {code}).", path.display());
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
    let exe_wide: &'static [u16] =
        Vec::leak(exe.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>());
    let info = TitleInfo {
        struct_size: std::mem::size_of::<TitleInfo>() as u32,
        version: 1,
        image_base: image_base as *mut core::ffi::c_void,
        image_size,
        exe_path: exe_wide.as_ptr(),
    };
    for (path, module) in modules {
        // SAFETY: `module` is a loaded module's handle and the name is a
        // NUL-terminated ASCII export name.
        let Some(entry) = (unsafe { GetProcAddress(module as _, c"victory_on_title_mapped".as_ptr().cast()) })
        else {
            continue;
        };
        // SAFETY: the export's ABI is `int(const TitleInfo*)`, as documented;
        // `info` and the path it points at outlive the call.
        let entry: TitleMapped = unsafe { std::mem::transmute(entry) };
        let rc = unsafe { entry(&info) };
        tracing::info!(path = %path.display(), rc, "victory_on_title_mapped");
        eprintln!("Host DLL {}: victory_on_title_mapped returned {rc}.", path.display());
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
        assert!(scan(&[missing.clone()]).is_empty());
        touch(&tmp.path().join("mods").join("there.dll"), b"");
        assert_eq!(
            names(&scan(&[missing, tmp.path().join("mods")])),
            ["there.dll"]
        );
    }

    #[test]
    fn no_mods_loads_no_path_without_a_dll() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("mods").join("a.dll"), b"");
        let mut loads = 0;
        let loaded = load_paths(true, &[tmp.path().join("mods")], |_| {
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
        let loaded = load_paths(false, &[mods], |path| {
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

    /// The file names of what loaded, in order.
    fn loaded_names(loaded: &[(PathBuf, usize)]) -> Vec<String> {
        loaded
            .iter()
            .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn host_dll_lists_are_semicolon_separated_paths() {
        assert!(parse_host_dlls("").is_empty());
        assert!(parse_host_dlls("  ;  ;; ").is_empty());
        assert_eq!(
            parse_host_dlls(r" C:\mods\shvi_core.dll ;; D:\x\a.dll "),
            [PathBuf::from(r"C:\mods\shvi_core.dll"), PathBuf::from(r"D:\x\a.dll")]
        );
    }

    #[test]
    fn no_mods_is_the_switch_read_as_upstream() {
        for value in ["1", " 1 ", "\t1\r\n"] {
            assert!(disabled(Some(value)), "{value:?} disables mods");
        }
        for value in ["", "0", "2", "true", "no"] {
            assert!(!disabled(Some(value)), "{value:?} loads mods");
        }
        assert!(!disabled(None));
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
