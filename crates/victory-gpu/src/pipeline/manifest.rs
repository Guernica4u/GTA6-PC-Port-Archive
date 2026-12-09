//! The warm manifest: the host pipelines earlier runs and warms made, by the
//! title pipeline keys `known-pipelines.bin` holds.
//!
//! A warm start re-derived every row of `known-pipelines.bin` into hex keys (a
//! BLAKE3 per row over the stages and shader hashes it names) only to find
//! which of the title's pipelines are already made. The manifest keeps what
//! such a pass needs beside the *first 16 bytes of each row*: the row's
//! canonical title key, its replacement-aware warm key, and the name of its
//! blob in the host pipeline library. [`super::known::entries`] and the
//! title's pipeline book seed their index from it and only derive the rows
//! appended since it was written, so a warm start does not re-parse the whole
//! catalog into 16-hex-digit keys.
//!
//! It is keyed on what a library blob's name and the title's pipelines depend
//! on besides the row's own bytes: the title executable, the switches that
//! change a host root signature or the set of pipelines, the active shader
//! replacements, the static sampler order, the translator's build and settings,
//! the driver and the D3D12 runtime. A manifest of another key space (another
//! build, driver, GPU, exe or replacements) is never read: it is ignored, and
//! the next save replaces it.
//!
//! The file only ever names title pipelines and library blobs; it holds no
//! shader code (`known-shaders.bin` does and stays in the cache folder).
//!
//! `VICTORY_WARM_MANIFEST=0` turns it off (neither read nor written). A file
//! with a torn end is read up to its last whole row; a missing or malformed
//! blob name leaves that name unknown and the row otherwise usable. The
//! length of `known-pipelines.bin` when the manifest was written is kept: a
//! book that is now shorter has lost rows (deleted, cut short) and the
//! manifest does not seed it, as their keys would otherwise look known and
//! never be written again.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::Shader;
use super::host::GraphicsState;
use super::known;

/// The manifest's name beside the pipeline library and the book's files.
pub(super) const FILE: &str = "warm-manifest.bin";

/// Magic (a file of another name or a torn-off head is not ours).
const MAGIC: [u8; 4] = *b"RVM1";
/// Bumped when the row layout changes. A manifest of another version is
/// ignored, as is one keyed on another title/driver/... ([`identity`]).
const VERSION: u32 = 1;
/// Magic, version, identity, the book's length when written, row count.
const HEADER: usize = 4 + 4 + 32 + 8 + 4;
/// A row: the pipeline's 16-byte key, its warm key, its library blob name (32
/// lowercase hex ASCII) and flags.
const ROW: usize = 16 + 16 + 32 + 1;
/// Rows in one manifest, at most. A title has 100,000 or so pipelines; more is
/// a corrupt file, not one of the title's (the bound also caps the read).
pub(super) const MAX_ROWS: usize = 200_000;
/// Bytes in one manifest, at most.
const MAX_BYTES: u64 = (HEADER + MAX_ROWS * ROW) as u64;
/// The row's pipeline is compute (else graphics).
const FLAG_COMPUTE: u8 = 1;
/// The row's pipeline is a pass over the screen ([`GraphicsState::screen_pass`]).
const FLAG_SCREEN: u8 = 2;
/// The row's pipeline is mesh-shaded (graphics without vertex input).
const FLAG_MESH: u8 = 4;
/// The row's library blob name is known (it was made on a host that keeps a
/// library); without it the row names no blob.
const FLAG_BLOB: u8 = 8;

/// `VICTORY_WARM_MANIFEST=0`: not read or written. Anything else (unset too)
/// keeps it on.
fn enabled_from(value: Option<&str>) -> bool {
    !value.is_some_and(|v| v.trim() == "0")
}

fn value() -> Option<String> {
    std::env::var("VICTORY_WARM_MANIFEST").ok()
}

/// Whether the manifest is read and written now (see [`enabled_from`]).
fn enabled() -> bool {
    enabled_from(value().as_deref())
}

