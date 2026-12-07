//! The folders of the F10 menu's Storage tab: the shader / pipeline cache
//! folder and the save data folder.
//!
//! Each folder is read before the title starts (`apps/larp` `run.rs`: the
//! key under `[layer]` of the title's settings file, or its variable). This
//! is the menu's way to change the file's value: a native Windows folder
//! dialog, checked by the same rules the start uses
//! (`larp_core::config::cache_dir_at`), and a reset to the default. It takes
//! effect at the next start; the folder in use now is not touched, and no file
//! of the old folder is moved, copied or deleted (saves included).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use larp_core::config::{PipelinesFrom, pipelines_override};

/// Which folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// The compiled pipelines (`pipeline_cache_dir`).
    Cache,
    /// The game saves (`saves_dir`).
    Saves,
}

impl Kind {
    /// The key in the settings file's `[layer]` section.
    pub(super) fn key(self) -> &'static str {
        match self {
            Kind::Cache => "pipeline_cache_dir",
            Kind::Saves => "saves_dir",
        }
    }

    /// The variable that wins over the file.
    pub(super) fn env(self) -> &'static str {
        match self {
            Kind::Cache => "LARP_PIPELINE_CACHE_DIR",
            Kind::Saves => "LARP_SAVES_DIR",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Kind::Cache => larp_core::i18n::text("storage.cache.label"),
            Kind::Saves => larp_core::i18n::text("storage.saves.label"),
        }
    }

    /// What the default folder is called in the menu.
    pub(super) fn default_name(self) -> &'static str {
        match self {
            Kind::Cache => larp_core::i18n::text("storage.cache.default_name"),
            Kind::Saves => larp_core::i18n::text("storage.saves.default_name"),
        }
    }

    /// The folder in use this run.
    pub(super) fn in_use(self) -> Option<PathBuf> {
        match self {
            Kind::Cache => IN_USE.get().cloned(),
            Kind::Saves => {
                let title = crate::runtime::title();
                (!title.storage.as_os_str().is_empty()).then(|| title.saves())
            }
        }
    }
}

/// What the folder of the next start comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    /// Neither is set: the `pipelines` folder of the cache.
    Default,
    /// `pipeline_cache_dir` in `settings.ini`.
    Settings,
    /// `LARP_PIPELINE_CACHE_DIR`: fixed, the menu does not change it.
    Env,
}

impl Source {
    pub(super) fn label(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::Settings => "settings.ini",
            Source::Env => "env variable",
        }
    }
}

/// The folder the next start asks for (`None`: the default) and what asks.
pub(super) fn wanted(env: Option<&OsStr>, setting: Option<&str>) -> (Option<PathBuf>, Source) {
    // Both folders follow the same rules (`saves_override` is the same).
    match pipelines_override(env, setting) {
        Some((dir, PipelinesFrom::Env)) => (Some(dir), Source::Env),
        Some((dir, PipelinesFrom::Settings)) => (Some(dir), Source::Settings),
        None => (None, Source::Default),
    }
}

/// Folders a saves folder must not be, or be inside, and that must not be
/// the saves folder: the cache (players are told to delete it), the
/// pipelines folder, the title's storage and the game folder.
#[derive(Clone, Debug, Default)]
pub struct StoragePlaces {
    pub cache_root: PathBuf,
    pub pipelines: PathBuf,
    pub storage: PathBuf,
    pub game: PathBuf,
    pub default_saves: PathBuf,
}

static PLACES: Mutex<Option<StoragePlaces>> = Mutex::new(None);

/// Remember where this run keeps its cache, pipelines, storage and game, for
/// the Storage tab's checks.
pub fn remember_storage_places(places: StoragePlaces) {
    *PLACES.lock().unwrap_or_else(|e| e.into_inner()) = Some(places);
}

