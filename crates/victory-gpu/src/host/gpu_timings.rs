//! Release-safe, pipeline-run coalesced GPU timestamp profiler (`VICTORY_GPU_TIMINGS=1`;
//! off by default with zero allocation and a single relaxed `OnceLock` check).
//!
//! Each `HostList` lazily creates one small timestamp `ID3D12QueryHeap` and a
//! persistently mapped `READBACK` buffer when `VICTORY_GPU_TIMINGS=1`. Timestamps
//! are emitted only on pipeline/tag transitions (not per draw), keeping query
//! counts low (~300-600 spans/frame) and avoiding per-draw end-of-pipe bubbles.
//! Results are harvested asynchronously on `HostList::reset` / `Drop` after GPU
//! completion and summarized every few seconds into category totals and the
//! slowest PSOs per frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Maximum timestamp queries per command list (`MAX_QUERIES - 1` spans).
const MAX_QUERIES: u32 = 2048;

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

#[derive(Clone)]
enum SpanLabel {
    Static(&'static str),
    Arc(std::sync::Arc<str>),
    Owned(String),
}

impl SpanLabel {
    #[inline]
    fn as_str(&self) -> &str {
        match self {
            Self::Static(s) => s,
            Self::Arc(s) => s.as_ref(),
            Self::Owned(s) => s.as_str(),
        }
    }
}

struct SpanState {
    labels: Vec<SpanLabel>,
    resolved_queries: u32,
    submitted: bool,
}

const TIMER_POOL_MAX: usize = 768;
static TIMER_POOL: Mutex<Vec<std::sync::Arc<ListTimer>>> = Mutex::new(Vec::new());

/// Per-`HostList` GPU timestamp heap + persistently mapped readback buffer.
pub(crate) struct ListTimer {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    mapped: usize,
    dispatches: AtomicU32,
    indirects: AtomicU32,
    barriers: AtomicU32,
    last_label_ptr: AtomicUsize,
    last_label_len: AtomicUsize,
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
    pub(crate) fn take_or_new(device: &ID3D12Device) -> Option<std::sync::Arc<Self>> {
        if let Some(timer) = TIMER_POOL.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return Some(timer);
        }
        Self::new(device).map(std::sync::Arc::new)
    }

