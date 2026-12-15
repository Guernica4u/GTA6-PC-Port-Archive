//! Shared frame-generation provider selection, multiplier parsing, and camera
//! projection math used by D3D12 frame-generation backends (AMD FSR, Intel XeFG,
//! and Apex NR).

use std::sync::OnceLock;

/// Minimum supported frame-generation display multiplier (1 generated frame per real frame).
pub const MIN_MULTIPLIER: u32 = 2;
/// Maximum supported frame-generation display multiplier (5 generated frames per real frame).
pub const MAX_MULTIPLIER: u32 = 6;

/// Active frame-generation provider selected by `VICTORY_FRAMEGEN_PROVIDER`
/// (with backwards-compatible fallback to `VICTORY_FIDELITYFX_FRAMEGEN=1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameGenProvider {
    #[default]
    Off,
    /// AMD FidelityFX Frame Generation (`amd_fidelityfx_framegeneration_dx12.dll`).
    Fsr,
    /// Intel XeSS Frame Generation (`libxess_fg.dll` + `libxell.dll`).
    Xefg,
    /// Apex Neural Rendering Frame Generation (`nvngx_dlssg.dll`, 2×–6×).
    Apex,
}

impl FrameGenProvider {
    /// Parses a provider name (`off`, `fsr`, `xefg`, `apex` and common aliases).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "0" | "off" | "none" | "disabled" => Some(Self::Off),
            "1" | "fsr" | "fsr3" | "fsr4" | "ffx" | "amd" | "fidelityfx" => Some(Self::Fsr),
            "xefg" | "xess" | "xess-fg" | "xess_fg" | "intel" => Some(Self::Xefg),
            "apex" | "apex-nr" | "apex_nr" | "anr" => Some(Self::Apex),
            _ => None,
        }
    }

    /// Resolves the provider from `VICTORY_FRAMEGEN_PROVIDER` and legacy
    /// `VICTORY_FIDELITYFX_FRAMEGEN` environment values.
    ///
    /// Explicit `VICTORY_FRAMEGEN_PROVIDER` always takes precedence (including
    /// `off` to suppress legacy `VICTORY_FIDELITYFX_FRAMEGEN=1`).
    pub fn resolve(provider_env: Option<&str>, legacy_ffx_fg: Option<&str>) -> Self {
        if let Some(raw) = provider_env.map(str::trim).filter(|s| !s.is_empty()) {
            return Self::parse(raw).unwrap_or(Self::Off);
        }
        if legacy_ffx_fg.map(str::trim) == Some("1") {
            Self::Fsr
        } else {
            Self::Off
        }
    }

    /// Reads the configured provider from the process environment (cached once).
    pub fn from_env() -> Self {
        static PROVIDER: OnceLock<FrameGenProvider> = OnceLock::new();
        *PROVIDER.get_or_init(|| {
            let provider = std::env::var("VICTORY_FRAMEGEN_PROVIDER").ok();
            let legacy = std::env::var("VICTORY_FIDELITYFX_FRAMEGEN").ok();
            if let Some(raw) = provider.as_deref().map(str::trim).filter(|s| !s.is_empty())
                && Self::parse(raw).is_none()
            {
                eprintln!(
                    "VIctory: VICTORY_FRAMEGEN_PROVIDER={raw:?} ignored (expected off, fsr, xefg, or apex)"
                );
            }
            Self::resolve(provider.as_deref(), legacy.as_deref())
        })
    }

    /// Canonical lowercase name for logs and config.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fsr => "fsr",
            Self::Xefg => "xefg",
            Self::Apex => "apex",
        }
    }

    /// Whether this provider runs on the direct presentation pipeline instead of
    /// a DXGI proxy swap chain.
    pub const fn uses_direct_pipeline(self, fsr_direct_switch: bool) -> bool {
        match self {
            Self::Fsr => fsr_direct_switch,
            Self::Apex => true,
            Self::Xefg | Self::Off => false,
        }
    }
}

/// Parses `VICTORY_FRAMEGEN_MULTIPLIER` (`2`..=`6`, optional trailing `x`/`X`).
/// Returns `2` when unset or invalid.
pub fn parse_multiplier(raw: Option<&str>) -> u32 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return MIN_MULTIPLIER;
    };
    let digits = text.strip_suffix(['x', 'X']).unwrap_or(text).trim();
    match digits.parse::<u32>() {
        Ok(v) => v.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER),
        Err(_) => MIN_MULTIPLIER,
    }
}

