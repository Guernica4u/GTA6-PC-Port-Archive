//! Per-queue-kind counters of the title's queues, behind
//! `VICTORY_QUEUE_STATS` (1: a line per stats period; 2: plus a trace of
//! the parts every 512th frame). Off by default; every entry returns at once.
#![cfg_attr(not(windows), allow(dead_code))]

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock};

fn parse(v: Option<&str>) -> u8 {
    match v.map(str::trim) {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    }
}

pub(crate) fn level() -> u8 {
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| parse(std::env::var("VICTORY_QUEUE_STATS").ok().as_deref()))
}

/// direct 0, compute 1, copy 2, other 3 (D3D12_COMMAND_LIST_TYPE: 0 direct, 2 compute, 3 copy).
fn slot(kind: u32) -> usize {
    match kind {
        0 => 0,
        2 => 1,
        3 => 2,
        _ => 3,
    }
}

const N: usize = 4;
static SUBMITS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static LISTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static PARTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static VALUE_WAITS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static SIGNALS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static QWAITS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static PRESENTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static MAPS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static DRAWS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static DISPATCHES: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static CALLS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// [waiter slot][writer slot, or 4 = no GPU write of ours registered there (CPU / unknown)]
static EDGES: [[AtomicU64; 5]; N] = [const { [const { AtomicU64::new(0) }; 5] }; N];
/// Only in the title's compute lists, indexed by `C as usize`.
static IN_COMPUTE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

#[derive(Clone, Copy)]
pub(crate) enum C {
    PlanePass = 0,
    RtDsTransition = 1,
    RtDsSettle = 2,
    TwinUse = 3,
}

thread_local! { static KIND_NOW: Cell<u32> = const { Cell::new(u32::MAX) }; }
static WRITERS: LazyLock<Mutex<HashMap<usize, usize>>> = LazyLock::new(Default::default);

pub(crate) fn set_kind_now(k: u32) {
    if level() > 0 {
        KIND_NOW.with(|c| c.set(k));
    }
}
pub(crate) fn kind_now() -> u32 {
    KIND_NOW.with(|c| c.get())
}

fn add(a: &[AtomicU64; N], kind: u32, n: u64) {
    a[slot(kind)].fetch_add(n, Relaxed);
}

pub(crate) fn note_submit(kind: u32, lists: usize) {
    if level() == 0 {
        return;
    }
    add(&SUBMITS, kind, 1);
    add(&LISTS, kind, lists as u64);
}
pub(crate) fn note_part(kind: u32) {
    if level() == 0 {
        return;
    }
    add(&PARTS, kind, 1);
}
pub(crate) fn note_signal(kind: u32) {
    if level() == 0 {
        return;
    }
    add(&SIGNALS, kind, 1);
}
pub(crate) fn note_qwait(kind: u32) {
    if level() == 0 {
        return;
    }
    add(&QWAITS, kind, 1);
}
pub(crate) fn note_present(kind: u32) {
    if level() == 0 {
        return;
    }
    add(&PRESENTS, kind, 1);
}
pub(crate) fn note_map(kind: u32) {
    if level() == 0 {
        return;
    }
    add(&MAPS, kind, 1);
}
pub(crate) fn note_draw() {
    if level() == 0 {
        return;
    }
    add(&DRAWS, kind_now(), 1);
}
pub(crate) fn note_dispatch() {
    if level() == 0 {
        return;
    }
    add(&DISPATCHES, kind_now(), 1);
}
pub(crate) fn note_calls(kind: u32, n: u64) {
    if level() == 0 {
        return;
    }
    add(&CALLS, kind, n);
}
pub(crate) fn note_writes(kind: u32, addrs: &[usize]) {
    if level() == 0 || addrs.is_empty() {
        return;
    }
    let mut w = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
    if w.len() > 65536 {
        w.clear();
    }
    for &a in addrs {
        w.insert(a, slot(kind));
    }
}
fn writer_of(addr: usize) -> usize {
    WRITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&addr)
        .copied()
        .unwrap_or(4)
}
pub(crate) fn note_value_wait(kind: u32, addr: usize) {
    if level() == 0 {
        return;
    }
    add(&VALUE_WAITS, kind, 1);
    EDGES[slot(kind)][writer_of(addr)].fetch_add(1, Relaxed);
}
pub(crate) fn note_compute(what: C) {
    if level() == 0 || kind_now() != 2 {
        return;
    }
    IN_COMPUTE[what as usize].fetch_add(1, Relaxed);
}

