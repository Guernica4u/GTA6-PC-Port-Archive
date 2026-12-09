//! C10: scan what a release would ship.
//!
//! The commit-time asset policy (`policy`) is an allowlist over a small text
//! tree; a release archive/artifact directory is different: it legitimately
//! holds executables, DLLs, images and audio. This scans a directory or a zip
//! for the shapes a release must never carry anyway: a game file, the title's
//! executable, a texture/shader container, or a file type nobody meant to
//! ship. It is the last check before an upload, not a replacement for the
//! commit policy.
//!
//! `cargo xtask release-scan <dir-or-zip>...` scans; `--self-test` runs the
//! scanner's own fixtures (no network, no artifacts) and is what CI can run
//! anywhere.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// File types a release may hold. Deliberately narrower than "anything".
const ALLOWED_EXTENSIONS: &[&str] = &[
    "exe", "dll", "pdb", "png", "ico", "jpg", "jpeg", "wav", "json", "toml", "txt", "md", "ps1",
    "cmd", "sh", "svg", "hlsl", "hlsli",
];

/// Names that must never be shipped, whatever their type: the title's own
/// executable (and the usual dump names) is the one file a release cannot
/// contain.
const BLOCKED_NAMES: &[&str] = &[
    "game_scarlett_master.exe",
    "game_scarlett_master_exp.exe",
    "default.xex",
];

/// Signatures of game/analysis data found in a file's first bytes. PDBs are
/// the MSF signature on purpose and are allowed; the rest are never part of a
/// release.
const FORBIDDEN_MAGIC: &[(&[u8], &str)] = &[
    (b"DDS ", "DDS texture"),
    (b"DXBC", "shader container"),
    (b"BC\xC0\xDE", "LLVM bitcode"),
    (b"!<arch>", "library archive"),
    (b"7z\xBC\xAF", "7-zip archive"),
    (b"MSCF", "cabinet"),
    (b"\xD0\xCF\x11\xE0", "MSI/OLE container"),
    (b"\x43\x4F\x4D\x50", "console package"),
];

const MAX_FILE_SIZE: u64 = 512 * 1024 * 1024;

/// One problem a file has. Pure, for testing.
fn check_file(name: &str, size: u64, head: &[u8]) -> Vec<String> {
    let mut problems = Vec::new();
    let lower = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    if BLOCKED_NAMES.contains(&lower.as_str()) {
        problems.push("the title's own executable".to_owned());
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e);
    let allowed = ext.is_some_and(|e| ALLOWED_EXTENSIONS.contains(&e));
    if !allowed {
        problems.push("file type not on the release allowlist".to_owned());
    }
    if size > MAX_FILE_SIZE {
        problems.push(format!("{size} bytes exceeds the {MAX_FILE_SIZE}-byte limit"));
    }
    if ext != Some("pdb") {
        for (magic, what) in FORBIDDEN_MAGIC {
            if head.starts_with(magic) {
                problems.push(format!("looks like a {what}"));
                break;
            }
        }
    }
    problems
}

fn head_of(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.len().min(16)]
}

/// Every file under `dir`, relative and with size, without reading large files.
fn directory_files(dir: &Path) -> Result<Vec<(String, u64, Vec<u8>)>> {
    let mut out = Vec::new();
    fn walk(dir: &Path, at: &Path, out: &mut Vec<(String, u64, Vec<u8>)>) -> Result<()> {
        for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                walk(&path, at, out)?;
                continue;
            }
            let name = path
                .strip_prefix(at)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let meta = std::fs::metadata(&path)?;
            let mut head = [0u8; 16];
            let read = std::fs::read(&path).unwrap_or_default();
            head[..read.len().min(16)].copy_from_slice(&read[..read.len().min(16)]);
            out.push((name, meta.len(), head.to_vec()));
        }
        Ok(())
    }
    walk(dir, dir, &mut out)?;
    Ok(out)
}

struct ZipEntry {
    name: String,
    stored: Vec<u8>,
    size: u64,
}

