//! The release's folders packed into the program (`build.rs` `bundle`):
//! written out beside it at start, before anything loads from them (the
//! Agility SDK's runtime in `D3D12\` is loaded at the first D3D12 call), so
//! that one file is the whole release. A file already there and the same is
//! left alone; a stamp beside the program (`.revictory-bundle`, the packed
//! files' combined hash) skips even that look once all are written. A build
//! without them packed writes nothing.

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
    let in_place = |file: &Bundled| {
        std::fs::metadata(dir.join(file.path)).is_ok_and(|m| m.len() == file.raw_len as u64)
    };
    if std::fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == stamp_text)
        && BUNDLED.iter().all(in_place)
    {
        return;
    }
    let mut written = 0usize;
    let mut failed = Vec::new();
    for file in BUNDLED {
        let path = dir.join(file.path);
        let same = in_place(file)
            && std::fs::read(&path).is_ok_and(|have| *blake3::hash(&have).as_bytes() == file.hash);
        if same {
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
            Ok(()) => written += 1,
            Err(e) => failed.push(format!("{}: {e}", file.path)),
        }
    }
    if failed.is_empty() {
        let _ = std::fs::write(&stamp, &stamp_text);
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
