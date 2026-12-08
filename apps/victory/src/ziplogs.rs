//! `victory zip-logs`: one `.zip` a user can attach to a bug report, holding
//! their recent logs, overlay & launcher settings, the configured
//! `victory.toml`, the title's crash log and a short system summary, with
//! their Windows user name and user paths (and, under Wine/Proton, the host
//! user's Linux home) replaced by `<user>`.
//!
//! Ported from gamingwithhomie/larp `6ad6d87` (`apps/larp/src/ziplogs.rs`,
//! GPL-3.0-or-later): the same `Store`-method ZIP writer and the same user
//! name stripping, with our files (`play-*.log`, `launcher-output.txt`,
//! `overlay.txt`, `launcher.txt`, `victory.toml`, `crashes.log`), a system
//! summary, and every path checked against the repository's asset policy.
//! No network access: the file is written next to the logs (or to `--out`).

use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

/// A text file larger than this is bundled from its end only: the end of a
/// log says what happened.
const MAX_TEXT: u64 = 16 * 1024 * 1024;

/// The newest run logs that go in (the newest first);
const MAX_LOGS: usize = 3;

/// A ZIP of `(name, bytes)`, in memory: each entry stored uncompressed (the
/// logs are small and whatever the user's archiver adds is theirs), with the
/// central directory and end record after them. The bytes are exactly the
/// file [`run`] writes.
fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0u32;
    for (name, data) in entries {
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        let mut local = Vec::with_capacity(30 + name_bytes.len());
        local.extend_from_slice(&0x0403_4B50u32.to_le_bytes()); // local file header
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0u16.to_le_bytes()); // flags
        local.extend_from_slice(&0u16.to_le_bytes()); // method: Store
        local.extend_from_slice(&0u16.to_le_bytes()); // mod time
        local.extend_from_slice(&0u16.to_le_bytes()); // mod date
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes()); // extra len
        local.extend_from_slice(name_bytes);
        out.extend_from_slice(&local);
        out.extend_from_slice(data);
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes()); // central directory
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method: Store
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
        offset = offset.wrapping_add((local.len() + data.len()) as u32);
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
fn crc32(data: &[u8]) -> u32 {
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

/// `text` with an ASCII `from` replaced by `to`, ignoring case (Windows
/// shows the same path in either case).
fn replace_ci(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() || !from.is_ascii() {
        return text.replace(from, to);
    }
    let lower = text.to_ascii_lowercase();
    let needle = from.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(&needle) {
        let start = at + found;
        out.push_str(&text[at..start]);
        out.push_str(to);
        at = start + from.len();
    }
    out.push_str(&text[at..]);
    out
}

/// `text` with the Windows user name and computer name (and the user's folder
/// path, which is that name with a prefix) replaced by `<user>` and
/// `<computer>`, and under Wine the host user's home in the Linux paths the
/// host shows (`/home/<user>`, `Z:\home\<user>`, a Wine drive letter mapped
/// to `/home`). Everything else, including other people's paths, is left as
/// it is.
fn sanitize(
    text: &str,
    user: Option<&str>,
    computer: Option<&str>,
    host_user: Option<&str>,
) -> String {
    let mut out = text.to_owned();
    if let Some(user) = user.map(str::trim).filter(|u| u.len() >= 2) {
        if user.len() >= 3 {
            out = replace_ci(&out, user, "<user>");
        }
        // (`C:\Users\ab`: too short to replace everywhere, but the folder is
        // the user, whatever drive and slashes the log shows.)
        out = replace_ci(&out, &format!("\\Users\\{user}"), "\\Users\\<user>");
        out = replace_ci(&out, &format!("/Users/{user}"), "/Users/<user>");
    }
    if let Some(computer) = computer.map(str::trim).filter(|c| c.len() >= 3) {
        out = replace_ci(&out, computer, "<computer>");
    }
    if let Some(host) = host_user.map(str::trim).filter(|u| !u.is_empty()) {
        out = redact_home(&out, host);
    }
    out
}

/// `user` replaced by `<user>` where it is a whole path component after
/// `/home/`, `\home\` or a Wine drive letter (`S:\`, `s:/`), followed by a
/// separator, a quote, white space or the end: `al` leaves `/home/alice`.
/// (iceboerg00/larp-amd #561.)
fn redact_home(text: &str, user: &str) -> String {
    if user.len() < 2 {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(user) {
        let (before, after) = (&rest[..at], &rest[at + user.len()..]);
        let lead = before.ends_with("/home/")
            || before.ends_with("\\home\\")
            || before.len() >= 3 && {
                let b = before.as_bytes();
                b[b.len() - 3].is_ascii_alphabetic()
                    && b[b.len() - 2] == b':'
                    && matches!(b[b.len() - 1], b'\\' | b'/')
            };
        let tail = after
            .chars()
            .next()
            .is_none_or(|c| matches!(c, '/' | '\\' | '"' | '\'') || c.is_whitespace());
        out.push_str(before);
        out.push_str(if lead && tail { "<user>" } else { user });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `text` in full, or its last [`MAX_TEXT`] bytes with a note when the file is
/// bigger (a log's end is what says what happened).
fn capped(text: String) -> String {
    if text.len() as u64 <= MAX_TEXT {
        text
    } else {
        let keep = MAX_TEXT as usize;
        let start = text.len() - keep;
        let start = (start..text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len());
        format!("[... first {} bytes left out]\n{}", start, &text[start..])
    }
}

/// The text of `path`, or `None` if it is not a file or cannot be read.
fn read_text(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_TEXT {
        file.seek(SeekFrom::Start(len - MAX_TEXT)).ok()?;
        let mut tail = Vec::with_capacity(MAX_TEXT as usize);
        file.read_to_end(&mut tail).ok()?;
        let text = String::from_utf8_lossy(&tail).into_owned();
        return Some(format!("[... first {} bytes left out]\n{text}", len - MAX_TEXT));
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    Some(capped(text))
}

/// The folder the user's settings and logs are kept in
/// (`%LOCALAPPDATA%\revictory`).
fn home() -> Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")
        .context("cannot find LOCALAPPDATA; set it and run again")?;
    Ok(PathBuf::from(local).join("revictory"))
}

/// The newest `logs/play-*.log` and `logs/launcher-output.txt` under `home`,
/// newest first, at most [`MAX_LOGS`].
fn log_files(home: &Path) -> Vec<PathBuf> {
    let logs = home.join("logs");
    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
    if let Ok(read) = fs::read_dir(&logs) {
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let wanted = name == "launcher-output.txt" || (name.starts_with("play-") && name.ends_with(".log"));
            if !wanted || !path.is_file() {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            found.push((modified, path));
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.truncate(MAX_LOGS);
    found.into_iter().map(|(_, path)| path).collect()
}

/// The title data folders (`data/<title id>/temp`) with a crash log in them,
/// oldest title id first.
fn crash_dirs(data: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(data)
        .map(|read| {
            read.flatten()
                .map(|entry| entry.path().join("temp"))
                .filter(|temp| temp.join("crashes.log").is_file())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs
}

/// The dumps (raw memory: not made sanitized, so they are only listed, not
/// bundled) under a `temp` folder, by name.
fn dump_names(temp: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(temp.join("dumps"))
        .map(|read| {
            read.flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".dmp"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The short system summary at the top of the bundle; `env` is the process's
/// environment so that the function stays testable, and `host_os` /
/// `gpu_driver` the Wine/Proton host the run was under (`Windows` and `None`
/// on Windows), as [`victory_core::host_os`] names it.
fn system_summary(
    env: impl Fn(&str) -> Option<String>,
    host_os: &str,
    gpu_driver: Option<&str>,
    entries: &[String],
    dumps: &[String],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("victory        : {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!("host os        : {host_os}\n"));
    if let Some(driver) = gpu_driver {
        out.push_str(&format!("gpu driver     : {driver}\n"));
    }
    out.push_str(&format!(
        "host           : {} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    for (label, variable) in [
        ("processors", "NUMBER_OF_PROCESSORS"),
        ("cpu", "PROCESSOR_IDENTIFIER"),
        ("architecture", "PROCESSOR_ARCHITECTURE"),
        ("windows", "OS"),
    ] {
        if let Some(value) = env(variable) {
            out.push_str(&format!("{label:<14} : {}\n", value.trim()));
        }
    }
    if let Ok(unix) = SystemTime::now().duration_since(UNIX_EPOCH) {
        out.push_str(&format!("zipped (unix)  : {}\n", unix.as_secs()));
    }
    out.push_str("\nin this zip:\n");
    for name in entries {
        out.push_str(&format!("  {name}\n"));
    }
    if !dumps.is_empty() {
        out.push_str("\ncrash dumps beside the logs (raw memory, not in this zip):\n");
        for name in dumps {
            out.push_str(&format!("  {name}\n"));
        }
    }
    out
}

/// `victory zip-logs [--out <folder>]`.
pub fn run(out: Option<PathBuf>) -> Result<()> {
    let home = home()?;
    let user = std::env::var("USERNAME").ok();
    let computer = std::env::var("COMPUTERNAME").ok();
    // (Under Wine the host's own user shows in the Linux paths of its logs.)
    let host_user = std::env::var("USER").ok().or_else(|| std::env::var("LOGNAME").ok());
    let config = victory_core::Config::load().ok();
    let data = config
        .as_ref()
        .map_or_else(|| home.join("data"), |c| c.data_dir.clone());
    let clean = |text: &str| sanitize(text, user.as_deref(), computer.as_deref(), host_user.as_deref());

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for (n, path) in log_files(&home).into_iter().enumerate() {
        if let Some(text) = read_text(&path) {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("log-{n}"));
            entries.push((format!("logs/{name}"), clean(&text).into_bytes()));
        }
    }
    for name in ["overlay.txt", "launcher.txt"] {
        if let Some(text) = read_text(&home.join(name)) {
            entries.push((name.to_owned(), clean(&text).into_bytes()));
        }
    }
    if let Some(source) = config.as_ref().and_then(|c| c.source.as_ref())
        && let Some(text) = read_text(source)
    {
        entries.push(("victory.toml".to_owned(), clean(&text).into_bytes()));
    }
    let mut dumps = Vec::new();
    for temp in crash_dirs(&data) {
        let title = temp
            .parent()
            .and_then(|dir| dir.file_name())
            .map(|id| id.to_string_lossy().into_owned())
            .unwrap_or_else(|| "title".to_owned());
        if let Some(text) = read_text(&temp.join("crashes.log")) {
            entries.push((format!("data/{title}/crashes.log"), clean(&text).into_bytes()));
        }
        dumps.extend(dump_names(&temp));
    }

    let mut names = vec!["system.txt".to_owned()];
    names.extend(entries.iter().map(|(name, _)| name.clone()));
    let env = |name: &str| std::env::var(name).ok();
    let host_os = victory_core::host_os::summary();
    let gpu_driver = victory_core::host_os::gpu_driver();
    let summary = system_summary(env, &host_os, gpu_driver.as_deref(), &names, &dumps);
    entries.insert(0, ("system.txt".to_owned(), clean(&summary).into_bytes()));

    let out_dir = out.unwrap_or_else(|| home.join("logs"));
    victory_core::ensure_outside_repo(&out_dir)?;
    fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = out_dir.join(format!("victory-logs-{stamp}.zip"));
    fs::write(&path, zip_bytes(&entries)).with_context(|| format!("writing {}", path.display()))?;
    for (name, _) in &entries {
        println!("in the zip: {name}");
    }
    if entries.len() <= 1 {
        println!("No log files found yet.");
    }
    let kb = fs::metadata(&path).map_or(0, |m| m.len()).div_ceil(1024);
    println!(
        "Logs zipped ({kb} KB, Windows user name and user paths, and the Wine host's home, stripped): {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ZIP a reader sees: every local header's name and data, from the
    /// end record's offsets.
    fn entries_of(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], &0x0605_4B50u32.to_le_bytes());
        let count = u16::from_le_bytes(zip[end + 10..end + 12].try_into().unwrap()) as usize;
        assert_eq!(
            u16::from_le_bytes(zip[end + 8..end + 10].try_into().unwrap()) as usize,
            count
        );
        let directory = u32::from_le_bytes(zip[end + 16..end + 20].try_into().unwrap()) as usize;
        let size = u32::from_le_bytes(zip[end + 12..end + 16].try_into().unwrap()) as usize;
        assert_eq!(directory + size, end);
        let mut out = Vec::new();
        let mut at = 0;
        for _ in 0..count {
            assert_eq!(&zip[at..at + 4], &0x0403_4B50u32.to_le_bytes());
            let method = u16::from_le_bytes(zip[at + 8..at + 10].try_into().unwrap());
            assert_eq!(method, 0, "stored");
            let crc = u32::from_le_bytes(zip[at + 14..at + 18].try_into().unwrap());
            let len = u32::from_le_bytes(zip[at + 18..at + 22].try_into().unwrap()) as usize;
            let name_len = u16::from_le_bytes(zip[at + 26..at + 28].try_into().unwrap()) as usize;
            let extra_len = u16::from_le_bytes(zip[at + 28..at + 30].try_into().unwrap()) as usize;
            let name_at = at + 30;
            let name = String::from_utf8(zip[name_at..name_at + name_len].to_vec()).unwrap();
            let data_at = name_at + name_len + extra_len;
            let data = zip[data_at..data_at + len].to_vec();
            assert_eq!(crc, crc32(&data), "{name}");
            out.push((name, data));
            at = data_at + len;
        }
        assert_eq!(at, directory);
        out
    }

    #[test]
    fn the_zip_holds_what_was_put_in_it() {
        let entries = vec![
            ("system.txt".to_owned(), b"victory 0.6.0\n".to_vec()),
            ("logs/play-1.log".to_owned(), vec![0u8; 1000]),
        ];
        let zip = zip_bytes(&entries);
        assert_eq!(entries_of(&zip), entries);
        // (crc32 of "123456789" is the format's check value)
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn the_username_and_computer_are_stripped_from_paths_and_text() {
        let user = Some("menski");
        assert_eq!(
            sanitize(r"loading C:\Users\menski\AppData\Local\revictory\overlay.txt", user, None, None),
            r"loading C:\Users\<user>\AppData\Local\revictory\overlay.txt"
        );
        // (the same path in any case or with forward slashes)
        assert_eq!(
            sanitize("open c:/users/MENSKI/save and C:\\Users\\Menski\\x", user, None, None),
            "open c:/users/<user>/save and C:\\Users\\<user>\\x"
        );
        // (elsewhere in free text too)
        assert_eq!(sanitize("hello menski", user, None, None), "hello <user>");
        // (a two-character name is still stripped where it is the user folder)
        assert_eq!(
            sanitize(r"D:\Users\ab\data", Some("ab"), None, None),
            r"D:\Users\<user>\data"
        );
        // (the computer name as well)
        assert_eq!(
            sanitize(r"\\DESKTOP-1A2B3C\share", None, Some("DESKTOP-1A2B3C"), None),
            r"\\<computer>\share"
        );
        // (nothing to strip: unchanged)
        assert_eq!(sanitize("no names here", None, None, None), "no names here");
    }

    /// Under Wine the host's home shows in Linux paths
    /// (iceboerg00/larp-amd #561).
    #[test]
    fn a_linux_home_is_redacted_in_both_slash_forms() {
        let line = r"cache Z:\home\alice\ReVIctory\cache and /home/alice/ReVIctory/bin";
        assert_eq!(
            redact_home(line, "alice"),
            r"cache Z:\home\<user>\ReVIctory\cache and /home/<user>/ReVIctory/bin"
        );
        assert_eq!(redact_home("/home/al/x", "a"), "/home/al/x", "too short a name is left");
        assert_eq!(
            redact_home(r"file=S:\alice\ReVIctory\bin\x.dxil", "alice"),
            r"file=S:\<user>\ReVIctory\bin\x.dxil"
        );
        assert_eq!(redact_home("/home/alice/x", "al"), "/home/alice/x", "a longer name is not cut");
        assert_eq!(
            redact_home(r"s:/alice and S:\alice", "alice"),
            r"s:/<user> and S:\<user>"
        );
        assert_eq!(redact_home("alice wrote /home/alice", "alice"), "alice wrote /home/<user>");
    }

    #[test]
    fn a_long_log_keeps_its_end() {
        let mut text = "x".repeat(MAX_TEXT as usize);
        text.push_str("the end");
        let kept = capped(text);
        assert!(kept.ends_with("the end"));
        assert!(kept.starts_with("[... first "));
        assert!(kept.len() < MAX_TEXT as usize + 100);
        assert_eq!(capped("short".to_owned()), "short");
    }

    #[test]
    fn the_summary_says_what_is_inside_and_never_who() {
        let env = |name: &str| match name {
            "NUMBER_OF_PROCESSORS" => Some("24".to_owned()),
            "PROCESSOR_IDENTIFIER" => Some("AMD64 Family 26 Model 0 Stepping 0, AuthenticAMD".to_owned()),
            _ => None,
        };
        let summary = system_summary(
            env,
            "Linux 6.12.1, wayland, Wine 11.0",
            Some("NVIDIA 620.85.02"),
            &["system.txt".to_owned(), "logs/play-1.log".to_owned()],
            &["victory-1-2-crash.dmp".to_owned()],
        );
        assert!(summary.contains(&format!("victory        : {}", env!("CARGO_PKG_VERSION"))));
        assert!(summary.contains("host os        : Linux 6.12.1, wayland, Wine 11.0"));
        assert!(summary.contains("gpu driver     : NVIDIA 620.85.02"));
        assert!(summary.contains("processors     : 24"));
        assert!(summary.contains("  logs/play-1.log"));
        assert!(summary.contains("not in this zip"));
        assert!(summary.contains("victory-1-2-crash.dmp"));
        assert!(!summary.to_lowercase().contains("menski"));
    }
}
