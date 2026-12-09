//! Compiled host pipelines kept on disk, and the title pipelines worth
//! starting early (decision 0007, "Pipeline cache").
//!
//! 1. Every host pipeline goes into the host's pipeline library, named by
//!    a hash of all that its host description holds (the translated
//!    shaders' code, which changes when a translation does, our root
//!    signature, the graphics state). The library is saved under the cache
//!    folder, one file for each adapter and driver: its name holds the
//!    adapter's vendor and device, the driver's version and the adapter's
//!    place in DXGI's enumeration, so a machine with two adapters keeps a
//!    library for each and a driver update starts a new one
//!    (`VICTORY_LIBRARY_PER_ADAPTER=0`: the one shared file of earlier
//!    versions). A library of another key is never read; the host refuses a
//!    library of another adapter or driver, and an entry whose description
//!    differs, so neither is ever used.
//! 2. The title pipelines a run drew or dispatched with are listed by a key
//!    known when the title creates them (their shader containers and
//!    graphics state); the next run hands those to the workers at
//!    creation, during loading.
//!
//! Library calls overlap: the host documents the library as safe to use
//! from several threads ("The pipeline library is thread-safe to use, and
//! will internally synchronize as necessary", `CreatePipelineLibrary`,
//! Thread Safety), with one exception kept here: two loads of the same
//! pipeline are made one after the other ([`same_name`]). Under one lock of
//! ours for every call, the eight workers made pipelines one at a time:
//! 87 to 96 of 110 looks at each worker found it waiting for that lock
//! (run 49), and an earlier run's 2,300 pipelines, all in the library, were
//! still being loaded 46 s into the opening cutscene.
//! `VICTORY_LIBRARY_LOCK=1`: one call at a time, as before.
//!
//! The library belongs to one translator build. Its entries are named by the
//! code the translator produced, so after a change of the translator (its
//! version, or a switch that changes the translation) none of them can be
//! found again, while every load from the stale library still costs the
//! driver work: stale libraries can stretch preloads to ~80 minutes against
//! ~10 from empty (MiniVI's measurement). Beside each library file the
//! translator's [`crate::shader_cache`] build key is kept
//! ([`translator_name`]), written with every replacement; a library whose key
//! differs (or that predates the key file) is not loaded: an empty library is
//! started, and its first save replaces the stale one. The legacy shared
//! library an adapter-keyed one is migrated from is checked the same way
//! ([`loads_legacy`]), so a stale migration source is not loaded either.
//! `VICTORY_LIBRARY_KEEP_OLD=1` loads it anyway, as before.
//! Ported from MiniVI PR #421 (GPL-3.0), which took it from
//! `TrustNo1/Darner` commit `34b0ba7` (#188, GPL-3.0).
//!
//! The library's file is mapped, not read into memory ([`Blob`]): the host
//! keeps pointing into the bytes it was made from for as long as it lives,
//! and read into a buffer they were 1,352 MB of the process's own memory
//! for the whole run (run 60), all of it in physical memory. Mapped, the
//! pages are the file's: only those the host reads are in memory, and the
//! system can drop them without writing them anywhere. A save writes the
//! new library through a mapping of the new file in the same way (a buffer
//! of the library's size was made, filled and written out at each save).
//! `VICTORY_LIBRARY_MAP=0`: read and written through buffers, as before.
//!
//! The mapped file's handle stays open for as long as the mapping lives
//! ([`holds`]). A save renames the new library over the file this run has
//! mapped, and with the handle closed Windows then gives up the old file's
//! contents: every page of the mapping that is not in memory at that
//! moment, or leaves memory later (the trim below, or Windows taking pages
//! back), reads as zeros from then on. The host's library reads such pages
//! as stored pipelines; the driver, handed a pipeline of zeros, removes the
//! device with DXGI_ERROR_DRIVER_INTERNAL_ERROR (runs 72, 73 and 82, each
//! within 5 ms of the first library call after a save and a trim; and the
//! library run 77 saved from such pages was refused by run 78). Measured
//! with a 64 MB file written past the system's cache, mapped and replaced:
//! 16,352 of 16,384 pages read zeros with the handle closed, none with it
//! open (the test below). `VICTORY_LIBRARY_HANDLE=0`: closed, as before.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock};

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIFactory4};
use windows::core::{HSTRING, Interface, PCWSTR};

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keeps the pipeline library and the early list in `dir` from now on.
pub fn use_pipeline_cache(dir: PathBuf) {
    super::samplers::use_folder(dir.clone());
    let _ = DIR.set(dir);
}

/// The folder the library is kept in.
pub(super) fn folder() -> Option<PathBuf> {
    DIR.get().cloned()
}

/// Host pipelines created, loaded from the library, and title pipelines
/// started at creation, since the start.
pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static LOADED: AtomicU64 = AtomicU64::new(0);
pub(crate) static EARLY: AtomicU64 = AtomicU64::new(0);
/// Title pipelines the early list names (once it is read: the overlay's
/// startup card counts [`EARLY`] against it).
pub(crate) static EARLY_LISTED: AtomicU64 = AtomicU64::new(0);
/// For the memory lines: the bytes of the library's file, kept in memory
/// while the library lives, and the bytes the last save wrote (a buffer of
/// that size is made, filled and written every time pipelines were added,
/// at most every 20 s).
pub(crate) static BLOB: AtomicU64 = AtomicU64::new(0);
pub(crate) static SAVED: AtomicU64 = AtomicU64::new(0);

/// Where host pipelines came from, told apart by how long they took: the
/// library on AMD's driver (RX 9070 XT, 32.0.32029) holds no compiled code,
/// only what names it in the driver's own disk cache (964 bytes for a
/// pipeline whose compile took 790 ms; `GetCachedBlob` gives the same 954
/// bytes). A load from it is quick when the driver's cache still has the
/// code, and when it has not the driver compiles the pipeline again inside
/// the load, which then succeeds (790 ms, measured with a library made by
/// an executable of another name, whose cache the driver keeps apart).
/// So a load or a creation under [`cached_ms`] came from the driver's
/// cache, a longer one was compiled.
pub(crate) const FROM_LIBRARY: usize = 0;
pub(crate) const LIBRARY_COMPILED: usize = 1;
pub(crate) const DRIVER_CACHE: usize = 2;
pub(crate) const FRESH: usize = 3;
/// For each of the above: pipelines, microseconds in all, the longest.
pub(crate) static PATHS: [[AtomicU64; 3]; 4] = [const { [const { AtomicU64::new(0) }; 3] }; 4];

/// The time under which a load or a creation is taken for one that found
/// the compiled code in the driver's cache (`VICTORY_PIPELINE_CACHED_MS`,
/// 100). Pipelines found there took 0.5 to 15 ms (a few up to 140), those
/// compiled 200 ms to 19 s; the first pipeline of a process takes some
/// 400 ms either way (the driver opening its cache).
fn cached_ms() -> f64 {
    static MS: OnceLock<f64> = OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("VICTORY_PIPELINE_CACHED_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(100.0)
    })
}

/// A pipeline came by `path` (if quick) or `slow_path` in `took`.
fn note_path(path: usize, slow_path: usize, took: std::time::Duration) {
    let path = if took.as_secs_f64() * 1e3 >= cached_ms() { slow_path } else { path };
    let us = took.as_micros() as u64;
    PATHS[path][0].fetch_add(1, Ordering::Relaxed);
    PATHS[path][1].fetch_add(us, Ordering::Relaxed);
    PATHS[path][2].fetch_max(us, Ordering::Relaxed);
}

/// The counts of [`PATHS`] in words, for the log.
pub(crate) fn paths_line() -> String {
    let get = |path: usize| PATHS[path].each_ref().map(|v| v.load(Ordering::Relaxed));
    let part = |path: usize, what: &str| {
        let [n, us, max] = get(path);
        format!(
            "{n} {what} ({:.1} ms each, {:.1} s in all, the longest {:.0} ms)",
            us as f64 / 1e3 / n.max(1) as f64,
            us as f64 / 1e6,
            max as f64 / 1e3
        )
    };
    format!(
        "host pipelines since the start, by where their code came from (told apart by time, VICTORY_PIPELINE_CACHED_MS={}): {}; {}; {}; {}",
        cached_ms(),
        part(FROM_LIBRARY, "loaded from our library with the driver's cache holding their code"),
        part(LIBRARY_COMPILED, "loaded from our library but compiled again by the driver (its cache had lost them)"),
        part(DRIVER_CACHE, "created from the driver's cache (not in our library)"),
        part(FRESH, "compiled fresh"),
    )
}

/// Whether the library's file is mapped ([`Blob`]) and saved through a
/// mapping. On by default; `VICTORY_LIBRARY_MAP=0` uses buffers, as before.
fn mapped() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_MAP").is_none_or(|v| v != "0"))
}

/// Whether the mapped library file's handle is kept open while it is
/// mapped (see the module's notes: without it a save in the same run turns
/// the mapping's pages into zeros as they leave memory). On by default;
/// `VICTORY_LIBRARY_HANDLE=0` closes it after mapping, as before.
fn holds() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_HANDLE").is_none_or(|v| v != "0"))
}

/// A whole file mapped into memory: read-only (the library's file) or
/// writable (the file a save fills). Unmapped when dropped.
struct Mapped {
    at: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    /// The file, for a mapping made by [`Mapped::open`] ([`holds`]): open
    /// until after the view is unmapped, so that the file a rename took
    /// the name from keeps its contents for the view.
    _file: Option<std::fs::File>,
}

impl Mapped {
    /// Maps `file` (`len` bytes, not zero) for reading, or for reading and
    /// writing.
    fn map(file: &std::fs::File, len: usize, write: bool) -> Option<Mapped> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, PAGE_READONLY, PAGE_READWRITE,
        };
        if len == 0 {
            return None;
        }
        // SAFETY: a file we hold open; the view keeps the file's pages
        // after the mapping object and the file are closed.
        let at = unsafe {
            let mapping = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                if write { PAGE_READWRITE } else { PAGE_READONLY },
                0,
                0,
                std::ptr::null(),
            );
            if mapping.is_null() {
                return None;
            }
            let at = MapViewOfFile(mapping, if write { FILE_MAP_WRITE } else { FILE_MAP_READ }, 0, 0, 0);
            CloseHandle(mapping);
            at
        };
        (!at.Value.is_null()).then_some(Mapped { at, len, _file: None })
    }

    /// The file at `path`, mapped for reading; `None` if it is not there,
    /// is empty or cannot be mapped.
    fn open(path: &std::path::Path) -> Option<Mapped> {
        Mapped::open_holding(path, holds())
    }

    /// As [`Mapped::open`]; `hold` says whether the file stays open with
    /// the mapping.
    fn open_holding(path: &std::path::Path, hold: bool) -> Option<Mapped> {
        // Opened as the standard library opens a file to read: others may
        // read, write, rename and delete it meanwhile, so a save still
        // renames the new library over this one.
        let file = std::fs::File::open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        let mut mapped = Mapped::map(&file, len, false)?;
        if hold {
            mapped._file = Some(file);
        }
        Some(mapped)
    }

    /// A new file of `len` bytes at `path` (replacing what is there),
    /// mapped for writing.
    fn create(path: &std::path::Path, len: usize) -> Option<Mapped> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .ok()?;
        file.set_len(len as u64).ok()?;
        Mapped::map(&file, len, true)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the view holds `len` readable bytes until dropped.
        unsafe { std::slice::from_raw_parts(self.at.Value.cast(), self.len) }
    }

    /// Only for a view made by [`Mapped::create`].
    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: a writable view of `len` bytes, ours alone.
        unsafe { std::slice::from_raw_parts_mut(self.at.Value.cast(), self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: our view.
        unsafe { windows_sys::Win32::System::Memory::UnmapViewOfFile(self.at) };
    }
}

