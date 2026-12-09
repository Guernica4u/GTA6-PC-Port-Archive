//! Temporal reprojection resolve for the title's bypassed console TAA
//! (`VICTORY_TAA_REPROJECT`, **off by default**: the bypass stands).
//!
//! The title's own TAA is held at 0 while one of our upscalers answers
//! ([`crate::overlay::taa`], `VICTORY_KEEP_GAME_TAA` off), which leaves the
//! title's dither/stipple out of the picture -- the glass stripes went with it
//! -- but also leaves its temporal filter out. This is the pass that would put
//! temporal AA back without the console dither: it keeps the last resolved
//! picture, reprojects that history into this frame, clamps it to the current
//! picture's neighbourhood so movement does not ghost, and blends it in with a
//! small weight that falls off with motion and with the difference between the
//! two frames' jitter.
//!
//! # Where the inputs are (recon)
//!
//! - **The present path** (`host::present::Host::present_planes`) is handed the
//!   title's finished picture: one colour plane, or two (scene then interface)
//!   on the Series S profile. No depth buffer, no motion vectors, no camera.
//!   A depth-less reprojection of the finished picture would be a flat-depth
//!   guess; it is not attempted.
//! - **The FidelityFX bridge** (`victory_hle::modules::fidelityfx`) does have
//!   the title's depth (resource 1), motion vectors (resource 2), jitter,
//!   near/far and field of view, on the title's own command list. But that is
//!   the upscaler's dispatch, and FSR/DLSS already filter temporally from
//!   exactly those inputs: a second resolve there would blur twice. That is
//!   why the bypass exists at all.
//! - **The camera** the title hands nothing of directly; its velocity pass
//!   binds a 480-byte constant buffer the host already reads for FSR 4's frame
//!   generation (`crate::framegen::camera`): camera position, right/up/forward
//!   axes and the projection jitter. With the upscaler dispatch's near/far/fov,
//!   [`Camera::view_projection`] makes the current and previous world-to-clip
//!   matrices the reprojection needs -- so it can be derived without the title
//!   handing them over, and the history can be reprojected from camera data
//!   alone (no motion vectors), which is exact for rotation and approximate
//!   under translation (parallax at the wrong depth can ghost).
//!
//! # What is live in this slice
//!
//! The pass is **built, compiled and tested, not dispatched**: no code path in
//! this tree has a depth buffer to hand it while the title's TAA is bypassed
//! (see the recon above), and inventing one would be the dishonest version of
//! this item. What is here and covered by tests:
//!
//! - [`Reprojection`]: depth -> world -> clip reprojection from the current and
//!   previous camera matrices, with each frame's projection jitter removed from
//!   the current pixel and added back to the history sample.
//! - [`history_weight`], [`bounds`], [`variance_bounds`], [`clip`], [`blend`]:
//!   the neighbourhood clamp and the jitter-aware blend.
//! - [`Jitter`]: the Halton (2, 3) sub-pixel sequence.
//! - [`plan`] and [`MissingInputs`]: what runs with which inputs, and the
//!   fallback said once when depth is missing (the picture is left as it is).
//! - [`SHADER`] (an `8x8` compute shader, hand-written HLSL compiled by the
//!   system compiler through `crate::host::compile`, the path
//!   `crate::compose` and `crate::inplace` already take) and [`Resolve`], the
//!   root signature, pipeline and descriptor heap that record it on a command
//!   list.
//!
//! To make it live, a slice has to hand the pass the scene's colour **and its
//! depth** (the FidelityFX bridge is the only place that has both) *before* the
//! upscaler's own temporal filter, plus the previous frame's colour as history
//! and the camera matrices from `crate::framegen::camera` + the dispatch's
//! projection values; then the upscaler's input is the resolved picture. What
//! is missing is that hand-off, not the math or the shader.

use std::sync::OnceLock;

#[cfg(windows)]
use windows::Win32::Graphics::Direct3D12::{
    ID3D12DescriptorHeap, ID3D12Device, ID3D12GraphicsCommandList, ID3D12PipelineState,
    ID3D12Resource, ID3D12RootSignature,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

/// `VICTORY_TAA_REPROJECT`: the temporal reprojection resolve is asked for.
///
/// Off by default (unset, `0` or anything that is not a yes), so the run keeps
/// the TAA bypass as it is. `1`, `true`, `on`, `yes` turn it on -- and in this
/// slice that only makes the present path say once that the picture is left
/// as it is (the present path has no depth buffer; see the module doc).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_switch(std::env::var("VICTORY_TAA_REPROJECT").ok().as_deref()))
}

/// [`enabled`]'s rule on a switch's text: a default-off (opt-in) switch, so
/// only the usual yes forms turn it on, unlike the default-on `=0` rule of
/// `crate::switch::on`.
pub fn parse_switch(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        v == "1"
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("on")
            || v.eq_ignore_ascii_case("yes")
    })
}

// ---------------------------------------------------------------------------
// Matrices and camera
// ---------------------------------------------------------------------------

/// A 4x4 matrix in row-major order (`m[row][col]`), the layout the shader's
/// `row_major float4x4` root constants take (`constants`).
pub type Mat4 = [[f32; 4]; 4];

/// The 4x4 identity.
pub fn identity() -> Mat4 {
    let mut m = [[0.0; 4]; 4];
    for (i, row) in m.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    m
}

/// `a * b`: `b` applied first (`transform(multiply(a, b), v)` equals
/// `transform(a, transform(b, v))`).
pub fn multiply(a: Mat4, b: Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (col, out_cell) in out_row.iter_mut().enumerate() {
            *out_cell = (0..4).map(|k| a[row][k] * b[k][col]).sum();
        }
    }
    out
}

/// `m * v`.
pub fn transform(m: Mat4, v: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|row| (0..4).map(|k| m[row][k] * v[k]).sum())
}

/// `m`'s inverse, by Gauss-Jordan elimination with partial pivoting; `None`
/// for a singular or non-finite matrix.
pub fn inverse(m: Mat4) -> Option<Mat4> {
    let mut a = m;
    let mut inv = identity();
    for col in 0..4 {
        let mut pivot = col;
        for row in (col + 1)..4 {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        let d = a[pivot][col];
        if !d.is_finite() || d.abs() < 1e-9 {
            return None;
        }
        a.swap(pivot, col);
        inv.swap(pivot, col);
        for k in 0..4 {
            a[col][k] /= d;
            inv[col][k] /= d;
        }
        for row in 0..4 {
            if row == col {
                continue;
            }
            let f = a[row][col];
            if f != 0.0 {
                for k in 0..4 {
                    a[row][k] -= f * a[col][k];
                    inv[row][k] -= f * inv[col][k];
                }
            }
        }
    }
    Some(inv)
}

/// A right-handed perspective projection with Direct3D's clip-space depth
/// (`z` 0 at `near`, 1 at `far`), as the title's console pipeline uses.
pub fn perspective(fov_y_radians: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y_radians * 0.5).tan();
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), near * far / (near - far)],
        [0.0, 0.0, -1.0, 0.0],
    ]
}

