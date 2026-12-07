//! Convolution as the DSP does it, from impulse responses in the
//! coprocessor's layout.
//!
//! The layout, read from the title's responses (`VICTORY_DSP_DUMP`,
//! `tools/dsp-ir.py`): for a stream of `n` frames a block, the response is
//! cut into partitions of `n` samples, `s_0, s_1, ...`. Partition `p` is
//! stored as `2n` floats: bins 0 to `n - 1` of the `2n`-point FFT of the
//! window `[s_(p-1), s_p]` (`s_(-1)` is silence), real and imaginary
//! interleaved, without the Nyquist bin. One more block of `2n` floats ends
//! the response: the word `0xfffface1`, then a few header words, which are
//! not needed here (their high halves are not the partition counts).
//! Every window's second half is the next window's first half, so the
//! response's samples are the second halves of the inverse transforms.
//!
//! The scale is the FFT's without normalisation: the inverse divided by
//! `2n` gives samples whose band gain matches what the title's mix expects
//! (a phone's band near +15 dB, which the pass-through this replaces had to
//! make up by ear with a gain of 5). [inference: from the band gains, not
//! from a measurement of the console's output]

use std::sync::{Arc, OnceLock};

/// The word after a response's last partition.
pub(super) const END: u32 = 0xffff_ace1;

/// Precomputed frequency-domain partitions of one impulse response, shared
/// across active streams that use the same response.
pub(super) type Parts = Arc<[(Vec<f32>, Vec<f32>)]>;

/// A radix-2 complex FFT of one size, without normalisation.
pub(super) struct Fft {
    n: usize,
    /// `e^(-2 pi i k / n)` for `k < n / 2`.
    cos: Vec<f32>,
    sin: Vec<f32>,
    reversed: Vec<u32>,
}

impl Fft {
    /// Shared twiddle table for the title's block sizes (1024 and 2048);
    /// other sizes build their own table.
    pub(super) fn shared(n: usize) -> Arc<Self> {
        static FFT_1024: OnceLock<Arc<Fft>> = OnceLock::new();
        static FFT_2048: OnceLock<Arc<Fft>> = OnceLock::new();
        match n {
            1024 => Arc::clone(FFT_1024.get_or_init(|| Arc::new(Self::new(1024)))),
            2048 => Arc::clone(FFT_2048.get_or_init(|| Arc::new(Self::new(2048)))),
            _ => Arc::new(Self::new(n)),
        }
    }

    pub(super) fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let angle = |k: usize| -2.0 * std::f64::consts::PI * k as f64 / n as f64;
        Self {
            n,
            cos: (0..n / 2).map(|k| angle(k).cos() as f32).collect(),
            sin: (0..n / 2).map(|k| angle(k).sin() as f32).collect(),
            reversed: (0..n as u32)
                .map(|i| i.reverse_bits() >> (32 - bits))
                .collect(),
        }
    }

    /// In place; `inverse` turns the twiddles around and does not scale.
    pub(super) fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        let n = self.n;
        debug_assert!(re.len() == n && im.len() == n);
        for i in 0..n {
            let j = self.reversed[i] as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { -1.0 } else { 1.0 };
        let mut half = 1;
        while half < n {
            let step = n / (2 * half);
            for start in (0..n).step_by(2 * half) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], sign * self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            half *= 2;
        }
    }
}

/// Validates that `ir` has the coprocessor layout's length, end marker and
/// finite partition floats, and returns a 128-bit content key for caching its
/// precomputed frequency-domain partitions.
pub(super) fn layout_key(ir: &[f32], block: usize) -> Option<(usize, usize, u64, u64)> {
    let stored = 2 * block;
    if ir.len() < stored || !ir.len().is_multiple_of(stored) {
        return None;
    }
    let end = ir.len() - stored;
    if ir[end].to_bits() != END {
        return None;
    }
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15;
    for &f in &ir[..end] {
        if !f.is_finite() {
            return None;
        }
        let bits = u64::from(f.to_bits());
        h1 = (h1 ^ bits).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2.rotate_left(13) ^ bits.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h2 = h2.wrapping_mul(0x94d0_49bb_1331_11eb);
    }
    Some((block, end, h1, h2))
}

