//! `victory pack-export` / `victory pack-import`: a warm shader and pipeline
//! cache as one `.zip` another PC with the same GPU and driver can reuse.
//!
//! A pack carries the cache's warm files (`pipelines/` and `shaders/`: the
//! known-pipeline book, its shaders, the host pipeline library blobs with
//! their translator sidecars, the warm manifests, the static samplers and the
//! translated shader cache) plus a `pack.json` naming the app version, the
//! GPU and driver it was made on, the cache format, and every entry's size and
//! BLAKE3.
//!
//! `pack-import` validates all of that before it touches the cache: names must
//! be plain relative paths of the known cache file set, sizes must be within
//! the caps, every hash must match, and the format version must be one this
//! build knows. A pack made on another GPU or driver is refused unless
//! `--force` is given. Valid entries are staged beside the cache and only then
//! renamed into it, after the files they replace are backed up as
//! `<name>.bak-<unix>`: a validation failure leaves the cache exactly as it
//! was.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};

use crate::pack_zip::{ZipEntry, ZipWriter, extract_entry_bytes_with_limit, parse_zip_directory};

/// The metadata entry every pack has, naming the files it carries.
const PACK_JSON: &str = "pack.json";
/// What a pack (and the cache layout it carries) is, in `pack.json`.
const PACK_FORMAT: &str = "revictory-warm-cache";
/// The format version this build writes and reads. A new cache layout (or a
/// new set of warm files) bumps it, and packs of another version are refused.
const PACK_FORMAT_VERSION: u32 = 1;
/// The largest one cache file a pack carries: the host pipeline library alone
/// can be 800 MB - 1.35 GB.
const MAX_FILE_BYTES: u64 = 2 << 30;
/// The most a pack carries in all, and the largest pack file read back.
const MAX_PACK_BYTES: u64 = 2 << 30;
/// A pack's `pack.json` is small text.
const MAX_JSON_BYTES: usize = 4 << 20;
/// ZIP headers and the central directory over the entries' own bytes.
const ZIP_OVERHEAD: u64 = 64 << 20;

/// What a pack may carry in one `pack.json`, in one line.
const INSTRUCTIONS: &str = "Import on a PC with the same GPU and driver: \
     `victory pack-import <file.zip> [--cache <cache dir>]`; add --force for another GPU or driver.";

/// The cache's warm files, by the archive paths a pack uses.
const PIPELINES_DIR: &str = "pipelines";
const SHADERS_DIR: &str = "shaders";

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `victory pack-export <file.zip> [--cache <dir>]`: the configured cache's
/// warm files and a `pack.json` into `file`.
pub(crate) fn export(file: &Path, cache: Option<&Path>) -> Result<()> {
    let cache = cache_root(cache)?;
    victory_core::ensure_outside_repo(&cache)?;
    victory_core::ensure_outside_repo(file)?;
    let limits = PackLimits::default();
    let report = write_pack(file, &cache, &local_gpu(), limits, unix_now())?;
    let size = fs::metadata(file).map_or(0, |metadata| metadata.len());
    println!("pack           {} ({})", file.display(), bytes_human(size));
    println!("cache          {}", cache.display());
    println!(
        "format         {PACK_FORMAT} {PACK_FORMAT_VERSION} (victory {})",
        env!("CARGO_PKG_VERSION")
    );
    println!("gpu            {}", describe_gpu(Some(&report.gpu)));
    println!(
        "files          {} ({})",
        report.files,
        bytes_human(report.bytes)
    );
    if report.skipped_large > 0 {
        println!(
            "left out       {} file(s) larger than {}",
            report.skipped_large,
            bytes_human(limits.file)
        );
    }
    if report.skipped_no_room > 0 {
        println!(
            "left out       {} file(s): a pack carries at most {}",
            report.skipped_no_room,
            bytes_human(limits.pack)
        );
    }
    if report.files == 0 {
        println!(
            "note           the cache has no warm files yet: the pack holds only pack.json \
             (run the game or `victory warm` first)"
        );
    }
    println!(
        "Import it with `victory pack-import {}` where the GPU and driver match.",
        file.display()
    );
    Ok(())
}

/// `victory pack-import <file.zip> [--cache <dir>] [--force]`: validate a pack,
/// back up every cache file it replaces, and put its files in the cache.
pub(crate) fn import(file: &Path, cache: Option<&Path>, force: bool) -> Result<()> {
    let cache = cache_root(cache)?;
    victory_core::ensure_outside_repo(&cache)?;
    let limits = PackLimits::default();
    let zip = read_pack_file(file, limits)?;
    let report = import_zip(&zip, &cache, force, &local_gpu(), unix_now(), limits)?;
    let size = fs::metadata(file).map_or(0, |metadata| metadata.len());
    println!("pack           {} ({})", file.display(), bytes_human(size));
    println!("cache          {}", cache.display());
    println!(
        "format         {PACK_FORMAT} {PACK_FORMAT_VERSION} (made by victory {})",
        report.app_version
    );
    println!(
        "gpu            pack: {}; this PC: {}",
        describe_gpu(report.pack_gpu.as_ref()),
        describe_gpu(Some(&local_gpu()))
    );
    if let Some(warning) = &report.gpu_warning {
        println!("warning        {warning}");
    }
    println!(
        "files          {} ({})",
        report.files,
        bytes_human(report.bytes)
    );
    println!("new            {}", report.new_files);
    match (&report.backup_suffix, report.replaced) {
        (Some(suffix), replaced) => {
            println!("replaced       {replaced} (the old files are kept beside them as {suffix})")
        }
        (None, _) => println!("replaced       0"),
    }
    if report.files == 0 {
        println!("nothing to do   the pack names no cache files");
    }
    Ok(())
}

/// The cache folder: `--cache`, else `cache_dir` from the configuration.
fn cache_root(cache: Option<&Path>) -> Result<PathBuf> {
    match cache {
        Some(dir) => Ok(dir.to_path_buf()),
        None => Ok(victory_core::Config::load()?.cache_dir),
    }
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// What one export did: what went into the pack and what did not.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ExportReport {
    files: usize,
    bytes: u64,
    skipped_large: usize,
    skipped_no_room: usize,
    gpu: GpuInfo,
}

/// A warm cache file found in the cache folder.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheFile {
    /// The archive name, relative to the cache folder and '/'-separated.
    name: String,
    path: PathBuf,
    size: u64,
}

/// The export's ceilings, so its cap test can use small ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PackLimits {
    /// One file's largest size.
    file: u64,
    /// The pack's files in all.
    pack: u64,
}

impl Default for PackLimits {
    fn default() -> Self {
        Self {
            file: MAX_FILE_BYTES,
            pack: MAX_PACK_BYTES,
        }
    }
}

