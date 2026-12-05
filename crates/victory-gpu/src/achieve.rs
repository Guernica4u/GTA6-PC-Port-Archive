//! The title's achievements kept on this PC.
//!
//! Offline there is no service to take them, but the title still sends each
//! one it reaches as an update for `achievements.xboxlive.com` whose token it
//! asks for (`victory-hle`'s `XUserGetTokenAndSignature` hands us the
//! request's body, [`noted_update`]). Each one reached (100 %) is kept, a
//! card says so on the picture for a few seconds with a chime, and the F1
//! menu's ACHIEVEMENTS tab lists them.
//!
//! Kept in `%LOCALAPPDATA%\revictory\achievements.txt`, a line each:
//! `<id>\t<unix seconds>`. Nothing of the title's is kept or shipped: the
//! names, what each asks and the points are the service's, so they come from
//! `achievements-list.txt` in the same folder when the player puts one there,
//! a line each: `<id>\t<points>\t<flags>\t<name>\t<about>` (`flags`: `p` the
//! one for all the others; `#` starts a note). The seven-field file the
//! `sixmoon` layer read (`<id>\t<points>\t<flags>\t<name>\t<about pt>`,
//! `<about en>`, `<about es>` after it) is read too. Without a list an
//! achievement is its number, `#<id>`, with no points.
//!
//! `VICTORY_ACHIEVEMENTS=0` turns all of it off (on by default);
//! `VICTORY_ACHIEVEMENT_SOUND=0` keeps it silent; and
//! `VICTORY_ACHIEVEMENTS_DIR` says where the file goes (tests, or a player
//! who wants it elsewhere).

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One achievement of the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Entry {
    pub(crate) id: u32,
    pub(crate) points: u32,
    pub(crate) name: String,
    /// What it asks (English; the list's other languages are not kept).
    pub(crate) about: String,
    /// The one for all the others.
    pub(crate) platinum: bool,
}

/// An achievement just reached, for the card on the picture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Toast {
    pub(crate) entry: Entry,
}

/// An achievement of an update's body.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Update {
    pub(crate) id: u32,
    /// How much of it is done, 0 to 100.
    pub(crate) percent: u32,
    /// Its name, when the title's request carries one (the service usually
    /// does not: the list file names it instead).
    pub(crate) name: Option<String>,
    /// Its points, when the title's request carries them.
    pub(crate) points: Option<u32>,
}

struct State {
    list: Vec<Entry>,
    /// Reached: id → unix seconds.
    earned: BTreeMap<u32, u64>,
    /// Reached but not shown yet.
    toasts: VecDeque<Toast>,
    /// The card shown now and since when.
    shown: Option<(Toast, Instant)>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        let list = home()
            .map(|h| h.join(LIST_FILE))
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map_or_else(Vec::new, |text| parse_list(&text));
        let mut earned = BTreeMap::new();
        let files = files();
        for file in &files {
            if let Ok(text) = std::fs::read_to_string(file) {
                join(&mut earned, parse_earned(&text));
            }
        }
        if let Some(file) = files.first() {
            tracing::info!(
                file = %shown_path(file),
                listed = list.len(),
                reached = earned.len(),
                "achievements: read"
            );
        }
        Mutex::new(State {
            list,
            earned,
            toasts: VecDeque::new(),
            shown: None,
        })
    })
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

const LIST_FILE: &str = "achievements-list.txt";
const EARNED_FILE: &str = "achievements.txt";

/// Whether achievements are kept at all (`VICTORY_ACHIEVEMENTS`, on unless
/// `0`), said once in the log when they are.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = enabled_from(std::env::var_os("VICTORY_ACHIEVEMENTS").as_deref());
        if on {
            tracing::info!("achievements: kept on this PC (VICTORY_ACHIEVEMENTS=0 turns it off)");
        }
        on
    })
}

