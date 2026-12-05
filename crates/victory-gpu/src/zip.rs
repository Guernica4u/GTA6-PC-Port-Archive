//! Zip files: written with deflate (stored where that is no smaller), read
//! stored or deflated. No zip64, no encryption: the logs [`crate::log_zip`]
//! packs are capped well under 4 GB. Used by the logs for a report
//! (`crate::log_zip`) only.
//!
//! A [`Writer`] takes one entry at a time: the caller reads a log, adds it,
//! and drops it, so only the entry being packed is in memory beside the
//! archive itself. [`write_packed`] is the same writer over an entry slice,
//! for callers whose entries are already in memory.

use std::io;

fn bad(text: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.into())
}

/// The most a zip may unpack to (all its files together).
pub const MOST: u64 = 1 << 30;
const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;

/// `(name, bytes)`; a name ending in `/` is a folder.
pub type Entry = (String, Vec<u8>);

/// One entry's packed bytes: deflate's output, or `None` for stored.
fn deflate(data: &[u8], level: i32) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; zlib_rs::compress_bound(data.len())];
    let config = zlib_rs::DeflateConfig {
        window_bits: -15,
        ..zlib_rs::DeflateConfig::new(level)
    };
    let (packed, rc) = zlib_rs::compress_slice(&mut buf, data, config);
    (rc == zlib_rs::ReturnCode::Ok && packed.len() < data.len()).then(|| packed.to_vec())
}

fn inflate(packed: &[u8], size: usize) -> Option<Vec<u8>> {
    if size == 0 {
        return Some(Vec::new());
    }
    let mut out = vec![0u8; size];
    let (got, rc) = zlib_rs::decompress_slice(
        &mut out,
        packed,
        zlib_rs::InflateConfig { window_bits: -15 },
    );
    let n = got.len();
    (rc == zlib_rs::ReturnCode::Ok && n == size).then_some(out)
}

/// One entry's header: a local header before its bytes, or its row in the
/// central list (`offset` is where its local header is; an entry's local
/// header does not use it).
struct EntryHeader<'a> {
    sig: u32,
    name: &'a str,
    method: u16,
    time: u16,
    date: u16,
    crc: u32,
    packed: u32,
    size: u32,
    offset: u32,
}

/// One header of the zip's two kinds (`LOCAL` or `CENTRAL`), as its bytes.
fn header(head: &EntryHeader) -> Vec<u8> {
    let mut h = Vec::with_capacity(46 + head.name.len());
    h.extend_from_slice(&head.sig.to_le_bytes());
    if head.sig == CENTRAL {
        h.extend_from_slice(&20u16.to_le_bytes()); // made by: MS-DOS, 2.0
    }
    for v in [20u16, 0x0800, head.method, head.time, head.date] {
        h.extend_from_slice(&v.to_le_bytes()); // 0x0800: the name is UTF-8
    }
    for v in [head.crc, head.packed, head.size] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(&(head.name.len() as u16).to_le_bytes());
    h.extend_from_slice(&0u16.to_le_bytes()); // extra
    if head.sig == CENTRAL {
        let attributes: u32 = if head.name.ends_with('/') { 0x10 } else { 0x20 };
        for v in [0u16, 0, 0] {
            h.extend_from_slice(&v.to_le_bytes()); // comment, disk, internal
        }
        h.extend_from_slice(&attributes.to_le_bytes());
        h.extend_from_slice(&head.offset.to_le_bytes());
    }
    h.extend_from_slice(head.name.as_bytes());
    h
}

/// Writes a zip one entry at a time, so the caller can read each file, add it
/// and let it go: only the archive so far and the entry being packed are in
/// memory. [`write_packed`] is a writer over entries already in memory.
pub struct Writer {
    time: u16,
    date: u16,
    level: i32,
    out: Vec<u8>,
    central: Vec<u8>,
    entries: u16,
}

impl Writer {
    /// A zip dated `(time, date)` (MS-DOS form) whose entries pack at deflate's
    /// `level` (0 to 9).
    pub fn new((time, date): (u16, u16), level: i32) -> Self {
        Self {
            time,
            date,
            level,
            out: Vec::new(),
            central: Vec::new(),
            entries: 0,
        }
    }

    /// Adds `data` as the entry `name`; a name ending in `/` is a folder. The
    /// bytes are packed now and not kept: only the packed copy joins the zip.
    pub fn add(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        if self.entries == u16::MAX {
            return Err(bad("too many files for a zip"));
        }
        let offset = u32::try_from(self.out.len()).map_err(|_| bad("zip over 4 GB"))?;
        let size = u32::try_from(data.len()).map_err(|_| bad("a file over 4 GB"))?;
        let packed = if name.ends_with('/') {
            None
        } else {
            deflate(data, self.level)
        };
        let (method, body): (u16, &[u8]) = match &packed {
            Some(p) => (8, p),
            None => (0, data),
        };
        let body_len = u32::try_from(body.len()).map_err(|_| bad("zip over 4 GB"))?;
        let crc = zlib_rs::crc32::crc32(0, data);
        let mut head = EntryHeader {
            sig: LOCAL,
            name,
            method,
            time: self.time,
            date: self.date,
            crc,
            packed: body_len,
            size,
            offset,
        };
        self.out.extend_from_slice(&header(&head));
        self.out.extend_from_slice(body);
        head.sig = CENTRAL;
        self.central.extend_from_slice(&header(&head));
        self.entries += 1;
        Ok(())
    }

