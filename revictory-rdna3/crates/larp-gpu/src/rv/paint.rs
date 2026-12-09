//! egui's meshes drawn with D3D12: one root signature and a pipeline per
//! target format, the textures egui asks for (its font atlas, updated in
//! parts) in a heap of views of our own, and the frame's vertices and
//! indices in an upload buffer of the presenter's list slot (a slot is used
//! again only once its last frame has finished on the card). Each mesh gets
//! the scissor of its clip rectangle; colours are premultiplied sRGB and are
//! blended as they are (gamma space, as egui expects), and turned to linear
//! light for a floating-point target.

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, ImageData, Primitive, Vertex};
use egui::{TextureId, TexturesDelta};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

use crate::host::{Host, transition};

/// Where a frame's work goes: the list it is recorded in, and what must
/// live until that list has run (the caller keeps it: `HostList::keep`, or
/// the frame generator's retiring).
pub(crate) struct Rec<'a> {
    pub(crate) list: &'a ID3D12GraphicsCommandList,
    pub(crate) kept: Vec<ID3D12Resource>,
}

impl Rec<'_> {
    fn keep(&mut self, resource: &ID3D12Resource) {
        self.kept.push(resource.clone());
    }
}

const SOURCE: &str = r#"
#define RS "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), RootConstants(num32BitConstants=4, b0), DescriptorTable(SRV(t0), visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, visibility=SHADER_VISIBILITY_PIXEL)"
cbuffer Screen : register(b0) { float2 size; uint linear_out; float pq_paper_white; };
static const float PQ_M1 = 0.1593017578125, PQ_M2 = 78.84375;
static const float PQ_C1 = 0.8359375, PQ_C2 = 18.8515625, PQ_C3 = 18.6875;
static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};
Texture2D<float4> image : register(t0);
SamplerState smooth_ : register(s0);
struct In { float2 at : POSITION; float2 uv : TEXCOORD0; float4 color : COLOR0; };
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; float4 color : COLOR0; };
[RootSignature(RS)]
V vs(In i) {
    V v;
    v.at = float4(i.at.x / size.x * 2.0 - 1.0, 1.0 - i.at.y / size.y * 2.0, 0.0, 1.0);
    v.uv = i.uv;
    v.color = i.color;
    return v;
}
float3 linear_from_gamma(float3 c) {
    return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float4 c = v.color * image.Sample(smooth_, v.uv);
    if (linear_out != 0 && c.a > 0.0) c.rgb = linear_from_gamma(saturate(c.rgb / c.a)) * c.a;
    // An HDR10 target (PQ, BT.2020), as larp's own panel draws on it
    // (`overlay.rs`): at paper white, not at the format's full 10,000 nits.
    if (pq_paper_white > 0.0 && c.a > 0.0) {
        float3 l = mul(BT709_TO_BT2020, pow(saturate(c.rgb / c.a), 2.2)) * (pq_paper_white / 10000.0);
        float3 q = pow(saturate(l), PQ_M1);
        c.rgb = pow((PQ_C1 + PQ_C2 * q) / (1 + PQ_C3 * q), PQ_M2) * c.a;
    }
    return c;
}
"#;

/// Views in our heap: egui's textures (it has one, the font atlas, unless
/// images are shown).
const VIEWS: u32 = 64;
/// Frames a freed texture's view waits before it is used again (frames
/// still in the air may draw with it).
const VIEW_REST: u64 = 16;

struct Texture {
    resource: ID3D12Resource,
    view: u32,
    size: [u32; 2],
}

/// The vertices and indices of a slot's last frame.
struct Upload {
    buffer: ID3D12Resource,
    data: *mut u8,
}

pub(crate) struct Painter {
    root: ID3D12RootSignature,
    vs: ID3DBlob,
    ps: ID3DBlob,
    pipelines: Vec<(DXGI_FORMAT, ID3D12PipelineState)>,
    heap: ID3D12DescriptorHeap,
    step: u32,
    textures: HashMap<TextureId, Texture>,
    free_views: Vec<u32>,
    resting: Vec<(u64, u32)>,
    next_view: u32,
    frame: u64,
}

// SAFETY: D3D12 objects are free-threaded; the mapped memory is only written
// under the presenter's lock.
unsafe impl Send for Painter {}

fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("overlay"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!(errors = %String::from_utf8_lossy(text), "overlay shader not compiled");
        }
        return Err(e);
    }
    code.ok_or_else(windows::core::Error::empty)
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob's own bytes, alive as long as it is.
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
}

