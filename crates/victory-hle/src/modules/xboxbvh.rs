//! HLE replacement for `XboxBvhBuilder.dll` when hardware RT-core raytracing
//! is enabled (`VICTORY_HW_RT=1`).
//!
//! Instead of loading the Xbox software BVH compute builder DLL and dispatching
//! its ~52 spilled compute shaders, this module intercepts all 12 C++ exports
//! of `XboxBvhBuilder` and forwards BLAS/TLAS prebuild, build, rehydrate, and
//! copy operations directly to `victory_gpu::hwrt` (native host DXR 1.1).

use std::ffi::c_void;

use victory_gpu::hwrt::{
    XboxBatchedBuildDesc2, XboxBuildDesc, XboxBuildInputs, XboxPostbuildDesc, XboxPrebuildInfo,
};
use victory_gpu::object::{HRESULT, Object, S_OK};

type This = *const Object;

use crate::{HleExport, HleModule};

/// `XboxBvhBuilder::XboxBvhBuilder(ID3D12Device11*, bool)`.
/// Object size in `XboxBvhBuilder.dll` is 24 bytes (`[usize; 3]`).
/// MSVC x64 constructor ABI returns `this`.
extern "system" fn ctor(
    this: *mut [usize; 3],
    _device: This,
    rehydrate_only: bool,
) -> *mut [usize; 3] {
    if !this.is_null() {
        // SAFETY: title allocates the 24-byte XboxBvhBuilder object.
        unsafe { *this = [0, 0, 0] };
    }
    tracing::info!(rehydrate_only, "HLE XboxBvhBuilder constructed (hardware DXR 1.1)");
    this
}

/// `XboxBvhBuilder::~XboxBvhBuilder()`.
extern "system" fn dtor(this: *mut [usize; 3]) {
    if !this.is_null() {
        // SAFETY: title's 24-byte XboxBvhBuilder object.
        unsafe { *this = [0, 0, 0] };
    }
}

/// `XboxBvhBuilder::Set64BitMortonCodes(bool)`.
extern "system" fn set_64bit_morton(_this: *mut c_void, _enable: bool) {}

/// `XboxBvhBuilder::GetRaytracingAccelerationStructurePrebuildInfo(...)`.
extern "system" fn get_prebuild_info(
    _this: *mut c_void,
    inputs: *const XboxBuildInputs,
    stream_desc: *const u8,
    out: *mut XboxPrebuildInfo,
) {
    victory_gpu::hwrt::prebuild_info(inputs, stream_desc, out);
}

/// `XboxBvhBuilder::BuildRaytracingAccelerationStructure(...)`.
extern "system" fn build_single(
    _this: *mut c_void,
    list: This,
    desc: *const XboxBuildDesc,
    num_postbuild: u32,
    postbuild: *const XboxPostbuildDesc,
) {
    victory_gpu::hwrt::build_single(list, desc, num_postbuild, postbuild);
}

/// `XboxBvhBuilder::BuildRaytracingAccelerationStructureBatched2X(...)`.
extern "system" fn build_batched2(
    _this: *mut c_void,
    list: This,
    num_descs: u32,
    descs: *const XboxBatchedBuildDesc2,
) {
    victory_gpu::hwrt::build_batched2(list, num_descs, descs);
}

/// `XboxBvhBuilder::CopyRaytracingAccelerationStructure(...)`.
extern "system" fn copy_as(
    _this: *mut c_void,
    list: This,
    dest_va: u64,
    src_va: u64,
    mode: u32,
) {
    victory_gpu::hwrt::copy_as(list, dest_va, src_va, mode);
}

/// `XboxBvhBuilder::RehydrateRaytracingAccelerationStructureBatched2X(...)`.
extern "system" fn rehydrate_batched2(
    _this: *mut c_void,
    list: This,
    num_descs: u32,
    descs: *const XboxBuildDesc,
    src_vas: *const u64,
) -> HRESULT {
    victory_gpu::hwrt::rehydrate_batched2(list, num_descs, descs, src_vas)
}

