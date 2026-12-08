//! The title's world camera from its velocity pass, paired with an upscale.
//!
//! FSR 4's ML frame generation wants the camera's position and axes in
//! `PrepareV2`; the title hands the upscaler no camera. Its fullscreen
//! velocity pass binds a 480-byte constant buffer that holds the view
//! rotation and its inverse, the camera position and the projection jitter,
//! so the pose is read from there (ported from lobomfz/VIctory-xmem PR #376).
//!
//! The pass is identified by both of its shaders ([`SHADER_HASHES`]). The
//! buffer is read through the safe title-memory reader at the draw, before
//! the list is submitted, because our frame generation records its prepare
//! pass on the title's list while it is still open (the proxy swap chain
//! architecture; xmem's direct path could read it at submission instead).
//! The title fills these per-frame constant rings from the CPU into console
//! memory, as it does those `crate::ambient` reads at draw time too, so the
//! read is the frame's own value; a build that copied the buffer on the GPU
//! instead would be rejected by the jitter check below and fall back safely.
//! What is read is validated (finite words, orthonormal inverse axes, fixed
//! projection words) and matched to an upscale by viewport == render size and
//! projection offset ≈ FSR jitter. A frame without exactly one match is given
//! the fixed camera the prepare pass had before ([`FIXED`]) once the last good
//! camera has stood in for a few frames in a row ([`sustained`], ported from
//! ByBogdy/victory-bogdy v1.4), and a change of the render, motion-vector or
//! output size drops it: another frame's camera it is not.

use std::sync::Mutex;

/// The velocity pass's shaders, both of which its pipeline runs: a 3-vertex
/// fullscreen draw, verified on one build of the title and matched in our
/// own frame captures (`draw 3x1` with both hashes and the 480-byte constant
/// buffer at root table 1, descriptor 1).
pub(crate) const SHADER_HASHES: [&str; 2] = ["4adcfeaa24ae6450", "9ab96b7a002d6ac8"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    pub position: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    pub forward: [f32; 3],
}

/// The camera vectors the prepare pass is given when no pose was matched:
/// exactly what FSR 4's ML generation had before the velocity pass's camera
/// was read.
pub(crate) const FIXED: Pose = Pose {
    position: [0.0; 3],
    up: [0.0, 1.0, 0.0],
    right: [1.0, 0.0, 0.0],
    forward: [0.0, 0.0, 1.0],
};

/// The pose to give the prepare pass: the title's when one was matched,
/// `FIXED` otherwise (the fallback this item must keep safe).
pub(crate) fn or_fixed(pose: Option<Pose>) -> Pose {
    pose.unwrap_or(FIXED)
}

/// The sizes whose change drops the last good camera: a pose recorded at one
/// render, motion-vector or output size is not another frame's (their history
/// is not either, and the generation starts anew on such a change:
/// [`crate::framegen::prepare`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub render: [u32; 2],
    pub vectors: [u32; 2],
    pub display: [u32; 2],
}

/// Frames in a row whose velocity pass gave no camera that the last good one
/// stands in for (`VICTORY_FRAMEGEN_CAMERA_MISSES`, 8; `0`: none, the fixed
/// camera, as before). Ported from ByBogdy/victory-bogdy v1.4 (PR #109,
/// GPL-3.0), which took it from gamingwithhomie/larp `6b3e6c00` and ReVIctory
/// PR #262: a frame or a few without the pass are expected (menus, loading), and
/// generation goes on without a reset — the camera's motion is left to the
/// title's motion vectors, the clip-to-clip step is none.
const DEFAULT_MISSES: u8 = 8;

fn misses_allowed() -> u8 {
    static N: Mutex<Option<u8>> = Mutex::new(None);
    let mut cached = N.lock().unwrap_or_else(|e| e.into_inner());
    *cached.get_or_insert_with(|| {
        parse_misses(std::env::var("VICTORY_FRAMEGEN_CAMERA_MISSES").ok().as_deref())
    })
}

