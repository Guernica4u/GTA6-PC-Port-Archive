#include "revictory_abi.hlsli"

// Optimized replacement for 1df91ec81a678fd0.vertex (VS_HairStrandGeometry VBuffer):
// 1. Drops false `!dx.precise` chains so fmul+fadd contract into `v_fma_f32` / dual-FMA.
// 2. Hoists all dispatch-uniform UserData, descriptor handles, transforms, camera,
//    and width scalars into SGPRs via `WaveReadLaneFirst`.
// 3. Replaces reciprocal divisions (`1 / tip_len`, `1 / width_ud`, `1 / cam0_72`,
//    `1 / dist_width`) with `rcp()`.

cbuffer UserData : register(b0, space0) {
    uint4 ud[4];
};

struct VsOut {
    float4 pos : SV_Position;
    nointerpolation uint tc0 : TEXCOORD0;
    float tc6 : TEXCOORD6;
};

VsOut main(uint vid : SV_VertexID, uint iid : SV_InstanceID) {
    const float INV_65535 = asfloat(0x37800080u);
    const float EPS_1E4 = asfloat(0x38D1B717u);
    const float EPS_1E6 = asfloat(0x358637BDu);
    const float WIDTH_CAP = asfloat(0x3C23D70Au);
    const float FLT_EPS = asfloat(0x34000000u);

    uint t_base = WaveReadLaneFirst(ud[2].x);
    uint cam_base = WaveReadLaneFirst(ud[2].y);
    uint lod_flag = WaveReadLaneFirst(ud[2].z);
    float width_ud = WaveReadLaneFirst(asfloat(ud[2].w));
    uint ud3_x = WaveReadLaneFirst(ud[3].x);
    uint inst_off = WaveReadLaneFirst(ud[3].y * 336u);

    ByteAddressBuffer buf_pos = ResourceDescriptorHeap[rv_table_raw_slot(t_base, 480u)];
    ByteAddressBuffer buf_inst = ResourceDescriptorHeap[rv_table_raw_slot(t_base, 672u)];
    ByteAddressBuffer buf_cam0 = ResourceDescriptorHeap[rv_table_raw_slot(cam_base, 0u)];
    Texture2D<float4> tex_prof = ResourceDescriptorHeap[rv_table_slot(t_base, 928u)];
    ByteAddressBuffer buf_cfg = ResourceDescriptorHeap[rv_table_raw_slot(t_base, 576u)];
    ByteAddressBuffer buf_cam1 = ResourceDescriptorHeap[rv_table_raw_slot(cam_base, 32u)];

    uint4 inst_80 = WaveReadLaneFirst(buf_inst.Load4(inst_off + 80u));
    uint4 inst_96 = WaveReadLaneFirst(buf_inst.Load4(inst_off + 96u));
    uint3 inst_124 = WaveReadLaneFirst(buf_inst.Load3(inst_off + 124u));
    uint inst_140 = WaveReadLaneFirst(buf_inst.Load(inst_off + 140u));
    uint inst_260 = WaveReadLaneFirst(buf_inst.Load(inst_off + 260u));
    uint inst_268 = WaveReadLaneFirst(buf_inst.Load(inst_off + 268u));

    uint vps = WaveReadLaneFirst((lod_flag != 0u) ? (inst_80.y >> 24u) : ((inst_80.y >> 16u) & 0xFFu));
    int max_v = max(int(vps) - 1, 0);
    uint last_v = uint(max_v);
    uint strand_base = WaveReadLaneFirst((lod_flag != 0u) ? (inst_124.x + inst_124.y * (lod_flag - 1u)) : inst_96.w);
    uint strand_stride = vps << 4u;

    int max_iid = int(inst_260 + inst_268) - 1;
    int seg_count = max(1, int(vps) - 1);
    uint prof_y = inst_124.z & 0xFFFFu;

    float3 bbox_min = WaveReadLaneFirst(float3(f16tof32(inst_96.x), f16tof32(inst_96.y), f16tof32(inst_96.z)));
    float3 bbox_step = WaveReadLaneFirst(
        float3(f16tof32(inst_96.x >> 16u), f16tof32(inst_96.y >> 16u), f16tof32(inst_96.z >> 16u)) * INV_65535
    );

    uint cfg_off = WaveReadLaneFirst(inst_80.z * 176u);
    float4 row0 = WaveReadLaneFirst(asfloat(buf_cfg.Load4(cfg_off + 48u)));
    float4 row1 = WaveReadLaneFirst(asfloat(buf_cfg.Load4(cfg_off + 64u)));
    float4 row2 = WaveReadLaneFirst(asfloat(buf_cfg.Load4(cfg_off + 80u)));
    float cfg_width = WaveReadLaneFirst(asfloat(buf_cfg.Load(cfg_off + 156u)));

    float cam0_72 = WaveReadLaneFirst(asfloat(buf_cam0.Load(72u)));
    float3 cam_fwd = WaveReadLaneFirst(asfloat(buf_cam1.Load3(160u)));
    float4 vp0 = WaveReadLaneFirst(asfloat(buf_cam1.Load4(352u)));
    float4 vp1 = WaveReadLaneFirst(asfloat(buf_cam1.Load4(368u)));
    float4 vp2 = WaveReadLaneFirst(asfloat(buf_cam1.Load4(384u)));
    float4 vp3 = WaveReadLaneFirst(asfloat(buf_cam1.Load4(400u)));

    bool use_tip_inv = (inst_80.x & 1u) == 1u;
    float fallback_inv_len = WaveReadLaneFirst(f16tof32(inst_80.w >> 16u));
    float width_scale = WaveReadLaneFirst(cfg_width * rcp(max(WIDTH_CAP, f16tof32(inst_80.w) * width_ud)));
    float dist_factor = WaveReadLaneFirst(f16tof32(ud3_x >> 16u) * 0.00390625f);
    float f_scale = WaveReadLaneFirst(mad(asfloat(0x4034B4B5u) * rcp(cam0_72), float((inst_140 >> 8u) & 0xFFu), 1.0f));

    int v_idx = min(max_v, int(vid >> 1u));
    int v_prev = max(0, v_idx - 1);
    int v_next = min(max_v, v_idx + 1);
    uint strand_off = strand_base + iid * strand_stride;

    uint4 cur_raw = buf_pos.Load4(strand_off + (uint(v_idx) << 4u));
    uint3 prev_raw = buf_pos.Load3(strand_off + (uint(v_prev) << 4u));
    uint3 next_raw = buf_pos.Load3(strand_off + (uint(v_next) << 4u));
    uint root_w3 = buf_pos.Load(strand_off + 12u);
    float tip_len = (last_v != 0u) ? f16tof32(buf_pos.Load(strand_off + 12u + (last_v << 4u))) : 0.0f;

    float3 local_p = mad(float3(cur_raw.xyz & 0xFFFFu), bbox_step, bbox_min);
    float3 tan_local = float3(int3(next_raw & 0xFFFFu) - int3(prev_raw & 0xFFFFu)) * bbox_step;
    float3 tan_n = tan_local * rsqrt(max(FLT_EPS, dot(tan_local, tan_local)));

    float3 rel_pos = float3(
        dot(row0.xyz, local_p) + row0.w,
        dot(row1.xyz, local_p) + row1.w,
        dot(row2.xyz, local_p) + row2.w
    );
    float3 wt = float3(
        dot(row0.xyz, tan_n),
        dot(row1.xyz, tan_n),
        dot(row2.xyz, tan_n)
    );
    float3 side = cross(cam_fwd, wt);
    float side_rsq = rsqrt(max(FLT_EPS, dot(side, side)));

    float tip_clamped = max(EPS_1E4, tip_len);
    float inv_len = use_tip_inv ? rcp(tip_clamped) : fallback_inv_len;
    float t_prof = saturate(inv_len * ((v_idx != 0) ? f16tof32(cur_raw.w) : 0.0f));
    float f_prof = 15.0f * t_prof;
    uint p_idx = min(14u, uint(f_prof));
    uint prof_x0 = ((root_w3 << 4u) & 48u) | p_idx;
    float w0 = tex_prof.Load(int3(int(prof_x0), int(prof_y), 0)).x;
    float w1 = tex_prof.Load(int3(int(prof_x0 + 1u), int(prof_y), 0)).x;
    float prof_val = lerp(w0, w1, saturate(f_prof - float(p_idx)));

    float dist_width = clamp(sqrt(dot(rel_pos, rel_pos)) * dist_factor, EPS_1E6, WIDTH_CAP);
    float base_width = prof_val * width_scale;
    float eff_width = max(base_width, dist_width);
    float half_sign = ((vid & 1u) == 1u) ? -0.5f : 0.5f;

    float3 p_final = mad(side, (half_sign * eff_width * side_rsq), rel_pos);
    float4 clip = mad(vp0, p_final.x, mad(vp1, p_final.y, mad(vp2, p_final.z, vp3)));

    int clamped_iid = max(0, min(max_iid, int(iid)));
    int seg_idx = max(0, min(seg_count - 1, int(vid >> 1u)));

    VsOut o;
    o.pos = (tip_len > EPS_1E4) ? clip : float4(-4.0f, -4.0f, 0.0f, 1.0f);
    o.tc0 = (uint(clamped_iid) << 23u) | (uint(clamped_iid * seg_count + seg_idx) & 0x7FFFFFu);
    o.tc6 = saturate(f_scale * saturate(base_width * rcp(dist_width)));
    return o;
}
