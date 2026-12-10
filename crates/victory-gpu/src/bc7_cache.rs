//! Exact-content cache of tight BC7 block rows. Disk access belongs to the
//! worker; an unavailable slot always takes the ordinary upload path.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::Instant,
};

use victory_formats::texture::{Dimension, Layout, Swizzle};

const VERSION: &[u8; 8] = b"VBC7\0\0\0\x01";
const SLOTS: usize = 64;
const MAX_ENTRY: usize = 1 << 20;
const HEADER: usize = 8 + 32 + 4 + 32;
type Key = [u8; 32];

struct Entry {
    key: Key,
    rows: Vec<u8>,
}

struct Cache {
    started: Instant,
    first_hit_us: OnceLock<u64>,
    slots: Mutex<[Option<Arc<Entry>>; SLOTS]>,
    writes: mpsc::SyncSender<Arc<Entry>>,
}

static CACHE: OnceLock<Arc<Cache>> = OnceLock::new();
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static SNAPSHOT_US: AtomicU64 = AtomicU64::new(0);
static LOOKUP_US: AtomicU64 = AtomicU64::new(0);
static STAGING_US: AtomicU64 = AtomicU64::new(0);
static DETILE_US: AtomicU64 = AtomicU64::new(0);
static READ_US: AtomicU64 = AtomicU64::new(0);
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static DISK_BYTES: AtomicU64 = AtomicU64::new(0);

/// Starts the local cache during title setup.
pub fn start(config: &victory_core::config::Config) {
    if std::env::var("VICTORY_BC7_CACHE")
        .is_ok_and(|value| value == "0" || value.eq_ignore_ascii_case("off"))
    {
        return;
    }
    let Ok(folder) = config.cache_subdir("bc7-v1") else {
        return;
    };
    let (writes, pending) = mpsc::sync_channel(4);
    let cache = Arc::new(Cache {
        started: Instant::now(),
        first_hit_us: OnceLock::new(),
        slots: Mutex::new(std::array::from_fn(|_| None)),
        writes,
    });
    let _ = std::thread::Builder::new()
        .name("BC7 cache".into())
        .spawn(move || {
            // A Windows-exclusive handle keeps two processes from maintaining
            // the same slots or cleaning up each other's temporary files.
            let Ok(_lock) = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(folder.join("writer.lock"))
            else {
                return;
            };
            load(&folder, &cache);
            for entry in pending {
                let path = path(&folder, slot(&entry.key));
                let old = path.metadata().map_or(0, |m| m.len());
                if publish(&path, &entry).is_ok() {
                    DISK_BYTES.fetch_sub(old, Relaxed);
                    DISK_BYTES.fetch_add((HEADER + entry.rows.len()) as u64, Relaxed);
                    WRITTEN.fetch_add((HEADER + entry.rows.len()) as u64, Relaxed);
                }
            }
        });
}

fn load(folder: &Path, cache: &Arc<Cache>) {
    let began = Instant::now();
    if let Ok(files) = fs::read_dir(folder) {
        for file in files.flatten() {
            if file.file_name().to_string_lossy().starts_with("bc7-part-") {
                let _ = fs::remove_file(file.path());
            }
        }
    }
    let mut bytes = 0;
    for index in 0..SLOTS {
        let path = path(folder, index);
        if let Ok(entry) = read(&path)
            && slot(&entry.key) == index
        {
            bytes += (HEADER + entry.rows.len()) as u64;
            cache.slots.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(Arc::new(entry));
        } else if fs::remove_file(&path).is_err() {
            bytes += path.metadata().map_or(0, |m| m.len());
        }
    }
    DISK_BYTES.store(bytes, Relaxed);
    READ_US.store(began.elapsed().as_micros() as u64, Relaxed);
    if CACHE.set(cache.clone()).is_ok() {
        tracing::info!(
            disk_bytes = bytes,
            "BC7 texture cache ready (VICTORY_BC7_CACHE)"
        );
    }
}

fn slot(key: &Key) -> usize {
    usize::from(key[0]) % SLOTS
}

fn path(folder: &Path, index: usize) -> PathBuf {
    folder.join(format!("{index:02}.bc7"))
}

