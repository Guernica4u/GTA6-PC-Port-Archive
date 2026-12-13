//! The lanes stepped 16 at a time with AVX-512 (`avx512f`, `avx512bw`, `avx512vl`):
//! all 16 lanes fit in a single `__m512i` register and every lane bitmask is a
//! native `__mmask16`, eliminating the 2x register split, `mask()`/`bits()`
//! conversions, `vpblendvb` chains, and floating-point divisions of the AVX2 path.

use super::{Error, LOW, Lanes, RECORD_SLACK, ROUND_BYTES, STUCK, Tables};

/// Whether this processor runs [`run`] (`VICTORY_BCPACK_AVX512=0`: off).
pub(super) fn usable() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var_os("VICTORY_BCPACK_AVX512").is_none_or(|v| v != "0")
                && std::arch::is_x86_feature_detected!("avx512f")
                && std::arch::is_x86_feature_detected!("avx512bw")
                && std::arch::is_x86_feature_detected!("avx512vl")
                && std::arch::is_x86_feature_detected!("popcnt")
        })
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub(super) unsafe fn run(_: &mut Lanes, _: &Tables, _: &mut [u8], _: usize) -> Result<(), Error> {
    unreachable!("no AVX-512 path here")
}

#[cfg(all(test, not(target_arch = "x86_64")))]
pub(super) unsafe fn rans_all(_: &Tables, _: u8, _: &[u32]) -> Vec<(u32, u32)> {
    unreachable!("no AVX-512 path here")
}

