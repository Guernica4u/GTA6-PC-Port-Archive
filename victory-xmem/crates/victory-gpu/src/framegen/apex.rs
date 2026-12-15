//! Apex Neural Rendering (Apex NR) D3D12 Frame Generation (2× to 6×).
//!
//! Loads `nvngx_dlssg.dll` from `VICTORY_APEX_NR_DIR` (installed via
//! `./setup.sh apex-nr`) and drives its native D3D12 `NVSDK_NGX_D3D12_*` API
//! on VIctory's direct presentation pipeline, generating 1 to 5 interpolated
//! frames per rendered frame (2×–6×) on AMD RDNA 2/3/4, Intel, and NVIDIA GPUs.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use victory_core::framegen::{
    CameraSnapshot, IDENTITY, camera_matrices, generated_per_real, planes,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, ID3D12Device,
    ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::core::Interface;

use crate::host::HostList;

pub(crate) const DLL: &str = "nvngx_dlssg.dll";
pub(crate) const PROVIDER_SUBDIR: &str = "Apex Neural Rendering FG/dlssg";

const NGX_SUCCESS: u32 = 1;
const NGX_FAIL: u32 = 0xBAD0_0000;
const NGX_VERSION_API: u32 = 0x0000_0015;
const NGX_FEATURE_FRAME_GENERATION: i32 = 11;
const APP_ID: u64 = 0x5649_4354; // "VICT"

const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_DEPTH_INFINITE: u32 = 1 << 4;

fn ngx_ok(code: u32) -> bool {
    code & 0xFFF0_0000 != NGX_FAIL
}

/// Checks that `dir` contains the expected Apex NR FG-V.B20 configuration and
/// model packs alongside `nvngx_dlssg.dll`.
pub(crate) fn has_models(dir: &Path) -> bool {
    [
        DLL,
        "nr_fg.ini",
        "path_table.json",
        "size_table.json",
        "adapters/pack.nrx",
        "kernels/pack.nrx",
        "kernels-portable/pack.nrx",
    ]
    .iter()
    .all(|name| dir.join(name).is_file())
        && ["portable", "dp4a", "packed", "coopmat", "portable-linalg"]
            .iter()
            .all(|path| {
                ["srgb8", "pq10"].iter().all(|color| {
                    dir.join(format!("programs/fg-lite-any-{path}-{color}/pack.nrx"))
                        .is_file()
                })
            })
}

/// Formats supported by Apex NR's built-in color models (`srgb8` and `pq10`).
pub(crate) fn supports_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    U64(u64),
    F32(f32),
    F64(f64),
    U32(u32),
    I32(i32),
    Ptr(*mut c_void),
}

impl Value {
    fn as_u64(self) -> Option<u64> {
        Some(match self {
            Value::U64(v) => v,
            Value::F32(v) => v as u64,
            Value::F64(v) => v as u64,
            Value::U32(v) => u64::from(v),
            Value::I32(v) => v as i64 as u64,
            Value::Ptr(_) => return None,
        })
    }

    fn as_f64(self) -> Option<f64> {
        Some(match self {
            Value::U64(v) => v as f64,
            Value::F32(v) => f64::from(v),
            Value::F64(v) => v,
            Value::U32(v) => f64::from(v),
            Value::I32(v) => f64::from(v),
            Value::Ptr(_) => return None,
        })
    }
}

/// MSVC x64 `NVSDK_NGX_Parameter` virtual table layout (overloads of the same
/// name are emitted in reverse declaration order by MSVC).
#[repr(C)]
struct WindowsVtable {
    set_ptr: unsafe extern "C" fn(*mut NgxParams, *const c_char, *mut c_void),
    set_d3d12: unsafe extern "C" fn(*mut NgxParams, *const c_char, *mut c_void),
    set_d3d11: unsafe extern "C" fn(*mut NgxParams, *const c_char, *mut c_void),
    set_i32: unsafe extern "C" fn(*mut NgxParams, *const c_char, i32),
    set_u32: unsafe extern "C" fn(*mut NgxParams, *const c_char, u32),
    set_f64: unsafe extern "C" fn(*mut NgxParams, *const c_char, f64),
    set_f32: unsafe extern "C" fn(*mut NgxParams, *const c_char, f32),
    set_u64: unsafe extern "C" fn(*mut NgxParams, *const c_char, u64),
    get_ptr: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut *mut c_void) -> u32,
    get_d3d12: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut *mut c_void) -> u32,
    get_d3d11: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut *mut c_void) -> u32,
    get_i32: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut i32) -> u32,
    get_u32: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut u32) -> u32,
    get_f64: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut f64) -> u32,
    get_f32: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut f32) -> u32,
    get_u64: unsafe extern "C" fn(*const NgxParams, *const c_char, *mut u64) -> u32,
    reset: unsafe extern "C" fn(*mut NgxParams),
}

