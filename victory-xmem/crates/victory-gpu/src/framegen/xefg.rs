//! Intel XeSS Frame Generation (XeSS-FG 1.3 / D3D12 proxy swap chain API).
//!
//! Loads `libxess_fg.dll` and `libxell.dll` from `VICTORY_XEFG_DIR` (installed
//! via `./setup.sh xefg`), wraps the presentation swap chain through Intel's
//! public D3D12 proxy swap chain API, and feeds each upscaled frame's depth,
//! motion vectors, and distance-ordered camera matrices.
//!
//! Supports 2× (1 generated frame per real frame) on non-Intel Shader Model 6.4+
//! GPUs (including AMD RDNA 2/3/4) and up to `maxSupportedInterpolations` (2×–4×)
//! on Intel Arc GPUs.

use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use victory_core::framegen::{CameraSnapshot, camera_matrices, flatten, generated_per_real};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_STATES, ID3D12CommandQueue, ID3D12Device, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_SWAP_CHAIN_DESC1, IDXGIFactory2, IDXGISwapChain3,
};
use windows::core::{GUID, Interface};

pub(crate) const DLL: &str = "libxess_fg.dll";
pub(crate) const XELL_DLL: &str = "libxell.dll";

const XELL_SUCCESS: i32 = 0;

/// XeSS-FG treats `0` as success, positive values as non-fatal warnings, and
/// negative values as errors (`xefg_swapchain.h`).
fn xefg_ok(rc: i32) -> bool {
    rc >= 0
}

/// Swap-chain formats supported by Intel XeSS-FG (SDR 8-bit and HDR10 PQ
/// `R10G10B10A2_UNORM`; Intel's guide explicitly excludes FP16 scRGB).
pub(crate) fn supports_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM
    )
}

// xell_latency_marker_type_t
const XELL_SIMULATION_START: u32 = 0;
const XELL_SIMULATION_END: u32 = 1;
const XELL_RENDERSUBMIT_START: u32 = 2;
const XELL_RENDERSUBMIT_END: u32 = 3;
const XELL_PRESENT_START: u32 = 4;
const XELL_PRESENT_END: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XellSleepParams {
    minimum_interval_us: u32,
    /// Bit 0 = `bLowLatencyMode`, bit 1 = `bLowLatencyBoost`, bits 2..32 reserved.
    flags: u32,
}

// xefg_swapchain_init_flags_t
const INIT_FLAG_INVERTED_DEPTH: u32 = 1 << 0;
#[allow(dead_code)]
const INIT_FLAG_JITTERED_MV: u32 = 1 << 4;

// xefg_swapchain_resource_type_t
const RES_HUDLESS_COLOR: u32 = 0;
const RES_DEPTH: u32 = 1;
const RES_MOTION_VECTOR: u32 = 2;
const RES_UI: u32 = 3;
const RES_BACKBUFFER: u32 = 4;

// xefg_swapchain_resource_validity_t
const RV_UNTIL_NEXT_PRESENT: u32 = 0;

// xefg_swapchain_ui_mode_t
const UI_MODE_AUTO: u32 = 0;
const UI_MODE_NONE: u32 = 1;

// xefg_swapchain_ui_composition_state_t
const UI_COMPOSITION_DISABLED: u32 = 0;
const UI_COMPOSITION_ENABLED: u32 = 1;

// xefg_swapchain_logging_level_t
const LOG_LEVEL_WARNING: u32 = 2;

