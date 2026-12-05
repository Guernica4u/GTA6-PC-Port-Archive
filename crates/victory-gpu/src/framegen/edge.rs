//! AMD's frame-interpolation passes swapped for patched ones, while the
//! generator is made ([`create`]). Each pipeline is found by the DXBC
//! checksum of the bytecode the DLL creates it from; its root signature is
//! AMD's own.
//!
//! The screen-edge fade (`patches/fsr3-edge-fade.patch`,
//! `<VICTORY_FIDELITYFX_DIR>/fg-edge/interpolation.dxil`): near a screen
//! edge the half-way warp samples past the frame, and the pass smears or
//! inpaints a band there while the camera moves. The patched pass blends
//! toward the current real frame where the warp distance reaches the edge
//! (a feather of at most 12 px); a still border is left as it is.
//! `VICTORY_FIDELITYFX_FRAMEGEN_FIX_EDGE=0` switches it off.
//!
//! The player's vehicle ([`super::vehicle`],
//! `patches/fsr3-vehicle-mask.patch` on top,
//! `<VICTORY_FIDELITYFX_DIR>/fg-vehicle/`): the disocclusion pass is swapped
//! too, for the variant of the generator's depth (standard or inverted), and
//! the interpolation pass is the vehicle one, with the edge fade or without
//! it (`interpolation-no-edge.dxil`). Both or neither: the vehicle
//! correction is on only for a generator whose two passes were swapped.
//! `VICTORY_FIDELITYFX_FRAMEGEN_FIX_VEHICLE=0` switches it off.
//!
//! With both off, AMD's passes are kept.
//! The passes are built by `setup.sh fsr4`.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_SHADER_BYTECODE, ID3D12Device, ID3D12Device_Vtbl,
};
use windows::core::{GUID, HRESULT, Interface};

use crate::hook;

/// DXBC container checksums of the interpolation pass's permutations in
/// `amd_fidelityfx_framegeneration_dx12.dll` of FidelityFX SDK v2.4.0
/// (sha256 e6843252…), the DLL `setup.sh fsr4` fetches.
const INTERPOLATION: [u128; 4] = [
    0x42087d2125b40d15faf70440a3b81524,
    0xb95690a05f2a575a6b8dc591b5f24ee4,
    0x857e089c7bff8ca919a3ef6d20f5458c,
    0x28d8b64d8cde6d69353fda45537b1c44,
];

/// The same DLL's disocclusion-mask pass permutations.
const DISOCCLUSION: [u128; 8] = [
    0x65ea28952e20124c42d0b201d611f697,
    0x69066bbea278225532180a1ba949bc87,
    0x5083f9e65fa2b31cbfd747e42eac194a,
    0x965cde2b6e2c1a2c8ed242273a8d0c3e,
    0x6c946cbe30564cf4b25f560b8d1b24ff,
    0xaacc252bfd9144d0c612990c36bc794b,
    0xb6f7960897972fe0b433c3bade10d412,
    0x40500befd1463504f09f589f7c3f93de,
];

const INTERPOLATION_PASS: u8 = 1;
const DISOCCLUSION_PASS: u8 = 2;

/// The folder frame generation's DLL was loaded from ([`super::load`]).
/// Set after the host device is created.
static FOLDER: OnceLock<PathBuf> = OnceLock::new();
/// Whether the host device's pipeline creation is hooked ([`install`]).
static HOOKED: AtomicBool = AtomicBool::new(false);
/// The replacement bytecode, read when the first generator is made.
static SHADERS: OnceLock<Shaders> = OnceLock::new();

#[derive(Default)]
struct Shaders {
    /// The edge fade's interpolation pass, if it is there.
    edge: Option<Vec<u8>>,
    vehicle: Option<VehicleShaders>,
}

struct VehicleShaders {
    /// Vehicle tags, with the edge fade if it is on.
    interpolation: Vec<u8>,
    disocclusion: Vec<u8>,
    disocclusion_inverted: Vec<u8>,
    /// The vehicle-mask passes, in order: nearest, mark, rows, columns, field.
    mask: [Vec<u8>; 5],
}

thread_local! {
    /// While a generator is made on this thread: whether its depth is
    /// inverted, and the passes swapped so far.
    static MAKING: Cell<Option<(bool, u8)>> = const { Cell::new(None) };
}

/// Frame generation's DLL is in `dir`: the shaders are looked for beside it.
pub(super) fn loaded(dir: &Path) {
    let _ = FOLDER.set(dir.to_path_buf());
}

