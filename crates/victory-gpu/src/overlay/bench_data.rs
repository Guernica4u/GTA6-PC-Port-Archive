//! What the F1 menu's Benchmark page lists and shows: the bench routes
//! (`VICTORY_BENCH`) that can be started, the last run's scorecard, and the
//! exact command that repeats a route.
//!
//! The title starts a benchmark route only when it launches (`VICTORY_BENCH`
//! is read once by `victory_hle::bench`'s `start`), so a route picked while the
//! game is running cannot start mid-session. The page therefore offers "run on
//! next launch": the pick is kept in `overlay.txt` (`bench_next`) and read by
//! `victory_hle::bench` at the next start, and the command for an immediate run
//! through `scripts\bench.ps1` is shown beside it.
//!
//! Everything here is plain file and text handling, so the F1 page stays a
//! drawing loop and the rules can be tested without a game.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The routes `victory_hle::bench`'s `load_bench_config` knows by name.
pub(crate) const BUILTIN_ROUTES: [(&str, &str, &str); 2] = [
    (
        "builtin:smoke",
        "Smoke",
        "Short scripted route: one measured spot, then a clean exit.",
    ),
    (
        "builtin:cruise",
        "Cruise",
        "Streaming/driving route: locks time and weather, then idles and cruises through the saved spots.",
    ),
];

/// The `overlay.txt` key the page saves the next launch's route under; read at
/// startup by `victory_hle::bench`.
pub(crate) const NEXT_LAUNCH_KEY: &str = "bench_next";

/// The folders the page reads: extra `.toml` routes, the bookmark file, and
/// the logs/scorecards the bench writes (`bench.ps1 -Report`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BenchPaths {
    pub(crate) routes: PathBuf,
    pub(crate) bookmarks: PathBuf,
    pub(crate) logs: PathBuf,
}

impl BenchPaths {
    /// `%LOCALAPPDATA%\revictory\...`, the folders the rest of the layer uses.
    pub(crate) fn from_local_app_data(local: Option<&Path>) -> Option<Self> {
        let local = local?;
        let base = local.join("revictory");
        Some(Self {
            routes: base.join("bench"),
            bookmarks: base.join("bench_bookmarks.toml"),
            logs: base.join("logs"),
        })
    }

    /// [`Self::from_local_app_data`] on this machine (`LOCALAPPDATA`).
    pub(crate) fn current() -> Option<Self> {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        Self::from_local_app_data(local.as_deref())
    }
}

/// One route the page can pick: a built-in name or a `.toml` file's path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    /// What `VICTORY_BENCH` takes: `builtin:*` or a path.
    pub(crate) spec: String,
    /// The row's name.
    pub(crate) label: String,
    /// One line about where it comes from.
    pub(crate) about: String,
}

/// The routes the page lists, in a stable order: the built-ins, the saved
/// bookmarks (when the file exists), then every `.toml` in `routes` by name.
pub(crate) fn routes(routes_dir: Option<&Path>, bookmarks: Option<&Path>) -> Vec<Route> {
    let mut out: Vec<Route> = BUILTIN_ROUTES
        .iter()
        .map(|(spec, label, about)| Route {
            spec: (*spec).to_owned(),
            label: (*label).to_owned(),
            about: (*about).to_owned(),
        })
        .collect();
    if let Some(bookmarks) = bookmarks.filter(|path| path.is_file()) {
        out.push(Route {
            spec: bookmarks.display().to_string(),
            label: "Saved bookmarks".to_owned(),
            about: format!(
                "{} (F9 spots from bench.ps1 -Bookmark)",
                bookmarks.display()
            ),
        });
    }
    let mut files: Vec<(String, Route)> = Vec::new();
    if let Some(dir) = routes_dir
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_toml = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
            if !is_toml {
                continue;
            }
            let label = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            files.push((
                label.to_ascii_lowercase(),
                Route {
                    spec: path.display().to_string(),
                    label,
                    about: format!("TOML route in {}", dir.display()),
                },
            ));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    out.extend(files.into_iter().map(|(_, route)| route));
    out
}

