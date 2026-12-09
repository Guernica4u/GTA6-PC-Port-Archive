//! Importing an Xbox save-tool export (`victory import-xbox-save`).
//!
//! The console keeps each save slot in an `XGameSave` container of blobs
//! ([`crate::modules::xgamesave`]); on this host that is a folder under the
//! title's saves directory, one directory per committed version. Third-party
//! save tools export containers as one `.zip` holding a `container-index.json`
//! describing what is inside plus the blob files it names. This module reads
//! that export and writes each container as a new version of the container the
//! active profile already has (or creates it), so the game's own runtime picks
//! the saves up as if they had been written here.
//!
//! # The export
//!
//! `container-index.json` is a JSON object:
//!
//! ```json
//! {
//!   "format": "xgamesave-export",
//!   "titleId": "7952987A",
//!   "containers": [
//!     {
//!       "name": "SARC0000",
//!       "displayName": "SARC0000",
//!       "blobs": [
//!         { "name": "Save Game Data",   "path": "containers/SARC0000/0", "size": 4096 },
//!         { "name": "Save Game Header", "path": "containers/SARC0000/1", "size": 296 }
//!       ]
//!     }
//!   ]
//! }
//! ```
//!
//! `titleId` may be an 8-digit hex string (an optional `0x` prefix is allowed)
//! or a number; it has to name the title whose saves are being imported, or the
//! export belongs to another game. `displayName` is optional (the container
//! name when absent), `size` is optional and, when present, has to match the
//! blob's size in the archive. The index may sit at the archive root or inside
//! one folder; blob `path`s are relative to the archive root.
//!
//! # Bounds and refusals
//!
//! An export is untrusted input. The archive and the bytes it unpacks to are
//! capped at [`MAX_EXPORT_BYTES`] (512 MiB, about the per-user save quota), the
//! entry count at [`MAX_ENTRIES`] (10,000), each blob at [`MAX_BLOB_BYTES`]
//! (256 MiB). Symbolic links are refused outright, as are path traversal,
//! duplicate container/blob names and a `titleId` that is not the active title.
//! Every blob's CRC-32 is checked before anything is written.
//!
//! # Writing
//!
//! The export is unpacked into a temporary directory first and read back to
//! verify it; only then is each container committed with the runtime's own
//! commit path (blobs into `v<N>.new`, manifest, one rename). A failure while
//! writing any container removes the versions this import wrote, so the profile
//! is left as it was instead of half updated.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::modules::xgamesave;

/// Name of the index file inside the export.
const INDEX_FILE: &str = "container-index.json";
/// Largest export archive taken (512 MiB).
pub const MAX_EXPORT_BYTES: u64 = 512 * 1024 * 1024;
/// Largest number of entries in the archive.
pub const MAX_ENTRIES: usize = 10_000;
/// Largest single blob taken from the archive (256 MiB).
pub const MAX_BLOB_BYTES: usize = 256 * 1024 * 1024;
/// Largest `container-index.json` taken.
pub const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
/// Largest number of containers in one export.
const MAX_CONTAINERS: usize = 1_024;
/// Largest number of blobs in one container.
const MAX_BLOBS_PER_CONTAINER: usize = 64;
/// Largest container/blob name, matching the runtime's own container limit.
const MAX_NAME: usize = 256;
/// Largest blob path in the index.
const MAX_PATH: usize = 1_024;
/// How deep the index JSON is allowed to nest.
const MAX_JSON_DEPTH: usize = 32;
/// How many JSON values the index may contain.
const MAX_JSON_NODES: usize = 200_000;

/// One blob the index names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobRef {
    /// The blob name the game reads (`Save Game Data`, ...).
    pub name: String,
    /// The archive entry holding the blob.
    pub path: String,
    /// The size the index claims, when it says.
    pub size: Option<u64>,
}

/// One container the index describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerRef {
    /// The runtime's exact container name (e.g. `SARC0000`).
    pub name: String,
    /// The name the save menu shows.
    pub display: String,
    /// The container's blobs, in the game's order.
    pub blobs: Vec<BlobRef>,
}

/// The parsed `container-index.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// The Xbox TitleId the export belongs to.
    pub title_id: u32,
    /// The containers in the export.
    pub containers: Vec<ContainerRef>,
}

/// A blob with its bytes, read out of the export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blob {
    /// The blob name.
    pub name: String,
    /// The blob's bytes.
    pub data: Vec<u8>,
}

/// A container with its blobs, read out of the export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    /// The runtime's exact container name.
    pub name: String,
    /// The name the save menu shows.
    pub display: String,
    /// The blobs, in the game's order.
    pub blobs: Vec<Blob>,
}

/// An export read into memory (bounded by [`MAX_EXPORT_BYTES`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    /// The Xbox TitleId the export belongs to.
    pub title_id: u32,
    /// The containers in it.
    pub containers: Vec<Container>,
    /// The bytes of all blobs together.
    pub bytes: u64,
}

/// One container written into the save folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedContainer {
    /// The container's exact name.
    pub name: String,
    /// The name the save menu shows.
    pub display: String,
    /// The version written (`v<N>`).
    pub version: u64,
}

/// What [`import`] wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    /// The Xbox TitleId of the export (the active title's).
    pub title_id: u32,
    /// The containers written, as new versions.
    pub containers: Vec<ImportedContainer>,
    /// The number of blobs written.
    pub blobs: usize,
    /// The bytes of all blobs together.
    pub bytes: u64,
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

/// A JSON value; `container-index.json` needs no more than this.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn field_any(&self, keys: &[&str]) -> Option<&Json> {
        keys.iter().find_map(|key| self.get(key))
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(text) => Some(text),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(values) => Some(values),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Int(value) if *value >= 0 => Some(*value as u64),
            _ => None,
        }
    }
}

/// Parses the JSON subset `container-index.json` uses (objects, arrays,
/// strings, integers, booleans and null), bounded in depth and node count.
fn parse_json(text: &str) -> Result<Json, String> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        at: 0,
        depth: 0,
        nodes: 0,
    };
    parser.whitespace();
    let value = parser.value()?;
    parser.whitespace();
    if parser.at != parser.bytes.len() {
        return Err(format!(
            "trailing characters at byte {} of the file",
            parser.at
        ));
    }
    Ok(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
    nodes: usize,
}

