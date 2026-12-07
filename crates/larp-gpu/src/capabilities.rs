//! A hardware and capability report for support: the host adapter, the
//! D3D12 feature tiers it reports, the Agility SDK runtime in use and the
//! upscaler/frame-generation libraries beside `larp.exe`.
//!
//! `larp gpu-report` prints [`Capabilities`] as Markdown, or as one JSON
//! object with `--json`. Everything here is read-only: a bare D3D12 device
//! (no swap chain, no window, no queues), registry reads, and the
//! `VS_FIXEDFILEINFO` of library files. NGX and FidelityFX are never
//! initialised; only their files are named.
//!
//! The output is deterministic: no timestamps, and every list has a fixed
//! order, so two reports from the same machine can be compared directly.
//! Absolute paths are not part of the data; [`redact`] is applied to every
//! free-form string as well (usernames in paths become `<user>`, the machine
//! name and domain become `<host>`/`<domain>`).
//!
//! This is a diagnostic report, not an acceptance gate: missing capabilities
//! are WARN/FAIL lines and the command still exits 0. The runtime DXR
//! fail-fast policy belongs to #1830, not to this module.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1,
    D3D_FEATURE_LEVEL_12_2,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

/// The version of the report's layout: bump when a field is removed or its
/// meaning changes. Fields may be added without a bump.
pub const SCHEMA: u64 = 1;

/// The SDK version of the Agility runtime Windows is asked for, and where
/// that decision came from. Built by `apps/larp/src/agility.rs` (which owns
/// the data exports) and read back for the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgilityRuntime {
    /// `D3D12SDKVersion`: what `d3d12.dll` reads when it loads.
    pub requested_sdk_version: u32,
    /// The SDK version of the system's own `D3D12Core.dll`.
    pub system_sdk_version: u32,
    /// Why that runtime was chosen, without absolute paths.
    pub source: String,
}

/// Windows and the process, as reported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OsInfo {
    /// E.g. `Windows 11 Pro`.
    pub name: String,
    /// E.g. `25H2`, if the system names one.
    pub display_version: Option<String>,
    /// Major build number, e.g. `26200`.
    pub build: Option<String>,
    /// Update build revision (`UBR`), e.g. `9711`.
    pub ubr: Option<u32>,
    /// The process' architecture (`x86_64`).
    pub arch: &'static str,
}

/// The physical adapter the D3D12 device was made on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdapterInfo {
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub subsystem_id: u32,
    pub revision: u32,
    pub luid_high: u32,
    pub luid_low: u32,
    pub dedicated_video_memory: u64,
    pub dedicated_system_memory: u64,
    pub shared_system_memory: u64,
    /// The driver package (UMD) version, four dotted components.
    pub driver_version: Option<String>,
    /// The adapter's `DriverDateData`, as `YYYY-MM-DD`.
    pub driver_date: Option<String>,
    /// NVAPI's CPU-visible video memory (the BAR1 aperture), read only.
    pub bar1_bytes: Option<u64>,
}

/// The D3D12 feature tiers and options the device reports. Tier numbers are
/// D3D12's own values (`D3D12_RAYTRACING_TIER_1_1` is 11, and so on).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Features {
    /// `11_0`, `11_1`, `12_0`, `12_1` or `12_2`.
    pub feature_level: String,
    /// `HighestShaderModel`: 96 is 6.0, 107 would be 6.11.
    pub shader_model: Option<u32>,
    pub resource_binding_tier: u32,
    pub tiled_resources_tier: u32,
    pub resource_heap_tier: u32,
    pub conservative_rasterization_tier: u32,
    pub raytracing_tier: u32,
    pub render_passes_tier: u32,
    pub mesh_shader_tier: u32,
    pub sampler_feedback_tier: u32,
    pub wave_mma_tier: u32,
    pub variable_shading_rate_tier: u32,
    pub view_instancing_tier: u32,
    pub programmable_sample_positions_tier: u32,
    pub cross_node_sharing_tier: u32,
    pub work_graphs_tier: u32,
    pub enhanced_barriers: bool,
    pub relaxed_format_casting: bool,
    pub gpu_upload_heap: bool,
    pub barycentrics: bool,
    pub wave_lane_min: u32,
    pub wave_lane_max: u32,
    pub int64_shader_ops: bool,
    pub native_16_bit_shader_ops: bool,
    pub uma: bool,
    pub tile_based_renderer: bool,
    pub max_gpu_va_bits_per_resource: u32,
    pub max_gpu_va_bits_per_process: u32,
}

/// Whether an optional library file could be inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryStatus {
    /// The file was found and read; `version` says whether it has a version
    /// resource.
    Found,
    /// The file is present but could not be read (locked, denied, or not a
    /// file), so its version is unknown.
    Unreadable,
    /// No such file in any folder searched.
    Missing,
}

/// One file an upscaler or frame generator loads. `location` is a folder
/// relative to the executable (`""` for the executable's own folder), never
/// an absolute path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryInfo {
    /// What the file is for.
    pub library: &'static str,
    /// The file name only.
    pub file: &'static str,
    /// Whether the file was found/read, present but unreadable, or missing.
    pub status: LibraryStatus,
    /// The folder it was found in, relative to the executable; `None` where
    /// it was not found.
    pub location: Option<String>,
    /// The file's `VS_FIXEDFILEINFO` version.
    pub version: Option<[u16; 4]>,
}

/// Another hardware adapter on a multi-GPU system, named so a report from a
/// hybrid machine is not mistaken for a single-GPU one. Only the adapter the
/// D3D12 device was made on is probed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterSummary {
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
}

/// A WARN/FAIL-style line for triage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// `fail`, `warn` or `info`.
    pub level: &'static str,
    pub text: String,
}

/// Everything `larp gpu-report` prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub larp_version: &'static str,
    pub os: OsInfo,
    pub adapter: Option<AdapterInfo>,
    pub features: Option<Features>,
    pub agility: Option<AgilityRuntime>,
    /// The version of `D3D12\D3D12Core.dll` beside the executable.
    pub agility_core_version: Option<[u16; 4]>,
    pub libraries: Vec<LibraryInfo>,
    /// Hardware adapters D3D12 could see beside the selected one (hybrid
    /// laptops and desktops with an iGPU); empty on a single-adapter system.
    pub other_adapters: Vec<AdapterSummary>,
    pub diagnostics: Vec<Diagnostic>,
    /// Why no device could be made (`None` on success).
    pub device_error: Option<String>,
}

impl Capabilities {
    /// Probes this machine. A failed device query is reported in
    /// [`Capabilities::device_error`], not returned as an error: the report
    /// still says what the machine and its files look like.
    pub fn collect(agility: Option<AgilityRuntime>) -> Self {
        let (adapter, features, other_adapters, device_error) = match open_device() {
            Ok((device, desc, adapter3, other_adapters)) => {
                let adapter = adapter_info(&device, &desc, adapter3.as_ref());
                let features = Features::query(&device);
                (Some(adapter), Some(features), other_adapters, None)
            }
            Err(error) => (None, None, Vec::new(), Some(error)),
        };
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let agility_core_version = exe_dir
            .as_ref()
            .and_then(|dir| std::fs::read(dir.join("D3D12").join("D3D12Core.dll")).ok())
            .and_then(|bytes| crate::dlssfg::file_version(&bytes));
        let libraries = libraries_beside(exe_dir.as_deref());
        let diagnostics = diagnostics(adapter.as_ref(), features.as_ref(), agility.as_ref(), &libraries, device_error.as_deref());
        Self {
            larp_version: env!("CARGO_PKG_VERSION"),
            os: os_info(),
            adapter,
            features,
            agility,
            agility_core_version,
            libraries,
            other_adapters,
            diagnostics,
            device_error,
        }
    }

