//! Importing a story save made by the PS5 version of the title (`victory import-ps5-save`).
//!
//! Both console versions write the same save *file*: an `ASAV` header (0x170 bytes) followed by
//! the packed game data. The Xbox version keeps that file in one `XGameSave` container of two
//! blobs:
//!
//! | blob | name | size | contents |
//! |------|------|------|----------|
//! | `0` | `Save Game Data` | the file | `ASAV` header + packed data, slot name (0x128) and number (0x15c) inside |
//! | `1` | `Save Game Header` | 0x128 | a few of the file's fields copied out, with two check values |
//!
//! The game lists a slot only when the header's two check values are right, so the header is
//! rebuilt here the way the game builds it. The data's own `ASAV` check (0x160) covers the slot
//! name and number, which change on import, so it is recomputed too.
//!
//! Ported from ScarlettPort's `launcher/src/ps5save.rs` (GPL-3.0-or-later, commit `762695873`,
//! "launcher: import a save from the PS5 version"). The format was checked against
//! `LilBigJP/ztrx-ps5-save-import`'s published PS5 example save and its format tools:
//!
//! * The `ASAV` check is Jenkins one-at-a-time over the header's bytes taken as *signed*, with
//!   the check field (0x160..0x164) zeroed and seed `0x4bf672ed`; the published PS5 header's
//!   own value matches this (manual test below).
//! * The `Save Game Header` check is a chained [`hash`] over its fields; it matches a real Xbox
//!   header for an unmodified container (`Player`, test below).
//! * Container folders are `<name>~<FNV-1a 64 of the name>` and a version's `manifest` holds
//!   the name, the display name and the blob names, exactly as [`xgamesave`] writes them.
//!
//! What a file must be: the *readable* `ASAV` save, i.e. what the game has mounted. The `sdimg_*`
//! files in the console's save folder are encrypted and cannot be used, and a PS5 save tool that
//! only exports the unpacked `JSAV` payload (the ztrx example's `SARC0001`) needs the payload
//! repacked with an Xbox header, which this module does not do.
//!
//! The container is written as a new version and committed with one directory rename, like
//! [`xgamesave`] does, so a crash leaves either the old version or the new one. An existing slot
//! is only written with `replace` set.
//!
//! **Not verified in-game yet**: loading the imported slot needs the title and a profile. See the
//! PR description for the manual test that used the published example save and what remains.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::modules::xuser;

/// What a save file starts with.
const MAGIC: &[u8; 4] = b"ASAV";
/// What a PS5 save tool's unpacked payload starts with (not importable, see the module docs).
const PAYLOAD_MAGIC: &[u8; 4] = b"JSAV";
/// Size of the file's own header; the packed save follows it.
pub const FILE_HEADER: usize = 0x170;
/// Size of the `Save Game Header` blob.
pub const HEADER: usize = 0x128;
/// The `Save Game Header` blob's first field.
pub const HEADER_KIND: u32 = 6;
/// Manual slots are `SARC0000` to `SARC0014`; `SARC0015` is the autosave.
pub const MANUAL_SLOTS: u32 = 15;
/// Largest data blob taken: one container update may write [`xgamesave::MAX_UPDATE`] bytes in all,
/// and the data and the header are written together.
pub const MAX_DATA: u64 = (crate::modules::xgamesave::MAX_UPDATE - HEADER) as u64;
/// Seed of the `ASAV` header's own check (0x160).
const ASAV_SEED: u32 = 0x4bf6_72ed;
/// The `ASAV` header's flag bits that say the payload is still encrypted.
const ENCRYPTED_FLAGS: u32 = 0x180;
/// The container's blobs, in order (blob `i` is the file `i`).
const BLOBS: [&str; 2] = ["Save Game Data", "Save Game Header"];
/// What a file that cannot be a save is answered with.
const NOT_A_SAVE: &str = "this is not a readable PS5 save file (it does not start with ASAV). \
    The sdimg_ files in the console's save folder are encrypted; copy the save while the game \
    has it open";

/// What an imported file says about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Save {
    /// The save's display name (UTF-16 at 0x28), e.g. `Company Cars`.
    pub title: String,
    /// The slot name stored in the file (0x128), e.g. `SARC0001`.
    pub slot_name: String,
    /// The slot number stored in the file (0x15c), counted from 0 (`SARC0000`).
    pub slot: u32,
    /// Completion percentage (an IEEE `f32` at 0x158), when it is one.
    pub completion: Option<f32>,
    /// Format version (0x04): 2 on Xbox saves, 1 on the published PS5 save.
    pub version: u32,
    /// When it was saved, in Unix seconds (0x20).
    pub saved_at: u32,
    /// Size of the data blob.
    pub size: usize,
}

/// A save written into a container folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    /// What the imported file said about itself.
    pub save: Save,
    /// The manual slot number written (0 = `SARC0000`).
    pub slot: u32,
    /// The container's folder.
    pub container: PathBuf,
    /// The version written (`v1`, `v2`, ...).
    pub version: u64,
    /// True when an older save of that slot was replaced.
    pub replaced: bool,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The game's hash for these values: Jenkins one-at-a-time over the bytes taken as signed,
