//! The floor of the stack and what lifts a small dispatch above it
//! (`docs/ARCHITECTURE-PERF.md`, option B, steps 2 to 4). Measurements on the
//! card, ignored by default; they assert only that the card answered.
//!
//! Every variant is one list of [`N`] small dispatches (or mesh draws) of one
//! thread group, timed on the card by one pair of timestamps around the whole
//! list. [`WARM`] lists of the same commands run first, then [`TIMED`] more,
//! all sent back to back with no wait between them; the best and the median
//! of the timed ones are printed, per dispatch and whole. Each pass runs
//! twice: with the warm-up alone, and with a keep-awake compute load on a
//! second queue beside it (as `host/awake.rs`; its own load is then part of
//! what is measured). The shader clock is read from sysfs before, during and
//! after every variant.
//!
//! The card is the adapter with the most dedicated memory, not adapter 0.
//! Shaders are DXIL from `deps/dxc/dxcompiler.dll`, loaded at run time
//! (`VICTORY_DXCOMPILER` names another directory holding `dxcompiler.dll`
//! and `dxil.dll`, as wine sees it).
//!
//! Run (inside the build box, then under wine):
//! `PKG=victory-gpu ./build.sh test --lib --no-run`, then
//! `victory_gpu-*.exe indirect::floor --ignored --nocapture --test-threads=1`,
//! once more with `RADV_PERFTEST=nosam`, and each of the two again with
//! `RADV_LAZY_L2_WRITEBACK=2` (the header of a pass names both).
//! `floor_followup` alone runs the stamping and barrier rows, with the
//! keep-awake load only.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{GUID, HRESULT, Interface, PCWSTR, s};

/// Dispatches a list: the count of `batch_costs`, the executions of a
/// captured frame.
const N: u32 = 2355;
/// Lists ahead of the timed ones. They bring the shader clock up for
/// variants whose lists take a millisecond or more; lighter ones stay near
/// 1.6 GHz, so compare those in the keep-awake pass.
const WARM: usize = 32;
const TIMED: usize = 8;
const LISTS: usize = WARM + TIMED;
/// Bytes between two indirect records (the title keeps them 32 apart).
const STEP: u64 = 32;
/// The buffers the load variants read: large enough that a fresh line per
/// dispatch is never one read before in the same pass.
const BIG: u64 = 256 << 20;

// ---------------------------------------------------------------------------
// DXC by hand: the `windows` crate here has no binding for it, and the test
// exe must load without it.

#[repr(C)]
struct DxcBuffer {
    ptr: *const c_void,
    size: usize,
    encoding: u32,
}

type CreateInstance =
    unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
type CompileFn = unsafe extern "system" fn(
    *mut c_void,
    *const DxcBuffer,
    *const PCWSTR,
    u32,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type GetBlob = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
type GetStatus = unsafe extern "system" fn(*mut c_void, *mut HRESULT) -> HRESULT;
type BlobPtr = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
type BlobLen = unsafe extern "system" fn(*mut c_void) -> usize;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type DisassembleFn = unsafe extern "system" fn(
    *mut c_void,
    *const DxcBuffer,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

const CLSID_DXC_COMPILER: GUID = GUID::from_u128(0x73e22d93_e6ce_47f3_b5bf_f0664f39c1b0);
const IID_DXC_COMPILER3: GUID = GUID::from_u128(0x228b4687_5a6a_4730_900c_9702b2203f54);
const IID_DXC_RESULT: GUID = GUID::from_u128(0x58346cda_dde7_4497_9461_6f87af5e0659);

/// Slot `slot` of a COM object's table.
///
/// # Safety
/// `obj` is a live COM object whose interface has a method of type `F` there.
unsafe fn method<F: Copy>(obj: *mut c_void, slot: usize) -> F {
    // SAFETY: by the caller.
    unsafe {
        let table = *(obj as *const *const usize);
        std::mem::transmute_copy(&*table.add(slot))
    }
}

/// # Safety
/// `obj` is a live COM object or null.
unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        // SAFETY: slot 2 of every COM interface is Release.
        unsafe { method::<ReleaseFn>(obj, 2)(obj) };
    }
}

/// # Safety
/// `blob` is a live `IDxcBlob`.
unsafe fn blob_bytes(blob: *mut c_void) -> Vec<u8> {
    // SAFETY: IDxcBlob GetBufferPointer (3) and GetBufferSize (4).
    unsafe {
        let p = method::<BlobPtr>(blob, 3)(blob);
        let n = method::<BlobLen>(blob, 4)(blob);
        if p.is_null() || n == 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(p.cast::<u8>(), n).to_vec()
    }
}

struct Dxc {
    compiler: *mut c_void,
    dir: String,
}

impl Dxc {
    /// `deps\dxc` of this tree as wine sees it, or `VICTORY_DXCOMPILER`.
    fn dir() -> String {
        if let Some(d) = std::env::var_os("VICTORY_DXCOMPILER") {
            return d.to_string_lossy().into_owned();
        }
        let crate_dir = env!("CARGO_MANIFEST_DIR");
        let root = crate_dir
            .strip_suffix("/crates/victory-gpu")
            .unwrap_or(crate_dir);
        format!("Z:{}\\deps\\dxc", root.replace('/', "\\"))
    }

    fn load() -> Result<Self, String> {
        let dir = Self::dir();
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: plain library loads by full path; the function is
        // `DxcCreateInstance` as dxcapi.h declares it.
        unsafe {
            // Signing: dxcompiler finds the validator by module name.
            let _ = LoadLibraryW(PCWSTR(wide(&format!("{dir}\\dxil.dll")).as_ptr()));
            let module = LoadLibraryW(PCWSTR(wide(&format!("{dir}\\dxcompiler.dll")).as_ptr()))
                .map_err(|e| format!("LoadLibrary({dir}\\dxcompiler.dll): {e}"))?;
            let create = GetProcAddress(module, s!("DxcCreateInstance"))
                .ok_or("dxcompiler.dll lacks DxcCreateInstance")?;
            let create: CreateInstance = std::mem::transmute(create);
            let mut compiler = std::ptr::null_mut();
            let hr = create(&CLSID_DXC_COMPILER, &IID_DXC_COMPILER3, &mut compiler);
            if hr.is_err() || compiler.is_null() {
                return Err(format!("DxcCreateInstance(compiler): {hr:?}"));
            }
            Ok(Self { compiler, dir })
        }
    }

    fn compile(&self, source: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
        let args: Vec<Vec<u16>> = ["-E", entry, "-T", target, "-O3"]
            .iter()
            .map(|a| a.encode_utf16().chain([0]).collect())
            .collect();
        let ptrs: Vec<PCWSTR> = args.iter().map(|a| PCWSTR(a.as_ptr())).collect();
        let buffer = DxcBuffer {
            ptr: source.as_ptr().cast(),
            size: source.len(),
            encoding: 65001,
        };
        // SAFETY: IDxcCompiler3::Compile (slot 3); IDxcResult GetStatus (3),
        // GetResult (4), GetErrorBuffer (5); every object released once.
        unsafe {
            let mut result = std::ptr::null_mut();
            let hr = method::<CompileFn>(self.compiler, 3)(
                self.compiler,
                &buffer,
                ptrs.as_ptr(),
                ptrs.len() as u32,
                std::ptr::null_mut(),
                &IID_DXC_RESULT,
                &mut result,
            );
            if hr.is_err() || result.is_null() {
                return Err(format!("Compile: {hr:?}"));
            }
            let mut status = HRESULT(0);
            let _ = method::<GetStatus>(result, 3)(result, &mut status);
            let out = if status.is_ok() {
                let mut blob = std::ptr::null_mut();
                let _ = method::<GetBlob>(result, 4)(result, &mut blob);
                let bytes = if blob.is_null() {
                    Vec::new()
                } else {
                    blob_bytes(blob)
                };
                release(blob);
                Ok(bytes)
            } else {
                let mut errors = std::ptr::null_mut();
                let _ = method::<GetBlob>(result, 5)(result, &mut errors);
                let text = if errors.is_null() {
                    Vec::new()
                } else {
                    blob_bytes(errors)
                };
                release(errors);
                Err(String::from_utf8_lossy(&text).into_owned())
            };
            release(result);
            out
        }
    }

    /// The text form of a DXIL container (`IDxcCompiler3::Disassemble`).
    fn disassemble(&self, dxil: &[u8]) -> Result<String, String> {
        let buffer = DxcBuffer {
            ptr: dxil.as_ptr().cast(),
            size: dxil.len(),
            encoding: 0,
        };
        // SAFETY: IDxcCompiler3::Disassemble (slot 4); IDxcResult as in
        // `compile`; every object released once.
        unsafe {
            let mut result = std::ptr::null_mut();
            let hr = method::<DisassembleFn>(self.compiler, 4)(
                self.compiler,
                &buffer,
                &IID_DXC_RESULT,
                &mut result,
            );
            if hr.is_err() || result.is_null() {
                return Err(format!("Disassemble: {hr:?}"));
            }
            let mut status = HRESULT(0);
            let _ = method::<GetStatus>(result, 3)(result, &mut status);
            let mut blob = std::ptr::null_mut();
            let slot = if status.is_ok() { 4 } else { 5 };
            let _ = method::<GetBlob>(result, slot)(result, &mut blob);
            let text = if blob.is_null() {
                Vec::new()
            } else {
                blob_bytes(blob)
            };
            release(blob);
            release(result);
            let text = String::from_utf8_lossy(&text).into_owned();
            if status.is_ok() { Ok(text) } else { Err(text) }
        }
    }
}

impl Drop for Dxc {
    fn drop(&mut self) {
        // SAFETY: ours, released once.
        unsafe { release(self.compiler) };
    }
}

// ---------------------------------------------------------------------------
// The shader clock, from the Linux side through wine's `Z:` drive.

struct Clock {
    /// `pp_dpm_sclk`: the level marked `*`.
    sclk: Option<PathBuf>,
    mclk: Option<PathBuf>,
    /// hwmon `freq1_input`: the shader clock in Hz, sampled while lists run.
    freq: Option<PathBuf>,
    card: String,
}