/// Reads the requested frame-generation multiplier (`2..=6`) from the process
/// environment (cached once).
pub fn multiplier_from_env() -> u32 {
    static MULT: OnceLock<u32> = OnceLock::new();
    *MULT.get_or_init(|| {
        let raw = std::env::var("VICTORY_FRAMEGEN_MULTIPLIER").ok();
        let resolved = parse_multiplier(raw.as_deref());
        if let Some(text) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let digits = text.strip_suffix(['x', 'X']).unwrap_or(text).trim();
            match digits.parse::<u32>() {
                Ok(v) if v != resolved => eprintln!(
                    "VIctory: VICTORY_FRAMEGEN_MULTIPLIER={v} clamped to {resolved} (2..=6)"
                ),
                Err(_) => eprintln!(
                    "VIctory: VICTORY_FRAMEGEN_MULTIPLIER={text:?} ignored (expected 2..=6)"
                ),
                _ => {}
            }
        }
        resolved
    })
}

/// Number of generated frames per rendered frame for `multiplier`, bounded by
/// the active backend's reported `max_supported_generated` (`1..=5`).
pub fn generated_per_real(multiplier: u32, max_supported_generated: u32) -> u32 {
    let want = multiplier
        .clamp(MIN_MULTIPLIER, MAX_MULTIPLIER)
        .saturating_sub(1);
    want.clamp(1, max_supported_generated.max(1))
}

/// Row-major 4×4 single-precision matrix (`m[row][col]`).
pub type M4 = [[f32; 4]; 4];

/// 4×4 identity matrix.
pub const IDENTITY: M4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// Flattens a row-major `M4` into a 16-element `[f32; 16]` array.
pub fn flatten(m: &M4) -> [f32; 16] {
    [
        m[0][0], m[0][1], m[0][2], m[0][3], m[1][0], m[1][1], m[1][2], m[1][3], m[2][0], m[2][1],
        m[2][2], m[2][3], m[3][0], m[3][1], m[3][2], m[3][3],
    ]
}

/// Row-major matrix product `a * b`.
pub fn mul_4x4(a: &M4, b: &M4) -> M4 {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            let mut sum = 0.0f64;
            for k in 0..4 {
                sum += f64::from(a[i][k]) * f64::from(b[k][j]);
            }
            out[i][j] = sum as f32;
        }
    }
    out
}

/// Inverts a 4×4 matrix via Gauss-Jordan elimination in `f64`.
/// Returns `None` if singular.
pub fn invert_4x4(m: &M4) -> Option<M4> {
    let mut a = [[0.0f64; 8]; 4];
    for i in 0..4 {
        for j in 0..4 {
            a[i][j] = f64::from(m[i][j]);
        }
        a[i][4 + i] = 1.0;
    }
    for c in 0..4 {
        let p = (c..4).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        let d = a[c][c];
        for v in &mut a[c] {
            *v /= d;
        }
        for r in 0..4 {
            if r != c {
                let f = a[r][c];
                let pivot_row = a[c];
                for (v, x) in a[r].iter_mut().zip(pivot_row) {
                    *v -= f * x;
                }
            }
        }
    }
    let mut r = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            r[i][j] = a[i][4 + j] as f32;
        }
    }
    Some(r)
}

/// Orders clip-plane distances strictly as `(near, far)` with `near < far`.
///
/// With inverted depth, the title passes its far distance in the near slot
/// (`near = 10000`, `far = 0.15`). Ordering by positive distance restores
/// `(0.15, 10000.0)` so projection and reprojection matrices keep real parallax.
/// Non-positive distances are treated as an infinite far plane.
pub fn planes(a: f32, b: f32) -> Option<(f32, f32)> {
    let distance = |d: f32| {
        if d.is_finite() && d > 0.0 {
            d
        } else {
            f32::INFINITY
        }
    };
    let (a, b) = (distance(a), distance(b));
    let near = a.min(b);
    near.is_finite().then(|| (near, a.max(b)))
}

/// Left-handed D3D12 perspective projection matrix (row-vector convention:
/// `v_clip = v_view * M`; view +X right, +Y up, +Z forward; depth `[0, 1]`
/// standard or `[1, 0]` inverted).
pub fn view_to_clip(
    fov_y_rad: f32,
    aspect: f32,
    near: f32,
    far: f32,
    inverted: bool,
    infinite: bool,
) -> M4 {
    let ys = 1.0 / (fov_y_rad * 0.5).tan();
    let xs = ys / aspect;
    let infinite = infinite || !far.is_finite() || far <= near;
    let (a, b) = match (inverted, infinite) {
        (false, false) => (far / (far - near), -near * far / (far - near)),
        (true, false) => (near / (near - far), -far * near / (near - far)),
        (false, true) => (1.0, -near),
        (true, true) => (0.0, near),
    };
    [
        [xs, 0.0, 0.0, 0.0],
        [0.0, ys, 0.0, 0.0],
        [0.0, 0.0, a, 1.0],
        [0.0, 0.0, b, 0.0],
    ]
}

