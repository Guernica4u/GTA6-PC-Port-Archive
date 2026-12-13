#include "revictory_abi.hlsli"

// Lossless optimized replacement for 4115dd63f99a09d7.compute (CS_CopyPrevPos):
// 1. Upgrades Wave32 -> [WaveSize(64)] on [numthreads(64,1,1)] (2x fewer waves/scalar chains,
//    2x max threads/SIMD on RDNA4 for DRAM latency hiding).
// 2. Coalesces buf_inst[+240] (dst_base) and buf_inst[+244] (src_base) into one Load2 and
//    overlaps it + buf_verts descriptor fetch with the bindless buf_asset count indirection.
// 3. Factors tid * 36u once (hidden in scalar waits) and computes scalar base * 36u in SALU.

cbuffer UserData : register(b0, space0) {
    uint4 ud[3];
};

[WaveSize(64)]
[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint3 gtid : SV_GroupThreadID) {
    uint table_base = ud[1].x;
    uint inst_off   = ud[2].x * 336u;
    uint tid        = (gid.x << 6u) + gtid.x;
    uint tid_off    = tid * 36u;

    ByteAddressBuffer   buf_inst  = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 672u)];
    RWByteAddressBuffer buf_verts = ResourceDescriptorHeap[rv_table_raw_slot(table_base, 1056u)];

    uint  hdr_slot = buf_inst.Load(inst_off + 288u) & 0x07FFFFFFu;
    uint2 bases    = buf_inst.Load2(inst_off + 240u); // .x = dst_base (+240), .y = src_base (+244)

    ByteAddressBuffer buf_asset = ResourceDescriptorHeap[rv_raw_slot(hdr_slot)];
    uint vert_count = buf_asset.Load(84u) >> 8u;
    if (tid >= vert_count) {
        return;
    }

    uint dst_base = bases.x * 36u;
    uint src_base = bases.y * 36u;

    uint3 pos = buf_verts.Load3(src_base + tid_off);
    buf_verts.Store3(dst_base + tid_off + 12u, pos);
}
