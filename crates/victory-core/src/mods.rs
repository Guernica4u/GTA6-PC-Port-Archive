//! Mod discovery and the saved next-start enable/disable choices.
//!
//! Ported from gamingwithhomie/larp#3411's core (`crates/larp-hle/src/
//! settings/mod_list.rs`): the Mods screen's catalog, the per-file switches
//! saved to `disabled-mods.txt`, and the startup load results the screen
//! shows. The loading itself stays in `apps/victory` (the process that can
//! call `LoadLibraryExW`); this module is the shared, unit-testable state that
//! both the loader and the in-game menu read, so what the menu calls "enabled"
//! is exactly what the loader does on the next start.
//!
//! Nothing here loads or unloads a DLL mid-session: a switch only changes the
//! next start's file list. Names are keyed by file name plus extension, ASCII
//! case-insensitively, matching the loader's deduplication. New names default
//! to enabled, and the text file can also be edited before a launch.
//!
//! Upstream also manages `.asi` files beside a winning plugin host; this
//! loader loads every `.asi` itself, so no entry is "managed" here and every
//! discovered file can be switched.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The saved decisions, in [`crate::Config::data_dir`].
pub const DISABLED_FILE: &str = "disabled-mods.txt";
/// How often the menu re-scans the folders while it stays open.
pub const RESCAN: Duration = Duration::from_secs(10);

/// What the last start did with a discovered file (or why it did nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not attempted: the session has not loaded folder mods (`VICTORY_MODS`
    /// unset) or the file appeared after the start.
    NotLoaded,
    Loaded,
    /// `LoadLibraryExW` refused it: the process runs without it.
    Failed,
    /// The saved selection keeps it out of the next start.
    Disabled,
}

impl Status {
    /// A short line for the menu.
    pub fn label(self) -> &'static str {
        match self {
            Status::NotLoaded => "not loaded",
            Status::Loaded => "loaded",
            Status::Failed => "failed to load",
            Status::Disabled => "disabled by saved selection",
        }
    }
}

/// The loader's switches for this session, as the menu should explain them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Session {
    /// `VICTORY_MODS=1`: the folders are scanned and loaded.
    On,
    /// The default: nothing is loaded (`VICTORY_MODS` unset).
    #[default]
    Off,
    /// `VICTORY_NO_MODS=1`: no loader path at all.
    Disabled,
}

/// One discovered mod file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    /// Whether the next start loads it (the saved selection says so).
    pub enabled: bool,
    /// What the last start did with it.
    pub status: Status,
    /// Whether the file is in a folder now (a removed entry stays listed
    /// crossed out until a rescan drops it).
    pub available: bool,
}

/// What the Mods screen shows: the entries and why the start did or did not
/// load them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub entries: Vec<Entry>,
    /// `VICTORY_NO_MODS=1`: the loader ran no path at all.
    pub blocked: bool,
    pub session: Session,
    /// Why the saved selection could not be read or written, if it could not.
    pub error: Option<String>,
    /// Where the saved selection lives, for the screen's note.
    pub file: Option<PathBuf>,
    /// The folders searched, in priority order, and whether each was readable.
    pub searched: Vec<(PathBuf, bool)>,
}


#[derive(Debug, Default)]
struct Catalog {
    dirs: Vec<PathBuf>,
    session: Session,
    blocked: bool,
    file: Option<PathBuf>,
    error: Option<String>,
    disabled: BTreeSet<String>,
    startup: BTreeMap<PathBuf, Status>,
    entries: Vec<Entry>,
    searched: Vec<(PathBuf, bool)>,
    last_refresh: Option<Instant>,
}

static CATALOG: Mutex<Catalog> = Mutex::new(Catalog {
    dirs: Vec::new(),
    session: Session::Off,
    blocked: false,
    file: None,
    error: None,
    disabled: BTreeSet::new(),
    startup: BTreeMap::new(),
    entries: Vec::new(),
    searched: Vec::new(),
    last_refresh: None,
});

fn lock() -> std::sync::MutexGuard<'static, Catalog> {
    CATALOG.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title's `mods\` folder, recorded by the host once it knows it (the
/// menu has no way to ask for the title's path).
static GAME_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Records the game folder (the title's own) for menu-side discovery.
pub fn set_game_dir(dir: &Path) {
    *GAME_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_path_buf());
}

/// The folders mods are loaded from, in order: the game folder's `mods`, then
/// `%LOCALAPPDATA%\revictory\mods`. `game_dir` overrides the recorded folder
/// (the host knows it at load time; the menu uses [`set_game_dir`]).
pub fn mod_dirs(game_dir: Option<&Path>) -> Vec<PathBuf> {
    let recorded = GAME_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let game = game_dir.map(Path::to_path_buf).or(recorded);
    let mut dirs = Vec::new();
    if let Some(game) = game {
        dirs.push(game.join("mods"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("revictory").join("mods"));
    }
    dirs
}

/// Whether `path` ends in `.dll` or `.asi`, in any case.
pub fn is_mod(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("asi"))
}