fn parse_misses(value: Option<&str>) -> u8 {
    value
        .and_then(|value| value.trim().parse::<u32>().ok())
        .map_or(DEFAULT_MISSES as u32, |misses| misses.min(64)) as u8
}

/// The last camera that was the dispatch's, and the frames in a row since
/// whose record was not.
#[derive(Default)]
struct LastGood {
    pose: Option<Pose>,
    misses: u8,
    key: Option<Key>,
}

impl LastGood {
    /// The pose this prepare pass is given: the title's own when one was
    /// matched, else the last good one for up to `allowed` frames without
    /// one; `None` when there is none left to stand in (the caller falls back
    /// to [`FIXED`]). A change of the frame's sizes drops the history.
    fn sustain(&mut self, matched: Option<Pose>, key: Key, allowed: u8) -> Option<Pose> {
        if self.key.is_some_and(|last| last != key) {
            // Another size: the camera is not this frame's.
            *self = LastGood::default();
        }
        self.key = Some(key);
        if let Some(pose) = matched {
            self.pose = Some(pose);
            self.misses = 0;
            return Some(pose);
        }
        self.misses = self.misses.saturating_add(1);
        if self.misses <= allowed {
            self.pose
        } else {
            self.pose = None;
            None
        }
    }
}

static LAST_GOOD: Mutex<LastGood> = Mutex::new(LastGood {
    pose: None,
    misses: 0,
    key: None,
});

/// The pose to give this prepare pass: the title's when one was matched, the
/// last good one for a few frames without, else none (the fixed camera stands
/// in, [`or_fixed`]).
pub(crate) fn sustained(matched: Option<Pose>, key: Key) -> Option<Pose> {
    LAST_GOOD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sustain(matched, key, misses_allowed())
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    pose: Pose,
    viewport: [f32; 2],
    projection_offset: [f32; 2],
}

const BUFFER_SIZE: u32 = 480;
const MAX_CANDIDATES: usize = 16;
static CANDIDATES: Mutex<Vec<Sample>> = Mutex::new(Vec::new());

/// How many upscales without a camera before the one warning says so: a
/// frame or two without the pass (menus, loading) is expected, a sustained
/// stretch means the shader pair or the buffer layout is not this build's.
pub(crate) const WARNING_AFTER_UPSCALES: u8 = 60;

#[derive(Default)]
pub(crate) struct MissingCameraWarning {
    pub(crate) misses: u8,
    pub(crate) warned: bool,
}

impl MissingCameraWarning {
    /// Call only when an upscale supplies otherwise usable frame inputs.
    pub(crate) fn observe(&mut self, matched: bool) -> bool {
        if self.warned {
            return false;
        }
        if matched {
            self.misses = 0;
            return false;
        }
        self.misses += 1;
        self.warned = self.misses == WARNING_AFTER_UPSCALES;
        self.warned
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}

fn vec3(words: &[f32; 52], at: usize) -> [f32; 3] {
    [words[at], words[at + 1], words[at + 2]]
}

impl Sample {
    fn decode(words: &[f32; 52], viewport: [f32; 2]) -> Option<Self> {
        if !words.iter().all(|x| x.is_finite())
            || !viewport.iter().all(|&x| x.is_finite() && x > 0.0)
            || words[16] <= 0.0
            || words[21] <= 0.0
            || words[27] != -1.0
            || words[31] != 0.0
            || words[51] != 1.0
        {
            return None;
        }
        // View rotation and its inverse; world axes are the inverse's rows,
        // backward negated.
        let axes = [vec3(words, 32), vec3(words, 36), vec3(words, 40)];
        for (i, axis) in axes.iter().enumerate() {
            for (j, other) in axes.iter().enumerate() {
                let expected = if i == j { 1.0 } else { 0.0 };
                if (dot(*axis, *other) - expected).abs() > 0.001
                    || (axis[j] - words[j * 4 + i]).abs() > 0.001
                {
                    return None;
                }
            }
        }
        Some(Self {
            pose: Pose {
                position: vec3(words, 48),
                up: axes[1],
                right: axes[0],
                forward: axes[2].map(|value| -value),
            },
            viewport,
            projection_offset: [words[24], words[25]],
        })
    }

