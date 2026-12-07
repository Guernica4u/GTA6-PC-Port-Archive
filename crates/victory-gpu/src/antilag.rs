//! AMD Radeon Anti-Lag 2 (`VICTORY_ANTILAG=1`).
//!
//! AMD's low-latency API is `IAmdExtAntiLagApi`, the interface AMD's own
//! `ffx_antilag2_dx12.h` asks the D3D12 driver for through
//! `amdxc64.dll`'s `AmdExtD3DCreateInterface` export (the same route the two
//! sources of this change take). It has one method,
//! `UpdateAntiLagState(void*)`, which means three different things by the
//! data passed:
//!
//! - `APIData_v1` (32 bytes) sets the mode (`1` on, `2` off) and an optional
//!   frame-rate cap;
//! - a null pointer asks the driver to insert its latency-reducing sleep;
//! - `APIData_v2` (176 bytes) carries the input, end-of-frame and frame
//!   generation markers the driver aligns input sampling and presentation by.
//!
//! The switch is off by default. In the order AMD documents, the title's
//! frame start asks for the mode (when the last frame was CPU-bound by the
//! configured margin) and, on such a frame, sleeps in the driver before the
//! title samples its input; the GameInput reading marks the input sample and
//! the present marks the end of the frame. A GPU-bound frame is left alone.
//! If `amdxc64.dll`, its export, the interface or its initialization is
//! missing, one line says why and the run goes on with no low-latency mode.
//!
//! The interface is reached the one way AMD's SDK reaches it. Current
//! Adrenalin drivers do not export an `AMDXcAntiLag` from `amdxc64.dll` or an
//! `AMD_AntiLag2` from `AMD_AntiLag64.dll`; the exported entry point is
//! `AmdExtD3DCreateInterface` and the returned interface is
//! `IAmdExtAntiLagApi`; this module's `set_sleep_mode`, `sleep` and
//! `set_latency_marker` stand for its settings, sleep and marker operations.
//!
//! The real module and driver interface cannot be loaded without the game
//! (and an AMD driver), so the loader is a trait: the tests below drive it
//! with a fake module and a fake COM vtable.

use std::ffi::{OsStr, c_char, c_void};
use std::fmt;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::core::{GUID, Interface};

/// `IID_IAmdExtAntiLagApi` from `ffx_antilag2_dx12.h`.
const IID_AMD_EXT_ANTI_LAG_API: GUID = GUID::from_u128(0x4408_5fbe_e839_40c5_bf38_0ebc_5ab4_d0a6);

/// The driver's disabled mode, the state the interface starts in.
const MODE_DISABLED: u32 = 2;
/// The driver's enabled mode (Anti-Lag 2 on).
const MODE_ENABLED: u32 = 1;

/// `APIData_v2::Flags.signalFgFrameType`.
const SIGNAL_FG_FRAME_TYPE: u32 = 1 << 2;
/// `APIData_v2::Flags.isInterpolatedFrame`.
const SIGNAL_INTERPOLATED: u32 = 1 << 3;
/// `APIData_v2::Flags.signalGetUserInputIdx`: the title sampled its input.
const SIGNAL_GET_USER_INPUT: u32 = 1 << 4;
/// `APIData_v2::Flags.signalEndOfFrameIdx`: the frame's rendering is over.
const SIGNAL_END_OF_FRAME: u32 = 1 << 5;

/// The default CPU-bound margin: a frame must be more CPU-bound than this to
/// turn the mode on and sleep before its present.
const DEFAULT_MARGIN_US: u64 = 500;
/// `VICTORY_ANTILAG_MARGIN_US` is clamped to this: a larger margin would
/// leave the mode off on every real frame.
const MAX_MARGIN_US: u64 = 100_000;

/// `AmdAntiLagAPIData_v1` (`APIData_v1` in AMD's header): 32 bytes.
#[repr(C)]
struct ApiDataV1 {
    size: u32,
    version: u32,
    mode: u32,
    control_string: *const c_char,
    control_string_length: u32,
    max_fps: u32,
}

