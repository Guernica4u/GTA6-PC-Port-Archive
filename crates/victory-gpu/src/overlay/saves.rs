//! Portable PC saves from the F1 menu: the active profile's saves exported as
//! one zip in the game folder's `Saves/`, and an import that stages,
//! validates and backs up before it replaces them.
//!
//! Export writes every file of the active profile's saves folder as
//! `saves/<relative path>` entries (STORE; the zip writer and reader here are
//! ours, so no zip crate is needed, and `crc32`/`inflate` carry the format
//! details). Import reads a zip, stages its entries in a hidden folder beside
//! the saves and validates the staged XGameSave layout (user id, provider,
//! container folder, version folder and its manifest naming every blob file)
//! **before** it takes the save lock every XGameSave read/write/delete takes
//! ([`save_lock`], the same lock `victory_hle::modules::xgamesave` uses), then
//! holds that lock while it writes a `backup-before-import-<stamp>.zip` of the
//! current saves and commits the replacement — so a game save cannot land
//! between the backup and the folder swap. A failed or corrupt import leaves
//! the original saves exactly as they were.
//!
//! The replacement is two renames (the saves moved aside, the staged tree
//! renamed in), so a process death between them would leave the active path
//! missing with the old saves in a hidden `.revictory-old-*` sibling. That is
//! the one crash window the backup covers; [`set_dirs`] looks for the hidden
//! folder whenever the title opens its save provider and puts the old saves
//! back (the import is rolled back, never left half-applied). The backup is
//! itself an export that can be imported back.
//!
//! The zip format, the CRC and the DEFLATE reader are the same as the
//! cancelled #75's `saves.rs` (port of longroad's and Darner's EXPORT SAVE);
//! the archive folder there is kept so saves shared between forks meet in the
//! same place. The transfer here is replaced, not merged, and nothing is
//! written while the stages or the validation fail. Storage the title keeps
//! beside the saves (its own settings) is not part of the archive.
//!
//! The menu cannot ask the HLE modules where the saves are: `xgamesave` tells
//! this module with [`set_dirs`] when the title opens its save provider, and a
//! save-profile switch says it again.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// The folder beside the game where archives are kept and listed. It is also
/// where other forks' exports put theirs, so a save is shared by copying the
/// zip. Missing (`None`) or empty, [`archive_folder`] falls back to the saves
/// folder's parent.
pub const ARCHIVE_SUBDIR: &str = "Saves";

/// The prefix our exports use inside the zip, so an export is a copy of the
/// saves folder (`saves/...`) and fits next to another fork's
/// (`7952987A/saves/...`).
const PREFIX: &str = "saves";

/// The largest a single unzipped entry and a whole archive may unzip to (512
/// MiB, 4 GiB): a zip's header sizes are not trusted to size an allocation.
const MAX_ENTRY_BYTES: usize = 512 << 20;
const MAX_ALL_BYTES: usize = 4 << 30;

/// Where a run keeps its saves and the game's folder, told by the HLE's save
/// provider ([`set_dirs`]); kept from run to run by nothing: the overlay goes
/// with the process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dirs {
    /// The active save profile's `saves` folder.
    pub saves: PathBuf,
    /// The game's folder: archives live in `Saves/` inside it. `None` puts
    /// them beside the saves (the title's data folder).
    pub game: Option<PathBuf>,
}

static DIRS: Mutex<Option<Dirs>> = Mutex::new(None);

/// The lock every XGameSave operation takes: `victory_hle::modules::xgamesave`
/// reads, writes and deletes under this same lock (through
/// [`save_lock`] here), so an archive transfer and a game save never touch the
/// saves folder at once.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

/// The save lock: the HLE's XGameSave hook takes it for every save read, write
/// and delete, and the archive transfers take it around the destination backup
/// and replacement. That way a game save cannot land between the backup and
/// the folder swap, and neither can see the other's half-finished tree.
pub fn save_lock() -> std::sync::MutexGuard<'static, ()> {
    SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Said by the title's save provider when it opens the active profile, and
/// again when a save-profile switch happens. Opening the provider is also the
/// start-up moment an interrupted import is finished off: the hidden old saves
/// of a crashed swap are put back before the title reads the folder.
pub fn set_dirs(saves: PathBuf, game: Option<PathBuf>) {
    *DIRS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Dirs { saves: saves.clone(), game });
    recover(&saves);
}

fn dirs() -> Option<Dirs> {
    DIRS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The active profile's saves folder, for the menu to show.
pub(crate) fn profile() -> Option<PathBuf> {
    dirs().map(|d| d.saves)
}

/// Where exports are written and imports are chosen from: the game folder's
/// `Saves/`, or the saves' parent's when the game folder is not known.
pub(crate) fn archive_folder() -> Option<PathBuf> {
    dirs().map(|d| archive_folder_of(&d))
}

fn archive_folder_of(d: &Dirs) -> PathBuf {
    let base = d
        .game
        .clone()
        .or_else(|| d.saves.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf))
        .unwrap_or_default();
    base.join(ARCHIVE_SUBDIR)
}

/// One export, listing or import at a time.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Takes the one slot, or says another is running.
fn busy(what: &str) -> Option<Busy> {
    if BUSY.swap(true, Ordering::AcqRel) {
        set_status(format!("saves: {what} is already running"));
        return None;
    }
    Some(Busy)
}

/// Gives the slot back when its work ends, whatever it ended with.
struct Busy;

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

/// The clock in milliseconds: two transfers in the same second get their own
/// names, and a backup never overwrites an earlier one.
fn stamp_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// `dir/stem.zip`, or `dir/stem-2.zip` and so on when that name is taken.
fn zip_path(dir: &Path, stem: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.zip"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.zip"));
        n += 1;
    }
    path
}

static STATUS: Mutex<String> = Mutex::new(String::new());
static FOUND: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

