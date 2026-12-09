//! A store of the larger levels of textures the title streams
//! (`VICTORY_TEXTURE_STORE=<folder>`; off).
//!
//! The title streams a texture's levels smallest first, and views it from
//! the first level it holds: a new texture is blurred until its larger
//! levels have been read (its streaming, and ours of its files) and shown,
//! seconds later, and again each time it is streamed out and back in.
//! Measured (run light-1, `crate::texlate`): a slot written while its
//! memory was not there waited 8.7 s on average to be shown.
//!
//! Here, once a texture has been uploaded whole (all levels, from level 0),
//! its levels as the host lays them out are kept, in memory and in the
//! folder, under keys made of its shape and of the bytes of its smaller
//! levels: for each level `k` from which on its levels fill at least
//! `MIN_PREFIX` bytes, the digest of the memory those levels take (the
//! title lays a texture's smaller levels out first, so that is the start of
//! its memory). When a texture of that shape is later first viewed from
//! level `k` with those very bytes there, in this run or a later one, its
//! host copy is made whole at once: levels from `k` on from title memory as
//! always, the larger ones from the store, and its views show them all.
//!
//! What it assumes: two textures of one shape whose smaller levels hold the
//! same bytes (at least `MIN_PREFIX` of them) have the same larger levels.
//! A texture shown wrong would be one of two such. Files are never trimmed.
//!
//! **The cap** (`VICTORY_KEPT_MIPS_MB`, [`KEPT_CAP_MB`] by default): the most
//! bytes of kept levels the store holds in memory. Over it, the least recently
//! used go first ([`Kept::trim`]); one still handed out (a host copy being
//! made whole from it, [`find`]) is never let go, so a burst of recordings can
//! leave the store over the cap until the next insertion. `0` or `off`: no
//! cap, and [`KEPT`] bounds the memory as before. The folder and its index are
//! not trimmed: an evicted blob is read from the folder when it is next asked
//! for.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

/// Least bytes of the smaller levels a key is made of.
pub(crate) const MIN_PREFIX: u64 = 32 << 10;
/// Bytes of levels kept in memory at most when the cap is off (`0`/`off`), as
/// before the cap (the rest is read from the folder when asked).
const KEPT: u64 = 4 << 30;
/// The most bytes of kept levels the store holds in memory by default
/// ([`kept_cap`]). Uncapped, the store filled up to [`KEPT`] (4 GiB) and
/// nothing that entered memory left it for the run; a cap keeps the long
/// session's memory flat at the price of reading larger levels again when an
/// area is revisited.
const KEPT_CAP_MB: u64 = 256;

/// A texture's shape: width, height, format, levels.
pub(crate) type Shape = [u32; 4];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Key {
    shape: Shape,
    level: u32,
    digest: u128,
}

/// Levels `0..levels` of a texture as the host lays them out, by the
/// digest of the whole texture they came from.
#[derive(Clone, Copy)]
struct Entry {
    blob: u128,
    levels: u32,
}

struct Store {
    folder: PathBuf,
    index: Mutex<HashMap<Key, Entry>>,
    kept: Mutex<Kept>,
    jobs: Mutex<mpsc::Sender<Job>>,
    /// Contents given to it this run (digests of whole textures).
    seen: Mutex<std::collections::HashSet<u128>>,
}

/// Levels kept in memory, by the digest of the whole texture they came from,
/// and how they are ordered for the cap ([`Kept::trim`]).
#[derive(Default)]
struct Kept {
    entries: HashMap<u128, KeptMip>,
    bytes: u64,
    /// Counts uses: the least recently used go first when over the cap.
    tick: u64,
}

struct KeptMip {
    data: Arc<Vec<u8>>,
    /// The [`Kept::tick`] of its last use (or insertion).
    last: u64,
}

impl Kept {
    /// The levels of `blob`, its use noted (it is then the last to go when
    /// the store is over its cap).
    fn get(&mut self, blob: u128) -> Option<Arc<Vec<u8>>> {
        self.tick += 1;
        let last = self.tick;
        let mip = self.entries.get_mut(&blob)?;
        mip.last = last;
        Some(mip.data.clone())
    }

