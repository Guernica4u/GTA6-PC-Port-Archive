//! Experimental kernel and byte-exact native tests adapted from ReTerryDavis/ReVIctory#89 (GPL-3.0).
//! The first production path is restricted to fully copied single-level 2D textures.
use std::sync::OnceLock;
use victory_formats::texture::{Dimension, Layout};
#[cfg(test)]
use victory_formats::texture::Swizzle;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::core::{Interface, s};
use crate::host::transition;
#[cfg(test)]
const FOOTPRINT_ALIGN: u64 = 512;

const MICRO: [[&[u8; 16]; 5]; 3] = [
    [
        b"x0x1x2x3y0y1y2y3",
        b"--x0x1x2y0y1y2x3",
        b"----x0x1y0y1y2x2",
        b"------x0y0y1x1x2",
        b"--------y0y1x0x1",
    ],
    [
        b"x0x1x2y1y0y2x3y3",
        b"--x0x1x2y0y1y2x3",
        b"----x0x1y0y1x2y2",
        b"------x0y0x1x2y1",
        b"--------x0y0x1y1",
    ],
    [
        b"x0x1z0y0z1y1x2z2",
        b"--x0z0y0z1y1x1z2",
        b"----x0y0z0y1x1z1",
        b"------x0z0y0x1z1",
        b"--------z0y0x0z1",
    ],
];

/// Packs the per-axis coordinate-bit-to-byte-offset bit indices (4 bits per
/// coordinate bit, up to 8 X bits, 8 Y bits, 5 Z bits) for `(kind, element_log2, block_log2)`.
fn pack_pattern_bits(kind: usize, element_log2: u32, block_log2: u32) -> [u32; 3] {
    let mut axes: [Vec<u32>; 3] = Default::default();
    let micro = MICRO[kind][element_log2 as usize];
    for bit in 0..8u32 {
        let (axis, index) = (micro[2 * bit as usize], micro[2 * bit as usize + 1]);
        let axis = match axis {
            b'x' => 0,
            b'y' => 1,
            b'z' => 2,
            _ => continue,
        };
        let index = usize::from(index - b'0');
        let to = &mut axes[axis];
        if to.len() <= index {
            to.resize(index + 1, 0);
        }
        to[index] = bit;
    }
    let order: &[usize] = if kind == 2 { &[1, 0, 2] } else { &[1, 0] };
    for (bit, &axis) in (8..block_log2).zip(order.iter().cycle()) {
        axes[axis].push(bit);
    }
    let pack = |bits: &[u32]| -> u32 {
        debug_assert!(bits.len() <= 8);
        let mut out = 0u32;
        for (i, &b) in bits.iter().enumerate() {
            debug_assert!(b < 16);
            out |= (b & 0xF) << (i * 4);
        }
        out
    };
    [pack(&axes[0]), pack(&axes[1]), pack(&axes[2])]
}

/// Returns the cached packed bit-scatter tables `[x_bits, y_bits, z_bits]`
/// for `(kind, element_log2, block_log2)`.
fn cached_pattern_bits(kind: usize, element_log2: u32, block_log2: u32) -> [u32; 3] {
    static TABLES: OnceLock<[[[[u32; 3]; 5]; 3]; 3]> = OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let mut t = [[[[0u32; 3]; 5]; 3]; 3];
        for (k, by_block) in t.iter_mut().enumerate() {
            for (bi, by_elem) in by_block.iter_mut().enumerate() {
                let b_log2 = 8 + (bi as u32) * 4;
                for (el, slot) in by_elem.iter_mut().enumerate() {
                    *slot = pack_pattern_bits(k, el as u32, b_log2);
                }
            }
        }
        t
    });
    let block_index = ((block_log2 - 8) / 4) as usize;
    tables[kind][block_index][element_log2 as usize]
}

/// Universal `cs_5_1` bit-scatter detile kernel covering all `MICRO[0..2]` x
/// `{1,2,4,8,16}B` x `{256B,4K,64K}` swizzle modes, mip tails, odd/NPOT extents,
/// 2D arrays, 3D thick slabs, and optional zero-fill for unheld mips.
///
/// Strictly ZERO `groupshared` and ZERO `GroupMemoryBarrierWithGroupSync()` so
/// FXC `cs_5_1` compiles deterministically across WARP and RX 6800.
const DETILE_CS_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=16, b0), SRV(t0), UAV(u0)"

cbuffer Params : register(b0) {
    uint mip_width;
    uint mip_height;
    uint mip_depth;
    uint dst_base;
    uint dst_row_pitch;
    uint dst_depth_pitch;
    uint src_mip_offset;
    uint src_slice_size;
    uint first_slice;
    uint blocks_per_row;
    uint tail_xy;
    uint x_bits;
    uint y_bits;
    uint z_bits;
    uint shifts;
    uint x_units;
};

ByteAddressBuffer src_tiled : register(t0);
RWByteAddressBuffer dst_linear : register(u0);

uint scatter8(uint coord, uint bits) {
    uint off = 0u;
    off |= ((coord >> 0u) & 1u) << ((bits >>  0u) & 0xFu);
    off |= ((coord >> 1u) & 1u) << ((bits >>  4u) & 0xFu);
    off |= ((coord >> 2u) & 1u) << ((bits >>  8u) & 0xFu);
    off |= ((coord >> 3u) & 1u) << ((bits >> 12u) & 0xFu);
    off |= ((coord >> 4u) & 1u) << ((bits >> 16u) & 0xFu);
    off |= ((coord >> 5u) & 1u) << ((bits >> 20u) & 0xFu);
    off |= ((coord >> 6u) & 1u) << ((bits >> 24u) & 0xFu);
    off |= ((coord >> 7u) & 1u) << ((bits >> 28u) & 0xFu);
    return off;
}

