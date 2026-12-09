//! Updating to the newest release: GitHub's latest release of
//! VGLALALA/ReVictory-RDNA3 is looked up, its `ReVictory-RDNA3.exe`
//! downloaded beside this program, checked against the SHA-256 GitHub
//! gives for it, and swapped in for this program (which Windows lets be
//! renamed while it runs); the old one is deleted at the next start.
//!
//! Windows' own `curl.exe` downloads and `certutil.exe` hashes (both in
//! System32 since Windows 10 1803), named by their full paths. Nothing is
//! replaced unless the download is whole and its hash is the one GitHub
//! published.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const API: &str = "https://api.github.com/repos/VGLALALA/ReVictory-RDNA3/releases/latest";
const ASSET: &str = "ReVictory-RDNA3.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// This build's release tag (`REVICTORY_VERSION` when it was built, e.g.
/// `v3.6`); `dev` for a build of the source.
pub(super) fn current() -> &'static str {
    option_env!("REVICTORY_VERSION").unwrap_or("dev")
}

/// The newest release's program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Release {
    pub(super) tag: String,
    pub(super) url: String,
    pub(super) sha256: String,
    pub(super) size: u64,
}

impl Release {
    /// Whether it is another release than this build's. (A build of the
    /// source, `dev`, is offered it too: it may be older.)
    pub(super) fn is_other(&self) -> bool {
        !self.tag.eq_ignore_ascii_case(current())
    }
}

fn system32(exe: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join(exe)
}

/// Asks GitHub for the latest release (at most `seconds` long).
pub(super) fn latest(seconds: u32) -> Result<Release, String> {
    let out = Command::new(system32("curl.exe"))
        .args(["-fsSL", "--max-time", &seconds.to_string(), "-H", "Accept: application/vnd.github+json", "-H"])
        .arg(format!("User-Agent: ReVictory-RDNA3/{}", current()))
        .arg(API)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("curl could not start: {e}"))?;
    if !out.status.success() {
        return Err(format!("GitHub did not answer ({})", String::from_utf8_lossy(&out.stderr).trim()));
    }
    parse(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| "GitHub's answer has no ReVictory-RDNA3.exe".to_owned())
}

/// The string after `"key":` at or after `from`, and where it ends.
fn string_after(json: &str, key: &str, from: usize) -> Option<(String, usize)> {
    let needle = format!("\"{key}\"");
    let at = json[from..].find(&needle)? + from + needle.len();
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start();
    let start = json.len() - rest.len();
    if let Some(body) = rest.strip_prefix('"') {
        let end = body.find('"')?;
        Some((body[..end].to_owned(), start + 1 + end + 1))
    } else {
        let end = rest.find([',', '}', '\n']).unwrap_or(rest.len());
        Some((rest[..end].trim().to_owned(), start + end))
    }
}

/// The release's tag and its program from GitHub's answer.
pub(super) fn parse(json: &str) -> Option<Release> {
    let (tag, _) = string_after(json, "tag_name", 0)?;
    let assets = json.find("\"assets\"")?;
    let mut from = assets;
    loop {
        let (name, after) = string_after(json, "name", from)?;
        if name == ASSET {
            // The asset's own fields follow its name (its uploader's are
            // none of these).
            let (size, _) = string_after(json, "size", after)?;
            let (digest, _) = string_after(json, "digest", after)?;
            let (url, _) = string_after(json, "browser_download_url", after)?;
            let sha256 = digest.strip_prefix("sha256:")?.to_ascii_lowercase();
            if sha256.len() != 64 || !url.starts_with("https://github.com/VGLALALA/ReVictory-RDNA3/releases/download/") {
                return None;
            }
            return Some(Release { tag, url, sha256, size: size.parse().ok()? });
        }
        from = after;
    }
}