impl JsonParser<'_> {
    fn whitespace(&mut self) {
        while matches!(
            self.bytes.get(self.at).copied(),
            Some(b' ' | b'\t' | b'\n' | b'\r')
        ) {
            self.at += 1;
        }
    }

    fn count_node(&mut self) -> Result<(), String> {
        self.nodes += 1;
        if self.nodes > MAX_JSON_NODES {
            return Err("the file has too many values".to_owned());
        }
        Ok(())
    }

    fn enter(&mut self) -> Result<(), String> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("the file nests too deeply".to_owned());
        }
        self.depth += 1;
        Ok(())
    }

    fn value(&mut self) -> Result<Json, String> {
        self.count_node()?;
        match self.bytes.get(self.at).copied() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(other) => Err(format!("unexpected character {:?}", other as char)),
            None => Err("the file ends where a value is expected".to_owned()),
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        if self.bytes.get(self.at..self.at + word.len()) == Some(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(format!("expected {word} at byte {}", self.at))
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.enter()?;
        self.at += 1; // `{`
        let mut fields = Vec::new();
        self.whitespace();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            self.depth -= 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.whitespace();
            let key = self.string()?;
            self.whitespace();
            if self.bytes.get(self.at) != Some(&b':') {
                return Err(format!("expected ':' after {key:?} at byte {}", self.at));
            }
            self.at += 1;
            self.whitespace();
            let value = self.value()?;
            fields.push((key, value));
            self.whitespace();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    break;
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.at)),
            }
        }
        self.depth -= 1;
        Ok(Json::Object(fields))
    }

    fn array(&mut self) -> Result<Json, String> {
        self.enter()?;
        self.at += 1; // `[`
        let mut values = Vec::new();
        self.whitespace();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            self.depth -= 1;
            return Ok(Json::Array(values));
        }
        loop {
            self.whitespace();
            values.push(self.value()?);
            self.whitespace();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    break;
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.at)),
            }
        }
        self.depth -= 1;
        Ok(Json::Array(values))
    }

    fn string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return Err(format!("expected a string at byte {}", self.at));
        }
        self.at += 1;
        let mut out = String::new();
        let mut chunk = self.at;
        loop {
            match self.bytes.get(self.at).copied() {
                None => return Err("a string is not closed".to_owned()),
                Some(b'"') => {
                    out.push_str(self.text(chunk, self.at)?);
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    out.push_str(self.text(chunk, self.at)?);
                    self.at += 1;
                    let escape = *self
                        .bytes
                        .get(self.at)
                        .ok_or_else(|| "a string ends in a backslash".to_owned())?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        other => {
                            return Err(format!("invalid escape \\{}", other as char));
                        }
                    }
                    chunk = self.at;
                }
                Some(byte) if byte < 0x20 => {
                    return Err("a string contains a control character".to_owned());
                }
                Some(_) => self.at += 1,
            }
        }
    }

    fn text(&self, start: usize, end: usize) -> Result<&str, String> {
        std::str::from_utf8(&self.bytes[start..end])
            .map_err(|_| "a string is not valid UTF-8".to_owned())
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .bytes
            .get(self.at..self.at + 4)
            .ok_or_else(|| "a \\u escape is truncated".to_owned())?;
        let digits = std::str::from_utf8(digits).map_err(|_| "a \\u escape is invalid".to_owned())?;
        self.at += 4;
        u32::from_str_radix(digits, 16)
            .map_err(|_| format!("a \\u escape has non-hex digits ({digits:?})"))
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let first = self.hex4()?;
        let code = if (0xd800..=0xdbff).contains(&first) {
            if self.bytes.get(self.at) != Some(&b'\\') || self.bytes.get(self.at + 1) != Some(&b'u') {
                return Err("a surrogate escape has no pair".to_owned());
            }
            self.at += 2;
            let second = self.hex4()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return Err("a surrogate escape has no pair".to_owned());
            }
            0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00)
        } else {
            first
        };
        char::from_u32(code).ok_or_else(|| "invalid \\u escape".to_owned())
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.at;
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        let digits = self.at;
        while matches!(self.bytes.get(self.at).copied(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        if self.at == digits {
            return Err(format!("expected a number at byte {start}"));
        }
        if matches!(self.bytes.get(self.at).copied(), Some(b'.' | b'e' | b'E')) {
            return Err("fractional numbers are not expected here".to_owned());
        }
        let text = self.text(start, self.at)?;
        text.parse::<i64>()
            .map(Json::Int)
            .map_err(|_| format!("the number {text} is out of range"))
    }
}

/// A required string field of a JSON object.
fn string_field(object: &Json, key: &str, what: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Json::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{INDEX_FILE}: {what} has no \"{key}\" string"))
}

/// A bounded, non-empty name for a container, a blob or the save menu.
fn check_name(name: &str, what: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err(format!("{INDEX_FILE}: a {what} name is empty"));
    }
    if name.len() > MAX_NAME {
        return Err(format!(
            "{INDEX_FILE}: a {what} name is longer than {MAX_NAME} bytes"
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(format!(
            "{INDEX_FILE}: a {what} name contains a control character"
        ));
    }
    Ok(())
}

/// A blob path from the index: relative, inside the archive, no traversal.
fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > MAX_PATH {
        return Err(format!(
            "{INDEX_FILE}: a blob path is empty or longer than {MAX_PATH} bytes"
        ));
    }
    if path.chars().any(|c| c.is_control() || c == ':') {
        return Err(format!(
            "{INDEX_FILE}: the blob path {path:?} contains a control character or ':'"
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(format!(
            "{INDEX_FILE}: the blob path {path:?} is absolute; paths are relative to the archive root"
        ));
    }
    if path
        .split(['/', '\\'])
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!(
            "{INDEX_FILE}: the blob path {path:?} leaves the archive (an empty, '.' or '..' part)"
        ));
    }
    Ok(())
}

/// The Xbox TitleId the index is for.
fn parse_title_id(root: &Json) -> Result<u32, String> {
    let value = root
        .field_any(&["titleId", "TitleId", "title_id"])
        .ok_or_else(|| format!("{INDEX_FILE} has no \"titleId\""))?;
    match value {
        Json::Str(text) => {
            let text = text.trim();
            let digits = text
                .strip_prefix("0x")
                .or_else(|| text.strip_prefix("0X"))
                .unwrap_or(text);
            if digits.is_empty() || digits.len() > 8 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!(
                    "{INDEX_FILE}: \"titleId\" is not an 8-digit hex title id ({text:?})"
                ));
            }
            u32::from_str_radix(digits, 16)
                .map_err(|_| format!("{INDEX_FILE}: \"titleId\" is out of range ({text:?})"))
        }
        Json::Int(value) if (0..=i64::from(u32::MAX)).contains(value) => Ok(*value as u32),
        _ => Err(format!(
            "{INDEX_FILE}: \"titleId\" is not an 8-digit hex title id or a number"
        )),
    }
}