/// A complete DXBC container.
fn read_shader(path: &Path) -> Result<Vec<u8>, String> {
    let shader = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let length = shader
        .get(24..28)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    if !shader.starts_with(b"DXBC") || length != Some(shader.len()) {
        return Err(format!("{}: not a complete DXBC container", path.display()));
    }
    Ok(shader)
}

fn edge_switch() -> bool {
    !std::env::var_os("VICTORY_FIDELITYFX_FRAMEGEN_FIX_EDGE").is_some_and(|v| v == "0")
}

fn vehicle_switch() -> bool {
    !std::env::var_os("VICTORY_FIDELITYFX_FRAMEGEN_FIX_VEHICLE").is_some_and(|v| v == "0")
}

/// Hooks the host device's compute pipeline creation, if the built-in
/// FSR 3.1 generator may be used (`VICTORY_FIDELITYFX_FRAMEGEN=1`, or `4`,
/// which falls back to it) and either fix is on. Before the device is used;
/// the hook passes every call through outside [`create`].
pub(crate) fn install(device: &ID3D12Device) {
    if !std::env::var_os("VICTORY_FIDELITYFX_FRAMEGEN").is_some_and(|v| v == "1" || v == "4") {
        return;
    }
    if !edge_switch() && !vehicle_switch() {
        tracing::info!(
            "FidelityFX frame generation: AMD's passes kept (VICTORY_FIDELITYFX_FRAMEGEN_FIX_EDGE=0 and VICTORY_FIDELITYFX_FRAMEGEN_FIX_VEHICLE=0)"
        );
        return;
    }
    // SAFETY: the host device, not yet used by any other thread. The entry
    // has the type of ID3D12Device::CreateComputePipelineState.
    let installed = unsafe {
        hook::install(device.as_raw(), std::ptr::null(), |table| {
            let _: fn(&ID3D12Device_Vtbl) = |v| {
                let _ = [v.CreateComputePipelineState, create_compute];
            };
            table[hook::method!(ID3D12Device_Vtbl.CreateComputePipelineState)] =
                create_compute as *const () as usize;
        })
    };
    HOOKED.store(installed, Ordering::Release);
    if !installed {
        tracing::warn!(
            "FidelityFX frame generation: AMD's passes kept (the host device is hooked already, by the D3D12 recorder)"
        );
    }
}

fn shaders() -> &'static Shaders {
    SHADERS.get_or_init(|| {
        let Some(folder) = FOLDER.get() else {
            return Shaders::default();
        };
        let edge = if edge_switch() {
            read_shader(&folder.join("fg-edge").join("interpolation.dxil"))
                .inspect_err(|why| {
                    tracing::warn!("FidelityFX frame generation: no screen-edge fade ({why}; run ./setup.sh fsr4)")
                })
                .ok()
        } else {
            tracing::info!(
                "FidelityFX frame generation: screen-edge fade off (VICTORY_FIDELITYFX_FRAMEGEN_FIX_EDGE=0)"
            );
            None
        };
        let vehicle = if vehicle_switch() {
            let dir = folder.join("fg-vehicle");
            let read = |name: &str| read_shader(&dir.join(name));
            (|| {
                Ok::<_, String>(VehicleShaders {
                    interpolation: read(if edge_switch() {
                        "interpolation.dxil"
                    } else {
                        "interpolation-no-edge.dxil"
                    })?,
                    disocclusion: read("disocclusion.dxil")?,
                    disocclusion_inverted: read("disocclusion-inverted.dxil")?,
                    mask: [
                        read("vehicle-nearest.dxil")?,
                        read("vehicle-mask.dxil")?,
                        read("vehicle-rows.dxil")?,
                        read("vehicle-columns.dxil")?,
                        read("vehicle-field.dxil")?,
                    ],
                })
            })()
            .inspect_err(|why| {
                tracing::warn!("FidelityFX frame generation: no player-vehicle correction ({why}; run ./setup.sh fsr4)")
            })
            .ok()
        } else {
            tracing::info!(
                "FidelityFX frame generation: player-vehicle correction off (VICTORY_FIDELITYFX_FRAMEGEN_FIX_VEHICLE=0)"
            );
            None
        };
        Shaders { edge, vehicle }
    })
}

/// The vehicle-mask passes' bytecode, with their shared root signature: the
/// nearest still body, the seed mark, its spread along rows and columns,
/// the distortion field.
pub(super) fn vehicle_mask_shaders() -> Option<[&'static [u8]; 5]> {
    shaders()
        .vehicle
        .as_ref()
        .map(|c| c.mask.each_ref().map(Vec::as_slice))
}

