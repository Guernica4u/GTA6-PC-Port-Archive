//! Small ZIP reader and writer shared by the launcher's downloads
//! (`achievements.rs`, `shader_pack.rs`), the bug-report bundle (`zip-logs`)
//! and the warm-cache pack commands (`pack-export` / `pack-import`).
//!
//! Only what those need: stored and deflated entries, no encryption and no
//! ZIP64. A reader takes the whole archive's bytes and returns the central
//! directory's entries; a writer streams its entries to any [`Write`] and
//! holds only the entry being added and the central directory in memory.

use std::io::{self, Write};

use anyhow::{Context, Result, bail};

/// One central-directory entry: where its data is in the archive and how big
/// it is. `name` is the archive's own name, not a path made up from it.
pub(crate) struct ZipEntry<'a> {
    pub(crate) name: &'a str,
    method: u16,
    comp_size: usize,
    uncomp_size: usize,
    local_header_offset: usize,
}

impl ZipEntry<'_> {
    /// The size the entry's data has once extracted.
    pub(crate) fn uncompressed_size(&self) -> usize {
        self.uncomp_size
    }
}

fn read_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Parses the ZIP End of Central Directory and returns all Central Directory
/// entries (using Central Directory sizes so data-descriptor entries work).
pub(crate) fn parse_zip_directory(data: &[u8]) -> Result<Vec<ZipEntry<'_>>> {
    if data.len() < 22 {
        bail!("zip archive truncated");
    }
    // Search backward for End of Central Directory signature `PK\x05\x06`
    // within the last 65,557 bytes (max comment length + 22).
    let min_pos = data.len().saturating_sub(65_557);
    let eocd = (min_pos..=data.len() - 22)
        .rev()
        .find(|&i| data.get(i..i + 4) == Some(b"PK\x05\x06"))
        .context("missing ZIP end-of-central-directory signature")?;

    let entry_count = read_u16(data, eocd + 10).context("bad EOCD count")? as usize;
    let cd_size = read_u32(data, eocd + 12).context("bad EOCD size")? as usize;
    let cd_offset = read_u32(data, eocd + 16).context("bad EOCD offset")? as usize;
    let cd_end = cd_offset.checked_add(cd_size).context("CD overflow")?;
    if cd_end > data.len() {
        bail!("ZIP central directory out of bounds");
    }

    let mut entries = Vec::with_capacity(entry_count.min(256));
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > cd_end || data.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            bail!("malformed ZIP central directory header");
        }
        let method = read_u16(data, pos + 10).context("method")?;
        let comp_size = read_u32(data, pos + 20).context("comp_size")? as usize;
        let uncomp_size = read_u32(data, pos + 24).context("uncomp_size")? as usize;
        let name_len = read_u16(data, pos + 28).context("name_len")? as usize;
        let extra_len = read_u16(data, pos + 30).context("extra_len")? as usize;
        let comment_len = read_u16(data, pos + 32).context("comment_len")? as usize;
        let local_header_offset = read_u32(data, pos + 42).context("local_offset")? as usize;

        let name_start = pos + 46;
        let name_end = name_start.checked_add(name_len).context("name overflow")?;
        if name_end > cd_end {
            bail!("ZIP entry name out of bounds");
        }
        if let Ok(name) = std::str::from_utf8(&data[name_start..name_end]) {
            entries.push(ZipEntry {
                name,
                method,
                comp_size,
                uncomp_size,
                local_header_offset,
            });
        }
        pos = name_end
            .checked_add(extra_len)
            .and_then(|p| p.checked_add(comment_len))
            .context("CD advance overflow")?;
    }
    Ok(entries)
}