    /// Keeps `data` for `blob`: never one bigger than `cap` (it is read from
    /// the folder instead), and the least recently used let go after it.
    fn insert(&mut self, blob: u128, data: Arc<Vec<u8>>, cap: Option<u64>) {
        let len = data.len() as u64;
        match cap {
            // As before the cap: nothing that entered memory left it, and
            // once at [`KEPT`] the folder is read instead.
            None => {
                if self.bytes.saturating_add(len) > KEPT {
                    return;
                }
            }
            Some(cap) if len > cap => return,
            Some(_) => {}
        }
        self.tick += 1;
        let mip = KeptMip { data, last: self.tick };
        if let Some(old) = self.entries.insert(blob, mip) {
            self.bytes = self.bytes.saturating_sub(old.data.len() as u64);
        }
        self.bytes += len;
        self.trim(cap);
    }

    /// Lets the least recently used go until the bytes come to `cap` or less
    /// (`None`: no cap, nothing goes): never one another thread still holds
    /// (a host copy being made whole from it), which may leave the store over
    /// the cap until the next insertion.
    fn trim(&mut self, cap: Option<u64>) {
        let Some(cap) = cap else { return };
        if self.bytes <= cap {
            return;
        }
        let entries: Vec<(u128, u64, u64, bool)> = self
            .entries
            .iter()
            .map(|(&blob, mip)| (blob, mip.data.len() as u64, mip.last, Arc::strong_count(&mip.data) > 1))
            .collect();
        for blob in under_cap(&entries, cap) {
            let Some(mip) = self.entries.remove(&blob) else {
                continue;
            };
            self.bytes = self.bytes.saturating_sub(mip.data.len() as u64);
            EVICTED[0].fetch_add(1, Relaxed);
            EVICTED[1].fetch_add(mip.data.len() as u64, Relaxed);
        }
    }
}

/// Of `entries` (blob, bytes, last use, whether still handed out), those to
/// let go of for the kept bytes to come to `cap` or less: the least recently
/// used first, none still handed out ([`Kept::trim`]).
fn under_cap(entries: &[(u128, u64, u64, bool)], cap: u64) -> Vec<u128> {
    let total: u64 = entries.iter().map(|e| e.1).sum();
    if total <= cap {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..entries.len()).filter(|&i| !entries[i].3).collect();
    order.sort_unstable_by_key(|&i| (entries[i].2, entries[i].0));
    let mut left = total;
    let mut go = Vec::new();
    for i in order {
        if left <= cap {
            break;
        }
        left -= entries[i].1;
        go.push(entries[i].0);
    }
    go
}

/// `VICTORY_KEPT_MIPS_MB`: the most bytes of kept levels the store holds in
/// memory, in MiB; unset (or not a number), [`KEPT_CAP_MB`]; `0` or `off`, no
/// cap ([`KEPT`] bounds it).
fn kept_cap() -> Option<u64> {
    static CAP: OnceLock<Option<u64>> = OnceLock::new();
    *CAP.get_or_init(|| {
        let cap = parse_kept_cap(std::env::var("VICTORY_KEPT_MIPS_MB").ok().as_deref());
        match cap {
            Some(bytes) => tracing::info!(
                mb = bytes >> 20,
                "kept mip levels: no more than this held in memory (VICTORY_KEPT_MIPS_MB)"
            ),
            None => tracing::info!("kept mip levels: no cap on what is held in memory (VICTORY_KEPT_MIPS_MB=0)"),
        }
        cap
    })
}

fn parse_kept_cap(value: Option<&str>) -> Option<u64> {
    let value = value.map(str::trim).unwrap_or("");
    if value.is_empty() {
        return Some(KEPT_CAP_MB << 20);
    }
    if value == "0" || value.eq_ignore_ascii_case("off") {
        return None;
    }
    match value.parse::<u64>() {
        Ok(mb) => Some(mb.min(1 << 20) << 20),
        Err(_) => Some(KEPT_CAP_MB << 20),
    }
}

/// Since the start: kept mips let go of for the cap, and their bytes.
static EVICTED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];


