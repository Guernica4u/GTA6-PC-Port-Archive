//! Fast bit-exact BCPack decoder (`VICTORY_DSTORAGE_FAST=1`, default OFF).
//!
//! Eliminates per-call `records` and `history` heap allocations/zero-fills,
//! runs all 12 or 16 rANS lanes simultaneously in a single register-resident
//! AVX-512 pass (`vpexpandd` byte scatter + early-out single-pass bucket/recip
//! lookup + vectorized block record stores), and specializes the BC1-BC7 block
//! packers with stack `MaybeUninit` history rings and LUT bit-interleaving.

use std::cell::RefCell;
use std::mem::MaybeUninit;

use super::*;

/// Maximum retained thread-local `records` scratch capacity (2 MiB).
/// Requests needing more use a transient buffer dropped immediately on return,
/// and any oversized retained buffer is replaced with `Vec::new()` so the
/// allocator releases huge allocations back to the OS right away.
pub(super) const MAX_RETAINED_SCRATCH_BYTES: usize = 2 << 20;

thread_local! {
    static RECORDS_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Current retained byte capacity of this thread's BCPack `RECORDS_SCRATCH`.
pub(super) fn retained_scratch_capacity() -> usize {
    RECORDS_SCRATCH.with(|cell| cell.borrow().capacity())
}

/// 4-bit spread LUT for `interleave(a, b)`: spreads bits 0..4 to even bits 0,2,4,6.
const SPREAD4: [u8; 16] = [
    0x00, 0x01, 0x04, 0x05, 0x10, 0x11, 0x14, 0x15, 0x40, 0x41, 0x44, 0x45, 0x50, 0x51, 0x54, 0x55,
];

#[inline(always)]
fn interleave_fast(a: u8, b: u8) -> u8 {
    SPREAD4[(a & 15) as usize] | (SPREAD4[(b & 15) as usize] << 1)
}

#[inline(always)]
fn references_fast(s: &[u8], paired: bool) -> (usize, usize) {
    let (d, ix) = if paired {
        // SAFETY: callers only pass records of length >= 24 when `paired` is true.
        unsafe {
            (
                interleave_fast(*s.get_unchecked(0), *s.get_unchecked(1)),
                interleave_fast(*s.get_unchecked(2), *s.get_unchecked(3)),
            )
        }
    } else {
        // SAFETY: callers only pass records of length >= 12.
        unsafe { (*s.get_unchecked(0), *s.get_unchecked(1)) }
    };
    let delta = (d >> 1) ^ (d & 1).wrapping_neg();
    (usize::from(ix.wrapping_add(delta)), usize::from(ix))
}

#[inline]
fn has_avx512_lanes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            std::arch::is_x86_feature_detected!("avx512f")
                && std::arch::is_x86_feature_detected!("avx512bw")
                && std::arch::is_x86_feature_detected!("avx512vl")
                && std::arch::is_x86_feature_detected!("avx512dq")
                && std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("sse4.1")
                && std::arch::is_x86_feature_detected!("ssse3")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            false
        }
    })
}

/// Fast bit-exact BCPack decode reusing per-thread scratch and Zen 4 AVX-512
/// (with AVX2 / scalar fallback).
pub(super) fn decode_fast_impl(
    bc: u8,
    src: &[u8],
    dst: &mut [u8],
    tables: &Tables,
) -> Result<(), Error> {
    let block = match bc {
        1 | 4 => 8,
        3 | 5 | 6 | 7 => 16,
        _ => return Err(Error("unsupported BC format")),
    };
    if dst.is_empty() || !dst.len().is_multiple_of(block) {
        return Err(Error("destination is not a whole number of blocks"));
    }
    let blocks = dst.len() / block;
    let (widths, per): (&[u8], usize) = match bc {
        1 => (&[7, 7, 4, 5, 4, 4, 5, 4, 7, 7, 7, 7], 1),
        3 => (&[3, 3, 7, 5, 5, 5, 5, 4, 5, 4, 7, 7], 2),
        4 => (&[7, 7, 7, 7, 5, 5, 5, 5, 5, 5, 5, 5], 1),
        5 => (&[3, 3, 7, 7, 5, 5, 5, 5, 5, 5, 5, 5], 2),
        6 => (&[3, 3, 7, 7, 7, 4, 4, 4, 5, 5, 5, 7, 7, 7, 7, 4], 2),
        _ => (&[3, 3, 7, 7, 7, 7, 7, 6, 6, 4, 5, 7, 7, 7, 7, 4], 2),
    };
    let stride = widths.len() * per;
    let need = blocks * stride;

    // Reserve 16 extra bytes of slack so 16-byte SIMD stores never run past the allocation.
    let alloc_need = need + 16;
    if alloc_need > MAX_RETAINED_SCRATCH_BYTES {
        // Rare oversized textures use a transient buffer dropped immediately on exit
        // so the OS reclaims the huge allocation right away while leaving any warm
        // <= 2 MiB thread-local scratch intact for normal mip requests.
        RECORDS_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            if scratch.capacity() > MAX_RETAINED_SCRATCH_BYTES {
                *scratch = Vec::new();
            }
        });
        #[cfg(windows)]
        {
            struct OsTransient(*mut u8);
            impl Drop for OsTransient {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        #[link(name = "kernel32")]
                        unsafe extern "system" {
                            fn VirtualFree(addr: *mut std::ffi::c_void, size: usize, free_type: u32) -> i32;
                        }
                        const MEM_RELEASE: u32 = 0x8000;
                        // SAFETY: `self.0` was allocated by `VirtualAlloc` with MEM_RESERVE|MEM_COMMIT.
                        unsafe {
                            VirtualFree(self.0.cast(), 0, MEM_RELEASE);
                        }
                    }
                }
            }
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn VirtualAlloc(addr: *mut std::ffi::c_void, size: usize, alloc_type: u32, protect: u32) -> *mut std::ffi::c_void;
            }
            const MEM_COMMIT_RESERVE: u32 = 0x3000;
            const PAGE_READWRITE: u32 = 0x04;
            let raw = unsafe {
                VirtualAlloc(std::ptr::null_mut(), alloc_need, MEM_COMMIT_RESERVE, PAGE_READWRITE)
            }.cast::<u8>();
            if !raw.is_null() {
                let _guard = OsTransient(raw);
                // SAFETY: newly committed OS pages are valid initialized bytes of length `alloc_need >= need`.
                let slice = unsafe { std::slice::from_raw_parts_mut(raw, need) };
                return decode_with_scratch(
                    bc, widths, per, blocks, stride, block, src, slice, dst, tables,
                );
            }
        }
        let mut transient = vec![0u8; alloc_need];
        return decode_with_scratch(
            bc,
            widths,
            per,
            blocks,
            stride,
            block,
            src,
            &mut transient[..need],
            dst,
            tables,
        );
    }

    RECORDS_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        if scratch.capacity() > MAX_RETAINED_SCRATCH_BYTES {
            *scratch = Vec::new();
        }
        if scratch.capacity() < alloc_need {
            let cur_len = scratch.len();
            let target = alloc_need
                .next_power_of_two()
                .min(MAX_RETAINED_SCRATCH_BYTES);
            scratch.reserve_exact(target - cur_len);
        }
        if scratch.len() < alloc_need {
            scratch.resize(alloc_need, 0);
        }
        let result = decode_with_scratch(
            bc,
            widths,
            per,
            blocks,
            stride,
            block,
            src,
            &mut scratch[..need],
            dst,
            tables,
        );
        if scratch.capacity() > MAX_RETAINED_SCRATCH_BYTES {
            *scratch = Vec::new();
        }
        result
    })
}

