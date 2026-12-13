//! Extended live-gameplay HLSL compute shaders sharing root signature `RS_EXT`.
//!
//! Uses reverse-engineered engine data directly:
//! - Exact per-pixel `IS_INTERIOR` flag from Scene Stencil `(0, 464)` bit 3 (`0x08`)
//! - Exact GBuffer world normals `(1, 16)` (12+12-bit octahedral)
//! - Source-level `CS_ScreenProbe_RayMiss` sky-miss & firefly suppression
//! - Dual-output `CS_ScreenProbes_TemporalResolve` diffuse + rough-specular GI
//! - Interior-accurate reflection (`CS_RayMiss` + `CS_TemporalResolve*`), alpha
//!   froxel (`CS_SpatialFilterAlpha`), and air inscattering stand-ins
//! - `LIGHTFLAG_INTERIOR_ONLY` / `LIGHTFLAG_EXTERIOR_ONLY` local light filtering
//! - Depth-based laser sight and GPU particle collision stand-ins

pub(super) const SOURCE_EXT: &str = r#"
#ifdef RO_READERS
#ifdef SM66
#ifdef RO_STATS
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), SRV(t3, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), SRV(t4, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), SRV(t5, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), SRV(t6, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), SRV(t7, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#else
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), SRV(t3, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), SRV(t4, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), UAV(u3), SRV(t6, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), SRV(t7, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#endif
#else
#ifdef RO_STATS
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), SRV(t3), SRV(t4), SRV(t5), SRV(t6), SRV(t7), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#else
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), SRV(t3), SRV(t4), UAV(u3), SRV(t6), SRV(t7), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#endif
#endif
#elif defined(RO_GATHER)
#ifdef SM66
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), SRV(t3, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), UAV(u2), UAV(u3), UAV(u4), UAV(u5), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#else
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), SRV(t3), UAV(u2), UAV(u3), UAV(u4), UAV(u5), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#endif
#else
#define RS_EXT "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(SRV(t1)), DescriptorTable(SRV(t2)), DescriptorTable(UAV(u0)), DescriptorTable(UAV(u6)), UAV(u1), UAV(u2), UAV(u3), UAV(u4), UAV(u5), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR)"
#endif
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
#define BANDS 8
#define LOCAL_RAW (PX * PY + BANDS)
#define LOCAL_AT  (LOCAL_RAW + PX * PY)
#define LOCAL_MIN_AT (LOCAL_AT + PX * PY)
#define FRAME_CACHE_DAY  (LOCAL_MIN_AT + 240)
#define FRAME_CACHE_ROOM (LOCAL_MIN_AT + 241)
#define FRAME_CACHE_MISC (LOCAL_MIN_AT + 242)
#define FRAME_CACHE_META (LOCAL_MIN_AT + 243)
#define FRAME_CACHE_SKY  (LOCAL_MIN_AT + 244)
#define TITLE_AT 192
#define SCALE_AT 200
#define INT_SCALE_AT 204
#define TALLY 64
#define BINS 32
#define PROBE_AT 208
#define BOUNCE_AT 224
#define INT_MEAN_AT 240
#define EXT_MEAN_AT 16
#define INDOOR_AT 48
#define CAM_INDOOR_AT 52
#define OUT_FROM 0.1
#define OUT_TO 0.25
#define LIT_FROM 0.02
#define LIT_TO 0.06
#define CACHED_W 640
#define CACHED_H 360
#define TILE_W 20
#define TILE_H 12
#define EXTRA_HAS_STENCIL 80
#define EXTRA_INT_MASK 84
#define EXTRA_EXT_MASK 88
#define EXTRA_GRID_Z_DIM 92
#define EXTRA_LIGHTS 128
#define MAX_LIGHTS 32
#define EXTRA_DEPTH 1152
#define EXTRA_TILE_FLAGS 922752
#define EXTRA_GRID_Z 923712
#define EXTRA_TILE_FLAGS_3X3 981312

cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most; float air; uint probe;
    float jump; float fresh; float dt; uint extra_u;
};
#ifdef RO_READERS
StructuredBuffer<float4> cells : register(t3);
StructuredBuffer<float4> points : register(t4);
#ifdef RO_STATS
ByteAddressBuffer stats : register(t5);
#else
RWByteAddressBuffer stats : register(u3);
#endif
StructuredBuffer<float4> sky : register(t6);
ByteAddressBuffer extra : register(t7);
#elif defined(RO_GATHER)
StructuredBuffer<float4> cells : register(t3);
RWStructuredBuffer<float4> points : register(u2);
RWByteAddressBuffer stats : register(u3);
RWStructuredBuffer<float4> sky : register(u4);
RWByteAddressBuffer extra : register(u5);
#else
RWStructuredBuffer<float4> cells : register(u1);
RWStructuredBuffer<float4> points : register(u2);
RWByteAddressBuffer stats : register(u3);
RWStructuredBuffer<float4> sky : register(u4);
RWByteAddressBuffer extra : register(u5);
#endif
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

float energy(float3 c) {
    return max(dot(c, LUMA), 0.65 * max(c.r, max(c.g, c.b)));
}

bool ok1(float v) { return !(isnan(v) || isinf(v)); }
bool ok3(float3 v) { return !(any(isnan(v)) || any(isinf(v))); }

#ifndef AMBIENT_FILTER
#define AMBIENT_FILTER 2
#endif
bool garbage(float3 c) {
#if AMBIENT_FILTER == 0
    return false;
#else
    if (!ok3(c) || any(c < 0.0)) return true;
    float lo = min(c.r, c.b);
    float hi = max(c.r, c.b);
    bool magenta = c.g < 0.1 * lo && lo > 0.35 * hi && hi > 0.15;
    bool green = c.g > 1.8 * max(c.r, c.b) && c.g > 0.05;
#if AMBIENT_FILTER >= 2
    bool blue = c.b > 2.5 * c.g && c.b > c.r && c.b > 0.02;
    return magenta || green || blue;
#else
    return magenta || green;
#endif
#endif
}

bool garbage_r9(float3 c) {
#if AMBIENT_FILTER == 0
    return false;
#else
    float lo = min(c.r, c.b);
    float hi = max(c.r, c.b);
    bool magenta = c.g < 0.1 * lo && lo > 0.35 * hi && hi > 0.15;
    bool green = c.g > 1.8 * max(c.r, c.b) && c.g > 0.05;
#if AMBIENT_FILTER >= 2
    bool blue = c.b > 2.5 * c.g && c.b > c.r && c.b > 0.02;
    return magenta || green || blue;
#else
    return magenta || green;
#endif
#endif
}

// Reflection-safe garbage filter: rejects NaN/Inf/negative and saturated
// magenta/neon-green corruption without blacking out valid deep-blue sky
// reflections on outdoor glass, cars, or water.
bool garbage_refl(float3 c) {
#if AMBIENT_FILTER == 0
    return !ok3(c) || any(c < 0.0);
#else
    if (!ok3(c) || any(c < 0.0)) return true;
    float lo = min(c.r, c.b);
    float hi = max(c.r, c.b);
    bool magenta = c.g < 0.1 * lo && lo > 0.35 * hi && hi > 0.15;
    bool green = c.g > 1.8 * max(c.r, c.b) && c.g > 0.05;
    return magenta || green;
#endif
}

bool garbage_refl_r9(float3 c) {
#if AMBIENT_FILTER == 0
    return false;
#else
    float lo = min(c.r, c.b);
    float hi = max(c.r, c.b);
    bool magenta = c.g < 0.1 * lo && lo > 0.35 * hi && hi > 0.15;
    bool green = c.g > 1.8 * max(c.r, c.b) && c.g > 0.05;
    return magenta || green;
#endif
}

// Sky-blue hue detector for interior leak suppression (daylight sky is
// ~0.45:0.68:1.0, where b > 1.18 * max(r, g) and b > 1.35 * r).
bool is_sky_tinted(float3 c) {
    return c.b > 1.16 * max(c.r, c.g) && c.b > 1.32 * c.r && c.b > 0.015;
}

float title_light() { return asfloat(stats.Load(TITLE_AT)); }

float4 sky_probe_mean() { return asfloat(stats.Load4(PROBE_AT)); }

float4 ext_daylight_mean() { return asfloat(stats.Load4(EXT_MEAN_AT)); }

// Best available outdoor daylight reference: uses the title's 6-face sky probe
// (`PROBE_AT`) when `CS_RayMiss` ran, and falls back/complements with the
// exterior+sky cell average (`EXT_MEAN_AT`) so daylight portal bounce still
// works identically when `reflectionQuality=0` skips `CS_RayMiss`.
float4 daylight_reference() {
    float4 sp = sky_probe_mean();
    float4 em = ext_daylight_mean();
    float sp_e = (sp.w > 0.0 && ok3(sp.rgb)) ? energy(max(sp.rgb, 0.0)) : 0.0;
    float em_e = (em.w > 0.0 && ok3(em.rgb)) ? energy(max(em.rgb, 0.0)) * 2.0 : 0.0;
    if (sp_e >= em_e && sp_e > 1e-5) {
        return float4(max(sp.rgb, 0.0), sp_e);
    }
    if (em_e > 1e-5) {
        return float4(max(em.rgb, 0.0) * 2.0, em_e);
    }
    return float4(0.0, 0.0, 0.0, 0.0);
}

float outdoors_of(float t) {
    float shown = max(dot(cells[CELLS].rgb, LUMA), 1e-6);
    return smoothstep(OUT_FROM, OUT_TO, t / shown);
}

float sky_lit_of(float t) {
    float4 sky_probe = sky_probe_mean();
    if (sky_probe.w <= 0.0) return 1.0;
    return smoothstep(LIT_FROM, LIT_TO, t / max(energy(sky_probe.rgb), 1e-6));
}

float noise_at(int2 p) {
    return frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
}

float3 unpack(uint v) {
    return float3(v & 511u, (v >> 9u) & 511u, (v >> 18u) & 511u) * asfloat(((v >> 27u) + 103u) << 23u);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = asfloat((151u - uint(e)) << 23u);
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = asfloat((151u - uint(e)) << 23u); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9u) | (m.b << 18u) | (uint(e) << 27u);
}

struct CamFrame {
    float3 pos;
    float near_z;
    float3 right;
    float tan_x;
    float3 up;
    float tan_y;
    float3 forward;
    float far_z;
    bool valid;
};

CamFrame decode_view288(ByteAddressBuffer view_buf) {
    CamFrame cf;
    cf.pos = 0; cf.right = float3(1, 0, 0); cf.up = float3(0, 1, 0); cf.forward = float3(0, 0, 1);
    cf.near_z = 0.1; cf.far_z = 10000.0; cf.tan_x = 0.8; cf.tan_y = 0.45; cf.valid = false;
    float4 d0 = asfloat(view_buf.Load4(0));
    float4 d4 = asfloat(view_buf.Load4(16));
    float4 d8 = asfloat(view_buf.Load4(32));
    float4 d12 = asfloat(view_buf.Load4(48));
    float tx = d0.x, ty = d0.y, pa = d0.z, nz = d12.y, fz = d12.z;
    if (!ok1(tx) || !ok1(ty) || !ok1(pa) || !ok1(nz) || !ok1(fz)) return cf;
    if (tx < 0.01 || tx > 10.0 || ty < 0.01 || ty > 10.0 || nz < 1e-4 || nz > 100.0 || fz <= nz * 2.0 || fz >= 1e7) return cf;
    if (abs(pa - (-nz * fz / (fz - nz))) > 0.01 * nz) return cf;
    float3 r = float3(d4.x, d4.w, d8.z) / tx;
    float3 u = float3(d4.y, d8.x, d8.w) / ty;
    float3 f = float3(d4.z, d8.y, d12.x);
    float rl = length(r), ul = length(u), fl = length(f);
    if (!ok3(r) || !ok3(u) || !ok3(f) || rl < 1e-4 || ul < 1e-4 || fl < 1e-4) return cf;
    cf.right = r / rl;
    cf.up = u / ul;
    cf.forward = f / fl;
    cf.tan_x = tx;
    cf.tan_y = ty;
    cf.near_z = nz;
    cf.far_z = fz;
    float4 p0 = asfloat(view_buf.Load4(160));
    float4 p1 = asfloat(view_buf.Load4(176));
    float4 p2 = asfloat(view_buf.Load4(192));
    float4 p3 = asfloat(view_buf.Load4(208));
    float3 c12 = cross(p1.xyz, p2.xyz);
    float3 c20 = cross(p2.xyz, p0.xyz);
    float3 c01 = cross(p0.xyz, p1.xyz);
    float det = dot(p0.xyz, c12);
    if (!ok1(det) || abs(det) < 1e-6) return cf;
    float3 pos = (-p0.w * c12 - p1.w * c20 - p2.w * c01) / det;
    if (!ok3(pos) || abs(dot(p3.xyz, pos) + p3.w) > 0.05) return cf;
    cf.pos = pos;
    cf.valid = true;
    return cf;
}

CamFrame load_cam() {
    CamFrame cf;
    float4 a = asfloat(extra.Load4(0));
    float4 b = asfloat(extra.Load4(16));
    float4 c = asfloat(extra.Load4(32));
    float4 d = asfloat(extra.Load4(48));
    uint4 m = extra.Load4(64);
    cf.pos = a.xyz; cf.near_z = a.w;
    cf.right = b.xyz; cf.tan_x = b.w;
    cf.up = c.xyz; cf.tan_y = c.w;
    cf.forward = d.xyz; cf.far_z = d.w;
    cf.valid = m.z != 0u;
    return cf;
}

float3 world_to_view(CamFrame cf, float3 wp) {
    float3 rel = wp - cf.pos;
    return float3(dot(rel, cf.right), dot(rel, cf.up), dot(rel, cf.forward));
}

float3 world_dir_to_view(CamFrame cf, float3 wd) {
    return normalize(float3(dot(wd, cf.right), dot(wd, cf.up), dot(wd, cf.forward)));
}

float2 view_to_uv(CamFrame cf, float3 vp) {
    float inv_z = 1.0 / max(vp.z, 1e-4);
    float nx = vp.x * inv_z / cf.tan_x;
    float ny = vp.y * inv_z / cf.tan_y;
    return float2(nx * 0.5 + 0.5, 0.5 - ny * 0.5);
}

// Signed cached depth: negative values encode Scene Stencil bit 3 (0x08,
// DEFERRED_MATERIAL_INTERIOR) written by `cache_depth`.
float cached_signed_z_at(int2 p) {
    int2 q = clamp(p, int2(0, 0), int2(CACHED_W - 1, CACHED_H - 1));
    return asfloat(extra.Load(EXTRA_DEPTH + uint(q.y * CACHED_W + q.x) * 4u));
}

float cached_z_at(int2 p) {
    return abs(cached_signed_z_at(p));
}

bool stencil_cache_ready() {
    return extra.Load(EXTRA_HAS_STENCIL) != 0u;
}

// Depth-aware bilateral lookup of the exact per-pixel interior stencil bit
// cached in `extra[EXTRA_DEPTH..]`. Returns [0..1] interior confidence.
float cached_interior_at(float2 uv, float ref_z) {
    if (!stencil_cache_ready()) return 0.0;
    float2 g = uv * float2(CACHED_W, CACHED_H) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = saturate(g - float2(g0));
    float isum = 0.0, wsum = 0.0;
    for (int k = 0; k < 4; k++) {
        int2 pt = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(CACHED_W - 1, CACHED_H - 1));
        float sz = cached_signed_z_at(pt);
        float az = abs(sz);
        float bw = (k & 1 ? f.x : 1.0 - f.x) * (k >> 1 ? f.y : 1.0 - f.y);
        float dz = abs(az - ref_z) / max(ref_z, 0.15);
        float w = (bw + 1e-3) / (0.04 + dz * dz * 4.0);
        isum += w * (sz < 0.0 ? 1.0 : 0.0);
        wsum += w;
    }
    return wsum > 0.0 ? saturate(isum / wsum) : 0.0;
}

// Depth-aware multi-radius interior blend: smoothly transitions across open
// doorways / hangar thresholds where interior and exterior geometry lie at the
// same depth (`dz ~ 0`, eliminating hard 1-pixel lighting splits across
// characters), while rejecting distant exterior/sky pixels seen through closed
// windows (`dz >> 0`) so indoor walls next to windows stay cleanly interior.
float smooth_interior_at(float2 uv, float ref_z) {
    if (!stencil_cache_ready()) return 0.0;
    float center = cached_interior_at(uv, ref_z);
    int2 c = int2(uv * float2(CACHED_W, CACHED_H));
    float isum = center * 2.0;
    float wsum = 2.0;
    static const int2 OFFSETS[8] = {
        int2(-10,  0), int2( 10,  0), int2(0, -10), int2(0,  10),
        int2(-24, -10), int2( 24,  10), int2(-24, 10), int2(24, -10)
    };
    float inv_z = rcp(max(ref_z, 0.35));
    for (int i = 0; i < 8; i++) {
        float sz = cached_signed_z_at(c + OFFSETS[i]);
        float az = abs(sz);
        if (az > 900.0) continue;
        float dz = abs(az - ref_z) * inv_z;
        // Tight depth similarity kernel: full weight at same surface depth,
        // near-zero across a window/wall depth discontinuity.
        float dw = exp(-dz * dz * 18.0) * (i < 4 ? 1.0 : 0.65);
        isum += dw * (sz < 0.0 ? 1.0 : 0.0);
        wsum += dw;
    }
    return saturate(isum / wsum);
}

// 3x3 summary of 32x32 cached stencil tiles around `c_mid` in 640x360 space.
// Because an 8x8 workgroup at >=320x180 spans <=8 cached texels and
// `smooth_interior_at` reaches +/-24 cached texels, every tap is strictly
// inside the 3x3 block of 32x32 tiles around `c_mid >> 5`.
// Result bits: bit 0 = any interior sample, bit 1 = any exterior/sky sample.
uint zone_flags_3x3(int2 c_mid) {
    if (!stencil_cache_ready()) return 0u;
    if (width < 320u || height < 180u) return 3u;
    int2 tc = clamp(c_mid >> 5, int2(0, 0), int2(TILE_W - 1, TILE_H - 1));
    uint pre = extra.Load(EXTRA_TILE_FLAGS_3X3 + uint(tc.y * TILE_W + tc.x) * 4u);
    if ((pre & 4u) != 0u) return pre & 3u;
    uint zf = 0u;
    [unroll] for (int dy = -1; dy <= 1; dy++) {
        int ty = clamp(tc.y + dy, 0, TILE_H - 1);
        [unroll] for (int dx = -1; dx <= 1; dx++) {
            int tx = clamp(tc.x + dx, 0, TILE_W - 1);
            zf |= extra.Load(EXTRA_TILE_FLAGS + uint(ty * TILE_W + tx) * 4u);
        }
    }
    return zf;
}

float smooth_interior_fast(float2 uv, float ref_z, uint zone_flags) {
    if ((zone_flags & 1u) == 0u) return 0.0;
    if ((zone_flags & 2u) == 0u) return 1.0;
    return smooth_interior_at(uv, ref_z);
}

float cached_grid_z(uint q) {
    return asfloat(extra.Load(EXTRA_GRID_Z + q * 4u));
}

#if defined(RAISE_EXT) || defined(RAYMISS) || defined(MIRROR_EXT)
// 36 perimeter coordinates of a 10x10 tile (10 top, 10 bottom, 8 left, 8 right)
// so each 8x8 thread loads its own pixel once into registers and threads 0..35
// fill the 1-pixel halo (100 loads total instead of 164).
static const uint2 HALO_XY[36] = {
    uint2(0,0), uint2(1,0), uint2(2,0), uint2(3,0), uint2(4,0), uint2(5,0), uint2(6,0), uint2(7,0), uint2(8,0), uint2(9,0),
    uint2(0,9), uint2(1,9), uint2(2,9), uint2(3,9), uint2(4,9), uint2(5,9), uint2(6,9), uint2(7,9), uint2(8,9), uint2(9,9),
    uint2(0,1), uint2(0,2), uint2(0,3), uint2(0,4), uint2(0,5), uint2(0,6), uint2(0,7), uint2(0,8),
    uint2(9,1), uint2(9,2), uint2(9,3), uint2(9,4), uint2(9,5), uint2(9,6), uint2(9,7), uint2(9,8)
};
#endif

// `VICTORY_AMBIENT_WINDOW_AIR`: with the camera in a room, a column that sees
// the outdoors through a window or open door still holds the room's air in
// front of the glass. The volume passes bound those froxels like the room's,
// up to the window's depth; the outdoors beyond it is left alone.
//
// Near-camera weighted interior share (`stats[CAM_INDOOR_AT]`): distinguishes
// whether the camera itself is indoors or outdoors even when looking straight
// through a large storefront window or panoramic room window.
float cam_indoor_share() {
    float v = asfloat(stats.Load(CAM_INDOOR_AT));
    return ok1(v) ? saturate(v) : 0.0;
}

// How much the camera itself is indoors (`stats[CAM_INDOOR_AT]`): distinguishes
// indoors-looking-out (high) from outdoors-looking-into-a-storefront (low).
float window_air_weight() {
    if (extra_u == 0u) return 0.0;
    return smoothstep(0.42, 0.72, cam_indoor_share());
}

// The depth of the opening a window column looks through: the farthest
// interior surface around it (the wall or frame the window sits in), from the
// exact stencil cache; 0 when none is near.
float window_depth(float2 uv) {
    int2 c = int2(uv * float2(CACHED_W, CACHED_H));
    float z = 0.0;
    // Rings out to about a fifth of the view, so the middle of a door seen
    // up close finds its frame too.
    static const int RINGS[4] = { 16, 40, 80, 140 };
    for (int ring = 0; ring < 4 && z <= 0.0; ring++) {
        int r = RINGS[ring];
        for (int k = 0; k < 8; k++) {
            int2 o = int2(k == 0 || k == 1 || k == 7 ? r : (k == 3 || k == 4 || k == 5 ? -r : 0),
                          k == 1 || k == 2 || k == 3 ? r : (k == 5 || k == 6 || k == 7 ? -r : 0));
            float sz = cached_signed_z_at(c + o);
            if (sz < 0.0) z = max(z, -sz);
        }
    }
    return z;
}

// The view depth of a froxel slice. The title's own slice distribution is
// not read here: an exponential one from the camera's near plane to
// WINDOW_AIR_FAR metres, the usual froxel layout, is assumed; the fade below
// leaves a margin either side of the window.
#define WINDOW_AIR_FAR 128.0
float slice_depth(float slice, float slices) {
    float n = max(near, 0.05);
    return n * pow(WINDOW_AIR_FAR / n, (slice + 0.5) / slices);
}

// How much a froxel of a window column is the room's air: 1 in front of the
// opening, fading to 0 just past it.
float window_air_at(float2 uv, float slice, float slices, float weight) {
    if (weight <= 0.0) return 0.0;
    float zw = window_depth(uv);
    if (zw <= 0.0) return 0.0;
    float z = slice_depth(slice, slices);
    return weight * (1.0 - smoothstep(zw * 0.95, zw * 1.15, z));
}

// 3x3 column interior summary for 3D volume/froxel passes (alpha & air),
// also returning the nearest interior depth in the column (`min_int_z`) so
// outdoor views looking into storefront windows leave froxels in front of and
// at the exterior glass untouched.
float cached_col_interior_near(float2 uv, out float min_int_z) {
    min_int_z = 1000.0;
    if (!stencil_cache_ready()) return 0.0;
    int2 c = int2(uv * float2(CACHED_W, CACHED_H));
    float sum = 0.0;
    for (int dy = -2; dy <= 2; dy += 2) {
        for (int dx = -2; dx <= 2; dx += 2) {
            float sz = cached_signed_z_at(c + int2(dx, dy));
            if (sz < 0.0) {
                sum += 1.0;
                min_int_z = min(min_int_z, -sz);
            }
        }
    }
    return sum / 9.0;
}

float cached_col_interior(float2 uv) {
    float ignored;
    return cached_col_interior_near(uv, ignored);
}

float3 cached_pos_vs(CamFrame cf, int2 p) {
    float z = cached_z_at(p);
    float2 ndc = (float2(p) + 0.5) / float2(CACHED_W, CACHED_H) * 2.0 - 1.0;
    return float3(ndc.x * cf.tan_x * z, -ndc.y * cf.tan_y * z, z);
}

float3 cached_normal_ws(CamFrame cf, int2 p) {
    float3 c = cached_pos_vs(cf, p);
    float3 l = cached_pos_vs(cf, p + int2(-1, 0));
    float3 r = cached_pos_vs(cf, p + int2(1, 0));
    float3 u = cached_pos_vs(cf, p + int2(0, -1));
    float3 d = cached_pos_vs(cf, p + int2(0, 1));
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n_vs = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n_vs, c) > 0.0) n_vs = -n_vs;
    return normalize(n_vs.x * cf.right + n_vs.y * cf.up + n_vs.z * cf.forward);
}

// Exact 12+12-bit octahedral GBuffer world normal decoding verified from
// `CS_ScreenProbes_TemporalResolve` and `TL_PS_PBR_MATERIAL_STANDARD`.
float3 decode_gbuf_normal_ws(float3 raw_rgb) {
    uint3 b = uint3(saturate(raw_rgb) * 255.0 + 0.5);
    uint packed24 = b.r | (b.g << 8u) | (b.b << 16u);
    float ox = float(packed24 & 0xfffu) * (2.0 / 4095.0) - 1.0;
    float oy = float((packed24 >> 12u) & 0xfffu) * (2.0 / 4095.0) - 1.0;
    float oz = 1.0 - abs(ox) - abs(oy);
    float t = saturate(-oz);
    ox += (ox >= 0.0) ? -t : t;
    oy += (oy >= 0.0) ? -t : t;
    float3 n = float3(ox, oy, oz);
    float len2 = dot(n, n);
    return len2 > 1e-6 ? n * rsqrt(len2) : float3(0, 0, 1);
}

float3 decode_oct12_ws(uint packed) {
    float ox = float(packed & 0xfffu) * (2.0 / 4095.0) - 1.0;
    float oy = float((packed >> 12u) & 0xfffu) * (2.0 / 4095.0) - 1.0;
    float oz = 1.0 - abs(ox) - abs(oy);
    float t = saturate(-oz);
    ox += (ox >= 0.0) ? -t : t;
    oy += (oy >= 0.0) ? -t : t;
    return normalize(float3(ox, oy, oz));
}

float3 decode_oct13_ws(uint packed) {
    float ox = float(packed & 0x1fffu) * (2.0 / 8191.0) - 1.0;
    float oy = float((packed >> 13u) & 0x1fffu) * (2.0 / 8191.0) - 1.0;
    float oz = 1.0 - abs(ox) - abs(oy);
    float t = saturate(-oz);
    ox += (ox >= 0.0) ? -t : t;
    oy += (oy >= 0.0) ? -t : t;
    return normalize(float3(ox, oy, oz));
}

// Camera-angle-invariant daylight bounce through windows/doors/skylights for
// interiors, anchored to `daylight_reference()` (sky probe OR exterior cell
// daylight mean, so it still works when `reflectionQuality=0`) and slowly
// decaying portal visibility memory (`INT_MEAN_AT.a`). Drops cleanly to 0 at
// night and in windowless underground/closed rooms.
float3 interior_portal_floor_with_day(float window_mem, float4 day) {
    if (window_mem <= 1e-4) return float3(0, 0, 0);
    float day_e = day.w;
    if (day_e <= 0.0) return float3(0, 0, 0);
    float day_gate = smoothstep(0.15, 1.0, day_e);
    if (day_gate <= 0.0) return float3(0, 0, 0);
    float3 day_tint = lerp(float3(1.02, 0.99, 0.94) * day_e, day.rgb, 0.16);
    float3 portal = day_tint * (0.20 * day_gate * window_mem);
    float pl = dot(portal, LUMA);
    if (pl > 1.35) portal *= 1.35 / pl;
    return portal;
}

float3 interior_portal_floor(float window_mem) {
    if (window_mem <= 1e-4) return float3(0, 0, 0);
    return interior_portal_floor_with_day(window_mem, daylight_reference());
}

// Compute warm/neutral indoor room floor color from interior-only slow mean +
// upper-half lit interior bounce + camera-invariant daylight portal floor so
// dark-albedo hangars/warehouses never collapse in a dark feedback loop and
// turning away from windows never plunges sunlit rooms into darkness.
float3 room_bounce_base_with_day(float4 day) {
    float4 im4 = asfloat(stats.Load4(INT_MEAN_AT));
    float3 slow_int = ok3(im4.rgb) ? max(im4.rgb, 0.0) : float3(0, 0, 0);
    float3 slow_glob = max(cells[CELLS].rgb, 0.0);
    float3 slow = dot(slow_int, LUMA) > 1e-6 ? slow_int : slow_glob;
    float4 b4 = asfloat(stats.Load4(BOUNCE_AT));
    float3 bounce = (b4.a > 0.0 && ok3(b4.rgb)) ? max(b4.rgb, 0.0) : slow;
    // Weight toward `BOUNCE_AT` (which incorporates upper-half lit patches such
    // as sunlit floors, skylights, and ceiling fluorescent lamps) and apply a
    // gentle albedo-recovery factor so `radiance = albedo * irradiance` does
    // not exponentially decay dark-walled hangars/warehouses to black.
    float3 base = lerp(slow, bounce, 0.55) * 1.45;
    float bl0 = dot(base, LUMA);
    if (bl0 > 1.6) base *= 1.6 / bl0;
    // Desaturate excessive sky-blue bleed in the room average itself so indoor
    // corners stay warm/neutral rather than inheriting window sky tint.
    float bl = dot(base, LUMA);
    if (base.b > 1.18 * max(base.r, base.g) && bl > 1e-5) {
        float3 neutral = float3(1.02, 0.99, 0.94) * bl;
        base = lerp(base, neutral, 0.65);
    }
    float wmem = ok1(im4.a) ? saturate(im4.a) : 0.0;
    base = max(base, interior_portal_floor_with_day(wmem, day));
    // Gentle dark-adaptation floor so dim/windowless interiors stay grounded
    // and readable without triggering extreme +5 EV auto-exposure blowouts.
    return max(base, float3(0.055, 0.052, 0.048));
}

#if defined(SM66) && defined(HAS_WAVE64)
// Zero-`s_nop 6` full-Wave64 minimum reduction (`quad_perm` DPP + 16-lane
// `WaveReadLaneAt` balanced tree; all 64 lanes must be active).
float wave64_min_all(float x) {
    x = min(x, QuadReadAcrossX(x));
    x = min(x, QuadReadAcrossY(x));
    float a0 = min(WaveReadLaneAt(x,  0u), WaveReadLaneAt(x,  4u));
    float a1 = min(WaveReadLaneAt(x,  8u), WaveReadLaneAt(x, 12u));
    float a2 = min(WaveReadLaneAt(x, 16u), WaveReadLaneAt(x, 20u));
    float a3 = min(WaveReadLaneAt(x, 24u), WaveReadLaneAt(x, 28u));
    float a4 = min(WaveReadLaneAt(x, 32u), WaveReadLaneAt(x, 36u));
    float a5 = min(WaveReadLaneAt(x, 40u), WaveReadLaneAt(x, 44u));
    float a6 = min(WaveReadLaneAt(x, 48u), WaveReadLaneAt(x, 52u));
    float a7 = min(WaveReadLaneAt(x, 56u), WaveReadLaneAt(x, 60u));
    return min(min(min(a0, a1), min(a2, a3)), min(min(a4, a5), min(a6, a7)));
}
#endif

float3 room_bounce_base() {
    return room_bounce_base_with_day(daylight_reference());
}

#if defined(RAYMISS) || defined(RAISE_EXT) || defined(SECONDARY_U32) || defined(SECONDARY_F32) || defined(SECONDARY_F16) || defined(ADD_LIGHTS) || defined(CACHE_DEPTH) || defined(TALLY_RAW) || defined(PLACE_EXT) || defined(GATHER_EXT)
Texture2D<float> depth : register(t0);

float seen_z(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    return min(near * rcp(max(d, 1e-7)), 1000.0);
}