/// Since the start: entries found at startup, textures kept, keys asked,
/// found, blobs read from the folder, bytes written.
pub(crate) static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

fn line_of(key: &Key, entry: &Entry) -> String {
    format!(
        "{} {} {} {} {} {:032x} {:032x} {}",
        key.shape[0], key.shape[1], key.shape[2], key.shape[3], key.level, key.digest, entry.blob, entry.levels
    )
}

fn parse_line(line: &str) -> Option<(Key, Entry)> {
    let mut p = line.split_whitespace();
    let mut n = || p.next();
    let shape = [n()?.parse().ok()?, n()?.parse().ok()?, n()?.parse().ok()?, n()?.parse().ok()?];
    let level = n()?.parse().ok()?;
    let digest = u128::from_str_radix(n()?, 16).ok()?;
    let blob = u128::from_str_radix(n()?, 16).ok()?;
    let levels = n()?.parse().ok()?;
    Some((Key { shape, level, digest }, Entry { blob, levels }))
}

fn store() -> Option<&'static Store> {
    static STORE: OnceLock<Option<Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let folder = PathBuf::from(std::env::var_os("VICTORY_TEXTURE_STORE").filter(|v| !v.is_empty() && v != "0")?);
            std::fs::create_dir_all(&folder).ok()?;
            let mut index = HashMap::new();
            if let Ok(text) = std::fs::read_to_string(folder.join("index.txt")) {
                for (key, entry) in text.lines().filter_map(parse_line) {
                    // (A blob whose file is gone is no entry.)
                    index.insert(key, entry);
                }
            }
            STATS[0].store(index.len() as u64, Relaxed);
            tracing::info!(
                folder = %folder.display(),
                keys = index.len(),
                "texture store: larger levels kept from earlier runs (VICTORY_TEXTURE_STORE)"
            );
            let (send, receive) = mpsc::channel::<Job>();
            let to = folder.clone();
            std::thread::Builder::new()
                .name("texture store".into())
                .spawn(move || {
                    let Ok(mut index) =
                        std::fs::OpenOptions::new().create(true).append(true).open(to.join("index.txt"))
                    else {
                        return;
                    };
                    for job in receive {
                        // (The store is made before this thread's first job.)
                        let Some(store) = store() else {
                            continue;
                        };
                        let Some((blob, bytes, keys)) = kept(store, job) else {
                            continue;
                        };
                        let path = to.join(format!("{blob:032x}.lv"));
                        if !path.exists() {
                            let part = to.join(format!("{blob:032x}.part"));
                            if std::fs::write(&part, &bytes[..]).is_err() || std::fs::rename(&part, &path).is_err() {
                                continue;
                            }
                            STATS[5].fetch_add(bytes.len() as u64, Relaxed);
                        }
                        let text: String = keys.iter().map(|(k, e)| line_of(k, e) + "\n").collect();
                        let _ = index.write_all(text.as_bytes());
                        let _ = index.flush();
                    }
                })
                .ok()?;
            Some(Store {
                folder,
                index: Mutex::new(index),
                kept: Mutex::new(Kept::default()),
                jobs: Mutex::new(send),
                seen: Mutex::new(std::collections::HashSet::new()),
            })
        })
        .as_ref()
}

/// Whether the store is on.
pub(crate) fn on() -> bool {
    store().is_some()
}

/// The levels a key can be made from: those from which on the levels fill
/// at least [`MIN_PREFIX`] bytes and are the start of the memory, with
/// those bytes (`level`, bytes). Not level 0: that is the whole texture.
pub(crate) fn key_levels(layout: &victory_formats::texture::Layout, mips: u32) -> Vec<(u32, u64)> {
    if layout.slices != 1 {
        return Vec::new();
    }
    (1..mips)
        .filter(|&k| crate::resource::read_from(layout, k) == k)
        .map(|k| (k, layout.bytes_from(k)))
        .filter(|&(_, bytes)| bytes >= MIN_PREFIX && bytes < layout.size)
        .collect()
}

