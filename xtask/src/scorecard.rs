//! `cargo xtask scorecard`: a run's slowest frames, each with the column that
//! explains it.
//!
//! Two diagnostics CSVs feed this, both written by the frame probes:
//!
//! - **pacing** (`VICTORY_FRAME_TIMES_FILE`), one line per presented frame:
//!   `frame,t_ms,dt_ms,prep_ms,gpu_wait_ms,gpu_ms,present_ms,draws`
//! - **route gate** (`VICTORY_ROUTE_GATE_FILE`), one line per Present:
//!   `frame,t_ms,dt_ms,ok,draws,mesh,submits,psos,pipe_making,dropped,tex,tex_waiting,tex_away,tex_mb`
//!
//! The route CSV is optional; when given, its rows are joined to the pacing
//! rows by `frame` (a route row without a pacing row is only counted in the
//! route totals). Each file is parsed on its own: a malformed line (wrong
//! field count, a non-number, a non-finite number, an `ok` other than 0/1)
//! is skipped and counted, so one bad line never hides the rest of the run.
//!
//! # Cause tags
//!
//! A slow frame gets one tag, with the numbers that chose it:
//!
//! | Tag | Evidence | Threshold |
//! |---|---|---|
//! | `PSO` | route `pipe_making` (ms), `psos` | `pipe_making > 0`, or `psos >= [`PSO_COUNT`] |
//! | `texture-load` | route `tex_waiting`, `tex_away`, `tex_mb` (MB) | any of [`TEX_WAITING_COUNT`], [`TEX_AWAY_COUNT`], [`TEX_MB`] |
//! | `GPU` | `gpu_ms` | [`TIMING_SHARE`] of the frame |
//! | `wait` | `gpu_wait_ms` | [`TIMING_SHARE`] of the frame |
//! | `CPU prep` | `prep_ms` | [`TIMING_SHARE`] of the frame |
//! | `present` | `present_ms` | [`TIMING_SHARE`] of the frame |
//! | `unknown` | — | nothing above its threshold |
//!
//! `PSO` and `texture-load` come first, in that order, because their evidence
//! is not frame time: a frame that made pipelines or waited on textures is
//! tagged that even when it also spent most of its time on the GPU (the route
//! CSV's counters are what says what the frame was doing). When neither has
//! evidence, the frame's own time columns are compared by their share of
//! `dt_ms` and the largest wins; a tie goes to the earlier cause (`GPU`,
//! `wait`, `CPU prep`, `present`). A frame shorter than [`MIN_FRAME_MS`] is
//! taken as that long, so shares stay finite.
//!
//! Summary figures: `duration` is the `t_ms` span, `avg fps` is
//! `1000 / mean(dt_ms)`, and the percentiles are nearest-rank over the sorted
//! `dt_ms` values.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The pacing CSV's header, exactly (the order is the schema).
pub const PACING_HEADER: &str = "frame,t_ms,dt_ms,prep_ms,gpu_wait_ms,gpu_ms,present_ms,draws";

/// The route-gate CSV's header, exactly (the order is the schema).
pub const ROUTE_HEADER: &str = "frame,t_ms,dt_ms,ok,draws,mesh,submits,psos,pipe_making,dropped,tex,tex_waiting,tex_away,tex_mb";

/// `PSO`: this many pipelines created in one frame (`psos`) is evidence of
/// pipeline work even when `pipe_making` was not timed.
pub const PSO_COUNT: u64 = 16;
/// `texture-load`: this many textures waiting (`tex_waiting`) is evidence.
pub const TEX_WAITING_COUNT: u64 = 1;
/// `texture-load`: this many textures away (`tex_away`) is evidence.
pub const TEX_AWAY_COUNT: u64 = 1;
/// `texture-load`: this many megabytes in flight (`tex_mb`) is evidence.
pub const TEX_MB: f64 = 32.0;
/// A pacing time column (`gpu_ms`, `gpu_wait_ms`, `prep_ms`, `present_ms`)
/// is a cause only when it is at least this share of the frame's `dt_ms`.
pub const TIMING_SHARE: f64 = 0.35;
/// A frame is measured as at least this many milliseconds, so a run that
/// records a 0 ms frame does not divide by zero.
pub const MIN_FRAME_MS: f64 = 1.0;

/// One line of the pacing CSV.
#[derive(Debug, Clone, PartialEq)]
pub struct PacingRow {
    pub frame: u64,
    pub t_ms: f64,
    pub dt_ms: f64,
    pub prep_ms: f64,
    pub gpu_wait_ms: f64,
    pub gpu_ms: f64,
    pub present_ms: f64,
    pub draws: u64,
}

/// One line of the route-gate CSV.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteRow {
    pub frame: u64,
    pub t_ms: f64,
    pub dt_ms: f64,
    pub ok: bool,
    pub draws: u64,
    pub mesh: u64,
    pub submits: u64,
    pub psos: u64,
    pub pipe_making: f64,
    pub dropped: u64,
    pub tex: u64,
    pub tex_waiting: u64,
    pub tex_away: u64,
    pub tex_mb: f64,
}

/// The rows of one CSV that parsed, and how many lines were skipped.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed<T> {
    pub rows: Vec<T>,
    pub skipped: usize,
}