/// Makes the generator with `f`, swapping its passes; `inverted`: its depth
/// is inverted. Also whether the player-vehicle correction is on for it.
pub(super) fn create<T>(inverted: bool, f: impl FnOnce() -> T) -> (T, bool) {
    if !HOOKED.load(Ordering::Acquire) {
        return (f(), false);
    }
    let shaders = shaders();
    if shaders.edge.is_none() && shaders.vehicle.is_none() {
        return (f(), false);
    }
    MAKING.with(|making| {
        making.set(Some((inverted, 0)));
        let made = f();
        let swapped = making.replace(None).map_or(0, |(_, swapped)| swapped);
        let vehicle = shaders.vehicle.is_some() && swapped == INTERPOLATION_PASS | DISOCCLUSION_PASS;
        // The swapped interpolation pass has the fade whenever it is on.
        let edge = edge_switch() && swapped & INTERPOLATION_PASS != 0;
        if shaders.vehicle.is_some() && !vehicle && swapped & INTERPOLATION_PASS != 0 {
            tracing::warn!(
                "FidelityFX frame generation: the disocclusion pass did not match the DLL's; the player-vehicle correction is off"
            );
        }
        match (edge, vehicle) {
            (true, true) => tracing::info!(
                inverted,
                "FidelityFX frame generation: screen-edge fade and player-vehicle correction active"
            ),
            (false, true) => tracing::info!(
                inverted,
                "FidelityFX frame generation: player-vehicle correction active"
            ),
            (true, false) => tracing::info!("FidelityFX frame generation: screen-edge fade active"),
            (false, false) => tracing::warn!(
                "FidelityFX frame generation: the patched shaders did not match the DLL's passes; AMD's are kept"
            ),
        }
        (made, vehicle)
    })
}

/// The DXBC checksum of a container's bytecode.
///
/// # Safety
/// `code` describes readable bytes, or none.
unsafe fn checksum(code: &D3D12_SHADER_BYTECODE) -> Option<u128> {
    if code.pShaderBytecode.is_null() || code.BytecodeLength < 32 {
        return None;
    }
    // SAFETY: the caller's; at least 32 bytes.
    let header = unsafe { &*code.pShaderBytecode.cast::<[u8; 20]>() };
    (header[..4] == *b"DXBC").then(|| u128::from_be_bytes(header[4..20].try_into().unwrap()))
}

unsafe extern "system" fn create_compute(
    this: *mut c_void,
    desc: *const D3D12_COMPUTE_PIPELINE_STATE_DESC,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: installed on the host device only; the caller owns the
    // description and the other pointers.
    unsafe {
        let create = hook::orig::<ID3D12Device_Vtbl>(this).CreateComputePipelineState;
        MAKING.with(|making| {
            let (Some((inverted, swapped)), Some(shaders), Some(original)) =
                (making.get(), SHADERS.get(), desc.as_ref())
            else {
                return create(this, desc, iid, out);
            };
            let Some(hash) = checksum(&original.CS) else {
                return create(this, desc, iid, out);
            };
            let (pass, code) = if INTERPOLATION.contains(&hash) {
                let code = shaders
                    .vehicle
                    .as_ref()
                    .map(|c| &c.interpolation)
                    .or(shaders.edge.as_ref());
                (INTERPOLATION_PASS, code)
            } else if DISOCCLUSION.contains(&hash) {
                let code = shaders.vehicle.as_ref().map(|c| {
                    if inverted {
                        &c.disocclusion_inverted
                    } else {
                        &c.disocclusion
                    }
                });
                (DISOCCLUSION_PASS, code)
            } else {
                return create(this, desc, iid, out);
            };
            let Some(code) = code else {
                return create(this, desc, iid, out);
            };
            // AMD's root signature, borrowed; only the bytecode changes.
            let mut patched = ManuallyDrop::new(desc.read());
            patched.CS = D3D12_SHADER_BYTECODE {
                pShaderBytecode: code.as_ptr().cast(),
                BytecodeLength: code.len(),
            };
            let result = create(this, &*patched, iid, out);
            if result.is_ok() {
                making.set(Some((inverted, swapped | pass)));
                result
            } else {
                tracing::warn!(
                    pass,
                    hr = format_args!("{:#x}", result.0),
                    "FidelityFX frame generation: a patched pipeline was refused; AMD's is used"
                );
                create(this, desc, iid, out)
            }
        })
    }
}