/// [`routes`] over this machine's folders.
pub(crate) fn routes_now() -> Vec<Route> {
    let paths = BenchPaths::current();
    routes(
        paths.as_ref().map(|p| p.routes.as_path()),
        paths.as_ref().map(|p| p.bookmarks.as_path()),
    )
}

/// One measured spot of a run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SpotScore {
    pub(crate) spot: String,
    /// Average frames a second over the spot.
    pub(crate) avg_fps: Option<f64>,
    /// The spot's frame-time p95 (ms).
    pub(crate) p95_ms: Option<f64>,
}

/// `bench.ps1 -Report`'s `.scorecard.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Scorecard {
    pub(crate) generated: Option<String>,
    /// The log the scorecard was made from.
    pub(crate) log: Option<String>,
    pub(crate) gpu: Option<String>,
    pub(crate) spots: Vec<SpotScore>,
}

impl Scorecard {
    /// The mean of the spots' average fps, unrounded.
    pub(crate) fn mean_fps(&self) -> Option<f64> {
        mean(self.spots.iter().filter_map(|spot| spot.avg_fps))
    }

    /// The mean of the spots' frame-time p95 (ms), unrounded.
    pub(crate) fn mean_p95_ms(&self) -> Option<f64> {
        mean(self.spots.iter().filter_map(|spot| spot.p95_ms))
    }
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut count = 0_u32;
    let mut sum = 0.0;
    for value in values {
        count += 1;
        sum += value;
    }
    (count > 0).then(|| sum / f64::from(count))
}

/// What a run's log says about the run itself (`victory_hle::bench`'s markers).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LogRun {
    /// The route reached `BENCH_COMPLETE`.
    pub(crate) completed: bool,
    /// `BENCH_ERROR` was logged (the route or its config failed).
    pub(crate) error: bool,
    /// The last `BENCH_ROUTE_STATUS ... status=...`, when the build logs one
    /// (`ok`, `stopped`, `setup_timeout`, `failed_after_setup`).
    pub(crate) route_status: Option<String>,
    /// The spots `BENCH_SPOT_END` reported, in order.
    pub(crate) spots: Vec<SpotScore>,
}

impl LogRun {
    /// A run is clean when it completed, logged no error, and the route status
    /// (when present) is `ok`.
    pub(crate) fn clean(&self) -> bool {
        self.completed
            && !self.error
            && self
                .route_status
                .as_deref()
                .is_none_or(|status| status == "ok")
    }

    /// The mean of the spots' average fps, unrounded.
    pub(crate) fn mean_fps(&self) -> Option<f64> {
        mean(self.spots.iter().filter_map(|spot| spot.avg_fps))
    }
}

/// The newest scorecard and log the bench left in the runs folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LastRun {
    pub(crate) scorecard_path: Option<PathBuf>,
    pub(crate) log_path: Option<PathBuf>,
    pub(crate) scorecard: Option<Scorecard>,
    pub(crate) log: Option<LogRun>,
}

impl LastRun {
    /// A one-line description of the scorecard's numbers.
    pub(crate) fn scorecard_summary(&self) -> Option<String> {
        let scorecard = self.scorecard.as_ref()?;
        let spots = scorecard.spots.len();
        if spots == 0 {
            return Some("scorecard has no spots".to_owned());
        }
        let fps = scorecard
            .mean_fps()
            .map_or_else(|| "-".to_owned(), |fps| format!("{fps:.1} fps"));
        let p95 = scorecard
            .mean_p95_ms()
            .map_or_else(|| "-".to_owned(), |ms| format!("{ms:.1} ms p95"));
        Some(format!("{spots} spot(s) · {fps} · {p95}"))
    }

    /// What the run's log says: completion, the route's honest outcome, and the
    /// mean fps of its spots (when the log's markers carry it).
    pub(crate) fn log_summary(&self) -> Option<String> {
        let log = self.log.as_ref()?;
        let status = log
            .route_status
            .as_deref()
            .unwrap_or("no route status logged");
        let completion = if log.completed {
            "BENCH_COMPLETE"
        } else {
            "did not finish"
        };
        let fps = log
            .mean_fps()
            .map_or_else(String::new, |fps| format!(" · {fps:.1} fps"));
        Some(format!("{completion} · route status {status}{fps}"))
    }
}

