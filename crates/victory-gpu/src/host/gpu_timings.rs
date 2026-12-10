//! Release-safe, pipeline-run coalesced GPU timestamp profiler (`VICTORY_GPU_TIMINGS=1`;
//! off by default with zero allocation and a single relaxed `OnceLock` check).
//!
//! Each `HostList` lazily creates one small timestamp `ID3D12QueryHeap` and a
//! persistently mapped `READBACK` buffer when `VICTORY_GPU_TIMINGS=1`. Timestamps
//! are emitted only on pipeline/tag transitions (not per draw), keeping query
//! counts low (~300-600 spans/frame) and avoiding per-draw end-of-pipe bubbles.
//! Results are harvested asynchronously on `HostList::reset` / `Drop` after GPU
//! completion and summarized every few seconds into category totals and a
//! ranking of passes by GPU time and share of the frame. A pass is one
//! pipeline label, so the ranking names the pass to rewrite; the share says
//! whether it is worth rewriting before any GPU-limited scene is measured.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Maximum timestamp queries per command list (`MAX_QUERIES - 1` spans).
const MAX_QUERIES: u32 = 512;

/// Reject obviously bogus intervals (clock wrap or multi-second stalls).
const MAX_SPAN_NS: u64 = 500_000_000;

/// Whether release GPU timestamp profiling is enabled (`VICTORY_GPU_TIMINGS=1`).
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_TIMINGS").is_some_and(|v| v == "1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Cat {
    Compute = 0,
    Mesh = 1,
    Vertex = 2,
    IndirectClamp = 3,
    Epilogue = 4,
    Other = 5,
}

const NUM_CATS: usize = 6;

fn categorize(label: &str) -> Cat {
    match label {
        "indirect_clamp" => Cat::IndirectClamp,
        "list_epilogue" => Cat::Epilogue,
        s if s.starts_with("[compute") => Cat::Compute,
        s if s.starts_with("[mesh") => Cat::Mesh,
        s if s.starts_with("[vertex") => Cat::Vertex,
        _ => Cat::Other,
    }
}

#[inline]
fn ticks_to_ns(ticks: u64, freq: u64) -> u64 {
    if ticks == 0 || freq == 0 {
        return 0;
    }
    ((u128::from(ticks) * 1_000_000_000u128) / u128::from(freq)) as u64
}

/// `part_ns` as a percentage of `whole_ns`: 0 when the wall time is unmeasured
/// rather than NaN.
fn share_pct(part_ns: u64, whole_ns: u64) -> f64 {
    if whole_ns == 0 {
        0.0
    } else {
        part_ns as f64 * 100.0 / whole_ns as f64
    }
}

/// One pipeline label in the per-frame GPU pass ranking.
#[derive(Clone, Debug, PartialEq)]
struct RankedPass {
    label: String,
    per_frame_ms: f64,
    share_pct: f64,
    spans_per_frame: f64,
}

/// Most passes one ranking line prints.
const TOP_PASSES: usize = 25;

/// Ranks the window's `by_label` (`ns`, `spans`) by total GPU time and converts
/// each entry to ms/frame and a share of the frames' wall time (`wall_ns`, the
/// summed present-to-present time of the same frames). `frames` is the number
/// the totals were gathered over. Ties break by label so the line is stable
/// across reports.
fn rank_passes(by_label: &HashMap<String, (u64, u64)>, frames: f64, wall_ns: u64) -> Vec<RankedPass> {
    if !frames.is_finite() || frames <= 0.0 {
        return Vec::new();
    }
    let mut ranked: Vec<RankedPass> = by_label
        .iter()
        .map(|(label, &(ns, spans))| RankedPass {
            label: label.clone(),
            per_frame_ms: ns as f64 / frames / 1_000_000.0,
            share_pct: share_pct(ns, wall_ns),
            spans_per_frame: spans as f64 / frames,
        })
        .collect();
    ranked.sort_unstable_by(|a, b| b.per_frame_ms.total_cmp(&a.per_frame_ms).then_with(|| a.label.cmp(&b.label)));
    ranked.truncate(TOP_PASSES);
    ranked
}

struct SpanState {
    labels: Vec<String>,
    resolved_queries: u32,
    submitted: bool,
}

