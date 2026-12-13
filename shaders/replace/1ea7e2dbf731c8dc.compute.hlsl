#include "revictory_abi.hlsli"

// Optimized replacement for 1ea7e2dbf731c8dc.compute (SMH hair strand FTL + XPBD bend solver):
// 1. Packs 32 independent hair strands per Wave32 (`[numthreads(32, 1, 1)]`, host Dispatch X / 32):
//    eliminates all 31-of-32 idle-lane occupancy loss, removes 1,536 B groupshared LDS, and
//    removes both `GroupMemoryBarrier()` synchronizations.
// 2. Hoists all dispatch-uniform asset/instance matrices, timesteps, and bend constants into SGPRs
//    above the tail-strand return gate and streams vertices in registers with write-back as soon
//    as each vertex finalizes.
// 3. Preserves exact FTL + shortest-arc quaternion bend math, packed fp16 seg_len dword caching,
//    20 B finite stores, and rest-pose recovery on non-finite coordinates.

cbuffer UserData : register(b0, space0) {
    uint4 ud[3];
};

static inline float3 unpack_rest_pos(uint2 w01, float3 bbox_min, float3 bbox_size) {
    const float INV_65535 = asfloat(0x37800080u);
    float3 u = float3(
        float(w01.x & 0xFFFFu),
        float(w01.x >> 16u),
        float(w01.y & 0xFFFFu)
    ) * INV_65535;
    return mad(u, bbox_size, bbox_min);
}

static inline float load_seg_len_cached(
    ByteAddressBuffer buf_asset,
    uint seg_len_off,
    uint v,
    float rest_scale,
    inout uint cache_dw_idx,
    inout uint cache_dw_word
) {
    const float EPS_1E6 = asfloat(0x358637BDu);
    uint dw_idx = v >> 1u;
    if (dw_idx != cache_dw_idx) {
        cache_dw_idx = dw_idx;
        cache_dw_word = buf_asset.Load(seg_len_off + (dw_idx << 2u));
    }
    return max(EPS_1E6, f16tof32(cache_dw_word >> ((v & 1u) << 4u)) * rest_scale);
}

static inline void ftl_interior(
    float3 p_prev, float3 p_curr, float3 d_prev,
    float3 p_next, float seg_len_i, float seg_len_next,
    float two_rem, float one_m_damp, float vel_damp, float dt_sq_900,
    out float3 seg_vec, out float3 p_ftl, out float3 damp_v
) {
    const float FLT_EPS = asfloat(0x34000000u);
    float3 d_next = p_next - p_curr;
    float next_dist = sqrt(dot(d_next, d_next));
    float strain = saturate(mad(next_dist, rcp(seg_len_next), -1.0f) * two_rem);
    float pull_w = (dt_sq_900 * strain) * one_m_damp;
    float3 dir_raw = mad(float3(pull_w, pull_w, pull_w), d_next, d_prev);
    float scale_seg = rsqrt(max(FLT_EPS, dot(dir_raw, dir_raw))) * seg_len_i;
    seg_vec = dir_raw * scale_seg;
    p_ftl = mad(dir_raw, float3(scale_seg, scale_seg, scale_seg), p_prev);
    damp_v = (p_ftl - p_curr) * vel_damp;
}

static inline void ftl_tip(
    float3 p_prev, float3 p_curr, float3 d_prev,
    float seg_len_i, float vel_damp,
    out float3 seg_vec, out float3 p_ftl, out float3 damp_v
) {
    const float FLT_EPS = asfloat(0x34000000u);
    float scale_seg = rsqrt(max(FLT_EPS, dot(d_prev, d_prev))) * seg_len_i;
    seg_vec = d_prev * scale_seg;
    p_ftl = mad(d_prev, float3(scale_seg, scale_seg, scale_seg), p_prev);
    damp_v = (p_ftl - p_curr) * vel_damp;
}