/// The world-to-view matrix of a camera at `position` whose world-space axes
/// are `right`, `up` and `forward` (the direction it looks in), the form the
/// title's velocity-pass constant buffer keeps
/// (`crate::framegen::camera::Pose`) and from which the console's view matrix
/// is made.
pub fn view_from_pose(
    position: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
) -> Mat4 {
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    [
        [right[0], right[1], right[2], -dot(right, position)],
        [up[0], up[1], up[2], -dot(up, position)],
        [
            -forward[0],
            -forward[1],
            -forward[2],
            dot(forward, position),
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// A camera as the pass can know it: the pose the title's velocity pass keeps,
/// and the projection values the upscaler's dispatch carries (fov, near, far).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// World position.
    pub position: [f32; 3],
    /// World-space axes, as [`view_from_pose`] takes them.
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub forward: [f32; 3],
    /// Vertical field of view, radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Camera {
    /// The world-to-view matrix, [`view_from_pose`].
    pub fn view(&self) -> Mat4 {
        view_from_pose(self.position, self.right, self.up, self.forward)
    }

    /// The world-to-clip matrix for a picture of `aspect` (`width / height`).
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        multiply(
            perspective(self.fov_y, aspect, self.near, self.far),
            self.view(),
        )
    }
}

// ---------------------------------------------------------------------------
// Pixel <-> clip-space (with the frame's projection jitter)
// ---------------------------------------------------------------------------

/// How far the picture's projection may be nudged by, a frame's jitter, in
/// pixels: the Halton sequence spans `[-0.5, 0.5)`.
pub const JITTER_PIXELS: f32 = 0.5;

/// The clip-space `xy` of the sample at `pixel`, with the frame's sub-pixel
/// `jitter` removed: a pixel `j` beyond its centre was drawn through the
/// unjittered projection's pixel `pixel - j`.
pub fn ndc_from_pixel(pixel: [f32; 2], size: [u32; 2], jitter: [f32; 2]) -> [f32; 2] {
    let (width, height) = (size[0] as f32, size[1] as f32);
    [
        ((pixel[0] + 0.5 - jitter[0]) / width) * 2.0 - 1.0,
        1.0 - ((pixel[1] + 0.5 - jitter[1]) / height) * 2.0,
    ]
}

/// [`ndc_from_pixel`]'s inverse: where the unjittered clip-space point
/// `ndc_xy` lands in a picture drawn with `jitter` (Direct3D's pixel centres at
/// `+0.5`).
pub fn pixel_from_ndc(ndc_xy: [f32; 2], size: [u32; 2], jitter: [f32; 2]) -> [f32; 2] {
    let (width, height) = (size[0] as f32, size[1] as f32);
    [
        (ndc_xy[0] * 0.5 + 0.5) * width - 0.5 + jitter[0],
        (0.5 - ndc_xy[1] * 0.5) * height - 0.5 + jitter[1],
    ]
}

/// The world point under `pixel` at clip-space depth `ndc_z` (`0` at the near
/// plane, `1` at the far): the homogeneous undo of the projection, by
/// `inverse_view_projection`.
pub fn unproject(
    pixel: [f32; 2],
    ndc_z: f32,
    inverse_view_projection: Mat4,
    size: [u32; 2],
    jitter: [f32; 2],
) -> Option<[f32; 3]> {
    let ndc = ndc_from_pixel(pixel, size, jitter);
    let clip = [ndc[0], ndc[1], ndc_z, 1.0];
    let world = transform(inverse_view_projection, clip);
    (world[3].abs() > 1e-9).then(|| {
        [
            world[0] / world[3],
            world[1] / world[3],
            world[2] / world[3],
        ]
    })
}

/// Where the world point `world` lands in a picture of `size` drawn through
/// `view_projection` with `jitter`; `None` when it is behind the camera.
pub fn project(
    world: [f32; 3],
    view_projection: Mat4,
    size: [u32; 2],
    jitter: [f32; 2],
) -> Option<[f32; 2]> {
    let clip = transform(view_projection, [world[0], world[1], world[2], 1.0]);
    if clip[3] <= 1e-6 {
        return None;
    }
    Some(pixel_from_ndc(
        [clip[0] / clip[3], clip[1] / clip[3]],
        size,
        jitter,
    ))
}

/// Whether `pixel` lies in a picture of `size`.
pub fn on_screen(pixel: [f32; 2], size: [u32; 2]) -> bool {
    pixel[0] >= 0.0 && pixel[1] >= 0.0 && pixel[0] < size[0] as f32 && pixel[1] < size[1] as f32
}

// ---------------------------------------------------------------------------
// Reprojection
// ---------------------------------------------------------------------------

/// How one frame's history is found in the next: the two world-to-clip
/// matrices, and the projection jitter each frame was drawn with (pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reprojection {
    /// The frame being resolved: clip space -> world.
    pub current_inverse_view_projection: Mat4,
    /// The frame whose history is sampled: world -> clip space.
    pub previous_view_projection: Mat4,
    /// This frame's projection jitter, pixels.
    pub jitter: [f32; 2],
    /// The history frame's projection jitter, pixels.
    pub previous_jitter: [f32; 2],
}

impl Reprojection {
    /// From the two frames' world-to-clip matrices; `None` when the current
    /// one cannot be inverted.
    pub fn from_cameras(
        current_view_projection: Mat4,
        previous_view_projection: Mat4,
        jitter: [f32; 2],
        previous_jitter: [f32; 2],
    ) -> Option<Self> {
        Some(Self {
            current_inverse_view_projection: inverse(current_view_projection)?,
            previous_view_projection,
            jitter,
            previous_jitter,
        })
    }

    /// From two cameras ([`Camera`]) and the picture's size, as the pass would
    /// get them from the title's velocity pass and the upscaler's dispatch.
    pub fn from_camera_pair(
        current: &Camera,
        previous: &Camera,
        size: [u32; 2],
        jitter: [f32; 2],
        previous_jitter: [f32; 2],
    ) -> Option<Self> {
        let aspect = size[0] as f32 / size[1] as f32;
        Self::from_cameras(
            current.view_projection(aspect),
            previous.view_projection(aspect),
            jitter,
            previous_jitter,
        )
    }

    /// Where the sample under `pixel` was in the history frame, in pixels
    /// (bilinear sampling position, the jitter of both frames accounted for);
    /// `None` when it was behind the previous camera or off that picture.
    pub fn pixel(&self, pixel: [f32; 2], ndc_z: f32, size: [u32; 2]) -> Option<[f32; 2]> {
        let world = unproject(
            pixel,
            ndc_z,
            self.current_inverse_view_projection,
            size,
            self.jitter,
        )?;
        let clip = transform(
            self.previous_view_projection,
            [world[0], world[1], world[2], 1.0],
        );
        if clip[3] <= 1e-6 {
            return None;
        }
        let previous = pixel_from_ndc(
            [clip[0] / clip[3], clip[1] / clip[3]],
            size,
            self.previous_jitter,
        );
        on_screen(previous, size).then_some(previous)
    }

    /// [`Reprojection::pixel`] as a texture coordinate (`0..1`, sample it with
    /// clamp addressing); `None` as above.
    pub fn sample_uv(&self, pixel: [f32; 2], ndc_z: f32, size: [u32; 2]) -> Option<[f32; 2]> {
        self.pixel(pixel, ndc_z, size)
            .map(|p| [(p[0] + 0.5) / size[0] as f32, (p[1] + 0.5) / size[1] as f32])
    }
}