    pub(crate) fn recycle(timer: std::sync::Arc<Self>) {
        if std::sync::Arc::strong_count(&timer) != 1 {
            return;
        }
        timer.dispatches.store(0, Ordering::Relaxed);
        timer.indirects.store(0, Ordering::Relaxed);
        timer.barriers.store(0, Ordering::Relaxed);
        timer.last_label_ptr.store(0, Ordering::Relaxed);
        timer.last_label_len.store(0, Ordering::Relaxed);
        {
            let mut state = timer.state.lock().unwrap_or_else(|e| e.into_inner());
            state.labels.clear();
            state.resolved_queries = 0;
            state.submitted = false;
        }
        let mut pool = TIMER_POOL.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < TIMER_POOL_MAX {
            pool.push(timer);
        }
    }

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
                dispatches: AtomicU32::new(0),
                indirects: AtomicU32::new(0),
                barriers: AtomicU32::new(0),
                last_label_ptr: AtomicUsize::new(0),
                last_label_len: AtomicUsize::new(0),
                state: Mutex::new(SpanState {
                    labels: Vec::with_capacity(32),
                    resolved_queries: 0,
                    submitted: false,
                }),
            })
        }
    }

    #[inline]
    pub(crate) fn note_dispatch(&self) {
        self.dispatches.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn note_indirect(&self) {
        self.indirects.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn note_barrier(&self) {
        self.barriers.fetch_add(1, Ordering::Relaxed);
    }

    /// Starts a new coalesced GPU timestamp span if `label` differs from the
    /// active span on this command list (zero allocation for static tags).
    pub(crate) fn mark_static(&self, list: &ID3D12GraphicsCommandList, label: &'static str) {
        if self.last_label_ptr.load(Ordering::Relaxed) == label.as_ptr() as usize
            && self.last_label_len.load(Ordering::Relaxed) == label.len()
        {
            return;
        }
        self.mark_with(list, label, || SpanLabel::Static(label));
    }

    /// Starts a new coalesced GPU timestamp span for a shared pipeline name (`Arc<str>`).
    pub(crate) fn mark_arc(&self, list: &ID3D12GraphicsCommandList, label: &std::sync::Arc<str>) {
        let s = label.as_ref();
        if self.last_label_ptr.load(Ordering::Relaxed) == s.as_ptr() as usize
            && self.last_label_len.load(Ordering::Relaxed) == s.len()
        {
            return;
        }
        self.mark_with(list, s, || SpanLabel::Arc(std::sync::Arc::clone(label)));
    }

    /// Starts a new coalesced GPU timestamp span if `label` differs from the
    /// active span on this command list.
    #[allow(dead_code)]
    pub(crate) fn mark(&self, list: &ID3D12GraphicsCommandList, label: &str) {
        self.mark_with(list, label, || SpanLabel::Owned(label.to_owned()));
    }

    fn mark_with(
        &self,
        list: &ID3D12GraphicsCommandList,
        label_str: &str,
        make: impl FnOnce() -> SpanLabel,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.labels.last().is_some_and(|last| last.as_str() == label_str) {
            return;
        }
        let idx = state.labels.len() as u32;
        if idx + 1 >= MAX_QUERIES {
            return;
        }
        // SAFETY: open command list and live timestamp query heap within bounds.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, idx) };
        let built = make();
        match &built {
            SpanLabel::Static(s) => {
                self.last_label_ptr.store(s.as_ptr() as usize, Ordering::Relaxed);
                self.last_label_len.store(s.len(), Ordering::Relaxed);
            }
            SpanLabel::Arc(s) => {
                let st = s.as_ref();
                self.last_label_ptr.store(st.as_ptr() as usize, Ordering::Relaxed);
                self.last_label_len.store(st.len(), Ordering::Relaxed);
            }
            SpanLabel::Owned(_) => {
                self.last_label_ptr.store(0, Ordering::Relaxed);
                self.last_label_len.store(0, Ordering::Relaxed);
            }
        }
        state.labels.push(built);
    }

    /// Emits the closing timestamp and resolves all recorded queries into the
    /// persistently mapped readback buffer before `ID3D12GraphicsCommandList::Close`.
    pub(crate) fn finish(&self, list: &ID3D12GraphicsCommandList) {
        self.last_label_ptr.store(0, Ordering::Relaxed);
        self.last_label_len.store(0, Ordering::Relaxed);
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
    pub(crate) fn harvest(&self, freq: u64, is_compute: bool, barrier_diag: (u32, u32, u32)) {
        let dispatches = self.dispatches.swap(0, Ordering::Relaxed);
        let indirects = self.indirects.swap(0, Ordering::Relaxed);
        let barriers = self.barriers.swap(0, Ordering::Relaxed);
        let (buf_b, glob_b, leg_b) = barrier_diag;
        let (labels, resolved, submitted) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.last_label_ptr.store(0, Ordering::Relaxed);
            self.last_label_len.store(0, Ordering::Relaxed);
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
        let spans = labels.len().min(count.saturating_sub(1));
        if stamps[count - 1] > stamps[0] {
            let list_ns = ticks_to_ns(stamps[count - 1] - stamps[0], freq);
            if (4_000_000..=MAX_SPAN_NS).contains(&list_ns) {
                let mut total_span_ns: u64 = 0;
                let mut by_label: HashMap<&str, (u64, u32, u64)> = HashMap::new();
                for i in 0..spans {
                    if stamps[i + 1] < stamps[i] {
                        continue;
                    }
                    let ns = ticks_to_ns(stamps[i + 1] - stamps[i], freq);
                    if ns <= MAX_SPAN_NS {
                        total_span_ns = total_span_ns.saturating_add(ns);
                        let label = if spans == 1 && labels[0].as_str() == "list_head" {
                            "list_no_draw"
                        } else {
                            labels[i].as_str()
                        };
                        let entry = by_label.entry(label).or_insert((0, 0, 0));
                        entry.0 = entry.0.saturating_add(ns);
                        entry.1 += 1;
                        entry.2 = entry.2.max(ns);
                    }
                }
                let mut sorted: Vec<(&str, u64, u32, u64)> = by_label
                    .into_iter()
                    .map(|(label, (sum_ns, count, max_ns))| (label, sum_ns, count, max_ns))
                    .collect();
                sorted.sort_unstable_by_key(|s| std::cmp::Reverse(s.1));
                let mut by_label_str = String::new();
                for (idx, (label, sum_ns, count, max_ns)) in sorted.into_iter().take(6).enumerate() {
                    if idx > 0 {
                        by_label_str.push_str(", ");
                    }
                    use std::fmt::Write;
                    let _ = write!(
                        by_label_str,
                        "{label}:{:.2}ms({count}x,max={:.2}ms)",
                        sum_ns as f64 / 1e6,
                        max_ns as f64 / 1e6,
                    );
                }
                let mut seq_str = String::new();
                for (idx, l) in labels.iter().take(12).enumerate() {
                    if idx > 0 {
                        seq_str.push_str(" -> ");
                    }
                    let label = if spans == 1 && l.as_str() == "list_head" {
                        "list_no_draw"
                    } else {
                        l.as_str()
                    };
                    seq_str.push_str(label);
                }
                tracing::warn!(
                    frame = crate::frame::current(),
                    list_ms = format_args!("{:.2}", list_ns as f64 / 1e6),
                    span_sum_ms = format_args!("{:.2}", total_span_ns as f64 / 1e6),
                    spans,
                    compute = is_compute,
                    dispatches,
                    indirects,
                    barriers,
                    buf_b,
                    glob_b,
                    leg_b,
                    "GPU_SLOW_LIST by_label=[{by_label_str}] seq=[{seq_str}]"
                );
            }
        }
        let mut agg = AGG.lock().unwrap_or_else(|e| e.into_inner());
        let agg = agg.get_or_insert_with(Aggregator::new);
        if stamps[count - 1] > stamps[0]
            && ticks_to_ns(stamps[count - 1] - stamps[0], freq) <= MAX_SPAN_NS
            && agg.intervals.len() < 32_768
        {
            agg.freq = freq;
            let first_label = labels.first().map_or_else(String::new, |l| l.as_str().to_owned());
            let last_label = labels.last().map_or_else(String::new, |l| l.as_str().to_owned());
            agg.intervals.push((stamps[0], stamps[count - 1], first_label, last_label));
        }
        for i in 0..spans {
            let ticks = stamps[i + 1].saturating_sub(stamps[i]);
            let ns = ticks_to_ns(ticks, freq);
            if ns == 0 || ns > MAX_SPAN_NS {
                continue;
            }
            let label = if spans == 1 && labels[0].as_str() == "list_head" {
                "list_no_draw"
            } else {
                labels[i].as_str()
            };
            let cat = categorize(label);
            agg.cat_ns[cat as usize] += ns;
            agg.total_ns += ns;
            let entry = agg.by_pso.entry(label.to_owned()).or_insert((0, 0));
            entry.0 += ns;
            entry.1 += 1;
        }
        agg.lists_harvested += 1;
    }
}

struct Aggregator {
    cat_ns: [u64; NUM_CATS],
    total_ns: u64,
    lists_harvested: u64,
    frames_acc: f64,
    by_pso: HashMap<String, (u64, u64)>,
    intervals: Vec<(u64, u64, String, String)>,
    freq: u64,
    last_report: Instant,
}

impl Aggregator {
    fn new() -> Self {
        Self {
            cat_ns: [0; NUM_CATS],
            total_ns: 0,
            lists_harvested: 0,
            frames_acc: 0.0,
            by_pso: HashMap::new(),
            intervals: Vec::with_capacity(4096),
            freq: 0,
            last_report: Instant::now(),
        }
    }
}

static AGG: Mutex<Option<Aggregator>> = Mutex::new(None);

/// Periodically logs aggregated per-frame GPU pass times and the Top-25 slowest PSOs.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let snapshot = {
        let mut guard = AGG.lock().unwrap_or_else(|e| e.into_inner());
        let agg = guard.get_or_insert_with(Aggregator::new);
        agg.frames_acc += frames;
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
            agg.cat_ns,
            std::mem::take(&mut agg.by_pso),
            std::mem::take(&mut agg.intervals),
            agg.freq,
        );
        agg.cat_ns = [0; NUM_CATS];
        agg.total_ns = 0;
        agg.lists_harvested = 0;
        agg.frames_acc = 0.0;
        agg.last_report = Instant::now();
        snap
    };
    let (frames_acc, lists, total_ns, cats, by_pso, intervals, freq) = snapshot;
    let to_ms = |ns: u64| (ns as f64) / (frames_acc * 1_000_000.0);
    let head_ms = by_pso.get("list_head").map_or(0.0, |v| to_ms(v.0));
    let no_draw_ms = by_pso.get("list_no_draw").map_or(0.0, |v| to_ms(v.0));
    let present_ms = by_pso.get("present_compose").map_or(0.0, |v| to_ms(v.0))
        + by_pso.get("present_copy").map_or(0.0, |v| to_ms(v.0));
    let (wall_ms, union_ms, gap_ms, gap_buckets_ns, gap_buckets_cnt, gap_pairs) =
        summarize_timeline(intervals, freq, frames_acc);
    tracing::info!(
        "gpu timings per frame (VICTORY_GPU_TIMINGS=1, {:.1} lists/f): total {:.2} ms | compute {:.2}, mesh {:.2}, vertex {:.2}, clamp {:.2}, epilogue {:.2}, other {:.2} ms | wall {:.2}, union {:.2}, outside {:.2} (head {:.2}, no_draw {:.2}, present {:.2})",
        lists as f64 / frames_acc,
        to_ms(total_ns),
        to_ms(cats[Cat::Compute as usize]),
        to_ms(cats[Cat::Mesh as usize]),
        to_ms(cats[Cat::Vertex as usize]),
        to_ms(cats[Cat::IndirectClamp as usize]),
        to_ms(cats[Cat::Epilogue as usize]),
        to_ms(cats[Cat::Other as usize]),
        wall_ms,
        union_ms,
        gap_ms,
        head_ms,
        no_draw_ms,
        present_ms,
    );
    if !gap_pairs.is_empty() {
        let mut ranked_gaps: Vec<((String, String), u64, u64)> =
            gap_pairs.into_iter().map(|(k, (ns, c))| (k, ns, c)).collect();
        ranked_gaps.sort_unstable_by_key(|r| std::cmp::Reverse(r.1));
        let mut gtop = String::new();
        for (idx, ((prev_l, next_l), ns, calls)) in ranked_gaps.into_iter().take(10).enumerate() {
            if idx > 0 {
                gtop.push_str(" | ");
            }
            use std::fmt::Write;
            let _ = write!(
                gtop,
                "{}. {} -> {} {:.2}ms ({:.1}x, {:.0}us)",
                idx + 1,
                prev_l,
                next_l,
                to_ms(ns),
                calls as f64 / frames_acc,
                (ns as f64) / (calls.max(1) as f64 * 1000.0),
            );
        }
        tracing::info!(
            "gpu timings outside gaps (ms/f): <20us {:.2} ({:.1}x), 20-100us {:.2} ({:.1}x), 100-500us {:.2} ({:.1}x), >500us {:.2} ({:.1}x) | top: {}",
            to_ms(gap_buckets_ns[0]),
            gap_buckets_cnt[0] as f64 / frames_acc,
            to_ms(gap_buckets_ns[1]),
            gap_buckets_cnt[1] as f64 / frames_acc,
            to_ms(gap_buckets_ns[2]),
            gap_buckets_cnt[2] as f64 / frames_acc,
            to_ms(gap_buckets_ns[3]),
            gap_buckets_cnt[3] as f64 / frames_acc,
            gtop,
        );
    }
    let mut ranked: Vec<(String, u64, u64)> = by_pso.into_iter().map(|(k, (ns, c))| (k, ns, c)).collect();
    ranked.sort_unstable_by_key(|r| std::cmp::Reverse(r.1));
    let top_n = std::env::var("VICTORY_GPU_TIMINGS_TOP")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(25)
        .clamp(1, 500);
    let mut top = String::new();
    for (idx, (name, ns, calls)) in ranked.into_iter().take(top_n).enumerate() {
        if idx > 0 {
            top.push_str(" | ");
        }
        use std::fmt::Write;
        let _ = write!(top, "{}. {} {:.2}ms ({:.1}x)", idx + 1, name, to_ms(ns), calls as f64 / frames_acc);
    }
    tracing::info!("gpu timings top {top_n} PSOs (ms/frame): {top}");
}

