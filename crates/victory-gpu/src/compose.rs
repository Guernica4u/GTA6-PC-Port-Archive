//! Two presented planes as one image: the console's display puts the second
//! (the interface) over the first (the scene), each scaled to the screen.
//! Grand Theft Auto VI presents so on Series S.
//!
//! From the codec-d/cool_fox fork (641835a4, 581b0cb9). Only with
//! `VICTORY_PLANES=1` ([`on`]); else the first plane is shown alone, as before.
//!
//! The same pass also applies the live exposure offset (`VICTORY_EXPOSURE`,
//! [`crate::live::EXPOSURE`]) to the finished picture, in SDR and in HDR10,
//! and converts the title's SDR interface plane to PQ when
//! [`crate::hdr::hdr_active`] presents HDR10. Ported from
//! gamingwithhomie/larp `dfb445b` (`crates/larp-gpu/src/planes.rs`) (GPL-3.0-or-later).
//!
//! And when the title's picture is HDR10 but the monitor is not in HDR mode
//! ([`crate::hdr::Plan::tonemap`]), it tone-maps the picture to SDR: BT.2020
//! to BT.709, white at the paper white, kept as it is up to a knee and rolled
//! off above it so that the monitor's peak (what the title tone-mapped to)
//! lands on SDR white, by the largest channel so hues are kept.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

use crate::host::Host;

/// What the pass draws.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The title's second (interface) plane over the first (scene).
    Compose,
    /// Only the first plane, with the live exposure applied to it.
    Adjust,
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), DescriptorTable(SRV(t0, numDescriptors=2), visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"
Texture2D<float4> scene : register(t0);
Texture2D<float4> over : register(t1);
SamplerState smooth_ : register(s0);
cbuffer Params : register(b0) {
    float exposure_mul;
    float paper_white_nits;
    uint flags;
    float peak_nits;
}
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; };
[RootSignature(RS)]
V vs(uint id : SV_VertexID) {
    V v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.at = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};
// BT.2100 PQ, nits to code values and back (ST 2084).
float3 pq_to_linear(float3 pq) {
    float3 p = pow(max(pq, 0.0), 1.0 / 78.84375);
    float3 num = max(p - 0.8359375, 0.0);
    float3 den = max(18.8515625 - 18.6875 * p, 1e-6);
    return pow(num / den, 1.0 / 0.1593017578125) * 10000.0;
}
float3 linear_to_pq(float3 nits) {
    float3 y = saturate(nits / 10000.0);
    float3 p = pow(y, 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}
static const float3x3 BT2020_TO_BT709 = {
     1.6604910, -0.5876411, -0.0728499,
    -0.1245505,  1.1328999, -0.0083494,
    -0.0181508, -0.1005789,  1.1187297,
};
// Where the tone curve leaves the picture as it is (SDR white = 1).
static const float KNEE = 0.75;
// A PQ colour as SDR (gamma 2.2 / BT.709): linear light relative to the paper
// white, as it is up to the knee and rolled off above it (extended Reinhard
// on what is past the knee, continuous in slope there) so that the monitor's
// peak lands on 1; by the largest channel, so hue and saturation are kept.
float3 sdr_from_pq(float3 pq, float gain) {
    float3 lin = max(mul(BT2020_TO_BT709, pq_to_linear(pq) * gain) / paper_white_nits, 0.0);
    float m = max(lin.r, max(lin.g, lin.b));
    if (m > KNEE) {
        float w = max((peak_nits / paper_white_nits - KNEE) / (1.0 - KNEE), 1.0);
        float x = (m - KNEE) / (1.0 - KNEE);
        float y = min(x * (1.0 + x / (w * w)) / (1.0 + x), 1.0);
        lin *= (KNEE + (1.0 - KNEE) * y) / m;
    }
    return pow(saturate(lin), 1.0 / 2.2);
}
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float4 s = scene.SampleLevel(smooth_, v.uv, 0);
    float3 c = s.rgb;
    // flags & 8: the scene is PQ (HDR10) but the output is SDR: tone-mapped,
    // with the exposure applied in linear light first.
    if ((flags & 8u) != 0u) {
        c = sdr_from_pq(c, exposure_mul);
    // flags & 1: the scene is PQ (HDR10); the exposure is applied in linear light.
    } else if ((flags & 1u) != 0u) {
        if (exposure_mul != 1.0) c = linear_to_pq(pq_to_linear(c) * exposure_mul);
    } else if (exposure_mul != 1.0) {
        c = pow(saturate(pow(max(c, 0.0), 2.2) * exposure_mul), 1.0 / 2.2);
    }
    // flags & 4: no interface plane (exposure adjustment of the picture alone).
    if ((flags & 4u) != 0u) return float4(c, 1);
    float4 o = over.SampleLevel(smooth_, v.uv, 0);
    float3 u = o.rgb;
    float alpha = saturate(o.a);
    // flags & 2: the title's interface plane is SDR while the scene is PQ: its
    // SDR white goes where the paper white is on the HDR output.
    if ((flags & 2u) != 0u) {
        float3 straight = saturate(u / max(alpha, 1e-6));
        float3 lin = mul(BT709_TO_BT2020, pow(straight, 2.2)) * paper_white_nits;
        u = linear_to_pq(lin) * alpha;
    // flags & 16: the interface plane is PQ while the output is SDR.
    } else if ((flags & 16u) != 0u) {
        float3 straight = saturate(u / max(alpha, 1e-6));
        u = sdr_from_pq(straight, 1.0) * alpha;
    }
    return float4(saturate(u + c * (1 - alpha)), 1);
}
"#;