/// Writes `cache`'s warm files and their `pack.json` to `file` (through a
/// temporary file, renamed into place: a half-written pack is never visible).
fn write_pack(
    file: &Path,
    cache: &Path,
    gpu: &GpuInfo,
    limits: PackLimits,
    created_unix: u64,
) -> Result<ExportReport> {
    let candidates = cache_files(cache)?;
    if let Some(parent) = file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let temporary = TemporaryFile::new(file, created_unix)?;
    let writer = BufWriter::new(
        File::create(temporary.path())
            .with_context(|| format!("creating {}", temporary.path().display()))?,
    );
    let mut zip = ZipWriter::new(writer);
    let mut files = Vec::new();
    let mut bytes = 0u64;
    let mut skipped_large = 0usize;
    let mut skipped_no_room = 0usize;
    for candidate in &candidates {
        if candidate.size > limits.file {
            skipped_large += 1;
            continue;
        }
        if bytes.saturating_add(candidate.size) > limits.pack {
            skipped_no_room += 1;
            continue;
        }
        let data = fs::read(&candidate.path)
            .with_context(|| format!("reading {}", candidate.path.display()))?;
        ensure!(
            data.len() as u64 == candidate.size,
            "the cache changed while packing: {} was {} bytes, now {} (try again)",
            candidate.path.display(),
            candidate.size,
            data.len()
        );
        let hash = blake3::hash(&data).to_hex().to_string();
        zip.add(&candidate.name, &data)
            .with_context(|| format!("adding {} to the pack", candidate.name))?;
        bytes += data.len() as u64;
        files.push(PackedFile {
            name: candidate.name.clone(),
            size: data.len() as u64,
            blake3: hash,
        });
    }
    let meta = PackMeta {
        format: PACK_FORMAT.to_owned(),
        format_version: PACK_FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        created_unix,
        gpu: (gpu.adapter.is_some() || gpu.driver.is_some()).then(|| gpu.clone()),
        instructions: INSTRUCTIONS.to_owned(),
        files,
    };
    zip.add(PACK_JSON, meta.to_json().as_bytes())
        .context("adding pack.json to the pack")?;
    let writer = zip.finish().context("finishing the pack")?;
    writer
        .into_inner()
        .map_err(|error| error.into_error())
        .and_then(|file| file.sync_all())
        .context("writing the pack")?;
    temporary.commit()?;
    Ok(ExportReport {
        files: meta.files.len(),
        bytes,
        skipped_large,
        skipped_no_room,
        gpu: gpu.clone(),
    })
}

/// Every warm cache file in `cache`, in a stable order (`pipelines/` before
/// `shaders/`, each sorted by name). A missing folder is an empty one, so an
/// empty cache exports an (empty) pack.
fn cache_files(cache: &Path) -> Result<Vec<CacheFile>> {
    let mut files = Vec::new();
    for area in [PIPELINES_DIR, SHADERS_DIR] {
        let dir = cache.join(area);
        let Ok(metadata) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !metadata.is_dir() || is_link_like(&metadata) {
            continue;
        }
        walk_cache(&dir, area, &mut files)?;
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

fn walk_cache(dir: &Path, prefix: &str, out: &mut Vec<CacheFile>) -> Result<()> {
    let mut entries = fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("reading {}", dir.display()))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        // Interrupted cache writes leave `.tmp-*` staging files; never pack them.
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let metadata =
            fs::symlink_metadata(&path).with_context(|| format!("reading {}", path.display()))?;
        if is_link_like(&metadata) {
            continue;
        }
        let relative = format!("{prefix}/{name}");
        if metadata.is_dir() {
            walk_cache(&path, &relative, out)?;
        } else if metadata.is_file() && is_known_cache_file(&relative) {
            out.push(CacheFile {
                name: relative,
                path,
                size: metadata.len(),
            });
        }
    }
    Ok(())
}

/// Whether `metadata` is a symlink, junction or other reparse point: a pack
/// never follows one, of a file or of a folder.
fn is_link_like(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

/// What one import did: the counts the command reports.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ImportReport {
    files: usize,
    bytes: u64,
    new_files: usize,
    replaced: usize,
    /// The suffix the replaced files were backed up with (`.bak-<unix>`).
    backup_suffix: Option<String>,
    /// The adapter and driver the pack was made on, when it names them.
    pack_gpu: Option<GpuInfo>,
    /// Set when `--force` imported a pack made on another GPU or driver.
    gpu_warning: Option<String>,
    app_version: String,
}

/// Reads a pack file, refusing one too big to be a pack before it is loaded.
fn read_pack_file(file: &Path, limits: PackLimits) -> Result<Vec<u8>> {
    let size = fs::metadata(file)
        .with_context(|| format!("reading {}", file.display()))?
        .len();
    let cap = limits.pack.saturating_add(ZIP_OVERHEAD);
    ensure!(
        size <= cap,
        "{} is {size} bytes, larger than a pack may be ({cap} bytes)",
        file.display()
    );
    fs::read(file).with_context(|| format!("reading {}", file.display()))
}