/// Camera-to-world matrix from `[position, up, right, forward]`, subtracting
/// `origin` from position to preserve `f32` precision across large world coordinates.
pub fn view_to_world(camera: &[[f32; 3]; 4], origin: [f32; 3]) -> M4 {
    let [pos, up, right, fwd] = *camera;
    [
        [right[0], right[1], right[2], 0.0],
        [up[0], up[1], up[2], 0.0],
        [fwd[0], fwd[1], fwd[2], 0.0],
        [
            pos[0] - origin[0],
            pos[1] - origin[1],
            pos[2] - origin[2],
            1.0,
        ],
    ]
}

/// World-to-view matrix (row-vector convention) from `[position, up, right, forward]`,
/// relative to `origin`.
pub fn world_to_view(camera: &[[f32; 3]; 4], origin: [f32; 3]) -> M4 {
    invert_4x4(&view_to_world(camera, origin)).unwrap_or(IDENTITY)
}

/// Per-frame camera state needed to derive projection and inter-frame
/// reprojection matrices for frame-generation backends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSnapshot {
    /// `[position, up, right, forward]` in world space, when known.
    pub basis: Option<[[f32; 3]; 4]>,
    pub near: f32,
    pub far: f32,
    pub fov_rad: f32,
    pub depth_inverted: bool,
    pub depth_infinite: bool,
}

/// Derived per-frame projection and reprojection matrices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraMatrices {
    pub world_to_view: M4,
    pub view_to_clip: M4,
    pub clip_to_view: M4,
    pub clip_to_prev_clip: M4,
    pub prev_clip_to_clip: M4,
}

pub const IDENTITY_MATRICES: CameraMatrices = CameraMatrices {
    world_to_view: IDENTITY,
    view_to_clip: IDENTITY,
    clip_to_view: IDENTITY,
    clip_to_prev_clip: IDENTITY,
    prev_clip_to_clip: IDENTITY,
};