/// The bytes a library is made from: the host reads them for as long as
/// the library lives, so they are kept beside it.
enum Blob {
    /// No file (an empty library).
    None,
    /// The file read into memory (`VICTORY_LIBRARY_MAP=0`, tests, or a file
    /// that could not be mapped).
    Held(Vec<u8>),
    /// The file itself, mapped.
    Mapped(Mapped),
}

/// Whether a persisted host pipeline library blob was loaded at startup.
pub(crate) fn has_loaded_blob() -> bool {
    BLOB.load(Ordering::Relaxed) > 0
}

/// What a host pipeline library is made for: the adapter and the driver that
/// made its pipelines. A library is only ever read under its own key, so one
/// of another adapter or another driver is not loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AdapterKey {
    /// The adapter's PCI vendor and device (`DXGI_ADAPTER_DESC1`).
    vendor: u32,
    device: u32,
    /// The user-mode driver's version, as [`crate::host::Host::driver`] gives
    /// it (0: not known). A driver update makes a new key, so the pipelines
    /// it compiled are not read as if it had not happened.
    driver: u64,
    /// The adapter's place in DXGI's enumeration of the machine's adapters
    /// (`None`: not known): the same from one run to the next for a machine's
    /// adapters, and it tells two cards of one model apart. (The adapter's
    /// LUID would do the same, but Windows promises it only for one session:
    /// a key made of it would not find the last run's library after a
    /// reboot.)
    index: Option<u32>,
}

/// Whether host pipeline libraries are keyed per adapter and driver. On by
/// default; `VICTORY_LIBRARY_PER_ADAPTER=0` reads and writes the one shared
/// library file of earlier versions instead.
fn per_adapter() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| per_adapter_from(std::env::var("VICTORY_LIBRARY_PER_ADAPTER").ok().as_deref()))
}

/// [`per_adapter`]'s rule, for its test.
fn per_adapter_from(value: Option<&str>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// The `(library, next)` filenames for `key` in the pipeline cache
/// directory: one name per adapter and driver, so two adapters (an
/// integrated one and a discrete one, two cards) keep a library each instead
/// of replacing the other's file. With `per_adapter` off
/// (`VICTORY_LIBRARY_PER_ADAPTER=0`), the shared names of earlier versions,
/// which every adapter uses.
fn library_names(per_adapter: bool, key: Option<&AdapterKey>) -> (String, String) {
    if !per_adapter {
        return (LIBRARY_FILE.to_owned(), NEXT_FILE.to_owned());
    }
    let Some(key) = key else {
        // No adapter to ask: a library of its own, never the shared one,
        // which may be another adapter's.
        return ("host-pipelines-unknown.bin".to_owned(), "host-pipelines-unknown.next".to_owned());
    };
    let stem = match key.index {
        Some(index) => format!("host-pipelines-{:04x}-{:04x}-{:016x}-{index}", key.vendor, key.device, key.driver),
        None => format!("host-pipelines-{:04x}-{:04x}-{:016x}", key.vendor, key.device, key.driver),
    };
    (format!("{stem}.bin"), format!("{stem}.next"))
}

/// The key of the adapter the host device is on: vendor, device, the driver's
/// version and the adapter's place in DXGI's enumeration.
fn current_adapter_key() -> Option<AdapterKey> {
    let host = crate::host::host()?;
    let adapter = host.adapter.as_ref()?;
    // SAFETY: plain read-only DXGI adapter descriptor query.
    let desc = unsafe { adapter.GetDesc1() }.ok()?;
    Some(AdapterKey {
        vendor: desc.VendorId,
        device: desc.DeviceId,
        driver: host.driver() as u64,
        index: adapter_index(desc.VendorId, desc.DeviceId, &desc.AdapterLuid),
    })
}

/// The adapter's place in DXGI's enumeration of the machine's adapters
/// (`EnumAdapters1`), matched by LUID — returned only when more than one
/// adapter on the machine shares `(vendor, device)`. Single-card and hybrid
/// (iGPU + dGPU) setups therefore avoid invalidating their 1 GB pipeline
/// library if an external display or MUX switch reorders `EnumAdapters1`.
fn adapter_index(vendor: u32, device: u32, luid: &LUID) -> Option<u32> {
    // SAFETY: plain read-only DXGI enumeration queries.
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.ok()?;
    let mut found = None;
    let mut same_model = 0u32;
    for index in 0u32.. {
        // SAFETY: plain read-only DXGI enumeration query.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else { break };
        // SAFETY: plain query.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if desc.VendorId == vendor && desc.DeviceId == device {
            same_model += 1;
        }
        if desc.AdapterLuid.LowPart == luid.LowPart && desc.AdapterLuid.HighPart == luid.HighPart {
            found = Some(index);
        }
    }
    (same_model > 1).then_some(found).flatten()
}

fn active_names() -> &'static (String, String) {
    static NAMES: OnceLock<(String, String)> = OnceLock::new();
    NAMES.get_or_init(|| library_names(per_adapter(), current_adapter_key().as_ref()))
}

/// Whether a per-adapter run must leave the shared library of earlier
/// versions unread: it is there, this adapter has no library (nor pending
/// `.next`) yet, and the shared one may be another adapter's or another
/// driver's (the one line the log gets about it). `VICTORY_LIBRARY_PER_ADAPTER=0`
/// reads it, as before.
fn shared_ignored(per_adapter: bool, dir: &std::path::Path, file_name: &str, next_name: &str) -> bool {
    per_adapter
        && file_name != LIBRARY_FILE
        && !dir.join(file_name).exists()
        && !dir.join(next_name).exists()
        && dir.join(LIBRARY_FILE).exists()
}

/// Removes superseded `host-pipelines-<vendor>-<device>-<old_driver>*` files
/// from older driver versions of the same adapter so driver updates do not
/// accumulate multi-GB dead caches in `dir`. Never touches other adapters or
/// the current driver's files.
fn prune_older_drivers(dir: &std::path::Path, key: &AdapterKey) -> usize {
    if key.driver == 0 {
        return 0;
    }
    let model_prefix = format!("host-pipelines-{:04x}-{:04x}-", key.vendor, key.device);
    let current_driver = format!("{:016x}", key.driver);
    let mut removed = 0usize;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(&model_prefix) else { continue };
        if rest.len() < 16 || !rest.as_bytes()[..16].iter().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if rest[..16].eq_ignore_ascii_case(&current_driver) {
            continue;
        }
        let is_lib_artifact = name.ends_with(".bin")
            || name.ends_with(".next")
            || name.ends_with(".tmp")
            || name.ends_with(".translator");
        if is_lib_artifact && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// The file beside the library file `file` naming the translator build that
/// wrote it (`host-pipelines.bin` -> `host-pipelines.translator`).
fn translator_name(file: &str) -> String {
    format!("{}.translator", file.strip_suffix(".bin").unwrap_or(file))
}

/// The build key of the translator now ([`crate::shader_cache`]'s translation
/// key: its version or sources, the switches that pick the form of a program,
/// and what the host can do). The host is probed first, as the shader cache
/// does; `library()` has the host made already.
fn translator_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(crate::shader_cache::translation_hex).as_str()
}

/// `VICTORY_LIBRARY_KEEP_OLD=1`: load a library another translator wrote, as
/// before this guard (its entries are still never found; only the load cost
/// comes back).
fn keep_old() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_KEEP_OLD").is_some_and(|v| v == "1"))
}

/// Whether the library `(file, next)` in `dir` was written by another build's
/// translator (or by a build before the translator file). A library with no
/// file at all is nobody's, so not another build's.
fn made_by_another_build_with(
    dir: &std::path::Path,
    keep_old: bool,
    ours: &str,
    file: &str,
    next: &str,
) -> bool {
    if keep_old {
        return false;
    }
    let pending = dir.join(next);
    if !dir.join(file).exists() && !pending.exists() {
        return false;
    }
    let theirs = std::fs::read_to_string(dir.join(translator_name(file))).unwrap_or_default();
    theirs.trim() != ours.trim()
}

/// The library in `dir` to load: [`Blob::of_names`], unless another build's
/// translator wrote it, in which case an empty one is started (with a log line,
/// once per library file) and the first save replaces the stale one.
fn blob_to_load(dir: &std::path::Path, file: &str, next: &str) -> Blob {
    blob_to_load_with(dir, keep_old(), translator_id(), file, next)
}

/// [`blob_to_load`], with the environment and the translator named (for the
/// tests).
fn blob_to_load_with(
    dir: &std::path::Path,
    keep_old: bool,
    ours: &str,
    file: &str,
    next: &str,
) -> Blob {
    if made_by_another_build_with(dir, keep_old, ours, file, next) {
        tracing::info!(
            path = %dir.display(),
            file,
            "host pipeline library made by another build's translator: starting an empty one \
             (VICTORY_LIBRARY_KEEP_OLD=1 keeps it)"
        );
        return Blob::None;
    }
    Blob::of_names(dir, file, next)
}

impl Blob {
    /// The library file in `dir`: a library a save left beside it
    /// ([`NEXT_FILE`]) takes its place first.
    #[cfg(test)]
    fn of(dir: &std::path::Path) -> Blob {
        Self::of_names(dir, LIBRARY_FILE, NEXT_FILE)
    }

    /// The library `(file, next)` in `dir`: `next` takes `file`'s place
    /// first. Only these names are looked at: a library of another adapter,
    /// driver or the shared file of earlier versions is not read.
    fn of_names(dir: &std::path::Path, file_name: &str, next_name: &str) -> Blob {
        let path = dir.join(file_name);
        let next = dir.join(next_name);
        if next.exists() && std::fs::rename(&next, &path).is_err() {
            tracing::warn!("the host pipeline library saved last could not take the old one's place");
        }
        if mapped()
            && let Some(file) = Mapped::open(&path)
        {
            return Blob::Mapped(file);
        }
        match std::fs::read(&path) {
            Ok(bytes) if !bytes.is_empty() => Blob::Held(bytes),
            _ => Blob::None,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Blob::None => &[],
            Blob::Held(bytes) => bytes,
            Blob::Mapped(file) => file.bytes(),
        }
    }
}

