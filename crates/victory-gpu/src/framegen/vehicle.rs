//! The player's vehicle for frame generation: behind the vehicle, the
//! half-way warp of the world borrows the vehicle's colour from one real
//! frame and drags it across the road. `tools/fsr3-vehicle-mask.hlsl` marks
//! the vehicle each frame from the upscale's own inputs.
//!
//! The title's stencil (in the depth texture's second plane) gives the
//! player's vehicle the same class as traffic. Of the vehicle-body pixels
//! (stencil [`BODY_STENCIL`]) that are almost still on screen, the one
//! nearest to where the chase camera holds the vehicle picks it. Body
//! pixels about as far from the camera as that one seed the mark, which
//! catches every piece of a small boat or a scooter. The mark then spreads
//! along rows and columns over the vehicle pixels joined to it until the
//! depth jumps, so it reaches the far end of a yawing vehicle and its
//! driver but not traffic that touches it on screen. A last pass turns the
//! mark into the generator's distortion field: how near each pixel is to
//! the vehicle, kept under half a pixel so no lookup moves. The patched
//! disocclusion pass reads it and tags where to show the current real
//! frame (`patches/fsr3-vehicle-mask.patch`, swapped in by [`super::edge`]).
//!
//! `VICTORY_FIDELITYFX_FRAMEGEN_FIX_VEHICLE=0` keeps AMD's handling.

use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{FFX_COMPUTE_READ, Resource};
use crate::host::HostList;
use crate::resource::HostTexture;

/// Marks in flight: one is written per generated present while the
/// generator may still read an earlier one.
const RING: usize = 8;
/// Per slot: stencil, motion and depth (this frame's), the mark to read,
/// the mark to write, the slot's field to write, the nearest seed.
const VIEWS: usize = 7;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
/// The stencil bit of anything a vehicle is made of: with 0x02 a body, with
/// 0x01 a person (drivers and pedestrians), and on its own other loose
/// objects (a pickup's bed, but also signs and poles). The mark spreads
/// over these.
const VEHICLE_STENCIL: u32 = 0x40;
/// `stencil & BODY_STENCIL_MASK == BODY_STENCIL`: a vehicle's body, the
/// player's or traffic's alike. Only these seed the mark.
const BODY_STENCIL_MASK: u32 = 0x43;
const BODY_STENCIL: u32 = 0x42;

pub(super) struct Vehicle {
    root: ID3D12RootSignature,
    nearest_pipeline: ID3D12PipelineState,
    mark_pipeline: ID3D12PipelineState,
    rows_pipeline: ID3D12PipelineState,
    columns_pipeline: ID3D12PipelineState,
    field_pipeline: ID3D12PipelineState,
    heap: [Option<ID3D12DescriptorHeap>; 1],
    cpu: usize,
    gpu: u64,
    step: usize,
    size: [u32; 2],
    /// Written by the first pass, read by the second in the same list;
    /// between frames in the unordered-access state.
    mark: ID3D12Resource,
    /// 1×1: how near the seed is to where the vehicle is held on screen, found
    /// and cleared each frame.
    nearest: ID3D12Resource,
    fields: Vec<(ID3D12Resource, [u32; 8])>,
    next: usize,
}

/// The stencil plane's view format of a depth texture, if it has one.
fn stencil_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
            Some(DXGI_FORMAT_X32_TYPELESS_G8X24_UINT)
        }
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => {
            Some(DXGI_FORMAT_X24_TYPELESS_G8_UINT)
        }
        _ => None,
    }
}

/// The depth plane's view format of a depth texture with a stencil.
fn depth_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
            Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS)
        }
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => {
            Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS)
        }
        _ => None,
    }
}

fn motion_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => Some(DXGI_FORMAT_R16G16_FLOAT),
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => Some(DXGI_FORMAT_R32G32_FLOAT),
        _ => None,
    }
}

fn texture_view(format: DXGI_FORMAT, plane: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                PlaneSlice: plane,
                ..Default::default()
            },
        },
    }
}