/// Parses `container-index.json` and checks it against the active title and
/// every bound the import promises to enforce. Pure: no file or network access.
pub fn parse_index(bytes: &[u8], expected_title_id: u32) -> Result<Index, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(format!(
            "{INDEX_FILE} is {} MiB, over the {} MiB limit",
            bytes.len() >> 20,
            MAX_INDEX_BYTES >> 20
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| format!("{INDEX_FILE} is not valid UTF-8"))?;
    let root = parse_json(text).map_err(|error| format!("{INDEX_FILE}: {error}"))?;

    let title_id = parse_title_id(&root)?;
    if title_id != expected_title_id {
        return Err(format!(
            "this export is for title {title_id:08X}, but the active title is \
             {expected_title_id:08X}; import it in that game's save folder"
        ));
    }

    let containers = root
        .get("containers")
        .and_then(Json::as_array)
        .ok_or_else(|| format!("{INDEX_FILE} has no \"containers\" array"))?;
    if containers.is_empty() {
        return Err(format!("{INDEX_FILE} lists no containers"));
    }
    if containers.len() > MAX_CONTAINERS {
        return Err(format!(
            "{INDEX_FILE} lists {} containers, over the {MAX_CONTAINERS} limit",
            containers.len()
        ));
    }

    let mut entries = containers.len();
    let mut seen_containers = HashSet::new();
    let mut seen_paths = HashSet::new();
    let mut declared_total = 0u64;
    let mut out = Vec::with_capacity(containers.len());
    for container in containers {
        let name = string_field(container, "name", "a container")?;
        check_name(&name, "container")?;
        if !xgamesave::is_valid_container_name(&name) {
            return Err(format!(
                "{INDEX_FILE}: {name:?} is not a container name the game accepts"
            ));
        }
        if !seen_containers.insert(name.clone()) {
            return Err(format!(
                "{INDEX_FILE} lists the container {name:?} twice"
            ));
        }
        let display = if let Some(value) = container.field_any(&["displayName", "display_name"]) {
            let value = value.as_str().ok_or_else(|| {
                format!("{INDEX_FILE}: container {name:?} has a non-string \"displayName\"")
            })?;
            check_name(value, "display")?;
            value.to_owned()
        } else {
            name.clone()
        };
        let blobs = container
            .get("blobs")
            .and_then(Json::as_array)
            .ok_or_else(|| format!("{INDEX_FILE}: container {name:?} has no \"blobs\" array"))?;
        if blobs.is_empty() {
            return Err(format!(
                "{INDEX_FILE}: container {name:?} lists no blobs"
            ));
        }
        if blobs.len() > MAX_BLOBS_PER_CONTAINER {
            return Err(format!(
                "{INDEX_FILE}: container {name:?} lists {} blobs, over the \
                 {MAX_BLOBS_PER_CONTAINER} limit",
                blobs.len()
            ));
        }
        entries = entries.saturating_add(blobs.len());
        if entries > MAX_ENTRIES {
            return Err(format!(
                "the export has more than {MAX_ENTRIES} entries (containers and blobs); \
                 it is not a save export"
            ));
        }
        let mut seen_blobs = HashSet::new();
        let mut blob_refs = Vec::with_capacity(blobs.len());
        for blob in blobs {
            let blob_name = string_field(blob, "name", "a blob")?;
            check_name(&blob_name, "blob")?;
            if !seen_blobs.insert(blob_name.clone()) {
                return Err(format!(
                    "{INDEX_FILE}: container {name:?} lists the blob {blob_name:?} twice"
                ));
            }
            let path = string_field(blob, "path", "a blob")?;
            let path = path.replace('\\', "/");
            check_path(&path)?;
            if !seen_paths.insert(path.clone()) {
                return Err(format!(
                    "{INDEX_FILE} names the archive entry {path:?} more than once"
                ));
            }
            let size = match blob.get("size") {
                None => None,
                Some(value) => {
                    let size = value.as_u64().ok_or_else(|| {
                        format!(
                            "{INDEX_FILE}: blob {blob_name:?} has a \"size\" that is not a \
                             positive integer"
                        )
                    })?;
                    if size > MAX_BLOB_BYTES as u64 {
                        return Err(format!(
                            "blob {blob_name:?} is {} MiB, over the {} MiB limit for one blob",
                            size >> 20,
                            MAX_BLOB_BYTES >> 20
                        ));
                    }
                    declared_total = declared_total.saturating_add(size);
                    if declared_total > MAX_EXPORT_BYTES {
                        return Err(format!(
                            "the export's blobs unpack to more than {} MiB, the limit for an \
                             export",
                            MAX_EXPORT_BYTES >> 20
                        ));
                    }
                    Some(size)
                }
            };
            blob_refs.push(BlobRef {
                name: blob_name,
                path,
                size,
            });
        }
        out.push(ContainerRef {
            name,
            display,
            blobs: blob_refs,
        });
    }
    Ok(Index {
        title_id,
        containers: out,
    })
}

// ---------------------------------------------------------------------------
// ZIP
// ---------------------------------------------------------------------------

const ZIP_LOCAL: &[u8; 4] = b"PK\x03\x04";
const ZIP_CENTRAL: &[u8; 4] = b"PK\x01\x02";
const ZIP_EOCD: &[u8; 4] = b"PK\x05\x06";
/// A ZIP64 archive says "look in the ZIP64 record" with these sentinels.
const ZIP64_SENTINEL: u32 = 0xffff_ffff;

/// One entry of the export archive (as its central directory describes it).
#[derive(Clone, Debug)]
struct Entry {
    /// Normalized (`\` -> `/`) path inside the archive.
    name: String,
    method: u16,
    crc32: u32,
    compressed: usize,
    uncompressed: usize,
    local_offset: usize,
    is_dir: bool,
}

fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Parses the archive's central directory. Bounds-checked throughout: a
/// malformed archive is an error, never a panic.
fn parse_zip(data: &[u8]) -> Result<Vec<Entry>, String> {
    if data.len() < 22 {
        return Err("the export is not a ZIP archive (it is too short)".to_owned());
    }
    // The end-of-central-directory record is in the last 65,557 bytes (its
    // comment may be up to 65,535 long).
    let earliest = data.len().saturating_sub(65_557);
    let eocd = (earliest..=data.len() - 22)
        .rev()
        .find(|&at| data.get(at..at + 4) == Some(ZIP_EOCD))
        .ok_or_else(|| {
            "the export is not a ZIP archive (no end-of-central-directory record)".to_owned()
        })?;
    let count = usize::from(read_u16(data, eocd + 10).ok_or_else(|| "malformed ZIP file".to_owned())?);
    let size = read_u32(data, eocd + 12).ok_or_else(|| "malformed ZIP file".to_owned())?;
    let offset = read_u32(data, eocd + 16).ok_or_else(|| "malformed ZIP file".to_owned())?;
    if count == usize::from(u16::MAX) || size == ZIP64_SENTINEL || offset == ZIP64_SENTINEL {
        return Err("the export is a ZIP64 archive; save exports are not ZIP64".to_owned());
    }
    let (size, offset) = (size as usize, offset as usize);
    let end = offset
        .checked_add(size)
        .filter(|&end| end <= data.len())
        .ok_or_else(|| "the export's ZIP central directory is out of bounds".to_owned())?;
    let mut entries = Vec::with_capacity(count);
    let mut at = offset;
    for _ in 0..count {
        if at.checked_add(46).is_none_or(|end| end > data.len())
            || data.get(at..at + 4) != Some(ZIP_CENTRAL)
        {
            return Err("the export's ZIP central directory is malformed".to_owned());
        }
        let flags = read_u16(data, at + 8).ok_or_else(|| "malformed ZIP entry".to_owned())?;
        let method = read_u16(data, at + 10).ok_or_else(|| "malformed ZIP entry".to_owned())?;
        let crc32 = read_u32(data, at + 16).ok_or_else(|| "malformed ZIP entry".to_owned())?;
        let compressed = read_u32(data, at + 20).ok_or_else(|| "malformed ZIP entry".to_owned())? as usize;
        let uncompressed = read_u32(data, at + 24).ok_or_else(|| "malformed ZIP entry".to_owned())? as usize;
        let name_len = usize::from(read_u16(data, at + 28).ok_or_else(|| "malformed ZIP entry".to_owned())?);
        let extra_len = usize::from(read_u16(data, at + 30).ok_or_else(|| "malformed ZIP entry".to_owned())?);
        let comment_len = usize::from(read_u16(data, at + 32).ok_or_else(|| "malformed ZIP entry".to_owned())?);
        let external = read_u32(data, at + 38).ok_or_else(|| "malformed ZIP entry".to_owned())?;
        let local_offset = read_u32(data, at + 42).ok_or_else(|| "malformed ZIP entry".to_owned())? as usize;
        if compressed == ZIP64_SENTINEL as usize || uncompressed == ZIP64_SENTINEL as usize {
            return Err("the export is a ZIP64 archive; save exports are not ZIP64".to_owned());
        }
        if flags & 1 != 0 {
            return Err("the export holds an encrypted entry; it cannot be imported".to_owned());
        }
        let name_at = at + 46;
        let name_end = name_at
            .checked_add(name_len)
            .filter(|&end| end <= data.len())
            .ok_or_else(|| "a ZIP entry name is out of bounds".to_owned())?;
        let raw_name = std::str::from_utf8(&data[name_at..name_end])
            .map_err(|_| "a ZIP entry name is not valid UTF-8".to_owned())?;
        let name = raw_name.replace('\\', "/");
        check_entry_name(&name)?;
        // Unix mode lives in the upper half of the external attributes; a
        // symlink is refused no matter what it points at.
        if external >> 16 & 0xf000 == 0xa000 {
            return Err(format!(
                "the export contains a symbolic link ({name}); save exports must not contain \
                 links"
            ));
        }
        let is_dir = name.ends_with('/') || external & 0x10 != 0;
        entries.push(Entry {
            name,
            method,
            crc32,
            compressed,
            uncompressed,
            local_offset,
            is_dir,
        });
        at = name_end
            .checked_add(extra_len)
            .and_then(|at| at.checked_add(comment_len))
            .filter(|&at| at <= end)
            .ok_or_else(|| "the export's ZIP central directory is malformed".to_owned())?;
    }
    Ok(entries)
}

/// Checks one archive entry name: relative, no traversal, no drive colon.
fn check_entry_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_PATH {
        return Err("a ZIP entry has an empty or over-long name".to_owned());
    }
    if name.chars().any(|c| c.is_control() || c == ':') {
        return Err(format!(
            "the ZIP entry {name:?} has a control character or ':' in its name"
        ));
    }
    if name.starts_with('/') {
        return Err(format!(
            "the ZIP entry {name:?} has an absolute path; exports are relative"
        ));
    }
    if name
        .split('/')
        .any(|part| part == "." || part == "..")
    {
        return Err(format!(
            "the ZIP entry {name:?} leaves the archive (a '.' or '..' part)"
        ));
    }
    Ok(())
}

/// The CRC-32 (IEEE 802.3) of `bytes`, the archive entries' own check.
fn crc32(bytes: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (i, entry) in table.iter_mut().enumerate() {
            let mut value = i as u32;
            for _ in 0..8 {
                value = if value & 1 != 0 {
                    0xedb8_8320 ^ (value >> 1)
                } else {
                    value >> 1
                };
            }
            *entry = value;
        }
        table
    });
    bytes.iter().fold(0xffff_ffff, |crc, byte| {
        table[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8)
    }) ^ 0xffff_ffff
}

/// Inflates one raw deflate stream (ZIP method 8), bounded.
fn inflate_raw(compressed: &[u8], expected: usize, max: usize, name: &str) -> Result<Vec<u8>, String> {
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = vec![0u8; expected.clamp(1, max)];
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    loop {
        if out_pos == out.len() {
            let next = out.len().saturating_mul(2).min(max);
            if next == out.len() {
                return Err(format!(
                    "the ZIP entry {name:?} unpacks past the {} MiB limit for one blob",
                    MAX_BLOB_BYTES >> 20
                ));
            }
            out.resize(next, 0);
        }
        let status = state
            .decompress(
                &compressed[in_pos..],
                &mut out[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            )
            .map_err(|code| format!("the ZIP entry {name:?} is not valid deflate ({code:?})"))?;
        let next_in = state.total_in() as usize;
        let next_out = state.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                out.truncate(next_out);
                return Ok(out);
            }
            zlib_rs::Status::Ok | zlib_rs::Status::BufError
                if next_in != in_pos || next_out != out_pos =>
            {
                in_pos = next_in;
                out_pos = next_out;
            }
            other => {
                return Err(format!(
                    "the ZIP entry {name:?} could not be unpacked ({other:?})"
                ));
            }
        }
    }
}

