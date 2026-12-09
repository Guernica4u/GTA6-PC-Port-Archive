//! `victory config-export` / `victory config-import`: the user's settings
//! files as one portable profile, plus the launcher's EXPORT / IMPORT PROFILE
//! buttons.
//!
//! A profile is a small hand-written text format with no dependencies: a
//! header of `key = value` lines, then one section per settings file whose
//! contents are copied byte for byte after a `length` line. The `length`
//! makes the contents unambiguous whatever a settings file holds:
//!
//! ```text
//! # ReVIctory settings profile, written by `victory config-export`.
//! # Settings files only, by base name: no paths, no user names.
//! format = 1
//! app = victory
//! app_version = 0.9.0
//! unix_time = 1765283000
//! files = launcher.txt, overlay.txt
//!
//! [file launcher.txt]
//! length = 56
//! ...exactly 56 bytes of launcher.txt...
//! [file overlay.txt]
//! length = 42
//! ...exactly 42 bytes of overlay.txt...
//! ```
//!
//! Only [`FILES`] may be carried, always by base name: an absolute path, a
//! `..` component, a sub-folder or any other name is refused when a profile
//! is imported, and the header's file list must match the sections exactly.
//! A profile therefore holds no paths and no user names, and can be moved
//! between PCs.
//!
//! Import backs up every current file it is about to replace first
//! (`<name>.bak-<unix>`, then `<name>.bak-<unix>-2`, ...), then writes each
//! file atomically (a temp file in the settings folder renamed over the old
//! one), and never deletes a file the profile does not list.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

/// The settings files a profile carries, in the order it writes them. Only
/// these names are accepted when importing, so a profile can never name
/// another file, an absolute path or a `..` component.
pub(crate) const FILES: [&str; 4] = ["dev_settings.ini", "launcher.txt", "overlay.txt", "bindings.txt"];

/// The profile format this build writes and reads (the header's `format`).
const FORMAT: u32 = 1;
/// The header's `app`: a profile is only imported by what wrote it.
const APP: &str = "victory";
/// Most one settings file may be: they are a few KiB, so this bound stops a
/// crafted profile from making the importer write a huge file.
pub(crate) const MAX_FILE_BYTES: usize = 1024 * 1024;
/// Most a whole profile may be, checked before it is read into memory.
pub(crate) const MAX_PROFILE_BYTES: u64 = 5 * 1024 * 1024;
/// Longest `app_version` the header may carry.
const MAX_VERSION_BYTES: usize = 64;

/// Unix seconds, for the header and for backup/temp names.
pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The folder the launcher reads and writes the settings files in
/// (`%LOCALAPPDATA%\revictory`), the same one `zip-logs` reads.
pub(crate) fn settings_home() -> Result<PathBuf> {
    let var = |key: &str| std::env::var_os(key).filter(|value| !value.is_empty()).map(PathBuf::from);
    let base = var("LOCALAPPDATA")
        .or_else(|| var("XDG_CACHE_HOME"))
        .or_else(|| var("HOME").map(|home| home.join(".cache")))
        .context("cannot find a user folder for the settings; set LOCALAPPDATA and run again")?;
    Ok(base.join("revictory"))
}

/// What [`export`] wrote.
#[derive(Debug)]
pub(crate) struct ExportReport {
    /// The profile file.
    pub(crate) path: PathBuf,
    /// Its size in bytes.
    pub(crate) bytes: usize,
    /// The settings files it holds, with their sizes.
    pub(crate) files: Vec<(String, usize)>,
}

/// What [`import`] wrote and what it backed up first.
#[derive(Debug)]
pub(crate) struct ImportReport {
    /// The settings files written, with their sizes.
    pub(crate) files: Vec<(String, usize)>,
    /// The backups made before anything was written.
    pub(crate) backups: Vec<PathBuf>,
}

