//! Per-Present diagnostics for hitching routes, and a submit-path span probe:
//! all write-on-demand, a switch check and nothing else when unset.
//!
//! What a slow frame costs is split in logs we have only in sums (a second or
//! five seconds at a time: `VICTORY_GPU_TIMINGS`, the frame line), so a route
//! of 129 frames over 150 ms cannot say which stages met in which frame
//! (copies, refreshes, waits for the card, page faults). These three switches
//! write one line a frame, or one line a Present, so a hitch can be told apart
//! frame by frame and intersected with a sampler's stacks at the same moment.
//!
//! - `VICTORY_ROUTE_GATE_FILE=<file.csv>`: a line at every `Present` (whatever
//!   its result): the frame's number, the time it came, its time since the
//!   present before, whether the swap chain took it, and what the frame met
//!   since the line before: draws and mesh dispatch commands run on the host,
//!   submissions sent to the card, host pipelines compiled fresh and still
//!   compiling, draws and dispatches dropped; and the texture-loading state at
//!   the Present: textures brought up to date for shaders picking them by
//!   index, the slots still waiting, the ones away, and their megabytes.
//! - `VICTORY_FRAME_TIMES_FILE=<file.csv>`: a line at every presented frame:
//!   the frame, the time it came, its time since the frame before, and the
//!   microseconds the frame line divides between preparing submissions,
//!   waiting for the card and the host's `Present`, with the draws since the
//!   frame before.
//! - `VICTORY_SUBMIT_PROBE=1` (or the threshold in ms, e.g. `2.5`): operations
//!   of the submit and present paths, timed with the performance counter and
//!   stamped with the thread, kept in a ring of up to 4096 spans and logged
//!   with the pacing lines: `submit`, `submit ahead`, `wait for the card`,
//!   `copy back`, `present`. Only spans of at least 2 ms (or the threshold
//!   given) are kept; the counters of the last 15 s are logged, so the ring
//!   holds a hitch's spans for longer than it holds calm seconds. Unset or
//!   `0`, nothing is timed; `1`/`on`/`true` means 2 ms.
//!
//! The CSVs have a header line and are flushed a line at a time (a hard fault
//! or a kill keeps every line already written). The files are made at the
//! first Present; the time column (`t_ms`) counts from then.
//!
//! Columns of the route gate CSV (`VICTORY_ROUTE_GATE_FILE`):
//!
//! ```text
//! frame,t_ms,dt_ms,ok,draws,mesh,submits,psos,pipe_making,dropped,tex,tex_waiting,tex_away,tex_mb
//! ```
//!
//! `ok`: the swap chain took the Present (1) or not (0); the line is written
//! either way and a failed Present does not count a frame. `draws`, `mesh`,
//! `submits`, `psos` and `dropped` are deltas since the line before; `tex`,
//! `tex_waiting` and `tex_away` are the state at the Present; `tex_mb` is the
//! megabytes of the textures brought up to date.
//!
//! Columns of the pacing CSV (`VICTORY_FRAME_TIMES_FILE`):
//!
//! ```text
//! frame,t_ms,dt_ms,prep_ms,gpu_wait_ms,present_ms,draws
//! ```
//!
//! Example: attribute hitching frames to what met in them:
//!
//! ```text
//! $env:VICTORY_ROUTE_GATE_FILE="D:\runs\route-gate.csv"
//! $env:VICTORY_FRAME_TIMES_FILE="D:\runs\frame-times.csv"
//! $env:VICTORY_SUBMIT_PROBE="1"
//! scripts\ab.ps1 ...   # or just play; then in the two CSVs the frames over
//!                      # 150 ms are the rows with dt_ms > 150
//! ```