// FFX creation flag bits from the title's upscaler dispatch.
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_DEPTH_INFINITE: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct XeFgVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub reserved: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct XeFg2d {
    x: u32,
    y: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XeFgInitParams {
    application_swap_chain: *mut c_void,
    init_flags: u32,
    max_interpolated_frames: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
    ui_mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XeFgResourceData {
    kind: u32,
    validity: u32,
    resource_base: XeFg2d,
    resource_size: XeFg2d,
    resource: *mut c_void,
    incoming_state: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XeFgFrameConstants {
    view_matrix: [f32; 16],
    projection_matrix: [f32; 16],
    jitter_offset_x: f32,
    jitter_offset_y: f32,
    motion_vector_scale_x: f32,
    motion_vector_scale_y: f32,
    reset_history: u32,
    frame_render_time: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XeFgProperties {
    required_descriptor_count: u32,
    temp_buffer_heap_size: u64,
    temp_texture_heap_size: u64,
    constant_buffer_size: u64,
    max_supported_interpolations: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XeFgPresentStatus {
    frames_presented: u32,
    frame_gen_result: i32,
    is_frame_gen_enabled: u32,
}

// ABI layout checks against Intel XeSS SDK v3.0.2 xefg_swapchain.h / xefg_swapchain_d3d12.h
// (`#pragma pack(push, 8)` on x86_64 Windows).
const _: () = {
    use std::mem::offset_of;

    assert!(size_of::<XeFgVersion>() == 8);
    assert!(size_of::<XeFg2d>() == 8);
    assert!(size_of::<XeFgInitParams>() == 72);
    assert!(offset_of!(XeFgInitParams, init_flags) == 8);
    assert!(offset_of!(XeFgInitParams, max_interpolated_frames) == 12);
    assert!(offset_of!(XeFgInitParams, temp_buffer_heap) == 24);
    assert!(offset_of!(XeFgInitParams, ui_mode) == 64);
    assert!(size_of::<XeFgResourceData>() == 40);
    assert!(offset_of!(XeFgResourceData, resource) == 24);
    assert!(offset_of!(XeFgResourceData, incoming_state) == 32);
    assert!(size_of::<XeFgFrameConstants>() == 152);
    assert!(offset_of!(XeFgFrameConstants, projection_matrix) == 64);
    assert!(offset_of!(XeFgFrameConstants, jitter_offset_x) == 128);
    assert!(offset_of!(XeFgFrameConstants, reset_history) == 144);
    assert!(offset_of!(XeFgFrameConstants, frame_render_time) == 148);
    assert!(size_of::<XeFgProperties>() == 40);
    assert!(offset_of!(XeFgProperties, temp_buffer_heap_size) == 8);
    assert!(offset_of!(XeFgProperties, max_supported_interpolations) == 32);
    assert!(size_of::<XeFgPresentStatus>() == 12);
    assert!(size_of::<XellSleepParams>() == 8);
};

type LogCb = unsafe extern "C" fn(*const c_char, u32, *mut c_void);
type XellLogCb = unsafe extern "C" fn(*const c_char, u32);
type GetVersionFn = unsafe extern "C" fn(*mut XeFgVersion) -> i32;
type CreateContextFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type SetLogFn = unsafe extern "C" fn(*mut c_void, u32, LogCb, *mut c_void) -> i32;
type SetLatencyFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
type GetPropsFn = unsafe extern "C" fn(*mut c_void, *mut XeFgProperties) -> i32;
type InitFromDescFn = unsafe extern "C" fn(
    *mut c_void,
    HWND,
    *const DXGI_SWAP_CHAIN_DESC1,
    *const c_void,
    *mut c_void,
    *mut c_void,
    *const XeFgInitParams,
) -> i32;
type GetSwapChainFn = unsafe extern "C" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
type TagResourceFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const XeFgResourceData) -> i32;
type TagConstantsFn = unsafe extern "C" fn(*mut c_void, u32, *const XeFgFrameConstants) -> i32;
type SetU32Fn = unsafe extern "C" fn(*mut c_void, u32) -> i32;
type GetStatusFn = unsafe extern "C" fn(*mut c_void, *mut XeFgPresentStatus) -> i32;
type DestroyFn = unsafe extern "C" fn(*mut c_void) -> i32;
type XellCreateFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type XellDestroyFn = unsafe extern "C" fn(*mut c_void) -> i32;
type XellSetSleepFn = unsafe extern "C" fn(*mut c_void, *const XellSleepParams) -> i32;
type XellAddMarkerFn = unsafe extern "C" fn(*mut c_void, u32, u32) -> i32;
type XellSetLogFn = unsafe extern "C" fn(*mut c_void, u32, XellLogCb) -> i32;

struct Api {
    version: XeFgVersion,
    create_context: CreateContextFn,
    set_log: SetLogFn,
    set_latency: SetLatencyFn,
    get_props: GetPropsFn,
    init_from_desc: InitFromDescFn,
    get_swap_chain: GetSwapChainFn,
    tag_resource: TagResourceFn,
    tag_constants: TagConstantsFn,
    set_enabled: SetU32Fn,
    set_present_id: SetU32Fn,
    get_status: GetStatusFn,
    set_ui_state: Option<SetU32Fn>,
    destroy: DestroyFn,
    xell_create: XellCreateFn,
    xell_destroy: XellDestroyFn,
    xell_set_sleep: XellSetSleepFn,
    xell_add_marker: XellAddMarkerFn,
    xell_set_log: Option<XellSetLogFn>,
}

// SAFETY: function pointers resolved from permanently loaded DLLs.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Api> = OnceLock::new();
static ACTIVE_MULTIPLIER: AtomicU32 = AtomicU32::new(2);
static FAILED: AtomicBool = AtomicBool::new(false);

pub(crate) fn loaded() -> bool {
    API.get().is_some() && !FAILED.load(Ordering::Acquire)
}

pub(crate) fn active_multiplier() -> u32 {
    ACTIVE_MULTIPLIER.load(Ordering::Relaxed).clamp(2, 6)
}

unsafe extern "C" fn log_callback(message: *const c_char, level: u32, _user: *mut c_void) {
    if message.is_null() {
        return;
    }
    // SAFETY: NUL-terminated UTF-8 string valid for the duration of the callback.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    match level {
        3 => tracing::error!(target: "xefg", "{text}"),
        2 => tracing::warn!(target: "xefg", "{text}"),
        1 => tracing::info!(target: "xefg", "{text}"),
        _ => tracing::debug!(target: "xefg", "{text}"),
    }
}

unsafe extern "C" fn xell_log_callback(message: *const c_char, level: u32) {
    if message.is_null() {
        return;
    }
    // SAFETY: NUL-terminated UTF-8 string valid for the duration of the callback.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    match level {
        3 => tracing::error!(target: "xell", "{text}"),
        2 => tracing::warn!(target: "xell", "{text}"),
        1 => tracing::info!(target: "xell", "{text}"),
        _ => tracing::debug!(target: "xell", "{text}"),
    }
}

/// Loads `libxess_fg.dll` and `libxell.dll` from `dir`.
pub(crate) fn load(dir: &Path) -> Result<String, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };

    let fg_path = std::path::absolute(dir.join(DLL)).map_err(|e| e.to_string())?;
    let xell_path = std::path::absolute(dir.join(XELL_DLL)).map_err(|e| e.to_string())?;
    if !fg_path.is_file() {
        return Err(format!("no {DLL} in {}", dir.display()));
    }
    if !xell_path.is_file() {
        return Err(format!("no {XELL_DLL} in {}", dir.display()));
    }

    let load_dll = |path: &Path, label: &str| -> Result<*mut c_void, String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let search = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
        // SAFETY: NUL-terminated path, searching its own directory and System32 only.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), search) };
        if module.is_null() {
            return Err(format!(
                "{label} did not load ({})",
                std::io::Error::last_os_error()
            ));
        }
        Ok(module)
    };

    let xell_mod = load_dll(&xell_path, XELL_DLL)?;
    let fg_mod = load_dll(&fg_path, DLL)?;

    let find = |module: *mut c_void, label: &str, name: &CStr| -> Result<*const c_void, String> {
        // SAFETY: loaded module handle and NUL-terminated ASCII symbol name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("{label} missing export {}", name.to_string_lossy()))
    };

    // SAFETY: function signatures verified against Intel XeSS SDK v3.0.2 headers.
    let api = unsafe {
        let get_version =
            std::mem::transmute::<*const c_void, GetVersionFn>(find(fg_mod, DLL, c"xefgSwapChainGetVersion")?);
        let mut version = XeFgVersion::default();
        let _ = get_version(&mut version);
        Api {
            version,
            create_context: std::mem::transmute::<*const c_void, CreateContextFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainD3D12CreateContext",
            )?),
            set_log: std::mem::transmute::<*const c_void, SetLogFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainSetLoggingCallback",
            )?),
            set_latency: std::mem::transmute::<*const c_void, SetLatencyFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainSetLatencyReduction",
            )?),
            get_props: std::mem::transmute::<*const c_void, GetPropsFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainGetProperties",
            )?),
            init_from_desc: std::mem::transmute::<*const c_void, InitFromDescFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainD3D12InitFromSwapChainDesc",
            )?),
            get_swap_chain: std::mem::transmute::<*const c_void, GetSwapChainFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainD3D12GetSwapChainPtr",
            )?),
            tag_resource: std::mem::transmute::<*const c_void, TagResourceFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainD3D12TagFrameResource",
            )?),
            tag_constants: std::mem::transmute::<*const c_void, TagConstantsFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainTagFrameConstants",
            )?),
            set_enabled: std::mem::transmute::<*const c_void, SetU32Fn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainSetEnabled",
            )?),
            set_present_id: std::mem::transmute::<*const c_void, SetU32Fn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainSetPresentId",
            )?),
            get_status: std::mem::transmute::<*const c_void, GetStatusFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainGetLastPresentStatus",
            )?),
            set_ui_state: find(fg_mod, DLL, c"xefgSwapChainSetUiCompositionState")
                .ok()
                .map(|p| std::mem::transmute::<*const c_void, SetU32Fn>(p)),
            destroy: std::mem::transmute::<*const c_void, DestroyFn>(find(
                fg_mod,
                DLL,
                c"xefgSwapChainDestroy",
            )?),
            xell_create: std::mem::transmute::<*const c_void, XellCreateFn>(find(
                xell_mod,
                XELL_DLL,
                c"xellD3D12CreateContext",
            )?),
            xell_destroy: std::mem::transmute::<*const c_void, XellDestroyFn>(find(
                xell_mod,
                XELL_DLL,
                c"xellDestroyContext",
            )?),
            xell_set_sleep: std::mem::transmute::<*const c_void, XellSetSleepFn>(find(
                xell_mod,
                XELL_DLL,
                c"xellSetSleepMode",
            )?),
            xell_add_marker: std::mem::transmute::<*const c_void, XellAddMarkerFn>(find(
                xell_mod,
                XELL_DLL,
                c"xellAddMarkerData",
            )?),
            xell_set_log: find(xell_mod, XELL_DLL, c"xellSetLoggingCallback")
                .ok()
                .map(|p| std::mem::transmute::<*const c_void, XellSetLogFn>(p)),
        }
    };
    let ver = api.version;
    let _ = API.set(api);
    FAILED.store(false, Ordering::Release);
    Ok(format!(
        "{} (XeSS-FG {}.{}.{})",
        fg_path.display(),
        ver.major,
        ver.minor,
        ver.patch
    ))
}