/// A texture of `shape` was read whole: `tiled` is its memory (all levels),
/// `parts` where the host lays out each of its levels (offset, row pitch,
/// rows). Detiled and kept on the store's thread, unless that content is
/// known.
pub(crate) fn keep(shape: Shape, layout: &victory_formats::texture::Layout, tiled: &[u8], parts: Vec<(u64, u32, u32)>) {
    let Some(store) = store() else {
        return;
    };
    let blob = crate::texture::digest(tiled).0;
    if !store.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(blob) {
        return;
    }
    let job = Job { shape, layout: layout.clone(), tiled: tiled.to_vec(), parts, blob };
    let _ = store.jobs.lock().unwrap_or_else(|e| e.into_inner()).send(job);
}

/// A texture to keep ([`keep`]).
struct Job {
    shape: Shape,
    layout: victory_formats::texture::Layout,
    tiled: Vec<u8>,
    parts: Vec<(u64, u32, u32)>,
    blob: u128,
}

/// [`keep`]'s work, on the store's thread: the levels detiled as the host
/// lays them out, the keys, memory, and what goes to the folder.
fn kept(store: &Store, job: Job) -> Option<(u128, Arc<Vec<u8>>, Vec<(Key, Entry)>)> {
    let Job { shape, layout, tiled, parts, blob } = job;
    let keys = key_levels(&layout, shape[3]);
    let &(top, _) = keys.iter().max_by_key(|(k, _)| *k)?;
    let end = parts.get(top as usize)?.0 as usize;
    let made: Vec<Key> = keys
        .iter()
        .filter(|&&(_, bytes)| bytes as usize <= tiled.len())
        .map(|&(level, bytes)| Key { shape, level, digest: crate::texture::digest(&tiled[..bytes as usize]).0 })
        .collect();
    {
        let index = store.index.lock().unwrap_or_else(|e| e.into_inner());
        if made.iter().all(|k| index.contains_key(k)) {
            return None;
        }
    }
    // Levels `0..top`, the ones a key can stand for.
    let mut levels = vec![0u8; end];
    for (i, &(at, pitch, rows)) in parts.iter().take(top as usize).enumerate() {
        let (at, pitch, rows) = (at as usize, pitch as usize, rows as usize);
        let len = (pitch * rows).min(end.saturating_sub(at));
        layout.detile(&tiled, i as u32, 0, &mut levels[at..at + len], pitch, len).ok()?;
    }
    let bytes = Arc::new(levels);
    let entries: Vec<(Key, Entry)> = made.into_iter().map(|k| (k, Entry { blob, levels: k.level })).collect();
    {
        let mut index = store.index.lock().unwrap_or_else(|e| e.into_inner());
        for (k, e) in &entries {
            index.insert(*k, *e);
        }
    }
    store.kept.lock().unwrap_or_else(|e| e.into_inner()).insert(blob, bytes.clone(), kept_cap());
    STATS[1].fetch_add(1, Relaxed);
    Some((blob, bytes, entries))
}

/// The larger levels of a texture of `shape` first viewed from `level`,
/// whose memory from that level on holds `smaller`: levels `0..level` in
/// the host's layout, if the store has them.
pub(crate) fn find(shape: Shape, level: u32, smaller: &[u8]) -> Option<Arc<Vec<u8>>> {
    let store = store()?;
    STATS[2].fetch_add(1, Relaxed);
    let key = Key { shape, level, digest: crate::texture::digest(smaller).0 };
    let entry = *store.index.lock().unwrap_or_else(|e| e.into_inner()).get(&key)?;
    if entry.levels != level {
        return None;
    }
    let kept = store.kept.lock().unwrap_or_else(|e| e.into_inner()).get(entry.blob);
    let bytes = match kept {
        Some(bytes) => bytes,
        None => {
            let bytes = Arc::new(std::fs::read(store.folder.join(format!("{:032x}.lv", entry.blob))).ok()?);
            STATS[4].fetch_add(1, Relaxed);
            store.kept.lock().unwrap_or_else(|e| e.into_inner()).insert(entry.blob, bytes.clone(), kept_cap());
            bytes
        }
    };
    STATS[3].fetch_add(1, Relaxed);
    Some(bytes)
}

