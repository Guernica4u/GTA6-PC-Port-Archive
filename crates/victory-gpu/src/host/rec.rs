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

/// Whether barriers are held now (`VICTORY_JOIN_BARRIERS=1`, or its phase
/// of `VICTORY_AB`).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_BARRIERS") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_JOIN_BARRIERS").is_some_and(|v| v == "1"))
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
    on() && *ON.get_or_init(|| std::env::var_os("VICTORY_JOIN_BARRIERS_MORE").is_some_and(|v| v == "1"))
}

/// Barriers held. Their resources are borrowed: the list's states hold the
/// textures (`HostList::transition`), and the title's barriers name what
/// the title keeps alive until the list has run. `1` holds a deferred enhanced
/// global barrier (coalesced across `Rec::quiet` and across legacy transitions
/// with no work between, so `VICTORY_JOIN_BARRIERS_MORE` still folds depth and
/// buffer round-trips).
#[cfg_attr(not(test), allow(dead_code))]
struct Held(Vec<D3D12_RESOURCE_BARRIER>, Option<crate::list::groups::Scopes>);

// SAFETY: borrowed interface pointers of free-threaded objects.
unsafe impl Send for Held {}

#[cfg(test)]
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
        #[cfg(feature = "diagnostics")]
        if merged != g {
            audit::add(audit::NULL_UAV_WIDENED, 1);
        }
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
            #[cfg(feature = "diagnostics")]
            if merged != cur {
                audit::add(audit::NULL_UAV_WIDENED, 1);
            }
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