/// SHA-256 of `file`, lower-case hex, by `certutil -hashfile`.
fn sha256_of(file: &Path) -> Result<String, String> {
    let out = Command::new(system32("certutil.exe"))
        .arg("-hashfile")
        .arg(file)
        .arg("SHA256")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("certutil could not start: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .map(|l| l.trim().replace(' ', "").to_ascii_lowercase())
        .find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| "certutil gave no hash".to_owned())
}

/// The name this program is moved to while the new one takes its place.
fn old_name(me: &Path) -> PathBuf {
    me.with_extension("old-update.exe")
}

/// Deletes the program an update replaced (at the next start).
pub(super) fn clean_up() {
    if let Ok(me) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_name(&me));
        let _ = std::fs::remove_file(me.with_extension("exe.download"));
    }
}

/// Downloads `release` and puts it in this program's place. Returns the
/// program's path (now the new one), to be started.
pub(super) fn install(release: &Release) -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let download = me.with_extension("exe.download");
    let _ = std::fs::remove_file(&download);
    let status = Command::new(system32("curl.exe"))
        .args(["-fL", "--retry", "2", "--max-time", "900", "-o"])
        .arg(&download)
        .arg(&release.url)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("curl could not start: {e}"))?;
    let fail = |why: String| {
        let _ = std::fs::remove_file(&download);
        Err(why)
    };
    if !status.success() {
        return fail("the download did not finish".to_owned());
    }
    let size = std::fs::metadata(&download).map(|m| m.len()).unwrap_or(0);
    if size != release.size {
        return fail(format!("the download is {size} bytes, not {}", release.size));
    }
    match sha256_of(&download) {
        Ok(hash) if hash == release.sha256 => {}
        Ok(_) => return fail("the download is not the file GitHub published (SHA-256 differs)".to_owned()),
        Err(e) => return fail(e),
    }
    // Windows lets a running program be renamed, not overwritten.
    let old = old_name(&me);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&me, &old).map_err(|e| format!("this program could not be moved aside: {e}"))?;
    if let Err(e) = std::fs::rename(&download, &me) {
        let _ = std::fs::rename(&old, &me);
        return Err(format!("the new program could not be put in place: {e}"));
    }
    Ok(me)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"url":"https://api.github.com/x","tag_name":"v3.6","name":"ReVictory for RX 7000 — v3.6","assets":[
      {"url":"a","name":"ReVictory-RDNA3-Setup.zip","uploader":{"login":"VGLALALA","type":"User"},"size":10,"digest":"sha256:00","browser_download_url":"https://github.com/VGLALALA/ReVictory-RDNA3/releases/download/v3.6/ReVictory-RDNA3-Setup.zip"},
      {"url":"b","name": "ReVictory-RDNA3.exe","uploader":{"login":"VGLALALA","name":"x"},"content_type":"application/x-msdownload","size": 146350592,"digest":"sha256:8C3EA0CE5A5F6940E28CED03395087A2B19DCF90EB6424EB061BD03D39F820D8","download_count":3,"browser_download_url":"https://github.com/VGLALALA/ReVictory-RDNA3/releases/download/v3.6/ReVictory-RDNA3.exe"}]}"#;

    #[test]
    fn the_latest_release_is_read_from_githubs_answer() {
        let r = parse(SAMPLE).unwrap();
        assert_eq!(r.tag, "v3.6");
        assert_eq!(r.size, 146_350_592);
        assert_eq!(r.sha256, "8c3ea0ce5a5f6940e28ced03395087a2b19dcf90eb6424eb061bd03d39f820d8");
        assert!(r.url.ends_with("/v3.6/ReVictory-RDNA3.exe"));
    }

    #[test]
    fn an_answer_without_the_program_or_elsewhere_is_refused() {
        assert!(parse(r#"{"tag_name":"v1","assets":[]}"#).is_none());
        let elsewhere = SAMPLE.replace("github.com/VGLALALA/ReVictory-RDNA3/releases/download/v3.6/ReVictory-RDNA3.exe", "example.com/x.exe");
        assert!(parse(&elsewhere).is_none());
    }
}