/// The mapped library file's view (address, bytes; 0: not mapped), when a
/// pipeline was last loaded from the library (`crate::host::now_ms`), and
/// whether the view's pages were let go since ([`trim`]).
static VIEW: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];
static LOADED_AT: AtomicU64 = AtomicU64::new(0);
static TRIMMED: AtomicBool = AtomicBool::new(false);
/// The bytes of the view let go so far, for the memory line.
pub(crate) static TRIMMED_BYTES: AtomicU64 = AtomicU64::new(0);
/// When the view's pages were last let go (`crate::host::now_ms`), and how
/// often and when a save of this run last renamed a new library over the
/// mapped file: for [`removal_note`].
static TRIMMED_AT: AtomicU64 = AtomicU64::new(0);
static REPLACED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The library calls running now: thread, what (load, make, store,
/// serialise), the pipeline, and since when (`crate::host::now_us`).
static CALLS: Mutex<Vec<(u32, &'static str, String, u64)>> = Mutex::new(Vec::new());

/// The library call (`load`, `make`, `store`) thread `thread` is in, if the
/// list can be had without waiting (for a fault handler).
pub(crate) fn call_of(thread: u32) -> Option<&'static str> {
    let calls = CALLS.try_lock().ok()?;
    calls.iter().rev().find(|c| c.0 == thread).map(|c| c.1)
}

thread_local! {
    /// The pipeline this thread is making (its shaders), for [`CALLS`].
    static LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Whether the pipeline this thread is making under `VICTORY_NVIDIA` has
    /// unprimed static samplers and must skip the pipeline library for this run.
    static SKIP_STATIC_SAMPLERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Primed static sampler table indices baked into the NVIDIA library key.
    static SAMPLER_PLACES: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Whether the last [`pipeline`] call on this thread loaded from or stored
    /// into the disk-backed `ID3D12PipelineLibrary`, so the caller knows a
    /// pre-warmed PSO can be released and reloaded cheaply if not yet drawn.
    static LAST_BACKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Resets and returns whether the last [`pipeline`] call on this thread is
/// backed by the host `ID3D12PipelineLibrary` (loaded from it or stored in it).
pub(super) fn take_last_backed() -> bool {
    LAST_BACKED.replace(false)
}

fn static_sampler_policy(
    nvidia_mode: bool,
    samplers: bool,
    places: Option<&[u32]>,
    kept_override: Option<bool>,
) -> (bool, String) {
    if !nvidia_mode || !samplers {
        return (false, String::new());
    }
    let kept = kept_override.unwrap_or(places.is_some());
    let text = match places.filter(|_| kept) {
        Some(places) => format!("static samplers at {places:?}"),
        None => String::new(),
    };
    (!kept, text)
}

fn static_samplers_kept() -> Option<bool> {
    static ON: OnceLock<Option<bool>> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_LIBRARY_STATIC_SAMPLERS").ok().map(|v| v.trim() == "1")
    })
}

/// Guards a pipeline creation on the current thread with its static sampler
/// priming state under `VICTORY_NVIDIA`. When `VICTORY_NVIDIA` is off, this is
/// a no-op so non-NVIDIA library names and caching stay untouched.
pub(crate) fn with_static_samplers(samplers: bool, places: Option<&[u32]>) -> StaticSamplers {
    let (skip, text) = static_sampler_policy(
        victory_shader::emit::nvidia_mode(),
        samplers,
        places,
        static_samplers_kept(),
    );
    StaticSamplers(SKIP_STATIC_SAMPLERS.replace(skip), SAMPLER_PLACES.replace(text))
}

pub(crate) struct StaticSamplers(bool, String);

impl Drop for StaticSamplers {
    fn drop(&mut self) {
        SKIP_STATIC_SAMPLERS.set(self.0);
        SAMPLER_PLACES.replace(std::mem::take(&mut self.1));
    }
}

/// Names the pipeline this thread makes next.
pub(crate) fn label(text: String) {
    LABEL.with(|l| *l.borrow_mut() = text);
}

/// A library call of this thread, listed in [`CALLS`] until dropped.
struct Call(u32, u64);

fn call(what: &'static str, name: &str) -> Call {
    let (thread, since) = (crate::host::thread_id(), crate::host::now_us());
    let label = LABEL.with(|l| l.borrow().clone());
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread, what, format!("{name} {label}"), since));
    Call(thread, since)
}

impl Drop for Call {
    fn drop(&mut self) {
        CALLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| (c.0, c.3) != (self.0, self.1));
    }
}

/// For the report when the host device is removed: the library calls
/// running at that moment, whether this run replaced the mapped file and
/// let its pages go, and how many pages of the mapping read as zeros now.
/// A library holds no page of zeros (the 259 MB one of run 83 has no run of
/// 2,048 zero bytes): each such page is one whose contents were lost (see
/// the module's notes), and a pipeline stored there is what the driver was
/// handed.
pub(crate) fn removal_note() -> String {
    use std::fmt::Write;
    let now = crate::host::now_us();
    let mut text = String::from("pipeline library: ");
    {
        let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        if calls.is_empty() {
            text.push_str("no call running");
        }
        for (i, (thread, what, name, since)) in calls.iter().enumerate() {
            let _ = write!(
                text,
                "{}{what} of {name} running for {:.1} ms on thread {thread}",
                if i == 0 { "" } else { ", " },
                now.saturating_sub(*since) as f64 / 1000.0
            );
        }
    }
    let (at, len) = (VIEW[0].load(Ordering::Relaxed), VIEW[1].load(Ordering::Relaxed));
    if at == 0 {
        text.push_str("; its file is not mapped");
        return text;
    }
    let ago = |ms: u64| crate::host::now_ms().saturating_sub(ms) as f64 / 1000.0;
    let _ = write!(
        text,
        "; its file is mapped ({len} bytes), the handle {}",
        if holds() { "kept open" } else { "closed (VICTORY_LIBRARY_HANDLE=0)" }
    );
    match REPLACED[0].load(Ordering::Relaxed) {
        0 => text.push_str("; this run has not replaced the file"),
        n => {
            let _ = write!(
                text,
                "; this run replaced the file under the mapping {n} times, last {:.1} s ago",
                ago(REPLACED[1].load(Ordering::Relaxed))
            );
        }
    }
    if TRIMMED_BYTES.load(Ordering::Relaxed) > 0 {
        let _ = write!(text, "; its pages were last let go {:.1} s ago", ago(TRIMMED_AT.load(Ordering::Relaxed)));
    }
    // Within two seconds: pages not in memory come from the disk.
    let started = std::time::Instant::now();
    // SAFETY: the view lives as long as the library, which is never dropped.
    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, len) };
    let (mut zero, mut looked, mut first) = (0u64, 0u64, None);
    for (n, page) in bytes.chunks(4096).enumerate() {
        if n % 4096 == 0 && started.elapsed() > std::time::Duration::from_secs(2) {
            break;
        }
        looked += 1;
        if page.iter().all(|&b| b == 0) {
            zero += 1;
            if first.is_none() {
                first = Some(n);
            }
        }
    }
    let _ = write!(text, "; {zero} of the {looked} pages looked at read as zeros now");
    if let Some(first) = first {
        let _ = write!(text, " (the first is page {first}): the library's contents were lost there");
    }
    text
}

/// Lets the mapped library file's pages go from the process's memory once
/// no pipeline has been loaded for ten seconds. The host reads nearly the
/// whole file while the early pipelines load (run 65: all 1,490 MB of it
/// were in the process's memory a minute in, and 1,300 MB still at the
/// end, on a PC with 2 GB free); after that it reads the file again only
/// when a new pipeline loads. Pages let go stay in Windows' file cache
/// while nothing else wants the memory, and come back on the next read.
/// Called once a second by the sweep; does its work on a thread of its own
/// (hundreds of thousands of pages), once after each burst of loads.
/// `VICTORY_LIBRARY_TRIM=0`: the pages stay until Windows takes them.
pub(crate) fn trim() {
    static ON: OnceLock<bool> = OnceLock::new();
    let (at, len) = (VIEW[0].load(Ordering::Relaxed), VIEW[1].load(Ordering::Relaxed));
    if at == 0
        || TRIMMED.load(Ordering::Relaxed)
        || !*ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_TRIM").is_none_or(|v| v != "0"))
    {
        return;
    }
    let quiet_ms = crate::host::ram_idle_ms(crate::host::available_physical_ram());
    if crate::host::now_ms() < LOADED_AT.load(Ordering::Relaxed) + quiet_ms
        || TRIMMED.swap(true, Ordering::Relaxed)
    {
        return;
    }
    let work = move || {
        // SAFETY: the view lives as long as the library, which is never
        // dropped. Unlocking pages that are not locked fails, as expected,
        // and takes them out of the working set: the documented way to let
        // pages of a mapped file go.
        unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(at as *const _, len) };
        TRIMMED_BYTES.fetch_add(len as u64, Ordering::Relaxed);
        TRIMMED_AT.store(crate::host::now_ms(), Ordering::Relaxed);
        crate::host::trail(|| format!("pipeline library: the mapped file's pages let go from memory ({len} bytes)"));
    };
    if std::thread::Builder::new().name("victory-library-trim".into()).spawn(work).is_err() {
        TRIMMED.store(false, Ordering::Relaxed);
    }
}

/// Derives the delta library `(file, next)` filenames beside `base_file`
/// (e.g. `host-pipelines.bin` -> `host-pipelines-delta.bin` / `.next`).
fn delta_names(base_file: &str) -> (String, String) {
    let stem = base_file.strip_suffix(".bin").unwrap_or(base_file);
    (format!("{stem}-delta.bin"), format!("{stem}-delta.next"))
}

struct Library {
    /// Pre-existing library loaded read-only from `host-pipelines*.bin` (never
    /// re-serialized during gameplay, avoiding 800 MB – 1.35 GB periodic saves).
    base: Option<ID3D12PipelineLibrary1>,
    /// Backing blob for `base`: must outlive `base`.
    _base_blob: Blob,
    /// Writable delta library (`host-pipelines*-delta.bin`, or `host-pipelines*.bin`
    /// when `base` is `None`): receives newly compiled PSOs so saves only write
    /// megabytes of recent additions instead of the whole monolithic library.
    delta: ID3D12PipelineLibrary1,
    /// Backing blob for `delta`: must outlive `delta`.
    _delta_blob: Blob,
    /// Pipelines stored into `delta` since the last save.
    added: AtomicU64,
    /// Stores into `delta` share it and a save takes it alone: the size `delta`
    /// asks for must still be its size when it is written out.
    saving: RwLock<()>,
}

// SAFETY: D3D12 objects are free-threaded, and the library synchronises
// its own calls (see the module's notes); what it does not, two loads of
// one name, is serialised by `same_name`.
unsafe impl Send for Library {}
// SAFETY: as above; the other fields are an atomic and a lock.
unsafe impl Sync for Library {}