const WAITER: [&str; N] = ["d", "c", "copy", "other"];
const WRITER: [&str; 5] = ["d", "c", "copy", "other", "cpu"];

pub(crate) fn trace(frame: u64) -> bool {
    level() == 2 && frame % 512 == 0
}

/// One trace line for a part (at most 400 per frame).
pub(crate) fn trace_part(
    frame: u64,
    queue: usize,
    kind: u32,
    part: usize,
    host_lists: usize,
    waits: &[usize],
    value_writes: usize,
) {
    static AT: AtomicU64 = AtomicU64::new(u64::MAX);
    static LINES: AtomicU64 = AtomicU64::new(0);
    if AT.swap(frame, Relaxed) != frame {
        LINES.store(0, Relaxed);
    }
    if LINES.fetch_add(1, Relaxed) >= 400 {
        return;
    }
    let mut w = String::new();
    for (i, &a) in waits.iter().enumerate() {
        let _ = write!(
            w,
            "{}{a:#x}<-{}",
            if i > 0 { " " } else { "" },
            WRITER[writer_of(a)]
        );
    }
    tracing::info!(
        "queue stats trace: frame {frame} queue {queue:#x} kind {kind} part {part} host_lists {host_lists} waits [{w}] value_writes {value_writes}"
    );
}

/// Per frame over the period, then zero.
pub(crate) fn line(frames: f64) {
    if level() == 0 {
        return;
    }
    let f = frames.max(1.0);
    let take = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / f;
    let kind = |s: usize| {
        format!(
            "submits {:.2} lists {:.2} parts {:.2} value_waits {:.2} signals {:.2} queue_waits {:.2} presents {:.2} maps {:.2} draws {:.2} dispatches {:.2} calls {:.2}",
            take(&SUBMITS[s]),
            take(&LISTS[s]),
            take(&PARTS[s]),
            take(&VALUE_WAITS[s]),
            take(&SIGNALS[s]),
            take(&QWAITS[s]),
            take(&PRESENTS[s]),
            take(&MAPS[s]),
            take(&DRAWS[s]),
            take(&DISPATCHES[s]),
            take(&CALLS[s])
        )
    };
    let k: Vec<String> = (0..N).map(kind).collect();
    let mut edges = String::new();
    for w in 0..N {
        for x in 0..5 {
            let _ = write!(
                edges,
                "{}{}<-{} {:.2}",
                if edges.is_empty() { "" } else { " " },
                WAITER[w],
                WRITER[x],
                take(&EDGES[w][x])
            );
        }
    }
    let c: Vec<f64> = IN_COMPUTE.iter().map(take).collect();
    tracing::info!(
        "queue stats per frame (VICTORY_QUEUE_STATS): direct {}; compute {}; copy {}; other {}; value-wait edges waiter<-writer: {}; in compute lists: plane passes {:.2}, rt/ds transitions {:.2}, rt/ds settles {:.2}, twin uses {:.2}",
        k[0],
        k[1],
        k[2],
        k[3],
        edges,
        c[0],
        c[1],
        c[2],
        c[3]
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slots() {
        assert_eq!(
            [slot(0), slot(2), slot(3), slot(1), slot(7)],
            [0, 1, 2, 3, 3]
        );
    }
    #[test]
    fn parses() {
        assert_eq!(
            [
                parse(None),
                parse(Some("1")),
                parse(Some("2")),
                parse(Some("x"))
            ],
            [0, 1, 2, 0]
        );
    }
    #[test]
    fn off_counts_nothing() {
        // VICTORY_QUEUE_STATS is not set in tests.
        if level() != 0 {
            return;
        }
        note_submit(0, 3);
        note_value_wait(2, 0x1000);
        note_writes(0, &[0x1000]);
        assert_eq!(SUBMITS[0].load(Relaxed), 0);
        assert_eq!(LISTS[0].load(Relaxed), 0);
        assert_eq!(VALUE_WAITS[1].load(Relaxed), 0);
        assert!(WRITERS.lock().unwrap().is_empty());
    }
}