/// The pass's flags: bit 0 the picture is PQ and shown in HDR10, bit 1 the
/// interface plane is SDR and goes onto HDR10, bit 2 no interface plane
/// (the picture alone), bit 3 the picture is PQ and shown in SDR (tone-mapped),
/// bit 4 the interface plane is PQ and shown in SDR. Pure, for the test.
fn flags(mode: Mode, plan: crate::hdr::Plan, interface: crate::hdr::Encoding) -> u32 {
    use crate::hdr::Encoding;
    let mut flags = u32::from(plan.hdr) | (u32::from(plan.tonemap) << 3);
    if mode == Mode::Adjust {
        flags |= 4;
    } else if plan.hdr && interface == Encoding::Sdr {
        flags |= 2;
    } else if !plan.hdr && interface == Encoding::Pq {
        flags |= 16;
    }
    flags
}

/// Whether a non-zero live exposure offset is in effect
/// (`VICTORY_EXPOSURE`, set in the F1 menu's Post-Processing rows).
pub(crate) fn exposure_active() -> bool {
    crate::live::EXPOSURE.get().abs() > 1e-4
}


/// Whether a second presented plane is composed over the first
/// (`VICTORY_PLANES`; on by default, `0` turns it off). It acts only when
/// the title presents a second plane (the Series S profile does; Series X
/// presents one), so the default costs nothing elsewhere.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PLANES").is_none_or(|v| v != "0"))
}

pub(crate) struct Composer {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    views: Vec<ID3D12DescriptorHeap>,
    step: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Composer {}
// SAFETY: as above.
unsafe impl Sync for Composer {}

fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out pointer is
    // ours.
    unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("compose"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            None,
        )?;
    }
    code.ok_or_else(windows::core::Error::empty)
}

impl Composer {
    pub(crate) fn new(host: &Host, format: DXGI_FORMAT) -> windows::core::Result<Self> {
        let (vs, ps) = (
            compile(s!("vs"), s!("vs_5_1"))?,
            compile(s!("ps"), s!("ps_5_1"))?,
        );
        // SAFETY: the blobs' own bytes, alive through the calls.
        unsafe {
            let bytes = |b: &ID3DBlob| {
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())
            };
            let device = &host.device;
            crate::pipeline::samplers::know_own(device, bytes(&vs));
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes(&vs))?;
            let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE {
                pShaderBytecode: b.GetBufferPointer(),
                BytecodeLength: b.GetBufferSize(),
            };
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs),
                PS: code(&ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    ..Default::default()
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
            desc.BlendState.RenderTarget[0].RenderTargetWriteMask =
                D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
            let pso = device.CreateGraphicsPipelineState(&desc)?;
            Ok(Composer {
                root,
                pso,
                views: Vec::new(),
                step: device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
            })
        }
    }

    /// Each presenter command-list slot owns its own pair of SRVs. The swap
    /// chain may have several outstanding presents; the slot is selected by
    /// the completion fence, and its descriptors are only overwritten on reuse.
    #[allow(clippy::too_many_arguments)] // the pass's own arguments
    pub(crate) fn record(
        &mut self,
        host: &Host,
        slot: usize,
        list: &ID3D12GraphicsCommandList,
        planes: [(&ID3D12Resource, DXGI_FORMAT); 2],
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        at: (u32, u32),
        mode: Mode,
        plan: crate::hdr::Plan,
    ) -> windows::core::Result<()> {
        while self.views.len() <= slot {
            let heap = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: 2,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })?
            };
            self.views.push(heap);
        }
        let views = &self.views[slot];
        let constants = [
            crate::live::EXPOSURE.get().exp2().to_bits(),
            crate::hdr::paper_white().to_bits(),
            flags(mode, plan, crate::hdr::interface_encoding()),
            crate::hdr::display_info().map_or(1000.0, |lum| lum[1]).to_bits(),
        ];
        // SAFETY: an open list; the views are made in slots no frame in flight
        // reads; live textures.
        unsafe {
            let (cpu, gpu) = (
                views.GetCPUDescriptorHandleForHeapStart(),
                views.GetGPUDescriptorHandleForHeapStart(),
            );
            for (i, plane) in planes.iter().enumerate() {
                let desc_at = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: cpu.ptr + (i * self.step as usize),
                };
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: plane.1,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MipLevels: 1,
                            ..Default::default()
                        },
                    },
                };
                host.device
                    .CreateShaderResourceView(Some(plane.0), Some(&desc), desc_at);
            }
            let rtv = host.rtv(Some(back), None);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.SetDescriptorHeaps(&[Some(views.clone())]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetPipelineState(&self.pso);
            list.SetGraphicsRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
            list.SetGraphicsRootDescriptorTable(1, gpu);
            list.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            );
            list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: at.0 as f32,
                TopLeftY: at.1 as f32,
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            list.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
                left: at.0 as i32,
                top: at.1 as i32,
                right: (at.0 + width) as i32,
                bottom: (at.1 + height) as i32,
            }]);
            list.DrawInstanced(3, 1, 0, 0);
        }
        Ok(())
    }
}