/// What the last export, listing or import said.
pub(crate) fn status() -> String {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_status(said: impl Into<String>) {
    let said = said.into();
    tracing::info!("menu: {said}");
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = said;
}

/// The zips the import can choose from, newest first, by name and path.
pub(crate) fn found() -> Vec<(String, PathBuf)> {
    FOUND.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_found(found: Vec<(String, PathBuf)>) {
    *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = found;
}

/// What the Saves page's controls ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Request {
    /// Write the active profile's saves as one zip.
    Export,
    /// List the zips in the archive folder.
    Refresh,
    /// Import the `index`th zip of [`found`].
    Import(usize),
}

/// The page's two always-present controls, in row order.
pub(crate) const CHIPS: [(&str, Request); 2] =
    [("Export save", Request::Export), ("Find zips to import", Request::Refresh)];

/// Does what the page asked for, in the background; the status line says how
/// it went and the zips found fill the page's list.
pub(crate) fn run(request: Request) {
    match request {
        Request::Export => start_export(),
        Request::Refresh => start_pick(),
        Request::Import(index) => start_import(index),
    }
}

/// Exports the saves in a thread and says where they went.
pub(crate) fn start_export() {
    let Some(guard) = busy("an export") else {
        return;
    };
    let Some(d) = dirs() else {
        set_status("saves: the title has not opened a save profile yet");
        return;
    };
    set_status("saves: exporting the active profile's saves...");
    std::thread::spawn(move || {
        let _guard = guard;
        match export_saves(&d.saves, &archive_folder_of(&d)) {
            Ok(path) => set_status(format!("saves: exported to {}", path.display())),
            Err(error) => set_status(format!("saves: export failed: {error}")),
        }
    });
}

/// Lists the zips to import in a thread and says how many.
pub(crate) fn start_pick() {
    let Some(guard) = busy("a listing of the zips") else {
        return;
    };
    let Some(d) = dirs() else {
        set_status("saves: the title has not opened a save profile yet");
        return;
    };
    let folder = archive_folder_of(&d);
    set_status("saves: looking for archives...");
    std::thread::spawn(move || {
        let _guard = guard;
        let found = list_archives(&folder);
        set_status(if found.is_empty() {
            format!("saves: no zips in {} — Export save writes one", folder.display())
        } else {
            format!("saves: {} zip(s) in {}; pick one to import", found.len(), folder.display())
        });
        set_found(found);
    });
}

/// Imports the `index`th of [`found`] in a thread.
pub(crate) fn start_import(index: usize) {
    let Some(guard) = busy("an import") else {
        return;
    };
    let path = found().get(index).map(|(_, path)| path.clone());
    set_found(Vec::new());
    let Some(path) = path else {
        set_status("saves: that zip is gone; find them again");
        return;
    };
    let Some(d) = dirs() else {
        set_status("saves: the title has not opened a save profile yet");
        return;
    };
    set_status("saves: importing; the current saves are backed up first...");
    std::thread::spawn(move || {
        let _guard = guard;
        match import_from(&path, &d.saves, &archive_folder_of(&d)) {
            Ok(report) => set_status(format!("saves: imported {} files; {}", report.files, match &report.backup {
                Some(backup) => format!("the previous saves are in {}", backup.display()),
                None => "there were no saves to back up".to_owned(),
            })),
            Err(error) => set_status(format!("saves: import failed: {error}")),
        }
    });
}

/// What an import did.
#[derive(Debug)]
pub(crate) struct ImportReport {
    /// Save files written by the import.
    pub files: usize,
    /// Where the destination's previous saves were kept, if it had any.
    pub backup: Option<PathBuf>,
}

/// The zips under `dir`, newest first.
fn list_archives(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut zips: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
                .collect()
        })
        .unwrap_or_default();
    zips.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
    zips.reverse();
    zips.into_iter()
        .map(|path| {
            let name =
                path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            (name, path)
        })
        .collect()
}

/// Adds every file under `root` as `prefix/relative` entries. A file that
/// cannot be read fails the whole export: an archive missing a save is worse
/// than no archive. A version being written (`v2.new`) or a container being
/// deleted (`.gone`) is not a save: `xgamesave` removes those on sight, so
/// they are left out rather than archived half-done.
fn collect(root: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", root.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", root.display()))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".new") || name.ends_with(".gone") {
            continue;
        }
        if path.is_dir() {
            collect(&path, &format!("{prefix}/{name}"), out)?;
        } else if path.is_file() {
            let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            out.push((format!("{prefix}/{name}"), bytes));
        }
    }
    Ok(())
}

/// Writes the active profile's saves under `saves` as one zip in `archives`
/// and returns its path. The reads are taken under the save lock, so the
/// archive is one consistent tree and not a game save's half-finished version.
pub(crate) fn export_saves(saves: &Path, archives: &Path) -> Result<PathBuf, String> {
    let mut files = Vec::new();
    {
        let _saves = save_lock();
        collect(saves, PREFIX, &mut files)?;
    }
    if files.is_empty() {
        return Err("the active profile has no saves to export".to_owned());
    }
    std::fs::create_dir_all(archives).map_err(|error| format!("{}: {error}", archives.display()))?;
    let path = zip_path(archives, &format!("revictory-saves-{}", stamp_ms()));
    export_to(&path, &files)?;
    Ok(path)
}

/// Writes `files` as a zip at `path`.
pub(crate) fn export_to(path: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let bytes = zip(files);
    std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}

/// A zip holding `files` uncompressed (STORE: no crate, and save sizes are
/// small enough that compression buys little).
pub(crate) fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let name = name.as_bytes();
        let crc = crc32(data);
        let offset = out.len() as u32;
        // Local file header.
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        // Central directory record.
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&0u32.to_le_bytes()); // external attr
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let central_at = out.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory.
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// The files in a zip: STORE and DEFLATE entries; encryption is refused.
pub(crate) fn unzip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let eocd = bytes
        .windows(4)
        .rposition(|w| w == 0x0605_4b50u32.to_le_bytes())
        .ok_or("not a zip: no end of central directory")?;
    let read16 = |at: usize| -> Option<u16> {
        bytes.get(at..at + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
    };
    let read32 = |at: usize| -> Option<u32> {
        bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    let entries = read16(eocd + 10).ok_or("not a zip: no entry count")? as usize;
    let mut at = read32(eocd + 16).ok_or("not a zip: no central directory offset")? as usize;
    let mut out = Vec::with_capacity(entries);
    let mut total = 0usize;
    for _ in 0..entries {
        if read32(at).ok_or("not a zip: short central directory")? != 0x0201_4b50 {
            return Err("not a zip: bad central directory record".to_owned());
        }
        let flags = read16(at + 8).ok_or("not a zip: short record")?;
        if flags & 1 != 0 {
            return Err("the zip is encrypted".to_owned());
        }
        let method = read16(at + 10).ok_or("not a zip: short record")?;
        let crc = read32(at + 16).ok_or("not a zip: short record")?;
        let compressed = read32(at + 20).ok_or("not a zip: short record")? as usize;
        let uncompressed = read32(at + 24).ok_or("not a zip: short record")? as usize;
        let name_len = read16(at + 28).ok_or("not a zip: short record")? as usize;
        let extra_len = read16(at + 30).ok_or("not a zip: short record")? as usize;
        let comment_len = read16(at + 32).ok_or("not a zip: short record")? as usize;
        let local = read32(at + 42).ok_or("not a zip: short record")? as usize;
        let name = std::str::from_utf8(bytes.get(at + 46..at + 46 + name_len).ok_or("not a zip: short name")?)
            .map_err(|_| "not a zip: a name is not UTF-8".to_owned())?
            .to_owned();
        at += 46 + name_len + extra_len + comment_len;
        // Archives made by Windows' "Compress to ZIP" name their folders with
        // a trailing slash: they hold no bytes and are not saves.
        if name.ends_with('/') || name.ends_with('\\') {
            continue;
        }
        if uncompressed > MAX_ENTRY_BYTES {
            return Err(format!("a zip entry unzips to {uncompressed} bytes (the most is {MAX_ENTRY_BYTES})"));
        }
        total = total.saturating_add(uncompressed);
        if total > MAX_ALL_BYTES {
            return Err("the zip unzips to more than 4 GiB".to_owned());
        }
        // Local header: find the data after its own name and extra.
        let local_name = read16(local + 26).ok_or("not a zip: short local header")? as usize;
        let local_extra = read16(local + 28).ok_or("not a zip: short local header")? as usize;
        let data_at = local + 30 + local_name + local_extra;
        let data = bytes.get(data_at..data_at + compressed).ok_or("not a zip: short data")?;
        let unpacked = match method {
            0 => {
                if compressed != uncompressed {
                    return Err(format!("the zip entry {name} says two sizes for stored bytes"));
                }
                data.to_vec()
            }
            8 => inflate(data, uncompressed)?,
            other => return Err(format!("a zip entry with method {other}")),
        };
        if crc32(&unpacked) != crc {
            return Err(format!("the zip entry {name} does not match its checksum"));
        }
        out.push((name, unpacked));
    }
    Ok(out)
}

/// A raw DEFLATE stream (zip's method 8) that should inflate to `want` bytes.
fn inflate(data: &[u8], want: usize) -> Result<Vec<u8>, String> {
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = vec![0u8; want];
    let (mut in_pos, mut out_pos) = (0usize, 0usize);
    loop {
        let status = state
            .decompress(&data[in_pos..], &mut out[out_pos..], zlib_rs::InflateFlush::NoFlush)
            .map_err(|rc| format!("a zip entry does not inflate: {rc:?}"))?;
        let next_in = state.total_in() as usize;
        let next_out = state.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                if next_out != want {
                    return Err("a zip entry inflates to another size".to_owned());
                }
                return Ok(out);
            }
            zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            _ => return Err("a zip entry does not inflate".to_owned()),
        }
    }
}

