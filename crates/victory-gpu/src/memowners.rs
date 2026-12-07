//! Who made the D3D12 memory: live bytes by heap type and by the first frame
//! of the creation stack that asked for them (`VICTORY_MEM_OWNERS`, off by
//! default; `1`: a summary every 30 s, `2`: every 10 s).
//!
//! Darner logs its live D3D12 memory by heap type, with the creation stack of
//! each heap and committed resource (`DARNER_MEM_OWNERS=1`, commit f3951201).
//! The per-category lines here (`crate::copystat`) say how much memory is host
//! copies, staging, textures and so on, but not who made one particular heap:
//! the 4 GB of host copies and the 30 GB of private bytes have no owner. This
//! module adds one:
//!
//! - every heap and committed resource the layer notes in its ledger
//!   ([`crate::ledger`]) records its heap type, its bytes, and a backtrace
//!   ([`std::backtrace`], captured on creation);
//! - the backtrace is trimmed to its first few frames: the first frame that
//!   is not the plumbing of this module, the ledger or the allocation helper;
//! - creations with the same heap type and first frame share a small **id**
//!   and add up there. A summary every 30 s (or 10 s) gives the live total
//!   per heap type and the ten biggest owners in MB, with their share of the
//!   live total.
//!
//! **The capture is off the hot path.** With `VICTORY_MEM_OWNERS` unset (or
//! `0`) nothing is captured: [`owner`] reads the switch once and returns
//! `None`, which is what the ledger entry stores; its `Drop` then does
//! nothing either. The one allocation and stack walk happen only when the
//! switch is on, at a resource's creation (never per draw or per frame), so
//! a run with the switch off pays one branch per created heap or resource.
//!
//! The first frame of the stack names the owner: `shadow::by_address` for a
//! title-memory window, `resource::host_texture` for a host copy, `pool` or
//! `card_pool` for a block of textures or small buffers, and so on. A frame
//! the backtrace cannot resolve (release builds without symbols, or a stack
//! with nothing but `<unknown>`) lands in the `unknown` bucket instead of
//! being dropped, so the totals still add up.
//!
//! What is not counted: the swap chain's buffers (DXGI makes them), objects
//! made inside the FidelityFX and Streamline DLLs, and memory outside D3D12
//! (the title's own heaps, the process heap, the pipeline library's file:
//! the `memory map` line of `crate::copystat` names those). This is the same
//! set the ledger already tells apart by maker, now with a stack and a heap
//! type beside it.

use std::backtrace::Backtrace;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A D3D12 heap type, and the layer's addition of descriptor heaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Heap {
    Default,
    Upload,
    Readback,
    Custom,
    GpuUpload,
    Descriptor,
}

impl Heap {
    /// Every type, in the order the summary prints them.
    pub(crate) const ALL: [Heap; 6] = [
        Heap::Default,
        Heap::Upload,
        Heap::Readback,
        Heap::Custom,
        Heap::GpuUpload,
        Heap::Descriptor,
    ];

    /// How the summary names it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Heap::Default => "default",
            Heap::Upload => "upload",
            Heap::Readback => "readback",
            Heap::Custom => "custom",
            Heap::GpuUpload => "gpu-upload",
            Heap::Descriptor => "descriptor",
        }
    }

    fn at(self) -> usize {
        match self {
            Heap::Default => 0,
            Heap::Upload => 1,
            Heap::Readback => 2,
            Heap::Custom => 3,
            Heap::GpuUpload => 4,
            Heap::Descriptor => 5,
        }
    }
}

/// Frames of a creation stack kept beside its first one.
const MORE: usize = 2;

/// A creation stack, trimmed: its first useful frame (the owner), up to
/// [`MORE`] after it, and whether nothing could be resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stack {
    pub(crate) first: String,
    pub(crate) more: Vec<String>,
    pub(crate) unknown: bool,
}

impl Stack {
    fn unknown() -> Stack {
        Stack {
            first: "unknown".into(),
            more: Vec::new(),
            unknown: true,
        }
    }

    /// [`Stack::first`] with an empty one taken for `unknown`: the key a
    /// bucket is found by.
    fn key(&self) -> &str {
        if self.first.is_empty() {
            "unknown"
        } else {
            &self.first
        }
    }
}