/// `XboxBvhBuilder::RehydrateRaytracingAccelerationStructureBatchedX(...)`.
extern "system" fn rehydrate_batched(
    _this: *mut c_void,
    list: This,
    num_descs: u32,
    descs: *const XboxBuildDesc,
) -> HRESULT {
    victory_gpu::hwrt::rehydrate_batched2(list, num_descs, descs, std::ptr::null())
}

/// `XboxBvhBuilder::RehydrateRaytracingAccelerationStructureX(...)`.
extern "system" fn rehydrate_cpu(
    _this: *mut c_void,
    _device: This,
    _desc: *const XboxBuildDesc,
) -> HRESULT {
    S_OK
}

/// `XboxBvhBuilder::ValidateRehydrateAccelerationStructureBuildDesc(...)`.
extern "system" fn validate_rehydrate(_this: *mut c_void, _desc: *const XboxBuildDesc) -> HRESULT {
    S_OK
}

/// `XboxBvhBuilder::CpuValidateResultX(...)`.
extern "system" fn cpu_validate(_this: *mut c_void, _list: This, _desc: *const XboxBuildDesc) {}

// ---------------------------------------------------------------------------
// The title's structure memory as host buffers (`victory_gpu::rtmem`)
// ---------------------------------------------------------------------------

/// `xmem_alloc_wc_256_or_break(size) -> address` in game_scarlett_master.exe
/// 1.0.2.1: a block of ray-tracing structure memory from the write-combined
/// heap (it calls `xmem_alloc_bvh_q(size, 1)` and breaks on a null). Its
/// callers: the structure arena's block, each top level's block, the cube's
/// and the quad's. Displaced: `sub rsp, 28h ; mov dl, 1`. (Offsets and bytes
/// from larp's `crates/larp-game/src/hooks.rs`, GPL-3.0-or-later.)
const BVH_ALLOC_AT: usize = 0x56A_BF90;
const BVH_ALLOC_ENTRY: [u8; 6] = [0x48, 0x83, 0xEC, 0x28, 0xB2, 0x01];
/// `xmem_free_bvh(memory)`: gives structure memory back (to the arena when its
/// owns entry says it holds it, else to the write-combined heap); every caller
/// delays it past the GPU's last use. Displaced: `push rsi ; sub rsp, 20h`.
const BVH_FREE_AT: usize = 0xBF_AFB0;
const BVH_FREE_ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xEC, 0x20];
/// `g_mem_bvh_arena_q`: the structure arena (an allocator object or null).
const BVH_ARENA_AT: usize = 0x842_0808;

/// The two functions as they were.
static BVH_ALLOC: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static BVH_FREE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer's card
/// address (`victory_gpu::rtmem::block`), or what the function as it was makes.
extern "system" fn bvh_alloc(size: u64) -> u64 {
    victory_gpu::rtmem::block(size, |size| {
        // SAFETY: the function as it was, which takes the size and returns the address.
        let original: extern "system" fn(u64) -> u64 =
            unsafe { std::mem::transmute(BVH_ALLOC.load(std::sync::atomic::Ordering::Acquire)) };
        original(size)
    })
}

/// In place of `xmem_free_bvh(memory)`: the layer ends what it holds at the
/// address (`victory_gpu::rtmem::freed`), then the function as it was gives the
/// memory back unless it was a buffer of ours. The function returns nothing
/// its callers read; 0 stands for it when it does not run.
extern "system" fn bvh_freed(memory: u64) -> u64 {
    if !victory_gpu::rtmem::freed(memory) {
        return 0;
    }
    // SAFETY: the function as it was, which takes the address; its `rax` is passed back.
    let original: extern "system" fn(u64) -> u64 =
        unsafe { std::mem::transmute(BVH_FREE.load(std::sync::atomic::Ordering::Acquire)) };
    original(memory)
}

