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
//! `VICTORY_ACHIEVEMENT_SOUND=0` keeps it silent;
//! `VICTORY_ACHIEVEMENT_STYLE=auto|xbox|ps5` selects the popup theme and sound
//! (default `auto`, following `VICTORY_PROMPTS`); and
//! `VICTORY_ACHIEVEMENTS_DIR` says where the file goes (tests, or a player
//! who wants it elsewhere).

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

/// Embedded Xbox-style achievement unlock chime (44.1 kHz 16-bit stereo PCM WAV).
pub(crate) const XBOX_WAV: &[u8] = include_bytes!("../assets/achieve-xbox.wav");
/// Embedded PS5-style trophy unlock chime (44.1 kHz 16-bit stereo PCM WAV).
pub(crate) const PS5_WAV: &[u8] = include_bytes!("../assets/achieve-ps5.wav");
/// Embedded Steam-style achievement unlock chime (44.1 kHz 16-bit stereo PCM WAV).
pub(crate) const STEAM_WAV: &[u8] = include_bytes!("../assets/achieve-steam.wav");

/// User-selectable notification popup & sound style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ToastStyle {
    /// Follows `VICTORY_PROMPTS` (`playstation` → PS5, otherwise Xbox).
    Auto = 0,
    /// Bottom-center animated Xbox Series X|S pill with Xbox sound.
    Xbox = 1,
    /// Top-right animated PS5 dark trophy card with PS5 sound.
    Ps5 = 2,
    /// Bottom-right animated Steam dark slate toast with Steam sound.
    Steam = 3,
}

impl ToastStyle {
    pub(crate) const ALL: [ToastStyle; 4] = [
        ToastStyle::Auto,
        ToastStyle::Xbox,
        ToastStyle::Ps5,
        ToastStyle::Steam,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            ToastStyle::Auto => "Auto",
            ToastStyle::Xbox => "Xbox",
            ToastStyle::Ps5 => "PS5",
            ToastStyle::Steam => "Steam",
        }
    }

    pub(crate) const fn key(self) -> &'static str {
        match self {
            ToastStyle::Auto => "auto",
            ToastStyle::Xbox => "xbox",
            ToastStyle::Ps5 => "ps5",
            ToastStyle::Steam => "steam",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<ToastStyle> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "default" => Some(ToastStyle::Auto),
            "xbox" | "xb" | "xboxone" | "series" => Some(ToastStyle::Xbox),
            "ps5" | "ps" | "ps4" | "playstation" | "dualsense" => Some(ToastStyle::Ps5),
            "steam" | "valve" | "pc" => Some(ToastStyle::Steam),
            _ => None,
        }
    }

    const fn from_u8(v: u8) -> ToastStyle {
        match v {
            1 => ToastStyle::Xbox,
            2 => ToastStyle::Ps5,
            3 => ToastStyle::Steam,
            _ => ToastStyle::Auto,
        }
    }
}

/// Concrete resolved notification style (never `Auto`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedStyle {
    Xbox,
    Ps5,
    Steam,
}

static TOAST_STYLE: AtomicU8 = AtomicU8::new(ToastStyle::Auto as u8);

fn toast_style_at_start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let initial = std::env::var("VICTORY_ACHIEVEMENT_STYLE")
            .ok()
            .and_then(|v| ToastStyle::parse(&v))
            .or_else(|| crate::overlay::saved("achievement_style").and_then(|v| ToastStyle::parse(&v)))
            .unwrap_or(ToastStyle::Auto);
        TOAST_STYLE.store(initial as u8, Relaxed);
    });
}

/// Currently selected popup style preference (`Auto`, `Xbox`, or `PS5`).
pub(crate) fn toast_style() -> ToastStyle {
    toast_style_at_start();
    ToastStyle::from_u8(TOAST_STYLE.load(Relaxed))
}