/// Writes `home`'s settings files to the profile `out`. A missing settings
/// folder or missing files are not an error: the profile then carries what
/// there is (possibly nothing).
pub(crate) fn export(home: &Path, out: &Path, unix: u64) -> Result<ExportReport> {
    let mut files = Vec::new();
    for name in FILES {
        let path = home.join(name);
        if !path.is_file() {
            continue;
        }
        let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        anyhow::ensure!(
            data.len() <= MAX_FILE_BYTES,
            "{} is {} bytes; a profile carries settings files of at most {} bytes",
            path.display(),
            data.len(),
            MAX_FILE_BYTES
        );
        files.push((name.to_owned(), data));
    }
    let bytes = encode(&files, env!("CARGO_PKG_VERSION"), unix);
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_PROFILE_BYTES,
        "the settings profile would be {} bytes; at most {} is written",
        bytes.len(),
        MAX_PROFILE_BYTES
    );
    write_atomic(out, &bytes, unix)?;
    Ok(ExportReport {
        path: out.to_path_buf(),
        bytes: bytes.len(),
        files: files.iter().map(|(name, data)| (name.clone(), data.len())).collect(),
    })
}

/// Reads the profile `input` and restores its settings files into `home`,
/// backing up every file it replaces first and never deleting anything the
/// profile does not list. `home` is created when missing.
pub(crate) fn import(input: &Path, home: &Path, unix: u64) -> Result<ImportReport> {
    let metadata = fs::metadata(input).with_context(|| format!("reading {}", input.display()))?;
    anyhow::ensure!(metadata.is_file(), "{} is not a file", input.display());
    anyhow::ensure!(
        metadata.len() <= MAX_PROFILE_BYTES,
        "{} is {} bytes; a settings profile is at most {} bytes",
        input.display(),
        metadata.len(),
        MAX_PROFILE_BYTES
    );
    let bytes = fs::read(input).with_context(|| format!("reading {}", input.display()))?;
    let files = parse(&bytes).with_context(|| format!("{} is not a usable settings profile", input.display()))?;
    fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    // Back every current file up first, and write nothing until all the
    // backups are made: a failed backup leaves the settings as they were.
    let backups = make_backups(home, &files, unix)?;
    write_files(home, &files, unix)?;
    Ok(ImportReport {
        files: files.iter().map(|(name, data)| (name.clone(), data.len())).collect(),
        backups,
    })
}

/// The profile bytes: the header, then a section per settings file.
fn encode(files: &[(String, Vec<u8>)], app_version: &str, unix: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"# ReVIctory settings profile, written by `victory config-export`.\n");
    out.extend_from_slice(b"# Settings files only, by base name: no paths, no user names.\n");
    out.extend_from_slice(format!("format = {FORMAT}\n").as_bytes());
    out.extend_from_slice(format!("app = {APP}\n").as_bytes());
    out.extend_from_slice(format!("app_version = {app_version}\n").as_bytes());
    out.extend_from_slice(format!("unix_time = {unix}\n").as_bytes());
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    out.extend_from_slice(format!("files = {}\n\n", names.join(", ")).as_bytes());
    for (name, data) in files {
        out.extend_from_slice(format!("[file {name}]\nlength = {}\n", data.len()).as_bytes());
        out.extend_from_slice(data);
        out.extend_from_slice(b"\n");
    }
    out
}

