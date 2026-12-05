//! Save export and import from the F1 drawer: one zip in `Saves/` beside the
//! game, holding the active profile's saves and the title's storage.
//!
//! Export writes `saves/...` and `storage/...` entries (STORE, so no zip crate
//! is needed) into `Saves/revictory-saves-<stamp>.zip`. Import reads a zip from
//! that folder, backs the current saves up first, and puts its `saves/` and
//! `storage/` entries in place; a zip from another fork (whose entries start
//! at a title-id folder) is accepted, and an entry below `saves/` goes into
//! the active profile's saves, the import applying at the next start.
//!
//! Ported from longroad's and Darner's EXPORT SAVE / IMPORT SAVE menu.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Where a run keeps its saves, storage and the game folder (registered once
/// by the command line at start; the overlay cannot ask the HLE modules).
pub struct Dirs {
    /// The active save profile's `saves` folder.
    pub saves: PathBuf,
    /// The title's `storage` folder (its own settings, cloudcache).
    pub storage: PathBuf,
    /// The game's folder: zips live in `Saves/` inside it.
    pub game_dir: PathBuf,
}

static DIRS: OnceLock<Dirs> = OnceLock::new();

/// The `Saves` folder's name beside the game.
pub const SAVES_SUBDIR: &str = "Saves";

/// Said once by the run; later calls do nothing.
pub fn set_dirs(saves: PathBuf, storage: PathBuf, game_dir: PathBuf) {
    let _ = DIRS.set(Dirs { saves, storage, game_dir });
}

fn dirs() -> Option<&'static Dirs> {
    DIRS.get()
}

static STATUS: Mutex<String> = Mutex::new(String::new());
static FOUND: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

/// What the last export or import said.
pub(crate) fn status() -> String {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_status(said: impl Into<String>) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = said.into();
}

/// The zips the import can choose from, by name and path.
pub(crate) fn found() -> Vec<(String, PathBuf)> {
    FOUND.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_found(found: Vec<(String, PathBuf)>) {
    *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = found;
}

/// Exports the saves in a thread and says what came of it.
pub(crate) fn start_export() {
    if dirs().is_none() {
        set_status("saves: the run has not told where they are");
        return;
    }
    set_status("exporting the saves...");
    std::thread::spawn(|| match export() {
        Ok(path) => set_status(format!("exported to {}", path.display())),
        Err(error) => set_status(format!("export failed: {error}")),
    });
}

/// Finds the zips to import in a thread and says how many.
pub(crate) fn start_pick() {
    let Some(d) = dirs() else {
        set_status("saves: the run has not told where they are");
        return;
    };
    let dir = d.game_dir.join(SAVES_SUBDIR);
    std::thread::spawn(move || {
        let mut zips: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
                    .collect()
            })
            .unwrap_or_default();
        zips.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        zips.reverse();
        let found: Vec<(String, PathBuf)> = zips
            .into_iter()
            .map(|p| {
                let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
                (name, p)
            })
            .collect();
        set_status(if found.is_empty() {
            format!("no zips in {}", dir.display())
        } else {
            format!("choose a zip below to import ({} found)", found.len())
        });
        set_found(found);
    });
}

/// Imports the `index`th of [`found`] in a thread.
pub(crate) fn start_import(index: usize) {
    let path = found().get(index).map(|(_, path)| path.clone());
    set_found(Vec::new());
    let Some(path) = path else {
        set_status("import: that zip is gone; look again");
        return;
    };
    set_status("importing...");
    std::thread::spawn(move || match import(&path) {
        Ok(said) => set_status(said),
        Err(error) => set_status(format!("import failed: {error}")),
    });
}

/// The active text of `saves` and `storage` as zip entries.
fn entries() -> Result<Vec<(String, Vec<u8>)>, String> {
    let Some(d) = dirs() else {
        return Err("the run has not told where the saves are".to_owned());
    };
    let mut out = Vec::new();
    collect(&d.saves, "saves", &mut out)?;
    collect(&d.storage, "storage", &mut out)?;
    Ok(out)
}

/// Adds every file under `root` as `prefix/relative` entries.
fn collect(root: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", root.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            collect(&path, &format!("{prefix}/{name}"), out)?;
        } else if path.is_file()
            && let Ok(bytes) = std::fs::read(&path)
        {
            out.push((format!("{prefix}/{name}"), bytes));
        }
    }
    Ok(())
}

/// Writes the saves and storage as a zip and returns its path.
pub(crate) fn export() -> Result<PathBuf, String> {
    let Some(d) = dirs() else {
        return Err("the run has not told where the saves are".to_owned());
    };
    let files = entries()?;
    if files.is_empty() {
        return Err("there are no saves to export".to_owned());
    }
    let dir = d.game_dir.join(SAVES_SUBDIR);
    std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("revictory-saves-{stamp}.zip"));
    export_to(&path, &files)?;
    Ok(path)
}

/// Writes `files` as a zip at `path`.
pub(crate) fn export_to(path: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let bytes = zip(files);
    std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}