fn hex16(text: &str) -> Option<[u8; 16]> {
    known::hex_to_16(text)
}

/// The 32 hex digits of a row key, as the keys in the other files are.
pub(super) fn hex16_string(bytes: &[u8; 16]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 32];
    for (at, byte) in bytes.iter().enumerate() {
        out[2 * at] = DIGITS[usize::from(byte >> 4)];
        out[2 * at + 1] = DIGITS[usize::from(byte & 0xf)];
    }
    // The table is ASCII, so the bytes are a `str`.
    String::from_utf8(out.to_vec()).expect("hex digits are ASCII")
}

/// A library pipeline name (`library::name`: 32 lowercase hex digits) as a
/// row holds it. `None` when it is not one, so a malformed name is left out
/// rather than kept for a file to carry.
pub(super) fn blob_name(name: &str) -> Option<[u8; 32]> {
    let bytes = name.as_bytes();
    let valid = bytes.len() == 32
        && bytes
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
    valid.then(|| bytes.try_into().expect("32 bytes"))
}

/// One row: a title pipeline and what a warm needs to know of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Row {
    /// The canonical, replacement-independent pipeline key (32 hex digits).
    pub(super) title_key: [u8; 16],
    /// The replacement-aware warm key (32 hex digits); zero when unknown.
    pub(super) warm_key: [u8; 16],
    /// The name of its blob in the host pipeline library, when it has one.
    pub(super) blob: Option<[u8; 32]>,
    pub(super) flags: u8,
}

impl Row {
    fn compute(&self) -> bool {
        self.flags & FLAG_COMPUTE != 0
    }

    /// A row whose warm key is known can seed the book; one without is only a
    /// blob name (see [`Seed`]).
    fn warmed(&self) -> bool {
        self.warm_key != [0; 16]
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.title_key);
        out.extend(self.warm_key);
        match self.blob {
            Some(blob) => out.extend(blob),
            None => out.extend([b'0'; 32]),
        }
        out.push(if self.blob.is_some() {
            self.flags | FLAG_BLOB
        } else {
            self.flags & !FLAG_BLOB
        });
    }

    fn parse(bytes: &[u8; ROW]) -> Row {
        let title_key = bytes[..16].try_into().expect("16 bytes");
        let warm_key = bytes[16..32].try_into().expect("16 bytes");
        let mut flags = bytes[64];
        // A malformed or absent name is tolerated: the row keeps its keys and
        // no blob. (A file from a writer that did not know the blob yet has
        // zeros there.)
        let blob = match std::str::from_utf8(&bytes[32..64]).ok().and_then(blob_name) {
            Some(blob) if flags & FLAG_BLOB != 0 => Some(blob),
            _ => {
                flags &= !FLAG_BLOB;
                None
            }
        };
        // [`FLAG_BLOB`] is the file's way of saying the name is there; in
        // memory `blob` says so.
        flags &= !FLAG_BLOB;
        Row {
            title_key,
            warm_key,
            blob,
            flags,
        }
    }
}

/// The whole file: an identity, the length of `known-pipelines.bin` when it
/// was written (below it the book has lost rows the manifest still names, so
/// it does not seed) and rows.
#[derive(Clone, Debug)]
pub(super) struct Manifest {
    pub(super) identity: [u8; 32],
    pub(super) book_bytes: u64,
    pub(super) rows: Vec<Row>,
}