#[allow(clippy::type_complexity)]
fn summarize_timeline(
    mut intervals: Vec<(u64, u64, String, String)>,
    freq: u64,
    frames_acc: f64,
) -> (
    f64,
    f64,
    f64,
    [u64; 4],
    [u64; 4],
    HashMap<(String, String), (u64, u64)>,
) {
    let mut gap_pairs: HashMap<(String, String), (u64, u64)> = HashMap::new();
    let mut gap_buckets_ns = [0u64; 4];
    let mut gap_buckets_cnt = [0u64; 4];
    if intervals.len() < 2 || freq == 0 || frames_acc <= 0.0 {
        return (0.0, 0.0, 0.0, gap_buckets_ns, gap_buckets_cnt, gap_pairs);
    }
    intervals.sort_unstable_by_key(|(s, _, _, _)| *s);
    let mut cur_s = intervals[0].0;
    let mut cur_e = intervals[0].1;
    let mut cur_last = intervals[0].3.clone();
    let mut union_ticks = 0u64;
    let mut in_window_gaps_ns = 0u64;
    for (s, e, first_l, last_l) in intervals.into_iter().skip(1) {
        if s <= cur_e {
            if e >= cur_e {
                cur_e = e;
                cur_last = last_l;
            }
        } else {
            let g_ns = ticks_to_ns(s.saturating_sub(cur_e), freq);
            if g_ns > 0 && g_ns <= MAX_SPAN_NS {
                in_window_gaps_ns = in_window_gaps_ns.saturating_add(g_ns);
                let b = if g_ns < 20_000 {
                    0
                } else if g_ns < 100_000 {
                    1
                } else if g_ns < 500_000 {
                    2
                } else {
                    3
                };
                gap_buckets_ns[b] += g_ns;
                gap_buckets_cnt[b] += 1;
                let entry = gap_pairs.entry((cur_last.clone(), first_l)).or_insert((0, 0));
                entry.0 += g_ns;
                entry.1 += 1;
            }
            union_ticks += cur_e.saturating_sub(cur_s);
            cur_s = s;
            cur_e = e;
            cur_last = last_l;
        }
    }
    union_ticks += cur_e.saturating_sub(cur_s);
    let to_ms = |ns: u64| (ns as f64) / (frames_acc * 1_000_000.0);
    let u = to_ms(ticks_to_ns(union_ticks, freq));
    let gap_ms = to_ms(in_window_gaps_ns);
    (u + gap_ms, u, gap_ms, gap_buckets_ns, gap_buckets_cnt, gap_pairs)
}