/// Held by a load of the pipeline named `name`: loads of the same name
/// wait for each other (the host's one exception to the library's thread
/// safety: such a load may change that pipeline's entry). Names share 64
/// locks, so two different names seldom wait.
fn same_name(name: &str) -> MutexGuard<'static, ()> {
    static LOADING: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    let at = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(usize::from(b)));
    LOADING[at % LOADING.len()].lock().unwrap_or_else(|e| e.into_inner())
}

/// With `VICTORY_LIBRARY_LOCK=1`: held by every library call, as before.
fn one_call() -> Option<MutexGuard<'static, ()>> {
    static ON: OnceLock<bool> = OnceLock::new();
    static CALLING: Mutex<()> = Mutex::new(());
    ON.get_or_init(|| std::env::var_os("VICTORY_LIBRARY_LOCK").is_some_and(|v| v == "1"))
        .then(|| CALLING.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Concurrency cap for `ID3D12PipelineLibrary1::Load*Pipeline` under
/// `VICTORY_NVIDIA` (default `2`, override with `VICTORY_NVIDIA_LIBRARY_LOADS`).
/// NVIDIA's `nvwgf2umx.dll` serializes library loads on an internal driver
/// mutex; letting 16 worker threads hammer it simultaneously inflated total
/// CPU load-wait from 90 s to 230 s with 663 calls stalling >100 ms. Keeping
/// at most 2 threads inside `Load*Pipeline` eliminates mutex contention while
/// leaving the remaining workers free for shader translation and fresh compiles.
/// Returns `None` when `VICTORY_NVIDIA` is off.
fn nvidia_load_limit(nvidia_mode: bool, env: Option<&str>) -> Option<usize> {
    if !nvidia_mode {
        return None;
    }
    let n = env.and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(2);
    (n > 0).then_some(n.min(64))
}

struct NvidiaLoadPermit;

static NV_LOAD_GATE: (Mutex<usize>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

impl Drop for NvidiaLoadPermit {
    fn drop(&mut self) {
        let mut active = NV_LOAD_GATE.0.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        NV_LOAD_GATE.1.notify_one();
    }
}

fn nvidia_load_permit() -> Option<NvidiaLoadPermit> {
    static LIMIT: OnceLock<Option<usize>> = OnceLock::new();
    let limit = (*LIMIT.get_or_init(|| {
        nvidia_load_limit(
            victory_shader::emit::nvidia_mode(),
            std::env::var("VICTORY_NVIDIA_LIBRARY_LOADS").ok().as_deref(),
        )
    }))?;
    let mut active = NV_LOAD_GATE.0.lock().unwrap_or_else(|e| e.into_inner());
    while *active >= limit {
        active = NV_LOAD_GATE.1.wait(active).unwrap_or_else(|e| e.into_inner());
    }
    *active += 1;
    Some(NvidiaLoadPermit)
}

const LIBRARY_FILE: &str = "host-pipelines.bin";
/// A saved library that could not replace [`LIBRARY_FILE`] while this run
/// had it mapped (a system that refuses to replace a mapped file): the next
/// start renames it over the library first ([`Blob::of`]).
const NEXT_FILE: &str = "host-pipelines.next";
const EARLY_FILE: &str = "early-pipelines.txt";
/// Title pipelines listed for an early start, at most.
const EARLY_MAX: usize = 100_000;

fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let _opening = crate::timeline::span("pipeline: open the host pipeline library");
            let device = crate::host::host()?.device.cast::<ID3D12Device1>().ok()?;
            if DIR.get().is_some() {
                // (See `known::DRIVER_CACHE_PARTS`.)
                let others = super::known::others_of_this_executable();
                if others >= super::known::DRIVER_CACHE_PARTS {
                    tracing::warn!(
                        others,
                        "other processes of this executable hold every part of AMD's driver cache: the pipelines this run \
                         compiles are not kept for the next, and those earlier runs and warms kept are not found (all are compiled)"
                    );
                } else {
                    tracing::info!(others, "other processes of this executable running (AMD's driver keeps the cache of 10)");
                }
            }
            let per_adapter = per_adapter();
            let (file_name, next_name) = active_names();
            let (delta_file, delta_next) = delta_names(file_name);
            if let Some(dir) = DIR.get() {
                if per_adapter
                    && let Some(key) = current_adapter_key()
                {
                    let pruned = prune_older_drivers(dir, &key);
                    if pruned > 0 {
                        tracing::info!(pruned, "host pipeline library: pruned superseded cache file(s) from older driver version(s)");
                    }
                }
                if shared_ignored(per_adapter, dir, file_name, next_name) {
                    tracing::info!(
                        "host pipeline library: leaving the shared host-pipelines.bin unread, as it may be another adapter's or \
                         another driver's; VICTORY_LIBRARY_PER_ADAPTER=0 reads it"
                    );
                }
            }
            let base_blob = DIR.get().map_or(Blob::None, |d| blob_to_load(d, file_name, next_name));
            let delta_blob = DIR.get().map_or(Blob::None, |d| blob_to_load(d, &delta_file, &delta_next));
            let library = open(&device, base_blob, delta_blob);
            if library.is_none() {
                tracing::warn!("no host pipeline library: pipelines are not kept");
            }
            library
        })
        .as_ref()
}

/// Opens the two-tier `(base, delta)` pipeline libraries. `base` stays
/// read-only so periodic saves only serialize the small `delta` library.
/// When `base_blob` is absent/rejected, `delta` holds the primary library and
/// saves directly to `file_name`.
fn open(device: &ID3D12Device1, base_blob: Blob, delta_blob: Blob) -> Option<Library> {
    let make = |bytes: &[u8]| -> windows::core::Result<ID3D12PipelineLibrary1> {
        // SAFETY: the bytes outlive the library (kept beside it).
        unsafe {
            device.CreatePipelineLibrary::<ID3D12PipelineLibrary>(bytes)?.cast()
        }
    };

    let (base, base_blob, base_bytes) = if !base_blob.bytes().is_empty() {
        match make(base_blob.bytes()) {
            Ok(lib) => {
                let bytes = base_blob.bytes().len();
                tracing::info!(bytes, mapped = matches!(base_blob, Blob::Mapped(_)), "host pipeline library loaded");
                if let Blob::Mapped(file) = &base_blob {
                    VIEW[1].store(file.len, Ordering::Relaxed);
                    VIEW[0].store(file.at.Value as usize, Ordering::Relaxed);
                    LOADED_AT.store(crate::host::now_ms(), Ordering::Relaxed);
                }
                (Some(lib), base_blob, bytes)
            }
            Err(e) => {
                tracing::info!(error = %e, "host pipeline library rejected; starting an empty one");
                drop(base_blob);
                (None, Blob::None, 0)
            }
        }
    } else {
        tracing::info!("no host pipeline library yet; starting an empty one");
        (None, Blob::None, 0)
    };

    let (delta, delta_blob, delta_bytes) = if !delta_blob.bytes().is_empty() {
        match make(delta_blob.bytes()) {
            Ok(lib) => {
                let bytes = delta_blob.bytes().len();
                tracing::info!(bytes, mapped = matches!(delta_blob, Blob::Mapped(_)), "host pipeline delta library loaded");
                (lib, delta_blob, bytes)
            }
            Err(e) => {
                tracing::info!(error = %e, "host pipeline delta library rejected; starting an empty delta");
                drop(delta_blob);
                (make(&[]).ok()?, Blob::None, 0)
            }
        }
    } else {
        (make(&[]).ok()?, Blob::None, 0)
    };

    BLOB.store((base_bytes + delta_bytes) as u64, Ordering::Relaxed);
    Some(Library {
        base,
        _base_blob: base_blob,
        delta,
        _delta_blob: delta_blob,
        added: AtomicU64::new(0),
        saving: RwLock::new(()),
    })
}