fn read(path: &Path) -> std::io::Result<Entry> {
    use std::io::ErrorKind::InvalidData;
    let invalid = || std::io::Error::from(InvalidData);
    let mut file = File::open(path)?;
    let mut header = [0; HEADER];
    file.read_exact(&mut header)?;
    let key = header[8..40].try_into().unwrap();
    let len = u32::from_le_bytes(header[40..44].try_into().unwrap()) as usize;
    if &header[..8] != VERSION
        || !(1..=MAX_ENTRY).contains(&len)
        || file.metadata()?.len() != (HEADER + len) as u64
    {
        return Err(invalid());
    }
    let mut rows = vec![0; len];
    file.read_exact(&mut rows)?;
    if checksum(&key, &rows).as_slice() != &header[44..] {
        return Err(invalid());
    }
    Ok(Entry { key, rows })
}

fn checksum(key: &Key, rows: &[u8]) -> Key {
    let mut hash = blake3::Hasher::new();
    hash.update(key);
    hash.update(rows);
    *hash.finalize().as_bytes()
}

fn publish(path: &Path, entry: &Entry) -> std::io::Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix("bc7-part-")
        .tempfile_in(path.parent().unwrap())?;
    file.write_all(VERSION)?;
    file.write_all(&entry.key)?;
    file.write_all(&(entry.rows.len() as u32).to_le_bytes())?;
    file.write_all(&checksum(&entry.key, &entry.rows))?;
    file.write_all(&entry.rows)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn ready(layout: &Layout, format: u32, len: usize) -> bool {
    CACHE.get().is_some()
        && matches!(format, 97..=99)
        && layout.desc.dimension == Dimension::Tex2d
        && layout.desc.depth == 1
        && layout.desc.samples == 1
        && layout.desc.swizzle != Swizzle::LINEAR
        && layout.desc.block == 4
        && layout.desc.element_bytes == 16
        && layout.addressable()
        && len as u64 == layout.size
        && len <= 2 * MAX_ENTRY
}

fn key(layout: &Layout, format: u32, tiled: &[u8]) -> Key {
    let desc = layout.desc;
    let mut hash = blake3::Hasher::new();
    hash.update(VERSION);
    // Mip 0, slice 0 of a single-slice, single-sample 2D BC7 layout.
    for value in [
        format,
        desc.width,
        desc.height,
        desc.mips,
        desc.swizzle.0,
        0,
        0,
    ] {
        hash.update(&value.to_le_bytes());
    }
    hash.update(tiled);
    *hash.finalize().as_bytes()
}

pub(super) fn snapshot(dst: &mut [u8], tiled: &[u8]) {
    let began = Instant::now();
    dst.copy_from_slice(tiled);
    SNAPSHOT_US.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
}

fn stage(linear: &mut [u8], pitch: usize, row: usize, rows: &[u8]) {
    for (out, input) in linear.chunks_mut(pitch).zip(rows.chunks_exact(row)) {
        out[..row].copy_from_slice(input);
    }
}

/// Uses the cache for one mip of a complete, stable snapshot. Returns false
/// before touching staging if the footprint or source is unsupported.
pub(super) fn detile(
    layout: &Layout,
    format: u32,
    tiled: &[u8],
    linear: &mut [u8],
    pitch: usize,
    rows: usize,
) -> bool {
    CACHE
        .get()
        .is_some_and(|cache| cache.detile(layout, format, tiled, linear, pitch, rows))
}

impl Cache {
    fn detile(
        &self,
        layout: &Layout,
        format: u32,
        tiled: &[u8],
        linear: &mut [u8],
        pitch: usize,
        rows: usize,
    ) -> bool {
        let mip = &layout.mips[0];
        let row = mip.width as usize * 16;
        let len = row * rows;
        if rows != mip.height as usize
            || row > pitch
            || len > MAX_ENTRY
            || linear.len() < (rows - 1) * pitch + row
        {
            return false;
        }
        let began = Instant::now();
        let key = key(layout, format, tiled);
        let index = slot(&key);
        let entry = self
            .slots
            .try_lock()
            .ok()
            .and_then(|slots| slots[index].clone())
            .filter(|entry| entry.key == key && entry.rows.len() == len);
        LOOKUP_US.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        let (entry, miss) = if let Some(entry) = entry {
            HITS.fetch_add(1, Relaxed);
            self.first_hit_us
                .get_or_init(|| self.started.elapsed().as_micros() as u64);
            (entry, false)
        } else {
            MISSES.fetch_add(1, Relaxed);
            let began = Instant::now();
            let mut rows = vec![0; len];
            if layout.detile(tiled, 0, 0, &mut rows, row, len).is_err() {
                return false;
            }
            DETILE_US.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            (Arc::new(Entry { key, rows }), true)
        };
        let began = Instant::now();
        stage(linear, pitch, row, &entry.rows);
        STAGING_US.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        if miss && let Ok(mut slots) = self.slots.try_lock() {
            // Queue while the slot is locked so RAM and disk see updates in
            // the same order. A full queue still allows a safe in-memory hit.
            let _ = self.writes.try_send(entry.clone());
            slots[index] = Some(entry);
        }
        true
    }
}