use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Spans the probe keeps for its ring (and reports over the last
/// [`WINDOW_SECS`] of them).
const RING: usize = 4096;
/// The window the probe's coverage counters count over.
const WINDOW_SECS: f64 = 15.0;
/// The threshold `VICTORY_SUBMIT_PROBE=1` asks for, ms.
const DEFAULT_PROBE_MS: f64 = 2.0;

const ROUTE_HEADER: &str = "frame,t_ms,dt_ms,ok,draws,mesh,submits,psos,pipe_making,dropped,tex,tex_waiting,tex_away,tex_mb";
const FRAME_HEADER: &str = "frame,t_ms,dt_ms,prep_ms,gpu_wait_ms,present_ms,draws";

// ---------------------------------------------------------------- switches --

/// A file switch's value: a path, or off when unset, empty, or `0`.
fn file_switch(name: &str) -> Option<PathBuf> {
    parse_file(std::env::var_os(name).as_deref())
}

/// [`file_switch`] of a value (tests).
fn parse_file(value: Option<&OsStr>) -> Option<PathBuf> {
    let value = value.filter(|v| !v.is_empty() && *v != "0")?;
    Some(PathBuf::from(value))
}

/// `VICTORY_SUBMIT_PROBE`'s threshold in ms, or `None` when the probe is off.
///
/// `1`, `on`, `true` and `yes` mean [`DEFAULT_PROBE_MS`]; any other positive
/// number is the threshold itself (`2.5`: spans of 2.5 ms or more); empty,
/// `0` or anything else is off.
fn probe_ms() -> Option<f64> {
    parse_probe(std::env::var_os("VICTORY_SUBMIT_PROBE").as_deref())
}

/// [`probe_ms`] of a value (tests).
fn parse_probe(value: Option<&OsStr>) -> Option<f64> {
    let value = value?;
    let text = value.to_str()?.trim();
    match text {
        "" | "0" => None,
        "1" | "on" | "true" | "yes" => Some(DEFAULT_PROBE_MS),
        _ => text
            .parse::<f64>()
            .ok()
            .filter(|ms| ms.is_finite() && *ms > 0.0),
    }
}

// ------------------------------------------------------------------- files --

/// One CSV being written, a line at a time (`BufWriter` flushed per line: a
/// crash keeps the lines already written).
struct Csv {
    out: std::io::BufWriter<std::fs::File>,
    failed: bool,
}

impl Csv {
    fn open(path: &Path, header: &str, switch: &str, what: &str) -> Option<Self> {
        match std::fs::File::create(path) {
            Ok(file) => {
                let mut out = std::io::BufWriter::new(file);
                if let Err(e) = writeln!(out, "{header}") {
                    tracing::warn!(path = %path.display(), %e, "diagnostics CSV: the header could not be written");
                    return None;
                }
                tracing::info!(
                    path = %path.display(),
                    "diagnostics CSV ({switch}): {what}, a line at a time; the time column counts from the first Present"
                );
                Some(Self { out, failed: false })
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), %e, "diagnostics CSV ({switch}): the file could not be made");
                None
            }
        }
    }

    fn line(&mut self, line: &str) {
        if self.failed {
            return;
        }
        if let Err(e) = self
            .out
            .write_all(line.as_bytes())
            .and_then(|()| self.out.write_all(b"\n"))
            .and_then(|()| self.out.flush())
        {
            self.failed = true;
            tracing::warn!(%e, "diagnostics CSV: no more lines");
        }
    }
}

/// The CSVs and the counters the route gate line carries between lines.
struct Files {
    route: Option<Csv>,
    frame: Option<Csv>,
    began: Instant,
    last_drawn: u64,
    last_mesh: u64,
    last_submits: u64,
    last_psos: u64,
    last_dropped: u64,
}

impl Files {
    fn open() -> Option<Self> {
        let route_path = file_switch("VICTORY_ROUTE_GATE_FILE");
        let frame_path = file_switch("VICTORY_FRAME_TIMES_FILE");
        if route_path.is_none() && frame_path.is_none() {
            return None;
        }
        let route = route_path.as_deref().and_then(|p| {
            Csv::open(
                p,
                ROUTE_HEADER,
                "VICTORY_ROUTE_GATE_FILE",
                "the route gate, a line a Present",
            )
        });
        let frame = frame_path.as_deref().and_then(|p| {
            Csv::open(
                p,
                FRAME_HEADER,
                "VICTORY_FRAME_TIMES_FILE",
                "frame times, a line a presented frame",
            )
        });
        Some(Self {
            route,
            frame,
            began: Instant::now(),
            last_drawn: crate::draw::drawn(),
            last_mesh: crate::draw::mesh_dispatches(),
            last_submits: crate::host::submissions().0,
            last_psos: crate::pipeline::fresh_compile_count(),
            last_dropped: crate::draw::dropped_now(),
        })
    }