/// Where an entry of a zip goes: below a `saves` segment, then the rest of its
/// name (a leading title-id folder from another fork is skipped).
///
/// Only plain names are taken (`Component::Normal`): no drive prefix, no root,
/// no `..` — a zip from anywhere must not write outside the saves folder.
fn place(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for component in Path::new(&name).components() {
        match component {
            Component::Normal(part) => {
                let part = part.to_str()?;
                if part.contains(':') {
                    return None;
                }
                parts.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    let index = parts.iter().position(|part| *part == PREFIX)?;
    let rest: PathBuf = parts[index + 1..].iter().collect();
    (!rest.as_os_str().is_empty()).then_some(rest)
}

/// Puts an archive's saves in place: stage, validate, take the save lock, then
/// back up and replace.
///
/// The order is the safety property: everything that can fail on the archive's
/// own contents (the zip's checksums and names as it is read, the staged saves
/// as a validated XGameSave tree) fails while holding no lock and before the
/// destination is touched. Only then does the import take the save lock, and
/// it holds it across the destination backup and the two-rename replacement,
/// so a game save cannot change the saves folder between the backup and the
/// swap. The replacement puts the old folder back if its second rename fails.
pub(crate) fn import_from(archive: &Path, saves: &Path, archives: &Path) -> Result<ImportReport, String> {
    let bytes = std::fs::read(archive).map_err(|error| format!("{}: {error}", archive.display()))?;
    let files = unzip(&bytes)?;
    let mut places = Vec::new();
    for (name, data) in files {
        if name.ends_with('/') || name.ends_with('\\') {
            continue;
        }
        match place(&name) {
            Some(relative) => places.push((relative, data)),
            None => return Err(format!("the zip has an entry that is not a save: {name}")),
        }
    }
    if places.is_empty() {
        return Err("the zip has no saves in it".to_owned());
    }
    // Staged beside the destination: same volume, so the final rename is
    // atomic, and the old saves are one rename away if anything fails.
    let staging = scratch(saves, "import");
    let staged = stage(&staging, &places).and_then(|()| validate(&staging));
    let files = match staged {
        Ok(files) => files,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    // Everything above could fail without the saves being involved. Below is
    // the only part that reads or writes the destination, and it runs under
    // the lock every XGameSave operation takes: the backup is the destination
    // as the game saw it, and no save lands between the backup and the swap.
    let committed = {
        let _saves = save_lock();
        backup_saves(saves, archives).and_then(|backup| replace(&staging, saves).map(|()| backup))
    };
    match committed {
        Ok(backup) => Ok(ImportReport { files, backup }),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

/// Writes the archive's files below `staging`, leaving out what `xgamesave`
/// would delete on sight (`v2.new` crash leftovers, `.gone` deletions).
fn stage(staging: &Path, places: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    std::fs::create_dir_all(staging).map_err(|error| format!("{}: {error}", staging.display()))?;
    for (relative, data) in places {
        let leftover = relative.components().any(|part| {
            let part = part.as_os_str().to_string_lossy();
            part.ends_with(".new") || part.ends_with(".gone")
        });
        if leftover {
            continue;
        }
        let path = staging.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        std::fs::write(&path, data).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

/// The folder a transfer's hidden scratch folders live in: the saves' parent
/// (which is also the volume the renames stay on).
fn sibling_parent(saves: &Path) -> &Path {
    saves.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// The saves folder's own name, as the hidden scratch folders carry it.
fn saves_name(saves: &Path) -> String {
    saves.file_name().map_or_else(|| "saves".into(), |n| n.to_string_lossy().into_owned())
}

/// A hidden sibling of `saves` for a transfer's temporary folder: the same
/// volume, removed on sight (a crash can leave one behind and it is never a
/// save: a profile folder's name may not hold a dot, so save-profile listings
/// ignore it).
fn scratch(saves: &Path, kind: &str) -> PathBuf {
    let path = sibling_parent(saves).join(format!(
        ".revictory-{kind}-{}-{}-{}",
        saves_name(saves),
        std::process::id(),
        stamp_ms()
    ));
    let _ = std::fs::remove_dir_all(&path);
    path
}

/// The hidden scratch folders of `kind` beside `saves`, whatever process and
/// time made them. The saves folder's name may itself hold dashes, so the
/// name is matched exactly: the scratch name is
/// `.revictory-<kind>-<name>-<pid>-<stamp>` and the last two fields are
/// numbers. Callers hold the save lock where a live transfer could be using
/// one (a transfer's commit takes it, and recovery does).
fn hidden_dirs(saves: &Path, kind: &str) -> Vec<PathBuf> {
    let marker = format!(".revictory-{kind}-");
    let name = saves_name(saves);
    std::fs::read_dir(sibling_parent(saves))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_dir()
                        && path.file_name().is_some_and(|file| {
                            let file = file.to_string_lossy();
                            let Some(rest) = file.strip_prefix(&marker) else { return false };
                            let Some((rest, stamp)) = rest.rsplit_once('-') else { return false };
                            if stamp.parse::<u128>().is_err() {
                                return false;
                            }
                            let Some((owner, pid)) = rest.rsplit_once('-') else { return false };
                            pid.parse::<u32>().is_ok() && owner == name
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `&[u8]` is `string` as the zip holds it (`saves/<string>`).
#[cfg(test)]
fn entry(name: &str) -> String {
    format!("{PREFIX}/{name}")
}

/// Checks the staged saves: the XGameSave layout under `root` —
/// `<user id: 16 hex>/<provider>/<container>/...` — and, for the current
/// versioned container layout, that every version folder has a manifest that
/// names the container folder it is in and that every blob it names is there.
/// Returns the number of save files.
///
/// The manifest format and the container folder name are
/// `victory_hle::modules::xgamesave`'s (length-prefixed strings; the readable
/// name cut to 100 characters, then `~` and the 64-bit FNV-1a hash of the
/// exact name); the old one-file-per-blob layout is accepted (that module
/// migrates it when it opens the saves) and checked only for its names.
fn validate(root: &Path) -> Result<usize, String> {
    let mut files = 0;
    for user in children(root)? {
        let user_name = file_name(&user);
        if user_name.len() != 16 || !user_name.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("the zip has a folder that is not a save user: {user_name}"));
        }
        for provider in children(&user)? {
            let provider_name = file_name(&provider);
            if provider_name.is_empty() || provider_name.contains('.') {
                return Err(format!("the zip has a folder that is not a save provider: {provider_name}"));
            }
            for container in children(&provider)? {
                let container_name = file_name(&container);
                if container_name.ends_with(".new") || container_name.ends_with(".gone") {
                    continue;
                }
                files += validate_container(&container, &container_name)?;
            }
        }
    }
    if files == 0 {
        return Err("the zip names no saves".to_owned());
    }
    Ok(files)
}

/// The directories in `dir`; any file there is not a save.
fn children(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        let path = entry.path();
        if !path.is_dir() {
            return Err(format!("the zip has a file that is not a save: {}", path.display()));
        }
        out.push(path);
    }
    Ok(out)
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// One container folder: a versioned one (`Name~hash`) needs its versions'
/// manifests and blobs, the old flat layout only a name that decodes.
fn validate_container(dir: &Path, folder: &str) -> Result<usize, String> {
    let Some((_, hash)) = folder.rsplit_once('~') else {
        // The old one-file-per-blob layout: a folder named for the container,
        // files named for the blobs. `xgamesave` migrates it on the next open,
        // so it is enough that the names decode and there is a blob in it.
        let mut files = 0;
        for entry in std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
            let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
            if !entry.path().is_file() {
                return Err(format!("the save {folder} has a folder in the old layout: {}", entry.path().display()));
            }
            let name = file_name(&entry.path());
            if name != ".display" && decode(&name).is_none() {
                return Err(format!("the save {folder} has a file that names no blob: {name}"));
            }
            files += 1;
        }
        if files == 0 {
            return Err(format!("the save {folder} holds nothing"));
        }
        return Ok(files);
    };
    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("the save folder {folder} has no container hash"));
    }
    let mut files = 0;
    let mut versions = 0;
    for version in children(dir)? {
        let version_name = file_name(&version);
        if version_name.ends_with(".new") {
            continue;
        }
        let Some(_) = version_number(&version_name) else {
            return Err(format!("the save {folder} has a folder that is not a version: {version_name}"));
        };        versions += 1;
        files += validate_version(&version, folder, &version_name)?;
    }
    if versions == 0 {
        return Err(format!("the save {folder} has no version"));
    }
    Ok(files)
}

/// A version folder: the manifest and a file per blob it names.
fn validate_version(dir: &Path, folder: &str, version: &str) -> Result<usize, String> {
    let manifest = std::fs::read(dir.join("manifest"))
        .map_err(|error| format!("the save {folder}'s {version} has no manifest: {error}"))?;
    let Some(mut names) = parse_manifest(&manifest) else {
        return Err(format!("the save {folder}'s {version} manifest does not parse"));
    };
    if names.len() < 2 {
        return Err(format!("the save {folder}'s {version} manifest names no container"));
    }
    let blobs = names.split_off(2);
    let name = &names[0];
    if container_folder(name) != folder {
        return Err(format!("the save {folder} names a different container in its manifest: {name}"));
    }
    let mut files = 1; // the manifest itself
    for (i, blob) in blobs.iter().enumerate() {
        let path = dir.join(i.to_string());
        if !path.is_file() {
            return Err(format!("the save {folder} names a blob it does not hold: {blob}"));
        }
        files += 1;
    }
    Ok(files)
}

/// The number of a version folder exactly as `xgamesave` names it (`v1`,
/// `v2`, ...); `None` for anything else, such as `v01` or `v0`.
fn version_number(file: &str) -> Option<u64> {
    let n = file.strip_prefix('v')?.parse::<u64>().ok()?;
    (n > 0 && format!("v{n}") == file).then_some(n)
}

/// The container folder's name for `name`: the name made a file name (letters,
/// digits, `-`, `_`; every other byte `%XX`), cut to 100 characters, then `~`
/// and the 64-bit FNV-1a hash of the exact name — `xgamesave`'s rule, so a
/// manifest's container name can be checked against the folder it came in.
fn container_folder(name: &str) -> String {
    let hash = name
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    let mut readable: String = name
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    readable.truncate(100);
    format!("{readable}~{hash:016x}")
}

/// The name behind a file name of the old flat layout (`%XX` for every other
/// byte); `None` for other files such as `.display`.
fn decode(file: &str) -> Option<String> {
    if file.contains('.') {
        return None;
    }
    let mut out = Vec::new();
    let mut bytes = file.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

/// The manifest: length-prefixed (u32 LE) strings — container name, display
/// name, then each blob name — as `xgamesave` writes it.
fn parse_manifest(bytes: &[u8]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len) as usize;
        out.push(String::from_utf8(tail.get(..len)?.to_vec()).ok()?);
        rest = &tail[len..];
    }
    (out.len() >= 2).then_some(out)
}

/// The archive's current saves as `saves/...` entries, written as
/// `backup-before-import-<stamp>.zip` in `archives`; `None` when there is
/// nothing to back up. A destination that cannot be read refuses the import
/// (going on would replace saves with no backup to restore). The caller holds
/// the save lock, so this is the destination as one game save left it.
fn backup_saves(saves: &Path, archives: &Path) -> Result<Option<PathBuf>, String> {
    let mut files = Vec::new();
    collect(saves, PREFIX, &mut files)?;
    if files.is_empty() {
        return Ok(None);
    }
    std::fs::create_dir_all(archives).map_err(|error| format!("{}: {error}", archives.display()))?;
    let path = zip_path(archives, &format!("backup-before-import-{}", stamp_ms()));
    export_to(&path, &files)?;
    Ok(Some(path))
}

/// Puts the staged saves in `saves`, keeping the destination's old folder
/// beside them until the new one is in place: two renames, and the old folder
/// put back if the second fails. The caller holds the save lock, so no game
/// save runs between the two renames; a process death between them leaves the
/// old saves in a hidden `.revictory-old-*` sibling for [`recover`] to put
/// back, never a mix of the two trees at the active path.
fn replace(staging: &Path, saves: &Path) -> Result<(), String> {
    let parent = sibling_parent(saves);
    std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    let old = scratch(saves, "old");
    let had_saves = saves.exists();
    if had_saves {
        std::fs::rename(saves, &old).map_err(|error| {
            format!("the current saves could not be moved aside ({}), so nothing was replaced: {error}", saves.display())
        })?;
    }
    if let Err(error) = std::fs::rename(staging, saves) {
        let restored = if had_saves {
            std::fs::rename(&old, saves).map_err(|error| error.to_string())
        } else {
            Ok(())
        };
        return Err(match restored {
            Ok(()) => format!("the imported saves could not be put in place ({error}); the original saves are back"),
            Err(error) => format!(
                "the imported saves could not be put in place ({error}) and the original saves could not be moved back ({error}): they are in {}",
                old.display()
            ),
        });
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// The millisecond stamp a hidden scratch folder's name ends with (its
/// `stamp_ms`), or 0 for a name that has none.
fn hidden_stamp(path: &Path) -> u128 {
    path.file_name()
        .and_then(|name| name.to_string_lossy().rsplit_once('-').map(|(_, stamp)| stamp.to_owned()))
        .and_then(|stamp| stamp.parse().ok())
        .unwrap_or(0)
}

/// Finishes a replacement a crash interrupted, when the title next opens its
/// save provider ([`set_dirs`]).
///
/// The replacement is two renames: the active saves moved aside to a hidden
/// `.revictory-old-*` sibling, then the staged saves renamed in. A process
/// death between them leaves the active path missing. Recovery runs under the
/// save lock, so no transfer or game save is halfway through: if the active
/// path is missing, the newest hidden old folder is moved back — the import is
/// rolled back, which the backup zip's copy of the same saves also covers —
/// and if the active path exists the swap had committed, so the hidden copies
/// are stale and are dropped. A rename that fails keeps the old saves hidden
/// for the next open rather than risking them.
fn recover(saves: &Path) {
    let _saves = save_lock();
    let olds = hidden_dirs(saves, "old");
    if olds.is_empty() {
        return;
    }
    let mut restored = false;
    if !saves.exists() {
        let Some(newest) = olds.iter().max_by_key(|path| hidden_stamp(path)) else {
            return;
        };
        if let Err(error) = std::fs::rename(newest, saves) {
            tracing::warn!(
                saves = %saves.display(),
                %error,
                "menu: an interrupted import's old saves could not be put back; kept for the next open"
            );
            return;
        }
        restored = true;
        tracing::info!(
            saves = %saves.display(),
            "menu: put back the saves an interrupted import had moved aside"
        );
    }
    // An active path that exists with a staged tree still beside it is not a
    // committed swap: the crash came before the staged rename, and the path
    // the title opened may be a provider's fresh, empty profile folder. The
    // hidden old folder is then the only copy of the originals, so it is kept
    // (a live import's staging is outside the lock too and must not be
    // mistaken for the crash's leftover).
    if !restored && !hidden_dirs(saves, "import").is_empty() {
        tracing::warn!(
            saves = %saves.display(),
            "menu: an interrupted import's staged tree is still beside the saves; kept the old saves hidden"
        );
        return;
    }
    // The active path exists and the staged tree is in it: the swap committed.
    // What is still hidden is a stale copy (the backup zip has it).
    for old in &olds {
        let _ = std::fs::remove_dir_all(old);
    }
}

/// The CRC-32 the zip format uses.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        table
    });
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// Raw DEFLATE of `ReVIctory save export/import test payload, hello hello
    /// hello` (60 bytes), made with zlib's `compressobj(6, DEFLATED, -15)`.
    const DEFLATED: &[u8] = &[
        0x0b, 0x4a, 0x0d, 0xf3, 0x4c, 0x2e, 0xc9, 0x2f, 0xaa, 0x54, 0x28, 0x4e, 0x2c, 0x4b, 0x55, 0x48, 0xad,
        0x28, 0xc8, 0x2f, 0x2a, 0xd1, 0xcf, 0xcc, 0x05, 0x51, 0x0a, 0x25, 0xa9, 0xc5, 0x25, 0x0a, 0x05, 0x89,
        0x95, 0x39, 0xf9, 0x89, 0x29, 0x3a, 0x0a, 0x19, 0xa9, 0x39, 0x39, 0xf9, 0xc8, 0x24, 0x00,
    ];
    const PLAIN: &[u8] = b"ReVIctory save export/import test payload, hello hello hello";

    const USER: &str = "0009000000000001";

    /// One save file's tree in `root`: the user, a provider and a container
    /// holding `blobs` as `v1`'s manifest and files.
    fn save_tree(root: &Path, containers: &[(&str, &[(&str, &[u8])])]) {
        for (container, blobs) in containers {
            let dir = root.join(USER).join("default").join(container_folder(container)).join("v1");
            std::fs::create_dir_all(&dir).unwrap();
            let names: Vec<&str> = blobs.iter().map(|(name, _)| *name).collect();
            std::fs::write(dir.join("manifest"), manifest(container, container, &names)).unwrap();
            for (i, (_, data)) in blobs.iter().enumerate() {
                std::fs::write(dir.join(i.to_string()), data).unwrap();
            }
        }
    }

    fn manifest(name: &str, display: &str, blobs: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for text in [name, display].into_iter().chain(blobs.iter().copied()) {
            out.extend_from_slice(&(text.len() as u32).to_le_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        out
    }

    /// Every file under `root` by relative path, for an exact before/after.
    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(relative, std::fs::read(&path).unwrap());
                }
            }
        }
        out
    }

    fn saved(root: &Path, container: &str, blobs: &[(&str, &[u8])]) {
        save_tree(root, &[(container, blobs)]);
    }

    fn old_saves() -> &'static [(&'static str, &'static [u8])] {
        &[("Save Game Data", b"old save bytes"), ("Save Game Header", b"old header")]
    }

    fn new_saves() -> &'static [(&'static str, &'static [u8])] {
        &[("Save Game Data", b"new save bytes"), ("Save Game Header", b"new header")]
    }

    /// The `v1/0` blob file of `container` under `saves`.
    fn blob(saves: &Path, container: &str) -> PathBuf {
        saves.join(USER).join("default").join(container_folder(container)).join("v1/0")
    }

    /// Waits for `ready`, failing the test rather than hanging forever.
    fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
        let started = std::time::Instant::now();
        while !ready() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn the_crc_is_the_zips() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(PLAIN), 0x720F_C206);
    }

    #[test]
    fn a_written_zip_reads_back_the_same_files() {
        let files = vec![
            ("saves/0009000000000001/player~abc".to_owned(), b"save bytes".to_vec()),
            ("saves/0009000000000001/settings.bin".to_owned(), PLAIN.to_vec()),
        ];
        let zipped = zip(&files);
        assert_eq!(&zipped[..4], &0x0403_4b50u32.to_le_bytes());
        assert_eq!(unzip(&zipped).unwrap(), files);
    }

    #[test]
    fn a_compressed_entry_reads_back() {
        // One STORE central record for a DEFLATE entry of PLAIN.
        let name = b"saves/test";
        let mut zipped = Vec::new();
        let crc = crc32(PLAIN);
        zipped.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zipped.extend_from_slice(&[20, 0, 0x00, 0x08, 8, 0, 0, 0, 0, 0]);
        zipped.extend_from_slice(&crc.to_le_bytes());
        zipped.extend_from_slice(&(DEFLATED.len() as u32).to_le_bytes());
        zipped.extend_from_slice(&(PLAIN.len() as u32).to_le_bytes());
        zipped.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zipped.extend_from_slice(&0u16.to_le_bytes());
        zipped.extend_from_slice(name);
        zipped.extend_from_slice(DEFLATED);
        let local_end = zipped.len() as u32;
        zipped.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        zipped.extend_from_slice(&[20, 0, 20, 0, 0x00, 0x08, 8, 0, 0, 0, 0, 0]);
        zipped.extend_from_slice(&crc.to_le_bytes());
        zipped.extend_from_slice(&(DEFLATED.len() as u32).to_le_bytes());
        zipped.extend_from_slice(&(PLAIN.len() as u32).to_le_bytes());
        zipped.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zipped.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        zipped.extend_from_slice(&0u32.to_le_bytes());
        zipped.extend_from_slice(name);
        let central = zipped.len() as u32 - local_end;
        zipped.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zipped.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
        zipped.extend_from_slice(&central.to_le_bytes());
        zipped.extend_from_slice(&local_end.to_le_bytes());
        zipped.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(unzip(&zipped).unwrap(), vec![("saves/test".to_owned(), PLAIN.to_vec())]);
    }

    /// An export of a real profile's saves comes back exactly when imported
    /// over nothing: the round trip.
    #[test]
    fn a_round_trip_restores_the_active_profiles_saves() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let archives = dir.path().join("game/Saves");
        save_tree(&saves, &[("Save Game", old_saves()), ("Settings", &[("blob", b"x")])]);
        let before = snapshot(&saves);

        let archive = export_saves(&saves, &archives).unwrap();
        assert!(archive.is_file());
        assert_eq!(archive.parent().unwrap(), archives);

        // Nothing there: the import puts every save back and keeps no backup.
        std::fs::remove_dir_all(&saves).unwrap();
        let report = import_from(&archive, &saves, &archives).unwrap();
        assert_eq!(report.files, before.len());
        assert_eq!(report.backup, None);
        assert_eq!(snapshot(&saves), before);
    }

    /// An import replaces the destination's saves, and the destination's
    /// previous ones are kept as a zip that imports back.
    #[test]
    fn an_import_replaces_the_saves_and_keeps_a_backup_zip() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let archives = dir.path().join("game/Saves");
        saved(&saves, "Save Game", old_saves());
        let old = snapshot(&saves);

        let made = dir.path().join("made");
        saved(&made, "Save Game", new_saves());
        let archive = export_saves(&made, &archives).unwrap();

        let report = import_from(&archive, &saves, &archives).unwrap();
        assert_eq!(report.files, 3); // manifest + two blobs
        let backup = report.backup.expect("the previous saves were backed up");
        assert_eq!(std::fs::read_dir(saves.join(USER).join("default")).unwrap().count(), 1);
        let restored = std::fs::read_dir(saves.join(USER).join("default")).unwrap().next().unwrap().unwrap().path();
        assert!(restored.join("v1/0").is_file());
        assert_eq!(std::fs::read(restored.join("v1/0")).unwrap(), b"new save bytes");

        // The backup is the old saves, as an archive the import takes back.
        let backup_files = unzip(&std::fs::read(&backup).unwrap()).unwrap();
        assert_eq!(backup_files.len(), old.len());
        for (name, data) in &backup_files {
            assert_eq!(old.get(name.strip_prefix("saves/").unwrap()), Some(data), "{name}");
        }
        let back = import_from(&backup, &saves, &archives).unwrap();
        assert_eq!(back.files, old.len());
        assert_eq!(snapshot(&saves), old);
    }

    /// A corrupt import must leave the original saves exactly as they were:
    /// no file replaced, no backup taken, nothing staged behind.
    #[test]
    fn a_corrupt_import_leaves_the_original_saves_intact() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let archives = dir.path().join("game/Saves");
        saved(&saves, "Save Game", old_saves());
        let before = snapshot(&saves);

        let made = dir.path().join("made");
        saved(&made, "Save Game", new_saves());
        let good = export_saves(&made, &archives).unwrap();
        let bytes = std::fs::read(&good).unwrap();

        // A payload byte flipped in the archive: the zip's CRC catches it.
        let mut flipped = bytes.clone();
        let at = flipped.windows(9).position(|w| w == b"new save ").unwrap();
        flipped[at] ^= 0x5a;
        std::fs::write(dir.path().join("flipped.zip"), &flipped).unwrap();
        // A truncated archive: no end of central directory.
        std::fs::write(dir.path().join("short.zip"), &bytes[..bytes.len() / 2]).unwrap();
        // A readable zip naming a place outside the saves.
        std::fs::write(dir.path().join("escape.zip"), zip(&[(entry("../evil"), b"evil".to_vec())])).unwrap();
        // A readable zip whose save folder names a different container than
        // its manifest: the staged tree fails validation.
        let wrong = format!("{USER}/default/Save~deadbeefdeadbeef/v1");
        std::fs::write(
            dir.path().join("wrong.zip"),
            zip(&[
                (entry(&format!("{wrong}/manifest")), manifest("Other", "Other", &[])),
                (entry(&format!("{wrong}/0")), b"bytes".to_vec()),
            ]),
        )
        .unwrap();

        for name in ["flipped.zip", "short.zip", "escape.zip", "wrong.zip"] {
            let error = import_from(&dir.path().join(name), &saves, &archives)
                .err()
                .unwrap_or_else(|| panic!("{name} imported"));
            assert!(!error.is_empty(), "{name}");
            assert_eq!(snapshot(&saves), before, "{name} changed the saves");
            // No backup and nothing staged: the import stopped before the
            // destination was backed up or touched.
            let backups = backups_in(&archives);
            assert!(backups.is_empty(), "{name} left {backups:?}");
            let scratch: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".revictory-"))
                .collect();
            assert!(scratch.is_empty(), "{name} left {scratch:?}");
        }
        // The good archive is still good: the checks did not spoil it.
        assert_eq!(import_from(&good, &saves, &archives).unwrap().files, 3);
    }

    fn backups_in(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.extension().is_some_and(|ext| ext == "zip")
                            && path
                                .file_name()
                                .is_some_and(|name| name.to_string_lossy().starts_with("backup-before-import-"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The destination is backed up before it is replaced: if the backup
    /// cannot be written, the import stops with the destination untouched.
    #[test]
    fn an_import_whose_backup_cannot_be_written_leaves_the_saves_alone() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        saved(&saves, "Save Game", old_saves());
        let before = snapshot(&saves);
        // An archive folder that is a file: the backup's `create_dir_all` or
        // write fails, so the import stops before it replaces anything.
        // (Not `Saves`: Windows would match the existing `saves` folder.)
        let archives = dir.path().join("archive-folder-is-a-file");
        std::fs::write(&archives, b"not a folder").unwrap();
        let made = dir.path().join("made");
        saved(&made, "Save Game", new_saves());
        let archive = export_saves(&made, &dir.path().join("exports")).unwrap();

        let error = import_from(&archive, &saves, &archives).unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(snapshot(&saves), before);
    }

    /// A game save and an archive import are serialised by the save lock: the
    /// import stages before it takes the lock, then cannot back the destination
    /// up until the game's save is done, so its backup holds that save and the
    /// game's write cannot land between the backup and the swap.
    #[test]
    fn a_game_save_during_an_import_is_serialised_with_its_backup_and_swap() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let archives = dir.path().join("game/Saves");
        saved(&saves, "Save Game", old_saves());
        let before = snapshot(&saves);
        let made = dir.path().join("made");
        saved(&made, "Save Game", new_saves());
        let archive = export_saves(&made, &archives).unwrap();

        // The game holds the lock for its save, as every XGameSave operation
        // does (`victory_hle::modules::xgamesave::saves_lock`).
        let game = save_lock();
        let worker_saves = saves.clone();
        let worker_archives = archives.clone();
        let import = std::thread::spawn(move || import_from(&archive, &worker_saves, &worker_archives));

        // Staging happens before the lock. Once the staged tree is there, the
        // import must still be waiting for the game's lock to back up.
        wait_for("the staged saves", || !hidden_dirs(&saves, "import").is_empty());
        assert_eq!(snapshot(&saves), before, "the import touched the saves before taking the lock");
        assert!(backups_in(&archives).is_empty(), "the import backed up while the game held the lock");

        // The game's save lands before it lets go: only an import that waited
        // for the lock can back this up.
        std::fs::write(blob(&saves, "Save Game"), b"a game save made during the import").unwrap();
        drop(game);

        let report = import.join().unwrap().expect("the import had a valid archive");
        let backup = report.backup.expect("the import backed the saves up");
        let backed = unzip(&std::fs::read(&backup).unwrap()).unwrap();
        assert!(
            backed.iter().any(|(_, data)| data == b"a game save made during the import"),
            "the backup does not hold the game's save: {backed:?}"
        );
        // The swap still committed the archive's saves over the game's.
        assert_eq!(std::fs::read(blob(&saves, "Save Game")).unwrap(), b"new save bytes");
    }

    /// A failure before the swap leaves the originals intact, and validation
    /// fails before the lock is taken: a refused archive finishes even while
    /// the game holds the save lock.
    #[test]
    fn a_failure_before_the_swap_keeps_the_originals_and_the_lock_free() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let archives = dir.path().join("game/Saves");
        saved(&saves, "Save Game", old_saves());
        let before = snapshot(&saves);

        let made = dir.path().join("made");
        saved(&made, "Save Game", new_saves());
        let good = export_saves(&made, &archives).unwrap();
        let mut bytes = std::fs::read(&good).unwrap();
        let at = bytes.windows(9).position(|w| w == b"new save ").unwrap();
        bytes[at] ^= 0x5a;
        let corrupt = dir.path().join("corrupt.zip");
        std::fs::write(&corrupt, bytes).unwrap();

        let game = save_lock();
        let worker_saves = saves.clone();
        let worker_archives = archives.clone();
        let failed = std::thread::spawn(move || import_from(&corrupt, &worker_saves, &worker_archives));
        let started = std::time::Instant::now();
        while !failed.is_finished() && started.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            failed.is_finished(),
            "a refused import waited for the save lock it never uses (validation runs before the lock)"
        );
        drop(game);
        let error = failed.join().unwrap().expect_err("a corrupt archive must be refused");
        assert!(!error.is_empty());
        assert_eq!(snapshot(&saves), before, "the refused import changed the saves");
        assert!(backups_in(&archives).is_empty(), "the refused import wrote a backup");
        assert!(hidden_dirs(&saves, "import").is_empty(), "the refused import left a staged tree");
    }

    /// The crash window the swap has: the old saves were moved aside and the
    /// staged tree's rename never happened, so the active path is missing. The
    /// next save-provider open puts the old saves back (rolls the import back).
    #[test]
    fn an_interrupted_swap_is_rolled_back_when_the_provider_next_opens() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        saved(&saves, "Save Game", old_saves());
        let before = snapshot(&saves);

        // The crash, exactly between replace's two renames: the old folder was
        // moved aside and the staged folder never got its rename.
        let old = dir.path().join(format!(
            ".revictory-old-saves-{}-{}",
            std::process::id(),
            1_700_000_000_000u128
        ));
        std::fs::rename(&saves, &old).unwrap();
        assert!(!saves.exists(), "the simulated crash did not leave the active path missing");

        recover(&saves);

        assert!(saves.is_dir(), "recovery left the active saves path missing");
        assert_eq!(snapshot(&saves), before, "recovery did not restore the old saves");
        assert!(!old.exists(), "the restored copy was not the one put back");
        assert!(hidden_dirs(&saves, "old").is_empty(), "recovery left a hidden old folder");
    }

    /// The other side of the crash window: the staged tree got its rename and
    /// the old copy was not dropped yet. Recovery keeps the active saves and
    /// drops only the stale hidden copy.
    #[test]
    fn a_committed_swap_drops_only_the_stale_hidden_copy() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        saved(&saves, "Save Game", new_saves()); // the committed tree
        let before = snapshot(&saves);
        let old = dir.path().join(format!(
            ".revictory-old-saves-{}-{}",
            std::process::id(),
            1_700_000_000_001u128
        ));
        saved(&old, "Save Game", old_saves()); // the crash's leftover copy

        recover(&saves);

        assert_eq!(snapshot(&saves), before, "recovery touched the committed saves");
        assert!(!old.exists(), "the stale old copy was kept");
    }

    /// Recovery matches a saves folder's own hidden folders exactly: a profile
    /// whose folder name starts with another's (`a` and `a-b`) keeps its crash
    /// leftovers.
    #[test]
    fn recovery_leaves_another_profiles_hidden_folder_alone() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("a");
        saved(&saves, "Save Game", new_saves());
        let before = snapshot(&saves);
        let other = dir.path().join(format!(
            ".revictory-old-a-b-{}-{}",
            std::process::id(),
            1_700_000_000_002u128
        ));
        saved(&other, "Save Game", old_saves());

        recover(&saves);

        assert_eq!(snapshot(&saves), before, "recovery touched the committed saves");
        assert!(other.is_dir(), "recovery removed another profile's old saves");
    }

    /// A hidden old folder beside an active path that the provider recreated
    /// after a failed rollback is not stale: the staged tree is still there, so
    /// the swap never committed and recovery must keep what may be the only
    /// copy of the originals.
    #[test]
    fn recovery_keeps_the_old_saves_when_a_staged_tree_is_still_beside_them() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        std::fs::create_dir_all(&saves).unwrap(); // the provider's fresh folder
        let old = dir.path().join(format!(
            ".revictory-old-saves-{}-{}",
            std::process::id(),
            1_700_000_000_003u128
        ));
        saved(&old, "Save Game", old_saves());
        let before_old = snapshot(&old);
        let staged = dir.path().join(format!(
            ".revictory-import-saves-{}-{}",
            std::process::id(),
            1_700_000_000_004u128
        ));
        save_tree(&staged, &[("Save Game", new_saves())]);

        recover(&saves);

        assert!(saves.is_dir(), "recovery removed the provider's active path");
        assert!(old.is_dir(), "recovery deleted the possible only copy of the old saves");
        assert_eq!(snapshot(&old), before_old, "recovery touched the kept old saves");
    }

    #[test]
    fn an_export_of_no_saves_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let error = export_saves(&saves, &dir.path().join("Saves")).unwrap_err();
        assert!(error.contains("no saves"), "{error}");
    }

    /// A crash's leftovers (`v2.new`, a `.gone` container) are not exported and
    /// not imported: `xgamesave` removes them on sight, so an archive must not
    /// name them.
    #[test]
    fn a_crashed_saves_leftovers_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let archives = dir.path().join("game/Saves");
        saved(&saves, "Save Game", old_saves());
        let container = saves.join(USER).join("default").join(container_folder("Save Game"));
        std::fs::create_dir_all(container.join("v2.new")).unwrap();
        std::fs::write(container.join("v2.new/0"), b"half").unwrap();
        let gone = saves.join(USER).join("default").join(format!("{}.gone", container_folder("Deleted Save")));
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::write(gone.join("0"), b"gone").unwrap();
        let before = snapshot(&saves);

        let archive = export_saves(&saves, &archives).unwrap();
        let files = unzip(&std::fs::read(&archive).unwrap()).unwrap();
        assert_eq!(files.len(), before.len() - 2, "leftovers in {files:?}");

        std::fs::remove_dir_all(&saves).unwrap();
        import_from(&archive, &saves, &archives).unwrap();
        assert_eq!(snapshot(&saves), before_without_leftovers(&before));
    }

    fn before_without_leftovers(all: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
        all.iter()
            .filter(|(name, _)| !name.contains("v2.new") && !name.contains(".gone/"))
            .map(|(name, data)| (name.clone(), data.clone()))
            .collect()
    }

    /// The old one-file-per-blob layout (what `xgamesave` migrates) is
    /// accepted with its encoded names checked; a name that decodes nothing is
    /// refused.
    #[test]
    fn an_old_layout_container_is_checked_by_its_names() {
        let old = format!("{USER}/default/Save%20Game");
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let container = staging.join(&old);
        std::fs::create_dir_all(&container).unwrap();
        std::fs::write(container.join(".display"), b"Chapter 1").unwrap();
        std::fs::write(container.join("Save%20Game%20Data"), b"data").unwrap();
        assert_eq!(validate(&staging).unwrap(), 2);
        // A file whose name decodes no blob makes the old layout unreadable.
        std::fs::write(container.join("bad.name"), b"x").unwrap();
        assert!(validate(&staging).unwrap_err().contains("names no blob"));
    }

    #[test]
    fn a_name_below_saves_is_placed_and_a_title_folder_is_skipped() {
        assert_eq!(place("saves/a/b"), Some(PathBuf::from("a/b")));
        assert_eq!(place("7952987A/saves/a"), Some(PathBuf::from("a")));
        assert_eq!(place("./saves/a"), Some(PathBuf::from("a")));
        assert_eq!(place("saves"), None);
        assert_eq!(place("storage/x"), None);
        assert_eq!(place("../evil"), None);
        assert_eq!(place("saves/../evil"), None);
        assert_eq!(place("other/file"), None);
    }

    #[test]
    fn no_name_can_escape_its_folder() {
        // A root, a drive prefix, a drive-relative name or a colon (invalid
        // on Windows) is refused rather than joined under the saves folder.
        assert_eq!(place("/saves/abs"), None);
        assert_eq!(place("saves/C:/x"), None);
        assert_eq!(place("C:/saves/x"), None);
        assert_eq!(place(r"C:\saves\x"), None);
        assert_eq!(place("saves/with:colon"), None);
        assert_eq!(place(r"saves\..\evil"), None);
        assert_eq!(place(r"..\evil"), None);
    }

    #[test]
    fn another_forks_zip_is_placed_by_its_saves_folder() {
        let zipped = zip(&[(format!("7952987A/{PREFIX}/0009000000000001/s"), b"x".to_vec())]);
        let files = unzip(&zipped).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(place(&files[0].0), Some(PathBuf::from("0009000000000001/s")));
    }

    #[test]
    fn a_checksum_that_does_not_match_is_refused() {
        let mut zipped = zip(&[("saves/x".to_owned(), b"hello".to_vec())]);
        let at = zipped.windows(5).position(|w| w == b"hello").unwrap();
        zipped[at] ^= 0x5a;
        let error = unzip(&zipped).unwrap_err();
        assert!(error.contains("checksum"), "{error}");
    }

    /// The save layout checks: a manifest that names a missing blob, a stray
    /// file where a save folder belongs, and a container folder whose name is
    /// not its manifest's are refused.
    #[test]
    fn the_staged_saves_must_hold_what_their_manifest_names() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        saved(&saves, "Save Game", old_saves());
        assert_eq!(validate(&saves).unwrap(), 3);
        let container = saves.join(USER).join("default").join(container_folder("Save Game"));
        let blob = container.join("v1/1");
        std::fs::rename(&blob, container.join("v1/1.moved")).unwrap();
        let error = validate(&saves).expect_err("a missing blob is refused");
        assert!(error.contains("names a blob it does not hold"), "{error}");
        std::fs::rename(container.join("v1/1.moved"), &blob).unwrap();

        // A file where a save folder belongs.
        let provider = saves.join(USER).join("default");
        std::fs::write(provider.join("stray"), b"x").unwrap();
        assert!(validate(&saves).unwrap_err().contains("not a save"));
        std::fs::remove_file(provider.join("stray")).unwrap();

        // A container whose folder name is not the manifest's hash.
        std::fs::create_dir_all(provider.join("Save~deadbeefdeadbeef/v1")).unwrap();
        std::fs::write(provider.join("Save~deadbeefdeadbeef/v1/manifest"), manifest("Save", "Save", &[])).unwrap();
        assert!(validate(&saves).unwrap_err().contains("different container"));
    }
}
