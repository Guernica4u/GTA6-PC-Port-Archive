//! Whether this build can drive the adapter the launcher picked, named
//! before a run starts: a run that dies at the game's first pipeline says
//! nothing useful, a warning that says what was found does.

use victory_shader::emit::host::{AdapterInfo, GpuVendor};

/// Microsoft's vendor ID: the Basic Render Driver (DXGI's software adapter)
/// is the one adapter of it a PC normally has.
const VENDOR_MICROSOFT: u32 = 0x1414;

/// Why the selected adapter cannot drive a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UnsupportedGpu {
    /// DXGI enumerated no adapter at all: there is no D3D12 device to make.
    NoDevice,
    /// A software renderer (the Microsoft Basic Render Driver), not a
    /// hardware GPU: every draw would run on the processor.
    Software {
        name: String,
        vendor_id: u32,
        device_id: u32,
    },
    /// A vendor this build has no path for: only AMD, NVIDIA and Intel are
    /// driven.
    UnknownVendor {
        name: String,
        vendor_id: u32,
        device_id: u32,
    },
}

impl UnsupportedGpu {
    /// What to tell the player, with what was detected and why it cannot be
    /// driven.
    pub(super) fn message(&self) -> String {
        match self {
            Self::NoDevice => "Unsupported GPU: DXGI found no adapter with a D3D12 device. ReVIctory drives \
                 AMD, NVIDIA and Intel GPUs with Shader Model 6.6; this run would stop at the game's first \
                 pipeline. Install a Direct3D 12 driver and start again."
                .to_owned(),
            Self::Software { name, vendor_id, device_id } => format!(
                "Unsupported GPU: {name} (vendor 0x{vendor_id:04x}, device 0x{device_id:04x}) is a \
                 software renderer without a hardware D3D12 device. ReVIctory drives AMD, NVIDIA and \
                 Intel GPUs; this run would stop at the game's first pipeline. Select a hardware GPU \
                 in the launcher and start again."
            ),
            Self::UnknownVendor { name, vendor_id, device_id } => format!(
                "Unsupported GPU: {name} (vendor 0x{vendor_id:04x}, device 0x{device_id:04x}) is not an \
                 adapter this build can drive: it has a path for AMD, NVIDIA and Intel GPUs only. This \
                 run would stop at the game's first pipeline."
            ),
        }
    }
}

/// The warning for `gpu`, or `None` when the build can drive it.
///
/// The three cases are the ones that end a run at its first pipeline: no
/// D3D12 device at all ([`UnsupportedGpu::NoDevice`]), the software adapter
/// ([`UnsupportedGpu::Software`]), and a vendor this build has no path for
/// ([`UnsupportedGpu::UnknownVendor`]).
pub(super) fn unsupported(gpu: Option<&AdapterInfo>) -> Option<UnsupportedGpu> {
    let Some(gpu) = gpu else {
        return Some(UnsupportedGpu::NoDevice);
    };
    let detected = gpu.name.trim();
    let name = if detected.is_empty() {
        format!("{} adapter", gpu.vendor.label())
    } else {
        detected.to_owned()
    };
    // The Basic Render Driver is DXGI's software adapter; its vendor is
    // Microsoft's (0x1414), and some drivers spell the name out instead.
    let lower = name.to_ascii_lowercase();
    let software = gpu.vendor_id == VENDOR_MICROSOFT
        || lower.contains("basic render")
        || lower.contains("software adapter");
    if software {
        return Some(UnsupportedGpu::Software {
            name,
            vendor_id: gpu.vendor_id,
            device_id: gpu.device_id,
        });
    }
    match gpu.vendor {
        GpuVendor::Nvidia | GpuVendor::Amd | GpuVendor::Intel => None,
        GpuVendor::Other(_) => Some(UnsupportedGpu::UnknownVendor {
            name,
            vendor_id: gpu.vendor_id,
            device_id: gpu.device_id,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_shader::emit::host::{VENDOR_AMD, VENDOR_INTEL, VENDOR_NVIDIA};

    fn adapter(vendor_id: u32, device_id: u32, name: &str) -> AdapterInfo {
        AdapterInfo {
            vendor: GpuVendor::from_vendor_id(vendor_id),
            vendor_id,
            device_id,
            name: name.to_owned(),
            vram_mb: 8192,
        }
    }

    /// The vendors the build has a path for start.
    #[test]
    fn the_vendors_we_drive_are_supported() {
        for (vendor_id, name) in [
            (VENDOR_NVIDIA, "NVIDIA GeForce RTX 4070 SUPER"),
            (VENDOR_AMD, "AMD Radeon RX 9070 XT"),
            (VENDOR_INTEL, "Intel(R) Arc(TM) A770 Graphics"),
        ] {
            assert_eq!(
                unsupported(Some(&adapter(vendor_id, 0x1234, name))),
                None,
                "{name}"
            );
        }
    }

    /// The Microsoft Basic Render Driver is a software adapter, and the
    /// warning says which one it found.
    #[test]
    fn the_microsoft_basic_render_driver_is_named_as_software() {
        let gpu = adapter(0x1414, 0x008c, "Microsoft Basic Render Driver");
        let why = unsupported(Some(&gpu)).expect("a software adapter is not driven");
        assert!(matches!(why, UnsupportedGpu::Software { .. }), "{why:?}");
        let message = why.message();
        assert!(
            message.contains("Microsoft Basic Render Driver"),
            "{message}"
        );
        assert!(message.contains("vendor 0x1414"), "{message}");
        assert!(message.contains("device 0x008c"), "{message}");
        assert!(message.contains("software"), "{message}");
    }

    /// An adapter of another vendor is refused and named, with its IDs.
    #[test]
    fn an_unknown_vendor_is_refused_and_named() {
        let gpu = adapter(0x1234, 0x5678, "Acme VGA");
        let why = unsupported(Some(&gpu)).expect("an unknown vendor is not driven");
        assert!(
            matches!(why, UnsupportedGpu::UnknownVendor { .. }),
            "{why:?}"
        );
        let message = why.message();
        assert!(message.contains("Acme VGA"), "{message}");
        assert!(message.contains("vendor 0x1234"), "{message}");
        assert!(message.contains("device 0x5678"), "{message}");
        assert!(
            message.contains("not an adapter this build can drive"),
            "{message}"
        );
    }

    /// With no adapter at all there is no D3D12 device to make, and the
    /// warning says so.
    #[test]
    fn no_adapter_names_the_missing_d3d12_device() {
        let why = unsupported(None).expect("no adapter is not driven");
        assert!(matches!(why, UnsupportedGpu::NoDevice), "{why:?}");
        let message = why.message();
        assert!(
            message.contains("no adapter with a D3D12 device"),
            "{message}"
        );
        assert!(message.contains("first pipeline"), "{message}");
    }
}