/// Reads a profile, refusing anything [`encode`] would not have written:
/// unknown keys, unknown file names, absolute or `..` names, a file list the
/// sections do not match, and contents over [`MAX_FILE_BYTES`].
fn parse(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_PROFILE_BYTES,
        "the profile is {} bytes; at most {} is read",
        bytes.len(),
        MAX_PROFILE_BYTES
    );
    let mut cursor = Cursor { bytes, at: 0 };
    let mut format: Option<u32> = None;
    let mut app: Option<String> = None;
    let mut version: Option<String> = None;
    let mut unix_time: Option<u64> = None;
    let mut listed: Option<Vec<String>> = None;
    let mut section: Option<String> = None;
    while let Some(raw) = cursor.line() {
        let line = trim(raw);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        if line[0] == b'[' {
            section = Some(section_name(line)?.to_owned());
            break;
        }
        let (key, value) = key_value(line)?;
        match key {
            "format" => {
                anyhow::ensure!(format.is_none(), "the profile repeats its format line");
                format = Some(number(value, "format")?);
            }
            "app" => {
                anyhow::ensure!(app.is_none(), "the profile repeats its app line");
                app = Some(value.to_owned());
            }
            "app_version" => {
                anyhow::ensure!(version.is_none(), "the profile repeats its app_version line");
                anyhow::ensure!(
                    !value.is_empty() && value.len() <= MAX_VERSION_BYTES,
                    "the profile's app_version is not a version string"
                );
                version = Some(value.to_owned());
            }
            "unix_time" => {
                anyhow::ensure!(unix_time.is_none(), "the profile repeats its unix_time line");
                unix_time = Some(number(value, "unix_time")?);
            }
            "files" => {
                anyhow::ensure!(listed.is_none(), "the profile repeats its files line");
                listed = Some(listed_names(value));
            }
            other => bail!("the profile has an unknown header key {other:?} (only format, app, app_version, unix_time and files)"),
        }
    }
    let format: u32 = format.context("the profile has no format line: it is not a ReVIctory settings profile")?;
    anyhow::ensure!(
        format == FORMAT,
        "the profile's format {format} is not supported (this build reads format {FORMAT})"
    );
    anyhow::ensure!(
        app.as_deref() == Some(APP),
        "the profile was not written by victory (app = {:?})",
        app.as_deref().unwrap_or("(none)")
    );
    version.context("the profile has no app_version line")?;
    unix_time.context("the profile has no unix_time line")?;
    let listed = listed.context("the profile has no files line")?;

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    while let Some(name) = section.take() {
        check_name(&name)?;
        anyhow::ensure!(
            !files.iter().any(|(present, _)| present == &name),
            "the profile carries {name} twice"
        );
        let line = cursor
            .line()
            .with_context(|| format!("the profile ends after [file {name}] without a length line"))?;
        let (key, value) = key_value(trim(line))?;
        anyhow::ensure!(
            key == "length",
            "the profile's [file {name}] section has an unknown key {key:?} (only length)"
        );
        let length: usize = number(value, "length")?;
        anyhow::ensure!(
            length <= MAX_FILE_BYTES,
            "the profile says {name} is {length} bytes; a settings file is at most {MAX_FILE_BYTES}"
        );
        let data = cursor
            .take(length)
            .with_context(|| format!("the profile ends inside {name}: it says {length} bytes"))?;
        files.push((name, data.to_vec()));
        if cursor.at == bytes.len() {
            break;
        }
        anyhow::ensure!(
            bytes[cursor.at] == b'\n',
            "the profile has no line break after the contents of {}",
            files.last().map_or("a file", |(name, _)| name.as_str())
        );
        cursor.at += 1;
        if cursor.at == bytes.len() {
            break;
        }
        let line = cursor.line().context("the profile ends after a file's contents")?;
        section = Some(section_name(trim(line))?.to_owned());
    }

    // The header's list and the sections must be the same set: nothing extra
    // is carried without being announced, nothing announced is missing.
    for name in &listed {
        check_name(name)?;
    }
    let mut sorted_listed = listed.clone();
    sorted_listed.sort();
    sorted_listed.dedup();
    anyhow::ensure!(sorted_listed.len() == listed.len(), "the profile's files line lists a file twice");
    let mut carried: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    carried.sort();
    anyhow::ensure!(
        sorted_listed == carried,
        "the profile's files line lists {listed:?} but it carries {carried:?}"
    );
    Ok(files)
}