/// A pipeline's name in the library: the hash of what its host
/// description holds.
pub(crate) fn name(kind: &str, root: &[u8], code: &[&[u8]], state: &str) -> String {
    let mut h = blake3::Hasher::new();
    for part in [kind.as_bytes(), root].into_iter().chain(code.iter().copied()).chain([state.as_bytes()]) {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    SAMPLER_PLACES.with(|p| {
        let p = p.borrow();
        if !p.is_empty() {
            h.update(&(p.len() as u64).to_le_bytes());
            h.update(p.as_bytes());
        }
    });
    h.finalize().to_hex()[..32].to_owned()
}

/// The pipeline named `name`: loaded from `base` or `delta` by `load` if it is
/// there with the same description, else made by `create` and stored into `delta`.
pub(crate) fn pipeline(
    name: &str,
    mut load: impl FnMut(&ID3D12PipelineLibrary1, PCWSTR) -> windows::core::Result<ID3D12PipelineState>,
    create: impl FnOnce() -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    LAST_BACKED.set(false);
    let create = || {
        let _creating = crate::timeline::span("pipeline: create a PSO in the driver");
        let began = std::time::Instant::now();
        let made = create();
        if made.is_ok() {
            note_path(DRIVER_CACHE, FRESH, began.elapsed());
        }
        made
    };
    if SKIP_STATIC_SAMPLERS.get() {
        MADE.fetch_add(1, Ordering::Relaxed);
        return create();
    }
    let wide = HSTRING::from(name);
    let Some(library) = library() else {
        MADE.fetch_add(1, Ordering::Relaxed);
        return create();
    };
    let began = std::time::Instant::now();
    let loaded = {
        let mut loading = crate::timeline::span("pipeline: acquire library load guards");
        let _all = one_call();
        let _nv_load = if _all.is_none() { nvidia_load_permit() } else { None };
        let _one = same_name(name);
        let _call = call("load", name);
        loading.next("pipeline: load a PSO from the driver library");
        let loading = std::time::Instant::now();
        let w = PCWSTR(wide.as_ptr());
        let loaded = match &library.base {
            Some(base) => load(base, w).or_else(|_| load(&library.delta, w)),
            None => load(&library.delta, w),
        };
        if loaded.is_ok() {
            note_path(FROM_LIBRARY, LIBRARY_COMPILED, loading.elapsed());
        }
        loaded
    };
    // The load read the library's file (see `trim`).
    LOADED_AT.store(crate::host::now_ms(), Ordering::Relaxed);
    TRIMMED.store(false, Ordering::Relaxed);
    let refused = match loaded {
        Ok(pso) => {
            LAST_BACKED.set(true);
            LOADED.fetch_add(1, Ordering::Relaxed);
            crate::host::trail(|| {
                let label = LABEL.with(|l| l.borrow().clone());
                format!("pipeline library: loaded {label} in {:.1} ms", began.elapsed().as_secs_f64() * 1e3)
            });
            return Ok(pso);
        }
        Err(e) => e,
    };
    // Compiled outside any lock: compiles take up to seconds.
    let pso = {
        let _call = call("make", name);
        create()?
    };
    MADE.fetch_add(1, Ordering::Relaxed);
    crate::host::trail(|| {
        let label = LABEL.with(|l| l.borrow().clone());
        format!(
            "pipeline library: made {label} in {:.1} ms (the library did not load it: {refused})",
            began.elapsed().as_secs_f64() * 1e3
        )
    });
    let mut storing = crate::timeline::span("pipeline: acquire library store guards");
    let _all = one_call();
    let _stores = library.saving.read().unwrap_or_else(|e| e.into_inner());
    let _call = call("store", name);
    storing.next("pipeline: store a PSO in the driver library");
    // SAFETY: a live pipeline; a name already stored (a description that
    // differs) is refused, which leaves the library as it was.
    if unsafe { library.delta.StorePipeline(PCWSTR(wide.as_ptr()), &pso) }.is_ok() {
        LAST_BACKED.set(true);
        library.added.fetch_add(1, Ordering::Relaxed);
    }
    Ok(pso)
}

/// Writes the library and the early list if pipelines were added since the
/// last save and `SAVE_EVERY` has passed (or `now`).
pub(crate) fn save(now: bool) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    // Every minute instead of every 20 s: serialising a ~1 GB library and
    // rewriting early/slow lists contends with streaming I/O, and shutdown
    // always flushes everything (`save(true)`).
    const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
    let (Some(dir), Some(library)) = (DIR.get(), library()) else { return };
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if !now && last.is_some_and(|t| t.elapsed() < SAVE_EVERY) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let _saving = crate::timeline::span("pipeline: save the library and early list");
    if let Err(e) = std::fs::create_dir_all(dir) {
        tracing::warn!(error = %e, "host pipeline library not saved");
        return;
    }
    let (base_file, base_next) = active_names();
    let (delta_file, delta_next) = delta_names(base_file);
    // When `base` is loaded, only serialize the small `delta` library instead
    // of rewriting the entire 800 MB – 1.35 GB `base` file every minute.
    let (save_file, save_next): (&str, &str) = if library.base.is_some() {
        (&delta_file, &delta_next)
    } else {
        (base_file.as_str(), base_next.as_str())
    };
    let tmp = dir.join(save_file).with_extension("tmp");
    let bytes = {
        let _all = one_call();
        // No store between asking the size and writing; loads go on.
        let _alone = library.saving.write().unwrap_or_else(|e| e.into_inner());
        let added = library.added.load(Ordering::Relaxed);
        let waits_changed = WAITED_CHANGED.swap(false, Ordering::Relaxed);
        if !USED_CHANGED.swap(false, Ordering::Relaxed) && !waits_changed && added == 0 {
            return;
        }
        if added == 0 {
            0
        } else {
            // SAFETY: a plain query.
            let size = unsafe { library.delta.GetSerializedSize() };
            let _call = call("serialise", save_file);
            let _writing = crate::timeline::span("pipeline: serialize the library to disk");
            if let Err(e) = serialise(&library.delta, &tmp, size) {
                tracing::warn!(error = %e, "host pipeline library not serialised");
                let _ = std::fs::remove_file(&tmp);
                return;
            }
            library.added.store(0, Ordering::Relaxed);
            SAVED.store(size as u64, Ordering::Relaxed);
            size
        }
    };
    // Through `used`: a process that asked for none yet (`victory shaders`)
    // must not write the earlier runs' list over with nothing.
    let used: Vec<String> = used().iter().flatten().cloned().collect();
    let library_written = if bytes > 0 { replace_library_names(dir, &tmp, save_file, save_next) } else { Ok(()) };
    if bytes > 0 && library_written.is_ok() {
        // The translator that wrote it ([`made_by_another_build`]): written with
        // every replacement, and a failure only costs the next start an empty
        // library.
        if let Err(e) = write_atomically(&dir.join(translator_name(save_file)), translator_id().as_bytes()) {
            tracing::warn!(
                error = %e,
                "the pipeline library's translator file was not written; the next start starts an empty library"
            );
        }
        // In place unless the system refused and the new one waits beside it.
        let in_place = !dir.join(save_next).exists();
        if in_place && library.base.is_none() && VIEW[0].load(Ordering::Relaxed) != 0 {
            REPLACED[1].store(crate::host::now_ms(), Ordering::Relaxed);
            REPLACED[0].fetch_add(1, Ordering::Relaxed);
        }
        crate::host::trail(|| {
            format!(
                "pipeline library: saved {save_file} ({bytes} bytes), {}",
                if in_place { "renamed over the library's file" } else { "left beside the library's file for the next start" }
            )
        });
    }
    let slow: Vec<String> = slow_ones().iter().flatten().map(|(key, ms)| format!("{key} {ms}")).collect();
    let waited = waited_file_text();
    let written = library_written
        .and_then(|()| write_atomically(&dir.join(SLOW_FILE), slow.join("\n").as_bytes()))
        .and_then(|()| write_atomically(&dir.join(EARLY_FILE), used.join("\n").as_bytes()))
        .and_then(|()| match &waited {
            Some(text) => write_atomically(&dir.join(WAITED_FILE), text.as_bytes()),
            None => Ok(()),
        });
    match written {
        Ok(()) => tracing::info!(
            bytes,
            early = used.len(),
            waited = waited_recorded(),
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipeline library saved"
        ),
        Err(e) => tracing::warn!(error = %e, "host pipeline library not saved"),
    }
    tracing::info!("{}", paths_line());
}

/// Writes the library's `size` serialised bytes to the file `tmp`: through
/// a mapping of that file, so that the bytes are the file's pages and not
/// 1.3 GB more of the process's own memory for the seconds a save takes;
/// through a buffer where the file cannot be mapped (and with
/// `VICTORY_LIBRARY_MAP=0`).
fn serialise(library: &ID3D12PipelineLibrary1, tmp: &std::path::Path, size: usize) -> std::io::Result<()> {
    let failed = |e: windows::core::Error| std::io::Error::other(e.to_string());
    if mapped()
        && let Some(mut file) = Mapped::create(tmp, size)
    {
        // SAFETY: a buffer of the size the library asks for.
        return unsafe { library.Serialize(file.bytes_mut()) }.map_err(failed);
    }
    let mut bytes = vec![0u8; size];
    // SAFETY: a buffer of the size the library asks for.
    unsafe { library.Serialize(&mut bytes) }.map_err(failed)?;
    std::fs::write(tmp, &bytes)
}

/// Renames the written library `tmp` over the library's file in `dir`. This
/// run may have that file mapped: Windows 11 replaces a mapped file, and
/// the mapping goes on reading the old one for as long as a handle on it
/// is open ([`holds`]; with none, only the pages in memory at that moment
/// stay: the rest read as zeros). Where a system refuses, the new library
/// is left beside it as the next file for the next start.
///
/// A next file already there takes precedence over the library's file at the
/// next start ([`Blob::of_names`] renames it first), so the new library is
/// renamed over it then, not over the library's file: otherwise the older
/// pending one would replace it at the next start and the newest save would
/// be lost.
fn replace_library_names(
    dir: &std::path::Path,
    tmp: &std::path::Path,
    file_name: &str,
    next_name: &str,
) -> std::io::Result<()> {
    let next = dir.join(next_name);
    if !next.try_exists()? && std::fs::rename(tmp, dir.join(file_name)).is_ok() {
        Ok(())
    } else {
        std::fs::rename(tmp, &next)
    }
}

#[cfg(test)]
fn replace_library(dir: &std::path::Path, tmp: &std::path::Path) -> std::io::Result<()> {
    replace_library_names(dir, tmp, LIBRARY_FILE, NEXT_FILE)
}

/// Writes `bytes` to a temporary file beside `path`, then renames it over
/// `path`: a reader never sees a part. Serialised so concurrent worker and
/// shutdown saves do not race on the same staging file or target rename.
/// Skipped when the file holds `bytes` already.
fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicU64;
    static WRITING: Mutex<()> = Mutex::new(());
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static WRITTEN: Mutex<Option<HashMap<PathBuf, [u8; 32]>>> = Mutex::new(None);
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let hash = *blake3::hash(bytes).as_bytes();
    {
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        let written = written.get_or_insert_default();
        let before = written
            .get(path)
            .copied()
            .filter(|_| path.exists())
            .or_else(|| std::fs::read(path).ok().map(|old| *blake3::hash(&old).as_bytes()));
        if before == Some(hash) {
            written.insert(path.to_owned(), hash);
            return Ok(());
        }
    }
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}-{n}", std::process::id()));
    let tmp = path.with_file_name(name);
    let res = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else {
        WRITTEN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .insert(path.to_owned(), hash);
    }
    res
}

/// How long each title pipeline that took long to make took, in ms (beside
/// the early list; a key may be there more than once). One file for every
/// adapter: its keys name the title's pipelines (their shaders and state),
/// which do not depend on the adapter, and `victory warm` writes it.
const SLOW_FILE: &str = "slow-pipelines.txt";
/// A pipeline that takes this long is one ([`slow`]).
pub(crate) const SLOW_MS: u64 = 1000;
static SLOW: Mutex<Option<std::collections::HashMap<String, u64>>> = Mutex::new(None);

fn slow_ones() -> std::sync::MutexGuard<'static, Option<std::collections::HashMap<String, u64>>> {
    let mut slow = SLOW.lock().unwrap_or_else(|e| e.into_inner());
    if slow.is_none() {
        let listed = DIR.get().and_then(|d| std::fs::read_to_string(d.join(SLOW_FILE)).ok()).unwrap_or_default();
        *slow = Some(
            listed
                .lines()
                .filter_map(|l| l.split_once(' '))
                .filter_map(|(key, ms)| Some((key.to_owned(), ms.parse().ok()?)))
                .collect(),
        );
    }
    slow
}

/// Whether making the title pipeline with `key` took [`SLOW_MS`] in this or
/// an earlier run.
pub(crate) fn slow(key: &str) -> bool {
    slow_ones().as_ref().is_some_and(|s| s.contains_key(key))
}

/// The title pipeline with `key` took `ms` to make.
pub(crate) fn note_time(key: &str, ms: u64) {
    if ms < SLOW_MS {
        return;
    }
    let mut slow = slow_ones();
    let known = slow.get_or_insert_default().entry(key.to_owned()).or_insert(0);
    if ms > *known {
        *known = ms;
        // With the next save of the early list.
        USED_CHANGED.store(true, Ordering::Relaxed);
    }
}

