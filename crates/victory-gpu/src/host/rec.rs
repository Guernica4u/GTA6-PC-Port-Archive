//! A host list's D3D12 list, with barrier calls joined
//! (`VICTORY_JOIN_BARRIERS=1`; off by default; A/B-able with
//! `VICTORY_AB=<s>,VICTORY_JOIN_BARRIERS`).
//!
//! The state changes the host asks for (`crate::list::ensure_state`, the
//! aliasing before a texture's first upload) and the title's own barriers
//! wait here instead of going to the list at once; they go, in the order
//! they were asked for, in one call, at the next use of the list for
//! anything else. Every use goes through [`Rec`]'s `Deref`, so nothing is
//! recorded before a barrier asked for earlier. In a replay of capture
//! replay5 joining the calls that had no work between them saved 2.4 ms of
//! 79.5 (2,490 calls joined, 1,619 of them a texture's state change after
//! its upload followed by the next texture's aliasing).
//!
//! With [`more`] (`VICTORY_JOIN_BARRIERS_MORE=1`) more of them are joined:
//! see there.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// Whether `VICTORY_JOIN_BARRIERS` value `val` enables held barriers (`=1`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn on_for(val: Option<&std::ffi::OsStr>) -> bool {
    val.is_some_and(|v| v == "1")
}

/// Whether barriers are held now (`VICTORY_JOIN_BARRIERS=1`, or its phase
/// of `VICTORY_AB`).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_BARRIERS") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_for(std::env::var_os("VICTORY_JOIN_BARRIERS").as_deref()))
}

/// Whether `VICTORY_JOIN_BARRIERS_MORE` value `val` enables extended barrier
/// folding (`base_on && val == "1"`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn more_for(base_on: bool, val: Option<&std::ffi::OsStr>) -> bool {
    base_on && val.is_some_and(|v| v == "1")
}

/// Whether, with [`on`], more barrier calls are joined
/// (`VICTORY_JOIN_BARRIERS_MORE=1`, or its phase of `VICTORY_AB`; off by
/// default):
/// - a state change of a resource whose change before it is held is folded
///   into that one ([`fold`]) instead of sending what is held first: `A -> B`
///   then `B -> C` is `A -> C`, and a way there and back again with nothing
///   between is nothing (or a wait for unordered writes, from and to that
///   state);
/// - the state the draws set (root signature, pipeline, view heaps, root
///   constants: [`Rec::quiet`]) leaves held barriers held.
///
/// What it was (replay of capture-3, 2026-11-28, `--merge-barriers`, which
/// joins every legacy barrier call to the one before it when no work lies
/// between): 624 calls fewer, the frame 1.20 ms shorter on the card (57.45
/// to 56.24, median of 9, `--awake`), the picture the same (83.1 dB against
/// 82.8 between unchanged runs). Of those 624: 144 were a depth target taken
/// from depth writes to shader reads and back with only root constants
/// between (a draw's table showing its own depth target), 39 a buffer from
/// unordered access to shader reads and back, 64 calls of other resources
/// with a pipeline and root signature between and 23 with root constants:
/// what this switch joins (~280 calls). Not joined: 301 calls one after the
/// other of different resources, most of them the host's own passes calling
/// `ResourceBarrier` on the list directly (uploads' and clamps' barriers):
/// holding those would need each such pass checked for work it records
/// through another interface of the list (`cast`) after the call.
pub fn more() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_BARRIERS_MORE") {
        return on && self::on();
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let base_on = on();
    *ON.get_or_init(|| more_for(base_on, std::env::var_os("VICTORY_JOIN_BARRIERS_MORE").as_deref()))
}

/// Barriers held. Their resources are borrowed: the list's states hold the
/// textures (`HostList::transition`), and the title's barriers name what
/// the title keeps alive until the list has run. `1` holds a deferred enhanced
/// global barrier (coalesced across `Rec::quiet` and across legacy transitions
/// with no work between, so `VICTORY_JOIN_BARRIERS_MORE` still folds depth and
/// buffer round-trips).
struct Held(Vec<D3D12_RESOURCE_BARRIER>, Option<crate::list::groups::Scopes>);

// SAFETY: borrowed interface pointers of free-threaded objects.
unsafe impl Send for Held {}

impl Held {
    /// If `b` is a null UAV barrier and a pending enhanced global barrier can
    /// widen to full global synchronization (`ALL/COMMON -> ALL/COMMON`),
    /// absorbs `b` (and any covered UAV barriers in `self.0`) into `self.1`,
    /// returning the number of folded barriers.
    fn absorb_null_uav(&mut self, b: &D3D12_RESOURCE_BARRIER) -> Option<u64> {
        if !is_null_uav(b) {
            return None;
        }
        let g = self.1?;
        let merged = merge_scopes(g, full_global_scopes())?;
        self.1 = Some(merged);
        let extra = if !self.0.is_empty() {
            strip_uavs(&mut self.0, global_covers_null_uav(merged))
        } else {
            0
        };
        Some(1 + extra)
    }

    /// If `self.1` is set and `self.0` holds any covered UAV barriers (or a
    /// null UAV barrier that widens `self.1` to `ALL/COMMON -> ALL/COMMON`),
    /// coalesces them and drops covered UAV barriers from `self.0`.
    fn fold_held_null_uav(&mut self) -> u64 {
        let Some(mut cur) = self.1 else {
            return 0;
        };
        let has_null = !self.0.is_empty() && self.0.iter().any(is_null_uav);
        if has_null
            && !global_covers_null_uav(cur)
            && let Some(merged) = merge_scopes(cur, full_global_scopes())
        {
            cur = merged;
            self.1 = Some(cur);
        }
        if !self.0.is_empty() && (global_covers_named_uav(cur) || global_covers_null_uav(cur)) {
            return strip_uavs(&mut self.0, global_covers_null_uav(cur));
        }
        0
    }
}

