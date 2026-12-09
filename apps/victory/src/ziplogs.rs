//! `victory zip-logs`: one `.zip` a user can attach to a bug report, holding
//! their recent logs, overlay & launcher settings, the player's controls file
//! (`bindings.txt`) and the Dev menu's settings (`dev_settings.ini`), the
//! configured `victory.toml`, the title's crash log and a short system
//! summary, with their Windows user name and user paths replaced by `<user>`.
//!
//! Ported from gamingwithhomie/larp `6ad6d87` (`apps/larp/src/ziplogs.rs`,
//! GPL-3.0-or-later): the same ZIP writer and the same user name stripping,
//! with our files (`play-*.log`, `launcher-output.txt`, `overlay.txt`,
//! `launcher.txt`, `bindings.txt`, `dev_settings.ini`, `victory.toml`,
//! `crashes.log`), a system summary, and every path checked against the
//! repository's asset policy. No network access: the file is written next to
//! the logs (or to `--out`).
//!
//! Two later larp fixes are ported too, adapted to this tree's names:
//! gamingwithhomie/larp #3593 (take `controls.ini` from the `settings.ini`
//! folder too: here `bindings.txt` and `dev_settings.ini`, looked for in the
//! folder of the read `victory.toml` as well as `%LOCALAPPDATA%\revictory`)
//! and #3613 (bundle every current log and the five newest run logs, cut at
//! both ends, and deflate the entries).

use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

/// A text file larger than this is bundled from its end only (a log's end is
/// what says what happened).
const MAX_TEXT: u64 = 16 * 1024 * 1024;

/// How many dated run logs besides the launcher's current output go into the
/// zip: the newest. Each run writes one and they are never deleted, so taking
/// them all made an archive too big to attach after a few sessions
/// (gamingwithhomie/larp #3613).
const OTHER_LOGS: usize = 5;

/// A log longer than this keeps only its start ([`LOG_HEAD`]: the version,
/// the GPU and the settings) and its end ([`LOG_TAIL`]: what went wrong.
const LOG_MAX: usize = 16 << 20;
const LOG_HEAD: usize = 1 << 20;
const LOG_TAIL: usize = 12 << 20;

/// `data` as raw Deflate (ZIP method 8) when that is smaller, else `None`
/// (the entry is stored as it is). Logs shrink about tenfold
/// (gamingwithhomie/larp #3613).
fn deflated(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0u8; zlib_rs::compress_bound(data.len())];
    let config = zlib_rs::DeflateConfig {
        window_bits: -15,
        ..zlib_rs::DeflateConfig::new(6)
    };
    let (packed, code) = zlib_rs::compress_slice(&mut out, data, config);
    (code == zlib_rs::ReturnCode::Ok && packed.len() < data.len()).then(|| packed.to_vec())
}