    fn matches(self, render: [u32; 2], jitter: [f32; 2]) -> bool {
        // Clip-space offset vs pixel jitter, and the two paths may disagree on
        // sign.
        (0..2).all(|axis| {
            let extent = render[axis] as f32;
            let projected = self.projection_offset[axis].abs() * extent * 0.5;
            (self.viewport[axis] - extent).abs() < 0.5
                && (projected - jitter[axis].abs()).abs() < 0.015
        })
    }
}

/// Records the camera pose a velocity pass binds. The buffer is read now, by
/// the safe title-memory reader, because our prepare pass is recorded on the
/// title's list while it is still open; xmem's direct path could defer the
/// read to submission instead. `address` and `size` are its constant
/// buffer's.
pub(crate) fn record(address: u64, size: u32, viewport: [f32; 2]) {
    if address == 0 || size != BUFFER_SIZE {
        return;
    }
    let mut bytes = [0; 52 * 4];
    if !crate::host::read_into(address as *const u8, &mut bytes) {
        return;
    }
    let chunks = bytes.as_chunks::<4>().0;
    let words = std::array::from_fn(|i| f32::from_le_bytes(chunks[i]));
    let Some(sample) = Sample::decode(&words, viewport) else {
        return;
    };
    remember(&mut CANDIDATES.lock().unwrap_or_else(|e| e.into_inner()), sample);
}

/// Keeps `sample` for the next upscale: once, and not past the cap (a longer
/// list, one extra entry, marks overflow, which like ambiguity yields no
/// camera).
fn remember(candidates: &mut Vec<Sample>, sample: Sample) {
    if candidates.len() <= MAX_CANDIDATES && !candidates.contains(&sample) {
        candidates.push(sample);
    }
}

/// The one pose among the recorded candidates that fits this upscale: a
/// unique match, else none (the fixed camera). Whatever was recorded is
/// dropped either way.
pub(crate) fn take_matching(render: [u32; 2], jitter: [f32; 2]) -> Option<Pose> {
    let mut candidates = CANDIDATES.lock().unwrap_or_else(|e| e.into_inner());
    let result = unique_match(&candidates, render, jitter);
    if result.is_none() && !candidates.is_empty() {
        let observed = candidates
            .first()
            .map(|s| (s.viewport, s.projection_offset));
        tracing::debug!(
            ?render,
            ?jitter,
            ?observed,
            candidates = candidates.len(),
            "no unique camera for the host upscale"
        );
    }
    candidates.clear();
    result
}

pub(crate) fn clear() {
    CANDIDATES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    // A pause (generation off, a context recreated) makes the last one stale
    // too, as a camera cut does.
    *LAST_GOOD.lock().unwrap_or_else(|e| e.into_inner()) = LastGood::default();
}

fn unique_match(candidates: &[Sample], render: [u32; 2], jitter: [f32; 2]) -> Option<Pose> {
    if candidates.len() > MAX_CANDIDATES {
        return None;
    }
    let mut fits = candidates
        .iter()
        .filter(|candidate| candidate.matches(render, jitter));
    let pose = fits.next()?.pose;
    fits.all(|candidate| candidate.pose == pose).then_some(pose)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rustfmt::skip]
    fn buffer_words() -> [f32; 52] {
        let mut words = [0.0; 52];
        words[..16].copy_from_slice(&[
            0.0, -1.0, 0.0, 0.0,
            1.0,  0.0, 0.0, 0.0,
            0.0,  0.0, 1.0, 0.0,
            0.0,  0.0, 0.0, 1.0,
        ]);
        words[16] = 1.2;
        words[21] = 2.0;
        words[24] = -0.5 / 1920.0;
        words[25] = 0.75 / 1080.0;
        words[27] = -1.0;
        words[32..48].copy_from_slice(&[
             0.0, 1.0, 0.0, 0.0,
            -1.0, 0.0, 0.0, 0.0,
             0.0, 0.0, 1.0, 0.0,
             0.0, 0.0, 0.0, 1.0,
        ]);
        words[48..].copy_from_slice(&[20.0, 40.0, -10.0, 1.0]);
        words
    }

