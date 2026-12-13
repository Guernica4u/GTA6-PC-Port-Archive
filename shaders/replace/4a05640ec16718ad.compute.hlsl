#include "revictory_abi.hlsli"

// Faithful optimized replacement for 4a05640ec16718ad.compute (CS_SolvePerVertConstraint):
// 1. Reconstructs structured control flow for all 22 GFX10 exec-mask blocks and uniform
//    collider-type dispatch (types 2, 4, 6, 16, 17, 20 + default), eliminating 282 loop
//    selects, 14-variable loop PHIs, and the duplicated 65-instruction Type-4 wall raycast.
// 2. Eliminates 116 legacy-mul fcmp/select guards (retaining exact zero/Inf guards only
//    where denominators or logs can genuinely hit 0) and unlocks hardware FMA across all math.
// 3. Replaces both emulated 64-bit integer divisions (19 i64 ops) with native 32-bit uint
//    div/mod, 7x 10-op software v_sin_f32 wrappers with native sin(), and 3x NaN-safe med3
//    expansions with clamp().
// 4. Skips wind/drag/buoyancy/trig + 2 buffer loads on root vertices (vert_in_strand == 0),
//    coalesces contiguous loads, removes duplicate inst[+276] load, and skips 4 unchanged
//    UAV writeback dwords (+12..24) per vertex.

cbuffer UserData : register(b0, space0) {
    uint4 ud[3];
};

static inline float fsign(float x) {
    return (x > 0.0f) ? 1.0f : ((x < 0.0f) ? -1.0f : 0.0f);
}

// Inverse quaternion rotation: q^-1 * v * q = v + 2 * cross(cross(v, q.xyz) + q.w * v, q.xyz)
// Matches GFX10 PC 0x10a4..0x1110, 0x11c8..0x12b8, 0x1688..0x1700, 0x1ffc..0x2070.
static inline float3 quat_rot_inv(float4 q, float3 v) {
    float3 u = cross(v, q.xyz) + q.w * v;
    return v + 2.0f * cross(u, q.xyz);
}

// Forward quaternion rotation: q * v * q^-1 = v + 2 * cross(q.xyz, cross(q.xyz, v) + q.w * v)
// Matches GFX10 PC 0x1eb8..0x1f14, 0x2074..0x20e4.
static inline float3 quat_rot(float4 q, float3 v) {
    float3 u = cross(q.xyz, v) + q.w * v;
    return v + 2.0f * cross(q.xyz, u);
}

static inline uint udiv_u24_u8(uint n, uint d) {
    float inv_d = WaveReadLaneFirst(1.0f / float(d));
    uint q = uint(float(n) * inv_d);
    uint prod = q * d;
    if (prod > n) {
        q -= 1u;
    } else if (n - prod >= d) {
        q += 1u;
    }
    return q;
}

static inline float3 mat3_mul_t(float3 r0, float3 r1, float3 r2, float3 v) {
    return mad(v.z, r2, mad(v.y, r1, v.x * r0));
}

static inline float3 unpack_target(uint2 raw_lo_hi, uint word_sel, float3 bbox_min, float3 bbox_size) {
    uint3 u = (word_sel == 0u)
        ? uint3(raw_lo_hi.x & 0xFFFFu, raw_lo_hi.x >> 16u, raw_lo_hi.y & 0xFFFFu)
        : uint3(raw_lo_hi.x >> 16u, raw_lo_hi.y & 0xFFFFu, raw_lo_hi.y >> 16u);
    return mad(float3(u) * asfloat(0x37800080u), bbox_size, bbox_min);
}

static inline void collide_type4_swept_cylinder(
    float3 p,
    float3 prev_p,
    float R,
    float H,
    inout float pen,
    inout float3 n_local
) {
    if ((p.y > H && prev_p.y > H) || (p.y < -H && prev_p.y < -H)) {
        return;
    }
    float R2 = R * R;
    float prev_r2 = prev_p.x * prev_p.x + prev_p.z * prev_p.z;
    if (abs(prev_p.y) < abs(H) && prev_r2 < R2) {
        float prev_r = sqrt(prev_r2);
        float3 hit_pt;
        if (H - abs(prev_p.y) < R - prev_r) {
            hit_pt = float3(prev_p.x, fsign(prev_p.y) * H, prev_p.z);
        } else {
            float inv_pr = rcp(max(asfloat(0x358637BDu), prev_r));
            hit_pt = float3((prev_p.x * inv_pr) * R, prev_p.y, (prev_p.z * inv_pr) * R);
        }
        float3 diff = hit_pt - p;
        pen = sqrt(dot(diff, diff));
        n_local = diff * rcp(max(asfloat(0x358637BDu), pen));
    } else {
        float over_h = abs(prev_p.y) - H;
        float dx_seg = p.x - prev_p.x;
        float dz_seg = p.z - prev_p.z;
        bool cap_hit = false;
        if (over_h > 0.0f) {
            float inv_abs_dy = rcp(abs(p.y - prev_p.y));
            float cap_x = mad(over_h * dx_seg, inv_abs_dy, prev_p.x);
            float cap_z = mad(over_h * dz_seg, inv_abs_dy, prev_p.z);
            if (cap_x * cap_x + cap_z * cap_z < R2) {
                float3 diff = float3(cap_x, fsign(prev_p.y) * H, cap_z) - p;
                pen = sqrt(dot(diff, diff));
                n_local = diff * rcp(max(asfloat(0x358637BDu), pen));
                cap_hit = true;
            }
        }
        if (!cap_hit) {
            float xz_len = sqrt(dx_seg * dx_seg + dz_seg * dz_seg);
            float inv_xz = rcp(max(asfloat(0x358637BDu), xz_len));
            float dir_x = dx_seg * inv_xz;
            float dir_z = dz_seg * inv_xz;
            float proj = prev_p.z * dir_z + prev_p.x * dir_x;
            float cx = mad(-proj, dir_x, prev_p.x);
            float cz = mad(-proj, dir_z, prev_p.z);
            float c2 = cz * cz + cx * cx;
            if (c2 < R2) {
                float half_chord = sqrt(R2 - c2);
                float hx = mad(-half_chord, dir_x, cx);
                float hz = mad(-half_chord, dir_z, cz);
                float t_hit = (abs(dx_seg) > asfloat(0x358637BDu))
                    ? ((p.x - hx) * rcp(dx_seg))
                    : ((dz_seg != 0.0f) ? ((p.z - hz) * rcp(dz_seg)) : 0.0f);
                if (t_hit > 0.0f && t_hit < 1.0f) {
                    float hy = mad(t_hit, prev_p.y - p.y, p.y);
                    if (abs(hy) <= H) {
                        float3 diff = float3(hx, hy, hz) - p;
                        pen = sqrt(dot(diff, diff));
                        n_local = diff * rcp(max(asfloat(0x358637BDu), pen));
                    }
                }
            }
        }
    }
}

