//! Clean-room Rust surgical recompilation of hot spatial culling kernels
//! (`game_scarlett_master.exe` 1.0.2.1):
//!
//! - `vic_SpatialRadiusCullAvx2` (`+0x54c03e0`, 71 insns — #18 hottest self
//!   across the entire title binary): SoA 3D radius cull emitting indices and
//!   squared distances for entities with `dist_sq <= r_sq[i]` and `i < count`.
//! - `vic_SpatialSegmentCullAvx2` (`+0x2987e60`, 632 B — the exact twin sister
//!   sharing the same 8 KiB AVX2 compress LUT at `+0x65f23a0`): SoA 3D capsule /
//!   line-segment distance cull emitting indices and squared distances to the
//!   closest point on `[seg_start, seg_end]` for entities with
//!   `dist_sq <= r_sq[i]` and `i < count`. Its detour is installed only when the
//!   CPU reports AVX-512F (`avx512_install_selected`), so `VICTORY_RECOMP_SPATIAL`
//!   leaves the title's function in place everywhere else.
//!
//! Improvements over the title's AVX2 loops:
//! 1. Hoists all 4 SoA base pointers (`xs`, `ys`, `zs`, `r_sq`) and constants
//!    out of the inner loop.
//! 2. Uses full 512-bit AVX-512 (`avx512f`) on Zen 5 / AVX-512 hosts to process
//!    16 entities per iteration with native hardware `_mm512_mask_compressstoreu_*`
//!    (zero 8 KiB permutation LUT loads, zero `VPERMPS`, zero stores on culled
//!    chunks). The AVX-512 kernels are dispatched only when `avx2` and `fma`
//!    are present as well, because an odd trailing chunk runs the AVX2 kernel.
//! 3. On AVX2+FMA hosts (and for an odd trailing chunk), skips output writes
//!    completely when the 8-lane match mask is zero and scatters only active
//!    lanes via `trailing_zeros()`.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use super::{FunctionTarget, RecompStatus};

/// Image RVA of `vic_SpatialRadiusCullAvx2` (`0x1454c03e0 - 0x140000000`).
pub const SPATIAL_RADIUS_CULL_RVA: usize = 0x54c_03e0;
/// Image RVA of `CULL_AdvanceSpatialGridIterator` (`0x144eaa760 - 0x140000000`).
pub const ADVANCE_SPATIAL_GRID_ITER_RVA: usize = 0x4ea_a760;

const BITSET_VTABLE_FN_A_RVA: usize = 0x5ea_fc40;
const BITSET_VTABLE_FN_B_RVA: usize = 0x23c_73d0;

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);

/// Verified 24-byte prologue of `vic_SpatialRadiusCullAvx2` (`0x1454c03e0..0x1454c03f8`).
pub(crate) const SPATIAL_RADIUS_CULL_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x48, 0x83, 0xec, 0x48, 0xc5, 0x78, 0x29, 0x4c, 0x24, 0x30,
    0xc5, 0x78, 0x29, 0x44, 0x24, 0x20, 0xc5, 0xf8, 0x29, 0x7c, 0x24, 0x10,
];

pub(crate) const ADVANCE_SPATIAL_GRID_ITER_PROLOGUE: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xc8,
    0x48, 0x8d, 0x35, 0xcd,
];

/// Image RVA of `vic_SpatialSegmentCullAvx2` (`0x142987e60 - 0x140000000`).
pub const SPATIAL_SEGMENT_CULL_RVA: usize = 0x298_7e60;

/// Verified 24-byte prologue of `vic_SpatialSegmentCullAvx2` (`0x142987e60..0x142987e78`).
pub(crate) const SPATIAL_SEGMENT_CULL_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc0, 0x00,
    0x00, 0x00, 0xc5, 0x78, 0x29, 0xbc, 0x24, 0xb0, 0x00, 0x00, 0x00, 0xc5,
];

/// Title SoA spatial grid descriptor passed in `r9`.
#[repr(C)]
pub struct SpatialGrid {
    pub count: i32,
    pub _pad: u32,
    pub xs: *const f32,
    pub ys: *const f32,
    pub zs: *const f32,
    pub r_sq: *const f32,
}

/// Which implementation a spatial cull replacement dispatches to.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpatialCullKernel {
    Avx512,
    Avx2,
    Scalar,
}

/// Pure kernel selection shared by the spatial cull replacements: the AVX-512
/// loops hand an odd trailing 8-entity chunk to the `avx2,fma` kernel, so
/// AVX-512F alone is not enough for them.
#[allow(dead_code)]
fn spatial_cull_kernel(avx512f: bool, avx2: bool, fma: bool) -> SpatialCullKernel {
    if avx512f && avx2 && fma {
        SpatialCullKernel::Avx512
    } else if avx2 && fma {
        SpatialCullKernel::Avx2
    } else {
        SpatialCullKernel::Scalar
    }
}