/// [`enabled`]'s rule, apart from the environment for the test.
fn enabled_from(value: Option<&OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// `VICTORY_ACHIEVEMENTS_DIR`, else `%LOCALAPPDATA%\revictory`.
fn home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("VICTORY_ACHIEVEMENTS_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("revictory"))
}

/// Where the achievements reached are kept.
fn files() -> Vec<PathBuf> {
    home().map(|h| h.join(EARNED_FILE)).into_iter().collect()
}

/// A file's place for the log, with the player's own part of the path (their
/// name) taken out: a log shared for a bug report names no user.
pub(crate) fn shown_path(path: &Path) -> String {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    shown_path_in(path, local.as_deref(), profile.as_deref())
}

/// [`shown_path`] apart from the environment for the test.
fn shown_path_in(path: &Path, local: Option<&Path>, profile: Option<&Path>) -> String {
    for (base, label) in [(local, "%LOCALAPPDATA%"), (profile, "%USERPROFILE%")] {
        if let Some(base) = base
            && let Ok(rest) = path.strip_prefix(base)
        {
            return format!("{label}\\{}", rest.display());
        }
    }
    path.file_name().map_or_else(
        || EARNED_FILE.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The list file's lines.
pub(crate) fn parse_list(text: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let id = f.first()?.trim().parse().ok()?;
            let points = f.get(1).and_then(|p| p.trim().parse().ok()).unwrap_or(0);
            let flags = f.get(2).copied().unwrap_or("");
            let field = |n: usize| f.get(n).map_or_else(String::new, |s| s.trim().to_owned());
            // English next, or whichever language the file has; the source's
            // 7-field lines keep Portuguese at 4, English at 5, Spanish at 6.
            let english = field(5);
            let about = if !english.is_empty() {
                english
            } else {
                [field(4), field(6)]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or_default()
            };
            Some(Entry {
                id,
                points,
                name: field(3),
                about,
                platinum: flags.contains('p'),
            })
        })
        .collect();
    out.sort_by_key(|e| e.id);
    out.dedup_by_key(|e| e.id);
    out
}

/// An earned file's lines: every id once, at its earliest time.
pub(crate) fn parse_earned(text: &str) -> BTreeMap<u32, u64> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let mut f = line.split('\t');
        let Some(id) = f.next().and_then(|id| id.trim().parse().ok()) else {
            continue;
        };
        let at = f.next().and_then(|at| at.trim().parse().ok()).unwrap_or(0);
        let t = out.entry(id).or_insert(at);
        // The earlier time; 0 (not known) only when neither knows.
        if *t == 0 || (at != 0 && at < *t) {
            *t = at;
        }
    }
    out
}

/// Joins `more` into `into`: every id of either, at its earlier time.
pub(crate) fn join(into: &mut BTreeMap<u32, u64>, more: BTreeMap<u32, u64>) {
    for (id, at) in more {
        let t = into.entry(id).or_insert(at);
        // The earlier time; 0 (not known) only when neither knows.
        if *t == 0 || (at != 0 && at < *t) {
            *t = at;
        }
    }
}

/// The earned file's text.
pub(crate) fn earned_text(earned: &BTreeMap<u32, u64>) -> String {
    earned
        .iter()
        .map(|(id, at)| format!("{id}\t{at}\n"))
        .collect()
}

/// Writes `earned` into `dir`/`achievements.txt`, joined with what the file
/// already has (another copy of the game may have added one), through a
/// second file renamed over it so a crash never leaves half a file.
pub(crate) fn store(dir: &Path, earned: &BTreeMap<u32, u64>) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(EARNED_FILE);
    let mut merged = earned.clone();
    if let Ok(old) = std::fs::read_to_string(&file) {
        join(&mut merged, parse_earned(&old));
    }
    let new = file.with_extension("txt.new");
    std::fs::write(&new, earned_text(&merged))?;
    std::fs::rename(&new, &file)?;
    Ok(file)
}

