//! The heap buffer pass's refreshes put in the order lists are submitted,
//! not the order they were translated (`VICTORY_THIN_HEAP_ORDER`, on unless `0`,
//! with thin lists, `crate::list::thin`).
//!
//! With thin lists, a list translated after the frame's first heap buffer pass
//! skips the pass and can be submitted before the pass's own list: without
//! hoisting, it runs on host copies not yet refreshed (e.g. a material palette
//! read by index, turning characters black).

use super::*;
use crate::texture::hoist::{Hoist, Open};
use std::sync::atomic::AtomicU64;

/// The refreshes one pass found.
pub(crate) struct Pass {
    refreshes: Vec<aside::Refresh>,
}

static QUEUED: Hoist<Pass> = Hoist::new();

/// Whether `VICTORY_THIN_HEAP_ORDER` is on (unless `0`; thin lists or not).
fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN_HEAP_ORDER").is_none_or(|v| v != "0"))
}

/// Whether the heap buffer pass's refreshes are claimed by the next
/// submission: asked, and lists are thin.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = wanted() && crate::list::thin::on();
        if on {
            tracing::info!(
                limit_us = crate::texture::hoist::wait_limit().as_micros() as u64,
                "thin lists: the heap buffer pass's refreshes are claimed by the next submission, ahead of its lists \
                 (VICTORY_THIN_HEAP_ORDER)"
            );
        }
        on
    })
}

/// Taken before the pass marks the frame's pass done; held until its
/// refreshes are queued ([`push`]), on whatever thread does the pass.
pub(crate) fn open() -> Open<'static, Pass> {
    QUEUED.open_detached()
}

/// Counts since the last five-second line: passes queued, their ranges,
/// passes claimed, ranges claimed, bytes of them, takes that waited, wait
/// µs, longest wait µs, timeouts.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

/// What a pass found, queued for the next submission; `open` ends after.
pub(crate) fn push(open: Open<'static, Pass>, refreshes: &[aside::Refresh]) {
    if !refreshes.is_empty() {
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(refreshes.len() as u64, Ordering::Relaxed);
        QUEUED.push(Pass {
            refreshes: refreshes.to_vec(),
        });
    }
    drop(open);
}

/// At a submission, under its lock, before anything looks at its steps:
/// what passes queued (waiting for those this submission's lists may have
/// skipped) goes in front of `first`'s steps.
pub(crate) fn take_into(first: &HostList) {
    let taken = QUEUED.take(crate::texture::hoist::wait_limit());
    let us = taken.waited.as_micros() as u64;
    if us > 0 {
        STATS[5].fetch_add(1, Ordering::Relaxed);
        STATS[6].fetch_add(us, Ordering::Relaxed);
        STATS[7].fetch_max(us, Ordering::Relaxed);
    }
    STATS[8].fetch_add(u64::from(taken.timed_out), Ordering::Relaxed);
    if taken.items.is_empty() {
        return;
    }
    let mut deferred = first.deferred();
    let mut steps = Vec::new();
    let mut bytes = 0u64;
    for pass in &taken.items {
        for (shadow, from, to) in &pass.refreshes {
            if shadow.in_place() {
                deferred.hold_placed(shadow.clone());
            } else if to > from {
                bytes += to - from;
                steps.push(Step::Refresh(
                    shadow.clone(),
                    *from as usize,
                    (to - from) as usize,
                ));
            }
        }
    }
    STATS[2].fetch_add(taken.items.len() as u64, Ordering::Relaxed);
    STATS[3].fetch_add(steps.len() as u64, Ordering::Relaxed);
    STATS[4].fetch_add(bytes, Ordering::Relaxed);
    if !steps.is_empty() {
        deferred.copies.splice(0..0, steps);
    }
}

/// The five-second line (when on).
pub(crate) fn line() {
    if !on() {
        return;
    }
    let [passes, ranges, claimed, moved, bytes, waits, wait_us, longest, timeouts] =
        STATS.each_ref().map(|s| s.swap(0, Ordering::Relaxed));
    tracing::info!(
        "thin heap order: {passes} heap buffer passes queued ({ranges} ranges), {claimed} claimed ahead by a submission: \
         {moved} ranges, {:.1} MB; waited for passes {waits} times, {wait_us} us in all, longest {longest} us, {timeouts} \
         timeouts",
        bytes as f64 / 1e6
    );
}