#[repr(C)]
struct NgxParams {
    vtable: *const WindowsVtable,
    values: Mutex<BTreeMap<CString, Value>>,
}

// SAFETY: accessed under mutex or while passed synchronously to NGX calls.
unsafe impl Send for NgxParams {}

unsafe fn put(this: *const NgxParams, name: *const c_char, value: Value) {
    if this.is_null() || name.is_null() {
        return;
    }
    // SAFETY: caller contract from NGX C++ vtable invocation.
    let (this, name) = unsafe { (&*this, CStr::from_ptr(name)) };
    this.values
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_owned(), value);
}

unsafe fn find(this: *const NgxParams, name: *const c_char) -> Option<Value> {
    if this.is_null() || name.is_null() {
        return None;
    }
    // SAFETY: caller contract from NGX C++ vtable invocation.
    let (this, name) = unsafe { (&*this, CStr::from_ptr(name)) };
    this.values
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .copied()
}

unsafe fn give<T>(out: *mut T, value: Option<T>) -> u32 {
    match value {
        Some(v) if !out.is_null() => {
            // SAFETY: writable output slot supplied by caller.
            unsafe { out.write(v) };
            NGX_SUCCESS
        }
        _ => NGX_FAIL,
    }
}

unsafe extern "C" fn set_ptr(p: *mut NgxParams, n: *const c_char, v: *mut c_void) {
    unsafe { put(p, n, Value::Ptr(v)) };
}
unsafe extern "C" fn set_i32(p: *mut NgxParams, n: *const c_char, v: i32) {
    unsafe { put(p, n, Value::I32(v)) };
}
unsafe extern "C" fn set_u32(p: *mut NgxParams, n: *const c_char, v: u32) {
    unsafe { put(p, n, Value::U32(v)) };
}
unsafe extern "C" fn set_f64(p: *mut NgxParams, n: *const c_char, v: f64) {
    unsafe { put(p, n, Value::F64(v)) };
}
unsafe extern "C" fn set_f32(p: *mut NgxParams, n: *const c_char, v: f32) {
    unsafe { put(p, n, Value::F32(v)) };
}
unsafe extern "C" fn set_u64(p: *mut NgxParams, n: *const c_char, v: u64) {
    unsafe { put(p, n, Value::U64(v)) };
}

unsafe extern "C" fn get_ptr(p: *const NgxParams, n: *const c_char, out: *mut *mut c_void) -> u32 {
    let v = match unsafe { find(p, n) } {
        Some(Value::Ptr(ptr)) => Some(ptr),
        Some(other) => other.as_u64().map(|addr| addr as usize as *mut c_void),
        None => None,
    };
    unsafe { give(out, v) }
}
unsafe extern "C" fn get_i32(p: *const NgxParams, n: *const c_char, out: *mut i32) -> u32 {
    unsafe { give(out, find(p, n).and_then(Value::as_u64).map(|v| v as i32)) }
}
unsafe extern "C" fn get_u32(p: *const NgxParams, n: *const c_char, out: *mut u32) -> u32 {
    unsafe { give(out, find(p, n).and_then(Value::as_u64).map(|v| v as u32)) }
}
unsafe extern "C" fn get_f64(p: *const NgxParams, n: *const c_char, out: *mut f64) -> u32 {
    unsafe { give(out, find(p, n).and_then(Value::as_f64)) }
}
unsafe extern "C" fn get_f32(p: *const NgxParams, n: *const c_char, out: *mut f32) -> u32 {
    unsafe { give(out, find(p, n).and_then(Value::as_f64).map(|v| v as f32)) }
}
unsafe extern "C" fn get_u64(p: *const NgxParams, n: *const c_char, out: *mut u64) -> u32 {
    unsafe { give(out, find(p, n).and_then(Value::as_u64)) }
}
unsafe extern "C" fn reset_params(p: *mut NgxParams) {
    if !p.is_null() {
        // SAFETY: live NgxParams.
        unsafe { (&*p).values.lock().unwrap_or_else(|e| e.into_inner()).clear() };
    }
}

