//! AMD Radeon Anti-Lag 2 (`VICTORY_ANTILAG2=1`, or the F1 menu's
//! "Anti-Lag 2" row; off by default, remembered when changed in the menu).
//! The AMD driver delays the start of each game tick just enough that the
//! input it reads is as fresh as possible when the frame reaches the screen,
//! instead of the CPU running ahead of a GPU-bound frame queue.
//!
//! Ported from larp-amd (`iceboerg00/larp-amd` `493d193`, `719755d`,
//! `ee36990`; itself from eikkapine/jaxe), with the per-frame call made the
//! way AMD's SDK does it (`GPUOpen-LibrariesAndSDKs/AntiLag2-SDK`,
//! `ffx_antilag2_dx12.h`):
//!
//! - `Initialize`: `AmdExtD3DCreateInterface(device, IID_IAmdExtAntiLagApi)`
//!   from the already-loaded `amdxc64.dll`, then one `APIData_v1` with mode
//!   2 (off).
//! - `Update(enable, maxFPS)`, once per frame right before the application
//!   reads its input: an `APIData_v1` with the mode (1 on, 2 off) only when
//!   the mode changed, then `UpdateAntiLagState(nullptr)`: that null call is
//!   the frame's mark, where the driver sleeps.
//!
//! Where: at the start of `frame_game_state_ingame_tick_q`, the title's
//! in-game tick on its update thread, which reads the pads and then updates
//! the game (`apps/victory` `antilag_hook`; the same place larp's Reflex and
//! larp-amd's Anti-Lag 2 use). Outside the game (menus, loading screens) no
//! tick runs and the driver is not called; the last mode it was given stands.
//!
//! With FSR frame generation (the SDK's "FSR 3 Frame Generation Support"),
//! before each present through FFX's frame generation swap chain
//! ([`before_fg_present`], on the presenting thread, the frame's lists sent):
//!
//! - `MarkEndOfFrameRendering`: an `APIData_v2` with `signalEndOfFrameIdx`,
//!   while on.
//! - The swap chain's private data `IID_IFfxAntiLag2Data`: the address of
//!   the SDK `Context` ([`Api`]) and whether it is on. FFX's swap chain (FSR
//!   3.1.1 on, FSR 4's frame generation too) reads it and calls
//!   `SetFrameGenFrameType` itself before each frame it presents, generated
//!   or not, so the driver paces the real frames only.
//!
//! - Off by default: nothing is looked for, loaded or called until it is
//!   asked for. Turning it off gives the driver mode 2 at the next tick, once.
//! - With frame generation by default; `VICTORY_ANTILAG2_FG=0` pauses it
//!   while frames are generated ([`crate::framegen::generating`]) instead,
//!   as before the frame generation part was wired.
//! - A silent no-op, logged once, on a card of another make (`amdxc64.dll`
//!   not loaded) or a driver without the interface. A tick without the
//!   option costs one atomic load; a present, one `OnceLock` read.
//! - `maxFPS` stays 0 (no driver frame cap): ReVIctory's own framerate cap
//!   keeps doing that.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::core::{GUID, HRESULT, Interface};

/// `IAmdExtAntiLagApi` (`44085fbe-e839-40c5-bf38-0ebc5ab4d0a6`).
const IID_ANTI_LAG: GUID = GUID::from_u128(0x44085fbe_e839_40c5_bf38_0ebc5ab4d0a6);

/// The SDK's `APIData_v1` (32 bytes).
#[repr(C)]
struct ApiDataV1 {
    size: u32,
    version: u32,
    /// [`MODE_ON`] or [`MODE_OFF`].
    mode: u32,
    control: *const u8,
    control_len: u32,
    max_fps: u32,
}
const _: () = assert!(size_of::<ApiDataV1>() == 32);

/// The SDK's modes (`eMode`: 1 on, 2 off).
const MODE_ON: u32 = 1;
const MODE_OFF: u32 = 2;