/// Extracts one entry's data, refusing an entry whose announced size is over
/// `max_entry_bytes` and stopping inflation at that size.
pub(crate) fn extract_entry_bytes_with_limit(
    data: &[u8],
    entry: &ZipEntry<'_>,
    max_entry_bytes: usize,
) -> Result<Vec<u8>> {
    if entry.uncomp_size > max_entry_bytes {
        bail!(
            "entry {} exceeds size limit ({} bytes)",
            entry.name,
            entry.uncomp_size
        );
    }
    if entry.comp_size > data.len() {
        bail!("entry {} is larger than the archive", entry.name);
    }
    let lh = entry.local_header_offset;
    if lh + 30 > data.len() || data.get(lh..lh + 4) != Some(b"PK\x03\x04") {
        bail!("bad local header for {}", entry.name);
    }
    let name_len = read_u16(data, lh + 26).context("local name_len")? as usize;
    let extra_len = read_u16(data, lh + 28).context("local extra_len")? as usize;
    let payload_start = lh
        .checked_add(30)
        .and_then(|p| p.checked_add(name_len))
        .and_then(|p| p.checked_add(extra_len))
        .context("local payload overflow")?;
    let payload_end = payload_start
        .checked_add(entry.comp_size)
        .context("payload end overflow")?;
    let compressed = data
        .get(payload_start..payload_end)
        .context("entry payload truncated")?;

    match entry.method {
        0 => Ok(compressed.to_vec()),
        8 => inflate_raw(compressed, entry.uncomp_size, max_entry_bytes, entry.name),
        other => bail!(
            "unsupported ZIP compression method {other} for {}",
            entry.name
        ),
    }
}

fn inflate_raw(
    compressed: &[u8],
    expected_len: usize,
    max_entry_bytes: usize,
    name: &str,
) -> Result<Vec<u8>> {
    // Raw RFC 1951 deflate stream (no zlib wrapper header).
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = vec![0u8; expected_len.max(1)];
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    loop {
        if out_pos == out.len() {
            let next = out.len().saturating_mul(2).min(max_entry_bytes);
            if next == out.len() {
                bail!("decompressed size exceeded limit for {name}");
            }
            out.resize(next, 0);
        }
        let status = state
            .decompress(
                &compressed[in_pos..],
                &mut out[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            )
            .map_err(|rc| anyhow::anyhow!("deflate error {rc:?} extracting {name}"))?;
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
            other => bail!("unexpected deflate status {other:?} extracting {name}"),
        }
    }
}

/// `data` as raw Deflate (ZIP method 8) when that is smaller, else `None`
/// (the entry is stored as it is).
fn deflated(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0u8; zlib_rs::compress_bound(data.len())];
    let config = zlib_rs::DeflateConfig {
        window_bits: -15,
        ..zlib_rs::DeflateConfig::new(6)
    };
    let (packed, code) = zlib_rs::compress_slice(&mut out, data, config);
    (code == zlib_rs::ReturnCode::Ok && packed.len() < data.len()).then(|| packed.to_vec())
}

/// The ZIP's CRC-32 of `data` (polynomial `0xEDB8_8320`, as the format asks).
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Streams ZIP entries to a [`Write`]: each one stored, or deflated where
/// that is smaller, with the central directory and end record written by
/// [`finish`](Self::finish) after them.
pub(crate) struct ZipWriter<W: Write> {
    out: W,
    central: Vec<u8>,
    offset: u64,
    entries: u16,
}

impl<W: Write> ZipWriter<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            central: Vec::new(),
            offset: 0,
            entries: 0,
        }
    }

    /// Adds one entry. `name` is written as it is: callers that store paths
    /// keep them relative and forward-slashed.
    pub(crate) fn add(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let name_bytes = name.as_bytes();
        if name_bytes.len() > u16::MAX as usize {
            return Err(invalid(format!("ZIP entry name too long: {name}")));
        }
        if data.len() > u32::MAX as usize {
            return Err(invalid(format!("ZIP entry too large: {name}")));
        }
        if self.entries == u16::MAX {
            return Err(invalid("too many ZIP entries"));
        }
        let offset =
            u32::try_from(self.offset).map_err(|_| invalid("ZIP archive larger than 4 GiB"))?;

        let crc = crc32(data);
        let size = data.len() as u32;
        let packed = deflated(data);
        let (method, body) = match &packed {
            Some(p) => (8u16, p.as_slice()),
            None => (0u16, data),
        };
        let packed_size = body.len() as u32;

        let mut local = Vec::with_capacity(30 + name_bytes.len());
        local.extend_from_slice(&0x0403_4B50u32.to_le_bytes()); // local file header
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0u16.to_le_bytes()); // flags
        local.extend_from_slice(&method.to_le_bytes()); // 0 = Store, 8 = Deflate
        local.extend_from_slice(&0u16.to_le_bytes()); // mod time
        local.extend_from_slice(&0u16.to_le_bytes()); // mod date
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&packed_size.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes()); // extra len
        local.extend_from_slice(name_bytes);

        self.out.write_all(&local)?;
        self.out.write_all(body)?;

        central(
            &mut self.central,
            name_bytes,
            method,
            crc,
            packed_size,
            size,
            offset,
        );
        self.offset += (local.len() + body.len()) as u64;
        self.entries += 1;
        Ok(())
    }

    /// Writes the central directory and end record, flushes, and returns the
    /// inner writer.
    pub(crate) fn finish(mut self) -> io::Result<W> {
        let central_at =
            u32::try_from(self.offset).map_err(|_| invalid("ZIP archive larger than 4 GiB"))?;
        let central_size =
            u32::try_from(self.central.len()).map_err(|_| invalid("too many ZIP entries"))?;
        self.out.write_all(&self.central)?;
        self.out.write_all(&0x0605_4B50u32.to_le_bytes())?; // end of central directory
        self.out.write_all(&0u16.to_le_bytes())?; // this disk
        self.out.write_all(&0u16.to_le_bytes())?; // disk with the directory
        self.out.write_all(&self.entries.to_le_bytes())?;
        self.out.write_all(&self.entries.to_le_bytes())?;
        self.out.write_all(&central_size.to_le_bytes())?;
        self.out.write_all(&central_at.to_le_bytes())?;
        self.out.write_all(&0u16.to_le_bytes())?; // comment len
        self.out.flush()?;
        Ok(self.out)
    }
}