fn places() -> StoragePlaces {
    PLACES.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// Why `dir` cannot be the folder of `kind`, if it overlaps a folder it
/// must stay apart from.
fn overlap_reason(kind: Kind, dir: &Path) -> Option<String> {
    let places = places();
    let mut reserved: Vec<(&str, PathBuf)> = Vec::new();
    match kind {
        Kind::Saves => {
            reserved.push(("the cache", places.cache_root));
            reserved.push(("the pipelines folder", places.pipelines));
            reserved.push(("the title's storage", places.storage));
            reserved.push(("the game folder", places.game));
        }
        Kind::Cache => {
            reserved.push(("the saves folder", places.default_saves));
            if let Some(saves) = Kind::Saves.in_use() {
                reserved.push(("the saves folder in use", saves));
            }
            // The saves folder written for the next start, if it differs.
            let settings = crate::runtime::title().settings_file();
            let setting = crate::settings::layer_value_checked(&settings, "saves_dir").ok().flatten();
            let env = std::env::var_os("LARP_SAVES_DIR");
            if let Some((dir, _)) = larp_core::config::saves_override(env.as_deref(), setting.as_deref()) {
                reserved.push(("the saves folder of the next start", dir));
            }
        }
    }
    for (what, other) in reserved {
        if other.as_os_str().is_empty() {
            continue;
        }
        if larp_core::config::folders_overlap(dir, &other) {
            return Some(format!("{} overlaps {what} ({})", dir.display(), other.display()));
        }
    }
    None
}

/// The saves folder when none is chosen.
pub(super) fn default_saves() -> Option<PathBuf> {
    let title = crate::runtime::title();
    (!title.storage.as_os_str().is_empty()).then(|| title.default_saves())
}

/// The folder the pipelines are kept in this run, set by `use_shader_cache`.
static IN_USE: OnceLock<PathBuf> = OnceLock::new();

/// The run's pipelines folder is `dir`.
pub(crate) fn in_use_is(dir: PathBuf) {
    let _ = IN_USE.set(dir);
}

/// `dir` as it can be written to the file and used: it must be writable as an
/// ini value (a `;` or `#` would start a comment) and pass the start's own
/// rules (outside the source tree, can be made). Made if it is not there.
pub(super) fn validate(kind: Kind, dir: &Path) -> Result<PathBuf, String> {
    if dir.to_str().is_none() {
        return Err("this folder's path is not valid Unicode, so it cannot be written to settings.ini".to_owned());
    }
    if dir.to_string_lossy().contains([';', '#']) {
        return Err(format!(
            "a folder with ; or # in its path cannot be saved in settings.ini (set {} instead)",
            kind.env()
        ));
    }
    if kind == Kind::Saves {
        larp_core::config::check_saves_path(dir).map_err(|e| format!("{e:#}"))?;
    }
    if let Some(why) = overlap_reason(kind, dir) {
        return Err(why);
    }
    let made = match kind {
        Kind::Cache => larp_core::config::cache_dir_at(dir),
        // The same rules as `larp run`'s start (absolute, not a drive root).
        Kind::Saves => larp_core::config::saves_dir_at(dir),
    }
    .map_err(|e| format!("{e:#}"))?;
    if let Some(why) = overlap_reason(kind, &made) {
        return Err(why);
    }
    Ok(made)
}

/// `text` in at most `width` characters, its end kept (`...` before it).
pub(super) fn shorten(text: &str, width: usize) -> String {
    let n = text.chars().count();
    if n <= width {
        return text.to_owned();
    }
    let keep = width.saturating_sub(3);
    let tail: String = text.chars().skip(n - keep).collect();
    format!("...{tail}")
}

/// The folder dialog's state: it runs on a thread of its own, so that the
/// title's and the renderer's threads never wait for it.
#[derive(Default)]
enum Pick {
    #[default]
    Idle,
    Running(Kind),
    /// The result: the folder chosen, none if it was cancelled, or why not.
    Done(Kind, Result<Option<PathBuf>, String>),
}

static PICK: Mutex<Pick> = Mutex::new(Pick::Idle);

fn pick_state() -> std::sync::MutexGuard<'static, Pick> {
    PICK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the folder dialog is open. The menu takes all input meanwhile.
pub(super) fn picking() -> bool {
    matches!(*pick_state(), Pick::Running(_))
}

/// Which folder the open dialog is for.
pub(super) fn picking_kind() -> Option<Kind> {
    match *pick_state() {
        Pick::Running(kind) => Some(kind),
        _ => None,
    }
}

/// The dialog's result, once, if it has ended.
pub(super) fn take_picked() -> Option<(Kind, Result<Option<PathBuf>, String>)> {
    let mut state = pick_state();
    if matches!(*state, Pick::Done(..)) {
        match std::mem::take(&mut *state) {
            Pick::Done(kind, result) => Some((kind, result)),
            _ => None,
        }
    } else {
        None
    }
}

/// Opens the folder dialog (starting in `start`, if it is a folder) on its own
/// thread. False if it is open already or its thread cannot start.
pub(super) fn start_picker(kind: Kind, start: Option<PathBuf>) -> bool {
    {
        let mut state = pick_state();
        if !matches!(*state, Pick::Idle) {
            return false;
        }
        *state = Pick::Running(kind);
    }
    let owner = game_window();
    let spawned = std::thread::Builder::new().name("larp-folder-dialog".into()).spawn(move || {
        let result = std::panic::catch_unwind(|| pick_folder(kind, owner, start.as_deref()))
            .unwrap_or_else(|_| Err("the folder dialog failed".to_owned()));
        // Checked here, on the dialog's thread: creating the folder and
        // comparing it with the cache must not run on the menu's thread.
        let result = match result {
            Ok(Some(dir)) => validate(kind, &dir).map(Some),
            other => other,
        };
        *pick_state() = Pick::Done(kind, result);
    });
    if spawned.is_err() {
        *pick_state() = Pick::Idle;
        return false;
    }
    true
}

/// Shows `dir` in Windows Explorer, from a thread of its own (nothing waits
/// for it). A folder that is not there is refused with a short reason.
pub(super) fn open_in_explorer(dir: &Path) -> Result<(), String> {
    let dir = dir.to_path_buf();
    std::thread::Builder::new()
        .name("larp-open-folder".into())
        .spawn(move || {
            if !dir.is_dir() {
                report_explorer(format!("{} does not exist (yet).", dir.display()));
                return;
            }
            if let Err(e) = show_in_explorer(&dir) {
                tracing::warn!("settings: Explorer did not open {} ({e})", dir.display());
                report_explorer(e);
            }
        })
        .map(|_| ())
        .map_err(|e| format!("could not start: {e}"))
}

static EXPLORER_NOTE: Mutex<Option<String>> = Mutex::new(None);
static EXPLORER_REPORTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn report_explorer(note: String) {
    *explorer_note() = Some(note);
    EXPLORER_REPORTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

fn explorer_note() -> std::sync::MutexGuard<'static, Option<String>> {
    EXPLORER_NOTE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A failure from the Explorer thread, once.
pub(super) fn take_explorer_note() -> Option<String> {
    explorer_note().take()
}

/// Opens `dir` with the shell (`ShellExecuteW`), not a command line, so a
/// path with a comma is not split and the system's Explorer is used.
#[cfg(windows)]
fn show_in_explorer(dir: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            verb: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }
    let file: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "explore".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both strings are zero-ended and live for the call.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if r > 32 {
        Ok(())
    } else {
        Err(format!("Explorer did not open {} (code {r})", dir.display()))
    }
}

#[cfg(not(windows))]
fn show_in_explorer(dir: &Path) -> Result<(), String> {
    Err(format!("no Explorer on this host ({})", dir.display()))
}

/// The window the dialog belongs to: the foreground window if it is ours (the
/// menu was just used in it), else none.
#[cfg(windows)]
fn game_window() -> isize {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries; the handle is only passed on.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() { hwnd as isize } else { 0 }
    }
}