uint scatter5(uint coord, uint bits) {
    uint off = 0u;
    off |= ((coord >> 0u) & 1u) << ((bits >>  0u) & 0xFu);
    off |= ((coord >> 1u) & 1u) << ((bits >>  4u) & 0xFu);
    off |= ((coord >> 2u) & 1u) << ((bits >>  8u) & 0xFu);
    off |= ((coord >> 3u) & 1u) << ((bits >> 12u) & 0xFu);
    off |= ((coord >> 4u) & 1u) << ((bits >> 16u) & 0xFu);
    return off;
}

uint load_byte(uint byte_off) {
    uint w = src_tiled.Load(byte_off & ~3u);
    return (w >> ((byte_off & 3u) * 8u)) & 0xFFu;
}

uint load_u16(uint byte_off) {
    uint w = src_tiled.Load(byte_off & ~3u);
    return (w >> ((byte_off & 3u) * 8u)) & 0xFFFFu;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint xu = id.x;
    uint y = id.y;
    uint z = id.z;
    if (xu >= x_units || y >= mip_height || z >= mip_depth) {
        return;
    }

    uint elem_log2 = (shifts >> 17u) & 0x7u;
    uint zero_fill = (shifts >> 20u) & 1u;

    uint dst_row = dst_base + z * dst_depth_pitch + y * dst_row_pitch;

    if (zero_fill != 0u) {
        if (elem_log2 == 4u) {
            dst_linear.Store4(dst_row + (xu << 4u), uint4(0u, 0u, 0u, 0u));
        } else if (elem_log2 == 3u) {
            dst_linear.Store2(dst_row + (xu << 3u), uint2(0u, 0u));
        } else {
            dst_linear.Store(dst_row + (xu << 2u), 0u);
        }
        return;
    }

    uint bw_log2 = shifts & 0xFu;
    uint bh_log2 = (shifts >> 4u) & 0xFu;
    uint bd_log2 = (shifts >> 8u) & 0xFu;
    uint block_log2 = (shifts >> 12u) & 0x1Fu;

    uint bw_mask = (1u << bw_log2) - 1u;
    uint bh_mask = (1u << bh_log2) - 1u;
    uint bd_mask = (1u << bd_log2) - 1u;

    uint tail_x = tail_xy & 0xFFFFu;
    uint tail_y = tail_xy >> 16u;

    uint z_global = first_slice + z;
    uint s = z_global >> bd_log2;
    uint z_in = z_global & bd_mask;

    uint ty = y + tail_y;
    uint row_block = (ty >> bh_log2) * blocks_per_row;
    uint row_base = s * src_slice_size
                  + src_mip_offset
                  + (row_block << block_log2)
                  + (scatter8(ty & bh_mask, y_bits) | scatter5(z_in, z_bits));

    if (elem_log2 == 4u) {
        uint tx = xu + tail_x;
        uint src_off = row_base + ((tx >> bw_log2) << block_log2) + scatter8(tx & bw_mask, x_bits);
        dst_linear.Store4(dst_row + (xu << 4u), src_tiled.Load4(src_off));
    } else if (elem_log2 == 3u) {
        uint tx = xu + tail_x;
        uint src_off = row_base + ((tx >> bw_log2) << block_log2) + scatter8(tx & bw_mask, x_bits);
        dst_linear.Store2(dst_row + (xu << 3u), src_tiled.Load2(src_off));
    } else if (elem_log2 == 2u) {
        uint tx = xu + tail_x;
        uint src_off = row_base + ((tx >> bw_log2) << block_log2) + scatter8(tx & bw_mask, x_bits);
        dst_linear.Store(dst_row + (xu << 2u), src_tiled.Load(src_off));
    } else if (elem_log2 == 1u) {
        uint x0 = xu << 1u;
        uint tx0 = x0 + tail_x;
        uint off0 = row_base + ((tx0 >> bw_log2) << block_log2) + scatter8(tx0 & bw_mask, x_bits);
        uint v = load_u16(off0);
        uint x1 = x0 + 1u;
        if (x1 < mip_width) {
            uint tx1 = x1 + tail_x;
            uint off1 = row_base + ((tx1 >> bw_log2) << block_log2) + scatter8(tx1 & bw_mask, x_bits);
            v |= load_u16(off1) << 16u;
        }
        dst_linear.Store(dst_row + (xu << 2u), v);
    } else {
        uint x0 = xu << 2u;
        uint v = 0u;
        [unroll]
        for (uint k = 0u; k < 4u; ++k) {
            uint xk = x0 + k;
            if (xk < mip_width) {
                uint txk = xk + tail_x;
                uint offk = row_base + ((txk >> bw_log2) << block_log2) + scatter8(txk & bw_mask, x_bits);
                v |= load_byte(offk) << (k * 8u);
            }
        }
        dst_linear.Store(dst_row + (xu << 2u), v);
    }
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct DispatchConsts {
    mip_width: u32,
    mip_height: u32,
    mip_depth: u32,
    dst_base: u32,
    dst_row_pitch: u32,
    dst_depth_pitch: u32,
    src_mip_offset: u32,
    src_slice_size: u32,
    first_slice: u32,
    blocks_per_row: u32,
    tail_xy: u32,
    x_bits: u32,
    y_bits: u32,
    z_bits: u32,
    shifts: u32,
    x_units: u32,
}

impl DispatchConsts {
    fn from_layout(
        layout: &Layout,
        mip: u32,
        slice: u32,
        dst_base: u32,
        dst_row_pitch: u32,
        dst_depth_pitch: u32,
        zero_fill: bool,
    ) -> Option<Self> {
        let m = layout.mips.get(mip as usize)?;
        let block_log2 = layout.desc.swizzle.block_log2()?;
        if !matches!(block_log2, 8 | 12 | 16) || !layout.addressable() {
            return None;
        }
        let elem_log2 = layout.desc.element_bytes.trailing_zeros();
        let kind = if layout.thick {
            2
        } else {
            usize::from(matches!(layout.desc.swizzle.0, 2 | 6 | 10))
        };
        let [x_bits, y_bits, z_bits] = cached_pattern_bits(kind, elem_log2, block_log2);
        let [bw, bh, bd] = layout.block;
        let bw_log2 = bw.trailing_zeros();
        let bh_log2 = bh.trailing_zeros();
        let bd_log2 = bd.trailing_zeros();
        let (tail_x, tail_y) = m.tail.map_or((0u32, 0u32), |t| (t.x, t.y));
        let x_units = match elem_log2 {
            0 => m.width.div_ceil(4),
            1 => m.width.div_ceil(2),
            _ => m.width,
        };
        let shifts = (bw_log2 & 0xF)
            | ((bh_log2 & 0xF) << 4)
            | ((bd_log2 & 0xF) << 8)
            | ((block_log2 & 0x1F) << 12)
            | ((elem_log2 & 0x7) << 17)
            | (u32::from(zero_fill) << 20);
        Some(Self {
            mip_width: m.width,
            mip_height: m.height,
            mip_depth: m.depth,
            dst_base,
            dst_row_pitch,
            dst_depth_pitch,
            src_mip_offset: u32::try_from(m.offset).ok()?,
            src_slice_size: u32::try_from(layout.slice_size).ok()?,
            first_slice: slice,
            blocks_per_row: m.pitch >> bw_log2,
            tail_xy: (tail_x & 0xFFFF) | ((tail_y & 0xFFFF) << 16),
            x_bits,
            y_bits,
            z_bits,
            shifts,
            x_units,
        })
    }

    #[inline]
    fn groups(&self) -> (u32, u32, u32) {
        (self.x_units.div_ceil(8), self.mip_height.div_ceil(8), self.mip_depth)
    }
}

struct DetilerPipeline {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

impl DetilerPipeline {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let bytes = crate::host::compile(DETILE_CS_HLSL, s!("main"), s!("cs_5_1"))?;
        // SAFETY: `bytes` is valid FXC `cs_5_1` DXBC with embedded `[RootSignature(RS)]`.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &bytes)?;
            let pso: ID3D12PipelineState =
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: bytes.as_ptr().cast(),
                        BytecodeLength: bytes.len(),
                    },
                    ..Default::default()
                })?;
            Ok(Self { root, pso })
        }
    }
}