impl Manifest {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.rows.len().min(MAX_ROWS) * ROW);
        out.extend(MAGIC);
        out.extend(VERSION.to_le_bytes());
        out.extend(self.identity);
        out.extend(self.book_bytes.to_le_bytes());
        out.extend((self.rows.len().min(MAX_ROWS) as u32).to_le_bytes());
        for row in self.rows.iter().take(MAX_ROWS) {
            row.encode(&mut out);
        }
        out
    }

    /// The manifest in `bytes`, if it is one of ours and of `identity`'s key
    /// space. A torn end is read up to its last whole row; a shorter count
    /// than the rows present ignores the rest; no failure of a row's optional
    /// fields fails the whole file.
    fn parse(bytes: &[u8], identity: &[u8; 32]) -> Option<Manifest> {
        if bytes.len() < HEADER || bytes[..4] != MAGIC {
            return None;
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes"));
        if version != VERSION {
            return None;
        }
        if bytes[8..40] != *identity {
            return None;
        }
        let book_bytes = u64::from_le_bytes(bytes[40..48].try_into().expect("8 bytes"));
        let count = u32::from_le_bytes(bytes[48..52].try_into().expect("4 bytes")) as usize;
        let whole = (bytes.len() - HEADER) / ROW;
        let count = count.min(whole).min(MAX_ROWS);
        let mut rows = Vec::with_capacity(count);
        for row in 0..count {
            let at = HEADER + row * ROW;
            let bytes: &[u8; ROW] = bytes[at..at + ROW].try_into().expect("a whole row");
            rows.push(Row::parse(bytes));
        }
        Some(Manifest {
            identity: *identity,
            book_bytes,
            rows,
        })
    }
}

/// The key space a manifest belongs to (see the module notes).
pub(super) fn identity() -> [u8; 32] {
    static IDENTITY: OnceLock<[u8; 32]> = OnceLock::new();
    *IDENTITY.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        h.update(b"victory warm manifest");
        h.update(&VERSION.to_le_bytes());
        // The translator, its settings, and what the host can do (the same key
        // the shader cache is built on).
        h.update(&crate::shader_cache::translation());
        if let Some(host) = crate::host::made_host() {
            h.update(&host.driver().to_le_bytes());
        }
        // The title: another exe (a patch, a title update) makes other
        // pipelines, and a run of another build's executable keeps another
        // library. (Bound: the exe's path, size and write time only.)
        match std::env::current_exe() {
            Ok(exe) => {
                h.update(exe.as_os_str().as_encoded_bytes());
                if let Ok(metadata) = std::fs::metadata(&exe) {
                    h.update(&metadata.len().to_le_bytes());
                    if let Ok(written) = metadata.modified()
                        && let Ok(since) = written.duration_since(std::time::UNIX_EPOCH)
                    {
                        h.update(&since.as_secs().to_le_bytes());
                    }
                }
            }
            Err(e) => {
                h.update(e.to_string().as_bytes());
            }
        }
        // Switches a host pipeline's library name and state depend on that the
        // translator's key does not already hold.
        for name in [
            "VICTORY_ROOT_SRV_DIRECT",
            "VICTORY_NVIDIA",
            "VICTORY_LEAVE_OUT",
            "VICTORY_SAMPLER_ORDER",
        ] {
            h.update(name.as_bytes());
            match std::env::var_os(name) {
                Some(value) => {
                    h.update(&[1]);
                    h.update(value.as_encoded_bytes());
                }
                None => {
                    h.update(&[0]);
                }
            }
        }
        h.update(&crate::shader_replace::fingerprint());
        h.update(&super::samplers::fingerprint());
        // The D3D12 runtime takes the directly indexed flags or refuses every
        // root signature: pipelines of another runtime are of another key space.
        match super::host::runtime_refuses(super::host::DIRECTLY_INDEXED) {
            Some(why) => {
                h.update(why.as_bytes());
            }
            None => {
                h.update(b"runtime:directly-indexed");
            }
        }
        *h.finalize().as_bytes()
    })
}