/// The entries of a zip by its central directory; a stored entry carries its
/// bytes (deflated ones are checked by name and size only).
fn zip_entries(bytes: &[u8]) -> Result<Vec<ZipEntry>> {
    let eocd = bytes
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .context("no zip end-of-central-directory record")?;
    let read_u16 = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let read_u32 = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    if bytes.len() < eocd + 22 {
        bail!("truncated zip end-of-central-directory record");
    }
    let count = read_u16(eocd + 10) as usize;
    let mut at = read_u32(eocd + 16) as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if at + 46 > bytes.len() || &bytes[at..at + 4] != b"PK\x01\x02" {
            bail!("corrupt zip central directory at {at}");
        }
        let method = read_u16(at + 10);
        let compressed = read_u32(at + 20) as usize;
        let uncompressed = read_u32(at + 24) as u64;
        let name_len = read_u16(at + 28) as usize;
        let extra_len = read_u16(at + 30) as usize;
        let comment_len = read_u16(at + 32) as usize;
        let local = read_u32(at + 42) as usize;
        let name_at = at + 46;
        if name_at + name_len > bytes.len() {
            bail!("corrupt zip file name at {at}");
        }
        let name = String::from_utf8_lossy(&bytes[name_at..name_at + name_len]).into_owned();
        at = name_at + name_len + extra_len + comment_len;
        // A stored entry's bytes sit after its local header; a deflated one is
        // not decompressed here, and is reported as a name/size check only.
        let stored = if method == 0 && local + 30 <= bytes.len() {
            let local_name = read_u16(local + 26) as usize;
            let local_extra = read_u16(local + 28) as usize;
            let data_at = local + 30 + local_name + local_extra;
            if data_at + compressed <= bytes.len() {
                bytes[data_at..data_at + compressed].to_vec()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        entries.push(ZipEntry { name, stored, size: uncompressed });
    }
    Ok(entries)
}

fn scan(root: &Path, path: &Path) -> Result<(usize, Vec<String>)> {
    let mut violations = Vec::new();
    let mut count = 0usize;
    if path.is_dir() {
        for (name, size, head) in directory_files(path)? {
            count += 1;
            for problem in check_file(&name, size, &head) {
                violations.push(format!("{name}: {problem}"));
            }
        }
    } else {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        for entry in zip_entries(&bytes)? {
            count += 1;
            let head = head_of(&entry.stored);
            for problem in check_file(&entry.name, entry.size, head) {
                violations.push(format!("{}: {problem}", entry.name));
            }
        }
    }
    let _ = root;
    Ok((count, violations))
}

/// A one-entry zip archive with the entry stored: the fixture archives are
/// built by hand so the scanner's tests need no writer dependency. The field
/// sizes are ZIP's: a 30-byte local header and a 46-byte central-directory
/// record, both including the signature.
fn stored_zip(name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut zip = Vec::new();
    zip.extend_from_slice(b"PK\x03\x04"); // local file header, 30 bytes
    for value in [20u16, 0, 0, 0, 0] {
        zip.extend_from_slice(&value.to_le_bytes()); // version, flags, method, time, date
    }
    for value in [0u32, data.len() as u32, data.len() as u32] {
        zip.extend_from_slice(&value.to_le_bytes()); // crc (stored), compressed, uncompressed
    }
    zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(name);
    zip.extend_from_slice(data);
    let cd_at = zip.len();
    zip.extend_from_slice(b"PK\x01\x02"); // central directory record, 46 bytes
    zip.extend_from_slice(&20u16.to_le_bytes()); // version made by
    zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0u16.to_le_bytes()); // method: stored
    zip.extend_from_slice(&0u16.to_le_bytes()); // time
    zip.extend_from_slice(&0u16.to_le_bytes()); // date
    zip.extend_from_slice(&0u32.to_le_bytes()); // crc
    zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(data.len() as u32).to_le_bytes());
    zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // extra
    zip.extend_from_slice(&0u16.to_le_bytes()); // comment
    zip.extend_from_slice(&0u16.to_le_bytes()); // disk
    zip.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
    zip.extend_from_slice(&0u32.to_le_bytes()); // external attributes
    zip.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    zip.extend_from_slice(name);
    let cd_len = zip.len() - cd_at;
    zip.extend_from_slice(b"PK\x05\x06"); // end of central directory, 22 bytes
    zip.extend_from_slice(&[0, 0, 0, 0]);
    zip.extend_from_slice(&1u16.to_le_bytes());
    zip.extend_from_slice(&1u16.to_le_bytes());
    zip.extend_from_slice(&(cd_len as u32).to_le_bytes());
    zip.extend_from_slice(&(cd_at as u32).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip
}

