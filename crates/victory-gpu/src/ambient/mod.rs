//! Complete no-RT stand-in system for every ray-traced indirect-lighting,
//! reflection, volumetric, and ray-query pass when the title's rays find
//! nothing: BVH building off and no hardware ray tracing
//! (`!crate::pipeline::rays_found()`).
//!
//! Architecture:
//! - [`hlsl_core`]: `RS` compute shaders shared with the offline frame
//!   replayer (`ambient_pipelines` / `reflect_pipelines`): radiance cell capture
//!   (`keep`/`mean`), 3D placement (`place`), 160x90 1st-order directional SH
//!   (`gather`), sky-band & sky-probe sampling (`sky_bands`/`sky_local`/
//!   `sample_probe`), and replayer-compatible `raise`/`mirror`/`bound_alpha`/
//!   `clear_air`.
//! - [`hlsl_ext`]: `RS_EXT` live-gameplay stand-ins using reverse-engineered
//!   engine buffers directly:
//!   1. **Exact per-pixel `IS_INTERIOR` mask**: Scene Stencil `(0, 464)` bit 3
//!      (`0x08`, `DEFERRED_MATERIAL_INTERIOR`) cached into the sign bit of the
//!      640x360 linear depth buffer in `extra` (`cache_depth`) so every pass in
//!      the frame distinguishes indoor vs outdoor pixels cleanly, even when
//!      looking straight through large patio doors or storefront windows.
//!   2. **Source-level `CS_ScreenProbe_RayMiss` stand-in** (`Role::ProbeRayMiss`):
//!      replaces missed rays on interior probes with directional room bounce
//!      and clamps sun-disk fireflies BEFORE `Inject`/`Prefilter`/`Upscale`/
//!      `TemporalResolve`.
//!   3. **Full-res Diffuse + Rough-Specular GI** (`Role::Resolve`, `raise_ext`):
//!      uses exact GBuffer world normals `(1, 16)` (12+12-bit octahedral),
//!      exact current-frame stencil `(0, 464)`, 3x3 cross firefly suppression,
//!      2-ring multi-radius contact+corner horizon AO, warm/neutral low-light
//!      multi-bounce fill, and simultaneous rough-specular GI cleanup in
//!      `(1, 160)`/`(1, 168)`.
//!   4. **Reflections** (`Role::RayMiss` + `Role::Reflect` for Opaque, Glass
//!      including `CS_TemporalResolveAlpha`, and Water): preserves SSR hits
//!      while clamping interior missed rays without being bypassed by windows.
//!   5. **Volumetrics & Air** (`Role::Alpha`, `Role::Air`): interior-gated 3D
//!      froxel and air-inscattering clamps (fixing glowing blue fish tanks,
//!      cooler glass, and indoor haze while leaving outdoor sky/godrays intact).
//!   6. **Secondary views, local lights, lasers, particles**: `CS_ApplyProbeIrradiance`,
//!      `CS_ShadowTileBalanceRTCost` (with `LIGHTFLAG_INTERIOR_ONLY` /
//!      `LIGHTFLAG_EXTERIOR_ONLY` filtering), `CS_LaserLightShadowRaytracing`,
//!      and `CS_CollisionRaytraced`.

pub(crate) mod dxc;
mod hlsl_core;
mod hlsl_ext;

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host};
use hlsl_core::SOURCE;
use hlsl_ext::SOURCE_EXT;

/// Which kind of reflections a resolve writes: opaque surfaces, glass/alpha,
/// or water. Each has its own live toggle (`VICTORY_REFLECT_STANDIN`,
/// `VICTORY_REFLECT_GLASS`, `VICTORY_REFLECT_WATER`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReflectTarget {
    Opaque,
    Glass,
    Water,
}

/// Which reflection resolve ran: the output slots it may write and the depth
/// SRV it reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReflectKind {
    pub target: ReflectTarget,
    pub slots: [(u8, u32); 2],
    pub depth: (u8, u32),
}

/// Which part of the indirect lighting a compute program plays.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Captures the light visible surfaces send out (`CS_CacheScreenSpaceRadiance`).
    Radiance,
    /// Evaluates missed ScreenProbe GI rays (`CS_ScreenProbe_RayMiss`): cleans
    /// interior sky-blue leaks and sun-disk fireflies at the source before
    /// `Inject`/`Prefilter`/`Upscale`/`TemporalResolve`.
    ProbeRayMiss,
    /// Resolves the screen probes' diffuse + rough-specular GI over time
    /// (`CS_ScreenProbes_TemporalResolve*`; `cb`: checkerboard `_CB` variant).
    Resolve { cb: bool },
    /// Accumulates what the air scatters (`CS_AccumulateLocalLightInscatteringVolume`).
    Air,
    /// Spatially filters the alpha light froxels (`CS_SpatialFilterAlpha`,
    /// 32x16x64 R11G11B10F read by glass, fish tanks, smoke, particles, haze).
    Alpha,
    /// Samples the title's sky probe cube (`CS_RayMiss`, `SKY_PROBE` at
    /// `(0, 832)`) and bounds missed reflection rays in-place at half-res
    /// `(1, 104)` before spatial/temporal denoising.
    RayMiss,
    /// Resolves reflections over time (opaque, glass, or water).
    Reflect(ReflectKind),
    /// Secondary views where screen probes do not run (`CS_ApplyProbeIrradiance`:
    /// pause menu, wardrobe, mirrors).
    Secondary,
    /// Captures nearby off-screen local lights from the title's uploaded light
    /// list (`CS_ShadowTileBalanceRTCost`).
    Lights,
    /// Depth-buffer ray march for laser sights (`CS_LaserLightShadowRaytracing`).
    Laser,
    /// Depth-buffer collision stand-in for GPU particles (`CS_CollisionRaytraced`).
    Particle,
}

impl Role {
    pub(crate) const fn is_reflect(self) -> bool {
        matches!(self, Self::Reflect(_))
    }

    /// Where the title's 288-byte view constants SRV sits in the compute table
    /// for roles that reconstruct view-space positions from depth.
    pub(crate) const fn view_slot(self) -> Option<(u8, u32)> {
        match self {
            Self::Resolve { .. } => Some(VIEW_RESOLVE),
            Self::ProbeRayMiss => Some(VIEW_PROBE_RAYMISS),
            Self::Reflect(_) => Some(VIEW_REFLECT),
            Self::RayMiss => Some(VIEW_RAYMISS),
            Self::Secondary => Some(VIEW_SECONDARY),
            Self::Lights => Some(VIEW_LIGHTS),
            Self::Radiance | Self::Air | Self::Alpha | Self::Laser | Self::Particle => None,
        }
    }
}

/// The program's part in this, by its name in the container.
pub fn role(container: &[u8]) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    if has(b"CS_ScreenProbes_TemporalResolve_CB") {
        Some(Role::Resolve { cb: true })
    } else if has(b"CS_ScreenProbes_TemporalResolve") {
        Some(Role::Resolve { cb: false })
    } else if has(b"CS_ScreenProbe_RayMiss") {
        Some(Role::ProbeRayMiss)
    } else if has(b"CS_CacheScreenSpaceRadiance") {
        Some(Role::Radiance)
    } else if has(b"CS_AccumulateLocalLightInscatteringVolume") {
        Some(Role::Air)
    } else if has(b"CS_SpatialFilterAlpha") {
        Some(Role::Alpha)
    } else if has(b"CS_RayMiss") && !has(b"CS_RayMiss_Volumetrics") {
        Some(Role::RayMiss)
    } else if has(b"CS_ApplyProbeIrradiance") {
        Some(Role::Secondary)
    } else if has(b"CS_ShadowTileBalanceRTCost") {
        Some(Role::Lights)
    } else if has(b"CS_LaserLightShadowRaytracing") {
        Some(Role::Laser)
    } else if has(b"CS_CollisionRaytraced") {
        Some(Role::Particle)
    } else if has(b"CS_TemporalResolve2_Opaque") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Opaque, slots: REFLECTED, depth: REFLECT_DEPTH }))
    } else if has(b"CS_TemporalResolve1_Opaque") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Opaque, slots: REFLECTED_1, depth: REFLECT_DEPTH }))
    } else if has(b"CS_TemporalResolveOpaque") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Opaque, slots: REFLECTED_PLAIN, depth: REFLECT_DEPTH }))
    } else if has(b"CS_TemporalResolve1_Alpha") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Glass, slots: REFLECTED_1, depth: ALPHA_DEPTH }))
    } else if has(b"CS_TemporalResolveAlpha") {
        Some(Role::Reflect(ReflectKind {
            target: ReflectTarget::Glass,
            slots: REFLECTED_ALPHA_PLAIN,
            depth: ALPHA_DEPTH,
        }))
    } else if has(b"CS_TemporalResolve2_Water") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Water, slots: REFLECTED, depth: WATER_DEPTH }))
    } else if has(b"CS_TemporalResolve1_Water") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Water, slots: REFLECTED_1, depth: WATER_DEPTH }))
    } else if has(b"CS_TemporalResolveWater") {
        Some(Role::Reflect(ReflectKind { target: ReflectTarget::Water, slots: REFLECTED_WATER_PLAIN, depth: WATER_DEPTH }))
    } else {
        None
    }
}

/// Primary diffuse GI UAV output of `CS_ScreenProbes_TemporalResolve*` (`R32_UINT` R9G9B9E5).
pub(crate) const LIGHT: (u8, u32) = (1, 176);
/// Diffuse GI UAV output of checkerboard `_CB` resolve variants.
pub(crate) const LIGHT_CB: (u8, u32) = (1, 184);
/// Rough-surface specular GI UAV output of `CS_ScreenProbes_TemporalResolve*`
/// (`u35`, `R32_UINT` R9G9B9E5) — written for medium/rough surfaces not
/// overwritten by smooth `sr_tracing` reflections.
pub(crate) const ROUGH_SPEC: (u8, u32) = (1, 160);
pub(crate) const ROUGH_SPEC_CB: (u8, u32) = (1, 168);
/// Current-frame pre-temporal diffuse probe radiance SRV (`R9G9B9E5`, `t365`).
pub(crate) const RAW_LIGHT: (u8, u32) = (1, 120);
pub(crate) const RAW_LIGHT_CB: (u8, u32) = (1, 128);
/// Scene Depth SRV (`R32_FLOAT`, `t59`) in `CS_ScreenProbes_TemporalResolve*`.
pub const DEPTH: (u8, u32) = (0, 688);
/// Scene Stencil SRV (`X32_TYPELESS_G8X24_UINT`, `t213`, bit 3 `0x08` = `IS_INTERIOR`).
pub(crate) const STENCIL: (u8, u32) = (0, 464);
/// GBuffer World Normal SRV (`t397`, 12+12-bit octahedral packed in RGB8 unorm).
pub(crate) const GBUF_NORMAL: (u8, u32) = (1, 16);
/// Visible-surface radiance UAV of `CS_CacheScreenSpaceRadiance`.
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// 3D air inscattering UAV of `CS_AccumulateLocalLightInscatteringVolume`.
pub(crate) const AIR: (u8, u32) = (1, 32);
/// 3D alpha/glass/haze froxel UAV of `CS_SpatialFilterAlpha`.
pub(crate) const ALPHA: (u8, u32) = (1, 24);
/// Reflection resolve UAV output slots (`R32_UINT` R9G9B9E5).
pub(crate) const REFLECTED: [(u8, u32); 2] = [(1, 128), (1, 144)];
pub(crate) const REFLECTED_1: [(u8, u32); 2] = [(1, 136), (1, 152)];
pub(crate) const REFLECTED_PLAIN: [(u8, u32); 2] = [(1, 120), (1, 136)];
pub(crate) const REFLECTED_ALPHA_PLAIN: [(u8, u32); 2] = [(1, 80), (1, 88)];
pub(crate) const REFLECTED_WATER_PLAIN: [(u8, u32); 2] = [(1, 80), (1, 88)];
pub const REFLECT_DEPTH: (u8, u32) = (0, 752);
/// Alpha/glass depth SRV (`t58`, reversed-Z glass depth in channel `.y`) in
/// `CS_TemporalResolve1_Alpha` and `CS_TemporalResolveAlpha`.
pub(crate) const ALPHA_DEPTH: (u8, u32) = (0, 936);
pub(crate) const WATER_DEPTH: (u8, u32) = (1, 32);
/// Sky probe cube SRV (`R9G9B9E5`, 6 slices) in `CS_RayMiss`.
pub const SKY_PROBE: (u8, u32) = (0, 832);
/// 288-byte view constants SRVs in table 1.
pub(crate) const VIEW_RESOLVE: (u8, u32) = (1, 0);
pub(crate) const VIEW_PROBE_RAYMISS: (u8, u32) = (1, 72);
pub(crate) const VIEW_REFLECT: (u8, u32) = (1, 8);
pub(crate) const VIEW_RAYMISS: (u8, u32) = (1, 64);
pub(crate) const VIEW_SECONDARY: (u8, u32) = (1, 16);
pub(crate) const VIEW_LIGHTS: (u8, u32) = (1, 32);
/// `CS_ScreenProbe_RayMiss` bindings:
/// - `PROBE_HEADERS`: 12 B probe structs (`px | py<<13`, `linear_z`, `normal`) at `(1, 96)`
/// - `PROBE_RAYDIRS`: 13+13-bit octahedral ray directions (`Buffer<uint>`) at `(0, 56)`
/// - `PROBE_RAY_DIST`: ray hit distances (`RWBuffer<float>`) at `(1, 104)`
/// - `PROBE_RAY_RAD`: ray radiance (`RWBuffer<uint>`, R9G9B9E5) at `(1, 112)`
pub(crate) const PROBE_HEADERS: (u8, u32) = (1, 96);
pub(crate) const PROBE_RAYDIRS: (u8, u32) = (0, 56);
pub(crate) const PROBE_RAY_DIST: (u8, u32) = (1, 104);
pub(crate) const PROBE_RAY_RAD: (u8, u32) = (1, 112);
/// `CS_RayMiss` half-resolution reflection buffers (`1280x720`).
pub(crate) const RAYMISS_META: (u8, u32) = (1, 88);
pub(crate) const RAYMISS_DEPTH: (u8, u32) = (1, 96);
pub(crate) const RAYMISS_OUT: (u8, u32) = (1, 104);
/// `CS_ApplyProbeIrradiance` (secondary views) UAV outputs.
pub(crate) const SECONDARY_U32: (u8, u32) = (1, 32);
pub(crate) const SECONDARY_F32: (u8, u32) = (1, 24);
/// `CS_ShadowTileBalanceRTCost` local light buffers.
pub(crate) const LIGHT_LIST: (u8, u32) = (0, 88);
pub(crate) const LIGHT_COLORS: (u8, u32) = (0, 104);
/// `CS_LaserLightShadowRaytracing` bindings.
pub(crate) const LASER_LIST: (u8, u32) = (0, 40);
pub(crate) const LASER_MASK: (u8, u32) = (1, 0);
pub(crate) const LASER_OUT: (u8, u32) = (1, 16);
/// `CS_CollisionRaytraced` bindings.
pub(crate) const PARTICLE_COUNTS: (u8, u32) = (1, 16);
pub(crate) const PARTICLE_EMITTERS: (u8, u32) = (1, 40);
pub(crate) const PARTICLE_STATE: (u8, u32) = (1, 80);
/// Fallback `[near, tan_y]` when camera constants cannot be read.
pub(crate) const FALLBACK_CAMERA: [f32; 2] = [0.1, 0.45];

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
struct CameraFrame {
    pos: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
    tan_x: f32,
    tan_y: f32,
    near: f32,
    far: f32,
}

#[cfg(test)]
fn camera_frame_from_view(bytes: &[u8]) -> Option<CameraFrame> {
    if bytes.len() < 224 {
        return None;
    }
    let _ = camera_from_view(bytes)?;
    let w = |i: usize| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    let tan_x = w(0);
    let tan_y = w(1);
    let near = w(13);
    let far = w(14);
    let norm = |v: [f32; 3]| -> Option<[f32; 3]> {
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        (len.is_finite() && len > 1e-4).then(|| [v[0] / len, v[1] / len, v[2] / len])
    };
    let right = norm([w(4) / tan_x, w(7) / tan_x, w(10) / tan_x])?;
    let up = norm([w(5) / tan_y, w(8) / tan_y, w(11) / tan_y])?;
    let forward = norm([w(6), w(9), w(12)])?;
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let p = |base: usize| ([w(base), w(base + 1), w(base + 2)], w(base + 3));
    let (n0, d0) = p(40);
    let (n1, d1) = p(44);
    let (n2, d2) = p(48);
    let (n3, d3) = p(52);
    let c12 = cross(n1, n2);
    let c20 = cross(n2, n0);
    let c01 = cross(n0, n1);
    let det = dot(n0, c12);
    if !det.is_finite() || det.abs() < 1e-6 {
        return None;
    }
    let pos = [
        (-d0 * c12[0] - d1 * c20[0] - d2 * c01[0]) / det,
        (-d0 * c12[1] - d1 * c20[1] - d2 * c01[1]) / det,
        (-d0 * c12[2] - d1 * c20[2] - d2 * c01[2]) / det,
    ];
    if !pos.into_iter().all(f32::is_finite) || (dot(n3, pos) + d3).abs() > 0.05 {
        return None;
    }
    Some(CameraFrame { pos, right, up, forward, tan_x, tan_y, near, far })
}

