//! Read-only audit of a console dump folder: is it complete enough to run?
//!
//! The title crashes at boot when a top-level archive is missing, an archive
//! is truncated (0 bytes), a `.rpf` is not really an RPF9 archive (an
//! interrupted download can leave a right-sized file with zeroed blocks), a
//! link does not resolve, or `pack\` is absent, incomplete or split across
//! drives. This module only reads metadata (`std::fs::metadata`, `read_dir`,
//! `read_link`, `canonicalize`) and each archive's 64-byte header; it never
//! creates, moves, writes or deletes anything. The dump's own
//! `dump-manifest.log` is compared for information only: dump tools often
//! write a manifest that does not describe the files exactly, and that never
//! decides the result.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The title's top-level files (archives, the executable and its config).
///
/// Tied to the title version: update this list and [`PACKS`] when the dump's
/// layout changes. The list cannot be derived from the dump itself:
/// `dump-manifest.log` is advisory and often incomplete, and reading the
/// folder only shows what is present, never what is missing.
pub const TOP: [&str; 14] = [
    "game_scarlett_master.exe",
    "MicrosoftGame.config",
    "anim.rpf",
    "appdata0.rpf",
    "audio.rpf",
    "common.rpf",
    "data.rpf",
    "levels.rpf",
    "movies.rpf",
    "navmeshes.rpf",
    "packs.rpf",
    "script.rpf",
    "shaders.rpf",
    "textures.rpf",
];

/// The packs under `pack\`, each a folder with at least one archive named
/// after it. Tied to the title version, like [`TOP`].
pub const PACKS: [&str; 9] = [
    "core_bvh4",
    "core_licenses",
    "core_restofworld",
    "core_restofworld001",
    "shared_minigame000",
    "shared_minigame000_bvh4",
    "story000",
    "story000_bvh4",
    "story000_restofworld",
];

/// The dump tool's own file list (advisory only).
pub const MANIFEST: &str = "dump-manifest.log";

/// The archive the title reads before anything else: its startup archive.
pub const STARTUP_ARCHIVE: &str = "appdata0.rpf";

/// RPF9's header, before the table of contents (`crate::rpf9`): the first
/// 0x40 bytes, then the table the header's words at +4 and +8 size.
pub const RPF9_HEADER_LEN: u64 = 0x40;

/// What reading a file's RPF9 header says about it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArchiveHealth {
    /// Starts with `9FPR` and the table of contents the header sizes fits in
    /// the file.
    Ok,
    /// Starts with `9FPR` but is shorter than the 0x40-byte header.
    ShortHeader { len: u64 },
    /// Starts with `9FPR` but the header sizes a table to `needed` bytes from
    /// its start, past the `len` bytes there are.
    TableCut { needed: u64, len: u64 },
    /// Does not start with `9FPR`; these are its first bytes (zeros when
    /// empty).
    NotRpf9 { magic: [u8; 4] },
}

impl ArchiveHealth {
    /// True for an archive that reads.
    pub fn is_ok(self) -> bool {
        self == ArchiveHealth::Ok
    }

    /// Why it is not a readable RPF9 archive, in words for the report.
    pub fn describe(self) -> String {
        match self {
            ArchiveHealth::Ok => "reads as RPF9".to_owned(),
            ArchiveHealth::ShortHeader { len } => format!(
                "starts as RPF9 but is only {len} bytes, shorter than its 64-byte header"
            ),
            ArchiveHealth::TableCut { needed, len } => format!(
                "starts as RPF9 but its header sizes a table to {needed} bytes and the file has {len}"
            ),
            ArchiveHealth::NotRpf9 { magic } => {
                format!("does not start with 9FPR (starts with {magic:02X?})")
            }
        }
    }
}

/// Whether `header` (a file's first bytes) and `len` (the file's size) read as
/// an RPF9 archive whose table of contents lies inside the file. Pure, so the
/// rules can be tested without files. A table-size word of 0 claims nothing
/// and passes.
pub fn rpf9_health(header: &[u8], len: u64) -> ArchiveHealth {
    if !crate::rpf9::is_rpf9(header) {
        let mut magic = [0u8; 4];
        let read = header.len().min(magic.len());
        magic[..read].copy_from_slice(&header[..read]);
        return ArchiveHealth::NotRpf9 { magic };
    }
    if header.len() < RPF9_HEADER_LEN as usize {
        return ArchiveHealth::ShortHeader { len };
    }
    let table = u32::from_le_bytes(header[8..12].try_into().expect("4 bytes"));
    let needed = RPF9_HEADER_LEN + u64::from(table);
    if needed > len {
        return ArchiveHealth::TableCut { needed, len };
    }
    ArchiveHealth::Ok
}