/// Whether `b` is a legacy null UAV barrier (all writes/reads before -> after).
fn is_null_uav(b: &D3D12_RESOURCE_BARRIER) -> bool {
    // SAFETY: `Type` checked before accessing `UAV`.
    b.Type == D3D12_RESOURCE_BARRIER_TYPE_UAV
        && unsafe { b.Anonymous.UAV.pResource.as_ref() }.is_none()
}

/// Enhanced global barrier scopes covering prior shader/clear UAV writes before
/// the indirect-clamp compute pass reads indirect arguments (and updates the
/// budget UAV when enabled). When `gfx_dirty` is false, narrows `sync_before`
/// from `ALL_SHADING` to `COMPUTE_SHADING`.
pub(crate) fn uav_global_barrier_for(gfx_dirty: bool) -> D3D12_GLOBAL_BARRIER {
    use crate::list::groups::{Scopes, access, sync};
    let sync_before = if gfx_dirty {
        sync::ALL_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW
    } else {
        sync::COMPUTE_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW
    };
    to_d3d12_global(Scopes {
        sync_before,
        sync_after: sync::COMPUTE_SHADING,
        access_before: access::UNORDERED_ACCESS,
        access_after: access::UNORDERED_ACCESS | access::SHADER_RESOURCE,
    })
}

/// Conservative enhanced global barrier covering all shading UAV writers before
/// indirect-clamp reads.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn uav_global_barrier() -> D3D12_GLOBAL_BARRIER {
    uav_global_barrier_for(true)
}

/// Full enhanced global barrier scopes (`ALL/COMMON -> ALL/COMMON`) used when
/// absorbing a generic legacy null UAV barrier that may flush non-UAV caches.
fn full_global_scopes() -> crate::list::groups::Scopes {
    use crate::list::groups::{access, sync};
    crate::list::groups::Scopes {
        sync_before: sync::ALL,
        sync_after: sync::ALL,
        access_before: access::COMMON,
        access_after: access::COMMON,
    }
}

/// Combines two validated enhanced global barriers into one valid barrier
/// covering both, or `None` if the merged scopes cannot be sanitized.
fn merge_scopes(
    a: crate::list::groups::Scopes,
    b: crate::list::groups::Scopes,
) -> Option<crate::list::groups::Scopes> {
    use crate::list::groups::{access, sync};
    let join_side = |s1: u32, a1: u32, s2: u32, a2: u32| {
        let joined_sync = if (s1 | s2) & sync::ALL != 0 { sync::ALL } else { s1 | s2 };
        if a1 == access::COMMON || a2 == access::COMMON {
            (joined_sync, access::COMMON)
        } else {
            (joined_sync, a1 | a2)
        }
    };
    let (sync_before, access_before) = join_side(a.sync_before, a.access_before, b.sync_before, b.access_before);
    let (sync_after, access_after) = join_side(a.sync_after, a.access_after, b.sync_after, b.access_after);
    crate::list::groups::valid(crate::list::groups::Scopes {
        sync_before,
        sync_after,
        access_before,
        access_after,
    })
}

/// Whether an enhanced global barrier `s` covers named UAV barriers (all GPU
/// stages synchronized for UAV or `COMMON` accesses before and after).
fn global_covers_named_uav(s: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::{access, sync};
    let uav_before = s.access_before == access::COMMON || (s.access_before & access::UNORDERED_ACCESS) != 0;
    let uav_after = s.access_after == access::COMMON || (s.access_after & access::UNORDERED_ACCESS) != 0;
    uav_before && uav_after && s.sync_before == sync::ALL && s.sync_after == sync::ALL
}

/// Whether an enhanced global barrier `s` provides full pipeline
/// synchronization (`ALL/COMMON -> ALL/COMMON`), making a generic legacy null
/// UAV barrier redundant.
fn global_covers_null_uav(s: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::{access, sync};
    s.sync_before == sync::ALL
        && s.sync_after == sync::ALL
        && s.access_before == access::COMMON
        && s.access_after == access::COMMON
}

fn global_covers_barrier(s: crate::list::groups::Scopes, b: &D3D12_RESOURCE_BARRIER) -> bool {
    if b.Type != D3D12_RESOURCE_BARRIER_TYPE_UAV {
        return false;
    }
    if is_null_uav(b) {
        global_covers_null_uav(s)
    } else {
        global_covers_named_uav(s)
    }
}

/// Removes legacy UAV barriers from `held` that are covered by an enhanced
/// global barrier, optionally keeping generic null UAV barriers when only
/// named UAV writes are covered (`cover_null == false`), returning how many
/// were dropped.
fn strip_uavs(held: &mut Vec<D3D12_RESOURCE_BARRIER>, cover_null: bool) -> u64 {
    let before = held.len();
    held.retain(|b| b.Type != D3D12_RESOURCE_BARRIER_TYPE_UAV || (!cover_null && is_null_uav(b)));
    (before - held.len()) as u64
}