/// Whether `url` is the achievements update whose body [`parse_update`] reads.
pub(crate) fn is_update_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    url.contains("achievements.xboxlive.com") && path.ends_with("/update")
}

/// The achievements of an update's body: each `{"id":"3",
/// "percentComplete":100}` of its `achievements` list, with the id and the
/// percent as text or as numbers (and the name and points too, when the
/// title's request carries them).
pub(crate) fn parse_update(body: &str) -> Vec<Update> {
    let Some(at) = body.find("\"achievements\"") else {
        return Vec::new();
    };
    let rest = &body[at..];
    let mut out = Vec::new();
    for object in rest.split('{').skip(1) {
        let object = object.split('}').next().unwrap_or("");
        let Some(id) = field_number(object, "id") else {
            continue;
        };
        let percent = field_number(object, "percentComplete")
            .unwrap_or(0)
            .min(100);
        let name = field_text(object, "name")
            .or_else(|| field_text(object, "title"))
            .filter(|n| !n.is_empty());
        let points = field_number(object, "points")
            .or_else(|| field_number(object, "gamerscore"))
            .or_else(|| field_number(object, "value"));
        out.push(Update {
            id,
            percent,
            name,
            points,
        });
    }
    out
}

/// A field's number in a flat JSON object, written as a number or as text.
fn field_number(object: &str, name: &str) -> Option<u32> {
    let key = format!("\"{name}\"");
    let after = &object[object.find(&key)? + key.len()..];
    let after = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .trim_start_matches('"');
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// A field's text in a flat JSON object, with the escapes a name can hold.
fn field_text(object: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let after = &object[object.find(&key)? + key.len()..];
    let after = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = after.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            '"' => return Some(out),
            c => out.push(c),
        }
    }
    // No closing quote: the object is cut short, so there is no field.
    None
}

/// The title asked for a token for `url` with `body`: an update of its
/// achievements is kept.
pub fn noted_update(url: &str, body: &[u8]) {
    if !enabled() {
        return;
    }
    let body = String::from_utf8_lossy(body);
    let update = is_update_url(url);
    // The title's own words in the log, once, so a build whose update lands
    // elsewhere can be found and its request read.
    if update || body.contains("\"percentComplete\"") {
        note_request_once(url, &body);
    }
    if !update {
        return;
    }
    for reached in parse_update(&body).into_iter().filter(|u| u.percent >= 100) {
        reach(&reached);
    }
}

/// Logs the body of an achievements request once (a title repeats it).
fn note_request_once(url: &str, body: &str) {
    static SEEN: Mutex<Option<String>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.as_deref() == Some(body) {
        return;
    }
    // A whole body, but never an unbounded one in a log line.
    let shown: String = body.chars().take(4096).collect();
    tracing::info!(url, body = %shown, "achievements: the title's update");
    *seen = Some(body.to_owned());
}

/// Unix seconds now.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The entry of `update` as the list has it, with the title's own name and
/// points where the list has none.
fn entry_of(list: &[Entry], update: &Update) -> Entry {
    let mut entry = list
        .iter()
        .find(|e| e.id == update.id)
        .cloned()
        .unwrap_or_else(|| Entry {
            id: update.id,
            ..Entry::default()
        });
    if entry.name.is_empty() {
        entry.name = update
            .name
            .clone()
            .unwrap_or_else(|| format!("#{}", update.id));
    }
    if entry.points == 0 {
        entry.points = update.points.unwrap_or(0);
    }
    entry
}

/// Whether this achievement completes the list: it is the list's platinum,
/// or the last one of a list that is known and all of whose others are in.
fn completes_all(list: &[Entry], earned: &BTreeMap<u32, u64>, entry: &Entry) -> bool {
    let others = list
        .iter()
        .filter(|e| !e.platinum)
        .all(|e| earned.contains_key(&e.id));
    entry.platinum
        || (!list.is_empty() && others && list.iter().all(|e| earned.contains_key(&e.id)))
}