    #[test]
    fn decodes_world_axes_and_rejects_bad_matrices_and_words() {
        let mut words = buffer_words();
        let sample = Sample::decode(&words, [1920.0, 1080.0]).unwrap();
        assert_eq!(sample.pose.position, [20.0, 40.0, -10.0]);
        assert_eq!(sample.pose.right, [0.0, 1.0, 0.0]);
        assert_eq!(sample.pose.up, [-1.0, 0.0, 0.0]);
        assert_eq!(sample.pose.forward, [0.0, 0.0, -1.0]);
        words[4] = -1.0;
        assert!(Sample::decode(&words, [1920.0, 1080.0]).is_none());
        // The fixed projection words the layout is checked by.
        let mut wrong_projection = buffer_words();
        wrong_projection[27] = -0.5;
        assert!(Sample::decode(&wrong_projection, [1920.0, 1080.0]).is_none());
        let mut wrong_last_word = buffer_words();
        wrong_last_word[51] = 0.0;
        assert!(Sample::decode(&wrong_last_word, [1920.0, 1080.0]).is_none());
        let mut not_finite = buffer_words();
        not_finite[40] = f32::NAN;
        assert!(Sample::decode(&not_finite, [1920.0, 1080.0]).is_none());
    }

    #[test]
    fn partners_a_pose_only_with_a_matching_unambiguous_upscale() {
        let size = [1920, 1080];
        let jitter = [0.25, -0.375];
        let sample = Sample::decode(&buffer_words(), [1920.0, 1080.0]).unwrap();
        assert_eq!(unique_match(&[sample], size, jitter), Some(sample.pose));
        assert_eq!(unique_match(&[sample], [2560, 1440], jitter), None);
        assert_eq!(unique_match(&[sample], size, [0.0; 2]), None);
        let mut other = sample;
        other.pose.position[0] += 5.0;
        assert_eq!(unique_match(&[sample, other], size, jitter), None);
        // More candidates than a frame's velocity passes may record: none.
        let many: Vec<Sample> = (0..=MAX_CANDIDATES)
            .map(|i| {
                let mut candidate = sample;
                candidate.viewport[0] += i as f32;
                candidate
            })
            .collect();
        assert_eq!(unique_match(&many, size, jitter), None);
    }

    #[test]
    fn falls_back_to_the_fixed_camera_without_a_matched_pose() {
        assert_eq!(or_fixed(None), FIXED);
        assert_eq!(FIXED.position, [0.0; 3]);
        assert_eq!(FIXED.up, [0.0, 1.0, 0.0]);
        assert_eq!(FIXED.right, [1.0, 0.0, 0.0]);
        assert_eq!(FIXED.forward, [0.0, 0.0, 1.0]);
        let sample = Sample::decode(&buffer_words(), [1920.0, 1080.0]).unwrap();
        assert_eq!(or_fixed(Some(sample.pose)), sample.pose);
    }