impl ApiDataV1 {
    fn mode(mode: u32) -> ApiDataV1 {
        ApiDataV1 {
            size: size_of::<ApiDataV1>() as u32,
            version: 1,
            mode,
            control: std::ptr::null(),
            control_len: 0,
            max_fps: 0,
        }
    }
}

/// The SDK's `APIData_v2` (176 bytes): the frame generation signals.
#[repr(C)]
struct ApiDataV2 {
    size: u32,
    version: u32,
    /// The header's `Flags` bit field, as MSVC lays it out (from bit 0):
    /// two unused bits, then [`SIGNAL_FG_FRAME_TYPE`], `isInterpolatedFrame`,
    /// `signalGetUserInputIdx`, [`SIGNAL_END_OF_FRAME`].
    flags: u32,
    frame_idx: u64,
    reserved: [u64; 19],
}
const _: () = assert!(size_of::<ApiDataV2>() == 176);

/// `Flags::signalFgFrameType` (bit 2): sent by FFX's swap chain, not by us.
#[cfg(test)]
const SIGNAL_FG_FRAME_TYPE: u32 = 1 << 2;
/// `Flags::signalEndOfFrameIdx` (bit 5): `MarkEndOfFrameRendering`.
const SIGNAL_END_OF_FRAME: u32 = 1 << 5;

impl ApiDataV2 {
    /// As the SDK's `SetFrameGenParamsInternal`: frame index 0.
    fn flags(flags: u32) -> ApiDataV2 {
        ApiDataV2 {
            size: size_of::<ApiDataV2>() as u32,
            version: 2,
            flags,
            frame_idx: 0,
            reserved: [0; 19],
        }
    }
}

/// `IID_IFfxAntiLag2Data` (`5083ae5b-8070-4fca-8ee5-3582dd367d13`): the
/// swap chain private data FFX's frame generation swap chain reads.
const IID_FFX_ANTI_LAG2_DATA: GUID = GUID::from_u128(0x5083ae5b_8070_4fca_8ee5_3582dd367d13);

/// The SDK README's `AntiLag2Data`: the `Context` and whether it is on.
#[repr(C)]
struct FfxAntiLag2Data {
    context: *const Api,
    enabled: bool,
}
const _: () = assert!(size_of::<FfxAntiLag2Data>() == 16);

/// `IUnknown`, then `UpdateAntiLagState(void*)`.
#[repr(C)]
struct Vtbl {
    _query_interface: usize,
    _add_ref: usize,
    release: unsafe extern "system" fn(this: *mut c_void) -> u32,
    update_anti_lag_state:
        unsafe extern "system" fn(this: *mut c_void, data: *mut c_void) -> HRESULT,
}

/// The SDK's `Context` (`m_pAntiLagAPI`, `m_enabled`, `m_maxFPS`), owning
/// one reference to the driver's `IAmdExtAntiLagApi`. Laid out as the
/// header has it: FFX's swap chain is given its address and reads the
/// interface from it. It lives in [`API`], a static, so that address holds
/// for the whole run.
#[repr(C)]
struct Api {
    raw: *mut c_void,
    enabled: AtomicBool,
    /// `m_maxFPS`: 0, as the driver was told (no driver frame cap).
    _max_fps: AtomicU32,
}
const _: () = assert!(size_of::<Api>() == 16);
// SAFETY: a driver COM object. The SDK has it called from the game thread
// (`Update`), the render thread (`MarkEndOfFrameRendering`) and FFX's
// presentation thread (`SetFrameGenFrameType`) at once; our own calls that
// change its mode are made with `GIVING` held.
unsafe impl Send for Api {}
// SAFETY: as above.
unsafe impl Sync for Api {}

impl Api {
    /// `UpdateAntiLagState(data)`: null is the frame's mark.
    fn call(&self, data: *mut c_void) -> HRESULT {
        // SAFETY: a live interface from `AmdExtD3DCreateInterface`, whose
        // first word is its vtable; `data` is null or lives through the call.
        unsafe {
            let vtbl = *self.raw.cast::<*const Vtbl>();
            ((*vtbl).update_anti_lag_state)(self.raw, data)
        }
    }