#[cfg(test)]
unsafe fn emit_buffer_barrier(
    l7: &ID3D12GraphicsCommandList7,
    buffer: &ID3D12Resource,
    sync_before: D3D12_BARRIER_SYNC,
    sync_after: D3D12_BARRIER_SYNC,
    access_before: D3D12_BARRIER_ACCESS,
    access_after: D3D12_BARRIER_ACCESS,
) {
    let barrier = [D3D12_BUFFER_BARRIER {
        SyncBefore: sync_before,
        SyncAfter: sync_after,
        AccessBefore: access_before,
        AccessAfter: access_after,
        // SAFETY: borrowed pointer never released by the barrier struct.
        pResource: unsafe { std::mem::transmute_copy(buffer) },
        Offset: 0,
        Size: u64::MAX,
    }];
    let group = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_BUFFER,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 {
            pBufferBarriers: barrier.as_ptr(),
        },
    }];
    // SAFETY: caller upholds open list and live buffer.
    unsafe { l7.Barrier(&group) };
}

/// The immutable tiled snapshot and a distinct linear UAV for this refresh.
/// Both are kept by the submitting HostList until its last execution.
pub(crate) struct Prepared {
    source: ID3D12Resource,
    linear: ID3D12Resource,
    constants: DispatchConsts,
    pipeline: &'static DetilerPipeline,
}

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPU_DETILE").is_some_and(|v| v == "1"))
}

fn plan(layout: &Layout, tiled_len: usize, fp: D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32) -> Option<(DispatchConsts, u64)> {
    let d = layout.desc;
    let m = layout.mips.first()?;
    // First production stage: no array, tail, XOR, MSAA, depth or partial mip.
    // The full layout must be available; the CPU path owns every other case.
    if d.dimension != Dimension::Tex2d || d.depth != 1 || d.mips != 1 || layout.slices != 1
        || d.samples != 1 || layout.thick || layout.pipe_bank_xor != 0
        || !matches!(d.swizzle.0, 1 | 2 | 5 | 6 | 9 | 10)
        || !matches!(d.element_bytes, 1 | 2 | 4 | 8 | 16)
        || m.tail.is_some() || m.depth != 1 || rows != m.height
        || fp.Footprint.Depth != 1 || fp.Offset != 0
        || layout.size < (512 << 10) || layout.size > (64 << 20)
        || layout.size > tiled_len as u64
    { return None; }
    let pitch = fp.Footprint.RowPitch;
    let row_bytes = m.width.checked_mul(d.element_bytes)?.checked_add(3)? & !3;
    if pitch < row_bytes || !pitch.is_multiple_of(256) { return None; }
    let bytes = u64::from(pitch).checked_mul(u64::from(rows))?;
    if bytes == 0 || bytes > (64 << 20) { return None; }
    let c = DispatchConsts::from_layout(layout, 0, 0, 0, pitch, u32::try_from(bytes).ok()?, false)?;
    let (x,y,z) = c.groups();
    if x == 0 || y == 0 || z != 1 || x > 65535 || y > 65535 { return None; }
    Some((c, bytes))
}

impl Prepared {
    pub(crate) fn prepare(layout: &Layout, tiled: &[u8], fp: D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32) -> Option<Self> {
        if !enabled() { return None; }
        let (constants, bytes) = plan(layout, tiled.len(), fp, rows)?;
        let host = crate::host::host()?;
        static PIPELINE: OnceLock<Option<DetilerPipeline>> = OnceLock::new();
        let pipeline = PIPELINE.get_or_init(|| DetilerPipeline::new(&host.device).ok()).as_ref()?;
        let (source, ptr) = host.upload_buffer(layout.size)?;
        let linear = host.uav_buffer(bytes)?;
        // SAFETY: immutable source copy, checked length, private upload allocation.
        unsafe { std::ptr::copy_nonoverlapping(tiled.as_ptr(), ptr, layout.size as usize) };
        Some(Self { source, linear, constants, pipeline })
    }

