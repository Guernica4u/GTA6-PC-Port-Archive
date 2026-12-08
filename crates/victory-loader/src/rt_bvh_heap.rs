//! Expand the title's fixed 500 MiB `RtBvhHeap` (`qword_148420808`) and its
//! backing Heap 2 WC slab when hardware ray tracing (`VICTORY_HW_RT=1`) is
//! active.
//!
//! Policy (`VICTORY_HWRT_BVH_HEAP_MB`):
//! - Unset with stock guest compaction: no-op (keeps stock 500 MiB Series X
//!   cap so default HWRT runs pay zero extra Heap 2 WC / commit overhead).
//! - Unset with `VICTORY_HWRT_NO_COMPACT=1`: automatically expands `RtBvhHeap`
//!   to `1000` MiB (preventing the 500 MiB `RtBvhHeap` overflow that otherwise
//!   triggers ~75x BLAS eviction churn when guest compaction is off).
//! - Explicit `501..=1536` (MiB): expands to the requested size regardless of
//!   `VICTORY_HWRT_NO_COMPACT`.
//! - Explicit `0` / `off` / `false` / `500`: forces the stock 500 MiB cap even
//!   when `VICTORY_HWRT_NO_COMPACT=1` is set.
//!
//! What the title does (`game_scarlett_master.exe` v1.0.2.1, image RVAs):
//! - `sub_14325E740` (`RtSetQualityTierBudgets`, called only from
//!   `sub_140BFB0B0`) sets `qword_1484207E0` (requested `RtBvhHeap` size):
//!   - Tier 1/2 Series S (`+0x325e7e1`): `mov eax, 0x0FA00000` (250 MiB)
//!   - Tier 1/2 Series X (`+0x325e7e6`): `mov ecx, 0x1F400000` (500 MiB)
//!   - Tier 3 (`+0x325e79d`): `mov qword_1484207E0, 0x2BC00000` (700 MiB)
//! - `sub_145B1A6E0` (`RtBvhHeapInit`) allocates that exact size via
//!   `sub_1456ABF90` -> `sub_140075230` -> `sub_140075440` (`vic_alloc_heap2_wc`)
//!   inside Heap 2 WC and passes it to `sub_145B1A7D0` -> `sub_14554F680`
//!   (whose initial free-block size field at `[rax+0x1024]` is a 32-bit `u32`).
//! - Heap 2 WC's total size is loaded in `sub_141E1CED0` from the `.rdata`
//!   heap-budget tables at `+0x6186250` (Series S, `[3]` at `+0x6186268` =
//!   `0x4FD00000` = 1,277 MiB) and `+0x61862a0` (Series X, `[3]` at
//!   `+0x61862b8` = `0x89700000` = 2,199 MiB), then allocated in
//!   `sub_141E1CF60` case 2 via `XMemVirtualAlloc`.
//!
//! Expanding `RtBvhHeap` by `delta = (target_mb - 500) MiB` and growing
//! Heap 2 WC by the exact same `delta` preserves 100% of Heap 2 WC's non-BVH
//! headroom while keeping both sizes strictly below 4 GiB (`u32::MAX`) and
//! signed 2 GiB for the `mov [rip+...], imm32` Tier 3 instruction.

#[cfg(windows)]
use crate::frame_rate::Patched;
#[cfg(windows)]
use crate::resolution::matches;
use crate::resolution::Site;

/// Stock Series X `RtBvhHeap` size (500 MiB = `0x1F400000`).
pub const STOCK_SERIES_X_BVH_MB: u64 = 500;
/// Stock Series S `RtBvhHeap` size (250 MiB = `0x0FA00000`).
pub const STOCK_SERIES_S_BVH_MB: u64 = 250;
/// Stock Tier 3 `RtBvhHeap` size (700 MiB = `0x2BC00000`).
pub const STOCK_TIER3_BVH_MB: u64 = 700;
/// Stock Series X Heap 2 WC size (2,199 MiB = `0x89700000`).
pub const STOCK_SERIES_X_HEAP2_MB: u64 = 2199;
/// Stock Series S Heap 2 WC size (1,277 MiB = `0x4FD00000`).
pub const STOCK_SERIES_S_HEAP2_MB: u64 = 1277;