float3 view_pos(int2 p, float2 size, float z) {
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

float3 seen(int2 p, float2 size) {
    return view_pos(p, size, seen_z(p, size));
}

float3 normal_at(int2 p, float2 size, out float3 c) {
    c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    return n;
}

void around(int2 p, float2 size, float z, float noise, out uint q[4], out float w[4]) {
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    for (int k = 0; k < 4; k++) {
        int2 at = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float there = seen(int2((float2(at) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
        w[k] = (b.x * b.y + 1e-3) / (0.02 + abs(there - z) / max(z, 0.05));
        q[k] = uint(at.y * PX + at.x);
    }
}

void around_grid(int2 p, float2 size, float z, float noise, bool use_grid_z, out uint q[4], out float w[4]) {
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float inv_z = rcp(max(z, 0.05));
    [unroll] for (int k = 0; k < 4; k++) {
        int2 at = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        uint idx = uint(at.y * PX + at.x);
        float there = use_grid_z
            ? cached_grid_z(idx)
            : seen(int2((float2(at) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
        w[k] = (b.x * b.y + 1e-3) / (0.02 + abs(there - z) * inv_z);
        q[k] = idx;
    }
}
#endif

#ifdef PLACE_EXT
// Stencil-aware `place` (64x36): encodes `DEFERRED_MATERIAL_INTERIOR` into the
// sign of `cells[CELLS + 1 + i].w` (`-(z^2)` for interior cells, `+(z^2)` for
// exterior/sky cells) so `mean` and `gather_ext` separate room surfaces from
// bright outdoor deck/ocean/sky seen through windows.
Texture2D<uint2> stencil_tex : register(t1);

[RootSignature(RS_EXT)]
[numthreads(8, 4, 1)]
void place_ext(uint3 at : SV_DispatchThreadID) {
    if (at.x >= CX || at.y >= CY) return;
    float2 size = float2(width, height);
    float2 cell = size / float2(CX, CY);
    int2 center = clamp(int2((float2(at.xy) + 0.5) * cell), int2(0, 0), int2(size) - 1);
    float3 p = seen(center, size);
    bool is_int = false;
    if ((extra_u & 1u) != 0u && p.z < 900.0) {
        uint hits = 0u;
        for (uint k = 0u; k < 4u; k++) {
            int2 q = clamp(int2((float2(at.xy) + float2(k & 1u, k >> 1u) * 0.5 + 0.25) * cell), int2(0, 0), int2(size) - 1);
            if ((stencil_tex.Load(int3(q, 0)).g & 8u) != 0u) hits += 1u;
        }
        is_int = hits >= 2u;
    }
    float zz = p.z * p.z;
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, is_int ? -zz : zz);
}
#endif

#ifdef GATHER_EXT
// Stencil-aware 160x90 directional SH gather: keeps interior probes anchored
// to interior surfaces + bounded warm window portals so outdoor deck/ocean
// cells (z < 900) seen through windows never cause 5x brightness swings or
// scale-collapse blackouts when panning the camera across doorways.
// Uses 16x4x4 (256-thread = 4 Wave64s on RDNA4) groups splitting the 2304 cells
// across 4 Z-slices (64 pixels/slice = 230 WGs vs 450, halving `cells[]` loads).
// Under SM 6.6 + Wave64 (`[WaveSize(64)]`), each Z-slice is 1 exact Wave64 with
// wave-uniform `WaveActiveAnyTrue` flags and zero cross-wave loop barriers
// (`GroupMemoryBarrier()` overlaps `ds_read_b128` broadcasts with VALU FMAs
// while keeping VGPRs <= 64 and LDS <= 13 KB for full 16 Wave64/WGP occupancy),
// followed by a bank-conflict-free 4-way LDS reduction and fused `add_lights`.
groupshared float4 gs_gcell[512];
groupshared float4 gs_gred[256];     // mixed-boundary precomputed (cint, max_s), then reduction & add_lights lp/lc
groupshared float2 gs_gmeta[256];    // reduction (non-strided `[s]` / `[128+s]`) & pure-int/mixed
groupshared float4 gs_gp[64];        // (p.xyz, exact interior confidence [0..1]) shared across 4 Z-slices
groupshared float gs_gscale;
groupshared float gs_gint_scale;
groupshared float3 gs_gint_base;
groupshared float gs_gint_base_l;
groupshared uint gs_has_int;
groupshared uint gs_has_ext;
groupshared uint gs_gstencil_ready;
groupshared uint gs_gnlights;
groupshared uint gs_gal_int_mask;
groupshared uint gs_gal_ext_mask;
#if !(defined(SM66) && defined(HAS_WAVE64))
groupshared uint gs_sky_any[2][4];
groupshared uint gs_ground_any[2][4];
groupshared uint gs_boost_any[2][4];
#endif

#if defined(SM66) && defined(HAS_WAVE64)
[WaveSize(64)]
#endif
[RootSignature(RS_EXT)]
[numthreads(16, 4, 4)]
void gather_ext(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    uint lane = gtid.y * 16u + gtid.x;
#if defined(SM66) && defined(HAS_WAVE64)
    uint z = WaveReadLaneFirst(gtid.z);
#else
    uint z = gtid.z;
#endif
    if (gid.x == 0u && gid.y == 0u && gi < (TILE_W * TILE_H)) {
        int tx = int(gi % TILE_W);
        int ty = int(gi / TILE_W);
        uint zf = 0u;
        [unroll] for (int dy = -1; dy <= 1; dy++) {
            int ny = clamp(ty + dy, 0, TILE_H - 1);
            [unroll] for (int dx = -1; dx <= 1; dx++) {
                int nx = clamp(tx + dx, 0, TILE_W - 1);
                zf |= extra.Load(EXTRA_TILE_FLAGS + uint(ny * TILE_W + nx) * 4u);
            }
        }
        extra.Store(EXTRA_TILE_FLAGS_3X3 + gi * 4u, zf | 4u);
    }
    if (gi == 0u) {
        float sc = asfloat(stats.Load(SCALE_AT));
        gs_gscale = (ok1(sc) && sc > 0.0 && sc <= 1.0) ? sc : 1.0;
        float isc = asfloat(stats.Load(INT_SCALE_AT));
        gs_gint_scale = (ok1(isc) && isc >= 0.4 && isc <= 2.0) ? isc : 1.0;
        gs_gint_base = room_bounce_base();
        gs_gint_base_l = max(dot(gs_gint_base, LUMA), 0.02);
#if !(defined(SM66) && defined(HAS_WAVE64))
        gs_has_int = 0u;
        gs_has_ext = 0u;
#endif
    } else if (gi == 1u) {
        float lscale = asfloat(extra_u);
        gs_gstencil_ready = stencil_cache_ready() ? 1u : 0u;
        gs_gnlights = lscale > 1e-4 ? min(extra.Load(76u), MAX_LIGHTS) : 0u;
        gs_gal_int_mask = extra.Load(EXTRA_INT_MASK);
        gs_gal_ext_mask = extra.Load(EXTRA_EXT_MASK);
    }
#if !(defined(SM66) && defined(HAS_WAVE64))
    if (gi < 8u) {
        uint slot = gi >> 2u;
        uint slice = gi & 3u;
        gs_sky_any[slot][slice] = 0u;
        gs_ground_any[slot][slice] = 0u;
        gs_boost_any[slot][slice] = 0u;
    }
#endif
    if (z == 0u) {
        bool valid0 = at.x < PX && at.y < PY;
        float2 size = float2(width, height);
        float2 uv = (float2(at.xy) + 0.5) / float2(PX, PY);
        float3 p0 = valid0 ? seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size) : float3(0, 0, 1);
        if (valid0) {
            extra.Store(EXTRA_GRID_Z + (at.y * PX + at.x) * 4u, asuint(p0.z));
            if (at.x == 0u && at.y == 0u) {
                extra.Store(EXTRA_GRID_Z_DIM, width | (height << 16u));
            }
        }
        float p0_int_w = (valid0 && p0.z < 900.0 && stencil_cache_ready()) ? cached_interior_at(uv, p0.z) : 0.0;
        gs_gp[lane] = float4(p0, p0_int_w);
#if defined(SM66) && defined(HAS_WAVE64)
        bool p0_int = p0_int_w > 0.5;
        uint hi_f = WaveActiveAnyTrue(valid0 && p0_int) ? 1u : 0u;
        uint he_f = WaveActiveAnyTrue(valid0 && !p0_int) ? 1u : 0u;
        if (lane == 0u) {
            gs_has_int = hi_f;
            gs_has_ext = he_f;
        }
#else
        if (valid0) {
            if (p0_int_w > 0.5) gs_has_int = 1u;
            else gs_has_ext = 1u;
        }
#endif
    }
    GroupMemoryBarrierWithGroupSync();
    float4 gp = gs_gp[lane];
    float3 p = gp.xyz;
#if defined(SM66) && defined(HAS_WAVE64)
    uint has_int = WaveReadLaneFirst(gs_has_int);
    uint has_ext = WaveReadLaneFirst(gs_has_ext);
    if ((has_int | has_ext) == 0u) return;
    bool p_int = gp.w > 0.5;
    float r2q = 0.0625 + 0.000625 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    float sky_whole = 0, sky_share_acc = 0;
    float3 sky_toward = 0, sky_open = 0;
    float ext_cap = WaveReadLaneFirst(max(5.0 * gs_gint_base_l, 1.8));
#else
    uint has_int = gs_has_int;
    uint has_ext = gs_has_ext;
    if ((has_int | has_ext) == 0u) return;
    bool valid = at.x < PX && at.y < PY;
    bool p_int = gp.w > 0.5;
    float r2q = 0.0625 + 0.000625 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    float sky_whole = 0, sky_share_acc = 0;
    float3 sky_toward = 0, sky_open = 0;
    float ext_cap = max(5.0 * gs_gint_base_l, 1.8);
#endif
    uint zoff = z * 64u;
    // Uniform cbuffer-guarded bounds prevent FXC/amdxc64 from over-unrolling
    // the 9x64 gather loops (keeping VGPRs <= 64 for full RDNA4 occupancy).
    uint bn = ((width | height) != 0u) ? CELLS : 0u;
    uint kn = ((width | height) != 0u) ? 64u : 0u;
    uint kend = zoff + kn;
#if defined(SM66) && defined(HAS_WAVE64)
    if (has_int == 0u) {
        // Fast pure-exterior workgroup: each Z-slice is 1 exact Wave64 with
        // zero cross-wave barriers; `ds_read_b128` broadcasts overlap with VALU.
        [loop] for (uint base = 0u; base < bn; base += 256u) {
            uint l0 = zoff + lane;
            uint i0 = base + l0;
            float4 c0 = cells[CELLS + 1 + i0];
            float4 col0 = cells[i0];
            bool is_sky0 = c0.z > 900.0;
            float b0 = min(max(col0.a - 1.0, 0.0), 4.0);
            float cw0 = abs(c0.w);
            gs_gcell[l0 * 2u] = float4(c0.xyz, is_sky0 ? (cw0 * 0.04) : cw0);
            gs_gcell[l0 * 2u + 1u] = float4(col0.rgb, 4.0 * b0);
            bool any_sky = WaveActiveAnyTrue(is_sky0);
            bool any_gnd = WaveActiveAnyTrue(!is_sky0);
            bool any_bst = WaveActiveAnyTrue(b0 > 0.0);
            GroupMemoryBarrier();
            uint k2_start = zoff * 2u;
            uint k2_end = kend * 2u;
            if (!any_sky || !any_gnd) {
                float bw = 0.0;
                float3 bt = 0.0;
                if (!any_bst) {
                    [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                        float4 pa = gs_gcell[k2];
                        float4 ca4 = gs_gcell[k2 + 1u];
                        float4 pb = gs_gcell[k2 + 2u];
                        float4 cb4 = gs_gcell[k2 + 3u];
                        float3 ca = ca4.rgb;
                        float3 cb = cb4.rgb;
                        float3 da = pa.xyz - p;
                        float3 db = pb.xyz - p;
                        float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                        float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                        float inv_a = rcp(mad(r2q, 3.0, t2a));
                        float inv_b = rcp(mad(r2q, 3.0, t2b));
                        float wa = pa.w * inv_a;
                        float wb = pb.w * inv_b;
                        float3 wda = da * (wa * rsqrt(t2a));
                        float3 wdb = db * (wb * rsqrt(t2b));
                        bw += wa + wb;
                        bt += wda + wdb;
                        light = mad(wa, ca, light);
                        red = mad(ca.r, wda, red);
                        green = mad(ca.g, wda, green);
                        blue = mad(ca.b, wda, blue);
                        light = mad(wb, cb, light);
                        red = mad(cb.r, wdb, red);
                        green = mad(cb.g, wdb, green);
                        blue = mad(cb.b, wdb, blue);
                    }
                } else {
                    [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                        float4 pa = gs_gcell[k2];
                        float4 ca = gs_gcell[k2 + 1u];
                        float4 pb = gs_gcell[k2 + 2u];
                        float4 cb = gs_gcell[k2 + 3u];
                        float3 da = pa.xyz - p;
                        float3 db = pb.xyz - p;
                        float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                        float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                        float inv_a = rcp(mad(r2q, 3.0, t2a));
                        float inv_b = rcp(mad(r2q, 3.0, t2b));
                        float wa = pa.w * inv_a;
                        float wb = pb.w * inv_b;
                        float3 wda = da * (wa * rsqrt(t2a));
                        float3 wdb = db * (wb * rsqrt(t2b));
                        float3 La = ca.rgb * (1.0 + ca.a * (r2q * inv_a));
                        float3 Lb = cb.rgb * (1.0 + cb.a * (r2q * inv_b));
                        bw += wa + wb;
                        bt += wda + wdb;
                        light = mad(wa, La, light);
                        red = mad(La.r, wda, red);
                        green = mad(La.g, wda, green);
                        blue = mad(La.b, wda, blue);
                        light = mad(wb, Lb, light);
                        red = mad(Lb.r, wdb, red);
                        green = mad(Lb.g, wdb, green);
                        blue = mad(Lb.b, wdb, blue);
                    }
                }
                whole += bw;
                toward += bt;
                if (!any_gnd) {
                    sky_share_acc += bw;
                    sky_open += bt;
                }
            } else if (!any_bst) {
                [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                    float4 pa = gs_gcell[k2];
                    float4 ca4 = gs_gcell[k2 + 1u];
                    float4 pb = gs_gcell[k2 + 2u];
                    float4 cb4 = gs_gcell[k2 + 3u];
                    float3 ca = ca4.rgb;
                    float3 cb = cb4.rgb;
                    float3 da = pa.xyz - p;
                    float3 db = pb.xyz - p;
                    float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                    float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                    float inv_a = rcp(mad(r2q, 3.0, t2a));
                    float inv_b = rcp(mad(r2q, 3.0, t2b));
                    float wa = pa.w * inv_a;
                    float wb = pb.w * inv_b;
                    float3 wda = da * (wa * rsqrt(t2a));
                    float3 wdb = db * (wb * rsqrt(t2b));
                    whole += wa + wb;
                    toward += wda + wdb;
                    light = mad(wa, ca, light);
                    red = mad(ca.r, wda, red);
                    green = mad(ca.g, wda, green);
                    blue = mad(ca.b, wda, blue);
                    light = mad(wb, cb, light);
                    red = mad(cb.r, wdb, red);
                    green = mad(cb.g, wdb, green);
                    blue = mad(cb.b, wdb, blue);
                    [branch] if (WaveReadLaneFirst(pa.z) > 900.0) {
                        sky_share_acc += wa;
                        sky_open += wda;
                    }
                    [branch] if (WaveReadLaneFirst(pb.z) > 900.0) {
                        sky_share_acc += wb;
                        sky_open += wdb;
                    }
                }
            } else {
                [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                    float4 pa = gs_gcell[k2];
                    float4 ca = gs_gcell[k2 + 1u];
                    float4 pb = gs_gcell[k2 + 2u];
                    float4 cb = gs_gcell[k2 + 3u];
                    float3 da = pa.xyz - p;
                    float3 db = pb.xyz - p;
                    float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                    float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                    float inv_a = rcp(mad(r2q, 3.0, t2a));
                    float inv_b = rcp(mad(r2q, 3.0, t2b));
                    float wa = pa.w * inv_a;
                    float wb = pb.w * inv_b;
                    float3 wda = da * (wa * rsqrt(t2a));
                    float3 wdb = db * (wb * rsqrt(t2b));
                    float3 La = ca.rgb * (1.0 + ca.a * (r2q * inv_a));
                    float3 Lb = cb.rgb * (1.0 + cb.a * (r2q * inv_b));
                    whole += wa + wb;
                    toward += wda + wdb;
                    light = mad(wa, La, light);
                    red = mad(La.r, wda, red);
                    green = mad(La.g, wda, green);
                    blue = mad(La.b, wda, blue);
                    light = mad(wb, Lb, light);
                    red = mad(Lb.r, wdb, red);
                    green = mad(Lb.g, wdb, green);
                    blue = mad(Lb.b, wdb, blue);
                    [branch] if (WaveReadLaneFirst(pa.z) > 900.0) {
                        sky_share_acc += wa;
                        sky_open += wda;
                    }
                    [branch] if (WaveReadLaneFirst(pb.z) > 900.0) {
                        sky_share_acc += wb;
                        sky_open += wdb;
                    }
                }
            }
            GroupMemoryBarrier();
        }
    } else if (has_ext == 0u) {
        // Fast pure-interior workgroup: single Wave64 per Z-slice, zero workgroup barriers.
        [loop] for (uint base = 0u; base < bn; base += 256u) {
            uint idx_l = zoff + lane;
            float4 c0 = cells[CELLS + 1 + base + idx_l];
            float4 col0 = cells[base + idx_l];
            bool is_sky0 = c0.z > 900.0;
            bool cell_int0 = (c0.w < 0.0) && !is_sky0;
            float cw0 = abs(c0.w);
            float w_int0 = is_sky0 ? (cw0 * 0.06) : (cell_int0 ? cw0 : (min(cw0, 45.0) * 0.35));
            float3 cint0 = col0.rgb;
            float max_s0 = 1e9;
            if (is_sky0 || !cell_int0) {
                max_s0 = ext_cap / max(energy(cint0), 1e-6);
                float l_luma = dot(cint0, LUMA);
                if (cint0.b > 1.15 * max(cint0.r, cint0.g) && l_luma > 1e-5) {
                    cint0 = lerp(cint0, float3(1.02, 0.99, 0.94) * l_luma, is_sky0 ? 0.72 : 0.60);
                }
            }
            gs_gcell[idx_l * 2u] = float4(c0.xyz, w_int0);
            gs_gcell[idx_l * 2u + 1u] = float4(cint0, max_s0);
            gs_gmeta[idx_l] = float2(cw0, 4.0 * min(max(col0.a - 1.0, 0.0), 4.0));
            bool any_sky = WaveActiveAnyTrue(is_sky0);
            GroupMemoryBarrier();
            if (!any_sky) {
                [loop] for (uint k = zoff; k < kend; k++) {
                    float4 ca = WaveReadLaneFirst(gs_gcell[k * 2u]);
                    float4 ia = WaveReadLaneFirst(gs_gcell[k * 2u + 1u]);
                    float2 ma = WaveReadLaneFirst(gs_gmeta[k]);
                    float3 da = ca.xyz - p;
                    float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                    float inv_a = rcp(mad(r2q, 3.0, t2a));
                    float3 ida = da * (inv_a * rsqrt(t2a));
                    float wa = ca.w * inv_a;
                    float3 La = ia.rgb * min(1.0 + ma.y * (r2q * inv_a), ia.a);
                    float3 wda = ca.w * ida;
                    whole += wa;
                    toward += wda;
                    light += wa * La;
                    red += La.r * wda;
                    green += La.g * wda;
                    blue += La.b * wda;
                    sky_whole += ma.x * inv_a;
                    sky_toward += ma.x * ida;
                }
            } else {
                [loop] for (uint k = zoff; k < kend; k++) {
                    float4 ca = WaveReadLaneFirst(gs_gcell[k * 2u]);
                    float4 ia = WaveReadLaneFirst(gs_gcell[k * 2u + 1u]);
                    float2 ma = WaveReadLaneFirst(gs_gmeta[k]);
                    float3 da = ca.xyz - p;
                    float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                    float inv_a = rcp(mad(r2q, 3.0, t2a));
                    float3 ida = da * (inv_a * rsqrt(t2a));
                    float wa = ca.w * inv_a;
                    float3 La = ia.rgb * min(1.0 + ma.y * (r2q * inv_a), ia.a);
                    float3 wda = ca.w * ida;
                    whole += wa;
                    toward += wda;
                    light += wa * La;
                    red += La.r * wda;
                    green += La.g * wda;
                    blue += La.b * wda;
                    float wra = ma.x * inv_a;
                    float3 rda = ma.x * ida;
                    sky_whole += wra;
                    sky_toward += rda;
                    [branch] if (WaveReadLaneFirst(ca.z) > 900.0) {
                        sky_share_acc += wra;
                        sky_open += rda;
                    }
                }
            }
            GroupMemoryBarrier();
        }
    } else {
        // Mixed boundary workgroup: single Wave64 per Z-slice, zero workgroup barriers.
        [loop] for (uint base = 0u; base < bn; base += 256u) {
            uint idx_l = zoff + lane;
            float4 c0 = cells[CELLS + 1 + base + idx_l];
            float4 col0 = cells[base + idx_l];
            bool is_sky0 = c0.z > 900.0;
            bool cell_int0 = (c0.w < 0.0) && !is_sky0;
            float cw0 = abs(c0.w);
            float w_ext0 = is_sky0 ? (cw0 * 0.04) : cw0;
            float w_int0 = is_sky0 ? (cw0 * 0.06) : (cell_int0 ? cw0 : (min(cw0, 45.0) * 0.35));
            float3 cint0 = col0.rgb;
            float max_s0 = 1e9;
            if (is_sky0 || !cell_int0) {
                max_s0 = ext_cap / max(energy(cint0), 1e-6);
                float l_luma = dot(cint0, LUMA);
                if (cint0.b > 1.15 * max(cint0.r, cint0.g) && l_luma > 1e-5) {
                    cint0 = lerp(cint0, float3(1.02, 0.99, 0.94) * l_luma, is_sky0 ? 0.72 : 0.60);
                }
            }
            gs_gcell[idx_l * 2u] = float4(c0.xyz, cw0);
            gs_gcell[idx_l * 2u + 1u] = float4(col0.rgb, 4.0 * min(max(col0.a - 1.0, 0.0), 4.0));
            gs_gred[idx_l] = float4(cint0, max_s0);
            gs_gmeta[idx_l] = float2(w_ext0, w_int0);
            bool has_sky = WaveActiveAnyTrue(is_sky0);
            GroupMemoryBarrier();
            [loop] for (uint k = zoff; k < kend; k++) {
                float4 c = WaveReadLaneFirst(gs_gcell[k * 2u]);
                float4 cell = WaveReadLaneFirst(gs_gcell[k * 2u + 1u]);
                float2 meta = WaveReadLaneFirst(gs_gmeta[k]);
                float3 d = c.xyz - p;
                float t2 = mad(d.z, d.z, mad(d.y, d.y, mad(d.x, d.x, r2q)));
                float inv_dr = rcp(mad(r2q, 3.0, t2));
                float3 inv_dir = d * (inv_dr * rsqrt(t2));
                float s = 1.0 + cell.a * (r2q * inv_dr);
                float wm = p_int ? meta.y : meta.x;
                float w = wm * inv_dr;
                float3 L;
                if (p_int) {
                    float4 ic = WaveReadLaneFirst(gs_gred[k]);
                    L = ic.rgb * min(s, ic.a);
                } else {
                    L = cell.rgb * s;
                }
                float3 wdir = wm * inv_dir;
                whole += w;
                toward += wdir;
                light = mad(w, L, light);
                red = mad(L.r, wdir, red);
                green = mad(L.g, wdir, green);
                blue = mad(L.b, wdir, blue);
                float cw = c.w;
                float w_raw = cw * inv_dr;
                float3 raw_dir = cw * inv_dir;
                sky_whole += w_raw;
                sky_toward += raw_dir;
                [branch] if (has_sky && WaveReadLaneFirst(c.z) > 900.0) {
                    sky_share_acc += w_raw;
                    sky_open += raw_dir;
                }
            }
            GroupMemoryBarrier();
        }
    }
#else
    uint iter = 0u;
    if (has_int == 0u) {
        // Fast pure-exterior workgroup: 256-cell cooperative batches across
        // 4 Z-slices (64 cells/slice, 1 cell/thread load), atomic-free per-slice
        // flags, 2x-unrolled inner loops, and exact algebraic identity for sky.
        [loop] for (uint base = 0u; base < bn; base += 256u, iter++) {
            uint cur = iter & 1u;
            uint nxt = cur ^ 1u;
            if (lane == 0u) {
                gs_sky_any[nxt][z] = 0u;
                gs_ground_any[nxt][z] = 0u;
                gs_boost_any[nxt][z] = 0u;
            }
            uint l0 = zoff + lane;
            uint i0 = base + l0;
            float4 c0 = cells[CELLS + 1 + i0];
            float4 col0 = cells[i0];
            bool is_sky0 = c0.z > 900.0;
            float b0 = min(max(col0.a - 1.0, 0.0), 4.0);
            float cw0 = abs(c0.w);
            gs_gcell[l0 * 2u] = float4(c0.xyz, is_sky0 ? (cw0 * 0.04) : cw0);
            gs_gcell[l0 * 2u + 1u] = float4(col0.rgb, 4.0 * b0);
            if (is_sky0) gs_sky_any[cur][z] = 1u;
            else gs_ground_any[cur][z] = 1u;
            if (b0 > 0.0) gs_boost_any[cur][z] = 1u;
            GroupMemoryBarrierWithGroupSync();
            if (valid) {
                uint sky_f = gs_sky_any[cur][z];
                uint gnd_f = gs_ground_any[cur][z];
                uint bst_f = gs_boost_any[cur][z];
                uint k2_start = zoff * 2u;
                uint k2_end = kend * 2u;
                if (sky_f == 0u || gnd_f == 0u) {
                    float bw = 0.0;
                    float3 bt = 0.0;
                    if (bst_f == 0u) {
                        [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                            float4 pa = gs_gcell[k2];
                            float4 ca4 = gs_gcell[k2 + 1u];
                            float4 pb = gs_gcell[k2 + 2u];
                            float4 cb4 = gs_gcell[k2 + 3u];
                            float3 ca = ca4.rgb;
                            float3 cb = cb4.rgb;
                            float3 da = pa.xyz - p;
                            float3 db = pb.xyz - p;
                            float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                            float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                            float inv_a = rcp(mad(r2q, 3.0, t2a));
                            float inv_b = rcp(mad(r2q, 3.0, t2b));
                            float wa = pa.w * inv_a;
                            float wb = pb.w * inv_b;
                            float3 wda = da * (wa * rsqrt(t2a));
                            float3 wdb = db * (wb * rsqrt(t2b));
                            bw += wa + wb;
                            bt += wda + wdb;
                            light += wa * ca + wb * cb;
                            red += ca.r * wda + cb.r * wdb;
                            green += ca.g * wda + cb.g * wdb;
                            blue += ca.b * wda + cb.b * wdb;
                        }
                    } else {
                        [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                            float4 pa = gs_gcell[k2];
                            float4 ca = gs_gcell[k2 + 1u];
                            float4 pb = gs_gcell[k2 + 2u];
                            float4 cb = gs_gcell[k2 + 3u];
                            float3 da = pa.xyz - p;
                            float3 db = pb.xyz - p;
                            float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                            float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                            float inv_a = rcp(mad(r2q, 3.0, t2a));
                            float inv_b = rcp(mad(r2q, 3.0, t2b));
                            float wa = pa.w * inv_a;
                            float wb = pb.w * inv_b;
                            float3 wda = da * (wa * rsqrt(t2a));
                            float3 wdb = db * (wb * rsqrt(t2b));
                            float3 La = ca.rgb * (1.0 + ca.a * (r2q * inv_a));
                            float3 Lb = cb.rgb * (1.0 + cb.a * (r2q * inv_b));
                            bw += wa + wb;
                            bt += wda + wdb;
                            light += wa * La + wb * Lb;
                            red += La.r * wda + Lb.r * wdb;
                            green += La.g * wda + Lb.g * wdb;
                            blue += La.b * wda + Lb.b * wdb;
                        }
                    }
                    whole += bw;
                    toward += bt;
                    if (gnd_f == 0u) {
                        sky_share_acc += bw;
                        sky_open += bt;
                    }
                } else if (bst_f == 0u) {
                    [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                        float4 pa = gs_gcell[k2];
                        float4 ca4 = gs_gcell[k2 + 1u];
                        float4 pb = gs_gcell[k2 + 2u];
                        float4 cb4 = gs_gcell[k2 + 3u];
                        float3 ca = ca4.rgb;
                        float3 cb = cb4.rgb;
                        float3 da = pa.xyz - p;
                        float3 db = pb.xyz - p;
                        float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                        float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                        float inv_a = rcp(mad(r2q, 3.0, t2a));
                        float inv_b = rcp(mad(r2q, 3.0, t2b));
                        float wa = pa.w * inv_a;
                        float wb = pb.w * inv_b;
                        float3 wda = da * (wa * rsqrt(t2a));
                        float3 wdb = db * (wb * rsqrt(t2b));
                        whole += wa + wb;
                        toward += wda + wdb;
                        light += wa * ca + wb * cb;
                        red += ca.r * wda + cb.r * wdb;
                        green += ca.g * wda + cb.g * wdb;
                        blue += ca.b * wda + cb.b * wdb;
                        if (pa.z > 900.0) {
                            sky_share_acc += wa;
                            sky_open += wda;
                        }
                        if (pb.z > 900.0) {
                            sky_share_acc += wb;
                            sky_open += wdb;
                        }
                    }
                } else {
                    [loop] for (uint k2 = k2_start; k2 < k2_end; k2 += 4u) {
                        float4 pa = gs_gcell[k2];
                        float4 ca = gs_gcell[k2 + 1u];
                        float4 pb = gs_gcell[k2 + 2u];
                        float4 cb = gs_gcell[k2 + 3u];
                        float3 da = pa.xyz - p;
                        float3 db = pb.xyz - p;
                        float t2a = mad(da.z, da.z, mad(da.y, da.y, mad(da.x, da.x, r2q)));
                        float t2b = mad(db.z, db.z, mad(db.y, db.y, mad(db.x, db.x, r2q)));
                        float inv_a = rcp(mad(r2q, 3.0, t2a));
                        float inv_b = rcp(mad(r2q, 3.0, t2b));
                        float wa = pa.w * inv_a;
                        float wb = pb.w * inv_b;
                        float3 wda = da * (wa * rsqrt(t2a));
                        float3 wdb = db * (wb * rsqrt(t2b));
                        float3 La = ca.rgb * (1.0 + ca.a * (r2q * inv_a));
                        float3 Lb = cb.rgb * (1.0 + cb.a * (r2q * inv_b));
                        whole += wa + wb;
                        toward += wda + wdb;
                        light += wa * La + wb * Lb;
                        red += La.r * wda + Lb.r * wdb;
                        green += La.g * wda + Lb.g * wdb;
                        blue += La.b * wda + Lb.b * wdb;
                        if (pa.z > 900.0) {
                            sky_share_acc += wa;
                            sky_open += wda;
                        }
                        if (pb.z > 900.0) {
                            sky_share_acc += wb;
                            sky_open += wdb;
                        }
                    }
                }
            }
            GroupMemoryBarrierWithGroupSync();
        }
    } else if (has_ext == 0u) {
        // Fast pure-interior workgroup: 256-cell cooperative batches across
        // 8 Z-slices (1 cell/thread load) and atomic-free per-slice sky flag.
        [loop] for (uint base = 0u; base < bn; base += 256u, iter++) {
            uint cur = iter & 1u;
            uint nxt = cur ^ 1u;
            if (lane == 0u) gs_sky_any[nxt][z] = 0u;
            uint idx_l = zoff + lane;
            float4 c0 = cells[CELLS + 1 + base + idx_l];
            float4 col0 = cells[base + idx_l];
            bool is_sky0 = c0.z > 900.0;
            bool cell_int0 = (c0.w < 0.0) && !is_sky0;
            float cw0 = abs(c0.w);
            float w_int0 = is_sky0 ? (cw0 * 0.06) : (cell_int0 ? cw0 : (min(cw0, 45.0) * 0.35));
            float3 cint0 = col0.rgb;
            float max_s0 = 1e9;
            if (is_sky0 || !cell_int0) {
                max_s0 = ext_cap / max(energy(cint0), 1e-6);
                float l_luma = dot(cint0, LUMA);
                if (cint0.b > 1.15 * max(cint0.r, cint0.g) && l_luma > 1e-5) {
                    cint0 = lerp(cint0, float3(1.02, 0.99, 0.94) * l_luma, is_sky0 ? 0.72 : 0.60);
                }
            }
            gs_gcell[idx_l * 2u] = float4(c0.xyz, w_int0);
            gs_gcell[idx_l * 2u + 1u] = float4(cint0, max_s0);
            gs_gmeta[idx_l] = float2(cw0, 4.0 * min(max(col0.a - 1.0, 0.0), 4.0));
            if (is_sky0) gs_sky_any[cur][z] = 1u;
            GroupMemoryBarrierWithGroupSync();
            if (valid) {
                if (gs_sky_any[cur][z] == 0u) {
                    [loop] for (uint k = zoff; k < kend; k++) {
                        float4 c = gs_gcell[k * 2u];
                        float4 icell = gs_gcell[k * 2u + 1u];
                        float2 meta = gs_gmeta[k];
                        float3 d = c.xyz - p;
                        float t2 = mad(d.z, d.z, mad(d.y, d.y, mad(d.x, d.x, r2q)));
                        float inv_dr = rcp(mad(r2q, 3.0, t2));
                        float3 inv_dir = d * (inv_dr * rsqrt(t2));
                        float s = 1.0 + meta.y * (r2q * inv_dr);
                        float w = c.w * inv_dr;
                        float3 L = icell.rgb * min(s, icell.a);
                        float3 wdir = c.w * inv_dir;
                        whole += w;
                        toward += wdir;
                        light += w * L;
                        red += L.r * wdir;
                        green += L.g * wdir;
                        blue += L.b * wdir;
                        sky_whole += meta.x * inv_dr;
                        sky_toward += meta.x * inv_dir;
                    }
                } else {
                    [loop] for (uint k = zoff; k < kend; k++) {
                        float4 c = gs_gcell[k * 2u];
                        float4 icell = gs_gcell[k * 2u + 1u];
                        float2 meta = gs_gmeta[k];
                        float3 d = c.xyz - p;
                        float t2 = mad(d.z, d.z, mad(d.y, d.y, mad(d.x, d.x, r2q)));
                        float inv_dr = rcp(mad(r2q, 3.0, t2));
                        float3 inv_dir = d * (inv_dr * rsqrt(t2));
                        float s = 1.0 + meta.y * (r2q * inv_dr);
                        float w = c.w * inv_dr;
                        float3 L = icell.rgb * min(s, icell.a);
                        float3 wdir = c.w * inv_dir;
                        whole += w;
                        toward += wdir;
                        light += w * L;
                        red += L.r * wdir;
                        green += L.g * wdir;
                        blue += L.b * wdir;
                        float w_raw = meta.x * inv_dr;
                        float3 raw_dir = meta.x * inv_dir;
                        sky_whole += w_raw;
                        sky_toward += raw_dir;
                        if (c.z > 900.0) {
                            sky_share_acc += w_raw;
                            sky_open += raw_dir;
                        }
                    }
                }
            }
            GroupMemoryBarrierWithGroupSync();
        }
    } else {
        // Mixed boundary workgroup: 256-cell cooperative batches across 8 Z-slices.
        [loop] for (uint base = 0u; base < bn; base += 256u, iter++) {
            uint cur = iter & 1u;
            uint nxt = cur ^ 1u;
            if (lane == 0u) gs_sky_any[nxt][z] = 0u;
            uint idx_l = zoff + lane;
            float4 c0 = cells[CELLS + 1 + base + idx_l];
            float4 col0 = cells[base + idx_l];
            bool is_sky0 = c0.z > 900.0;
            bool cell_int0 = (c0.w < 0.0) && !is_sky0;
            float cw0 = abs(c0.w);
            float w_ext0 = is_sky0 ? (cw0 * 0.04) : cw0;
            float w_int0 = is_sky0 ? (cw0 * 0.06) : (cell_int0 ? cw0 : (min(cw0, 45.0) * 0.35));
            gs_gcell[idx_l * 2u] = float4(c0.xyz, c0.w);
            gs_gcell[idx_l * 2u + 1u] = float4(col0.rgb, 4.0 * min(max(col0.a - 1.0, 0.0), 4.0));
            gs_gmeta[idx_l] = float2(w_ext0, w_int0);
            if (is_sky0) gs_sky_any[cur][z] = 1u;
            GroupMemoryBarrierWithGroupSync();
            if (valid) {
                bool has_sky = gs_sky_any[cur][z] != 0u;
                [loop] for (uint k = zoff; k < kend; k++) {
                    float4 c = gs_gcell[k * 2u];
                    float4 cell = gs_gcell[k * 2u + 1u];
                    float2 meta = gs_gmeta[k];
                    float3 d = c.xyz - p;
                    float t2 = mad(d.z, d.z, mad(d.y, d.y, mad(d.x, d.x, r2q)));
                    float inv_dr = rcp(mad(r2q, 3.0, t2));
                    float3 inv_dir = d * (inv_dr * rsqrt(t2));
                    float s = 1.0 + cell.a * (r2q * inv_dr);
                    float wm = p_int ? meta.y : meta.x;
                    float w = wm * inv_dr;
                    float3 L;
                    if (p_int) {
                        bool is_sky = has_sky && c.z > 900.0;
                        bool cell_int = (c.w < 0.0) && !is_sky;
                        float3 cint = cell.rgb;
                        float max_s = 1e9;
                        if (is_sky || !cell_int) {
                            max_s = ext_cap / max(energy(cint), 1e-6);
                            float l_luma = dot(cint, LUMA);
                            if (cint.b > 1.15 * max(cint.r, cint.g) && l_luma > 1e-5) {
                                cint = lerp(cint, float3(1.02, 0.99, 0.94) * l_luma, is_sky ? 0.72 : 0.60);
                            }
                        }
                        L = cint * min(s, max_s);
                    } else {
                        L = cell.rgb * s;
                    }
                    float3 wdir = wm * inv_dir;
                    whole += w;
                    toward += wdir;
                    light += w * L;
                    red += L.r * wdir;
                    green += L.g * wdir;
                    blue += L.b * wdir;
                    float cw = abs(c.w);
                    float w_raw = cw * inv_dr;
                    float3 raw_dir = cw * inv_dir;
                    sky_whole += w_raw;
                    sky_toward += raw_dir;
                    if (has_sky && c.z > 900.0) {
                        sky_share_acc += w_raw;
                        sky_open += raw_dir;
                    }
                }
            }
            GroupMemoryBarrierWithGroupSync();
        }
    }
#endif
    // 2-stage 4-way LDS reduction across Z-slices 0..3 reusing `gs_gcell`/`gs_gmeta`/`gs_gred`.
    // Non-strided `gs_gmeta[s]` / `gs_gmeta[128+s]` avoids 4-way LDS bank conflicts,
    // and pure-exterior (`has_int == 0`) skips `sky_whole`/`sky_toward` reduction via exact
    // linear identity applied once on `z == 0` after Stage 2.
    if (z >= 2u) {
        uint s = (z - 2u) * 64u + lane;
        gs_gcell[s] = float4(toward, whole);
        gs_gcell[128u + s] = float4(light, sky_share_acc);
        gs_gcell[256u + s] = float4(red, sky_whole);
        gs_gcell[384u + s] = float4(green, sky_open.x);
        gs_gred[s] = float4(blue, sky_open.y);
        if (has_int != 0u) {
            gs_gmeta[s] = sky_toward.xy;
            gs_gmeta[128u + s] = float2(sky_toward.z, sky_open.z);
        } else {
            gs_gmeta[128u + s] = float2(0.0, sky_open.z);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (z < 2u) {
        uint s = z * 64u + lane;
        float4 tw = gs_gcell[s];
        float4 ls = gs_gcell[128u + s];
        float4 rw = gs_gcell[256u + s];
        float4 gx = gs_gcell[384u + s];
        float4 by = gs_gred[s];
        float2 stz = gs_gmeta[128u + s];
        toward += tw.xyz;
        whole += tw.w;
        light += ls.xyz;
        sky_share_acc += ls.w;
        red += rw.xyz;
        green += gx.xyz;
        blue += by.xyz;
        sky_open += float3(gx.w, by.w, stz.y);
        if (has_int != 0u) {
            float2 stxy = gs_gmeta[s];
            sky_whole += rw.w;
            sky_toward += float3(stxy, stz.x);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    // Stage 2: Z-slice 1 -> Z-slice 0 (loop-free!); concurrently Z-slice 2
    // preloads up to 32 local lights into idle `gs_gred[0..64]` for fused `add_lights`.
    if (z == 1u) {
        gs_gcell[lane] = float4(toward, whole);
        gs_gcell[64u + lane] = float4(light, sky_share_acc);
        gs_gcell[256u + lane] = float4(red, sky_whole);
        gs_gcell[320u + lane] = float4(green, sky_open.x);
        gs_gcell[128u + lane] = float4(blue, sky_open.y);
        if (has_int != 0u) {
            gs_gmeta[lane] = sky_toward.xy;
            gs_gmeta[64u + lane] = float2(sky_toward.z, sky_open.z);
        } else {
            gs_gmeta[64u + lane] = float2(0.0, sky_open.z);
        }
    } else if (z == 2u && lane < gs_gnlights) {
        uint off = EXTRA_LIGHTS + lane * 32u;
        gs_gred[lane] = asfloat(extra.Load4(off));
        gs_gred[32u + lane] = asfloat(extra.Load4(off + 16u));
    }
    GroupMemoryBarrierWithGroupSync();
#if defined(SM66) && defined(HAS_WAVE64)
    uint ax_out = WaveReadLaneFirst(gid.x) * 16u + (lane & 15u);
    uint ay_out = WaveReadLaneFirst(gid.y) * 4u + (lane >> 4u);
    if (z != 0u || ax_out >= PX || ay_out >= PY) return;
#else
    if (z != 0u || !valid) return;
#endif
    {
        float4 tw = gs_gcell[lane];
        float4 ls = gs_gcell[64u + lane];
        float4 rw = gs_gcell[256u + lane];
        float4 gx = gs_gcell[320u + lane];
        float4 by = gs_gcell[128u + lane];
        float2 stz = gs_gmeta[64u + lane];
        toward += tw.xyz;
        whole += tw.w;
        light += ls.xyz;
        sky_share_acc += ls.w;
        red += rw.xyz;
        green += gx.xyz;
        blue += by.xyz;
        sky_open += float3(gx.w, by.w, stz.y);
        if (has_int != 0u) {
            float2 stxy = gs_gmeta[lane];
            sky_whole += rw.w;
            sky_toward += float3(stxy, stz.x);
        }
    }
    if (has_int == 0u) {
        sky_share_acc *= 25.0;
        sky_open *= 25.0;
        sky_whole = whole + 0.96 * sky_share_acc;
        sky_toward = toward + 0.96 * sky_open;
    }
    float scale = p_int ? gs_gint_scale : gs_gscale;
    whole = max(whole, 1e-6);
    toward *= rcp(whole);
    whole /= scale;
    float inv_whole = rcp(whole);
    light *= inv_whole;
    if (p_int) {
        light = max(light, gs_gint_base * 0.65);
    }
    float4 out_r = float4(red * inv_whole - light.r * toward, light.r);
    float4 out_g = float4(green * inv_whole - light.g * toward, light.g);
    float4 out_b = float4(blue * inv_whole - light.b * toward, light.b);
#if defined(SM66) && defined(HAS_WAVE64)
    uint idx = ay_out * PX + ax_out;
#else
    uint idx = at.y * PX + at.x;
#endif
    sky_whole = max(sky_whole, 1e-6);
    float inv_sky = rcp(sky_whole);
    float sh = sky_share_acc * inv_sky;
    sky[idx] = float4(sky_open * inv_sky - sh * (sky_toward * inv_sky), sh);
    // Fused local-light injection (identical to `add_lights` without a second
    // dispatch, UAV barrier, or `points` RMW).
    uint nlights = gs_gnlights;
    if (nlights > 0u && p.z <= 900.0) {
        float interior_v = gs_gp[lane].w;
        bool has_st = gs_gstencil_ready != 0u;
        uint int_mask = gs_gal_int_mask;
        uint ext_mask = gs_gal_ext_mask;
        float3 add_rgb = 0;
        float3 add_r = 0, add_g = 0, add_b = 0;
        for (uint i = 0u; i < nlights; i++) {
            uint bit = 1u << i;
            float zone_w = 1.0;
            if (has_st) {
                if ((int_mask & bit) != 0u) zone_w *= interior_v;
                if ((ext_mask & bit) != 0u) zone_w *= (1.0 - interior_v);
                if (zone_w <= 0.01) continue;
            }
            float4 lp = gs_gred[i];
            float4 lc = gs_gred[32u + i];
            float3 d = lp.xyz - p;
            float dd = dot(d, d);
            float fall = saturate(1.0 - dd * lc.w);
            fall *= fall;
            if (fall <= 1e-4) continue;
            float atten = zone_w * fall * rcp(1.0 + dd * 0.5);
            float3 dir = d * rsqrt(dd + 0.25);
            float3 contrib = lc.rgb * atten;
            add_rgb += contrib;
            add_r += contrib.r * dir;
            add_g += contrib.g * dir;
            add_b += contrib.b * dir;
        }
        float gain = asfloat(extra_u) * 0.18;
        add_rgb *= gain;
        add_r *= gain;
        add_g *= gain;
        add_b *= gain;
        float add_luma = dot(add_rgb, LUMA);
        if (add_luma > 1e-6) {
            float base_luma = (has_st && interior_v > 0.5)
                ? gs_gint_base_l
                : max(dot(cells[CELLS].rgb, LUMA), 0.01);
            float cap = 2.0 * base_luma + 0.04;
            if (add_luma > cap) {
                float k = cap / add_luma;
                add_rgb *= k;
                add_r *= k;
                add_g *= k;
                add_b *= k;
            }
            out_r += float4(add_r, add_rgb.r);
            out_g += float4(add_g, add_rgb.g);
            out_b += float4(add_b, add_rgb.b);
        }
    }
    uint at0 = idx * 3u;
    points[at0] = out_r;
    points[at0 + 1u] = out_g;
    points[at0 + 2u] = out_b;
}
#endif

#ifdef TALLY_RAW
// Pre-temporal diffuse tally: reads current-frame un-temporalized probe
// radiance (`RAW_LIGHT`) and exact Scene Stencil `(0, 464)` (when `extra_u & 1`).
// Excludes interior pixels (`stencil & 8`) from the global exterior median
// (`TITLE_AT`) so indoor sky-miss leaks or bright lamps never make rooms look
// outdoors, while accurately tracking true exterior sunlight through doorways.
Texture2D<float3> raw_light : register(t1);
Texture2D<uint2> stencil_tex : register(t2);
groupshared uint gs_rbins[BINS];

uint octave(float l) {
    return l < exp2(-16.0) ? 0u : uint(clamp(floor(log2(l)) + 17.0, 1.0, BINS - 1.0));
}

[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void tally_raw(uint3 at : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi < BINS) gs_rbins[gi] = 0u;
    GroupMemoryBarrierWithGroupSync();
    bool has_stencil = (extra_u & 1u) != 0u;
    if (at.x < PX && at.y < PY) {
        float2 size = float2(width, height);
        float2 cell = size / float2(PX, PY);
        float lsum = 0.0, lmax = 0.0, zsum = 0.0;
        uint valid = 0u, int_cnt = 0u;
        for (uint k = 0u; k < 4u; k++) {
            int2 p = clamp(int2((float2(at.xy) + float2(k & 1u, k >> 1u) * 0.5 + 0.25) * cell), int2(0, 0), int2(size) - 1);
            float z = seen(p, size).z;
            if (z > 900.0) continue;
            bool is_int = has_stencil && ((stencil_tex.Load(int3(p, 0)).g & 8u) != 0u);
            if (is_int) int_cnt += 1u;
            float3 c = max(raw_light.Load(int3(p, 0)), 0.0);
            if (!ok3(c) || garbage(c)) continue;
            float l = dot(c, LUMA);
            lsum += l;
            lmax = max(lmax, l);
            zsum += z;
            valid += 1u;
            if (!is_int) {
                uint ignored;
                InterlockedAdd(gs_rbins[octave(l)], 1u, ignored);
            }
        }
        float local_l = valid >= 3u ? (lsum - lmax) / float(valid - 1u) : (valid > 0u ? lsum / float(valid) : 0.0);
        float local_z = valid > 0u ? zsum / float(valid) : 1000.0;
        float int_frac = valid > 0u ? float(int_cnt) / float(valid) : 0.0;
        sky[LOCAL_RAW + at.y * PX + at.x] = float4(local_l, float(valid), local_z, int_frac);
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi < BINS) {
        uint cnt = gs_rbins[gi];
        if (cnt > 0u) {
            uint ignored;
            stats.InterlockedAdd(TALLY + 4u * gi, cnt, ignored);
        }
    }
}
#endif

#ifdef PROBE_RAYMISS
// Source-level ScreenProbe ray-miss stand-in right after `CS_ScreenProbe_RayMiss`:
// replaces missed rays on interior probes (`cached_interior_at > 0.5`) with
// directional room bounce from our 160x90 SH field BEFORE `Inject`, `Prefilter`,
// `SpatialFilter`, `Upscale`, and `TemporalResolve`, stopping sky-blue diffuse/
// rough-specular GI leaks and sun-disk white fireflies at the source!
ByteAddressBuffer probe_headers : register(t0);
Buffer<uint> probe_raydirs : register(t1);
ByteAddressBuffer view_buf : register(t2);
RWBuffer<uint> probe_rad : register(u0);
RWBuffer<float> probe_dist : register(u6);
groupshared CamFrame gs_pcf;
groupshared float gs_sky_cap;
groupshared uint gs_max_rays;
groupshared float3 gs_proom_base;
groupshared uint gs_pvalid;
groupshared float gs_pinterior;
groupshared float4 gs_psr;
groupshared float4 gs_psg;
groupshared float4 gs_psb;
groupshared float4 gs_pso;

#if defined(SM66) && defined(HAS_WAVE64)
[WaveSize(64)]
[RootSignature(RS_EXT)]
[numthreads(64, 1, 1)]
void clean_probe_raymiss(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint gi : SV_GroupIndex) {
    // Wave64 SGPR-broadcast path (zero LDS, zero barriers): defers `decode_view288`,
    // `room_bounce_base`, and `points`/`sky` loads strictly behind interior probes
    // that actually have at least one missed ray.
    uint max_rays = 0u;
    uint pvalid_u = 0u;
    float interior = 0.0;
    float sky_cap = 20.0;
    float2 probe_uv = float2(0.0, 0.0);
    if (gi == 0u) {
        uint rad_len = 0u, dist_len = 0u, dir_len = 0u, hdr_bytes = 0u;
        probe_rad.GetDimensions(rad_len);
        probe_dist.GetDimensions(dist_len);
        probe_raydirs.GetDimensions(dir_len);
        probe_headers.GetDimensions(hdr_bytes);
        uint hdr_rays = (hdr_bytes / 12u) << 7u;
        max_rays = min(min(extra_u, rad_len), min(dist_len, min(dir_len, hdr_rays)));
        if ((gid.x * 64u) < max_rays) {
            float4 day = daylight_reference();
            float se = day.w > 0.0 ? day.w : 4.0;
            sky_cap = clamp(5.0 * se, 2.5, 32.0);
            uint probe_idx = gid.x >> 1u;
            uint3 hdr = probe_headers.Load3(probe_idx * 12u);
            uint px = hdr.x & 0x1fffu;
            uint py = (hdr.x >> 13u) & 0x1fffu;
            float probe_z = asfloat(hdr.y);
            bool valid_probe = px < width && py < height && ok1(probe_z) && probe_z > 0.01 && probe_z <= 900.0;
            pvalid_u = valid_probe ? 1u : 0u;
            if (valid_probe) {
                probe_uv = (float2(px, py) + 0.5) / float2(width, height);
                uint zf = zone_flags_3x3(int2(probe_uv * float2(CACHED_W, CACHED_H)));
                interior = smooth_interior_fast(probe_uv, probe_z, zf);
            }
        }
    }
    max_rays = WaveReadLaneFirst(max_rays);
    uint ray_idx = at.x;
    if (ray_idx >= max_rays) return;

    sky_cap = WaveReadLaneFirst(sky_cap);
    bool valid_probe = WaveReadLaneFirst(pvalid_u) != 0u;
    interior = WaveReadLaneFirst(interior);

    float dist = probe_dist[ray_idx];
    uint packed_rad = probe_rad[ray_idx];
    float3 rad = unpack(packed_rad);
    bool bad = garbage_r9(rad);
    float has = bad ? 0.0 : energy(rad);
    bool is_hit = ok1(dist) && dist > 0.0 && dist < 50.0;

    float3 proom_base = float3(0.0, 0.0, 0.0);
    if (valid_probe && interior > 0.25) {
        if (gi == 0u) {
            proom_base = room_bounce_base();
        }
        proom_base = WaveReadLaneFirst(proom_base);
    }

    float hit_cap = interior > 0.35
        ? lerp(sky_cap, max(12.0 * energy(proom_base), 5.0), smoothstep(0.35, 0.70, interior))
        : sky_cap * 1.25;
    float hit_knee = hit_cap * 0.5;

    if (is_hit) {
        if (bad) {
            probe_rad[ray_idx] = 0u;
            return;
        }
        if (has > hit_knee) {
            float excess = has - hit_knee;
            float compressed = hit_knee + (hit_cap - hit_knee) * (excess / (excess + (hit_cap - hit_knee)));
            probe_rad[ray_idx] = pack(rad * (compressed / max(has, 1e-6)));
        }
        return;
    }

    if (!valid_probe || interior <= 0.25) {
        if (bad) {
            probe_rad[ray_idx] = 0u;
        } else if (has > sky_cap) {
            probe_rad[ray_idx] = pack(rad * (sky_cap / max(has, 1e-6)));
        }
        return;
    }

    // Only interior probes with at least one missed ray reach here: load CamFrame & SH once on lane 0!
    CamFrame cf = (CamFrame)0;
    float4 sr = 0, sg = 0, sb = 0, so = 0;
    uint active_lane = WaveReadLaneFirst(gi);
    if (gi == active_lane) {
        cf = decode_view288(view_buf);
        float2 uv0 = WaveReadLaneFirst(probe_uv);
        int2 pt = clamp(int2(uv0 * float2(PX, PY)), int2(0, 0), int2(PX - 1, PY - 1));
        uint q = uint(pt.y * PX + pt.x);
        uint at0 = q * 3u;
        sr = points[at0];
        sg = points[at0 + 1u];
        sb = points[at0 + 2u];
        so = sky[q];
    }
    cf.right = WaveReadLaneFirst(cf.right);
    cf.up = WaveReadLaneFirst(cf.up);
    cf.forward = WaveReadLaneFirst(cf.forward);
    cf.valid = WaveReadLaneFirst(cf.valid ? 1u : 0u) != 0u;
    sr = WaveReadLaneFirst(sr);
    sg = WaveReadLaneFirst(sg);
    sb = WaveReadLaneFirst(sb);
    so = WaveReadLaneFirst(so);

    float3 r_ws = decode_oct13_ws(probe_raydirs[ray_idx]);
    float3 r_vs = cf.valid ? world_dir_to_view(cf, r_ws) : float3(0, 0, 1);

    float3 all = max(float3(sr.w, sg.w, sb.w), 0.0);
    float3 room_dir = all + 1.2 * float3(dot(sr.xyz, r_vs), dot(sg.xyz, r_vs), dot(sb.xyz, r_vs));
    room_dir = clamp(room_dir, 0.2 * all, 2.5 * all);
    float3 room_rad = lerp(room_dir, proom_base, 0.45) * max(level, 0.65);

    float near_open = saturate(so.w + 2.0 * dot(so.xyz, r_vs));
    float window_open = saturate((near_open - 0.14) * 2.5);
    float indoor_sky_cap = min(sky_cap, max(5.0 * energy(proom_base), 2.5));
    float3 sky_clamped = bad ? room_rad : (has > indoor_sky_cap ? rad * (indoor_sky_cap / has) : rad);
    float sc_luma = dot(sky_clamped, LUMA);
    if (is_sky_tinted(sky_clamped) && sc_luma > 1e-5) {
        sky_clamped = lerp(sky_clamped, float3(1.02, 0.99, 0.94) * sc_luma, 0.55);
    }
    float3 replacement = lerp(room_rad, sky_clamped, window_open * 0.52);
    float3 out_rad = lerp(sky_clamped, replacement, smoothstep(0.25, 0.72, interior));

    probe_rad[ray_idx] = pack(out_rad);
    if (interior > 0.5 && window_open < 0.45) {
        probe_dist[ray_idx] = 4.0;
    }
}
#else
[RootSignature(RS_EXT)]
[numthreads(64, 1, 1)]
void clean_probe_raymiss(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint gi : SV_GroupIndex) {
    if (gi == 0u) {
        gs_pcf = decode_view288(view_buf);
        gs_proom_base = room_bounce_base();
        float4 day = daylight_reference();
        float se = day.w > 0.0 ? day.w : 4.0;
        gs_sky_cap = clamp(5.0 * se, 2.5, 32.0);
        uint rad_len = 0u, dist_len = 0u, dir_len = 0u, hdr_bytes = 0u;
        probe_rad.GetDimensions(rad_len);
        probe_dist.GetDimensions(dist_len);
        probe_raydirs.GetDimensions(dir_len);
        probe_headers.GetDimensions(hdr_bytes);
        uint hdr_rays = (hdr_bytes / 12u) << 7u;
        uint max_rays = min(min(extra_u, rad_len), min(dist_len, min(dir_len, hdr_rays)));
        gs_max_rays = max_rays;
        // All 64 threads in this workgroup belong to the same probe (`128` rays/probe).
        gs_pvalid = 0u;
        gs_pinterior = 0.0;
        if ((gid.x * 64u) < max_rays) {
            uint probe_idx = gid.x >> 1u;
            uint3 hdr = probe_headers.Load3(probe_idx * 12u);
            uint px = hdr.x & 0x1fffu;
            uint py = (hdr.x >> 13u) & 0x1fffu;
            float probe_z = asfloat(hdr.y);
            bool valid_probe = px < width && py < height && ok1(probe_z) && probe_z > 0.01 && probe_z <= 900.0;
            gs_pvalid = valid_probe ? 1u : 0u;
            if (valid_probe) {
                float2 uv = (float2(px, py) + 0.5) / float2(width, height);
                uint zf = zone_flags_3x3(int2(uv * float2(CACHED_W, CACHED_H)));
                float interior = smooth_interior_fast(uv, probe_z, zf);
                gs_pinterior = interior;
                if (interior > 0.25) {
                    int2 pt = clamp(int2(uv * float2(PX, PY)), int2(0, 0), int2(PX - 1, PY - 1));
                    uint q = uint(pt.y * PX + pt.x);
                    uint at0 = q * 3u;
                    gs_psr = points[at0];
                    gs_psg = points[at0 + 1u];
                    gs_psb = points[at0 + 2u];
                    gs_pso = sky[q];
                }
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();
    uint ray_idx = at.x;
    if (ray_idx >= gs_max_rays) return;

    float dist = probe_dist[ray_idx];
    uint packed_rad = probe_rad[ray_idx];
    float3 rad = unpack(packed_rad);
    bool bad = garbage_r9(rad);
    float has = bad ? 0.0 : energy(rad);

    bool valid_probe = gs_pvalid != 0u;
    float interior = gs_pinterior;

    if (ok1(dist) && dist > 0.0 && dist < 50.0) {
        if (bad) {
            probe_rad[ray_idx] = 0u;
            return;
        }
        float hit_cap = interior > 0.35
            ? lerp(gs_sky_cap, max(12.0 * energy(gs_proom_base), 5.0), smoothstep(0.35, 0.70, interior))
            : gs_sky_cap * 1.25;
        float hit_knee = hit_cap * 0.5;
        if (has > hit_knee) {
            float excess = has - hit_knee;
            float compressed = hit_knee + (hit_cap - hit_knee) * (excess / (excess + (hit_cap - hit_knee)));
            probe_rad[ray_idx] = pack(rad * (compressed / max(has, 1e-6)));
        }
        return;
    }

    if (!valid_probe) {
        if (bad || has > gs_sky_cap) {
            probe_rad[ray_idx] = bad ? 0u : pack(rad * (gs_sky_cap / max(has, 1e-6)));
        }
        return;
    }

    if (interior <= 0.25) {
        if (bad) {
            probe_rad[ray_idx] = 0u;
        } else if (has > gs_sky_cap) {
            probe_rad[ray_idx] = pack(rad * (gs_sky_cap / has));
        }
        return;
    }

    CamFrame cf = gs_pcf;
    float3 r_ws = decode_oct13_ws(probe_raydirs[ray_idx]);
    float3 r_vs = cf.valid ? world_dir_to_view(cf, r_ws) : float3(0, 0, 1);

    float4 sr = gs_psr;
    float4 sg = gs_psg;
    float4 sb = gs_psb;
    float4 so = gs_pso;

    float3 all = max(float3(sr.w, sg.w, sb.w), 0.0);
    float3 room_dir = all + 1.2 * float3(dot(sr.xyz, r_vs), dot(sg.xyz, r_vs), dot(sb.xyz, r_vs));
    room_dir = clamp(room_dir, 0.2 * all, 2.5 * all);
    float3 room_rad = lerp(room_dir, gs_proom_base, 0.45) * max(level, 0.65);

    float near_open = saturate(so.w + 2.0 * dot(so.xyz, r_vs));
    float window_open = saturate((near_open - 0.14) * 2.5);
    float indoor_sky_cap = min(gs_sky_cap, max(5.0 * energy(gs_proom_base), 2.5));
    float3 sky_clamped = bad ? room_rad : (has > indoor_sky_cap ? rad * (indoor_sky_cap / has) : rad);
    float sc_luma = dot(sky_clamped, LUMA);
    if (is_sky_tinted(sky_clamped) && sc_luma > 1e-5) {
        sky_clamped = lerp(sky_clamped, float3(1.02, 0.99, 0.94) * sc_luma, 0.55);
    }
    float3 replacement = lerp(room_rad, sky_clamped, window_open * 0.52);
    float3 out_rad = lerp(sky_clamped, replacement, smoothstep(0.25, 0.72, interior));

    probe_rad[ray_idx] = pack(out_rad);
    if (interior > 0.5 && window_open < 0.45) {
        probe_dist[ray_idx] = 4.0;
    }
}
#endif
#endif

#ifdef RAISE_EXT
// Full-resolution Diffuse GI + Rough-Surface Specular GI stand-in right after
// `CS_ScreenProbes_TemporalResolve*`:
// - Exact current-frame Scene Stencil `(0, 464)` bit 3 (`0x08`) = IS_INTERIOR,
//   blended smoothly across same-depth open doorways via `smooth_interior_at`
// - Exact current-frame GBuffer World Normal `(1, 16)` (12+12-bit octahedral)
// - Race-free 10x10 groupshared 3x3 `hi3` firefly suppressor on BOTH diffuse
//   GI (`u0`) AND rough-specular GI (`u6`) eliminating 1-3 px white star dots
//   (elided completely via exact `WaveActiveMin`/`Max` bound on ~95%+ of tiles!)
// - 2-ring multi-radius horizon-based contact + corner AO
// - Clean indoor sky-blue removal, albedo-compensated warm multi-bounce fill,
//   and bounded indoor window-reflection ceiling
Texture2D<uint2> stencil_tex : register(t1);
Texture2D<float4> gbuf_normal : register(t2);
RWTexture2D<uint> light : register(u0);
RWTexture2D<uint> rough_spec : register(u6);
#if !(defined(SM66) && defined(HAS_WAVE64))
groupshared uint gs_any_active;
groupshared uint gs_need_dhalo;
groupshared uint gs_need_shalo;
groupshared CamFrame gs_rcam;
groupshared float3 gs_room_base;
groupshared float gs_typical;
groupshared float gs_ramp;
groupshared float gs_ext_firefly_cap;
groupshared uint gs_zone_flags;
groupshared uint gs_use_grid_z;
groupshared int2 gs_pt_min;
groupshared uint gs_pt_fit;
#endif
groupshared float4 gs_pt0[16];
groupshared float4 gs_pt1[16];
groupshared float4 gs_pt2[16];
groupshared float4 gs_psky[16];
groupshared float gs_ptz[16];
groupshared float gs_dluma[100];
groupshared float gs_sluma[100];
groupshared uint gs_sp_u[64];
groupshared uint gs_px_flags[64];

// Precomputed golden-angle spiral taps for 2-ring horizon AO (single sincos
// rotation per pixel instead of 12x cos/sin/sqrt). Split into two static
// constant arrays (5 contact taps + 7 room taps) so FXC/DXC compiles them to
// inline immediates with zero dynamic ICB indexing and zero per-tap branches.
static const float2 AO_TAPS_C[5] = {
    float2( 0.316227766,  0.000000000),
    float2(-0.403873483,  0.369981364),
    float2( 0.061818999, -0.704399327),
    float2( 0.509056931,  0.663973675),
    float2(-0.934181389, -0.165242649)
};
static const float2 AO_TAPS_R[7] = {
    float2( 0.225502923, -0.143446865),
    float2(-0.120172826,  0.447039379),
    float2(-0.275445484, -0.530351433),
    float2( 0.664200904,  0.242563721),
    float2(-0.741124591,  0.305927251),
    float2( 0.375697475, -0.802848487),
    float2( 0.288399471,  0.919454824)
};

// 2-ring horizon-based AO: 5 tight contact taps (0.35 * radius) + 7 room
// corner taps (1.0 * radius) using the exact surface normal.
float compute_ao(int2 p, float2 size, float3 c, float3 n, float noise, float px) {
    if (strength <= 0.0 || px < 1.5 || c.z >= 400.0) return 1.0;
    float r_contact = max(radius * 0.35, 0.12);
    float inv_rc2 = rcp(r_contact * r_contact);
    float px_c = clamp(px * 0.35, 1.5, 42.0);
    float bias = 0.002 * c.z + 0.003;
    float sp, cp;
    sincos(noise * 6.2831853, sp, cp);
    float ty_ih = tan_y * rcp(size.y);
    float uvs = 2.0 * ty_ih;
    float uvb_x = (1.0 - size.x) * ty_ih;
    float uvb_y = tan_y - ty_ih;
    float2 fp = float2(p);
    float2 flim = size - 1.0;
    float2 c_rot = float2(cp, sp) * px_c;
    float occ_c = 0.0;
    float inv_rr2 = rcp(radius * radius);
    float2 r_rot = float2(cp, sp) * px;
    float bias_r = bias * 1.5;
    float occ_r = 0.0;
#if defined(SM66) && defined(HAS_WAVE64)
    // 3x4 batched loop with float-coord clamping (saves 24 `v_cvt_f32_i32`/px):
    // 4 overlapped `depth.Load()` in flight per iteration keeps peak VGPRs <= 60
    // (12 waves/SIMD on gfx1201 Wave64) with zero scratch and zero s_nop 6.
    uint nb = ((width | height) != 0u) ? 3u : 0u;
    [loop] for (uint b = 0u; b < nb; b++) {
        [unroll] for (uint k = 0u; k < 4u; k++) {
            uint idx = b * 4u + k;
            bool is_c = idx < 5u;
            float2 tap = is_c ? AO_TAPS_C[min(idx, 4u)] : AO_TAPS_R[min(idx - 5u, 6u)];
            float2 rot = is_c ? c_rot : r_rot;
            float2 o = float2(tap.x * rot.x - tap.y * rot.y, tap.x * rot.y + tap.y * rot.x);
            float2 qf = clamp(fp + round(o), 0.0, flim);
            float qz = min(near * rcp(max(depth.Load(int3(int2(qf), 0)), 1e-7)), 1000.0);
            float3 v = float3((qf.x * uvs + uvb_x) * qz, (uvb_y - qf.y * uvs) * qz, qz) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - (is_c ? bias : bias_r);
            float term = max(over, 0.0) * rsqrt(vv + 1e-6) * saturate(1.0 - vv * (is_c ? inv_rc2 : inv_rr2));
            if (is_c) occ_c += term; else occ_r += term;
        }
    }
#else
    int2 max_p = int2(size) - 1;
    [unroll] for (uint i = 0u; i < 5u; i++) {
        float2 tap = AO_TAPS_C[i];
        float2 o = float2(tap.x * c_rot.x - tap.y * c_rot.y, tap.x * c_rot.y + tap.y * c_rot.x);
        int2 q = clamp(p + int2(round(o)), int2(0, 0), max_p);
        float qz = min(near * rcp(max(depth.Load(int3(q, 0)), 1e-7)), 1000.0);
        float3 v = float3((float(q.x) * uvs + uvb_x) * qz, (uvb_y - float(q.y) * uvs) * qz, qz) - c;
        float vv = dot(v, v);
        float over = dot(v, n) - bias;
        occ_c += max(over, 0.0) * rsqrt(vv + 1e-6) * saturate(1.0 - vv * inv_rc2);
    }
    [unroll] for (uint j = 0u; j < 7u; j++) {
        float2 tap = AO_TAPS_R[j];
        float2 o = float2(tap.x * r_rot.x - tap.y * r_rot.y, tap.x * r_rot.y + tap.y * r_rot.x);
        int2 q = clamp(p + int2(round(o)), int2(0, 0), max_p);
        float qz = min(near * rcp(max(depth.Load(int3(q, 0)), 1e-7)), 1000.0);
        float3 v = float3((float(q.x) * uvs + uvb_x) * qz, (uvb_y - float(q.y) * uvs) * qz, qz) - c;
        float vv = dot(v, v);
        float over = dot(v, n) - bias_r;
        occ_r += max(over, 0.0) * rsqrt(vv + 1e-6) * saturate(1.0 - vv * inv_rr2);
    }
#endif
    return saturate(1.0 - strength * 2.15 * ((0.45 * 0.2) * occ_c + (0.55 / 7.0) * occ_r));
}

// 3rd-brightest of the 8 surrounding neighbors in a 10x10 groupshared tile:
// exact 31-op min/max selection network (23% fewer ops than naive 40-op loop)
// eliminates isolated 1-3 px firefly clusters while preserving thin lines.
#define HI3_INSERT(v) { float _a = max(m1, v), _b = min(m1, v); float _c = max(m2, _b), _d = min(m2, _b); m1 = _a; m2 = _c; m3 = max(m3, _d); }

float tile_hi3_diffuse(uint2 gtid) {
    uint r0 = gtid.y * 10u + gtid.x;
    uint r1 = r0 + 10u;
    uint r2 = r0 + 20u;
    float v0 = gs_dluma[r0], v1 = gs_dluma[r0 + 1u], v2 = gs_dluma[r0 + 2u];
    float m1 = max(v0, v1), m2 = min(v0, v1);
    float _t = max(m1, v2), _l = min(m1, v2);
    float m3 = min(m2, _l); m2 = max(m2, _l); m1 = _t;
    HI3_INSERT(gs_dluma[r1]);
    HI3_INSERT(gs_dluma[r1 + 2u]);
    HI3_INSERT(gs_dluma[r2]);
    HI3_INSERT(gs_dluma[r2 + 1u]);
    HI3_INSERT(gs_dluma[r2 + 2u]);
    return m3;
}

float tile_hi3_spec(uint2 gtid) {
    uint r0 = gtid.y * 10u + gtid.x;
    uint r1 = r0 + 10u;
    uint r2 = r0 + 20u;
    float v0 = gs_sluma[r0], v1 = gs_sluma[r0 + 1u], v2 = gs_sluma[r0 + 2u];
    float m1 = max(v0, v1), m2 = min(v0, v1);
    float _t = max(m1, v2), _l = min(m1, v2);
    float m3 = min(m2, _l); m2 = max(m2, _l); m1 = _t;
    HI3_INSERT(gs_sluma[r1]);
    HI3_INSERT(gs_sluma[r1 + 2u]);
    HI3_INSERT(gs_sluma[r2]);
    HI3_INSERT(gs_sluma[r2 + 1u]);
    HI3_INSERT(gs_sluma[r2 + 2u]);
    return m3;
}
#undef HI3_INSERT

float3 suppress_firefly_hi3_cap(float3 center, float hi3, float int_w, bool is_spec, float ext_ff_cap, out bool clipped) {
    clipped = false;
    float ce = energy(center);
    float min_e = is_spec ? 0.03 : 0.04;
    if (ce < min_e) return center;
    float cap_int = is_spec ? (2.0 * hi3 + 0.025) : (2.1 * hi3 + 0.035);
    float cap_ext = is_spec ? (3.0 * hi3 + 0.14) : (2.8 * hi3 + 0.14);
    float cap = min(lerp(cap_ext, cap_int, int_w), ext_ff_cap);
    if (ce > cap) {
        clipped = true;
        return center * (cap / max(ce, 1e-6));
    }
    return center;
}

#if defined(SM66) && defined(HAS_WAVE64)
CamFrame load_cam_wave_first() {
#ifdef RO_STATS
    float4 a = asfloat(extra.Load4(0));
    float4 b = asfloat(extra.Load4(16));
    float4 c = asfloat(extra.Load4(32));
    float4 d = asfloat(extra.Load4(48));
    uint mv = extra.Load(72u);
    CamFrame cf;
    cf.pos = a.xyz; cf.near_z = a.w;
    cf.right = b.xyz; cf.tan_x = b.w;
    cf.up = c.xyz; cf.tan_y = c.w;
    cf.forward = d.xyz; cf.far_z = d.w;
    cf.valid = mv != 0u;
    return cf;
#else
    float4 a = 0, b = 0, c = 0, d = 0;
    uint mv = 0u;
    if (WaveIsFirstLane()) {
        a = asfloat(extra.Load4(0));
        b = asfloat(extra.Load4(16));
        c = asfloat(extra.Load4(32));
        d = asfloat(extra.Load4(48));
        mv = extra.Load(72u);
    }
    CamFrame cf;
    cf.pos = WaveReadLaneFirst(a.xyz); cf.near_z = WaveReadLaneFirst(a.w);
    cf.right = WaveReadLaneFirst(b.xyz); cf.tan_x = WaveReadLaneFirst(b.w);
    cf.up = WaveReadLaneFirst(c.xyz); cf.tan_y = WaveReadLaneFirst(c.w);
    cf.forward = WaveReadLaneFirst(d.xyz); cf.far_z = WaveReadLaneFirst(d.w);
    cf.valid = WaveReadLaneFirst(mv) != 0u;
    return cf;
#endif
}

[WaveSize(64)]
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void raise_ext(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    // Bijective 2x2 quad-swizzled local coordinates inside the 8x8 tile:
    // consecutive 4-lane quads {4q..4q+3} map to exact 2x2 pixel blocks so
    // `QuadReadAcrossX/Y/Diagonal` read 3 distinct 8-connected neighbors of
    // every pixel (improving 2D L0 locality and giving a strictly exact
    // per-pixel `hi3(p)` lower bound without 64-lane reductions or LDS).
    uint qid = gi >> 2u;
    uint2 gxy = uint2(((qid & 3u) << 1u) | (gi & 1u), ((qid >> 2u) << 1u) | ((gi >> 1u) & 1u));
    int2 tile_p0 = int2(gid.xy) * 8;
    bool has_stencil = (extra_u & 1u) != 0u;
    bool has_normal = (extra_u & 2u) != 0u;
    bool has_rough_spec = (extra_u & 4u) != 0u;
    float2 size = float2(width, height);
    int2 lim = int2(max(width, 1u) - 1u, max(height, 1u) - 1u);
    int2 p = tile_p0 + int2(gxy);
    int2 p_clamped = clamp(p, int2(0, 0), lim);
    bool in_bounds = uint(p.x) < width && uint(p.y) < height;
    float cz = in_bounds ? seen_z(p, size) : 1000.0;
    bool active = in_bounds && cz <= 900.0;
    // Zero-LDS, zero-UAV sky early-exit BEFORE touching metadata, light, or points.
    if (!WaveActiveAnyTrue(active)) return;

    // Issue diffuse `light`, `stencil_tex`, and `rough_spec` loads BEFORE tile
    // metadata (unconditional uniform-predicated loads so all 3 VRAM fetches
    // overlap in flight with scalar metadata loads and zero mid-group `s_wait`).
    uint light_u = light[p_clamped];
    uint st_g = has_stencil ? stencil_tex.Load(int3(p_clamped, 0)).g : 0u;
    uint sp_u_init = (has_rough_spec && constant <= 0.0) ? rough_spec[p_clamped] : 0u;

    bool use_grid_z = extra.Load(EXTRA_GRID_Z_DIM) == (width | (height << 16u));
    float3 room_base = 0;
    float ramp = 1.0;
    float typical_tile = 0.0;
    float ext_ff_cap = 28.0;
    float4 meta = sky[FRAME_CACHE_META];
    if (meta.y == 1.0) {
        float4 rm = sky[FRAME_CACHE_ROOM];
        float4 mc = sky[FRAME_CACHE_MISC];
        room_base = rm.rgb;
        ext_ff_cap = rm.w;
        ramp = mc.x;
        typical_tile = mc.y;
    } else {
        float4 day = daylight_reference();
        room_base = room_bounce_base_with_day(day);
        ramp = fresh > 0.0 ? saturate(cells[CELLS].a / fresh) : 1.0;
        typical_tile = title_light() * ramp;
        ext_ff_cap = day.w > 0.0 ? clamp(7.0 * day.w, 8.0, 36.0) : 28.0;
    }
    int2 c_mid = int2(((float2(WaveReadLaneFirst(gid.x), WaveReadLaneFirst(gid.y)) * 8.0 + 4.0) / size) * float2(CACHED_W, CACHED_H));
    uint zone_flags = has_stencil ? zone_flags_3x3(c_mid) : 0u;
    bool px_int_init = active && ((st_g & 8u) != 0u);

    float3 raw_was = unpack(light_u);
    bool is_bad = garbage_r9(raw_was);
    uint was_u = is_bad ? 0u : light_u;
    float was_e = is_bad ? 0.0 : energy(raw_was);
    bool maybe_int = WaveActiveAnyTrue(px_int_init) || (zone_flags & 1u) != 0u;
    uint center_s = (gxy.y + 1u) * 10u + (gxy.x + 1u);
    int2 tile_p1 = min(tile_p0 + 7, lim);
    const uint halo_n = 36u;

    // Fused exact per-pixel 2x2-quad diffuse + rough-spec `hi3` elision:
    // every pixel's 3 quad siblings are 3 distinct 8-connected neighbors, so
    // `min(QuadX, QuadY, QuadDiag) <= hi3(p)` strictly per-pixel (zero
    // 64-lane reductions, zero false-positive LDS/halo trips across contrast
    // or shadow boundaries inside an 8x8 tile).
    bool d_check_needed = false;
    float d_hi3_val = 0.0;
    bool sp_bad_init = false;
    float sp_e0_init = 0.0;
    float3 raw_sp = float3(0, 0, 0);
    bool s_check_needed = false;
    float s_hi3_val = 0.0;
    if (constant <= 0.0) {
        float d_thresh = maybe_int ? 0.04 : 0.14;
        bool need_d_hi3 = WaveActiveAnyTrue(active && was_e > d_thresh);
        if (need_d_hi3) {
            float d_qlo = min(QuadReadAcrossX(was_e), min(QuadReadAcrossY(was_e), QuadReadAcrossDiagonal(was_e)));
            float d_cap_q = min(maybe_int ? (2.1 * d_qlo + 0.035) : (2.8 * d_qlo + 0.14), ext_ff_cap) * 0.999;
            need_d_hi3 = WaveActiveAnyTrue(active && was_e > max(d_thresh, d_cap_q));
        }

        bool need_s_hi3 = false;
        float s_thresh = maybe_int ? 0.03 : 0.14;
        if (has_rough_spec) {
            raw_sp = unpack(sp_u_init);
            sp_bad_init = garbage_r9(raw_sp);
            sp_e0_init = sp_bad_init ? 0.0 : energy(raw_sp);
            need_s_hi3 = WaveActiveAnyTrue(active && sp_e0_init > s_thresh);
            if (need_s_hi3) {
                float s_qlo = min(QuadReadAcrossX(sp_e0_init), min(QuadReadAcrossY(sp_e0_init), QuadReadAcrossDiagonal(sp_e0_init)));
                float s_cap_q = min(maybe_int ? (2.0 * s_qlo + 0.025) : (3.0 * s_qlo + 0.14), ext_ff_cap) * 0.999;
                need_s_hi3 = WaveActiveAnyTrue(active && sp_e0_init > max(s_thresh, s_cap_q));
            }
        }

        if (need_d_hi3 || need_s_hi3) {
            if (need_d_hi3) {
                gs_dluma[center_s] = was_e;
                if (gi < halo_n) {
                    uint2 hxy = HALO_XY[gi];
                    gs_dluma[hxy.y * 10u + hxy.x] = 0.0;
                }
            }
            if (need_s_hi3) {
                gs_sluma[center_s] = sp_e0_init;
                if (gi < halo_n) {
                    uint2 hxy = HALO_XY[gi];
                    gs_sluma[hxy.y * 10u + hxy.x] = 0.0;
                }
            }
            GroupMemoryBarrier();
            if (need_d_hi3 && active && was_e > d_thresh) {
                d_hi3_val = tile_hi3_diffuse(gxy);
                float d_cap_lo = min(maybe_int ? (2.1 * d_hi3_val + 0.035) : (2.8 * d_hi3_val + 0.14), ext_ff_cap) * 0.999;
                d_check_needed = was_e > d_cap_lo;
            }
            if (need_s_hi3 && active && sp_e0_init > s_thresh) {
                s_hi3_val = tile_hi3_spec(gxy);
                float s_cap_lo = min(maybe_int ? (2.0 * s_hi3_val + 0.025) : (3.0 * s_hi3_val + 0.14), ext_ff_cap) * 0.999;
                s_check_needed = sp_e0_init > s_cap_lo;
            }
            uint d_em = 0u;
            if (need_d_hi3) {
                d_em = (WaveActiveAnyTrue(d_check_needed && gxy.y == 0u) ? 1u : 0u)
                    | (WaveActiveAnyTrue(d_check_needed && gxy.y == 7u) ? 2u : 0u)
                    | (WaveActiveAnyTrue(d_check_needed && gxy.x == 0u) ? 4u : 0u)
                    | (WaveActiveAnyTrue(d_check_needed && gxy.x == 7u) ? 8u : 0u);
            }
            uint s_em = 0u;
            if (need_s_hi3) {
                s_em = (WaveActiveAnyTrue(s_check_needed && gxy.y == 0u) ? 1u : 0u)
                    | (WaveActiveAnyTrue(s_check_needed && gxy.y == 7u) ? 2u : 0u)
                    | (WaveActiveAnyTrue(s_check_needed && gxy.x == 0u) ? 4u : 0u)
                    | (WaveActiveAnyTrue(s_check_needed && gxy.x == 7u) ? 8u : 0u);
            }
            bool need_d_halo = d_em != 0u;
            bool need_s_halo = s_em != 0u;
            if (need_d_halo || need_s_halo) {
                if (gi < halo_n) {
                    uint2 hxy = HALO_XY[gi];
                    uint hm = (hxy.y == 0u ? 1u : 0u)
                        | (hxy.y == 9u ? 2u : 0u)
                        | (hxy.x == 0u ? 4u : 0u)
                        | (hxy.x == 9u ? 8u : 0u);
                    bool do_d = (d_em & hm) != 0u;
                    bool do_s = (s_em & hm) != 0u;
                    if (do_d || do_s) {
                        int2 tp = clamp(tile_p0 - 1 + int2(hxy), int2(0, 0), lim);
                        if (do_d) {
                            float3 dc = unpack(light[tp]);
                            gs_dluma[hxy.y * 10u + hxy.x] = garbage_r9(dc) ? 0.0 : energy(dc);
                        }
                        if (do_s) {
                            float3 sc = unpack(rough_spec[tp]);
                            gs_sluma[hxy.y * 10u + hxy.x] = garbage_r9(sc) ? 0.0 : energy(sc);
                        }
                    }
                }
                GroupMemoryBarrier();
                if (need_d_halo && d_check_needed) {
                    d_hi3_val = tile_hi3_diffuse(gxy);
                }
                if (need_s_halo && s_check_needed) {
                    s_hi3_val = tile_hi3_spec(gxy);
                }
            }
        }

        if (has_rough_spec) {
            if (!maybe_int) {
                if (active && (sp_bad_init || s_check_needed || sp_e0_init > ext_ff_cap)) {
                    float3 sp = sp_bad_init ? float3(0, 0, 0) : raw_sp;
                    bool sp_ff = false;
                    if (!sp_bad_init && s_check_needed) {
                        sp = suppress_firefly_hi3_cap(sp, s_hi3_val, 0.0, true, ext_ff_cap, sp_ff);
                    }
                    float sp_e = sp_ff ? energy(sp) : sp_e0_init;
                    bool sp_mod = sp_bad_init || sp_ff;
                    if (sp_bad_init || sp_e > ext_ff_cap) {
                        sp = sp_bad_init ? float3(0, 0, 0) : sp * (ext_ff_cap / max(sp_e, 1e-6));
                        sp_mod = true;
                    }
                    if (sp_mod) {
                        rough_spec[p] = pack(sp);
                    }
                }
            } else {
                // Stash rough-spec state in now-idle LDS so zero rough-spec VGPRs
                // stay live across `compute_ao` on interior/mixed tiles.
                gs_sp_u[gi] = sp_u_init;
                gs_dluma[gi] = sp_e0_init;
                gs_sluma[gi] = s_hi3_val;
                gs_px_flags[gi] = (sp_bad_init ? 2u : 0u) | (s_check_needed ? 16u : 0u);
            }
        }
    }

    // Load tile `points[]` patch (typically 2x2..3x3 cells on 8x8) AFTER hi3 &
    // rough-spec cleanup so `pt0..pt2` VGPRs do not overlap with rough-spec work.
    float2 g_lo = (float2(tile_p0) + 0.5) / size * float2(PX, PY) - 0.7501;
    float2 g_hi = (float2(tile_p1) + 0.5) / size * float2(PX, PY) - 0.2499;
    int2 cmin = clamp(int2(floor(g_lo)), int2(0, 0), int2(PX - 1, PY - 1));
    int2 cmax = clamp(int2(floor(g_hi)) + 1, int2(0, 0), int2(PX - 1, PY - 1));
    int2 cspan = cmax - cmin;
    bool pt_fit = cspan.x < 4 && cspan.y < 4;
    uint li = WaveGetLaneIndex();
    int pt_dx = int(li & 3u);
    int pt_dy = int(li >> 2u);
    bool valid_cell = li < 16u && pt_fit && pt_dx <= cspan.x && pt_dy <= cspan.y;
    uint pt_q = 0u;
    float4 pt0_r = 0, pt1_r = 0, pt2_r = 0;
    if (valid_cell) {
        int2 cxy = cmin + int2(pt_dx, pt_dy);
        pt_q = uint(cxy.y * PX + cxy.x);
        uint at0 = pt_q * 3u;
        pt0_r = points[at0];
        pt1_r = points[at0 + 1u];
        pt2_r = points[at0 + 2u];
    }

    // Exact tile-wide convex-hull early-out for pure-exterior, non-probe tiles:
    // for any convex weights `w_k >= 0, sum(w_k) = 1` over the covering cells
    // and any unit normal `n`, `dir_hi <= min(max_k S_k, 2.5 * max_k A_k)` is a
    // strict upper bound. When every active lane passes the fast skip test
    // against `found_u_hi_tile`, return immediately with 0 LDS, 0 barriers,
    // 0 `cached_grid_z` reads, 0 4-tap `around_grid`, and 0 `sqrt`s!
    float inv_typical = typical_tile > 0.0 ? rcp(typical_tile) : 0.0;
    float ao_px_k = radius * size.y * 0.5 * rcp(tan_y);
#ifdef RO_STATS
    const bool is_probe_tile = false;
#else
    bool is_probe_tile = probe != 0u && (gid.x & 1u) == 0u && (gid.y & 1u) == 0u;
#endif
    if (!maybe_int && constant <= 0.0 && !is_probe_tile && pt_fit) {
        float3 c_all = valid_cell ? max(float3(pt0_r.w, pt1_r.w, pt2_r.w), 0.0) : float3(0, 0, 0);
        float3 c_sum = valid_cell
            ? (c_all + 1.2502 * float3(length(pt0_r.xyz), length(pt1_r.xyz), length(pt2_r.xyz)))
            : float3(0, 0, 0);
        // 16-lane quad + lane reduction: only lanes 0..15 hold cell values
        // (0..7 on >90% of tiles where cspan.y <= 1), eliminating 6x 64-lane
        // WaveActiveMax chains and 24 `s_nop 6` stalls.
        c_sum = max(c_sum, QuadReadAcrossX(c_sum));
        c_all = max(c_all, QuadReadAcrossX(c_all));
        c_sum = max(c_sum, QuadReadAcrossY(c_sum));
        c_all = max(c_all, QuadReadAcrossY(c_all));
        float3 max_sum = max(WaveReadLaneAt(c_sum, 0u), WaveReadLaneAt(c_sum, 4u));
        float3 max_all = max(WaveReadLaneAt(c_all, 0u), WaveReadLaneAt(c_all, 4u));
        if (cspan.y >= 2) {
            max_sum = max(max_sum, WaveReadLaneAt(c_sum, 8u));
            max_all = max(max_all, WaveReadLaneAt(c_all, 8u));
        }
        if (cspan.y >= 3) {
            max_sum = max(max_sum, WaveReadLaneAt(c_sum, 12u));
            max_all = max(max_all, WaveReadLaneAt(c_all, 12u));
        }
        float3 dir_hi_tile = min(max_sum, 2.5 * max_all);
        float3 found_u_hi_tile = lerp(dir_hi_tile, room_base, 0.15) * level;
        float est_u_hi_tile = max(dot(found_u_hi_tile, LUMA), 1e-6);
        float most_r_e = lerp(1.0, most, ramp);
        float min_top_e = typical_tile * most;

        float3 w_e = is_bad ? float3(0, 0, 0) : unpack(was_u);
        bool ff_e = false;
        if (active && d_check_needed) {
            w_e = suppress_firefly_hi3_cap(w_e, d_hi3_val, 0.0, false, ext_ff_cap, ff_e);
        }
        float has_l_e = dot(w_e, LUMA);
        bool clamp_exact_e = has_l_e <= min_top_e || (est_u_hi_tile * most_r_e <= min_top_e);
        bool do_clamp_e = has_l_e > min_top_e;
        float3 w_fast_e = do_clamp_e ? (w_e * (min_top_e / max(has_l_e, 1e-6))) : w_e;
        float hole_e = typical_tile > 0.0 ? 1.0 - smoothstep(0.06, 0.28, has_l_e * inv_typical) : 1.0;
        float max_lift_e = max(saturate(1.0 - typical_tile / est_u_hi_tile), hole_e);
        bool lane_done = !active || (clamp_exact_e && (max_lift_e <= 0.0 || !any(found_u_hi_tile * (max_lift_e * 1.0002) > w_fast_e)));
        if (WaveActiveAllTrue(lane_done)) {
            if (active && (is_bad || ff_e || do_clamp_e)) {
                light[p] = pack(w_fast_e);
            }
            return;
        }
    }

    if (valid_cell) {
        gs_pt0[li] = pt0_r;
        gs_pt1[li] = pt1_r;
        gs_pt2[li] = pt2_r;
        gs_ptz[li] = cached_grid_z(pt_q);
        if ((zone_flags & 1u) != 0u) {
            gs_psky[li] = sky[pt_q];
        }
    }
    GroupMemoryBarrier();
    if (!active) return;

    float noise = noise_at(p);
    float int_w = 0.0;
    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float inv_sum = 0.0;
    float3 all = 0;
    uint px_bits = 0u; // bit 0: modified, bit 1: is_probe
    float left_s = 0.0;
    float typical = typical_tile;
    float most_r = lerp(1.0, most, ramp);
    float min_top = typical * most;

    if (constant <= 0.0) {
        if (maybe_int) {
            float2 uv = (float2(p) + 0.5) / size;
            int_w = has_stencil
                ? (zone_flags != 0u ? lerp(px_int_init ? 1.0 : 0.0, smooth_interior_fast(uv, cz, zone_flags), 0.70) : (px_int_init ? 1.0 : 0.0))
                : 0.0;
        }

        // Apply diffuse firefly suppression BEFORE `points[]` gather so `d_hi3_val`
        // and `d_check_needed` die early, and pack back into `was_u` (1 VGPR instead
        // of keeping `float3 was` = 3 VGPRs live across `normal_at` and `compute_ao`!).
#ifdef RO_STATS
        const bool is_probe_lane = false;
        bool ff_clipped = false;
        if (d_check_needed) {
            float3 was0 = is_bad ? float3(0, 0, 0) : unpack(was_u);
            was0 = suppress_firefly_hi3_cap(was0, d_hi3_val, int_w, false, ext_ff_cap, ff_clipped);
            if (ff_clipped) {
                was_u = pack(was0);
            }
        }
        px_bits = (is_bad || ff_clipped) ? 1u : 0u;
#else
        float3 was0 = is_bad ? float3(0, 0, 0) : unpack(was_u);
        bool is_probe_lane = probe != 0u && (gid.x & 1u) == 0u && (gid.y & 1u) == 0u && gi == 0u;
        // `is_probe` is only true for `gi == 0u`; broadcast `left_s` into an SGPR!
        left_s = WaveReadLaneFirst(is_probe_lane ? dot(was0, LUMA) : 0.0);
        bool ff_clipped = false;
        if (d_check_needed) {
            was0 = suppress_firefly_hi3_cap(was0, d_hi3_val, int_w, false, ext_ff_cap, ff_clipped);
            if (ff_clipped) {
                was_u = pack(was0);
            }
        }
        px_bits = ((is_bad || ff_clipped) ? 1u : 0u) | (is_probe_lane ? 2u : 0u);
#endif

        float sum = 0;
        if (pt_fit && use_grid_z) {
            float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
            int2 g0 = int2(floor(g));
            float2 f = g - float2(g0);
            float inv_z = rcp(max(cz, 0.05));
            uint kn4g = ((width | height) != 0u) ? 4u : 0u;
            [loop] for (uint k = 0u; k < kn4g; k++) {
                int2 at_c = clamp(g0 + int2(int(k & 1u), int(k >> 1u)), int2(0, 0), int2(PX, PY) - 1);
                int2 rel = at_c - cmin;
                uint li = uint(rel.y * 4 + rel.x);
                float there = gs_ptz[li];
                float2 b = float2((k & 1u) != 0u ? f.x : 1.0 - f.x, (k >> 1u) != 0u ? f.y : 1.0 - f.y);
                float wk = (b.x * b.y + 1e-3) * rcp(0.02 + abs(there - cz) * inv_z);
                sr += wk * gs_pt0[li];
                sg += wk * gs_pt1[li];
                sb += wk * gs_pt2[li];
                sum += wk;
                if (maybe_int && int_w > 0.01) {
                    so += wk * ((zone_flags & 1u) != 0u ? gs_psky[li] : sky[uint(at_c.y * PX + at_c.x)]);
                }
            }
        } else {
            float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
            int2 g0 = int2(floor(g));
            float2 f = g - float2(g0);
            float inv_z = rcp(max(cz, 0.05));
            uint kn4 = ((width | height) != 0u) ? 4u : 0u;
            [loop] for (uint k = 0u; k < kn4; k++) {
                int2 at_c = clamp(g0 + int2(int(k & 1u), int(k >> 1u)), int2(0, 0), int2(PX, PY) - 1);
                uint qk = uint(at_c.y * PX + at_c.x);
                float there = use_grid_z ? cached_grid_z(qk) : seen_z(int2((float2(at_c) + 0.5) * size / float2(PX, PY)), size);
                float2 b = float2((k & 1u) != 0u ? f.x : 1.0 - f.x, (k >> 1u) != 0u ? f.y : 1.0 - f.y);
                float wk = (b.x * b.y + 1e-3) * rcp(0.02 + abs(there - cz) * inv_z);
                uint at0 = qk * 3u;
                sr += wk * points[at0];
                sg += wk * points[at0 + 1u];
                sb += wk * points[at0 + 2u];
                sum += wk;
                if (int_w > 0.01) {
                    so += wk * sky[qk];
                }
            }
        }
        inv_sum = rcp(sum);
        all = max(float3(sr.w, sg.w, sb.w) * inv_sum, 0.0);

        // Exact Cauchy-Schwarz pure-exterior fast path: skips `load_cam()`,
        // `gbuf_normal.Load`, `decode_gbuf_normal_ws`, and `compute_ao` completely!
        if (int_w <= 0.01 && (px_bits & 2u) == 0u) {
            float3 w_cs = unpack(was_u);
            float has_ext_l = dot(w_cs, LUMA);
            float hole_ext = typical > 0.0 ? 1.0 - smoothstep(0.06, 0.28, has_ext_l * inv_typical) : 1.0;
            float3 dir_hi = min(all + (1.2502 * inv_sum) * float3(length(sr.xyz), length(sg.xyz), length(sb.xyz)), 2.5 * all);
            float3 found_u_hi = lerp(dir_hi, room_base, lerp(0.15, 0.45, int_w)) * level;
            float est_u_hi = max(dot(found_u_hi, LUMA), 1e-6);
            bool clamp_exact_min = has_ext_l <= min_top || (est_u_hi * most_r <= min_top);
            if (clamp_exact_min) {
                bool do_clamp = has_ext_l > min_top;
                float3 w_fast = do_clamp ? (w_cs * (min_top / max(has_ext_l, 1e-6))) : w_cs;
                float max_lift_hi = max(saturate(1.0 - typical / est_u_hi), hole_ext);
                if (max_lift_hi <= 0.0 || !any(found_u_hi * (max_lift_hi * 1.0002) > w_fast)) {
                    if ((px_bits & 1u) != 0u || do_clamp) {
                        light[p] = pack(w_fast);
                    }
                    if (has_rough_spec && maybe_int) {
                        uint px_fl = gs_px_flags[gi];
                        bool sp_bad = (px_fl & 2u) != 0u;
                        bool sp_chk = (px_fl & 16u) != 0u;
                        float sp_e0 = gs_dluma[gi];
                        if (sp_bad || sp_chk || sp_e0 > ext_ff_cap) {
                            float3 sp = sp_bad ? float3(0, 0, 0) : unpack(gs_sp_u[gi]);
                            bool sp_ff = false;
                            if (!sp_bad && sp_chk) {
                                sp = suppress_firefly_hi3_cap(sp, gs_sluma[gi], int_w, true, ext_ff_cap, sp_ff);
                            }
                            float sp_e = sp_ff ? energy(sp) : sp_e0;
                            bool sp_mod = sp_bad || sp_ff;
                            if (sp_bad || sp_e > ext_ff_cap) {
                                sp = sp_bad ? float3(0, 0, 0) : sp * (ext_ff_cap / max(sp_e, 1e-6));
                                sp_mod = true;
                            }
                            if (sp_mod) {
                                rough_spec[p] = pack(sp);
                            }
                        }
                    }
                    return;
                }
            }
        }
    }

    // Reconstruct full view-space position and lazily load camera basis ONLY
    // for waves that survive past the Cauchy-Schwarz fast path.
    float3 c = view_pos(p, size, cz);

    float3 n = 0;
    bool used_gbuf = false;
    if (has_normal) {
        float3 raw_nrgb = gbuf_normal.Load(int3(p, 0)).rgb;
        CamFrame rcam = load_cam_wave_first();
        if (rcam.valid) {
            float3 n_ws = decode_gbuf_normal_ws(raw_nrgb);
            n = float3(dot(n_ws, rcam.right), dot(n_ws, rcam.up), dot(n_ws, rcam.forward));
            float nc = dot(n, c);
            if (nc > 0.0 && nc * nc > 0.1225 * dot(c, c)) n = -n;
            used_gbuf = true;
        }
    }
    if (!used_gbuf) {
        n = normal_at(p, size, c);
    }

    float3 found_u = 0;
    uint open_pk = 0u; // low 16: near_open_n (f16), high 16: sp_win_open (f16)
    uint sp_found_u_p = 0u;
    bool need_ao = true;
    if (constant <= 0.0) {
        float3 dir_est = all + (1.25 * inv_sum) * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n));
        dir_est = clamp(dir_est, 0.2 * all, 2.5 * all);

        float hemi = 0.65 + 0.35 * saturate(n.y * 0.5 + 0.5);
        found_u = lerp(dir_est, room_base * hemi, lerp(0.15, 0.45, int_w));
        if (int_w > 0.01) {
            float3 int_floor = room_base * (0.72 * hemi);
            found_u = lerp(found_u, max(found_u, int_floor), int_w);
        }
        found_u *= level;

        float near_open_n = int_w > 0.01 ? saturate((so.w + 2.0 * dot(so.xyz, n)) * inv_sum) : 0.0;
        float sp_win_open = 0.0;
        if (has_rough_spec && int_w > 0.20) {
            float3 r = reflect(normalize(c), n);
            float3 sp_dir = all + (1.5 * inv_sum) * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r));
            sp_dir = clamp(sp_dir, 0.15 * all, 3.0 * all);
            sp_found_u_p = pack(lerp(sp_dir, room_base, 0.40) * level);
            float near_open_r = saturate((so.w + 2.0 * dot(so.xyz, r)) * inv_sum);
            sp_win_open = saturate((near_open_r - 0.18) * 2.5) * saturate(r.z * 2.0);
        }
        open_pk = f32tof16(near_open_n) | (f32tof16(sp_win_open) << 16u);

        float3 was_chk = unpack(was_u);
        float has_ext_l0 = dot(was_chk, LUMA);
        float hole_ext0 = typical > 0.0 ? 1.0 - smoothstep(0.06, 0.28, has_ext_l0 * inv_typical) : 1.0;
        float est_u = max(dot(found_u, LUMA), 1e-6);
        float max_lack = saturate(1.0 - typical / est_u);
        float max_lift = max(max_lack, hole_ext0);
        bool ext_clamp_ao = (has_ext_l0 > min_top) && (est_u * most_r > min_top);
        float3 was_clamped = (has_ext_l0 > min_top && !ext_clamp_ao) ? (was_chk * (min_top / max(has_ext_l0, 1e-6))) : was_chk;
        bool ext_lift_ao = (max_lift > 0.0) && any(found_u * max_lift > was_clamped);
        need_ao = int_w > 0.01 || (px_bits & 2u) != 0u || ext_clamp_ao || ext_lift_ao;
    }

    float open = 1.0;
    if (need_ao) {
        float px = min(ao_px_k * rcp(c.z), 128.0);
        open = compute_ao(p, size, c, n, noise, px);
    }
    if (constant > 0.0) {
        light[p] = pack(float3(1.0, 0.98, 0.94) * constant * open);
        return;
    }
    float3 was = unpack(was_u);
    float has_ext_l = dot(was, LUMA);
    float hole_ext = typical > 0.0 ? 1.0 - smoothstep(0.06, 0.28, has_ext_l * inv_typical) : 1.0;
    float3 written = was;
    float3 found = found_u * open;
    float estimate = max(dot(found, LUMA), 1e-6);

    if (int_w < 0.99) {
        float top = max(estimate * most_r, min_top);
        float lack = saturate(1.0 - typical / estimate);
        float lift = max(lack, hole_ext);
        if (has_ext_l > top) {
            written *= top / max(has_ext_l, 1e-6);
        }
        if (lift > 0.0) {
            written = max(written, found * lift);
        }
    }
    if (int_w > 0.01) {
        float3 w_int = was;
        float has_e = energy(w_int);
        float near_open_n = f16tof32(open_pk & 0xffffu);
        float window_allow = saturate((near_open_n - 0.16) * 2.5);
        float sky_cap = max(estimate * max(most_r, 3.0), 0.12);
        bool cool_leak = w_int.b > 1.10 * w_int.r && has_e > sky_cap * 0.90 && window_allow < 0.45;
        bool sky_leak = (is_sky_tinted(w_int) && has_e > estimate * 1.45 && window_allow < 0.5) || cool_leak;
        if (sky_leak) {
            float target_l = min(has_e, sky_cap * 0.85);
            float3 warm = found * (target_l / estimate);
            w_int = lerp(w_int * (target_l / max(has_e, 1e-6)), warm, 0.80 * (1.0 - window_allow));
        } else if (has_e > sky_cap * (1.0 + 1.5 * window_allow)) {
            float cap = sky_cap * (1.0 + 1.5 * window_allow);
            w_int *= cap / max(has_e, 1e-6);
        }
        w_int = max(w_int, found);
        written = int_w >= 0.99 ? w_int : lerp(written, w_int, int_w);
    }
    if ((px_bits & 1u) != 0u || any(abs(written - was) > 1e-5)) {
        light[p] = pack(written);
    }
#ifndef RO_STATS
    if ((px_bits & 2u) != 0u) {
        uint ignored;
        stats.InterlockedAdd(0u, 1u, ignored);
        stats.InterlockedAdd(4u, uint(min(left_s, 1000.0) * 256.0), ignored);
        stats.InterlockedAdd(8u, uint(min(estimate, 1000.0) * 256.0), ignored);
        stats.InterlockedAdd(12u, uint(min(dot(written, LUMA), 1000.0) * 256.0), ignored);
    }
#endif

    if (has_rough_spec && maybe_int) {
        uint px_fl = gs_px_flags[gi];
        bool sp_bad = (px_fl & 2u) != 0u;
        bool sp_chk = (px_fl & 16u) != 0u;
        float sp_e0 = gs_dluma[gi];
        if (sp_bad || sp_chk || (int_w > 0.20 && sp_e0 > 1e-4) || sp_e0 > ext_ff_cap) {
            float3 sp = sp_bad ? float3(0, 0, 0) : unpack(gs_sp_u[gi]);
            bool sp_ff = false;
            if (!sp_bad && sp_chk) {
                sp = suppress_firefly_hi3_cap(sp, gs_sluma[gi], int_w, true, ext_ff_cap, sp_ff);
            }
            float sp_e = sp_ff ? energy(sp) : sp_e0;
            bool sp_mod = sp_bad || sp_ff;
            if (int_w > 0.20 && (sp_bad || sp_e > 1e-4)) {
                float3 sp_found = unpack(sp_found_u_p) * (0.35 + 0.65 * open);
                float sp_fl = max(dot(sp_found, LUMA), 1e-5);
                float win_open = f16tof32(open_pk >> 16u);
                float sp_cap = max(most * 0.85 * sp_fl, 0.04);
                float sp_win_cap = min(max(sp_cap * 2.5, 1.0), 3.0);
                float sp_top = lerp(sp_cap, min(max(sp_e, sp_cap), sp_win_cap), win_open * 0.45);
                if (sp_bad || sp_e > sp_top || (is_sky_tinted(sp) && sp_e > sp_fl * 1.15 && win_open < 0.4)) {
                    float scale = min(sp_top / max(sp_e, 1e-6), 1.0);
                    float3 out_sp = sp * scale;
                    float3 room_tint = sp_found * (min(sp_e, sp_top) / sp_fl);
                    float tint_w = is_sky_tinted(sp) ? 0.85 : smoothstep(0.5, 0.1, scale);
                    out_sp = lerp(out_sp, room_tint, tint_w * (1.0 - win_open * 0.6));
                    sp = lerp(sp, out_sp, smoothstep(0.20, 0.60, int_w));
                    sp_mod = true;
                }
            } else if (int_w <= 0.20 && (sp_bad || sp_e > ext_ff_cap)) {
                sp = sp_bad ? float3(0, 0, 0) : sp * (ext_ff_cap / max(sp_e, 1e-6));
                sp_mod = true;
            }
            if (sp_mod) {
                rough_spec[p] = pack(sp);
            }
        }
    }
}
#else
float3 suppress_firefly_hi3(float3 center, float hi3, float int_w, bool is_spec, out bool clipped) {
    return suppress_firefly_hi3_cap(center, hi3, int_w, is_spec, gs_ext_firefly_cap, clipped);
}

[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void raise_ext(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    bool has_stencil = (extra_u & 1u) != 0u;
    bool has_normal = (extra_u & 2u) != 0u;
    bool has_rough_spec = (extra_u & 4u) != 0u;
    float2 size = float2(width, height);
    int2 lim = int2(max(width, 1u) - 1u, max(height, 1u) - 1u);
    int2 p = int2(at.xy);
    int2 p_clamped = clamp(p, int2(0, 0), lim);
    bool in_bounds = at.x < width && at.y < height;
    // Overlap scalar tile metadata loads with the 64 `depth.Load`s before Barrier 1.
    // Single `gi == 0` guard avoids 3 serial Wave64 exec-mask save/restore branches.
    if (gi == 0u) {
        gs_any_active = 0u;
        gs_need_dhalo = 0u;
        gs_need_shalo = 0u;
        gs_rcam = load_cam();
        gs_use_grid_z = (extra.Load(EXTRA_GRID_Z_DIM) == (width | (height << 16u))) ? 1u : 0u;
        float4 day = daylight_reference();
        gs_room_base = room_bounce_base_with_day(day);
        float ramp = fresh > 0.0 ? saturate(cells[CELLS].a / fresh) : 1.0;
        gs_ramp = ramp;
        gs_typical = title_light() * ramp;
        gs_ext_firefly_cap = day.w > 0.0 ? clamp(7.0 * day.w, 8.0, 36.0) : 28.0;
        int2 c_mid = int2(((float2(gid.xy) * 8.0 + 4.0) / size) * float2(CACHED_W, CACHED_H));
        gs_zone_flags = has_stencil ? zone_flags_3x3(c_mid) : 0u;
    }
    float cz = in_bounds ? seen_z(p, size) : 1000.0;
    bool active = in_bounds && cz <= 900.0;
    // Fast pure-sky tile early-exit BEFORE touching `light`, `rough_spec`,
    // 36 halo pixels, or `points[]`.
    GroupMemoryBarrierWithGroupSync();
    if (active) {
        gs_any_active = 1u;
    }
    GroupMemoryBarrierWithGroupSync();
    if (gs_any_active == 0u) return;

    // Cooperative setup for active tiles:
    // - all 64 lanes load own `light`/`rough_spec`/`stencil` into registers + 10x10 LDS
    // - lanes 0..15 preload the tile's 4x4 (16-cell) `points[]` + `grid_z` patch
    // - the 72 halo loads (`36` diffuse + `36` rough_spec) are deferred and skipped
    //   completely whenever no active pixel in the tile exceeds the firefly threshold!
    uint light_u = light[p_clamped];
    float3 raw_was = unpack(light_u);
    bool is_bad = garbage_r9(raw_was);
    uint was_u = is_bad ? 0u : light_u;
    float was_e = is_bad ? 0.0 : energy(raw_was);
    uint center_s = (gtid.y + 1u) * 10u + (gtid.x + 1u);
    gs_dluma[center_s] = was_e;

    bool sp_bad_init = false;
    float sp_e0_init = 0.0;
    if (has_rough_spec) {
        uint sp_u_init = rough_spec[p_clamped];
        gs_sp_u[gi] = sp_u_init;
        float3 raw_sp = unpack(sp_u_init);
        sp_bad_init = garbage_r9(raw_sp);
        sp_e0_init = sp_bad_init ? 0.0 : energy(raw_sp);
        gs_sluma[center_s] = sp_e0_init;
    }
    bool px_int_init = active && has_stencil && ((stencil_tex.Load(int3(p, 0)).g & 8u) != 0u);
    if (gi < 36u) {
        uint2 hxy = HALO_XY[gi];
        gs_dluma[hxy.y * 10u + hxy.x] = 0.0;
    }
    if (has_rough_spec && gi >= 28u) {
        uint2 hxy = HALO_XY[gi - 28u];
        gs_sluma[hxy.y * 10u + hxy.x] = 0.0;
    }
    if (gi < 16u) {
        int2 tile_p0 = int2(gid.xy) * 8;
        int2 tile_p1 = min(tile_p0 + 7, lim);
        float2 g_lo = (float2(tile_p0) + 0.5) / size * float2(PX, PY) - 0.7501;
        float2 g_hi = (float2(tile_p1) + 0.5) / size * float2(PX, PY) - 0.2499;
        int2 cmin = clamp(int2(floor(g_lo)), int2(0, 0), int2(PX - 1, PY - 1));
        int2 cmax = clamp(int2(floor(g_hi)) + 1, int2(0, 0), int2(PX - 1, PY - 1));
        int2 cspan = cmax - cmin;
        bool fit = cspan.x < 4 && cspan.y < 4;
        if (gi == 0u) {
            gs_pt_min = cmin;
            gs_pt_fit = fit ? 1u : 0u;
        }
        int dx = int(gi & 3u);
        int dy = int(gi >> 2u);
        if (fit && dx <= cspan.x && dy <= cspan.y) {
            int2 cxy = cmin + int2(dx, dy);
            uint q = uint(cxy.y * PX + cxy.x);
            uint at0 = q * 3u;
            gs_pt0[gi] = points[at0];
            gs_pt1[gi] = points[at0 + 1u];
            gs_pt2[gi] = points[at0 + 2u];
            gs_ptz[gi] = cached_grid_z(q);
            if ((gs_zone_flags & 1u) != 0u) {
                gs_psky[gi] = sky[q];
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();
    // Exact in-tile hi3 lower-bound check: with halo slots at 0.0, `hi3_true >=
    // hi3_in` holds identically for every pixel. Only perimeter pixels exceeding
    // their lower-bound cap request the 36-pixel UAV halo loads (~99% skipped).
    bool d_check_needed = false;
    bool s_check_needed = false;
    if (active && constant <= 0.0) {
        bool is_perim = (gtid.x == 0u || gtid.x == 7u || gtid.y == 0u || gtid.y == 7u);
        // Bit 0 of `gs_zone_flags` marks any interior sample in the 3x3 tile
        // neighborhood (bit 1 marks exterior/sky, so pure-exterior tiles have `2u`).
        bool maybe_int = px_int_init || (gs_zone_flags & 1u) != 0u;
        if (was_e > (maybe_int ? 0.04 : 0.14)) {
            float d_hi3_in = tile_hi3_diffuse(gtid.xy);
            float d_cap_lo = min(maybe_int ? (2.1 * d_hi3_in + 0.035) : (2.8 * d_hi3_in + 0.14), gs_ext_firefly_cap) * 0.999;
            if (was_e > d_cap_lo) {
                d_check_needed = true;
                if (is_perim) gs_need_dhalo = 1u;
            }
        }
        if (has_rough_spec && sp_e0_init > (maybe_int ? 0.03 : 0.14)) {
            float s_hi3_in = tile_hi3_spec(gtid.xy);
            float s_cap_lo = min(maybe_int ? (2.0 * s_hi3_in + 0.025) : (3.0 * s_hi3_in + 0.14), gs_ext_firefly_cap) * 0.999;
            if (sp_e0_init > s_cap_lo) {
                s_check_needed = true;
                if (is_perim) gs_need_shalo = 1u;
            }
        }
    }
    gs_px_flags[gi] = (is_bad ? 1u : 0u)
        | (sp_bad_init ? 2u : 0u)
        | (px_int_init ? 4u : 0u)
        | (d_check_needed ? 8u : 0u)
        | (s_check_needed ? 16u : 0u);
    GroupMemoryBarrierWithGroupSync();
    if ((gs_need_dhalo | gs_need_shalo) != 0u) {
        int2 tile_base = int2(gid.xy) * 8 - 1;
        if (gs_need_dhalo != 0u && gi < 36u) {
            uint2 hxy = HALO_XY[gi];
            int2 tp = clamp(tile_base + int2(hxy), int2(0, 0), lim);
            float3 dc = unpack(light[tp]);
            gs_dluma[hxy.y * 10u + hxy.x] = garbage_r9(dc) ? 0.0 : energy(dc);
        }
        if (gs_need_shalo != 0u && has_rough_spec && gi >= 28u) {
            uint2 hxy = HALO_XY[gi - 28u];
            int2 tp = clamp(tile_base + int2(hxy), int2(0, 0), lim);
            float3 sc = unpack(rough_spec[tp]);
            gs_sluma[hxy.y * 10u + hxy.x] = garbage_r9(sc) ? 0.0 : energy(sc);
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (!active) return;

    float noise = noise_at(p);
    float int_w = 0.0;
    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float inv_sum = 0.0;
    float3 all = 0;
    float3 was = 0;
    bool is_probe = false;
    float left = 0.0;
    float typical = 0.0;
    float most_r = 0.0;
    bool modified = false;
    float has_ext_l = 0.0;
    float hole_ext = 0.0;
    float min_top = 0.0;

    if (constant <= 0.0) {
        float2 uv = (float2(p) + 0.5) / size;
        // Smooth depth-aware interior blend across open doorways/hangar thresholds
        // (eliminates hard 1-pixel splits across characters straddling a doorway)
        // while staying crisp across window depth discontinuities.
        bool px_interior = (gs_px_flags[gi] & 4u) != 0u;
        int_w = has_stencil
            ? (gs_zone_flags != 0u ? lerp(px_interior ? 1.0 : 0.0, smooth_interior_fast(uv, cz, gs_zone_flags), 0.70) : (px_interior ? 1.0 : 0.0))
            : 0.0;

        float sum = 0;
        bool use_grid_z = gs_use_grid_z != 0u;
        if (gs_pt_fit != 0u && use_grid_z) {
            float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
            int2 g0 = int2(floor(g));
            float2 f = g - float2(g0);
            float inv_z = rcp(max(cz, 0.05));
            int2 cmin = gs_pt_min;
            [unroll] for (int k = 0; k < 4; k++) {
                int2 at_c = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
                int2 rel = at_c - cmin;
                uint li = uint(rel.y * 4 + rel.x);
                float there = gs_ptz[li];
                float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
                float wk = (b.x * b.y + 1e-3) * rcp(0.02 + abs(there - cz) * inv_z);
                sr += wk * gs_pt0[li];
                sg += wk * gs_pt1[li];
                sb += wk * gs_pt2[li];
                sum += wk;
                if (int_w > 0.01) {
                    so += wk * ((gs_zone_flags & 1u) != 0u ? gs_psky[li] : sky[uint(at_c.y * PX + at_c.x)]);
                }
            }
        } else {
            float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
            int2 g0 = int2(floor(g));
            float2 f = g - float2(g0);
            float inv_z = rcp(max(cz, 0.05));
            uint kn4 = ((width | height) != 0u) ? 4u : 0u;
            [loop] for (uint k = 0u; k < kn4; k++) {
                int2 at_c = clamp(g0 + int2(int(k & 1u), int(k >> 1u)), int2(0, 0), int2(PX, PY) - 1);
                uint qk = uint(at_c.y * PX + at_c.x);
                float there = use_grid_z ? cached_grid_z(qk) : seen_z(int2((float2(at_c) + 0.5) * size / float2(PX, PY)), size);
                float2 b = float2((k & 1u) != 0u ? f.x : 1.0 - f.x, (k >> 1u) != 0u ? f.y : 1.0 - f.y);
                float wk = (b.x * b.y + 1e-3) * rcp(0.02 + abs(there - cz) * inv_z);
                uint at0 = qk * 3u;
                sr += wk * points[at0];
                sg += wk * points[at0 + 1u];
                sb += wk * points[at0 + 2u];
                sum += wk;
                if (int_w > 0.01) {
                    so += wk * sky[qk];
                }
            }
        }
        inv_sum = rcp(sum);
        all = max(float3(sr.w, sg.w, sb.w) * inv_sum, 0.0);

        bool is_bad_now = (gs_px_flags[gi] & 1u) != 0u;
        was = is_bad_now ? float3(0, 0, 0) : unpack(was_u);
        is_probe = probe != 0u && (gid.x & 1u) == 0u && (gid.y & 1u) == 0u && gi == 0u;
        left = is_probe ? dot(was, LUMA) : 0.0;

        bool ff_clipped = false;
        if ((gs_px_flags[gi] & 8u) != 0u) {
            float d_hi3 = tile_hi3_diffuse(uint2(uint(p.x) & 7u, uint(p.y) & 7u));
            was = suppress_firefly_hi3(was, d_hi3, int_w, false, ff_clipped);
        }

        typical = gs_typical;
        most_r = lerp(1.0, most, gs_ramp);

        modified = is_bad_now || ff_clipped;
        has_ext_l = dot(was, LUMA);
        hole_ext = typical > 0.0 ? 1.0 - smoothstep(0.06, 0.28, has_ext_l / typical) : 1.0;
        min_top = typical * most;

        // Exact Cauchy-Schwarz pure-exterior fast path: for any unit normal `n`,
        // `dot(s.xyz, n) <= length(s.xyz)` and `hemi <= 1.0`. Covers both unclamped
        // pixels (`has_ext_l <= min_top`) and pixels whose exact clamp ceiling is
        // provably `min_top` (`est_u_hi * most_r <= min_top`), skipping
        // `gbuf_normal.Load`, `decode_gbuf_normal_ws`, and `compute_ao` completely!
        if (int_w <= 0.01 && !is_probe) {
            float3 dir_hi = min(all + (1.2502 * inv_sum) * float3(length(sr.xyz), length(sg.xyz), length(sb.xyz)), 2.5 * all);
            float3 found_u_hi = lerp(dir_hi, gs_room_base, lerp(0.15, 0.45, int_w)) * level;
            float est_u_hi = max(dot(found_u_hi, LUMA), 1e-6);
            bool clamp_exact_min = has_ext_l <= min_top || (est_u_hi * most_r <= min_top);
            if (clamp_exact_min) {
                bool do_clamp = has_ext_l > min_top;
                float3 w_fast = do_clamp ? (was * (min_top / max(has_ext_l, 1e-6))) : was;
                float max_lift_hi = max(saturate(1.0 - typical / est_u_hi), hole_ext);
                if (max_lift_hi <= 0.0 || !any(found_u_hi * (max_lift_hi * 1.0002) > w_fast)) {
                    if (modified || do_clamp) {
                        light[p] = pack(w_fast);
                    }
                    if (has_rough_spec) {
                        uint px_fl = gs_px_flags[gi];
                        bool sp_bad = (px_fl & 2u) != 0u;
                        bool sp_chk = (px_fl & 16u) != 0u;
                        float sp_e0 = gs_sluma[center_s];
                        if (sp_bad || sp_chk || sp_e0 > gs_ext_firefly_cap) {
                            float3 sp = sp_bad ? float3(0, 0, 0) : unpack(gs_sp_u[gi]);
                            bool sp_ff = false;
                            if (!sp_bad && sp_chk) {
                                float s_hi3 = tile_hi3_spec(uint2(uint(p.x) & 7u, uint(p.y) & 7u));
                                sp = suppress_firefly_hi3(sp, s_hi3, int_w, true, sp_ff);
                            }
                            float sp_e = sp_ff ? energy(sp) : sp_e0;
                            bool sp_mod = sp_bad || sp_ff;
                            if (sp_bad || sp_e > gs_ext_firefly_cap) {
                                sp = sp_bad ? float3(0, 0, 0) : sp * (gs_ext_firefly_cap / max(sp_e, 1e-6));
                                sp_mod = true;
                            }
                            if (sp_mod) {
                                rough_spec[p] = pack(sp);
                            }
                        }
                    }
                    return;
                }
            }
        }
    }

    // Reconstruct full view-space position only for pixels that need normals/AO
    // (shared by `constant > 0.0` so `normal_at` and `compute_ao` compile once).
    float3 c = view_pos(p, size, cz);

    // Exact GBuffer world normal -> view space; fallback to depth-derivative.
    float3 n;
    if (has_normal && gs_rcam.valid) {
        float3 n_ws = decode_gbuf_normal_ws(gbuf_normal.Load(int3(p, 0)).rgb);
        n = normalize(float3(dot(n_ws, gs_rcam.right), dot(n_ws, gs_rcam.up), dot(n_ws, gs_rcam.forward)));
        // Keep grazing back-facing foliage/two-sided cards facing the eye.
        float nc = dot(n, c);
        if (nc > 0.0 && nc * nc > 0.1225 * dot(c, c)) n = -n;
    } else {
        n = normal_at(p, size, c);
    }

    float3 found_u = 0;
    float near_open_n = 0.0;
    uint sp_found_u_p = 0u;
    float sp_win_open = 0.0;
    bool need_ao = true;
    if (constant <= 0.0) {
        float3 dir_est = all + (1.25 * inv_sum) * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n));
        dir_est = clamp(dir_est, 0.2 * all, 2.5 * all);

        // Blend directional bounce with stable warm/neutral room base & hemisphere
        // tint so turning the camera away from windows never collapses room light.
        float hemi = 0.65 + 0.35 * saturate(n.y * 0.5 + 0.5);
        found_u = lerp(dir_est, gs_room_base * hemi, lerp(0.15, 0.45, int_w));
        if (int_w > 0.01) {
            float3 int_floor = gs_room_base * (0.72 * hemi);
            found_u = lerp(found_u, max(found_u, int_floor), int_w);
        }
        found_u *= level;

        // Precompute interior sky/specular directional terms BEFORE `compute_ao` so
        // `sr/sg/sb/so/all/inv_sum` (20 VGPRs) die before `compute_ao`'s tap loads.
        // Pack `sp_found_u` into R9G9B9E5 (1 VGPR instead of 3, matching `rough_spec`)
        // to keep `raise_ext` under the 64-VGPR Wave64 occupancy cliff on RDNA4.
        near_open_n = int_w > 0.01 ? saturate((so.w + 2.0 * dot(so.xyz, n)) * inv_sum) : 0.0;
        if (has_rough_spec && int_w > 0.20) {
            float3 r = reflect(normalize(c), n);
            float3 sp_dir = all + (1.5 * inv_sum) * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r));
            sp_dir = clamp(sp_dir, 0.15 * all, 3.0 * all);
            sp_found_u_p = pack(lerp(sp_dir, gs_room_base, 0.40) * level);
            float near_open_r = saturate((so.w + 2.0 * dot(so.xyz, r)) * inv_sum);
            sp_win_open = saturate((near_open_r - 0.18) * 2.5) * saturate(r.z * 2.0);
        }

        float est_u = max(dot(found_u, LUMA), 1e-6);
        float max_lack = saturate(1.0 - typical / est_u);
        float max_lift = max(max_lack, hole_ext);
        bool ext_clamp_ao = (has_ext_l > min_top) && (est_u * most_r > min_top);
        float3 was_clamped = (has_ext_l > min_top && !ext_clamp_ao) ? (was * (min_top / max(has_ext_l, 1e-6))) : was;
        bool ext_lift_ao = (max_lift > 0.0) && any(found_u * max_lift > was_clamped);
        need_ao = int_w > 0.01 || is_probe || ext_clamp_ao || ext_lift_ao;
    }

    float open = 1.0;
    if (need_ao) {
        float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
        open = compute_ao(p, size, c, n, noise, px);
    }
    if (constant > 0.0) {
        light[p] = pack(float3(1.0, 0.98, 0.94) * constant * open);
        return;
    }
    float3 written = was;
    float3 found = found_u * open;
    float estimate = max(dot(found, LUMA), 1e-6);

    written = was;
    if (int_w < 0.99) {
        float top = max(estimate * most_r, min_top);
        float lack = saturate(1.0 - typical / estimate);
        float lift = max(lack, hole_ext);
        if (has_ext_l > top) {
            written *= top / max(has_ext_l, 1e-6);
        }
        if (lift > 0.0) {
            written = max(written, found * lift);
        }
    }
    if (int_w > 0.01) {
        float3 w_int = was;
        float has_e = energy(w_int);
        float window_allow = saturate((near_open_n - 0.16) * 2.5);
        float sky_cap = max(estimate * max(most_r, 3.0), 0.12);
        bool cool_leak = w_int.b > 1.10 * w_int.r && has_e > sky_cap * 0.90 && window_allow < 0.45;
        bool sky_leak = (is_sky_tinted(w_int) && has_e > estimate * 1.45 && window_allow < 0.5) || cool_leak;
        if (sky_leak) {
            float target_l = min(has_e, sky_cap * 0.85);
            float3 warm = found * (target_l / estimate);
            w_int = lerp(w_int * (target_l / max(has_e, 1e-6)), warm, 0.80 * (1.0 - window_allow));
        } else if (has_e > sky_cap * (1.0 + 1.5 * window_allow)) {
            float cap = sky_cap * (1.0 + 1.5 * window_allow);
            w_int *= cap / max(has_e, 1e-6);
        }
        w_int = max(w_int, found);
        written = int_w >= 0.99 ? w_int : lerp(written, w_int, int_w);
    }
    if (modified || any(abs(written - was) > 1e-5)) {
        light[p] = pack(written);
    }
#ifndef RO_STATS
    if (is_probe) {
        uint ignored;
        stats.InterlockedAdd(0u, 1u, ignored);
        stats.InterlockedAdd(4u, uint(min(left, 1000.0) * 256.0), ignored);
        stats.InterlockedAdd(8u, uint(min(estimate, 1000.0) * 256.0), ignored);
        stats.InterlockedAdd(12u, uint(min(dot(written, LUMA), 1000.0) * 256.0), ignored);
    }
#endif

    // Simultaneously clean Rough-Surface Specular GI (`u6`, `(1, 160)`/`(1, 168)`)
    // written by `CS_ScreenProbes_TemporalResolve*`! Applies race-free 3x3 `hi3`
    // firefly suppression (killing white star dots in dark hangars & TVs),
    // removes sky-blue indoor glow, and bounds indoor window-facing specular so
    // floors/tables/cardboard never blow out to solid white slabs.
    if (has_rough_spec) {
        uint px_fl = gs_px_flags[gi];
        bool sp_bad = (px_fl & 2u) != 0u;
        bool sp_chk = (px_fl & 16u) != 0u;
        float sp_e0 = gs_sluma[center_s];
        if (sp_bad || sp_chk || (int_w > 0.20 && sp_e0 > 1e-4) || sp_e0 > gs_ext_firefly_cap) {
            float3 sp = sp_bad ? float3(0, 0, 0) : unpack(gs_sp_u[gi]);
            bool sp_ff = false;
            if (!sp_bad && sp_chk) {
                float s_hi3 = tile_hi3_spec(uint2(uint(p.x) & 7u, uint(p.y) & 7u));
                sp = suppress_firefly_hi3(sp, s_hi3, int_w, true, sp_ff);
            }
            float sp_e = sp_ff ? energy(sp) : sp_e0;
            bool sp_mod = sp_bad || sp_ff;
            if (int_w > 0.20 && (sp_bad || sp_e > 1e-4)) {
                float3 sp_found = unpack(sp_found_u_p) * (0.35 + 0.65 * open);
                float sp_fl = max(dot(sp_found, LUMA), 1e-5);
                float win_open = sp_win_open;
                float sp_cap = max(most * 0.85 * sp_fl, 0.04);
                // Bounded window specular ceiling instead of unbounded `max(sp_e, sp_cap)`.
                float sp_win_cap = min(max(sp_cap * 2.5, 1.0), 3.0);
                float sp_top = lerp(sp_cap, min(max(sp_e, sp_cap), sp_win_cap), win_open * 0.45);
                if (sp_bad || sp_e > sp_top || (is_sky_tinted(sp) && sp_e > sp_fl * 1.15 && win_open < 0.4)) {
                    float scale = min(sp_top / max(sp_e, 1e-6), 1.0);
                    float3 out_sp = sp * scale;
                    float3 room_tint = sp_found * (min(sp_e, sp_top) / sp_fl);
                    float tint_w = is_sky_tinted(sp) ? 0.85 : smoothstep(0.5, 0.1, scale);
                    out_sp = lerp(out_sp, room_tint, tint_w * (1.0 - win_open * 0.6));
                    sp = lerp(sp, out_sp, smoothstep(0.20, 0.60, int_w));
                    sp_mod = true;
                }
            } else if (int_w <= 0.20 && (sp_bad || sp_e > gs_ext_firefly_cap)) {
                sp = sp_bad ? float3(0, 0, 0) : sp * (gs_ext_firefly_cap / max(sp_e, 1e-6));
                sp_mod = true;
            }
            if (sp_mod) {
                rough_spec[p] = pack(sp);
            }
        }
    }
}
#endif
#endif

#ifdef RAYMISS
// Post-`CS_RayMiss` half-resolution reflection bound (`1280x720`, R11G11B10F at
// `(1, 104)`). Verified against Xbox Scarlett `CS_RayMiss` disassembly:
// - `t0` (`RAYMISS_DEPTH`, `(1, 96)`) stores linear view-space Z in meters (NOT
//   hardware reversed-Z), with `0.0` on non-glass pixels during Alpha passes.
// - `t1` (`RAYMISS_META`, `(1, 88)`) packs the 12+12-bit octahedral world-space
//   surface normal `N` in bits 0..23, invalid/untraced flag in bit 29, and SSR
//   hit tag `1` in bits 30..31. True reflected ray is `reflect(V, N)`.
// - `extra_u & 3` carries `reflect_type` (`0 = Opaque`, `1 = Glass`, `2 = Water`).
Texture2D<uint> ray_meta : register(t1);
ByteAddressBuffer view_buf : register(t2);
RWTexture2D<float3> ray_out : register(u0);
groupshared CamFrame gs_rcf;
groupshared float4 gs_rbands[BANDS];
groupshared float gs_rsky_open;
groupshared float gs_rglobal_open;
groupshared float3 gs_rroom_base;
groupshared float gs_rfirefly_cap;
groupshared float gs_rtitle;
groupshared float gs_rinv_shown;
groupshared float gs_rinv_probe_e;
groupshared uint gs_rany_active;
groupshared uint gs_rzone_flags;
groupshared float gs_rluma[100];
#if defined(SM66) && defined(HAS_WAVE64)
groupshared float2 gs_rlocal[16];
groupshared float4 gs_rpt0[16];
groupshared float4 gs_rpt1[16];
groupshared float4 gs_rpt2[16];
groupshared float4 gs_rpsky[16];
groupshared float gs_rgrid_z[16];
#endif

void around_cached(int2 p, float2 size, float z, float noise, out uint q[4], out float w[4]) {
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float inv_z = rcp(max(z, 0.05));
    [unroll] for (int k = 0; k < 4; k++) {
        int2 at = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float there = cached_z_at(int2((float2(at) + 0.5) * float2(CACHED_W, CACHED_H) / float2(PX, PY)));
        float dz = there > 0.01 ? abs(there - z) * inv_z : 0.0;
        float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
        w[k] = (b.x * b.y + 1e-3) / (0.02 + dz);
        q[k] = uint(at.y * PX + at.x);
    }
}

#define RHI3_INSERT(v) { float _a = max(m1, v), _b = min(m1, v); float _c = max(m2, _b), _d = min(m2, _b); m1 = _a; m2 = _c; m3 = max(m3, _d); }
float raymiss_hi3(uint2 gtid) {
    uint r0 = gtid.y * 10u + gtid.x;
    uint r1 = r0 + 10u;
    uint r2 = r0 + 20u;
    float a = gs_rluma[r0], b = gs_rluma[r0 + 1u], c = gs_rluma[r0 + 2u];
    float ab_hi = max(a, b), ab_lo = min(a, b);
    float m1 = max(ab_hi, c), t = min(ab_hi, c);
    float m2 = max(ab_lo, t), m3 = min(ab_lo, t);
    RHI3_INSERT(gs_rluma[r1]);
    RHI3_INSERT(gs_rluma[r1 + 2u]);
    RHI3_INSERT(gs_rluma[r2]);
    RHI3_INSERT(gs_rluma[r2 + 1u]);
    RHI3_INSERT(gs_rluma[r2 + 2u]);
    return m3;
}
#undef RHI3_INSERT

#if defined(SM66) && defined(HAS_WAVE64)
[WaveSize(64)]
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void bound_raymiss(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    // Bijective 2x2 quad-swizzled coordinates inside the 8x8 tile: consecutive
    // 4-lane quads map to exact 2x2 pixel blocks for 3 distinct neighbor reads.
    uint qid = gi >> 2u;
    uint2 gxy = uint2(((qid & 3u) << 1u) | (gi & 1u), ((qid >> 2u) << 1u) | ((gi >> 1u) & 1u));
    int2 tile_p0 = int2(WaveReadLaneFirst(gid.x), WaveReadLaneFirst(gid.y)) * 8;
    float2 size = float2(width, height);
    int2 lim = int2(max(width, 1u) - 1u, max(height, 1u) - 1u);
    int2 p = tile_p0 + int2(gxy);
    int2 p_clamped = clamp(p, int2(0, 0), lim);
    bool in_bounds = uint(p.x) < width && uint(p.y) < height;
    uint packed = in_bounds ? ray_meta.Load(int3(p, 0)) : 0x20000000u;
    bool miss_px = in_bounds && (packed >> 30u) != 1u && (packed & 0x20000000u) == 0u;
    float z = miss_px ? depth.Load(int3(p_clamped, 0)) : 1000.0;
    bool active = miss_px && ok1(z) && z > 0.01 && z <= 900.0;
    if (!WaveActiveAnyTrue(active)) return;

    bool is_glass = (extra_u & 3u) == 1u;
    float rsky_open = 0.0;
    float rtitle = 0.0;
    float rinv_shown = 1e6;
    float rinv_probe_e = 0.0;
    float rfirefly_cap = 32.0;
    float glass_interior = 0.0;
    uint rzone_flags = 0u;
    uint need_bands_u = 0u;
    uint cache_ok_u = 0u;
    if (gi == 0u) {
        float4 sky_c = sky[FRAME_CACHE_SKY];
        if (sky_c.y == 1.0) {
            rsky_open = sky_c.x;
        } else {
            need_bands_u = 1u;
        }
        float4 meta_c = sky[FRAME_CACHE_META];
        if (meta_c.y == 1.0) {
            cache_ok_u = 1u;
            rtitle = meta_c.x;
            float day_w = sky[FRAME_CACHE_DAY].w;
            rfirefly_cap = day_w > 0.0 ? clamp(8.0 * day_w, 10.0, 40.0) : 32.0;
            float4 mc = sky[FRAME_CACHE_MISC];
            rinv_shown = mc.z;
            rinv_probe_e = mc.w;
        } else {
            rtitle = title_light();
            rinv_shown = rcp(max(dot(cells[CELLS].rgb, LUMA), 1e-6));
            float4 sp = sky_probe_mean();
            rinv_probe_e = sp.w > 0.0 ? rcp(max(energy(sp.rgb), 1e-6)) : 0.0;
            float day_w = daylight_reference().w;
            rfirefly_cap = day_w > 0.0 ? clamp(8.0 * day_w, 10.0, 40.0) : 32.0;
        }
        if (is_glass) {
            glass_interior = stencil_cache_ready() ? smoothstep(0.32, 0.65, cam_indoor_share()) : 0.0;
        } else {
            int2 c_mid = int2(((float2(gid.xy) * 8.0 + 4.0) / size) * float2(CACHED_W, CACHED_H));
            rzone_flags = zone_flags_3x3(c_mid);
        }
    }
    if (WaveReadLaneFirst(need_bands_u) != 0u) {
        float clear_v = 0.0, cnt_v = 0.0;
        if (gi < BANDS) {
            float4 my_band = sky[PX * PY + gi];
            clear_v = max(my_band.x, 0.0) * my_band.y;
            cnt_v = my_band.y;
        }
        clear_v += QuadReadAcrossX(clear_v); clear_v += QuadReadAcrossY(clear_v);
        cnt_v += QuadReadAcrossX(cnt_v); cnt_v += QuadReadAcrossY(cnt_v);
        float clear_sum = WaveReadLaneAt(clear_v, 0u) + WaveReadLaneAt(clear_v, 4u);
        float cnt_sum = WaveReadLaneAt(cnt_v, 0u) + WaveReadLaneAt(cnt_v, 4u);
        rsky_open = smoothstep(0.03, 0.15, clear_sum / max(cnt_sum, 1.0));
    } else {
        rsky_open = WaveReadLaneFirst(rsky_open);
    }
    rtitle = WaveReadLaneFirst(rtitle);
    rinv_shown = WaveReadLaneFirst(rinv_shown);
    rinv_probe_e = WaveReadLaneFirst(rinv_probe_e);
    rfirefly_cap = WaveReadLaneFirst(rfirefly_cap);
    glass_interior = WaveReadLaneFirst(glass_interior);
    rzone_flags = WaveReadLaneFirst(rzone_flags);
    bool cache_ok = WaveReadLaneFirst(cache_ok_u) != 0u;

    float gl = rinv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, rtitle * rinv_probe_e) : 1.0;
    float rglobal_open = max(gl * rsky_open, gl * smoothstep(OUT_FROM, OUT_TO, rtitle * rinv_shown));

    float3 raw_was = ray_out[p_clamped];
    bool raw_bad = garbage_refl(raw_was);
    float raw_e = raw_bad ? 0.0 : energy(raw_was);

    int2 tile_p1 = min(tile_p0 + 7, lim);
    float2 g_lo = (float2(tile_p0) + 0.5) / size * float2(PX, PY) - 0.7501;
    float2 g_hi = (float2(tile_p1) + 0.5) / size * float2(PX, PY) - 0.2499;
    int2 cmin = WaveReadLaneFirst(clamp(int2(floor(g_lo)), int2(0, 0), int2(PX - 1, PY - 1)));
    int2 cmax = WaveReadLaneFirst(clamp(int2(floor(g_hi)) + 1, int2(0, 0), int2(PX - 1, PY - 1)));
    int2 cspan = cmax - cmin;
    bool rpt_fit = !is_glass && cspan.x < 4 && cspan.y < 4;

    bool fast_glass_tile = is_glass && glass_interior < 0.25;
    bool cand_fast_ext = !is_glass && (rzone_flags & 1u) == 0u && air <= 0.0 && rglobal_open >= 1.0;
    bool fast_ext_tile = fast_glass_tile || cand_fast_ext;
    if (cand_fast_ext && probe != 0u) {
        uint block_fast_ok = 0u;
        if (gi == 0u && rpt_fit) {
            float t_probe = rinv_probe_e > 0.0 ? (LIT_TO / rinv_probe_e) : 0.0;
            float t_out = rsky_open >= 1.0 ? 0.0 : (OUT_TO / rinv_shown);
            float fast_thresh = max(t_probe, t_out) * 1.0002;
            int2 bmin = cmin >> 3;
            int2 bmax = cmax >> 3;
            bool all_ok = true;
            [unroll] for (int by = 0; by <= 1; by++) {
                int cy = bmin.y + by;
                if (cy <= bmax.y) {
                    [unroll] for (int bx = 0; bx <= 1; bx++) {
                        int cx = bmin.x + bx;
                        if (cx <= bmax.x) {
                            float2 bm = sky[LOCAL_MIN_AT + uint(cy * 20 + cx)].xy;
                            if (bm.y != 1.0 || bm.x < fast_thresh) {
                                all_ok = false;
                            }
                        }
                    }
                }
            }
            block_fast_ok = all_ok ? 1u : 0u;
        }
        if (WaveReadLaneFirst(block_fast_ok) == 0u) {
            bool fast_blocked_lane = false;
            if (!rpt_fit) {
                fast_blocked_lane = true;
            } else if (gi < 16u) {
                int dx = int(gi & 3u);
                int dy = int(gi >> 2u);
                if (dx <= cspan.x && dy <= cspan.y) {
                    int2 cxy = cmin + int2(dx, dy);
                    uint q = uint(cxy.y * PX + cxy.x);
                    float2 lt = sky[LOCAL_AT + q].xy;
                    gs_rlocal[gi] = lt;
                    if (lt.y > 0.0) {
                        float lit = rinv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, lt.x * rinv_probe_e) : 1.0;
                        float vo = max(lit * rsky_open, lit * smoothstep(OUT_FROM, OUT_TO, lt.x * rinv_shown));
                        if (vo < 1.0) {
                            fast_blocked_lane = true;
                        }
                    }
                }
            }
            fast_ext_tile = !WaveActiveAnyTrue(fast_blocked_lane);
        }
    }

    uint center_s = (gxy.y + 1u) * 10u + (gxy.x + 1u);

    if (fast_ext_tile) {
        // Exact tile-wide fast-ext / outdoor-glass early-out: skips `decode_view288`,
        // `gs_rbands`, `room_bounce_base`, `points[]`/`sky[]`, and halo loads!
        float f_mul = is_glass ? lerp(3.2, 2.2, glass_interior) : 3.2;
        float f_add = is_glass ? lerp(0.16, 0.035, glass_interior) : 0.16;
        bool need_r_hi3 = WaveActiveAnyTrue(active && raw_e > f_add);
        if (need_r_hi3) {
            float r_qlo = min(QuadReadAcrossX(raw_e), min(QuadReadAcrossY(raw_e), QuadReadAcrossDiagonal(raw_e)));
            float r_cap_q = min(f_mul * r_qlo + f_add, rfirefly_cap) * 0.999;
            need_r_hi3 = WaveActiveAnyTrue(active && raw_e > max(f_add, r_cap_q));
        }
        if (!need_r_hi3) {
            if (active && raw_bad) {
                ray_out[p] = float3(0, 0, 0);
            }
            return;
        }
        gs_rluma[center_s] = raw_e;
        if (gi < 36u) {
            uint2 hxy = HALO_XY[gi];
            gs_rluma[hxy.y * 10u + hxy.x] = 0.0;
        }
        GroupMemoryBarrier();
        float r_hi3 = 0.0;
        bool r_chk = false;
        if (active && raw_e > f_add) {
            r_hi3 = raymiss_hi3(gxy);
            float r_cap_lo = min(f_mul * r_hi3 + f_add, rfirefly_cap) * 0.999;
            r_chk = raw_e > r_cap_lo;
        }
        uint r_em = (WaveActiveAnyTrue(r_chk && gxy.y == 0u) ? 1u : 0u)
            | (WaveActiveAnyTrue(r_chk && gxy.y == 7u) ? 2u : 0u)
            | (WaveActiveAnyTrue(r_chk && gxy.x == 0u) ? 4u : 0u)
            | (WaveActiveAnyTrue(r_chk && gxy.x == 7u) ? 8u : 0u);
        if (r_em != 0u) {
            if (gi < 36u) {
                uint2 hxy = HALO_XY[gi];
                uint hm = (hxy.y == 0u ? 1u : 0u)
                    | (hxy.y == 9u ? 2u : 0u)
                    | (hxy.x == 0u ? 4u : 0u)
                    | (hxy.x == 9u ? 8u : 0u);
                if ((r_em & hm) != 0u) {
                    int2 tp = clamp(tile_p0 - 1 + int2(hxy), int2(0, 0), lim);
                    float3 rc = ray_out[tp];
                    gs_rluma[hxy.y * 10u + hxy.x] = garbage_refl(rc) ? 0.0 : energy(rc);
                }
            }
            GroupMemoryBarrier();
            if (r_chk) {
                r_hi3 = raymiss_hi3(gxy);
            }
        }
        if (active) {
            if (raw_bad) {
                ray_out[p] = float3(0, 0, 0);
            } else if (r_chk) {
                float ff_cap = min(f_mul * r_hi3 + f_add, rfirefly_cap);
                if (raw_e > ff_cap) {
                    ray_out[p] = raw_was * (ff_cap / max(raw_e, 1e-6));
                }
            }
        }
        return;
    }

    // Surviving interior/boundary tiles: load bands, CamFrame, room_base, and 4x4 patch into LDS.
    if (gi < BANDS) {
        gs_rbands[gi] = sky[PX * PY + gi];
    }
    CamFrame cf = (CamFrame)0;
    float3 rroom_base = float3(0, 0, 0);
    if (gi == 0u) {
        cf = decode_view288(view_buf);
        rroom_base = cache_ok ? sky[FRAME_CACHE_ROOM].rgb : room_bounce_base();
    }
    cf.right = WaveReadLaneFirst(cf.right);
    cf.up = WaveReadLaneFirst(cf.up);
    cf.forward = WaveReadLaneFirst(cf.forward);
    cf.valid = WaveReadLaneFirst(cf.valid ? 1u : 0u) != 0u;
    rroom_base = WaveReadLaneFirst(rroom_base);

    if (rpt_fit && gi < 16u) {
        int dx = int(gi & 3u);
        int dy = int(gi >> 2u);
        if (dx <= cspan.x && dy <= cspan.y) {
            int2 cxy = cmin + int2(dx, dy);
            uint q = uint(cxy.y * PX + cxy.x);
            gs_rgrid_z[gi] = cached_z_at(int2((float2(cxy) + 0.5) * float2(CACHED_W, CACHED_H) / float2(PX, PY)));
            if (!(cand_fast_ext && probe != 0u)) {
                gs_rlocal[gi] = sky[LOCAL_AT + q].xy;
            }
            uint at0 = q * 3u;
            gs_rpt0[gi] = points[at0];
            gs_rpt1[gi] = points[at0 + 1u];
            gs_rpt2[gi] = points[at0 + 2u];
            gs_rpsky[gi] = sky[q];
        }
    }

    float r_hi3_val = 0.0;
    bool r_hi3_valid = false;
    bool need_r_hi3_int = WaveActiveAnyTrue(active && raw_e > 0.035);
    if (need_r_hi3_int) {
        float r_qlo_int = min(QuadReadAcrossX(raw_e), min(QuadReadAcrossY(raw_e), QuadReadAcrossDiagonal(raw_e)));
        float r_cap_q_int = min(2.2 * r_qlo_int + 0.035, rfirefly_cap) * 0.999;
        need_r_hi3_int = WaveActiveAnyTrue(active && raw_e > max(0.035, r_cap_q_int));
    }
    if (need_r_hi3_int) {
        gs_rluma[center_s] = raw_e;
        if (gi < 36u) {
            uint2 hxy = HALO_XY[gi];
            gs_rluma[hxy.y * 10u + hxy.x] = 0.0;
        }
        GroupMemoryBarrier();
        bool r_chk_int = false;
        if (active && raw_e > 0.035) {
            r_hi3_val = raymiss_hi3(gxy);
            r_hi3_valid = true;
            float r_cap_lo = min(2.2 * r_hi3_val + 0.035, rfirefly_cap) * 0.999;
            r_chk_int = raw_e > r_cap_lo;
        }
        uint r_em_int = (WaveActiveAnyTrue(r_chk_int && gxy.y == 0u) ? 1u : 0u)
            | (WaveActiveAnyTrue(r_chk_int && gxy.y == 7u) ? 2u : 0u)
            | (WaveActiveAnyTrue(r_chk_int && gxy.x == 0u) ? 4u : 0u)
            | (WaveActiveAnyTrue(r_chk_int && gxy.x == 7u) ? 8u : 0u);
        if (r_em_int != 0u) {
            if (gi < 36u) {
                uint2 hxy = HALO_XY[gi];
                uint hm = (hxy.y == 0u ? 1u : 0u)
                    | (hxy.y == 9u ? 2u : 0u)
                    | (hxy.x == 0u ? 4u : 0u)
                    | (hxy.x == 9u ? 8u : 0u);
                if ((r_em_int & hm) != 0u) {
                    int2 tp = clamp(tile_p0 - 1 + int2(hxy), int2(0, 0), lim);
                    float3 rc = ray_out[tp];
                    gs_rluma[hxy.y * 10u + hxy.x] = garbage_refl(rc) ? 0.0 : energy(rc);
                }
            }
            GroupMemoryBarrier();
            if (r_chk_int) {
                r_hi3_val = raymiss_hi3(gxy);
            }
        }
    }
    GroupMemoryBarrier();
    if (!active) return;

    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    float3 c = float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
    float2 uv = (float2(p) + 0.5) / size;
    float interior = is_glass ? glass_interior : smooth_interior_fast(uv, c.z, rzone_flags);

    float ff_cap = rfirefly_cap;
    if (r_hi3_valid && raw_e > lerp(0.16, 0.035, interior)) {
        ff_cap = min(lerp(3.2 * r_hi3_val + 0.16, 2.2 * r_hi3_val + 0.035, interior), rfirefly_cap);
    }

    if (interior < 0.25 && (is_glass || (probe == 0u && air <= 0.0 && rglobal_open >= 1.0))) {
        if (raw_bad || raw_e > ff_cap) {
            ray_out[p] = raw_bad ? float3(0, 0, 0) : raw_was * (ff_cap / max(raw_e, 1e-6));
        }
        return;
    }

    float3 n_ws = decode_oct12_ws(packed);
    float3 v_vs = normalize(c);
    float3 n_vs = cf.valid ? world_dir_to_view(cf, n_ws) : -v_vs;
    if (dot(n_vs, v_vs) > 0.0) n_vs = -n_vs;
    float3 r = reflect(v_vs, n_vs);

    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float sum = 0;
    float local_sum = 0, local_w = 0;
    if (rpt_fit) {
        float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise_at(p) - 0.5) * 0.5;
        int2 g0 = int2(floor(g));
        float2 f = g - float2(g0);
        float inv_z = rcp(max(c.z, 0.05));
        [unroll] for (int k = 0; k < 4; k++) {
            int2 at_c = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
            int2 rel = at_c - cmin;
            uint li = uint(rel.y * 4 + rel.x);
            float there = gs_rgrid_z[li];
            float dz = there > 0.01 ? abs(there - c.z) * inv_z : 0.0;
            float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
            float wk = (b.x * b.y + 1e-3) * rcp(0.02 + dz);
            sr += wk * gs_rpt0[li];
            sg += wk * gs_rpt1[li];
            sb += wk * gs_rpt2[li];
            so += wk * gs_rpsky[li];
            sum += wk;
            if (probe != 0u && interior < 0.5) {
                float2 lt = gs_rlocal[li];
                if (lt.y > 0.0) {
                    local_sum += wk * lt.x;
                    local_w += wk;
                }
            }
        }
    } else {
        float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise_at(p) - 0.5) * 0.5;
        int2 g0 = int2(floor(g));
        float2 f = g - float2(g0);
        float inv_z = rcp(max(c.z, 0.05));
        uint kn4 = ((width | height) != 0u) ? 4u : 0u;
        [loop] for (uint k = 0u; k < kn4; k++) {
            int2 at_c = clamp(g0 + int2(int(k & 1u), int(k >> 1u)), int2(0, 0), int2(PX, PY) - 1);
            uint qk = uint(at_c.y * PX + at_c.x);
            float there = cached_z_at(int2((float2(at_c) + 0.5) * float2(CACHED_W, CACHED_H) / float2(PX, PY)));
            float dz = there > 0.01 ? abs(there - c.z) * inv_z : 0.0;
            float2 b = float2((k & 1u) != 0u ? f.x : 1.0 - f.x, (k >> 1u) != 0u ? f.y : 1.0 - f.y);
            float wk = (b.x * b.y + 1e-3) * rcp(0.02 + dz);
            uint at0 = qk * 3u;
            sr += wk * points[at0];
            sg += wk * points[at0 + 1u];
            sb += wk * points[at0 + 2u];
            so += wk * sky[qk];
            sum += wk;
            if (probe != 0u && interior < 0.5) {
                float4 lt = sky[LOCAL_AT + qk];
                if (lt.y > 0.0) {
                    local_sum += wk * lt.x;
                    local_w += wk;
                }
            }
        }
    }
    float inv_sum = rcp(sum);
    float3 all = max(float3(sr.w, sg.w, sb.w) * inv_sum, 0.0);
    float3 found = all + (1.5 * inv_sum) * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r));
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, rroom_base, interior * 0.25) * level;

    float near_open = saturate((so.w + 2.0 * dot(so.xyz, r)) * inv_sum);
    float open = 0.0;
    float place_title = 0.0;

    if (interior >= 0.5) {
        open = saturate((near_open - 0.18) * 2.5) * saturate(r.z * 2.5) * 0.65;
        place_title = 0.0;
    } else {
        place_title = local_w > 0.0 ? local_sum / local_w : rtitle;
        float lit = rinv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, place_title * rinv_probe_e) : 1.0;
        float view_open = max(lit * rsky_open, lit * smoothstep(OUT_FROM, OUT_TO, place_title * rinv_shown));
        float4 lowest = gs_rbands[0];
        float b = saturate((r.y - lowest.z) / max(lowest.w - lowest.z, 1e-4)) * BANDS - 0.5;
        uint b0 = uint(clamp(floor(b), 0.0, BANDS - 1.0)), b1 = min(b0 + 1u, BANDS - 1u);
        float s0 = gs_rbands[b0].x, s1 = gs_rbands[b1].x;
        s0 = s0 < 0.0 ? max(s1, 0.0) : s0;
        s1 = s1 < 0.0 ? s0 : s1;
        float far_open = lerp(s0, s1, saturate(b - float(b0)));
        float ext_open = max(lerp(far_open, near_open, saturate(r.z * 2.0)), view_open);
        float win_open = saturate((near_open - 0.18) * 2.5) * saturate(r.z * 2.5) * 0.65;
        open = lerp(ext_open, win_open, smoothstep(0.2, 0.5, interior));
    }

    bool bad = raw_bad;
    float3 was = bad ? float3(0, 0, 0) : raw_was;
    float has = raw_e;
    if (has > ff_cap) {
        was *= ff_cap / max(has, 1e-6);
        has = ff_cap;
        bad = true;
    }
    if (open >= 1.0 && air <= 0.0) {
        if (bad) ray_out[p] = was;
        return;
    }

    float fl = max(dot(found, LUMA), 1e-5);
    float cap = most * max(fl, place_title);
    if (interior >= 0.5) cap = max(cap, 0.04);
    float open_hi = interior >= 0.35 ? min(max(has, cap), min(max(cap * 2.5, 1.2), 3.5)) : max(has, cap);
    float top = lerp(cap, open_hi, open);
    bool modified = bad;
    if (has > top || (interior >= 0.5 && is_sky_tinted(was) && has > fl * 1.15 && open < 0.35)) {
        float scale = min(top / max(has, 1e-6), 1.0);
        was *= scale;
        float3 room_tint = found * (min(has, top) / fl);
        float tint_w = (interior >= 0.5 && is_sky_tinted(raw_was)) ? 0.90 : smoothstep(0.45, 0.1, scale);
        was = lerp(was, room_tint, tint_w * (1.0 - open * 0.7));
        modified = true;
    }
    if (air > 0.0) {
        float3 floor_v = air * found;
        if (any(floor_v > was)) {
            was = max(was, floor_v);
            modified = true;
        }
    }
    if (modified) {
        ray_out[p] = was;
    }
}
#else
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void bound_raymiss(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    float2 size = float2(width, height);
    int2 lim = int2(max(width, 1u) - 1u, max(height, 1u) - 1u);
    int2 p = int2(at.xy);
    int2 p_clamped = clamp(p, int2(0, 0), lim);
    bool in_bounds = at.x < width && at.y < height;
    uint packed = in_bounds ? ray_meta.Load(int3(p, 0)) : 0x20000000u;
    bool miss_px = in_bounds && (packed >> 30u) != 1u && (packed & 0x20000000u) == 0u;
    float z = miss_px ? depth.Load(int3(p_clamped, 0)) : 1000.0;
    bool active = miss_px && ok1(z) && z > 0.01 && z <= 900.0;

    if (gi == 0u) {
        gs_rany_active = 0u;
    }
    GroupMemoryBarrierWithGroupSync();
    if (active) {
        gs_rany_active = 1u;
    }
    GroupMemoryBarrierWithGroupSync();
    if (gs_rany_active == 0u) return;

    bool is_glass = (extra_u & 3u) == 1u;
    if (gi < BANDS) gs_rbands[gi] = sky[PX * PY + gi];
    float3 raw_was = ray_out[p_clamped];
    bool raw_bad = garbage_refl(raw_was);
    float raw_e = raw_bad ? 0.0 : energy(raw_was);
    gs_rluma[(gtid.y + 1u) * 10u + (gtid.x + 1u)] = raw_e;
    if (gi < 36u) {
        int2 tile_base = int2(gid.xy) * 8 - 1;
        uint2 hxy = HALO_XY[gi];
        int2 tp = clamp(tile_base + int2(hxy), int2(0, 0), lim);
        float3 rc = ray_out[tp];
        gs_rluma[hxy.y * 10u + hxy.x] = garbage_refl(rc) ? 0.0 : energy(rc);
    } else if (gi == 36u) {
        gs_rcf = decode_view288(view_buf);
    } else if (gi == 37u) {
        float4 meta_c = sky[FRAME_CACHE_META];
        if (meta_c.y == 1.0) {
            gs_rroom_base = sky[FRAME_CACHE_ROOM].rgb;
            float day_w = sky[FRAME_CACHE_DAY].w;
            gs_rfirefly_cap = day_w > 0.0 ? clamp(8.0 * day_w, 10.0, 40.0) : 32.0;
        } else {
            gs_rroom_base = room_bounce_base();
            float4 day = daylight_reference();
            gs_rfirefly_cap = day.w > 0.0 ? clamp(8.0 * day.w, 10.0, 40.0) : 32.0;
        }
    } else if (gi == 38u) {
        int2 c_mid = int2(((float2(gid.xy) * 8.0 + 4.0) / size) * float2(CACHED_W, CACHED_H));
        gs_rzone_flags = is_glass ? 0u : zone_flags_3x3(c_mid);
    } else if (gi == 39u) {
        float4 sky_c = sky[FRAME_CACHE_SKY];
        float sky_open_v;
        if (sky_c.y == 1.0) {
            sky_open_v = sky_c.x;
        } else {
            float clear = 0, counted = 0;
            [unroll] for (uint band = 0u; band < BANDS; band++) {
                float4 bd = sky[PX * PY + band];
                clear += max(bd.x, 0.0) * bd.y;
                counted += bd.y;
            }
            sky_open_v = smoothstep(0.03, 0.15, clear / max(counted, 1.0));
        }
        gs_rsky_open = sky_open_v;
        float4 meta_c = sky[FRAME_CACHE_META];
        float gt, inv_shown, inv_pe;
        if (meta_c.y == 1.0) {
            gt = meta_c.x;
            float4 mc = sky[FRAME_CACHE_MISC];
            inv_shown = mc.z;
            inv_pe = mc.w;
        } else {
            gt = title_light();
            inv_shown = rcp(max(dot(cells[CELLS].rgb, LUMA), 1e-6));
            float4 sp = sky_probe_mean();
            inv_pe = sp.w > 0.0 ? rcp(max(energy(sp.rgb), 1e-6)) : 0.0;
        }
        gs_rtitle = gt;
        gs_rinv_shown = inv_shown;
        gs_rinv_probe_e = inv_pe;
        float gl = inv_pe > 0.0 ? smoothstep(LIT_FROM, LIT_TO, gt * inv_pe) : 1.0;
        gs_rglobal_open = max(gl * sky_open_v, gl * smoothstep(OUT_FROM, OUT_TO, gt * inv_shown));
    }
    GroupMemoryBarrierWithGroupSync();
    if (!active) return;

    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    float3 c = float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);

    float2 uv = (float2(p) + 0.5) / size;
    float interior = is_glass
        ? (stencil_cache_ready() ? smoothstep(0.32, 0.65, cam_indoor_share()) : 0.0)
        : smooth_interior_fast(uv, c.z, gs_rzone_flags);

    float ff_cap = gs_rfirefly_cap;
    if (raw_e > lerp(0.16, 0.035, interior)) {
        float r_hi3 = raymiss_hi3(gtid.xy);
        ff_cap = min(lerp(3.2 * r_hi3 + 0.16, 2.2 * r_hi3 + 0.035, interior), gs_rfirefly_cap);
    }

    if (interior < 0.25 && (is_glass || (probe == 0u && air <= 0.0 && gs_rglobal_open >= 1.0))) {
        if (raw_bad || raw_e > ff_cap) {
            ray_out[p] = raw_bad ? float3(0, 0, 0) : raw_was * (ff_cap / max(raw_e, 1e-6));
        }
        return;
    }

    uint q[4];
    float w[4];
    around_cached(p, size, c.z, noise_at(p), q, w);

    float3 n_ws = decode_oct12_ws(packed);
    CamFrame cf = gs_rcf;
    float3 v_vs = normalize(c);
    float3 n_vs = cf.valid ? world_dir_to_view(cf, n_ws) : -v_vs;
    if (dot(n_vs, v_vs) > 0.0) n_vs = -n_vs;
    float3 r = reflect(v_vs, n_vs);

    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float sum = 0;
    float local_sum = 0, local_w = 0;
    [unroll] for (int k = 0; k < 4; k++) {
        uint at0 = q[k] * 3u;
        sr += w[k] * points[at0];
        sg += w[k] * points[at0 + 1u];
        sb += w[k] * points[at0 + 2u];
        so += w[k] * sky[q[k]];
        sum += w[k];
        if (probe != 0u) {
            float4 lt = sky[LOCAL_AT + q[k]];
            if (lt.y > 0.0) {
                local_sum += w[k] * lt.x;
                local_w += w[k];
            }
        }
    }
    float3 all = max(float3(sr.w, sg.w, sb.w) / sum, 0.0);
    float3 found = all + 1.5 * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, gs_rroom_base, interior * 0.25) * level;

    float near_open = saturate(so.w / sum + 2.0 * dot(so.xyz, r) / sum);
    float open = 0.0;
    float place_title = 0.0;

    if (interior >= 0.5) {
        open = saturate((near_open - 0.18) * 2.5) * saturate(r.z * 2.5) * 0.65;
        place_title = 0.0;
    } else {
        place_title = local_w > 0.0 ? local_sum / local_w : gs_rtitle;
        float lit = gs_rinv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, place_title * gs_rinv_probe_e) : 1.0;
        float view_open = max(lit * gs_rsky_open, lit * smoothstep(OUT_FROM, OUT_TO, place_title * gs_rinv_shown));
        float4 lowest = gs_rbands[0];
        float b = saturate((r.y - lowest.z) / max(lowest.w - lowest.z, 1e-4)) * BANDS - 0.5;
        uint b0 = uint(clamp(floor(b), 0.0, BANDS - 1.0)), b1 = min(b0 + 1u, BANDS - 1u);
        float s0 = gs_rbands[b0].x, s1 = gs_rbands[b1].x;
        s0 = s0 < 0.0 ? max(s1, 0.0) : s0;
        s1 = s1 < 0.0 ? s0 : s1;
        float far_open = lerp(s0, s1, saturate(b - float(b0)));
        float ext_open = max(lerp(far_open, near_open, saturate(r.z * 2.0)), view_open);
        float win_open = saturate((near_open - 0.18) * 2.5) * saturate(r.z * 2.5) * 0.65;
        open = lerp(ext_open, win_open, smoothstep(0.2, 0.5, interior));
    }

    bool bad = raw_bad;
    float3 was = bad ? float3(0, 0, 0) : raw_was;
    float has = raw_e;
    if (has > ff_cap) {
        was *= ff_cap / max(has, 1e-6);
        has = ff_cap;
        bad = true;
    }
    if (open >= 1.0 && air <= 0.0) {
        if (bad) ray_out[p] = was;
        return;
    }

    float fl = max(dot(found, LUMA), 1e-5);
    float cap = most * max(fl, place_title);
    if (interior >= 0.5) cap = max(cap, 0.04);
    float open_hi = interior >= 0.35 ? min(max(has, cap), min(max(cap * 2.5, 1.2), 3.5)) : max(has, cap);
    float top = lerp(cap, open_hi, open);
    bool modified = bad;
    if (has > top || (interior >= 0.5 && is_sky_tinted(was) && has > fl * 1.15 && open < 0.35)) {
        float scale = min(top / max(has, 1e-6), 1.0);
        was *= scale;
        float3 room_tint = found * (min(has, top) / fl);
        float tint_w = (interior >= 0.5 && is_sky_tinted(raw_was)) ? 0.90 : smoothstep(0.45, 0.1, scale);
        was = lerp(was, room_tint, tint_w * (1.0 - open * 0.7));
        modified = true;
    }
    if (air > 0.0) {
        float3 floor_v = air * found;
        if (any(floor_v > was)) {
            was = max(was, floor_v);
            modified = true;
        }
    }
    if (modified) {
        ray_out[p] = was;
    }
}
#endif
#endif