/// What a slow frame is blamed on, in tie-break order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    Pso,
    TextureLoad,
    Gpu,
    Wait,
    CpuPrep,
    Present,
    Unknown,
}

impl Cause {
    /// The tag as it is printed and written to JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Cause::Pso => "PSO",
            Cause::TextureLoad => "texture-load",
            Cause::Gpu => "GPU",
            Cause::Wait => "wait",
            Cause::CpuPrep => "CPU prep",
            Cause::Present => "present",
            Cause::Unknown => "unknown",
        }
    }
}

/// The numbers a tag was chosen from, in their columns' own units.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Evidence {
    pub pipe_making: Option<f64>,
    pub psos: Option<u64>,
    pub tex_waiting: Option<u64>,
    pub tex_away: Option<u64>,
    pub tex_mb: Option<f64>,
    pub gpu_ms: Option<f64>,
    pub gpu_wait_ms: Option<f64>,
    pub prep_ms: Option<f64>,
    pub present_ms: Option<f64>,
}

/// A frame's cause, the share of the frame it accounts for, and its numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Tag {
    pub cause: Cause,
    /// The winning evidence's share of the frame time, for the time
    /// columns; 1 for a counter threshold that was reached (it is evidence,
    /// not a measured time), and 0 for `unknown`.
    pub share: f64,
    pub evidence: Evidence,
}

/// The run's summary figures.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub frames: usize,
    /// The `t_ms` span, `max - min`.
    pub duration_ms: f64,
    pub t_min_ms: f64,
    pub t_max_ms: f64,
    /// `1000 / mean(dt_ms)`; 0 for an empty run.
    pub avg_fps: f64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub longest_spike_ms: f64,
    /// Totals over the route rows; `None` without a route CSV.
    pub route: Option<RouteStats>,
}

/// The route gate's totals over the run.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteStats {
    pub ok_false: usize,
    pub dropped: u64,
    pub psos: u64,
    pub mesh: u64,
    pub submits: u64,
}

/// One frame of the top-N list: its pacing row, its joined route row (when
/// the frame is in the route CSV too) and its tag.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameReport {
    pub pacing: PacingRow,
    pub route: Option<RouteRow>,
    pub tag: Tag,
}

/// Everything the command prints.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub pacing_path: PathBuf,
    pub pacing_skipped: usize,
    pub route_path: Option<PathBuf>,
    pub route_frames: usize,
    pub route_skipped: usize,
    pub summary: Summary,
    pub frames: Vec<FrameReport>,
}