/// The owner of one created object: the id of its `(heap type, first frame)`
/// bucket. Small and `Copy`, so a ledger entry can keep it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owner(u32);

impl Owner {
    fn at(self) -> usize {
        self.0.saturating_sub(1) as usize
    }
}

/// One `(heap type, first frame)` bucket: what it made, how much is alive,
/// and the most that ever was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bucket {
    pub(crate) id: u32,
    pub(crate) heap: Heap,
    pub(crate) stack: Stack,
    /// Objects made into it, and their bytes in all.
    pub(crate) made: u64,
    pub(crate) made_bytes: u64,
    /// Bytes alive now, and the most ever alive at once.
    pub(crate) live: u64,
    pub(crate) peak: u64,
}

/// What the summary prints, from a set of buckets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) total: u64,
    /// Live bytes per heap type, biggest first; only the types with any.
    pub(crate) by_heap: Vec<(Heap, u64)>,
    /// The `n` biggest buckets with anything alive, biggest first.
    pub(crate) top: Vec<Bucket>,
    /// Buckets with anything alive.
    pub(crate) live_buckets: usize,
    /// Objects made in all, and their bytes.
    pub(crate) made: u64,
    pub(crate) made_bytes: u64,
}

/// The buckets, in the order they came: an id is the index + 1, and buckets
/// are never removed, so ids stay put for the run.
static BUCKETS: Mutex<Vec<Bucket>> = Mutex::new(Vec::new());

/// Every how many seconds [`maybe_log`] writes a line (`None`: never).
fn cadence() -> Option<u64> {
    static SECS: OnceLock<Option<u64>> = OnceLock::new();
    *SECS.get_or_init(|| {
        let spec = std::env::var("VICTORY_MEM_OWNERS").ok();
        let secs = match spec.as_deref().map(str::trim) {
            Some("1") => Some(30),
            Some("2") => Some(10),
            _ => None,
        };
        if let Some(secs) = secs {
            tracing::info!(
                every_s = secs,
                "memory owners: heaps and committed resources note their creation stack (VICTORY_MEM_OWNERS)"
            );
        }
        secs
    })
}

/// Whether creations are noted now: `VICTORY_MEM_OWNERS` is `1` or `2`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cadence().is_some())
}

/// The owner of a heap or committed resource of `heap` made now, if the
/// switch is on: its stack is captured here and its bucket's id returned.
/// Off, this reads the switch and returns `None` (no allocation, no stack).
pub(crate) fn owner(heap: Heap) -> Option<Owner> {
    if !on() {
        return None;
    }
    let stack = stack_of(&Backtrace::force_capture());
    let mut buckets = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    Some(Owner(bucket_of(&mut buckets, heap, &stack)))
}

/// `bytes` of an object of `owner` are alive.
pub(crate) fn alive(owner: Owner, bytes: u64) {
    let mut buckets = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bucket) = buckets.get_mut(owner.at()) else {
        return;
    };
    bucket.made += 1;
    bucket.made_bytes += bytes;
    bucket.live += bytes;
    bucket.peak = bucket.peak.max(bucket.live);
}

/// `bytes` of an object of `owner` are gone.
pub(crate) fn dead(owner: Owner, bytes: u64) {
    let mut buckets = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bucket) = buckets.get_mut(owner.at()) {
        bucket.live = bucket.live.saturating_sub(bytes);
    }
}

/// Adds a creation of `bytes` to the bucket of `(heap, stack)` (test-only
/// twin of what [`owner`] + [`alive`] do, for the aggregation tests).
#[cfg(test)]
pub(crate) fn added(buckets: &mut Vec<Bucket>, heap: Heap, stack: &Stack, bytes: u64) -> u32 {
    let id = bucket_of(buckets, heap, stack);
    let bucket = &mut buckets[id as usize - 1];
    bucket.made += 1;
    bucket.made_bytes += bytes;
    bucket.live += bytes;
    bucket.peak = bucket.peak.max(bucket.live);
    id
}

/// Gives `bytes` of bucket `id` back (test-only twin of [`dead`]).
#[cfg(test)]
pub(crate) fn removed(buckets: &mut [Bucket], id: u32, bytes: u64) {
    let bucket = &mut buckets[id as usize - 1];
    bucket.live = bucket.live.saturating_sub(bytes);
}