/// Whether `b` is a UAV barrier already covered by an existing UAV barrier in
/// `held` (either a null full UAV barrier or one naming the same resource).
fn uav_covered(held: &[D3D12_RESOURCE_BARRIER], b: &D3D12_RESOURCE_BARRIER) -> bool {
    if b.Type != D3D12_RESOURCE_BARRIER_TYPE_UAV {
        return false;
    }
    // SAFETY: `Type` checked above.
    let res = unsafe { b.Anonymous.UAV.pResource.as_ref() }.map(|r| windows::core::Interface::as_raw(r) as usize);
    held.iter().any(|h| {
        if h.Type != D3D12_RESOURCE_BARRIER_TYPE_UAV {
            return false;
        }
        // SAFETY: `Type` checked above.
        let h_res = unsafe { h.Anonymous.UAV.pResource.as_ref() }.map(|r| windows::core::Interface::as_raw(r) as usize);
        h_res.is_none() || (res.is_some() && h_res == res)
    })
}

fn to_d3d12_global(s: crate::list::groups::Scopes) -> D3D12_GLOBAL_BARRIER {
    D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC(s.sync_before as i32),
        SyncAfter: D3D12_BARRIER_SYNC(s.sync_after as i32),
        AccessBefore: D3D12_BARRIER_ACCESS(s.access_before as i32),
        AccessAfter: D3D12_BARRIER_ACCESS(s.access_after as i32),
    }
}

/// Since the last frame-rate line: barrier calls asked for while held, calls
/// made of them, and state changes folded into a held one ([`more`]).
pub(crate) static STATS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

pub(crate) struct Rec {
    list: ID3D12GraphicsCommandList,
    list1: Option<ID3D12GraphicsCommandList1>,
    list6: Option<ID3D12GraphicsCommandList6>,
    list7: Option<ID3D12GraphicsCommandList7>,
    any: AtomicBool,
    /// True if a graphics (`VS`/`MS`/`PS`) UAV writer or uncategorized `Deref`
    /// command may have run on this list since the last `ALL_SHADING` UAV
    /// drain (initialized `true` to stay conservative across lists).
    gfx_uav_dirty: AtomicBool,
    held: Mutex<Held>,
}

/// Whether the host device reports `D3D12_OPTIONS12::EnhancedBarriersSupported`.
fn enhanced_barriers_supported() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let Some(host) = crate::host::host() else {
            return false;
        };
        let mut o = windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let ok = unsafe {
            host.device.CheckFeatureSupport(
                windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut o).cast(),
                std::mem::size_of::<windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        ok.is_ok() && o.EnhancedBarriersSupported.as_bool()
    })
}

impl Rec {
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Self {
        let list1 = windows::core::Interface::cast::<ID3D12GraphicsCommandList1>(&list).ok();
        let list6 = windows::core::Interface::cast::<ID3D12GraphicsCommandList6>(&list).ok();
        // The QI succeeds even where the device cannot do enhanced barriers, and the
        // first Barrier() call on it then fails (id 1343). Ask the device instead.
        let list7 = if enhanced_barriers_supported() {
            windows::core::Interface::cast::<ID3D12GraphicsCommandList7>(&list).ok()
        } else {
            None
        };
        Self {
            list,
            list1,
            list6,
            list7,
            any: AtomicBool::new(false),
            gfx_uav_dirty: AtomicBool::new(true),
            held: Mutex::new(Held(Vec::new(), None)),
        }
    }

    /// Raw COM interface pointer identity for diagnostics without flushing barriers
    /// or marking `gfx_uav_dirty`.
    #[inline]
    pub(crate) fn raw_id(&self) -> usize {
        windows::core::Interface::as_raw(&self.list) as usize
    }

    /// Resets per-list barrier tracking when reusing a host list after GPU completion.
    #[inline]
    pub(crate) fn reset_state(&self) {
        self.gfx_uav_dirty.store(true, Relaxed);
    }

