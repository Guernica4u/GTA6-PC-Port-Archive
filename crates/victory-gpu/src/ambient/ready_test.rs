//! Submit the real shaders in GPU order, including a consumer that runs
//! before the CPU-recorded producer. No game assets are needed.

use super::*;
use crate::host::transition;
use crate::indirect::tests::WarpHarness;
use windows::Win32::Graphics::Dxgi::Common::*;

const EDGE: u32 = 8;
const PITCH: u32 = 256;
const IMAGE_BYTES: u64 = PITCH as u64 * EDGE as u64;
const ORIGINAL: u32 = (18 << 27) | (256 << 18) | (256 << 9) | 256;

fn resource(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    state: D3D12_RESOURCE_STATES,
    desc: &D3D12_RESOURCE_DESC,
) -> ID3D12Resource {
    let mut out = None;
    // SAFETY: descriptor and heap come from the test helpers below.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                desc,
                state,
                None,
                &mut out,
            )
            .unwrap();
    }
    out.unwrap()
}

fn buffer(
    gpu: &WarpHarness,
    width: u64,
    heap: D3D12_HEAP_TYPE,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    resource(&gpu.device, heap, state, &D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    })
}

fn subimage(res: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed for the copy and kept alive by the fixture.
        pResource: unsafe { std::mem::transmute_copy(res) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    }
}

fn layout(res: &ID3D12Resource, format: DXGI_FORMAT) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed for the copy and kept alive by the fixture.
        pResource: unsafe { std::mem::transmute_copy(res) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: format,
                    Width: EDGE,
                    Height: EDGE,
                    Depth: 1,
                    RowPitch: PITCH,
                },
            },
        },
    }
}

fn staged_texture(
    gpu: &mut WarpHarness,
    format: DXGI_FORMAT,
    value: u32,
    words_per_pixel: usize,
    can_write: bool,
) -> (ID3D12Resource, ID3D12Resource) {
    let upload = buffer(gpu, IMAGE_BYTES, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    let ready = if can_write {
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS
    } else {
        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
    };
    let dst = resource(
        &gpu.device,
        D3D12_HEAP_TYPE_DEFAULT,
        D3D12_RESOURCE_STATE_COPY_DEST,
        &D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(EDGE),
            Height: EDGE,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: if can_write {
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
            } else {
                D3D12_RESOURCE_FLAG_NONE
            },
            ..Default::default()
        },
    );
    // SAFETY: upload map covers the full padded layout, and both resources
    // remain live until the copy is finished.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut ptr)).unwrap();
        for row in 0..EDGE as usize {
            let row = ptr.cast::<u8>().add(row * PITCH as usize).cast::<u32>();
            for x in 0..EDGE as usize * words_per_pixel {
                row.add(x).write(value);
            }
        }
        upload.Unmap(0, None);
        gpu.list.CopyTextureRegion(&subimage(&dst), 0, 0, 0, &layout(&upload, format), None);
        gpu.list.ResourceBarrier(&[transition(&dst, D3D12_RESOURCE_STATE_COPY_DEST, ready)]);
    }
    gpu.submit_and_wait();
    (dst, upload)
}

struct Fixture {
    _depth: ID3D12Resource,
    _radiance: ID3D12Resource,
    light: ID3D12Resource,
    original: ID3D12Resource,
    readback: ID3D12Resource,
    heap: ID3D12DescriptorHeap,
    descriptors: [D3D12_GPU_DESCRIPTOR_HANDLE; 3],
}