/// Sets the popup style preference and persists it to `overlay.txt`.
pub(crate) fn set_toast_style(style: ToastStyle) {
    toast_style_at_start();
    if TOAST_STYLE.swap(style as u8, Relaxed) != style as u8 {
        crate::overlay::save("achievement_style", style.key());
        tracing::info!(style = style.key(), "achievements: popup style changed");
    }
}

/// Resolves `style` against `VICTORY_PROMPTS` (`prompts_env`) and the live
/// physical input device (`device`).
pub(crate) fn resolve_style_with_device(
    style: ToastStyle,
    prompts_env: Option<&str>,
    device: victory_core::pad::ActiveDevice,
) -> ResolvedStyle {
    match style {
        ToastStyle::Xbox => ResolvedStyle::Xbox,
        ToastStyle::Ps5 => ResolvedStyle::Ps5,
        ToastStyle::Steam => ResolvedStyle::Steam,
        ToastStyle::Auto => match prompts_env.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("ps" | "ps4" | "ps5" | "playstation" | "dualsense" | "dualshock") => {
                ResolvedStyle::Ps5
            }
            Some("keyboard" | "kbm" | "steam") => ResolvedStyle::Steam,
            Some("xbox") => ResolvedStyle::Xbox,
            _ => match device {
                victory_core::pad::ActiveDevice::PlayStation => ResolvedStyle::Ps5,
                victory_core::pad::ActiveDevice::KeyboardMouse => ResolvedStyle::Steam,
                victory_core::pad::ActiveDevice::Xbox => ResolvedStyle::Xbox,
            },
        },
    }
}

/// Resolves `style` against `VICTORY_PROMPTS` (`prompts_env`), using the live
/// active input device when prompts are dynamic (`auto` / unset).
pub(crate) fn resolve_style(style: ToastStyle, prompts_env: Option<&str>) -> ResolvedStyle {
    resolve_style_with_device(style, prompts_env, victory_core::pad::active_device())
}

/// Concrete style currently active for new achievement notifications.
pub(crate) fn resolved_style() -> ResolvedStyle {
    let prompts = std::env::var("VICTORY_PROMPTS").ok();
    resolve_style(toast_style(), prompts.as_deref())
}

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

/// An achievement just reached, for the animated popup on the picture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Toast {
    pub(crate) entry: Entry,
    pub(crate) style: ResolvedStyle,
    /// True for in-menu test previews (allowed over the F1 drawer and never
    /// written to `achievements.txt`).
    pub(crate) preview: bool,
}

/// Active toast together with its animation progress.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActiveToast {
    pub(crate) toast: Toast,
    pub(crate) elapsed: f32,
    pub(crate) duration: f32,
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

/// Searches for `achievements-list.txt` in the achievements directory
/// (`%LOCALAPPDATA%\revictory` or `VICTORY_ACHIEVEMENTS_DIR`), beside the
/// running executable, and in the current working directory.
fn load_list() -> Vec<Entry> {
    let mut candidates = Vec::new();
    if let Some(h) = home() {
        candidates.push(h.join(LIST_FILE));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(LIST_FILE));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(LIST_FILE));
    }
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let parsed = parse_list(&text);
            if !parsed.is_empty() {
                tracing::info!(
                    file = %shown_path(&path),
                    listed = parsed.len(),
                    "achievements: loaded list"
                );
                return parsed;
            }
        }
    }
    Vec::new()
}

