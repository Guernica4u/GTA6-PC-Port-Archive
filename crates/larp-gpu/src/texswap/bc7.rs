//! A small BC7 encoder for pictures we draw (`crate::texswap`): each 4×4
//! block is tried in mode 6 (one subset, RGBA endpoints of 7 bits and a
//! shared bit, indices of 4 bits) and mode 5 (colour and alpha apart:
//! colour endpoints of 7 bits with indices of 2 bits, alpha endpoints of 8
//! bits with their own indices of 2 bits), and the one with the smaller
//! error is kept. Mode 5 holds the edges of line art (an opaque black line
//! between a white face and the transparent outside: three colours no
//! single line of RGBA goes through); mode 6 the smooth faces.
//!
//! Pure Rust, no unsafe: input straight-alpha RGBA8, output the blocks row
//! by row (16 bytes each), as a BC7 texture's level is laid out.

/// Weights of the 4-bit and 2-bit indices (the format's tables).
const W4: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
const W2: [u32; 4] = [0, 21, 43, 64];

fn lerp(a: u32, b: u32, w: u32) -> u32 {
    ((64 - w) * a + w * b + 32) >> 6
}

/// Bits written from the lowest of the block up.
struct Bits {
    v: u128,
    at: u32,
}

impl Bits {
    fn put(&mut self, value: u32, n: u32) {
        debug_assert!(n == 32 || value < (1 << n));
        self.v |= u128::from(value) << self.at;
        self.at += n;
    }
}

/// The error of a pixel: colour weighted by its alpha (the colour of a
/// transparent pixel is never seen), alpha counted in full.
fn err(src: [u8; 4], got: [u32; 4]) -> u64 {
    let a = u64::from(src[3]);
    let mut e = 0u64;
    for c in 0..3 {
        let d = i64::from(src[c]) - got[c] as i64;
        e += (d * d) as u64 * (a + 8) / 263;
    }
    let d = i64::from(src[3]) - got[3] as i64;
    e + (d * d) as u64 * 2
}

/// Ends of the line through `pts` (weights `w`) along its main axis: the
/// projections' extremes. `dims` channels are used.
fn line_ends(pts: &[[f32; 4]; 16], w: &[f32; 16], dims: usize) -> ([f32; 4], [f32; 4]) {
    let total: f32 = w.iter().sum::<f32>().max(1e-6);
    let mut mean = [0f32; 4];
    for (p, &k) in pts.iter().zip(w) {
        for c in 0..dims {
            mean[c] += p[c] * k;
        }
    }
    for m in mean.iter_mut() {
        *m /= total;
    }
    let mut cov = [[0f32; 4]; 4];
    for (p, &k) in pts.iter().zip(w) {
        for i in 0..dims {
            for j in 0..dims {
                cov[i][j] += (p[i] - mean[i]) * (p[j] - mean[j]) * k;
            }
        }
    }
    let mut axis = [1f32, 1.0, 1.0, 1.0];
    for _ in 0..12 {
        let mut n = [0f32; 4];
        for i in 0..dims {
            for j in 0..dims {
                n[i] += cov[i][j] * axis[j];
            }
        }
        let len = n[..dims].iter().map(|v| v * v).sum::<f32>().sqrt();
        if len < 1e-6 {
            break;
        }
        for i in 0..dims {
            axis[i] = n[i] / len;
        }
    }
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for (p, &k) in pts.iter().zip(w) {
        if k <= 0.0 {
            continue;
        }
        let t: f32 = (0..dims).map(|c| (p[c] - mean[c]) * axis[c]).sum();
        lo = lo.min(t);
        hi = hi.max(t);
    }
    if lo > hi {
        lo = 0.0;
        hi = 0.0;
    }
    let mut a = [0f32; 4];
    let mut b = [0f32; 4];
    for c in 0..dims {
        a[c] = (mean[c] + axis[c] * lo).clamp(0.0, 255.0);
        b[c] = (mean[c] + axis[c] * hi).clamp(0.0, 255.0);
    }
    (a, b)
}