// ---------------------------------------------------------------------------
// History clamp and blend
// ---------------------------------------------------------------------------

/// The per-channel least and greatest of a pixel's current neighbourhood.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub least: [f32; 3],
    pub greatest: [f32; 3],
}

/// The min/max box of a current frame's neighbourhood (the pass uses the 3x3
/// around the pixel): history is clipped into it so movement does not ghost
/// stale colour in. An empty iterator has no box.
pub fn bounds(texels: impl IntoIterator<Item = [f32; 3]>) -> Option<Bounds> {
    let mut it = texels.into_iter();
    let first = it.next()?;
    let mut out = Bounds {
        least: first,
        greatest: first,
    };
    for c in it {
        for k in 0..3 {
            out.least[k] = out.least[k].min(c[k]);
            out.greatest[k] = out.greatest[k].max(c[k]);
        }
    }
    Some(out)
}

/// A variance clip box: the neighbourhood's mean and `k` standard deviations
/// around it per channel -- the usual tighter alternative to [`bounds`] for
/// antialiased edges, which the raw min/max box over-widens.
pub fn variance_bounds(texels: impl IntoIterator<Item = [f32; 3]>, k: f32) -> Option<Bounds> {
    let mut count = 0.0f32;
    let mut sum = [0.0f32; 3];
    let mut sum_sq = [0.0f32; 3];
    for c in texels {
        count += 1.0;
        for (channel, value) in c.iter().enumerate() {
            sum[channel] += value;
            sum_sq[channel] += value * value;
        }
    }
    if count == 0.0 {
        return None;
    }
    let mut out = Bounds {
        least: [0.0; 3],
        greatest: [0.0; 3],
    };
    for channel in 0..3 {
        let mean = sum[channel] / count;
        let variance = (sum_sq[channel] / count - mean * mean).max(0.0);
        let reach = k * variance.sqrt();
        out.least[channel] = mean - reach;
        out.greatest[channel] = mean + reach;
    }
    Some(out)
}

/// `history` clipped into `bounds`, per channel: the history colour is kept
/// where it could have come from this frame's neighbourhood, and pulled to the
/// nearest colour of it otherwise.
pub fn clip(history: [f32; 3], bounds: Bounds) -> [f32; 3] {
    std::array::from_fn(|k| history[k].clamp(bounds.least[k], bounds.greatest[k]))
}

/// The resolved colour: `weight` of the clipped history over the current
/// colour (`0` = the current picture alone, `1` = the history alone).
pub fn blend(current: [f32; 3], clipped_history: [f32; 3], weight: f32) -> [f32; 3] {
    let w = weight.clamp(0.0, 1.0);
    std::array::from_fn(|k| current[k] + (clipped_history[k] - current[k]) * w)
}

/// How fast the history's weight falls off with motion, in pixels: at rest the
/// history is fully trusted, a pixel per frame still 88%, eight pixels 37%.
pub const MOTION_FALLOFF_PX: f32 = 8.0;

/// The least history weight given to a clamped sample: a moving edge keeps a
/// little of the old frame (which is temporally stable) rather than flickering
/// between the two.
pub const MIN_HISTORY_WEIGHT: f32 = 0.05;

/// The sub-pixel jitter of the two frames whose colours the blend mixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jitter {
    /// The sequence is reset (a cut, a resize, the first frame): the history
    /// is not trusted and no offset is measured.
    Reset,
    /// The sequence's `sample`th offset from frame zero.
    Sample(u64),
}

impl Jitter {
    /// The offset in pixels, centred on the pixel (`[-0.5, 0.5)` each axis);
    /// `[0, 0]` for [`Jitter::Reset`], which adds no offset to measure.
    pub fn offset(self) -> [f32; 2] {
        match self {
            Jitter::Reset => [0.0, 0.0],
            Jitter::Sample(sample) => {
                let at = sample + 1;
                [radical_inverse(at, 2) - 0.5, radical_inverse(at, 3) - 0.5]
            }
        }
    }
}

/// The `index`th value of the Halton sequence in `base`: the digit reversal of
/// `index` in that base, in `[0, 1)`. [`Jitter`] is its (2, 3) pair centred on
/// zero -- the standard temporal-AA sequence, which spreads the sub-pixel
/// offsets evenly instead of cycling between a few positions.
pub fn radical_inverse(index: u64, base: u64) -> f32 {
    let (mut index, mut result, mut fraction) = (index, 0.0f32, 1.0f32 / base as f32);
    while index > 0 {
        result += (index % base) as f32 * fraction;
        index /= base;
        fraction /= base as f32;
    }
    result
}

/// The history weight for a pixel: `motion_px` is how far the reprojected
/// sample moved, `jitter_delta_px` how different the two frames' projection
/// jitter was. Both shrink the weight (`MIN_HISTORY_WEIGHT..=1`); the shader's
/// `history_weight_for` is this formula, kept in step by hand and checked by
/// `the_shader_holds_the_cpu_weights`.
pub fn history_weight(motion_px: f32, jitter_delta_px: f32) -> f32 {
    let decay = (-motion_px.max(0.0) / MOTION_FALLOFF_PX).exp();
    let base = MIN_HISTORY_WEIGHT + (1.0 - MIN_HISTORY_WEIGHT) * decay;
    let jitter_loss = 1.0 - (jitter_delta_px.max(0.0) / (2.0 * JITTER_PIXELS)).clamp(0.0, 0.5);
    (base * jitter_loss).clamp(MIN_HISTORY_WEIGHT, 1.0)
}

// ---------------------------------------------------------------------------
// The switch's plan and the fallback
// ---------------------------------------------------------------------------

/// Why the resolve is not run; the picture is left as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// `VICTORY_TAA_REPROJECT` is off (the default): the bypass stands.
    Off,
    /// The picture has no depth buffer to reproject it with.
    NoDepth,
    /// The first frame of a sequence: there is no history yet (the current
    /// picture becomes it, then the resolve runs).
    NoHistory,
}

impl Unavailable {
    /// The reason in words, for the one line the log gets.
    pub fn text(self) -> &'static str {
        match self {
            Unavailable::Off => "the switch is off",
            Unavailable::NoDepth => "the picture has no depth buffer",
            Unavailable::NoHistory => "there is no history yet (the first frame)",
        }
    }
}

/// What the pass would do with this frame's inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Run the resolve; `camera_only` when no motion vectors were handed over,
    /// so the history is reprojected from the camera matrices alone.
    Resolve { camera_only: bool },
    /// Leave the current output as it is ([`Unavailable`] says why).
    Leave(Unavailable),
}

/// What the pass would do: off stays off; depth is required for an honest
/// reprojection; without history the current picture is copied into it first;
/// motion vectors are a bonus, not a requirement (camera-only without them).
pub fn plan(switch: bool, has_depth: bool, has_history: bool, has_motion: bool) -> Plan {
    if !switch {
        return Plan::Leave(Unavailable::Off);
    }
    if !has_depth {
        return Plan::Leave(Unavailable::NoDepth);
    }
    if !has_history {
        return Plan::Leave(Unavailable::NoHistory);
    }
    Plan::Resolve {
        camera_only: !has_motion,
    }
}