/// How long a draw or dispatch first waited for each title pipeline's host
/// PSO, in microseconds: the longest wait of that key, kept for the
/// [`WAITED_MAX`] that waited longest (`waited-pipelines.txt` beside the early
/// list). The title thread records one per pipeline it first draws or
/// dispatches with ([`note_wait`]); the keys that waited longest are started
/// ahead of the ordinary early queue next run, on the background workers
/// (`make::RankedPrewarm`), from the pipeline library's blob when it holds one
/// and compiled otherwise. `VICTORY_PREWARM_RANKED=0` records none of it and
/// starts none.
///
/// The key is the replacement-aware warm key (`Pending::key`, as
/// `slow-pipelines.txt` and `warm-bad.txt` use): a pipeline first waited for
/// under one shader replacement is not taken for one under another.
const WAITED_FILE: &str = "waited-pipelines.txt";
/// Title pipelines whose first-use waits are kept: the longest waits win (a
/// small key wins a tie, so the file is the same for the same waits in any
/// order). Some 2,000 pipelines are first used in a run, so 4,096 keeps every
/// wait that matters and bounds the file.
const WAITED_MAX: usize = 4096;
/// Pipelines started ahead of the early queue from that ranking, at most
/// (`VICTORY_PREWARM_RANKED_MAX`; 0: none).
const RANKED_MAX_DEFAULT: usize = 128;
static WAITED: Mutex<Option<WaitedRanking>> = Mutex::new(None);
static WAITED_CHANGED: AtomicBool = AtomicBool::new(false);

/// Whether first-use waits are recorded and used to prewarm
/// (`VICTORY_PREWARM_RANKED=0`: not).
fn ranked_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| ranked_on_from(std::env::var("VICTORY_PREWARM_RANKED").ok().as_deref()))
}

/// [`ranked_on`]'s rule: on unless the switch says `0`.
fn ranked_on_from(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

/// Pipelines started ahead of the ordinary early queue, at most
/// (`VICTORY_PREWARM_RANKED_MAX`, [`RANKED_MAX_DEFAULT`]; 0: none). Capped by
/// [`WAITED_MAX`]: no more waits are kept than that to rank.
pub(crate) fn ranked_max() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| ranked_max_from(std::env::var("VICTORY_PREWARM_RANKED_MAX").ok().as_deref()))
}

/// [`ranked_max`]'s rule: a count, else the default; never above the waits
/// kept.
fn ranked_max_from(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(RANKED_MAX_DEFAULT)
        .min(WAITED_MAX)
}

/// Whether `key` has the shape of a title pipeline key (32 hex digits): a
/// torn or hand-edited line of the waits file is left out.
fn is_pipeline_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

/// First-use waits, ranked: the pipelines that waited longest first. Kept to
/// `cap` keys by that order ([`WaitedRanking::record`]), so recording cannot
/// grow without bound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WaitedRanking {
    cap: usize,
    waits: HashMap<String, u64>,
}

impl WaitedRanking {
    fn new(cap: usize) -> WaitedRanking {
        WaitedRanking { cap, waits: HashMap::new() }
    }

    /// [`WAITED_FILE`]'s lines: `#` header and comment lines, then
    /// `<32-hex key> <microseconds>`; anything else (a torn end, a key of
    /// another shape, a wait of zero) is left out.
    fn parse(text: &str, cap: usize) -> WaitedRanking {
        let mut ranking = WaitedRanking::new(cap);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, us)) = line.split_once(' ') else { continue };
            let Ok(us) = us.trim().parse::<u64>() else { continue };
            ranking.record(key, us);
        }
        ranking
    }

    /// The first use of `key` waited `us` microseconds: longer than the one
    /// known, or, with the cap reached, longer than the shortest wait kept (a
    /// tie takes the smaller key, as [`WaitedRanking::order`] puts it first).
    /// Whether this changed the ranking.
    fn record(&mut self, key: &str, us: u64) -> bool {
        if us == 0 || !is_pipeline_key(key) || self.cap == 0 {
            return false;
        }
        if let Some(known) = self.waits.get_mut(key) {
            if us > *known {
                *known = us;
                return true;
            }
            return false;
        }
        if self.waits.len() >= self.cap {
            // The last in `order`: the shortest wait, and the largest key
            // among equals.
            let Some(worst) = self.waits.iter().min_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))) else {
                return false;
            };
            let (worst_key, worst_us) = (worst.0.clone(), *worst.1);
            if us < worst_us || (us == worst_us && key > worst_key.as_str()) {
                return false;
            }
            self.waits.remove(&worst_key);
        }
        self.waits.insert(key.to_owned(), us);
        true
    }

    fn len(&self) -> usize {
        self.waits.len()
    }

    fn is_empty(&self) -> bool {
        self.waits.is_empty()
    }

    /// The waits, longest first, a small key first among equals, at most
    /// `limit` of them.
    fn order(&self, limit: usize) -> Vec<(String, u64)> {
        let mut all: Vec<(&String, u64)> = self.waits.iter().map(|(k, us)| (k, *us)).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        all.truncate(limit);
        all.into_iter().map(|(key, us)| (key.clone(), us)).collect()
    }

    /// The file's text: a documented header, then the waits longest first
    /// (`lib.rs`-style comments are skipped by [`WaitedRanking::parse`]).
    fn to_file(&self) -> String {
        let mut out = format!(
            "# First-use waits kept by ReVIctory, in microseconds: the longest a draw or dispatch waited for this title\n\
             # pipeline's host PSO the first time it asked (only waits of 1 us or more, at most {WAITED_MAX} keys).\n\
             # The keys that waited longest start ahead of the ordinary early queue next run, from the pipeline library\n\
             # when it holds them (VICTORY_PREWARM_RANKED=0: not recorded or used).\n"
        );
        for (key, us) in self.order(self.cap) {
            out.push_str(&format!("{key} {us}\n"));
        }
        out
    }
}

fn waited_ranking() -> std::sync::MutexGuard<'static, Option<WaitedRanking>> {
    let mut waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    if waited.is_none() {
        let listed = if ranked_on() {
            DIR.get().and_then(|d| std::fs::read_to_string(d.join(WAITED_FILE)).ok()).unwrap_or_default()
        } else {
            String::new()
        };
        let ranking = WaitedRanking::parse(&listed, WAITED_MAX);
        tracing::debug!(keys = ranking.len(), "first-use pipeline waits read");
        *waited = Some(ranking);
    }
    waited
}

/// A draw or dispatch first waited `waited` for the host pipeline of the
/// title pipeline with warm `key`: kept if it is among the longest of
/// [`WAITED_MAX`], for the ranked prewarm of the next run ([`waited_plan`]).
pub(crate) fn note_wait(key: &str, waited: std::time::Duration) {
    if !ranked_on() {
        return;
    }
    let us = waited.as_micros().min(u128::from(u64::MAX)) as u64;
    let mut waits = waited_ranking();
    if waits.get_or_insert_with(|| WaitedRanking::new(WAITED_MAX)).record(key, us) {
        // With the next save of the early list (60 s, or the run's end).
        WAITED_CHANGED.store(true, Ordering::Relaxed);
    }
}

/// The first-use waits to start ahead of the early queue, longest first, at
/// most [`ranked_max`] key (empty when `VICTORY_PREWARM_RANKED=0`).
pub(crate) fn waited_plan() -> Vec<(String, u64)> {
    let max = ranked_max();
    if !ranked_on() || max == 0 {
        return Vec::new();
    }
    waited_ranking().as_ref().map_or_else(Vec::new, |waits| waits.order(max))
}

/// How many first-use waits are kept (for the save's log line).
fn waited_recorded() -> usize {
    if !ranked_on() {
        return 0;
    }
    waited_ranking().as_ref().map_or(0, WaitedRanking::len)
}

/// [`WAITED_FILE`]'s text for a save, or `None` when the ranking is off or
/// nothing was recorded (an earlier run's file is left as it is).
fn waited_file_text() -> Option<String> {
    if !ranked_on() {
        return None;
    }
    let waits = waited_ranking();
    waits.as_ref().filter(|waits| !waits.is_empty()).map(WaitedRanking::to_file)
}

/// Title pipeline keys requested by draws or dispatches (this run and the last).
static USED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static USED_CHANGED: AtomicBool = AtomicBool::new(false);

fn used() -> std::sync::MutexGuard<'static, Option<HashSet<String>>> {
    let mut used = USED.lock().unwrap_or_else(|e| e.into_inner());
    if used.is_none() {
        let listed = DIR
            .get()
            .and_then(|d| std::fs::read_to_string(d.join(EARLY_FILE)).ok())
            .unwrap_or_default();
        let set: HashSet<String> = listed.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
        tracing::info!(pipelines = set.len(), "title pipelines to start early");
        EARLY_LISTED.store(set.len() as u64, Ordering::Relaxed);
        *used = Some(set);
    }
    used
}

/// Whether the title pipeline with `key` was requested in this or an earlier run.
///
/// `VICTORY_EARLY_ALL=1`: every title pipeline is started at creation,
/// requested before or not, so that the driver's own cache holds it for
/// later runs.
pub(crate) fn wanted_early(key: &str) -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    if *ALL.get_or_init(|| std::env::var_os("VICTORY_EARLY_ALL").is_some_and(|v| v == "1")) {
        return true;
    }
    used().as_ref().is_some_and(|s| s.contains(key))
}