#ifdef MIRROR_EXT
// Full-res reflection stand-in after `CS_TemporalResolve*` (Opaque, Glass,
// Water). Uses `depth_tex` as `Texture2D<float4>` so Glass passes can read
// channel `.y` of Alpha Depth `(0, 936)` (`t58`, `extra_u & 4`) even when its
// resolution differs from the full-res output, and classifies Glass by
// `cam_indoor_share()` rather than the opaque wall behind the window.
Texture2D<float4> depth_tex : register(t0);
RWTexture2D<uint> light : register(u0);
#if !(defined(SM66) && defined(HAS_WAVE64))
groupshared uint gs_many_active;
groupshared uint gs_mneed_hi3;
groupshared uint gs_mfast_blocked;
groupshared float gs_msky_open;
groupshared float gs_mglobal_open;
groupshared float3 gs_mroom_base;
groupshared float gs_mfirefly_cap;
groupshared float gs_mtitle;
groupshared float gs_minv_shown;
groupshared float gs_minv_probe_e;
groupshared uint gs_mzone_flags;
groupshared uint gs_muse_grid_z;
groupshared int2 gs_mpt_min;
groupshared int2 gs_mpt_span;
groupshared uint gs_mpt_fit;
#endif
groupshared float4 gs_mbands[BANDS];
groupshared float gs_mgrid_z[16];
groupshared float2 gs_mlocal[16];
#if defined(SM66) && defined(HAS_WAVE64)
groupshared float4 gs_mpt0[16];
groupshared float4 gs_mpt1[16];
groupshared float4 gs_mpt2[16];
groupshared float4 gs_mpsky[16];
#endif
groupshared float gs_mluma[100];