/// A ZIP of `(name, bytes)`, in memory: each entry stored uncompressed, or
/// deflated where that is smaller, with the central directory and end record
/// after them. The bytes are exactly the file [`run`] writes.
fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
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
/// `<computer>`. Everything else, including other people's paths, is left as
/// it is.
fn sanitize(text: &str, user: Option<&str>, computer: Option<&str>) -> String {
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
        let start = (start..text.len())
            .find(|&i| text.is_char_boundary(i))
            .unwrap_or(text.len());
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
        return Some(format!(
            "[... first {} bytes left out]\n{text}",
            len - MAX_TEXT
        ));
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

/// `text` whole when it is at most `max` bytes, else its first `head` and
/// last `tail` bytes, each cut at a line end, with one line between them
/// saying how much was left out. Where a window holds no line end (a log of
/// one huge line), that cut falls at a character boundary instead: the start
/// and the end of the line are kept, never half a character, and the marker
/// is still a line of its own. (gamingwithhomie/larp #3613.)
fn head_and_tail(text: String, max: usize, head: usize, tail: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = head.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').map_or(end, |i| i + 1);
    let mut start = text.len().saturating_sub(tail).max(end);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let start = if text.as_bytes()[start - 1] == b'\n' {
        start
    } else {
        text[start..].find('\n').map_or(start, |i| start + i + 1)
    };
    let cut = start - end;
    let gap = if text[..end].ends_with('\n') || end == 0 {
        ""
    } else {
        "\n"
    };
    format!(
        "{}{gap}[zip-logs: {:.1} MB cut from the middle of this log]\n{}",
        &text[..end],
        cut as f64 / (1 << 20) as f64,
        &text[start..]
    )
}

/// The text of a log at `path` for the zip: whole, or cut to
/// [`head_and_tail`]'s [`LOG_MAX`] when it is long. A file too big to read
/// even so falls back to [`read_text`]'s end.
fn read_log(path: &Path) -> Option<String> {
    // (Far bigger than the cut: its whole start would only be thrown away.)
    const READ_AT_MOST: u64 = 256 << 20;
    if File::open(path).ok()?.metadata().ok()?.len() > READ_AT_MOST {
        return read_text(path);
    }
    let mut text = String::new();
    File::open(path).ok()?.read_to_string(&mut text).ok()?;
    Some(head_and_tail(text, LOG_MAX, LOG_HEAD, LOG_TAIL))
}

/// A log found in `logs\`: its name in the zip, its path and when it was
/// last written.
struct FoundLog {
    zip_name: String,
    path: PathBuf,
    modified: SystemTime,
}

/// The logs to take, in the order they go into the zip, and those left out:
/// every current log (the launcher's `launcher-output.txt`), then the
/// [`OTHER_LOGS`] newest of the dated run logs (`play-*.log`), newest first.
/// Pure: no file is read.
fn pick_logs(mut found: Vec<FoundLog>, keep: usize) -> (Vec<FoundLog>, Vec<FoundLog>) {
    let is_current = |l: &FoundLog| {
        l.path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("launcher-output.txt"))
    };
    let (mut taken, mut others): (Vec<_>, Vec<_>) = found.drain(..).partition(is_current);
    others.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.zip_name.cmp(&b.zip_name))
    });
    let left_out = others.split_off(keep.min(others.len()));
    taken.extend(others);
    (taken, left_out)
}

/// The `logs/play-*.log` and `logs/launcher-output.txt` under `home` as
/// [`FoundLog`]s (in no order; [`pick_logs`] chooses).
fn found_logs(home: &Path) -> Vec<FoundLog> {
    let logs = home.join("logs");
    let mut found = Vec::new();
    if let Ok(read) = fs::read_dir(&logs) {
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let wanted = name == "launcher-output.txt"
                || (name.starts_with("play-") && name.ends_with(".log"));
            if !wanted || !path.is_file() {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            found.push(FoundLog {
                zip_name: format!("logs/{name}"),
                path,
                modified,
            });
        }
    }
    found
}