static inline void apply_bend_v_to_u(
    float3 v, float3 u,
    float3 r_seg, float3 seg_vec,
    float k_bend, float3 p_ftl, float3 p_prev,
    out float3 bend_delta, out float3 p_i_new, out float3 p_prev_new
) {
    const float EPS_1E12 = asfloat(0x2B8CBCCCu); // (asfloat(0x358637BDu))^2
    float d = dot(v, u);
    float3 c = cross(v, u);
    float c_sq = dot(c, c);
    float vu_len = sqrt(max(0.0f, mad(d, d, c_sq)));
    float qw_raw = vu_len + d;
    float inv_q_sq = rcp(max(EPS_1E12, mad(qw_raw, qw_raw, c_sq)));
    float3 t_un = mad(float3(qw_raw, qw_raw, qw_raw), r_seg, cross(c, r_seg));
    float scale2 = 2.0f * inv_q_sq;
    float3 bend_err = mad(float3(scale2, scale2, scale2), cross(c, t_un), r_seg - seg_vec);
    float3 kv = float3(k_bend, k_bend, k_bend);
    bend_delta = bend_err * kv;
    p_i_new = mad(bend_err, kv, p_ftl);
    p_prev_new = mad(-bend_err, kv, p_prev);
}

static inline void write_vert(
    RWByteAddressBuffer uav_sim,
    ByteAddressBuffer buf_rest,
    uint sim_byte_off,
    float3 out_p,
    float3 out_v,
    uint word7,
    float3 rp_cached,
    bool have_rp,
    uint rest_addr,
    float3 rest_bbox_min,
    float3 rest_bbox_size
) {
    float3 pv = clamp(out_v, -65504.0f, 65504.0f);
    uint pack_xy = f32tof16(pv.x) | (f32tof16(pv.y) << 16u);
    uint pack_zh = (word7 & 0xFFFF0000u) | f32tof16(pv.z);
    bool ok = isfinite(out_p.x) && isfinite(out_p.y) && isfinite(out_p.z);
    uav_sim.Store3(sim_byte_off, asuint(ok ? out_p : rp_cached));
    uav_sim.Store2(sim_byte_off + 24u, ok ? uint2(pack_xy, pack_zh) : uint2(0u, 0u));
    if (!ok) {
        float3 rp = rp_cached;
        if (!have_rp) {
            rp = unpack_rest_pos(buf_rest.Load2(rest_addr), rest_bbox_min, rest_bbox_size);
            uav_sim.Store3(sim_byte_off, asuint(rp));
        }
        uav_sim.Store3(sim_byte_off + 12u, asuint(rp));
    }
}

static inline float3 compute_vel_bias(
    float3 prev_pos,
    float4 m_row0, float4 m_row1, float4 m_row2,
    float3 m_trans, float inv_dt
) {
    return float3(
        (-m_trans.x - dot(m_row0.xyz, prev_pos)) * inv_dt,
        (-m_trans.y - dot(m_row1.xyz, prev_pos)) * inv_dt,
        (-m_trans.z - dot(m_row2.xyz, prev_pos)) * inv_dt
    );
}

static inline float compute_k_bend_words(
    uint w_a,
    uint w_b,
    uint word7,
    float bm_scale,
    float bm_bias,
    float bc_scale,
    float bc_bias,
    float min_alpha,
    float inv_dt_sq,
    float bend_dt_scale,
    bool  dt_le_1,
    float half_bend_dt_scale
) {
    const float EPS_1E6 = asfloat(0x358637BDu);
    float val_a = f16tof32(w_a >> 16u);
    float val_b = max(0.0f, f16tof32(w_b >> 16u));

    float mass_or_k = max(EPS_1E6, mad(bm_scale, val_a, bm_bias));
    uint  ubfe7 = (word7 >> 24u) & 0x7Fu;
    float t1    = mad(float(ubfe7), asfloat(0x3EC99326u), bc_bias);
    float alpha = max(mad(bc_scale, val_b, t1), min_alpha);
    if (dt_le_1) {
        return half_bend_dt_scale * rcp(mad(mass_or_k * inv_dt_sq, alpha, 1.0f));
    }
    float inv_k      = rcp(mass_or_k);
    float denom      = max(EPS_1E6, mad(alpha, inv_dt_sq, inv_k));
    float bend_stiff = (0.5f * inv_k) * rcp(denom);
    return bend_dt_scale * bend_stiff;
}