/// Extracts `[near, tan_y]` from the title's 288-byte view constants buffer.
pub(crate) fn camera_from_view(bytes: &[u8]) -> Option<[f32; 2]> {
    if bytes.len() < 60 {
        return None;
    }
    let word = |i: usize| -> Option<f32> { Some(f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().ok()?)) };
    let tan_x = word(0)?;
    let tan_y = word(1)?;
    let proj_a = word(2)?;
    let near = word(13)?;
    let far = word(14)?;
    if ![tan_x, tan_y, proj_a, near, far].into_iter().all(f32::is_finite) {
        return None;
    }
    if !(0.01..10.0).contains(&tan_x) || !(0.01..10.0).contains(&tan_y) {
        return None;
    }
    if !(1e-4..100.0).contains(&near) || far <= near * 2.0 || far >= 1e7 {
        return None;
    }
    let expected_a = -near * far / (far - near);
    if (proj_a - expected_a).abs() > 0.01 * near {
        return None;
    }
    Some([near, tan_y])
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Off,
    Estimate(f32),
    Constant(f32),
}

fn parse(set: &str) -> Set {
    let set = set.trim();
    let number = |t: &str| t.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
    match set.strip_prefix("constant:") {
        Some(level) => number(level).map_or(Set::Off, Set::Constant),
        None => number(set).map_or(Set::Off, Set::Estimate),
    }
}

fn set() -> Set {
    static SET: OnceLock<Set> = OnceLock::new();
    *SET.get_or_init(|| parse(&std::env::var("VICTORY_AMBIENT").unwrap_or_default()))
}

/// Whether the stand-in is on: set, and the title's rays find nothing.
pub(crate) fn on() -> bool {
    set() != Set::Off && !crate::pipeline::rays_found()
}

const REFLECT_DEFAULT: f32 = 1.0;

fn reflect_parse(set: Option<&str>) -> f32 {
    match set.map(str::trim) {
        None | Some("") => REFLECT_DEFAULT,
        Some("on") => 1.0,
        Some(v) => v.parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0),
    }
}

pub(crate) fn reflect_at_start() -> f32 {
    reflect_parse(std::env::var("VICTORY_REFLECT_STANDIN").ok().as_deref())
}

fn reflect_level() -> f32 {
    if matches!(set(), Set::Estimate(_)) { crate::live::REFLECT_LEVEL.get().max(0.0) } else { 0.0 }
}

pub(crate) fn glass_reflect_at_start() -> f32 {
    reflect_parse(std::env::var("VICTORY_REFLECT_GLASS").ok().as_deref())
}

pub(crate) fn water_reflect_at_start() -> f32 {
    reflect_parse(std::env::var("VICTORY_REFLECT_WATER").ok().as_deref())
}

fn glass_reflect_level() -> f32 {
    if matches!(set(), Set::Estimate(_)) { crate::live::REFLECT_GLASS.get().max(0.0) } else { 0.0 }
}

fn water_reflect_level() -> f32 {
    if matches!(set(), Set::Estimate(_)) { crate::live::REFLECT_WATER.get().max(0.0) } else { 0.0 }
}

pub(crate) fn raymiss_reflect_at_start() -> f32 {
    reflect_parse(std::env::var("VICTORY_REFLECT_RAYMISS").ok().as_deref())
}

fn raymiss_reflect_level() -> f32 {
    if matches!(set(), Set::Estimate(_)) { crate::live::REFLECT_RAYMISS.get().max(0.0) } else { 0.0 }
}

pub(crate) fn secondary_at_start() -> f32 {
    reflect_parse(std::env::var("VICTORY_AMBIENT_SECONDARY").ok().as_deref())
}

fn secondary_level() -> f32 {
    crate::live::AMBIENT_SECONDARY.get().max(0.0)
}

pub(crate) fn lights_at_start() -> f32 {
    reflect_parse(std::env::var("VICTORY_AMBIENT_LIGHTS").ok().as_deref())
}

fn lights_level() -> f32 {
    if matches!(set(), Set::Estimate(_)) { crate::live::AMBIENT_LIGHTS.get().max(0.0) } else { 0.0 }
}

fn laser_depth_on() -> bool {
    crate::live::LASER_DEPTH.get()
}

fn particle_depth_on() -> bool {
    crate::live::PARTICLE_DEPTH.get()
}

const ALPHA_DEFAULT: f32 = 2.0;

pub(crate) fn alpha_at_start() -> f32 {
    alpha_parse(std::env::var("VICTORY_AMBIENT_ALPHA").ok().as_deref())
}

fn alpha_parse(set: Option<&str>) -> f32 {
    match set.map(str::trim) {
        None | Some("") | Some("on") => ALPHA_DEFAULT,
        Some("0") | Some("off") => 0.0,
        Some(v) => v.parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0),
    }
}

fn alpha_limit() -> f32 {
    if matches!(set(), Set::Estimate(_)) { crate::live::AMBIENT_ALPHA.get().max(0.0) } else { 0.0 }
}

/// Default interior-gated upper-bound multiple for air inscattering when
/// `VICTORY_AMBIENT_AIR` is not set (`0` or `off` disables it).
const AIR_DEFAULT: f32 = 2.5;

pub(crate) fn air_at_start() -> f32 {
    air_parse(std::env::var("VICTORY_AMBIENT_AIR").ok().as_deref())
}

fn air_parse(set: Option<&str>) -> f32 {
    match set.map(str::trim) {
        None | Some("") | Some("on") => AIR_DEFAULT,
        Some("0") | Some("off") => 0.0,
        Some(v) => v.parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0),
    }
}

pub(crate) fn level_at_start() -> f32 {
    match set() {
        Set::Off => 0.0,
        Set::Estimate(level) | Set::Constant(level) => level,
    }
}

mod live {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F6, VK_F7, VK_F8, VK_F9};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    use crate::live::{AMBIENT_LEVEL, AMBIENT_SHADED, AMBIENT_STRENGTH};

    static LOOKED: AtomicU64 = AtomicU64::new(0);
    static DOWN: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];

    fn keys() -> bool {
        crate::toggled!("VICTORY_AMBIENT_KEYS")
    }

    pub(super) fn level() -> f32 {
        if keys() {
            poll();
        }
        AMBIENT_LEVEL.get()
    }

    pub(super) fn strength() -> f32 {
        if AMBIENT_SHADED.get() { AMBIENT_STRENGTH.get() } else { 0.0 }
    }

    fn poll() {
        let now = crate::host::coarse_ms();
        let last = LOOKED.load(Relaxed);
        if now < last + 50 || LOOKED.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
            return;
        }
        let mut process = 0;
        // SAFETY: plain queries; room for the answer.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
        let focused = process == std::process::id() && !crate::overlay::captured();
        for (i, key) in [VK_F6, VK_F7, VK_F8, VK_F9].into_iter().enumerate() {
            // SAFETY: a plain query.
            let down = unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
            if DOWN[i].swap(down, Relaxed) || !down || !focused {
                continue;
            }
            let level = AMBIENT_LEVEL.get();
            match i {
                0 | 1 => {
                    let step = if i == 0 { -0.1 } else { 0.1 };
                    let to = ((level + step) * 10.0).round().clamp(0.0, 30.0) / 10.0;
                    AMBIENT_LEVEL.store(to);
                    tracing::info!(level = to, "ambient: the stand-in's level (F6 lower, F7 higher)");
                }
                2 => {
                    let shaded = !AMBIENT_SHADED.get();
                    AMBIENT_SHADED.store(shaded);
                    tracing::info!(creases_shaded = shaded, "ambient: the creases' shade (F8)");
                }
                _ => {
                    reset();
                    tracing::info!(level = AMBIENT_LEVEL.get(), "ambient: back to what the run started with (F9)");
                }
            }
        }
    }

    pub(crate) fn reset() {
        use crate::live::{
            AMBIENT_AIR, AMBIENT_ALPHA, AMBIENT_CAMERA, AMBIENT_JUMP, AMBIENT_LIGHTS, AMBIENT_LOCAL_GATE,
            AMBIENT_RADIUS, AMBIENT_SECONDARY, AMBIENT_SETTLE_MS, LASER_DEPTH, PARTICLE_DEPTH,
        };
        use crate::live::{
            REFLECT_GLASS, REFLECT_LEAST, REFLECT_LEVEL, REFLECT_MOST, REFLECT_RAYMISS, REFLECT_SKYLIT, REFLECT_WATER,
        };
        AMBIENT_LEVEL.store(AMBIENT_LEVEL.start());
        AMBIENT_SHADED.store(AMBIENT_SHADED.start());
        AMBIENT_CAMERA.store(AMBIENT_CAMERA.start());
        AMBIENT_LOCAL_GATE.store(AMBIENT_LOCAL_GATE.start());
        REFLECT_SKYLIT.store(REFLECT_SKYLIT.start());
        LASER_DEPTH.store(LASER_DEPTH.start());
        PARTICLE_DEPTH.store(PARTICLE_DEPTH.start());
        for v in [
            &AMBIENT_STRENGTH,
            &AMBIENT_RADIUS,
            &AMBIENT_AIR,
            &AMBIENT_ALPHA,
            &AMBIENT_LIGHTS,
            &AMBIENT_SECONDARY,
            &AMBIENT_SETTLE_MS,
            &AMBIENT_JUMP,
            &REFLECT_LEVEL,
            &REFLECT_GLASS,
            &REFLECT_WATER,
            &REFLECT_RAYMISS,
            &REFLECT_MOST,
            &REFLECT_LEAST,
        ] {
            v.store(v.start());
        }
    }
}

pub(crate) use live::reset;

fn air() -> f32 {
    crate::live::AMBIENT_AIR.get()
}

#[derive(Clone, Copy)]
struct Settle {
    ms: f32,
    jump: f32,
    fresh: f32,
}

fn settle() -> Option<Settle> {
    static FRESH: OnceLock<f32> = OnceLock::new();
    let fresh = *FRESH.get_or_init(|| {
        let set = std::env::var("VICTORY_AMBIENT_SETTLE").unwrap_or_else(|_| "250,3".to_owned());
        let fresh = set.split(',').nth(2).and_then(|p| p.trim().parse::<f32>().ok());
        let fresh = fresh.filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
        tracing::info!(
            ms = crate::live::AMBIENT_SETTLE_MS.get(),
            jump = crate::live::AMBIENT_JUMP.get(),
            fresh,
            "the stand-in's mean of the light around settles by the clock (VICTORY_AMBIENT_SETTLE; 0 ms: by the frame)"
        );
        fresh
    });
    let ms = crate::live::AMBIENT_SETTLE_MS.get();
    let jump = crate::live::AMBIENT_JUMP.get().max(0.0);
    (ms > 0.0).then_some(Settle { ms, jump, fresh })
}

fn follow(role: Role) -> f32 {
    match settle() {
        Some(settle) if role == Role::Radiance => 1.0 - (-frame_ms(role) / settle.ms).exp(),
        _ => 0.04,
    }
}

fn frame_ms(role: Role) -> f32 {
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(0);
    static DT: AtomicU32 = AtomicU32::new(0x4204_0000); // 33.0
    if role != Role::Radiance {
        return f32::from_bits(DT.load(Relaxed));
    }
    static ASKED: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    if ASKED.swap(now, Relaxed) == now {
        return f32::from_bits(DT.load(Relaxed));
    }
    let last = LAST.swap(now, Relaxed);
    let dt = match now.saturating_sub(last) {
        0 => 1.0,
        dt if last == 0 || dt > 1000 => 33.0,
        dt => dt as f32,
    };
    DT.store(dt.to_bits(), Relaxed);
    dt
}

fn shade() -> [f32; 2] {
    [live::strength(), crate::live::AMBIENT_RADIUS.get().max(0.01)]
}

const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1) * 16;
const POINT_BYTES: u64 = 160 * 90 * 48;
pub const POINTS_GROUPS: [u32; 3] = [160u32.div_ceil(8), 90u32.div_ceil(8), 1];
// Tail of `skies`: 240 (20x12) per-8x8-cell-block minimum valid local luma (`LOCAL_MIN_AT`)
// + 5 precomputed frame-constant float4s (`FRAME_CACHE_DAY..FRAME_CACHE_SKY`).
pub const SKY_BYTES: u64 = (160 * 90 * 3 + 8 + 245) * 16;
const CACHED_W: u32 = 640;
const CACHED_H: u32 = 360;
const TILE_W: u32 = CACHED_W.div_ceil(32);
const TILE_H: u32 = CACHED_H.div_ceil(32);
const EXTRA_TILE_FLAGS: u64 = 1152 + (CACHED_W as u64) * (CACHED_H as u64) * 4;
const EXTRA_GRID_Z: u64 = EXTRA_TILE_FLAGS + (TILE_W as u64) * (TILE_H as u64) * 4;
const EXTRA_TILE_FLAGS_3X3: u64 = EXTRA_GRID_Z + 160 * 90 * 4;
const EXTRA_BYTES: u64 = EXTRA_TILE_FLAGS_3X3 + (TILE_W as u64) * (TILE_H as u64) * 4;
pub const CELLS_AT: u32 = CELLS as u32;

struct Pass {
    root: ID3D12RootSignature,
    ext_root: ID3D12RootSignature,
    ext_ro_root: Option<ID3D12RootSignature>,
    ext_ro_all_root: Option<ID3D12RootSignature>,
    ext_ro_gather_root: Option<ID3D12RootSignature>,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    tally: ID3D12PipelineState,
    typical: ID3D12PipelineState,
    raise: ID3D12PipelineState,
    sky_bands: ID3D12PipelineState,
    sky_local: ID3D12PipelineState,
    probe: ID3D12PipelineState,
    // Extended live-gameplay passes (`RS_EXT`)
    place_ext: ID3D12PipelineState,
    gather_ext: ID3D12PipelineState,
    gather_ext_ro: Option<ID3D12PipelineState>,
    raise_ext: ID3D12PipelineState,
    raise_ext_ro: Option<ID3D12PipelineState>,
    raise_ext_ro_stats: Option<ID3D12PipelineState>,
    probe_raymiss: ID3D12PipelineState,
    probe_raymiss_ro: Option<ID3D12PipelineState>,
    mirror_ext: ID3D12PipelineState,
    mirror_ext_ro: Option<ID3D12PipelineState>,
    raymiss: ID3D12PipelineState,
    raymiss_ro: Option<ID3D12PipelineState>,
    alpha_ext: ID3D12PipelineState,
    alpha_ext_ro: Option<ID3D12PipelineState>,
    air_ext: ID3D12PipelineState,
    air_ext_ro: Option<ID3D12PipelineState>,
    tally_raw: ID3D12PipelineState,
    secondary_u32: ID3D12PipelineState,
    secondary_f32: ID3D12PipelineState,
    secondary_f16: ID3D12PipelineState,
    lights: ID3D12PipelineState,
    add_lights: ID3D12PipelineState,
    cache_depth: ID3D12PipelineState,
    laser: ID3D12PipelineState,
    particle: ID3D12PipelineState,
    cells: ID3D12Resource,
    points: ID3D12Resource,
    stats: ID3D12Resource,
    skies: ID3D12Resource,
    extra: ID3D12Resource,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn parse_ambient_filter(value: Option<&str>) -> u32 {
    let Some(s) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return 2;
    };
    if s.eq_ignore_ascii_case("off") {
        return 0;
    }
    match s.parse::<f32>() {
        Ok(v) if v.is_finite() && v >= 0.0 => {
            if v < 0.5 {
                0
            } else if v < 1.5 {
                1
            } else {
                2
            }
        }
        _ => 2,
    }
}

fn ambient_filter() -> u32 {
    static MODE: OnceLock<u32> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_ambient_filter(std::env::var("VICTORY_AMBIENT_FILTER").ok().as_deref());
        tracing::info!(filter = mode, "probe colours taken as garbage (VICTORY_AMBIENT_FILTER)");
        mode
    })
}

fn pipelines_from<const N: usize>(
    device: &ID3D12Device,
    source: &str,
    parts: [(&str, windows::core::PCSTR); N],
) -> windows::core::Result<(ID3D12RootSignature, [ID3D12PipelineState; N])> {
    let filter = ambient_filter();
    let caps = dxc::Caps::query(device);
    let mut root: Option<ID3D12RootSignature> = None;
    let mut made = Vec::with_capacity(N);
    let mut dxc_count = 0usize;
    for (part, entry) in parts {
        let full = format!("#define {part}\n#define AMBIENT_FILTER {filter}\n{source}");
        // SAFETY: `entry` is a static ASCII NUL-terminated string literal (`s!(...)`).
        let entry_str = unsafe { entry.to_string() }.unwrap_or_default();
        let mut try_build = |code: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
            // SAFETY: the root signature is embedded in the shader; plain creations.
            unsafe {
                if root.is_none() {
                    root = Some(device.CreateRootSignature(0, code)?);
                }
                let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                device.CreateComputePipelineState(&desc)
            }
        };
        let pso = if let Some(dxil) = dxc::compile_cs66(&full, &entry_str, caps) {
            match try_build(&dxil) {
                Ok(pso) => {
                    dxc_count += 1;
                    pso
                }
                Err(e) => {
                    tracing::warn!(entry = %entry_str, error = %e, "DXC cs_6_6 PSO creation failed; falling back to FXC");
                    let fxc = crate::host::compile(&full, entry, s!("cs_5_1"))?;
                    try_build(&fxc)?
                }
            }
        } else {
            let fxc = crate::host::compile(&full, entry, s!("cs_5_1"))?;
            try_build(&fxc)?
        };
        made.push(pso);
    }
    if dxc_count > 0 {
        tracing::info!(
            dxc = dxc_count,
            total = N,
            wave32 = caps.wave32,
            wave64 = caps.wave64,
            fp16 = caps.fp16,
            "ambient compute pipelines built with DXC cs_6_6"
        );
    }
    let root = root.ok_or_else(windows::core::Error::empty)?;
    let made: [ID3D12PipelineState; N] = made.try_into().map_err(|_| windows::core::Error::empty())?;
    Ok((root, made))
}