impl Report {
    /// The human-readable table.
    pub fn text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "pacing     {}: {} frames ({} malformed lines skipped)\n",
            self.pacing_path.display(),
            self.summary.frames,
            self.pacing_skipped
        ));
        if let Some(path) = &self.route_path {
            out.push_str(&format!(
                "route gate {}: {} frames ({} malformed lines skipped)\n",
                path.display(),
                self.route_frames,
                self.route_skipped
            ));
        }
        let summary = &self.summary;
        out.push_str(&format!(
            "duration   {:.2} s (t_ms span {:.1} .. {:.1})\n",
            summary.duration_ms / 1000.0,
            summary.t_min_ms,
            summary.t_max_ms
        ));
        out.push_str(&format!("avg fps    {:.2} (from dt_ms)\n", summary.avg_fps));
        out.push_str(&format!(
            "frame time median {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, longest spike {:.2} ms\n",
            summary.median_ms, summary.p95_ms, summary.p99_ms, summary.longest_spike_ms
        ));
        if let Some(route) = &summary.route {
            out.push_str(&format!(
                "route      ok=false {}, dropped {}, psos {}, mesh {}, submits {}\n",
                route.ok_false, route.dropped, route.psos, route.mesh, route.submits
            ));
        }
        out.push_str(&format!(
            "\nslowest {} of {} frames:\n",
            self.frames.len(),
            summary.frames
        ));
        for frame in &self.frames {
            out.push_str(&format!(
                "  frame {:<8} dt {:>9.2} ms  {:<12} {}\n",
                frame.pacing.frame,
                frame.pacing.dt_ms,
                frame.tag.cause.as_str(),
                evidence_text(frame)
            ));
        }
        out
    }

    /// The machine-readable form: the summary and the same frames as JSON.
    pub fn json(&self) -> String {
        let summary = &self.summary;
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str(&format!(
            "  \"pacing\": {{\"path\": {}, \"frames\": {}, \"skipped\": {}}},\n",
            json_string(&self.pacing_path.to_string_lossy()),
            summary.frames,
            self.pacing_skipped
        ));
        match &self.route_path {
            Some(path) => out.push_str(&format!(
                "  \"route\": {{\"path\": {}, \"frames\": {}, \"skipped\": {}}},\n",
                json_string(&path.to_string_lossy()),
                self.route_frames,
                self.route_skipped
            )),
            None => out.push_str("  \"route\": null,\n"),
        }
        out.push_str("  \"summary\": {\n");
        out.push_str(&format!("    \"frames\": {},\n", summary.frames));
        out.push_str(&format!(
            "    \"duration_ms\": {},\n",
            json_num(summary.duration_ms)
        ));
        out.push_str(&format!(
            "    \"avg_fps\": {},\n",
            json_num(summary.avg_fps)
        ));
        out.push_str(&format!(
            "    \"median_ms\": {},\n",
            json_num(summary.median_ms)
        ));
        out.push_str(&format!("    \"p95_ms\": {},\n", json_num(summary.p95_ms)));
        out.push_str(&format!("    \"p99_ms\": {},\n", json_num(summary.p99_ms)));
        out.push_str(&format!(
            "    \"longest_spike_ms\": {},\n",
            json_num(summary.longest_spike_ms)
        ));
        match &summary.route {
            Some(route) => out.push_str(&format!(
                "    \"route\": {{\"ok_false\": {}, \"dropped\": {}, \"psos\": {}, \"mesh\": {}, \"submits\": {}}}\n",
                route.ok_false, route.dropped, route.psos, route.mesh, route.submits
            )),
            None => out.push_str("    \"route\": null\n"),
        }
        out.push_str("  },\n");
        out.push_str("  \"frames\": [");
        for (i, frame) in self.frames.iter().enumerate() {
            out.push_str(if i == 0 { "\n    " } else { ",\n    " });
            out.push_str(&frame_json(frame));
        }
        if !self.frames.is_empty() {
            out.push('\n');
            out.push_str("  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

/// `frame`'s cause and evidence.
pub fn tag(frame: &PacingRow, route: Option<&RouteRow>) -> Tag {
    let frame_ms = frame.dt_ms.max(MIN_FRAME_MS);

    // Pipelines first: any pipeline-making time, or a high count when the
    // CSV recorded no time for it. The counters are what the route gate saw
    // the frame doing, so they outrank the frame's own time columns.
    if let Some(route) = route
        && (route.pipe_making > 0.0 || route.psos >= PSO_COUNT)
    {
        let share = if route.pipe_making > 0.0 {
            route.pipe_making / frame_ms
        } else {
            1.0
        };
        return Tag {
            cause: Cause::Pso,
            share,
            evidence: Evidence {
                pipe_making: Some(route.pipe_making),
                psos: Some(route.psos),
                ..Evidence::default()
            },
        };
    }

    // Then textures: any of the three columns past its threshold.
    if let Some(route) = route
        && (route.tex_waiting >= TEX_WAITING_COUNT
            || route.tex_away >= TEX_AWAY_COUNT
            || route.tex_mb >= TEX_MB)
    {
        return Tag {
            cause: Cause::TextureLoad,
            share: 1.0,
            evidence: Evidence {
                tex_waiting: Some(route.tex_waiting),
                tex_away: Some(route.tex_away),
                tex_mb: Some(route.tex_mb),
                ..Evidence::default()
            },
        };
    }

    // Finally the frame's own time columns: the largest share above the
    // threshold wins, and a strict comparison keeps the earlier cause on a
    // tie (`GPU`, `wait`, `CPU prep`, `present`).
    let mut best: Option<Tag> = None;
    for (cause, value) in [
        (Cause::Gpu, frame.gpu_ms),
        (Cause::Wait, frame.gpu_wait_ms),
        (Cause::CpuPrep, frame.prep_ms),
        (Cause::Present, frame.present_ms),
    ] {
        let share = value / frame_ms;
        if share < TIMING_SHARE || best.as_ref().is_some_and(|b| share <= b.share) {
            continue;
        }
        let evidence = match cause {
            Cause::Gpu => Evidence {
                gpu_ms: Some(value),
                ..Evidence::default()
            },
            Cause::Wait => Evidence {
                gpu_wait_ms: Some(value),
                ..Evidence::default()
            },
            Cause::CpuPrep => Evidence {
                prep_ms: Some(value),
                ..Evidence::default()
            },
            _ => Evidence {
                present_ms: Some(value),
                ..Evidence::default()
            },
        };
        best = Some(Tag {
            cause,
            share,
            evidence,
        });
    }
    best.unwrap_or(Tag {
        cause: Cause::Unknown,
        share: 0.0,
        evidence: Evidence::default(),
    })
}

/// The summary over a whole run.
pub fn summarize(pacing: &[PacingRow], route: Option<&[RouteRow]>) -> Summary {
    let frames = pacing.len();
    let (mut t_min, mut t_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for row in pacing {
        t_min = t_min.min(row.t_ms);
        t_max = t_max.max(row.t_ms);
    }
    if frames == 0 {
        t_min = 0.0;
        t_max = 0.0;
    }
    let total: f64 = pacing.iter().map(|row| row.dt_ms).sum();
    let avg_fps = if total > 0.0 {
        frames as f64 * 1000.0 / total
    } else {
        0.0
    };
    let mut dts: Vec<f64> = pacing.iter().map(|row| row.dt_ms).collect();
    dts.sort_by(f64::total_cmp);
    let longest_spike_ms = dts.last().copied().unwrap_or(0.0);
    Summary {
        frames,
        duration_ms: t_max - t_min,
        t_min_ms: t_min,
        t_max_ms: t_max,
        avg_fps,
        median_ms: percentile(&dts, 50.0),
        p95_ms: percentile(&dts, 95.0),
        p99_ms: percentile(&dts, 99.0),
        longest_spike_ms,
        route: route.map(route_stats),
    }
}

/// The `top` slowest frames, slowest first; equal `dt_ms` puts the lower
/// frame number first (`--top` output is deterministic).
pub fn slowest(pacing: &[PacingRow], route: Option<&[RouteRow]>, top: usize) -> Vec<FrameReport> {
    let by_frame: HashMap<u64, &RouteRow> = route
        .into_iter()
        .flatten()
        .map(|row| (row.frame, row))
        .collect();
    let mut ordered: Vec<&PacingRow> = pacing.iter().collect();
    ordered.sort_by(|a, b| {
        b.dt_ms
            .total_cmp(&a.dt_ms)
            .then_with(|| a.frame.cmp(&b.frame))
    });
    ordered.truncate(top.min(ordered.len()));
    ordered
        .into_iter()
        .map(|row| {
            let joined = by_frame.get(&row.frame).copied();
            FrameReport {
                pacing: row.clone(),
                route: joined.cloned(),
                tag: tag(row, joined),
            }
        })
        .collect()
}

/// Nearest-rank percentile of already sorted values: the value at rank
/// `ceil(p/100 * n)`, clamped to the list.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil();
    let rank = (rank.max(1.0) as usize).min(sorted.len());
    sorted[rank - 1]
}

fn route_stats(route: &[RouteRow]) -> RouteStats {
    RouteStats {
        ok_false: route.iter().filter(|row| !row.ok).count(),
        dropped: route.iter().map(|row| row.dropped).sum(),
        psos: route.iter().map(|row| row.psos).sum(),
        mesh: route.iter().map(|row| row.mesh).sum(),
        submits: route.iter().map(|row| row.submits).sum(),
    }
}

/// Parses the pacing CSV in `text`, skipping (and counting) malformed lines.
pub fn parse_pacing(text: &str) -> Result<Parsed<PacingRow>> {
    let mut parsed = Parsed {
        rows: Vec::new(),
        skipped: 0,
    };
    for line in record_lines(text, PACING_HEADER)? {
        if line.trim().is_empty() {
            continue;
        }
        match pacing_row(line) {
            Some(row) => parsed.rows.push(row),
            None => parsed.skipped += 1,
        }
    }
    Ok(parsed)
}

/// Parses the route-gate CSV in `text`, skipping (and counting) malformed
/// lines.
pub fn parse_route(text: &str) -> Result<Parsed<RouteRow>> {
    let mut parsed = Parsed {
        rows: Vec::new(),
        skipped: 0,
    };
    for line in record_lines(text, ROUTE_HEADER)? {
        if line.trim().is_empty() {
            continue;
        }
        match route_row(line) {
            Some(row) => parsed.rows.push(row),
            None => parsed.skipped += 1,
        }
    }
    Ok(parsed)
}

/// `text`'s lines after a header that must be exactly `expected`; an empty
/// file or another header is an error (the caller names the file).
fn record_lines<'a>(text: &'a str, expected: &str) -> Result<impl Iterator<Item = &'a str>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        bail!("the file is empty: expected the header `{expected}`");
    }
    let mut lines = text.lines();
    let header = lines.next().unwrap_or_default().trim();
    if header != expected {
        bail!("header mismatch: expected `{expected}`, found `{header}`");
    }
    Ok(lines)
}