    /// The report as Markdown, ending in a newline.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# larp GPU report\n\n");
        out.push_str(&format!("- **larp**: {}\n", self.larp_version));
        out.push_str(&format!("- **OS**: {}\n", self.os_name()));
        if self.device_error.is_some() {
            out.push_str("- **Host device**: not available (see Diagnostics)\n");
        } else {
            out.push_str("- **Host device**: D3D12 device created\n");
        }
        out.push_str(
            "- **Scope**: diagnostic report only; missing capabilities are listed, not enforced. \
             The DXR fail-fast policy is #1830's, not this command's.\n",
        );
        out.push_str("\n## Adapter\n\n");
        match &self.adapter {
            Some(adapter) => {
                out.push_str("| Field | Value |\n|---|---|\n");
                row(&mut out, "Description", &adapter.description);
                row(&mut out, "Vendor ID", &format!("{:#06x}", adapter.vendor_id));
                row(&mut out, "Device ID", &format!("{:#06x}", adapter.device_id));
                row(&mut out, "Subsystem ID", &format!("{:#010x}", adapter.subsystem_id));
                row(&mut out, "Revision", &format!("{}", adapter.revision));
                row(&mut out, "LUID", &format!("{:08x}:{:08x}", adapter.luid_high, adapter.luid_low));
                row(&mut out, "Dedicated VRAM", &size_text(adapter.dedicated_video_memory));
                row(&mut out, "Dedicated system memory", &size_text(adapter.dedicated_system_memory));
                row(&mut out, "Shared system memory", &size_text(adapter.shared_system_memory));
                row(&mut out, "Driver version", adapter.driver_version.as_deref().unwrap_or("not available"));
                row(&mut out, "Driver date", adapter.driver_date.as_deref().unwrap_or("not available"));
                match adapter.bar1_bytes {
                    Some(bytes) => row(&mut out, "BAR1 (CPU-visible VRAM, NVAPI)", &size_text(bytes)),
                    None => row(&mut out, "BAR1 (CPU-visible VRAM, NVAPI)", "not reported"),
                }
                if !self.other_adapters.is_empty() {
                    out.push_str("\nOther hardware adapters seen (not queried; the report names the adapter the D3D12 device was made on):\n\n");
                    for other in &self.other_adapters {
                        out.push_str(&format!(
                            "- {} ({:#06x}:{:#06x})\n",
                            redact(&other.description),
                            other.vendor_id,
                            other.device_id
                        ));
                    }
                }
            }
            None => out.push_str("(no adapter was queried)\n"),
        }
        out.push_str("\n## D3D12 features\n\n");
        match &self.features {
            Some(f) => {
                out.push_str("| Feature | Value |\n|---|---|\n");
                row(&mut out, "Feature level", &f.feature_level);
                row(&mut out, "Highest shader model", &f.shader_model_text());
                row(&mut out, "Resource binding tier", &f.resource_binding_tier.to_string());
                row(&mut out, "Tiled resources tier", &plain_tier_text(f.tiled_resources_tier));
                row(&mut out, "Resource heap tier", &f.resource_heap_tier.to_string());
                row(&mut out, "Raytracing tier (DXR)", &tier_text(f.raytracing_tier));
                row(&mut out, "Mesh shader tier", &tier_text(f.mesh_shader_tier));
                row(&mut out, "Sampler feedback tier", &decimal_tier_text(f.sampler_feedback_tier));
                row(&mut out, "Wave MMA tier", &tier_text(f.wave_mma_tier));
                row(&mut out, "Variable shading rate tier", &f.variable_shading_rate_tier.to_string());
                row(&mut out, "Render passes tier", &f.render_passes_tier.to_string());
                row(&mut out, "Conservative rasterization tier", &f.conservative_rasterization_tier.to_string());
                row(&mut out, "View instancing tier", &f.view_instancing_tier.to_string());
                row(&mut out, "Programmable sample positions tier", &f.programmable_sample_positions_tier.to_string());
                row(&mut out, "Cross-node sharing tier", &f.cross_node_sharing_tier.to_string());
                row(&mut out, "Work graphs tier", &tier_text(f.work_graphs_tier));
                row(&mut out, "Enhanced barriers", &yes_no(f.enhanced_barriers));
                row(&mut out, "Relaxed format casting", &yes_no(f.relaxed_format_casting));
                row(&mut out, "GPU upload heap", &yes_no(f.gpu_upload_heap));
                row(&mut out, "Barycentrics", &yes_no(f.barycentrics));
                row(
                    &mut out,
                    "Wave lanes (min..max)",
                    &format!("{}..{}", f.wave_lane_min, f.wave_lane_max),
                );
                row(&mut out, "64-bit shader ops", &yes_no(f.int64_shader_ops));
                row(&mut out, "16-bit shader ops", &yes_no(f.native_16_bit_shader_ops));
                row(&mut out, "UMA / tile-based renderer", &format!("{} / {}", yes_no(f.uma), yes_no(f.tile_based_renderer)));
                row(&mut out, "GPU virtual address bits (resource / process)", &format!("{} / {}", f.max_gpu_va_bits_per_resource, f.max_gpu_va_bits_per_process));
            }
            None => out.push_str("(no device was queried)\n"),
        }
        out.push_str("\n## Agility SDK\n\n");
        match &self.agility {
            Some(agility) => {
                out.push_str("| Field | Value |\n|---|---|\n");
                row(&mut out, "Requested SDK version", &agility.requested_sdk_version.to_string());
                row(&mut out, "System runtime SDK version", &agility.system_sdk_version.to_string());
                row(&mut out, "Runtime source", &agility.source);
                row(
                    &mut out,
                    "D3D12\\D3D12Core.dll beside larp.exe",
                    &self.agility_core_version.map(version_text).unwrap_or_else(|| "absent".to_owned()),
                );
            }
            None => out.push_str("(the runtime choice was not recorded)\n"),
        }
        out.push_str("\n## Upscaler and frame-generation libraries\n\n");
        out.push_str("| Library | File | Status | Location | Version |\n|---|---|---|---|---|\n");
        if self.libraries.is_empty() {
            out.push_str("| (none looked for) | | | | |\n");
        }
        for library in &self.libraries {
            let (status, location, version) = match library.status {
                LibraryStatus::Found => (
                    "found",
                    library.location.as_deref().unwrap_or("beside larp.exe"),
                    library
                        .version
                        .map(version_text)
                        .unwrap_or_else(|| "no version resource".to_owned()),
                ),
                LibraryStatus::Unreadable => (
                    "unreadable",
                    library.location.as_deref().unwrap_or("present"),
                    "not inspected".to_owned(),
                ),
                LibraryStatus::Missing => ("missing", "-", "-".to_owned()),
            };
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                cell(library.library),
                cell(library.file),
                status,
                cell(location),
                cell(&version)
            ));
        }
        out.push_str("\n## Diagnostics\n\n");
        if self.diagnostics.is_empty() {
            out.push_str("No warnings: the capabilities the layer needs are present.\n");
        } else {
            for diagnostic in &self.diagnostics {
                out.push_str(&format!(
                    "- **{}**: {}\n",
                    diagnostic.level.to_ascii_uppercase(),
                    redact(&diagnostic.text)
                ));
            }
        }
        out
    }

    /// The report as one JSON object, ending in a newline.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        let fields = vec![
            ("schema", Json::Num(SCHEMA)),
            ("generator", Json::Str("larp gpu-report".to_owned())),
            (
                "note",
                Json::Str(
                    "diagnostic report only; missing capabilities are listed, not enforced (#1830 owns the DXR fail-fast policy)"
                        .to_owned(),
                ),
            ),
            ("larp_version", Json::Str(self.larp_version.to_owned())),
            ("os", self.os_json()),
            (
                "adapter",
                self.adapter.as_ref().map(AdapterInfo::json).unwrap_or(Json::Null),
            ),
            (
                "features",
                self.features.as_ref().map(Features::json).unwrap_or(Json::Null),
            ),
            (
                "agility",
                self.agility.as_ref().map(AgilityRuntime::json).unwrap_or(Json::Null),
            ),
            (
                "agility_core_version",
                self.agility_core_version
                    .map(|v| Json::Str(version_text(v)))
                    .unwrap_or(Json::Null),
            ),
            (
                "libraries",
                Json::Arr(self.libraries.iter().map(LibraryInfo::json).collect()),
            ),
            (
                "other_adapters",
                Json::Arr(self.other_adapters.iter().map(AdapterSummary::json).collect()),
            ),
            (
                "diagnostics",
                Json::Arr(
                    self.diagnostics
                        .iter()
                        .map(|d| {
                            Json::obj(vec![
                                ("level", Json::Str(d.level.to_owned())),
                                ("text", Json::Str(redact(&d.text))),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "device_error",
                self.device_error.as_ref().map(|e| Json::Str(redact(e))).unwrap_or(Json::Null),
            ),
        ];
        let count = fields.len();
        for (index, (key, value)) in fields.into_iter().enumerate() {
            out.push_str("  ");
            Json::Str(key.to_owned()).render_into(&mut out, 1);
            out.push_str(": ");
            value.render_into(&mut out, 1);
            if index + 1 < count {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("}\n");
        out
    }

    fn os_name(&self) -> String {
        let mut name = self.os.name.clone();
        if let Some(version) = &self.os.display_version {
            name.push_str(&format!(" ({version})"));
        }
        if let Some(build) = &self.os.build {
            match self.os.ubr {
                Some(ubr) => name.push_str(&format!(", build {build}.{ubr}")),
                None => name.push_str(&format!(", build {build}")),
            }
        }
        name.push_str(&format!(", {}", self.os.arch));
        name
    }

    fn os_json(&self) -> Json {
        Json::obj(vec![
            ("name", Json::Str(redact(&self.os.name))),
            ("display_version", self.os.display_version.clone().map(Json::Str).unwrap_or(Json::Null)),
            ("build", self.os.build.clone().map(Json::Str).unwrap_or(Json::Null)),
            ("ubr", self.os.ubr.map(|v| Json::Num(u64::from(v))).unwrap_or(Json::Null)),
            ("arch", Json::Str(self.os.arch.to_owned())),
        ])
    }
}

impl Features {
    fn query(device: &ID3D12Device) -> Self {
        let levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_12_0,
            D3D_FEATURE_LEVEL_12_1,
            D3D_FEATURE_LEVEL_12_2,
        ];
        let mut level_query = D3D12_FEATURE_DATA_FEATURE_LEVELS {
            NumFeatureLevels: levels.len() as u32,
            pFeatureLevelsRequested: levels.as_ptr(),
            MaxSupportedFeatureLevel: D3D_FEATURE_LEVEL_11_0,
        };
        let level_ok = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_FEATURE_LEVELS,
                (&raw mut level_query).cast(),
                size_of::<D3D12_FEATURE_DATA_FEATURE_LEVELS>() as u32,
            )
        }
        .is_ok();
        let feature_level = if level_ok {
            feature_level_text(level_query.MaxSupportedFeatureLevel.0)
        } else {
            "unknown".to_owned()
        };

        let shader_model = shader_model(device);
        let options: D3D12_FEATURE_DATA_D3D12_OPTIONS =
            query(device, D3D12_FEATURE_D3D12_OPTIONS).unwrap_or_default();
        let options1: D3D12_FEATURE_DATA_D3D12_OPTIONS1 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS1).unwrap_or_default();
        let options2: D3D12_FEATURE_DATA_D3D12_OPTIONS2 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS2).unwrap_or_default();
        let options3: D3D12_FEATURE_DATA_D3D12_OPTIONS3 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS3).unwrap_or_default();
        let options4: D3D12_FEATURE_DATA_D3D12_OPTIONS4 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS4).unwrap_or_default();
        let options5: D3D12_FEATURE_DATA_D3D12_OPTIONS5 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS5).unwrap_or_default();
        let options6: D3D12_FEATURE_DATA_D3D12_OPTIONS6 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS6).unwrap_or_default();
        let options7: D3D12_FEATURE_DATA_D3D12_OPTIONS7 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS7).unwrap_or_default();
        let options9: D3D12_FEATURE_DATA_D3D12_OPTIONS9 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS9).unwrap_or_default();
        let options12: D3D12_FEATURE_DATA_D3D12_OPTIONS12 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS12).unwrap_or_default();
        let options16: D3D12_FEATURE_DATA_D3D12_OPTIONS16 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS16).unwrap_or_default();
        let options21: D3D12_FEATURE_DATA_D3D12_OPTIONS21 =
            query(device, D3D12_FEATURE_D3D12_OPTIONS21).unwrap_or_default();
        let architecture: D3D12_FEATURE_DATA_ARCHITECTURE =
            query(device, D3D12_FEATURE_ARCHITECTURE).unwrap_or_default();
        let virtual_addresses: D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT =
            query(device, D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT).unwrap_or_default();

        Self {
            feature_level,
            shader_model,
            resource_binding_tier: options.ResourceBindingTier.0 as u32,
            tiled_resources_tier: options.TiledResourcesTier.0 as u32,
            resource_heap_tier: options.ResourceHeapTier.0 as u32,
            conservative_rasterization_tier: options.ConservativeRasterizationTier.0 as u32,
            raytracing_tier: options5.RaytracingTier.0 as u32,
            render_passes_tier: options5.RenderPassesTier.0 as u32,
            mesh_shader_tier: options7.MeshShaderTier.0 as u32,
            sampler_feedback_tier: options7.SamplerFeedbackTier.0 as u32,
            wave_mma_tier: options9.WaveMMATier.0 as u32,
            variable_shading_rate_tier: options6.VariableShadingRateTier.0 as u32,
            view_instancing_tier: options3.ViewInstancingTier.0 as u32,
            programmable_sample_positions_tier: options2.ProgrammableSamplePositionsTier.0 as u32,
            cross_node_sharing_tier: options.CrossNodeSharingTier.0 as u32,
            work_graphs_tier: options21.WorkGraphsTier.0 as u32,
            enhanced_barriers: options12.EnhancedBarriersSupported.as_bool(),
            relaxed_format_casting: options12.RelaxedFormatCastingSupported.as_bool(),
            gpu_upload_heap: options16.GPUUploadHeapSupported.as_bool(),
            barycentrics: options3.BarycentricsSupported.as_bool(),
            wave_lane_min: options1.WaveLaneCountMin,
            wave_lane_max: options1.WaveLaneCountMax,
            int64_shader_ops: options1.Int64ShaderOps.as_bool(),
            native_16_bit_shader_ops: options4.Native16BitShaderOpsSupported.as_bool(),
            uma: architecture.UMA.as_bool(),
            tile_based_renderer: architecture.TileBasedRenderer.as_bool(),
            max_gpu_va_bits_per_resource: virtual_addresses
                .MaxGPUVirtualAddressBitsPerResource
                .max(options.MaxGPUVirtualAddressBitsPerResource),
            max_gpu_va_bits_per_process: virtual_addresses.MaxGPUVirtualAddressBitsPerProcess,
        }
    }

    fn shader_model_text(&self) -> String {
        self.shader_model
            .map(|model| format!("{}.{}", model >> 4, model & 0xf))
            .unwrap_or_else(|| "unknown".to_owned())
    }

    fn json(&self) -> Json {
        Json::obj(vec![
            ("feature_level", Json::Str(self.feature_level.clone())),
            (
                "shader_model",
                self.shader_model.map(|v| Json::Str(format!("{}.{}", v >> 4, v & 0xf))).unwrap_or(Json::Null),
            ),
            ("resource_binding_tier", Json::Num(u64::from(self.resource_binding_tier))),
            ("tiled_resources_tier", Json::Num(u64::from(self.tiled_resources_tier))),
            ("resource_heap_tier", Json::Num(u64::from(self.resource_heap_tier))),
            (
                "conservative_rasterization_tier",
                Json::Num(u64::from(self.conservative_rasterization_tier)),
            ),
            ("raytracing_tier", Json::Num(u64::from(self.raytracing_tier))),
            ("render_passes_tier", Json::Num(u64::from(self.render_passes_tier))),
            ("mesh_shader_tier", Json::Num(u64::from(self.mesh_shader_tier))),
            ("sampler_feedback_tier", Json::Num(u64::from(self.sampler_feedback_tier))),
            ("wave_mma_tier", Json::Num(u64::from(self.wave_mma_tier))),
            (
                "variable_shading_rate_tier",
                Json::Num(u64::from(self.variable_shading_rate_tier)),
            ),
            ("view_instancing_tier", Json::Num(u64::from(self.view_instancing_tier))),
            (
                "programmable_sample_positions_tier",
                Json::Num(u64::from(self.programmable_sample_positions_tier)),
            ),
            ("cross_node_sharing_tier", Json::Num(u64::from(self.cross_node_sharing_tier))),
            ("work_graphs_tier", Json::Num(u64::from(self.work_graphs_tier))),
            ("enhanced_barriers", Json::Bool(self.enhanced_barriers)),
            ("relaxed_format_casting", Json::Bool(self.relaxed_format_casting)),
            ("gpu_upload_heap", Json::Bool(self.gpu_upload_heap)),
            ("barycentrics", Json::Bool(self.barycentrics)),
            ("wave_lane_min", Json::Num(u64::from(self.wave_lane_min))),
            ("wave_lane_max", Json::Num(u64::from(self.wave_lane_max))),
            ("int64_shader_ops", Json::Bool(self.int64_shader_ops)),
            ("native_16_bit_shader_ops", Json::Bool(self.native_16_bit_shader_ops)),
            ("uma", Json::Bool(self.uma)),
            ("tile_based_renderer", Json::Bool(self.tile_based_renderer)),
            (
                "max_gpu_va_bits_per_resource",
                Json::Num(u64::from(self.max_gpu_va_bits_per_resource)),
            ),
            (
                "max_gpu_va_bits_per_process",
                Json::Num(u64::from(self.max_gpu_va_bits_per_process)),
            ),
        ])
    }
}

