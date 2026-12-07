//! Optimized DXIL shader pack downloader and installer.
//!
//! Fetches `shader-replace.zip` from
//! `https://github.com/ReTerryDavis/stuff/releases/download/1/shader-replace.zip`
//! and extracts validated `<16-hex>.<stage>.dxil` replacements into
//! `shader-replace/` beside `victory.exe` (or `VICTORY_SHADER_REPLACE` if set),
//! where `victory-gpu::shader_replace` automatically loads them.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::HWND;

use super::achievements::{
    download_https_with_limit, extract_entry_bytes_with_limit, parse_zip_directory,
};
use super::{CANCELLED, Progress, window};

const ARCHIVE_HOST: &str = "github.com";
const ARCHIVE_PATH: &str = "/ReTerryDavis/stuff/releases/download/1/shader-replace.zip";
pub(super) const DOWNLOAD_URL: &str =
    "https://github.com/ReTerryDavis/stuff/releases/download/1/shader-replace.zip";
/// Upper bound on downloaded shader pack archive (512 MiB; currently ~77 MiB).
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
/// Upper bound on any single extracted `.dxil` shader file (16 MiB).
const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstallStats {
    pub(super) dir: PathBuf,
    pub(super) written: usize,
    pub(super) bytes: u64,
}

/// Destination folder for optimized shader replacements:
/// `VICTORY_SHADER_REPLACE` if explicitly set and non-empty, otherwise
/// `<exe_dir>\shader-replace`.
pub(super) fn target_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("VICTORY_SHADER_REPLACE") {
        let p = PathBuf::from(dir);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    exe_dir.join("shader-replace")
}

/// Validates a shader replacement filename matching `victory-gpu`'s
/// `<16 lower-case hex digits>.<stage>.dxil` contract.
pub(super) fn is_valid_shader_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".dxil") else {
        return false;
    };
    let Some((hash, stage)) = stem.split_once('.') else {
        return false;
    };
    hash.len() == 16
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && matches!(stage, "vertex" | "pixel" | "compute" | "mesh" | "geometry")
}

/// Counts valid `.dxil` replacement files currently installed in `dir`.
pub(super) fn count_in_dir(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(is_valid_shader_filename)
                && e.metadata().is_ok_and(|m| m.is_file() && m.len() >= 32)
        })
        .count()
}

/// Counts valid `.dxil` replacement files in [`target_dir`].
pub(super) fn installed_count() -> usize {
    count_in_dir(&target_dir())
}

/// Whether the optimized shader pack is already installed locally.
pub(super) fn is_installed() -> bool {
    installed_count() > 0
}

/// Classifies a ZIP entry path and returns the flat destination filename if it
/// is a valid `<hash>.<stage>.dxil` at the archive root or inside one folder
/// (e.g., `shader-replace/<hash>.<stage>.dxil`). Rejects path traversal.
fn classify_entry(name: &str) -> Option<&str> {
    let normalized = name.replace('\\', "/");
    if normalized.ends_with('/') {
        return None;
    }
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if parts.iter().any(|p| *p == ".." || *p == ".") {
        return None;
    }
    let file = match parts.as_slice() {
        [file] | [_, file] => *file,
        _ => return None,
    };
    // Return the slice from `name` itself so lifetime matches `&str`.
    let base = name.rsplit(['/', '\\']).next()?;
    (base == file && is_valid_shader_filename(base)).then_some(base)
}

/// Extracts all validated `.dxil` files from `zip_bytes` into `dest`,
/// atomically writing each file via a `.tmp` sibling and reporting progress.
pub(super) fn extract_shader_zip<F>(
    zip_bytes: &[u8],
    dest: &Path,
    mut on_progress: F,
) -> Result<InstallStats>
where
    F: FnMut(usize, usize),
{
    let entries = parse_zip_directory(zip_bytes)?;
    let relevant: Vec<_> = entries
        .iter()
        .filter_map(|e| classify_entry(e.name).map(|file| (e, file)))
        .collect();
    if relevant.is_empty() {
        bail!("no valid .dxil shader files found in archive");
    }

    std::fs::create_dir_all(dest)
        .with_context(|| format!("could not create {}", dest.display()))?;

    let total = relevant.len();
    let mut written = 0usize;
    let mut bytes_written = 0u64;

    for (idx, (entry, file)) in relevant.into_iter().enumerate() {
        if CANCELLED.load(Ordering::Acquire) {
            bail!("cancelled");
        }
        let bytes = extract_entry_bytes_with_limit(zip_bytes, entry, MAX_ENTRY_BYTES)?;
        if bytes.len() < 32 || bytes.get(0..4) != Some(b"DXBC") {
            continue;
        }
        let target = dest.join(file);
        let tmp = dest.join(format!("{file}.tmp"));
        std::fs::write(&tmp, &bytes)
            .with_context(|| format!("writing {}", tmp.display()))?;
        if let Err(err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("installing {}", target.display()));
        }
        written += 1;
        bytes_written += bytes.len() as u64;
        if idx % 16 == 0 || idx + 1 == total {
            on_progress(idx + 1, total);
        }
    }

    if written == 0 {
        bail!("archive contained no valid DXBC/DXIL shader containers");
    }
    Ok(InstallStats {
        dir: dest.to_path_buf(),
        written,
        bytes: bytes_written,
    })
}