/// Validates `zip` and puts its cache files into `cache`, backing up what it
/// replaces. Nothing in `cache` is changed unless every entry validated.
fn import_zip(
    zip: &[u8],
    cache: &Path,
    force: bool,
    local_gpu: &GpuInfo,
    now: u64,
    limits: PackLimits,
) -> Result<ImportReport> {
    let directory = parse_zip_directory(zip)?;
    ensure!(!directory.is_empty(), "the pack is empty (no pack.json)");

    // Names first: no traversal, no absolute paths, no files a cache does not
    // have, before anything is parsed or written.
    let mut seen = HashSet::new();
    let mut meta_entry: Option<&ZipEntry<'_>> = None;
    let mut data_entries: Vec<&ZipEntry<'_>> = Vec::new();
    for entry in &directory {
        ensure!(
            seen.insert(entry.name),
            "the pack holds two entries named {:?}",
            entry.name
        );
        if entry.name == PACK_JSON {
            ensure!(meta_entry.is_none(), "the pack holds two pack.json entries");
            meta_entry = Some(entry);
            continue;
        }
        validate_cache_path(entry.name)?;
        data_entries.push(entry);
    }
    let meta_entry =
        meta_entry.context("the pack has no pack.json (not made by `victory pack-export`)")?;
    let meta_bytes = extract_entry_bytes_with_limit(zip, meta_entry, MAX_JSON_BYTES)
        .context("reading pack.json")?;
    let meta_text = std::str::from_utf8(&meta_bytes).context("pack.json is not UTF-8")?;
    let meta = parse_meta(meta_text)?;

    // The metadata and the archive must name exactly the same files.
    ensure!(
        meta.files.len() == data_entries.len(),
        "the pack lists {} file(s) but holds {} (corrupt or edited pack)",
        meta.files.len(),
        data_entries.len()
    );
    let by_name: HashMap<&str, &ZipEntry<'_>> = data_entries
        .iter()
        .map(|entry| (entry.name, *entry))
        .collect();
    let mut listed = HashSet::new();
    let mut total = 0u64;
    for file in &meta.files {
        ensure!(
            listed.insert(file.name.as_str()),
            "the pack lists {:?} twice",
            file.name
        );
        validate_cache_path(&file.name)?;
        let entry = by_name
            .get(file.name.as_str())
            .with_context(|| format!("the pack lists {:?} but does not hold it", file.name))?;
        ensure!(
            file.size <= limits.file,
            "the pack's {} is {} bytes, over the {}-byte file limit",
            file.name,
            file.size,
            limits.file
        );
        total = total
            .checked_add(file.size)
            .context("the pack's sizes overflow")?;
        ensure!(
            total <= limits.pack,
            "the pack holds {total} bytes, over the {}-byte pack limit",
            limits.pack
        );
        ensure!(
            entry.uncompressed_size() as u64 == file.size,
            "the pack's {} is {} bytes in pack.json but {} in the ZIP",
            file.name,
            file.size,
            entry.uncompressed_size()
        );
    }

    // A pack for another GPU or driver would leave its pipeline library
    // unread; refuse it unless asked to import anyway.
    let mismatch = gpu_mismatch(meta.gpu.as_ref(), local_gpu);
    let gpu_warning = match (&mismatch, force) {
        (None, _) => None,
        (Some(why), false) => {
            bail!("{why} - import it anyway with --force");
        }
        (Some(why), true) => Some(why.clone()),
    };

    if meta.files.is_empty() {
        return Ok(ImportReport {
            files: 0,
            bytes: 0,
            new_files: 0,
            replaced: 0,
            backup_suffix: None,
            pack_gpu: meta.gpu,
            gpu_warning,
            app_version: meta.app_version,
        });
    }

    fs::create_dir_all(cache).with_context(|| format!("creating {}", cache.display()))?;
    let stage = Staging::new(cache, now)?;
    let max_entry_bytes = usize::try_from(limits.file).unwrap_or(usize::MAX);
    for file in &meta.files {
        let entry = by_name[file.name.as_str()];
        let bytes = extract_entry_bytes_with_limit(zip, entry, max_entry_bytes)
            .with_context(|| format!("reading {}", file.name))?;
        ensure!(
            bytes.len() as u64 == file.size,
            "the pack's {} is {} bytes, but its entry holds {}",
            file.name,
            file.size,
            bytes.len()
        );
        let hash = blake3::hash(&bytes).to_hex().to_string();
        ensure!(
            hash == file.blake3,
            "the pack's {} does not match the BLAKE3 pack.json gives it (the pack is corrupt or was edited)",
            file.name
        );
        let staged = stage.path().join(relative_path(&file.name));
        if let Some(parent) = staged.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&staged, &bytes).with_context(|| format!("writing {}", staged.display()))?;
    }

    // Everything validated and staged: back up what is there, then swap.
    let suffix = format!(".bak-{now}");
    let mut backups = Vec::new();
    let mut new_files = 0usize;
    let mut replaced = 0usize;
    for file in &meta.files {
        let relative = relative_path(&file.name);
        let target = cache.join(&relative);
        reject_linked_ancestors(cache, &relative)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let existed = match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                let backup = free_backup_path(&target, &suffix)?;
                fs::rename(&target, &backup).with_context(|| {
                    format!("backing up {} to {}", target.display(), backup.display())
                })?;
                backups.push(backup);
                true
            }
            Ok(_) => bail!(
                "{} is in the cache but is not a file: refusing to replace it",
                target.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(error).with_context(|| format!("checking {}", target.display()));
            }
        };
        let staged = stage.path().join(&relative);
        if let Err(error) = fs::rename(&staged, &target) {
            if existed && let Some(backup) = backups.last() {
                let _ = fs::rename(backup, &target);
            }
            return Err(error).with_context(|| format!("replacing {}", target.display()));
        }
        if existed {
            replaced += 1;
        } else {
            new_files += 1;
        }
    }
    let bytes = total;
    drop(stage);
    Ok(ImportReport {
        files: meta.files.len(),
        bytes,
        new_files,
        replaced,
        backup_suffix: (!backups.is_empty()).then_some(suffix),
        pack_gpu: meta.gpu,
        gpu_warning,
        app_version: meta.app_version,
    })
}

/// The relative path of an archive name the validation accepted.
fn relative_path(name: &str) -> PathBuf {
    name.split('/').collect()
}

/// A `.bak-<unix>` name beside `target` that no file uses yet.
fn free_backup_path(target: &Path, suffix: &str) -> Result<PathBuf> {
    let mut candidate = with_suffix(target, suffix);
    for number in 1..1000 {
        if !candidate.exists() {
            return Ok(candidate);
        }
        candidate = with_suffix(target, &format!("{suffix}-{number}"));
    }
    bail!(
        "cannot find a free backup name for {} ({suffix})",
        target.display()
    )
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Refuses to write a file through a symlink or junction folder in the cache.
fn reject_linked_ancestors(root: &Path, relative: &Path) -> Result<()> {
    let components: Vec<Component<'_>> = relative.components().collect();
    let mut at = root.to_path_buf();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        at.push(component);
        match fs::symlink_metadata(&at) {
            Ok(metadata) if is_link_like(&metadata) => {
                bail!("refusing to write through the link {}", at.display())
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).with_context(|| format!("checking {}", at.display())),
        }
    }
    Ok(())
}

/// A staging folder inside the cache (same disk, so renames are atomic), and
/// removed again when it goes out of scope unless the files were moved out.
struct Staging {
    path: PathBuf,
}

