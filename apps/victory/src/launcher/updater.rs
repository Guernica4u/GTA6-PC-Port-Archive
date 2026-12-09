//! Verified in-app updater.
//!
//! The launcher asks GitHub for this repository's latest release, downloads the
//! release's `victory.exe` next to the running one, checks its size and its
//! published SHA-256, stages it, and only then swaps it in: the running
//! executable is renamed to `victory.exe.old`, the verified one is renamed to
//! `victory.exe`, and the old copy is deleted on the next start
//! ([`cleanup_previous`]). A download that does not match its checksum, a
//! release without a checksum, or a failed swap is refused, and the running
//! executable stays where it is.
//!
//! The pure parts ([`is_newer`], [`parse_release_json`], [`select`],
//! [`parse_sha256`], [`sha256_hex`], [`verify`], [`swap_plan`],
//! [`stage_download`], [`apply_swap`]) take bytes and paths, so the tests need
//! no network; only [`fetch_latest`] and [`install`] speak to GitHub, through
//! the launcher's existing WinHTTP downloader.
//!
//! The checksum comes from the release API's asset `digest`
//! (`"sha256:<hex>"`) when GitHub published one, else from the
//! `victory.exe.sha256` asset. GitHub's API needs no authentication.

use std::path::{Path, PathBuf};

use super::achievements::download_https_with_limit;
use super::json::{json_assets_objects, json_object_string, json_object_u64};

/// The repository the launcher updates from.
pub(super) const REPO: &str = "ReTerryDavis/ReVIctory";
/// Where the release JSON comes from.
const API_HOST: &str = "api.github.com";
/// Where release assets come from.
const ARCHIVE_HOST: &str = "github.com";
/// The runnable asset of a release.
pub(super) const EXE_ASSET: &str = "victory.exe";
/// The optional SHA-256 file published next to it.
const EXE_SHA256_ASSET: &str = "victory.exe.sha256";
/// Upper bound on the GitHub Releases API answer (512 KiB).
const MAX_RELEASE_JSON_BYTES: usize = 512 * 1024;
/// Upper bound on a downloaded update (256 MiB; the executable is tens of MB).
const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;
/// Upper bound on a `.sha256` asset (64 KiB).
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;

fn latest_path() -> String {
    format!("/repos/{REPO}/releases/latest")
}

fn download_prefix() -> String {
    format!("https://github.com/{REPO}/releases/download/")
}

/// One asset of a release, as GitHub's API lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Asset {
    /// The asset's published name.
    pub(super) name: String,
    /// Its size in bytes (0 when the answer did not say).
    pub(super) size: u64,
    /// GitHub's own digest of it, `sha256:<hex>`, when published.
    pub(super) digest: Option<String>,
    /// The `github.com/...` path its download URL points at.
    pub(super) download_path: String,
}

/// The latest release, as far as the updater needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Release {
    /// The release tag, e.g. `v0.9.1`.
    pub(super) tag: String,
    /// The release page.
    pub(super) html_url: String,
    /// Its downloadable assets.
    pub(super) assets: Vec<Asset>,
}

/// Where the expected SHA-256 of the downloaded executable comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Checksum {
    /// The release API published it on the asset itself (`sha256:<hex>`).
    Published(String),
    /// A `.sha256` file published next to the executable.
    Sidecar(Asset),
}

/// What an install needs from a release: the executable and its checksum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    /// The `victory.exe` asset.
    pub(super) exe: Asset,
    /// Where its SHA-256 comes from.
    pub(super) checksum: Checksum,
}

/// Whether the latest release is newer than the running build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Check {
    /// Nothing to install.
    UpToDate,
    /// A newer release, with its version and assets.
    Available(Release),
}

/// The files an update swap touches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SwapPlan {
    /// The executable that is replaced.
    pub(super) exe: PathBuf,
    /// The verified replacement.
    pub(super) staged: PathBuf,
    /// Where the replaced executable is kept until the next start.
    pub(super) old: PathBuf,
}

/// An update that is in place; the new executable runs on the next start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Installed {
    /// The tag that was installed.
    pub(super) tag: String,
}