#define MHI3_INSERT(v) { float _a = max(m1, v), _b = min(m1, v); float _c = max(m2, _b), _d = min(m2, _b); m1 = _a; m2 = _c; m3 = max(m3, _d); }

float mirror_hi3(uint2 gtid) {
    uint r0 = gtid.y * 10u + gtid.x;
    uint r1 = r0 + 10u;
    uint r2 = r0 + 20u;
    float v0 = gs_mluma[r0], v1 = gs_mluma[r0 + 1u], v2 = gs_mluma[r0 + 2u];
    float m1 = max(v0, v1), m2 = min(v0, v1);
    float _t = max(m1, v2), _l = min(m1, v2);
    float m3 = min(m2, _l); m2 = max(m2, _l); m1 = _t;
    MHI3_INSERT(gs_mluma[r1]);
    MHI3_INSERT(gs_mluma[r1 + 2u]);
    MHI3_INSERT(gs_mluma[r2]);
    MHI3_INSERT(gs_mluma[r2 + 1u]);
    MHI3_INSERT(gs_mluma[r2 + 2u]);
    return m3;
}
#undef MHI3_INSERT

float seen_mirror_z(int2 p, float2 size, int2 dsize, bool is_glass, bool use_ch1) {
    int2 dp = is_glass
        ? clamp(int2((float2(p) + 0.5) * float2(dsize) / size), int2(0, 0), dsize - 1)
        : clamp(p, int2(0, 0), dsize - 1);
    float4 s = depth_tex.Load(int3(dp, 0));
    float d = use_ch1 ? s.y : s.x;
    return min(near * rcp(max(d, 1e-7)), 1000.0);
}