    /// Records `barriers` now, or holds them for the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        if !on() {
            // (What was held while it was on goes first.)
            if self.any.load(Relaxed) {
                self.flush();
            }
            if barriers.iter().any(is_null_uav) {
                self.gfx_uav_dirty.store(false, Relaxed);
            }
            // SAFETY: the caller's.
            unsafe { self.list.ResourceBarrier(barriers) };
            return;
        }
        let more = more();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if barriers.iter().any(is_null_uav) {
            self.gfx_uav_dirty.store(false, Relaxed);
        }
        let mut g_scopes = held.1;
        if barriers.len() <= 64 {
            let mut keep = 0u64;
            let mut folded = 0u64;
            for (i, b) in barriers.iter().enumerate() {
                if g_scopes.is_some_and(|g| global_covers_barrier(g, b))
                    || uav_covered(&held.0, b)
                    || (more && fold(&mut held.0, b))
                {
                    folded += 1;
                } else if let Some(n) = held.absorb_null_uav(b) {
                    g_scopes = held.1;
                    folded += n;
                } else {
                    keep |= 1u64 << i;
                }
            }
            if folded > 0 {
                STATS[2].fetch_add(folded, Relaxed);
            }
            if keep != 0 {
                let conflict = !held.0.is_empty()
                    && barriers.iter().enumerate().any(|(i, b)| {
                        keep & (1u64 << i) != 0
                            && named(b).is_some_and(|r| held.0.iter().filter_map(named).any(|h| h == r))
                    });
                if conflict {
                    // SAFETY: as in `flush`.
                    unsafe { self.list.ResourceBarrier(&held.0) };
                    STATS[1].fetch_add(1, Relaxed);
                    held.0.clear();
                }
                let mut late_folded = 0u64;
                for (i, b) in barriers.iter().enumerate() {
                    if keep & (1u64 << i) != 0 {
                        if g_scopes.is_some_and(|g| global_covers_barrier(g, b)) || uav_covered(&held.0, b) {
                            late_folded += 1;
                        } else {
                            // SAFETY: a plain copy of the descriptions; nothing is released
                            // through them (their pointers are borrowed, `ManuallyDrop`).
                            held.0.push(unsafe { std::ptr::read(b) });
                        }
                    }
                }
                if late_folded > 0 {
                    STATS[2].fetch_add(late_folded, Relaxed);
                }
            }
        } else {
            let mut rest: Vec<&D3D12_RESOURCE_BARRIER> = Vec::with_capacity(barriers.len());
            let mut folded = 0u64;
            for b in barriers {
                if g_scopes.is_some_and(|g| global_covers_barrier(g, b))
                    || uav_covered(&held.0, b)
                    || (more && fold(&mut held.0, b))
                {
                    folded += 1;
                } else if let Some(n) = held.absorb_null_uav(b) {
                    g_scopes = held.1;
                    folded += n;
                } else {
                    rest.push(b);
                }
            }
            if folded > 0 {
                STATS[2].fetch_add(folded, Relaxed);
            }
            // A resource whose state changes again: what is held goes first, so
            // that no call holds two changes of one resource.
            if rest.iter().filter_map(|b| named(b)).any(|r| held.0.iter().filter_map(named).any(|h| h == r)) {
                if !held.0.is_empty() {
                    // SAFETY: as in `flush`.
                    unsafe { self.list.ResourceBarrier(&held.0) };
                    STATS[1].fetch_add(1, Relaxed);
                }
                held.0.clear();
            }
            // SAFETY: a plain copy of the descriptions; nothing is released
            // through them (their pointers are borrowed, `ManuallyDrop`).
            let mut late_folded = 0u64;
            for b in rest {
                if g_scopes.is_some_and(|g| global_covers_barrier(g, b)) || uav_covered(&held.0, b) {
                    late_folded += 1;
                } else {
                    held.0.push(unsafe { std::ptr::read(b) });
                }
            }
            if late_folded > 0 {
                STATS[2].fetch_add(late_folded, Relaxed);
            }
        }
        STATS[0].fetch_add(1, Relaxed);
        self.any.store(!held.0.is_empty() || held.1.is_some(), Relaxed);
    }

    /// Flushes any held barriers and records `barriers` immediately without
    /// marking `gfx_uav_dirty`.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers_now(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        if barriers.iter().any(is_null_uav) {
            self.gfx_uav_dirty.store(false, Relaxed);
        }
        // SAFETY: the caller's.
        unsafe { self.list.ResourceBarrier(barriers) };
    }

    /// The list for state that no barrier has to go before: the root
    /// signature, the pipeline, view heaps, root constants, root views,
    /// vertex/index buffers, targets, topology, viewports, scissors, blend
    /// factor, stencil reference and depth bounds (none of them reads or
    /// writes a resource until a draw, clear or dispatch). With [`more`]
    /// what is held stays held; else held barriers flush first.
    pub(crate) fn quiet(&self) -> &ID3D12GraphicsCommandList {
        if !more() && self.any.load(Relaxed) {
            self.flush();
        }
        &self.list
    }

    /// Cached `ID3D12GraphicsCommandList1`, leaving held barriers held when
    /// [`more`] is on (for `OMSetDepthBounds`).
    pub(crate) fn list1_quiet(&self) -> Option<&ID3D12GraphicsCommandList1> {
        if !more() && self.any.load(Relaxed) {
            self.flush();
        }
        self.list1.as_ref()
    }

    /// Cached `ID3D12GraphicsCommandList6`, with held barriers recorded first
    /// (for `DispatchMesh`), conservatively setting `gfx_uav_dirty`.
    #[cfg(test)]
    pub(crate) fn list6(&self) -> Option<&ID3D12GraphicsCommandList6> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.gfx_uav_dirty.store(true, Relaxed);
        self.list6.as_ref()
    }

    /// Flushes any held barriers for a graphics draw or graphics
    /// `ExecuteIndirect`, dirtying `gfx_uav_dirty` only when `writes_uav` is
    /// true.
    pub(crate) fn list_for_draw(&self, writes_uav: bool) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        if writes_uav {
            self.gfx_uav_dirty.store(true, Relaxed);
        }
        &self.list
    }

    /// Flushes any held barriers for `DispatchMesh`, dirtying `gfx_uav_dirty`
    /// only when `writes_uav` is true.
    pub(crate) fn list6_for_draw(&self, writes_uav: bool) -> Option<&ID3D12GraphicsCommandList6> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        if writes_uav {
            self.gfx_uav_dirty.store(true, Relaxed);
        }
        self.list6.as_ref()
    }

    /// Flushes any held barriers for a compute `Dispatch` or indirect dispatch
    /// without dirtying `gfx_uav_dirty`.
    pub(crate) fn list_for_compute(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        &self.list
    }

    /// Flushes any held barriers for an internal indirect-clamp `Dispatch`
    /// without dirtying `gfx_uav_dirty`.
    pub(crate) fn list_for_clamp(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        &self.list
    }

    /// Whether a clamp source barrier must drain graphics shading stages
    /// (`ALL_SHADING`) rather than compute alone (`COMPUTE_SHADING`).
    #[inline]
    pub(crate) fn clamp_src_needs_gfx_drain(&self) -> bool {
        self.gfx_uav_dirty.load(Relaxed)
    }

    /// Records one enhanced global barrier (held and coalesced with adjacent
    /// global barriers when `on()` is enabled, without flushing legacy
    /// transitions so `more()` still folds round-trips across it); `false` if
    /// the list does not take enhanced barriers (nothing recorded).
    ///
    /// # Safety
    /// An open list.
    pub(crate) unsafe fn global(&self, barrier: &D3D12_GLOBAL_BARRIER) -> bool {
        use crate::list::groups::{access, sync};
        let Some(list7) = self.list7.as_ref() else {
            return false;
        };
        let scopes = crate::list::groups::Scopes {
            sync_before: barrier.SyncBefore.0 as u32,
            sync_after: barrier.SyncAfter.0 as u32,
            access_before: barrier.AccessBefore.0 as u32,
            access_after: barrier.AccessAfter.0 as u32,
        };
        if (scopes.sync_before & (sync::ALL | sync::ALL_SHADING)) != 0
            && (scopes.access_before == access::COMMON || (scopes.access_before & access::UNORDERED_ACCESS) != 0)
        {
            self.gfx_uav_dirty.store(false, Relaxed);
        }
        if on() {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            match held.1 {
                Some(prev) => {
                    if let Some(merged) = merge_scopes(prev, scopes) {
                        held.1 = Some(merged);
                    } else {
                        if !held.0.is_empty() {
                            // SAFETY: as in `flush`.
                            unsafe { self.list.ResourceBarrier(&held.0) };
                            held.0.clear();
                            STATS[1].fetch_add(1, Relaxed);
                        }
                        let prev_b = to_d3d12_global(prev);
                        let group = D3D12_BARRIER_GROUP {
                            Type: D3D12_BARRIER_TYPE_GLOBAL,
                            NumBarriers: 1,
                            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &prev_b },
                        };
                        // SAFETY: open list; `prev_b` outlives the call.
                        unsafe { list7.Barrier(&[group]) };
                        held.1 = Some(scopes);
                    }
                }
                None => held.1 = Some(scopes),
            }
            let dropped = held.fold_held_null_uav();
            if dropped > 0 {
                STATS[2].fetch_add(dropped, Relaxed);
            }
            self.any.store(true, Relaxed);
            return true;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: barrier },
        };
        // SAFETY: the caller's; the barrier outlives the call.
        unsafe { list7.Barrier(&[group]) };
        true
    }

    /// What is held goes to the list, in one call.
    fn flush(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.any.store(false, Relaxed);
        if !held.0.is_empty() {
            // SAFETY: the barriers were asked for on this open list, in order;
            // their resources are alive (`Held`).
            unsafe { self.list.ResourceBarrier(&held.0) };
            held.0.clear();
            STATS[1].fetch_add(1, Relaxed);
        }
        if let Some(scopes) = held.1.take()
            && let Some(list7) = self.list7.as_ref()
        {
            let barrier = to_d3d12_global(scopes);
            let group = D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &barrier },
            };
            // SAFETY: open list; `barrier` outlives the call.
            unsafe { list7.Barrier(&[group]) };
        }
    }
}

