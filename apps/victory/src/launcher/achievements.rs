//! First-play achievement metadata and icon cache downloader.
//!
//! Fetches `achievements-list.txt` and `icons/<id>.png` from
//! `https://github.com/ReTerryDavis/stuff` (via its single `main.zip` archive)
//! into `%LOCALAPPDATA%\revictory\` on first play so ReVIctory ships no game
//! metadata or artwork in its own repository while still showing official
//! achievement names, descriptions, points, and icons in-game.
//!
//! Offline or transient network errors are logged and never block launching
//! the game. `VICTORY_ACHIEVEMENTS=0` skips caching altogether.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};

use super::{CANCELLED, Progress, wide, window};

const ARCHIVE_HOST: &str = "github.com";
const ARCHIVE_PATH: &str = "/ReTerryDavis/stuff/archive/refs/heads/main.zip";
const LIST_FILE: &str = "achievements-list.txt";
const ICONS_DIR: &str = "achievement-icons";
/// Upper bound on downloaded archive size (32 MiB; expected archive is ~2.8 MiB).
const MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
/// Upper bound on any single extracted file (4 MiB).
const MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;

/// Returns `true` when the local achievement cache is missing either
/// `achievements-list.txt` or cached PNG icons under `achievement-icons/`.
pub(super) fn needs_sync(home: &Path) -> bool {
    if std::env::var_os("VICTORY_ACHIEVEMENTS").is_some_and(|v| v == "0") {
        return false;
    }
    let list_ok = std::fs::metadata(home.join(LIST_FILE)).is_ok_and(|m| m.is_file() && m.len() > 0);
    if !list_ok {
        return true;
    }
    !has_cached_icons(&home.join(ICONS_DIR))
}

fn has_cached_icons(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.path()
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            && e.metadata().is_ok_and(|m| m.is_file() && m.len() > 8)
    })
}