/// The id of the bucket of `(heap, stack)`, made if there is none.
fn bucket_of(buckets: &mut Vec<Bucket>, heap: Heap, stack: &Stack) -> u32 {
    if let Some(bucket) = buckets
        .iter()
        .find(|b| b.heap == heap && b.stack.first == stack.key())
    {
        return bucket.id;
    }
    let id = buckets.len() as u32 + 1;
    buckets.push(Bucket {
        id,
        heap,
        stack: Stack {
            first: stack.key().to_owned(),
            more: stack.more.clone(),
            unknown: stack.unknown,
        },
        made: 0,
        made_bytes: 0,
        live: 0,
        peak: 0,
    });
    id
}

/// The first [`MORE`] + 1 useful frames of a backtrace, read from its
/// `Display` form (`frame: name`, one per line; symbol-less frames say
/// `<unknown>`). A stack with nothing useful is [`Stack::unknown`].
fn stack_of(backtrace: &Backtrace) -> Stack {
    parse_stack(&backtrace.to_string())
}

/// [`stack_of`] of a backtrace's text.
pub(crate) fn parse_stack(text: &str) -> Stack {
    let mut names: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let Some((index, name)) = line.split_once(':') else {
            continue;
        };
        if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let name = name.trim();
        if name.is_empty() || name == "<unknown>" || noise(name) {
            continue;
        }
        names.push(
            name.strip_prefix("victory_gpu::")
                .unwrap_or(name)
                .to_owned(),
        );
        if names.len() == MORE + 1 {
            break;
        }
    }
    match names.split_first() {
        Some((first, more)) => Stack {
            first: first.clone(),
            more: more.to_vec(),
            unknown: false,
        },
        None => Stack::unknown(),
    }
}

/// Frames of the capture plumbing and of the allocation helpers themselves:
/// what they do is named by the first frame after them (a window's
/// `shadow::by_address`, a host copy's `resource::host_texture`, ...).
fn noise(name: &str) -> bool {
    name.starts_with("std::")
        || name.starts_with("core::")
        || name.starts_with("alloc::")
        || name.contains("backtrace")
        || name.starts_with("victory_gpu::memowners")
        || name.starts_with("victory_gpu::ledger")
        || [
            "victory_gpu::host::Host::shared_buffer",
            "victory_gpu::host::Host::later_shared_buffer",
            "victory_gpu::host::Host::uav_buffer",
            "victory_gpu::host::Host::later_uav_buffer",
            "victory_gpu::host::Host::mapped_card_buffer",
            "victory_gpu::host::Host::map_buffer_tiles",
        ]
        .iter()
        .any(|helper| name.starts_with(helper))
}

/// Live bytes of each heap type, the biggest first; only the types with any.
fn by_heap(buckets: &[Bucket]) -> Vec<(Heap, u64)> {
    let mut totals = [0u64; 6];
    for bucket in buckets {
        totals[bucket.heap.at()] += bucket.live;
    }
    let mut out: Vec<(Heap, u64)> = Heap::ALL
        .iter()
        .map(|&heap| (heap, totals[heap.at()]))
        .filter(|(_, bytes)| *bytes > 0)
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.at().cmp(&b.0.at())));
    out
}

/// The summary of `buckets`, with the `top` biggest owners.
pub(crate) fn summarize(buckets: &[Bucket], top: usize) -> Summary {
    let total: u64 = buckets.iter().map(|b| b.live).sum();
    let mut biggest: Vec<Bucket> = buckets.iter().filter(|b| b.live > 0).cloned().collect();
    biggest.sort_by(|a, b| b.live.cmp(&a.live).then_with(|| a.id.cmp(&b.id)));
    biggest.truncate(top);
    let live_buckets = buckets.iter().filter(|b| b.live > 0).count();
    Summary {
        total,
        by_heap: by_heap(buckets),
        top: biggest,
        live_buckets,
        made: buckets.iter().map(|b| b.made).sum(),
        made_bytes: buckets.iter().map(|b| b.made_bytes).sum(),
    }
}

/// `part` of `total` in percent (0 when nothing is alive).
pub(crate) fn percent(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 * 100.0 / total as f64
    }
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 20) as f64
}