/// `AmdAntiLagAPIData_v2` (`APIData_v2` in AMD's header): 176 bytes.
#[repr(C)]
struct ApiDataV2 {
    size: u32,
    version: u32,
    flags: u32,
    frame_index: u64,
    reserved: [u64; 19],
}

const _: () = assert!(size_of::<ApiDataV1>() == 32);
const _: () = assert!(size_of::<ApiDataV2>() == 176);

/// `AmdExtD3DCreateInterface`, as AMD's header declares it (`__cdecl`).
type CreateInterface = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;

/// `IAmdExtAntiLagApi::UpdateAntiLagState`.
type UpdateAntiLagState = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;

/// The three entries of `IUnknown` and `UpdateAntiLagState` that come after
/// them, in vtable order.
#[repr(C)]
struct Vtable {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    update_anti_lag_state: UpdateAntiLagState,
}

/// Where the loader finds the module and the export. The real one is
/// `LoadLibraryW`/`GetProcAddress`; tests substitute a fake.
trait Loader {
    /// The module's handle, or `None` when it cannot be loaded.
    fn load(&self, name: &str) -> Option<*mut c_void>;
    /// The export's address, or `None` when the module has no such export.
    fn export(&self, module: *mut c_void, name: &str) -> Option<*const c_void>;
}

/// The system loader: exactly the calls AMD's header makes.
struct System;

impl Loader for System {
    fn load(&self, name: &str) -> Option<*mut c_void> {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // The D3D12 driver has usually loaded it already, as AMD's SDK
        // assumes; loading it is the fallback for a driver that has not.
        // SAFETY: a terminated UTF-16 module name.
        let loaded = unsafe { GetModuleHandleW(wide.as_ptr()) };
        if !loaded.is_null() {
            return Some(loaded);
        }
        // SAFETY: as above.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        (!module.is_null()).then_some(module)
    }

    fn export(&self, module: *mut c_void, name: &str) -> Option<*const c_void> {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        let name = std::ffi::CString::new(name).ok()?;
        // SAFETY: a module handle from `load` and a terminated export name.
        let address = unsafe { GetProcAddress(module, name.as_ptr().cast()) }?;
        Some(address as *const c_void)
    }
}

/// Why the backend could not be made. The text goes into the one warning line.
#[derive(Debug)]
enum LoadError {
    MissingModule(&'static str),
    MissingExport(&'static str),
    CreateRefused(i32),
    InitializeRefused(i32),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::MissingModule(name) => {
                write!(
                    f,
                    "the AMD driver module {name} is not loaded (old driver?)"
                )
            }
            LoadError::MissingExport(name) => {
                write!(
                    f,
                    "{name} does not export AmdExtD3DCreateInterface (old driver?)"
                )
            }
            LoadError::CreateRefused(hr) => write!(
                f,
                "AmdExtD3DCreateInterface({IID_AMD_EXT_ANTI_LAG_API:?}) failed: HRESULT 0x{hr:08x}"
            ),
            LoadError::InitializeRefused(hr) => {
                write!(
                    f,
                    "IAmdExtAntiLagApi refused its disabled state: HRESULT 0x{hr:08x}"
                )
            }
        }
    }
}

/// The live driver interface and its single method.
struct Backend {
    /// The `IAmdExtAntiLagApi*` AMD's driver returned.
    api: *mut c_void,
    update: UpdateAntiLagState,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

// SAFETY: the interface is a COM object AMD's SDK shares between the input
// and presentation threads; its methods are free-threaded.
unsafe impl Send for Backend {}
unsafe impl Sync for Backend {}

impl fmt::Debug for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Backend")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        if !self.api.is_null() {
            // SAFETY: the live interface from the driver, released once.
            unsafe { (self.release)(self.api) };
        }
    }
}

