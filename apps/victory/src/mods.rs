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
//!
//! ## `modlist.toml`: enable/disable, order and dependencies
//!
//! A `modlist.toml` in either mods folder (see [`manifest`] for the format and
//! the rules) chooses what the next start loads: entries load in `order` then
//! file-name order, `enabled = false` keeps a mod out, `requires` puts a mod
//! after the mods it needs, and a mod whose requirements are missing,
//! disabled or themselves skipped is skipped with the reason. Files the
//! manifest does not name load afterwards, alphabetically. A dependency cycle
//! makes the manifest unusable, and a missing or invalid manifest means the
//! old behavior — every scanned file loads, in scan order — with one warning.
//!
//! ## Per-mod logs
//!
//! Every mod the loader attempts gets
//! `%LOCALAPPDATA%\revictory\mods-logs\<mod-name>.log`: a header with the
//! ReVIctory and VIctory host ABI versions, the manifest's `version` (if any)
//! and the local time, then the load result or the Windows error. Each log is
//! held to [`MOD_LOG_MAX`] bytes; past that its earlier lines are dropped and
//! one truncation note is left. The main log (and the console) gets one
//! summary line per mod — `mod <name>: loaded`, `...: disabled` or
//! `...: skipped <reason>` — and the per-mod detail stays in the per-mod log.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

mod manifest;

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

/// The folder the per-mod logs are written in:
/// `%LOCALAPPDATA%\revictory\mods-logs`. `None` (no `%LOCALAPPDATA%`) means no
/// per-mod logs; the main log still gets its summary lines.
fn mod_logs_dir_in(local: Option<PathBuf>) -> Option<PathBuf> {
    local.map(|local| local.join("revictory").join(MOD_LOG_DIR))
}

/// Whether `path` ends in `.dll` or `.asi`, in any case.
fn is_mod(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("asi"))
}