/// The summary line, or `None` while nothing was made.
pub(crate) fn line() -> Option<String> {
    let buckets = BUCKETS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    format_line(&buckets, cadence().unwrap_or(0))
}

/// [`line`] of `buckets`, `secs` being the cadence it names (pure, for the
/// tests): `None` while nothing was made.
pub(crate) fn format_line(buckets: &[Bucket], secs: u64) -> Option<String> {
    if buckets.is_empty() {
        return None;
    }
    let summary = summarize(buckets, 10);
    let heaps: Vec<String> = summary
        .by_heap
        .iter()
        .map(|&(heap, bytes)| {
            format!(
                "{} {:.0} MB ({:.0}%)",
                heap.name(),
                mb(bytes),
                percent(bytes, summary.total)
            )
        })
        .collect();
    let owners: Vec<String> = summary
        .top
        .iter()
        .map(|b| {
            let stack = if b.stack.more.is_empty() {
                b.stack.first.clone()
            } else {
                format!("{} <- {}", b.stack.first, b.stack.more.join(" <- "))
            };
            format!(
                "#{} {} {:.0} MB ({:.0}%) {} made, peak {:.0} MB: {}",
                b.id,
                b.heap.name(),
                mb(b.live),
                percent(b.live, summary.total),
                b.made,
                mb(b.peak),
                stack
            )
        })
        .collect();
    Some(format!(
        "memory owners (VICTORY_MEM_OWNERS, every {secs} s): {:.0} MB of D3D12 memory alive by heap type: {}; \
         {} stacks alive, {} heaps or resources made in all ({:.0} MB); the {} biggest owners: {}",
        mb(summary.total),
        if heaps.is_empty() {
            "none".into()
        } else {
            heaps.join(", ")
        },
        summary.live_buckets,
        summary.made,
        mb(summary.made_bytes),
        summary.top.len(),
        if owners.is_empty() {
            "none".into()
        } else {
            owners.join("; ")
        },
    ))
}