impl AdapterInfo {
    fn json(&self) -> Json {
        Json::obj(vec![
            ("description", Json::Str(redact(&self.description))),
            ("vendor_id", Json::Num(u64::from(self.vendor_id))),
            ("device_id", Json::Num(u64::from(self.device_id))),
            ("subsystem_id", Json::Num(u64::from(self.subsystem_id))),
            ("revision", Json::Num(u64::from(self.revision))),
            ("luid_high", Json::Num(u64::from(self.luid_high))),
            ("luid_low", Json::Num(u64::from(self.luid_low))),
            ("dedicated_video_memory", Json::Num(self.dedicated_video_memory)),
            ("dedicated_system_memory", Json::Num(self.dedicated_system_memory)),
            ("shared_system_memory", Json::Num(self.shared_system_memory)),
            (
                "driver_version",
                self.driver_version.clone().map(Json::Str).unwrap_or(Json::Null),
            ),
            ("driver_date", self.driver_date.clone().map(Json::Str).unwrap_or(Json::Null)),
            ("bar1_bytes", self.bar1_bytes.map(Json::Num).unwrap_or(Json::Null)),
        ])
    }
}

impl AgilityRuntime {
    fn json(&self) -> Json {
        Json::obj(vec![
            ("requested_sdk_version", Json::Num(u64::from(self.requested_sdk_version))),
            ("system_sdk_version", Json::Num(u64::from(self.system_sdk_version))),
            ("source", Json::Str(redact(&self.source))),
        ])
    }
}