static VTABLE: WindowsVtable = WindowsVtable {
    set_ptr,
    set_d3d12: set_ptr,
    set_d3d11: set_ptr,
    set_i32,
    set_u32,
    set_f64,
    set_f32,
    set_u64,
    get_ptr,
    get_d3d12: get_ptr,
    get_d3d11: get_ptr,
    get_i32,
    get_u32,
    get_f64,
    get_f32,
    get_u64,
    reset: reset_params,
};

impl NgxParams {
    fn new() -> Box<Self> {
        Box::new(Self {
            vtable: &raw const VTABLE,
            values: Mutex::new(BTreeMap::new()),
        })
    }

    fn as_ptr(&mut self) -> *mut c_void {
        std::ptr::from_mut(self).cast()
    }

    fn u32(&self, name: &CStr, value: u32) {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), Value::U32(value));
    }

    fn f32(&self, name: &CStr, value: f32) {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), Value::F32(value));
    }

    fn ptr<T>(&self, name: &CStr, value: *const T) {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), Value::Ptr(value.cast_mut().cast()));
    }

    fn d3d12(&self, name: &CStr, res: &ID3D12Resource) {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), Value::Ptr(res.as_raw()));
    }

    fn get_u64(&self, name: &CStr) -> Option<u64> {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .copied()
            .and_then(Value::as_u64)
    }
}

// Disassembly-verified signatures in `nvngx_dlssg.dll` (Apex NR FG-V.B20).
type InitExtFn = unsafe extern "C" fn(u64, *const u16, *mut c_void, u32) -> u32;
type PopulateFn = unsafe extern "C" fn(*mut c_void) -> u32;
type CreateFn = unsafe extern "C" fn(*mut c_void, i32, *mut c_void, *mut *mut c_void) -> u32;
type EvaluateFn = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *const c_void) -> u32;
type ReleaseFn = unsafe extern "C" fn(*mut c_void) -> u32;
type Shutdown1Fn = unsafe extern "C" fn(*mut c_void) -> u32;

struct Api {
    data_dir: PathBuf,
    init_ext: InitExtFn,
    populate: PopulateFn,
    create: CreateFn,
    evaluate: EvaluateFn,
    release: ReleaseFn,
    #[allow(dead_code)]
    shutdown1: Shutdown1Fn,
}

// SAFETY: resolved DLL exports + immutable data path.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Api> = OnceLock::new();
static INITIALIZED_MAX: OnceLock<Result<u32, String>> = OnceLock::new();
static ACTIVE_MULTIPLIER: AtomicU32 = AtomicU32::new(2);
static FAILED: AtomicBool = AtomicBool::new(false);

pub(crate) fn loaded() -> bool {
    API.get().is_some() && !FAILED.load(Ordering::Acquire)
}

pub(crate) fn active_multiplier() -> u32 {
    ACTIVE_MULTIPLIER.load(Ordering::Relaxed).clamp(2, 6)
}

/// Resolves the directory containing `nvngx_dlssg.dll` from either the package
/// root (`deps/apex-nr`) or the provider subdirectory directly.
pub(crate) fn resolve_provider_dir(dir: &Path) -> PathBuf {
    if dir.join(DLL).is_file() {
        dir.to_path_buf()
    } else {
        dir.join(PROVIDER_SUBDIR)
    }
}