/// Whether `name` is one normal file-name component: no folder separators, no
/// `.`/`..`, no drive prefix, not empty.
fn plain_file_name(name: &str) -> bool {
    use std::path::Component;
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Whether `name` is a bare mod file name: one normal component with a `.dll`
/// or `.asi` extension.
fn plain_mod_file_name(name: &str) -> bool {
    plain_file_name(name) && is_mod(Path::new(name))
}

/// The name a summary line and a per-mod log use for a mod: the file stem.
fn mod_name(file: &str) -> String {
    Path::new(file)
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The `.dll` and `.asi` files under `dirs`, in load order: folder by folder,
/// each sorted, one file per name (compared case-insensitively; the first
/// folder's wins). A folder that is missing or cannot be read is skipped, and
/// nothing is loaded here.
///
/// The paths are made absolute so that `LoadLibraryExW` opens exactly that
/// file: a relative path would either go through the process search path or be
/// refused by the [`LOAD_FLAGS`] it is opened with.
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
/// `dirs`, applies a `modlist.toml` found there (see [`manifest`]), and, only
/// when the folder scan is on, loads each mod it says to load with `load`, one
/// by one. A mod that fails does not stop the rest. Returns the paths that
/// loaded.
///
/// The tests' entry point: the real loader is [`load_paths_logged`] with the
/// `%LOCALAPPDATA%` log folder, which a unit test cannot use without touching
/// the environment.
#[cfg(test)]
fn load_paths(
    mods: Mods,
    dirs: &[PathBuf],
    load: impl FnMut(&Path) -> Result<usize, u32>,
) -> Vec<(PathBuf, usize)> {
    load_paths_logged(mods, dirs, None, load)
}

/// [`load_paths`] writing each attempted mod's per-mod log under `logs_dir`
/// (`None` in unit tests that only need the decisions, and on a system without
/// `%LOCALAPPDATA%`).
fn load_paths_logged(
    mods: Mods,
    dirs: &[PathBuf],
    logs_dir: Option<&Path>,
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
    let scanned = scan(dirs);
    if scanned.is_empty() {
        tracing::debug!("mods: no .dll/.asi files in the mods folders");
        return Vec::new();
    }
    let timestamp = local_timestamp();
    let mut loaded = Vec::new();
    for planned in plan(dirs, &scanned) {
        let name = mod_name(&planned.file_name);
        let action = match planned.action.clone() {
            manifest::Action::Load => match load(&planned.path) {
                Ok(module) => {
                    eprintln!("Mod {name} loaded ({}).", planned.path.display());
                    write_mod_log(
                        logs_dir,
                        &planned,
                        &timestamp,
                        &format!("loaded: {}", planned.path.display()),
                    );
                    loaded.push((planned.path.clone(), module));
                    manifest::Action::Load
                }
                Err(code) => {
                    eprintln!(
                        "Mod {name} did not load (Windows error {code}): running without it."
                    );
                    let action =
                        manifest::Action::Skipped(format!("load failed (Windows error {code})"));
                    write_mod_log(
                        logs_dir,
                        &planned,
                        &timestamp,
                        &format!("did not load: Windows error {code}"),
                    );
                    action
                }
            },
            manifest::Action::Disabled => {
                eprintln!("Mod {name} disabled by modlist.toml.");
                manifest::Action::Disabled
            }
            manifest::Action::Skipped(reason) => {
                eprintln!("Mod {name} skipped: {reason}.");
                manifest::Action::Skipped(reason)
            }
        };
        summary(&name, &action);
    }
    loaded
}

/// The loader's decisions: a usable manifest's [`manifest::plan`], or
/// [`manifest::all_load`] with the one warning the fallback logs when the
/// manifest is missing, invalid or has a dependency cycle.
fn plan(dirs: &[PathBuf], scanned: &[PathBuf]) -> Vec<manifest::Planned> {
    match manifest::read(dirs) {
        manifest::Found::Absent => {
            tracing::warn!(
                "mods: no modlist.toml in the mods folders; loading every mod in scan order"
            );
            manifest::all_load(scanned)
        }
        manifest::Found::Invalid(reason) => {
            tracing::warn!("mods: {reason}; loading every mod in scan order");
            manifest::all_load(scanned)
        }
        manifest::Found::Valid {
            path,
            manifest: found,
        } => match manifest::plan(&found, scanned) {
            Ok(planned) => planned,
            Err(error) => {
                tracing::warn!(
                    manifest = %path.display(),
                    %error,
                    "mods: unusable modlist.toml; loading every mod in scan order"
                );
                manifest::all_load(scanned)
            }
        },
    }
}

/// Writes a mod's one main-log summary line: `mod <name>: loaded`, `...:
/// disabled` or `...: skipped <reason>` (a failed load is a skip).
fn summary(name: &str, action: &manifest::Action) {
    let line = action.summary(name);
    match action {
        manifest::Action::Load | manifest::Action::Disabled => tracing::info!("{line}"),
        manifest::Action::Skipped(_) => tracing::warn!("{line}"),
    }
}

/// Loads the mods of the game folder that holds `title_exe`, before the title
/// is mapped: `.dll` and `.asi` files in its `mods\` folder, then in
/// `%LOCALAPPDATA%\revictory\mods` (see the module documentation), in the order
/// a `modlist.toml` asks for. Nothing is loaded unless the session set
/// `VICTORY_MODS=1`.
///
/// This is `LoadLibraryExW`, so a mod's `DllMain` and the threads it starts run
/// in the game's process.
pub fn load_mods(title_exe: &Path) {
    let game_dir = title_exe
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dirs = mod_dirs(game_dir);
    let logs = mod_logs_dir_in(std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
    let loaded = load_paths_logged(env_policy(), &dirs, logs.as_deref(), load_library);
    // Kept for `title_mapped`: a mod is only told where the title went if its
    // module (and so its exports) can still be asked.
    LOADED_MODS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(loaded);
}

/// The cap on one per-mod log: a start appends a few lines, so this is many
/// thousands of starts; past it the earlier lines are dropped.
const MOD_LOG_MAX: u64 = 1 << 20;

/// The one line a per-mod log that outgrew [`MOD_LOG_MAX`] starts with.
const MOD_LOG_TRUNCATED: &str =
    "[mods-logs] this file is held to 1 MiB; the earlier lines were dropped\n";

/// The folder's name under `%LOCALAPPDATA%\revictory`.
const MOD_LOG_DIR: &str = "mods-logs";

/// The `<mod-name>.log` file name for the mod file `mod_file`, or `None` when
/// no safe name can be made.
///
/// Only the file's stem is used, reduced to one plain Windows file name:
/// separators and the other characters Windows refuses become `_`, trailing
/// dots and spaces go, and a reserved device name (`CON`, `COM1`, ...) is
/// prefixed with `_`. The result can only name a file directly in the log
/// folder, never a path through it.
fn mod_log_file_name(mod_file: &str) -> Option<String> {
    if !plain_file_name(mod_file) {
        return None;
    }
    let stem: String = Path::new(mod_file)
        .file_stem()?
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_end_matches(&['.', ' '][..]);
    if stem.is_empty() {
        return None;
    }
    let stem = if is_reserved_file_stem(stem) {
        format!("_{stem}")
    } else {
        stem.to_owned()
    };
    Some(format!("{stem}.log"))
}

/// Whether `stem` is a Windows device name, which cannot be a file name even
/// with an extension: `CON`, `NUL`, `AUX`, `PRN`, `COM1`-`COM9`, `LPT1`-`LPT9`.
fn is_reserved_file_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "NUL" | "AUX" | "PRN") {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        upper.strip_prefix(prefix).is_some_and(|rest| {
            let bytes = rest.as_bytes();
            bytes.len() == 1 && matches!(bytes[0], b'1'..=b'9')
        })
    })
}