/// Default expanded Series X `RtBvhHeap` size when `VICTORY_HWRT_NO_COMPACT=1`
/// is active and `VICTORY_HWRT_BVH_HEAP_MB` is unset.
pub const DEFAULT_HWRT_BVH_HEAP_MB: u64 = 1000;
/// Upper bound (MiB): keeps Series X Heap 2 WC <= 3,235 MiB (< 4 GiB u32
/// limit in `sub_14554F680`) and Tier 3 `imm32` <= 1,536 MiB (< 2 GiB i32).
pub const MAX_HWRT_BVH_HEAP_MB: u64 = 1536;

/// `sub_14325E740` Tier 1/2 (`+0x325e7da`, 17 B):
/// `call sub_140075140; test al, al; mov eax, 0x0FA00000; mov ecx, 0x1F400000`.
pub(crate) const TIER12_SITE: Site = Site {
    at: 0x325e7da,
    what: "RtSetQualityTierBudgets Tier 1/2 RtBvhHeap size",
    bytes: &[
        0xe8, 0x61, 0x69, 0xe1, 0xfc, // call sub_140075140
        0x84, 0xc0, // test al, al
        0xb8, 0x00, 0x00, 0xa0, 0x0f, // mov eax, 0FA00000h (Series S 250 MiB)
        0xb9, 0x00, 0x00, 0x40, 0x1f, // mov ecx, 1F400000h (Series X 500 MiB)
    ],
};

/// `sub_14325E740` Tier 3 (`+0x325e79d`, 11 B):
/// `mov cs:qword_1484207E0, 0x2BC00000` (700 MiB).
pub(crate) const TIER3_SITE: Site = Site {
    at: 0x325e79d,
    what: "RtSetQualityTierBudgets Tier 3 RtBvhHeap size",
    bytes: &[
        0x48, 0xc7, 0x05, 0x38, 0x20, 0x1c, 0x05, // mov qword_1484207E0, imm32
        0x00, 0x00, 0xc0, 0x2b, // 2BC00000h (700 MiB)
    ],
};

/// Series X heap config table `.rdata` header (`+0x61862a0`, 32 B):
/// `[0] 13312 MiB, [1] Heap0 1172 MiB, [2] 0, [3] Heap2 WC 2199 MiB`.
pub(crate) const SERIES_X_HEAP2_SITE: Site = Site {
    at: 0x61862a0,
    what: "Series X Heap 2 WC table size",
    bytes: &[
        0x00, 0x00, 0x00, 0x40, 0x03, 0x00, 0x00, 0x00, // 0x340000000 (13312 MiB)
        0x00, 0x00, 0x40, 0x49, 0x00, 0x00, 0x00, 0x00, // 0x49400000  (1172 MiB)
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 0
        0x00, 0x00, 0x70, 0x89, 0x00, 0x00, 0x00, 0x00, // 0x89700000  (2199 MiB)
    ],
};

/// Series S heap config table `.rdata` header (`+0x6186250`, 32 B):
/// `[0] 8572 MiB, [1] Heap0 1162 MiB, [2] 0, [3] Heap2 WC 1277 MiB`.
pub(crate) const SERIES_S_HEAP2_SITE: Site = Site {
    at: 0x6186250,
    what: "Series S Heap 2 WC table size",
    bytes: &[
        0x00, 0x00, 0xc0, 0x17, 0x02, 0x00, 0x00, 0x00, // 0x217c00000 (8572 MiB)
        0x00, 0x00, 0xa0, 0x48, 0x00, 0x00, 0x00, 0x00, // 0x48a00000  (1162 MiB)
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 0
        0x00, 0x00, 0xd0, 0x4f, 0x00, 0x00, 0x00, 0x00, // 0x4fd00000  (1277 MiB)
    ],
};