/// How severe one finding is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Ok,
    Warn,
    Bad,
}

/// One line of the audit: what was checked, the outcome and what to do.
#[derive(Clone, Debug)]
pub struct Finding {
    pub level: Level,
    pub title: String,
    pub detail: String,
    /// What "Show me" opens in Explorer.
    pub path: Option<PathBuf>,
}

/// Everything the audit checked.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// `pack\` is missing, incomplete or partly elsewhere.
    pub pack_problem: bool,
    pub files: u64,
    pub bytes: u64,
    /// The dump's own file list, compared for information only.
    pub manifest_note: Option<ManifestNote>,
}

/// A calm, collapsed note about `dump-manifest.log`; `details` sit behind an
/// expander.
#[derive(Clone, Debug)]
pub struct ManifestNote {
    pub summary: String,
    pub details: Vec<String>,
}

impl Report {
    /// The most severe finding.
    pub fn worst(&self) -> Level {
        if self.findings.iter().any(|f| f.level == Level::Bad) {
            Level::Bad
        } else if self.findings.iter().any(|f| f.level == Level::Warn) {
            Level::Warn
        } else {
            Level::Ok
        }
    }

    /// How many findings are not `Ok`.
    pub fn problems(&self) -> usize {
        self.findings.iter().filter(|f| f.level != Level::Ok).count()
    }

    /// The finding a viewer should show first (the worst one), if any.
    pub fn worst_finding(&self) -> Option<&Finding> {
        self.findings
            .iter()
            .find(|f| f.level == Level::Bad)
            .or_else(|| self.findings.iter().find(|f| f.level == Level::Warn))
    }
}

/// One manifest line: `SHA-256 | SIZE | MODIFIED | REL_PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub size: u64,
    pub path: String,
}

/// Parses a `dump-manifest.log` into its entries and the "Total entries" the
/// header states (a manifest may list only some of them).
pub fn parse_manifest(text: &str) -> (Vec<Entry>, Option<u64>) {
    let mut total = None;
    let mut out = Vec::new();
    for line in text.lines() {
        let text = line.trim();
        if let Some(rest) = text.strip_prefix('#') {
            if let Some(i) = rest.find("Total entries:") {
                let digits: String = rest[i + "Total entries:".len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == ',')
                    .filter(|c| *c != ',')
                    .collect();
                total = digits.parse().ok();
            }
            continue;
        }
        let parts: Vec<&str> = text.split('|').map(str::trim).collect();
        if parts.len() == 4
            && let Ok(size) = parts[1].parse()
        {
            out.push(Entry {
                size,
                path: parts[3].replace('/', "\\"),
            });
        }
    }
    (out, total)
}

/// Size of `p` following links; `Err` says why it cannot be read.
fn resolved_len(p: &Path) -> Result<u64, String> {
    std::fs::metadata(p)
        .map(|m| if m.is_dir() { 0 } else { m.len() })
        .map_err(|e| e.to_string())
}

fn is_rpf(p: &Path) -> bool {
    p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("rpf"))
}