/// Writes the summary when the switch is on and `cadence` seconds passed
/// since the last one. Called with the memory line (`crate::copystat`).
pub(crate) fn maybe_log() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Some(secs) = cadence() else { return };
    let now = Instant::now();
    let due = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        match *last {
            Some(at) if now.duration_since(at) < Duration::from_secs(secs) => false,
            _ => {
                *last = Some(now);
                true
            }
        }
    };
    if due && let Some(line) = line() {
        tracing::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(first: &str) -> Stack {
        Stack {
            first: first.to_owned(),
            more: Vec::new(),
            unknown: first.is_empty(),
        }
    }

    fn stack_with(first: &str, more: &[&str]) -> Stack {
        Stack {
            first: first.to_owned(),
            more: more.iter().map(|s| (*s).to_owned()).collect(),
            unknown: false,
        }
    }

    #[test]
    fn the_same_first_frame_sums_whatever_came_after_it() {
        let mut buckets = Vec::new();
        let a = added(
            &mut buckets,
            Heap::Default,
            &stack_with("shadow::by_address", &["a"]),
            4 << 20,
        );
        let b = added(
            &mut buckets,
            Heap::Default,
            &stack_with("shadow::by_address", &["b"]),
            6 << 20,
        );
        assert_eq!(a, b);
        assert_eq!(buckets.len(), 1);
        assert_eq!(
            (buckets[0].made, buckets[0].live, buckets[0].made_bytes),
            (2, 10 << 20, 10 << 20)
        );
    }

    #[test]
    fn another_heap_type_is_another_bucket() {
        let mut buckets = Vec::new();
        added(&mut buckets, Heap::Default, &stack("owner"), 1 << 20);
        added(&mut buckets, Heap::Custom, &stack("owner"), 2 << 20);
        assert_eq!(buckets.len(), 2);
        assert_eq!(summarize(&buckets, 10).total, 3 << 20);
    }

    #[test]
    fn unknown_and_empty_first_frames_are_one_unknown_bucket() {
        let mut buckets = Vec::new();
        let a = added(&mut buckets, Heap::Upload, &stack(""), 1 << 20);
        let b = added(&mut buckets, Heap::Upload, &Stack::unknown(), 2 << 20);
        assert_eq!(a, b);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].stack.first, "unknown");
        assert!(buckets[0].stack.unknown);
        assert_eq!(buckets[0].live, 3 << 20);
    }

    #[test]
    fn what_is_gone_leaves_the_live_total_and_its_made_stays() {
        let mut buckets = Vec::new();
        let id = added(&mut buckets, Heap::Default, &stack("owner"), 10 << 20);
        removed(&mut buckets, id, 4 << 20);
        assert_eq!(buckets[0].live, 6 << 20);
        assert_eq!(buckets[0].made_bytes, 10 << 20);
        assert_eq!(buckets[0].peak, 10 << 20);
    }

    #[test]
    fn the_biggest_are_first() {
        let mut buckets = Vec::new();
        added(&mut buckets, Heap::Default, &stack("small"), 1 << 20);
        added(&mut buckets, Heap::Custom, &stack("biggest"), 30 << 20);
        added(&mut buckets, Heap::Upload, &stack("middle"), 10 << 20);
        let summary = summarize(&buckets, 10);
        let names: Vec<&str> = summary.top.iter().map(|b| b.stack.first.as_str()).collect();
        assert_eq!(names, ["biggest", "middle", "small"]);
        assert_eq!(
            summary.by_heap,
            [
                (Heap::Custom, 30 << 20),
                (Heap::Upload, 10 << 20),
                (Heap::Default, 1 << 20)
            ]
        );
        assert_eq!(summarize(&buckets, 2).top.len(), 2);
    }

    #[test]
    fn percentages_are_of_the_live_total() {
        assert_eq!(percent(25, 100), 25.0);
        assert_eq!(percent(1, 3), 100.0 / 3.0);
        assert_eq!(percent(1, 0), 0.0);
        let mut buckets = Vec::new();
        added(&mut buckets, Heap::Default, &stack("a"), 3 << 20);
        added(&mut buckets, Heap::Default, &stack("b"), 1 << 20);
        let summary = summarize(&buckets, 10);
        assert!((percent(summary.top[0].live, summary.total) - 75.0).abs() < 1e-9);
        assert!((percent(summary.top[0].live, summary.total) - 25.0).abs() > 1.0);
    }

    #[test]
    fn a_stack_is_trimmed_to_its_first_three_frames_without_the_plumbing() {
        let text = "   0: std::backtrace::Backtrace::force_capture\n   1: victory_gpu::memowners::owner\n   2: \
                    victory_gpu::ledger::note_owned\n   3: victory_gpu::host::Host::uav_buffer_for\n   4: \
                    victory_gpu::shadow::by_address\n   5: victory_gpu::memory::Memory::another\n   6: \
                    victory_gpu::memory::Memory::map\n";
        let stack = parse_stack(text);
        assert_eq!(stack.first, "shadow::by_address");
        assert_eq!(
            stack.more,
            ["memory::Memory::another", "memory::Memory::map"]
        );
        assert!(!stack.unknown);
    }

    #[test]
    fn a_stack_with_nothing_resolved_is_unknown() {
        let stack =
            parse_stack("   0: <unknown>\n   1: std::backtrace::Backtrace::force_capture\n");
        assert_eq!(stack, Stack::unknown());
        assert_eq!(parse_stack(""), Stack::unknown());
    }

    #[test]
    fn the_line_reads_with_the_heaps_and_the_biggest_owners() {
        let mut buckets = Vec::new();
        added(
            &mut buckets,
            Heap::Default,
            &stack_with("shadow::by_address", &["memory::Memory::map"]),
            4096 << 20,
        );
        added(
            &mut buckets,
            Heap::Upload,
            &stack("resource::host_texture"),
            512 << 20,
        );
        assert_eq!(
            format_line(&buckets, 30).as_deref(),
            Some(
                "memory owners (VICTORY_MEM_OWNERS, every 30 s): 4608 MB of D3D12 memory alive by heap \
                 type: default 4096 MB (89%), upload 512 MB (11%); 2 stacks alive, 2 heaps or resources \
                 made in all (4608 MB); the 2 biggest owners: #1 default 4096 MB (89%) 1 made, peak \
                 4096 MB: shadow::by_address <- memory::Memory::map; #2 upload 512 MB (11%) 1 made, \
                 peak 512 MB: resource::host_texture"
            )
        );
        assert_eq!(format_line(&[], 30), None);
    }
}