/// seeded with `seed`.
pub fn hash(bytes: &[u8], seed: u32) -> u32 {
    let mut h = seed;
    for &b in bytes {
        h = h.wrapping_add(b as i8 as i32 as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_mul(9);
    h ^= h >> 11;
    h.wrapping_mul(0x8001)
}

/// The `Save Game Header` blob's own check value (its bytes 12..16), over its fields in the
/// game's order.
pub fn header_check(header: &[u8; HEADER]) -> u32 {
    [(0x10, 8), (0x24, 0x100), (0x18, 4), (0x1c, 4), (0x20, 4), (8, 4)]
        .iter()
        .fold(0, |seed, &(at, len)| {
            hash(&header[at..at + len], seed)
        })
}

/// The `ASAV` file header's own check value (its bytes 0x160..0x164), stored at 0x160.
pub fn asav_check(header: &[u8]) -> u32 {
    assert!(
        header.len() >= FILE_HEADER,
        "an ASAV header is {FILE_HEADER} bytes"
    );
    let mut bytes = header[..FILE_HEADER].to_vec();
    bytes[0x160..0x164].fill(0);
    hash(&bytes, ASAV_SEED)
}

/// The slot's name: `SARC0000` to `SARC0014` are the manual slots, `SARC0015` the autosave.
pub fn slot_name(slot: u32) -> String {
    format!("SARC{slot:04}")
}

/// The container's folder: its name and `~` with the 64-bit FNV-1a of the name, the runtime's
/// rule for every container name.
fn container_folder(name: &str) -> String {
    let fnv = name
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
    format!("{name}~{fnv:016x}")
}

/// A version's manifest: length-prefixed strings (u32 LE), the container name, the display name,
/// then the blob names.
fn manifest(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for s in [name, name].into_iter().chain(BLOBS) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn parse_manifest(bytes: &[u8]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len) as usize;
        out.push(String::from_utf8(tail.get(..len)?.to_vec()).ok()?);
        rest = &tail[len..];
    }
    (out.len() >= 2).then_some(out)
}

/// Why a file is not a save this can bring over, in words for the user.
///
/// `ASAV` magic, the file's size (the header's size fields must fit the file), that it is a story
/// save and not the settings/profile file (0x08), that it is not still encrypted (0x10), and that
/// its own check value (0x160) is right.
///
/// The size field at 0x168 is the blob's own length: the Xbox version writes that field equal to
/// the file length, the published PS5 save's header has it 35 bytes longer than the packed size
/// at 0x18 (an encryption trailer), so a readable copy is accepted by either convention and
/// [`convert`] makes 0x168 the blob's length.
pub fn inspect(file: &[u8]) -> Result<Save, String> {
    if file.len() >= 4 && &file[..4] == PAYLOAD_MAGIC {
        return Err("this is the unpacked game data (JSAV), not a readable save file. A PS5 save \
            tool exported the payload; import the ASAV file instead"
            .into());
    }
    if file.len() < FILE_HEADER || &file[..4] != MAGIC {
        return Err(NOT_A_SAVE.into());
    }
    if u32_at(file, 0x08) != 1 {
        return Err("this is the game's settings or profile file, not a save slot. Pick the file \
            named SARC and four digits"
            .into());
    }
    if u32_at(file, 0x14) as usize != FILE_HEADER {
        return Err(format!(
            "this save file has an unknown layout (header size {:#x}, expected {FILE_HEADER:#x})",
            u32_at(file, 0x14)
        ));
    }
    let len = file.len();
    let size = u32_at(file, 0x168) as usize;
    let packed = u32_at(file, 0x18) as usize;
    let unpacked = u32_at(file, 0x1c) as usize;
    // The file is whole when its own length field says so, or when the packed size (the whole
    // file, header included) does and the length field is the encrypted original's, as on the
    // published save. A length field *shorter* than the packed size is not either convention.
    if size != len && !(packed == len && size >= packed) {
        return Err(format!(
            "this save file is incomplete: its header says {size} bytes and its packed size \
             {packed}, but it is {len} bytes. It was probably copied while the game was still \
             writing it; copy it again"
        ));
    }
    if packed < FILE_HEADER || packed > len || unpacked < FILE_HEADER {
        return Err(format!(
            "this save file's sizes are inconsistent (packed {packed}, unpacked {unpacked}, \
             file {len}); copy it again"
        ));
    }
    let flags = u32_at(file, 0x10);
    if flags & ENCRYPTED_FLAGS != 0 {
        return Err(format!(
            "this save is still encrypted (header flags {flags:#x}); only the readable copy the \
             game has mounted can be imported"
        ));
    }
    let check = u32_at(file, 0x160);
    let computed = asav_check(file);
    if check != computed {
        return Err(format!(
            "this save file's checksum does not match (header {check:#010x}, computed \
             {computed:#010x}); the file is damaged. Copy it again"
        ));
    }
    let title = {
        let units: Vec<u16> = file[0x28..0x128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    };
    let slot_name = {
        let raw = &file[0x128..0x150];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        String::from_utf8_lossy(&raw[..end]).into_owned()
    };
    let completion = f32::from_bits(u32_at(file, 0x158));
    let completion = (completion.is_finite() && (0.0..=100.0).contains(&completion))
        .then_some(completion);
    Ok(Save {
        title,
        slot_name,
        slot: u32_at(file, 0x15c),
        completion,
        version: u32_at(file, 0x04),
        saved_at: u32_at(file, 0x20),
        size: file.len(),
    })
}

/// The two blobs of slot `slot` from a readable PS5 save file: the file with the slot's name and
/// number in it, and its header.
pub fn convert(file: &[u8], slot: u32) -> Result<(Vec<u8>, Vec<u8>), String> {
    inspect(file)?;
    if slot >= MANUAL_SLOTS {
        return Err(format!(
            "slot {slot} is not a manual slot; the manual slots are 0 to {}",
            MANUAL_SLOTS - 1
        ));
    }
    let name = slot_name(slot);
    let mut data = file.to_vec();
    // A readable copy can still carry the encrypted original's size field (the published PS5
    // save's 0x168 is 35 bytes longer than its packed size); the blob's own length is what the
    // container stores, so make the field say that.
    if u32_at(&data, 0x168) as usize != data.len() {
        let len = data.len() as u32;
        data[0x168..0x16c].copy_from_slice(&len.to_le_bytes());
    }
    // The container, not the data, names the slot, but the game reads both back from the data.
    data[0x128..0x150].fill(0);
    data[0x128..0x128 + name.len()].copy_from_slice(name.as_bytes());
    data[0x15c..0x160].copy_from_slice(&slot.to_le_bytes());
    // The file's check covers the two fields just changed.
    let check = asav_check(&data);
    data[0x160..0x164].copy_from_slice(&check.to_le_bytes());
    // The payload and the file's size fields are untouched.
    let mut h = [0u8; HEADER];
    h[0..4].copy_from_slice(&HEADER_KIND.to_le_bytes());
    h[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
    h[8..12].copy_from_slice(&hash(&data, 0).to_le_bytes());
    // When it was saved.
    h[0x10..0x18].copy_from_slice(&data[0x20..0x28]);
    // The field the game copies to 0x18 (slot information, not interpreted here).
    h[0x18..0x1c].copy_from_slice(&data[0x154..0x158]);
    // Packed and unpacked sizes.
    h[0x1c..0x24].copy_from_slice(&data[0x18..0x20]);
    // The display name the game shows.
    h[0x24..0x124].copy_from_slice(&data[0x28..0x128]);
    let check = header_check(&h);
    h[12..16].copy_from_slice(&check.to_le_bytes());
    Ok((data, h.to_vec()))
}

fn read_dirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

/// The folder a title's containers are in: `<saves>/<XUID:016X>/<config>`, the configuration
/// folder written to last (the user who played last). `None` when the game has not made one.
pub fn containers_dir(saves: &Path) -> Option<PathBuf> {
    let user = saves.join(format!("{:016X}", xuser::XUID));
    let newest = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.metadata().ok()?.modified().ok())
            .max()
            .or_else(|| dir.metadata().ok()?.modified().ok())
    };
    read_dirs(&user)
        .into_iter()
        .max_by_key(|config| newest(config))
}

/// True when a container name that sorts like slot `slot` is present under `containers`: its
/// folder (even a broken one), the runtime's older layout (the bare name), or a leftover.
fn taken_names(containers: &Path) -> Vec<String> {
    std::fs::read_dir(containers)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn slot_taken(names: &[String], slot: u32) -> bool {
    let name = slot_name(slot);
    let ours = container_folder(&name);
    let prefix = format!("{name}~");
    names.iter().any(|entry| {
        entry.eq_ignore_ascii_case(&ours)
            || entry.eq_ignore_ascii_case(&name)
            || (entry.len() > prefix.len()
                && entry.is_char_boundary(prefix.len())
                && entry[..prefix.len()].eq_ignore_ascii_case(&prefix))
    })
}

/// The first manual slot with no container in `containers`.
pub fn free_slot(containers: &Path) -> Option<u32> {
    let names = taken_names(containers);
    (0..MANUAL_SLOTS).find(|&slot| !slot_taken(&names, slot))
}

/// The number of the newest committed version of a container folder (`v1`, `v2`, ...), if any.
fn highest_version(container: &Path) -> Option<u64> {
    std::fs::read_dir(container)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let file = e.file_name();
            let n = file.to_string_lossy().strip_prefix('v')?.parse::<u64>().ok()?;
            // `v1`, not `v01`, `v+1` or `v0`.
            (n > 0 && file.to_string_lossy() == format!("v{n}")).then_some(n)
        })
        .max()
}

