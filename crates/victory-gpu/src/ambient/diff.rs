//! Offline comparison of two captured frames of the same scene at different
//! ambient stand-in tiers (`VICTORY_AMBIENT_QUALITY`): the numbers the README's
//! "Verifying ambient tiers" protocol asks for.
//!
//! Test-only, with three entry points:
//!
//! - [`compare`] is the whole harness: two tightly packed RGB8 pictures of the
//!   same size to one [`Report`].
//! - `two_captures_from_pngs` is the ignored test that reads two captured
//!   PNGs named by `AMBIENT_DIFF_A` and `AMBIENT_DIFF_B` and prints the one
//!   `AMBIENT_DIFF ...` line.
//! - the unit tests below pin the counts on synthetic pictures that reproduce
//!   the two known low-tier artifacts.
//!
//! Deltas are 8-bit channel differences (0..=255). A pixel is *changed* when
//! its mean absolute RGB delta is at least [`CHANGED`]: the tier wrote a
//! different value there. The low tier writes one sample over the top-left
//! pixel's 2x2 block unless its linear-depth guard rejects a pixel
//! (`store_light`/`store_spec`/`store_reflect` in `hlsl_ext.rs`), so a 2x2
//! block with 1-3 changed pixels is the guard leaving part of the block at
//! the title's value, and an *alternating* block (a diagonal pair changed, or
//! a checkerboard of corrected/uncorrected 2x2 sub-blocks in a 4x4 block) is
//! the thin-edge/silhouette form of it.
//!
//! The numbers are evidence, not a verdict. The presented picture has been
//! upscaled and temporally filtered after the stand-ins, so a capture can
//! spread or hide the authored-resolution pattern; the half-size captures
//! (`VICTORY_CAPTURE`, F10 marks) sample every other row and column and hide
//! it entirely. Use the recorder's full-size `frame-<n>.png`
//! (`VICTORY_RECORD`) for the block counts.

use std::fmt;

/// Mean absolute RGB delta (0..=255) at which a pixel counts as changed: the
/// tier's value differs there. 2/255 is the floor 8-bit captures need before
/// an encode/decode round trip alone can flag a pixel.
pub(crate) const CHANGED: f64 = 2.0;

/// The deltas the report gives the share of pixels above.
const THRESHOLDS: [f64; 4] = [2.0, 8.0, 16.0, 32.0];

/// The largest side a captured PNG may have for the harness: the presented
/// picture is at most 4K today, with room for 8K output.
const CAPTURE_MAX_SIDE: u32 = 8192;

/// One comparison of two frames: the deltas over the whole picture and the
/// block patterns the low tier's 2x2 store can leave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Report {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Mean absolute RGB delta over every channel (0..=255).
    pub(crate) mean: f64,
    /// The 99th percentile of the per-pixel mean absolute RGB delta.
    pub(crate) p99: f64,
    /// Share of pixels (percent) above each of [`THRESHOLDS`], in that order.
    pub(crate) above: [f64; THRESHOLDS.len()],
    /// Full 2x2 blocks in the picture (`(width / 2) * (height / 2)`).
    pub(crate) blocks2: u64,
    /// 2x2 blocks with 1-3 changed pixels: the depth guard corrected only
    /// part of the block.
    pub(crate) mixed2: u64,
    /// 2x2 blocks whose changed pixels are exactly a diagonal pair (a subset
    /// of [`Report::mixed2`]).
    pub(crate) alternating2: u64,
    /// Full 4x4 blocks in the picture (`(width / 4) * (height / 4)`).
    pub(crate) blocks4: u64,
    /// 4x4 blocks with at least one mixed 2x2 sub-block.
    pub(crate) mixed4: u64,
    /// 4x4 blocks whose four 2x2 sub-blocks are a checkerboard of fully
    /// corrected and fully uncorrected (diagonal statuses equal).
    pub(crate) alternating4: u64,
}

impl fmt::Display for Report {
    /// The parseable line: `AMBIENT_DIFF size=WxH mean=... p99=... gtN=P% ...
    /// mixed2x2=... alt2x2=... blocks2x2=... mixed4x4=... alt4x4=...
    /// blocks4x4=...`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "AMBIENT_DIFF size={}x{} mean={:.3} p99={:.3} gt2={:.2}% gt8={:.2}% gt16={:.2}% gt32={:.2}% mixed2x2={} alt2x2={} blocks2x2={} mixed4x4={} alt4x4={} blocks4x4={}",
            self.width,
            self.height,
            self.mean,
            self.p99,
            self.above[0],
            self.above[1],
            self.above[2],
            self.above[3],
            self.mixed2,
            self.alternating2,
            self.blocks2,
            self.mixed4,
            self.alternating4,
            self.blocks4,
        )
    }
}