/// Enhanced global barrier scopes covering indirect-clamp UAV writes before
/// subsequent indirect/compute UAV or SRV reads.
#[cfg(test)]
pub(crate) fn uav_global_barrier() -> D3D12_GLOBAL_BARRIER {
    use crate::list::groups::{Scopes, access, sync};
    to_d3d12_global(Scopes {
        sync_before: sync::ALL,
        sync_after: sync::ALL,
        access_before: access::UNORDERED_ACCESS,
        access_after: access::UNORDERED_ACCESS | access::SHADER_RESOURCE,
    })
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
#[cfg(test)]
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
    use crate::list::groups::{access, access_subsumes, sync};
    access_subsumes(s.access_before, access::UNORDERED_ACCESS)
        && access_subsumes(s.access_after, access::UNORDERED_ACCESS)
        && s.sync_before == sync::ALL
        && s.sync_after == sync::ALL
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

#[cfg(test)]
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

/// Detailed barrier & indirect-clamp audit counters (`VICTORY_BARRIER_AUDIT=1`).
#[cfg(feature = "diagnostics")]
pub(crate) mod audit {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Mutex, OnceLock};

    pub(crate) fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_BARRIER_AUDIT").is_some_and(|v| v == "1"))
    }

    pub(crate) static COUNTS: [AtomicU64; 37] = [const { AtomicU64::new(0) }; 37];
    pub(crate) const FLUSH_LEGACY_ONLY: usize = 0;
    pub(crate) const FLUSH_GLOBAL_ONLY: usize = 1;
    pub(crate) const FLUSH_BOTH: usize = 2;
    pub(crate) const LEGACY_TEX_TRANS: usize = 3;
    pub(crate) const LEGACY_BUF_TRANS: usize = 4;
    pub(crate) const LEGACY_UAV_NULL: usize = 5;
    pub(crate) const LEGACY_UAV_RES: usize = 6;
    pub(crate) const LEGACY_ALIAS: usize = 7;
    pub(crate) const NULL_UAV_WIDENED: usize = 8;
    pub(crate) const GROUPS_CALLS: usize = 9;
    pub(crate) const ITEM_GLOBAL: usize = 10;
    pub(crate) const ITEM_BUFFER: usize = 11;
    pub(crate) const ITEM_TEXTURE: usize = 12;
    pub(crate) const TEX_RT: usize = 13;
    pub(crate) const TEX_RT_PLAIN: usize = 14;
    pub(crate) const TEX_DEPTH_STRIPPED: usize = 15;
    pub(crate) const TEX_UAV_STRIPPED: usize = 16;
    pub(crate) const TEX_UAV_UNSTRIPPED_NONE: usize = 17;
    pub(crate) const TEX_UAV_UNSTRIPPED_OTHER: usize = 18;
    pub(crate) const TEX_COPY_DEST: usize = 19;
    pub(crate) const MULTI_DISTINCT_SCOPES: usize = 20;
    pub(crate) const OPEN_BATCH: usize = 21;
    pub(crate) const BOUND_AHEAD: usize = 22;
    pub(crate) const BOUND_SPLIT: usize = 23;
    pub(crate) const BATCH_HITS: usize = 24;
    pub(crate) const BREAK_NEW_LIST: usize = 25;
    pub(crate) const BREAK_SYNCED: usize = 26;
    pub(crate) const BREAK_DRAW_AFTER_DISP: usize = 27;
    pub(crate) const BREAK_DREW_STORES: usize = 28;
    pub(crate) const BREAK_COPIED: usize = 29;
    pub(crate) const BREAK_TABLE_FULL: usize = 30;
    pub(crate) const OPEN_BATCH_HELD_GLOBAL: usize = 31;
    pub(crate) const BREAK_SRC_MISS: usize = 32;
    pub(crate) const ENH_BUF_BARRIERS: usize = 33;
    pub(crate) const TEX_RT_STRIPPED: usize = 34;
    pub(crate) const TEX_SRV_TO_UAV_STRIPPED: usize = 35;
    pub(crate) const CLAMP_SRC_SKIPPED: usize = 36;

    static GLOBAL_SCOPES: Mutex<Option<HashMap<(u32, u32, u32, u32), u64>>> = Mutex::new(None);
    static TEX_TRANS_PAIRS: Mutex<Option<HashMap<(i32, i32), u64>>> = Mutex::new(None);

    #[inline]
    pub(crate) fn add(idx: usize, n: u64) {
        if on() {
            COUNTS[idx].fetch_add(n, Relaxed);
        }
    }

    pub(crate) fn record_global(s: crate::list::groups::Scopes) {
        if !on() {
            return;
        }
        let mut g = GLOBAL_SCOPES.lock().unwrap_or_else(|e| e.into_inner());
        *g.get_or_insert_with(HashMap::new)
            .entry((s.sync_before, s.sync_after, s.access_before, s.access_after))
            .or_insert(0) += 1;
    }

    pub(crate) fn record_legacy_batch(barriers: &[windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER]) {
        use windows::Win32::Graphics::Direct3D12::*;
        if !on() {
            return;
        }
        let mut pairs = Vec::new();
        for b in barriers {
            match b.Type {
                D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                    // SAFETY: `Type` checked.
                    let t = unsafe { &b.Anonymous.Transition };
                    let is_buf = t
                        .pResource
                        .as_ref()
                        .is_some_and(|r| unsafe { r.GetDesc().Dimension } == D3D12_RESOURCE_DIMENSION_BUFFER);
                    if is_buf {
                        COUNTS[LEGACY_BUF_TRANS].fetch_add(1, Relaxed);
                    } else {
                        COUNTS[LEGACY_TEX_TRANS].fetch_add(1, Relaxed);
                        pairs.push((t.StateBefore.0, t.StateAfter.0));
                    }
                }
                D3D12_RESOURCE_BARRIER_TYPE_UAV => {
                    // SAFETY: `Type` checked.
                    let is_null = unsafe { b.Anonymous.UAV.pResource.as_ref() }.is_none();
                    COUNTS[if is_null { LEGACY_UAV_NULL } else { LEGACY_UAV_RES }].fetch_add(1, Relaxed);
                }
                D3D12_RESOURCE_BARRIER_TYPE_ALIASING => {
                    COUNTS[LEGACY_ALIAS].fetch_add(1, Relaxed);
                }
                _ => {}
            }
        }
        if !pairs.is_empty() {
            let mut m = TEX_TRANS_PAIRS.lock().unwrap_or_else(|e| e.into_inner());
            let map = m.get_or_insert_with(HashMap::new);
            for p in pairs {
                *map.entry(p).or_insert(0) += 1;
            }
        }
    }

    pub(crate) fn line(frames: f64) {
        if !on() || frames <= 0.0 {
            return;
        }
        let c: [f64; 37] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed) as f64 / frames);
        tracing::info!(
            "barrier audit/f: flush(leg={:.0}, enh={:.0}, both={:.0}) legacy(tex={:.0}, buf={:.0}, uav_null={:.0}, uav_res={:.0}, alias={:.0}) enh_buf={:.0} null_uav_widened={:.1}",
            c[FLUSH_LEGACY_ONLY], c[FLUSH_GLOBAL_ONLY], c[FLUSH_BOTH],
            c[LEGACY_TEX_TRANS], c[LEGACY_BUF_TRANS], c[LEGACY_UAV_NULL], c[LEGACY_UAV_RES], c[LEGACY_ALIAS],
            c[ENH_BUF_BARRIERS], c[NULL_UAV_WIDENED],
        );
        tracing::info!(
            "groups audit/f: calls={:.0} items(glob={:.0}, buf={:.0}, tex={:.0}) tex(rt={:.0}/plain={:.0}/strip={:.0}, depth_strip={:.0}, uav_strip={:.0}, uav_none={:.0}, srv2uav_strip={:.0}, copy_dst={:.0}) multi_diff_scopes={:.0}",
            c[GROUPS_CALLS], c[ITEM_GLOBAL], c[ITEM_BUFFER], c[ITEM_TEXTURE],
            c[TEX_RT], c[TEX_RT_PLAIN], c[TEX_RT_STRIPPED], c[TEX_DEPTH_STRIPPED], c[TEX_UAV_STRIPPED],
            c[TEX_UAV_UNSTRIPPED_NONE], c[TEX_SRV_TO_UAV_STRIPPED], c[TEX_COPY_DEST], c[MULTI_DISTINCT_SCOPES],
        );
        tracing::info!(
            "clamp audit/f: open_batch={:.1} (with_held_glob={:.1}, src_skipped={:.1}) bound_ahead={:.1} bound_split={:.1} batch_hits={:.0} | breaks(new_list={:.1}, synced={:.1}, draw_after_disp={:.1}, drew_stores={:.1}, copied={:.1}, table_full={:.1}, src_miss={:.1})",
            c[OPEN_BATCH], c[OPEN_BATCH_HELD_GLOBAL], c[CLAMP_SRC_SKIPPED],
            c[BOUND_AHEAD], c[BOUND_SPLIT], c[BATCH_HITS],
            c[BREAK_NEW_LIST], c[BREAK_SYNCED], c[BREAK_DRAW_AFTER_DISP], c[BREAK_DREW_STORES], c[BREAK_COPIED],
            c[BREAK_TABLE_FULL], c[BREAK_SRC_MISS],
        );
        let mut scopes: Vec<_> = {
            let mut g = GLOBAL_SCOPES.lock().unwrap_or_else(|e| e.into_inner());
            g.as_mut().map(|m| std::mem::take(m).into_iter().collect()).unwrap_or_default()
        };
        scopes.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
        if !scopes.is_empty() {
            let top: Vec<String> = scopes
                .into_iter()
                .take(12)
                .map(|((sb, sa, ab, aa), n)| {
                    format!("{:.1}x(sb={sb:#x},sa={sa:#x},ab={ab:#x},aa={aa:#x})", n as f64 / frames)
                })
                .collect();
            tracing::info!("global scopes top/f: {}", top.join(" | "));
        }
        let mut tpairs: Vec<_> = {
            let mut g = TEX_TRANS_PAIRS.lock().unwrap_or_else(|e| e.into_inner());
            g.as_mut().map(|m| std::mem::take(m).into_iter().collect()).unwrap_or_default()
        };
        tpairs.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
        if !tpairs.is_empty() {
            let top: Vec<String> = tpairs
                .into_iter()
                .take(10)
                .map(|((b, a), n)| format!("{:.1}x({b:#x}->{a:#x})", n as f64 / frames))
                .collect();
            tracing::info!("legacy tex transitions top/f: {}", top.join(" | "));
        }
    }
}