/// Reads the newest `.scorecard.json` in `folder`, and the log it was made from
/// (or the newest `play-*.log` when there is no scorecard).
pub(crate) fn latest_run(folder: &Path) -> Option<LastRun> {
    let mut last = LastRun::default();
    if let Some(path) = newest(folder, |name| name.ends_with(".scorecard.json")) {
        last.scorecard = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse_scorecard(&text).ok());
        if last.scorecard.is_some() {
            last.scorecard_path = Some(path);
        }
    }
    // The scorecard names its own log; otherwise the newest bench log stands in.
    let named_log = last
        .scorecard
        .as_ref()
        .and_then(|scorecard| scorecard.log.as_deref())
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    let log_path = named_log.or_else(|| {
        newest(folder, |name| {
            name.starts_with("play-") && name.ends_with(".log")
        })
    });
    if let Some(path) = log_path
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        last.log = Some(parse_log_run(&text));
        last.log_path = Some(path);
    }
    (last.scorecard.is_some() || last.log.is_some()).then_some(last)
}

/// The newest regular file in `folder` whose name passes `keep`.
fn newest(folder: &Path, keep: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !keep(name) || !path.is_file() {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if best.as_ref().is_none_or(|(at, _)| modified > *at) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, path)| path)
}

/// [`latest_run`] over this machine's logs folder.
pub(crate) fn latest_run_now() -> Option<LastRun> {
    latest_run(&BenchPaths::current()?.logs)
}