/// Compares two tightly packed RGB8 pictures of the same size. `None` when
/// the buffers are not two `width * height` RGB pictures.
pub(crate) fn compare(a: &[u8], b: &[u8], width: usize, height: usize) -> Option<Report> {
    let pixels = width.checked_mul(height)?;
    if pixels == 0 || a.len() != pixels * 3 || b.len() != pixels * 3 {
        return None;
    }

    // The per-pixel delta is (|dr| + |dg| + |db|) / 3, so the integer sum
    // (0..=765) makes the histogram exact and cheap; thresholds compare on
    // the smallest sum whose delta reaches the threshold.
    let changed_at = (CHANGED * 3.0).ceil() as usize;
    let mut hist = [0u64; 766];
    let mut total = 0u64;
    let mut changed = vec![false; pixels];
    for (i, flag) in changed.iter_mut().enumerate() {
        let at = i * 3;
        let dr = i32::from(a[at]).abs_diff(i32::from(b[at])) as usize;
        let dg = i32::from(a[at + 1]).abs_diff(i32::from(b[at + 1])) as usize;
        let db = i32::from(a[at + 2]).abs_diff(i32::from(b[at + 2])) as usize;
        let sum = dr + dg + db;
        hist[sum] += 1;
        total += sum as u64;
        *flag = sum >= changed_at;
    }

    let mean = total as f64 / (3.0 * pixels as f64);
    // p99: the smallest delta at least 99% of the pixels are at or below.
    let want = (pixels as f64 * 0.99).ceil() as u64;
    let mut seen = 0u64;
    let mut p99 = 0usize;
    for (sum, &count) in hist.iter().enumerate() {
        seen += count;
        if seen >= want {
            p99 = sum;
            break;
        }
    }
    let mut above = [0.0; THRESHOLDS.len()];
    for (share, &threshold) in above.iter_mut().zip(&THRESHOLDS) {
        let need = (threshold * 3.0).ceil() as usize;
        let count: u64 = hist.iter().skip(need).sum();
        *share = 100.0 * count as f64 / pixels as f64;
    }

    let sub = |x: usize, y: usize| -> Option<bool> {
        let mut changed_pixels = 0usize;
        for dy in 0..2 {
            for dx in 0..2 {
                changed_pixels += u8::from(changed[(y + dy) * width + x + dx]) as usize;
            }
        }
        match changed_pixels {
            0 => Some(false),
            4 => Some(true),
            _ => None,
        }
    };
    let in_block = |x: usize, y: usize, dx: usize, dy: usize| changed[(y + dy) * width + x + dx];

    let (blocks2_x, blocks2_y) = (width / 2, height / 2);
    let mut mixed2 = 0u64;
    let mut alternating2 = 0u64;
    for by in 0..blocks2_y {
        for bx in 0..blocks2_x {
            let (x, y) = (bx * 2, by * 2);
            let (tl, tr, bl, br) = (
                in_block(x, y, 0, 0),
                in_block(x, y, 1, 0),
                in_block(x, y, 0, 1),
                in_block(x, y, 1, 1),
            );
            let changed_pixels = u8::from(tl) as usize
                + u8::from(tr) as usize
                + u8::from(bl) as usize
                + u8::from(br) as usize;
            if (1..=3).contains(&changed_pixels) {
                mixed2 += 1;
            }
            if changed_pixels == 2 && ((tl && br) || (tr && bl)) {
                alternating2 += 1;
            }
        }
    }

    let (blocks4_x, blocks4_y) = (width / 4, height / 4);
    let mut mixed4 = 0u64;
    let mut alternating4 = 0u64;
    for by in 0..blocks4_y {
        for bx in 0..blocks4_x {
            let (x, y) = (bx * 4, by * 4);
            let statuses = [sub(x, y), sub(x + 2, y), sub(x, y + 2), sub(x + 2, y + 2)];
            if statuses.iter().any(Option::is_none) {
                // At least one sub-block is partly corrected (already counted
                // as a mixed 2x2 block).
                mixed4 += 1;
            } else {
                let [tl, tr, bl, br] = statuses.map(Option::unwrap_or_default);
                // A checkerboard of corrected/uncorrected sub-blocks.
                if tl == br && tr == bl && tl != tr {
                    alternating4 += 1;
                }
            }
        }
    }

    Some(Report {
        width: width as u32,
        height: height as u32,
        mean,
        p99: p99 as f64 / 3.0,
        above,
        blocks2: (blocks2_x * blocks2_y) as u64,
        mixed2,
        alternating2,
        blocks4: (blocks4_x * blocks4_y) as u64,
        mixed4,
        alternating4,
    })
}