static inline void quat_to_mat3(float4 q, out float3 r0, out float3 r1, out float3 r2) {
    float3 q2 = q.xyz + q.xyz;
    float  xx = q.x * q2.x;
    float  yy = q.y * q2.y;
    float  zz = q.z * q2.z;
    float  xy = q.x * q2.y;
    float  xz = q.x * q2.z;
    float  yz = q.y * q2.z;
    float  wx = q.w * q2.x;
    float  wy = q.w * q2.y;
    float  wz = q.w * q2.z;
    r0 = float3(1.0f - (yy + zz), xy - wz, xz + wy);
    r1 = float3(xy + wz, 1.0f - (xx + zz), yz - wx);
    r2 = float3(xz - wy, yz + wx, 1.0f - (xx + yy));
}

[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID) {
    // -------------------------------------------------------------------------
    // [PC 0x001c..0x0080] UserData, thread ID, bindless asset header, bounds check
    // -------------------------------------------------------------------------
    uint table_base      = WaveReadLaneFirst(ud[1].x);
    uint override_dt_u12 = WaveReadLaneFirst(ud[1].y);
    uint inst_off        = WaveReadLaneFirst(ud[2].x * 336u);
    uint tid             = (gid.x << 6u) + gtid.x;

    ByteAddressBuffer buf_inst = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 672u)];
    uint hdr_slot = WaveReadLaneFirst(buf_inst.Load(inst_off + 288u) & 0x07FFFFFFu);
    ByteAddressBuffer buf_asset = ResourceDescriptorHeap[rv_raw_slot(hdr_slot)];

    uint vert_count = WaveReadLaneFirst(buf_asset.Load(84u) >> 8u);
    if (tid >= vert_count) {
        return;
    }

    // -------------------------------------------------------------------------
    // [PC 0x0084..0x02a4] Table views, instance parameters, current vertex load
    // -------------------------------------------------------------------------
    ByteAddressBuffer   buf_target = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 480u)];
    RWByteAddressBuffer buf_verts  = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 1056u)];

    float4 row_x   = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 0u)));
    float4 row_y   = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 16u)));
    float4 row_z   = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 32u)));
    uint4  w48_60  = WaveReadLaneFirst(buf_inst.Load4(inst_off + 48u));  // +48..56 water plane/gravity, +60 dt/time
    uint   vps     = WaveReadLaneFirst(max(buf_inst.Load(inst_off + 84u) & 255u, 1u));
    uint   cur_vert_base = WaveReadLaneFirst(buf_inst.Load(inst_off + 240u));
    uint   tgt_off = WaveReadLaneFirst(buf_inst.Load(inst_off + 320u));  // +320 target buffer byte base

    // [PC 0x0154..0x0288] Reciprocal 32-bit div/mod replacing integer div/mod #1
    uint strand_id      = udiv_u24_u8(tid, vps);
    uint vert_in_strand = tid - strand_id * vps;

    float3 pos_local;
    uint2  cur_w28_32;
    {
        uint cur_off_in = (cur_vert_base + tid) * 36u;
        pos_local  = asfloat(buf_verts.Load3(cur_off_in + 12u));
        cur_w28_32 = buf_verts.Load2(cur_off_in + 28u);
    }

    // -------------------------------------------------------------------------
    // [PC 0x02a8..0x03a8] Transform vertex to sim/world space & test water plane
    // -------------------------------------------------------------------------
    float3 trans     = WaveReadLaneFirst(float3(row_x.w, row_y.w, row_z.w));
    float3 world_pos = trans + float3(
        dot(row_x.xyz, pos_local),
        dot(row_y.xyz, pos_local),
        dot(row_z.xyz, pos_local)
    );

    float3 g_dir = WaveReadLaneFirst(float3(f16tof32(w48_60.x),        f16tof32(w48_60.y),        f16tof32(w48_60.z)));
    float3 w_pt  = WaveReadLaneFirst(float3(f16tof32(w48_60.x >> 16u), f16tof32(w48_60.y >> 16u), f16tof32(w48_60.z >> 16u)));

    bool   is_underwater = (0.0f > dot(w_pt - world_pos, g_dir));
    uint   cur_keep      = (cur_w28_32.x & 0xFFFFu)
        | (cur_w28_32.y & 0x80000000u)
        | (is_underwater ? 0x40000000u : 0u);

    // -------------------------------------------------------------------------
    // [PC 0x0158..0x0d20] Root target unpack vs non-root dynamics & target constraint
    // (For root vertices, vert_in_strand == 0, wind/drag/buoyancy/integration and
    //  their SGPR/VGPR loads are skipped completely.)
    // -------------------------------------------------------------------------
    float3 pos;
    if (vert_in_strand == 0u) {
        uint3  bbox_w    = WaveReadLaneFirst(buf_inst.Load3(inst_off + 96u));
        float3 bbox_min  = WaveReadLaneFirst(float3(f16tof32(bbox_w.x),        f16tof32(bbox_w.y),        f16tof32(bbox_w.z)));
        float3 bbox_size = WaveReadLaneFirst(float3(f16tof32(bbox_w.x >> 16u), f16tof32(bbox_w.y >> 16u), f16tof32(bbox_w.z >> 16u)));
        pos = unpack_target(buf_target.Load2(tgt_off + (tid << 4u) + 4u), 1u, bbox_min, bbox_size);
    } else {
        uint4  w64_76         = WaveReadLaneFirst(buf_inst.Load4(inst_off + 64u)); // +64..72 wind, +76 flags/drag
        uint2  w164_68        = WaveReadLaneFirst(buf_inst.Load2(inst_off + 164u)); // +164 vel/damp, +168 air_params
        uint   w196           = WaveReadLaneFirst(buf_inst.Load(inst_off + 196u));  // +196 water damp
        uint   prev_vert_base = WaveReadLaneFirst(buf_inst.Load(inst_off + 244u));
        uint   water_params   = WaveReadLaneFirst(buf_asset.Load(108u));
        uint   stiff_a_off    = WaveReadLaneFirst(buf_asset.Load(68u));
        uint   stiff_b_off    = WaveReadLaneFirst(buf_asset.Load(52u));
        uint   w112           = WaveReadLaneFirst(buf_asset.Load(112u));
        uint   strand_tbl_off = WaveReadLaneFirst(buf_asset.Load(0u));
        uint   use_tpack      = WaveReadLaneFirst(buf_asset.Load(60u));
        uint2  sc_air         = WaveReadLaneFirst(buf_inst.Load2(inst_off + 172u));
        bool   any_underwater = WaveActiveAnyTrue(is_underwater);
        uint2  sc_water       = any_underwater ? WaveReadLaneFirst(buf_inst.Load2(inst_off + 184u)) : sc_air;

        uint   air_params   = w164_68.y;
        float  dt           = WaveReadLaneFirst(max(asfloat(0x3B360B61u), (override_dt_u12 != 0u) ? (float(override_dt_u12) * asfloat(0x39800801u)) : f16tof32(w48_60.w)));
        float  half_dt      = WaveReadLaneFirst(0.5f * dt);
        float  inv_dt       = WaveReadLaneFirst(rcp(dt));
        float  frame_time_f = WaveReadLaneFirst(float(w48_60.w >> 16u));

        float  vel_lim       = WaveReadLaneFirst(abs(f16tof32(w164_68.x)));
        float  air_damping   = WaveReadLaneFirst(f16tof32(w164_68.x >> 16u));
        float  water_damping = WaveReadLaneFirst(f16tof32(w196));

        float  nl_u8    = WaveReadLaneFirst(float((w112 >> 16u) & 255u));
        float  nl_exp   = WaveReadLaneFirst(asfloat(0x3C40C0C2u) * nl_u8);
        float  lo_c     = max(0.0f, mad(nl_u8, asfloat(0xBB1A33CFu), asfloat(0x3F4CCCCDu)));
        float  hi_c     = min(2.0f, mad(nl_u8, asfloat(0x3B1A33CFu), asfloat(0x3F99999Au)));
        float  dt_blend = WaveReadLaneFirst(mad(15.0f * (hi_c - lo_c), dt, lo_c));

        float3 parent_pos_local = asfloat(buf_verts.Load3((cur_vert_base + tid - 1u) * 36u + 12u));
        uint   prev_off         = (prev_vert_base + tid) * 36u;
        uint3  prev_24_32       = buf_verts.Load3(prev_off + 24u);

        float3 prev_vel_local = float3(
            f16tof32(prev_24_32.x),
            f16tof32(prev_24_32.x >> 16u),
            f16tof32(prev_24_32.y)
        );
        uint prev_w32 = prev_24_32.z;

        // [PC 0x0324..0x03dc] Rotate prev velocity and apply half-step gravity
        float3 vel = float3(
            dot(row_x.xyz, prev_vel_local),
            dot(row_y.xyz, prev_vel_local),
            dot(row_z.xyz, prev_vel_local)
        );
        vel = mad(half_dt, g_dir, vel);

        // [PC 0x01a8..0x0240, 0x03d8..0x045c] Wind/current relative velocity
        float3 env_vel = float3(0.0f, 0.0f, 0.0f);
        if ((w64_76.w & 2u) != 0u) {
            env_vel = is_underwater
                ? float3(f16tof32(w64_76.x >> 16u), f16tof32(w64_76.y >> 16u), f16tof32(w64_76.z >> 16u))
                : float3(f16tof32(w64_76.x),        f16tof32(w64_76.y),        f16tof32(w64_76.z));
        }
        float3 rel_vel       = env_vel - vel;
        float  rel_speed     = sqrt(dot(rel_vel, rel_vel));
        float  inv_rel_speed = rcp(max(asfloat(0x34000000u), rel_speed));
        float3 rel_dir       = rel_vel * inv_rel_speed;

        // [PC 0x0490..0x0510] Segment tangent vector in world space
        float3 rot_parent = float3(
            dot(row_x.xyz, parent_pos_local),
            dot(row_y.xyz, parent_pos_local),
            dot(row_z.xyz, parent_pos_local)
        );
        float3 seg_vec = (world_pos - trans) - rot_parent;

        // [PC 0x03d0..0x0518, 0x0520..0x06cc] Wind phase & turbulence flutter (skipped when turb_scale == 0)
        uint  env_params    = is_underwater ? water_params : air_params;
        float turb_u8       = float((env_params >> 16u) & 255u);
        float turb_scale    = float((env_params >> 8u) & 255u) * asfloat(0x3C40C0C2u);
        float3 wind_dir_raw = rel_dir;

        if (turb_scale != 0.0f) {
            // [PC 0x02c0..0x04f4] Octahedral decode previous normal & transform to world space
            float oct_u = mad(asfloat(0x3B002008u), float(prev_w32 & 1023u), -1.0f);
            float oct_v = mad(asfloat(0x3B002008u), float((prev_w32 >> 10u) & 1023u), -1.0f);
            float oct_z = 1.0f - abs(oct_u) - abs(oct_v);
            float oct_t = saturate(-oct_z);
            oct_u += (oct_u >= 0.0f) ? -oct_t : oct_t;
            oct_v += (oct_v >= 0.0f) ? -oct_t : oct_t;
            float3 oct_n     = float3(oct_u, oct_v, oct_z);
            float3 local_n   = oct_n * rsqrt(dot(oct_n, oct_n)); // |oct_n|^2 >= 1/3 always
            float3 world_n   = float3(
                dot(row_x.xyz, local_n),
                dot(row_y.xyz, local_n),
                dot(row_z.xyz, local_n)
            );
            float prev_weight = float((prev_w32 >> 20u) & 1023u) * asfloat(0x3A802008u);

            float phase_rate = mad(turb_u8, asfloat(0x3C2D7A48u), asfloat(0x3DCCCCCDu));
            float phase_f    = float(uint(frame_time_f * phase_rate));

            float sf   = float(strand_id);
            float sf05 = asfloat(0x3D4CCCCDu) * sf;
            float arg0 = mad(asfloat(0x3CB2031Du), phase_f, sf05);
            float gust_base = mad(
                saturate(asfloat(0x3C40C0C2u) * turb_u8),
                frac(6.0f * sin(arg0)) - 0.5f,
                0.5f
            );

            float dot_rn = dot(rel_dir, world_n);
            float gust_factor;
            if (dot_rn > 0.0f) {
                float a0 = mad(asfloat(0x3C2C0831u), phase_f, mad(sf, asfloat(0x3CCCCCCDu), 0.25f));
                float w1_acc = 0.5f * sin(a0); // PC 0x05ec: v_sin_f32 div:2
                float a1 = mad(asfloat(0x3D0F5C29u), phase_f, mad(sf, asfloat(0x3CCCCCCDu), 2.75f));
                w1_acc = mad(asfloat(0x3E99999Au), sin(a1), w1_acc);
                float a4 = mad(asfloat(0x3BF5C28Fu), phase_f, mad(asfloat(0x3CCCCCCDu), sf, 5.0f));
                float w1 = mad(mad(asfloat(0x3E4CCCCDu), sin(a4), w1_acc), 0.5f, 0.5f);

                float a2 = mad(asfloat(0x3B03126Fu), phase_f, sf05 + 3.0f);
                float w2_acc = sin(a2);
                float a3 = mad(asfloat(0x3DA9FBE7u), phase_f, sf05 + 8.0f);
                w2_acc = asfloat(0x3E99999Au) * (sin(a3) + w2_acc);
                float a5 = mad(asfloat(0x3D50E560u), phase_f, sf05 + 5.0f);
                float w2 = mad(mad(asfloat(0x3ECCCCCDu), sin(a5), w2_acc), 0.5f, 0.5f);

                float p_val   = w1 * gust_base;
                float pw      = p_val * w2;
                float pw_m1   = mad(p_val, w2, -1.0f);
                float log_val = 20.0f * log2(asfloat(0x3F666666u) * dot_rn);
                // Preserve v_mul_legacy_f32(log_val, 0.0) == 0.0 if dot_rn underflows
                float exp_val = exp2((pw == 0.0f) ? 0.0f : (log_val * pw));

                float a_wt      = mad(dot_rn, -0.5f, 1.0f) * prev_weight;
                float b_wt      = 2.0f - prev_weight;
                float speed_fac = saturate(asfloat(0x3CA3D70Au) * rel_speed);
                float c_wt      = mad(-a_wt, gust_base, -b_wt);

                float sf_term = pw_m1 * speed_fac;
                float k1      = mad(-sf_term, dot_rn, sf_term + 1.0f);
                float k2      = mad(exp_val, c_wt, a_wt * gust_base);
                gust_factor   = k1 * k2;
            } else {
                gust_factor = gust_base * prev_weight;
            }
            wind_dir_raw = mad(world_n * turb_scale, gust_factor, rel_dir);
        }

        // [PC 0x06d0..0x08f0] Anisotropic hair drag & underwater buoyancy acceleration
        float  seg_len          = sqrt(dot(seg_vec, seg_vec));
        float  wind_raw_len     = sqrt(dot(wind_dir_raw, wind_dir_raw));
        float  inv_seg_len      = rcp(max(asfloat(0x358637BDu), seg_len));
        float  inv_wind_raw_len = rcp(max(asfloat(0x34000000u), wind_raw_len));
        float  eff_speed        = wind_raw_len * rel_speed;
        float  water_submerge   = 20.0f * clamp(w_pt.z - world_pos.z, 0.0f, asfloat(0x3D4CCCCDu));

        float3 seg_dir  = seg_vec * inv_seg_len;
        float3 wind_dir = wind_dir_raw * inv_wind_raw_len;

        float3 c1 = cross(wind_dir, seg_dir);
        float3 c2 = cross(seg_dir, c1);

        float  proj_dot         = dot(is_underwater ? rel_vel : wind_dir, c2);
        float  axial_blend      = mad(asfloat(0xBB808082u), turb_u8, 1.0f);
        float3 drag_dir         = mad(wind_dir, axial_blend, c2);
        float  drag_dir_inv_len = rsqrt(max(asfloat(0x34000000u), dot(drag_dir, drag_dir)));

        float proj_speed    = proj_dot * min(50.0f, eff_speed);
        float drag_mag_term = is_underwater ? proj_speed : (proj_speed * proj_speed);

        float drag_coeff = is_underwater
            ? (float((w64_76.w >> 16u) & 255u) * asfloat(0x40FAFAFCu))
            : (float((w64_76.w >> 8u)  & 255u) * asfloat(0x3C008081u));
        float submerge_fac = is_underwater ? water_submerge : 1.0f;

        float thickness = asfloat(0x3D4CCCCDu);
        if (!is_underwater) {
            uint strand_data = buf_asset.Load(strand_tbl_off + (strand_id << 2u));
            thickness = float((strand_data >> 16u) & 255u) * asfloat(0x394D9A68u);
        }

        float  env_drag_u8  = float(env_params & 255u) * asfloat(0x3C40C0C2u);
        float  drag_const   = is_underwater ? 350.0f : 2048.0f;
        float  force_scalar = (((drag_const * drag_coeff) * env_drag_u8) * seg_len) * drag_mag_term * drag_dir_inv_len;
        float3 drag_accel   = ((force_scalar * drag_dir) * submerge_fac) * thickness;

        float3 buoy_accel = float3(0.0f, 0.0f, 0.0f);
        if (is_underwater) {
            float buoy_mag = asfloat(0xBC40C0C2u) * float(water_params >> 24u);
            buoy_accel = g_dir * buoy_mag;
        }

        // [PC 0x09e8..0x0b00] Semi-implicit velocity integration & speed clamping
        float3 accel = clamp(buoy_accel + drag_accel, -256.0f, 256.0f);
        vel = mad(half_dt, accel, vel);

        float damping = is_underwater ? water_damping : air_damping;

        float3 rel_vel_frame = clamp(mad(trans, inv_dt, vel) * damping, -vel_lim, vel_lim);
        float3 new_vel       = clamp(mad(inv_dt, -trans, rel_vel_frame), -10000.0f, 10000.0f);
        float3 pred_pos      = mad(new_vel, dt, world_pos);

        // [PC 0x0b08..0x0d20] Per-vertex stiffness/compliance constraint toward cur_target
        float v_stiff_a   = f16tof32(buf_asset.Load(stiff_a_off + ((tid << 3u) | 4u)) >> 16u);

        uint2 sc_pack = is_underwater ? sc_water : sc_air;
        float inv_mass = mad(f16tof32(sc_pack.x), v_stiff_a, f16tof32(sc_pack.x >> 16u));
        float inv_im   = rcp(max(asfloat(0x358637BDu), inv_mass));

        float3 to_target;
        {
            uint3  bbox_w    = WaveReadLaneFirst(buf_inst.Load3(inst_off + 96u));
            float3 bbox_min  = WaveReadLaneFirst(float3(f16tof32(bbox_w.x),        f16tof32(bbox_w.y),        f16tof32(bbox_w.z)));
            float3 bbox_size = WaveReadLaneFirst(float3(f16tof32(bbox_w.x >> 16u), f16tof32(bbox_w.y >> 16u), f16tof32(bbox_w.z >> 16u)));
            float3 cur_target = unpack_target(buf_target.Load2(tgt_off + (tid << 4u) + 4u), 1u, bbox_min, bbox_size);
            to_target = cur_target - pred_pos;
        }
        float dist_to_target = sqrt(dot(to_target, to_target));

        float v_stiff_b   = max(0.0f, f16tof32(buf_asset.Load(stiff_b_off + (tid << 2u))));
        float compliance  = mad(f16tof32(sc_pack.y), v_stiff_b, f16tof32(sc_pack.y >> 16u));

        float nl_scale = 1.0f;
        if (nl_exp > 0.0f) {
            float ratio = (v_stiff_b >= asfloat(0x358637BDu)) ? (compliance * rcp(v_stiff_b)) : 1.0f;
            float num   = (use_tpack != 0u)
                ? (ratio * f16tof32(buf_target.Load(tgt_off + (tid << 4u) + 12u) >> 16u))
                : ((4.0f * inv_mass) * compliance);
            float denom_d   = max(asfloat(0x358637BDu), dist_to_target);
            float base_val  = num * rcp(denom_d);
            // Exact match to DX10 min(1e6, exp2(log2(base_val) * nl_exp)) for base_val <= 0
            float p_val     = (base_val > 0.0f)
                ? min(1000000.0f, exp2(log2(base_val) * nl_exp))
                : ((base_val == 0.0f) ? 0.0f : 1000000.0f);
            nl_scale = mad(rcp(max(1.0f, ratio)), p_val - 1.0f, 1.0f);
        }

        float alpha_dt2   = ((inv_dt * inv_dt) * compliance) * nl_scale;
        float inv_denom_s = rcp(max(asfloat(0x358637BDu), mad(alpha_dt2, dt_blend, inv_im)));

        pos = mad(to_target * inv_denom_s, inv_im, pred_pos);
    }

    // -------------------------------------------------------------------------
    // [PC 0x0d24..0x2224] Per-vertex collision loop over active colliders (t20)
    // (Late-loaded collision uniforms avoid live overlap with dynamics.)
    // -------------------------------------------------------------------------
    float  accum_stiff_fade = 0.0f;
    float  accum_contact_w  = 0.0f;
    float3 accum_normal     = float3(0.0f, 0.0f, 0.0f);
    float  max_coll_w       = 0.0f;

    uint  w276          = WaveReadLaneFirst(buf_inst.Load(inst_off + 276u));
    float stick_u8      = WaveReadLaneFirst(float((w276 >> 16u) & 255u));
    uint  collider_mask = WaveReadLaneFirst(buf_asset.Load(116u));
    uint  num_colliders = WaveReadLaneFirst(buf_inst.Load(inst_off + 168u) >> 24u);

    if (collider_mask != 0u && num_colliders != 0u) {
        ByteAddressBuffer buf_colliders = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 704u)];

        uint colliders_byte_base = WaveReadLaneFirst(buf_inst.Load(inst_off + 248u));
        uint coll_pad_w          = WaveReadLaneFirst(buf_inst.Load(inst_off + 160u));
        uint water_fric_word     = WaveReadLaneFirst(buf_inst.Load(inst_off + 196u));

        float bounce_factor   = WaveReadLaneFirst(stick_u8 * asfloat(0x3B808081u));
        float fade_scale      = WaveReadLaneFirst(saturate(mad(stick_u8, asfloat(0xBB808081u), asfloat(0x3EFAE148u))));
        float air_fric_base   = WaveReadLaneFirst(float((coll_pad_w >> 8u) & 255u) * asfloat(0x3D70F0F2u));
        float water_fric_base = WaveReadLaneFirst(float(water_fric_word >> 24u) * asfloat(0x3B808081u));

        uint asset_flags_80 = WaveReadLaneFirst(buf_asset.Load(80u));
        bool flag_bit8      = ((asset_flags_80 >> 8u) & 1u) != 0u;
        bool flag_bit9      = ((asset_flags_80 >> 9u) & 1u) != 0u;

        // [PC 0x0dc8..0x0e80] Reciprocal 32-bit mod replacing integer div/mod #2
        uint coll_vps       = WaveReadLaneFirst(max(buf_asset.Load(92u) & 255u, 1u));
        uint coll_vis       = (coll_vps == vps) ? vert_in_strand : (tid - udiv_u24_u8(tid, coll_vps) * coll_vps);
        cur_keep           |= (coll_vis != 0u) ? 0x20000000u : 0u;

        uint  pad_start_vert = WaveReadLaneFirst(coll_pad_w >> 24u);
        float pad_val        = WaveReadLaneFirst(float((coll_pad_w >> 16u) & 255u) * asfloat(0x39CD9A68u));
        cur_keep            |= (coll_vis >= pad_start_vert) ? 0x08000000u : 0u;

        const float FLT_MAX_VAL = asfloat(0x7F7FFFFFu);

        [loop]
        for (int ci = int(num_colliders) - 1; ci >= 0; --ci) {
            uint  c_off        = colliders_byte_base + uint(ci) * 80u;
            uint  c_layer_mask = WaveReadLaneFirst(buf_colliders.Load(c_off + 28u));
            uint  c_flags      = WaveReadLaneFirst(buf_colliders.Load(c_off + 76u));

            // [PC 0x1008..0x102c] Wave-uniform collider filter
            if ((c_layer_mask & collider_mask) == 0u || (!flag_bit8 && (c_flags & 1u) != 0u)) {
                continue;
            }

            uint4 c_hdr  = WaveReadLaneFirst(buf_colliders.Load4(c_off));
            uint  c_type = c_hdr.w & 63u;

            // [PC 0x1070..0x1098] Root gate: hoist wave-uniform collider math into SGPRs above lane gate.
            bool can_test = ((cur_keep & 0x20000000u) != 0u) || (flag_bit9 && c_type > 6u);
            if (WaveActiveAllTrue(!can_test)) {
                continue;
            }

            float3 c_pos = WaveReadLaneFirst(asfloat(buf_colliders.Load3(c_off + 16u)));
            float4 q_cur = WaveReadLaneFirst(asfloat(buf_colliders.Load4(c_off + 32u)));
            float3 q_r0, q_r1, q_r2;
            quat_to_mat3(q_cur, q_r0, q_r1, q_r2);
            q_r0 = WaveReadLaneFirst(q_r0);
            q_r1 = WaveReadLaneFirst(q_r1);
            q_r2 = WaveReadLaneFirst(q_r2);

            bool  c_is_kinematic_snap = ((c_hdr.w >> 7u) & 1u) != 0u;
            float c_margin     = WaveReadLaneFirst(max(asfloat(0x34000000u), float((c_hdr.w >> 8u)  & 255u) * asfloat(0x3B808081u)));
            float c_inv_margin = WaveReadLaneFirst(rcp(c_margin));
            float c_fade_top   = WaveReadLaneFirst(float((c_hdr.w >> 16u) & 255u) * asfloat(0x3B808081u));
            float c_fade_bot   = WaveReadLaneFirst(float((c_hdr.w >> 24u) & 255u) * asfloat(0x3B808081u));
            float c_fric       = WaveReadLaneFirst(float((c_flags >> 8u)  & 255u) * asfloat(0x3B808081u));

            if (can_test) {
            // [PC 0x10a4..0x1110] Transform current vertex into collider local space
            float3 p_diff = pos - c_pos;
            float3 p      = mat3_mul_t(q_r0, q_r1, q_r2, p_diff);

            float3 n_local = float3(0.0f, 0.0f, 0.0f);
            float  pen     = -FLT_MAX_VAL;
            float  raw_w   = 0.0f;

            // Wave-uniform primitive dispatch
            [branch]
            switch (c_type) {
            case 2u: {
                // -------------------------------------------------------------
                // [PC 0x1118..0x11b8] Type 2: Tapered capsule push-out
                // w0 = r_bot, w1 = r_top, w2 = half_len
                // -------------------------------------------------------------
                float pad_radius = ((cur_keep & 0x08000000u) != 0u) ? pad_val : 0.0f;
                float r_bot      = WaveReadLaneFirst(asfloat(c_hdr.x));
                float r_top      = WaveReadLaneFirst(asfloat(c_hdr.y));
                float half_len   = WaveReadLaneFirst(asfloat(c_hdr.z));
                float rad_top    = r_top + pad_radius;

                float dy;
                float rad;
                if (p.y > half_len) {
                    dy  = p.y - half_len;
                    rad = rad_top;
                } else {
                    float rad_bot = r_bot + pad_radius;
                    dy = p.y + half_len;
                    if (p.y >= -half_len) {
                        float t = (half_len > 0.0f) ? (dy * WaveReadLaneFirst(rcp(half_len + half_len))) : 0.0f;
                        rad = mad(1.0f - t, rad_bot, t * rad_top);
                        dy  = 0.0f;
                    } else {
                        rad = rad_bot;
                    }
                }

                float d2    = p.x * p.x + p.z * p.z + dy * dy;
                float max_r = rad + c_margin;
                if (max_r >= 0.0f && d2 < max_r * max_r) {
                    float dist     = sqrt(d2);
                    float inv_dist = rcp(dist + asfloat(0x34000000u));
                    pen     = rad - dist;
                    raw_w   = saturate(mad(pen, c_inv_margin, 1.0f));
                    n_local = float3(p.x, dy, p.z) * inv_dist;
                }
                break;
            }
            case 4u: {
                // -------------------------------------------------------------
                // [PC 0x11c0..0x1678] Type 4: Swept finite cylinder
                // w0 = radius, w1 = half_height
                // -------------------------------------------------------------
                float  pad_radius = ((cur_keep & 0x08000000u) != 0u) ? pad_val : 0.0f;
                float  R          = WaveReadLaneFirst(asfloat(c_hdr.x)) + pad_radius;
                float  H          = WaveReadLaneFirst(asfloat(c_hdr.y)) + pad_radius;
                float4 q_prev     = WaveReadLaneFirst(asfloat(buf_colliders.Load4(c_off + 48u)));
                float3 c_prev_pos = WaveReadLaneFirst(asfloat(buf_colliders.Load3(c_off + 64u)));
                float3 qp_r0, qp_r1, qp_r2;
                quat_to_mat3(q_prev, qp_r0, qp_r1, qp_r2);
                qp_r0 = WaveReadLaneFirst(qp_r0);
                qp_r1 = WaveReadLaneFirst(qp_r1);
                qp_r2 = WaveReadLaneFirst(qp_r2);
                float3 prev_p     = mat3_mul_t(qp_r0, qp_r1, qp_r2, world_pos - c_prev_pos);

                collide_type4_swept_cylinder(p, prev_p, R, H, pen, n_local);
                raw_w = 0.0f;
                break;
            }
            case 6u: {
                // -------------------------------------------------------------
                // [PC 0x1680..0x1a84] Type 6: Swept OBB
                // w0, w1, w2 = half_extents (x, y, z)
                // -------------------------------------------------------------
                float  pad_radius = ((cur_keep & 0x08000000u) != 0u) ? pad_val : 0.0f;
                float3 half_ext   = WaveReadLaneFirst(float3(asfloat(c_hdr.x), asfloat(c_hdr.y), asfloat(c_hdr.z))) + pad_radius;
                float4 q_prev     = WaveReadLaneFirst(asfloat(buf_colliders.Load4(c_off + 48u)));
                float3 c_prev_pos = WaveReadLaneFirst(asfloat(buf_colliders.Load3(c_off + 64u)));
                float3 qp_r0, qp_r1, qp_r2;
                quat_to_mat3(q_prev, qp_r0, qp_r1, qp_r2);
                qp_r0 = WaveReadLaneFirst(qp_r0);
                qp_r1 = WaveReadLaneFirst(qp_r1);
                qp_r2 = WaveReadLaneFirst(qp_r2);
                float3 prev_p     = mat3_mul_t(qp_r0, qp_r1, qp_r2, world_pos - c_prev_pos);
                float3 clipped_prev = prev_p;

                // [PC 0x1710..0x1964] Inside-OBB face projection vs ray slab clipping
                if (abs(prev_p.x) < half_ext.x && abs(prev_p.y) < half_ext.y && abs(prev_p.z) < half_ext.z) {
                    float3 d = half_ext - abs(prev_p);
                    float best_d = FLT_MAX_VAL;
                    int   axis   = -1;
                    if (d.x < best_d) { best_d = d.x; axis = 0; }
                    if (d.y < best_d) { best_d = d.y; axis = 1; }
                    if (d.z < best_d) { axis = 2; }

                    if (axis == 0)      clipped_prev.x = fsign(prev_p.x) * half_ext.x;
                    else if (axis == 1) clipped_prev.y = fsign(prev_p.y) * half_ext.y;
                    else if (axis == 2) clipped_prev.z = fsign(prev_p.z) * half_ext.z;
                } else {
                    float t_enter = 0.0f;
                    if ((prev_p.x > half_ext.x && p.x < half_ext.x) || (prev_p.x < -half_ext.x && p.x > -half_ext.x)) {
                        t_enter = (abs(prev_p.x) - half_ext.x) * rcp(abs(prev_p.x - p.x));
                    }
                    if ((prev_p.y > half_ext.y && p.y < half_ext.y) || (prev_p.y < -half_ext.y && p.y > -half_ext.y)) {
                        t_enter = max(t_enter, (abs(prev_p.y) - half_ext.y) * rcp(abs(prev_p.y - p.y)));
                    }
                    if ((prev_p.z > half_ext.z && p.z < half_ext.z) || (prev_p.z < -half_ext.z && p.z > -half_ext.z)) {
                        t_enter = max(t_enter, (abs(prev_p.z) - half_ext.z) * rcp(abs(prev_p.z - p.z)));
                    }
                    t_enter = saturate(t_enter);
                    clipped_prev = mad(p - prev_p, t_enter, prev_p);
                }

                // [PC 0x196c..0x1a80] Swept hit vs static proximity distance
                float3 ext_eps = half_ext + asfloat(0x38D1B717u); // +1e-4
                if (abs(clipped_prev.x) <= ext_eps.x
                    && abs(clipped_prev.y) <= ext_eps.y
                    && abs(clipped_prev.z) <= ext_eps.z) {
                    float3 diff = clipped_prev - p;
                    float  d2   = dot(diff, diff);
                    pen     = sqrt(d2);
                    n_local = diff * rsqrt(max(asfloat(0x34000000u), d2));
                    raw_w   = 1.0f;
                } else {
                    float3 d = half_ext - abs(p);
                    float best_d = FLT_MAX_VAL;
                    int   axis   = -1;
                    if (d.x < best_d) { best_d = d.x; axis = 0; }
                    if (d.y < best_d) { best_d = d.y; axis = 1; }
                    if (d.z < best_d) { axis = 2; }

                    pen   = 0.0f;
                    raw_w = saturate(mad(best_d, c_inv_margin, 1.0f));
                    float p_sel = (axis == 2) ? p.z : ((axis == 1) ? p.y : p.x);
                    float s_sel = fsign(p_sel);
                    n_local = float3(
                        (axis == 0) ? s_sel : 0.0f,
                        (axis == 1) ? s_sel : 0.0f,
                        (axis == 2) ? s_sel : 0.0f
                    );
                }
                break;
            }
            case 16u: {
                // -------------------------------------------------------------
                // [PC 0x1a88..0x1bac] Type 16: Half-ellipsoid interior containment
                // w0 = rx, w1 = ry, w2 = rz
                // -------------------------------------------------------------
                float pad_radius = ((cur_keep & 0x08000000u) != 0u) ? pad_val : 0.0f;
                float ry_sgpr    = WaveReadLaneFirst(asfloat(c_hdr.y));
                float ry         = ry_sgpr - pad_radius;

                float w_bnd = saturate(mad(p.x, c_inv_margin, 1.0f));
                if (c_fade_top > 0.0f) {
                    float f_top = saturate(mad(mad(ry, 1.0f - c_fade_top, -p.y), c_inv_margin, 1.0f));
                    w_bnd = min(w_bnd, f_top);
                }
                if (c_fade_bot > 0.0f) {
                    float f_bot = saturate(mad(mad(ry, 1.0f - c_fade_bot, p.y), c_inv_margin, 1.0f));
                    w_bnd = min(w_bnd, f_bot);
                }

                if (w_bnd > 0.0f) {
                    float rx         = WaveReadLaneFirst(asfloat(c_hdr.x)) - pad_radius;
                    float rz         = WaveReadLaneFirst(asfloat(c_hdr.z)) - pad_radius;
                    float px_pos     = max(0.0f, p.x);
                    float ex         = (px_pos == 0.0f) ? 0.0f : (px_pos * rcp(rx));
                    float ey         = (p.y    == 0.0f) ? 0.0f : (p.y    * rcp(ry));
                    float ez         = (p.z    == 0.0f) ? 0.0f : (p.z    * rcp(rz));
                    float ellip_r_sq = ex * ex + ey * ey + ez * ez;

                    if (ellip_r_sq > 1.0f) {
                        float len     = sqrt(px_pos * px_pos + p.y * p.y + p.z * p.z);
                        float inv_len = rcp(len + asfloat(0x34000000u));
                        pen     = ((w_bnd * w_bnd) * len) * (1.0f - rsqrt(ellip_r_sq));
                        raw_w   = w_bnd;
                        n_local = float3(-px_pos, -p.y, -p.z) * inv_len;
                    }
                }
                break;
            }
            case 17u: {
                // -------------------------------------------------------------
                // [PC 0x1bb0..0x1cf8] Type 17: Half-capsule interior containment
                // NOTE: w0 = r_top (+half_len), w1 = r_bot (-half_len), w2 = half_len
                // -------------------------------------------------------------
                float pad_radius = ((cur_keep & 0x08000000u) != 0u) ? pad_val : 0.0f;
                float half_len   = WaveReadLaneFirst(asfloat(c_hdr.z));
                float w_bnd    = saturate(mad(p.x, c_inv_margin, 1.0f));

                float dy;
                float rad;
                if (p.y > half_len) {
                    dy  = p.y - half_len;
                    rad = WaveReadLaneFirst(asfloat(c_hdr.x)) - pad_radius;
                    if (c_fade_top > 0.0f) {
                        float f_top = saturate(mad(mad(rad, 1.0f - c_fade_top, -dy), c_inv_margin, 1.0f));
                        w_bnd = min(w_bnd, f_top);
                    }
                } else {
                    float r_bot = WaveReadLaneFirst(asfloat(c_hdr.y)) - pad_radius;
                    dy = p.y + half_len;
                    if (p.y < -half_len) {
                        rad = r_bot;
                        if (c_fade_bot > 0.0f) {
                            float f_bot = saturate(mad(mad(r_bot, 1.0f - c_fade_bot, dy), c_inv_margin, 1.0f));
                            w_bnd = min(w_bnd, f_bot);
                        }
                    } else {
                        float r_top = WaveReadLaneFirst(asfloat(c_hdr.x)) - pad_radius;
                        float t = (half_len > 0.0f) ? (dy * WaveReadLaneFirst(rcp(half_len + half_len))) : 0.0f;
                        rad = mad(1.0f - t, r_bot, t * r_top);
                        dy  = 0.0f;
                    }
                }

                if (w_bnd > 0.0f) {
                    float px_pos  = max(0.0f, p.x);
                    float dist_sq = p.z * p.z + px_pos * px_pos + dy * dy;
                    if (rad < 0.0f || dist_sq > rad * rad) {
                        float dist = sqrt(dist_sq);
                        if (dist > rad) {
                            float neg_inv_dist = rcp(asfloat(0xB4000000u) - dist); // -1 / (dist + FLT_EPSILON)
                            pen     = (w_bnd * w_bnd) * (dist - rad);
                            raw_w   = w_bnd;
                            n_local = float3(px_pos, dy, p.z) * neg_inv_dist;
                        }
                    }
                }
                break;
            }
            case 20u: {
                // -------------------------------------------------------------
                // [PC 0x0f88..0x0fb0, 0x1d20..0x1eb0] Type 20: Blended YZ capsule containment
                // Packed f16: w0=(r_top, r_bot), w1=(scale_r, offset_k), w2=(half_x, half_y)
                // -------------------------------------------------------------
                float pad_radius = ((cur_keep & 0x08000000u) != 0u) ? pad_val : 0.0f;
                float r_top_f16  = WaveReadLaneFirst(f16tof32(c_hdr.x));
                float r_bot_f16 = WaveReadLaneFirst(f16tof32(c_hdr.x >> 16u));
                float scale_r   = WaveReadLaneFirst(f16tof32(c_hdr.y));
                float offset_k  = WaveReadLaneFirst(f16tof32(c_hdr.y >> 16u));
                float hx_f16    = WaveReadLaneFirst(f16tof32(c_hdr.z));
                float hy_f16    = WaveReadLaneFirst(f16tof32(c_hdr.z >> 16u));

                bool  bot_gt_top = (r_bot_f16 > r_top_f16);
                float hy         = hy_f16 - pad_radius;
                float r_top_raw  = r_top_f16 - pad_radius;
                float y_hi       = hy + (bot_gt_top ? (offset_k * r_top_raw) : 0.0f);
                float w_bnd      = saturate(mad((hx_f16 - pad_radius) - abs(p.x), c_inv_margin, 1.0f));

                float dy;
                float rad;
                if (p.y > y_hi) {
                    dy  = p.y - hy;
                    rad = r_top_raw;
                    if (c_fade_top > 0.0f) {
                        float f_top = saturate(mad(mad(r_top_raw, 1.0f - c_fade_top, -dy), c_inv_margin, 1.0f));
                        w_bnd = min(w_bnd, f_top);
                    }
                } else {
                    float r_bot_raw = r_bot_f16 - pad_radius;
                    float y_lo      = (bot_gt_top ? 0.0f : (offset_k * (-r_bot_raw))) - hy;
                    if (p.y < y_lo) {
                        dy  = hy + p.y;
                        rad = r_bot_raw;
                        if (c_fade_bot > 0.0f) {
                            float f_bot = saturate(mad(mad(r_bot_raw, 1.0f - c_fade_bot, dy), c_inv_margin, 1.0f));
                            w_bnd = min(w_bnd, f_bot);
                        }
                    } else {
                        float span     = y_hi - y_lo;
                        float r_end_hi = bot_gt_top ? (scale_r * r_top_raw) : r_top_raw;
                        float r_end_lo = bot_gt_top ? r_bot_raw : (scale_r * r_bot_raw);
                        float t        = (span > 0.0f) ? ((p.y - y_lo) * rcp(span)) : 0.0f;
                        rad = mad(t, r_end_hi - r_end_lo, r_end_lo);
                        dy  = 0.0f;
                    }
                }

                if (w_bnd > 0.0f) {
                    float dist_sq = p.z * p.z + dy * dy;
                    if (rad < 0.0f || dist_sq > rad * rad) {
                        float dist = sqrt(dist_sq);
                        if (dist > rad) {
                            float inv_dist = rcp(dist + asfloat(0x34000000u));
                            pen     = (w_bnd * w_bnd) * (dist - rad);
                            raw_w   = w_bnd;
                            n_local = float3(0.0f, -dy * inv_dist, -p.z * inv_dist);
                        }
                    }
                }
                break;
            }
            default: {
                // [PC 0x1d00..0x1d1c] Default fallback for unrecognized types (e.g. 21):
                // raw_w = 1.0f allows containment_hit=1 if c_type > 14, then w is zeroed at PC 0x1f54.
                raw_w = 1.0f;
                break;
            }
            }

            // -----------------------------------------------------------------
            // [PC 0x1eb8..0x1f90] Rotate normal to world space & update weights
            // -----------------------------------------------------------------
            float pen_pos = max(0.0f, pen);

            if (c_type > 14u && abs(raw_w - 1.0f) < asfloat(0x3E4CCCCDu)) {
                cur_keep |= 0x10000000u;
            }

            float w = (pen_pos == 0.0f && raw_w == 1.0f) ? 0.0f : raw_w;

            if (pen_pos > 0.0f || w > 0.0f) {
                float3 n_world = float3(dot(q_r0, n_local), dot(q_r1, n_local), dot(q_r2, n_local));

                if ((c_flags & 2u) != 0u) {
                    accum_contact_w = max(accum_contact_w, w);
                }
                if ((c_layer_mask & 0x00080100u) != 0u) {
                    float w2 = w * w;
                    float w4 = w2 * w2;
                    float w8 = w4 * w4;
                    accum_stiff_fade = max(accum_stiff_fade, w8);
                    accum_contact_w  = max(accum_contact_w, fade_scale * w8);
                }

                // -------------------------------------------------------------
                // [PC 0x1f90..0x2218] Kinematic target snap vs push-out & friction
                // -------------------------------------------------------------
                if (c_is_kinematic_snap && w > 0.0f) {
                    uint3  bbox_w_k    = WaveReadLaneFirst(buf_inst.Load3(inst_off + 96u));
                    float3 bbox_min_k  = WaveReadLaneFirst(float3(f16tof32(bbox_w_k.x),        f16tof32(bbox_w_k.y),        f16tof32(bbox_w_k.z)));
                    float3 bbox_size_k = WaveReadLaneFirst(float3(f16tof32(bbox_w_k.x >> 16u), f16tof32(bbox_w_k.y >> 16u), f16tof32(bbox_w_k.z >> 16u)));
                    float3 prev_target = unpack_target(buf_target.Load2(tgt_off + (tid << 4u)), 0u, bbox_min_k, bbox_size_k);
                    pos = mad(w, prev_target - pos, pos);
                } else {
                    pos = mad(pen_pos, n_world, pos);

                    if (c_type != 6u) {
                        accum_normal = mad(w, n_world, accum_normal);
                        max_coll_w   = max(max_coll_w, w);
                    }

                    if (w > asfloat(0x358637BDu)) {
                        // Relative displacement wrt collider rigid-body motion via wave-uniform Q_cur * Q_prev^T
                        float4 q_prev_w   = WaveReadLaneFirst(asfloat(buf_colliders.Load4(c_off + 48u)));
                        float3 c_prev_w   = WaveReadLaneFirst(asfloat(buf_colliders.Load3(c_off + 64u)));
                        float3 qp_r0, qp_r1, qp_r2;
                        quat_to_mat3(q_prev_w, qp_r0, qp_r1, qp_r2);
                        qp_r0 = WaveReadLaneFirst(qp_r0);
                        qp_r1 = WaveReadLaneFirst(qp_r1);
                        qp_r2 = WaveReadLaneFirst(qp_r2);
                        float3 rd_r0 = WaveReadLaneFirst(float3(dot(q_r0, qp_r0), dot(q_r0, qp_r1), dot(q_r0, qp_r2)));
                        float3 rd_r1 = WaveReadLaneFirst(float3(dot(q_r1, qp_r0), dot(q_r1, qp_r1), dot(q_r1, qp_r2)));
                        float3 rd_r2 = WaveReadLaneFirst(float3(dot(q_r2, qp_r0), dot(q_r2, qp_r1), dot(q_r2, qp_r2)));
                        float3 wp = world_pos - c_prev_w;
                        float3 prev_rot = float3(dot(rd_r0, wp), dot(rd_r1, wp), dot(rd_r2, wp));
                        float3 rel_disp = (pos - c_pos) - prev_rot;

                        float  disp_n    = dot(rel_disp, n_world);
                        bool   receding  = (w < asfloat(0x3F7FFFFEu)) && (disp_n > 0.0f);
                        float  bounce    = receding ? bounce_factor : 0.0f;
                        float3 tang_disp = mad(-((1.0f - bounce) * disp_n), n_world, rel_disp);

                        float tang_len = sqrt(dot(tang_disp, tang_disp));
                        if (tang_len > asfloat(0x358637BDu)) {
                            float prox_div = (pen_pos <= 0.0f)
                                ? max(1.0f, (50.0f * rcp(1.0f + bounce)) * c_margin)
                                : 1.0f;
                            float hair_fric = ((cur_keep & 0x40000000u) != 0u) ? water_fric_base : air_fric_base;
                            float mu = min(1.0f, sqrt(c_fric * hair_fric) * rcp(prox_div));

                            float damp;
                            if (pen_pos > 0.0f) {
                                damp = min(1.0f, (mu * pen_pos) * rcp(tang_len));
                            } else {
                                float one_m_w = 1.0f - w;
                                float falloff = mad(
                                    asfloat(0xBC0DBFD7u),
                                    one_m_w,
                                    exp2(asfloat(0xC0DB4A26u) * one_m_w)
                                );
                                damp = falloff * mu;
                            }
                            pos = mad(-tang_disp, damp, pos);
                        }
                    }
                }
            }
            }
        }
    }

    // -------------------------------------------------------------------------
    // [PC 0x2240..0x23b0] Pack contact/normal metadata & store updated vertex
    // -------------------------------------------------------------------------
    // Store new position at +0 (offsets +12..24 are untouched in u6 so redundant
    // load/store of pos_local & cur_w24 is omitted with identical memory state).
    uint cur_off_out = (cur_vert_base + tid) * 36u;
    buf_verts.Store3(cur_off_out, asuint(pos));

    float k  = (max_coll_w * asfloat(0x3B808081u)) * stick_u8;
    float k2 = k * k;
    float k4 = k2 * k2;
    float fade_out = max(k4 * k4, accum_stiff_fade);

    uint out_w28 = (cur_keep & 0xFFFFu)
        | ((uint(mad(255.0f, accum_contact_w, 0.5f)) & 255u) << 16u)
        | ((uint(mad(127.0f, fade_out,        0.5f)) & 127u) << 24u)
        | (((cur_keep & 0x10000000u) != 0u) ? 0x80000000u : 0u);

    // Octahedral encode accumulated collision normal into 10+10 bits
    // CRITICAL: When accum_normal == 0 (l1 == 0), original GFX10 v_rcp(0)=+Inf ->
    // v_fmac(0, +Inf, 0)=NaN -> v_cvt_u32_f32(NaN)=0u (decoding to (0,0,-1) next frame).
    float  n_inv = rsqrt(max(asfloat(0x34000000u), dot(accum_normal, accum_normal)));
    float3 nn    = accum_normal * n_inv;
    float  l1    = abs(nn.x) + abs(nn.y) + abs(nn.z);

    uint u10 = 0u;
    uint v10 = 0u;
    if (l1 > 0.0f) {
        float inv_l1 = rcp(l1);
        float nx_l1  = nn.x * inv_l1;
        float ny_l1  = nn.y * inv_l1;
        float fold   = saturate(-nn.z * inv_l1);
        float oct_x  = nx_l1 + ((nx_l1 >= 0.0f) ? fold : -fold);
        float oct_y  = ny_l1 + ((ny_l1 >= 0.0f) ? fold : -fold);
        u10 = uint(mad(511.5f, oct_x, 512.0f));
        v10 = uint(mad(511.5f, oct_y, 512.0f));
    }

    uint w10     = uint(mad(1023.0f, saturate(max_coll_w), 0.5f));
    uint out_w32 = (cur_keep & 0xC0000000u)
        | (w10 << 20u)
        | (v10 << 10u)
        | u10;

    buf_verts.Store2(cur_off_out + 28u, uint2(out_w28, out_w32));
}
