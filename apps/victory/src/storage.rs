//! Storage: where the launcher's derived caches and the title's save folder
//! live, how much room they take, and the safe operations on them (open,
//! delete a cache, back the saves up to a ZIP, restore one).
//!
//! Used by the CLI's `victory storage` command and by the launcher's Storage
//! page. Nothing here touches game data: every size walk is bounded (folder
//! depth, file count, links and reparse points are never followed), and a
//! delete is refused unless the folder is strictly inside one of the known
//! cache roots, is not the working directory (or an ancestor of it) and is not
//! inside the source repository.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::zipstore::{self, extract_entry_bytes_with_limit, parse_zip_directory};

/// Deepest folder level a size walk enters; anything below is not summed.
pub const MAX_DEPTH: usize = 24;
/// Most files one size walk counts: a runaway tree cannot stall the launcher.
pub const MAX_FILES: u64 = 2_000_000;
/// Largest single file a restore writes (512 MiB; a save slot is far smaller).
pub const MAX_ENTRY_BYTES: usize = 512 * 1024 * 1024;

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`: symlinks, junctions and mount
/// points, none of which a walk or a delete follows.
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// One family of derived data in the storage inventory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// `victory-gpu`'s translated-shader cache (`<cache>/shaders`).
    ShaderCache,
    /// The warmed host pipelines and sampler tables (`<cache>/pipelines`).
    PipelineCache,
    /// Preloaded / rendered images, `victory run`'s FSR and frame caches
    /// (`<cache>/images`).
    PreloadCache,
    /// The cache of the pre-2026-11-28 (`%LOCALAPPDATA%\victory`) home.
    OldCache,
    /// The active save profile's folder (never deletable from here).
    Saves,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::ShaderCache,
        Kind::PipelineCache,
        Kind::PreloadCache,
        Kind::OldCache,
        Kind::Saves,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::ShaderCache => "Translated shaders",
            Kind::PipelineCache => "Warmed pipelines",
            Kind::PreloadCache => "Preloaded images",
            Kind::OldCache => "Old cache (previous home)",
            Kind::Saves => "Saves",
        }
    }

    /// The word `victory storage <action> <word>` takes.
    pub fn arg(self) -> &'static str {
        match self {
            Kind::ShaderCache => "shaders",
            Kind::PipelineCache => "pipelines",
            Kind::PreloadCache => "images",
            Kind::OldCache => "old-cache",
            Kind::Saves => "saves",
        }
    }

    pub fn from_arg(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.arg().eq_ignore_ascii_case(name.trim()))
    }

    /// Only caches are deletable: the save folder is the user's data.
    pub fn deletable(self) -> bool {
        !matches!(self, Kind::Saves)
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.arg())
    }
}

/// The folders the storage page is about.
#[derive(Clone, Debug, Default)]
pub struct Roots {
    /// `Config::cache_dir` (`%LOCALAPPDATA%\revictory\cache` usually).
    pub cache_dir: PathBuf,
    /// `%LOCALAPPDATA%\victory\cache`: the home's cache from before the
    /// 2026-11-28 rename, kept only so it can be listed and deleted.
    pub old_cache: Option<PathBuf>,
    /// The active save profile's folder, when a title data folder is known.
    pub saves_dir: Option<PathBuf>,
    /// Where save backups are written (`<home>/backups`).
    pub backups_dir: PathBuf,
}

impl Roots {
    /// The path an inventory [`Kind`] resolves to, if this machine has one.
    pub fn path_of(&self, kind: Kind) -> Option<PathBuf> {
        match kind {
            Kind::ShaderCache => Some(self.cache_dir.join("shaders")),
            Kind::PipelineCache => Some(self.cache_dir.join("pipelines")),
            Kind::PreloadCache => Some(self.cache_dir.join("images")),
            Kind::OldCache => self.old_cache.clone(),
            Kind::Saves => self.saves_dir.clone(),
        }
    }

    /// The folders a delete may remove something from: the configured cache
    /// root and the old home whose `cache` folder [`Kind::OldCache`] names.
    pub fn delete_allowlist(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.cache_dir.clone()];
        if let Some(parent) = self.old_cache.as_deref().and_then(Path::parent) {
            roots.push(parent.to_path_buf());
        }
        roots
    }

    /// Every family with its size and file count, in [`Kind::ALL`] order.
    pub fn inventory(&self) -> Vec<Entry> {
        Kind::ALL
            .into_iter()
            .filter_map(|kind| {
                let path = self.path_of(kind)?;
                let (bytes, files) = dir_size(&path);
                Some(Entry {
                    kind,
                    label: kind.label(),
                    exists: path.is_dir(),
                    path,
                    bytes,
                    files,
                })
            })
            .collect()
    }
}

/// One inventory row: what it is, where it is, and how big it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub label: &'static str,
    pub path: PathBuf,
    /// Whether the folder exists at all (an empty row is still shown).
    pub exists: bool,
    pub bytes: u64,
    pub files: u64,
}

/// The roots for `cfg` and the active save profile's folder: the configured
/// cache, the pre-rename home's cache (when `%LOCALAPPDATA%` is known) and the
/// save backups under the launcher's home.
pub fn roots(cfg: &victory_core::Config, saves_dir: Option<PathBuf>) -> Roots {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let old_cache = local
        .as_ref()
        .map(|local| local.join("victory").join("cache"));
    let backups_dir = local.as_ref().map_or_else(
        || cfg.cache_dir.with_file_name("backups"),
        |local| local.join("revictory").join("backups"),
    );
    Roots {
        cache_dir: cfg.cache_dir.clone(),
        old_cache,
        saves_dir,
        backups_dir,
    }
}

/// Bytes and file count under `dir`: bounded by [`MAX_DEPTH`] and
/// [`MAX_FILES`], and links/reparse points are neither entered nor counted.
pub fn dir_size(dir: &Path) -> (u64, u64) {
    let mut total = (0u64, 0u64);
    if !dir.is_dir() || is_reparse_path(dir) {
        return total;
    }
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((at, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_link_or_reparse(&entry) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if depth + 1 < MAX_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
            } else if file_type.is_file() {
                total.0 = total
                    .0
                    .saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
                total.1 = total.1.saturating_add(1);
                if total.1 >= MAX_FILES {
                    return total;
                }
            }
        }
    }
    total
}

/// Whether `entry` is a symlink, junction or another reparse point. `DirEntry`
/// metadata does not follow links, so this is safe against link loops.
fn is_link_or_reparse(entry: &fs::DirEntry) -> bool {
    if entry.file_type().is_ok_and(|t| t.is_symlink()) {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if let Ok(metadata) = entry.metadata()
            && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return true;
        }
    }
    false
}

/// Whether `path` itself is a link/reparse point (its own metadata, not the
/// target's): a walk never starts in one.
fn is_reparse_path(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return true;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// `n` bytes in the largest unit that keeps it above `1`.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Removes the cache [`kind`] names and returns the bytes freed.
///
/// Refused when the folder is not strictly inside one of the roots this
/// machine knows, the working directory (or an ancestor), or the repository.
pub fn delete_cache(roots: &Roots, kind: Kind) -> Result<u64> {
    if !kind.deletable() {
        bail!("refusing to delete {}: the save folder is the player's data", kind.arg());
    }
    let target = roots
        .path_of(kind)
        .with_context(|| format!("this machine has no {} folder", kind.arg()))?;
    delete_dir(&target, &roots.delete_allowlist())
}

/// [`delete_dir`]'s lexical safety check, kept pure and injectable so the
/// refusals can be tested without touching a disk.
///
/// `target` and `allow_roots` are made absolute and `..`-normalized; the
/// target must be strictly inside one allow-listed root and must not be the
/// working directory or an ancestor of it. (Drive roots are refused outright.)
pub(crate) fn delete_allowed(target: &Path, allow_roots: &[PathBuf], cwd: &Path) -> Result<()> {
    if !target.is_absolute() {
        bail!("refusing to delete {}: it is not an absolute path", target.display());
    }
    let target = normalize(target);
    // `parent() == None` (or a path that normalizes to just a drive root).
    if target.parent().is_none() || target.components().all(|c| !matches!(c, Component::Normal(_))) {
        bail!("refusing to delete {}: it is a drive root", target.display());
    }
    let inside = allow_roots.iter().any(|root| {
        if !root.is_absolute() {
            return false;
        }
        let root = normalize(root);
        target.starts_with(&root) && target != root
    });
    if !inside {
        bail!(
            "refusing to delete {}: it is outside the cache folders this launcher knows",
            target.display()
        );
    }
    if cwd.is_absolute() {
        let cwd = normalize(cwd);
        if cwd.starts_with(&target) {
            bail!(
                "refusing to delete {}: it is the working directory or an ancestor of it",
                target.display()
            );
        }
    }
    Ok(())
}

/// Resolves `.` and `..` lexically (`..` at the start of an absolute path is a
/// no-op, so the result cannot climb above a drive root).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Deletes `target` after checking it against `allow_roots`, children first,
/// tolerating individual failures. Returns the bytes actually freed.
pub fn delete_dir(target: &Path, allow_roots: &[PathBuf]) -> Result<u64> {
    let cwd = std::env::current_dir().context("cannot determine the working directory")?;
    // The lexical check catches `..` traversal before any file is touched...
    delete_allowed(target, allow_roots, &cwd)?;
    if !target.exists() {
        return Ok(0);
    }
    // ...the reparse check keeps a linked folder from deleting its target...
    if is_reparse_path(target) {
        bail!(
            "refusing to delete {}: it is a link or junction, and deleting it would remove what it names",
            target.display()
        );
    }
    // ...and the canonical check catches a link/junction pointing elsewhere.
    if let Ok(canonical) = fs::canonicalize(target) {
        let cwd_canonical = fs::canonicalize(&cwd).ok();
        let mut inside = false;
        for root in allow_roots {
            if let Ok(root) = fs::canonicalize(root)
                && canonical.starts_with(&root)
                && canonical != root
            {
                inside = true;
            }
        }
        if !inside {
            bail!(
                "refusing to delete {}: it resolves outside the cache folders this launcher knows",
                target.display()
            );
        }
        if cwd_canonical.is_some_and(|cwd| cwd.starts_with(&canonical)) {
            bail!("refusing to delete {}: it resolves to the working directory or an ancestor", target.display());
        }
        victory_core::ensure_outside_repo(&canonical).map_err(|error| anyhow::anyhow!("{error}"))?;
    }
    let before = dir_size(target).0;
    let mut failures = 0usize;
    if let Ok(entries) = fs::read_dir(target) {
        for entry in entries.flatten() {
            let path = entry.path();
            let link = is_link_or_reparse(&entry);
            let removed = if link {
                // Never recurse through a link: remove the link itself.
                fs::remove_dir(&path).or_else(|_| fs::remove_file(&path))
            } else {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => fs::remove_dir_all(&path),
                    Ok(_) => fs::remove_file(&path),
                    Err(error) => Err(error),
                }
            };
            if removed.is_err() {
                failures += 1;
            }
        }
    }
    let _ = fs::remove_dir(target);
    let freed = before.saturating_sub(dir_size(target).0);
    if target.exists() {
        bail!(
            "could not fully delete {} ({failures} item(s) could not be removed; {freed} bytes freed)",
            target.display()
        );
    }
    Ok(freed)
}

/// A save folder backed up to one ZIP in [`Roots::backups_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
}