impl Staging {
    fn new(cache: &Path, now: u64) -> Result<Self> {
        for attempt in 0..1000u32 {
            let path = cache.join(format!(
                ".pack-staging-{}-{now}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("creating {}", path.display()));
                }
            }
        }
        bail!("cannot create a staging folder in {}", cache.display())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The file a pack is written to, removed again unless [commit](Self::commit)
/// renamed it into place.
struct TemporaryFile {
    destination: PathBuf,
    temporary: PathBuf,
}

impl TemporaryFile {
    fn new(destination: &Path, now: u64) -> Result<Self> {
        let temporary = with_suffix(destination, &format!(".tmp-{}-{now}", std::process::id()));
        if temporary.exists() {
            let _ = fs::remove_file(&temporary);
        }
        Ok(Self {
            destination: destination.to_path_buf(),
            temporary,
        })
    }

    fn path(&self) -> &Path {
        &self.temporary
    }

    /// Renames the finished file over the pack. Drop removes the temporary
    /// file on every earlier return, so a half-written pack is never the file
    /// a reader opens.
    fn commit(self) -> Result<()> {
        fs::rename(&self.temporary, &self.destination)
            .with_context(|| format!("renaming the pack to {}", self.destination.display()))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
    }
}

// ---------------------------------------------------------------------------
// The cache layout
// ---------------------------------------------------------------------------

/// Validates one archive name: a plain relative path of the known warm-cache
/// file set, so an imported pack can only write cache files.
fn validate_cache_path(name: &str) -> Result<()> {
    ensure!(!name.is_empty(), "the pack has an entry with an empty name");
    ensure!(
        !name.contains('\\'),
        "the pack's entry {name:?} is not a relative path using '/'"
    );
    ensure!(
        name.is_ascii(),
        "the pack's entry {name:?} is not an ASCII cache path"
    );
    let path = Path::new(name);
    ensure!(
        !path.is_absolute(),
        "the pack's entry {name:?} is an absolute path"
    );
    let mut plain = true;
    for component in path.components() {
        match component {
            Component::Normal(part) if !part.is_empty() => {}
            _ => plain = false,
        }
    }
    ensure!(
        plain && !name.split('/').any(str::is_empty),
        "the pack's entry {name:?} is not a plain relative path (no '.', '..' or empty parts)"
    );
    ensure!(
        is_known_cache_file(name),
        "the pack's entry {name:?} is not a warm-cache file (a pack carries only pipelines/ and shaders/ files)"
    );
    Ok(())
}

/// Whether `name`, relative to the cache folder, is one of the warm files a
/// pack carries.
fn is_known_cache_file(name: &str) -> bool {
    if let Some(file) = name.strip_prefix("pipelines/") {
        if matches!(
            file,
            "known-pipelines.bin"
                | "known-shaders.bin"
                | "warm-done.txt"
                | "warm-bad.txt"
                | "early-pipelines.txt"
                | "slow-pipelines.txt"
                | "static-samplers.txt"
        ) {
            return true;
        }
        return is_library_file(file);
    }
    if let Some(rest) = name.strip_prefix("shaders/") {
        if matches!(rest, "last-build.txt" | "shaders-pack.bin") {
            return true;
        }
        return is_shader_entry(rest);
    }
    false
}

/// `host-pipelines*.bin`, `*.next` and `*.translator`: the per-adapter and
/// per-driver library blobs, the pending `.next` files, and the sidecars
/// naming the translator that wrote each (a library without its sidecar is
/// taken for another translator's and not read).
fn is_library_file(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("host-pipelines") else {
        return false;
    };
    let Some(stem) = rest
        .strip_suffix(".bin")
        .or_else(|| rest.strip_suffix(".next"))
        .or_else(|| rest.strip_suffix(".translator"))
    else {
        return false;
    };
    stem.is_empty()
        || stem.strip_prefix('-').is_some_and(|tail| {
            !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// A translated shader cache entry: `shaders/<first 2 hex>/<rest 62 hex>`,
/// the layout the content-addressed shader cache uses.
fn is_shader_entry(rest: &str) -> bool {
    let Some((shard, file)) = rest.split_once('/') else {
        return false;
    };
    shard.len() == 2
        && file.len() == 62
        && shard
            .bytes()
            .chain(file.bytes())
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// ---------------------------------------------------------------------------
// pack.json
// ---------------------------------------------------------------------------

/// One file in a pack's `pack.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PackedFile {
    name: String,
    size: u64,
    /// BLAKE3 of the file's bytes, lowercase hex.
    blake3: String,
}

/// `pack.json`: what the pack holds and what made it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PackMeta {
    format: String,
    format_version: u32,
    app_version: String,
    created_unix: u64,
    /// The GPU and driver of the machine that exported the pack, when known.
    gpu: Option<GpuInfo>,
    instructions: String,
    files: Vec<PackedFile>,
}

impl PackMeta {
    fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"format\": ");
        json_string(&mut out, &self.format);
        out.push_str(",\n  \"format_version\": ");
        out.push_str(&self.format_version.to_string());
        out.push_str(",\n  \"app_version\": ");
        json_string(&mut out, &self.app_version);
        out.push_str(",\n  \"created_unix\": ");
        out.push_str(&self.created_unix.to_string());
        out.push_str(",\n  \"gpu\": ");
        match &self.gpu {
            None => out.push_str("null"),
            Some(gpu) => {
                out.push_str("{\"adapter\": ");
                match &gpu.adapter {
                    Some(adapter) => json_string(&mut out, adapter),
                    None => out.push_str("null"),
                }
                out.push_str(", \"driver\": ");
                match &gpu.driver {
                    Some(driver) => json_string(&mut out, driver),
                    None => out.push_str("null"),
                }
                out.push('}');
            }
        }
        out.push_str(",\n  \"instructions\": ");
        json_string(&mut out, &self.instructions);
        out.push_str(",\n  \"files\": [");
        for (idx, file) in self.files.iter().enumerate() {
            out.push_str(if idx == 0 { "\n" } else { ",\n" });
            out.push_str("    {\"path\": ");
            json_string(&mut out, &file.name);
            out.push_str(", \"size\": ");
            out.push_str(&file.size.to_string());
            out.push_str(", \"blake3\": ");
            json_string(&mut out, &file.blake3);
            out.push('}');
        }
        if !self.files.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Parses and validates a `pack.json`, refusing another format or version.
fn parse_meta(text: &str) -> Result<PackMeta> {
    let json = parse_json(text)?;
    let fields = json_object(&json, "pack.json")?;
    let format = json_string_of(json_required(fields, "format")?, "format")?.to_owned();
    let format_version = u32::try_from(json_number_of(
        json_required(fields, "format_version")?,
        "format_version",
    )?)
    .context("pack.json: format_version is too large")?;
    let app_version =
        json_string_of(json_required(fields, "app_version")?, "app_version")?.to_owned();
    let created_unix = json_number_of(json_required(fields, "created_unix")?, "created_unix")?;
    let instructions =
        json_string_of(json_required(fields, "instructions")?, "instructions")?.to_owned();
    let gpu = match json_required(fields, "gpu")? {
        Json::Null => None,
        Json::Object(gpu_fields) => {
            let adapter = match json_field(gpu_fields, "adapter") {
                None | Some(Json::Null) => None,
                Some(value) => Some(json_string_of(value, "gpu.adapter")?.to_owned()),
            };
            let driver = match json_field(gpu_fields, "driver") {
                None | Some(Json::Null) => None,
                Some(value) => Some(json_string_of(value, "gpu.driver")?.to_owned()),
            };
            Some(GpuInfo { adapter, driver })
        }
        _ => bail!("pack.json: gpu is neither null nor an object"),
    };
    let items = match json_required(fields, "files")? {
        Json::Array(items) => items,
        _ => bail!("pack.json: files is not a list"),
    };
    let mut files = Vec::with_capacity(items.len());
    for item in items {
        let fields = json_object(item, "a files entry")?;
        let name = json_string_of(json_required(fields, "path")?, "path")?.to_owned();
        let size = json_number_of(json_required(fields, "size")?, "size")?;
        let hash = json_string_of(json_required(fields, "blake3")?, "blake3")?.to_owned();
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "pack.json: {name:?} does not have a BLAKE3 (64 hex digits)"
        );
        files.push(PackedFile {
            name,
            size,
            blake3: hash.to_ascii_lowercase(),
        });
    }
    ensure!(
        format == PACK_FORMAT,
        "not a warm-cache pack (pack.json names the format {format:?})"
    );
    ensure!(
        format_version == PACK_FORMAT_VERSION,
        "the pack's format version {format_version} is not supported by this build (it reads and writes \
         version {PACK_FORMAT_VERSION}); update victory, or make the pack with this version"
    );
    Ok(PackMeta {
        format,
        format_version,
        app_version,
        created_unix,
        gpu,
        instructions,
        files,
    })
}

fn json_field<'a>(fields: &'a [(String, Json)], name: &str) -> Option<&'a Json> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn json_required<'a>(fields: &'a [(String, Json)], name: &str) -> Result<&'a Json> {
    json_field(fields, name).with_context(|| format!("pack.json has no {name}"))
}

fn json_object<'a>(json: &'a Json, what: &str) -> Result<&'a [(String, Json)]> {
    match json {
        Json::Object(fields) => Ok(fields),
        _ => bail!("pack.json: {what} is not an object"),
    }
}

fn json_string_of<'a>(json: &'a Json, what: &str) -> Result<&'a str> {
    match json {
        Json::String(value) => Ok(value),
        _ => bail!("pack.json: {what} is not a string"),
    }
}