/// Says the fallback once: a missing depth buffer leaves the picture as it is,
/// frame after frame, so it is worth one line, not one a frame.
#[derive(Default, Debug)]
pub struct MissingInputs {
    noted: bool,
}

impl MissingInputs {
    /// The reason to say now, once, or `None` when there is nothing new to say.
    /// [`Unavailable::Off`] and [`Unavailable::NoHistory`] are not worth a
    /// warning: one is the default, the other is the first frame.
    pub fn observe(&mut self, plan: Plan) -> Option<Unavailable> {
        match plan {
            Plan::Leave(Unavailable::NoDepth) if !self.noted => {
                self.noted = true;
                Some(Unavailable::NoDepth)
            }
            _ => None,
        }
    }
}

/// The present path's call (`host::present::Host::present_planes`): with the
/// switch off -- the default -- it does nothing at all. Asked for, it says
/// once why the resolve cannot run on the finished picture and leaves it as
/// it is. This is the whole of the pass's activation in this slice.
#[cfg(windows)]
pub fn present_gate(size: [u32; 2]) {
    if !enabled() {
        return;
    }
    static NOTED: OnceLock<()> = OnceLock::new();
    NOTED.get_or_init(|| {
        let mut missing = MissingInputs::default();
        let reason = missing.observe(plan(true, false, false, false));
        tracing::warn!(
            ?size,
            reason = reason.map_or("the resolve cannot run here", Unavailable::text),
            bypassing = crate::overlay::taa::bypassing(),
            "VICTORY_TAA_REPROJECT: the temporal reprojection resolve is not run on the present path \
             (it is handed the title's finished picture only: no depth buffer, no motion vectors, no \
             camera); the picture is left as it is"
        );
    });
}

// ---------------------------------------------------------------------------
// The shader
// ---------------------------------------------------------------------------

/// The compute group the shader runs as; a picture needs `ceil(size / 8)`
/// groups each way.
pub const GROUP: u32 = 8;

/// The pass's HLSL: one `8x8` compute group a pixel, sampling the current
/// picture and its 3x3 neighbourhood, recreating the world point from the
/// depth buffer through the current inverse view-projection, projecting it
/// with the previous one, and blending the clipped history in.
///
/// Hand-written and compiled by the system's compiler (FXC) through
/// `crate::host::compile`, as `crate::compose` and `crate::inplace` do; it is
/// not a translated console shader. The root constants' layout is
/// [`Reprojection`]'s matrices followed by `[width, height, jitter.x,
/// jitter.y]` and `[previous jitter.x, previous jitter.y, reset, 0]` (40
/// dwords). The weight formula is injected from [`MOTION_FALLOFF_PX`] and
/// [`MIN_HISTORY_WEIGHT`] so the two cannot drift.
pub const SHADER: &str = r#"
#define RS "RootConstants(num32BitConstants=40, b0), DescriptorTable(SRV(t0, numDescriptors=3)), DescriptorTable(UAV(u0)), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"
Texture2D<float4> scene : register(t0);
Texture2D<float4> history : register(t1);
Texture2D<float> depth : register(t2);
SamplerState linear_clamp : register(s0);
RWTexture2D<float4> resolved : register(u0);
cbuffer Params : register(b0) {
    row_major float4x4 current_inverse_view_projection;
    row_major float4x4 previous_view_projection;
    float4 size_and_jitter;       // width, height, this frame's jitter
    float4 previous_and_reset;    // the history frame's jitter, reset
};
float history_weight_for(float motion_px, float jitter_delta_px) {
    float decay = exp(-max(motion_px, 0.0) / MOTION_FALLOFF_PX);
    float base = HISTORY_FLOOR + (1.0 - HISTORY_FLOOR) * decay;
    float loss = 1.0 - clamp(max(jitter_delta_px, 0.0) / (2.0 * JITTER_PIXELS), 0.0, 0.5);
    return clamp(base * loss, HISTORY_FLOOR, 1.0);
}
[RootSignature(RS)]
[numthreads(GROUP, GROUP, 1)]
void resolve(uint3 id : SV_DispatchThreadID) {
    int2 size = int2(size_and_jitter.xy);
    int2 pixel = int2(id.xy);
    if (pixel.x >= size.x || pixel.y >= size.y) return;
    float4 current = scene.Load(int3(pixel, 0));
    // The current picture's 3x3 neighbourhood: the box the history is clipped into.
    float3 least = current.rgb;
    float3 greatest = current.rgb;
    [unroll] for (int dy = -1; dy <= 1; ++dy) {
        [unroll] for (int dx = -1; dx <= 1; ++dx) {
            int2 at = clamp(pixel + int2(dx, dy), int2(0, 0), size - 1);
            float3 c = scene.Load(int3(at, 0)).rgb;
            least = min(least, c);
            greatest = max(greatest, c);
        }
    }
    // Reset (the first frame, a cut, a resize): become the history.
    if (previous_and_reset.z != 0.0) {
        resolved[pixel] = current;
        return;
    }
    float2 jitter = size_and_jitter.zw;
    float2 centre = float2(pixel) + 0.5;
    float2 ndc = float2(
        (centre.x - jitter.x) * 2.0 / size_and_jitter.x - 1.0,
        1.0 - (centre.y - jitter.y) * 2.0 / size_and_jitter.y);
    float d = depth.Load(int3(pixel, 0));
    float4 world = mul(current_inverse_view_projection, float4(ndc, d, 1.0));
    if (abs(world.w) < 1e-9) { resolved[pixel] = current; return; }
    float4 previous = mul(previous_view_projection, float4(world.xyz / world.w, 1.0));
    if (previous.w <= 1e-6) { resolved[pixel] = current; return; }
    float2 previous_ndc = previous.xy / previous.w;
    if (abs(previous_ndc.x) > 1.0 || abs(previous_ndc.y) > 1.0) { resolved[pixel] = current; return; }
    float2 previous_pixel = float2(
        (previous_ndc.x * 0.5 + 0.5) * size_and_jitter.x - 0.5,
        (0.5 - previous_ndc.y * 0.5) * size_and_jitter.y - 0.5);
    float2 previous_uv = (previous_pixel + 0.5 + previous_and_reset.xy) / size_and_jitter.xy;
    float3 history_colour = history.SampleLevel(linear_clamp, previous_uv, 0).rgb;
    float3 clamped = clamp(history_colour, least, greatest);
    float weight = history_weight_for(length(previous_pixel - float2(pixel)), length(jitter - previous_and_reset.xy));
    resolved[pixel] = float4(lerp(current.rgb, clamped, weight), current.a);
}
"#;

/// [`SHADER`] with the group size and the weight constants injected: what is
/// compiled.
pub fn shader_source() -> String {
    format!(
        "#define GROUP {GROUP}\n#define MOTION_FALLOFF_PX {MOTION_FALLOFF_PX:.1}\n#define JITTER_PIXELS {JITTER_PIXELS:.1}\n#define HISTORY_FLOOR {MIN_HISTORY_WEIGHT:.2}\n{SHADER}"
    )
}

// ---------------------------------------------------------------------------
// The GPU pass (built and compiled here; not dispatched by this slice)
// ---------------------------------------------------------------------------

