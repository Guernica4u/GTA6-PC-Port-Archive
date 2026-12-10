//! Hardware ray tracing (DXR 1.1): native BLAS/TLAS builds through
//! `ID3D12Device5` / `ID3D12GraphicsCommandList4`, traced by the SM 6.6
//! `RayQuery` the translator lifts the console's traversal loops to.
//!
//! Gated behind `VICTORY_HW_RT=1` (off by default). When on and the host card
//! supports `D3D12_RAYTRACING_TIER_1_1`, the title's `XboxBvhBuilder.dll` is
//! replaced (`victory-hle`'s `xboxbvh` module): its builds become host
//! BLASes and TLASes keyed by console address, the TLAS instances'
//! `AccelerationStructure` addresses are remapped on the card by a small
//! compute program, and the lifted `RayQuery` programs are given the host
//! TLAS (`crate::draw`, root SRVs `t230..t241`; heap slots holding a
//! structure's view, `crate::descriptor::host`).
//!
//! Port of VIctory-NVIDIA PR #3706 (GPL-3.0; head 121d0dc8, with its
//! follow-ups 53c6eab4, a950fae3, 22a6600b, 41c11df7). Adapted to this
//! tree: its list externals (`crate::list::external`), descriptor heaps,
//! eager title memory (no lazy views to materialise) and switches
//! (`VICTORY_RT_MISS`, our builder path).
//!
//! What the card is given is made safe at each build (#3706, a device removal
//! after minutes with no command of the title's among those it stopped):
//! - indices are copied on the card and a triangle naming a vertex at or past
//!   `VertexCount` becomes `0,0,0` (`clamp_ib`), at every build and refit,
//!   whatever the CPU could read of the title's buffer, and a geometry that
//!   cannot be given keeps its place as an inactive one, so `GeometryIndex`
//!   stays the title's;
//! - positions that are not finite or farther than 1e10 become NaN, which DXR
//!   takes for an inactive triangle (`copy_vb`, and [`sane_position`] for the
//!   vertices decoded here);
//! - every build has scratch and instance memory of its own, used again only
//!   once the list that used it has run its last time ([`LeasePool`]), and a
//!   TLAS keeps the BLASes it may name until it is built again or let go.

// The `XboxBvhBuilder` entry points take the title's pointers as the DLL's do
// (`victory-hle`'s `xboxbvh` calls them from its exports), as `descriptor.rs`.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Bound, Deref, RangeBounds};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

use crate::host::{HostList, host, retire, retire_resource};
use crate::object::{E_INVALIDARG, HRESULT, S_OK, This};

/// `VICTORY_HW_RT=1` (off by default; being measured): hardware ray tracing.
/// The title's `XboxBvhBuilder` calls (`victory-hle`'s `xboxbvh` module, in
/// place of the title's DLL) become DXR 1.1 structures built by the host, and
/// the translator lifts the console's traversal loops to `RayQuery`
/// (`victory_shader::emit::hw_rt`, the same variable). Not with
/// `VICTORY_BVH_BUILDER=1`: the DLL is replaced, so its builder never runs;
/// with both set hardware ray tracing is kept, and the readers of
/// `VICTORY_BVH_BUILDER` (`pipeline::builder_runs`, `victory-hle`'s BVH
/// probe) ask this first. Without the switch nothing of this module runs.
fn parse_hw_rt_env(val: Option<&str>) -> (bool, bool) {
    match val.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1") => (true, true),
        Some("standby") => (true, false),
        _ => (false, false),
    }
}

pub fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let (on, start_live) = parse_hw_rt_env(std::env::var("VICTORY_HW_RT").ok().as_deref());
        if on && !start_live {
            tracing::info!(
                "VICTORY_HW_RT=standby: DXR 1.1 armed for live in-game toggle (starting paused; press F5 or use F1 -> Graphics)"
            );
        }
        if on && std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1") {
            tracing::warn!(
                "VICTORY_HW_RT=1 with VICTORY_BVH_BUILDER=1: hardware ray tracing kept, the title's structure builder off"
            );
        }
        if on && std::env::var_os("VICTORY_RT_MISS").is_some_and(|v| v == "1") {
            tracing::warn!(
                "VICTORY_RT_MISS=1 with VICTORY_HW_RT=1: not needed (loops left on the software walk miss anyway); \
                 the passes that only serve rays run, as they feed the hardware structures and their rays"
            );
        }
        if on && !victory_shader::emit::hw_rt_lift() {
            tracing::warn!(
                "VICTORY_HW_RT_LIFT=0 (diagnostic): structures built as usual, no traversal loop lifted, every ray misses"
            );
        }
        on
    })
}

/// Whether live hardware ray tracing starts enabled at boot (`VICTORY_HW_RT=1`,
/// vs `VICTORY_HW_RT=standby` which arms DXR 1.1 but starts paused).
pub(crate) fn live_at_start() -> bool {
    parse_hw_rt_env(std::env::var("VICTORY_HW_RT").ok().as_deref()).1
}

/// Whether per-frame dynamic BLAS `PERFORM_UPDATE` refits are enabled
/// (on by default when `VICTORY_HW_RT=1`; set `VICTORY_HW_RT_REFIT=0` to
/// force full BLAS rebuilds).
fn blas_refit_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HW_RT_REFIT").is_none_or(|v| v != "0"))
}

/// Whether deterministic O(1) BLAS eviction from `RtBvhHeapFree` (`+0x0bfafb0`)
/// is enabled (`VICTORY_HWRT_BLAS_FREE`, default ON; `=0` disables).
fn blas_free_hook_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_BLAS_FREE").is_none_or(|v| v != "0"))
}

/// Whether guest BLAS compaction (`byte_14840D8B0` / `byte_14840D8B1`) is
/// disabled once post-`sub_140BFB0B0` init (`VICTORY_HWRT_NO_COMPACT=1`,
/// default OFF — disabling guest compaction overflows the title's fixed
/// 500 MiB `RtBvhHeap` and causes ~75x BLAS eviction churn).
fn no_guest_compact_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_NO_COMPACT").is_some_and(|v| v == "1"))
}

/// Whether static streamed geometry inside `g_root_cbv0_remap_dst`
/// (`0x7_0000_0000..0xd_0000_0000`, Scarlett `PAGE_GRAPHICS_READONLY`)
/// bypasses per-frame CPU re-hashing (`VICTORY_HWRT_STREAM_IMMUTABLE`,
/// default ON; `=0` forces full re-hashing every frame).
fn stream_immutable_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_STREAM_IMMUTABLE").is_none_or(|v| v != "0"))
}

/// Whether idempotent `RehydrateRaytracingAccelerationStructureBatched2X`
/// calls targeting an already-built, shown, unchanged BLAS are skipped in O(1)
/// (`VICTORY_HWRT_REHYDRATE_DEDUP`, default ON; `=0` forces full rebuild).
fn rehydrate_dedup_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_REHYDRATE_DEDUP").is_none_or(|v| v != "0"))
}

/// The value rule of [`blas_table_cache_enabled`], without the process
/// environment so both arms can be tested in parallel (unset = on, `0` = the
/// old per-fill copy).
fn table_cache_value_on(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// Whether an immutable BLAS address table published for one TLAS build is
/// reused, without a fresh upload copy, by later builds whose visible BLAS
/// generation and feedback layout are unchanged (`VICTORY_BLAS_TABLE_CACHE`,
/// default ON; `=0` restores the per-fill copy into fresh upload memory).
fn blas_table_cache_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // A diagnostics build can A/B it while the title runs (`VICTORY_AB`).
        #[cfg(feature = "diagnostics")]
        if let Some(bit) = crate::ab::bit("VICTORY_BLAS_TABLE_CACHE") {
            return crate::ab::on(bit);
        }
        table_cache_value_on(std::env::var_os("VICTORY_BLAS_TABLE_CACHE").as_deref())
    })
}

// Retail title image RVAs verified in `game_scarlett_master.exe` v1.0.2.1:
// - `byte_14840D8B0` / `byte_14840D8B1`: static / dynamic BLAS compaction enables
// - `g_root_cbv0_remap_size` / `g_root_cbv0_remap_dst`: 24 GiB GPU-RO streaming alias
const COMPACT_STATIC_RVA: usize = 0x0840_D8B0;
const COMPACT_DYNAMIC_RVA: usize = 0x0840_D8B1;
const STREAM_RO_SIZE_RVA: usize = 0x09E1_DAC8;
const STREAM_RO_DST_RVA: usize = 0x09E1_DAD0;

static TITLE_IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static TITLE_IMAGE_SIZE: AtomicUsize = AtomicUsize::new(0);
static STREAM_RO_BASE: AtomicU64 = AtomicU64::new(0);
static STREAM_RO_END: AtomicU64 = AtomicU64::new(0);

/// Records the mapped title PE image `[base, base + size)` for post-init
/// compaction elimination and O(1) read-only streaming-alias range lookup.
pub fn set_title_image(base: usize, size: usize) {
    TITLE_IMAGE_BASE.store(base, Ordering::Release);
    TITLE_IMAGE_SIZE.store(size, Ordering::Release);
    STREAM_RO_BASE.store(0, Ordering::Release);
    STREAM_RO_END.store(0, Ordering::Release);
}

/// Lazily reads `[g_root_cbv0_remap_dst, dst + size)` from the mapped title
/// image once initialized by `sub_141E6C110`, returning `(base, end)` or `(0, 0)`.
#[inline]
fn stream_ro_window() -> (u64, u64) {
    if !stream_immutable_enabled() {
        return (0, 0);
    }
    let end = STREAM_RO_END.load(Ordering::Acquire);
    if end != 0 {
        return (STREAM_RO_BASE.load(Ordering::Relaxed), end);
    }
    let base = TITLE_IMAGE_BASE.load(Ordering::Acquire);
    let size = TITLE_IMAGE_SIZE.load(Ordering::Relaxed);
    if base == 0 || STREAM_RO_DST_RVA + 8 > size || STREAM_RO_SIZE_RVA + 8 > size {
        return (0, 0);
    }
    // SAFETY: title image stays mapped for process lifetime; bounds verified above.
    let (dst, len) = unsafe {
        (
            ((base + STREAM_RO_DST_RVA) as *const u64).read_volatile(),
            ((base + STREAM_RO_SIZE_RVA) as *const u64).read_volatile(),
        )
    };
    if dst == 0 || len == 0 {
        return (0, 0);
    }
    let Some(stop) = dst.checked_add(len) else {
        return (0, 0);
    };
    STREAM_RO_BASE.store(dst, Ordering::Relaxed);
    STREAM_RO_END.store(stop, Ordering::Release);
    tracing::info!(
        dst = format_args!("{dst:#x}"),
        size_mb = len >> 20,
        "hwrt: GPU-RO streaming alias cached for O(1) static geometry immutability (VICTORY_HWRT_STREAM_IMMUTABLE)"
    );
    (dst, stop)
}

/// Whether `va` lies inside the title's hardware read-only streaming alias
/// (`g_root_cbv0_remap_dst`, `0x7_0000_0000..0xd_0000_0000`), where cached
/// VB/IB geometry is immutable until explicitly unmapped/remapped or filled.
#[inline]
pub(crate) fn is_stream_readonly_va(va: u64) -> bool {
    let (lo, hi) = stream_ro_window();
    hi > lo && va >= lo && va < hi
}

/// Whether `[range_lo, range_hi)` lies wholly inside the GPU-RO streaming alias.
#[cfg(test)]
#[inline]
pub(crate) fn is_stream_readonly_range(range_lo: u64, range_hi: u64) -> bool {
    let (lo, hi) = stream_ro_window();
    hi > lo && range_lo >= lo && range_hi <= hi && range_lo < range_hi
}

/// Zeroes `byte_14840D8B0` (static BLAS compaction) and `byte_14840D8B1`
/// (dynamic BLAS compaction) strictly after `sub_140BFB0B0` init, eliminating
/// no-op `CopyAS(COMPACT)` calls, postbuild readback barriers, and 2× guest
/// `RtBvhHeap` churn without ever causing a 0-byte `sub_145BBD8F0(0)` buffer.
fn disable_guest_compaction_at(base: usize, size: usize) -> Option<(u8, u8)> {
    if base == 0 || COMPACT_DYNAMIC_RVA + 1 > size {
        return None;
    }
    // SAFETY: mapped title image; bounds checked above.
    unsafe {
        let p_static = (base + COMPACT_STATIC_RVA) as *mut u8;
        let p_dynamic = (base + COMPACT_DYNAMIC_RVA) as *mut u8;
        let prev_s = p_static.read_volatile();
        let prev_d = p_dynamic.read_volatile();
        p_static.write_volatile(0);
        p_dynamic.write_volatile(0);
        Some((prev_s, prev_d))
    }
}

fn disable_guest_compaction_once() {
    if !no_guest_compact_enabled() || !requested() {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = TITLE_IMAGE_BASE.load(Ordering::Acquire);
        let size = TITLE_IMAGE_SIZE.load(Ordering::Relaxed);
        if let Some((prev_static, prev_dynamic)) = disable_guest_compaction_at(base, size) {
            tracing::info!(
                prev_static,
                prev_dynamic,
                "hwrt: disabled redundant guest BLAS compaction post-init (VICTORY_HWRT_NO_COMPACT)"
            );
        }
    });
}

/// Queries the host D3D12 device's DXR raytracing tier.
pub(crate) fn raytracing_tier(device: &ID3D12Device) -> D3D12_RAYTRACING_TIER {
    let mut opts5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: plain CheckFeatureSupport query for OPTIONS5.
    let ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut opts5).cast(),
            size_of_val(&opts5) as u32,
        )
    }
    .is_ok();
    if ok {
        opts5.RaytracingTier
    } else {
        D3D12_RAYTRACING_TIER_NOT_SUPPORTED
    }
}

/// Whether the host GPU supports DXR 1.1 (`RayQuery` + `ID3D12Device5` +
/// `ID3D12GraphicsCommandList4`).
pub(crate) fn supported(device: &ID3D12Device) -> bool {
    raytracing_tier(device).0 >= D3D12_RAYTRACING_TIER_1_1.0
        && device.cast::<ID3D12Device5>().is_ok()
}

/// Whether the DXR 1.1 hardware RT manager was requested at startup and
/// initialized on the host GPU (shaders are lifted to `RayQuery` and TLAS
/// descriptor slots are managed by `hwrt`, even while live RT is paused).
pub(crate) fn ready() -> bool {
    requested() && manager().is_some()
}

/// Whether live hardware ray tracing is currently switched on (`F5` or F1 -> Graphics).
#[inline]
pub(crate) fn live_enabled() -> bool {
    crate::live::HW_RT.get()
}

/// Whether hardware RT is requested, initialized on the host GPU, AND enabled
/// live right now (`!active()` lets `crate::ambient` stand in seamlessly).
pub(crate) fn active() -> bool {
    ready() && live_enabled()
}

/// Applies the current `live::HW_RT` state immediately: refreshes every
/// tracked bindless TLAS descriptor slot (`empty_tlas` when paused, live TLAS
/// when resumed) and arms immediate TLAS feedback on resume so any BLASes
/// streamed while paused rebuild on demand.
pub(crate) fn apply_live() {
    if !ready() {
        if crate::live::HW_RT.get() {
            crate::live::HW_RT.store(false);
        }
        return;
    }
    let on = live_enabled();
    if on && let Some(mgr) = manager() {
        mgr.force_feedback.store(true, Ordering::Release);
    }
    crate::descriptor::refresh_all_tlas_views();
    tracing::info!(
        on,
        "hardware ray tracing {} live (VICTORY_HW_RT)",
        if on { "resumed" } else { "paused — ambient/reflection stand-in active" }
    );
}

/// Flips live hardware ray tracing on/off when DXR 1.1 is armed (`hwrt::ready()`).
/// Returns `Some(new_state)` if toggled, `None` if DXR 1.1 is not armed in this run.
pub(crate) fn toggle_live() -> Option<bool> {
    if !ready() {
        return None;
    }
    let next = !live_enabled();
    crate::live::HW_RT.set(next);
    apply_live();
    Some(next)
}

// ---------------------------------------------------------------------------
// Xbox GDK / D3D12 DXR ABI structs (verified against XboxBvhBuilder.dll)
// ---------------------------------------------------------------------------

/// `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxBuildInputs {
    /// 0 = TOP_LEVEL, 1 = BOTTOM_LEVEL.
    pub kind: u32,
    pub flags: u32,
    pub num_descs: u32,
    /// 0 = ARRAY, 1 = ARRAY_OF_POINTERS.
    pub descs_layout: u32,
    /// `InstanceDescs` (GPU VA) for TLAS, or `pGeometryDescs` / `ppGeometryDescs` for BLAS.
    pub descs: u64,
}
const _: () = assert!(size_of::<XboxBuildInputs>() == 0x18);

/// `D3D12_RAYTRACING_GEOMETRY_DESC` (56 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxGeometryDesc {
    /// 0 = TRIANGLES, 1 = PROCEDURAL_PRIMITIVE_AABBS.
    pub kind: u32,
    pub flags: u32,
    /// Triangles or AABBs payload (48 bytes).
    pub data: [u64; 6],
}
const _: () = assert!(size_of::<XboxGeometryDesc>() == 0x38);

/// `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxBuildDesc {
    pub dest_va: u64,
    pub inputs: XboxBuildInputs,
    pub source_va: u64,
    pub scratch_va: u64,
}
const _: () = assert!(size_of::<XboxBuildDesc>() == 0x30);

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxPostbuildDesc {
    pub dest_buffer: u64,
    pub info_type: u32,
    pub _pad: u32,
}
const _: () = assert!(size_of::<XboxPostbuildDesc>() == 0x10);

/// `D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxBatchedBuildDesc2 {
    pub desc: XboxBuildDesc,
    pub num_postbuild_info_descs: u32,
    pub _pad: u32,
    pub postbuild_info_descs: *const XboxPostbuildDesc,
    pub stream_desc: [u64; 2],
}
const _: () = assert!(size_of::<XboxBatchedBuildDesc2>() == 0x50);

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XboxPrebuildInfo {
    pub result_data_max_size: u64,
    pub scratch_data_size: u64,
    pub update_scratch_data_size: u64,
}
const _: () = assert!(size_of::<XboxPrebuildInfo>() == 0x18);

// ---------------------------------------------------------------------------
// Owned recording ops (safe across `VICTORY_THIN=1` worker threads)
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum OwnedGeometry {
    Triangles {
        flags: u32,
        transform3x4: u64,
        /// The transform as title memory held it when the title asked for
        /// the build. Title memory there is reused once the title has
        /// recorded its list: a rehydrate read at execution found other
        /// data in it (scales of 1e25, triangles across the whole scene).
        transform: Option<[u8; 48]>,
        index_format: u32,
        vertex_format: u32,
        index_count: u32,
        vertex_count: u32,
        index_buffer: u64,
        vertex_buffer: u64,
        vertex_stride: u64,
    },
    Aabbs {
        flags: u32,
        count: u64,
        start_address: u64,
        stride: u64,
    },
}

#[derive(Clone)]
pub(crate) struct OwnedBuild {
    pub dest_va: u64,
    pub source_va: u64,
    pub is_tlas: bool,
    pub is_rehydrate: bool,
    pub flags: u32,
    pub num_descs: u32,
    pub instance_descs_va: u64,
    pub geometries: Vec<OwnedGeometry>,
    pub postbuild: Vec<(u64, u32)>,
    /// Put off to a later frame by the per-frame caps: built into a buffer
    /// of its own, never over the one top levels already built name
    /// ([`defer_fresh`]).
    pub deferred: bool,
}

pub(crate) enum HwRtOp {
    Build(Vec<OwnedBuild>),
    Copy { dest: u64, src: u64, mode: u32 },
}

/// Whether two geometry lists produce an identical host DXR BLAS build
/// when their backing VB/IB bytes are unchanged. Compares the snapshotted
/// 48-byte `transform` matrix rather than the transient `transform3x4`
/// scratch address when both snapshots are present.
fn geometries_equivalent(a: &[OwnedGeometry], b: &[OwnedGeometry]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(ga, gb)| match (ga, gb) {
        (
            OwnedGeometry::Triangles {
                flags: fa,
                transform3x4: ta_va,
                transform: ta,
                index_format: ifa,
                vertex_format: vfa,
                index_count: ica,
                vertex_count: vca,
                index_buffer: iba,
                vertex_buffer: vba,
                vertex_stride: vsa,
            },
            OwnedGeometry::Triangles {
                flags: fb,
                transform3x4: tb_va,
                transform: tb,
                index_format: ifb,
                vertex_format: vfb,
                index_count: icb,
                vertex_count: vcb,
                index_buffer: ibb,
                vertex_buffer: vbb,
                vertex_stride: vsb,
            },
        ) => {
            let tx_same = match (ta, tb) {
                (Some(ba), Some(bb)) => ba == bb,
                (None, None) => *ta_va == 0 && *tb_va == 0,
                _ => false,
            };
            fa == fb
                && tx_same
                && ifa == ifb
                && vfa == vfb
                && ica == icb
                && vca == vcb
                && iba == ibb
                && vba == vbb
                && vsa == vsb
        }
        (
            OwnedGeometry::Aabbs { flags: fa, count: ca, start_address: sa, stride: sta },
            OwnedGeometry::Aabbs { flags: fb, count: cb, start_address: sb, stride: stb },
        ) => fa == fb && ca == cb && sa == sb && sta == stb,
        _ => false,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RehydrateSkip {
    Skip,
    NotLive,
    RecipeChanged,
    InputsChanged,
}

/// Lock-free check whether `[lo, hi)` is provably unchanged since `asking`
/// (`watch::next_asking` captured before reading the geometry bytes).
fn range_unchanged_since(lo: u64, hi: u64, asking: u64) -> bool {
    if lo >= hi || asking == 0 {
        return false;
    }
    let start = lo as usize;
    let end = hi as usize;
    if is_stream_readonly_va(lo) && is_stream_readonly_va(hi - 1) {
        if !crate::soft::involved(start, end) {
            return true;
        }
        let (first, last) = (start / 4096, end.div_ceil(4096));
        return crate::soft::newest_in(first, last).is_some_and(|newest| newest <= asking);
    }
    crate::watch::unchanged_by_bits(start, end, asking)
}

fn decide_rehydrate_skip(
    incoming: &OwnedBuild,
    existing_live_and_shown: bool,
    existing_had_inactive: bool,
    existing_built_asking: u64,
    existing_source_ranges: &[(u64, u64)],
    prev_recipe: Option<&OwnedBuild>,
    range_unchanged: impl Fn(u64, u64, u64) -> bool,
) -> RehydrateSkip {
    if !existing_live_and_shown {
        return RehydrateSkip::NotLive;
    }
    let recipe_flags = incoming.flags
        & !(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32);
    let Some(prev) = prev_recipe else {
        return RehydrateSkip::RecipeChanged;
    };
    if !prev.is_rehydrate
        || prev.is_tlas
        || prev.flags != recipe_flags
        || prev.num_descs != incoming.num_descs
        || !geometries_equivalent(&prev.geometries, &incoming.geometries)
    {
        return RehydrateSkip::RecipeChanged;
    }
    if existing_had_inactive {
        return RehydrateSkip::InputsChanged;
    }
    if existing_source_ranges.is_empty() && !incoming.geometries.is_empty() {
        return RehydrateSkip::InputsChanged;
    }
    if existing_source_ranges
        .iter()
        .all(|&(lo, hi)| range_unchanged(lo, hi, existing_built_asking))
    {
        RehydrateSkip::Skip
    } else {
        RehydrateSkip::InputsChanged
    }
}

fn classify_rehydrate_skip(
    incoming: &OwnedBuild,
    existing: Option<&HostAs>,
    shown_gpu_va: Option<u64>,
    prev_recipe: Option<&OwnedBuild>,
) -> RehydrateSkip {
    let Some(existing) = existing else {
        return RehydrateSkip::NotLive;
    };
    let live_and_shown = existing.kind == AsKind::Blas
        && existing.is_built()
        && !existing.is_revoked()
        && shown_gpu_va == Some(existing.gpu_va);
    decide_rehydrate_skip(
        incoming,
        live_and_shown,
        existing.had_inactive,
        existing.built_asking,
        &existing.source_ranges,
        prev_recipe,
        range_unchanged_since,
    )
}

/// Converts a slice of `XboxGeometryDesc` (array or array-of-pointers) into
/// owned geometry descriptions.
///
/// # Safety
/// `inputs` must point to valid geometry descriptors for `inputs.num_descs`.
unsafe fn read_geometries(inputs: &XboxBuildInputs) -> Vec<OwnedGeometry> {
    if inputs.kind != 1 || inputs.num_descs == 0 || inputs.descs == 0 {
        return Vec::new();
    }
    let n = inputs.num_descs as usize;
    let mut out = Vec::with_capacity(n);
    // A null pointer keeps its place (`GeometryIndex`): it becomes an
    // inactive geometry of the kind of the others, given at the end.
    let mut nulls = Vec::new();
    for i in 0..n {
        let g = if inputs.descs_layout == 1 {
            // SAFETY: ARRAY_OF_POINTERS layout.
            let ptr = unsafe { *(inputs.descs as *const *const XboxGeometryDesc).add(i) };
            if ptr.is_null() {
                nulls.push(out.len());
                out.push(OwnedGeometry::Triangles {
                    flags: 0,
                    transform3x4: 0,
                    transform: None,
                    index_format: 0,
                    vertex_format: 0,
                    index_count: 0,
                    vertex_count: 0,
                    index_buffer: 0,
                    vertex_buffer: 0,
                    vertex_stride: 0,
                });
                continue;
            }
            // SAFETY: non-null geometry descriptor pointer.
            unsafe { ptr.read_unaligned() }
        } else {
            // SAFETY: contiguous ARRAY layout.
            unsafe { (inputs.descs as *const XboxGeometryDesc).add(i).read_unaligned() }
        };
        if g.kind == 0 {
            let transform3x4 = g.data[0];
            let index_format = g.data[1] as u32;
            let vertex_format = (g.data[1] >> 32) as u32;
            let index_count = g.data[2] as u32;
            let vertex_count = (g.data[2] >> 32) as u32;
            let index_buffer = g.data[3];
            let vertex_buffer = g.data[4];
            let vertex_stride = g.data[5];
            out.push(OwnedGeometry::Triangles {
                flags: g.flags & 0x3,
                transform3x4,
                transform: transform_at(transform3x4),
                index_format,
                vertex_format,
                index_count,
                vertex_count,
                index_buffer,
                vertex_buffer,
                vertex_stride,
            });
        } else {
            out.push(OwnedGeometry::Aabbs {
                flags: g.flags & 0x3,
                count: g.data[0],
                start_address: g.data[1],
                stride: g.data[2],
            });
        }
    }
    if out.iter().any(|g| matches!(g, OwnedGeometry::Aabbs { .. })) {
        for i in nulls {
            out[i] = OwnedGeometry::Aabbs { flags: 0, count: 0, start_address: 0, stride: 0 };
        }
    }
    out
}

/// `VICTORY_HWRT_TX_MISSING_OUT` (on unless `0`; VIctory-SandBar 18f73068):
/// a geometry whose transform could be read neither when the title asked
/// nor through a copy on the card is given inactive in its place; before it
/// was built with no transform, the identity, at the origin of its BLAS
/// instead of where the title put it. Counted ([`TX_MISSING`]).
fn tx_missing_out() -> bool {
    let out = crate::toggled!("VICTORY_HWRT_TX_MISSING_OUT");
    TX_MISSING[usize::from(out)].fetch_add(1, Ordering::Relaxed);
    out
}

/// Since the start: geometries whose transform could not be read, built
/// with the identity (`VICTORY_HWRT_TX_MISSING_OUT=0`), given inactive.
static TX_MISSING: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The 48 bytes of the transform at `addr` (0: none) as title memory holds
/// them now.
fn transform_at(addr: u64) -> Option<[u8; 48]> {
    let mut bytes = [0u8; 48];
    (addr != 0 && crate::host::read_into(addr as *const u8, &mut bytes)).then_some(bytes)
}

/// Fast-build flag policy for host DXR BLAS builds (`VICTORY_HWRT_FAST_BUILD`):
/// - `1` / `all` / unset (default): replace `PREFER_FAST_TRACE` with
///   `PREFER_FAST_BUILD` on BLAS builds (on RDNA 4, all RT trace shaders
///   combined cost <0.5 ms while `hwrt_blas` costs ~1.1 ms across ~20 builds/frame).
/// - `dynamic`: only apply `PREFER_FAST_BUILD` on `ALLOW_UPDATE` BLASes.
/// - `0` / `off`: preserve the title's console build flags verbatim.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FastBuildMode {
    All,
    Dynamic,
    Off,
}

fn fast_build_mode() -> FastBuildMode {
    static MODE: OnceLock<FastBuildMode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_HWRT_FAST_BUILD").ok().as_deref().map(str::trim) {
        Some("1") | Some("all") | Some("ALL") => FastBuildMode::All,
        Some("dynamic") | Some("DYNAMIC") => FastBuildMode::Dynamic,
        _ => FastBuildMode::Off,
    })
}

/// Masks console build flags to PC-valid `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS`.
fn pc_build_flags(flags: u32, want_compaction: bool) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS {
    pc_build_flags_for(flags, want_compaction, false)
}

/// Like [`pc_build_flags`], applying [`fast_build_mode`] for BLAS builds
/// (`is_blas == true`) consistently across both `prebuild_info` and
/// `execute_blas_batch`.
fn pc_build_flags_for(
    flags: u32,
    want_compaction: bool,
    is_blas: bool,
) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS {
    // PC bits: ALLOW_UPDATE(0x1) | ALLOW_COMPACTION(0x2) | PREFER_FAST_TRACE(0x4)
    //        | PREFER_FAST_BUILD(0x8) | MINIMIZE_MEMORY(0x10) | PERFORM_UPDATE(0x20)
    let mut f = flags & 0x3F;
    if want_compaction {
        f |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;
    }
    if is_blas {
        let want_fast = match fast_build_mode() {
            FastBuildMode::All => true,
            FastBuildMode::Dynamic => (f & 0x1) != 0,
            FastBuildMode::Off => false,
        };
        if want_fast {
            f = (f & !0x4) | 0x8;
        }
    }
    // D3D12 forbids both PREFER_FAST_TRACE and PREFER_FAST_BUILD together.
    if (f & 0x4) != 0 && (f & 0x8) != 0 {
        f &= !0x8;
    }
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(f as i32)
}

/// The title builder's own geometry formats (worked out from
/// `XboxBvhBuilder.dll::LoadTriangles`):
/// - `IndexFormat == 53` (`DXGI_FORMAT_R16_TYPELESS`): meshlet-compressed index buffer.
/// - `VertexFormat == 16` (`DXGI_FORMAT_R32G32_FLOAT`): 24-24-16 quantized 3D
///   positions (8 bytes/vertex) with a 32-byte `(bias.xyz, swizzle, scale.xyz)`
///   header at `VertexBuffer.StartAddress - 0x20`.
const TITLE_MESHLET_IFMT: u32 = 53;
const TITLE_QUANT24_VFMT: u32 = 16;

fn pc_vertex_format(console_fmt: u32) -> DXGI_FORMAT {
    match crate::resource::pc_format(console_fmt) {
        // D3D12 DXR forbids 4-component float32 and typeless vertex formats;
        // XYZ layout is identical to R32G32B32_FLOAT (and XY to R32G32_FLOAT)
        // with the original stride. the title's quant24 (16) is decoded to float3.
        1 | 2 | 5 | TITLE_QUANT24_VFMT => DXGI_FORMAT_R32G32B32_FLOAT,
        15 => DXGI_FORMAT_R32G32_FLOAT,
        f => DXGI_FORMAT(f as i32),
    }
}

/// Returns the required byte alignment for a DXR 1.1 supported `VertexFormat`,
/// or `None` if `fmt` is not a valid DXR triangle vertex format.
fn dxr_vertex_align(fmt: DXGI_FORMAT) -> Option<u64> {
    match fmt {
        DXGI_FORMAT_R32G32B32_FLOAT
        | DXGI_FORMAT_R32G32_FLOAT
        | DXGI_FORMAT_R10G10B10A2_UNORM => Some(4),
        DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R16G16_FLOAT
        | DXGI_FORMAT_R16G16B16A16_SNORM
        | DXGI_FORMAT_R16G16_SNORM
        | DXGI_FORMAT_R16G16B16A16_UNORM
        | DXGI_FORMAT_R16G16_UNORM => Some(2),
        DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8_UNORM
        | DXGI_FORMAT_R8G8B8A8_SNORM
        | DXGI_FORMAT_R8G8_SNORM => Some(1),
        _ => None,
    }
}

fn pc_index_format(console_fmt: u32) -> DXGI_FORMAT {
    match crate::resource::pc_format(console_fmt) {
        0 => DXGI_FORMAT_UNKNOWN,
        39 | 42 => DXGI_FORMAT_R32_UINT,
        TITLE_MESHLET_IFMT | 57 => DXGI_FORMAT_R16_UINT,
        other => DXGI_FORMAT(other as i32),
    }
}

fn format_bytes(fmt: DXGI_FORMAT) -> u64 {
    crate::resource::element(fmt.0 as u32).map_or(12, |(b, _)| b)
}

/// The most of title memory one decode copies out (a header that is not
/// one asks for more than any geometry has).
const MAX_TITLE_READ: u64 = 256 << 20;

// Title memory at `[addr, addr + len)`, copied out via thread-local scratch
// buffers as the layer's own copies read it (`crate::host::read_into`): a page
// the runtime's table of streamed pages shows (`VICTORY_SOFT_PAGES`,
// `VICTORY_SOFT_TITLE_MAPS=2`) is read in that table, though its address is
// mapped only once something touches it, and a page that is not there fails
// the copy instead of faulting. `None` if a page is not there.
thread_local! {
    static SCRATCH_A: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static SCRATCH_B: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

const SCRATCH_KEEP_MAX: usize = 4 << 20;

fn with_scratch<R>(
    cell: &'static std::thread::LocalKey<std::cell::RefCell<Vec<u8>>>,
    addr: u64,
    len: u64,
    f: impl FnOnce(&[u8]) -> R,
) -> Option<R> {
    if addr == 0 || len == 0 || len > MAX_TITLE_READ {
        return None;
    }
    cell.with(|c| {
        let mut buf = c.borrow_mut();
        let n = len as usize;
        if buf.len() < n {
            buf.resize(n, 0);
        }
        let ok = crate::host::read_into(addr as *const u8, &mut buf[..n]);
        let res = ok.then(|| f(&buf[..n]));
        if buf.capacity() > SCRATCH_KEEP_MAX {
            buf.clear();
            buf.shrink_to(SCRATCH_KEEP_MAX);
        }
        res
    })
}

fn with_scratch_prefix<R>(
    cell: &'static std::thread::LocalKey<std::cell::RefCell<Vec<u8>>>,
    addr: u64,
    max: u64,
    f: impl FnOnce(&[u8]) -> R,
) -> R {
    cell.with(|c| {
        let mut buf = c.borrow_mut();
        if addr == 0 || max == 0 {
            return f(&[]);
        }
        let capped = max.min(MAX_TITLE_READ) as usize;
        if buf.len() < capped {
            buf.resize(capped, 0);
        }
        let got = if crate::host::read_into(addr as *const u8, &mut buf[..capped]) {
            capped
        } else {
            let end = addr.saturating_add(capped as u64);
            let mut at = addr;
            let mut written = 0usize;
            while at < end {
                let next = ((at | 0xFFF) + 1).min(end);
                let step = (next - at) as usize;
                if !crate::host::read_into(at as *const u8, &mut buf[written..written + step]) {
                    break;
                }
                written += step;
                at = next;
            }
            written
        };
        let res = f(&buf[..got]);
        if buf.capacity() > SCRATCH_KEEP_MAX {
            buf.clear();
            buf.shrink_to(SCRATCH_KEEP_MAX);
        }
        res
    })
}

fn title_bytes_fixed<const N: usize>(addr: u64) -> Option<[u8; N]> {
    if addr == 0 {
        return None;
    }
    let mut out = [0u8; N];
    crate::host::read_into(addr as *const u8, &mut out).then_some(out)
}

/// The little-endian word at byte `at` of `b`.
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

#[inline]
fn align_stage(stage: &mut Vec<u8>) -> u64 {
    let rem = stage.len() & 15;
    if rem != 0 {
        stage.resize(stage.len() + (16 - rem), 0);
    }
    stage.len() as u64
}

/// `VICTORY_HWRT_MESHLET_CHECK` (on unless `0`; VIctory-SandBar d8c4d262): a
/// decoded meshlet index buffer found in the cache
/// ([`HwRtManager::cached_meshlet_ib`]) is used only while title memory
/// still holds the bytes it was decoded from (their stamp, looked at once a
/// frame), else decoded again in its place; and the stamp is part of a
/// refit's topology, so a buffer the title wrote anew at the same address
/// is built, not refitted from the old triangles. The cache is keyed by
/// address and was let go only when title memory was unmapped, never when
/// the title's own allocators gave the address to another mesh or wrote
/// the buffer again (a recheck here: 5-8 dynamic decodes a run changed
/// within 3 s). `=0`: as before. Counted ([`MESHLET_LOOKS`]).
fn meshlet_check() -> bool {
    crate::toggled!("VICTORY_HWRT_MESHLET_CHECK")
}

/// Full-buffer meshlet recheck cadence (frames): the 16-byte header is verified
/// every frame, and a full-buffer stamp check runs every `MESHLET_FULL_RECHECK_FRAMES`
/// frames (or every frame when `VICTORY_HWRT_MESHLET_CHECK=always`).
const MESHLET_FULL_RECHECK_FRAMES: u64 = 64;

fn meshlet_check_always() -> bool {
    static ALWAYS: OnceLock<bool> = OnceLock::new();
    *ALWAYS.get_or_init(|| {
        std::env::var("VICTORY_HWRT_MESHLET_CHECK")
            .is_ok_and(|v| v.trim().eq_ignore_ascii_case("always"))
    })
}

/// Since the start, decodes found in the cache with [`meshlet_check`]:
/// trusted (title memory looked at earlier in the frame), found the same,
/// found changed (decoded again).
static MESHLET_LOOKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A 64-bit stamp of bytes, fed in pieces: the same for the same bytes
/// however they are split. Not for an adversary; to tell whether title
/// memory still holds what a decode read.
fn stamp_of<'a>(pieces: impl IntoIterator<Item = &'a [u8]>) -> u64 {
    const P1: u64 = 0x9E37_79B1_85EB_CA87;
    const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
    const P3: u64 = 0x1656_67B1_9E37_79F9;
    let mut state: u64 = 0x243F_6A88_85A3_08D3;
    let mut total: u64 = 0;
    let mut tail = [0u8; 8];
    let mut tail_len = 0usize;
    let mut mix = |w: u64| {
        state ^= w.wrapping_mul(P2);
        state = state.rotate_left(31).wrapping_mul(P1);
    };
    for mut p in pieces {
        total = total.wrapping_add(p.len() as u64);
        if tail_len > 0 {
            let need = 8 - tail_len;
            if p.len() < need {
                tail[tail_len..tail_len + p.len()].copy_from_slice(p);
                tail_len += p.len();
                continue;
            }
            tail[tail_len..8].copy_from_slice(&p[..need]);
            mix(u64::from_le_bytes(tail));
            tail_len = 0;
            p = &p[need..];
        }
        let (chunks, rem) = p.as_chunks::<8>();
        for c in chunks {
            mix(u64::from_le_bytes(*c));
        }
        if !rem.is_empty() {
            tail[..rem.len()].copy_from_slice(rem);
            tail_len = rem.len();
        }
    }
    if tail_len > 0 {
        tail[tail_len..].fill(0);
        mix(u64::from_le_bytes(tail));
    }
    state ^= total.wrapping_mul(P3);
    state ^= state >> 33;
    state = state.wrapping_mul(P2);
    state ^= state >> 29;
    state = state.wrapping_mul(P3);
    state ^ (state >> 32)
}

/// The stamp ([`stamp_of`]) of the `len` bytes title memory holds now from
/// `ib_va & !3` on, `None` if they are not all there.
fn meshlet_stamp(ib_va: u64, len: u64) -> Option<u64> {
    with_scratch(&SCRATCH_A, ib_va & !3, len, |bytes| stamp_of([bytes]))
}

/// Decodes the title's meshlet-compressed index buffer (`IndexFormat == 53`,
/// `DXGI_FORMAT_R16_TYPELESS`) into standard `DXGI_FORMAT_R16_UINT` indices
/// appended into `stage`. Also gives the title memory it read, from
/// `ib_va & !3` on (the header, meshlets and packed triangles, then the
/// vertex indices as far as the triangles reach), and with
/// [`meshlet_check`] its stamp (0 without).
///
/// Format (verified against `XboxBvhBuilder.dll::LoadTriangles`):
/// - `[0..4]`: `num_meshlets = w0 & 0x1FFFF`
/// - `[4..8]`: `num_packed_tris = w1`
/// - `[12 .. 12 + num_meshlets*16]`: 16-byte meshlet headers;
///   `base_vi = ((m0 << 2) & 0x10000) | (m1 & 0xFFFF)`
/// - `[packed_tris_off .. packed_tris_off + num_packed_tris*4]`: 4-byte packed
///   triangles `(i0_loc:7, i1_loc:7, i2_loc:7, meshlet_id:11)`
/// - `[vertex_indices_off ..]`: `u16` vertex indices referenced by `base_vi + i_loc`
fn decode_title_meshlet_ib(
    ib_va: u64,
    icount: u32,
    vertex_count: u32,
    flip_winding: bool,
    need_stamp: bool,
    stage: &mut Vec<u8>,
) -> Option<(u64, u32, u64, u64)> {
    let ib = ib_va & !3;
    let req_tris = icount / 3;
    if ib == 0 || req_tris == 0 || vertex_count == 0 {
        return None;
    }
    let head = title_bytes_fixed::<12>(ib)?;
    let num_meshlets = le32(&head, 0) & 0x1_FFFF;
    let num_packed_tris = le32(&head, 4);
    let tris = req_tris.min(num_packed_tris);
    if num_meshlets == 0 || tris == 0 {
        return None;
    }
    let packed_tris_off = 12u64.checked_add(u64::from(num_meshlets) * 16)?;
    let vertex_indices_off = packed_tris_off.checked_add(u64::from(num_packed_tris) * 4)?;
    // The headers and every packed triangle (zero-alloc via thread-local scratch).
    with_scratch(&SCRATCH_A, ib, vertex_indices_off, |body| {
        // Pre-extract each meshlet's `base_vi` once instead of unpacking the
        // 16-byte meshlet header twice per triangle.
        let mut meshlet_bases = Vec::with_capacity(num_meshlets as usize);
        for m in 0..num_meshlets as usize {
            let m_off = 12 + m * 16;
            let base_vi = ((le32(body, m_off) << 2) & 0x1_0000) | (le32(body, m_off + 4) & 0xFFFF);
            meshlet_bases.push(base_vi);
        }
        let packed_base = packed_tris_off as usize;
        // A triangle reaches at most `base_vi` (17 bits) + a 7-bit local index:
        // as far as the triangles reach is read, up to a page that is not there.
        let mut reach = 0u32;
        for t in 0..tris as usize {
            let packed = le32(body, packed_base + t * 4);
            let meshlet_id = ((packed >> 21) & 0x7FF) as usize;
            if let Some(&base_vi) = meshlet_bases.get(meshlet_id) {
                let max_loc = (packed & 0x7F).max((packed >> 7) & 0x7F).max((packed >> 14) & 0x7F);
                reach = reach.max(base_vi + max_loc + 1);
            }
        }
        with_scratch_prefix(&SCRATCH_B, ib + vertex_indices_off, u64::from(reach) * 2, |vi| {
            if reach > 0 && vi.len() < 2 {
                return None;
            }
            let max_vi_u16s = (vi.len() / 2) as u64;
            // What was read: `body` and `vi` lie end to end in title memory.
            let source = vertex_indices_off + vi.len() as u64;
            let stamp = if need_stamp && meshlet_check() {
                stamp_of([body, vi])
            } else {
                0
            };
            let index = |k: u32| u16::from_le_bytes([vi[k as usize * 2], vi[k as usize * 2 + 1]]);

            let stage_off = align_stage(stage);
            stage.reserve((tris as usize) * 6);
            let mut bad_tris = 0u32;

            for t in 0..tris as usize {
                let packed = le32(body, packed_base + t * 4);
                let meshlet_id = ((packed >> 21) & 0x7FF) as usize;
                let Some(&base_vi) = meshlet_bases.get(meshlet_id) else {
                    bad_tris += 1;
                    stage.extend_from_slice(&[0u8; 6]);
                    continue;
                };
                let i0_loc = packed & 0x7F;
                let i1_loc = (packed >> 7) & 0x7F;
                let i2_loc = (packed >> 14) & 0x7F;
                let max_loc = i0_loc.max(i1_loc).max(i2_loc);
                if u64::from(base_vi + max_loc) >= max_vi_u16s {
                    bad_tris += 1;
                    stage.extend_from_slice(&[0u8; 6]);
                    continue;
                }
                let (mut v0, v1, mut v2) = (index(base_vi + i0_loc), index(base_vi + i1_loc), index(base_vi + i2_loc));
                if flip_winding {
                    std::mem::swap(&mut v0, &mut v2);
                }
                let tri = [u32::from(v0), u32::from(v1), u32::from(v2)];
                if sane_triangle(tri, vertex_count) != tri {
                    bad_tris += 1;
                    stage.extend_from_slice(&[0u8; 6]);
                    continue;
                }
                let [a0, a1] = v0.to_le_bytes();
                let [b0, b1] = v1.to_le_bytes();
                let [c0, c1] = v2.to_le_bytes();
                stage.extend_from_slice(&[a0, a1, b0, b1, c0, c1]);
            }
            if bad_tris > 0 {
                static BAD_MESHLET: AtomicU64 = AtomicU64::new(0);
                if BAD_MESHLET.fetch_add(1, Ordering::Relaxed) < 8 {
                    tracing::warn!(
                        ib = format_args!("{ib_va:#x}"),
                        tris,
                        bad_tris,
                        num_meshlets,
                        vertex_count,
                        "hwrt: meshlet IB had out-of-range triangles (degenerated)"
                    );
                }
            }
            Some((stage_off, tris * 3, source, stamp))
        })
    })
    .flatten()
}

/// Decodes the title's 24-24-16 quantized 3D vertex buffer (`VertexFormat == 16`,
/// `DXGI_FORMAT_R32G32_FLOAT`, 8 bytes/vertex) into standard
/// `DXGI_FORMAT_R32G32B32_FLOAT` (`stride = 12`) appended into `stage`.
///
/// Quantization header lives at `vb_va - 0x20` (`XboxBvhBuilder.dll` binds
/// `vb_va - 0x80` and reads `+0x60` and `+0x70`):
/// - `vb - 0x20`: `bias: [f32; 3]`, `swizzle: u32` (`0`, `1`, `2`)
/// - `vb - 0x10`: `scale: [f32; 3]`
///
/// A vertex is four u16 `c0..c3`: components `(c1 << 8) | (c0 >> 8)`,
/// `(c2 << 8) | (c0 & 0xff)` and `c3`, as the console's own leaves have them
/// (checked against 24 dumped structures, to float rounding); `swizzle` 2 is
/// x, y, z, 1 is z, x, y and 0 is z, y, x of the three.
fn decode_title_quant24_vb(
    vb_va: u64,
    vcount: u32,
    stride: u64,
    stage: &mut Vec<u8>,
) -> Result<(u64, [f32; 3], [f32; 3], u32, [f32; 3]), &'static str> {
    let actual_stride = (stride & 0x7FFF).max(8);
    if vb_va < 0x20 || vcount == 0 {
        return Err("no vertices");
    }
    let header = title_bytes_fixed::<0x20>(vb_va - 0x20).ok_or("header unreadable")?;
    let vbytes = u64::from(vcount.saturating_sub(1))
        .checked_mul(actual_stride)
        .and_then(|b| b.checked_add(8))
        .ok_or("vertex range overflows")?;
    let bias = [0, 1, 2].map(|k| f32::from_bits(le32(&header, k * 4)));
    let swizzle = le32(&header, 12);
    let scale = [4, 5, 6].map(|k| f32::from_bits(le32(&header, k * 4)));
    if !bias.iter().all(|f| f.is_finite()) || !scale.iter().all(|f| f.is_finite()) {
        return Err("header not finite");
    }

    with_scratch(&SCRATCH_A, vb_va, vbytes, |verts| {
        let stage_off = align_stage(stage);
        let n = vcount as usize;
        stage.reserve(n * 12);
        let step = actual_stride as usize;
        let mut first_pos = [0.0f32; 3];
        // Hoist `swizzle` outside the per-vertex inner loop so each loop is
        // branch-free on the channel permutation and vectorizes cleanly.
        let mut emit = |i: usize, pos: [f32; 3]| {
            let pos = sane_position(pos);
            if i == 0 {
                first_pos = pos;
            }
            let x = pos[0].to_le_bytes();
            let y = pos[1].to_le_bytes();
            let z = pos[2].to_le_bytes();
            stage.extend_from_slice(&[x[0], x[1], x[2], x[3], y[0], y[1], y[2], y[3], z[0], z[1], z[2], z[3]]);
        };
        let (s0, s1, s2) = (scale[0], scale[1], scale[2]);
        let (b0, b1, b2) = (bias[0], bias[1], bias[2]);
        match swizzle {
            0 => {
                for i in 0..n {
                    let at = i * step;
                    let (w0, w1) = (le32(verts, at), le32(verts, at + 4));
                    let a = s0.mul_add((w0 >> 8) as f32, b0);
                    let b = s1.mul_add((((w1 & 0xFFFF) << 8) | (w0 & 0xFF)) as f32, b1);
                    let c = s2.mul_add((w1 >> 16) as f32, b2);
                    emit(i, [c, b, a]);
                }
            }
            1 => {
                for i in 0..n {
                    let at = i * step;
                    let (w0, w1) = (le32(verts, at), le32(verts, at + 4));
                    let a = s0.mul_add((w0 >> 8) as f32, b0);
                    let b = s1.mul_add((((w1 & 0xFFFF) << 8) | (w0 & 0xFF)) as f32, b1);
                    let c = s2.mul_add((w1 >> 16) as f32, b2);
                    emit(i, [b, c, a]);
                }
            }
            _ => {
                for i in 0..n {
                    let at = i * step;
                    let (w0, w1) = (le32(verts, at), le32(verts, at + 4));
                    let a = s0.mul_add((w0 >> 8) as f32, b0);
                    let b = s1.mul_add((((w1 & 0xFFFF) << 8) | (w0 & 0xFF)) as f32, b1);
                    let c = s2.mul_add((w1 >> 16) as f32, b2);
                    emit(i, [a, b, c]);
                }
            }
        }
        (stage_off, bias, scale, swizzle, first_pos)
    })
    .ok_or("vertices unreadable")
}

// ---------------------------------------------------------------------------
// What the builds are given: indices in range, sane positions, a place for
// every geometry (#3706)
// ---------------------------------------------------------------------------

/// The bits of 1e10 as an `f32`: a position component whose magnitude's bits
/// are above these is farther than 1e10, infinite or NaN (`copy_vb` compares
/// the same bits).
const FAR_BITS: u32 = 0x5015_02F9;
/// A quiet NaN: a vertex DXR is given with it makes its triangle inactive.
const NAN_BITS: u32 = 0x7FC0_0000;

/// A vertex position as the builds are given it: with a component not finite
/// or farther than 1e10, NaN (an inactive triangle, which a build must take;
/// infinities and huge values it need not). The rule of `copy_vb`, for the
/// vertices decoded on the CPU.
fn sane_position(p: [f32; 3]) -> [f32; 3] {
    if p.iter().any(|c| c.to_bits() & 0x7FFF_FFFF > FAR_BITS) {
        [f32::from_bits(NAN_BITS); 3]
    } else {
        p
    }
}

/// A triangle's indices as the builds are given them: one naming a vertex at
/// or past `vertex_count` becomes `0,0,0` (degenerate: it keeps its place, so
/// `PrimitiveIndex` stays the title's). The rule of `clamp_ib`, for the
/// indices decoded on the CPU.
fn sane_triangle(t: [u32; 3], vertex_count: u32) -> [u32; 3] {
    if t.iter().any(|&i| i >= vertex_count) { [0; 3] } else { t }
}

/// The copies made on the card before a BLAS build: `clamp_ib` (title
/// indices, 16 or 32 bits, to 32-bit ones in range) and `copy_vb` (float
/// positions to float3 with [`sane_position`]'s rule). Integer work on the
/// bits only, so no compiler folds a NaN test away. Sources are read through
/// a root view 16-byte aligned, `src_bias` bytes in.
const SANITIZE_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), SRV(t0), UAV(u0)"

cbuffer Params : register(b0) {
    uint count;     // triangles (clamp_ib) or vertices (copy_vb)
    uint limit;     // vertex count (clamp_ib) or source stride in bytes (copy_vb)
    uint src_bias;
    uint mode;      // clamp_ib: 1 for 32-bit indices; copy_vb: components (2 or 3)
};
ByteAddressBuffer g_src : register(t0);
RWByteAddressBuffer g_dst : register(u0);

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void clamp_ib(uint3 tid : SV_DispatchThreadID) {
    uint t = tid.x;
    if (t >= count) {
        return;
    }
    uint3 tri;
    if (mode == 1) {
        tri = g_src.Load3(src_bias + t * 12);
    } else {
        uint at = src_bias + t * 6;
        uint2 w = g_src.Load2(at & ~3u);
        tri = (at & 2u) != 0
            ? uint3(w.x >> 16, w.y & 0xFFFFu, w.y >> 16)
            : uint3(w.x & 0xFFFFu, w.x >> 16, w.y & 0xFFFFu);
    }
    if (tri.x >= limit || tri.y >= limit || tri.z >= limit) {
        tri = uint3(0, 0, 0);
    }
    g_dst.Store3(t * 12, tri);
}

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void copy_vb(uint3 tid : SV_DispatchThreadID) {
    uint v = tid.x;
    if (v >= count) {
        return;
    }
    uint at = src_bias + v * limit;
    uint3 p = mode >= 3 ? g_src.Load3(at) : uint3(g_src.Load2(at), 0u);
    uint3 m = p & 0x7FFFFFFFu;
    if (m.x > 0x501502F9u || m.y > 0x501502F9u || m.z > 0x501502F9u) {
        p = uint3(0x7FC00000u, 0x7FC00000u, 0x7FC00000u);
    }
    g_dst.Store3(v * 12, p);
}
"#;

/// The most threads one of the sanitising copies is given (one dimension of
/// 64-thread groups).
const SANITIZE_MOST: u32 = 65_535 * 64;

/// The smallest piece of scratch or instance memory handed out.
const LEASE_MIN: u64 = 64 << 10;
/// The most bytes of pieces given back kept for the next builds; past it a
/// piece given back is let go.
const LEASE_SPARE: u64 = 96 << 20;
/// The most bytes of idle recycled BLAS `DEFAULT` buffers kept in `blas_pool`.
const BLAS_POOL_SPARE: u64 = 64 << 20;
/// Size of each persistently-mapped `UPLOAD` slab used for cached decoded
/// meshlet index buffers (`cached_meshlet_ib`), replacing per-IB committed
/// resources.
const UPLOAD_SLAB_BYTES: u64 = 512 << 10;
/// Hard ceiling on total `UPLOAD` slab bytes pinned by `decoded_ibs`. Whole
/// oldest slabs are evicted past this cap so a single surviving static meshlet
/// cannot pin a slab forever in shared GPU memory / process commit.
const UPLOAD_SLAB_MAX_BYTES: u64 = 64 << 20;
/// Tighter `UPLOAD` slab ceiling used by [`trim_pools`] under VRAM pressure.
const UPLOAD_SLAB_TRIM_BYTES: u64 = 32 << 20;
/// Maximum entries kept in the exact DXR `PrebuildInfo` cache.
const PREBUILD_CACHE_MAX: usize = 8192;
/// Maximum cached decoded meshlet index buffers kept in `decoded_ibs`.
const DECODED_IB_MAX: usize = 4096;
/// Frames of disuse after which a cached `DecodedIb` is eligible for sweep when
/// `decoded_ibs` reaches [`DECODED_IB_MAX`].
const DECODED_IB_STALE_FRAMES: u64 = 300;
/// Maximum cached standard-IB `max_idx` hints kept in `validated_ibs`.
const VALIDATED_IB_MAX: usize = 16384;

/// 1 MiB bucket granularity for lock-free address presence filtering on
/// `title_memory_freed`: 4096 `AtomicU32`s = 16 KiB (L1-cache resident, 4 GiB
/// span without aliasing).
const VA_BUCKET_SHIFT: u32 = 20;
const VA_BUCKETS: usize = 4096;

trait HasVa {
    fn va(&self) -> u64;
}

impl HasVa for u64 {
    #[inline]
    fn va(&self) -> u64 {
        *self
    }
}

impl HasVa for (u64, u32, u32, bool) {
    #[inline]
    fn va(&self) -> u64 {
        self.0
    }
}

impl HasVa for (u64, u32, i32) {
    #[inline]
    fn va(&self) -> u64 {
        self.0
    }
}

/// Lock-free 1 MiB bucket refcount filter. Allows `title_memory_freed` (called
/// 1,000–3,000 times/sec by `xmem::soft` scattered maps) to reject non-RT pages
/// in ~1 ns without taking any locks or stalling `victory-submit`.
struct VaBuckets {
    counts: Box<[AtomicU32; VA_BUCKETS]>,
}

impl VaBuckets {
    fn new() -> Arc<Self> {
        let vec: Vec<AtomicU32> = (0..VA_BUCKETS).map(|_| AtomicU32::new(0)).collect();
        let counts: Box<[AtomicU32; VA_BUCKETS]> = vec.into_boxed_slice().try_into().expect("VA_BUCKETS length");
        Arc::new(Self { counts })
    }

    #[inline]
    fn idx(va: u64) -> usize {
        ((va >> VA_BUCKET_SHIFT) as usize) & (VA_BUCKETS - 1)
    }

    #[inline]
    fn inc(&self, va: u64) {
        self.counts[Self::idx(va)].fetch_add(1, Ordering::Release);
    }

    #[inline]
    fn dec(&self, va: u64) {
        self.counts[Self::idx(va)].fetch_sub(1, Ordering::Relaxed);
    }

    fn clear_all(&self) {
        for c in self.counts.iter() {
            c.store(0, Ordering::Release);
        }
    }

    /// Returns `true` if any tracked VA may lie inside `[lo, hi)`.
    /// False negatives are impossible; false positives are resolved cheaply via
    /// an `O(log N)` read-lock `BTreeMap::range` lookup.
    #[inline]
    fn any_in(&self, lo: u64, hi: u64) -> bool {
        if lo >= hi {
            return false;
        }
        let first = lo >> VA_BUCKET_SHIFT;
        let last = (hi - 1) >> VA_BUCKET_SHIFT;
        if last - first >= VA_BUCKETS as u64 {
            return true;
        }
        for b in first..=last {
            if self.counts[(b as usize) & (VA_BUCKETS - 1)].load(Ordering::Acquire) != 0 {
                return true;
            }
        }
        false
    }
}

/// `BTreeMap<K, V>` whose inserts/removals maintain an external [`VaBuckets`]
/// refcount table automatically so range-invalidation fast-reject can never drift.
struct TrackedBTree<K, V> {
    map: BTreeMap<K, V>,
    buckets: Arc<VaBuckets>,
}

impl<K: Ord + HasVa, V> TrackedBTree<K, V> {
    fn new(buckets: Arc<VaBuckets>) -> Self {
        Self { map: BTreeMap::new(), buckets }
    }

    fn insert(&mut self, key: K, val: V) -> Option<V> {
        let va = key.va();
        let old = self.map.insert(key, val);
        if old.is_none() {
            self.buckets.inc(va);
        }
        old
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        let old = self.map.remove(key);
        if old.is_some() {
            self.buckets.dec(key.va());
        }
        old
    }

    fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.map.get_mut(key)
    }

    fn clear(&mut self) {
        let was_empty = self.map.is_empty();
        self.map.clear();
        if !was_empty {
            self.buckets.clear_all();
        }
    }

    fn retain<F: FnMut(&K, &mut V) -> bool>(&mut self, mut keep: F) {
        let buckets = &self.buckets;
        self.map.retain(|k, v| {
            let ok = keep(k, v);
            if !ok {
                buckets.dec(k.va());
            }
            ok
        });
    }

    fn has_in_bounds<R: RangeBounds<K>>(&self, range: R) -> bool {
        self.map.range(range).next().is_some()
    }

    fn remove_bounds<R: RangeBounds<K>>(&mut self, range: R) -> Vec<(K, V)>
    where
        K: Copy,
    {
        let keys: Vec<K> = self.map.range(range).map(|(&k, _)| k).collect();
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            if let Some(v) = self.map.remove(&k) {
                self.buckets.dec(k.va());
                out.push((k, v));
            }
        }
        out
    }
}

impl<K, V> Deref for TrackedBTree<K, V> {
    type Target = BTreeMap<K, V>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

/// Pieces of card memory for the structure builds' scratch, instances and
/// sanitised copies, by size (powers of two from [`LEASE_MIN`]). A piece
/// taken is the taker's alone until it is given back, which happens when the
/// list that used it is reset after its last execution ([`HostList::hold`]):
/// two lists, or two executions in flight, never share one. Before, one
/// scratch buffer and one instance buffer served every list.
struct LeasePool<T> {
    free: Vec<(u64, T)>,
    free_bytes: u64,
}

impl<T> LeasePool<T> {
    const fn new() -> Self {
        Self { free: Vec::new(), free_bytes: 0 }
    }

    /// The size of the piece that holds `bytes`.
    fn bucket(bytes: u64) -> u64 {
        bytes.max(LEASE_MIN).next_power_of_two()
    }

    /// A free piece of size `bucket`, if one was given back.
    fn take(&mut self, bucket: u64) -> Option<T> {
        let i = self.free.iter().rposition(|(b, _)| *b == bucket)?;
        let (b, piece) = self.free.swap_remove(i);
        self.free_bytes -= b;
        Some(piece)
    }

    /// `piece` (of size `bucket`) given back; returned when the spare
    /// pieces are at their most, to be let go.
    fn give(&mut self, bucket: u64, piece: T) -> Option<T> {
        self.give_capped(bucket, piece, LEASE_SPARE)
    }

    /// Like [`Self::give`], with an explicit spare-byte cap.
    fn give_capped(&mut self, bucket: u64, piece: T, max_spare: u64) -> Option<T> {
        if self.free_bytes + bucket > max_spare {
            return Some(piece);
        }
        self.free_bytes += bucket;
        self.free.push((bucket, piece));
        None
    }

    /// Drains all idle pooled pieces (for VRAM-pressure trimming).
    fn drain_all(&mut self) -> Vec<T> {
        self.free_bytes = 0;
        self.free.drain(..).map(|(_, p)| p).collect()
    }
}

/// Persistently mapped `UPLOAD` slab for sub-allocating cached decoded meshlet
/// index buffers without a 64 KiB+ `CreateCommittedResource` per geometry.
struct UploadSlab {
    id: u64,
    buffer: ID3D12Resource,
    gpu_va: u64,
    ptr: *mut u8,
    size: u64,
}

// SAFETY: `ID3D12Resource` is free-threaded; sub-ranges are written once
// exclusively under `UploadSlabPool` lock, then read-only on GPU.
unsafe impl Send for UploadSlab {}
// SAFETY: as above.
unsafe impl Sync for UploadSlab {}

impl Drop for UploadSlab {
    fn drop(&mut self) {
        retire_resource(self.buffer.clone());
    }
}

#[derive(Default)]
struct UploadSlabPool {
    cur: Option<Arc<UploadSlab>>,
    used: u64,
    next_id: u64,
}

impl UploadSlabPool {
    fn new_slab(device: &ID3D12Device, id: u64, size: u64) -> Option<Arc<UploadSlab>> {
        let width = size.max(256).next_multiple_of(256);
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: plain committed UPLOAD buffer + persistent Map.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_UPLOAD,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: width,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut res,
                )
                .ok()?;
            let buffer = res?;
            crate::host::name(&buffer, || format!("hwrt upload slab {width:#x}"));
            let mut ptr = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut ptr)).ok()?;
            let gpu_va = buffer.GetGPUVirtualAddress();
            Some(Arc::new(UploadSlab {
                id,
                buffer,
                gpu_va,
                ptr: ptr.cast::<u8>(),
                size: width,
            }))
        }
    }

    fn alloc(&mut self, device: &ID3D12Device, bytes: &[u8]) -> Option<(Arc<UploadSlab>, u64, bool)> {
        let need = (bytes.len() as u64).max(16).next_multiple_of(16);
        if need > UPLOAD_SLAB_BYTES {
            self.next_id = self.next_id.wrapping_add(1);
            let slab = Self::new_slab(device, self.next_id, need)?;
            // SAFETY: freshly mapped slab of at least `bytes.len()` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), slab.ptr, bytes.len());
            }
            let va = slab.gpu_va;
            return Some((slab, va, true));
        }
        let fits = self.cur.as_ref().is_some_and(|s| self.used + need <= s.size);
        let mut allocated_new = false;
        if !fits {
            self.next_id = self.next_id.wrapping_add(1);
            self.cur = Some(Self::new_slab(device, self.next_id, UPLOAD_SLAB_BYTES)?);
            self.used = 0;
            allocated_new = true;
        }
        let slab = self.cur.as_ref()?.clone();
        let off = self.used;
        self.used += need;
        // SAFETY: exclusive bump sub-range `[off, off + bytes.len())` within mapped slab.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), slab.ptr.add(off as usize), bytes.len());
        }
        let va = slab.gpu_va + off;
        Some((slab, va, allocated_new))
    }

    fn drop_current_if_unreferenced(&mut self) -> Option<Arc<UploadSlab>> {
        if self.cur.as_ref().is_some_and(|s| Arc::strong_count(s) == 1) {
            self.used = 0;
            self.cur.take()
        } else {
            None
        }
    }
}

/// Selects whole oldest `UploadSlab` IDs to evict when the distinct slabs
/// pinned by `decoded_ibs` exceed `max_bytes` or `total_entries > max_entries`.
/// Evicting whole slabs guarantees zero single-survivor slab fragmentation.
fn choose_victim_slabs(
    slabs: &[(u64, u64, usize)],
    max_bytes: u64,
    target_bytes: u64,
    total_entries: usize,
    max_entries: usize,
) -> std::collections::HashSet<u64> {
    let mut rem_bytes: u64 = slabs.iter().map(|&(_, b, _)| b).sum();
    let mut rem_entries = total_entries;
    if rem_bytes <= max_bytes && rem_entries <= max_entries {
        return std::collections::HashSet::new();
    }
    let mut ordered: Vec<(u64, u64, usize)> = slabs.to_vec();
    ordered.sort_unstable_by_key(|&(id, _, _)| id);
    let target_entries = (max_entries * 3) / 4;
    let mut victims = std::collections::HashSet::new();
    for (id, bytes, count) in ordered {
        if rem_bytes <= target_bytes && rem_entries <= target_entries {
            break;
        }
        victims.insert(id);
        rem_bytes = rem_bytes.saturating_sub(bytes);
        rem_entries = rem_entries.saturating_sub(count);
    }
    victims
}

/// Computes the buffer bucket size for a BLAS:
/// - Powers of two from `4 KiB..=256 KiB` (preserving the title's `live_as`
///   budget capacity across ~5,000 small city BLASes without starving the scene).
/// - Half-step buckets above `256 KiB` (`384K, 512K, 768K, 1M, 1.5M, 2M...`)
///   to cut internal fragmentation on large BLASes while keeping `blas_pool`
///   reuse high.
fn blas_bucket_size(need: u64) -> u64 {
    let need = need.max(4096);
    let p = need.next_power_of_two();
    if p <= (256 << 10) {
        return p;
    }
    let mid = (p >> 1) + (p >> 2);
    if need <= mid { mid } else { p }
}

/// Shared ownership of a BLAS's GPU buffer and budget ledger entry across
/// [`HostAs`] (`as_map`) and [`Shown`] (`shown` + every TLAS's [`BlasRefs`]).
/// The buffer is retired for recycling into `blas_pool` ONLY when the very last
/// owner drops it, preventing a buffer still live in a TLAS or command list
/// from ever being recycled and overwritten.
struct BlasSlot {
    buffer: Option<ID3D12Resource>,
    bucket: u64,
    memory: Arc<BlasMemory>,
    /// Set once the initial build command list for this BLAS has actually
    /// submitted (inside `show()`). `RefitPlan` requires `built == true` so a
    /// parallel thin list can never issue `PERFORM_UPDATE` against a freshly
    /// allocated or `blas_pool`-recycled buffer whose initial build has not yet
    /// been submitted to the GPU.
    built: AtomicBool,
    /// Set when this BLAS is evicted, freed, or replaced so a still-deferred
    /// `show()` on an unsubmitted thin list cannot resurrect it in
    /// `HwRtManager::shown`.
    revoked: AtomicBool,
}

// SAFETY: D3D12 resources and `Arc<BlasMemory>` are free-threaded.
unsafe impl Send for BlasSlot {}
// SAFETY: as above.
unsafe impl Sync for BlasSlot {}

impl BlasSlot {
    #[inline]
    fn mark_built(&self) {
        self.built.store(true, Ordering::Release);
    }

    #[inline]
    fn is_built(&self) -> bool {
        self.built.load(Ordering::Acquire)
    }

    #[inline]
    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }

    #[inline]
    fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
}

impl Drop for BlasSlot {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            retire(BlasRecycle {
                buffer: Some(buffer),
                bucket: self.bucket,
                _memory: self.memory.clone(),
            });
        }
    }
}

/// Retired BLAS `DEFAULT` buffer: returned to `blas_pool` ONLY when dropped
/// inside `retire(...)` after all GPU fences referencing it have completed AND
/// no other live COM holder (`references(&buffer) == 1`) remains.
struct BlasRecycle {
    buffer: Option<ID3D12Resource>,
    bucket: u64,
    _memory: Arc<BlasMemory>,
}

// SAFETY: D3D12 resources are free-threaded; recycled only past GPU fences.
unsafe impl Send for BlasRecycle {}

impl Drop for BlasRecycle {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take()
            && crate::host::references(&buffer) == 1
            && let Some(mgr) = manager()
        {
            let over = mgr
                .blas_pool
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .give_capped(self.bucket, buffer, BLAS_POOL_SPARE);
            if let Some(over) = over {
                // `BlasRecycle::drop` runs only after all GPU fences referencing
                // this buffer have completed and `references == 1`, and any
                // evicted pooled buffer was already fence-clear: drop directly
                // instead of holding dead VRAM behind a second retirement fence.
                drop(over);
            }
        }
    }
}

/// Exact DXR 1.1 `GetRaytracingAccelerationStructurePrebuildInfo` cache key
/// (depends only on build flags and geometry counts/formats/flags, never VAs).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PrebuildGeom {
    Triangles {
        flags: i32,
        has_transform: bool,
        index_format: i32,
        vertex_format: i32,
        index_count: u32,
        vertex_count: u32,
    },
    Aabbs {
        flags: i32,
        count: u64,
    },
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum PrebuildKey {
    Tlas { flags: i32, num_descs: u32 },
    BlasSingle { flags: i32, geom: PrebuildGeom },
    BlasMulti { flags: i32, geoms: Vec<PrebuildGeom> },
}

fn prebuild_geom_of(g: &D3D12_RAYTRACING_GEOMETRY_DESC) -> PrebuildGeom {
    if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
        // SAFETY: `Type == TRIANGLES`.
        let tri = unsafe { &g.Anonymous.Triangles };
        PrebuildGeom::Triangles {
            flags: g.Flags.0,
            has_transform: tri.Transform3x4 != 0,
            index_format: tri.IndexFormat.0,
            vertex_format: tri.VertexFormat.0,
            index_count: tri.IndexCount,
            vertex_count: tri.VertexCount,
        }
    } else {
        // SAFETY: `Type == PROCEDURAL_PRIMITIVE_AABBS`.
        let aabb = unsafe { &g.Anonymous.AABBs };
        PrebuildGeom::Aabbs {
            flags: g.Flags.0,
            count: aabb.AABBCount,
        }
    }
}

fn prebuild_blas_key(flags: i32, geoms: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> PrebuildKey {
    if geoms.len() == 1 {
        PrebuildKey::BlasSingle {
            flags,
            geom: prebuild_geom_of(&geoms[0]),
        }
    } else {
        PrebuildKey::BlasMulti {
            flags,
            geoms: geoms.iter().map(prebuild_geom_of).collect(),
        }
    }
}

/// A piece of [`LeasePool`] that a list holds until it is reset.
struct Lease {
    buffer: Option<ID3D12Resource>,
    bucket: u64,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Lease {}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(buffer) = self.buffer.take() else { return };
        let over = match manager() {
            Some(mgr) => mgr.leases.lock().unwrap_or_else(|e| e.into_inner()).give(self.bucket, buffer),
            None => Some(buffer),
        };
        if let Some(buffer) = over {
            retire_resource(buffer);
        }
    }
}

/// The BLAS buffers a TLAS may name (those of the remap table it was built
/// from): kept with it until it is built again or let go, then retired, so
/// that a BLAS built anew elsewhere or evicted is never freed under a TLAS
/// still used.
/// Sample TLAS BLAS-usage feedback every Nth frame (`BLAS_KEEP_FRAMES = 120`,
/// so every 8th frame still delivers 15 full samples per LRU keep window while
/// eliminating 87.5% of `used_buf` leases, readback copies, and CPU scans).
const FEEDBACK_FRAME_STRIDE: u64 = 8;

#[derive(Default)]
struct BlasRefs {
    #[allow(dead_code)]
    held: Vec<Arc<Shown>>,
    /// Total slot count of the remap table.
    cap: usize,
    /// Populated `(slot_index, console_blas_va)` pairs in ascending slot
    /// order so [`Feedback`] scans only non-empty slots.
    active_slots: Vec<(u32, u64)>,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for BlasRefs {}
// SAFETY: as above.
unsafe impl Sync for BlasRefs {}

// ---------------------------------------------------------------------------
// BLAS memory budget, least recently used out (#3706)
// ---------------------------------------------------------------------------

// #3706: BLASes went only when the title freed their memory. RTX 4090: AS
// memory 370 MB at 3 min, 1,583 MB at 20 min (10.2k BLAS live); RTX 5070 Ti
// 16 GB: the card's memory grew 1.1-1.2 GB per 3 min, past the budget within
// 4 min, then a device loss. Past a budget, the BLASes no TLAS instance named
// for longest go; one named again is built again from the title's last
// request (through the per-frame budget, its instances masked meanwhile).
// Which BLASes the instances name is known only on the card: the remap marks
// the table slots it finds ([`REMAP_HLSL`], `g_used`), copied back and read
// once the list is reset after its last execution ([`Feedback`]). Nothing is
// freed under a TLAS still in flight.

/// The BLAS budget: this share (percent) of the card's local budget (DXGI)...
const BLAS_BUDGET_SHARE: u64 = 10;
/// ...at most...
const BLAS_BUDGET_MOST: u64 = 1536 << 20;
/// ...and at least (before the budget is known too).
const BLAS_BUDGET_LEAST: u64 = 256 << 20;
/// Past the budget, BLASes go until live is this share (percent) of it.
const BLAS_EVICT_DOWN_TO: u64 = 90;
/// A BLAS named by an instance (or asked for by the title) in the last this
/// many frames whose TLASes all came back stays. (240 frames = ~8 s at 30 fps
/// and ~2 s at 115 fps in pause menus, avoiding spurious eviction on pause.)
const BLAS_KEEP_FRAMES: u64 = 240;
/// BLASes evicted per frame, at most.
const BLAS_EVICT_PER_FRAME: usize = 512;
/// A TLAS whose marks have not come back after this many frames (a list
/// never reset) no longer holds the judgement back.
const FEEDBACK_LOST_FRAMES: u64 = 600;
/// Frames between two looks at the card's budget.
const BUDGET_LOOK_FRAMES: u64 = 60;

/// The BLAS budget for a card's local budget of `local` bytes (0: unknown).
fn blas_budget(local: u64) -> u64 {
    (local / 100 * BLAS_BUDGET_SHARE).clamp(BLAS_BUDGET_LEAST, BLAS_BUDGET_MOST)
}

/// BLAS memory since the start: made, and let go after the last fence that
/// could see it (all, and of those evicted).
#[derive(Default)]
struct Ledger {
    alive: AtomicU64,
    freed: AtomicU64,
    freed_evicted: AtomicU64,
}

static LEDGER: Ledger = Ledger {
    alive: AtomicU64::new(0),
    freed: AtomicU64::new(0),
    freed_evicted: AtomicU64::new(0),
};

/// The bytes of one BLAS, from its making until no holder is left: the
/// lookup table ([`HostAs`], retired past the fences at its drop) and every
/// TLAS or table in flight that may name it ([`BlasRefs`], retired likewise).
/// Counted freed at its drop, never before.
struct BlasMemory {
    bytes: u64,
    evicted: std::sync::atomic::AtomicBool,
    ledger: &'static Ledger,
}

impl BlasMemory {
    fn new(bytes: u64, ledger: &'static Ledger) -> Self {
        ledger.alive.fetch_add(bytes, Ordering::Relaxed);
        BlasMemory { bytes, evicted: std::sync::atomic::AtomicBool::new(false), ledger }
    }
}

impl Drop for BlasMemory {
    fn drop(&mut self) {
        self.ledger.alive.fetch_sub(self.bytes, Ordering::Relaxed);
        self.ledger.freed.fetch_add(self.bytes, Ordering::Relaxed);
        if self.evicted.load(Ordering::Relaxed) {
            self.ledger.freed_evicted.fetch_add(self.bytes, Ordering::Relaxed);
        }
    }
}

/// A BLAS of the lookup table as the eviction sees it: its console keys
/// (copies share one structure) and bytes.
struct LiveBlas {
    keys: Vec<u64>,
    bytes: u64,
}

/// When each BLAS was last named or asked for, the title's last request for
/// each (what it is built again from), and those evicted.
struct BlasLru {
    keep: u64,
    last: TrackedBTree<u64, u64>,
    recipes: TrackedBTree<u64, OwnedBuild>,
    evicted: TrackedBTree<u64, OwnedBuild>,
    /// TLAS builds whose marks have not come back: stamp, frame.
    in_flight: BTreeMap<u32, u64>,
    stamp: u32,
    /// Evicted BLASes an instance named: to build again.
    wanted: Vec<u64>,
    /// Queued to be built again; counted when given.
    rebuilding: BTreeSet<u64>,
}

impl BlasLru {
    #[cfg(test)]
    fn new(keep: u64) -> Self {
        Self::with_buckets(keep, VaBuckets::new())
    }

    fn with_buckets(keep: u64, buckets: Arc<VaBuckets>) -> Self {
        BlasLru {
            keep,
            last: TrackedBTree::new(buckets.clone()),
            recipes: TrackedBTree::new(buckets.clone()),
            evicted: TrackedBTree::new(buckets),
            in_flight: BTreeMap::new(),
            stamp: 0,
            wanted: Vec::new(),
            rebuilding: BTreeSet::new(),
        }
    }

    /// The title asked for `b` at `frame`: in use, and its request is what
    /// it is built again from (a full build: no update, no postbuild).
    fn asked(&mut self, b: &OwnedBuild, frame: u64) {
        let key = b.dest_va;
        self.last.insert(key, frame);
        self.evicted.remove(&key);
        let recipe_flags =
            b.flags & !(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32);
        if let Some(existing) = self.recipes.get(&key)
            && existing.is_tlas == b.is_tlas
            && existing.is_rehydrate == b.is_rehydrate
            && existing.flags == recipe_flags
            && existing.num_descs == b.num_descs
            && existing.instance_descs_va == b.instance_descs_va
            && geometries_equivalent(&existing.geometries, &b.geometries)
        {
            return;
        }
        self.recipes.insert(
            key,
            OwnedBuild {
                dest_va: b.dest_va,
                source_va: 0,
                is_tlas: b.is_tlas,
                is_rehydrate: b.is_rehydrate,
                flags: recipe_flags,
                num_descs: b.num_descs,
                instance_descs_va: b.instance_descs_va,
                geometries: b.geometries.clone(),
                postbuild: Vec::new(),
                deferred: false,
            },
        );
    }

    /// Records a BLAS request received while live RT is paused: stores its
    /// full-build recipe directly in `evicted` so the first TLAS feedback pass
    /// after resuming RT rebuilds it on demand if any live instance names it.
    fn record_paused(&mut self, b: &OwnedBuild, frame: u64) {
        let key = b.dest_va;
        self.last.insert(key, frame);
        self.recipes.remove(&key);
        self.rebuilding.remove(&key);
        self.wanted.retain(|&k| k != key);
        let mut recipe = b.clone();
        recipe.flags &= !(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32);
        recipe.source_va = 0;
        recipe.postbuild = Vec::new();
        self.evicted.insert(key, recipe);
    }

    /// `dest` is a copy of `src` at `frame` received while live RT is paused
    /// and `src` was not yet built in `as_map`: propagate its evicted recipe
    /// so resuming RT can build `dest` on demand.
    fn copied_paused(&mut self, dest: u64, src: u64, frame: u64) {
        let recipe = self.recipes.get(&src).or_else(|| self.evicted.get(&src)).cloned();
        self.recipes.remove(&dest);
        self.rebuilding.remove(&dest);
        self.wanted.retain(|&k| k != dest);
        match recipe {
            Some(mut r) => {
                r.dest_va = dest;
                self.evicted.insert(dest, r);
            }
            None => {
                self.evicted.remove(&dest);
            }
        }
        self.last.insert(dest, frame);
    }

    /// `dest` is a copy of `src` at `frame`.
    fn copied(&mut self, dest: u64, src: u64, frame: u64) {
        let recipe = self.recipes.get(&src).or_else(|| self.evicted.get(&src)).cloned();
        self.evicted.remove(&dest);
        match recipe {
            Some(mut r) => {
                r.dest_va = dest;
                self.recipes.insert(dest, r);
            }
            None => {
                self.recipes.remove(&dest);
            }
        }
        self.last.insert(dest, frame);
    }

    /// Forgets a single BLAS key in O(1) when `RtBvhHeapFree` releases its
    /// guest VA inside `qword_148420808`. Returns whether `key` was removed
    /// from [`Self::evicted`].
    fn forget_single(&mut self, key: u64) -> bool {
        self.last.remove(&key);
        self.recipes.remove(&key);
        let evicted_removed = self.evicted.remove(&key).is_some();
        self.rebuilding.remove(&key);
        if !self.wanted.is_empty() {
            self.wanted.retain(|&k| k != key);
        }
        evicted_removed
    }

    /// Forgets the BLASes `gone` names (the title freed their memory).
    #[cfg(test)]
    fn forget(&mut self, gone: impl Fn(u64) -> bool) {
        self.last.retain(|&k, _| !gone(k));
        self.recipes.retain(|&k, _| !gone(k));
        self.evicted.retain(|&k, _| !gone(k));
        self.rebuilding.retain(|&k| !gone(k));
        self.wanted.retain(|&k| !gone(k));
    }

    /// `O(log N + K)` range invalidation when `[lo, hi)` is freed or unmapped.
    fn forget_range(&mut self, lo: u64, hi: u64) {
        if lo >= hi {
            return;
        }
        let range = lo..hi;
        let _ = self.last.remove_bounds(range.clone());
        let _ = self.recipes.remove_bounds(range.clone());
        let _ = self.evicted.remove_bounds(range.clone());
        if !self.rebuilding.is_empty() {
            let reb: Vec<u64> = self.rebuilding.range(range).copied().collect();
            for k in reb {
                self.rebuilding.remove(&k);
            }
        }
        if !self.wanted.is_empty() {
            self.wanted.retain(|&k| !(lo <= k && k < hi));
        }
    }

    /// A TLAS built at `frame` whose marks will come back: its stamp
    /// (never 0, never one in flight).
    fn submit(&mut self, frame: u64) -> u32 {
        loop {
            self.stamp = self.stamp.wrapping_add(1);
            if self.stamp != 0 && !self.in_flight.contains_key(&self.stamp) {
                break;
            }
        }
        self.in_flight.insert(self.stamp, frame);
        self.stamp
    }

    /// The marks of TLAS `stamp` came back: the instances named `used`.
    fn complete(&mut self, stamp: u32, used: impl IntoIterator<Item = u64>) {
        let Some(frame) = self.in_flight.remove(&stamp) else { return };
        for key in used {
            if key == 0 {
                continue;
            }
            if let Some(last) = self.last.get_mut(&key) {
                *last = (*last).max(frame);
            } else {
                self.last.insert(key, frame);
            }
            if self.evicted.contains_key(&key) && !self.rebuilding.contains(&key) && !self.wanted.contains(&key) {
                self.wanted.push(key);
            }
        }
    }

    /// The newest frame up to which every TLAS's marks are known: nothing
    /// is judged on a frame whose TLASes are still in flight.
    fn horizon(&mut self, now: u64) -> u64 {
        self.in_flight.retain(|_, &mut f| f.saturating_add(FEEDBACK_LOST_FRAMES) > now);
        self.in_flight.values().copied().min().map_or(now, |f| f.min(now))
    }

    /// The BLASes of `live` to evict to free `excess` bytes, least recently
    /// used first: only those with a recipe, not `skip`ped, and named by no
    /// TLAS for [`Self::keep`] frames before the horizon.
    fn victims(&mut self, now: u64, live: &[LiveBlas], excess: u64, most: usize, skip: impl Fn(u64) -> bool) -> Vec<usize> {
        let horizon = self.horizon(now);
        let mut old: Vec<(u64, usize)> = live
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.keys.is_empty())
            .filter(|(_, b)| b.keys.iter().all(|k| self.recipes.contains_key(k) && !skip(*k)))
            .filter_map(|(i, b)| {
                let last = b.keys.iter().map(|k| self.last.get(k).copied().unwrap_or(0)).max().unwrap_or(0);
                (last.saturating_add(self.keep) <= horizon).then_some((last, i))
            })
            .collect();
        old.sort_unstable();
        let mut out = Vec::new();
        let mut freed = 0u64;
        for (_, i) in old {
            if freed >= excess || out.len() >= most {
                break;
            }
            freed = freed.saturating_add(live[i].bytes);
            out.push(i);
        }
        out
    }

    /// `key` was evicted: kept to be built again when named.
    fn evict(&mut self, key: u64) {
        if let Some(recipe) = self.recipes.remove(&key) {
            self.evicted.insert(key, recipe);
        }
    }

    /// The evicted BLASes named since, with what to build them from.
    fn take_wanted(&mut self) -> Vec<(u64, OwnedBuild)> {
        let wanted = std::mem::take(&mut self.wanted);
        let mut out = Vec::with_capacity(wanted.len());
        for key in wanted {
            if let Some(recipe) = self.evicted.remove(&key) {
                self.rebuilding.insert(key);
                self.recipes.insert(key, recipe.clone());
                out.push((key, recipe));
            }
        }
        out
    }
}

/// The eviction, since the start: 0 BLASes evicted, 1 their bytes, 2 built
/// again after eviction, 3 named again after eviction, 4 the budget (bytes),
/// 5 TLAS marks read, 6 lost (a list dropped unread).
static LRU: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// The card's marks of the BLASes a TLAS's instances named
/// ([`REMAP_HLSL`]'s `g_used`, a `u32` per table slot equal to `stamp`
/// where found), copied into `readback`. Held by the list
/// ([`HostList::hold`]): read when it is reset after its last execution.
struct Feedback {
    stamp: u32,
    cap: u32,
    readback: Option<ID3D12Resource>,
    bucket: u64,
    /// The table the list was given at submission ([`BlasRefs::slots`]).
    table: Arc<Mutex<Option<Arc<BlasRefs>>>>,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Feedback {}

/// The slots of `marks` equal to `stamp`, as the keys `slots` names.
#[cfg(test)]
fn marked(marks: &[u32], stamp: u32, slots: &[u64]) -> Vec<u64> {
    marks
        .iter()
        .zip(slots)
        .filter(|&(&m, &k)| m == stamp && k != 0)
        .map(|(_, &k)| k)
        .collect()
}

/// Fast path for [`Feedback`]: checks only populated `(slot, console_va)`
/// pairs instead of walking every empty hash-table slot.
fn marked_active(marks: &[u32], stamp: u32, active: &[(u32, u64)]) -> Vec<u64> {
    let mut out = Vec::new();
    for &(slot, key) in active {
        if marks.get(slot as usize).copied() == Some(stamp) {
            out.push(key);
        }
    }
    out
}

impl Drop for Feedback {
    fn drop(&mut self) {
        let Some(mgr) = manager() else { return };
        let table = self.table.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut used = Vec::new();
        if let (Some(rb), Some(table)) = (&self.readback, &table) {
            let n = (self.cap as usize).min(table.cap);
            let mut ptr = std::ptr::null_mut();
            let range = D3D12_RANGE { Begin: 0, End: n * 4 };
            // SAFETY: a readback buffer of at least `cap` words, the list
            // that copied into it reset after its last execution.
            if unsafe { rb.Map(0, Some(&range), Some(&mut ptr)) }.is_ok() && !ptr.is_null() {
                // SAFETY: mapped above, `n` words.
                let marks = unsafe { std::slice::from_raw_parts(ptr.cast::<u32>(), n) };
                used = marked_active(marks, self.stamp, &table.active_slots);
                // SAFETY: mapped above; nothing written.
                unsafe { rb.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
                LRU[5].fetch_add(1, Ordering::Relaxed);
            }
        } else {
            LRU[6].fetch_add(1, Ordering::Relaxed);
        }
        mgr.lru.lock().unwrap_or_else(|e| e.into_inner()).complete(self.stamp, used);
        drop(table);
        if let Some(rb) = self.readback.take()
            && let Some(over) = mgr.readbacks.lock().unwrap_or_else(|e| e.into_inner()).give(self.bucket, rb)
        {
            retire_resource(over);
        }
    }
}

/// The sanitised copies of one BLAS batch: pieces of [`LeasePool`] filled in
/// turn, 16-byte aligned.
#[derive(Default)]
struct Work {
    /// The piece being filled: its buffer, GPU address and size.
    piece: Option<(ID3D12Resource, u64, u64)>,
    used: u64,
    /// The pieces written since the last flush: made readable by the builds
    /// (`NON_PIXEL_SHADER_RESOURCE`) before them, unordered access again
    /// after.
    touched: Vec<ID3D12Resource>,
    /// Currently bound `SANITIZE_HLSL` pipeline on this list (`0` = none,
    /// `1` = `clamp_ib`, `2` = `copy_vb`), avoiding redundant root-signature
    /// and PSO binds across consecutive sanitize dispatches in one BLAS batch.
    sanitize_pso: u8,
    /// Whether a pre-sanitize barrier has already synchronized prior compute
    /// UAV/copy writes to title VB/IB shadow buffers before `SANITIZE_HLSL`
    /// reads them in this batch.
    pre_synced: bool,
}

// ---------------------------------------------------------------------------
// Per-frame budget of BLAS work (#3706)
// ---------------------------------------------------------------------------

// #3706 (RTX 5070 Ti, 235 s): hitches of 0.46-3.7 s walking into newly
// streamed areas, with 14,763 builds and 2,319 rehydrates (11.3 s of CPU
// preparation); a 4070 Ti SUPER lost the device within 120 s. Thousands of
// builds in one submission can pass Windows' 2 s TDR. What a frame gives the
// card is bounded; the rest waits, in order of first request, for the next
// frames, and instances naming a structure that waits are masked (0) in the
// TLAS meanwhile.

/// Builds and rehydrates given per frame, at most. At least one is always
/// given, whatever its size, so nothing waits for ever.
const BUILDS_PER_FRAME: u32 = 256;
/// Bytes of their inputs (indices, vertices, boxes) per frame, at most.
const BUILD_BYTES_PER_FRAME: u64 = 64 << 20;
/// Refits per frame, at most: cheap each, but thousands still add up.
const REFITS_PER_FRAME: u32 = 2048;
/// One chunk of BLAS work (its own DRED marker): builds and input bytes.
const CHUNK_BUILDS: usize = 64;
const CHUNK_BYTES: u64 = 16 << 20;

/// What a BLAS request costs: builds and rehydrates share one budget.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BlasJob {
    Build,
    Rehydrate,
    Refit,
}

/// Whether a job the per-frame caps put off is built into a buffer of its
/// own when its frame comes (`VICTORY_HWRT_DEFER_FRESH=1`; off by default).
/// Top levels built meanwhile name the structure there as it was, and D3D12
/// wants a top level built again after a bottom level it names is built over;
/// built over in place, an RX 9070 XT's device hung inside lifted queries.
fn defer_fresh() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_HWRT_DEFER_FRESH").is_some_and(|v| v == "1");
        if on {
            tracing::info!("hwrt: deferred BLAS jobs build into fresh buffers (VICTORY_HWRT_DEFER_FRESH=1)");
        }
        on
    })
}

#[derive(Clone, Copy, Debug)]
struct Caps {
    builds: u32,
    bytes: u64,
    refits: u32,
}

const CAPS: Caps = Caps { builds: BUILDS_PER_FRAME, bytes: BUILD_BYTES_PER_FRAME, refits: REFITS_PER_FRAME };

/// What the current frame has given so far.
#[derive(Debug)]
struct Budget {
    caps: Caps,
    frame: u64,
    builds: u32,
    bytes: u64,
    refits: u32,
    deferred: u32,
}

impl Budget {
    fn new(caps: Caps) -> Self {
        Budget { caps, frame: u64::MAX, builds: 0, bytes: 0, refits: 0, deferred: 0 }
    }

    /// At `frame`: a new one starts afresh. The builds and deferrals of the
    /// frame that ended.
    fn roll(&mut self, frame: u64) -> Option<(u32, u32)> {
        if frame == self.frame {
            return None;
        }
        let ended = (self.frame != u64::MAX).then_some((self.builds, self.deferred));
        *self = Budget { frame, ..Budget::new(self.caps) };
        ended
    }

    /// Whether `job` of `bytes` of inputs fits, counted if so.
    fn admit(&mut self, job: BlasJob, bytes: u64) -> bool {
        let fits = match job {
            BlasJob::Refit => self.refits < self.caps.refits,
            _ => {
                self.builds == 0
                    || (self.builds < self.caps.builds && self.bytes.saturating_add(bytes) <= self.caps.bytes)
            }
        };
        if fits {
            self.force(job, bytes);
        }
        fits
    }

    /// Counted whether it fits or not.
    fn force(&mut self, job: BlasJob, bytes: u64) {
        if job == BlasJob::Refit {
            self.refits += 1;
        } else {
            self.builds += 1;
            self.bytes = self.bytes.saturating_add(bytes);
        }
    }
}

struct Waiting<T> {
    item: T,
    job: BlasJob,
    bytes: u64,
}

/// Requests waiting for a later frame, by destination, in order of first
/// request.
struct Backlog<T> {
    order: std::collections::VecDeque<u64>,
    items: TrackedBTree<u64, Waiting<T>>,
}

impl<T> Backlog<T> {
    #[cfg(test)]
    fn new() -> Self {
        Self::with_buckets(VaBuckets::new())
    }

    fn with_buckets(buckets: Arc<VaBuckets>) -> Self {
        Backlog { order: std::collections::VecDeque::new(), items: TrackedBTree::new(buckets) }
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn contains(&self, key: u64) -> bool {
        self.items.contains_key(&key)
    }

    fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        self.order.iter().copied()
    }

    /// `item` waits; a newer request for the same destination replaces what
    /// waits there, at its first place. Whether it is new.
    fn push(&mut self, key: u64, item: T, job: BlasJob, bytes: u64) -> bool {
        if let Some(w) = self.items.get_mut(&key) {
            *w = Waiting { item, job, bytes };
            return false;
        }
        self.order.push_back(key);
        self.items.insert(key, Waiting { item, job, bytes });
        true
    }

    fn remove(&mut self, key: u64) -> Option<(T, BlasJob, u64)> {
        let w = self.items.remove(&key)?;
        self.order.retain(|&k| k != key);
        Some((w.item, w.job, w.bytes))
    }

    /// Those that `budget` admits, oldest first. Builds (with rehydrates) and
    /// refits each stop at their first refused: none passes one older.
    fn take(&mut self, budget: &mut Budget) -> Vec<(u64, T, BlasJob)> {
        let mut out = Vec::new();
        let (mut builds_stopped, mut refits_stopped) = (false, false);
        let mut kept = std::collections::VecDeque::with_capacity(self.order.len());
        while let Some(key) = self.order.pop_front() {
            if builds_stopped && refits_stopped {
                kept.push_back(key);
                continue;
            }
            let (job, bytes) = match self.items.get(&key) {
                Some(w) => (w.job, w.bytes),
                None => continue,
            };
            let stopped = if job == BlasJob::Refit { &mut refits_stopped } else { &mut builds_stopped };
            if !*stopped && budget.admit(job, bytes) {
                if let Some(w) = self.items.remove(&key) {
                    out.push((key, w.item, job));
                }
            } else {
                *stopped = true;
                kept.push_back(key);
            }
        }
        self.order = kept;
        out
    }

    /// Keeps those whose destination `keep` says; how many went.
    #[cfg(test)]
    fn retain(&mut self, keep: impl Fn(u64) -> bool) -> usize {
        let before = self.items.len();
        self.items.retain(|&k, _| keep(k));
        let items = &self.items;
        self.order.retain(|k| items.contains_key(k));
        before - self.items.len()
    }

    /// `O(log N + K)` range removal for `[lo, hi)`; returns how many went.
    fn remove_range(&mut self, lo: u64, hi: u64) -> usize {
        if lo >= hi || !self.items.has_in_bounds(lo..hi) {
            return 0;
        }
        let gone = self.items.remove_bounds(lo..hi);
        let removed = gone.len();
        if removed > 0 {
            let items = &self.items;
            self.order.retain(|k| items.contains_key(k));
        }
        removed
    }
}

/// `items` (their input bytes, in order) cut into chunks of at most `most`
/// and `most_bytes` (one alone may pass `most_bytes`).
fn chunks(bytes: &[u64], most: usize, most_bytes: u64) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut sum) = (0usize, 0u64);
    for (i, &b) in bytes.iter().enumerate() {
        if i > start && (i - start >= most || sum.saturating_add(b) > most_bytes) {
            out.push(start..i);
            start = i;
            sum = 0;
        }
        sum = sum.saturating_add(b);
    }
    if start < bytes.len() {
        out.push(start..bytes.len());
    }
    out
}

/// Bytes a BLAS request reads: its indices, vertices and boxes.
fn input_bytes(b: &OwnedBuild) -> u64 {
    b.geometries
        .iter()
        .map(|g| match *g {
            OwnedGeometry::Triangles { index_format, index_count, vertex_format, vertex_count, vertex_stride, .. } => {
                let index = match pc_index_format(index_format) {
                    DXGI_FORMAT_R16_UINT => 2,
                    _ => 4,
                };
                let stride = if vertex_format == TITLE_QUANT24_VFMT { 12 } else { (vertex_stride & 0x7FFF).max(12) };
                u64::from(index_count)
                    .saturating_mul(index)
                    .saturating_add(u64::from(vertex_count).saturating_mul(stride))
            }
            OwnedGeometry::Aabbs { count, stride, .. } => count.saturating_mul(stride.max(24)),
        })
        .fold(0u64, u64::saturating_add)
}

/// The waiting requests and the frame's budget.
struct BlasQueue {
    budget: Budget,
    waiting: Backlog<OwnedBuild>,
}

/// The budget, since the start: 0 builds deferred, 1 rehydrates deferred,
/// 2 refits deferred, 3 frames that began with requests waiting, 4 chunks,
/// 5 given past the budget (with postbuild info, or a copy's source); since
/// the last line: 6 the most builds and rehydrates a frame gave, 7 the most
/// a frame deferred, 8 the most waiting at once; 9 instances masked for a
/// BLAS not built yet at the last line (the card's count).
static BUDGET: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// The remap table ([`REMAP_HLSL`]) of `cap` (a power of two) slots: `live`
/// (console BLAS, host BLAS) by linear probing, those in `waiting` with host
/// address 0 (the shader masks their instances: a brief miss, never a stale
/// structure). The places in `live` of the BLASes the table names.
#[cfg(test)]
fn table_entries(cap: u32, live: &[(u64, u64)], waiting: &std::collections::HashSet<u64>) -> (Vec<[u64; 2]>, Vec<usize>) {
    let mut entries = vec![[0u64, 0u64]; cap as usize];
    let mask = (cap - 1) as usize;
    let limit = (cap as usize * 3) / 4;
    let mut inserted = 0usize;
    let mut named = Vec::new();
    let mut put = |entries: &mut Vec<[u64; 2]>, key: u64, host: u64| -> bool {
        if inserted >= limit {
            return false;
        }
        let mut slot = (hash_u64(key) as usize) & mask;
        for _ in 0..64 {
            if entries[slot][0] == 0 {
                entries[slot] = [key, host];
                inserted += 1;
                return true;
            }
            slot = (slot + 1) & mask;
        }
        false
    };
    for (i, &(key, host)) in live.iter().enumerate() {
        if key == 0 {
            continue;
        }
        if waiting.contains(&key) {
            put(&mut entries, key, 0);
        } else if put(&mut entries, key, host) {
            named.push(i);
        }
    }
    if !waiting.is_empty() {
        let known: std::collections::HashSet<u64> = live.iter().map(|&(k, _)| k).collect();
        for &key in waiting {
            if key != 0 && !known.contains(&key) {
                put(&mut entries, key, 0);
            }
        }
    }
    (entries, named)
}

/// What [`REMAP_HLSL`] finds for console BLAS `key` in `entries`.
#[cfg(test)]
#[derive(PartialEq, Eq, Debug)]
enum Remap {
    Host(u64),
    NotReady,
    Missing,
}

#[cfg(test)]
fn remap_lookup(entries: &[[u64; 2]], key: u64) -> Remap {
    let mask = entries.len() - 1;
    let slot = (hash_u64(key) as usize) & mask;
    for step in 0..64 {
        let e = entries[(slot + step) & mask];
        if e[0] == 0 {
            break;
        }
        if e[0] == key {
            return if e[1] != 0 { Remap::Host(e[1]) } else { Remap::NotReady };
        }
    }
    Remap::Missing
}

// ---------------------------------------------------------------------------
// GPU instance-VA remap compute shader (`console_blas_va -> host_blas_va`)
// ---------------------------------------------------------------------------

/// Remaps `D3D12_RAYTRACING_INSTANCE_DESC::AccelerationStructure` (+0x38)
/// from console BLAS GPU VA to host DXR BLAS GPU VA via a power-of-2 linear
/// probing hash table. Missing/zero BLASes get `InstanceMask = 0` and VA = 0
/// so hardware traversal cleanly skips them without page faulting.
const REMAP_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), SRV(t0), SRV(t1), UAV(u0), UAV(u1), UAV(u2)"

cbuffer Params : register(b0) {
    uint num_instances;
    uint table_mask;
    uint src_bias;
    // This build's mark (never 0) in `g_used`, a word per table slot.
    uint stamp;
};
ByteAddressBuffer g_src : register(t0);
ByteAddressBuffer g_table : register(t1);
RWByteAddressBuffer g_dst : register(u0);
RWByteAddressBuffer g_stats : register(u1);
RWByteAddressBuffer g_used : register(u2);

uint hash_u64(uint lo, uint hi) {
    uint h = lo ^ (hi * 0x9e3779b9u);
    h ^= h >> 16;
    h *= 0x85ebca6bu;
    h ^= h >> 13;
    h *= 0xc2b2ae35u;
    h ^= h >> 16;
    return h;
}

groupshared uint gs_matched;

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void remap(uint3 tid : SV_DispatchThreadID, uint gtid : SV_GroupIndex) {
    if (gtid == 0) {
        gs_matched = 0;
    }
    GroupMemoryBarrierWithGroupSync();

    uint idx = tid.x;
    if (idx < num_instances) {
        uint src_off = src_bias + idx * 64;
        uint dst_off = idx * 64;

        uint4 d0 = g_src.Load4(src_off + 0);
        uint4 d1 = g_src.Load4(src_off + 16);
        uint4 d2 = g_src.Load4(src_off + 32);
        uint4 d3 = g_src.Load4(src_off + 48);

        uint c_lo = d3.z;
        uint c_hi = d3.w;
        uint h_lo = 0;
        uint h_hi = 0;
        bool found = false;
        bool not_ready = false;

        if ((c_lo | c_hi) != 0) {
            uint slot = hash_u64(c_lo, c_hi) & table_mask;
            // Probe up to 64 slots (table load factor <= 0.5).
            [loop]
            for (uint step = 0; step < 64; ++step) {
                uint at = (slot + step) & table_mask;
                uint4 entry = g_table.Load4(at * 16);
                if ((entry.x | entry.y) == 0) {
                    break;
                }
                if (entry.x == c_lo && entry.y == c_hi) {
                    // Named by an instance (built, waiting or evicted): the
                    // LRU's mark, read back once the list has run (skipped when
                    // `stamp == 0` on non-sampled frames).
                    if (stamp != 0) {
                        g_used.Store(at * 4, stamp);
                    }
                    h_lo = entry.z;
                    h_hi = entry.w;
                    // Host address 0: its build waits for a later frame
                    // (the per-frame budget): masked meanwhile.
                    found = (h_lo | h_hi) != 0;
                    not_ready = !found;
                    break;
                }
            }
        }

        if (found) {
            d3.z = h_lo;
            d3.w = h_hi;
            uint dummy;
            InterlockedAdd(gs_matched, 1, dummy);
        } else {
            // Mask off InstanceMask (high 8 bits of dword 12 = d3.x) and clear VA.
            d3.x &= 0x00FFFFFFu;
            d3.z = 0;
            d3.w = 0;
            if (not_ready) {
                uint seen;
                g_stats.InterlockedAdd(16, 1, seen);
            } else if (stamp != 0 && (c_lo | c_hi) != 0) {
                uint prev;
                g_stats.InterlockedAdd(4, 1, prev);
                if (prev == 0) {
                    g_stats.Store2(8, uint2(c_lo, c_hi));
                }
            }
        }

        g_dst.Store4(dst_off + 0, d0);
        g_dst.Store4(dst_off + 16, d1);
        g_dst.Store4(dst_off + 32, d2);
        g_dst.Store4(dst_off + 48, d3);
    }

    GroupMemoryBarrierWithGroupSync();
    if (gtid == 0 && gs_matched != 0) {
        uint dummy;
        g_stats.InterlockedAdd(0, gs_matched, dummy);
    }
}

// Fast path for non-feedback frames (`stamp == 0`, 87.5% of TLAS builds):
// zero LDS, zero GroupMemoryBarrierWithGroupSync, zero g_stats/g_used atomics.
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void remap_fast(uint3 tid : SV_DispatchThreadID) {
    uint idx = tid.x;
    if (idx >= num_instances) {
        return;
    }
    uint src_off = src_bias + idx * 64;
    uint dst_off = idx * 64;

    uint4 d0 = g_src.Load4(src_off + 0);
    uint4 d1 = g_src.Load4(src_off + 16);
    uint4 d2 = g_src.Load4(src_off + 32);
    uint4 d3 = g_src.Load4(src_off + 48);

    uint c_lo = d3.z;
    uint c_hi = d3.w;
    uint h_lo = 0;
    uint h_hi = 0;
    bool found = false;

    if ((c_lo | c_hi) != 0) {
        uint slot = hash_u64(c_lo, c_hi) & table_mask;
        [loop]
        for (uint step = 0; step < 64; ++step) {
            uint at = (slot + step) & table_mask;
            uint4 entry = g_table.Load4(at * 16);
            if ((entry.x | entry.y) == 0) {
                break;
            }
            if (entry.x == c_lo && entry.y == c_hi) {
                h_lo = entry.z;
                h_hi = entry.w;
                found = (h_lo | h_hi) != 0;
                break;
            }
        }
    }

    if (found) {
        d3.z = h_lo;
        d3.w = h_hi;
    } else {
        d3.x &= 0x00FFFFFFu;
        d3.z = 0;
        d3.w = 0;
    }

    g_dst.Store4(dst_off + 0, d0);
    g_dst.Store4(dst_off + 16, d1);
    g_dst.Store4(dst_off + 32, d2);
    g_dst.Store4(dst_off + 48, d3);
}
"#;

#[inline]
fn hash_u64(va: u64) -> u32 {
    let lo = va as u32;
    let hi = (va >> 32) as u32;
    let mut h = lo ^ hi.wrapping_mul(0x9e37_79b9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

// ---------------------------------------------------------------------------
// Host DXR Acceleration Structure Manager
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AsKind {
    Blas,
    Tlas,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum GeomKey {
    Triangles {
        flags: i32,
        has_transform: bool,
        index_format: i32,
        vertex_format: i32,
        index_count: u32,
        vertex_count: u32,
        /// The title's index buffer (0 without one): the topology must be
        /// the same under a DXR 1.1 `PERFORM_UPDATE` refit. The host's copy
        /// moves at every build (`clamp_ib`), the title's buffer does not.
        index_buffer: u64,
    },
    Aabbs {
        flags: i32,
        count: u64,
    },
}

/// `topology`: the title's index buffer of each geometry ([`GeomKey`]).
fn geom_keys_from_descs(geoms: &[D3D12_RAYTRACING_GEOMETRY_DESC], topology: &[u64]) -> Vec<GeomKey> {
    geoms
        .iter()
        .zip(topology)
        .map(|(g, &index_buffer)| {
            if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
                // SAFETY: `Type == TRIANGLES`.
                let tri = unsafe { &g.Anonymous.Triangles };
                GeomKey::Triangles {
                    flags: g.Flags.0,
                    has_transform: tri.Transform3x4 != 0,
                    index_format: tri.IndexFormat.0,
                    vertex_format: tri.VertexFormat.0,
                    index_count: tri.IndexCount,
                    vertex_count: tri.VertexCount,
                    index_buffer,
                }
            } else {
                // SAFETY: `Type == PROCEDURAL_PRIMITIVE_AABBS`.
                let aabb = unsafe { &g.Anonymous.AABBs };
                GeomKey::Aabbs {
                    flags: g.Flags.0,
                    count: aabb.AABBCount,
                }
            }
        })
        .collect()
}

struct PreparedBlas<'a> {
    dest_va: u64,
    source_va: u64,
    was_update_req: bool,
    /// [`OwnedBuild::deferred`] with [`defer_fresh`] on.
    fresh: bool,
    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS,
    geoms: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    /// The title's index buffer of each geometry ([`GeomKey`]).
    topology: Vec<u64>,
    patches: Vec<(usize, u8)>,
    postbuild: &'a [(u64, u32)],
    /// For static rehydrates: `watch::next_asking()` captured right before
    /// reading title geometry bytes, the exact `[lo, hi)` title ranges read,
    /// and whether any geometry fell back to `inactive_geometry`.
    built_asking: u64,
    source_ranges: Vec<(u64, u64)>,
    had_inactive: bool,
}

struct ReadyBlas<'a> {
    /// The title's address of the structure ([`HwRtManager::shown`]).
    console_va: u64,
    was_update_req: bool,
    is_refit: bool,
    /// `true` when `dest_as` was reused in place from `as_map` (so its GPU VA
    /// did not change and `emit_blas_wave` can skip a no-op deferred `show()`
    /// once `shown` already points at it).
    reused_in_place: bool,
    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS,
    geoms: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    dest_as: Arc<HostAs>,
    src_as: Option<Arc<HostAs>>,
    source_gpu_va: u64,
    scratch_off: u64,
    postbuild: &'a [(u64, u32)],
}

struct HostAs {
    kind: AsKind,
    buffer: ID3D12Resource,
    gpu_va: u64,
    size: u64,
    /// Prebuild size reported back to the title for postbuild queries
    /// (`COMPACTED_SIZE` / `CURRENT_SIZE`); never exceeds what prebuild told
    /// the title even when the underlying D3D12 buffer is rounded up to a
    /// 64 KiB+ WDDM bucket.
    reported_size: u64,
    allow_update: bool,
    base_flags: i32,
    update_scratch: u64,
    geom_keys: Vec<GeomKey>,
    num_descs: u32,
    /// Set to `true` when `execute_copy` aliases this `HostAs` under a second
    /// console VA so a subsequent build at either VA allocates a fresh buffer
    /// instead of mutating the copy.
    aliased: AtomicBool,
    /// A TLAS: the BLASes its last build may name ([`BlasRefs`]).
    refs: Mutex<Option<Arc<BlasRefs>>>,
    /// A BLAS: shared buffer/ledger lifetime ([`BlasSlot`]), declared after
    /// `buffer` so `buffer` drops first.
    slot: Option<Arc<BlasSlot>>,
    /// For rehydrated BLASes: `watch::next_asking()` before geometry decode,
    /// the backing title byte ranges `[lo, hi)` read, and whether any geometry
    /// fell back to inactive (never skipped if `true`). Empty for dynamic BLAS / TLAS.
    built_asking: u64,
    source_ranges: Vec<(u64, u64)>,
    had_inactive: bool,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for HostAs {}
// SAFETY: as above.
unsafe impl Sync for HostAs {}

impl Drop for HostAs {
    fn drop(&mut self) {
        STATS[14].fetch_sub(self.size, Ordering::Relaxed);
        // For a BLAS, `BlasSlot::drop` retires and recycles `buffer` ONLY once
        // `HostAs`, `Shown`, and every TLAS `BlasRefs` have dropped it.
        // For a TLAS (`slot.is_none()`), retire `buffer` directly.
        if self.slot.is_none() {
            retire_resource(self.buffer.clone());
        }
        if let Some(refs) = self.refs.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            retire(refs);
        }
    }
}

struct ScratchPool {
    postbuild: ID3D12Resource,
    stats: ID3D12Resource,
    stats_rb: Option<(ID3D12Resource, *const u32)>,
}

// SAFETY: D3D12 resources and persistently mapped readback pointer are
// free-threaded; accessed under `Mutex`.
unsafe impl Send for ScratchPool {}

/// CPU-cached linear-probing BLAS remap hash table (`console_va -> host_va`).
/// Rebuilt in cached RAM only when `as_map_version` changes, then copied
/// sequentially (write-only) into each TLAS upload buffer with zero WC reads.
#[derive(Default)]
struct CachedBlasTable {
    version: u64,
    cap: u32,
    entries: Vec<[u64; 2]>,
    /// The buffers of the BLASes in `entries`.
    refs: Option<Arc<BlasRefs>>,
}

#[derive(Clone, Copy)]
struct TlasTableSpec {
    use_id: u64,
    epoch: u64,
    want_feedback: bool,
    cap: u32,
}

/// Uploaded BLAS remap hash table shared across consecutive sub-TLAS builds
/// recorded on the same unsubmitted `HostList` with no intervening BLAS
/// visibility change (`tlas_table_epoch`). Cleared on submission so no upload
/// buffer is pinned past the list.
struct ListTlasTable {
    spec: TlasTableSpec,
    table_buf: ID3D12Resource,
    tlas_targets: Arc<Mutex<Vec<Arc<HostAs>>>>,
    given: Arc<Mutex<Option<Arc<BlasRefs>>>>,
    filled: Arc<AtomicBool>,
}

// SAFETY: `ID3D12Resource` is free-threaded; all other fields are `Send`.
unsafe impl Send for ListTlasTable {}

#[inline]
fn can_reuse_tlas_table(cur: TlasTableSpec, cur_filled: bool, want: TlasTableSpec) -> bool {
    cur.use_id == want.use_id
        && cur.epoch == want.epoch
        && !cur_filled
        && cur.cap >= want.cap
        && (cur.want_feedback || !want.want_feedback)
}

/// What a published BLAS remap table was filled for: the visible BLAS
/// generation ([`HwRtManager::as_map_version`]) and the feedback layout and
/// capacity (`cap` slots) of the fill. A later TLAS build whose fill resolves
/// to the same generation and layout would copy the very same 16-byte
/// entries, so it may name the published buffer instead of copying into fresh
/// upload memory. A version of `0` means "just allocated, not filled yet".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TlasTableGen {
    version: u64,
    cap: u32,
    want_feedback: bool,
}

impl TlasTableGen {
    #[inline]
    fn bytes(self) -> u64 {
        u64::from(self.cap) * 16
    }
}

/// At most this many published tables are retained (the table is rebuilt only
/// when the visible generation or layout moves, so a handful covers the
/// frames in flight)...
const TABLE_CACHE_MOST: usize = 4;
/// ...and at most this many bytes of GPU-visible upload memory.
const TABLE_CACHE_MOST_BYTES: u64 = 8 << 20;
/// One table bigger than this is not retained: the copy that made it would
/// stay the cost of every fill.
const TABLE_CACHE_MOST_ONE: u64 = 4 << 20;

/// Whether the fill for `generation` would copy the cached entries again: the claim
/// holds no table, was published for another generation, or for the other
/// feedback layout (`REMAP_HLSL`'s fast and full forms read different
/// entries).
fn cached_fill_needs_copy(
    claim: Option<TlasTableGen>,
    fill_version: u64,
    want_feedback: bool,
) -> bool {
    claim.is_none_or(|generation| {
        generation.version == 0
            || generation.version != fill_version
            || generation.want_feedback != want_feedback
    })
}

/// Whether a retained table holds the entries a fill for this generation,
/// layout and capacity would write (the capacity only has to be big enough:
/// the hash mask is the table's own).
fn table_can_be_reused(
    generation: TlasTableGen,
    version: u64,
    want_feedback: bool,
    needed_cap: u32,
) -> bool {
    generation.version == version
        && generation.want_feedback == want_feedback
        && generation.cap >= needed_cap
}

/// A retained table as selection sees it (the buffer itself is in
/// [`HwRtManager::blas_tables`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PublishedShape {
    generation: TlasTableGen,
    /// The newest submission that named it (`crate::host::submissions().0`
    /// when it was filled); a claim may only refill it once `finished` has
    /// passed that, so no submission in flight reads the slots it writes.
    used_started: u64,
}

/// What a build asks a retained table for.
#[derive(Clone, Copy, Debug)]
struct TableClaimQuery {
    version: u64,
    cap: u32,
    want_feedback: bool,
    finished: u64,
}

/// The index of the retained table a build may claim: one that would hold
/// this generation, has a capacity the build fits in, uses the same feedback
/// layout, and whose submissions have all finished (so a submission-time
/// change of generation may refill it in place). The tightest capacity wins:
/// a refill writes its slots.
fn claim_published(shapes: &[PublishedShape], query: TableClaimQuery) -> Option<usize> {
    shapes
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            table_can_be_reused(s.generation, query.version, query.want_feedback, query.cap)
                && s.used_started <= query.finished
        })
        .min_by_key(|(_, s)| s.generation.cap)
        .map(|(at, _)| at)
}

/// Whether the fill for `generation` on list `use_id` repeats the visible generation
/// another list last filled: the counter that says whether publishing tables
/// is worth anything, in both arms.
fn table_generation_repeats(
    previous: Option<(TlasTableGen, u64)>,
    generation: TlasTableGen,
    use_id: u64,
) -> bool {
    previous.is_some_and(|(prev, prev_id)| prev == generation && prev_id != use_id)
}

/// Whether a table of `bytes` is worth retaining.
#[inline]
fn table_cache_admits(bytes: u64) -> bool {
    bytes <= TABLE_CACHE_MOST_ONE
}

/// The indices of `shapes` (oldest first) to let go, after a table of
/// `new_bytes` joins, so the retained set stays within the count and byte
/// caps. Tables no submission names any more go first (their memory frees at
/// once), then the oldest; letting go of a table a submission still names is
/// still safe, as it is retired past the fences and so is never freed under
/// a list in flight.
fn table_cache_victims(shapes: &[PublishedShape], new_bytes: u64, finished: u64) -> Vec<usize> {
    let mut count = shapes.len() + 1;
    let mut bytes = shapes.iter().map(|s| s.generation.bytes()).sum::<u64>() + new_bytes;
    if count <= TABLE_CACHE_MOST && bytes <= TABLE_CACHE_MOST_BYTES {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..shapes.len())
        .filter(|&i| shapes[i].used_started <= finished)
        .collect();
    order.extend((0..shapes.len()).filter(|&i| shapes[i].used_started > finished));
    let mut victims = Vec::new();
    for i in order {
        if count <= TABLE_CACHE_MOST && bytes <= TABLE_CACHE_MOST_BYTES {
            break;
        }
        victims.push(i);
        count -= 1;
        bytes = bytes.saturating_sub(shapes[i].generation.bytes());
    }
    victims
}

/// A filled BLAS remap table in GPU-visible upload memory
/// (`VICTORY_BLAS_TABLE_CACHE`): a TLAS build whose fill resolves to the same
/// visible generation and feedback layout names its bytes instead of copying
/// the cached entries into fresh upload memory. It is claimed by one
/// recording at a time and said again at its submission; a buffer let go is
/// retired past the fences, so it is never freed under a list in flight.
struct PublishedTable {
    generation: TlasTableGen,
    /// Taken by `Drop`, which retires the one reference this table holds past
    /// the fences; `ManuallyDrop` keeps the field from dropping it again.
    buffer: std::mem::ManuallyDrop<ID3D12Resource>,
    /// The buffer's persistently mapped start (`generation.cap` `[u64; 2]`
    /// slots).
    data: *mut [u64; 2],
    /// The BLASes the table names, pinned to every TLAS that names the table
    /// ([`BlasRefs`]) until the buffer is let go past the fences.
    refs: Option<Arc<BlasRefs>>,
    /// The newest submission that named it.
    used_started: u64,
}

// SAFETY: D3D12 resources and persistently mapped upload memory are
// free-threaded, and one submission (or one recording) owns a table at a
// time.
unsafe impl Send for PublishedTable {}

impl Drop for PublishedTable {
    fn drop(&mut self) {
        // SAFETY: the buffer is taken exactly once, here.
        let buffer = unsafe { std::mem::ManuallyDrop::take(&mut self.buffer) };
        retire_resource(buffer);
        if let Some(refs) = self.refs.take() {
            retire(refs);
        }
    }
}

/// Pins a table's exact BLASes to every TLAS that named it, retiring what each
/// held before. Done directly on the TLASes sharing one upload (rather than
/// re-looking up `as_map`) so a concurrent TLAS replacement can never orphan
/// BLAS pins. Shared by both arms.
fn bind_table_refs(targets: Arc<Mutex<Vec<Arc<HostAs>>>>, refs: Arc<BlasRefs>) {
    let targets = std::mem::take(&mut *targets.lock().unwrap_or_else(|e| e.into_inner()));
    let mut retired: Vec<Arc<BlasRefs>> = Vec::new();
    if targets.is_empty() {
        retired.push(refs);
    } else {
        for tlas in targets {
            let mut slot = tlas.refs.lock().unwrap_or_else(|e| e.into_inner());
            if !slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &refs))
                && let Some(old) = slot.replace(refs.clone())
            {
                retired.push(old);
            }
        }
    }
    for old in retired {
        retire(old);
    }
}

/// Submission-time half of [`HwRtManager::record_cached_tlas_table`]: resolves
/// the visible generation now (after the deferred visibility changes recorded
/// before this build have run, in their order), reuses the claimed table's
/// bytes when they are that generation's, else refills it in place (the claim
/// is exclusive and every submission that named it has finished), pins its
/// exact BLASes to each TLAS sharing the build, and publishes it again.
#[allow(clippy::too_many_arguments)]
fn fill_cached_tlas_table(
    cap: u32,
    want_feedback: bool,
    use_id: u64,
    slot: Arc<Mutex<Option<PublishedTable>>>,
    targets: Arc<Mutex<Vec<Arc<HostAs>>>>,
    given: Arc<Mutex<Option<Arc<BlasRefs>>>>,
    filled: Arc<AtomicBool>,
) {
    let Some(mgr) = manager() else { return };
    filled.store(true, Ordering::Release);
    {
        let mut last = mgr.last_tlas_table.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref().is_some_and(|t| t.spec.use_id == use_id) {
            *last = None;
        }
    }
    let t0 = std::time::Instant::now();
    let version = mgr.as_map_version.load(Ordering::Acquire);
    let Some(mut table) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let claim = table.refs.as_ref().map(|_| table.generation);
    let refs = if cached_fill_needs_copy(claim, version, want_feedback) {
        let fill_started = std::time::Instant::now();
        let (refs, version) = mgr.fill_blas_table(cap, want_feedback, table.data);
        TABLE_STATS[0].fetch_add(1, Ordering::Relaxed);
        TABLE_STATS[1].fetch_add(u64::from(cap) * 16, Ordering::Relaxed);
        TABLE_STATS[2].fetch_add(fill_started.elapsed().as_micros() as u64, Ordering::Relaxed);
        if let Some(old) = table.refs.replace(refs.clone()) {
            retire(old);
        }
        table.generation = TlasTableGen {
            version,
            cap,
            want_feedback,
        };
        refs
    } else {
        // The published bytes are already this generation's: no copy at all.
        TABLE_STATS[3].fetch_add(1, Ordering::Relaxed);
        TABLE_STATS[4].fetch_add(u64::from(cap) * 16, Ordering::Relaxed);
        table.refs.clone().unwrap_or_default()
    };
    mgr.note_table_fill(table.generation, use_id);
    if want_feedback {
        *given.lock().unwrap_or_else(|e| e.into_inner()) = Some(refs.clone());
    }
    bind_table_refs(targets, refs);
    STATS[13].fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    mgr.publish_tlas_table(table);
}

struct DecodedIb {
    slab: Arc<UploadSlab>,
    gpu_va: u64,
    icount: u32,
    /// The title memory decoded ([`decode_title_meshlet_ib`]), its first 16
    /// bytes (checked every frame), and its full stamp (0 without [`meshlet_check`]).
    source: u64,
    head16: [u8; 16],
    stamp: u64,
    /// The frame title memory's header was last checked.
    checked_at: AtomicU64,
    /// The frame title memory's full stamp was last checked.
    full_checked_at: AtomicU64,
    /// Watch asking number captured right before the entire meshlet IB was last
    /// decoded or full-stamp verified (`watch::unchanged_by_bits`).
    checked_asking: AtomicU64,
}

// SAFETY: `UploadSlab` is Send + Sync.
unsafe impl Send for DecodedIb {}
// SAFETY: as above.
unsafe impl Sync for DecodedIb {}

/// Opaque lifetime pin for a host TLAS (`HostAs` + its `BlasRefs`) held by
/// descriptor-heap slots (`HostHeap`) so a TLAS visible in a bindless/dynamic
/// descriptor slot can never drop its pinned BLAS buffers while still reachable.
#[derive(Clone)]
pub(crate) struct TlasPin(Arc<HostAs>);

impl TlasPin {
    #[inline]
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A bottom structure as the instances of a top level may name it
/// ([`HwRtManager::shown`]).
struct Shown {
    gpu_va: u64,
    #[allow(dead_code)]
    buffer: ID3D12Resource,
    slot: Option<Arc<BlasSlot>>,
}

impl Shown {
    #[inline]
    fn mark_built(&self) {
        if let Some(slot) = &self.slot {
            slot.mark_built();
        }
    }

    #[inline]
    fn is_revoked(&self) -> bool {
        self.slot.as_deref().is_some_and(BlasSlot::is_revoked)
    }
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Shown {}
// SAFETY: as above.
unsafe impl Sync for Shown {}

impl HostAs {
    #[inline]
    fn is_built(&self) -> bool {
        self.slot.as_deref().is_some_and(BlasSlot::is_built)
    }

    #[inline]
    fn is_revoked(&self) -> bool {
        self.slot.as_deref().is_some_and(BlasSlot::is_revoked)
    }

    /// True only when no live `Shown` or TLAS `BlasRefs` holds this BLAS's
    /// underlying buffer (`slot` strong count == 1), guaranteeing an in-place
    /// overwrite can never race with an in-flight TLAS tracing this BLAS.
    #[inline]
    fn is_unreferenced_blas(&self) -> bool {
        self.slot.as_ref().is_some_and(|s| Arc::strong_count(s) == 1)
    }

    fn revoke(&self) {
        if let Some(slot) = &self.slot {
            slot.revoke();
        }
    }

    fn shown(&self) -> Arc<Shown> {
        Arc::new(Shown {
            gpu_va: self.gpu_va,
            buffer: self.buffer.clone(),
            slot: self.slot.clone(),
        })
    }
}

struct HwRtManager {
    device: ID3D12Device,
    device5: ID3D12Device5,
    remap_root: ID3D12RootSignature,
    remap_pso: ID3D12PipelineState,
    remap_fast_pso: ID3D12PipelineState,
    /// `SANITIZE_HLSL`: its root signature, `clamp_ib`, `copy_vb`.
    sanitize_root: ID3D12RootSignature,
    clamp_ib_pso: ID3D12PipelineState,
    copy_vb_pso: ID3D12PipelineState,
    /// Three NaN vertices (at 0) and a NaN box (at 64): what a geometry that
    /// cannot be given is built from, inactive, in its place.
    inactive: ID3D12Resource,
    leases: Mutex<LeasePool<ID3D12Resource>>,
    empty_tlas: Arc<HostAs>,
    as_map: RwLock<TrackedBTree<u64, Arc<HostAs>>>,
    as_map_buckets: Arc<VaBuckets>,
    /// Tiny dedicated mirror of live TLAS `(console_va, Arc<HostAs>)` entries
    /// (typically 1-5 total) so hot `tlas_gpu_va` lookups on thin threads never
    /// contend with BLAS writes to `as_map` and can pin the `HostAs` (both its
    /// buffer and its `BlasRefs`) on the tracing command list. Always mutated
    /// while holding `as_map.write()` so `as_map` and `tlas_map` can never
    /// diverge. Lock order: after `as_map`.
    tlas_map: RwLock<Vec<(u64, Arc<HostAs>)>>,
    /// Serializes view-heap TLAS refreshes (`sync_tlas_views`) so concurrent
    /// TLAS replacements/removals can never leave a view heap slot pointing at
    /// a stale TLAS. Never acquired while holding `as_map` or `tlas_map`.
    tlas_view_sync: Mutex<()>,
    /// Monotonically incremented whenever a BLAS `console_va -> host_va`
    /// mapping is inserted, replaced with a new GPU VA, copied, or evicted.
    as_map_version: AtomicU64,
    /// Two cached BLAS remap tables: `[0]` = live-only (for non-feedback
    /// frames, omitting evicted entries and `active_slots`), `[1]` = full
    /// (for feedback frames, including waiting/evicted entries + `active_slots`).
    blas_table: Mutex<[CachedBlasTable; 2]>,
    /// Incremented whenever a deferred/immediate BLAS visibility change is
    /// recorded (`show`, `show_copy`, `hide`, pause/forget/evict) so
    /// consecutive sub-TLAS builds on one `HostList` share an uploaded remap
    /// table only when no BLAS change lies between them.
    tlas_table_epoch: AtomicU64,
    /// Most recently scheduled unsubmitted TLAS remap table upload (`ListTlasTable`).
    /// Never nested with other manager locks except its private `tlas_targets` mutex.
    last_tlas_table: Mutex<Option<ListTlasTable>>,
    /// Published immutable BLAS remap tables (`VICTORY_BLAS_TABLE_CACHE`),
    /// oldest first: a TLAS build whose visible generation and feedback layout
    /// match names one instead of copying the table into fresh upload memory.
    /// Already filled buffers are dropped outside this lock (their `Drop`
    /// retires them past the fences). Lock order: after `blas_table`; never
    /// nested with other manager locks except its own.
    blas_tables: Mutex<Vec<PublishedTable>>,
    /// The previous table fill's generation and list ID: the
    /// repeated-visible-generation counter's state, set by both arms.
    last_table_fill: Mutex<Option<(TlasTableGen, u64)>>,
    /// Per console address, the bottom structure whose build or copy lies
    /// in lists submitted so far: what a top level's instances are given.
    /// `as_map` is written as lists are recorded, up to a frame ahead of the
    /// submitting thread, and a top level's table is filled as its list is
    /// submitted: filled from `as_map` it named structures the card had not
    /// built yet, whose memory rays then walked (VIctory-SandBar 4b2d4503).
    /// Lock order: after `as_map`.
    shown: RwLock<TrackedBTree<u64, Arc<Shown>>>,
    shown_buckets: Arc<VaBuckets>,
    /// Cache of decoded title meshlet index buffers (`(ib_va, icount, vcount, flip)` -> UPLOAD buffer).
    /// Skinned dynamic BLAS updates reuse the same immutable meshlet IB every frame.
    decoded_ibs: RwLock<TrackedBTree<(u64, u32, u32, bool), Arc<DecodedIb>>>,
    decoded_ib_buckets: Arc<VaBuckets>,
    /// Cache of scanned `max_idx` for standard (non-meshlet) index buffers so
    /// per-frame dynamic BLAS updates skip `VirtualQuery` + linear CPU scans.
    /// Only a hint for widening `VertexCount`: every build's indices are
    /// clamped on the card against the count given (`clamp_ib`).
    validated_ibs: RwLock<TrackedBTree<(u64, u32, i32), u32>>,
    validated_ib_buckets: Arc<VaBuckets>,
    pool: Mutex<ScratchPool>,
    /// BLAS requests past the frame's budget (#3706). Lock order:
    /// `blas_table`, this, `as_map`.
    queue: Mutex<BlasQueue>,
    queue_buckets: Arc<VaBuckets>,
    /// The BLAS budget's LRU (#3706). Lock order: `blas_table`, `queue`,
    /// this, `as_map`.
    lru: Mutex<BlasLru>,
    lru_buckets: Arc<VaBuckets>,
    /// Readback buffers for the TLASes' marks ([`Feedback`]).
    readbacks: Mutex<LeasePool<ID3D12Resource>>,
    /// Recycled BLAS `DEFAULT` buffers returned past GPU fences ([`BlasRecycle`]).
    blas_pool: Mutex<LeasePool<ID3D12Resource>>,
    /// Persistently-mapped `UPLOAD` slabs for cached decoded meshlet IBs.
    upload_slabs: Mutex<UploadSlabPool>,
    /// Exact cache for `GetRaytracingAccelerationStructurePrebuildInfo`.
    prebuild_cache: RwLock<HashMap<PrebuildKey, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO>>,
    /// The BLAS budget in bytes and the frame it was looked at.
    blas_budget: Mutex<(u64, u64)>,
    /// One-shot flag set when live RT is resumed so the very next TLAS build
    /// forces a feedback pass to rebuild any BLASes streamed while paused.
    force_feedback: AtomicBool,
}

// SAFETY: D3D12 devices, roots, PSOs and synchronized maps are free-threaded.
unsafe impl Send for HwRtManager {}
// SAFETY: as above.
unsafe impl Sync for HwRtManager {}

/// Since the start, rehydrate deduplication outcomes:
/// 0 skipped (already built, shown, identical recipe & unchanged bytes),
/// 1 not live (new / not yet built / not shown),
/// 2 recipe changed (different geometries/flags/transforms at same dest_va),
/// 3 inputs changed or had inactive geometry (retried).
static REHYDRATE_DEDUP: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

static STATS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
// 0: blas_builds, 1: blas_refits, 2: tlas_builds, 3: rehydrates, 4: copies,
// 5: evictions, 6: tlas_hits, 7: tlas_misses, 8: decoded_quant24_vbs,
// 9: decoded_meshlet_ibs, 10: blas_update_fallbacks, 11: blas_waves,
// 12: blas_prep_us, 13: tlas_prep_us,
// (ours) 14: bytes of host structures alive, 15: bytes decoded (quant24
// vertices, meshlet indices)

/// What the builds were given since the start (#3706): 0 index buffers
/// clamped on the card, 1 vertex buffers sanitised on the card, 2 geometries
/// given inactive in their place, 3 geometries whose `VertexCount` stays
/// below an index the CPU saw (those triangles degenerate), 4 pieces of
/// scratch/instance/copy memory made, 5 their bytes.
static SANITY: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Compute programs with traversal loops, as their translations come (from
/// the translator or the shader cache): all lifted, some, none.
static PROGRAMS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Their dispatches since the last report line: all lifted, some, none.
static DISPATCHES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// TLAS BLAS remap tables (`VICTORY_BLAS_TABLE_CACHE`), both arms: 0 full
/// uploads (the whole table copied into upload memory), 1 their bytes,
/// 2 their fill time in microseconds, 3 fills that named a published table
/// without a copy (cache on), 4 the bytes that would have been copied,
/// 5 fills that repeated the visible generation another list last filled.
static TABLE_STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// 0: every loop lifted, 1: some, 2: none; `None` without loops.
fn lift_class(q: &victory_shader::emit::RayQueries) -> Option<usize> {
    let (found, lifted) = (q.found(), q.lifted());
    (found > 0).then_some(if lifted == found { 0 } else if lifted > 0 { 1 } else { 2 })
}

/// A compute program's translation is there (`crate::pipeline`, from the
/// translator or the shader cache): one line for one with traversal loops,
/// how many of them run on the card's ray-tracing hardware and why the first
/// that does not. Nothing without the switch (the record is empty then).
pub(crate) fn note_program(container: &[u8], q: &victory_shader::emit::RayQueries) {
    if !requested() {
        return;
    }
    let Some(class) = lift_class(q) else { return };
    PROGRAMS[class].fetch_add(1, Ordering::Relaxed);
    let hash = blake3::hash(container);
    let program: String = hash.as_bytes()[..8].iter().map(|b| format!("{b:02x}")).collect();
    tracing::info!(
        program = %program,
        "ray queries lifted {} of {} (bvh64 {}/{}, bvh32 {}/{}), fell back: {}",
        q.lifted(),
        q.found(),
        q.lifted[0],
        q.found[0],
        q.lifted[1],
        q.found[1],
        q.why.as_deref().unwrap_or("none")
    );
}

/// A dispatch of a compute program ([`note_program`]).
pub(crate) fn note_dispatch(q: &victory_shader::emit::RayQueries) {
    if let Some(class) = lift_class(q) {
        DISPATCHES[class].fetch_add(1, Ordering::Relaxed);
    }
}

/// The lines of the log every five seconds, over `frames` frames.
pub(crate) fn report_line(frames: f64) {
    if !requested() {
        return;
    }
    let [whole, partly, none] = PROGRAMS.each_ref().map(|c| c.load(Ordering::Relaxed));
    let [dw, dp, dn] = DISPATCHES.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0));
    tracing::info!(
        "ray queries: lifted shaders {whole}, partly {partly}, fell back {none} (software); per frame \
         {dw:.1} dispatches all lifted, {dp:.1} partly, {dn:.1} none"
    );
    let Some(mgr) = manager() else {
        tracing::info!("hardware RT: no DXR 1.1 manager (the card lacks tier 1.1, or it failed to start)");
        return;
    };
    let (blas, tlas) = {
        let map = mgr.as_map.read().unwrap_or_else(|e| e.into_inner());
        map.values().fold((0u32, 0u32), |(b, t), e| if e.kind == AsKind::Blas { (b + 1, t) } else { (b, t + 1) })
    };
    let s = |i: usize| STATS[i].load(Ordering::Relaxed);
    tracing::info!(
        "hardware RT: BLAS live {blas} (built {}, refit {}, refit->rebuild {}, rehydrated {}), TLAS live {tlas} \
         (builds {}), TLAS asked {} found / {} misses (console TLAS with no host one), copies {}, evicted {}, \
         quant24 VB {} / meshlet IB {} decoded ({} MB), BLAS prep {} ms, TLAS prep {} ms, AS memory {} MB",
        s(0),
        s(1),
        s(10),
        s(3),
        s(2),
        s(6),
        s(7),
        s(4),
        s(5),
        s(8),
        s(9),
        s(15) >> 20,
        s(12) / 1000,
        s(13) / 1000,
        s(14) >> 20,
    );
    let z = |i: usize| SANITY[i].load(Ordering::Relaxed);
    let spare = mgr.leases.lock().unwrap_or_else(|e| e.into_inner()).free_bytes;
    tracing::info!(
        "hardware RT inputs: index buffers clamped on the card {}, vertex buffers sanitised {}, geometries \
         given inactive in their place {}, with indices past their vertex count {}; build memory pieces made {} \
         ({} MB), spare {} MB",
        z(0),
        z(1),
        z(2),
        z(3),
        z(4),
        z(5) >> 20,
        spare >> 20,
    );
    let waiting = mgr.queue.lock().unwrap_or_else(|e| e.into_inner()).waiting.len();
    // The card's count of instances masked for a BLAS not built yet, as of
    // its last copy back (every TLAS build).
    let masked_total = {
        let pool = mgr.pool.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: persistently mapped 256-byte readback buffer.
        pool.stats_rb.as_ref().map_or(0, |&(_, ptr)| u64::from(unsafe { ptr.add(4).read_volatile() }))
    };
    let masked = masked_total.saturating_sub(BUDGET[9].swap(masked_total, Ordering::Relaxed));
    let b = |i: usize| BUDGET[i].load(Ordering::Relaxed);
    let most = |i: usize| BUDGET[i].swap(0, Ordering::Relaxed);
    tracing::info!(
        "hardware RT budget (per frame {BUILDS_PER_FRAME} builds+rehydrates / {} MB inputs, {REFITS_PER_FRAME} refits): \
         deferred builds {}, rehydrates {}, refits {}; per frame at most {} given, {} deferred; at most {} waiting, \
         {waiting} now; frames with a backlog {}; chunks {}; past the budget (postbuild/copy) {}; instances masked \
         for a BLAS not built yet {masked}",
        BUILD_BYTES_PER_FRAME >> 20,
        b(0),
        b(1),
        b(2),
        most(6),
        most(7),
        most(8),
        b(3),
        b(4),
        b(5),
    );
    // The BLAS budget (#3706): live in the lookup table (each structure
    // once), pinned (out of it, still held by a TLAS or a list in flight),
    // freed only past the last fence that could see them.
    let (live_n, live_bytes) = {
        let map = mgr.as_map.read().unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::HashSet::new();
        map.values()
            .filter(|e| e.kind == AsKind::Blas && seen.insert(Arc::as_ptr(e) as usize))
            .fold((0u64, 0u64), |(n, b), e| (n + 1, b + e.size))
    };
    let alive = LEDGER.alive.load(Ordering::Relaxed);
    let (evicted_now, kept) = {
        let lru = mgr.lru.lock().unwrap_or_else(|e| e.into_inner());
        (lru.evicted.len(), lru.recipes.len())
    };
    let l = |i: usize| LRU[i].load(Ordering::Relaxed);
    tracing::info!(
        "hardware RT BLAS memory: budget {} MB, live {} MB ({live_n} BLAS), pinned {} MB; evicted {} ({} MB), {evicted_now} \
         evicted now, named again {}, rebuilt after eviction {}; bytes freed past their fence {} MB (of them evicted {} MB); \
         requests kept {kept}; TLAS marks read {}, lost {}",
        l(4) >> 20,
        live_bytes >> 20,
        alive.saturating_sub(live_bytes) >> 20,
        l(0),
        l(1) >> 20,
        l(3),
        l(2),
        LEDGER.freed.load(Ordering::Relaxed) >> 20,
        LEDGER.freed_evicted.load(Ordering::Relaxed) >> 20,
        l(5),
        l(6),
    );
    // TLAS BLAS remap tables: what full uploads cost, and how much of that
    // the published tables kept off the wire. Both counters run in both arms
    // (`VICTORY_BLAS_TABLE_CACHE=0` included), so the repetition figure is a
    // decision input, not a description of the cache.
    let t = |i: usize| TABLE_STATS[i].load(Ordering::Relaxed);
    let (retained_tables, retained_bytes) = {
        let cache = mgr.blas_tables.lock().unwrap_or_else(|e| e.into_inner());
        (cache.len(), cache.iter().map(|table| table.generation.bytes()).sum::<u64>())
    };
    tracing::info!(
        "hardware RT BLAS tables ({}): {} full uploads ({} MB, {} ms fill), {} reused without a copy ({} MB not copied), \
         {} fills repeated a generation across lists; {} published, {} MB retained",
        if blas_table_cache_enabled() { "cache on" } else { "cache off" },
        t(0),
        t(1) >> 20,
        t(2) / 1000,
        t(3),
        t(4) >> 20,
        t(5),
        retained_tables,
        retained_bytes >> 20,
    );
}

fn create_default_buffer(
    device: &ID3D12Device,
    bytes: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> windows::core::Result<ID3D12Resource> {
    let mut res: Option<ID3D12Resource> = None;
    let width = bytes.max(256).next_multiple_of(256);
    // SAFETY: plain committed default buffer creation.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            },
            state,
            None,
            &mut res,
        )?;
    }
    res.ok_or_else(windows::core::Error::empty)
}

/// A resource-targeted UAV barrier (the caller must keep `res` alive on the
/// command list via `list.keep(res)`).
fn uav_barrier_for(res: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: non-owning pointer kept alive by `list.keep` for the command list's lifetime.
                pResource: unsafe { std::mem::transmute_copy(res) },
            }),
        },
    }
}

impl HwRtManager {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let device5: ID3D12Device5 = device.cast()?;
        let code = crate::host::compile(REMAP_HLSL, s!("remap"), s!("cs_5_1"))?;
        let fast_code = crate::host::compile(REMAP_HLSL, s!("remap_fast"), s!("cs_5_1"))?;
        // SAFETY: compiled shaders carry the same root signature.
        let (remap_root, remap_pso, remap_fast_pso) = unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
            let make_pso = |bc: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: bc.as_ptr().cast(),
                        BytecodeLength: bc.len(),
                    },
                    ..Default::default()
                })
            };
            let pso = make_pso(&code)?;
            let fast_pso = make_pso(&fast_code)?;
            (root, pso, fast_pso)
        };
        let clamp_code = crate::host::compile(SANITIZE_HLSL, s!("clamp_ib"), s!("cs_5_1"))?;
        let copy_code = crate::host::compile(SANITIZE_HLSL, s!("copy_vb"), s!("cs_5_1"))?;
        // SAFETY: compiled shaders carrying the same root signature.
        let (sanitize_root, clamp_ib_pso, copy_vb_pso) = unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &clamp_code)?;
            let pso = |code: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
            };
            let clamp = pso(&clamp_code)?;
            let copy = pso(&copy_code)?;
            (root, clamp, copy)
        };
        let inactive = {
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: plain upload buffer creation, filled once through a map.
            unsafe {
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_UPLOAD,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 256,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut res,
                )?;
                let buffer = res.ok_or_else(windows::core::Error::empty)?;
                let mut ptr = std::ptr::null_mut();
                buffer.Map(0, None, Some(&mut ptr))?;
                // NaN everywhere: nine vertex components, then the box.
                std::slice::from_raw_parts_mut(ptr.cast::<u32>(), 64).fill(NAN_BITS);
                buffer.Unmap(0, None);
                buffer
            }
        };

        // Build one valid 0-instance empty TLAS so unbound/missing TLAS slots
        // cleanly miss every ray without page faulting.
        let empty_tlas = Self::build_empty_tlas(device, &device5)?;
        let postbuild = create_default_buffer(
            device,
            4096,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        crate::host::name(&postbuild, || "hwrt postbuild".into());
        let stats = create_default_buffer(
            device,
            256,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        crate::host::name(&stats, || "hwrt remap stats".into());
        let stats_rb = {
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: plain readback buffer creation + persistent map.
            let ok = unsafe {
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_READBACK,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 256,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut res,
                )
            }
            .is_ok();
            if ok && let Some(rb) = res {
                let mut ptr = std::ptr::null_mut();
                // SAFETY: valid readback buffer mapping.
                if unsafe { rb.Map(0, None, Some(&mut ptr)) }.is_ok() && !ptr.is_null() {
                    Some((rb, ptr.cast::<u32>() as *const u32))
                } else {
                    None
                }
            } else {
                None
            }
        };

        tracing::info!(
            tier = raytracing_tier(device).0,
            empty_tlas = format_args!("{:#x}", empty_tlas.gpu_va),
            "hardware DXR 1.1 RT manager initialized (VICTORY_HW_RT=1)"
        );

        let as_map_buckets = VaBuckets::new();
        let shown_buckets = VaBuckets::new();
        let decoded_ib_buckets = VaBuckets::new();
        let validated_ib_buckets = VaBuckets::new();
        let queue_buckets = VaBuckets::new();
        let lru_buckets = VaBuckets::new();
        Ok(HwRtManager {
            device: device.clone(),
            device5,
            remap_root,
            remap_pso,
            remap_fast_pso,
            sanitize_root,
            clamp_ib_pso,
            copy_vb_pso,
            inactive,
            leases: Mutex::new(LeasePool::new()),
            empty_tlas,
            as_map: RwLock::new(TrackedBTree::new(as_map_buckets.clone())),
            as_map_buckets,
            tlas_map: RwLock::new(Vec::new()),
            tlas_view_sync: Mutex::new(()),
            as_map_version: AtomicU64::new(1),
            blas_table: Mutex::new([CachedBlasTable::default(), CachedBlasTable::default()]),
            tlas_table_epoch: AtomicU64::new(1),
            last_tlas_table: Mutex::new(None),
            blas_tables: Mutex::new(Vec::new()),
            last_table_fill: Mutex::new(None),
            shown: RwLock::new(TrackedBTree::new(shown_buckets.clone())),
            shown_buckets,
            decoded_ibs: RwLock::new(TrackedBTree::new(decoded_ib_buckets.clone())),
            decoded_ib_buckets,
            validated_ibs: RwLock::new(TrackedBTree::new(validated_ib_buckets.clone())),
            validated_ib_buckets,
            pool: Mutex::new(ScratchPool {
                postbuild,
                stats,
                stats_rb,
            }),
            queue: Mutex::new(BlasQueue { budget: Budget::new(CAPS), waiting: Backlog::with_buckets(queue_buckets.clone()) }),
            queue_buckets,
            lru: Mutex::new(BlasLru::with_buckets(BLAS_KEEP_FRAMES, lru_buckets.clone())),
            lru_buckets,
            readbacks: Mutex::new(LeasePool::new()),
            blas_pool: Mutex::new(LeasePool::new()),
            upload_slabs: Mutex::new(UploadSlabPool::default()),
            prebuild_cache: RwLock::new(HashMap::new()),
            blas_budget: Mutex::new((BLAS_BUDGET_LEAST, u64::MAX)),
            force_feedback: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn build_empty_tlas(
        device: &ID3D12Device,
        device5: &ID3D12Device5,
    ) -> windows::core::Result<Arc<HostAs>> {
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 0,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: 0,
            },
        };
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: valid inputs and out pointer.
        unsafe { device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
        let size = info.ResultDataMaxSizeInBytes.max(256);
        let buffer = create_default_buffer(
            device,
            size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch = create_default_buffer(
            device,
            info.ScratchDataSizeInBytes.max(256),
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        // SAFETY: one-shot build of empty TLAS on a temporary direct queue.
        let gpu_va = unsafe {
            let gpu_va = buffer.GetGPUVirtualAddress();
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            let alloc: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList4 =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)?;
            list.BuildRaytracingAccelerationStructure(
                &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: gpu_va,
                    Inputs: inputs,
                    SourceAccelerationStructureData: 0,
                    ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
                },
                None,
            );
            list.Close()?;
            let cl: ID3D12CommandList = list.cast()?;
            queue.ExecuteCommandLists(&[Some(cl)]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            queue.Signal(&fence, 1)?;
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            gpu_va
        };
        STATS[14].fetch_add(size, Ordering::Relaxed);
        crate::host::name(&buffer, || format!("hwrt empty TLAS {size:#x}"));
        Ok(Arc::new(HostAs {
            kind: AsKind::Tlas,
            buffer,
            gpu_va,
            size,
            reported_size: told_size(size),
            allow_update: false,
            base_flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0,
            update_scratch: 0,
            geom_keys: Vec::new(),
            num_descs: 0,
            aliased: AtomicBool::new(false),
            refs: Mutex::new(None),
            slot: None,
            built_asking: 0,
            source_ranges: Vec::new(),
            had_inactive: false,
        }))
    }

    /// A piece of card memory of at least `bytes` (unordered access, as a
    /// build's scratch and the instance remap's output need) that only
    /// `list` uses until it is reset after its last execution
    /// ([`LeasePool`]): its buffer and its GPU address.
    fn lease(&self, list: &HostList, bytes: u64) -> Option<(ID3D12Resource, u64)> {
        let bucket = LeasePool::<ID3D12Resource>::bucket(bytes);
        let spare = self.leases.lock().unwrap_or_else(|e| e.into_inner()).take(bucket);
        let buffer = match spare {
            Some(buffer) => buffer,
            None => {
                let made = create_default_buffer(
                    &self.device,
                    bucket,
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )
                .ok()?;
                crate::host::name(&made, || format!("hwrt lease {bucket:#x}"));
                SANITY[4].fetch_add(1, Ordering::Relaxed);
                SANITY[5].fetch_add(bucket, Ordering::Relaxed);
                made
            }
        };
        // SAFETY: live resource.
        let gpu_va = unsafe { buffer.GetGPUVirtualAddress() };
        list.hold(Box::new(Lease { buffer: Some(buffer.clone()), bucket }));
        Some((buffer, gpu_va))
    }

    /// A readback buffer of at least `bytes` (copy destination) for one
    /// [`Feedback`], which gives it back: its buffer and size.
    fn readback(&self, bytes: u64) -> Option<(ID3D12Resource, u64)> {
        let bucket = LeasePool::<ID3D12Resource>::bucket(bytes);
        if let Some(buffer) = self.readbacks.lock().unwrap_or_else(|e| e.into_inner()).take(bucket) {
            return Some((buffer, bucket));
        }
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: plain readback buffer creation.
        unsafe {
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bucket,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut res,
            )
        }
        .ok()?;
        res.map(|r| {
            crate::host::name(&r, || format!("hwrt feedback readback {bucket:#x}"));
            (r, bucket)
        })
    }

    /// Re-points every shader-visible view heap slot tracking `console_va` to
    /// the authoritative current host TLAS in `tlas_map` (or `empty_tlas` if
    /// removed or paused). Serialized under `tlas_view_sync` so concurrent
    /// TLAS updates can never write a stale address over a newer one.
    fn sync_tlas_views(&self, console_va: u64) {
        let _guard = self.tlas_view_sync.lock().unwrap_or_else(|e| e.into_inner());
        let (gpu_va, buffer, pin) = if live_enabled() {
            let tlas = self.tlas_map.read().unwrap_or_else(|e| e.into_inner());
            if let Some((_, entry)) = tlas.iter().find(|(va, _)| *va == console_va) {
                (entry.gpu_va, entry.buffer.clone(), TlasPin(entry.clone()))
            } else {
                (
                    self.empty_tlas.gpu_va,
                    self.empty_tlas.buffer.clone(),
                    TlasPin(self.empty_tlas.clone()),
                )
            }
        } else {
            (
                self.empty_tlas.gpu_va,
                self.empty_tlas.buffer.clone(),
                TlasPin(self.empty_tlas.clone()),
            )
        };
        crate::descriptor::refresh_tlas_views(console_va, gpu_va, &buffer, &pin);
    }

    /// The BLAS budget (#3706): [`blas_budget`] of the card's local budget,
    /// looked at every [`BUDGET_LOOK_FRAMES`] frames.
    fn blas_budget_now(&self, frame: u64) -> u64 {
        let mut b = self.blas_budget.lock().unwrap_or_else(|e| e.into_inner());
        if b.1 == u64::MAX || frame.saturating_sub(b.1) >= BUDGET_LOOK_FRAMES {
            if let Some([local, used, ..]) = host().and_then(|h| h.video_memory()) {
                let mut cap = blas_budget(local);
                // Under severe adapter VRAM pressure (>93%, past texture room),
                // gently trim the BLAS budget without starving active city BLASes.
                if local > 0 && used > local / 100 * 93 {
                    cap = (cap / 10 * 8).max(BLAS_BUDGET_LEAST);
                }
                b.0 = cap;
            }
            b.1 = frame;
            LRU[4].store(b.0, Ordering::Relaxed);
        }
        b.0
    }

    /// Past the BLAS budget, the least recently named BLASes go from the
    /// lookup table, down to [`BLAS_EVICT_DOWN_TO`] percent of it (#3706).
    /// Their memory stays while a TLAS or a list in flight holds it
    /// ([`BlasMemory`]); named again, they are built again (`blas_work`).
    /// Never one waiting, nor one without a request to build it from.
    fn evict_over_budget(&self, frame: u64, waiting: &std::collections::HashSet<u64>) {
        let budget = self.blas_budget_now(frame);
        // O(1) fast path: `LEDGER.alive` counts all live + retired-in-flight
        // BLAS buffers (>= sum of live `as_map` BLAS bytes), so when it is at
        // or under budget no eviction can trigger and we skip locking `as_map`
        // and allocating ~3,000 `LiveBlas` entries every frame.
        let alive = LEDGER.alive.load(Ordering::Relaxed);
        if alive <= budget {
            return;
        }
        let live: Vec<LiveBlas> = {
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            let mut by_buffer: HashMap<usize, LiveBlas> = HashMap::new();
            for (&key, entry) in map.iter() {
                if entry.kind != AsKind::Blas || key == 0 {
                    continue;
                }
                by_buffer
                    .entry(Arc::as_ptr(entry) as usize)
                    .or_insert_with(|| LiveBlas { keys: Vec::new(), bytes: entry.size })
                    .keys
                    .push(key);
            }
            by_buffer.into_values().collect()
        };
        let total: u64 = live.iter().map(|b| b.bytes).sum();
        if total <= budget {
            return;
        }
        let excess = total - budget / 100 * BLAS_EVICT_DOWN_TO;
        let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        let victims = lru.victims(frame, &live, excess, BLAS_EVICT_PER_FRAME, |k| waiting.contains(&k));
        if victims.is_empty() {
            return;
        }
        let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
        let mut gone = Vec::new();
        let mut victim_keys = std::collections::HashSet::new();
        for i in victims {
            let b = &live[i];
            victim_keys.extend(b.keys.iter().copied());
            let mut bytes = 0;
            for &key in &b.keys {
                if let Some(entry) = map.get(&key)
                    && entry.kind == AsKind::Blas
                {
                    if let Some(s) = &entry.slot {
                        s.memory.evicted.store(true, Ordering::Relaxed);
                        s.revoked.store(true, Ordering::Release);
                    }
                    bytes = entry.size;
                    gone.push(map.remove(&key));
                    lru.evict(key);
                    LRU[0].fetch_add(1, Ordering::Relaxed);
                }
            }
            LRU[1].fetch_add(bytes, Ordering::Relaxed);
        }
        drop(map);
        self.hide(|k| victim_keys.contains(&k));
        drop(lru);
        self.tlas_table_epoch.fetch_add(1, Ordering::Release);
        self.as_map_version.fetch_add(1, Ordering::Release);
        // (Dropped out of the locks: each structure retires past the fences.)
        drop(gone);
    }

    /// `bytes` of [`Work`] (16-byte aligned): a new piece when the one being
    /// filled is full. Its GPU address.
    fn work(&self, list: &HostList, work: &mut Work, bytes: u64) -> Option<u64> {
        let bytes = bytes.next_multiple_of(16);
        if let Some((buffer, va, cap)) = &work.piece
            && work.used + bytes <= *cap
        {
            let (buffer, at) = (buffer.clone(), va + work.used);
            work.used += bytes;
            if !work.touched.iter().any(|b| b.as_raw() == buffer.as_raw()) {
                work.touched.push(buffer);
            }
            return Some(at);
        }
        let size = bytes.max(4 << 20);
        let (buffer, va) = self.lease(list, size)?;
        work.piece = Some((buffer.clone(), va, LeasePool::<ID3D12Resource>::bucket(size)));
        work.used = bytes;
        work.touched.push(buffer);
        Some(va)
    }
    /// One of `SANITIZE_HLSL`'s copies: `count` threads from `src` (any
    /// 4-byte aligned card address) to `dst` (16-byte aligned).
    #[allow(clippy::too_many_arguments)]
    fn sanitize(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        work: &mut Work,
        which: u8,
        pso: &ID3D12PipelineState,
        src: u64,
        dst: u64,
        count: u32,
        limit: u32,
        mode: u32,
    ) {
        if !work.pre_synced {
            work.pre_synced = true;
            // Ensure prior compute/skinning UAV and copy writes to title VB/IB
            // shadow buffers are visible BEFORE `clamp_ib`/`copy_vb` reads them.
            if let Some(list7) = list.list.list7() {
                let gb = D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC_ALL_SHADING | D3D12_BARRIER_SYNC_COPY,
                    SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                    AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_COPY_DEST,
                    AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
                };
                let group = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &gb },
                };
                // SAFETY: open list; `gb` outlives the call.
                unsafe { list7.Barrier(&[group]) };
            } else {
                let uav_barrier = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    ..Default::default()
                };
                // SAFETY: open list.
                unsafe { list4.ResourceBarrier(&[uav_barrier]) };
            }
        }
        let params: [u32; 4] = [count, limit, (src & 15) as u32, mode];
        // SAFETY: open list; the source is a shadow kept on the list, the
        // destination a lease it holds; the title's binding is set again
        // after it (`bound`).
        unsafe {
            if work.sanitize_pso == 0 {
                list4.SetComputeRootSignature(&self.sanitize_root);
            }
            if work.sanitize_pso != which {
                list4.SetPipelineState(pso);
                work.sanitize_pso = which;
            }
            list4.SetComputeRoot32BitConstants(0, 4, params.as_ptr().cast(), 0);
            list4.SetComputeRootShaderResourceView(1, src & !15);
            list4.SetComputeRootUnorderedAccessView(2, dst);
            list4.Dispatch(count.div_ceil(64), 1, 1);
        }
    }

    /// A geometry that cannot be given, inactive in its place (NaN vertices
    /// or box), so the geometries after it keep their `GeometryIndex`.
    fn inactive_geometry(&self, triangles: bool, flags: u32) -> D3D12_RAYTRACING_GEOMETRY_DESC {
        SANITY[2].fetch_add(1, Ordering::Relaxed);
        // SAFETY: live resource.
        let at = unsafe { self.inactive.GetGPUVirtualAddress() };
        if triangles {
            D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32),
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: 0,
                        IndexFormat: DXGI_FORMAT_UNKNOWN,
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        IndexCount: 0,
                        VertexCount: 3,
                        IndexBuffer: 0,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: at, StrideInBytes: 12 },
                    },
                },
            }
        } else {
            D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32),
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    AABBs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                        AABBCount: 1,
                        AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: at + 64, StrideInBytes: 24 },
                    },
                },
            }
        }
    }

    /// Allocates or reuses a `HostAs` buffer for `console_va`.
    /// Never overwrites a buffer shared with a compacted/cloned copy
    /// (`aliased` for TLAS, `Arc::strong_count > 1` for BLAS).
    #[allow(clippy::too_many_arguments)]
    fn alloc_or_reuse_as(
        &self,
        console_va: u64,
        kind: AsKind,
        size: u64,
        allow_update: bool,
        base_flags: i32,
        update_scratch: u64,
        geom_keys: Vec<GeomKey>,
        num_descs: u32,
        force_new: bool,
        built_asking: u64,
        source_ranges: Vec<(u64, u64)>,
        had_inactive: bool,
    ) -> Option<Arc<HostAs>> {
        let need = size.max(256).next_multiple_of(256);
        if !force_new && built_asking == 0 {
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&console_va)
                && existing.kind == kind
                && existing.size >= need
                && if kind == AsKind::Tlas {
                    // TLASes are pinned by `tlas_map` and tracing command lists
                    // (`Arc::strong_count > 1`), and in-place rebuilds are
                    // synchronized by pre/post-TLAS barriers. Only `execute_copy`
                    // aliasing forbids in-place reuse.
                    !existing.aliased.load(Ordering::Acquire)
                } else {
                    existing.allow_update == allow_update
                        && existing.base_flags == base_flags
                        && existing.update_scratch == update_scratch
                        && existing.num_descs == num_descs
                        && existing.geom_keys == geom_keys
                        && !existing.aliased.load(Ordering::Acquire)
                        && !existing.is_revoked()
                        && existing.is_built()
                        && Arc::strong_count(existing) == 1
                        && existing.is_unreferenced_blas()
                }
            {
                return Some(existing.clone());
            }
        }
        // Round TLAS capacities to powers of two and BLAS capacities to WDDM
        // 64 KiB-floored half-step buckets so retired BLAS buffers recycle
        // cleanly through `blas_pool` without 16x undercounting or 2x waste.
        let alloc_size = if kind == AsKind::Tlas {
            // (4 MB, some 20,000 instances: one that grows takes a new
            // buffer, and lists in flight may read the slot that names it by
            // then, before it is built; VIctory-SandBar 4b2d4503.)
            need.next_power_of_two().max(4 << 20)
        } else {
            blas_bucket_size(need)
        };
        let recycled = if kind == AsKind::Blas {
            self.blas_pool.lock().unwrap_or_else(|e| e.into_inner()).take(alloc_size)
        } else {
            None
        };
        let buffer = match recycled {
            Some(buf) => buf,
            None => {
                let made = create_default_buffer(
                    &self.device,
                    alloc_size,
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
                )
                .ok()?;
                crate::host::name(&made, || match kind {
                    AsKind::Tlas => format!("hwrt TLAS {console_va:#x} ({alloc_size:#x})"),
                    AsKind::Blas => format!("hwrt BLAS {alloc_size:#x}"),
                });
                made
            }
        };
        // SAFETY: live resource.
        let gpu_va = unsafe { buffer.GetGPUVirtualAddress() };
        STATS[14].fetch_add(alloc_size, Ordering::Relaxed);
        let slot = (kind == AsKind::Blas).then(|| {
            Arc::new(BlasSlot {
                buffer: Some(buffer.clone()),
                bucket: alloc_size,
                memory: Arc::new(BlasMemory::new(alloc_size, &LEDGER)),
                built: AtomicBool::new(false),
                revoked: AtomicBool::new(false),
            })
        });
        let entry = Arc::new(HostAs {
            kind,
            buffer,
            gpu_va,
            size: alloc_size,
            reported_size: told_size(need),
            allow_update,
            base_flags,
            update_scratch,
            geom_keys,
            num_descs,
            aliased: AtomicBool::new(false),
            refs: Mutex::new(None),
            slot,
            built_asking,
            source_ranges,
            had_inactive,
        });
        let old_as: Option<Arc<HostAs>>;
        let mut old_tlas: Option<Arc<HostAs>> = None;
        let mut need_view_sync = false;
        let chosen: Arc<HostAs>;
        {
            let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
            if !force_new
                && kind == AsKind::Tlas
                && let Some(existing) = map.get(&console_va)
                && existing.kind == AsKind::Tlas
                && existing.size >= need
                && !existing.aliased.load(Ordering::Acquire)
            {
                // Another thin worker already allocated a suitable TLAS while
                // we were creating `buffer`: reuse it and drop our spare.
                chosen = existing.clone();
                old_as = Some(entry);
            } else {
                old_as = map.insert(console_va, entry.clone());
                if let Some(old) = &old_as {
                    old.revoke();
                }
                let replaced_tlas = old_as.as_ref().is_some_and(|old| old.kind == AsKind::Tlas);
                if kind == AsKind::Tlas {
                    // Mutate `tlas_map` while still holding `as_map.write()` so
                    // `as_map` and `tlas_map` can never diverge.
                    let mut tlas = self.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(slot) = tlas.iter_mut().find(|(va, _)| *va == console_va) {
                        old_tlas = Some(std::mem::replace(&mut slot.1, entry.clone()));
                    } else {
                        tlas.push((console_va, entry.clone()));
                    }
                    need_view_sync = true;
                } else if replaced_tlas {
                    let mut tlas = self.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(pos) = tlas.iter().position(|(va, _)| *va == console_va) {
                        old_tlas = Some(tlas.swap_remove(pos).1);
                    }
                    need_view_sync = true;
                }
                chosen = entry;
            }
        }
        // Refresh descriptor-heap TLAS slots BEFORE dropping replaced `HostAs`
        // so no live descriptor slot can ever observe retired `BlasRefs`.
        if need_view_sync {
            self.sync_tlas_views(console_va);
        }
        drop(old_as);
        drop(old_tlas);
        Some(chosen)
    }

    /// Populates `dst_ptr` (write-combined `UPLOAD` buffer of `cap` `[u64; 2]`
    /// slots) with a linear-probing `console_blas_va -> host_blas_va` hash
    /// table. Rebuilds the table in cached CPU RAM only when `as_map_version`
    /// changes, then issues one sequential write-only `memcpy` into WC memory.
    ///
    /// When `want_feedback` is `false` (75% of frames, `stamp == 0`), omits
    /// `queue.waiting` and `lru.evicted` `[c_va, 0]` dummy entries and skips
    /// scanning `active_slots` (a hash miss in `REMAP_HLSL` already outputs
    /// `VA = 0, InstanceMask = 0`), halving table capacity and WC upload bytes.
    ///
    /// Returns the BLASes the table names and the visible generation it was
    /// built for (the caller counts repeats and remembers what it published).
    fn fill_blas_table(
        &self,
        cap: u32,
        want_feedback: bool,
        dst_ptr: *mut [u64; 2],
    ) -> (Arc<BlasRefs>, u64) {
        let ver = self.as_map_version.load(Ordering::Acquire);
        let mut tables = self.blas_table.lock().unwrap_or_else(|e| e.into_inner());
        let cached = &mut tables[usize::from(want_feedback)];
        if cached.version != ver
            || cached.cap != cap
            || cached.entries.len() != cap as usize
            || cached.refs.is_none()
        {
            // Those waiting for their build, and those evicted (#3706):
            // host address 0, masked; an evicted one named is marked, and
            // built again. Reuse `cached.entries` in place and probe `queue`,
            // `lru`, and `shown` directly (zero temporary `HashSet` allocs).
            // Lock order: `blas_table` (held) -> `queue` -> `lru` -> `shown`.
            let cap_usize = cap as usize;
            cached.entries.resize(cap_usize, [0u64, 0u64]);
            cached.entries.fill([0u64, 0u64]);
            let mask = cap_usize - 1;
            let limit = (cap_usize * 3) / 4;
            let mut inserted = 0usize;
            let mut held: Vec<Arc<Shown>> = Vec::new();
            let mut active_slots = Vec::new();
            {
                let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                let lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
                let map = self.shown.read().unwrap_or_else(|e| e.into_inner());
                held.reserve(map.len());
                if want_feedback {
                    active_slots.reserve(map.len() + queue.waiting.len() + lru.evicted.len());
                }
                let mut put = |entries: &mut [[u64; 2]], key: u64, host: u64| -> bool {
                    if inserted >= limit {
                        return false;
                    }
                    let mut slot = (hash_u64(key) as usize) & mask;
                    for _ in 0..64 {
                        let cur = entries[slot][0];
                        if cur == key {
                            return false;
                        }
                        if cur == 0 {
                            entries[slot] = [key, host];
                            inserted += 1;
                            return true;
                        }
                        slot = (slot + 1) & mask;
                    }
                    false
                };
                for (&c_va, entry) in map.iter() {
                    if c_va == 0 {
                        continue;
                    }
                    if queue.waiting.contains(c_va) || lru.evicted.contains_key(&c_va) {
                        if want_feedback {
                            put(&mut cached.entries, c_va, 0);
                        }
                    } else if put(&mut cached.entries, c_va, entry.gpu_va) {
                        held.push(entry.clone());
                    }
                }
                if want_feedback {
                    for key in queue.waiting.keys() {
                        if key != 0 {
                            put(&mut cached.entries, key, 0);
                        }
                    }
                    for &key in lru.evicted.keys() {
                        if key != 0 {
                            put(&mut cached.entries, key, 0);
                        }
                    }
                }
            }
            if want_feedback {
                for (i, e) in cached.entries.iter().enumerate() {
                    if e[0] != 0 {
                        active_slots.push((i as u32, e[0]));
                    }
                }
            }
            cached.version = ver;
            cached.cap = cap;
            // The snapshot it replaces may still be held by TLASes: retired
            // with them.
            if let Some(old) = cached.refs.replace(Arc::new(BlasRefs {
                held,
                cap: cap_usize,
                active_slots,
            })) {
                retire(old);
            }
        }
        // SAFETY: `dst_ptr` points to `cap` writable `[u64; 2]` slots from
        // fresh upload memory held by a list (`plane_upload`) or claimed
        // (`PublishedTable`), which nothing else reads while it is written.
        unsafe {
            std::ptr::copy_nonoverlapping(cached.entries.as_ptr(), dst_ptr, cap as usize);
        }
        (cached.refs.clone().unwrap_or_default(), ver)
    }

    /// Counts a table fill and whether it repeats the visible generation the
    /// last fill (by another list) used: the deciding counter for whether
    /// publishing tables is worth anything, run in both arms. `generation` is the
    /// generation the fill resolved (a copy or a reuse of it).
    fn note_table_fill(&self, generation: TlasTableGen, use_id: u64) {
        let mut last = self.last_table_fill.lock().unwrap_or_else(|e| e.into_inner());
        if table_generation_repeats(*last, generation, use_id) {
            TABLE_STATS[5].fetch_add(1, Ordering::Relaxed);
        }
        *last = Some((generation, use_id));
    }

    /// Claims a published table for a build: it must hold this generation,
    /// fit the build's capacity, use its feedback layout, and no submission
    /// may still name it (so the submission-time refill of another generation
    /// can write it in place). It stays out of the cache until its fill
    /// publishes it again.
    fn claim_published_table(
        &self,
        version: u64,
        cap: u32,
        want_feedback: bool,
    ) -> Option<PublishedTable> {
        let finished = crate::host::submissions().1;
        let mut cache = self.blas_tables.lock().unwrap_or_else(|e| e.into_inner());
        let shapes: Vec<PublishedShape> = cache
            .iter()
            .map(|t| PublishedShape {
                generation: t.generation,
                used_started: t.used_started,
            })
            .collect();
        let at = claim_published(
            &shapes,
            TableClaimQuery {
                version,
                cap,
                want_feedback,
                finished,
            },
        )?;
        Some(cache.remove(at))
    }

    /// Publishes a filled table for later builds with the same visible
    /// generation and feedback layout, letting go of retained tables past the
    /// count and byte caps. A table let go is retired past the fences, so it
    /// is never freed under a list in flight; one too big to retain is simply
    /// let go.
    fn publish_tlas_table(&self, mut table: PublishedTable) {
        table.used_started = crate::host::submissions().0;
        let bytes = table.generation.bytes();
        if !table_cache_admits(bytes) {
            drop(table);
            return;
        }
        let mut dropped = Vec::new();
        {
            let mut cache = self.blas_tables.lock().unwrap_or_else(|e| e.into_inner());
            let shapes: Vec<PublishedShape> = cache
                .iter()
                .map(|t| PublishedShape {
                    generation: t.generation,
                    used_started: t.used_started,
                })
                .collect();
            let finished = crate::host::submissions().1;
            for at in table_cache_victims(&shapes, bytes, finished).into_iter().rev() {
                dropped.push(cache.remove(at));
            }
            cache.push(table);
        }
        drop(dropped);
    }

    /// Records a TLAS build's table the old way: a fresh `plane_upload` buffer
    /// whose submission-time fill copies the cached table into it and pins the
    /// exact BLASes to each TLAS sharing it. The off arm of
    /// [`blas_table_cache_enabled`], and the fallback when a published table's
    /// buffer cannot be made. Returns the capacity, the buffer and the shared
    /// `given` slot, or `None` when no upload memory could be made.
    fn record_upload_tlas_table(
        &self,
        list: &HostList,
        spec: TlasTableSpec,
        tlas_targets: Arc<Mutex<Vec<Arc<HostAs>>>>,
        given: Arc<Mutex<Option<Arc<BlasRefs>>>>,
        filled: Arc<AtomicBool>,
    ) -> Option<(u32, ID3D12Resource, Arc<Mutex<Option<Arc<BlasRefs>>>>)> {
        let TlasTableSpec {
            use_id,
            want_feedback,
            cap,
            ..
        } = spec;
        let table_bytes = u64::from(cap) * 16;
        let targets_fill = tlas_targets.clone();
        let given_fill = given.clone();
        let filled_mark = filled.clone();
        let table_buf = list.plane_upload(table_bytes, (0, 0), move |dst_ptr| {
            let Some(mgr) = manager() else { return };
            filled_mark.store(true, Ordering::Release);
            {
                let mut last = mgr.last_tlas_table.lock().unwrap_or_else(|e| e.into_inner());
                if last.as_ref().is_some_and(|t| t.spec.use_id == use_id) {
                    *last = None;
                }
            }
            let t0 = std::time::Instant::now();
            let fill_started = std::time::Instant::now();
            let (refs, version) = mgr.fill_blas_table(cap, want_feedback, dst_ptr as *mut [u64; 2]);
            TABLE_STATS[0].fetch_add(1, Ordering::Relaxed);
            TABLE_STATS[1].fetch_add(table_bytes, Ordering::Relaxed);
            TABLE_STATS[2].fetch_add(fill_started.elapsed().as_micros() as u64, Ordering::Relaxed);
            mgr.note_table_fill(
                TlasTableGen {
                    version,
                    cap,
                    want_feedback,
                },
                use_id,
            );
            if want_feedback {
                *given_fill.lock().unwrap_or_else(|e| e.into_inner()) = Some(refs.clone());
            }
            bind_table_refs(targets_fill.clone(), refs);
            STATS[13].fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
        })?;
        *self.last_tlas_table.lock().unwrap_or_else(|e| e.into_inner()) = Some(ListTlasTable {
            spec,
            table_buf: table_buf.clone(),
            tlas_targets,
            given: given.clone(),
            filled,
        });
        Some((cap, table_buf, given))
    }

    /// Records a TLAS build's table the cache way: claims a published table
    /// (or makes a fresh upload buffer) at recording time, names it in the
    /// command list, and resolves the visible generation at submission in
    /// [`fill_cached_tlas_table`], which reuses its bytes when the generation
    /// and feedback layout did not move or refills them in place when they
    /// did. Returns the capacity, the buffer and the shared `given` slot, or
    /// `None` when no upload memory could be made (the caller falls back to
    /// [`Self::record_upload_tlas_table`]).
    fn record_cached_tlas_table(
        &self,
        list: &HostList,
        spec: TlasTableSpec,
        tlas_targets: Arc<Mutex<Vec<Arc<HostAs>>>>,
        given: Arc<Mutex<Option<Arc<BlasRefs>>>>,
        filled: Arc<AtomicBool>,
    ) -> Option<(u32, ID3D12Resource, Arc<Mutex<Option<Arc<BlasRefs>>>>)> {
        let version = self.as_map_version.load(Ordering::Acquire);
        let (table, cap) = match self.claim_published_table(version, spec.cap, spec.want_feedback) {
            Some(claimed) => {
                let cap = claimed.generation.cap;
                (claimed, cap)
            }
            None => {
                let bytes = u64::from(spec.cap) * 16;
                let host = host()?;
                let (buffer, data) = host.upload_buffer(bytes)?;
                // Generation 0: never reused, filled at submission.
                let table = PublishedTable {
                    generation: TlasTableGen {
                        version: 0,
                        cap: spec.cap,
                        want_feedback: spec.want_feedback,
                    },
                    buffer: std::mem::ManuallyDrop::new(buffer),
                    data: data.cast(),
                    refs: None,
                    used_started: 0,
                };
                (table, spec.cap)
            }
        };
        let buffer = (*table.buffer).clone();
        let slot = Arc::new(Mutex::new(Some(table)));
        let fill_slot = slot.clone();
        let fill_targets = tlas_targets.clone();
        let fill_given = given.clone();
        let fill_filled = filled.clone();
        let fill_use_id = spec.use_id;
        let want_feedback = spec.want_feedback;
        // The generation is resolved at submission, in the same order as the
        // deferred visibility changes recorded before this build.
        list.defer_host(move || {
            fill_cached_tlas_table(
                cap,
                want_feedback,
                fill_use_id,
                fill_slot.clone(),
                fill_targets.clone(),
                fill_given.clone(),
                fill_filled.clone(),
            );
        });
        *self.last_tlas_table.lock().unwrap_or_else(|e| e.into_inner()) = Some(ListTlasTable {
            // The buffer's capacity, not the request's: later builds on this
            // list share it under its own hash mask.
            spec: TlasTableSpec { cap, ..spec },
            table_buf: buffer.clone(),
            tlas_targets,
            given: given.clone(),
            filled,
        });
        Some((cap, buffer, given))
    }

    /// What top levels submitted from `list` on may name at these console
    /// addresses: from when `list` is submitted, behind what is recorded in
    /// it so far.
    fn show(&self, list: &HostList, items: Vec<(u64, Arc<Shown>)>) {
        if items.is_empty() {
            return;
        }
        self.tlas_table_epoch.fetch_add(1, Ordering::Release);
        list.defer_host(move || {
            let Some(mgr) = manager() else { return };
            let mut old = Vec::new();
            let mut changed = false;
            {
                let mut shown = mgr.shown.write().unwrap_or_else(|e| e.into_inner());
                for (va, new) in &items {
                    if new.is_revoked() {
                        continue;
                    }
                    new.mark_built();
                    if shown.get(va).is_some_and(|s| s.gpu_va == new.gpu_va) {
                        continue;
                    }
                    changed = true;
                    old.extend(shown.insert(*va, new.clone()));
                }
            }
            if changed {
                mgr.as_map_version.fetch_add(1, Ordering::Release);
            }
            if !old.is_empty() {
                retire(old);
            }
        });
    }

    /// From when `list` is submitted, top levels are given for `dest` what
    /// they are for `src` then.
    fn show_copy(&self, list: &HostList, dest: u64, src: u64) {
        self.tlas_table_epoch.fetch_add(1, Ordering::Release);
        list.defer_host(move || {
            let Some(mgr) = manager() else { return };
            let mut shown = mgr.shown.write().unwrap_or_else(|e| e.into_inner());
            let Some(new) = shown.get(&src).cloned() else {
                return;
            };
            if new.is_revoked() {
                return;
            }
            if shown.get(&dest).is_some_and(|s| s.gpu_va == new.gpu_va) {
                return;
            }
            let old = shown.insert(dest, new);
            drop(shown);
            mgr.as_map_version.fetch_add(1, Ordering::Release);
            if let Some(old) = old {
                retire(old);
            }
        });
    }

    /// Removes a single guest BLAS VA from `shown` in O(1) and retires its host
    /// buffer safely behind active GPU fences.
    fn hide_single(&self, key: u64) -> bool {
        let old = {
            let mut shown = self.shown.write().unwrap_or_else(|e| e.into_inner());
            shown.remove(&key)
        };
        if let Some(entry) = old {
            self.tlas_table_epoch.fetch_add(1, Ordering::Release);
            retire(entry);
            true
        } else {
            false
        }
    }

    /// No top level names these addresses any more.
    fn hide(&self, gone: impl Fn(u64) -> bool) {
        let mut shown = self.shown.write().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<u64> = shown.keys().copied().filter(|&k| gone(k)).collect();
        let old: Vec<Arc<Shown>> = keys.iter().filter_map(|k| shown.remove(k)).collect();
        drop(shown);
        if !old.is_empty() {
            self.tlas_table_epoch.fetch_add(1, Ordering::Release);
            retire(old);
        }
    }

    /// Looks up or decodes a title meshlet index buffer (`IndexFormat == 53`)
    /// into a cached host `UPLOAD` buffer (in system RAM under `no_upload_hvv`),
    /// avoiding repeated CPU decodes on per-frame skinned BLAS updates.
    /// With [`meshlet_check`] a decode found is used only while title memory
    /// holds the bytes it came from, else decoded again in its place. Also
    /// gives the stamp of the bytes decoded (0 without the check), which a
    /// refit must find the same.
    fn cached_meshlet_ib(
        &self,
        list: &HostList,
        ib_va: u64,
        icount: u32,
        vertex_count: u32,
        flip_winding: bool,
    ) -> Option<(u64, u32, u64)> {
        let ib_aligned = ib_va & !3;
        let key = (ib_aligned, icount, vertex_count, flip_winding);
        let frame = crate::frame::current();
        let found = {
            let cache = self.decoded_ibs.read().unwrap_or_else(|e| e.into_inner());
            cache.get(&key).cloned()
        };
        if let Some(entry) = found {
            // The title writes a meshlet buffer before it records the builds
            // that read it, not between two of a frame: one look a frame.
            // Streamed static IBs inside `g_root_cbv0_remap_dst`
            // (`PAGE_GRAPHICS_READONLY`) are immutable until unmapped
            // (`forget_geometry_range`), so they skip both the 16-byte header
            // read and the periodic full-buffer re-hash.
            let still = if !meshlet_check() {
                if entry.checked_at.load(Ordering::Relaxed) != frame {
                    entry.checked_at.store(frame, Ordering::Relaxed);
                }
                true
            } else if is_stream_readonly_va(ib_aligned) || entry.checked_at.load(Ordering::Relaxed) == frame {
                if entry.checked_at.load(Ordering::Relaxed) != frame {
                    entry.checked_at.store(frame, Ordering::Relaxed);
                }
                MESHLET_LOOKS[0].fetch_add(1, Ordering::Relaxed);
                true
            } else if !meshlet_check_always()
                && crate::watch::unchanged_by_bits(
                    ib_aligned as usize,
                    ib_aligned.saturating_add(entry.source) as usize,
                    entry.checked_asking.load(Ordering::Acquire),
                )
            {
                entry.checked_at.store(frame, Ordering::Relaxed);
                MESHLET_LOOKS[0].fetch_add(1, Ordering::Relaxed);
                true
            } else {
                let need_full = meshlet_check_always()
                    || frame.saturating_sub(entry.full_checked_at.load(Ordering::Relaxed))
                        >= MESHLET_FULL_RECHECK_FRAMES;
                let check_asking = if need_full { crate::watch::next_asking() } else { 0 };
                let header_ok = title_bytes_fixed::<16>(ib_aligned) == Some(entry.head16);
                let ok = header_ok
                    && (!need_full || meshlet_stamp(ib_va, entry.source) == Some(entry.stamp));
                if ok {
                    entry.checked_at.store(frame, Ordering::Relaxed);
                    if need_full {
                        entry.full_checked_at.store(frame, Ordering::Relaxed);
                        entry.checked_asking.store(check_asking, Ordering::Release);
                    }
                    MESHLET_LOOKS[1].fetch_add(1, Ordering::Relaxed);
                    true
                } else {
                    MESHLET_LOOKS[2].fetch_add(1, Ordering::Relaxed);
                    false
                }
            };
            if still {
                list.keep(&entry.slab.buffer);
                return Some((entry.gpu_va, entry.icount, entry.stamp));
            }
        }
        let decode_asking = crate::watch::next_asking();
        let head16 = title_bytes_fixed::<16>(ib_aligned)?;
        let mut bytes = Vec::new();
        let (_, decoded_icount, source, stamp) =
            decode_title_meshlet_ib(ib_va, icount, vertex_count, flip_winding, true, &mut bytes)?;
        STATS[15].fetch_add(bytes.len() as u64, Ordering::Relaxed);
        let (slab, gpu_va, new_slab) = self
            .upload_slabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alloc(&self.device, &bytes)?;
        let entry = Arc::new(DecodedIb {
            slab,
            gpu_va,
            icount: decoded_icount,
            source,
            head16,
            stamp,
            checked_at: AtomicU64::new(frame),
            full_checked_at: AtomicU64::new(frame),
            checked_asking: AtomicU64::new(decode_asking),
        });
        list.keep(&entry.slab.buffer);
        let ret = (entry.gpu_va, entry.icount, entry.stamp);
        let mut evicted: Vec<Arc<DecodedIb>> = Vec::new();
        {
            let mut cache = self.decoded_ibs.write().unwrap_or_else(|e| e.into_inner());
            if new_slab || cache.len() >= DECODED_IB_MAX {
                let stale_before = frame.saturating_sub(DECODED_IB_STALE_FRAMES);
                cache.retain(|_, v| {
                    if v.checked_at.load(Ordering::Relaxed) < stale_before {
                        evicted.push(v.clone());
                        false
                    } else {
                        true
                    }
                });
                evicted.extend(Self::sweep_decoded_ib_slabs(
                    &mut cache,
                    UPLOAD_SLAB_MAX_BYTES,
                    (UPLOAD_SLAB_MAX_BYTES * 3) / 4,
                    DECODED_IB_MAX,
                ));
            }
            // (In place of a decode of bytes title memory no longer holds.)
            if let Some(old) = cache.insert(key, entry) {
                evicted.push(old);
            }
        }
        drop(evicted);
        STATS[9].fetch_add(1, Ordering::Relaxed);
        Some(ret)
    }

    fn sweep_decoded_ib_slabs(
        cache: &mut TrackedBTree<(u64, u32, u32, bool), Arc<DecodedIb>>,
        max_bytes: u64,
        target_bytes: u64,
        max_entries: usize,
    ) -> Vec<Arc<DecodedIb>> {
        let mut by_slab: HashMap<u64, (u64, usize)> = HashMap::new();
        for v in cache.values() {
            let e = by_slab.entry(v.slab.id).or_insert((v.slab.size, 0));
            e.1 += 1;
        }
        let slabs: Vec<(u64, u64, usize)> = by_slab
            .into_iter()
            .map(|(id, (bytes, count))| (id, bytes, count))
            .collect();
        let victims = choose_victim_slabs(&slabs, max_bytes, target_bytes, cache.len(), max_entries);
        if victims.is_empty() {
            return Vec::new();
        }
        let mut evicted = Vec::new();
        cache.retain(|_, v| {
            if victims.contains(&v.slab.id) {
                evicted.push(v.clone());
                false
            } else {
                true
            }
        });
        evicted
    }

    fn prebuild_info(
        &self,
        key: PrebuildKey,
        inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    ) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO {
        if let Some(&hit) = self.prebuild_cache.read().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return hit;
        }
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: valid inputs and out pointer.
        unsafe {
            self.device5
                .GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info);
        }
        let mut cache = self.prebuild_cache.write().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= PREBUILD_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, info);
        info
    }

    fn emit_blas_wave(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        wave: &mut Vec<ReadyBlas<'_>>,
        wave_scratch: u64,
        wave_scratch_buf: &mut Option<(ID3D12Resource, u64, u64)>,
    ) {
        if wave.is_empty() {
            return;
        }
        // Reuse one scratch lease across serialized waves on this `HostList`:
        // every wave ends with a full `BUILD_AS -> BUILD_AS` barrier so
        // consecutive waves never overlap on the GPU, avoiding 16x 32 MiB
        // scratch buffer pile-ups during BLAS bursts.
        let (scratch_res, scratch_base) = match wave_scratch_buf {
            Some((res, va, cap)) if *cap >= wave_scratch => (res.clone(), *va),
            _ => {
                let bucket = LeasePool::<ID3D12Resource>::bucket(wave_scratch);
                let Some((res, va)) = self.lease(list, wave_scratch) else {
                    wave.clear();
                    return;
                };
                *wave_scratch_buf = Some((res.clone(), va, bucket));
                (res, va)
            }
        };
        let list7 = list.list.list7();
        let mut uav_barriers: Vec<D3D12_RESOURCE_BARRIER> = if list7.is_none() {
            let mut v = Vec::with_capacity(wave.len() + 1);
            v.push(uav_barrier_for(&scratch_res));
            v
        } else {
            Vec::new()
        };

        for r in wave.iter() {
            list.keep(&r.dest_as.buffer);
            if list7.is_none() {
                uav_barriers.push(uav_barrier_for(&r.dest_as.buffer));
            }
            if let Some(ref src) = r.src_as {
                list.keep(&src.buffer);
            }
            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                Flags: r.flags,
                NumDescs: r.geoms.len() as u32,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    pGeometryDescs: r.geoms.as_ptr(),
                },
            };

            // SAFETY: open list, live resources kept on `list`, disjoint scratch slices.
            unsafe {
                list4.BuildRaytracingAccelerationStructure(
                    &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                        DestAccelerationStructureData: r.dest_as.gpu_va,
                        Inputs: inputs,
                        SourceAccelerationStructureData: r.source_gpu_va,
                        ScratchAccelerationStructureData: scratch_base + r.scratch_off,
                    },
                    None,
                );
            }
        }
        // Complete all concurrent BLAS builds/refits in this wave without
        // draining unrelated graphics/compute work in flight. Include AS_WRITE
        // and UNORDERED_ACCESS in AccessAfter so subsequent waves/refits see
        // prior builds (WAW) as well as shading/TLAS reads (RAW).
        if let Some(list7) = list7 {
            let sync_after = D3D12_BARRIER_SYNC_ALL_SHADING
                | D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
                | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE
                | D3D12_BARRIER_SYNC_EMIT_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO;
            let gb = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
                SyncAfter: sync_after,
                AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
                    | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
                    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
                    | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            };
            let group = D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &gb },
            };
            // SAFETY: open list; `gb` outlives the call.
            unsafe { list7.Barrier(&[group]) };
        } else {
            // SAFETY: open list, every `dest_as.buffer` is kept on `list`.
            unsafe { list4.ResourceBarrier(&uav_barriers) };
        }
        STATS[11].fetch_add(1, Ordering::Relaxed);

        let show_items: Vec<(u64, Arc<Shown>)> = {
            let shown = self.shown.read().unwrap_or_else(|e| e.into_inner());
            wave.iter()
                .filter(|r| {
                    !(r.reused_in_place
                        && shown
                            .get(&r.console_va)
                            .is_some_and(|s| s.gpu_va == r.dest_as.gpu_va))
                })
                .map(|r| (r.console_va, r.dest_as.shown()))
                .collect()
        };
        self.show(list, show_items);
        let mut builds = 0u64;
        let mut refits = 0u64;
        let mut fallbacks = 0u64;
        for r in wave.drain(..) {
            if !r.postbuild.is_empty() {
                self.emit_postbuild(list, list4, r.dest_as.gpu_va, r.dest_as.reported_size, r.postbuild);
            }
            if r.is_refit {
                refits += 1;
            } else if r.was_update_req {
                fallbacks += 1;
            } else {
                builds += 1;
            }
        }
        if builds > 0 {
            STATS[0].fetch_add(builds, Ordering::Relaxed);
        }
        if refits > 0 {
            STATS[1].fetch_add(refits, Ordering::Relaxed);
        }
        if fallbacks > 0 {
            STATS[10].fetch_add(fallbacks, Ordering::Relaxed);
        }
    }

    fn flush_blas_batch(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        stage: &mut Vec<u8>,
        prepared: &mut Vec<PreparedBlas<'_>>,
        work: &mut Work,
        wave_scratch_buf: &mut Option<(ID3D12Resource, u64, u64)>,
    ) {
        if prepared.is_empty() {
            stage.clear();
            return;
        }
        // The sanitised copies, written by `SANITIZE_HLSL` in unordered
        // access, are read by the builds as their inputs: readable for them
        // (the transition waits for the writes), unordered access again after.
        let touched = std::mem::take(&mut work.touched);
        let to_read: Vec<D3D12_RESOURCE_BARRIER> = touched
            .iter()
            .map(|b| {
                crate::host::transition(
                    b,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                )
            })
            .collect();
        if !to_read.is_empty() {
            // SAFETY: open list, pieces the list holds.
            unsafe { list4.ResourceBarrier(&to_read) };
        }
        self.flush_blas_waves(list, list4, stage, prepared, wave_scratch_buf);
        let to_uav: Vec<D3D12_RESOURCE_BARRIER> = touched
            .iter()
            .map(|b| {
                crate::host::transition(
                    b,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )
            })
            .collect();
        if !to_uav.is_empty() {
            // SAFETY: as above.
            unsafe { list4.ResourceBarrier(&to_uav) };
        }
        work.sanitize_pso = 0;
    }

    fn flush_blas_waves(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        stage: &mut Vec<u8>,
        prepared: &mut Vec<PreparedBlas<'_>>,
        wave_scratch_buf: &mut Option<(ID3D12Resource, u64, u64)>,
    ) {
        let stage_base = if !stage.is_empty() {
            let bytes = std::mem::take(stage);
            let len = bytes.len() as u64;
            let Some(buf) = list.plane_upload(len, (0, 0), move |dst| {
                // SAFETY: `plane_upload` allocated `len` writable bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
                }
            }) else {
                prepared.clear();
                return;
            };
            list.keep(&buf);
            // SAFETY: live upload buffer kept on `list`.
            unsafe { buf.GetGPUVirtualAddress() }
        } else {
            0
        };

        // Ensure prior skinning/compute writes to VBs/IBs, prior BLAS builds,
        // and any in-flight `TraceRayInline` reads of in-place reused BLAS
        // buffers (WAR!) complete before this batch builds/refits into them.
        if let Some(list7) = list.list.list7() {
            let gb = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL_SHADING
                    | D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
                    | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE
                    | D3D12_BARRIER_SYNC_EMIT_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO,
                SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
                AccessBefore: D3D12_BARRIER_ACCESS_SHADER_RESOURCE
                    | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
                    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
                    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
                AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE
                    | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
                    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
                    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
            };
            let group = D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &gb },
            };
            // SAFETY: open list; `gb` outlives the call.
            unsafe { list7.Barrier(&[group]) };
        } else {
            let uav_barrier = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                ..Default::default()
            };
            // SAFETY: open list.
            unsafe { list4.ResourceBarrier(&[uav_barrier]) };
        }

        const ALLOW_UPDATE: i32 =
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0;
        const ALLOW_COMPACT: i32 =
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0;
        const PERFORM_UPDATE: i32 =
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;
        // Cap per-wave scratch at 32 MiB so huge static rehydrate bursts stay
        // VRAM-friendly while per-frame dynamic refit batches run in 1 wave.
        const MAX_WAVE_SCRATCH: u64 = 32 << 20;

        let refit_on = blas_refit_enabled();
        let mut wave: Vec<ReadyBlas<'_>> = Vec::with_capacity(prepared.len());
        let mut wave_scratch = 0u64;

        for pb in prepared.drain(..) {
            let mut host_geoms = pb.geoms;
            if stage_base != 0 {
                for (gi, kind) in pb.patches {
                    // SAFETY: patched entries are always `TRIANGLES` descriptors.
                    let tri = unsafe { &mut host_geoms[gi].Anonymous.Triangles };
                    match kind {
                        1 => tri.VertexBuffer.StartAddress += stage_base,
                        2 => tri.IndexBuffer += stage_base,
                        3 => tri.Transform3x4 += stage_base,
                        _ => {}
                    }
                }
            }
            let geom_keys = geom_keys_from_descs(&host_geoms, &pb.topology);
            // If the title requested PERFORM_UPDATE, ensure ALLOW_UPDATE is set
            // so even a first-time fallback rebuild is refittable on subsequent frames.
            let mut cur_base_flags = pb.flags.0 & !PERFORM_UPDATE;
            if pb.was_update_req {
                cur_base_flags |= ALLOW_UPDATE;
            }

            // Attempt a spec-compliant DXR 1.1 BLAS PERFORM_UPDATE refit when
            // source exists with ALLOW_UPDATE, identical base flags, and exact
            // geometry topology parity (no PrebuildInfo COM call needed!).
            struct RefitMatch {
                src: Arc<HostAs>,
                dst: Arc<HostAs>,
                flags: i32,
                scratch: u64,
                reused: bool,
            }
            let refit_match: Option<RefitMatch> = if pb.was_update_req
                && refit_on
                && pb.source_va != 0
            {
                enum RefitPlan {
                    Ready(Arc<HostAs>, Arc<HostAs>, i32, u64),
                    AllocDest(Arc<HostAs>),
                    None,
                }
                let plan = {
                    let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(src_entry) = map.get(&pb.source_va)
                        && src_entry.kind == AsKind::Blas
                        && src_entry.is_built()
                        && !src_entry.is_revoked()
                        && src_entry.allow_update
                        && src_entry.update_scratch > 0
                        && (cur_base_flags & !ALLOW_COMPACT)
                            == (src_entry.base_flags & !ALLOW_COMPACT)
                        && src_entry.geom_keys == geom_keys
                    {
                        let uf = src_entry.base_flags | PERFORM_UPDATE;
                        let us = src_entry.update_scratch;
                        if pb.fresh {
                            // Never over a structure top levels name.
                            RefitPlan::AllocDest(src_entry.clone())
                        } else if pb.dest_va == pb.source_va
                            && !src_entry.aliased.load(Ordering::Acquire)
                            && Arc::strong_count(src_entry) == 1
                        {
                            let a = src_entry.clone();
                            RefitPlan::Ready(a.clone(), a, uf, us)
                        } else if let Some(dst_entry) = map.get(&pb.dest_va)
                            && dst_entry.kind == AsKind::Blas
                            && dst_entry.gpu_va != src_entry.gpu_va
                            && dst_entry.size >= src_entry.size
                            && dst_entry.allow_update == src_entry.allow_update
                            && dst_entry.base_flags == src_entry.base_flags
                            && dst_entry.update_scratch == src_entry.update_scratch
                            && dst_entry.geom_keys == src_entry.geom_keys
                            && !dst_entry.aliased.load(Ordering::Acquire)
                            && !dst_entry.is_revoked()
                            && dst_entry.is_built()
                            && Arc::strong_count(dst_entry) == 1
                            && dst_entry.is_unreferenced_blas()
                        {
                            RefitPlan::Ready(src_entry.clone(), dst_entry.clone(), uf, us)
                        } else {
                            RefitPlan::AllocDest(src_entry.clone())
                        }
                    } else {
                        RefitPlan::None
                    }
                };
                match plan {
                    RefitPlan::Ready(src, dst, flags, scratch) => Some(RefitMatch {
                        src,
                        dst,
                        flags,
                        scratch,
                        reused: true,
                    }),
                    RefitPlan::AllocDest(src) => self
                        .alloc_or_reuse_as(
                            pb.dest_va,
                            AsKind::Blas,
                            src.size,
                            src.allow_update,
                            src.base_flags,
                            src.update_scratch,
                            src.geom_keys.clone(),
                            src.num_descs,
                            true,
                            0,
                            Vec::new(),
                            false,
                        )
                        .map(|dst| {
                            let flags = src.base_flags | PERFORM_UPDATE;
                            let scratch = src.update_scratch;
                            RefitMatch {
                                src,
                                dst,
                                flags,
                                scratch,
                                reused: false,
                            }
                        }),
                    RefitPlan::None => None,
                }
            } else {
                None
            };

            let (ready_flags, dest_as, src_as, source_gpu_va, scratch_need, is_refit, reused_in_place) =
                if let Some(rm) = refit_match {
                    let src_va = rm.src.gpu_va;
                    (
                        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(rm.flags),
                        rm.dst,
                        Some(rm.src),
                        src_va,
                        rm.scratch,
                        true,
                        rm.reused,
                    )
                } else {
                    let build_flags =
                        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(cur_base_flags);
                    let allow_update = (cur_base_flags & ALLOW_UPDATE) != 0;
                    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                        Flags: build_flags,
                        NumDescs: host_geoms.len() as u32,
                        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                            pGeometryDescs: host_geoms.as_ptr(),
                        },
                    };
                    let info = self.prebuild_info(prebuild_blas_key(cur_base_flags, &host_geoms), &inputs);
                    let update_scratch = if allow_update {
                        info.UpdateScratchDataSizeInBytes
                    } else {
                        0
                    };
                    let Some(dest_as) = self.alloc_or_reuse_as(
                        pb.dest_va,
                        AsKind::Blas,
                        info.ResultDataMaxSizeInBytes,
                        allow_update,
                        cur_base_flags,
                        update_scratch,
                        geom_keys,
                        host_geoms.len() as u32,
                        pb.fresh,
                        pb.built_asking,
                        pb.source_ranges,
                        pb.had_inactive,
                    ) else {
                        continue;
                    };
                    (
                        build_flags,
                        dest_as,
                        None,
                        0,
                        info.ScratchDataSizeInBytes,
                        false,
                        false,
                    )
                };

            let need_aligned = scratch_need.max(256).next_multiple_of(256);
            let dest_gpu = dest_as.gpu_va;
            let hazard = wave.iter().any(|w| {
                w.dest_as.gpu_va == dest_gpu
                    || (source_gpu_va != 0 && w.dest_as.gpu_va == source_gpu_va)
                    || (w.source_gpu_va != 0 && w.source_gpu_va == dest_gpu)
            });
            if !wave.is_empty() && (hazard || wave_scratch + need_aligned > MAX_WAVE_SCRATCH) {
                self.emit_blas_wave(list, list4, &mut wave, wave_scratch, wave_scratch_buf);
                wave_scratch = 0;
            }
            let scratch_off = wave_scratch;
            wave_scratch += need_aligned;
            wave.push(ReadyBlas {
                console_va: pb.dest_va,
                was_update_req: pb.was_update_req,
                is_refit,
                reused_in_place,
                flags: ready_flags,
                geoms: host_geoms,
                dest_as,
                src_as,
                source_gpu_va,
                scratch_off,
                postbuild: pb.postbuild,
            });
        }
        self.emit_blas_wave(list, list4, &mut wave, wave_scratch, wave_scratch_buf);
    }

    /// What a BLAS request costs ([`Budget`]): a refit only when its source
    /// can be refitted.
    fn job_of(&self, b: &OwnedBuild) -> BlasJob {
        if b.is_rehydrate {
            return BlasJob::Rehydrate;
        }
        let update = b.flags & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32 != 0;
        if update && b.source_va != 0 && blas_refit_enabled() {
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            if map.get(&b.source_va).is_some_and(|e| e.kind == AsKind::Blas && e.allow_update) {
                return BlasJob::Refit;
            }
        }
        BlasJob::Build
    }

    /// The BLAS requests `new` (in the title's order) within the frame's
    /// budget, after those waiting from earlier frames (oldest first); the
    /// rest waits ([`Backlog`]), its instances masked in the TLAS meanwhile.
    /// A request with postbuild info is never deferred (the title reads it).
    /// Given in chunks, each behind a DRED marker naming its counts.
    fn blas_work(&self, list: &HostList, bound: &mut bool, new: Vec<OwnedBuild>) {
        let mut go: Vec<(OwnedBuild, BlasJob, u64)> = Vec::new();
        let frame = crate::frame::current();
        let moved = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let BlasQueue { budget, waiting } = &mut *q;
            let mut moved = false;
            if let Some((given, deferred)) = budget.roll(frame) {
                BUDGET[6].fetch_max(u64::from(given), Ordering::Relaxed);
                BUDGET[7].fetch_max(u64::from(deferred), Ordering::Relaxed);
                if !waiting.is_empty() {
                    BUDGET[3].fetch_add(1, Ordering::Relaxed);
                }
                // Once a frame (#3706): the evicted BLASes an instance named
                // wait for their build again, behind those waiting; then,
                // past the BLAS budget, the least recently named go.
                let wanted = self.lru.lock().unwrap_or_else(|e| e.into_inner()).take_wanted();
                for (key, recipe) in wanted {
                    LRU[3].fetch_add(1, Ordering::Relaxed);
                    let (job, bytes) = (self.job_of(&recipe), input_bytes(&recipe));
                    moved |= waiting.push(key, recipe, job, bytes);
                }
                let held: std::collections::HashSet<u64> = waiting.keys().collect();
                self.evict_over_budget(frame, &held);
            }
            let mut taken: HashMap<u64, usize> = HashMap::new();
            for (key, mut b, job) in waiting.take(budget) {
                b.deferred = true;
                moved = true;
                taken.insert(key, go.len());
                let bytes = input_bytes(&b);
                go.push((b, job, bytes));
            }
            let mut pending: Vec<OwnedBuild> = Vec::with_capacity(new.len());
            {
                // Lock order: `queue` (held) -> `lru` -> `as_map` -> `shown`.
                let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
                let dedup_on = rehydrate_dedup_enabled()
                    && new
                        .iter()
                        .any(|b| b.is_rehydrate && !b.is_tlas && b.dest_va != 0 && b.postbuild.is_empty());
                let map = dedup_on.then(|| self.as_map.read().unwrap_or_else(|e| e.into_inner()));
                let shown = dedup_on.then(|| self.shown.read().unwrap_or_else(|e| e.into_inner()));
                let mut touched: std::collections::HashSet<u64> = std::collections::HashSet::new();
                for b in new {
                    if b.dest_va == 0 || b.is_tlas {
                        continue;
                    }
                    let key = b.dest_va;
                    if dedup_on
                        && b.is_rehydrate
                        && b.postbuild.is_empty()
                        && !taken.contains_key(&key)
                        && !waiting.contains(key)
                        && !touched.contains(&key)
                        && !lru.evicted.contains_key(&key)
                    {
                        let map = map.as_ref().unwrap();
                        let shown = shown.as_ref().unwrap();
                        match classify_rehydrate_skip(
                            &b,
                            map.get(&key).map(Arc::as_ref),
                            shown.get(&key).map(|s| s.gpu_va),
                            lru.recipes.get(&key),
                        ) {
                            RehydrateSkip::Skip => {
                                REHYDRATE_DEDUP[0].fetch_add(1, Ordering::Relaxed);
                                lru.last.insert(key, frame);
                                continue;
                            }
                            RehydrateSkip::NotLive => {
                                REHYDRATE_DEDUP[1].fetch_add(1, Ordering::Relaxed);
                            }
                            RehydrateSkip::RecipeChanged => {
                                REHYDRATE_DEDUP[2].fetch_add(1, Ordering::Relaxed);
                            }
                            RehydrateSkip::InputsChanged => {
                                REHYDRATE_DEDUP[3].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    if dedup_on {
                        touched.insert(key);
                    }
                    lru.asked(&b, frame);
                    pending.push(b);
                }
            }
            for b in pending {
                let (job, bytes) = (self.job_of(&b), input_bytes(&b));
                let key = b.dest_va;
                if let Some(&at) = taken.get(&key) {
                    // Taken from the backlog just now: the newer request
                    // in its place.
                    go[at] = (b, job, bytes);
                    continue;
                }
                if waiting.contains(key) {
                    if b.postbuild.is_empty() {
                        waiting.push(key, b, job, bytes);
                        continue;
                    }
                    waiting.remove(key);
                    moved = true;
                }
                if !b.postbuild.is_empty() {
                    budget.force(job, bytes);
                    BUDGET[5].fetch_add(1, Ordering::Relaxed);
                    go.push((b, job, bytes));
                } else if budget.admit(job, bytes) {
                    go.push((b, job, bytes));
                } else {
                    let i = match job {
                        BlasJob::Build => 0,
                        BlasJob::Rehydrate => 1,
                        BlasJob::Refit => 2,
                    };
                    BUDGET[i].fetch_add(1, Ordering::Relaxed);
                    budget.deferred += 1;
                    moved |= waiting.push(key, b, job, bytes);
                }
            }
            BUDGET[8].fetch_max(waiting.len() as u64, Ordering::Relaxed);
            {
                let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
                if !lru.rebuilding.is_empty() {
                    for (b, ..) in &go {
                        if lru.rebuilding.remove(&b.dest_va) {
                            LRU[2].fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            moved
        };
        if moved {
            // The remap table masks those waiting, names those built.
            self.as_map_version.fetch_add(1, Ordering::Release);
        }
        if go.is_empty() {
            return;
        }
        let bytes: Vec<u64> = go.iter().map(|g| g.2).collect();
        let parts = chunks(&bytes, CHUNK_BUILDS, CHUNK_BYTES);
        let count = parts.len();
        let mut go = go.into_iter();
        let mut wave_scratch_buf: Option<(ID3D12Resource, u64, u64)> = None;
        for (k, r) in parts.into_iter().enumerate() {
            let chunk: Vec<(OwnedBuild, BlasJob, u64)> = go.by_ref().take(r.len()).collect();
            BUDGET[4].fetch_add(1, Ordering::Relaxed);
            // A marker before each chunk (diagnostics, `VICTORY_D3D12_DRED=1`):
            // a device removal among the structure builds names it (#3706).
            #[cfg(feature = "diagnostics")]
            {
                let n = |j: BlasJob| chunk.iter().filter(|c| c.1 == j).count();
                let (builds, rehydrates, refits) = (n(BlasJob::Build), n(BlasJob::Rehydrate), n(BlasJob::Refit));
                let mb = chunk.iter().map(|c| c.2).sum::<u64>() as f64 / (1 << 20) as f64;
                let first = chunk.first().map_or(0, |c| c.0.dest_va);
                list.note_op(|| {
                    format!(
                        "hardware RT: BLAS chunk {} of {count}: {builds} builds, {rehydrates} rehydrates, {refits} \
                         refits, {mb:.1} MB inputs, first {first:#x}",
                        k + 1
                    )
                });
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = (k, count);
            let builds: Vec<OwnedBuild> = chunk.into_iter().map(|c| c.0).collect();
            self.execute_blas_batch(list, bound, &builds, &mut wave_scratch_buf);
        }
    }

    /// A copy (or compaction) from `src` to `dest`: a build of `src` that
    /// waits is given now, before it; one of `dest` is dropped (the copy
    /// replaces it).
    fn copy_waiting(&self, list: &HostList, bound: &mut bool, dest: u64, src: u64) {
        let (from, dropped) = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let from = q.waiting.remove(src);
            if let Some((_, job, bytes)) = &from {
                q.budget.force(*job, *bytes);
                BUDGET[5].fetch_add(1, Ordering::Relaxed);
            }
            (from, q.waiting.remove(dest).is_some())
        };
        if from.is_some() || dropped {
            self.as_map_version.fetch_add(1, Ordering::Release);
        }
        if let Some((b, _, _)) = from {
            BUDGET[4].fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("hardware RT: BLAS chunk for a copy: 1 waiting build {src:#x} (to {dest:#x})"));
            let mut wave_scratch_buf = None;
            self.execute_blas_batch(list, bound, std::slice::from_ref(&b), &mut wave_scratch_buf);
        }
    }

    /// `bound`: set when it bound a pipeline of its own (the sanitising
    /// copies; the title's is set again before its next dispatch).
    fn execute_blas_batch(
        &self,
        list: &HostList,
        bound: &mut bool,
        builds: &[OwnedBuild],
        wave_scratch_buf: &mut Option<(ID3D12Resource, u64, u64)>,
    ) {
        let _span = crate::timeline::span("hwrt: BLAS batch");
        let Ok(list4) = list.list.cast::<ID3D12GraphicsCommandList4>() else {
            return;
        };
        list.time_tag("hwrt_blas");
        let started = std::time::Instant::now();
        let mut stage: Vec<u8> = Vec::new();
        let mut work = Work::default();
        let mut prepared: Vec<PreparedBlas<'_>> = Vec::with_capacity(builds.len().min(64));

        for b in builds {
            if b.dest_va == 0 || b.is_tlas {
                continue;
            }
            let want_compaction = b.postbuild.iter().any(|&(_, kind)| kind == 0);
            let mut flags = pc_build_flags_for(b.flags, want_compaction, true);
            let was_update_req = (flags.0 as u32
                & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32)
                != 0;
            // Clear PERFORM_UPDATE during geometry preparation; `flush_blas_batch`
            // re-enables it only when DXR 1.1 flag/topology parity is verified.
            flags.0 &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;
            let cache_meshlet_ib = !b.is_rehydrate
                && (was_update_req
                    || (flags.0 & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0) != 0);

            let built_asking = if b.is_rehydrate {
                crate::watch::next_asking()
            } else {
                0
            };
            let mut source_ranges: Vec<(u64, u64)> = Vec::new();
            let mut had_inactive = false;

            let mut host_geoms: Vec<D3D12_RAYTRACING_GEOMETRY_DESC> =
                Vec::with_capacity(b.geometries.len());
            let mut topology: Vec<u64> = Vec::with_capacity(b.geometries.len());
            let mut patches: Vec<(usize, u8)> = Vec::new();

            // Every geometry of the title's keeps its place (`GeometryIndex`):
            // one that cannot be given is given inactive.
            for g in &b.geometries {
                let gi = host_geoms.len();
                match *g {
                    OwnedGeometry::Triangles { flags: gflags, index_buffer, .. } => {
                        match self.prepare_triangles(
                            list,
                            &list4,
                            bound,
                            b,
                            g,
                            &mut stage,
                            &mut work,
                            was_update_req,
                            cache_meshlet_ib,
                            if b.is_rehydrate { Some(&mut source_ranges) } else { None },
                        ) {
                            Some((desc, staged, content)) => {
                                for (bit, kind) in [(1u8, 1u8), (2, 2), (4, 3)] {
                                    if staged & bit != 0 {
                                        patches.push((gi, kind));
                                    }
                                }
                                // SAFETY: a `TRIANGLES` descriptor of ours.
                                let indexed = unsafe { desc.Anonymous.Triangles.IndexCount } != 0;
                                host_geoms.push(desc);
                                // A meshlet buffer the title wrote anew at
                                // the same address is another topology:
                                // built again, not refitted ([`meshlet_check`]).
                                topology.push(if indexed { index_buffer ^ content } else { 0 });
                            }
                            None => {
                                had_inactive = true;
                                host_geoms.push(self.inactive_geometry(true, gflags));
                                topology.push(0);
                            }
                        }
                    }
                    OwnedGeometry::Aabbs { flags: gflags, count, start_address, stride } => {
                        let desc = match self.prepare_aabbs(
                            list,
                            gflags,
                            count,
                            start_address,
                            stride,
                            if b.is_rehydrate { Some(&mut source_ranges) } else { None },
                        ) {
                            Some(d) => d,
                            None => {
                                had_inactive = true;
                                self.inactive_geometry(false, gflags)
                            }
                        };
                        host_geoms.push(desc);
                        topology.push(0);
                    }
                }
            }

            if !host_geoms.is_empty() {
                prepared.push(PreparedBlas {
                    dest_va: b.dest_va,
                    source_va: b.source_va,
                    was_update_req,
                    fresh: b.deferred && defer_fresh(),
                    flags,
                    geoms: host_geoms,
                    topology,
                    patches,
                    postbuild: &b.postbuild,
                    built_asking,
                    source_ranges,
                    had_inactive,
                });
                // Cap per-chunk staging buffer at 16 MiB so large initial rehydrate
                // batches stay friendly to upload-chunk pooling.
                if stage.len() >= (16 << 20) {
                    self.flush_blas_batch(list, &list4, &mut stage, &mut prepared, &mut work, wave_scratch_buf);
                }
            }
        }
        self.flush_blas_batch(list, &list4, &mut stage, &mut prepared, &mut work, wave_scratch_buf);
        STATS[12].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    /// A procedural geometry as the build is given it, `None` if it cannot be.
    fn prepare_aabbs(
        &self,
        list: &HostList,
        gflags: u32,
        count: u64,
        start_address: u64,
        stride: u64,
        source_ranges: Option<&mut Vec<(u64, u64)>>,
    ) -> Option<D3D12_RAYTRACING_GEOMETRY_DESC> {
        if start_address == 0 || count == 0 || stride < 24 {
            return None;
        }
        let bytes = count.saturating_mul(stride);
        let sh = crate::shadow::find(start_address, bytes)?;
        sh.refresh(list, start_address, bytes);
        list.keep(&sh.buffer);
        let host_aabb = sh.gpu(start_address);
        if host_aabb == 0 || !host_aabb.is_multiple_of(8) {
            return None;
        }
        if let Some(ranges) = source_ranges {
            ranges.push((start_address, start_address.saturating_add(bytes)));
        }
        Some(D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(gflags as i32),
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                AABBs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                    AABBCount: count,
                    AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: host_aabb,
                        StrideInBytes: stride,
                    },
                },
            },
        })
    }

    /// A triangle geometry as the build is given it, and which of its
    /// addresses are offsets into `stage` (bits: 1 vertices, 2 indices, 4
    /// transform); `None` if it cannot be given. Indices are in range of the
    /// vertex count given and positions sane whatever the title's buffers
    /// hold: decoded on the CPU with [`sane_triangle`] / [`sane_position`],
    /// else copied on the card (`clamp_ib`, `copy_vb`) at every build and
    /// refit.
    #[allow(clippy::too_many_arguments)]
    fn prepare_triangles(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        bound: &mut bool,
        b: &OwnedBuild,
        g: &OwnedGeometry,
        stage: &mut Vec<u8>,
        work: &mut Work,
        was_update_req: bool,
        cache_meshlet_ib: bool,
        mut source_ranges: Option<&mut Vec<(u64, u64)>>,
    ) -> Option<(D3D12_RAYTRACING_GEOMETRY_DESC, u8, u64)> {
        let OwnedGeometry::Triangles {
            flags: gflags,
            transform3x4,
            transform,
            index_format,
            vertex_format,
            index_count,
            vertex_count,
            index_buffer,
            vertex_buffer,
            vertex_stride,
        } = *g
        else {
            return None;
        };
        if vertex_buffer == 0 || vertex_count == 0 {
            return None;
        }
        let mut staged = 0u8;
        // Of a meshlet index buffer, the stamp of the bytes decoded
        // ([`meshlet_check`]; 0 otherwise): part of the topology a refit
        // must find the same.
        let mut content = 0u64;
        // Bit 15 of StrideInBytes is title's winding-flip flag
        // for meshlet index buffers (`LoadTriangles`: `s14 >> 15`).
        let flip_winding = (vertex_stride & 0x8000) != 0;
        let actual_stride = vertex_stride & 0x7FFF;

        // Where the vertices come from: decoded into `stage` (sane already),
        // or the title's buffer on the card.
        let (mut vfmt, mut host_vb, mut vstride, vb_staged, mut vb_range) = if vertex_format == TITLE_QUANT24_VFMT {
            let (vb_off, bias, scale, swizzle, first_pos) =
                match decode_title_quant24_vb(vertex_buffer, vertex_count, actual_stride, stage) {
                    Ok(decoded) => decoded,
                    Err(why) => {
                        static BAD_Q24: AtomicU64 = AtomicU64::new(0);
                        if BAD_Q24.fetch_add(1, Ordering::Relaxed) < 16 {
                            tracing::warn!(
                                rehydrate = b.is_rehydrate,
                                dest = format_args!("{:#x}", b.dest_va),
                                vb = format_args!("{vertex_buffer:#x}"),
                                vertex_count,
                                actual_stride,
                                why,
                                "hwrt: failed to decode the title's quant24 VB; geometry given inactive"
                            );
                        }
                        return None;
                    }
                };
            STATS[15].fetch_add(u64::from(vertex_count) * 12, Ordering::Relaxed);
            let qn = STATS[8].fetch_add(1, Ordering::Relaxed);
            if qn < 6 {
                tracing::debug!(
                    idx = qn,
                    rehydrate = b.is_rehydrate,
                    dest = format_args!("{:#x}", b.dest_va),
                    vcount = vertex_count,
                    swizzle,
                    bias = ?bias,
                    scale = ?scale,
                    v0 = ?first_pos,
                    "hwrt: decoded the title's quant24 3D vertex buffer"
                );
            }
            staged |= 1;
            let q24_step = actual_stride.max(8);
            let q24_bytes = u64::from(vertex_count.saturating_sub(1))
                .saturating_mul(q24_step)
                .saturating_add(8);
            (
                DXGI_FORMAT_R32G32B32_FLOAT,
                vb_off,
                12u64,
                true,
                (vertex_buffer.saturating_sub(0x20), vertex_buffer.saturating_add(q24_bytes)),
            )
        } else {
            let vfmt = pc_vertex_format(vertex_format);
            let Some(valign) = dxr_vertex_align(vfmt) else {
                static BAD_FMT: AtomicU64 = AtomicU64::new(0);
                if BAD_FMT.fetch_add(1, Ordering::Relaxed) < 16 {
                    tracing::warn!(
                        console_fmt = vertex_format,
                        pc_fmt = vfmt.0,
                        rehydrate = b.is_rehydrate,
                        "hwrt: unsupported BLAS vertex format; geometry given inactive"
                    );
                }
                return None;
            };
            let fmt_sz = format_bytes(vfmt);
            let vstride = if actual_stride != 0 { actual_stride } else { fmt_sz };
            let vbytes = u64::from(vertex_count.saturating_sub(1))
                .saturating_mul(vstride)
                .saturating_add(fmt_sz.max(vstride))
                .max(16);
            let sh = crate::shadow::find(vertex_buffer, vbytes)?;
            sh.refresh(list, vertex_buffer, vbytes);
            list.keep(&sh.buffer);
            let host_vb = sh.gpu(vertex_buffer);
            if host_vb == 0 || !host_vb.is_multiple_of(valign) || !vstride.is_multiple_of(valign) {
                return None;
            }
            (vfmt, host_vb, vstride, false, (vertex_buffer, vertex_buffer.saturating_add(vbytes)))
        };

        let mut ib_range: Option<(u64, u64)> = None;
        let (host_ib, icount, ifmt_eff, vcount_eff) = if index_format == TITLE_MESHLET_IFMT {
            if index_buffer == 0 || index_count < 3 {
                return None;
            }
            // Decoded on the CPU: triangles out of range are `0,0,0`
            // ([`sane_triangle`]).
            let decoded = if cache_meshlet_ib {
                // Dynamic/skinned updatable BLASes rebuild/refit every frame
                // with the same immutable meshlet IB: cache the decoded buffer.
                self.cached_meshlet_ib(list, index_buffer, index_count, vertex_count, flip_winding)
                    .map(|(ib, n, stamp)| {
                        content = stamp;
                        (ib, n)
                    })
            } else {
                // Static one-time and rehydrated BLASes are built once: pack
                // into the shared batch upload chunk without allocating a
                // committed 64 KiB+ UPLOAD resource per geometry. Skip full
                // blake3 stamping unless the BLAS is updatable.
                let need_stamp = was_update_req
                    || (b.flags & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32) != 0;
                decode_title_meshlet_ib(index_buffer, index_count, vertex_count, flip_winding, need_stamp, stage).map(
                    |(off, n, source, stamp)| {
                        content = stamp;
                        let ib_lo = index_buffer & !3;
                        ib_range = Some((ib_lo, ib_lo.saturating_add(source)));
                        STATS[9].fetch_add(1, Ordering::Relaxed);
                        STATS[15].fetch_add(u64::from(n) * 2, Ordering::Relaxed);
                        staged |= 2;
                        (off, n)
                    },
                )
            };
            let Some((ib, decoded_icount)) = decoded else {
                static BAD_MIB: AtomicU64 = AtomicU64::new(0);
                if BAD_MIB.fetch_add(1, Ordering::Relaxed) < 16 {
                    tracing::warn!(
                        rehydrate = b.is_rehydrate,
                        dest = format_args!("{:#x}", b.dest_va),
                        ib = format_args!("{index_buffer:#x}"),
                        index_count,
                        vertex_count,
                        "hwrt: failed to decode title meshlet IB; geometry given inactive"
                    );
                }
                return None;
            };
            (ib, decoded_icount, DXGI_FORMAT_R16_UINT, vertex_count)
        } else {
            let ifmt = pc_index_format(index_format);
            if index_count > 0 || (index_buffer != 0 && ifmt != DXGI_FORMAT_UNKNOWN) {
                if index_buffer == 0
                    || index_count < 3
                    || !matches!(ifmt, DXGI_FORMAT_R16_UINT | DXGI_FORMAT_R32_UINT)
                {
                    return None;
                }
                let icount = (index_count / 3) * 3;
                let isize = if ifmt == DXGI_FORMAT_R16_UINT { 2u64 } else { 4u64 };
                let ibytes = u64::from(icount).saturating_mul(isize).max(4);
                let sh = crate::shadow::find(index_buffer, ibytes)?;
                sh.refresh(list, index_buffer, ibytes);
                list.keep(&sh.buffer);
                let host_ib = sh.gpu(index_buffer);
                if host_ib == 0 || !host_ib.is_multiple_of(isize) {
                    return None;
                }
                ib_range = Some((index_buffer, index_buffer.saturating_add(ibytes)));
                let mut eff_vc = vertex_count;
                // Shared terrain/patch pools sometimes pass a sub-patch
                // `vertex_count` smaller than `max_idx + 1`: widen the vertex
                // count when the same shadow buffer covers it. What the CPU
                // reads is a hint only (a buffer it cannot read, or one the
                // card writes, may hold other indices): the indices the build
                // reads are clamped on the card against the count given.
                let ib_key = (index_buffer, icount, ifmt.0);
                let cached_max = if was_update_req {
                    self.validated_ibs.read().unwrap_or_else(|e| e.into_inner()).get(&ib_key).copied()
                } else {
                    None
                };
                let scanned_max = if let Some(m) = cached_max {
                    Some(m)
                } else if let Some(m) = with_scratch(&SCRATCH_A, index_buffer, ibytes, |bytes| {
                    if ifmt == DXGI_FORMAT_R16_UINT {
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .take(icount as usize)
                            .map(|c| u32::from(u16::from_le_bytes(*c)))
                            .max()
                            .unwrap_or(0)
                    } else {
                        bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .take(icount as usize)
                            .map(|c| u32::from_le_bytes(*c))
                            .max()
                            .unwrap_or(0)
                    }
                }) {
                    if cache_meshlet_ib {
                        let mut vibs = self.validated_ibs.write().unwrap_or_else(|e| e.into_inner());
                        if vibs.len() >= VALIDATED_IB_MAX {
                            vibs.clear();
                        }
                        vibs.insert(ib_key, m);
                    }
                    Some(m)
                } else {
                    None
                };
                if let Some(max_idx) = scanned_max
                    && max_idx >= vertex_count
                {
                    let exp_vc = max_idx.saturating_add(1);
                    let exp_bytes = u64::from(max_idx)
                        .saturating_mul(vstride)
                        .saturating_add(format_bytes(vfmt).max(vstride));
                    if !vb_staged
                        && let Some(sh_exp) = crate::shadow::find(vertex_buffer, exp_bytes)
                        && sh_exp.gpu(vertex_buffer) == host_vb
                    {
                        sh_exp.refresh(list, vertex_buffer, exp_bytes);
                        list.keep(&sh_exp.buffer);
                        eff_vc = exp_vc;
                        vb_range.1 = vb_range.1.max(vertex_buffer.saturating_add(exp_bytes));
                    } else {
                        // Before, the whole geometry was left out (and those
                        // after it took its `GeometryIndex`): now only its
                        // triangles past the vertex count degenerate.
                        SANITY[3].fetch_add(1, Ordering::Relaxed);
                        static OOB_IB: AtomicU64 = AtomicU64::new(0);
                        if OOB_IB.fetch_add(1, Ordering::Relaxed) < 16 {
                            tracing::warn!(
                                rehydrate = b.is_rehydrate,
                                dest = format_args!("{:#x}", b.dest_va),
                                console_ifmt = index_format,
                                vertex_count,
                                icount,
                                max_idx,
                                "hwrt: BLAS index past the vertex count; those triangles degenerate"
                            );
                        }
                    }
                }
                // The build's indices: the title's copied on the card, each
                // triangle naming a vertex at or past `eff_vc` made `0,0,0`.
                let tris = icount / 3;
                if tris > SANITIZE_MOST {
                    return None;
                }
                let dst = self.work(list, work, u64::from(tris) * 12)?;
                #[cfg(feature = "diagnostics")]
                list.note_op(|| format!("hardware RT: index clamp, {tris} triangles, {eff_vc} vertices"));
                self.sanitize(list, list4, work, 1, &self.clamp_ib_pso, host_ib, dst, tris, eff_vc, u32::from(isize == 4));
                *bound = true;
                SANITY[0].fetch_add(1, Ordering::Relaxed);
                (dst, icount, DXGI_FORMAT_R32_UINT, eff_vc)
            } else {
                let vc = (vertex_count / 3) * 3;
                if vc < 3 {
                    return None;
                }
                (0, 0, DXGI_FORMAT_UNKNOWN, vc)
            }
        };

        // Float positions from the title's buffer: copied on the card with
        // those not finite or farther than 1e10 made NaN (an inactive
        // triangle). Packed formats cannot hold such values.
        if !vb_staged && matches!(vfmt, DXGI_FORMAT_R32G32B32_FLOAT | DXGI_FORMAT_R32G32_FLOAT) {
            if vcount_eff > SANITIZE_MOST {
                return None;
            }
            let dst = self.work(list, work, u64::from(vcount_eff) * 12)?;
            let components = if vfmt == DXGI_FORMAT_R32G32B32_FLOAT { 3 } else { 2 };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("hardware RT: vertex copy, {vcount_eff} vertices"));
            self.sanitize(list, list4, work, 2, &self.copy_vb_pso, host_vb, dst, vcount_eff, vstride as u32, components);
            *bound = true;
            SANITY[1].fetch_add(1, Ordering::Relaxed);
            (vfmt, host_vb, vstride) = (DXGI_FORMAT_R32G32B32_FLOAT, dst, 12);
        }

        let host_tx = if let Some(bytes) = transform.filter(|_| transform3x4 != 0) {
            // As the title gave it when it asked (`OwnedGeometry::Triangles`).
            let tx_off = align_stage(stage);
            stage.extend_from_slice(&bytes);
            staged |= 4;
            tx_off
        } else if transform3x4 != 0 {
            if let Some(sh) = crate::shadow::find(transform3x4, 48) {
                sh.refresh(list, transform3x4, 48);
                list.keep(&sh.buffer);
                let tx = sh.gpu(transform3x4);
                if tx.is_multiple_of(16) {
                    tx
                } else if let Some(bytes) = title_bytes_fixed::<48>(transform3x4) {
                    let tx_off = align_stage(stage);
                    stage.extend_from_slice(&bytes);
                    staged |= 4;
                    tx_off
                } else if tx_missing_out() {
                    return None;
                } else {
                    0
                }
            } else if tx_missing_out() {
                return None;
            } else {
                0
            }
        } else {
            0
        };

        if let Some(ranges) = source_ranges.as_deref_mut() {
            ranges.push(vb_range);
            if let Some(ir) = ib_range {
                ranges.push(ir);
            }
        }

        Some((
            D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(gflags as i32),
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: host_tx,
                        IndexFormat: ifmt_eff,
                        VertexFormat: vfmt,
                        IndexCount: icount,
                        VertexCount: vcount_eff,
                        IndexBuffer: host_ib,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                            StartAddress: host_vb,
                            StrideInBytes: vstride,
                        },
                    },
                },
            },
            staged,
            content,
        ))
    }

    /// `bound`: set when it bound a pipeline of its own (the title's are set
    /// again before its next dispatch, `crate::list::external`).
    fn execute_build(&self, list: &HostList, bound: &mut bool, b: &OwnedBuild) {
        if !b.is_tlas {
            let mut wave_scratch_buf = None;
            self.execute_blas_batch(list, bound, std::slice::from_ref(b), &mut wave_scratch_buf);
            return;
        }
        let _span = crate::timeline::span("hwrt: TLAS build");
        let Ok(list4) = list.list.cast::<ID3D12GraphicsCommandList4>() else {
            return;
        };
        if b.dest_va == 0 {
            return;
        }
        list.time_tag("hwrt_tlas");
        let started = std::time::Instant::now();
        let want_compaction = b.postbuild.iter().any(|&(_, kind)| kind == 0);
        let mut flags = pc_build_flags(b.flags, want_compaction);
        let mut used_buf_restore: Option<ID3D12Resource> = None;
        {
            // --- TLAS BUILD ---
            // Always perform full TLAS rebuild (fast on RT cores, avoids stale
            // instance-count / source-mismatch hazards).
            flags.0 &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;
            let allow_update =
                (flags.0 & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0) != 0;

            let n = b.num_descs;
            let src_shadow_opt = if n > 0 && b.instance_descs_va != 0 {
                let ibytes = u64::from(n) * 64;
                let Some(src_shadow) = crate::shadow::find(b.instance_descs_va, ibytes) else {
                    tracing::warn!(
                        va = format_args!("{:#x}", b.instance_descs_va),
                        n,
                        "hwrt: TLAS InstanceDescs shadow not found"
                    );
                    return;
                };
                Some((src_shadow, ibytes))
            } else {
                None
            };
            let eff_n = if src_shadow_opt.is_some() { n } else { 0 };
            let prebuild_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: flags,
                NumDescs: eff_n,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    InstanceDescs: 0,
                },
            };
            let info = self.prebuild_info(
                PrebuildKey::Tlas {
                    flags: flags.0,
                    num_descs: eff_n,
                },
                &prebuild_inputs,
            );
            let Some((_, scratch_va)) = self.lease(list, info.ScratchDataSizeInBytes) else {
                return;
            };
            let Some(dest_as) = self.alloc_or_reuse_as(
                b.dest_va,
                AsKind::Tlas,
                info.ResultDataMaxSizeInBytes,
                allow_update,
                flags.0,
                0,
                Vec::new(),
                eff_n,
                false,
                0,
                Vec::new(),
                false,
            ) else {
                return;
            };
            list.keep(&dest_as.buffer);
            list.hold(Box::new(dest_as.clone()));

            let mut host_inst_va = 0u64;
            let mut dst_inst_used: Option<ID3D12Resource> = None;
            if let Some((src_shadow, ibytes)) = src_shadow_opt {
                src_shadow.refresh(list, b.instance_descs_va, ibytes);
                list.keep(&src_shadow.buffer);
                let src_gpu = src_shadow.gpu(b.instance_descs_va);
                let src_bias = (src_gpu & 15) as u32;
                let src_aligned = src_gpu & !15;

                // Instances of this build's own: another list's remap, or
                // another execution of this one in flight, never writes them.
                let Some((dst_inst_buf, _)) = self.lease(list, ibytes) else {
                    return;
                };
                // Snapshot-at-submit hash table of all currently live BLAS mappings!
                // Rebuilt in cached CPU RAM only when `as_map_version` changes and
                // sequentially copied into the upload chunk (zero WC memory reads).
                let frame_now = crate::frame::current();
                let want_feedback = frame_now.is_multiple_of(FEEDBACK_FRAME_STRIDE)
                    || self.force_feedback.swap(false, Ordering::AcqRel);
                // On non-feedback frames (75% of frames, `stamp == 0`), we omit
                // `queue.waiting` and `lru.evicted` (~6,000+ dummy entries),
                // halving table size and WC upload traffic.
                let approx_blas = if want_feedback {
                    self.queue.lock().unwrap_or_else(|e| e.into_inner()).waiting.len()
                        + self.lru.lock().unwrap_or_else(|e| e.into_inner()).evicted.len()
                        + self.as_map.read().unwrap_or_else(|e| e.into_inner()).len()
                } else {
                    self.as_map.read().unwrap_or_else(|e| e.into_inner()).len()
                };
                // Load factor <= 66% (table_entries limit is 75%) avoids oversizing
                // the WC upload copy, GPU readback, and CPU feedback scan.
                let needed_cap = (((approx_blas + 256) * 3) / 2).next_power_of_two().max(4096) as u32;
                let use_id = list.use_id();
                let epoch = self.tlas_table_epoch.load(Ordering::Acquire);
                let want_spec = TlasTableSpec {
                    use_id,
                    epoch,
                    want_feedback,
                    cap: needed_cap,
                };
                // Consecutive sub-TLAS builds recorded on the same unsubmitted
                // `HostList` with no intervening BLAS visibility change share
                // one `plane_upload` buffer and submit-time `fill_blas_table`
                // pass, eliminating ~80% of WC upload copies and lock churn.
                let reused = {
                    let guard = self.last_tlas_table.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(cur) = guard.as_ref()
                        && can_reuse_tlas_table(cur.spec, cur.filled.load(Ordering::Acquire), want_spec)
                    {
                        let mut targets = cur.tlas_targets.lock().unwrap_or_else(|e| e.into_inner());
                        if !targets.iter().any(|cur_as| Arc::ptr_eq(cur_as, &dest_as)) {
                            targets.push(dest_as.clone());
                        }
                        Some((cur.spec.cap, cur.table_buf.clone(), cur.given.clone()))
                    } else {
                        None
                    }
                };
                let (cap, table_buf, shared_given) = if let Some(hit) = reused {
                    hit
                } else {
                    let tlas_targets = Arc::new(Mutex::new(vec![dest_as.clone()]));
                    let given: Arc<Mutex<Option<Arc<BlasRefs>>>> = Arc::new(Mutex::new(None));
                    let filled = Arc::new(AtomicBool::new(false));
                    // The cache arm claims a published table (or makes one)
                    // and names its buffer now, resolving the visible
                    // generation at its submission; the off arm — and a
                    // failed allocation of that buffer — records the old
                    // per-fill copy into fresh upload memory.
                    let cached = blas_table_cache_enabled()
                        .then(|| {
                            self.record_cached_tlas_table(
                                list,
                                want_spec,
                                tlas_targets.clone(),
                                given.clone(),
                                filled.clone(),
                            )
                        })
                        .flatten();
                    match cached {
                        Some(made) => made,
                        None => {
                            let Some(made) = self.record_upload_tlas_table(
                                list,
                                want_spec,
                                tlas_targets,
                                given,
                                filled,
                            ) else {
                                return;
                            };
                            made
                        }
                    }
                };
                // The marks of the BLASes its instances name (#3706): sampled
                // every `FEEDBACK_FRAME_STRIDE` frames (30 full samples inside
                // `BLAS_KEEP_FRAMES = 120`) to avoid 75% of readback & CPU scan churn.
                let feedback_res = if want_feedback {
                    let Some((used_buf, used_va)) = self.lease(list, u64::from(cap) * 4) else {
                        return;
                    };
                    let Some((readback, rb_bucket)) = self.readback(u64::from(cap) * 4) else {
                        return;
                    };
                    Some((used_buf, used_va, readback, rb_bucket, shared_given))
                } else {
                    None
                };
                list.keep(&table_buf);

                let stats_buf = {
                    let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
                    list.keep(&pool.stats);
                    pool.stats.clone()
                };
                let (stamp, used_uav_va, fb_copy) = if let Some((used_buf, used_va, readback, rb_bucket, given)) = feedback_res {
                    let stamp = self.lru.lock().unwrap_or_else(|e| e.into_inner()).submit(frame_now);
                    list.keep(&readback);
                    list.hold(Box::new(Feedback {
                        stamp,
                        cap,
                        readback: Some(readback.clone()),
                        bucket: rb_bucket,
                        table: given,
                    }));
                    (stamp, used_va, Some((used_buf, readback)))
                } else {
                    // `stamp == 0` disables `g_used` writes in `REMAP_HLSL`;
                    // bind `stats_buf` as a valid never-written dummy UAV for u2.
                    // SAFETY: live buffer kept on `list`.
                    (0u32, unsafe { stats_buf.GetGPUVirtualAddress() }, None)
                };

                // Run GPU instance-VA remapping compute shader right before TLAS build.
                let params: [u32; 4] = [n, cap - 1, src_bias, stamp];
                #[cfg(feature = "diagnostics")]
                list.note_op(|| format!("hardware RT: instance remap, {n} instances (table {cap})"));
                let inst_to_read = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            // SAFETY: a non-owning copy of the COM pointer; the barrier holds it in ManuallyDrop and never releases it.
                            pResource: unsafe { std::mem::transmute_copy(&dst_inst_buf) },
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            StateAfter: D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        }),
                    },
                };
                // SAFETY: open list, live buffers kept on list, the title's binding is set again after it (`bound`).
                unsafe {
                    // Synchronize both compute UAV writes AND GPU copy writes
                    // to `src_shadow` before `REMAP_HLSL` reads console instance
                    // descriptors from it.
                    if let Some(list7) = list.list.list7() {
                        let pre_remap = D3D12_GLOBAL_BARRIER {
                            SyncBefore: D3D12_BARRIER_SYNC_ALL_SHADING | D3D12_BARRIER_SYNC_COPY,
                            SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                            AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
                                | D3D12_BARRIER_ACCESS_COPY_DEST,
                            AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
                        };
                        let group = D3D12_BARRIER_GROUP {
                            Type: D3D12_BARRIER_TYPE_GLOBAL,
                            NumBarriers: 1,
                            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &pre_remap },
                        };
                        list7.Barrier(&[group]);
                    } else if src_shadow.written()
                        || crate::watch::gpu_only(
                            b.instance_descs_va as usize,
                            b.instance_descs_va.saturating_add(ibytes) as usize,
                        )
                    {
                        let src_uav = uav_barrier_for(&src_shadow.buffer);
                        list4.ResourceBarrier(std::slice::from_ref(&src_uav));
                    }
                    list4.SetComputeRootSignature(&self.remap_root);
                    list4.SetPipelineState(if stamp != 0 { &self.remap_pso } else { &self.remap_fast_pso });
                    list4.SetComputeRoot32BitConstants(0, 4, params.as_ptr().cast(), 0);
                    list4.SetComputeRootShaderResourceView(1, src_aligned);
                    list4.SetComputeRootShaderResourceView(2, table_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(3, dst_inst_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(4, stats_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(5, used_uav_va);
                    list4.Dispatch(n.div_ceil(64), 1, 1);
                    if let Some((used_buf, readback)) = fb_copy {
                        list4.ResourceBarrier(&[
                            inst_to_read,
                            crate::host::transition(
                                &used_buf,
                                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                D3D12_RESOURCE_STATE_COPY_SOURCE,
                            ),
                        ]);
                        list4.CopyBufferRegion(&readback, 0, &used_buf, 0, u64::from(cap) * 4);
                        // Defer `used_buf` COPY_SOURCE -> UNORDERED_ACCESS into the
                        // single post-TLAS barrier batch (TLAS build never touches `used_buf`).
                        used_buf_restore = Some(used_buf);
                    } else {
                        list4.ResourceBarrier(&[inst_to_read]);
                    }
                    host_inst_va = dst_inst_buf.GetGPUVirtualAddress();
                }
                *bound = true;
                dst_inst_used = Some(dst_inst_buf);
            }

            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: flags,
                NumDescs: if host_inst_va != 0 { n } else { 0 },
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    InstanceDescs: host_inst_va,
                },
            };

            // SAFETY: open list, live resources kept on list.
            // `alloc_or_reuse_as` reuses the host TLAS buffer in place across
            // frames, and under `VICTORY_PRECISE_BARRIERS` the title's console
            // barrier only covers its shadow buffer, not our host `dest_as`.
            // Wait for any prior `TraceRayInline` reads / AS operations to
            // finish before overwriting `dest_as` in place (WAR/WAW hazard!).
            let list7 = list.list.list7();
            unsafe {
                if let Some(list7) = list7 {
                    let pre_gb = D3D12_GLOBAL_BARRIER {
                        SyncBefore: D3D12_BARRIER_SYNC_ALL_SHADING
                            | D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
                            | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE
                            | D3D12_BARRIER_SYNC_EMIT_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO,
                        SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
                        AccessBefore: D3D12_BARRIER_ACCESS_SHADER_RESOURCE
                            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
                            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
                            | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                        AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE
                            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
                            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
                            | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                    };
                    let pre_group = D3D12_BARRIER_GROUP {
                        Type: D3D12_BARRIER_TYPE_GLOBAL,
                        NumBarriers: 1,
                        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &pre_gb },
                    };
                    list7.Barrier(&[pre_group]);
                } else {
                    let pre_uav = uav_barrier_for(&dest_as.buffer);
                    list4.ResourceBarrier(std::slice::from_ref(&pre_uav));
                }
                list4.BuildRaytracingAccelerationStructure(
                    &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                        DestAccelerationStructureData: dest_as.gpu_va,
                        Inputs: inputs,
                        SourceAccelerationStructureData: 0,
                        ScratchAccelerationStructureData: scratch_va,
                    },
                    None,
                );
                if let Some(list7) = list7 {
                    let post_gb = D3D12_GLOBAL_BARRIER {
                        SyncBefore: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
                        SyncAfter: D3D12_BARRIER_SYNC_ALL_SHADING
                            | D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
                            | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE
                            | D3D12_BARRIER_SYNC_EMIT_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO,
                        AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
                            | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                        AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
                            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
                            | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                    };
                    let post_group = D3D12_BARRIER_GROUP {
                        Type: D3D12_BARRIER_TYPE_GLOBAL,
                        NumBarriers: 1,
                        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &post_gb },
                    };
                    list7.Barrier(&[post_group]);
                }
                let mut post: [D3D12_RESOURCE_BARRIER; 3] = [
                    D3D12_RESOURCE_BARRIER::default(),
                    D3D12_RESOURCE_BARRIER::default(),
                    D3D12_RESOURCE_BARRIER::default(),
                ];
                let mut post_n = 0usize;
                if list7.is_none() {
                    post[post_n] = uav_barrier_for(&dest_as.buffer);
                    post_n += 1;
                }
                if let Some(ref dst_inst_buf) = dst_inst_used {
                    post[post_n] = crate::host::transition(
                        dst_inst_buf,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    );
                    post_n += 1;
                }
                if let Some(ref used_buf) = used_buf_restore {
                    post[post_n] = crate::host::transition(
                        used_buf,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    );
                    post_n += 1;
                }
                if post_n > 0 {
                    list4.ResourceBarrier(&post[..post_n]);
                }
            }
            self.emit_postbuild(list, &list4, dest_as.gpu_va, info.ResultDataMaxSizeInBytes, &b.postbuild);
            STATS[13].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            let tlas_n = STATS[2].fetch_add(1, Ordering::Relaxed) + 1;
            // Copy the 32-byte diagnostic remap counters back periodically
            // (every 64 TLAS builds ~0.5 s) instead of emitting two UAV/COPY
            // barriers + a lock + a readback copy on every single TLAS build.
            let sample_stats = tlas_n <= 5 || tlas_n.is_multiple_of(64) || tlas_n.is_multiple_of(600);
            if sample_stats {
                let (remap_matched, remap_missed, first_missed_blas) = {
                    let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((ref rb, ptr)) = pool.stats_rb {
                        // Zero-stall read of the previously completed snapshot,
                        // then queue a fresh GPU copy of `pool.stats` for the next log.
                        // SAFETY: persistently mapped 256-byte readback buffer.
                        let words = unsafe { std::slice::from_raw_parts(ptr, 4) };
                        let matched = words[0];
                        let missed = words[1];
                        let miss_va = u64::from(words[2]) | (u64::from(words[3]) << 32);
                        list.keep(&pool.stats);
                        list.keep(rb);
                        let to_src = D3D12_RESOURCE_BARRIER {
                            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                Transition: std::mem::ManuallyDrop::new(
                                    D3D12_RESOURCE_TRANSITION_BARRIER {
                                        // SAFETY: a non-owning copy of the COM pointer; the barrier holds it in ManuallyDrop and never releases it.
                                        pResource: unsafe { std::mem::transmute_copy(&pool.stats) },
                                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                        StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                        StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                                    },
                                ),
                            },
                        };
                        let to_uav = D3D12_RESOURCE_BARRIER {
                            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                Transition: std::mem::ManuallyDrop::new(
                                    D3D12_RESOURCE_TRANSITION_BARRIER {
                                        // SAFETY: a non-owning copy of the COM pointer; the barrier holds it in ManuallyDrop and never releases it.
                                        pResource: unsafe { std::mem::transmute_copy(&pool.stats) },
                                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                        StateBefore: D3D12_RESOURCE_STATE_COPY_SOURCE,
                                        StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                    },
                                ),
                            },
                        };
                        // SAFETY: open list, buffers kept on list.
                        unsafe {
                            list4.ResourceBarrier(&[to_src]);
                            list4.CopyBufferRegion(rb, 0, &pool.stats, 0, 32);
                            list4.ResourceBarrier(&[to_uav]);
                        }
                        (matched, missed, miss_va)
                    } else {
                        (0, 0, 0)
                    }
                };
                if !(tlas_n <= 5 || tlas_n.is_multiple_of(600)) {
                    return;
                }
                let live = self.as_map.read().unwrap_or_else(|e| e.into_inner()).len();
                tracing::info!(
                    tlas_builds = tlas_n,
                    blas_builds = STATS[0].load(Ordering::Relaxed),
                    blas_refits = STATS[1].load(Ordering::Relaxed),
                    blas_update_fb = STATS[10].load(Ordering::Relaxed),
                    blas_waves = STATS[11].load(Ordering::Relaxed),
                    blas_prep_ms = STATS[12].load(Ordering::Relaxed) / 1000,
                    tlas_prep_ms = STATS[13].load(Ordering::Relaxed) / 1000,
                    rehydrates = STATS[3].load(Ordering::Relaxed),
                    rehydrate_skip_new_diff_retry = format_args!(
                        "{}/{}/{}/{}",
                        REHYDRATE_DEDUP[0].load(Ordering::Relaxed),
                        REHYDRATE_DEDUP[1].load(Ordering::Relaxed),
                        REHYDRATE_DEDUP[2].load(Ordering::Relaxed),
                        REHYDRATE_DEDUP[3].load(Ordering::Relaxed),
                    ),
                    copies = STATS[4].load(Ordering::Relaxed),
                    evictions = STATS[5].load(Ordering::Relaxed),
                    tlas_hits = STATS[6].load(Ordering::Relaxed),
                    tlas_misses = STATS[7].load(Ordering::Relaxed),
                    q24_vbs = STATS[8].load(Ordering::Relaxed),
                    meshlet_ibs = STATS[9].load(Ordering::Relaxed),
                    meshlet_trusted_same_changed = format_args!(
                        "{}/{}/{}",
                        MESHLET_LOOKS[0].load(Ordering::Relaxed),
                        MESHLET_LOOKS[1].load(Ordering::Relaxed),
                        MESHLET_LOOKS[2].load(Ordering::Relaxed)
                    ),
                    tx_missing_identity_inactive = format_args!(
                        "{}/{}",
                        TX_MISSING[0].load(Ordering::Relaxed),
                        TX_MISSING[1].load(Ordering::Relaxed)
                    ),
                    remap_matched,
                    remap_missed,
                    first_missed_blas = format_args!("{first_missed_blas:#x}"),
                    live_as = live,
                    instances = inputs.NumDescs,
                    dest_va = format_args!("{:#x}", b.dest_va),
                    "hwrt: built native DXR TLAS"
                );
            }
        }
    }

    fn emit_postbuild(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        as_gpu_va: u64,
        told: u64,
        descs: &[(u64, u32)],
    ) {
        if descs.is_empty() {
            return;
        }
        let pb_buf = {
            let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            list.keep(&pool.postbuild);
            pool.postbuild.clone()
        };
        for &(dest_va, info_type) in descs {
            if dest_va == 0 {
                continue;
            }
            let (pc_type, bytes) = match postbuild_answer(info_type, told) {
                PostbuildAnswer::Skip => continue,
                PostbuildAnswer::Size(size) => {
                    let Some(sh) = crate::shadow::find(dest_va, 8) else {
                        continue;
                    };
                    sh.refresh(list, dest_va, 8);
                    sh.gpu_writes(list, dest_va, 8);
                    list.keep(&sh.buffer);
                    // SAFETY: live buffer.
                    let at = unsafe { sh.buffer.GetGPUVirtualAddress() } + sh.offset(dest_va);
                    let words = [(0u64, size as u32), (4, (size >> 32) as u32)].map(|(k, v)| {
                        D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at + k, Value: v }
                    });
                    // SAFETY: open list; the shadow buffer is written by
                    // copies here as below (common state, promoted).
                    unsafe { list4.WriteBufferImmediate(2, words.as_ptr(), None) };
                    #[cfg(feature = "diagnostics")]
                    note_answer(if info_type == 0 { "compacted" } else { "current" }, [size, 0, 0]);
                    continue;
                }
                PostbuildAnswer::Host(t, bytes) => (t, bytes),
            };
            let Some(sh) = crate::shadow::find(dest_va, bytes) else {
                continue;
            };
            sh.refresh(list, dest_va, bytes);
            sh.gpu_writes(list, dest_va, bytes);
            list.keep(&sh.buffer);
            let pb_desc = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                // SAFETY: live resource.
                DestBuffer: unsafe { pb_buf.GetGPUVirtualAddress() },
                InfoType: pc_type,
            };
            let to_src = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        // SAFETY: a non-owning copy of the COM pointer; the barrier holds it in ManuallyDrop and never releases it.
                        pResource: unsafe { std::mem::transmute_copy(&pb_buf) },
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                    }),
                },
            };
            let to_uav = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        // SAFETY: a non-owning copy of the COM pointer; the barrier holds it in ManuallyDrop and never releases it.
                        pResource: unsafe { std::mem::transmute_copy(&pb_buf) },
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_SOURCE,
                        StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    }),
                },
            };
            // SAFETY: open list, live buffers kept on list.
            unsafe {
                list4.EmitRaytracingAccelerationStructurePostbuildInfo(&pb_desc, &[as_gpu_va]);
                list4.ResourceBarrier(&[to_src]);
                list4.CopyBufferRegion(&sh.buffer, sh.offset(dest_va), &pb_buf, 0, bytes);
                list4.ResourceBarrier(&[to_uav]);
            }
        }
    }

    fn execute_copy(&self, list: &HostList, dest: u64, src: u64, _mode: u32) {
        if dest == 0 || src == 0 || dest == src {
            return;
        }
        let mut is_blas = false;
        let mut old_as: Option<Arc<HostAs>> = None;
        let mut old_tlas: Option<Arc<HostAs>> = None;
        let mut need_view_sync = false;
        {
            let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&src).cloned() {
                is_blas = existing.kind == AsKind::Blas;
                // Mark aliased so a future build/update at `src` or `dest`
                // allocates a fresh buffer without mutating the copy.
                existing.aliased.store(true, Ordering::Release);
                if is_blas {
                    self.show_copy(list, dest, src);
                }
                let is_tlas = existing.kind == AsKind::Tlas;
                old_as = map.insert(dest, existing.clone());
                let prev_tlas = old_as.as_ref().is_some_and(|old| old.kind == AsKind::Tlas);
                if is_tlas {
                    let mut tlas = self.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(slot) = tlas.iter_mut().find(|(va, _)| *va == dest) {
                        old_tlas = Some(std::mem::replace(&mut slot.1, existing));
                    } else {
                        tlas.push((dest, existing));
                    }
                    need_view_sync = true;
                } else if prev_tlas {
                    let mut tlas = self.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(pos) = tlas.iter().position(|(va, _)| *va == dest) {
                        old_tlas = Some(tlas.swap_remove(pos).1);
                    }
                    need_view_sync = true;
                }
                STATS[4].fetch_add(1, Ordering::Relaxed);
            }
        }
        if need_view_sync {
            self.sync_tlas_views(dest);
        }
        drop(old_as);
        drop(old_tlas);
        if is_blas {
            self.as_map_version.fetch_add(1, Ordering::Release);
            self.lru.lock().unwrap_or_else(|e| e.into_inner()).copied(dest, src, crate::frame::current());
        }
    }
}

fn manager() -> Option<&'static HwRtManager> {
    static MGR: OnceLock<Option<HwRtManager>> = OnceLock::new();
    MGR.get_or_init(|| {
        let host = host()?;
        if !supported(&host.device) {
            tracing::warn!(
                tier = raytracing_tier(&host.device).0,
                "VICTORY_HW_RT=1 requested, but host GPU lacks DXR 1.1"
            );
            return None;
        }
        HwRtManager::new(&host.device)
            .inspect_err(|e| tracing::warn!(error = %e, "hwrt: failed to initialize DXR 1.1 manager"))
            .ok()
    })
    .as_ref()
}

// ---------------------------------------------------------------------------
// Public API for `victory-hle` (`XboxBvhBuilder.dll`) and `victory-gpu`
// ---------------------------------------------------------------------------

/// `XboxBvhBuilder::GetRaytracingAccelerationStructurePrebuildInfo`.
pub fn prebuild_info(
    inputs: *const XboxBuildInputs,
    _stream_desc: *const u8,
    out: *mut XboxPrebuildInfo,
) {
    if out.is_null() {
        return;
    }
    // SAFETY: checked non-null out pointer.
    let out = unsafe { &mut *out };
    *out = XboxPrebuildInfo {
        result_data_max_size: 256,
        scratch_data_size: 256,
        update_scratch_data_size: 256,
    };
    if inputs.is_null() {
        return;
    }
    let Some(mgr) = manager() else { return };
    // Guaranteed post-`sub_140BFB0B0`/`sub_145BBD8F0` init (verified via IDA
    // callgraph): zeroing guest compaction flags here prevents even the startup
    // BLAS wave from setting `ALLOW_COMPACTION` and triggering postbuild/copy.
    disable_guest_compaction_once();
    // SAFETY: checked non-null inputs.
    let inp = unsafe { inputs.read_unaligned() };
    let mut host_geoms = Vec::new();
    let host_inputs = if inp.kind == 0 {
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: pc_build_flags(inp.flags, false),
            NumDescs: inp.num_descs,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: 0,
            },
        }
    } else {
        // SAFETY: title passed valid geometry descriptors for `num_descs`.
        let geoms = unsafe { read_geometries(&inp) };
        host_geoms.reserve(geoms.len());
        for g in geoms {
            match g {
                OwnedGeometry::Triangles {
                    flags,
                    transform3x4,
                    index_format,
                    vertex_format,
                    index_count,
                    vertex_count,
                    vertex_stride,
                    ..
                } => {
                    let vfmt = pc_vertex_format(vertex_format);
                    if dxr_vertex_align(vfmt).is_none() || vertex_count == 0 {
                        continue;
                    }
                    let ifmt_raw = pc_index_format(index_format);
                    let (ifmt, icount) = if index_count > 0 {
                        if !matches!(ifmt_raw, DXGI_FORMAT_R16_UINT | DXGI_FORMAT_R32_UINT) {
                            continue;
                        }
                        (ifmt_raw, (index_count / 3) * 3)
                    } else {
                        (DXGI_FORMAT_UNKNOWN, 0)
                    };
                    host_geoms.push(D3D12_RAYTRACING_GEOMETRY_DESC {
                        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32),
                        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                                // Only non-zero vs zero matters for prebuild sizing.
                                Transform3x4: if transform3x4 != 0 { 16 } else { 0 },
                                IndexFormat: ifmt,
                                VertexFormat: vfmt,
                                IndexCount: icount,
                                VertexCount: vertex_count,
                                IndexBuffer: 0,
                                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                                    StartAddress: 0,
                                    StrideInBytes: if vertex_format == TITLE_QUANT24_VFMT {
                                        12
                                    } else {
                                        (vertex_stride & 0x7FFF).max(format_bytes(vfmt))
                                    },
                                },
                            },
                        },
                    });
                }
                OwnedGeometry::Aabbs {
                    flags,
                    count,
                    stride,
                    ..
                } => {
                    if count == 0 || stride < 24 {
                        continue;
                    }
                    host_geoms.push(D3D12_RAYTRACING_GEOMETRY_DESC {
                        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
                        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32),
                        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                            AABBs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                                AABBCount: count,
                                AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                                    StartAddress: 0,
                                    StrideInBytes: stride,
                                },
                            },
                        },
                    });
                }
            }
        }
        if host_geoms.is_empty() {
            return;
        }
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: pc_build_flags_for(inp.flags, false, true),
            NumDescs: host_geoms.len() as u32,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: host_geoms.as_ptr(),
            },
        }
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: valid inputs and out pointer.
    unsafe { mgr.device5.GetRaytracingAccelerationStructurePrebuildInfo(&host_inputs, &mut info) };
    // Return aligned sizes; keep title scratch tiny since host manages its own VRAM scratch.
    out.result_data_max_size = told_size(info.ResultDataMaxSizeInBytes);
    out.scratch_data_size = 256;
    out.update_scratch_data_size = 256;
    #[cfg(feature = "diagnostics")]
    note_answer("prebuild", [out.result_data_max_size, out.scratch_data_size, out.update_scratch_data_size]);
}

/// Diagnostics (#3706): one line per distinct size answer the title is
/// told (`what`: prebuild, compacted, current), with the result, scratch and
/// update-scratch sizes (a postbuild answer in its first word) and the
/// first word's remainder by 256, as the title places what follows after it.
#[cfg(feature = "diagnostics")]
fn note_answer(what: &'static str, sizes: [u64; 3]) {
    static SEEN: Mutex<Option<std::collections::HashSet<(&'static str, [u64; 3])>>> = Mutex::new(None);
    const MOST: usize = 8192;
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let seen = seen.get_or_insert_with(Default::default);
        if seen.len() >= MOST || !seen.insert((what, sizes)) {
            return;
        }
    }
    tracing::info!(
        builder = "hardware",
        what,
        result = sizes[0],
        scratch = sizes[1],
        update_scratch = sizes[2],
        off_256 = sizes[0] % 256,
        "BVH size answer"
    );
}

/// The size the title is told a structure takes: the host's, at least
/// 256 bytes and a multiple of 256 (the structures' address alignment), so
/// what the title places after it stays aligned.
fn told_size(host: u64) -> u64 {
    host.max(256).next_multiple_of(256)
}

/// How a postbuild-info request of the title is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostbuildAnswer {
    /// Written as a constant (`WriteBufferImmediate`, two dwords): a size.
    Size(u64),
    /// Emitted by the host and copied: this type, this many bytes.
    Host(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_TYPE, u64),
    Skip,
}

/// The compacted and current sizes are the size told at prebuild
/// ([`told_size`]), as the title's own builder path answers them
/// (`VICTORY_BVH_SIZE_ANSWER`, on by default): the title copies the
/// structure into memory of that size and places what follows after it.
/// The host's own numbers are another card's layout, with no promise of
/// being a multiple of 256, and nothing of the title's structure memory is
/// read on this path (the host holds the structures), so only the
/// placement they cause matters (#3706: misaligned views on NVIDIA).
fn postbuild_answer(info_type: u32, told: u64) -> PostbuildAnswer {
    match info_type {
        0 | 3 => PostbuildAnswer::Size(told_size(told)),
        2 => PostbuildAnswer::Host(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_SERIALIZATION, 16),
        _ => PostbuildAnswer::Skip,
    }
}

/// `XboxBvhBuilder::BuildRaytracingAccelerationStructureBatched2X`.
pub fn build_batched2(list: This, num_descs: u32, descs: *const XboxBatchedBuildDesc2) {
    disable_guest_compaction_once();
    if list.is_null() || descs.is_null() || num_descs == 0 {
        return;
    }
    let mut builds = Vec::with_capacity(num_descs as usize);
    for i in 0..num_descs as usize {
        // SAFETY: title passed `num_descs` descriptors.
        let d = unsafe { descs.add(i).read_unaligned() };
        let is_tlas = d.desc.inputs.kind == 0;
        // SAFETY: valid geometry array when BLAS.
        let geometries = unsafe { read_geometries(&d.desc.inputs) };
        let mut postbuild = Vec::new();
        if d.num_postbuild_info_descs > 0 && !d.postbuild_info_descs.is_null() {
            for j in 0..d.num_postbuild_info_descs as usize {
                // SAFETY: title passed `num_postbuild_info_descs` descriptors.
                let p = unsafe { d.postbuild_info_descs.add(j).read_unaligned() };
                postbuild.push((p.dest_buffer, p.info_type));
            }
        }
        builds.push(OwnedBuild {
            dest_va: d.desc.dest_va,
            source_va: d.desc.source_va,
            is_tlas,
            is_rehydrate: false,
            flags: d.desc.inputs.flags,
            num_descs: d.desc.inputs.num_descs,
            instance_descs_va: if is_tlas { d.desc.inputs.descs } else { 0 },
            geometries,
            postbuild,
            deferred: false,
        });
    }
    crate::list::record_hwrt(list, HwRtOp::Build(builds));
}

/// `XboxBvhBuilder::BuildRaytracingAccelerationStructure`.
pub fn build_single(
    list: This,
    desc: *const XboxBuildDesc,
    num_postbuild: u32,
    postbuild: *const XboxPostbuildDesc,
) {
    if list.is_null() || desc.is_null() {
        return;
    }
    // SAFETY: checked non-null.
    let d = unsafe { desc.read_unaligned() };
    let batched = XboxBatchedBuildDesc2 {
        desc: d,
        num_postbuild_info_descs: num_postbuild,
        _pad: 0,
        postbuild_info_descs: postbuild,
        stream_desc: [0, 0],
    };
    build_batched2(list, 1, &batched);
}

/// `XboxBvhBuilder::RehydrateRaytracingAccelerationStructureBatched2X` (and `BatchedX`).
pub fn rehydrate_batched2(
    list: This,
    num_descs: u32,
    descs: *const XboxBuildDesc,
    _src_vas: *const u64,
) -> HRESULT {
    if list.is_null() || (num_descs > 0 && descs.is_null()) {
        return E_INVALIDARG;
    }
    if num_descs == 0 {
        return S_OK;
    }
    let mut builds = Vec::with_capacity(num_descs as usize);
    for i in 0..num_descs as usize {
        // SAFETY: title passed `num_descs` descriptors.
        let d = unsafe { descs.add(i).read_unaligned() };
        // SAFETY: rehydration descriptors contain full `D3D12_RAYTRACING_GEOMETRY_DESC` buffers!
        let geometries = unsafe { read_geometries(&d.inputs) };
        builds.push(OwnedBuild {
            dest_va: d.dest_va,
            source_va: 0,
            is_tlas: false,
            is_rehydrate: true,
            flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32,
            num_descs: d.inputs.num_descs,
            instance_descs_va: 0,
            geometries,
            postbuild: Vec::new(),
            deferred: false,
        });
    }
    STATS[3].fetch_add(u64::from(num_descs), Ordering::Relaxed);
    crate::list::record_hwrt(list, HwRtOp::Build(builds));
    S_OK
}

/// `XboxBvhBuilder::CopyRaytracingAccelerationStructure`.
pub fn copy_as(list: This, dest_va: u64, src_va: u64, mode: u32) {
    if list.is_null() || dest_va == 0 || src_va == 0 {
        return;
    }
    crate::list::record_hwrt(
        list,
        HwRtOp::Copy {
            dest: dest_va,
            src: src_va,
            mode,
        },
    );
}

/// Executes a recorded `HwRtOp` on a real `HostList` (now, or in the title
/// list's order with `VICTORY_THIN=1`: `crate::list::external`). Whether it
/// bound a pipeline of its own.
pub(crate) fn execute_op(list: &HostList, op: HwRtOp) -> bool {
    let Some(mgr) = manager() else { return false };
    let mut bound = false;
    let _span = crate::timeline::span("hwrt: an op");
    if !live_enabled() {
        match op {
            HwRtOp::Build(builds) => mgr.pause_builds(list, &mut bound, builds),
            HwRtOp::Copy { dest, src, mode } => mgr.pause_copy(list, dest, src, mode),
        }
        return bound;
    }
    match op {
        HwRtOp::Build(builds) => {
            // A marker before each piece of our own work on the card
            // (diagnostics, `VICTORY_D3D12_DRED=1`): a device removal among
            // the structure builds names them (#3706: none of the title's
            // commands was among those a removal stopped). BLAS work goes
            // in chunks with markers of their own (`blas_work`).
            let mut run: Vec<OwnedBuild> = Vec::new();
            for b in builds {
                if !b.is_tlas {
                    run.push(b);
                    continue;
                }
                // The BLAS requests before it, and those waiting from
                // earlier frames within the budget, first.
                mgr.blas_work(list, &mut bound, std::mem::take(&mut run));
                #[cfg(feature = "diagnostics")]
                {
                    let (dest, source) = (b.dest_va, b.source_va);
                    list.note_op(|| format!("hardware RT: TLAS build {dest:#x} (from {source:#x}, instance remap first)"));
                }
                mgr.execute_build(list, &mut bound, &b);
            }
            if !run.is_empty() {
                mgr.blas_work(list, &mut bound, run);
            }
        }
        HwRtOp::Copy { dest, src, mode } => {
            mgr.copy_waiting(list, &mut bound, dest, src);
            mgr.execute_copy(list, dest, src, mode);
        }
    }
    bound
}

impl HwRtManager {
    /// Handles AS build requests while live RT is paused (`!live_enabled()`):
    /// skips all TLAS builds and dynamic BLAS refits (zero GPU/CPU cost),
    /// records new static/rehydrate BLAS recipes in `lru.evicted` so resuming
    /// RT rebuilds visible meshes automatically, and still answers rare
    /// postbuild-info queries so the title never reads uninitialized sizes.
    fn pause_builds(&self, list: &HostList, bound: &mut bool, builds: Vec<OwnedBuild>) {
        let frame = crate::frame::current();
        let mut need_postbuild: Vec<OwnedBuild> = Vec::new();
        let mut deferred_blas: Vec<OwnedBuild> = Vec::new();
        for b in builds {
            if !b.postbuild.is_empty() {
                need_postbuild.push(b);
            } else if !b.is_tlas && b.dest_va != 0 {
                deferred_blas.push(b);
            }
        }
        if !deferred_blas.is_empty() {
            let mut dropped: Vec<Arc<HostAs>> = Vec::new();
            let mut removed_tlas: Vec<u64> = Vec::new();
            let mut changed = false;
            {
                // Lock order: `queue` -> `lru` -> `as_map` -> `shown` -> `tlas_map`.
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
                let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
                let mut shown = self.shown.write().unwrap_or_else(|e| e.into_inner());
                for b in &deferred_blas {
                    let is_update = (b.flags
                        & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32)
                        != 0;
                    if is_update && map.contains_key(&b.dest_va) {
                        continue;
                    }
                    q.waiting.remove(b.dest_va);
                    lru.record_paused(b, frame);
                    if let Some(old) = map.remove(&b.dest_va) {
                        old.revoke();
                        if old.kind == AsKind::Tlas {
                            removed_tlas.push(b.dest_va);
                        }
                        dropped.push(old);
                        changed = true;
                    }
                    if shown.remove(&b.dest_va).is_some() {
                        changed = true;
                    }
                }
                if !removed_tlas.is_empty() {
                    let mut tlas = self.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                    let mut i = 0;
                    while i < tlas.len() {
                        if removed_tlas.contains(&tlas[i].0) {
                            dropped.push(tlas.swap_remove(i).1);
                        } else {
                            i += 1;
                        }
                    }
                }
            }
            for va in removed_tlas {
                self.sync_tlas_views(va);
            }
            drop(dropped);
            if changed {
                self.tlas_table_epoch.fetch_add(1, Ordering::Release);
                self.as_map_version.fetch_add(1, Ordering::Release);
            }
        }
        if !need_postbuild.is_empty() {
            let mut run: Vec<OwnedBuild> = Vec::new();
            for b in need_postbuild {
                if !b.is_tlas {
                    run.push(b);
                } else {
                    if !run.is_empty() {
                        self.blas_work(list, bound, std::mem::take(&mut run));
                    }
                    self.execute_build(list, bound, &b);
                }
            }
            if !run.is_empty() {
                self.blas_work(list, bound, run);
            }
        }
    }

    /// Handles AS copy requests while live RT is paused (`!live_enabled()`):
    /// aliases already-built structures in `as_map` (zero GPU work) or
    /// propagates deferred recipes inside `lru.evicted`.
    fn pause_copy(&self, list: &HostList, dest: u64, src: u64, mode: u32) {
        let src_built = self
            .as_map
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&src);
        if src_built {
            self.execute_copy(list, dest, src, mode);
            return;
        }
        let frame = crate::frame::current();
        let mut dropped: Vec<Arc<HostAs>> = Vec::new();
        let mut removed_tlas = false;
        let mut changed = false;
        {
            // Lock order: `queue` -> `lru` -> `as_map` -> `shown` -> `tlas_map`.
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
            let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
            let mut shown = self.shown.write().unwrap_or_else(|e| e.into_inner());
            q.waiting.remove(dest);
            lru.copied_paused(dest, src, frame);
            if let Some(old) = map.remove(&dest) {
                old.revoke();
                removed_tlas = old.kind == AsKind::Tlas;
                dropped.push(old);
                changed = true;
            }
            if shown.remove(&dest).is_some() {
                changed = true;
            }
            if removed_tlas {
                let mut tlas = self.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                if let Some(pos) = tlas.iter().position(|(va, _)| *va == dest) {
                    dropped.push(tlas.swap_remove(pos).1);
                }
            }
        }
        if removed_tlas {
            self.sync_tlas_views(dest);
        }
        drop(dropped);
        if changed {
            self.tlas_table_epoch.fetch_add(1, Ordering::Release);
            self.as_map_version.fetch_add(1, Ordering::Release);
        }
    }
}

/// Releases idle pooled HWRT scratch, BLAS-recycle, and readback buffers under
/// VRAM pressure (called from `host::trim` when adapter local usage passes 80%).
pub(crate) fn trim_pools() {
    if !requested() {
        return;
    }
    let Some(mgr) = manager() else { return };
    let mut dropped = mgr
        .leases
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain_all();
    dropped.extend(
        mgr.blas_pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain_all(),
    );
    dropped.extend(
        mgr.readbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain_all(),
    );
    // Published BLAS remap tables are a cache too: let them go first, past the
    // fences they may still be read behind (`Drop` retires them).
    let tables = std::mem::take(
        &mut *mgr
            .blas_tables
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    );
    if !dropped.is_empty() {
        crate::host::retire_resources(dropped);
    }
    drop(tables);
    let evicted = {
        let mut cache = mgr.decoded_ibs.write().unwrap_or_else(|e| e.into_inner());
        HwRtManager::sweep_decoded_ib_slabs(
            &mut cache,
            UPLOAD_SLAB_TRIM_BYTES,
            (UPLOAD_SLAB_TRIM_BYTES * 3) / 4,
            DECODED_IB_MAX,
        )
    };
    drop(evicted);
    let dropped_slab = mgr
        .upload_slabs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drop_current_if_unreferenced();
    drop(dropped_slab);
}

/// Returns the host DXR TLAS GPU VA for `console_tlas_va` (keeping both its
/// buffer and its `HostAs`/`BlasRefs` alive on `list`), or the valid empty
/// dummy TLAS if not built yet or paused.
pub(crate) fn tlas_gpu_va(list: &HostList, console_tlas_va: u64) -> u64 {
    let Some(mgr) = manager() else { return 0 };
    if live_enabled() && console_tlas_va != 0 {
        let tlas = mgr.tlas_map.read().unwrap_or_else(|e| e.into_inner());
        if let Some((_, entry)) = tlas.iter().find(|(va, _)| *va == console_tlas_va) {
            STATS[6].fetch_add(1, Ordering::Relaxed);
            if list.first_use((1usize << 61) | (Arc::as_ptr(entry) as usize)) {
                list.keep(&entry.buffer);
                list.hold(Box::new(entry.clone()));
            }
            return entry.gpu_va;
        }
        STATS[7].fetch_add(1, Ordering::Relaxed);
    }
    if list.first_use((1usize << 61) | (Arc::as_ptr(&mgr.empty_tlas) as usize)) {
        list.keep(&mgr.empty_tlas.buffer);
    }
    mgr.empty_tlas.gpu_va
}

/// Returns `(host_tlas_gpu_va, kept_resource, pin)` for a host descriptor heap
/// SRV (`empty_tlas` while live RT is paused). Holding `pin` keeps the TLAS's
/// `HostAs` and `BlasRefs` alive for as long as the descriptor slot points to it.
pub(crate) fn tlas_for_descriptor(console_tlas_va: u64) -> Option<(u64, ID3D12Resource, TlasPin)> {
    let mgr = manager()?;
    if live_enabled() && console_tlas_va != 0 {
        let tlas = mgr.tlas_map.read().unwrap_or_else(|e| e.into_inner());
        if let Some((_, entry)) = tlas.iter().find(|(va, _)| *va == console_tlas_va) {
            STATS[6].fetch_add(1, Ordering::Relaxed);
            return Some((entry.gpu_va, entry.buffer.clone(), TlasPin(entry.clone())));
        }
        STATS[7].fetch_add(1, Ordering::Relaxed);
    }
    Some((
        mgr.empty_tlas.gpu_va,
        mgr.empty_tlas.buffer.clone(),
        TlasPin(mgr.empty_tlas.clone()),
    ))
}

/// Deterministic O(1) BLAS eviction fed by `RtBvhHeapFree` (`RVA +0x00BFAFB0`).
///
/// The title sub-allocates all BLAS buffers inside a persistent 500 MiB
/// `RtBvhHeap` (`qword_148420808`) that never calls `VirtualFree`/`XMemFree`,
/// so `title_memory_freed` never fires on BLAS eviction. Calling this when
/// `RtBvhHeapFree` frees `guest_va` (already 2-frame GPU-fence-deferred by
/// `sub_140BFAEA0`, with in-flight host buffers additionally pinned by
/// `retire`/`BlasRefs`) prevents the 1.5 GiB host BLAS VRAM leak and eliminates
/// stale VA collisions on recycled sub-heap addresses.
pub extern "system" fn on_blas_freed(guest_va: u64) {
    if guest_va == 0 || !requested() || !blas_free_hook_enabled() {
        return;
    }
    let Some(mgr) = manager() else { return };
    let mut removed_tlas_entry: Option<Arc<HostAs>> = None;
    let removed_entry = {
        let mut map = mgr.as_map.write().unwrap_or_else(|e| e.into_inner());
        let entry = map.remove(&guest_va);
        if entry.as_ref().is_some_and(|e| e.kind == AsKind::Tlas) {
            let mut tlas = mgr.tlas_map.write().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = tlas.iter().position(|(va, _)| *va == guest_va) {
                removed_tlas_entry = Some(tlas.swap_remove(pos).1);
            }
        }
        entry
    };
    if let Some(entry) = &removed_entry {
        entry.revoke();
    }
    let removed = removed_entry.is_some();
    let was_tlas = removed_entry.as_ref().is_some_and(|e| e.kind == AsKind::Tlas);
    if was_tlas {
        mgr.sync_tlas_views(guest_va);
    }
    drop(removed_entry);
    drop(removed_tlas_entry);
    let hidden = mgr.hide_single(guest_va);
    let wait_removed = {
        let mut q = mgr.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.waiting.remove(guest_va).is_some()
    };
    let evicted_removed = {
        let mut lru = mgr.lru.lock().unwrap_or_else(|e| e.into_inner());
        lru.forget_single(guest_va)
    };
    if hidden || wait_removed || evicted_removed {
        mgr.tlas_table_epoch.fetch_add(1, Ordering::Release);
        mgr.as_map_version.fetch_add(1, Ordering::Release);
    }
    let count = u64::from(removed) + u64::from(wait_removed);
    if count > 0 {
        STATS[5].fetch_add(count, Ordering::Relaxed);
    }
}

/// Evicts cached IB geometry (`decoded_ibs`, `validated_ibs`) intersecting
/// `[at, at + len)` when streaming chunks are released or overwritten in-place
/// (e.g. `uma_hooks::vertex_copy_filled`), without disturbing `as_map` BLAS
/// outputs.
pub fn forget_geometry_range(at: usize, len: usize) {
    if len == 0 || !requested() {
        return;
    }
    let lo = at as u64;
    let hi = lo.saturating_add(len as u64);
    if lo >= hi {
        return;
    }
    let Some(mgr) = manager() else { return };
    let hi_inc = hi - 1;
    if mgr.decoded_ib_buckets.any_in(lo, hi) {
        let bounds = (
            Bound::Included((lo, 0, 0, false)),
            Bound::Included((hi_inc, u32::MAX, u32::MAX, true)),
        );
        let hit = mgr
            .decoded_ibs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_bounds(bounds);
        if hit {
            let gone = mgr
                .decoded_ibs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove_bounds(bounds);
            drop(gone);
        }
    }
    if mgr.validated_ib_buckets.any_in(lo, hi) {
        let bounds = (
            Bound::Included((lo, 0, i32::MIN)),
            Bound::Included((hi_inc, u32::MAX, i32::MAX)),
        );
        let hit = mgr
            .validated_ibs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_bounds(bounds);
        if hit {
            let _ = mgr
                .validated_ibs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove_bounds(bounds);
        }
    }
}

/// Evicts any host acceleration structures keyed inside `[at, at + len)` when
/// the title frees or unmaps that memory.
///
/// Called at high frequency (1,000–3,000 times/sec) by `xmem::soft` scattered
/// maps on 64 KiB pages that rarely overlap RT structures or geometry IBs.
/// Each map is gated by an L1-resident lock-free 1 MiB [`VaBuckets`] filter
/// and performs a read-locked `O(log N)` `BTreeMap` range probe before taking
/// any exclusive write lock, eliminating linear scans and `victory-submit`
/// contention.
pub(crate) fn title_memory_freed(at: usize, len: usize) {
    if len == 0 || !requested() {
        return;
    }
    let Some(mgr) = manager() else { return };
    let lo = at as u64;
    let hi = lo.saturating_add(len as u64);
    if lo >= hi {
        return;
    }
    let hi_inc = hi - 1;
    let mut removed = 0usize;

    if mgr.as_map_buckets.any_in(lo, hi) {
        let hit = mgr
            .as_map
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_bounds(lo..hi);
        if hit {
            let mut retired_tlas: Vec<(u64, Arc<HostAs>)> = Vec::new();
            let gone = {
                let mut map = mgr.as_map.write().unwrap_or_else(|e| e.into_inner());
                let gone = map.remove_bounds(lo..hi);
                if gone.iter().any(|(_, a)| a.kind == AsKind::Tlas) {
                    let mut tlas = mgr.tlas_map.write().unwrap_or_else(|e| e.into_inner());
                    let mut i = 0;
                    while i < tlas.len() {
                        if lo <= tlas[i].0 && tlas[i].0 < hi {
                            retired_tlas.push(tlas.swap_remove(i));
                        } else {
                            i += 1;
                        }
                    }
                }
                gone
            };
            removed += gone.len();
            for (_, entry) in &gone {
                entry.revoke();
            }
            let removed_tlas_vas: Vec<u64> = retired_tlas.iter().map(|&(va, _)| va).collect();
            for va in removed_tlas_vas {
                mgr.sync_tlas_views(va);
            }
            drop(gone);
            drop(retired_tlas);
        }
    }

    let mut shown_removed = false;
    if mgr.shown_buckets.any_in(lo, hi) {
        let hit = mgr
            .shown
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_bounds(lo..hi);
        if hit {
            let old = mgr
                .shown
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove_bounds(lo..hi);
            if !old.is_empty() {
                shown_removed = true;
                retire(old.into_iter().map(|(_, s)| s).collect::<Vec<_>>());
            }
        }
    }

    // Requests waiting for a structure there go with it.
    if mgr.queue_buckets.any_in(lo, hi) {
        removed += mgr
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .remove_range(lo, hi);
    }

    // Nor are those evicted built again.
    if mgr.lru_buckets.any_in(lo, hi) {
        mgr.lru.lock().unwrap_or_else(|e| e.into_inner()).forget_range(lo, hi);
    }

    if mgr.decoded_ib_buckets.any_in(lo, hi) {
        let bounds = (
            Bound::Included((lo, 0, 0, false)),
            Bound::Included((hi_inc, u32::MAX, u32::MAX, true)),
        );
        let hit = mgr
            .decoded_ibs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_bounds(bounds);
        if hit {
            let gone = mgr
                .decoded_ibs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove_bounds(bounds);
            drop(gone);
        }
    }

    if mgr.validated_ib_buckets.any_in(lo, hi) {
        let bounds = (
            Bound::Included((lo, 0, i32::MIN)),
            Bound::Included((hi_inc, u32::MAX, i32::MAX)),
        );
        let hit = mgr
            .validated_ibs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_bounds(bounds);
        if hit {
            let _ = mgr
                .validated_ibs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove_bounds(bounds);
        }
    }

    if removed > 0 || shown_removed {
        mgr.tlas_table_epoch.fetch_add(1, Ordering::Release);
        mgr.as_map_version.fetch_add(1, Ordering::Release);
    }
    if removed > 0 {
        STATS[5].fetch_add(removed as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::{FAR_BITS, LEASE_MIN, LEASE_SPARE, LeasePool, NAN_BITS, SANITIZE_HLSL, lift_class, sane_position, sane_triangle};
    use super::{Backlog, BlasJob, Budget, Caps, Remap, chunks, remap_lookup, table_entries};
    use std::collections::HashSet;
    use victory_shader::emit::RayQueries;

    const SMALL: Caps = Caps { builds: 2, bytes: 100, refits: 3 };

    /// #3706: every size the title is told, at prebuild and after a build,
    /// is a multiple of 256, so what the title places after a structure
    /// keeps its alignment, whatever the host's own numbers are.
    #[test]
    fn every_size_told_to_the_title_is_a_multiple_of_256() {
        use super::{PostbuildAnswer, postbuild_answer, told_size};
        for host in [0, 1, 8, 200, 256, 257, 0x1234_5678, 0x1_0000_0008] {
            let told = told_size(host);
            assert!(told >= host.max(256) && told.is_multiple_of(256) && told - host.max(256) < 256, "{host:#x} -> {told:#x}");
            for kind in [0, 3] {
                assert_eq!(postbuild_answer(kind, host), PostbuildAnswer::Size(told), "kind {kind}");
            }
        }
        // A compacted size is never more than the size told at prebuild.
        assert_eq!(postbuild_answer(0, told_size(1000)), PostbuildAnswer::Size(told_size(1000)));
        assert!(matches!(postbuild_answer(2, 0x1234), PostbuildAnswer::Host(_, 16)));
        for kind in [1, 0x10, 7] {
            assert_eq!(postbuild_answer(kind, 0x1234), PostbuildAnswer::Skip);
        }
    }

    /// The title's quant24 vertices (`VertexFormat` 16): two 24-bit
    /// components whose low bytes are the first u16's (its high byte the
    /// first component's, its low byte the second's) and a 16-bit third,
    /// then `min + q * step` and the header's axis code. This packing matches
    /// the console's own leaves to float rounding (24 dumped structures); the
    /// low bytes the other way round were off by up to 255 steps.
    #[test]
    fn quant24_vertices_decode_with_the_titles_packing_and_axis_codes() {
        let header = |code: u32, bias: [f32; 3]| -> Vec<u8> {
            let mut h = Vec::new();
            for f in bias {
                h.extend_from_slice(&f.to_le_bytes());
            }
            h.extend_from_slice(&code.to_le_bytes());
            for f in [0.5f32, 0.25, 2.0, 4.0] {
                h.extend_from_slice(&f.to_le_bytes());
            }
            h
        };
        let vertex: [u16; 4] = [0x1234, 0x0002, 0x0003, 0x0005];
        // q = (0x212, 0x334, 5) = (530, 820, 5): (1 + 265, 2 + 205, 3 + 10).
        for (code, want) in [(2u32, [266.0f32, 207.0, 13.0]), (1, [207.0, 13.0, 266.0]), (0, [13.0, 207.0, 266.0])] {
            let mut bytes = header(code, [1.0, 2.0, 3.0]);
            for _ in 0..2 {
                for c in vertex {
                    bytes.extend_from_slice(&c.to_le_bytes());
                }
            }
            let vb = bytes.as_ptr() as u64 + 0x20;
            let mut stage = Vec::new();
            let (at, ..) = super::decode_title_quant24_vb(vb, 2, 8, &mut stage).expect("decoded");
            let got: Vec<f32> = stage[at as usize..]
                .chunks(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            assert_eq!(got, [want, want].concat(), "axis code {code}");
        }
        let mut bad = header(2, [f32::NAN, 0.0, 0.0]);
        bad.extend_from_slice(&[0; 8]);
        let vb = bad.as_ptr() as u64 + 0x20;
        assert_eq!(super::decode_title_quant24_vb(vb, 1, 8, &mut Vec::new()).err(), Some("header not finite"));
        // Nothing there before the vertices: no header.
        assert_eq!(super::decode_title_quant24_vb(0x20, 1, 8, &mut Vec::new()).err(), Some("header unreadable"));
    }

    /// The title's meshlet index buffers (`IndexFormat` 53): a header, 16-byte
    /// meshlet headers, packed triangles and the u16 vertex indices they reach
    /// through their meshlet's `base_vi` (bit 16 from `m0` bit 14), read by
    /// copies of title memory. A triangle of no meshlet, or reaching past the
    /// vertex count, degenerates; the winding flag swaps the first and last
    /// index; a header that is not one asks for more than is there.
    #[test]
    fn a_meshlet_stamp_is_that_of_the_bytes_however_split() {
        // A decode stamps its two reads, the cache's look one read of the
        // same memory: the stamps must agree, and differ for one byte.
        let bytes: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        let whole = super::stamp_of([&bytes[..]]);
        for at in [0, 1, 7, 8, 13, 64, 999, 1000] {
            assert_eq!(
                super::stamp_of([&bytes[..at], &bytes[at..]]),
                whole,
                "split at {at}"
            );
        }
        let mut other = bytes.clone();
        other[500] ^= 1;
        assert_ne!(super::stamp_of([&other[..]]), whole);
        let at = bytes.as_ptr() as u64;
        assert_eq!(super::meshlet_stamp(at, 1000), Some(whole));
    }

    #[test]
    fn meshlet_index_buffers_decode_by_their_meshlets() {
        let tri = |m: u32, l: [u32; 3]| l[0] | (l[1] << 7) | (l[2] << 14) | (m << 21);
        let mut words: Vec<u32> = vec![3 | (0x5 << 17), 5, 0];
        for (m0, m1) in [(0, 0), (0, 4), (1 << 14, 1)] {
            words.extend([m0, m1, 0, 0]);
        }
        words.extend([tri(0, [0, 1, 2]), tri(1, [0, 1, 2]), tri(2, [0, 1, 2]), tri(0, [0, 1, 3]), tri(7, [0, 1, 2])]);
        let mut vi = vec![0u16; 0x1_0001 + 3];
        vi[..7].copy_from_slice(&[0, 1, 2, 9, 3, 4, 5]);
        vi[0x1_0001..].copy_from_slice(&[5, 6, 7]);
        words.extend(vi.chunks(2).map(|p| u32::from(p[0]) | (u32::from(p[1]) << 16)));
        let ib = words.as_ptr() as u64;
        let decode = |icount: u32, flip: bool| {
            let mut stage = vec![0xAA; 3];
            let (at, n, ..) = super::decode_title_meshlet_ib(ib, icount, 8, flip, true, &mut stage).expect("decoded");
            let got: Vec<u16> = stage[at as usize..].chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            assert_eq!((at, got.len()), (16, n as usize));
            got
        };
        assert_eq!(decode(15, false), [0, 1, 2, 3, 4, 5, 5, 6, 7, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode(15, true), [2, 1, 0, 5, 4, 3, 7, 6, 5, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode(6, false), [0, 1, 2, 3, 4, 5]);
        let mut bogus = words.clone();
        bogus[1] = 0x7FFF_FFFF;
        assert_eq!(super::decode_title_meshlet_ib(bogus.as_ptr() as u64, 15, 8, false, true, &mut Vec::new()), None);
    }

    fn order(taken: Vec<(u64, u64, BlasJob)>) -> Vec<u64> {
        taken.into_iter().map(|(k, _, _)| k).collect()
    }

    #[test]
    fn waiting_builds_go_oldest_first_and_none_waits_for_ever() {
        let mut budget = Budget::new(SMALL);
        let mut q: Backlog<u64> = Backlog::new();
        for k in 1..=5 {
            q.push(k, k, BlasJob::Build, 10);
        }
        budget.roll(1);
        assert_eq!(order(q.take(&mut budget)), [1, 2]);
        // A newer request for one waiting keeps its first place.
        assert!(!q.push(4, 40, BlasJob::Rehydrate, 10));
        q.push(6, 6, BlasJob::Build, 10);
        assert_eq!(order(q.take(&mut budget)), Vec::<u64>::new(), "the frame's budget is spent");
        budget.roll(2);
        let taken = q.take(&mut budget);
        assert_eq!(taken.iter().map(|t| (t.0, t.1)).collect::<Vec<_>>(), [(3, 3), (4, 40)]);
        budget.roll(3);
        assert_eq!(order(q.take(&mut budget)), [5, 6]);
        assert_eq!(q.len(), 0);
    }

    #[test]
    fn one_build_past_the_byte_cap_still_goes_alone_and_none_passes_it() {
        let mut budget = Budget::new(SMALL);
        let mut q: Backlog<u64> = Backlog::new();
        q.push(1, 1, BlasJob::Build, 10);
        q.push(2, 2, BlasJob::Build, 1_000);
        q.push(3, 3, BlasJob::Build, 1);
        budget.roll(1);
        // 2 does not fit after 1; 3 would, but does not pass it.
        assert_eq!(order(q.take(&mut budget)), [1]);
        budget.roll(2);
        assert_eq!(order(q.take(&mut budget)), [2], "alone in its frame, whatever its size");
        budget.roll(3);
        assert_eq!(order(q.take(&mut budget)), [3]);
    }

    #[test]
    fn refits_have_their_own_budget_and_order() {
        let mut budget = Budget::new(SMALL);
        let mut q: Backlog<u64> = Backlog::new();
        for k in 1..=3 {
            q.push(k, k, BlasJob::Build, 10);
        }
        for k in 10..=14 {
            q.push(k, k, BlasJob::Refit, 0);
        }
        budget.roll(1);
        assert_eq!(order(q.take(&mut budget)), [1, 2, 10, 11, 12]);
        budget.roll(2);
        assert_eq!(order(q.take(&mut budget)), [3, 13, 14]);
        assert_eq!(budget.roll(3), Some((1, 0)));
    }

    #[test]
    fn a_freed_structure_stops_waiting() {
        let mut q: Backlog<u64> = Backlog::new();
        for k in [0x100, 0x200, 0x300] {
            q.push(k, k, BlasJob::Build, 1);
        }
        assert_eq!(q.retain(|k| k != 0x200), 1);
        assert_eq!(q.keys().collect::<Vec<_>>(), [0x100, 0x300]);
        assert!(q.remove(0x100).is_some());
        assert_eq!(q.keys().collect::<Vec<_>>(), [0x300]);
    }

    #[test]
    fn instances_of_a_blas_not_built_yet_are_masked_never_given_its_old_structure() {
        let live = [(0x1000, 0xA000), (0x2000, 0xB000)];
        // 0x2000 has an old structure but its new build waits; 0x3000 has none yet.
        let waiting: HashSet<u64> = [0x2000, 0x3000].into_iter().collect();
        let (table, named) = table_entries(4096, &live, &waiting);
        assert_eq!(remap_lookup(&table, 0x1000), Remap::Host(0xA000));
        assert_eq!(remap_lookup(&table, 0x2000), Remap::NotReady);
        assert_eq!(remap_lookup(&table, 0x3000), Remap::NotReady);
        assert_eq!(remap_lookup(&table, 0x4000), Remap::Missing);
        assert_eq!(named, [0], "the table keeps alive only what it names");
        // Built: named again.
        let (table, _) = table_entries(4096, &live, &HashSet::new());
        assert_eq!(remap_lookup(&table, 0x2000), Remap::Host(0xB000));
    }

    #[test]
    fn the_remap_masks_and_counts_a_blas_not_built_yet_and_compiles() {
        assert!(super::REMAP_HLSL.contains("not_ready = !found;"));
        assert!(super::REMAP_HLSL.contains("g_stats.InterlockedAdd(16, 1, seen)"));
        let code = crate::host::compile(super::REMAP_HLSL, windows::core::s!("remap"), windows::core::s!("cs_5_1"));
        assert!(matches!(&code, Ok(c) if !c.is_empty()), "REMAP_HLSL compiles: {:?}", code.err());
    }

    #[test]
    fn blas_work_is_cut_into_chunks_by_count_and_bytes_in_order() {
        assert_eq!(chunks(&[], 4, 100), Vec::<std::ops::Range<usize>>::new());
        assert_eq!(chunks(&[1; 10], 4, 100), [0..4, 4..8, 8..10]);
        assert_eq!(chunks(&[60, 60, 30, 10, 500, 1], 4, 100), [0..1, 1..4, 4..5, 5..6]);
    }

    #[test]
    fn positions_not_finite_or_past_1e10_become_nan_and_others_stay() {
        assert_eq!(FAR_BITS, 1e10f32.to_bits(), "the bound is 1e10");
        let kept = [[0.0, -0.0, 1.0], [1e10, -1e10, 5e9], [f32::MIN_POSITIVE, -3.5, 123_456.78]];
        for p in kept {
            assert_eq!(sane_position(p).map(f32::to_bits), p.map(f32::to_bits), "{p:?} kept as is");
        }
        let far = f32::from_bits(FAR_BITS + 1);
        for p in [[f32::INFINITY, 0.0, 0.0], [0.0, f32::NEG_INFINITY, 0.0], [0.0, 0.0, f32::NAN], [far, 0.0, 0.0], [0.0, -far, 0.0], [1.0, 2.0, -3e38]] {
            let s = sane_position(p);
            assert!(s.iter().all(|c| c.to_bits() == NAN_BITS), "{p:?} becomes NaN (an inactive triangle), got {s:?}");
        }
    }

    #[test]
    fn triangles_naming_a_vertex_past_the_count_become_0_0_0_in_their_place() {
        assert_eq!(sane_triangle([0, 1, 2], 3), [0, 1, 2]);
        assert_eq!(sane_triangle([2, 2, 2], 3), [2, 2, 2]);
        assert_eq!(sane_triangle([0, 1, 3], 3), [0, 0, 0], "one index at the count");
        assert_eq!(sane_triangle([u32::MAX, 0, 1], 3), [0, 0, 0]);
        assert_eq!(sane_triangle([0, 0, 0], 0), [0, 0, 0], "no vertex: degenerate");
        // A buffer keeps one triangle per triangle: `PrimitiveIndex` stays.
        let ib = [0u32, 1, 2, 7, 1, 2, 3, 4, 5];
        let out: Vec<[u32; 3]> = ib.chunks(3).map(|t| sane_triangle([t[0], t[1], t[2]], 6)).collect();
        assert_eq!(out, [[0, 1, 2], [0, 0, 0], [3, 4, 5]]);
    }

    #[test]
    fn the_card_copies_follow_the_cpu_rules_and_compile() {
        assert!(SANITIZE_HLSL.contains("0x501502F9u"), "copy_vb compares FAR_BITS");
        assert!(SANITIZE_HLSL.contains("0x7FC00000u"), "copy_vb writes NAN_BITS");
        assert!(SANITIZE_HLSL.contains("tri.x >= limit || tri.y >= limit || tri.z >= limit"));
        for entry in [windows::core::s!("clamp_ib"), windows::core::s!("copy_vb")] {
            let code = crate::host::compile(SANITIZE_HLSL, entry, windows::core::s!("cs_5_1"));
            assert!(matches!(&code, Ok(c) if !c.is_empty()), "SANITIZE_HLSL compiles: {:?}", code.err());
        }
    }

    #[test]
    fn a_lease_is_never_handed_out_twice_while_held_and_is_reused_once_given_back() {
        let mut pool: LeasePool<u32> = LeasePool::new();
        assert_eq!(LeasePool::<u32>::bucket(1), LEASE_MIN);
        assert_eq!(LeasePool::<u32>::bucket(LEASE_MIN + 1), LEASE_MIN * 2);
        assert_eq!(LeasePool::<u32>::bucket(3 << 20), 4 << 20);
        let b = LeasePool::<u32>::bucket(1 << 20);
        // Two builds in flight (two lists): neither finds a spare, both make
        // their own.
        assert_eq!(pool.take(b), None);
        assert_eq!(pool.take(b), None);
        // The first list is reset: its piece is the next build's.
        assert_eq!(pool.give(b, 1), None);
        assert_eq!(pool.take(LeasePool::<u32>::bucket(2 << 20)), None, "another size: not that piece");
        assert_eq!(pool.take(b), Some(1));
        assert_eq!(pool.take(b), None, "taken: not handed out again");
        // Past the spare bound a piece given back is let go.
        let big = LEASE_SPARE / 2;
        assert_eq!(pool.give(big, 2), None);
        assert_eq!(pool.give(big, 3), None);
        assert_eq!(pool.give(b, 4), Some(4), "over the spare bound: let go");
        assert_eq!(pool.free_bytes, LEASE_SPARE);
        assert!(pool.take(big).is_some());
        assert_eq!(pool.free_bytes, big);
    }

    #[test]
    fn a_program_is_counted_by_how_many_of_its_loops_were_lifted() {
        let q = |found: [u16; 2], lifted: [u16; 2]| RayQueries { found, lifted, ..Default::default() };
        assert_eq!(lift_class(&RayQueries::default()), None, "no traversal loop: not counted");
        assert_eq!(lift_class(&q([2, 3], [2, 3])), Some(0), "all lifted");
        assert_eq!(lift_class(&q([2, 3], [1, 3])), Some(1), "partly");
        assert_eq!(lift_class(&q([0, 4], [0, 0])), Some(2), "none: the software walk");
    }

    // --- BLAS budget, least recently used out (#3706) ---

    use super::{BlasLru, BlasMemory, Ledger, LiveBlas, OwnedBuild, OwnedGeometry, blas_budget, marked};

    fn blas(dest: u64, flags: u32) -> OwnedBuild {
        OwnedBuild {
            dest_va: dest,
            source_va: dest,
            is_tlas: false,
            is_rehydrate: false,
            flags,
            num_descs: 1,
            instance_descs_va: 0,
            geometries: vec![OwnedGeometry::Aabbs { flags: 0, count: 1, start_address: 0x1000, stride: 24 }],
            postbuild: vec![(0x2000, 0)],
            deferred: false,
        }
    }

    fn live(keys: &[u64]) -> Vec<LiveBlas> {
        keys.iter().map(|&k| LiveBlas { keys: vec![k], bytes: 100 }).collect()
    }

    fn keys_of(live: &[LiveBlas], picked: Vec<usize>) -> Vec<u64> {
        picked.into_iter().map(|i| live[i].keys[0]).collect()
    }

    #[test]
    fn the_budget_is_a_tenth_of_the_cards_capped_at_1_5_gb() {
        assert_eq!(blas_budget(0), 256 << 20, "unknown: the least");
        assert_eq!(blas_budget(10_000 << 20), 1000 << 20);
        assert_eq!(blas_budget(22_000 << 20), 1536 << 20, "RTX 4090: capped");
    }

    /// Nothing is judged on a frame whose TLASes have not come back: a BLAS
    /// a TLAS in flight may name stays, however old its last known use.
    #[test]
    fn a_blas_a_tlas_in_flight_may_name_is_never_evicted() {
        let mut lru = BlasLru::new(100);
        lru.asked(&blas(0xA, 0), 5);
        let l = live(&[0xA]);
        let stamp = lru.submit(10);
        assert!(lru.victims(300, &l, 1, 8, |_| false).is_empty(), "the TLAS of frame 10 is in flight");
        // It came back naming 0xA: used at 10.
        lru.complete(stamp, [0xA]);
        let stamp2 = lru.submit(100);
        assert!(lru.victims(300, &l, 1, 8, |_| false).is_empty(), "horizon 100: used at 10, kept 100 frames");
        lru.complete(stamp2, []);
        assert_eq!(keys_of(&l, lru.victims(300, &l, 1, 8, |_| false)), vec![0xA], "all back, unused since 10");
        // One whose list was never reset stops holding the judgement back.
        let mut lru = BlasLru::new(100);
        lru.asked(&blas(0xA, 0), 5);
        let _lost = lru.submit(10);
        assert!(lru.victims(500, &l, 1, 8, |_| false).is_empty());
        assert_eq!(lru.victims(10 + super::FEEDBACK_LOST_FRAMES, &l, 1, 8, |_| false).len(), 1);
    }

    #[test]
    fn the_least_recently_named_go_first_and_only_as_many_as_needed() {
        let mut lru = BlasLru::new(10);
        for (k, f) in [(0xA, 50), (0xB, 20), (0xC, 30), (0xD, 95)] {
            lru.asked(&blas(k, 0), f);
        }
        let l = live(&[0xA, 0xB, 0xC, 0xD]);
        assert_eq!(keys_of(&l, lru.victims(100, &l, 250, 8, |_| false)), vec![0xB, 0xC, 0xA], "oldest first; 0xD too recent");
        assert_eq!(keys_of(&l, lru.victims(100, &l, 150, 8, |_| false)), vec![0xB, 0xC], "enough bytes");
        assert_eq!(keys_of(&l, lru.victims(100, &l, 1000, 1, |_| false)), vec![0xB], "at most one");
        assert_eq!(keys_of(&l, lru.victims(100, &l, 1000, 8, |k| k == 0xB)), vec![0xC, 0xA], "one waiting stays");
        // A mark of use moves one to the back.
        let s = lru.submit(95);
        lru.complete(s, [0xB]);
        assert_eq!(keys_of(&l, lru.victims(100, &l, 1000, 8, |_| false)), vec![0xC, 0xA]);
        // One with no request to build it from again never goes.
        let mut l2 = live(&[0xE]);
        l2[0].keys.push(0xC);
        assert!(lru.victims(100, &l2, 1000, 8, |_| false).is_empty(), "0xE has no request");
    }

    /// Bytes stay counted (pinned) while the lookup table, a TLAS or a list
    /// in flight holds them, and freed only once the last holder is let go
    /// past its fence.
    #[test]
    fn memory_is_counted_freed_only_past_the_last_fence() {
        let ledger: &'static Ledger = Box::leak(Box::default());
        let memory = std::sync::Arc::new(BlasMemory::new(4096, ledger));
        let in_tlas = memory.clone();
        assert_eq!(ledger.alive.load(super::Ordering::Relaxed), 4096);
        memory.evicted.store(true, super::Ordering::Relaxed);
        // Out of the lookup table: retired with its buffer (here, a list of
        // what waits for the fences).
        let mut retired = vec![memory];
        drop(in_tlas);
        assert_eq!(ledger.freed.load(super::Ordering::Relaxed), 0, "still retired, under a fence");
        assert_eq!(ledger.alive.load(super::Ordering::Relaxed), 4096);
        retired.clear();
        assert_eq!(ledger.alive.load(super::Ordering::Relaxed), 0);
        assert_eq!(ledger.freed.load(super::Ordering::Relaxed), 4096);
        assert_eq!(ledger.freed_evicted.load(super::Ordering::Relaxed), 4096);
        // The other way round: the fence passes first, a TLAS holds it on.
        let memory = std::sync::Arc::new(BlasMemory::new(512, ledger));
        let in_tlas = memory.clone();
        drop(memory);
        assert_eq!(ledger.freed.load(super::Ordering::Relaxed), 4096, "the TLAS still holds it");
        drop(in_tlas);
        assert_eq!(ledger.freed.load(super::Ordering::Relaxed), 4096 + 512);
        assert_eq!(ledger.freed_evicted.load(super::Ordering::Relaxed), 4096, "not evicted");
    }

    #[test]
    fn an_evicted_blas_named_again_is_built_again_from_the_titles_last_request() {
        let update = super::D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;
        let mut lru = BlasLru::new(10);
        lru.asked(&blas(0xA, 0), 1);
        // A refit later: its geometries are the newest.
        let mut refit = blas(0xA, update | 4);
        refit.geometries = vec![OwnedGeometry::Aabbs { flags: 0, count: 2, start_address: 0x3000, stride: 24 }];
        lru.asked(&refit, 2);
        lru.evict(0xA);
        assert!(lru.take_wanted().is_empty(), "not named");
        // The card marks the slot of 0xA (the table lists it masked).
        let slots = [0, 0xA, 0xB, 0];
        let s = lru.submit(50);
        lru.complete(s, marked(&[0, s, s.wrapping_sub(1), s], s, &slots));
        let wanted = lru.take_wanted();
        assert_eq!(wanted.len(), 1);
        let (key, r) = &wanted[0];
        assert_eq!(*key, 0xA);
        assert_eq!(r.flags, 4, "a full build, not an update");
        assert_eq!(r.source_va, 0);
        assert!(r.postbuild.is_empty(), "the title reads no postbuild of ours");
        assert!(matches!(r.geometries[0], OwnedGeometry::Aabbs { count: 2, start_address: 0x3000, .. }));
        assert!(lru.rebuilding.contains(&0xA));
        // Its build goes through the frame's budget like any other.
        let mut backlog = Backlog::new();
        backlog.push(*key, r.clone(), BlasJob::Build, 48);
        let mut budget = Budget::new(SMALL);
        budget.roll(51);
        assert_eq!(backlog.take(&mut budget).len(), 1);
        // The title asking for it itself first replaces what was evicted.
        lru.evict(0xA);
        lru.asked(&blas(0xA, 0), 60);
        let s = lru.submit(61);
        lru.complete(s, [0xA]);
        assert!(lru.take_wanted().is_empty(), "the title's own build, nothing to build again");
        // Freed by the title: forgotten.
        lru.evict(0xA);
        lru.forget(|k| k == 0xA);
        let s = lru.submit(70);
        lru.complete(s, [0xA]);
        assert!(lru.take_wanted().is_empty());
    }

    #[test]
    fn a_copy_is_built_again_from_its_sources_request() {
        let mut lru = BlasLru::new(10);
        lru.asked(&blas(0xA, 0), 1);
        lru.copied(0xC, 0xA, 2);
        lru.evict(0xC);
        let s = lru.submit(3);
        lru.complete(s, [0xC]);
        let wanted = lru.take_wanted();
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].1.dest_va, 0xC);
    }

    #[test]
    fn hw_rt_env_parses_live_and_standby_modes() {
        use super::parse_hw_rt_env;
        assert_eq!(parse_hw_rt_env(Some("1")), (true, true));
        assert_eq!(parse_hw_rt_env(Some(" 1 ")), (true, true));
        assert_eq!(parse_hw_rt_env(Some("standby")), (true, false));
        assert_eq!(parse_hw_rt_env(Some(" STANDBY ")), (true, false));
        assert_eq!(parse_hw_rt_env(Some("0")), (false, false));
        assert_eq!(parse_hw_rt_env(None), (false, false));
    }

    #[test]
    fn paused_blas_builds_and_copies_rebuild_on_resume_feedback() {
        let mut lru = BlasLru::new(10);
        let mut req = blas(0xA, 4);
        req.flags = (super::D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32) | 0x04;
        req.source_va = 0xA;
        lru.record_paused(&req, 5);
        assert!(lru.evicted.contains_key(&0xA));
        assert!(!lru.recipes.contains_key(&0xA));
        // Copies of a paused BLAS propagate the evicted recipe to `dest`.
        lru.copied_paused(0xB, 0xA, 6);
        assert!(lru.evicted.contains_key(&0xB));
        // When RT resumes and TLAS feedback names both, both are rebuilt as full builds.
        let s = lru.submit(7);
        lru.complete(s, [0xA, 0xB]);
        let wanted = lru.take_wanted();
        assert_eq!(wanted.len(), 2);
        assert_eq!(wanted[0].0, 0xA);
        assert_eq!(wanted[0].1.flags, 0x04);
        assert_eq!(wanted[0].1.source_va, 0);
        assert_eq!(wanted[1].0, 0xB);
        assert_eq!(wanted[1].1.dest_va, 0xB);
    }

    #[test]
    fn tracked_btree_and_va_buckets_range_invalidation_stays_exact() {
        use super::{Bound, TrackedBTree, VaBuckets};

        let buckets = VaBuckets::new();
        let mut map: TrackedBTree<(u64, u32, u32, bool), u32> = TrackedBTree::new(buckets.clone());

        let base = 0xd700_0000_u64;
        assert!(!buckets.any_in(base, base + 0x1_0000));

        // Insert two distinct keys in the same 64 KiB page and one in another 1 MiB bucket.
        map.insert((base + 0x100, 12, 8, false), 1);
        map.insert((base + 0x200, 24, 16, true), 2);
        // Overwriting an existing key must NOT double-increment the bucket refcount.
        map.insert((base + 0x100, 12, 8, false), 10);
        let far = base + 0x40_0000; // +4 MiB
        map.insert((far + 0x40, 6, 4, false), 3);

        assert!(buckets.any_in(base, base + 0x1_0000));
        assert!(!buckets.any_in(base + 0x20_0000, base + 0x21_0000));
        assert!(buckets.any_in(far, far + 0x1_0000));

        // Range-remove the first 64 KiB page only.
        let lo = base;
        let hi_inc = base + 0x1_0000 - 1;
        let bounds = (
            Bound::Included((lo, 0, 0, false)),
            Bound::Included((hi_inc, u32::MAX, u32::MAX, true)),
        );
        assert!(map.has_in_bounds(bounds));
        let gone = map.remove_bounds(bounds);
        assert_eq!(gone.len(), 2);
        assert!(!map.has_in_bounds(bounds));
        // Bucket refcount for `base` drops cleanly back to 0!
        assert!(!buckets.any_in(base, base + 0x1_0000));
        // Far bucket remains active.
        assert!(buckets.any_in(far, far + 0x1_0000));
        assert_eq!(map.len(), 1);

        map.clear();
        assert!(!buckets.any_in(far, far + 0x1_0000));
    }

    #[test]
    fn blas_lru_and_backlog_range_removal_updates_buckets() {
        use super::{Backlog, BlasJob, BlasLru, VaBuckets};

        let lru_buckets = VaBuckets::new();
        let mut lru = BlasLru::with_buckets(10, lru_buckets.clone());
        let a = 0xd800_1000_u64;
        let b = 0xd820_1000_u64;
        lru.asked(&blas(a, 100), 1);
        lru.asked(&blas(b, 100), 1);
        lru.evict(a);
        assert!(lru_buckets.any_in(a, a + 0x1_0000));
        assert!(lru_buckets.any_in(b, b + 0x1_0000));

        lru.forget_range(0xd800_0000, 0xd801_0000);
        assert!(!lru.evicted.contains_key(&a));
        assert!(!lru.last.contains_key(&a));
        assert!(!lru_buckets.any_in(0xd800_0000, 0xd801_0000));
        assert!(lru.recipes.contains_key(&b));
        assert!(lru_buckets.any_in(0xd820_0000, 0xd821_0000));

        let q_buckets = VaBuckets::new();
        let mut q = Backlog::with_buckets(q_buckets.clone());
        q.push(a, 1u32, BlasJob::Build, 64);
        q.push(b, 2u32, BlasJob::Build, 64);
        assert_eq!(q.remove_range(0xd800_0000, 0xd801_0000), 1);
        assert!(!q_buckets.any_in(0xd800_0000, 0xd801_0000));
        assert!(q_buckets.any_in(0xd820_0000, 0xd821_0000));
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn blas_lru_and_backlog_single_key_eviction_are_exact() {
        let mut backlog: Backlog<u32> = Backlog::new();
        backlog.push(0x1000, 1, super::BlasJob::Build, 64);
        backlog.push(0x2000, 2, super::BlasJob::Build, 64);
        backlog.push(0x3000, 3, super::BlasJob::Build, 64);
        assert!(backlog.remove(0x9999).is_none());
        assert!(backlog.remove(0x2000).is_some());
        assert!(!backlog.contains(0x2000));
        assert_eq!(backlog.len(), 2);
        assert_eq!(backlog.keys().collect::<Vec<_>>(), vec![0x1000, 0x3000]);

        let mut lru = super::BlasLru::new(10);
        let mk = |va: u64| super::OwnedBuild {
            dest_va: va,
            source_va: 0,
            is_tlas: false,
            is_rehydrate: false,
            flags: 0,
            num_descs: 1,
            instance_descs_va: 0,
            geometries: Vec::new(),
            postbuild: Vec::new(),
            deferred: false,
        };
        lru.asked(&mk(0x1000), 1);
        lru.asked(&mk(0x2000), 1);
        lru.evict(0x2000);
        lru.wanted.push(0x2000);
        assert!(!lru.forget_single(0x1000));
        assert!(!lru.recipes.contains_key(&0x1000));
        assert!(!lru.last.contains_key(&0x1000));
        assert!(lru.forget_single(0x2000));
        assert!(!lru.evicted.contains_key(&0x2000));
        assert!(lru.wanted.is_empty());
    }

    #[test]
    fn compaction_disable_and_stream_ro_window_work_on_synthetic_image() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let img_size = super::STREAM_RO_DST_RVA + 0x1000;
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), img_size, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(base, 0);
            for rva in [super::COMPACT_STATIC_RVA, super::STREAM_RO_SIZE_RVA] {
                let page = (base + rva) & !0xfff;
                assert!(!VirtualAlloc(page as *const _, 0x2000, MEM_COMMIT, PAGE_READWRITE).is_null());
            }
            ((base + super::COMPACT_STATIC_RVA) as *mut u8).write(1);
            ((base + super::COMPACT_DYNAMIC_RVA) as *mut u8).write(1);
            ((base + super::STREAM_RO_DST_RVA) as *mut u64).write(0x7_0000_0000);
            ((base + super::STREAM_RO_SIZE_RVA) as *mut u64).write(0x6_0000_0000);

            assert_eq!(super::disable_guest_compaction_at(base, img_size), Some((1, 1)));
            assert_eq!(((base + super::COMPACT_STATIC_RVA) as *const u8).read(), 0);
            assert_eq!(((base + super::COMPACT_DYNAMIC_RVA) as *const u8).read(), 0);

            let prev_b = super::TITLE_IMAGE_BASE.load(std::sync::atomic::Ordering::Relaxed);
            let prev_s = super::TITLE_IMAGE_SIZE.load(std::sync::atomic::Ordering::Relaxed);
            super::set_title_image(base, img_size);
            assert!(super::is_stream_readonly_va(0x7_0000_0000));
            assert!(super::is_stream_readonly_va(0xc_ffff_ffff));
            assert!(!super::is_stream_readonly_va(0x6_ffff_ffff));
            assert!(!super::is_stream_readonly_va(0xd_0000_0000));
            assert!(super::is_stream_readonly_range(0x7_1234_0000, 0x7_1235_0000));
            assert!(!super::is_stream_readonly_range(0xc_ffff_f000, 0xd_0000_1000));
            super::set_title_image(prev_b, prev_s);

            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
    }

    #[test]
    fn revoked_blas_slot_marks_entry_revoked_and_tracks_ledger() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        static TEST_LEDGER: super::Ledger = super::Ledger {
            alive: std::sync::atomic::AtomicU64::new(0),
            freed: std::sync::atomic::AtomicU64::new(0),
            freed_evicted: std::sync::atomic::AtomicU64::new(0),
        };
        let slot = Arc::new(super::BlasSlot {
            buffer: None,
            bucket: 4096,
            memory: Arc::new(super::BlasMemory::new(4096, &TEST_LEDGER)),
            built: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
        });
        assert!(!slot.is_built());
        assert!(!slot.is_revoked());
        slot.mark_built();
        assert!(slot.is_built());
        slot.revoke();
        assert!(slot.is_revoked());
        drop(slot);
        assert_eq!(TEST_LEDGER.alive.load(Ordering::Relaxed), 0);
        assert_eq!(TEST_LEDGER.freed.load(Ordering::Relaxed), 4096);
    }

    #[test]
    fn blas_lru_asked_reuses_unchanged_recipe_and_updates_when_changed() {
        let update = super::D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;
        let mut lru = BlasLru::new(10);
        let first = blas(0xA, 4);
        lru.asked(&first, 1);
        let ptr_before = lru.recipes.get(&0xA).unwrap().geometries.as_ptr();

        // Identical refit request updates `last` frame without reallocating `geometries`.
        let mut refit = blas(0xA, update | 4);
        refit.source_va = 0xA;
        refit.postbuild = vec![(0x9000, 0)];
        lru.asked(&refit, 2);
        assert_eq!(lru.last.get(&0xA).copied(), Some(2));
        assert_eq!(lru.recipes.get(&0xA).unwrap().geometries.as_ptr(), ptr_before);
        assert!(lru.recipes.get(&0xA).unwrap().postbuild.is_empty());

        // Geometry change replaces the stored recipe cleanly.
        let mut changed = refit.clone();
        changed.geometries = vec![OwnedGeometry::Aabbs {
            flags: 0,
            count: 3,
            start_address: 0x4000,
            stride: 24,
        }];
        lru.asked(&changed, 3);
        assert_eq!(lru.last.get(&0xA).copied(), Some(3));
        assert!(matches!(
            lru.recipes.get(&0xA).unwrap().geometries[0],
            OwnedGeometry::Aabbs { count: 3, start_address: 0x4000, .. }
        ));
    }

    #[test]
    fn tlas_table_sharing_rules_respect_list_epoch_capacity_and_feedback() {
        use super::{TlasTableSpec, can_reuse_tlas_table};
        let spec = |use_id, epoch, want_feedback, cap| TlasTableSpec {
            use_id,
            epoch,
            want_feedback,
            cap,
        };
        // Same unsubmitted list, epoch, capacity, and feedback mode: reuse.
        assert!(can_reuse_tlas_table(spec(7, 3, false, 8192), false, spec(7, 3, false, 8192)));
        assert!(can_reuse_tlas_table(spec(7, 3, true, 8192), false, spec(7, 3, true, 4096)));
        // A full feedback table is a valid superset for a non-feedback TLAS on the same list.
        assert!(can_reuse_tlas_table(spec(7, 3, true, 8192), false, spec(7, 3, false, 8192)));
        // A non-feedback table cannot satisfy a feedback TLAS.
        assert!(!can_reuse_tlas_table(spec(7, 3, false, 8192), false, spec(7, 3, true, 8192)));
        // Different list, intervening BLAS epoch change, already submitted, or insufficient cap: rebuild.
        assert!(!can_reuse_tlas_table(spec(7, 3, false, 8192), false, spec(8, 3, false, 8192)));
        assert!(!can_reuse_tlas_table(spec(7, 3, false, 8192), false, spec(7, 4, false, 8192)));
        assert!(!can_reuse_tlas_table(spec(7, 3, false, 8192), true, spec(7, 3, false, 8192)));
        assert!(!can_reuse_tlas_table(spec(7, 3, false, 8192), false, spec(7, 3, false, 16384)));
    }

    #[test]
    fn blas_bucket_size_matches_small_pow2_and_half_step_buckets() {
        use super::blas_bucket_size;
        assert_eq!(blas_bucket_size(256), 4096);
        assert_eq!(blas_bucket_size(4096), 4096);
        assert_eq!(blas_bucket_size(4097), 8192);
        assert_eq!(blas_bucket_size(64 << 10), 64 << 10);
        assert_eq!(blas_bucket_size((64 << 10) + 1), 128 << 10);
        assert_eq!(blas_bucket_size(256 << 10), 256 << 10);
        assert_eq!(blas_bucket_size((256 << 10) + 1), 384 << 10);
        assert_eq!(blas_bucket_size(384 << 10), 384 << 10);
        assert_eq!(blas_bucket_size((384 << 10) + 1), 512 << 10);
        assert_eq!(blas_bucket_size(1100 << 10), 1536 << 10);
        assert_eq!(blas_bucket_size(1600 << 10), 2048 << 10);
    }

    #[test]
    fn whole_slab_eviction_prevents_single_survivor_slab_pinning() {
        use super::choose_victim_slabs;
        let slab = 512 << 10;
        // 200 slabs of 512 KiB = 100 MiB, each pinned by just 1 surviving entry.
        let slabs: Vec<(u64, u64, usize)> = (1..=200).map(|id| (id, slab, 1)).collect();
        let victims = choose_victim_slabs(&slabs, 64 << 20, 48 << 20, 200, 4096);
        // Must evict the oldest 104 slabs (1..=104) to drop from 100 MiB to 48 MiB.
        assert_eq!(victims.len(), 104);
        assert!(victims.contains(&1));
        assert!(victims.contains(&104));
        assert!(!victims.contains(&105));
        assert!(!victims.contains(&200));

        // Under both limits: evicts nothing.
        assert!(choose_victim_slabs(&slabs[..100], 64 << 20, 48 << 20, 100, 4096).is_empty());
    }

    #[test]
    fn geometries_equivalent_ignores_transient_transform_va_when_matrix_matches() {
        use super::{OwnedGeometry, geometries_equivalent};
        let tx = [7u8; 48];
        let a = vec![OwnedGeometry::Triangles {
            flags: 1,
            transform3x4: 0x1000,
            transform: Some(tx),
            index_format: 53,
            vertex_format: 16,
            index_count: 300,
            vertex_count: 100,
            index_buffer: 0x7_0000_2000,
            vertex_buffer: 0x7_0000_4000,
            vertex_stride: 8,
        }];
        // Same 48-byte transform snapshotted from a different ring-buffer address: equivalent.
        let mut b = a.clone();
        if let OwnedGeometry::Triangles { transform3x4, .. } = &mut b[0] {
            *transform3x4 = 0x9000;
        }
        assert!(geometries_equivalent(&a, &b));

        // Different 48-byte transform matrix: NOT equivalent.
        let mut diff_tx = a.clone();
        if let OwnedGeometry::Triangles { transform, .. } = &mut diff_tx[0] {
            *transform = Some([8u8; 48]);
        }
        assert!(!geometries_equivalent(&a, &diff_tx));

        // Unread non-zero transform pointer (`transform: None` with `transform3x4 != 0`): conservative false.
        let mut unread = a.clone();
        if let OwnedGeometry::Triangles { transform, .. } = &mut unread[0] {
            *transform = None;
        }
        assert!(!geometries_equivalent(&unread, &unread));

        // Both having no transform (`transform: None, transform3x4: 0`): equivalent.
        let mut no_tx = a.clone();
        if let OwnedGeometry::Triangles { transform, transform3x4, .. } = &mut no_tx[0] {
            *transform = None;
            *transform3x4 = 0;
        }
        assert!(geometries_equivalent(&no_tx, &no_tx));

        // Different vertex buffer address: NOT equivalent.
        let mut diff_vb = a.clone();
        if let OwnedGeometry::Triangles { vertex_buffer, .. } = &mut diff_vb[0] {
            *vertex_buffer += 0x100;
        }
        assert!(!geometries_equivalent(&a, &diff_vb));
    }

    #[test]
    fn decide_rehydrate_skip_covers_all_safety_conditions() {
        use super::{OwnedBuild, OwnedGeometry, RehydrateSkip, decide_rehydrate_skip};
        let make_rehydrate = |vb: u64| OwnedBuild {
            dest_va: 0xD_0001_0000,
            source_va: 0,
            is_tlas: false,
            is_rehydrate: true,
            flags: 4,
            num_descs: 1,
            instance_descs_va: 0,
            geometries: vec![OwnedGeometry::Triangles {
                flags: 1,
                transform3x4: 0,
                transform: None,
                index_format: 53,
                vertex_format: 16,
                index_count: 90,
                vertex_count: 40,
                index_buffer: 0x7_0000_2000,
                vertex_buffer: vb,
                vertex_stride: 8,
            }],
            postbuild: Vec::new(),
            deferred: false,
        };
        let req = make_rehydrate(0x7_0000_4000);
        let ranges = [(0x7_0000_3FE0, 0x7_0000_4140), (0x7_0000_2000, 0x7_0000_2200)];

        // Built, shown, identical rehydrate recipe, no inactive geoms, unchanged ranges -> Skip.
        assert_eq!(
            decide_rehydrate_skip(&req, true, false, 42, &ranges, Some(&req), |_, _, a| a == 42),
            RehydrateSkip::Skip
        );
        // Not live/built/shown -> NotLive.
        assert_eq!(
            decide_rehydrate_skip(&req, false, false, 42, &ranges, Some(&req), |_, _, _| true),
            RehydrateSkip::NotLive
        );
        // No previous recipe or previous was non-rehydrate -> RecipeChanged.
        assert_eq!(
            decide_rehydrate_skip(&req, true, false, 42, &ranges, None, |_, _, _| true),
            RehydrateSkip::RecipeChanged
        );
        let mut prev_build = req.clone();
        prev_build.is_rehydrate = false;
        assert_eq!(
            decide_rehydrate_skip(&req, true, false, 42, &ranges, Some(&prev_build), |_, _, _| true),
            RehydrateSkip::RecipeChanged
        );
        // Different geometry VA -> RecipeChanged.
        let other = make_rehydrate(0x7_0000_8000);
        assert_eq!(
            decide_rehydrate_skip(&req, true, false, 42, &ranges, Some(&other), |_, _, _| true),
            RehydrateSkip::RecipeChanged
        );
        // Previous build had an inactive fallback geometry -> InputsChanged (must retry).
        assert_eq!(
            decide_rehydrate_skip(&req, true, true, 42, &ranges, Some(&req), |_, _, _| true),
            RehydrateSkip::InputsChanged
        );
        // Empty source ranges for non-empty geometries -> InputsChanged (must retry).
        assert_eq!(
            decide_rehydrate_skip(&req, true, false, 42, &[], Some(&req), |_, _, _| true),
            RehydrateSkip::InputsChanged
        );
        // Backing range modified since `built_asking` -> InputsChanged (must rebuild).
        assert_eq!(
            decide_rehydrate_skip(&req, true, false, 42, &ranges, Some(&req), |lo, _, _| lo != 0x7_0000_2000),
            RehydrateSkip::InputsChanged
        );
    }

    /// `VICTORY_BLAS_TABLE_CACHE` is on unless set to `0`: the off arm is the
    /// old per-fill copy and the on arm names a published table. Both arms'
    /// value rule is tested here, without touching the process environment.
    #[test]
    fn blas_table_cache_switch_is_on_by_default_and_only_zero_is_the_old_copy() {
        use super::table_cache_value_on;
        use std::ffi::OsStr;
        assert!(table_cache_value_on(None), "unset (and any other value) is on");
        for value in ["1", "true", "on", "yes", "", "2", "no"] {
            assert!(table_cache_value_on(Some(OsStr::new(value))), "{value:?}");
        }
        assert!(!table_cache_value_on(Some(OsStr::new("0"))), "=0 is the off arm");
    }

    /// A published table is reused only by a fill resolving to its own visible
    /// generation, feedback layout and capacity; any change rebuilds it.
    #[test]
    fn published_table_is_reused_only_for_its_own_generation_layout_and_capacity() {
        use super::{TlasTableGen, cached_fill_needs_copy, table_can_be_reused};
        let published = TlasTableGen {
            version: 7,
            cap: 8192,
            want_feedback: false,
        };
        // Same generation, layout and enough capacity: nothing to copy.
        assert!(table_can_be_reused(published, 7, false, 4096));
        assert!(table_can_be_reused(published, 7, false, 8192));
        assert!(!cached_fill_needs_copy(Some(published), 7, false));
        // A generation move invalidates it: the fill must rebuild.
        assert!(!table_can_be_reused(published, 8, false, 4096));
        assert!(cached_fill_needs_copy(Some(published), 8, false));
        assert!(cached_fill_needs_copy(Some(published), 6, false));
        // The other feedback layout reads different entries, and a request
        // that does not fit cannot use it either.
        assert!(!table_can_be_reused(published, 7, true, 4096));
        assert!(cached_fill_needs_copy(Some(published), 7, true));
        assert!(!table_can_be_reused(published, 7, false, 16384));
        // A just-allocated buffer (generation 0) and no claim at all are
        // always filled.
        let fresh = TlasTableGen {
            version: 0,
            cap: 8192,
            want_feedback: false,
        };
        assert!(cached_fill_needs_copy(Some(fresh), 7, false));
        assert!(cached_fill_needs_copy(None, 7, false));
    }

    /// A build claims a retained table only when it holds the recorded
    /// generation, fits its capacity, uses its feedback layout, and every
    /// submission that named it has finished (so an in-place refill cannot
    /// race a list still reading it).
    #[test]
    fn claims_need_the_recorded_generation_a_fitting_capacity_and_a_finished_buffer() {
        use super::{PublishedShape, TableClaimQuery, TlasTableGen, claim_published};
        let shape = |version, cap, want_feedback, used_started| PublishedShape {
            generation: TlasTableGen {
                version,
                cap,
                want_feedback,
            },
            used_started,
        };
        let shapes = [
            shape(9, 8192, false, 4),
            shape(9, 16384, false, 6),
            shape(9, 8192, true, 1),
        ];
        let query = |version, cap, want_feedback, finished| TableClaimQuery {
            version,
            cap,
            want_feedback,
            finished,
        };
        // The tightest capacity that fits and whose submission finished wins.
        assert_eq!(claim_published(&shapes, query(9, 8192, false, 5)), Some(0));
        assert_eq!(claim_published(&shapes, query(9, 4096, false, 5)), Some(0));
        // A build that needs the bigger table cannot use the smaller one.
        assert_eq!(claim_published(&shapes, query(9, 16384, false, 6)), Some(1));
        // A buffer a submission still names is not claimable.
        assert_eq!(claim_published(&shapes, query(9, 8192, false, 3)), None);
        assert_eq!(claim_published(&shapes, query(9, 16384, false, 5)), None);
        // Other generations and feedback layouts are not compatible.
        assert_eq!(claim_published(&shapes, query(10, 4096, false, 9)), None);
        assert_eq!(claim_published(&shapes, query(9, 4096, true, 9)), Some(2));
        assert_eq!(claim_published(&[], query(9, 4096, false, 9)), None);
    }

    /// Retained tables stay under the count and byte caps; finished tables go
    /// before ones a submission still names, and an oversized table is not
    /// retained at all.
    #[test]
    fn retained_tables_stay_under_the_count_and_byte_caps() {
        use super::{
            PublishedShape, TABLE_CACHE_MOST, TABLE_CACHE_MOST_ONE, TlasTableGen,
            table_cache_admits, table_cache_victims,
        };
        let shape = |version, cap, used_started| PublishedShape {
            generation: TlasTableGen {
                version,
                cap,
                want_feedback: false,
            },
            used_started,
        };
        // The retained set at the count cap, plus one more: the oldest goes.
        let full: Vec<PublishedShape> = (0..TABLE_CACHE_MOST as u64)
            .map(|i| shape(i + 1, 8192, i + 1))
            .collect();
        assert_eq!(table_cache_victims(&full, 128 << 10, 10), [0]);
        // While an older table is still named, a finished younger one goes
        // first: its memory frees at once.
        let mixed = [shape(1, 8192, 9), shape(2, 8192, 2), shape(3, 8192, 3), shape(4, 8192, 8)];
        assert_eq!(table_cache_victims(&mixed, 128 << 10, 4), [1]);
        // Byte cap: four 4 MiB tables plus a fifth must go down to 8 MiB.
        let big: Vec<PublishedShape> = (0..4).map(|i| shape(i + 1, 262_144, 0)).collect();
        assert_eq!(table_cache_victims(&big, 4 << 20, 0), [0, 1, 2]);
        // Under both caps nothing goes.
        assert!(table_cache_victims(&full[..2], 128 << 10, 10).is_empty());
        // One table too big to retain is not admitted at all.
        assert!(table_cache_admits(TABLE_CACHE_MOST_ONE));
        assert!(!table_cache_admits(TABLE_CACHE_MOST_ONE + 1));
    }

    /// The deciding counter: fills that repeat the visible generation another
    /// list last filled are counted; first fills, same-list fills and moved
    /// generations/layouts/capacities are not.
    #[test]
    fn repeated_generations_across_list_ids_are_counted() {
        use super::{TlasTableGen, table_generation_repeats};
        let generation = TlasTableGen {
            version: 5,
            cap: 4096,
            want_feedback: false,
        };
        assert!(!table_generation_repeats(None, generation, 7));
        // The same list filling twice shares one upload: not a cross-list repeat.
        assert!(!table_generation_repeats(Some((generation, 7)), generation, 7));
        // Another list at the same generation, layout and capacity is.
        assert!(table_generation_repeats(Some((generation, 7)), generation, 8));
        let mut moved = generation;
        moved.version = 6;
        assert!(!table_generation_repeats(Some((moved, 7)), generation, 8));
        let mut full = generation;
        full.want_feedback = true;
        assert!(!table_generation_repeats(Some((full, 7)), generation, 8));
        let mut bigger = generation;
        bigger.cap = 8192;
        assert!(!table_generation_repeats(Some((bigger, 7)), generation, 8));
    }
}