/// A version tag parsed for comparison: `(normalized core, pre-release)`.
fn parse_version(version: &str) -> Option<(Vec<u32>, Option<&str>)> {
    let trimmed = version.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some((core, _)) => (core, None),
        None => (without_build, None),
    };
    let mut parts = Vec::new();
    for segment in core.split('.') {
        if segment.is_empty() {
            return None;
        }
        parts.push(segment.parse::<u32>().ok()?);
    }
    if parts.is_empty() {
        return None;
    }
    while parts.len() > 1 && parts.last() == Some(&0) {
        parts.pop();
    }
    Some((parts, prerelease))
}

/// Whether release tag `tag` ("v0.9.1") is a newer version than `current`
/// ("0.9.0"): numeric dotted cores compared numerically, a pre-release older
/// than its release, and a tag that does not parse never newer.
pub(super) fn is_newer(tag: &str, current: &str) -> bool {
    let (Some((tag_core, tag_pre)), Some((current_core, current_pre))) =
        (parse_version(tag), parse_version(current))
    else {
        return false;
    };
    if tag_core != current_core {
        return tag_core > current_core;
    }
    match (tag_pre, current_pre) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(a), Some(b)) => a > b,
    }
}

/// Whether `release` is worth installing over `current`.
pub(super) fn check(current: &str, release: Release) -> Check {
    if is_newer(&release.tag, current) {
        Check::Available(release)
    } else {
        Check::UpToDate
    }
}

/// Validates an asset URL and returns its path on `github.com`, or `None` when
/// it points anywhere else.
fn asset_download_path(url: &str) -> Option<String> {
    if !url.starts_with(&download_prefix())
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    url.strip_prefix("https://github.com").map(str::to_owned)
}

/// Parses a GitHub `/repos/<repo>/releases/latest` answer into a [`Release`].
pub(super) fn parse_release_json(json: &str) -> Result<Release, String> {
    let tag = json_object_string(json, "tag_name")
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| "the latest-release answer has no tag_name".to_owned())?;
    let html_url = json_object_string(json, "html_url").unwrap_or_default();
    let mut assets = Vec::new();
    for object in json_assets_objects(json) {
        let Some(name) = json_object_string(object, "name") else {
            continue;
        };
        let Some(url) = json_object_string(object, "browser_download_url") else {
            continue;
        };
        let Some(path) = asset_download_path(&url) else {
            if name.eq_ignore_ascii_case(EXE_ASSET)
                || name.eq_ignore_ascii_case(EXE_SHA256_ASSET)
            {
                return Err(format!(
                    "the release's {name} asset points at an unexpected URL ({url})"
                ));
            }
            continue;
        };
        let size = json_object_u64(object, "size").unwrap_or(0);
        let digest = json_object_string(object, "digest")
            .map(|digest| digest.trim().to_owned())
            .filter(|digest| !digest.is_empty());
        assets.push(Asset {
            name,
            size,
            digest,
            download_path: path,
        });
    }
    if assets.is_empty() {
        return Err(format!(
            "the latest release ({tag}) publishes no asset on https://github.com/{REPO}"
        ));
    }
    Ok(Release {
        tag,
        html_url,
        assets,
    })
}

/// Checks a 64-hex-digit SHA-256 and normalizes it to lower case.
fn check_sha256_hex(hex: &str) -> Result<String, String> {
    let hex = hex.trim();
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("{hex:?} is not a 64-digit SHA-256 checksum"));
    }
    Ok(hex.to_ascii_lowercase())
}

/// The SHA-256 from an asset digest (`sha256:<hex>`).
fn parse_digest(text: &str) -> Result<String, String> {
    let text = text.trim();
    let hex = text
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("the asset digest {text:?} is not a sha256:<hex> value"))?;
    check_sha256_hex(hex)
}