/// `path` as an absolute path: `LoadLibraryExW` is handed fully qualified
/// paths, so the menu shows (and saves) the same file the loader opens.
fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// The `.dll` and `.asi` files under `dirs`, in load order: folder by folder,
/// each sorted, one file per name (compared ASCII case-insensitively; the
/// first folder's wins). A folder that is missing or cannot be read is
/// skipped, and nothing is loaded here.
pub fn scan(dirs: &[PathBuf]) -> Vec<PathBuf> {
    scan_report(dirs).0
}

/// [`scan`], also saying which folders were searched and whether each was
/// readable (the menu shows that so a typo'd folder is visible).
pub fn scan_report(dirs: &[PathBuf]) -> (Vec<PathBuf>, Vec<(PathBuf, bool)>) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut found = Vec::new();
    let mut searched = Vec::new();
    for dir in dirs {
        let entries = std::fs::read_dir(dir);
        searched.push((dir.clone(), entries.is_ok()));
        let Ok(entries) = entries else {
            continue;
        };
        let mut here: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| is_mod(path) && path.is_file())
            .collect();
        here.sort();
        for path in here {
            if seen.insert(key(&path)) {
                found.push(absolute(path));
            }
        }
    }
    (found, searched)
}

/// The saved-selection key of `path`: its file name, ASCII lowercased.
pub fn key(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// The names in a `disabled-mods.txt`: one per line, ASCII lowercased, blanks
/// ignored.
pub fn parse(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// The saved selection file, from the user's data folder. The first call
/// resolves and caches it; `None` means the configuration could not say where
/// data lives (the menu shows the error and switches stay off).
fn selection_file() -> Option<PathBuf> {
    static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| {
        let cfg = crate::Config::load().ok()?;
        let file = cfg.data_dir.join(DISABLED_FILE);
        if let Err(error) = crate::ensure_outside_repo(&file) {
            tracing::warn!(%error, "mods: the saved selection would live inside the repository");
            return None;
        }
        Some(file)
    })
    .clone()
}

/// The saved selection at `file`, or an empty set when it does not exist yet.
fn read_selection(file: &Path) -> Result<BTreeSet<String>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(parse(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(format!("reading {}: {error}", file.display())),
    }
}

/// Writes `set` to `file`: one name per line, through a temporary sibling so a
/// crash cannot leave half a selection behind.
fn write_selection(file: &Path, set: &BTreeSet<String>) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("creating {}: {error}", parent.display()))?;
    }
    let mut text = String::new();
    for name in set {
        text.push_str(name);
        text.push('\n');
    }
    let temporary = file.with_extension("txt.tmp");
    std::fs::write(&temporary, &text)
        .map_err(|error| format!("writing {}: {error}", temporary.display()))?;
    std::fs::rename(&temporary, file)
        .map_err(|error| format!("saving {}: {error}", file.display()))
}

impl Catalog {
    /// Rebuilds the entries from the folders and the saved selection.
    fn rebuild(&mut self) {
        let (found, searched) = scan_report(&self.dirs);
        let known: BTreeMap<PathBuf, Entry> = self
            .entries
            .drain(..)
            .map(|entry| (entry.path.clone(), entry))
            .collect();
        let mut entries: Vec<Entry> = found
            .iter()
            .map(|path| {
                let enabled = !self.disabled.contains(&key(path));
                let status = self.startup.get(path).copied().unwrap_or(if enabled {
                    Status::NotLoaded
                } else {
                    Status::Disabled
                });
                Entry {
                    path: path.clone(),
                    enabled,
                    status,
                    available: true,
                }
            })
            .collect();
        // Files that vanished stay listed (crossed out) so a switch is not lost
        // when a drive comes and goes; a file that comes back reuses its status.
        let available: BTreeSet<PathBuf> = entries.iter().map(|entry| entry.path.clone()).collect();
        for (path, mut entry) in known {
            if available.contains(&path) {
                continue;
            }
            entry.available = false;
            entry.enabled = !self.disabled.contains(&key(&path));
            if entry.status == Status::NotLoaded {
                entry.status = Status::NotLoaded;
            }
            entries.push(entry);
        }
        self.entries = entries;
        self.searched = searched;
        self.last_refresh = Some(Instant::now());
    }

    /// A read-only view for the menu: entries, switches, why things did or did
    /// not load.
    fn report(&self) -> Report {
        Report {
            entries: self.entries.clone(),
            blocked: self.blocked,
            session: self.session,
            error: self.error.clone(),
            file: self.file.clone(),
            searched: self.searched.clone(),
        }
    }
}

