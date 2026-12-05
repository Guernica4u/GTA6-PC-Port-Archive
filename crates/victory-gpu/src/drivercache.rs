//! Background working-set trimming for mapped GPU driver shader caches.
//! Ported from MiniVI `c7d3102b` (`crates/victory-gpu/src/drivercache.rs`),
//! reworked after the review of its first version (PR #111).
//!
//! GPU drivers (notably NVIDIA's `DXCache\*.nvph`) map multi-gigabyte shader
//! cache files into the host process and can retain gigabytes of resident pages
//! in working set after startup/menu compilation goes quiet. Calling
//! `VirtualUnlock` on those committed mapped regions from a low-priority
//! background worker releases the resident pages back to the OS standby/file
//! cache without unmapping them; if the driver reads an unlocked page again,
//! it soft-faults smoothly from the file cache. Nothing here edits a file.
//!
//! **Off by default.** Set `VICTORY_DRIVER_TRIM=1` to opt in; unset (or `0`)
//! leaves the driver's mappings alone, and the launcher never turns it on.
//! The effect on a real driver has not been verified in game (see the review
//! of PR #111), so it is a switch a user has to ask for.
//!
//! What may be touched is narrow. Only committed `MEM_MAPPED` files whose path
//! shape is an allow-listed shader-cache directory ([`cache_vendor_of_path`]:
//! NVIDIA `...\DXCache\...`, AMD `...\AMD\...\DxCache\...`/`...\AmdDx...`,
//! Intel `...\Intel\...\ShaderCache\...`) *and* whose vendor is the vendor of
//! the adapter the host device runs on ([`matches_host_vendor`]) are walked;
//! a `.bin`, `.db` or `.cache` file anywhere else is never touched. Before
//! every 64 MiB step the page tables and the mapped file's name are asked
//! again for that exact range ([`chunk_still_ours`]); a step whose mapping or
//! path changed is skipped and the pass stops, and a step with a page this
//! process has `VirtualLock`ed ([`chunk_has_locked_page`]) is left alone so a
//! driver's own lock is never silently broken. A pass is bounded to
//! [`MAX_CHUNKS_PER_PASS`] steps.
//!
//! The pipeline library's own mapped file is trimmed the same way by
//! [`crate::pipeline::library::trim`] (`VICTORY_LIBRARY_TRIM`); this module is
//! the driver's caches, which no switch of ours made. It runs from the same
//! sweep, a second at a time, and does nothing when no driver cache is mapped.
//!
//! Tested here without a driver: the allow-list, the vendor match, the
//! re-validation predicate, the lock guard, the chunk bound, and that a
//! private or non-vendor mapped range is refused. What still needs a real
//! driver in game: that it maps its cache with one of these path shapes, and
//! that unlocking its pages returns memory without hitching when it reads them
//! back (the review of PR #111 asked for that before it is ever default-on).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

use victory_shader::emit::host::GpuVendor;

/// Ignore small index/lock/toc files under 16 MiB so trimming targets real shader caches.
const MIN_CACHE_BYTES: u64 = 16 << 20;
/// Release mapped cache pages in 64 MiB chunks so Windows' process working-set
/// lock is yielded regularly instead of stalling concurrent allocations.
const UNLOCK_CHUNK: usize = 64 << 20;
/// The most 64 MiB steps one pass may take: a cache of tens of GiB must not
/// hold the trim thread for the whole walk, and everything it skips waits for
/// the next pipeline load or creation (which re-arms the trim).
const MAX_CHUNKS_PER_PASS: usize = 64;
/// Enforce at least 5 s of pipeline quiet before scanning or unlocking driver cache mappings.
const MIN_QUIET_MS: u64 = 5_000;
/// Cooldown after an empty VA-space scan before another pipeline load triggers a fresh scan.
const EMPTY_WALK_RETRY_MS: u64 = 30_000;

static TRIMMED: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
static LOGGED_EMPTY: AtomicBool = AtomicBool::new(false);
static LOGGED_NO_ADAPTER: AtomicBool = AtomicBool::new(false);
static NEXT_EMPTY_RETRY_MS: AtomicU64 = AtomicU64::new(0);
static TRIMS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn effective_quiet_ms(ram_idle_ms: u64) -> u64 {
    ram_idle_ms.max(MIN_QUIET_MS)
}

/// Off unless asked for: unset, empty and `0` are off, `1` (trimmed) is on and
/// anything else stays off rather than guessing.
fn driver_trim_enabled(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| v.trim() == "1")
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| driver_trim_enabled(std::env::var("VICTORY_DRIVER_TRIM").ok().as_deref()))
}

/// The vendor whose shader-cache directory a mapped file's path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheVendor {
    Nvidia,
    Amd,
    Intel,
}

