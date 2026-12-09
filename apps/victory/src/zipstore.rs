//! The small ZIP reader and writer the `zip-logs` bundle, the achievement /
//! shader-pack downloaders and the launcher's save backup & restore share.
//!
//! The writer is the ported gamingwithhomie/larp `zip-logs` one: every entry
//! stored, or deflated (raw Deflate) where that is smaller. The reader parses
//! the central directory (so data-descriptor archives work) and inflates only
//! the entries asked for, under a size limit. Both are format-level helpers:
//! where an entry goes is the caller's business (see
//! [`crate::storage::entry_target`] for the zip-slip check).

use anyhow::{Context, Result, bail};

/// `data` as raw Deflate (ZIP method 8) when that is smaller, else `None`
/// (the entry is stored as it is).
pub(crate) fn deflated(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0u8; zlib_rs::compress_bound(data.len())];
    let config = zlib_rs::DeflateConfig { window_bits: -15, ..zlib_rs::DeflateConfig::new(6) };
    let (packed, code) = zlib_rs::compress_slice(&mut out, data, config);
    (code == zlib_rs::ReturnCode::Ok && packed.len() < data.len()).then(|| packed.to_vec())
}

/// A ZIP of `(name, bytes)`, in memory: each entry stored uncompressed, or
/// deflated where that is smaller, with the central directory and end record
/// after them.
pub(crate) fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0u32;
    for (name, data) in entries {
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        let packed = deflated(data);
        let (method, body) = match &packed {
            Some(p) => (8u16, p.as_slice()),
            None => (0u16, data.as_slice()),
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
        out.extend_from_slice(&local);
        out.extend_from_slice(body);
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes()); // central directory
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&method.to_le_bytes()); // 0 = Store, 8 = Deflate
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&packed_size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
        offset = offset.wrapping_add((local.len() + body.len()) as u32);
    }
    let central_at = offset;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes()); // end of central directory
    out.extend_from_slice(&0u16.to_le_bytes()); // this disk
    out.extend_from_slice(&0u16.to_le_bytes()); // disk with the directory
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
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

/// One entry of a ZIP's central directory.
pub(crate) struct ZipEntry<'a> {
    /// The name as stored (always `/`-separated here; callers check it).
    pub(crate) name: &'a str,
    method: u16,
    comp_size: usize,
    uncomp_size: usize,
    local_header_offset: usize,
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

/// The bytes of `entry`, refusing an entry that inflates past `max_entry_bytes`.
pub(crate) fn extract_entry_bytes_with_limit(
    data: &[u8],
    entry: &ZipEntry<'_>,
    max_entry_bytes: usize,
) -> Result<Vec<u8>> {
    if entry.uncomp_size > max_entry_bytes {
        bail!("entry {} exceeds size limit ({} bytes)", entry.name, entry.uncomp_size);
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
    let payload_end = payload_start.checked_add(entry.comp_size).context("payload end overflow")?;
    let compressed = data.get(payload_start..payload_end).context("entry payload truncated")?;

    match entry.method {
        0 => Ok(compressed.to_vec()),
        8 => inflate_raw(compressed, entry.uncomp_size, max_entry_bytes, entry.name),
        other => bail!("unsupported ZIP compression method {other} for {}", entry.name),
    }
}

fn inflate_raw(compressed: &[u8], expected_len: usize, max_entry_bytes: usize, name: &str) -> Result<Vec<u8>> {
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
            .decompress(&compressed[in_pos..], &mut out[out_pos..], zlib_rs::InflateFlush::NoFlush)
            .map_err(|rc| anyhow::anyhow!("deflate error {rc:?} extracting {name}"))?;
        let next_in = state.total_in() as usize;
        let next_out = state.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                out.truncate(next_out);
                return Ok(out);
            }
            zlib_rs::Status::Ok | zlib_rs::Status::BufError if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            other => bail!("unexpected deflate status {other:?} extracting {name}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ZIP a reader sees: every local header's name and data.
    fn entries_of(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        parse_zip_directory(zip)
            .unwrap()
            .iter()
            .map(|e| (e.name.to_owned(), extract_entry_bytes_with_limit(zip, e, 1 << 20).unwrap()))
            .collect()
    }

    #[test]
    fn the_zip_holds_what_was_put_in_it_and_deflates_the_large_entries() {
        let big: Vec<u8> = (0..5000).flat_map(|i| format!("line {i}\n").into_bytes()).collect();
        let entries = vec![("a/large.txt".to_owned(), big.clone()), ("small".to_owned(), b"ab".to_vec())];
        let zip = zip_bytes(&entries);
        assert_eq!(entries_of(&zip), entries);
        // (crc32 of "123456789" is the format's check value)
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let directory = parse_zip_directory(&zip).unwrap();
        let large = extract_entry_bytes_with_limit(&zip, &directory[0], 1 << 20).unwrap();
        assert_eq!(large, big);
        // (the small one would grow: stored)
        assert_eq!(directory[1].method, 0);
    }
}