impl Clock {
    fn find() -> Self {
        let mut best: Option<(u64, PathBuf, String)> = None;
        if let Ok(dir) = std::fs::read_dir("Z:\\sys\\class\\drm") {
            for e in dir.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with("card") || name.contains('-') {
                    continue;
                }
                let device = e.path().join("device");
                let vram = std::fs::read_to_string(device.join("mem_info_vram_total"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                if best.as_ref().is_none_or(|b| vram > b.0) {
                    best = Some((vram, device, name));
                }
            }
        }
        let Some((_, device, card)) = best else {
            return Self {
                sclk: None,
                mclk: None,
                freq: None,
                card: "none readable".into(),
            };
        };
        let freq = std::fs::read_dir(device.join("hwmon"))
            .ok()
            .and_then(|mut d| d.next())
            .and_then(|e| e.ok())
            .map(|e| e.path().join("freq1_input"))
            .filter(|p| std::fs::read_to_string(p).is_ok());
        let file = |n: &str| Some(device.join(n)).filter(|p| std::fs::read_to_string(p).is_ok());
        Self {
            sclk: file("pp_dpm_sclk"),
            mclk: file("pp_dpm_mclk"),
            freq,
            card,
        }
    }

    fn star(path: &Option<PathBuf>) -> String {
        path.as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| {
                t.lines()
                    .find(|l| l.contains('*'))
                    .map(|l| l.trim().to_owned())
            })
            .unwrap_or_else(|| "unreadable".into())
    }

    fn mhz(&self) -> Option<u32> {
        let p = self.freq.as_ref()?;
        let hz: u64 = std::fs::read_to_string(p).ok()?.trim().parse().ok()?;
        Some((hz / 1_000_000) as u32)
    }

    fn levels(&self) -> String {
        format!(
            "sclk {} mclk {}",
            Self::star(&self.sclk),
            Self::star(&self.mclk)
        )
    }
}

// ---------------------------------------------------------------------------
// Keep-awake: as `host/awake.rs` (diagnostics only there), one group of 64
// threads counting for about 2 ms, sent over and over on a compute queue.

const COUNT: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer sum : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x;
    [loop] for (uint i = 0; i < 400000u; i++) x = x * 1664525u + 1013904223u;
    sum.Store(id.x * 4u, x);
}
"#;

struct Awake {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Awake {
    fn start(device: &ID3D12Device) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (device, ended) = (device.clone(), stop.clone());
        let thread = std::thread::spawn(move || awake(&device, &ended).expect("keep-awake load"));
        // Let it ramp the clocks before anything is timed.
        std::thread::sleep(Duration::from_millis(200));
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

fn awake(device: &ID3D12Device, stop: &AtomicBool) -> windows::core::Result<()> {
    let code = crate::host::compile(COUNT, s!("main"), s!("cs_5_1"))?;
    // SAFETY: plain object creation; two closed lists sent in turn, never
    // more than two on the way; everything outlives what was sent.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
        let pso: ID3D12PipelineState =
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: bytecode(&code),
                ..Default::default()
            })?;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
            ..Default::default()
        })?;
        let sum = buffer(device, 256, D3D12_HEAP_TYPE_DEFAULT, true);
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)?;
        let mut lists = Vec::new();
        for _ in 0..2 {
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &allocator, &pso)?;
            list.SetComputeRootSignature(&root);
            list.SetComputeRootUnorderedAccessView(0, sum.GetGPUVirtualAddress());
            list.Dispatch(1, 1, 1);
            list.Close()?;
            lists.push(Some(list.cast::<ID3D12CommandList>()?));
        }
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let event = CreateEventW(None, false, false, None)?;
        let mut value = 0u64;
        while !stop.load(Ordering::Relaxed) {
            if value >= 2 && fence.GetCompletedValue() + 2 <= value {
                fence.SetEventOnCompletion(value - 1, event)?;
                WaitForSingleObject(event, 1000);
                continue;
            }
            queue.ExecuteCommandLists(&lists[(value % 2) as usize..][..1]);
            value += 1;
            queue.Signal(&fence, value)?;
        }
        if fence.GetCompletedValue() < value {
            fence.SetEventOnCompletion(value, event)?;
            WaitForSingleObject(event, INFINITE);
        }
        let _ = windows::Win32::Foundation::CloseHandle(event);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Objects.

fn bytecode(code: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE {
        pShaderBytecode: code.as_ptr().cast(),
        BytecodeLength: code.len(),
    }
}

fn buffer(device: &ID3D12Device, size: u64, kind: D3D12_HEAP_TYPE, uav: bool) -> ID3D12Resource {
    let heap = if kind == D3D12_HEAP_TYPE_CUSTOM {
        // As the title's memory (`Shadow`): CPU write-back, in system memory.
        D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        }
    } else {
        D3D12_HEAP_PROPERTIES {
            Type: kind,
            ..Default::default()
        }
    };
    let state = match kind {
        D3D12_HEAP_TYPE_UPLOAD => D3D12_RESOURCE_STATE_GENERIC_READ,
        D3D12_HEAP_TYPE_READBACK => D3D12_RESOURCE_STATE_COPY_DEST,
        _ => D3D12_RESOURCE_STATE_COMMON,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: if uav {
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        } else {
            D3D12_RESOURCE_FLAG_NONE
        },
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: plain buffer creation.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap();
    }
    out.unwrap()
}

#[derive(Clone)]
struct Pipe {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    params: Params,
}

/// Where each root parameter of a compute shader of [`Spec`] is. The hit
/// counter `u0` is always parameter 0.
#[derive(Clone, Copy, Default)]
struct Params {
    consts: Option<(u32, u32)>,
    cbv: Option<u32>,
    srv_table: Option<u32>,
    uav_table: Option<u32>,
    srv: Option<u32>,
    src: Option<u32>,
    records: Option<u32>,
    second: Option<u32>,
    data: Option<u32>,
    heap_table: Option<u32>,
    /// The probes of a chain read `Plan::src`, a new line each dispatch.
    second_big: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Chain {
    #[default]
    None,
    /// The record, a row of the records' table, the data (`record_range`).
    Range,
    /// The same loads, none waiting for another.
    RangeFlat,
    /// The record, two probes of the places table, the view from the heap,
    /// the data (`record_slot`).
    Slot,
    SlotFlat,
    /// What a resolved record would leave of `Range`: the record, the data.
    RangeResolved,
    /// And of `Slot`: the record, the view from the heap, the data.
    SlotResolved,
}

/// One compute shader: V0's single `InterlockedAdd` and what a variant adds.
#[derive(Clone, Copy)]
struct Spec {
    /// Root constants, all read.
    consts: u32,
    /// A root CBV, two one-view tables and a root SRV, as a translated
    /// root signature lays them out, all read.
    views: bool,
    /// Dwords loaded through a root SRV.
    loads: u32,
    /// Each dispatch loads a line no dispatch before it loaded (the address
    /// from the atomic's old value), else the same line every time.
    fresh: bool,
    chain: Chain,
    /// Added by the atomic: distinct values make distinct pipelines.
    salt: u32,
}

const V0: Spec = Spec {
    consts: 0,
    views: false,
    loads: 0,
    fresh: false,
    chain: Chain::None,
    salt: 1,
};

const BODY: &str = r#"
RWByteAddressBuffer hits : register(u0);
#if CONSTS
cbuffer C : register(b0) { uint4 c[CONSTS / 4]; }
#endif
#if VIEWS
cbuffer D : register(b1) { uint4 d; }
ByteAddressBuffer tsrv : register(t1);
RWByteAddressBuffer tuav : register(u1);
ByteAddressBuffer rsrv : register(t2);
#endif
#if LOADS
ByteAddressBuffer src : register(t3);
#endif
#if CHAIN
ByteAddressBuffer records : register(t4);
ByteAddressBuffer second : register(t5);
#if CHAIN <= 2 || CHAIN == 5
ByteAddressBuffer data : register(t6);
#else
ByteAddressBuffer bufs[64] : register(t0, space1);
#endif
#endif
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    uint s = 0;
#if FRESH
    uint prev;
    hits.InterlockedAdd(0, SALT, prev);
#else
    uint prev = 0;
    hits.InterlockedAdd(0, SALT);
#endif
#if CONSTS
    [unroll] for (uint i = 0; i < CONSTS / 4; i++) s += c[i].x + c[i].y * 3 + c[i].z * 5 + c[i].w * 7;
#endif
#if VIEWS
    s += d.x + tsrv.Load(0) + tuav.Load(0) + rsrv.Load(0);
#endif
#if LOADS
    uint base = (prev * STRIDE) & 0x0FFFFF00u;
    [unroll] for (uint j = 0; j < LOADS / 4; j++) {
        uint4 v = src.Load4(base + j * 16);
        s += v.x + v.y + v.z + v.w;
    }
#endif
#if CHAIN == 1
    [unroll] for (uint r = 0; r < 4; r++) {
        uint4 rec = records.Load4(r * 16);
        uint4 row = second.Load4(((rec.z >> 8) & 0xFFu) * 16);
        uint4 v = data.Load4((row.x + rec.y) & 0xFFF0u);
        s += v.x + v.w + row.z;
    }
#elif CHAIN == 2
    [unroll] for (uint r = 0; r < 4; r++) {
        uint4 rec = records.Load4(r * 16);
        uint4 row = second.Load4(r * 16 + 256);
        uint4 v = data.Load4(r * 16 + 512);
        s += rec.y + rec.z + row.x + row.z + v.x + v.w;
    }
#elif CHAIN == 3
    [unroll] for (uint r = 0; r < 4; r++) {
        uint4 rec = records.Load4(r * 16);
#if FRESH
        uint a = ((rec.y + prev + r) * 0x9E3779B1u) & 0x0FFFFFF0u;
        uint b = ((rec.z + prev + r) * 0x85EBCA77u) & 0x0FFFFFF0u;
#else
        uint a = ((rec.y * 0x9E3779B1u) >> 24) * 16;
        uint b = ((rec.z * 0x85EBCA77u) >> 24) * 16;
#endif
        uint4 pa = second.Load4(a);
        uint4 pb = second.Load4(b);
        uint slot = ((pa.x == rec.y ? pa.z : 0u) | (pb.y == rec.z ? pb.z : 0u)) & 63u;
        uint4 v = bufs[slot].Load4(r * 16);
        s += v.x + v.w;
    }
#elif CHAIN == 4
    [unroll] for (uint r = 0; r < 4; r++) {
        uint4 rec = records.Load4(r * 16);
        uint4 pa = second.Load4(r * 32);
        uint4 pb = second.Load4(r * 32 + 16);
        uint4 v = bufs[r].Load4(r * 16);
        s += rec.y + rec.z + pa.z + pb.z + v.x + v.w;
    }
#elif CHAIN == 5
    [unroll] for (uint r = 0; r < 4; r++) {
        uint4 rec = records.Load4(r * 16);
        uint4 v = data.Load4((rec.z + rec.y) & 0xFFF0u);
        s += v.x + v.w + rec.w;
    }
#elif CHAIN == 6
    [unroll] for (uint r = 0; r < 4; r++) {
        uint4 rec = records.Load4(r * 16);
        uint4 v = bufs[rec.w & 63u].Load4(r * 16);
        s += v.x + v.w;
    }
#endif
    if (s == 0xDEADBEEFu) hits.Store(4, s);
}
"#;

