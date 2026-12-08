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
//! Optional scene tone, applied to the 3D picture before the interface goes
//! over (so the UI stays untouched): `VICTORY_SHARPEN`
//! (`0.0..=1.0`, dark-attenuated 5-tap CAS) and `VICTORY_SHADOW_LIFT`
//! (`0.0..=1.0`, night-gated shadow toe reading the ambient stand-in's gate,
//! which [`crate::ambient::night_gate_va`] exposes under
//! `VICTORY_AMBIENT_NIGHT=1`). Ported from lobomfz/VIctory-xmem #679.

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
#define RS "RootConstants(num32BitConstants=6, b0), DescriptorTable(SRV(t0, numDescriptors=2), visibility=SHADER_VISIBILITY_PIXEL), SRV(t2, visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"
Texture2D<float4> scene : register(t0);
Texture2D<float4> over : register(t1);
// The ambient stand-in's night gate (ambient.rs NIGHT_AT, x), or a zeroed buffer.
StructuredBuffer<float4> night : register(t2);
SamplerState smooth_ : register(s0);
cbuffer Params : register(b0) {
    float exposure_mul;
    float paper_white_nits;
    uint flags;
    // Scene-only tone (never the interface plane): 5-tap CAS strength and the
    // night-gated shadow toe; both 0 unless the matching VICTORY_ variable is set.
    float sharpen;
    float shadow_lift;
    uint tone;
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
/// The live exposure offset, applied to a scene colour as the pass presents it
/// (flags & 1: the scene is PQ (HDR10), so the exposure acts in linear light).
float3 applied(float3 rgb) {
    if ((flags & 1u) != 0u) {
        if (exposure_mul != 1.0) return linear_to_pq(pq_to_linear(rgb) * exposure_mul);
    } else if (exposure_mul != 1.0) {
        return pow(saturate(pow(max(rgb, 0.0), 2.2) * exposure_mul), 1.0 / 2.2);
    }
    return rgb;
}
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float4 s = scene.SampleLevel(smooth_, v.uv, 0);
    float3 c = applied(s.rgb);
    // Scene tone, before the interface goes over: UI-safe, as `scene` holds no
    // interface pixels (the interface is `over`). Both are opt-in and 0 by default.
    if (tone != 0u && sharpen > 0.0) {
        uint sw, sh;
        scene.GetDimensions(sw, sh);
        if (sw > 1 && sh > 1) {
            float2 px = float2(1.0 / sw, 1.0 / sh);
            float3 n = applied(scene.SampleLevel(smooth_, v.uv + float2(0.0, -px.y), 0).rgb);
            float3 so = applied(scene.SampleLevel(smooth_, v.uv + float2(0.0, px.y), 0).rgb);
            float3 e = applied(scene.SampleLevel(smooth_, v.uv + float2(px.x, 0.0), 0).rgb);
            float3 w = applied(scene.SampleLevel(smooth_, v.uv + float2(-px.x, 0.0), 0).rgb);
            float3 mn = min(c, min(min(n, so), min(e, w)));
            float3 mx = max(c, max(max(n, so), max(e, w)));
            float3 amp = sqrt(saturate(min(mn, 1.0 - mx) / max(mx, 1e-4)));
            float3 weight = amp * (-sharpen * 0.2);
            // Attenuate in deep shadows to avoid sharpening grain in dark areas.
            weight *= smoothstep(0.03, 0.12, dot(c, float3(0.2126, 0.7152, 0.0722)));
            c = saturate((c + (n + so + e + w) * weight) / (1.0 + 4.0 * weight));
        }
    }
    if (tone != 0u && shadow_lift > 0.0) {
        // After CAS, before the interface: pure black stays 0, highlights stay intact.
        float lift = shadow_lift * saturate(night[0].x);
        float l = dot(c, float3(0.2126, 0.7152, 0.0722));
        if (lift > 0.0 && l > 1e-5) c = saturate(c * (1.0 + lift * exp(-l / 0.14)));
    }
    // flags & 4: no interface plane (exposure adjustment of the picture alone).
    if ((flags & 4u) != 0u) return float4(c, 1);
    float4 o = over.SampleLevel(smooth_, v.uv, 0);
    float3 u = o.rgb;
    // flags & 2: the title's interface plane is SDR while the scene is PQ: its
    // SDR white goes where the paper white is on the HDR output.
    if ((flags & 2u) != 0u) {
        float alpha = saturate(o.a);
        float3 straight = saturate(u / max(alpha, 1e-6));
        float3 lin = mul(BT709_TO_BT2020, pow(straight, 2.2)) * paper_white_nits;
        u = linear_to_pq(lin) * alpha;
    }
    return float4(saturate(u + c * (1 - saturate(o.a))), 1);
}
"#;