    /// The zip's bytes: the entries, then the central list and the end record.
    pub fn finish(mut self) -> io::Result<Vec<u8>> {
        let at = u32::try_from(self.out.len()).map_err(|_| bad("zip over 4 GB"))?;
        let central = u32::try_from(self.central.len()).map_err(|_| bad("zip over 4 GB"))?;
        self.out.extend_from_slice(&self.central);
        self.out.extend_from_slice(&END.to_le_bytes());
        for v in [0u16, 0, self.entries, self.entries] {
            self.out.extend_from_slice(&v.to_le_bytes());
        }
        self.out.extend_from_slice(&central.to_le_bytes());
        self.out.extend_from_slice(&at.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        Ok(self.out)
    }
}

/// The zip of `entries`, dated `(time, date)` (MS-DOS form), packed at deflate's level 6.
pub fn write(entries: &[Entry], when: (u16, u16)) -> io::Result<Vec<u8>> {
    write_packed(entries, when, 6)
}

/// [`write`] at deflate's `level` (0 to 9): 9 for logs, which shrink most and are read once.
pub fn write_packed(
    entries: &[Entry],
    when: (u16, u16),
    level: i32,
) -> io::Result<Vec<u8>> {
    let mut writer = Writer::new(when, level);
    for (name, data) in entries {
        writer.add(name, data)?;
    }
    writer.finish()
}

fn u16_at(b: &[u8], at: usize) -> io::Result<u16> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| bad("the zip is cut short"))
}

fn u32_at(b: &[u8], at: usize) -> io::Result<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| bad("the zip is cut short"))
}

/// The entries of the zip `b`, unpacked and checked.
pub fn read(b: &[u8]) -> io::Result<Vec<Entry>> {
    let lowest = b.len().saturating_sub(22 + 0xffff);
    let end = (lowest..=b.len().saturating_sub(22))
        .rev()
        .find(|&i| u32_at(b, i).is_ok_and(|s| s == END))
        .ok_or_else(|| bad("not a zip file"))?;
    let count = u16_at(b, end + 10)? as usize;
    let mut at = u32_at(b, end + 16)? as usize;
    let (mut out, mut total) = (Vec::with_capacity(count), 0u64);
    for _ in 0..count {
        if u32_at(b, at)? != CENTRAL {
            return Err(bad("the zip's list of files is damaged"));
        }
        let (flags, method) = (u16_at(b, at + 8)?, u16_at(b, at + 10)?);
        let crc = u32_at(b, at + 16)?;
        let (packed, size) = (u32_at(b, at + 20)? as usize, u32_at(b, at + 24)? as usize);
        let (name_len, extra, comment) = (
            u16_at(b, at + 28)? as usize,
            u16_at(b, at + 30)? as usize,
            u16_at(b, at + 32)? as usize,
        );
        let local = u32_at(b, at + 42)? as usize;
        let name = b
            .get(at + 46..at + 46 + name_len)
            .ok_or_else(|| bad("the zip is cut short"))?;
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        at += 46 + name_len + extra + comment;
        if flags & 1 != 0 {
            return Err(bad("the zip has a password"));
        }
        if packed == 0xffff_ffff || size == 0xffff_ffff {
            return Err(bad("zip64 files are not read"));
        }
        total += size as u64;
        if total > MOST {
            return Err(bad("the zip unpacks to more than it may"));
        }
        if u32_at(b, local)? != LOCAL {
            return Err(bad("the zip is damaged"));
        }
        let start = local + 30 + u16_at(b, local + 26)? as usize + u16_at(b, local + 28)? as usize;
        let body = b
            .get(start..start + packed)
            .ok_or_else(|| bad("the zip is cut short"))?;
        let data = match method {
            0 if packed == size => body.to_vec(),
            8 => inflate(body, size).ok_or_else(|| bad(format!("{name}: damaged in the zip")))?,
            _ => {
                return Err(bad(format!(
                    "{name}: packed in a way that is not read (method {method})"
                )));
            }
        };
        if zlib_rs::crc32::crc32(0, &data) != crc {
            return Err(bad(format!("{name}: damaged in the zip")));
        }
        out.push((name, data));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A writer of entries and the reader agree on every entry, and the zip
    /// holds nothing else (the writer's list is what a report prints).
    #[test]
    fn writer_round_trips_and_reports_what_it_wrote() {
        let mut writer = Writer::new((0, 0), 9);
        writer.add("a.log", b"a log line\n").unwrap();
        writer.add("dir/b.log", b"another line\n").unwrap();
        writer.add("empty/", b"").unwrap();
        let bytes = writer.finish().unwrap();
        let back = read(&bytes).unwrap();
        let names: Vec<&str> = back.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a.log", "dir/b.log", "empty/"]);
        assert_eq!(back[0].1, b"a log line\n");
        assert_eq!(back[2].1, b"");
    }

    /// An incompressible entry comes back as written (stored), and the writer
    /// does not claim a method it did not use.
    #[test]
    fn incompressible_entries_are_stored() {
        // xorshift: bytes with no pattern deflate can take.
        let mut x = 0x9E37_79B9u32;
        let data: Vec<u8> = (0..16 * 1024)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let mut writer = Writer::new((0, 0), 9);
        writer.add("random.bin", &data).unwrap();
        let bytes = writer.finish().unwrap();
        // The local header's method word (offset 8): 0 is stored, 8 deflated.
        assert_eq!(
            u16::from_le_bytes([bytes[8], bytes[9]]),
            0,
            "incompressible data was packed"
        );
        assert_eq!(read(&bytes).unwrap()[0].1, data);
    }
}