/// A draw or dispatch requested the title pipeline with `key`.
pub(crate) fn note_used(key: &str) {
    let mut used = used();
    let set = used.get_or_insert_with(HashSet::new);
    if set.len() < EARLY_MAX && set.insert(key.to_owned()) {
        USED_CHANGED.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_change_with_what_goes_into_the_pipeline() {
        let a = name("graphics", b"root", &[b"vs", b"ps"], "state");
        assert_eq!(a, name("graphics", b"root", &[b"vs", b"ps"], "state"));
        assert_ne!(a, name("graphics", b"root", &[b"vs", b"ps2"], "state"));
        assert_ne!(a, name("graphics", b"root", &[b"vs", b"ps"], "state2"));
        assert_ne!(a, name("graphics", b"root2", &[b"vs", b"ps"], "state"));
        assert_ne!(a, name("mesh", b"root", &[b"vs", b"ps"], "state"));
        // Parts do not run into each other.
        assert_ne!(a, name("graphics", b"root", &[b"vsp", b"s"], "state"));
    }

    #[test]
    fn every_adapter_keeps_its_own_library_keyed_by_card_and_driver() {
        let amd = AdapterKey {
            vendor: 0x1002,
            device: 0x7550,
            driver: 0x0020_0000_7d1d_0000,
            index: Some(0),
        };
        let nvidia = AdapterKey {
            vendor: 0x10de,
            device: 0x2783,
            driver: 0x0020_0000_000f_19ec,
            index: Some(1),
        };
        // Every adapter is keyed, AMD's too (it used the shared names before).
        assert_eq!(
            library_names(true, Some(&amd)),
            (
                "host-pipelines-1002-7550-002000007d1d0000-0.bin".to_owned(),
                "host-pipelines-1002-7550-002000007d1d0000-0.next".to_owned(),
            )
        );
        assert_eq!(
            library_names(true, Some(&nvidia)),
            (
                "host-pipelines-10de-2783-00200000000f19ec-1.bin".to_owned(),
                "host-pipelines-10de-2783-00200000000f19ec-1.next".to_owned(),
            )
        );
        // An adapter DXGI cannot name does not fall back to the shared file
        // either: it may be another adapter's.
        assert_eq!(
            library_names(true, None),
            ("host-pipelines-unknown.bin".to_owned(), "host-pipelines-unknown.next".to_owned())
        );
        assert_eq!(nvidia_load_limit(false, None), None);
        assert_eq!(nvidia_load_limit(false, Some("4")), None);
        assert_eq!(nvidia_load_limit(true, None), Some(2));
        assert_eq!(nvidia_load_limit(true, Some("4")), Some(4));
        assert_eq!(nvidia_load_limit(true, Some("0")), None);
    }

    /// A library file of `key`, written to `dir` as a save writes it.
    fn write_library(dir: &std::path::Path, key: &AdapterKey, bytes: &[u8]) -> (String, String) {
        let (file, next) = library_names(true, Some(key));
        let tmp = dir.join("library.tmp");
        std::fs::write(&tmp, bytes).unwrap();
        replace_library_names(dir, &tmp, &file, &next).unwrap();
        (file, next)
    }

    #[test]
    fn two_adapters_get_two_library_files() {
        let dir = tempfile::tempdir().unwrap();
        let integrated = AdapterKey { vendor: 0x1002, device: 0x164e, driver: 1, index: Some(0) };
        let discrete = AdapterKey { vendor: 0x1002, device: 0x7550, driver: 1, index: Some(1) };
        let (a, a_next) = write_library(dir.path(), &integrated, b"integrated adapter's pipelines");
        let (b, b_next) = write_library(dir.path(), &discrete, b"discrete adapter's pipelines");
        assert_ne!(a, b);
        assert!(dir.path().join(&a).exists() && dir.path().join(&b).exists());
        assert_eq!(Blob::of_names(dir.path(), &a, &a_next).bytes(), b"integrated adapter's pipelines");
        assert_eq!(Blob::of_names(dir.path(), &b, &b_next).bytes(), b"discrete adapter's pipelines");
        // Two cards of one model are told apart by their place too.
        let twin = AdapterKey { index: Some(2), ..discrete };
        assert_ne!(library_names(true, Some(&twin)).0, b);
    }

    #[test]
    fn a_library_of_another_adapter_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let ours = AdapterKey { vendor: 0x10de, device: 0x2783, driver: 1, index: Some(0) };
        let other = AdapterKey { vendor: 0x10de, device: 0x2783, driver: 1, index: Some(1) };
        let (other_file, other_next) = write_library(dir.path(), &other, b"the other adapter's pipelines");
        let (file, next) = library_names(true, Some(&ours));
        assert_ne!(file, other_file);
        assert!(
            Blob::of_names(dir.path(), &file, &next).bytes().is_empty(),
            "another adapter's library was read"
        );
        // It is there, under its own name, and left alone.
        assert_eq!(
            Blob::of_names(dir.path(), &other_file, &other_next).bytes(),
            b"the other adapter's pipelines"
        );
        // The shared library of earlier versions may be another adapter's too:
        // one line in the log says it is left unread.
        std::fs::write(dir.path().join(LIBRARY_FILE), b"a shared library").unwrap();
        assert!(shared_ignored(true, dir.path(), &file, &next));
        assert!(Blob::of_names(dir.path(), &file, &next).bytes().is_empty(), "the shared library was read");
        // Once a pending `.next` exists for this adapter, the shared file is no longer reported ignored.
        std::fs::write(dir.path().join(&next), b"pending").unwrap();
        assert!(!shared_ignored(true, dir.path(), &file, &next));
    }

    #[test]
    fn a_driver_version_change_starts_a_new_library() {
        let dir = tempfile::tempdir().unwrap();
        let before =
            AdapterKey { vendor: 0x10de, device: 0x2783, driver: 0x0020_0000_000f_19ec, index: Some(0) };
        let after = AdapterKey { driver: 0x0020_0000_0010_2748, ..before };
        let (file, next) = write_library(dir.path(), &before, b"driver 32.0.15.6636's pipelines");
        let (new_file, new_next) = library_names(true, Some(&after));
        assert_ne!(new_file, file);
        assert!(
            Blob::of_names(dir.path(), &new_file, &new_next).bytes().is_empty(),
            "the old driver's library was read"
        );
        assert_eq!(
            Blob::of_names(dir.path(), &file, &next).bytes(),
            b"driver 32.0.15.6636's pipelines"
        );
    }

    #[test]
    fn the_per_adapter_switch_restores_the_shared_library() {
        assert!(per_adapter_from(None));
        assert!(per_adapter_from(Some("1")));
        assert!(!per_adapter_from(Some("0")));
        let key = AdapterKey { vendor: 0x1002, device: 0x7550, driver: 1, index: Some(0) };
        assert_eq!(library_names(false, Some(&key)), (LIBRARY_FILE.to_owned(), NEXT_FILE.to_owned()));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LIBRARY_FILE), b"the shared library").unwrap();
        assert_eq!(Blob::of_names(dir.path(), LIBRARY_FILE, NEXT_FILE).bytes(), b"the shared library");
        // With the switch off the shared file is the library, not a file left
        // unread for another adapter's sake.
        let (per_file, per_next) = library_names(true, Some(&key));
        assert!(!shared_ignored(false, dir.path(), &per_file, &per_next));
    }

    #[test]
    fn older_driver_libraries_for_same_adapter_are_pruned_without_touching_others() {
        let dir = tempfile::tempdir().unwrap();
        let old = AdapterKey { vendor: 0x10de, device: 0x2684, driver: 0x0020_0000_000f_1234, index: None };
        let cur = AdapterKey { driver: 0x0020_0000_000f_5678, ..old };
        let other = AdapterKey { vendor: 0x1002, device: 0x744c, driver: 0x0020_0000_000f_1234, index: None };
        let (old_f, old_n) = library_names(true, Some(&old));
        let (cur_f, _) = library_names(true, Some(&cur));
        let (other_f, _) = library_names(true, Some(&other));
        std::fs::write(dir.path().join(&old_f), b"old").unwrap();
        std::fs::write(dir.path().join(&old_n), b"old-next").unwrap();
        std::fs::write(dir.path().join(&cur_f), b"cur").unwrap();
        std::fs::write(dir.path().join(&other_f), b"other").unwrap();
        assert_eq!(prune_older_drivers(dir.path(), &cur), 2);
        assert!(!dir.path().join(&old_f).exists());
        assert!(!dir.path().join(&old_n).exists());
        assert!(dir.path().join(&cur_f).exists());
        assert!(dir.path().join(&other_f).exists());
    }

    #[test]
    fn a_rejected_blob_gives_an_empty_library() {
        assert_eq!(
            delta_names("host-pipelines.bin"),
            ("host-pipelines-delta.bin".to_owned(), "host-pipelines-delta.next".to_owned())
        );
        assert_eq!(
            delta_names("host-pipelines-1002-7550-002000007d1d0000-0.bin"),
            (
                "host-pipelines-1002-7550-002000007d1d0000-0-delta.bin".to_owned(),
                "host-pipelines-1002-7550-002000007d1d0000-0-delta.next".to_owned()
            )
        );
        let Some(device) = crate::host::host().and_then(|h| h.device.cast::<ID3D12Device1>().ok()) else {
            return; // no host GPU here
        };
        let library = open(&device, Blob::Held(b"not a pipeline library".repeat(16)), Blob::None)
            .expect("an empty library");
        // SAFETY: a plain query on a live library.
        assert!(unsafe { library.delta.GetSerializedSize() } > 0);
        assert!(library.base.is_none());
        assert!(matches!(library._base_blob, Blob::None));
        assert!(matches!(library._delta_blob, Blob::None));
    }

    /// A mapped file reads as the file's bytes, a file written through a
    /// mapping holds what was written, and the library's file can be
    /// replaced while it is mapped (or the new one waits as the next).
    #[test]
    fn the_library_file_is_mapped_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LIBRARY_FILE);
        assert!(matches!(Blob::of(dir.path()), Blob::None), "no file yet");
        std::fs::write(&path, b"").unwrap();
        assert!(matches!(Blob::of(dir.path()), Blob::None), "an empty file");
        let old: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        std::fs::write(&path, &old).unwrap();
        let blob = Blob::of(dir.path());
        assert!(matches!(blob, Blob::Mapped(_)) || !mapped());
        assert_eq!(blob.bytes(), &old[..]);
        // A save while the old file is mapped.
        let tmp = path.with_extension("tmp");
        let new: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        {
            let mut file = Mapped::create(&tmp, new.len()).expect("a new file, mapped");
            file.bytes_mut().copy_from_slice(&new);
        }
        assert_eq!(std::fs::read(&tmp).unwrap(), new);
        replace_library(dir.path(), &tmp).unwrap();
        assert!(!tmp.exists());
        // The mapping still reads the old library.
        assert_eq!(blob.bytes(), &old[..]);
        drop(blob);
        // The next start reads the new one, wherever the save left it.
        assert_eq!(Blob::of(dir.path()).bytes(), &new[..]);
        assert!(!dir.path().join(NEXT_FILE).exists());
    }

    /// The bytes at `at` of the pattern the test below writes.
    fn pattern(at: usize, out: &mut [u8]) {
        for (i, word) in out.chunks_exact_mut(4).enumerate() {
            let v = ((at / 4 + i) as u32).wrapping_mul(2_654_435_761).wrapping_add(1);
            word.copy_from_slice(&v.to_le_bytes());
        }
    }

    /// A file of `len` bytes (whole MiB) of [`pattern`], written past the
    /// system's cache: none of its pages is in memory afterwards. False
    /// where the folder's file system does not take such writes.
    fn write_uncached(path: &std::path::Path, len: usize) -> bool {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH
        const UNCACHED: u32 = 0x2000_0000 | 0x8000_0000;
        const CHUNK: usize = 1 << 20;
        let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(UNCACHED)
            .open(path)
        else {
            return false;
        };
        // Such writes want a buffer on a sector boundary.
        let mut store = vec![0u8; CHUNK + 4096];
        let start = store.as_ptr().align_offset(4096);
        for at in (0..len).step_by(CHUNK) {
            let chunk = &mut store[start..start + CHUNK];
            pattern(at, chunk);
            if file.write_all(chunk).is_err() {
                return false;
            }
        }
        true
    }

    /// The device loss of runs 72, 73 and 82: the library's file is
    /// replaced while it is mapped, and pages of the mapping that were not
    /// in memory then are read afterwards (in the runs: pages the trim let
    /// go and Windows gave to something else). With the file's handle kept
    /// open they still read as the old file. (With it closed, as before,
    /// all but the first few read as zeros on the PC this was found on.)
    #[test]
    fn a_replaced_library_file_still_reads_from_the_disk() {
        const LEN: usize = 8 << 20;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LIBRARY_FILE);
        if !write_uncached(&path, LEN) {
            return; // no uncached writes here: nothing to show
        }
        let mapped = Mapped::open_holding(&path, true).expect("the file, mapped");
        // A save: the new library, renamed over the mapped one.
        let tmp = path.with_extension("tmp");
        {
            let mut file = Mapped::create(&tmp, LEN).expect("a new file, mapped");
            file.bytes_mut().fill(0xEE);
        }
        replace_library(dir.path(), &tmp).unwrap();
        // Every page of the old mapping, read for the first time now.
        let mut expected = vec![0u8; 4096];
        for (page, bytes) in mapped.bytes().chunks(4096).enumerate() {
            pattern(page * 4096, &mut expected);
            assert!(bytes == &expected[..], "page {page} of the replaced library no longer reads as the old file");
        }
    }

    #[test]
    fn concurrent_write_atomically_never_fails_or_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("host-pipelines.bin");
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let target = target.clone();
                std::thread::spawn(move || {
                    let payload = vec![b'a' + t as u8; 4096];
                    for _ in 0..30 {
                        write_atomically(&target, &payload).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let final_bytes = std::fs::read(&target).unwrap();
        assert_eq!(final_bytes.len(), 4096);
        assert!(final_bytes.iter().all(|&b| b == final_bytes[0]));
    }

    #[test]
    fn write_atomically_skips_unchanged_and_recovers_if_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("early-pipelines.txt");
        write_atomically(&target, b"alpha\nbeta").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"alpha\nbeta");
        // Second identical write is a no-op and preserves content.
        write_atomically(&target, b"alpha\nbeta").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"alpha\nbeta");
        // If deleted externally, identical bytes are written again.
        std::fs::remove_file(&target).unwrap();
        write_atomically(&target, b"alpha\nbeta").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"alpha\nbeta");
        // Changed bytes replace the file.
        write_atomically(&target, b"gamma").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"gamma");
    }

    #[test]
    fn a_library_from_another_builds_translator_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let ours = "translator 1";
        // No library: nothing to leave out.
        assert!(!made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
        // A library from a build before the translator file.
        std::fs::write(dir.path().join(LIBRARY_FILE), b"old").unwrap();
        assert!(made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
        // Opting in with VICTORY_LIBRARY_KEEP_OLD=1 keeps loading it.
        assert!(!made_by_another_build_with(dir.path(), true, ours, LIBRARY_FILE, NEXT_FILE));
        // Another translator.
        std::fs::write(dir.path().join(translator_name(LIBRARY_FILE)), b"translator 0").unwrap();
        assert!(made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
        // Ours.
        std::fs::write(dir.path().join(translator_name(LIBRARY_FILE)), ours.as_bytes()).unwrap();
        assert!(!made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
        // A pending save alone has no translator file beside it: taken for
        // another build's.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(NEXT_FILE), b"pending-old").unwrap();
        assert!(made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
        // The adapter-keyed and delta libraries get their own translator files.
        assert_eq!(
            translator_name("host-pipelines-10de-2783.bin"),
            "host-pipelines-10de-2783.translator"
        );
        assert_eq!(translator_name("host-pipelines-delta.bin"), "host-pipelines-delta.translator");
    }

    #[test]
    fn the_adapter_keyed_library_is_checked_against_its_translator() {
        let dir = tempfile::tempdir().unwrap();
        let ours = "translator 1";
        let file = "host-pipelines-1002-7550-002000007d1d0000.bin";
        let next = "host-pipelines-1002-7550-002000007d1d0000.next";
        std::fs::write(dir.path().join(file), b"adapter").unwrap();
        // No translator file yet: rejected unless VICTORY_LIBRARY_KEEP_OLD=1.
        assert!(blob_to_load_with(dir.path(), false, ours, file, next).bytes().is_empty());
        assert_eq!(blob_to_load_with(dir.path(), true, ours, file, next).bytes(), b"adapter");
        // Another translator's sidecar: rejected.
        std::fs::write(dir.path().join(translator_name(file)), b"translator 0").unwrap();
        assert!(blob_to_load_with(dir.path(), false, ours, file, next).bytes().is_empty());
        // Matching translator sidecar: loaded.
        std::fs::write(dir.path().join(translator_name(file)), ours.as_bytes()).unwrap();
        assert_eq!(blob_to_load_with(dir.path(), false, ours, file, next).bytes(), b"adapter");
    }

    #[test]
    fn a_pending_library_is_superseded_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let ours = "translator 1";
        // A save left a pending library; its translator file says ours.
        std::fs::write(dir.path().join(NEXT_FILE), b"pending-old").unwrap();
        write_atomically(&dir.path().join(translator_name(LIBRARY_FILE)), ours.as_bytes()).unwrap();
        assert!(!made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
        // A save now: with the pending file there, the new library takes its
        // place, not the library's own file (the pending one would be renamed
        // over the library's file first at the next start, losing this save).
        let tmp = dir.path().join("test.tmp");
        std::fs::write(&tmp, b"pending-new").unwrap();
        replace_library(dir.path(), &tmp).unwrap();
        assert_eq!(std::fs::read(dir.path().join(NEXT_FILE)).unwrap(), b"pending-new");
        assert!(!dir.path().join(LIBRARY_FILE).exists());
        // The next start promotes it and finds the translator's own file.
        let blob = Blob::of_names(dir.path(), LIBRARY_FILE, NEXT_FILE);
        assert_eq!(blob.bytes(), b"pending-new");
        assert!(!dir.path().join(NEXT_FILE).exists());
        assert!(!made_by_another_build_with(dir.path(), false, ours, LIBRARY_FILE, NEXT_FILE));
    }

    #[test]
    fn static_sampler_policy_keys_only_under_nvidia_mode() {
        assert_eq!(static_sampler_policy(false, true, Some(&[0, 3]), None), (false, String::new()));
        assert_eq!(static_sampler_policy(false, true, None, None), (false, String::new()));
        assert_eq!(static_sampler_policy(true, false, None, None), (false, String::new()));
        assert_eq!(static_sampler_policy(true, true, None, None), (true, String::new()));
        assert_eq!(
            static_sampler_policy(true, true, Some(&[0, 3]), None),
            (false, "static samplers at [0, 3]".to_owned())
        );
        assert_eq!(static_sampler_policy(true, true, Some(&[0, 3]), Some(false)), (true, String::new()));
        assert_eq!(
            static_sampler_policy(true, true, Some(&[0, 3]), Some(true)),
            (false, "static samplers at [0, 3]".to_owned())
        );
    }

    /// The first-use waits kept: the longest per key, the longest waits first
    /// (a smaller key first among equals), a cap that keeps the biggest waits,
    /// and a wait that only grows the entry it belongs to.
    #[test]
    fn first_use_waits_are_ranked_longest_first_with_ties_by_key() {
        let key = |c: char| c.to_string().repeat(32);
        let mut waits = WaitedRanking::new(4);
        assert!(waits.record(&key('b'), 30));
        assert!(waits.record(&key('a'), 10));
        assert!(waits.record(&key('c'), 20));
        // A shorter wait for a key already known changes nothing; a longer one
        // does (the longest wait of the run is the one kept).
        assert!(!waits.record(&key('b'), 5));
        assert!(waits.record(&key('b'), 40));
        assert_eq!(waits.order(usize::MAX), vec![(key('b'), 40), (key('c'), 20), (key('a'), 10)]);
        // Ties: the smaller key first, and a record that ties for the cap takes
        // the largest key's place only when its own key is smaller.
        let mut waits = WaitedRanking::new(2);
        assert!(waits.record(&key('b'), 10));
        assert!(waits.record(&key('a'), 10));
        assert!(!waits.record(&key('c'), 10), "the same wait, a larger key: not among the longest");
        assert!(waits.record(&key('0'), 10), "the same wait, a smaller key: kept");
        assert_eq!(waits.order(usize::MAX), vec![(key('0'), 10), (key('a'), 10)]);
        assert!(!waits.record(&key('d'), 9), "a cap filled by bigger waits ignores smaller ones");
        // `order`'s limit takes the longest waits.
        assert_eq!(waits.order(1), vec![(key('0'), 10)]);
    }

    /// The waits file: a documented header, then `key us` lines, longest first;
    /// a torn line, a key of another shape, a zero or missing wait and comment
    /// lines are left out, and what was written parses back.
    #[test]
    fn the_waits_manifest_round_trips_and_leaves_bad_lines_out() {
        let key = |c: char| c.to_string().repeat(32);
        let mut waits = WaitedRanking::new(WAITED_MAX);
        assert!(waits.record(&key('a'), 700));
        assert!(waits.record(&key('b'), 2_000));
        let text = waits.to_file();
        assert!(text.starts_with("# "), "a documented header: {:?}", text.lines().next());
        assert!(text.contains("VICTORY_PREWARM_RANKED=0"), "the header names the switch: {text}");
        let parsed = WaitedRanking::parse(&text, WAITED_MAX);
        assert_eq!(parsed, waits, "the manifest round trips");
        assert_eq!(parsed.order(1), vec![(key('b'), 2_000)], "longest first");
        // A torn end, another shape of key, a zero wait, no wait at all, a
        // header line.
        let listed = format!("# older line\n\n{} 5\n{} 0\nshort 10\n{} nope\n{} 9 99\n", key('c'), key('c'), key('c'), key('c'));
        let parsed = WaitedRanking::parse(&listed, WAITED_MAX);
        assert_eq!(parsed.order(usize::MAX), vec![(key('c'), 5)]);
        // More lines than the cap: the longest waits win.
        let many: String = ('0'..='9')
            .enumerate()
            .map(|(n, c)| format!("{} {}\n", c.to_string().repeat(32), n + 1))
            .collect();
        let parsed = WaitedRanking::parse(&many, 3);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed.order(1), vec![('9'.to_string().repeat(32), 10)]);
        // Nothing recorded: an empty ranking writes only its header.
        let empty = WaitedRanking::new(WAITED_MAX);
        assert_eq!(WaitedRanking::parse(&empty.to_file(), WAITED_MAX), empty);
        assert!(empty.is_empty());
    }

    /// `VICTORY_PREWARM_RANKED` is on unless `0`, and
    /// `VICTORY_PREWARM_RANKED_MAX` takes a count (default 128) capped by the
    /// waits kept (0: no prewarm).
    #[test]
    fn the_prewarm_switch_and_its_batch_cap_have_defaults() {
        assert!(ranked_on_from(None));
        assert!(ranked_on_from(Some("1")));
        assert!(ranked_on_from(Some(" 2 ")));
        assert!(!ranked_on_from(Some("0")));
        assert!(!ranked_on_from(Some(" 0 ")));
        assert_eq!(RANKED_MAX_DEFAULT, 128);
        assert_eq!(ranked_max_from(None), RANKED_MAX_DEFAULT);
        assert_eq!(ranked_max_from(Some("64")), 64);
        assert_eq!(ranked_max_from(Some(" 1 ")), 1);
        assert_eq!(ranked_max_from(Some("0")), 0);
        assert_eq!(ranked_max_from(Some("nonsense")), RANKED_MAX_DEFAULT);
        assert_eq!(ranked_max_from(Some("-3")), RANKED_MAX_DEFAULT);
        assert_eq!(ranked_max_from(Some("1000000")), WAITED_MAX);
    }
}