/// The command that runs `spec` now through the repository's bench script,
/// followed by the scorecard write the page reads afterwards. The title's path
/// is the one thing the page cannot know, hence the placeholder.
pub(crate) fn bench_command(spec: &str) -> String {
    format!(r#"& .\scripts\bench.ps1 -Exe "<path to your title.exe>" -Config "{spec}" -Report"#)
}

/// What this session's own `VICTORY_BENCH` says, for the page's honesty row.
pub(crate) fn session_route_line(env: Option<&str>) -> String {
    let spec = env.map(str::trim).filter(|spec| !spec.is_empty());
    match spec {
        Some(spec) => format!(
            "This session was started with VICTORY_BENCH={spec}. A route starts with the title, so it \
             cannot start mid-session; pick one for the next launch below."
        ),
        None => "This session has no VICTORY_BENCH route. Pick one below and it runs on the next launch.".to_owned(),
    }
}

/// What the saved `bench_next` pick will do at the next start.
pub(crate) fn next_launch_line(next: Option<&str>) -> String {
    match next.map(str::trim).filter(|next| !next.is_empty()) {
        Some(spec) => format!("Next launch: {spec} (saved in overlay.txt as {NEXT_LAUNCH_KEY})"),
        None => "No route is waiting for the next launch.".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Scorecard JSON: a small parser for the shape bench.ps1 writes, so the page
// needs no JSON dependency. Every value not needed here is still parsed (and
// then skipped), so one unexpected field cannot desynchronize the rest.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(value) => Some(*value),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(values) => Some(values),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            at: 0,
        }
    }

    fn parse(mut self) -> Result<Json, String> {
        let value = self.value()?;
        self.whitespace();
        if self.at != self.bytes.len() {
            return Err(format!("trailing text at byte {}", self.at));
        }
        Ok(value)
    }

    fn whitespace(&mut self) {
        while self
            .bytes
            .get(self.at)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.whitespace();
        match self.bytes.get(self.at).copied() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::String),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.number(),
            Some(byte) => Err(format!("unexpected byte {:?} at {}", byte as char, self.at)),
            None => Err("unexpected end of JSON".to_owned()),
        }
    }

    fn literal(&mut self, text: &str, value: Json) -> Result<Json, String> {
        if self.bytes[self.at..].starts_with(text.as_bytes()) {
            self.at += text.len();
            Ok(value)
        } else {
            Err(format!("expected {text} at {}", self.at))
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.at += 1; // {
        let mut fields = Vec::new();
        loop {
            self.whitespace();
            match self.bytes.get(self.at).copied() {
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Object(fields));
                }
                Some(b',') => {
                    self.at += 1;
                    continue;
                }
                Some(b'"') => {
                    let name = self.string()?;
                    self.whitespace();
                    if self.bytes.get(self.at) != Some(&b':') {
                        return Err(format!("expected ':' at {}", self.at));
                    }
                    self.at += 1;
                    let value = self.value()?;
                    fields.push((name, value));
                }
                Some(byte) => {
                    return Err(format!(
                        "unexpected byte {:?} in object at {}",
                        byte as char, self.at
                    ));
                }
                None => return Err("unterminated object".to_owned()),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.at += 1; // [
        let mut values = Vec::new();
        loop {
            self.whitespace();
            match self.bytes.get(self.at).copied() {
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Array(values));
                }
                Some(b',') => {
                    self.at += 1;
                    continue;
                }
                Some(_) => values.push(self.value()?),
                None => return Err("unterminated array".to_owned()),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1; // "
        let mut out = String::new();
        loop {
            let Some(byte) = self.bytes.get(self.at).copied() else {
                return Err("unterminated string".to_owned());
            };
            self.at += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(escape) = self.bytes.get(self.at).copied() else {
                        return Err("unterminated escape".to_owned());
                    };
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        other => {
                            return Err(format!(
                                "unknown escape \\{} at {}",
                                other as char, self.at
                            ));
                        }
                    }
                }
                _ => {
                    // The input is UTF-8; push the whole character the byte starts.
                    let start = self.at - 1;
                    let width = utf8_width(byte).max(1);
                    let end = (start + width).min(self.bytes.len());
                    let text = std::str::from_utf8(&self.bytes[start..end])
                        .map_err(|error| format!("bad UTF-8 in string: {error}"))?;
                    out.push_str(text);
                    self.at = end;
                }
            }
        }
    }

    /// The four hex digits after `\u`, including a surrogate pair.
    fn unicode_escape(&mut self) -> Result<char, String> {
        let first = self.hex4()?;
        if (0xD800..=0xDBFF).contains(&first) {
            // A high surrogate: the low one must follow as `\uXXXX`.
            if self.bytes.get(self.at..self.at + 2) != Some(&b"\\u"[..]) {
                return Err("unpaired high surrogate".to_owned());
            }
            self.at += 2;
            let second = self.hex4()?;
            let code = 0x1_0000 + ((first - 0xD800) << 10) + (second.wrapping_sub(0xDC00) & 0x3FF);
            return char::from_u32(code)
                .ok_or_else(|| format!("invalid surrogate pair {first:04x} {second:04x}"));
        }
        char::from_u32(first).ok_or_else(|| format!("invalid \\u{first:04x}"))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let Some(digits) = self.bytes.get(self.at..self.at + 4) else {
            return Err("short \\u escape".to_owned());
        };
        let text = std::str::from_utf8(digits).map_err(|error| error.to_string())?;
        let value =
            u32::from_str_radix(text, 16).map_err(|_| format!("bad \\u escape {text:?}"))?;
        self.at += 4;
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.at;
        while self.bytes.get(self.at).is_some_and(|byte| {
            byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E')
        }) {
            self.at += 1;
        }
        let text =
            std::str::from_utf8(&self.bytes[start..self.at]).map_err(|error| error.to_string())?;
        text.parse::<f64>()
            .map(Json::Number)
            .map_err(|_| format!("bad number {text:?} at {start}"))
    }
}

fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// Parses a bench scorecard JSON. `avg_fps` is what `bench.ps1` writes today;
/// `fps.avg` is the fallback an older scorecard carries.
pub(crate) fn parse_scorecard(text: &str) -> Result<Scorecard, String> {
    let json = JsonParser::new(text).parse()?;
    let mut scorecard = Scorecard {
        generated: json
            .get("generated")
            .and_then(Json::as_str)
            .map(str::to_owned),
        log: json.get("log").and_then(Json::as_str).map(str::to_owned),
        gpu: json.get("gpu").and_then(Json::as_str).map(str::to_owned),
        spots: Vec::new(),
    };
    let spots = json
        .get("spots")
        .and_then(Json::as_array)
        .unwrap_or_default();
    for spot in spots {
        let avg_fps = spot.get("avg_fps").and_then(Json::as_f64).or_else(|| {
            spot.get("fps")
                .and_then(|fps| fps.get("avg"))
                .and_then(Json::as_f64)
        });
        let p95_ms = spot
            .get("frame_ms")
            .and_then(|frame| frame.get("p95"))
            .and_then(Json::as_f64);
        scorecard.spots.push(SpotScore {
            spot: spot
                .get("spot")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            avg_fps,
            p95_ms,
        });
    }
    Ok(scorecard)
}