/// Deferred enhanced barriers held alongside legacy barriers in [`Rec`]:
/// distinct global scopes (never cross-merging unrelated pipeline stages) and
/// targeted buffer barriers, all flushed in one `ID3D12GraphicsCommandList7::Barrier`
/// call. Resource pointers in `buffers` are borrowed (`ManuallyDrop`) and kept
/// alive by the owning `HostList` until GPU completion.
#[derive(Default)]
struct EnhancedHeld {
    globals: Vec<crate::list::groups::Scopes>,
    buffers: Vec<D3D12_BUFFER_BARRIER>,
}

// SAFETY: borrowed COM interface pointers of free-threaded D3D12 resources.
unsafe impl Send for EnhancedHeld {}

/// Whether a validated enhanced global barrier `g` flushes ALL prior shader
/// UAV writes (`ALL_SHADING`) and makes them visible to `COMPUTE_SHADING`
/// `SHADER_RESOURCE` reads (so an immediately following `indirect_clamp` needs
/// no redundant `ALL_SHADING -> COMPUTE_SHADING` source sync). Requiring
/// `ALL_SHADING` on `sync_before` prevents a CS-only barrier from hiding
/// in-flight graphics (`VS`/`PS`/`MS`) UAV writes to other indirect argument
/// buffers covered by an open lookahead batch.
pub(crate) fn scope_covers_clamp_src(g: crate::list::groups::Scopes) -> bool {
    use crate::list::groups::{access, access_subsumes, sync, sync_subsumes};
    let uav_before = g.access_before == access::COMMON || (g.access_before & access::UNORDERED_ACCESS) != 0;
    let cs_srv_after = sync_subsumes(g.sync_after, sync::COMPUTE_SHADING)
        && access_subsumes(g.access_after, access::SHADER_RESOURCE);
    uav_before && cs_srv_after && sync_subsumes(g.sync_before, sync::ALL_SHADING)
}

/// Builds a `D3D12_BUFFER_BARRIER` with a borrowed (`ManuallyDrop`) resource
/// pointer (zero COM refcount traffic; caller guarantees `resource` outlives
/// the command list submission).
pub(crate) fn buffer_barrier(
    resource: &ID3D12Resource,
    sync_before: D3D12_BARRIER_SYNC,
    sync_after: D3D12_BARRIER_SYNC,
    access_before: D3D12_BARRIER_ACCESS,
    access_after: D3D12_BARRIER_ACCESS,
) -> D3D12_BUFFER_BARRIER {
    D3D12_BUFFER_BARRIER {
        SyncBefore: sync_before,
        SyncAfter: sync_after,
        AccessBefore: access_before,
        AccessAfter: access_after,
        // SAFETY: borrowed pointer; `ManuallyDrop` never releases it.
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Offset: 0,
        Size: u64::MAX,
    }
}

fn buffer_barrier_res(b: &D3D12_BUFFER_BARRIER) -> Option<usize> {
    b.pResource
        .as_ref()
        .map(|r| windows::core::Interface::as_raw(r) as usize)
}

/// Checks whether the device owning `list` supports D3D12 Enhanced Barriers,
/// cached per device pointer so creating command lists does not repeatedly call
/// `CheckFeatureSupport` (or spam D3D12 Debug Layer `id=989` warnings).
fn device_supports_enhanced(list: &ID3D12GraphicsCommandList) -> bool {
    static CACHE: Mutex<Vec<(usize, bool)>> = Mutex::new(Vec::new());
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain COM query on a live command list.
    if unsafe { list.GetDevice(&mut device) }.is_err() {
        return false;
    }
    let Some(device) = device else {
        return false;
    };
    let key = windows::core::Interface::as_raw(&device) as usize;
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(_, supported)) = cache.iter().find(|&&(k, _)| k == key) {
            return supported;
        }
    }
    let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    // SAFETY: plain feature support query.
    let ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS12,
            (&raw mut o).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
        )
    };
    let supported = ok.is_ok() && o.EnhancedBarriersSupported.as_bool();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !cache.iter().any(|&(k, _)| k == key) {
        if cache.len() >= 16 {
            cache.clear();
        }
        cache.push((key, supported));
    }
    supported
}

/// Emits `globals` and `buffers` in a single `ID3D12GraphicsCommandList7::Barrier` call.
///
/// # Safety
/// Open list; every resource in `buffers` is alive.
unsafe fn emit_enhanced(
    list7: &ID3D12GraphicsCommandList7,
    globals: &[crate::list::groups::Scopes],
    buffers: &[D3D12_BUFFER_BARRIER],
) {
    if globals.is_empty() && buffers.is_empty() {
        return;
    }
    #[cfg(feature = "diagnostics")]
    {
        for &g in globals {
            audit::record_global(g);
        }
        if !buffers.is_empty() {
            audit::add(audit::ENH_BUF_BARRIERS, buffers.len() as u64);
        }
    }
    let mut stack_globals = [D3D12_GLOBAL_BARRIER::default(); 8];
    let heap_globals: Vec<D3D12_GLOBAL_BARRIER>;
    let global_ptr = if globals.len() <= stack_globals.len() {
        for (dst, &src) in stack_globals.iter_mut().zip(globals) {
            *dst = to_d3d12_global(src);
        }
        stack_globals.as_ptr()
    } else {
        heap_globals = globals.iter().copied().map(to_d3d12_global).collect();
        heap_globals.as_ptr()
    };
    let mut groups = [D3D12_BARRIER_GROUP::default(); 2];
    let mut count = 0usize;
    if !globals.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: globals.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: global_ptr },
        };
        count += 1;
    }
    if !buffers.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_BUFFER,
            NumBarriers: buffers.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: buffers.as_ptr() },
        };
        count += 1;
    }
    // SAFETY: open list; `stack_globals`/`heap_globals` and `buffers` outlive the call.
    unsafe { list7.Barrier(&groups[..count]) };
}