/// Parses `VICTORY_HWRT_BVH_HEAP_MB` combined with `VICTORY_HWRT_NO_COMPACT`:
/// - `None` (unset) & `no_compact == false`: returns `None` (keep stock 500 MiB)
/// - `None` (unset) & `no_compact == true`: returns `Some(DEFAULT_HWRT_BVH_HEAP_MB)` (1000 MiB)
/// - `"0"` / `"off"` / `"false"` / `"500"`: returns `None` (keep stock 500 MiB)
/// - `501..=MAX_HWRT_BVH_HEAP_MB`: returns `Some(mb)`
/// - anything else: returns `None`
pub(crate) fn parse_bvh_heap_mb(spec: Option<&str>, no_compact: bool) -> Option<u64> {
    let Some(raw) = spec else {
        return no_compact.then_some(DEFAULT_HWRT_BVH_HEAP_MB);
    };
    let s = raw.trim();
    if s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false") || s == "0" {
        return None;
    }
    let mb = s.parse::<u64>().ok()?;
    if mb <= STOCK_SERIES_X_BVH_MB {
        return None;
    }
    (mb <= MAX_HWRT_BVH_HEAP_MB).then_some(mb)
}

#[cfg(windows)]
pub fn asked_bvh_heap_mb() -> Option<u64> {
    let raw = std::env::var("VICTORY_HWRT_BVH_HEAP_MB").ok();
    let no_compact = std::env::var_os("VICTORY_HWRT_NO_COMPACT").is_some_and(|v| v == "1");
    let parsed = parse_bvh_heap_mb(raw.as_deref(), no_compact);
    if let Some(ref spec) = raw
        && parsed.is_none()
        && !matches!(spec.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "500")
    {
        tracing::warn!(
            value = %spec,
            min = STOCK_SERIES_X_BVH_MB,
            max = MAX_HWRT_BVH_HEAP_MB,
            "VICTORY_HWRT_BVH_HEAP_MB: expected 0/off or MiB in 500..=1536"
        );
    }
    parsed
}

pub(crate) fn tier12_code(target_mb: u64) -> Vec<u8> {
    let delta_mb = target_mb.saturating_sub(STOCK_SERIES_X_BVH_MB);
    let series_s_bytes = ((STOCK_SERIES_S_BVH_MB + delta_mb) << 20) as u32;
    let series_x_bytes = (target_mb << 20) as u32;
    let mut code = TIER12_SITE.bytes.to_vec();
    code[8..12].copy_from_slice(&series_s_bytes.to_le_bytes());
    code[13..17].copy_from_slice(&series_x_bytes.to_le_bytes());
    code
}

pub(crate) fn tier3_code(target_mb: u64) -> Vec<u8> {
    let eff_mb = target_mb.max(STOCK_TIER3_BVH_MB);
    let bytes = (eff_mb << 20) as u32;
    let mut code = TIER3_SITE.bytes.to_vec();
    code[7..11].copy_from_slice(&bytes.to_le_bytes());
    code
}

pub(crate) fn heap2_table_code(site: &Site, stock_heap2_mb: u64, delta_mb: u64) -> Vec<u8> {
    let new_bytes = (stock_heap2_mb + delta_mb) << 20;
    let mut code = site.bytes.to_vec();
    code[24..32].copy_from_slice(&new_bytes.to_le_bytes());
    code
}