/// The SHA-256 from a `.sha256` file: a bare 64-digit hex value, or
/// `sha256sum`/`SHA256SUMS` spellings (`<hex>  victory.exe`,
/// `SHA256 (victory.exe) = <hex>`).
pub(super) fn parse_sha256(text: &str) -> Result<String, String> {
    if text.len() > MAX_CHECKSUM_BYTES {
        return Err("the checksum file is implausibly large".to_owned());
    }
    // The checksum is a run of exactly 64 hex digits; a longer run is a
    // different value, not a checksum.
    let mut run = String::with_capacity(64);
    let mut too_long = false;
    for ch in text.chars() {
        if ch.is_ascii_hexdigit() {
            if run.len() == 64 {
                too_long = true;
            } else {
                run.push(ch.to_ascii_lowercase());
            }
        } else {
            if !too_long && run.len() == 64 {
                return Ok(run);
            }
            run.clear();
            too_long = false;
        }
    }
    if !too_long && run.len() == 64 {
        Ok(run)
    } else {
        Err("no 64-digit SHA-256 checksum found".to_owned())
    }
}

/// Selects what an install needs from `release`: the platform executable and
/// the checksum GitHub published for it.
pub(super) fn select(release: &Release) -> Result<Selection, String> {
    let exe = release
        .assets
        .iter()
        .find(|asset| asset.name.eq_ignore_ascii_case(EXE_ASSET))
        .ok_or_else(|| format!("release {} has no {EXE_ASSET} to install", release.tag))?;
    let checksum = match exe
        .digest
        .as_deref()
        .map(str::trim)
        .filter(|digest| !digest.is_empty())
    {
        Some(digest) => Checksum::Published(parse_digest(digest)?),
        None => {
            let sidecar = release
                .assets
                .iter()
                .find(|asset| asset.name.eq_ignore_ascii_case(EXE_SHA256_ASSET))
                .ok_or_else(|| {
                    format!(
                        "release {} publishes no SHA-256 for {EXE_ASSET} (no asset digest and no \
                         {EXE_SHA256_ASSET}); it is not installed unverified",
                        release.tag
                    )
                })?;
            Checksum::Sidecar(sidecar.clone())
        }
    };
    Ok(Selection {
        exe: exe.clone(),
        checksum,
    })
}

// SHA-256 (FIPS 180-4), so verifying a release needs no extra dependency.
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut schedule = [0u32; 64];
    for (i, word) in block.chunks_exact(4).enumerate() {
        schedule[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
    }
    for i in 16..64 {
        let s0 = schedule[i - 15].rotate_right(7)
            ^ schedule[i - 15].rotate_right(18)
            ^ (schedule[i - 15] >> 3);
        let s1 = schedule[i - 2].rotate_right(17)
            ^ schedule[i - 2].rotate_right(19)
            ^ (schedule[i - 2] >> 10);
        schedule[i] = schedule[i - 16]
            .wrapping_add(s0)
            .wrapping_add(schedule[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choice = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(choice)
            .wrapping_add(K[i])
            .wrapping_add(schedule[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *slot = slot.wrapping_add(value);
    }
}

/// The SHA-256 of `bytes` as 64 lower-case hex digits.
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut chunks = bytes.chunks_exact(64);
    for chunk in &mut chunks {
        let block: [u8; 64] = chunk.try_into().expect("a 64-byte chunk");
        sha256_compress(&mut state, &block);
    }
    let rest = chunks.remainder();
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let length = if rest.len() < 56 { 64 } else { 128 };
    let bits = (bytes.len() as u64).wrapping_mul(8);
    tail[length - 8..length].copy_from_slice(&bits.to_be_bytes());
    for chunk in tail[..length].chunks_exact(64) {
        let block: [u8; 64] = chunk.try_into().expect("a 64-byte chunk");
        sha256_compress(&mut state, &block);
    }
    let mut out = String::with_capacity(64);
    for word in state {
        for byte in word.to_be_bytes() {
            out.push(char::from_digit(u32::from(byte) >> 4, 16).expect("a hex digit"));
            out.push(char::from_digit(u32::from(byte) & 0xf, 16).expect("a hex digit"));
        }
    }
    out
}

/// Checks a download against the release's size and SHA-256 before it is used.
pub(super) fn verify(
    bytes: &[u8],
    expected_size: Option<u64>,
    expected_sha256: &str,
) -> Result<(), String> {
    if let Some(size) = expected_size.filter(|size| *size > 0)
        && bytes.len() as u64 != size
    {
        return Err(format!(
            "the download is {} bytes; the release says {size}; it was refused",
            bytes.len()
        ));
    }
    let actual = sha256_hex(bytes);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "the download's SHA-256 is {actual}, not the release's {expected_sha256}; it was refused"
        ));
    }
    Ok(())
}