fn pacing_row(line: &str) -> Option<PacingRow> {
    let fields: Vec<&str> = line.split(',').map(str::trim).collect();
    let [
        frame,
        t_ms,
        dt_ms,
        prep_ms,
        gpu_wait_ms,
        gpu_ms,
        present_ms,
        draws,
    ] = fields[..]
    else {
        return None;
    };
    Some(PacingRow {
        frame: int(frame)?,
        t_ms: num(t_ms)?,
        dt_ms: num(dt_ms)?,
        prep_ms: num(prep_ms)?,
        gpu_wait_ms: num(gpu_wait_ms)?,
        gpu_ms: num(gpu_ms)?,
        present_ms: num(present_ms)?,
        draws: int(draws)?,
    })
}

fn route_row(line: &str) -> Option<RouteRow> {
    let fields: Vec<&str> = line.split(',').map(str::trim).collect();
    let [
        frame,
        t_ms,
        dt_ms,
        ok,
        draws,
        mesh,
        submits,
        psos,
        pipe_making,
        dropped,
        tex,
        tex_waiting,
        tex_away,
        tex_mb,
    ] = fields[..]
    else {
        return None;
    };
    Some(RouteRow {
        frame: int(frame)?,
        t_ms: num(t_ms)?,
        dt_ms: num(dt_ms)?,
        ok: match ok {
            "0" => false,
            "1" => true,
            _ => return None,
        },
        draws: int(draws)?,
        mesh: int(mesh)?,
        submits: int(submits)?,
        psos: int(psos)?,
        pipe_making: num(pipe_making)?,
        dropped: int(dropped)?,
        tex: int(tex)?,
        tex_waiting: int(tex_waiting)?,
        tex_away: int(tex_away)?,
        tex_mb: num(tex_mb)?,
    })
}

/// An unsigned CSV integer.
fn int(text: &str) -> Option<u64> {
    text.parse().ok()
}