    /// `UpdateAntiLagState(data)`: `None` is the frame's mark.
    fn update(&self, data: Option<&mut ApiDataV1>) -> HRESULT {
        self.call(data.map_or(std::ptr::null_mut(), |d| {
            std::ptr::from_mut(d).cast::<c_void>()
        }))
    }

    /// The SDK's `MarkEndOfFrameRendering`.
    fn end_of_frame(&self) -> HRESULT {
        let mut data = ApiDataV2::flags(SIGNAL_END_OF_FRAME);
        self.call(std::ptr::from_mut(&mut data).cast::<c_void>())
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        // SAFETY: the one reference `AmdExtD3DCreateInterface` handed out.
        unsafe {
            let vtbl = *self.raw.cast::<*const Vtbl>();
            ((*vtbl).release)(self.raw);
        }
    }
}

/// The driver's interface, or why there is none: looked for at the first
/// tick that wants it, never while the option is off.
static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// Whether the driver was last given mode on.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Frames the driver paced (frame marks given while on), for the menu.
static PACED: AtomicU64 = AtomicU64::new(0);
/// Serializes the driver's calls.
static GIVING: Mutex<()> = Mutex::new(());

/// Whether the driver should pace this tick: asked for, and either no
/// frames are generated or it goes along with frame generation (`with_fg`).
fn should_run(wanted: bool, generating: bool, with_fg: bool) -> bool {
    wanted && (with_fg || !generating)
}

/// Whether Anti-Lag 2 keeps pacing while FSR frame generation runs, through
/// the SDK's frame generation part (default), or steps aside then
/// (`VICTORY_ANTILAG2_FG=0`).
fn with_fg() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ANTILAG2_FG").is_none_or(|v| v != "0"))
}

fn create(device: &ID3D12Device) -> Result<Api, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    type Create = unsafe extern "system" fn(
        outer: *mut c_void,
        riid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT;
    // SAFETY: looks up a module the process already loaded; no reference is taken.
    let module = unsafe { GetModuleHandleA(c"amdxc64.dll".as_ptr().cast()) };
    if module.is_null() {
        return Err(
            "amdxc64.dll is not loaded (not an AMD card, or not its D3D12 driver)".to_owned(),
        );
    }
    // SAFETY: a loaded module and a NUL-terminated name.
    let proc = unsafe { GetProcAddress(module, c"AmdExtD3DCreateInterface".as_ptr().cast()) }
        .ok_or_else(|| "the driver does not export AmdExtD3DCreateInterface".to_owned())?;
    // SAFETY: the SDK's signature for this export (`__cdecl`, the one x64 convention).
    let create: Create = unsafe { std::mem::transmute(proc) };
    let mut out = std::ptr::null_mut();
    // SAFETY: the host device as the outer object, an IID and a local out slot.
    let hr = unsafe { create(device.as_raw(), &IID_ANTI_LAG, &mut out) };
    if hr.is_err() || out.is_null() {
        return Err(format!("the driver gave no IAmdExtAntiLagApi ({hr:?})"));
    }
    let api = Api {
        raw: out,
        enabled: AtomicBool::new(false),
        _max_fps: AtomicU32::new(0),
    };
    // As the SDK's Initialize: off until the first tick that wants it.
    let hr = api.update(Some(&mut ApiDataV1::mode(MODE_OFF)));
    if hr.is_err() {
        return Err(format!(
            "the driver refused Anti-Lag 2's initialization ({hr:?})"
        ));
    }
    Ok(api)
}