/// Extracts one archive entry, checking its size and its CRC-32.
fn extract_entry(data: &[u8], entry: &Entry, max: usize) -> Result<Vec<u8>, String> {
    let name = &entry.name;
    if entry.uncompressed > max {
        return Err(format!(
            "the ZIP entry {name:?} unpacks to {} MiB, over the {} MiB limit",
            entry.uncompressed >> 20,
            max >> 20
        ));
    }
    let at = entry.local_offset;
    if data.get(at..at + 4) != Some(ZIP_LOCAL) {
        return Err(format!("the ZIP entry {name:?} has no local file header"));
    }
    let name_len = usize::from(
        read_u16(data, at + 26).ok_or_else(|| format!("the ZIP entry {name:?} is malformed"))?,
    );
    let extra_len = usize::from(
        read_u16(data, at + 28).ok_or_else(|| format!("the ZIP entry {name:?} is malformed"))?,
    );
    let start = at
        .checked_add(30)
        .and_then(|start| start.checked_add(name_len))
        .and_then(|start| start.checked_add(extra_len))
        .ok_or_else(|| format!("the ZIP entry {name:?} is malformed"))?;
    let end = start
        .checked_add(entry.compressed)
        .filter(|&end| end <= data.len())
        .ok_or_else(|| format!("the ZIP entry {name:?} is truncated"))?;
    let payload = &data[start..end];
    let out = match entry.method {
        0 => {
            if entry.compressed != entry.uncompressed {
                return Err(format!(
                    "the ZIP entry {name:?} is a stored entry whose sizes disagree"
                ));
            }
            payload.to_vec()
        }
        8 => inflate_raw(payload, entry.uncompressed, max, name)?,
        other => {
            return Err(format!(
                "the ZIP entry {name:?} uses unsupported compression method {other}"
            ));
        }
    };
    if out.len() != entry.uncompressed {
        return Err(format!(
            "the ZIP entry {name:?} unpacks to {} bytes, not the {} its directory says",
            out.len(),
            entry.uncompressed
        ));
    }
    let crc = crc32(&out);
    if crc != entry.crc32 {
        return Err(format!(
            "the ZIP entry {name:?} is damaged (CRC-32 {crc:#010x}, the archive says \
             {:#010x}); copy or export the save again",
            entry.crc32
        ));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Reading an export
// ---------------------------------------------------------------------------

/// Whether `name` is `container-index.json`, at the root or inside one folder.
fn is_index_entry(name: &str) -> bool {
    match name.split('/').collect::<Vec<_>>().as_slice() {
        [file] | [_, file] => *file == INDEX_FILE,
        _ => false,
    }
}

/// Reads a save-tool export: parses its index, checks it against the active
/// title, extracts every blob and verifies the archive's CRC-32 values.
///
/// Pure: no file or network access, so tests use synthetic archives.
pub fn read_export(zip: &[u8], expected_title_id: u32) -> Result<Export, String> {
    if zip.len() as u64 > MAX_EXPORT_BYTES {
        return Err(format!(
            "the export is {} MiB, over the {} MiB limit",
            zip.len() >> 20,
            MAX_EXPORT_BYTES >> 20
        ));
    }
    let entries = parse_zip(zip)?;
    if entries.len() > MAX_ENTRIES {
        return Err(format!(
            "the export has {} ZIP entries, over the {MAX_ENTRIES} limit",
            entries.len()
        ));
    }
    let index_entries: Vec<&Entry> = entries
        .iter()
        .filter(|entry| !entry.is_dir && is_index_entry(&entry.name))
        .collect();
    let index_entry = match index_entries.as_slice() {
        [] => {
            return Err(format!(
                "the export holds no {INDEX_FILE}; this is not a save-tool export"
            ));
        }
        [entry] => *entry,
        _ => {
            return Err(format!(
                "the export holds more than one {INDEX_FILE}; it is ambiguous"
            ));
        }
    };
    let index_bytes = extract_entry(zip, index_entry, MAX_INDEX_BYTES)?;
    let index = parse_index(&index_bytes, expected_title_id)?;

    // Every archive entry by its path; a repeated path cannot be addressed.
    let mut by_name: std::collections::HashMap<&str, &Entry> = std::collections::HashMap::new();
    for entry in &entries {
        if entry.is_dir {
            continue;
        }
        if by_name.insert(entry.name.as_str(), entry).is_some() {
            return Err(format!(
                "the export holds two entries named {:?}",
                entry.name
            ));
        }
    }

    let mut containers = Vec::with_capacity(index.containers.len());
    let mut bytes = 0u64;
    for container in &index.containers {
        let mut blobs = Vec::with_capacity(container.blobs.len());
        for blob in &container.blobs {
            let entry = by_name.get(blob.path.as_str()).ok_or_else(|| {
                format!(
                    "container {:?} names the blob {:?}, which the export does not hold",
                    container.name, blob.path
                )
            })?;
            if let Some(size) = blob.size
                && size != entry.uncompressed as u64
            {
                return Err(format!(
                    "container {:?}'s blob {:?} says {size} bytes and the archive has {}",
                    container.name, blob.name, entry.uncompressed
                ));
            }
            let data = extract_entry(zip, entry, MAX_BLOB_BYTES)?;
            bytes = bytes.saturating_add(data.len() as u64);
            if bytes > MAX_EXPORT_BYTES {
                return Err(format!(
                    "the export unpacks to more than {} MiB, the limit for an export",
                    MAX_EXPORT_BYTES >> 20
                ));
            }
            blobs.push(Blob {
                name: blob.name.clone(),
                data,
            });
        }
        containers.push(Container {
            name: container.name.clone(),
            display: container.display.clone(),
            blobs,
        });
    }
    Ok(Export {
        title_id: index.title_id,
        containers,
        bytes,
    })
}

// ---------------------------------------------------------------------------
// Staging and writing
// ---------------------------------------------------------------------------

/// One container's staged blob files.
#[derive(Clone, Debug)]
struct StagedContainer {
    name: String,
    display: String,
    blob_names: Vec<String>,
    files: Vec<PathBuf>,
}

/// A whole export staged in a temporary directory.
#[derive(Clone, Debug)]
struct Staged {
    containers: Vec<StagedContainer>,
    bytes: u64,
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

/// Writes `export` into `dir`, one subdirectory per container, and flushes it.
fn stage(export: &Export, dir: &Path) -> Result<Staged, String> {
    std::fs::create_dir_all(dir).map_err(io_error(dir))?;
    let mut containers = Vec::with_capacity(export.containers.len());
    for (index, container) in export.containers.iter().enumerate() {
        let container_dir = dir.join(index.to_string());
        std::fs::create_dir(&container_dir).map_err(io_error(&container_dir))?;
        let mut files = Vec::with_capacity(container.blobs.len());
        let mut blob_names = Vec::with_capacity(container.blobs.len());
        for (blob_index, blob) in container.blobs.iter().enumerate() {
            let file = container_dir.join(blob_index.to_string());
            let mut handle = std::fs::File::create(&file).map_err(io_error(&file))?;
            handle.write_all(&blob.data).map_err(io_error(&file))?;
            handle.sync_all().map_err(io_error(&file))?;
            files.push(file);
            blob_names.push(blob.name.clone());
        }
        containers.push(StagedContainer {
            name: container.name.clone(),
            display: container.display.clone(),
            blob_names,
            files,
        });
    }
    Ok(Staged {
        containers,
        bytes: export.bytes,
    })
}

/// Reads the staged files back and checks they are exactly the export's bytes.
fn verify_staged(export: &Export, staged: &Staged) -> Result<(), String> {
    if staged.containers.len() != export.containers.len() {
        return Err("the staged export does not have the containers it was made from".to_owned());
    }
    for (container, staged) in export.containers.iter().zip(&staged.containers) {
        if staged.files.len() != container.blobs.len() {
            return Err(format!(
                "the staged container {:?} does not have all its blobs",
                container.name
            ));
        }
        for (blob, file) in container.blobs.iter().zip(&staged.files) {
            let there = std::fs::read(file).map_err(io_error(file))?;
            if there != blob.data {
                return Err(format!(
                    "the staged blob {:?} ({}) does not read back",
                    blob.name,
                    file.display()
                ));
            }
        }
    }
    Ok(())
}

/// Commits every staged container as a new version; on failure removes the
/// versions this import wrote, leaving the profile as it was.
fn commit(root: &Path, staged: &Staged) -> Result<Vec<ImportedContainer>, String> {
    let mut written: Vec<(usize, u64)> = Vec::new();
    for (index, container) in staged.containers.iter().enumerate() {
        match xgamesave::import_container(
            root,
            &container.name,
            &container.display,
            &container.blob_names,
            &container.files,
        ) {
            Ok(version) => written.push((index, version)),
            Err(error) => {
                for (done, version) in written.iter().rev() {
                    let name = &staged.containers[*done].name;
                    let _ = xgamesave::remove_imported_version(root, name, *version);
                }
                return Err(format!(
                    "writing the container {:?} failed: {error}; no save was changed",
                    container.name
                ));
            }
        }
    }
    Ok(written
        .into_iter()
        .map(|(index, version)| {
            let container = &staged.containers[index];
            ImportedContainer {
                name: container.name.clone(),
                display: container.display.clone(),
                version,
            }
        })
        .collect())
}

/// A fresh staging directory in the system's temporary folder.
fn staging_dir() -> Result<PathBuf, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!(
            "revictory-xbox-import-{}-{sequence}",
            std::process::id()
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "could not make a staging folder in {}: {error}",
                    base.display()
                ));
            }
        }
    }
    Err(format!(
        "could not make a staging folder in {}",
        base.display()
    ))
}

