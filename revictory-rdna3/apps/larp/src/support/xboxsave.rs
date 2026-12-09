//! Imports game saves copied off an Xbox: a save tool's export (a `.zip`,
//! or its folder) of the title's containers, each an `editable\NNNN-<name>\`
//! folder whose files `NNNN-<blob name>` are the container's blobs in order.
//!
//! Each container becomes a new version of the container in larp's saves
//! (`larp_hle::modules::xgamesave`: `<saves>\<user>\<service configuration>\
//! <name>~<FNV-1a of the name>\v<N>\`, blob `i` the file `i`, a `manifest`
//! of length-prefixed names), one above the highest there: the game reads
//! the highest. The caller backs the saves up first (`profiles::backup_saves`).
//!
//! The export is untrusted:
//! - nothing from it is run;
//! - a zip is checked before it is unpacked (its central directory: sizes,
//!   entry count, no symbolic links, no absolute or `..` paths), then
//!   unpacked by Windows' own `tar`;
//! - only regular files and folders are read (no symbolic link or other
//!   reparse point is followed);
//! - container names are checked as the game's save API checks them, and
//!   blob names only go into the manifest, so no name from the export
//!   becomes a path of its own.
//!
//! An import is all or nothing where Windows allows it: every container's
//! new version is written and flushed first (`v<N>.new`, as the game's own
//! commit does), and only then renamed into place, one after another; if
//! a rename fails, the report names what went in.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

/// The title these saves are for (`0x7952987A`), as the export's metadata
/// writes it, in decimal.
const TITLE_ID: &str = "2035456122";
/// The user folder larp keeps saves under (`larp_hle::modules::xuser::XUID`).
const USER: &str = "0009000000000001";
/// The title's service configuration: the provider folder the game opens.
const SERVICE: &str = "00000000-0000-0000-0000-00007952987a";
/// The most an export may unpack to (the save API's quota is 256 MB).
const MOST_BYTES: u64 = 512 << 20;
/// The most files an export's zip may hold.
const MOST_ENTRIES: usize = 10_000;

/// One container of an export.
#[derive(Debug)]
pub struct Container {
    pub name: String,
    /// The blobs, in order: name and file.
    pub blobs: Vec<(String, PathBuf)>,
}

/// What [`read`] found.
#[derive(Debug)]
pub struct Export {
    pub containers: Vec<Container>,
    /// Containers with no blob, left out.
    pub empty: Vec<String>,
}

/// What [`import`] did.
#[derive(Debug, Default, Clone)]
pub struct Imported {
    /// Containers whose new version is in place.
    pub done: Vec<String>,
    /// Containers not imported, with why. Empty when all went in.
    pub failed: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// The zip, before it is unpacked
// ---------------------------------------------------------------------------

fn u16_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

fn u32_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)))
}