fn json_number_of(json: &Json, what: &str) -> Result<u64> {
    match json {
        Json::Number(value) => Ok(*value),
        _ => bail!("pack.json: {what} is not a whole number"),
    }
}

/// A JSON value, as much of one as `pack.json` uses.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(u64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

const MAX_JSON_DEPTH: usize = 16;

fn parse_json(text: &str) -> Result<Json> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = parser.value(0)?;
    parser.space();
    ensure!(
        parser.at == parser.bytes.len(),
        "pack.json: trailing data at byte {}",
        parser.at
    );
    Ok(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl JsonParser<'_> {
    fn space(&mut self) {
        while matches!(
            self.bytes.get(self.at).copied(),
            Some(b' ' | b'\t' | b'\n' | b'\r')
        ) {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json> {
        ensure!(depth <= MAX_JSON_DEPTH, "pack.json: nested too deeply");
        self.space();
        match self.bytes.get(self.at).copied() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'0'..=b'9') => self.number(),
            Some(other) => bail!("pack.json: unexpected {:?}", char::from(other)),
            None => bail!("pack.json ends early"),
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json> {
        ensure!(
            self.bytes[self.at..].starts_with(word.as_bytes()),
            "pack.json: bad {word} literal"
        );
        self.at += word.len();
        Ok(value)
    }

    fn number(&mut self) -> Result<Json> {
        let start = self.at;
        while self.bytes.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.at])
            .context("pack.json: a number is not UTF-8")?;
        Ok(Json::Number(
            text.parse().context("pack.json: a number is too large")?,
        ))
    }

    fn string(&mut self) -> Result<String> {
        self.at += 1; // the opening quote
        let mut out = String::new();
        loop {
            let start = self.at;
            while let Some(&byte) = self.bytes.get(self.at) {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    break;
                }
                self.at += 1;
            }
            out.push_str(
                std::str::from_utf8(&self.bytes[start..self.at])
                    .context("pack.json is not UTF-8")?,
            );
            match self.bytes.get(self.at).copied() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    out.push(self.escape()?);
                }
                Some(byte) => bail!("pack.json: control byte {byte:#04x} in a string"),
                None => bail!("pack.json: a string ends early"),
            }
        }
    }

    fn escape(&mut self) -> Result<char> {
        let Some(byte) = self.bytes.get(self.at).copied() else {
            bail!("pack.json: an escape ends early");
        };
        self.at += 1;
        match byte {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\u{8}'),
            b'f' => Ok('\u{c}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => {
                let hex = self
                    .bytes
                    .get(self.at..self.at + 4)
                    .context("pack.json: a \\u escape ends early")?;
                let text = std::str::from_utf8(hex).context("pack.json: a bad \\u escape")?;
                let code = u32::from_str_radix(text, 16).context("pack.json: a bad \\u escape")?;
                self.at += 4;
                char::from_u32(code).context("pack.json: a \\u escape is not a character")
            }
            other => bail!("pack.json: bad escape \\{}", char::from(other)),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json> {
        self.at += 1; // [
        let mut values = Vec::new();
        self.space();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Ok(Json::Array(values));
        }
        loop {
            values.push(self.value(depth + 1)?);
            self.space();
            match self.bytes.get(self.at).copied() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Array(values));
                }
                _ => bail!("pack.json: expected ',' or ']' in a list"),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json> {
        self.at += 1; // {
        let mut fields = Vec::new();
        self.space();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.space();
            ensure!(
                self.bytes.get(self.at) == Some(&b'"'),
                "pack.json: expected a key"
            );
            let key = self.string()?;
            self.space();
            ensure!(
                self.bytes.get(self.at) == Some(&b':'),
                "pack.json: expected ':'"
            );
            self.at += 1;
            let value = self.value(depth + 1)?;
            fields.push((key, value));
            self.space();
            match self.bytes.get(self.at).copied() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Object(fields));
                }
                _ => bail!("pack.json: expected ',' or '}}' in an object"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The GPU and driver a pack was made on
// ---------------------------------------------------------------------------

/// The adapter and user-mode driver version a pack was made on. Either is
/// `None` when it could not be asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GpuInfo {
    adapter: Option<String>,
    driver: Option<String>,
}

/// The GPU this process is running on, when it can be asked.
fn local_gpu() -> GpuInfo {
    #[cfg(windows)]
    {
        let adapter = victory_shader::emit::host::probe_preferred_adapter()
            .map(|adapter| adapter.name.trim().to_owned())
            .filter(|name| !name.is_empty());
        let driver =
            victory_shader::emit::host::probe_preferred_driver_version().map(driver_version_text);
        GpuInfo { adapter, driver }
    }
    #[cfg(not(windows))]
    {
        GpuInfo::default()
    }
}

/// `0x0020_0000_7d1d_0000` as Windows shows a driver version:
/// `32.0.32029.0` (the four 16-bit fields, most significant first).
fn driver_version_text(raw: u64) -> String {
    format!(
        "{}.{}.{}.{}",
        (raw >> 48) & 0xffff,
        (raw >> 32) & 0xffff,
        (raw >> 16) & 0xffff,
        raw & 0xffff
    )
}