impl Fixture {
    fn new(gpu: &mut WarpHarness) -> Self {
        let (depth, _) = staged_texture(gpu, DXGI_FORMAT_R32_FLOAT, 0.25f32.to_bits(), 1, false);
        let (light, original) = staged_texture(gpu, DXGI_FORMAT_R32_UINT, ORIGINAL, 1, true);
        let (radiance, _) =
            staged_texture(gpu, DXGI_FORMAT_R32G32B32A32_FLOAT, 0.25f32.to_bits(), 4, true);
        let readback =
            buffer(gpu, IMAGE_BYTES, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        // SAFETY: a three-slot heap, and the three live textures above.
        let (heap, descriptors) = unsafe {
            let heap: ID3D12DescriptorHeap = gpu.device.CreateDescriptorHeap(
                &D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 3,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                },
            ).unwrap();
            let step = gpu.device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let cpu = |i| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + step as usize * i };
            let start = heap.GetGPUDescriptorHandleForHeapStart().ptr;
            let gpu_handle = |i| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: start + u64::from(step) * i };
            gpu.device.CreateShaderResourceView(&depth, None, cpu(0));
            gpu.device.CreateUnorderedAccessView(&light, None::<&ID3D12Resource>, None, cpu(1));
            gpu.device.CreateUnorderedAccessView(&radiance, None::<&ID3D12Resource>, None, cpu(2));
            (heap, [gpu_handle(0), gpu_handle(1), gpu_handle(2)])
        };
        Self { _depth: depth, _radiance: radiance, light, original, readback, heap, descriptors }
    }

    fn stage(
        &self,
        gpu: &mut WarpHarness,
        pass: &Pass,
        ambient_constant: f32,
        radiance: bool,
        steps: &[(&ID3D12PipelineState, [u32; 3])],
    ) {
        let mut words = [0; 17];
        for (i, x) in [0.8f32, ambient_constant, 0.0, 1.0, 0.1, 0.45].into_iter().enumerate() {
            words[i] = x.to_bits();
        }
        words[6] = EDGE;
        words[7] = EDGE;
        for i in [8, 9, 10, 15] {
            words[i] = 1.0f32.to_bits();
        }
        let out = if radiance { 2 } else { 1 };
        // SAFETY: the figure's textures are already in the correct state.
        // Root signature, buffers, and barriers match the game's pass.
        unsafe {
            let l = &gpu.list;
            l.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            l.SetComputeRootSignature(&pass.root);
            l.SetComputeRoot32BitConstants(0, 17, words.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, self.descriptors[0]);
            l.SetComputeRootDescriptorTable(2, self.descriptors[out]);
            l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(5, pass.stats.GetGPUVirtualAddress());
            for &(pso, [x, y, z]) in steps {
                l.SetPipelineState(pso);
                l.Dispatch(x, y, z);
                uav_barrier(l);
            }
        }
        gpu.submit_and_wait();
        unsafe { gpu.device.GetDeviceRemovedReason() }.unwrap();
    }

    fn image(&self, gpu: &mut WarpHarness) -> Vec<u32> {
        // SAFETY: goes back to UAV before the next pass, and mapped only when
        // the readback has finished.
        unsafe {
            let l = &gpu.list;
            l.ResourceBarrier(&[transition(
                &self.light, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            l.CopyTextureRegion(
                &layout(&self.readback, DXGI_FORMAT_R32_UINT), 0, 0, 0, &subimage(&self.light), None,
            );
            l.ResourceBarrier(&[transition(
                &self.light, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            gpu.submit_and_wait();
            let mut ptr = std::ptr::null_mut();
            self.readback.Map(0, None, Some(&mut ptr)).unwrap();
            let out = (0..EDGE as usize)
                .flat_map(|row| {
                    let at = ptr.cast::<u8>().add(row * PITCH as usize).cast::<u32>();
                    std::slice::from_raw_parts(at, EDGE as usize).iter().copied()
                }).collect();
            self.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            out
        }
    }

    fn reset(&self, gpu: &mut WarpHarness) {
        // SAFETY: the original upload was retained.
        unsafe {
            let l = &gpu.list;
            l.ResourceBarrier(&[transition(
                &self.light, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            l.CopyTextureRegion(
                &subimage(&self.light), 0, 0, 0, &layout(&self.original, DXGI_FORMAT_R32_UINT), None,
            );
            l.ResourceBarrier(&[transition(
                &self.light, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
        }
        gpu.submit_and_wait();
    }

    fn readiness(&self, gpu: &mut WarpHarness, pass: &Pass) -> [[u32; 4]; 2] {
        // SAFETY: after the previous batch completed, buffers decayed to COMMON.
        unsafe {
            let l = &gpu.list;
            l.CopyBufferRegion(&self.readback, 0, &pass.cells, CELLS * 16, 16);
            l.CopyBufferRegion(&self.readback, 16, &pass.points, pass.points_ready_at.unwrap(), 16);
            gpu.submit_and_wait();
            let mut ptr = std::ptr::null_mut();
            self.readback.Map(0, None, Some(&mut ptr)).unwrap();
            let out = ptr.cast::<[[u32; 4]; 2]>().read();
            self.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            out
        }
    }
}

fn red(packed: u32) -> f32 {
    (packed & 511) as f32 * 2.0f32.powi((packed >> 27) as i32 - 24)
}

#[test]
#[ignore = "requires an actual D3D12 hardware adapter"]
fn ambient_readiness_prevents_early_darkening_and_preserves_valid_light() {
    let mut gpu = WarpHarness::on(false).expect("real D3D12 adapter");
    let build = |gpu: &WarpHarness, guarded| {
        make(&gpu.device, |n| Some(gpu.default_uav(n)), guarded)
            .expect("actual ambient shaders should compile and build")
    };
    let guarded = build(&gpu, true);
    let old = build(&gpu, false);
    let fx = Fixture::new(&mut gpu);
    let original = vec![ORIGINAL; (EDGE * EDGE) as usize];
    let markers = |p: &Pass| p.points_ready_at.unwrap();

    ready::seed(
        &gpu.device,
        [(&guarded.cells, CELLS * 16), (&guarded.points, markers(&guarded))],
        [1.0f32.to_bits(); 4],
    ).unwrap();
    assert_eq!(fx.readiness(&mut gpu, &guarded), [[1.0f32.to_bits(); 4]; 2]);
    ready::initialize(&gpu.device, &guarded).unwrap();
    assert_eq!(fx.readiness(&mut gpu, &guarded), [[0; 4]; 2]);

    // A real control for "the CPU saw the producer recorded, but the GPU
    // runs a consumer first". With no mean the old clamp nearly blacks it out.
    ready::seed(&gpu.device, [(&old.cells, CELLS * 16), (&old.points, 0)], [0; 4]).unwrap();
    fx.stage(&mut gpu, &old, 0.0, false, &[(&old.hold, [1, 1, 1])]);
    assert!(fx.image(&mut gpu).iter().all(|&v| red(v) < 0.001));
    fx.reset(&mut gpu);
    fx.stage(&mut gpu, &guarded, 0.0, false, &[
        (&guarded.place, [8, 9, 1]), (&guarded.gather, [20, 45, 1]),
        (&guarded.raise, [1, 1, 1]), (&guarded.hold, [1, 1, 1]),
    ]);
    assert_eq!(fx.image(&mut gpu), original);
    assert_eq!(fx.readiness(&mut gpu, &guarded), [[0; 4]; 2]);

    fx.stage(&mut gpu, &guarded, 0.3, false, &[(&guarded.raise, [1, 1, 1])]);
    assert!(fx.image(&mut gpu).iter().all(|&v| (red(v) - 0.3).abs() < 0.003));
    fx.reset(&mut gpu);

    let keep = |gpu: &mut WarpHarness, p: &Pass| {
        fx.stage(gpu, p, 0.0, true, &[(&p.keep, [8, 9, 1]), (&p.mean, [1, 1, 1])]);
    };
    let gather_and_resolve = |gpu: &mut WarpHarness, p: &Pass| {
        fx.stage(gpu, p, 0.0, false, &[
            (&p.place, [8, 9, 1]), (&p.gather, [20, 45, 1]), (&p.raise, [1, 1, 1]),
        ]);
        fx.image(gpu)
    };
    keep(&mut gpu, &guarded);
    let [room, points] = fx.readiness(&mut gpu, &guarded);
    assert_eq!(&room[..3], &[0.25f32.to_bits(); 3]);
    assert!(f32::from_bits(room[3]) > 0.0);
    assert_eq!(points, [0; 4]);

    fx.stage(&mut gpu, &guarded, 0.0, false, &[(&guarded.raise, [1, 1, 1])]);
    assert_eq!(fx.image(&mut gpu), original);
    fx.stage(&mut gpu, &guarded, 0.0, false, &[(&guarded.hold, [1, 1, 1])]);
    assert!(fx.image(&mut gpu).iter().all(|&v| (0.1..1.0).contains(&red(v))));
    fx.reset(&mut gpu);

    let guarded_image = gather_and_resolve(&mut gpu, &guarded);
    assert_eq!(fx.readiness(&mut gpu, &guarded)[1], [1.0f32.to_bits(), 0, 0, 0]);
    assert_ne!(guarded_image, original);
    fx.reset(&mut gpu);
    keep(&mut gpu, &old);
    assert_eq!(guarded_image, gather_and_resolve(&mut gpu, &old));
    eprintln!("verified on hardware: initialized markers, premature clamp avoided, constant independent, same pixels after gather");
}