/// Achievement `id` was reached: kept, said on the picture and heard, unless
/// it was before.
fn reach(update: &Update) {
    let (toast, all, earned) = {
        let mut s = lock();
        if s.earned.contains_key(&update.id) {
            return;
        }
        s.earned.insert(update.id, now());
        let entry = entry_of(&s.list, update);
        let all = completes_all(&s.list, &s.earned, &entry);
        let toast = Toast {
            entry: Entry {
                platinum: all,
                ..entry
            },
        };
        s.toasts.push_back(toast.clone());
        // A card waits at most a few; a queue no one reads cannot grow.
        while s.toasts.len() > 16 {
            s.toasts.pop_front();
        }
        (toast, all, earned_text(&s.earned))
    };
    tracing::info!(id = update.id, name = %toast.entry.name, points = toast.entry.points, all, "achievement unlocked");
    if let Some(dir) = home()
        && let Err(e) = store(&dir, &parse_earned(&earned))
    {
        tracing::warn!(error = %e, file = %shown_path(&dir.join(EARNED_FILE)), "achievements: not written");
    }
    chime(all);
}

/// The card shown now, if one is; a reached one waiting takes the place of an
/// expired one.
pub(crate) fn toast() -> Option<Toast> {
    if !enabled() {
        return None;
    }
    let mut s = lock();
    if let Some((toast, at)) = &s.shown {
        let seconds = if toast.entry.platinum { 12 } else { 8 };
        if at.elapsed() < Duration::from_secs(seconds) {
            return Some(toast.clone());
        }
        s.shown = None;
    }
    let next = s.toasts.pop_front()?;
    s.shown = Some((next.clone(), Instant::now()));
    Some(next)
}

/// Whether a card is on the picture now.
pub(crate) fn toast_active() -> bool {
    toast().is_some()
}

/// The list with when each was reached (`None`: not yet); without a list,
/// those reached.
pub(crate) fn all() -> Vec<(Entry, Option<u64>)> {
    if !enabled() {
        return Vec::new();
    }
    let s = lock();
    if s.list.is_empty() {
        return s
            .earned
            .iter()
            .map(|(&id, &at)| {
                (
                    Entry {
                        id,
                        name: format!("#{id}"),
                        ..Entry::default()
                    },
                    Some(at),
                )
            })
            .collect();
    }
    s.list
        .iter()
        .map(|e| (e.clone(), s.earned.get(&e.id).copied()))
        .collect()
}

/// Reached of all, and their points of all.
pub(crate) fn totals() -> (usize, usize, u32, u32) {
    let list = all();
    let got = list.iter().filter(|(_, at)| at.is_some()).count();
    let points = list
        .iter()
        .filter(|(_, at)| at.is_some())
        .map(|(e, _)| e.points)
        .sum();
    (
        got,
        list.len(),
        points,
        list.iter().map(|(e, _)| e.points).sum(),
    )
}

/// A day as `dd/mm/yyyy` from unix seconds (the day in UTC).
pub(crate) fn format_date(unix: u64) -> String {
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = (unix / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{d:02}/{m:02}/{y}")
}

/// A chime made here (no sound of the title's): two bright notes, or for all
/// of them a rising chord that rings longer. 16-bit mono WAV at 44.1 kHz,
/// played by Windows beside the game's sound.
pub(crate) fn chime_wav(platinum: bool) -> Vec<u8> {
    const RATE: u32 = 44_100;
    // (start s, frequency Hz, length s, loudness)
    let notes: &[(f32, f32, f32, f32)] = if platinum {
        &[
            (0.0, 523.25, 1.6, 0.30),
            (0.12, 659.25, 1.5, 0.28),
            (0.24, 783.99, 1.4, 0.26),
            (0.36, 1046.5, 1.3, 0.30),
            (0.36, 1318.5, 1.3, 0.14),
        ]
    } else {
        &[(0.0, 1318.5, 0.5, 0.30), (0.13, 1975.5, 0.7, 0.26)]
    };
    let end = notes.iter().map(|n| n.0 + n.2).fold(0.0, f32::max);
    let count = (end * RATE as f32) as usize;
    let mut samples = vec![0f32; count];
    for &(start, freq, len, loud) in notes {
        let first = (start * RATE as f32) as usize;
        for k in 0..((len * RATE as f32) as usize).min(count.saturating_sub(first)) {
            let t = k as f32 / RATE as f32;
            let attack = (t / 0.004).min(1.0);
            let decay = (-t * 4.5 / len).exp();
            let tone = (std::f32::consts::TAU * freq * t).sin()
                + 0.25 * (std::f32::consts::TAU * freq * 2.0 * t).sin();
            samples[first + k] += loud * attack * decay * tone;
        }
    }
    let data: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32_000.0) as i16).to_le_bytes())
        .collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// Plays the chime (`VICTORY_ACHIEVEMENT_SOUND=0`: none).