impl Backend {
    /// Sets the mode and frame-rate cap (`APIData_v1`).
    fn set_sleep_mode(&self, enabled: bool, max_fps: u32) -> i32 {
        let mut data = ApiDataV1 {
            size: size_of::<ApiDataV1>() as u32,
            version: 1,
            mode: if enabled { MODE_ENABLED } else { MODE_DISABLED },
            control_string: std::ptr::null(),
            control_string_length: 0,
            max_fps,
        };
        // SAFETY: a live interface and a structure of the version it names.
        unsafe { (self.update)(self.api, (&mut data as *mut ApiDataV1).cast()) }
    }

    /// Asks the driver for its latency-reducing sleep (the null update).
    fn sleep(&self) -> i32 {
        // SAFETY: a live interface; a null argument is the documented sleep.
        unsafe { (self.update)(self.api, std::ptr::null_mut()) }
    }

    /// Sends one `APIData_v2` marker.
    fn set_latency_marker(&self, flags: u32, frame_index: u64) -> i32 {
        let mut data = ApiDataV2 {
            size: size_of::<ApiDataV2>() as u32,
            version: 2,
            flags,
            frame_index,
            reserved: [0; 19],
        };
        // SAFETY: a live interface and a structure of the version it names.
        unsafe { (self.update)(self.api, (&mut data as *mut ApiDataV2).cast()) }
    }
}

/// What a frame's timing asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Decision {
    /// Whether the driver's mode is on for this frame.
    enable: bool,
    /// Whether the driver's sleep is inserted before this frame's present.
    sleep: bool,
}

impl Decision {
    const OFF: Decision = Decision {
        enable: false,
        sleep: false,
    };
}

/// Whether a frame is CPU-bound by `margin_us`: its CPU-side time (the part
/// of the frame the card was not working) is longer than its GPU-side time
/// plus the margin. A GPU-bound frame (the card working through most of it)
/// asks for neither the mode nor the sleep.
fn decide(switch_on: bool, cpu_us: u64, gpu_us: u64, margin_us: u64) -> Decision {
    if !switch_on {
        return Decision::OFF;
    }
    let cpu_bound = cpu_us > gpu_us.saturating_add(margin_us);
    Decision {
        enable: cpu_bound,
        sleep: cpu_bound,
    }
}

/// The flags of one marker. `SetFrameGenFrameType` sets its own bit and the
/// interpolated-frame bit; the input and end-of-frame markers have one each.
fn marker_flags(marker: Marker) -> u32 {
    match marker {
        Marker::InputSample => SIGNAL_GET_USER_INPUT,
        Marker::EndOfFrame => SIGNAL_END_OF_FRAME,
        Marker::FrameType { interpolated } => {
            SIGNAL_FG_FRAME_TYPE | if interpolated { SIGNAL_INTERPOLATED } else { 0 }
        }
    }
}

/// The markers AMD's SDK defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker {
    InputSample,
    EndOfFrame,
    FrameType { interpolated: bool },
}

/// The switch: unset is off; `1`, `on`, `true` and `yes` (any case) are on;
/// `0`, `off`, `false`, empty and anything else are off.
fn switch_on(value: Option<&OsStr>) -> bool {
    let Some(value) = value else {
        return false;
    };
    matches!(
        value.to_string_lossy().trim().to_ascii_lowercase().as_str(),
        "1" | "on" | "true" | "yes"
    )
}

/// `VICTORY_ANTILAG_MARGIN_US` in microseconds, clamped, defaulting to
/// [`DEFAULT_MARGIN_US`]; a value that is not a number falls back too.
fn margin_us(value: Option<&OsStr>) -> u64 {
    value
        .and_then(|value| value.to_string_lossy().trim().parse::<u64>().ok())
        .map_or(DEFAULT_MARGIN_US, |us| us.min(MAX_MARGIN_US))
}