/// Reloads `achievements-list.txt` from disk (e.g. after the player drops a
/// list file into `%LOCALAPPDATA%\revictory\` or beside `victory.exe`).
pub(crate) fn reload_list() -> usize {
    let fresh = load_list();
    let count = fresh.len();
    lock().list = fresh;
    count
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        let list = load_list();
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
const ICONS_DIR: &str = "achievement-icons";

/// Finds the cached PNG icon for achievement `id` in the achievements directory
/// (`%LOCALAPPDATA%\revictory\achievement-icons\<id>.png`), beside the running
/// executable, or in the current working directory.
pub(crate) fn icon_path(id: u32) -> Option<PathBuf> {
    let file = format!("{id}.png");
    let mut candidates = Vec::new();
    if let Some(h) = home() {
        candidates.push(h.join(ICONS_DIR).join(&file));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(ICONS_DIR).join(&file));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(ICONS_DIR).join(&file));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Loads and decodes the cached PNG icon for achievement `id` as packed RGBA8.
pub(crate) fn load_icon_rgba(id: u32) -> Option<(u32, u32, Vec<u8>)> {
    let path = icon_path(id)?;
    let bytes = std::fs::read(&path).ok()?;
    decode_png_rgba(&bytes)
}

/// Decodes a standard 8-bit non-interlaced PNG (grayscale, RGB, indexed palette,
/// grayscale+alpha, or RGBA) into tightly packed RGBA8 pixels using `zlib-rs`.
pub(crate) fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    decode_png_rgba_max(bytes, ICON_MAX_SIDE)
}

/// The most pixels a side may have for [`decode_png_rgba`]: achievement icons
/// and the boot logo are small, and the limit keeps a damaged or hostile
/// header from asking for a huge allocation on the overlay's path.
const ICON_MAX_SIDE: u32 = 2048;