/// Removes versions older than `newest`, as the runtime does after a commit. Best effort: what is
/// left is removed by the runtime on its next read.
fn remove_older(container: &Path, newest: u64) {
    for entry in std::fs::read_dir(container).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let Some(n) = file.to_string_lossy().strip_prefix('v').and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        if n < newest && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Writes version `number` of the container in `container` and commits it with one rename, like
/// the runtime's own commits.
fn write_version(
    container: &Path,
    number: u64,
    name: &str,
    data: &[u8],
    header: &[u8],
) -> Result<(), String> {
    let io = |e: std::io::Error| format!("{}: {e}", container.display());
    // What a failed import left behind is not a save: the runtime removes it on sight too.
    for entry in std::fs::read_dir(container).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().ends_with(".new") {
            std::fs::remove_dir_all(entry.path()).map_err(io)?;
        }
    }
    let staged = container.join(format!("v{number}.new"));
    if staged.exists() {
        std::fs::remove_dir_all(&staged).map_err(io)?;
    }
    let written = std::fs::create_dir_all(&staged)
        .and_then(|()| write_synced(&staged.join("0"), data))
        .and_then(|()| write_synced(&staged.join("1"), header))
        .and_then(|()| write_synced(&staged.join("manifest"), &manifest(name)))
        .and_then(|()| std::fs::rename(&staged, container.join(format!("v{number}"))));
    if let Err(e) = written {
        // Only what this import made goes; the container folder stays when it is not empty.
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_dir(container);
        return Err(io(e));
    }
    Ok(())
}