/// Mode 6: the block and its error.
fn mode6(px: &[[u8; 4]; 16]) -> ([u8; 16], u64) {
    // The colour of the transparent pixels is free: they take the block's
    // mean colour, so that the line goes through the colours seen.
    let mut pts = [[0f32; 4]; 16];
    let mut w = [1f32; 16];
    let (mut sum, mut n) = ([0f32; 3], 0f32);
    for p in px {
        if p[3] > 0 {
            for c in 0..3 {
                sum[c] += f32::from(p[c]);
            }
            n += 1.0;
        }
    }
    let mean = if n > 0.0 { [sum[0] / n, sum[1] / n, sum[2] / n] } else { [0.0; 3] };
    for (i, p) in px.iter().enumerate() {
        for c in 0..3 {
            pts[i][c] = if p[3] == 0 { mean[c] } else { f32::from(p[c]) };
        }
        pts[i][3] = f32::from(p[3]);
        w[i] = 1.0;
    }
    let (a, b) = line_ends(&pts, &w, 4);
    let mut best: Option<([u8; 16], u64)> = None;
    for pa in 0..2u32 {
        for pb in 0..2u32 {
            let q = |v: f32, p: u32| -> u32 { (((v - p as f32) / 2.0).round().clamp(0.0, 127.0)) as u32 };
            let ea: [u32; 4] = std::array::from_fn(|c| q(a[c], pa));
            let eb: [u32; 4] = std::array::from_fn(|c| q(b[c], pb));
            let va: [u32; 4] = std::array::from_fn(|c| ea[c] << 1 | pa);
            let vb: [u32; 4] = std::array::from_fn(|c| eb[c] << 1 | pb);
            let palette: [[u32; 4]; 16] = std::array::from_fn(|k| std::array::from_fn(|c| lerp(va[c], vb[c], W4[k])));
            let mut idx = [0u32; 16];
            let mut total = 0u64;
            for (i, p) in px.iter().enumerate() {
                let (k, e) = (0..16).map(|k| (k, err(*p, palette[k]))).min_by_key(|&(_, e)| e).unwrap_or((0, 0));
                idx[i] = k as u32;
                total += e;
            }
            if best.as_ref().is_some_and(|(_, e)| *e <= total) {
                continue;
            }
            // The first index's top bit is implied 0: swap the ends if not.
            let (mut ea, mut eb, mut pa2, mut pb2) = (ea, eb, pa, pb);
            if idx[0] >= 8 {
                std::mem::swap(&mut ea, &mut eb);
                std::mem::swap(&mut pa2, &mut pb2);
                for k in idx.iter_mut() {
                    *k = 15 - *k;
                }
            }
            let mut bits = Bits { v: 0, at: 0 };
            bits.put(1 << 6, 7);
            for c in 0..4 {
                bits.put(ea[c], 7);
                bits.put(eb[c], 7);
            }
            bits.put(pa2, 1);
            bits.put(pb2, 1);
            for (i, &k) in idx.iter().enumerate() {
                bits.put(k, if i == 0 { 3 } else { 4 });
            }
            best = Some((bits.v.to_le_bytes(), total));
        }
    }
    best.unwrap_or(([0; 16], u64::MAX))
}

/// Mode 5 (no rotation): the block and its error.
fn mode5(px: &[[u8; 4]; 16]) -> ([u8; 16], u64) {
    let mut pts = [[0f32; 4]; 16];
    let mut w = [0f32; 16];
    for (i, p) in px.iter().enumerate() {
        for c in 0..3 {
            pts[i][c] = f32::from(p[c]);
        }
        w[i] = f32::from(p[3]) / 255.0;
    }
    if w.iter().all(|&k| k <= 0.0) {
        w = [1.0; 16];
    }
    let (a, b) = line_ends(&pts, &w, 3);
    let ea: [u32; 3] = std::array::from_fn(|c| (a[c] / 255.0 * 127.0).round().clamp(0.0, 127.0) as u32);
    let eb: [u32; 3] = std::array::from_fn(|c| (b[c] / 255.0 * 127.0).round().clamp(0.0, 127.0) as u32);
    let x = |v: u32| v << 1 | v >> 6;
    let pal: [[u32; 3]; 4] = std::array::from_fn(|k| std::array::from_fn(|c| lerp(x(ea[c]), x(eb[c]), W2[k])));
    let amin = px.iter().map(|p| u32::from(p[3])).min().unwrap_or(0);
    let amax = px.iter().map(|p| u32::from(p[3])).max().unwrap_or(0);
    let apal: [u32; 4] = std::array::from_fn(|k| lerp(amin, amax, W2[k]));
    let mut ci = [0u32; 16];
    let mut ai = [0u32; 16];
    let mut total = 0u64;
    for (i, p) in px.iter().enumerate() {
        let c = (0..4)
            .map(|k| (k, err([p[0], p[1], p[2], 255], [pal[k][0], pal[k][1], pal[k][2], 255]) * u64::from(p[3]) / 255))
            .min_by_key(|&(_, e)| e)
            .map_or(0, |(k, _)| k);
        let al = (0..4).min_by_key(|&k| (i64::from(p[3]) - apal[k] as i64).unsigned_abs()).unwrap_or(0);
        ci[i] = c as u32;
        ai[i] = al as u32;
        total += err(*p, [pal[c][0], pal[c][1], pal[c][2], apal[al]]);
    }
    let (mut ea, mut eb) = (ea, eb);
    if ci[0] >= 2 {
        std::mem::swap(&mut ea, &mut eb);
        for k in ci.iter_mut() {
            *k = 3 - *k;
        }
    }
    let (mut a0, mut a1) = (amin, amax);
    if ai[0] >= 2 {
        std::mem::swap(&mut a0, &mut a1);
        for k in ai.iter_mut() {
            *k = 3 - *k;
        }
    }
    let mut bits = Bits { v: 0, at: 0 };
    bits.put(1 << 5, 6);
    bits.put(0, 2);
    for c in 0..3 {
        bits.put(ea[c], 7);
        bits.put(eb[c], 7);
    }
    bits.put(a0, 8);
    bits.put(a1, 8);
    for (i, &k) in ci.iter().enumerate() {
        bits.put(k, if i == 0 { 1 } else { 2 });
    }
    for (i, &k) in ai.iter().enumerate() {
        bits.put(k, if i == 0 { 1 } else { 2 });
    }
    (bits.v.to_le_bytes(), total)
}