/// `path` lowercased, with `/` as `\`, for comparing Windows paths and
/// matching directory names without case.
fn normalize_path(path: &str) -> String {
    path.trim_end_matches('\0').replace('/', "\\").to_ascii_lowercase()
}

/// The vendor whose shader-cache directory `path` is in, by the conservative
/// allow-list of path shapes. A file named `*.bin`/`*.db`/`*.cache` anywhere
/// else is `None`: the old extension heuristic was too loose across drivers.
fn cache_vendor_of_path(path: &str) -> Option<CacheVendor> {
    let normalized = normalize_path(path);
    let components: Vec<&str> = normalized.split('\\').filter(|part| !part.is_empty()).collect();
    let has = |name: &str| components.contains(&name);
    let has_prefix = |prefix: &str| components.iter().any(|part| part.starts_with(prefix));
    // NVIDIA: `...\NVIDIA\PerDriverVersion\DXCache\*.nvph`.
    if has("nvidia") && has("dxcache") {
        return Some(CacheVendor::Nvidia);
    }
    // AMD: `...\AMD\DxCache\*.bin`, and driver directories/names such as `...\AMD\AmdDx...`.
    if (has("amd") && has("dxcache")) || has_prefix("amddx") {
        return Some(CacheVendor::Amd);
    }
    // Intel: `...\Intel\ShaderCache\...`.
    if has("intel") && has("shadercache") {
        return Some(CacheVendor::Intel);
    }
    None
}

/// Whether a cache path's vendor is the adapter's: only the driver of the
/// device this process runs on owns the mappings worth letting go.
fn matches_host_vendor(cache: CacheVendor, host: GpuVendor) -> bool {
    match cache {
        CacheVendor::Nvidia => host.is_nvidia(),
        CacheVendor::Amd => host == GpuVendor::Amd,
        CacheVendor::Intel => host == GpuVendor::Intel,
    }
}

/// The vendor of the adapter the host device runs on, if it is up. The trim is
/// called from the sweep after the device exists; without a named adapter
/// (a WARP device) there is no driver cache to own, so this is `None` and the
/// trim stays a no-op.
fn host_vendor() -> Option<GpuVendor> {
    let (vendor_id, name) = crate::host::adapter_identity()?;
    Some(vendor_of(vendor_id, &name))
}

/// `GpuVendor` by PCI id, or by the adapter's name when the id is not one of
/// the vendors with a cache shape in [`cache_vendor_of_path`] (some VMs and
/// laptop firmware report a generic or spoofed id).
fn vendor_of(vendor_id: u32, name: &str) -> GpuVendor {
    let vendor = GpuVendor::from_vendor_id(vendor_id);
    if !matches!(vendor, GpuVendor::Other(_)) {
        return vendor;
    }
    let name = name.to_ascii_lowercase();
    if name.contains("nvidia") {
        GpuVendor::Nvidia
    } else if name.contains("amd") || name.contains("radeon") {
        GpuVendor::Amd
    } else if name.contains("intel") {
        GpuVendor::Intel
    } else {
        vendor
    }
}

/// A committed `MEM_MAPPED` region the scan recorded, with the mapped file it
/// belongs to and that file's vendor.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheRegion {
    /// `MEMORY_BASIC_INFORMATION::AllocationBase`: the mapped view's base.
    allocation_base: usize,
    /// `MEMORY_BASIC_INFORMATION::BaseAddress` and `RegionSize`.
    base: usize,
    len: usize,
    /// The mapped file name as `K32GetMappedFileNameW` gave it, normalized by
    /// [`normalize_path`] so two queries compare equal.
    path: String,
    /// The vendor whose cache directory [`CacheRegion::path`] names.
    vendor: CacheVendor,
}

/// What Windows says about the mapping at the moment of the call: the
/// `VirtualQuery` region and the mapped file's name. Plain data, so
/// [`chunk_still_ours`] is tested without a driver mapping a cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MappingNow {
    allocation_base: usize,
    base: usize,
    len: usize,
    committed: bool,
    mapped: bool,
    /// The normalized mapped filename at the queried address; `None` when the
    /// range is not a mapped file or Windows does not name it.
    path: Option<String>,
}

/// Whether the [`UNLOCK_CHUNK`]-sized step at `at` lies wholly inside the
/// region `[base, base + span)`, without wrapping.
fn covers(base: usize, span: usize, at: usize, len: usize) -> bool {
    base <= at && at.checked_add(len).is_some_and(|end| end <= base.saturating_add(span))
}