/// A settings file of the user's, the first of its places that is a file:
/// `%LOCALAPPDATA%\revictory\<name>` (where the launcher writes them), then
/// the folder of the `victory.toml` that was read (`config`). The title's
/// `settings.ini` folder is where the game keeps its own settings, and this
/// tree's settings folder holds `bindings.txt`, the player's controls file
/// (`controls.ini` upstream), and `dev_settings.ini`
/// (gamingwithhomie/larp #3593, adapted names).
fn settings_file(home: &Path, config: Option<&Path>, name: &str) -> Option<PathBuf> {
    [
        Some(home.join(name)),
        config.and_then(Path::parent).map(|dir| dir.join(name)),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_file())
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
/// environment so that the function stays testable.
fn system_summary(
    env: impl Fn(&str) -> Option<String>,
    entries: &[String],
    dumps: &[String],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("victory        : {}\n", env!("CARGO_PKG_VERSION")));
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
    let config = victory_core::Config::load().ok();
    let data = config
        .as_ref()
        .map_or_else(|| home.join("data"), |c| c.data_dir.clone());
    let clean = |text: &str| sanitize(text, user.as_deref(), computer.as_deref());

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let (logs, left_out) = pick_logs(found_logs(&home), OTHER_LOGS);
    for log in logs {
        if let Some(text) = read_log(&log.path) {
            entries.push((log.zip_name, clean(&text).into_bytes()));
        }
    }
    for name in ["overlay.txt", "launcher.txt"] {
        if let Some(text) = read_text(&home.join(name)) {
            entries.push((name.to_owned(), clean(&text).into_bytes()));
        }
    }
    // The player's controls file and the Dev menu's settings, looked for in
    // the folder of the read victory.toml too (the `settings.ini` folder's
    // files, gamingwithhomie/larp #3593 adapted to this tree's names).
    let config_source = config.as_ref().and_then(|c| c.source.as_deref());
    for name in ["bindings.txt", "dev_settings.ini"] {
        if let Some(path) = settings_file(&home, config_source, name)
            && let Some(text) = read_text(&path)
        {
            entries.push((name.to_owned(), clean(&text).into_bytes()));
        }
    }
    if let Some(source) = config_source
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
            entries.push((
                format!("data/{title}/crashes.log"),
                clean(&text).into_bytes(),
            ));
        }
        dumps.extend(dump_names(&temp));
    }

    let mut names = vec!["system.txt".to_owned()];
    names.extend(entries.iter().map(|(name, _)| name.clone()));
    let env = |name: &str| std::env::var(name).ok();
    let summary = system_summary(env, &names, &dumps);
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
    if !left_out.is_empty() {
        let names: Vec<&str> = left_out.iter().map(|log| log.zip_name.as_str()).collect();
        println!(
            "left out, older than the {OTHER_LOGS} newest logs: {}",
            names.join(", ")
        );
    }
    if entries.len() <= 1 {
        println!("No log files found yet.");
    }
    let kb = fs::metadata(&path).map_or(0, |m| m.len()).div_ceil(1024);
    println!(
        "Logs zipped ({kb} KB, Windows user name and user paths stripped): {}",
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
            let crc = u32::from_le_bytes(zip[at + 14..at + 18].try_into().unwrap());
            let packed_len = u32::from_le_bytes(zip[at + 18..at + 22].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(zip[at + 22..at + 26].try_into().unwrap()) as usize;
            let name_len = u16::from_le_bytes(zip[at + 26..at + 28].try_into().unwrap()) as usize;
            let extra_len = u16::from_le_bytes(zip[at + 28..at + 30].try_into().unwrap()) as usize;
            let name_at = at + 30;
            let name = String::from_utf8(zip[name_at..name_at + name_len].to_vec()).unwrap();
            let data_at = name_at + name_len + extra_len;
            let body = &zip[data_at..data_at + packed_len];
            let data = match method {
                0 => body.to_vec(),
                8 => {
                    let mut unpacked = vec![0u8; len];
                    let (inflated, code) = zlib_rs::decompress_slice(
                        &mut unpacked,
                        body,
                        zlib_rs::InflateConfig { window_bits: -15 },
                    );
                    assert_eq!(code, zlib_rs::ReturnCode::Ok, "{name}");
                    inflated.to_vec()
                }
                other => panic!("{name}: ZIP method {other}"),
            };
            assert_eq!(data.len(), len, "{name}");
            assert_eq!(crc, crc32(&data), "{name}");
            out.push((name, data));
            at = data_at + packed_len;
        }
        assert_eq!(at, directory);
        out
    }

    #[test]
    fn a_log_is_deflated_and_reads_back_whole() {
        let log: Vec<u8> = (0..5000)
            .flat_map(|i| format!("INFO victory_loader: frame {i}\n").into_bytes())
            .collect();
        let entries = vec![
            ("logs/launcher-output.txt".to_owned(), log.clone()),
            ("a".to_owned(), b"ab".to_vec()),
        ];
        // The reader sees both whole (so the CRC and sizes are right), and the
        // log's entry is Deflate: much smaller.
        assert_eq!(entries_of(&zip_bytes(&entries)), entries);
        let zip = zip_bytes(&entries);
        let u16_at = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]);
        let u32_at = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap());
        assert_eq!(u16_at(8), 8, "the log is deflated");
        let (packed, size) = (u32_at(18) as usize, u32_at(22) as usize);
        assert_eq!(size, log.len());
        assert!(packed * 5 < size, "{packed} of {size}");
        // (the short entry would grow: stored)
        let second = 30 + u16_at(26) as usize + packed;
        assert_eq!(u16_at(second + 8), 0);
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
            sanitize(
                r"loading C:\Users\menski\AppData\Local\revictory\overlay.txt",
                user,
                None
            ),
            r"loading C:\Users\<user>\AppData\Local\revictory\overlay.txt"
        );
        // (the same path in any case or with forward slashes)
        assert_eq!(
            sanitize(
                "open c:/users/MENSKI/save and C:\\Users\\Menski\\x",
                user,
                None
            ),
            "open c:/users/<user>/save and C:\\Users\\<user>\\x"
        );
        // (elsewhere in free text too)
        assert_eq!(sanitize("hello menski", user, None), "hello <user>");
        // (a two-character name is still stripped where it is the user folder)
        assert_eq!(
            sanitize(r"D:\Users\ab\data", Some("ab"), None),
            r"D:\Users\<user>\data"
        );
        // (the computer name as well)
        assert_eq!(
            sanitize(r"\\DESKTOP-1A2B3C\share", None, Some("DESKTOP-1A2B3C")),
            r"\\<computer>\share"
        );
        // (nothing to strip: unchanged)
        assert_eq!(sanitize("no names here", None, None), "no names here");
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
            "PROCESSOR_IDENTIFIER" => {
                Some("AMD64 Family 26 Model 0 Stepping 0, AuthenticAMD".to_owned())
            }
            _ => None,
        };
        let summary = system_summary(
            env,
            &["system.txt".to_owned(), "logs/play-1.log".to_owned()],
            &["victory-1-2-crash.dmp".to_owned()],
        );
        assert!(summary.contains(&format!("victory        : {}", env!("CARGO_PKG_VERSION"))));
        assert!(summary.contains("processors     : 24"));
        assert!(summary.contains("  logs/play-1.log"));
        assert!(summary.contains("not in this zip"));
        assert!(summary.contains("victory-1-2-crash.dmp"));
        assert!(!summary.to_lowercase().contains("menski"));
    }

    fn found(zip_name: &str, secs: u64) -> FoundLog {
        FoundLog {
            zip_name: zip_name.to_owned(),
            path: PathBuf::from(zip_name),
            modified: UNIX_EPOCH + std::time::Duration::from_secs(secs),
        }
    }

    /// Every current log, then the newest dated runs, newest first; the rest
    /// are named as left out. (gamingwithhomie/larp #3613.)
    #[test]
    fn the_current_log_and_the_newest_runs_are_taken() {
        let logs = vec![
            found("logs/play-20261201-100000.log", 1),
            found("logs/launcher-output.txt", 2),
            found("logs/play-20261203-100000.log", 3),
            found("logs/play-20261205-100000.log", 5),
            found("logs/play-20261204-100000.log", 4),
        ];
        let (taken, left_out) = pick_logs(logs, 2);
        let names = |l: &[FoundLog]| l.iter().map(|l| l.zip_name.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&taken),
            [
                "logs/launcher-output.txt",
                "logs/play-20261205-100000.log",
                "logs/play-20261204-100000.log",
            ]
        );
        assert_eq!(
            names(&left_out),
            [
                "logs/play-20261203-100000.log",
                "logs/play-20261201-100000.log"
            ]
        );
        // Fewer than the limit: all of them, none left out.
        let (taken, left_out) = pick_logs(vec![found("logs/play-1.log", 1)], 5);
        assert_eq!((taken.len(), left_out.len()), (1, 0));
    }

    /// A long log keeps its first and last lines, whole, and says how much
    /// of the middle went; a short one is left as it is.
    #[test]
    fn a_long_log_keeps_its_start_and_its_end() {
        let text: String = (0..1000).map(|i| format!("line {i:04}\n")).collect();
        assert_eq!(head_and_tail(text.clone(), text.len(), 30, 30), text);
        let cut = head_and_tail(text.clone(), 100, 30, 30);
        let lines: Vec<&str> = cut.lines().collect();
        // 30 bytes hold 3 whole lines of 10, at both ends.
        assert_eq!(&lines[..3], ["line 0000", "line 0001", "line 0002"]);
        assert!(lines[3].starts_with("[zip-logs: "));
        assert!(lines[3].ends_with("cut from the middle of this log]"));
        assert_eq!(&lines[4..], ["line 0997", "line 0998", "line 0999"]);
        // A cut inside a line keeps only whole lines on both sides.
        let cut = head_and_tail(text.clone(), 100, 35, 35);
        let lines: Vec<&str> = cut.lines().collect();
        assert_eq!(lines[2], "line 0002");
        assert_eq!(&lines[4..], ["line 0997", "line 0998", "line 0999"]);
    }

    /// A log of one huge line has no line end to cut at: the cuts fall at
    /// character boundaries (never half of a multi-byte character), the start
    /// and the end of the line are kept, and the marker is a line of its own.
    #[test]
    fn a_log_without_line_ends_is_cut_at_character_boundaries() {
        let wide: String = "é".repeat(100);
        let cut = head_and_tail(wide, 50, 21, 21);
        let lines: Vec<&str> = cut.lines().collect();
        assert_eq!(lines.len(), 3, "{cut}");
        // 21 bytes hold 10 whole two-byte characters at each end.
        assert_eq!(lines[0], "é".repeat(10));
        assert!(lines[1].starts_with("[zip-logs: ") && lines[1].ends_with("of this log]"));
        assert_eq!(lines[2], "é".repeat(10));
    }

    /// The player's controls file (`bindings.txt`, this tree's `controls.ini`)
    /// and the Dev menu's settings are searched for in the launcher's settings
    /// folder and in the folder of the read `victory.toml` (the `settings.ini`
    /// folder; gamingwithhomie/larp #3593 adapted).
    #[test]
    fn the_controls_and_settings_files_are_taken_from_the_settings_folder_too() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("revictory");
        let configured = dir.path().join("game").join("victory.toml");
        let config_dir = configured.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        // (nothing yet)
        assert_eq!(
            settings_file(&home, Some(&configured), "bindings.txt"),
            None
        );
        // The folder of the read victory.toml is searched too...
        std::fs::write(config_dir.join("bindings.txt"), "b").unwrap();
        assert_eq!(
            settings_file(&home, Some(&configured), "bindings.txt"),
            Some(config_dir.join("bindings.txt"))
        );
        // ...after the launcher's own settings folder.
        std::fs::write(home.join("bindings.txt"), "a").unwrap();
        assert_eq!(
            settings_file(&home, Some(&configured), "bindings.txt"),
            Some(home.join("bindings.txt"))
        );
        // The Dev menu's settings.ini from the settings folder, no config at all.
        std::fs::write(home.join("dev_settings.ini"), "s").unwrap();
        assert_eq!(
            settings_file(&home, None, "dev_settings.ini"),
            Some(home.join("dev_settings.ini"))
        );
        assert_eq!(settings_file(&home, None, "missing.txt"), None);
    }
}