pub(crate) struct XeFgProxy {
    api: &'static Api,
    handle: *mut c_void,
    xell: *mut c_void,
    max_interpolated: u32,
    next_present_id: u32,
    current_present_id: u32,
    armed: bool,
    last_frame: u64,
    prev_camera: Option<CameraSnapshot>,
    logged: bool,
    generated: AtomicU64,
    ui_active: bool,
}

// SAFETY: accessed exclusively under the host presenter mutex.
unsafe impl Send for XeFgProxy {}

impl Drop for XeFgProxy {
    fn drop(&mut self) {
        // SAFETY: `Presenter::swap_chain` is declared before `framegen` and drops
        // first, releasing the proxy swap chain reference before `xefgSwapChainDestroy`.
        // Intel requires destroying XeFG before destroying XeLL.
        unsafe {
            if !self.handle.is_null() {
                let _ = (self.api.set_enabled)(self.handle, 0);
                let _ = (self.api.destroy)(self.handle);
                self.handle = null_mut();
            }
            if !self.xell.is_null() {
                let _ = (self.api.xell_destroy)(self.xell);
                self.xell = null_mut();
            }
        }
    }
}

impl XeFgProxy {
    pub(crate) fn create(
        factory: &IDXGIFactory2,
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
        hwnd: HWND,
        desc: &DXGI_SWAP_CHAIN_DESC1,
        requested_multiplier: u32,
    ) -> Option<(IDXGISwapChain3, Self)> {
        let api = API.get()?;
        if FAILED.load(Ordering::Acquire) {
            return None;
        }
        if !supports_format(desc.Format) {
            tracing::warn!(
                format = desc.Format.0,
                "Intel XeFG: unsupported swap chain format (requires RGBA8, BGRA8, or R10G10B10A2 HDR10); presenting without XeFG"
            );
            return None;
        }
        let mut xell: *mut c_void = null_mut();
        // SAFETY: valid D3D12 device pointer.
        let xell_rc = unsafe { (api.xell_create)(device.as_raw(), &mut xell) };
        if xell_rc != XELL_SUCCESS || xell.is_null() {
            tracing::warn!(
                code = xell_rc,
                "Intel XeFG: xellD3D12CreateContext failed; presenting without XeFG"
            );
            FAILED.store(true, Ordering::Release);
            return None;
        }
        // XeSS-FG requires XeLL low-latency mode to be enabled before enabling frame generation.
        let sleep_params = XellSleepParams {
            minimum_interval_us: 0,
            flags: 1, // bLowLatencyMode = 1
        };
        // SAFETY: live XeLL context and valid sleep parameters.
        unsafe {
            if let Some(set_log) = api.xell_set_log {
                let _ = set_log(xell, LOG_LEVEL_WARNING, xell_log_callback);
            }
            let sleep_rc = (api.xell_set_sleep)(xell, &sleep_params);
            if sleep_rc != XELL_SUCCESS {
                tracing::warn!(
                    code = sleep_rc,
                    "Intel XeFG: xellSetSleepMode failed (continuing; XeFG may stay inactive)"
                );
            }
        }

        let mut handle: *mut c_void = null_mut();
        // SAFETY: valid D3D12 device pointer.
        let fg_rc = unsafe { (api.create_context)(device.as_raw(), &mut handle) };
        if !xefg_ok(fg_rc) || handle.is_null() {
            tracing::warn!(
                code = fg_rc,
                "Intel XeFG: xefgSwapChainD3D12CreateContext failed; presenting without XeFG"
            );
            // SAFETY: xell context was created above.
            unsafe {
                let _ = (api.xell_destroy)(xell);
            }
            FAILED.store(true, Ordering::Release);
            return None;
        }

        // SAFETY: live XeFG and XeLL contexts.
        unsafe {
            let _ = (api.set_log)(handle, LOG_LEVEL_WARNING, log_callback, null_mut());
            let lat_rc = (api.set_latency)(handle, xell);
            if !xefg_ok(lat_rc) {
                tracing::warn!(
                    code = lat_rc,
                    "Intel XeFG: xefgSwapChainSetLatencyReduction failed"
                );
                let _ = (api.destroy)(handle);
                let _ = (api.xell_destroy)(xell);
                FAILED.store(true, Ordering::Release);
                return None;
            }
        }

        let mut props = XeFgProperties::default();
        // SAFETY: live context before initialization returns maxSupportedInterpolations.
        let props_rc = unsafe { (api.get_props)(handle, &mut props) };
        let max_supported = if xefg_ok(props_rc) && props.max_supported_interpolations > 0 {
            props.max_supported_interpolations
        } else {
            1
        };
        let want_gen = generated_per_real(requested_multiplier, max_supported);

        let init_params = XeFgInitParams {
            application_swap_chain: null_mut(),
            init_flags: INIT_FLAG_INVERTED_DEPTH,
            max_interpolated_frames: want_gen,
            creation_node_mask: 0,
            visible_node_mask: 0,
            temp_buffer_heap: null_mut(),
            buffer_heap_offset: 0,
            temp_texture_heap: null_mut(),
            texture_heap_offset: 0,
            pipeline_library: null_mut(),
            ui_mode: UI_MODE_AUTO,
        };
        // SAFETY: valid HWND, swapchain desc, queue, factory, and init_params.
        let init_rc = unsafe {
            (api.init_from_desc)(
                handle,
                hwnd,
                desc,
                null(),
                queue.as_raw(),
                factory.as_raw(),
                &init_params,
            )
        };
        if !xefg_ok(init_rc) {
            tracing::warn!(
                code = init_rc,
                max_supported,
                want_gen,
                "Intel XeFG: xefgSwapChainD3D12InitFromSwapChainDesc failed; presenting without XeFG"
            );
            // SAFETY: destroy XeFG before XeLL.
            unsafe {
                let _ = (api.destroy)(handle);
                let _ = (api.xell_destroy)(xell);
            }
            FAILED.store(true, Ordering::Release);
            return None;
        }

        let mut sc_raw: *mut c_void = null_mut();
        // SAFETY: querying IDXGISwapChain3 from initialized XeFG proxy swap chain.
        let sc_rc = unsafe { (api.get_swap_chain)(handle, &IDXGISwapChain3::IID, &mut sc_raw) };
        if !xefg_ok(sc_rc) || sc_raw.is_null() {
            tracing::warn!(
                code = sc_rc,
                "Intel XeFG: xefgSwapChainD3D12GetSwapChainPtr failed"
            );
            unsafe {
                let _ = (api.destroy)(handle);
                let _ = (api.xell_destroy)(xell);
            }
            FAILED.store(true, Ordering::Release);
            return None;
        }

        // SAFETY: XeFG returned an owned IDXGISwapChain3 COM pointer.
        let swap_chain = unsafe { IDXGISwapChain3::from_raw(sc_raw) };
        ACTIVE_MULTIPLIER.store(want_gen + 1, Ordering::Relaxed);
        tracing::info!(
            version = format_args!(
                "{}.{}.{}",
                api.version.major, api.version.minor, api.version.patch
            ),
            max_supported_generated = max_supported,
            active_multiplier = want_gen + 1,
            width = desc.Width,
            height = desc.Height,
            format = desc.Format.0,
            "Intel XeFG: D3D12 proxy swap chain initialized"
        );
        Some((
            swap_chain,
            Self {
                api,
                handle,
                xell,
                max_interpolated: want_gen,
                next_present_id: 1,
                current_present_id: 1,
                armed: false,
                last_frame: 0,
                prev_camera: None,
                logged: false,
                generated: AtomicU64::new(0),
                ui_active: false,
            },
        ))
    }