/// Checks a zip from its central directory, unpacking nothing: at most
/// [`MOST_ENTRIES`] entries, [`MOST_BYTES`] unpacked in all, no symbolic
/// link (an entry made on Unix whose mode says so), no absolute path or
/// `..`. A zip it cannot read (ZIP64, a spanned or broken one) is refused.
pub fn check_zip(zip: &Path) -> Result<(), String> {
    let mut f = std::fs::File::open(zip).map_err(|e| format!("{}: {e}", zip.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    // The end of central directory record: 22 bytes and a comment of up to
    // 65,535, at the end of the file.
    let tail_len = len.min(22 + 0xffff);
    use std::io::Seek as _;
    f.seek(std::io::SeekFrom::Start(len - tail_len)).map_err(|e| e.to_string())?;
    let mut tail = vec![0; tail_len as usize];
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;
    let eocd = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("not a zip file (no end of its central directory)")?;
    let bad = || "the zip's central directory is not one this import reads (ZIP64, spanned or broken)".to_owned();
    let entries = u16_at(&tail, eocd + 10).ok_or_else(bad)? as usize;
    let dir_size = u32_at(&tail, eocd + 12).ok_or_else(bad)?;
    let dir_at = u32_at(&tail, eocd + 16).ok_or_else(bad)?;
    if entries == 0xffff || dir_size == 0xffff_ffff || dir_at == 0xffff_ffff || dir_at + dir_size > len {
        return Err(bad());
    }
    if entries > MOST_ENTRIES {
        return Err(format!("the zip holds {entries} files, more than a game's saves do"));
    }
    f.seek(std::io::SeekFrom::Start(dir_at)).map_err(|e| e.to_string())?;
    let mut dir = vec![0; dir_size as usize];
    f.read_exact(&mut dir).map_err(|e| e.to_string())?;
    let (mut at, mut total) = (0usize, 0u64);
    for _ in 0..entries {
        if dir.get(at..at + 4) != Some(&[0x50, 0x4b, 0x01, 0x02][..]) {
            return Err(bad());
        }
        let made_by = u16_at(&dir, at + 4).ok_or_else(bad)? >> 8;
        let unpacked = u32_at(&dir, at + 24).ok_or_else(bad)?;
        let name_len = u16_at(&dir, at + 28).ok_or_else(bad)? as usize;
        let extra_len = u16_at(&dir, at + 30).ok_or_else(bad)? as usize;
        let comment_len = u16_at(&dir, at + 32).ok_or_else(bad)? as usize;
        let external = u32_at(&dir, at + 38).ok_or_else(bad)?;
        let name = dir.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        if unpacked == 0xffff_ffff {
            return Err(bad());
        }
        // Made on Unix (3): the mode is the high 16 bits; 0o120000 is a link.
        if made_by == 3 && (external >> 16) & 0o170000 == 0o120000 {
            return Err(format!("the zip holds a symbolic link ({name}); saves never do"));
        }
        if name.starts_with('/') || name.contains(':') || name.split('/').any(|p| p == "..") {
            return Err(format!("the zip holds a path outside its own folder ({name})"));
        }
        total += unpacked;
        if total > MOST_BYTES {
            return Err(format!("the zip unpacks to more than {} MB, more than a game's saves do", MOST_BYTES >> 20));
        }
        at += 46 + name_len + extra_len + comment_len;
    }
    Ok(())
}

/// Unpacks `zip` into `into` with Windows' own `tar` (Windows 10 and later),
/// after [`check_zip`].
pub fn unzip(zip: &Path, into: &Path) -> Result<(), String> {
    check_zip(zip)?;
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let tar = std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("System32")
        .join("tar.exe");
    let out = std::process::Command::new(tar)
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(into)
        .output()
        .map_err(|e| format!("Windows' tar could not be started: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("the zip could not be unpacked: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

// ---------------------------------------------------------------------------
// The export's folder
// ---------------------------------------------------------------------------

/// Whether `path` is a plain folder (`dir`) or a plain file: not a
/// symbolic link, junction or other reparse point, which is not followed.
fn plain(path: &Path, dir: bool) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::fs::symlink_metadata(path).is_ok_and(|m| {
        !m.file_type().is_symlink()
            && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && if dir { m.is_dir() } else { m.is_file() }
    })
}

/// The plain folders in `dir`, sorted.
fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| plain(p, true))
        .collect();
    v.sort();
    v
}

/// The export's own folder: `dir` or a folder in it (two levels at most)
/// that holds `editable\`.
pub fn find_root(dir: &Path) -> Option<PathBuf> {
    let mut level = vec![dir.to_path_buf()];
    for _ in 0..3 {
        if let Some(found) = level.iter().find(|d| plain(&d.join("editable"), true)) {
            return Some(found.clone());
        }
        level = level.iter().flat_map(|d| sub_dirs(d)).collect();
    }
    None
}

/// `NNNN-<rest>`: the number and the rest.
fn numbered(file: &str) -> Option<(u32, &str)> {
    let (n, rest) = file.split_once('-')?;
    (n.len() == 4 && !rest.is_empty()).then_some(())?;
    Some((n.parse().ok()?, rest))
}

/// The game's save API's rule for a container name (`xgamesave`
/// `valid_container`): a path of letters, digits, `_` and `/`, a file part of
/// letters, digits, `_`, `.` and `-`, not empty, no `..`, 256 at most.
fn valid_container(name: &str) -> bool {
    let (path, file) = name.rsplit_once('/').unwrap_or(("", name));
    name.len() <= 256
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'/')
        && !file.is_empty()
        && !file.ends_with('.')
        && !file.contains("..")
        && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// The value of `"key": "value"` in a JSON text (the first), without a JSON
/// parser: what follows the key's colon, up to the next quote.
fn json_string<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let after = &text[text.find(&format!("\"{key}\""))? + key.len() + 2..];
    let after = after.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&after[..after.find('"')?])
}