fn requested() -> bool {
    switch_on(std::env::var_os("VICTORY_ANTILAG").as_deref())
}

fn configured_margin_us() -> u64 {
    static MARGIN: OnceLock<u64> = OnceLock::new();
    *MARGIN.get_or_init(|| margin_us(std::env::var_os("VICTORY_ANTILAG_MARGIN_US").as_deref()))
}

/// The interface, once the host device is made. `None` is a decided absence:
/// the switch was off, or the driver could not provide it.
static BACKEND: OnceLock<Option<Backend>> = OnceLock::new();
/// Whether hooks should do anything (the switch was on and the interface was
/// made). Read on the title, input and presentation threads.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The mode the driver was asked for last (`0` unknown, `1` on, `2` off).
static MODE_GIVEN: AtomicU32 = AtomicU32::new(0);

/// The frame timing the next decision uses.
struct Timing {
    /// When the last frame started.
    last_start: Instant,
    /// `host::card_idle_us` then: the microseconds the card had nothing of
    /// ours queued since the counter was last read.
    last_idle_us: u64,
}

static TIMING: Mutex<Option<Timing>> = Mutex::new(None);

/// Makes the interface, if the switch is on. Called once, after the host
/// D3D12 device exists. Any failure is one warning line; the run goes on.
pub(crate) fn initialize(device: &windows::Win32::Graphics::Direct3D12::ID3D12Device) {
    if !requested() || BACKEND.get().is_some() {
        return;
    }
    let made = make_backend(device.as_raw(), &System);
    match made {
        Ok(backend) => {
            let _ = BACKEND.set(Some(backend));
            ACTIVE.store(true, Ordering::Release);
            tracing::info!(
                margin_us = configured_margin_us(),
                "VICTORY_ANTILAG: AMD Radeon Anti-Lag 2 active (amdxc64.dll, IAmdExtAntiLagApi); \
                 input and present markers and CPU-bound pacing are on"
            );
        }
        Err(why) => {
            let _ = BACKEND.set(None);
            tracing::warn!(
                reason = %why,
                "VICTORY_ANTILAG: AMD Radeon Anti-Lag 2 unavailable; the run continues without \
                 low-latency mode"
            );
        }
    }
}

/// Creates the interface through `loader`. Split out for the fake-loader test.
fn make_backend(device: *mut c_void, loader: &dyn Loader) -> Result<Backend, LoadError> {
    const MODULE: &str = "amdxc64.dll";
    let module = loader
        .load(MODULE)
        .ok_or(LoadError::MissingModule(MODULE))?;
    let address = loader
        .export(module, "AmdExtD3DCreateInterface")
        .ok_or(LoadError::MissingExport(MODULE))?;
    // SAFETY: AMD's header declares this export with exactly this signature.
    let create: CreateInterface = unsafe { std::mem::transmute(address) };
    let mut api: *mut c_void = std::ptr::null_mut();
    // SAFETY: the host device, the interface id, and an out pointer.
    let hr = unsafe { create(device, &IID_AMD_EXT_ANTI_LAG_API, &mut api) };
    if hr < 0 || api.is_null() {
        if !api.is_null() {
            // SAFETY: a non-null COM interface the driver returned; its
            // first word is the vtable pointer.
            let vtable = unsafe { *api.cast::<*const Vtable>() };
            if !vtable.is_null() {
                unsafe { ((*vtable).release)(api) };
            }
        }
        return Err(LoadError::CreateRefused(hr));
    }
    // SAFETY: a live COM interface: its first word is the vtable pointer.
    let vtable = unsafe { *api.cast::<*const Vtable>() };
    if vtable.is_null() {
        return Err(LoadError::CreateRefused(hr));
    }
    // SAFETY: the vtable of the interface just created.
    let (update, release) = unsafe { ((*vtable).update_anti_lag_state, (*vtable).release) };
    let backend = Backend {
        api,
        update,
        release,
    };
    // The SDK starts disabled and only enables once a frame asks for it.
    let disabled = backend.set_sleep_mode(false, 0);
    if disabled < 0 {
        return Err(LoadError::InitializeRefused(disabled));
    }
    Ok(backend)
}