float3 seen_mirror(int2 p, float2 size, int2 dsize, bool is_glass, bool use_ch1) {
    float z = seen_mirror_z(p, size, dsize, is_glass, use_ch1);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

void around_mirror(int2 p, float2 size, int2 dsize, bool is_glass, bool use_ch1, bool use_grid_z, float z, float noise, out uint q[4], out float w[4]) {
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float inv_z = rcp(max(z, 0.05));
    [unroll] for (int k = 0; k < 4; k++) {
        int2 at = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        uint idx = uint(at.y * PX + at.x);
        float there = is_glass
            ? cached_z_at(int2((float2(at) + 0.5) * float2(CACHED_W, CACHED_H) / float2(PX, PY)))
            : (use_grid_z
                ? cached_grid_z(idx)
                : seen_mirror(int2((float2(at) + 0.5) * size / float2(PX, PY)), size, dsize, false, use_ch1).z);
        float dz = (is_glass && there <= 0.01) ? 0.0 : abs(there - z) * inv_z;
        float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
        w[k] = (b.x * b.y + 1e-3) / (0.02 + dz);
        q[k] = idx;
    }
}

#if defined(SM66) && defined(HAS_WAVE64)
[WaveSize(64)]
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void mirror_ext(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    // Bijective 2x2 quad-swizzled coordinates inside the 8x8 tile: consecutive
    // 4-lane quads map to exact 2x2 pixel blocks for 3 distinct neighbor reads.
    uint qid = gi >> 2u;
    uint2 gxy = uint2(((qid & 3u) << 1u) | (gi & 1u), ((qid >> 2u) << 1u) | ((gi >> 1u) & 1u));
    int2 tile_p0 = int2(WaveReadLaneFirst(gid.x), WaveReadLaneFirst(gid.y)) * 8;
    uint dw, dh;
    depth_tex.GetDimensions(dw, dh);
    int2 dsize = int2(max(dw, 1u), max(dh, 1u));
    uint target = extra_u & 3u;
    bool is_glass = (target == 1u);
    bool use_ch1 = (extra_u & 4u) != 0u;

    float2 size = float2(width, height);
    int2 lim = int2(max(width, 1u) - 1u, max(height, 1u) - 1u);
    int2 p = tile_p0 + int2(gxy);
    int2 p_clamped = clamp(p, int2(0, 0), lim);
    bool in_bounds = uint(p.x) < width && uint(p.y) < height;
    float cz = in_bounds ? seen_mirror_z(p, size, dsize, is_glass, use_ch1) : 1000.0;
    bool active = in_bounds && cz <= 900.0;
    // Zero-LDS, zero-UAV sky/empty early-exit BEFORE loading bands, metadata, or light.
    if (!WaveActiveAnyTrue(active)) return;

    // Issue full-res `light` VRAM fetch before scalar metadata loads so they overlap.
    uint raw_u = light[p_clamped];

    // Read precomputed sky_open and frame constants from `sky[FRAME_CACHE_*]`
    // via lane 0 (scalar L1 SRV loads, falling back inline only when standalone
    // tests omit `typical`/`sky_bands`).
    float msky_open = 0.0;
    float mtitle = 0.0;
    float minv_shown = 1e6;
    float minv_probe_e = 0.0;
    float mfirefly_cap = 32.0;
    float glass_interior = 0.0;
    uint mzone_flags = 0u;
    uint muse_grid_z_u = 0u;
    uint need_bands_u = 0u;
    uint cache_ok_u = 0u;
    if (gi == 0u) {
        float4 sky_c = sky[FRAME_CACHE_SKY];
        if (sky_c.y == 1.0) {
            msky_open = sky_c.x;
        } else {
            need_bands_u = 1u;
        }
        float4 meta = sky[FRAME_CACHE_META];
        if (meta.y == 1.0) {
            cache_ok_u = 1u;
            mtitle = meta.x;
            float day_w = sky[FRAME_CACHE_DAY].w;
            mfirefly_cap = day_w > 0.0 ? clamp(8.0 * day_w, 10.0, 40.0) : 32.0;
            float4 mc = sky[FRAME_CACHE_MISC];
            minv_shown = mc.z;
            minv_probe_e = mc.w;
        } else {
            mtitle = title_light();
            minv_shown = rcp(max(dot(cells[CELLS].rgb, LUMA), 1e-6));
            float4 sp = sky_probe_mean();
            minv_probe_e = sp.w > 0.0 ? rcp(max(energy(sp.rgb), 1e-6)) : 0.0;
            float day_w = daylight_reference().w;
            mfirefly_cap = day_w > 0.0 ? clamp(8.0 * day_w, 10.0, 40.0) : 32.0;
        }
        muse_grid_z_u = (target == 0u && !use_ch1 && dw == width && dh == height
            && extra.Load(EXTRA_GRID_Z_DIM) == (width | (height << 16u))) ? 1u : 0u;
        if (is_glass) {
            glass_interior = stencil_cache_ready() ? smoothstep(0.32, 0.65, cam_indoor_share()) : 0.0;
        } else {
            int2 c_mid = int2(((float2(gid.xy) * 8.0 + 4.0) / size) * float2(CACHED_W, CACHED_H));
            mzone_flags = zone_flags_3x3(c_mid);
        }
    }
    if (WaveReadLaneFirst(need_bands_u) != 0u) {
        float clear_v = 0.0, cnt_v = 0.0;
        if (gi < BANDS) {
            float4 my_band = sky[PX * PY + gi];
            clear_v = max(my_band.x, 0.0) * my_band.y;
            cnt_v = my_band.y;
        }
        clear_v += QuadReadAcrossX(clear_v); clear_v += QuadReadAcrossY(clear_v);
        cnt_v += QuadReadAcrossX(cnt_v); cnt_v += QuadReadAcrossY(cnt_v);
        float clear_sum = WaveReadLaneAt(clear_v, 0u) + WaveReadLaneAt(clear_v, 4u);
        float cnt_sum = WaveReadLaneAt(cnt_v, 0u) + WaveReadLaneAt(cnt_v, 4u);
        msky_open = smoothstep(0.03, 0.15, clear_sum / max(cnt_sum, 1.0));
    } else {
        msky_open = WaveReadLaneFirst(msky_open);
    }
    mtitle = WaveReadLaneFirst(mtitle);
    minv_shown = WaveReadLaneFirst(minv_shown);
    minv_probe_e = WaveReadLaneFirst(minv_probe_e);
    mfirefly_cap = WaveReadLaneFirst(mfirefly_cap);
    glass_interior = WaveReadLaneFirst(glass_interior);
    mzone_flags = WaveReadLaneFirst(mzone_flags);
    bool muse_grid_z = WaveReadLaneFirst(muse_grid_z_u) != 0u;
    bool cache_ok = WaveReadLaneFirst(cache_ok_u) != 0u;

    float gl = minv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, mtitle * minv_probe_e) : 1.0;
    float mglobal_open = 0.0;
    if (constant >= 0.0) mglobal_open = max(mglobal_open, gl * msky_open);
    if (constant > -1.5) mglobal_open = max(mglobal_open, gl * smoothstep(OUT_FROM, OUT_TO, mtitle * minv_shown));

    bool raw_bad;
    float raw_e;
    {
        float3 rw = unpack(raw_u);
        raw_bad = garbage_refl_r9(rw);
        raw_e = raw_bad ? 0.0 : energy(rw);
    }

    int2 tile_p1 = min(tile_p0 + 7, lim);
    float2 g_lo = (float2(tile_p0) + 0.5) / size * float2(PX, PY) - 0.7501;
    float2 g_hi = (float2(tile_p1) + 0.5) / size * float2(PX, PY) - 0.2499;
    int2 cmin = WaveReadLaneFirst(clamp(int2(floor(g_lo)), int2(0, 0), int2(PX - 1, PY - 1)));
    int2 cmax = WaveReadLaneFirst(clamp(int2(floor(g_hi)) + 1, int2(0, 0), int2(PX - 1, PY - 1)));
    int2 cspan = cmax - cmin;
    bool mpt_fit = !is_glass && cspan.x < 4 && cspan.y < 4;

    bool fast_glass_tile = is_glass && glass_interior < 0.2;
    bool cand_fast_ext = !is_glass && (mzone_flags & 1u) == 0u && air <= 0.0 && mglobal_open >= 1.0;
    bool fast_ext_tile = fast_glass_tile || cand_fast_ext;
    if (cand_fast_ext && probe != 0u) {
        // 1-scalar-load block-minimum gate (`sky[LOCAL_MIN_AT]`, 20x12 blocks):
        // when every covering 8x8-cell block's minimum valid local luma clears
        // `fast_thresh`, every cell in the tile guarantees `vo >= 1.0` without
        // loading 9..16 `sky[LOCAL_AT]` cells or running per-cell `smoothstep`s!
        uint block_fast_ok = 0u;
        if (gi == 0u && mpt_fit) {
            float t_probe = minv_probe_e > 0.0 ? (LIT_TO / minv_probe_e) : 0.0;
            float t_out = (constant >= 0.0 && msky_open >= 1.0)
                ? 0.0
                : (constant > -1.5 ? (OUT_TO / minv_shown) : 1e30);
            float fast_thresh = max(t_probe, t_out) * 1.0002;
            int2 bmin = cmin >> 3;
            int2 bmax = cmax >> 3;
            bool all_ok = true;
            [unroll] for (int by = 0; by <= 1; by++) {
                int cy = bmin.y + by;
                if (cy <= bmax.y) {
                    [unroll] for (int bx = 0; bx <= 1; bx++) {
                        int cx = bmin.x + bx;
                        if (cx <= bmax.x) {
                            float2 bm = sky[LOCAL_MIN_AT + uint(cy * 20 + cx)].xy;
                            if (bm.y != 1.0 || bm.x < fast_thresh) {
                                all_ok = false;
                            }
                        }
                    }
                }
            }
            block_fast_ok = all_ok ? 1u : 0u;
        }
        if (WaveReadLaneFirst(block_fast_ok) == 0u) {
            bool fast_blocked_lane = false;
            if (!mpt_fit) {
                fast_blocked_lane = true;
            } else if (gi < 16u) {
                int dx = int(gi & 3u);
                int dy = int(gi >> 2u);
                if (dx <= cspan.x && dy <= cspan.y) {
                    int2 cxy = cmin + int2(dx, dy);
                    uint q = uint(cxy.y * PX + cxy.x);
                    float2 lt = sky[LOCAL_AT + q].xy;
                    gs_mlocal[gi] = lt;
                    if (lt.y > 0.0) {
                        float lit = minv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, lt.x * minv_probe_e) : 1.0;
                        float vo = 0.0;
                        if (constant >= 0.0) vo = max(vo, lit * msky_open);
                        if (constant > -1.5) vo = max(vo, lit * smoothstep(OUT_FROM, OUT_TO, lt.x * minv_shown));
                        if (vo < 1.0) {
                            fast_blocked_lane = true;
                        }
                    }
                }
            }
            fast_ext_tile = !WaveActiveAnyTrue(fast_blocked_lane);
        }
    }
    if (fast_ext_tile) {
        // Exact tile-wide `hi3` elision on outdoor fast-ext & outdoor-glass tiles: zero LDS,
        // zero barriers, zero `room_bounce_base()`, zero halo loads on ~95%+ tiles!
        float f_mul = is_glass ? lerp(3.2, 2.2, glass_interior) : 3.2;
        float f_add = is_glass ? lerp(0.16, 0.035, glass_interior) : 0.16;
        bool need_m_hi3 = WaveActiveAnyTrue(active && raw_e > f_add);
        if (need_m_hi3) {
            float m_qlo = min(QuadReadAcrossX(raw_e), min(QuadReadAcrossY(raw_e), QuadReadAcrossDiagonal(raw_e)));
            float m_cap_q = min(f_mul * m_qlo + f_add, mfirefly_cap) * 0.999;
            need_m_hi3 = WaveActiveAnyTrue(active && raw_e > max(f_add, m_cap_q));
        }
        if (!need_m_hi3) {
            if (active && raw_bad) {
                light[p] = 0u;
            }
            return;
        }
        gs_mluma[(gxy.y + 1u) * 10u + (gxy.x + 1u)] = raw_e;
        if (gi < 36u) {
            uint2 hxy = HALO_XY[gi];
            gs_mluma[hxy.y * 10u + hxy.x] = 0.0;
        }
        GroupMemoryBarrier();
        float m_hi3 = 0.0;
        bool m_chk = false;
        if (active && raw_e > f_add) {
            m_hi3 = mirror_hi3(gxy);
            float m_cap_lo = min(f_mul * m_hi3 + f_add, mfirefly_cap) * 0.999;
            m_chk = raw_e > m_cap_lo;
        }
        uint m_em = (WaveActiveAnyTrue(m_chk && gxy.y == 0u) ? 1u : 0u)
            | (WaveActiveAnyTrue(m_chk && gxy.y == 7u) ? 2u : 0u)
            | (WaveActiveAnyTrue(m_chk && gxy.x == 0u) ? 4u : 0u)
            | (WaveActiveAnyTrue(m_chk && gxy.x == 7u) ? 8u : 0u);
        if (m_em != 0u) {
            if (gi < 36u) {
                uint2 hxy = HALO_XY[gi];
                uint hm = (hxy.y == 0u ? 1u : 0u)
                    | (hxy.y == 9u ? 2u : 0u)
                    | (hxy.x == 0u ? 4u : 0u)
                    | (hxy.x == 9u ? 8u : 0u);
                if ((m_em & hm) != 0u) {
                    int2 tp = clamp(tile_p0 - 1 + int2(hxy), int2(0, 0), lim);
                    float3 mc = unpack(light[tp]);
                    gs_mluma[hxy.y * 10u + hxy.x] = garbage_refl_r9(mc) ? 0.0 : energy(mc);
                }
            }
            GroupMemoryBarrier();
            if (m_chk) {
                m_hi3 = mirror_hi3(gxy);
            }
        }
        if (active) {
            if (raw_bad) {
                light[p] = 0u;
            } else if (m_chk) {
                float ff_cap = min(f_mul * m_hi3 + f_add, mfirefly_cap);
                if (raw_e > ff_cap) {
                    light[p] = pack(unpack(raw_u) * (ff_cap / max(raw_e, 1e-6)));
                }
            }
        }
        return;
    }

    // Non-`fast_ext_tile`: load bands + preload 4x4 `points[]`/`sky[]`/`grid_z`/`local` into LDS.
    if (gi < BANDS) {
        gs_mbands[gi] = sky[PX * PY + gi];
    }
    float3 mroom_base = 0;
    if (gi == 0u) {
        mroom_base = cache_ok ? sky[FRAME_CACHE_ROOM].rgb : room_bounce_base();
    }
    mroom_base = WaveReadLaneFirst(mroom_base);

    if (mpt_fit && gi < 16u) {
        int dx = int(gi & 3u);
        int dy = int(gi >> 2u);
        if (dx <= cspan.x && dy <= cspan.y) {
            int2 cxy = cmin + int2(dx, dy);
            uint q = uint(cxy.y * PX + cxy.x);
            if (muse_grid_z) {
                gs_mgrid_z[gi] = cached_grid_z(q);
            }
            if (!(cand_fast_ext && probe != 0u)) {
                gs_mlocal[gi] = sky[LOCAL_AT + q].xy;
            }
            uint at0 = q * 3u;
            gs_mpt0[gi] = points[at0];
            gs_mpt1[gi] = points[at0 + 1u];
            gs_mpt2[gi] = points[at0 + 2u];
            gs_mpsky[gi] = sky[q];
        }
    }

    // Exact tile-wide `hi3` elision on non-fast-ext tiles too (uses conservative
    // interior lower bound `2.2 * m_min + 0.035`).
    float m_hi3_val = 0.0;
    bool m_hi3_valid = false;
    bool need_m_hi3_int = WaveActiveAnyTrue(active && raw_e > 0.035);
    if (need_m_hi3_int) {
        float m_qlo_int = min(QuadReadAcrossX(raw_e), min(QuadReadAcrossY(raw_e), QuadReadAcrossDiagonal(raw_e)));
        float m_cap_q_int = min(2.2 * m_qlo_int + 0.035, mfirefly_cap) * 0.999;
        need_m_hi3_int = WaveActiveAnyTrue(active && raw_e > max(0.035, m_cap_q_int));
    }
    if (need_m_hi3_int) {
        gs_mluma[(gxy.y + 1u) * 10u + (gxy.x + 1u)] = raw_e;
        if (gi < 36u) {
            uint2 hxy = HALO_XY[gi];
            gs_mluma[hxy.y * 10u + hxy.x] = 0.0;
        }
        GroupMemoryBarrier();
        bool m_chk_int = false;
        if (active && raw_e > 0.035) {
            m_hi3_val = mirror_hi3(gxy);
            m_hi3_valid = true;
            float m_cap_lo = min(2.2 * m_hi3_val + 0.035, mfirefly_cap) * 0.999;
            m_chk_int = raw_e > m_cap_lo;
        }
        uint m_em_int = (WaveActiveAnyTrue(m_chk_int && gxy.y == 0u) ? 1u : 0u)
            | (WaveActiveAnyTrue(m_chk_int && gxy.y == 7u) ? 2u : 0u)
            | (WaveActiveAnyTrue(m_chk_int && gxy.x == 0u) ? 4u : 0u)
            | (WaveActiveAnyTrue(m_chk_int && gxy.x == 7u) ? 8u : 0u);
        if (m_em_int != 0u) {
            if (gi < 36u) {
                uint2 hxy = HALO_XY[gi];
                uint hm = (hxy.y == 0u ? 1u : 0u)
                    | (hxy.y == 9u ? 2u : 0u)
                    | (hxy.x == 0u ? 4u : 0u)
                    | (hxy.x == 9u ? 8u : 0u);
                if ((m_em_int & hm) != 0u) {
                    int2 tp = clamp(tile_p0 - 1 + int2(hxy), int2(0, 0), lim);
                    float3 mc = unpack(light[tp]);
                    gs_mluma[hxy.y * 10u + hxy.x] = garbage_refl_r9(mc) ? 0.0 : energy(mc);
                }
            }
            GroupMemoryBarrier();
            if (m_chk_int) {
                m_hi3_val = mirror_hi3(gxy);
            }
        }
    }
    GroupMemoryBarrier();
    if (!active) return;

    float2 uv = (float2(p) + 0.5) / size;
    float interior = is_glass ? glass_interior : smooth_interior_fast(uv, cz, mzone_flags);

    float ff_cap = mfirefly_cap;
    if (m_hi3_valid && raw_e > lerp(0.16, 0.035, interior)) {
        ff_cap = min(lerp(3.2 * m_hi3_val + 0.16, 2.2 * m_hi3_val + 0.035, interior), mfirefly_cap);
    }

    if (interior < 0.2 && (is_glass || (probe == 0u && air <= 0.0 && mglobal_open >= 1.0))) {
        if (raw_bad || raw_e > ff_cap) {
            light[p] = raw_bad ? 0u : pack(unpack(light[p]) * (ff_cap / max(raw_e, 1e-6)));
        }
        return;
    }

    float local_sum = 0, local_w = 0;
    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float sum = 0;
    float2 g_m = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise_at(p) - 0.5) * 0.5;
    int2 g0_m = int2(floor(g_m));
    float2 f_m = g_m - float2(g0_m);
    float inv_z_m = rcp(max(cz, 0.05));
    if (mpt_fit) {
        [unroll] for (int k = 0; k < 4; k++) {
            int2 at_c = clamp(g0_m + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
            int2 rel = at_c - cmin;
            uint li = uint(rel.y * 4 + rel.x);
            float there = muse_grid_z
                ? gs_mgrid_z[li]
                : seen_mirror_z(int2((float2(at_c) + 0.5) * size / float2(PX, PY)), size, dsize, false, use_ch1);
            float2 b = float2(k & 1 ? f_m.x : 1.0 - f_m.x, k >> 1 ? f_m.y : 1.0 - f_m.y);
            float wk = (b.x * b.y + 1e-3) * rcp(0.02 + abs(there - cz) * inv_z_m);
            sr += wk * gs_mpt0[li];
            sg += wk * gs_mpt1[li];
            sb += wk * gs_mpt2[li];
            so += wk * gs_mpsky[li];
            sum += wk;
            if (probe != 0u && interior < 0.5) {
                float2 lt = gs_mlocal[li];
                if (lt.y > 0.0) {
                    local_sum += wk * lt.x;
                    local_w += wk;
                }
            }
        }
    } else {
        uint kn4 = ((width | height) != 0u) ? 4u : 0u;
        [loop] for (uint k = 0u; k < kn4; k++) {
            int2 at_c = clamp(g0_m + int2(int(k & 1u), int(k >> 1u)), int2(0, 0), int2(PX, PY) - 1);
            uint qk = uint(at_c.y * PX + at_c.x);
            float there = is_glass
                ? cached_z_at(int2((float2(at_c) + 0.5) * float2(CACHED_W, CACHED_H) / float2(PX, PY)))
                : (muse_grid_z
                    ? cached_grid_z(qk)
                    : seen_mirror_z(int2((float2(at_c) + 0.5) * size / float2(PX, PY)), size, dsize, false, use_ch1));
            float dz = (is_glass && there <= 0.01) ? 0.0 : abs(there - cz) * inv_z_m;
            float2 b = float2((k & 1u) != 0u ? f_m.x : 1.0 - f_m.x, (k >> 1u) != 0u ? f_m.y : 1.0 - f_m.y);
            float wk = (b.x * b.y + 1e-3) * rcp(0.02 + dz);
            uint at0 = qk * 3u;
            sr += wk * points[at0];
            sg += wk * points[at0 + 1u];
            sb += wk * points[at0 + 2u];
            so += wk * sky[qk];
            sum += wk;
            if (probe != 0u && interior < 0.5) {
                float4 lt = sky[LOCAL_AT + qk];
                if (lt.y > 0.0) {
                    local_sum += wk * lt.x;
                    local_w += wk;
                }
            }
        }
    }
    float place_title = interior >= 0.5 ? 0.0 : (local_w > 0.0 ? local_sum / local_w : mtitle);
    float view_open = 0.0;
    if (interior < 0.5) {
        float lit = minv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, place_title * minv_probe_e) : 1.0;
        if (constant >= 0.0) view_open = max(view_open, lit * msky_open);
        if (constant > -1.5) view_open = max(view_open, lit * smoothstep(OUT_FROM, OUT_TO, place_title * minv_shown));
        if (interior < 0.2 && view_open >= 1.0 && air <= 0.0) {
            if (raw_bad || raw_e > ff_cap) {
                light[p] = raw_bad ? 0u : pack(unpack(light[p]) * (ff_cap / max(raw_e, 1e-6)));
            }
            return;
        }
    }

    float2 ndc_m = (float2(p) + 0.5) / size * 2.0 - 1.0;
    float3 c = float3(ndc_m.x * tan_y * size.x / size.y * cz, -ndc_m.y * tan_y * cz, cz);

    int2 step_px = is_glass ? max(int2(1, 1), int2(size / float2(dsize) + 0.5)) : int2(1, 1);
    float3 l = seen_mirror(p + int2(-step_px.x, 0), size, dsize, is_glass, use_ch1);
    float3 r_nb = seen_mirror(p + int2(step_px.x, 0), size, dsize, is_glass, use_ch1);
    float3 u = seen_mirror(p + int2(0, -step_px.y), size, dsize, is_glass, use_ch1);
    float3 d_nb = seen_mirror(p + int2(0, step_px.y), size, dsize, is_glass, use_ch1);
    float3 dx = abs(l.z - c.z) < abs(r_nb.z - c.z) ? c - l : r_nb - c;
    float3 dy = abs(u.z - c.z) < abs(d_nb.z - c.z) ? c - u : d_nb - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 r = reflect(normalize(c), n);

    float inv_sum = rcp(sum);
    float3 all = max(float3(sr.w, sg.w, sb.w) * inv_sum, 0.0);
    float3 found = all + (1.5 * inv_sum) * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r));
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, mroom_base, interior * 0.25) * level;

    float near_open = saturate((so.w + 2.0 * dot(so.xyz, r)) * inv_sum);
    float win_open = saturate((near_open - 0.18) * 2.5) * saturate(r.z * 2.5) * 0.65;
    float open = win_open;
    if (interior < 0.5) {
        float4 lowest = gs_mbands[0];
        float b = saturate((r.y - lowest.z) / max(lowest.w - lowest.z, 1e-4)) * BANDS - 0.5;
        uint b0 = uint(clamp(floor(b), 0.0, BANDS - 1.0)), b1 = min(b0 + 1u, BANDS - 1u);
        float s0 = gs_mbands[b0].x, s1 = gs_mbands[b1].x;
        s0 = s0 < 0.0 ? max(s1, 0.0) : s0;
        s1 = s1 < 0.0 ? s0 : s1;
        float far_open = lerp(s0, s1, saturate(b - float(b0)));
        float ext_open = max(lerp(far_open, near_open, saturate(r.z * 2.0)), view_open);
        open = lerp(ext_open, win_open, smoothstep(0.2, 0.5, interior));
    }
    bool bad = raw_bad;
    float3 was = bad ? float3(0, 0, 0) : unpack(light[p]);
    bool was_sky_tinted = interior >= 0.5 && is_sky_tinted(was);
    float has = raw_e;
    bool modified = bad;
    if (has > ff_cap) {
        was *= ff_cap / max(has, 1e-6);
        has = ff_cap;
        modified = true;
    }
    if (open >= 1.0 && air <= 0.0) {
        if (modified) light[p] = pack(was);
        return;
    }

    float fl = max(dot(found, LUMA), 1e-5);
    float cap = most * max(fl, place_title);
    if (interior >= 0.5) cap = max(cap, 0.04);
    float open_hi = interior >= 0.35 ? min(max(has, cap), min(max(cap * 2.5, 1.2), 3.5)) : max(has, cap);
    float top = lerp(cap, open_hi, open);
    if (has > top || (was_sky_tinted && has > fl * 1.15 && open < 0.35)) {
        float scale = min(top / max(has, 1e-6), 1.0);
        was *= scale;
        float3 room_tint = found * (min(has, top) / fl);
        float tint_w = was_sky_tinted ? 0.90 : smoothstep(0.45, 0.1, scale);
        was = lerp(was, room_tint, tint_w * (1.0 - open * 0.7));
        modified = true;
    }
    if (air > 0.0) {
        float3 floor_v = air * found;
        if (any(floor_v > was)) {
            was = max(was, floor_v);
            modified = true;
        }
    }
    if (modified) {
        light[p] = pack(was);
    }
}
#else
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void mirror_ext(uint3 at : SV_DispatchThreadID, uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    uint dw, dh;
    depth_tex.GetDimensions(dw, dh);
    int2 dsize = int2(max(dw, 1u), max(dh, 1u));
    uint target = extra_u & 3u;
    bool is_glass = (target == 1u);
    bool use_ch1 = (extra_u & 4u) != 0u;

    float2 size = float2(width, height);
    int2 lim = int2(max(width, 1u) - 1u, max(height, 1u) - 1u);
    int2 p = int2(at.xy);
    int2 p_clamped = clamp(p, int2(0, 0), lim);
    bool in_bounds = at.x < width && at.y < height;
    // Overlap scalar tile metadata loads with the 64 `depth_tex.Load`s before Barrier 1.
    // Single `gi == 0` guard avoids 3 serial Wave64 exec-mask save/restore branches.
    if (gi == 0u) {
        gs_many_active = 0u;
        gs_mneed_hi3 = 0u;
        gs_mfast_blocked = 0u;
        float clear = 0, counted = 0;
        [unroll] for (uint k = 0u; k < BANDS; k++) {
            float4 band = sky[PX * PY + k];
            gs_mbands[k] = band;
            clear += max(band.x, 0.0) * band.y;
            counted += band.y;
        }
        float sky_open = smoothstep(0.03, 0.15, clear / max(counted, 1.0));
        gs_msky_open = sky_open;
        float gt = title_light();
        float inv_shown = rcp(max(dot(cells[CELLS].rgb, LUMA), 1e-6));
        float4 sp = sky_probe_mean();
        float inv_pe = sp.w > 0.0 ? rcp(max(energy(sp.rgb), 1e-6)) : 0.0;
        gs_mtitle = gt;
        gs_minv_shown = inv_shown;
        gs_minv_probe_e = inv_pe;
        float gl = inv_pe > 0.0 ? smoothstep(LIT_FROM, LIT_TO, gt * inv_pe) : 1.0;
        float go = 0.0;
        if (constant >= 0.0) go = max(go, gl * sky_open);
        if (constant > -1.5) go = max(go, gl * smoothstep(OUT_FROM, OUT_TO, gt * inv_shown));
        gs_mglobal_open = go;
        float4 day = daylight_reference();
        gs_mroom_base = room_bounce_base_with_day(day);
        gs_mfirefly_cap = day.w > 0.0 ? clamp(8.0 * day.w, 10.0, 40.0) : 32.0;
        gs_muse_grid_z = (target == 0u && !use_ch1 && dw == width && dh == height
            && extra.Load(EXTRA_GRID_Z_DIM) == (width | (height << 16u))) ? 1u : 0u;
        int2 c_mid = int2(((float2(gid.xy) * 8.0 + 4.0) / size) * float2(CACHED_W, CACHED_H));
        gs_mzone_flags = is_glass ? 0u : zone_flags_3x3(c_mid);
    }
    float cz = in_bounds ? seen_mirror_z(p, size, dsize, is_glass, use_ch1) : 1000.0;
    bool active = in_bounds && cz <= 900.0;
    // Fast empty-tile early-exit (crucial for sparse Glass/Water passes and
    // outdoor sky tiles) BEFORE loading `light`, 36 halo pixels, or `sky[]`.
    GroupMemoryBarrierWithGroupSync();
    if (active) {
        gs_many_active = 1u;
    }
    GroupMemoryBarrierWithGroupSync();
    if (gs_many_active == 0u) return;

    uint raw_u = light[p_clamped];
    float3 raw_was0 = unpack(raw_u);
    bool raw_bad = garbage_refl_r9(raw_was0);
    float raw_e = raw_bad ? 0.0 : energy(raw_was0);
    gs_mluma[(gtid.y + 1u) * 10u + (gtid.x + 1u)] = raw_e;

    // Fast pure-exterior tile path (works both with `probe == 0` and with
    // `probe != 0` / `AMBIENT_LOCAL_GATE=1`): `view_open(place_title)` is
    // monotonically increasing in `place_title`, and `local_sum / local_w` is
    // a convex combination of valid `gs_mlocal[0..16]` cells (falling back to
    // `gs_mtitle` whose `view_open == gs_mglobal_open`). So if every valid
    // cell in the tile's active span has `view_open >= 1.0`, EVERY pixel in the
    // tile is guaranteed to take the exterior fast-path without loading
    // `cached_grid_z`, `points[]`, or neighbor depths — and skipping all 36
    // `light` halo loads whenever no active pixel exceeds `0.16`!
    bool cand_fast_ext = !is_glass && (gs_mzone_flags & 1u) == 0u && air <= 0.0 && gs_mglobal_open >= 1.0;
    if (cand_fast_ext) {
        if (gi < 36u) {
            uint2 hxy = HALO_XY[gi];
            gs_mluma[hxy.y * 10u + hxy.x] = 0.0;
        }
        if (probe != 0u && gi < 16u) {
            int2 tile_p0 = int2(gid.xy) * 8;
            int2 tile_p1 = min(tile_p0 + 7, lim);
            float2 g_lo = (float2(tile_p0) + 0.5) / size * float2(PX, PY) - 0.7501;
            float2 g_hi = (float2(tile_p1) + 0.5) / size * float2(PX, PY) - 0.2499;
            int2 cmin = clamp(int2(floor(g_lo)), int2(0, 0), int2(PX - 1, PY - 1));
            int2 cmax = clamp(int2(floor(g_hi)) + 1, int2(0, 0), int2(PX - 1, PY - 1));
            int2 cspan = cmax - cmin;
            bool fit = cspan.x < 4 && cspan.y < 4;
            if (gi == 0u) {
                gs_mpt_min = cmin;
                gs_mpt_span = cspan;
                gs_mpt_fit = fit ? 1u : 0u;
            }
            int dx = int(gi & 3u);
            int dy = int(gi >> 2u);
            if (!fit) {
                gs_mfast_blocked = 1u;
            } else if (dx <= cspan.x && dy <= cspan.y) {
                int2 cxy = cmin + int2(dx, dy);
                uint q = uint(cxy.y * PX + cxy.x);
                float2 lt = sky[LOCAL_AT + q].xy;
                gs_mlocal[gi] = lt;
                if (lt.y > 0.0) {
                    float lit = gs_minv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, lt.x * gs_minv_probe_e) : 1.0;
                    float vo = 0.0;
                    if (constant >= 0.0) vo = max(vo, lit * gs_msky_open);
                    if (constant > -1.5) vo = max(vo, lit * smoothstep(OUT_FROM, OUT_TO, lt.x * gs_minv_shown));
                    if (vo < 1.0) {
                        gs_mfast_blocked = 1u;
                    }
                }
            }
        }
    } else if (gi < 36u) {
        int2 tile_base = int2(gid.xy) * 8 - 1;
        uint2 hxy = HALO_XY[gi];
        int2 tp = clamp(tile_base + int2(hxy), int2(0, 0), lim);
        float3 mc = unpack(light[tp]);
        gs_mluma[hxy.y * 10u + hxy.x] = garbage_refl_r9(mc) ? 0.0 : energy(mc);
    } else if (gi < 52u) {
        int2 tile_p0 = int2(gid.xy) * 8;
        int2 tile_p1 = min(tile_p0 + 7, lim);
        float2 g_lo = (float2(tile_p0) + 0.5) / size * float2(PX, PY) - 0.7501;
        float2 g_hi = (float2(tile_p1) + 0.5) / size * float2(PX, PY) - 0.2499;
        int2 cmin = clamp(int2(floor(g_lo)), int2(0, 0), int2(PX - 1, PY - 1));
        int2 cmax = clamp(int2(floor(g_hi)) + 1, int2(0, 0), int2(PX - 1, PY - 1));
        int2 cspan = cmax - cmin;
        bool fit = !is_glass && cspan.x < 4 && cspan.y < 4;
        uint ci = gi - 36u;
        if (ci == 0u) {
            gs_mpt_min = cmin;
            gs_mpt_span = cspan;
            gs_mpt_fit = fit ? 1u : 0u;
        }
        int dx = int(ci & 3u);
        int dy = int(ci >> 2u);
        if (fit && dx <= cspan.x && dy <= cspan.y) {
            int2 cxy = cmin + int2(dx, dy);
            uint q = uint(cxy.y * PX + cxy.x);
            gs_mgrid_z[ci] = cached_grid_z(q);
            gs_mlocal[ci] = sky[LOCAL_AT + q].xy;
        }
    }
    GroupMemoryBarrierWithGroupSync();
    bool fast_ext_tile = cand_fast_ext && gs_mfast_blocked == 0u;
    if (fast_ext_tile) {
        float m_hi3_in = 0.0;
        bool m_chk = false;
        if (active && raw_e > 0.16) {
            m_hi3_in = mirror_hi3(gtid.xy);
            float m_cap_lo = min(3.2 * m_hi3_in + 0.16, gs_mfirefly_cap) * 0.999;
            if (raw_e > m_cap_lo) {
                m_chk = true;
                bool is_perim = (gtid.x == 0u || gtid.x == 7u || gtid.y == 0u || gtid.y == 7u);
                if (is_perim) {
                    gs_mneed_hi3 = 1u;
                }
            }
        }
        GroupMemoryBarrierWithGroupSync();
        if (gs_mneed_hi3 == 0u) {
            if (active) {
                if (raw_bad) {
                    light[p] = 0u;
                } else if (m_chk) {
                    float ff_cap = min(3.2 * m_hi3_in + 0.16, gs_mfirefly_cap);
                    if (raw_e > ff_cap) {
                        light[p] = pack(unpack(raw_u) * (ff_cap / max(raw_e, 1e-6)));
                    }
                }
            }
            return;
        }
    }
    // Load deferred halo (for `fast_ext_tile` needing firefly check, or for
    // `cand_fast_ext` tiles blocked by local probe cells) and deferred `grid_z`.
    // Guarded by uniform `cand_fast_ext` so interior/glass/water tiles skip Barrier 4.
    if (cand_fast_ext) {
        if ((gs_mneed_hi3 != 0u || gs_mfast_blocked != 0u) && gi < 36u) {
            int2 tile_base = int2(gid.xy) * 8 - 1;
            uint2 hxy = HALO_XY[gi];
            int2 tp = clamp(tile_base + int2(hxy), int2(0, 0), lim);
            float3 mc = unpack(light[tp]);
            gs_mluma[hxy.y * 10u + hxy.x] = garbage_refl_r9(mc) ? 0.0 : energy(mc);
        }
        if (gs_mfast_blocked != 0u && gs_mpt_fit != 0u && gi >= 36u && gi < 52u) {
            uint ci = gi - 36u;
            int dx = int(ci & 3u);
            int dy = int(ci >> 2u);
            if (dx <= gs_mpt_span.x && dy <= gs_mpt_span.y) {
                int2 cxy = gs_mpt_min + int2(dx, dy);
                uint q = uint(cxy.y * PX + cxy.x);
                gs_mgrid_z[ci] = cached_grid_z(q);
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (!active) return;
    if (fast_ext_tile) {
        float ff_cap = gs_mfirefly_cap;
        if (raw_e > 0.16) {
            float m_hi3 = mirror_hi3(gtid.xy);
            ff_cap = min(3.2 * m_hi3 + 0.16, gs_mfirefly_cap);
        }
        if (raw_bad || raw_e > ff_cap) {
            light[p] = raw_bad ? 0u : pack(unpack(raw_u) * (ff_cap / max(raw_e, 1e-6)));
        }
        return;
    }

    float2 uv = (float2(p) + 0.5) / size;
    float interior = is_glass
        ? (stencil_cache_ready() ? smoothstep(0.32, 0.65, cam_indoor_share()) : 0.0)
        : smooth_interior_fast(uv, cz, gs_mzone_flags);

    float ff_cap = gs_mfirefly_cap;
    if (raw_e > lerp(0.16, 0.035, interior)) {
        float m_hi3 = mirror_hi3(gtid.xy);
        ff_cap = min(lerp(3.2 * m_hi3 + 0.16, 2.2 * m_hi3 + 0.035, interior), gs_mfirefly_cap);
    }

    // Exterior fast-path (and outdoor camera viewing exterior glass): preserve
    // natural reflections and only sanitize corruption/fireflies.
    if (interior < 0.2 && (is_glass || (probe == 0u && air <= 0.0 && gs_mglobal_open >= 1.0))) {
        if (raw_bad || raw_e > ff_cap) {
            light[p] = pack(raw_bad ? float3(0, 0, 0) : unpack(raw_u) * (ff_cap / max(raw_e, 1e-6)));
        }
        return;
    }

    uint q[4];
    float w[4];
    float local_sum = 0, local_w = 0;
    if (gs_mpt_fit != 0u && gs_muse_grid_z != 0u) {
        float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise_at(p) - 0.5) * 0.5;
        int2 g0 = int2(floor(g));
        float2 f = g - float2(g0);
        float inv_z = rcp(max(cz, 0.05));
        int2 cmin = gs_mpt_min;
        [unroll] for (int k = 0; k < 4; k++) {
            int2 at_c = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
            int2 rel = at_c - cmin;
            uint li = uint(rel.y * 4 + rel.x);
            float there = gs_mgrid_z[li];
            float2 b = float2(k & 1 ? f.x : 1.0 - f.x, k >> 1 ? f.y : 1.0 - f.y);
            float wk = (b.x * b.y + 1e-3) * rcp(0.02 + abs(there - cz) * inv_z);
            w[k] = wk;
            q[k] = uint(at_c.y * PX + at_c.x);
            if (probe != 0u && interior < 0.5) {
                float2 lt = gs_mlocal[li];
                if (lt.y > 0.0) {
                    local_sum += wk * lt.x;
                    local_w += wk;
                }
            }
        }
    } else {
        around_mirror(p, size, dsize, is_glass, use_ch1, gs_muse_grid_z != 0u, cz, noise_at(p), q, w);
        if (probe != 0u && interior < 0.5) {
            [unroll] for (int k = 0; k < 4; k++) {
                float4 lt = sky[LOCAL_AT + q[k]];
                if (lt.y > 0.0) {
                    local_sum += w[k] * lt.x;
                    local_w += w[k];
                }
            }
        }
    }
    float place_title = interior >= 0.5 ? 0.0 : (local_w > 0.0 ? local_sum / local_w : gs_mtitle);
    float view_open = 0.0;
    if (interior < 0.5) {
        float lit = gs_minv_probe_e > 0.0 ? smoothstep(LIT_FROM, LIT_TO, place_title * gs_minv_probe_e) : 1.0;
        if (constant >= 0.0) view_open = max(view_open, lit * gs_msky_open);
        if (constant > -1.5) view_open = max(view_open, lit * smoothstep(OUT_FROM, OUT_TO, place_title * gs_minv_shown));
        if (interior < 0.2 && view_open >= 1.0 && air <= 0.0) {
            if (raw_bad || raw_e > ff_cap) {
                light[p] = pack(raw_bad ? float3(0, 0, 0) : unpack(raw_u) * (ff_cap / max(raw_e, 1e-6)));
            }
            return;
        }
    }

    float2 ndc_m = (float2(p) + 0.5) / size * 2.0 - 1.0;
    float3 c = float3(ndc_m.x * tan_y * size.x / size.y * cz, -ndc_m.y * tan_y * cz, cz);

    int2 step_px = is_glass ? max(int2(1, 1), int2(size / float2(dsize) + 0.5)) : int2(1, 1);
    float3 l = seen_mirror(p + int2(-step_px.x, 0), size, dsize, is_glass, use_ch1);
    float3 r_nb = seen_mirror(p + int2(step_px.x, 0), size, dsize, is_glass, use_ch1);
    float3 u = seen_mirror(p + int2(0, -step_px.y), size, dsize, is_glass, use_ch1);
    float3 d_nb = seen_mirror(p + int2(0, step_px.y), size, dsize, is_glass, use_ch1);
    float3 dx = abs(l.z - c.z) < abs(r_nb.z - c.z) ? c - l : r_nb - c;
    float3 dy = abs(u.z - c.z) < abs(d_nb.z - c.z) ? c - u : d_nb - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 r = reflect(normalize(c), n);

    float4 sr = 0, sg = 0, sb = 0, so = 0;
    float sum = 0;
    uint kn4 = ((width | height) != 0u) ? 4u : 0u;
    [loop] for (uint k = 0u; k < kn4; k++) {
        uint qk = (k == 0u) ? q[0] : (k == 1u) ? q[1] : (k == 2u) ? q[2] : q[3];
        float wk = (k == 0u) ? w[0] : (k == 1u) ? w[1] : (k == 2u) ? w[2] : w[3];
        uint at0 = qk * 3u;
        sr += wk * points[at0];
        sg += wk * points[at0 + 1u];
        sb += wk * points[at0 + 2u];
        so += wk * sky[qk];
        sum += wk;
    }
    float3 all = max(float3(sr.w, sg.w, sb.w) / sum, 0.0);
    float3 found = all + 1.5 * float3(dot(sr.xyz, r), dot(sg.xyz, r), dot(sb.xyz, r)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, gs_mroom_base, interior * 0.25) * level;

    float near_open = saturate(so.w / sum + 2.0 * dot(so.xyz, r) / sum);
    float win_open = saturate((near_open - 0.18) * 2.5) * saturate(r.z * 2.5) * 0.65;
    float open = win_open;
    if (interior < 0.5) {
        float4 lowest = gs_mbands[0];
        float b = saturate((r.y - lowest.z) / max(lowest.w - lowest.z, 1e-4)) * BANDS - 0.5;
        uint b0 = uint(clamp(floor(b), 0.0, BANDS - 1.0)), b1 = min(b0 + 1u, BANDS - 1u);
        float s0 = gs_mbands[b0].x, s1 = gs_mbands[b1].x;
        s0 = s0 < 0.0 ? max(s1, 0.0) : s0;
        s1 = s1 < 0.0 ? s0 : s1;
        float far_open = lerp(s0, s1, saturate(b - float(b0)));
        float ext_open = max(lerp(far_open, near_open, saturate(r.z * 2.0)), view_open);
        open = lerp(ext_open, win_open, smoothstep(0.2, 0.5, interior));
    }
    bool bad = raw_bad;
    float3 was = bad ? float3(0, 0, 0) : unpack(light[p]);
    bool was_sky_tinted = interior >= 0.5 && is_sky_tinted(was);
    float has = raw_e;
    bool modified = bad;
    if (has > ff_cap) {
        was *= ff_cap / max(has, 1e-6);
        has = ff_cap;
        modified = true;
    }
    if (open >= 1.0 && air <= 0.0) {
        if (modified) light[p] = pack(was);
        return;
    }

    float fl = max(dot(found, LUMA), 1e-5);
    float cap = most * max(fl, place_title);
    if (interior >= 0.5) cap = max(cap, 0.04);
    float open_hi = interior >= 0.35 ? min(max(has, cap), min(max(cap * 2.5, 1.2), 3.5)) : max(has, cap);
    float top = lerp(cap, open_hi, open);
    if (has > top || (was_sky_tinted && has > fl * 1.15 && open < 0.35)) {
        float scale = min(top / max(has, 1e-6), 1.0);
        was *= scale;
        float3 room_tint = found * (min(has, top) / fl);
        float tint_w = was_sky_tinted ? 0.90 : smoothstep(0.45, 0.1, scale);
        was = lerp(was, room_tint, tint_w * (1.0 - open * 0.7));
        modified = true;
    }
    if (air > 0.0) {
        float3 floor_v = air * found;
        if (any(floor_v > was)) {
            was = max(was, floor_v);
            modified = true;
        }
    }
    if (modified) {
        light[p] = pack(was);
    }
}
#endif
#endif

#ifdef ALPHA_EXT
// 3D alpha/glass/fish-tank/haze light froxels (`CS_SpatialFilterAlpha`,
// 32x16x64, R11G11B10F) with exact per-column interior stencil lookup.
// Dispatched 2D `(w/8, h/4, 1)` looping over `z = 0..d` so all Z-invariant
// column lookups (`cached_col_interior_near`, `window_depth`, `points[]`, `sky[]`)
// run once per XY column instead of `d` (64) times.
RWTexture3D<float3> alpha_light : register(u0);
groupshared float gs_alpha_sky;
groupshared float3 gs_alpha_room;
groupshared uint gs_alpha_has_st;
groupshared float gs_alpha_cam_in;
groupshared float gs_alpha_win_w;
groupshared float gs_alpha_title;

[RootSignature(RS_EXT)]
[numthreads(8, 4, 1)]
void bound_alpha_ext(uint3 at : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi == 0u) {
        float clear = 0, counted = 0;
        for (uint b = 0u; b < BANDS; b++) {
            float4 band = sky[PX * PY + b];
            clear += max(band.x, 0.0) * band.y;
            counted += band.y;
        }
        gs_alpha_sky = smoothstep(0.03, 0.15, clear / max(counted, 1.0));
        gs_alpha_room = room_bounce_base();
        gs_alpha_has_st = stencil_cache_ready() ? 1u : 0u;
        gs_alpha_cam_in = cam_indoor_share();
        gs_alpha_win_w = window_air_weight();
        gs_alpha_title = title_light();
    }
    GroupMemoryBarrierWithGroupSync();
    uint w, h, d;
    alpha_light.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h) return;

    float2 uv = (float2(at.xy) + 0.5) / float2(w, h);
    bool has_st = gs_alpha_has_st != 0u;
    float min_int_z = 1000.0;
    float col_int = has_st ? cached_col_interior_near(uv, min_int_z) : 0.0;
    float base_int_w = has_st ? smoothstep(0.25, 0.65, col_int) : 0.0;
    float cam_in = gs_alpha_cam_in;
    float cam_blend = smoothstep(0.20, 0.45, cam_in);
    bool need_behind = has_st && base_int_w > 0.0 && cam_in < 0.45 && min_int_z < 900.0;
    float win_w = gs_alpha_win_w;
    float win_z = (has_st && base_int_w < 1.0 && win_w > 0.0) ? window_depth(uv) : 0.0;

    // Fast path for outdoor/sky columns when stencil cache is active: only sanitize
    // non-finite or negative froxels without touching `points[]` or `sky[]`.
    if (has_st && base_int_w <= 0.0 && win_z <= 0.0) {
        for (uint z = 0u; z < d; z++) {
            uint3 pos = uint3(at.xy, z);
            float3 c = alpha_light[pos];
            if (!ok3(c) || any(c < 0.0)) {
                alpha_light[pos] = float3(0, 0, 0);
            }
        }
        return;
    }

    float2 g = uv * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float3 seen_there = 0;
    float local_sky = 0;
    float local_sum = 0, local_w = 0;
    for (int k = 0; k < 4; k++) {
        int2 pt = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float bw = (k & 1 ? f.x : 1.0 - f.x) * (k >> 1 ? f.y : 1.0 - f.y);
        uint q = uint(pt.y * PX + pt.x);
        uint at0 = q * 3u;
        seen_there += bw * max(float3(points[at0].w, points[at0 + 1u].w, points[at0 + 2u].w), 0.0);
        local_sky += bw * saturate(sky[q].w);
        if (!has_st && probe != 0u) {
            float4 lt = sky[LOCAL_AT + q];
            if (lt.y > 0.0) {
                local_sum += bw * lt.x;
                local_w += bw;
            }
        }
    }

    float place_title = 0.0;
    float view_open = 0.0;
    if (!has_st) {
        place_title = local_w > 0.0 ? local_sum / local_w : gs_alpha_title;
        if (local_sky > 0.0 && gs_alpha_sky > 0.0) {
            place_title = max(place_title, gs_alpha_title * saturate(local_sky * 2.0) * gs_alpha_sky);
        }
        float lit = sky_lit_of(place_title);
        view_open = max(lit * gs_alpha_sky, lit * outdoors_of(place_title));
    }
    float inv_d = rcp(float(d));
    float3 room = gs_alpha_room;
    float alpha_sky = gs_alpha_sky;

    for (uint z = 0u; z < d; z++) {
        uint3 pos = uint3(at.xy, z);
        float3 c = alpha_light[pos];
        if (!ok3(c) || any(c < 0.0)) {
            alpha_light[pos] = float3(0, 0, 0);
            continue;
        }
        float has = energy(c);
        if (has <= 0.0) continue;

        float int_w = base_int_w;
        if (need_behind) {
            float z_slice = slice_depth(float(z), float(d));
            float behind_glass = smoothstep(min_int_z * 0.90, min_int_z * 1.15, z_slice);
            int_w *= lerp(behind_glass, 1.0, cam_blend);
        }
        if (win_z > 0.0 && int_w < 1.0) {
            float z_slice = slice_depth(float(z), float(d));
            int_w = max(int_w, win_w * (1.0 - smoothstep(win_z * 0.95, win_z * 1.15, z_slice)));
        }
        if (has_st && int_w <= 0.0) continue;

        float far = (float(z) + 0.5) * inv_d;
        float3 est = lerp(room, seen_there, far * 0.7);
        float est_luma = max(dot(est, LUMA), 1e-5);

        if (has_st) {
            float cap = max(most * est_luma, 0.04);
            float top = lerp(cap, max(has, cap), local_sky * far * 0.5);
            if (has > top || (is_sky_tinted(c) && has > est_luma * 1.15)) {
                float scale = min(top / max(has, 1e-6), 1.0);
                float3 clamped = c * scale;
                float target_luma = min(top, max(dot(clamped, LUMA), 0.0));
                float3 room_tint = est * (target_luma / est_luma);
                float tint_w = is_sky_tinted(c) ? 0.90 : saturate(1.0 - scale);
                float3 out_c = lerp(clamped, room_tint, tint_w);
                alpha_light[pos] = lerp(c, out_c, int_w);
            }
            continue;
        }

        if (view_open >= 1.0) continue;
        float cap = most * max(est_luma, place_title);
        float sky_open = local_sky * max(far, alpha_sky);
        float open = max(view_open, sky_open);
        float top = lerp(cap, max(has, cap), open);
        if (has > top) {
            float scale = top / max(has, 1e-6);
            float3 clamped = c * scale;
            float target_luma = min(top, dot(clamped, LUMA));
            float3 room_tint = est * (target_luma / est_luma);
            alpha_light[pos] = lerp(clamped, room_tint, saturate(1.0 - scale));
        }
    }
}
#endif