#[cfg(test)]
mod tests {
    use super::{Cat, categorize, summarize_timeline, ticks_to_ns};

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
    fn stale_multi_second_gap_does_not_inflate_wall_or_outside() {
        // 1 GHz clock, 100 frames: stale present interval at t=0..1ms, then
        // 10-second gap (> MAX_SPAN_NS=500ms), then active frame work with a 0.2ms real gap.
        let g = 1_000_000_000u64;
        let intervals = vec![
            (0, 1_000_000, "present_copy".to_string(), "present_copy".to_string()),
            (10_000_000_000, 10_010_000_000, "a".to_string(), "a".to_string()),
            (10_010_200_000, 10_015_200_000, "b".to_string(), "b".to_string()),
        ];
        let (wall_ms, union_ms, outside_ms, buckets, counts, _) = summarize_timeline(intervals, g, 100.0);
        // Active union = 1ms + 10ms + 5ms = 16ms across 100f => 0.16ms/f; real gap = 0.2ms => 0.002ms/f.
        assert!((union_ms - 0.16).abs() < 1e-6, "union={union_ms}");
        assert!((outside_ms - 0.002).abs() < 1e-6, "outside={outside_ms}");
        assert!((wall_ms - (union_ms + outside_ms)).abs() < 1e-6, "wall={wall_ms}");
        assert_eq!(counts[2], 1);
        assert_eq!(buckets[2], 200_000);
    }
}