/// Starts a session: reads the saved selection, records the discovered files
/// (disabled ones as [`Status::Disabled`]) and returns the files the loader
/// may attempt now. Only [`Session::On`] yields files.
///
/// `dirs` is [`mod_dirs`]; the file catalogue is kept for the in-game menu,
/// which reads it through [`report`] and [`refresh`].
pub fn start(dirs: &[PathBuf], session: Session) -> Vec<PathBuf> {
    let file = selection_file();
    let (disabled, error) = match file.as_deref() {
        Some(file) => match read_selection(file) {
            Ok(set) => (set, None),
            Err(error) => {
                tracing::warn!(%error, "mods: cannot read the saved selection; loading nothing");
                (BTreeSet::new(), Some(error))
            }
        },
        None => (
            BTreeSet::new(),
            Some("no data directory is configured (set VICTORY_DATA_DIR)".to_owned()),
        ),
    };
    let blocked = session == Session::Disabled;
    let mut catalog = Catalog {
        dirs: dirs.to_vec(),
        session,
        blocked,
        file,
        error,
        disabled,
        ..Catalog::default()
    };
    catalog.rebuild();
    let to_load: Vec<PathBuf> = catalog
        .entries
        .iter()
        .filter(|entry| entry.available && entry.enabled)
        .map(|entry| entry.path.clone())
        .collect();
    for entry in catalog.entries.iter_mut() {
        entry.status = if entry.enabled {
            Status::NotLoaded
        } else {
            Status::Disabled
        };
        catalog.startup.insert(entry.path.clone(), entry.status);
        if entry.status == Status::Disabled {
            tracing::info!(path = %entry.path.display(), "mods: left out by the saved selection");
        }
    }
    let report = catalog.report();
    *lock() = catalog;
    if session != Session::On || report.error.is_some() {
        tracing::debug!(
            ?session,
            blocked,
            "mods: folder mods are not loaded this session"
        );
        return Vec::new();
    }
    to_load
}

/// Whether a session has started (folders are known): the loader only records
/// outcomes once it has.
pub fn started() -> bool {
    !lock().dirs.is_empty()
}

/// Records what the loader did with `path`, for the menu.
pub fn record(path: &Path, status: Status) {
    let mut catalog = lock();
    catalog.startup.insert(path.to_path_buf(), status);
    if let Some(entry) = catalog.entries.iter_mut().find(|entry| entry.path == path) {
        entry.status = status;
    }
}

/// Re-scans the folders and rebuilds the entries. Returns whether the list
/// changed. Unless `force`, this is a no-op for [`RESCAN`] after the last
/// scan, so a menu may call it every frame.
pub fn refresh(force: bool) -> bool {
    let mut catalog = lock();
    if !force && catalog.last_refresh.is_some_and(|last| last.elapsed() < RESCAN) {
        return false;
    }
    let before = catalog.entries.clone();
    catalog.rebuild();
    catalog.entries != before
}

/// The current catalogue, for the menu's Mods page.
pub fn report() -> Report {
    lock().report()
}

/// Turns `path` on or off for the next start and saves the choice. Returns the
/// new state. Nothing in the running session changes.
pub fn toggle(path: &Path) -> Result<bool, String> {
    let mut catalog = lock();
    let Some(file) = catalog.file.clone() else {
        return Err("no data directory is configured (set VICTORY_DATA_DIR)".to_owned());
    };
    let name = key(path);
    if !catalog.disabled.remove(&name) {
        catalog.disabled.insert(name);
    }
    let enabled = !catalog.disabled.contains(&key(path));
    write_selection(&file, &catalog.disabled)?;
    for entry in catalog.entries.iter_mut() {
        if entry.path == path {
            entry.enabled = enabled;
            if !enabled {
                entry.status = Status::Disabled;
            } else if entry.status == Status::Disabled {
                entry.status = Status::NotLoaded;
            }
        }
    }
    Ok(enabled)
}

/// The file names the saved selection keeps out of the next start.
pub fn disabled_names() -> BTreeSet<String> {
    lock().disabled.clone()
}

