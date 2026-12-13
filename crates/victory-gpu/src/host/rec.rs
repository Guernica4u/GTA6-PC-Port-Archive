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
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicUsize, Ordering::Relaxed};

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
/// buffer round-trips); `2` holds deferred enhanced buffer barriers emitted in
/// the same `ID3D12GraphicsCommandList7::Barrier` call as `1`; `3` holds prior
/// evicted batches parked while `!work_recorded` so multi-batch barrier-only
/// lists remain omittable and fold cleanly into adjacent preludes in strict order.
/// Held barriers. `0`: legacy resource transitions/UAVs; `1`: pending
/// enhanced global barrier; `2`: pending enhanced buffer barriers; `3`: prior
/// evicted batches parked while `!work_recorded`.
struct Held(
    Vec<D3D12_RESOURCE_BARRIER>,
    Option<crate::list::groups::Scopes>,
    Vec<D3D12_BUFFER_BARRIER>,
    Vec<ParkedBarriers>,
);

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
    fn fold_held_null_uav(&mut self, stage_state: u16) -> u64 {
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
        if !self.0.is_empty()
            && (global_covers_named_uav_for_stage(cur, stage_state) || global_covers_null_uav(cur))
        {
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

/// Whether `barriers` contains a legacy null UAV barrier.
pub(crate) fn has_null_uav(barriers: &[D3D12_RESOURCE_BARRIER]) -> bool {
    barriers.iter().any(is_null_uav)
}

/// Enhanced global barrier scopes covering prior shader/clear UAV writes before
/// the indirect-clamp compute pass reads indirect arguments (and updates the
/// budget UAV when enabled), without stalling unrelated graphics/copy stages.
pub(crate) fn uav_global_barrier() -> D3D12_GLOBAL_BARRIER {
    use crate::list::groups::{Scopes, access, sync};
    // When `VICTORY_INDIRECT_BUDGET=0` (release default), clamp passes only
    // read indirect args/count via SRV and write fresh scratch `dst` (never
    // reading/updating a shared budget UAV across dispatches), so `SHADER_RESOURCE`
    // suffices and allows `uav_global_subsumed` to skip redundant barriers.
    let access_after = if crate::indirect::budget_enabled() {
        access::UNORDERED_ACCESS | access::SHADER_RESOURCE
    } else {
        access::SHADER_RESOURCE
    };
    to_d3d12_global(Scopes {
        sync_before: sync::ALL_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW,
        sync_after: sync::COMPUTE_SHADING,
        access_before: access::UNORDERED_ACCESS,
        access_after,
    })
}

/// Whether enhanced global barrier `g` completely subsumes enhanced buffer
/// barrier `b` (same or broader sync and access on both before and after).
fn global_subsumes_buffer(g: crate::list::groups::Scopes, b: &D3D12_BUFFER_BARRIER) -> bool {
    use crate::list::groups::{access, sync};
    let expand_sync = |mut s: u32| -> u32 {
        if (s & sync::ALL_SHADING) != 0 {
            s |= sync::VERTEX_SHADING | sync::PIXEL_SHADING | sync::COMPUTE_SHADING | sync::NON_PIXEL_SHADING;
        }
        if (s & sync::NON_PIXEL_SHADING) != 0 {
            s |= sync::VERTEX_SHADING | sync::COMPUTE_SHADING;
        }
        if (s & sync::DRAW) != 0 {
            s |= sync::INDEX_INPUT
                | sync::VERTEX_SHADING
                | sync::PIXEL_SHADING
                | sync::DEPTH_STENCIL
                | sync::RENDER_TARGET;
        }
        s
    };
    let sync_covers = |sup: u32, sub: u32| -> bool {
        (sup & sync::ALL) != 0 || ((sub & sync::ALL) == 0 && (sub & !expand_sync(sup)) == 0)
    };
    let access_covers = |sup: u32, sub: u32| -> bool {
        sup == access::COMMON || (sub != access::COMMON && (sub & !sup) == 0)
    };
    let sb = b.SyncBefore.0 as u32;
    let sa = b.SyncAfter.0 as u32;
    let ab = b.AccessBefore.0 as u32;
    let aa = b.AccessAfter.0 as u32;
    sync_covers(g.sync_before, sb)
        && sync_covers(g.sync_after, sa)
        && access_covers(g.access_before, ab)
        && access_covers(g.access_after, aa)
}

/// Whether `scopes` covers all dirty shader/copy producers into `COMPUTE_SHADING`
/// `SHADER_RESOURCE` for a single buffer.
fn scope_covers_compute_srv_with(scopes: crate::list::groups::Scopes, copy_dirty: bool) -> bool {
    use crate::list::groups::{access, sync};
    let drains_cs = (scopes.sync_before
        & (sync::ALL | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING))
        != 0;
    let drains_uav =
        scopes.access_before == access::COMMON || (scopes.access_before & access::UNORDERED_ACCESS) != 0;
    let drains_copy = !copy_dirty
        || ((scopes.sync_before & (sync::ALL | sync::COPY)) != 0
            && (scopes.access_before == access::COMMON
                || (scopes.access_before & access::COPY_DEST) != 0));
    let after_cs = (scopes.sync_after
        & (sync::ALL | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING))
        != 0;
    let after_srv =
        scopes.access_after == access::COMMON || (scopes.access_after & access::SHADER_RESOURCE) != 0;
    drains_cs && drains_uav && drains_copy && after_cs && after_srv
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

/// Whether an enhanced global barrier `s` covers named UAV barriers (every
/// UAV-capable GPU stage synchronized for UAV or `COMMON` accesses before and
/// after).
fn global_covers_named_uav(s: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::{access, sync};
    let uav_before = s.access_before == access::COMMON || (s.access_before & access::UNORDERED_ACCESS) != 0;
    let uav_after = s.access_after == access::COMMON || (s.access_after & access::UNORDERED_ACCESS) != 0;
    let sync_covers_uav = |m: u32| {
        m == sync::ALL
            || ((m & sync::ALL_SHADING) == sync::ALL_SHADING
                && (m & sync::CLEAR_UNORDERED_ACCESS_VIEW) != 0)
    };
    uav_before && uav_after && sync_covers_uav(s.sync_before) && sync_covers_uav(s.sync_after)
}

/// Whether an enhanced global barrier `s` covers named UAV barriers given the
/// current per-list `stage_state`: covers every currently-dirty UAV producer
/// stage before, and `ALL_SHADING` (plus `CLEAR_UNORDERED_ACCESS_VIEW` only
/// when `stage_state` has `STAGE_CLEAR_UAV`) after.
fn global_covers_named_uav_for_stage(s: crate::list::groups::Scopes, stage_state: u16) -> bool {
    use crate::list::groups::{access, sync};
    if global_covers_named_uav(s) {
        return true;
    }
    let uav_before = s.access_before == access::COMMON || (s.access_before & access::UNORDERED_ACCESS) != 0;
    let uav_after = s.access_after == access::COMMON || (s.access_after & access::UNORDERED_ACCESS) != 0;
    if !uav_before || !uav_after {
        return false;
    }
    let before_covers = {
        let m = s.sync_before;
        if m == sync::ALL {
            true
        } else {
            let cs_ok = (stage_state & STAGE_COMPUTE) == 0
                || (m & (sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING)) != 0;
            let gfx_ok = (stage_state & STAGE_GFX_UAV) == 0
                || (m & (sync::DRAW | sync::ALL_SHADING)) != 0
                || (m & (sync::VERTEX_SHADING | sync::PIXEL_SHADING))
                    == (sync::VERTEX_SHADING | sync::PIXEL_SHADING);
            let clr_ok = (stage_state & STAGE_CLEAR_UAV) == 0
                || (m & sync::CLEAR_UNORDERED_ACCESS_VIEW) != 0;
            cs_ok && gfx_ok && clr_ok
        }
    };
    let after_covers = s.sync_after == sync::ALL || (s.sync_after & sync::ALL_SHADING) == sync::ALL_SHADING;
    before_covers && after_covers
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

fn global_covers_barrier(s: crate::list::groups::Scopes, b: &D3D12_RESOURCE_BARRIER, stage_state: u16) -> bool {
    if b.Type != D3D12_RESOURCE_BARRIER_TYPE_UAV {
        return false;
    }
    if is_null_uav(b) {
        global_covers_null_uav(s)
    } else {
        global_covers_named_uav_for_stage(s, stage_state)
    }
}

/// Whether an enhanced global barrier `g` makes prior compute UAV writes (plus
/// `COPY_DEST` writes when `copy_dirty` is true) visible to `EXECUTE_INDIRECT`
/// `INDIRECT_ARGUMENT` reads (issuing PFP sync on AMD).
pub(crate) fn scope_covers_indirect_arg_with(g: crate::list::groups::Scopes, copy_dirty: bool) -> bool {
    use crate::list::groups::{access, sync};
    let cs_before =
        (g.sync_before & (sync::ALL | sync::COMPUTE_SHADING | sync::ALL_SHADING | sync::NON_PIXEL_SHADING)) != 0;
    let uav_before = g.access_before == access::COMMON || (g.access_before & access::UNORDERED_ACCESS) != 0;
    let copy_before = !copy_dirty
        || ((g.sync_before & (sync::ALL | sync::COPY)) != 0
            && (g.access_before == access::COMMON || (g.access_before & access::COPY_DEST) != 0));
    let indirect_after = (g.sync_after & (sync::ALL | sync::EXECUTE_INDIRECT | sync::DRAW)) != 0
        && (g.access_after == access::COMMON || (g.access_after & access::INDIRECT_ARGUMENT) != 0);
    cs_before && uav_before && copy_before && indirect_after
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

/// Whether per-list GPU stage tracking narrows `SyncBefore = ALL_SHADING` to
/// `COMPUTE_SHADING` inside compute-only chains (`VICTORY_NARROW_BARRIERS=0`
/// disables; on by default).
pub(crate) fn narrow_barriers_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var_os("VICTORY_NARROW_BARRIERS").is_some_and(|v| v == "0"))
}

/// Bitmask for `Rec::stage_state`: un-drained GPU stage families (low nibble)
/// and barriers that drained those stages to `COMPUTE_SHADING` or graphics
/// pending a dispatch/draw to establish transitivity (upper bits).
const STAGE_COMPUTE: u16 = 1 << 0;
const STAGE_GFX_READ: u16 = 1 << 1;
const STAGE_GFX_UAV: u16 = 1 << 2;
const STAGE_CLEAR_UAV: u16 = 1 << 3;
pub(crate) const STAGE_ALL: u16 = STAGE_COMPUTE | STAGE_GFX_READ | STAGE_GFX_UAV | STAGE_CLEAR_UAV;
const DRAINED_GFX_READ_TO_CS: u16 = 1 << 4;
const DRAINED_GFX_UAV_TO_CS: u16 = 1 << 5;
const DRAINED_CLEAR_TO_CS: u16 = 1 << 6;
const DRAINED_CS_TO_GFX: u16 = 1 << 7;
const DRAINED_GFX_UAV_TO_GFX: u16 = 1 << 8;
const DRAINED_CLEAR_TO_GFX: u16 = 1 << 9;

/// Narrows `s.sync_before` when `stage_state` proves no graphics shader work,
/// no compute shader work, or no UAV clear work is in flight or unflushed
/// since the last corresponding drain on this command list. Never narrows
/// `sync_after` or `sync::ALL`.
fn narrow_sync_before(
    s: crate::list::groups::Scopes,
    stage_state: u16,
) -> (crate::list::groups::Scopes, bool) {
    use crate::list::groups::{Scopes, access, scopes_valid, sync};
    if (s.sync_before & sync::ALL) != 0 {
        return (s, false);
    }
    let mut sb = s.sync_before;
    let before_uav_only = s.access_before == access::UNORDERED_ACCESS;
    let no_gfx_producer = if before_uav_only {
        (stage_state & STAGE_GFX_UAV) == 0
    } else {
        (stage_state & (STAGE_GFX_READ | STAGE_GFX_UAV)) == 0
    };
    if no_gfx_producer && (sb & (sync::ALL_SHADING | sync::NON_PIXEL_SHADING)) != 0 {
        sb = (sb & !(sync::ALL_SHADING | sync::NON_PIXEL_SHADING)) | sync::COMPUTE_SHADING;
    } else if (stage_state & STAGE_COMPUTE) == 0 {
        if (sb & sync::ALL_SHADING) != 0 {
            sb = (sb & !sync::ALL_SHADING) | sync::VERTEX_SHADING | sync::PIXEL_SHADING;
        }
        if (sb & sync::NON_PIXEL_SHADING) != 0 {
            sb = (sb & !sync::NON_PIXEL_SHADING) | sync::VERTEX_SHADING;
        }
        if (sb & sync::COMPUTE_SHADING) != 0 && (sb & !sync::COMPUTE_SHADING) != 0 {
            sb &= !sync::COMPUTE_SHADING;
        }
    }
    if (stage_state & STAGE_CLEAR_UAV) == 0
        && (sb & sync::CLEAR_UNORDERED_ACCESS_VIEW) != 0
        && (sb & !sync::CLEAR_UNORDERED_ACCESS_VIEW) != 0
    {
        sb &= !sync::CLEAR_UNORDERED_ACCESS_VIEW;
    }
    if sb == s.sync_before {
        return (s, false);
    }
    let narrowed = Scopes { sync_before: sb, ..s };
    if scopes_valid(&narrowed) {
        (narrowed, true)
    } else {
        (s, false)
    }
}

/// Whether a drained consumer `have_sync` mask covers every stage in `need_sync`.
fn uav_sync_subsumes(have_sync: u32, need_sync: u32) -> bool {
    use crate::list::groups::sync;
    if have_sync == 0 {
        return false;
    }
    if have_sync & sync::ALL != 0 {
        return true;
    }
    if need_sync & sync::ALL != 0 {
        return false;
    }
    // Expand `ALL_SHADING` / `NON_PIXEL_SHADING` / `DRAW` on `have_sync`.
    let mut expanded = have_sync;
    if expanded & sync::ALL_SHADING != 0 {
        expanded |= sync::VERTEX_SHADING
            | sync::PIXEL_SHADING
            | sync::COMPUTE_SHADING
            | sync::NON_PIXEL_SHADING;
    }
    if expanded & sync::NON_PIXEL_SHADING != 0 {
        expanded |= sync::VERTEX_SHADING | sync::COMPUTE_SHADING;
    }
    if expanded & sync::DRAW != 0 {
        expanded |= sync::INDEX_INPUT
            | sync::VERTEX_SHADING
            | sync::PIXEL_SHADING
            | sync::DEPTH_STENCIL
            | sync::RENDER_TARGET
            | sync::EXECUTE_INDIRECT;
    }
    (need_sync & !expanded) == 0
}

/// Whether `s` is a shader/clear UAV-only producer barrier whose consumer
/// `(sync_after, access_after)` was already invalidated by earlier full-UAV-stage
/// global barriers (`srv_sync`, `uav_sync`, `common_sync`) with zero intervening
/// UAV writes.
///
/// Every UAV writer (`list_for_compute`, `list_for_graphics(true)`,
/// `list_for_indirect(is_compute || writes_uav)`, `list6(true)`, `list7()`,
/// `Deref`) zeroes all three masks, and `note_uav_sync` populates them only when
/// every currently-dirty UAV stage (`STAGE_COMPUTE`, `STAGE_GFX_UAV`,
/// `STAGE_CLEAR_UAV`) is drained by the barrier.
fn uav_global_subsumed(
    s: crate::list::groups::Scopes,
    srv_sync: u32,
    uav_sync: u32,
    common_sync: u32,
) -> bool {
    use crate::list::groups::{access, sync};
    const UAV_SYNC: u32 = sync::ALL_SHADING
        | sync::NON_PIXEL_SHADING
        | sync::COMPUTE_SHADING
        | sync::VERTEX_SHADING
        | sync::PIXEL_SHADING
        | sync::CLEAR_UNORDERED_ACCESS_VIEW;
    if (srv_sync | uav_sync | common_sync) == 0
        || s.access_before != access::UNORDERED_ACCESS
        || (s.sync_before & !UAV_SYNC) != 0
        || s.sync_before == 0
        || s.sync_after == sync::NONE
    {
        return false;
    }
    if s.access_after == access::COMMON {
        return uav_sync_subsumes(common_sync, s.sync_after);
    }
    if (s.access_after & access::SHADER_RESOURCE) != 0 && !uav_sync_subsumes(srv_sync, s.sync_after) {
        return false;
    }
    if (s.access_after & access::UNORDERED_ACCESS) != 0 && !uav_sync_subsumes(uav_sync, s.sync_after) {
        return false;
    }
    let other = s.access_after & !(access::SHADER_RESOURCE | access::UNORDERED_ACCESS);
    other == 0 || uav_sync_subsumes(common_sync, s.sync_after)
}

/// Whether a buffer barrier's original scopes drain graphics UAV writes into at
/// least one consumer stage so that, until a graphics UAV draw runs again on
/// this list, subsequent UAV-only barriers on the same buffer whose
/// `sync_after` is subsumed by already-drained consumer stages can omit graphics
/// shader producer stages from `SyncBefore`.
fn buffer_drains_gfx_uav(s: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::{access, sync};
    let drains_uav = s.access_before == access::COMMON || (s.access_before & access::UNORDERED_ACCESS) != 0;
    let drains_gfx = (s.sync_before & (sync::ALL | sync::DRAW | sync::ALL_SHADING)) != 0
        || (s.sync_before & (sync::VERTEX_SHADING | sync::PIXEL_SHADING))
            == (sync::VERTEX_SHADING | sync::PIXEL_SHADING);
    drains_uav && drains_gfx && s.sync_after != sync::NONE
}

/// Per-buffer cached consumer drain state on Direct command lists, tracking
/// graphics UAV and graphics non-UAV epochs independently so `COMMON` barriers
/// never skip pending `STAGE_GFX_READ` draws while `UNORDERED_ACCESS`
/// barriers still narrow across read-only graphics draws.
struct BufGfxDrainSlot {
    raw: AtomicUsize,
    uav_epoch: AtomicU32,
    uav_sync_after: AtomicU32,
    any_epoch: AtomicU32,
    any_sync_after: AtomicU32,
}

impl BufGfxDrainSlot {
    const fn new() -> Self {
        Self {
            raw: AtomicUsize::new(0),
            uav_epoch: AtomicU32::new(0),
            uav_sync_after: AtomicU32::new(0),
            any_epoch: AtomicU32::new(0),
            any_sync_after: AtomicU32::new(0),
        }
    }

    fn clear(&self) {
        self.raw.store(0, Relaxed);
        self.uav_epoch.store(0, Relaxed);
        self.uav_sync_after.store(0, Relaxed);
        self.any_epoch.store(0, Relaxed);
        self.any_sync_after.store(0, Relaxed);
    }
}

/// Applies per-buffer `STAGE_GFX_UAV` / `STAGE_GFX_READ` drain narrowing for
/// [`Rec::buffer_barrier`], tracking `(raw, uav_epoch, any_epoch, sync_after)`
/// in a 16-slot cache so subsequent barriers only omit graphics producer
/// stages when prior drains cover `scopes.sync_after`.
fn narrow_buffer_uav_with_cache(
    mut scopes: crate::list::groups::Scopes,
    stage_state: u16,
    target_raw: Option<usize>,
    uav_epoch: u32,
    any_epoch: u32,
    cache: &[BufGfxDrainSlot; 16],
    next: &AtomicU32,
) -> (crate::list::groups::Scopes, bool) {
    use crate::list::groups::access;
    let existing_slot = target_raw.and_then(|raw| {
        cache.iter().position(|slot| {
            slot.raw.load(Relaxed) == raw
                && (slot.uav_epoch.load(Relaxed) == uav_epoch
                    || slot.any_epoch.load(Relaxed) == any_epoch)
        })
    });
    let uav_drained = existing_slot.is_some_and(|idx| {
        cache[idx].uav_epoch.load(Relaxed) == uav_epoch
            && uav_sync_subsumes(cache[idx].uav_sync_after.load(Relaxed), scopes.sync_after)
    });
    let any_drained = existing_slot.is_some_and(|idx| {
        cache[idx].any_epoch.load(Relaxed) == any_epoch
            && uav_sync_subsumes(cache[idx].any_sync_after.load(Relaxed), scopes.sync_after)
    });
    let effective_state = if scopes.access_before == access::UNORDERED_ACCESS && uav_drained {
        stage_state & !STAGE_GFX_UAV
    } else if scopes.access_before == access::COMMON && uav_drained && any_drained {
        stage_state & !(STAGE_GFX_UAV | STAGE_GFX_READ)
    } else if scopes.access_before == access::COMMON && uav_drained {
        stage_state & !STAGE_GFX_UAV
    } else {
        stage_state
    };
    let (narrowed, did_narrow) = narrow_sync_before(scopes, effective_state);
    if did_narrow {
        scopes = narrowed;
    }
    if let Some(raw) = target_raw
        && buffer_drains_gfx_uav(scopes)
    {
        let idx = existing_slot.unwrap_or_else(|| {
            let i = (next.fetch_add(1, Relaxed) as usize) & 15;
            cache[i].raw.store(raw, Relaxed);
            cache[i].uav_epoch.store(0, Relaxed);
            cache[i].uav_sync_after.store(0, Relaxed);
            cache[i].any_epoch.store(0, Relaxed);
            cache[i].any_sync_after.store(0, Relaxed);
            i
        });
        if cache[idx].uav_epoch.load(Relaxed) == uav_epoch {
            cache[idx].uav_sync_after.fetch_or(scopes.sync_after, Relaxed);
        } else {
            cache[idx].uav_sync_after.store(scopes.sync_after, Relaxed);
            cache[idx].uav_epoch.store(uav_epoch, Relaxed);
        }
        if cache[idx].any_epoch.load(Relaxed) == any_epoch {
            cache[idx].any_sync_after.fetch_or(scopes.sync_after, Relaxed);
        } else {
            cache[idx].any_sync_after.store(scopes.sync_after, Relaxed);
            cache[idx].any_epoch.store(any_epoch, Relaxed);
        }
    }
    (scopes, did_narrow)
}

/// Narrows `COMPUTE_SHADING -> (ALL_SHADING | NON_PIXEL_SHADING)` buffer
/// barriers (`UNORDERED_ACCESS -> UAV / SRV / UAV|SRV`) on Direct command lists
/// to `COMPUTE_SHADING -> COMPUTE_SHADING` when flushed specifically for a
/// compute dispatch (`list_for_compute`), deferring any
/// `COMPUTE_SHADING -> VERTEX_SHADING | PIXEL_SHADING` drain until a graphics,
/// indirect-draw, global, or close transition.
fn narrow_compute_buffer_sync_after(barrier: &mut D3D12_BUFFER_BARRIER) -> bool {
    let valid_after_sync = matches!(
        barrier.SyncAfter,
        D3D12_BARRIER_SYNC_ALL_SHADING | D3D12_BARRIER_SYNC_NON_PIXEL_SHADING
    );
    let uav_or_srv = D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_SHADER_RESOURCE;
    let valid_after_access = barrier.AccessAfter == D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
        || barrier.AccessAfter == D3D12_BARRIER_ACCESS_SHADER_RESOURCE
        || barrier.AccessAfter == uav_or_srv;
    if barrier.SyncBefore == D3D12_BARRIER_SYNC_COMPUTE_SHADING
        && valid_after_sync
        && barrier.AccessBefore == D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
        && valid_after_access
    {
        barrier.SyncAfter = D3D12_BARRIER_SYNC_COMPUTE_SHADING;
        true
    } else {
        false
    }
}

/// Whether global barrier `s` already drains `COMPUTE_SHADING` UAV writes into
/// graphics shader stages (`VERTEX_SHADING | PIXEL_SHADING` / `ALL_SHADING` / `ALL`),
/// satisfying any pending lazy `SyncAfter` narrowing.
fn global_drains_cs_uav_to_gfx(s: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::{access, sync};
    let drains_cs = (s.sync_before
        & (sync::ALL | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING))
        != 0;
    let drains_uav =
        s.access_before == access::COMMON || (s.access_before & access::UNORDERED_ACCESS) != 0;
    let after_gfx = (s.sync_after & (sync::ALL | sync::ALL_SHADING)) != 0
        || (s.sync_after & (sync::VERTEX_SHADING | sync::PIXEL_SHADING))
            == (sync::VERTEX_SHADING | sync::PIXEL_SHADING);
    let uav_or_srv = access::UNORDERED_ACCESS | access::SHADER_RESOURCE;
    let after_uav =
        s.access_after == access::COMMON || (s.access_after & uav_or_srv) != 0;
    drains_cs && drains_uav && after_gfx && after_uav
}

/// Whether global barrier `s` satisfies both UAV and SRV post-compute visibility.
#[inline]
fn global_drains_cs_uav_and_srv_to_gfx(s: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::access;
    if !global_drains_cs_uav_to_gfx(s) {
        return false;
    }
    let uav_or_srv = access::UNORDERED_ACCESS | access::SHADER_RESOURCE;
    s.access_after == access::COMMON || (s.access_after & uav_or_srv) == uav_or_srv
}

/// Computes the next `stage_state` after recording a global barrier `s`.
/// A barrier with `SyncAfter = ALL` clears drained stage bits immediately;
/// a barrier targeting `COMPUTE_SHADING` marks `DRAINED_*_TO_CS` so the next
/// actual compute dispatch establishes transitivity and clears the dirty bits;
/// a barrier draining compute into `VERTEX_SHADING`/`ALL_SHADING`/`DRAW` marks
/// `DRAINED_CS_TO_GFX` so the next graphics draw clears `STAGE_COMPUTE`.
pub(crate) fn advance_stage_state_on_global(mut st: u16, s: crate::list::groups::Scopes) -> u16 {
    use crate::list::groups::{access, sync};
    let drains_gfx = (s.sync_before & (sync::ALL | sync::DRAW | sync::ALL_SHADING)) != 0
        || (s.sync_before & (sync::VERTEX_SHADING | sync::PIXEL_SHADING))
            == (sync::VERTEX_SHADING | sync::PIXEL_SHADING);
    let drains_cs = (s.sync_before
        & (sync::ALL | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING))
        != 0;
    let drains_uav =
        s.access_before == access::COMMON || (s.access_before & access::UNORDERED_ACCESS) != 0;
    let drains_clear = (s.sync_before & (sync::ALL | sync::CLEAR_UNORDERED_ACCESS_VIEW)) != 0 && drains_uav;
    let after_all = (s.sync_after & sync::ALL) != 0;
    let after_cs =
        (s.sync_after & (sync::ALL | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING)) != 0;
    let after_gfx_entry = (s.sync_after
        & (sync::ALL | sync::DRAW | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::VERTEX_SHADING))
        != 0;
    if after_all {
        if drains_gfx {
            st &= !(STAGE_GFX_READ | DRAINED_GFX_READ_TO_CS);
            if drains_uav {
                st &= !(STAGE_GFX_UAV | DRAINED_GFX_UAV_TO_CS | DRAINED_GFX_UAV_TO_GFX);
            }
        }
        if drains_cs && drains_uav {
            st &= !(STAGE_COMPUTE | DRAINED_CS_TO_GFX);
        }
        if drains_clear {
            st &= !(STAGE_CLEAR_UAV | DRAINED_CLEAR_TO_CS | DRAINED_CLEAR_TO_GFX);
        }
    } else {
        if after_cs {
            if drains_gfx {
                st |= DRAINED_GFX_READ_TO_CS;
                if drains_uav {
                    st |= DRAINED_GFX_UAV_TO_CS;
                }
            }
            if drains_clear {
                st |= DRAINED_CLEAR_TO_CS;
            }
        }
        if after_gfx_entry {
            if drains_cs && drains_uav {
                st |= DRAINED_CS_TO_GFX;
            }
            if drains_gfx && drains_uav {
                st |= DRAINED_GFX_UAV_TO_GFX;
            }
            if drains_clear {
                st |= DRAINED_CLEAR_TO_GFX;
            }
        }
    }
    st
}

/// Since the last frame-rate line: barrier calls asked for while held, calls
/// made of them, state changes folded into a held one ([`more`]), and enhanced
/// global barriers whose `SyncBefore` was narrowed via per-list stage tracking.
pub(crate) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Pure-CPU tracker of whether a host command list has recorded, or is
/// holding for a later recording, any GPU-executing work since it was made or
/// last reset.
///
/// Pure pipeline/binding state set through [`Rec::quiet`] and
/// [`Rec::list1_quiet`] does not count: D3D12 command lists inherit no state
/// across `ExecuteCommandLists`, so state alone has no observable effect.
#[cfg(test)]
pub(super) struct WorkState {
    recorded: AtomicBool,
    pending: AtomicBool,
}

#[cfg(test)]
impl WorkState {
    pub(super) const fn new() -> Self {
        Self {
            recorded: AtomicBool::new(false),
            pending: AtomicBool::new(false),
        }
    }

    /// Whether a barrier is held for the list's next use (or close).
    #[allow(dead_code)]
    #[inline(always)]
    pub(super) fn has_pending(&self) -> bool {
        self.pending.load(Relaxed)
    }

    #[inline(always)]
    pub(super) fn set_pending(&self, has_any: bool) {
        self.pending.store(has_any, Relaxed);
    }

    /// A command that executes on the GPU (or a barrier recorded now) was put
    /// on the list.
    #[inline(always)]
    pub(super) fn mark_recorded(&self) {
        self.recorded.store(true, Relaxed);
    }

    /// Whether anything the GPU executes was recorded, or is held for later.
    #[inline(always)]
    pub(super) fn has_gpu_work(&self) -> bool {
        self.recorded.load(Relaxed) || self.pending.load(Relaxed)
    }

    #[inline(always)]
    pub(super) fn reset(&self) {
        self.recorded.store(false, Relaxed);
        self.pending.store(false, Relaxed);
    }
}


/// Held barriers parked on a barrier-only `HostList` (`!work_recorded` and zero
/// D3D12 barriers emitted) so submission can omit the empty command list and
/// coalesce its barriers directly into an adjacent pooled prelude command list.
pub(crate) struct ParkedBarriers {
    pub(crate) prior: Vec<ParkedBarriers>,
    pub(crate) legacy: Vec<D3D12_RESOURCE_BARRIER>,
    pub(crate) global: Option<crate::list::groups::Scopes>,
    pub(crate) buffers: Vec<D3D12_BUFFER_BARRIER>,
}

impl ParkedBarriers {
    /// Deep-copies borrowed COM barrier descriptors (`ManuallyDrop`) without
    /// altering reference counts (owned by the `HostList`'s `states` / `kept`).
    unsafe fn clone_borrowed(&self) -> Self {
        // SAFETY: caller upholds borrowed COM lifetimes.
        unsafe {
            Self {
                prior: self.prior.iter().map(|p| p.clone_borrowed()).collect(),
                legacy: self.legacy.iter().map(|b| std::ptr::read(b)).collect(),
                global: self.global,
                buffers: self.buffers.iter().map(|b| std::ptr::read(b)).collect(),
            }
        }
    }
}

// SAFETY: borrowed COM pointers kept alive by the owning `HostList`'s `states`
// and `deferred.kept` until GPU completion of the submission's `Flight`.
unsafe impl Send for ParkedBarriers {}

/// Accumulates and coalesces legacy transitions/UAVs and enhanced global/buffer
/// barriers while recording a merged prelude command list (`PreludeBatch`).
pub(crate) struct BarrierAcc {
    legacy: Vec<D3D12_RESOURCE_BARRIER>,
    global: Option<crate::list::groups::Scopes>,
    buffers: Vec<D3D12_BUFFER_BARRIER>,
}

impl BarrierAcc {
    pub(crate) fn new() -> Self {
        Self {
            legacy: Vec::new(),
            global: None,
            buffers: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.legacy.is_empty() && self.global.is_none() && self.buffers.is_empty()
    }

    /// Flushes all accumulated legacy and enhanced barriers onto `list` / `list7`.
    ///
    /// # Safety
    /// Open command list; all resources referenced by accumulated barriers remain
    /// alive until GPU execution finishes.
    pub(crate) unsafe fn flush(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        list7: Option<&ID3D12GraphicsCommandList7>,
    ) {
        if !self.legacy.is_empty() {
            // SAFETY: caller's contract.
            unsafe { list.ResourceBarrier(&self.legacy) };
            self.legacy.clear();
        }
        let g = self.global.take();
        let has_bufs = !self.buffers.is_empty();
        if (g.is_some() || has_bufs)
            && let Some(list7) = list7
        {
            let global_b = g.map(to_d3d12_global);
            let mut groups: [D3D12_BARRIER_GROUP; 2] = [D3D12_BARRIER_GROUP::default(); 2];
            let mut n = 0usize;
            if let Some(ref gb) = global_b {
                groups[n] = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: gb },
                };
                n += 1;
            }
            if has_bufs {
                groups[n] = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_BUFFER,
                    NumBarriers: self.buffers.len() as u32,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: self.buffers.as_ptr() },
                };
                n += 1;
            }
            // SAFETY: open list; `global_b` and `self.buffers` outlive the call.
            unsafe { list7.Barrier(&groups[..n]) };
            self.buffers.clear();
        } else {
            self.buffers.clear();
        }
    }

    /// Pushes legacy barriers into the accumulator, folding `A->B` + `B->C` ->
    /// `A->C`, collapsing covered UAV barriers, and flushing before any
    /// un-foldable same-resource conflict.
    ///
    /// # Safety
    /// Open command list; barrier resources remain alive until GPU completion.
    pub(crate) unsafe fn push_legacy(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        list7: Option<&ID3D12GraphicsCommandList7>,
        barriers: &[D3D12_RESOURCE_BARRIER],
    ) {
        let use_more = more();
        for b in barriers {
            if self.global.is_some_and(|g| global_covers_barrier(g, b, STAGE_ALL))
                || uav_covered(&self.legacy, b)
                || (use_more && fold(&mut self.legacy, b))
            {
                continue;
            }
            if is_null_uav(b)
                && let Some(g) = self.global
                && let Some(merged) = merge_scopes(g, full_global_scopes())
            {
                self.global = Some(merged);
                if !self.legacy.is_empty() {
                    strip_uavs(&mut self.legacy, global_covers_null_uav(merged));
                }
                continue;
            }
            if named(b).is_some_and(|r| self.legacy.iter().filter_map(named).any(|h| h == r)) {
                // SAFETY: caller's contract.
                unsafe { self.flush(list, list7) };
            }
            // SAFETY: borrowed COM pointer copied bitwise (`ManuallyDrop`).
            self.legacy.push(unsafe { std::ptr::read(b) });
        }
    }

    /// Pushes an enhanced global barrier, coalescing with any compatible pending
    /// global barrier or flushing first if incompatible.
    ///
    /// # Safety
    /// Open command list; barrier resources remain alive until GPU completion.
    pub(crate) unsafe fn push_global(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        list7: Option<&ID3D12GraphicsCommandList7>,
        scopes: crate::list::groups::Scopes,
    ) {
        match self.global {
            Some(prev) => {
                if let Some(merged) = merge_scopes(prev, scopes) {
                    self.global = Some(merged);
                } else {
                    // SAFETY: caller's contract.
                    unsafe { self.flush(list, list7) };
                    self.global = Some(scopes);
                }
            }
            None => self.global = Some(scopes),
        }
        if let Some(cur) = self.global
            && !self.legacy.is_empty()
        {
            self.legacy.retain(|b| !global_covers_barrier(cur, b, STAGE_ALL));
        }
    }

    /// Pushes enhanced buffer barriers, flushing before any duplicate resource.
    ///
    /// # Safety
    /// Open command list; barrier resources remain alive until GPU completion.
    pub(crate) unsafe fn push_buffers(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        list7: Option<&ID3D12GraphicsCommandList7>,
        bufs: &[D3D12_BUFFER_BARRIER],
    ) {
        for b in bufs {
            let target_raw = b.pResource.as_ref().map(|r| windows::core::Interface::as_raw(r) as usize);
            let dup = target_raw.is_some()
                && self.buffers.iter().any(|h| {
                    h.pResource.as_ref().map(|r| windows::core::Interface::as_raw(r) as usize) == target_raw
                });
            if dup {
                // SAFETY: caller's contract.
                unsafe { self.flush(list, list7) };
            }
            // SAFETY: borrowed COM pointer copied bitwise (`ManuallyDrop`).
            self.buffers.push(unsafe { std::ptr::read(b) });
        }
    }

    /// Pushes all legacy, global, and buffer barriers from a parked barrier-only
    /// command list into this accumulator.
    ///
    /// # Safety
    /// Open command list; barrier resources remain alive until GPU completion.
    pub(crate) unsafe fn push_parked(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        list7: Option<&ID3D12GraphicsCommandList7>,
        parked: &ParkedBarriers,
    ) {
        for prev in &parked.prior {
            // SAFETY: caller's contract.
            unsafe { self.push_parked(list, list7, prev) };
        }
        if !parked.legacy.is_empty() {
            // SAFETY: caller's contract.
            unsafe { self.push_legacy(list, list7, &parked.legacy) };
        }
        if let Some(g) = parked.global {
            // SAFETY: caller's contract.
            unsafe { self.push_global(list, list7, g) };
        }
        if !parked.buffers.is_empty() {
            // SAFETY: caller's contract.
            unsafe { self.push_buffers(list, list7, &parked.buffers) };
        }
    }
    /// Pushes a full `ALL/COMMON -> ALL/COMMON` synchronization barrier (for
    /// folded `VICTORY_JOIN_SEND` waited-part boundaries).
    ///
    /// # Safety
    /// Open command list.
    pub(crate) unsafe fn push_wait_for_all(
        &mut self,
        host: &super::Host,
        list: &ID3D12GraphicsCommandList,
        list7: Option<&ID3D12GraphicsCommandList7>,
    ) {
        if list7.is_some() {
            // SAFETY: caller's contract.
            unsafe { self.push_global(list, list7, full_global_scopes()) };
        } else {
            // SAFETY: caller's contract.
            unsafe {
                self.flush(list, None);
                super::place::wait_for_all(host, list);
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Rec(std::sync::Arc<RecInner>);

struct RecInner {
    list: ID3D12GraphicsCommandList,
    list1: Option<ID3D12GraphicsCommandList1>,
    list2: Option<ID3D12GraphicsCommandList2>,
    list5: Option<ID3D12GraphicsCommandList5>,
    list6: Option<ID3D12GraphicsCommandList6>,
    list7: Option<ID3D12GraphicsCommandList7>,
    compute: bool,
    any: AtomicBool,
    /// True once any GPU work (draw, dispatch, indirect, copy, clear, or raw
    /// deref) has been recorded on the current open recording.
    work_recorded: AtomicBool,
    barriers_recorded: AtomicBool,
    /// True when `HostList::close()` left this work list open so submission can
    /// append the next prelude batch onto its tail and close it once.
    deferred_open: AtomicBool,
    /// Conservative per-list bitmask of un-drained GPU stage families and
    /// barriers pending a compute dispatch for transitivity (`STAGE_*` /
    /// `DRAINED_*_TO_CS`). Starts at `STAGE_ALL` on every fresh/reset list.
    stage_state: AtomicU16,
    /// Exact bitmask of producer stage families (`STAGE_*` low nibble) actually
    /// recorded on this list since reset (`STAGE_ALL` on conservative `Deref`
    /// or `list7()` fallback). Used at submission time to narrow initial
    /// `STAGE_ALL` bits using the preceding list's final `stage_state`.
    touched_stages: AtomicU8,
    /// Per-access consumer `sync_after` bitmasks already invalidated by global
    /// barriers that drained all currently-dirty UAV producer stages, with zero
    /// intervening UAV writes (0 = none).
    uav_synced_srv: AtomicU32,
    uav_synced_uav: AtomicU32,
    uav_synced_common: AtomicU32,
    /// True once a global barrier covering pending compute UAV writes (and
    /// `COPY_DEST` when `copy_dirty` was set) -> `EXECUTE_INDIRECT`
    /// `INDIRECT_ARGUMENT` has been recorded with no intervening GPU writer.
    uav_synced_indirect: AtomicBool,
    /// True if a `Deref` command (e.g. `CopyBufferRegion` / `WriteBufferImmediate`)
    /// may have written a buffer on this list without syncing `COPY_DEST -> INDIRECT_ARGUMENT`.
    copy_dirty: AtomicBool,
    /// True if Scarlett `Plan::Arguments` (`0xc3c0` `PFP_SYNC_ME`) fired on
    /// this list and has not yet been honored by a barrier or direct indirect.
    pfp_sync_pending: AtomicBool,
    /// Monotonic epoch bumped whenever any GPU writer or
    /// [`Self::invalidate_indirect_sync`] invalidates per-buffer
    /// `EXECUTE_INDIRECT` synchronization (never 0).
    indirect_sync_gen: AtomicU32,
    /// Lock-free 16-slot cache of `(resource_raw_ptr, sync_gen)` pairs that have
    /// already received a targeted `-> EXECUTE_INDIRECT` buffer barrier at the
    /// current `indirect_sync_gen`.
    indirect_synced_bufs: [(AtomicUsize, AtomicU32); 16],
    indirect_synced_next: AtomicU8,
    /// Lock-free 4-slot cache of `(resource_raw_ptr, sync_gen)` pairs that have
    /// already received a targeted `-> COMPUTE_SHADING / SHADER_RESOURCE` buffer
    /// barrier at the current `indirect_sync_gen`.
    srv_synced_bufs: [(AtomicUsize, AtomicU32); 4],
    srv_synced_next: AtomicU8,
    /// Monotonic epoch bumped on reset and whenever a graphics UAV writer is
    /// recorded on this list (never 0).
    gfx_uav_epoch: AtomicU32,
    /// Monotonic epoch bumped on reset and whenever any graphics stage (UAV or
    /// read-only SRV/CBV/VB) is recorded on this list (never 0).
    gfx_any_epoch: AtomicU32,
    /// Lock-free 16-slot cache of per-resource consumer drain masks keyed by
    /// `(resource_raw_ptr, gfx_uav_epoch, gfx_any_epoch)`.
    uav_buf_gfx_drained: [BufGfxDrainSlot; 16],
    uav_buf_gfx_next: AtomicU32,
    /// True after [`flush_for_compute`] narrows a Direct list compute-only buffer barrier's
    /// `SyncAfter` from `ALL_SHADING` -> `COMPUTE_SHADING`; cleared by a global drain
    /// before any graphics, indirect-draw, raw `Deref`, `list7`, or close operation.
    deferred_cs_to_gfx: AtomicBool,
    /// Per-list barrier counts recorded when `VICTORY_GPU_TIMINGS=1`.
    diag_buf_barriers: AtomicU32,
    diag_global_barriers: AtomicU32,
    diag_legacy_barriers: AtomicU32,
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
    #[allow(dead_code)]
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Self {
        Self::new_with(list, false)
    }

    pub(crate) fn new_with(list: ID3D12GraphicsCommandList, compute: bool) -> Self {
        Self(std::sync::Arc::new(RecInner::new_with(list, compute)))
    }

    #[inline]
    pub(crate) fn reset_indirect_state(&self) {
        self.0.reset_indirect_state();
    }

    #[inline]
    pub(crate) fn work_recorded(&self) -> bool {
        self.0.work_recorded()
    }

    #[inline]
    pub(crate) fn can_omit_from_submit(&self) -> bool {
        self.0.can_omit_from_submit()
    }

    pub(crate) fn clone_parked_barriers(&self) -> Option<ParkedBarriers> {
        self.0.clone_parked_barriers()
    }

    #[inline]
    pub(crate) fn mark_deferred_open(&self) {
        self.0.deferred_open.store(true, std::sync::atomic::Ordering::Release);
    }

    #[inline]
    pub(crate) fn take_deferred_open(&self) -> bool {
        self.0.deferred_open.swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    #[inline]
    pub(crate) fn stage_state(&self) -> u16 {
        self.0.stage_state.load(Relaxed)
    }

    #[inline]
    pub(crate) fn touched_stages(&self) -> u16 {
        u16::from(self.0.touched_stages.load(Relaxed)) & STAGE_ALL
    }

    /// Narrows the low-nibble producer stage bits of `stage_state` using an
    /// upper bound computed across preceding lists in submission order
    /// (`max_stages & STAGE_ALL`), preserving any `DRAINED_*` transitivity bits.
    #[inline]
    pub(crate) fn narrow_stage_state(&self, max_stages: u16) {
        let mask = (max_stages & STAGE_ALL) | !STAGE_ALL;
        self.0.stage_state.fetch_and(mask, Relaxed);
    }

    #[inline]
    pub(crate) fn has_list2(&self) -> bool {
        self.0.has_list2()
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) unsafe fn close(&self) -> windows::core::Result<()> {
        // SAFETY: caller's contract.
        unsafe { self.0.close() }
    }

    #[inline]
    pub(crate) unsafe fn close_or_park(&self, park: bool) -> windows::core::Result<()> {
        // SAFETY: caller's contract.
        unsafe { self.0.close_or_park(park) }
    }

    #[inline]
    pub(crate) unsafe fn close_now(&self) -> windows::core::Result<()> {
        // SAFETY: caller's contract.
        unsafe { self.0.close_or_park(false) }
    }

    #[inline]
    pub(crate) unsafe fn reset(&self, allocator: &ID3D12CommandAllocator) -> windows::core::Result<()> {
        // SAFETY: caller's contract.
        unsafe { self.0.reset(allocator) }
    }

    #[inline]
    pub(crate) fn as_command_list(&self) -> windows::core::Result<ID3D12CommandList> {
        self.0.as_command_list()
    }

    #[inline]
    pub(crate) fn list_for_query(&self) -> &ID3D12GraphicsCommandList {
        self.0.list_for_query()
    }

    #[inline]
    pub(crate) fn list_for_copy_texture(&self) -> &ID3D12GraphicsCommandList {
        self.0.list_for_copy_texture()
    }

    #[inline]
    pub(crate) fn list1_for_copy_texture(&self) -> Option<&ID3D12GraphicsCommandList1> {
        self.0.list1_for_copy_texture()
    }

    #[inline]
    pub(crate) fn list2_for_private_write(&self) -> Option<&ID3D12GraphicsCommandList2> {
        self.0.list2_for_private_write()
    }

    #[inline]
    pub(crate) fn list_for_copy_buffer(&self) -> &ID3D12GraphicsCommandList {
        self.0.list_for_copy_buffer()
    }

    #[inline]
    pub(crate) fn raw(&self) -> usize {
        self.0.raw()
    }

    #[inline]
    pub(crate) fn list_for_compute(&self) -> &ID3D12GraphicsCommandList {
        self.0.list_for_compute()
    }

    #[inline]
    pub(crate) fn list_for_clear_target(&self) -> &ID3D12GraphicsCommandList {
        self.0.list_for_clear_target()
    }

    #[inline]
    pub(crate) fn list_for_graphics(&self, writes_uav: bool) -> &ID3D12GraphicsCommandList {
        self.0.list_for_graphics(writes_uav)
    }

    #[inline]
    pub(crate) fn invalidate_indirect_sync(&self) {
        self.0.invalidate_indirect_sync();
    }

    #[inline]
    pub(crate) fn has_pfp_sync_pending(&self) -> bool {
        self.0.has_pfp_sync_pending()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn indirect_arg_synced(&self) -> bool {
        self.0.indirect_arg_synced()
    }

    #[inline]
    pub(crate) fn is_compute_srv_synced(&self, buf: &ID3D12Resource) -> bool {
        self.0.is_compute_srv_synced(buf)
    }

    #[inline]
    pub(crate) fn list_for_indirect(&self, is_compute: bool, writes_uav: bool) -> &ID3D12GraphicsCommandList {
        self.0.list_for_indirect(is_compute, writes_uav)
    }

    #[inline]
    pub(crate) fn has_enhanced(&self) -> bool {
        self.0.has_enhanced()
    }

    #[inline]
    pub(crate) fn is_compute(&self) -> bool {
        self.0.is_compute()
    }

    #[inline]
    pub(crate) fn take_barrier_diag(&self) -> (u32, u32, u32) {
        self.0.take_barrier_diag()
    }

    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        // SAFETY: caller's contract.
        unsafe { self.0.barriers(barriers) }
    }

    pub(crate) fn quiet(&self) -> &ID3D12GraphicsCommandList {
        self.0.quiet()
    }

    pub(crate) fn list1_quiet(&self) -> Option<&ID3D12GraphicsCommandList1> {
        self.0.list1_quiet()
    }

    pub(crate) fn list5_quiet(&self) -> Option<&ID3D12GraphicsCommandList5> {
        self.0.list5_quiet()
    }

    /// Whether anything the GPU executes was recorded, or is held for later
    /// (`VICTORY_SKIP_EMPTY_LISTS`).
    /// Raw `ID3D12GraphicsCommandList` pointer without flushing or marking work.
    pub(crate) fn as_raw(&self) -> *mut std::ffi::c_void {
        windows::core::Interface::as_raw(&self.0.list)
    }

    pub(crate) fn has_gpu_work(&self) -> bool {
        self.0.work_recorded.load(Relaxed)
            || self.0.barriers_recorded.load(Relaxed)
            || self.0.any.load(Relaxed)
    }

    pub(crate) fn list6(&self, writes_uav: bool) -> Option<&ID3D12GraphicsCommandList6> {
        self.0.list6(writes_uav)
    }

    pub(crate) fn list7(&self) -> Option<&ID3D12GraphicsCommandList7> {
        self.0.list7()
    }

    pub(crate) unsafe fn global(&self, barrier: &D3D12_GLOBAL_BARRIER) -> bool {
        // SAFETY: caller's contract.
        unsafe { self.0.global(barrier) }
    }

    pub(crate) unsafe fn buffer_barrier(&self, barrier: D3D12_BUFFER_BARRIER) -> bool {
        // SAFETY: caller's contract.
        unsafe { self.0.buffer_barrier(barrier) }
    }

    pub(crate) unsafe fn global_and_buffer(
        &self,
        barrier: &D3D12_GLOBAL_BARRIER,
        buf: Option<D3D12_BUFFER_BARRIER>,
    ) -> bool {
        // SAFETY: caller's contract.
        unsafe { self.0.global_and_buffer(barrier, buf) }
    }

    pub(crate) unsafe fn sync_indirect_arg_bufs(
        &self,
        args: &ID3D12Resource,
        counter: Option<&ID3D12Resource>,
    ) -> Option<usize> {
        // SAFETY: caller's contract.
        unsafe { self.0.sync_indirect_arg_bufs(args, counter) }
    }
}

impl RecInner {
    fn new_with(list: ID3D12GraphicsCommandList, compute: bool) -> Self {
        let list1 = windows::core::Interface::cast::<ID3D12GraphicsCommandList1>(&list).ok();
        let list2 = windows::core::Interface::cast::<ID3D12GraphicsCommandList2>(&list).ok();
        let list5 = windows::core::Interface::cast::<ID3D12GraphicsCommandList5>(&list).ok();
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
            list2,
            list5,
            list6,
            list7,
            compute,
            any: AtomicBool::new(false),
            work_recorded: AtomicBool::new(false),
            barriers_recorded: AtomicBool::new(false),
            deferred_open: AtomicBool::new(false),
            stage_state: AtomicU16::new(STAGE_ALL),
            touched_stages: AtomicU8::new(0),
            uav_synced_srv: AtomicU32::new(0),
            uav_synced_uav: AtomicU32::new(0),
            uav_synced_common: AtomicU32::new(0),
            uav_synced_indirect: AtomicBool::new(false),
            copy_dirty: AtomicBool::new(false),
            pfp_sync_pending: AtomicBool::new(false),
            indirect_sync_gen: AtomicU32::new(1),
            indirect_synced_bufs: [const { (AtomicUsize::new(0), AtomicU32::new(0)) }; 16],
            indirect_synced_next: AtomicU8::new(0),
            srv_synced_bufs: [const { (AtomicUsize::new(0), AtomicU32::new(0)) }; 4],
            srv_synced_next: AtomicU8::new(0),
            gfx_uav_epoch: AtomicU32::new(1),
            gfx_any_epoch: AtomicU32::new(1),
            uav_buf_gfx_drained: [const { BufGfxDrainSlot::new() }; 16],
            uav_buf_gfx_next: AtomicU32::new(0),
            deferred_cs_to_gfx: AtomicBool::new(false),
            diag_buf_barriers: AtomicU32::new(0),
            diag_global_barriers: AtomicU32::new(0),
            diag_legacy_barriers: AtomicU32::new(0),
            held: Mutex::new(Held(Vec::new(), None, Vec::new(), Vec::new())),
        }
    }

    #[inline]
    fn bump_indirect_gen(&self) {
        let next = self.indirect_sync_gen.fetch_add(1, Relaxed).wrapping_add(1);
        if next == 0 {
            self.indirect_sync_gen.store(1, Relaxed);
            for (ptr, epoch) in &self.indirect_synced_bufs {
                ptr.store(0, Relaxed);
                epoch.store(0, Relaxed);
            }
            for (ptr, epoch) in &self.srv_synced_bufs {
                ptr.store(0, Relaxed);
                epoch.store(0, Relaxed);
            }
        }
    }

    #[inline]
    fn bump_gfx_uav_epoch(&self) {
        let next = self.gfx_uav_epoch.fetch_add(1, Relaxed).wrapping_add(1);
        if next == 0 {
            self.gfx_uav_epoch.store(1, Relaxed);
            for slot in &self.uav_buf_gfx_drained {
                slot.clear();
            }
        }
    }

    #[inline]
    fn bump_gfx_any_epoch(&self) {
        let next = self.gfx_any_epoch.fetch_add(1, Relaxed).wrapping_add(1);
        if next == 0 {
            self.gfx_any_epoch.store(1, Relaxed);
            for slot in &self.uav_buf_gfx_drained {
                slot.clear();
            }
        }
    }

    #[inline]
    fn clear_uav_sync(&self) {
        self.uav_synced_srv.store(0, Relaxed);
        self.uav_synced_uav.store(0, Relaxed);
        self.uav_synced_common.store(0, Relaxed);
    }

    #[inline]
    fn note_uav_sync(&self, st: u16, scopes: crate::list::groups::Scopes) {
        use crate::list::groups::{access, sync};
        let drains_uav =
            scopes.access_before == access::COMMON || (scopes.access_before & access::UNORDERED_ACCESS) != 0;
        if !drains_uav || scopes.sync_after == sync::NONE {
            return;
        }
        let cs_ok = (st & STAGE_COMPUTE) == 0
            || (scopes.sync_before
                & (sync::ALL | sync::ALL_SHADING | sync::NON_PIXEL_SHADING | sync::COMPUTE_SHADING))
                != 0;
        let gfx_ok = (st & STAGE_GFX_UAV) == 0
            || (scopes.sync_before & (sync::ALL | sync::DRAW | sync::ALL_SHADING)) != 0
            || (scopes.sync_before & (sync::VERTEX_SHADING | sync::PIXEL_SHADING))
                == (sync::VERTEX_SHADING | sync::PIXEL_SHADING);
        let clr_ok = (st & STAGE_CLEAR_UAV) == 0
            || (scopes.sync_before & (sync::ALL | sync::CLEAR_UNORDERED_ACCESS_VIEW)) != 0;
        if !(cs_ok && gfx_ok && clr_ok) {
            return;
        }
        if scopes.access_after == access::COMMON {
            self.uav_synced_common.fetch_or(scopes.sync_after, Relaxed);
            self.uav_synced_srv.fetch_or(scopes.sync_after, Relaxed);
            self.uav_synced_uav.fetch_or(scopes.sync_after, Relaxed);
        } else {
            if (scopes.access_after & access::SHADER_RESOURCE) != 0 {
                self.uav_synced_srv.fetch_or(scopes.sync_after, Relaxed);
            }
            if (scopes.access_after & access::UNORDERED_ACCESS) != 0 {
                self.uav_synced_uav.fetch_or(scopes.sync_after, Relaxed);
            }
        }
    }

    #[inline]
    pub(crate) fn take_barrier_diag(&self) -> (u32, u32, u32) {
        (
            self.diag_buf_barriers.swap(0, Relaxed),
            self.diag_global_barriers.swap(0, Relaxed),
            self.diag_legacy_barriers.swap(0, Relaxed),
        )
    }

    /// Resets per-recording indirect sync tracking when the owning `HostList`
    /// is reset for reuse.
    #[inline]
    pub(crate) fn reset_indirect_state(&self) {
        self.work_recorded.store(false, Relaxed);
        self.barriers_recorded.store(false, Relaxed);
        self.deferred_open.store(false, Relaxed);
        if self.any.swap(false, Relaxed) {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            held.0.clear();
            held.1 = None;
            held.2.clear();
            held.3.clear();
        }
        self.diag_buf_barriers.store(0, Relaxed);
        self.diag_global_barriers.store(0, Relaxed);
        self.diag_legacy_barriers.store(0, Relaxed);
        self.stage_state.store(STAGE_ALL, Relaxed);
        self.touched_stages.store(0, Relaxed);
        self.clear_uav_sync();
        self.uav_synced_indirect.store(false, Relaxed);
        self.copy_dirty.store(false, Relaxed);
        self.pfp_sync_pending.store(false, Relaxed);
        self.deferred_cs_to_gfx.store(false, Relaxed);
        self.bump_indirect_gen();
        self.bump_gfx_uav_epoch();
        self.bump_gfx_any_epoch();
    }

    /// Whether any GPU work command (draw, dispatch, indirect, copy, clear, or
    /// untracked deref) has already been recorded on this open recording.
    #[inline]
    pub(crate) fn work_recorded(&self) -> bool {
        self.work_recorded.load(Relaxed)
    }

    /// Whether this command list recorded zero GPU work and emitted zero D3D12
    /// barriers directly into the underlying command list (any held barriers
    /// remain parked in `self.held` and can be folded into an adjacent prelude).
    #[inline]
    pub(crate) fn can_omit_from_submit(&self) -> bool {
        !self.work_recorded.load(Relaxed) && !self.barriers_recorded.load(Relaxed)
    }

    /// Clones any parked held barriers (for folding a barrier-only list into a
    /// merged prelude command list) without mutating `self.held` so re-submission
    /// before reset remains safe.
    pub(crate) fn clone_parked_barriers(&self) -> Option<ParkedBarriers> {
        if !self.any.load(Relaxed) {
            return None;
        }
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.0.is_empty() && held.1.is_none() && held.2.is_empty() && held.3.is_empty() {
            return None;
        }
        // SAFETY: `Held` holds borrowed `ManuallyDrop` COM pointers kept alive
        // by the owning `HostList`'s `states` and `deferred.kept` until GPU completion.
        let prior = held.3.iter().map(|p| unsafe { p.clone_borrowed() }).collect();
        let legacy = held.0.iter().map(|b| unsafe { std::ptr::read(b) }).collect();
        let buffers = held.2.iter().map(|b| unsafe { std::ptr::read(b) }).collect();
        Some(ParkedBarriers { prior, legacy, global: held.1, buffers })
    }

    /// Whether this command list supports `ID3D12GraphicsCommandList2`
    /// (`WriteBufferImmediate`), without flushing or dirtying stage tracking.
    #[inline]
    pub(crate) fn has_list2(&self) -> bool {
        self.list2.is_some()
    }

    /// Closes the underlying command list after flushing any held barriers,
    /// without marking stage/copy tracking dirty.
    ///
    /// # Safety
    /// An open command list.
    #[inline]
    #[allow(dead_code)]
    pub(crate) unsafe fn close(&self) -> windows::core::Result<()> {
        // SAFETY: caller guarantees an open command list.
        unsafe { self.close_or_park(false) }
    }

    /// Closes the underlying command list; when `park` is true and neither GPU
    /// work nor direct D3D12 barriers were recorded, leaves held barriers parked
    /// in `self.held` so submission can omit this command list and fold its
    /// barriers into an adjacent prelude command list.
    ///
    /// # Safety
    /// An open command list.
    #[inline]
    pub(crate) unsafe fn close_or_park(&self, park: bool) -> windows::core::Result<()> {
        let parked = park && self.can_omit_from_submit();
        if self.any.load(Relaxed) && !parked {
            self.flush();
        }
        if !parked {
            self.flush_deferred_cs_to_gfx();
        }
        // SAFETY: caller guarantees an open command list.
        unsafe { self.list.Close() }
    }

    /// Resets the underlying command list with `allocator` (only after the
    /// list has closed and finished executing).
    ///
    /// # Safety
    /// List is closed and not in flight on the GPU.
    #[inline]
    pub(crate) unsafe fn reset(&self, allocator: &ID3D12CommandAllocator) -> windows::core::Result<()> {
        // SAFETY: caller's contract.
        unsafe { self.list.Reset(allocator, None) }
    }

    /// Casts the closed command list to `ID3D12CommandList` for queue
    /// submission without flushing or dirtying stage tracking.
    #[inline]
    pub(crate) fn as_command_list(&self) -> windows::core::Result<ID3D12CommandList> {
        windows::core::Interface::cast(&self.list)
    }

    /// Underlying command list for timestamp query end/resolve on close:
    /// flushes held barriers (and any pending deferred compute->graphics drain)
    /// without dirtying stage or copy tracking.
    #[inline]
    pub(crate) fn list_for_query(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        } else {
            self.flush_deferred_cs_to_gfx();
        }
        &self.list
    }

    /// Underlying command list for texture copies/resolves (`CopyResource` on
    /// textures, `CopyTextureRegion`, `ResolveSubresource`) and host-private
    /// readback copies: flushes held barriers and marks work recorded without
    /// dirtying shader stages or buffer/indirect sync tracking.
    #[inline]
    pub(crate) fn list_for_copy_texture(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.work_recorded.store(true, Relaxed);
        &self.list
    }

    /// Cached `ID3D12GraphicsCommandList1` for texture `ResolveSubresourceRegion`.
    #[inline]
    pub(crate) fn list1_for_copy_texture(&self) -> Option<&ID3D12GraphicsCommandList1> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.work_recorded.store(true, Relaxed);
        self.list1.as_ref()
    }

    /// Cached `ID3D12GraphicsCommandList2` for host-private `WriteBufferImmediate`
    /// (e.g. zeroing the list's private indirect-budget buffer): flushes held
    /// barriers without dirtying title shader or indirect-arg tracking.
    #[inline]
    pub(crate) fn list2_for_private_write(&self) -> Option<&ID3D12GraphicsCommandList2> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.work_recorded.store(true, Relaxed);
        self.list2.as_ref()
    }

    /// Underlying command list for placed title buffer copies (`place_copy` /
    /// `place_source`), which immediately emit targeted post-copy barriers
    /// covering `COPY_DEST -> INDIRECT_ARGUMENT`: flushes held barriers and
    /// bumps indirect sync without poisoning `copy_dirty` for unrelated buffers.
    #[inline]
    pub(crate) fn list_for_copy_buffer(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.work_recorded.store(true, Relaxed);
        self.uav_synced_indirect.store(false, Relaxed);
        self.bump_indirect_gen();
        &self.list
    }

    /// Raw interface pointer of the underlying command list for diagnostic
    /// identity keys without flushing held barriers or dirtying stage tracking.
    #[inline]
    pub(crate) fn raw(&self) -> usize {
        windows::core::Interface::as_raw(&self.list) as usize
    }

    #[inline]
    fn record_compute_stage(&self) {
        self.touched_stages.fetch_or(STAGE_COMPUTE as u8, Relaxed);
        let mut st = self.stage_state.load(Relaxed);
        if (st & DRAINED_GFX_READ_TO_CS) != 0 {
            st &= !(STAGE_GFX_READ | DRAINED_GFX_READ_TO_CS);
        }
        if (st & DRAINED_GFX_UAV_TO_CS) != 0 {
            st &= !(STAGE_GFX_UAV | DRAINED_GFX_UAV_TO_CS | DRAINED_GFX_UAV_TO_GFX);
        }
        if (st & DRAINED_CLEAR_TO_CS) != 0 {
            st &= !(STAGE_CLEAR_UAV | DRAINED_CLEAR_TO_CS | DRAINED_CLEAR_TO_GFX);
        }
        st = (st | STAGE_COMPUTE) & !DRAINED_CS_TO_GFX;
        self.stage_state.store(st, Relaxed);
    }

    #[inline]
    fn record_graphics_stage(&self, writes_uav: bool) {
        let touched = STAGE_GFX_READ | if writes_uav { STAGE_GFX_UAV } else { 0 };
        self.touched_stages.fetch_or(touched as u8, Relaxed);
        let mut st = self.stage_state.load(Relaxed);
        if (st & DRAINED_CS_TO_GFX) != 0 {
            st &= !(STAGE_COMPUTE | DRAINED_CS_TO_GFX);
        }
        if (st & DRAINED_GFX_UAV_TO_GFX) != 0 {
            st &= !(STAGE_GFX_UAV | DRAINED_GFX_UAV_TO_CS | DRAINED_GFX_UAV_TO_GFX);
        }
        if (st & DRAINED_CLEAR_TO_GFX) != 0 {
            st &= !(STAGE_CLEAR_UAV | DRAINED_CLEAR_TO_CS | DRAINED_CLEAR_TO_GFX);
        }
        st = (st | STAGE_GFX_READ) & !DRAINED_GFX_READ_TO_CS;
        self.bump_gfx_any_epoch();
        if writes_uav {
            st = (st | STAGE_GFX_UAV) & !(DRAINED_GFX_UAV_TO_CS | DRAINED_GFX_UAV_TO_GFX);
            self.bump_gfx_uav_epoch();
        }
        self.stage_state.store(st, Relaxed);
    }

    /// Command list for compute `Dispatch`: flushes held barriers (narrowing
    /// `COMPUTE_SHADING -> ALL_SHADING` UAV buffer barriers on Direct lists down
    /// to `COMPUTE_SHADING -> COMPUTE_SHADING`), marks only compute dirty, and
    /// invalidates indirect UAV sync.
    #[inline]
    pub(crate) fn list_for_compute(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush_for_compute();
        }
        self.work_recorded.store(true, Relaxed);
        self.record_compute_stage();
        self.clear_uav_sync();
        self.uav_synced_indirect.store(false, Relaxed);
        self.bump_indirect_gen();
        &self.list
    }

    /// Command list for fixed-function `ClearRenderTargetView` /
    /// `ClearDepthStencilView`: flushes held barriers without dirtying compute,
    /// graphics UAV, or copy tracking (target clears never touch those stages).
    #[inline]
    pub(crate) fn list_for_clear_target(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.work_recorded.store(true, Relaxed);
        &self.list
    }

    /// Command list for graphics `DrawInstanced` / `DrawIndexedInstanced`:
    /// flushes held barriers and any lazy compute-to-graphics UAV drain, marks
    /// graphics shading dirty (and `STAGE_GFX_UAV` / indirect invalidation
    /// only when the pipeline performs UAV stores), without falsely marking `copy_dirty`.
    #[inline]
    pub(crate) fn list_for_graphics(&self, writes_uav: bool) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.flush_deferred_cs_to_gfx();
        self.work_recorded.store(true, Relaxed);
        self.record_graphics_stage(writes_uav);
        if writes_uav {
            self.clear_uav_sync();
            self.uav_synced_indirect.store(false, Relaxed);
            self.bump_indirect_gen();
        }
        &self.list
    }

    /// Marks indirect argument buffers unsynced (e.g. Scarlett `0xc3c0`
    /// `Plan::Arguments` / `PFP_SYNC_ME`) so the next direct `ExecuteIndirect`
    /// of any kind emits a targeted `-> EXECUTE_INDIRECT` buffer barrier.
    #[inline]
    pub(crate) fn invalidate_indirect_sync(&self) {
        self.uav_synced_indirect.store(false, Relaxed);
        self.pfp_sync_pending.store(true, Relaxed);
        self.bump_indirect_gen();
    }

    /// Whether a deferred `Plan::Arguments` (`0xc3c0`) PFP sync is pending on
    /// this command list.
    #[inline]
    pub(crate) fn has_pfp_sync_pending(&self) -> bool {
        self.pfp_sync_pending.load(Relaxed)
    }

    /// Command list for `ExecuteIndirect`: flushes held barriers, updates
    /// compute vs graphics stage tracking without setting `copy_dirty`, and
    /// invalidates indirect argument sync only when the indirect operation may
    /// write UAVs.
    #[inline]
    pub(crate) fn list_for_indirect(&self, is_compute: bool, writes_uav: bool) -> &ID3D12GraphicsCommandList {
        if is_compute {
            if self.any.load(Relaxed) {
                self.flush_for_compute();
            }
        } else {
            if self.any.load(Relaxed) {
                self.flush();
            }
            self.flush_deferred_cs_to_gfx();
        }
        self.work_recorded.store(true, Relaxed);
        if is_compute {
            self.record_compute_stage();
        } else {
            self.record_graphics_stage(writes_uav);
        }
        if is_compute || writes_uav {
            self.clear_uav_sync();
            if is_compute {
                self.uav_synced_indirect.store(false, Relaxed);
                self.bump_indirect_gen();
            }
        }
        &self.list
    }

    /// Whether this command list supports D3D12 Enhanced Barriers (`ID3D12GraphicsCommandList7`).
    #[inline]
    pub(crate) fn has_enhanced(&self) -> bool {
        self.list7.is_some()
    }

    /// Whether this command list records onto `D3D12_COMMAND_LIST_TYPE_COMPUTE`.
    #[inline]
    pub(crate) fn is_compute(&self) -> bool {
        self.compute
    }

    /// Records `barriers` now, or holds them for the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        if barriers.iter().any(is_null_uav) {
            self.stage_state.store(0, Relaxed);
            if !self.copy_dirty.load(Relaxed) {
                self.uav_synced_indirect.store(true, Relaxed);
            }
        }
        if !on() {
            // (What was held while it was on goes first.)
            if self.any.load(Relaxed) {
                self.flush();
            }
            // SAFETY: the caller's.
            unsafe { self.list.ResourceBarrier(barriers) };
            if crate::host::gpu_timings::on() {
                self.diag_legacy_barriers.fetch_add(barriers.len() as u32, Relaxed);
            }
            self.barriers_recorded.store(true, Relaxed);
            return;
        }
        let more = more();
        let st = self.stage_state.load(Relaxed);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let mut g_scopes = held.1;
        if barriers.len() <= 64 {
            let mut keep = 0u64;
            let mut folded = 0u64;
            for (i, b) in barriers.iter().enumerate() {
                if g_scopes.is_some_and(|g| global_covers_barrier(g, b, st))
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
                let extra = held.fold_held_null_uav(st);
                STATS[2].fetch_add(folded + extra, Relaxed);
            }
            if keep != 0 {
                let conflict = !held.0.is_empty()
                    && barriers.iter().enumerate().any(|(i, b)| {
                        keep & (1u64 << i) != 0
                            && named(b).is_some_and(|r| held.0.iter().filter_map(named).any(|h| h == r))
                    });
                if conflict {
                    if !self.work_recorded.load(Relaxed) {
                        let legacy = std::mem::take(&mut held.0);
                        held.3.push(ParkedBarriers {
                            prior: Vec::new(),
                            legacy,
                            global: None,
                            buffers: Vec::new(),
                        });
                    } else {
                        // SAFETY: as in `flush`.
                        unsafe { self.list.ResourceBarrier(&held.0) };
                        if crate::host::gpu_timings::on() {
                            self.diag_legacy_barriers.fetch_add(held.0.len() as u32, Relaxed);
                        }
                        self.barriers_recorded.store(true, Relaxed);
                        STATS[1].fetch_add(1, Relaxed);
                        held.0.clear();
                    }
                }
                let mut late_folded = 0u64;
                for (i, b) in barriers.iter().enumerate() {
                    if keep & (1u64 << i) != 0 {
                        if g_scopes.is_some_and(|g| global_covers_barrier(g, b, st)) || uav_covered(&held.0, b) {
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
                if g_scopes.is_some_and(|g| global_covers_barrier(g, b, st))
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
                let extra = held.fold_held_null_uav(st);
                STATS[2].fetch_add(folded + extra, Relaxed);
            }
            // A resource whose state changes again: what is held goes first, so
            // that no call holds two changes of one resource.
            if !held.0.is_empty()
                && rest.iter().filter_map(|b| named(b)).any(|r| held.0.iter().filter_map(named).any(|h| h == r))
            {
                if !self.work_recorded.load(Relaxed) {
                    let legacy = std::mem::take(&mut held.0);
                    held.3.push(ParkedBarriers {
                        prior: Vec::new(),
                        legacy,
                        global: None,
                        buffers: Vec::new(),
                    });
                } else {
                    // SAFETY: as in `flush`.
                    unsafe { self.list.ResourceBarrier(&held.0) };
                    if crate::host::gpu_timings::on() {
                        self.diag_legacy_barriers.fetch_add(held.0.len() as u32, Relaxed);
                    }
                    self.barriers_recorded.store(true, Relaxed);
                    STATS[1].fetch_add(1, Relaxed);
                    held.0.clear();
                }
            }
            // SAFETY: a plain copy of the descriptions; nothing is released
            // through them (their pointers are borrowed, `ManuallyDrop`).
            let mut late_folded = 0u64;
            for b in rest {
                if g_scopes.is_some_and(|g| global_covers_barrier(g, b, st)) || uav_covered(&held.0, b) {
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
        self.any.store(
            !held.0.is_empty() || held.1.is_some() || !held.2.is_empty() || !held.3.is_empty(),
            Relaxed,
        );
    }

    /// The list for state that no barrier has to go before: the root
    /// signature, the pipeline, view heaps, root constants, root views,
    /// vertex/index buffers, targets, topology, viewports, scissors, blend
    /// factor, stencil reference and depth bounds (none of them reads or
    /// writes a resource until a draw, clear or dispatch, which goes through
    /// `Deref`). With [`more`] what is held stays held; else as `Deref`.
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

    /// Cached `ID3D12GraphicsCommandList5`, leaving held barriers held when
    /// [`more`] is on (for `RSSetShadingRate` / `RSSetShadingRateImage`).
    pub(crate) fn list5_quiet(&self) -> Option<&ID3D12GraphicsCommandList5> {
        if !more() && self.any.load(Relaxed) {
            self.flush();
        }
        self.list5.as_ref()
    }

    /// Cached `ID3D12GraphicsCommandList6`, with held barriers recorded first
    /// (for `DispatchMesh`).
    pub(crate) fn list6(&self, writes_uav: bool) -> Option<&ID3D12GraphicsCommandList6> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.flush_deferred_cs_to_gfx();
        self.work_recorded.store(true, Relaxed);
        self.record_graphics_stage(writes_uav);
        if writes_uav {
            self.clear_uav_sync();
            self.uav_synced_indirect.store(false, Relaxed);
            self.bump_indirect_gen();
        }
        self.list6.as_ref()
    }

    /// Cached `ID3D12GraphicsCommandList7`, with held barriers recorded first
    /// (for direct enhanced barriers in host passes such as HWRT).
    pub(crate) fn list7(&self) -> Option<&ID3D12GraphicsCommandList7> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.flush_deferred_cs_to_gfx();
        self.work_recorded.store(true, Relaxed);
        self.stage_state.store(STAGE_ALL, Relaxed);
        self.touched_stages.store(STAGE_ALL as u8, Relaxed);
        self.clear_uav_sync();
        self.bump_gfx_uav_epoch();
        self.bump_gfx_any_epoch();
        self.list7.as_ref()
    }

    /// Records one enhanced global barrier (held and coalesced with adjacent
    /// global barriers when `on()` is enabled, without flushing legacy
    /// transitions so `more()` still folds round-trips across it); `false` if
    /// the list does not take enhanced barriers (nothing recorded).
    ///
    /// # Safety
    /// An open list.
    pub(crate) unsafe fn global(&self, barrier: &D3D12_GLOBAL_BARRIER) -> bool {
        let Some(list7) = self.list7.as_ref() else {
            return false;
        };
        let mut scopes = crate::list::groups::Scopes {
            sync_before: barrier.SyncBefore.0 as u32,
            sync_after: barrier.SyncAfter.0 as u32,
            access_before: barrier.AccessBefore.0 as u32,
            access_after: barrier.AccessAfter.0 as u32,
        };
        if self.compute {
            scopes = crate::list::groups::for_compute(scopes);
        }
        let st = self.stage_state.load(Relaxed);
        if !self.compute && narrow_barriers_on() {
            if !self.copy_dirty.load(Relaxed)
                && uav_global_subsumed(
                    scopes,
                    self.uav_synced_srv.load(Relaxed),
                    self.uav_synced_uav.load(Relaxed),
                    self.uav_synced_common.load(Relaxed),
                )
            {
                STATS[2].fetch_add(1, Relaxed);
                return true;
            }
            let (narrowed, did_narrow) = narrow_sync_before(scopes, st);
            if did_narrow {
                scopes = narrowed;
                STATS[3].fetch_add(1, Relaxed);
            }
        }
        let next_st = advance_stage_state_on_global(st, scopes);
        self.stage_state.store(next_st, Relaxed);
        self.note_uav_sync(st, scopes);
        if scope_covers_indirect_arg_with(scopes, self.copy_dirty.load(Relaxed)) {
            self.uav_synced_indirect.store(true, Relaxed);
            self.copy_dirty.store(false, Relaxed);
            self.pfp_sync_pending.store(false, Relaxed);
        }
        if on() {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            match held.1 {
                Some(prev) => {
                    if let Some(merged) = merge_scopes(prev, scopes) {
                        held.1 = Some(merged);
                    } else if !self.work_recorded.load(Relaxed) {
                        let legacy = std::mem::take(&mut held.0);
                        held.3.push(ParkedBarriers {
                            prior: Vec::new(),
                            legacy,
                            global: Some(prev),
                            buffers: Vec::new(),
                        });
                        held.1 = Some(scopes);
                    } else {
                        if !held.0.is_empty() {
                            // SAFETY: as in `flush`.
                            unsafe { self.list.ResourceBarrier(&held.0) };
                            if crate::host::gpu_timings::on() {
                                self.diag_legacy_barriers.fetch_add(held.0.len() as u32, Relaxed);
                            }
                            self.barriers_recorded.store(true, Relaxed);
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
                        if crate::host::gpu_timings::on() {
                            self.diag_global_barriers.fetch_add(1, Relaxed);
                        }
                        self.barriers_recorded.store(true, Relaxed);
                        held.1 = Some(scopes);
                    }
                }
                None => held.1 = Some(scopes),
            }
            let dropped = held.fold_held_null_uav(st);
            if dropped > 0 {
                STATS[2].fetch_add(dropped, Relaxed);
            }
            if let Some(g) = held.1
                && !held.2.is_empty()
            {
                let before_len = held.2.len();
                held.2.retain(|b| !global_subsumes_buffer(g, b));
                let stripped = (before_len - held.2.len()) as u64;
                if stripped > 0 {
                    STATS[2].fetch_add(stripped, Relaxed);
                }
            }
            self.any.store(true, Relaxed);
            return true;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        let sanitized = to_d3d12_global(scopes);
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &sanitized },
        };
        // SAFETY: the caller's; `sanitized` outlives the call.
        unsafe { list7.Barrier(&[group]) };
        if global_drains_cs_uav_and_srv_to_gfx(scopes) {
            self.deferred_cs_to_gfx.store(false, Relaxed);
        }
        if crate::host::gpu_timings::on() {
            self.diag_global_barriers.fetch_add(1, Relaxed);
        }
        self.barriers_recorded.store(true, Relaxed);
        true
    }

    /// Records one enhanced buffer barrier (held and coalesced into the same
    /// `ID3D12GraphicsCommandList7::Barrier` call as a pending enhanced global
    /// barrier when `on()` is enabled); `false` if enhanced barriers are
    /// unavailable on this list.
    ///
    /// # Safety
    /// An open list; `barrier.pResource` is kept alive until the list finishes.
    pub(crate) unsafe fn buffer_barrier(&self, mut barrier: D3D12_BUFFER_BARRIER) -> bool {
        let Some(list7) = self.list7.as_ref() else {
            return false;
        };
        let mut scopes = crate::list::groups::Scopes {
            sync_before: barrier.SyncBefore.0 as u32,
            sync_after: barrier.SyncAfter.0 as u32,
            access_before: barrier.AccessBefore.0 as u32,
            access_after: barrier.AccessAfter.0 as u32,
        };
        let target_raw = barrier.pResource.as_ref().map(|r| windows::core::Interface::as_raw(r) as usize);
        if self.compute {
            scopes = crate::list::groups::for_compute(scopes);
        } else if narrow_barriers_on() {
            if !self.copy_dirty.load(Relaxed)
                && uav_global_subsumed(
                    scopes,
                    self.uav_synced_srv.load(Relaxed),
                    self.uav_synced_uav.load(Relaxed),
                    self.uav_synced_common.load(Relaxed),
                )
            {
                STATS[2].fetch_add(1, Relaxed);
                return true;
            }
            let (narrowed, did_narrow) = narrow_buffer_uav_with_cache(
                scopes,
                self.stage_state.load(Relaxed),
                target_raw,
                self.gfx_uav_epoch.load(Relaxed),
                self.gfx_any_epoch.load(Relaxed),
                &self.uav_buf_gfx_drained,
                &self.uav_buf_gfx_next,
            );
            scopes = narrowed;
            if did_narrow {
                STATS[3].fetch_add(1, Relaxed);
            }
        }
        barrier.SyncBefore = D3D12_BARRIER_SYNC(scopes.sync_before as i32);
        barrier.SyncAfter = D3D12_BARRIER_SYNC(scopes.sync_after as i32);
        barrier.AccessBefore = D3D12_BARRIER_ACCESS(scopes.access_before as i32);
        barrier.AccessAfter = D3D12_BARRIER_ACCESS(scopes.access_after as i32);
        let copy_dirty = self.copy_dirty.load(Relaxed);
        if let Some(raw) = target_raw {
            let epoch = self.indirect_sync_gen.load(Relaxed);
            if scope_covers_indirect_arg_with(scopes, copy_dirty) {
                let idx = (self.indirect_synced_next.fetch_add(1, Relaxed) as usize) & 15;
                self.indirect_synced_bufs[idx].0.store(raw, Relaxed);
                self.indirect_synced_bufs[idx].1.store(epoch, Relaxed);
            }
            if scope_covers_compute_srv_with(scopes, copy_dirty) {
                let idx = (self.srv_synced_next.fetch_add(1, Relaxed) as usize) & 3;
                self.srv_synced_bufs[idx].0.store(raw, Relaxed);
                self.srv_synced_bufs[idx].1.store(epoch, Relaxed);
            }
        }
        if on() {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            let dup_idx = target_raw.and_then(|tr| {
                held.2.iter().position(|h| {
                    h.pResource.as_ref().map(|r| windows::core::Interface::as_raw(r) as usize) == Some(tr)
                })
            });
            if let Some(idx) = dup_idx {
                let prev = &mut held.2[idx];
                // Fold back-to-back placed copies on the same buffer with zero
                // intervening work: `COPY/COPY_DEST -> shader` followed by
                // `shader -> COPY/(COPY_DEST|COPY_SOURCE)` becomes a single
                // `COPY/COPY_DEST -> COPY/(COPY_DEST|COPY_SOURCE)` barrier.
                if prev.SyncBefore == D3D12_BARRIER_SYNC_COPY
                    && prev.AccessBefore == D3D12_BARRIER_ACCESS_COPY_DEST
                    && barrier.SyncAfter == D3D12_BARRIER_SYNC_COPY
                    && (barrier.AccessAfter == D3D12_BARRIER_ACCESS_COPY_DEST
                        || barrier.AccessAfter == D3D12_BARRIER_ACCESS_COPY_SOURCE)
                {
                    prev.SyncAfter = D3D12_BARRIER_SYNC_COPY;
                    prev.AccessAfter = barrier.AccessAfter;
                    STATS[2].fetch_add(1, Relaxed);
                    self.any.store(true, Relaxed);
                    return true;
                }
                let prev_s = crate::list::groups::Scopes {
                    sync_before: prev.SyncBefore.0 as u32,
                    sync_after: prev.SyncAfter.0 as u32,
                    access_before: prev.AccessBefore.0 as u32,
                    access_after: prev.AccessAfter.0 as u32,
                };
                if let Some(merged) = merge_scopes(prev_s, scopes) {
                    prev.SyncBefore = D3D12_BARRIER_SYNC(merged.sync_before as i32);
                    prev.SyncAfter = D3D12_BARRIER_SYNC(merged.sync_after as i32);
                    prev.AccessBefore = D3D12_BARRIER_ACCESS(merged.access_before as i32);
                    prev.AccessAfter = D3D12_BARRIER_ACCESS(merged.access_after as i32);
                    STATS[2].fetch_add(1, Relaxed);
                    self.any.store(true, Relaxed);
                    return true;
                }
                if !self.work_recorded.load(Relaxed) {
                    let buffers = std::mem::take(&mut held.2);
                    held.3.push(ParkedBarriers {
                        prior: Vec::new(),
                        legacy: Vec::new(),
                        global: None,
                        buffers,
                    });
                } else {
                    let group = D3D12_BARRIER_GROUP {
                        Type: D3D12_BARRIER_TYPE_BUFFER,
                        NumBarriers: held.2.len() as u32,
                        Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: held.2.as_ptr() },
                    };
                    // SAFETY: open list; buffered resources stay alive until reset.
                    unsafe { list7.Barrier(&[group]) };
                    if crate::host::gpu_timings::on() {
                        self.diag_buf_barriers.fetch_add(held.2.len() as u32, Relaxed);
                    }
                    self.barriers_recorded.store(true, Relaxed);
                    held.2.clear();
                }
            }
            held.2.push(barrier);
            self.any.store(true, Relaxed);
            return true;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_BUFFER,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &barrier },
        };
        // SAFETY: open list; `barrier` outlives the call.
        unsafe { list7.Barrier(&[group]) };
        if crate::host::gpu_timings::on() {
            self.diag_buf_barriers.fetch_add(1, Relaxed);
        }
        self.barriers_recorded.store(true, Relaxed);
        true
    }

    /// Records an enhanced global barrier and optional enhanced buffer barrier
    /// in a single `ID3D12GraphicsCommandList7::Barrier` call (or coalesces both
    /// into `held` when `on()` is enabled). Returns `false` if enhanced
    /// barriers are unavailable on this list.
    ///
    /// # Safety
    /// An open list; any resource in `buf` stays alive until GPU completion.
    pub(crate) unsafe fn global_and_buffer(
        &self,
        barrier: &D3D12_GLOBAL_BARRIER,
        buf: Option<D3D12_BUFFER_BARRIER>,
    ) -> bool {
        let Some(list7) = self.list7.as_ref() else {
            return false;
        };
        if on() || buf.is_none() {
            // SAFETY: caller's contract.
            let ok = unsafe { self.global(barrier) };
            if ok && let Some(b) = buf {
                // SAFETY: caller's contract.
                let _ = unsafe { self.buffer_barrier(b) };
            }
            return ok;
        }
        let mut scopes = crate::list::groups::Scopes {
            sync_before: barrier.SyncBefore.0 as u32,
            sync_after: barrier.SyncAfter.0 as u32,
            access_before: barrier.AccessBefore.0 as u32,
            access_after: barrier.AccessAfter.0 as u32,
        };
        if self.compute {
            scopes = crate::list::groups::for_compute(scopes);
        }
        let st = self.stage_state.load(Relaxed);
        let skip_global = !self.compute
            && narrow_barriers_on()
            && !self.copy_dirty.load(Relaxed)
            && uav_global_subsumed(
                scopes,
                self.uav_synced_srv.load(Relaxed),
                self.uav_synced_uav.load(Relaxed),
                self.uav_synced_common.load(Relaxed),
            );
        if skip_global {
            STATS[2].fetch_add(1, Relaxed);
            let b = buf.expect("checked above");
            // SAFETY: caller's contract.
            return unsafe { self.buffer_barrier(b) };
        }
        if !self.compute && narrow_barriers_on() {
            let (narrowed, did_narrow) = narrow_sync_before(scopes, st);
            if did_narrow {
                scopes = narrowed;
                STATS[3].fetch_add(1, Relaxed);
            }
        }
        let next_st = advance_stage_state_on_global(st, scopes);
        self.stage_state.store(next_st, Relaxed);
        self.note_uav_sync(st, scopes);
        if scope_covers_indirect_arg_with(scopes, self.copy_dirty.load(Relaxed)) {
            self.uav_synced_indirect.store(true, Relaxed);
            self.copy_dirty.store(false, Relaxed);
            self.pfp_sync_pending.store(false, Relaxed);
        }
        let mut b = buf.expect("checked above");
        if self.compute {
            let b_scopes = crate::list::groups::for_compute(crate::list::groups::Scopes {
                sync_before: b.SyncBefore.0 as u32,
                sync_after: b.SyncAfter.0 as u32,
                access_before: b.AccessBefore.0 as u32,
                access_after: b.AccessAfter.0 as u32,
            });
            b.SyncBefore = D3D12_BARRIER_SYNC(b_scopes.sync_before as i32);
            b.SyncAfter = D3D12_BARRIER_SYNC(b_scopes.sync_after as i32);
            b.AccessBefore = D3D12_BARRIER_ACCESS(b_scopes.access_before as i32);
            b.AccessAfter = D3D12_BARRIER_ACCESS(b_scopes.access_after as i32);
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        let sanitized = to_d3d12_global(scopes);
        let groups = [
            D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &sanitized },
            },
            D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_BUFFER,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &b },
            },
        ];
        // SAFETY: open list; both barrier structs and `b.pResource` outlive the call.
        unsafe { list7.Barrier(&groups) };
        if global_drains_cs_uav_and_srv_to_gfx(scopes) {
            self.deferred_cs_to_gfx.store(false, Relaxed);
        }
        if crate::host::gpu_timings::on() {
            self.diag_global_barriers.fetch_add(1, Relaxed);
            self.diag_buf_barriers.fetch_add(1, Relaxed);
        }
        self.barriers_recorded.store(true, Relaxed);
        true
    }

    #[inline]
    #[cfg(test)]
    pub(crate) fn indirect_arg_synced(&self) -> bool {
        self.uav_synced_indirect.load(Relaxed)
    }

    /// Ensures `args` (and optional `counter`) have a targeted
    /// `COMPUTE_SHADING [| COPY] -> EXECUTE_INDIRECT` enhanced buffer barrier
    /// recorded before direct `ExecuteIndirect`, skipping buffers already
    /// covered by a global barrier or the 4-slot current-epoch cache.
    ///
    /// # Safety
    /// Open command list; `args` and `counter` stay alive until GPU completion.
    pub(crate) unsafe fn sync_indirect_arg_bufs(
        &self,
        args: &ID3D12Resource,
        counter: Option<&ID3D12Resource>,
    ) -> Option<usize> {
        self.list7.as_ref()?;
        if self.uav_synced_indirect.load(Relaxed) {
            return Some(0);
        }
        let epoch = self.indirect_sync_gen.load(Relaxed);
        let is_synced = |raw: usize| {
            self.indirect_synced_bufs
                .iter()
                .any(|(p, g)| g.load(Relaxed) == epoch && p.load(Relaxed) == raw)
        };
        let mut need = [None; 2];
        let mut n = 0usize;
        let args_raw = windows::core::Interface::as_raw(args) as usize;
        if !is_synced(args_raw) {
            need[n] = Some((args, args_raw));
            n += 1;
        }
        if let Some(cnt) = counter {
            let cnt_raw = windows::core::Interface::as_raw(cnt) as usize;
            if cnt_raw != args_raw && !is_synced(cnt_raw) {
                need[n] = Some((cnt, cnt_raw));
                n += 1;
            }
        }
        if n == 0 {
            return Some(0);
        }
        use crate::list::groups::{access, sync};
        let copy_dirty = self.copy_dirty.load(Relaxed);
        let mut sb = sync::COMPUTE_SHADING;
        let mut ab = access::UNORDERED_ACCESS;
        if copy_dirty {
            sb |= sync::COPY;
            ab |= access::COPY_DEST;
        }
        for slot in need.iter().take(n) {
            let (res, _) = slot.expect("populated above");
            let b = D3D12_BUFFER_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC(sb as i32),
                SyncAfter: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT,
                AccessBefore: D3D12_BARRIER_ACCESS(ab as i32),
                AccessAfter: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT,
                // SAFETY: borrowed COM pointer kept alive by caller (`list.keep`); `ManuallyDrop` prevents release.
                pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(res) }),
                Offset: 0,
                Size: u64::MAX,
            };
            // SAFETY: caller guarantees open list and live resources.
            if !unsafe { self.buffer_barrier(b) } {
                return None;
            }
        }
        self.pfp_sync_pending.store(false, Relaxed);
        for slot in need.iter().take(n) {
            let (_, raw) = slot.expect("populated above");
            let idx = (self.indirect_synced_next.fetch_add(1, Relaxed) as usize) & 15;
            self.indirect_synced_bufs[idx].0.store(raw, Relaxed);
            self.indirect_synced_bufs[idx].1.store(epoch, Relaxed);
        }
        Some(n)
    }

    /// Whether `buf` is already synchronized for `COMPUTE_SHADING` / `SHADER_RESOURCE`
    /// reads with zero intervening writes (via either a prior full-UAV global barrier
    /// or a targeted `buffer_barrier` in the current epoch).
    fn is_compute_srv_synced(&self, buf: &ID3D12Resource) -> bool {
        if self.list7.is_none() || self.pfp_sync_pending.load(Relaxed) || self.copy_dirty.load(Relaxed) {
            return false;
        }
        use crate::list::groups::sync;
        let srv_mask = self.uav_synced_srv.load(Relaxed) | self.uav_synced_common.load(Relaxed);
        if srv_mask != 0 && uav_sync_subsumes(srv_mask, sync::COMPUTE_SHADING) {
            return true;
        }
        let epoch = self.indirect_sync_gen.load(Relaxed);
        let raw = windows::core::Interface::as_raw(buf) as usize;
        self.srv_synced_bufs
            .iter()
            .any(|(p, g)| g.load(Relaxed) == epoch && p.load(Relaxed) == raw)
    }

    /// Emits one batch of legacy and enhanced global/buffer barriers to `self.list`.
    fn emit_batch(
        &self,
        legacy: &mut Vec<D3D12_RESOURCE_BARRIER>,
        global: Option<crate::list::groups::Scopes>,
        buffers: &mut Vec<D3D12_BUFFER_BARRIER>,
    ) {
        if !legacy.is_empty() {
            // SAFETY: the barriers were asked for on this open list, in order;
            // their resources are alive (`Held`).
            unsafe { self.list.ResourceBarrier(legacy) };
            if crate::host::gpu_timings::on() {
                self.diag_legacy_barriers.fetch_add(legacy.len() as u32, Relaxed);
            }
            self.barriers_recorded.store(true, Relaxed);
            legacy.clear();
            STATS[1].fetch_add(1, Relaxed);
        }
        let has_bufs = !buffers.is_empty();
        if (global.is_some() || has_bufs)
            && let Some(list7) = self.list7.as_ref()
        {
            if crate::host::gpu_timings::on() {
                if global.is_some() {
                    self.diag_global_barriers.fetch_add(1, Relaxed);
                }
                if has_bufs {
                    self.diag_buf_barriers.fetch_add(buffers.len() as u32, Relaxed);
                }
            }
            let global_b = global.map(to_d3d12_global);
            let mut groups: [D3D12_BARRIER_GROUP; 2] = [D3D12_BARRIER_GROUP::default(); 2];
            let mut n = 0usize;
            if let Some(ref gb) = global_b {
                groups[n] = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: gb },
                };
                n += 1;
            }
            if has_bufs {
                groups[n] = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_BUFFER,
                    NumBarriers: buffers.len() as u32,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: buffers.as_ptr() },
                };
                n += 1;
            }
            // SAFETY: open list; `global_b` and `buffers` outlive the call.
            unsafe { list7.Barrier(&groups[..n]) };
            if global.is_some_and(global_drains_cs_uav_and_srv_to_gfx) {
                self.deferred_cs_to_gfx.store(false, Relaxed);
            }
            self.barriers_recorded.store(true, Relaxed);
            buffers.clear();
        } else {
            buffers.clear();
        }
    }

    fn flush_deferred_cs_to_gfx(&self) {
        if self.compute || !self.deferred_cs_to_gfx.swap(false, Relaxed) {
            return;
        }
        let Some(list7) = self.list7.as_ref() else {
            return;
        };
        let barrier = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            SyncAfter: D3D12_BARRIER_SYNC_VERTEX_SHADING | D3D12_BARRIER_SYNC_PIXEL_SHADING,
            AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
        };
        let group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &barrier },
        };
        // SAFETY: open direct command list; `barrier` outlives the call.
        unsafe { list7.Barrier(&[group]) };
        if crate::host::gpu_timings::on() {
            self.diag_global_barriers.fetch_add(1, Relaxed);
        }
        self.barriers_recorded.store(true, Relaxed);
    }

    fn flush_inner(&self, for_compute: bool) {
        let narrow_compute = for_compute && !self.compute && narrow_barriers_on();
        {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            self.any.store(false, Relaxed);
            for mut batch in held.3.drain(..) {
                let mut narrowed = false;
                if narrow_compute {
                    for b in &mut batch.buffers {
                        narrowed |= narrow_compute_buffer_sync_after(b);
                    }
                }
                self.emit_batch(&mut batch.legacy, batch.global, &mut batch.buffers);
                if narrowed {
                    self.deferred_cs_to_gfx.store(true, Relaxed);
                }
            }
            let g = held.1.take();
            let Held(ref mut legacy, _, ref mut buffers, _) = *held;
            let mut narrowed = false;
            if narrow_compute {
                for b in buffers.iter_mut() {
                    narrowed |= narrow_compute_buffer_sync_after(b);
                }
            }
            self.emit_batch(legacy, g, buffers);
            if narrowed {
                self.deferred_cs_to_gfx.store(true, Relaxed);
            }
        }
        if !for_compute {
            self.flush_deferred_cs_to_gfx();
        }
    }

    /// What is held goes to the list, in strict recording order.
    fn flush(&self) {
        self.flush_inner(false);
    }

    /// Flushes held barriers right before a compute dispatch, lazily narrowing
    /// Direct-list `COMPUTE_SHADING -> ALL_SHADING` UAV buffer barriers.
    fn flush_for_compute(&self) {
        self.flush_inner(true);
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
        let s = &*self.0;
        if s.any.load(Relaxed) {
            s.flush();
        }
        s.flush_deferred_cs_to_gfx();
        s.work_recorded.store(true, Relaxed);
        s.stage_state.store(STAGE_ALL, Relaxed);
        s.touched_stages.store(STAGE_ALL as u8, Relaxed);
        s.clear_uav_sync();
        s.uav_synced_indirect.store(false, Relaxed);
        s.copy_dirty.store(true, Relaxed);
        s.bump_indirect_gen();
        s.bump_gfx_uav_epoch();
        s.bump_gfx_any_epoch();
        &s.list
    }
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    let [asked, made, folded, narrowed] = [0, 1, 2, 3].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if asked > 0.0 || narrowed > 0.0 {
        tracing::info!(
            "barrier calls per frame (VICTORY_JOIN_BARRIERS): {asked:.0} asked for, {made:.0} made of them; {folded:.0} state changes \
             folded into a held one (VICTORY_JOIN_BARRIERS_MORE={}), {narrowed:.0} global SyncBefore narrowed",
            u8::from(more())
        );
    }
    crate::list::groups::line(frames);
    crate::list::syncs::line(frames);
    crate::draw::vrs_line(frames);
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
        assert!(!global_covers_barrier(full, &uav, STAGE_ALL));
        let common = full_global_scopes();
        assert!(global_covers_named_uav(common));
        assert!(global_covers_null_uav(common));
        assert!(global_covers_barrier(common, &uav, STAGE_ALL));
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
        let mut held = Held(vec![tr, named_uav], Some(partial), Vec::new(), Vec::new());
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
        let mut held = Held(vec![tr, uav], Some(partial), Vec::new(), Vec::new());
        assert_eq!(held.fold_held_null_uav(STAGE_ALL), 1);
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
    fn sync_indirect_arg_bufs_tracks_globals_copies_and_per_buf_cache() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        if !crate::list::enhanced() {
            return;
        }
        let Some(buf_a) = buffer() else { return };
        let Some(buf_b) = buffer() else { return };
        let Ok(hl) = host.new_list() else { return };
        let rec = &hl.list;
        if !rec.has_enhanced() {
            hl.close();
            return;
        }
        let _ = host.log_messages();

        let cs_srv_only = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        let uav_to_indirect = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::EXECUTE_INDIRECT,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::INDIRECT_ARGUMENT,
        };
        let copy_uav_to_indirect = Scopes {
            sync_before: sync::ALL_SHADING | sync::COPY,
            sync_after: sync::EXECUTE_INDIRECT,
            access_before: access::UNORDERED_ACCESS | access::COPY_DEST,
            access_after: access::INDIRECT_ARGUMENT,
        };

        assert!(!scope_covers_indirect_arg_with(cs_srv_only, false));
        assert!(scope_covers_indirect_arg_with(uav_to_indirect, false));
        assert!(!scope_covers_indirect_arg_with(uav_to_indirect, true));
        assert!(scope_covers_indirect_arg_with(copy_uav_to_indirect, true));

        assert!(!rec.indirect_arg_synced());
        // SAFETY: open list, live buffers.
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, None) }, Some(1));
        let _ = rec.list_for_indirect(false, false);
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, None) }, Some(0));
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, Some(&buf_b)) }, Some(1));
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, Some(&buf_b)) }, Some(0));

        // Writer invalidates cache; CS-SRV-only global does not cover EXECUTE_INDIRECT.
        let _ = rec.list_for_indirect(true, true);
        assert!(unsafe { rec.global(&to_d3d12_global(cs_srv_only)) });
        assert!(!rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, None) }, Some(1));

        // UAV->EXECUTE_INDIRECT global covers all buffers when !copy_dirty.
        let _ = rec.list_for_indirect(true, true);
        assert!(unsafe { rec.global(&to_d3d12_global(uav_to_indirect)) });
        assert!(rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_b, None) }, Some(0));

        // Direct compute `list_for_compute` invalidates UAV sync WITHOUT setting `copy_dirty`.
        let _ = rec.list_for_compute();
        assert!(!rec.indirect_arg_synced());
        assert!(unsafe { rec.global(&to_d3d12_global(uav_to_indirect)) });
        assert!(rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, None) }, Some(0));

        // Non-UAV graphics draw (`list_for_graphics(false)`) preserves indirect sync and `copy_dirty == false`.
        let _ = rec.list_for_graphics(false);
        assert!(rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, None) }, Some(0));

        // `invalidate_indirect_sync` (0xc3c0) sets pfp_sync_pending and forces targeted barrier.
        assert!(!rec.has_pfp_sync_pending());
        rec.invalidate_indirect_sync();
        assert!(rec.has_pfp_sync_pending());
        assert!(!rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_b, None) }, Some(1));
        assert!(!rec.has_pfp_sync_pending());

        // `Deref` (CopyBufferRegion) marks copy_dirty: UAV-only global is insufficient.
        let _ = &**rec;
        assert!(unsafe { rec.global(&to_d3d12_global(uav_to_indirect)) });
        assert!(!rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_a, None) }, Some(1));

        // COPY|ALL_SHADING -> EXECUTE_INDIRECT global clears copy_dirty and syncs.
        assert!(unsafe { rec.global(&to_d3d12_global(copy_uav_to_indirect)) });
        assert!(rec.indirect_arg_synced());
        assert_eq!(unsafe { rec.sync_indirect_arg_bufs(&buf_b, None) }, Some(0));

        hl.close();
        assert_eq!(host.log_messages(), None);
    }

    #[test]
    fn global_and_buffer_records_cleanly_on_d3d12() {
        let Some(host) = crate::host::host() else { return };
        if !crate::list::enhanced() {
            return;
        }
        let Some(buf) = buffer() else { return };
        let Ok(hl) = host.new_list() else { return };
        let rec = &hl.list;
        if !rec.has_enhanced() {
            hl.close();
            return;
        }
        let _ = host.log_messages();
        let b = D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT,
            SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            AccessBefore: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT,
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            // SAFETY: borrowed COM pointer kept alive by `buf` until after `hl.close()`.
            pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(&buf) }),
            Offset: 0,
            Size: u64::MAX,
        };
        // SAFETY: open command list and live buffer.
        assert!(unsafe { rec.global_and_buffer(&uav_global_barrier(), Some(b)) });
        assert!(unsafe { rec.global_and_buffer(&uav_global_barrier(), None) });
        hl.close();
        assert_eq!(host.log_messages(), None);
    }

    #[test]
    fn global_covers_named_uav_accepts_full_uav_stage_mask() {
        use crate::list::groups::{Scopes, access, sync};
        let uav_stages = sync::ALL_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW;
        assert!(global_covers_named_uav(Scopes {
            sync_before: uav_stages,
            sync_after: uav_stages,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        }));
        assert!(!global_covers_named_uav(Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: uav_stages,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        }));
    }

    #[test]
    fn stage_narrowing_respects_start_of_list_transitivity_and_uav_draws() {
        use crate::list::groups::{Scopes, access, sync};
        let all_uav_to_cs_srv = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        let all_uav_to_ps_srv = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::PIXEL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        let all_srv_to_cs_uav = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::SHADER_RESOURCE,
            access_after: access::UNORDERED_ACCESS,
        };
        let clamp_uav = Scopes {
            sync_before: sync::ALL_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS | access::SHADER_RESOURCE,
        };

        // 1. Fresh list starts at STAGE_ALL: first ALL_SHADING barrier must NOT narrow.
        let mut st = STAGE_ALL;
        let (s1, n1) = narrow_sync_before(all_uav_to_cs_srv, st);
        assert!(!n1);
        assert_eq!(s1.sync_before, sync::ALL_SHADING);
        st = advance_stage_state_on_global(st, s1);

        // 2. Without an intervening compute dispatch, a subsequent ALL_SHADING -> PIXEL_SHADING
        // barrier must NOT narrow (transitivity not yet established).
        let (s2, n2) = narrow_sync_before(all_uav_to_ps_srv, st);
        assert!(!n2);
        assert_eq!(s2.sync_before, sync::ALL_SHADING);

        // 3. Once a compute dispatch executes after the ALL_SHADING -> CS drain,
        // graphics read & UAV bits clear; subsequent ALL_SHADING narrows to COMPUTE_SHADING.
        if (st & DRAINED_GFX_READ_TO_CS) != 0 {
            st &= !(STAGE_GFX_READ | DRAINED_GFX_READ_TO_CS);
        }
        if (st & DRAINED_GFX_UAV_TO_CS) != 0 {
            st &= !(STAGE_GFX_UAV | DRAINED_GFX_UAV_TO_CS);
        }
        st |= STAGE_COMPUTE;
        let (s3, n3) = narrow_sync_before(all_uav_to_cs_srv, st);
        assert!(n3);
        assert_eq!(s3.sync_before, sync::COMPUTE_SHADING);

        // 4. `uav_global_barrier` keeps CLEAR_UNORDERED_ACCESS_VIEW until cleared, then narrows both.
        let (s4, n4) = narrow_sync_before(clamp_uav, st);
        assert!(n4);
        assert_eq!(s4.sync_before, sync::COMPUTE_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW);
        st = advance_stage_state_on_global(st, s4);
        if (st & DRAINED_CLEAR_TO_CS) != 0 {
            st &= !(STAGE_CLEAR_UAV | DRAINED_CLEAR_TO_CS);
        }
        let (s5, n5) = narrow_sync_before(clamp_uav, st);
        assert!(n5);
        assert_eq!(s5.sync_before, sync::COMPUTE_SHADING);

        // 5. Graphics draw WITH UAV stores requires a UAV-covering drain; SRV-only drain is not enough.
        st = (st | STAGE_GFX_READ | STAGE_GFX_UAV) & !(DRAINED_GFX_READ_TO_CS | DRAINED_GFX_UAV_TO_CS);
        st = advance_stage_state_on_global(st, all_srv_to_cs_uav);
        if (st & DRAINED_GFX_READ_TO_CS) != 0 {
            st &= !(STAGE_GFX_READ | DRAINED_GFX_READ_TO_CS);
        }
        if (st & DRAINED_GFX_UAV_TO_CS) != 0 {
            st &= !(STAGE_GFX_UAV | DRAINED_GFX_UAV_TO_CS);
        }
        let (s6, n6) = narrow_sync_before(all_uav_to_cs_srv, st);
        assert!(!n6, "unflushed graphics UAV store must keep SyncBefore=ALL_SHADING");
        assert_eq!(s6.sync_before, sync::ALL_SHADING);

        // 6. Non-UAV graphics draw is drained by an SRV-only ALL_SHADING -> CS barrier + dispatch.
        st &= !STAGE_GFX_UAV;
        st = (st | STAGE_GFX_READ) & !DRAINED_GFX_READ_TO_CS;
        st = advance_stage_state_on_global(st, all_srv_to_cs_uav);
        if (st & DRAINED_GFX_READ_TO_CS) != 0 {
            st &= !(STAGE_GFX_READ | DRAINED_GFX_READ_TO_CS);
        }
        let (s7, n7) = narrow_sync_before(all_uav_to_cs_srv, st);
        assert!(n7, "non-UAV graphics draw drained by SRV barrier + CS dispatch can narrow");
        assert_eq!(s7.sync_before, sync::COMPUTE_SHADING);

        // 7. Graphics-only access_before (VERTEX_BUFFER) must never produce invalid narrowed scopes.
        let vb = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::VERTEX_BUFFER,
            access_after: access::UNORDERED_ACCESS,
        };
        let (s8, n8) = narrow_sync_before(vb, STAGE_COMPUTE);
        assert!(!n8);
        assert_eq!(s8.sync_before, sync::ALL_SHADING);

        // 8. Pure graphics chain (compute drained via ALL_SHADING -> DRAW/VERTEX_SHADING + draw)
        // narrows ALL_SHADING -> VERTEX_SHADING | PIXEL_SHADING (dropping COMPUTE_SHADING).
        let cs_to_gfx = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::VERTEX_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        let mut gst = STAGE_ALL;
        gst = advance_stage_state_on_global(gst, cs_to_gfx);
        assert_ne!(gst & DRAINED_CS_TO_GFX, 0);
        // Simulate graphics draw establishing transitivity.
        if (gst & DRAINED_CS_TO_GFX) != 0 {
            gst &= !(STAGE_COMPUTE | DRAINED_CS_TO_GFX);
        }
        gst |= STAGE_GFX_READ;
        let (s9, n9) = narrow_sync_before(all_uav_to_ps_srv, gst);
        assert!(n9, "compute-clean graphics chain should drop COMPUTE_SHADING");
        assert_eq!(s9.sync_before, sync::VERTEX_SHADING | sync::PIXEL_SHADING);
        let non_pixel_to_ps = Scopes {
            sync_before: sync::NON_PIXEL_SHADING,
            sync_after: sync::PIXEL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        let (s10, n10) = narrow_sync_before(non_pixel_to_ps, gst);
        assert!(n10, "compute-clean graphics chain should narrow NON_PIXEL_SHADING to VERTEX_SHADING");
        assert_eq!(s10.sync_before, sync::VERTEX_SHADING);

        // 9. UAV-only SyncBefore narrows across non-UAV graphics draws (`STAGE_GFX_UAV == 0`,
        // `STAGE_GFX_READ != 0`), and `VERTEX_SHADING | PIXEL_SHADING` counts as `drains_gfx`.
        let uav_clean_gfx = STAGE_COMPUTE | STAGE_GFX_READ;
        let (s11, n11) = narrow_sync_before(all_uav_to_cs_srv, uav_clean_gfx);
        assert!(n11, "UAV-only barrier should narrow to COMPUTE_SHADING when only non-UAV gfx draws ran");
        assert_eq!(s11.sync_before, sync::COMPUTE_SHADING);
        let (s12, n12) = narrow_sync_before(all_srv_to_cs_uav, uav_clean_gfx);
        assert!(!n12, "SRV-reading barrier must NOT ignore STAGE_GFX_READ");
        assert_eq!(s12.sync_before, sync::ALL_SHADING);
        let drained_vp = advance_stage_state_on_global(
            STAGE_GFX_READ | STAGE_GFX_UAV,
            Scopes {
                sync_before: sync::VERTEX_SHADING | sync::PIXEL_SHADING,
                sync_after: sync::ALL,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::SHADER_RESOURCE,
            },
        );
        assert_eq!(drained_vp & (STAGE_GFX_READ | STAGE_GFX_UAV), 0);

        // 10. `uav_global_subsumed` skips redundant UAV-only global barriers when
        // prior barriers already drained all dirty UAV stages for the requested
        // consumer `(sync_after, access_after)` with zero intervening UAV writes,
        // without creating false cross-products between SRV and UAV sync masks.
        let cs_uav_to_all_srv = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::ALL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        let cs_uav_to_all_srv_uav = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::ALL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE | access::UNORDERED_ACCESS,
        };
        assert!(uav_global_subsumed(cs_uav_to_all_srv, sync::ALL_SHADING, sync::ALL_SHADING, 0));
        assert!(uav_global_subsumed(cs_uav_to_all_srv_uav, sync::ALL_SHADING, sync::ALL_SHADING, 0));
        // Union of CS + PS covers CS|PS for SRV, but NOT UAV if uav_sync == 0.
        assert!(uav_global_subsumed(
            Scopes {
                sync_before: sync::COMPUTE_SHADING,
                sync_after: sync::COMPUTE_SHADING | sync::PIXEL_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::SHADER_RESOURCE,
            },
            sync::COMPUTE_SHADING | sync::PIXEL_SHADING,
            0,
            0,
        ));
        assert!(!uav_global_subsumed(cs_uav_to_all_srv_uav, sync::ALL_SHADING, 0, 0));
        // No cross-product: (CS, SRV) + (PS, UAV) does NOT subsume (CS, UAV).
        assert!(!uav_global_subsumed(
            Scopes {
                sync_before: sync::COMPUTE_SHADING,
                sync_after: sync::COMPUTE_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::UNORDERED_ACCESS,
            },
            sync::COMPUTE_SHADING,
            sync::PIXEL_SHADING,
            0,
        ));
        assert!(!uav_global_subsumed(cs_uav_to_all_srv, 0, 0, 0));
        assert!(!uav_global_subsumed(all_srv_to_cs_uav, sync::ALL, sync::ALL, sync::ALL));
        let uav_to_indirect = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::EXECUTE_INDIRECT,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::INDIRECT_ARGUMENT,
        };
        assert!(!uav_global_subsumed(uav_to_indirect, sync::ALL_SHADING, sync::ALL_SHADING, 0));
        assert!(uav_global_subsumed(uav_to_indirect, sync::ALL, sync::ALL, sync::ALL));

        // 11. `after_gfx_entry` draining graphics UAV sets `DRAINED_GFX_UAV_TO_GFX`
        // so a subsequent non-UAV graphics draw clears `STAGE_GFX_UAV` and `STAGE_CLEAR_UAV`.
        let gfx_st = advance_stage_state_on_global(
            STAGE_ALL,
            Scopes {
                sync_before: sync::ALL_SHADING | sync::CLEAR_UNORDERED_ACCESS_VIEW,
                sync_after: sync::ALL_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::SHADER_RESOURCE,
            },
        );
        assert_ne!(gfx_st & DRAINED_GFX_UAV_TO_GFX, 0);
        assert_ne!(gfx_st & DRAINED_CLEAR_TO_GFX, 0);
    }

    #[test]
    fn buffer_barrier_narrows_repeat_uav_sync_before_per_resource_and_resets_on_gfx_uav() {
        use crate::list::groups::{Scopes, access, sync};
        let uav_to_cs = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        let uav_to_ps = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::PIXEL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        let uav_to_all = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::ALL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        let cache = [const { BufGfxDrainSlot::new() }; 16];
        let next = AtomicU32::new(0);
        let st = STAGE_COMPUTE | STAGE_GFX_READ | STAGE_GFX_UAV;

        // First ALL_SHADING -> COMPUTE_SHADING on R1 stays ALL_SHADING and caches COMPUTE_SHADING.
        let (b1, n1) = narrow_buffer_uav_with_cache(uav_to_cs, st, Some(0x1000), 1, 1, &cache, &next);
        assert!(!n1);
        assert_eq!(b1.sync_before, sync::ALL_SHADING);
        assert_eq!(b1.sync_after, sync::COMPUTE_SHADING);

        // Draining only COMPUTE_SHADING must NOT narrow a subsequent ALL_SHADING -> PIXEL_SHADING barrier on R1.
        let (b_ps, n_ps) = narrow_buffer_uav_with_cache(uav_to_ps, st, Some(0x1000), 1, 1, &cache, &next);
        assert!(!n_ps);
        assert_eq!(b_ps.sync_before, sync::ALL_SHADING);
        assert_eq!(b_ps.sync_after, sync::PIXEL_SHADING);

        // Now repeat PIXEL_SHADING is subsumed -> narrows to COMPUTE_SHADING.
        let (b_ps2, n_ps2) = narrow_buffer_uav_with_cache(uav_to_ps, st, Some(0x1000), 1, 1, &cache, &next);
        assert!(n_ps2);
        assert_eq!(b_ps2.sync_before, sync::COMPUTE_SHADING);

        // On resource R3, ALL_SHADING -> ALL_SHADING stays ALL_SHADING first, then narrows BOTH
        // subsequent ALL_SHADING -> COMPUTE_SHADING and ALL_SHADING -> ALL_SHADING barriers.
        let (r3_1, rn3_1) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x3000), 1, 1, &cache, &next);
        assert!(!rn3_1);
        assert_eq!(r3_1.sync_before, sync::ALL_SHADING);

        let (r3_cs, rn3_cs) = narrow_buffer_uav_with_cache(uav_to_cs, st, Some(0x3000), 1, 1, &cache, &next);
        assert!(rn3_cs);
        assert_eq!(r3_cs.sync_before, sync::COMPUTE_SHADING);

        let (r3_all, rn3_all) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x3000), 1, 1, &cache, &next);
        assert!(rn3_all);
        assert_eq!(r3_all.sync_before, sync::COMPUTE_SHADING);
        assert_eq!(r3_all.sync_after, sync::ALL_SHADING);

        // A barrier on a different resource R2 stays ALL_SHADING on its first appearance.
        let (b3, n3) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x2000), 1, 1, &cache, &next);
        assert!(!n3);
        assert_eq!(b3.sync_before, sync::ALL_SHADING);

        // After a graphics UAV draw bumps gfx_uav_epoch to 2, R3 reverts to ALL_SHADING.
        let (b4, n4) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x3000), 2, 2, &cache, &next);
        assert!(!n4);
        assert_eq!(b4.sync_before, sync::ALL_SHADING);

        // `COMMON` access_before also narrows on repeat drained target when no gfx draw intervened.
        let common_to_all = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::ALL_SHADING,
            access_before: access::COMMON,
            access_after: access::COMMON,
        };
        let (bc, nc) = narrow_buffer_uav_with_cache(common_to_all, st, Some(0x3000), 2, 2, &cache, &next);
        assert!(nc);
        assert_eq!(bc.sync_before, sync::COMPUTE_SHADING);

        // After a non-UAV graphics draw bumps gfx_any_epoch to 3 while gfx_uav_epoch stays 2,
        // UAV-only barrier still narrows (without marking any_epoch=3 drained), whereas `COMMON`
        // stays ALL_SHADING once before narrowing on repeat within any_epoch=3.
        let (b_uav3, n_uav3) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x3000), 2, 3, &cache, &next);
        assert!(n_uav3);
        assert_eq!(b_uav3.sync_before, sync::COMPUTE_SHADING);

        let (b_c3, n_c3) = narrow_buffer_uav_with_cache(common_to_all, st, Some(0x3000), 2, 3, &cache, &next);
        assert!(!n_c3);
        assert_eq!(b_c3.sync_before, sync::ALL_SHADING);

        let (b_c3_2, n_c3_2) = narrow_buffer_uav_with_cache(common_to_all, st, Some(0x3000), 2, 3, &cache, &next);
        assert!(n_c3_2);
        assert_eq!(b_c3_2.sync_before, sync::COMPUTE_SHADING);

        // 16-slot cache capacity avoids evicting earlier resources up to 16 active buffers.
        let cache16 = [const { BufGfxDrainSlot::new() }; 16];
        let next16 = AtomicU32::new(0);
        for i in 0..16usize {
            let (_, n) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x4000 + i * 0x100), 1, 1, &cache16, &next16);
            assert!(!n);
        }
        for i in 0..16usize {
            let (b, n) = narrow_buffer_uav_with_cache(uav_to_all, st, Some(0x4000 + i * 0x100), 1, 1, &cache16, &next16);
            assert!(n, "slot {i} should stay cached in 16-slot cache");
            assert_eq!(b.sync_before, sync::COMPUTE_SHADING);
        }
    }

    #[test]
    fn compute_buffer_sync_after_narrowing_and_deferred_cs_to_gfx_work() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let Some(buf) = host.uav_buffer(64 << 10) else { return };
        let make_b = |sb: i32, sa: i32, ab: i32, aa: i32| D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC(sb),
            SyncAfter: D3D12_BARRIER_SYNC(sa),
            AccessBefore: D3D12_BARRIER_ACCESS(ab),
            AccessAfter: D3D12_BARRIER_ACCESS(aa),
            // SAFETY: borrowed COM pointer alive for test scope.
            pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(&buf) }),
            Offset: 0,
            Size: u64::MAX,
        };
        let mut b = make_b(
            sync::COMPUTE_SHADING as i32,
            sync::ALL_SHADING as i32,
            access::UNORDERED_ACCESS as i32,
            access::UNORDERED_ACCESS as i32,
        );
        assert!(narrow_compute_buffer_sync_after(&mut b));
        assert_eq!(b.SyncAfter, D3D12_BARRIER_SYNC_COMPUTE_SHADING);
        // Second call sees COMPUTE_SHADING and returns false.
        assert!(!narrow_compute_buffer_sync_after(&mut b));
        // COMPUTE -> NON_PIXEL_SHADING and SRV / UAV|SRV access are narrowed too;
        // non-shader accesses like COPY_SOURCE remain untouched.
        let mut srv = make_b(
            sync::COMPUTE_SHADING as i32,
            sync::ALL_SHADING as i32,
            access::UNORDERED_ACCESS as i32,
            access::SHADER_RESOURCE as i32,
        );
        assert!(narrow_compute_buffer_sync_after(&mut srv));
        assert_eq!(srv.SyncAfter, D3D12_BARRIER_SYNC_COMPUTE_SHADING);

        let mut non_px_uav_srv = make_b(
            sync::COMPUTE_SHADING as i32,
            sync::NON_PIXEL_SHADING as i32,
            access::UNORDERED_ACCESS as i32,
            (access::UNORDERED_ACCESS | access::SHADER_RESOURCE) as i32,
        );
        assert!(narrow_compute_buffer_sync_after(&mut non_px_uav_srv));
        assert_eq!(non_px_uav_srv.SyncAfter, D3D12_BARRIER_SYNC_COMPUTE_SHADING);

        let mut copy_src = make_b(
            sync::COMPUTE_SHADING as i32,
            sync::ALL_SHADING as i32,
            access::UNORDERED_ACCESS as i32,
            access::COPY_SOURCE as i32,
        );
        assert!(!narrow_compute_buffer_sync_after(&mut copy_src));

        let g_cs_to_gfx = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::VERTEX_SHADING | sync::PIXEL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        assert!(global_drains_cs_uav_to_gfx(g_cs_to_gfx));
        let g_cs_to_cs = Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        };
        assert!(!global_drains_cs_uav_to_gfx(g_cs_to_cs));

        // End-to-end on a Direct command list (`Rec::new_with(raw, false)`):
        if !on() || !narrow_barriers_on() {
            return;
        }
        let Ok(alloc) = (unsafe { host.device.CreateCommandAllocator::<ID3D12CommandAllocator>(D3D12_COMMAND_LIST_TYPE_DIRECT) }) else {
            return;
        };
        let Ok(raw): windows::core::Result<ID3D12GraphicsCommandList> = (unsafe { host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }) else {
            return;
        };
        let rec = Rec::new_with(raw, false);
        if !rec.has_enhanced() {
            // SAFETY: open command list.
            let _ = unsafe { rec.close_now() };
            return;
        }
        let _ = host.log_messages();
        let b_all = || make_b(
            sync::ALL_SHADING as i32,
            sync::ALL_SHADING as i32,
            access::UNORDERED_ACCESS as i32,
            access::UNORDERED_ACCESS as i32,
        );
        // SAFETY: open direct command list and live UAV buffer.
        unsafe {
            assert!(rec.buffer_barrier(b_all()));
            let _ = rec.list_for_compute(); // 1st barrier keeps ALL_SHADING -> ALL_SHADING
            assert!(!rec.0.deferred_cs_to_gfx.load(Relaxed));

            assert!(rec.buffer_barrier(b_all()));
            let _ = rec.list_for_compute(); // 2nd barrier narrows SyncBefore + SyncAfter -> deferred set
            assert!(rec.0.deferred_cs_to_gfx.load(Relaxed));

            // Subsequent graphics draw drains `deferred_cs_to_gfx` automatically.
            let _ = rec.list_for_graphics(false);
            assert!(!rec.0.deferred_cs_to_gfx.load(Relaxed));
            assert!(rec.close_now().is_ok());
        }
        assert_eq!(host.log_messages(), None, "D3D12 debug layer reported an error");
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

    #[test]
    fn compute_rec_sanitizes_global_barriers() {
        use crate::list::groups::{Scopes, access, scopes_valid, sync};
        use windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_COMPUTE;
        let Some(host) = crate::host::host() else { return };
        let Ok(alloc) = (unsafe {
            host.device
                .CreateCommandAllocator::<ID3D12CommandAllocator>(D3D12_COMMAND_LIST_TYPE_COMPUTE)
        }) else {
            return;
        };
        let Ok(raw): windows::core::Result<ID3D12GraphicsCommandList> = (unsafe {
            host.device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, None)
        }) else {
            return;
        };
        let rec = Rec::new_with(raw, true);
        if !rec.has_enhanced() {
            // SAFETY: open command list.
            let _ = unsafe { rec.close_now() };
            return;
        }
        assert!(rec.is_compute());
        let gfx_global = Scopes {
            sync_before: sync::ALL_SHADING | sync::INDEX_INPUT,
            sync_after: sync::PIXEL_SHADING,
            access_before: access::VERTEX_BUFFER | access::SHADER_RESOURCE,
            access_after: access::RENDER_TARGET | access::UNORDERED_ACCESS,
        };
        let d3d = to_d3d12_global(gfx_global);
        let expected = crate::list::groups::for_compute(gfx_global);
        assert!(scopes_valid(&expected));
        // SAFETY: open compute command list with valid D3D12 global barrier description.
        assert!(unsafe { rec.global(&d3d) });
        if on() {
            assert_eq!(rec.0.held.lock().unwrap().1, Some(expected));
        }
        // SAFETY: open compute command list being closed at end of recording.
        assert!(unsafe { rec.close_now() }.is_ok());
        assert_eq!(host.log_messages(), None);
    }

    #[test]
    fn parked_barriers_and_barrier_acc_fold_cleanly_on_d3d12() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let _ = host.log_messages();
        let Ok(hl) = host.new_list() else { return };
        let Some(buf_a) = host.uav_buffer(64 << 10) else { return };
        let Some(buf_b) = host.uav_buffer(64 << 10) else { return };

        // Fresh list with no GPU work or direct barriers can be omitted.
        assert!(hl.list.can_omit_from_submit());
        assert!(hl.list.clone_parked_barriers().is_none());

        // Record transitions + global barrier onto `hl` without GPU work and
        // close with `park = true`.
        let t1 = crate::host::transition(
            &buf_a,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let t2 = crate::host::transition(
            &buf_a,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        let t3 = crate::host::transition(
            &buf_b,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        let g = to_d3d12_global(Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        });
        // SAFETY: open direct command list and live buffers.
        unsafe {
            hl.list.barriers(&[t1]);
            if hl.list.has_enhanced() {
                assert!(hl.list.global(&g));
            }
            assert!(hl.list.close_or_park(true).is_ok());
        }
        if on() {
            assert!(hl.list.can_omit_from_submit());
            let parked = hl.list.clone_parked_barriers().expect("parked barriers present");
            assert_eq!(parked.legacy.len(), 1);
            if hl.list.has_enhanced() {
                assert!(parked.global.is_some());
            }

            // Replay `parked` + follow-up transition `t2` + `t3` through `BarrierAcc`
            // on a fresh command list and execute on D3D12 with zero debug-layer errors.
            let Ok(out) = host.new_list() else { return };
            let list7 = out.list.0.list7.as_ref();
            let mut acc = BarrierAcc::new();
            // SAFETY: open command list and live buffers.
            unsafe {
                acc.push_parked(out.list.quiet(), list7, &parked);
                acc.push_legacy(out.list.quiet(), list7, &[t2, t3]);
                let back_a = crate::host::transition(
                    &buf_a,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                );
                let back_b = crate::host::transition(
                    &buf_b,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COMMON,
                );
                acc.push_legacy(out.list.quiet(), list7, &[back_a, back_b]);
                acc.flush(out.list.quiet(), list7);
                assert!(acc.is_empty());
                out.list.close_or_park(false).unwrap();
            }
            let cmd: ID3D12CommandList = out.list.as_command_list().unwrap();
            // SAFETY: closed list on our direct queue; waited via fence.
            unsafe {
                host.queue.ExecuteCommandLists(&[Some(cmd)]);
                let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
                host.queue.Signal(&fence, 1).unwrap();
                while fence.GetCompletedValue() < 1 {
                    std::thread::yield_now();
                }
            }
            assert_eq!(host.log_messages(), None, "D3D12 debug layer reported an error");
        }
        // Resetting clears parked barriers.
        hl.list.reset_indirect_state();
        assert!(hl.list.clone_parked_barriers().is_none());
        assert!(hl.list.can_omit_from_submit());
    }

    #[test]
    fn deferred_tail_fusion_and_copy_buffer_barriers_validate_on_d3d12() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let _ = host.log_messages();
        let Ok(work) = host.new_list() else { return };
        let (Some((up, up_ptr)), Some(dst), Some((rb, rb_ptr))) = (
            host.shared_buffer(256),
            host.uav_buffer(64 << 10),
            host.shared_buffer(256),
        ) else {
            return;
        };
        // SAFETY: mapped 256-byte shared buffers, idle.
        unsafe {
            up_ptr.cast::<u32>().write_volatile(0x1122_3344);
            up_ptr.cast::<u32>().add(1).write_volatile(0x5566_7788);
            rb_ptr.cast::<u32>().write_volatile(0);
            rb_ptr.cast::<u32>().add(1).write_volatile(0);
        }
        let rec = work.list.clone();
        if !rec.has_enhanced() {
            work.close();
            return;
        }
        let make_buf_b = |res: &ID3D12Resource, sb: u32, sa: u32, ab: u32, aa: u32| D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC(sb as i32),
            SyncAfter: D3D12_BARRIER_SYNC(sa as i32),
            AccessBefore: D3D12_BARRIER_ACCESS(ab as i32),
            AccessAfter: D3D12_BARRIER_ACCESS(aa as i32),
            // SAFETY: borrowed pointer alive for entire test.
            pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(res) }),
            Offset: 0,
            Size: u64::MAX,
        };
        let shader_sync = sync::ALL_SHADING | sync::COPY | sync::EXECUTE_INDIRECT | sync::INDEX_INPUT;
        let buffer_access = access::VERTEX_BUFFER
            | access::CONSTANT_BUFFER
            | access::INDEX_BUFFER
            | access::UNORDERED_ACCESS
            | access::SHADER_RESOURCE
            | access::INDIRECT_ARGUMENT
            | access::COPY_DEST
            | access::COPY_SOURCE;
        // Simulate two back-to-back placed copies into `dst` (verifying
        // `COPY->shader->COPY` folds in-place into `COPY->COPY` when held),
        // leave the work list deferred-open, append a fused `WaitForAll` +
        // copy-back onto its tail, then close and execute on D3D12.
        // SAFETY: open command list and live buffers.
        unsafe {
            assert!(rec.buffer_barrier(make_buf_b(&dst, shader_sync, sync::COPY, buffer_access, access::COPY_DEST)));
            rec.list_for_copy_buffer().CopyBufferRegion(&dst, 0, &up, 0, 4);
            assert!(rec.buffer_barrier(make_buf_b(&dst, sync::COPY, shader_sync, access::COPY_DEST, buffer_access)));
            // Second placed copy into the same buffer: should fold `COPY->shader->COPY` -> `COPY->COPY`.
            assert!(rec.buffer_barrier(make_buf_b(&dst, shader_sync, sync::COPY, buffer_access, access::COPY_DEST)));
            if on() {
                let held = rec.0.held.lock().unwrap();
                assert_eq!(held.2.len(), 1);
                assert_eq!(held.2[0].SyncBefore, D3D12_BARRIER_SYNC_COPY);
                assert_eq!(held.2[0].SyncAfter, D3D12_BARRIER_SYNC_COPY);
            }
            rec.list_for_copy_buffer().CopyBufferRegion(&dst, 4, &up, 4, 4);
            assert!(rec.buffer_barrier(make_buf_b(&dst, sync::COPY, shader_sync, access::COPY_DEST, buffer_access)));
            assert!(!rec.0.copy_dirty.load(Relaxed));
            rec.mark_deferred_open();
            assert!(rec.take_deferred_open());
            assert!(!rec.take_deferred_open());
            // Append folded `WaitForAll` + readback copy onto the deferred-open tail.
            let batch = crate::host::PreludeBatch {
                items: vec![
                    crate::host::PreludeItem::Parked(ParkedBarriers {
                        prior: Vec::new(),
                        legacy: Vec::new(),
                        global: Some(Scopes {
                            sync_before: sync::COMPUTE_SHADING,
                            sync_after: sync::COMPUTE_SHADING,
                            access_before: access::UNORDERED_ACCESS,
                            access_after: access::SHADER_RESOURCE,
                        }),
                        buffers: Vec::new(),
                    }),
                    crate::host::PreludeItem::WaitForAll,
                ],
            };
            batch.record_onto_rec(host, &rec, None, &mut |_| {});
            rec.list_for_copy_buffer().CopyBufferRegion(&rb, 0, &dst, 0, 8);
            rec.close_now().unwrap();
        }
        let cmd = rec.as_command_list().unwrap();
        // SAFETY: closed list on our direct queue; waited via fence.
        unsafe {
            host.queue.ExecuteCommandLists(&[Some(cmd)]);
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            host.queue.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            assert_eq!(rb_ptr.cast::<u32>().read_volatile(), 0x1122_3344);
            assert_eq!(rb_ptr.cast::<u32>().add(1).read_volatile(), 0x5566_7788);
        }
        assert_eq!(host.log_messages(), None, "D3D12 debug layer reported an error");
    }

    #[test]
    fn buffer_srv_sync_cache_and_global_buffer_subsumption_work() {
        use crate::list::groups::{Scopes, access, sync};
        // `scope_covers_compute_srv_with` checks CS/UAV (and COPY when `copy_dirty`).
        let uav_to_cs_srv = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        assert!(scope_covers_compute_srv_with(uav_to_cs_srv, false));
        assert!(!scope_covers_compute_srv_with(uav_to_cs_srv, true));

        let uav_copy_to_cs_srv = Scopes {
            sync_before: sync::ALL_SHADING | sync::COPY,
            sync_after: sync::ALL_SHADING,
            access_before: access::COMMON,
            access_after: access::COMMON,
        };
        assert!(scope_covers_compute_srv_with(uav_copy_to_cs_srv, true));

        // `global_subsumes_buffer` matches only when both sync and access are covered.
        let Some(host) = crate::host::host() else { return };
        let Ok(hl) = host.new_list() else { return };
        let Some(buf) = host.uav_buffer(64 << 10) else { return };
        let rec = &hl.list;
        if !rec.has_enhanced() {
            hl.close();
            return;
        }
        let make_b = |sb: u32, sa: u32, ab: u32, aa: u32| D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC(sb as i32),
            SyncAfter: D3D12_BARRIER_SYNC(sa as i32),
            AccessBefore: D3D12_BARRIER_ACCESS(ab as i32),
            AccessAfter: D3D12_BARRIER_ACCESS(aa as i32),
            // SAFETY: borrowed COM pointer alive for the duration of the test.
            pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(&buf) }),
            Offset: 0,
            Size: u64::MAX,
        };
        let b_srv = make_b(
            sync::COMPUTE_SHADING,
            sync::COMPUTE_SHADING,
            access::UNORDERED_ACCESS,
            access::SHADER_RESOURCE,
        );
        let b_copy = make_b(sync::COPY, sync::COPY, access::COPY_DEST, access::COPY_SOURCE);
        assert!(global_subsumes_buffer(uav_to_cs_srv, &b_srv));
        assert!(!global_subsumes_buffer(uav_to_cs_srv, &b_copy));
        assert!(global_subsumes_buffer(full_global_scopes(), &b_copy));

        // `buffer_barrier` records SRV sync into `srv_synced_bufs`; `list_for_compute` invalidates it.
        assert!(!rec.is_compute_srv_synced(&buf));
        // SAFETY: open command list and live buffer.
        unsafe {
            assert!(rec.buffer_barrier(b_srv));
            assert!(rec.is_compute_srv_synced(&buf));
            if on() {
                assert_eq!(rec.0.held.lock().unwrap().2.len(), 1);
                let g = to_d3d12_global(uav_to_cs_srv);
                assert!(rec.global(&g));
                assert!(rec.0.held.lock().unwrap().2.is_empty(), "subsumed buffer barrier should be stripped");
            }
            let _ = rec.list_for_compute();
            assert!(!rec.is_compute_srv_synced(&buf), "compute work must invalidate per-buffer SRV sync");
        }
        hl.close();
        assert_eq!(host.log_messages(), None);
    }

    #[test]
    fn zero_work_conflicting_barriers_remain_parked_and_omittable() {
        if !on() {
            return;
        }
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let Some(hl) = host.new_list().ok() else { return };
        let rec = &hl.list;
        if !rec.has_enhanced() {
            hl.close();
            return;
        }
        // Two incompatible enhanced global barriers (different sync/access masks that
        // do not merge via `merge_scopes`) on a zero-work list must stay parked in
        // `held.3` (`can_omit_from_submit() == true`) rather than flushing to `list`.
        let g1 = to_d3d12_global(Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::PIXEL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        });
        let g2 = to_d3d12_global(Scopes {
            sync_before: sync::COPY,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::COPY_DEST,
            access_after: access::UNORDERED_ACCESS,
        });
        // SAFETY: open command list; global barriers borrow no resource pointers.
        unsafe {
            assert!(rec.global(&g1));
            assert!(rec.global(&g2));
        }
        assert!(
            rec.can_omit_from_submit(),
            "conflicting barriers on a zero-work list must stay parked for omission"
        );
        let parked = rec.clone_parked_barriers().expect("parked barriers present");
        assert_eq!(parked.prior.len(), 1, "evicted global barrier must be preserved in prior");
        assert!(parked.prior[0].global.is_some());
        assert!(parked.global.is_some());
        // Replay parked sequence onto a fresh open command list and close cleanly.
        let Some(dst) = host.new_list().ok() else {
            hl.close();
            return;
        };
        let batch = crate::host::PreludeBatch { items: vec![crate::host::PreludeItem::Parked(parked)] };
        // SAFETY: open list; global barriers borrow no resources.
        unsafe {
            batch.record_onto_rec(host, &dst.list, None, &mut |_| {});
            dst.list.close_now().unwrap();
            hl.list.close_or_park(true).unwrap();
        }
        assert_eq!(host.log_messages(), None);
    }
}
