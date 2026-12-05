//! The logs for a report in one zip (`victory zip-logs`, F1's Dev tab,
//! DIAGNOSTIC TOOLS).
//!
//! A report needs the run's play log and the crash logs (README, "Logs,
//! profiles, captures and troubleshooting"), and finding three files in three
//! folders is where reports go wrong. Plain logs are also large (tens of MB
//! for a long run), while deflate at level 9 packs one to about a tenth. So
//! this writes `<home>\reports\revictory-logs-<date>-<time>.zip` with whatever
//! of these exists:
//!
//! - the play log: the one this run writes (`VICTORY_LOG_FILE`), else the
//!   newest `play-*.log` in `<home>\logs`;
//! - per title folder `<data>\<title id>`: `crashes.log`, and the newest text
//!   log (`*.log`) in its `dumps` folder, if a build wrote one: the minidumps
//!   themselves are binary `.dmp` and are never taken;
//! - `hardware.txt`: a sanitized summary of the machine and the `VICTORY_*`
//!   switches this session set ([`crate::hardware`]): Windows build, CPU and
//!   logical processors, RAM, the best display adapter with its driver and
//!   VRAM, the desktop mode and `VICTORY_OUTPUT`. A path-valued switch is
//!   written as `(path hidden)`; no user name and no path is. It is gathered
//!   at zip time (well under 50 ms) and never from the play log, which the
//!   zip already holds.
//!
//! Nothing else: no saves, settings, shaders or game files. A file over
//! [`MOST`] (64 MiB) is left out and named in `README.txt` in the zip: a
//! single log that large takes long enough to pack that the cap keeps the
//! read, the deflate and the archive well inside the memory of a 16 GB PC.
//! In the zipped copies the user's folder (`%USERPROFILE%`) is written as
//! `%USERPROFILE%`, so the user name stays out of a public report (README.txt
//! says so). The zip's name keeps clear of words an issue tracker's spam
//! check takes for a tool.
//!
//! Peak memory is one log, not every log: each file is read, packed by a
//! [`zip::Writer`] and dropped before the next one is read, so the largest
//! moment is a 64 MiB read plus, only when the log names the user, its
//! redacted copy and one deflate buffer — about 190 MiB — plus the compressed
//! archive so far, instead of every log raw in memory at once.

use crate::zip;
use std::io;
use std::path::{Path, PathBuf};

/// The largest log put in the zip (64 MiB); a bigger one is named in
/// `README.txt` instead. A play log is itself capped at 32 MiB (the log cap),
/// so this leaves room for a crash log and the hardware summary in one report.
pub const MOST: u64 = 64 << 20;
/// Deflate's strongest level: logs are text, packed once and read once.
const LEVEL: i32 = 9;

/// `%LOCALAPPDATA%\revictory`, where the launcher and `scripts\play.ps1` keep
/// the logs (`logs\play-*.log`).
pub fn home() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("revictory"))
}

/// The log this run writes (`VICTORY_LOG_FILE`, set by the launcher's start), if any.
pub fn current_log() -> Option<PathBuf> {
    std::env::var_os("VICTORY_LOG_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The title folders in `data`: `<data>\<title id>`, the id as eight hex digits.
pub fn titles_in(data: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(data) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.len() == 8 && name.bytes().all(|b| b.is_ascii_hexdigit()) && e.path().is_dir()
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// The newest file in `dir` whose name `wanted` takes.
fn newest(dir: &Path, wanted: impl Fn(&str) -> bool) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|t| t.is_file()) && wanted(&e.file_name().to_string_lossy())
        })
        .filter_map(|e| Some((e.metadata().and_then(|m| m.modified()).ok()?, e.path())))
        .max()
        .map(|(_, path)| path)
}

/// What goes into the zip: `(name in the zip, file)`. `current`: this run's log.
pub fn pick(home: &Path, titles: &[PathBuf], current: Option<&Path>) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    // Only `.log` files, whatever `VICTORY_LOG_FILE` names: never a dump, cache or save.
    let play = current
        .filter(|p| p.is_file() && name_of(p).ends_with(".log"))
        .map(Path::to_path_buf)
        .or_else(|| {
            newest(&home.join("logs"), |n| {
                n.starts_with("play-") && n.ends_with(".log")
            })
        });
    if let Some(play) = play {
        out.push((name_of(&play), play));
    }
    for title in titles {
        let id = name_of(title);
        let crashes = title.join("crashes.log");
        if crashes.is_file() {
            out.push((format!("{id}/crashes.log"), crashes));
        }
        // Our own dumps are binaries; a text log beside them is a crash log.
        if let Some(crash) = newest(&title.join("dumps"), |n| n.ends_with(".log")) {
            out.push((format!("{id}/dumps/{}", name_of(&crash)), crash));
        }
    }
    out
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// The zip's file name at the local time `(year, month, day, hour, minute, second)`.
fn zip_name((y, mo, d, h, mi, s): (u16, u16, u16, u16, u16, u16)) -> String {
    format!("revictory-logs-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.zip")
}