#[cfg(not(windows))]
fn game_window() -> isize {
    0
}

/// The native folder picker (`IFileOpenDialog`, `FOS_PICKFOLDERS`): the path
/// chosen, `None` if cancelled.
#[cfg(windows)]
fn pick_folder(kind: Kind, owner: isize, start: Option<&Path>) -> Result<Option<PathBuf>, String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
        IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, PCWSTR, w};

    const ERROR_CANCELLED: u32 = 1223;
    // SAFETY: COM on a thread of its own, initialised and uninitialised here;
    // every interface is released before `CoUninitialize`.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if init.is_err() {
            return Err(format!("COM did not start ({init:?})"));
        }
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let options = dialog.GetOptions()?;
            dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            let title = match kind {
                Kind::Cache => w!("Shader cache folder (used from the next start)"),
                Kind::Saves => w!("Save data folder (used from the next start; saves are not copied)"),
            };
            dialog.SetTitle(title)?;
            if let Some(start) = start {
                let wide: Vec<u16> = start.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            let parent = (owner != 0).then_some(HWND(owner as *mut core::ffi::c_void));
            if let Err(e) = dialog.Show(parent) {
                if e.code() == HRESULT::from_win32(ERROR_CANCELLED) {
                    return Ok(None);
                }
                return Err(e);
            }
            let item = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(OsString::from_wide(name.as_wide()));
            CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
            Ok(Some(path))
        })();
        CoUninitialize();
        result.map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
