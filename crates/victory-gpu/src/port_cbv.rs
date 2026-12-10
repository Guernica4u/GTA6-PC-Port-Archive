//! Renderer port #5: the title's constant buffers read by the card where the
//! title has them (`VICTORY_PORT_CBV=1`, off by default; read in [`on`]).
//!
//! What the console allows: a constant buffer anywhere on 16 bytes. What
//! D3D12 asks: a constant buffer view on 256. So the layer made every
//! constant buffer a draw's tables name afresh at each submission: a copy of
//! its bytes (out of title memory, on the CPU) into upload memory of its own
//! on 256, and a view of that ([`crate::draw`]'s tables, `defer_constants`):
//! ~23,000 a frame of the city, ~9 MB, and as many steps of the submitting
//! thread. With renderer port 1 (`VICTORY_PORT_CONSTANTS=1`) the memory they
//! are copied out of is the card's to read in place already.
//!
//! What is done here instead: shaders are translated to read constant buffers
//! as raw bytes (`victory_shader::emit::constants_raw`): a table's through
//! the raw twin of its slot, a root one as a root SRV. A raw view starts on 16
//! bytes, a root SRV on 4. So a constant buffer of a table in title memory in
//! place is a raw view of the title's bytes, made in the twin of its slot,
//! and nothing is copied or done at submission; a root one is bound at its
//! address as root SRVs are. Constant buffers anywhere else are copied as
//! before (the twin of their slot is a raw view of the copy, as it was).
//! The twin of a title slot that holds a constant buffer view is a raw view
//! of its bytes too (it was a constant buffer view: a raw read through one
//! on AMD has no end).
//!
//! What it assumes: what the card reads of a constant buffer at a draw is
//! what the title's CPU wrote before it submitted, as for every other title
//! buffer in place (renderer port 1): before, the copy at submission was
//! taken then whatever the title wrote after. The title writes its constants
//! into a ring it waits on its fences for.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether renderer port #5 is on: the shaders' side
/// (`victory_shader::emit::constants_raw`) and the host's views follow the
/// same switch.
pub(crate) fn on() -> bool {
    victory_shader::emit::constants_raw()
}

/// Whether a table's constant buffer in title memory in place is given to the
/// card where it is (on with the port when the host heap holds raw twins;
/// `VICTORY_PORT_CBV_PLACE=0`: copied as before, and read through the raw twin
/// all the same). On hosts capped at 1,000,000 views (NVIDIA), `raw_views()`
/// is 0 and shaders emit standard CBV reads for tabled CBVs, so this returns
/// `false` to prevent placing a raw SRV in a CBV slot and to let
/// `constants_direct` keep 256-byte-aligned CBV tables in place.
pub(crate) fn in_place_on() -> bool {
    on() && victory_shader::emit::raw_views() != 0 && crate::toggled!("VICTORY_PORT_CBV_PLACE")
}

/// Whether a draw's table whose constant buffers are all in title memory in
/// place, on 16 bytes, keeps the title's own slots instead of being made
/// afresh in dynamic slots (on with [`in_place_on`];
/// `VICTORY_PORT_CBV_TABLES=0`: made afresh as before; A/B-able with
/// `VICTORY_AB=<s>,VICTORY_PORT_CBV_TABLES`). Fresh tables were for the copy
/// at submission and the host's 256-byte constant buffers; with the port
/// neither is there: the title slot's raw twin shows the same bytes the fresh
/// slot's would (`crate::descriptor::host` `constant_twinned`). A fresh table
/// costs a draw slots from the heap-wide dynamic range, a hash of every
/// record, and a constant buffer view, a raw view and two descriptor copies
/// per constant buffer: ~28,000 tables a frame of the city. Those still made
/// afresh are counted by why ([`Afresh`], the frame line).
pub(crate) fn tables_on() -> bool {
    in_place_on() && crate::toggled!("VICTORY_PORT_CBV_TABLES")
}

/// Since the last line: tables' constant buffers given in place, their bytes;
/// copied as before because not in place, because not on 16 bytes; title
/// slots' constant buffers whose twin is a raw view; tables with constant
/// buffers that kept the title's slots ([`tables_on`]).
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Why a draw's table with constant buffers was made afresh all the same
/// with [`tables_on`] (`crate::draw::State::constants_in_place`), in the
/// order of [`AFRESH_NAMES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Afresh {
    /// The shader picks slots of it by an index it computes.
    Indexed,
    /// Not a table of a view heap the host mirrors.
    Heap,
    /// A constant buffer's slot past the host's, or without a raw twin.
    Slot,
    /// A slot the shader reads as a constant buffer holds no constant
    /// buffer view (or one of no bytes).
    View,
    /// A constant buffer not in title memory in place (a host copy).
    NotInPlace,
    /// One in place but not on 16 bytes, or past its buffer's end.
    Unaligned,
    /// The title slot was made from the same record with another copy
    /// ([`crate::descriptor::host::HostHeap::shows_or_unmade`]).
    Stale,
    /// Some slot of the table lies past the host's heap.
    Span,
}