/// A file name in the profile: a bare settings file name, never a path.
fn check_name(name: &str) -> Result<()> {
    let path_like = name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|c| matches!(c, '/' | '\\' | ':'));
    anyhow::ensure!(
        !path_like,
        "the profile file {name:?} is not a relative file name (only bare settings file names are allowed)"
    );
    anyhow::ensure!(
        FILES.contains(&name),
        "the profile file {name:?} is not one of the settings files a profile carries ({})",
        FILES.join(", ")
    );
    Ok(())
}

/// The header's `files` list: comma-separated names, possibly none.
fn listed_names(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A header or section line as `key = value`, text only.
fn key_value(line: &[u8]) -> Result<(&str, &str)> {
    let line = text(line, "line")?;
    let (key, value) = line
        .split_once('=')
        .with_context(|| format!("the profile has a line that is not `key = value`: {line:?}"))?;
    Ok((key.trim(), value.trim()))
}

/// `[file <name>]` to the name.
fn section_name(line: &[u8]) -> Result<&str> {
    let line = text(line, "section header")?;
    let inner = line
        .strip_prefix('[')
        .and_then(|line| line.strip_suffix(']'))
        .with_context(|| format!("the profile has a line that is not a `[file <name>]` section: {line:?}"))?;
    inner
        .strip_prefix("file ")
        .with_context(|| format!("the profile has a section that is not `[file <name>]`: {line:?}"))
}

fn text<'a>(bytes: &'a [u8], what: &str) -> Result<&'a str> {
    std::str::from_utf8(bytes).with_context(|| format!("the profile has a {what} that is not UTF-8"))
}

fn number<T: std::str::FromStr>(value: &str, key: &str) -> Result<T> {
    value
        .parse()
        .map_err(|_| anyhow!("the profile's {key} is not a number: {value:?}"))
}

fn trim(line: &[u8]) -> &[u8] {
    line.trim_ascii()
}

/// A byte cursor whose [`Cursor::line`] reads one line without its `\n` (and
/// an optional `\r`) and [`Cursor::take`] reads exact contents.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn line(&mut self) -> Option<&'a [u8]> {
        if self.at >= self.bytes.len() {
            return None;
        }
        let start = self.at;
        let end = self.bytes[start..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(self.bytes.len(), |found| start + found);
        self.at = (end + 1).min(self.bytes.len());
        let line = &self.bytes[start..end];
        Some(line.strip_suffix(b"\r").unwrap_or(line))
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        if end > self.bytes.len() {
            return None;
        }
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Some(taken)
    }
}

/// Backs up each settings file in `home` that `files` would replace, before
/// any of them is written.
fn make_backups(home: &Path, files: &[(String, Vec<u8>)], unix: u64) -> Result<Vec<PathBuf>> {
    let mut backups = Vec::new();
    for (name, _) in files {
        let target = home.join(name);
        if !target.is_file() {
            continue;
        }
        let backup = backup_path(home, name, unix)?;
        fs::copy(&target, &backup)
            .with_context(|| format!("backing up {} to {}", target.display(), backup.display()))?;
        backups.push(backup);
    }
    Ok(backups)
}