fn backend() -> Option<&'static Backend> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    BACKEND.get().and_then(Option::as_ref)
}

/// The title's frame starts: decide from the last frame's timing whether the
/// driver's mode should be on, and sleep in the driver before this frame's
/// input when the frame is CPU-bound.
pub(crate) fn frame_start() {
    let Some(backend) = backend() else {
        return;
    };
    let now = Instant::now();
    let idle_now = crate::host::card_idle_us();
    let margin = configured_margin_us();
    let mut timing = TIMING.lock().unwrap_or_else(|e| e.into_inner());
    let (cpu_us, gpu_us) = match timing.as_mut() {
        Some(timing) => {
            let frame_us = now.duration_since(timing.last_start).as_micros() as u64;
            // The card's idle counter only goes up; a reset (or a first read
            // after a restart) never gives it more than the frame itself.
            let idle_us = idle_now.saturating_sub(timing.last_idle_us).min(frame_us);
            timing.last_start = now;
            timing.last_idle_us = idle_now;
            let gpu_us = frame_us.saturating_sub(idle_us);
            (idle_us, gpu_us)
        }
        None => {
            *timing = Some(Timing {
                last_start: now,
                last_idle_us: idle_now,
            });
            return;
        }
    };
    drop(timing);

    let decision = decide(true, cpu_us, gpu_us, margin);
    let wanted = if decision.enable {
        MODE_ENABLED
    } else {
        MODE_DISABLED
    };
    if MODE_GIVEN.load(Ordering::Relaxed) != wanted {
        let hr = backend.set_sleep_mode(decision.enable, 0);
        if hr < 0 {
            tracing::warn!(
                status = format_args!("0x{hr:08x}"),
                "VICTORY_ANTILAG: the driver refused the low-latency mode; markers and pacing stop"
            );
            ACTIVE.store(false, Ordering::Release);
            return;
        }
        MODE_GIVEN.store(wanted, Ordering::Relaxed);
    }
    if decision.sleep {
        // The SDK's null update is the low-latency sleep; calling it here,
        // before the title samples input, is where AMD documents it.
        match backend.sleep() {
            0 | 1 => {}
            hr => tracing::warn!(
                status = format_args!("0x{hr:08x}"),
                "VICTORY_ANTILAG: the driver's sleep was refused"
            ),
        }
    }
}

/// The title is about to sample its input. Marked once per frame: a title
/// may read several devices (or none) before the same frame. Called from the
/// GameInput HLE module, in another crate.
pub fn input_sample() {
    let Some(backend) = backend() else {
        return;
    };
    static MARKED: AtomicU64 = AtomicU64::new(0);
    let frame = crate::frame::current();
    if frame != 0 && MARKED.swap(frame, Ordering::Relaxed) == frame {
        return;
    }
    if backend.set_latency_marker(marker_flags(Marker::InputSample), 0) < 0 {
        tracing::warn!("VICTORY_ANTILAG: the input marker was refused; markers and pacing stop");
        ACTIVE.store(false, Ordering::Release);
    }
}

