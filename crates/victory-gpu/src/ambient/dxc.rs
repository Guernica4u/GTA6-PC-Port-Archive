//! Runtime `dxcompiler.dll` (`IDxcCompiler3`) loader for SM 6.6 ambient compute
//! shaders, with automatic discovery and transparent FXC `cs_5_1` fallback.
//!
//! `VICTORY_DXC=0` disables DXC (forces FXC `cs_5_1` for A/B testing);
//! setting `VICTORY_DXC` to a DLL path overrides automatic discovery.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type Hresult = i32;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

/// `{73e22d93-e6ce-47f3-b5bf-f0664f39c1b0}`
const CLSID_DXC_COMPILER: Guid = Guid(
    0x73e2_2d93,
    0xe6ce,
    0x47f3,
    [0xb5, 0xbf, 0xf0, 0x66, 0x4f, 0x39, 0xc1, 0xb0],
);
/// `{228b4687-5a6a-4730-900c-9702b2203f54}`
const IID_IDXC_COMPILER3: Guid = Guid(
    0x228b_4687,
    0x5a6a,
    0x4730,
    [0x90, 0x0c, 0x97, 0x02, 0xb2, 0x20, 0x3f, 0x54],
);
/// `{58346cda-dde7-4497-9461-6f87af5e0659}`
const IID_IDXC_RESULT: Guid = Guid(
    0x5834_6cda,
    0xdde7,
    0x4497,
    [0x94, 0x61, 0x6f, 0x87, 0xaf, 0x5e, 0x06, 0x59],
);

/// `CP_UTF8` encoding for `DxcBuffer`.
const CP_UTF8: u32 = 65001;

#[repr(C)]
struct DxcBuffer {
    ptr: *const c_void,
    size: usize,
    encoding: u32,
}

type CreateInstance = unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> Hresult;

/// Raw COM interface pointer.
type Object = *mut *const usize;

unsafe fn method<F: Copy>(obj: Object, slot: usize) -> F {
    // SAFETY: caller names a valid vtable slot for `obj`.
    unsafe { std::mem::transmute_copy(&*(*obj).add(slot)) }
}

unsafe fn release(obj: Object) {
    if !obj.is_null() {
        // SAFETY: slot 2 of every COM interface is `IUnknown::Release`.
        unsafe { method::<unsafe extern "system" fn(Object) -> u32>(obj, 2)(obj) };
    }
}

/// Device shader-model & wave capabilities relevant to SM 6.6 ambient shaders.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Caps {
    pub(super) sm66: bool,
    pub(super) wave32: bool,
    pub(super) wave64: bool,
    pub(super) fp16: bool,
}

impl Caps {
    pub(super) fn query(device: &ID3D12Device) -> Self {
        let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: D3D_SHADER_MODEL_6_6,
        };
        // SAFETY: plain feature query with exact struct size.
        let sm66 = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut sm).cast(),
                size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32,
            )
        }
        .is_ok()
            && sm.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0;

        let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        // SAFETY: plain feature query with exact struct size.
        let o1_ok = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS1,
                (&raw mut o1).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS1>() as u32,
            )
        }
        .is_ok();
        let wave_ops = o1_ok && o1.WaveOps.as_bool();
        let wave32 = wave_ops && o1.WaveLaneCountMin <= 32 && o1.WaveLaneCountMax >= 32;
        let wave64 = wave_ops && o1.WaveLaneCountMin <= 64 && o1.WaveLaneCountMax >= 64;

        let mut o4 = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
        // SAFETY: plain feature query with exact struct size.
        let fp16 = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS4,
                (&raw mut o4).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS4>() as u32,
            )
        }
        .is_ok()
            && o4.Native16BitShaderOpsSupported.as_bool();

        Self { sm66, wave32, wave64, fp16 }
    }
}

struct Compiler {
    object: Object,
    path: String,
}

// SAFETY: `IDxcCompiler3` calls are serialized via the outer `Mutex`.
unsafe impl Send for Compiler {}