/// Select a legal float-sampled view of a display plane, preserving a typed
/// resource's format. Typeless resources use the corresponding display type.
pub(crate) fn view(d: &D3D12_RESOURCE_DESC) -> Option<DXGI_FORMAT> {
    if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || d.DepthOrArraySize != 1
        || d.SampleDesc.Count != 1
        || d.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
    {
        return None;
    }
    match d.Format.0 {
        9 => Some(DXGI_FORMAT_R16G16B16A16_FLOAT),
        23 => Some(DXGI_FORMAT_R10G10B10A2_UNORM),
        27 => Some(DXGI_FORMAT_R8G8B8A8_UNORM),
        90 => Some(DXGI_FORMAT_B8G8R8A8_UNORM),
        10 | 11 | 13 | 24 | 26 | 28 | 29 | 31 | 67 | 87 | 91 => Some(d.Format),
        _ => None,
    }
}

#[cfg(test)]
mod pass_tests {
    use super::*;
    use crate::hdr::{Encoding, Plan};

    #[test]
    fn the_pass_compiles() {
        // FXC, no device needed: the HLSL above (tone mapping included) is valid.
        compile(s!("vs"), s!("vs_5_1")).expect("vertex shader");
        compile(s!("ps"), s!("ps_5_1")).expect("pixel shader");
    }