/// One name per current file: `<name>.bak-<unix>`, or `<name>.bak-<unix>-2`
/// and up when that name is taken.
fn backup_path(home: &Path, name: &str, unix: u64) -> Result<PathBuf> {
    let base = format!("{name}.bak-{unix}");
    let mut candidate = home.join(&base);
    if !candidate.exists() {
        return Ok(candidate);
    }
    for n in 2..1000 {
        candidate = home.join(format!("{base}-{n}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!("cannot name a backup for {name}: too many backups of it exist already")
}

/// Writes every settings file in `home` atomically, in profile order.
fn write_files(home: &Path, files: &[(String, Vec<u8>)], unix: u64) -> Result<()> {
    for (name, data) in files {
        write_atomic(&home.join(name), data, unix)?;
    }
    Ok(())
}

/// Writes `data` to `path` through a temp file in the same folder, renamed
/// over the old file, so a crash never leaves half a settings file.
fn write_atomic(path: &Path, data: &[u8], unix: u64) -> Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let name = path.file_name().map_or_else(|| "settings".to_owned(), |name| name.to_string_lossy().into_owned());
    let temp = path.with_file_name(format!(".{name}.tmp-{unix}-{}", std::process::id()));
    if let Err(error) = fs::write(&temp, data) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("writing {}", temp.display()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).unwrap();
    }

    fn read_bytes(dir: &Path, name: &str) -> Vec<u8> {
        fs::read(dir.join(name)).unwrap()
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A profile holding one file, made the way the importer would see it.
    fn profile_with(dir: &Path, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.join("profile.toml");
        let bytes = encode(&[(name.to_owned(), contents.to_vec())], "0.9.0", 1);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn config_profile_round_trips_every_settings_file() {
        let home = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        write(home.path(), "dev_settings.ini", "dev.hud=1\r\ndev.menu=0\n");
        write(home.path(), "launcher.txt", "fsr = 1\ncap = 16.667\n");
        write(home.path(), "overlay.txt", "f3_hud = 1\n");
        write(home.path(), "bindings.txt", "forward = W\nlook = mouse\n");
        let out = out_dir.path().join("my-profile.toml");
        let exported = export(home.path(), &out, 1_765_283_000).unwrap();
        assert_eq!(exported.files.len(), FILES.len());
        assert!(exported.bytes > 0);
        assert!(out.is_file());

        let imported_into = tempfile::tempdir().unwrap();
        let report = import(&out, imported_into.path(), 1_765_283_001).unwrap();
        assert_eq!(report.files.len(), FILES.len());
        assert!(report.backups.is_empty(), "a fresh settings folder has nothing to back up");
        for name in FILES {
            assert_eq!(
                read_bytes(home.path(), name),
                read_bytes(imported_into.path(), name),
                "{name} did not come back unchanged"
            );
        }
        // A second import over the now-present files backs each one up.
        let again = import(&out, imported_into.path(), 1_765_283_002).unwrap();
        assert_eq!(again.backups.len(), FILES.len());
        for backup in &again.backups {
            assert!(backup.is_file(), "{}", backup.display());
            assert!(backup.file_name().unwrap().to_string_lossy().contains(".bak-1765283002"));
        }
    }

    #[test]
    fn config_profile_refuses_malformed_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let good = encode(
            &[("launcher.txt".to_owned(), b"a = 1\n".to_vec())],
            "0.9.0",
            1_765_283_000,
        );
        let good_text = String::from_utf8(good.clone()).unwrap();
        assert!(parse(&good).is_ok());
        for broken in [
            Vec::new(),
            b"not a profile at all".to_vec(),
            good[..good.len() - 2].to_vec(), // contents cut short
            good[..good.len() - 12].to_vec(), // section cut off
        ] {
            assert!(parse(&broken).is_err(), "{broken:?}");
        }
        for text in [
            good_text.replace("format = 1", "format = 2"),
            good_text.replace("app = victory", "app = something-else"),
            good_text.replace("files = launcher.txt", "files = overlay.txt"),
            good_text.replace("files = launcher.txt", "files = "),
            good_text.replace("colour = red", "").replace("format = 1", "format = 1\ncolour = red"),
            good_text.replace("length = 6", "length = 999999"),
            good_text.replace("length = 6", "length = lots"),
            good_text.replace("length = 6", "size = 6"),
            good_text.replace("[file launcher.txt]", "[thing launcher.txt]"),
            good_text.replace("unix_time = 1765283000", "unix_time = -1"),
            good_text.to_owned() + "\n[file overlay.txt]\nlength = 1\nx\n",
        ] {
            assert!(parse(text.as_bytes()).is_err(), "{text:?}");
        }
        // An import of a broken profile changes nothing.
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "launcher.txt", "old = 1\n");
        fs::write(dir.path().join("broken.toml"), b"junk").unwrap();
        assert!(import(&dir.path().join("broken.toml"), home.path(), 7).is_err());
        assert_eq!(read_bytes(home.path(), "launcher.txt"), b"old = 1\n");
    }

    #[test]
    fn config_profile_refuses_unknown_file_names() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["reporter.txt", "victory.toml", "settings.ini", "launcher.txt.bak-1", "LAUNCHER.TXT"] {
            let profile = profile_with(dir.path(), name, b"x");
            let error = parse(&fs::read(&profile).unwrap()).unwrap_err().to_string();
            assert!(
                error.contains("not one of the settings files"),
                "{name}: {error}"
            );
        }
    }

    #[test]
    fn config_profile_refuses_paths_and_absolute_names() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "../evil.txt",
            "..\\evil.txt",
            "..\\..\\evil.txt",
            "C:\\evil.txt",
            "C:evil.txt",
            "/etc/passwd",
            "folder/launcher.txt",
            "folder\\launcher.txt",
            "launcher.txt/..",
            ".",
            "..",
            "",
        ] {
            let profile = profile_with(dir.path(), name, b"x");
            let error = parse(&fs::read(&profile).unwrap()).unwrap_err().to_string();
            assert!(
                error.contains("not a relative file name"),
                "{name:?}: {error}"
            );
        }
        // An import of such a profile writes nothing at all.
        let home = tempfile::tempdir().unwrap();
        let profile = profile_with(dir.path(), "../escape.txt", b"x");
        assert!(import(&profile, home.path(), 7).is_err());
        assert!(names_in(home.path()).is_empty(), "{:?}", names_in(home.path()));
        assert!(!home.path().parent().unwrap().join("escape.txt").exists());
    }

    #[test]
    fn config_profile_backs_up_before_writing() {
        let files = vec![
            ("launcher.txt".to_owned(), b"new = 1\n".to_vec()),
            ("overlay.txt".to_owned(), b"new = 2\n".to_vec()),
        ];
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "launcher.txt", "old = 1\n");
        write(home.path(), "overlay.txt", "old = 2\n");

        let backups = make_backups(home.path(), &files, 1_765_283_000).unwrap();
        assert_eq!(backups.len(), 2);
        // Backed up, but nothing is written yet: the current files still differ
        // from what the profile holds.
        assert_eq!(read_bytes(home.path(), "launcher.txt"), b"old = 1\n".to_vec());
        assert_eq!(read_bytes(home.path(), "overlay.txt"), b"old = 2\n".to_vec());
        for backup in &backups {
            let old = if backup.to_string_lossy().contains("launcher.txt") { b"old = 1\n" } else { b"old = 2\n" };
            assert_eq!(fs::read(backup).unwrap(), old.to_vec());
        }

        write_files(home.path(), &files, 1_765_283_000).unwrap();
        assert_eq!(read_bytes(home.path(), "launcher.txt"), b"new = 1\n".to_vec());
        assert_eq!(read_bytes(home.path(), "overlay.txt"), b"new = 2\n".to_vec());

        // A taken backup name is stepped over instead of overwritten.
        write(home.path(), "launcher.txt", "old = 1\n");
        let second = make_backups(home.path(), &files[..1], 1_765_283_000).unwrap();
        assert_eq!(second.len(), 1);
        assert!(second[0].to_string_lossy().ends_with(".bak-1765283000-2"));
        assert_eq!(fs::read(&second[0]).unwrap(), b"old = 1\n".to_vec());
    }

    #[test]
    fn config_profile_writes_atomically_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "launcher.txt", "old = 1\n");
        let profile = profile_with(dir.path(), "launcher.txt", b"new = 1\n");
        import(&profile, home.path(), 1_765_283_000).unwrap();
        assert!(
            !names_in(home.path()).iter().any(|name| name.contains(".tmp-")),
            "a temp file was left behind: {:?}",
            names_in(home.path())
        );
        // The export path is atomic too.
        let out = dir.path().join("exported.toml");
        export(home.path(), &out, 1).unwrap();
        assert!(!names_in(dir.path()).iter().any(|name| name.contains(".tmp-")));
    }

    #[test]
    fn config_profile_tolerates_empty_and_missing_settings() {
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("empty-profile.toml");
        let home = out_dir.path().join("no-settings-yet");
        let exported = export(&home, &out, 1).unwrap();
        assert!(exported.files.is_empty());
        assert_eq!(parse(&fs::read(&out).unwrap()).unwrap().len(), 0);

        let imported_into = out_dir.path().join("settings-created-on-import");
        let report = import(&out, &imported_into, 2).unwrap();
        assert!(report.files.is_empty());
        assert!(report.backups.is_empty());
        assert!(imported_into.is_dir(), "the settings folder is created on import");

        // A folder with one setting file exports just that one.
        let partial_dir = out_dir.path().join("partial");
        fs::create_dir_all(&partial_dir).unwrap();
        write(&partial_dir, "launcher.txt", "a = 1\n");
        let out = out_dir.path().join("partial-profile.toml");
        let exported = export(&partial_dir, &out, 3).unwrap();
        assert_eq!(exported.files, vec![("launcher.txt".to_owned(), 6)]);
    }

    #[test]
    fn config_profile_export_holds_only_bare_relative_names() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "dev_settings.ini", "dev.hud=1\n");
        write(home.path(), "launcher.txt", "fsr = 1\n");
        write(home.path(), "overlay.txt", "f3_hud = 1\n");
        write(home.path(), "bindings.txt", "forward = W\n");
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("profile.toml");
        export(home.path(), &out, 1_765_283_000).unwrap();
        let bytes = fs::read(&out).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        // The saved folder never appears, and the header names no path or user.
        let home_text = home.path().to_string_lossy().into_owned();
        assert!(!text.contains(&home_text), "{text}");
        let header = text.split("\n[file ").next().unwrap();
        assert!(header.lines().all(|line| !line.contains(":\\") && !line.contains("Users")));
        // Every carried name is one of the known bare names.
        let files = parse(&bytes).unwrap();
        assert_eq!(files.len(), FILES.len());
        for (name, _) in &files {
            assert!(FILES.contains(&name.as_str()), "{name}");
            assert!(!name.chars().any(|c| matches!(c, '/' | '\\' | ':')), "{name}");
        }
    }

    #[test]
    fn config_profile_import_never_deletes_files_outside_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        write(home.path(), "launcher.txt", "old-launcher = 1\n");
        write(home.path(), "reporter.txt", "reporter = settings\n");
        write(home.path(), "playtime.txt", "playtime = 1h\n");
        write(home.path(), "bindings.txt", "forward = W\n");
        let profile = profile_with(dir.path(), "launcher.txt", b"new-launcher = 1\n");
        let report = import(&profile, home.path(), 9).unwrap();
        assert_eq!(report.files.len(), 1);
        assert_eq!(read_bytes(home.path(), "launcher.txt"), b"new-launcher = 1\n".to_vec());
        assert_eq!(read_bytes(home.path(), "reporter.txt"), b"reporter = settings\n".to_vec());
        assert_eq!(read_bytes(home.path(), "playtime.txt"), b"playtime = 1h\n".to_vec());
        assert_eq!(read_bytes(home.path(), "bindings.txt"), b"forward = W\n".to_vec());
    }

    #[test]
    fn config_profile_refuses_oversized_files() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("launcher.txt"), vec![b'x'; MAX_FILE_BYTES + 1]).unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        let error = export(home.path(), &out_dir.path().join("p.toml"), 1).unwrap_err().to_string();
        assert!(error.contains("at most"), "{error}");

        let good = encode(&[("launcher.txt".to_owned(), b"x".to_vec())], "0.9.0", 1);
        let text = String::from_utf8(good).unwrap().replace(
            "length = 1",
            &format!("length = {}", MAX_FILE_BYTES + 1),
        );
        let error = parse(text.as_bytes()).unwrap_err().to_string();
        assert!(error.contains("at most"), "{error}");
    }
}