/// What [`hide_profile`] writes for the user's folder, and for the user name in a path.
const PROFILE: &[u8] = b"%USERPROFILE%";
const NAME: &[u8] = b"%USERNAME%";

/// `text` with the user's folder `profile` (`C:\Users\<name>`, as `\`, `/` or `\\`, any case)
/// written as `%USERPROFILE%`, and `Users\<name>` without the drive as `Users\%USERNAME%`:
/// the user name stays out of a report posted in public. Only a whole name is taken
/// (`<name>2` is another user's). `None`: nothing to hide.
fn hide_profile(text: &[u8], profile: &str) -> Option<Vec<u8>> {
    let profile = profile.trim_end_matches(['\\', '/']);
    let name = profile
        .rsplit(['\\', '/'])
        .next()
        .filter(|n| !n.is_empty() && *n != profile)?;
    let mut finds: Vec<(Vec<u8>, &[u8], usize)> = Vec::new();
    for sep in ["\\", "/", "\\\\"] {
        let full = profile.replace(['\\', '/'], sep);
        // (Kept: the `Users\` before the name; the name alone is replaced.)
        let users = format!("Users{sep}{name}");
        finds.push((full.into_bytes(), PROFILE, 0));
        finds.push((users.into_bytes(), NAME, 5 + sep.len()));
    }
    let firsts: Vec<u8> = finds
        .iter()
        .map(|(f, ..)| f[0].to_ascii_lowercase())
        .collect();
    let part_of_name = |b: u8| b.is_ascii_alphanumeric() || b"_.-".contains(&b);
    let (mut out, mut from, mut at, mut any) = (Vec::new(), 0, 0, false);
    while at < text.len() {
        let first = text[at].to_ascii_lowercase();
        let hit = firsts.contains(&first).then(|| {
            finds.iter().find(|(find, ..)| {
                text.get(at..at + find.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(find))
                    && !text.get(at + find.len()).is_some_and(|&b| part_of_name(b))
            })
        });
        match hit.flatten() {
            Some((find, with, keep)) => {
                out.extend_from_slice(&text[from..at + keep]);
                out.extend_from_slice(with);
                at += find.len();
                from = at;
                any = true;
            }
            None => at += 1,
        }
    }
    any.then(|| {
        out.extend_from_slice(&text[from..]);
        out
    })
}

/// Writes `files` (from [`pick`]) and `extra` (already in memory: `hardware.txt`) into a
/// new zip in `reports`, named `name`, the user's folder `profile` hidden in the copies
/// ([`hide_profile`]; the files on disk stay as they are). Returns the zip and the names
/// of the entries actually in it: a file over [`MOST`] is left out (named only in the
/// zip's `README.txt`), and only what the writer took is listed.
fn write(
    files: &[(String, PathBuf)],
    extra: &[(String, Vec<u8>)],
    reports: &Path,
    name: &str,
    when: (u16, u16),
    profile: Option<&str>,
) -> io::Result<(PathBuf, Vec<String>)> {
    if files.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no logs found"));
    }
    let (mut notes, mut hidden) = (String::new(), false);
    let mut zip = zip::Writer::new(when, LEVEL);
    let mut written = Vec::new();
    for (inside, path) in files {
        let size = std::fs::metadata(path)?.len();
        if size > MOST {
            notes.push_str(&format!(
                "{inside}: {} MB, over the {} MB a report zip takes; left out\r\n",
                size.div_ceil(1 << 20),
                MOST >> 20
            ));
            continue;
        }
        let mut data = std::fs::read(path)?;
        if let Some(less) = profile.and_then(|p| hide_profile(&data, p)) {
            data = less;
            hidden = true;
        }
        zip.add(inside, &data)?;
        written.push(inside.clone());
    }
    for (inside, data) in extra {
        let mut data = data.clone();
        if let Some(less) = profile.and_then(|p| hide_profile(&data, p)) {
            data = less;
            hidden = true;
        }
        zip.add(inside, &data)?;
        written.push(inside.clone());
    }
    if hidden {
        notes.push_str(
            "The user's folder is written as %USERPROFILE% (and the user name in a path as \
             %USERNAME%) in these copies; the logs on the PC are unchanged.\r\n",
        );
    }
    if !notes.is_empty() {
        zip.add("README.txt", notes.as_bytes())?;
        written.push("README.txt".to_owned());
    }
    let bytes = zip.finish()?;
    std::fs::create_dir_all(reports)?;
    let to = reports.join(name);
    // Written whole under another name first: a zip is never seen half written.
    let part = reports.join(format!("{name}.part"));
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, &to).inspect_err(|_| drop(std::fs::remove_file(&part)))?;
    Ok((to, written))
}