/// Reads an archive's first 64 bytes and nothing else (read-only): whether the
/// file reads as an RPF9 archive whose table of contents fits inside it.
fn archive_health(path: &Path) -> std::io::Result<ArchiveHealth> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut header = [0u8; RPF9_HEADER_LEN as usize];
    let mut read = 0;
    while read < header.len() {
        match file.read(&mut header[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(error) => return Err(error),
        }
    }
    Ok(rpf9_health(&header[..read], len))
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// True when `pack_dir` (or any link inside it) resolves into `target_dir`.
fn pack_uses_dir(pack_dir: &Path, target_dir: &Path) -> bool {
    let Ok(canon_target) = std::fs::canonicalize(target_dir) else {
        return false;
    };
    fn scan(dir: &Path, canon_target: &Path, depth: u32) -> bool {
        if let Ok(here) = std::fs::canonicalize(dir)
            && here.starts_with(canon_target)
        {
            return true;
        }
        if depth >= 4 {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_link(&path)
                && let Ok(target) = std::fs::canonicalize(&path)
                && target.starts_with(canon_target)
            {
                return true;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) && scan(&path, canon_target, depth + 1) {
                return true;
            }
        }
        false
    }
    scan(pack_dir, &canon_target, 0)
}

/// What identifies a folder on this machine, so a link that loops back to one
/// already walked is seen: the volume serial and file id on Windows, the
/// canonical path elsewhere.
#[cfg(windows)]
type DirId = (u32, u64);
#[cfg(not(windows))]
type DirId = PathBuf;

/// The identity of the folder `path` (following links); `None` when it cannot
/// be read.
#[cfg(windows)]
fn dir_id(path: &Path) -> Option<DirId> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is a terminated path, the flags are plain, and the
    // handle is closed before this returns.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0, // only the attributes are read
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS, // a directory cannot be opened without it
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle and a plain structure the call fills in.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    // SAFETY: the handle came from `CreateFileW` and is ours to close.
    unsafe { CloseHandle(handle) };
    (ok != 0).then_some((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}
#[cfg(not(windows))]
fn dir_id(path: &Path) -> Option<DirId> {
    std::fs::canonicalize(path).ok()
}

/// Walks the folder `path` unless it was walked already: a directory link that
/// points back at one (directly or through another folder) would otherwise be
/// followed forever. Such a loop is noted in `cycles` and skipped.
fn walk_folder(
    path: &Path,
    report: &mut Report,
    empty: &mut Vec<PathBuf>,
    broken: &mut Vec<(PathBuf, String)>,
    archives: &mut Vec<PathBuf>,
    visited: &mut HashSet<DirId>,
    cycles: &mut Vec<PathBuf>,
) {
    let Some(id) = dir_id(path) else {
        // A folder whose identity cannot be read (a permission, say) is left
        // unwalked: walking it without an identity could loop.
        return;
    };
    if !visited.insert(id) {
        cycles.push(path.to_path_buf());
        return;
    }
    walk(path, report, empty, broken, archives, visited, cycles);
}

/// Walks `dir` (following links), counting files and noting empty files,
/// broken links and the archives to pre-flight. `dir` is already in `visited`.
fn walk(
    dir: &Path,
    report: &mut Report,
    empty: &mut Vec<PathBuf>,
    broken: &mut Vec<(PathBuf, String)>,
    archives: &mut Vec<PathBuf>,
    visited: &mut HashSet<DirId>,
    cycles: &mut Vec<PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_link(&path)
            && let Err(error) = std::fs::metadata(&path)
        {
            broken.push((path, error.to_string()));
            continue;
        }
        match std::fs::metadata(&path) {
            Ok(m) if m.is_dir() => {
                walk_folder(&path, report, empty, broken, archives, visited, cycles);
            }
            Ok(m) => {
                report.files += 1;
                report.bytes += m.len();
                if m.len() == 0 {
                    empty.push(path);
                } else if is_rpf(&path) {
                    archives.push(path);
                }
            }
            Err(error) => broken.push((path, error.to_string())),
        }
    }
}

/// Folders holding the targets of the dump's top-level links (where a split
/// copy may live).
fn link_homes(dir: &Path) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    for name in TOP {
        let path = dir.join(name);
        if is_link(&path)
            && let Some(home) = std::fs::read_link(&path)
                .ok()
                .and_then(|target| target.parent().map(Path::to_path_buf))
            && !homes.contains(&home)
        {
            homes.push(home);
        }
    }
    homes
}