/// Verifies model files and loads `nvngx_dlssg.dll` from `dir`.
pub(crate) fn load(dir: &Path, cache_dir: &Path) -> Result<String, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };

    let provider_dir = resolve_provider_dir(dir);
    let path = std::path::absolute(provider_dir.join(DLL)).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err(format!("no {DLL} in {}", provider_dir.display()));
    }
    if !has_models(&provider_dir) {
        return Err(format!(
            "incomplete Apex NR model packs in {} (run ./setup.sh apex-nr)",
            provider_dir.display()
        ));
    }

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let search = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    // SAFETY: NUL-terminated path; its own folder and System32 only.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), search) };
    if module.is_null() {
        return Err(format!(
            "{DLL} did not load ({})",
            std::io::Error::last_os_error()
        ));
    }

    let find = |name: &CStr| -> Result<*const c_void, String> {
        // SAFETY: loaded module handle and NUL-terminated ASCII symbol name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("{DLL} missing export {}", name.to_string_lossy()))
    };

    let data_dir = cache_dir.join("apex-nr");
    // SAFETY: D3D12 NGX signatures verified against `nvngx_dlssg.dll`.
    let api = unsafe {
        Api {
            data_dir,
            init_ext: std::mem::transmute::<*const c_void, InitExtFn>(find(
                c"NVSDK_NGX_D3D12_Init_Ext",
            )?),
            populate: std::mem::transmute::<*const c_void, PopulateFn>(find(
                c"NVSDK_NGX_D3D12_PopulateParameters_Impl",
            )?),
            create: std::mem::transmute::<*const c_void, CreateFn>(find(
                c"NVSDK_NGX_D3D12_CreateFeature",
            )?),
            evaluate: std::mem::transmute::<*const c_void, EvaluateFn>(find(
                c"NVSDK_NGX_D3D12_EvaluateFeature",
            )?),
            release: std::mem::transmute::<*const c_void, ReleaseFn>(find(
                c"NVSDK_NGX_D3D12_ReleaseFeature",
            )?),
            shutdown1: std::mem::transmute::<*const c_void, Shutdown1Fn>(find(
                c"NVSDK_NGX_D3D12_Shutdown1",
            )?),
        }
    };
    let _ = API.set(api);
    FAILED.store(false, Ordering::Release);
    Ok(path.display().to_string())
}