    /// The last good camera stands in for a few frames without one, then the
    /// fixed camera does; another size drops it (ByBogdy/victory-bogdy v1.4).
    #[test]
    fn keeps_the_last_good_camera_for_a_few_frames_without_one() {
        let key = Key {
            render: [1920, 1080],
            vectors: [1920, 1080],
            display: [1920, 1080],
        };
        let other = Key {
            render: [2560, 1440],
            ..key
        };
        let sample = Sample::decode(&buffer_words(), [1920.0, 1080.0]).unwrap();
        let mut last = LastGood::default();
        let allowed = DEFAULT_MISSES;
        assert_eq!(
            last.sustain(Some(sample.pose), key, allowed),
            Some(sample.pose)
        );
        for _ in 0..allowed {
            assert_eq!(last.sustain(None, key, allowed), Some(sample.pose));
        }
        // Past the allowance: none to stand in, the fixed camera does.
        assert_eq!(last.sustain(None, key, allowed), None);
        assert_eq!(last.sustain(None, key, allowed), None);
        // A matched one starts it over.
        assert_eq!(
            last.sustain(Some(sample.pose), key, allowed),
            Some(sample.pose)
        );
        for _ in 0..allowed {
            assert_eq!(last.sustain(None, key, allowed), Some(sample.pose));
        }
        // Another render, motion-vector or output size: not this frame's.
        assert_eq!(last.sustain(None, other, allowed), None);
        assert_eq!(last.sustain(None, key, allowed), None);
        // `0` stands in for none, as before v1.4.
        assert_eq!(
            last.sustain(Some(sample.pose), key, 0),
            Some(sample.pose)
        );
        assert_eq!(last.sustain(None, key, 0), None);
    }

    /// The allowance's switch parses like the upstream one: 8 unless asked
    /// for another, at most 64.
    #[test]
    fn the_camera_miss_allowance_parses_its_value() {
        assert_eq!(parse_misses(None), 8);
        assert_eq!(parse_misses(Some("0")), 0);
        assert_eq!(parse_misses(Some(" 3 ")), 3);
        assert_eq!(parse_misses(Some("1000")), 64);
        assert_eq!(parse_misses(Some("no")), 8);
    }

    /// A pause drops the last good camera as a camera cut does.
    #[test]
    fn a_pause_drops_the_last_good_camera() {
        let sample = Sample::decode(&buffer_words(), [1920.0, 1080.0]).unwrap();
        let key = Key {
            render: [1920, 1080],
            vectors: [1920, 1080],
            display: [1920, 1080],
        };
        assert_eq!(sustained(Some(sample.pose), key), Some(sample.pose));
        clear();
        assert_eq!(sustained(None, key), None);
    }

    #[test]
    fn records_each_pose_once_and_marks_overflow() {
        let sample = Sample::decode(&buffer_words(), [1920.0, 1080.0]).unwrap();
        let mut candidates = Vec::new();
        remember(&mut candidates, sample);
        remember(&mut candidates, sample);
        assert_eq!(candidates, vec![sample]);
        for i in 1..=MAX_CANDIDATES {
            let mut other = sample;
            other.viewport[0] += i as f32;
            remember(&mut candidates, other);
        }
        assert_eq!(candidates.len(), MAX_CANDIDATES + 1);
        // Overflow stays marked: no sample is kept past the cap.
        let mut other = sample;
        other.pose.position = [1.0, 2.0, 3.0];
        remember(&mut candidates, other);
        assert_eq!(candidates.len(), MAX_CANDIDATES + 1);
        assert_eq!(unique_match(&candidates, [1920, 1080], [0.25, -0.375]), None);
    }

    #[test]
    fn warns_once_only_after_a_sustained_stretch_without_a_camera() {
        let mut warning = MissingCameraWarning::default();
        for _ in 1..WARNING_AFTER_UPSCALES {
            assert!(!warning.observe(false));
        }
        assert!(!warning.observe(true));
        for _ in 1..WARNING_AFTER_UPSCALES {
            assert!(!warning.observe(false));
        }
        assert!(warning.observe(false));
        assert!(!warning.observe(true));
        for _ in 0..WARNING_AFTER_UPSCALES {
            assert!(!warning.observe(false));
        }
    }
}