    fn now_ms(&self) -> f64 {
        self.began.elapsed().as_secs_f64() * 1000.0
    }

    /// The counters of the present: deltas since the line before, and the
    /// texture-loading state now.
    fn present_row(&mut self, frame: u64, t_ms: f64, dt_ms: f32, ok: bool) -> PresentRow {
        let drawn = crate::draw::drawn();
        let mesh = crate::draw::mesh_dispatches();
        let submits = crate::host::submissions().0;
        let psos = crate::pipeline::fresh_compile_count();
        let dropped = crate::draw::dropped_now();
        let row = PresentRow {
            frame,
            t_ms,
            dt_ms,
            ok,
            draws: drawn.saturating_sub(self.last_drawn),
            mesh: mesh.saturating_sub(self.last_mesh),
            submits: submits.saturating_sub(self.last_submits),
            psos: psos.saturating_sub(self.last_psos),
            making: crate::pipeline::making(),
            dropped: dropped.saturating_sub(self.last_dropped),
            tex: crate::draw::HEAP_TEXTURES.load(std::sync::atomic::Ordering::Relaxed),
            tex_waiting: crate::draw::HEAP_TEXTURES_WAITING
                .load(std::sync::atomic::Ordering::Relaxed),
            tex_away: crate::draw::HEAP_TEXTURES_AWAY.load(std::sync::atomic::Ordering::Relaxed),
            tex_mb: crate::draw::HEAP_TEXTURE_BYTES.load(std::sync::atomic::Ordering::Relaxed)
                >> 20,
        };
        self.last_drawn = drawn;
        self.last_mesh = mesh;
        self.last_submits = submits;
        self.last_psos = psos;
        self.last_dropped = dropped;
        row
    }
}

fn files() -> Option<&'static Mutex<Files>> {
    static FILES: OnceLock<Option<Mutex<Files>>> = OnceLock::new();
    FILES.get_or_init(|| Files::open().map(Mutex::new)).as_ref()
}

fn lock() -> std::sync::MutexGuard<'static, Files> {
    files()
        .expect("the CSVs are open")
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------ the CSVs' rows --

/// One route gate line's numbers ([`ROUTE_HEADER`]).
#[derive(Debug, Default, PartialEq)]
struct PresentRow {
    frame: u64,
    t_ms: f64,
    dt_ms: f32,
    ok: bool,
    draws: u64,
    mesh: u64,
    submits: u64,
    psos: u64,
    making: u64,
    dropped: u64,
    tex: u64,
    tex_waiting: u64,
    tex_away: u64,
    tex_mb: u64,
}

/// The route gate line of `row`, without its newline ([`ROUTE_HEADER`]).
fn present_line(row: &PresentRow) -> String {
    format!(
        "{},{:.2},{:.2},{},{},{},{},{},{},{},{},{},{},{}",
        row.frame,
        row.t_ms,
        row.dt_ms,
        u8::from(row.ok),
        row.draws,
        row.mesh,
        row.submits,
        row.psos,
        row.making,
        row.dropped,
        row.tex,
        row.tex_waiting,
        row.tex_away,
        row.tex_mb,
    )
}

/// One pacing line's numbers ([`FRAME_HEADER`]).
#[derive(Debug, Default, PartialEq)]
struct FrameRow {
    frame: u64,
    t_ms: f64,
    dt_ms: f32,
    prep_ms: f64,
    gpu_wait_ms: f64,
    present_ms: f64,
    draws: u64,
}

/// The pacing line of `row`, without its newline ([`FRAME_HEADER`]).
fn frame_line(row: &FrameRow) -> String {
    format!(
        "{},{:.2},{:.2},{:.3},{:.3},{:.3},{}",
        row.frame, row.t_ms, row.dt_ms, row.prep_ms, row.gpu_wait_ms, row.present_ms, row.draws
    )
}