impl LibraryInfo {
    fn json(&self) -> Json {
        Json::obj(vec![
            ("library", Json::Str(self.library.to_owned())),
            ("file", Json::Str(self.file.to_owned())),
            ("status", Json::Str(self.status.json().to_owned())),
            ("location", self.location.clone().map(Json::Str).unwrap_or(Json::Null)),
            (
                "version",
                self.version.map(|v| Json::Str(version_text(v))).unwrap_or(Json::Null),
            ),
        ])
    }
}

impl LibraryStatus {
    fn json(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::Unreadable => "unreadable",
            Self::Missing => "missing",
        }
    }
}

impl AdapterSummary {
    fn json(&self) -> Json {
        Json::obj(vec![
            ("description", Json::Str(redact(&self.description))),
            ("vendor_id", Json::Num(u64::from(self.vendor_id))),
            ("device_id", Json::Num(u64::from(self.device_id))),
        ])
    }
}

/// A minimal JSON tree, rendered with two-space indentation in a fixed field
/// order (no maps, nothing to reorder).
enum Json {
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(&'static str, Json)>),
}

impl Json {
    fn obj(fields: Vec<(&'static str, Json)>) -> Self {
        Self::Obj(fields)
    }

    fn render_into(&self, out: &mut String, indent: usize) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Num(value) => out.push_str(&value.to_string()),
            Self::Str(value) => json_string(out, value),
            Self::Arr(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                for (index, item) in items.iter().enumerate() {
                    push_indent(out, indent + 1);
                    item.render_into(out, indent + 1);
                    if index + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                push_indent(out, indent);
                out.push(']');
            }
            Self::Obj(fields) => {
                if fields.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push_str("{\n");
                for (index, (key, value)) in fields.iter().enumerate() {
                    push_indent(out, indent + 1);
                    json_string(out, key);
                    out.push_str(": ");
                    value.render_into(out, indent + 1);
                    if index + 1 < fields.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                push_indent(out, indent);
                out.push('}');
            }
        }
    }
}

fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push_str("  ");
    }
}

fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// Replaces usernames in paths with `<user>`: `\Users\<name>`, `/Users/<name>`
/// and `/home/<name>`, and the process' own `USERNAME`, `USERDOMAIN` and
/// `COMPUTERNAME` (as `<domain>` and `<host>`) wherever they appear. The report
/// never collects hostnames, serial numbers or machine GUIDs in the first
/// place; this is a second line of defence for error messages and adapter
/// names from drivers.
pub fn redact(text: &str) -> String {
    let mut out = redact_user_paths(text);
    out = redact_variable(&out, "USERNAME", "<user>");
    out = redact_variable(&out, "COMPUTERNAME", "<host>");
    out = redact_variable(&out, "USERDOMAIN", "<domain>");
    out
}

fn redact_variable(text: &str, name: &str, placeholder: &str) -> String {
    match std::env::var(name) {
        Ok(value) if value.trim().len() >= 3 && text.contains(value.trim()) => {
            text.replace(value.trim(), placeholder)
        }
        _ => text.to_owned(),
    }
}

fn redact_user_paths(text: &str) -> String {
    const MARKERS: [&str; 3] = [r"\users\", "/users/", "/home/"];
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let found = MARKERS
            .iter()
            .filter_map(|marker| lower[at..].find(marker).map(|offset| (offset, marker.len())))
            .min_by_key(|(offset, _)| *offset);
        let Some((offset, marker_len)) = found else {
            out.push_str(&text[at..]);
            break;
        };
        let start = at + offset;
        out.push_str(&text[at..start + marker_len]);
        let mut end = start + marker_len;
        while end < text.len() {
            let byte = text.as_bytes()[end];
            if matches!(byte, b'\\' | b'/' | b'"' | b'\'' | b' ' | b'\n' | b'\r') {
                break;
            }
            end += 1;
        }
        if end > start + marker_len {
            out.push_str("<user>");
        }
        at = end;
    }
    out
}

/// A version as `major.minor.build.revision`.
pub fn version_text(version: [u16; 4]) -> String {
    format!("{}.{}.{}.{}", version[0], version[1], version[2], version[3])
}

fn row(out: &mut String, field: &str, value: &str) {
    out.push_str(&format!("| {} | {} |\n", cell(field), cell(&redact(value))));
}

fn cell(value: &str) -> String {
    value.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn yes_no(value: bool) -> String {
    if value { "yes".to_owned() } else { "no".to_owned() }
}

fn tier_text(tier: u32) -> String {
    if tier == 0 { "not supported".to_owned() } else { format!("{}.{}", tier / 10, tier % 10) }
}

fn plain_tier_text(tier: u32) -> String {
    if tier == 0 { "not supported".to_owned() } else { tier.to_string() }
}

fn decimal_tier_text(tier: u32) -> String {
    if tier == 0 { "not supported".to_owned() } else { format!("{}.{}", tier / 100, (tier % 100) / 10) }
}

fn feature_level_text(level: i32) -> String {
    match level {
        0xb000 => "11_0",
        0xb100 => "11_1",
        0xc000 => "12_0",
        0xc100 => "12_1",
        0xc200 => "12_2",
        _ => return format!("{level:#x}"),
    }
    .to_owned()
}

fn size_text(bytes: u64) -> String {
    let mib = bytes >> 20;
    if bytes >= (1 << 30) {
        format!("{mib} MiB ({:.1} GiB)", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{mib} MiB")
    }
}

fn shader_model(device: &ID3D12Device) -> Option<u32> {
    // Querying a high model returns the highest the device has, so one query
    // at 6.9 is enough; the loop only matters where a runtime rejects a
    // model it does not know.
    for requested in [D3D_SHADER_MODEL_6_9, D3D_SHADER_MODEL_6_0] {
        let mut query = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: requested };
        let ok = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut query).cast(),
                size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32,
            )
        }
        .is_ok();
        if ok {
            return Some(query.HighestShaderModel.0 as u32);
        }
    }
    None
}

fn query<T: Default>(device: &ID3D12Device, feature: D3D12_FEATURE) -> Option<T> {
    let mut value = T::default();
    let ok = unsafe { device.CheckFeatureSupport(feature, (&raw mut value).cast(), size_of::<T>() as u32) }.is_ok();
    ok.then_some(value)
}

type Device = (ID3D12Device, DXGI_ADAPTER_DESC1, Option<IDXGIAdapter3>, Vec<AdapterSummary>);