/// Whether the step `(at, len)` of `recorded` is still, at this instant, that
/// committed mapped driver-cache file: the `VirtualQuery` region covers it, is
/// `MEM_COMMIT` and `MEM_MAPPED`, starts and ends where the scan saw the
/// mapping, and the `K32GetMappedFileNameW` name is the same normalized path
/// of the same vendor. Anything else - unmapped, private, another file,
/// another view or region - means the memory must not be touched.
fn chunk_still_ours(recorded: &CacheRegion, (at, len): (usize, usize), now: &MappingNow) -> bool {
    let Some(path) = now.path.as_deref() else {
        return false;
    };
    now.committed
        && now.mapped
        && now.allocation_base == recorded.allocation_base
        && now.base == recorded.base
        && now.len == recorded.len
        && covers(recorded.base, recorded.len, at, len)
        && path == recorded.path
        && cache_vendor_of_path(path) == Some(recorded.vendor)
}

/// The file a mapped address is mapped from, as `K32GetMappedFileNameW` names
/// it (a `\Device\HarddiskVolumeN\...` path), if it names one.
fn mapped_file_name(at: usize) -> Option<String> {
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut buf = [0u16; 1024];
    // SAFETY: the buffer holds `buf.len()` UTF-16 units and the call only
    // fills it (with a length no larger than its capacity by contract).
    let n = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), at as *const _, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let n = n.min(buf.len());
    (n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
}

/// Queries Windows for the mapping at `at` now, as [`chunk_still_ours`]
/// compares it with what the scan recorded.
fn mapping_now(at: usize) -> MappingNow {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery};

    // SAFETY: `MEMORY_BASIC_INFORMATION` is a plain Win32 struct filled by `VirtualQuery`.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the output buffer's size matches `m`.
    if unsafe { VirtualQuery(at as *const _, &mut m, std::mem::size_of_val(&m)) } == 0 {
        return MappingNow { allocation_base: at, base: at, len: 0, committed: false, mapped: false, path: None };
    }
    let committed = m.State == MEM_COMMIT;
    let mapped = m.Type == MEM_MAPPED;
    let path = if committed && mapped { mapped_file_name(at).map(|name| normalize_path(&name)) } else { None };
    MappingNow {
        allocation_base: m.AllocationBase as usize,
        base: m.BaseAddress as usize,
        len: m.RegionSize,
        committed,
        mapped,
        path,
    }
}

/// Whether any page of the chunk `[at, at + len)` is `VirtualLock`ed by this
/// process, as `K32QueryWorkingSetEx` reports, or `None` when it will not say.
/// A chunk with any locked page is left alone: `VirtualUnlock` over it would
/// silently release a driver's own lock (the review of PR #111). Pages absent
/// from the working set are not locked.
fn chunk_has_locked_page(at: usize, len: usize) -> Option<bool> {
    const PAGE: usize = 4 << 10;
    /// `PSAPI_WORKING_SET_EX_INFORMATION` entries asked for in one call
    /// (4,096 * 16 bytes = 64 KiB).
    const BATCH: usize = 4096;

    // A step built by `unlock_slices` starts on a page; the tests ask about
    // ordinary buffers too, so start at the page holding `at`.
    let end = at.saturating_add(len);
    let mut asked: Vec<[usize; 2]> = Vec::with_capacity(BATCH);
    let mut page = at & !(PAGE - 1);
    while page < end {
        asked.push([page, 0]);
        page = page.saturating_add(PAGE);
        if asked.len() == BATCH && query_working_set(&mut asked)? {
            return Some(true);
        }
    }
    if !asked.is_empty() && query_working_set(&mut asked)? {
        return Some(true);
    }
    Some(false)
}

/// Asks `K32QueryWorkingSetEx` about a batch of pages built by
/// [`chunk_has_locked_page`]: `Some(true)` when one is locked, `Some(false)`
/// when none is, `None` when the call fails.
fn query_working_set(asked: &mut Vec<[usize; 2]>) -> Option<bool> {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// `PSAPI_WORKING_SET_EX_BLOCK::Locked` (bit 22 of the attributes).
    const LOCKED: usize = 1 << 22;
    /// `PSAPI_WORKING_SET_EX_BLOCK::Valid` (bit 0).
    const VALID: usize = 1;

    if asked.is_empty() {
        return Some(false);
    }
    // SAFETY: the array is a `PSAPI_WORKING_SET_EX_INFORMATION`-compatible
    // batch for the current process, as Windows' own structure layout is on
    // this target, and the call only reads it back.
    let ok = unsafe {
        K32QueryWorkingSetEx(GetCurrentProcess(), asked.as_mut_ptr().cast(), (asked.len() * std::mem::size_of::<[usize; 2]>()) as u32)
    } != 0;
    if !ok {
        asked.clear();
        return None;
    }
    let locked = asked.iter().any(|entry| entry[1] & VALID != 0 && entry[1] & LOCKED != 0);
    asked.clear();
    Some(locked)
}