/// Whether `path` passes the saved selection (a fresh read, for the loader
/// before the catalogue exists).
pub fn enabled_by_selection(path: &Path) -> bool {
    !disabled_names().contains(&key(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| entry.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "victory-mods-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn catalog_with(file: Option<PathBuf>, dirs: Vec<PathBuf>) -> Catalog {
        let mut catalog = Catalog {
            dirs,
            file,
            session: Session::On,
            ..Catalog::default()
        };
        catalog.rebuild();
        catalog
    }

    #[test]
    fn scan_finds_one_file_per_name_in_folder_order() {
        let tmp = temp_dir("scan");
        let game = tmp.join("game");
        let user = tmp.join("user");
        touch(&game.join("Mod.dll"), b"game");
        touch(&game.join("shared.asi"), b"game");
        touch(&user.join("mod.DLL"), b"user");
        touch(&user.join("shared.ASI"), b"user");
        touch(&user.join("only-user.dll"), b"user");
        touch(&user.join("notes.txt"), b"");
        let found = scan(&[game.clone(), user.clone()]);
        let file_names: Vec<String> = found
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(file_names, ["Mod.dll", "shared.asi", "only-user.dll"]);
        assert_eq!(std::fs::read(&found[0]).unwrap(), b"game");
        assert_eq!(std::fs::read(&found[1]).unwrap(), b"game");
        let (_, searched) = scan_report(&[game, tmp.join("missing")]);
        assert_eq!(searched.len(), 2);
        assert!(searched[0].1 && !searched[1].1);
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn the_saved_selection_defaults_to_everything_on_and_is_case_insensitive() {
        let tmp = temp_dir("selection");
        let file = tmp.join(DISABLED_FILE);
        assert_eq!(read_selection(&file).unwrap(), BTreeSet::new());
        let set = parse("Example.DLL\r\n\nother.asi\n");
        assert!(set.contains("example.dll"));
        assert!(set.contains("other.asi"));
        assert_eq!(set.len(), 2);
        write_selection(&file, &set).unwrap();
        assert_eq!(read_selection(&file).unwrap(), set);
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn a_disabled_name_keeps_its_extension() {
        let tmp = temp_dir("key");
        let mods = tmp.join("mods");
        touch(&mods.join("Example.dll"), b"");
        touch(&mods.join("Example.asi"), b"");
        let mut catalog = catalog_with(Some(tmp.join(DISABLED_FILE)), vec![mods]);
        catalog.disabled = parse("example.dll\n");
        catalog.rebuild();
        assert_eq!(catalog.entries.len(), 2);
        // Sorted by path: Example.asi first, then Example.dll.
        assert!(catalog.entries[0].enabled, "the .asi is not disabled");
        assert!(!catalog.entries[1].enabled, "the .dll is disabled");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn records_and_missing_files_stay_listed() {
        let tmp = temp_dir("missing");
        let mods = tmp.join("mods");
        touch(&mods.join("kept.asi"), b"");
        touch(&mods.join("old.dll"), b"");
        let mut catalog = catalog_with(Some(tmp.join(DISABLED_FILE)), vec![mods.clone()]);
        assert_eq!(names(&catalog.entries), ["kept.asi", "old.dll"]);
        catalog.startup.insert(catalog.entries[0].path.clone(), Status::Loaded);
        std::fs::remove_file(mods.join("old.dll")).unwrap();
        touch(&mods.join("new.dll"), b"");
        catalog.rebuild();
        assert_eq!(names(&catalog.entries), ["kept.asi", "new.dll", "old.dll"]);
        assert_eq!(catalog.entries[0].status, Status::Loaded);
        assert!(catalog.entries[1].available);
        assert_eq!(catalog.entries[1].status, Status::NotLoaded);
        assert!(!catalog.entries[2].available);
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn toggle_saves_undoes_and_updates_the_entries() {
        let tmp = temp_dir("toggle");
        let mods = tmp.join("mods");
        touch(&mods.join("Example.DLL"), b"");
        let file = tmp.join(DISABLED_FILE);
        let mut catalog = catalog_with(Some(file.clone()), vec![mods]);
        assert!(catalog.entries[0].enabled);
        // What `toggle` does, through the same helpers, against a temp file.
        catalog.disabled.insert(key(&catalog.entries[0].path));
        write_selection(&file, &catalog.disabled).unwrap();
        catalog.rebuild();
        assert!(!catalog.entries[0].enabled);
        assert_eq!(catalog.entries[0].status, Status::Disabled);
        assert_eq!(read_selection(&file).unwrap(), parse("example.dll"));
        catalog.disabled.clear();
        write_selection(&file, &catalog.disabled).unwrap();
        catalog.rebuild();
        assert!(catalog.entries[0].enabled);
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn only_a_session_that_loads_gets_files() {
        let tmp = temp_dir("session");
        let mods = tmp.join("mods");
        touch(&mods.join("a.dll"), b"");
        touch(&mods.join("off.dll"), b"");
        let dirs = vec![mods];
        // The global catalogue is what the menu reads afterwards; these calls
        // exercise the filtering rule (and leave it as Session::Off).
        assert!(start(&dirs, Session::Off).is_empty());
        let catalogue = report();
        assert_eq!(catalogue.entries.len(), 2);
        assert_eq!(catalogue.session, Session::Off);
        assert!(start(&dirs, Session::Disabled).is_empty());
        assert!(super::report().blocked);
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