#ifdef AIR_EXT
// Interior-gated 3D air inscattering clamp (`CS_AccumulateLocalLightInscatteringVolume`):
// prevents sky-colored haze veil inside rooms without touching outdoor godrays.
// Dispatched 2D `(w/8, h/8, 1)` looping over `z = 0..d`, hoisting all Z-invariant
// lookups once per XY column and exiting outdoor columns immediately.
RWTexture3D<float3> scattered : register(u0);
groupshared float3 gs_air_room;
groupshared uint gs_air_has_st;
groupshared float gs_air_cam_in;
groupshared float gs_air_win_w;
groupshared float gs_air_title;

[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void clear_air_ext(uint3 at : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi == 0u) {
        gs_air_room = room_bounce_base();
        gs_air_has_st = stencil_cache_ready() ? 1u : 0u;
        gs_air_cam_in = cam_indoor_share();
        gs_air_win_w = window_air_weight();
        gs_air_title = title_light();
    }
    GroupMemoryBarrierWithGroupSync();
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h) return;

    float2 uv = (float2(at.xy) + 0.5) / float2(w, h);
    bool has_st = gs_air_has_st != 0u;
    float min_int_z = 1000.0;
    float col_int = has_st ? cached_col_interior_near(uv, min_int_z) : 0.0;
    float base_int_w = has_st ? smoothstep(0.25, 0.65, col_int) : 1.0;
    float cam_in = gs_air_cam_in;
    float cam_blend = smoothstep(0.20, 0.45, cam_in);
    bool need_behind = has_st && base_int_w > 0.0 && cam_in < 0.45 && min_int_z < 900.0;
    float win_w = gs_air_win_w;
    float win_z = (has_st && base_int_w < 1.0 && win_w > 0.0) ? window_depth(uv) : 0.0;
    // Only act on interior columns when stencil cache is active, leaving
    // outdoor atmosphere, underwater scattering, and volumetric sunlight rays 100% untouched.
    if (has_st && base_int_w <= 0.0 && win_z <= 0.0) return;

    uint2 q = min(uint2(uv * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3u;
    float3 seen_there = max(float3(points[at0].w, points[at0 + 1u].w, points[at0 + 2u].w), 0.0);
    float3 room = gs_air_room;
    float floor_ref = has_st ? 0.02 : gs_air_title;
    float inv_d = rcp(float(d));

    for (uint z = 0u; z < d; z++) {
        float int_w = base_int_w;
        if (need_behind) {
            float z_slice = slice_depth(float(z), float(d));
            float behind_glass = smoothstep(min_int_z * 0.90, min_int_z * 1.15, z_slice);
            int_w *= lerp(behind_glass, 1.0, cam_blend);
        }
        if (win_z > 0.0 && int_w < 1.0) {
            float z_slice = slice_depth(float(z), float(d));
            int_w = max(int_w, win_w * (1.0 - smoothstep(win_z * 0.95, win_z * 1.15, z_slice)));
        }
        if (has_st && int_w <= 0.0) continue;

        float far = (float(z) + 0.5) * inv_d;
        float3 est = lerp(room, seen_there, far * 0.6);
        float est_luma = max(dot(est, LUMA), 1e-5);
        float cap = air * max(est_luma, floor_ref);

        uint3 pos = uint3(at.xy, z);
        float3 c = scattered[pos];
        if (!ok3(c) || any(c < 0.0)) {
            scattered[pos] = float3(0, 0, 0);
            continue;
        }
        float has = energy(c);
        if (has > cap || (has_st && is_sky_tinted(c) && has > est_luma * 1.25)) {
            float scale = min(cap / max(has, 1e-6), 1.0);
            float3 clamped = c * scale;
            float target_luma = min(cap, max(dot(clamped, LUMA), 0.0));
            float3 room_tint = est * (target_luma / est_luma);
            float3 out_c = lerp(clamped, room_tint, is_sky_tinted(c) ? 0.85 : saturate(1.0 - scale));
            scattered[pos] = lerp(c, out_c, int_w);
        }
    }
}
#endif

#if defined(SECONDARY_U32) || defined(SECONDARY_F32) || defined(SECONDARY_F16)
// Secondary views (`CS_ApplyProbeIrradiance`: pause menu, wardrobe, mirrors).
float3 secondary_shade(int2 p, float3 was) {
    float2 size = float2(width, height);
    float3 c;
    float3 n = normal_at(p, size, c);
    if (c.z > 900.0) return was;
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 96.0);
    float noise = noise_at(p);
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) * rsqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    float4 slow = cells[CELLS];
    float3 neutral = float3(0.16, 0.15, 0.14);
    float3 base = slow.a > 0.0 ? lerp(clamp(room_bounce_base(), 0.03, 1.5), neutral, 0.35) : neutral;
    float3 fill = base * level * open;
    if (!ok3(was) || garbage(was)) was = 0.0;
    float has = energy(was);
    float fl = max(dot(fill, LUMA), 1e-5);
    float miss = 1.0 - smoothstep(0.005, 0.04, has);
    was = max(was, fill * miss);
    if (has > 4.0 * fl && is_sky_tinted(was)) {
        float top = 4.0 * fl;
        float scale = top / max(has, 1e-6);
        float3 room_tint = fill * (top / fl);
        was = lerp(was * scale, room_tint, smoothstep(0.4, 0.1, scale));
    }
    return was;
}
#endif