/// Expands `RtBvhHeap` and its backing Heap 2 WC slab when hardware RT is
/// requested. Verifies all four retail sites before patching any byte so
/// non-matching builds are left completely untouched. Returns the active
/// Series X `RtBvhHeap` size in MiB if patched.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no title thread has
/// started yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) -> Option<u64> {
    let target_mb = asked_bvh_heap_mb()?;
    let delta_mb = target_mb - STOCK_SERIES_X_BVH_MB;

    // Verify all four sites first so we never apply a partial patch.
    for site in [&TIER12_SITE, &TIER3_SITE, &SERIES_X_HEAP2_SITE, &SERIES_S_HEAP2_SITE] {
        // SAFETY: caller guarantees mapped image.
        if unsafe { matches(base, size, site) } != Patched::Done {
            tracing::warn!(
                site = %format!("{:#x}", site.at),
                what = site.what,
                "hwrt bvh heap: skipped expansion (bytes differ from retail 1.0.2.1)"
            );
            return None;
        }
    }

    let patches = [
        (&SERIES_X_HEAP2_SITE, heap2_table_code(&SERIES_X_HEAP2_SITE, STOCK_SERIES_X_HEAP2_MB, delta_mb)),
        (&SERIES_S_HEAP2_SITE, heap2_table_code(&SERIES_S_HEAP2_SITE, STOCK_SERIES_S_HEAP2_MB, delta_mb)),
        (&TIER12_SITE, tier12_code(target_mb)),
        (&TIER3_SITE, tier3_code(target_mb)),
    ];
    for (site, code) in &patches {
        // SAFETY: caller guarantees mapped image and single-threaded pre-launch.
        let done = unsafe { crate::resolution::write(base, size, site, code) };
        if done != Patched::Done {
            tracing::warn!(
                site = %format!("{:#x}", site.at),
                what = site.what,
                ?done,
                "hwrt bvh heap: patch write failed"
            );
            return None;
        }
    }

    tracing::info!(
        rt_bvh_heap_mb = target_mb,
        stock_mb = STOCK_SERIES_X_BVH_MB,
        series_x_heap2_mb = STOCK_SERIES_X_HEAP2_MB + delta_mb,
        series_s_heap2_mb = STOCK_SERIES_S_HEAP2_MB + delta_mb,
        "hwrt bvh heap: expanded RtBvhHeap and backing Heap 2 WC slab (VICTORY_HWRT_BVH_HEAP_MB)"
    );
    Some(target_mb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bvh_heap_mb_handles_opt_in_auto_nocompact_disable_and_bounds() {
        assert_eq!(parse_bvh_heap_mb(None, false), None);
        assert_eq!(parse_bvh_heap_mb(None, true), Some(DEFAULT_HWRT_BVH_HEAP_MB));
        assert_eq!(parse_bvh_heap_mb(Some("0"), true), None);
        assert_eq!(parse_bvh_heap_mb(Some("off"), true), None);
        assert_eq!(parse_bvh_heap_mb(Some("false"), true), None);
        assert_eq!(parse_bvh_heap_mb(Some("500"), true), None);
        assert_eq!(parse_bvh_heap_mb(Some("750"), false), Some(750));
        assert_eq!(parse_bvh_heap_mb(Some("1000"), false), Some(1000));
        assert_eq!(parse_bvh_heap_mb(Some("1536"), false), Some(1536));
        assert_eq!(parse_bvh_heap_mb(Some("1537"), false), None);
        assert_eq!(parse_bvh_heap_mb(Some("huge"), false), None);
    }

    #[test]
    fn generated_patches_round_trip_stock_and_stay_within_u32_and_i32_limits() {
        assert_eq!(tier12_code(STOCK_SERIES_X_BVH_MB), TIER12_SITE.bytes);
        assert_eq!(tier3_code(STOCK_SERIES_X_BVH_MB), TIER3_SITE.bytes);
        assert_eq!(
            heap2_table_code(&SERIES_X_HEAP2_SITE, STOCK_SERIES_X_HEAP2_MB, 0),
            SERIES_X_HEAP2_SITE.bytes
        );
        assert_eq!(
            heap2_table_code(&SERIES_S_HEAP2_SITE, STOCK_SERIES_S_HEAP2_MB, 0),
            SERIES_S_HEAP2_SITE.bytes
        );

        let t12 = tier12_code(1000);
        assert_eq!(u32::from_le_bytes(t12[8..12].try_into().unwrap()), 750 << 20);
        assert_eq!(u32::from_le_bytes(t12[13..17].try_into().unwrap()), 1000 << 20);

        let t3 = tier3_code(1000);
        let t3_imm = u32::from_le_bytes(t3[7..11].try_into().unwrap());
        assert_eq!(t3_imm, 1000 << 20);
        assert!(t3_imm < 0x8000_0000, "Tier 3 imm32 must sign-extend positively");

        let max_h2 = heap2_table_code(
            &SERIES_X_HEAP2_SITE,
            STOCK_SERIES_X_HEAP2_MB,
            MAX_HWRT_BVH_HEAP_MB - STOCK_SERIES_X_BVH_MB,
        );
        let max_h2_bytes = u64::from_le_bytes(max_h2[24..32].try_into().unwrap());
        assert!(
            max_h2_bytes < u64::from(u32::MAX),
            "Heap 2 WC must fit in sub_14554F680 32-bit block size field"
        );
    }
}