#[cfg(test)]
mod tests {
    use super::{Report, compare};
    use crate::achieve::decode_png_rgba_max;

    /// A black base picture and its tier picture, with the tier's changed
    /// pixels written by `change`: a delta of 20 in every channel, above
    /// [`super::CHANGED`].
    fn pictures(w: usize, h: usize, change: impl Fn(usize, usize) -> bool) -> (Vec<u8>, Vec<u8>) {
        let base = vec![0u8; w * h * 3];
        let mut tier = base.clone();
        for y in 0..h {
            for x in 0..w {
                if change(x, y) {
                    tier[(y * w + x) * 3..][..3].fill(20);
                }
            }
        }
        (base, tier)
    }

    fn report(w: usize, h: usize, change: impl Fn(usize, usize) -> bool) -> Report {
        let (base, tier) = pictures(w, h, change);
        compare(&base, &tier, w, h).expect("two same-size RGB pictures")
    }

    #[test]
    fn identical_pictures_have_no_delta_and_no_blocks() {
        let picture = vec![7u8; 8 * 6 * 3];
        let report = compare(&picture, &picture, 8, 6).expect("two same-size RGB pictures");
        assert_eq!(report.mean, 0.0);
        assert_eq!(report.p99, 0.0);
        assert_eq!(report.above, [0.0; 4]);
        assert_eq!(
            (report.mixed2, report.alternating2, report.mixed4, report.alternating4),
            (0, 0, 0, 0)
        );
        assert_eq!((report.blocks2, report.blocks4), (4 * 3, 2));
    }

    #[test]
    fn a_uniform_delta_is_reported_without_block_patterns() {
        let a = vec![10u8; 8 * 8 * 3];
        let b = vec![30u8; 8 * 8 * 3];
        let report = compare(&a, &b, 8, 8).expect("two same-size RGB pictures");
        assert_eq!(report.mean, 20.0);
        assert_eq!(report.p99, 20.0);
        assert_eq!(report.above, [100.0, 100.0, 100.0, 0.0]);
        // Every block is truly corrected, so nothing is mixed or alternating.
        assert_eq!((report.mixed2, report.alternating2, report.mixed4, report.alternating4), (0, 0, 0, 0));
    }

    #[test]
    fn a_thin_edge_down_the_2x2_boundary_leaves_mixed_blocks() {
        // The sample writes the block's top-left column, and the guard rejects
        // the pixel on the other side of the silhouette, so every 2x2 block is
        // half changed (its left column) and half the title's value.
        let report = report(8, 8, |x, _| x % 2 == 0);
        assert_eq!(report.mixed2, report.blocks2, "{report}");
        assert_eq!(report.alternating2, 0, "{report}");
        // 32 of 64 pixels changed by 20: mean 10, p99 sees the changed pixels.
        assert_eq!(report.mean, 10.0);
        assert_eq!(report.p99, 20.0);
        assert_eq!(report.above[0], 50.0);
        // A 4x4 block's four 2x2 sub-blocks are each half changed: all mixed.
        assert_eq!(report.mixed4, report.blocks4, "{report}");
        assert!(!report.to_string().contains("ERROR"));
    }

    #[test]
    fn a_diagonal_pair_in_every_2x2_is_the_alternating_pattern() {
        let report = report(8, 8, |x, y| x % 2 == y % 2);
        assert_eq!(report.alternating2, report.blocks2, "{report}");
        // Diagonal pairs are a subset of the mixed blocks.
        assert_eq!(report.mixed2, report.blocks2, "{report}");
        // Sub-blocks are not fully corrected or fully uncorrected.
        assert_eq!((report.mixed4, report.alternating4), (report.blocks4, 0), "{report}");
    }

    #[test]
    fn a_checkerboard_of_uniform_2x2_blocks_is_the_alternating_4x4_pattern() {
        // 4x4: sub-blocks TL and BR fully changed, TR and BL not at all.
        let report = report(4, 4, |x, y| (x < 2) == (y < 2));
        assert_eq!(report.alternating4, 1, "{report}");
        assert_eq!(report.mixed4, 0, "{report}");
        // Every 2x2 sub-block is uniform, so no 2x2 block is mixed.
        assert_eq!((report.mixed2, report.alternating2), (0, 0), "{report}");
        assert_eq!(report.blocks4, 1, "{report}");
    }