impl Spec {
    fn source(&self) -> (String, Params) {
        let mut rs = vec!["UAV(u0)".to_owned()];
        let mut p = Params::default();
        let add = |rs: &mut Vec<String>, t: &str| {
            rs.push(t.to_owned());
            Some(rs.len() as u32 - 1)
        };
        if self.consts > 0 {
            let at = add(
                &mut rs,
                &format!("RootConstants(num32BitConstants={}, b0)", self.consts),
            );
            p.consts = at.map(|a| (a, self.consts));
        }
        if self.views {
            p.cbv = add(&mut rs, "CBV(b1)");
            p.srv_table = add(&mut rs, "DescriptorTable(SRV(t1))");
            p.uav_table = add(&mut rs, "DescriptorTable(UAV(u1))");
            p.srv = add(&mut rs, "SRV(t2)");
        }
        if self.loads > 0 {
            p.src = add(&mut rs, "SRV(t3)");
        }
        if self.chain != Chain::None {
            p.records = add(&mut rs, "SRV(t4)");
            p.second_big = self.fresh;
            p.second = add(&mut rs, "SRV(t5)");
            if matches!(
                self.chain,
                Chain::Range | Chain::RangeFlat | Chain::RangeResolved
            ) {
                p.data = add(&mut rs, "SRV(t6)");
            } else {
                p.heap_table = add(
                    &mut rs,
                    "DescriptorTable(SRV(t0, space=1, numDescriptors=64))",
                );
            }
        }
        let chain = match self.chain {
            Chain::None => 0,
            Chain::Range => 1,
            Chain::RangeFlat => 2,
            Chain::Slot => 3,
            Chain::SlotFlat => 4,
            Chain::RangeResolved => 5,
            Chain::SlotResolved => 6,
        };
        let head = format!(
            "#define RS \"{}\"\n#define CONSTS {}\n#define VIEWS {}\n#define LOADS {}\n#define STRIDE {}u\n#define FRESH {}\n#define CHAIN {}\n#define SALT {}u\n",
            rs.join(", "),
            self.consts,
            u32::from(self.views),
            self.loads,
            (self.loads * 4).max(256),
            u32::from(self.fresh),
            chain,
            self.salt,
        );
        (head + BODY, p)
    }
}

// ---------------------------------------------------------------------------
// The card.

#[derive(Clone, Copy, PartialEq)]
enum Stamps {
    None,
    /// A pair around every dispatch, resolved at once after it (as the game
    /// was stamped before: a resolve of each pair right after its dispatch).
    EachResolved,
    /// The same pairs, resolved in one call at the end of the list.
    EndResolved,
    /// The same pairs taken in runs of 8, 16, 32, 64, then 128 pairs, one
    /// resolve per run at the end of the list (as `rtstamps` now does:
    /// `start` and `close`).
    EndRuns,
}

#[derive(Clone, Copy, PartialEq)]
enum Wait {
    /// `ID3D12GraphicsCommandList7::Barrier`, as `waits::after(stages)`.
    Precise(u8),
    /// `ResourceBarrier` of the UAV kind on no resource.
    Legacy,
}

/// How a compute variant records its dispatches.
struct Plan<'a> {
    pipes: &'a [Pipe],
    /// Root signature again with every pipeline (each pipe has its own).
    roots_each: bool,
    consts_each: bool,
    views_each: bool,
    direct: bool,
    wait: Option<(Wait, u32)>,
    stamps: Stamps,
    /// The memory the loads read.
    src: u64,
}

struct Run {
    whole_ms: Vec<f64>,
    first_warm_ms: f64,
    max_gap_us: f64,
    clocks: String,
}

struct Card {
    device: ID3D12Device,
    name: String,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    lists: Vec<ID3D12GraphicsCommandList7>,
    tail: ID3D12GraphicsCommandList7,
    fence: ID3D12Fence,
    done: std::cell::Cell<u64>,
    event: HANDLE,
    outer: ID3D12QueryHeap,
    inner: ID3D12QueryHeap,
    outer_back: ID3D12Resource,
    inner_back: ID3D12Resource,
    frequency: u64,
    precise: bool,
    mesh_tier: i32,
    clock: Clock,
    dxc: Dxc,
    hits: ID3D12Resource,
    args: ID3D12Resource,
    dispatch_sig: ID3D12CommandSignature,
    heap: ID3D12DescriptorHeap,
    small: ID3D12Resource,
    chain: [ID3D12Resource; 3],
    /// Default heap, upload heap, custom write-back heap.
    big: [ID3D12Resource; 3],
}