impl Vehicle {
    /// The passes for fields of `size` (the render size), from `shaders`:
    /// nearest, mark, rows, columns and field, with their shared root signature.
    pub(super) fn new(
        device: &ID3D12Device,
        shaders: [&[u8]; 5],
        size: [u32; 2],
    ) -> Result<Self, String> {
        let [nearest, mark, rows, columns, field] = shaders;
        let fail =
            |what: &str, e: windows::core::Error| format!("{what}: {:#x}", e.code().0 as u32);
        // SAFETY: a live device; descriptions on the stack.
        unsafe {
            let root: ID3D12RootSignature = device
                .CreateRootSignature(0, mark)
                .map_err(|e| fail("root signature", e))?;
            let pipeline = |shader: &[u8], what: &str| -> Result<ID3D12PipelineState, String> {
                device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: shader.as_ptr().cast(),
                            BytecodeLength: shader.len(),
                        },
                        ..Default::default()
                    })
                    .map_err(|e| fail(what, e))
            };
            let nearest_pipeline = pipeline(nearest, "nearest pipeline")?;
            let mark_pipeline = pipeline(mark, "mark pipeline")?;
            let rows_pipeline = pipeline(rows, "rows pipeline")?;
            let columns_pipeline = pipeline(columns, "columns pipeline")?;
            let field_pipeline = pipeline(field, "field pipeline")?;
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: (RING * VIEWS) as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| fail("descriptor heap", e))?;
            let step = device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let gpu = heap.GetGPUDescriptorHandleForHeapStart().ptr;
            let texture =
                |size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES, what: &str| {
                    let desc = D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(size[0]),
                        Height: size[1],
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        ..Default::default()
                    };
                    let mut texture: Option<ID3D12Resource> = None;
                    device
                        .CreateCommittedResource(
                            &D3D12_HEAP_PROPERTIES {
                                Type: D3D12_HEAP_TYPE_DEFAULT,
                                ..Default::default()
                            },
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            state,
                            None,
                            &mut texture,
                        )
                        .map_err(|e| fail(what, e))?;
                    texture.ok_or_else(|| format!("{what}: none"))
                };
            // R32_UINT: read and written as an unordered-access view by the spread.
            let mark = texture(size, DXGI_FORMAT_R32_UINT, WRITE, "mark texture")?;
            // Committed, so zeroed: no seed found yet.
            let nearest = texture([1, 1], DXGI_FORMAT_R32_UINT, WRITE, "nearest texture")?;
            let handle = |slot: usize, view: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu + (slot * VIEWS + view) * step,
            };
            let mut fields = Vec::with_capacity(RING);
            for slot in 0..RING {
                let field = texture(size, DXGI_FORMAT_R16G16_FLOAT, READ, "field texture")?;
                // These views never change; the first three follow each frame's inputs.
                device.CreateShaderResourceView(
                    &mark,
                    Some(&texture_view(DXGI_FORMAT_R32_UINT, 0)),
                    handle(slot, 3),
                );
                device.CreateUnorderedAccessView(
                    &mark,
                    None::<&ID3D12Resource>,
                    None,
                    handle(slot, 4),
                );
                device.CreateUnorderedAccessView(
                    &field,
                    None::<&ID3D12Resource>,
                    None,
                    handle(slot, 5),
                );
                device.CreateUnorderedAccessView(
                    &nearest,
                    None::<&ID3D12Resource>,
                    None,
                    handle(slot, 6),
                );
                fields.push((field, ffx_description(size)));
            }
            Ok(Self {
                root,
                nearest_pipeline,
                mark_pipeline,
                rows_pipeline,
                columns_pipeline,
                field_pipeline,
                heap: [Some(heap)],
                cpu,
                gpu,
                step,
                size,
                mark,
                nearest,
                fields,
                next: 0,
            })
        }
    }

    pub(super) fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Records this frame's field into `list`, after `depth` and `motion`
    /// were moved to the non-pixel shader resource state: the generator's
    /// distortion field, or `None` if the inputs cannot be read.
    /// `inverted`: depth 1 is near.
    pub(super) fn record(
        &mut self,
        device: &ID3D12Device,
        list: &HostList,
        depth: &Arc<HostTexture>,
        motion: &Arc<HostTexture>,
        motion_scale: [f32; 2],
        inverted: bool,
    ) -> Option<Resource> {
        // SAFETY: live textures.
        let (depth_desc, motion_desc) =
            unsafe { (depth.texture.GetDesc(), motion.texture.GetDesc()) };
        let stencil = stencil_view(depth_desc.Format)?;
        let depth_format = depth_view(depth_desc.Format)?;
        let motion_format = motion_view(motion_desc.Format)?;
        if depth_desc.Width < u64::from(self.size[0]) || depth_desc.Height < self.size[1] {
            return None;
        }
        let slot = self.next;
        self.next = (self.next + 1) % RING;
        let (field, description) = &self.fields[slot];
        let base = slot * VIEWS;
        let constants = [
            motion_scale[0].to_bits(),
            motion_scale[1].to_bits(),
            VEHICLE_STENCIL,
            BODY_STENCIL_MASK,
            BODY_STENCIL,
            u32::from(inverted),
        ];
        let groups = [self.size[0].div_ceil(8), self.size[1].div_ceil(8)];
        // SAFETY: an open list; a descriptor set the generator no longer
        // reads (RING presents back); inputs the caller holds until it ran.
        unsafe {
            device.CreateShaderResourceView(
                &depth.texture,
                Some(&texture_view(stencil, 1)),
                D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: self.cpu + base * self.step,
                },
            );
            device.CreateShaderResourceView(
                &motion.texture,
                Some(&texture_view(motion_format, 0)),
                D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: self.cpu + (base + 1) * self.step,
                },
            );
            device.CreateShaderResourceView(
                &depth.texture,
                Some(&texture_view(depth_format, 0)),
                D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: self.cpu + (base + 2) * self.step,
                },
            );
            let list = &list.list;
            // The last frame's field pass cleared the nearest seed.
            list.ResourceBarrier(&[
                crate::host::transition(field, READ, WRITE),
                uav_barrier(&self.nearest),
            ]);
            list.SetDescriptorHeaps(&self.heap);
            list.SetComputeRootSignature(&self.root);
            list.SetComputeRootDescriptorTable(
                0,
                D3D12_GPU_DESCRIPTOR_HANDLE {
                    ptr: self.gpu + (base * self.step) as u64,
                },
            );
            list.SetComputeRoot32BitConstants(
                1,
                constants.len() as u32,
                constants.as_ptr().cast(),
                0,
            );
            list.SetPipelineState(&self.nearest_pipeline);
            list.Dispatch(groups[0], groups[1], 1);
            list.ResourceBarrier(&[uav_barrier(&self.nearest)]);
            list.SetPipelineState(&self.mark_pipeline);
            list.Dispatch(groups[0], groups[1], 1);
            // Four times along rows then columns, from one spot: a group per line.
            for _ in 0..4 {
                list.ResourceBarrier(&[uav_barrier(&self.mark)]);
                list.SetPipelineState(&self.rows_pipeline);
                list.Dispatch(self.size[1], 1, 1);
                list.ResourceBarrier(&[uav_barrier(&self.mark)]);
                list.SetPipelineState(&self.columns_pipeline);
                list.Dispatch(self.size[0], 1, 1);
            }
            list.ResourceBarrier(&[crate::host::transition(&self.mark, WRITE, READ)]);
            list.SetPipelineState(&self.field_pipeline);
            list.Dispatch(groups[0], groups[1], 1);
            list.ResourceBarrier(&[
                crate::host::transition(&self.mark, READ, WRITE),
                crate::host::transition(field, WRITE, READ),
            ]);
        }
        Some(Resource {
            resource: field.as_raw(),
            description: *description,
            state: FFX_COMPUTE_READ,
        })
    }
}

fn uav_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            // SAFETY: a borrowed pointer; the barrier never releases it.
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
}

/// An FfxApiResourceDescription of a 2D R16G16_FLOAT texture of `size`:
/// type, format, width, height, depth, mips, flags, usage.
fn ffx_description(size: [u32; 2]) -> [u32; 8] {
    const FFX_RESOURCE_TYPE_TEXTURE2D: u32 = 2;
    const FFX_SURFACE_FORMAT_R16G16_FLOAT: u32 = 18;
    const FFX_RESOURCE_USAGE_READ_ONLY: u32 = 0;
    [
        FFX_RESOURCE_TYPE_TEXTURE2D,
        FFX_SURFACE_FORMAT_R16G16_FLOAT,
        size[0],
        size[1],
        1,
        1,
        0,
        FFX_RESOURCE_USAGE_READ_ONLY,
    ]
}