/// A finite CSV float.
fn num(text: &str) -> Option<f64> {
    let value: f64 = text.parse().ok()?;
    value.is_finite().then_some(value)
}

fn evidence_text(frame: &FrameReport) -> String {
    let tag = &frame.tag;
    let share = format!("{:.0}% of frame", tag.share * 100.0);
    match tag.cause {
        Cause::Pso => {
            let mut parts = Vec::new();
            if let Some(ms) = tag.evidence.pipe_making {
                parts.push(format!("pipe_making {ms:.2} ms"));
            }
            if let Some(psos) = tag.evidence.psos {
                parts.push(format!("psos {psos}"));
            }
            format!("{} ({share})", parts.join(", "))
        }
        Cause::TextureLoad => format!(
            "tex_waiting {}, tex_away {}, tex_mb {:.1} MB ({share})",
            tag.evidence.tex_waiting.unwrap_or(0),
            tag.evidence.tex_away.unwrap_or(0),
            tag.evidence.tex_mb.unwrap_or(0.0)
        ),
        Cause::Gpu => format!(
            "gpu_ms {:.2} ms ({share})",
            tag.evidence.gpu_ms.unwrap_or(0.0)
        ),
        Cause::Wait => format!(
            "gpu_wait_ms {:.2} ms ({share})",
            tag.evidence.gpu_wait_ms.unwrap_or(0.0)
        ),
        Cause::CpuPrep => format!(
            "prep_ms {:.2} ms ({share})",
            tag.evidence.prep_ms.unwrap_or(0.0)
        ),
        Cause::Present => format!(
            "present_ms {:.2} ms ({share})",
            tag.evidence.present_ms.unwrap_or(0.0)
        ),
        Cause::Unknown => "no column above its threshold".to_owned(),
    }
}

fn frame_json(frame: &FrameReport) -> String {
    let pacing = &frame.pacing;
    let route = match &frame.route {
        Some(route) => format!(
            "{{\"ok\": {}, \"draws\": {}, \"mesh\": {}, \"submits\": {}, \"psos\": {}, \"pipe_making\": {}, \"dropped\": {}, \"tex\": {}, \"tex_waiting\": {}, \"tex_away\": {}, \"tex_mb\": {}}}",
            route.ok,
            route.draws,
            route.mesh,
            route.submits,
            route.psos,
            json_num(route.pipe_making),
            route.dropped,
            route.tex,
            route.tex_waiting,
            route.tex_away,
            json_num(route.tex_mb)
        ),
        None => "null".to_owned(),
    };
    let mut evidence = Vec::new();
    if let Some(value) = frame.tag.evidence.pipe_making {
        evidence.push(format!("\"pipe_making\": {}", json_num(value)));
    }
    if let Some(value) = frame.tag.evidence.psos {
        evidence.push(format!("\"psos\": {value}"));
    }
    if let Some(value) = frame.tag.evidence.tex_waiting {
        evidence.push(format!("\"tex_waiting\": {value}"));
    }
    if let Some(value) = frame.tag.evidence.tex_away {
        evidence.push(format!("\"tex_away\": {value}"));
    }
    if let Some(value) = frame.tag.evidence.tex_mb {
        evidence.push(format!("\"tex_mb\": {}", json_num(value)));
    }
    if let Some(value) = frame.tag.evidence.gpu_ms {
        evidence.push(format!("\"gpu_ms\": {}", json_num(value)));
    }
    if let Some(value) = frame.tag.evidence.gpu_wait_ms {
        evidence.push(format!("\"gpu_wait_ms\": {}", json_num(value)));
    }
    if let Some(value) = frame.tag.evidence.prep_ms {
        evidence.push(format!("\"prep_ms\": {}", json_num(value)));
    }
    if let Some(value) = frame.tag.evidence.present_ms {
        evidence.push(format!("\"present_ms\": {}", json_num(value)));
    }
    format!(
        "{{\"frame\": {}, \"t_ms\": {}, \"dt_ms\": {}, \"prep_ms\": {}, \"gpu_wait_ms\": {}, \"gpu_ms\": {}, \"present_ms\": {}, \"draws\": {}, \"route\": {route}, \"tag\": {}, \"share\": {}, \"evidence\": {{{}}}}}",
        pacing.frame,
        json_num(pacing.t_ms),
        json_num(pacing.dt_ms),
        json_num(pacing.prep_ms),
        json_num(pacing.gpu_wait_ms),
        json_num(pacing.gpu_ms),
        json_num(pacing.present_ms),
        pacing.draws,
        json_string(frame.tag.cause.as_str()),
        json_num(frame.tag.share),
        evidence.join(", ")
    )
}

/// A JSON number for `value` (finite by construction: every parsed float is
/// checked finite and the shares are ratios of finite values).
fn json_num(value: f64) -> String {
    format!("{value}")
}