    pub(crate) fn keep(&self, list: &crate::host::HostList) {
        list.keep(&self.source);
        list.keep(&self.linear);
    }

    /// The prelude owns this compute state. Return the linear buffer in
    /// COPY_SOURCE; the caller copies the texture and restores COMMON.
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList) -> &ID3D12Resource {
        let c = &self.constants;
        let (x,y,z) = c.groups();
        // SAFETY: prelude is open, snapshot and UAV retained through its flight.
        unsafe {
            list.ResourceBarrier(&[transition(&self.linear, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            list.SetComputeRootSignature(&self.pipeline.root);
            list.SetPipelineState(&self.pipeline.pso);
            list.SetComputeRoot32BitConstants(0, 16, std::ptr::from_ref(c).cast(), 0);
            list.SetComputeRootShaderResourceView(1, self.source.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(2, self.linear.GetGPUVirtualAddress());
            list.Dispatch(x,y,z);
            list.ResourceBarrier(&[transition(&self.linear, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        }
        &self.linear
    }

    pub(crate) fn finish(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: matching record and copy, before any future reuse.
        unsafe { list.ResourceBarrier(&[transition(&self.linear, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_formats::texture::{Desc, Dimension};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_BC7_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R16_UINT,
    };
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    struct TestGpu {
        name: String,
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        submitted: u64,
        event: HANDLE,
        pipeline: DetilerPipeline,
        enhanced: bool,

    }

    impl TestGpu {
        fn open(software: bool) -> Option<Self> {

            // SAFETY: standard DXGI + D3D12 test harness setup.
            unsafe {
                let factory: IDXGIFactory4 =
                    CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
                let adapter: IDXGIAdapter = if software {
                    factory.EnumWarpAdapter().ok()?
                } else {
                    factory.EnumAdapters(0).ok()?
                };
                let desc = adapter.cast::<IDXGIAdapter1>().ok()?.GetDesc1().ok()?;
                let is_sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
                if software != is_sw {
                    return None;
                }
                let name_end = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..name_end]);

                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
                let device = device?;
                let mut opts12 = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
                let enhanced = device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS12,
                        (&raw mut opts12).cast(),
                        size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
                    )
                    .is_ok()
                    && opts12.EnhancedBarriersSupported.as_bool();
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .ok()?;
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                    .ok()?;
                list.Close().ok()?;
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
                let event = CreateEventW(None, false, false, None).ok()?;
                let pipeline = DetilerPipeline::new(&device)
                    .expect("gpudetile cs_5_1 shader must compile cleanly");
                Some(Self {
                    name,
                    device,
                    queue,
                    allocator,
                    list,
                    fence,
                    submitted: 0,
                    event,
                    pipeline,
                    enhanced,

                })
            }
        }

        fn make_buffer(
            &self,
            heap_type: D3D12_HEAP_TYPE,
            size: u64,
            flags: D3D12_RESOURCE_FLAGS,
            state: D3D12_RESOURCE_STATES,
        ) -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: heap_type,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: size.max(256),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
            };
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: valid test buffer creation.
            unsafe {
                self.device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut res)
                    .expect("test buffer creation failed");
            }
            res.expect("test buffer missing")
        }

        fn run_and_wait(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) {
            // SAFETY: allocator/list are idle between synchronous test runs.
            unsafe {
                self.allocator.Reset().expect("allocator reset");
                self.list.Reset(&self.allocator, None).expect("list reset");
                record(&self.list);
                self.list.Close().expect("list close");
                let cmd: ID3D12CommandList = self.list.cast().expect("cast list");
                self.queue.ExecuteCommandLists(&[Some(cmd)]);
                self.submitted += 1;
                self.queue.Signal(&self.fence, self.submitted).expect("signal");
                self.fence
                    .SetEventOnCompletion(self.submitted, self.event)
                    .expect("event");
                WaitForSingleObject(self.event, INFINITE);
                self.device
                    .GetDeviceRemovedReason()
                    .expect("device must not be removed after gpudetile execution");
            }
        }

        /// Runs `gpudetile` on mips `[first_mip..layout.desc.mips)` of `layout`
        /// (using only `layout.bytes_from(first_mip)` raw tiled bytes, optional
        /// non-zero `src_base`, and `held` mask) and asserts 0 differing bytes
        /// vs CPU `Layout::detile`.
        fn verify_layout_from(
            &mut self,
            layout: &Layout,
            first_mip: u32,
            src_base: u64,
            held: u32,
            label: &str,
        ) {
            let tiled_len = layout.bytes_from(first_mip) as usize;
            let mut tiled = vec![0u8; tiled_len];
            // Deterministic non-repeating pattern so every wrong bit scatter is caught.
            let mut state = 0x9E37_79B9_7F4A_7C15u64
                ^ (u64::from(layout.desc.swizzle.0) << 40)
                ^ (u64::from(layout.desc.element_bytes) << 32)
                ^ (u64::from(layout.desc.width) << 16)
                ^ u64::from(layout.desc.height)
                ^ (u64::from(layout.desc.depth) << 48);
            for chunk in tiled.chunks_mut(8) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let bytes = state.to_le_bytes();
                chunk.copy_from_slice(&bytes[..chunk.len()]);
            }

            let elem_bytes = layout.desc.element_bytes as usize;
            let num_slices = if layout.desc.dimension == Dimension::Tex3d {
                1u32
            } else {
                layout.slices
            };

            struct SubPlan {
                mip: u32,
                slice: u32,
                dst_off: u64,
                row_pitch: usize,
                depth_pitch: usize,
                len: usize,
                zero_fill: bool,
                consts: DispatchConsts,
            }

            let mut plans = Vec::new();
            let mut cursor = 0u64;
            for slice in 0..num_slices {
                for mip in first_mip..layout.desc.mips {
                    let m = &layout.mips[mip as usize];
                    let row_bytes = m.width as usize * elem_bytes;
                    let row_pitch = row_bytes.next_multiple_of(256);
                    let depth_pitch = row_pitch * m.height as usize;
                    let len = depth_pitch * m.depth as usize;
                    let dst_off = cursor;
                    cursor = (cursor + len as u64).next_multiple_of(FOOTPRINT_ALIGN);
                    let zero_fill = held != u32::MAX && mip < 32 && (held & (1u32 << mip)) == 0;
                    let consts = DispatchConsts::from_layout(
                        layout,
                        mip,
                        slice,
                        dst_off as u32,
                        row_pitch as u32,
                        depth_pitch as u32,
                        zero_fill,
                    )
                    .expect("DispatchConsts must build for every addressable tiled layout");
                    plans.push(SubPlan {
                        mip,
                        slice,
                        dst_off,
                        row_pitch,
                        depth_pitch,
                        len,
                        zero_fill,
                        consts,
                    });
                }
            }
            let total_linear = cursor.max(FOOTPRINT_ALIGN);

            let upload = self.make_buffer(
                D3D12_HEAP_TYPE_UPLOAD,
                src_base + (tiled_len as u64).next_multiple_of(4),
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            // SAFETY: newly allocated upload buffer.
            // SAFETY: the upload buffer is live and unmapped until it is mapped here.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut ptr)).expect("map upload");
                std::ptr::write_bytes(ptr.cast::<u8>(), 0xCC, src_base as usize);
                std::ptr::copy_nonoverlapping(
                    tiled.as_ptr(),
                    ptr.cast::<u8>().add(src_base as usize),
                    tiled_len,
                );
                upload.Unmap(0, None);
            }

            let scratch = self.make_buffer(
                D3D12_HEAP_TYPE_DEFAULT,
                total_linear,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COMMON,
            );
            let readback = self.make_buffer(
                D3D12_HEAP_TYPE_READBACK,
                total_linear,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );

            // SAFETY: live GPU resources.
            let src_va = unsafe { upload.GetGPUVirtualAddress() } + src_base;
            // SAFETY: the scratch ring is a live GPU resource of the test harness.
            let dst_va = unsafe { scratch.GetGPUVirtualAddress() };
            let enhanced = self.enhanced;
            let root = self.pipeline.root.clone();
            let pso = self.pipeline.pso.clone();

            // SAFETY: the closure records onto the harness list, which `run_and_wait` resets and waits for.
            self.run_and_wait(|list| unsafe {
                let list7 = enhanced
                    .then(|| list.cast::<ID3D12GraphicsCommandList7>().ok())
                    .flatten();
                if let Some(l7) = list7.as_ref() {
                    emit_buffer_barrier(
                        l7,
                        &scratch,
                        D3D12_BARRIER_SYNC_COPY,
                        D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                        D3D12_BARRIER_ACCESS_COPY_SOURCE,
                        D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                    );
                } else {
                    list.ResourceBarrier(&[transition(
                        &scratch,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    )]);
                }

                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pso);
                list.SetComputeRootShaderResourceView(1, src_va);
                list.SetComputeRootUnorderedAccessView(2, dst_va);

                for p in &plans {
                    let (gx, gy, gz) = p.consts.groups();
                    list.SetComputeRoot32BitConstants(
                        0,
                        16,
                        std::ptr::from_ref(&p.consts).cast(),
                        0,
                    );
                    list.Dispatch(gx, gy, gz);
                }

                if let Some(l7) = list7.as_ref() {
                    emit_buffer_barrier(
                        l7,
                        &scratch,
                        D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                        D3D12_BARRIER_SYNC_COPY,
                        D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                        D3D12_BARRIER_ACCESS_COPY_SOURCE,
                    );
                } else {
                    list.ResourceBarrier(&[transition(
                        &scratch,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    )]);
                }
                list.CopyBufferRegion(&readback, 0, &scratch, 0, total_linear);
            });

            // Map GPU output and diff every single byte against `Layout::detile`.
            // SAFETY: the read back has completed; its mapping spans the copy.
            let gpu_bytes = unsafe {
                let mut ptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut ptr)).expect("map readback");
                let out =
                    std::slice::from_raw_parts(ptr.cast::<u8>().cast_const(), total_linear as usize)
                        .to_vec();
                readback.Unmap(0, None);
                out
            };

            for p in &plans {
                let m = &layout.mips[p.mip as usize];
                let row_bytes = m.width as usize * elem_bytes;
                let mut cpu = vec![0u8; p.len];
                if !p.zero_fill {
                    layout
                        .detile(&tiled, p.mip, p.slice, &mut cpu, p.row_pitch, p.depth_pitch)
                        .expect("CPU Layout::detile must succeed");
                }
                let gpu = &gpu_bytes[p.dst_off as usize..p.dst_off as usize + p.len];
                for z in 0..m.depth as usize {
                    for y in 0..m.height as usize {
                        let off = z * p.depth_pitch + y * p.row_pitch;
                        let gpu_row = &gpu[off..off + row_bytes];
                        let cpu_row = &cpu[off..off + row_bytes];
                        if gpu_row != cpu_row {
                            let bx = gpu_row
                                .iter()
                                .zip(cpu_row)
                                .position(|(a, b)| a != b)
                                .unwrap_or(0);
                            panic!(
                                "[{}] BYTE MISMATCH ({label}): swizzle={:?} elem={}B dim={:?} {}x{}x{} mip={} slice={} (tail={:?}) at z={z} y={y} byte_x={bx}: gpu={:#04x} cpu={:#04x}",
                                self.name,
                                layout.desc.swizzle,
                                elem_bytes,
                                layout.desc.dimension,
                                layout.desc.width,
                                layout.desc.height,
                                layout.desc.depth,
                                p.mip,
                                p.slice,
                                m.tail,
                                gpu_row[bx],
                                cpu_row[bx],
                            );
                        }
                    }
                }
            }
        }

        fn verify_layout(&mut self, layout: &Layout, src_base: u64, held: u32, label: &str) {
            self.verify_layout_from(layout, 0, src_base, held, label);
        }

        /// End-to-end `CopyTextureRegion` verification: tiled upload -> `cs_5_1`
        /// detile -> Enhanced Buffer Barrier -> `CopyTextureRegion` into a real
        /// `TEXTURE2D` -> `CopyTextureRegion` readback -> byte-exact diff vs CPU.
        fn verify_copy_texture_region_end_to_end(&mut self) {
            let cases: &[(DXGI_FORMAT, u32, u32, u32, u32, u32, Swizzle)] = &[
                (DXGI_FORMAT_BC7_UNORM, 16, 4, 136, 80, 7, Swizzle::SW_64KB_S),
                (DXGI_FORMAT_R8G8B8A8_UNORM, 4, 1, 137, 89, 8, Swizzle::SW_64KB_D),
                (DXGI_FORMAT_R16_UINT, 2, 1, 75, 51, 7, Swizzle::SW_4KB_S),
                (DXGI_FORMAT_R8_UNORM, 1, 1, 67, 43, 7, Swizzle::SW_256B_D),
            ];
            for &(format, elem_bytes, block, width, height, mips, swizzle) in cases {
                let layout = Layout::new(&Desc {
                    dimension: Dimension::Tex2d,
                    width,
                    height,
                    depth: 1,
                    mips,
                    element_bytes: elem_bytes,
                    block,
                    samples: 1,
                    swizzle,
                })
                .expect("valid layout");

                let tex_desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Alignment: 0,
                    Width: u64::from(width),
                    Height: height,
                    DepthOrArraySize: 1,
                    MipLevels: mips as u16,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                };
                let mut tex: Option<ID3D12Resource> = None;
                let default_heap = D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                };
                let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); mips as usize];
                let mut rows = vec![0u32; mips as usize];
                let mut total = 0u64;
                // SAFETY: valid test texture + footprint query.
                unsafe {
                    self.device
                        .CreateCommittedResource(
                            &default_heap,
                            D3D12_HEAP_FLAG_NONE,
                            &tex_desc,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                            &mut tex,
                        )
                        .expect("create test texture");
                    self.device.GetCopyableFootprints(
                        &tex_desc,
                        0,
                        mips,
                        0,
                        Some(footprints.as_mut_ptr()),
                        Some(rows.as_mut_ptr()),
                        None,
                        Some(&mut total),
                    );
                }
                let tex = tex.expect("texture missing");
                let total_aligned = total.next_multiple_of(FOOTPRINT_ALIGN);

                let tiled_len = layout.size as usize;
                let mut tiled = vec![0u8; tiled_len];
                for (i, b) in tiled.iter_mut().enumerate() {
                    *b = ((i.wrapping_mul(131) ^ (i >> 7) ^ (swizzle.0 as usize * 17)) & 0xFF) as u8;
                }
                let upload = self.make_buffer(
                    D3D12_HEAP_TYPE_UPLOAD,
                    tiled_len as u64,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                );
                // SAFETY: the upload buffer is live and unmapped until it is mapped here.
                unsafe {
                    let mut ptr = std::ptr::null_mut();
                    upload.Map(0, None, Some(&mut ptr)).expect("map upload");
                    std::ptr::copy_nonoverlapping(tiled.as_ptr(), ptr.cast::<u8>(), tiled_len);
                    upload.Unmap(0, None);
                }

                // Use a non-zero 512B-aligned ring offset to verify footprint base offsetting.
                let ring_offset = 1024u64;
                let scratch = self.make_buffer(
                    D3D12_HEAP_TYPE_DEFAULT,
                    ring_offset + total_aligned,
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COMMON,
                );
                let readback = self.make_buffer(
                    D3D12_HEAP_TYPE_READBACK,
                    total_aligned,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                );

                // SAFETY: the upload buffer is a live GPU resource.
                let src_va = unsafe { upload.GetGPUVirtualAddress() };
                // SAFETY: the scratch ring is a live GPU resource of the test harness.
                let dst_va = unsafe { scratch.GetGPUVirtualAddress() };
                let enhanced = self.enhanced;
                let root = self.pipeline.root.clone();
                let pso = self.pipeline.pso.clone();

                // SAFETY: the closure records onto the harness list, which `run_and_wait` resets and waits for.
                self.run_and_wait(|list| unsafe {
                    let list7 = enhanced
                        .then(|| list.cast::<ID3D12GraphicsCommandList7>().ok())
                        .flatten();
                    if let Some(l7) = list7.as_ref() {
                        emit_buffer_barrier(
                            l7,
                            &scratch,
                            D3D12_BARRIER_SYNC_COPY,
                            D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                            D3D12_BARRIER_ACCESS_COPY_SOURCE,
                            D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                        );
                    } else {
                        list.ResourceBarrier(&[transition(
                            &scratch,
                            D3D12_RESOURCE_STATE_COMMON,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        )]);
                    }

                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    list.SetComputeRootShaderResourceView(1, src_va);
                    list.SetComputeRootUnorderedAccessView(2, dst_va);

                    for (mip, (fp, &r)) in footprints.iter().zip(&rows).enumerate() {
                        let c = DispatchConsts::from_layout(
                            &layout,
                            mip as u32,
                            0,
                            (ring_offset + fp.Offset) as u32,
                            fp.Footprint.RowPitch,
                            fp.Footprint.RowPitch * r,
                            false,
                        )
                        .expect("consts");
                        let (gx, gy, gz) = c.groups();
                        list.SetComputeRoot32BitConstants(0, 16, std::ptr::from_ref(&c).cast(), 0);
                        list.Dispatch(gx, gy, gz);
                    }

                    if let Some(l7) = list7.as_ref() {
                        emit_buffer_barrier(
                            l7,
                            &scratch,
                            D3D12_BARRIER_SYNC_COMPUTE_SHADING,
                            D3D12_BARRIER_SYNC_COPY,
                            D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
                            D3D12_BARRIER_ACCESS_COPY_SOURCE,
                        );
                    } else {
                        list.ResourceBarrier(&[transition(
                            &scratch,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )]);
                    }

                    for (mip, fp) in footprints.iter().enumerate() {
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&tex),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                SubresourceIndex: mip as u32,
                            },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&scratch),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                    Offset: ring_offset + fp.Offset,
                                    ..*fp
                                },
                            },
                        };
                        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    }

                    list.ResourceBarrier(&[transition(
                        &tex,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    )]);

                    for (mip, fp) in footprints.iter().enumerate() {
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&readback),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *fp },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&tex),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                SubresourceIndex: mip as u32,
                            },
                        };
                        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    }
                });

                // SAFETY: the read back has completed; its mapping spans the copy.
                let gpu_bytes = unsafe {
                    let mut ptr = std::ptr::null_mut();
                    readback.Map(0, None, Some(&mut ptr)).expect("map readback");
                    let out = std::slice::from_raw_parts(
                        ptr.cast::<u8>().cast_const(),
                        total_aligned as usize,
                    )
                    .to_vec();
                    readback.Unmap(0, None);
                    out
                };

                for (mip, (fp, &r)) in footprints.iter().zip(&rows).enumerate() {
                    let m = &layout.mips[mip];
                    let pitch = fp.Footprint.RowPitch as usize;
                    let depth_pitch = pitch * r as usize;
                    let start = fp.Offset as usize;
                    let end = (start + depth_pitch).min(total as usize);
                    let mut cpu = vec![0u8; end - start];
                    layout
                        .detile(&tiled, mip as u32, 0, &mut cpu, pitch, depth_pitch)
                        .expect("CPU detile");
                    let row_bytes = m.width as usize * elem_bytes as usize;
                    for y in 0..m.height as usize {
                        let row_off = y * pitch;
                        assert_eq!(
                            &gpu_bytes[start + row_off..start + row_off + row_bytes],
                            &cpu[row_off..row_off + row_bytes],
                            "[{}] CopyTextureRegion mismatch format={format:?} swizzle={swizzle:?} mip={mip} y={y}",
                            self.name,
                        );
                    }
                }
            }
        }
    }

    fn run_exhaustive_matrix(gpu: &mut TestGpu) {
        let thin_swizzles = [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ];
        let elem_sizes = [1u32, 2, 4, 8, 16];

        // 1. ALL MICRO[0..1] (thin S & D) x {1,2,4,8,16}B x {256B,4K,64K}
        //    covering full mip chains + mip tails + odd/NPOT extents + 2D arrays + tiny odd rows.
        for &swizzle in &thin_swizzles {
            for &element_bytes in &elem_sizes {
                // Power-of-2 with full mip chain + mip tail (non-zero src_base=512).
                let pow2 = Layout::new(&Desc {
                    dimension: Dimension::Tex2d,
                    width: 256,
                    height: 128,
                    depth: 1,
                    mips: 9,
                    element_bytes,
                    block: 1,
                    samples: 1,
                    swizzle,
                })
                .expect("pow2 layout");
                gpu.verify_layout(&pow2, 512, u32::MAX, "2d_pow2_tail");

                // Odd/NPOT with mip tail + 2D array slices (`depth = 3`).
                let npot_arr = Layout::new(&Desc {
                    dimension: Dimension::Tex2d,
                    width: 137,
                    height: 89,
                    depth: 3,
                    mips: 8,
                    element_bytes,
                    block: 1,
                    samples: 1,
                    swizzle,
                })
                .expect("npot array layout");
                gpu.verify_layout(&npot_arr, 0, u32::MAX, "2d_npot_array_tail");

                // Tiny odd extents (hits width % 4 != 0 and width % 2 != 0 edge cases).
                for &(w, h, m) in &[(1u32, 1u32, 1u32), (3, 5, 3), (7, 1, 3), (5, 13, 4)] {
                    let tiny = Layout::new(&Desc {
                        dimension: Dimension::Tex2d,
                        width: w,
                        height: h,
                        depth: 2,
                        mips: m,
                        element_bytes,
                        block: 1,
                        samples: 1,
                        swizzle,
                    })
                    .expect("tiny odd layout");
                    gpu.verify_layout(&tiny, 0, u32::MAX, "2d_tiny_odd");
                }

                // Block-compressed (4x4 blocks) odd/NPOT + mip tail for 8B (BC1/BC4) & 16B (BC3/BC7).
                if element_bytes >= 8 {
                    let bc = Layout::new(&Desc {
                        dimension: Dimension::Tex2d,
                        width: 133,
                        height: 77,
                        depth: 2,
                        mips: 8,
                        element_bytes,
                        block: 4,
                        samples: 1,
                        swizzle,
                    })
                    .expect("bc layout");
                    gpu.verify_layout(&bc, 512, u32::MAX, "2d_bc_npot_tail");
                }
            }
        }

        // 2. ALL MICRO[2] (thick 3D) x {1,2,4,8,16}B x {4K,64K} + odd/NPOT + multiple slabs + mip tails.
        let thick_swizzles = [Swizzle::SW_4KB_S, Swizzle::SW_64KB_S];
        for &swizzle in &thick_swizzles {
            for &element_bytes in &elem_sizes {
                let vol = Layout::new(&Desc {
                    dimension: Dimension::Tex3d,
                    width: 37,
                    height: 29,
                    depth: 19,
                    mips: 6,
                    element_bytes,
                    block: 1,
                    samples: 1,
                    swizzle,
                })
                .expect("3d thick layout");
                gpu.verify_layout(&vol, 512, u32::MAX, "3d_thick_npot_tail");
            }
        }

        // 3. Partial `held` bitmask (zero-fill unheld mips) + partial `first_mip > 0`
        //    (`bytes_from(first_mip)` held-only streaming slice, matching `texture.rs`).
        let held_layout = Layout::new(&Desc {
            dimension: Dimension::Tex2d,
            width: 512,
            height: 512,
            depth: 1,
            mips: 10,
            element_bytes: 16,
            block: 4,
            samples: 1,
            swizzle: Swizzle::SW_64KB_S,
        })
        .expect("held layout");
        // Mips 0 and 1 unheld (zero-filled), mips 2..10 held (detiled).
        gpu.verify_layout(&held_layout, 0, !0b11u32, "2d_held_zero_fill");
        // Held-only streaming from mip 3 (`bytes_from(3)` << `layout.size`).
        gpu.verify_layout_from(&held_layout, 3, 512, u32::MAX, "2d_held_first_mip3");

        // 4. End-to-end Enhanced Buffer Barrier + `CopyTextureRegion` into real `TEXTURE2D`.
        gpu.verify_copy_texture_region_end_to_end();
    }

    #[test]
    #[ignore = "requires explicit native WARP validation"]
    fn gpudetile_production_prepared_copy_exact_and_paired() {
        use std::time::Instant;
        assert!(enabled(), "run with VICTORY_GPU_DETILE=1");
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(), Ok("1"));
        let host = crate::host::host().expect("native host");
        let layout = Layout::new(&Desc {
            dimension: Dimension::Tex2d, width: 1024, height: 512, depth: 1,
            mips: 1, element_bytes: 4, block: 1, samples: 1,
            swizzle: Swizzle::SW_64KB_S,
        }).expect("layout");
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 1024, Height: 512, DepthOrArraySize: 1, MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        };
        let mut fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut rows = 0u32;
        let mut total = 0u64;
        unsafe {
            host.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut fp),
                Some(&mut rows), None, Some(&mut total));
        }
        let pitch = fp.Footprint.RowPitch as usize;
        let mut tiled = vec![0u8; layout.size as usize];
        for (i,b) in tiled.iter_mut().enumerate() { *b = (i.wrapping_mul(131) ^ (i >> 7)) as u8; }
        let mut expected = vec![0u8; pitch * rows as usize];
        layout.detile(&tiled, 0, 0, &mut expected, pitch, pitch * rows as usize).unwrap();
        assert!(plan(&layout, tiled.len(), fp, rows).is_some());
        assert!(plan(&layout, tiled.len()-1, fp, rows).is_none());
        let run = |gpu: bool| -> (u128,u128) {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut tex: Option<ID3D12Resource> = None;
            unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
                D3D12_RESOURCE_STATE_COPY_DEST, None, &mut tex).unwrap(); }
            let tex = tex.unwrap();
            let readback = host.read_back_buffer(total).unwrap();
            let list = host.new_list().unwrap();
            let mut input = tiled.clone();
            let start = Instant::now();
            let prepared = gpu.then(|| Prepared::prepare(&layout, &input, fp, rows).expect("production eligibility"));
            let cpu = if gpu { None } else {
                let (buffer, ptr) = host.texture_staging(total).expect("CPU staging");
                let dst = unsafe { std::slice::from_raw_parts_mut(ptr, total as usize) };
                layout.detile(&input, 0, 0, dst, pitch, pitch * rows as usize).unwrap();
                Some(buffer)
            };
            let prep_ns = start.elapsed().as_nanos();
            // The input can change immediately; the recorded upload must use the snapshot.
            input.fill(0x5a);
            std::hint::black_box(&input);
            let buffer = if let Some(p) = &prepared {
                p.keep(&list);
                p.record(&list.list)
            } else {
                let b = cpu.as_ref().unwrap();
                list.keep(b);
                b
            };
            list.keep(&tex);
            list.keep(&readback);
            unsafe {
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&tex),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
                };
                list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                if let Some(p) = &prepared { p.finish(&list.list); }
                list.list.ResourceBarrier(&[transition(&tex, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                let rb = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&readback),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
                };
                list.list.CopyTextureRegion(&rb, 0, 0, 0, &to, None);
            }
            // Only list-held resource references may be needed after recording.
            drop(prepared);
            drop(cpu);
            list.close();
            host.execute(&[&list]);
            let elapsed_ns = start.elapsed().as_nanos();
            unsafe {
                host.device.GetDeviceRemovedReason().unwrap();
                let mut ptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut ptr)).unwrap();
                let result = std::slice::from_raw_parts(ptr.cast::<u8>(), total as usize);
                for y in 0..rows as usize {
                    let off = y * pitch;
                    assert_eq!(&result[off..off+4096], &expected[off..off+4096]);
                }
                readback.Unmap(0,None);
            }
            (prep_ns, elapsed_ns)
        };
        run(false); run(true);
        for block in 0..4 {
            let order = if block % 2 == 0 { [0,1,1,0] } else { [1,0,0,1] };
            let mut prep = [0u128;4]; let mut total = [0u128;4];
            for (i,arm) in order.iter().enumerate() {
                (prep[i],total[i]) = run(*arm == 1);
            }
            println!("GPU_DETILE_PREPARED block={block} order={order:?} prep_ns={prep:?} total_ns={total:?} oracle=exact");
        }
    }

    #[test]
    #[ignore = "requires explicit native WARP validation"]
    fn gpudetile_exhaustive_byte_exact_warp_and_hardware() {
        let mut warp = TestGpu::open(true).expect("WARP D3D12 adapter");
        run_exhaustive_matrix(&mut warp);
        println!("GPU_DETILE_WARP_EXACT");
    }

}