impl Card {
    /// The adapter with the most dedicated memory (the 7900 XT on this
    /// machine, never the iGPU); `None` without DXC or a hardware adapter.
    fn new() -> Option<Self> {
        let dxc = match Dxc::load() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("no DXC: {e}");
                return None;
            }
        };
        // SAFETY: plain DXGI and D3D12 object creation.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let mut best: Option<(usize, IDXGIAdapter1, String)> = None;
            let mut i = 0;
            while let Ok(a) = factory.EnumAdapters1(i) {
                i += 1;
                let d = a.GetDesc1().ok()?;
                if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let name = String::from_utf16_lossy(&d.Description)
                    .trim_end_matches('\0')
                    .to_owned();
                eprintln!(
                    "adapter {}: {name}, {} MiB dedicated",
                    i - 1,
                    d.DedicatedVideoMemory >> 20
                );
                if best.as_ref().is_none_or(|b| d.DedicatedVideoMemory > b.0) {
                    best = Some((d.DedicatedVideoMemory, a, name));
                }
            }
            let (_, adapter, name) = best?;
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            let device = device?;
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .ok()?;
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .ok()?;
            let list = || -> Option<ID3D12GraphicsCommandList7> {
                let l: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                    .ok()?;
                l.Close().ok()?;
                l.cast().ok()
            };
            let lists: Vec<_> = (0..LISTS).map(|_| list()).collect::<Option<_>>()?;
            let tail = list()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, None).ok()?;
            let stamps = |count: u32| -> Option<ID3D12QueryHeap> {
                let mut h: Option<ID3D12QueryHeap> = None;
                device
                    .CreateQueryHeap(
                        &D3D12_QUERY_HEAP_DESC {
                            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                            Count: count,
                            NodeMask: 0,
                        },
                        &mut h,
                    )
                    .ok()?;
                h
            };
            let outer = stamps(2 * LISTS as u32)?;
            let inner = stamps(2 * N * LISTS as u32)?;
            let outer_back = buffer(&device, 16 * LISTS as u64, D3D12_HEAP_TYPE_READBACK, false);
            let inner_back = buffer(
                &device,
                16 * u64::from(N) * LISTS as u64,
                D3D12_HEAP_TYPE_READBACK,
                false,
            );
            let frequency = queue.GetTimestampFrequency().ok()?.max(1);
            let mut o12 = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
            let precise = device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS12,
                    (&raw mut o12).cast(),
                    size_of_val(&o12) as u32,
                )
                .is_ok()
                && o12.EnhancedBarriersSupported.as_bool();
            let mut o7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
            let mesh_tier = if device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS7,
                    (&raw mut o7).cast(),
                    size_of_val(&o7) as u32,
                )
                .is_ok()
            {
                o7.MeshShaderTier.0
            } else {
                0
            };

            let hits = buffer(&device, 64 << 10, D3D12_HEAP_TYPE_DEFAULT, true);
            let args = buffer(&device, u64::from(N) * STEP, D3D12_HEAP_TYPE_DEFAULT, false);
            let arg_src = buffer(&device, u64::from(N) * STEP, D3D12_HEAP_TYPE_UPLOAD, false);
            let mut p = std::ptr::null_mut();
            arg_src.Map(0, None, Some(&mut p)).ok()?;
            for i in 0..N as usize {
                let r = p.cast::<u8>().add(i * STEP as usize).cast::<[u32; 3]>();
                r.write_unaligned([1, 1, 1]);
            }
            arg_src.Unmap(0, None);
            let arg = D3D12_INDIRECT_ARGUMENT_DESC {
                Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH,
                ..Default::default()
            };
            let mut dispatch_sig: Option<ID3D12CommandSignature> = None;
            device
                .CreateCommandSignature(
                    &D3D12_COMMAND_SIGNATURE_DESC {
                        ByteStride: STEP as u32,
                        NumArgumentDescs: 1,
                        pArgumentDescs: &arg,
                        NodeMask: 0,
                    },
                    None::<&ID3D12RootSignature>,
                    &mut dispatch_sig,
                )
                .ok()?;
            let small = buffer(&device, 64 << 10, D3D12_HEAP_TYPE_DEFAULT, true);
            let chain = [0; 3].map(|_| buffer(&device, 64 << 10, D3D12_HEAP_TYPE_DEFAULT, false));
            let big = [
                D3D12_HEAP_TYPE_DEFAULT,
                D3D12_HEAP_TYPE_UPLOAD,
                D3D12_HEAP_TYPE_CUSTOM,
            ]
            .map(|k| buffer(&device, BIG, k, false));
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2 + 64,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            let step = device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                as usize;
            let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: heap.GetCPUDescriptorHandleForHeapStart().ptr + i * step,
            };
            let raw_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: 0,
                        NumElements: (64 << 10) / 4,
                        StructureByteStride: 0,
                        Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                    },
                },
            };
            device.CreateShaderResourceView(&chain[2], Some(&raw_srv), at(0));
            device.CreateUnorderedAccessView(
                &small,
                None,
                Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV {
                            FirstElement: 0,
                            NumElements: (64 << 10) / 4,
                            Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                            ..Default::default()
                        },
                    },
                }),
                at(1),
            );
            for i in 0..64 {
                device.CreateShaderResourceView(&chain[2], Some(&raw_srv), at(2 + i));
            }
            let card = Self {
                clock: Clock::find(),
                device,
                name,
                queue,
                allocator,
                lists,
                tail,
                fence,
                done: std::cell::Cell::new(0),
                event,
                outer,
                inner,
                outer_back,
                inner_back,
                frequency,
                precise,
                mesh_tier,
                dxc,
                hits,
                args,
                dispatch_sig: dispatch_sig?,
                heap,
                small,
                chain,
                big,
            };
            // The records into card memory, readable as arguments.
            card.allocator.Reset().ok()?;
            card.tail.Reset(&card.allocator, None).ok()?;
            card.tail
                .CopyBufferRegion(&card.args, 0, &arg_src, 0, u64::from(N) * STEP);
            card.tail.ResourceBarrier(&[crate::host::transition(
                &card.args,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            )]);
            card.tail.Close().ok()?;
            card.queue
                .ExecuteCommandLists(&[Some(card.tail.cast::<ID3D12CommandList>().ok()?)]);
            card.wait();
            Some(card)
        }
    }

    fn wait(&self) {
        self.done.set(self.done.get() + 1);
        // SAFETY: our queue, fence and event.
        unsafe {
            self.queue.Signal(&self.fence, self.done.get()).unwrap();
            self.fence
                .SetEventOnCompletion(self.done.get(), self.event)
                .unwrap();
            WaitForSingleObject(self.event, INFINITE);
        }
    }

    fn compute(&self, spec: Spec, dxbc: bool) -> Pipe {
        let (source, params) = spec.source();
        let code = if dxbc {
            crate::host::compile(&source, s!("main"), s!("cs_5_1")).expect("FXC")
        } else {
            self.dxc
                .compile(&source, "main", "cs_6_0")
                .unwrap_or_else(|e| panic!("DXC: {e}\n{source}"))
        };
        // SAFETY: plain object creation from the compiled container.
        unsafe {
            let root: ID3D12RootSignature = self.device.CreateRootSignature(0, &code).unwrap();
            let pso = self
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: bytecode(&code),
                    ..Default::default()
                })
                .unwrap();
            Pipe { root, pso, params }
        }
    }

    /// Records [`LISTS`] lists with `record` between two stamps each, sends
    /// them back to back, waits once.
    fn run(&self, record: &mut dyn FnMut(&ID3D12GraphicsCommandList7, u32)) -> Run {
        // SAFETY: the card is done with everything recorded from the
        // allocator (`wait`); one list open at a time; live objects.
        unsafe {
            self.allocator.Reset().unwrap();
            for (k, l) in self.lists.iter().enumerate() {
                l.Reset(&self.allocator, None).unwrap();
                l.EndQuery(&self.outer, D3D12_QUERY_TYPE_TIMESTAMP, 2 * k as u32);
                record(l, k as u32);
                l.EndQuery(&self.outer, D3D12_QUERY_TYPE_TIMESTAMP, 2 * k as u32 + 1);
                l.Close().unwrap();
            }
            self.tail.Reset(&self.allocator, None).unwrap();
            self.tail.ResolveQueryData(
                &self.outer,
                D3D12_QUERY_TYPE_TIMESTAMP,
                0,
                2 * LISTS as u32,
                &self.outer_back,
                0,
            );
            self.tail.Close().unwrap();
        }
        let before = self.clock.levels();
        let stop = AtomicBool::new(false);
        let clock = &self.clock;
        let samples = std::thread::scope(|scope| {
            let sampler = scope.spawn(|| {
                let mut v = Vec::new();
                while !stop.load(Ordering::Relaxed) {
                    if let Some(m) = clock.mhz() {
                        v.push(m);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                v
            });
            // SAFETY: closed lists of ours.
            unsafe {
                for l in self.lists.iter().chain([&self.tail]) {
                    self.queue
                        .ExecuteCommandLists(&[Some(l.cast::<ID3D12CommandList>().unwrap())]);
                }
            }
            self.wait();
            stop.store(true, Ordering::Relaxed);
            sampler.join().unwrap()
        });
        let after = self.clock.levels();
        let ticks = self.read(&self.outer_back, 0, 2 * LISTS);
        let ms = |t: u64| t as f64 * 1e3 / self.frequency as f64;
        let whole: Vec<f64> = (0..LISTS)
            .map(|k| ms(ticks[2 * k + 1].saturating_sub(ticks[2 * k])))
            .collect();
        let max_gap_us = (WARM..LISTS - 1)
            .map(|k| ms(ticks[2 * k + 2].saturating_sub(ticks[2 * k + 1])) * 1e3)
            .fold(0.0, f64::max);
        let during = if samples.is_empty() {
            "during: unreadable".to_owned()
        } else {
            let mut s = samples.clone();
            s.sort_unstable();
            format!(
                "during {}/{}/{} MHz (min/median/max of {})",
                s[0],
                s[s.len() / 2],
                s[s.len() - 1],
                s.len()
            )
        };
        Run {
            whole_ms: whole[WARM..].to_vec(),
            first_warm_ms: whole[0],
            max_gap_us,
            clocks: format!("before [{before}], {during}, after [{after}]"),
        }
    }

    fn read(&self, back: &ID3D12Resource, first: usize, count: usize) -> Vec<u64> {
        let mut p = std::ptr::null_mut();
        let range = D3D12_RANGE {
            Begin: first * 8,
            End: (first + count) * 8,
        };
        // SAFETY: a read-back buffer the finished lists resolved into.
        unsafe {
            back.Map(0, Some(&range), Some(&mut p)).unwrap();
            let v = std::slice::from_raw_parts(p.cast::<u64>().add(first), count).to_vec();
            back.Unmap(0, None);
            v
        }
    }

    /// The per-dispatch intervals of the last list of a stamped variant, in
    /// microseconds: end stamp less start stamp of each dispatch.
    fn intervals(&self, n: u32) -> String {
        let base = (LISTS - 1) * 2 * n as usize;
        let t = self.read(&self.inner_back, base, 2 * n as usize);
        let us = |d: u64| d as f64 * 1e6 / self.frequency as f64;
        let mut v: Vec<f64> = (0..n as usize)
            .map(|i| us(t[2 * i + 1].saturating_sub(t[2 * i])))
            .collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let start_to_start = us(t[2 * (n as usize - 1)].saturating_sub(t[0])) / f64::from(n - 1);
        v.sort_by(f64::total_cmp);
        let q = |f: f64| v[((v.len() - 1) as f64 * f) as usize];
        format!(
            "intervals (last list): min {:.2} median {:.2} mean {:.2} p90 {:.2} max {:.2} us; start to start {:.2} us",
            v[0],
            q(0.5),
            mean,
            q(0.9),
            v[v.len() - 1],
            start_to_start
        )
    }

    fn bind(&self, l: &ID3D12GraphicsCommandList7, p: &Params, plan: &Plan, i: u32, views: bool) {
        // SAFETY: an open list; live buffers and heap.
        unsafe {
            if let Some((at, n)) = p.consts {
                let values: [u32; 64] = std::array::from_fn(|j| i.wrapping_add(j as u32));
                l.SetComputeRoot32BitConstants(at, n, values.as_ptr().cast(), 0);
            }
            if !views {
                return;
            }
            let table = |k: usize| D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: self.heap.GetGPUDescriptorHandleForHeapStart().ptr
                    + (k as u64)
                        * u64::from(self.device.GetDescriptorHandleIncrementSize(
                            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        )),
            };
            let small = self.small.GetGPUVirtualAddress();
            l.SetComputeRootUnorderedAccessView(0, self.hits.GetGPUVirtualAddress());
            if let Some(at) = p.cbv {
                l.SetComputeRootConstantBufferView(at, small);
            }
            if let Some(at) = p.srv_table {
                l.SetComputeRootDescriptorTable(at, table(0));
            }
            if let Some(at) = p.uav_table {
                l.SetComputeRootDescriptorTable(at, table(1));
            }
            if let Some(at) = p.srv {
                l.SetComputeRootShaderResourceView(at, small);
            }
            if let Some(at) = p.src {
                l.SetComputeRootShaderResourceView(at, plan.src);
            }
            if let Some(at) = p.records {
                l.SetComputeRootShaderResourceView(at, self.chain[0].GetGPUVirtualAddress());
            }
            if let Some(at) = p.second {
                let second = if p.second_big {
                    plan.src
                } else {
                    self.chain[1].GetGPUVirtualAddress()
                };
                l.SetComputeRootShaderResourceView(at, second);
            }
            if let Some(at) = p.data {
                l.SetComputeRootShaderResourceView(at, self.chain[2].GetGPUVirtualAddress());
            }
            if let Some(at) = p.heap_table {
                l.SetComputeRootDescriptorTable(at, table(2));
            }
        }
    }

    fn record(&self, l: &ID3D12GraphicsCommandList7, k: u32, plan: &Plan) {
        let base = k * 2 * N;
        let first = &plan.pipes[0];
        // SAFETY: an open list; live objects; query indices inside the heap.
        unsafe {
            l.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            l.SetComputeRootSignature(&first.root);
            l.SetPipelineState(&first.pso);
            self.bind(l, &first.params, plan, 0, true);
            for i in 0..N {
                if plan.stamps != Stamps::None {
                    l.EndQuery(&self.inner, D3D12_QUERY_TYPE_TIMESTAMP, base + 2 * i);
                }
                let pipe = &plan.pipes[i as usize % plan.pipes.len()];
                if plan.pipes.len() > 1 {
                    if plan.roots_each {
                        l.SetComputeRootSignature(&pipe.root);
                    }
                    l.SetPipelineState(&pipe.pso);
                }
                if plan.roots_each || plan.consts_each || plan.views_each {
                    self.bind(l, &pipe.params, plan, i, plan.roots_each || plan.views_each);
                }
                if plan.direct {
                    l.Dispatch(1, 1, 1);
                } else {
                    l.ExecuteIndirect(
                        &self.dispatch_sig,
                        1,
                        &self.args,
                        u64::from(i) * STEP,
                        None,
                        0,
                    );
                }
                if plan.stamps != Stamps::None {
                    l.EndQuery(&self.inner, D3D12_QUERY_TYPE_TIMESTAMP, base + 2 * i + 1);
                }
                if plan.stamps == Stamps::EachResolved {
                    l.ResolveQueryData(
                        &self.inner,
                        D3D12_QUERY_TYPE_TIMESTAMP,
                        base + 2 * i,
                        2,
                        &self.inner_back,
                        u64::from(base + 2 * i) * 8,
                    );
                }
                if let Some((kind, every)) = plan.wait
                    && i % every == every - 1
                    && i + 1 < N
                {
                    match kind {
                        Wait::Precise(stages) => {
                            let b = crate::waits::after(stages);
                            l.Barrier(&[D3D12_BARRIER_GROUP {
                                Type: D3D12_BARRIER_TYPE_GLOBAL,
                                NumBarriers: 1,
                                Anonymous: D3D12_BARRIER_GROUP_0 {
                                    pGlobalBarriers: &b,
                                },
                            }]);
                        }
                        Wait::Legacy => l.ResourceBarrier(&[super::uav_barrier()]),
                    }
                }
            }
            match plan.stamps {
                Stamps::EndResolved => l.ResolveQueryData(
                    &self.inner,
                    D3D12_QUERY_TYPE_TIMESTAMP,
                    base,
                    2 * N,
                    &self.inner_back,
                    u64::from(base) * 8,
                ),
                Stamps::EndRuns => {
                    let (mut first, mut runs) = (0u32, 0u32);
                    while first < N {
                        let pairs = (8u32 << runs.min(4)).min(128).min(N - first);
                        let at = base + 2 * first;
                        l.ResolveQueryData(
                            &self.inner,
                            D3D12_QUERY_TYPE_TIMESTAMP,
                            at,
                            2 * pairs,
                            &self.inner_back,
                            u64::from(at) * 8,
                        );
                        first += pairs;
                        runs += 1;
                    }
                }
                Stamps::None | Stamps::EachResolved => {}
            }
        }
    }
}