/// First-play cache step run before launching the game: downloads and extracts
/// `achievements-list.txt` and `achievement-icons/*.png` when not cached yet.
///
/// Failures (offline, DNS, timeout, HTTP error) are recorded in `log_path` and
/// swallowed so launching the game is never blocked.
pub(super) fn sync_if_needed(home: &Path, log_path: &Path, hwnd: HWND) {
    if !needs_sync(home) || CANCELLED.load(Ordering::Acquire) {
        return;
    }
    window::status(hwnd, "Caching achievements & icons...");
    window::progress(
        hwnd,
        Some(Progress {
            step: 1,
            steps: 1,
            title: "Caching achievements & icons".to_owned(),
            done: 0,
            total: 0,
            detail: "Connecting to github.com/ReTerryDavis/stuff...".to_owned(),
        }),
    );

    let result = sync_now(home, hwnd);
    window::progress(hwnd, None);

    match result {
        Ok(stats) => {
            log_line(
                log_path,
                &format!(
                    "achievements cache: saved {} list entries and {} icons into {}",
                    stats.list_entries,
                    stats.icons_written,
                    home.display()
                ),
            );
        }
        Err(err) => {
            log_line(
                log_path,
                &format!("achievements cache: skipped ({err:#}); continuing launch"),
            );
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SyncStats {
    pub(super) list_entries: usize,
    pub(super) icons_written: usize,
}

fn sync_now(home: &Path, hwnd: HWND) -> Result<SyncStats> {
    let zip_bytes = download_https(ARCHIVE_HOST, ARCHIVE_PATH, |got, total| {
        let detail = if total > 0 {
            format!(
                "Downloading achievement pack ({:.1} / {:.1} MB)...",
                got as f64 / (1024.0 * 1024.0),
                total as f64 / (1024.0 * 1024.0),
            )
        } else {
            format!(
                "Downloading achievement pack ({:.1} MB)...",
                got as f64 / (1024.0 * 1024.0),
            )
        };
        window::progress(
            hwnd,
            Some(Progress {
                step: 1,
                steps: 1,
                title: "Caching achievements & icons".to_owned(),
                done: got,
                total,
                detail,
            }),
        );
    })?;

    if CANCELLED.load(Ordering::Acquire) {
        bail!("cancelled");
    }

    extract_stuff_zip(&zip_bytes, home, |done, total| {
        window::progress(
            hwnd,
            Some(Progress {
                step: 1,
                steps: 1,
                title: "Caching achievements & icons".to_owned(),
                done,
                total,
                detail: format!("Extracting icons ({done} / {total})..."),
            }),
        );
    })
}

fn log_line(log_path: &Path, line: &str) {
    if let Some(dir) = log_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// RAII wrapper for WinHTTP `HINTERNET` handles.
struct WinHttpHandle(*mut core::ffi::c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: owned HINTERNET handle returned by WinHttpOpen / Connect / OpenRequest.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// Performs an HTTPS GET request via WinHTTP (following HTTPS redirects
/// automatically) and streams the response body into memory, bounded by
/// `max_bytes`.
pub(super) fn download_https_with_limit<F>(
    host: &str,
    path: &str,
    max_bytes: usize,
    mut on_progress: F,
) -> Result<Vec<u8>>
where
    F: FnMut(usize, usize),
{
    let agent = wide("ReVIctory-Launcher/0.6");
    // SAFETY: valid NUL-terminated UTF-16 user agent string.
    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    });
    if session.0.is_null() {
        bail!("WinHttpOpen failed: {}", std::io::Error::last_os_error());
    }
    // Keep connect/resolve short so offline users never wait long before play,
    // while allowing large downloads sufficient receive timeout per read.
    // SAFETY: valid session handle.
    unsafe {
        WinHttpSetTimeouts(session.0, 6_000, 10_000, 15_000, 30_000);
    }

    let host_w = wide(host);
    // SAFETY: valid session handle and NUL-terminated UTF-16 host name.
    let connect = WinHttpHandle(unsafe {
        WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0)
    });
    if connect.0.is_null() {
        bail!(
            "WinHttpConnect({host}) failed: {}",
            std::io::Error::last_os_error()
        );
    }

    let verb_w = wide("GET");
    let path_w = wide(path);
    // SAFETY: valid connection handle and NUL-terminated UTF-16 verb/path.
    let request = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        bail!(
            "WinHttpOpenRequest({path}) failed: {}",
            std::io::Error::last_os_error()
        );
    }

    // SAFETY: valid request handle; no extra headers or body.
    let sent = unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) };
    if sent == 0 {
        bail!(
            "WinHttpSendRequest failed: {}",
            std::io::Error::last_os_error()
        );
    }

    // SAFETY: valid request handle after successful WinHttpSendRequest.
    if unsafe { WinHttpReceiveResponse(request.0, null_mut()) } == 0 {
        bail!(
            "WinHttpReceiveResponse failed: {}",
            std::io::Error::last_os_error()
        );
    }

    let mut status_code: u32 = 0;
    let mut status_len = size_of::<u32>() as u32;
    // SAFETY: querying numeric HTTP status code into properly sized `u32`.
    let got_status = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status_code).cast(),
            &raw mut status_len,
            null_mut(),
        )
    };
    if got_status == 0 || status_code != 200 {
        bail!("HTTP status {status_code} downloading https://{host}{path}");
    }

    let mut content_len: u32 = 0;
    let mut cl_size = size_of::<u32>() as u32;
    // SAFETY: optional Content-Length header query into `u32`.
    let total = if unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut content_len).cast(),
            &raw mut cl_size,
            null_mut(),
        )
    } != 0
    {
        content_len as usize
    } else {
        0
    };
    if total > max_bytes {
        bail!("archive too large ({total} bytes)");
    }

    let mut body = Vec::with_capacity(total.min(16 * 1024 * 1024));
    let mut last_report = 0usize;
    loop {
        if CANCELLED.load(Ordering::Acquire) {
            bail!("cancelled");
        }
        let mut avail: u32 = 0;
        // SAFETY: valid request handle and valid output pointer.
        if unsafe { WinHttpQueryDataAvailable(request.0, &raw mut avail) } == 0 {
            bail!(
                "WinHttpQueryDataAvailable failed: {}",
                std::io::Error::last_os_error()
            );
        }
        if avail == 0 {
            break;
        }
        let chunk_len = (avail as usize).min(256 * 1024);
        if body.len().saturating_add(chunk_len) > max_bytes {
            bail!("archive exceeded {max_bytes} bytes");
        }
        let start = body.len();
        body.resize(start + chunk_len, 0);
        let mut read: u32 = 0;
        // SAFETY: slice has `chunk_len` writable bytes.
        let ok = unsafe {
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast(),
                chunk_len as u32,
                &raw mut read,
            )
        };
        if ok == 0 {
            bail!(
                "WinHttpReadData failed: {}",
                std::io::Error::last_os_error()
            );
        }
        body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
        if body.len() - last_report >= 128 * 1024 || (total > 0 && body.len() >= total) {
            on_progress(body.len(), total);
            last_report = body.len();
        }
    }
    on_progress(body.len(), total.max(body.len()));
    Ok(body)
}

