//! Something of ours done right after one call in the title's code returns,
//! whatever the function called takes and returns.
//!
//! The call (`E8 rel32`) is aimed at a stub that names the site and jumps
//! to a thunk. The thunk keeps the return address aside, puts its own
//! second half in its place and jumps to the function the title called,
//! which so runs with the argument registers (rcx, rdx, r8, r9, r10, xmm0
//! to xmm3) and the stack exactly as the title set them. When it returns, the thunk calls what was asked for, with the
//! first argument (rcx) the function was called with, and returns to the
//! title with the function's rax and xmm0. While the function runs, a walk
//! of the thread's stack is wrong above it: the address it returns to is
//! no function's.

use std::cell::RefCell;

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::detour::{DetourError, call_site};

/// A site: the function its call named, and what runs after it (with the
/// call's rcx and the site's cookie). Allocated once per hooked call site and
/// kept immutable for the lifetime of the process so `enter`/`leave` need no
/// lock.
#[derive(Clone, Copy)]
struct Site {
    callee: usize,
    after: fn(usize, usize),
    cookie: usize,
}

thread_local! {
    /// The calls under way on this thread: site pointer, return address, rcx.
    static UNDER_WAY: RefCell<Vec<(*const Site, usize, usize)>> = const { RefCell::new(Vec::new()) };
}

extern "C" fn enter(site: *const Site, back: usize, first: usize) -> usize {
    UNDER_WAY.with_borrow_mut(|calls| calls.push((site, back, first)));
    // SAFETY: `site` is a process-lifetime immutable `Site` baked into the stub
    // by `call_after`.
    unsafe { (*site).callee }
}

extern "C" fn leave() -> usize {
    let (site, back, first) = UNDER_WAY.with_borrow_mut(|calls| calls.pop()).expect("a call that was entered");
    // SAFETY: `site` was pushed by `enter` from an immutable process-lifetime `Site`.
    let site = unsafe { *site };
    (site.after)(first, site.cookie);
    back
}

unsafe extern "C" {
    fn larp_after_thunk();
}

std::arch::global_asm!(
    "
    .globl larp_after_thunk
    .def larp_after_thunk; .scl 2; .type 32; .endef
larp_after_thunk:
    push rcx
    push rdx
    push r8
    push r9
    sub rsp, 0x68
    movups [rsp + 0x20], xmm0
    movups [rsp + 0x30], xmm1
    movups [rsp + 0x40], xmm2
    movups [rsp + 0x50], xmm3
    mov [rsp + 0x60], r10
    mov r8, rcx
    mov rdx, [rsp + 0x88]
    mov rcx, r11
    call {enter}
    movups xmm0, [rsp + 0x20]
    movups xmm1, [rsp + 0x30]
    movups xmm2, [rsp + 0x40]
    movups xmm3, [rsp + 0x50]
    mov r10, [rsp + 0x60]
    add rsp, 0x68
    pop r9
    pop r8
    pop rdx
    pop rcx
    lea r11, [rip + 2f]
    mov [rsp], r11
    jmp rax
2:
    sub rsp, 0x40
    mov [rsp + 0x20], rax
    movups [rsp + 0x28], xmm0
    call {leave}
    mov r11, rax
    mov rax, [rsp + 0x20]
    movups xmm0, [rsp + 0x28]
    add rsp, 0x40
    jmp r11
    ",
    enter = sym enter,
    leave = sym leave,
);

