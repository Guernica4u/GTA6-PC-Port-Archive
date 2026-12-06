//! The GPUs of this PC, from DXGI (no device is made): the launcher's GPU
//! badge, its adapter list and the defaults it picks by vendor.

use windows::Win32::Graphics::Dxgi::*;

/// PCI vendor IDs for common discrete GPU vendors.
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_NVIDIA: u32 = 0x10de;
pub const VENDOR_INTEL: u32 = 0x8086;

/// GPU vendor classification for adapter detection and compatibility switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
    Other(u32),
}

impl GpuVendor {
    pub const fn from_vendor_id(vendor_id: u32) -> Self {
        match vendor_id {
            VENDOR_AMD => Self::Amd,
            VENDOR_NVIDIA => Self::Nvidia,
            VENDOR_INTEL => Self::Intel,
            other => Self::Other(other),
        }
    }

    pub const fn is_nvidia(self) -> bool {
        matches!(self, Self::Nvidia)
    }
}

/// Summary of the preferred hardware D3D12 adapter (DXGI-only, no device creation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub vendor: GpuVendor,
    pub vendor_id: u32,
    pub device_id: u32,
    pub name: String,
    pub vram_mb: u64,
}

impl AdapterInfo {
    /// Compact display name with repetitive vendor prefixes trimmed for UI chips.
    pub fn short_name(&self) -> String {
        let trimmed = self.name.trim();
        for prefix in [
            "AMD Radeon(TM) ",
            "AMD Radeon ",
            "Radeon(TM) ",
            "Radeon ",
            "NVIDIA GeForce ",
            "NVIDIA ",
            "Intel(R) Arc(TM) ",
            "Intel(R) ",
        ] {
            if let Some(rest) = trimmed.strip_prefix(prefix)
                && !rest.is_empty()
            {
                return rest.trim().to_owned();
            }
        }
        trimmed.to_owned()
    }
}

fn info_from_desc(desc: &DXGI_ADAPTER_DESC1) -> AdapterInfo {
    let name = String::from_utf16_lossy(&desc.Description)
        .trim_end_matches('\0')
        .trim()
        .to_owned();
    AdapterInfo {
        vendor: GpuVendor::from_vendor_id(desc.VendorId),
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        name,
        vram_mb: (desc.DedicatedVideoMemory as u64) >> 20,
    }
}

/// The preferred hardware adapter: the high-performance one with the most
/// memory, as the layer picks it.
pub fn probe_preferred_adapter() -> Option<AdapterInfo> {
    // SAFETY: plain read-only DXGI enumeration queries.
    unsafe {
        if let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0)) {
            let mut best: Option<(usize, AdapterInfo)> = None;
            for index in 0.. {
                let Ok(adapter) = factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                    index,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                ) else {
                    break;
                };
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                if software(&desc) {
                    continue;
                }
                let vram = desc.DedicatedVideoMemory;
                if best.as_ref().is_none_or(|(best_vram, _)| vram > *best_vram) {
                    best = Some((vram, info_from_desc(&desc)));
                }
            }
            if let Some((_, info)) = best {
                return Some(info);
            }
        }
        probe_all_adapters().into_iter().next()
    }
}

/// Enumerates all unique hardware (non-software) D3D12 DXGI adapters on this
/// machine, sorted by dedicated VRAM descending (discrete GPUs first).
pub fn probe_all_adapters() -> Vec<AdapterInfo> {
    let mut out: Vec<(u64, AdapterInfo)> = Vec::new();
    let mut seen_luids: Vec<(u32, i32)> = Vec::new();
    // SAFETY: plain read-only DXGI enumeration queries.
    unsafe {
        let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)) else {
            return Vec::new();
        };
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if software(&desc) {
                continue;
            }
            let luid = (desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart);
            if seen_luids.contains(&luid) {
                continue;
            }
            seen_luids.push(luid);
            out.push((desc.DedicatedVideoMemory as u64, info_from_desc(&desc)));
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, info)| info).collect()
}

fn software(desc: &DXGI_ADAPTER_DESC1) -> bool {
    desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
        || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8c)
}