/// The export's containers. Fails for an export without its
/// `title_metadata.json`, of another title, with a container name the game
/// would refuse, with a link or other non-plain file, empty, or too large.
pub fn read(root: &Path) -> Result<Export, String> {
    let meta = root.join("title_metadata.json");
    if !plain(&meta, false) {
        return Err("the export has no title_metadata.json, so its game cannot be told".to_owned());
    }
    let meta = std::fs::read_to_string(&meta).map_err(|e| format!("title_metadata.json: {e}"))?;
    if json_string(&meta, "titleId") != Some(TITLE_ID) {
        return Err("this export is of another game (its title_metadata.json names another title)".to_owned());
    }
    let editable = root.join("editable");
    let mut dirs: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&editable).map_err(|e| format!("{}: {e}", editable.display()))?.flatten() {
        let path = entry.path();
        let file = entry.file_name().to_string_lossy().into_owned();
        if !plain(&path, true) {
            return Err(format!("{file} in the export is a link or not a folder; it is not read"));
        }
        if let Some((n, name)) = numbered(&file) {
            dirs.push((n, name.to_owned(), path));
        }
    }
    dirs.sort_by_key(|(n, _, _)| *n);
    let (mut containers, mut empty, mut bytes) = (Vec::new(), Vec::new(), 0u64);
    for (_, name, dir) in dirs {
        if !valid_container(&name) {
            return Err(format!("container name \"{name}\" is not one the game takes"));
        }
        let mut blobs: Vec<(u32, String, PathBuf)> = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
            let path = entry.path();
            let file = entry.file_name().to_string_lossy().into_owned();
            if !plain(&path, false) {
                return Err(format!("{name}\\{file} in the export is a link or not a file; it is not read"));
            }
            if let Some((n, blob)) = numbered(&file) {
                bytes += std::fs::symlink_metadata(&path).map_or(0, |m| m.len());
                blobs.push((n, blob.to_owned(), path));
            }
        }
        blobs.sort_by_key(|(n, _, _)| *n);
        if blobs.is_empty() {
            empty.push(name);
            continue;
        }
        containers.push(Container { name, blobs: blobs.into_iter().map(|(_, b, p)| (b, p)).collect() });
    }
    if containers.is_empty() {
        return Err("no containers with saves found in the export's editable folder".to_owned());
    }
    if bytes > MOST_BYTES {
        return Err(format!("the export holds {} MB, more than a game's saves can", bytes >> 20));
    }
    Ok(Export { containers, empty })
}

// ---------------------------------------------------------------------------
// larp's saves
// ---------------------------------------------------------------------------

/// A container's folder name as larp makes it (`xgamesave::container_dir`).
fn container_folder(name: &str) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let mut readable: String = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    readable.truncate(100);
    format!("{readable}~{hash:016x}")
}

/// larp's manifest: container name, display name, blob names, each a u32
/// LE length and its bytes.
fn manifest(name: &str, blobs: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in [name, name].into_iter().chain(blobs.iter().copied()) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    out
}

/// The folder the game opens under a profile's saves: the one service
/// configuration folder there, else the title's.
pub fn provider(saves: &Path) -> PathBuf {
    let user = saves.join(USER);
    match sub_dirs(&user).as_slice() {
        [one] => one.clone(),
        _ => user.join(SERVICE),
    }
}

/// Writes `data`'s file `from` to `to` and flushes it to disk.
fn copy_flushed(from: &Path, to: &Path) -> std::io::Result<()> {
    let data = std::fs::read(from)?;
    let mut file = std::fs::File::create(to)?;
    file.write_all(&data)?;
    file.sync_all()
}