// -------------------------------------------------------------- the writes --

/// Whether the route gate CSV is on (`VICTORY_ROUTE_GATE_FILE`).
pub(crate) fn route_gate_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        files().is_some_and(|f| f.lock().unwrap_or_else(|e| e.into_inner()).route.is_some())
    })
}

/// Whether the pacing CSV is on (`VICTORY_FRAME_TIMES_FILE`).
pub(crate) fn frame_times_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        files().is_some_and(|f| f.lock().unwrap_or_else(|e| e.into_inner()).frame.is_some())
    })
}

/// Whether the route gate wants mesh dispatch commands counted (`crate::draw`
/// skips the counter's atomic when it does not: one switch check a mesh
/// dispatch instead).
pub(crate) fn counting_mesh() -> bool {
    route_gate_on()
}

/// Writes the route gate line of a Present: `frame`'s, `dt_ms` after the
/// present before, and whether the swap chain took it. A switch check when the
/// CSV is off.
pub(crate) fn present(frame: u64, dt_ms: f32, ok: bool) {
    if !route_gate_on() {
        return;
    }
    let mut files = lock();
    if files.route.is_none() {
        return;
    }
    let t_ms = files.now_ms();
    let row = files.present_row(frame, t_ms, dt_ms, ok);
    let line = present_line(&row);
    if let Some(file) = files.route.as_mut() {
        file.line(&line);
    }
}

/// Writes the pacing line of a presented frame: the frame's time and the
/// submission and present times behind it (from the frame line's counters). A
/// switch check when the CSV is off.
pub(crate) fn frame_time(
    frame: u64,
    dt_ms: f32,
    prep_ms: f64,
    gpu_wait_ms: f64,
    present_ms: f64,
    draws: u64,
) {
    if !frame_times_on() {
        return;
    }
    let mut files = lock();
    let t_ms = files.now_ms();
    let row = FrameRow {
        frame,
        t_ms,
        dt_ms,
        prep_ms,
        gpu_wait_ms,
        present_ms,
        draws,
    };
    let line = frame_line(&row);
    if let Some(file) = files.frame.as_mut() {
        file.line(&line);
    }
}

// ------------------------------------------------------------- span probe --

/// An operation the probe times ([`probe`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// A submission a caller waits for (`Host::execute`).
    Submit,
    /// A submission sent ahead of the Present (`Host::execute_late`).
    SubmitAhead,
    /// Settling the flights in the air: waiting for the card.
    Wait,
    /// Copying back what shaders wrote into title memory.
    CopyBack,
    /// The host's `IDXGISwapChain::Present`.
    Present,
}

impl Op {
    /// Every operation, in the report's order.
    const ALL: [Op; 5] = [
        Op::Submit,
        Op::SubmitAhead,
        Op::Wait,
        Op::CopyBack,
        Op::Present,
    ];

    fn name(self) -> &'static str {
        match self {
            Op::Submit => "submit",
            Op::SubmitAhead => "submit ahead",
            Op::Wait => "wait for the card",
            Op::CopyBack => "copy back",
            Op::Present => "present",
        }
    }
}

/// One timed span. `qpc` is the end's performance-counter tick; `us` its
/// duration; `tid` and `frame` say what thread ran it, which frame it was in.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    qpc: i64,
    us: u64,
    tid: u32,
    frame: u64,
    op: Op,
}

/// The probe's ring of spans and what was overwritten.
#[derive(Default)]
struct Ring {
    spans: Vec<Span>,
    next: usize,
    evicted: u64,
}

/// Spans of one operation inside the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct OpTotal {
    op: Op,
    count: u64,
    total_us: u64,
    max_us: u64,
}

/// What the probe's counters say about the last [`WINDOW_SECS`].
#[derive(Default)]
struct Report {
    /// Spans inside the window, and kept in the ring.
    window: u64,
    kept: usize,
    evicted: u64,
    /// Per operation (in [`Op::ALL`]'s order), then the slowest spans.
    by_op: Vec<OpTotal>,
    top: Vec<Span>,
    /// Milliseconds between the oldest and the newest span kept.
    coverage_ms: f64,
}