/// One block of 16 pixels (rows of 4).
pub(crate) fn block(px: &[[u8; 4]; 16]) -> [u8; 16] {
    let first = px[0];
    if px.iter().all(|p| *p == first) || px.iter().all(|p| p[3] == 0) {
        // One colour: mode 5 holds it exactly where 7 bits do, else mode 6.
        let (b5, e5) = mode5(px);
        let (b6, e6) = mode6(px);
        return if e5 <= e6 { b5 } else { b6 };
    }
    let (b6, e6) = mode6(px);
    if e6 == 0 {
        return b6;
    }
    let (b5, e5) = mode5(px);
    if e5 < e6 { b5 } else { b6 }
}

/// A picture of `width` × `height` straight-alpha RGBA8 (both multiples of
/// 4) as BC7 blocks, row by row.
pub(crate) fn encode(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let (bw, bh) = (width / 4, height / 4);
    let mut out = vec![0u8; bw * bh * 16];
    for by in 0..bh {
        for bx in 0..bw {
            let px: [[u8; 4]; 16] = std::array::from_fn(|i| {
                let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                let o = (y * width + x) * 4;
                [rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]]
            });
            let o = (by * bw + bx) * 16;
            out[o..o + 16].copy_from_slice(&block(&px));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Modes 5 and 6 only, as written above.
    fn decode(b: &[u8; 16]) -> [[u32; 4]; 16] {
        let v = u128::from_le_bytes(*b);
        let mut at = 0;
        let mut get = |n: u32| -> u32 {
            let r = ((v >> at) & ((1u128 << n) - 1)) as u32;
            at += n;
            r
        };
        if v & 0x40 != 0 && v & 0x3f == 0 {
            get(7);
            let mut e = [[0u32; 4]; 2];
            for c in 0..4 {
                e[0][c] = get(7);
                e[1][c] = get(7);
            }
            let (p0, p1) = (get(1), get(1));
            let ends: [[u32; 4]; 2] = [std::array::from_fn(|c| e[0][c] << 1 | p0), std::array::from_fn(|c| e[1][c] << 1 | p1)];
            std::array::from_fn(|i| {
                let k = get(if i == 0 { 3 } else { 4 });
                std::array::from_fn(|c| lerp(ends[0][c], ends[1][c], W4[k as usize]))
            })
        } else {
            assert_eq!(v & 0x3f, 0x20);
            get(6);
            assert_eq!(get(2), 0);
            let mut e = [[0u32; 3]; 2];
            for c in 0..3 {
                e[0][c] = get(7);
                e[1][c] = get(7);
            }
            let (a0, a1) = (get(8), get(8));
            let ci: Vec<u32> = (0..16).map(|i| get(if i == 0 { 1 } else { 2 })).collect();
            let ai: Vec<u32> = (0..16).map(|i| get(if i == 0 { 1 } else { 2 })).collect();
            let x = |v: u32| v << 1 | v >> 6;
            std::array::from_fn(|i| {
                let mut p = [0u32; 4];
                for c in 0..3 {
                    p[c] = lerp(x(e[0][c]), x(e[1][c]), W2[ci[i] as usize]);
                }
                p[3] = lerp(a0, a1, W2[ai[i] as usize]);
                p
            })
        }
    }

    #[test]
    fn line_art_edges_and_flat_faces_survive() {
        // An outline: transparent, black, white across the block.
        let edge: [[u8; 4]; 16] = std::array::from_fn(|i| match i % 4 {
            0 => [0, 0, 0, 0],
            1 => [0, 0, 0, 255],
            _ => [240, 240, 240, 255],
        });
        let flat: [[u8; 4]; 16] = [[205, 195, 240, 255]; 16];
        let ramp: [[u8; 4]; 16] = std::array::from_fn(|i| {
            let v = (i * 16) as u8;
            [v, v, v, 255]
        });
        for px in [edge, flat, ramp] {
            let got = decode(&block(&px));
            for (p, g) in px.iter().zip(got) {
                assert!((i32::from(p[3]) - g[3] as i32).abs() <= 2, "alpha {p:?} {g:?}");
                if p[3] > 0 {
                    for c in 0..3 {
                        assert!((i32::from(p[c]) - g[c] as i32).abs() <= 12, "{p:?} {g:?}");
                    }
                }
            }
        }
    }
}