    #[test]
    fn flags_for_each_way_a_frame_is_shown() {
        let sdr = Plan::default();
        let hdr = Plan { hdr: true, tonemap: false };
        let tonemapped = Plan { hdr: false, tonemap: true };
        // SDR and HDR10 as before this fork's HDR work.
        assert_eq!(flags(Mode::Compose, sdr, Encoding::Sdr), 0);
        assert_eq!(flags(Mode::Adjust, sdr, Encoding::Sdr), 4);
        assert_eq!(flags(Mode::Compose, hdr, Encoding::Sdr), 1 | 2);
        assert_eq!(flags(Mode::Adjust, hdr, Encoding::Sdr), 1 | 4);
        // A PQ interface plane goes onto HDR10 as it is.
        assert_eq!(flags(Mode::Compose, hdr, Encoding::Pq), 1);
        // A PQ picture on an SDR monitor: tone-mapped, and a PQ interface too.
        assert_eq!(flags(Mode::Adjust, tonemapped, Encoding::Sdr), 8 | 4);
        assert_eq!(flags(Mode::Compose, tonemapped, Encoding::Sdr), 8);
        assert_eq!(flags(Mode::Compose, tonemapped, Encoding::Pq), 8 | 16);
    }
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests {
    use super::*;

    #[test]
    fn composes_scaled_premultiplied_plane_on_gpu() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipping display-plane readback: no D3D12 device");
            return;
        };
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let mut compositor = Composer::new(host, format).unwrap();
        let list = host.new_list().unwrap();
        let texture = |width: u64| -> ID3D12Resource {
            let mut resource = None;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            unsafe {
                host.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES {
                            Type: D3D12_HEAP_TYPE_DEFAULT,
                            ..Default::default()
                        },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        None,
                        &mut resource,
                    )
                    .unwrap()
            };
            resource.unwrap()
        };
        // A half-red base at one resolution. The overlay at output resolution
        // contains transparent, half-opaque green and fully opaque blue pixels.
        let base = texture(1);
        let overlay = texture(3);
        let output = texture(3);
        let target = D3D12_RESOURCE_STATE_RENDER_TARGET;
        let read = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        let cmds = &list.list;
        unsafe {
            cmds.ClearRenderTargetView(host.rtv(Some(&base), None), &[0.5, 0.0, 0.0, 1.0], None);
            let overlay_rtv = host.rtv(Some(&overlay), None);
            let colors = [
                [0.0, 0.0, 0.0, 0.0],
                [0.0, 0.5, 0.0, 0.5],
                [0.0, 0.0, 1.0, 1.0],
            ];
            for (i, color) in colors.iter().enumerate() {
                let rect = windows::Win32::Foundation::RECT {
                    left: i as i32,
                    right: i as i32 + 1,
                    top: 0,
                    bottom: 1,
                };
                cmds.ClearRenderTargetView(overlay_rtv, color, Some(&[rect]));
            }
            cmds.ResourceBarrier(&[
                crate::host::transition(&base, target, read),
                crate::host::transition(&overlay, target, read),
            ]);
            compositor
                .record(
                    host,
                    0,
                    cmds,
                    [(&base, format), (&overlay, format)],
                    &output,
                    (3, 1),
                    (0, 0),
                    Mode::Compose,
                    crate::hdr::Plan::default(),
                )
                .unwrap();
            cmds.ResourceBarrier(&[crate::host::transition(
                &output,
                target,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let (buffer, footprint) =
                crate::capture::read_back(&host.device, cmds, &output).unwrap();
            list.close();
            host.execute(&[&list]);
            host.device.GetDeviceRemovedReason().unwrap();
            let mut mapped = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut mapped)).unwrap();
            let start = mapped.cast::<u8>().add(footprint.Offset as usize);
            let pixels: [u8; 12] = std::slice::from_raw_parts(start, 12).try_into().unwrap();
            buffer.Unmap(0, None);
            for (actual, expected) in pixels
                .iter()
                .zip([128, 0, 0, 255, 64, 128, 0, 255, 0, 0, 255, 255])
            {
                assert!(
                    actual.abs_diff(expected) <= 1,
                    "unexpected composite {pixels:?}"
                );
            }
            eprintln!("D3D12 display-plane readback RGBA: {pixels:?}");
        }
    }

    /// The shader's PQ to SDR tone mapping, on the CPU (BT.2100 PQ; the same
    /// matrix, knee and curve).
    fn sdr_from_pq_reference(pq: [f32; 3], paper: f32, peak: f32) -> [f32; 3] {
        let nits = |e: f32| {
            let p = e.max(0.0).powf(1.0 / 78.843_75);
            let num = (p - 0.835_937_5).max(0.0);
            let den = (18.851_563 - 18.6875 * p).max(1e-6);
            (num / den).powf(1.0 / 0.159_301_76) * 10_000.0
        };
        let m = [
            [1.660_491, -0.587_641_1, -0.072_849_9],
            [-0.124_550_5, 1.132_899_9, -0.008_349_4],
            [-0.018_150_8, -0.100_578_9, 1.118_729_7],
        ];
        let n = pq.map(nits);
        let mut lin: [f32; 3] =
            std::array::from_fn(|i| ((m[i][0] * n[0] + m[i][1] * n[1] + m[i][2] * n[2]) / paper).max(0.0));
        let top = lin[0].max(lin[1]).max(lin[2]);
        let knee = 0.75;
        if top > knee {
            let w = ((peak / paper - knee) / (1.0 - knee)).max(1.0);
            let x = (top - knee) / (1.0 - knee);
            let y = (x * (1.0 + x / (w * w)) / (1.0 + x)).min(1.0);
            let scale = (knee + (1.0 - knee) * y) / top;
            lin = lin.map(|v| v * scale);
        }
        lin.map(|v| v.clamp(0.0, 1.0).powf(1.0 / 2.2))
    }

    /// Nits as a PQ code value (BT.2100).
    fn pq_from_nits(nits: f32) -> f32 {
        let p = (nits / 10_000.0).clamp(0.0, 1.0).powf(0.159_301_76);
        ((0.835_937_5 + 18.851_563 * p) / (1.0 + 18.6875 * p)).powf(78.843_75)
    }

    #[test]
    fn tone_maps_a_pq_picture_to_sdr_on_gpu() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipping HDR tone-map readback: no D3D12 device");
            return;
        };
        let format = DXGI_FORMAT_R10G10B10A2_UNORM;
        let mut compositor = Composer::new(host, format).unwrap();
        let list = host.new_list().unwrap();
        let texture = |width: u64| -> ID3D12Resource {
            let mut resource = None;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ..Default::default()
            };
            unsafe {
                host.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        None,
                        &mut resource,
                    )
                    .unwrap()
            };
            resource.unwrap()
        };
        // Grey under the knee, grey at the paper white, grey at the peak, far
        // above it, and a saturated BT.2020 red: what a title's HDR10 picture
        // holds, as PQ code values (10-bit, as the texture keeps them).
        let paper = crate::hdr::paper_white();
        let peak = crate::hdr::display_info().map_or(1000.0, |lum| lum[1]);
        let ten_bit = |v: f32| (v * 1023.0).round() / 1023.0;
        let grey = |nits: f32| [ten_bit(pq_from_nits(nits)); 3];
        let colours = [
            grey(paper * 0.4),
            grey(paper),
            grey(peak),
            grey(4.0 * peak),
            [ten_bit(pq_from_nits(400.0)), ten_bit(pq_from_nits(20.0)), ten_bit(pq_from_nits(5.0))],
        ];
        let base = texture(colours.len() as u64);
        let output = texture(colours.len() as u64);
        let target = D3D12_RESOURCE_STATE_RENDER_TARGET;
        let read = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        let cmds = &list.list;
        unsafe {
            let base_rtv = host.rtv(Some(&base), None);
            for (i, c) in colours.iter().enumerate() {
                let rect = windows::Win32::Foundation::RECT {
                    left: i as i32,
                    right: i as i32 + 1,
                    top: 0,
                    bottom: 1,
                };
                cmds.ClearRenderTargetView(base_rtv, &[c[0], c[1], c[2], 1.0], Some(&[rect]));
            }
            cmds.ResourceBarrier(&[crate::host::transition(&base, target, read)]);
            compositor
                .record(
                    host,
                    0,
                    cmds,
                    [(&base, format), (&base, format)],
                    &output,
                    (colours.len() as u32, 1),
                    (0, 0),
                    Mode::Adjust,
                    crate::hdr::Plan { hdr: false, tonemap: true },
                )
                .unwrap();
            cmds.ResourceBarrier(&[crate::host::transition(
                &output,
                target,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let (buffer, footprint) =
                crate::capture::read_back(&host.device, cmds, &output).unwrap();
            list.close();
            host.execute(&[&list]);
            host.device.GetDeviceRemovedReason().unwrap();
            let mut mapped = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut mapped)).unwrap();
            let start = mapped.cast::<u8>().add(footprint.Offset as usize);
            let words: Vec<u32> = std::slice::from_raw_parts(start.cast::<u32>(), colours.len()).to_vec();
            buffer.Unmap(0, None);
            let exposure = crate::live::EXPOSURE.get().exp2();
            for (i, (word, pq)) in words.iter().zip(colours).enumerate() {
                let got = [word & 0x3ff, (word >> 10) & 0x3ff, (word >> 20) & 0x3ff].map(|v| v as f32 / 1023.0);
                let nits_scaled = pq.map(|e| {
                    // (The live exposure, if a saved menu setting holds one.)
                    let p = e.max(0.0).powf(1.0 / 78.843_75);
                    let n = ((p - 0.835_937_5).max(0.0) / (18.851_563 - 18.6875 * p).max(1e-6))
                        .powf(1.0 / 0.159_301_76)
                        * 10_000.0;
                    pq_from_nits(n * exposure)
                });
                let want = sdr_from_pq_reference(nits_scaled, paper, peak);
                for c in 0..3 {
                    assert!(
                        (got[c] - want[c]).abs() <= 2.5 / 1023.0,
                        "pixel {i} channel {c}: got {got:?}, want {want:?}"
                    );
                }
                eprintln!("tone-mapped pixel {i}: {got:?} (reference {want:?})");
            }
            // What the curve is for: below the knee untouched, the paper
            // white still bright, the peak at white, nothing past it, hue kept.
            let at = |i: usize| [words[i] & 0x3ff, (words[i] >> 10) & 0x3ff, (words[i] >> 20) & 0x3ff];
            if exposure == 1.0 {
                assert!(at(1)[0] > 900, "paper white stays bright: {:?}", at(1));
                assert!(at(2)[0] >= 1021, "the peak lands on white: {:?}", at(2));
                assert_eq!(at(3), [1023, 1023, 1023]);
                let red = at(4);
                assert!(red[0] > red[1] && red[1] >= red[2], "a red stays red: {red:?}");
            }
        }
    }
}