fn pipelines<const N: usize>(
    device: &ID3D12Device,
    parts: [(&str, windows::core::PCSTR); N],
) -> windows::core::Result<(ID3D12RootSignature, [ID3D12PipelineState; N])> {
    pipelines_from(device, SOURCE, parts)
}

/// Offline frame replayer reflection pipelines (`RS`).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub fn reflect_pipelines(
    device: &ID3D12Device,
) -> windows::core::Result<(ID3D12RootSignature, ID3D12PipelineState, ID3D12PipelineState)> {
    let (root, [sky, mirror]) = pipelines(device, [("SKY", s!("sky_share")), ("MIRROR", s!("mirror"))])?;
    Ok((root, sky, mirror))
}

/// Offline frame replayer diffuse pipelines (`RS`).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub fn ambient_pipelines(
    device: &ID3D12Device,
) -> windows::core::Result<(ID3D12RootSignature, [ID3D12PipelineState; 7])> {
    pipelines(device, [
        ("KEEP", s!("keep")),
        ("KEEP", s!("mean")),
        ("PLACE", s!("place")),
        ("GATHER", s!("gather")),
        ("TITLE", s!("tally")),
        ("TITLE", s!("typical")),
        ("RAISE", s!("raise")),
    ])
}

#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub const TITLE_AT: usize = 192;
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub const SCALE_AT: usize = 200;
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub const PROBE_AT: usize = 208;

#[cfg(test)]
pub(crate) fn reflect_words(level: f32, most: f32, least: f32, size: [u32; 2]) -> [u32; 15] {
    reflect_words_gated(level, most, least, size, FALLBACK_CAMERA, 1.0, true, true)
}

#[allow(clippy::too_many_arguments)]
pub fn reflect_words_gated(
    level: f32,
    most: f32,
    least: f32,
    size: [u32; 2],
    camera: [f32; 2],
    outdoors: f32,
    skylit: bool,
    local_gate: bool,
) -> [u32; 15] {
    let mut words = [0u32; 15];
    let gate = if outdoors > 0.0 {
        0.0
    } else if outdoors == 0.0 {
        -1.0
    } else {
        -2.0
    };
    for (to, v) in words.iter_mut().zip([level, gate, 0.0, 1.0, camera[0], camera[1]]) {
        *to = v.to_bits();
    }
    words[6] = size[0];
    words[7] = size[1];
    words[9] = most.to_bits();
    words[10] = least.to_bits();
    words[11] = u32::from(local_gate);
    words[13] = if skylit { 1.0f32 } else { 0.0 }.to_bits();
    words
}

fn make(device: &ID3D12Device, buffer: impl Fn(u64) -> Option<ID3D12Resource>) -> windows::core::Result<Pass> {
    let (root, [keep, mean, place, gather, tally, typical, raise, sky_bands, sky_local, probe]) = pipelines(device, [
        ("KEEP", s!("keep")),
        ("KEEP", s!("mean")),
        ("PLACE", s!("place")),
        ("GATHER", s!("gather")),
        ("TITLE", s!("tally")),
        ("TITLE", s!("typical")),
        ("RAISE", s!("raise")),
        ("SKY", s!("sky_bands")),
        ("SKY", s!("sky_local")),
        ("SKY", s!("sample_probe")),
    ])?;
    let (
        ext_root,
        [
            place_ext,
            gather_ext,
            raise_ext,
            probe_raymiss,
            mirror_ext,
            raymiss,
            alpha_ext,
            air_ext,
            tally_raw,
            secondary_u32,
            secondary_f32,
            secondary_f16,
            lights,
            add_lights,
            cache_depth,
            laser,
            particle,
        ],
    ) = pipelines_from(device, SOURCE_EXT, [
        ("PLACE_EXT", s!("place_ext")),
        ("GATHER_EXT", s!("gather_ext")),
        ("RAISE_EXT", s!("raise_ext")),
        ("PROBE_RAYMISS", s!("clean_probe_raymiss")),
        ("MIRROR_EXT", s!("mirror_ext")),
        ("RAYMISS", s!("bound_raymiss")),
        ("ALPHA_EXT", s!("bound_alpha_ext")),
        ("AIR_EXT", s!("clear_air_ext")),
        ("TALLY_RAW", s!("tally_raw")),
        ("SECONDARY_U32", s!("secondary_u32")),
        ("SECONDARY_F32", s!("secondary_f32")),
        ("SECONDARY_F16", s!("secondary_f16")),
        ("LIGHTS", s!("gather_lights")),
        ("ADD_LIGHTS", s!("add_lights")),
        ("CACHE_DEPTH", s!("cache_depth")),
        ("LASER", s!("march_laser")),
        ("PARTICLE", s!("collide_particles")),
    ])?;
    let (ext_ro_root, raise_ext_ro) =
        match pipelines_from(device, SOURCE_EXT, [("RAISE_EXT\n#define RO_READERS", s!("raise_ext"))]) {
            Ok((r, [p])) => (Some(r), Some(p)),
            Err(_) => (None, None),
        };
    let (ext_ro_all_root, raise_ext_ro_stats, probe_raymiss_ro, mirror_ext_ro, raymiss_ro, alpha_ext_ro, air_ext_ro) =
        match pipelines_from(
            device,
            SOURCE_EXT,
            [
                ("RAISE_EXT\n#define RO_READERS\n#define RO_STATS", s!("raise_ext")),
                ("PROBE_RAYMISS\n#define RO_READERS\n#define RO_STATS", s!("clean_probe_raymiss")),
                ("MIRROR_EXT\n#define RO_READERS\n#define RO_STATS", s!("mirror_ext")),
                ("RAYMISS\n#define RO_READERS\n#define RO_STATS", s!("bound_raymiss")),
                ("ALPHA_EXT\n#define RO_READERS\n#define RO_STATS", s!("bound_alpha_ext")),
                ("AIR_EXT\n#define RO_READERS\n#define RO_STATS", s!("clear_air_ext")),
            ],
        ) {
            Ok((r, [ra, pr, mi, rm, al, ai])) => (Some(r), Some(ra), Some(pr), Some(mi), Some(rm), Some(al), Some(ai)),
            Err(_) => (None, None, None, None, None, None, None),
        };
    let (ext_ro_gather_root, gather_ext_ro) =
        match pipelines_from(device, SOURCE_EXT, [("GATHER_EXT\n#define RO_GATHER", s!("gather_ext"))]) {
            Ok((r, [p])) => (Some(r), Some(p)),
            Err(_) => (None, None),
        };
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    Ok(Pass {
        root,
        ext_root,
        ext_ro_root,
        ext_ro_all_root,
        ext_ro_gather_root,
        keep,
        mean,
        place,
        gather,
        tally,
        typical,
        raise,
        sky_bands,
        sky_local,
        probe,
        place_ext,
        gather_ext,
        gather_ext_ro,
        raise_ext,
        raise_ext_ro,
        raise_ext_ro_stats,
        probe_raymiss,
        probe_raymiss_ro,
        mirror_ext,
        mirror_ext_ro,
        raymiss,
        raymiss_ro,
        alpha_ext,
        alpha_ext_ro,
        air_ext,
        air_ext_ro,
        tally_raw,
        secondary_u32,
        secondary_f32,
        secondary_f16,
        lights,
        add_lights,
        cache_depth,
        laser,
        particle,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
        stats: made(256)?,
        skies: made(SKY_BYTES)?,
        extra: made(EXTRA_BYTES)?,
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        make(&host.device, |bytes| host.uav_buffer(bytes))
            .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light"))
            .ok()
    })
    .as_ref()
}

pub(crate) fn probe_buffers() -> Option<(ID3D12Resource, ID3D12Resource)> {
    if !on() {
        return None;
    }
    pass().map(|p| (p.stats.clone(), p.cells.clone()))
}

/// Enhanced global barrier ordering compute UAV writes and read-only SRV reads
/// across ambient passes without stalling graphics or copy queues, and
/// coalescing with adjacent title enhanced global barriers in [`Rec`].
/// Narrowed enhanced compute UAV-producer global barrier: `AccessBefore` is
/// strictly `UNORDERED_ACCESS` (avoiding unnecessary compute SRV cache flushes
/// on read-only title textures and allowing `Rec::uav_global_subsumed` /
/// `narrow_sync_before` to fold redundant adjacent barriers).
const AMBIENT_CS_UAV_GLOBAL: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
    SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
    SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
    AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    AccessAfter: D3D12_BARRIER_ACCESS(
        D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 | D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0,
    ),
};

fn uav_barrier(list: &crate::host::rec::Rec) {
    if crate::list::enhanced() && list.has_enhanced() {
        // SAFETY: an open list; ambient passes are pure compute UAV dispatches.
        if unsafe { list.global(&AMBIENT_CS_UAV_GLOBAL) } {
            return;
        }
    }
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.barriers(&[barrier]) };
}

/// Targeted enhanced `D3D12_BUFFER_BARRIER`s for our internal `Pass`
/// buffers (`cells`, `points`, `stats`, `skies`, `extra`), ordering compute
/// UAV writes -> compute UAV reads/writes without stalling unrelated title
/// compute shaders behind a global barrier.
fn uav_buf_barriers(list: &crate::host::rec::Rec, resources: &[&ID3D12Resource]) {
    if resources.is_empty() {
        return;
    }
    if crate::list::enhanced() && list.has_enhanced() {
        let mut all_ok = true;
        for &res in resources {
            // SAFETY: every internal `Pass` buffer lives for `'static`; `ManuallyDrop` avoids extra Release.
            let p = unsafe { std::mem::transmute_copy::<ID3D12Resource, ID3D12Resource>(res) };
            let bar = D3D12_BUFFER_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                AccessAfter: D3D12_BARRIER_ACCESS(
                    D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 | D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0,
                ),
                pResource: std::mem::ManuallyDrop::new(Some(p)),
                Offset: 0,
                Size: u64::MAX,
            };
            // SAFETY: open list; internal `'static` `Pass` buffer in `COMMON` layout.
            if !unsafe { list.buffer_barrier(bar) } {
                all_ok = false;
                break;
            }
        }
        if all_ok {
            return;
        }
    }
    uav_barriers(list, resources);
}

/// Targeted enhanced WAR (`SRV|UAV -> UAV`) barrier on internal `Pass` buffers
/// before writing them after an `RO_SRV` reader pass (`raise_ext_ro` / `mirror_ext_ro`).
fn war_buf_barriers(list: &crate::host::rec::Rec, resources: &[&ID3D12Resource]) {
    if resources.is_empty() || !(crate::list::enhanced() && list.has_enhanced()) {
        return;
    }
    for &res in resources {
        // SAFETY: every internal `Pass` buffer lives for `'static`.
        let p = unsafe { std::mem::transmute_copy::<ID3D12Resource, ID3D12Resource>(res) };
        let bar = D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            AccessBefore: D3D12_BARRIER_ACCESS(
                D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0 | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0,
            ),
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            pResource: std::mem::ManuallyDrop::new(Some(p)),
            Offset: 0,
            Size: u64::MAX,
        };
        // SAFETY: open list; internal `'static` `Pass` buffer.
        let _ = unsafe { list.buffer_barrier(bar) };
    }
}

fn uav_barriers(list: &crate::host::rec::Rec, resources: &[&ID3D12Resource]) {
    if resources.is_empty() {
        return;
    }
    let enhanced_on = crate::list::enhanced() && list.has_enhanced();
    let mut legacy = [const {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
            },
        }
    }; 6];
    let mut n = 0usize;
    for &res in resources.iter().take(legacy.len()) {
        // Use targeted enhanced buffer barriers for buffers so compute UAV-to-UAV
        // waits stay scoped to `COMPUTE_SHADING` without emitting a full-GPU
        // `AMBIENT_CS_UAV_GLOBAL` drain; for textures, emit a named legacy UAV
        // barrier (held and coalesced by `Rec`, avoiding global compute drains
        // and any Enhanced Barrier layout mismatch on legacy-tracked textures).
        // SAFETY: live resource handle.
        if enhanced_on && unsafe { res.GetDesc() }.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            // SAFETY: every resource is either a `'static` Pass buffer or kept alive on `list`.
            let p = unsafe { std::mem::transmute_copy::<ID3D12Resource, ID3D12Resource>(res) };
            let bar = D3D12_BUFFER_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                pResource: std::mem::ManuallyDrop::new(Some(p)),
                Offset: 0,
                Size: u64::MAX,
            };
            // SAFETY: an open list; resource is alive for the list's lifetime.
            if unsafe { list.buffer_barrier(bar) } {
                continue;
            }
        }
        // SAFETY: every resource is either a `'static` Pass buffer or kept alive on `list` via `list.keep`.
        let p = unsafe { std::mem::transmute_copy::<ID3D12Resource, ID3D12Resource>(res) };
        legacy[n] = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(p)),
                }),
            },
        };
        n += 1;
    }
    if n > 0 {
        // SAFETY: an open list; every resource is alive for the list's lifetime.
        unsafe { list.barriers(&legacy[..n]) };
    }
}

/// Emits targeted named UAV barriers when the title output resource (`res_a`)
/// is known, avoiding full-GPU legacy null UAV flushes; falls back to a null
/// UAV barrier when the title resource handle is unavailable (raw buffers).
fn sync_uavs(
    list: &crate::host::rec::Rec,
    res_a: Option<&ID3D12Resource>,
    res_b: Option<&ID3D12Resource>,
    extra: &[&ID3D12Resource],
) {
    let Some(a) = res_a else {
        uav_barrier(list);
        return;
    };
    let mut all: [&ID3D12Resource; 6] = [a; 6];
    let mut n = 1usize;
    if let Some(b) = res_b {
        all[n] = b;
        n += 1;
    }
    for &r in extra {
        if n < all.len() {
            all[n] = r;
            n += 1;
        }
    }
    uav_barriers(list, &all[..n]);
}

static KEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Views passed from `draw.rs` for the bound title compute dispatch.
pub(crate) struct Views {
    /// Primary UAV (`u0`): output image or buffer the title's program wrote.
    pub(crate) image: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Host resource backing `image` (when known) for targeted named UAV barriers.
    pub(crate) image_res: Option<ID3D12Resource>,
    /// Primary SRV (`t0`): scene depth (or probe headers / light list / laser list / particle counts).
    pub(crate) depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Auxiliary SRV 1 (`t1`): `RAW_LIGHT` / ray metadata / ray dirs / light colors / laser mask / particle emitters.
    pub(crate) aux0: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// Auxiliary SRV 2 (`t2`): title's 288-byte view constants buffer (`view288`).
    pub(crate) aux1: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// Scene Stencil SRV (`(0, 464)`, `X32_TYPELESS_G8X24_UINT`, bit 3 = `IS_INTERIOR`).
    pub(crate) stencil: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// GBuffer World Normal SRV (`(1, 16)`, 12+12-bit octahedral packed RGB8).
    pub(crate) normal: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// Secondary UAV (`u6`): Rough-Surface Specular GI (`(1, 160)`/`(1, 168)`) for `Resolve`,
    /// or hit-distance buffer (`(1, 104)`) for `ProbeRayMiss`.
    pub(crate) aux_uav: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// Host resource backing `aux_uav` (when known) for targeted named UAV barriers.
    pub(crate) aux_uav_res: Option<ID3D12Resource>,
    /// Output format (used by `Role::Secondary` to pick `u32` vs `f32` vs `f16` UAV).
    pub(crate) format: u32,
    /// Image dimensions (or `[ray_count, 1]` for `ProbeRayMiss`, `[groups_x, emitter_idx]` for `Particle`).
    pub(crate) size: [u32; 2],
    #[allow(dead_code)]
    pub(crate) slices: u32,
    /// Title's sky probe cube SRV (`Role::RayMiss`).
    pub(crate) probe: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    /// `[near, tan_y]` read from the title's view constants buffer.
    pub(crate) camera: Option<[f32; 2]>,
    /// Extra per-dispatch flags forwarded to `extra_u` (`words[15]`):
    /// - `Role::RayMiss`: `reflect_type` (`0 = Opaque`, `1 = Glass`, `2 = Water`)
    /// - `Role::Reflect`: bit 2 (`4`) = read depth from `.y` channel (`ALPHA_DEPTH` `t58`)
    pub(crate) flags: u32,
}