[WaveSize(32)]
[numthreads(32, 1, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID) {
    const float EPS_1E6 = asfloat(0x358637BDu);

    uint strand_idx = (gid.x << 5u) + gtid.x;
    uint t0 = WaveReadLaneFirst(ud[1].x);
    uint ud_dt = WaveReadLaneFirst(ud[1].y);
    uint inst_off = WaveReadLaneFirst(ud[2].x * 336u);

    ByteAddressBuffer buf_inst = ResourceDescriptorHeap[rv_table_raw_slot(t0, 672u)];
    uint asset_desc = WaveReadLaneFirst(buf_inst.Load(inst_off + 288u));
    ByteAddressBuffer buf_asset = ResourceDescriptorHeap[rv_raw_slot(asset_desc & 0x07FFFFFFu)];

    uint3 asset_hdr = WaveReadLaneFirst(buf_asset.Load3(80u));
    uint num_strands = WaveReadLaneFirst(asset_hdr.z & 0xFFFFu);
    uint num_verts = WaveReadLaneFirst(buf_inst.Load(inst_off + 84u) & 0xFFu);
    if (num_verts == 0u || num_strands == 0u) {
        return;
    }

    uint sim_vert_base = WaveReadLaneFirst(buf_inst.Load(inst_off + 240u));
    uint rest_byte_off = WaveReadLaneFirst(buf_inst.Load(inst_off + 320u));
    uint3 rest_bbox_w  = WaveReadLaneFirst(buf_inst.Load3(inst_off + 96u));
    float3 rest_bbox_min  = WaveReadLaneFirst(float3(f16tof32(rest_bbox_w.x),        f16tof32(rest_bbox_w.y),        f16tof32(rest_bbox_w.z)));
    float3 rest_bbox_size = WaveReadLaneFirst(float3(f16tof32(rest_bbox_w.x >> 16u), f16tof32(rest_bbox_w.y >> 16u), f16tof32(rest_bbox_w.z >> 16u)));
    ByteAddressBuffer buf_rest = ResourceDescriptorHeap[rv_table_raw_slot(t0, 480u)];
    RWByteAddressBuffer uav_sim = ResourceDescriptorHeap[rv_table_raw_slot(t0, 1056u)];

    // Degenerate 1-vertex strand fast path (uniform branch).
    if (num_verts == 1u) {
        if (strand_idx >= num_strands) {
            return;
        }
        uint sim_byte_off = (sim_vert_base + strand_idx) * 36u;
        float3 pos = asfloat(uav_sim.Load3(sim_byte_off));
        uint word7 = uav_sim.Load(sim_byte_off + 28u);
        if (isfinite(pos.x) && isfinite(pos.y) && isfinite(pos.z)) {
            uav_sim.Store2(sim_byte_off + 24u, uint2(0u, word7 & 0xFFFF0000u));
        } else {
            uint rest_addr = (strand_idx << 4u) + rest_byte_off;
            uint3 rp_u = asuint(unpack_rest_pos(buf_rest.Load2(rest_addr), rest_bbox_min, rest_bbox_size));
            uav_sim.Store3(sim_byte_off, rp_u);
            uav_sim.Store3(sim_byte_off + 12u, rp_u);
            uav_sim.Store2(sim_byte_off + 24u, uint2(0u, 0u));
        }
        return;
    }

    // Hoist all dispatch-uniform scalars and matrices into SGPRs above tail-strand exit.
    uint active_verts = WaveReadLaneFirst(min(num_verts, 32u));
    uint max_vert = WaveReadLaneFirst(active_verts - 1u);
    bool enable_bend = WaveReadLaneFirst((asset_hdr.x & 128u) != 0u);
    bool do_bend = WaveReadLaneFirst(enable_bend && (active_verts >= 3u));

    float dt_raw = (ud_dt != 0u)
        ? (float(ud_dt) * asfloat(0x39800801u))
        : WaveReadLaneFirst(f16tof32(buf_inst.Load(inst_off + 60u)));
    float dt = WaveReadLaneFirst(max(asfloat(0x3B360B61u), dt_raw));
    bool  dt_le_1 = WaveReadLaneFirst(dt <= 1.0f);
    float inv_dt = WaveReadLaneFirst(rcp(dt));
    float inv_dt_sq = WaveReadLaneFirst(inv_dt * inv_dt);
    float dt_sq_900 = WaveReadLaneFirst(saturate(900.0f * rcp(inv_dt_sq)));
    float dt_damp_scale = WaveReadLaneFirst(saturate(mad(dt, asfloat(0xC11E6667u), asfloat(0x3F951EB8u))));
    float3 inv_dt_v = float3(inv_dt, inv_dt, inv_dt);

    float4 m_row0 = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 0u)));
    float4 m_row1 = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 16u)));
    float4 m_row2 = WaveReadLaneFirst(asfloat(buf_inst.Load4(inst_off + 32u)));
    float3 m_trans = WaveReadLaneFirst(float3(m_row0.w, m_row1.w, m_row2.w));

    uint damp_a = WaveReadLaneFirst(buf_inst.Load(inst_off + 160u));
    uint2 asset_off52;
    uint bend_off_a = 0u;
    uint4 bend_p1 = uint4(0u, 0u, 0u, 0u);
    uint2 bend_p2 = uint2(0u, 0u);
    float bend_dt_scale = 0.0f;
    float half_bend_dt_scale = 0.0f;
    float min_alpha = 0.0f;
    uint damp_b;

    if (do_bend) {
        asset_off52 = WaveReadLaneFirst(buf_asset.Load2(52u));
        bend_off_a = WaveReadLaneFirst(buf_asset.Load(68u));
        bend_p1 = WaveReadLaneFirst(buf_inst.Load4(inst_off + 172u));
        bend_p2 = WaveReadLaneFirst(buf_inst.Load2(inst_off + 192u));
        damp_b = WaveReadLaneFirst(bend_p2.y);
        float dt120 = 120.0f * dt;
        bend_dt_scale = WaveReadLaneFirst(saturate(dt120 * dt120));
        half_bend_dt_scale = WaveReadLaneFirst(0.5f * bend_dt_scale);
        min_alpha = WaveReadLaneFirst(asfloat(0x3A83126Fu) * saturate(asfloat(0x3B360B61u) * inv_dt));
    } else {
        asset_off52 = WaveReadLaneFirst(uint2(0u, buf_asset.Load(56u)));
        damp_b = WaveReadLaneFirst(buf_inst.Load(inst_off + 196u));
    }

    float damp_0 = WaveReadLaneFirst(dt_damp_scale * (float(damp_a & 0xFFu) * asfloat(0x3B808081u)));
    float damp_1 = WaveReadLaneFirst(dt_damp_scale * (float((damp_b >> 16u) & 0xFFu) * asfloat(0x3B808081u)));
    float one_m_damp_0 = WaveReadLaneFirst(saturate(1.0f - damp_0));
    float one_m_damp_1 = WaveReadLaneFirst(saturate(1.0f - damp_1));
    float vel_damp_0   = WaveReadLaneFirst(inv_dt * damp_0);
    float vel_damp_1   = WaveReadLaneFirst(inv_dt * damp_1);

    float bm_scale_0 = WaveReadLaneFirst(f16tof32(bend_p1.x));
    float bm_bias_0  = WaveReadLaneFirst(f16tof32(bend_p1.x >> 16u));
    float bm_scale_1 = WaveReadLaneFirst(f16tof32(bend_p1.w));
    float bm_bias_1  = WaveReadLaneFirst(f16tof32(bend_p1.w >> 16u));
    float bc_scale_0 = WaveReadLaneFirst(f16tof32(bend_p1.z));
    float bc_bias_0  = WaveReadLaneFirst(f16tof32(bend_p1.z >> 16u));
    float bc_scale_1 = WaveReadLaneFirst(f16tof32(bend_p2.x));
    float bc_bias_1  = WaveReadLaneFirst(f16tof32(bend_p2.x >> 16u));

    uint seg_len_off = asset_off52.y;

    if (strand_idx >= num_strands) {
        return;
    }

    uint strand_vert_base = num_verts * strand_idx;
    uint cache_dw_idx = strand_vert_base >> 1u;
    uint cache_dw_word = buf_asset.Load(seg_len_off + (cache_dw_idx << 2u));
    float rem_len = max(EPS_1E6, f16tof32(cache_dw_word >> ((strand_vert_base & 1u) << 4u)));

    uint sim_base = (sim_vert_base + strand_vert_base) * 36u;
    uint rest_base = (strand_vert_base << 4u) + rest_byte_off;

    // Root vertex 0 (p0 stays in register until i = 1; velocity is always 0).
    float3 p0 = asfloat(uav_sim.Load3(sim_base));
    uint w7_0 = uav_sim.Load(sim_base + 28u);

    if (do_bend) {
        uint4 rest_raw0 = buf_rest.Load4(rest_base);
        float3 r0 = unpack_rest_pos(rest_raw0.xy, rest_bbox_min, rest_bbox_size);
        float seg_len_i = load_seg_len_cached(
            buf_asset, seg_len_off, strand_vert_base + 1u, f16tof32(rest_raw0.w),
            cache_dw_idx, cache_dw_word
        );
        if (isfinite(p0.x) && isfinite(p0.y) && isfinite(p0.z)) {
            uav_sim.Store2(sim_base + 24u, uint2(0u, w7_0 & 0xFFFF0000u));
        } else {
            uav_sim.Store3(sim_base, asuint(r0));
            uav_sim.Store3(sim_base + 12u, asuint(r0));
            uav_sim.Store2(sim_base + 24u, uint2(0u, 0u));
        }

        // Vertex 1 (guaranteed 1 < max_vert since do_bend => active_verts >= 3).
        uint sim1 = sim_base + 36u;
        uint rest1 = rest_base + 16u;
        float3 p1 = asfloat(uav_sim.Load3(sim1));
        float3 prev1 = asfloat(uav_sim.Load3(sim1 + 12u));
        uint2 w78_1 = uav_sim.Load2(sim1 + 28u);
        uint w7_prev = w78_1.x;
        bool alt_1 = ((w78_1.y >> 30u) & 1u) != 0u;
        float3 r_prev = unpack_rest_pos(buf_rest.Load2(rest1), rest_bbox_min, rest_bbox_size);
        float3 vel_bias_1 = compute_vel_bias(prev1, m_row0, m_row1, m_row2, m_trans, inv_dt);
        float one_m_damp_1v = alt_1 ? one_m_damp_1 : one_m_damp_0;
        float vel_damp_1v   = alt_1 ? vel_damp_1   : vel_damp_0;

        // Prefetch vertex 2 position + rest + seg_len.
        uint sim2 = sim_base + 72u;
        uint rest2 = rest_base + 32u;
        float3 p_curr = asfloat(uav_sim.Load3(sim2));
        uint4 rest_raw2 = buf_rest.Load4(rest2);
        float3 r_curr = unpack_rest_pos(rest_raw2.xy, rest_bbox_min, rest_bbox_size);
        float seg_len_next = load_seg_len_cached(
            buf_asset, seg_len_off, strand_vert_base + 2u, f16tof32(rest_raw2.w),
            cache_dw_idx, cache_dw_word
        );

        float rem_ratio = saturate(mad(-seg_len_i, rcp(rem_len), 1.0f));
        rem_len = max(EPS_1E6, rem_len - seg_len_i);
        float3 seg_vec1, p_prev, damp_v1;
        ftl_interior(
            p0, p1, p1 - p0,
            p_curr, seg_len_i, seg_len_next,
            rem_ratio + rem_ratio, one_m_damp_1v, vel_damp_1v, dt_sq_900,
            seg_vec1, p_prev, damp_v1
        );

        float3 vel_prev = mad(p_prev, inv_dt_v, vel_bias_1);
        float3 p_prev2 = p0;
        float3 v_prev = r0 - r_prev;
        seg_len_i = seg_len_next;

        // Interior vertices: i = 2 .. max_vert - 1 (writes i - 1 immediately upon finalizing).
        // Software-pipelined: preload i = 2 outside the loop and issue i + 1 loads before
        // apply_bend_v_to_u + write_vert so VMEM latency hides behind math/stores.
        uint sim_i = sim2;
        uint rest_i = rest2;
        float3 pl_prev = float3(0.0f, 0.0f, 0.0f);
        uint4  pl_rest_raw = uint4(0u, 0u, 0u, 0u);
        uint   pl_wa = 0u;
        uint   pl_wb = 0u;
        uint2  pl_w78 = uint2(0u, 0u);
        float3 pl_pnext = float3(0.0f, 0.0f, 0.0f);
        if (2u < max_vert) {
            uint vert2 = strand_vert_base + 2u;
            pl_prev     = asfloat(uav_sim.Load3(sim_i + 12u));
            pl_rest_raw = buf_rest.Load4(rest_i + 16u);
            pl_wa       = buf_asset.Load((vert2 << 3u) + bend_off_a + 4u);
            pl_wb       = buf_asset.Load((vert2 << 2u) + asset_off52.x);
            pl_w78      = uav_sim.Load2(sim_i + 28u);
            pl_pnext    = asfloat(uav_sim.Load3(sim_i + 36u));
        }
        [loop]
        for (uint i = 2u; i < max_vert; ++i) {
            float3 prev_i = pl_prev;
            uint4  rest_raw_next = pl_rest_raw;
            uint   vert_cur = strand_vert_base + i;
            uint   w_a = pl_wa;
            uint   w_b = pl_wb;

            uint2 w78_i = pl_w78;
            uint  w7_i = w78_i.x;
            bool  alt_i = ((w78_i.y >> 30u) & 1u) != 0u;
            float one_m_damp_i = alt_i ? one_m_damp_1 : one_m_damp_0;
            float vel_damp_i   = alt_i ? vel_damp_1   : vel_damp_0;

            float3 p_next = pl_pnext;
            float rest_scale_next = f16tof32(rest_raw_next.w);
            float seg_len_next_i = load_seg_len_cached(
                buf_asset, seg_len_off, vert_cur + 1u, rest_scale_next,
                cache_dw_idx, cache_dw_word
            );

            float rr = saturate(mad(-seg_len_i, rcp(rem_len), 1.0f));
            rem_len = max(EPS_1E6, rem_len - seg_len_i);
            float3 seg_vec, p_ftl, damp_v;
            ftl_interior(
                p_prev, p_curr, p_curr - p_prev,
                p_next, seg_len_i, seg_len_next_i,
                rr + rr, one_m_damp_i, vel_damp_i, dt_sq_900,
                seg_vec, p_ftl, damp_v
            );

            float k_bend_i = compute_k_bend_words(
                w_a, w_b, w7_i,
                alt_i ? bm_scale_1 : bm_scale_0,
                alt_i ? bm_bias_1  : bm_bias_0,
                alt_i ? bc_scale_1 : bc_scale_0,
                alt_i ? bc_bias_1  : bc_bias_0,
                min_alpha, inv_dt_sq, bend_dt_scale, dt_le_1, half_bend_dt_scale
            );

            if ((i + 1u) < max_vert) {
                uint vert_n = strand_vert_base + (i + 1u);
                pl_prev     = asfloat(uav_sim.Load3(sim_i + 48u));
                pl_rest_raw = buf_rest.Load4(rest_i + 32u);
                pl_wa       = buf_asset.Load((vert_n << 3u) + bend_off_a + 4u);
                pl_wb       = buf_asset.Load((vert_n << 2u) + asset_off52.x);
                pl_w78      = uav_sim.Load2(sim_i + 64u);
                pl_pnext    = asfloat(uav_sim.Load3(sim_i + 72u));
            }

            float3 bend_delta, p_i_new, p_prev_new;
            apply_bend_v_to_u(
                v_prev, p_prev2 - p_prev, r_curr - r_prev, seg_vec,
                k_bend_i, p_ftl, p_prev,
                bend_delta, p_i_new, p_prev_new
            );

            float3 vel_bias_i = compute_vel_bias(prev_i, m_row0, m_row1, m_row2, m_trans, inv_dt);
            float3 vel_i = mad(p_i_new, inv_dt_v, vel_bias_i);
            float3 vel_prev_final = vel_prev + mad(-bend_delta, inv_dt_v, -damp_v);
            write_vert(uav_sim, buf_rest, sim_i - 36u, p_prev_new, vel_prev_final, w7_prev, r_prev, true, rest_i - 16u, rest_bbox_min, rest_bbox_size);

            float3 r_next = unpack_rest_pos(rest_raw_next.xy, rest_bbox_min, rest_bbox_size);

            p_prev2 = p_prev_new;
            p_prev = p_i_new;
            vel_prev = vel_i;
            w7_prev = w7_i;
            v_prev = r_prev - r_curr;
            r_prev = r_curr;
            p_curr = p_next;
            seg_len_i = seg_len_next_i;
            r_curr = r_next;
            sim_i += 36u;
            rest_i += 16u;
        }

        // Peeled tip vertex i = max_vert (d_next == 0 => pull_w == 0).
        {
            float3 prev_tip = asfloat(uav_sim.Load3(sim_i + 12u));
            uint   vert_tip = strand_vert_base + max_vert;
            uint   w_a = buf_asset.Load((vert_tip << 3u) + bend_off_a + 4u);
            uint   w_b = buf_asset.Load((vert_tip << 2u) + asset_off52.x);
            uint2  w78_tip = uav_sim.Load2(sim_i + 28u);
            uint   w7_tip = w78_tip.x;
            bool   alt_tip = ((w78_tip.y >> 30u) & 1u) != 0u;
            float  vel_damp_tip = alt_tip ? vel_damp_1 : vel_damp_0;

            float3 seg_vec, p_ftl, damp_v;
            ftl_tip(p_prev, p_curr, p_curr - p_prev, seg_len_i, vel_damp_tip, seg_vec, p_ftl, damp_v);

            float k_bend_tip = compute_k_bend_words(
                w_a, w_b, w7_tip,
                alt_tip ? bm_scale_1 : bm_scale_0,
                alt_tip ? bm_bias_1  : bm_bias_0,
                alt_tip ? bc_scale_1 : bc_scale_0,
                alt_tip ? bc_bias_1  : bc_bias_0,
                min_alpha, inv_dt_sq, bend_dt_scale, dt_le_1, half_bend_dt_scale
            );

            float3 bend_delta, p_tip_new, p_prev_new;
            apply_bend_v_to_u(
                v_prev, p_prev2 - p_prev, r_curr - r_prev, seg_vec,
                k_bend_tip, p_ftl, p_prev,
                bend_delta, p_tip_new, p_prev_new
            );

            float3 vel_bias_tip = compute_vel_bias(prev_tip, m_row0, m_row1, m_row2, m_trans, inv_dt);
            float3 vel_tip = mad(p_tip_new, inv_dt_v, vel_bias_tip - damp_v);
            float3 vel_prev_final = vel_prev + mad(-bend_delta, inv_dt_v, -damp_v);

            write_vert(uav_sim, buf_rest, sim_i - 36u, p_prev_new, vel_prev_final, w7_prev, r_prev, true, rest_i - 16u, rest_bbox_min, rest_bbox_size);
            write_vert(uav_sim, buf_rest, sim_i, p_tip_new, vel_tip, w7_tip, r_curr, true, rest_i, rest_bbox_min, rest_bbox_size);
        }
    } else {
        // FTL-only path (!enable_bend or active_verts == 2).
        float rest_scale0 = f16tof32(buf_rest.Load(rest_base + 12u));
        float seg_len_i = load_seg_len_cached(
            buf_asset, seg_len_off, strand_vert_base + 1u, rest_scale0,
            cache_dw_idx, cache_dw_word
        );
        write_vert(uav_sim, buf_rest, sim_base, p0, float3(0.0f, 0.0f, 0.0f), w7_0, float3(0.0f, 0.0f, 0.0f), false, rest_base, rest_bbox_min, rest_bbox_size);

        uint sim1 = sim_base + 36u;
        uint rest1 = rest_base + 16u;
        float3 p1 = asfloat(uav_sim.Load3(sim1));
        float3 prev1 = asfloat(uav_sim.Load3(sim1 + 12u));
        uint2 w78_1 = uav_sim.Load2(sim1 + 28u);
        uint w7_1 = w78_1.x;
        bool alt_1 = ((w78_1.y >> 30u) & 1u) != 0u;
        float3 vel_bias_1 = compute_vel_bias(prev1, m_row0, m_row1, m_row2, m_trans, inv_dt);
        float one_m_damp_1v = alt_1 ? one_m_damp_1 : one_m_damp_0;
        float vel_damp_1v   = alt_1 ? vel_damp_1   : vel_damp_0;

        if (max_vert == 1u) {
            float3 seg_vec, p_tip, damp_v;
            ftl_tip(p0, p1, p1 - p0, seg_len_i, vel_damp_1v, seg_vec, p_tip, damp_v);
            float3 vel_tip = mad(p_tip, inv_dt_v, vel_bias_1 - damp_v);
            write_vert(uav_sim, buf_rest, sim1, p_tip, vel_tip, w7_1, float3(0.0f, 0.0f, 0.0f), false, rest1, rest_bbox_min, rest_bbox_size);
        } else {
            uint sim2 = sim_base + 72u;
            uint rest2 = rest_base + 32u;
            float3 p_curr = asfloat(uav_sim.Load3(sim2));
            float rest_scale2 = f16tof32(buf_rest.Load(rest2 + 12u));
            float seg_len_next = load_seg_len_cached(
                buf_asset, seg_len_off, strand_vert_base + 2u, rest_scale2,
                cache_dw_idx, cache_dw_word
            );

            float rem_ratio = saturate(mad(-seg_len_i, rcp(rem_len), 1.0f));
            rem_len = max(EPS_1E6, rem_len - seg_len_i);
            float3 seg_vec1, p_prev, damp_v1;
            ftl_interior(
                p0, p1, p1 - p0,
                p_curr, seg_len_i, seg_len_next,
                rem_ratio + rem_ratio, one_m_damp_1v, vel_damp_1v, dt_sq_900,
                seg_vec1, p_prev, damp_v1
            );

            float3 vel_prev = mad(p_prev, inv_dt_v, vel_bias_1);
            uint w7_prev = w7_1;
            seg_len_i = seg_len_next;

            uint sim_i = sim2;
            uint rest_i = rest2;
            [loop]
            for (uint i = 2u; i < max_vert; ++i) {
                float3 prev_i = asfloat(uav_sim.Load3(sim_i + 12u));
                uint2 w78_i = uav_sim.Load2(sim_i + 28u);
                uint w7_i = w78_i.x;
                bool alt_i = ((w78_i.y >> 30u) & 1u) != 0u;
                float one_m_damp_i = alt_i ? one_m_damp_1 : one_m_damp_0;
                float vel_damp_i   = alt_i ? vel_damp_1   : vel_damp_0;

                float3 p_next = asfloat(uav_sim.Load3(sim_i + 36u));
                float rest_scale_next = f16tof32(buf_rest.Load(rest_i + 28u));
                float seg_len_next_i = load_seg_len_cached(
                    buf_asset, seg_len_off, strand_vert_base + i + 1u, rest_scale_next,
                    cache_dw_idx, cache_dw_word
                );

                float rr = saturate(mad(-seg_len_i, rcp(rem_len), 1.0f));
                rem_len = max(EPS_1E6, rem_len - seg_len_i);
                float3 seg_vec, p_ftl, damp_v;
                ftl_interior(
                    p_prev, p_curr, p_curr - p_prev,
                    p_next, seg_len_i, seg_len_next_i,
                    rr + rr, one_m_damp_i, vel_damp_i, dt_sq_900,
                    seg_vec, p_ftl, damp_v
                );

                float3 vel_bias_i = compute_vel_bias(prev_i, m_row0, m_row1, m_row2, m_trans, inv_dt);
                float3 vel_i = mad(p_ftl, inv_dt_v, vel_bias_i);
                write_vert(uav_sim, buf_rest, sim_i - 36u, p_prev, vel_prev - damp_v, w7_prev, float3(0.0f, 0.0f, 0.0f), false, rest_i - 16u, rest_bbox_min, rest_bbox_size);

                p_prev = p_ftl;
                vel_prev = vel_i;
                w7_prev = w7_i;
                p_curr = p_next;
                seg_len_i = seg_len_next_i;
                sim_i += 36u;
                rest_i += 16u;
            }

            // Peeled tip vertex i = max_vert (d_next == 0 => pull_w == 0).
            {
                float3 prev_tip = asfloat(uav_sim.Load3(sim_i + 12u));
                uint2 w78_tip = uav_sim.Load2(sim_i + 28u);
                uint w7_tip = w78_tip.x;
                bool alt_tip = ((w78_tip.y >> 30u) & 1u) != 0u;
                float vel_damp_tip = alt_tip ? vel_damp_1 : vel_damp_0;

                float3 seg_vec, p_tip, damp_v;
                ftl_tip(p_prev, p_curr, p_curr - p_prev, seg_len_i, vel_damp_tip, seg_vec, p_tip, damp_v);

                float3 vel_bias_tip = compute_vel_bias(prev_tip, m_row0, m_row1, m_row2, m_trans, inv_dt);
                float3 vel_tip = mad(p_tip, inv_dt_v, vel_bias_tip - damp_v);

                write_vert(uav_sim, buf_rest, sim_i - 36u, p_prev, vel_prev - damp_v, w7_prev, float3(0.0f, 0.0f, 0.0f), false, rest_i - 16u, rest_bbox_min, rest_bbox_size);
                write_vert(uav_sim, buf_rest, sim_i, p_tip, vel_tip, w7_tip, float3(0.0f, 0.0f, 0.0f), false, rest_i, rest_bbox_min, rest_bbox_size);
            }
        }
    }
}