/// Turns time-domain response samples into immutable frequency-domain
/// partitions for `block`-frame overlap-save convolution.
pub(super) fn prepare_parts(response: &[f32], block: usize, fft: &Fft) -> Parts {
    let size = 2 * block;
    let bins = block + 1;
    let mut parts = Vec::with_capacity(response.len().div_ceil(block));
    let (mut re, mut im) = (vec![0f32; size], vec![0f32; size]);
    for samples in response.chunks(block) {
        re.fill(0.0);
        im.fill(0.0);
        re[..samples.len()].copy_from_slice(samples);
        fft.run(&mut re, &mut im, false);
        parts.push((re[..bins].to_vec(), im[..bins].to_vec()));
    }
    Arc::from(parts)
}

/// The response's samples, rebuilt from the coprocessor layout for blocks
/// of `block` frames; `None` when the floats are not in that layout.
pub(super) fn response(ir: &[f32], block: usize, fft: &Fft) -> Option<Vec<f32>> {
    let stored = 2 * block;
    if fft.n != stored || ir.len() < stored || ir.len() % stored != 0 {
        return None;
    }
    let end = ir.len() - stored;
    if ir[end].to_bits() != END || ir[..end].iter().any(|f| !f.is_finite()) {
        return None;
    }
    let (mut re, mut im) = (vec![0f32; stored], vec![0f32; stored]);
    let mut samples = Vec::with_capacity(end / 2);
    for part in ir[..end].chunks_exact(stored) {
        re.fill(0.0);
        im.fill(0.0);
        for k in 0..block {
            re[k] = part[2 * k];
            im[k] = part[2 * k + 1];
        }
        // A real window: the upper bins mirror the lower ones; Nyquist is 0.
        for k in 1..block {
            re[stored - k] = re[k];
            im[stored - k] = -im[k];
        }
        fft.run(&mut re, &mut im, true);
        let scale = 1.0 / stored as f32;
        samples.extend(re[block..].iter().map(|s| s * scale));
    }
    // Partitions of silence at the end cost work and change nothing.
    let last = samples.iter().rposition(|s| *s != 0.0).map_or(0, |i| i + 1);
    samples.truncate(last.div_ceil(block) * block);
    Some(samples)
}

/// A uniformly partitioned overlap-save convolution of mono blocks of
/// `block` frames with a response, as the DSP runs a convolution stream:
/// each block's output comes back with that block, with no latency.
pub(super) struct Convolver {
    block: usize,
    fft: Arc<Fft>,
    /// The response's partitions' spectra, bins 0 to `block`.
    parts: Parts,
    /// The spectra of the last inputs, newest at `newest`.
    inputs: Vec<(Vec<f32>, Vec<f32>)>,
    newest: usize,
    /// The block before this one, the first half of the window.
    previous: Vec<f32>,
    /// Reusable input staging buffer so submitting a command needs no heap
    /// allocation even when input and output alias.
    scratch: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    /// The sum of the products, bins 0 to `block`.
    sum: (Vec<f32>, Vec<f32>),
}

impl Convolver {
    pub(super) fn from_parts(parts: Parts, block: usize, fft: Arc<Fft>) -> Self {
        let size = 2 * block;
        let bins = block + 1;
        let inputs = (0..parts.len().max(1))
            .map(|_| (vec![0f32; bins], vec![0f32; bins]))
            .collect();
        Self {
            block,
            fft,
            parts,
            inputs,
            newest: 0,
            previous: vec![0f32; block],
            scratch: vec![0f32; block],
            re: vec![0f32; size],
            im: vec![0f32; size],
            sum: (vec![0f32; bins], vec![0f32; bins]),
        }
    }

    #[cfg(test)]
    pub(super) fn new(response: &[f32], block: usize, fft: Fft) -> Self {
        let fft = Arc::new(fft);
        let parts = prepare_parts(response, block, &fft);
        Self::from_parts(parts, block, fft)
    }

    pub(super) fn partitions(&self) -> usize {
        self.parts.len()
    }

    #[cfg(test)]
    pub(super) fn parts_ptr(&self) -> *const (Vec<f32>, Vec<f32>) {
        self.parts.as_ptr()
    }