/// The newest version of the container and its manifest's names.
fn newest_version(container: &Path) -> Result<Option<(u64, Vec<String>)>, String> {
    let Some(number) = highest_version(container) else {
        return Ok(None);
    };
    let dir = container.join(format!("v{number}"));
    let bytes = std::fs::read(dir.join("manifest"))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let names = parse_manifest(&bytes)
        .ok_or_else(|| format!("{}: the manifest does not parse", dir.display()))?;
    Ok(Some((number, names)))
}

/// Reads the two blobs of committed container `container`, checking that the name and the blob
/// names are what this module wrote (or the runtime writes).
fn read_blobs(container: &Path, name: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (number, names) = newest_version(container)?
        .ok_or_else(|| format!("{}: no committed version", container.display()))?;
    let dir = container.join(format!("v{number}"));
    let io = |e: std::io::Error| format!("{}: {e}", dir.display());
    if names.first().is_some_and(|n| n != name) {
        return Err(format!(
            "{}: the container is named {:?}, not {name:?}",
            dir.display(),
            names.first().map_or("", String::as_str)
        ));
    }
    let blobs: Vec<&String> = names.iter().skip(2).collect();
    if blobs.len() != BLOBS.len() || blobs.iter().zip(BLOBS).any(|(a, b)| a.as_str() != b) {
        return Err(format!(
            "{}: the blobs are {:?}, not {BLOBS:?}",
            dir.display(),
            blobs
        ));
    }
    let data = std::fs::read(dir.join("0")).map_err(io)?;
    let header = std::fs::read(dir.join("1")).map_err(io)?;
    Ok((data, header))
}

/// Checks that a committed container parses back the way the game reads it: the data is an
/// `ASAV` file whose check value is right and names the container, and the header repeats the
/// data's size, hash, timestamp, slot field and display name with its own check value.
pub fn verify(container: &Path) -> Result<(), String> {
    let name = container
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.split_once('~'))
        .map(|(name, _)| name.to_owned())
        .ok_or_else(|| format!("{}: not a container folder", container.display()))?;
    let (data, header) = read_blobs(container, &name)?;
    let bad = |what: &str| format!("{}: {what} does not read back", container.display());
    if data.len() < FILE_HEADER {
        return Err(bad("the data (shorter than an ASAV header)"));
    }
    if name.len() > 0x28 || &data[0x128..0x128 + name.len()] != name.as_bytes() {
        return Err(bad("the data's slot name"));
    }
    let check = |what: &str, ok: bool| -> Result<(), String> {
        if ok { Ok(()) } else { Err(bad(what)) }
    };
    check("the data's ASAV check", asav_check(&data) == u32_at(&data, 0x160))?;
    check("the data's size field", u32_at(&data, 0x168) as usize == data.len())?;
    let h: [u8; HEADER] = header
        .clone()
        .try_into()
        .map_err(|_| bad(&format!("the header blob (not {HEADER} bytes)")))?;
    check("the header's kind", u32_at(&header, 0) == HEADER_KIND)?;
    check(
        "the header's data size",
        u32_at(&header, 4) as usize == data.len(),
    )?;
    check("the header's data hash", u32_at(&header, 8) == hash(&data, 0))?;
    check("the header's check value", u32_at(&header, 12) == header_check(&h))?;
    check(
        "the header's timestamp",
        header[0x10..0x18] == data[0x20..0x28],
    )?;
    check(
        "the header's slot field",
        header[0x18..0x1c] == data[0x154..0x158],
    )?;
    check(
        "the header's sizes",
        header[0x1c..0x24] == data[0x18..0x20],
    )?;
    check(
        "the header's display name",
        header[0x24..0x124] == data[0x28..0x128],
    )?;
    Ok(())
}

/// Why `file` cannot be imported: its size as a save, or why the path cannot be read.
fn check_file(file: &Path) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(file)
        .map_err(|e| format!("{}: {e}", file.display()))?
        .len();
    if len < FILE_HEADER as u64 {
        return Err(format!("{}: {NOT_A_SAVE}", file.display()));
    }
    if len > MAX_DATA {
        return Err(format!(
            "{}: too large for a save ({} MB; a save is a few MB). An encrypted image from the \
             console cannot be imported",
            file.display(),
            len >> 20
        ));
    }
    std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))
}