/// As [`decode_png_rgba`], for a caller whose PNGs are bigger than an icon:
/// a recorded frame is the presented picture (up to 4K a side), so the
/// ambient diff harness (`ambient::diff`) passes its own, looser limit. The
/// icon path keeps its tighter one.
pub(crate) fn decode_png_rgba_max(bytes: &[u8], max_side: u32) -> Option<(u32, u32, Vec<u8>)> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 || &bytes[..8] != SIG {
        return None;
    }

    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut have_ihdr = false;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();

    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        let next = data_end.checked_add(4)?;
        if next > bytes.len() {
            return None;
        }
        let chunk = &bytes[data_start..data_end];
        match kind {
            b"IHDR" => {
                if chunk.len() != 13 {
                    return None;
                }
                width = u32::from_be_bytes(chunk[0..4].try_into().ok()?);
                height = u32::from_be_bytes(chunk[4..8].try_into().ok()?);
                let bit_depth = chunk[8];
                color_type = chunk[9];
                let compression = chunk[10];
                let filter = chunk[11];
                let interlace = chunk[12];
                if width == 0
                    || height == 0
                    || width > max_side
                    || height > max_side
                    || bit_depth != 8
                    || compression != 0
                    || filter != 0
                    || interlace != 0
                {
                    return None;
                }
                have_ihdr = true;
            }
            b"PLTE" => {
                if !chunk.len().is_multiple_of(3) {
                    return None;
                }
                palette = chunk.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            }
            b"tRNS" => trns = chunk.to_vec(),
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
        pos = next;
    }

    if !have_ihdr || idat.is_empty() {
        return None;
    }

    let bpp: usize = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let w = width as usize;
    let h = height as usize;
    let stride = w.checked_mul(bpp)?;
    let raw_len = (stride + 1).checked_mul(h)?;

    let mut inflate = zlib_rs::Inflate::new(true, 15);
    let mut raw = vec![0u8; raw_len];
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    loop {
        let status = inflate
            .decompress(&idat[in_pos..], &mut raw[out_pos..], zlib_rs::InflateFlush::NoFlush)
            .ok()?;
        let next_in = inflate.total_in() as usize;
        let next_out = inflate.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                if next_out != raw_len {
                    return None;
                }
                break;
            }
            zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            _ => return None,
        }
    }

    let paeth = |a: u8, b: u8, c: u8| -> u8 {
        let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
        let p = a + b - c;
        let pa = (p - a).abs();
        let pb = (p - b).abs();
        let pc = (p - c).abs();
        if pa <= pb && pa <= pc {
            a as u8
        } else if pb <= pc {
            b as u8
        } else {
            c as u8
        }
    };

    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut rgba = Vec::with_capacity(w * h * 4);

    for row in 0..h {
        let base = row * (stride + 1);
        let filter_type = raw[base];
        let src = &raw[base + 1..base + 1 + stride];
        match filter_type {
            0 => cur.copy_from_slice(src),
            1 => {
                for i in 0..stride {
                    let left = if i >= bpp { cur[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(left);
                }
            }
            2 => {
                for i in 0..stride {
                    cur[i] = src[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..stride {
                    let left = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
                    let up = u16::from(prev[i]);
                    cur[i] = src[i].wrapping_add(((left + up) >> 1) as u8);
                }
            }
            4 => {
                for i in 0..stride {
                    let left = if i >= bpp { cur[i - bpp] } else { 0 };
                    let up = prev[i];
                    let up_left = if i >= bpp { prev[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(paeth(left, up, up_left));
                }
            }
            _ => return None,
        }

        match color_type {
            0 => {
                for &g in &cur {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            2 => {
                for px in cur.chunks_exact(3) {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            3 => {
                for &idx in &cur {
                    let rgb = *palette.get(idx as usize)?;
                    let a = trns.get(idx as usize).copied().unwrap_or(255);
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
                }
            }
            4 => {
                for px in cur.chunks_exact(2) {
                    rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
            6 => rgba.extend_from_slice(&cur),
            _ => return None,
        }
        std::mem::swap(&mut prev, &mut cur);
    }

    Some((width, height, rgba))
}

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
    let after = &body[at..];
    let Some(list) = after.find('[') else {
        return Vec::new();
    };
    let list = &after[list + 1..];
    // The list's own end: a field after it is not one of its achievements.
    let list = &list[..list_end(list)];
    let mut out = Vec::new();
    for object in list.split('{').skip(1) {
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

/// Where `list`'s first `]` outside a JSON string is (`list.len()`: none),
/// its escapes taken into account.
fn list_end(list: &str) -> usize {
    let mut in_string = false;
    let mut escaped = false;
    for (at, c) in list.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        } else if c == ']' {
            return at;
        }
    }
    list.len()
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
    // Keep only the bounded log preview in `SEEN` rather than up to 1 MiB.
    let shown: String = body.chars().take(4096).collect();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.as_deref() == Some(shown.as_str()) {
        return;
    }
    tracing::info!(url, body = %shown, "achievements: the title's update");
    *seen = Some(shown);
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
    let style = resolved_style();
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
            style,
            preview: false,
        };
        s.toasts.push_back(toast.clone());
        // A card waits at most a few; a queue no one reads cannot grow.
        while s.toasts.len() > 16 {
            s.toasts.pop_front();
        }
        (toast, all, s.earned.clone())
    };
    tracing::info!(id = update.id, name = %toast.entry.name, points = toast.entry.points, all, "achievement unlocked");
    if let Some(dir) = home()
        && let Err(e) = store(&dir, &earned)
    {
        tracing::warn!(error = %e, file = %shown_path(&dir.join(EARNED_FILE)), "achievements: not written");
    }
    chime(style);
}

impl State {
    /// Total duration the animated popup for `toast` stays up.
    fn duration(toast: &Toast) -> Duration {
        match (toast.style, toast.entry.platinum) {
            (ResolvedStyle::Xbox, false) => Duration::from_millis(6_500),
            (ResolvedStyle::Xbox, true) => Duration::from_millis(9_000),
            (ResolvedStyle::Ps5, false) => Duration::from_millis(6_000),
            (ResolvedStyle::Ps5, true) => Duration::from_millis(8_500),
            (ResolvedStyle::Steam, false) => Duration::from_millis(5_500),
            (ResolvedStyle::Steam, true) => Duration::from_millis(8_000),
        }
    }

    /// The card on the picture now and its elapsed time, if its time is not up.
    fn shown_now(&self) -> Option<(&Toast, Duration)> {
        let (toast, at) = self.shown.as_ref()?;
        let elapsed = at.elapsed();
        if elapsed < Self::duration(toast) {
            Some((toast, elapsed))
        } else {
            None
        }
    }

    /// The card to draw now: the one shown while it lasts, else the next one
    /// waiting. This takes nothing and starts no time: the panel asks every
    /// frame, also while the menu or the picker is open and drawing is
    /// suppressed, and only [`State::take_frame`] when a card is really drawn
    /// may start its countdown.
    fn active(&self) -> Option<&Toast> {
        self.shown_now().map(|(t, _)| t).or_else(|| self.toasts.front())
    }

    /// The card to draw now, taking the next waiting one and starting its
    /// time; only when it is drawn.
    fn take_frame(&mut self) -> Option<ActiveToast> {
        if let Some((toast, elapsed)) = self.shown_now() {
            return Some(ActiveToast {
                duration: Self::duration(toast).as_secs_f32(),
                elapsed: elapsed.as_secs_f32(),
                toast: toast.clone(),
            });
        }
        let next = self.toasts.pop_front()?;
        let duration = Self::duration(&next).as_secs_f32();
        self.shown = Some((next.clone(), Instant::now()));
        Some(ActiveToast {
            toast: next,
            elapsed: 0.0,
            duration,
        })
    }

    /// Queues or immediately displays a test preview toast without modifying `earned`.
    fn queue_preview(&mut self, style: ResolvedStyle) {
        let entry = self
            .list
            .iter()
            .find(|e| !e.name.is_empty() && !e.platinum)
            .cloned()
            .unwrap_or_else(|| match style {
                ResolvedStyle::Xbox => Entry {
                    id: 0,
                    points: 20,
                    name: "Sound the Alarm!".to_owned(),
                    about: "Sample Xbox achievement notification preview.".to_owned(),
                    platinum: false,
                },
                ResolvedStyle::Ps5 => Entry {
                    id: 0,
                    points: 15,
                    name: "1 down, lots more to go!".to_owned(),
                    about: "Sample PS5 trophy notification preview.".to_owned(),
                    platinum: false,
                },
                ResolvedStyle::Steam => Entry {
                    id: 0,
                    points: 20,
                    name: "Someone Set Up Us The Bomb".to_owned(),
                    about: "Sample Steam achievement notification preview.".to_owned(),
                    platinum: false,
                },
            });
        let toast = Toast {
            entry,
            style,
            preview: true,
        };
        // Replace an already-running preview immediately so clicking Test Xbox / Test PS5
        // gives instant visual + audio feedback.
        let showing_real = self.shown_now().is_some_and(|(t, _)| !t.preview);
        if showing_real {
            self.toasts.push_front(toast);
        } else {
            self.shown = Some((toast, Instant::now()));
        }
    }
}

/// The card drawn now with its animation elapsed/total duration: the one shown
/// while it lasts, else the next waiting one, whose time starts now. Only
/// called when it is drawn; [`toast_active`] is the question "is a card on the
/// picture", which takes nothing.
pub(crate) fn toast_frame() -> Option<ActiveToast> {
    if !enabled() {
        return None;
    }
    lock().take_frame()
}

/// Triggers an in-menu animated notification preview + sound without saving to
/// `achievements.txt`. Pass `None` to use the currently selected style.
pub(crate) fn trigger_preview(style: Option<ToastStyle>) {
    if !enabled() {
        return;
    }
    let prompts = std::env::var("VICTORY_PROMPTS").ok();
    let resolved = resolve_style(style.unwrap_or_else(toast_style), prompts.as_deref());
    lock().queue_preview(resolved);
    chime(resolved);
}

/// Whether the currently active or queued toast is a menu preview (allowed to
/// draw over the F1 drawer so the player can see it right away).
pub(crate) fn toast_is_preview() -> bool {
    if !enabled() {
        return false;
    }
    lock().active().is_some_and(|toast| toast.preview)
}

/// The ID of the card drawn now, without taking it or starting its time: the
/// panel draws again when it changes, so a reached one back to back with the
/// one shown takes its place at once.
pub(crate) fn active_toast_id() -> Option<u32> {
    if !enabled() {
        return None;
    }
    lock().active().map(|toast| toast.entry.id)
}

/// Whether a card is on the picture now, or one is waiting for it; a peek,
/// taking nothing and starting no time.
pub(crate) fn toast_active() -> bool {
    active_toast_id().is_some()
}

/// The list with when each was reached (`None`: not yet); without a list,
/// those reached. A list file that is only part of the title's still shows
/// the reached ones it does not name.
pub(crate) fn all() -> Vec<(Entry, Option<u64>)> {
    if !enabled() {
        return Vec::new();
    }
    visible(&lock())
}

/// [`all`]'s list for a state.
fn visible(s: &State) -> Vec<(Entry, Option<u64>)> {
    let mut out: Vec<(Entry, Option<u64>)> = s
        .list
        .iter()
        .map(|e| (e.clone(), s.earned.get(&e.id).copied()))
        .collect();
    for (&id, &at) in &s.earned {
        if !s.list.iter().any(|e| e.id == id) {
            out.push((
                Entry {
                    id,
                    name: format!("#{id}"),
                    ..Entry::default()
                },
                Some(at),
            ));
        }
    }
    out.sort_by_key(|(e, _)| e.id);
    out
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

/// A synthesized fallback chime (kept for test coverage; runtime playback uses
/// the embedded Xbox and PS5 WAV clips [`XBOX_WAV`] and [`PS5_WAV`]).
#[cfg(test)]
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

/// Plays the notification sound for `style` (`VICTORY_ACHIEVEMENT_SOUND=0`: silent).
fn chime(style: ResolvedStyle) {
    if std::env::var_os("VICTORY_ACHIEVEMENT_SOUND").is_some_and(|v| v == "0") {
        return;
    }
    let wav: &'static [u8] = match style {
        ResolvedStyle::Xbox => XBOX_WAV,
        ResolvedStyle::Ps5 => PS5_WAV,
        ResolvedStyle::Steam => STEAM_WAV,
    };
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u8, module: *mut core::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x1;
    const SND_NODEFAULT: u32 = 0x2;
    const SND_MEMORY: u32 = 0x4;
    // SAFETY: `wav` is an embedded `'static` PCM WAV slice that lives for the
    // entire process, played asynchronously.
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
    fn an_update_ends_with_its_own_list() {
        // Whatever the body has after the achievements list is not one of
        // them (this read on past the list's end before).
        let body = r#"{"achievements":[{"id":3,"percentComplete":100}],"other":[{"id":9,"percentComplete":100}]}"#;
        assert_eq!(
            parse_update(body).iter().map(|u| u.id).collect::<Vec<_>>(),
            vec![3]
        );
        // A bracket inside a name does not end the list early.
        let body = r#"{"achievements":[{"id":4,"percentComplete":100,"name":"a ] name"},{"id":5,"percentComplete":100}]}"#;
        assert_eq!(
            parse_update(body).iter().map(|u| u.id).collect::<Vec<_>>(),
            vec![4, 5]
        );
    }

    #[test]
    fn a_reached_one_waits_behind_the_menu_and_does_not_expire() {
        let mut s = State {
            list: Vec::new(),
            earned: BTreeMap::new(),
            toasts: VecDeque::new(),
            shown: None,
        };
        s.toasts.push_back(Toast {
            entry: Entry {
                id: 5,
                name: "Waiting".to_owned(),
                ..Entry::default()
            },
            style: ResolvedStyle::Xbox,
            preview: false,
        });
        // The panel asks "on the picture?" every frame, also while the menu
        // or the picker is open and nothing is drawn: the card waits and its
        // time does not start.
        for _ in 0..10_000 {
            assert!(s.active().is_some());
        }
        assert!(s.shown.is_none(), "a peek starts no time");
        assert_eq!(s.toasts.len(), 1, "and takes nothing");
        assert_eq!(s.take_frame().map(|t| t.toast.entry.id), Some(5));
        assert!(s.shown.is_some(), "drawn at last, its time starts");
    }

    #[test]
    fn a_card_back_to_back_takes_the_place_of_an_expired_one_at_once() {
        let first = Toast {
            entry: Entry {
                id: 1,
                name: "First".to_owned(),
                ..Entry::default()
            },
            style: ResolvedStyle::Xbox,
            preview: false,
        };
        let second = Toast {
            entry: Entry {
                id: 2,
                name: "Second".to_owned(),
                ..Entry::default()
            },
            style: ResolvedStyle::Ps5,
            preview: false,
        };
        let mut s = State {
            list: Vec::new(),
            earned: BTreeMap::new(),
            toasts: VecDeque::from([second]),
            shown: Some((first, Instant::now() - Duration::from_secs(9))),
        };
        // The drawn one is the second as soon as the first runs out:
        // the panel records that ID, so it draws again at once instead of
        // waiting for the numbers to change.
        assert_eq!(s.active().map(|t| t.entry.id), Some(2));
        assert_eq!(s.take_frame().map(|t| t.toast.entry.id), Some(2));
        assert_eq!(s.active().map(|t| t.entry.id), Some(2));
        assert_eq!(s.toasts.len(), 0);
    }

    #[test]
    fn a_partial_list_still_shows_the_reached_ones_it_does_not_name() {
        let s = State {
            list: vec![
                Entry {
                    id: 1,
                    name: "Listed one".to_owned(),
                    ..Entry::default()
                },
                Entry {
                    id: 2,
                    name: "Not reached".to_owned(),
                    ..Entry::default()
                },
            ],
            earned: BTreeMap::from([(1, 100), (3, 300)]),
            toasts: VecDeque::new(),
            shown: None,
        };
        let list = visible(&s);
        assert_eq!(
            list.iter().map(|(e, _)| e.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(list[0].0.name, "Listed one");
        assert_eq!(list[1].1, None, "not reached yet");
        assert_eq!(list[2].0.name, "#3");
        assert_eq!(list[2].1, Some(300), "reached, though the list is partial");
        // Without a list at all it is just the reached ones, as before.
        let none = visible(&State {
            list: Vec::new(),
            earned: BTreeMap::from([(7, 700)]),
            toasts: VecDeque::new(),
            shown: None,
        });
        assert_eq!(
            none,
            vec![(
                Entry {
                    id: 7,
                    name: "#7".to_owned(),
                    ..Entry::default()
                },
                Some(700)
            )]
        );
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

    #[test]
    fn embedded_console_sounds_are_valid_pcm_wavs() {
        for (name, wav) in [("xbox", XBOX_WAV), ("ps5", PS5_WAV), ("steam", STEAM_WAV)] {
            assert!(wav.len() > 44, "{name}: too short");
            assert_eq!(&wav[0..4], b"RIFF", "{name}: missing RIFF");
            assert_eq!(&wav[8..16], b"WAVEfmt ", "{name}: missing WAVEfmt");
            let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
            assert_eq!(riff_len, wav.len() - 8, "{name}: RIFF length mismatch");
            let audio_fmt = u16::from_le_bytes(wav[20..22].try_into().unwrap());
            assert_eq!(audio_fmt, 1, "{name}: expected PCM format");
            let sample_rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
            assert_eq!(sample_rate, 44_100, "{name}: expected 44.1 kHz");
        }
    }

    #[test]
    fn toast_style_parses_and_resolves_against_prompts() {
        assert_eq!(ToastStyle::parse("auto"), Some(ToastStyle::Auto));
        assert_eq!(ToastStyle::parse("XBOX"), Some(ToastStyle::Xbox));
        assert_eq!(ToastStyle::parse("ps5"), Some(ToastStyle::Ps5));
        assert_eq!(ToastStyle::parse("playstation"), Some(ToastStyle::Ps5));
        assert_eq!(ToastStyle::parse("steam"), Some(ToastStyle::Steam));
        assert_eq!(ToastStyle::parse("unknown"), None);

        assert_eq!(
            resolve_style_with_device(ToastStyle::Auto, None, victory_core::pad::ActiveDevice::Xbox),
            ResolvedStyle::Xbox
        );
        assert_eq!(
            resolve_style_with_device(
                ToastStyle::Auto,
                None,
                victory_core::pad::ActiveDevice::PlayStation
            ),
            ResolvedStyle::Ps5
        );
        assert_eq!(
            resolve_style_with_device(
                ToastStyle::Auto,
                None,
                victory_core::pad::ActiveDevice::KeyboardMouse
            ),
            ResolvedStyle::Steam
        );
        assert_eq!(
            resolve_style_with_device(
                ToastStyle::Auto,
                Some("auto"),
                victory_core::pad::ActiveDevice::PlayStation
            ),
            ResolvedStyle::Ps5
        );
        assert_eq!(
            resolve_style_with_device(
                ToastStyle::Auto,
                Some("xbox"),
                victory_core::pad::ActiveDevice::PlayStation
            ),
            ResolvedStyle::Xbox
        );
        assert_eq!(
            resolve_style_with_device(
                ToastStyle::Auto,
                Some("playstation"),
                victory_core::pad::ActiveDevice::Xbox
            ),
            ResolvedStyle::Ps5
        );
        assert_eq!(
            resolve_style_with_device(
                ToastStyle::Auto,
                Some("keyboard"),
                victory_core::pad::ActiveDevice::Xbox
            ),
            ResolvedStyle::Steam
        );
        assert_eq!(resolve_style(ToastStyle::Xbox, Some("playstation")), ResolvedStyle::Xbox);
        assert_eq!(resolve_style(ToastStyle::Ps5, Some("xbox")), ResolvedStyle::Ps5);
        assert_eq!(resolve_style(ToastStyle::Steam, Some("playstation")), ResolvedStyle::Steam);
    }

    #[test]
    fn preview_toast_does_not_touch_earned() {
        let mut s = State {
            list: Vec::new(),
            earned: BTreeMap::new(),
            toasts: VecDeque::new(),
            shown: None,
        };
        s.queue_preview(ResolvedStyle::Xbox);
        assert!(s.earned.is_empty());
        assert!(s.active().is_some_and(|t| t.preview && t.style == ResolvedStyle::Xbox));
        s.queue_preview(ResolvedStyle::Ps5);
        assert!(s.earned.is_empty());
        let active = s.take_frame().expect("preview toast should be active");
        assert!(active.toast.preview);
        assert_eq!(active.toast.style, ResolvedStyle::Ps5);
        assert!(active.duration >= 5.0);
    }

    #[test]
    fn decodes_filtered_rgb_png_to_rgba() {
        // 2x2 RGB PNG:
        // Row 0 (filter=0 None): (10, 20, 30), (40, 50, 60)
        // Row 1 (filter=1 Sub):  (100, 110, 120), (150, 170, 190) -> stored as (100,110,120), (50,60,70)
        let raw = [
            0u8, 10, 20, 30, 40, 50, 60,
            1u8, 100, 110, 120, 50, 60, 70,
        ];
        let mut def = zlib_rs::Deflate::new(6, true, 15);
        let mut idat = vec![0u8; 128];
        let status = def.compress(&raw, &mut idat, zlib_rs::DeflateFlush::Finish).unwrap();
        assert_eq!(status, zlib_rs::Status::StreamEnd);
        idat.truncate(def.total_out() as usize);

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let push_chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&0u32.to_be_bytes()); // CRC unused by decoder
        };
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&2u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&2u32.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 2; // RGB
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &idat);
        push_chunk(&mut png, b"IEND", &[]);

        let (w, h, rgba) = decode_png_rgba(&png).expect("valid PNG should decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            vec![
                10, 20, 30, 255, 40, 50, 60, 255,
                100, 110, 120, 255, 150, 170, 190, 255,
            ]
        );
        assert!(decode_png_rgba(b"not a png").is_none());
    }
}