/// The resource a state change or aliasing names (its interface pointer).
fn named(b: &D3D12_RESOURCE_BARRIER) -> Option<usize> {
    // SAFETY: the union's member is the one `Type` says; a pointer read.
    unsafe {
        let p: Option<&ID3D12Resource> = match b.Type {
            D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => b.Anonymous.Transition.pResource.as_ref(),
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => b.Anonymous.Aliasing.pResourceAfter.as_ref(),
            _ => None,
        };
        p.map(|r| windows::core::Interface::as_raw(r) as usize)
    }
}

/// States no command writes a resource in: a way into another state and back
/// with nothing between changes nothing.
const READ_ONLY: i32 = D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER.0
    | D3D12_RESOURCE_STATE_INDEX_BUFFER.0
    | D3D12_RESOURCE_STATE_DEPTH_READ.0
    | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0
    | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0
    | D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT.0
    | D3D12_RESOURCE_STATE_COPY_SOURCE.0
    | D3D12_RESOURCE_STATE_RESOLVE_SOURCE.0;

/// What a way from `state` and back to it (nothing recorded between) leaves:
/// `Some(false)` nothing, `Some(true)` a wait for the unordered writes
/// before, `None` not known to be either (the two changes stay).
///
/// Render targets and depth writes need no barrier between two draws in the
/// same state (the rasterizer keeps their order); unordered access does, a
/// wait for the writes before. Copies, resolves and the common state (copies
/// promote to it) are left alone.
fn round_trip(state: D3D12_RESOURCE_STATES) -> Option<bool> {
    let s = state.0;
    if state == D3D12_RESOURCE_STATE_UNORDERED_ACCESS {
        return Some(true);
    }
    if state == D3D12_RESOURCE_STATE_RENDER_TARGET || state == D3D12_RESOURCE_STATE_DEPTH_WRITE || (s != 0 && s & !READ_ONLY == 0) {
        return Some(false);
    }
    None
}