/// The parameters one resolve needs: the two frames' matrices and jitters of
/// [`Reprojection`], the picture's size, and whether the history is reset this
/// frame (then the current picture is written through to become it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolveParams {
    pub reprojection: Reprojection,
    /// The picture's size, pixels.
    pub size: [u32; 2],
    /// The history is stale (first frame, cut, resize): write the current
    /// picture through.
    pub reset: bool,
}

/// The shader's root constants: 40 dwords, the layout [`SHADER`] describes.
#[cfg(windows)]
fn constants(params: &ResolveParams) -> [u32; 40] {
    let mut words = [0u32; 40];
    let mut at = 0;
    for matrix in [
        params.reprojection.current_inverse_view_projection,
        params.reprojection.previous_view_projection,
    ] {
        for row in matrix {
            for value in row {
                words[at] = value.to_bits();
                at += 1;
            }
        }
    }
    let tail = [
        params.size[0] as f32,
        params.size[1] as f32,
        params.reprojection.jitter[0],
        params.reprojection.jitter[1],
        params.reprojection.previous_jitter[0],
        params.reprojection.previous_jitter[1],
        if params.reset { 1.0 } else { 0.0 },
        0.0,
    ];
    for (slot, value) in tail.into_iter().enumerate() {
        words[32 + slot] = value.to_bits();
    }
    words
}

/// The pass on the host device: its root signature, compute pipeline and the
/// descriptor heap its three views and one output live in.
#[cfg(windows)]
pub struct Resolve {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    heap: ID3D12DescriptorHeap,
    step: u32,
}

/// The resources one resolve reads and writes, with the formats their views
/// take. The caller keeps them alive, in the states named, and on the same
/// device the pass was made on:
/// - `scene`, `history`, `depth`: shader resources (`PIXEL_SHADER_RESOURCE` or
///   `NON_PIXEL_SHADER_RESOURCE`), `depth` a depth-format view of the depth
///   buffer;
/// - `resolved`: unordered access, not aliasing any of the three.
#[cfg(windows)]
pub struct Targets<'a> {
    pub scene: &'a ID3D12Resource,
    pub scene_format: DXGI_FORMAT,
    pub history: &'a ID3D12Resource,
    pub history_format: DXGI_FORMAT,
    pub depth: &'a ID3D12Resource,
    pub depth_format: DXGI_FORMAT,
    pub resolved: &'a ID3D12Resource,
    pub resolved_format: DXGI_FORMAT,
}

#[cfg(windows)]
impl Resolve {
    /// Compiles [`shader_source`] and makes the pass on the host device; `None`
    /// without a host GPU (then nothing changes, as everywhere here). The
    /// compilation is the same path the translate-time shaders' host forms
    /// take, so a shader the compiler rejects is named in the log.
    pub fn make() -> Option<Self> {
        use windows::Win32::Graphics::Direct3D12::*;
        let device = crate::external::host_device()?;
        let made = (|| -> windows::core::Result<Self> {
            let code = crate::host::compile(
                &shader_source(),
                windows::core::s!("resolve"),
                windows::core::s!("cs_5_1"),
            )?;
            // SAFETY: the root signature is the shader's own; plain object creation.
            unsafe {
                let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
                let pso =
                    device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: code.as_ptr().cast(),
                            BytecodeLength: code.len(),
                        },
                        ..Default::default()
                    })?;
                let heap: ID3D12DescriptorHeap =
                    device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: 4,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })?;
                let step =
                    device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                Ok(Self {
                    device,
                    root,
                    pso,
                    heap,
                    step,
                })
            }
        })()
        .inspect_err(|e| {
            tracing::warn!(
                error = %e,
                "VICTORY_TAA_REPROJECT: the resolve pass was not made; the picture is left as it is"
            )
        })
        .ok()?;
        tracing::info!(
            "VICTORY_TAA_REPROJECT: the temporal reprojection resolve is compiled and ready (it is not \
             dispatched until a slice hands it a depth buffer)"
        );
        Some(made)
    }

    /// Records one resolve on `list`: three shader reads, the output write and
    /// `ceil(size / 8)` groups each way. Leaves the list's compute root
    /// signature and pipeline as the pass's; the caller rebinds theirs after.
    pub fn record(
        &self,
        list: &ID3D12GraphicsCommandList,
        targets: &Targets<'_>,
        params: &ResolveParams,
    ) -> bool {
        use windows::Win32::Graphics::Direct3D12::*;
        let words = constants(params);
        // SAFETY: an open list; the views are made in this pass's own heap and
        // read no resource past what `targets` names; the caller keeps them
        // live and in the states the type documents.
        unsafe {
            let uav_barrier = || D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                ..Default::default()
            };
            list.ResourceBarrier(&[uav_barrier()]);
            let (cpu, gpu) = (
                self.heap.GetCPUDescriptorHandleForHeapStart(),
                self.heap.GetGPUDescriptorHandleForHeapStart(),
            );
            let at = |index: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu.ptr + (index * self.step) as usize,
            };
            let srv = |resource: &ID3D12Resource, format: DXGI_FORMAT, slot: u32| {
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MipLevels: 1,
                            ..Default::default()
                        },
                    },
                };
                self.device
                    .CreateShaderResourceView(Some(resource), Some(&desc), at(slot));
            };
            srv(targets.scene, targets.scene_format, 0);
            srv(targets.history, targets.history_format, 1);
            srv(targets.depth, targets.depth_format, 2);
            let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: targets.resolved_format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV {
                        ..Default::default()
                    },
                },
            };
            self.device.CreateUnorderedAccessView(
                targets.resolved,
                None::<&ID3D12Resource>,
                Some(&uav),
                at(3),
            );
            list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pso);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, gpu);
            list.SetComputeRootDescriptorTable(
                2,
                D3D12_GPU_DESCRIPTOR_HANDLE {
                    ptr: gpu.ptr + (3 * self.step) as u64,
                },
            );
            list.Dispatch(
                params.size[0].div_ceil(GROUP),
                params.size[1].div_ceil(GROUP),
                1,
            );
            list.ResourceBarrier(&[uav_barrier()]);
        }
        true
    }
}

/// The shader's reprojection and clamp reproduced on the CPU for one pixel
/// (used by the tests, and by any slice that wants to validate a frame's motion
/// before recording the pass): the history sample position and the resolved
/// colour. The shader and this are the same formula; keep them so.
#[cfg(test)]
fn resolve_pixel(
    current: [[f32; 3]; 9],
    history: impl Fn([f32; 2]) -> [f32; 3],
    pixel: [f32; 2],
    ndc_z: f32,
    reprojection: &Reprojection,
    size: [u32; 2],
) -> [f32; 3] {
    let here = current[4];
    let Some(previous) = reprojection.pixel(pixel, ndc_z, size) else {
        return here;
    };
    let Some(neighbourhood) = bounds(current) else {
        return here;
    };
    let uv = [
        (previous[0] + 0.5) / size[0] as f32,
        (previous[1] + 0.5) / size[1] as f32,
    ];
    let motion = ((previous[0] - pixel[0]).powi(2) + (previous[1] - pixel[1]).powi(2)).sqrt();
    let jitter_delta = ((reprojection.jitter[0] - reprojection.previous_jitter[0]).powi(2)
        + (reprojection.jitter[1] - reprojection.previous_jitter[1]).powi(2))
    .sqrt();
    blend(
        here,
        clip(history(uv), neighbourhood),
        history_weight(motion, jitter_delta),
    )
}