// ---------------------------------------------------------------------------
// The bench log: `BENCH_SPOT_END`, `BENCH_COMPLETE`, `BENCH_ERROR` and the
// route's honest `BENCH_ROUTE_STATUS` (when the build logs one).
// ---------------------------------------------------------------------------

/// Parses a bench log's markers. Plain text, one marker per line, so a line
/// that cannot be read is simply skipped.
pub(crate) fn parse_log_run(text: &str) -> LogRun {
    let mut run = LogRun::default();
    for line in text.lines() {
        if line.contains("BENCH_COMPLETE") {
            run.completed = true;
        }
        if line.contains("BENCH_ERROR") {
            run.error = true;
        }
        if line.contains("BENCH_ROUTE_STATUS")
            && let Some(status) = field(line, "status")
        {
            run.route_status = Some(status.to_owned());
        }
        if line.contains("BENCH_SPOT_END") {
            run.spots.push(SpotScore {
                spot: field(line, "spot").unwrap_or_default().to_owned(),
                avg_fps: field(line, "avg_fps").and_then(|value| value.parse().ok()),
                p95_ms: field(line, "p95_ms").and_then(|value| value.parse().ok()),
            });
        }
    }
    run
}

/// A `key=value` field of one log line (`value` runs to the next whitespace).
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!("{key}="))? + key.len() + 1;
    let rest = &line[start..];
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    Some(rest[..end].trim_matches('"'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCORECARD: &str = r#"{
  "generated": "2026-12-09T12:00:00.0000000+03:00",
  "log": "D:\\Users\\me\\AppData\\Local\\revictory\\logs\\play-20261209-120000.log",
  "gpu": "AMD Radeon RX 9070",
  "driver": "32.0.21025.10016",
  "spots": [
    {
      "spot": "idle",
      "seconds": 10.0,
      "frames": 500,
      "avg_fps": 50.0,
      "fps": { "count": 50, "avg": 49.5, "min": 40.0, "max": 55.0, "p95": 51.0 },
      "frame_ms": { "count": 50, "avg": 20.0, "min": 18.0, "max": 24.0, "p95": 21.5 },
      "prep_ms": { "avg": 1.0 },
      "draws": { "avg": 1200 }
    },
    {
      "spot": "cruise",
      "seconds": 10.0,
      "frames": 600,
      "avg_fps": 60.0,
      "fps": { "count": 60, "avg": 59.0, "min": 40.0, "max": 65.0, "p95": 61.0 },
      "frame_ms": { "count": 60, "avg": 18.0, "min": 14.0, "max": 24.0, "p95": 19.5 },
      "prep_ms": { "avg": 1.0 },
      "draws": { "avg": 1200 }
    }
  ]
}"#;

    fn scorecard() -> Scorecard {
        parse_scorecard(SCORECARD).expect("the scorecard parses")
    }

    #[test]
    fn scorecard_parses_the_spots_and_the_unrounded_mean() {
        let scorecard = scorecard();
        assert_eq!(scorecard.gpu.as_deref(), Some("AMD Radeon RX 9070"));
        assert_eq!(
            scorecard.log.as_deref(),
            Some(r"D:\Users\me\AppData\Local\revictory\logs\play-20261209-120000.log")
        );
        assert_eq!(scorecard.spots.len(), 2);
        assert_eq!(scorecard.spots[0].spot, "idle");
        assert_eq!(scorecard.spots[0].avg_fps, Some(50.0));
        assert_eq!(scorecard.spots[0].p95_ms, Some(21.5));
        assert_eq!(scorecard.spots[1].spot, "cruise");
        assert_eq!(scorecard.mean_fps(), Some(55.0));
        assert_eq!(scorecard.mean_p95_ms(), Some(20.5));
    }

    #[test]
    fn an_older_scorecard_scores_through_fps_avg() {
        let text =
            r#"{"spots": [{"spot": "idle", "fps": {"avg": 41.0}, "frame_ms": {"p95": 24.0}}]}"#;
        let scorecard = parse_scorecard(text).expect("the older scorecard parses");
        assert_eq!(scorecard.mean_fps(), Some(41.0));
        assert_eq!(scorecard.mean_p95_ms(), Some(24.0));
    }

    #[test]
    fn text_that_is_not_a_scorecard_does_not_parse() {
        assert!(parse_scorecard("BENCH_COMPLETE: not json").is_err());
        assert!(parse_scorecard(r#"{"spots": [}"#).is_err());
    }

    #[test]
    fn log_markers_name_the_run_and_its_spots() {
        let text = "\
BENCH_START: starting automated benchmark runner
BENCH_SPOT_START spot=cruise
BENCH_SPOT_END spot=cruise elapsed_s=10.00 frames=500 avg_fps=50.00 p95_ms=21.0
BENCH_ROUTE_STATUS status=ok
BENCH_COMPLETE: flushing caches and exiting cleanly
";
        let run = parse_log_run(text);
        assert!(run.completed);
        assert!(!run.error);
        assert_eq!(run.route_status.as_deref(), Some("ok"));
        assert!(run.clean());
        assert_eq!(run.spots.len(), 1);
        assert_eq!(run.spots[0].spot, "cruise");
        assert_eq!(run.spots[0].avg_fps, Some(50.0));
        assert_eq!(run.spots[0].p95_ms, Some(21.0));
        assert_eq!(run.mean_fps(), Some(50.0));
    }

    #[test]
    fn a_not_ok_route_status_and_errors_are_not_clean() {
        let failed = parse_log_run(
            "BENCH_ROUTE_STATUS status=failed_after_setup\nBENCH_COMPLETE: all steps finished\n",
        );
        assert!(!failed.clean());
        let errored = parse_log_run(
            "BENCH_ERROR: failed to load benchmark config\nBENCH_COMPLETE: all steps finished\n",
        );
        assert!(!errored.clean());
        let unfinished = parse_log_run("BENCH_SPOT_START spot=cruise\n");
        assert!(!unfinished.completed);
        assert!(!unfinished.clean());
    }

    #[test]
    fn routes_list_builtins_then_bookmarks_then_toml_files_by_name() {
        let dir = tempfile::tempdir().expect("temp dir");
        let routes_dir = dir.path().join("bench");
        std::fs::create_dir_all(routes_dir.join("nested.toml")).expect("nested dir");
        std::fs::write(routes_dir.join("B.toml"), "[[spot]]").expect("write");
        std::fs::write(routes_dir.join("a.toml"), "[[spot]]").expect("write");
        std::fs::write(routes_dir.join("notes.txt"), "not a route").expect("write");
        let bookmarks = dir.path().join("bench_bookmarks.toml");
        std::fs::write(&bookmarks, "[[spot]]").expect("write");

        let listed = routes(Some(&routes_dir), Some(&bookmarks));
        let labels: Vec<&str> = listed.iter().map(|route| route.label.as_str()).collect();
        assert_eq!(labels, ["Smoke", "Cruise", "Saved bookmarks", "a", "B"]);
        assert_eq!(listed[0].spec, "builtin:smoke");
        assert_eq!(listed[1].spec, "builtin:cruise");
        assert_eq!(listed[2].spec, bookmarks.display().to_string());
        assert!(listed[3].spec.ends_with("a.toml"));
        assert!(listed[4].spec.ends_with("B.toml"));
    }

    #[test]
    fn without_folders_the_page_lists_only_the_builtins() {
        let listed = routes(None, None);
        assert_eq!(listed.len(), 2);
        // A bookmarks path that does not exist adds nothing.
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("bench_bookmarks.toml");
        assert_eq!(routes(None, Some(&missing)).len(), 2);
    }

    #[test]
    fn the_latest_run_reads_the_newest_scorecard_and_its_log() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("play-20261209-120000.log");
        std::fs::write(&log, "BENCH_SPOT_END spot=idle avg_fps=50.0 p95_ms=21.0\nBENCH_COMPLETE: all steps finished\n")
            .expect("write log");
        let named = SCORECARD.replace(
            r"D:\\Users\\me\\AppData\\Local\\revictory\\logs\\play-20261209-120000.log",
            &log.display().to_string().replace('\\', "\\\\"),
        );
        std::fs::write(
            dir.path().join("play-20261209-120000.scorecard.json"),
            named,
        )
        .expect("write scorecard");
        // An older pair that must not win (its modification time is a year back:
        // two files written in the same second would otherwise tie).
        let old_log = dir.path().join("play-20261201-000000.log");
        std::fs::write(&old_log, "nothing").expect("write old log");
        let old_scorecard = dir.path().join("play-20261201-000000.scorecard.json");
        std::fs::write(&old_scorecard, r#"{"spots": []}"#).expect("write old scorecard");
        for old in [&old_log, &old_scorecard] {
            std::fs::File::options()
                .write(true)
                .open(old)
                .expect("open old file")
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
                .expect("age the old file");
        }

        let last = latest_run(dir.path()).expect("a run is found");
        assert_eq!(
            last.scorecard.as_ref().map(Scorecard::mean_fps),
            Some(Some(55.0))
        );
        assert_eq!(
            last.scorecard_path.as_deref(),
            Some(
                dir.path()
                    .join("play-20261209-120000.scorecard.json")
                    .as_path()
            )
        );
        assert!(last.log.as_ref().is_some_and(LogRun::clean));
        assert!(
            last.scorecard_summary()
                .is_some_and(|summary| summary.contains("2 spot(s)"))
        );
        assert!(
            last.log_summary()
                .is_some_and(|summary| summary.contains("BENCH_COMPLETE"))
        );
    }

    #[test]
    fn a_lone_log_is_still_a_last_run() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("play-20261209-120000.log"),
            "BENCH_SPOT_END spot=idle avg_fps=50.0 p95_ms=21.0\nBENCH_COMPLETE: all steps finished\n",
        )
        .expect("write log");
        let last = latest_run(dir.path()).expect("the log is found");
        assert!(last.scorecard.is_none());
        assert!(last.log.is_some());
    }

    #[test]
    fn an_empty_folder_has_no_last_run() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(latest_run(dir.path()).is_none());
        assert!(latest_run(&dir.path().join("missing")).is_none());
    }

    #[test]
    fn the_command_names_the_route_and_the_scorecard() {
        assert_eq!(
            bench_command("builtin:cruise"),
            r#"& .\scripts\bench.ps1 -Exe "<path to your title.exe>" -Config "builtin:cruise" -Report"#
        );
    }

    #[test]
    fn the_next_launch_line_names_the_route_or_says_there_is_none() {
        assert!(next_launch_line(None).contains("No route"));
        assert!(next_launch_line(Some("  ")).contains("No route"));
        let line = next_launch_line(Some("builtin:smoke"));
        assert!(line.contains("builtin:smoke"));
        assert!(line.contains(NEXT_LAUNCH_KEY));
    }

    #[test]
    fn the_session_route_line_says_why_it_cannot_start_mid_session() {
        let line = session_route_line(Some("builtin:cruise"));
        assert!(line.contains("VICTORY_BENCH=builtin:cruise"));
        assert!(line.contains("cannot start mid-session"));
        assert!(session_route_line(None).contains("no VICTORY_BENCH route"));
    }

    #[test]
    fn the_paths_live_under_local_app_data() {
        let paths = BenchPaths::from_local_app_data(Some(Path::new(r"C:\Users\me\AppData\Local")))
            .expect("paths");
        assert!(paths.routes.ends_with(r"revictory\bench"));
        assert!(paths.bookmarks.ends_with(r"revictory\bench_bookmarks.toml"));
        assert!(paths.logs.ends_with(r"revictory\logs"));
        assert!(BenchPaths::from_local_app_data(None).is_none());
    }
}