/// One variant: run, print its line (and its stamps' intervals).
fn measure(card: &Card, name: &str, p: &Plan, stamped: bool) {
    let run = card.run(&mut |l, k| card.record(l, k, p));
    let extra = stamped.then(|| card.intervals(N));
    line(name, N, &run, extra);
}

fn plain(pipes: &[Pipe], src: u64) -> Plan<'_> {
    Plan {
        pipes,
        roots_each: false,
        consts_each: false,
        views_each: false,
        direct: false,
        wait: None,
        stamps: Stamps::None,
        src,
    }
}

/// S2 both ways: one resolve at the list's end, and resolves in runs.
fn s2_rows(card: &Card, v0: &Pipe, src: u64) {
    let one = std::slice::from_ref(v0);
    for (stamps, name) in [
        (
            Stamps::EndResolved,
            "S2 V0 + stamp pair per dispatch, all resolved in one call at list end",
        ),
        (
            Stamps::EndRuns,
            "S2r V0 + stamp pair per dispatch, resolved at list end in runs of 8/16/32/64/128... pairs (rtstamps now)",
        ),
    ] {
        measure(
            card,
            name,
            &Plan {
                stamps,
                ..plain(one, src)
            },
            true,
        );
    }
}

/// V2: a barrier alone after every dispatch and after every third, in the
/// kinds the host records (`waits::after` of compute, of draws, of both)
/// and the legacy UAV barrier.
fn wait_rows(card: &Card, v0: &Pipe, src: u64) {
    use crate::waits::{COMPUTE, DRAWS, SHADERS};
    let one = std::slice::from_ref(v0);
    for (kind, kname) in [
        (
            Wait::Precise(COMPUTE),
            "precise global barrier (waits::after(COMPUTE))",
        ),
        (
            Wait::Precise(DRAWS),
            "precise global barrier (waits::after(DRAWS))",
        ),
        (
            Wait::Precise(SHADERS),
            "precise global barrier (waits::after(SHADERS))",
        ),
        (Wait::Legacy, "legacy UAV barrier"),
    ] {
        if kind != Wait::Legacy && !card.precise {
            println!("V2 {kname}: enhanced barriers not supported, skipped");
            continue;
        }
        for every in [1u32, 3] {
            let after = if every == 1 {
                "dispatch".to_owned()
            } else {
                format!("{every}rd dispatch")
            };
            measure(
                card,
                &format!("V2 {kname} after every {after}"),
                &Plan {
                    wait: Some((kind, every)),
                    ..plain(one, src)
                },
                false,
            );
        }
    }
}

/// One line for a variant.
fn line(name: &str, n: u32, run: &Run, extra: Option<String>) {
    let mut w = run.whole_ms.clone();
    w.sort_by(f64::total_cmp);
    let median = (w[w.len() / 2 - 1] + w[w.len() / 2]) / 2.0;
    let per = |ms: f64| ms * 1e3 / f64::from(n);
    println!(
        "{name}: {:.3} us/dispatch best, {:.3} median | whole {:.3} ms best, {:.3} median (all {}) | first warm-up {:.3} ms | max gap between timed lists {:.1} us | clock {}",
        per(w[0]),
        per(median),
        w[0],
        median,
        w.iter()
            .map(|m| format!("{m:.3}"))
            .collect::<Vec<_>>()
            .join(" "),
        run.first_warm_ms,
        run.max_gap_us,
        run.clocks
    );
    if let Some(e) = extra {
        println!("    {e}");
    }
    assert!(
        w.iter().all(|m| m.is_finite() && *m > 0.0),
        "the card gave no time for {name}"
    );
}

fn header(card: &Card, what: &str) {
    println!(
        "== {what} on {} ({} lists of {N}: {WARM} warm-up, {TIMED} timed, back to back); RADV_PERFTEST={:?}; RADV_LAZY_L2_WRITEBACK={:?}; precise barriers {}; mesh tier {}; DXC from {}; clock files: card {} sclk {} freq {}",
        card.name,
        LISTS,
        std::env::var("RADV_PERFTEST").unwrap_or_default(),
        std::env::var("RADV_LAZY_L2_WRITEBACK").unwrap_or_default(),
        card.precise,
        card.mesh_tier,
        card.dxc.dir,
        card.clock.card,
        card.clock.sclk.is_some(),
        card.clock.freq.is_some(),
    );
}

#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_compute() {
    let Some(mut card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "compute floor");
    let v0 = card.compute(V0, false);
    let v0_dxbc = card.compute(V0, true);
    let salted: Vec<Pipe> = (1..=8)
        .map(|salt| card.compute(Spec { salt, ..V0 }, false))
        .collect();
    let constants = [8u32, 16, 24, 40].map(|consts| {
        (
            consts,
            card.compute(
                Spec {
                    consts,
                    views: true,
                    ..V0
                },
                false,
            ),
        )
    });
    // Constants alone (no views): where RADV stops passing them in registers.
    let bare_constants = [4u32, 8, 16, 24, 28, 32, 40, 60]
        .map(|consts| (consts, card.compute(Spec { consts, ..V0 }, false)));
    let views_only = card.compute(Spec { views: true, ..V0 }, false);
    let loads: Vec<(u32, bool, Pipe)> = [16u32, 64]
        .iter()
        .flat_map(|&n| [false, true].map(|fresh| (n, fresh)))
        .map(|(n, fresh)| {
            (
                n,
                fresh,
                card.compute(
                    Spec {
                        loads: n,
                        fresh,
                        ..V0
                    },
                    false,
                ),
            )
        })
        .collect();
    let chains = [
        ("range chain (record, table row, data) x4", Chain::Range),
        ("range loads independent x4", Chain::RangeFlat),
        ("slot chain (record, 2 probes, view, data) x4", Chain::Slot),
        ("slot loads independent x4", Chain::SlotFlat),
    ]
    .map(|(name, chain)| (name, card.compute(Spec { chain, ..V0 }, false)));
    let mix: Vec<Pipe> = (1..=8)
        .map(|salt| {
            card.compute(
                Spec {
                    consts: 40,
                    views: true,
                    loads: 16,
                    fresh: true,
                    chain: Chain::Range,
                    salt,
                },
                false,
            )
        })
        .collect();
    let big = [0, 1, 2].map(|i| {
        // SAFETY: a live buffer.
        unsafe { card.big[i].GetGPUVirtualAddress() }
    });
    let memory = [
        "default heap (card)",
        "upload heap",
        "custom write-back L0 (as Shadow)",
    ];

    let plan = |pipes| plain(pipes, big[0]);

    for awake in [false, true] {
        let _awake = awake.then(|| Awake::start(&card.device));
        let mode = if awake {
            "warm-up + keep-awake load beside"
        } else {
            "warm-up only"
        };
        println!("-- clocks held by: {mode}");
        let precise = card.precise;
        let variant = |card: &mut Card, name: &str, p: Plan, stamped: bool| {
            measure(card, name, &p, stamped);
        };
        variant(
            &mut card,
            "V0 floor: indirect, one pipeline, state once (DXIL)",
            plan(std::slice::from_ref(&v0)),
            false,
        );
        variant(
            &mut card,
            "V0 same through FXC (DXBC, as batch_costs)",
            plan(std::slice::from_ref(&v0_dxbc)),
            false,
        );
        variant(
            &mut card,
            "S1 V0 + stamp pair per dispatch, resolved after each (game until now)",
            Plan {
                stamps: Stamps::EachResolved,
                ..plan(std::slice::from_ref(&v0))
            },
            true,
        );
        s2_rows(&card, &v0, big[0]);
        variant(
            &mut card,
            "V1 direct Dispatch(1,1,1)",
            Plan {
                direct: true,
                ..plan(std::slice::from_ref(&v0))
            },
            false,
        );
        wait_rows(&card, &v0, big[0]);
        variant(
            &mut card,
            "V3 another pipeline every dispatch (8 PSOs, one root signature layout, root signature not set again)",
            plan(&salted),
            false,
        );
        variant(
            &mut card,
            "V3b another pipeline and its root signature (and root UAV) every dispatch",
            Plan {
                roots_each: true,
                ..plan(&salted)
            },
            false,
        );
        for (consts, pipe) in &constants {
            let push = consts + 2 + 1 + 1 + 2 + 2;
            let p = std::slice::from_ref(pipe);
            let what = format!(
                "V4 {consts} root constants + CBV, 2 one-view tables, root SRV, root UAV (root signature {push} dwords), all read"
            );
            variant(&mut card, &format!("{what}; set once"), plan(p), false);
            variant(
                &mut card,
                &format!("{what}; constants set every dispatch"),
                Plan {
                    consts_each: true,
                    ..plan(p)
                },
                false,
            );
            variant(
                &mut card,
                &format!("{what}; constants and views set every dispatch"),
                Plan {
                    consts_each: true,
                    views_each: true,
                    ..plan(p)
                },
                false,
            );
        }
        for (n, fresh, pipe) in &loads {
            for (m, name) in memory.iter().enumerate() {
                variant(
                    &mut card,
                    &format!(
                        "V5 {n} dwords loaded from {name}, {}",
                        if *fresh {
                            "a new 256-byte line every dispatch (address from the atomic's old value)"
                        } else {
                            "the same line every dispatch"
                        }
                    ),
                    Plan {
                        src: big[m],
                        ..plan(std::slice::from_ref(pipe))
                    },
                    false,
                );
            }
        }
        for (name, pipe) in &chains {
            variant(
                &mut card,
                &format!("V6 {name}, card memory, same lines every dispatch"),
                plan(std::slice::from_ref(pipe)),
                false,
            );
        }
        // Without a wait the dispatches overlap and hide what one of them
        // waits for; behind a barrier after every dispatch, each one's own
        // latency is in the total. Compare with V2 at every dispatch.
        let behind = Some((
            if precise {
                Wait::Precise(crate::waits::COMPUTE)
            } else {
                Wait::Legacy
            },
            1,
        ));
        let after = "+ barrier after every dispatch (against V2 at every dispatch)";
        variant(
            &mut card,
            &format!("B V3 8 PSOs cycled {after}"),
            Plan {
                wait: behind,
                ..plan(&salted)
            },
            false,
        );
        variant(
            &mut card,
            &format!("B V1 direct Dispatch(1,1,1) {after}"),
            Plan {
                direct: true,
                wait: behind,
                ..plan(std::slice::from_ref(&v0))
            },
            false,
        );
        for (consts, pipe) in &constants {
            for (consts_each, views_each, how) in [
                (false, false, "set once"),
                (true, false, "constants set every dispatch"),
                (true, true, "constants and views set every dispatch"),
            ] {
                variant(
                    &mut card,
                    &format!("B V4 {consts} constants + views, all read, {how} {after}"),
                    Plan {
                        consts_each,
                        views_each,
                        wait: behind,
                        ..plan(std::slice::from_ref(pipe))
                    },
                    false,
                );
            }
        }
        for (consts, pipe) in &bare_constants {
            for (consts_each, how) in [(false, "set once"), (true, "set every dispatch")] {
                variant(
                    &mut card,
                    &format!(
                        "B V4c {consts} constants alone (root signature {} dwords), all read, {how} {after}",
                        consts + 2
                    ),
                    Plan {
                        consts_each,
                        wait: behind,
                        ..plan(std::slice::from_ref(pipe))
                    },
                    false,
                );
            }
        }
        for (each, how) in [(false, "set once"), (true, "set every dispatch")] {
            variant(
                &mut card,
                &format!(
                    "B V4v views alone (CBV, 2 one-view tables, root SRV, root UAV; no constants), all read, {how} {after}"
                ),
                Plan {
                    views_each: each,
                    wait: behind,
                    ..plan(std::slice::from_ref(&views_only))
                },
                false,
            );
        }
        for (n, fresh, pipe) in &loads {
            for (m, name) in memory.iter().enumerate() {
                variant(
                    &mut card,
                    &format!(
                        "B V5 {n} dwords from {name}, {} {after}",
                        if *fresh { "new line each" } else { "same line" }
                    ),
                    Plan {
                        src: big[m],
                        wait: behind,
                        ..plan(std::slice::from_ref(pipe))
                    },
                    false,
                );
            }
        }
        for (name, pipe) in &chains {
            variant(
                &mut card,
                &format!("B V6 {name} {after}"),
                Plan {
                    wait: behind,
                    ..plan(std::slice::from_ref(pipe))
                },
                false,
            );
        }
        variant(
            &mut card,
            "V7 mix: indirect, precise barrier every 3rd, 8 PSOs cycled, 40 constants + views set every dispatch, 16 dwords fresh from write-back memory, range chain x4",
            Plan {
                consts_each: true,
                views_each: true,
                wait: Some((
                    if precise {
                        Wait::Precise(crate::waits::COMPUTE)
                    } else {
                        Wait::Legacy
                    },
                    3,
                )),
                src: big[2],
                ..plan(&mix)
            },
            false,
        );
        variant(
            &mut card,
            "V0 again (drift check)",
            plan(std::slice::from_ref(&v0)),
            false,
        );
    }
}