/// Audits the dump folder `dir`. Returns findings only; never writes.
pub fn audit(dir: &Path) -> Report {
    let mut report = Report::default();
    fn push(
        report: &mut Report,
        level: Level,
        title: String,
        detail: String,
        path: Option<PathBuf>,
    ) {
        report.findings.push(Finding {
            level,
            title,
            detail,
            path,
        });
    }

    // Top level.
    let mut missing = Vec::new();
    let mut top_bad = Vec::new();
    for name in TOP {
        let path = dir.join(name);
        let link = is_link(&path);
        match resolved_len(&path) {
            Ok(0) => top_bad.push((name, "is empty (0 bytes)".to_owned())),
            Ok(_) => {}
            Err(error) if link => top_bad.push((name, format!("is a link that does not resolve ({error})"))),
            Err(_) => missing.push(name),
        }
    }
    if missing.is_empty() && top_bad.is_empty() {
        push(
            &mut report,
            Level::Ok,
            format!("All {} top-level files present", TOP.len()),
            TOP.join(", "),
            Some(dir.to_path_buf()),
        );
    }
    if !missing.is_empty() {
        let detail = if missing.contains(&STARTUP_ARCHIVE) {
            format!(
                "{} (appdata0.rpf is the startup archive, which the title reads before anything \
                 else: it stops at its start without it)",
                missing.join(", ")
            )
        } else {
            missing.join(", ")
        };
        push(
            &mut report,
            Level::Bad,
            format!("Missing {} top-level file(s)", missing.len()),
            detail,
            Some(dir.to_path_buf()),
        );
    }
    for (name, why) in top_bad {
        push(
            &mut report,
            Level::Bad,
            format!("{name} {why}"),
            "Re-copy it from the console dump, or fix the link.".to_owned(),
            Some(dir.join(name)),
        );
    }

    // pack\.
    let pack = dir.join("pack");
    let pack_ok = std::fs::metadata(&pack).is_ok_and(|m| m.is_dir());
    let elsewhere: Vec<PathBuf> = link_homes(dir)
        .into_iter()
        .map(|home| home.join("pack"))
        .filter(|p| p.is_dir() && !same_dir(p, &pack) && !pack_uses_dir(&pack, p))
        .collect();
    if !pack_ok {
        report.pack_problem = true;
        let detail = match elsewhere.first() {
            Some(e) => format!(
                "There is no pack\\ here, but one exists at {}. The game crashes at boot without pack\\ in the game \
                 folder: copy (or link) it here yourself.",
                e.display()
            ),
            None => "The game crashes at boot without it. Copy pack\\ from the console dump into the game folder."
                .to_owned(),
        };
        push(
            &mut report,
            Level::Bad,
            "pack\\ is missing".to_owned(),
            detail,
            Some(elsewhere.first().cloned().unwrap_or_else(|| dir.to_path_buf())),
        );
    } else {
        let mut absent = Vec::new();
        for name in PACKS {
            let dir = pack.join(name);
            let has_archive = std::fs::read_dir(&dir).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    let file = entry.file_name().to_string_lossy().to_lowercase();
                    file.starts_with(name)
                        && file.ends_with(".rpf")
                        && resolved_len(&entry.path()).is_ok_and(|len| len > 0)
                })
            });
            if !has_archive {
                absent.push(name);
            }
        }
        if absent.is_empty() {
            push(
                &mut report,
                Level::Ok,
                format!("pack\\ complete: all {} packs", PACKS.len()),
                PACKS.join(", "),
                Some(pack.clone()),
            );
            if let Some(second) = elsewhere.first() {
                push(
                    &mut report,
                    Level::Warn,
                    "A second pack\\ exists elsewhere".to_owned(),
                    format!(
                        "{} also has a pack\\ folder. The game reads only the one in the game folder; the other is \
                         unused.",
                        second.display()
                    ),
                    Some(second.clone()),
                );
            }
        } else {
            report.pack_problem = true;
            let split = elsewhere
                .first()
                .map(|e| {
                    format!(
                        " Part of it is at {}: the pack\\ is split across folders.",
                        e.display()
                    )
                })
                .unwrap_or_default();
            push(
                &mut report,
                Level::Bad,
                format!("pack\\ incomplete: {} of {} packs missing", absent.len(), PACKS.len()),
                format!(
                    "Missing {}.{split} The game crashes at boot until pack\\ is whole in the game folder.",
                    absent.join(", ")
                ),
                Some(elsewhere.first().cloned().unwrap_or_else(|| pack.clone())),
            );
        }
    }

    // Every file: empty files and broken links.
    let mut empty = Vec::new();
    let mut broken = Vec::new();
    let mut archives = Vec::new();
    // Folders already walked, so a directory link that loops back is skipped
    // instead of followed forever.
    let mut visited: HashSet<DirId> = HashSet::new();
    if let Some(id) = dir_id(dir) {
        visited.insert(id);
    }
    let mut cycles = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let top = TOP.iter().any(|t| t.eq_ignore_ascii_case(&name));
            match std::fs::metadata(&path) {
                Ok(m) if m.is_dir() => walk_folder(
                    &path,
                    &mut report,
                    &mut empty,
                    &mut broken,
                    &mut archives,
                    &mut visited,
                    &mut cycles,
                ),
                Ok(m) => {
                    report.files += 1;
                    report.bytes += m.len();
                    if m.len() == 0 && !top {
                        empty.push(path);
                    } else if m.len() > 0 && is_rpf(&path) {
                        archives.push(path);
                    }
                }
                Err(error) if !top => broken.push((path, error.to_string())),
                Err(_) => {}
            }
        }
    }
    if !cycles.is_empty() {
        let list: Vec<String> = cycles.iter().take(6).map(|p| rel(dir, p)).collect();
        push(
            &mut report,
            Level::Warn,
            format!("{} folder link(s) loop back", cycles.len()),
            format!(
                "{} point at a folder the audit already walked; they are skipped, so the audit \
                 ends instead of going around again.",
                list.join(", ")
            ),
            cycles.first().cloned(),
        );
    }
    if broken.is_empty() {
        push(
            &mut report,
            Level::Ok,
            "Links resolve".to_owned(),
            "Every symbolic link points at a file that exists.".to_owned(),
            None,
        );
    } else {
        let list: Vec<String> = broken.iter().take(6).map(|(p, _)| rel(dir, p)).collect();
        push(
            &mut report,
            Level::Bad,
            format!("{} link(s) do not resolve", broken.len()),
            list.join(", "),
            broken.first().map(|(p, _)| p.clone()),
        );
    }
    // An empty archive or library is truncated; other empty files (logs,
    // markers) are normal.
    let needed = |path: &PathBuf| {
        path.extension()
            .is_some_and(|ext| ["rpf", "dll", "exe", "bin"].iter().any(|x| ext.eq_ignore_ascii_case(x)))
    };
    let (bad_empty, other_empty): (Vec<PathBuf>, Vec<PathBuf>) = empty.into_iter().partition(needed);
    if bad_empty.is_empty() {
        let mut detail = format!("{} files, {}", report.files, human_bytes(report.bytes));
        if !other_empty.is_empty() {
            detail.push_str(&format!(
                " ({} empty non-archive file(s), which is normal)",
                other_empty.len()
            ));
        }
        push(
            &mut report,
            Level::Ok,
            "No truncated archives".to_owned(),
            detail,
            None,
        );
    } else {
        let list: Vec<String> = bad_empty.iter().take(6).map(|p| rel(dir, p)).collect();
        push(
            &mut report,
            Level::Warn,
            format!("{} empty archive(s)", bad_empty.len()),
            format!("{} (0 bytes: re-copy from the console dump)", list.join(", ")),
            bad_empty.first().cloned(),
        );
    }

    // Archive pre-flight: every `.rpf` beside the executable and under pack\
    // starts as an RPF9 archive whose header's table of contents lies inside
    // the file. Only the 64-byte header is read; the entries themselves are
    // not (the title's table of contents is scrambled). A right-sized file
    // with zeroed blocks, as a resumed download leaves, fails here instead of
    // trapping later at an address that names nothing.
    let mut damaged = Vec::new();
    for path in &archives {
        match archive_health(path) {
            Ok(health) if health.is_ok() => {}
            Ok(health) => damaged.push((path.clone(), health.describe())),
            Err(error) => damaged.push((path.clone(), format!("cannot be read ({error})"))),
        }
    }
    if damaged.is_empty() {
        if !archives.is_empty() {
            push(
                &mut report,
                Level::Ok,
                format!("All {} archives read as RPF9", archives.len()),
                "Each .rpf starts with 9FPR and its header's table of contents fits in the file."
                    .to_owned(),
                None,
            );
        }
    } else {
        let list: Vec<String> = damaged
            .iter()
            .take(6)
            .map(|(path, why)| format!("{}: {why}", rel(dir, path)))
            .collect();
        let mut detail = format!(
            "{}. Re-copy them from the console dump: an interrupted or resumed download can leave \
             a file of the right size with zeroed blocks, and the title stops on one (at an \
             address that names nothing) once it reads it.",
            list.join("; ")
        );
        if damaged.iter().any(|(path, _)| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(STARTUP_ARCHIVE))
        }) {
            detail.push_str(
                " The startup archive appdata0.rpf is one of them: the title reads it first, so \
                 it stops at its start with it damaged.",
            );
        }
        push(
            &mut report,
            Level::Bad,
            format!("{} archive(s) are not readable RPF9 archives", damaged.len()),
            detail,
            damaged.first().map(|(path, _)| path.clone()),
        );
    }

    // The dump's manifest: advisory only. The checks above decide the result.
    let manifest = dir.join(MANIFEST);
    if let Ok(text) = std::fs::read_to_string(&manifest) {
        let (entries, total) = parse_manifest(&text);
        let mut gone = Vec::new();
        let mut sized = Vec::new();
        for entry in &entries {
            match resolved_len(&dir.join(&entry.path)) {
                Err(_) => gone.push(entry.path.clone()),
                Ok(len) if len != entry.size => sized.push(format!(
                    "{} ({} here, {} listed)",
                    entry.path,
                    human_bytes(len),
                    human_bytes(entry.size)
                )),
                Ok(_) => {}
            }
        }
        if !gone.is_empty() || !sized.is_empty() {
            let mut details = Vec::new();
            if let Some(total) = total
                && total > entries.len() as u64
            {
                details.push(format!(
                    "{MANIFEST} lists {} of its {total} entries in this file.",
                    entries.len()
                ));
            }
            if !gone.is_empty() {
                details.push(format!(
                    "Listed but not in the folder ({}): {}",
                    gone.len(),
                    gone.join(", ")
                ));
            }
            if !sized.is_empty() {
                details.push(format!(
                    "Listed with another size ({}): {}",
                    sized.len(),
                    sized.join(", ")
                ));
            }
            report.manifest_note = Some(ManifestNote {
                summary: "Your dump's file list doesn't match these files exactly. That's common and doesn't affect \
                          the game."
                    .to_owned(),
                details,
            });
        }
    }
    report
}