/// A bare D3D12 device on the high-performance hardware adapter, as
/// `crate::host` picks it, without queues, a swap chain or debug layers.
/// The other hardware adapters are named (but not queried), so a hybrid or
/// multi-GPU report says which one the device is on.
fn open_device() -> Result<Device, String> {
    // SAFETY: plain D3D12/DXGI object creation with valid descriptions; the
    // device is only used for feature queries.
    unsafe {
        let mut adapters: Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> = Vec::new();
        if let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0)) {
            let mut index = 0u32;
            loop {
                let adapter = match factory
                    .EnumAdapterByGpuPreference::<IDXGIAdapter1>(index, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
                {
                    Ok(adapter) => adapter,
                    Err(_) => break,
                };
                index += 1;
                let Ok(desc) = adapter.GetDesc1() else { continue };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                adapters.push((adapter, desc));
            }
        }
        let mut last_error: Option<String> = None;
        let mut selected: Option<(ID3D12Device, DXGI_ADAPTER_DESC1, Option<IDXGIAdapter3>)> = None;
        for (index, (adapter, desc)) in adapters.iter().enumerate() {
            let mut candidate: Option<ID3D12Device> = None;
            if D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut candidate).is_ok()
                && let Some(device) = candidate
            {
                selected = Some((device, *desc, adapter.cast::<IDXGIAdapter3>().ok()));
                break;
            }
            last_error.get_or_insert_with(|| {
                format!(
                    "adapter #{} ({}) does not make a D3D12 device",
                    index + 1,
                    adapter_name(desc)
                )
            });
        }
        let (device, desc, adapter3) = match selected {
            Some(selected) => selected,
            None => {
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(|error| {
                    last_error
                        .clone()
                        .unwrap_or_else(|| format!("D3D12CreateDevice failed: {error}"))
                })?;
                let device = device.ok_or_else(|| {
                    last_error
                        .clone()
                        .unwrap_or_else(|| "D3D12CreateDevice returned no device".to_owned())
                })?;
                let luid = device.GetAdapterLuid();
                let found = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                    .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter1>(luid));
                let desc = match &found {
                    Ok(adapter) => adapter.GetDesc1().unwrap_or(DXGI_ADAPTER_DESC1 {
                        AdapterLuid: luid,
                        ..Default::default()
                    }),
                    Err(_) => DXGI_ADAPTER_DESC1 { AdapterLuid: luid, ..Default::default() },
                };
                let adapter3 = found.ok().and_then(|adapter| adapter.cast::<IDXGIAdapter3>().ok());
                (device, desc, adapter3)
            }
        };
        let other_adapters = adapters
            .iter()
            .filter(|(_, other)| {
                other.AdapterLuid.LowPart != desc.AdapterLuid.LowPart
                    || other.AdapterLuid.HighPart != desc.AdapterLuid.HighPart
            })
            .map(|(_, other)| AdapterSummary {
                description: adapter_name(other),
                vendor_id: other.VendorId,
                device_id: other.DeviceId,
            })
            .collect();
        Ok((device, desc, adapter3, other_adapters))
    }
}

fn adapter_info(device: &ID3D12Device, desc: &DXGI_ADAPTER_DESC1, adapter: Option<&IDXGIAdapter3>) -> AdapterInfo {
    let description = adapter_name(desc);
    // SAFETY: a live adapter and device; both calls are plain queries.
    let driver_version = unsafe {
        adapter
            .and_then(|adapter| adapter.CheckInterfaceSupport(&IDXGIDevice::IID).ok())
            .and_then(driver_version_text)
    };
    let driver_date = driver_date_for(&description);
    AdapterInfo {
        description,
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        subsystem_id: desc.SubSysId,
        revision: desc.Revision,
        luid_high: desc.AdapterLuid.HighPart as u32,
        luid_low: desc.AdapterLuid.LowPart,
        dedicated_video_memory: desc.DedicatedVideoMemory as u64,
        dedicated_system_memory: desc.DedicatedSystemMemory as u64,
        shared_system_memory: desc.SharedSystemMemory as u64,
        driver_version,
        driver_date,
        bar1_bytes: crate::nvapi::bar1_bytes(device),
    }
}

fn adapter_name(desc: &DXGI_ADAPTER_DESC1) -> String {
    let end = desc
        .Description
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(desc.Description.len());
    let name = String::from_utf16_lossy(&desc.Description[..end]);
    if name.is_empty() { "(unnamed adapter)".to_owned() } else { name }
}

/// The driver package version out of `CheckInterfaceSupport`'s packed
/// `LARGE_INTEGER`: four 16-bit components, high first.
fn driver_version_text(version: i64) -> Option<String> {
    let version = version as u64;
    (version != 0 && version != u64::MAX).then(|| {
        format!(
            "{}.{}.{}.{}",
            (version >> 48) & 0xffff,
            (version >> 32) & 0xffff,
            (version >> 16) & 0xffff,
            version & 0xffff
        )
    })
}

/// The `DriverDateData` (a `FILETIME`) of the display-class registry entry
/// whose `DriverDesc` is `description`; else of the newest entry. Read-only.
fn driver_date_for(description: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_ROUTINE_FLAGS, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    };
    const CLASS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

    unsafe fn read(key: HKEY, subkey: &str, value: &str, flags: REG_ROUTINE_FLAGS, data: *mut c_void, size: &mut u32) -> u32 {
        let subkey = wide(subkey);
        let value = wide(value);
        // SAFETY: terminated strings and `size` bytes of writable `data`.
        unsafe {
            RegGetValueW(
                key,
                subkey.as_ptr(),
                value.as_ptr(),
                flags,
                std::ptr::null_mut(),
                data,
                size,
            )
        }
    }

    let class = wide(CLASS);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: a terminated class path and a place for the handle.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, class.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }
    let mut newest: Option<(u64, String)> = None;
    for index in 0..64u32 {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: a buffer of the length given; no class or time out.
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            break;
        }
        let subkey = String::from_utf16_lossy(&name[..len as usize]);
        if !subkey.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let mut date = [0u8; 8];
        let mut size = date.len() as u32;
        // SAFETY: eight bytes of writable data.
        if unsafe { read(key, &subkey, "DriverDateData", RRF_RT_REG_BINARY, date.as_mut_ptr().cast(), &mut size) } != 0
            || size != date.len() as u32
        {
            continue;
        }
        let filetime = u64::from_le_bytes(date);
        if filetime == 0 {
            continue;
        }
        let Some(date_text) = filetime_date(filetime) else { continue };
        let mut desc = [0u16; 256];
        let mut desc_size = (desc.len() * 2) as u32;
        // SAFETY: a buffer of `desc_size` bytes.
        let has_desc = unsafe { read(key, &subkey, "DriverDesc", RRF_RT_REG_SZ, desc.as_mut_ptr().cast(), &mut desc_size) } == 0;
        let desc_text = if has_desc {
            let end = desc.iter().position(|&unit| unit == 0).unwrap_or(desc.len());
            String::from_utf16_lossy(&desc[..end])
        } else {
            String::new()
        };
        if desc_text.eq_ignore_ascii_case(description) {
            // SAFETY: the handle opened above.
            unsafe { RegCloseKey(key) };
            return Some(date_text);
        }
        if newest.as_ref().is_none_or(|(newest, _)| filetime > *newest) {
            newest = Some((filetime, date_text));
        }
    }
    // SAFETY: the handle opened above.
    unsafe { RegCloseKey(key) };
    newest.map(|(_, date)| date)
}

/// A `FILETIME` (100 ns steps since 1601-01-01 UTC) as `YYYY-MM-DD`.
fn filetime_date(filetime: u64) -> Option<String> {
    const UNIX_EPOCH: u64 = 116_444_736_000_000_000;
    let seconds = filetime.checked_sub(UNIX_EPOCH)? / 10_000_000;
    let days = (seconds / 86_400) as i64;
    let (year, month, day) = civil_from_days(days);
    (1601..=9999).contains(&year).then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = (days - era * 146_097) as u64;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_part + 2) / 5 + 1) as u32;
    let month = if month_part < 10 { month_part + 3 } else { month_part - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn os_info() -> OsInfo {
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
    };
    const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    fn read_u32(key: &str, value: &str) -> Option<u32> {
        let key = wide(key);
        let value = wide(value);
        let mut data = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: a four-byte out value of the size given.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut data).cast(),
                &mut size,
            )
        };
        (status == 0).then_some(data)
    }

    let product = reg_string(CURRENT_VERSION, "ProductName");
    let build = reg_string(CURRENT_VERSION, "CurrentBuildNumber");
    let ubr = read_u32(CURRENT_VERSION, "UBR");
    let display_version = reg_string(CURRENT_VERSION, "DisplayVersion");
    let major = read_u32(CURRENT_VERSION, "CurrentMajorVersionNumber");
    let name = {
        let edition = product.unwrap_or_else(|| "Windows".to_owned());
        let windows_11 = build
            .as_deref()
            .and_then(|build| build.parse::<u32>().ok())
            .is_some_and(|build| build >= 22_000)
            || major.is_some_and(|major| major >= 11);
        if windows_11 && edition.starts_with("Windows 10") {
            format!("Windows 11{}", &edition["Windows 10".len()..])
        } else {
            edition
        }
    };
    OsInfo {
        name,
        display_version,
        build,
        ubr,
        arch: std::env::consts::ARCH,
    }
}