/// Writes `data` to `to` and flushes it to disk.
fn write_flushed(to: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(to)?;
    file.write_all(data)?;
    file.sync_all()
}

/// Imports the containers under `saves` (a profile's saves folder): every
/// new version is written and flushed first, then renamed into place. If
/// any staging fails, nothing goes in (the staged versions are removed);
/// a rename that fails is reported with what did go in.
pub fn import(containers: &[Container], saves: &Path) -> Imported {
    let root = provider(saves);
    let mut staged: Vec<(&str, PathBuf, PathBuf)> = Vec::new();
    let mut fail = None;
    for c in containers {
        let dir = root.join(container_folder(&c.name));
        let stage = || -> Result<(PathBuf, PathBuf), String> {
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let highest = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.file_name().to_str()?.trim_end_matches(".new").strip_prefix('v')?.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            let number = highest + 1;
            let part = dir.join(format!("v{number}.new"));
            let _ = std::fs::remove_dir_all(&part);
            std::fs::create_dir_all(&part).map_err(|e| format!("{}: {e}", part.display()))?;
            for (i, (_, file)) in c.blobs.iter().enumerate() {
                copy_flushed(file, &part.join(i.to_string())).map_err(|e| format!("{}: {e}", file.display()))?;
            }
            let names: Vec<&str> = c.blobs.iter().map(|(n, _)| n.as_str()).collect();
            write_flushed(&part.join("manifest"), &manifest(&c.name, &names))
                .map_err(|e| format!("{}: {e}", part.display()))?;
            Ok((part, dir.join(format!("v{number}"))))
        };
        match stage() {
            Ok((part, done)) => staged.push((c.name.as_str(), part, done)),
            Err(e) => {
                fail = Some((c.name.clone(), e));
                break;
            }
        }
    }
    let mut out = Imported::default();
    if let Some((first, why)) = fail {
        for (_, part, _) in &staged {
            let _ = std::fs::remove_dir_all(part);
        }
        let others: Vec<(String, String)> = containers
            .iter()
            .filter(|c| c.name != first)
            .map(|c| (c.name.clone(), "not imported: another failed".to_owned()))
            .collect();
        out.failed.push((first, why));
        out.failed.extend(others);
        return out;
    }
    for (name, part, done) in staged {
        match std::fs::rename(&part, &done) {
            Ok(()) => out.done.push(name.to_owned()),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&part);
                out.failed.push((name.to_owned(), format!("{}: {e}", done.display())));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("revictory-xboxsave-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// An export with made-up containers and blobs (none of the game's).
    fn export(at: &Path, containers: &[(&str, &[(&str, &[u8])])]) -> PathBuf {
        let root = at.join("export-1");
        std::fs::create_dir_all(root.join("editable")).unwrap();
        std::fs::write(root.join("title_metadata.json"), format!("{{\n  \"titleId\": \"{TITLE_ID}\"\n}}")).unwrap();
        for (i, (name, blobs)) in containers.iter().enumerate() {
            let dir = root.join("editable").join(format!("{i:04}-{name}"));
            std::fs::create_dir_all(&dir).unwrap();
            for (j, (blob, data)) in blobs.iter().enumerate() {
                std::fs::write(dir.join(format!("{j:04}-{blob}")), data).unwrap();
            }
        }
        root
    }

    #[test]
    fn folder_names_are_larps() {
        // FNV-1a 64 computed apart from this code; larp's folder name rule.
        assert_eq!(container_folder("Test"), "Test~2474e7fb1aec9f05");
        assert_eq!(container_folder("a/b"), "a%2Fb~e620c3190468cf61");
    }

    #[test]
    fn imports_as_a_new_version() {
        let at = scratch("new");
        let root = export(&at, &[("Test", &[("Data", b"data"), ("Head", b"head")]), ("Empty", &[])]);
        assert_eq!(find_root(&at).as_deref(), Some(root.as_path()));
        let read = read(&root).unwrap();
        assert_eq!(read.containers.len(), 1);
        assert_eq!(read.empty, ["Empty"]);

        let saves = at.join("saves");
        let old = provider(&saves).join(container_folder("Test")).join("v7");
        std::fs::create_dir_all(&old).unwrap();
        let done = import(&read.containers, &saves);
        assert_eq!((done.done.as_slice(), done.failed.len()), (&["Test".to_owned()][..], 0));
        let v8 = provider(&saves).join(container_folder("Test")).join("v8");
        assert_eq!(std::fs::read(v8.join("0")).unwrap(), b"data");
        assert_eq!(std::fs::read(v8.join("1")).unwrap(), b"head");
        assert_eq!(std::fs::read(v8.join("manifest")).unwrap(), manifest("Test", &["Data", "Head"]));
        let _ = std::fs::remove_dir_all(at);
    }

    #[test]
    fn a_failed_container_imports_nothing() {
        let at = scratch("partial");
        let root = export(&at, &[("One", &[("Data", b"1")]), ("Two", &[("Data", b"2")])]);
        let mut read = read(&root).unwrap();
        // The second container's blob is gone by the time it is copied.
        read.containers[1].blobs[0].1 = root.join("missing");
        let saves = at.join("saves");
        let done = import(&read.containers, &saves);
        assert!(done.done.is_empty());
        assert_eq!(done.failed.len(), 2);
        let one = provider(&saves).join(container_folder("One"));
        assert!(std::fs::read_dir(&one).map_or(0, |d| d.count()) == 0, "nothing of One stays");
        let _ = std::fs::remove_dir_all(at);
    }

    #[test]
    fn refuses_bad_exports() {
        let at = scratch("bad");
        let root = export(&at, &[("..evil", &[("Data", b"x")])]);
        assert!(read(&root).unwrap_err().contains("not one the game takes"));
        std::fs::write(root.join("title_metadata.json"), "{\"titleId\": \"20354561229\"}").unwrap();
        assert!(read(&root).unwrap_err().contains("another game"));
        std::fs::remove_file(root.join("title_metadata.json")).unwrap();
        assert!(read(&root).unwrap_err().contains("no title_metadata.json"));
        let _ = std::fs::remove_dir_all(at);
    }

    #[test]
    fn links_are_not_followed() {
        let at = scratch("links");
        let root = export(&at, &[("Test", &[("Data", b"x")])]);
        let secret = at.join("secret.txt");
        std::fs::write(&secret, b"secret").unwrap();
        // A file link needs a privilege or developer mode: skipped without.
        if std::os::windows::fs::symlink_file(&secret, root.join("editable/0000-Test/0001-Link")).is_ok() {
            assert!(read(&root).unwrap_err().contains("link"));
        }
        let _ = std::fs::remove_dir_all(at);
    }

    #[test]
    fn junctions_are_not_followed() {
        // A directory junction (a reparse point any user can make) where a
        // container should be: refused, not read through.
        let at = scratch("junction");
        let root = export(&at, &[("Test", &[("Data", b"x")])]);
        let elsewhere = at.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("0000-Data"), b"secret").unwrap();
        let junction = root.join("editable").join("0001-Other");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&elsewhere)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J: {}", String::from_utf8_lossy(&made.stderr));
        assert!(read(&root).unwrap_err().contains("link"));
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(at);
    }

    #[test]
    fn zips_are_checked_before_unpacking() {
        let at = scratch("zip");
        export(&at, &[("Test", &[("Data", b"data")])]);
        let zip = at.join("export.zip");
        let tar = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32").join("tar.exe");
        let made = std::process::Command::new(tar)
            .args(["-a", "-cf"])
            .arg(&zip)
            .arg("-C")
            .arg(&at)
            .arg("export-1")
            .status()
            .unwrap();
        assert!(made.success());
        check_zip(&zip).unwrap();
        let into = at.join("unpacked");
        unzip(&zip, &into).unwrap();
        let root = find_root(&into).unwrap();
        assert_eq!(read(&root).unwrap().containers[0].name, "Test");
        // Not a zip at all.
        let not = at.join("not.zip");
        std::fs::write(&not, b"hello").unwrap();
        assert!(check_zip(&not).is_err());
        let _ = std::fs::remove_dir_all(at);
    }
}