/// Per-`HostList` GPU timestamp heap + persistently mapped readback buffer.
pub(crate) struct ListTimer {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    mapped: usize,
    state: Mutex<SpanState>,
}

// SAFETY: `ID3D12QueryHeap` and `ID3D12Resource` are free-threaded D3D12 COM
// objects; `mapped` points to the persistently mapped `readback` buffer alive
// until `Drop` unmaps it, and `state` is guarded by a `Mutex`.
unsafe impl Send for ListTimer {}
unsafe impl Sync for ListTimer {}

impl Drop for ListTimer {
    fn drop(&mut self) {
        if self.mapped != 0 {
            // SAFETY: `readback` was mapped once in `ListTimer::new`.
            unsafe { self.readback.Unmap(0, None) };
            self.mapped = 0;
        }
    }
}

impl ListTimer {
    pub(crate) fn new(device: &ID3D12Device) -> Option<Self> {
        let mut heap: Option<ID3D12QueryHeap> = None;
        let mut readback: Option<ID3D12Resource> = None;
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(MAX_QUERIES) * 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        // SAFETY: plain D3D12 query heap and readback buffer creation + persistent map.
        unsafe {
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: MAX_QUERIES,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .ok()?;
            device
                .CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut readback,
                )
                .ok()?;
            let heap = heap?;
            let readback = readback?;
            let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let empty = D3D12_RANGE { Begin: 0, End: 0 };
            readback.Map(0, Some(&empty), Some(&mut ptr)).ok()?;
            Some(Self {
                heap,
                readback,
                mapped: ptr as usize,
                state: Mutex::new(SpanState {
                    labels: Vec::with_capacity(32),
                    resolved_queries: 0,
                    submitted: false,
                }),
            })
        }
    }

    /// Starts a new coalesced GPU timestamp span if `label` differs from the
    /// active span on this command list.
    pub(crate) fn mark(&self, list: &ID3D12GraphicsCommandList, label: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.labels.last().is_some_and(|last| last == label) {
            return;
        }
        let idx = state.labels.len() as u32;
        if idx + 1 >= MAX_QUERIES {
            return;
        }
        // SAFETY: open command list and live timestamp query heap within bounds.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, idx) };
        state.labels.push(label.to_owned());
    }

    /// Emits the closing timestamp and resolves all recorded queries into the
    /// persistently mapped readback buffer before `ID3D12GraphicsCommandList::Close`.
    pub(crate) fn finish(&self, list: &ID3D12GraphicsCommandList) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let n = state.labels.len() as u32;
        if n == 0 {
            state.resolved_queries = 0;
            return;
        }
        let total = n + 1;
        // SAFETY: open command list; `total <= MAX_QUERIES` and `readback` holds `MAX_QUERIES * 8` bytes.
        unsafe {
            list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, n);
            list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, total, &self.readback, 0);
        }
        state.resolved_queries = total;
    }

    /// Notes that the owning `HostList` was submitted to the host Direct queue.
    pub(crate) fn mark_submitted(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.submitted = true;
    }

    /// Harvests completed GPU timestamps after the list has finished executing
    /// on the GPU (called from `HostList::reset` or `Drop`) and resets span state.
    pub(crate) fn harvest(&self, freq: u64) {
        let (labels, resolved, submitted) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let labels = std::mem::take(&mut state.labels);
            let resolved = std::mem::replace(&mut state.resolved_queries, 0);
            let submitted = std::mem::replace(&mut state.submitted, false);
            (labels, resolved, submitted)
        };
        if !submitted || resolved < 2 || freq == 0 || self.mapped == 0 {
            return;
        }
        let count = (resolved as usize).min(MAX_QUERIES as usize);
        // SAFETY: GPU execution for this list has completed before `reset`/`Drop`,
        // and `mapped` is persistently mapped for `MAX_QUERIES` `u64` entries.
        let stamps = unsafe { std::slice::from_raw_parts(self.mapped as *const u64, count) };
        let mut agg = AGG.lock().unwrap_or_else(|e| e.into_inner());
        let agg = agg.get_or_insert_with(Aggregator::new);
        let spans = labels.len().min(count.saturating_sub(1));
        for i in 0..spans {
            let ticks = stamps[i + 1].saturating_sub(stamps[i]);
            let ns = ticks_to_ns(ticks, freq);
            if ns == 0 || ns > MAX_SPAN_NS {
                continue;
            }
            let label = &labels[i];
            let cat = categorize(label);
            agg.cat_ns[cat as usize] += ns;
            agg.total_ns += ns;
            let entry = agg.by_label.entry(label.clone()).or_insert((0, 0));
            entry.0 += ns;
            entry.1 += 1;
        }
        agg.lists_harvested += 1;
    }
}

