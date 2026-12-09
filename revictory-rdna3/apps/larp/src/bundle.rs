//! The release's folders packed into the program (`build.rs` `bundle`):
//! written out beside it at start, before anything loads from them (the
//! Agility SDK's runtime in `D3D12\` is loaded at the first D3D12 call), so
//! that one file is the whole release. A file already there and the same is
//! left alone; a stamp beside the program (`.revictory-bundle`: the packed
//! files' combined hash, then each file's size, write time and hash as it
//! was written) skips even that look while every file is as it was written.
//! One whose size or write time changed is hashed: a file of `dlss\` or
//! `fsr\` that is neither the packed one nor the one written last was put
//! there by hand (a newer DLSS, say) and is kept; anything else is written
//! again. A build without them packed writes nothing.

struct Bundled {
    /// `folder/name`, beside the program.
    path: &'static str,
    raw_len: usize,
    hash: [u8; 32],
    compressed: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

/// Inflates `file`, checked against its length and hash.
fn inflate(file: &Bundled) -> Result<Vec<u8>, String> {
    let mut state = zlib_rs::Inflate::new(true, 15);
    let mut out = vec![0u8; file.raw_len];
    let (mut in_pos, mut out_pos) = (0usize, 0usize);
    loop {
        let status = state
            .decompress(
                &file.compressed[in_pos..],
                &mut out[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            )
            .map_err(|rc| format!("zlib error {rc:?}"))?;
        let (next_in, next_out) = (state.total_in() as usize, state.total_out() as usize);
        match status {
            zlib_rs::Status::StreamEnd => break,
            zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                (in_pos, out_pos) = (next_in, next_out)
            }
            other => return Err(format!("zlib status {other:?}")),
        }
    }
    if state.total_out() as usize != file.raw_len || *blake3::hash(&out).as_bytes() != file.hash {
        return Err("the inflated file is not the one packed".to_owned());
    }
    Ok(out)
}

/// Writes out what is packed and not yet beside the program. Failures are
/// logged and leave the rest as it is (the program then finds what it finds).
pub fn extract() {
    if BUNDLED.is_empty() {
        return;
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
    else {
        return;
    };
    let mut all = blake3::Hasher::new();
    for file in BUNDLED {
        all.update(file.path.as_bytes());
        all.update(&file.hash);
    }
    let stamp_text = all.finalize().to_hex().to_string();
    let stamp = dir.join(".revictory-bundle");
    let old = std::fs::read_to_string(&stamp).unwrap_or_default();
    let (old_all, recorded) = read_stamp(&old);
    let unchanged = |file: &Bundled| {
        recorded.get(file.path).is_some_and(|r| {
            (r.hash == file.hash || (r.by_hand && keep_replaced())) && seen(&dir.join(file.path)).is_some_and(|s| s == (r.len, r.time))
        })
    };
    if old_all == stamp_text && BUNDLED.iter().all(unchanged) {
        return;
    }
    let mut written = 0usize;
    let mut kept = 0usize;
    let mut failed = Vec::new();
    let mut lines = Vec::new();
    for file in BUNDLED {
        let path = dir.join(file.path);
        let bytes = std::fs::read(&path).ok();
        let have = bytes.as_deref().map(|b| *blake3::hash(b).as_bytes());
        if have == Some(file.hash) {
            if let Some((len, time)) = seen(&path) {
                lines.push(stamp_line(file.path, len, time, &file.hash, false));
            }
            continue;
        }
        // Put there by hand: not what was packed, nor what was written last
        // (or one kept as put there by hand before, swapped again or not).
        // A damaged file is not one: only a whole Windows DLL is kept.
        let by_hand = keep_replaced()
            && replaceable(file.path)
            && bytes.as_deref().is_some_and(whole_pe)
            && have.is_some_and(|h| recorded.get(file.path).is_some_and(|r| r.by_hand || r.hash != h));
        if by_hand {
            kept += 1;
            if let (Some(h), Some((len, time))) = (have, seen(&path)) {
                // Recorded as it is now: the next start looks no further.
                lines.push(stamp_line(file.path, len, time, &h, true));
            }
            continue;
        }
        let result = inflate(file).and_then(|bytes| {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let fresh = path.with_extension("new");
            std::fs::write(&fresh, &bytes).map_err(|e| e.to_string())?;
            std::fs::rename(&fresh, &path).map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => {
                written += 1;
                if let Some((len, time)) = seen(&path) {
                    lines.push(stamp_line(file.path, len, time, &file.hash, false));
                }
            }
            Err(e) => failed.push(format!("{}: {e}", file.path)),
        }
    }
    if kept > 0 {
        eprintln!("revictory: kept {kept} file(s) of dlss\\ or fsr\\ replaced by hand");
    }
    if failed.is_empty() {
        let _ = std::fs::write(&stamp, format!("{stamp_text}\n{}", lines.concat()));
    } else {
        eprintln!(
            "revictory: packed files not written beside the program: {}",
            failed.join("; ")
        );
    }
    if written > 0 {
        eprintln!("revictory: wrote {written} packed file(s) beside the program");
    }
}

/// A file's record in the stamp: as it was written (or kept).
struct Recorded {
    len: u64,
    time: u64,
    hash: [u8; 32],
    /// Kept as put there by hand (not written by us).
    by_hand: bool,
}

/// The stamp's combined hash and its records by path.
fn read_stamp(text: &str) -> (String, std::collections::HashMap<String, Recorded>) {
    let mut lines = text.lines();
    let all = lines.next().unwrap_or("").trim().to_owned();
    let records = lines
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (path, len, time, hash) = (f.next()?, f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?);
            let hash = blake3::Hash::from_hex(hash.trim()).ok()?;
            let by_hand = f.next().is_some_and(|m| m.trim() == "hand");
            Some((path.to_owned(), Recorded { len, time, hash: *hash.as_bytes(), by_hand }))
        })
        .collect();
    (all, records)
}

fn stamp_line(path: &str, len: u64, time: u64, hash: &[u8; 32], by_hand: bool) -> String {
    let mark = if by_hand { "\thand" } else { "" };
    format!("{path}\t{len}\t{time}\t{}{mark}\n", blake3::Hash::from_bytes(*hash).to_hex())
}

/// A file's size and last write time (ns since 1970), if it is there.
fn seen(path: &std::path::Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    let time = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64;
    Some((m.len(), time))
}

/// Whether DLLs replaced by hand are kept (`LARP_BUNDLE_KEEP_REPLACED`;
/// `0`: the packed ones are always written back).
fn keep_replaced() -> bool {
    std::env::var_os("LARP_BUNDLE_KEEP_REPLACED").is_none_or(|v| v != "0")
}

/// Whether `bytes` are a whole PE image: the DOS header, the PE signature
/// where it points, and every section's raw data inside the file (a file
/// cut short or overwritten in part fails one of these).
fn whole_pe(bytes: &[u8]) -> bool {
    let u16_at = |o: usize| bytes.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| bytes.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let check = || -> Option<bool> {
        if bytes.get(..2)? != b"MZ" {
            return Some(false);
        }
        let pe = u32_at(0x3c)? as usize;
        if bytes.get(pe..pe + 4)? != b"PE\0\0" {
            return Some(false);
        }
        let sections = usize::from(u16_at(pe + 6)?);
        let optional = usize::from(u16_at(pe + 20)?);
        let table = pe + 24 + optional;
        for i in 0..sections {
            let s = table + i * 40;
            let (size, at) = (u32_at(s + 16)? as usize, u32_at(s + 20)? as usize);
            if size > 0 && at.checked_add(size)? > bytes.len() {
                return Some(false);
            }
        }
        Some(sections > 0)
    };
    check().unwrap_or(false)
}

/// Whether a file of this folder may be replaced by hand (DLSS's and
/// FidelityFX's DLLs, which players swap for newer ones); the Agility
/// runtime and the replacement shaders must be the packed ones.
fn replaceable(path: &str) -> bool {
    path.starts_with("dlss/") || path.starts_with("fsr/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stamp_reads_back_its_records() {
        let h = [7u8; 32];
        let text = format!("abc\n{}bad line\n", stamp_line("dlss/x.dll", 10, 20, &h, true));
        let (all, rec) = read_stamp(&text);
        assert_eq!(all, "abc");
        assert_eq!(rec.len(), 1);
        let r = &rec["dlss/x.dll"];
        assert_eq!((r.len, r.time, r.hash, r.by_hand), (10, 20, h, true));
        // A stamp of earlier builds: the hash alone.
        assert!(read_stamp("abc").1.is_empty());
    }

    /// A small PE image: DOS header, PE signature at 0x40, one section of
    /// 0x20 bytes at 0x100.
    fn tiny_pe() -> Vec<u8> {
        let mut b = vec![0u8; 0x120];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        b[0x40..0x44].copy_from_slice(b"PE\0\0");
        b[0x46..0x48].copy_from_slice(&1u16.to_le_bytes()); // sections
        b[0x54..0x56].copy_from_slice(&0u16.to_le_bytes()); // optional header size
        let s = 0x40 + 24;
        b[s + 16..s + 20].copy_from_slice(&0x20u32.to_le_bytes());
        b[s + 20..s + 24].copy_from_slice(&0x100u32.to_le_bytes());
        b
    }

    #[test]
    fn only_a_whole_pe_counts_as_replaced_by_hand() {
        let pe = tiny_pe();
        assert!(whole_pe(&pe));
        // Cut short: its section's data is past the end.
        assert!(!whole_pe(&pe[..0x110]));
        // Not a PE at all.
        assert!(!whole_pe(b"hand"));
        let mut bad = pe.clone();
        bad[0x40] = b'X';
        assert!(!whole_pe(&bad));
    }

    #[test]
    fn only_dlss_and_fsr_files_may_be_replaced_by_hand() {
        assert!(replaceable("dlss/nvngx_dlss.dll") && replaceable("fsr/amd_fidelityfx_dx12.dll"));
        assert!(!replaceable("D3D12/D3D12Core.dll") && !replaceable("shader-replace/a.dxil"));
    }
}