impl Ring {
    fn push(&mut self, span: Span) {
        if self.spans.len() < RING {
            self.spans.push(span);
            return;
        }
        self.spans[self.next] = span;
        self.next = (self.next + 1) % RING;
        self.evicted += 1;
    }

    /// The counters of the spans whose end is inside the window ending at
    /// `now`, and the slowest of them (at most 10).
    fn report(&self, now: i64, freq: u64) -> Report {
        let window_ticks = (WINDOW_SECS * freq as f64) as i64;
        let mut report = Report {
            kept: self.spans.len(),
            evicted: self.evicted,
            ..Report::default()
        };
        report.by_op = Op::ALL
            .iter()
            .map(|&op| OpTotal {
                op,
                count: 0,
                total_us: 0,
                max_us: 0,
            })
            .collect();
        let mut oldest = i64::MAX;
        let mut newest = i64::MIN;
        for span in &self.spans {
            let age = now.saturating_sub(span.qpc);
            if age < 0 || age > window_ticks {
                continue;
            }
            report.window += 1;
            oldest = oldest.min(span.qpc);
            newest = newest.max(span.qpc);
            if let Some(total) = report.by_op.iter_mut().find(|t| t.op == span.op) {
                total.count += 1;
                total.total_us += span.us;
                total.max_us = total.max_us.max(span.us);
            }
            report.top.push(*span);
        }
        report
            .top
            .sort_unstable_by(|a, b| b.us.cmp(&a.us).then(a.qpc.cmp(&b.qpc)));
        report.top.truncate(10);
        if report.window > 0 && freq > 0 {
            report.coverage_ms = (newest.saturating_sub(oldest)) as f64 * 1000.0 / freq as f64;
        }
        report
    }
}

struct ProbeState {
    ring: Ring,
    freq: u64,
    /// Spans pushed since the start, and pushed since the last report.
    recorded: u64,
    reported: u64,
}

fn probe_state() -> &'static Mutex<Option<ProbeState>> {
    static STATE: Mutex<Option<ProbeState>> = Mutex::new(None);
    &STATE
}

/// The probe's threshold in microseconds, or `None` when off.
fn probe_us() -> Option<u64> {
    static US: OnceLock<Option<u64>> = OnceLock::new();
    *US.get_or_init(|| {
        let ms = probe_ms();
        if let Some(ms) = ms {
            tracing::info!(
                threshold_ms = ms,
                "submit probe (VICTORY_SUBMIT_PROBE): the submit and present paths are timed with the performance counter and the thread, \
                 spans of {ms} ms or more are kept in a ring of {RING}, and the counters of the last {WINDOW_SECS} s are logged with the pacing lines"
            );
        }
        ms.map(|ms| (ms * 1000.0).round() as u64)
    })
}

fn freq() -> u64 {
    static FREQ: OnceLock<u64> = OnceLock::new();
    *FREQ.get_or_init(|| {
        let mut f = 0;
        // SAFETY: an out pointer of the right size.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut f) };
        f.max(1) as u64
    })
}

fn qpc() -> i64 {
    let mut t = 0;
    // SAFETY: an out pointer of the right size.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut t) };
    t
}