/// The local time, `YYYY-MM-DD HH:MM:SS`, for a per-mod log header.
fn local_timestamp() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut time = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: `time` is a valid writable `SYSTEMTIME`.
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

/// The text one attempt appends to a mod's log: a header with the host and ABI
/// versions, the manifest's mod version (if any) and `timestamp`, then
/// `outcome` and a blank line. Pure, so the header is tested without a file.
fn mod_log_text(file_name: &str, version: Option<&str>, timestamp: &str, outcome: &str) -> String {
    format!(
        "=== ReVIctory mod log: {file_name} ===\n\
         host: ReVIctory {} (VIctory host ABI {})\n\
         mod version: {}\n\
         started: {timestamp}\n\
         {outcome}\n\n",
        env!("CARGO_PKG_VERSION"),
        TITLE_INFO_V1_VERSION,
        version.unwrap_or("unknown")
    )
}

/// What appending `block_len` bytes to a per-mod log that holds `existing`
/// bytes does under `cap`: whether the old lines are dropped first (and the
/// one [`MOD_LOG_TRUNCATED`] note written), and how much of the block fits.
/// The file never grows past `cap`; a first write larger than the cap is cut
/// instead of growing one unbounded file.
fn log_fit(existing: u64, block_len: usize, cap: u64) -> (bool, usize) {
    let note = MOD_LOG_TRUNCATED.len() as u64;
    if existing == 0 {
        return (false, (block_len as u64).min(cap) as usize);
    }
    if existing.saturating_add(block_len as u64) <= cap {
        return (false, block_len);
    }
    if cap <= note {
        // No room for the note itself: keep the file bounded and write only
        // what fits, without the note.
        return (false, (block_len as u64).min(cap) as usize);
    }
    let room = cap.saturating_sub(note) as usize;
    (true, block_len.min(room))
}

/// Writes `planned`'s per-mod log under `logs_dir` when there is one: where it
/// cannot be named or written, one warning, and the loader goes on.
fn write_mod_log(
    logs_dir: Option<&Path>,
    planned: &manifest::Planned,
    timestamp: &str,
    outcome: &str,
) {
    let Some(dir) = logs_dir else {
        return;
    };
    let Some(log_file) = mod_log_file_name(&planned.file_name) else {
        tracing::warn!(
            mod_file = %planned.file_name,
            "mods: a per-mod log needs a plain file name; none written for this mod"
        );
        return;
    };
    if let Err(error) = victory_core::ensure_outside_repo(dir) {
        tracing::warn!(
            path = %dir.display(),
            %error,
            "mods: refusing to write the per-mod logs there"
        );
        return;
    }
    let text = mod_log_text(
        &planned.file_name,
        planned.version.as_deref(),
        timestamp,
        outcome,
    );
    if let Err(error) = write_mod_log_file(dir, &log_file, &text) {
        tracing::warn!(
            path = %dir.join(&log_file).display(),
            %error,
            "mods: cannot write the per-mod log"
        );
    }
}