fn download_https<F>(host: &str, path: &str, on_progress: F) -> Result<Vec<u8>>
where
    F: FnMut(usize, usize),
{
    download_https_with_limit(host, path, MAX_ARCHIVE_BYTES, on_progress)
}

/// Validates and maps an archive entry path to its destination under `home`.
///
/// Accepts only:
/// - `<root>/achievements-list.txt` (or `achievements-list.txt`) -> `home/achievements-list.txt`
/// - `<root>/icons/<digits>.png` (or `icons/<digits>.png`) -> `home/achievement-icons/<digits>.png`
enum Target {
    List,
    Icon(String),
}

fn classify_entry(name: &str) -> Option<Target> {
    let normalized = name.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if parts.iter().any(|p| *p == ".." || *p == ".") {
        return None;
    }
    match parts.as_slice() {
        [LIST_FILE] | [_, LIST_FILE] => Some(Target::List),
        ["icons", file] | [_, "icons", file] => {
            let stem = file.strip_suffix(".png")?;
            if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()) {
                Some(Target::Icon((*file).to_owned()))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) struct ZipEntry<'a> {
    pub(super) name: &'a str,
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
pub(super) fn parse_zip_directory(data: &[u8]) -> Result<Vec<ZipEntry<'_>>> {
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

pub(super) fn extract_entry_bytes_with_limit(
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

fn extract_entry_bytes(data: &[u8], entry: &ZipEntry<'_>) -> Result<Vec<u8>> {
    extract_entry_bytes_with_limit(data, entry, MAX_ENTRY_BYTES)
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

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(())
}

/// Extracts `achievements-list.txt` and `icons/<id>.png` from `zip_bytes` into
/// `home` atomically.
pub(super) fn extract_stuff_zip<F>(
    zip_bytes: &[u8],
    home: &Path,
    mut on_progress: F,
) -> Result<SyncStats>
where
    F: FnMut(usize, usize),
{
    let entries = parse_zip_directory(zip_bytes)?;
    let relevant: Vec<(&ZipEntry<'_>, Target)> = entries
        .iter()
        .filter_map(|e| classify_entry(e.name).map(|t| (e, t)))
        .collect();
    if relevant.is_empty() {
        bail!("archive contained no achievements-list.txt or icons");
    }

    let total = relevant.len();
    let icons_dir = home.join(ICONS_DIR);
    std::fs::create_dir_all(&icons_dir)?;

    let mut stats = SyncStats::default();
    let mut seen_icons = HashSet::new();

    for (idx, (entry, target)) in relevant.into_iter().enumerate() {
        if CANCELLED.load(Ordering::Acquire) {
            bail!("cancelled");
        }
        let bytes = extract_entry_bytes(zip_bytes, entry)?;
        match target {
            Target::List => {
                let text =
                    std::str::from_utf8(&bytes).context("achievements-list.txt is not UTF-8")?;
                let count = text
                    .lines()
                    .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                    .count();
                if count > 0 {
                    write_atomic(&home.join(LIST_FILE), &bytes)?;
                    stats.list_entries = count;
                }
            }
            Target::Icon(file_name) => {
                if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && seen_icons.insert(file_name.clone()) {
                    write_atomic(&icons_dir.join(file_name), &bytes)?;
                    stats.icons_written += 1;
                }
            }
        }
        on_progress(idx + 1, total);
    }

    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal valid ZIP containing Stored (`method=0`) and Deflate (`method=8`) entries.
    fn make_test_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, content, compress) in files {
            let offset = out.len() as u32;
            let (method, payload): (u16, Vec<u8>) = if compress {
                let mut def = zlib_rs::Deflate::new(6, false, 15);
                let mut buf = vec![0u8; content.len() + 64];
                let status = def
                    .compress(content, &mut buf, zlib_rs::DeflateFlush::Finish)
                    .expect("deflate");
                assert_eq!(status, zlib_rs::Status::StreamEnd);
                buf.truncate(def.total_out() as usize);
                (8, buf)
            } else {
                (0, content.to_vec())
            };
            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes()); // version
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // time/date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc32 (unused here)
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            // Central directory header
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(content.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk
            cd.extend_from_slice(&0u16.to_le_bytes()); // int attrs
            cd.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // End of central directory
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

    #[test]
    fn classifies_only_expected_archive_paths() {
        assert!(matches!(
            classify_entry("stuff-main/achievements-list.txt"),
            Some(Target::List)
        ));
        assert!(matches!(
            classify_entry("achievements-list.txt"),
            Some(Target::List)
        ));
        assert!(matches!(
            classify_entry("stuff-main/icons/42.png"),
            Some(Target::Icon(ref f)) if f == "42.png"
        ));
        assert!(matches!(
            classify_entry("stuff-main/icons/1000.png"),
            Some(Target::Icon(ref f)) if f == "1000.png"
        ));
        assert!(classify_entry("stuff-main/README.md").is_none());
        assert!(classify_entry("stuff-main/achievements.json").is_none());
        assert!(classify_entry("stuff-main/icons/../evil.png").is_none());
        assert!(classify_entry("stuff-main/icons/notanumber.png").is_none());
    }

    #[test]
    fn extracts_list_and_icons_and_clears_needs_sync() {
        let dir = tempfile::tempdir().unwrap();
        assert!(needs_sync(dir.path()));

        let list_txt =
            b"# header\n1\t5\t\tFirst\tComplete intro.\n1000\t0\tp\tLegend\tUnlock all.\n";
        let fake_png = b"\x89PNG\r\n\x1a\nfake-png-body";
        let zip = make_test_zip(&[
            ("stuff-main/README.md", b"ignored", true),
            ("stuff-main/achievements-list.txt", list_txt, true),
            ("stuff-main/icons/1.png", fake_png, false),
            ("stuff-main/icons/1000.png", fake_png, true),
            ("stuff-main/icons/bad.png", fake_png, false),
        ]);

        let stats = extract_stuff_zip(&zip, dir.path(), |_, _| {}).unwrap();
        assert_eq!(
            stats,
            SyncStats {
                list_entries: 2,
                icons_written: 2
            }
        );
        assert_eq!(std::fs::read(dir.path().join(LIST_FILE)).unwrap(), list_txt);
        assert_eq!(
            std::fs::read(dir.path().join(ICONS_DIR).join("1.png")).unwrap(),
            fake_png
        );
        assert_eq!(
            std::fs::read(dir.path().join(ICONS_DIR).join("1000.png")).unwrap(),
            fake_png
        );
        assert!(!dir.path().join(ICONS_DIR).join("bad.png").exists());
        assert!(!needs_sync(dir.path()));
    }

    #[test]
    #[ignore = "requires internet access to github.com/ReTerryDavis/stuff"]
    fn live_download_and_extract_from_github() {
        let dir = tempfile::tempdir().unwrap();
        let zip = download_https(ARCHIVE_HOST, ARCHIVE_PATH, |_, _| {}).expect("WinHTTP download");
        assert!(
            zip.len() > 1_000_000,
            "unexpected small zip: {} bytes",
            zip.len()
        );
        let stats = extract_stuff_zip(&zip, dir.path(), |_, _| {}).expect("extract real zip");
        assert!(
            stats.list_entries >= 50,
            "expected >= 50 entries, got {}",
            stats.list_entries
        );
        assert!(
            stats.icons_written >= 50,
            "expected >= 50 icons, got {}",
            stats.icons_written
        );
        assert!(!needs_sync(dir.path()));
    }
}