/// Folds a state change `b` into the change of the same resource held in
/// `held`, whether it did. Only a whole change (no split, flags none) of the
/// same subresources whose state after is `b`'s before, the only one held of
/// that resource: `A -> B` and `B -> C` become `A -> C`; `A -> B` and
/// `B -> A` go ([`round_trip`]), leaving a wait for unordered writes of the
/// resource where `A` is unordered access.
fn fold(held: &mut Vec<D3D12_RESOURCE_BARRIER>, b: &D3D12_RESOURCE_BARRIER) -> bool {
    if b.Type != D3D12_RESOURCE_BARRIER_TYPE_TRANSITION || b.Flags != D3D12_RESOURCE_BARRIER_FLAG_NONE {
        return false;
    }
    let Some(resource) = named(b) else {
        return false;
    };
    let mut found = None;
    for (i, h) in held.iter().enumerate() {
        if named(h) == Some(resource) {
            if found.is_some() {
                return false;
            }
            found = Some(i);
        }
    }
    let Some(i) = found else {
        return false;
    };
    let h = &held[i];
    if h.Type != D3D12_RESOURCE_BARRIER_TYPE_TRANSITION || h.Flags != D3D12_RESOURCE_BARRIER_FLAG_NONE {
        return false;
    }
    // SAFETY: both are transitions (checked above).
    let (was, now) = unsafe { (&h.Anonymous.Transition, &b.Anonymous.Transition) };
    if was.Subresource != now.Subresource || was.StateAfter != now.StateBefore {
        return false;
    }
    if was.StateBefore != now.StateAfter {
        let (subresource, from, to) = (was.Subresource, was.StateBefore, now.StateAfter);
        // SAFETY: a transition; only plain fields change.
        unsafe {
            let t = &mut *held[i].Anonymous.Transition;
            t.Subresource = subresource;
            t.StateBefore = from;
            t.StateAfter = to;
        }
        return true;
    }
    let Some(wait) = round_trip(was.StateBefore) else {
        return false;
    };
    // (The description is a copy whose pointer is borrowed: nothing to let go.)
    let gone = held.remove(i);
    if wait {
        // SAFETY: a transition (checked above); the pointer is copied, as
        // borrowed as it was.
        let pointer: std::mem::ManuallyDrop<Option<ID3D12Resource>> = unsafe { std::ptr::read(&gone.Anonymous.Transition.pResource) };
        let covered = held.iter().any(|h| {
            // SAFETY: the union's member is the one `Type` says.
            h.Type == D3D12_RESOURCE_BARRIER_TYPE_UAV
                && unsafe { h.Anonymous.UAV.pResource.as_ref() }.is_none_or(|r| windows::core::Interface::as_raw(r) as usize == resource)
        });
        if !covered {
            held.push(D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: pointer }) },
            });
        }
    }
    true
}

impl std::ops::Deref for Rec {
    type Target = ID3D12GraphicsCommandList;

    /// The list, with what is held recorded first.
    fn deref(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.gfx_uav_dirty.store(true, Relaxed);
        &self.list
    }
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    let [asked, made, folded] = [0, 1, 2].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if asked > 0.0 {
        tracing::info!(
            "barrier calls per frame (VICTORY_JOIN_BARRIERS): {asked:.0} asked for, {made:.0} made of them; {folded:.0} state changes \
             folded into a held one (VICTORY_JOIN_BARRIERS_MORE={})",
            u8::from(more())
        );
    }
    crate::list::groups::line(frames);
    crate::list::syncs::line(frames);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer of the host device, or `None` without one.
    fn buffer() -> Option<ID3D12Resource> {
        Some(crate::host::host()?.shared_buffer(65536)?.0)
    }

    fn change(r: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
        crate::host::transition(r, from, to)
    }