    /// Tags optional UI-only and HUD-less color textures for the current
    /// `present_id` (Intel XeSS-FG still displays the composed back buffer for
    /// real frames, and uses these tagged inputs to compose UI over generated
    /// frames cleanly).
    pub(crate) fn set_ui(
        &mut self,
        ui_resource: Option<(&ID3D12Resource, [u32; 2], D3D12_RESOURCE_STATES)>,
        hudless_resource: Option<(&ID3D12Resource, [u32; 2], D3D12_RESOURCE_STATES)>,
    ) {
        let present_id = self.current_present_id.max(1);
        match ui_resource {
            Some((tex, size, state)) => {
                if let Some((hudless, h_size, h_state)) = hudless_resource {
                    let h_data = XeFgResourceData {
                        kind: RES_HUDLESS_COLOR,
                        validity: RV_UNTIL_NEXT_PRESENT,
                        resource_base: XeFg2d { x: 0, y: 0 },
                        resource_size: XeFg2d {
                            x: h_size[0],
                            y: h_size[1],
                        },
                        resource: hudless.as_raw(),
                        incoming_state: h_state.0 as u32,
                    };
                    // SAFETY: live XeFG context and hudless resource held through Present.
                    let _ = unsafe {
                        (self.api.tag_resource)(self.handle, null_mut(), present_id, &h_data)
                    };
                }
                let data = XeFgResourceData {
                    kind: RES_UI,
                    validity: RV_UNTIL_NEXT_PRESENT,
                    resource_base: XeFg2d { x: 0, y: 0 },
                    resource_size: XeFg2d {
                        x: size[0],
                        y: size[1],
                    },
                    resource: tex.as_raw(),
                    incoming_state: state.0 as u32,
                };
                // SAFETY: live XeFG context and texture kept alive through present.
                let rc = unsafe {
                    (self.api.tag_resource)(self.handle, null_mut(), present_id, &data)
                };
                if xefg_ok(rc) {
                    if let Some(set_ui) = self.api.set_ui_state {
                        let _ = unsafe { set_ui(self.handle, UI_COMPOSITION_ENABLED) };
                    }
                    self.ui_active = true;
                }
            }
            None if self.ui_active => {
                if let Some(set_ui) = self.api.set_ui_state {
                    let _ = unsafe { set_ui(self.handle, UI_COMPOSITION_DISABLED) };
                }
                self.ui_active = false;
            }
            None => {}
        }
    }