/// The interface, made on the first call that may make it (`make`).
fn api(make: bool) -> Option<&'static Api> {
    let made = if make {
        API.get_or_init(|| {
            let made = crate::host::made_host()
                .ok_or_else(|| "no host D3D12 device yet".to_owned())
                .and_then(|h| create(&h.device));
            match &made {
                Ok(_) => tracing::info!("Anti-Lag 2: AMD driver interface ready"),
                Err(why) => tracing::warn!("Anti-Lag 2 was asked for but is unavailable: {why}"),
            }
            made
        })
    } else {
        API.get()?
    };
    made.as_ref().ok()
}

/// The start of one game tick, on the title's update thread, before the tick
/// reads the pads: the SDK's `Update`. Cheap when the option is off.
pub fn tick_start() {
    let wanted = crate::live::ANTILAG2.get();
    // Off, and the driver is not on: nothing to load or take back.
    if !wanted && !ENABLED.load(Relaxed) {
        return;
    }
    let run = should_run(wanted, crate::framegen::generating(), with_fg());
    let _one = GIVING.lock().unwrap_or_else(PoisonError::into_inner);
    let was = ENABLED.load(Relaxed);
    if !run && !was {
        return;
    }
    // Only a tick that runs may make the interface.
    let Some(api) = api(run) else {
        return;
    };
    if run != was {
        let hr = api.update(Some(&mut ApiDataV1::mode(if run {
            MODE_ON
        } else {
            MODE_OFF
        })));
        if hr.is_err() {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    ?hr,
                    run,
                    "Anti-Lag 2: the driver refused a mode change (said once)"
                )
            });
            return;
        }
        ENABLED.store(run, Relaxed);
        api.enabled.store(run, Relaxed);
        if wanted {
            tracing::info!(
                "Anti-Lag 2 {}",
                if run {
                    "on"
                } else {
                    "paused while frames are generated"
                }
            );
        } else {
            tracing::info!("Anti-Lag 2 off");
        }
        if !run {
            return;
        }
    }
    // The frame's mark: where the driver sleeps. S_FALSE is fine too.
    let hr = api.update(None);
    if hr.is_err() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                ?hr,
                "Anti-Lag 2: the driver refused a frame's update (said once)"
            )
        });
    } else {
        PACED.fetch_add(1, Relaxed);
    }
}

/// Just before a present through FFX's frame generation swap chain, on the
/// presenting thread, once the frame's rendering is sent: the SDK's frame
/// generation part. While on, `MarkEndOfFrameRendering`; and at every such
/// present, the swap chain's `IID_IFfxAntiLag2Data` (the SDK context and
/// whether it is on), from which FFX's swap chain tells the driver which of
/// the frames it presents are generated. Nothing before Anti-Lag 2 was
/// first asked for (no interface).
pub(crate) fn before_fg_present(swap_chain: &IDXGISwapChain3) {
    let Some(Ok(api)) = API.get() else {
        return;
    };
    // (Not under `GIVING`: the game thread holds it while the driver sleeps.)
    let on = ENABLED.load(Relaxed);
    if on {
        let hr = api.end_of_frame();
        if hr.is_err() {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    ?hr,
                    "Anti-Lag 2: the driver refused a frame's end of rendering (said once)"
                )
            });
        }
    }
    let data = FfxAntiLag2Data {
        context: std::ptr::from_ref(api),
        enabled: on,
    };
    // SAFETY: the swap chain copies the 16 bytes; the context they point to
    // is in a static and outlives every present.
    let set = unsafe {
        swap_chain.SetPrivateData(
            &IID_FFX_ANTI_LAG2_DATA,
            size_of::<FfxAntiLag2Data>() as u32,
            std::ptr::from_ref(&data).cast::<c_void>(),
        )
    };
    if let Err(e) = set {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(error = %e, "Anti-Lag 2: the frame generation swap chain took no Anti-Lag 2 data (said once)")
        });
    }
    static TOLD: std::sync::Once = std::sync::Once::new();
    if on {
        TOLD.call_once(|| {
            tracing::info!("Anti-Lag 2 with frame generation: frames' ends of rendering marked, FFX's swap chain given the context")
        });
    }
}