/// Computes `world_to_view`, `view_to_clip`, `clip_to_view`, `clip_to_prev_clip`,
/// and `prev_clip_to_clip` from consecutive camera snapshots.
///
/// Falls back cleanly to identity matrices when camera state is unavailable or
/// invalid (e.g. first frame or loading screens).
pub fn camera_matrices(
    now: &CameraSnapshot,
    before: Option<&CameraSnapshot>,
    aspect: f32,
) -> CameraMatrices {
    if !aspect.is_finite() || aspect <= 0.0 {
        return IDENTITY_MATRICES;
    }
    let build = |snap: &CameraSnapshot| -> Option<([[f32; 3]; 4], M4)> {
        if !snap.fov_rad.is_finite() || snap.fov_rad <= 0.0 || snap.fov_rad >= std::f32::consts::PI {
            return None;
        }
        let (near, far) = planes(snap.near, snap.far)?;
        let basis = snap.basis?;
        let proj = view_to_clip(
            snap.fov_rad,
            aspect,
            near,
            far,
            snap.depth_inverted,
            snap.depth_infinite,
        );
        Some((basis, proj))
    };
    let Some((cam_now, view_to_clip)) = build(now) else {
        return IDENTITY_MATRICES;
    };
    let origin = cam_now[0];
    let now_to_world = view_to_world(&cam_now, origin);
    let world_to_view = invert_4x4(&now_to_world).unwrap_or(IDENTITY);
    let Some(clip_to_view) = invert_4x4(&view_to_clip) else {
        return IDENTITY_MATRICES;
    };
    let Some((cam_prev, prev_view_to_clip)) = before.and_then(build) else {
        return CameraMatrices {
            world_to_view,
            view_to_clip,
            clip_to_view,
            clip_to_prev_clip: IDENTITY,
            prev_clip_to_clip: IDENTITY,
        };
    };
    let prev_to_world = view_to_world(&cam_prev, origin);
    let Some(world_to_prev) = invert_4x4(&prev_to_world) else {
        return CameraMatrices {
            world_to_view,
            view_to_clip,
            clip_to_view,
            clip_to_prev_clip: IDENTITY,
            prev_clip_to_clip: IDENTITY,
        };
    };
    let view_to_prev_view = mul_4x4(&now_to_world, &world_to_prev);
    let clip_to_prev_clip = mul_4x4(
        &mul_4x4(&clip_to_view, &view_to_prev_view),
        &prev_view_to_clip,
    );
    let prev_clip_to_clip = invert_4x4(&clip_to_prev_clip).unwrap_or(IDENTITY);
    CameraMatrices {
        world_to_view,
        view_to_clip,
        clip_to_view,
        clip_to_prev_clip,
        prev_clip_to_clip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq_mat(a: &M4, b: &M4, eps: f32) -> bool {
        (0..4).all(|i| (0..4).all(|j| (a[i][j] - b[i][j]).abs() <= eps))
    }

    fn transform_row(v: [f32; 4], m: &M4) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for j in 0..4 {
            out[j] = v[0] * m[0][j] + v[1] * m[1][j] + v[2] * m[2][j] + v[3] * m[3][j];
        }
        out
    }

    #[test]
    fn provider_resolution_preserves_legacy_and_allows_explicit_override() {
        assert_eq!(FrameGenProvider::resolve(None, None), FrameGenProvider::Off);
        assert_eq!(
            FrameGenProvider::resolve(None, Some("1")),
            FrameGenProvider::Fsr
        );
        assert_eq!(
            FrameGenProvider::resolve(Some("off"), Some("1")),
            FrameGenProvider::Off
        );
        assert_eq!(
            FrameGenProvider::resolve(Some("xefg"), None),
            FrameGenProvider::Xefg
        );
        assert_eq!(
            FrameGenProvider::resolve(Some("apex-nr"), None),
            FrameGenProvider::Apex
        );
        assert_eq!(
            FrameGenProvider::resolve(Some("APEX"), Some("0")),
            FrameGenProvider::Apex
        );
        assert_eq!(
            FrameGenProvider::resolve(Some("bogus"), Some("1")),
            FrameGenProvider::Off
        );

        assert!(!FrameGenProvider::Xefg.uses_direct_pipeline(true));
        assert!(FrameGenProvider::Apex.uses_direct_pipeline(false));
        assert!(FrameGenProvider::Fsr.uses_direct_pipeline(true));
        assert!(!FrameGenProvider::Fsr.uses_direct_pipeline(false));
    }

    #[test]
    fn multiplier_parsing_and_clamping() {
        assert_eq!(parse_multiplier(None), 2);
        assert_eq!(parse_multiplier(Some("")), 2);
        assert_eq!(parse_multiplier(Some("2")), 2);
        assert_eq!(parse_multiplier(Some("4x")), 4);
        assert_eq!(parse_multiplier(Some("6X")), 6);
        assert_eq!(parse_multiplier(Some("1")), 2);
        assert_eq!(parse_multiplier(Some("12")), 6);
        assert_eq!(parse_multiplier(Some("invalid")), 2);

        assert_eq!(generated_per_real(2, 1), 1);
        assert_eq!(generated_per_real(6, 5), 5);
        assert_eq!(generated_per_real(6, 1), 1);
        assert_eq!(generated_per_real(4, 3), 3);
    }

    #[test]
    fn planes_orders_inverted_depth_by_distance() {
        assert_eq!(planes(10000.0, 0.15), Some((0.15, 10000.0)));
        assert_eq!(planes(0.15, 10000.0), Some((0.15, 10000.0)));
        assert_eq!(planes(0.15, 0.0), Some((0.15, f32::INFINITY)));
        assert_eq!(planes(0.0, 0.0), None);
    }

    #[test]
    fn camera_matrices_preserve_inverted_depth_parallax() {
        let basis_prev = [
            [1000.0, 200.0, 50.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        // Strafe 0.25 m right on frame N.
        let basis_now = [
            [1000.25, 200.0, 50.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let fov = 49.0_f32.to_radians();
        let aspect = 16.0 / 9.0;
        let prev = CameraSnapshot {
            basis: Some(basis_prev),
            // Inverted depth: title hands near=10000, far=0.15.
            near: 10000.0,
            far: 0.15,
            fov_rad: fov,
            depth_inverted: true,
            depth_infinite: false,
        };
        let now = CameraSnapshot {
            basis: Some(basis_now),
            ..prev
        };
        let mats = camera_matrices(&now, Some(&prev), aspect);
        assert!(approx_eq_mat(
            &mul_4x4(&mats.view_to_clip, &mats.clip_to_view),
            &IDENTITY,
            1e-4
        ));
        assert!(approx_eq_mat(
            &mul_4x4(&mats.clip_to_prev_clip, &mats.prev_clip_to_clip),
            &IDENTITY,
            1e-4
        ));

        // A wall 10 m ahead of current camera at x_view = 0 lies at x_prev = +0.25 m in prev view.
        let clip_now = transform_row([0.0, 0.0, 10.0, 1.0], &mats.view_to_clip);
        let ndc_now = [
            clip_now[0] / clip_now[3],
            clip_now[1] / clip_now[3],
            clip_now[2] / clip_now[3],
            1.0,
        ];
        let clip_prev = transform_row(ndc_now, &mats.clip_to_prev_clip);
        let ndc_prev_x = clip_prev[0] / clip_prev[3];
        // Expected screen shift at 3840 px wide: xs * (0.25 / 10) * 1920 ≈ 59 px.
        let px_shift = ndc_prev_x * 1920.0;
        assert!(
            (px_shift - 59.0).abs() < 2.0,
            "expected ~59 px parallax shift at 4K, got {px_shift:.2} px"
        );
    }
}