/// `text` as a JSON string: quotes, backslashes, control characters escaped.
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `cargo xtask scorecard <PACING> [--route <ROUTE>] [--top N] [--json]`.
pub fn run(pacing_path: &Path, route_path: Option<&Path>, top: usize, json: bool) -> Result<()> {
    let pacing_text = read(pacing_path)?;
    let pacing = parse_pacing(&pacing_text)
        .with_context(|| format!("reading the pacing CSV {}", pacing_path.display()))?;
    let route = match route_path {
        Some(path) => {
            let text = read(path)?;
            Some((
                path.to_path_buf(),
                parse_route(&text)
                    .with_context(|| format!("reading the route-gate CSV {}", path.display()))?,
            ))
        }
        None => None,
    };
    let report = Report {
        pacing_path: pacing_path.to_path_buf(),
        pacing_skipped: pacing.skipped,
        route_path: route.as_ref().map(|(path, _)| path.clone()),
        route_frames: route.as_ref().map_or(0, |(_, parsed)| parsed.rows.len()),
        route_skipped: route.as_ref().map_or(0, |(_, parsed)| parsed.skipped),
        summary: summarize(
            &pacing.rows,
            route.as_ref().map(|(_, parsed)| parsed.rows.as_slice()),
        ),
        frames: slowest(
            &pacing.rows,
            route.as_ref().map(|(_, parsed)| parsed.rows.as_slice()),
            top,
        ),
    };
    if json {
        println!("{}", report.json());
    } else {
        print!("{}", report.text());
    }
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pacing(text: &str) -> Vec<PacingRow> {
        parse_pacing(text).unwrap().rows
    }

    fn route(text: &str) -> Vec<RouteRow> {
        parse_route(text).unwrap().rows
    }

    fn frame(frame: u64, dt_ms: f64) -> PacingRow {
        PacingRow {
            frame,
            t_ms: frame as f64 * dt_ms,
            dt_ms,
            prep_ms: 0.0,
            gpu_wait_ms: 0.0,
            gpu_ms: 0.0,
            present_ms: 0.0,
            draws: 0,
        }
    }

    fn route_row(frame: u64) -> RouteRow {
        RouteRow {
            frame,
            t_ms: 0.0,
            dt_ms: 0.0,
            ok: true,
            draws: 0,
            mesh: 0,
            submits: 0,
            psos: 0,
            pipe_making: 0.0,
            dropped: 0,
            tex: 0,
            tex_waiting: 0,
            tex_away: 0,
            tex_mb: 0.0,
        }
    }

    #[test]
    fn pacing_rows_parse_and_malformed_lines_are_counted() {
        let text = format!(
            "{PACING_HEADER}\n\
             1,0.0,16.5,1.0,2.0,10.0,3.0,1200\n\
             \n\
             2,16.5,50.0,4.0,0.5,40.0,5.0,900\n\
             not a row\n\
             3,66.5\n\
             4,x,10.0,0,0,0,0,1\n\
             5,76.5,10.0,0,0,0,0,1\n"
        );
        let parsed = parse_pacing(&text).unwrap();
        assert_eq!(parsed.skipped, 3, "{:?}", parsed.rows);
        assert_eq!(parsed.rows.len(), 3);
        assert_eq!(
            parsed.rows[0],
            PacingRow {
                frame: 1,
                t_ms: 0.0,
                dt_ms: 16.5,
                prep_ms: 1.0,
                gpu_wait_ms: 2.0,
                gpu_ms: 10.0,
                present_ms: 3.0,
                draws: 1200,
            }
        );
        assert_eq!(parsed.rows[1].frame, 2);
        assert_eq!(parsed.rows[2].frame, 5);
        // A BOM and CRLF line endings are what a spreadsheet writes.
        let windows = format!("\u{feff}{PACING_HEADER}\r\n1,0,1,0,0,0,0,0\r\n");
        assert_eq!(parse_pacing(&windows).unwrap().rows.len(), 1);
    }

    #[test]
    fn route_rows_parse_with_ok_as_zero_or_one() {
        let text = format!(
            "{ROUTE_HEADER}\n\
             7,0.0,16.0,1,100,800,4,2,3.5,1,900,2,0,12.5\n\
             8,16.0,20.0,0,90,700,3,0,0.0,0,800,0,1,64.0\n"
        );
        let parsed = parse_route(&text).unwrap();
        assert_eq!(parsed.skipped, 0);
        assert!(parsed.rows[0].ok);
        assert!(!parsed.rows[1].ok);
        assert_eq!(parsed.rows[0].pipe_making, 3.5);
        assert_eq!(parsed.rows[1].tex_mb, 64.0);
        // `ok` is 0/1 only: anything else is a malformed line.
        let bad = format!("{ROUTE_HEADER}\n1,0,1,2,0,0,0,0,0,0,0,0,0,0\n");
        assert_eq!(parse_route(&bad).unwrap().skipped, 1);
    }

    #[test]
    fn empty_and_header_mismatch_files_are_errors() {
        let empty = parse_pacing("").unwrap_err().to_string();
        assert!(empty.contains("empty"), "{empty}");
        let whitespace = parse_route(" \n\r\n").unwrap_err().to_string();
        assert!(whitespace.contains("empty"), "{whitespace}");
        let mismatch = parse_pacing("frame,dt_ms\n1,2\n").unwrap_err().to_string();
        assert!(mismatch.contains("header mismatch"), "{mismatch}");
        assert!(mismatch.contains(PACING_HEADER), "{mismatch}");
        let route_mismatch = parse_route(PACING_HEADER).unwrap_err().to_string();
        assert!(route_mismatch.contains(ROUTE_HEADER), "{route_mismatch}");
        // A header with no rows is an empty run, not an error.
        let only_header = parse_pacing(PACING_HEADER).unwrap();
        assert!(only_header.rows.is_empty());
    }

    #[test]
    fn route_rows_join_to_pacing_rows_by_frame() {
        let pacing = pacing(&format!(
            "{PACING_HEADER}\n1,0,10,0,0,0,0,0\n2,10,20,0,0,0,0,0\n3,30,30,0,0,0,0,0\n"
        ));
        let route = route(&format!(
            "{ROUTE_HEADER}\n2,10,20,1,1,2,3,4,0.0,0,0,0,0,0\n9,60,30,0,0,0,0,0,0,0,0,0,0,0\n"
        ));
        let slowest = super::slowest(&pacing, Some(&route), 3);
        assert_eq!(
            slowest.iter().map(|f| f.pacing.frame).collect::<Vec<_>>(),
            [3, 2, 1]
        );
        // Frame 2 is in both files; 1 and 3 are only paced.
        assert!(slowest[0].route.is_none());
        assert_eq!(slowest[1].route.as_ref().unwrap().mesh, 2);
        assert!(slowest[2].route.is_none());
        // Route rows with no pacing row are still in the totals.
        let summary = super::summarize(&pacing, Some(&route));
        assert_eq!(summary.route.as_ref().unwrap().ok_false, 1);
        // No route file: no route totals, and frames still tag from pacing.
        assert!(super::summarize(&pacing, None).route.is_none());
    }

    #[test]
    fn each_cause_is_selected_by_its_evidence() {
        // PSO: pipeline-making time, even when the GPU is also busy.
        let mut pso = frame(1, 100.0);
        pso.gpu_ms = 80.0;
        let mut route = route_row(1);
        route.pipe_making = 10.0;
        route.psos = 3;
        assert_eq!(tag(&pso, Some(&route)).cause, Cause::Pso);
        assert_eq!(tag(&pso, Some(&route)).evidence.pipe_making, Some(10.0));

        // The same, from the count alone, when no time was recorded.
        let mut counted = route_row(2);
        counted.psos = PSO_COUNT;
        assert_eq!(tag(&frame(2, 100.0), Some(&counted)).cause, Cause::Pso);

        // texture-load: a texture waiting outranks a big GPU share.
        let mut gpu_frame = frame(3, 100.0);
        gpu_frame.gpu_ms = 80.0;
        let mut texture = route_row(3);
        texture.tex_waiting = 2;
        assert_eq!(tag(&gpu_frame, Some(&texture)).cause, Cause::TextureLoad);

        // GPU: most of the frame is the GPU command buffer.
        let mut gpu = frame(4, 100.0);
        gpu.gpu_ms = 70.0;
        assert_eq!(tag(&gpu, None).cause, Cause::Gpu);

        // wait: most of the frame is waiting on the GPU.
        let mut wait = frame(5, 100.0);
        wait.gpu_wait_ms = 70.0;
        assert_eq!(tag(&wait, None).cause, Cause::Wait);

        // CPU prep: most of the frame is the CPU preparing the frame.
        let mut prep = frame(6, 100.0);
        prep.prep_ms = 70.0;
        assert_eq!(tag(&prep, None).cause, Cause::CpuPrep);

        // present: most of the frame is the present call.
        let mut present = frame(7, 100.0);
        present.present_ms = 70.0;
        assert_eq!(tag(&present, None).cause, Cause::Present);

        // unknown: nothing reaches its threshold.
        let mut quiet = frame(8, 100.0);
        quiet.gpu_ms = 10.0;
        quiet.prep_ms = 5.0;
        assert_eq!(tag(&quiet, None).cause, Cause::Unknown);
    }

    #[test]
    fn the_largest_share_wins_and_a_tie_keeps_the_earlier_cause() {
        // GPU and wait are both at half the frame: `GPU` comes first.
        let mut tied = frame(1, 100.0);
        tied.gpu_ms = 50.0;
        tied.gpu_wait_ms = 50.0;
        let chosen = tag(&tied, None);
        assert_eq!(chosen.cause, Cause::Gpu);
        assert!((chosen.share - 0.5).abs() < 1e-9);
        // A larger wait share wins over a smaller GPU one.
        let mut larger = frame(2, 100.0);
        larger.gpu_ms = 40.0;
        larger.gpu_wait_ms = 60.0;
        assert_eq!(tag(&larger, None).cause, Cause::Wait);
        // A timing column under the threshold is not evidence: 30% is quiet.
        let mut under = frame(3, 100.0);
        under.gpu_ms = 30.0;
        assert_eq!(tag(&under, None).cause, Cause::Unknown);
        // A zero-length frame does not divide by zero.
        let mut zero = frame(4, 0.0);
        zero.gpu_ms = 0.2;
        assert_eq!(tag(&zero, None).cause, Cause::Unknown);
    }

    #[test]
    fn summary_figures_are_from_dt_ms() {
        let rows = pacing(&format!(
            "{PACING_HEADER}\n\
             1,1000,10,0,0,0,0,0\n\
             2,1010,20,0,0,0,0,0\n\
             3,1030,30,0,0,0,0,0\n\
             4,1060,40,0,0,0,0,0\n"
        ));
        let summary = summarize(&rows, None);
        assert_eq!(summary.frames, 4);
        assert_eq!(summary.duration_ms, 60.0);
        assert_eq!(summary.t_min_ms, 1000.0);
        assert_eq!(summary.t_max_ms, 1060.0);
        // 1000 / mean(10, 20, 30, 40) = 1000 / 25
        assert!((summary.avg_fps - 40.0).abs() < 1e-9);
        assert_eq!(summary.median_ms, 20.0);
        assert_eq!(summary.p95_ms, 40.0);
        assert_eq!(summary.p99_ms, 40.0);
        assert_eq!(summary.longest_spike_ms, 40.0);
        // An empty run is all zeros.
        let empty = summarize(&[], None);
        assert_eq!(
            (empty.frames, empty.duration_ms, empty.avg_fps),
            (0, 0.0, 0.0)
        );
        assert_eq!(empty.longest_spike_ms, 0.0);
    }

    #[test]
    fn top_n_is_slowest_first_and_ties_break_on_frame_number() {
        let rows = pacing(&format!(
            "{PACING_HEADER}\n\
             5,0,50,0,0,0,0,0\n\
             2,0,90,0,0,0,0,0\n\
             9,0,90,0,0,0,0,0\n\
             1,0,10,0,0,0,0,0\n"
        ));
        let top = slowest(&rows, None, 3);
        assert_eq!(
            top.iter().map(|f| f.pacing.frame).collect::<Vec<_>>(),
            [2, 9, 5]
        );
        assert_eq!(slowest(&rows, None, 0).len(), 0);
        assert_eq!(slowest(&rows, None, 99).len(), 4);
    }

    #[test]
    fn json_is_well_formed_and_has_the_summary_and_frames() {
        let report = Report {
            pacing_path: PathBuf::from(r"C:\logs\pacing.csv"),
            pacing_skipped: 2,
            route_path: Some(PathBuf::from("route.csv")),
            route_frames: 1,
            route_skipped: 0,
            summary: summarize(
                &pacing(&format!(
                    "{PACING_HEADER}\n1,0,100,0,0,90,5,10\n2,100,10,0,0,1,0,10\n"
                )),
                Some(&route(&format!(
                    "{ROUTE_HEADER}\n1,0,100,0,1,2,3,4,80.0,1,5,0,0,0\n"
                ))),
            ),
            frames: slowest(
                &pacing(&format!(
                    "{PACING_HEADER}\n1,0,100,0,0,90,5,10\n2,100,10,0,0,1,0,10\n"
                )),
                Some(&route(&format!(
                    "{ROUTE_HEADER}\n1,0,100,0,1,2,3,4,80.0,1,5,0,0,0\n"
                ))),
                1,
            ),
        };
        let json = report.json();
        assert!(json.starts_with("{\n"), "{json}");
        assert!(json.trim_end().ends_with('}'), "{json}");
        assert!(json.contains(r#""path": "C:\\logs\\pacing.csv""#), "{json}");
        assert!(json.contains("\"summary\":"), "{json}");
        assert!(json.contains("\"frames\": 2"), "{json}");
        assert!(json.contains("\"longest_spike_ms\": 100"), "{json}");
        assert!(json.contains("\"ok_false\": 1"), "{json}");
        assert!(json.contains("\"dropped\": 1"), "{json}");
        assert!(json.contains("\"tag\": \"PSO\""), "{json}");
        assert!(json.contains("\"share\":"), "{json}");
        assert!(json.contains("\"pipe_making\": 80"), "{json}");
        // `json_string` escapes the characters that would break a string.
        assert_eq!(json_string("a\"b\\c\nd\te"), r#""a\"b\\c\nd\te""#);
        assert_eq!(json_string("\u{1}"), r#""\u0001""#);
    }

    /// One xorshift64 step; deterministic so a fuzz failure is reproducible.
    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn random_bytes(state: &mut u64, len: usize) -> Vec<u8> {
        (0..len).map(|_| (xorshift(state) >> 24) as u8).collect()
    }

    #[test]
    fn random_bytes_never_panic_the_parsers() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        // Some seeds look like real CSVs (header then chaos) to reach deeper.
        for _ in 0..300 {
            let len = (xorshift(&mut state) % 400) as usize;
            let bytes = random_bytes(&mut state, len);
            let text = String::from_utf8_lossy(&bytes);
            let _ = parse_pacing(&text);
            let _ = parse_route(&text);
        }
        for _ in 0..100 {
            let chaos = String::from_utf8_lossy(&random_bytes(&mut state, 200)).into_owned();
            let paced = format!("{PACING_HEADER}\n{chaos}");
            let routed = format!("{ROUTE_HEADER}\n{chaos}");
            let pacing = parse_pacing(&paced).unwrap();
            let route = parse_route(&routed).unwrap();
            let _ = summarize(&pacing.rows, Some(&route.rows));
            let _ = slowest(&pacing.rows, Some(&route.rows), 5);
        }
    }
}