/// Appends `text` to `<logs_dir>/<log_file>` under [`MOD_LOG_MAX`], dropping
/// the earlier lines with one [`MOD_LOG_TRUNCATED`] note when it would not
/// fit. `log_file` comes from [`mod_log_file_name`], so it is one plain file
/// name.
fn write_mod_log_file(logs_dir: &Path, log_file: &str, text: &str) -> std::io::Result<()> {
    write_mod_log_file_capped(logs_dir, log_file, text, MOD_LOG_MAX)
}

/// [`write_mod_log_file`] with the cap passed in, for a small test cap.
fn write_mod_log_file_capped(
    logs_dir: &Path,
    log_file: &str,
    text: &str,
    cap: u64,
) -> std::io::Result<()> {
    debug_assert!(
        plain_file_name(log_file),
        "{log_file:?} must be one file name"
    );
    std::fs::create_dir_all(logs_dir)?;
    let path = logs_dir.join(log_file);
    let existing = std::fs::metadata(&path).map_or(0, |meta| meta.len());
    let (truncate, keep) = log_fit(existing, text.len(), cap);
    let mut open = std::fs::OpenOptions::new();
    open.create(true).write(true);
    if truncate {
        open.truncate(true);
    } else {
        open.append(true);
    }
    let mut file = open.open(&path)?;
    if truncate {
        file.write_all(MOD_LOG_TRUNCATED.as_bytes())?;
    }
    let end = floor_char_boundary(text, keep);
    file.write_all(&text.as_bytes()[..end])?;
    Ok(())
}