/// Detours `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` in the image at
/// `base` (both or neither: both entries are compared first), when hardware
/// ray tracing and its title memory are asked for (`VICTORY_HW_RT=1`,
/// `VICTORY_HW_RT_MEM` not `0`). Another build is left alone and said so.
///
/// # Safety
/// The image is mapped at `base` (`size` bytes) and no title code runs yet.
#[cfg(windows)]
pub unsafe fn install_structure_memory(base: usize, size: usize) {
    if !victory_gpu::rtmem::requested() {
        return;
    }
    let fits = |at: usize, entry: &[u8]| {
        // SAFETY: inside the mapped image, checked against its size.
        at + entry.len() <= size && unsafe { std::slice::from_raw_parts((base + at) as *const u8, entry.len()) } == entry
    };
    if !fits(BVH_ALLOC_AT, &BVH_ALLOC_ENTRY) || !fits(BVH_FREE_AT, &BVH_FREE_ENTRY) || BVH_ARENA_AT + 8 > size {
        tracing::warn!(
            "host ray tracing: xmem_alloc_wc_256_or_break / xmem_free_bvh are not where this layer knows them (another \
             build): the title's structure memory stays its own"
        );
        return;
    }
    let placed = [
        ("xmem_alloc_wc_256_or_break", BVH_ALLOC_AT, &BVH_ALLOC_ENTRY[..], bvh_alloc as *const () as usize, &BVH_ALLOC),
        ("xmem_free_bvh", BVH_FREE_AT, &BVH_FREE_ENTRY[..], bvh_freed as *const () as usize, &BVH_FREE),
    ];
    for (name, at, entry, hook, original) in placed {
        // SAFETY: the bytes were compared above, the image is mapped and no title
        // code runs yet. A detour placed before the other fails runs the function
        // as it was until `now_hooked`, which then is not called.
        match unsafe { victory_loader::detour::detour(base + at, entry, &[], hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{at:#x} (host ray tracing)"),
            Err(e) => {
                tracing::warn!("hook: {name} at title+{at:#x} not placed: {e}; the title's structure memory stays its own");
                return;
            }
        }
    }
    victory_gpu::rtmem::now_hooked(base + BVH_ARENA_AT);
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "xboxbvh",
        dlls: &["xboxbvhbuilder.dll"],
        exports: vec![
            HleExport {
                name: "??0XboxBvhBuilder@@QEAA@PEAUID3D12Device11@@_N@Z",
                address: ctor as *const () as usize,
            },
            HleExport {
                name: "??1XboxBvhBuilder@@QEAA@XZ",
                address: dtor as *const () as usize,
            },
            HleExport {
                name: "?Set64BitMortonCodes@XboxBvhBuilder@@QEAAX_N@Z",
                address: set_64bit_morton as *const () as usize,
            },
            HleExport {
                name: "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@QEAAXPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS@@PEBUD3D12XBOX_XDXR_STREAM_DESC@@PEAUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO@@@Z",
                address: get_prebuild_info as *const () as usize,
            },
            HleExport {
                name: "?BuildRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@IPEBUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC@@@Z",
                address: build_single as *const () as usize,
            },
            HleExport {
                name: "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList6@@IPEBUD3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2@@@Z",
                address: build_batched2 as *const () as usize,
            },
            HleExport {
                name: "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@_K1W4D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE@@@Z",
                address: copy_as as *const () as usize,
            },
            HleExport {
                name: "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@PEB_K@Z",
                address: rehydrate_batched2 as *const () as usize,
            },
            HleExport {
                name: "?RehydrateRaytracingAccelerationStructureBatchedX@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z",
                address: rehydrate_batched as *const () as usize,
            },
            HleExport {
                name: "?RehydrateRaytracingAccelerationStructureX@XboxBvhBuilder@@QEAAJPEAUID3D12Device11@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z",
                address: rehydrate_cpu as *const () as usize,
            },
            HleExport {
                name: "?ValidateRehydrateAccelerationStructureBuildDesc@XboxBvhBuilder@@QEAAJPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z",
                address: validate_rehydrate as *const () as usize,
            },
            HleExport {
                name: "?CpuValidateResultX@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z",
                address: cpu_validate as *const () as usize,
            },
        ],
    }
}