fn pick_folder(_kind: Kind, _owner: isize, _start: Option<&Path>) -> Result<Option<PathBuf>, String> {
    Err("no folder dialog on this host".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wanted_says_what_asks_and_the_environment_wins() {
        assert_eq!(wanted(None, None), (None, Source::Default));
        assert_eq!(wanted(None, Some("default")), (None, Source::Default));
        assert_eq!(
            wanted(None, Some(r"E:\pso")),
            (Some(PathBuf::from(r"E:\pso")), Source::Settings)
        );
        assert_eq!(
            wanted(Some(OsStr::new(r"D:\env")), Some(r"E:\pso")),
            (Some(PathBuf::from(r"D:\env")), Source::Env)
        );
        assert_eq!(wanted(Some(OsStr::new("")), None), (None, Source::Default));
    }

    #[test]
    fn a_path_that_an_ini_value_cannot_hold_is_refused_before_anything_is_made() {
        for kind in [Kind::Cache, Kind::Saves] {
            for bad in [r"D:\a;b", r"D:\a#b"] {
                let e = validate(kind, Path::new(bad)).unwrap_err();
                assert!(e.contains("cannot be saved"), "{bad}: {e}");
                // The advice names this folder's own variable.
                assert!(e.contains(kind.env()), "{bad}: {e}");
            }
        }
    }

    #[test]
    fn a_folder_is_made_and_a_file_is_refused() {
        let root = std::env::temp_dir().join(format!("larp-cachedir-{}", std::process::id()));
        let made = validate(Kind::Cache, &root.join("a").join("pipelines")).expect("a folder under the temporary folder");
        assert!(made.is_dir());
        let file = root.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(validate(Kind::Cache, &file.join("pipelines")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_root_is_refused_for_the_saves_only() {
        let e = validate(Kind::Saves, Path::new(r"E:\")).unwrap_err();
        assert!(e.contains("drive root"), "{e}");
        // Compiled pipelines may sit on a drive's top level; its check is not run
        // here (it would create folders on the drive): only the rule is.
        assert!(larp_core::config::saves_dir_at(Path::new(r"E:\")).is_err());
    }

    #[test]
    fn each_folder_has_its_own_key_and_variable() {
        assert_eq!((Kind::Cache.key(), Kind::Cache.env()), ("pipeline_cache_dir", "LARP_PIPELINE_CACHE_DIR"));
        assert_eq!((Kind::Saves.key(), Kind::Saves.env()), ("saves_dir", "LARP_SAVES_DIR"));
        assert!(crate::settings::LAYER_KEYS.contains(&Kind::Saves.key()));
    }

    #[test]
    fn a_folder_that_is_not_there_is_not_opened() {
        let before = EXPLORER_REPORTS.load(std::sync::atomic::Ordering::SeqCst);
        let started = open_in_explorer(Path::new(r"Z:\no\such\folder"));
        assert!(started.is_ok(), "{started:?}");
        let mut reported = false;
        for _ in 0..100 {
            if EXPLORER_REPORTS.load(std::sync::atomic::Ordering::SeqCst) > before {
                reported = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(reported, "the Explorer thread reports a missing folder");
        if let Some(note) = take_explorer_note() {
            assert!(note.contains("does not exist"), "{note}");
        }
    }

    #[test]
    fn long_paths_keep_their_end() {
        assert_eq!(shorten("D:\\pso", 10), "D:\\pso");
        assert_eq!(shorten("D:\\games\\cache\\pipelines", 12), "...pipelines");
        assert_eq!(shorten("abcdef", 6), "abcdef");
    }

    #[test]
    fn the_dialog_state_is_taken_once() {
        *pick_state() = Pick::Done(Kind::Saves, Ok(Some(PathBuf::from("X"))));
        assert!(!picking());
        assert_eq!(take_picked(), Some((Kind::Saves, Ok(Some(PathBuf::from("X"))))));
        assert_eq!(take_picked(), None);
        assert!(matches!(*pick_state(), Pick::Idle));
    }

    #[test]
    fn validate_refuses_overlapping_saves_folder_before_creating_it() {
        let root = std::env::temp_dir().join(format!("larp-folders-overlap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        remember_storage_places(StoragePlaces {
            cache_root: cache.clone(),
            ..Default::default()
        });
        let candidate = cache.join("nested-saves");
        let err = validate(Kind::Saves, &candidate).unwrap_err();
        remember_storage_places(StoragePlaces::default());
        assert!(err.contains("overlaps"), "{err}");
        assert!(!candidate.exists(), "overlapping folder must not be created on disk");
        let _ = std::fs::remove_dir_all(&root);
    }
}