/// The line for the memory lines.
pub(crate) fn line() -> Option<String> {
    let store = store()?;
    let [at_start, kept, asked, found, read, written] = [0, 1, 2, 3, 4, 5].map(|i| STATS[i].load(Relaxed));
    let (held, held_count) = {
        let kept = store.kept.lock().unwrap_or_else(|e| e.into_inner());
        (kept.bytes, kept.entries.len())
    };
    let cap = match kept_cap() {
        Some(bytes) => format!("{} MB", bytes >> 20),
        None => "off".to_owned(),
    };
    let [evicted, evicted_bytes] = [0, 1].map(|i| EVICTED[i].load(Relaxed));
    Some(format!(
        "texture store (VICTORY_TEXTURE_STORE), since the start: {at_start} keys from earlier runs, {kept} textures kept \
         ({} MB written, {} MB of them held in memory of {held_count}, VICTORY_KEPT_MIPS_MB={cap}: {evicted} mips let go \
         for the cap {} MB), {asked} first views from a smaller level asked, {found} found ({read} read from the folder), \
         {} host copies made whole from it",
        written >> 20,
        held >> 20,
        evicted_bytes >> 20,
        PREFILLED.load(Relaxed)
    ))
}

/// Host copies whose larger levels a list copied from the store.
pub(crate) static PREFILLED: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_lines_read_back() {
        let key = Key { shape: [1024, 512, 71, 11], level: 3, digest: 0x0123_4567_89ab_cdef_0011_2233_4455_6677 };
        let entry = Entry { blob: 0xffee_ddcc_bbaa_9988_7766_5544_3322_1100, levels: 3 };
        let (k, e) = parse_line(&line_of(&key, &entry)).expect("a line");
        assert_eq!(k, key);
        assert_eq!((e.blob, e.levels), (entry.blob, entry.levels));
        assert!(parse_line("1 2 3").is_none());
    }

    /// The cap's numbers: unset or unreadable is the default, `0` or `off` is
    /// no cap, a number is MiB.
    #[test]
    fn the_cap_defaults_to_256_mb_and_0_or_off_are_none() {
        let default = Some(KEPT_CAP_MB << 20);
        assert_eq!(parse_kept_cap(None), default);
        assert_eq!(parse_kept_cap(Some("")), default);
        assert_eq!(parse_kept_cap(Some("  ")), default);
        assert_eq!(parse_kept_cap(Some("lots")), default);
        assert_eq!(parse_kept_cap(Some("-1")), default);
        assert_eq!(parse_kept_cap(Some("0")), None);
        assert_eq!(parse_kept_cap(Some("off")), None);
        assert_eq!(parse_kept_cap(Some(" OFF ")), None);
        assert_eq!(parse_kept_cap(Some(" 512 ")), Some(512 << 20));
        // Never overflows.
        assert_eq!(parse_kept_cap(Some("18446744073709551615")), Some(1 << 40));
    }

    /// Over the cap the least recently used go first, and none still handed
    /// out (`under_cap`'s fourth field): the store may stay over the cap.
    #[test]
    fn the_least_recently_used_go_first_until_under_the_cap() {
        let entries = [(1, 100, 1, false), (2, 100, 2, false), (3, 100, 3, false)];
        assert!(under_cap(&entries, 300).is_empty());
        assert_eq!(under_cap(&entries, 250), vec![1]);
        assert_eq!(under_cap(&entries, 150), vec![1, 2]);
        assert_eq!(under_cap(&entries, 0), vec![1, 2, 3]);
        // (Order comes from the last use, not from the list's order.)
        let entries = [(3, 100, 1, false), (2, 100, 2, false), (1, 100, 3, false)];
        assert_eq!(under_cap(&entries, 250), vec![3]);
    }

    #[test]
    fn a_blob_still_handed_out_is_never_evicted() {
        // The oldest is in use: the next ones go first.
        let entries = [(1, 100, 1, true), (2, 100, 2, false), (3, 100, 3, false)];
        assert_eq!(under_cap(&entries, 250), vec![2]);
        assert_eq!(under_cap(&entries, 100), vec![2, 3]);
        // All in use: nothing goes, whatever the cap.
        let entries = [(1, 100, 1, true), (2, 100, 2, true)];
        assert!(under_cap(&entries, 0).is_empty());
    }

    fn blob(bytes: usize) -> Arc<Vec<u8>> {
        Arc::new(vec![0u8; bytes])
    }

    /// An insertion over the cap lets the least recently used go, and a use
    /// makes a blob the last to go.
    #[test]
    fn an_insertion_over_the_cap_lets_the_least_recently_used_go() {
        let mut kept = Kept::default();
        let cap = Some(2_500);
        kept.insert(1, blob(1_000), cap);
        kept.insert(2, blob(1_000), cap);
        kept.insert(3, blob(1_000), cap);
        // 3,000 bytes over the 2,500 cap: 1 was the least recently used.
        assert_eq!(kept.entries.len(), 2);
        assert!(!kept.entries.contains_key(&1));
        assert_eq!(kept.bytes, 2_000);
        // Used, 2 is now the last to go: 3 goes for the next insertion.
        assert_eq!(kept.get(2).map(|b| b.len()), Some(1_000));
        kept.insert(4, blob(1_000), cap);
        assert!(!kept.entries.contains_key(&3));
        assert!(kept.entries.contains_key(&2));
        assert!(kept.entries.contains_key(&4));
        assert_eq!(kept.bytes, 2_000);
    }

    /// A blob bigger than the cap is not held in memory at all (the folder
    /// still has it).
    #[test]
    fn a_blob_bigger_than_the_cap_is_not_kept_in_memory() {
        let mut kept = Kept::default();
        kept.insert(1, blob(1_000), Some(500));
        assert!(kept.entries.is_empty());
        assert_eq!(kept.bytes, 0);
    }

    /// A blob another thread holds (a host copy being made whole from it, as
    /// `find` hands it out) is not evicted, though it is the oldest.
    #[test]
    fn a_blob_another_thread_holds_is_not_evicted() {
        let mut kept = Kept::default();
        let cap = Some(2_000);
        kept.insert(1, blob(1_000), cap);
        let held = kept.entries.get(&1).map(|m| m.data.clone()).expect("kept");
        kept.insert(2, blob(1_000), cap);
        kept.insert(3, blob(1_000), cap);
        // Over the cap and 1 is in use: 2, the next oldest, went instead.
        assert!(kept.entries.contains_key(&1));
        assert!(!kept.entries.contains_key(&2));
        assert_eq!(kept.bytes, 2_000);
        drop(held);
        // Held copies sorted from oldest to newest: the unheld one goes, the
        // held ones stay though the store is left over the cap.
        let mut kept = Kept::default();
        kept.insert(1, blob(1_000), None);
        kept.insert(2, blob(1_000), None);
        let held: Vec<Arc<Vec<u8>>> = [1u128, 2]
            .iter()
            .map(|&blob| kept.entries.get(&blob).map(|m| m.data.clone()).expect("kept"))
            .collect();
        kept.insert(3, blob(1_000), None);
        kept.trim(Some(1_000));
        assert_eq!(kept.entries.len(), 2);
        assert!(kept.entries.contains_key(&1) && kept.entries.contains_key(&2));
        assert!(!kept.entries.contains_key(&3));
        assert_eq!(kept.bytes, 2_000, "over the cap, as the rest is in use");
        assert_eq!(held.iter().map(|b| b.len()).sum::<usize>(), 2_000);
    }

    /// `0`/`off` (`None` from the parser) keeps everything in memory, as
    /// before the cap.
    #[test]
    fn without_a_cap_nothing_is_evicted() {
        for off in ["0", "off"] {
            let cap = parse_kept_cap(Some(off));
            assert_eq!(cap, None);
            let mut kept = Kept::default();
            kept.insert(1, blob(1_000), cap);
            kept.insert(2, blob(1_000), cap);
            kept.insert(3, blob(1_000), cap);
            kept.trim(cap);
            assert_eq!((kept.entries.len(), kept.bytes), (3, 3_000));
            // Encoding the same blob again counts once.
            kept.insert(1, blob(1_000), cap);
            assert_eq!((kept.entries.len(), kept.bytes), (3, 3_000));
        }
    }
}