fn file_name(exe: &Path) -> String {
    exe.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| EXE_ASSET.to_owned())
}

fn exe_dir(exe: &Path) -> &Path {
    exe.parent().unwrap_or_else(|| Path::new("."))
}

/// The swap a successful install makes for the executable at `exe`: the
/// verified replacement (`.new`), the running executable moved aside
/// (`.old`), and where the running executable was.
pub(super) fn swap_plan(exe: &Path) -> SwapPlan {
    let name = file_name(exe);
    let dir = exe_dir(exe);
    SwapPlan {
        exe: exe.to_path_buf(),
        staged: dir.join(format!("{name}.new")),
        old: dir.join(format!("{name}.old")),
    }
}

/// Where a download is written before it is verified and staged.
fn part_path(exe: &Path) -> PathBuf {
    exe_dir(exe).join(format!("{}.part", file_name(exe)))
}

/// Verifies `bytes` (size and SHA-256) and stages them as `exe`'s `.new`
/// sibling: written to `.part`, flushed, then renamed into place, so a crash
/// never leaves a half-staged update under the staged name.
pub(super) fn stage_download(
    exe: &Path,
    bytes: &[u8],
    expected_size: Option<u64>,
    expected_sha256: &str,
) -> Result<PathBuf, String> {
    verify(bytes, expected_size, expected_sha256)?;
    let plan = swap_plan(exe);
    let part = part_path(exe);
    std::fs::write(&part, bytes).map_err(|error| format!("writing {}: {error}", part.display()))?;
    if let Err(error) = std::fs::rename(&part, &plan.staged) {
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "staging the update as {}: {error}",
            plan.staged.display()
        ));
    }
    Ok(plan.staged)
}

/// Swaps the staged update in: the running executable is renamed aside, the
/// verified one takes its place. On failure the running executable is put back
/// and the staged file is kept for a retry.
pub(super) fn apply_swap(plan: &SwapPlan) -> Result<(), String> {
    if !plan.staged.is_file() {
        return Err(format!(
            "the verified update {} is missing",
            plan.staged.display()
        ));
    }
    // A leftover from an earlier update must not get in the way; it is not the
    // running image (the launcher was started from `exe`), so it can go. If it
    // cannot (the previous update is still the running image), say why.
    match std::fs::remove_file(&plan.old) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "cannot remove the previous update's {} (close and reopen ReVIctory first): \
                 {error}",
                plan.old.display()
            ));
        }
    }
    std::fs::rename(&plan.exe, &plan.old)
        .map_err(|error| format!("moving {} aside: {error}", plan.exe.display()))?;
    if let Err(error) = std::fs::rename(&plan.staged, &plan.exe) {
        let _ = std::fs::rename(&plan.old, &plan.exe);
        return Err(format!(
            "placing the update at {}: {error}",
            plan.exe.display()
        ));
    }
    Ok(())
}

/// Deletes what a previous update left next to `exe` (`.old`, a `.new` it did
/// not apply, a `.part` download).
pub(super) fn cleanup_previous_in(exe: &Path) {
    let plan = swap_plan(exe);
    for leftover in [plan.old, plan.staged, part_path(exe)] {
        match std::fs::remove_file(&leftover) {
            Ok(()) => tracing::info!(
                path = %leftover.display(),
                "removed a leftover of an earlier update"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(
                path = %leftover.display(),
                %error,
                "could not remove a leftover of an earlier update"
            ),
        }
    }
}

/// [`cleanup_previous_in`] this build's executable.
pub(super) fn cleanup_previous() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_previous_in(&exe);
    }
}

/// Asks GitHub for this repository's latest release.
pub(super) fn fetch_latest() -> Result<Release, String> {
    let bytes = download_https_with_limit(API_HOST, &latest_path(), MAX_RELEASE_JSON_BYTES, |_, _| {})
        .map_err(|error| format!("could not query GitHub for the latest release: {error}"))?;
    parse_release_json(&String::from_utf8_lossy(&bytes))
}