    /// (type, resource, before, after) of each.
    fn seen(held: &[D3D12_RESOURCE_BARRIER]) -> Vec<(i32, Option<usize>, i32, i32)> {
        held.iter()
            .map(|h| {
                // SAFETY: the union's member is the one `Type` says.
                unsafe {
                    match h.Type {
                        D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                            let t = &h.Anonymous.Transition;
                            (h.Type.0, named(h), t.StateBefore.0, t.StateAfter.0)
                        }
                        D3D12_RESOURCE_BARRIER_TYPE_UAV => {
                            (h.Type.0, h.Anonymous.UAV.pResource.as_ref().map(|r| windows::core::Interface::as_raw(r) as usize), 0, 0)
                        }
                        _ => (h.Type.0, None, 0, 0),
                    }
                }
            })
            .collect()
    }

    #[test]
    fn a_change_then_the_next_is_one_change() {
        let Some(a) = buffer() else { return };
        let (srv, uav, copy) = (D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        let mut held = vec![change(&a, uav, srv)];
        assert!(fold(&mut held, &change(&a, srv, copy)));
        let id = windows::core::Interface::as_raw(&a) as usize;
        assert_eq!(seen(&held), vec![(D3D12_RESOURCE_BARRIER_TYPE_TRANSITION.0, Some(id), uav.0, copy.0)]);
    }

    #[test]
    fn there_and_back_is_nothing_or_a_wait_for_unordered_writes() {
        let (Some(a), Some(b)) = (buffer(), buffer()) else { return };
        let (srv, uav, depth) =
            (D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_DEPTH_WRITE);
        // Depth writes to shader reads and back: nothing.
        let mut held = vec![change(&b, srv, D3D12_RESOURCE_STATE_COPY_DEST), change(&a, depth, srv)];
        assert!(fold(&mut held, &change(&a, srv, depth)));
        assert_eq!(seen(&held).len(), 1);
        // Unordered access and back: a wait for that resource's writes.
        let mut held = vec![change(&a, uav, srv)];
        assert!(fold(&mut held, &change(&a, srv, uav)));
        let id = windows::core::Interface::as_raw(&a) as usize;
        assert_eq!(seen(&held), vec![(D3D12_RESOURCE_BARRIER_TYPE_UAV.0, Some(id), 0, 0)]);
    }

    #[test]
    fn what_is_not_known_to_be_alike_is_not_folded() {
        let (Some(a), Some(b)) = (buffer(), buffer()) else { return };
        let (srv, dest, common) = (D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        // Copies' state and back: left alone.
        let mut held = vec![change(&a, dest, srv)];
        assert!(!fold(&mut held, &change(&a, srv, dest)));
        // The common state and back: left alone.
        let mut held = vec![change(&a, common, srv)];
        assert!(!fold(&mut held, &change(&a, srv, common)));
        // Not from the state the held one ends in.
        let mut held = vec![change(&a, common, srv)];
        assert!(!fold(&mut held, &change(&a, dest, common)));
        // Another resource: nothing to fold into.
        let mut held = vec![change(&a, common, srv)];
        assert!(!fold(&mut held, &change(&b, srv, dest)));
        // Two held changes of the resource: not one to fold into.
        let mut half = change(&a, common, srv);
        // SAFETY: a transition.
        unsafe { (*half.Anonymous.Transition).Subresource = 0 };
        let mut held = vec![half, change(&a, srv, dest)];
        assert!(!fold(&mut held, &change(&a, dest, srv)));
        // Of one subresource after a change of all of them.
        let mut held = vec![change(&a, common, srv)];
        let mut one = change(&a, srv, dest);
        // SAFETY: a transition.
        unsafe { (*one.Anonymous.Transition).Subresource = 0 };
        assert!(!fold(&mut held, &one));
    }

    /// Held barriers are recorded in one call; a list with them closes and
    /// runs on the card (the debug layer, if on, finds nothing wrong).
    #[test]
    fn folded_barriers_record_and_run() {
        let Some(host) = crate::host::host() else { return };
        let (Some(a), Some(b)) = (buffer(), buffer()) else { return };
        let Ok(list) = host.new_list() else { return };
        let (common, srv, dest) = (D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        let mut held = vec![change(&a, common, dest), change(&b, common, srv)];
        assert!(fold(&mut held, &change(&a, dest, srv)));
        assert!(fold(&mut held, &change(&b, srv, dest)));
        // Back to the common state: not folded away (copies promote to it).
        assert!(!fold(&mut held, &change(&a, srv, common)));
        assert_eq!(held.len(), 2);
        // SAFETY: an open list, live buffers.
        unsafe {
            list.list.barriers(&held);
            list.list.barriers(&[change(&a, srv, common), change(&b, dest, common)]);
        }
        list.close();
    }

    #[test]
    fn uav_barrier_is_covered_by_held_global_barrier() {
        use crate::list::groups::{Scopes, access, sync};
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let full = Scopes {
            sync_before: sync::ALL,
            sync_after: sync::ALL,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        assert!(global_covers_named_uav(full));
        assert!(!global_covers_null_uav(full));
        assert!(!global_covers_barrier(full, &uav));
        let common = full_global_scopes();
        assert!(global_covers_named_uav(common));
        assert!(global_covers_null_uav(common));
        assert!(global_covers_barrier(common, &uav));
        let shading_only = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::ALL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        assert!(!global_covers_named_uav(shading_only));
        let partial = Scopes {
            sync_before: sync::COPY,
            sync_after: sync::ALL_SHADING,
            access_before: access::COPY_DEST,
            access_after: access::SHADER_RESOURCE,
        };
        assert!(!global_covers_named_uav(partial));
        let mut held = vec![uav];
        assert_eq!(strip_uavs(&mut held, false), 0);
        assert_eq!(strip_uavs(&mut held, true), 1);
        assert!(held.is_empty());
    }

    #[test]
    fn null_uav_merges_into_held_global_barrier() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(a) = buffer() else { return };
        let tr = change(&a, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let null_uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let named_uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(a)),
                }),
            },
        };
        let partial = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::EXECUTE_INDIRECT | sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::INDIRECT_ARGUMENT | access::SHADER_RESOURCE,
        };
        let mut held = Held(vec![tr, named_uav], Some(partial));
        // Generic null UAV widens partial global barrier to full ALL/COMMON -> ALL/COMMON
        // and folds held named/null UAVs (never downgrading to UAV-only).
        assert_eq!(held.absorb_null_uav(&null_uav), Some(2));
        assert_eq!(held.0.len(), 1);
        let merged = held.1.expect("merged global barrier");
        assert_eq!(merged.sync_before, sync::ALL);
        assert_eq!(merged.sync_after, sync::ALL);
        assert_eq!(merged.access_before, access::COMMON);
        assert_eq!(merged.access_after, access::COMMON);
        assert!(global_covers_null_uav(merged));
    }

    #[test]
    fn held_null_uav_merges_when_global_arrives() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(a) = buffer() else { return };
        let tr = change(&a, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let partial = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::EXECUTE_INDIRECT | sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::INDIRECT_ARGUMENT | access::SHADER_RESOURCE,
        };
        let mut held = Held(vec![tr, uav], Some(partial));
        assert_eq!(held.fold_held_null_uav(), 1);
        assert_eq!(held.0.len(), 1);
        assert_eq!(held.0[0].Type, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION);
        let merged = held.1.expect("merged global barrier");
        assert_eq!(merged.access_before, access::COMMON);
        assert_eq!(merged.access_after, access::COMMON);
        assert!(global_covers_null_uav(merged));
    }

    #[test]
    fn rec_barriers_and_global_close_across_mixed_uav_and_null_uav() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        if !crate::list::enhanced() {
            return;
        }
        let Some(a) = buffer() else { return };
        let Ok(list) = host.new_list() else { return };
        let tr = change(&a, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let named_uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(a)),
                }),
            },
        };
        let null_uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let partial = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        // SAFETY: open host list and live resources for the test duration.
        unsafe {
            let _ = list.list.global(&to_d3d12_global(partial));
            list.list.barriers(&[tr, named_uav, null_uav]);
            let _ = list.list.global(&uav_global_barrier());
        }
        list.close();
    }

    #[test]
    fn uav_global_barrier_stays_narrow_when_merged_with_compute_barrier() {
        use crate::list::groups::{Scopes, access, scopes_valid, sync};
        let b = uav_global_barrier();
        let clamp = Scopes {
            sync_before: b.SyncBefore.0 as u32,
            sync_after: b.SyncAfter.0 as u32,
            access_before: b.AccessBefore.0 as u32,
            access_after: b.AccessAfter.0 as u32,
        };
        assert!(scopes_valid(&clamp), "uav_global_barrier must be valid D3D12 enhanced scopes");
        assert_eq!(clamp.sync_after, sync::COMPUTE_SHADING);
        let title = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::COMPUTE_SHADING | sync::EXECUTE_INDIRECT,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE | access::INDIRECT_ARGUMENT,
        };
        let merged = merge_scopes(title, clamp).expect("title + clamp scopes merge cleanly");
        assert_eq!(merged.sync_after & sync::ALL, 0, "merged sync_after must not widen to sync::ALL");
        assert_ne!(merged.sync_after & sync::COMPUTE_SHADING, 0);
        assert_ne!(merged.sync_after & sync::EXECUTE_INDIRECT, 0);
    }

    #[test]
    fn uav_global_barrier_for_narrows_to_compute_when_gfx_uav_clean() {
        use crate::list::groups::{access, scopes_valid, sync};
        let dirty = uav_global_barrier_for(true);
        let clean = uav_global_barrier_for(false);
        assert_eq!(dirty.SyncBefore.0 as u32, sync::ALL_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW);
        assert_eq!(clean.SyncBefore.0 as u32, sync::COMPUTE_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW);
        for b in [dirty, clean] {
            let s = crate::list::groups::Scopes {
                sync_before: b.SyncBefore.0 as u32,
                sync_after: b.SyncAfter.0 as u32,
                access_before: b.AccessBefore.0 as u32,
                access_after: b.AccessAfter.0 as u32,
            };
            assert!(scopes_valid(&s));
            assert_eq!(s.sync_after, sync::COMPUTE_SHADING);
            assert_eq!(s.access_before, access::UNORDERED_ACCESS);
            assert_eq!(s.access_after, access::UNORDERED_ACCESS | access::SHADER_RESOURCE);
        }
    }

    #[test]
    fn gfx_uav_dirty_tracks_draws_compute_barriers_and_resets() {
        let Some(host) = crate::host::host() else { return };
        let Ok(list) = host.new_list() else { return };
        let rec = &list.list;
        // Starts conservative (`gfx_uav_dirty == true`).
        assert!(rec.clamp_src_needs_gfx_drain());

        let null_uav = || D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        // SAFETY: open list.
        unsafe { rec.barriers_now(&[null_uav()]) };
        assert!(!rec.clamp_src_needs_gfx_drain());

        // State setup (`quiet`), read-only graphics draws, compute dispatches,
        // and clamp dispatches leave `gfx_uav_dirty` clear.
        let _ = rec.quiet();
        let _ = rec.list_for_draw(false);
        let _ = rec.list6_for_draw(false);
        let _ = rec.list_for_compute();
        let _ = rec.list_for_clamp();
        assert!(!rec.clamp_src_needs_gfx_drain());

        // Graphics draw with UAV stores sets `gfx_uav_dirty`.
        let _ = rec.list_for_draw(true);
        assert!(rec.clamp_src_needs_gfx_drain());

        // Cleared again by an ALL_SHADING enhanced global barrier (if supported) or null UAV barrier.
        if crate::list::enhanced() {
            // SAFETY: open list.
            assert!(unsafe { rec.global(&uav_global_barrier_for(true)) });
        } else {
            // SAFETY: open list.
            unsafe { rec.barriers(&[null_uav()]) };
        }
        assert!(!rec.clamp_src_needs_gfx_drain());

        // Generic `Deref` command conservatively marks `gfx_uav_dirty`.
        let _ = &**rec;
        assert!(rec.clamp_src_needs_gfx_drain());

        // SAFETY: open list.
        unsafe { rec.barriers_now(&[null_uav()]) };
        assert!(!rec.clamp_src_needs_gfx_drain());
        let _ = rec.list6_for_draw(true);
        assert!(rec.clamp_src_needs_gfx_drain());

        // Conservative `list6` fallback also marks `gfx_uav_dirty`.
        unsafe { rec.barriers_now(&[null_uav()]) };
        assert!(!rec.clamp_src_needs_gfx_drain());
        let _ = rec.list6();
        assert!(rec.clamp_src_needs_gfx_drain());

        // `reset_state` restores conservative `true`.
        unsafe { rec.barriers_now(&[null_uav()]) };
        assert!(!rec.clamp_src_needs_gfx_drain());
        rec.reset_state();
        assert!(rec.clamp_src_needs_gfx_drain());
        list.close();
    }

    #[test]
    fn join_barriers_and_more_default_off_and_honor_one_opt_in() {
        use std::ffi::OsStr;
        assert!(!on_for(None));
        assert!(!on_for(Some(OsStr::new("0"))));
        assert!(!on_for(Some(OsStr::new(""))));
        assert!(on_for(Some(OsStr::new("1"))));

        assert!(!more_for(false, None));
        assert!(!more_for(false, Some(OsStr::new("1"))));
        assert!(!more_for(true, None));
        assert!(!more_for(true, Some(OsStr::new("0"))));
        assert!(more_for(true, Some(OsStr::new("1"))));
    }
}