    pub(crate) fn disable(&mut self) {
        if !self.armed {
            return;
        }
        // SAFETY: live XeFG context.
        let _ = unsafe { (self.api.set_enabled)(self.handle, 0) };
        self.armed = false;
        self.prev_camera = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        display: [u32; 2],
        rect: [u32; 4],
        frame: u64,
        input: &super::Inputs,
        depth_state: D3D12_RESOURCE_STATES,
        motion_state: D3D12_RESOURCE_STATES,
        camera_basis: Option<[[f32; 3]; 4]>,
    ) -> bool {
        if FAILED.load(Ordering::Acquire) {
            return false;
        }
        let present_id = self.next_present_id;
        self.current_present_id = present_id;
        self.next_present_id = self.next_present_id.wrapping_add(1).max(1);

        // Emit XeLL frame markers paired with `present_id` so XeLL stays active.
        // SAFETY: live XeLL context.
        unsafe {
            let _ = (self.api.xell_add_marker)(self.xell, present_id, XELL_SIMULATION_START);
            let _ = (self.api.xell_add_marker)(self.xell, present_id, XELL_SIMULATION_END);
            let _ = (self.api.xell_add_marker)(self.xell, present_id, XELL_RENDERSUBMIT_START);
            let _ = (self.api.xell_add_marker)(self.xell, present_id, XELL_RENDERSUBMIT_END);
        }

        let flags = input.frame.flags;
        if flags & FFX_MV_JITTERED != 0 {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    flags = format_args!("{flags:#x}"),
                    "Intel XeFG: title reported jittered motion vectors while proxy was initialized without JITTERED_MV"
                );
            }
        }

        let mv_size = if flags & FFX_DISPLAY_RESOLUTION_MV != 0 {
            [rect[2], rect[3]]
        } else {
            input.frame.render
        };
        let depth_res = XeFgResourceData {
            kind: RES_DEPTH,
            validity: RV_UNTIL_NEXT_PRESENT,
            resource_base: XeFg2d { x: 0, y: 0 },
            resource_size: XeFg2d {
                x: input.frame.render[0],
                y: input.frame.render[1],
            },
            resource: input.depth.texture.as_raw(),
            incoming_state: depth_state.0 as u32,
        };
        let motion_res = XeFgResourceData {
            kind: RES_MOTION_VECTOR,
            validity: RV_UNTIL_NEXT_PRESENT,
            resource_base: XeFg2d { x: 0, y: 0 },
            resource_size: XeFg2d {
                x: mv_size[0],
                y: mv_size[1],
            },
            resource: input.motion.texture.as_raw(),
            incoming_state: motion_state.0 as u32,
        };

        // SAFETY: live XeFG context; `RV_UNTIL_NEXT_PRESENT` holds resources until
        // Present finishes (via `Presenter::ahead`), so `pCmdList` is NULL.
        let depth_rc = unsafe {
            (self.api.tag_resource)(self.handle, null_mut(), present_id, &depth_res)
        };
        let mv_rc = unsafe {
            (self.api.tag_resource)(self.handle, null_mut(), present_id, &motion_res)
        };
        if !xefg_ok(depth_rc) || !xefg_ok(mv_rc) {
            tracing::warn!(
                depth_rc,
                mv_rc,
                "Intel XeFG: TagFrameResource failed; disabling XeFG for this frame"
            );
            self.disable();
            return false;
        }

        if rect != [0, 0, display[0], display[1]] {
            let back_rect = XeFgResourceData {
                kind: RES_BACKBUFFER,
                validity: RV_UNTIL_NEXT_PRESENT,
                resource_base: XeFg2d {
                    x: rect[0],
                    y: rect[1],
                },
                resource_size: XeFg2d {
                    x: rect[2],
                    y: rect[3],
                },
                resource: null_mut(),
                incoming_state: 0,
            };
            let _ = unsafe {
                (self.api.tag_resource)(self.handle, null_mut(), present_id, &back_rect)
            };
        }

        let reset = input.frame.reset || !self.armed || self.last_frame + 1 != frame;
        let snap = CameraSnapshot {
            basis: camera_basis,
            near: input.frame.camera[0],
            far: input.frame.camera[1],
            fov_rad: input.frame.camera[2],
            depth_inverted: flags & FFX_DEPTH_INVERTED != 0,
            depth_infinite: flags & FFX_DEPTH_INFINITE != 0,
        };
        let aspect = rect[2] as f32 / rect[3].max(1) as f32;
        let mats = camera_matrices(
            &snap,
            (!reset).then_some(self.prev_camera.as_ref()).flatten(),
            aspect,
        );
        self.prev_camera = Some(snap);

        let constants = XeFgFrameConstants {
            view_matrix: flatten(&mats.world_to_view),
            projection_matrix: flatten(&mats.view_to_clip),
            jitter_offset_x: input.frame.jitter[0],
            jitter_offset_y: input.frame.jitter[1],
            motion_vector_scale_x: input.frame.motion_scale[0],
            motion_vector_scale_y: input.frame.motion_scale[1],
            reset_history: u32::from(reset),
            frame_render_time: input.frame.frame_time_ms.max(0.0),
        };
        // SAFETY: live XeFG context and valid constants struct.
        let const_rc = unsafe { (self.api.tag_constants)(self.handle, present_id, &constants) };
        if !xefg_ok(const_rc) {
            tracing::warn!(code = const_rc, "Intel XeFG: TagFrameConstants failed");
            self.disable();
            return false;
        }

        // SAFETY: enable interpolation and associate the upcoming Present with `present_id`.
        let en_rc = unsafe { (self.api.set_enabled)(self.handle, 1) };
        let id_rc = unsafe { (self.api.set_present_id)(self.handle, present_id) };
        if !xefg_ok(en_rc) || !xefg_ok(id_rc) {
            tracing::warn!(en_rc, id_rc, "Intel XeFG: enable/present_id failed");
            self.disable();
            return false;
        }

        // SAFETY: live XeLL context paired with `present_id`.
        unsafe {
            let _ = (self.api.xell_add_marker)(self.xell, present_id, XELL_PRESENT_START);
        }

        self.armed = true;
        self.last_frame = frame;
        true
    }

    pub(crate) fn presented(&mut self, frame: u64) -> u64 {
        // SAFETY: live XeLL context paired with the just-completed Present.
        unsafe {
            let _ = (self.api.xell_add_marker)(
                self.xell,
                self.current_present_id,
                XELL_PRESENT_END,
            );
        }
        let mut status = XeFgPresentStatus::default();
        // SAFETY: live XeFG context.
        let rc = unsafe { (self.api.get_status)(self.handle, &mut status) };
        if !xefg_ok(rc) {
            return 0;
        }
        if status.frame_gen_result < 0 {
            tracing::warn!(
                frame,
                result = status.frame_gen_result,
                "Intel XeFG: interpolation reported an error"
            );
            return 0;
        }
        let generated = u64::from(status.frames_presented.saturating_sub(1));
        if generated > 0 {
            let total = self.generated.fetch_add(generated, Ordering::Relaxed) + generated;
            if !self.logged && total >= 3 {
                tracing::info!(
                    frame,
                    generated = total,
                    frames_presented = status.frames_presented,
                    max_interpolated = self.max_interpolated,
                    "Intel XeFG: generating interpolated frames"
                );
                self.logged = true;
            }
        }
        generated
    }

    pub(crate) fn generated_count(&self) -> u64 {
        self.generated.load(Ordering::Relaxed)
    }
}

#[allow(dead_code)]
const _: u32 = RES_HUDLESS_COLOR + UI_MODE_NONE;