/// Whether a non-zero live exposure offset is in effect
/// (`VICTORY_EXPOSURE`, set in the F1 menu's Post-Processing rows).
pub(crate) fn exposure_active() -> bool {
    crate::live::EXPOSURE.get().abs() > 1e-4
}

/// Parses a `0.0..=1.0` display tone strength (default `0.0` when unset,
/// non-positive, or invalid).
fn parse_strength(val: &str) -> f32 {
    val.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(0.0, |v| v.clamp(0.0, 1.0))
}

/// Optional 5-tap dark-attenuated Contrast Adaptive Sharpening on the 3D scene
/// plane only (`VICTORY_SHARPEN=0.0..=1.0`, default `0.0`). Never touches the
/// native UI overlay plane.
fn sharpen() -> f32 {
    static SHARP: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SHARP.get_or_init(|| {
        let s = parse_strength(&std::env::var("VICTORY_SHARPEN").unwrap_or_default());
        if s > 0.0 {
            tracing::info!(sharpen = s, "scene CAS sharpening active in display composer (VICTORY_SHARPEN)");
        }
        s
    })
}

/// Night-gated shadow toe on the scene plane (`VICTORY_SHADOW_LIFT=0.0..=1.0`,
/// default `0.0`): `gain = 1 + lift * night_gate * exp(-l / 0.14)`, after CAS.
/// The gate comes from the ambient stand-in (`VICTORY_AMBIENT_NIGHT=1`); with
/// it off the toe is a no-op, so a missing gate never brightens by itself.
fn shadow_lift() -> f32 {
    static LIFT: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *LIFT.get_or_init(|| {
        let v = parse_strength(&std::env::var("VICTORY_SHADOW_LIFT").unwrap_or_default());
        if v > 0.0 {
            tracing::info!(lift = v, "night-gated shadow toe active in display composer (VICTORY_SHADOW_LIFT)");
        }
        v
    })
}

/// A zeroed buffer the night gate's root view points at when the stand-in is
/// inactive (or its passes are not made yet), so the composer never binds a
/// null root descriptor and the gate reads as `0`.
fn zero_va(host: &Host) -> windows::core::Result<u64> {
    static ZERO: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    let buffer = ZERO
        .get_or_init(|| host.uav_buffer(256))
        .as_ref()
        .ok_or_else(windows::core::Error::empty)?;
    // SAFETY: a live buffer of ours.
    Ok(unsafe { buffer.GetGPUVirtualAddress() })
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
    /// Zeroed night gate for when the ambient stand-in has none.
    zero: u64,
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
                zero: zero_va(host)?,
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
        // flags: bit 0 the picture is PQ (HDR10), bit 1 the interface plane is
        // SDR (composed HDR10), bit 2 no interface plane (exposure alone).
        let hdr = crate::hdr::hdr_active();
        let mut flags = u32::from(hdr);
        if mode == Mode::Adjust {
            flags |= 4;
        } else if hdr {
            flags |= 2;
        }
        // Scene tone (CAS, night-gated shadow toe) runs only when a separate
        // interface plane is composed over the scene: UI-safe by construction.
        let tone = u32::from(mode == Mode::Compose);
        let constants = [
            crate::live::EXPOSURE.get().exp2().to_bits(),
            crate::hdr::paper_white().to_bits(),
            flags,
            sharpen().to_bits(),
            shadow_lift().to_bits(),
            tone,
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
            list.SetGraphicsRootShaderResourceView(2, crate::ambient::night_gate_va().unwrap_or(self.zero));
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
}

#[cfg(test)]
mod tone_tests {
    use super::*;

    #[test]
    fn strength_setting_parses_defaults_and_clamps() {
        assert_eq!(parse_strength(""), 0.0);
        assert_eq!(parse_strength("0"), 0.0);
        assert_eq!(parse_strength("-0.5"), 0.0);
        assert_eq!(parse_strength("NaN"), 0.0);
        assert_eq!(parse_strength("inf"), 0.0);
        assert_eq!(parse_strength("0.35"), 0.35);
        assert_eq!(parse_strength(" 0.6 "), 0.6);
        assert_eq!(parse_strength("2.5"), 1.0);
    }

    #[test]
    fn composer_shaders_compile_with_the_scene_tone() {
        compile(s!("vs"), s!("vs_5_1")).unwrap();
        compile(s!("ps"), s!("ps_5_1")).unwrap();
    }
}