/// Whether the title's tick hook is in place (the app says so).
static HOOKED: AtomicBool = AtomicBool::new(false);

/// The app placed the tick hook: Anti-Lag 2 can run in this run.
pub fn tick_hooked() {
    HOOKED.store(true, Relaxed);
}

/// Whether the host card is an AMD one (asked once the host exists): the
/// menu shows the row only there.
pub(crate) fn amd_card() -> bool {
    static AMD: OnceLock<bool> = OnceLock::new();
    match crate::host::made_host() {
        Some(h) => *AMD.get_or_init(|| crate::indirect::amd(&h.device)),
        None => false,
    }
}

/// A line for the menu: how Anti-Lag 2 stands, and whether it is live.
pub(crate) fn status_line() -> (String, bool) {
    if !HOOKED.load(Relaxed) {
        return (
            "Not available: the game tick hook is not in place for this executable.".to_owned(),
            false,
        );
    }
    if let Some(Err(why)) = API.get() {
        return (format!("Unavailable: {why}."), false);
    }
    if !crate::live::ANTILAG2.get() {
        return (
            "Off. AMD Radeon only; applies at the next game tick.".to_owned(),
            false,
        );
    }
    if ENABLED.load(Relaxed) {
        let with = if crate::framegen::generating() {
            " with frame generation"
        } else {
            ""
        };
        (
            format!("On{with}: {} frames paced.", PACED.load(Relaxed)),
            true,
        )
    } else if crate::framegen::generating() {
        (
            "Paused while frame generation runs (VICTORY_ANTILAG2_FG=0).".to_owned(),
            false,
        )
    } else {
        (
            "On from the next game tick (not in menus or loading screens).".to_owned(),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_runs_only_when_asked_and_steps_aside_for_generation_only_without_fg() {
        for with_fg in [false, true] {
            assert!(!should_run(false, false, with_fg));
            assert!(!should_run(false, true, with_fg));
            assert!(should_run(true, false, with_fg));
        }
        assert!(!should_run(true, true, false));
        assert!(should_run(true, true, true));
    }

    #[test]
    fn the_frame_generation_structs_are_as_the_sdk_has_them() {
        let d = ApiDataV2::flags(SIGNAL_END_OF_FRAME);
        assert_eq!(
            (d.size, d.version, d.flags, d.frame_idx),
            (176, 2, 0b10_0000, 0)
        );
        assert_eq!(std::mem::offset_of!(ApiDataV2, flags), 8);
        assert_eq!(std::mem::offset_of!(ApiDataV2, frame_idx), 16);
        assert_eq!(std::mem::offset_of!(ApiDataV2, reserved), 24);
        assert_eq!(SIGNAL_FG_FRAME_TYPE, 0b100);
        // The SDK's Context: the interface, then m_enabled, then m_maxFPS.
        assert_eq!(std::mem::offset_of!(Api, raw), 0);
        assert_eq!(std::mem::offset_of!(Api, enabled), 8);
        assert_eq!(std::mem::offset_of!(Api, _max_fps), 12);
        assert_eq!(std::mem::offset_of!(FfxAntiLag2Data, enabled), 8);
        assert_eq!(
            IID_FFX_ANTI_LAG2_DATA,
            GUID::from_values(
                0x5083ae5b,
                0x8070,
                0x4fca,
                [0x8e, 0xe5, 0x35, 0x82, 0xdd, 0x36, 0x7d, 0x13]
            )
        );
    }

    #[test]
    fn the_sdk_struct_is_as_the_header_has_it() {
        let d = ApiDataV1::mode(MODE_ON);
        assert_eq!((d.size, d.version, d.mode, d.max_fps), (32, 1, 1, 0));
        assert_eq!(std::mem::offset_of!(ApiDataV1, control), 16);
        assert_eq!(std::mem::offset_of!(ApiDataV1, control_len), 24);
        assert_eq!(std::mem::offset_of!(ApiDataV1, max_fps), 28);
        assert_eq!(MODE_OFF, 2);
    }
}