    /// Reusable buffer to copy the next input block into before calling
    /// [`Self::process_buffered`].
    pub(super) fn input_buf(&mut self) -> &mut [f32] {
        &mut self.scratch
    }

    /// Convolves the block staged in [`Self::input_buf`] into `output`.
    pub(super) fn process_buffered(&mut self, output: &mut [f32]) {
        let (block, size, bins) = (self.block, 2 * self.block, self.block + 1);
        debug_assert!(self.scratch.len() == block && output.len() == block);
        if self.parts.is_empty() {
            output.fill(0.0);
            std::mem::swap(&mut self.previous, &mut self.scratch);
            return;
        }
        // The window [previous, scratch] into the newest slot of the line.
        self.newest = (self.newest + 1) % self.inputs.len();
        self.re[..block].copy_from_slice(&self.previous);
        self.re[block..].copy_from_slice(&self.scratch);
        self.im.fill(0.0);
        std::mem::swap(&mut self.previous, &mut self.scratch);
        self.fft.run(&mut self.re, &mut self.im, false);
        let slot = &mut self.inputs[self.newest];
        slot.0.copy_from_slice(&self.re[..bins]);
        slot.1.copy_from_slice(&self.im[..bins]);
        // Sum of each partition times the input it is late by.
        let (yr, yi) = (&mut self.sum.0, &mut self.sum.1);
        yr.fill(0.0);
        yi.fill(0.0);
        let count = self.inputs.len();
        for (late, (hr, hi)) in self.parts.iter().enumerate() {
            let (xr, xi) = &self.inputs[(self.newest + count - late) % count];
            // Over slices of one length, without bounds checks, so it runs
            // eight bins at a time.
            let terms = xr.iter().zip(xi.iter()).zip(hr.iter().zip(hi.iter()));
            for ((yr, yi), ((xr, xi), (hr, hi))) in yr.iter_mut().zip(yi.iter_mut()).zip(terms) {
                *yr += xr * hr - xi * hi;
                *yi += xr * hi + xi * hr;
            }
        }
        self.re[..bins].copy_from_slice(yr);
        self.im[..bins].copy_from_slice(yi);
        for k in 1..block {
            self.re[size - k] = yr[k];
            self.im[size - k] = -yi[k];
        }
        self.fft.run(&mut self.re, &mut self.im, true);
        let scale = 1.0 / size as f32;
        for (out, s) in output.iter_mut().zip(&self.re[block..]) {
            *out = s * scale;
        }
    }

    /// One block in, one block out.
    #[cfg(test)]
    pub(super) fn process(&mut self, input: &[f32], output: &mut [f32]) {
        debug_assert!(input.len() == self.block && output.len() == self.block);
        self.scratch.copy_from_slice(input);
        self.process_buffered(output);
    }
}