#[allow(clippy::too_many_arguments)]
fn decode_with_scratch(
    bc: u8,
    widths: &[u8],
    per: usize,
    blocks: usize,
    stride: usize,
    block: usize,
    src: &[u8],
    records: &mut [u8],
    dst: &mut [u8],
    tables: &Tables,
) -> Result<(), Error> {
    #[cfg(target_arch = "x86_64")]
    {
        if has_avx512_lanes() {
            // SAFETY: `has_avx512_lanes` verified AVX-512F/BW/VL/DQ + AVX2 + SSE4.1 + SSSE3.
            unsafe {
                x86_512::lanes_avx512(tables, widths, per, blocks, src, records)?;
                return x86_512::blocks_fast(bc, records, stride, dst, block, tables);
            }
        }
        if accelerated() {
            // SAFETY: `accelerated` verified AVX2 + SSE4.1 + SSSE3.
            unsafe {
                super::x86::lanes(tables, widths, per, blocks, src, records)?;
                return x86_512::blocks_fast(bc, records, stride, dst, block, tables);
            }
        }
    }
    let mut next = src.iter().copied();
    lanes_scalar(tables, widths, per, blocks, |_| next.next(), records)?;
    let rec_iter = records.chunks_exact(stride);
    let out_iter = dst.chunks_exact_mut(block);
    match bc {
        1 => plain(rec_iter, out_iter, &tables.bc1, &BC1, |s| bc1_residual(tables, s), bc1_pack),
        3 => plain(rec_iter, out_iter, &tables.bc3, &BC3, |s| bc3_residual(tables, s), bc3_pack),
        4 => plain(rec_iter, out_iter, &tables.bc4, &BC4, |s| bc4_residual(tables, s), bc4_pack),
        5 => plain(rec_iter, out_iter, &tables.bc5, &BC5, |s| bc5_residual(tables, s), bc5_pack),
        6 => bc6(rec_iter, out_iter, &tables.bc6),
        _ => bc7(rec_iter, out_iter, tables),
    }
}

#[cfg(target_arch = "x86_64")]
mod x86_512 {
    use std::arch::x86_64::*;

    use super::*;

    /// Per-lane bucket lookup tables aligned to 64 bytes for single-instruction
    /// `_mm512_load_si512` across all 16 lanes simultaneously.
    #[repr(align(64))]
    struct Models512 {
        start: [[u32; 16]; BUCKETS],
        packed: [[u32; 16]; BUCKETS],
        recip: [[u32; 16]; BUCKETS],
    }

    impl Models512 {
        fn new(t: &Tables) -> Self {
            let mut m = Self {
                start: [[1 << 16; 16]; BUCKETS],
                packed: [[0; 16]; BUCKETS],
                recip: [[0; 16]; BUCKETS],
            };
            for g in 0..16 {
                m.set(t, g, 0);
            }
            m
        }

        #[inline]
        fn set(&mut self, t: &Tables, g: usize, model: u8) {
            let m = usize::from(model);
            for k in 0..BUCKETS {
                let (s, f) = (t.start[m][k], t.freq[m][k]);
                self.start[k][g] = s;
                self.packed[k][g] = if s < (1 << 16) { (s << 16) | f } else { 0 };
                self.recip[k][g] = t.recip[m][k] as u32;
            }
        }
    }