/// Zips the logs for a report into `<home>\reports` (see the module's notes). The zip and
/// the entries written into it, by name, `hardware.txt` and any `README.txt` last.
pub fn make(
    home: &Path,
    titles: &[PathBuf],
    current: Option<&Path>,
) -> io::Result<(PathBuf, Vec<String>)> {
    let files = pick(home, titles, current);
    if files.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no logs found"));
    }
    // Gathered only when there are logs to put it beside: a zip of the summary
    // alone is not a report, and the error above is the one the CLI prints.
    let hardware = hardware_entry();
    let (when, (y, mo, d, h, mi, s)) = stamp();
    let name = zip_name((y, mo, d, h, mi, s));
    let profile = std::env::var("USERPROFILE").ok();
    write(
        &files,
        std::slice::from_ref(&hardware),
        &home.join("reports"),
        &name,
        when,
        profile.as_deref(),
    )
}

/// `hardware.txt` for the zip: the machine and this session's `VICTORY_*`
/// switches, sanitized ([`crate::hardware`]). Gathered here, at zip time; the
/// play log is not read for it.
fn hardware_entry() -> (String, Vec<u8>) {
    let facts = crate::hardware::facts();
    let switches = crate::hardware::switches();
    (
        "hardware.txt".to_owned(),
        crate::hardware::render(&facts, &switches).into_bytes(),
    )
}

/// Zips the logs this run needs for a report: [`home`], the title folders in
/// the configured data dir (`VICTORY_DATA_DIR`, else `<home>\data`) and this
/// run's log ([`current_log`]).
pub fn make_for_run() -> io::Result<(PathBuf, Vec<String>)> {
    let home = home().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no %LOCALAPPDATA% to find the logs in",
        )
    })?;
    let data = victory_core::Config::load().map_or_else(|_| home.join("data"), |cfg| cfg.data_dir);
    make(&home, &titles_in(&data), current_log().as_deref())
}

/// The local time now: as the zip's `(time, date)` (MS-DOS form) and as
/// `(year, month, day, hour, minute, second)` for the zip's name.
fn stamp() -> ((u16, u16), (u16, u16, u16, u16, u16, u16)) {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: `t` is a plain structure the call fills in.
    unsafe { GetLocalTime(&mut t) };
    let time = (t.wHour << 11) | (t.wMinute << 5) | (t.wSecond / 2);
    let date = (t.wYear.saturating_sub(1980) << 9) | (t.wMonth << 5) | t.wDay;
    (
        (time, date),
        (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond),
    )
}