#[allow(clippy::too_many_arguments)]
fn central(
    out: &mut Vec<u8>,
    name: &[u8],
    method: u16,
    crc: u32,
    packed_size: u32,
    size: u32,
    offset: u32,
) {
    out.extend_from_slice(&0x0201_4B50u32.to_le_bytes()); // central directory
    out.extend_from_slice(&20u16.to_le_bytes()); // version made by
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&method.to_le_bytes()); // 0 = Store, 8 = Deflate
    out.extend_from_slice(&0u16.to_le_bytes()); // mod time
    out.extend_from_slice(&0u16.to_le_bytes()); // mod date
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&packed_size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out.extend_from_slice(&0u16.to_le_bytes()); // disk start
    out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(name);
}

/// A ZIP of `(name, bytes)` in memory: each entry stored uncompressed, or
/// deflated where that is smaller, with the central directory and end record
/// after them. The bytes are exactly the file the zip-writing commands write.
pub(crate) fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Vec::new());
    for (name, data) in entries {
        writer
            .add(name, data)
            .expect("writing to a Vec cannot fail");
    }
    writer.finish().expect("writing to a Vec cannot fail")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The entries a reader sees: every name and its data.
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

    #[test]
    fn a_streamed_zip_reads_back_whole() {
        let entries = vec![
            ("pack.json".to_owned(), b"{\"format_version\": 1}".to_vec()),
            ("pipelines/a.bin".to_owned(), b"ab".to_vec()),
            ("shaders/aa/bb".to_owned(), vec![7u8; 4096]),
        ];
        assert_eq!(entries_of(&zip_bytes(&entries)), entries);
    }

    #[test]
    fn a_streamed_zip_is_the_same_as_the_in_memory_one() {
        let entries = vec![
            ("a".to_owned(), b"123456789".to_vec()),
            ("logs/x.txt".to_owned(), vec![b'x'; 10_000]),
        ];
        let mut streamed = ZipWriter::new(Vec::new());
        for (name, data) in &entries {
            streamed.add(name, data).unwrap();
        }
        assert_eq!(streamed.finish().unwrap(), zip_bytes(&entries));
        assert_eq!(entries_of(&zip_bytes(&entries)), entries);
    }

    #[test]
    fn the_crc_is_the_formats_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn a_truncated_archive_is_refused() {
        let zip = zip_bytes(&[("a".to_owned(), b"hello".to_vec())]);
        assert!(parse_zip_directory(&zip[..zip.len() - 5]).is_err());
    }

    #[test]
    fn an_entry_over_the_limit_is_refused() {
        let zip = zip_bytes(&[("a".to_owned(), b"hello".to_vec())]);
        let entries = parse_zip_directory(&zip).unwrap();
        assert!(extract_entry_bytes_with_limit(&zip, &entries[0], 4).is_err());
        assert_eq!(
            extract_entry_bytes_with_limit(&zip, &entries[0], 5).unwrap(),
            b"hello"
        );
    }
}