    /// Keeps only the lowest `k` set bits of `mask` (`k <= 8`).
    #[inline(always)]
    fn first_k_bits(mask: u16, k: u32) -> u16 {
        if mask.count_ones() <= k {
            return mask;
        }
        #[cfg(target_feature = "bmi2")]
        {
            let low = (1u32 << k) - 1;
            // SAFETY: BMI2 is statically enabled under `znver4`.
            unsafe { _pdep_u32(low, u32::from(mask)) as u16 }
        }
        #[cfg(not(target_feature = "bmi2"))]
        {
            let mut rem = mask;
            let mut kept = 0u16;
            for _ in 0..k {
                let lsb = rem & rem.wrapping_neg();
                kept |= lsb;
                rem ^= lsb;
            }
            kept
        }
    }

    /// Single-pass 16-lane AVX-512 rANS lane decoder.
    ///
    /// # Safety
    /// Caller guarantees AVX-512F, AVX-512BW, AVX-512VL, AVX-512DQ, AVX2, SSE4.1, SSSE3.
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512dq,avx2,sse4.1,ssse3")]
    pub(super) unsafe fn lanes_avx512(
        t: &Tables,
        widths: &[u8],
        per: usize,
        blocks: usize,
        src: &[u8],
        records: &mut [u8],
    ) -> Result<(), Error> {
        let n = widths.len();
        debug_assert!(n == 12 || n == 16);
        debug_assert!(per == 1 || per == 2);

        let active_m: u16 = ((1u32 << n) - 1) as u16;
        let mut models = Models512::new(t);
        let mut model_id = [0u8; 16];
        let mut max_used: usize = 2;

        // Register-resident lane state across all 12 or 16 lanes.
        let zero = _mm512_setzero_si512();
        let one = _mm512_set1_epi32(1);
        let three = _mm512_set1_epi32(3);
        let v_low = _mm512_set1_epi32(LOW as i32);
        let mask_ffff = _mm512_set1_epi32(0xffff);

        let mut x = zero;
        let mut left = zero;
        let mut phase = zero;
        let mut latch = zero;
        let mut out = zero;
        let mut rec = zero;
        let mut rec0 = _mm_setzero_si128();

        let mut stalled_m: u16 = 0;
        let mut has_latch_m: u16 = 0;
        let mut need_m: u16 = active_m;
        let mut has_out_m: u16 = 0;
        let mut reset_m: u16 = 0;
        let mut long_m: u16 = 0;
        let mut done_m: u16 = 0;

        let total_pos = blocks * per;
        let mut pos = 0usize;
        let mut at = 0usize;
        let mut next = 0usize;
        let mut idle = 0u32;
        let src_len = src.len();
        let src_ptr = src.as_ptr();
        let rec_ptr = records.as_mut_ptr();

        while pos < total_pos {
            // === STEP ===
            let run_m: u16 = active_m & !stalled_m;
            let payload_m: u16 = _mm512_cmpeq_epi32_mask(phase, three);
            let stepping_m: u16 = run_m & payload_m;
            let headers_m: u16 = (run_m & !payload_m) & has_latch_m;

            let old_x = x;
            let low_m: u16 = _mm512_cmplt_epu32_mask(old_x, v_low);
            let read_m: u16 = stepping_m & has_latch_m & low_m;

            left = _mm512_mask_sub_epi32(left, read_m, left, one);
            let x_fed = _mm512_or_si512(_mm512_slli_epi32(old_x, 8), latch);
            x = _mm512_mask_blend_epi32(read_m, old_x, x_fed);
            has_latch_m &= !read_m;

            let left_nz_m: u16 = _mm512_cmpneq_epi32_mask(left, zero);
            need_m = (need_m & !stepping_m) | (stepping_m & left_nz_m & !has_latch_m);

            let above_m: u16 = _mm512_cmpgt_epu32_mask(x, v_low);
            let decode_m: u16 = stepping_m & above_m;
            let end_m: u16 = stepping_m & !above_m & !left_nz_m;

            if decode_m != 0 {
                let slot = _mm512_and_si512(x, mask_ffff);
                // SAFETY: `models.*` arrays are 64-byte aligned and hold 16 `u32` elements.
                let (mut packed, mut r) = unsafe {
                    (
                        _mm512_load_si512(models.packed[0].as_ptr().cast()),
                        _mm512_load_si512(models.recip[0].as_ptr().cast()),
                    )
                };
                let mut b = zero;

                // Branchless single-pass bucket + reciprocal selection across `1..max_used`.
                // Avoids unpredictable per-round branch mispredictions on 16-lane masks.
                for k in 1..max_used {
                    // SAFETY: `k < max_used <= BUCKETS` and arrays are 64-byte aligned.
                    unsafe {
                        let s_k = _mm512_load_si512(models.start[k].as_ptr().cast());
                        let ge_m: u16 = _mm512_cmpge_epu32_mask(slot, s_k);
                        packed =
                            _mm512_mask_load_epi32(packed, ge_m, models.packed[k].as_ptr().cast());
                        r = _mm512_mask_load_epi32(r, ge_m, models.recip[k].as_ptr().cast());
                        b = _mm512_mask_add_epi32(b, ge_m, b, one);
                    }
                }

                let f = _mm512_and_si512(packed, mask_ffff);
                let zero_b_m: u16 = _mm512_cmpeq_epi32_mask(b, zero);
                let offset = _mm512_sub_epi32(slot, _mm512_srli_epi32(packed, 16));

                // Exact 64-bit unsigned multiply high 32 bits for even and odd lanes.
                let mul_even = _mm512_srli_epi64(_mm512_mul_epu32(offset, r), 32);
                let mul_odd = _mm512_mul_epu32(
                    _mm512_srli_epi64(offset, 32),
                    _mm512_srli_epi64(r, 32),
                );
                let mut q = _mm512_mask_blend_epi32(0xAAAA, mul_even, mul_odd);
                let f_one_m: u16 = _mm512_cmpeq_epi32_mask(f, one);
                q = _mm512_mask_add_epi32(q, f_one_m, q, offset);

                let f_eff = _mm512_mask_sub_epi32(f, zero_b_m, f, one);
                q = _mm512_maskz_mov_epi32(!zero_b_m, q);
                let rem = _mm512_mask_sub_epi32(
                    _mm512_sub_epi32(offset, _mm512_mullo_epi32(q, f_eff)),
                    zero_b_m,
                    offset,
                    one,
                );
                let sym = _mm512_maskz_add_epi32(
                    !zero_b_m,
                    q,
                    _mm512_sllv_epi32(one, _mm512_sub_epi32(b, one)),
                );
                let new_x =
                    _mm512_add_epi32(_mm512_mullo_epi32(_mm512_srli_epi32(x, 16), f_eff), rem);
                x = _mm512_mask_mov_epi32(x, decode_m, new_x);
                out = _mm512_mask_mov_epi32(out, decode_m, sym);
            }

            if end_m != 0 {
                let end_x = _mm512_mask_mov_epi32(old_x, reset_m, zero);
                x = _mm512_mask_mov_epi32(x, end_m, end_x);
                phase = _mm512_mask_mov_epi32(phase, end_m, zero);
                need_m = (need_m & !end_m) | (end_m & !has_latch_m);
            }
            has_out_m = (has_out_m & !stepping_m) | decode_m;

            // === RARE HEADER PHASE ===
            if headers_m != 0 {
                #[repr(align(64))]
                struct Spill([u32; 16]);
                let mut sp_phase = Spill([0; 16]);
                let mut sp_left = Spill([0; 16]);
                let mut sp_latch = Spill([0; 16]);
                // SAFETY: `Spill` is 64-byte aligned and holds 16 `u32` elements.
                unsafe {
                    _mm512_store_si512(sp_phase.0.as_mut_ptr().cast(), phase);
                    _mm512_store_si512(sp_left.0.as_mut_ptr().cast(), left);
                    _mm512_store_si512(sp_latch.0.as_mut_ptr().cast(), latch);
                }

                let mut hm = headers_m;
                let mut model_changed = false;
                while hm != 0 {
                    let g = hm.trailing_zeros() as usize;
                    hm &= hm - 1;
                    let bit = 1u16 << g;
                    let b = sp_latch.0[g] as u8;
                    has_latch_m &= !bit;
                    need_m |= bit;
                    match sp_phase.0[g] {
                        0 => {
                            let group = widths[g] - (b >> 6);
                            let m = group * 16 + (b & 15);
                            model_id[g] = m;
                            models.set(t, g, m);
                            model_changed = true;
                            if b & 0x10 != 0 {
                                reset_m |= bit;
                            } else {
                                reset_m &= !bit;
                            }
                            if b & 0x20 != 0 {
                                long_m |= bit;
                            } else {
                                long_m &= !bit;
                            }
                            sp_left.0[g] = 0;
                            sp_phase.0[g] = 1;
                        }
                        1 if (long_m & bit) != 0 => {
                            sp_left.0[g] = u32::from(b);
                            sp_phase.0[g] = 2;
                        }
                        1 => {
                            sp_left.0[g] = u32::from(b) + 1;
                            sp_phase.0[g] = 3;
                        }
                        _ => {
                            sp_left.0[g] = (u32::from(b) << 8 | sp_left.0[g]) + 257;
                            sp_phase.0[g] = 3;
                        }
                    }
                }
                if model_changed {
                    let mut mx = 2usize;
                    for g in 0..n {
                        mx = mx.max(usize::from(model_id[g]) / 16 + 2);
                    }
                    max_used = mx;
                }
                // SAFETY: `Spill` is 64-byte aligned and holds 16 `u32` elements.
                unsafe {
                    phase = _mm512_load_si512(sp_phase.0.as_ptr().cast());
                    left = _mm512_load_si512(sp_left.0.as_ptr().cast());
                }
            }

            // === SCHEDULE ===
            let avail = src_len.saturating_sub(next) as u32;
            let waiting_m: u16 = has_out_m & done_m;
            let wants_m: u16 = active_m & need_m & !waiting_m;
            let cap = avail.min(ROUND_BYTES as u32);
            let take_m: u16 = first_k_bits(wants_m, cap);

            let taken = take_m.count_ones();
            if take_m != 0 {
                let bytes8 = if next + 8 <= src_len {
                    // SAFETY: `next + 8 <= src_len`.
                    unsafe { _mm_loadl_epi64(src_ptr.add(next).cast()) }
                } else {
                    let mut rest = [0u8; 8];
                    let rem = src_len - next;
                    // SAFETY: `next + rem == src_len` and `rest` holds 8 bytes.
                    unsafe {
                        std::ptr::copy_nonoverlapping(src_ptr.add(next), rest.as_mut_ptr(), rem);
                        _mm_loadl_epi64(rest.as_ptr().cast())
                    }
                };
                let bytes_u32 = _mm512_cvtepu8_epi32(bytes8);
                latch = _mm512_mask_expand_epi32(latch, take_m, bytes_u32);
                has_latch_m |= take_m;
                next += taken as usize;
            }

            // Stalled: waiting for current pos, OR needed a byte after 8 were already taken.
            stalled_m = if avail >= ROUND_BYTES as u32 {
                waiting_m | (wants_m & !take_m)
            } else {
                waiting_m
            };

            let delivers_m: u16 = has_out_m & !stalled_m;
            has_out_m &= !delivers_m;
            let mut moved = delivers_m != 0;
            if moved {
                rec = _mm512_mask_mov_epi32(rec, delivers_m, out);
                done_m |= delivers_m;
            }

            if done_m == active_m {
                let packed_bytes = _mm512_cvtepi32_epi8(rec);
                if per == 1 {
                    // n == 12: store 8 bytes + 4 bytes.
                    // SAFETY: `at + 12 <= blocks * 12 == records.len()`.
                    unsafe {
                        let dst_p = rec_ptr.add(at);
                        _mm_storel_epi64(dst_p.cast(), packed_bytes);
                        (dst_p.add(8) as *mut u32)
                            .write_unaligned(_mm_extract_epi32(packed_bytes, 2) as u32);
                    }
                    at += 12;
                } else if (pos & 1) == 0 {
                    rec0 = packed_bytes;
                } else {
                    let lo = _mm_unpacklo_epi8(rec0, packed_bytes);
                    let hi = _mm_unpackhi_epi8(rec0, packed_bytes);
                    // SAFETY: `at + n * 2 <= blocks * n * 2 == records.len()`.
                    unsafe {
                        let dst_p = rec_ptr.add(at);
                        _mm_storeu_si128(dst_p.cast(), lo);
                        if n == 16 {
                            _mm_storeu_si128(dst_p.add(16).cast(), hi);
                            at += 32;
                        } else {
                            _mm_storel_epi64(dst_p.add(16).cast(), hi);
                            at += 24;
                        }
                    }
                }
                pos += 1;
                done_m = 0;
                moved = true;
            }

            idle = if taken > 0 || moved { 0 } else { idle + 1 };
            if idle > 3 {
                return Err(Error("the stream ends early or is corrupt"));
            }
        }
        Ok(())
    }

