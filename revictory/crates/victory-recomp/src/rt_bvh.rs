//! Deterministic O(1) BLAS eviction hook for `RtBvhHeapFree` (`+0x0bfafb0`,
//! `game_scarlett_master.exe` v1.0.2.1).
//!
//! 100% of BLAS/TLAS buffers in RAGE 9 are sub-allocated out of the persistent
//! 500 MiB `RtBvhHeap` slab (`qword_148420808`, inside Heap 2 WC) and freed
//! exclusively through `RtBvhHeapFree` (`sub_140BFAFB0`) after the title's
//! 2-frame double-buffered deferred eviction ring (`sub_140BFAEA0`) drains.
//! Because no OS `VirtualFree` / `XMemFree` ever occurs on BLAS eviction,
//! hooking `RtBvhHeapFree` notifies `victory-gpu::hwrt::on_blas_freed` before
//! returning the guest VA to the sub-allocator, preventing host BLAS VRAM
//! leaks, `BlasLru` eviction thrashing, and recycled-VA aliasing.

use std::sync::atomic::{AtomicUsize, Ordering::{Relaxed, Release}};

use super::{FunctionTarget, RecompStatus};

pub const RT_BVH_FREE_RVA: usize = 0x0bf_afb0;

const RT_BVH_HEAP_GLOBAL_RVA: usize = 0x842_0808;
const HEAP_FREE_IMPL_RVA: usize = 0x009_3420;
const FREE_HEAP2_WC_RVA: usize = 0x247_2ef0;

pub(crate) const RT_BVH_FREE_PROLOGUE: &[u8] = &[
    0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x85, 0xc9, 0x74, 0x40, 0x48, 0x89,
    0xce, 0x48, 0x8b, 0x0d, 0x44, 0x58, 0x82, 0x07, 0x48, 0x85, 0xc9, 0x74,
];

type OnBlasFreedFn = unsafe extern "system" fn(u64);
type HeapFreeFn = unsafe extern "win64" fn(*mut u8);
type HeapObjFreeFn = unsafe extern "win64" fn(*mut u8, *mut u8);
type HeapContainsFn = unsafe extern "win64" fn(*mut u8, *mut u8) -> u8;

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static ON_BLAS_FREED_CB: AtomicUsize = AtomicUsize::new(0);

/// Replacement for `RtBvhHeapFree` (`+0x0bfafb0`): fires `on_blas_freed`
/// BEFORE returning `ptr` to `qword_148420808` (preventing any race against a
/// concurrent `RtBvhHeapAlloc` reusing `ptr`), then forwards to the title's
/// sub-heap freer or `vic_free_heap2_wc`.
unsafe extern "win64" fn recomp_rt_bvh_free(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    let base = IMAGE_BASE.load(Relaxed);
    let cb = ON_BLAS_FREED_CB.load(Relaxed);
    if cb != 0 {
        // SAFETY: registered by `apps/victory` as a `'static` `OnBlasFreedFn`.
        unsafe {
            let on_blas_freed: OnBlasFreedFn = std::mem::transmute(cb);
            on_blas_freed(ptr as u64);
        }
    }
    // SAFETY: verified against `sub_140BFAFB0` (81 B).
    unsafe {
        let heap = ((base + RT_BVH_HEAP_GLOBAL_RVA) as *const *mut u8).read();
        if !heap.is_null() {
            let vtable = (heap as *const *const usize).read();
            let contains: HeapContainsFn = std::mem::transmute(vtable.add(0xc0 / 8).read());
            if contains(heap, ptr) != 0 {
                let heap_free: HeapObjFreeFn = std::mem::transmute(base + HEAP_FREE_IMPL_RVA);
                heap_free(heap, ptr);
                return;
            }
        }
        let free_h2: HeapFreeFn = std::mem::transmute(base + FREE_HEAP2_WC_RVA);
        free_h2(ptr);
    }
}