fn reg_string(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut buffer = vec![0u16; 512];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: terminated strings and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The upscaler/frame-generation files `larp` knows, looked for in the
/// executable's folder and the folders it loads them from (`dlss\`,
/// `streamline\`, `fsr\`, `dittosr\`). Relative names only.
fn libraries_beside(exe_dir: Option<&Path>) -> Vec<LibraryInfo> {
    const FILES: [(&str, &str); 13] = [
        ("DLSS super resolution", "nvngx_dlss.dll"),
        ("DLSS frame generation", "nvngx_dlssg.dll"),
        ("NGX core", "_nvngx.dll"),
        ("NGX core (alternate name)", "nvngx.dll"),
        ("FSR loader", "amd_fidelityfx_loader_dx12.dll"),
        ("FSR upscaler", "amd_fidelityfx_upscaler_dx12.dll"),
        ("FSR frame generation", "amd_fidelityfx_framegeneration_dx12.dll"),
        ("FidelityFX runtime (FSR / DittoSR)", "amd_fidelityfx_dx12.dll"),
        ("Streamline interposer", "sl.interposer.dll"),
        ("Streamline common", "sl.common.dll"),
        ("Streamline DLSS-G", "sl.dlss_g.dll"),
        ("Streamline Reflex", "sl.reflex.dll"),
        ("Streamline PCL", "sl.pcl.dll"),
    ];
    const FOLDERS: [&str; 5] = ["", "dlss", "streamline", "fsr", "dittosr"];
    let Some(exe_dir) = exe_dir else {
        return FILES
            .iter()
            .map(|&(library, file)| LibraryInfo {
                library,
                file,
                status: LibraryStatus::Missing,
                location: None,
                version: None,
            })
            .collect();
    };
    FILES
        .iter()
        .map(|&(library, file)| {
            for folder in FOLDERS {
                let path: PathBuf = if folder.is_empty() {
                    exe_dir.join(file)
                } else {
                    exe_dir.join(folder).join(file)
                };
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        return LibraryInfo {
                            library,
                            file,
                            status: LibraryStatus::Found,
                            location: Some(if folder.is_empty() {
                                "beside larp.exe".to_owned()
                            } else {
                                format!("{folder}\\")
                            }),
                            version: crate::dlssfg::file_version(&bytes),
                        };
                    }
                    // Not in this folder: the next one may have it.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    // Present but locked, denied or not a file: naming it as
                    // missing would hide a file larp itself might load.
                    Err(_) => {
                        return LibraryInfo {
                            library,
                            file,
                            status: LibraryStatus::Unreadable,
                            location: Some(if folder.is_empty() {
                                "beside larp.exe".to_owned()
                            } else {
                                format!("{folder}\\")
                            }),
                            version: None,
                        };
                    }
                }
            }
            LibraryInfo {
                library,
                file,
                status: LibraryStatus::Missing,
                location: None,
                version: None,
            }
        })
        .collect()
}