// ---------------------------------------------------------------------------
// Step 4: small mesh draws.

const MESH: &str = r#"
#ifndef RS
#define RS "RootFlags(0)"
#endif
struct V { float4 p : SV_Position; };
#ifdef LOADS
cbuffer L : register(b0) { uint at; }
ByteAddressBuffer src : register(t3);
#endif
[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(1, 1, 1)]
void ms(uint3 g : SV_GroupID, out vertices V v[3], out indices uint3 t[1]) {
    // Empty by a value known only at run time (the only group is 0): the
    // validator refuses a mesh shader that never writes its position.
    bool emit = g.x == (EMPTY ? 1u : 0u);
#ifdef LOADS
    // LOADS dwords from the line the draw's root constant names.
    uint s = 0;
    uint base = (at * STRIDE) & 0x0FFFFF00u;
    [unroll] for (uint j = 0; j < LOADS / 4; j++) {
        uint4 q = src.Load4(base + j * 16);
        s += q.x + q.y + q.z + q.w;
    }
    emit = emit && s != 0xDEADBEEFu;
#endif
    SetMeshOutputCounts(emit ? 3 : 0, emit ? 1 : 0);
    if (emit) {
        v[0].p = float4(-0.1, -0.1, 0.5, 1);
        v[1].p = float4(0.1, -0.1, 0.5, 1);
        v[2].p = float4(0.0, 0.1, 0.5, 1);
        t[0] = uint3(0, 1, 2);
    }
}
[RootSignature(RS)]
float4 ps() : SV_Target { return float4(1, 0.5, 0.25, 1); }
"#;

#[repr(C, align(8))]
struct Sub<T> {
    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE,
    value: T,
}

#[repr(C)]
struct MeshStream {
    root: Sub<*mut c_void>,
    ms: Sub<D3D12_SHADER_BYTECODE>,
    ps: Sub<D3D12_SHADER_BYTECODE>,
    blend: Sub<D3D12_BLEND_DESC>,
    raster: Sub<D3D12_RASTERIZER_DESC>,
    depth: Sub<D3D12_DEPTH_STENCIL_DESC>,
    targets: Sub<D3D12_RT_FORMAT_ARRAY>,
    mask: Sub<u32>,
    samples: Sub<DXGI_SAMPLE_DESC>,
}

const SIDE: u32 = 64;

/// The stamping and barrier rows alone (S2 both ways, V2 in every kind the
/// host records), with V0 for reference, keep-awake load beside.
#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_followup() {
    let Some(card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "compute floor, follow-up rows");
    let v0 = card.compute(V0, false);
    // SAFETY: a live buffer.
    let src = unsafe { card.big[0].GetGPUVirtualAddress() };
    let _awake = Awake::start(&card.device);
    println!("-- clocks held by: warm-up + keep-awake load beside");
    let one = std::slice::from_ref(&v0);
    measure(
        &card,
        "V0 floor: indirect, one pipeline, state once (DXIL)",
        &plain(one, src),
        false,
    );
    s2_rows(&card, &v0, src);
    wait_rows(&card, &v0, src);
    measure(&card, "V0 again (drift check)", &plain(one, src), false);
}

/// Whether a compute queue runs beside the direct queue on this card: the
/// same chain of dispatches, each behind a barrier, sent to the direct queue
/// alone, to a compute queue alone, and to both at once. Wall time of the
/// CPU from the first list sent to the last fence. Together about as long
/// as the longer one: the queues overlap. As long as both in a row: the
/// card takes them in turn, and a host compute queue for the title's
/// compute queues can give nothing.
#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_queues() {
    let Some(card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "two queues");
    let v0 = card.compute(V0, false);
    let probes = card.compute(
        Spec {
            chain: Chain::Slot,
            fresh: true,
            ..V0
        },
        false,
    );
    // SAFETY: a live buffer.
    let src = unsafe { card.big[0].GetGPUVirtualAddress() };
    let behind = Some((
        if card.precise {
            Wait::Precise(crate::waits::COMPUTE)
        } else {
            Wait::Legacy
        },
        1,
    ));
    // SAFETY: plain object creation; lists are recorded one at a time and
    // sent only closed; the card is done with all of them before an
    // allocator is reset.
    unsafe {
        let queue: ID3D12CommandQueue = card
            .device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                ..Default::default()
            })
            .unwrap();
        let allocator: ID3D12CommandAllocator = card
            .device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)
            .unwrap();
        let lists: Vec<ID3D12GraphicsCommandList7> = (0..LISTS)
            .map(|_| {
                let l: ID3D12GraphicsCommandList7 = card
                    .device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &allocator, None)
                    .unwrap();
                l.Close().unwrap();
                l
            })
            .collect();
        let fence: ID3D12Fence = card.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        let mut sent = 0u64;
        for (name, pipe) in [
            ("a dispatch and a barrier", &v0),
            ("four slot chains with probes at new lines, and a barrier", &probes),
        ] {
            let plan = Plan {
                wait: behind,
                ..plain(std::slice::from_ref(pipe), src)
            };
            card.allocator.Reset().unwrap();
            allocator.Reset().unwrap();
            for (k, (a, b)) in card.lists.iter().zip(&lists).enumerate() {
                a.Reset(&card.allocator, None).unwrap();
                card.record(a, k as u32, &plan);
                a.Close().unwrap();
                b.Reset(&allocator, None).unwrap();
                card.record(b, k as u32, &plan);
                b.Close().unwrap();
            }
            let mut go = |direct: u32, compute: bool| {
                let started = std::time::Instant::now();
                for _ in 0..direct {
                    for l in &card.lists {
                        card.queue
                            .ExecuteCommandLists(&[Some(l.cast::<ID3D12CommandList>().unwrap())]);
                    }
                }
                if compute {
                    for l in &lists {
                        queue.ExecuteCommandLists(&[Some(l.cast::<ID3D12CommandList>().unwrap())]);
                    }
                    sent += 1;
                    queue.Signal(&fence, sent).unwrap();
                }
                if direct != 0 {
                    card.wait();
                }
                if compute {
                    fence.SetEventOnCompletion(sent, event).unwrap();
                    WaitForSingleObject(event, INFINITE);
                }
                started.elapsed().as_secs_f64() * 1e3
            };
            // Clocks up first; then the best of eight of each, in turn.
            for _ in 0..8 {
                go(1, true);
            }
            let mut best = [f64::MAX; 4];
            for _ in 0..8 {
                for (i, (direct, compute)) in
                    [(1, false), (0, true), (1, true), (2, false)].into_iter().enumerate()
                {
                    best[i] = best[i].min(go(direct, compute));
                }
            }
            println!(
                "Q {LISTS} lists of {N} of [{name}], ms: direct queue alone {:.2}, compute queue alone {:.2}, one on each at once {:.2}, both on the direct queue {:.2}",
                best[0], best[1], best[2], best[3]
            );
        }
        let _ = windows::Win32::Foundation::CloseHandle(event);
    }
}

/// What resolved records could save a dispatch that waits: the chains of
/// today beside the ones a resolved record would leave, each four times
/// behind a barrier after every dispatch.
#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_records() {
    let Some(card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "compute floor, record chains");
    let v0 = card.compute(V0, false);
    let chains = [
        ("range chain (record, table row, data) x4", Chain::Range, false),
        ("range resolved (record, data) x4", Chain::RangeResolved, false),
        ("range loads independent x4", Chain::RangeFlat, false),
        ("slot chain (record, 2 probes, view, data) x4", Chain::Slot, false),
        (
            "slot chain, the probes at new lines of 256 MB x4",
            Chain::Slot,
            true,
        ),
        ("slot resolved (record, view, data) x4", Chain::SlotResolved, false),
        (
            "slot resolved, the counter read as for new lines x4",
            Chain::SlotResolved,
            true,
        ),
        ("slot loads independent x4", Chain::SlotFlat, false),
    ]
    .map(|(name, chain, fresh)| {
        (
            name,
            card.compute(
                Spec {
                    chain,
                    fresh,
                    ..V0
                },
                false,
            ),
        )
    });
    // SAFETY: a live buffer.
    let src = unsafe { card.big[0].GetGPUVirtualAddress() };
    let _awake = Awake::start(&card.device);
    println!("-- clocks held by: warm-up + keep-awake load beside");
    let behind = Some((
        if card.precise {
            Wait::Precise(crate::waits::COMPUTE)
        } else {
            Wait::Legacy
        },
        1,
    ));
    for pass in 0..2 {
        measure(
            &card,
            &format!("pass {pass}: V0 + barrier after every dispatch"),
            &Plan {
                wait: behind,
                ..plain(std::slice::from_ref(&v0), src)
            },
            false,
        );
        for (name, pipe) in &chains {
            measure(
                &card,
                &format!("pass {pass}: {name} + barrier after every dispatch"),
                &Plan {
                    wait: behind,
                    ..plain(std::slice::from_ref(pipe), src)
                },
                false,
            );
        }
    }
}