/// Writes `file` (a readable PS5 save) into slot `slot`, or the first free manual slot when it is
/// `None`, under `containers`. Never overwrites a used slot unless `replace` is set, and then as
/// a new version committed with one rename.
pub fn import_into(
    file: &Path,
    containers: &Path,
    slot: Option<u32>,
    replace: bool,
) -> Result<Imported, String> {
    if replace && slot.is_none() {
        return Err("replacing a save needs the slot to replace".into());
    }
    if slot.is_some_and(|s| s >= MANUAL_SLOTS) {
        return Err(format!(
            "slot {} is not a manual slot; the manual slots are 1 to {MANUAL_SLOTS}",
            slot.unwrap_or(0) + 1
        ));
    }
    let bytes = check_file(file)?;
    let save = inspect(&bytes)?;
    let names = taken_names(containers);
    let slot = match slot {
        Some(slot) if replace => slot,
        Some(slot) if slot_taken(&names, slot) => {
            return Err(format!(
                "slot {} is already in use ({}); pick another slot or pass replace",
                slot + 1,
                containers.join(container_folder(&slot_name(slot))).display()
            ));
        }
        Some(slot) => slot,
        None => free_slot(containers).ok_or_else(|| {
            format!(
                "all {MANUAL_SLOTS} manual slots are taken; delete one in the game first, or \
                 replace one with its slot"
            )
        })?,
    };
    let (data, header) = convert(&bytes, slot)?;
    let name = slot_name(slot);
    let container = containers.join(container_folder(&name));
    let existing = highest_version(&container);
    if !replace && existing.is_some() {
        return Err(format!(
            "slot {} is already in use ({}); pick another slot or pass replace",
            slot + 1,
            container.display()
        ));
    }
    let number = existing.map_or(1, |n| n + 1);
    write_version(&container, number, &name, &data, &header)?;
    // What was written must parse back before removing older versions; a failure here is a bug,
    // not the user's file, so roll back `v{number}` and preserve any prior version.
    let verified = read_blobs(&container, &name).and_then(|(data_back, header_back)| {
        if data_back != data || header_back != header {
            return Err(format!(
                "the save was written to {} but does not read back; rolled back",
                container.display()
            ));
        }
        verify(&container)
    });
    if let Err(e) = verified {
        let _ = std::fs::remove_dir_all(container.join(format!("v{number}")));
        let _ = std::fs::remove_dir(&container);
        return Err(e);
    }
    remove_older(&container, number);
    Ok(Imported {
        save,
        slot,
        container,
        version: number,
        replaced: existing.is_some(),
    })
}