fn diagnostics(
    adapter: Option<&AdapterInfo>,
    features: Option<&Features>,
    agility: Option<&AgilityRuntime>,
    libraries: &[LibraryInfo],
    device_error: Option<&str>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let warn = |out: &mut Vec<Diagnostic>, text: String| out.push(Diagnostic { level: "warn", text });
    let info = |out: &mut Vec<Diagnostic>, text: String| out.push(Diagnostic { level: "info", text });
    let unreadable = |out: &mut Vec<Diagnostic>| {
        for library in libraries.iter().filter(|library| library.status == LibraryStatus::Unreadable) {
            warn(
                out,
                format!(
                    "{} ({}) is present in {} but could not be read; its version is unknown",
                    library.file,
                    library.library,
                    library.location.as_deref().unwrap_or("a searched folder")
                ),
            );
        }
    };
    if let Some(error) = device_error {
        out.push(Diagnostic { level: "fail", text: format!("no D3D12 host device: {error}") });
        unreadable(&mut out);
        return out;
    }
    let Some(features) = features else { return out };
    if features.feature_level.as_str() < "12_1" && features.feature_level != "unknown" {
        warn(
            &mut out,
            format!(
                "feature level {} is below 12_1; that is the level the layer's host device is made at",
                features.feature_level
            ),
        );
    }
    if features.raytracing_tier < D3D12_RAYTRACING_TIER_1_1.0 as u32 {
        warn(
            &mut out,
            format!(
                "raytracing tier is {}; the layer's ray tracing path expects DXR 1.1 (inline ray queries and the tier-1.1 vertex formats). \
                 This is a diagnostic only: #1830 owns the runtime DXR fail-fast policy",
                tier_text(features.raytracing_tier)
            ),
        );
    }
    match features.shader_model {
        Some(model) if model < 102 => warn(
            &mut out,
            format!(
                "highest shader model is {}.{}; 6.6 or newer is needed by the layer's translated shaders",
                model >> 4,
                model & 0xf
            ),
        ),
        None => warn(&mut out, "the device reports no shader model".to_owned()),
        _ => {}
    }
    if !features.enhanced_barriers {
        warn(
            &mut out,
            "D3D12 enhanced barriers are not supported (D3D12_OPTIONS12.EnhancedBarriersSupported); the host device needs them"
                .to_owned(),
        );
    }
    if !features.gpu_upload_heap {
        info(
            &mut out,
            "GPU upload heaps are not supported (D3D12_OPTIONS16.GPUUploadHeapSupported); uploads go through system memory"
                .to_owned(),
        );
    }
    if features.mesh_shader_tier == 0 {
        info(&mut out, "mesh shaders are not supported by this device".to_owned());
    }
    if let Some(adapter) = adapter
        && adapter.bar1_bytes.is_some_and(|bytes| bytes <= crate::nvapi::MIN_EXPANDED_BAR_BYTES)
    {
        info(
            &mut out,
            "BAR1 is 256 MiB or less (Resizable BAR is off); NVAPI's CPU-visible VRAM path cannot help".to_owned(),
        );
    }
    if let Some(agility) = agility {
        if agility.requested_sdk_version == agility.system_sdk_version {
            info(
                &mut out,
                format!(
                    "using the system D3D12 runtime (SDK version {}); {}",
                    agility.system_sdk_version, agility.source
                ),
            );
        } else {
            info(
                &mut out,
                format!(
                    "asking Windows for Agility SDK version {} (system runtime is {}); {}",
                    agility.requested_sdk_version, agility.system_sdk_version, agility.source
                ),
            );
        }
    }
    let found = libraries
        .iter()
        .filter(|library| library.status == LibraryStatus::Found)
        .count();
    let unreadable_count = libraries
        .iter()
        .filter(|library| library.status == LibraryStatus::Unreadable)
        .count();
    info(
        &mut out,
        if unreadable_count == 0 {
            format!(
                "{found} of {} upscaler/frame-generation library files found beside larp.exe",
                libraries.len()
            )
        } else {
            format!(
                "{found} of {} upscaler/frame-generation library files found beside larp.exe; {unreadable_count} present but unreadable",
                libraries.len()
            )
        },
    );
    unreadable(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_capabilities() -> Capabilities {
        Capabilities {
            larp_version: "0.1.0",
            os: OsInfo {
                name: "Windows 11 Pro".to_owned(),
                display_version: Some("24H2".to_owned()),
                build: Some("26100".to_owned()),
                ubr: Some(2314),
                arch: "x86_64",
            },
            adapter: Some(AdapterInfo {
                description: "NVIDIA GeForce RTX 4070 Ti SUPER".to_owned(),
                vendor_id: 0x10de,
                device_id: 0x2705,
                subsystem_id: 0x0000_0000,
                revision: 0,
                luid_high: 0,
                luid_low: 0x1234,
                dedicated_video_memory: 24 << 30,
                dedicated_system_memory: 0,
                shared_system_memory: 16 << 30,
                driver_version: Some("32.0.15.6094".to_owned()),
                driver_date: Some("2024-11-15".to_owned()),
                bar1_bytes: Some(24 << 30),
            }),
            features: Some(Features {
                feature_level: "12_2".to_owned(),
                shader_model: Some(103),
                resource_binding_tier: 3,
                tiled_resources_tier: 4,
                resource_heap_tier: 2,
                conservative_rasterization_tier: 3,
                raytracing_tier: 11,
                render_passes_tier: 1,
                mesh_shader_tier: 10,
                sampler_feedback_tier: 100,
                wave_mma_tier: 10,
                variable_shading_rate_tier: 2,
                view_instancing_tier: 3,
                programmable_sample_positions_tier: 1,
                cross_node_sharing_tier: 0,
                work_graphs_tier: 0,
                enhanced_barriers: true,
                relaxed_format_casting: true,
                gpu_upload_heap: true,
                barycentrics: true,
                wave_lane_min: 32,
                wave_lane_max: 32,
                int64_shader_ops: true,
                native_16_bit_shader_ops: true,
                uma: false,
                tile_based_renderer: false,
                max_gpu_va_bits_per_resource: 40,
                max_gpu_va_bits_per_process: 48,
            }),
            agility: Some(AgilityRuntime {
                requested_sdk_version: 620,
                system_sdk_version: 620,
                source: r"the version of D3D12\D3D12Core.dll beside larp.exe".to_owned(),
            }),
            agility_core_version: Some([1, 620, 2, 0]),
            libraries: vec![LibraryInfo {
                library: "DLSS super resolution",
                file: "nvngx_dlss.dll",
                status: LibraryStatus::Found,
                location: Some(r"dlss\".to_owned()),
                version: Some([310, 2, 1, 0]),
            }],
            other_adapters: Vec::new(),
            diagnostics: vec![Diagnostic {
                level: "warn",
                text: "raytracing tier is 1.0; larp's ray tracing needs DXR 1.1".to_owned(),
            }],
            device_error: None,
        }
    }

    /// A hybrid, non-NVIDIA machine: an AMD discrete GPU the device was made
    /// on, an Intel iGPU D3D12 also sees, and library files in every state a
    /// public report can show. Synthesised: no such hardware is required.
    fn non_nvidia_multi_adapter_fixture() -> Capabilities {
        Capabilities {
            larp_version: "0.1.0",
            os: OsInfo {
                name: "Windows 10 Pro".to_owned(),
                display_version: Some("22H2".to_owned()),
                build: Some("19045".to_owned()),
                ubr: Some(5487),
                arch: "x86_64",
            },
            adapter: Some(AdapterInfo {
                description: "AMD Radeon RX 7900 XTX".to_owned(),
                vendor_id: 0x1002,
                device_id: 0x744c,
                subsystem_id: 0x0e3a_1da2,
                revision: 0xc8,
                luid_high: 1,
                luid_low: 0x0000_abcd,
                dedicated_video_memory: 24 << 30,
                dedicated_system_memory: 0,
                shared_system_memory: 16 << 30,
                driver_version: Some("32.0.21001.1005".to_owned()),
                driver_date: Some("2026-05-12".to_owned()),
                bar1_bytes: None,
            }),
            features: Some(Features {
                feature_level: "12_2".to_owned(),
                shader_model: Some(103),
                resource_binding_tier: 3,
                tiled_resources_tier: 4,
                resource_heap_tier: 2,
                conservative_rasterization_tier: 3,
                raytracing_tier: 11,
                render_passes_tier: 1,
                mesh_shader_tier: 10,
                sampler_feedback_tier: 100,
                wave_mma_tier: 10,
                variable_shading_rate_tier: 2,
                view_instancing_tier: 3,
                programmable_sample_positions_tier: 1,
                cross_node_sharing_tier: 0,
                work_graphs_tier: 0,
                enhanced_barriers: true,
                relaxed_format_casting: true,
                gpu_upload_heap: true,
                barycentrics: true,
                wave_lane_min: 32,
                wave_lane_max: 64,
                int64_shader_ops: true,
                native_16_bit_shader_ops: true,
                uma: false,
                tile_based_renderer: false,
                max_gpu_va_bits_per_resource: 40,
                max_gpu_va_bits_per_process: 47,
            }),
            agility: Some(AgilityRuntime {
                requested_sdk_version: 616,
                system_sdk_version: 616,
                source: "no D3D12\\D3D12Core.dll beside larp.exe".to_owned(),
            }),
            agility_core_version: None,
            libraries: vec![
                LibraryInfo {
                    library: "FSR loader",
                    file: "amd_fidelityfx_loader_dx12.dll",
                    status: LibraryStatus::Found,
                    location: Some(r"fsr\".to_owned()),
                    version: Some([2, 2, 1, 0]),
                },
                LibraryInfo {
                    library: "FSR upscaler",
                    file: "amd_fidelityfx_upscaler_dx12.dll",
                    status: LibraryStatus::Found,
                    location: Some(r"fsr\".to_owned()),
                    version: None,
                },
                LibraryInfo {
                    library: "DLSS super resolution",
                    file: "nvngx_dlss.dll",
                    status: LibraryStatus::Unreadable,
                    location: Some("beside larp.exe".to_owned()),
                    version: None,
                },
                LibraryInfo {
                    library: "Streamline interposer",
                    file: "sl.interposer.dll",
                    status: LibraryStatus::Missing,
                    location: None,
                    version: None,
                },
            ],
            other_adapters: vec![AdapterSummary {
                description: "Intel(R) UHD Graphics 770".to_owned(),
                vendor_id: 0x8086,
                device_id: 0x4680,
            }],
            diagnostics: Vec::new(),
            device_error: None,
        }
    }

    /// The report a machine with no usable D3D12 adapter produces: no
    /// adapter, no feature table, and a FAIL line, while the library table
    /// still names what could and could not be inspected.
    fn device_failure_fixture() -> Capabilities {
        let libraries = vec![
            LibraryInfo {
                library: "FSR loader",
                file: "amd_fidelityfx_loader_dx12.dll",
                status: LibraryStatus::Found,
                location: Some(r"fsr\".to_owned()),
                version: Some([2, 2, 1, 0]),
            },
            LibraryInfo {
                library: "DLSS frame generation",
                file: "nvngx_dlssg.dll",
                status: LibraryStatus::Unreadable,
                location: Some("beside larp.exe".to_owned()),
                version: None,
            },
            LibraryInfo {
                library: "Streamline PCL",
                file: "sl.pcl.dll",
                status: LibraryStatus::Missing,
                location: None,
                version: None,
            },
        ];
        let device_error =
            "adapter #1 (Microsoft Basic Render Driver) does not make a D3D12 device".to_owned();
        Capabilities {
            larp_version: "0.1.0",
            os: OsInfo {
                name: "Windows 10 Pro".to_owned(),
                display_version: Some("22H2".to_owned()),
                build: Some("19045".to_owned()),
                ubr: Some(5487),
                arch: "x86_64",
            },
            adapter: None,
            features: None,
            agility: Some(AgilityRuntime {
                requested_sdk_version: 616,
                system_sdk_version: 616,
                source: "no D3D12\\D3D12Core.dll beside larp.exe".to_owned(),
            }),
            agility_core_version: None,
            diagnostics: diagnostics(None, None, None, &libraries, Some(&device_error)),
            libraries,
            other_adapters: Vec::new(),
            device_error: Some(device_error),
        }
    }

    #[test]
    fn driver_version_components_are_the_four_high_halves() {
        let packed = (32u64 << 48) | (0u64 << 32) | (15u64 << 16) | 6094;
        assert_eq!(driver_version_text(packed as i64).as_deref(), Some("32.0.15.6094"));
        assert_eq!(driver_version_text(0), None);
        assert_eq!(driver_version_text(-1), None);
    }

    #[test]
    fn filetime_dates_are_civil_dates() {
        assert_eq!(filetime_date(116_444_736_000_000_000).as_deref(), Some("1970-01-01"));
        assert_eq!(filetime_date(125_911_584_000_000_000).as_deref(), Some("2000-01-01"));
        assert_eq!(filetime_date(133_485_408_000_000_000).as_deref(), Some("2024-01-01"));
        assert_eq!(filetime_date(0), None);
    }

    #[test]
    fn tiers_and_shader_models_read_as_d3d12_writes_them() {
        assert_eq!(tier_text(0), "not supported");
        assert_eq!(tier_text(10), "1.0");
        assert_eq!(tier_text(11), "1.1");
        assert_eq!(tier_text(20), "2.0");
        assert_eq!(plain_tier_text(0), "not supported");
        assert_eq!(plain_tier_text(4), "4");
        assert_eq!(decimal_tier_text(0), "not supported");
        assert_eq!(decimal_tier_text(90), "0.9");
        assert_eq!(decimal_tier_text(100), "1.0");
        assert_eq!(feature_level_text(0xc200), "12_2");
        assert_eq!(feature_level_text(0xc100), "12_1");
        let features = sample_capabilities().features.unwrap();
        assert_eq!(features.shader_model_text(), "6.7");
        assert_eq!(size_text(24 << 30), "24576 MiB (24.0 GiB)");
    }

    #[test]
    fn users_in_paths_are_redacted() {
        for text in [
            r"C:\Users\alice\Larp\bin\larp.exe",
            "C:/Users/alice/Larp/bin/larp.exe",
            "/home/alice/larp/bin/larp.exe",
            r"\\?\C:\Users\alice\Larp",
        ] {
            let redacted = redact(text);
            assert!(!redacted.contains("alice"), "{text} -> {redacted}");
            assert!(redacted.contains("<user>"), "{text} -> {redacted}");
        }
        assert_eq!(redact("no user here"), "no user here");
    }

    #[test]
    fn the_markdown_report_has_the_sections_and_no_absolute_paths() {
        let markdown = sample_capabilities().to_markdown();
        for heading in [
            "# larp GPU report",
            "## Adapter",
            "## D3D12 features",
            "## Agility SDK",
            "## Upscaler and frame-generation libraries",
            "## Diagnostics",
        ] {
            assert!(markdown.contains(heading), "missing {heading}");
        }
        assert!(markdown.contains("NVIDIA GeForce RTX 4070 Ti SUPER"));
        assert!(markdown.contains("| Raytracing tier (DXR) | 1.1 |"));
        assert!(markdown.contains("| Highest shader model | 6.7 |"));
        assert!(markdown.contains("**WARN**"));
        assert!(!markdown.contains("C:\\"));
    }

    #[test]
    fn the_json_report_is_one_object_with_stable_fields() {
        let json = sample_capabilities().to_json();
        assert!(json.starts_with('{'));
        assert!(json.trim_end().ends_with('}'));
        for field in [
            "\"schema\": 1",
            "\"generator\": \"larp gpu-report\"",
            "\"note\": \"diagnostic report only",
            "\"adapter\"",
            "\"features\"",
            "\"agility\"",
            "\"libraries\"",
            "\"other_adapters\"",
            "\"diagnostics\"",
            "\"device_error\": null",
            "\"status\": \"found\"",
        ] {
            assert!(json.contains(field), "missing {field}\n{json}");
        }
        // The object is valid enough to be read back: balanced braces and no
        // raw newline inside a string (every newline is an escape).
        assert_eq!(json.matches('{').count(), json.matches('}').count());
        assert_eq!(json.matches('[').count(), json.matches(']').count());
        assert!(json.contains("\"raytracing_tier\": 11"));
        assert!(json.contains("\"version\": \"310.2.1.0\""));
    }

    #[test]
    fn a_failed_device_query_is_a_report_and_not_an_error() {
        let mut capabilities = sample_capabilities();
        capabilities.adapter = None;
        capabilities.features = None;
        capabilities.device_error = Some("no adapter".to_owned());
        capabilities.diagnostics = diagnostics(None, None, None, &[], capabilities.device_error.as_deref());
        assert_eq!(capabilities.diagnostics[0].level, "fail");
        let markdown = capabilities.to_markdown();
        assert!(markdown.contains("**FAIL**"));
        assert!(markdown.contains("not available"));
        let json = capabilities.to_json();
        assert!(json.contains("\"adapter\": null"));
        assert!(json.contains("\"device_error\": \"no adapter\""));
    }

    #[test]
    fn device_failure_fixture_renders_fail_and_library_states() {
        let capabilities = device_failure_fixture();
        let markdown = capabilities.to_markdown();
        assert!(
            markdown.contains(
                "**FAIL**: no D3D12 host device: adapter #1 (Microsoft Basic Render Driver) does not make a D3D12 device"
            ),
            "{markdown}"
        );
        assert!(markdown.contains("| DLSS frame generation | nvngx_dlssg.dll | unreadable | beside larp.exe | not inspected |"), "{markdown}");
        assert!(markdown.contains("present in beside larp.exe but could not be read"), "{markdown}");
        assert!(markdown.contains("| FSR loader | amd_fidelityfx_loader_dx12.dll | found | fsr\\ | 2.2.1.0 |"), "{markdown}");
        assert!(markdown.contains("| Streamline PCL | sl.pcl.dll | missing | - | - |"), "{markdown}");
        assert!(markdown.contains("(no adapter was queried)"), "{markdown}");
        assert!(markdown.contains("(no device was queried)"), "{markdown}");
        let json = capabilities.to_json();
        assert!(json.contains("\"adapter\": null"));
        assert!(json.contains("\"features\": null"));
        assert!(json.contains("\"device_error\": \"adapter #1"));
        assert!(json.contains("\"status\": \"unreadable\""));
        assert!(json.contains("\"status\": \"missing\""));
        assert!(json.contains("\"status\": \"found\""));
    }

    #[test]
    fn unreadable_optional_library_is_detected_not_called_missing() {
        let dir = std::env::temp_dir().join(format!("larp-gpu-report-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nvngx_dlss.dll")).unwrap();
        let libraries = libraries_beside(Some(&dir));
        let dlss = libraries.iter().find(|library| library.file == "nvngx_dlss.dll").unwrap();
        assert_eq!(dlss.status, LibraryStatus::Unreadable);
        assert_eq!(dlss.location.as_deref(), Some("beside larp.exe"));
        let missing = libraries.iter().find(|library| library.file == "nvngx_dlssg.dll").unwrap();
        assert_eq!(missing.status, LibraryStatus::Missing);
        assert_eq!(missing.location, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn multi_adapter_non_nvidia_fixture_is_sharing_safe() {
        let mut capabilities = non_nvidia_multi_adapter_fixture();
        capabilities.diagnostics = diagnostics(
            capabilities.adapter.as_ref(),
            capabilities.features.as_ref(),
            capabilities.agility.as_ref(),
            &capabilities.libraries,
            None,
        );
        let markdown = capabilities.to_markdown();
        let json = capabilities.to_json();
        assert!(markdown.contains("AMD Radeon RX 7900 XTX"), "{markdown}");
        assert!(markdown.contains("AMD") && markdown.contains("0x1002"));
        assert!(markdown.contains("Intel(R) UHD Graphics 770"), "{markdown}");
        assert!(markdown.contains("| FSR loader | amd_fidelityfx_loader_dx12.dll | found | fsr\\ | 2.2.1.0 |"), "{markdown}");
        assert!(markdown.contains("| FSR upscaler | amd_fidelityfx_upscaler_dx12.dll | found | fsr\\ | no version resource |"), "{markdown}");
        assert!(markdown.contains("| DLSS super resolution | nvngx_dlss.dll | unreadable | beside larp.exe | not inspected |"), "{markdown}");
        assert!(markdown.contains("| Streamline interposer | sl.interposer.dll | missing | - | - |"), "{markdown}");
        assert!(markdown.contains("**WARN**"), "{markdown}");
        assert!(json.contains("\"status\": \"unreadable\""));
        assert!(json.contains("\"other_adapters\""));
        assert!(json.contains("\"description\": \"Intel(R) UHD Graphics 770\""));
        for output in [&markdown, &json] {
            let lower = output.to_ascii_lowercase();
            assert!(!output.contains("C:\\"), "absolute path leaked: {output}");
            assert!(!lower.contains("users\\"), "profile path leaked: {output}");
            assert!(!lower.contains("hostname"), "hostname field leaked: {output}");
            assert!(!lower.contains("serial"), "serial field leaked: {output}");
            assert!(!lower.contains("machine_guid"), "machine GUID field leaked: {output}");
        }
    }

    #[test]
    fn the_machine_name_and_domain_are_redacted_when_present() {
        for variable in ["COMPUTERNAME", "USERDOMAIN"] {
            let Ok(value) = std::env::var(variable) else { continue };
            let value = value.trim();
            if value.len() < 3 {
                continue;
            }
            let redacted = redact(&format!("seen on {value}"));
            assert!(!redacted.contains(value), "{variable} leaked: {redacted}");
            assert!(
                redacted.contains("<host>") || redacted.contains("<domain>"),
                "{variable} -> {redacted}"
            );
        }
    }

    /// Prints the fixtures used in the PR discussion when asked to; a normal
    /// `cargo test` run stays quiet.
    #[test]
    fn render_fixtures_for_review() {
        if std::env::var_os("LARP_REPORT_FIXTURES").is_none() {
            return;
        }
        let mut multi = non_nvidia_multi_adapter_fixture();
        multi.diagnostics = diagnostics(
            multi.adapter.as_ref(),
            multi.features.as_ref(),
            multi.agility.as_ref(),
            &multi.libraries,
            None,
        );
        println!("===== multi-adapter / non-NVIDIA fixture =====\n{}", multi.to_markdown());
        let failure = device_failure_fixture();
        println!("===== device creation failure fixture =====\n{}", failure.to_markdown());
        println!("===== device creation failure fixture (JSON) =====\n{}", failure.to_json());
    }

    #[test]
    fn missing_capabilities_warn_without_failing_the_report() {
        let features = Features {
            feature_level: "12_0".to_owned(),
            shader_model: Some(101),
            raytracing_tier: 10,
            enhanced_barriers: false,
            ..Default::default()
        };
        let diagnostics = diagnostics(None, Some(&features), None, &[], None);
        let texts: Vec<&str> = diagnostics.iter().map(|d| d.text.as_str()).collect();
        assert!(texts.iter().any(|text| text.contains("below 12_1")), "{texts:?}");
        assert!(texts.iter().any(|text| text.contains("raytracing tier is 1.0")), "{texts:?}");
        assert!(texts.iter().any(|text| text.contains("6.5")), "{texts:?}");
        assert!(texts.iter().any(|text| text.contains("enhanced barriers")), "{texts:?}");
        assert!(texts.iter().any(|text| text.contains("0 of 0")), "{texts:?}");
        assert!(diagnostics.iter().all(|d| d.level != "fail"));
    }
}