/// What a dispatch pays for a kilobyte it loads, by where the buffer lies:
/// card memory or the write-back heap the CPU shares (as title memory in
/// RAM read in place), the same kilobyte every time or one no dispatch
/// loaded before, back to back and behind a barrier after every dispatch.
/// The rows of `floor_compute` load 64 and 256 bytes. Keep-awake load only.
#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_buffer_reads() {
    let Some(card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "compute floor, loads of a kilobyte");
    let v0 = card.compute(V0, false);
    let pipes = [false, true].map(|fresh| {
        (
            fresh,
            card.compute(
                Spec {
                    loads: 256,
                    fresh,
                    ..V0
                },
                false,
            ),
        )
    });
    let _awake = Awake::start(&card.device);
    println!("-- clocks held by: warm-up + keep-awake load beside");
    let behind = Some((
        if card.precise {
            Wait::Precise(crate::waits::COMPUTE)
        } else {
            Wait::Legacy
        },
        1,
    ));
    for (wait, how) in [(None, "back to back"), (behind, "barrier after every dispatch")] {
        // SAFETY: a live buffer.
        let card_memory = unsafe { card.big[0].GetGPUVirtualAddress() };
        measure(
            &card,
            &format!("K V0, {how}"),
            &Plan {
                wait,
                ..plain(std::slice::from_ref(&v0), card_memory)
            },
            false,
        );
        for (fresh, pipe) in &pipes {
            for (m, memory) in [(0, "card memory"), (2, "shared write-back memory")] {
                measure(
                    &card,
                    &format!(
                        "K 256 dwords from {memory}, {}, {how}",
                        if *fresh { "a new kilobyte each" } else { "the same kilobyte" }
                    ),
                    &Plan {
                        wait,
                        // SAFETY: a live buffer.
                        src: unsafe { card.big[m].GetGPUVirtualAddress() },
                        ..plain(std::slice::from_ref(pipe), card_memory)
                    },
                    false,
                );
            }
        }
    }
}

#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_mesh() {
    let Some(card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "mesh floor");
    if card.mesh_tier == 0 {
        println!("mesh shaders not supported: nothing measured");
        return;
    }
    let ps = card
        .dxc
        .compile(&format!("#define EMPTY 0\n{MESH}"), "ps", "ps_6_0")
        .expect("pixel shader");
    let pipeline = |empty: bool, head: &str| {
        let source = format!("{head}#define EMPTY {}\n{MESH}", u32::from(empty));
        let ms = card
            .dxc
            .compile(&source, "ms", "ms_6_5")
            .expect("mesh shader");
        // SAFETY: plain object creation; the stream points at live code and
        // a root signature that outlives the call.
        unsafe {
            let root: ID3D12RootSignature = card.device.CreateRootSignature(0, &ms).unwrap();
            let mut blend = D3D12_BLEND_DESC::default();
            blend.RenderTarget[0].RenderTargetWriteMask = 0xf;
            let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
            formats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
            let mut stream = MeshStream {
                root: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
                    value: root.as_raw(),
                },
                ms: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
                    value: bytecode(&ms),
                },
                ps: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
                    value: bytecode(&ps),
                },
                blend: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND,
                    value: blend,
                },
                raster: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
                    value: D3D12_RASTERIZER_DESC {
                        FillMode: D3D12_FILL_MODE_SOLID,
                        CullMode: D3D12_CULL_MODE_NONE,
                        DepthClipEnable: true.into(),
                        ..Default::default()
                    },
                },
                depth: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
                    value: D3D12_DEPTH_STENCIL_DESC::default(),
                },
                targets: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
                    value: D3D12_RT_FORMAT_ARRAY {
                        RTFormats: formats,
                        NumRenderTargets: 1,
                    },
                },
                mask: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK,
                    value: u32::MAX,
                },
                samples: Sub {
                    kind: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC,
                    value: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                },
            };
            let device2: ID3D12Device2 = card.device.cast().unwrap();
            let pso: ID3D12PipelineState = device2
                .CreatePipelineState(&D3D12_PIPELINE_STATE_STREAM_DESC {
                    SizeInBytes: size_of::<MeshStream>(),
                    pPipelineStateSubobjectStream: (&raw mut stream).cast(),
                })
                .unwrap();
            (root, pso)
        }
    };
    let pipelines = [false, true].map(|empty| pipeline(empty, ""));
    // With a root constant and a root view: a draw that loads 0, 16 or 256
    // dwords from the line its constant names.
    let loading = [0u32, 16, 256].map(|loads| {
        (
            loads,
            pipeline(
                false,
                &format!(
                    "#define RS \"RootConstants(num32BitConstants=1, b0), SRV(t3)\"\n#define LOADS {loads}\n#define STRIDE {}u\n",
                    (loads * 4).max(256)
                ),
            ),
        )
    });
    // With five root constants a draw: what a title draw's binding changes
    // most often, set by a call before each execution (today) or carried in
    // each record of an execution with a state template.
    let (const_root, const_pso) = pipeline(
        false,
        "#define RS \"RootConstants(num32BitConstants=5, b0)\"\n",
    );
    let template_args = [
        D3D12_INDIRECT_ARGUMENT_DESC {
            Type: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT,
            Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 {
                Constant: D3D12_INDIRECT_ARGUMENT_DESC_0_1 {
                    RootParameterIndex: 0,
                    DestOffsetIn32BitValues: 0,
                    Num32BitValuesToSet: 5,
                },
            },
        },
        D3D12_INDIRECT_ARGUMENT_DESC {
            Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
            ..Default::default()
        },
    ];
    let mut template: Option<ID3D12CommandSignature> = None;
    // SAFETY: plain object creation; the descriptions outlive the call.
    let made = unsafe {
        card.device.CreateCommandSignature(
            &D3D12_COMMAND_SIGNATURE_DESC {
                ByteStride: STEP as u32,
                NumArgumentDescs: 2,
                pArgumentDescs: template_args.as_ptr(),
                NodeMask: 0,
            },
            &const_root,
            &mut template,
        )
    };
    if let Err(e) = &made {
        println!("no command signature with a state template: {e}");
    }
    let arg = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
        ..Default::default()
    };
    let mut sig: Option<ID3D12CommandSignature> = None;
    // SAFETY: plain object creation.
    let (sig, target, rtv) = unsafe {
        card.device
            .CreateCommandSignature(
                &D3D12_COMMAND_SIGNATURE_DESC {
                    ByteStride: STEP as u32,
                    NumArgumentDescs: 1,
                    pArgumentDescs: &arg,
                    NodeMask: 0,
                },
                None::<&ID3D12RootSignature>,
                &mut sig,
            )
            .unwrap();
        let mut target: Option<ID3D12Resource> = None;
        card.device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(SIDE),
                    Height: SIDE,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                None,
                &mut target,
            )
            .unwrap();
        let rtvs: ID3D12DescriptorHeap = card
            .device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        let target = target.unwrap();
        card.device.CreateRenderTargetView(&target, None, rtv);
        (sig.unwrap(), (target, rtvs), rtv)
    };
    let _kept = &target;
    for awake in [false, true] {
        let _awake = awake.then(|| Awake::start(&card.device));
        println!(
            "-- clocks held by: {}",
            if awake {
                "warm-up + keep-awake load beside"
            } else {
                "warm-up only"
            }
        );
        for (empty, (root, pso)) in [false, true].iter().zip(&pipelines) {
            for direct in [false, true] {
                let args = card.args.clone();
                let run = card.run(&mut |l, _| {
                    // SAFETY: an open list; live objects.
                    unsafe {
                        l.SetGraphicsRootSignature(root);
                        l.SetPipelineState(pso);
                        l.OMSetRenderTargets(1, Some(&rtv), false, None);
                        l.RSSetViewports(&[D3D12_VIEWPORT {
                            Width: SIDE as f32,
                            Height: SIDE as f32,
                            MaxDepth: 1.0,
                            ..Default::default()
                        }]);
                        l.RSSetScissorRects(&[RECT {
                            left: 0,
                            top: 0,
                            right: SIDE as i32,
                            bottom: SIDE as i32,
                        }]);
                        for i in 0..N {
                            if direct {
                                l.DispatchMesh(1, 1, 1);
                            } else {
                                l.ExecuteIndirect(&sig, 1, &args, u64::from(i) * STEP, None, 0);
                            }
                        }
                    }
                });
                line(
                    &format!(
                        "M {} DispatchMesh of one group, mesh shader emitting {}, {SIDE}x{SIDE} target",
                        if direct { "direct" } else { "indirect" },
                        if *empty {
                            "nothing"
                        } else {
                            "one small triangle (about 20 pixels)"
                        }
                    ),
                    N,
                    &run,
                    None,
                );
            }
        }
        // A draw that loads from a buffer, by where the buffer lies: card
        // memory, or the write-back heap the CPU shares (as a title buffer
        // in RAM used in place).
        for wait in [false, true] {
            if wait && !card.precise {
                continue;
            }
            for (loads, (root, pso)) in &loading {
                for (m, memory) in [(0, "card memory"), (2, "shared write-back memory")] {
                    for fresh in [false, true] {
                        if *loads == 0 && (m != 0 || fresh) {
                            continue;
                        }
                        // SAFETY: a live buffer.
                        let src = unsafe { card.big[m].GetGPUVirtualAddress() };
                        let run = card.run(&mut |l, k| {
                            // SAFETY: an open list; live objects; one word.
                            unsafe {
                                l.SetGraphicsRootSignature(root);
                                l.SetPipelineState(pso);
                                l.OMSetRenderTargets(1, Some(&rtv), false, None);
                                l.RSSetViewports(&[D3D12_VIEWPORT {
                                    Width: SIDE as f32,
                                    Height: SIDE as f32,
                                    MaxDepth: 1.0,
                                    ..Default::default()
                                }]);
                                l.RSSetScissorRects(&[RECT {
                                    left: 0,
                                    top: 0,
                                    right: SIDE as i32,
                                    bottom: SIDE as i32,
                                }]);
                                l.SetGraphicsRootShaderResourceView(1, src);
                                for i in 0..N {
                                    let at = if fresh { k * N + i } else { 0 };
                                    l.SetGraphicsRoot32BitConstants(0, 1, (&raw const at).cast(), 0);
                                    l.DispatchMesh(1, 1, 1);
                                    if wait && i + 1 < N {
                                        let b = crate::waits::after(crate::waits::DRAWS);
                                        l.Barrier(&[D3D12_BARRIER_GROUP {
                                            Type: D3D12_BARRIER_TYPE_GLOBAL,
                                            NumBarriers: 1,
                                            Anonymous: D3D12_BARRIER_GROUP_0 {
                                                pGlobalBarriers: &b,
                                            },
                                        }]);
                                    }
                                }
                            }
                        });
                        let what = if *loads == 0 {
                            "loading nothing".to_owned()
                        } else {
                            format!(
                                "loading {loads} dwords from {memory}, {}",
                                if fresh { "a new line each" } else { "the same line" }
                            )
                        };
                        line(
                            &format!(
                                "L a root constant set, then a direct DispatchMesh of one group (one small triangle) {what}, {}",
                                if wait {
                                    "precise barrier (waits::after(DRAWS)) after every draw"
                                } else {
                                    "back to back"
                                }
                            ),
                            N,
                            &run,
                            None,
                        );
                    }
                }
            }
        }
        let Some(template) = &template else {
            continue;
        };
        let scene = |l: &ID3D12GraphicsCommandList7| {
            // SAFETY: an open list; live objects.
            unsafe {
                l.SetGraphicsRootSignature(&const_root);
                l.SetPipelineState(&const_pso);
                l.OMSetRenderTargets(1, Some(&rtv), false, None);
                l.RSSetViewports(&[D3D12_VIEWPORT {
                    Width: SIDE as f32,
                    Height: SIDE as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]);
                l.RSSetScissorRects(&[RECT {
                    left: 0,
                    top: 0,
                    right: SIDE as i32,
                    bottom: SIDE as i32,
                }]);
            }
        };
        let words = [0u32; 5];
        for direct in [false, true] {
            let args = card.args.clone();
            let run = card.run(&mut |l, _| {
                scene(l);
                // SAFETY: an open list; live objects; five words.
                unsafe {
                    for i in 0..N {
                        l.SetGraphicsRoot32BitConstants(0, 5, words.as_ptr().cast(), 0);
                        if direct {
                            l.DispatchMesh(1, 1, 1);
                        } else {
                            l.ExecuteIndirect(&sig, 1, &args, u64::from(i) * STEP, None, 0);
                        }
                    }
                }
            });
            line(
                &format!(
                    "T five root constants set, then a {} DispatchMesh of one group (one small triangle)",
                    if direct { "direct" } else { "indirect" },
                ),
                N,
                &run,
                None,
            );
        }
        // A record of the template: five constants, then the three counts.
        // Read 12 bytes into the records of one execution each, it is the
        // zeros behind one record's counts and the counts of the next.
        for each in [1u32, 4, 16, 64] {
            let records = (N - 1) / each * each;
            let args = card.args.clone();
            let run = card.run(&mut |l, _| {
                scene(l);
                // SAFETY: an open list; live objects; the last record read
                // ends inside the buffer.
                unsafe {
                    for i in (0..records).step_by(each as usize) {
                        l.ExecuteIndirect(
                            template,
                            each,
                            &args,
                            u64::from(i) * STEP + 12,
                            None,
                            0,
                        );
                    }
                }
            });
            line(
                &format!(
                    "T state template: executions of {each} records, each five constants and a DispatchMesh of one group (one small triangle)"
                ),
                records,
                &run,
                None,
            );
        }
    }
}