/// Reads the manifest in `dir`, if it is one of ours (identity aside; see
/// [`Manifest::parse`]).
fn read(dir: &Path) -> Option<Manifest> {
    let path = dir.join(FILE);
    let metadata = std::fs::metadata(&path).ok()?;
    if metadata.len() > MAX_BYTES {
        tracing::warn!(
            bytes = metadata.len(),
            "warm manifest is not one of ours: ignored"
        );
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    Manifest::parse(&bytes, &identity())
}

/// The rows of the manifest in `dir`, by the first 16 bytes of the
/// `known-pipelines.bin` row they came from. Seeding a pass from it is a
/// lookup per row instead of a BLAKE3 per row.
#[derive(Debug, Default)]
pub(super) struct Seed {
    /// `known-pipelines.bin` row key -> (canonical title key, warm key).
    by_row: HashMap<[u8; 16], ([u8; 16], [u8; 16])>,
}

impl Seed {
    /// The rows with a warm key, by their stored key.
    fn of(rows: &[Row]) -> Seed {
        let mut by_row = HashMap::with_capacity(rows.len());
        for row in rows.iter().filter(|row| row.warmed()) {
            by_row
                .entry(row.title_key)
                .or_insert((row.title_key, row.warm_key));
        }
        Seed { by_row }
    }

    /// The title key and warm key of the row whose stored key is `stored`.
    pub(super) fn get(&self, stored: &[u8; 16]) -> Option<([u8; 16], [u8; 16])> {
        self.by_row.get(stored).copied()
    }

    pub(super) fn len(&self) -> usize {
        self.by_row.len()
    }
}

/// The seed for the pipeline files in `dir`, read once per process. `None`
/// when the manifest is off, missing, of another key space, unreadable, or
/// older than the book (a book that lost rows must not hide their keys: every
/// one of them would look known and be left out of it).
pub(super) fn seed(dir: &Path) -> Option<Arc<Seed>> {
    static SEED: OnceLock<Option<Arc<Seed>>> = OnceLock::new();
    SEED.get_or_init(|| {
        if !enabled() {
            return None;
        }
        let manifest = read(dir)?;
        let book = book_bytes(dir);
        if book < manifest.book_bytes {
            tracing::debug!(
                book,
                when_written = manifest.book_bytes,
                "warm manifest: the book is shorter than when it was written (removed or cut short); not seeded"
            );
            return None;
        }
        let seed = Seed::of(&manifest.rows);
        tracing::debug!(
            entries = manifest.rows.len(),
            keys = seed.len(),
            "warm manifest: the book's pipeline keys are seeded from it"
        );
        Some(Arc::new(seed))
    })
    .clone()
}

/// The length of `known-pipelines.bin` in `dir` (0: not there).
fn book_bytes(dir: &Path) -> u64 {
    std::fs::metadata(dir.join(known::PIPELINES)).map_or(0, |metadata| metadata.len())
}

/// Rows of the manifest that seeding used this process (for the summary).
static SEEDED: AtomicU64 = AtomicU64::new(0);

/// Counts `rows` pipeline rows whose keys came from the manifest.
pub(super) fn note_seeded(rows: usize) {
    SEEDED.fetch_max(rows as u64, Ordering::Relaxed);
}

/// Rows seeded from the manifest this process.
pub(super) fn seeded() -> u64 {
    SEEDED.load(Ordering::Relaxed)
}

/// Host pipelines this process made, by title key, for the next manifest.
static PENDING: Mutex<Option<HashMap<[u8; 16], Row>>> = Mutex::new(None);

/// Records the host pipeline of the title pipeline `shaders` describe: its
/// library blob `blob` and its keys. Called when a host pipeline is made; the
/// next [`save`] writes the mapping down.
pub(super) fn note_made(shaders: &[Arc<Shader>], graphics: Option<&GraphicsState>, blob: &str) {
    if !enabled() {
        return;
    }
    let Some(blob) = blob_name(blob) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(blob, "warm manifest: host pipeline with a library name that is not 32 lowercase hex digits is not recorded");
        });
        return;
    };
    let title = known::title_key_for_shaders(shaders, graphics);
    let Some(title_key) = hex16(&title) else {
        return;
    };
    let warm = known::warm_key_for_shaders(&title, shaders, |hash, stage| {
        crate::shader_replace::key_digest(hash, stage).copied()
    });
    let Some(warm_key) = hex16(&warm) else {
        return;
    };
    let mut flags = 0;
    match graphics {
        None => flags |= FLAG_COMPUTE,
        Some(g) => {
            if g.screen_pass() {
                flags |= FLAG_SCREEN;
            }
        }
    }
    if shaders.iter().any(|s| s.stage == "mesh") {
        flags |= FLAG_MESH;
    }
    let row = Row {
        title_key,
        warm_key,
        blob: Some(blob),
        flags,
    };
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let pending = pending.get_or_insert_with(HashMap::new);
    if pending.len() < MAX_ROWS {
        pending.insert(title_key, row);
    }
}