fn chime(platinum: bool) {
    if std::env::var_os("VICTORY_ACHIEVEMENT_SOUND").is_some_and(|v| v == "0") {
        return;
    }
    static NOTE: OnceLock<Vec<u8>> = OnceLock::new();
    static ALL: OnceLock<Vec<u8>> = OnceLock::new();
    let wav = if platinum {
        ALL.get_or_init(|| chime_wav(true))
    } else {
        NOTE.get_or_init(|| chime_wav(false))
    };
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u8, module: *mut core::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x1;
    const SND_NODEFAULT: u32 = 0x2;
    const SND_MEMORY: u32 = 0x4;
    // SAFETY: a whole WAV in memory that lives as long as the process (the
    // static above), played asynchronously.
    unsafe {
        PlaySoundW(
            wav.as_ptr(),
            std::ptr::null_mut(),
            SND_ASYNC | SND_NODEFAULT | SND_MEMORY,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_it_is_zero() {
        assert!(enabled_from(None));
        assert!(enabled_from(Some(OsStr::new("1"))));
        assert!(enabled_from(Some(OsStr::new(""))));
        assert!(enabled_from(Some(OsStr::new("true"))));
        assert!(!enabled_from(Some(OsStr::new("0"))));
    }

    #[test]
    fn only_the_achievements_update_is_read() {
        assert!(is_update_url(
            "https://achievements.xboxlive.com/users/xuid(1)/achievements/scid/update"
        ));
        assert!(is_update_url(
            "https://achievements.xboxlive.com/users/xuid(1)/achievements/scid/update?x=1"
        ));
        assert!(!is_update_url(
            "https://achievements.xboxlive.com/users/xuid(1)/achievements/scid"
        ));
        assert!(!is_update_url(
            "https://profile.xboxlive.com/users/me/profile/settings"
        ));
        assert!(!is_update_url(""));
    }

    #[test]
    fn an_update_names_its_achievements_as_text_or_numbers() {
        let body = r#"{"action":"progressUpdate","serviceConfigId":"00000000-0000-0000-0000-00007952987a","titleId":"2035455610","userId":"2533274790395905","achievements":[{"id":"3","percentComplete":"100"},{"id":12,"percentComplete":40}]}"#;
        assert_eq!(
            parse_update(body),
            vec![
                Update {
                    id: 3,
                    percent: 100,
                    name: None,
                    points: None
                },
                Update {
                    id: 12,
                    percent: 40,
                    name: None,
                    points: None
                },
            ]
        );
        assert!(parse_update(r#"{"action":"x"}"#).is_empty());
        assert!(parse_update("not json").is_empty());
    }

    #[test]
    fn an_update_may_carry_the_name_and_points_too() {
        let body = r#"{"achievements":[{"id":"7","percentComplete":100,"name":"First one","points":"20"}]}"#;
        assert_eq!(
            parse_update(body),
            vec![Update {
                id: 7,
                percent: 100,
                name: Some("First one".to_owned()),
                points: Some(20)
            }]
        );
        let escaped =
            r#"{"achievements":[{"id":8,"percentComplete":100,"name":"A \"quote\" and a \\"}]}"#;
        assert_eq!(
            parse_update(escaped)[0].name.as_deref(),
            Some("A \"quote\" and a \\")
        );
    }

    #[test]
    fn an_update_with_an_id_but_no_percent_counts_as_none() {
        let update = &parse_update(r#"{"achievements":[{"id":5}]}"#)[0];
        assert_eq!(update.percent, 0);
        // And the whole of it is capped at 100, so nothing reads over 100 %.
        let update = &parse_update(r#"{"achievements":[{"id":6,"percentComplete":250}]}"#)[0];
        assert_eq!(update.percent, 100);
    }

    #[test]
    fn only_the_finished_updates_are_kept() {
        let body =
            r#"{"achievements":[{"id":3,"percentComplete":100},{"id":12,"percentComplete":40}]}"#;
        let reached: Vec<u32> = parse_update(body)
            .into_iter()
            .filter(|u| u.percent >= 100)
            .map(|u| u.id)
            .collect();
        assert_eq!(reached, vec![3], "a part-done one is not an achievement");
    }

    #[test]
    fn the_list_reads_its_lines_and_falls_back_to_english() {
        let list = parse_list(
            "# notes\n2\t20\t\tSecond\tSegunda\tSecond one\t\n1\t5\tp\tFirst\t\tFirst one\tPrimera\n55\t0\tp\tAll\tTodas\tAll of them\tTodas\nnot a line\n",
        );
        assert_eq!(
            list.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![1, 2, 55]
        );
        assert_eq!(list[0].about, "First one");
        assert_eq!(list[1].about, "Second one");
        assert!(list[0].platinum && list[2].platinum);
        assert_eq!(list[1].points, 20);
        // The source's 4-field short form, and the duplicate id taken once.
        let short = parse_list("3\t10\t\tThird\tThe third one\n3\t10\t\tThird\tThe third one\n");
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].about, "The third one");
    }

    #[test]
    fn the_title_names_an_entry_the_list_does_not() {
        let update = Update {
            id: 42,
            percent: 100,
            name: None,
            points: None,
        };
        let from_title = entry_of(&[], &update);
        assert_eq!(
            (from_title.id, from_title.name.as_str(), from_title.points),
            (42, "#42", 0)
        );
        let named = Update {
            name: Some("Big one".to_owned()),
            points: Some(80),
            ..update.clone()
        };
        assert_eq!(entry_of(&[], &named).name, "Big one");
        assert_eq!(entry_of(&[], &named).points, 80);
        let list = vec![Entry {
            id: 42,
            points: 15,
            name: "Listed".to_owned(),
            ..Entry::default()
        }];
        let entry = entry_of(&list, &named);
        assert_eq!(
            (entry.name.as_str(), entry.points),
            ("Listed", 15),
            "the list names it and has the points"
        );
    }

    #[test]
    fn the_last_one_of_a_known_list_completes_it() {
        let list = vec![
            Entry {
                id: 1,
                ..Entry::default()
            },
            Entry {
                id: 2,
                ..Entry::default()
            },
        ];
        let mut earned = BTreeMap::from([(1, 1)]);
        assert!(!completes_all(&list, &earned, &list[1]));
        earned.insert(2, 2);
        assert!(
            completes_all(&list, &earned, &list[1]),
            "the last of a known list completes it"
        );
        // Without a list nothing is known to be the last one.
        assert!(!completes_all(
            &[],
            &earned,
            &Entry {
                id: 9,
                ..Entry::default()
            }
        ));
        // The list's own platinum is one of them whatever is left.
        let platinum = vec![
            Entry {
                id: 1,
                ..Entry::default()
            },
            Entry {
                id: 3,
                platinum: true,
                ..Entry::default()
            },
        ];
        assert!(completes_all(
            &platinum,
            &BTreeMap::from([(3, 3)]),
            &platinum[1]
        ));
    }

    #[test]
    fn two_copies_join_and_nothing_is_lost() {
        let mut a = parse_earned("1\t100\n3\t300\n");
        join(&mut a, parse_earned("3\t250\n7\t700\nnot a line\n"));
        assert_eq!(a, BTreeMap::from([(1, 100), (3, 250), (7, 700)]));
        assert_eq!(parse_earned(&earned_text(&a)), a);
        let mut b = BTreeMap::from([(1, 0)]);
        join(&mut b, parse_earned("1\t50\n"));
        assert_eq!(b[&1], 50, "a time known on only one side is taken");
    }

    #[test]
    fn a_corrupt_or_duplicated_earned_file_reads_what_it_can() {
        let text = "1\t500\n\nnot a line\n2\t\n\t9\n1\t100\nx\ty\n";
        assert_eq!(parse_earned(text), BTreeMap::from([(1, 100), (2, 0)]));
    }

    #[test]
    fn the_store_roundtrips_and_tolerates_a_bad_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut earned = BTreeMap::from([(1, 100), (2, 200)]);
        let file = store(dir.path(), &earned).unwrap();
        assert_eq!(
            parse_earned(&std::fs::read_to_string(&file).unwrap()),
            earned
        );
        // Another copy of the game added one: the store joins it in.
        std::fs::write(&file, "3\t300\n").unwrap();
        earned.insert(3, 300);
        store(dir.path(), &BTreeMap::from([(1, 100), (2, 200)])).unwrap();
        assert_eq!(
            parse_earned(&std::fs::read_to_string(&file).unwrap()),
            earned
        );
        // Half a file (or none) is read for what it has, never refused.
        std::fs::write(&file, "garbage\n4\t400").unwrap();
        store(dir.path(), &BTreeMap::from([(5, 500)])).unwrap();
        assert_eq!(
            parse_earned(&std::fs::read_to_string(&file).unwrap()),
            BTreeMap::from([(4, 400), (5, 500)])
        );
        assert!(
            !dir.path().join("achievements.txt.new").exists(),
            "the second file is renamed over the first, never left"
        );
    }

    #[test]
    fn an_earned_file_holds_only_ids_and_times() {
        // No path, no name, nothing of the player's: a line is `<id>\t<unix>`.
        let text = earned_text(&BTreeMap::from([(3, 1_700_000_000)]));
        assert_eq!(text, "3\t1700000000\n");
        for line in text.lines() {
            assert!(
                line.split('\t')
                    .all(|f| f.chars().all(|c| c.is_ascii_digit())),
                "{line}"
            );
        }
    }

    #[test]
    fn the_logged_place_hides_the_players_name() {
        let local = Path::new("C:\\Users\\Alice\\AppData\\Local");
        let profile = Path::new("C:\\Users\\Alice");
        let file = local.join("revictory").join("achievements.txt");
        let shown = shown_path_in(&file, Some(local), Some(profile));
        assert_eq!(shown, "%LOCALAPPDATA%\\revictory\\achievements.txt");
        assert!(!shown.contains("Alice"));
        assert_eq!(
            shown_path_in(Path::new("D:\\x\\achievements.txt"), None, None),
            "achievements.txt"
        );
    }

    #[test]
    fn a_day_reads_back_from_its_seconds() {
        assert_eq!(format_date(0), "01/01/1970");
        assert_eq!(format_date(1_700_000_000), "14/11/2023");
    }

    #[test]
    fn the_chimes_are_whole_wavs() {
        for platinum in [false, true] {
            let wav = chime_wav(platinum);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(
                u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize,
                wav.len() - 8
            );
            assert!(wav.len() > 44 + 44_100);
        }
        assert!(
            chime_wav(true).len() > chime_wav(false).len(),
            "the one for all rings longer"
        );
    }
}