const AFRESH_NAMES: [&str; 8] = ["indexed", "not a view heap's", "slot", "not a constant view", "not in place", "not on 16 bytes", "slot shows an older copy", "past the host heap"];

static AFRESH: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// Thread-local batching for `port_cbv` counters: `table_direct()`,
/// `in_place()`, `twinned()`, and `table_afresh()` run ~65k times/frame across
/// all translating threads; flushing every 256 calls eliminates cross-core
/// cache-line bouncing on `STATS` / `AFRESH`.
struct LocalCounts {
    stats: [u64; 6],
    afresh: [u32; 8],
    pending: u32,
}

impl LocalCounts {
    const fn new() -> Self {
        Self {
            stats: [0; 6],
            afresh: [0; 8],
            pending: 0,
        }
    }

    #[inline]
    fn maybe_flush(&mut self) {
        const THRESHOLD: u32 = if cfg!(test) { 1 } else { 256 };
        self.pending += 1;
        if self.pending >= THRESHOLD {
            self.flush();
        }
    }

    #[cold]
    fn flush(&mut self) {
        for (dst, val) in STATS.iter().zip(self.stats.iter_mut()) {
            if *val != 0 {
                dst.fetch_add(*val, Relaxed);
                *val = 0;
            }
        }
        for (dst, val) in AFRESH.iter().zip(self.afresh.iter_mut()) {
            if *val != 0 {
                dst.fetch_add(u64::from(*val), Relaxed);
                *val = 0;
            }
        }
        self.pending = 0;
    }
}

impl Drop for LocalCounts {
    fn drop(&mut self) {
        if self.pending > 0 {
            self.flush();
        }
    }
}

thread_local! {
    static LOCAL_COUNTS: std::cell::RefCell<LocalCounts> = const { std::cell::RefCell::new(LocalCounts::new()) };
}

/// A draw's table with constant buffers kept the title's own slots.
#[inline]
pub(crate) fn table_direct() {
    let _ = LOCAL_COUNTS.try_with(|c| {
        let mut c = c.borrow_mut();
        c.stats[5] += 1;
        c.maybe_flush();
    });
}

/// A draw's table with constant buffers was made afresh with
/// [`tables_on`], for `why`.
#[inline]
pub(crate) fn table_afresh(why: Afresh) {
    let _ = LOCAL_COUNTS.try_with(|c| {
        let mut c = c.borrow_mut();
        c.afresh[why as usize] += 1;
        c.maybe_flush();
    });
}

/// A table's constant buffer of `size` bytes was given in place.
#[inline]
pub(crate) fn in_place(size: u32) {
    let _ = LOCAL_COUNTS.try_with(|c| {
        let mut c = c.borrow_mut();
        c.stats[0] += 1;
        c.stats[1] += u64::from(size);
        c.maybe_flush();
    });
}

/// A table's constant buffer was copied as before: `aligned` false when it
/// is in place but not on 16 bytes.
#[inline]
pub(crate) fn copied(aligned: bool) {
    let _ = LOCAL_COUNTS.try_with(|c| {
        let mut c = c.borrow_mut();
        c.stats[if aligned { 2 } else { 3 }] += 1;
        c.maybe_flush();
    });
}

/// A title slot's constant buffer view got a raw twin.
#[inline]
pub(crate) fn twinned() {
    let _ = LOCAL_COUNTS.try_with(|c| {
        let mut c = c.borrow_mut();
        c.stats[4] += 1;
        c.maybe_flush();
    });
}

/// Whether a constant buffer at host address `gpu` can be a raw view of
/// those bytes: on 16 bytes.
pub(crate) fn raw_ok(gpu: u64) -> bool {
    gpu.is_multiple_of(16)
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames.max(1e-9)).collect();
    let afresh: Vec<f64> = AFRESH.iter().map(|s| s.swap(0, Relaxed) as f64 / frames.max(1e-9)).collect();
    let why: Vec<String> = AFRESH_NAMES.iter().zip(&afresh).filter(|(_, n)| **n >= 0.5).map(|(name, n)| format!("{name} {n:.0}")).collect();
    tracing::info!(
        "renderer port 5 (VICTORY_PORT_CBV=1) per frame: {:.0} tables' constant buffers read by the card in place ({:.1} KB not copied, \
         no step at submission); copied as before: {:.0} not in place, {:.0} not on 16 bytes; {:.0} title slots' constant buffers with a raw twin; \
         draws' tables with constant buffers: {:.0} kept the title's slots, {:.0} made afresh (VICTORY_PORT_CBV_TABLES: {}){}",
        s[0],
        s[1] / 1024.0,
        s[2],
        s[3],
        s[4],
        s[5],
        afresh.iter().sum::<f64>(),
        if tables_on() { "on" } else { "off" },
        if why.is_empty() { String::new() } else { format!(", afresh because {}", why.join(", ")) },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_views_need_sixteen_bytes() {
        assert!(raw_ok(0x3500_0010));
        assert!(raw_ok(0x3500_0100));
        assert!(!raw_ok(0x3500_0008));
        assert!(!raw_ok(0x3500_0004));
    }
}