fn thread_id() -> u32 {
    // SAFETY: a question about the calling thread, no arguments.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Starts timing `op`: dropped where the operation ends, a span of the
/// threshold or more is kept. Off: a switch check, no counter read.
pub(crate) fn probe(op: Op) -> ProbeSpan {
    ProbeSpan {
        start: probe_us().map(|_| qpc()).unwrap_or(0),
        op,
    }
}

/// A span being timed; see [`probe`].
pub(crate) struct ProbeSpan {
    start: i64,
    op: Op,
}

impl Drop for ProbeSpan {
    fn drop(&mut self) {
        let Some(threshold) = probe_us() else { return };
        let end = qpc();
        let freq = freq();
        let us = (end.saturating_sub(self.start)) as u64 * 1_000_000 / freq;
        if us < threshold {
            return;
        }
        let span = Span {
            qpc: end,
            us,
            tid: thread_id(),
            frame: crate::frame::current(),
            op: self.op,
        };
        let mut state = probe_state().lock().unwrap_or_else(|e| e.into_inner());
        let state = state.get_or_insert_with(|| ProbeState {
            ring: Ring {
                spans: Vec::with_capacity(RING),
                next: 0,
                evicted: 0,
            },
            freq,
            recorded: 0,
            reported: 0,
        });
        state.ring.push(span);
        state.recorded += 1;
    }
}

/// Logs the probe's spans when new ones were kept since the last line, with
/// the pacing line: the counters of the last [`WINDOW_SECS`] and the slowest
/// spans (when they ended, their thread and frame).
pub(crate) fn probe_line(frames: f64) {
    let Some(threshold_ms) = probe_ms() else {
        return;
    };
    let now = qpc();
    let report = {
        let mut state = probe_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = state.as_mut() else { return };
        if state.recorded == state.reported {
            return;
        }
        state.reported = state.recorded;
        state.ring.report(now, state.freq)
    };
    let mut parts = String::new();
    for total in report.by_op.iter().filter(|t| t.count > 0) {
        if !parts.is_empty() {
            parts.push_str("; ");
        }
        use std::fmt::Write as _;
        let _ = write!(
            parts,
            "{} {} spans {:.1} ms (max {:.1}, {:.1}/frame)",
            total.op.name(),
            total.count,
            total.total_us as f64 / 1000.0,
            total.max_us as f64 / 1000.0,
            total.count as f64 / frames.max(1.0),
        );
    }
    if parts.is_empty() {
        parts.push_str("none");
    }
    tracing::info!(
        "submit probe (VICTORY_SUBMIT_PROBE={threshold_ms} ms): {} spans of {threshold_ms} ms or more in the last {WINDOW_SECS} s ({:.2}/frame) | {parts} | ring {}/{RING}, {} overwritten; the window's spans cover {:.1} s",
        report.window,
        report.window as f64 / frames.max(1.0),
        report.kept,
        report.evicted,
        report.coverage_ms / 1000.0,
    );
    for span in &report.top {
        tracing::info!(
            "submit probe: qpc={} tid={} frame={} {} {:.2} ms",
            span.qpc,
            span.tid,
            span.frame,
            span.op.name(),
            span.us as f64 / 1000.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn present_sample() -> PresentRow {
        PresentRow {
            frame: 129,
            t_ms: 21.5,
            dt_ms: 166.7,
            ok: true,
            draws: 8341,
            mesh: 3349,
            submits: 41,
            psos: 3,
            making: 2,
            dropped: 7,
            tex: 120,
            tex_waiting: 4,
            tex_away: 1,
            tex_mb: 512,
        }
    }

    #[test]
    fn file_switches_are_paths_or_off() {
        assert_eq!(
            parse_file(Some(OsStr::new(r"D:\runs\route-gate.csv"))),
            Some(PathBuf::from(r"D:\runs\route-gate.csv"))
        );
        assert_eq!(
            parse_file(Some(OsStr::new("relative.csv"))),
            Some(PathBuf::from("relative.csv"))
        );
        assert_eq!(parse_file(None), None);
        assert_eq!(parse_file(Some(OsStr::new(""))), None);
        assert_eq!(parse_file(Some(OsStr::new("0"))), None);
    }

    #[test]
    fn probe_switch_is_a_threshold() {
        assert_eq!(parse_probe(None), None);
        assert_eq!(parse_probe(Some(OsStr::new(""))), None);
        assert_eq!(parse_probe(Some(OsStr::new("0"))), None);
        assert_eq!(parse_probe(Some(OsStr::new("1"))), Some(DEFAULT_PROBE_MS));
        assert_eq!(parse_probe(Some(OsStr::new("on"))), Some(DEFAULT_PROBE_MS));
        assert_eq!(
            parse_probe(Some(OsStr::new("true"))),
            Some(DEFAULT_PROBE_MS)
        );
        assert_eq!(parse_probe(Some(OsStr::new("0.5"))), Some(0.5));
        assert_eq!(parse_probe(Some(OsStr::new(" 2.5 "))), Some(2.5));
        assert_eq!(parse_probe(Some(OsStr::new("5"))), Some(5.0));
        assert_eq!(parse_probe(Some(OsStr::new("-1"))), None);
        assert_eq!(parse_probe(Some(OsStr::new("NaN"))), None);
        assert_eq!(parse_probe(Some(OsStr::new("fast"))), None);
    }

    #[test]
    fn the_route_gate_line_has_its_columns() {
        assert_eq!(
            ROUTE_HEADER,
            "frame,t_ms,dt_ms,ok,draws,mesh,submits,psos,pipe_making,dropped,tex,tex_waiting,tex_away,tex_mb"
        );
        assert_eq!(
            present_line(&present_sample()),
            "129,21.50,166.70,1,8341,3349,41,3,2,7,120,4,1,512"
        );
        let mut failed = present_sample();
        failed.ok = false;
        failed.dt_ms = 0.0;
        assert_eq!(
            present_line(&failed),
            "129,21.50,0.00,0,8341,3349,41,3,2,7,120,4,1,512"
        );
    }

    #[test]
    fn the_pacing_line_has_its_columns() {
        assert_eq!(
            FRAME_HEADER,
            "frame,t_ms,dt_ms,prep_ms,gpu_wait_ms,present_ms,draws"
        );
        let row = FrameRow {
            frame: 77,
            t_ms: 1234.5,
            dt_ms: 16.7,
            prep_ms: 7.25,
            gpu_wait_ms: 0.5,
            present_ms: 3.125,
            draws: 1203,
        };
        assert_eq!(frame_line(&row), "77,1234.50,16.70,7.250,0.500,3.125,1203");
        let zero = FrameRow::default();
        assert_eq!(frame_line(&zero), "0,0.00,0.00,0.000,0.000,0.000,0");
    }

    fn span(qpc: i64, us: u64) -> Span {
        Span {
            qpc,
            us,
            tid: 7,
            frame: 1,
            op: Op::Submit,
        }
    }

    #[test]
    fn the_ring_keeps_the_newest_spans() {
        let mut ring = Ring::default();
        for i in 0..(RING as i64 + 3) {
            ring.push(span(i + 1, 100));
        }
        assert_eq!(ring.spans.len(), RING);
        assert_eq!(ring.evicted, 3);
        // The first three are overwritten by the last three.
        assert_eq!(ring.spans[0].qpc, RING as i64 + 1);
        assert_eq!(ring.spans[RING - 1].qpc, RING as i64);
        assert!(ring.spans.iter().all(|s| s.qpc > 3));
    }

    #[test]
    fn the_report_counts_the_last_fifteen_seconds() {
        // One tick a microsecond.
        let freq = 1_000_000;
        let now = 20_000_000i64; // 20 s
        let mut ring = Ring::default();
        ring.push(span(0, 2_000)); // 20 s before: outside
        ring.push(span(6_000_000, 2_100)); // 14 s before: inside
        ring.push(span(19_000_000, 2_200)); // 1 s before: inside
        let report = ring.report(now, freq);
        assert_eq!(report.window, 2);
        assert_eq!(report.kept, 3);
        assert_eq!(report.evicted, 0);
        assert!((report.coverage_ms - 13_000.0).abs() < 1e-6);
        let submits = report.by_op.iter().find(|t| t.op == Op::Submit).unwrap();
        assert_eq!(submits.count, 2);
        assert_eq!(submits.total_us, 4_300);
        assert_eq!(submits.max_us, 2_200);
        let present = report.by_op.iter().find(|t| t.op == Op::Present).unwrap();
        assert_eq!(present.count, 0);
    }

    #[test]
    fn the_report_puts_the_slowest_spans_first() {
        let freq = 1_000_000;
        let mut ring = Ring::default();
        for us in [2_000, 9_500, 3_000, 2_750] {
            ring.push(span(1_000, us));
        }
        let report = ring.report(1_000_000, freq);
        let slowest: Vec<u64> = report.top.iter().map(|s| s.us).collect();
        assert_eq!(slowest, vec![9_500, 3_000, 2_750, 2_000]);
    }
}