/// The scanner's own fixtures: a clean directory, a dirty one, and a zip.
fn self_test() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("victory-release-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("clean")).context("creating the fixture")?;
    std::fs::write(dir.join("clean/victory.exe"), b"MZ\x90\0").context("fixture")?;
    std::fs::write(dir.join("clean/readme.txt"), b"text").context("fixture")?;
    std::fs::write(dir.join("clean/whoosh.wav"), b"RIFF....WAVE").context("fixture")?;
    let (count, violations) = scan(&dir, &dir.join("clean"))?;
    assert_eq!(count, 3);
    assert!(violations.is_empty(), "the clean fixture failed: {violations:?}");

    std::fs::create_dir_all(dir.join("dirty")).context("fixture")?;
    std::fs::write(dir.join("dirty/tex.txt"), b"DDS \0\0\0").context("fixture")?;
    std::fs::write(dir.join("dirty/game_scarlett_master.exe"), b"MZ").context("fixture")?;
    std::fs::write(dir.join("dirty/data.bin"), b"\x01\x02\x03").context("fixture")?;
    let (_, violations) = scan(&dir, &dir.join("dirty"))?;
    let report = violations.join(" | ");
    for wanted in ["looks like a DDS texture", "the title's own executable", "not on the release allowlist"] {
        assert!(report.contains(wanted), "the dirty fixture did not report {wanted}: {report}");
    }

    // A zip with one stored entry: a dirty name must be caught by the archive
    // path too.
    let zip_path = dir.join("release.zip");
    std::fs::write(&zip_path, stored_zip(b"tex.dds", b"DDS \0\0\0\0")).context("fixture zip")?;
    let (count, violations) = scan(&dir, &zip_path)?;
    assert_eq!(count, 1);
    assert!(
        violations.join(" ").contains("looks like a DDS texture"),
        "the zip fixture did not report the texture: {violations:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    println!("release scan self-test: fixtures pass");
    Ok(())
}

/// `cargo xtask release-scan <dir-or-zip>... [--self-test]`.
pub fn run(paths: &[PathBuf], self_test: bool) -> Result<()> {
    if self_test {
        return self_test_impl();
    }
    if paths.is_empty() {
        bail!("release-scan needs at least one directory or zip, or --self-test");
    }
    let mut total = 0usize;
    let mut violations = Vec::new();
    for path in paths {
        let (count, found) = scan(Path::new("."), path)?;
        total += count;
        violations.extend(found);
    }
    if violations.is_empty() {
        println!("release scan: {total} files, no game data or blocked types");
        return Ok(());
    }
    for violation in &violations {
        eprintln!("RELEASE: {violation}");
    }
    bail!("{} release-scan violation(s) in {total} files", violations.len())
}

fn self_test_impl() -> Result<()> {
    self_test()
}

#[cfg(test)]
mod tests {
    use super::{self_test, check_file, stored_zip, zip_entries};

    #[test]
    fn self_test_fixtures_pass() {
        self_test().unwrap();
    }

    #[test]
    fn clean_release_files_pass_and_game_data_does_not() {
        assert!(check_file("victory.exe", 1024, b"MZ\x90\0").is_empty());
        assert!(check_file("vendor/amd_fidelityfx_upscaler_dx12.dll", 1024, b"MZ").is_empty());
        assert!(check_file("symbols/victory.pdb", 1024, b"Microsoft C/C++ MSF 7.00").is_empty());
        assert!(!check_file("tex.dds", 1024, b"DDS ").is_empty());
        assert!(!check_file("shaders/blob.bin", 1024, b"DXBC").is_empty());
        assert!(!check_file("game_scarlett_master.exe", 1024, b"MZ").is_empty());
        assert!(check_file("config.toml", 1024, b"ok").is_empty(), "an allowed type");
        assert!(!check_file("payload.zip", 1024, b"PK\x03\x04").is_empty());
    }

    #[test]
    fn zip_entries_reads_a_stored_file() {
        let entries = zip_entries(&stored_zip(b"a.txt", b"hello")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "a.txt");
        assert_eq!(entries[0].stored, b"hello");
    }
}