/// [`import_into`] the save folder's last-used configuration folder; what the game uses.
pub fn import(
    file: &Path,
    saves: &Path,
    slot: Option<u32>,
    replace: bool,
) -> Result<Imported, String> {
    let containers = containers_dir(saves).ok_or_else(|| {
        format!(
            "no save folder under {} yet: start the game once so it creates its saves, then \
             import again",
            saves.display()
        )
    })?;
    import_into(file, &containers, slot, replace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid() -> String {
        format!("{:016X}", xuser::XUID)
    }

    /// A readable save file of the shape the PS5 version writes, with `payload` bytes after the
    /// header. The payload is opaque here: nothing in this module unpacks it.
    fn save_file(title: &str, slot: u32, payload: usize) -> Vec<u8> {
        let mut f = vec![0u8; FILE_HEADER + payload];
        let len = f.len() as u32;
        f[..4].copy_from_slice(MAGIC);
        f[4..8].copy_from_slice(&2u32.to_le_bytes());
        f[8..12].copy_from_slice(&1u32.to_le_bytes());
        f[0x10..0x14].copy_from_slice(&0u32.to_le_bytes());
        f[0x14..0x18].copy_from_slice(&(FILE_HEADER as u32).to_le_bytes());
        f[0x18..0x1c].copy_from_slice(&len.to_le_bytes());
        f[0x1c..0x20].copy_from_slice(&len.to_le_bytes());
        f[0x20..0x24].copy_from_slice(&0x6b0c_e72fu32.to_le_bytes());
        for (i, unit) in title.encode_utf16().enumerate() {
            f[0x28 + i * 2..0x2a + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let name = slot_name(slot);
        f[0x128..0x128 + name.len()].copy_from_slice(name.as_bytes());
        f[0x154..0x158].copy_from_slice(&[0x00, 0x44, 0x64, 0x8d]);
        f[0x158..0x15c].copy_from_slice(&70.29f32.to_le_bytes());
        f[0x15c..0x160].copy_from_slice(&slot.to_le_bytes());
        f[0x168..0x16c].copy_from_slice(&len.to_le_bytes());
        for (i, b) in f[FILE_HEADER..].iter_mut().enumerate() {
            *b = (i * 37) as u8;
        }
        let check = asav_check(&f[..FILE_HEADER]);
        f[0x160..0x164].copy_from_slice(&check.to_le_bytes());
        f
    }

    /// A container folder as the runtime writes one, with `blobs` as its v1.
    fn container(containers: &Path, name: &str, blobs: (&[u8], &[u8])) -> PathBuf {
        let dir = containers.join(container_folder(name));
        let v1 = dir.join("v1");
        std::fs::create_dir_all(&v1).unwrap();
        std::fs::write(v1.join("0"), blobs.0).unwrap();
        std::fs::write(v1.join("1"), blobs.1).unwrap();
        std::fs::write(v1.join("manifest"), manifest(name)).unwrap();
        dir
    }

    /// The saves root as the title creates it, with one first-run provider folder inside.
    fn first_run(scratch: &Path) -> (PathBuf, PathBuf) {
        let containers = scratch
            .join(uid())
            .join("00000000-0000-0000-0000-00007952987a");
        std::fs::create_dir_all(&containers).unwrap();
        (scratch.to_path_buf(), containers)
    }

    /// A header the Xbox version wrote for its `Player` container: the fields that are set, and
    /// the two check values it carried (ScarlettPort's fixture, from a real Xbox save).
    fn player_header() -> ([u8; HEADER], u32) {
        let mut h = [0u8; HEADER];
        h[0..4].copy_from_slice(&6u32.to_le_bytes());
        h[4..8].copy_from_slice(&0x7dcu32.to_le_bytes());
        h[8..12].copy_from_slice(&[0xc4, 0xab, 0x47, 0x90]);
        h[0x10..0x14].copy_from_slice(&[0xac, 0x71, 0x0c, 0x6b]);
        h[0x20..0x24].copy_from_slice(&0x7dcu32.to_le_bytes());
        for (i, c) in "Player".encode_utf16().enumerate() {
            h[0x24 + i * 2..0x26 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
        (h, u32::from_le_bytes([0xc8, 0xe3, 0xfd, 0xda]))
    }

    #[test]
    fn the_games_hash_and_header_check() {
        let (h, want) = player_header();
        assert_eq!(header_check(&h), want);
        // Bytes add as signed: 0xff subtracts 1.
        assert_ne!(hash(&[0xff], 0), hash(&[0x7f], 0));
        let mut h = u32::MAX;
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        h = h.wrapping_mul(9);
        h ^= h >> 11;
        assert_eq!(hash(&[0xff], 0), h.wrapping_mul(0x8001));
    }

    #[test]
    fn slots_and_container_names_are_the_runtimes() {
        assert_eq!(slot_name(0), "SARC0000");
        assert_eq!(slot_name(4), "SARC0004");
        assert_eq!(slot_name(14), "SARC0014");
        // The names the published importer and the game's save folders use.
        assert_eq!(container_folder("SARC0001"), "SARC0001~f3a9b5e1a0576e49");
        assert_eq!(container_folder("SARC0015"), "SARC0015~f3ad35e1a05a7da0");
        assert_eq!(
            parse_manifest(&manifest("SARC0002")).unwrap(),
            ["SARC0002", "SARC0002", "Save Game Data", "Save Game Header"]
        );
    }

    #[test]
    fn a_save_is_recognised_by_its_fields() {
        let f = save_file("Company Cars", 1, 64);
        let save = inspect(&f).unwrap();
        assert_eq!(save.title, "Company Cars");
        assert_eq!(save.slot_name, "SARC0001");
        assert_eq!(save.slot, 1);
        assert_eq!(save.version, 2);
        assert_eq!(save.saved_at, 0x6b0c_e72f);
        assert_eq!(save.completion, Some(70.29));
        assert_eq!(save.size, f.len());
    }

    #[test]
    fn a_converted_save_has_the_games_fields_and_checks() {
        let f = save_file("Gear Up", 1, 64);
        let (data, header) = convert(&f, 4).unwrap();
        let h: [u8; HEADER] = header.clone().try_into().unwrap();
        assert_eq!(&data[0x128..0x130], b"SARC0004");
        assert_eq!(u32_at(&data, 0x15c), 4);
        assert_eq!(asav_check(&data), u32_at(&data, 0x160));
        assert_eq!(u32_at(&data, 0x168) as usize, data.len());
        assert_eq!(u32_at(&header, 0), HEADER_KIND);
        assert_eq!(u32_at(&header, 4) as usize, data.len());
        assert_eq!(u32_at(&header, 8), hash(&data, 0));
        assert_eq!(u32_at(&header, 12), header_check(&h));
        assert_eq!(&header[0x10..0x18], &data[0x20..0x28]);
        assert_eq!(&header[0x18..0x1c], &data[0x154..0x158]);
        assert_eq!(&header[0x1c..0x24], &data[0x18..0x20]);
        assert_eq!(&header[0x24..0x124], &data[0x28..0x128]);
        // The payload and the display name are untouched; only the slot changed.
        assert_eq!(&data[FILE_HEADER..], &f[FILE_HEADER..]);
        assert_eq!(&data[0x28..0x128], &f[0x28..0x128]);
    }

    #[test]
    fn other_files_are_refused_with_a_reason() {
        let f = save_file("Gear Up", 1, 64);
        assert!(inspect(&[0u8; 4096]).unwrap_err().contains("encrypted"));
        let mut payload = f.clone();
        payload[..4].copy_from_slice(PAYLOAD_MAGIC);
        assert!(inspect(&payload).unwrap_err().contains("JSAV"));
        let mut cut = f.clone();
        cut.truncate(FILE_HEADER + 10);
        assert!(inspect(&cut).unwrap_err().contains("incomplete"));
        let mut settings = f.clone();
        settings[8] = 2;
        assert!(inspect(&settings).unwrap_err().contains("settings"));
        let mut encrypted = f.clone();
        encrypted[0x10..0x14].copy_from_slice(&ENCRYPTED_FLAGS.to_le_bytes());
        assert!(inspect(&encrypted).unwrap_err().contains("encrypted"));
        let mut damaged = f.clone();
        damaged[0x160] ^= 1;
        assert!(inspect(&damaged).unwrap_err().contains("checksum"));
        let mut layout = f;
        layout[0x14] = 0;
        assert!(inspect(&layout).unwrap_err().contains("layout"));
        // Both size fields disagreeing with the file: a copy cut short.
        let mut short = save_file("x", 1, 64);
        let len = short.len() as u32;
        short[0x18..0x1c].copy_from_slice(&(len - 1).to_le_bytes());
        short[0x168..0x16c].copy_from_slice(&(len - 1).to_le_bytes());
        let check = asav_check(&short[..FILE_HEADER]);
        short[0x160..0x164].copy_from_slice(&check.to_le_bytes());
        assert!(inspect(&short).unwrap_err().contains("incomplete"));
        assert!(convert(&[0u8; 16], 0).unwrap_err().contains("ASAV"));
        assert!(convert(&save_file("x", 1, 8), MANUAL_SLOTS).is_err());
    }

    #[test]
    fn a_stale_size_field_is_normalised() {
        // The published PS5 save's own convention: 0x18 is the packed size of the whole file,
        // 0x168 is 35 bytes more (an encryption trailer that a readable copy does not carry).
        let mut f = save_file("Gear Up", 1, 64);
        let stale = (f.len() + 35) as u32;
        f[0x168..0x16c].copy_from_slice(&stale.to_le_bytes());
        let check = asav_check(&f[..FILE_HEADER]);
        f[0x160..0x164].copy_from_slice(&check.to_le_bytes());
        assert_eq!(inspect(&f).unwrap().size, f.len());
        let (data, header) = convert(&f, 2).unwrap();
        assert_eq!(u32_at(&data, 0x168) as usize, data.len());
        assert_eq!(asav_check(&data), u32_at(&data, 0x160));
        assert_eq!(u32_at(&header, 4) as usize, data.len());
    }

    #[test]
    fn containers_dir_is_the_last_used_configuration() {
        let scratch = tempfile::tempdir().unwrap();
        let saves = scratch.path().join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        assert_eq!(containers_dir(&saves), None);
        let user = saves.join(uid());
        let older = user.join("older");
        let newer = user.join("newer");
        std::fs::create_dir_all(&older).unwrap();
        std::fs::create_dir_all(&newer).unwrap();
        let mtime = |dir: &Path, secs: u64| {
            let file = dir.join("marker");
            std::fs::write(&file, b"x").unwrap();
            let f = std::fs::File::options().write(true).open(&file).unwrap();
            f.set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
            )
            .unwrap();
        };
        mtime(&older, 1_000);
        mtime(&newer, 2_000);
        assert_eq!(containers_dir(&saves), Some(newer));
    }

    #[test]
    fn free_slot_skips_what_is_there() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        assert_eq!(free_slot(dir), Some(0));
        container(dir, "SARC0000", (b"d", b"h"));
        assert_eq!(free_slot(dir), Some(1));
        // A folder of the runtime's older layout, and a leftover, count too.
        std::fs::create_dir_all(dir.join("SARC0001")).unwrap();
        std::fs::create_dir_all(dir.join(format!("{}.gone", container_folder("SARC0002")))).unwrap();
        assert_eq!(free_slot(dir), Some(3));
    }

    #[test]
    fn import_takes_the_first_free_slot() {
        let scratch = tempfile::tempdir().unwrap();
        let (saves, containers) = first_run(scratch.path());
        container(&containers, "SARC0000", (b"old d", b"old h"));
        let file = scratch.path().join("SARC0001");
        std::fs::write(&file, save_file("Gear Up", 1, 64)).unwrap();

        let imported = import(&file, &saves, None, false).unwrap();
        assert_eq!(imported.slot, 1);
        assert_eq!(imported.save.title, "Gear Up");
        assert_eq!(imported.version, 1);
        assert!(!imported.replaced);
        assert_eq!(
            imported.container,
            containers.join("SARC0001~f3a9b5e1a0576e49")
        );
        assert_eq!(
            std::fs::read(imported.container.join("v1").join("manifest")).unwrap(),
            manifest("SARC0001")
        );
        assert_eq!(
            std::fs::read(imported.container.join("v1").join("1"))
                .unwrap()
                .len(),
            HEADER
        );
        assert!(!imported.container.join("v1.new").exists());
        verify(&imported.container).unwrap();
        // The save that was there is untouched.
        let old = containers.join(container_folder("SARC0000")).join("v1");
        assert_eq!(std::fs::read(old.join("0")).unwrap(), b"old d");
    }

    #[test]
    fn a_used_slot_needs_replace() {
        let scratch = tempfile::tempdir().unwrap();
        let (saves, containers) = first_run(scratch.path());
        container(&containers, "SARC0002", (b"old d", b"old h"));
        let file = scratch.path().join("SARC0001");
        std::fs::write(&file, save_file("Gear Up", 1, 64)).unwrap();

        let error = import(&file, &saves, Some(2), false).unwrap_err();
        assert!(
            error.contains("already in use") && error.contains("replace"),
            "{error}"
        );
        assert!(import(&file, &saves, Some(MANUAL_SLOTS), false).is_err());

        // With replace it becomes the container's next version, committed in one rename.
        let imported = import(&file, &saves, Some(2), true).unwrap();
        assert!(imported.replaced);
        assert_eq!(imported.version, 2);
        assert!(imported.container.join("v2").is_dir());
        assert!(!imported.container.join("v1").exists());
        verify(&imported.container).unwrap();
        // The data really is the new save: its display name came from the imported file.
        let (data, _) = read_blobs(&imported.container, "SARC0002").unwrap();
        let title: Vec<u16> = data[0x28..0x128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        assert_eq!(String::from_utf16_lossy(&title), "Gear Up");
    }

    #[test]
    fn a_bad_file_or_full_slot_list_writes_nothing() {
        let scratch = tempfile::tempdir().unwrap();
        let (saves, containers) = first_run(scratch.path());
        let bad = scratch.path().join("bad");
        std::fs::write(&bad, b"not a save").unwrap();
        assert!(import(&bad, &saves, None, false).is_err());
        assert_eq!(std::fs::read_dir(&containers).unwrap().count(), 0);

        // Everything in use: no slot, and nothing written.
        for slot in 0..MANUAL_SLOTS {
            container(&containers, &slot_name(slot), (b"d", b"h"));
        }
        let file = scratch.path().join("SARC0001");
        std::fs::write(&file, save_file("Gear Up", 1, 64)).unwrap();
        let error = import(&file, &saves, None, false).unwrap_err();
        assert!(error.contains("manual slots are taken"), "{error}");
        assert_eq!(
            std::fs::read_dir(&containers).unwrap().count(),
            MANUAL_SLOTS as usize
        );
    }

    #[test]
    fn a_file_too_large_for_a_save_is_refused_unread() {
        let scratch = tempfile::tempdir().unwrap();
        let containers = scratch.path().join("containers");
        std::fs::create_dir_all(&containers).unwrap();
        let file = scratch.path().join("sdimg_SARC0000");
        let f = std::fs::File::create(&file).unwrap();
        f.set_len(MAX_DATA + 1).unwrap();
        drop(f);
        let error = import_into(&file, &containers, None, false).unwrap_err();
        assert!(error.contains("too large"), "{error}");
        assert_eq!(std::fs::read_dir(&containers).unwrap().count(), 0);
    }

    #[test]
    fn a_missing_save_folder_says_what_to_do() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("SARC0001");
        std::fs::write(&file, save_file("Gear Up", 1, 64)).unwrap();
        let error = import(&file, &scratch.path().join("saves"), None, false).unwrap_err();
        assert!(error.contains("start the game once"), "{error}");
    }

    /// The published example save (`LilBigJP/ztrx-ps5-save-import`, GPL-3.0) is a decrypted
    /// `JSAV` payload plus the save's 368-byte PS5 `ASAV` header. Not vendored: it is 1.8 MB of
    /// game data. Point `VICTORY_PS5_EXAMPLE` at a folder holding `ps5-header.bin`, `SARC0001`,
    /// `template-header.bin` and `template-1` and run:
    ///
    /// ```text
    /// VICTORY_PS5_EXAMPLE=<folder> cargo test -p victory-hle ps5save -- --ignored
    /// ```
    ///
    /// The header's own check value is the game's, so this pins the `ASAV` check formula to real
    /// data; the rest checks the fields against the example's README.
    #[test]
    #[ignore = "needs the published PS5 example save in VICTORY_PS5_EXAMPLE"]
    fn the_published_ps5_header_is_recognised() {
        let Ok(dir) = std::env::var("VICTORY_PS5_EXAMPLE") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let header = std::fs::read(dir.join("ps5-header.bin")).unwrap();
        assert_eq!(header.len(), FILE_HEADER);
        // The real save's own check value, over the real header.
        assert_eq!(asav_check(&header), u32_at(&header, 0x160));
        assert_eq!(u32_at(&header, 8), 1, "a story save");
        let units: Vec<u16> = header[0x28..0x128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        assert_eq!(String::from_utf16_lossy(&units), "Company Cars");
        assert_eq!(&header[0x128..0x130], b"SARC0001");
        assert_eq!(u32_at(&header, 0x15c), 1);
        let completion = f32::from_bits(u32_at(&header, 0x158));
        assert!((completion - 70.29).abs() < 0.01, "{completion}");

        // The example's `SARC0001` is the unpacked payload; this importer does not take it.
        let payload = std::fs::read(dir.join("SARC0001")).unwrap();
        assert_eq!(&payload[..4], PAYLOAD_MAGIC);
        assert!(inspect(&payload).unwrap_err().contains("JSAV"));

        // A readable save around the published header (its payload is opaque here) converts and
        // reads back, with the example's title, slot and completion in it. The header's own size
        // convention is kept: 0x18 is the packed size, 0x168 the encrypted original's length.
        let mut file = header.clone();
        file.resize(FILE_HEADER + 1024, 0x5a);
        let len = file.len() as u32;
        file[0x10..0x14].copy_from_slice(&0u32.to_le_bytes());
        file[0x18..0x1c].copy_from_slice(&len.to_le_bytes());
        file[0x1c..0x20].copy_from_slice(&len.to_le_bytes());
        let check = asav_check(&file[..FILE_HEADER]);
        file[0x160..0x164].copy_from_slice(&check.to_le_bytes());
        assert_ne!(u32_at(&file, 0x168) as usize, file.len(), "the stale size field");
        let save = inspect(&file).unwrap();
        assert_eq!(save.title, "Company Cars");
        assert_eq!(save.slot, 1);
        let scratch = tempfile::tempdir().unwrap();
        let containers = scratch.path().join("containers");
        std::fs::create_dir_all(&containers).unwrap();
        let path = scratch.path().join("SARC0001");
        std::fs::write(&path, &file).unwrap();
        let imported = import_into(&path, &containers, Some(4), false).unwrap();
        assert_eq!(imported.slot, 4);
        assert_eq!(imported.save.title, "Company Cars");
        verify(&imported.container).unwrap();
        assert_eq!(
            imported.container.join("v1").join("1").metadata().unwrap().len(),
            HEADER as u64
        );

        // The Xbox template files the example's converter uses are the same sizes as the blobs
        // this module writes.
        assert_eq!(std::fs::read(dir.join("template-1")).unwrap().len(), HEADER);
        assert_eq!(
            std::fs::read(dir.join("template-header.bin")).unwrap().len(),
            FILE_HEADER
        );
    }
}