#ifdef SECONDARY_U32
RWTexture2D<uint> light : register(u0);
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void secondary_u32(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 was = unpack(light[p]);
    light[p] = pack(secondary_shade(p, was));
}
#endif

#ifdef SECONDARY_F32
RWTexture2D<float3> light_f32 : register(u0);
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void secondary_f32(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 was = max(light_f32[p], 0.0);
    light_f32[p] = secondary_shade(p, was);
}
#endif

#ifdef SECONDARY_F16
RWTexture2D<float4> light_f16 : register(u0);
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void secondary_f16(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float4 was = light_f16[p];
    light_f16[p] = float4(secondary_shade(p, max(was.rgb, 0.0)), was.a);
}
#endif

#ifdef LIGHTS
// Extract up to 32 nearby off-screen local lights from the title's uploaded
// 384 x 512 B light list ((0, 88)) + 384 x 16 B color table ((0, 104)),
// preserving `LIGHTFLAG_INTERIOR_ONLY` (bit 20) and `LIGHTFLAG_EXTERIOR_ONLY`
// (bit 21) verified from `TL_PS_PBR_MATERIAL_STANDARD` so outdoor streetlights
// never bleed into rooms and indoor lamps never bleed onto streets.
ByteAddressBuffer light_list : register(t0);
ByteAddressBuffer light_colors : register(t1);
ByteAddressBuffer view_buf : register(t2);
groupshared uint gs_count;
groupshared uint gs_int_mask;
groupshared uint gs_ext_mask;
groupshared CamFrame gs_lcf;
groupshared float4 gs_pos[MAX_LIGHTS];
groupshared float4 gs_col[MAX_LIGHTS];