/// The largest character boundary at or below `index`: a cap can fall inside
/// a multi-byte character of a lossy path.
fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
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

    /// A game folder with `files` in its `mods\` folder and, when given, a
    /// `modlist.toml`, and the mods loading it tried, in order.
    fn load_folder(manifest: Option<&str>, files: &[&str]) -> (tempfile::TempDir, Vec<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("game").join("mods");
        for file in files {
            touch(&mods.join(file), b"");
        }
        if let Some(text) = manifest {
            fs::write(mods.join("modlist.toml"), text).unwrap();
        }
        let mut tried = Vec::new();
        let loaded = load_paths(Mods::On, &[mods], |path| {
            tried.push(path.file_name().unwrap().to_string_lossy().into_owned());
            Ok(1)
        });
        assert_eq!(loaded.len(), tried.len());
        (tmp, tried)
    }

    #[test]
    fn a_manifest_orders_and_disables_mods() {
        let (_tmp, tried) = load_folder(
            Some(
                r#"
                [[mods]]
                path = "c.dll"
                order = 2

                [[mods]]
                path = "b.dll"
                order = 1
                enabled = false

                [[mods]]
                path = "a.dll"
                order = 1
                "#,
            ),
            &["a.dll", "b.dll", "c.dll"],
        );
        assert_eq!(
            tried,
            ["a.dll", "c.dll"],
            "order then name, the disabled mod left out"
        );
    }

    #[test]
    fn a_manifest_skips_a_dependent_of_a_disabled_mod() {
        let (_tmp, tried) = load_folder(
            Some(
                r#"
                [[mods]]
                path = "base.dll"
                order = 1
                enabled = false

                [[mods]]
                path = "top.asi"
                order = 2
                requires = ["base.dll"]
                "#,
            ),
            &["base.dll", "top.asi"],
        );
        assert!(tried.is_empty(), "top needs a mod that is disabled");
    }

    #[test]
    fn a_missing_manifest_loads_every_mod_in_scan_order() {
        let (_tmp, tried) = load_folder(None, &["b.dll", "a.dll"]);
        assert_eq!(tried, ["a.dll", "b.dll"]);
    }

    #[test]
    fn an_invalid_manifest_loads_every_mod_in_scan_order() {
        let (_tmp, tried) = load_folder(Some("[[mods]]\npath = 7\n"), &["b.dll", "a.dll"]);
        assert_eq!(
            tried,
            ["a.dll", "b.dll"],
            "the old behavior, with a warning"
        );
    }

    #[test]
    fn a_dependency_cycle_loads_every_mod_in_scan_order() {
        let (_tmp, tried) = load_folder(
            Some(
                r#"
                [[mods]]
                path = "a.dll"
                requires = ["b.dll"]

                [[mods]]
                path = "b.dll"
                requires = ["a.dll"]
                "#,
            ),
            &["b.dll", "a.dll"],
        );
        assert_eq!(tried, ["a.dll", "b.dll"]);
    }

    /// A game folder with `a.dll` and `b.dll` (and optionally a manifest) and
    /// a `%LOCALAPPDATA%` stand-in.
    fn load_folder_with_logs(
        manifest: Option<&str>,
        files: &[&str],
        load: impl FnMut(&Path) -> Result<usize, u32>,
    ) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("game").join("mods");
        for file in files {
            touch(&mods.join(file), b"");
        }
        if let Some(text) = manifest {
            fs::write(mods.join("modlist.toml"), text).unwrap();
        }
        let logs = tmp.path().join("local").join("revictory").join("mods-logs");
        load_paths_logged(Mods::On, &[mods], Some(&logs), load);
        (tmp, logs)
    }

    #[test]
    fn a_loaded_mod_gets_a_log_with_its_version_and_time() {
        let (_tmp, logs) = load_folder_with_logs(
            Some(
                r#"
                [[mods]]
                path = "a.dll"
                version = "3.1.4"
                "#,
            ),
            &["a.dll"],
            |_| Ok(1),
        );
        let text = fs::read_to_string(logs.join("a.log")).unwrap();
        assert!(text.contains("=== ReVIctory mod log: a.dll ==="), "{text}");
        assert!(text.contains("mod version: 3.1.4"), "{text}");
        assert!(
            text.contains(&format!("host: ReVIctory {}", env!("CARGO_PKG_VERSION"))),
            "{text}"
        );
        assert!(text.contains("VIctory host ABI 1"), "{text}");
        assert!(text.contains("started: "), "{text}");
        assert!(text.contains("loaded: "), "{text}");
        assert!(
            text.ends_with("\n\n"),
            "the entry ends with the blank line: {text:?}"
        );
    }

    #[test]
    fn a_mod_that_fails_to_load_gets_its_windows_error_in_its_log() {
        let (_tmp, logs) = load_folder_with_logs(None, &["a.dll"], |_| Err(5));
        let text = fs::read_to_string(logs.join("a.log")).unwrap();
        assert!(text.contains("did not load: Windows error 5"), "{text}");
        assert!(text.contains("mod version: unknown"), "{text}");
    }

    #[test]
    fn disabled_and_skipped_mods_get_no_per_mod_log() {
        let (_tmp, logs) = load_folder_with_logs(
            Some(
                r#"
                [[mods]]
                path = "a.dll"
                enabled = false

                [[mods]]
                path = "b.dll"
                requires = ["gone.dll"]
                "#,
            ),
            &["a.dll", "b.dll"],
            |_| Ok(1),
        );
        assert!(!logs.join("a.log").exists(), "a is disabled, not attempted");
        assert!(!logs.join("b.log").exists(), "b is skipped, not attempted");
    }

    #[test]
    fn a_per_mod_log_stays_bounded_with_one_truncation_note() {
        let tmp = tempfile::tempdir().unwrap();
        const CAP: u64 = 512;
        write_mod_log_file_capped(tmp.path(), "a.log", &"a".repeat(100), CAP).unwrap();
        write_mod_log_file_capped(tmp.path(), "a.log", &"b".repeat(100), CAP).unwrap();
        let first = fs::read(tmp.path().join("a.log")).unwrap();
        assert_eq!(first.len(), 200, "both entries fit");
        assert!(!String::from_utf8_lossy(&first).contains(MOD_LOG_TRUNCATED));
        assert_eq!(
            first.iter().filter(|byte| **byte == b'\n').count(),
            0,
            "the blocks have no newlines of their own"
        );

        write_mod_log_file_capped(tmp.path(), "a.log", &"c".repeat(500), CAP).unwrap();
        let text = fs::read_to_string(tmp.path().join("a.log")).unwrap();
        assert_eq!(text.matches(MOD_LOG_TRUNCATED.trim_end()).count(), 1);
        assert!(text.starts_with(MOD_LOG_TRUNCATED), "{text:?}");
        assert_eq!(
            fs::metadata(tmp.path().join("a.log")).unwrap().len(),
            CAP,
            "the file is kept at the cap"
        );
        assert!(text.ends_with(&"c".repeat(512 - MOD_LOG_TRUNCATED.len())));
    }

    #[test]
    fn the_cap_boundary_is_inclusive() {
        // Room for the whole block: appended.
        assert_eq!(log_fit(100, 300, 400), (false, 300));
        // One byte over: the old lines go and the note takes their place.
        assert_eq!(log_fit(100, 301, 400), (true, 301));
        // A block larger than the room after the note is cut to what fits.
        assert_eq!(
            log_fit(399, 1000, 400),
            (true, 400 - MOD_LOG_TRUNCATED.len())
        );
        // A first write is cut to the cap instead of growing an unbounded file.
        assert_eq!(log_fit(0, 5000, 400), (false, 400));
    }

    #[test]
    fn per_mod_log_names_are_plain_file_names() {
        assert_eq!(mod_log_file_name("a.dll").as_deref(), Some("a.log"));
        assert_eq!(mod_log_file_name("Mod.ASI").as_deref(), Some("Mod.log"));
        assert_eq!(
            mod_log_file_name("a:b.dll").as_deref(),
            None,
            "a drive/stream colon is not one plain name"
        );
        for path in [
            r"..\evil.dll",
            "../evil.dll",
            r"sub\a.dll",
            "sub/a.dll",
            "..",
            ".",
            "",
        ] {
            assert_eq!(mod_log_file_name(path), None, "{path:?}");
        }
        // Reserved device names are made usable, never opened as devices.
        assert_eq!(mod_log_file_name("con.dll").as_deref(), Some("_con.log"));
        assert_eq!(mod_log_file_name("Lpt9.asi").as_deref(), Some("_Lpt9.log"));
        assert_eq!(mod_log_file_name("nul.dll").as_deref(), Some("_nul.log"));
        assert_eq!(mod_log_file_name("com0.dll").as_deref(), Some("com0.log"));
    }

    #[test]
    fn the_logs_folder_is_under_the_user_folder() {
        let local = PathBuf::from(r"C:\Users\me\AppData\Local");
        assert_eq!(
            mod_logs_dir_in(Some(local)),
            Some(PathBuf::from(
                r"C:\Users\me\AppData\Local\revictory\mods-logs"
            ))
        );
        assert_eq!(mod_logs_dir_in(None), None);
    }

    #[test]
    fn the_log_header_names_the_host_versions_the_mod_and_the_time() {
        let text = mod_log_text(
            "a.dll",
            Some("1.2.3"),
            "2026-12-09 15:12:03",
            "loaded: C:\\m\\a.dll",
        );
        assert!(
            text.starts_with("=== ReVIctory mod log: a.dll ==="),
            "{text}"
        );
        assert!(text.contains("VIctory host ABI 1"), "{text}");
        assert!(text.contains("mod version: 1.2.3"), "{text}");
        assert!(text.contains("started: 2026-12-09 15:12:03"), "{text}");
        assert!(text.contains("loaded: C:\\m\\a.dll"), "{text}");
        let without = mod_log_text("b.asi", None, "2026-12-09 15:12:03", "loaded: b.asi");
        assert!(without.contains("mod version: unknown"), "{without}");
    }

    #[test]
    fn the_local_timestamp_looks_like_a_date_and_a_time() {
        let stamp = local_timestamp();
        assert_eq!(stamp.len(), "YYYY-MM-DD HH:MM:SS".len(), "{stamp}");
        assert_eq!(stamp.as_bytes()[4], b'-');
        assert_eq!(stamp.as_bytes()[10], b' ');
        assert_eq!(stamp.as_bytes()[13], b':');
    }

    #[test]
    fn a_cap_inside_a_multi_byte_character_still_writes_whole_text() {
        let text = format!("prefix {}", "é".repeat(500));
        // An index in the middle of the first `é` (two bytes).
        let inside = "prefix ".len() + 1;
        assert!(!text.is_char_boundary(inside));
        assert_eq!(floor_char_boundary(&text, inside), "prefix ".len());
        assert_eq!(floor_char_boundary(&text, 0), 0);
        assert_eq!(floor_char_boundary(&text, text.len()), text.len());
    }
}