impl Drop for Compiler {
    fn drop(&mut self) {
        // SAFETY: we own one COM reference.
        unsafe { release(self.object) };
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn candidate_paths() -> Vec<Option<PathBuf>> {
    let mut out = Vec::new();
    if let Some(v) = std::env::var_os("VICTORY_DXC") {
        let s = v.to_string_lossy();
        let t = s.trim();
        if t.eq_ignore_ascii_case("0") || t.eq_ignore_ascii_case("off") {
            return out;
        }
        if !t.is_empty() && !t.eq_ignore_ascii_case("1") && !t.eq_ignore_ascii_case("on") {
            out.push(Some(PathBuf::from(t)));
            return out;
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("dxcompiler.dll");
        if p.exists() {
            out.push(Some(p));
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(&kits) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path().join(r"x64\dxcompiler.dll"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        versions.reverse();
        for p in versions {
            out.push(Some(p));
        }
    }
    let rdts = PathBuf::from(r"C:\Program Files\AMD\RadeonDeveloperToolSuite\utils\dx12\dxc\dxcompiler.dll");
    if rdts.exists() {
        out.push(Some(rdts));
    }
    out.push(None);
    out
}

fn try_load(path: Option<&Path>) -> Option<Compiler> {
    let label = path.map_or_else(|| "dxcompiler.dll".to_owned(), |p| p.display().to_string());
    // Preload sibling `dxil.dll` when loading from a known directory so DXC
    // signs the DXIL container in-process without needing `dxil.dll` on PATH.
    if let Some(p) = path {
        let dxil = p.with_file_name("dxil.dll");
        if dxil.exists() {
            let w: Vec<u16> = dxil.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
            // SAFETY: NUL-terminated path; module intentionally stays loaded.
            unsafe {
                let _ = LoadLibraryW(w.as_ptr());
            }
        }
    }
    let wname: Vec<u16> = path
        .map_or_else(|| "dxcompiler.dll".into(), |p| p.as_os_str().to_owned())
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: Win32 DLL loading + COM `DxcCreateInstance`.
    unsafe {
        let module = LoadLibraryW(wname.as_ptr());
        if module.is_null() {
            return None;
        }
        let create = GetProcAddress(module, c"DxcCreateInstance".as_ptr().cast())?;
        let create: CreateInstance = std::mem::transmute(create);
        let mut obj = std::ptr::null_mut();
        let hr = create(&CLSID_DXC_COMPILER, &IID_IDXC_COMPILER3, &mut obj);
        if hr < 0 || obj.is_null() {
            return None;
        }
        Some(Compiler { object: obj.cast(), path: label })
    }
}

fn compiler() -> Option<&'static Mutex<Compiler>> {
    static DXC: OnceLock<Option<Mutex<Compiler>>> = OnceLock::new();
    DXC.get_or_init(|| {
        for cand in candidate_paths() {
            if let Some(c) = try_load(cand.as_deref()) {
                tracing::info!(path = %c.path, "loaded dxcompiler.dll for SM 6.6 ambient shaders");
                return Some(Mutex::new(c));
            }
        }
        None
    })
    .as_ref()
}

fn compile_with_args(source: &str, label: &str, args: &[&str], require_signed: bool) -> Option<Vec<u8>> {
    let guard = compiler()?.lock().unwrap_or_else(|e| e.into_inner());
    let arg_storage: Vec<Vec<u16>> = args.iter().map(|s| wide_z(s)).collect();
    let arg_ptrs: Vec<*const u16> = arg_storage.iter().map(|w| w.as_ptr()).collect();
    let buf = DxcBuffer {
        ptr: source.as_ptr().cast(),
        size: source.len(),
        encoding: CP_UTF8,
    };
    // SAFETY: `IDxcCompiler3::Compile` (slot 3), `IDxcOperationResult::{GetStatus(3),
    // GetResult(4), GetErrorBuffer(5)}`, `IDxcBlob::{GetBufferPointer(3), GetBufferSize(4)}`.
    unsafe {
        let compile_fn: unsafe extern "system" fn(
            Object,
            *const DxcBuffer,
            *const *const u16,
            u32,
            *mut c_void,
            *const Guid,
            *mut *mut c_void,
        ) -> Hresult = method(guard.object, 3);
        let mut res_raw = std::ptr::null_mut();
        let hr = compile_fn(
            guard.object,
            &buf,
            arg_ptrs.as_ptr(),
            arg_ptrs.len() as u32,
            std::ptr::null_mut(),
            &IID_IDXC_RESULT,
            &mut res_raw,
        );
        if hr < 0 || res_raw.is_null() {
            tracing::warn!(label, hr = format_args!("{hr:#x}"), "DXC Compile failed");
            return None;
        }
        let res: Object = res_raw.cast();
        let mut status: Hresult = -1;
        let get_status: unsafe extern "system" fn(Object, *mut Hresult) -> Hresult = method(res, 3);
        let _ = get_status(res, &mut status);
        if status < 0 {
            let mut err_raw: Object = std::ptr::null_mut();
            let get_err: unsafe extern "system" fn(Object, *mut Object) -> Hresult = method(res, 5);
            if get_err(res, &mut err_raw) >= 0 && !err_raw.is_null() {
                let ptr: unsafe extern "system" fn(Object) -> *const u8 = method(err_raw, 3);
                let len: unsafe extern "system" fn(Object) -> usize = method(err_raw, 4);
                let bytes = std::slice::from_raw_parts(ptr(err_raw), len(err_raw));
                let msg = String::from_utf8_lossy(bytes);
                tracing::warn!(label, msg = msg.trim_end_matches('\0').trim(), "DXC compile error");
                release(err_raw);
            }
            release(res);
            return None;
        }
        let mut blob: Object = std::ptr::null_mut();
        let get_result: unsafe extern "system" fn(Object, *mut Object) -> Hresult = method(res, 4);
        let rhr = get_result(res, &mut blob);
        release(res);
        if rhr < 0 || blob.is_null() {
            return None;
        }
        let ptr: unsafe extern "system" fn(Object) -> *const u8 = method(blob, 3);
        let len: unsafe extern "system" fn(Object) -> usize = method(blob, 4);
        let bytes = std::slice::from_raw_parts(ptr(blob), len(blob)).to_vec();
        release(blob);
        if bytes.len() < 20 || &bytes[..4] != b"DXBC" {
            tracing::warn!(label, "DXC produced invalid DXBC/DXIL container");
            return None;
        }
        if require_signed && bytes[4..20].iter().all(|&b| b == 0) {
            tracing::warn!(label, "DXC produced unsigned DXIL container; falling back to FXC");
            return None;
        }
        Some(bytes)
    }
}

/// Compiles `source` at `entry` to signed `cs_6_6` DXIL using `dxcompiler.dll`.
/// Returns `None` if DXC is unavailable or disabled (`VICTORY_DXC=0`), or if
/// compilation/signing fails (caller falls back to FXC `cs_5_1`).
pub(super) fn compile_cs66(source: &str, entry: &str, caps: Caps) -> Option<Vec<u8>> {
    if !caps.sm66 {
        return None;
    }
    let mut args = vec!["-E", entry, "-T", "cs_6_6", "-O3", "-D", "SM66=1"];
    if caps.wave32 {
        args.extend(["-D", "HAS_WAVE32=1"]);
    }
    if caps.wave64 {
        args.extend(["-D", "HAS_WAVE64=1"]);
    }
    if caps.fp16 {
        args.extend(["-enable-16bit-types", "-D", "SM66_FP16=1"]);
    }
    compile_with_args(source, entry, &args, true)
}

/// Compiles a standalone HLSL replacement (`cs_6_6` or `vs_6_6`, entry `main`,
/// `-O3 -Qstrip_reflect`) via `dxcompiler.dll`. Container digest is verified
/// or populated afterward by `crate::shader_replace`.
pub(crate) fn compile_replace_66(source: &str, name: &str, target: &str) -> Option<Vec<u8>> {
    compile_with_args(source, name, &["-E", "main", "-T", target, "-O3", "-Qstrip_reflect"], false)
}