/// Runs the appropriate no-RT stand-in pass(es) immediately after the title's
/// compute dispatch of `role`.
pub fn after(list: &HostList, role: Role, views: &Views) -> bool {
    use std::sync::atomic::Ordering;
    let Some(pass) = pass() else {
        return false;
    };
    let (level, constant) = match set() {
        Set::Off => return false,
        Set::Estimate(_) => (live::level(), 0.0f32),
        Set::Constant(_) => (0.0, live::level()),
    };
    let reflect = reflect_level();
    let glass = glass_reflect_level();
    let water = water_reflect_level();
    let raymiss = raymiss_reflect_level();
    let alpha = alpha_limit();
    let air_lim = air();
    let secondary = secondary_level();
    let lights = lights_level();
    let laser_depth = laser_depth_on();
    let particle_depth = particle_depth_on();
    let any_extra = reflect > 0.0 || glass > 0.0 || water > 0.0 || raymiss > 0.0 || alpha > 0.0 || air_lim > 0.0;
    let lit = level > 0.0 || constant > 0.0;
    let need_depth_cache = laser_depth || particle_depth || lit || any_extra;

    let wanted = match role {
        Role::Reflect(k) => match k.target {
            ReflectTarget::Opaque => any_extra && GATHERED.load(Ordering::Relaxed),
            ReflectTarget::Glass => glass > 0.0 && GATHERED.load(Ordering::Relaxed) && SKY_READY.load(Ordering::Relaxed),
            ReflectTarget::Water => water > 0.0 && GATHERED.load(Ordering::Relaxed) && SKY_READY.load(Ordering::Relaxed),
        },
        Role::Radiance => lit || any_extra,
        Role::ProbeRayMiss => {
            lit && constant == 0.0
                && GATHERED.load(Ordering::Relaxed)
                && DEPTH_CACHED.load(Ordering::Relaxed)
                && views.aux0.is_some()
                && views.aux1.is_some()
                && views.aux_uav.is_some()
                && views.size[0] > 0
        }
        Role::Resolve { .. } => lit || any_extra || need_depth_cache,
        Role::Air => lit && constant == 0.0 && air_lim > 0.0 && GATHERED.load(Ordering::Relaxed),
        Role::Alpha => alpha > 0.0 && GATHERED.load(Ordering::Relaxed),
        Role::RayMiss => {
            (any_extra && views.probe.is_some())
                || (raymiss > 0.0
                    && GATHERED.load(Ordering::Relaxed)
                    && SKY_READY.load(Ordering::Relaxed)
                    && views.aux0.is_some()
                    && views.aux1.is_some()
                    && views.size[0] > 0
                    && views.size[1] > 0)
        }
        Role::Secondary => secondary > 0.0 && matches!(views.format, 42 | 26 | 10),
        Role::Lights => lights > 0.0 && views.aux0.is_some() && views.aux1.is_some(),
        Role::Laser => laser_depth && DEPTH_CACHED.load(Ordering::Relaxed) && views.aux0.is_some(),
        Role::Particle => particle_depth && DEPTH_CACHED.load(Ordering::Relaxed) && views.aux0.is_some(),
    };
    if !wanted {
        return false;
    }
    let kept = KEPT.load(Ordering::Relaxed);
    if !matches!(
        role,
        Role::Radiance
            | Role::ProbeRayMiss
            | Role::RayMiss
            | Role::Secondary
            | Role::Lights
            | Role::Laser
            | Role::Particle
            | Role::Resolve { .. }
    ) && constant == 0.0
        && !kept
    {
        return false;
    }
    if matches!(role, Role::Resolve { .. }) && constant == 0.0 && !kept && !need_depth_cache {
        return false;
    }
    if role.is_reflect() && views.size != GATHERED_SIZE.lock().map_or([0; 2], |s| *s) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(size = ?views.size, "no stand-in for the reflections: another size than the diffuse light's");
        });
        return false;
    }
    let camera = if crate::live::AMBIENT_CAMERA.get() {
        views.camera.unwrap_or(FALLBACK_CAMERA)
    } else {
        FALLBACK_CAMERA
    };
    static SAID: Mutex<u32> = Mutex::new(0);
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if *said < 16 {
            *said += 1;
            tracing::info!(
                ?role,
                size = ?views.size,
                near = camera[0],
                tan_y = camera[1],
                level,
                constant,
                reflect,
                glass,
                water,
                raymiss,
                alpha,
                air = air_lim,
                secondary,
                lights,
                has_stencil = views.stencil.is_some(),
                has_normal = views.normal.is_some(),
                has_rough_spec = matches!(role, Role::Resolve { .. }) && views.aux_uav.is_some(),
                "a stand-in for the indirect light"
            );
        }
    }
    list.keep(&pass.cells);
    list.keep(&pass.points);
    list.keep(&pass.stats);
    list.keep(&pass.skies);
    list.keep(&pass.extra);
    if let Some(res) = views.image_res.as_ref() {
        list.keep(res);
    }
    if let Some(res) = views.aux_uav_res.as_ref() {
        list.keep(res);
    }
    let img_res = views.image_res.as_ref();
    let aux_res = views.aux_uav_res.as_ref();
    let local_gate = crate::live::AMBIENT_LOCAL_GATE.get();
    let l = &list.list;

    // Bind `pass.ext_root` (`b0(16), t0, t1, t2, u0, u6, u1..u5`).
    let bind_ext = |words: &[u32; 16],
                    t0: D3D12_GPU_DESCRIPTOR_HANDLE,
                    t1: D3D12_GPU_DESCRIPTOR_HANDLE,
                    t2: D3D12_GPU_DESCRIPTOR_HANDLE,
                    u0: D3D12_GPU_DESCRIPTOR_HANDLE,
                    u6: D3D12_GPU_DESCRIPTOR_HANDLE| unsafe {
        let s = l.quiet();
        s.SetComputeRootSignature(&pass.ext_root);
        s.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
        s.SetComputeRootDescriptorTable(1, t0);
        s.SetComputeRootDescriptorTable(2, t1);
        s.SetComputeRootDescriptorTable(3, t2);
        s.SetComputeRootDescriptorTable(4, u0);
        s.SetComputeRootDescriptorTable(5, u6);
        s.SetComputeRootUnorderedAccessView(6, pass.cells.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(7, pass.points.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(8, pass.stats.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(9, pass.skies.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(10, pass.extra.GetGPUVirtualAddress());
    };
    let use_ro_srv = crate::list::enhanced() && l.has_enhanced();
    let bind_ext_ro = |root: &ID3D12RootSignature,
                       ro_stats: bool,
                       words: &[u32; 16],
                       t0: D3D12_GPU_DESCRIPTOR_HANDLE,
                       t1: D3D12_GPU_DESCRIPTOR_HANDLE,
                       t2: D3D12_GPU_DESCRIPTOR_HANDLE,
                       u0: D3D12_GPU_DESCRIPTOR_HANDLE,
                       u6: D3D12_GPU_DESCRIPTOR_HANDLE| unsafe {
        let s = l.quiet();
        s.SetComputeRootSignature(root);
        s.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
        s.SetComputeRootDescriptorTable(1, t0);
        s.SetComputeRootDescriptorTable(2, t1);
        s.SetComputeRootDescriptorTable(3, t2);
        s.SetComputeRootDescriptorTable(4, u0);
        s.SetComputeRootDescriptorTable(5, u6);
        s.SetComputeRootShaderResourceView(6, pass.cells.GetGPUVirtualAddress());
        s.SetComputeRootShaderResourceView(7, pass.points.GetGPUVirtualAddress());
        if ro_stats {
            s.SetComputeRootShaderResourceView(8, pass.stats.GetGPUVirtualAddress());
        } else {
            s.SetComputeRootUnorderedAccessView(8, pass.stats.GetGPUVirtualAddress());
        }
        s.SetComputeRootShaderResourceView(9, pass.skies.GetGPUVirtualAddress());
        s.SetComputeRootShaderResourceView(10, pass.extra.GetGPUVirtualAddress());
    };
    let bind_ext_ro_gather = |root: &ID3D12RootSignature,
                              words: &[u32; 16],
                              t0: D3D12_GPU_DESCRIPTOR_HANDLE,
                              t1: D3D12_GPU_DESCRIPTOR_HANDLE,
                              t2: D3D12_GPU_DESCRIPTOR_HANDLE,
                              u0: D3D12_GPU_DESCRIPTOR_HANDLE,
                              u6: D3D12_GPU_DESCRIPTOR_HANDLE| unsafe {
        let s = l.quiet();
        s.SetComputeRootSignature(root);
        s.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
        s.SetComputeRootDescriptorTable(1, t0);
        s.SetComputeRootDescriptorTable(2, t1);
        s.SetComputeRootDescriptorTable(3, t2);
        s.SetComputeRootDescriptorTable(4, u0);
        s.SetComputeRootDescriptorTable(5, u6);
        s.SetComputeRootShaderResourceView(6, pass.cells.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(7, pass.points.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(8, pass.stats.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(9, pass.skies.GetGPUVirtualAddress());
        s.SetComputeRootUnorderedAccessView(10, pass.extra.GetGPUVirtualAddress());
    };
    let dispatch = |pso: &ID3D12PipelineState, x, y, z| unsafe {
        l.quiet().SetPipelineState(pso);
        l.list_for_compute().Dispatch(x, y, z);
    };

    // SAFETY: an open list with the title's view heap set; internal buffers
    // are kept alive via `list.keep`.
    unsafe {
        match role {
            Role::ProbeRayMiss => {
                let screen = GATHERED_SIZE.lock().map_or([2560, 1440], |s| *s);
                if screen[0] == 0 || screen[1] == 0 {
                    return false;
                }
                let ray_count = views.size[0];
                let mut words = [0u32; 16];
                words[0] = level.to_bits();
                words[4] = camera[0].to_bits();
                words[5] = camera[1].to_bits();
                words[6] = screen[0];
                words[7] = screen[1];
                words[15] = ray_count;
                list.time_pipeline("ambient_probe_raymiss");
                sync_uavs(l, img_res, aux_res, &[]);
                if use_ro_srv
                    && let (Some(ro_root), Some(ro_pso)) =
                        (pass.ext_ro_all_root.as_ref(), pass.probe_raymiss_ro.as_ref())
                {
                    bind_ext_ro(
                        ro_root,
                        true,
                        &words,
                        views.depth,
                        views.aux0.unwrap(),
                        views.aux1.unwrap(),
                        views.image,
                        views.aux_uav.unwrap(),
                    );
                    dispatch(ro_pso, ray_count.div_ceil(64), 1, 1);
                } else {
                    bind_ext(
                        &words,
                        views.depth,
                        views.aux0.unwrap(),
                        views.aux1.unwrap(),
                        views.image,
                        views.aux_uav.unwrap(),
                    );
                    dispatch(&pass.probe_raymiss, ray_count.div_ceil(64), 1, 1);
                }
                sync_uavs(l, img_res, aux_res, &[]);
                return true;
            }
            Role::RayMiss => {
                list.time_pipeline("ambient_raymiss");
                let mut probe_ran = false;
                if let Some(probe) = views.probe {
                    static LAST_PROBE_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
                    let cur_frame = crate::frame::current();
                    if LAST_PROBE_FRAME.swap(cur_frame, Ordering::Relaxed) != cur_frame {
                        war_buf_barriers(l, &[&pass.stats, &pass.skies]);
                        let mut pwords = [0u32; 15];
                        pwords[13] = if crate::live::REFLECT_SKYLIT.get() { 1.0f32 } else { 0.0 }.to_bits();
                        let s = l.quiet();
                        s.SetComputeRootSignature(&pass.root);
                        s.SetComputeRoot32BitConstants(0, 15, pwords.as_ptr().cast(), 0);
                        s.SetComputeRootUnorderedAccessView(5, pass.stats.GetGPUVirtualAddress());
                        s.SetComputeRootDescriptorTable(7, probe);
                        dispatch(&pass.probe, 1, 1, 1);
                        PROBE_SAMPLED.store(true, Ordering::Relaxed);
                        probe_ran = true;
                    }
                }
                if raymiss > 0.0
                    && GATHERED.load(Ordering::Relaxed)
                    && SKY_READY.load(Ordering::Relaxed)
                    && let (Some(meta), Some(view_buf)) = (views.aux0, views.aux1)
                    && views.size[0] > 0
                    && views.size[1] > 0
                {
                    use crate::live::{REFLECT_LEAST, REFLECT_MOST, REFLECT_SKYLIT};
                    let base = reflect_words_gated(
                        raymiss,
                        REFLECT_MOST.get().max(0.0),
                        REFLECT_LEAST.get().max(0.0),
                        views.size,
                        camera,
                        1.0,
                        REFLECT_SKYLIT.get(),
                        local_gate,
                    );
                    let mut words = [0u32; 16];
                    words[..15].copy_from_slice(&base);
                    words[15] = views.flags;
                    if probe_ran {
                        sync_uavs(l, img_res, None, &[&pass.stats]);
                    } else {
                        sync_uavs(l, img_res, None, &[]);
                    }
                    if use_ro_srv
                        && let (Some(ro_root), Some(ro_pso)) =
                            (pass.ext_ro_all_root.as_ref(), pass.raymiss_ro.as_ref())
                    {
                        bind_ext_ro(ro_root, true, &words, views.depth, meta, view_buf, views.image, views.image);
                        dispatch(ro_pso, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
                    } else {
                        bind_ext(&words, views.depth, meta, view_buf, views.image, views.image);
                        dispatch(&pass.raymiss, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
                    }
                    sync_uavs(l, img_res, None, &[]);
                } else if probe_ran {
                    uav_buf_barriers(l, &[&pass.stats]);
                }
                return true;
            }
            Role::Secondary => {
                let [strength, radius] = shade();
                let mut words = [0u32; 16];
                for (to, v) in words.iter_mut().zip([secondary, 0.0, strength, radius, camera[0], camera[1]]) {
                    *to = v.to_bits();
                }
                words[6] = views.size[0];
                words[7] = views.size[1];
                list.time_pipeline("ambient_secondary");
                sync_uavs(l, img_res, None, &[]);
                bind_ext(&words, views.depth, views.depth, views.depth, views.image, views.image);
                let pso = match views.format {
                    42 => &pass.secondary_u32,
                    26 => &pass.secondary_f32,
                    _ => &pass.secondary_f16,
                };
                dispatch(pso, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
                sync_uavs(l, img_res, None, &[]);
                return true;
            }
            Role::Lights => {
                list.time_pipeline("ambient_lights");
                let words = [0u32; 16];
                bind_ext(&words, views.depth, views.aux0.unwrap(), views.aux1.unwrap(), views.image, views.image);
                dispatch(&pass.lights, 1, 1, 1);
                uav_buf_barriers(l, &[&pass.extra]);
                LIGHTS_READY.store(true, Ordering::Relaxed);
                return true;
            }
            Role::Laser => {
                list.time_pipeline("ambient_laser");
                let words = [0u32; 16];
                sync_uavs(l, img_res, None, &[]);
                bind_ext(&words, views.depth, views.aux0.unwrap(), views.depth, views.image, views.image);
                dispatch(&pass.laser, 12, 1, 1);
                sync_uavs(l, img_res, None, &[]);
                return true;
            }
            Role::Particle => {
                list.time_pipeline("ambient_particle");
                let mut words = [0u32; 16];
                words[15] = views.size[1];
                let groups_x = if views.size[0] > 0 { views.size[0].min(1024) } else { 256 };
                sync_uavs(l, img_res, None, &[]);
                bind_ext(&words, views.depth, views.aux0.unwrap(), views.depth, views.image, views.image);
                dispatch(&pass.particle, groups_x, 1, 1);
                sync_uavs(l, img_res, None, &[]);
                return true;
            }
            _ => {}
        }

        let reflect_skylit = crate::live::REFLECT_SKYLIT.get() && views.probe.is_some();
        let words = if let Role::Reflect(k) = role {
            use crate::live::{REFLECT_LEAST, REFLECT_MOST};
            let share = match k.target {
                ReflectTarget::Opaque => reflect,
                ReflectTarget::Glass => glass,
                ReflectTarget::Water => water,
            };
            reflect_words_gated(
                share,
                REFLECT_MOST.get().max(0.0),
                REFLECT_LEAST.get().max(0.0),
                views.size,
                camera,
                1.0,
                reflect_skylit,
                local_gate,
            )
        } else {
            let [strength, radius] = shade();
            let floats = [level, constant, strength, radius, camera[0], camera[1]];
            let mut words = [0u32; 15];
            for (to, v) in words.iter_mut().zip(floats) {
                *to = v.to_bits();
            }
            words[6] = views.size[0];
            words[7] = views.size[1];
            words[8] = follow(role).to_bits();
            words[9] = if role == Role::Alpha { alpha } else { 4.0f32 }.to_bits();
            words[10] = air_lim.to_bits();
            words[11] = u32::from(if role == Role::Alpha { local_gate } else { crate::lightprobe::on() });
            words[12] = settle().map_or(0.0, |s| s.jump).to_bits();
            words[13] = settle().map_or(0.0, |s| s.fresh).to_bits();
            words[14] = (frame_ms(role) / 1000.0).to_bits();
            words
        };
        let bind_main = || {
            let s = l.quiet();
            s.SetComputeRootSignature(&pass.root);
            s.SetComputeRoot32BitConstants(0, 15, words.as_ptr().cast(), 0);
            s.SetComputeRootDescriptorTable(1, views.depth);
            s.SetComputeRootDescriptorTable(2, views.image);
            s.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
            s.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
            s.SetComputeRootUnorderedAccessView(5, pass.stats.GetGPUVirtualAddress());
            s.SetComputeRootUnorderedAccessView(6, pass.skies.GetGPUVirtualAddress());
            if role.is_reflect() {
                s.SetComputeRootDescriptorTable(7, views.probe.unwrap_or(views.depth));
            }
        };
        let [w, h] = [views.size[0].div_ceil(8), views.size[1].div_ceil(8)];
        let [px, py, pz] = POINTS_GROUPS;
        match role {
            Role::ProbeRayMiss
            | Role::RayMiss
            | Role::Secondary
            | Role::Lights
            | Role::Laser
            | Role::Particle => {
                unreachable!()
            }
            Role::Radiance => {
                list.time_pipeline("ambient_radiance");
                sync_uavs(l, img_res, None, &[]);
                bind_main();
                dispatch(&pass.keep, 8, 9, 1);
                uav_buf_barriers(l, &[&pass.cells]);
                dispatch(&pass.mean, 1, 1, 1);
                uav_buf_barriers(l, &[&pass.cells, &pass.stats]);
                KEPT.store(true, Ordering::Relaxed);
            }
            Role::Air => {
                list.time_pipeline("ambient_air");
                let mut ewords = [0u32; 16];
                ewords[..15].copy_from_slice(&words);
                ewords[15] = u32::from(crate::live::AMBIENT_WINDOW_AIR.get());
                sync_uavs(l, img_res, None, &[]);
                if use_ro_srv
                    && let (Some(ro_root), Some(ro_pso)) =
                        (pass.ext_ro_all_root.as_ref(), pass.air_ext_ro.as_ref())
                {
                    bind_ext_ro(ro_root, true, &ewords, views.depth, views.depth, views.depth, views.image, views.image);
                    dispatch(ro_pso, w, h, 1);
                } else {
                    bind_ext(&ewords, views.depth, views.depth, views.depth, views.image, views.image);
                    dispatch(&pass.air_ext, w, h, 1);
                }
                sync_uavs(l, img_res, None, &[]);
            }
            Role::Alpha => {
                list.time_pipeline("ambient_alpha");
                let mut ewords = [0u32; 16];
                ewords[..15].copy_from_slice(&words);
                ewords[15] = u32::from(crate::live::AMBIENT_WINDOW_AIR.get());
                sync_uavs(l, img_res, None, &[]);
                if use_ro_srv
                    && let (Some(ro_root), Some(ro_pso)) =
                        (pass.ext_ro_all_root.as_ref(), pass.alpha_ext_ro.as_ref())
                {
                    bind_ext_ro(ro_root, true, &ewords, views.depth, views.depth, views.depth, views.image, views.image);
                    dispatch(ro_pso, views.size[0].div_ceil(8), views.size[1].div_ceil(4), 1);
                } else {
                    bind_ext(&ewords, views.depth, views.depth, views.depth, views.image, views.image);
                    dispatch(&pass.alpha_ext, views.size[0].div_ceil(8), views.size[1].div_ceil(4), 1);
                }
                sync_uavs(l, img_res, None, &[]);
            }
            Role::Resolve { .. } => {
                let do_estimate = (lit || any_extra) && constant == 0.0 && kept;
                let use_raw_tally = do_estimate && views.aux0.is_some();
                let do_add_lights = do_estimate && lights > 0.0 && LIGHTS_READY.load(Ordering::Relaxed);
                let do_cache_depth = need_depth_cache && views.aux1.is_some();
                let do_raise = lit && (constant > 0.0 || kept);
                let has_stencil = views.stencil.is_some();
                let has_normal = views.normal.is_some();
                let has_rough_spec = views.aux_uav.is_some();

                let mut u0_synced = false;
                if do_estimate || do_cache_depth {
                    list.time_pipeline("ambient_resolve_prep");
                }
                if do_estimate && !use_raw_tally {
                    sync_uavs(l, img_res, None, &[]);
                    u0_synced = true;
                }
                // Phase 1: `place`/`place_ext` (`cells`), `tally`/`tally_raw` (`skies[LOCAL_RAW..]` + `stats[TALLY..]`),
                // and `cache_depth` (`extra` CamFrame + 640x360 signed depth+stencil + 20x12 tile zone flags).
                let mut on_main = false;
                if do_estimate || do_cache_depth {
                    war_buf_barriers(l, &[&pass.cells, &pass.points, &pass.stats, &pass.skies, &pass.extra]);
                    if do_estimate {
                        if has_stencil {
                            let mut ewords = [0u32; 16];
                            ewords[..15].copy_from_slice(&words);
                            ewords[15] = 1;
                            bind_ext(
                                &ewords,
                                views.depth,
                                views.stencil.unwrap(),
                                views.depth,
                                views.image,
                                views.image,
                            );
                            dispatch(&pass.place_ext, 8, 9, 1);
                            on_main = false;
                        } else {
                            bind_main();
                            on_main = true;
                            dispatch(&pass.place, 8, 9, 1);
                        }
                        if !use_raw_tally {
                            if !on_main {
                                bind_main();
                                on_main = true;
                            }
                            dispatch(&pass.tally, px, py, pz);
                        }
                    }
                    if use_raw_tally {
                        let mut ewords = [0u32; 16];
                        ewords[..15].copy_from_slice(&words);
                        ewords[15] = u32::from(has_stencil);
                        bind_ext(
                            &ewords,
                            views.depth,
                            views.aux0.unwrap(),
                            views.stencil.unwrap_or(views.depth),
                            views.image,
                            views.image,
                        );
                        dispatch(&pass.tally_raw, px, py, pz);
                        on_main = false;
                    }
                    if do_cache_depth {
                        let mut ewords = [0u32; 16];
                        ewords[..15].copy_from_slice(&words);
                        ewords[15] = u32::from(has_stencil);
                        bind_ext(
                            &ewords,
                            views.depth,
                            views.stencil.unwrap_or(views.depth),
                            views.aux1.unwrap(),
                            views.image,
                            views.image,
                        );
                        dispatch(&pass.cache_depth, TILE_W, TILE_H, 1);
                        DEPTH_CACHED.store(true, Ordering::Relaxed);
                        on_main = false;
                    }
                    match (do_estimate, do_cache_depth) {
                        (true, true) => uav_buf_barriers(l, &[&pass.cells, &pass.stats, &pass.skies, &pass.extra]),
                        (true, false) => uav_buf_barriers(l, &[&pass.cells, &pass.stats, &pass.skies]),
                        (false, true) => uav_buf_barriers(l, &[&pass.extra]),
                        (false, false) => {}
                    }
                }
                // Phase 2: `gather`/`gather_ext` (`points` + `skies[0..PX*PY]` + `extra[EXTRA_GRID_Z..]`),
                // `typical` (`stats[TITLE_AT]`), and overlapped `sky_bands`/`sky_local`
                // (hiding `ambient_reflect_prep` behind `gather_ext`'s 450 groups).
                if do_estimate {
                    list.time_pipeline("ambient_resolve_gather");
                    let mut fused_add_lights = false;
                    if has_stencil && do_cache_depth {
                        let mut ewords = [0u32; 16];
                        ewords[..15].copy_from_slice(&words);
                        // Fuse `add_lights` directly into `gather_ext` when active,
                        // eliminating a 160x90 dispatch, UAV barrier, and `points` RMW.
                        ewords[15] = if do_add_lights { lights.to_bits() } else { 0 };
                        if use_ro_srv
                            && let (Some(ro_root), Some(ro_pso)) =
                                (pass.ext_ro_gather_root.as_ref(), pass.gather_ext_ro.as_ref())
                        {
                            bind_ext_ro_gather(
                                ro_root,
                                &ewords,
                                views.depth,
                                views.depth,
                                views.depth,
                                views.image,
                                views.image,
                            );
                            dispatch(ro_pso, 160u32.div_ceil(16), 90u32.div_ceil(4), 1);
                        } else {
                            bind_ext(&ewords, views.depth, views.depth, views.depth, views.image, views.image);
                            dispatch(&pass.gather_ext, 160u32.div_ceil(16), 90u32.div_ceil(4), 1);
                        }
                        fused_add_lights = do_add_lights;
                        bind_main();
                    } else {
                        if !on_main {
                            bind_main();
                        }
                        dispatch(&pass.gather, px, py, pz);
                    }
                    dispatch(&pass.typical, 1, 1, 1);
                    if any_extra {
                        dispatch(&pass.sky_bands, 1, 1, 1);
                        dispatch(&pass.sky_local, px, py, pz);
                        SKY_READY.store(true, Ordering::Relaxed);
                        SKY_FRESH.store(true, Ordering::Release);
                    }
                    GATHERED.store(true, Ordering::Relaxed);
                    if let Ok(mut size) = GATHERED_SIZE.lock() {
                        *size = views.size;
                    }
                    if do_add_lights && !fused_add_lights {
                        uav_buf_barriers(l, &[&pass.points, &pass.stats, &pass.skies]);
                        list.time_pipeline("ambient_resolve_lights");
                        let mut ewords = [0u32; 16];
                        ewords[..15].copy_from_slice(&words);
                        ewords[0] = lights.to_bits();
                        bind_ext(
                            &ewords,
                            views.depth,
                            views.aux0.unwrap_or(views.depth),
                            views.aux1.unwrap_or(views.depth),
                            views.image,
                            views.image,
                        );
                        dispatch(&pass.add_lights, px, py, pz);
                        if do_raise {
                            if !u0_synced {
                                sync_uavs(l, img_res, aux_res, &[&pass.points, &pass.extra]);
                                u0_synced = true;
                            } else if let Some(a) = aux_res {
                                uav_barriers(l, &[a, &pass.points, &pass.extra]);
                            } else {
                                uav_buf_barriers(l, &[&pass.points, &pass.extra]);
                            }
                        } else {
                            uav_buf_barriers(l, &[&pass.points, &pass.extra]);
                        }
                    } else if do_raise {
                        if !u0_synced {
                            sync_uavs(l, img_res, aux_res, &[&pass.points, &pass.stats, &pass.skies, &pass.extra]);
                            u0_synced = true;
                        } else if let Some(a) = aux_res {
                            uav_barriers(l, &[a, &pass.points, &pass.stats, &pass.skies, &pass.extra]);
                        } else {
                            uav_buf_barriers(l, &[&pass.points, &pass.stats, &pass.skies, &pass.extra]);
                        }
                    } else {
                        uav_buf_barriers(l, &[&pass.points, &pass.stats, &pass.skies, &pass.extra]);
                    }
                }
                // Phase 3: Full-res Diffuse + Rough-Specular GI (`raise_ext`).
                if do_raise {
                    list.time_pipeline("ambient_resolve_raise");
                    if !u0_synced {
                        sync_uavs(l, img_res, aux_res, &[]);
                    }
                    if has_stencil || has_normal || has_rough_spec {
                        let mut ewords = [0u32; 16];
                        ewords[..15].copy_from_slice(&words);
                        ewords[15] = u32::from(has_stencil)
                            | (u32::from(has_normal) << 1)
                            | (u32::from(has_rough_spec) << 2);
                        if use_ro_srv
                            && !crate::lightprobe::on()
                            && let (Some(ro_root), Some(ro_pso)) =
                                (pass.ext_ro_all_root.as_ref(), pass.raise_ext_ro_stats.as_ref())
                        {
                            bind_ext_ro(
                                ro_root,
                                true,
                                &ewords,
                                views.depth,
                                views.stencil.unwrap_or(views.depth),
                                views.normal.unwrap_or(views.depth),
                                views.image,
                                views.aux_uav.unwrap_or(views.image),
                            );
                            dispatch(ro_pso, w, h, 1);
                        } else if use_ro_srv
                            && let (Some(ro_root), Some(ro_pso)) =
                                (pass.ext_ro_root.as_ref(), pass.raise_ext_ro.as_ref())
                        {
                            bind_ext_ro(
                                ro_root,
                                false,
                                &ewords,
                                views.depth,
                                views.stencil.unwrap_or(views.depth),
                                views.normal.unwrap_or(views.depth),
                                views.image,
                                views.aux_uav.unwrap_or(views.image),
                            );
                            dispatch(ro_pso, w, h, 1);
                        } else {
                            bind_ext(
                                &ewords,
                                views.depth,
                                views.stencil.unwrap_or(views.depth),
                                views.normal.unwrap_or(views.depth),
                                views.image,
                                views.aux_uav.unwrap_or(views.image),
                            );
                            dispatch(&pass.raise_ext, w, h, 1);
                        }
                    } else {
                        bind_main();
                        dispatch(&pass.raise, w, h, 1);
                    }
                    if crate::lightprobe::on() {
                        sync_uavs(l, img_res, aux_res, &[&pass.stats]);
                    } else {
                        sync_uavs(l, img_res, aux_res, &[]);
                    }
                }
            }
            Role::Reflect(k) => {
                let target_bits = match k.target {
                    ReflectTarget::Opaque => 0u32,
                    ReflectTarget::Glass => 1u32,
                    ReflectTarget::Water => 2u32,
                };
                let extra_u = target_bits | (views.flags & 4);
                if k.target == ReflectTarget::Opaque {
                    let need_sky = !SKY_FRESH.swap(false, Ordering::AcqRel);
                    let probe_ran = reflect_skylit && !PROBE_SAMPLED.swap(false, Ordering::Relaxed);
                    if need_sky || probe_ran {
                        list.time_pipeline("ambient_reflect_prep");
                        match (need_sky, probe_ran) {
                            (true, true) => war_buf_barriers(l, &[&pass.skies, &pass.stats]),
                            (true, false) => war_buf_barriers(l, &[&pass.skies]),
                            (false, true) => war_buf_barriers(l, &[&pass.stats]),
                            (false, false) => {}
                        }
                        bind_main();
                        if need_sky {
                            dispatch(&pass.sky_bands, 1, 1, 1);
                            dispatch(&pass.sky_local, px, py, pz);
                        }
                        if probe_ran {
                            dispatch(&pass.probe, 1, 1, 1);
                        }
                    }
                    SKY_READY.store(true, Ordering::Relaxed);
                    if reflect > 0.0 {
                        list.time_pipeline("ambient_reflect_opaque");
                        let mut ewords = [0u32; 16];
                        ewords[..15].copy_from_slice(&words);
                        ewords[15] = extra_u;
                        match (need_sky, probe_ran) {
                            (true, true) => sync_uavs(l, img_res, None, &[&pass.skies, &pass.stats]),
                            (true, false) => sync_uavs(l, img_res, None, &[&pass.skies]),
                            (false, true) => sync_uavs(l, img_res, None, &[&pass.stats]),
                            (false, false) => sync_uavs(l, img_res, None, &[]),
                        }
                        if use_ro_srv
                            && let (Some(ro_root), Some(ro_pso)) =
                                (pass.ext_ro_all_root.as_ref(), pass.mirror_ext_ro.as_ref())
                        {
                            bind_ext_ro(
                                ro_root,
                                true,
                                &ewords,
                                views.depth,
                                views.depth,
                                views.depth,
                                views.image,
                                views.image,
                            );
                            dispatch(ro_pso, w, h, 1);
                        } else {
                            bind_ext(&ewords, views.depth, views.depth, views.depth, views.image, views.image);
                            dispatch(&pass.mirror_ext, w, h, 1);
                        }
                        sync_uavs(l, img_res, None, &[]);
                    } else if need_sky && probe_ran {
                        uav_buf_barriers(l, &[&pass.skies, &pass.stats]);
                    } else if need_sky {
                        uav_buf_barriers(l, &[&pass.skies]);
                    } else if probe_ran {
                        uav_buf_barriers(l, &[&pass.stats]);
                    }
                } else {
                    list.time_pipeline(match k.target {
                        ReflectTarget::Glass => "ambient_reflect_glass",
                        ReflectTarget::Water => "ambient_reflect_water",
                        ReflectTarget::Opaque => unreachable!(),
                    });
                    let mut ewords = [0u32; 16];
                    ewords[..15].copy_from_slice(&words);
                    ewords[15] = extra_u;
                    sync_uavs(l, img_res, None, &[]);
                    if use_ro_srv
                        && let (Some(ro_root), Some(ro_pso)) =
                            (pass.ext_ro_all_root.as_ref(), pass.mirror_ext_ro.as_ref())
                    {
                        bind_ext_ro(
                            ro_root,
                            true,
                            &ewords,
                            views.depth,
                            views.depth,
                            views.depth,
                            views.image,
                            views.image,
                        );
                        dispatch(ro_pso, w, h, 1);
                    } else {
                        bind_ext(&ewords, views.depth, views.depth, views.depth, views.image, views.image);
                        dispatch(&pass.mirror_ext, w, h, 1);
                    }
                    sync_uavs(l, img_res, None, &[]);
                }
            }
        }
    }
    true
}

static GATHERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PROBE_SAMPLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static GATHERED_SIZE: Mutex<[u32; 2]> = Mutex::new([0; 2]);
static SKY_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SKY_FRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LIGHTS_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DEPTH_CACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(parse(""), Set::Off);
        assert_eq!(parse("off"), Set::Off);
        assert_eq!(parse("0"), Set::Off);
        assert_eq!(parse("0.8"), Set::Estimate(0.8));
        assert_eq!(parse("constant:0.3"), Set::Constant(0.3));
        assert_eq!(parse("constant:nan"), Set::Off);
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped.."), Some(Role::Resolve { cb: false }));
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_ReflectiveCaustics.."), Some(Role::Resolve { cb: false }));
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_CB_1234.."), Some(Role::Resolve { cb: true }));
        assert_eq!(
            role(b"..CS_ScreenProbes_TemporalResolve_CB_ReflectiveCaustics.."),
            Some(Role::Resolve { cb: true })
        );
        assert_eq!(role(b"..CS_ScreenProbe_RayMiss_b48d48f8.."), Some(Role::ProbeRayMiss));
        assert_eq!(role(b"..CS_CacheScreenSpaceRadiance_eed2fc35.."), Some(Role::Radiance));
        assert_eq!(role(b"CS_AccumulateLocalLightInscatteringVolume_7e2f5eef"), Some(Role::Air));
        assert_eq!(role(b"..CS_SpatialFilterAlpha_0b922bb7.."), Some(Role::Alpha));
        assert_eq!(role(b"..CS_RayMiss_06bb6e72.."), Some(Role::RayMiss));
        assert_eq!(role(b"..CS_RayMiss_Volumetrics_47ab71a3.."), None);
        assert_eq!(role(b"..CS_ApplyProbeIrradiance_f433b6fd.."), Some(Role::Secondary));
        assert_eq!(role(b"..CS_ShadowTileBalanceRTCost_7b2c3c1d.."), Some(Role::Lights));
        assert_eq!(role(b"..CS_LaserLightShadowRaytracing_32ed072b.."), Some(Role::Laser));
        assert_eq!(role(b"..CS_CollisionRaytraced_caf96a32.."), Some(Role::Particle));
        assert_eq!(role(b"CS_TemporalResolve"), None);
        assert_eq!(
            role(b"..CS_TemporalResolve2_Opaque_FrameStatistics_357e0818_Wrapped.."),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Opaque, slots: REFLECTED, depth: REFLECT_DEPTH }))
        );
        assert_eq!(
            role(b"..CS_TemporalResolve1_Opaque_6547aeeef562cc81.."),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Opaque, slots: REFLECTED_1, depth: REFLECT_DEPTH }))
        );
        assert_eq!(
            role(b"..CS_TemporalResolveOpaque_81c535cf.."),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Opaque, slots: REFLECTED_PLAIN, depth: REFLECT_DEPTH }))
        );
        assert_eq!(
            role(b"CS_TemporalResolve1_Alpha_34992f2b"),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Glass, slots: REFLECTED_1, depth: ALPHA_DEPTH }))
        );
        assert_eq!(
            role(b"CS_TemporalResolveAlpha_894cc1c8"),
            Some(Role::Reflect(ReflectKind {
                target: ReflectTarget::Glass,
                slots: REFLECTED_ALPHA_PLAIN,
                depth: ALPHA_DEPTH,
            }))
        );
        assert_eq!(
            role(b"CS_TemporalResolve2_Water_9a33a94e"),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Water, slots: REFLECTED, depth: WATER_DEPTH }))
        );
        assert_eq!(
            role(b"CS_TemporalResolve1_Water_cdaa46da"),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Water, slots: REFLECTED_1, depth: WATER_DEPTH }))
        );
        assert_eq!(
            role(b"CS_TemporalResolveWater_441c0b39"),
            Some(Role::Reflect(ReflectKind { target: ReflectTarget::Water, slots: REFLECTED_WATER_PLAIN, depth: WATER_DEPTH }))
        );
    }

    #[test]
    fn camera_constants_validate_and_decode() {
        let pack_view = |tan_x: f32, tan_y: f32, near: f32, far: f32| {
            let mut words = [0.0f32; 15];
            words[0] = tan_x;
            words[1] = tan_y;
            words[2] = -near * far / (far - near);
            words[3] = -far / (far - near);
            words[13] = near;
            words[14] = far;
            let mut bytes = [0u8; 60];
            for (i, w) in words.into_iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            bytes
        };
        let play = pack_view(0.820513, 0.461538, 0.05, 10000.0);
        assert_eq!(camera_from_view(&play), Some([0.05, 0.461538]));
        let closeup = pack_view(0.328205, 0.184615, 0.15, 10000.0);
        assert_eq!(camera_from_view(&closeup), Some([0.15, 0.184615]));
        assert_eq!(camera_from_view(&play[..56]), None);
        let mut bad = play;
        bad[8..12].copy_from_slice(&0.0f32.to_le_bytes());
        assert_eq!(camera_from_view(&bad), None);
        assert_eq!(camera_from_view(&[0u8; 60]), None);
        let nan = pack_view(f32::NAN, 0.45, 0.05, 10000.0);
        assert_eq!(camera_from_view(&nan), None);
    }

    #[test]
    fn the_passes_compile() {
        for (part, entry) in [
            ("KEEP", s!("keep")),
            ("KEEP", s!("mean")),
            ("PLACE", s!("place")),
            ("GATHER", s!("gather")),
            ("TITLE", s!("tally")),
            ("TITLE", s!("typical")),
            ("RAISE", s!("raise")),
            ("AIR", s!("clear_air")),
            ("ALPHA", s!("bound_alpha")),
            ("SKY", s!("sky_share")),
            ("SKY", s!("sky_bands")),
            ("SKY", s!("sky_local")),
            ("SKY", s!("sample_probe")),
            ("MIRROR", s!("mirror")),
        ] {
            crate::host::compile(&format!("#define {part}\n{SOURCE}"), entry, s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("{part}: {e}"));
        }
        for (part, entry) in [
            ("PLACE_EXT", s!("place_ext")),
            ("GATHER_EXT", s!("gather_ext")),
            ("RAISE_EXT", s!("raise_ext")),
            ("PROBE_RAYMISS", s!("clean_probe_raymiss")),
            ("MIRROR_EXT", s!("mirror_ext")),
            ("RAYMISS", s!("bound_raymiss")),
            ("ALPHA_EXT", s!("bound_alpha_ext")),
            ("AIR_EXT", s!("clear_air_ext")),
            ("TALLY_RAW", s!("tally_raw")),
            ("SECONDARY_U32", s!("secondary_u32")),
            ("SECONDARY_F32", s!("secondary_f32")),
            ("SECONDARY_F16", s!("secondary_f16")),
            ("LIGHTS", s!("gather_lights")),
            ("ADD_LIGHTS", s!("add_lights")),
            ("CACHE_DEPTH", s!("cache_depth")),
            ("LASER", s!("march_laser")),
            ("PARTICLE", s!("collide_particles")),
        ] {
            crate::host::compile(&format!("#define {part}\n{SOURCE_EXT}"), entry, s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("EXT/{part}: {e}"));
        }
        assert!(SOURCE.contains(&format!("#define TITLE_AT {TITLE_AT}\n")));
        assert!(SOURCE.contains(&format!("#define SCALE_AT {SCALE_AT}\n")));
        assert!(SOURCE.contains(&format!("#define PROBE_AT {PROBE_AT}\n")));
        assert!(SOURCE_EXT.contains(&format!("#define TILE_W {TILE_W}\n")));
        assert!(SOURCE_EXT.contains(&format!("#define TILE_H {TILE_H}\n")));
        assert!(SOURCE_EXT.contains(&format!("#define EXTRA_TILE_FLAGS {EXTRA_TILE_FLAGS}\n")));
        assert!(SOURCE_EXT.contains(&format!("#define EXTRA_GRID_Z {EXTRA_GRID_Z}\n")));
        assert!(SOURCE_EXT.contains(&format!("#define EXTRA_TILE_FLAGS_3X3 {EXTRA_TILE_FLAGS_3X3}\n")));
        const { assert!(TITLE_AT >= 16 && TITLE_AT + 8 <= SCALE_AT && SCALE_AT + 4 <= PROBE_AT && PROBE_AT + 16 <= 256) };
        const { assert!(EXTRA_TILE_FLAGS.is_multiple_of(16) && EXTRA_GRID_Z.is_multiple_of(16) && EXTRA_TILE_FLAGS_3X3.is_multiple_of(16)) };
    }

    #[test]
    fn dxc_cs66_compiles_signed_dxil_for_hot_passes() {
        let caps = dxc::Caps { sm66: true, wave32: true, wave64: true, fp16: true };
        // Skip cleanly if `VICTORY_DXC=0` or `dxcompiler.dll` is not installed on the test machine.
        let probe = format!("#define SKY\n#define AMBIENT_FILTER 2\n{SOURCE}");
        if dxc::compile_cs66(&probe, "sky_local", caps).is_none() {
            return;
        }
        for (part, entry) in [
            ("GATHER_EXT", "gather_ext"),
            ("GATHER_EXT\n#define RO_GATHER", "gather_ext"),
            ("RAISE_EXT", "raise_ext"),
            ("RAISE_EXT\n#define RO_READERS", "raise_ext"),
            ("RAISE_EXT\n#define RO_READERS\n#define RO_STATS", "raise_ext"),
            ("MIRROR_EXT", "mirror_ext"),
            ("MIRROR_EXT\n#define RO_READERS\n#define RO_STATS", "mirror_ext"),
            ("ALPHA_EXT\n#define RO_READERS\n#define RO_STATS", "bound_alpha_ext"),
            ("AIR_EXT\n#define RO_READERS\n#define RO_STATS", "clear_air_ext"),
            ("CACHE_DEPTH", "cache_depth"),
        ] {
            let full = format!("#define {part}\n#define AMBIENT_FILTER 2\n{SOURCE_EXT}");
            let bytes = dxc::compile_cs66(&full, entry, caps)
                .unwrap_or_else(|| panic!("DXC cs_6_6 failed on {part}/{entry}"));
            assert!(bytes.len() > 64 && &bytes[..4] == b"DXBC");
            assert!(bytes[4..20].iter().any(|&b| b != 0), "{part}/{entry} DXIL container is unsigned");
        }
    }

    #[test]
    fn camera_frame_solves_position_from_planes() {
        let pos = [-1292.0f32, 399.6, 2.15];
        let right = [0.8f32, 0.6, 0.0];
        let up = [0.0f32, 0.0, 1.0];
        let forward = [0.6f32, -0.8, 0.0];
        let (tan_x, tan_y, near, far) = (0.820513f32, 0.461538f32, 0.15f32, 10000.0f32);
        let mut words = [0.0f32; 72];
        words[0] = tan_x;
        words[1] = tan_y;
        words[2] = -near * far / (far - near);
        words[3] = -far / (far - near);
        words[4] = right[0] * tan_x;
        words[7] = right[1] * tan_x;
        words[10] = right[2] * tan_x;
        words[5] = up[0] * tan_y;
        words[8] = up[1] * tan_y;
        words[11] = up[2] * tan_y;
        words[6] = forward[0];
        words[9] = forward[1];
        words[12] = forward[2];
        words[13] = near;
        words[14] = far;
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let norm = |v: [f32; 3]| {
            let l = dot(v, v).sqrt();
            [v[0] / l, v[1] / l, v[2] / l]
        };
        let planes = [
            norm([forward[0] * tan_x + right[0], forward[1] * tan_x + right[1], forward[2] * tan_x + right[2]]),
            norm([forward[0] * tan_x - right[0], forward[1] * tan_x - right[1], forward[2] * tan_x - right[2]]),
            norm([forward[0] * tan_y + up[0], forward[1] * tan_y + up[1], forward[2] * tan_y + up[2]]),
            norm([forward[0] * tan_y - up[0], forward[1] * tan_y - up[1], forward[2] * tan_y - up[2]]),
        ];
        for (i, n) in planes.into_iter().enumerate() {
            let base = 40 + i * 4;
            words[base] = n[0];
            words[base + 1] = n[1];
            words[base + 2] = n[2];
            words[base + 3] = -dot(n, pos);
        }
        let mut bytes = [0u8; 288];
        for (i, w) in words.into_iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let cf = camera_frame_from_view(&bytes).expect("valid camera frame");
        for k in 0..3 {
            assert!((cf.pos[k] - pos[k]).abs() < 1e-3);
            assert!((cf.right[k] - right[k]).abs() < 1e-5);
            assert!((cf.up[k] - up[k]).abs() < 1e-5);
            assert!((cf.forward[k] - forward[k]).abs() < 1e-5);
        }
        assert!((cf.near - near).abs() < 1e-6 && (cf.far - far).abs() < 1e-3);
        assert!((cf.tan_x - tan_x).abs() < 1e-6 && (cf.tan_y - tan_y).abs() < 1e-6);
    }

    #[test]
    fn alpha_and_air_settings() {
        assert_eq!(alpha_parse(None), ALPHA_DEFAULT);
        assert_eq!(alpha_parse(Some("")), ALPHA_DEFAULT);
        assert_eq!(alpha_parse(Some("off")), 0.0);
        assert_eq!(alpha_parse(Some("0")), 0.0);
        assert_eq!(alpha_parse(Some("on")), ALPHA_DEFAULT);
        assert_eq!(alpha_parse(Some("1.5")), 1.5);
        assert_eq!(alpha_parse(Some("-1")), 0.0);
        assert_eq!(air_parse(None), AIR_DEFAULT);
        assert_eq!(air_parse(Some("off")), 0.0);
        assert_eq!(air_parse(Some("0")), 0.0);
        assert_eq!(air_parse(Some("3.0")), 3.0);
    }

    #[test]
    fn reflect_settings() {
        assert_eq!(reflect_parse(None), REFLECT_DEFAULT);
        assert_eq!(reflect_parse(Some("")), REFLECT_DEFAULT);
        assert_eq!(reflect_parse(Some("on")), 1.0);
        assert_eq!(reflect_parse(Some("0.5")), 0.5);
        assert_eq!(reflect_parse(Some("off")), 0.0);
        assert_eq!(reflect_parse(Some("0")), 0.0);
        let words = reflect_words(0.7, 2.0, 0.25, [2560, 1440]);
        assert_eq!(f32::from_bits(words[0]), 0.7);
        assert_eq!((f32::from_bits(words[4]), f32::from_bits(words[5])), (0.1, 0.45));
        assert_eq!((words[6], words[7]), (2560, 1440));
        assert_eq!((f32::from_bits(words[9]), f32::from_bits(words[10])), (2.0, 0.25));
        assert_eq!(words[11], 1);
        assert_eq!(f32::from_bits(words[13]), 1.0);
        let old = reflect_words_gated(0.7, 2.0, 0.25, [2560, 1440], [0.15, 0.1846], 1.0, false, false);
        assert_eq!((f32::from_bits(old[4]), f32::from_bits(old[5])), (0.15, 0.1846));
        assert_eq!(old[11], 0);
        assert_eq!(f32::from_bits(old[13]), 0.0);
    }

    #[test]
    fn the_passes_build() {
        let Some(host) = host() else {
            return;
        };
        let p = make(&host.device, |bytes| host.uav_buffer(bytes)).expect("the passes");
        assert!(p.gather_ext_ro.is_some(), "gather_ext_ro should build");
        assert!(p.raise_ext_ro.is_some(), "raise_ext_ro should build");
        assert!(p.raise_ext_ro_stats.is_some(), "raise_ext_ro_stats should build");
        assert!(p.mirror_ext_ro.is_some(), "mirror_ext_ro should build");
        assert!(p.alpha_ext_ro.is_some(), "alpha_ext_ro should build");
        assert!(p.air_ext_ro.is_some(), "air_ext_ro should build");
    }

    #[test]
    fn gather_ext_matches_cpu_reference() {
        use crate::host::transition;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_FLOAT, DXGI_SAMPLE_DESC};
        let Some(host) = host() else {
            return;
        };
        // Run `gather_ext` on the real GPU across pure-exterior, pure-interior,
        // and mixed workgroups, and compare `points` + `sky` against an exact
        // CPU implementation of the original 32-cell formula.
        let device = &host.device;
        let (root, [pso]) = pipelines_from(device, SOURCE_EXT, [("GATHER_EXT", s!("gather_ext"))])
            .expect("compile gather_ext");
        const W: u32 = 320;
        const H: u32 = 180;
        const NEAR: f32 = 0.15;
        const TAN_Y: f32 = 0.45;
        const CELLS: usize = 64 * 36;
        const PX: usize = 160;
        const PY: usize = 90;

        // Build deterministic synthetic depth (R32_FLOAT), cells, stats, and extra.
        let mut depth_vals = vec![0.0f32; (W * H) as usize];
        for y in 0..H {
            for x in 0..W {
                let d_z = if y < 10 { 1000.0 } else { 2.0 + ((x * 7 + y * 13) % 40) as f32 * 0.5 };
                depth_vals[(y * W + x) as usize] = NEAR / d_z;
            }
        }
        let mut cells_data = vec![[0.0f32; 4]; CELLS * 2 + 1];
        for i in 0..CELLS {
            let is_sky = (i % 19) == 0;
            let is_int = !is_sky && (i % 3) != 0;
            let z = if is_sky { 1000.0 } else { 1.5 + (i % 29) as f32 * 0.4 };
            let x = ((i % 64) as f32 - 32.0) * 0.15;
            let y = ((i / 64) as f32 - 18.0) * 0.15;
            let cw = 1.0 + (i % 17) as f32 * 3.5;
            cells_data[CELLS + 1 + i] = [x, y, z, if is_int { -cw } else { cw }];
            let r = 0.1 + ((i * 3) % 10) as f32 * 0.12;
            let g = 0.1 + ((i * 5) % 10) as f32 * 0.10;
            let b = 0.1 + ((i * 7) % 10) as f32 * 0.20;
            let a = 0.5 + (i % 7) as f32 * 0.8;
            cells_data[i] = [r, g, b, a];
        }
        // stats: SCALE_AT=200 (0.85), INT_SCALE_AT=204 (1.1), BOUNCE_AT=224, INT_MEAN_AT=240
        let mut stats_bytes = vec![0u8; 256];
        stats_bytes[200..204].copy_from_slice(&0.85f32.to_le_bytes());
        stats_bytes[204..208].copy_from_slice(&1.10f32.to_le_bytes());
        for (k, v) in [0.22f32, 0.20, 0.18, 1.0].iter().enumerate() {
            stats_bytes[224 + k * 4..228 + k * 4].copy_from_slice(&v.to_le_bytes());
        }
        // extra: mark stencil ready (EXTRA_HAS_STENCIL=80 -> 1) and fill EXTRA_DEPTH (640x360)
        // so rows y < 30 are exterior (+z), rows 30..60 are mixed (left half int, right half ext),
        // and rows >= 60 are pure interior (-z).
        let mut extra_bytes = vec![0u8; EXTRA_BYTES as usize];
        extra_bytes[80..84].copy_from_slice(&1u32.to_le_bytes());
        for cy in 0..360usize {
            for cx in 0..640usize {
                let is_int = cy >= 240 || (cy >= 120 && cx < 320);
                let signed_z: f32 = if is_int { -5.0 } else { 5.0 };
                let off = 1152 + (cy * 640 + cx) * 4;
                extra_bytes[off..off + 4].copy_from_slice(&signed_z.to_le_bytes());
            }
        }

        // Upload helpers
        let make_buf = |size: u64, heap: D3D12_HEAP_TYPE, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES| {
            let hp = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut r: Option<ID3D12Resource> = None;
            // SAFETY: plain committed buffer creation.
            unsafe { device.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r) }.unwrap();
            r.unwrap()
        };
        let write_upload = |r: &ID3D12Resource, bytes: &[u8]| {
            let mut ptr = std::ptr::null_mut();
            // SAFETY: upload buffer map/copy/unmap.
            unsafe {
                r.Map(0, None, Some(&mut ptr)).unwrap();
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                r.Unmap(0, None);
            }
        };

        let cells_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(cells_data.as_ptr().cast::<u8>(), cells_data.len() * 16)
        };
        let u_cells = make_buf(cells_bytes.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_cells, cells_bytes);
        let u_stats = make_buf(256, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_stats, &stats_bytes);
        let u_extra = make_buf(EXTRA_BYTES, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_extra, &extra_bytes);

        let d_cells = make_buf(cells_bytes.len() as u64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_points = make_buf((PX * PY * 3 * 16) as u64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_stats = make_buf(256, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_sky = make_buf(SKY_BYTES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_extra = make_buf(EXTRA_BYTES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let rb_points = make_buf((PX * PY * 3 * 16) as u64, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let rb_sky = make_buf((PX * PY * 16) as u64, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);

        // Depth texture (320x180 R32_FLOAT)
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(W),
            Height: H,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let mut d_depth: Option<ID3D12Resource> = None;
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE, &tex_desc, D3D12_RESOURCE_STATE_COMMON, None, &mut d_depth,
            ).unwrap();
        }
        let d_depth = d_depth.unwrap();
        let row_pitch = (W * 4).next_multiple_of(256);
        let u_depth = make_buf(u64::from(row_pitch * H), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        unsafe {
            let mut ptr = std::ptr::null_mut();
            u_depth.Map(0, None, Some(&mut ptr)).unwrap();
            for y in 0..H {
                let src = &depth_vals[(y * W) as usize..((y + 1) * W) as usize];
                std::ptr::copy_nonoverlapping(src.as_ptr().cast::<u8>(), ptr.cast::<u8>().add((y * row_pitch) as usize), (W * 4) as usize);
            }
            u_depth.Unmap(0, None);
        }

        // Shader-visible CBV/SRV/UAV heap with 2 descriptors (depth SRV + dummy UAV)
        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }.unwrap();
        let cpu0 = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let gpu0 = unsafe { heap.GetGPUDescriptorHandleForHeapStart() };
        let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_FLOAT,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
            },
        };
        unsafe { device.CreateShaderResourceView(&d_depth, Some(&srv_desc), cpu0) };

        // Record & execute on host direct queue
        let alloc: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.unwrap();
        let list: ID3D12GraphicsCommandList = unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }.unwrap();
        unsafe {
            list.CopyResource(&d_cells, &u_cells);
            list.CopyResource(&d_stats, &u_stats);
            list.CopyResource(&d_extra, &u_extra);
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(d_depth.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(u_depth.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R32_FLOAT, Width: W, Height: H, Depth: 1, RowPitch: row_pitch,
                        },
                    },
                },
            };
            list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
            std::mem::ManuallyDrop::into_inner(src_loc.pResource);
            let b_in = [
                transition(&d_cells, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_stats, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_extra, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_depth, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
            ];
            list.ResourceBarrier(&b_in);
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&root);
            let mut words = [0u32; 16];
            words[4] = NEAR.to_bits();
            words[5] = TAN_Y.to_bits();
            words[6] = W;
            words[7] = H;
            words[15] = 1;
            list.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, gpu0);
            list.SetComputeRootDescriptorTable(2, gpu0);
            list.SetComputeRootDescriptorTable(3, gpu0);
            list.SetComputeRootDescriptorTable(4, gpu0);
            list.SetComputeRootDescriptorTable(5, gpu0);
            list.SetComputeRootUnorderedAccessView(6, d_cells.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(7, d_points.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(8, d_stats.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(9, d_sky.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(10, d_extra.GetGPUVirtualAddress());
            list.SetPipelineState(&pso);
            list.Dispatch((PX as u32).div_ceil(16), (PY as u32).div_ceil(4), 1);
            let b_out = [
                transition(&d_points, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&d_sky, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
            ];
            list.ResourceBarrier(&b_out);
            list.CopyBufferRegion(&rb_points, 0, &d_points, 0, (PX * PY * 3 * 16) as u64);
            list.CopyBufferRegion(&rb_sky, 0, &d_sky, 0, (PX * PY * 16) as u64);
            list.Close().unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let q = host.queue();
            q.ExecuteCommandLists(&[Some(list.into())]);
            q.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
        }

        // Read back GPU results
        let mut gpu_points = vec![[0.0f32; 4]; PX * PY * 3];
        let mut gpu_sky = vec![[0.0f32; 4]; PX * PY];
        unsafe {
            let mut ptr = std::ptr::null_mut();
            rb_points.Map(0, None, Some(&mut ptr)).unwrap();
            std::ptr::copy_nonoverlapping(ptr.cast::<[f32; 4]>(), gpu_points.as_mut_ptr(), gpu_points.len());
            rb_points.Unmap(0, None);
            rb_sky.Map(0, None, Some(&mut ptr)).unwrap();
            std::ptr::copy_nonoverlapping(ptr.cast::<[f32; 4]>(), gpu_sky.as_mut_ptr(), gpu_sky.len());
            rb_sky.Unmap(0, None);
        }

        // Exact CPU reference of the original gather_ext math at sample points
        // across pure-exterior (y=10), mixed (y=40, x=20 & x=120), and pure-interior (y=75).
        let luma = [0.2126f32, 0.7152, 0.0722];
        let dot3 = |a: [f32; 3], b: [f32; 3]| a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
        let energy = |c: [f32; 3]| dot3(c, luma).max(0.65 * c[0].max(c[1]).max(c[2]));
        let room_base = [0.22f32 * 0.55 * 1.45, 0.20 * 0.55 * 1.45, 0.18 * 0.55 * 1.45];
        let ext_cap = (5.0 * dot3(room_base, luma).max(0.02)).max(1.8);

        for &(ax, ay, expected_int) in &[(20usize, 10usize, false), (20, 40, true), (120, 40, false), (80, 75, true)] {
            let px_i = (((ax as f32 + 0.5) * W as f32 / PX as f32) as usize).min(W as usize - 1);
            let py_i = (((ay as f32 + 0.5) * H as f32 / PY as f32) as usize).min(H as usize - 1);
            let d = depth_vals[py_i * W as usize + px_i];
            let z = (NEAR / d.max(1e-7)).min(1000.0);
            let nx = ((px_i as f32 + 0.5) / W as f32 * 2.0 - 1.0) * (W as f32 / H as f32) * TAN_Y;
            let ny = (1.0 - (py_i as f32 + 0.5) / H as f32 * 2.0) * TAN_Y;
            let p = [nx * z, ny * z, z];
            let p_int = z < 900.0 && expected_int;
            let r2 = 0.25 + 0.0025 * z * z;
            let (mut whole, mut sky_whole, mut sky_share_acc) = (0.0f32, 0.0f32, 0.0f32);
            let (mut toward, mut light, mut red, mut green, mut blue) = ([0.0f32; 3], [0.0f32; 3], [0.0f32; 3], [0.0f32; 3], [0.0f32; 3]);
            let (mut sky_toward, mut sky_open) = ([0.0f32; 3], [0.0f32; 3]);
            for i in 0..CELLS {
                let c0 = cells_data[CELLS + 1 + i];
                let col0 = cells_data[i];
                let is_sky = c0[2] > 900.0;
                let cell_int = c0[3] < 0.0 && !is_sky;
                let cw = c0[3].abs();
                let w_mult = if p_int {
                    if is_sky { cw * 0.06 } else if cell_int { cw } else { cw.min(45.0) * 0.35 }
                } else if is_sky { cw * 0.04 } else { cw };
                let d3 = [c0[0]-p[0], c0[1]-p[1], c0[2]-p[2]];
                let dd = dot3(d3, d3);
                let inv_dr = 1.0 / (dd + r2);
                let inv_len = 1.0 / (dd + 0.25 * r2).sqrt();
                let dir = [d3[0]*inv_len, d3[1]*inv_len, d3[2]*inv_len];
                let boost = (col0[3] - 1.0).clamp(0.0, 4.0);
                let s = 1.0 + boost * (r2 * inv_dr);
                let mut lcol = [col0[0], col0[1], col0[2]];
                let mut max_s = 1e9f32;
                if p_int && (is_sky || !cell_int) {
                    max_s = ext_cap / energy(lcol).max(1e-6);
                    let ll = dot3(lcol, luma);
                    if lcol[2] > 1.15 * lcol[0].max(lcol[1]) && ll > 1e-5 {
                        let t = if is_sky { 0.72 } else { 0.60 };
                        let tgt = [1.02 * ll, 0.99 * ll, 0.94 * ll];
                        for m in 0..3 { lcol[m] = lcol[m] + (tgt[m] - lcol[m]) * t; }
                    }
                }
                let sm = if p_int { s.min(max_s) } else { s };
                let lc = [lcol[0]*sm, lcol[1]*sm, lcol[2]*sm];
                let w = w_mult * inv_dr;
                whole += w;
                for m in 0..3 {
                    let wd = w * dir[m];
                    toward[m] += wd;
                    light[m] += w * lc[m];
                    red[m] += lc[0] * wd;
                    green[m] += lc[1] * wd;
                    blue[m] += lc[2] * wd;
                }
                let w_raw = cw * inv_dr;
                sky_whole += w_raw;
                for m in 0..3 { sky_toward[m] += w_raw * dir[m]; }
                if is_sky {
                    sky_share_acc += w_raw;
                    for m in 0..3 { sky_open[m] += w_raw * dir[m]; }
                }
            }
            let scale = if p_int { 1.10 } else { 0.85 };
            whole = whole.max(1e-6);
            for m in 0..3 { toward[m] /= whole; }
            whole /= scale;
            for m in 0..3 { light[m] /= whole; }
            if p_int { for m in 0..3 { light[m] = light[m].max(room_base[m] * 0.65); } }
            let idx = ay * PX + ax;
            let exp_pts = [
                [red[0]/whole - light[0]*toward[0], red[1]/whole - light[0]*toward[1], red[2]/whole - light[0]*toward[2], light[0]],
                [green[0]/whole - light[1]*toward[0], green[1]/whole - light[1]*toward[1], green[2]/whole - light[1]*toward[2], light[1]],
                [blue[0]/whole - light[2]*toward[0], blue[1]/whole - light[2]*toward[1], blue[2]/whole - light[2]*toward[2], light[2]],
            ];
            sky_whole = sky_whole.max(1e-6);
            let sh = sky_share_acc / sky_whole;
            let exp_sky = [
                sky_open[0]/sky_whole - sh*(sky_toward[0]/sky_whole),
                sky_open[1]/sky_whole - sh*(sky_toward[1]/sky_whole),
                sky_open[2]/sky_whole - sh*(sky_toward[2]/sky_whole),
                sh,
            ];
            for ch in 0..3 {
                let got = gpu_points[idx * 3 + ch];
                for m in 0..4 {
                    assert!(
                        (got[m] - exp_pts[ch][m]).abs() < 2e-3,
                        "points mismatch at ({ax},{ay}) int={p_int} ch={ch}[{m}]: got={} exp={}",
                        got[m], exp_pts[ch][m]
                    );
                }
            }
            let got_s = gpu_sky[idx];
            for m in 0..4 {
                assert!(
                    (got_s[m] - exp_sky[m]).abs() < 2e-3,
                    "sky mismatch at ({ax},{ay}) int={p_int} [{m}]: got={} exp={}",
                    got_s[m], exp_sky[m]
                );
            }
        }
    }

    #[test]
    fn raise_ext_and_mirror_ext_match_cpu_reference() {
        use crate::host::transition;
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_X32_TYPELESS_G8X24_UINT,
            DXGI_SAMPLE_DESC,
        };
        let Some(host) = host() else {
            return;
        };
        let device = &host.device;
        let (root, [raise_pso, mirror_pso]) =
            pipelines_from(device, SOURCE_EXT, [("RAISE_EXT", s!("raise_ext")), ("MIRROR_EXT", s!("mirror_ext"))])
                .expect("compile raise_ext and mirror_ext");
        // 640x360 exercises `gs_pt_fit == 1` (4x4 LDS patch) and `gs_use_grid_z == 1`
        // across exterior no-op (Cauchy-Schwarz skip), exterior lift, exterior clamp,
        // firefly, interior, and sky pixels.
        const W: u32 = 640;
        const H: u32 = 360;
        const NEAR: f32 = 0.15;
        const TAN_Y: f32 = 0.45;
        const PX: usize = 160;
        const PY: usize = 90;
        const CELLS: usize = 64 * 36;

        let pack_r9 = |c: [f32; 3]| -> u32 {
            let c = [c[0].clamp(0.0, 65408.0), c[1].clamp(0.0, 65408.0), c[2].clamp(0.0, 65408.0)];
            let top = c[0].max(c[1]).max(c[2]);
            let mut e = (top.max(1e-9).log2().floor() as i32 + 16).clamp(0, 31);
            let mut scale = 2.0f32.powi(24 - e);
            if top * scale >= 511.5 {
                e = (e + 1).min(31);
                scale = 2.0f32.powi(24 - e);
            }
            let m0 = ((c[0] * scale + 0.5) as u32).min(511);
            let m1 = ((c[1] * scale + 0.5) as u32).min(511);
            let m2 = ((c[2] * scale + 0.5) as u32).min(511);
            m0 | (m1 << 9) | (m2 << 18) | ((e as u32) << 27)
        };
        let unpack_r9 = |v: u32| -> [f32; 3] {
            let s = 2.0f32.powi((v >> 27) as i32 - 24);
            [(v & 511) as f32 * s, ((v >> 9) & 511) as f32 * s, ((v >> 18) & 511) as f32 * s]
        };

        let mut depth_vals = vec![0.0f32; (W * H) as usize];
        let mut light_init = vec![0u32; (W * H) as usize];
        let mut spec_init = vec![0u32; (W * H) as usize];
        let mut refl_init = vec![0u32; (W * H) as usize];
        let mut norm_vals = vec![0u32; (W * H) as usize];
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) as usize;
                let z = if y < 16 { 1000.0 } else { 4.0 + ((x * 3 + y * 5) % 20) as f32 * 0.25 };
                depth_vals[idx] = NEAR / z;
                // Quadrant layout:
                // - y in 16..120: exterior no-op (`was` safely in [found_hi*lift, min_top])
                // - y in 120..220: exterior dark hole (needs lift + AO!)
                // - y in 220..280: exterior super-bright (needs clamp!)
                // - y in 280..360: exterior firefly spike at (x%16==5, y%16==5)
                let col = if y < 120 {
                    [0.95, 0.90, 0.85]
                } else if y < 220 {
                    [0.01, 0.01, 0.01]
                } else if y < 280 {
                    [5.5, 5.2, 5.0]
                } else if (x % 16) == 5 && (y % 16) == 5 {
                    [8.0, 7.8, 7.5]
                } else {
                    [0.6, 0.58, 0.55]
                };
                light_init[idx] = pack_r9(col);
                spec_init[idx] = pack_r9(if y == 40 && x == 40 { [40.0, 38.0, 36.0] } else { [0.25, 0.24, 0.22] });
                refl_init[idx] = pack_r9(if y == 300 && x == 300 { [45.0, 44.0, 42.0] } else { [0.50, 0.48, 0.46] });
                // Valid octahedral normal `(0, 0, 1)` -> ox=0, oy=0 -> 2048 | (2048 << 12)
                let oct = 2048u32 | (2048u32 << 12);
                norm_vals[idx] = (oct & 0xff) | (((oct >> 8) & 0xff) << 8) | (((oct >> 16) & 0xff) << 16) | (255u32 << 24);
            }
        }

        let mut points_data = vec![[0.0f32; 4]; PX * PY * 3];
        for i in 0..(PX * PY) {
            let v = 0.25 + ((i * 11) % 10) as f32 * 0.02;
            points_data[i * 3] = [0.05, 0.03, 0.04, v];
            points_data[i * 3 + 1] = [0.04, 0.03, 0.03, v * 0.96];
            points_data[i * 3 + 2] = [0.03, 0.02, 0.04, v * 0.90];
        }
        let mut cells_data = vec![[0.0f32; 4]; CELLS * 2 + 1];
        cells_data[CELLS] = [0.5, 0.48, 0.45, 10.0];
        let mut sky_data = vec![[0.0f32; 4]; (SKY_BYTES as usize) / 16];
        // Bands (PX*PY..PX*PY+8): wide open daytime sky -> sky_open = 1.0
        for b in 0..8 {
            sky_data[PX * PY + b] = [0.8, 100.0, -1.0, 1.0];
        }
        // LOCAL_AT = PX*PY + 8 + PX*PY: bright local title light -> view_open = 1.0
        let local_at = PX * PY + 8 + PX * PY;
        for i in 0..(PX * PY) {
            sky_data[local_at + i] = [0.8, 1.0, 5.0, 0.0];
        }
        let mut stats_bytes = vec![0u8; 256];
        // TITLE_AT=192 -> 0.8; PROBE_AT=208 -> (1.0, 1.0, 1.0, 1.0); BOUNCE_AT=224 -> (0.2, 0.19, 0.18, 1.0)
        stats_bytes[192..196].copy_from_slice(&0.8f32.to_le_bytes());
        for (k, v) in [1.0f32, 1.0, 1.0, 1.0].iter().enumerate() {
            stats_bytes[208 + k * 4..212 + k * 4].copy_from_slice(&v.to_le_bytes());
        }
        for (k, v) in [0.2f32, 0.19, 0.18, 1.0].iter().enumerate() {
            stats_bytes[224 + k * 4..228 + k * 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut extra_bytes = vec![0u8; EXTRA_BYTES as usize];
        // Valid identity camera at bytes 0..76
        for (off, v) in [
            (0usize, 0.0f32), (4, 0.0), (8, 0.0), (12, NEAR),
            (16, 1.0), (20, 0.0), (24, 0.0), (28, 0.8),
            (32, 0.0), (36, 1.0), (40, 0.0), (44, TAN_Y),
            (48, 0.0), (52, 0.0), (56, 1.0), (60, 1000.0),
        ] {
            extra_bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
        extra_bytes[64..68].copy_from_slice(&640u32.to_le_bytes());
        extra_bytes[68..72].copy_from_slice(&360u32.to_le_bytes());
        extra_bytes[72..76].copy_from_slice(&1u32.to_le_bytes()); // cf.valid = true
        extra_bytes[80..84].copy_from_slice(&1u32.to_le_bytes()); // EXTRA_HAS_STENCIL = 1
        extra_bytes[92..96].copy_from_slice(&(W | (H << 16)).to_le_bytes()); // EXTRA_GRID_Z_DIM
        // Pure-exterior tile flags (2u) across 20x12 tiles
        for t in 0..(20 * 12) {
            let off = 922_752 + t * 4;
            extra_bytes[off..off + 4].copy_from_slice(&2u32.to_le_bytes());
        }
        // Populate EXTRA_GRID_Z (923_712) matching depth_vals
        for gy in 0..PY {
            for gx in 0..PX {
                let px_i = (((gx as f32 + 0.5) * W as f32 / PX as f32) as usize).min(W as usize - 1);
                let py_i = (((gy as f32 + 0.5) * H as f32 / PY as f32) as usize).min(H as usize - 1);
                let z = (NEAR / depth_vals[py_i * W as usize + px_i].max(1e-7)).min(1000.0);
                let off = 923_712 + (gy * PX + gx) * 4;
                extra_bytes[off..off + 4].copy_from_slice(&z.to_le_bytes());
            }
        }

        let make_buf = |size: u64, heap: D3D12_HEAP_TYPE, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES| {
            let hp = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut r: Option<ID3D12Resource> = None;
            unsafe { device.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r) }.unwrap();
            r.unwrap()
        };
        let write_upload = |r: &ID3D12Resource, bytes: &[u8]| {
            let mut ptr = std::ptr::null_mut();
            unsafe {
                r.Map(0, None, Some(&mut ptr)).unwrap();
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                r.Unmap(0, None);
            }
        };
        let make_tex = |fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(W),
                Height: H,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: flags,
                ..Default::default()
            };
            let mut r: Option<ID3D12Resource> = None;
            unsafe {
                device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut r,
                    )
                    .unwrap();
            }
            r.unwrap()
        };
        let row_pitch = (W * 4).next_multiple_of(256);
        let stage_tex = |src: &[u32]| {
            let u = make_buf(u64::from(row_pitch * H), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
            unsafe {
                let mut ptr = std::ptr::null_mut();
                u.Map(0, None, Some(&mut ptr)).unwrap();
                for y in 0..H {
                    let row = &src[(y * W) as usize..((y + 1) * W) as usize];
                    std::ptr::copy_nonoverlapping(row.as_ptr().cast::<u8>(), ptr.cast::<u8>().add((y * row_pitch) as usize), (W * 4) as usize);
                }
                u.Unmap(0, None);
            }
            u
        };

        let depth_u32: Vec<u32> = depth_vals.iter().map(|f| f.to_bits()).collect();
        let u_depth = stage_tex(&depth_u32);
        let u_light = stage_tex(&light_init);
        let u_spec = stage_tex(&spec_init);
        let u_refl = stage_tex(&refl_init);
        let u_norm = stage_tex(&norm_vals);

        let cells_bytes = unsafe { std::slice::from_raw_parts(cells_data.as_ptr().cast::<u8>(), cells_data.len() * 16) };
        let points_bytes = unsafe { std::slice::from_raw_parts(points_data.as_ptr().cast::<u8>(), points_data.len() * 16) };
        let sky_bytes = unsafe { std::slice::from_raw_parts(sky_data.as_ptr().cast::<u8>(), sky_data.len() * 16) };
        let u_cells = make_buf(cells_bytes.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_cells, cells_bytes);
        let u_points = make_buf(points_bytes.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_points, points_bytes);
        let u_sky = make_buf(sky_bytes.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_sky, sky_bytes);
        let u_stats = make_buf(256, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_stats, &stats_bytes);
        let u_extra = make_buf(EXTRA_BYTES, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        write_upload(&u_extra, &extra_bytes);

        let d_cells = make_buf(cells_bytes.len() as u64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_points = make_buf(points_bytes.len() as u64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_sky = make_buf(sky_bytes.len() as u64, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_stats = make_buf(256, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        let d_extra = make_buf(EXTRA_BYTES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);

        let d_depth = make_tex(DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
        let d_norm = make_tex(DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
        let d_light = make_tex(DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let d_spec = make_tex(DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let d_refl = make_tex(DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);

        let rb_light = make_buf(u64::from(row_pitch * H), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let rb_spec = make_buf(u64::from(row_pitch * H), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let rb_refl = make_buf(u64::from(row_pitch * H), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);

        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 6,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }
        .unwrap();
        let inc = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
        let cpu0 = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let gpu0 = unsafe { heap.GetGPUDescriptorHandleForHeapStart() };
        let cpu_at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu0.ptr + i * inc };
        let gpu_at = |i: usize| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu0.ptr + (i * inc) as u64 };
        let srv2d = |fmt| D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: fmt,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
            },
        };
        let uav2d = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_UINT,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
            },
        };
        unsafe {
            device.CreateShaderResourceView(&d_depth, Some(&srv2d(DXGI_FORMAT_R32_FLOAT)), cpu_at(0));
            device.CreateShaderResourceView(&d_norm, Some(&srv2d(DXGI_FORMAT_R8G8B8A8_UNORM)), cpu_at(1));
            device.CreateUnorderedAccessView(&d_light, None, Some(&uav2d), cpu_at(2));
            device.CreateUnorderedAccessView(&d_spec, None, Some(&uav2d), cpu_at(3));
            device.CreateUnorderedAccessView(&d_refl, None, Some(&uav2d), cpu_at(4));
            let _ = DXGI_FORMAT_X32_TYPELESS_G8X24_UINT;
        }

        let alloc: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.unwrap();
        let list: ID3D12GraphicsCommandList =
            unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }.unwrap();
        let copy_tex_up = |dst: &ID3D12Resource, src: &ID3D12Resource, fmt| unsafe {
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(dst.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(src.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: fmt, Width: W, Height: H, Depth: 1, RowPitch: row_pitch },
                    },
                },
            };
            list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
            std::mem::ManuallyDrop::into_inner(src_loc.pResource);
        };
        let copy_tex_down = |dst: &ID3D12Resource, src: &ID3D12Resource| unsafe {
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(dst.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R32_UINT,
                            Width: W,
                            Height: H,
                            Depth: 1,
                            RowPitch: row_pitch,
                        },
                    },
                },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(src.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
            std::mem::ManuallyDrop::into_inner(src_loc.pResource);
        };

        unsafe {
            list.CopyResource(&d_cells, &u_cells);
            list.CopyResource(&d_points, &u_points);
            list.CopyResource(&d_sky, &u_sky);
            list.CopyResource(&d_stats, &u_stats);
            list.CopyResource(&d_extra, &u_extra);
            copy_tex_up(&d_depth, &u_depth, DXGI_FORMAT_R32_FLOAT);
            copy_tex_up(&d_norm, &u_norm, DXGI_FORMAT_R8G8B8A8_UNORM);
            copy_tex_up(&d_light, &u_light, DXGI_FORMAT_R32_UINT);
            copy_tex_up(&d_spec, &u_spec, DXGI_FORMAT_R32_UINT);
            copy_tex_up(&d_refl, &u_refl, DXGI_FORMAT_R32_UINT);
            let b_in = [
                transition(&d_cells, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_points, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_sky, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_stats, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_extra, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_depth, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                transition(&d_norm, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
                transition(&d_light, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_spec, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&d_refl, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            ];
            list.ResourceBarrier(&b_in);
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&root);

            // 1. Dispatch raise_ext (has_normal=2 | has_rough_spec=4 -> extra_u=6; stencil off so int_w=0)
            let mut rwords = [0u32; 16];
            rwords[0] = 1.0f32.to_bits(); // level
            rwords[2] = 0.6f32.to_bits(); // strength
            rwords[3] = 1.0f32.to_bits(); // radius
            rwords[4] = NEAR.to_bits();
            rwords[5] = TAN_Y.to_bits();
            rwords[6] = W;
            rwords[7] = H;
            rwords[9] = 4.0f32.to_bits(); // most
            rwords[13] = 1.0f32.to_bits(); // fresh (cells[CELLS].a=10 -> ramp=1)
            rwords[15] = 6u32; // has_normal | has_rough_spec
            list.SetComputeRoot32BitConstants(0, 16, rwords.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, gpu_at(0));
            list.SetComputeRootDescriptorTable(2, gpu_at(0));
            list.SetComputeRootDescriptorTable(3, gpu_at(1));
            list.SetComputeRootDescriptorTable(4, gpu_at(2));
            list.SetComputeRootDescriptorTable(5, gpu_at(3));
            list.SetComputeRootUnorderedAccessView(6, d_cells.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(7, d_points.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(8, d_stats.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(9, d_sky.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(10, d_extra.GetGPUVirtualAddress());
            list.SetPipelineState(&raise_pso);
            list.Dispatch(W.div_ceil(8), H.div_ceil(8), 1);

            // 2. Dispatch mirror_ext (probe=1 -> exercises 4x4 LDS grid_z + local_at fast path)
            let mut mwords = [0u32; 16];
            mwords[0] = 1.0f32.to_bits();
            mwords[4] = NEAR.to_bits();
            mwords[5] = TAN_Y.to_bits();
            mwords[6] = W;
            mwords[7] = H;
            mwords[9] = 4.0f32.to_bits();
            mwords[11] = 1u32; // probe = local_gate
            list.SetComputeRoot32BitConstants(0, 16, mwords.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(4, gpu_at(4));
            list.SetPipelineState(&mirror_pso);
            list.Dispatch(W.div_ceil(8), H.div_ceil(8), 1);

            let b_out = [
                transition(&d_light, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&d_spec, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&d_refl, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
            ];
            list.ResourceBarrier(&b_out);
            copy_tex_down(&rb_light, &d_light);
            copy_tex_down(&rb_spec, &d_spec);
            copy_tex_down(&rb_refl, &d_refl);
            list.Close().unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let q = host.queue();
            q.ExecuteCommandLists(&[Some(list.into())]);
            q.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
        }

        let read_tex = |rb: &ID3D12Resource| -> Vec<u32> {
            let mut out = vec![0u32; (W * H) as usize];
            unsafe {
                let mut ptr = std::ptr::null_mut();
                rb.Map(0, None, Some(&mut ptr)).unwrap();
                for y in 0..H {
                    std::ptr::copy_nonoverlapping(
                        ptr.cast::<u8>().add((y * row_pitch) as usize).cast::<u32>(),
                        out[(y * W) as usize..].as_mut_ptr(),
                        W as usize,
                    );
                }
                rb.Unmap(0, None);
            }
            out
        };
        let got_light = read_tex(&rb_light);
        let got_spec = read_tex(&rb_spec);
        let got_refl = read_tex(&rb_refl);

        // 1. Sky pixel (y=4, x=100): untouched!
        assert_eq!(got_light[(4 * W + 100) as usize], light_init[(4 * W + 100) as usize]);
        // 2. Exterior no-op pixel (y=60, x=200): Cauchy-Schwarz fast path leaves pixel bit-exact!
        assert_eq!(got_light[(60 * W + 200) as usize], light_init[(60 * W + 200) as usize]);
        // 3. Exterior dark hole (y=160, x=200): lifted well above initial 0.01!
        let lifted = unpack_r9(got_light[(160 * W + 200) as usize]);
        assert!(lifted[0] > 0.10, "expected dark hole to be lifted, got {lifted:?}");
        // 4. Exterior over-bright (y=250, x=200): clamped down to <= min_top (0.8 * 4 = 3.2)!
        let clamped = unpack_r9(got_light[(250 * W + 200) as usize]);
        let cluma = 0.2126 * clamped[0] + 0.7152 * clamped[1] + 0.0722 * clamped[2];
        assert!((3.10..=3.25).contains(&cluma), "expected clamp near 3.2, got {cluma} ({clamped:?})");
        // 5. Exterior isolated firefly spike (y=309, x=213 -> x%16==5, y%16==5): suppressed below 2.5!
        let ff = unpack_r9(got_light[(309 * W + 213) as usize]);
        assert!(ff[0] < 2.5, "expected firefly suppression, got {ff:?}");
        // 6. Rough spec extreme spike at (40, 40): clamped well below 40.0!
        let sp = unpack_r9(got_spec[(40 * W + 40) as usize]);
        assert!(sp[0] < 3.0, "expected rough_spec firefly suppression, got {sp:?}");
        // 7. Mirror_ext: normal outdoor pixel untouched, firefly at (300, 300) suppressed!
        assert_eq!(got_refl[(60 * W + 200) as usize], refl_init[(60 * W + 200) as usize]);
        let mr = unpack_r9(got_refl[(300 * W + 300) as usize]);
        assert!(mr[0] < 3.0, "expected mirror_ext firefly suppression, got {mr:?}");
    }

    #[test]
    fn ambient_filter_modes_parse_and_compile() {
        assert_eq!(parse_ambient_filter(None), 2);
        assert_eq!(parse_ambient_filter(Some("0")), 0);
        assert_eq!(parse_ambient_filter(Some("off")), 0);
        assert_eq!(parse_ambient_filter(Some("1")), 1);
        assert_eq!(parse_ambient_filter(Some("1.0")), 1);
        assert_eq!(parse_ambient_filter(Some("2")), 2);
        assert_eq!(parse_ambient_filter(Some("bad")), 2);
        for mode in [0, 1, 2] {
            crate::host::compile(&format!("#define RAISE\n#define AMBIENT_FILTER {mode}\n{SOURCE}"), s!("raise"), s!("cs_5_1"))
                .unwrap_or_else(|e| panic!("RAISE mode {mode}: {e}"));
            crate::host::compile(
                &format!("#define RAISE_EXT\n#define AMBIENT_FILTER {mode}\n{SOURCE_EXT}"),
                s!("raise_ext"),
                s!("cs_5_1"),
            )
            .unwrap_or_else(|e| panic!("RAISE_EXT mode {mode}: {e}"));
        }
    }
}