[RootSignature(RS_EXT)]
[numthreads(64, 1, 1)]
void gather_lights(uint3 gtid : SV_GroupThreadID) {
    uint tid = gtid.x;
    if (tid == 0u) {
        gs_count = 0u;
        gs_int_mask = 0u;
        gs_ext_mask = 0u;
        gs_lcf = decode_view288(view_buf);
    }
    GroupMemoryBarrierWithGroupSync();

    CamFrame cf = gs_lcf;
    if (cf.valid) {
        for (uint idx = tid; idx < 384u; idx += 64u) {
            uint base = idx * 512u;
            uint4 w03 = light_list.Load4(base);
            float3 lpos = asfloat(w03.xyz);
            float inv_r2 = f16tof32(w03.w & 0xffffu);
            float lrad = f16tof32(w03.w >> 16u);
            if (!ok3(lpos) || !ok1(inv_r2) || !ok1(lrad)) continue;
            if (lrad < 0.25 || lrad > 80.0 || inv_r2 < 1e-6 || inv_r2 > 100.0) continue;

            uint4 w47 = light_list.Load4(base + 16u);
            uint cidx = w47.x & 0x1ffu;
            if (cidx >= 384u) continue;
            uint lflags = w47.z;
            uint ltype = lflags >> 30u;

            float3 rel = lpos - cf.pos;
            float dist = length(rel);
            float reach = min(lrad + 10.0, 28.0);
            if (dist < 0.05 || dist > reach) continue;
            float dist_fade = smoothstep(reach, reach * 0.6, dist);

            float3 pos_vs = float3(dot(rel, cf.right), dot(rel, cf.up), dot(rel, cf.forward));
            float offscreen = 1.0;
            if (pos_vs.z > 0.2) {
                float nx = abs(pos_vs.x / (pos_vs.z * cf.tan_x));
                float ny = abs(pos_vs.y / (pos_vs.z * cf.tan_y));
                offscreen = smoothstep(0.98, 1.35, max(nx, ny));
            }
            // Keep indoor lamps contributing steady bounce even when on-screen
            // (e.g. when occluded by the player or furniture) so rooms don't
            // dim whenever a lamp passes behind a character.
            bool is_int_light = (lflags & (1u << 20u)) != 0u
                || ((lflags & (1u << 21u)) == 0u && lrad < 10.0 && dist < 14.0);
            float w_light = (is_int_light ? max(offscreen, 0.45) : offscreen) * dist_fade;
            if (w_light <= 0.02) continue;

            float4 col4 = asfloat(light_colors.Load4(cidx * 16u));
            float3 col = max(col4.rgb, 0.0);
            if (!ok3(col)) continue;
            float luma = dot(col, LUMA);
            if (luma < 0.05) continue;
            float scale = w_light * (ltype == 1u ? 0.5 : 1.0);
            if (luma * scale > 4.0) scale = 4.0 / luma;
            col *= scale;

            uint slot;
            InterlockedAdd(gs_count, 1u, slot);
            if (slot < MAX_LIGHTS) {
                gs_pos[slot] = float4(pos_vs, lrad);
                gs_col[slot] = float4(col, inv_r2);
                uint bit = 1u << slot;
                if ((lflags & (1u << 20u)) != 0u) InterlockedOr(gs_int_mask, bit);
                if ((lflags & (1u << 21u)) != 0u) InterlockedOr(gs_ext_mask, bit);
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();

    uint total = min(gs_count, MAX_LIGHTS);
    if (tid == 0u) {
        extra.Store(76u, total);
        extra.Store(EXTRA_INT_MASK, gs_int_mask);
        extra.Store(EXTRA_EXT_MASK, gs_ext_mask);
    }
    if (tid < total) {
        uint off = EXTRA_LIGHTS + tid * 32u;
        extra.Store4(off, asuint(gs_pos[tid]));
        extra.Store4(off + 16u, asuint(gs_col[tid]));
    }
}
#endif

#ifdef ADD_LIGHTS
// Inject gathered off-screen local lights into the 160x90 SH `points` while
// respecting each light's `LIGHTFLAG_INTERIOR_ONLY` / `LIGHTFLAG_EXTERIOR_ONLY`
// bit against our exact per-point cached interior mask.
groupshared uint gs_nlights;
groupshared uint gs_al_int_mask;
groupshared uint gs_al_ext_mask;
groupshared float4 gs_alp[MAX_LIGHTS];
groupshared float4 gs_alc[MAX_LIGHTS];

[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void add_lights(uint3 at : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi == 0u) {
        gs_nlights = level > 0.0 ? min(extra.Load(76u), MAX_LIGHTS) : 0u;
        gs_al_int_mask = extra.Load(EXTRA_INT_MASK);
        gs_al_ext_mask = extra.Load(EXTRA_EXT_MASK);
    }
    GroupMemoryBarrierWithGroupSync();
    uint n = gs_nlights;
    if (n == 0u) return;
    if (gi < n) {
        uint off = EXTRA_LIGHTS + gi * 32u;
        gs_alp[gi] = asfloat(extra.Load4(off));
        gs_alc[gi] = asfloat(extra.Load4(off + 16u));
    }
    GroupMemoryBarrierWithGroupSync();
    if (at.x >= PX || at.y >= PY) return;

    float2 size = float2(width, height);
    float2 uv = (float2(at.xy) + 0.5) / float2(PX, PY);
    float3 p = seen(int2(uv * size), size);
    if (p.z > 900.0) return;

    float interior = cached_interior_at(uv, p.z);
    bool has_st = stencil_cache_ready();

    float3 add_rgb = 0;
    float3 add_r = 0, add_g = 0, add_b = 0;
    for (uint i = 0u; i < n; i++) {
        uint bit = 1u << i;
        float zone_w = 1.0;
        if (has_st) {
            if ((gs_al_int_mask & bit) != 0u) zone_w *= interior;
            if ((gs_al_ext_mask & bit) != 0u) zone_w *= (1.0 - interior);
            if (zone_w <= 0.01) continue;
        }
        float4 lp = gs_alp[i];
        float4 lc = gs_alc[i];
        float3 d = lp.xyz - p;
        float dd = dot(d, d);
        float fall = saturate(1.0 - dd * lc.w);
        fall *= fall;
        if (fall <= 1e-4) continue;
        float atten = zone_w * fall / (1.0 + dd * 0.5);
        float3 dir = d * rsqrt(dd + 0.25);
        float3 contrib = lc.rgb * atten;
        add_rgb += contrib;
        add_r += contrib.r * dir;
        add_g += contrib.g * dir;
        add_b += contrib.b * dir;
    }
    float gain = level * 0.18;
    add_rgb *= gain;
    add_r *= gain;
    add_g *= gain;
    add_b *= gain;
    float add_luma = dot(add_rgb, LUMA);
    if (add_luma <= 1e-6) return;
    float base_luma = (has_st && interior > 0.5)
        ? max(dot(room_bounce_base(), LUMA), 0.02)
        : max(dot(cells[CELLS].rgb, LUMA), 0.01);
    float cap = 2.0 * base_luma + 0.04;
    if (add_luma > cap) {
        float k = cap / add_luma;
        add_rgb *= k;
        add_r *= k;
        add_g *= k;
        add_b *= k;
    }
    uint at0 = (at.y * PX + at.x) * 3u;
    points[at0] += float4(add_r, add_rgb.r);
    points[at0 + 1u] += float4(add_g, add_rgb.g);
    points[at0 + 2u] += float4(add_b, add_rgb.b);
}
#endif

#ifdef CACHE_DEPTH
// Shared 640x360 depth + exact per-pixel interior stencil cache (`extra`):
// stores `is_interior ? -z : z` (4 pixels per `Store4`) AND per-32x32-tile
// interior/exterior flags (`EXTRA_TILE_FLAGS`, 20x12 uints) with zero
// cross-group atomics so downstream passes skip 12-tap `smooth_interior_at`
// completely on pure-exterior and pure-interior tiles!
Texture2D<uint2> stencil_tex : register(t1);
ByteAddressBuffer view_buf : register(t2);
#if !(defined(SM66) && defined(HAS_WAVE64))
groupshared uint gs_tile_flags;
#endif

#if defined(SM66) && defined(HAS_WAVE64)
[WaveSize(64)]
#endif
[RootSignature(RS_EXT)]
[numthreads(8, 8, 1)]
void cache_depth(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID, uint gi : SV_GroupIndex) {
    if (gid.x >= TILE_W || gid.y >= TILE_H) return;
    bool has_stencil = (extra_u & 1u) != 0u;
    if (gi == 0u) {
#if !(defined(SM66) && defined(HAS_WAVE64))
        gs_tile_flags = 0u;
#endif
        if (gid.x == 0u && gid.y == 0u) {
            CamFrame cf = decode_view288(view_buf);
            extra.Store4(0u, asuint(float4(cf.pos, cf.near_z)));
            extra.Store4(16u, asuint(float4(cf.right, cf.tan_x)));
            extra.Store4(32u, asuint(float4(cf.up, cf.tan_y)));
            extra.Store4(48u, asuint(float4(cf.forward, cf.far_z)));
            extra.Store3(64u, uint3(CACHED_W, CACHED_H, cf.valid ? 1u : 0u));
            extra.Store(EXTRA_HAS_STENCIL, has_stencil ? 1u : 0u);
        }
    }
#if !(defined(SM66) && defined(HAS_WAVE64))
    GroupMemoryBarrierWithGroupSync();
#endif
    float2 size = float2(width, height);
    float2 scale = size / float2(CACHED_W, CACHED_H);
    int2 max_p = int2(size) - 1;
    uint x0 = gid.x * 32u + gtid.x * 4u;
    uint y0 = gid.y * 32u + gtid.y * 4u;
    uint local_flags = 0u;
    [unroll] for (uint dy = 0u; dy < 4u; dy++) {
        uint y = y0 + dy;
        if (y >= CACHED_H) break;
        float fy = (float(y) + 0.5) * scale.y;
        int py = clamp(int(fy), 0, max_p.y);
        float4 row_sz;
        [unroll] for (uint dx = 0u; dx < 4u; dx++) {
            int px = clamp(int((float(x0 + dx) + 0.5) * scale.x), 0, max_p.x);
            float d = depth.Load(int3(px, py, 0));
            float z = min(near / max(d, 1e-7), 1000.0);
            bool is_int = has_stencil && z < 900.0 && ((stencil_tex.Load(int3(px, py, 0)).g & 8u) != 0u);
            local_flags |= is_int ? 1u : 2u;
            row_sz[dx] = is_int ? -z : z;
        }
        extra.Store4(EXTRA_DEPTH + (y * CACHED_W + x0) * 4u, asuint(row_sz));
    }
#if defined(SM66) && defined(HAS_WAVE64)
    uint tile_flags = WaveActiveBitOr(local_flags);
    if (gi == 0u) {
        uint t_off = (gid.y * TILE_W + gid.x) * 4u;
        extra.Store(EXTRA_TILE_FLAGS + t_off, tile_flags);
        extra.Store(EXTRA_TILE_FLAGS_3X3 + t_off, 0u);
    }
#else
    if (local_flags != 0u) {
        uint ignored;
        InterlockedOr(gs_tile_flags, local_flags, ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0u) {
        uint t_off = (gid.y * TILE_W + gid.x) * 4u;
        extra.Store(EXTRA_TILE_FLAGS + t_off, gs_tile_flags);
        extra.Store(EXTRA_TILE_FLAGS_3X3 + t_off, 0u);
    }
#endif
}
#endif

#ifdef LASER
// Screen-space depth march for `CS_LaserLightShadowRaytracing`.
ByteAddressBuffer laser_list : register(t0);
Buffer<uint> laser_mask : register(t1);
RWByteAddressBuffer laser_out : register(u0);

[RootSignature(RS_EXT)]
[numthreads(32, 1, 1)]
void march_laser(uint3 at : SV_DispatchThreadID) {
    uint idx = at.x;
    if (idx >= 384u) return;
    if (((laser_mask[idx >> 5u] >> (idx & 31u)) & 1u) == 0u) return;

    CamFrame cf = load_cam();
    if (!cf.valid) return;

    uint base = idx * 512u;
    uint4 w03 = laser_list.Load4(base);
    float3 origin = asfloat(w03.xyz);
    float max_dist = f16tof32(w03.w >> 16u);
    if (!ok3(origin) || !ok1(max_dist) || max_dist <= 0.05) return;

    float cur_dist = asfloat(laser_out.Load(idx * 8u));
    if (ok1(cur_dist) && cur_dist < max_dist * 0.99) return;

    uint4 w47 = laser_list.Load4(base + 16u);
    float3 raw_dir = float3(
        f16tof32(w47.y & 0xffffu),
        f16tof32(w47.y >> 16u),
        f16tof32(w47.z & 0xffffu)
    );
    float dl = length(raw_dir);
    if (!ok3(raw_dir) || dl < 1e-4) return;
    float3 dir = raw_dir / dl;

    float limit = min(max_dist, 120.0);
    bool had_front = false;
    float prev_t = 0.05;
    const uint STEPS = 48u;
    for (uint s = 1u; s <= STEPS; s++) {
        float frac_s = float(s) / float(STEPS);
        float t = 0.05 + frac_s * frac_s * (limit - 0.05);
        float3 vp = world_to_view(cf, origin + dir * t);
        if (vp.z <= cf.near_z) {
            had_front = false;
            prev_t = t;
            continue;
        }
        float2 uv = view_to_uv(cf, vp);
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
            had_front = false;
            prev_t = t;
            continue;
        }
        int2 pix = int2(uv * float2(CACHED_W, CACHED_H));
        float sz = cached_z_at(pix);
        if (sz > 900.0) {
            had_front = true;
            prev_t = t;
            continue;
        }
        float diff = vp.z - sz;
        float thick = max(0.35, 0.08 * sz);
        if (diff > 0.0) {
            if (had_front && diff < thick) {
                float lo = prev_t, hi = t;
                for (uint b = 0u; b < 4u; b++) {
                    float mid = 0.5 * (lo + hi);
                    float3 mp = world_to_view(cf, origin + dir * mid);
                    float2 muv = view_to_uv(cf, mp);
                    float msz = cached_z_at(int2(muv * float2(CACHED_W, CACHED_H)));
                    if (mp.z > msz) hi = mid; else lo = mid;
                }
                laser_out.Store(idx * 8u, asuint(hi + 0.04));
                return;
            }
            had_front = false;
        } else {
            had_front = true;
        }
        prev_t = t;
    }
}
#endif

#ifdef PARTICLE
// Depth-buffer collision stand-in for `CS_CollisionRaytraced`.
Buffer<uint> particle_counts : register(t0);
ByteAddressBuffer particle_emitters : register(t1);
RWByteAddressBuffer particle_state : register(u0);

[RootSignature(RS_EXT)]
[numthreads(64, 1, 1)]
void collide_particles(uint3 at : SV_DispatchThreadID) {
    uint tid = at.x;
    uint emitter_idx = extra_u;
    uint count = particle_counts[emitter_idx];
    if (tid >= count) return;

    CamFrame cf = load_cam();
    if (!cf.valid) return;

    uint base = particle_emitters.Load(emitter_idx * 12u + 8u);
    uint off = (base + tid) * 96u;
    float3 pos = asfloat(particle_state.Load3(off));
    float4 vel4 = asfloat(particle_state.Load4(off + 36u));
    float3 vel_dir = vel4.xyz;
    float speed = vel4.w;
    uint flags = particle_state.Load(off + 76u);

    if (!ok3(pos) || !ok3(vel_dir) || !ok1(speed) || speed <= 1e-4 || (flags & 8u) != 0u) return;

    float3 vp = world_to_view(cf, pos);
    if (vp.z <= cf.near_z || vp.z > 400.0) return;
    float2 uv = view_to_uv(cf, vp);
    if (uv.x <= 0.01 || uv.x >= 0.99 || uv.y <= 0.01 || uv.y >= 0.99) return;

    int2 pix = int2(uv * float2(CACHED_W, CACHED_H));
    float sz = cached_z_at(pix);
    if (sz > 900.0) return;

    float pen = vp.z - sz;
    float thick = clamp(0.15 + speed * 0.04, 0.2, 1.2);
    if (pen <= 0.0 || pen >= thick) return;

    float3 n_ws = cached_normal_ws(cf, pix);
    float vn = dot(vel_dir, n_ws);
    if (vn >= -0.05) return;

    pos += n_ws * (pen + 0.02);
    float3 refl = vel_dir - 2.0 * vn * n_ws;
    float rl = length(refl);
    if (rl > 1e-4) vel_dir = refl / rl;
    speed *= 0.45;
    if (speed < 0.15) {
        speed = 0.0;
        flags |= 6u;
    }
    particle_state.Store3(off, asuint(pos));
    particle_state.Store4(off + 36u, asuint(float4(vel_dir, speed)));
    particle_state.Store(off + 76u, flags);
}
#endif
"#;
