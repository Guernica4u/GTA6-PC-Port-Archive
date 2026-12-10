//! Controlled MinMip feedback probe. Run explicitly on a supported adapter.

use super::*;
use std::time::Instant;
use victory_replay::gpu;

const SIZE: u32 = 1024;
const REGION: u32 = 32;
const GRID: u32 = SIZE / REGION;
const ALL: u32 = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
const COPY_DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;
const COPY_SOURCE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_SOURCE;
const UAV: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
const RESOLVE_SOURCE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RESOLVE_SOURCE;
const RESOLVE_DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RESOLVE_DEST;

const SHADER: &str = r#"
#define RS "RootConstants(num32BitConstants=2,b0)," \
           "DescriptorTable(SRV(t0),UAV(u0,numDescriptors=2))," \
           "StaticSampler(s0,filter=FILTER_MIN_MAG_MIP_POINT,addressU=TEXTURE_ADDRESS_CLAMP,addressV=TEXTURE_ADDRESS_CLAMP)," \
           "StaticSampler(s1,filter=FILTER_MIN_MAG_LINEAR_MIP_POINT,addressU=TEXTURE_ADDRESS_CLAMP,addressV=TEXTURE_ADDRESS_CLAMP)"
Texture2D<float4> image : register(t0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> feedback : register(u0);
RWByteAddressBuffer samples : register(u1);
SamplerState pointSampler : register(s0);
SamplerState linearSampler : register(s1);
cbuffer Mode : register(b0) { uint mode; float edge; };
[RootSignature(RS)]
[numthreads(1,1,1)]
void main() {
    float2 uv = float2(65.5, 65.5) / 1024.0;
    uint status;
    float4 value;
    if (mode == 2) {
        uv.x = edge;
        value = image.SampleLevel(linearSampler, uv, 0, int2(0, 0), status);
        if (!CheckAccessFullyMapped(status)) value = image.SampleLevel(linearSampler, uv, 1);
    } else {
        value = image.SampleLevel(pointSampler, uv, 0, int2(0, 0), status);
        if (!CheckAccessFullyMapped(status)) value = image.SampleLevel(pointSampler, uv, 1);
    }
    if (mode == 1) feedback.WriteSamplerFeedbackLevel(image, pointSampler, uv, 0);
    samples.Store4(mode == 1 ? 16 : 0, asuint(value));
}
"#;

fn descriptor_heap(
    device: &ID3D12Device,
    flags: D3D12_DESCRIPTOR_HEAP_FLAGS,
    count: u32,
) -> ID3D12DescriptorHeap {
    // SAFETY: a complete heap description.
    unsafe {
        device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: count,
                Flags: flags,
                NodeMask: 0,
            })
            .unwrap()
    }
}

fn barrier(
    list: &ID3D12GraphicsCommandList,
    res: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    // SAFETY: the probe owns the resources and supplies their current states.
    unsafe { list.ResourceBarrier(&[gpu::transition(res, ALL, before.0 as u32, after.0 as u32)]) };
}

fn demand(bytes: &[u8], tile: [u32; 2], tiles_wide: u32) -> std::collections::BTreeSet<u32> {
    let mut wanted = std::collections::BTreeSet::new();
    for (index, &mip) in bytes.iter().enumerate() {
        // This probe targets only standard mip 0. Packed and coarse
        // mips are deliberately outside the candidate set.
        if mip != 0 {
            continue;
        }
        let x = index as u32 % GRID * REGION;
        let y = index as u32 / GRID * REGION;
        for ty in y / tile[1]..=(y + REGION - 1) / tile[1] {
            for tx in x / tile[0]..=(x + REGION - 1) / tile[0] {
                wanted.insert(ty * tiles_wide + tx);
            }
        }
    }
    wanted
}

#[test]
fn feedback_cells_can_touch_multiple_tiles() {
    let mut cells = vec![255; (GRID * GRID) as usize];
    cells[GRID as usize + 1] = 0;
    cells[0] = 1;
    assert_eq!(demand(&cells, [24, 24], 43), [44, 45, 87, 88].into());
}

#[test]
#[ignore = "requires a Windows SDK DXC and a hardware adapter with sampler feedback"]
fn sampler_feedback_probe() {
    // SAFETY: this test owns a private device and queue and all submitted
    // resources stay alive through the submission's fence.
    unsafe { run() };
}