/// Installs the byte-verified `RtBvhHeapFree` (`+0x0bfafb0`) detour to invoke
/// `on_blas_freed(guest_va)` on every BLAS/TLAS deallocation.
///
/// # Safety
/// The title image of `size` bytes at `base` stays mapped and no title thread
/// has started yet. `on_blas_freed` must be a valid `'static`
/// `extern "system" fn(u64)` pointer.
#[cfg(windows)]
pub unsafe fn install(base: usize, size: usize, on_blas_freed: usize) -> bool {
    if on_blas_freed == 0 {
        return false;
    }
    let target = FunctionTarget {
        name: "RtBvhHeapFree",
        offset: RT_BVH_FREE_RVA,
        prologue: RT_BVH_FREE_PROLOGUE,
        replacement: recomp_rt_bvh_free as *const () as usize,
    };
    // SAFETY: delegated to caller.
    if unsafe { super::verify_target(base, size, &target) } != RecompStatus::Done {
        return false;
    }
    IMAGE_BASE.store(base, Release);
    ON_BLAS_FREED_CB.store(on_blas_freed, Release);
    let Some(mut pool) = super::DetourPool::new(base + RT_BVH_FREE_RVA) else {
        return false;
    };
    // SAFETY: verified above, no thread executing title code yet.
    let status = unsafe { super::install_detour(base, size, &mut pool, &target) };
    if status == RecompStatus::Done {
        tracing::info!(
            func = target.name,
            offset = format_args!("{:#x}", target.offset),
            "surgical recomp [rt_bvh]: RtBvhHeapFree hook active for HWRT"
        );
        true
    } else {
        false
    }
}

#[cfg(test)]
#[allow(clippy::unusual_byte_groupings)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn rt_bvh_free_fires_callback_and_routes_in_slab_vs_heap2() {
        use std::sync::atomic::AtomicU64;
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };

        static LAST_BLAS_FREE: AtomicU64 = AtomicU64::new(0);
        static SUB_FREES: AtomicU64 = AtomicU64::new(0);
        static H2_FREES: AtomicU64 = AtomicU64::new(0);

        extern "win64" fn fake_contains(_heap: *mut u8, ptr: *mut u8) -> u8 {
            u8::from((ptr as u64) >= 0xd9000_0000 && (ptr as u64) < 0xda000_0000)
        }
        extern "win64" fn fake_sub_free(_heap: *mut u8, _ptr: *mut u8) {
            SUB_FREES.fetch_add(1, Relaxed);
        }
        extern "win64" fn fake_h2_free(_ptr: *mut u8) {
            H2_FREES.fetch_add(1, Relaxed);
        }
        extern "system" fn cb_blas_free(va: u64) {
            LAST_BLAS_FREE.store(va, Relaxed);
        }

        let img_size = 0x850_0000usize;
        unsafe {
            let base = VirtualAlloc(std::ptr::null(), img_size, MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
            assert_ne!(base, 0);
            for rva in [HEAP_FREE_IMPL_RVA, FREE_HEAP2_WC_RVA, RT_BVH_HEAP_GLOBAL_RVA] {
                let page = (base + rva) & !0xfff;
                assert!(!VirtualAlloc(page as *const _, 0x2000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            }
            let put = |rva: usize, target: usize| {
                let s = super::super::tail_jump_stub(target);
                std::ptr::copy_nonoverlapping(s.as_ptr(), (base + rva) as *mut u8, s.len());
            };
            put(HEAP_FREE_IMPL_RVA, fake_sub_free as *const () as usize);
            put(FREE_HEAP2_WC_RVA, fake_h2_free as *const () as usize);

            let mut vtable = [0usize; 0xc8 / 8];
            vtable[0xc0 / 8] = fake_contains as *const () as usize;
            let mut fake_sub_heap_ptr: *const usize = vtable.as_ptr();
            ((base + RT_BVH_HEAP_GLOBAL_RVA) as *mut *mut u8)
                .write((&raw mut fake_sub_heap_ptr) as *mut u8);

            let prev_base = IMAGE_BASE.swap(base, Release);
            let prev_cb = ON_BLAS_FREED_CB.swap(cb_blas_free as *const () as usize, Release);

            recomp_rt_bvh_free(std::ptr::null_mut());
            assert_eq!(LAST_BLAS_FREE.load(Relaxed), 0);

            recomp_rt_bvh_free(0xd9000_4000usize as *mut u8);
            assert_eq!(LAST_BLAS_FREE.load(Relaxed), 0xd9000_4000);
            assert_eq!(SUB_FREES.load(Relaxed), 1);
            assert_eq!(H2_FREES.load(Relaxed), 0);

            recomp_rt_bvh_free(0xd803a_0000usize as *mut u8);
            assert_eq!(LAST_BLAS_FREE.load(Relaxed), 0xd803a_0000);
            assert_eq!(SUB_FREES.load(Relaxed), 1);
            assert_eq!(H2_FREES.load(Relaxed), 1);

            IMAGE_BASE.store(prev_base, Release);
            ON_BLAS_FREED_CB.store(prev_cb, Release);
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
    }
}