/// Downloads, verifies and swaps in `release` over this build's executable.
///
/// `on_progress` gets the download size as it arrives (the launcher has no
/// progress bar for this, so it is a no-op there).
pub(super) fn install(
    release: &Release,
    on_progress: impl FnMut(usize, usize),
) -> Result<Installed, String> {
    let selection = select(release)?;
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot find this build's executable: {error}"))?;
    let checksum = match &selection.checksum {
        Checksum::Published(sha256) => sha256.clone(),
        Checksum::Sidecar(asset) => {
            let bytes = download_https_with_limit(
                ARCHIVE_HOST,
                &asset.download_path,
                MAX_CHECKSUM_BYTES,
                |_, _| {},
            )
            .map_err(|error| format!("downloading {}: {error}", asset.name))?;
            parse_sha256(&String::from_utf8_lossy(&bytes))
                .map_err(|error| format!("{}: {error}", asset.name))?
        }
    };
    let bytes = download_https_with_limit(
        ARCHIVE_HOST,
        &selection.exe.download_path,
        MAX_ASSET_BYTES,
        on_progress,
    )
    .map_err(|error| format!("downloading {}: {error}", selection.exe.name))?;
    let expected_size = (selection.exe.size > 0).then_some(selection.exe.size);
    stage_download(&exe, &bytes, expected_size, &checksum)?;
    apply_swap(&swap_plan(&exe))?;
    Ok(Installed {
        tag: release.tag.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A release asset pointing at the real download path of `name`.
    fn asset(name: &str, size: u64, digest: Option<&str>) -> Asset {
        Asset {
            name: name.to_owned(),
            size,
            digest: digest.map(str::to_owned),
            download_path: format!("/{REPO}/releases/download/v1.0.1/{name}"),
        }
    }

    #[test]
    fn sha256_matches_the_published_vectors() {
        // FIPS 180-4 examples.
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Long input crosses several blocks.
        assert_eq!(
            sha256_hex(&[b'a'; 1_000]),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
        // The empty-string and "abc" digests of the whole byte range.
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(sha256_hex(&all).len(), 64);
        assert_ne!(sha256_hex(&all), sha256_hex(&all[..255]));
    }

    #[test]
    fn a_checksum_file_is_read_in_the_spellings_tools_use() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for spelling in [
            format!("{digest}\n"),
            format!("{digest}  victory.exe\n"),
            format!("{digest} *victory.exe"),
            format!("SHA256 (victory.exe) = {digest}\n"),
            format!("  {}  ", digest.to_uppercase()),
        ] {
            assert_eq!(parse_sha256(&spelling).unwrap(), digest, "{spelling:?}");
        }
        // A longer hex run is a different value, and garbage has none.
        assert!(parse_sha256(&format!("{digest}ff")).is_err());
        assert!(parse_sha256("no checksum here").is_err());
        assert!(parse_sha256("").is_err());
    }

    #[test]
    fn an_asset_digest_is_a_sha256_prefix() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(parse_digest(&format!("sha256:{digest}")).unwrap(), digest);
        assert!(parse_digest(&format!("sha512:{digest}")).is_err());
        assert!(parse_digest("sha256:beef").is_err());
    }

    #[test]
    fn version_comparison_handles_semver_trailing_zeros_and_prereleases() {
        assert!(is_newer("v0.5.1", "0.5.0"));
        assert!(is_newer("v0.10.0", "0.5.9"));
        assert!(!is_newer("v0.5.0", "0.5.0"));
        assert!(!is_newer("v0.5.0.0", "0.5.0"));
        assert!(!is_newer("v0.5", "0.5.0"));
        assert!(!is_newer("v0.5.0-rc1", "0.5.0"));
        assert!(is_newer("v0.5.0", "0.5.0-rc1"));
        assert!(is_newer("v0.5.1-rc1", "0.5.0"));
        assert!(is_newer("v0.5.0-rc2", "0.5.0-rc1"));
        assert!(!is_newer("not-a-version", "0.5.0"));
        assert!(!is_newer("v1.0.0", "not-a-version"));
        // Build metadata does not matter.
        assert!(!is_newer("v0.5.0+build", "0.5.0"));
    }

    #[test]
    fn a_release_older_than_or_equal_to_the_build_is_no_update() {
        let release = |tag: &str| Release {
            tag: tag.to_owned(),
            html_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
            assets: vec![asset(EXE_ASSET, 0, Some(&format!("sha256:{}", "00".repeat(32))))],
        };
        assert_eq!(check("0.9.0", release("v0.9.0")), Check::UpToDate);
        assert_eq!(check("0.9.0", release("v0.8.9")), Check::UpToDate);
        match check("0.9.0", release("v0.10.0")) {
            Check::Available(found) => assert_eq!(found.tag, "v0.10.0"),
            Check::UpToDate => panic!("a newer release is an update"),
        }
    }

    #[test]
    fn the_platform_exe_and_its_checksum_are_selected() {
        let digest = "ab".repeat(32);
        let release = Release {
            tag: "v0.9.1".to_owned(),
            html_url: String::new(),
            assets: vec![
                asset("notes.txt", 10, None),
                asset(EXE_ASSET, 1234, Some(&format!("sha256:{digest}"))),
            ],
        };
        let selection = select(&release).unwrap();
        assert_eq!(selection.exe.name, EXE_ASSET);
        assert_eq!(selection.checksum, Checksum::Published(digest));

        // Without an API digest, the .sha256 sidecar is the checksum.
        let sidecar = asset(EXE_SHA256_ASSET, 65, None);
        let release = Release {
            tag: "v0.9.1".to_owned(),
            html_url: String::new(),
            assets: vec![asset(EXE_ASSET, 1234, None), sidecar.clone()],
        };
        assert_eq!(select(&release).unwrap().checksum, Checksum::Sidecar(sidecar));
    }

    #[test]
    fn a_release_that_cannot_be_verified_is_refused() {
        let release = Release {
            tag: "v0.9.1".to_owned(),
            html_url: String::new(),
            assets: vec![asset(EXE_ASSET, 1234, None)],
        };
        let error = select(&release).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");

        let release = Release {
            tag: "v0.9.1".to_owned(),
            html_url: String::new(),
            assets: vec![asset("other.exe", 1234, Some(&format!("sha256:{}", "ab".repeat(32))))],
        };
        assert!(select(&release).is_err(), "a release without victory.exe is not installable");
    }

    #[test]
    fn parses_the_release_json_and_ignores_other_hosts() {
        let json = format!(
            r#"{{
                "tag_name": "v0.9.1",
                "html_url": "https://github.com/{REPO}/releases/tag/v0.9.1",
                "assets": [
                    {{
                        "name": "notes.txt",
                        "size": 3,
                        "browser_download_url": "https://evil.example.com/notes.txt"
                    }},
                    {{
                        "name": "victory.exe",
                        "size": 1234,
                        "digest": "sha256:{digest}",
                        "browser_download_url": "https://github.com/{REPO}/releases/download/v0.9.1/victory.exe"
                    }},
                    {{
                        "name": "victory.exe.sha256",
                        "size": 65,
                        "digest": null,
                        "browser_download_url": "https://github.com/{REPO}/releases/download/v0.9.1/victory.exe.sha256"
                    }}
                ]
            }}"#,
            digest = "cd".repeat(32),
        );
        let release = parse_release_json(&json).unwrap();
        assert_eq!(release.tag, "v0.9.1");
        assert_eq!(release.html_url, format!("https://github.com/{REPO}/releases/tag/v0.9.1"));
        assert_eq!(release.assets.len(), 2, "the untrusted-host asset is dropped");
        let selection = select(&release).unwrap();
        assert_eq!(selection.checksum, Checksum::Published("cd".repeat(32)));
        assert_eq!(
            selection.exe.download_path,
            format!("/{REPO}/releases/download/v0.9.1/victory.exe")
        );

        // The sidecar is used when the exe has no digest.
        let json = json.replace(
            &format!("\"digest\": \"sha256:{}\"", "cd".repeat(32)),
            "\"digest\": null",
        );
        let selection = select(&parse_release_json(&json).unwrap()).unwrap();
        match selection.checksum {
            Checksum::Sidecar(sidecar) => {
                assert_eq!(sidecar.name, EXE_SHA256_ASSET);
                assert_eq!(
                    sidecar.download_path,
                    format!("/{REPO}/releases/download/v0.9.1/{EXE_SHA256_ASSET}")
                );
            }
            Checksum::Published(sha) => panic!("the sidecar is the checksum, got {sha}"),
        }
    }

    #[test]
    fn an_exe_asset_on_an_untrusted_host_is_refused() {
        let json = r#"{"tag_name":"v1","assets":[{"name":"victory.exe","size":1,
            "browser_download_url":"https://evil.example.com/victory.exe"}]}"#;
        let error = parse_release_json(json).unwrap_err();
        assert!(error.contains("unexpected URL"), "{error}");
        // A malformed answer says so instead of panicking.
        assert!(parse_release_json("{}").unwrap_err().contains("tag_name"));
        assert!(parse_release_json("not json").unwrap_err().contains("tag_name"));
    }

    #[test]
    fn verify_refuses_a_size_or_digest_mismatch() {
        let bytes = b"a new victory";
        let sha = sha256_hex(bytes);
        assert!(verify(bytes, Some(bytes.len() as u64), &sha).is_ok());
        assert!(verify(bytes, None, &sha).is_ok());
        // A wrong size is refused before the checksum.
        assert!(verify(bytes, Some(bytes.len() as u64 + 1), &sha).is_err());
        // A wrong checksum is refused; case does not matter.
        assert!(verify(bytes, Some(bytes.len() as u64), &"00".repeat(32)).is_err());
        assert!(verify(bytes, Some(bytes.len() as u64), &sha.to_uppercase()).is_ok());
    }

    #[test]
    fn a_mismatched_download_is_never_staged() {
        let scratch = tempfile::tempdir().unwrap();
        let exe = scratch.path().join(EXE_ASSET);
        std::fs::write(&exe, b"the running build").unwrap();
        let update = b"the new build";
        let error = stage_download(&exe, update, Some(update.len() as u64), &"00".repeat(32)).unwrap_err();
        assert!(error.contains("refused"), "{error}");
        let plan = swap_plan(&exe);
        assert!(!plan.staged.exists(), "nothing is staged");
        assert!(!part_path(&exe).exists(), "the temporary download is removed");
        // The staged file's contents are the verified bytes.
        let staged = stage_download(&exe, update, Some(update.len() as u64), &sha256_hex(update)).unwrap();
        assert_eq!(staged, plan.staged);
        assert_eq!(std::fs::read(&plan.staged).unwrap(), update);
        assert!(!part_path(&exe).exists());
    }

    #[test]
    fn the_swap_moves_the_running_build_aside_and_records_it_for_the_next_start() {
        let scratch = tempfile::tempdir().unwrap();
        let exe = scratch.path().join(EXE_ASSET);
        std::fs::write(&exe, b"the running build").unwrap();
        let update = b"the new build";
        stage_download(&exe, update, None, &sha256_hex(update)).unwrap();
        let plan = swap_plan(&exe);
        assert_eq!(plan.exe, exe);
        assert_eq!(plan.staged, scratch.path().join("victory.exe.new"));
        assert_eq!(plan.old, scratch.path().join("victory.exe.old"));

        apply_swap(&plan).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), update, "the new build is in place");
        assert_eq!(
            std::fs::read(&plan.old).unwrap(),
            b"the running build",
            "the old build is kept for deletion on the next start"
        );
        assert!(!plan.staged.exists());
        // A second update before the restart replaces the stale .old instead of
        // getting in the way, and records the build it replaces.
        let newer = b"the even newer build";
        stage_download(&exe, newer, None, &sha256_hex(newer)).unwrap();
        apply_swap(&swap_plan(&exe)).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), newer);
        assert_eq!(std::fs::read(&plan.old).unwrap(), update);
        // A failed swap (nothing staged) leaves the build alone.
        apply_swap(&swap_plan(&exe)).unwrap_err();
        assert_eq!(std::fs::read(&exe).unwrap(), newer);

        cleanup_previous_in(&exe);
        assert!(!plan.old.exists(), "the old build is deleted on the next start");
        assert_eq!(std::fs::read(&exe).unwrap(), newer);
    }

    #[test]
    fn a_swap_with_no_staged_file_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let exe = scratch.path().join(EXE_ASSET);
        std::fs::write(&exe, b"the running build").unwrap();
        let error = apply_swap(&swap_plan(&exe)).unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"the running build");
    }
}
