#include "revictory_abi.hlsli"

// Optimized replacement for 2809db6c31de483d.compute (0.14 ms/f):
// 1. Coalesces up to 8 per-element WaveActiveSum + global InterlockedAdd + WavePrefixSum
//    round-trips per wave into ONE single WaveActiveSum + ONE InterlockedAdd + ONE WavePrefixSum
//    per wave (8x fewer global atomics and wave reductions).
// 2. Replaces emulated 10-instruction WaveActiveBallot + FirstbitLo leader election with
//    native WaveIsFirstLane().
// 3. Eliminates translated 4096-iteration loop safety counters and redundant handle lookups.

cbuffer UserData : register(b0, space0) {
    uint4 ud[2];
};

[WaveSize(64)]
[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID) {
    uint tid = (gid.x << 6u) + WaveGetLaneIndex();
    uint base = ud[1].y;

    ByteAddressBuffer params = ResourceDescriptorHeap[rv_table_raw_slot(base, 128u)];
    uint2 dims = params.Load2(144u);
    if (tid >= dims.x * dims.y) {
        return;
    }

    uint stride = params.Load(500u);
    Buffer<float4> srv_counts = ResourceDescriptorHeap[rv_table_slot(base, 0u)];
    RWBuffer<float4> uav_chunks = ResourceDescriptorHeap[rv_table_slot(base, 32u)];
    RWByteAddressBuffer uav_counter = ResourceDescriptorHeap[rv_table_raw_slot(base, 64u)];
    RWBuffer<float4> uav_offsets = ResourceDescriptorHeap[rv_table_slot(base, 96u)];

    uint cell_base = (tid * stride) << 15u;
    uint idx_base = tid << 3u;

    uint cnt[8];
    uint prefix[8];
    uint chunks[8];
    uint running = 0u;
    uint total_chunks = 0u;

    [unroll]
    for (uint j = 0u; j < 8u; ++j) {
        uint c = asuint(srv_counts[idx_base + j].x);
        float f_run = asfloat(running);
        uav_offsets[idx_base + j] = float4(f_run, f_run, f_run, f_run);
        cnt[j] = c;
        prefix[j] = running;
        uint n = (c + 31u) >> 5u;
        chunks[j] = n;
        total_chunks += n;
        running += c;
    }

    uint wave_total = WaveActiveSum(total_chunks);
    if (wave_total == 0u) {
        return;
    }

    uint wave_base = 0u;
    if (WaveIsFirstLane()) {
        uav_counter.InterlockedAdd(0u, wave_total, wave_base);
    }
    uint out_idx = WaveReadLaneFirst(wave_base) + WavePrefixSum(total_chunks);

    if (total_chunks == 0u) {
        return;
    }

    [unroll]
    for (uint j = 0u; j < 8u; ++j) {
        uint n = chunks[j];
        if (n != 0u) {
            uint last_tag = cnt[j] << 27u;
            uint base_val = cell_base + prefix[j];
            uint last_k = n - 1u;
            [loop]
            for (uint k = 0u; k < n; ++k) {
                uint packed = ((base_val + (k << 5u)) & 0x07FFFFFFu) | ((k == last_k) ? last_tag : 0u);
                float f_packed = asfloat(packed);
                uav_chunks[out_idx] = float4(f_packed, f_packed, f_packed, f_packed);
                out_idx += 1u;
            }
        }
    }
}