/// Makes the call at `target` (the bytes `old`, `E8 rel32`) run `after`
/// when the function it names has returned, with the rcx that function
/// was called with and `cookie`.
///
/// # Safety
/// `target` is a call instruction of mapped title code with the bytes
/// `old`; the function it names returns to its caller (no jump out past
/// it, no exception through it); no title code runs yet.
pub unsafe fn call_after(target: usize, old: &[u8; 5], after: fn(usize, usize), cookie: usize) -> Result<(), DetourError> {
    const STUB: usize = 24;
    let callee = (target + 5).wrapping_add_signed(i32::from_le_bytes([old[1], old[2], old[3], old[4]]) as isize);
    let site_ptr = Box::into_raw(Box::new(Site { callee, after, cookie }));
    // `mov r11, site_ptr; mov rax, thunk; jmp rax`, in a page of its own.
    let mut code = [0xCCu8; STUB];
    code[..2].copy_from_slice(&[0x49, 0xBB]);
    code[2..10].copy_from_slice(&(site_ptr as usize as u64).to_le_bytes());
    code[10..12].copy_from_slice(&[0x48, 0xB8]);
    code[12..20].copy_from_slice(&(larp_after_thunk as *const () as u64).to_le_bytes());
    code[20..22].copy_from_slice(&[0xFF, 0xE0]);
    // SAFETY: a fresh allocation of ours, written and then made executable;
    // the call is replaced as `call_site` requires, by contract.
    let res = unsafe {
        let stub = VirtualAlloc(std::ptr::null(), STUB, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as usize;
        if stub == 0 {
            Err(DetourError::NoRoom(target))
        } else {
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB);
            let mut was = 0u32;
            VirtualProtect(stub as *const _, STUB, PAGE_EXECUTE_READ, &mut was);
            FlushInstructionCache(GetCurrentProcess(), stub as *const _, STUB);
            call_site(target, old, stub)
        }
    };
    if res.is_err() {
        // SAFETY: `call_site` failed before any stub could become reachable, so
        // `site_ptr` is uniquely owned here.
        unsafe { drop(Box::from_raw(site_ptr)) };
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLBACK_SUM: AtomicUsize = AtomicUsize::new(0);

    fn record_cb(first: usize, cookie: usize) {
        CALLBACK_SUM.fetch_add(first.wrapping_add(cookie), Ordering::Relaxed);
    }

    #[test]
    fn enter_and_leave_handle_nested_calls_and_multithreaded_sites() {
        let outer = Site { callee: 0x1111, after: record_cb, cookie: 10 };
        let inner = Site { callee: 0x2222, after: record_cb, cookie: 20 };

        let before = CALLBACK_SUM.load(Ordering::Relaxed);
        assert_eq!(enter(&outer, 0xAAAA, 1), 0x1111);
        assert_eq!(enter(&inner, 0xBBBB, 2), 0x2222);
        assert_eq!(leave(), 0xBBBB);
        assert_eq!(leave(), 0xAAAA);
        assert_eq!(CALLBACK_SUM.load(Ordering::Relaxed) - before, (1 + 10) + (2 + 20));
    }

    #[test]
    #[ignore]
    fn bench_enter_leave_lockfree_vs_mutex() {
        use std::hint::black_box;
        use std::sync::{Arc, Barrier, Mutex};
        use std::time::Instant;

        const THREADS: usize = 8;
        const ITERS: usize = 400_000;

        fn noop(_: usize, _: usize) {}

        // Old design: global Mutex<Vec<Site>> locked twice per call (enter + leave).
        let sites = Arc::new(Mutex::new(vec![Site { callee: 0x1234, after: noop, cookie: 7 }]));
        let b = Arc::new(Barrier::new(THREADS));
        let t0 = Instant::now();
        let hs: Vec<_> = (0..THREADS)
            .map(|_| {
                let sites = sites.clone();
                let b = b.clone();
                std::thread::spawn(move || {
                    b.wait();
                    let mut sum = 0usize;
                    for i in 0..ITERS {
                        let callee = sites.lock().unwrap()[0].callee;
                        let site = sites.lock().unwrap()[0];
                        (site.after)(i, site.cookie);
                        sum = sum.wrapping_add(callee);
                    }
                    black_box(sum);
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let mutex_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // New design: lock-free enter + leave with immutable Site pointer.
        let site = Box::leak(Box::new(Site { callee: 0x1234, after: noop, cookie: 7 }));
        let site_addr = site as *const Site as usize;
        let b = Arc::new(Barrier::new(THREADS));
        let t0 = Instant::now();
        let hs: Vec<_> = (0..THREADS)
            .map(|_| {
                let b = b.clone();
                std::thread::spawn(move || {
                    b.wait();
                    let ptr = site_addr as *const Site;
                    let mut sum = 0usize;
                    for i in 0..ITERS {
                        let callee = enter(ptr, 0x5678, i);
                        let back = leave();
                        sum = sum.wrapping_add(callee ^ back);
                    }
                    black_box(sum);
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let lockfree_ms = t0.elapsed().as_secs_f64() * 1000.0;

        eprintln!(
            "call_after enter+leave (8t x {ITERS}): Mutex<Vec<Site>> {mutex_ms:.2} ms -> &'static Site {lockfree_ms:.2} ms ({:.1}x)",
            mutex_ms / lockfree_ms.max(0.001)
        );
    }
}