/// What a batched clamp pass costs in series, per shape
/// (`RESEARCH-FRAME-RATE-HOST.md (in the history, commit 71955de)` section 3.2): lists of [`CLAMP_PASSES`]
/// rounds of [a dispatch that writes, the precise wait after compute, a
/// batch pass of [`CLAMP_JOBS`] jobs ending in `waits::CLAMPED`, an indirect
/// dispatch of one clamped record]. The first row has no pass (its dispatch
/// reads a record where it is): what the others take more than it, per
/// round, is the pass and its wait. Run once more with
/// `RADV_PERFTEST=nosam`.
#[test]
#[ignore = "a measurement on the card: run it by name with --ignored --nocapture"]
fn floor_clamp() {
    use super::batch::{self, Shape};
    /// Passes a frame in play (`clamp batches per frame`).
    const CLAMP_PASSES: u32 = 168;
    const CLAMP_JOBS: u32 = 64;
    let Some(card) = Card::new() else {
        eprintln!("no hardware adapter or no DXC; skipped");
        return;
    };
    header(&card, "clamp pass floor");
    if !card.precise {
        println!("enhanced barriers not supported: nothing measured");
        return;
    }
    let v0 = card.compute(V0, false);
    // SAFETY: a live buffer.
    let src = unsafe { card.big[0].GetGPUVirtualAddress() };
    let plan = plain(std::slice::from_ref(&v0), src);
    let upload = D3D12_HEAP_TYPE_UPLOAD;
    // Dispatch records of one group, [`STEP`] apart: what the jobs read.
    let records = buffer(&card.device, u64::from(CLAMP_JOBS) * STEP, upload, false);
    let table_step = batch::table_bytes(batch::WIDE_JOBS).next_multiple_of(256);
    let passes_bytes = table_step * u64::from(CLAMP_PASSES);
    let tables = buffer(&card.device, passes_bytes, upload, false);
    let rows = 1 + Shape::ALL.len() as u64;
    // A budget of its own for each row: none runs out.
    let budget = buffer(&card.device, 256 * rows, D3D12_HEAP_TYPE_DEFAULT, true);
    let dst_step = u64::from(batch::WIDE_JOBS * batch::SLOT);
    let dst = buffer(
        &card.device,
        dst_step * u64::from(CLAMP_PASSES),
        D3D12_HEAP_TYPE_DEFAULT,
        true,
    );
    let (mut records_ptr, mut tables_ptr) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: upload buffers, mapped while they live; nothing reads them yet.
    let (records_gpu, tables_gpu, budget_gpu) = unsafe {
        records.Map(0, None, Some(&mut records_ptr)).unwrap();
        tables.Map(0, None, Some(&mut tables_ptr)).unwrap();
        for j in 0..CLAMP_JOBS as usize {
            let r = records_ptr.cast::<u8>().add(j * STEP as usize);
            let r = r.cast::<[u32; 3]>();
            r.write_unaligned([1, 1, 1]);
        }
        (
            records.GetGPUVirtualAddress(),
            tables.GetGPUVirtualAddress(),
            budget.GetGPUVirtualAddress(),
        )
    };
    let tables_ptr = tables_ptr.cast::<u8>();
    let _awake = Awake::start(&card.device);
    println!("-- clocks held by: warm-up + keep-awake load beside");
    let mut base = None;
    for (row, shape) in [None].into_iter().chain(Shape::ALL.map(Some)).enumerate() {
        let pass = shape.map(|s| {
            let c = super::make_from(&card.device, &batch::source(s)).expect("the batched clamp");
            // The tables of the passes of a list, the same in every list.
            for i in 0..u64::from(CLAMP_PASSES) {
                let ids: Vec<u64> = (1..=s.sources as u64).collect();
                // SAFETY: inside the mapping; the card reads none of it now.
                let mut table = unsafe {
                    batch::Table::new(
                        tables_ptr.add((table_step * i) as usize),
                        (dst_step * i) as u32,
                        &ids,
                        s,
                    )
                };
                for j in 0..CLAMP_JOBS {
                    let id = 1 + u64::from(j) % s.sources as u64;
                    table.place(id, u64::from(j) * STEP, 2).unwrap();
                }
            }
            (s, c)
        });
        let budget_at = budget_gpu + 256 * row as u64;
        let run = card.run(&mut |l, _| {
            // SAFETY: an open list; live buffers and pipelines.
            unsafe {
                for i in 0..CLAMP_PASSES {
                    l.SetComputeRootSignature(&v0.root);
                    l.SetPipelineState(&v0.pso);
                    card.bind(l, &v0.params, &plan, i, true);
                    l.Dispatch(1, 1, 1);
                    let (buffer, at) = match &pass {
                        Some((s, c)) => {
                            let table = table_step * u64::from(i);
                            batch::record_sized(
                                c,
                                l,
                                &dst,
                                super::Around::Named(l, crate::waits::COMPUTE),
                                budget_at,
                                *s,
                                &vec![records_gpu; s.sources],
                                tables_gpu + table,
                                (!s.scan).then_some((&card.dispatch_sig, &tables, table)),
                                None,
                            );
                            l.SetComputeRootSignature(&v0.root);
                            l.SetPipelineState(&v0.pso);
                            card.bind(l, &v0.params, &plan, i, true);
                            (&dst, dst_step * u64::from(i))
                        }
                        None => {
                            crate::waits::record(l, &crate::waits::after(crate::waits::COMPUTE));
                            (&card.args, u64::from(i) * STEP)
                        }
                    };
                    l.ExecuteIndirect(&card.dispatch_sig, 1, buffer, at, None, 0);
                }
            }
        });
        let name = match shape {
            Some(s) => format!("batch pass: {s}"),
            None => "no pass".to_owned(),
        };
        let mut w = run.whole_ms.clone();
        w.sort_by(f64::total_cmp);
        let median = (w[w.len() / 2 - 1] + w[w.len() / 2]) / 2.0;
        line(&name, CLAMP_PASSES, &run, None);
        match base {
            None => base = Some(median),
            Some(b) => println!(
                "    the pass and its wait: {:.2} us a pass (median)",
                (median - b) * 1e3 / f64::from(CLAMP_PASSES)
            ),
        }
    }
}

/// The text of every `.dxil` in the Windows directory `VICTORY_DXIL_LISTING`
/// (as `victory translate --list` writes them with `VICTORY_EMIT_DUMP`), as a
/// `.ll` beside it: to read a translated shader next to the title's original
/// (`victory shader-info --disasm`). Option B, first step 5. Game-derived:
/// the directory stays outside the repository.
#[test]
#[ignore = "a tool: run it by name with VICTORY_DXIL_LISTING set"]
fn dxil_listing() {
    let Some(dir) = std::env::var_os("VICTORY_DXIL_LISTING") else {
        return;
    };
    // Game-derived output (rule #1).
    victory_core::ensure_outside_repo(std::path::Path::new(&dir))
        .expect("VICTORY_DXIL_LISTING must lie outside the repository");
    let dxc = Dxc::load().expect("dxcompiler.dll must load");
    for entry in std::fs::read_dir(&dir).expect("the directory must be readable") {
        let path = entry.expect("a directory entry").path();
        if path.extension().is_none_or(|e| e != "dxil") {
            continue;
        }
        let bytes = std::fs::read(&path).expect("a readable file");
        match dxc.disassemble(&bytes) {
            Ok(text) => {
                std::fs::write(path.with_extension("ll"), text).expect("a writable directory");
                println!("{}", path.display());
            }
            Err(e) => println!("{}: {e}", path.display()),
        }
    }
}