/// A response put into the coprocessor layout, as the title hands it in.
#[cfg(test)]
pub(super) fn stored(h: &[f32], block: usize) -> Vec<f32> {
    let fft = Fft::new(2 * block);
    let parts = h.len().div_ceil(block);
    let mut padded = vec![0f32; (parts + 1) * block];
    padded[block..block + h.len()].copy_from_slice(h);
    let mut out = Vec::new();
    for p in 0..parts {
        let mut re = padded[p * block..(p + 2) * block].to_vec();
        let mut im = vec![0f32; 2 * block];
        fft.run(&mut re, &mut im, false);
        for k in 0..block {
            out.push(re[k]);
            out.push(if k == 0 { 0.0 } else { im[k] });
        }
    }
    let mut end = vec![0f32; 2 * block];
    end[0] = f32::from_bits(END);
    end[1] = f32::from_bits(((parts as u32) << 16) | 0x20);
    out.extend(end);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect()
    }

    /// What a block of the longest response the title was seen to use
    /// (103 partitions of 1024, 2.2 s) costs: `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn a_block_of_a_long_reverb_costs() {
        let block = 1024;
        let mut conv = Convolver::new(&noise(103 * block, 9), block, Fft::new(2 * block));
        let (x, mut y) = (noise(block, 4), vec![0f32; block]);
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            conv.process(&x, &mut y);
        }
        let ms = start.elapsed().as_secs_f64();
        println!("{:.3} ms a block of 21.3 ms", ms);
    }

    #[test]
    fn the_fft_and_its_inverse_give_back_the_input() {
        let fft = Fft::new(16);
        let x = noise(16, 7);
        let (mut re, mut im) = (x.clone(), vec![0f32; 16]);
        fft.run(&mut re, &mut im, false);
        // The DC bin is the sum.
        assert!((re[0] - x.iter().sum::<f32>()).abs() < 1e-4);
        fft.run(&mut re, &mut im, true);
        for (a, b) in re.iter().zip(&x) {
            assert!((a / 16.0 - b).abs() < 1e-5);
        }
    }

    #[test]
    fn a_response_comes_back_from_the_coprocessor_layout() {
        let block = 64;
        // A decaying response over three and a half partitions, with a
        // little energy at Nyquist dropped as the layout drops it.
        let h: Vec<f32> = noise(224, 3)
            .iter()
            .enumerate()
            .map(|(i, s)| s * (-(i as f32) / 60.0).exp())
            .collect();
        let floats = stored(&h, block);
        let back = response(&floats, block, &Fft::new(2 * block)).unwrap();
        assert_eq!(back.len(), 256);
        let err: f32 = back
            .iter()
            .zip(&h)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(err < 0.05, "largest error {err}");
        assert!(back[224..].iter().all(|s| s.abs() < 0.05));
        // Not the layout: no end word.
        assert!(
            response(
                &floats[..floats.len() - 2 * block],
                block,
                &Fft::new(2 * block)
            )
            .is_none()
        );
    }

    #[test]
    fn blocks_convolve_as_a_direct_convolution_does() {
        let block = 32;
        let h: Vec<f32> = noise(100, 11).iter().map(|s| s * 0.5).collect();
        let x = noise(block * 6, 5);
        let mut conv = Convolver::new(&h, block, Fft::new(2 * block));
        assert_eq!(conv.partitions(), 4);
        let mut y = vec![0f32; x.len()];
        for (i, o) in x.chunks(block).zip(y.chunks_mut(block)) {
            conv.process(i, o);
        }
        for n in 0..x.len() {
            let want: f32 = (0..=n.min(h.len() - 1)).map(|k| h[k] * x[n - k]).sum();
            assert!(
                (y[n] - want).abs() < 1e-3,
                "sample {n}: {} against {want}",
                y[n]
            );
        }
    }

    #[test]
    fn layout_key_validates_and_distinguishes_responses() {
        let block = 32;
        let h: Vec<f32> = noise(96, 17).iter().map(|s| s * 0.25).collect();
        let mut ir = stored(&h, block);
        let key = layout_key(&ir, block).expect("valid layout");
        // Trailing header words after the END marker are ignored.
        let mut with_header = ir.clone();
        let last = with_header.len() - 1;
        with_header[last] = 123.0;
        assert_eq!(layout_key(&with_header, block), Some(key));
        // Any change in a partition word produces a distinct key.
        let mut changed = ir.clone();
        changed[7] += 1e-4;
        assert_ne!(layout_key(&changed, block), Some(key));
        // Non-finite values, wrong length, or missing END are rejected.
        let mut bad_nan = ir.clone();
        bad_nan[3] = f32::NAN;
        assert!(layout_key(&bad_nan, block).is_none());
        let mut bad_inf = ir.clone();
        bad_inf[3] = f32::INFINITY;
        assert!(layout_key(&bad_inf, block).is_none());
        assert!(layout_key(&ir[..ir.len() - 1], block).is_none());
        let end = ir.len() - 2 * block;
        ir[end] = 0.0;
        assert!(layout_key(&ir, block).is_none());
    }

    #[test]
    fn shared_fft_reuses_tables_for_title_block_sizes() {
        assert!(Arc::ptr_eq(&Fft::shared(1024), &Fft::shared(1024)));
        assert!(Arc::ptr_eq(&Fft::shared(2048), &Fft::shared(2048)));
        assert!(!Arc::ptr_eq(&Fft::shared(1024), &Fft::shared(2048)));
    }
}