// ---------------------------------------------------------------------------
// Tests: no GPU, no title
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [u32; 2] = [1920, 1080];

    fn close(actual: f32, expected: f32, tolerance: f32) -> bool {
        (actual - expected).abs() <= tolerance
    }

    fn close2(actual: [f32; 2], expected: [f32; 2], tolerance: f32) -> bool {
        close(actual[0], expected[0], tolerance) && close(actual[1], expected[1], tolerance)
    }

    /// A camera at `position` looking along `forward` with `right` to its
    /// right; `up` is their cross product (normalised or not: the matrices only
    /// need to be invertible here).
    fn pose_camera(position: [f32; 3], forward: [f32; 3], right: [f32; 3]) -> Camera {
        let up = [
            right[1] * forward[2] - right[2] * forward[1],
            right[2] * forward[0] - right[0] * forward[2],
            right[0] * forward[1] - right[1] * forward[0],
        ];
        Camera {
            position,
            right,
            up,
            forward,
            fov_y: 1.0,
            near: 0.1,
            far: 1000.0,
        }
    }

    #[test]
    fn the_identity_and_a_perspective_invert_and_round_trip() {
        assert_eq!(inverse(identity()), Some(identity()));
        let vp = multiply(
            perspective(1.0, 16.0 / 9.0, 0.1, 1000.0),
            view_from_pose(
                [3.0, 4.0, 5.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, -1.0],
            ),
        );
        let back = inverse(vp).expect("a perspective view-projection inverts");
        let product = multiply(vp, back);
        for (row, want) in product.iter().enumerate() {
            for (col, value) in want.iter().enumerate() {
                let expected = if row == col { 1.0 } else { 0.0 };
                assert!(
                    close(*value, expected, 1e-4),
                    "row {row} col {col}: {value} vs {expected}"
                );
            }
        }
        // Depth: the near plane at 0, the far plane at 1 (Direct3D's clip space).
        let projection = perspective(1.0, 1.0, 0.1, 1000.0);
        let depth = |z_view: f32| {
            let clip = transform(projection, [0.0, 0.0, z_view, 1.0]);
            clip[2] / clip[3]
        };
        assert!(close(depth(-0.1), 0.0, 1e-5), "near");
        assert!(close(depth(-1000.0), 1.0, 1e-5), "far");
        // A singular matrix has no inverse.
        assert_eq!(
            inverse([
                [1.0, 2.0, 3.0, 4.0],
                [1.0, 2.0, 3.0, 4.0],
                [0.0; 4],
                [0.0; 4]
            ]),
            None
        );
    }

    #[test]
    fn depth_to_world_to_clip_takes_a_point_back_to_its_own_picture() {
        let camera = pose_camera([10.0, 20.0, -5.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]);
        let vp = camera.view_projection(SIZE[0] as f32 / SIZE[1] as f32);
        let back = inverse(vp).unwrap();
        for world in [[10.0, 20.0, -25.0], [13.0, 17.0, -40.0], [8.5, 22.0, -60.0]] {
            let pixel = project(world, vp, SIZE, [0.0, 0.0]).expect("in front of the camera");
            assert!(on_screen(pixel, SIZE), "{world:?} at {pixel:?}");
            let clip = transform(vp, [world[0], world[1], world[2], 1.0]);
            let ndc_z = clip[2] / clip[3];
            let round_trip = unproject(pixel, ndc_z, back, SIZE, [0.0, 0.0]).unwrap();
            for k in 0..3 {
                assert!(
                    close(round_trip[k], world[k], 0.01),
                    "{world:?} -> {round_trip:?}"
                );
            }
        }
    }

    #[test]
    fn the_projection_jitter_is_taken_out_of_the_current_pixel_and_added_to_the_history() {
        let vp =
            pose_camera([0.0; 3], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]).view_projection(16.0 / 9.0);
        let pixel = [800.0, 400.0];
        let ndc_z = 0.4;
        // The same camera and the same jitter: the history sample is the pixel itself.
        let same = Reprojection::from_cameras(vp, vp, [0.25, -0.375], [0.25, -0.375]).unwrap();
        assert!(close2(same.pixel(pixel, ndc_z, SIZE).unwrap(), pixel, 1e-2));
        // Equal cameras, different jitter: the history pixel moves by the difference.
        let shifted = Reprojection::from_cameras(vp, vp, [0.25, -0.375], [0.0, 0.0]).unwrap();
        let moved = shifted.pixel(pixel, ndc_z, SIZE).unwrap();
        assert!(
            close2(moved, [pixel[0] - 0.25, pixel[1] + 0.375], 0.01),
            "{moved:?}"
        );
        // A pixel's clip-space undo is where the unjittered projection put it.
        assert!(close2(
            ndc_from_pixel([0.25, -0.375], SIZE, [0.25, -0.375]),
            ndc_from_pixel([0.0, 0.0], SIZE, [0.0, 0.0]),
            1e-6
        ));
        assert!(close2(
            pixel_from_ndc(
                ndc_from_pixel(pixel, SIZE, [0.25, -0.375]),
                SIZE,
                [0.25, -0.375]
            ),
            pixel,
            1e-3
        ));
    }

    #[test]
    fn a_point_projected_through_the_current_camera_reprojects_where_the_previous_camera_saw_it() {
        let size = [1280u32, 720u32];
        let current = pose_camera([0.0, 2.0, 0.0], [0.2, 0.0, -1.0], [1.0, 0.0, 0.0]);
        let previous = pose_camera([0.5, 2.1, 0.2], [0.19, 0.01, -1.0], [1.0, 0.0, 0.0]);
        let jitter = [0.25, -0.25];
        let previous_jitter = [-0.25, 0.25];
        let reprojection =
            Reprojection::from_camera_pair(&current, &previous, size, jitter, previous_jitter)
                .expect("both cameras invert");
        let aspect = size[0] as f32 / size[1] as f32;
        let (current_vp, previous_vp) = (
            current.view_projection(aspect),
            previous.view_projection(aspect),
        );
        for world in [[1.0, 1.5, -12.0], [-3.0, 2.4, -8.0], [0.4, 1.8, -30.0]] {
            let here = project(world, current_vp, size, jitter).unwrap();
            let clip = transform(current_vp, [world[0], world[1], world[2], 1.0]);
            let there = project(world, previous_vp, size, previous_jitter).unwrap();
            let found = reprojection.pixel(here, clip[2] / clip[3], size);
            assert!(
                found.is_some_and(|found| close2(found, there, 0.1)),
                "{world:?}: {found:?} vs {there:?}"
            );
            let uv = reprojection
                .sample_uv(here, clip[2] / clip[3], size)
                .unwrap();
            let want = [
                (there[0] + 0.5) / size[0] as f32,
                (there[1] + 0.5) / size[1] as f32,
            ];
            assert!(close2(uv, want, 1e-3), "{uv:?} vs {want:?}");
        }
        // A history camera looking the other way: the point is behind it, so
        // there is no sample and the current pixel stands alone.
        let backward = pose_camera([0.0; 3], [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0]);
        let reversed =
            Reprojection::from_camera_pair(&current, &backward, size, [0.0; 2], [0.0; 2]).unwrap();
        let world = [1.0, 1.5, -12.0];
        let here = project(world, current_vp, size, [0.0; 2]).unwrap();
        let clip = transform(current_vp, [world[0], world[1], world[2], 1.0]);
        assert_eq!(reversed.pixel(here, clip[2] / clip[3], size), None);
    }

    #[test]
    fn a_point_behind_the_camera_does_not_project() {
        let vp = pose_camera([0.0; 3], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]).view_projection(1.0);
        assert_eq!(project([0.0, 0.0, 5.0], vp, SIZE, [0.0, 0.0]), None);
        assert!(!on_screen([-1.0, 0.0], SIZE));
        assert!(on_screen([1919.0, 1079.0], SIZE));
        assert!(!on_screen([1920.0, 1079.0], SIZE));
    }

    #[test]
    fn the_neighbourhood_bounds_and_the_clip_hold_history_in_the_current_picture() {
        let mut texels = [[0.2, 0.4, 0.6]; 9];
        texels[0] = [0.9, 0.1, 0.3];
        texels[8] = [0.0, 0.8, 0.5];
        let Bounds { least, greatest } = bounds(texels).unwrap();
        assert_eq!(least, [0.0, 0.1, 0.3]);
        assert_eq!(greatest, [0.9, 0.8, 0.6]);
        assert_eq!(
            clip([0.2, 0.4, 0.6], Bounds { least, greatest }),
            [0.2, 0.4, 0.6]
        );
        assert_eq!(
            clip([0.95, 0.05, 0.4], Bounds { least, greatest }),
            [0.9, 0.1, 0.4]
        );
        assert_eq!(
            clip([0.5, 0.95, 0.1], Bounds { least, greatest }),
            [0.5, 0.8, 0.3]
        );
        // A flat neighbourhood clips everything to itself: no ghost can survive.
        let flat = bounds([[0.3, 0.3, 0.3]; 9]).unwrap();
        assert_eq!(clip([1.0, 1.0, 1.0], flat), [0.3; 3]);
        assert_eq!(bounds(std::iter::empty()), None);
        // The variance box: the mean, and a reach of k standard deviations.
        let samples = [[0.4, 0.4, 0.4], [0.6, 0.6, 0.6]];
        let v = variance_bounds(samples, 1.0).unwrap();
        for k in 0..3 {
            assert!(close(v.least[k], 0.4, 1e-5), "{v:?}");
            assert!(close(v.greatest[k], 0.6, 1e-5), "{v:?}");
        }
        assert_eq!(variance_bounds(std::iter::empty(), 1.0), None);
    }

    #[test]
    fn the_blend_is_the_current_picture_at_zero_and_the_history_at_one() {
        let current = [0.1, 0.2, 0.3];
        let history = [0.9, 0.8, 0.7];
        let at_zero = blend(current, history, 0.0);
        let at_one = blend(current, history, 1.0);
        assert_eq!(at_zero, current);
        for k in 0..3 {
            assert!(close(at_one[k], history[k], 1e-6), "at one: {at_one:?}");
        }
        let half = blend(current, history, 0.5);
        for k in 0..3 {
            assert!(close(half[k], (current[k] + history[k]) * 0.5, 1e-6));
        }
        // The weight is clamped: no negative or over-one history.
        assert_eq!(blend(current, history, -1.0), current);
        let over = blend(current, history, 2.0);
        for k in 0..3 {
            assert!(close(over[k], history[k], 1e-6));
        }
    }

    #[test]
    fn the_history_weight_is_full_at_rest_and_falls_with_motion_and_jitter() {
        assert!(close(history_weight(0.0, 0.0), 1.0, 1e-6));
        // A still pixel stays near the old value; moving pixels trust it less.
        let mut last = 1.0;
        for motion in [0.0, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 64.0] {
            let weight = history_weight(motion, 0.0);
            assert!(weight <= last + 1e-6, "motion {motion}: {weight} > {last}");
            assert!(
                (MIN_HISTORY_WEIGHT..=1.0).contains(&weight),
                "motion {motion}: {weight}"
            );
            last = weight;
        }
        let one_falloff = MIN_HISTORY_WEIGHT + (1.0 - MIN_HISTORY_WEIGHT) * (-1.0f32).exp();
        assert!(close(
            history_weight(MOTION_FALLOFF_PX, 0.0),
            one_falloff,
            1e-5
        ));
        assert!(close(history_weight(1e6, 0.0), MIN_HISTORY_WEIGHT, 1e-6));
        // Jitter just makes the sample a little less certain, never more.
        for jitter in [0.0, 0.25, 0.5, 1.0] {
            assert!(history_weight(2.0, jitter) <= history_weight(2.0, 0.0) + 1e-6);
            assert!(history_weight(2.0, jitter) >= MIN_HISTORY_WEIGHT);
        }
        assert!(history_weight(0.0, 2.0 * JITTER_PIXELS) >= MIN_HISTORY_WEIGHT);
    }

    #[test]
    fn the_jitter_sequence_is_the_halton_pairs_centred_on_the_pixel_and_does_not_repeat() {
        assert_eq!(Jitter::Reset.offset(), [0.0, 0.0]);
        let offsets: Vec<[f32; 2]> = (0..16)
            .map(|sample| Jitter::Sample(sample).offset())
            .collect();
        for offset in &offsets {
            for value in offset {
                assert!(
                    (-JITTER_PIXELS..JITTER_PIXELS).contains(value),
                    "{offset:?}"
                );
            }
        }
        assert!(close(offsets[0][0], 0.5 - 0.5, 1e-6), "{:?}", offsets[0]);
        assert!(
            close(offsets[0][1], 1.0 / 3.0 - 0.5, 1e-6),
            "{:?}",
            offsets[0]
        );
        // 16 frames of two different bases: every pair is its own offset.
        for i in 0..offsets.len() {
            for j in (i + 1)..offsets.len() {
                assert!(
                    offsets[i][0] != offsets[j][0] || offsets[i][1] != offsets[j][1],
                    "frame {i} and {j} share {:?}",
                    offsets[i]
                );
            }
        }
        // Centred: a sequence of 64 frames averages out to the pixel centre.
        let sum = offsets
            .iter()
            .fold([0.0f32; 2], |sum, o| [sum[0] + o[0], sum[1] + o[1]]);
        let mean = [sum[0] / offsets.len() as f32, sum[1] / offsets.len() as f32];
        assert!(
            mean[0].abs() < 0.05 && mean[1].abs() < 0.05,
            "the sequence drifts: {mean:?}"
        );
        // The reference digits: radical inverse base 2 and 3.
        assert!(close(radical_inverse(1, 2), 0.5, 1e-6));
        assert!(close(radical_inverse(2, 2), 0.25, 1e-6));
        assert!(close(radical_inverse(3, 2), 0.75, 1e-6));
        assert!(close(radical_inverse(1, 3), 1.0 / 3.0, 1e-6));
        assert!(close(radical_inverse(3, 3), 1.0 / 9.0, 1e-6));
    }

    #[test]
    fn the_switch_is_opt_in_and_off_unless_asked_for() {
        assert!(!parse_switch(None));
        for off in ["", "0", "false", "off", "no", "2", "1x", "truex", " 0 "] {
            assert!(!parse_switch(Some(off)), "{off:?} keeps the bypass");
        }
        for on in ["1", " 1 ", "true", "TRUE", "on", "On", "yes", "YES"] {
            assert!(parse_switch(Some(on)), "{on:?} asks for the pass");
        }
    }

    #[test]
    fn the_plan_needs_depth_turns_motion_vectors_into_camera_only_and_leaves_the_picture_alone_otherwise()
     {
        // Off (the default): the bypass's own output, untouched.
        assert_eq!(plan(false, true, true, true), Plan::Leave(Unavailable::Off));
        assert_eq!(
            plan(false, false, false, false),
            Plan::Leave(Unavailable::Off)
        );
        // Asked for without a depth buffer: nothing to reproject with.
        assert_eq!(
            plan(true, false, true, true),
            Plan::Leave(Unavailable::NoDepth)
        );
        // The first frame: the picture becomes the history.
        assert_eq!(
            plan(true, true, false, true),
            Plan::Leave(Unavailable::NoHistory)
        );
        // With depth and history: motion vectors when there are any, else the camera alone.
        assert_eq!(
            plan(true, true, true, true),
            Plan::Resolve { camera_only: false }
        );
        assert_eq!(
            plan(true, true, true, false),
            Plan::Resolve { camera_only: true }
        );
    }

    #[test]
    fn the_fallback_is_said_once_and_only_for_the_missing_depth_buffer() {
        let mut missing = MissingInputs::default();
        assert_eq!(missing.observe(plan(false, true, true, true)), None);
        assert_eq!(missing.observe(plan(true, true, false, true)), None);
        assert_eq!(missing.observe(plan(true, true, true, false)), None);
        assert_eq!(
            missing.observe(plan(true, false, true, true)),
            Some(Unavailable::NoDepth)
        );
        // Said once: the frames after it are silent.
        assert_eq!(missing.observe(plan(true, false, true, true)), None);
        assert_eq!(missing.observe(plan(true, false, true, true)), None);
        assert_eq!(
            Unavailable::NoDepth.text(),
            "the picture has no depth buffer"
        );
    }

    #[test]
    fn the_resolve_pixel_matches_the_clamp_and_blend_on_a_synthetic_picture() {
        // A still camera, so the history sample is the pixel itself, and a
        // current 3x3 whose box is [0.3, 0.4, 0.4]..[0.7, 0.6, 0.6].
        let camera = pose_camera([0.0; 3], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]);
        let vp = camera.view_projection(SIZE[0] as f32 / SIZE[1] as f32);
        let reprojection = Reprojection::from_cameras(vp, vp, [0.0, 0.0], [0.0, 0.0]).unwrap();
        let mut current = [[0.5, 0.5, 0.5]; 9];
        current[0] = [0.3, 0.6, 0.4];
        current[8] = [0.7, 0.4, 0.6];
        let pixel = [640.0, 360.0];
        let ndc_z = 0.5;
        // Stale history far outside the box: clipped into it, then blended at full weight.
        let stale = resolve_pixel(
            current,
            |_| [1.0, 0.0, 0.0],
            pixel,
            ndc_z,
            &reprojection,
            SIZE,
        );
        let want = clip([1.0, 0.0, 0.0], bounds(current).unwrap());
        assert!(
            close2([stale[0], stale[1]], [want[0], want[1]], 1e-5),
            "{stale:?}"
        );
        // History inside the box: the still frame trusts it fully.
        let same = resolve_pixel(
            current,
            |_| [0.4, 0.6, 0.5],
            pixel,
            ndc_z,
            &reprojection,
            SIZE,
        );
        assert!(close2([same[0], same[1]], [0.4, 0.6], 1e-5), "{same:?}");
        // No history in front of the previous camera: the current pixel stands alone.
        let backward = pose_camera([0.0; 3], [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0]);
        let reversed =
            Reprojection::from_camera_pair(&camera, &backward, SIZE, [0.0; 2], [0.0; 2]).unwrap();
        let alone = resolve_pixel(current, |_| [1.0, 1.0, 1.0], pixel, ndc_z, &reversed, SIZE);
        assert_eq!(alone, current[4]);
    }

    /// The shader compiles through the system compiler, the same call the
    /// host's own passes make: no device needed.
    #[cfg(windows)]
    #[test]
    fn the_resolve_shader_compiles() {
        let code = crate::host::compile(
            &shader_source(),
            windows::core::s!("resolve"),
            windows::core::s!("cs_5_1"),
        )
        .expect("the reprojection resolve compiles");
        assert!(!code.is_empty());
    }

    /// The root constants are the shader's: the two matrices row by row, then
    /// the size, the two jitters and the reset flag.
    #[cfg(windows)]
    #[test]
    fn the_root_constants_carry_the_matrices_and_the_jitter() {
        let row = |base: usize| {
            std::array::from_fn(|row| std::array::from_fn(|col| (base + row * 4 + col) as f32))
        };
        let reprojection = Reprojection {
            current_inverse_view_projection: row(0),
            previous_view_projection: row(100),
            jitter: [0.25, -0.375],
            previous_jitter: [-0.5, 0.125],
        };
        let params = ResolveParams {
            reprojection,
            size: [1920, 1080],
            reset: true,
        };
        let words = constants(&params);
        let f = |i: usize| f32::from_bits(words[i]);
        for i in 0..16 {
            assert_eq!(f(i), i as f32);
            assert_eq!(f(16 + i), (100 + i) as f32);
        }
        assert_eq!(f(32), 1920.0);
        assert_eq!(f(33), 1080.0);
        assert_eq!(f(34), 0.25);
        assert_eq!(f(35), -0.375);
        assert_eq!(f(36), -0.5);
        assert_eq!(f(37), 0.125);
        assert_eq!(f(38), 1.0);
    }

    /// The pass builds on a real host device when this PC has one (skipped
    /// otherwise, like `lightprobe`'s). It is not dispatched: this slice has no
    /// depth buffer to give it.
    #[cfg(windows)]
    #[test]
    fn the_resolve_pass_builds_on_the_host_device() {
        let Some(_pass) = Resolve::make() else {
            eprintln!("skipping the resolve pipeline: no host D3D12 device");
            return;
        };
    }

    /// The CPU weight and the shader's are the same formula: the injected
    /// constants and the terms are all in the compiled source.
    #[test]
    fn the_shader_holds_the_cpu_weights() {
        let source = shader_source();
        assert!(source.contains(&format!("MOTION_FALLOFF_PX {MOTION_FALLOFF_PX:.1}")));
        assert!(source.contains(&format!("HISTORY_FLOOR {MIN_HISTORY_WEIGHT:.2}")));
        assert!(source.contains(&format!("JITTER_PIXELS {JITTER_PIXELS:.1}")));
        assert!(
            source.contains("float history_weight_for(float motion_px, float jitter_delta_px)")
        );
        assert!(source.contains("clamp(base * loss, HISTORY_FLOOR, 1.0)"));
        assert!(source.contains("[numthreads(GROUP, GROUP, 1)]"));
        assert!(source.contains("RootConstants(num32BitConstants=40, b0)"));
    }
}