fn ensure_initialized(device: &ID3D12Device) -> Result<u32, String> {
    use std::os::windows::ffi::OsStrExt;
    INITIALIZED_MAX
        .get_or_init(|| {
            let api = API.get().ok_or("Apex NR is not loaded")?;
            std::fs::create_dir_all(&api.data_dir).map_err(|e| e.to_string())?;
            let path: Vec<u16> = api
                .data_dir
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            // SAFETY: live D3D12 device and NUL-terminated UTF-16 cache path.
            let code = unsafe {
                (api.init_ext)(APP_ID, path.as_ptr(), device.as_raw(), NGX_VERSION_API)
            };
            if !ngx_ok(code) {
                return Err(format!("NVSDK_NGX_D3D12_Init_Ext failed ({code:#x})"));
            }
            let mut caps = NgxParams::new();
            // SAFETY: valid MSVC-layout NgxParams vtable.
            let cap_code = unsafe { (api.populate)(caps.as_ptr()) };
            let max = caps
                .get_u64(c"DLSSG.MultiFrameCountMax")
                .unwrap_or(1)
                .clamp(1, 5) as u32;
            if !ngx_ok(cap_code) || caps.get_u64(c"FrameGeneration.Available") == Some(0) {
                return Err(format!(
                    "Apex NR reports frame generation unavailable on this device ({cap_code:#x})"
                ));
            }
            tracing::info!(
                max_generated = max,
                max_multiplier = max + 1,
                "Apex NR: D3D12 NGX initialized"
            );
            Ok(max)
        })
        .clone()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FeatureKey {
    display: [u32; 2],
    render: [u32; 2],
    format: DXGI_FORMAT,
    pq: bool,
}

pub(crate) struct ApexGenerator {
    api: &'static Api,
    handle: *mut c_void,
    key: Option<FeatureKey>,
    params: Box<NgxParams>,
    max_generated: u32,
    requested_multiplier: u32,
    prev_camera: Option<CameraSnapshot>,
    generated_total: AtomicU64,
    logged: bool,
}

// SAFETY: owned exclusively by the host presenter.
unsafe impl Send for ApexGenerator {}

impl Drop for ApexGenerator {
    fn drop(&mut self) {
        self.release_handle();
    }
}

impl ApexGenerator {
    pub(crate) fn new(requested_multiplier: u32) -> Option<Self> {
        let api = API.get()?;
        if FAILED.load(Ordering::Acquire) {
            return None;
        }
        Some(Self {
            api,
            handle: null_mut(),
            key: None,
            params: NgxParams::new(),
            max_generated: 1,
            requested_multiplier,
            prev_camera: None,
            generated_total: AtomicU64::new(0),
            logged: false,
        })
    }

    fn release_handle(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: GPU queue settled before releasing active NGX feature handle.
            let code = unsafe { (self.api.release)(self.handle) };
            tracing::info!(code = format_args!("{code:#x}"), "Apex NR: released D3D12 feature");
            self.handle = null_mut();
        }
        self.key = None;
        self.prev_camera = None;
    }

    pub(crate) fn invalidate(&mut self) {
        if !self.handle.is_null() {
            crate::host::settle_for_present();
            self.release_handle();
        }
    }

    pub(crate) fn desired_generated_count(&self) -> usize {
        generated_per_real(self.requested_multiplier, self.max_generated) as usize
    }

    pub(crate) fn prepare(
        &mut self,
        device: &ID3D12Device,
        list: &HostList,
        display: [u32; 2],
        render: [u32; 2],
        format: DXGI_FORMAT,
        pq: bool,
    ) -> Result<usize, String> {
        if FAILED.load(Ordering::Acquire) {
            return Err("Apex NR previously failed".into());
        }
        if !supports_format(format) {
            return Err(format!(
                "Apex NR supports RGBA8/BGRA8 SDR and R10G10B10A2 HDR10 PQ (got DXGI format {})",
                format.0
            ));
        }
        let max_gen = ensure_initialized(device)?;
        self.max_generated = max_gen;
        let gen_count = generated_per_real(self.requested_multiplier, max_gen);
        ACTIVE_MULTIPLIER.store(gen_count + 1, Ordering::Relaxed);

        let want = FeatureKey {
            display,
            render,
            format,
            pq,
        };
        if self.key == Some(want) && !self.handle.is_null() {
            return Ok(gen_count as usize);
        }

        if !self.handle.is_null() {
            crate::host::settle_for_present();
            self.release_handle();
        }

        let mut create_params = NgxParams::new();
        create_params.u32(c"CreationNodeMask", 1);
        create_params.u32(c"VisibilityNodeMask", 1);
        create_params.u32(c"Width", display[0]);
        create_params.u32(c"Height", display[1]);
        create_params.u32(c"DLSSG.Width", display[0]);
        create_params.u32(c"DLSSG.Height", display[1]);
        create_params.u32(c"DLSSG.BackbufferFormat", format.0 as u32);
        create_params.u32(c"DLSSG.RenderWidth", render[0]);
        create_params.u32(c"DLSSG.RenderHeight", render[1]);
        create_params.u32(c"DLSSG.InternalWidth", render[0]);
        create_params.u32(c"DLSSG.InternalHeight", render[1]);
        create_params.u32(c"DLSSG.DynamicResolution", 0);
        create_params.u32(c"DLSSG.BackbufferSubrectWidth", display[0]);
        create_params.u32(c"DLSSG.BackbufferSubrectHeight", display[1]);
        create_params.u32(c"DLSSG.ColorBuffersHDR", u32::from(pq));

        let mut handle: *mut c_void = null_mut();
        // SAFETY: open D3D12 command list and live NGX parameter bag.
        let code = unsafe {
            (self.api.create)(
                list.list.as_raw(),
                NGX_FEATURE_FRAME_GENERATION,
                create_params.as_ptr(),
                &mut handle,
            )
        };
        if !ngx_ok(code) || handle.is_null() {
            FAILED.store(true, Ordering::Release);
            return Err(format!("NVSDK_NGX_D3D12_CreateFeature failed ({code:#x})"));
        }

        self.handle = handle;
        self.key = Some(want);
        self.prev_camera = None;
        let screen = display;
        tracing::info!(
            ?screen,
            ?render,
            format = format.0,
            pq,
            multiplier = gen_count + 1,
            "Apex NR: D3D12 frame-generation feature created"
        );
        Ok(gen_count as usize)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate(
        &mut self,
        list: &HostList,
        scene: &ID3D12Resource,
        outputs: &[ID3D12Resource],
        display: [u32; 2],
        input: &super::Inputs,
        camera_basis: Option<[[f32; 3]; 4]>,
        frame_id: u64,
        reset: bool,
        pq: bool,
    ) -> Result<usize, String> {
        if self.handle.is_null() || outputs.is_empty() {
            return Ok(0);
        }
        let flags = input.frame.flags;
        let mv_size = if flags & FFX_DISPLAY_RESOLUTION_MV != 0 {
            display
        } else {
            input.frame.render
        };
        let aspect = display[0] as f32 / display[1].max(1) as f32;
        let snap = CameraSnapshot {
            basis: camera_basis,
            near: input.frame.camera[0],
            far: input.frame.camera[1],
            fov_rad: input.frame.camera[2],
            depth_inverted: flags & FFX_DEPTH_INVERTED != 0,
            depth_infinite: flags & FFX_DEPTH_INFINITE != 0,
        };
        let mats = camera_matrices(
            &snap,
            (!reset).then_some(self.prev_camera.as_ref()).flatten(),
            aspect,
        );
        self.prev_camera = Some(snap);

        let count = outputs.len().min(self.max_generated as usize).max(1);
        let p = &mut self.params;
        p.d3d12(c"DLSSG.Backbuffer", scene);
        p.d3d12(c"DLSSG.HUDLess", scene);
        p.d3d12(c"DLSSG.Depth", &input.depth.texture);
        p.d3d12(c"DLSSG.MVecs", &input.motion.texture);
        p.u32(c"DLSSG.MultiFrameCount", count as u32);
        p.u32(c"DLSSG.BackbufferFrameID", frame_id as u32);
        p.u32(c"DLSSG.Reset", u32::from(reset));
        p.ptr(c"DLSSG.CameraViewToClip", mats.view_to_clip.as_ptr());
        p.ptr(c"DLSSG.ClipToCameraView", mats.clip_to_view.as_ptr());
        p.ptr(c"DLSSG.ClipToLensClip", IDENTITY.as_ptr());
        p.ptr(c"DLSSG.ClipToPrevClip", mats.clip_to_prev_clip.as_ptr());
        p.ptr(c"DLSSG.PrevClipToClip", mats.prev_clip_to_clip.as_ptr());
        // Apex NR takes motion vectors directly in render pixels.
        p.f32(c"DLSSG.MvecScaleX", input.frame.motion_scale[0]);
        p.f32(c"DLSSG.MvecScaleY", input.frame.motion_scale[1]);
        p.f32(c"DLSSG.JitterOffsetX", input.frame.jitter[0]);
        p.f32(c"DLSSG.JitterOffsetY", input.frame.jitter[1]);
        p.u32(
            c"DLSSG.MvecJittered",
            u32::from(flags & FFX_MV_JITTERED != 0),
        );
        if let Some(cam) = camera_basis {
            for (axis, idx) in [("Pos", 0), ("Up", 1), ("Right", 2), ("Fwd", 3)] {
                for (c, comp) in ["X", "Y", "Z"].iter().enumerate() {
                    if let Ok(key) = CString::new(format!("DLSSG.Camera{axis}{comp}")) {
                        p.f32(&key, cam[idx][c]);
                    }
                }
            }
        }
        let (near, far) = planes(input.frame.camera[0], input.frame.camera[1])
            .filter(|(_, far)| far.is_finite())
            .unwrap_or((input.frame.camera[0], input.frame.camera[1]));
        p.f32(c"DLSSG.CameraNear", near);
        p.f32(c"DLSSG.CameraFar", far);
        p.f32(c"DLSSG.CameraFOV", input.frame.camera[2]);
        p.f32(c"DLSSG.CameraAspectRatio", aspect);
        p.u32(c"DLSSG.ColorBuffersHDR", u32::from(pq));
        p.u32(
            c"DLSSG.DepthInverted",
            u32::from(flags & FFX_DEPTH_INVERTED != 0),
        );
        p.u32(c"DLSSG.CameraMotionIncluded", 1);
        p.u32(c"DLSSG.NotRenderingGameFrames", 0);
        p.u32(c"DLSSG.OrthoProjection", 0);
        p.u32(c"DLSSG.MvecDilated", 0);
        p.u32(c"DLSSG.MenuDetectionEnabled", 0);
        p.u32(c"DLSSG.MVecsSubrectWidth", mv_size[0]);
        p.u32(c"DLSSG.MVecsSubrectHeight", mv_size[1]);
        p.u32(c"DLSSG.DepthSubrectWidth", input.frame.render[0]);
        p.u32(c"DLSSG.DepthSubrectHeight", input.frame.render[1]);
        for what in ["HUDLess", "Backbuffer", "OutputInterpolated"] {
            for (dim, val) in [("Width", display[0]), ("Height", display[1])] {
                if let Ok(key) = CString::new(format!("DLSSG.{what}Subrect{dim}")) {
                    p.u32(&key, val);
                }
            }
        }

        let mut made = 0usize;
        for (k, out) in outputs.iter().take(count).enumerate() {
            // Transition output texture to UAV for Apex NR write, then back to SRV for compose.
            // SAFETY: open command list and live output texture.
            unsafe {
                list.list.ResourceBarrier(&[crate::host::transition(
                    out,
                    D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
            }
            p.d3d12(c"DLSSG.OutputInterpolated", out);
            p.u32(c"DLSSG.MultiFrameIndex", (k + 1) as u32);
            let params_ptr = p.as_ptr();
            // SAFETY: open D3D12 command list, live feature handle, and live parameters.
            let code = unsafe {
                (self.api.evaluate)(list.list.as_raw(), self.handle, params_ptr, null())
            };
            unsafe {
                list.list.ResourceBarrier(&[crate::host::transition(
                    out,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
                )]);
            }
            if !ngx_ok(code) {
                FAILED.store(true, Ordering::Release);
                return Err(format!(
                    "NVSDK_NGX_D3D12_EvaluateFeature failed at frame index {} ({code:#x})",
                    k + 1
                ));
            }
            made += 1;
        }

        let total = self
            .generated_total
            .fetch_add(made as u64, Ordering::Relaxed)
            + made as u64;
        if !self.logged && total >= 3 {
            tracing::info!(
                generated = total,
                per_real = made,
                multiplier = made + 1,
                "Apex NR: generating interpolated frames"
            );
            self.logged = true;
        }
        Ok(made)
    }

    pub(crate) fn generated_count(&self) -> u64 {
        self.generated_total.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ngx_params_msvc_vtable_roundtrips_values() {
        let mut params = NgxParams::new();
        let raw = params.as_ptr().cast::<NgxParams>();
        // SAFETY: exercising our own MSVC-ordered vtable directly.
        unsafe {
            let vt = &*(*raw).vtable;
            (vt.set_u32)(raw, c"DLSSG.MultiFrameCount".as_ptr(), 5);
            (vt.set_f32)(raw, c"DLSSG.CameraNear".as_ptr(), 0.15);
            (vt.set_u64)(raw, c"DLSSG.MultiFrameCountMax".as_ptr(), 5);
            (vt.set_d3d12)(raw, c"DLSSG.Backbuffer".as_ptr(), 0x1234 as *mut c_void);

            let mut out_u32 = 0u32;
            let mut out_f32 = 0.0f32;
            let mut out_u64 = 0u64;
            let mut out_ptr = null_mut();
            assert_eq!(
                (vt.get_u32)(raw, c"DLSSG.MultiFrameCount".as_ptr(), &mut out_u32),
                NGX_SUCCESS
            );
            assert_eq!(out_u32, 5);
            assert_eq!(
                (vt.get_f32)(raw, c"DLSSG.CameraNear".as_ptr(), &mut out_f32),
                NGX_SUCCESS
            );
            assert!((out_f32 - 0.15).abs() < 1e-6);
            assert_eq!(
                (vt.get_u64)(raw, c"DLSSG.MultiFrameCountMax".as_ptr(), &mut out_u64),
                NGX_SUCCESS
            );
            assert_eq!(out_u64, 5);
            assert_eq!(
                (vt.get_d3d12)(raw, c"DLSSG.Backbuffer".as_ptr(), &mut out_ptr),
                NGX_SUCCESS
            );
            assert_eq!(out_ptr, 0x1234 as *mut c_void);

            (vt.reset)(raw);
            assert_eq!(
                (vt.get_u32)(raw, c"DLSSG.MultiFrameCount".as_ptr(), &mut out_u32),
                NGX_FAIL
            );
        }
    }

    #[test]
    fn has_models_validates_complete_pack_tree() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_models(dir.path()));
        for f in [
            DLL,
            "nr_fg.ini",
            "path_table.json",
            "size_table.json",
            "adapters/pack.nrx",
            "kernels/pack.nrx",
            "kernels-portable/pack.nrx",
        ] {
            let p = dir.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"ok").unwrap();
        }
        assert!(!has_models(dir.path()));
        for path in ["portable", "dp4a", "packed", "coopmat", "portable-linalg"] {
            for color in ["srgb8", "pq10"] {
                let p = dir
                    .path()
                    .join(format!("programs/fg-lite-any-{path}-{color}/pack.nrx"));
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, b"ok").unwrap();
            }
        }
        assert!(has_models(dir.path()));
    }
}
