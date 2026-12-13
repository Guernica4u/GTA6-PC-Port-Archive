#include "revictory_abi.hlsli"

// Optimized replacement for e38865315b050ed9.vertex (VS_HairStrandGeometry_shadow):
// 1. Drops false `!dx.precise` chains so fmul+fadd contract into `v_fma_f32` / dual-FMA.
// 2. Hoists all dispatch-uniform UserData, descriptor handles, matrices, camera/sector
//    origin, and width scalars into SGPRs via `WaveReadLaneFirst`.
// 3. Replaces reciprocal divisions (`1 / tip_len`, `1 / width_ud`, `1 / (lod_verts - 1)`)
//    with `rcp()` and simplifies int3/float3 unpacking and tangent normalization.

cbuffer UserData : register(b0, space0) {
    uint4 ud[4];
};

struct VsOut {
    float4 pos : SV_Position;
    float3 tc0 : TEXCOORD0;
    nointerpolation uint tc7 : TEXCOORD7;
};

VsOut main(uint vid : SV_VertexID, uint iid : SV_InstanceID) {
    const float INV_65535 = asfloat(0x37800080u);
    const float EPS_1E4 = asfloat(0x38D1B717u);
    const float EPS_1E6 = asfloat(0x358637BDu);
    const float FLT_EPS = asfloat(0x34000000u);

    uint t_base = WaveReadLaneFirst(ud[2].x);
    uint cam_base = WaveReadLaneFirst(ud[2].y);
    uint lod_flag = WaveReadLaneFirst(ud[2].z);
    float width_ud = WaveReadLaneFirst(asfloat(ud[2].w));
    uint ud3_x = WaveReadLaneFirst(ud[3].x);
    uint inst_off = WaveReadLaneFirst(ud[3].y * 336u);

    ByteAddressBuffer buf_inst = ResourceDescriptorHeap[rv_table_raw_slot(t_base, 2592u)];
    ByteAddressBuffer buf_mat = ResourceDescriptorHeap[rv_table_raw_slot(cam_base, 0u)];
    ByteAddressBuffer buf_pos = ResourceDescriptorHeap[rv_table_raw_slot(t_base, 1824u)];
    Texture2D<float4> tex_prof = ResourceDescriptorHeap[rv_table_slot(t_base, 4032u)];
    ByteAddressBuffer buf_cfg = ResourceDescriptorHeap[rv_table_raw_slot(t_base, 2208u)];
    ByteAddressBuffer buf_cam1 = ResourceDescriptorHeap[rv_table_raw_slot(cam_base, 64u)];
    ByteAddressBuffer buf_cam2 = ResourceDescriptorHeap[rv_table_raw_slot(cam_base, 32u)];

    uint4 inst_80 = WaveReadLaneFirst(buf_inst.Load4(inst_off + 80u));
    uint4 inst_96 = WaveReadLaneFirst(buf_inst.Load4(inst_off + 96u));
    uint3 inst_124 = WaveReadLaneFirst(buf_inst.Load3(inst_off + 124u));
    uint inst_276 = WaveReadLaneFirst(buf_inst.Load(inst_off + 276u));

    uint vps = WaveReadLaneFirst((lod_flag != 0u) ? (inst_80.y >> 24u) : ((inst_80.y >> 16u) & 0xFFu));
    int max_v = max(int(vps) - 1, 0);
    uint last_v = uint(max_v);
    uint strand_base = WaveReadLaneFirst((lod_flag != 0u) ? (inst_124.x + inst_124.y * (lod_flag - 1u)) : inst_96.w);
    uint strand_stride = vps << 4u;

    float3 bbox_min = WaveReadLaneFirst(float3(f16tof32(inst_96.x), f16tof32(inst_96.y), f16tof32(inst_96.z)));
    float3 bbox_step = WaveReadLaneFirst(
        float3(f16tof32(inst_96.x >> 16u), f16tof32(inst_96.y >> 16u), f16tof32(inst_96.z >> 16u)) * INV_65535
    );

    float3 light_dir = WaveReadLaneFirst(asfloat(buf_cam1.Load3(160u)));
    uint4 cam1_208 = WaveReadLaneFirst(buf_cam1.Load4(208u));
    float3 cam_pos = WaveReadLaneFirst(asfloat(buf_cam2.Load3(400u)));
    float4 vp0 = WaveReadLaneFirst(asfloat(buf_cam2.Load4(464u)));
    float4 vp1 = WaveReadLaneFirst(asfloat(buf_cam2.Load4(480u)));
    float4 vp2 = WaveReadLaneFirst(asfloat(buf_cam2.Load4(496u)));
    float4 vp3 = WaveReadLaneFirst(asfloat(buf_cam2.Load4(512u)));

    float3 m0 = WaveReadLaneFirst(asfloat(buf_mat.Load3(0u)));
    float3 m1 = WaveReadLaneFirst(asfloat(buf_mat.Load3(16u)));
    float3 m2 = WaveReadLaneFirst(asfloat(buf_mat.Load3(32u)));
    float3 m3 = WaveReadLaneFirst(asfloat(buf_mat.Load3(48u)));

    float cfg_width = WaveReadLaneFirst(asfloat(buf_cfg.Load(inst_80.z * 176u + 156u)));

    float sec_x = float(int(cam1_208.w << 16u) >> 16);
    float sec_y = float(int(cam1_208.w) >> 16);
    float tx = trunc(cam_pos.x * 0.03125f);
    float ty = trunc(cam_pos.y * 0.03125f);
    float3 origin_cam = WaveReadLaneFirst(float3(
        (asfloat(cam1_208.x) + m3.x) + mad(32.0f, tx, -cam_pos.x) + (-32.0f * (tx - sec_x)),
        (asfloat(cam1_208.y) + m3.y) + mad(32.0f, ty, -cam_pos.y) + (-32.0f * (ty - sec_y)),
        (asfloat(cam1_208.z) + m3.z) - cam_pos.z
    ));

    bool use_tip_inv = (inst_80.x & 1u) == 1u;
    float fallback_inv_len = WaveReadLaneFirst(f16tof32(inst_80.w >> 16u));
    float width_scale = WaveReadLaneFirst(cfg_width * rcp(max(asfloat(0x3C23D70Au), f16tof32(inst_80.w) * width_ud)));
    float dist_factor = WaveReadLaneFirst((f16tof32(ud3_x >> 16u) * asfloat(0x39008081u)) * float(inst_276 >> 24u));
    uint prof_y = inst_124.z & 0xFFFFu;
    uint lod_verts = ud3_x & 0xFFu;

    uint eff_vid = vid;
    if (lod_verts != 0u) {
        float u_vid = float(vid >> 1u);
        float t_lod = (u_vid == 0.0f) ? 0.0f : saturate(u_vid * rcp(float(lod_verts - 1u)));
        float mapped = max(0.0f, mad(t_lod, float(last_v), 0.5f));
        uint clamped = (mapped > 4294967040.0f) ? 0xFFFFFFFFu : uint(mapped);
        eff_vid = (clamped << 1u) | (vid & 1u);
    }

    int v_idx = min(max_v, int(eff_vid >> 1u));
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

    float3 rel_pos = mad(m0, local_p.x, mad(m1, local_p.y, mad(m2, local_p.z, origin_cam)));
    float3 wt = mad(m0, tan_n.x, mad(m1, tan_n.y, m2 * tan_n.z));
    float3 side = cross(light_dir, wt);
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

    float dist_width = clamp(sqrt(dot(rel_pos, rel_pos)) * dist_factor, EPS_1E6, asfloat(0x3D4CCCCDu));
    float base_width = prof_val * width_scale;
    float eff_width = max(base_width, 0.5f * (dist_width + base_width));
    float half_sign = ((eff_vid & 1u) == 1u) ? -0.5f : 0.5f;

    float3 p_final = mad(side, (half_sign * eff_width * side_rsq), rel_pos);
    float4 clip = mad(vp0, p_final.x, mad(vp1, p_final.y, mad(vp2, p_final.z, vp3)));

    VsOut o;
    o.pos = (tip_len > EPS_1E4) ? clip : float4(-4.0f, -4.0f, 0.0f, 1.0f);
    o.tc0 = p_final;
    o.tc7 = iid;
    return o;
}