/// Opens File Explorer on the folder of `zip`, with it picked.
pub fn show(zip: &Path) {
    use std::os::windows::process::CommandExt;
    // Explorer reads `/select,` and the path as one argument, quoted as a whole path.
    if let Err(e) = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", zip.display()))
        .spawn()
    {
        tracing::warn!(error = %e, zip = %zip.display(), "logs zip: File Explorer did not open");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("victory-log-zip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(path: &Path, text: &[u8], age_s: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(age_s);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    /// The unpacked bytes of `name` in the zip `back`.
    fn entry<'a>(back: &'a [(String, Vec<u8>)], name: &str) -> &'a [u8] {
        &back
            .iter()
            .find(|(inside, _)| inside == name)
            .unwrap_or_else(|| panic!("{name} in the zip: {back:?}"))
            .1
    }

    #[test]
    fn a_log_comes_back_whole_from_the_zip_and_packs_small() {
        let dir = folder("round");
        let log: Vec<u8> = (0..20_000)
            .flat_map(|i| {
                format!(
                    "2026-12-02T10:00:{:02} INFO victory_gpu::host: frame {i} took 33 ms\n",
                    i % 60
                )
                .into_bytes()
            })
            .collect();
        put(&dir.join("logs/play-1.log"), &log, 0);
        let (zip, names) = make(&dir, &[], None).unwrap();
        assert_eq!(names, ["play-1.log", "hardware.txt"]);
        let bytes = std::fs::read(&zip).unwrap();
        assert!(
            bytes.len() * 10 < log.len(),
            "{} of {}",
            bytes.len(),
            log.len()
        );
        let back = zip::read(&bytes).unwrap();
        assert_eq!(entry(&back, "play-1.log"), log);
        assert!(
            String::from_utf8_lossy(entry(&back, "hardware.txt"))
                .starts_with("ReVIctory hardware and environment summary"),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_newest_play_and_crash_logs_are_picked_and_nothing_else() {
        let dir = folder("newest");
        let title = dir.join("data").join("0123ABCD");
        put(&dir.join("logs/play-old.log"), b"old", 100);
        put(&dir.join("logs/play-new.log"), b"new", 10);
        put(&dir.join("logs/other-newest.log"), b"not a play log", 0);
        put(&title.join("crashes.log"), b"crashes", 50);
        put(&title.join("dumps/victory-a-crash.log"), b"older crash", 60);
        put(&title.join("dumps/victory-b-crash.log"), b"newer crash", 20);
        put(&title.join("dumps/victory-c.dmp"), b"a minidump", 0);
        put(&title.join("temp/scratch.bin"), b"title's file", 0);
        put(&title.join("saves/slot"), b"a save", 0);
        std::fs::create_dir_all(dir.join("data/not-a-title")).unwrap();
        let titles = titles_in(&dir.join("data"));
        assert_eq!(titles, std::slice::from_ref(&title));
        let names: Vec<String> = pick(&dir, &titles, None)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(
            names,
            [
                "play-new.log",
                "0123ABCD/crashes.log",
                "0123ABCD/dumps/victory-b-crash.log"
            ]
        );
        // This run's own log wins over a newer one in the folder.
        let current = dir.join("logs/play-old.log");
        assert_eq!(pick(&dir, &titles, Some(&current))[0].0, "play-old.log");
        // A named file that is not a log is never taken, and the zip holds logs alone.
        let not_a_log = title.join("saves/slot");
        assert_eq!(pick(&dir, &titles, Some(&not_a_log))[0].0, "play-new.log");
        let (zip, _) = make(&dir, &titles, Some(&not_a_log)).unwrap();
        let back = zip::read(&std::fs::read(zip).unwrap()).unwrap();
        assert_eq!(back.len(), 4);
        assert!(
            back.iter()
                .all(|(n, _)| n.ends_with(".log") || n == "README.txt" || n == "hardware.txt"),
            "{back:?}"
        );
        assert!(entry(&back, "hardware.txt").starts_with(b"ReVIctory hardware"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_over_the_cap_is_named_instead_and_no_logs_is_an_error() {
        let dir = folder("cap");
        assert_eq!(
            make(&dir, &[], None).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let big = dir.join("logs/play-big.log");
        put(&big, b"x", 0);
        std::fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MOST + 1)
            .unwrap();
        let (zip, names) = make(&dir, &[], None).unwrap();
        // A skipped log is not an entry: it is named only in README.txt.
        assert_eq!(names, ["hardware.txt", "README.txt"], "{names:?}");
        assert!(!names.iter().any(|name| name == "play-big.log"), "{names:?}");
        let back = zip::read(&std::fs::read(zip).unwrap()).unwrap();
        assert_eq!(back.len(), 2);
        let readme = entry(&back, "README.txt");
        assert!(readme.starts_with(b"play-big.log: 65 MB"), "{readme:?}");
        assert!(entry(&back, "hardware.txt").starts_with(b"ReVIctory hardware"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The summary is written beside the logs, named in the list the CLI prints,
    /// and holds no log text: the reasons for folding it into this zip.
    #[test]
    fn hardware_txt_is_an_entry_beside_the_logs() {
        let dir = folder("hardware");
        put(&dir.join("logs/play-1.log"), b"a log line\n", 0);
        let (zip, names) = make(&dir, &[], None).unwrap();
        assert_eq!(names, ["play-1.log", "hardware.txt"]);
        let back = zip::read(&std::fs::read(zip).unwrap()).unwrap();
        let text = String::from_utf8(entry(&back, "hardware.txt").to_vec()).unwrap();
        assert!(text.starts_with("ReVIctory hardware and environment summary\n"));
        assert!(text.contains("sanitized: no user names/paths, no saves"));
        assert!(text.contains("VICTORY_* switches set this session:"), "{text}");
        assert!(!text.contains("a log line"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The entry on its own: plain text, ready to go after the logs.
    #[test]
    fn the_hardware_entry_is_an_entry_of_its_own() {
        let (name, data) = hardware_entry();
        assert_eq!(name, "hardware.txt");
        let text = String::from_utf8(data).unwrap();
        assert!(text.starts_with("ReVIctory hardware and environment summary"));
        assert!(text.ends_with('\n'));
    }

    /// The in-memory entry is scrubbed by the same folder hiding as the logs:
    /// the hardware summary goes through it too.
    #[test]
    fn the_extra_entry_is_scrubbed_like_the_logs() {
        let dir = folder("extra-hide");
        let profile = r"C:\Users\Sam";
        put(&dir.join("logs/play-1.log"), b"a log\n", 0);
        let files = pick(&dir, &[], None);
        let extra = [(
            "hardware.txt".to_owned(),
            format!("at {profile}\\x\n").into_bytes(),
        )];
        let zip = write(
            &files,
            &extra,
            &dir.join("reports"),
            "t.zip",
            (0, 0),
            Some(profile),
        )
        .unwrap();
        assert_eq!(zip.1, ["play-1.log", "hardware.txt", "README.txt"]);
        let back = zip::read(&std::fs::read(zip.0).unwrap()).unwrap();
        assert_eq!(entry(&back, "hardware.txt"), b"at %USERPROFILE%\\x\n");
        assert!(String::from_utf8_lossy(entry(&back, "README.txt")).contains("%USERPROFILE%"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_user_folder_and_name_are_hidden_in_the_copies_only() {
        let profile = r"C:\Users\Sam";
        let hidden = |text: &str| {
            hide_profile(text.as_bytes(), profile).map(|v| String::from_utf8(v).unwrap())
        };
        assert_eq!(
            hidden(r"log C:\Users\Sam\AppData\Local\revictory\logs x").as_deref(),
            Some(r"log %USERPROFILE%\AppData\Local\revictory\logs x")
        );
        assert_eq!(
            hidden("at c:/users/SAM/game and C:\\\\Users\\\\Sam\\\\x").as_deref(),
            Some("at %USERPROFILE%/game and %USERPROFILE%\\\\x")
        );
        assert_eq!(
            hidden(r"\\?\D:\Users\Sam\x /mnt/c/Users/Sam").as_deref(),
            Some(r"\\?\D:\Users\%USERNAME%\x /mnt/c/Users/%USERNAME%")
        );
        // Another user whose name starts the same, and text with no folder in it, are left.
        assert_eq!(hidden(r"C:\Users\Sammy\x Sam said"), None);
        assert_eq!(hide_profile(b"anything", "C:"), None);

        // Every log in the zip, play and crash logs alike; the files on disk stay as they were.
        let dir = folder("profile");
        let title = dir.join("data").join("0123ABCD");
        let text = format!("start {profile}\\revictory\\victory.exe\n");
        let logs = [
            dir.join("logs/play-1.log"),
            title.join("crashes.log"),
            title.join("dumps/victory-1-crash.log"),
        ];
        for log in &logs {
            put(log, text.as_bytes(), 0);
        }
        let files = pick(&dir, std::slice::from_ref(&title), None);
        assert_eq!(files.len(), 3);
        let (zip, names) =
            write(&files, &[], &dir.join("reports"), "t.zip", (0, 0), Some(profile)).unwrap();
        assert_eq!(
            names,
            [
                "play-1.log",
                "0123ABCD/crashes.log",
                "0123ABCD/dumps/victory-1-crash.log",
                "README.txt"
            ]
        );
        let back = zip::read(&std::fs::read(zip).unwrap()).unwrap();
        assert_eq!(back.len(), 4);
        for (name, data) in &back[..3] {
            assert_eq!(
                data, b"start %USERPROFILE%\\revictory\\victory.exe\n",
                "{name}"
            );
        }
        assert_eq!(back[3].0, "README.txt");
        assert!(String::from_utf8_lossy(&back[3].1).contains("%USERPROFILE%"));
        for log in &logs {
            assert_eq!(std::fs::read_to_string(log).unwrap(), text);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A bug tracker's spam check flags an attached archive whose name has one of
    /// these words; the zip's name keeps clear of all of them.
    #[test]
    fn the_zips_name_has_no_word_the_spam_check_takes_for_a_tool() {
        let toolish = [
            "fix", "patch", "diag", "check", "tool", "helper", "unlock", "crack", "loader",
            "setup", "install", "launcher", "repair", "cleaner",
        ];
        let name = zip_name((2026, 12, 2, 23, 59, 58));
        assert_eq!(name, "revictory-logs-20261202-235958.zip");
        for word in toolish {
            assert!(
                !name.to_ascii_lowercase().contains(word),
                "{name} has {word}"
            );
        }
    }
}