pub(crate) struct Rec {
    list: ID3D12GraphicsCommandList,
    list1: Option<ID3D12GraphicsCommandList1>,
    list2: Option<ID3D12GraphicsCommandList2>,
    list6: Option<ID3D12GraphicsCommandList6>,
    list7: Option<ID3D12GraphicsCommandList7>,
    enhanced: bool,
    any: AtomicBool,
    /// True once a global barrier covering shader UAV writes -> `COMPUTE_SHADING`
    /// `SHADER_RESOURCE` (or a legacy null UAV barrier) has been recorded with no
    /// intervening GPU draw/dispatch/copy on this list. Survives `quiet()` and
    /// `list2_quiet()` (private `card_budget` zeroing) as well as barrier flushes.
    uav_synced_cs_srv: AtomicBool,
    held: Mutex<(Held, EnhancedHeld)>,
}

impl Rec {
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Self {
        let list1 = windows::core::Interface::cast::<ID3D12GraphicsCommandList1>(&list).ok();
        let list2 = windows::core::Interface::cast::<ID3D12GraphicsCommandList2>(&list).ok();
        let list6 = windows::core::Interface::cast::<ID3D12GraphicsCommandList6>(&list).ok();
        // The QI succeeds even where the device cannot do enhanced barriers, and the
        // first Barrier() call on it then fails (id 1343). Ask the device instead.
        let list7 = windows::core::Interface::cast::<ID3D12GraphicsCommandList7>(&list).ok();
        let enhanced = list7.is_some() && device_supports_enhanced(&list);
        Self {
            list,
            list1,
            list2,
            list6,
            list7,
            enhanced,
            any: AtomicBool::new(false),
            uav_synced_cs_srv: AtomicBool::new(false),
            held: Mutex::new((Held(Vec::new(), None), EnhancedHeld::default())),
        }
    }

    /// Resets per-recording synchronization tracking when the owning `HostList`
    /// is reset for a new command list recording.
    #[inline]
    pub(crate) fn reset_state(&self) {
        self.uav_synced_cs_srv.store(false, Relaxed);
        if self.any.swap(false, Relaxed) {
            let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.0.clear();
            guard.1.globals.clear();
            guard.1.buffers.clear();
        }
    }

    /// Whether this command list's device supports D3D12 Enhanced Barriers.
    #[inline]
    pub(crate) fn has_enhanced(&self) -> bool {
        self.enhanced
    }

