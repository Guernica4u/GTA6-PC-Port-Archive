//! Optimized DXIL shader pack downloader, updater, and installer.
//!
//! Queries GitHub Releases for `ReTerryDavis/stuff` (`releases/latest`) to find
//! the latest `shader-replace.zip` asset (falling back to release tag `1` if the
//! API is unreachable), extracts validated `<16-hex>.<stage>.dxil` replacements
//! into `shader-replace/` beside `victory.exe` (or `VICTORY_SHADER_REPLACE` if
//! set), and records the installed release version in `.shader-pack-version` so
//! the launcher can prompt users when a newer shader pack release is published.

use std::cmp::Ordering as CmpOrdering;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::HWND;

use super::achievements::{
    download_https_with_limit, extract_entry_bytes_with_limit, parse_zip_directory,
};
use super::{CANCELLED, Progress, window};

const API_HOST: &str = "api.github.com";
const LATEST_RELEASE_PATH: &str = "/repos/ReTerryDavis/stuff/releases/latest";
const ARCHIVE_HOST: &str = "github.com";
const FALLBACK_TAG: &str = "1";
const FALLBACK_ARCHIVE_PATH: &str = "/ReTerryDavis/stuff/releases/download/1/shader-replace.zip";
pub(super) const DOWNLOAD_URL: &str = "https://github.com/ReTerryDavis/stuff/releases/latest";
const DOWNLOAD_URL_PREFIX: &str = "https://github.com/ReTerryDavis/stuff/releases/download/";
const ASSET_NAME: &str = "shader-replace.zip";
const VERSION_FILE: &str = ".shader-pack-version";
/// Upper bound on GitHub Releases API JSON response (256 KiB).
const MAX_RELEASE_JSON_BYTES: usize = 256 * 1024;
/// Upper bound on downloaded shader pack archive (512 MiB; currently ~77 MiB).
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
/// Upper bound on any single extracted `.dxil` shader file (16 MiB).
const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReleaseInfo {
    pub(super) tag: String,
    pub(super) updated_at: String,
    pub(super) download_path: String,
    pub(super) size_bytes: u64,
}

impl ReleaseInfo {
    /// Stable identifier combining tag and asset update timestamp so both new
    /// releases and in-place re-uploads on the same tag are distinguished.
    pub(super) fn version_id(&self) -> String {
        if self.updated_at.is_empty() {
            self.tag.clone()
        } else {
            format!("{}@{}", self.tag, self.updated_at)
        }
    }

    /// Human-readable release label (prefixes pure numeric tags like `"2"` as `"v2"`).
    pub(super) fn display_tag(&self) -> String {
        format_display_tag(&self.tag)
    }