/// The frame's rendering is submitted and its present is next: the frame-end
/// and frame-type markers AMD's SDK asks for before `Present`.
pub(crate) fn before_present(interpolated: bool) {
    let Some(backend) = backend() else {
        return;
    };
    for marker in [Marker::EndOfFrame, Marker::FrameType { interpolated }] {
        if backend.set_latency_marker(marker_flags(marker), 0) < 0 {
            tracing::warn!(
                "VICTORY_ANTILAG: a present marker was refused; markers and pacing stop"
            );
            ACTIVE.store(false, Ordering::Release);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_unless_it_says_on() {
        assert!(!switch_on(None), "unset is off");
        for off in ["0", "off", "OFF", "false", "", " 0 ", "2", "nope"] {
            assert!(!switch_on(Some(OsStr::new(off))), "{off:?} must stay off");
        }
        for on in ["1", "on", "ON", "true", "TRUE", "yes", " 1 "] {
            assert!(switch_on(Some(OsStr::new(on))), "{on:?} must turn it on");
        }
    }

    #[test]
    fn the_margin_has_a_default_and_a_clamp() {
        assert_eq!(margin_us(None), DEFAULT_MARGIN_US);
        assert_eq!(margin_us(Some(OsStr::new("2000"))), 2000);
        assert_eq!(margin_us(Some(OsStr::new(" 0 "))), 0);
        assert_eq!(margin_us(Some(OsStr::new("banana"))), DEFAULT_MARGIN_US);
        assert_eq!(margin_us(Some(OsStr::new("9999999"))), MAX_MARGIN_US);
    }

    #[test]
    fn a_cpu_bound_frame_enables_the_mode_and_sleeps() {
        // The card was idle 9 ms of a 10 ms frame: the CPU side is longer by
        // far more than the 0.5 ms margin.
        assert_eq!(
            decide(true, 9_000, 1_000, 500),
            Decision {
                enable: true,
                sleep: true
            }
        );
    }

    #[test]
    fn a_gpu_bound_frame_leaves_the_driver_alone() {
        // The card worked 9 ms of the 10 ms frame: no mode, no sleep.
        assert_eq!(
            decide(true, 1_000, 9_000, 500),
            Decision {
                enable: false,
                sleep: false
            }
        );
    }

    #[test]
    fn the_margin_decides_a_close_frame() {
        // 5.2 ms of CPU against 5.0 ms of GPU: inside a 0.5 ms margin.
        assert_eq!(
            decide(true, 5_200, 5_000, 500),
            Decision {
                enable: false,
                sleep: false
            }
        );
        // The same frame with a 0.1 ms margin is CPU-bound.
        assert_eq!(
            decide(true, 5_200, 5_000, 100),
            Decision {
                enable: true,
                sleep: true
            }
        );
    }

    #[test]
    fn the_switch_off_means_no_mode_and_no_sleep() {
        assert_eq!(decide(false, 9_000, 1_000, 0), Decision::OFF);
        assert_eq!(decide(false, 0, 0, 0), Decision::OFF);
    }

    #[test]
    fn markers_map_to_the_sdk_flags() {
        assert_eq!(marker_flags(Marker::InputSample), 1 << 4);
        assert_eq!(marker_flags(Marker::EndOfFrame), 1 << 5);
        assert_eq!(
            marker_flags(Marker::FrameType {
                interpolated: false
            }),
            1 << 2
        );
        assert_eq!(
            marker_flags(Marker::FrameType { interpolated: true }),
            (1 << 2) | (1 << 3)
        );
    }

    /// A loader with no module at all: an old driver or no AMD driver.
    struct NoModule;

    impl Loader for NoModule {
        fn load(&self, _: &str) -> Option<*mut c_void> {
            None
        }

        fn export(&self, _: *mut c_void, _: &str) -> Option<*const c_void> {
            None
        }
    }

    /// A loader with the module but without the export.
    struct NoExport;

    impl Loader for NoExport {
        fn load(&self, _: &str) -> Option<*mut c_void> {
            Some(std::ptr::dangling_mut::<c_void>())
        }

        fn export(&self, _: *mut c_void, _: &str) -> Option<*const c_void> {
            None
        }
    }

    #[test]
    fn a_missing_module_is_a_clear_error_and_not_a_panic() {
        let why = make_backend(std::ptr::dangling_mut::<c_void>(), &NoModule).unwrap_err();
        let text = why.to_string();
        assert!(text.contains("amdxc64.dll"), "{text}");
        assert!(text.contains("old driver"), "{text}");
    }

    #[test]
    fn a_missing_entry_point_is_a_clear_error() {
        let why = make_backend(std::ptr::dangling_mut::<c_void>(), &NoExport).unwrap_err();
        let text = why.to_string();
        assert!(text.contains("AmdExtD3DCreateInterface"), "{text}");
    }

    static FAKE_LAST_MODE: AtomicU32 = AtomicU32::new(0);
    static FAKE_LAST_FLAGS: AtomicU32 = AtomicU32::new(0);
    static FAKE_SLEEPS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn fake_create(
        _: *mut c_void,
        _: *const GUID,
        out: *mut *mut c_void,
    ) -> i32 {
        // SAFETY: the caller's out pointer.
        unsafe { out.write(&FAKE_API as *const FakeApi as *mut c_void) };
        0
    }

    unsafe extern "system" fn fake_query(
        _: *mut c_void,
        _: *const GUID,
        _: *mut *mut c_void,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn fake_add_ref(_: *mut c_void) -> u32 {
        1
    }

    unsafe extern "system" fn fake_release(_: *mut c_void) -> u32 {
        0
    }

    unsafe extern "system" fn fake_update(_: *mut c_void, data: *mut c_void) -> i32 {
        if data.is_null() {
            FAKE_SLEEPS.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
        // SAFETY: the tests pass a pointer to one of the two data structures;
        // both start with `size` and `version`.
        let version = unsafe { (*data.cast::<ApiDataV1>()).version };
        if version == 1 {
            // SAFETY: an `ApiDataV1`, as its version says.
            let mode = unsafe { (*data.cast::<ApiDataV1>()).mode };
            FAKE_LAST_MODE.store(mode, Ordering::Relaxed);
        } else {
            // SAFETY: an `ApiDataV2`, as its version says.
            let flags = unsafe { (*data.cast::<ApiDataV2>()).flags };
            FAKE_LAST_FLAGS.store(flags, Ordering::Relaxed);
        }
        0
    }

    #[repr(C)]
    struct FakeApi {
        vtable: *const Vtable,
    }

    // SAFETY: immutable test data.
    unsafe impl Sync for FakeApi {}

    static FAKE_VTABLE: Vtable = Vtable {
        query_interface: fake_query,
        add_ref: fake_add_ref,
        release: fake_release,
        update_anti_lag_state: fake_update,
    };
    static FAKE_API: FakeApi = FakeApi {
        vtable: &FAKE_VTABLE,
    };

    struct FakeModule;

    impl Loader for FakeModule {
        fn load(&self, name: &str) -> Option<*mut c_void> {
            (name == "amdxc64.dll").then_some(std::ptr::dangling_mut::<c_void>())
        }

        fn export(&self, _: *mut c_void, name: &str) -> Option<*const c_void> {
            (name == "AmdExtD3DCreateInterface").then_some(fake_create as *const c_void)
        }
    }

    #[test]
    fn the_loader_makes_the_interface_and_the_calls_reach_it() {
        let backend =
            make_backend(std::ptr::dangling_mut::<c_void>(), &FakeModule).expect("the fake driver");
        // Initialization asked for the disabled mode.
        assert_eq!(FAKE_LAST_MODE.load(Ordering::Relaxed), MODE_DISABLED);

        assert_eq!(backend.set_sleep_mode(true, 0), 0);
        assert_eq!(FAKE_LAST_MODE.load(Ordering::Relaxed), MODE_ENABLED);

        assert_eq!(
            backend.set_latency_marker(marker_flags(Marker::InputSample), 0),
            0
        );
        assert_eq!(FAKE_LAST_FLAGS.load(Ordering::Relaxed), 1 << 4);

        let before = FAKE_SLEEPS.load(Ordering::Relaxed);
        assert_eq!(backend.sleep(), 0);
        assert_eq!(FAKE_SLEEPS.load(Ordering::Relaxed), before + 1);
    }
}