    /// Records `barriers` now, or holds them for the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        // SAFETY: caller's open list and live resources.
        unsafe { self.barriers_with(barriers, on(), more()) };
    }

    unsafe fn barriers_with(&self, barriers: &[D3D12_RESOURCE_BARRIER], join: bool, more: bool) {
        if barriers.is_empty() {
            return;
        }
        if barriers.iter().any(is_null_uav) {
            self.uav_synced_cs_srv.store(true, Relaxed);
        }
        if !join {
            // (What was held while it was on goes first.)
            if self.any.load(Relaxed) {
                self.flush();
            }
            // SAFETY: the caller's.
            unsafe { self.list.ResourceBarrier(barriers) };
            return;
        }
        let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let (held, enh) = &mut *guard;
        let mut has_named_uav = enh.globals.iter().copied().any(global_covers_named_uav);
        let mut has_null_uav = enh.globals.iter().copied().any(global_covers_null_uav);
        let enh_covers = |named_ok: bool, null_ok: bool, b: &D3D12_RESOURCE_BARRIER| -> bool {
            b.Type == D3D12_RESOURCE_BARRIER_TYPE_UAV && if is_null_uav(b) { null_ok } else { named_ok }
        };
        let absorb_null_into_enh =
            |held: &mut Held, enh: &mut EnhancedHeld, b: &D3D12_RESOURCE_BARRIER| -> Option<u64> {
            if !is_null_uav(b) || enh.globals.is_empty() {
                return None;
            }
            let full = full_global_scopes();
            #[cfg(feature = "diagnostics")]
            if !enh.globals.iter().copied().any(|g| crate::list::groups::scopes_subsumes(g, full)) {
                audit::add(audit::NULL_UAV_WIDENED, 1);
            }
            crate::list::groups::insert_global_scope(
                &mut enh.globals,
                full,
                crate::list::groups::enhanced_max_buckets(),
            );
            let extra = if !held.0.is_empty() { strip_uavs(&mut held.0, true) } else { 0 };
            Some(1 + extra)
        };
        if barriers.len() <= 64 {
            let mut keep = 0u64;
            let mut folded = 0u64;
            for (i, b) in barriers.iter().enumerate() {
                if enh_covers(has_named_uav, has_null_uav, b)
                    || uav_covered(&held.0, b)
                    || (more && fold(&mut held.0, b))
                {
                    folded += 1;
                } else if let Some(n) = absorb_null_into_enh(held, enh, b) {
                    has_named_uav = true;
                    has_null_uav = true;
                    folded += n;
                } else {
                    keep |= 1u64 << i;
                }
            }
            if keep != 0 {
                let conflict = !held.0.is_empty()
                    && barriers.iter().enumerate().any(|(i, b)| {
                        keep & (1u64 << i) != 0
                            && named(b).is_some_and(|r| held.0.iter().filter_map(named).any(|h| h == r))
                    });
                if conflict {
                    #[cfg(feature = "diagnostics")]
                    audit::record_legacy_batch(&held.0);
                    // SAFETY: as in `flush`.
                    unsafe { self.list.ResourceBarrier(&held.0) };
                    STATS[1].fetch_add(1, Relaxed);
                    held.0.clear();
                    if self.enhanced
                        && (!enh.globals.is_empty() || !enh.buffers.is_empty())
                        && let Some(list7) = self.list7.as_ref()
                    {
                        // SAFETY: open list; preserve recorded barrier order before queuing new legacy barriers.
                        unsafe { emit_enhanced(list7, &enh.globals, &enh.buffers) };
                        enh.globals.clear();
                        enh.buffers.clear();
                        has_named_uav = false;
                        has_null_uav = false;
                    }
                }
                for (i, b) in barriers.iter().enumerate() {
                    if keep & (1u64 << i) != 0 {
                        if enh_covers(has_named_uav, has_null_uav, b) || uav_covered(&held.0, b) {
                            folded += 1;
                        } else {
                            // SAFETY: a plain copy of the descriptions; nothing is released
                            // through them (their pointers are borrowed, `ManuallyDrop`).
                            held.0.push(unsafe { std::ptr::read(b) });
                        }
                    }
                }
            }
            if folded > 0 {
                STATS[2].fetch_add(folded, Relaxed);
            }
        } else {
            let mut rest: Vec<&D3D12_RESOURCE_BARRIER> = Vec::with_capacity(barriers.len());
            let mut folded = 0u64;
            for b in barriers {
                if enh_covers(has_named_uav, has_null_uav, b)
                    || uav_covered(&held.0, b)
                    || (more && fold(&mut held.0, b))
                {
                    folded += 1;
                } else if let Some(n) = absorb_null_into_enh(held, enh, b) {
                    has_named_uav = true;
                    has_null_uav = true;
                    folded += n;
                } else {
                    rest.push(b);
                }
            }
            // A resource whose state changes again: what is held goes first, so
            // that no call holds two changes of one resource.
            if rest.iter().filter_map(|b| named(b)).any(|r| held.0.iter().filter_map(named).any(|h| h == r)) {
                if !held.0.is_empty() {
                    #[cfg(feature = "diagnostics")]
                    audit::record_legacy_batch(&held.0);
                    // SAFETY: as in `flush`.
                    unsafe { self.list.ResourceBarrier(&held.0) };
                    STATS[1].fetch_add(1, Relaxed);
                }
                held.0.clear();
                if self.enhanced
                    && (!enh.globals.is_empty() || !enh.buffers.is_empty())
                    && let Some(list7) = self.list7.as_ref()
                {
                    // SAFETY: open list; preserve recorded barrier order before queuing new legacy barriers.
                    unsafe { emit_enhanced(list7, &enh.globals, &enh.buffers) };
                    enh.globals.clear();
                    enh.buffers.clear();
                    has_named_uav = false;
                    has_null_uav = false;
                }
            }
            // SAFETY: a plain copy of the descriptions; nothing is released
            // through them (their pointers are borrowed, `ManuallyDrop`).
            for b in rest {
                if enh_covers(has_named_uav, has_null_uav, b) || uav_covered(&held.0, b) {
                    folded += 1;
                } else {
                    held.0.push(unsafe { std::ptr::read(b) });
                }
            }
            if folded > 0 {
                STATS[2].fetch_add(folded, Relaxed);
            }
        }
        STATS[0].fetch_add(1, Relaxed);
        self.any
            .store(!held.0.is_empty() || !enh.globals.is_empty() || !enh.buffers.is_empty(), Relaxed);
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

    /// Cached `ID3D12GraphicsCommandList2`, with held barriers recorded first
    /// (for `WriteBufferImmediate` on resources with prior barriers).
    pub(crate) fn list2(&self) -> Option<&ID3D12GraphicsCommandList2> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.uav_synced_cs_srv.store(false, Relaxed);
        self.list2.as_ref()
    }

    /// Cached `ID3D12GraphicsCommandList2`, leaving held barriers and
    /// `uav_synced_cs_srv` intact (for `WriteBufferImmediate` on a private,
    /// untouched host buffer such as `card_budget` before `indirect_clamp`).
    pub(crate) fn list2_quiet(&self) -> Option<&ID3D12GraphicsCommandList2> {
        self.list2.as_ref()
    }

    /// Cached `ID3D12GraphicsCommandList6`, with held barriers recorded first
    /// (for `DispatchMesh`).
    pub(crate) fn list6(&self) -> Option<&ID3D12GraphicsCommandList6> {
        if self.any.load(Relaxed) {
            self.flush();
        }
        self.uav_synced_cs_srv.store(false, Relaxed);
        self.list6.as_ref()
    }

    /// Records one enhanced global barrier (held and coalesced without
    /// cross-merging unrelated `(sync_before, sync_after)` pairs when `on()`
    /// is enabled); `false` if the list does not take enhanced barriers.
    ///
    /// # Safety
    /// An open list.
    pub(crate) unsafe fn global(&self, barrier: &D3D12_GLOBAL_BARRIER) -> bool {
        let scopes = crate::list::groups::Scopes {
            sync_before: crate::list::groups::normalize_sync(barrier.SyncBefore.0 as u32),
            sync_after: crate::list::groups::normalize_sync(barrier.SyncAfter.0 as u32),
            access_before: barrier.AccessBefore.0 as u32,
            access_after: barrier.AccessAfter.0 as u32,
        };
        // SAFETY: caller's open list.
        unsafe { self.globals(&[scopes]) }
    }

    /// Records one or more validated enhanced global barriers (coalesced into
    /// one `ID3D12GraphicsCommandList7::Barrier` call with adjacent globals and
    /// buffer barriers when `on()` is enabled); `false` if the list does not
    /// take enhanced barriers.
    ///
    /// # Safety
    /// An open list; every scope in `scopes` is valid for D3D12.
    pub(crate) unsafe fn globals(&self, scopes: &[crate::list::groups::Scopes]) -> bool {
        // SAFETY: caller's open list and validated scopes.
        unsafe { self.globals_with(scopes, on()) }
    }

    unsafe fn globals_with(&self, scopes: &[crate::list::groups::Scopes], join: bool) -> bool {
        if !self.enhanced {
            return false;
        }
        let Some(list7) = self.list7.as_ref() else {
            return false;
        };
        if scopes.is_empty() {
            return true;
        }
        if scopes.iter().copied().any(scope_covers_clamp_src) {
            self.uav_synced_cs_srv.store(true, Relaxed);
        }
        let max_buckets = crate::list::groups::enhanced_max_buckets();
        if join {
            let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
            let (held, enh) = &mut *guard;
            for &s in scopes {
                let norm = crate::list::groups::Scopes {
                    sync_before: crate::list::groups::normalize_sync(s.sync_before),
                    sync_after: crate::list::groups::normalize_sync(s.sync_after),
                    access_before: s.access_before,
                    access_after: s.access_after,
                };
                crate::list::groups::insert_global_scope(&mut enh.globals, norm, max_buckets);
            }
            let dropped = if !held.0.is_empty() {
                if enh.globals.iter().copied().any(global_covers_null_uav) {
                    strip_uavs(&mut held.0, true)
                } else if held.0.iter().any(is_null_uav) {
                    #[cfg(feature = "diagnostics")]
                    audit::add(audit::NULL_UAV_WIDENED, 1);
                    crate::list::groups::insert_global_scope(&mut enh.globals, full_global_scopes(), max_buckets);
                    strip_uavs(&mut held.0, true)
                } else if enh.globals.iter().copied().any(global_covers_named_uav) {
                    strip_uavs(&mut held.0, false)
                } else {
                    0
                }
            } else {
                0
            };
            if dropped > 0 {
                STATS[2].fetch_add(dropped, Relaxed);
            }
            self.any.store(true, Relaxed);
            return true;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        // SAFETY: open list.
        unsafe { emit_enhanced(list7, scopes, &[]) };
        true
    }

    /// Records one or more enhanced `D3D12_BUFFER_BARRIER`s (batched together
    /// with pending globals into one `ID3D12GraphicsCommandList7::Barrier` call
    /// when `on()` is enabled); `false` if enhanced barriers are unsupported.
    ///
    /// # Safety
    /// Open list; every resource pointer in `barriers` is borrowed and kept
    /// alive until GPU completion.
    pub(crate) unsafe fn buffer_barriers(&self, barriers: &[D3D12_BUFFER_BARRIER]) -> bool {
        // SAFETY: caller's open list and live resources.
        unsafe { self.buffer_barriers_with(barriers, on()) }
    }

    unsafe fn buffer_barriers_with(&self, barriers: &[D3D12_BUFFER_BARRIER], join: bool) -> bool {
        if !self.enhanced {
            return false;
        }
        let Some(list7) = self.list7.as_ref() else {
            return false;
        };
        if barriers.is_empty() {
            return true;
        }
        if join {
            let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
            let (held, enh) = &mut *guard;
            // Preserve strict sequential barrier ordering if any incoming
            // buffer is already pending in `enh.buffers`.
            let conflict = !enh.buffers.is_empty()
                && barriers.iter().any(|b| {
                    buffer_barrier_res(b)
                        .is_some_and(|r| enh.buffers.iter().filter_map(buffer_barrier_res).any(|h| h == r))
                });
            if conflict {
                if !held.0.is_empty() {
                    #[cfg(feature = "diagnostics")]
                    audit::record_legacy_batch(&held.0);
                    // SAFETY: as in `flush`.
                    unsafe { self.list.ResourceBarrier(&held.0) };
                    held.0.clear();
                    STATS[1].fetch_add(1, Relaxed);
                }
                // SAFETY: open list; live resources.
                unsafe { emit_enhanced(list7, &enh.globals, &enh.buffers) };
                enh.globals.clear();
                enh.buffers.clear();
            }
            for b in barriers {
                // SAFETY: plain bitwise copy of borrowed `ManuallyDrop` description.
                enh.buffers.push(unsafe { std::ptr::read(b) });
            }
            self.any.store(true, Relaxed);
            return true;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        // SAFETY: open list; live resources.
        unsafe { emit_enhanced(list7, &[], barriers) };
        true
    }

    /// Whether prior shader UAV writes on this list have already been synced
    /// for `COMPUTE_SHADING` `SHADER_RESOURCE` reads (either via a pending
    /// enhanced global barrier or one already flushed with no intervening GPU
    /// draw/dispatch/copy).
    #[inline]
    pub(crate) fn clamp_src_synced(&self) -> bool {
        self.uav_synced_cs_srv.load(Relaxed)
    }

    /// Whether a pending enhanced global barrier in `self` already flushes
    /// prior shader UAV writes and makes them visible to `COMPUTE_SHADING`
    /// `SHADER_RESOURCE` reads.
    #[cfg(test)]
    pub(crate) fn pending_global_covers_clamp_src(&self) -> bool {
        if !self.any.load(Relaxed) {
            return false;
        }
        let guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
        guard.1.globals.iter().copied().any(scope_covers_clamp_src)
    }

    /// Whether a deferred enhanced global barrier is currently pending.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn has_held_global(&self) -> bool {
        self.any.load(Relaxed) && !self.held.lock().unwrap_or_else(|e| e.into_inner()).1.globals.is_empty()
    }

    /// What is held goes to the list, in one call per barrier API.
    fn flush(&self) {
        let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let (held, enh) = &mut *guard;
        self.any.store(false, Relaxed);
        let has_leg = !held.0.is_empty();
        let has_enh = self.enhanced && (!enh.globals.is_empty() || !enh.buffers.is_empty()) && self.list7.is_some();
        #[cfg(feature = "diagnostics")]
        match (has_leg, has_enh) {
            (true, true) => audit::add(audit::FLUSH_BOTH, 1),
            (true, false) => audit::add(audit::FLUSH_LEGACY_ONLY, 1),
            (false, true) => audit::add(audit::FLUSH_GLOBAL_ONLY, 1),
            (false, false) => {}
        }
        if has_leg {
            #[cfg(feature = "diagnostics")]
            audit::record_legacy_batch(&held.0);
            // SAFETY: the barriers were asked for on this open list, in order;
            // their resources are alive (`Held`).
            unsafe { self.list.ResourceBarrier(&held.0) };
            held.0.clear();
            STATS[1].fetch_add(1, Relaxed);
        }
        if has_enh && let Some(list7) = self.list7.as_ref() {
            // SAFETY: open list; all resources in `enh.buffers` are alive.
            unsafe { emit_enhanced(list7, &enh.globals, &enh.buffers) };
            enh.globals.clear();
            enh.buffers.clear();
        } else {
            enh.globals.clear();
            enh.buffers.clear();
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
        self.uav_synced_cs_srv.store(false, Relaxed);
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
    #[cfg(feature = "diagnostics")]
    audit::line(frames);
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
        let no_access = Scopes {
            sync_before: sync::ALL,
            sync_after: sync::ALL,
            access_before: access::NO_ACCESS,
            access_after: access::NO_ACCESS,
        };
        assert!(!global_covers_named_uav(no_access));
        assert!(!global_covers_null_uav(no_access));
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
    fn pending_global_covers_clamp_src_matches_only_uav_to_cs_srv() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let Ok(hl) = host.new_list() else { return };
        let rec = &hl.list;
        // Empty: does not cover.
        assert!(!rec.pending_global_covers_clamp_src());

        let check = |s: Scopes, expected: bool| {
            {
                let mut g = rec.held.lock().unwrap();
                g.1.globals.clear();
                g.1.globals.push(s);
            }
            rec.any.store(true, Relaxed);
            assert_eq!(rec.pending_global_covers_clamp_src(), expected, "{s:x?}");
        };

        // Title indirect barrier with ALL_SHADING before: ALL_SHADING(UAV) -> EI|CS(INDIRECT|SRV) -> covered!
        check(
            Scopes {
                sync_before: sync::ALL_SHADING,
                sync_after: sync::EXECUTE_INDIRECT | sync::COMPUTE_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::INDIRECT_ARGUMENT | access::SHADER_RESOURCE,
            },
            true,
        );
        // CS-only UAV -> EI|CS(INDIRECT|SRV): does NOT cover in-flight graphics VS/PS/MS UAV writes -> NOT covered!
        check(
            Scopes {
                sync_before: sync::COMPUTE_SHADING,
                sync_after: sync::EXECUTE_INDIRECT | sync::COMPUTE_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::INDIRECT_ARGUMENT | access::SHADER_RESOURCE,
            },
            false,
        );
        // Title ALL_SHADING(UAV) -> ALL_SHADING(SRV) -> covered!
        check(
            Scopes {
                sync_before: sync::ALL_SHADING,
                sync_after: sync::ALL_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::SHADER_RESOURCE,
            },
            true,
        );
        // COMMON -> COMMON -> covered!
        check(
            Scopes {
                sync_before: sync::ALL,
                sync_after: sync::ALL,
                access_before: access::COMMON,
                access_after: access::COMMON,
            },
            true,
        );
        // RT -> PS(SRV): NOT a UAV write before -> NOT covered!
        check(
            Scopes {
                sync_before: sync::RENDER_TARGET,
                sync_after: sync::PIXEL_SHADING,
                access_before: access::RENDER_TARGET,
                access_after: access::SHADER_RESOURCE,
            },
            false,
        );
        // CS(UAV) -> CS(UAV): missing SRV access after -> NOT covered!
        check(
            Scopes {
                sync_before: sync::COMPUTE_SHADING,
                sync_after: sync::COMPUTE_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::UNORDERED_ACCESS,
            },
            false,
        );
        // CS(UAV) -> PS(SRV): sync_after does not include COMPUTE_SHADING -> NOT covered!
        check(
            Scopes {
                sync_before: sync::COMPUTE_SHADING,
                sync_after: sync::PIXEL_SHADING,
                access_before: access::UNORDERED_ACCESS,
                access_after: access::SHADER_RESOURCE,
            },
            false,
        );
        // Clear pending mock globals before close so test list closes cleanly.
        rec.held.lock().unwrap().1.globals.clear();
        rec.any.store(false, Relaxed);
        hl.close();
    }

    #[test]
    fn clamp_src_synced_tracks_globals_across_quiet_and_clears_on_work() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let Ok(hl) = host.new_list() else { return };
        let rec = &hl.list;

        assert!(!rec.clamp_src_synced());
        // Narrow non-covering barrier (CS UAV -> CS UAV, no SRV) does NOT satisfy clamp src.
        assert!(!scope_covers_clamp_src(Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::UNORDERED_ACCESS,
        }));
        // Pixel-only UAV -> CS SRV does NOT cover compute UAV writers.
        assert!(!scope_covers_clamp_src(Scopes {
            sync_before: sync::PIXEL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        }));
        // ALL_SHADING UAV -> CS SRV DOES satisfy clamp src.
        assert!(scope_covers_clamp_src(Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        }));
        // ALL_SHADING UAV -> EXECUTE_INDIRECT | CS (INDIRECT_ARGUMENT | SRV) DOES satisfy clamp src.
        assert!(scope_covers_clamp_src(Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::EXECUTE_INDIRECT | sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::INDIRECT_ARGUMENT | access::SHADER_RESOURCE,
        }));
        // CS-only UAV -> EXECUTE_INDIRECT | CS does NOT satisfy clamp src (graphics UAV writes may still be in flight).
        assert!(!scope_covers_clamp_src(Scopes {
            sync_before: sync::COMPUTE_SHADING,
            sync_after: sync::EXECUTE_INDIRECT | sync::COMPUTE_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::INDIRECT_ARGUMENT | access::SHADER_RESOURCE,
        }));

        // Simulate a covering global barrier being recorded.
        rec.uav_synced_cs_srv.store(true, Relaxed);
        assert!(rec.clamp_src_synced());
        // quiet() and list2_quiet() MUST preserve `clamp_src_synced`.
        let _ = rec.quiet();
        let _ = rec.list2_quiet();
        assert!(rec.clamp_src_synced());
        // Deref (representing a draw/dispatch/copy) MUST clear `clamp_src_synced`.
        let _: &ID3D12GraphicsCommandList = rec;
        assert!(!rec.clamp_src_synced());

        // reset_state() MUST clear `clamp_src_synced`.
        rec.uav_synced_cs_srv.store(true, Relaxed);
        rec.reset_state();
        assert!(!rec.clamp_src_synced());
        hl.close();
    }

    #[test]
    fn globals_refuses_when_device_lacks_enhanced_support() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let Ok(hl) = host.new_list() else { return };
        let mut rec = Rec::new(hl.list.list.clone());
        // Even if the COM interface `ID3D12GraphicsCommandList7` exists,
        // `globals()` MUST refuse when `enhanced == false` and must not
        // falsely mark `uav_synced_cs_srv`.
        rec.enhanced = false;
        let covering = Scopes {
            sync_before: sync::ALL_SHADING,
            sync_after: sync::ALL_SHADING,
            access_before: access::UNORDERED_ACCESS,
            access_after: access::SHADER_RESOURCE,
        };
        // SAFETY: open list; expected to return false without emitting.
        assert!(!unsafe { rec.globals(&[covering]) });
        assert!(!rec.clamp_src_synced());
        hl.close();
    }

    #[test]
    fn enhanced_held_folds_common_late_null_uav_and_buffer_conflicts() {
        use crate::list::groups::{Scopes, access, sync};
        let Some(host) = crate::host::host() else { return };
        let Some(buf) = buffer() else { return };
        let Ok(hl) = host.new_list() else { return };
        let rec = &hl.list;
        if !rec.has_enhanced() {
            hl.close();
            return;
        }
        let make_null_uav = || D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let make_res_uav = || D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    // SAFETY: borrowed COM pointer kept alive by `buf` until after `hl.close()`.
                    pResource: unsafe { std::mem::transmute_copy(&buf) },
                }),
            },
        };
        let common = Scopes {
            sync_before: sync::ALL,
            sync_after: sync::ALL,
            access_before: access::COMMON,
            access_after: access::COMMON,
        };
        let narrow = Scopes {
            sync_before: sync::RENDER_TARGET,
            sync_after: sync::PIXEL_SHADING,
            access_before: access::RENDER_TARGET,
            access_after: access::SHADER_RESOURCE,
        };

        // 1. COMMON -> COMMON in `enh.globals` must cover and fold an incoming
        // resource-specific UAV barrier without queuing any legacy barrier.
        // SAFETY: open list, live `buf`.
        unsafe {
            assert!(rec.globals_with(&[common], true));
            rec.barriers_with(&[make_res_uav()], true, true);
        }
        {
            let g = rec.held.lock().unwrap();
            assert!(g.0.0.is_empty(), "COMMON global should fold resource UAV barrier");
            assert_eq!(g.1.globals, vec![common]);
        }
        rec.flush();

        // 2. Narrow global + `[res_uav, null_uav]` in one call must absorb
        // `null_uav` into `enh.globals` AND fold the earlier `res_uav` too.
        // SAFETY: open list, live `buf`.
        unsafe {
            assert!(rec.globals_with(&[narrow], true));
            rec.barriers_with(&[make_res_uav(), make_null_uav()], true, true);
        }
        {
            let g = rec.held.lock().unwrap();
            assert!(g.0.0.is_empty(), "earlier res_uav must fold once null_uav is absorbed");
            assert!(g.1.globals.iter().copied().any(global_covers_null_uav));
        }
        rec.flush();

        // 3. Held `null_uav` in `held.0` followed by `globals_with(&[narrow], true)`
        // must absorb into `enh.globals` and strip `held.0`.
        // SAFETY: open list, live `buf`.
        unsafe {
            rec.barriers_with(&[make_null_uav()], true, true);
            assert!(rec.globals_with(&[narrow], true));
        }
        {
            let g = rec.held.lock().unwrap();
            assert!(g.0.0.is_empty(), "held null_uav must strip into enh.globals");
            assert!(g.1.globals.iter().copied().any(global_covers_null_uav));
        }

        // 4. Conflicting `buffer_barriers_with` on the same buffer flushes
        // pending globals + first buffer barrier and queues the second cleanly.
        let b1 = buffer_barrier(
            &buf,
            D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            D3D12_BARRIER_SYNC_COPY,
            D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            D3D12_BARRIER_ACCESS_COPY_SOURCE,
        );
        let b2 = buffer_barrier(
            &buf,
            D3D12_BARRIER_SYNC_COPY,
            D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            D3D12_BARRIER_ACCESS_COPY_SOURCE,
            D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        );
        // SAFETY: open list, live `buf`.
        unsafe {
            assert!(rec.buffer_barriers_with(&[b1], true));
            assert!(rec.buffer_barriers_with(&[b2], true));
        }
        {
            let g = rec.held.lock().unwrap();
            assert!(g.1.globals.is_empty());
            assert_eq!(g.1.buffers.len(), 1);
        }
        hl.close();
    }
}