    /// Reads an already-initialized slot from a `[MaybeUninit<T>; HISTORY]` ring.
    ///
    /// # Safety
    /// For `r` in `1..=i`, slot `(i - r) & 255` was initialized at iteration `i - r`.
    #[inline(always)]
    unsafe fn pick_early<'a, T>(
        i: usize,
        r: usize,
        history: &'a [MaybeUninit<T>; HISTORY],
        dictionary: &'a [T],
        zero: &'a T,
    ) -> &'a T {
        if r == 0 {
            zero
        } else if r <= i {
            // SAFETY: slot `(i - r) & 255` was written at iteration `i - r < i`.
            unsafe { history.get_unchecked((i - r) & 255).assume_init_ref() }
        } else {
            // SAFETY: `r <= 255` and `r > i`, so `r - i - 1 < 255 == dictionary.len()`.
            unsafe { dictionary.get_unchecked(r - i - 1) }
        }
    }

    /// Steady-state `pick` once `i >= 255` (all `r` in `1..=255` hit `history`).
    ///
    /// # Safety
    /// `i >= 255` so all 256 slots of `history` are initialized.
    #[inline(always)]
    unsafe fn pick_steady<'a, T>(
        i: usize,
        r: usize,
        history: &'a [MaybeUninit<T>; HISTORY],
        zero: &'a T,
    ) -> &'a T {
        if r == 0 {
            zero
        } else {
            // SAFETY: all 256 slots are initialized for `i >= 255`.
            unsafe { history.get_unchecked((i - r) & 255).assume_init_ref() }
        }
    }

    #[inline(always)]
    fn zz_add_fast(v: u8, bits: u32, r: u8) -> u8 {
        let mask = ((1u16 << bits) - 1) as u8;
        zz(v, bits).wrapping_add(r) & mask
    }

    const BC1_EP: [u32; 6] = [5, 6, 5, 5, 6, 5];
    const BC3_EP: [(usize, u32); 8] = [
        (14, 5),
        (16, 6),
        (18, 5),
        (15, 5),
        (17, 6),
        (19, 5),
        (4, 8),
        (5, 8),
    ];

    /// Const-specialized plain block packer with stack `MaybeUninit` history
    /// and dictionary-free steady-state loop (`i >= 255`).
    #[target_feature(enable = "avx2,sse4.1,ssse3")]
    unsafe fn plain_fast<const BC: u8>(
        t: &Tables,
        records: &[u8],
        stride: usize,
        dst: &mut [u8],
        block_bytes: usize,
    ) {
        let dictionary: &[Plain] = match BC {
            1 => &t.bc1,
            3 => &t.bc3,
            4 => &t.bc4,
            _ => &t.bc5,
        };
        let paired = matches!(BC, 3 | 5);
        let blocks = dst.len() / block_bytes;
        let mut history: [MaybeUninit<Plain>; HISTORY] = [const { MaybeUninit::uninit() }; HISTORY];
        let zero = Plain::default();

        let early_end = blocks.min(255);
        // SAFETY: `records.len() == blocks * stride` and `dst.len() == blocks * block_bytes`.
        unsafe {
            for i in 0..early_end {
                let s = records.get_unchecked(i * stride..(i + 1) * stride);
                let out = dst.as_mut_ptr().add(i * block_bytes);
                let (ep_ref, ix_ref) = references_fast(s, paired);
                let r = pick_early(i, ep_ref, &history, dictionary, &zero);
                let rx = pick_early(i, ix_ref, &history, dictionary, &zero);
                let v = decode_plain_block::<BC>(t, s, r, rx, out);
                history.get_unchecked_mut(i & 255).write(v);
            }
            for i in early_end..blocks {
                let s = records.get_unchecked(i * stride..(i + 1) * stride);
                let out = dst.as_mut_ptr().add(i * block_bytes);
                let (ep_ref, ix_ref) = references_fast(s, paired);
                let r = pick_steady(i, ep_ref, &history, &zero);
                let rx = pick_steady(i, ix_ref, &history, &zero);
                let v = decode_plain_block::<BC>(t, s, r, rx, out);
                history.get_unchecked_mut(i & 255).write(v);
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,sse4.1,ssse3")]
    unsafe fn decode_plain_block<const BC: u8>(
        t: &Tables,
        s: &[u8],
        r: &Plain,
        rx: &Plain,
        block: *mut u8,
    ) -> Plain {
        let mut v = Plain::default();
        // SAFETY: `s` has length `stride` (`12` for BC1/BC4, `24` for BC3/BC5), `block` has `8`/`16` bytes.
        unsafe {
            match BC {
                1 => {
                    for k in 0..6 {
                        v.ep[k] = zz_add_fast(*s.get_unchecked(2 + k), BC1_EP[k], r.ep[k]);
                    }
                    super::x86::quads(&t.rank1, s.as_ptr().add(8), rx.ix.as_ptr(), v.ix.as_mut_ptr());
                    super::x86::pack_color(&v.ep, v.ix.as_ptr(), block);
                }
                3 => {
                    for (k, &(at, bits)) in BC3_EP.iter().enumerate() {
                        v.ep[k] = zz_add_fast(*s.get_unchecked(at), bits, r.ep[k]);
                    }
                    super::x86::pairs(&t.rank3a, s.as_ptr().add(6), rx.ix.as_ptr(), v.ix.as_mut_ptr());
                    super::x86::quads(
                        &t.rank3c,
                        s.as_ptr().add(20),
                        rx.ix.as_ptr().add(16),
                        v.ix.as_mut_ptr().add(16),
                    );
                    super::x86::pack_alpha(v.ep[6] ^ 0x80, v.ep[7] ^ 0x80, v.ix.as_ptr(), block);
                    super::x86::pack_color(&v.ep, v.ix.as_ptr().add(16), block.add(8));
                }
                4 => {
                    v.ep[0] = zz_add_fast(*s.get_unchecked(2), 8, r.ep[0]);
                    v.ep[1] = zz_add_fast(*s.get_unchecked(3), 8, r.ep[1]);
                    super::x86::pairs(&t.rank4, s.as_ptr().add(4), rx.ix.as_ptr(), v.ix.as_mut_ptr());
                    super::x86::pack_alpha(v.ep[0] ^ 0x80, v.ep[1] ^ 0x80, v.ix.as_ptr(), block);
                }
                _ => {
                    for k in 0..4 {
                        v.ep[k] = zz_add_fast(*s.get_unchecked(4 + k), 8, r.ep[k]);
                    }
                    super::x86::pairs(&t.rank5, s.as_ptr().add(8), rx.ix.as_ptr(), v.ix.as_mut_ptr());
                    super::x86::pairs(
                        &t.rank5,
                        s.as_ptr().add(16),
                        rx.ix.as_ptr().add(16),
                        v.ix.as_mut_ptr().add(16),
                    );
                    super::x86::pack_alpha(v.ep[0] ^ 0x80, v.ep[1] ^ 0x80, v.ix.as_ptr(), block);
                    super::x86::pack_alpha(
                        v.ep[2] ^ 0x80,
                        v.ep[3] ^ 0x80,
                        v.ix.as_ptr().add(16),
                        block.add(8),
                    );
                }
            }
        }
        v
    }

    #[target_feature(enable = "avx2,sse4.1,ssse3")]
    unsafe fn bc7_fast(t: &Tables, records: &[u8], dst: &mut [u8]) -> Result<(), Error> {
        let blocks = dst.len() / 16;
        let mut history: [MaybeUninit<(Bc7Ep, Bc7Ix)>; HISTORY] =
            [const { MaybeUninit::uninit() }; HISTORY];
        let zero = (Bc7Ep::default(), Bc7Ix::default());
        let early_end = blocks.min(255);

        // SAFETY: `records.len() == blocks * 32`, `dst.len() == blocks * 16`.
        unsafe {
            for i in 0..early_end {
                let s = records.get_unchecked(i * 32..(i + 1) * 32);
                let block = dst.get_unchecked_mut(i * 16..(i + 1) * 16);
                let (ep_ref, ix_ref) = references_fast(s, true);
                let r = &pick_early(i, ep_ref, &history, &t.bc7, &zero).0;
                let rx = &pick_early(i, ix_ref, &history, &t.bc7, &zero).1;
                let (ep, ix) = decode_bc7_block(t, s, r, rx, block)?;
                history.get_unchecked_mut(i & 255).write((ep, ix));
            }
            for i in early_end..blocks {
                let s = records.get_unchecked(i * 32..(i + 1) * 32);
                let block = dst.get_unchecked_mut(i * 16..(i + 1) * 16);
                let (ep_ref, ix_ref) = references_fast(s, true);
                let r = &pick_steady(i, ep_ref, &history, &zero).0;
                let rx = &pick_steady(i, ix_ref, &history, &zero).1;
                let (ep, ix) = decode_bc7_block(t, s, r, rx, block)?;
                history.get_unchecked_mut(i & 255).write((ep, ix));
            }
        }
        Ok(())
    }

    #[inline]
    #[target_feature(enable = "avx2,sse4.1,ssse3")]
    unsafe fn decode_bc7_block(
        t: &Tables,
        s: &[u8],
        r: &Bc7Ep,
        rx: &Bc7Ix,
        block: &mut [u8],
    ) -> Result<(Bc7Ep, Bc7Ix), Error> {
        // SAFETY: `s.len() == 32`, `code < 512`.
        unsafe {
            let code = usize::from(*s.get_unchecked(31) & 15) << 5
                | usize::from(*s.get_unchecked(30) & 31);
            let ctrl = *t.ctrl7.get_unchecked(code);
            if ctrl == 0 {
                return Err(Error("unused BC7 control code"));
            }
            let mode = usize::from(ctrl & 7);
            let subsets = usize::from((ctrl & 0xff) >> 6);
            let prec = bc7_precision(ctrl);
            let three = subsets == 3;
            let (or0, if3) = (
                |v: u8| if three { 0 } else { v },
                |v: u8| if three { v } else { 0 },
            );
            let stored = [
                [
                    *s.get_unchecked(4),
                    *s.get_unchecked(5),
                    *s.get_unchecked(6),
                    *s.get_unchecked(7),
                    *s.get_unchecked(8),
                    *s.get_unchecked(9),
                    or0(*s.get_unchecked(10)),
                    or0(*s.get_unchecked(11)),
                ],
                [
                    *s.get_unchecked(12),
                    *s.get_unchecked(13),
                    *s.get_unchecked(14),
                    *s.get_unchecked(15),
                    *s.get_unchecked(16),
                    *s.get_unchecked(17),
                    or0(*s.get_unchecked(18)),
                    or0(*s.get_unchecked(19)),
                ],
                [
                    *s.get_unchecked(20),
                    *s.get_unchecked(21),
                    if3(*s.get_unchecked(10)),
                    if3(*s.get_unchecked(11)),
                    if3(*s.get_unchecked(18)),
                    if3(*s.get_unchecked(19)),
                    0,
                    0,
                ],
            ];
            let mut ep = Bc7Ep {
                ctrl,
                ..Default::default()
            };
            let common = subsets.min(usize::from((r.ctrl & 0xff) >> 6));
            let chans = if prec[3] > 0 { 8 } else { 6 };
            for c in 0..chans {
                let p = prec[c / 2];
                if p == 0 {
                    continue;
                }
                let shift = 16 - p;
                let mask = 0xffffu16 << shift;
                for row in 0..subsets {
                    let v = stored[row][c];
                    let residual =
                        (u16::from(v >> 1) ^ (v & 1).wrapping_neg() as i8 as u16) << shift;
                    let base = r.rows[if row < common { row } else { 0 }][c] & mask;
                    ep.rows[row][c] = base.wrapping_add(residual);
                }
            }
            let bits = BC7_INDEX[mode];
            let mut ix = Bc7Ix {
                bits,
                ..Default::default()
            };
            // Set 0: bytes 22..30 are already contiguous!
            if bits[0] != 0 {
                super::x86::index_residuals(
                    s.as_ptr().add(22),
                    bits[0],
                    rx.ix[0].as_ptr(),
                    rx.bits[0],
                    ix.ix[0].as_mut_ptr(),
                );
            }
            // Set 1 (modes 4 and 5 only): bytes [12..18, 20..22].
            if bits[1] != 0 {
                let bytes = [
                    *s.get_unchecked(12),
                    *s.get_unchecked(13),
                    *s.get_unchecked(14),
                    *s.get_unchecked(15),
                    *s.get_unchecked(16),
                    *s.get_unchecked(17),
                    *s.get_unchecked(20),
                    *s.get_unchecked(21),
                ];
                super::x86::index_residuals(
                    bytes.as_ptr(),
                    bits[1],
                    rx.ix[1].as_ptr(),
                    rx.bits[1],
                    ix.ix[1].as_mut_ptr(),
                );
            }
            super::x86::pack_bc7(&ep, &ix, t.bc7_pack.get_unchecked(code), block);
            Ok((ep, ix))
        }
    }

    #[inline(always)]
    fn wide_fast(a: u8, b: u8) -> u16 {
        let mut x = u32::from(a) | u32::from(b) << 16;
        x = (x | x << 4) & 0x0f0f_0f0f;
        x = (x | x << 2) & 0x3333_3333;
        x = (x | x << 1) & 0x5555_5555;
        (x | x >> 15) as u16
    }

    #[target_feature(enable = "avx2,sse4.1,ssse3")]
    unsafe fn bc6_fast(t: &Tables, records: &[u8], dst: &mut [u8]) -> Result<(), Error> {
        let blocks = dst.len() / 16;
        let mut history: [MaybeUninit<(Bc6Ep, Bc6Ix)>; HISTORY] =
            [const { MaybeUninit::uninit() }; HISTORY];
        let zero = (
            Bc6Ep::default(),
            Bc6Ix {
                mode: 11,
                ..Default::default()
            },
        );
        let early_end = blocks.min(255);

        // SAFETY: `records.len() == blocks * 32`, `dst.len() == blocks * 16`.
        unsafe {
            for i in 0..early_end {
                let s = records.get_unchecked(i * 32..(i + 1) * 32);
                let block = dst.get_unchecked_mut(i * 16..(i + 1) * 16);
                let (ep_ref, ix_ref) = references_fast(s, true);
                let r = &pick_early(i, ep_ref, &history, &t.bc6, &zero).0;
                let rx = &pick_early(i, ix_ref, &history, &t.bc6, &zero).1;
                let (ep, ix) = decode_bc6_block(t, s, r, rx, block)?;
                history.get_unchecked_mut(i & 255).write((ep, ix));
            }
            for i in early_end..blocks {
                let s = records.get_unchecked(i * 32..(i + 1) * 32);
                let block = dst.get_unchecked_mut(i * 16..(i + 1) * 16);
                let (ep_ref, ix_ref) = references_fast(s, true);
                let r = &pick_steady(i, ep_ref, &history, &zero).0;
                let rx = &pick_steady(i, ix_ref, &history, &zero).1;
                let (ep, ix) = decode_bc6_block(t, s, r, rx, block)?;
                history.get_unchecked_mut(i & 255).write((ep, ix));
            }
        }
        Ok(())
    }

    #[inline]
    #[target_feature(enable = "avx2,sse4.1,ssse3")]
    unsafe fn decode_bc6_block(
        t: &Tables,
        s: &[u8],
        r: &Bc6Ep,
        rx: &Bc6Ix,
        block: &mut [u8],
    ) -> Result<(Bc6Ep, Bc6Ix), Error> {
        let z = |v: u16| (v >> 1) ^ (v & 1).wrapping_neg();
        // SAFETY: `s.len() == 32`.
        unsafe {
            let mode = s.get_unchecked(30).wrapping_add(1);
            if !(1..=14).contains(&mode) {
                return Err(Error("BC6H mode out of range"));
            }
            let two = mode < 11;
            let shift = BC6_BITS[usize::from(mode)].map(|b| 16 - u32::from(b));
            let e0 = [
                wide_fast(*s.get_unchecked(4), *s.get_unchecked(5)),
                wide_fast(*s.get_unchecked(6), *s.get_unchecked(7)),
                wide_fast(*s.get_unchecked(8), *s.get_unchecked(9)),
            ]
            .map(z);
            let e1 = [
                wide_fast(*s.get_unchecked(10), *s.get_unchecked(11)),
                wide_fast(*s.get_unchecked(12), *s.get_unchecked(13)),
                wide_fast(*s.get_unchecked(14), *s.get_unchecked(15)),
            ]
            .map(z);
            let (e2, e3) = if two {
                (
                    [
                        *s.get_unchecked(16),
                        *s.get_unchecked(18),
                        *s.get_unchecked(20),
                    ]
                    .map(|v| z(v.into())),
                    [
                        *s.get_unchecked(17),
                        *s.get_unchecked(19),
                        *s.get_unchecked(21),
                    ]
                    .map(|v| z(v.into())),
                )
            } else {
                (e0, e1)
            };
            let mut ep = Bc6Ep::default();
            let mask = |sh: u32| 0xffffu16 << sh;
            for ((e, &rv), res) in ep.e[0].iter_mut().zip(&r.e[0]).zip(e0) {
                *e = rv.wrapping_add(res << shift[0]) & mask(shift[0]);
            }
            for (k, res) in [e1, e2, e3]
                .iter()
                .enumerate()
                .take(if two { 3 } else { 1 })
            {
                for c in 0..3 {
                    ep.e[k + 1][c] =
                        r.e[k + 1][c].wrapping_add(res[c] << shift[1 + c]) & mask(shift[1 + c]);
                }
            }
            if !two {
                for c in 0..3 {
                    ep.e[2][c] = (ep.e[0][c] >> shift[0]) << shift[1];
                }
                ep.e[3] = ep.e[1];
            }
            let bits = bc6_index_bits(mode);
            let mut ix = Bc6Ix {
                mode,
                ..Default::default()
            };
            super::x86::index_residuals(
                s.as_ptr().add(22),
                bits,
                rx.ix.as_ptr(),
                bc6_index_bits(rx.mode),
                ix.ix.as_mut_ptr(),
            );
            let part = *s.get_unchecked(31) & 31;
            super::x86::pack_bc6(
                &ep,
                &ix,
                part,
                two,
                if two { ANCHOR2[usize::from(part)] } else { 0 },
                t.bc6_pack.get_unchecked(usize::from(mode)),
                block,
            );
            Ok((ep, ix))
        }
    }

    /// Dispatches to the specialized fast block packer.
    ///
    /// # Safety
    /// Caller guarantees AVX2, SSE4.1, SSSE3.
    pub(super) unsafe fn blocks_fast(
        bc: u8,
        records: &[u8],
        stride: usize,
        dst: &mut [u8],
        block: usize,
        t: &Tables,
    ) -> Result<(), Error> {
        // SAFETY: CPU features checked by caller.
        unsafe {
            match bc {
                1 => {
                    plain_fast::<1>(t, records, stride, dst, block);
                    Ok(())
                }
                3 => {
                    plain_fast::<3>(t, records, stride, dst, block);
                    Ok(())
                }
                4 => {
                    plain_fast::<4>(t, records, stride, dst, block);
                    Ok(())
                }
                5 => {
                    plain_fast::<5>(t, records, stride, dst, block);
                    Ok(())
                }
                6 => bc6_fast(t, records, dst),
                _ => bc7_fast(t, records, dst),
            }
        }
    }
}