/// Why a pack made on another GPU or driver would not be used here, or `None`
/// when the two agree (or either is unknown).
fn gpu_mismatch(pack: Option<&GpuInfo>, local: &GpuInfo) -> Option<String> {
    let pack = pack?;
    let mut differences = Vec::new();
    if let (Some(made), Some(here)) = (&pack.adapter, &local.adapter)
        && normalize_adapter(made) != normalize_adapter(here)
    {
        differences.push(format!(
            "the pack was made on {made:?}, this PC has {here:?}"
        ));
    }
    if let (Some(made), Some(here)) = (&pack.driver, &local.driver)
        && made != here
    {
        differences.push(format!(
            "the pack was made with driver {made}, this PC has {here}"
        ));
    }
    if differences.is_empty() {
        None
    } else {
        Some(format!(
            "this pack was made for another GPU or driver ({}), so its pipeline library would not be \
             used here",
            differences.join("; ")
        ))
    }
}

fn normalize_adapter(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The GPU a pack (or this PC) names, for the commands' output.
fn describe_gpu(gpu: Option<&GpuInfo>) -> String {
    match gpu {
        None => "not named by the pack".to_owned(),
        Some(gpu) => match (&gpu.adapter, &gpu.driver) {
            (None, None) => "not known (no GPU could be asked)".to_owned(),
            (adapter, driver) => {
                let mut parts = Vec::new();
                if let Some(adapter) = adapter {
                    parts.push(adapter.clone());
                }
                if let Some(driver) = driver {
                    parts.push(format!("driver {driver}"));
                }
                parts.join(", ")
            }
        },
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn bytes_human(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    match bytes {
        b if b >= GIB => format!("{:.1} GiB", b as f64 / GIB as f64),
        b if b >= MIB => format!("{:.1} MiB", b as f64 / MIB as f64),
        b if b >= KIB => format!("{:.1} KiB", b as f64 / KIB as f64),
        b => format!("{b} bytes"),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_zip::{extract_entry_bytes_with_limit, parse_zip_directory, zip_bytes};

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write_cache(dir: &Path, files: &[(&str, &[u8])]) {
        for (name, bytes) in files {
            let path = dir.join(relative_path(name));
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, bytes).unwrap();
        }
    }

    fn shader_entry_name() -> String {
        format!("shaders/ab/{}", "c".repeat(62))
    }

    /// A cache with every kind of warm file, plus two that a pack must not
    /// carry.
    fn sample_cache() -> tempfile::TempDir {
        let dir = temp();
        let shader_entry = shader_entry_name();
        let files: Vec<(&str, &[u8])> = vec![
            ("pipelines/known-pipelines.bin", b"known pipelines"),
            ("pipelines/known-shaders.bin", b"known shaders"),
            ("pipelines/warm-done.txt", b"fp key\n"),
            ("pipelines/warm-bad.txt", b""),
            ("pipelines/early-pipelines.txt", b"key\n"),
            ("pipelines/slow-pipelines.txt", b""),
            ("pipelines/static-samplers.txt", b"sampler\n"),
            (
                "pipelines/host-pipelines-1002-7550-002000007d1d0000-0.bin",
                b"library",
            ),
            (
                "pipelines/host-pipelines-1002-7550-002000007d1d0000-0.translator",
                b"translator",
            ),
            ("shaders/last-build.txt", b"build 12\n"),
            ("shaders/shaders-pack.bin", b"pack"),
            (shader_entry.as_str(), b"shader"),
            ("pipelines/unrelated.txt", b"not a cache file"),
            ("shaders/zz/nothex", b"not a shader entry"),
        ];
        write_cache(dir.path(), &files);
        dir
    }

    fn amd() -> GpuInfo {
        GpuInfo {
            adapter: Some("AMD Radeon RX 9070 XT".to_owned()),
            driver: Some("32.0.32029.0".to_owned()),
        }
    }

    fn nvidia() -> GpuInfo {
        GpuInfo {
            adapter: Some("NVIDIA GeForce RTX 4070".to_owned()),
            driver: Some("32.0.15.6636".to_owned()),
        }
    }

    /// Exports `cache` and returns the pack's folder, its path and the report.
    fn export_pack(
        cache: &Path,
        gpu: &GpuInfo,
        now: u64,
        limits: PackLimits,
    ) -> (tempfile::TempDir, PathBuf, ExportReport) {
        let dir = temp();
        let path = dir.path().join("warm.zip");
        let report = write_pack(&path, cache, gpu, limits, now).unwrap();
        (dir, path, report)
    }

    fn entries_of(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        parse_zip_directory(zip)
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry.name.to_owned(),
                    extract_entry_bytes_with_limit(zip, entry, 64 << 20).unwrap(),
                )
            })
            .collect()
    }

    fn sha(zip: &[u8]) -> Option<PackMeta> {
        let directory = parse_zip_directory(zip).ok()?;
        let entry = directory.iter().find(|entry| entry.name == PACK_JSON)?;
        let bytes = extract_entry_bytes_with_limit(zip, entry, MAX_JSON_BYTES).ok()?;
        parse_meta(std::str::from_utf8(&bytes).ok()?).ok()
    }

    /// Rewrites a pack with its `pack.json` replaced by `edited`'s text.
    fn with_pack_json(zip: &[u8], edited: &str) -> Vec<u8> {
        let mut entries = entries_of(zip);
        let at = entries
            .iter()
            .position(|(name, _)| name == PACK_JSON)
            .unwrap();
        entries[at].1 = edited.as_bytes().to_vec();
        zip_bytes(&entries)
    }

    #[test]
    fn a_pack_round_trips_from_one_cache_to_another() {
        let from = sample_cache();
        // (1000 unix: the pack names when it was made)
        let (_out, path, report) = export_pack(from.path(), &amd(), 1000, PackLimits::default());
        assert_eq!(report.files, 12, "every warm file, and only those");
        let zip = fs::read(&path).unwrap();
        let meta = sha(&zip).expect("pack.json parses");
        assert_eq!(meta.format, PACK_FORMAT);
        assert_eq!(meta.format_version, PACK_FORMAT_VERSION);
        assert_eq!(meta.created_unix, 1000);
        assert_eq!(meta.gpu, Some(amd()));
        assert_eq!(meta.app_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(meta.files.len(), 12);

        let to = temp();
        let imported = import_zip(&zip, to.path(), false, &amd(), 2000, PackLimits::default())
            .expect("import");
        assert_eq!(imported.files, 12);
        assert_eq!(imported.new_files, 12);
        assert_eq!(imported.replaced, 0);
        assert_eq!(imported.backup_suffix, None);
        assert_eq!(imported.pack_gpu, Some(amd()));
        assert_eq!(imported.gpu_warning, None);
        let cases: [(&str, &[u8]); 4] = [
            ("pipelines/known-pipelines.bin", b"known pipelines"),
            ("pipelines/warm-done.txt", b"fp key\n"),
            ("shaders/last-build.txt", b"build 12\n"),
            ("shaders/shaders-pack.bin", b"pack"),
        ];
        for (name, bytes) in cases {
            assert_eq!(
                fs::read(to.path().join(relative_path(name))).unwrap(),
                bytes
            );
        }
        assert!(
            to.path()
                .join(relative_path(&shader_entry_name()))
                .is_file()
        );
        // The pack's metadata is not a cache file, and neither are what the
        // cache had besides the warm files.
        assert!(!to.path().join(PACK_JSON).exists());
        assert!(
            !to.path()
                .join(relative_path("pipelines/unrelated.txt"))
                .exists()
        );
    }

    #[test]
    fn a_pack_whose_contents_do_not_match_its_hashes_is_refused() {
        let from = sample_cache();
        let (_out, path, _) = export_pack(from.path(), &amd(), 1000, PackLimits::default());
        let zip = fs::read(&path).unwrap();
        let mut entries = entries_of(&zip);
        let at = entries
            .iter()
            .position(|(name, _)| name == "shaders/last-build.txt")
            .unwrap();
        entries[at].1[0] ^= 0xff;
        let tampered = zip_bytes(&entries);

        let to = temp();
        write_cache(to.path(), &[("pipelines/warm-done.txt", b"keep me")]);
        let error = import_zip(
            &tampered,
            to.path(),
            false,
            &amd(),
            2000,
            PackLimits::default(),
        )
        .expect_err("a hash mismatch is refused");
        assert!(
            format!("{error:#}").contains("BLAKE3"),
            "the hash is named: {error:#}"
        );
        // All or nothing: the cache was not touched at all.
        assert_eq!(
            fs::read(to.path().join(relative_path("pipelines/warm-done.txt"))).unwrap(),
            b"keep me"
        );
        assert!(!to.path().join(relative_path("shaders")).exists());
        assert!(!has_staging(to.path()));
    }

    #[test]
    fn traversal_and_absolute_entries_are_refused() {
        let from = sample_cache();
        let (_out, path, _) = export_pack(from.path(), &amd(), 1000, PackLimits::default());
        let zip = fs::read(&path).unwrap();
        for bad in [
            "../evil.bin",
            "pipelines/../evil.bin",
            "/abs.bin",
            "C:\\evil.bin",
            "pipelines\\evil.bin",
            "pipelines/..",
            "pipelines/",
            "pipelines//x",
            "pipelines/not-a-cache-file",
        ] {
            let mut entries = entries_of(&zip);
            entries.push((bad.to_owned(), b"evil".to_vec()));
            let tampered = zip_bytes(&entries);
            let to = temp();
            let error = import_zip(
                &tampered,
                to.path(),
                false,
                &amd(),
                2000,
                PackLimits::default(),
            )
            .expect_err(bad);
            let message = format!("{error:#}");
            assert!(
                message.contains("relative")
                    || message.contains("absolute")
                    || message.contains("warm-cache")
                    || message.contains("ASCII"),
                "{bad}: {message}"
            );
            // Nothing was written into the cache.
            assert!(
                fs::read_dir(to.path()).unwrap().next().is_none(),
                "{bad}: wrote into the cache"
            );
            assert!(!has_staging(to.path()), "{bad}: left staging behind");
        }
    }

    #[test]
    fn an_unknown_format_version_is_refused_even_with_force() {
        let from = sample_cache();
        let (_out, path, _) = export_pack(from.path(), &amd(), 1000, PackLimits::default());
        let zip = fs::read(&path).unwrap();
        let mut meta = sha(&zip).expect("pack.json parses");
        meta.format_version = 99;
        let tampered = with_pack_json(&zip, &meta.to_json());
        for force in [false, true] {
            let to = temp();
            let error = import_zip(
                &tampered,
                to.path(),
                force,
                &amd(),
                2000,
                PackLimits::default(),
            )
            .expect_err("an unknown format version is refused");
            let message = format!("{error:#}");
            assert!(message.contains("format version 99"), "{message}");
            assert!(
                fs::read_dir(to.path()).unwrap().next().is_none(),
                "force imported an incompatible format"
            );
        }
    }

    #[test]
    fn another_gpu_or_driver_is_refused_unless_forced() {
        let from = sample_cache();
        let (_out, path, _) = export_pack(from.path(), &amd(), 1000, PackLimits::default());
        let zip = fs::read(&path).unwrap();

        let to = temp();
        let error = import_zip(
            &zip,
            to.path(),
            false,
            &nvidia(),
            2000,
            PackLimits::default(),
        )
        .expect_err("another GPU is refused");
        let message = format!("{error:#}");
        assert!(message.contains("another GPU or driver"), "{message}");
        assert!(message.contains("--force"), "{message}");
        assert!(fs::read_dir(to.path()).unwrap().next().is_none());

        // --force imports it, with a warning.
        let report = import_zip(
            &zip,
            to.path(),
            true,
            &nvidia(),
            2000,
            PackLimits::default(),
        )
        .expect("--force imports it");
        assert_eq!(report.files, 12);
        assert!(report.gpu_warning.is_some());

        // The same card with another driver is a mismatch too.
        let other_driver = GpuInfo {
            adapter: amd().adapter,
            driver: Some("32.0.32030.0".to_owned()),
        };
        let to = temp();
        let error = import_zip(
            &zip,
            to.path(),
            false,
            &other_driver,
            2000,
            PackLimits::default(),
        )
        .expect_err("another driver is refused");
        assert!(format!("{error:#}").contains("driver"));

        // A pack that names no GPU is imported as it is.
        let (_out, path, _) = export_pack(
            from.path(),
            &GpuInfo::default(),
            1000,
            PackLimits::default(),
        );
        let zip = fs::read(&path).unwrap();
        let to = temp();
        let report = import_zip(
            &zip,
            to.path(),
            false,
            &nvidia(),
            2000,
            PackLimits::default(),
        )
        .expect("a pack without a GPU is not refused");
        assert_eq!(report.gpu_warning, None);
    }

    #[test]
    fn the_files_a_pack_replaces_are_backed_up_before_the_swap() {
        let from = sample_cache();
        let (_out, path, _) = export_pack(from.path(), &amd(), 1000, PackLimits::default());
        let zip = fs::read(&path).unwrap();
        let to = temp();
        write_cache(
            to.path(),
            &[
                ("pipelines/warm-done.txt", b"old warm done"),
                ("pipelines/known-pipelines.bin", b"old known pipelines"),
            ],
        );
        let report = import_zip(&zip, to.path(), false, &amd(), 4242, PackLimits::default())
            .expect("import");
        assert_eq!(report.replaced, 2);
        assert_eq!(report.new_files, 10);
        assert_eq!(report.backup_suffix.as_deref(), Some(".bak-4242"));
        // The new files are in place, and the old ones are beside them.
        assert_eq!(
            fs::read(to.path().join(relative_path("pipelines/warm-done.txt"))).unwrap(),
            b"fp key\n"
        );
        assert_eq!(
            fs::read(to.path().join(format!(
                "{}.bak-4242",
                to.path().join(relative_path("pipelines/warm-done.txt")).display()
            )))
            .unwrap(),
            b"old warm done"
        );
        assert_eq!(
            fs::read(with_suffix(
                &to.path()
                    .join(relative_path("pipelines/known-pipelines.bin")),
                ".bak-4242"
            ))
            .unwrap(),
            b"old known pipelines"
        );
        assert!(!has_staging(to.path()));
    }

    #[test]
    fn an_empty_cache_exports_and_imports() {
        let empty = temp();
        let (_out, path, report) = export_pack(empty.path(), &amd(), 1000, PackLimits::default());
        assert_eq!(report.files, 0);
        assert_eq!(report.bytes, 0);
        let zip = fs::read(&path).unwrap();
        assert_eq!(entries_of(&zip).len(), 1, "only pack.json");
        let to = temp();
        let report = import_zip(&zip, to.path(), false, &amd(), 2000, PackLimits::default())
            .expect("an empty pack imports");
        assert_eq!(report.files, 0);
        assert_eq!(report.new_files, 0);
        assert!(fs::read_dir(to.path()).unwrap().next().is_none());

        // A cache folder that does not exist yet is an empty cache too.
        let missing = temp().path().join("never-made");
        let (_out, _path, report) = export_pack(&missing, &amd(), 1000, PackLimits::default());
        assert_eq!(report.files, 0);
    }

    #[test]
    fn a_pack_carries_only_what_fits_under_its_caps() {
        let cache = temp();
        write_cache(
            cache.path(),
            &[
                ("pipelines/early-pipelines.txt", b"0123456789"),
                ("pipelines/known-pipelines.bin", b"0123456789"),
                ("pipelines/known-shaders.bin", &[b'x'; 40]),
                ("pipelines/warm-bad.txt", b"0123456789"),
                ("pipelines/warm-done.txt", b"0123456789"),
            ],
        );
        let limits = PackLimits { file: 20, pack: 30 };
        let (_out, path, report) = export_pack(cache.path(), &amd(), 1000, limits);
        assert_eq!(report.files, 3);
        assert_eq!(
            report.skipped_large, 1,
            "the 40-byte file is over the file cap"
        );
        assert_eq!(
            report.skipped_no_room, 1,
            "the fourth 10-byte file is over the pack cap"
        );
        let zip = fs::read(&path).unwrap();
        assert_eq!(entries_of(&zip).len(), 4, "three files and pack.json");

        // The import side enforces the same caps: a pack whose files are
        // larger than the importer allows is refused whole.
        let to = temp();
        let error = import_zip(
            &zip,
            to.path(),
            false,
            &amd(),
            2000,
            PackLimits {
                file: 5,
                pack: 1000,
            },
        )
        .expect_err("a file over the limit is refused");
        assert!(format!("{error:#}").contains("file limit"), "{error:#}");
        assert!(fs::read_dir(to.path()).unwrap().next().is_none());
    }

    #[test]
    fn only_warm_cache_files_are_in_the_set() {
        for good in [
            "pipelines/known-pipelines.bin",
            "pipelines/known-shaders.bin",
            "pipelines/warm-done.txt",
            "pipelines/warm-bad.txt",
            "pipelines/early-pipelines.txt",
            "pipelines/slow-pipelines.txt",
            "pipelines/static-samplers.txt",
            "pipelines/host-pipelines.bin",
            "pipelines/host-pipelines.next",
            "pipelines/host-pipelines.translator",
            "pipelines/host-pipelines-unknown.bin",
            "pipelines/host-pipelines-1002-7550-002000007d1d0000-0.bin",
            "pipelines/host-pipelines-1002-7550-002000007d1d0000-0-delta.bin",
            "pipelines/host-pipelines-1002-7550-002000007d1d0000-0.translator",
            "shaders/last-build.txt",
            "shaders/shaders-pack.bin",
        ] {
            assert!(is_known_cache_file(good), "{good}");
        }
        for bad in [
            "pack.json",
            "pipelines/README.md",
            "pipelines/host-pipelines.tmp",
            "pipelines/host-pipelines-1002/x.bin",
            "shaders/ab/short",
            "shaders/ab/CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC",
            "shaders/abc/cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "images/x.bin",
        ] {
            assert!(!is_known_cache_file(bad), "{bad}");
        }
        assert!(validate_cache_path("pipelines/known-pipelines.bin").is_ok());
        assert!(
            validate_cache_path(
                "shaders/ab/cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
            )
            .is_ok()
        );
        for bad in [
            "../x",
            "pipelines/../x",
            "/x",
            "C:/x",
            "pipelines\\x",
            "",
            ".",
            "pipelines/.",
        ] {
            assert!(validate_cache_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_driver_version_is_shown_as_windows_does() {
        // (the values the pipeline library's file-name tests use)
        assert_eq!(driver_version_text(0x0020_0000_7d1d_0000), "32.0.32029.0");
        assert_eq!(driver_version_text(0x0020_0000_000f_19ec), "32.0.15.6636");
        assert_eq!(driver_version_text(0), "0.0.0.0");
    }

    #[test]
    fn pack_json_reads_back_what_was_written() {
        let meta = PackMeta {
            format: PACK_FORMAT.to_owned(),
            format_version: PACK_FORMAT_VERSION,
            app_version: "0.9.0".to_owned(),
            created_unix: 123,
            gpu: Some(amd()),
            instructions: INSTRUCTIONS.to_owned(),
            files: vec![PackedFile {
                name: "pipelines/known-pipelines.bin".to_owned(),
                size: 3,
                blake3: "a".repeat(64),
            }],
        };
        assert_eq!(parse_meta(&meta.to_json()).unwrap(), meta);
        // A quoted adapter name survives it too.
        let mut quoted = meta.clone();
        quoted.gpu = Some(GpuInfo {
            adapter: Some("GPU \"quoted\"\nname".to_owned()),
            driver: None,
        });
        assert_eq!(parse_meta(&quoted.to_json()).unwrap(), quoted);
        // (`parse_meta` refuses another format, too.)
        let not_ours = meta.to_json().replace(PACK_FORMAT, "something-else");
        assert!(parse_meta(&not_ours).is_err());
    }

    /// Whether a staging folder was left inside `cache`.
    fn has_staging(cache: &Path) -> bool {
        fs::read_dir(cache).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".pack-staging-")
            })
        })
    }
}