/// Downloads and installs the optimized DXIL shader pack into [`target_dir`],
/// updating the launcher's progress bar along the way.
pub(super) fn download_and_install(hwnd: HWND) -> Result<InstallStats> {
    let dest = target_dir();
    // Quick write-permission check before spending ~77 MB of bandwidth.
    std::fs::create_dir_all(&dest).with_context(|| {
        format!(
            "cannot create {} — try running the launcher as Administrator or moving the folder to a writable location",
            dest.display()
        )
    })?;
    let probe = dest.join(".write-test");
    std::fs::write(&probe, b"ok").with_context(|| {
        format!(
            "folder {} is not writable — try running as Administrator or moving the game folder",
            dest.display()
        )
    })?;
    let _ = std::fs::remove_file(&probe);

    window::progress(
        hwnd,
        Some(Progress {
            step: 1,
            steps: 2,
            title: "Downloading optimized shader pack".to_owned(),
            done: 0,
            total: 0,
            detail: "Connecting to github.com/ReTerryDavis/stuff...".to_owned(),
        }),
    );

    let zip_bytes =
        download_https_with_limit(ARCHIVE_HOST, ARCHIVE_PATH, MAX_ARCHIVE_BYTES, |got, total| {
            let detail = if total > 0 {
                format!(
                    "Downloading shader-replace.zip ({:.1} / {:.1} MB)...",
                    got as f64 / (1024.0 * 1024.0),
                    total as f64 / (1024.0 * 1024.0),
                )
            } else {
                format!(
                    "Downloading shader-replace.zip ({:.1} MB)...",
                    got as f64 / (1024.0 * 1024.0),
                )
            };
            window::progress(
                hwnd,
                Some(Progress {
                    step: 1,
                    steps: 2,
                    title: "Downloading optimized shader pack".to_owned(),
                    done: got,
                    total,
                    detail,
                }),
            );
        })?;

    if CANCELLED.load(Ordering::Acquire) {
        bail!("cancelled");
    }

    let stats = extract_shader_zip(&zip_bytes, &dest, |done, total| {
        window::progress(
            hwnd,
            Some(Progress {
                step: 2,
                steps: 2,
                title: "Installing optimized shaders".to_owned(),
                done,
                total,
                detail: format!("Extracting shaders ({done} / {total})..."),
            }),
        );
    })?;

    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal valid ZIP builder (Stored entries) for unit-testing extraction.
    fn make_stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in files {
            let local_offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // stored
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn fake_dxil() -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[0..4].copy_from_slice(b"DXBC");
        b
    }

    #[test]
    fn validates_shader_filenames_and_rejects_traversal() {
        assert!(is_valid_shader_filename("0123456789abcdef.pixel.dxil"));
        assert!(is_valid_shader_filename("deadbeefcafebabe.compute.dxil"));
        assert!(is_valid_shader_filename("0000000000000001.mesh.dxil"));
        assert!(!is_valid_shader_filename("0123456789ABCDEF.pixel.dxil"));
        assert!(!is_valid_shader_filename("short.pixel.dxil"));
        assert!(!is_valid_shader_filename("0123456789abcdef.hull.dxil"));
        assert!(!is_valid_shader_filename("readme.txt"));

        assert_eq!(
            classify_entry("shader-replace/0123456789abcdef.pixel.dxil"),
            Some("0123456789abcdef.pixel.dxil")
        );
        assert_eq!(
            classify_entry("0123456789abcdef.compute.dxil"),
            Some("0123456789abcdef.compute.dxil")
        );
        assert_eq!(classify_entry("../0123456789abcdef.pixel.dxil"), None);
        assert_eq!(classify_entry("a/b/0123456789abcdef.pixel.dxil"), None);
        assert_eq!(classify_entry("shader-replace/"), None);
    }

    #[test]
    fn extracts_both_root_and_subfolder_dxil_and_ignores_junk() {
        let dxil = fake_dxil();
        let zip = make_stored_zip(&[
            ("shader-replace/", b""),
            ("shader-replace/0123456789abcdef.pixel.dxil", &dxil),
            ("fedcba9876543210.compute.dxil", &dxil),
            ("shader-replace/README.txt", b"ignored"),
            ("../0123456789abcdef.vertex.dxil", &dxil),
            ("shader-replace/1111111111111111.mesh.dxil", b"not-a-dxbc"),
        ]);
        let dir = std::env::temp_dir().join(format!(
            "revictory-shader-pack-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let stats = extract_shader_zip(&zip, &dir, |_, _| {}).expect("extract");
        assert_eq!(stats.written, 2);
        assert_eq!(count_in_dir(&dir), 2);
        assert!(dir.join("0123456789abcdef.pixel.dxil").is_file());
        assert!(dir.join("fedcba9876543210.compute.dxil").is_file());
        assert!(!dir.join("README.txt").exists());
        assert!(!dir.join("1111111111111111.mesh.dxil").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