pub(super) fn line() -> Option<String> {
    let cache = CACHE.get()?;
    Some(format!(
        "BC7_TEXTURE_CACHE hits={} misses={} snapshot_us={} lookup_us={} staging_us={} detile_us={} preload_us={} first_hit_us={} disk_bytes={} written_bytes={}",
        HITS.load(Relaxed),
        MISSES.load(Relaxed),
        SNAPSHOT_US.load(Relaxed),
        LOOKUP_US.load(Relaxed),
        STAGING_US.load(Relaxed),
        DETILE_US.load(Relaxed),
        READ_US.load(Relaxed),
        cache
            .first_hit_us
            .get()
            .map_or_else(|| "-".into(), u64::to_string),
        DISK_BYTES.load(Relaxed),
        WRITTEN.load(Relaxed)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_formats::texture::Desc;

    #[test]
    fn cached_tight_rows_match_direct_detile_in_a_padded_footprint() {
        for (width, height) in [(1, 2), (69, 37)] {
            let layout = Layout::new(&Desc {
                dimension: Dimension::Tex2d,
                width,
                height,
                depth: 1,
                mips: 1,
                element_bytes: 16,
                block: 4,
                samples: 1,
                swizzle: Swizzle::SW_64KB_S,
            })
            .unwrap();
            let pitch = 512;
            let row = width.div_ceil(4) as usize * 16;
            let rows = height.div_ceil(4) as usize;
            let mut tiled: Vec<_> = (0..layout.size).map(|i| (i / 7) as u8).collect();
            let mut direct = vec![0xA5; (rows - 1) * pitch + row];
            let mut staged = direct.clone();
            layout
                .detile(&tiled, 0, 0, &mut direct, pitch, pitch * rows)
                .unwrap();
            let (writes, pending) = mpsc::sync_channel(1);
            let cache = Cache {
                started: Instant::now(),
                first_hit_us: OnceLock::new(),
                slots: Mutex::new(std::array::from_fn(|_| None)),
                writes,
            };
            assert!(cache.detile(&layout, 98, &tiled, &mut staged, pitch, rows));
            assert_eq!(staged, direct);
            let miss = pending.try_recv().unwrap();
            assert!(cache.detile(&layout, 98, &tiled, &mut staged, pitch, rows));
            assert!(pending.try_recv().is_err());
            let original = key(&layout, 98, &tiled);
            let dir = tempfile::tempdir().unwrap();
            let path = path(dir.path(), slot(&original));
            publish(&path, &miss).unwrap();
            let hit = read(&path).unwrap();
            assert_eq!(hit.key, original);
            cache.slots.lock().unwrap()[slot(&original)] = Some(Arc::new(hit));
            staged.fill(0xA5);
            assert!(cache.detile(&layout, 98, &tiled, &mut staged, pitch, rows));
            assert_eq!(staged, direct);
            assert!(pending.try_recv().is_err());

            let source = layout.offset(0, 0, 0, 0).unwrap() as usize;
            tiled[source] ^= 1;
            assert_ne!(original, key(&layout, 98, &tiled));
            assert!(cache.detile(&layout, 98, &tiled, &mut staged, pitch, rows));
            assert_ne!(staged, direct);
            assert_ne!(pending.try_recv().unwrap().key, original);
            OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(HEADER as u64)
                .unwrap();
            assert!(read(&path).is_err());
        }
    }

    #[test]
    fn concurrent_publishers_leave_a_complete_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = path(dir.path(), 0);
        std::thread::scope(|scope| {
            for id in [0, 64] {
                let path = &path;
                scope.spawn(move || {
                    let entry = Entry {
                        key: [id; 32],
                        rows: vec![id; 16 * 1024],
                    };
                    // A concurrent Windows rename can lose to a sharing
                    // violation. In either case no partial file is published.
                    let _ = publish(path, &entry);
                });
            }
        });
        let result = read(&path).unwrap();
        assert!(result.key == [0; 32] || result.key == [64; 32]);
        assert_eq!(result.rows, vec![result.key[0]; 16 * 1024]);
    }
}