/// The title's containers folder under the saves root, or why it is missing.
fn containers_folder(saves: &Path) -> Result<PathBuf, String> {
    crate::ps5save::containers_dir(saves).ok_or_else(|| {
        format!(
            "no save folder under {} yet: start the game once so it creates its saves, then \
             import again",
            saves.display()
        )
    })
}

/// [`import_into`] the active profile's last-used configuration folder.
pub fn import(file: &Path, saves: &Path, expected_title_id: u32) -> Result<Imported, String> {
    let containers = containers_folder(saves)?;
    import_into(file, &containers, expected_title_id)
}

/// Imports the save-tool export `file` into `containers` (the runtime's
/// configuration folder): the archive is bounded and verified, staged in a
/// temporary directory, re-read to verify it, then every container is written
/// as a new version of its container.
pub fn import_into(file: &Path, containers: &Path, expected_title_id: u32) -> Result<Imported, String> {
    let length = std::fs::metadata(file)
        .map_err(|error| format!("{}: {error}", file.display()))?
        .len();
    if length > MAX_EXPORT_BYTES {
        return Err(format!(
            "{}: the export is {} MiB, over the {} MiB limit",
            file.display(),
            length >> 20,
            MAX_EXPORT_BYTES >> 20
        ));
    }
    let zip = std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let export = read_export(&zip, expected_title_id)?;
    let staging = staging_dir()?;
    let result = (|| {
        let staged = stage(&export, &staging)?;
        verify_staged(&export, &staged)?;
        let written = commit(containers, &staged)?;
        Ok(Imported {
            title_id: export.title_id,
            blobs: export.containers.iter().map(|c| c.blobs.len()).sum(),
            bytes: staged.bytes,
            containers: written,
        })
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The container folder the runtime uses: FNV-1a 64 over the exact name.
    fn container_folder(name: &str) -> String {
        let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, byte| {
            (h ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
        format!("{name}~{hash:016x}")
    }

    /// The saves root as the title creates it, with one first-run provider
    /// folder inside.
    fn first_run(scratch: &Path) -> (PathBuf, PathBuf) {
        let saves = scratch.join("saves");
        let containers = saves
            .join(format!("{:016X}", crate::modules::xuser::XUID))
            .join("00000000-0000-0000-0000-00007952987a");
        std::fs::create_dir_all(&containers).unwrap();
        (saves, containers)
    }

    fn container_folder_path(root: &Path, name: &str) -> PathBuf {
        root.join(container_folder(name))
    }

    /// A stored ZIP archive with `(name, data, external attributes)` entries.
    fn stored_zip(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data, external) in files {
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;
            let crc = crc32(data);
            let local_offset = out.len() as u32;
            out.extend_from_slice(ZIP_LOCAL);
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // stored
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(ZIP_CENTRAL);
            central.extend_from_slice(&20u16.to_le_bytes()); // made by
            central.extend_from_slice(&20u16.to_le_bytes()); // needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&0u16.to_le_bytes()); // stored
            central.extend_from_slice(&0u16.to_le_bytes()); // time
            central.extend_from_slice(&0u16.to_le_bytes()); // date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk
            central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            central.extend_from_slice(&external.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let offset = out.len() as u32;
        let size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(ZIP_EOCD);
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // central disk
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out
    }

    /// `(name, display, [(blob name, path, data)])` containers as an index and
    /// the archive entries they name.
    fn export(title_id: u32, containers: &[(&str, &str, &[(&str, &str, &[u8])])]) -> Vec<u8> {
        let mut index = String::new();
        index.push_str("{\"format\":\"xgamesave-export\",");
        index.push_str(&format!("\"titleId\":\"{title_id:08X}\",\"containers\":["));
        let mut files: Vec<(String, Vec<u8>, u32)> = Vec::new();
        for (at, (name, display, blobs)) in containers.iter().enumerate() {
            if at > 0 {
                index.push(',');
            }
            index.push_str(&format!(
                "{{\"name\":\"{name}\",\"displayName\":\"{display}\",\"blobs\":["
            ));
            for (blob_at, (blob_name, path, data)) in blobs.iter().enumerate() {
                if blob_at > 0 {
                    index.push(',');
                }
                index.push_str(&format!(
                    "{{\"name\":\"{blob_name}\",\"path\":\"{path}\",\"size\":{}}}",
                    data.len()
                ));
                files.push(((*path).to_owned(), data.to_vec(), 0));
            }
            index.push_str("]}");
        }
        index.push_str("]}");
        files.push((INDEX_FILE.to_owned(), index.into_bytes(), 0));
        let refs: Vec<(&str, &[u8], u32)> = files
            .iter()
            .map(|(name, data, external)| (name.as_str(), data.as_slice(), *external))
            .collect();
        stored_zip(&refs)
    }

    fn sample() -> Vec<u8> {
        export(
            0x7952_987a,
            &[
                (
                    "SARC0000",
                    "Company Cars",
                    &[
                        ("Save Game Data", "containers/SARC0000/0", b"packed save one"),
                        ("Save Game Header", "containers/SARC0000/1", b"header one"),
                    ],
                ),
                (
                    "SARC0001",
                    "Gear Up",
                    &[("Save Game Data", "containers/SARC0001/0", b"packed save two")],
                ),
            ],
        )
    }

    #[test]
    fn a_valid_export_parses_and_extracts() {
        let zip = sample();
        let export = read_export(&zip, 0x7952_987a).expect("valid export");
        assert_eq!(export.title_id, 0x7952_987a);
        assert_eq!(export.containers.len(), 2);
        assert_eq!(export.containers[0].name, "SARC0000");
        assert_eq!(export.containers[0].display, "Company Cars");
        assert_eq!(export.containers[0].blobs[0].name, "Save Game Data");
        assert_eq!(export.containers[0].blobs[0].data, b"packed save one");
        assert_eq!(export.containers[1].blobs.len(), 1);
        assert_eq!(
            export.bytes,
            b"packed save one".len() as u64
                + b"header one".len() as u64
                + b"packed save two".len() as u64
        );

        // The pure index parse has the same picture.
        let index = parse_index(
            &export_index_bytes(&zip),
            0x7952_987a,
        )
        .unwrap();
        assert_eq!(index.containers.len(), 2);
        assert_eq!(index.containers[0].blobs[0].size, Some(15));
    }

    /// The index bytes of an archive built by [`export`].
    fn export_index_bytes(zip: &[u8]) -> Vec<u8> {
        let entries = parse_zip(zip).unwrap();
        let index = entries
            .iter()
            .find(|entry| is_index_entry(&entry.name))
            .unwrap();
        extract_entry(zip, index, MAX_INDEX_BYTES).unwrap()
    }

    #[test]
    fn a_wrong_title_id_is_refused() {
        let zip = sample();
        let error = read_export(&zip, 0x1234_5678).unwrap_err();
        assert!(error.contains("7952987A") && error.contains("12345678"), "{error}");
        // The pure parse refuses it too, without touching an archive.
        let error = parse_index(&export_index_bytes(&zip), 0x1234_5678).unwrap_err();
        assert!(error.contains("title"), "{error}");
    }

    #[test]
    fn the_title_id_spellings_the_tools_use_are_accepted() {
        let base = b"{\"containers\":[{\"name\":\"SARC0000\",\"blobs\":[{\"name\":\"d\",\"path\":\"d\"}]}]}";
        for spelling in [
            "\"titleId\":\"7952987A\",".to_owned(),
            "\"TitleId\":\"0x7952987A\",".to_owned(),
            format!("\"title_id\":{},", 0x7952_987a),
        ] {
            let text = format!(
                "{{{spelling}{}}}",
                std::str::from_utf8(&base[1..base.len() - 1]).unwrap()
            );
            let index = parse_index(text.as_bytes(), 0x7952_987a)
                .unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(index.title_id, 0x7952_987a);
        }
    }

    #[test]
    fn too_many_entries_are_refused() {
        // 200 containers x 60 blobs = 12,000 entries, over the 10,000 limit.
        let mut text = String::from("{\"titleId\":\"7952987A\",\"containers\":[");
        for container in 0..200 {
            if container > 0 {
                text.push(',');
            }
            text.push_str(&format!("{{\"name\":\"C{container}\",\"blobs\":["));
            for blob in 0..60 {
                if blob > 0 {
                    text.push(',');
                }
                text.push_str(&format!("{{\"name\":\"b{blob}\",\"path\":\"p/{container}/{blob}\"}}"));
            }
            text.push_str("]}");
        }
        text.push_str("]}");
        let error = parse_index(text.as_bytes(), 0x7952_987a).unwrap_err();
        assert!(error.contains("10000"), "{error}");
    }

    #[test]
    fn symlinks_and_traversal_are_refused() {
        // A Unix symlink: the mode's top bits are 0xa000.
        let symlink = 0xa1ff_0000u32;
        let zip = stored_zip(&[
            ("container-index.json", b"{}", 0),
            ("evil", b"target", symlink),
        ]);
        let error = read_export(&zip, 0).unwrap_err();
        assert!(error.contains("symbolic link"), "{error}");

        let zip = stored_zip(&[
            ("container-index.json", b"{}", 0),
            ("../outside", b"x", 0),
        ]);
        let error = read_export(&zip, 0).unwrap_err();
        assert!(error.contains("leaves the archive"), "{error}");

        // A blob path in the index that tries to escape is refused as well.
        let index = br#"{"titleId":"7952987A","containers":[{"name":"SARC0000","blobs":[{"name":"d","path":"../d"}]}]}"#;
        let error = parse_index(index, 0x7952_987a).unwrap_err();
        assert!(error.contains("leaves the archive"), "{error}");
    }

    #[test]
    fn a_damaged_blob_is_refused_by_its_crc() {
        let mut zip = sample();
        let data = b"packed save one";
        let at = zip
            .windows(data.len())
            .position(|window| window == data)
            .expect("the blob is in the archive");
        zip[at] ^= 1;
        let error = read_export(&zip, 0x7952_987a).unwrap_err();
        assert!(error.contains("CRC-32"), "{error}");
    }

    #[test]
    fn malformed_archives_never_panic() {
        let zip = sample();
        for length in 0..zip.len() {
            let _ = read_export(&zip[..length], 0x7952_987a);
        }
        for start in 0..64 {
            let mut copy = zip.clone();
            let end = (start + 64).min(copy.len());
            for byte in &mut copy[start..end] {
                *byte ^= 0xff;
            }
            let _ = read_export(&copy, 0x7952_987a);
        }
        // An archive whose EOCD count overruns the central directory.
        let mut copy = zip;
        let eocd = copy.len() - 22;
        copy[eocd + 10..eocd + 12].copy_from_slice(&300u16.to_le_bytes());
        assert!(read_export(&copy, 0x7952_987a).is_err());
    }

    #[test]
    fn staged_bytes_verify_and_commit_as_new_versions() {
        let scratch = tempfile::tempdir().unwrap();
        let (_, containers) = first_run(scratch.path());
        // An existing version of the first container: the import adds v2.
        let existing = container_folder_path(&containers, "SARC0000");
        std::fs::create_dir_all(existing.join("v1")).unwrap();
        std::fs::write(existing.join("v1").join("0"), b"old data").unwrap();
        std::fs::write(existing.join("v1").join("1"), b"old header").unwrap();
        std::fs::write(
            existing.join("v1").join("manifest"),
            manifest(&["SARC0000", "SARC0000", "Save Game Data", "Save Game Header"]),
        )
        .unwrap();

        let zip = sample();
        let export = read_export(&zip, 0x7952_987a).unwrap();
        let staging = scratch.path().join("staging");
        let staged = stage(&export, &staging).unwrap();
        verify_staged(&export, &staged).unwrap();
        let written = commit(&containers, &staged).unwrap();

        assert_eq!(written.len(), 2);
        let first = container_folder_path(&containers, "SARC0000");
        assert_eq!(written[0].version, 2, "an existing container gets the next version");
        assert_eq!(std::fs::read(first.join("v2").join("0")).unwrap(), b"packed save one");
        assert_eq!(std::fs::read(first.join("v2").join("1")).unwrap(), b"header one");
        assert_eq!(
            std::fs::read(first.join("v2").join("manifest")).unwrap(),
            manifest(&["SARC0000", "Company Cars", "Save Game Data", "Save Game Header"])
        );
        // The old version is left for the runtime to drop on its next read.
        assert!(first.join("v1").is_dir());
        // A container the profile did not have is created with v1.
        let second = container_folder_path(&containers, "SARC0001");
        assert_eq!(written[1].version, 1);
        assert_eq!(std::fs::read(second.join("v1").join("0")).unwrap(), b"packed save two");
        assert_eq!(
            std::fs::read(second.join("v1").join("manifest")).unwrap(),
            manifest(&["SARC0001", "Gear Up", "Save Game Data"])
        );
        assert!(staging.exists(), "the staging folder is the caller's to remove");
    }

    /// The runtime's manifest: length-prefixed strings.
    fn manifest(names: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for name in names {
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
        }
        out
    }

    #[test]
    fn a_failed_commit_rolls_back_the_versions_it_wrote() {
        let scratch = tempfile::tempdir().unwrap();
        let (_, containers) = first_run(scratch.path());
        // A file where the second container's folder has to go makes its
        // commit fail; the first container's version has to be rolled back.
        std::fs::write(container_folder_path(&containers, "SARC0001"), b"in the way").unwrap();

        let zip = sample();
        let export = read_export(&zip, 0x7952_987a).unwrap();
        let staging = scratch.path().join("staging");
        let staged = stage(&export, &staging).unwrap();
        let error = commit(&containers, &staged).unwrap_err();
        assert!(error.contains("SARC0001"), "{error}");
        assert!(!container_folder_path(&containers, "SARC0000").exists(), "the written version is rolled back");
        assert_eq!(
            std::fs::read(container_folder_path(&containers, "SARC0001")).unwrap(),
            b"in the way"
        );
    }

    #[test]
    fn a_staged_blob_that_does_not_read_back_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let zip = sample();
        let export = read_export(&zip, 0x7952_987a).unwrap();
        let staging = scratch.path().join("staging");
        let staged = stage(&export, &staging).unwrap();
        std::fs::write(&staged.containers[0].files[0], b"tampered").unwrap();
        let error = verify_staged(&export, &staged).unwrap_err();
        assert!(error.contains("does not read back"), "{error}");
    }

    #[test]
    fn import_reads_a_zip_file_and_writes_the_active_profile() {
        let scratch = tempfile::tempdir().unwrap();
        let (saves, containers) = first_run(scratch.path());
        let file = scratch.path().join("save-export.zip");
        std::fs::write(&file, sample()).unwrap();

        let imported = import(&file, &saves, 0x7952_987a).unwrap();
        assert_eq!(imported.title_id, 0x7952_987a);
        assert_eq!(imported.containers.len(), 2);
        assert_eq!(imported.blobs, 3);
        assert_eq!(imported.bytes, b"packed save one".len() as u64 + b"header one".len() as u64 + b"packed save two".len() as u64);
        assert_eq!(
            std::fs::read(container_folder_path(&containers, "SARC0000").join("v1").join("0"))
                .unwrap(),
            b"packed save one"
        );
        // Nothing of the staging folder is left behind.
        let leftovers: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("revictory-xbox-import-")
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_missing_save_folder_says_what_to_do() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("save-export.zip");
        std::fs::write(&file, sample()).unwrap();
        let error = import(&file, &scratch.path().join("saves"), 0x7952_987a).unwrap_err();
        assert!(error.contains("start the game once"), "{error}");
    }

    #[test]
    fn the_export_size_limit_is_enforced() {
        // A declared blob size over the one-blob limit is refused before any
        // archive is needed.
        let index = format!(
            "{{\"titleId\":\"7952987A\",\"containers\":[{{\"name\":\"SARC0000\",\"blobs\":[\
             {{\"name\":\"d\",\"path\":\"d\",\"size\":{}}}]}}]}}",
            MAX_BLOB_BYTES + 1
        );
        let error = parse_index(index.as_bytes(), 0x7952_987a).unwrap_err();
        assert!(error.contains("limit"), "{error}");
        // And a physical archive over the archive limit is refused unread.
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("huge.zip");
        let handle = std::fs::File::create(&file).unwrap();
        handle.set_len(MAX_EXPORT_BYTES + 1).unwrap();
        drop(handle);
        let error = import_into(&file, scratch.path(), 0x7952_987a).unwrap_err();
        assert!(error.contains("512 MiB"), "{error}");
    }
}
