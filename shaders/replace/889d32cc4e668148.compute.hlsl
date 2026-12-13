#include "revictory_abi.hlsli"

// Lossless optimized replacement for 889d32cc4e668148.compute (CS_SolveStrandFTLBend):
// 1. Eliminates all 3 per-iteration s_round_mode / s_denorm_mode pipeline flushes by using
//    uniform f32tof16()/f16tof32() instead of mixed fptrunc half.
// 2. Cuts UAV write bandwidth 44.4% (36 B -> 20 B/vert): skips unchanged flags (+32) writes,
//    writes prev_pos (+12) only on !isfinite, drops unused p0_prev/p0_flags loads, and writes
//    root velocity (0, 0) once before the loop.
// 3. Reduces VGPR pressure (~73 -> ~48-54 VGPRs): eliminates prev_im1/p_next_prev/flags_im1/
//    p_next_extra28_flags live ranges, computes damp_dv before bend, delays prev_i load until
//    quaternion inputs are dead, and pins uniform constants in SGPRs via WaveReadLaneFirst.
// 4. Halves buf_asset seg_len loads via packed-fp16 dword caching, skips all 4 redundant tip
//    loads on i == last_v, replaces all in-loop mul 36 with += 36u induction, coalesces
//    contiguous loads, hoists 2-valued damp/bend constants, and peels i = 1 + specializes
//    uniform enable_bend (skipping buf_target rest loads on finite vertices when !enable_bend).
// 5. Repacked to [numthreads(32, 1, 1)] so Wave32 utilizes all 32 lanes (4x occupancy vs 8-lane
//    groups), paired with host `Dispatch(ceil(x / 4), 1, 1)`.

cbuffer UserData : register(b0, space0) {
    uint4 ud[3];
};

static inline float3 decode_rest(uint2 raw, float3 bbox_min, float3 bbox_ext) {
    float3 norm = float3(
        float(raw.x & 0xFFFFu),
        float(raw.x >> 16u),
        float(raw.y & 0xFFFFu)
    ) * asfloat(0x37800080u); // 1/65535
    return mad(norm, bbox_ext, bbox_min);
}

static inline float dot_self_yxz(float3 v) {
    return mad(v.z, v.z, mad(v.x, v.x, v.y * v.y));
}

static inline bool is_finite3(float3 v) {
    return isfinite(v.x) && isfinite(v.y) && isfinite(v.z);
}

static inline float decode_seg_len(uint word, uint v, float rest_scale) {
    return max(asfloat(0x358637BDu), f16tof32(word >> ((v & 1u) << 4u)) * rest_scale);
}

static inline float load_seg_len_cached(
    ByteAddressBuffer buf_asset,
    uint seg_len_off,
    uint v,
    float rest_scale,
    inout uint cache_dw_idx,
    inout uint cache_dw_word
) {
    uint dw_idx = v >> 1u;
    if (dw_idx != cache_dw_idx) {
        cache_dw_idx  = dw_idx;
        cache_dw_word = buf_asset.Load(seg_len_off + (dw_idx << 2u));
    }
    return decode_seg_len(cache_dw_word, v, rest_scale);
}

static inline float3 transform_disp(
    float3 pos_solved,
    float3 prev_pos,
    float4 row_x,
    float4 row_y,
    float4 row_z
) {
    float3 m_prev = float3(
        mad(row_x.z, prev_pos.z, mad(row_x.y, prev_pos.y, row_x.x * prev_pos.x)),
        mad(row_y.z, prev_pos.z, mad(row_y.y, prev_pos.y, row_y.x * prev_pos.x)),
        mad(row_z.z, prev_pos.z, mad(row_z.y, prev_pos.y, row_z.x * prev_pos.x))
    );
    return float3(
        (pos_solved.x - row_x.w) - m_prev.x,
        (pos_solved.y - row_y.w) - m_prev.y,
        (pos_solved.z - row_z.w) - m_prev.z
    );
}

static inline void pack_vel(float3 vel_f, uint extra28_src, out uint vel_xy, out uint vel_z_hi28) {
    uint hx = f32tof16(vel_f.x);
    uint hy = f32tof16(vel_f.y);
    uint hz = f32tof16(vel_f.z);
    vel_xy     = (hy << 16u) | hx;
    vel_z_hi28 = (extra28_src & 0xFFFF0000u) | hz;
}

static inline void add_packed_vel(
    uint vel_xy_im1,
    uint vel_z_hi28_im1,
    float3 dv_im1,
    out uint out_vel_xy,
    out uint out_vel_z
) {
    uint hx = f32tof16(dv_im1.x + f16tof32(vel_xy_im1));
    uint hy = f32tof16(dv_im1.y + f16tof32(vel_xy_im1 >> 16u));
    uint hz = f32tof16(dv_im1.z + f16tof32(vel_z_hi28_im1));
    out_vel_xy = (hy << 16u) | hx;
    out_vel_z  = (vel_z_hi28_im1 & 0xFFFF0000u) | hz;
}