/// A zip holding `files` uncompressed (STORE: no crate, and the sizes are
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
    for _ in 0..entries {
        if read32(at).ok_or("not a zip: short central directory")? != 0x0201_4b50 {
            return Err("not a zip: bad central directory record".to_owned());
        }
        let flags = read16(at + 8).ok_or("not a zip: short record")?;
        if flags & 1 != 0 {
            return Err("the zip is encrypted".to_owned());
        }
        let method = read16(at + 10).ok_or("not a zip: short record")?;
        let compressed = read32(at + 20).ok_or("not a zip: short record")? as usize;
        let uncompressed = read32(at + 24).ok_or("not a zip: short record")? as usize;
        let name_len = read16(at + 28).ok_or("not a zip: short record")? as usize;
        let extra_len = read16(at + 30).ok_or("not a zip: short record")? as usize;
        let comment_len = read16(at + 32).ok_or("not a zip: short record")? as usize;
        let local = read32(at + 42).ok_or("not a zip: short record")? as usize;
        let name = std::str::from_utf8(bytes.get(at + 46..at + 46 + name_len).ok_or("not a zip: short name")?)
            .map_err(|_| "not a zip: a name is not UTF-8".to_owned())?
            .to_owned();
        // Local header: find the data after its own name and extra.
        let local_name = read16(local + 26).ok_or("not a zip: short local header")? as usize;
        let local_extra = read16(local + 28).ok_or("not a zip: short local header")? as usize;
        let data_at = local + 30 + local_name + local_extra;
        let data = bytes
            .get(data_at..data_at + compressed)
            .ok_or("not a zip: short data")?;
        let unpacked = match method {
            0 => data.to_vec(),
            8 => inflate(data, uncompressed)?,
            other => return Err(format!("a zip entry with method {other}")),
        };
        out.push((name, unpacked));
        at += 46 + name_len + extra_len + comment_len;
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

/// Where an entry of a zip goes: the `saves` or `storage` root, then the rest
/// of its name (a leading title-id folder from another fork is skipped).
fn place(name: &str) -> Option<(Root, PathBuf)> {
    let mut parts: Vec<&str> = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            part => parts.push(part),
        }
    }
    let index = parts.iter().position(|p| *p == "saves" || *p == "storage")?;
    let root = if parts[index] == "saves" { Root::Saves } else { Root::Storage };
    if index + 1 >= parts.len() {
        return None;
    }
    Some((root, parts[index + 1..].iter().collect()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Root {
    Saves,
    Storage,
}

/// Puts a zip's saves and storage in place, after backing the current ones up.
pub(crate) fn import(path: &Path) -> Result<String, String> {
    let Some(d) = dirs() else {
        return Err("the run has not told where the saves are".to_owned());
    };
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let files = unzip(&bytes)?;
    let mut places = Vec::new();
    for (name, data) in files {
        match place(&name) {
            Some((kind, rel)) => places.push((kind, rel, data)),
            None => return Err(format!("the zip has an entry that is not a save: {name}")),
        }
    }
    if places.is_empty() {
        return Err("the zip has no saves in it".to_owned());
    }
    // The current saves first, so an import that goes wrong loses nothing.
    if let Ok(current) = entries()
        && !current.is_empty()
    {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let dir = d.game_dir.join(SAVES_SUBDIR);
        std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        export_to(&dir.join(format!("backup-before-import-{stamp}.zip")), &current)?;
    }
    let mut count = 0;
    for (kind, rel, data) in places {
        let root = match kind {
            Root::Saves => &d.saves,
            Root::Storage => &d.storage,
        };
        let target = root.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        std::fs::write(&target, data).map_err(|error| format!("{}: {error}", target.display()))?;
        count += 1;
    }
    Ok(format!("imported {count} files; takes effect at the next start"))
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
    use super::*;

    /// Raw DEFLATE of `ReVIctory save export/import test payload, hello hello
    /// hello` (60 bytes), made with zlib's `compressobj(6, DEFLATED, -15)`.
    const DEFLATED: &[u8] = &[
        0x0b, 0x4a, 0x0d, 0xf3, 0x4c, 0x2e, 0xc9, 0x2f, 0xaa, 0x54, 0x28, 0x4e, 0x2c, 0x4b,
        0x55, 0x48, 0xad, 0x28, 0xc8, 0x2f, 0x2a, 0xd1, 0xcf, 0xcc, 0x05, 0x51, 0x0a, 0x25,
        0xa9, 0xc5, 0x25, 0x0a, 0x05, 0x89, 0x95, 0x39, 0xf9, 0x89, 0x29, 0x3a, 0x0a, 0x19,
        0xa9, 0x39, 0x39, 0xf9, 0xc8, 0x24, 0x00,
    ];
    const PLAIN: &[u8] = b"ReVIctory save export/import test payload, hello hello hello";

    #[test]
    fn the_crc_is_the_zips() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(PLAIN), 0x720F_C206);
    }

    #[test]
    fn a_written_zip_reads_back_the_same_files() {
        let files = vec![
            ("saves/0009000000000001/player~abc".to_owned(), b"save bytes".to_vec()),
            ("storage/settings.bin".to_owned(), PLAIN.to_vec()),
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

    #[test]
    fn a_name_below_saves_or_storage_goes_into_it_and_a_title_folder_is_skipped() {
        assert_eq!(place("saves/a/b"), Some((Root::Saves, PathBuf::from("a/b"))));
        assert_eq!(place("7952987A/saves/a"), Some((Root::Saves, PathBuf::from("a"))));
        assert_eq!(place("storage/x"), Some((Root::Storage, PathBuf::from("x"))));
        assert_eq!(place("saves"), None);
        assert_eq!(place("../evil"), None);
        assert_eq!(place("saves/../evil"), None);
        assert_eq!(place("other/file"), None);
        assert_eq!(place("/saves/abs"), Some((Root::Saves, PathBuf::from("abs"))));
    }

    #[test]
    fn another_forks_zip_is_placed_by_its_saves_folder() {
        let zipped = zip(&[("7952987A/saves/0009000000000001/s".to_owned(), b"x".to_vec())]);
        let files = unzip(&zipped).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(place(&files[0].0), Some((Root::Saves, PathBuf::from("0009000000000001/s"))));
    }
}