#[cfg(all(test, target_arch = "x86_64"))]
pub(super) use x86::rans_all;
#[cfg(target_arch = "x86_64")]
pub(super) use x86::run;

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::*;
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx512f")]
    #[inline]
    fn load(a: &[u32; 16]) -> __m512i {
        // SAFETY: 16 u32 in bounds; unaligned load.
        unsafe { _mm512_loadu_si512(a.as_ptr().cast()) }
    }

    #[target_feature(enable = "avx512f")]
    #[inline]
    fn store(a: &mut [u32; 16], v: __m512i) {
        // SAFETY: as above.
        unsafe { _mm512_storeu_si512(a.as_mut_ptr().cast(), v) }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn load16(a: &[u16; 16]) -> __m256i {
        // SAFETY: 16 u16 in bounds; unaligned load.
        unsafe { _mm256_loadu_si256(a.as_ptr().cast()) }
    }

    /// Per 8 lane bits, each set lane's rank among them, 0x80 for the others.
    static RANKS: [[u8; 8]; 256] = {
        let mut t = [[0x80; 8]; 256];
        let mut m = 0;
        while m < 256 {
            let (mut j, mut rank) = (0, 0);
            while j < 8 {
                if m >> j & 1 != 0 {
                    t[m][j] = rank;
                    rank += 1;
                }
                j += 1;
            }
            m += 1;
        }
        t
    };

    /// Per count k (0-8) and 8 bits, the lowest k of the bits.
    static LOWEST: [[u8; 256]; 9] = {
        let mut t = [[0; 256]; 9];
        let mut k = 0;
        while k <= 8 {
            let mut m = 0;
            while m < 256 {
                let (mut j, mut kept, mut v) = (0, 0, 0);
                while j < 8 {
                    if m >> j & 1 != 0 && kept < k {
                        v |= 1 << j;
                        kept += 1;
                    }
                    j += 1;
                }
                t[k][m] = v as u8;
                m += 1;
            }
            k += 1;
        }
        t
    };

    /// The lowest `k` (at most 8) of 16 lane bits.
    #[inline(always)]
    fn lowest(bits: u16, k: u32) -> u16 {
        let lo = (bits & 0xff) as u32;
        let c = lo.count_ones();
        let in_lo = u16::from(LOWEST[k as usize][lo as usize]);
        let both = (lo as u16)
            | u16::from(LOWEST[k.saturating_sub(c) as usize][(bits >> 8) as usize]) << 8;
        if c >= k { in_lo } else { both }
    }

    /// One rANS decode per lane across all 16 lanes in a single `__m512i`.
    #[target_feature(enable = "avx512f,avx512bw,avx512vl")]
    #[inline]
    fn rans(
        bounds: &[[u16; 16]; 8],
        freqs: &[[u16; 16]; 9],
        inv_freqs: &[[f32; 16]; 9],
        x: __m512i,
    ) -> (__m512i, __m512i) {
        let one = _mm512_set1_epi32(1);
        let one16 = _mm256_set1_epi16(1);
        let flip = _mm256_set1_epi16(i16::MIN);
        let slot = _mm512_and_si512(x, _mm512_set1_epi32(0xffff));
        let slot16 = _mm256_xor_si256(_mm512_cvtepi32_epi16(slot), flip);

        let mut freq = load16(&freqs[0]);
        let mut bound = flip;
        let mut count = _mm256_setzero_si256();
        // SAFETY: 16 f32 in bounds; unaligned load.
        let mut inv = unsafe { _mm512_loadu_ps(inv_freqs[0].as_ptr()) };

        for b in 0..8 {
            let s = load16(&bounds[b]);
            let m = _mm256_cmpgt_epi16_mask(slot16, s);
            freq = _mm256_mask_mov_epi16(freq, m, load16(&freqs[b + 1]));
            bound = _mm256_mask_mov_epi16(bound, m, s);
            count = _mm256_mask_add_epi16(count, m, count, one16);
            // SAFETY: 16 f32 in bounds; unaligned load.
            inv = _mm512_mask_mov_ps(inv, m, unsafe { _mm512_loadu_ps(inv_freqs[b + 1].as_ptr()) });
        }

        let start = _mm512_cvtepu16_epi32(_mm256_add_epi16(_mm256_xor_si256(bound, flip), one16));
        let freq32 = _mm512_cvtepu16_epi32(freq);
        let bucket = _mm512_cvtepu16_epi32(count);
        let offset = _mm512_sub_epi32(slot, start);
        // Bucket 0 stores inv = 0.0f32 so q is automatically 0 without a mask.
        let q = _mm512_cvttps_epi32(_mm512_mul_ps(_mm512_cvtepi32_ps(offset), inv));
        let sym = _mm512_add_epi32(_mm512_srli_epi32::<1>(_mm512_sllv_epi32(one, bucket)), q);
        let rem = _mm512_sub_epi32(offset, _mm512_mullo_epi32(q, freq32));
        let next = _mm512_add_epi32(_mm512_mullo_epi32(_mm512_srli_epi32::<16>(x), freq32), rem);
        (sym, next)
    }

    #[cfg(test)]
    #[target_feature(enable = "avx512f,avx512bw,avx512vl")]
    pub(in crate::bcpack) unsafe fn rans_all(t: &Tables, model: u8, x: &[u32]) -> Vec<(u32, u32)> {
        let mut l = Lanes::new(&[3; 16], 1, &[], true);
        for j in 0..16 {
            l.width[j] = model / 16;
            l.latch[j] = u32::from(model & 15);
            l.latched |= 1 << j;
            l.header(t, j);
            assert_eq!(l.model[j], model);
        }
        let mut decoded = Vec::with_capacity(x.len());
        for x in x.chunks_exact(16) {
            let (sym, next) = rans(&l.bounds, &l.freqs, &l.inv_freqs, load(x.try_into().unwrap()));
            let (mut a, mut b) = ([0; 16], [0; 16]);
            store(&mut a, sym);
            store(&mut b, next);
            decoded.extend(a.into_iter().zip(b));
        }
        decoded
    }

    /// Rounds of the schedule until `count` more records are done (see
    /// [`Lanes::run`]); all 16 lanes stay in single `__m512i` registers.
    ///
    /// # Safety
    /// The processor has AVX-512F, AVX-512BW, AVX-512VL and POPCNT ([`usable`]).
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,popcnt")]
    pub(in crate::bcpack) unsafe fn run(
        l: &mut Lanes,
        t: &Tables,
        records: &mut [u8],
        count: usize,
    ) -> Result<(), Error> {
        let (n, per, live) = (l.n, l.per, l.live as u16);
        let stride = n * per;
        let positions = count * per;
        assert!(records.len() >= count * stride + RECORD_SLACK);
        let src = l.src;
        let zero = _mm512_setzero_si512();
        let one = _mm512_set1_epi32(1);
        let low = _mm512_set1_epi32(LOW as i32);
        let (mut x, mut left, mut latch, mut out, mut symbols) = (
            load(&l.x),
            load(&l.left),
            load(&l.latch),
            load(&l.out),
            load(&l.symbols),
        );
        let (mut latched, mut holding, mut need, mut stalled, mut payload, mut done) = (
            l.latched as u16,
            l.holding as u16,
            l.need as u16,
            l.stalled as u16,
            l.payload as u16,
            l.done as u16,
        );
        let (mut next, mut idle) = (l.next, l.idle);
        macro_rules! scalar {
            ($body:block) => {{
                (l.latched, l.holding, l.need, l.stalled, l.payload, l.done) = (
                    u32::from(latched),
                    u32::from(holding),
                    u32::from(need),
                    u32::from(stalled),
                    u32::from(payload),
                    u32::from(done),
                );
                $body
                (latched, need, payload) = (l.latched as u16, l.need as u16, l.payload as u16);
            }};
        }
        let mut even = _mm_setzero_si128();
        let mut pos = 0;
        while pos < positions {
            let active = !stalled & live;
            let pl = active & payload;
            let headers = active & !payload & latched;
            if headers != 0 {
                store(&mut l.latch, latch);
                store(&mut l.left, left);
                scalar!({
                    let mut h = headers;
                    while h != 0 {
                        l.header(t, h.trailing_zeros() as usize);
                        h &= h - 1;
                    }
                });
                left = load(&l.left);
            }
            // Payload steps: take the latched byte while below 2^24 ...
            let x0 = x;
            let below = _mm512_cmpeq_epi32_mask(_mm512_srli_epi32::<24>(x), zero);
            let read = below & pl & latched;
            let x1 = _mm512_mask_or_epi32(x, read, _mm512_slli_epi32::<8>(x), latch);
            left = _mm512_mask_sub_epi32(left, read, left, one);
            latched &= !read;
            // ... and decode while above.
            let (sym, next_x) = rans(&l.bounds, &l.freqs, &l.inv_freqs, x1);
            let decoded = pl & _mm512_cmpgt_epu32_mask(x1, low);
            let drained = _mm512_cmpeq_epi32_mask(left, zero);
            x = _mm512_mask_mov_epi32(x1, decoded, next_x);
            out = _mm512_mask_mov_epi32(out, decoded, sym);
            holding |= decoded;
            need = (need & !pl) | (pl & !drained & !latched);
            let ends = pl & !decoded & drained;
            if ends != 0 {
                store(&mut l.x, x0);
                scalar!({
                    let mut e = ends;
                    while e != 0 {
                        l.end(e.trailing_zeros() as usize);
                        e &= e - 1;
                    }
                });
                x = _mm512_mask_mov_epi32(x, ends, load(&l.x));
            }
            // The round's bytes: lanes that ask, in order, 8 at most.
            let waiting = holding & done;
            let asking = need & !waiting & live;
            let fetch = lowest(asking, (src.len() - next).min(ROUND_BYTES) as u32);
            let taken = fetch.count_ones();
            let late: u16 = if taken as usize == ROUND_BYTES {
                let top = 15 - fetch.leading_zeros();
                if top >= 15 { 0 } else { !((2u16 << top) - 1) }
            } else {
                0
            };
            stalled = (need & late) | waiting;
            if fetch != 0 {
                let mut bytes = [0u8; 16];
                let ahead = &src[next..];
                let input = if ahead.len() >= 16 {
                    // SAFETY: 16 bytes in bounds.
                    unsafe { _mm_loadu_si128(ahead.as_ptr().cast()) }
                } else {
                    bytes[..ahead.len()].copy_from_slice(ahead);
                    // SAFETY: as above.
                    unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
                };
                let ranks_lo = u64::from_le_bytes(RANKS[(fetch & 0xff) as usize]);
                let ranks_hi = u64::from_le_bytes(RANKS[(fetch >> 8) as usize])
                    + 0x0101_0101_0101_0101 * u64::from((fetch & 0xff).count_ones());
                let spread =
                    _mm_shuffle_epi8(input, _mm_set_epi64x(ranks_hi as i64, ranks_lo as i64));
                let fresh = _mm512_cvtepu8_epi32(spread);
                latch = _mm512_mask_mov_epi32(latch, fetch, fresh);
                latched |= fetch;
                next += taken as usize;
            }
            let deliver = !stalled & holding & live;
            let mut moved = deliver != 0;
            if moved {
                symbols = _mm512_mask_mov_epi32(symbols, deliver, out);
                holding &= !deliver;
                done |= deliver;
            }
            if done == live {
                let row = _mm512_cvtepi32_epi8(symbols);
                let first = pos / per * stride;
                if per == 1 {
                    // SAFETY: 16 bytes from `first`, within the records and their slack.
                    unsafe { _mm_storeu_si128(records.as_mut_ptr().add(first).cast(), row) };
                } else if pos % 2 == 0 {
                    even = row;
                } else {
                    // SAFETY: 32 bytes from `first`, as above.
                    unsafe {
                        _mm_storeu_si128(
                            records.as_mut_ptr().add(first).cast(),
                            _mm_unpacklo_epi8(even, row),
                        );
                        _mm_storeu_si128(
                            records.as_mut_ptr().add(first + 16).cast(),
                            _mm_unpackhi_epi8(even, row),
                        );
                    }
                }
                pos += 1;
                done = 0;
                moved = true;
            }
            idle = if taken > 0 || moved { 0 } else { idle + 1 };
            if idle > 3 {
                return Err(STUCK);
            }
        }
        store(&mut l.x, x);
        store(&mut l.left, left);
        store(&mut l.latch, latch);
        store(&mut l.out, out);
        store(&mut l.symbols, symbols);
        (l.latched, l.holding, l.need, l.stalled, l.payload, l.done) = (
            u32::from(latched),
            u32::from(holding),
            u32::from(need),
            u32::from(stalled),
            u32::from(payload),
            u32::from(done),
        );
        (l.next, l.idle) = (next, idle);
        Ok(())
    }
}