/// One mapped file the VA-space walk found, before size and vendor filtering.
struct MappedFile {
    allocation_base: usize,
    /// The allow-listed driver-cache path (normalized) and its vendor; `None`
    /// when the file is not a driver shader cache of the host adapter's vendor.
    cache: Option<(CacheVendor, String)>,
    /// The sum of the file's committed mapped regions.
    total_bytes: u64,
    /// `(BaseAddress, RegionSize)` of each committed mapped region.
    regions: Vec<(usize, usize)>,
}

/// The regions to trim: cache files of the host adapter's vendor that are at
/// least [`MIN_CACHE_BYTES`] in all, one entry per committed mapped region,
/// sorted by address.
fn cache_regions(files: impl IntoIterator<Item = MappedFile>) -> Vec<CacheRegion> {
    let mut regions: Vec<CacheRegion> = files
        .into_iter()
        .filter_map(|file| {
            let (vendor, path) = file.cache?;
            (file.total_bytes >= MIN_CACHE_BYTES).then_some((file.allocation_base, vendor, path, file.regions))
        })
        .flat_map(|(allocation_base, vendor, path, mapped)| {
            mapped.into_iter().filter(|&(_, len)| len > 0).map(move |(base, len)| CacheRegion {
                allocation_base,
                base,
                len,
                path: path.clone(),
                vendor,
            })
        })
        .collect();
    regions.sort_unstable_by_key(|region| region.base);
    regions
}

/// `regions` cut into `chunk`-sized steps; the last step of a region is
/// shorter when the region is not a multiple of `chunk`.
fn unlock_slices(regions: &[CacheRegion], chunk: usize) -> Vec<(usize, usize)> {
    let step = chunk.max(1);
    let mut slices = Vec::new();
    for region in regions {
        if region.len == 0 {
            continue;
        }
        let end = region.base.saturating_add(region.len);
        let mut at = region.base;
        while at < end {
            let piece = (end - at).min(step);
            slices.push((at, piece));
            at = at.saturating_add(piece);
        }
    }
    slices
}

/// Discovers committed mapped regions belonging to the host adapter's vendor
/// shader cache: files whose path shape is an allow-listed cache directory of
/// that vendor and which are at least [`MIN_CACHE_BYTES`] in all.
fn regions(vendor: GpuVendor) -> Vec<CacheRegion> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery};

    let mut files: HashMap<usize, MappedFile> = HashMap::new();
    let mut at = 0usize;
    let mut asked = 0u32;
    loop {
        // SAFETY: `MEMORY_BASIC_INFORMATION` is a plain Win32 struct filled by `VirtualQuery`.
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the output buffer's size matches `m`.
        if unsafe { VirtualQuery(at as *const _, &mut m, std::mem::size_of_val(&m)) } == 0 {
            break;
        }
        if m.State == MEM_COMMIT && m.Type == MEM_MAPPED && m.RegionSize > 0 {
            let base = m.AllocationBase as usize;
            let entry = files.entry(base).or_insert_with(|| {
                // The file name is a property of the mapped view, so it is
                // asked for once per allocation: first at its base (the
                // address a view is named by), then at the region's own base.
                let name = mapped_file_name(base).or_else(|| mapped_file_name(m.BaseAddress as usize));
                let cache = name.and_then(|name| {
                    let cache_vendor = cache_vendor_of_path(&name)?;
                    matches_host_vendor(cache_vendor, vendor).then(|| (cache_vendor, normalize_path(&name)))
                });
                MappedFile { allocation_base: base, cache, total_bytes: 0, regions: Vec::new() }
            });
            entry.total_bytes = entry.total_bytes.saturating_add(m.RegionSize as u64);
            entry.regions.push((m.BaseAddress as usize, m.RegionSize));
        }
        let next = (m.BaseAddress as usize).saturating_add(m.RegionSize);
        if next <= at {
            break;
        }
        at = next;
        asked = asked.wrapping_add(1);
        if asked.is_multiple_of(512) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    cache_regions(files.into_values())
}

#[cfg(feature = "diagnostics")]
fn in_memory(regions: &[CacheRegion]) -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const PAGE: usize = 4 << 10;
    const STEP: usize = 64 * PAGE;
    let mut present = 0u64;
    let mut mapped = 0u64;
    let mut asked: Vec<[usize; 2]> = Vec::with_capacity(4096);
    let ask = |asked: &mut Vec<[usize; 2]>, present: &mut u64| {
        // SAFETY: a valid `PSAPI_WORKING_SET_EX_INFORMATION`-compatible `[usize; 2]` batch for the
        // current process.
        let ok = unsafe {
            K32QueryWorkingSetEx(GetCurrentProcess(), asked.as_mut_ptr().cast(), (asked.len() * std::mem::size_of::<[usize; 2]>()) as u32)
        } != 0;
        if ok {
            *present += asked.iter().filter(|a| a[1] & 1 != 0).count() as u64 * STEP as u64;
        }
        asked.clear();
    };
    for region in regions {
        mapped = mapped.saturating_add(region.len as u64);
        let end = region.base.saturating_add(region.len);
        let mut at = region.base;
        while at < end {
            asked.push([at, 0]);
            at = at.saturating_add(STEP);
            if asked.len() == 4096 {
                ask(&mut asked, &mut present);
            }
        }
    }
    if !asked.is_empty() {
        ask(&mut asked, &mut present);
    }
    (present, mapped)
}

struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

/// Re-arms background trimming after a pipeline load or creation.
pub(crate) fn loaded() {
    TRIMMED.store(false, Ordering::Relaxed);
}

/// Unlocks mapped driver shader cache pages from the process working set on a
/// low-priority background thread once pipeline creation has gone quiet.
pub(crate) fn trim() {
    if !enabled()
        || TRIMMED.load(Ordering::Relaxed)
        || RUNNING.load(Ordering::Acquire)
        || crate::host::now_ms() < NEXT_EMPTY_RETRY_MS.load(Ordering::Relaxed)
    {
        return;
    }
    let Some(quiet_ms) = crate::pipeline::quiet_ms() else {
        return;
    };
    let target_ms = effective_quiet_ms(crate::host::ram_idle_ms(crate::host::available_physical_ram()));
    if quiet_ms < target_ms {
        return;
    }
    let Some(vendor) = host_vendor() else {
        // No named adapter to require a cache vendor to match: no-op, and no
        // repeated look until another pipeline burst (one log line).
        TRIMMED.store(true, Ordering::Relaxed);
        NEXT_EMPTY_RETRY_MS.store(crate::host::now_ms().saturating_add(EMPTY_WALK_RETRY_MS), Ordering::Relaxed);
        if !LOGGED_NO_ADAPTER.swap(true, Ordering::Relaxed) {
            tracing::info!("driver shader cache trim: the host adapter has no known vendor, so no cache can be matched to it (VICTORY_DRIVER_TRIM=1)");
        }
        return;
    };
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    TRIMMED.store(true, Ordering::Relaxed);

    let work = move || {
        use windows_sys::Win32::System::Memory::VirtualUnlock;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
        let _guard = RunningGuard;
        // SAFETY: the current thread's handle is always valid.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };

        let began = std::time::Instant::now();
        let regions = regions(vendor);
        if regions.is_empty() {
            NEXT_EMPTY_RETRY_MS.store(crate::host::now_ms().saturating_add(EMPTY_WALK_RETRY_MS), Ordering::Relaxed);
            if !LOGGED_EMPTY.swap(true, Ordering::Relaxed) {
                tracing::info!(
                    "driver shader cache trim: no committed mapped {} shader cache region of {} MiB or more found (will re-check after the next pipeline load and {} s)",
                    vendor.label(),
                    MIN_CACHE_BYTES >> 20,
                    EMPTY_WALK_RETRY_MS / 1000
                );
            } else {
                tracing::debug!("driver shader cache trim: no mapped cache regions found");
            }
            return;
        }
        NEXT_EMPTY_RETRY_MS.store(0, Ordering::Relaxed);

        let mapped: u64 = regions.iter().map(|region| region.len as u64).sum();
        #[cfg(feature = "diagnostics")]
        let (before, _) = in_memory(&regions);

        let mut slices = unlock_slices(&regions, UNLOCK_CHUNK);
        let bounded = slices.len() > MAX_CHUNKS_PER_PASS;
        slices.truncate(MAX_CHUNKS_PER_PASS);
        let mut unlocked_chunks = 0usize;
        let mut unlocked_bytes = 0u64;
        let mut skipped_locked = 0usize;
        let mut aborted = false;
        let mut changed = false;
        let mut unconfirmed = false;
        for (i, &(at, len)) in slices.iter().enumerate() {
            if !TRIMMED.load(Ordering::Relaxed) || crate::pipeline::quiet_ms().is_none() {
                aborted = true;
                break;
            }
            if i % 2 == 1 {
                std::thread::sleep(std::time::Duration::from_millis(1));
                // A pipeline call can start and the driver can remap (or lock)
                // its cache while the thread sleeps: both are asked again
                // after the sleep and before the call below.
                if !TRIMMED.load(Ordering::Relaxed) || crate::pipeline::quiet_ms().is_none() {
                    aborted = true;
                    break;
                }
            }
            match chunk_has_locked_page(at, len) {
                // A page VirtualLocked by the process (a driver's own lock):
                // leave this step to it and go on with the next one.
                Some(true) => {
                    skipped_locked += 1;
                    continue;
                }
                // Windows will not say whether the step is locked: do not
                // touch it, and stop asking until the next pipeline burst.
                None => {
                    unconfirmed = true;
                    break;
                }
                Some(false) => {}
            }
            let Some(region) = regions.iter().find(|region| region.base <= at && at < region.base.saturating_add(region.len)) else {
                changed = true;
                break;
            };
            // Asked last, immediately before the call: the mapping and the
            // mapped file's name at the instant the pages are let go.
            let now = mapping_now(at);
            if !chunk_still_ours(region, (at, len), &now) {
                // The driver unmapped its cache, another view took the range,
                // or the file is not the one the scan recorded: stop the pass
                // rather than unlock memory that is not the cache's any more.
                changed = true;
                break;
            }
            // SAFETY: just re-validated as a committed `MEM_MAPPED` region of
            // the driver shader cache recorded by the scan, and no page of the
            // step is `VirtualLock`ed. `VirtualUnlock` on unlocked pages fails
            // benignly while trimming resident pages out of the working set.
            unsafe { VirtualUnlock(at as *const _, len) };
            unlocked_chunks += 1;
            unlocked_bytes = unlocked_bytes.saturating_add(len as u64);
        }

        let ms = began.elapsed().as_millis();
        #[cfg(feature = "diagnostics")]
        {
            let (after, _) = in_memory(&regions);
            let released = before.saturating_sub(after);
            let trims = TRIMS[0].fetch_add(1, Ordering::Relaxed) + 1;
            let total_released = TRIMS[1].fetch_add(released, Ordering::Relaxed) + released;
            tracing::info!(
                "driver shader cache trimmed: {} MB -> {} MB resident of {} MB mapped ({} regions, {} chunks, locked skipped={}, bounded={}, aborted={}, changed={}, unconfirmed={}, {} ms, trims={}, total_released={} MB)",
                before >> 20,
                after >> 20,
                mapped >> 20,
                regions.len(),
                unlocked_chunks,
                skipped_locked,
                bounded,
                aborted,
                changed,
                unconfirmed,
                ms,
                trims,
                total_released >> 20,
            );
            crate::host::trail(|| {
                format!("driver shader cache trimmed: {} MB -> {} MB of {} MB mapped ({ms} ms)", before >> 20, after >> 20, mapped >> 20)
            });
        }
        #[cfg(not(feature = "diagnostics"))]
        {
            let trims = TRIMS[0].fetch_add(1, Ordering::Relaxed) + 1;
            let _ = TRIMS[1].fetch_add(unlocked_bytes, Ordering::Relaxed);
            tracing::info!(
                "driver shader cache trimmed: {} MB unlocked of {} MB mapped ({} regions, {} chunks, locked skipped={}, bounded={}, aborted={}, changed={}, unconfirmed={}, {} ms, trims={})",
                unlocked_bytes >> 20,
                mapped >> 20,
                regions.len(),
                unlocked_chunks,
                skipped_locked,
                bounded,
                aborted,
                changed,
                unconfirmed,
                ms,
                trims,
            );
            crate::host::trail(|| {
                format!("driver shader cache trimmed: {} MB unlocked of {} MB mapped ({ms} ms)", unlocked_bytes >> 20, mapped >> 20)
            });
        }
    };

    if std::thread::Builder::new().name("victory-driver-trim".into()).spawn(work).is_err() {
        TRIMMED.store(false, Ordering::Relaxed);
        RUNNING.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_region(base: usize, len: usize) -> CacheRegion {
        CacheRegion {
            allocation_base: base,
            base,
            len,
            path: r"\device\harddiskvolume3\users\test\appdata\local\nvidia\dxcache\abcd1234.nvph".to_owned(),
            vendor: CacheVendor::Nvidia,
        }
    }

    fn mapping_of(region: &CacheRegion) -> MappingNow {
        MappingNow {
            allocation_base: region.allocation_base,
            base: region.base,
            len: region.len,
            committed: true,
            mapped: true,
            path: Some(region.path.clone()),
        }
    }

    #[test]
    fn driver_trim_is_off_unless_asked_for() {
        assert!(!driver_trim_enabled(None));
        assert!(!driver_trim_enabled(Some("")));
        assert!(!driver_trim_enabled(Some("0")));
        assert!(!driver_trim_enabled(Some(" 0 ")));
        assert!(!driver_trim_enabled(Some("true")));
        assert!(!driver_trim_enabled(Some("on")));
        assert!(driver_trim_enabled(Some("1")));
        assert!(driver_trim_enabled(Some(" 1 ")));
    }

    #[test]
    fn cache_paths_follow_the_vendor_allow_list_only() {
        assert_eq!(
            cache_vendor_of_path(
                r"\Device\HarddiskVolume3\Users\Test\AppData\LocalLow\NVIDIA\PerDriverVersion\DXCache\abcd1234.nvph"
            ),
            Some(CacheVendor::Nvidia)
        );
        assert_eq!(
            cache_vendor_of_path(r"C:/Users/Test/AppData/Local/NVIDIA/DXCache/cache.bin"),
            Some(CacheVendor::Nvidia)
        );
        assert_eq!(
            cache_vendor_of_path(r"C:\Users\Test\AppData\Local\AMD\DxCache\shader.bin"),
            Some(CacheVendor::Amd)
        );
        assert_eq!(
            cache_vendor_of_path(r"C:\Users\Test\AppData\Local\AMD\AmdDxCache\shader.bin"),
            Some(CacheVendor::Amd)
        );
        assert_eq!(
            cache_vendor_of_path(r"C:\Users\Test\AppData\Local\Intel\ShaderCache\cache.db"),
            Some(CacheVendor::Intel)
        );
        // A `.bin`/`.db`/`.cache` outside an allow-listed directory is not a
        // driver shader cache, however it is named.
        assert_eq!(cache_vendor_of_path(r"C:\Users\Test\AppData\Local\D3DSCache\fdd168019f5c2672\6F75932F.dxcache"), None);
        assert_eq!(cache_vendor_of_path(r"C:\Users\Test\AppData\Local\victory\pipelines\host-pipelines.bin"), None);
        assert_eq!(cache_vendor_of_path(r"C:\Users\Test\AppData\Local\NVIDIA\Other\cache.bin"), None);
        assert_eq!(cache_vendor_of_path(r"C:\Users\Test\AppData\Local\AMD\OtherCache\cache.bin"), None);
        assert_eq!(cache_vendor_of_path(r"C:\Windows\System32\d3d12.dll"), None);
    }

    #[test]
    fn only_the_host_adapters_own_vendor_is_trimmed() {
        assert!(matches_host_vendor(CacheVendor::Nvidia, GpuVendor::Nvidia));
        assert!(matches_host_vendor(CacheVendor::Amd, GpuVendor::Amd));
        assert!(matches_host_vendor(CacheVendor::Intel, GpuVendor::Intel));
        assert!(!matches_host_vendor(CacheVendor::Nvidia, GpuVendor::Amd));
        assert!(!matches_host_vendor(CacheVendor::Amd, GpuVendor::Nvidia));
        assert!(!matches_host_vendor(CacheVendor::Intel, GpuVendor::Other(0x1234)));
    }

    #[test]
    fn cache_regions_ignore_small_and_unlisted_files_and_sort_by_address() {
        let listed = Some((CacheVendor::Nvidia, r"\device\harddiskvolume3\nvidia\dxcache\a.nvph".to_owned()));
        let regions = cache_regions([
            MappedFile { allocation_base: 0x1000, cache: listed.clone(), total_bytes: 4 << 20, regions: vec![(0x1000, 4 << 20)] },
            MappedFile { allocation_base: 0x2000, cache: None, total_bytes: 512 << 20, regions: vec![(0x2000, 512 << 20)] },
            MappedFile {
                allocation_base: 0x5000_0000,
                cache: listed,
                total_bytes: 128 << 20,
                regions: vec![(0x9000_0000, 64 << 20), (0x5000_0000, 64 << 20)],
            },
        ]);
        assert_eq!(regions.iter().map(|region| region.base).collect::<Vec<_>>(), vec![0x5000_0000, 0x9000_0000]);
        assert!(regions.iter().all(|region| region.vendor == CacheVendor::Nvidia));
    }

    #[test]
    fn unlock_slices_chunks_large_regions_cleanly() {
        let slices = unlock_slices(&[cache_region(0x1000_0000, 150 << 20), cache_region(0x8000_0000, 32 << 20)], UNLOCK_CHUNK);
        assert_eq!(
            slices,
            vec![(0x1000_0000, 64 << 20), (0x1400_0000, 64 << 20), (0x1800_0000, 22 << 20), (0x8000_0000, 32 << 20)]
        );
    }

    #[test]
    fn effective_quiet_ms_enforces_five_second_floor() {
        assert_eq!(effective_quiet_ms(2_000), 5_000);
        assert_eq!(effective_quiet_ms(5_000), 5_000);
        assert_eq!(effective_quiet_ms(10_000), 10_000);
        assert_eq!(effective_quiet_ms(300_000), 300_000);
    }

    #[test]
    fn revalidation_accepts_the_unchanged_mapping() {
        let region = cache_region(0x7000_0000, 128 << 20);
        let now = mapping_of(&region);
        assert!(chunk_still_ours(&region, (region.base, UNLOCK_CHUNK), &now));
        let second = region.base + UNLOCK_CHUNK;
        assert!(chunk_still_ours(&region, (second, UNLOCK_CHUNK), &now));
        // The tail step is shorter than a full chunk.
        assert!(chunk_still_ours(&region, (second, 22 << 20), &now));
    }

    #[test]
    fn revalidation_refuses_any_changed_region_description() {
        let region = cache_region(0x7000_0000, 128 << 20);
        let chunk = (region.base, UNLOCK_CHUNK);

        let mut unmapped = mapping_of(&region);
        unmapped.committed = false;
        assert!(!chunk_still_ours(&region, chunk, &unmapped));

        let mut private = mapping_of(&region);
        private.mapped = false;
        private.path = None;
        assert!(!chunk_still_ours(&region, chunk, &private));

        let mut another_file = mapping_of(&region);
        another_file.path = Some(r"\device\harddiskvolume3\users\test\appdata\local\amd\dxcache\other.bin".to_owned());
        assert!(!chunk_still_ours(&region, chunk, &another_file));

        let mut unnamed = mapping_of(&region);
        unnamed.path = None;
        assert!(!chunk_still_ours(&region, chunk, &unnamed));

        let mut moved = mapping_of(&region);
        moved.base += 0x1000;
        assert!(!chunk_still_ours(&region, chunk, &moved));

        let mut resized = mapping_of(&region);
        resized.len /= 2;
        assert!(!chunk_still_ours(&region, chunk, &resized));

        let mut another_view = mapping_of(&region);
        another_view.allocation_base += 0x1_0000;
        assert!(!chunk_still_ours(&region, chunk, &another_view));
    }

    #[test]
    fn revalidation_refuses_a_step_outside_the_recorded_region() {
        let region = cache_region(0x7000_0000, 128 << 20);
        let now = mapping_of(&region);
        // A step that starts in the region but runs past its end.
        let past_end = (region.base + region.len - 4096, 8192);
        assert!(!chunk_still_ours(&region, past_end, &now));
        // A step before it.
        assert!(!chunk_still_ours(&region, (region.base - 4096, 4096), &now));
    }

    #[test]
    fn a_private_allocation_is_not_a_driver_cache_mapping() {
        // Real `VirtualQuery`/`K32GetMappedFileNameW`, no driver needed: a
        // committed private buffer is not a mapped file, so the re-validation
        // refuses it and it would never reach `VirtualUnlock`.
        let buffer = vec![0u8; 64 << 10];
        let at = buffer.as_ptr() as usize;
        let now = mapping_now(at);
        assert!(now.committed, "{now:?}");
        assert!(!now.mapped, "{now:?}");
        assert_eq!(now.path, None);
        let recorded = cache_region(now.base, now.len);
        assert!(!chunk_still_ours(&recorded, (now.base, 4096), &now));
        // A private page is not `VirtualLock`ed, so the lock guard itself is
        // open; the mapping guard above is what stops the step.
        assert_eq!(chunk_has_locked_page(at, 4096), Some(false));
    }

    #[test]
    fn a_mapped_file_that_is_not_a_vendor_cache_is_never_unlocked() {
        // A real file mapping of our own, again with no driver involved: the
        // mapping is `MEM_MAPPED` and named, but its path is not an
        // allow-listed driver cache, so it is never a recorded region.
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
        };

        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("cache.bin");
        std::fs::write(&path, vec![0u8; 64 << 10]).expect("write the temp file");
        let file = std::fs::File::open(&path).expect("open the temp file");
        // SAFETY: a read-only mapping of a file the test owns and keeps open.
        let mapping = unsafe { CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null()) };
        assert!(!mapping.is_null(), "CreateFileMappingW failed");
        // SAFETY: the mapping handle is live and the view is unmapped below.
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
        assert!(!view.Value.is_null(), "MapViewOfFile failed");
        let now = mapping_now(view.Value as usize);
        assert!(now.committed && now.mapped, "{now:?}");
        let mapped_path = now.path.clone().expect("the mapped file is named");
        assert_eq!(cache_vendor_of_path(&mapped_path), None, "{mapped_path}");
        let recorded = cache_region(now.base, now.len);
        assert!(!chunk_still_ours(&recorded, (now.base, 4096), &now));
        // SAFETY: the view and mapping this test created, still live.
        unsafe {
            UnmapViewOfFile(view);
            CloseHandle(mapping);
        }
        drop(file);
        drop(dir);
    }

    #[test]
    fn vendor_falls_back_to_the_adapter_name() {
        assert_eq!(vendor_of(0x10de, "NVIDIA GeForce RTX 4070 SUPER"), GpuVendor::Nvidia);
        assert_eq!(vendor_of(0x1002, "AMD Radeon RX 7900 XTX"), GpuVendor::Amd);
        assert_eq!(vendor_of(0x8086, "Intel(R) Arc(TM) A770"), GpuVendor::Intel);
        // A spoofed generic id still matches the name, the way the launcher's
        // own probe classifies the adapter.
        assert_eq!(vendor_of(0x1234, "NVIDIA GeForce RTX 3060"), GpuVendor::Nvidia);
        assert_eq!(vendor_of(0x1234, "AMD Radeon(TM) Graphics"), GpuVendor::Amd);
        assert_eq!(vendor_of(0x1234, "Some Unknown GPU"), GpuVendor::Other(0x1234));
    }
}