fn rel(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map(|r| r.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

/// A byte count as people read it (`12.4 GB`).
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("victory-dump-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A readable RPF9 header: the magic, then words at +4/+8 of 0, which claim
    /// no table, so a synthetic file of this header passes the pre-flight.
    fn rpf9_header() -> [u8; 0x40] {
        let mut header = [0u8; 0x40];
        header[..4].copy_from_slice(b"9FPR");
        header
    }

    fn full_dump(dir: &Path) {
        for name in TOP {
            let bytes: &[u8] = if name.ends_with(".rpf") {
                &rpf9_header()
            } else {
                b"x"
            };
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        for name in PACKS {
            std::fs::create_dir_all(dir.join("pack").join(name)).unwrap();
            std::fs::write(
                dir.join("pack").join(name).join(format!("{name}.rpf")),
                rpf9_header(),
            )
            .unwrap();
        }
    }

    #[test]
    fn human_bytes_are_readable() {
        assert_eq!(super::human_bytes(0), "0 B");
        assert_eq!(super::human_bytes(999), "999 B");
        assert_eq!(super::human_bytes(1024), "1.0 KB");
        assert_eq!(super::human_bytes(1536), "1.5 KB");
        assert_eq!(super::human_bytes(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(super::human_bytes(120 * 1024 * 1024 * 1024), "120 GB");
    }

    #[test]
    fn manifest_parse() {
        let text = "# Total entries: 24,484  |  Total size: 1 bytes\n#\n\
                    abc | 12 | 2026 | pack/story000/story000.rpf\nnot a line\n";
        let (entries, total) = parse_manifest(text);
        assert_eq!(total, Some(24484));
        assert_eq!(
            entries,
            vec![Entry {
                size: 12,
                path: "pack\\story000\\story000.rpf".into()
            }]
        );
    }

    #[test]
    fn the_rpf9_pre_flight_reads_headers_only() {
        let mut ok = rpf9_header();
        assert_eq!(rpf9_health(&ok, 0x40 + 1000), ArchiveHealth::Ok);
        assert!(rpf9_health(&ok, 0x40 + 1000).is_ok());
        // The header's table-size word (+8) must leave the table inside the file.
        ok[8..12].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(
            rpf9_health(&ok, 0x40 + 999),
            ArchiveHealth::TableCut {
                needed: 0x40 + 1000,
                len: 0x40 + 999
            }
        );
        assert_eq!(rpf9_health(&ok, 0x40 + 1000), ArchiveHealth::Ok);
        // The magic alone is not a header.
        assert_eq!(rpf9_health(b"9FPR", 4), ArchiveHealth::ShortHeader { len: 4 });
        // Not RPF9: report the bytes it actually starts with.
        assert_eq!(rpf9_health(b"XXXX", 4), ArchiveHealth::NotRpf9 { magic: *b"XXXX" });
        assert_eq!(rpf9_health(b"", 0), ArchiveHealth::NotRpf9 { magic: [0; 4] });
        assert!(
            rpf9_health(b"XXXX", 4)
                .describe()
                .contains("does not start with 9FPR")
        );
    }

    #[test]
    fn a_damaged_archive_is_flagged_by_name() {
        let dir = tmp("badarch");
        full_dump(&dir);
        std::fs::write(dir.join("data.rpf"), b"XXXX").unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Bad);
        let finding = report
            .findings
            .iter()
            .find(|f| f.title.contains("not readable RPF9"))
            .expect("an archive finding");
        assert!(
            finding.detail.contains("data.rpf: does not start with 9FPR"),
            "{}",
            finding.detail
        );
        assert_eq!(finding.path.as_deref(), Some(dir.join("data.rpf").as_path()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_startup_archive_is_called_out() {
        // Right size, zeroed blocks: what a resumed download leaves.
        let dir = tmp("badstart");
        full_dump(&dir);
        std::fs::write(dir.join(STARTUP_ARCHIVE), vec![0u8; 0x100]).unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Bad);
        let finding = report
            .findings
            .iter()
            .find(|f| f.title.contains("not readable RPF9"))
            .expect("an archive finding");
        assert!(
            finding.detail.contains("appdata0.rpf: does not start with 9FPR")
                && finding.detail.contains("startup archive appdata0.rpf"),
            "{}",
            finding.detail
        );
        assert_eq!(
            finding.path.as_deref(),
            Some(dir.join(STARTUP_ARCHIVE).as_path())
        );
        let _ = std::fs::remove_dir_all(dir);
        // Missing entirely: the top-level finding names it as the startup archive.
        let dir = tmp("nostart");
        full_dump(&dir);
        std::fs::remove_file(dir.join(STARTUP_ARCHIVE)).unwrap();
        let report = audit(&dir);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("Missing 1 top-level")
                    && f.detail.contains("startup archive"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_table_that_runs_past_the_file_is_flagged() {
        let dir = tmp("cuttable");
        full_dump(&dir);
        let mut header = rpf9_header();
        header[8..12].copy_from_slice(&0x1000_u32.to_le_bytes());
        std::fs::write(dir.join("packs.rpf"), header).unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Bad);
        let finding = report
            .findings
            .iter()
            .find(|f| f.title.contains("not readable RPF9"))
            .expect("an archive finding");
        assert!(
            finding.detail.contains("packs.rpf")
                && finding.detail.contains("table to 4160 bytes"),
            "{}",
            finding.detail
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn complete_dump_passes() {
        let dir = tmp("ok");
        full_dump(&dir);
        std::fs::write(
            dir.join(MANIFEST),
            "a | 1 | t | pack\\core_bvh4\\core_bvh4.rpf\n",
        )
        .unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Ok, "{:?}", report.findings);
        assert_eq!(report.problems(), 0);
        assert!(!report.pack_problem);
        assert!(report.files > 0);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("All 21 archives read as RPF9")),
            "{:?}",
            report.findings
        );
        // The summary lists every top-level file, the executable and its
        // config too, not just the archives.
        let top = report
            .findings
            .iter()
            .find(|f| f.title.contains("All 14 top-level"))
            .expect("a top-level finding");
        assert!(
            top.detail.contains("game_scarlett_master.exe")
                && top.detail.contains("MicrosoftGame.config"),
            "{}",
            top.detail
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Nothing at the dump's top level is special-cased out: a folder beside
    /// the dump's own files is audited like the rest.
    #[test]
    fn files_beside_the_dump_are_audited_too() {
        let dir = tmp("nativeport");
        full_dump(&dir);
        std::fs::create_dir_all(dir.join("_native_port")).unwrap();
        std::fs::write(dir.join("_native_port").join("port.rpf"), b"XXXX").unwrap();
        let report = audit(&dir);
        assert!(
            report.findings.iter().any(|f| f.level == Level::Bad
                && f.title.contains("not readable RPF9")
                && f.detail.contains("_native_port")),
            "{:?}",
            report.findings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory link that points back at a folder already walked is noted
    /// and skipped: the audit ends instead of following it around forever.
    #[cfg(windows)]
    #[test]
    fn a_folder_link_loop_is_skipped_with_a_warning() {
        let dir = tmp("loop");
        full_dump(&dir);
        let loops = dir.join("loops");
        std::fs::create_dir_all(&loops).unwrap();
        std::fs::write(loops.join("note.txt"), b"x").unwrap();
        // Creating a directory link needs a privilege (Developer Mode); the
        // audit itself is still covered where the link cannot be made.
        if std::os::windows::fs::symlink_dir(&dir, loops.join("back")).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let report = audit(&dir);
        let warning = report
            .findings
            .iter()
            .find(|f| f.level == Level::Warn && f.title.contains("loop"))
            .expect("a loop warning");
        assert!(
            warning.detail.contains("loops\\back") || warning.detail.contains("loops/back"),
            "{}",
            warning.detail
        );
        // The dump behind the loop was still walked: the audit ended with the
        // files counted once, not the loop.
        assert!(report.files > 0);
        assert_eq!(report.worst(), Level::Warn, "{:?}", report.findings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flags_missing_pack_and_archive() {
        let dir = tmp("nopack");
        full_dump(&dir);
        std::fs::remove_dir_all(dir.join("pack").join("story000")).unwrap();
        std::fs::remove_file(dir.join("levels.rpf")).unwrap();
        std::fs::write(dir.join("empty.bin"), b"").unwrap();
        std::fs::write(dir.join("note.txt"), b"").unwrap();
        let report = audit(&dir);
        assert!(report.pack_problem);
        assert_eq!(report.worst(), Level::Bad);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("pack\\ incomplete") && f.detail.contains("story000"))
        );
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("top-level") && f.detail.contains("levels.rpf"))
        );
        assert!(report.findings.iter().any(|f| f.title.contains("1 empty archive")));
        std::fs::remove_dir_all(dir.join("pack")).unwrap();
        assert!(
            audit(&dir)
                .findings
                .iter()
                .any(|f| f.title == "pack\\ is missing")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shaped like a real dump tool's manifest: partial, listing files that are
    /// not there and sizes that differ, nothing under pack\. All synthetic.
    const LOOSE_MANIFEST: &str = r"# Dump Manifest
# Total entries: 1,200  |  Total size: 9 bytes
#
# Format: SHA-256 | SIZE_BYTES | MODIFIED_UTC | REL_PATH
aa | 288000000 | 2026-01-01T00:00:00Z | game_scarlett_master.exe
bb | 12441 | 2026-01-01T00:00:00Z | appxmanifest.xml
cc | 8206 | 2026-01-01T00:00:00Z | MicrosoftGame.config
dd | 8589934592 | 2026-01-01T00:00:00Z | data\levels\world_main.rpf
ee | 4194304 | 2026-01-01T00:00:00Z | era\runtime\runtime_bridge.dll
ff | 83886080 | 2026-01-01T00:00:00Z | saves\profile_player.sav
# ... 1,194 additional entries omitted
";

    #[test]
    fn loose_manifest_is_only_a_note() {
        let dir = tmp("loose");
        full_dump(&dir);
        std::fs::write(dir.join("appxmanifest.xml"), b"<x/>").unwrap();
        std::fs::write(dir.join(MANIFEST), LOOSE_MANIFEST).unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Ok, "{:?}", report.findings);
        assert_eq!(report.problems(), 0);
        assert!(!report.pack_problem);
        assert!(!report.findings.iter().any(|f| f.title.contains("manifest")));
        let note = report.manifest_note.expect("a calm note");
        assert!(note.summary.contains("doesn't affect the game"));
        let all = note.details.join(" ");
        assert!(all.contains("world_main.rpf") && all.contains("profile_player.sav"));
        assert!(all.contains("Listed but not in the folder (3)") && all.contains("another size (3)"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loose_manifest_still_flags_a_truncated_archive() {
        let dir = tmp("trunc");
        full_dump(&dir);
        std::fs::write(dir.join("levels.rpf"), b"").unwrap();
        std::fs::write(dir.join(MANIFEST), LOOSE_MANIFEST).unwrap();
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Bad);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.title.contains("levels.rpf") && f.title.contains("0 bytes"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_manifest_is_fine() {
        let dir = tmp("nomani");
        full_dump(&dir);
        let report = audit(&dir);
        assert_eq!(report.worst(), Level::Ok, "{:?}", report.findings);
        assert!(report.manifest_note.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn never_writes() {
        let dir = tmp("ro");
        full_dump(&dir);
        let before: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let _ = audit(&dir);
        let after: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(before, after);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn split_storage_symlinks_pass_without_second_pack_warning() {
        let dir = tmp("split-game");
        let other = tmp("split-ssd");
        full_dump(&dir);
        std::fs::create_dir_all(other.join("pack").join("core_licenses")).unwrap();
        std::fs::write(other.join("shaders.rpf"), rpf9_header()).unwrap();
        std::fs::write(
            other.join("pack").join("core_licenses").join("core_licenses.rpf"),
            rpf9_header(),
        )
        .unwrap();
        std::fs::remove_file(dir.join("shaders.rpf")).unwrap();
        std::fs::remove_file(dir.join("pack").join("core_licenses").join("core_licenses.rpf")).unwrap();
        if std::os::windows::fs::symlink_file(other.join("shaders.rpf"), dir.join("shaders.rpf")).is_ok()
            && std::os::windows::fs::symlink_file(
                other.join("pack").join("core_licenses").join("core_licenses.rpf"),
                dir.join("pack").join("core_licenses").join("core_licenses.rpf"),
            )
            .is_ok()
        {
            let report = audit(&dir);
            assert_eq!(report.problems(), 0, "{:?}", report.findings);
            assert_eq!(report.worst(), Level::Ok);
        }
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(other);
    }
}