/// `saves-<stamp>.zip`, or `saves-<stamp>-<suffix>.zip` for a backup made by
/// a restore (`pre-restore`) so it cannot be confused with a manual one.
pub fn backup_name(stamp: u64, suffix: &str) -> String {
    if suffix.is_empty() {
        format!("saves-{stamp}.zip")
    } else {
        format!("saves-{stamp}-{suffix}.zip")
    }
}

/// The current time as a backup stamp (Unix seconds).
pub fn now_stamp() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Zips the active save folder into `backups/saves-<stamp>.zip`.
///
/// `Ok(None)` when there is no save folder yet or it is empty: there is
/// nothing to lose, and writing an empty archive would only clutter backups.
pub fn backup_saves(roots: &Roots, stamp: u64) -> Result<Option<Backup>> {
    let Some(saves) = roots.saves_dir.as_deref() else {
        return Ok(None);
    };
    if dir_size(saves).1 == 0 {
        return Ok(None);
    }
    backup_dir(saves, &roots.backups_dir, &backup_name(stamp, "")).map(Some)
}

/// Zips every regular file under `dir` into `backups_dir/name`, atomically
/// (`.tmp` then rename). Entry names are folder-relative, `/`-separated.
pub fn backup_dir(dir: &Path, backups_dir: &Path, name: &str) -> Result<Backup> {
    let entries = zip_dir(dir)?;
    if entries.is_empty() {
        bail!("{} holds no files to back up", dir.display());
    }
    fs::create_dir_all(backups_dir).with_context(|| format!("creating {}", backups_dir.display()))?;
    victory_core::ensure_outside_repo(backups_dir)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let path = unique_path(backups_dir, name);
    let bytes = zipstore::zip_bytes(&entries);
    let temporary = path.with_extension("zip.tmp");
    fs::write(&temporary, &bytes).with_context(|| format!("writing {}", temporary.display()))?;
    fs::rename(&temporary, &path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(Backup {
        path,
        bytes: bytes.len() as u64,
        files: entries.len() as u64,
    })
}

/// `dir/name`, or the first `dir/<stem>-<n>.zip` that is still free when a
/// backup of the same second is already there.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let stem = name.strip_suffix(".zip").unwrap_or(name);
    for n in 2u32.. {
        let candidate = dir.join(format!("{stem}-{n}.zip"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!("the loop above returns")
}

/// Every regular file under `dir` as `(zip name, bytes)`, in a stable order
/// (folder by folder, name by name). Links and reparse points are skipped.
fn zip_dir(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut walk_error = None;
    walk_files(dir, Path::new(""), 0, &mut found, &mut walk_error);
    if let Some(error) = walk_error {
        return Err(error);
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut entries = Vec::with_capacity(found.len());
    for (name, path) in found {
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        entries.push((name, bytes));
    }
    Ok(entries)
}

/// Collects `(relative name, path)` for every regular file under `dir`;
/// `relative` is the folder being read, relative to the zip's root.
fn walk_files(
    dir: &Path,
    relative: &Path,
    depth: usize,
    found: &mut Vec<(String, PathBuf)>,
    walk_error: &mut Option<anyhow::Error>,
) {
    if depth >= MAX_DEPTH {
        return;
    }
    if depth == 0 && is_reparse_path(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_link_or_reparse(&entry) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let inside = relative.join(entry.file_name());
        if file_type.is_dir() {
            walk_files(&path, &inside, depth + 1, found, walk_error);
        } else if file_type.is_file() {
            // (A non-Unicode name could not be restored to the same name.)
            let Some(name) = relative_zip_name(&inside) else {
                *walk_error = Some(anyhow::anyhow!(
                    "cannot back up {}: its name is not valid Unicode",
                    path.display()
                ));
                return;
            };
            found.push((name, path));
        }
    }
}

/// The `/`-separated name of `relative` for a ZIP entry, or `None` when a
/// component is not Unicode.
fn relative_zip_name(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// What [`restore_saves`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreReport {
    /// The ZIP the saves that were replaced were copied to first, if any.
    pub pre_restore_backup: Option<PathBuf>,
    pub files: usize,
    pub bytes: u64,
}

/// Replaces the active save folder with the contents of `backup_zip`.
///
/// The current saves are zipped to `backups/saves-<stamp>-pre-restore.zip`
/// **before** anything is replaced (so a wrong or old archive can always be
/// undone), every entry is checked against the folder (zip-slip and absolute
/// names refused) and staged in a hidden sibling folder, then the staging
/// folder is swapped in with renames.
pub fn restore_saves(roots: &Roots, backup_zip: &Path, stamp: u64) -> Result<RestoreReport> {
    let saves = roots
        .saves_dir
        .as_deref()
        .context("no save folder is known yet: choose the game's executable first")?;
    let data = fs::read(backup_zip).with_context(|| format!("reading {}", backup_zip.display()))?;
    let archive = parse_zip_directory(&data)?;
    // Validate every name before writing anything: a malicious archive must
    // not get as far as a half-restored folder.
    let mut planned: Vec<(&zipstore::ZipEntry<'_>, PathBuf)> = Vec::new();
    for entry in &archive {
        if let Some(relative) = entry_relative(entry.name)? {
            planned.push((entry, relative));
        }
    }
    if planned.is_empty() {
        bail!("{} holds no files to restore", backup_zip.display());
    }
    let pre_restore_backup = if dir_size(saves).1 > 0 {
        Some(
            backup_dir(saves, &roots.backups_dir, &backup_name(stamp, "pre-restore"))?.path,
        )
    } else {
        None
    };
    let parent = saves.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let staging = parent.join(format!(".saves-restore-{stamp}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).with_context(|| format!("creating {}", staging.display()))?;
    let mut bytes = 0u64;
    let extracted = (|| -> Result<()> {
        for (entry, relative) in &planned {
            let data = extract_entry_bytes_with_limit(&data, entry, MAX_ENTRY_BYTES)
                .with_context(|| format!("reading {}", entry.name))?;
            let destination = staging.join(relative);
            if let Some(folder) = destination.parent() {
                fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
            }
            fs::write(&destination, &data).with_context(|| format!("writing {}", destination.display()))?;
            bytes = bytes.saturating_add(data.len() as u64);
        }
        Ok(())
    })();
    if let Err(error) = extracted {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    // The swap: the old folder aside, the staging folder in, then the old one
    // away. If the second rename fails the first is undone.
    let old = parent.join(format!(".saves-old-{stamp}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&old);
    let had_saves = saves.exists();
    if had_saves
        && let Err(error) = fs::rename(saves, &old)
    {
        let _ = fs::remove_dir_all(&staging);
        return Err(error).with_context(|| format!("moving the current saves aside: {}", saves.display()));
    }
    if let Err(error) = fs::rename(&staging, saves) {
        if had_saves {
            let _ = fs::rename(&old, saves);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(error).with_context(|| format!("installing the restored saves at {}", saves.display()));
    }
    if had_saves {
        let _ = fs::remove_dir_all(&old);
    }
    Ok(RestoreReport {
        pre_restore_backup,
        files: planned.len(),
        bytes,
    })
}

/// The folder-relative path a ZIP entry name maps to, or `None` for an
/// explicit directory entry (`name/`).
///
/// Refuses absolute names, drive paths, backslashes (a Windows separator the
/// writer never emits), `.`/`..` components and empty names: the zip-slip
/// check.
pub fn entry_relative(name: &str) -> Result<Option<PathBuf>> {
    if name.is_empty() {
        bail!("ZIP entry with an empty name");
    }
    if name.contains('\\') {
        bail!("ZIP entry {name:?} uses a backslash path separator");
    }
    if name.ends_with('/') {
        return Ok(None); // an explicit directory entry
    }
    let mut relative = PathBuf::new();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => bail!("ZIP entry {name:?} has a `.` component"),
            Component::ParentDir => bail!("ZIP entry {name:?} escapes the target folder (`..`)"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("ZIP entry {name:?} is an absolute path")
            }
        }
    }
    if relative.as_os_str().is_empty() {
        bail!("ZIP entry {name:?} names no file");
    }
    Ok(Some(relative))
}


/// Opens `path` in the OS file manager.
pub fn open_in_file_manager(path: &Path) -> Result<()> {
    #[cfg(windows)]
    let mut command = std::process::Command::new("explorer.exe");
    #[cfg(not(windows))]
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(path)
        .spawn()
        .with_context(|| format!("opening {} in the file manager", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    fn roots_at(root: &Path) -> Roots {
        Roots {
            cache_dir: root.join("cache"),
            old_cache: Some(root.join("old").join("cache")),
            saves_dir: Some(root.join("data").join("00000000").join("saves")),
            backups_dir: root.join("revictory").join("backups"),
        }
    }

    #[test]
    fn inventory_counts_sizes_and_files_per_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = roots_at(root);
        write(&root.join("cache/shaders/a.bin"), &[1u8; 10]);
        write(&root.join("cache/shaders/sub/b.bin"), &[2u8; 5]);
        write(&root.join("cache/pipelines/c.bin"), &[3u8; 3]);
        write(&root.join("data/00000000/saves/slot1.bin"), &[4u8; 7]);
        let inventory = roots.inventory();
        assert_eq!(inventory.len(), Kind::ALL.len());
        let find = |kind: Kind| inventory.iter().find(|e| e.kind == kind).unwrap();
        assert_eq!((find(Kind::ShaderCache).bytes, find(Kind::ShaderCache).files), (15, 2));
        assert!(find(Kind::ShaderCache).exists);
        assert_eq!((find(Kind::PipelineCache).bytes, find(Kind::PipelineCache).files), (3, 1));
        // (the pre-rename home never existed here)
        assert_eq!((find(Kind::OldCache).bytes, find(Kind::OldCache).files), (0, 0));
        assert!(!find(Kind::OldCache).exists);
        assert_eq!((find(Kind::Saves).bytes, find(Kind::Saves).files), (7, 1));
        // human sizes in the UI's units
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(3 * 1024 * 1024), "3.0 MB");
    }

    /// A junction (which needs no privileges) back into the walked folder must
    /// neither be followed nor counted, so the walk cannot loop; a junction as
    /// the walked folder itself is not entered at all.
    #[cfg(windows)]
    #[test]
    fn the_size_walk_does_not_follow_junctions() {
        fn junction(link: &Path, target: &Path) -> bool {
            use std::os::windows::process::CommandExt as _;
            std::process::Command::new("cmd")
                .arg("/C")
                .raw_arg(format!("mklink /J \"{}\" \"{}\"", link.display(), target.display()))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        let dir = tempfile::tempdir().unwrap();
        let shaders = dir.path().join("cache/shaders");
        write(&shaders.join("a.bin"), &[1u8; 10]);
        if !junction(&shaders.join("loop"), &shaders) {
            return; // (junctions unavailable: nothing to prove here)
        }
        assert_eq!(dir_size(&shaders), (10, 1), "the junction is neither entered nor counted");
        let cache = dir.path().join("cache");
        // (a cached folder that is itself a junction to elsewhere is not summed)
        let elsewhere = dir.path().join("elsewhere");
        write(&elsewhere.join("x.bin"), &[1u8; 9]);
        let linked = cache.join("images");
        if junction(&linked, &elsewhere) {
            assert_eq!(dir_size(&linked), (0, 0));
            // (deleting it is refused rather than deleting what it names)
            let error = delete_dir(&linked, std::slice::from_ref(&cache)).unwrap_err();
            assert!(format!("{error:#}").contains("link or junction"), "{error:#}");
            assert!(elsewhere.join("x.bin").is_file());
        }
        // (a junction to a folder inside the allowlist passes the canonical
        // check, so the reparse check is what refuses it)
        let inside_target = cache.join("inside-target");
        write(&inside_target.join("keep.bin"), &[1u8; 4]);
        let inside_link = cache.join("inside-link");
        if junction(&inside_link, &inside_target) {
            let error = delete_dir(&inside_link, std::slice::from_ref(&cache)).unwrap_err();
            assert!(format!("{error:#}").contains("link or junction"), "{error:#}");
            assert!(inside_target.join("keep.bin").is_file());
        }
    }

    #[test]
    fn the_size_walk_stops_at_its_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().to_path_buf();
        for i in 0..(MAX_DEPTH + 2) {
            deep = deep.join(format!("d{i}"));
            write(&deep.join("file.bin"), &[1u8; 1]);
        }
        // Folders at the walk's deepest level are read, the ones below are not.
        assert_eq!(dir_size(dir.path()), (MAX_DEPTH as u64 - 1, MAX_DEPTH as u64 - 1));
    }

    #[test]
    fn a_delete_outside_the_allowlist_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = roots_at(root);
        let outside = root.join("not-a-cache");
        write(&outside.join("precious.txt"), b"keep");
        let error = delete_dir(&outside, &roots.delete_allowlist()).unwrap_err();
        assert!(format!("{error:#}").contains("outside the cache folders"), "{error:#}");
        assert!(outside.join("precious.txt").is_file(), "nothing outside the cache may be deleted");
        // The root itself is refused too (only folders strictly inside it).
        let error = delete_dir(&roots.cache_dir, &roots.delete_allowlist()).unwrap_err();
        assert!(format!("{error:#}").contains("outside the cache folders"), "{error:#}");
    }

    #[test]
    fn a_delete_refuses_the_working_directory_and_its_ancestors() {
        use std::path::Path;
        let cache = PathBuf::from(r"C:\work\cache");
        let cwd = PathBuf::from(r"C:\work\cache\build");
        delete_allowed(&cache.join("shaders"), std::slice::from_ref(&cache), &cwd).unwrap();
        // (the working directory itself: inside the cache root, so only this
        // check can refuse it)
        let error = delete_allowed(&cwd, std::slice::from_ref(&cache), &cwd).unwrap_err();
        assert!(format!("{error:#}").contains("working directory"), "{error:#}");
        // (an ancestor of the working directory)
        let root = PathBuf::from(r"C:\work");
        let error = delete_allowed(&cache, std::slice::from_ref(&root), &cwd).unwrap_err();
        assert!(format!("{error:#}").contains("working directory"), "{error:#}");
        // (a `..` escape is normalized before the allowlist check)
        let escape = cache.join("shaders").join("..").join("..").join("outside");
        assert!(delete_allowed(&escape, std::slice::from_ref(&cache), &cwd).is_err());
        // (drive roots and relative paths are refused)
        assert!(delete_allowed(Path::new(r"C:\"), std::slice::from_ref(&cache), &cwd).is_err());
        assert!(delete_allowed(Path::new("relative"), std::slice::from_ref(&cache), &cwd).is_err());
    }

    #[test]
    fn a_delete_refuses_a_folder_inside_a_source_tree() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        // The marker the asset policy uses to recognise a VIctory source tree.
        write(&repo.join(victory_core::policy::ROOT_MARKER), b"");
        let cache = repo.join("cache");
        write(&cache.join("shaders/a.bin"), &[1u8; 3]);
        let error = delete_dir(&cache.join("shaders"), std::slice::from_ref(&cache)).unwrap_err();
        assert!(format!("{error:#}").contains("source tree"), "{error:#}");
        assert!(cache.join("shaders/a.bin").is_file(), "nothing in a source tree may be deleted");
    }

    #[test]
    fn a_delete_removes_children_then_the_folder_and_reports_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = roots_at(root);
        let shaders = root.join("cache/shaders");
        write(&shaders.join("a.bin"), &[1u8; 10]);
        write(&shaders.join("sub/b.bin"), &[1u8; 5]);
        assert_eq!(delete_cache(&roots, Kind::ShaderCache).unwrap(), 15);
        assert!(!shaders.exists());
        assert_eq!(delete_cache(&roots, Kind::ShaderCache).unwrap(), 0, "already gone: nothing to free");
        // (saves are not a cache)
        assert!(delete_cache(&roots, Kind::Saves).is_err());
        // (the pre-rename cache is deletable when it exists)
        let old = root.join("old/cache");
        write(&old.join("junk.bin"), &[7u8; 4]);
        assert_eq!(delete_cache(&roots, Kind::OldCache).unwrap(), 4);
        assert!(!old.exists());
    }

    #[test]
    fn a_backup_and_restore_round_trip_the_whole_save_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = roots_at(root);
        let saves = roots.saves_dir.clone().unwrap();
        write(&saves.join("slot1/save.bin"), b"slot one");
        write(&saves.join("profile.json"), b"{}");
        let backup = backup_saves(&roots, 1_700_000_000).unwrap().unwrap();
        assert_eq!(backup.path, roots.backups_dir.join("saves-1700000000.zip"));
        assert_eq!(backup.files, 2);
        // (nothing else changed yet)
        assert_eq!(fs::read(saves.join("slot1/save.bin")).unwrap(), b"slot one");

        fs::remove_dir_all(&saves).unwrap();
        let report = restore_saves(&roots, &backup.path, 1_700_000_001).unwrap();
        assert_eq!((report.files, report.bytes), (2, 10));
        assert_eq!(report.pre_restore_backup, None, "an empty folder needs no backup");
        assert_eq!(fs::read(saves.join("slot1/save.bin")).unwrap(), b"slot one");
        assert_eq!(fs::read(saves.join("profile.json")).unwrap(), b"{}");
    }

    #[test]
    fn an_empty_save_folder_is_not_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        let roots = roots_at(dir.path());
        assert_eq!(backup_saves(&roots, 5).unwrap(), None);
        fs::create_dir_all(roots.saves_dir.as_ref().unwrap()).unwrap();
        assert_eq!(backup_saves(&roots, 5).unwrap(), None);
    }

    #[test]
    fn a_zip_slip_entry_is_refused_before_anything_is_written() {
        for name in ["../escape.txt", "/absolute.txt", r"C:\drive.txt", r"a\..\b.txt", "a/../../b.txt", "..", ""] {
            assert!(entry_relative(name).is_err(), "{name:?} must be refused");
        }
        assert_eq!(entry_relative("slot1/save.bin").unwrap(), Some(PathBuf::from("slot1/save.bin")));
        assert_eq!(entry_relative("folder/").unwrap(), None, "an explicit directory entry is skipped");

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = roots_at(root);
        let saves = roots.saves_dir.clone().unwrap();
        write(&saves.join("keep.bin"), b"keep");
        let evil = root.join("saves-evil.zip");
        fs::write(
            &evil,
            crate::zipstore::zip_bytes(&[("../escape.txt".to_owned(), b"evil".to_vec())]),
        )
        .unwrap();
        let error = restore_saves(&roots, &evil, 7).unwrap_err();
        assert!(format!("{error:#}").contains("escapes the target folder"), "{error:#}");
        // Nothing outside was written, the saves were not touched, and the
        // refusal happened before the pre-restore backup.
        assert!(!root.join("escape.txt").exists());
        assert_eq!(fs::read(saves.join("keep.bin")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&roots.backups_dir).map(|d| d.count()).unwrap_or(0), 0);
    }

    #[test]
    fn a_restore_backs_the_current_saves_up_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = roots_at(root);
        let saves = roots.saves_dir.clone().unwrap();
        // The archive to restore (made from a different state).
        let wanted = root.join("wanted");
        write(&wanted.join("slot1.bin"), b"new save");
        let chosen = backup_dir(&wanted, &root.join("picked"), "picked.zip").unwrap();
        // The current saves, which the restore must preserve first.
        write(&saves.join("old.bin"), b"old save");
        let report = restore_saves(&roots, &chosen.path, 99).unwrap();
        let backup_of_current = report.pre_restore_backup.expect("current saves must be backed up first");
        assert_eq!(backup_of_current, roots.backups_dir.join("saves-99-pre-restore.zip"));
        // The restored folder holds the archive's files only...
        assert_eq!(fs::read(saves.join("slot1.bin")).unwrap(), b"new save");
        assert!(!saves.join("old.bin").exists());
        // ...and the pre-restore ZIP holds what was just replaced, proving the
        // backup was taken before the swap.
        let captured = fs::read(&backup_of_current).unwrap();
        let entries = parse_zip_directory(&captured).unwrap();
        let old = entries.iter().find(|e| e.name == "old.bin").expect("old.bin in the pre-restore backup");
        assert_eq!(extract_entry_bytes_with_limit(&captured, old, 1 << 20).unwrap(), b"old save");
        // No staging or backup-of-old leftovers.
        let leftovers: Vec<String> = fs::read_dir(root.join("data/00000000"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".saves-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}