unsafe fn run() {
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("create D3D12 device");
        let device = device.expect("D3D12 device");
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        let mut feedback = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
            .unwrap();
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS7,
                (&raw mut feedback).cast(),
                size_of_val(&feedback) as u32,
            )
            .unwrap();
        assert!(
            options.TiledResourcesTier.0 >= 2 && feedback.SamplerFeedbackTier.0 >= 90,
            "adapter lacks support: tiled tier={} feedback tier={}",
            options.TiledResourcesTier.0,
            feedback.SamplerFeedbackTier.0
        );
        let device8: ID3D12Device8 = device.cast().unwrap();
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())
            .unwrap();
        let mut worker = gpu::Worker::new(&device, &queue).unwrap();

        let texture_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(SIZE),
            Height: SIZE,
            DepthOrArraySize: 1,
            MipLevels: 2,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE,
            ..Default::default()
        };
        let mut image: Option<ID3D12Resource> = None;
        device
            .CreateReservedResource(&texture_desc, COPY_DEST, None, &mut image)
            .unwrap();
        let image = image.unwrap();
        let mut shape = D3D12_TILE_SHAPE::default();
        let mut tiling = D3D12_SUBRESOURCE_TILING::default();
        let mut packed = D3D12_PACKED_MIP_INFO::default();
        let mut total = 0;
        let mut count = 1;
        device.GetResourceTiling(
            &image,
            Some(&mut total),
            Some(&mut packed),
            Some(&mut shape),
            Some(&mut count),
            0,
            &mut tiling,
        );
        assert!(total > 1 && count == 1 && packed.NumStandardMips >= 1);
        let heap_props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let mut heap: Option<ID3D12Heap> = None;
        device
            .CreateHeap(
                &D3D12_HEAP_DESC {
                    SizeInBytes: u64::from(total) * 65536,
                    Properties: heap_props,
                    Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES,
                    ..Default::default()
                },
                &mut heap,
            )
            .unwrap();
        let heap = heap.unwrap();
        queue.UpdateTileMappings(
            &image,
            1,
            None,
            None,
            &heap,
            1,
            None,
            None,
            Some(&total),
            D3D12_TILE_MAPPING_FLAG_NONE,
        );
        let (upload_layout, upload_bytes) = gpu::footprints(&device, &texture_desc, 0, 2);
        let (upload, write) = gpu::buffer(
            &device,
            D3D12_HEAP_TYPE_UPLOAD,
            upload_bytes,
            D3D12_RESOURCE_FLAG_NONE,
        )
        .unwrap();
        let coarse_at = upload_layout[1].Offset as usize;
        write.write_bytes(255, coarse_at);
        write
            .add(coarse_at)
            .write_bytes(0, upload_bytes as usize - coarse_at);
        worker
            .run(|list| {
                for (mip, footprint) in upload_layout.iter().enumerate() {
                    list.CopyTextureRegion(
                        &gpu::sub_location(&image, mip as u32),
                        0,
                        0,
                        0,
                        &gpu::placed_location(&upload, *footprint),
                        None,
                    );
                }
                barrier(
                    list,
                    &image,
                    COPY_DEST,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                );
            })
            .unwrap();

        let mut opaque: Option<ID3D12Resource> = None;
        let feedback_desc = D3D12_RESOURCE_DESC1 {
            Dimension: texture_desc.Dimension,
            Width: texture_desc.Width,
            Height: texture_desc.Height,
            DepthOrArraySize: 1,
            MipLevels: texture_desc.MipLevels,
            SampleDesc: texture_desc.SampleDesc,
            Format: DXGI_FORMAT_SAMPLER_FEEDBACK_MIN_MIP_OPAQUE,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            SamplerFeedbackMipRegion: D3D12_MIP_REGION {
                Width: REGION,
                Height: REGION,
                Depth: 1,
            },
            ..Default::default()
        };
        device8
            .CreateCommittedResource2(
                &heap_props,
                D3D12_HEAP_FLAG_NONE,
                &feedback_desc,
                UAV,
                None,
                None,
                &mut opaque,
            )
            .unwrap();
        let opaque = opaque.unwrap();
        let decode_desc = D3D12_RESOURCE_DESC {
            Width: u64::from(GRID),
            Height: GRID,
            Format: DXGI_FORMAT_R8_UINT,
            MipLevels: 1,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..texture_desc
        };
        let (decoded, _) = committed(&device, In::Card, &decode_desc, RESOLVE_DEST);
        let (feedback_layout, bytes) = gpu::footprints(&device, &decode_desc, 0, 1);
        let (readback, data) = gpu::buffer(
            &device,
            D3D12_HEAP_TYPE_READBACK,
            bytes,
            D3D12_RESOURCE_FLAG_NONE,
        )
        .unwrap();
        let (samples, _) = gpu::buffer(
            &device,
            D3D12_HEAP_TYPE_DEFAULT,
            32,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
        .unwrap();
        let (results, results_data) = gpu::buffer(
            &device,
            D3D12_HEAP_TYPE_READBACK,
            32 + 5 * 8,
            D3D12_RESOURCE_FLAG_NONE,
        )
        .unwrap();

        let visible = descriptor_heap(&device, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 3);
        let cpu = descriptor_heap(&device, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 1);
        let first = visible.GetCPUDescriptorHandleForHeapStart();
        let first_gpu = visible.GetGPUDescriptorHandleForHeapStart();
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let clear = cpu.GetCPUDescriptorHandleForHeapStart();
        device.CreateShaderResourceView(&image, None, first);
        device8.CreateSamplerFeedbackUnorderedAccessView(&image, &opaque, clear);
        device8.CreateSamplerFeedbackUnorderedAccessView(
            &image,
            &opaque,
            D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: first.ptr + step as usize,
            },
        );
        let sample_view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    NumElements: 8,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    ..Default::default()
                },
            },
        };
        device.CreateUnorderedAccessView(
            &samples,
            None,
            Some(&sample_view),
            D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: first.ptr + 2 * step as usize,
            },
        );
        let code = dxc(SHADER, "main", "cs_6_5").expect("DXC required for the feedback probe");
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code).unwrap();
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })
            .unwrap();
        let mut timestamps: Option<ID3D12QueryHeap> = None;
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 5,
                    NodeMask: 0,
                },
                &mut timestamps,
            )
            .unwrap();
        let timestamps = timestamps.unwrap();

        let sent = worker
            .send(|list| {
                let resolve: ID3D12GraphicsCommandList1 = list.cast().unwrap();
                list.SetDescriptorHeaps(&[Some(visible.clone())]);
                list.ClearUnorderedAccessViewUint(
                    D3D12_GPU_DESCRIPTOR_HANDLE {
                        ptr: first_gpu.ptr + u64::from(step),
                    },
                    clear,
                    &opaque,
                    &[0; 4],
                    &[],
                );
                // The clear must complete before feedback writes to the same map.
                barrier(list, &opaque, UAV, RESOLVE_SOURCE);
                barrier(list, &opaque, RESOLVE_SOURCE, UAV);
                barrier(list, &samples, D3D12_RESOURCE_STATE_COMMON, UAV);
                list.SetPipelineState(&pso);
                list.SetComputeRootSignature(&root);
                list.SetComputeRootDescriptorTable(1, first_gpu);
                list.SetComputeRoot32BitConstant(0, 0, 0);
                list.EndQuery(&timestamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                list.Dispatch(1, 1, 1);
                list.EndQuery(&timestamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                list.SetComputeRoot32BitConstant(0, 1, 0);
                list.Dispatch(1, 1, 1);
                list.EndQuery(&timestamps, D3D12_QUERY_TYPE_TIMESTAMP, 2);
                barrier(list, &opaque, UAV, RESOLVE_SOURCE);
                list.EndQuery(&timestamps, D3D12_QUERY_TYPE_TIMESTAMP, 3);
                resolve.ResolveSubresourceRegion(
                    &decoded,
                    0,
                    0,
                    0,
                    &opaque,
                    u32::MAX,
                    None,
                    DXGI_FORMAT_R8_UINT,
                    D3D12_RESOLVE_MODE_DECODE_SAMPLER_FEEDBACK,
                );
                list.EndQuery(&timestamps, D3D12_QUERY_TYPE_TIMESTAMP, 4);
                barrier(list, &decoded, RESOLVE_DEST, COPY_SOURCE);
                list.CopyTextureRegion(
                    &gpu::placed_location(&readback, feedback_layout[0]),
                    0,
                    0,
                    0,
                    &gpu::sub_location(&decoded, 0),
                    None,
                );
                barrier(list, &samples, UAV, COPY_SOURCE);
                list.CopyBufferRegion(&results, 0, &samples, 0, 32);
                list.ResolveQueryData(&timestamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 5, &results, 32);
            })
            .unwrap();
        worker.wait(sent).unwrap();
        let began = Instant::now();
        let values = std::slice::from_raw_parts(results_data.cast::<u32>(), 8);
        assert_eq!(&values[..4], &[1.0f32.to_bits(); 4]);
        assert_eq!(&values[..4], &values[4..]);
        let pitch = feedback_layout[0].Footprint.RowPitch as usize;
        let cells: Vec<u8> = (0..GRID as usize)
            .flat_map(|y| {
                std::slice::from_raw_parts(data.add(y * pitch), GRID as usize)
                    .iter()
                    .copied()
            })
            .collect();
        let mut expected = vec![255; cells.len()];
        expected[(2 * GRID + 2) as usize] = 0;
        assert_eq!(cells, expected);
        let wanted = demand(
            &cells,
            [shape.WidthInTexels, shape.HeightInTexels],
            tiling.WidthInTiles,
        );
        assert_eq!(wanted.len(), 1);
        let ticks = std::slice::from_raw_parts(results_data.add(32).cast::<u64>(), 5);
        let hz = queue.GetTimestampFrequency().unwrap();
        let us = |a: usize, b: usize| (ticks[b] - ticks[a]) as f64 * 1_000_000.0 / hz as f64;
        let fine_tiles = tiling.WidthInTiles * u32::from(tiling.HeightInTiles);
        println!(
            "SAMPLER_FEEDBACK_PROBE sampled_fine={} uploaded_fine={fine_tiles} uploaded_total={total} upload_bytes={upload_bytes} baseline_us={:.2} feedback_us={:.2} resolve_us={:.2} analysis_us={}",
            wanted.len(),
            us(0, 1),
            us(1, 2),
            us(3, 4),
            began.elapsed().as_micros()
        );

        // Remove all mip-0 tiles after its last sampling list retires.
        // Leave the coarse mip mapped and keep the original descriptor.
        let full_fine = D3D12_TILE_REGION_SIZE {
            NumTiles: fine_tiles,
            ..Default::default()
        };
        queue.UpdateTileMappings(
            &image,
            1,
            Some(&D3D12_TILED_RESOURCE_COORDINATE::default()),
            Some(&full_fine),
            None,
            1,
            Some(&D3D12_TILE_RANGE_FLAG_NULL),
            None,
            Some(&fine_tiles),
            D3D12_TILE_MAPPING_FLAG_NONE,
        );
        let sample = |list: &ID3D12GraphicsCommandList, mode: u32, edge: f32| {
            barrier(list, &samples, D3D12_RESOURCE_STATE_COMMON, UAV);
            list.SetDescriptorHeaps(&[Some(visible.clone())]);
            list.SetPipelineState(&pso);
            list.SetComputeRootSignature(&root);
            list.SetComputeRootDescriptorTable(1, first_gpu);
            list.SetComputeRoot32BitConstant(0, mode, 0);
            list.SetComputeRoot32BitConstant(0, edge.to_bits(), 1);
            list.Dispatch(1, 1, 1);
            barrier(list, &samples, UAV, COPY_SOURCE);
            list.CopyBufferRegion(&results, 0, &samples, 0, 16);
        };
        worker
            .run(|list| {
                barrier(list, &opaque, RESOLVE_SOURCE, UAV);
                sample(list, 0, 0.0);
            })
            .unwrap();
        assert_eq!(
            std::slice::from_raw_parts(results_data.cast::<u32>(), 4),
            &[0; 4]
        );

        // Reinstall only the requested fine tile and initialize precisely
        // its rectangle before the next sample on this queue.
        let tile = *wanted.first().unwrap();
        let coord = D3D12_TILED_RESOURCE_COORDINATE {
            X: tile % tiling.WidthInTiles,
            Y: tile / tiling.WidthInTiles,
            Z: 0,
            Subresource: 0,
        };
        let single = D3D12_TILE_REGION_SIZE {
            NumTiles: 1,
            ..Default::default()
        };
        let offset = tiling.StartTileIndexInOverallResource + tile;
        queue.UpdateTileMappings(
            &image,
            1,
            Some(&coord),
            Some(&single),
            &heap,
            1,
            None,
            Some(&offset),
            Some(&1),
            D3D12_TILE_MAPPING_FLAG_NONE,
        );
        let left = coord.X * shape.WidthInTexels;
        let top = coord.Y * shape.HeightInTexels;
        let rect = D3D12_BOX {
            left,
            top,
            front: 0,
            right: (left + shape.WidthInTexels).min(SIZE),
            bottom: (top + shape.HeightInTexels).min(SIZE),
            back: 1,
        };
        let reading = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        worker
            .run(|list| {
                barrier(list, &image, reading, COPY_DEST);
                list.CopyTextureRegion(
                    &gpu::sub_location(&image, 0),
                    left,
                    top,
                    0,
                    &gpu::placed_location(&upload, upload_layout[0]),
                    Some(&rect),
                );
                barrier(list, &image, COPY_DEST, reading);
                sample(list, 0, 0.0);
            })
            .unwrap();
        assert_eq!(
            std::slice::from_raw_parts(results_data.cast::<u32>(), 4),
            &[1.0f32.to_bits(); 4]
        );
        assert!(tiling.WidthInTiles > 1);
        let edge = if coord.X + 1 < tiling.WidthInTiles {
            rect.right
        } else {
            rect.left
        };
        worker
            .run(|list| sample(list, 2, edge as f32 / SIZE as f32))
            .unwrap();
        assert_eq!(
            std::slice::from_raw_parts(results_data.cast::<u32>(), 4),
            &[0; 4]
        );
        println!(
            "SAMPLER_FEEDBACK_FALLBACK fine_tiles_unmapped={fine_tiles} fine_tiles_restored=1 coarse_sample_verified=true bilinear_edge_verified=true"
        );
    }
}