    #[test]
    fn a_part_corrected_sub_block_marks_the_4x4_as_mixed_not_alternating() {
        // Only the top-left pixel changed: its 2x2 sub-block is mixed.
        let report = report(4, 4, |x, y| x == 0 && y == 0);
        assert_eq!(report.mixed4, 1, "{report}");
        assert_eq!(report.alternating4, 0, "{report}");
        assert_eq!((report.mixed2, report.alternating2), (1, 0), "{report}");
    }

    #[test]
    fn pictures_of_different_sizes_are_rejected() {
        assert!(compare(&[0; 12], &[0; 15], 2, 2).is_none());
        assert!(compare(&[0; 15], &[0; 12], 2, 2).is_none());
        assert!(compare(&[], &[], 0, 0).is_none());
    }

    #[test]
    fn the_report_line_is_one_parseable_ambient_diff_line() {
        let report = report(8, 8, |x, _| x % 2 == 0);
        let line = report.to_string();
        assert!(line.starts_with("AMBIENT_DIFF size=8x8 mean=10.000 p99=20.000 "), "{line}");
        for field in [
            "gt2=", "gt8=", "gt16=", "gt32=", "mixed2x2=", "alt2x2=", "blocks2x2=", "mixed4x4=", "alt4x4=",
            "blocks4x4=",
        ] {
            assert!(line.contains(field), "{field} missing from {line}");
        }
    }

    /// The PNG path the protocol uses: the recorder writes `frame-<n>.png`
    /// with `capture::png` (8-bit RGB, filter 0); decode it and compare.
    /// `cargo test -p victory-gpu --lib ambient --features diagnostics`
    #[cfg(feature = "diagnostics")]
    #[test]
    fn recorder_pngs_decode_to_the_same_report() {
        let (base, tier) = pictures(8, 8, |x, _| x % 2 == 0);
        let a = crate::capture::png(8, 8, &base);
        let b = crate::capture::png(8, 8, &tier);
        let (aw, ah, a_rgba) = decode_png_rgba_max(&a, 8192).expect("the recorder's PNG decodes");
        let (bw, bh, b_rgba) = decode_png_rgba_max(&b, 8192).expect("the recorder's PNG decodes");
        assert_eq!((aw, ah, bw, bh), (8, 8, 8, 8));
        let a_rgb: Vec<u8> = a_rgba.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect();
        let b_rgb: Vec<u8> = b_rgba.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect();
        assert_eq!(compare(&a_rgb, &b_rgb, 8, 8), compare(&base, &tier, 8, 8));
    }

    /// The CLI: two captured PNGs of the same frame at two tiers in, one
    /// `AMBIENT_DIFF ...` line out.
    ///
    /// `AMBIENT_DIFF_A=<high>\frame-<n>.png AMBIENT_DIFF_B=<tier>\frame-<n>.png \
    ///  cargo test -p victory-gpu --lib two_captures_from_pngs -- --ignored --nocapture`
    #[test]
    #[ignore = "point AMBIENT_DIFF_A and AMBIENT_DIFF_B at two captured PNGs of the same frame"]
    fn two_captures_from_pngs() {
        let (Some(a), Some(b)) = (std::env::var_os("AMBIENT_DIFF_A"), std::env::var_os("AMBIENT_DIFF_B")) else {
            println!("skipped: set AMBIENT_DIFF_A and AMBIENT_DIFF_B to two captured PNGs of the same frame");
            return;
        };
        let load = |role: &str, path: &std::ffi::OsStr| -> (u32, u32, Vec<u8>) {
            let path = std::path::Path::new(path);
            let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{role} ({}): {e}", path.display()));
            let (width, height, rgba) = decode_png_rgba_max(&bytes, super::CAPTURE_MAX_SIDE)
                .unwrap_or_else(|| panic!("{role} ({}): not an 8-bit non-interlaced PNG", path.display()));
            // The diff is on colour; the alpha column of a captured frame is
            // the presented one and equal on both sides.
            let rgb = rgba.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect();
            (width, height, rgb)
        };
        let (aw, ah, a_rgb) = load("AMBIENT_DIFF_A", &a);
        let (bw, bh, b_rgb) = load("AMBIENT_DIFF_B", &b);
        assert!(
            aw == bw && ah == bh,
            "the captures must be the same size: {aw}x{ah} and {bw}x{bh}"
        );
        let report = compare(&a_rgb, &b_rgb, aw as usize, ah as usize).expect("same-size RGB pictures");
        println!("{report}");
    }
}