/// Writes the mapping down: the manifest in `dir`, merged with what this
/// process made and with the one already there (another warm worker's), and
/// replaced when it is of another key space. Nothing is written when there is
/// nothing to say.
pub(super) fn save(dir: &Path) {
    if !enabled() {
        return;
    }
    let pending = PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    if pending.is_empty() {
        return;
    }
    let identity = identity();
    let mut rows = read(dir).map_or_else(Vec::new, |manifest| manifest.rows);
    // (A row the title's book has since replaced: the newest mapping wins.)
    let mut places: HashMap<[u8; 16], usize> = rows
        .iter()
        .enumerate()
        .map(|(at, row)| (row.title_key, at))
        .collect();
    for row in pending.into_values() {
        match places.get(&row.title_key).copied() {
            Some(at) => rows[at] = row,
            None => {
                if rows.len() < MAX_ROWS {
                    places.insert(row.title_key, rows.len());
                    rows.push(row);
                }
            }
        }
    }
    if rows.is_empty() {
        return;
    }
    rows.truncate(MAX_ROWS);
    let blobs = rows.iter().filter(|row| row.blob.is_some()).count();
    let computes = rows.iter().filter(|row| row.compute()).count();
    let manifest = Manifest {
        identity,
        book_bytes: book_bytes(dir),
        rows,
    };
    if let Err(e) = super::library::write_atomically(&dir.join(FILE), &manifest.encode()) {
        tracing::warn!(error = %e, file = FILE, "warm manifest not saved");
        return;
    }
    tracing::info!(
        entries = manifest.rows.len(),
        blobs,
        computes,
        seeded = seeded(),
        priority_inherited = super::make::priority_inherited(),
        "warm manifest saved"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: u8, warmed: bool) -> Row {
        let mut title_key = [0u8; 16];
        title_key[0] = n;
        let mut warm_key = [0u8; 16];
        warm_key[0] = if warmed { n.wrapping_add(1) } else { 0 };
        let mut blob = [b'a'; 32];
        blob[0] = b'0';
        blob[1] = b'1';
        Row {
            title_key,
            warm_key,
            blob: Some(blob),
            flags: FLAG_COMPUTE,
        }
    }

    const IDENTITY: [u8; 32] = [7; 32];

    fn manifest() -> Manifest {
        Manifest {
            identity: IDENTITY,
            book_bytes: 12_345,
            rows: vec![row(1, true), row(2, false), row(3, true)],
        }
    }

    #[test]
    fn a_manifest_comes_back_as_it_was() {
        let written = manifest();
        let bytes = written.encode();
        assert_eq!(bytes.len(), HEADER + 3 * ROW);
        let read = Manifest::parse(&bytes, &IDENTITY).expect("one of ours");
        assert_eq!(read.rows, written.rows);
        assert_eq!(read.identity, IDENTITY);
        assert_eq!(read.book_bytes, written.book_bytes);
    }

    #[test]
    fn another_key_space_or_version_is_ignored() {
        let bytes = manifest().encode();
        // Another identity (another exe, driver, translator, replacements...).
        assert!(Manifest::parse(&bytes, &[8; 32]).is_none());
        // Another version of the file's layout.
        let mut other = bytes.clone();
        other[4..8].copy_from_slice(&(VERSION + 1).to_le_bytes());
        assert!(Manifest::parse(&other, &IDENTITY).is_none());
        // Another file's head.
        let mut other = bytes.clone();
        other[..4].copy_from_slice(b"NOPE");
        assert!(Manifest::parse(&other, &IDENTITY).is_none());
        // A file too short to hold the header: nothing to read.
        assert!(Manifest::parse(&bytes[..HEADER - 1], &IDENTITY).is_none());
    }

    #[test]
    fn a_torn_or_overstated_end_is_tolerated() {
        let bytes = manifest().encode();
        // A torn last row: read the whole rows before it.
        let torn =
            Manifest::parse(&bytes[..bytes.len() - 7], &IDENTITY).expect("read up to the tear");
        assert_eq!(torn.rows, manifest().rows[..2].to_vec());
        // A count larger than the rows present: the same.
        let mut overstated = bytes[..HEADER + 2 * ROW].to_vec();
        overstated[48..52].copy_from_slice(&9u32.to_le_bytes());
        let read = Manifest::parse(&overstated, &IDENTITY).expect("read what is there");
        assert_eq!(read.rows, manifest().rows[..2].to_vec());
        assert_eq!(read.book_bytes, manifest().book_bytes);
        // A count of zero is an empty manifest, not a failure.
        let mut empty = bytes[..HEADER].to_vec();
        empty[48..52].copy_from_slice(&0u32.to_le_bytes());
        assert!(Manifest::parse(&empty, &IDENTITY).is_some_and(|m| m.rows.is_empty()));
    }

    #[test]
    fn a_malformed_blob_name_is_left_out_and_the_keys_survive() {
        // A writer whose name is not 32 lowercase hex digits never records one.
        const NAME: &str = "0123456789abcdef0123456789abcdef";
        assert!(blob_name("").is_none());
        assert!(blob_name("abc").is_none());
        assert!(blob_name(&"A".repeat(32)).is_none());
        assert!(blob_name(&"g".repeat(32)).is_none());
        assert!(blob_name(&"0".repeat(33)).is_none());
        let name = blob_name(NAME).expect("32 lowercase hex digits");
        assert_eq!(&name[..], NAME.as_bytes());

        // A row in the file with a name that is not one: its keys are read,
        // its blob left unknown.
        let mut bytes = manifest().encode();
        bytes[HEADER + 32..HEADER + 64].copy_from_slice(b"NOT A LIBRARY BLOB NAME 00000000");
        let read = Manifest::parse(&bytes, &IDENTITY).expect("still one of ours");
        assert_eq!(read.rows[0].title_key, row(1, true).title_key);
        assert_eq!(read.rows[0].warm_key, row(1, true).warm_key);
        assert_eq!(read.rows[0].blob, None);
        assert_eq!(read.rows[1].blob, Some(row(2, false).blob.unwrap()));
    }

    #[test]
    fn a_seed_answers_by_the_books_row_key() {
        let seed = Seed::of(&manifest().rows);
        // The warmed rows are answered; a row without a warm key is not.
        assert_eq!(seed.len(), 2);
        assert_eq!(
            seed.get(&row(1, true).title_key),
            Some((row(1, true).title_key, row(1, true).warm_key))
        );
        assert_eq!(
            seed.get(&row(3, true).title_key),
            Some((row(3, true).title_key, row(3, true).warm_key))
        );
        assert_eq!(seed.get(&row(2, false).title_key), None);
        // A key the book does not hold: not there.
        let mut unknown = [0u8; 16];
        unknown[0] = 99;
        assert_eq!(seed.get(&unknown), None);
        // The manifest of another key space seeds nothing (read is refused).
        let bytes = manifest().encode();
        assert!(Manifest::parse(&bytes, &[8; 32]).is_none());
    }

    #[test]
    fn the_manifest_is_on_by_default_and_off_with_zero() {
        assert!(enabled_from(None));
        assert!(enabled_from(Some("1")));
        assert!(enabled_from(Some("")));
        assert!(enabled_from(Some("yes")));
        assert!(!enabled_from(Some("0")));
        assert!(!enabled_from(Some(" 0 ")));
    }
}