/// Whether a target of this format holds linear light (egui's colours are
/// sRGB-encoded).
fn linear(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R11G11B10_FLOAT
    )
}

/// The size a target `width` x `height` is shown at, in the window's
/// pixels: the window's client area when it stretches the buffer to another
/// shape (a monitor wider or taller than the buffer, `planes::aspect_viewport`,
/// which then draws the title's picture narrower with bars beside it), else
/// the target's own. The overlay is laid out for this size and drawn onto
/// the whole target, so the window's stretch gives it back its shape while
/// it still reaches over the bars.
pub(crate) fn shown_size((width, height): (u32, u32)) -> [f32; 2] {
    match (crate::planes::aspect_viewport([width, height]), crate::host::shown_client_size()) {
        (Some(_), Some([w, h])) if w > 0 && h > 0 => [w as f32, h as f32],
        _ => [width as f32, height as f32],
    }
}

/// The scissor of a clip rectangle in points, in pixels of a target that
/// size shown `shown` large; `None` if nothing of it is on the target.
fn scissor(clip: egui::Rect, pixels_per_point: f32, (width, height): (u32, u32), shown: [f32; 2]) -> Option<RECT> {
    let (sx, sy) = (width as f32 / shown[0], height as f32 / shown[1]);
    let left = (clip.min.x * pixels_per_point * sx)
        .round()
        .clamp(0.0, width as f32) as i32;
    let top = (clip.min.y * pixels_per_point * sy)
        .round()
        .clamp(0.0, height as f32) as i32;
    let right = (clip.max.x * pixels_per_point * sx)
        .round()
        .clamp(0.0, width as f32) as i32;
    let bottom = (clip.max.y * pixels_per_point * sy)
        .round()
        .clamp(0.0, height as f32) as i32;
    (right > left && bottom > top).then_some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

impl Painter {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Painter> {
        let vs = compile(s!("vs"), s!("vs_5_1"))?;
        let ps = compile(s!("ps"), s!("ps_5_1"))?;
        // SAFETY: plain creations from valid descriptions.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes(&vs))?;
            let heap: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: VIEWS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?;
            let step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            Ok(Painter {
                root,
                vs,
                ps,
                pipelines: Vec::new(),
                heap,
                step,
                textures: HashMap::new(),
                free_views: Vec::new(),
                resting: Vec::new(),
                next_view: 0,
                frame: 0,
            })
        }
    }

    fn pipeline(
        &mut self,
        device: &ID3D12Device,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<ID3D12PipelineState> {
        if let Some((_, pso)) = self.pipelines.iter().find(|(f, _)| *f == format) {
            return Ok(pso.clone());
        }
        let elements = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE {
            // SAFETY: the blob's own bytes.
            pShaderBytecode: unsafe { b.GetBufferPointer() },
            BytecodeLength: unsafe { b.GetBufferSize() },
        };
        // SAFETY: descriptions of live objects, alive through the call.
        let pso: ID3D12PipelineState = unsafe {
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                VS: code(&self.vs),
                PS: code(&self.ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                InputLayout: D3D12_INPUT_LAYOUT_DESC {
                    pInputElementDescs: elements.as_ptr(),
                    NumElements: elements.len() as u32,
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            desc.RTVFormats[0] = format;
            // Premultiplied alpha.
            desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                LogicOpEnable: false.into(),
                SrcBlend: D3D12_BLEND_ONE,
                DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_INV_DEST_ALPHA,
                DestBlendAlpha: D3D12_BLEND_ONE,
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            device.CreateGraphicsPipelineState(&desc)?
        };
        self.pipelines.push((format, pso.clone()));
        Ok(pso)
    }

    fn take_view(&mut self) -> Option<u32> {
        let frame = self.frame;
        if let Some(i) = self
            .resting
            .iter()
            .position(|&(at, _)| frame >= at + VIEW_REST)
        {
            let (_, view) = self.resting.swap_remove(i);
            self.free_views.push(view);
        }
        if let Some(view) = self.free_views.pop() {
            return Some(view);
        }
        (self.next_view < VIEWS).then(|| {
            self.next_view += 1;
            self.next_view - 1
        })
    }

    fn cpu_view(&self, view: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: a plain query of our heap.
        let start = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + (view * self.step) as usize,
        }
    }

    fn gpu_view(&self, view: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        // SAFETY: a plain query of our heap.
        let start = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart() };
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + u64::from(view * self.step),
        }
    }

    /// Records egui's new and changed textures into `list` (before the
    /// frame's meshes draw with them).
    pub(crate) fn set_textures(&mut self, host: &Host, list: &mut Rec<'_>, delta: &TexturesDelta) {
        for (id, image) in &delta.set {
            if let Err(e) = self.set_texture(host, list, *id, image) {
                tracing::warn!(error = %e, ?id, "overlay: a texture not updated");
            }
        }
    }

    fn set_texture(
        &mut self,
        host: &Host,
        list: &mut Rec<'_>,
        id: TextureId,
        delta: &egui::epaint::ImageDelta,
    ) -> windows::core::Result<()> {
        let ImageData::Color(image) = &delta.image;
        let [w, h] = [image.size[0] as u32, image.size[1] as u32];
        if w == 0 || h == 0 {
            return Ok(());
        }
        let device = &host.device;
        let whole = delta.pos.is_none();
        let fresh = whole && self.textures.get(&id).is_none_or(|t| t.size != [w, h]);
        if fresh {
            if let Some(old) = self.textures.remove(&id) {
                list.keep(&old.resource);
                self.resting.push((self.frame, old.view));
            }
            let view = self.take_view().ok_or_else(windows::core::Error::empty)?;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(w),
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            let mut resource: Option<ID3D12Resource> = None;
            // SAFETY: plain creations; the view slot is ours and no frame in
            // the air reads it.
            unsafe {
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_DEFAULT,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut resource,
                )?;
                let resource = resource.ok_or_else(windows::core::Error::empty)?;
                let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MipLevels: 1,
                            ..Default::default()
                        },
                    },
                };
                device.CreateShaderResourceView(&resource, Some(&srv), self.cpu_view(view));
                self.textures.insert(
                    id,
                    Texture {
                        resource,
                        view,
                        size: [w, h],
                    },
                );
            }
        }
        let Some(texture) = self.textures.get(&id) else {
            return Ok(());
        };
        let [x, y] = delta.pos.map_or([0, 0], |p| [p[0] as u32, p[1] as u32]);
        if x + w > texture.size[0] || y + h > texture.size[1] {
            return Ok(());
        }
        let pitch = (w * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
        let size = u64::from(pitch) * u64::from(h);
        let (upload, data) = host
            .upload_buffer(crate::hostmem::Pool::Upload, size)
            .ok_or_else(windows::core::Error::empty)?;
        // SAFETY: a mapped buffer of `size` bytes; rows within it.
        unsafe {
            for (row, pixels) in image.pixels.chunks_exact(w as usize).enumerate() {
                let to = data.add(row * pitch as usize);
                std::ptr::copy_nonoverlapping(pixels.as_ptr().cast::<u8>(), to, w as usize * 4);
            }
        }
        list.keep(&upload);
        let l = list.list;
        // SAFETY: an open list and live resources; the region lies within
        // the texture.
        unsafe {
            if !fresh {
                l.ResourceBarrier(&[transition(
                    &texture.resource,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&upload),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: w,
                            Height: h,
                            Depth: 1,
                            RowPitch: pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texture.resource),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            l.CopyTextureRegion(&to, x, y, 0, &from, None);
            l.ResourceBarrier(&[transition(
                &texture.resource,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            )]);
        }
        Ok(())
    }

    /// Lets go of the textures egui freed (after the frame drew with them:
    /// `list` keeps them until it has run).
    pub(crate) fn free_textures(&mut self, list: &mut Rec<'_>, delta: &TexturesDelta) {
        for id in &delta.free {
            if let Some(old) = self.textures.remove(id) {
                list.keep(&old.resource);
                self.resting.push((self.frame, old.view));
            }
        }
    }

    /// Records `primitives` onto `target` (in the render target state, of
    /// that format and size, shown `shown` large: [`shown_size`]), in
    /// `list`, which is of presenter slot `slot`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &mut self,
        host: &Host,
        slot: usize,
        list: &mut Rec<'_>,
        target: &ID3D12Resource,
        format: DXGI_FORMAT,
        (width, height): (u32, u32),
        shown: [f32; 2],
        pixels_per_point: f32,
        primitives: &[ClippedPrimitive],
    ) -> windows::core::Result<()> {
        self.frame += 1;
        let meshes: Vec<(&egui::Rect, &egui::epaint::Mesh)> = primitives
            .iter()
            .filter_map(|p| match &p.primitive {
                Primitive::Mesh(mesh) if !mesh.indices.is_empty() => Some((&p.clip_rect, mesh)),
                _ => None,
            })
            .collect();
        if meshes.is_empty() {
            return Ok(());
        }
        let vertex_bytes: usize = meshes
            .iter()
            .map(|(_, m)| m.vertices.len() * size_of::<Vertex>())
            .sum();
        let index_bytes: usize = meshes.iter().map(|(_, m)| m.indices.len() * 4).sum();
        let need = (vertex_bytes.next_multiple_of(256) + index_bytes) as u64;
        // A buffer of its own each frame, kept by the list until it has run
        // (the presenter's lists are not tied to slots here).
        let _ = slot;
        let (buffer, data) = host
            .upload_buffer(crate::hostmem::Pool::Upload, need.max(256 << 10))
            .ok_or_else(windows::core::Error::empty)?;
        let upload = Upload { buffer, data };
        let pso = self.pipeline(&host.device, format)?;
        let index_at = vertex_bytes.next_multiple_of(256);
        // SAFETY: the slot's mapped buffer, which no frame in the air reads
        // (the slot's last list has finished), of at least `need` bytes.
        unsafe {
            let (mut v, mut i) = (0usize, index_at);
            for (_, mesh) in &meshes {
                let n = mesh.vertices.len() * size_of::<Vertex>();
                std::ptr::copy_nonoverlapping(
                    mesh.vertices.as_ptr().cast::<u8>(),
                    upload.data.add(v),
                    n,
                );
                v += n;
                let n = mesh.indices.len() * 4;
                std::ptr::copy_nonoverlapping(
                    mesh.indices.as_ptr().cast::<u8>(),
                    upload.data.add(i),
                    n,
                );
                i += n;
            }
        }
        list.keep(&upload.buffer);
        // The screen in points, as the layout was made: the vertex shader
        // maps it over the whole target, which squeezes it where the window
        // stretches the target.
        let points = [shown[0] / pixels_per_point, shown[1] / pixels_per_point];
        let constants = [
            points[0].to_bits(),
            points[1].to_bits(),
            u32::from(linear(format)),
            // HDR10: its paper white (as larp's panel, `overlay.rs`); 0: none.
            if format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active() {
                crate::hdr::paper_white().to_bits()
            } else {
                0
            },
        ];
        let l = list.list;
        // SAFETY: an open list; live resources it keeps; views made for
        // textures we hold.
        unsafe {
            let base = upload.buffer.GetGPUVirtualAddress();
            let rtv = host.rtv(0, Some(target), None);
            l.OMSetRenderTargets(1, Some(&rtv), false, None);
            l.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            l.SetGraphicsRootSignature(&self.root);
            l.SetPipelineState(&pso);
            l.SetGraphicsRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            l.IASetVertexBuffers(
                0,
                Some(&[D3D12_VERTEX_BUFFER_VIEW {
                    BufferLocation: base,
                    SizeInBytes: vertex_bytes as u32,
                    StrideInBytes: size_of::<Vertex>() as u32,
                }]),
            );
            l.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: base + index_at as u64,
                SizeInBytes: index_bytes as u32,
                Format: DXGI_FORMAT_R32_UINT,
            }));
            l.RSSetViewports(&[D3D12_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            let (mut first_vertex, mut first_index) = (0i32, 0u32);
            let mut bound: Option<u32> = None;
            for (clip, mesh) in &meshes {
                let count = mesh.indices.len() as u32;
                let texture = self.textures.get(&mesh.texture_id);
                if let (Some(rect), Some(texture)) =
                    (scissor(**clip, pixels_per_point, (width, height), shown), texture)
                {
                    if bound != Some(texture.view) {
                        l.SetGraphicsRootDescriptorTable(1, self.gpu_view(texture.view));
                        bound = Some(texture.view);
                    }
                    l.RSSetScissorRects(&[rect]);
                    l.DrawIndexedInstanced(count, 1, first_index, first_vertex, 0);
                }
                first_vertex += mesh.vertices.len() as i32;
                first_index += count;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The drawer's shader compiles (it is compiled only in game otherwise,
    /// and a failure there leaves the drawer undrawn).
    #[test]
    fn shader_compiles() {
        compile(s!("vs"), s!("vs_5_1")).expect("vs");
        compile(s!("ps"), s!("ps_5_1")).expect("ps");
    }
}