struct Aggregator {
    cat_ns: [u64; NUM_CATS],
    total_ns: u64,
    /// Summed wall time of the frames in this window, in ns: the denominator
    /// for each pass's share of the frame.
    wall_ns: u64,
    lists_harvested: u64,
    frames_acc: f64,
    by_label: HashMap<String, (u64, u64)>,
    last_report: Instant,
}

impl Aggregator {
    fn new() -> Self {
        Self {
            cat_ns: [0; NUM_CATS],
            total_ns: 0,
            wall_ns: 0,
            lists_harvested: 0,
            frames_acc: 0.0,
            by_label: HashMap::new(),
            last_report: Instant::now(),
        }
    }
}

static AGG: Mutex<Option<Aggregator>> = Mutex::new(None);

/// Periodically logs aggregated per-frame GPU category totals and the ranking of
/// passes by GPU time and share of the frame.
///
/// `frames` and `frame_ms` are the presenting meter's frame count and average
/// frame time for the interval since the last call; their product is the wall
/// time the pass shares are taken from. A pass that runs from several command
/// lists or queues is summed, so a GPU busy total can exceed the frame.
pub(crate) fn line(frames: f64, frame_ms: f64) {
    if !on() {
        return;
    }
    let snapshot = {
        let mut guard = AGG.lock().unwrap_or_else(|e| e.into_inner());
        let agg = guard.get_or_insert_with(Aggregator::new);
        agg.frames_acc += frames;
        if frames.is_finite() && frames > 0.0 && frame_ms.is_finite() && frame_ms > 0.0 {
            agg.wall_ns = agg.wall_ns.saturating_add((frames * frame_ms * 1_000_000.0) as u64);
        }
        let elapsed = agg.last_report.elapsed().as_secs_f64();
        if elapsed < 5.0 && !(elapsed >= 3.0 && agg.frames_acc >= 60.0) {
            return;
        }
        if agg.lists_harvested == 0 || agg.frames_acc <= 0.0 {
            agg.last_report = Instant::now();
            return;
        }
        let snap = (
            agg.frames_acc,
            agg.lists_harvested,
            agg.total_ns,
            agg.wall_ns,
            agg.cat_ns,
            std::mem::take(&mut agg.by_label),
        );
        agg.cat_ns = [0; NUM_CATS];
        agg.total_ns = 0;
        agg.wall_ns = 0;
        agg.lists_harvested = 0;
        agg.frames_acc = 0.0;
        agg.last_report = Instant::now();
        snap
    };
    let (frames_acc, lists, total_ns, wall_ns, cats, by_label) = snapshot;
    let to_ms = |ns: u64| (ns as f64) / (frames_acc * 1_000_000.0);
    let wall_ms = wall_ns as f64 / frames_acc / 1_000_000.0;
    tracing::info!(
        "gpu timings per frame (VICTORY_GPU_TIMINGS=1, {:.1} lists/f, {:.1} ms frames): total {:.2} ms ({:.1}% of frame time) | compute {:.2}, mesh {:.2}, vertex {:.2}, clamp {:.2}, epilogue {:.2}, other {:.2} ms",
        lists as f64 / frames_acc,
        wall_ms,
        to_ms(total_ns),
        share_pct(total_ns, wall_ns),
        to_ms(cats[Cat::Compute as usize]),
        to_ms(cats[Cat::Mesh as usize]),
        to_ms(cats[Cat::Vertex as usize]),
        to_ms(cats[Cat::IndirectClamp as usize]),
        to_ms(cats[Cat::Epilogue as usize]),
        to_ms(cats[Cat::Other as usize]),
    );
    let ranked = rank_passes(&by_label, frames_acc, wall_ns);
    if ranked.is_empty() {
        return;
    }
    let mut top = String::new();
    for (idx, pass) in ranked.iter().enumerate() {
        if idx > 0 {
            top.push_str(" | ");
        }
        use std::fmt::Write;
        let _ = write!(
            top,
            "{}. {} {:.2}ms ({:.1}% of frame, {:.1}x)",
            idx + 1,
            pass.label,
            pass.per_frame_ms,
            pass.share_pct,
            pass.spans_per_frame
        );
    }
    tracing::info!("gpu timings top {} passes (ms/frame, share of frame time): {top}", ranked.len());
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Cat, TOP_PASSES, categorize, rank_passes, share_pct, ticks_to_ns};

    #[test]
    fn categorize_and_convert_ticks_accurately() {
        assert_eq!(categorize("[compute abcdef]"), Cat::Compute);
        assert_eq!(categorize("[mesh 1234, pixel 5678]"), Cat::Mesh);
        assert_eq!(categorize("[vertex 1234, pixel 5678]"), Cat::Vertex);
        assert_eq!(categorize("indirect_clamp"), Cat::IndirectClamp);
        assert_eq!(categorize("list_epilogue"), Cat::Epilogue);
        assert_eq!(categorize("misc"), Cat::Other);

        // 100 MHz clock: 100,000 ticks = 1 ms = 1,000,000 ns
        assert_eq!(ticks_to_ns(100_000, 100_000_000), 1_000_000);
        // 1 GHz clock with large 64-bit tick count (must not overflow u64 intermediate)
        assert_eq!(ticks_to_ns(25_000_000_000, 1_000_000_000), 25_000_000_000);
        assert_eq!(ticks_to_ns(0, 100_000_000), 0);
        assert_eq!(ticks_to_ns(100, 0), 0);
    }

    #[test]
    fn ranks_passes_by_gpu_time_and_share_of_the_frame() {
        let mut by_label = HashMap::new();
        // 10 frames at 20 ms of wall time each = 200 ms of frame time.
        by_label.insert("pixel_pass".to_owned(), (150_000_000u64, 20u64));
        by_label.insert("compute_pass".to_owned(), (50_000_000u64, 10u64));
        let ranked = rank_passes(&by_label, 10.0, 200_000_000);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].label, "pixel_pass");
        assert!((ranked[0].per_frame_ms - 15.0).abs() < 1e-9);
        assert!((ranked[0].share_pct - 75.0).abs() < 1e-9);
        assert!((ranked[0].spans_per_frame - 2.0).abs() < 1e-9);
        assert_eq!(ranked[1].label, "compute_pass");
        assert!((ranked[1].per_frame_ms - 5.0).abs() < 1e-9);
        assert!((ranked[1].share_pct - 25.0).abs() < 1e-9);
    }

    #[test]
    fn equal_passes_rank_stably_by_label() {
        let mut by_label = HashMap::new();
        for label in ["z", "a", "m"] {
            by_label.insert(label.to_owned(), (10_000_000u64, 1u64));
        }
        let ranked = rank_passes(&by_label, 1.0, 100_000_000);
        let labels: Vec<&str> = ranked.iter().map(|pass| pass.label.as_str()).collect();
        assert_eq!(labels, ["a", "m", "z"]);
    }

    #[test]
    fn ranking_is_bounded_and_never_divides_by_zero() {
        let mut by_label = HashMap::new();
        for i in 0..(TOP_PASSES + 5) {
            by_label.insert(format!("pass{i}"), (1_000_000u64 + i as u64, 1u64));
        }
        // No measured frame time: the shares are 0, not NaN, and the line keeps
        // only the top passes.
        let ranked = rank_passes(&by_label, 2.0, 0);
        assert_eq!(ranked.len(), TOP_PASSES);
        assert!(ranked.iter().all(|pass| pass.share_pct == 0.0));
        assert!(rank_passes(&by_label, 0.0, 0).is_empty());
        assert_eq!(share_pct(5, 0), 0.0);
        assert!((share_pct(5, 20) - 25.0).abs() < 1e-9);
    }
}