    fn fallback() -> Self {
        Self {
            tag: FALLBACK_TAG.to_owned(),
            updated_at: String::new(),
            download_path: FALLBACK_ARCHIVE_PATH.to_owned(),
            size_bytes: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstalledVersion {
    pub(super) tag: String,
    pub(super) updated_at: String,
}

impl InstalledVersion {
    pub(super) fn display_tag(&self) -> String {
        format_display_tag(&self.tag)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstallStats {
    pub(super) dir: PathBuf,
    pub(super) written: usize,
    pub(super) bytes: u64,
    pub(super) tag: String,
}

fn format_display_tag(tag: &str) -> String {
    let t = tag.trim();
    if t.is_empty() {
        "latest".to_owned()
    } else if t.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        format!("v{t}")
    } else {
        t.to_owned()
    }
}

/// Reads the installed shader pack version marker from `dir/.shader-pack-version`.
/// If valid `.dxil` files are already present without a marker (pre-versioning
/// install of release `1`), returns legacy tag `"1"` with empty `updated_at`.
pub(super) fn read_installed_version_in(dir: &Path) -> Option<InstalledVersion> {
    if count_in_dir(dir) == 0 {
        return None;
    }
    if let Ok(text) = std::fs::read_to_string(dir.join(VERSION_FILE)) {
        let mut tag = String::new();
        let mut updated_at = String::new();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "tag" => tag = v.trim().to_owned(),
                    "updated_at" => updated_at = v.trim().to_owned(),
                    _ => {}
                }
            }
        }
        if !tag.is_empty() {
            return Some(InstalledVersion { tag, updated_at });
        }
    }
    Some(InstalledVersion {
        tag: FALLBACK_TAG.to_owned(),
        updated_at: String::new(),
    })
}

/// Reads the installed shader pack version in [`target_dir`].
pub(super) fn installed_version() -> Option<InstalledVersion> {
    read_installed_version_in(&target_dir())
}

/// Atomically writes `dir/.shader-pack-version`.
fn write_installed_version(dir: &Path, release: &ReleaseInfo) -> Result<()> {
    let content = format!(
        "tag={}\nupdated_at={}\n",
        release.tag.replace(['\r', '\n'], ""),
        release.updated_at.replace(['\r', '\n'], ""),
    );
    let target = dir.join(VERSION_FILE);
    let tmp = dir.join(format!("{VERSION_FILE}.tmp"));
    std::fs::write(&tmp, content).with_context(|| format!("writing {}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("updating {}", target.display()));
    }
    Ok(())
}

/// Parses a numeric or dotted version tag (`"1"`, `"v2"`, `"v1.2.3"`).
fn parse_numeric_tag(tag: &str) -> Option<Vec<u32>> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(seg.parse::<u32>().ok()?);
    }
    while parts.len() > 1 && parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

/// Returns `true` when `latest` is newer than `installed`.
///
/// - Different numeric tags (`"1"` → `"2"`, `"v1.0"` → `"v1.1"`): compares numerically
///   so downgrades are never suggested.
/// - Different non-numeric tags: treats any tag change as an available update.
/// - Identical tags: returns `true` only when both carry an `updated_at` timestamp
///   and they differ (catches re-uploaded `shader-replace.zip` on the same tag,
///   while avoiding false prompts for legacy marker-less tag `"1"` installs).
pub(super) fn is_update_available(installed: &InstalledVersion, latest: &ReleaseInfo) -> bool {
    let cur = installed.tag.trim();
    let new = latest.tag.trim();
    if new.is_empty() {
        return false;
    }
    if cur != new {
        if let (Some(a), Some(b)) = (parse_numeric_tag(cur), parse_numeric_tag(new)) {
            return b.cmp(&a) == CmpOrdering::Greater;
        }
        return true;
    }
    !installed.updated_at.is_empty()
        && !latest.updated_at.is_empty()
        && installed.updated_at != latest.updated_at
}

/// Validates a GitHub download URL and returns the path portion on `github.com`.
fn validate_download_path(url: &str) -> Option<String> {
    if !url.starts_with(DOWNLOAD_URL_PREFIX)
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    url.strip_prefix("https://github.com").map(str::to_owned)
}

/// Reads a JSON string starting right after its opening `"`, handling `\"` and `\\` escapes.
fn read_json_string(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return None;
                }
                match bytes[i] {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    other => out.push(other as char),
                }
                i += 1;
            }
            _ => {
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

/// Extracts a string field `"name": "..."` from a flat JSON object slice.
fn json_object_string(obj: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let bytes = obj.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                let (val, adv) = read_json_string(&obj[i + 1..])?;
                i += 1 + adv;
                if depth == 1 && obj[start..start + 1 + adv] == key {
                    let rest = obj[i..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let vstart = after_colon.trim_start();
                        if let Some(after_q) = vstart.strip_prefix('"') {
                            return read_json_string(after_q).map(|(s, _)| s);
                        }
                    }
                }
                let _ = val;
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Extracts an unsigned integer field `"name": 12345` from a flat JSON object slice.
fn json_object_u64(obj: &str, name: &str) -> Option<u64> {
    let key = format!("\"{name}\"");
    let bytes = obj.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                let (_, adv) = read_json_string(&obj[i + 1..])?;
                i += 1 + adv;
                if depth == 1 && obj[start..start + 1 + adv] == key {
                    let rest = obj[i..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let digits: String = after_colon
                            .trim_start()
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect();
                        if !digits.is_empty() {
                            return digits.parse::<u64>().ok();
                        }
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Finds top-level `"assets": [ ... ]` and returns slices of each `{ ... }` object inside it.
fn json_assets_objects(json: &str) -> Vec<&str> {
    let bytes = json.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    let mut array_start = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                let Some((_, adv)) = read_json_string(&json[i + 1..]) else {
                    break;
                };
                i += 1 + adv;
                if depth == 1 && &json[start..start + 1 + adv] == "\"assets\"" {
                    let rest = json[i..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let vstart = after_colon.trim_start();
                        if vstart.starts_with('[') {
                            let off = json.len() - vstart.len();
                            array_start = Some(off);
                            break;
                        }
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let Some(start) = array_start else {
        return Vec::new();
    };
    let mut objects = Vec::new();
    let mut arr_depth = 0i32;
    let mut obj_start = None;
    let mut j = start;
    while j < bytes.len() {
        match bytes[j] {
            b'"' => {
                let Some((_, adv)) = read_json_string(&json[j + 1..]) else {
                    break;
                };
                j += 1 + adv;
            }
            b'[' => {
                arr_depth += 1;
                j += 1;
            }
            b']' => {
                arr_depth -= 1;
                j += 1;
                if arr_depth == 0 {
                    break;
                }
            }
            b'{' => {
                if arr_depth == 1 {
                    obj_start = Some(j);
                }
                arr_depth += 1;
                j += 1;
            }
            b'}' => {
                arr_depth -= 1;
                j += 1;
                if arr_depth == 1
                    && let Some(s) = obj_start.take()
                {
                    objects.push(&json[s..j]);
                }
            }
            _ => j += 1,
        }
    }
    objects
}

/// Parses a GitHub `/repos/ReTerryDavis/stuff/releases/latest` JSON payload into
/// [`ReleaseInfo`], requiring a validated `shader-replace.zip` asset.
pub(super) fn parse_release_json(json: &str) -> Result<ReleaseInfo> {
    let tag = json_object_string(json, "tag_name")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("GitHub release JSON missing tag_name"))?;
    let published_at = json_object_string(json, "published_at").unwrap_or_default();
    for asset in json_assets_objects(json) {
        let Some(name) = json_object_string(asset, "name") else {
            continue;
        };
        if !name.eq_ignore_ascii_case(ASSET_NAME) {
            continue;
        }
        let url = json_object_string(asset, "browser_download_url")
            .ok_or_else(|| anyhow::anyhow!("shader-replace.zip asset missing download URL"))?;
        let download_path = validate_download_path(&url)
            .ok_or_else(|| anyhow::anyhow!("rejected unexpected shader pack URL: {url}"))?;
        let updated_at = json_object_string(asset, "updated_at").unwrap_or(published_at);
        let size_bytes = json_object_u64(asset, "size").unwrap_or(0);
        return Ok(ReleaseInfo {
            tag,
            updated_at,
            download_path,
            size_bytes,
        });
    }
    bail!("latest GitHub release ({tag}) does not contain {ASSET_NAME}")
}

/// Queries GitHub Releases API for the newest `ReTerryDavis/stuff` shader pack release.
pub(super) fn fetch_latest_release() -> Result<ReleaseInfo> {
    use windows_sys::Win32::Networking::WinHttp::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // SAFETY: WinHTTP handles are checked for null and closed before return.
    unsafe {
        let agent = wide("ReVIctory");
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if session.is_null() {
            bail!("WinHttpOpen failed: {}", std::io::Error::last_os_error());
        }
        WinHttpSetTimeouts(session, 5_000, 5_000, 10_000, 10_000);
        let host = wide(API_HOST);
        let connect = WinHttpConnect(session, host.as_ptr(), 443, 0);
        if connect.is_null() {
            let err = std::io::Error::last_os_error();
            WinHttpCloseHandle(session);
            bail!("WinHttpConnect failed: {err}");
        }
        let verb = wide("GET");
        let path = wide(LATEST_RELEASE_PATH);
        let request = WinHttpOpenRequest(
            connect,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            let err = std::io::Error::last_os_error();
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            bail!("WinHttpOpenRequest failed: {err}");
        }
        let headers = wide("Accept: application/vnd.github+json\r\n");
        let result = (|| -> Result<ReleaseInfo> {
            if WinHttpSendRequest(request, headers.as_ptr(), u32::MAX, null(), 0, 0, 0) == 0 {
                bail!(
                    "WinHttpSendRequest failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            if WinHttpReceiveResponse(request, null_mut()) == 0 {
                bail!(
                    "WinHttpReceiveResponse failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            let mut status_code = 0u32;
            let mut status_len = size_of::<u32>() as u32;
            if WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status_code as *mut u32).cast(),
                &mut status_len,
                null_mut(),
            ) == 0
            {
                bail!(
                    "WinHttpQueryHeaders failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            if status_code != 200 {
                bail!("GitHub Releases API returned HTTP {status_code}");
            }
            let mut body: Vec<u8> = Vec::new();
            loop {
                let mut available = 0u32;
                if WinHttpQueryDataAvailable(request, &mut available) == 0 {
                    bail!(
                        "WinHttpQueryDataAvailable failed: {}",
                        std::io::Error::last_os_error()
                    );
                }
                if available == 0 {
                    break;
                }
                let remaining = MAX_RELEASE_JSON_BYTES.saturating_sub(body.len());
                if remaining == 0 {
                    break;
                }
                let to_read = (available as usize).min(remaining);
                let mut chunk = vec![0u8; to_read];
                let mut read = 0u32;
                if WinHttpReadData(
                    request,
                    chunk.as_mut_ptr().cast(),
                    to_read as u32,
                    &mut read,
                ) == 0
                {
                    bail!(
                        "WinHttpReadData failed: {}",
                        std::io::Error::last_os_error()
                    );
                }
                if read == 0 {
                    break;
                }
                chunk.truncate(read as usize);
                body.extend_from_slice(&chunk);
            }
            let text = String::from_utf8_lossy(&body);
            parse_release_json(&text)
        })();
        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);
        result
    }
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
            e.file_name().to_str().is_some_and(is_valid_shader_filename)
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
        std::fs::write(&tmp, &bytes).with_context(|| format!("writing {}", tmp.display()))?;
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
        tag: String::new(),
    })
}

/// Downloads and installs the optimized DXIL shader pack into [`target_dir`],
/// updating the launcher's progress bar along the way. Uses `release` if already
/// resolved from GitHub Releases; otherwise queries `releases/latest` (falling
/// back to release tag `1` if the API is unreachable).
pub(super) fn download_and_install(
    hwnd: HWND,
    release: Option<ReleaseInfo>,
) -> Result<InstallStats> {
    let dest = target_dir();
    // Quick write-permission check before spending bandwidth.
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
            detail: "Checking latest GitHub release for ReTerryDavis/stuff...".to_owned(),
        }),
    );

    let resolved = match release {
        Some(r) => r,
        None => fetch_latest_release().unwrap_or_else(|err| {
            tracing::warn!(%err, "shader_pack: latest release check failed; falling back to tag 1");
            ReleaseInfo::fallback()
        }),
    };
    let display_tag = resolved.display_tag();

    let zip_bytes = download_https_with_limit(
        ARCHIVE_HOST,
        &resolved.download_path,
        MAX_ARCHIVE_BYTES,
        |got, total| {
            let effective_total = if total > 0 {
                total
            } else {
                resolved.size_bytes as usize
            };
            let detail = if effective_total > 0 {
                format!(
                    "Downloading shader-replace.zip {display_tag} ({:.1} / {:.1} MB)...",
                    got as f64 / (1024.0 * 1024.0),
                    effective_total as f64 / (1024.0 * 1024.0),
                )
            } else {
                format!(
                    "Downloading shader-replace.zip {display_tag} ({:.1} MB)...",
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
                    total: effective_total,
                    detail,
                }),
            );
        },
    )?;

    if CANCELLED.load(Ordering::Acquire) {
        bail!("cancelled");
    }

    let mut stats = extract_shader_zip(&zip_bytes, &dest, |done, total| {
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
    write_installed_version(&dest, &resolved)?;
    stats.tag = display_tag;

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
        let dir =
            std::env::temp_dir().join(format!("revictory-shader-pack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stats = extract_shader_zip(&zip, &dir, |_, _| {}).expect("extract");
        assert_eq!(stats.written, 2);
        assert_eq!(count_in_dir(&dir), 2);
        assert!(dir.join("0123456789abcdef.pixel.dxil").is_file());
        assert!(dir.join("fedcba9876543210.compute.dxil").is_file());
        assert!(!dir.join("README.txt").exists());
        assert!(!dir.join("1111111111111111.mesh.dxil").exists());

        // Legacy install (no .shader-pack-version yet) reports tag "1".
        assert_eq!(
            read_installed_version_in(&dir),
            Some(InstalledVersion {
                tag: "1".to_owned(),
                updated_at: String::new(),
            })
        );

        // Writing version marker persists tag + updated_at cleanly.
        let rel = ReleaseInfo {
            tag: "2".to_owned(),
            updated_at: "2026-12-08T00:00:00Z".to_owned(),
            download_path: "/ReTerryDavis/stuff/releases/download/2/shader-replace.zip".to_owned(),
            size_bytes: 80_000_000,
        };
        write_installed_version(&dir, &rel).expect("write version");
        assert_eq!(
            read_installed_version_in(&dir),
            Some(InstalledVersion {
                tag: "2".to_owned(),
                updated_at: "2026-12-08T00:00:00Z".to_owned(),
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_github_release_json_and_validates_asset_url() {
        let json = r#"{
            "tag_name": "2",
            "name": "Shader Pack \"v2\"",
            "published_at": "2026-12-08T01:00:00Z",
            "body": "Includes \"assets\": [] in prose",
            "assets": [
                {
                    "name": "notes.txt",
                    "size": 123,
                    "updated_at": "2026-12-08T01:00:00Z",
                    "browser_download_url": "https://github.com/ReTerryDavis/stuff/releases/download/2/notes.txt"
                },
                {
                    "name": "shader-replace.zip",
                    "size": 81234567,
                    "updated_at": "2026-12-08T01:05:00Z",
                    "browser_download_url": "https://github.com/ReTerryDavis/stuff/releases/download/2/shader-replace.zip"
                }
            ]
        }"#;
        let info = parse_release_json(json).expect("valid release");
        assert_eq!(info.tag, "2");
        assert_eq!(info.display_tag(), "v2");
        assert_eq!(info.updated_at, "2026-12-08T01:05:00Z");
        assert_eq!(
            info.download_path,
            "/ReTerryDavis/stuff/releases/download/2/shader-replace.zip"
        );
        assert_eq!(info.size_bytes, 81_234_567);

        // Rejects releases pointing to an untrusted host.
        let bad_host = json.replace(
            "https://github.com/ReTerryDavis/stuff/releases/download/2/shader-replace.zip",
            "https://evil.example.com/shader-replace.zip",
        );
        assert!(parse_release_json(&bad_host).is_err());

        // Rejects releases without shader-replace.zip.
        let no_zip = r#"{"tag_name":"3","assets":[{"name":"other.zip","browser_download_url":"https://github.com/ReTerryDavis/stuff/releases/download/3/other.zip"}]}"#;
        assert!(parse_release_json(no_zip).is_err());
    }

    #[test]
    fn update_comparison_handles_numeric_legacy_and_reupload() {
        let legacy_v1 = InstalledVersion {
            tag: "1".to_owned(),
            updated_at: String::new(),
        };
        let rel_v1 = ReleaseInfo {
            tag: "1".to_owned(),
            updated_at: "2026-12-06T12:00:00Z".to_owned(),
            download_path: "/ReTerryDavis/stuff/releases/download/1/shader-replace.zip".to_owned(),
            size_bytes: 77_000_000,
        };
        let rel_v2 = ReleaseInfo {
            tag: "2".to_owned(),
            updated_at: "2026-12-08T12:00:00Z".to_owned(),
            download_path: "/ReTerryDavis/stuff/releases/download/2/shader-replace.zip".to_owned(),
            size_bytes: 80_000_000,
        };
        // Legacy install does not false-prompt on tag "1", but prompts on tag "2".
        assert!(!is_update_available(&legacy_v1, &rel_v1));
        assert!(is_update_available(&legacy_v1, &rel_v2));

        // Never suggests downgrading v2 -> v1.
        let inst_v2 = InstalledVersion {
            tag: "2".to_owned(),
            updated_at: "2026-12-08T12:00:00Z".to_owned(),
        };
        assert!(!is_update_available(&inst_v2, &rel_v1));
        assert!(!is_update_available(&inst_v2, &rel_v2));

        // Detects re-uploaded asset on the same tag when updated_at changes.
        let mut rel_v2_refreshed = rel_v2.clone();
        rel_v2_refreshed.updated_at = "2026-12-09T03:00:00Z".to_owned();
        assert!(is_update_available(&inst_v2, &rel_v2_refreshed));

        // Handles multi-digit numeric tags ("10" > "2") and "v" prefixes.
        let rel_v10 = ReleaseInfo {
            tag: "v10".to_owned(),
            updated_at: String::new(),
            download_path: "/ReTerryDavis/stuff/releases/download/v10/shader-replace.zip"
                .to_owned(),
            size_bytes: 0,
        };
        assert!(is_update_available(&inst_v2, &rel_v10));
    }
}