/// Whether `spatial::apply` may install the `vic_SpatialSegmentCullAvx2`
/// detour at all. Pure so the refusal is unit-tested without AVX-512 hardware:
/// with the feature absent the switch stays off and the title's own function is
/// left in place instead of being routed through a scalar fallback.
#[allow(dead_code)]
fn avx512_install_selected(avx512f: bool) -> bool {
    avx512f
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f")]
#[allow(clippy::incompatible_msrv)]
unsafe fn spatial_radius_cull_avx512(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    mut out_pos: u32,
    grid: &SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    center: [f32; 3],
) -> u32 {
    use std::arch::x86_64::{
        _CMP_LE_OQ, _mm512_add_epi32, _mm512_cmp_ps_mask, _mm512_cmpgt_epi32_mask,
        _mm512_fmadd_ps, _mm512_loadu_ps, _mm512_mask_compressstoreu_epi32,
        _mm512_mask_compressstoreu_ps, _mm512_mul_ps, _mm512_set_epi32, _mm512_set1_epi32,
        _mm512_set1_ps, _mm512_sub_ps,
    };

    let xs = grid.xs;
    let ys = grid.ys;
    let zs = grid.zs;
    let r_sq_ptr = grid.r_sq;
    let count = grid.count;

    let cx = _mm512_set1_ps(center[0]);
    let cy = _mm512_set1_ps(center[1]);
    let cz = _mm512_set1_ps(center[2]);
    let v_count = _mm512_set1_epi32(count);
    let step16 = _mm512_set1_epi32(16);

    let mut chunk = start_chunk;
    let mut elem_off = (start_chunk as usize) << 3;
    let mut v_idx = _mm512_add_epi32(
        _mm512_set1_epi32((start_chunk.wrapping_mul(8)) as i32),
        _mm512_set_epi32(15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0),
    );

    // Process 2 chunks (16 entities) per iteration.
    while end_chunk.wrapping_sub(chunk) >= 2 {
        // SAFETY: title guarantees 8-float chunks up to `end_chunk * 8` are readable.
        // Using unaligned loads because title SoA arrays are 32-byte aligned, not necessarily 64-byte.
        let vx = unsafe { _mm512_loadu_ps(xs.add(elem_off)) };
        let vy = unsafe { _mm512_loadu_ps(ys.add(elem_off)) };
        let vz = unsafe { _mm512_loadu_ps(zs.add(elem_off)) };
        let vr = unsafe { _mm512_loadu_ps(r_sq_ptr.add(elem_off)) };

        let dx = _mm512_sub_ps(vx, cx);
        let dy = _mm512_sub_ps(vy, cy);
        let dz = _mm512_sub_ps(vz, cz);

        let d2 = _mm512_fmadd_ps(dz, dz, _mm512_fmadd_ps(dy, dy, _mm512_mul_ps(dx, dx)));

        let m_rad = _mm512_cmp_ps_mask::<_CMP_LE_OQ>(d2, vr);
        let m_cnt = _mm512_cmpgt_epi32_mask(v_count, v_idx);
        let mask = m_rad & m_cnt;

        if mask != 0 {
            unsafe {
                _mm512_mask_compressstoreu_epi32(
                    out_indices.add(out_pos as usize).cast(),
                    mask,
                    v_idx,
                );
                _mm512_mask_compressstoreu_ps(out_dist_sq.add(out_pos as usize), mask, d2);
            }
            out_pos = out_pos.wrapping_add(mask.count_ones());
        }

        chunk += 2;
        elem_off += 16;
        v_idx = _mm512_add_epi32(v_idx, step16);
    }

    if chunk < end_chunk {
        // Handle the single odd trailing 8-entity chunk with AVX2+FMA. The
        // dispatch below already requires `avx2 && fma`, but check again here:
        // this function's own `target_feature` contract says nothing about the
        // AVX2 kernel it would call, and a direct caller (the tests) or a future
        // change to the dispatch must not run that kernel without its features.
        out_pos = if std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
        {
            unsafe {
                spatial_radius_cull_avx2(
                    out_indices,
                    out_dist_sq,
                    out_pos,
                    grid,
                    chunk,
                    end_chunk,
                    center,
                )
            }
        } else {
            unsafe {
                spatial_radius_cull_scalar(
                    out_indices,
                    out_dist_sq,
                    out_pos,
                    grid,
                    chunk,
                    end_chunk,
                    center,
                )
            }
        };
    }

    out_pos
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn spatial_radius_cull_avx2(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    mut out_pos: u32,
    grid: &SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    center: [f32; 3],
) -> u32 {
    use std::arch::x86_64::{
        _CMP_LE_OQ, _mm256_add_epi32, _mm256_and_ps, _mm256_castsi256_ps, _mm256_cmp_ps,
        _mm256_cmpgt_epi32, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_movemask_ps, _mm256_mul_ps,
        _mm256_set_epi32, _mm256_set1_epi32, _mm256_set1_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };

    let xs = grid.xs;
    let ys = grid.ys;
    let zs = grid.zs;
    let r_sq_ptr = grid.r_sq;

    let cx = _mm256_set1_ps(center[0]);
    let cy = _mm256_set1_ps(center[1]);
    let cz = _mm256_set1_ps(center[2]);
    let v_count = _mm256_set1_epi32(grid.count);
    let step8 = _mm256_set1_epi32(8);

    let mut elem_off = (start_chunk as usize) << 3;
    let mut v_idx = _mm256_add_epi32(
        _mm256_set1_epi32((start_chunk.wrapping_mul(8)) as i32),
        _mm256_set_epi32(7, 6, 5, 4, 3, 2, 1, 0),
    );

    let mut rem = end_chunk - start_chunk;
    while rem != 0 {
        let vx = unsafe { _mm256_loadu_ps(xs.add(elem_off)) };
        let vy = unsafe { _mm256_loadu_ps(ys.add(elem_off)) };
        let vz = unsafe { _mm256_loadu_ps(zs.add(elem_off)) };
        let vr = unsafe { _mm256_loadu_ps(r_sq_ptr.add(elem_off)) };

        let dx = _mm256_sub_ps(vx, cx);
        let dy = _mm256_sub_ps(vy, cy);
        let dz = _mm256_sub_ps(vz, cz);

        let d2 = _mm256_fmadd_ps(dz, dz, _mm256_fmadd_ps(dy, dy, _mm256_mul_ps(dx, dx)));

        let m_rad = _mm256_cmp_ps::<_CMP_LE_OQ>(d2, vr);
        let m_cnt = _mm256_castsi256_ps(_mm256_cmpgt_epi32(v_count, v_idx));
        let mut mask = _mm256_movemask_ps(_mm256_and_ps(m_cnt, m_rad)) as u32;

        if mask != 0 {
            let mut d2_arr = [0.0f32; 8];
            unsafe { _mm256_storeu_ps(d2_arr.as_mut_ptr(), d2) };
            let base_idx = elem_off as u32;
            while mask != 0 {
                let lane = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                unsafe {
                    *out_indices.add(out_pos as usize) = base_idx.wrapping_add(lane as u32);
                    *out_dist_sq.add(out_pos as usize) = *d2_arr.get_unchecked(lane);
                }
                out_pos = out_pos.wrapping_add(1);
            }
        }

        elem_off += 8;
        v_idx = _mm256_add_epi32(v_idx, step8);
        rem -= 1;
    }

    out_pos
}

unsafe fn spatial_radius_cull_scalar(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    mut out_pos: u32,
    grid: &SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    center: [f32; 3],
) -> u32 {
    let start = (start_chunk as usize) << 3;
    let end = (end_chunk as usize) << 3;
    for idx in start..end {
        if grid.count <= idx as i32 {
            continue;
        }
        unsafe {
            let dx = *grid.xs.add(idx) - center[0];
            let dy = *grid.ys.add(idx) - center[1];
            let dz = *grid.zs.add(idx) - center[2];
            let d2 = dz.mul_add(dz, dy.mul_add(dy, dx * dx));
            if d2 <= *grid.r_sq.add(idx) {
                *out_indices.add(out_pos as usize) = idx as u32;
                *out_dist_sq.add(out_pos as usize) = d2;
                out_pos = out_pos.wrapping_add(1);
            }
        }
    }
    out_pos
}

/// Replacement for `vic_SpatialRadiusCullAvx2` (`+0x54c03e0`).
pub extern "win64" fn recomp_spatial_radius_cull(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    dst_base_idx: u32,
    grid: *const SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    center: *const [f32; 3],
) -> u32 {
    if start_chunk >= end_chunk {
        return dst_base_idx;
    }
    // SAFETY: ABI and pointer validity match `vic_SpatialRadiusCullAvx2` (`+0x54c03e0`).
    unsafe {
        let g = &*grid;
        let c = *center;
        #[cfg(target_arch = "x86_64")]
        {
            if spatial_cull_kernel(
                std::arch::is_x86_feature_detected!("avx512f"),
                std::arch::is_x86_feature_detected!("avx2"),
                std::arch::is_x86_feature_detected!("fma"),
            ) == SpatialCullKernel::Avx512
            {
                return spatial_radius_cull_avx512(
                    out_indices,
                    out_dist_sq,
                    dst_base_idx,
                    g,
                    start_chunk,
                    end_chunk,
                    c,
                );
            }
            if std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
            {
                return spatial_radius_cull_avx2(
                    out_indices,
                    out_dist_sq,
                    dst_base_idx,
                    g,
                    start_chunk,
                    end_chunk,
                    c,
                );
            }
        }
        spatial_radius_cull_scalar(out_indices, out_dist_sq, dst_base_idx, g, start_chunk, end_chunk, c)
    }
}

#[inline(always)]
fn segment_params(seg_start: [f32; 3], seg_end: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let d = [
        seg_end[0] - seg_start[0],
        seg_end[1] - seg_start[1],
        seg_end[2] - seg_start[2],
    ];
    let len_sq = d[2].mul_add(d[2], d[1].mul_add(d[1], d[0] * d[0]));
    // Title computes `inv_len_sq` via `vrcpps` + 1 NR step, and `vmaxps(t, 0.0)`
    // maps NaN to 0.0 when `len_sq == 0.0` (degenerating cleanly to `seg_start`).
    let inv = if len_sq > 0.0 { 1.0 / len_sq } else { 0.0 };
    (d, [d[0] * inv, d[1] * inv, d[2] * inv])
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f")]
#[allow(clippy::incompatible_msrv, clippy::too_many_arguments)]
unsafe fn spatial_segment_cull_avx512(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    mut out_pos: u32,
    grid: &SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    seg_start: [f32; 3],
    seg_end: [f32; 3],
) -> u32 {
    use std::arch::x86_64::{
        _CMP_LE_OQ, _mm512_add_epi32, _mm512_cmp_ps_mask, _mm512_cmpgt_epi32_mask,
        _mm512_fmadd_ps, _mm512_fnmadd_ps, _mm512_loadu_ps, _mm512_mask_compressstoreu_epi32,
        _mm512_mask_compressstoreu_ps, _mm512_max_ps, _mm512_min_ps, _mm512_mul_ps,
        _mm512_set_epi32, _mm512_set1_epi32, _mm512_set1_ps, _mm512_sub_ps,
    };

    let (d, inv_d) = segment_params(seg_start, seg_end);

    let xs = grid.xs;
    let ys = grid.ys;
    let zs = grid.zs;
    let r_sq_ptr = grid.r_sq;

    let ax = _mm512_set1_ps(seg_start[0]);
    let ay = _mm512_set1_ps(seg_start[1]);
    let az = _mm512_set1_ps(seg_start[2]);
    let dx = _mm512_set1_ps(d[0]);
    let dy = _mm512_set1_ps(d[1]);
    let dz = _mm512_set1_ps(d[2]);
    let idx_v = _mm512_set1_ps(inv_d[0]);
    let idy_v = _mm512_set1_ps(inv_d[1]);
    let idz_v = _mm512_set1_ps(inv_d[2]);
    let v_zero = _mm512_set1_ps(0.0);
    let v_one = _mm512_set1_ps(1.0);
    let v_count = _mm512_set1_epi32(grid.count);
    let step16 = _mm512_set1_epi32(16);

    let mut chunk = start_chunk;
    let mut elem_off = (start_chunk as usize) << 3;
    let mut v_idx = _mm512_add_epi32(
        _mm512_set1_epi32((start_chunk.wrapping_mul(8)) as i32),
        _mm512_set_epi32(15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0),
    );

    while end_chunk.wrapping_sub(chunk) >= 2 {
        let vx = unsafe { _mm512_loadu_ps(xs.add(elem_off)) };
        let vy = unsafe { _mm512_loadu_ps(ys.add(elem_off)) };
        let vz = unsafe { _mm512_loadu_ps(zs.add(elem_off)) };
        let vr = unsafe { _mm512_loadu_ps(r_sq_ptr.add(elem_off)) };

        let px = _mm512_sub_ps(vx, ax);
        let py = _mm512_sub_ps(vy, ay);
        let pz = _mm512_sub_ps(vz, az);

        let proj = _mm512_fmadd_ps(pz, idz_v, _mm512_fmadd_ps(py, idy_v, _mm512_mul_ps(px, idx_v)));
        let t = _mm512_min_ps(_mm512_max_ps(proj, v_zero), v_one);

        // Closest-point error: `ex = (vx - ax) - t * dx = fnmadd(t, dx, px)`
        let ex = _mm512_fnmadd_ps(t, dx, px);
        let ey = _mm512_fnmadd_ps(t, dy, py);
        let ez = _mm512_fnmadd_ps(t, dz, pz);

        let d2 = _mm512_fmadd_ps(ez, ez, _mm512_fmadd_ps(ex, ex, _mm512_mul_ps(ey, ey)));

        let m_rad = _mm512_cmp_ps_mask::<_CMP_LE_OQ>(d2, vr);
        let m_cnt = _mm512_cmpgt_epi32_mask(v_count, v_idx);
        let mask = m_rad & m_cnt;

        if mask != 0 {
            unsafe {
                _mm512_mask_compressstoreu_epi32(
                    out_indices.add(out_pos as usize).cast(),
                    mask,
                    v_idx,
                );
                _mm512_mask_compressstoreu_ps(out_dist_sq.add(out_pos as usize), mask, d2);
            }
            out_pos = out_pos.wrapping_add(mask.count_ones());
        }

        chunk += 2;
        elem_off += 16;
        v_idx = _mm512_add_epi32(v_idx, step16);
    }

    if chunk < end_chunk {
        // The odd trailing 8-entity chunk is the AVX2 kernel's: recheck its
        // `avx2,fma` contract here so a direct caller (the tests) or a future
        // change to the dispatch cannot run it without the features.
        out_pos = if std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
        {
            unsafe {
                spatial_segment_cull_avx2(
                    out_indices,
                    out_dist_sq,
                    out_pos,
                    grid,
                    chunk,
                    end_chunk,
                    seg_start,
                    seg_end,
                )
            }
        } else {
            unsafe {
                spatial_segment_cull_scalar(
                    out_indices,
                    out_dist_sq,
                    out_pos,
                    grid,
                    chunk,
                    end_chunk,
                    seg_start,
                    seg_end,
                )
            }
        };
    }

    out_pos
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn spatial_segment_cull_avx2(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    mut out_pos: u32,
    grid: &SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    seg_start: [f32; 3],
    seg_end: [f32; 3],
) -> u32 {
    use std::arch::x86_64::{
        _CMP_LE_OQ, _mm256_add_epi32, _mm256_and_ps, _mm256_castsi256_ps, _mm256_cmp_ps,
        _mm256_cmpgt_epi32, _mm256_fmadd_ps, _mm256_fnmadd_ps, _mm256_loadu_ps, _mm256_max_ps,
        _mm256_min_ps, _mm256_movemask_ps, _mm256_mul_ps, _mm256_set_epi32, _mm256_set1_epi32,
        _mm256_set1_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };

    let (d, inv_d) = segment_params(seg_start, seg_end);

    let xs = grid.xs;
    let ys = grid.ys;
    let zs = grid.zs;
    let r_sq_ptr = grid.r_sq;

    let ax = _mm256_set1_ps(seg_start[0]);
    let ay = _mm256_set1_ps(seg_start[1]);
    let az = _mm256_set1_ps(seg_start[2]);
    let dx = _mm256_set1_ps(d[0]);
    let dy = _mm256_set1_ps(d[1]);
    let dz = _mm256_set1_ps(d[2]);
    let idx_v = _mm256_set1_ps(inv_d[0]);
    let idy_v = _mm256_set1_ps(inv_d[1]);
    let idz_v = _mm256_set1_ps(inv_d[2]);
    let v_zero = _mm256_set1_ps(0.0);
    let v_one = _mm256_set1_ps(1.0);
    let v_count = _mm256_set1_epi32(grid.count);
    let step8 = _mm256_set1_epi32(8);

    let mut elem_off = (start_chunk as usize) << 3;
    let mut v_idx = _mm256_add_epi32(
        _mm256_set1_epi32((start_chunk.wrapping_mul(8)) as i32),
        _mm256_set_epi32(7, 6, 5, 4, 3, 2, 1, 0),
    );

    let mut rem = end_chunk - start_chunk;
    while rem != 0 {
        let vx = unsafe { _mm256_loadu_ps(xs.add(elem_off)) };
        let vy = unsafe { _mm256_loadu_ps(ys.add(elem_off)) };
        let vz = unsafe { _mm256_loadu_ps(zs.add(elem_off)) };
        let vr = unsafe { _mm256_loadu_ps(r_sq_ptr.add(elem_off)) };

        let px = _mm256_sub_ps(vx, ax);
        let py = _mm256_sub_ps(vy, ay);
        let pz = _mm256_sub_ps(vz, az);

        let proj = _mm256_fmadd_ps(pz, idz_v, _mm256_fmadd_ps(py, idy_v, _mm256_mul_ps(px, idx_v)));
        let t = _mm256_min_ps(_mm256_max_ps(proj, v_zero), v_one);

        let ex = _mm256_fnmadd_ps(t, dx, px);
        let ey = _mm256_fnmadd_ps(t, dy, py);
        let ez = _mm256_fnmadd_ps(t, dz, pz);

        let d2 = _mm256_fmadd_ps(ez, ez, _mm256_fmadd_ps(ex, ex, _mm256_mul_ps(ey, ey)));

        let m_rad = _mm256_cmp_ps::<_CMP_LE_OQ>(d2, vr);
        let m_cnt = _mm256_castsi256_ps(_mm256_cmpgt_epi32(v_count, v_idx));
        let mut mask = _mm256_movemask_ps(_mm256_and_ps(m_cnt, m_rad)) as u32;

        if mask != 0 {
            let mut d2_arr = [0.0f32; 8];
            unsafe { _mm256_storeu_ps(d2_arr.as_mut_ptr(), d2) };
            let base_idx = elem_off as u32;
            while mask != 0 {
                let lane = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                unsafe {
                    *out_indices.add(out_pos as usize) = base_idx.wrapping_add(lane as u32);
                    *out_dist_sq.add(out_pos as usize) = *d2_arr.get_unchecked(lane);
                }
                out_pos = out_pos.wrapping_add(1);
            }
        }

        elem_off += 8;
        v_idx = _mm256_add_epi32(v_idx, step8);
        rem -= 1;
    }

    out_pos
}

#[allow(clippy::too_many_arguments)]
unsafe fn spatial_segment_cull_scalar(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    mut out_pos: u32,
    grid: &SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    seg_start: [f32; 3],
    seg_end: [f32; 3],
) -> u32 {
    let (d, inv_d) = segment_params(seg_start, seg_end);
    let start = (start_chunk as usize) << 3;
    let end = (end_chunk as usize) << 3;
    for idx in start..end {
        if grid.count <= idx as i32 {
            continue;
        }
        unsafe {
            let px = *grid.xs.add(idx) - seg_start[0];
            let py = *grid.ys.add(idx) - seg_start[1];
            let pz = *grid.zs.add(idx) - seg_start[2];
            let proj = pz.mul_add(inv_d[2], py.mul_add(inv_d[1], px * inv_d[0]));
            let t = if proj > 0.0 { proj } else { 0.0 };
            let t = if t < 1.0 { t } else { 1.0 };
            let ex = (-t).mul_add(d[0], px);
            let ey = (-t).mul_add(d[1], py);
            let ez = (-t).mul_add(d[2], pz);
            let d2 = ez.mul_add(ez, ex.mul_add(ex, ey * ey));
            if d2 <= *grid.r_sq.add(idx) {
                *out_indices.add(out_pos as usize) = idx as u32;
                *out_dist_sq.add(out_pos as usize) = d2;
                out_pos = out_pos.wrapping_add(1);
            }
        }
    }
    out_pos
}

/// Replacement for `vic_SpatialSegmentCullAvx2` (`+0x2987e60`).
#[allow(clippy::too_many_arguments)]
pub extern "win64" fn recomp_spatial_segment_cull(
    out_indices: *mut u32,
    out_dist_sq: *mut f32,
    dst_base_idx: u32,
    grid: *const SpatialGrid,
    start_chunk: u32,
    end_chunk: u32,
    seg_start: *const [f32; 3],
    seg_end: *const [f32; 3],
) -> u32 {
    if start_chunk >= end_chunk {
        return dst_base_idx;
    }
    // SAFETY: ABI and pointer validity match `vic_SpatialSegmentCullAvx2` (`+0x2987e60`).
    unsafe {
        let g = &*grid;
        let a = *seg_start;
        let b = *seg_end;
        #[cfg(target_arch = "x86_64")]
        {
            match spatial_cull_kernel(
                std::arch::is_x86_feature_detected!("avx512f"),
                std::arch::is_x86_feature_detected!("avx2"),
                std::arch::is_x86_feature_detected!("fma"),
            ) {
                SpatialCullKernel::Avx512 => {
                    return spatial_segment_cull_avx512(
                        out_indices,
                        out_dist_sq,
                        dst_base_idx,
                        g,
                        start_chunk,
                        end_chunk,
                        a,
                        b,
                    );
                }
                SpatialCullKernel::Avx2 => {
                    return spatial_segment_cull_avx2(
                        out_indices,
                        out_dist_sq,
                        dst_base_idx,
                        g,
                        start_chunk,
                        end_chunk,
                        a,
                        b,
                    );
                }
                SpatialCullKernel::Scalar => {}
            }
        }
        spatial_segment_cull_scalar(
            out_indices,
            out_dist_sq,
            dst_base_idx,
            g,
            start_chunk,
            end_chunk,
            a,
            b,
        )
    }
}

type SpatialGridCheckFn = unsafe extern "win64" fn(*const u8, u32) -> u8;

/// Fast 64-bit `trailing_zeros()` bitset scan used by `CULL_AdvanceSpatialGridIterator`
/// for the inline occupancy bitset path (`vtable[+0xf0]` is `0x145eafc40` or `0x1423c73d0`).
#[inline]
unsafe fn advance_bitset_scan(bitset: *const u8, mut idx: u32, limit: u32) -> Option<u32> {
    while idx < limit {
        let masked = idx & 0x3f_ffff;
        if masked == 0x3f_ffff {
            idx = idx.wrapping_add(1);
            continue;
        }
        // Scan up to the end of this 4M-element chunk or `limit`, whichever comes first.
        let chunk_rem = 0x3f_ffff - masked;
        let run_end = idx.saturating_add(chunk_rem).min(limit);
        let max_masked_exclusive = (run_end - idx) + masked;
        let last_valid_byte = ((max_masked_exclusive - 1) >> 3) as usize;

        let mut cur_bit = masked as usize;
        let end_bit = max_masked_exclusive as usize;
        while cur_bit < end_bit {
            let byte_idx = cur_bit >> 3;
            let bit_in_byte = cur_bit & 7;
            // Read 8 bytes via `u64` whenever 8 full bytes lie within `[0..=last_valid_byte]`.
            if byte_idx + 7 <= last_valid_byte {
                // SAFETY: `byte_idx + 7 <= last_valid_byte` guarantees all 8 bytes are in bounds.
                let word = unsafe { (bitset.add(byte_idx) as *const u64).read_unaligned() } >> bit_in_byte;
                if word != 0 {
                    let found_bit = cur_bit + word.trailing_zeros() as usize;
                    if found_bit < end_bit {
                        return Some(idx + (found_bit as u32 - masked));
                    }
                    return None;
                }
                cur_bit += 64 - bit_in_byte;
            } else {
                // SAFETY: `byte_idx <= last_valid_byte`.
                let b = unsafe { bitset.add(byte_idx).read() } >> bit_in_byte;
                if b != 0 {
                    let found_bit = cur_bit + b.trailing_zeros() as usize;
                    if found_bit < end_bit {
                        return Some(idx + (found_bit as u32 - masked));
                    }
                    return None;
                }
                cur_bit += 8 - bit_in_byte;
            }
        }
        idx = run_end;
    }
    None
}

/// Replacement for `CULL_AdvanceSpatialGridIterator` (`+0x4eaa760`, 68 xrefs):
/// replaces bit-by-bit occupancy scanning with 64-bit `TZCNT` word scanning.
pub extern "win64" fn recomp_advance_spatial_grid_iter(iter: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    let fast_a = base + BITSET_VTABLE_FN_A_RVA;
    let fast_b = base + BITSET_VTABLE_FN_B_RVA;
    // SAFETY: verified instruction-by-instruction against `+0x4eaa760`.
    unsafe {
        let grid = (iter as *const *const u8).read();
        let limit = (grid.add(0x10) as *const u32).read();
        let next_idx = (iter.add(0x08) as *const u32).read().wrapping_add(1);
        if next_idx >= limit {
            (iter as *mut u64).write(0);
            (iter.add(0x08) as *mut u64).write(0xffff_ffffu64);
            return;
        }
        let vtable = (grid as *const *const usize).read();
        let check_fn_addr = vtable.add(0xf0 / 8).read();
        if check_fn_addr == fast_a || check_fn_addr == fast_b {
            let bitset = (grid.add(0x60) as *const *const u8).read();
            if let Some(found) = advance_bitset_scan(bitset, next_idx, limit) {
                (iter.add(0x08) as *mut u32).write(found);
            } else {
                (iter as *mut u64).write(0);
                (iter.add(0x08) as *mut u64).write(0xffff_ffffu64);
            }
            return;
        }

        let check_fn: SpatialGridCheckFn = std::mem::transmute(check_fn_addr);
        let mut idx = next_idx;
        loop {
            (iter.add(0x08) as *mut u32).write(idx);
            let cur_grid = (iter as *const *const u8).read();
            let cur_limit = (cur_grid.add(0x10) as *const u32).read();
            if idx >= cur_limit {
                (iter as *mut u64).write(0);
                (iter.add(0x08) as *mut u64).write(0xffff_ffffu64);
                return;
            }
            let handle = (((cur_grid.add(0x0c) as *const u32).read() & 0x3f) << 22) | (idx & 0x3f_ffff);
            if check_fn(cur_grid, handle) != 0 {
                return;
            }
            idx = (iter.add(0x08) as *const u32).read().wrapping_add(1);
        }
    }
}

#[cfg(windows)]
pub(crate) unsafe fn apply(base: usize, size: usize, pool: &mut super::DetourPool) -> usize {
    IMAGE_BASE.store(base, Relaxed);
    // The segment cull is the AVX-512 recompile: on a CPU without AVX-512 the
    // switch leaves the title's own function untouched instead of installing a
    // scalar/AVX2 stand-in. The decision is pure and unit-tested.
    #[cfg(target_arch = "x86_64")]
    let install_segment = avx512_install_selected(std::arch::is_x86_feature_detected!("avx512f"));
    #[cfg(not(target_arch = "x86_64"))]
    let install_segment = false;
    let mut targets = vec![
        FunctionTarget {
            name: "vic_SpatialRadiusCullAvx2",
            offset: SPATIAL_RADIUS_CULL_RVA,
            prologue: SPATIAL_RADIUS_CULL_PROLOGUE,
            replacement: recomp_spatial_radius_cull as *const () as usize,
        },
        FunctionTarget {
            name: "CULL_AdvanceSpatialGridIterator",
            offset: ADVANCE_SPATIAL_GRID_ITER_RVA,
            prologue: ADVANCE_SPATIAL_GRID_ITER_PROLOGUE,
            replacement: recomp_advance_spatial_grid_iter as *const () as usize,
        },
    ];
    if install_segment {
        targets.push(FunctionTarget {
            name: "vic_SpatialSegmentCullAvx2",
            offset: SPATIAL_SEGMENT_CULL_RVA,
            prologue: SPATIAL_SEGMENT_CULL_PROLOGUE,
            replacement: recomp_spatial_segment_cull as *const () as usize,
        });
    }
    let mut replaced = 0usize;
    for target in &targets {
        // SAFETY: delegated to caller.
        match unsafe { super::install_detour(base, size, pool, target) } {
            RecompStatus::Done => {
                replaced += 1;
                tracing::info!(
                    func = target.name,
                    offset = format_args!("{:#x}", target.offset),
                    "surgical recomp [spatial]: replaced"
                );
            }
            RecompStatus::Differs => {
                tracing::warn!(
                    func = target.name,
                    offset = format_args!("{:#x}", target.offset),
                    "surgical recomp [spatial]: prologue differs, skipped"
                );
            }
            RecompStatus::Failed(why) => {
                tracing::warn!(
                    func = target.name,
                    offset = format_args!("{:#x}", target.offset),
                    why,
                    "surgical recomp [spatial]: install failed"
                );
            }
        }
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The AVX-512 selection refuses a CPU that reports no AVX-512F: the
    /// segment detour is not installed there, and dispatch never picks the
    /// 16-wide loop (which also needs `avx2` and `fma` for its trailing chunk).
    #[test]
    fn avx512_spatial_cull_selection_refuses_cpu_without_the_feature() {
        assert!(
            !avx512_install_selected(false),
            "install gate must stay off without avx512f"
        );
        assert!(avx512_install_selected(true));

        for &avx2 in &[false, true] {
            for &fma in &[false, true] {
                assert_ne!(
                    spatial_cull_kernel(false, avx2, fma),
                    SpatialCullKernel::Avx512,
                    "AVX-512 selected without avx512f (avx2={avx2}, fma={fma})"
                );
            }
        }
        assert_eq!(
            spatial_cull_kernel(false, true, true),
            SpatialCullKernel::Avx2
        );
        assert_eq!(
            spatial_cull_kernel(false, false, true),
            SpatialCullKernel::Scalar
        );
        assert_eq!(
            spatial_cull_kernel(true, true, true),
            SpatialCullKernel::Avx512
        );
        assert_eq!(
            spatial_cull_kernel(true, false, true),
            SpatialCullKernel::Scalar
        );
        assert_eq!(
            spatial_cull_kernel(true, true, false),
            SpatialCullKernel::Scalar
        );
    }

    #[test]
    fn spatial_cull_matches_scalar_across_edge_cases() {
        // 40 entities (5 chunks: tests even 16-wide AVX-512 pairs + odd 8-wide tail)
        let n_chunks = 5u32;
        let cap = (n_chunks * 8) as usize;
        let mut xs = vec![0.0f32; cap];
        let mut ys = vec![0.0f32; cap];
        let mut zs = vec![0.0f32; cap];
        let mut r_sq = vec![0.0f32; cap];

        for i in 0..cap {
            xs[i] = (i as f32) * 1.5 - 20.0;
            ys[i] = ((i % 7) as f32) * 2.0 - 6.0;
            zs[i] = ((i % 5) as f32) * 3.0 - 6.0;
            r_sq[i] = if i % 4 == 0 {
                500.0
            } else if i % 9 == 0 {
                f32::NAN
            } else {
                120.0
            };
        }
        // Make entity 13 sit exactly on the radius boundary (d2 == r_sq).
        let center = [1.0f32, -2.0, 3.0];
        xs[13] = 4.0;
        ys[13] = 2.0;
        zs[13] = 3.0;
        r_sq[13] = 25.0; // (3)^2 + (4)^2 + 0^2 == 25.0

        // Test partial `count` cutting into the last chunk (count = 37 < 40).
        let grid = SpatialGrid {
            count: 37,
            _pad: 0,
            xs: xs.as_ptr(),
            ys: ys.as_ptr(),
            zs: zs.as_ptr(),
            r_sq: r_sq.as_ptr(),
        };

        for (start_chunk, end_chunk, base_dst) in [
            (0, 5, 0),
            (1, 5, 3),
            (0, 1, 0),
            (2, 2, 7),
            (4, 2, 7),
            (0, 4, 2),
        ] {
            let mut ref_idx = vec![0xdead_beefu32; cap + 16];
            let mut ref_d2 = vec![-1.0f32; cap + 16];
            let ref_end = if start_chunk >= end_chunk {
                base_dst
            } else {
                unsafe {
                    spatial_radius_cull_scalar(
                        ref_idx.as_mut_ptr(),
                        ref_d2.as_mut_ptr(),
                        base_dst,
                        &grid,
                        start_chunk,
                        end_chunk,
                        center,
                    )
                }
            };

            let mut got_idx = vec![0xdead_beefu32; cap + 16];
            let mut got_d2 = vec![-1.0f32; cap + 16];
            let got_end = recomp_spatial_radius_cull(
                got_idx.as_mut_ptr(),
                got_d2.as_mut_ptr(),
                base_dst,
                &grid,
                start_chunk,
                end_chunk,
                &center,
            );
            assert_eq!(got_end, ref_end, "count mismatch for {start_chunk}..{end_chunk}");
            assert_eq!(
                &got_idx[..got_end as usize],
                &ref_idx[..ref_end as usize],
                "indices mismatch for {start_chunk}..{end_chunk}"
            );
            for k in (base_dst as usize)..(got_end as usize) {
                assert_eq!(
                    got_d2[k].to_bits(),
                    ref_d2[k].to_bits(),
                    "dist_sq bit mismatch at {k} for {start_chunk}..{end_chunk}"
                );
            }
            // Verify zero out-of-bounds writes past `got_end`!
            assert_eq!(got_idx[got_end as usize], 0xdead_beef);

            // Also explicitly test AVX2 path on x86_64 if supported.
            #[cfg(target_arch = "x86_64")]
            if start_chunk < end_chunk
                && std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
            {
                let mut avx2_idx = vec![0xdead_beefu32; cap + 16];
                let mut avx2_d2 = vec![-1.0f32; cap + 16];
                let avx2_end = unsafe {
                    spatial_radius_cull_avx2(
                        avx2_idx.as_mut_ptr(),
                        avx2_d2.as_mut_ptr(),
                        base_dst,
                        &grid,
                        start_chunk,
                        end_chunk,
                        center,
                    )
                };
                assert_eq!(avx2_end, ref_end);
                assert_eq!(&avx2_idx[..avx2_end as usize], &ref_idx[..ref_end as usize]);
                for k in (base_dst as usize)..(avx2_end as usize) {
                    assert_eq!(avx2_d2[k].to_bits(), ref_d2[k].to_bits());
                }
            }
        }
    }

    #[test]
    fn advance_bitset_scan_matches_bit_by_bit_across_word_and_tail_boundaries() {
        let mut bits = [0u8; 32]; // 256 bits
        let set_positions = [0u32, 1, 7, 8, 63, 64, 65, 130, 199, 250, 255];
        for &p in &set_positions {
            bits[(p >> 3) as usize] |= 1u8 << (p & 7);
        }
        let mut got = Vec::new();
        let mut cur = 0u32;
        while let Some(next) = unsafe { advance_bitset_scan(bits.as_ptr(), cur, 256) } {
            got.push(next);
            cur = next + 1;
        }
        assert_eq!(got, set_positions);

        // Truncated limit excludes bits >= limit.
        assert_eq!(unsafe { advance_bitset_scan(bits.as_ptr(), 131, 200) }, Some(199));
        assert_eq!(unsafe { advance_bitset_scan(bits.as_ptr(), 200, 250) }, None);
    }
    #[test]
    fn spatial_segment_cull_matches_scalar_across_edge_cases() {
        let n_chunks = 5u32;
        let cap = (n_chunks * 8) as usize;
        let mut xs = vec![0.0f32; cap];
        let mut ys = vec![0.0f32; cap];
        let mut zs = vec![0.0f32; cap];
        let mut r_sq = vec![0.0f32; cap];

        for i in 0..cap {
            xs[i] = (i as f32) * 1.25 - 15.0;
            ys[i] = ((i % 7) as f32) * 2.5 - 7.5;
            zs[i] = ((i % 5) as f32) * 2.0 - 4.0;
            r_sq[i] = if i % 4 == 0 {
                250.0
            } else if i % 11 == 0 {
                f32::NAN
            } else {
                36.0
            };
        }
        // Entity 13 sits exactly on the inclusive boundary of the axis-aligned
        // segment case below: start + 0.5*dir == (4,0,0), error == (0,3,0) and
        // d2 == r_sq == 9.0 with every intermediate step exact in f32.
        xs[13] = 4.0;
        ys[13] = 3.0;
        zs[13] = 0.0;
        r_sq[13] = 9.0;
        let grid = SpatialGrid {
            count: 37,
            _pad: 0,
            xs: xs.as_ptr(),
            ys: ys.as_ptr(),
            zs: zs.as_ptr(),
            r_sq: r_sq.as_ptr(),
        };

        for (seg_start, seg_end) in [
            ([1.0f32, -2.0, 0.5], [11.0f32, 3.0, -4.5]),
            ([2.0f32, 2.0, 2.0], [2.0f32, 2.0, 2.0]), // degenerate zero-length segment
            ([0.0f32, 0.0, 0.0], [8.0f32, 0.0, 0.0]), // boundary entity 13 (d2 == r_sq)
        ] {
            for (start_chunk, end_chunk, base_dst) in [
                (0, 5, 0),
                (1, 5, 3),
                (0, 1, 0),
                (2, 2, 7),
                (4, 2, 7),
                (0, 4, 2),
            ] {
                let mut ref_idx = vec![0xdead_beefu32; cap + 16];
                let mut ref_d2 = vec![-1.0f32; cap + 16];
                let ref_end = if start_chunk >= end_chunk {
                    base_dst
                } else {
                    unsafe {
                        spatial_segment_cull_scalar(
                            ref_idx.as_mut_ptr(),
                            ref_d2.as_mut_ptr(),
                            base_dst,
                            &grid,
                            start_chunk,
                            end_chunk,
                            seg_start,
                            seg_end,
                        )
                    }
                };

                let mut got_idx = vec![0xdead_beefu32; cap + 16];
                let mut got_d2 = vec![-1.0f32; cap + 16];
                let got_end = recomp_spatial_segment_cull(
                    got_idx.as_mut_ptr(),
                    got_d2.as_mut_ptr(),
                    base_dst,
                    &grid,
                    start_chunk,
                    end_chunk,
                    &seg_start,
                    &seg_end,
                );
                assert_eq!(got_end, ref_end);
                assert_eq!(&got_idx[..got_end as usize], &ref_idx[..ref_end as usize]);
                for k in (base_dst as usize)..(got_end as usize) {
                    assert_eq!(got_d2[k].to_bits(), ref_d2[k].to_bits());
                }
                assert_eq!(got_idx[got_end as usize], 0xdead_beef);

                #[cfg(target_arch = "x86_64")]
                if start_chunk < end_chunk
                    && std::arch::is_x86_feature_detected!("avx2")
                    && std::arch::is_x86_feature_detected!("fma")
                {
                    let mut avx2_idx = vec![0xdead_beefu32; cap + 16];
                    let mut avx2_d2 = vec![-1.0f32; cap + 16];
                    let avx2_end = unsafe {
                        spatial_segment_cull_avx2(
                            avx2_idx.as_mut_ptr(),
                            avx2_d2.as_mut_ptr(),
                            base_dst,
                            &grid,
                            start_chunk,
                            end_chunk,
                            seg_start,
                            seg_end,
                        )
                    };
                    assert_eq!(avx2_end, ref_end);
                    assert_eq!(&avx2_idx[..avx2_end as usize], &ref_idx[..ref_end as usize]);
                    for k in (base_dst as usize)..(avx2_end as usize) {
                        assert_eq!(avx2_d2[k].to_bits(), ref_d2[k].to_bits());
                    }
                }

                // Explicitly test the 16-wide AVX-512 path on capable hosts.
                #[cfg(target_arch = "x86_64")]
                if start_chunk < end_chunk && std::arch::is_x86_feature_detected!("avx512f") {
                    let mut avx512_idx = vec![0xdead_beefu32; cap + 16];
                    let mut avx512_d2 = vec![-1.0f32; cap + 16];
                    let avx512_end = unsafe {
                        spatial_segment_cull_avx512(
                            avx512_idx.as_mut_ptr(),
                            avx512_d2.as_mut_ptr(),
                            base_dst,
                            &grid,
                            start_chunk,
                            end_chunk,
                            seg_start,
                            seg_end,
                        )
                    };
                    assert_eq!(avx512_end, ref_end);
                    assert_eq!(
                        &avx512_idx[..avx512_end as usize],
                        &ref_idx[..ref_end as usize]
                    );
                    for k in (base_dst as usize)..(avx512_end as usize) {
                        assert_eq!(avx512_d2[k].to_bits(), ref_d2[k].to_bits());
                    }
                }
            }
        }

        // Invalid grid count (negative): nothing may be emitted and the caller's
        // destination position must be returned untouched.
        let empty_grid = SpatialGrid {
            count: -3,
            _pad: 0,
            xs: xs.as_ptr(),
            ys: ys.as_ptr(),
            zs: zs.as_ptr(),
            r_sq: r_sq.as_ptr(),
        };
        let mut empty_idx = vec![0xdead_beefu32; cap + 16];
        let mut empty_d2 = vec![-1.0f32; cap + 16];
        let empty_end = recomp_spatial_segment_cull(
            empty_idx.as_mut_ptr(),
            empty_d2.as_mut_ptr(),
            5,
            &empty_grid,
            0,
            5,
            &[0.0f32, 0.0, 0.0],
            &[8.0f32, 0.0, 0.0],
        );
        assert_eq!(empty_end, 5);
        assert_eq!(empty_idx[5], 0xdead_beef);
        assert_eq!(empty_d2[5].to_bits(), (-1.0f32).to_bits());
    }
}