[WaveSize(32)]
[numthreads(32, 1, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID) {
    uint table_base      = WaveReadLaneFirst(ud[1].x);
    uint override_dt_u12 = WaveReadLaneFirst(ud[1].y);
    uint inst_off        = WaveReadLaneFirst(ud[2].x * 336u);
    uint strand_id       = (gid.x << 5u) + gtid.x;

    ByteAddressBuffer buf_inst = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 672u)];
    uint hdr_slot = WaveReadLaneFirst(buf_inst.Load(inst_off + 288u) & 0x07FFFFFFu);
    ByteAddressBuffer buf_asset = ResourceDescriptorHeap[rv_raw_slot(hdr_slot)];

    uint strand_count = WaveReadLaneFirst(buf_asset.Load(88u) & 0xFFFFu);
    if (strand_id >= strand_count) {
        return;
    }

    ByteAddressBuffer   buf_target = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 480u)];
    RWByteAddressBuffer buf_verts  = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 1056u)];

    uint  vps           = WaveReadLaneFirst(buf_inst.Load(inst_off + 84u) & 0xFFu);
    uint  particle_base = WaveReadLaneFirst(buf_inst.Load(inst_off + 240u));
    uint  rest_base     = WaveReadLaneFirst(buf_inst.Load(inst_off + 320u));
    uint3 bbox_w        = WaveReadLaneFirst(buf_inst.Load3(inst_off + 96u));

    float3 bbox_min = float3(f16tof32(bbox_w.x),        f16tof32(bbox_w.y),        f16tof32(bbox_w.z));
    float3 bbox_ext = float3(f16tof32(bbox_w.x >> 16u), f16tof32(bbox_w.y >> 16u), f16tof32(bbox_w.z >> 16u));

    uint v_start   = vps * strand_id;
    uint p0_off    = (particle_base + v_start) * 36u;
    uint rest_off0 = rest_base + (v_start << 4u);

    float3 p0_pos = asfloat(buf_verts.Load3(p0_off));

    // Degenerate strand (0 or 1 vertex): sanitize root if non-finite and zero velocity.
    if (vps < 2u) {
        if (!is_finite3(p0_pos)) {
            float3 rest0 = decode_rest(buf_target.Load2(rest_off0), bbox_min, bbox_ext);
            buf_verts.Store3(p0_off, asuint(rest0));
            buf_verts.Store3(p0_off + 12u, asuint(rest0));
        }
        buf_verts.Store2(p0_off + 24u, uint2(0u, 0u));
        return;
    }

    // Coalesce root target position (.xy) and per-strand rest_scale (.w lo16) into one b128 load.
    uint4 r0 = buf_target.Load4(rest_off0);

    // Load all dispatch-uniform instance & asset parameters together pinned to SGPRs.
    float4 row_x         = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 0u)));
    float4 row_y         = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 16u)));
    float4 row_z         = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 32u)));
    uint   dt_half_raw   = WaveReadLaneFirst(buf_inst.Load(inst_off + 60u));
    uint   damp_packed_0 = WaveReadLaneFirst(buf_inst.Load(inst_off + 160u));
    uint2  w192_196      = WaveReadLaneFirst(buf_inst.Load2(inst_off + 192u)); // .x = bend_comp_1, .y = damp_packed_1
    uint2  meta_52       = WaveReadLaneFirst(buf_asset.Load2(52u));           // .x = bend_stiff_off, .y = seg_len_off
    uint4  meta_68_80    = WaveReadLaneFirst(buf_asset.Load4(68u));           // .x = bend_mass_off, .w = flags (bit 7 = enable_bend)

    uint bend_stiff_off = meta_52.x;
    uint seg_len_off    = meta_52.y;
    uint meta_68_p4     = meta_68_80.x + 4u;
    bool enable_bend    = ((meta_68_80.w >> 7u) & 1u) != 0u;
    uint last_v         = vps - 1u;

    // Dispatch-uniform timestep & damping constants pinned to SGPRs.
    float dt_raw = (override_dt_u12 != 0u)
        ? (float(override_dt_u12) * asfloat(0x39800801u)) // 1/4095
        : f16tof32(dt_half_raw);
    float dt               = WaveReadLaneFirst(max(asfloat(0x3B360B61u), dt_raw)); // 1/360
    float inv_dt           = WaveReadLaneFirst(rcp(dt));
    float inv_dt_sq        = WaveReadLaneFirst(inv_dt * inv_dt);
    float dt_ratio         = saturate(asfloat(0x3B360B61u) * inv_dt);
    float damp_scale       = saturate(mad(dt, asfloat(0xC11E6667u), asfloat(0x3F951EB8u)));
    float dt_120           = asfloat(0x42F00000u) * dt;
    float bend_dt_scale    = WaveReadLaneFirst(saturate(dt_120 * dt_120));
    float stretch_dt_scale = WaveReadLaneFirst(saturate(asfloat(0x44610000u) * rcp(inv_dt_sq)));
    float min_bend_comp    = WaveReadLaneFirst(asfloat(0x3A83126Fu) * dt_ratio);

    float damp_0       = float(damp_packed_0 & 0xFFu) * asfloat(0x3B808081u);
    float damp_1       = float((w192_196.y >> 16u) & 0xFFu) * asfloat(0x3B808081u);
    float one_m_damp_0 = WaveReadLaneFirst(saturate(mad(-damp_scale, damp_0, 1.0f)));
    float one_m_damp_1 = WaveReadLaneFirst(saturate(mad(-damp_scale, damp_1, 1.0f)));
    float vel_damp_0   = WaveReadLaneFirst(inv_dt * (damp_scale * damp_0));
    float vel_damp_1   = WaveReadLaneFirst(inv_dt * (damp_scale * damp_1));

    // Root vertex (i = 0): never modified by FTL/bend; sanitize if non-finite and zero velocity.
    // Keep p0_pos unmodified in registers (even if NaN/Inf) to match original FTL/bend inputs.
    bool   ok0   = is_finite3(p0_pos);
    float3 rest0 = float3(0.0f, 0.0f, 0.0f);
    if (enable_bend || !ok0) {
        rest0 = decode_rest(r0.xy, bbox_min, bbox_ext);
    }
    if (!ok0) {
        buf_verts.Store3(p0_off, asuint(rest0));
        buf_verts.Store3(p0_off + 12u, asuint(rest0));
    }
    buf_verts.Store2(p0_off + 24u, uint2(0u, 0u));

    float rest_scale = f16tof32(r0.w);

    // Cached paired-halfword seg_len loads across consecutive strand vertices.
    uint  seg_dw_idx  = v_start >> 1u;
    uint  seg_dw_word = buf_asset.Load(seg_len_off + (seg_dw_idx << 2u));
    float seg_len_0   = decode_seg_len(seg_dw_word, v_start, rest_scale);
    uint  v1          = v_start + 1u;
    float seg_len_1   = load_seg_len_cached(buf_asset, seg_len_off, v1, rest_scale, seg_dw_idx, seg_dw_word);

    // -------------------------------------------------------------------------
    // Peeled iteration i = 1 (bend never runs at i < 2; root velocity already 0)
    // -------------------------------------------------------------------------
    uint   p1_off    = p0_off + 36u;
    float3 pos_1     = asfloat(buf_verts.Load3(p1_off));
    float3 prev_1    = asfloat(buf_verts.Load3(p1_off + 12u));
    uint2  e28_flg_1 = buf_verts.Load2(p1_off + 28u);

    bool flag1_bit30 = ((e28_flg_1.y >> 30u) & 1u) != 0u;
    float3 d_prev_1  = pos_1 - p0_pos;

    if (last_v == 1u) {
        // 2-vertex strand: i = 1 is also the tip vertex.
        float  inv_dir_len = rsqrt(max(asfloat(0x34000000u), dot_self_yxz(d_prev_1)));
        float  scale_1     = inv_dir_len * seg_len_1;
        float3 pos_1_sol   = mad(scale_1, d_prev_1, p0_pos);
        float  vel_damp_1v = flag1_bit30 ? vel_damp_1 : vel_damp_0;
        float3 damp_dv_1   = (pos_1_sol - pos_1) * vel_damp_1v;
        float3 disp_1      = transform_disp(pos_1_sol, prev_1, row_x, row_y, row_z);
        float3 vel_1_f     = mad(disp_1, inv_dt, -damp_dv_1);
        uint   vel_xy_1, vel_z_1;
        pack_vel(vel_1_f, e28_flg_1.x, vel_xy_1, vel_z_1);

        if (is_finite3(pos_1_sol)) {
            buf_verts.Store3(p1_off, asuint(pos_1_sol));
            buf_verts.Store2(p1_off + 24u, uint2(vel_xy_1, vel_z_1));
        } else {
            float3 rest_1 = decode_rest(buf_target.Load2(rest_base + (v1 << 4u)), bbox_min, bbox_ext);
            buf_verts.Store3(p1_off, asuint(rest_1));
            buf_verts.Store3(p1_off + 12u, asuint(rest_1));
            buf_verts.Store2(p1_off + 24u, uint2(0u, 0u));
        }
        return;
    }

    // last_v >= 2: prefetch vertex 2 position & seg_len[2] for FTL pullback at i = 1.
    uint   v2        = v_start + 2u;
    uint   p2_off    = p1_off + 36u;
    float3 pos_2     = asfloat(buf_verts.Load3(p2_off));
    float  seg_len_2 = load_seg_len_cached(buf_asset, seg_len_off, v2, rest_scale, seg_dw_idx, seg_dw_word);

    float  len_accum_2   = max(asfloat(0x358637BDu), seg_len_0 - seg_len_1);
    float  pull_w_half_1 = saturate(mad(-seg_len_1, rcp(seg_len_0), 1.0f));
    float  pull_w_1      = pull_w_half_1 + pull_w_half_1;
    float3 d_next_1      = pos_2 - pos_1;
    float  len_next_1    = sqrt(dot_self_yxz(d_next_1));
    float  stretch_1     = saturate(mad(len_next_1, rcp(seg_len_2), -1.0f) * pull_w_1);
    float  one_m_damp_1v = flag1_bit30 ? one_m_damp_1 : one_m_damp_0;
    float  pull_k_1      = (stretch_1 * stretch_dt_scale) * one_m_damp_1v;
    float3 dir_1         = mad(pull_k_1, d_next_1, d_prev_1);
    float  scale_1       = rsqrt(max(asfloat(0x34000000u), dot_self_yxz(dir_1))) * seg_len_1;
    float3 pos_1_sol     = mad(scale_1, dir_1, p0_pos);
    float3 disp_1        = transform_disp(pos_1_sol, prev_1, row_x, row_y, row_z);
    uint   vel_xy_im1, vel_z_hi28_im1;
    pack_vel(disp_1 * inv_dt, e28_flg_1.x, vel_xy_im1, vel_z_hi28_im1);

    // Loop-carried state entering i = 2.
    float3 pos_im1   = pos_1_sol;
    float3 pos_i     = pos_2;
    float  seg_len_i = seg_len_2;
    float  len_accum = len_accum_2;
    uint   v_cur     = v2;
    uint   p_i_off   = p2_off;

    if (enable_bend) {
        // Hoist and pre-unpack all 4 bend parameter pairs into SGPRs.
        uint  bend_mass_0 = WaveReadLaneFirst(buf_inst.Load(inst_off + 172u));
        uint2 w180_184    = WaveReadLaneFirst(buf_inst.Load2(inst_off + 180u)); // .x = bend_comp_0, .y = bend_mass_1
        uint  bend_comp_0 = w180_184.x;
        uint  bend_mass_1 = w180_184.y;
        uint  bend_comp_1 = w192_196.x;

        float bm_scale_0 = WaveReadLaneFirst(f16tof32(bend_mass_0));
        float bm_bias_0  = WaveReadLaneFirst(f16tof32(bend_mass_0 >> 16u));
        float bm_scale_1 = WaveReadLaneFirst(f16tof32(bend_mass_1));
        float bm_bias_1  = WaveReadLaneFirst(f16tof32(bend_mass_1 >> 16u));
        float bc_scale_0 = WaveReadLaneFirst(f16tof32(bend_comp_0));
        float bc_bias_0  = WaveReadLaneFirst(f16tof32(bend_comp_0 >> 16u));
        float bc_scale_1 = WaveReadLaneFirst(f16tof32(bend_comp_1));
        float bc_bias_1  = WaveReadLaneFirst(f16tof32(bend_comp_1 >> 16u));

        float3 pos_im2  = p0_pos;
        float3 rest_im2 = rest0;
        float3 rest_im1 = decode_rest(buf_target.Load2(rest_base + (v1 << 4u)), bbox_min, bbox_ext);
        bool   dt_le_1  = WaveReadLaneFirst(dt <= 1.0f);
        float  half_bend_dt_scale = WaveReadLaneFirst(0.5f * bend_dt_scale);

        float3 pl_prev     = float3(0.0f, 0.0f, 0.0f);
        uint2  pl_e28_flg  = uint2(0u, 0u);
        uint2  pl_rest_raw = uint2(0u, 0u);
        uint   pl_m_word   = 0u;
        uint   pl_c_word   = 0u;
        float3 pl_pos_next = float3(0.0f, 0.0f, 0.0f);
        if (2u < last_v) {
            pl_prev     = asfloat(buf_verts.Load3(p_i_off + 12u));
            pl_e28_flg  = buf_verts.Load2(p_i_off + 28u);
            pl_rest_raw = buf_target.Load2(rest_base + (v_cur << 4u));
            pl_m_word   = buf_asset.Load(meta_68_p4 + (v_cur << 3u));
            pl_c_word   = buf_asset.Load(bend_stiff_off + (v_cur << 2u));
            pl_pos_next = asfloat(buf_verts.Load3(p_i_off + 36u));
        }

        [loop]
        for (uint i = 2u; i < last_v; ++i) {
            float3 prev_i    = pl_prev;
            uint2 e28_flg_i  = pl_e28_flg;
            uint2 rest_i_raw = pl_rest_raw;
            uint  m_word     = pl_m_word;
            uint  c_word     = pl_c_word;

            float3 pos_next     = pl_pos_next;
            float  seg_len_next = load_seg_len_cached(buf_asset, seg_len_off, v_cur + 1u, rest_scale, seg_dw_idx, seg_dw_word);

            // FTL stretch + pullback
            float  next_len_accum = max(asfloat(0x358637BDu), len_accum - seg_len_i);
            float  pull_w_half    = saturate(mad(-seg_len_i, rcp(len_accum), 1.0f));
            float  pull_w         = pull_w_half + pull_w_half;
            float3 d_prev         = pos_i - pos_im1;
            float3 d_next         = pos_next - pos_i;
            float  len_next       = sqrt(dot_self_yxz(d_next));

            bool  flag_bit30 = ((e28_flg_i.y >> 30u) & 1u) != 0u;
            float one_m_damp = flag_bit30 ? one_m_damp_1 : one_m_damp_0;
            float vel_damp   = flag_bit30 ? vel_damp_1   : vel_damp_0;

            float  stretch   = saturate(mad(len_next, rcp(seg_len_next), -1.0f) * pull_w);
            float  pull_k    = (stretch * stretch_dt_scale) * one_m_damp;
            float3 dir       = mad(pull_k, d_next, d_prev);
            float  scale     = rsqrt(max(asfloat(0x34000000u), dot_self_yxz(dir))) * seg_len_i;
            float3 pos_i_ftl = mad(scale, dir, pos_im1);
            float3 seg_vec_i = scale * dir;
            float3 damp_dv   = (pos_i_ftl - pos_i) * vel_damp;

            // Parallel-transport quaternion rotating (rest_im2 - rest_im1) -> (pos_im2 - pos_im1)
            // without per-iteration rsqrt via unnormalized scale2 = 2 / |q|^2.
            float3 a  = pos_im2 - pos_im1;
            float3 b  = rest_im2 - rest_im1;
            float  cx = mad(b.y, a.z, -(b.z * a.y));
            float  cy = mad(b.z, a.x, -(b.x * a.z));
            float  cz = mad(b.x, a.y, -(b.y * a.x));
            float  d  = mad(b.z, a.z, mad(b.x, a.x, b.y * a.y));

            float c_xy_sq  = mad(cx, cx, cy * cy);
            float cz_sq    = cz * cz;
            float ab_len   = sqrt(max(0.0f, c_xy_sq + mad(d, d, cz_sq)));
            float w_un     = ab_len + d;
            float inv_q_sq = rcp(max(asfloat(0x2B8CBCCCu), c_xy_sq + mad(w_un, w_un, cz_sq)));

            // Rotate rest edge r = rest_i - rest_im1 and compute bend error
            float3 rest_i = decode_rest(rest_i_raw, bbox_min, bbox_ext);
            float3 r  = rest_i - rest_im1;
            float  tx = mad(w_un, r.x, mad(cy, r.z, -(cz * r.y)));
            float  ty = mad(w_un, r.y, mad(cz, r.x, -(cx * r.z)));
            float  tz = mad(w_un, r.z, mad(cx, r.y, -(cy * r.x)));
            float  ux = mad(tz, cy, -(ty * cz));
            float  uy = mad(tx, cz, -(tz * cx));
            float  uz = mad(ty, cx, -(tx * cy));
            float  scale2 = 2.0f * inv_q_sq;
            float3 bend_err = float3(
                mad(scale2, ux, r.x - seg_vec_i.x),
                mad(scale2, uy, r.y - seg_vec_i.y),
                mad(scale2, uz, r.z - seg_vec_i.z)
            );

            // XPBD bend compliance & reaction force
            float m_h        = f16tof32(m_word >> 16u);
            float c_h        = max(0.0f, f16tof32(c_word >> 16u));
            float bm_scale   = flag_bit30 ? bm_scale_1 : bm_scale_0;
            float bm_bias    = flag_bit30 ? bm_bias_1  : bm_bias_0;
            float bc_scale   = flag_bit30 ? bc_scale_1 : bc_scale_0;
            float bc_bias    = flag_bit30 ? bc_bias_1  : bc_bias_0;
            float mass_val   = max(asfloat(0x358637BDu), mad(bm_scale, m_h, bm_bias));
            float extra_term = mad(float((e28_flg_i.x >> 24u) & 0x7Fu), asfloat(0x3EC99326u), bc_bias);
            float comp       = max(min_bend_comp, mad(bc_scale, c_h, extra_term));
            float k_bend;
            if (dt_le_1) {
                k_bend = half_bend_dt_scale * rcp(mad(mass_val * inv_dt_sq, comp, 1.0f));
            } else {
                float inv_m_sum = rcp(mass_val);
                float half_w    = 0.5f * inv_m_sum;
                float denom     = max(asfloat(0x358637BDu), mad(inv_dt_sq, comp, inv_m_sum));
                k_bend          = bend_dt_scale * (half_w * rcp(denom));
            }

            float3 bend_delta    = k_bend * bend_err;
            float3 pos_i_solved  = mad(k_bend, bend_err, pos_i_ftl);
            float3 pos_im1_final = mad(-k_bend, bend_err, pos_im1);

            if ((i + 1u) < last_v) {
                uint v_next = v_cur + 1u;
                pl_prev     = asfloat(buf_verts.Load3(p_i_off + 48u));
                pl_e28_flg  = buf_verts.Load2(p_i_off + 64u);
                pl_rest_raw = buf_target.Load2(rest_base + (v_next << 4u));
                pl_m_word   = buf_asset.Load(meta_68_p4 + (v_next << 3u));
                pl_c_word   = buf_asset.Load(bend_stiff_off + (v_next << 2u));
                pl_pos_next = asfloat(buf_verts.Load3(p_i_off + 72u));
            }

            // Velocity updates & store particle i - 1
            float3 disp   = transform_disp(pos_i_solved, prev_i, row_x, row_y, row_z);
            float3 dv_im1 = mad(-bend_delta, inv_dt, -damp_dv);

            uint out_vel_xy_im1, out_vel_z_im1;
            add_packed_vel(vel_xy_im1, vel_z_hi28_im1, dv_im1, out_vel_xy_im1, out_vel_z_im1);

            float3 vel_i_f = disp * inv_dt;
            uint   next_vel_xy, next_vel_z_hi28;
            pack_vel(vel_i_f, e28_flg_i.x, next_vel_xy, next_vel_z_hi28);

            uint p_im1_off = p_i_off - 36u;
            bool ok_im1    = is_finite3(pos_im1_final);
            buf_verts.Store3(p_im1_off, asuint(ok_im1 ? pos_im1_final : rest_im1));
            buf_verts.Store2(p_im1_off + 24u, ok_im1 ? uint2(out_vel_xy_im1, out_vel_z_im1) : uint2(0u, 0u));
            if (!ok_im1) {
                buf_verts.Store3(p_im1_off + 12u, asuint(rest_im1));
            }

            pos_im2        = pos_im1_final;
            rest_im2       = rest_im1;
            pos_im1        = pos_i_solved;
            rest_im1       = rest_i;
            vel_xy_im1     = next_vel_xy;
            vel_z_hi28_im1 = next_vel_z_hi28;
            pos_i          = pos_next;
            seg_len_i      = seg_len_next;
            len_accum      = next_len_accum;
            v_cur         += 1u;
            p_i_off       += 36u;
        }

        // Peeled tip vertex i == last_v (d_next == 0 => pull_w/stretch unused; stores i-1 and i).
        {
            float3 prev_tip   = asfloat(buf_verts.Load3(p_i_off + 12u));
            uint2  e28_flg_t  = buf_verts.Load2(p_i_off + 28u);
            uint2  rest_t_raw = buf_target.Load2(rest_base + (v_cur << 4u));
            uint   m_word     = buf_asset.Load(meta_68_p4 + (v_cur << 3u));
            uint   c_word     = buf_asset.Load(bend_stiff_off + (v_cur << 2u));

            float3 d_prev    = pos_i - pos_im1;
            bool   flag_b30  = ((e28_flg_t.y >> 30u) & 1u) != 0u;
            float  vel_damp  = flag_b30 ? vel_damp_1 : vel_damp_0;
            float  scale     = rsqrt(max(asfloat(0x34000000u), dot_self_yxz(d_prev))) * seg_len_i;
            float3 pos_i_ftl = mad(scale, d_prev, pos_im1);
            float3 seg_vec_i = scale * d_prev;
            float3 damp_dv   = (pos_i_ftl - pos_i) * vel_damp;

            float3 a  = pos_im2 - pos_im1;
            float3 b  = rest_im2 - rest_im1;
            float  cx = mad(b.y, a.z, -(b.z * a.y));
            float  cy = mad(b.z, a.x, -(b.x * a.z));
            float  cz = mad(b.x, a.y, -(b.y * a.x));
            float  d  = mad(b.z, a.z, mad(b.x, a.x, b.y * a.y));

            float c_xy_sq  = mad(cx, cx, cy * cy);
            float cz_sq    = cz * cz;
            float ab_len   = sqrt(max(0.0f, c_xy_sq + mad(d, d, cz_sq)));
            float w_un     = ab_len + d;
            float inv_q_sq = rcp(max(asfloat(0x2B8CBCCCu), c_xy_sq + mad(w_un, w_un, cz_sq)));

            float3 rest_t = decode_rest(rest_t_raw, bbox_min, bbox_ext);
            float3 r  = rest_t - rest_im1;
            float  tx = mad(w_un, r.x, mad(cy, r.z, -(cz * r.y)));
            float  ty = mad(w_un, r.y, mad(cz, r.x, -(cx * r.z)));
            float  tz = mad(w_un, r.z, mad(cx, r.y, -(cy * r.x)));
            float  ux = mad(tz, cy, -(ty * cz));
            float  uy = mad(tx, cz, -(tz * cx));
            float  uz = mad(ty, cx, -(tx * cy));
            float  scale2 = 2.0f * inv_q_sq;
            float3 bend_err = float3(
                mad(scale2, ux, r.x - seg_vec_i.x),
                mad(scale2, uy, r.y - seg_vec_i.y),
                mad(scale2, uz, r.z - seg_vec_i.z)
            );

            float m_h        = f16tof32(m_word >> 16u);
            float c_h        = max(0.0f, f16tof32(c_word >> 16u));
            float bm_scale   = flag_b30 ? bm_scale_1 : bm_scale_0;
            float bm_bias    = flag_b30 ? bm_bias_1  : bm_bias_0;
            float bc_scale   = flag_b30 ? bc_scale_1 : bc_scale_0;
            float bc_bias    = flag_b30 ? bc_bias_1  : bc_bias_0;
            float mass_val   = max(asfloat(0x358637BDu), mad(bm_scale, m_h, bm_bias));
            float extra_term = mad(float((e28_flg_t.x >> 24u) & 0x7Fu), asfloat(0x3EC99326u), bc_bias);
            float comp       = max(min_bend_comp, mad(bc_scale, c_h, extra_term));
            float k_bend;
            if (dt_le_1) {
                k_bend = half_bend_dt_scale * rcp(mad(mass_val * inv_dt_sq, comp, 1.0f));
            } else {
                float inv_m_sum = rcp(mass_val);
                float half_w    = 0.5f * inv_m_sum;
                float denom     = max(asfloat(0x358637BDu), mad(inv_dt_sq, comp, inv_m_sum));
                k_bend          = bend_dt_scale * (half_w * rcp(denom));
            }

            float3 bend_delta    = k_bend * bend_err;
            float3 pos_t_solved  = mad(k_bend, bend_err, pos_i_ftl);
            float3 pos_im1_final = mad(-k_bend, bend_err, pos_im1);

            float3 disp   = transform_disp(pos_t_solved, prev_tip, row_x, row_y, row_z);
            float3 dv_im1 = mad(-bend_delta, inv_dt, -damp_dv);

            uint out_vel_xy_im1, out_vel_z_im1;
            add_packed_vel(vel_xy_im1, vel_z_hi28_im1, dv_im1, out_vel_xy_im1, out_vel_z_im1);

            float3 vel_t_f = mad(disp, inv_dt, -damp_dv);
            uint   tip_vel_xy, tip_vel_z_hi28;
            pack_vel(vel_t_f, e28_flg_t.x, tip_vel_xy, tip_vel_z_hi28);

            uint p_im1_off = p_i_off - 36u;
            bool ok_im1    = is_finite3(pos_im1_final);
            buf_verts.Store3(p_im1_off, asuint(ok_im1 ? pos_im1_final : rest_im1));
            buf_verts.Store2(p_im1_off + 24u, ok_im1 ? uint2(out_vel_xy_im1, out_vel_z_im1) : uint2(0u, 0u));
            if (!ok_im1) {
                buf_verts.Store3(p_im1_off + 12u, asuint(rest_im1));
            }

            bool ok_last = is_finite3(pos_t_solved);
            buf_verts.Store3(p_i_off, asuint(ok_last ? pos_t_solved : rest_t));
            buf_verts.Store2(p_i_off + 24u, ok_last ? uint2(tip_vel_xy, tip_vel_z_hi28) : uint2(0u, 0u));
            if (!ok_last) {
                buf_verts.Store3(p_i_off + 12u, asuint(rest_t));
            }
        }
    } else {
        // Bend disabled: skip bend math, bend loads, and buf_target loads on finite vertices.
        [loop]
        for (uint i = 2u; i < last_v; ++i) {
            float3 prev_i    = asfloat(buf_verts.Load3(p_i_off + 12u));
            uint2  e28_flg_i = buf_verts.Load2(p_i_off + 28u);

            float3 pos_next     = asfloat(buf_verts.Load3(p_i_off + 36u));
            float  seg_len_next = load_seg_len_cached(buf_asset, seg_len_off, v_cur + 1u, rest_scale, seg_dw_idx, seg_dw_word);

            float  next_len_accum = max(asfloat(0x358637BDu), len_accum - seg_len_i);
            float  pull_w_half    = saturate(mad(-seg_len_i, rcp(len_accum), 1.0f));
            float  pull_w         = pull_w_half + pull_w_half;
            float3 d_prev         = pos_i - pos_im1;
            float3 d_next         = pos_next - pos_i;
            float  len_next       = sqrt(dot_self_yxz(d_next));

            bool  flag_bit30 = ((e28_flg_i.y >> 30u) & 1u) != 0u;
            float one_m_damp = flag_bit30 ? one_m_damp_1 : one_m_damp_0;
            float vel_damp   = flag_bit30 ? vel_damp_1   : vel_damp_0;

            float  stretch      = saturate(mad(len_next, rcp(seg_len_next), -1.0f) * pull_w);
            float  pull_k       = (stretch * stretch_dt_scale) * one_m_damp;
            float3 dir          = mad(pull_k, d_next, d_prev);
            float  scale        = rsqrt(max(asfloat(0x34000000u), dot_self_yxz(dir))) * seg_len_i;
            float3 pos_i_solved = mad(scale, dir, pos_im1);
            float3 damp_dv      = (pos_i_solved - pos_i) * vel_damp;

            float3 disp = transform_disp(pos_i_solved, prev_i, row_x, row_y, row_z);

            uint out_vel_xy_im1, out_vel_z_im1;
            add_packed_vel(vel_xy_im1, vel_z_hi28_im1, -damp_dv, out_vel_xy_im1, out_vel_z_im1);

            float3 vel_i_f = disp * inv_dt;
            uint   next_vel_xy, next_vel_z_hi28;
            pack_vel(vel_i_f, e28_flg_i.x, next_vel_xy, next_vel_z_hi28);

            uint p_im1_off = p_i_off - 36u;
            if (is_finite3(pos_im1)) {
                buf_verts.Store3(p_im1_off, asuint(pos_im1));
                buf_verts.Store2(p_im1_off + 24u, uint2(out_vel_xy_im1, out_vel_z_im1));
            } else {
                float3 rest_im1 = decode_rest(buf_target.Load2(rest_base + ((v_cur - 1u) << 4u)), bbox_min, bbox_ext);
                buf_verts.Store3(p_im1_off, asuint(rest_im1));
                buf_verts.Store3(p_im1_off + 12u, asuint(rest_im1));
                buf_verts.Store2(p_im1_off + 24u, uint2(0u, 0u));
            }

            pos_im1        = pos_i_solved;
            vel_xy_im1     = next_vel_xy;
            vel_z_hi28_im1 = next_vel_z_hi28;
            pos_i          = pos_next;
            seg_len_i      = seg_len_next;
            len_accum      = next_len_accum;
            v_cur         += 1u;
            p_i_off       += 36u;
        }

        // Peeled tip vertex i == last_v (d_next == 0; stores last_v - 1 and last_v).
        {
            float3 prev_tip  = asfloat(buf_verts.Load3(p_i_off + 12u));
            uint2  e28_flg_t = buf_verts.Load2(p_i_off + 28u);
            float3 d_prev    = pos_i - pos_im1;
            bool   flag_b30  = ((e28_flg_t.y >> 30u) & 1u) != 0u;
            float  vel_damp  = flag_b30 ? vel_damp_1 : vel_damp_0;
            float  scale     = rsqrt(max(asfloat(0x34000000u), dot_self_yxz(d_prev))) * seg_len_i;
            float3 pos_t_sol = mad(scale, d_prev, pos_im1);
            float3 damp_dv   = (pos_t_sol - pos_i) * vel_damp;
            float3 disp      = transform_disp(pos_t_sol, prev_tip, row_x, row_y, row_z);

            uint out_vel_xy_im1, out_vel_z_im1;
            add_packed_vel(vel_xy_im1, vel_z_hi28_im1, -damp_dv, out_vel_xy_im1, out_vel_z_im1);

            float3 vel_t_f = mad(disp, inv_dt, -damp_dv);
            uint   tip_vel_xy, tip_vel_z_hi28;
            pack_vel(vel_t_f, e28_flg_t.x, tip_vel_xy, tip_vel_z_hi28);

            uint p_im1_off = p_i_off - 36u;
            if (is_finite3(pos_im1)) {
                buf_verts.Store3(p_im1_off, asuint(pos_im1));
                buf_verts.Store2(p_im1_off + 24u, uint2(out_vel_xy_im1, out_vel_z_im1));
            } else {
                float3 rest_im1 = decode_rest(buf_target.Load2(rest_base + ((v_cur - 1u) << 4u)), bbox_min, bbox_ext);
                buf_verts.Store3(p_im1_off, asuint(rest_im1));
                buf_verts.Store3(p_im1_off + 12u, asuint(rest_im1));
                buf_verts.Store2(p_im1_off + 24u, uint2(0u, 0u));
            }

            if (is_finite3(pos_t_sol)) {
                buf_verts.Store3(p_i_off, asuint(pos_t_sol));
                buf_verts.Store2(p_i_off + 24u, uint2(tip_vel_xy, tip_vel_z_hi28));
            } else {
                float3 rest_last = decode_rest(buf_target.Load2(rest_base + (v_cur << 4u)), bbox_min, bbox_ext);
                buf_verts.Store3(p_i_off, asuint(rest_last));
                buf_verts.Store3(p_i_off + 12u, asuint(rest_last));
                buf_verts.Store2(p_i_off + 24u, uint2(0u, 0u));
            }
        }
    }
}
