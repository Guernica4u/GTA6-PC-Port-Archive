//! Clean-room Rust surgical recompilation of RAGE's hottest core concurrency
//! and lock-free primitives (`game_scarlett_master.exe` 1.0.2.1):
//!
//! - `vic_CriticalSectionLock` (`+0x4b40`, 201 B — #2 hottest self across the
//!   entire binary, 14,586 call sites): replaces the out-of-line `tls::redirect`
//!   thunk call and out-of-line `PAUSE; RET` call (`+0x4f4b620`) with a direct
//!   inline TLS read + TTAS (test-and-test-and-set) spin loop + inline `PAUSE`,
//!   eliminating cache-line RFO storms under contention.
//! - `vic_MpmcPriorityPop` (`+0x4d9d9f0`, 88 B — #8 hottest self): inlines both
//!   the empty-check (`+0x4d9da50`) and the bounded 2048-slot Vyukov MPMC
//!   dequeue (`+0x4d9da60`) into a single flat loop.
//! - `vic_MarkStreamingBit` (`+0x4d9ed60`, 53 B — #19 hottest self) and
//!   `vic_MarkStreamingBitRaw` (`+0x4d9edf0`, 93 B): flattens a 4-deep call
//!   chain (`+0x4d9eda0` → `+0x4d9edb0` → `+0x4d9ede0` → `+0x4d9edf0`) into a
//!   single leaf function and adds a read-before-`LOCK OR` check so already-set
//!   streaming residency bits cause zero cross-core atomic RFOs.

use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use super::{FunctionTarget, RecompStatus, STATS};

// ---------------------------------------------------------------------------
// Image offsets & verified prologue signatures (game_scarlett_master.exe 1.0.2.1).

pub const CRIT_SECTION_LOCK_RVA: usize = 0x000_4b40;
pub const CRIT_SECTION_UNLOCK_RVA: usize = 0x4d9_dab0;
pub const CRIT_SECTION_LOCK_IF_INIT_RVA: usize = 0x001_9ba0;
pub const CRIT_SECTION_UNLOCK_IF_INIT_RVA: usize = 0x4de_b500;
pub const CRIT_SECTION_TRY_LOCK_RVA: usize = 0x54f_50f0;
pub const MPMC_PRIORITY_POP_RVA: usize = 0x4d9_d9f0;
pub const MPMC_PRIORITY_PUSH_RVA: usize = 0x4da_41a0;
pub const MPMC_DRAIN_QUEUE_RVA: usize = 0x4d9_d900;
pub const MARK_STREAMING_BIT_RVA: usize = 0x4d9_ed60;
pub const MARK_STREAMING_RAW_RVA: usize = 0x4d9_edf0;
pub const RWLOCK_ACQ_READ_RVA: usize = 0x007_16e0;
pub const RWLOCK_ACQ_WRITE_RVA: usize = 0x00f_d6e0;
pub const RWLOCK_REL_READ_RVA: usize = 0x02c_59f0;
pub const RWLOCK_REL_WRITE_RVA: usize = 0x046_5670;
pub const RWLOCK_REL_SHARED_DIRECT_RVA: usize = 0x032_3580;
pub const WAIT_GFX_FLUSH_RVA: usize = 0x003_7a50;

const INIT_TLS_TID_RVA: usize = 0x10d_65a0;
const CRIT_SECTION_WAIT_RVA: usize = 0x0a7_c330;
const CRIT_SECTION_WAKE_RVA: usize = 0x001_9c50;
const RWLOCK_GET_TID_RVA: usize = 0x000_63f0;
const WAIT_EVENT_ACQ_SLOW_RVA: usize = 0x000_6180;
const WAIT_EVENT_REL_SLOW_RVA: usize = 0x000_62d0;
const GFX_FLUSH_EVENT_TABLE_RVA: usize = 0x75d_efc0;
const GFX_FLUSH_WAIT_OBJ_RVA: usize = 0x02a_1be0;
const STREAMING_MGR_PTR_RVA: usize = 0x764_b240;
const MPMC_DRAIN_ITEM_RVA: usize = 0x000_4330;

const TLS_TID_OFFSET: usize = 0x1454;
const TLS_RWLOCK_TID_OFFSET: usize = 0x1438;
const TLS_RWLOCK_INIT_OFFSET: usize = 0x1440;
const TLS_GFX_THREAD_IDX_OFFSET: usize = 0x1294;
const UNLOCKED_STATE: u64 = 0xffff_ffff_0000_0000;
const CS_LOCKED_BIT: u64 = 1;
const CS_WAITER_INC: u64 = 2;
const CS_WAITERS_MASK: u64 = 0xffff_fffe;
const CS_IF_INIT_SPIN_LIMIT: u32 = 256;

/// First 18 bytes of `+0x4b40` (stops right before `mov rax, gs:[0x58]` at
/// `+0x4b52` so verification passes identically both before and after
/// `victory_loader::tls::redirect`).
pub(crate) const CRIT_SECTION_LOCK_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0x8b, 0x69, 0x1c, 0x48, 0x8b, 0x19,
];

pub(crate) const CRIT_SECTION_UNLOCK_PROLOGUE: &[u8] = &[
    0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a, 0x49, 0xb8, 0x00, 0x00,
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x44, 0x8d, 0x48, 0xff, 0x48, 0x89,
];

/// First 17 bytes of `+0x001_9ba0` (`SYNC_LockCriticalSectionIfInit`, stops
/// right before `mov rdx, gs:[0x58]`).
pub(crate) const CRIT_SECTION_LOCK_IF_INIT_PROLOGUE: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x01,
    0x48, 0x85, 0xc0, 0x74, 0x6c,
];

/// First 24 bytes of `+0x4de_b500` (`SYNC_UnlockCriticalSectionIfInit`).
pub(crate) const CRIT_SECTION_UNLOCK_IF_INIT_PROLOGUE: &[u8] = &[
    0x48, 0x8b, 0x01, 0x48, 0x85, 0xc0, 0x74, 0x2f, 0xff, 0x49, 0x10, 0x75,
    0x2a, 0x49, 0xb8, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x44,
];

/// First 10 bytes of `+0x54f_50f0` (`SYNC_TryLockCriticalSection`, stops right
/// before `mov rax, gs:[0x58]`).
pub(crate) const CRIT_SECTION_TRY_LOCK_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0x31,
];

pub(crate) const MPMC_PRIORITY_POP_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x63, 0x79, 0x18, 0x48,
    0x85, 0xff, 0x78, 0x44, 0x48, 0x69, 0xdf, 0x08, 0x60, 0x00, 0x00, 0x48,
];

pub(crate) const MPMC_PRIORITY_PUSH_PROLOGUE: &[u8] = &[
    0x0f, 0xb6, 0x42, 0x0c, 0x48, 0x69, 0xc0, 0x08, 0x60, 0x00, 0x00, 0x48,
    0x01, 0xc1, 0xe9, 0x0d, 0x00, 0x00, 0x00, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc,
];

pub(crate) const MPMC_DRAIN_QUEUE_PROLOGUE: &[u8] = &[
    0x56, 0x48, 0x83, 0xec, 0x20, 0xc6, 0x41, 0x11, 0x01, 0x48, 0x89, 0xce,
    0x8b, 0x41, 0x2c, 0x8b, 0x49, 0x30, 0xeb, 0x12, 0x66, 0x66, 0x66, 0x2e,
];

pub(crate) const MARK_STREAMING_BIT_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x89, 0xd6, 0x89, 0xcf, 0xe8,
    0x30, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x54, 0x24, 0x2c, 0x89, 0xf9, 0x41,
];

pub(crate) const MARK_STREAMING_RAW_PROLOGUE: &[u8] = &[
    0x81, 0xe2, 0xff, 0xff, 0xff, 0x0f, 0x81, 0xfa, 0xff, 0xff, 0xff, 0x0f,
    0x74, 0x3c, 0x89, 0xd0, 0x48, 0x69, 0xc0, 0xcd, 0x49, 0x49, 0x10, 0x49,
];

/// Stops right before `mov rax, gs:[0x58]` so verification passes both before
/// and after `victory_loader::tls::redirect`.
pub(crate) const RWLOCK_ACQ_READ_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec,
    0x28, 0x48, 0x8b, 0x59, 0x18,
];

pub(crate) const RWLOCK_ACQ_WRITE_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48,
    0x83, 0xec, 0x30, 0x48, 0x8b, 0x79, 0x18,
];

pub(crate) const RWLOCK_REL_READ_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0x48, 0x8b, 0x79, 0x18,
];

pub(crate) const RWLOCK_REL_WRITE_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0x8b, 0x39, 0x48, 0x89, 0xce, 0x89, 0xf9, 0x89, 0xf8, 0x81, 0xe1, 0xff,
];

pub(crate) const RWLOCK_REL_SHARED_DIRECT_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0xbf, 0xff, 0xff, 0xff,
];

pub(crate) const WAIT_GFX_FLUSH_PROLOGUE: &[u8] = &[
    0x56, 0x65, 0x48, 0x8b, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00, 0x48, 0x8b,
    0x00, 0x44, 0x0f, 0xb6, 0x90, 0x94, 0x12, 0x00, 0x00, 0x44, 0x8b, 0x09,
];

// ---------------------------------------------------------------------------
// Global runtime state (written once at install before any title thread runs).

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static INIT_TLS_TID_ADDR: AtomicUsize = AtomicUsize::new(0);
static CRIT_SECTION_WAIT_ADDR: AtomicUsize = AtomicUsize::new(0);
static STREAMING_MGR_SLOT: AtomicUsize = AtomicUsize::new(0);
static CS_FUTEX_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "diagnostics")]
static CS_FUTEX_BARGES: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "diagnostics")]
static CS_FUTEX_WAITS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "diagnostics")]
static CS_FUTEX_WAKES: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(not(any(windows, feature = "diagnostics")), allow(dead_code))]
pub(crate) fn cs_futex_active() -> bool {
    CS_FUTEX_ACTIVE.load(Relaxed)
}

#[cfg(feature = "diagnostics")]
pub(crate) fn cs_futex_stats() -> (u64, u64, u64) {
    (
        CS_FUTEX_BARGES.load(Relaxed),
        CS_FUTEX_WAITS.load(Relaxed),
        CS_FUTEX_WAKES.load(Relaxed),
    )
}

// ---------------------------------------------------------------------------
// 1. `vic_CriticalSectionLock` (`+0x4b40`).

type InitTlsTidFn = unsafe extern "win64" fn() -> u32;
type CritSectionWaitFn = unsafe extern "win64" fn(*mut u8, u32, u64) -> u8;

#[inline(always)]
pub(crate) unsafe fn current_title_tls_block() -> *mut u8 {
    let tls_array: *const *mut u8;
    // SAFETY: Windows x64 TEB `gs:[0x58]` always holds `ThreadLocalStoragePointer`.
    unsafe {
        core::arch::asm!(
            "mov {}, gs:[0x58]",
            out(reg) tls_array,
            options(nostack, pure, readonly),
        );
        *tls_array.add(victory_loader::tls::image_tls_index() as usize)
    }
}

#[inline(always)]
unsafe fn load_init_tls_tid() -> InitTlsTidFn {
    // SAFETY: initialized once in `init_base` before title threads run.
    unsafe { std::mem::transmute(INIT_TLS_TID_ADDR.load(Relaxed)) }
}

#[inline(always)]
unsafe fn load_crit_wait() -> CritSectionWaitFn {
    // SAFETY: initialized once in `init_base` before title threads run.
    unsafe { std::mem::transmute(CRIT_SECTION_WAIT_ADDR.load(Relaxed)) }
}

#[inline(always)]
unsafe fn load_crit_wake() -> CritSectionWakeFn {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: `IMAGE_BASE` is initialized before detours are installed.
    unsafe { std::mem::transmute(base + CRIT_SECTION_WAKE_RVA) }
}

#[cold]
#[inline(never)]
unsafe fn init_tid_slow(tid_slot: *mut u32, get_init_tid: impl FnOnce() -> InitTlsTidFn) -> u32 {
    let init_tid = get_init_tid();
    // SAFETY: caller ensures `tid_slot` and `init_tid` are valid.
    let tid = unsafe { init_tid() };
    unsafe { tid_slot.write(tid) };
    tid
}

#[cold]
#[inline(never)]
unsafe fn critical_section_lock_slow(
    lock: *mut u8,
    tid: u32,
    desired: u64,
    state_atomic: &AtomicU64,
    mut state: u64,
    get_slow_wait: impl FnOnce() -> CritSectionWaitFn,
) {
    // SAFETY: caller ensures `lock` is valid for `[+0x00..+0x20)`.
    let mut spin_budget = unsafe { (lock.add(0x1c) as *const u32).read() };

    // TTAS spin loop: test with a shared-cache-line read before issuing LOCK CMPXCHG,
    // and execute inline `PAUSE` instead of calling out-of-line `+0x4f4b620`.
    if spin_budget != 0 {
        loop {
            if state == UNLOCKED_STATE
                && state_atomic.compare_exchange_weak(UNLOCKED_STATE, desired, Acquire, Relaxed).is_ok()
            {
                unsafe { (lock.add(0x10) as *mut u32).write(1) };
                return;
            }
            core::hint::spin_loop();
            spin_budget -= 1;
            if spin_budget == 0 {
                break;
            }
            state = state_atomic.load(Relaxed);
        }
        state = state_atomic.load(Relaxed);
    }

    let slow_wait = get_slow_wait();
    // Contended fallback: CAS when unlocked, otherwise yield to the title's wait helper.
    loop {
        if state == UNLOCKED_STATE {
            match state_atomic.compare_exchange(UNLOCKED_STATE, desired, Acquire, Relaxed) {
                Ok(_) => {
                    unsafe { (lock.add(0x10) as *mut u32).write(1) };
                    return;
                }
                Err(actual) => {
                    state = actual;
                    continue;
                }
            }
        }
        if unsafe { slow_wait(lock, tid, state) } != 0 {
            return;
        }
        state = state_atomic.load(Relaxed);
    }
}

/// Core TTAS recursive mutex lock shared by the live entry point and unit tests.
///
/// Matches `FUN_140004b40` bit-for-bit on layout and semantics:
/// - `[lock + 0x00]`: `AtomicU64` (`owner_tid << 32 | waiters_or_owned`; unlocked = `0xffff_ffff_0000_0000`)
/// - `[lock + 0x10]`: `u32` recursion depth
/// - `[lock + 0x1c]`: `u32` spin budget
#[inline(always)]
unsafe fn critical_section_lock_inner(
    lock: *mut u8,
    tid_slot: *mut u32,
    get_init_tid: impl FnOnce() -> InitTlsTidFn,
    get_slow_wait: impl FnOnce() -> CritSectionWaitFn,
) {
    // SAFETY: caller ensures `lock` and `tid_slot` are valid for the title.
    let state_atomic = unsafe { &*(lock as *const AtomicU64) };
    let state = state_atomic.load(Relaxed);

    let mut tid = unsafe { tid_slot.read() };
    if tid == u32::MAX {
        tid = unsafe { init_tid_slow(tid_slot, get_init_tid) };
    }

    // Reentrant fast path: current thread already owns the lock.
    if (state >> 32) as u32 == tid {
        let depth = unsafe { lock.add(0x10) as *mut u32 };
        unsafe { depth.write(depth.read().wrapping_add(1)) };
        return;
    }

    let desired = ((tid as u64) << 32) | 1;
    let observed = if state == UNLOCKED_STATE {
        match state_atomic.compare_exchange(UNLOCKED_STATE, desired, Acquire, Relaxed) {
            Ok(_) => {
                unsafe { (lock.add(0x10) as *mut u32).write(1) };
                return;
            }
            Err(actual) => actual,
        }
    } else {
        state
    };

    unsafe { critical_section_lock_slow(lock, tid, desired, state_atomic, observed, get_slow_wait) };
}

#[cfg(windows)]
#[inline(always)]
unsafe fn futex_wait_u64(lock: *mut u8, mut expected: u64) {
    // SAFETY: `lock` is an 8-byte-aligned live `sysCriticalSectionToken` state word
    // and `expected` is a stack-local 8-byte compare value.
    unsafe {
        windows_sys::Win32::System::Threading::WaitOnAddress(
            lock.cast(),
            (&mut expected as *mut u64).cast(),
            std::mem::size_of::<u64>(),
            windows_sys::Win32::System::Threading::INFINITE,
        );
    }
}

#[cfg(not(windows))]
#[inline(always)]
unsafe fn futex_wait_u64(_lock: *mut u8, _expected: u64) {
    std::thread::yield_now();
}

#[cfg(windows)]
#[inline(always)]
unsafe fn futex_wake_one(lock: *mut u8) {
    // SAFETY: `WakeByAddressSingle` treats `lock` as an opaque key and never dereferences it.
    unsafe {
        windows_sys::Win32::System::Threading::WakeByAddressSingle(lock.cast());
    }
}

#[cfg(not(windows))]
#[inline(always)]
unsafe fn futex_wake_one(_lock: *mut u8) {}

#[cold]
#[inline(never)]
unsafe fn critical_section_lock_futex_slow(
    lock: *mut u8,
    tid: u32,
    state_atomic: &AtomicU64,
    mut state: u64,
    spin_limit: u32,
    mut wait_fn: impl FnMut(*mut u8, u64),
) {
    let owner_hi = (tid as u64) << 32;
    let mut pauses = 0u32;
    let mut step = 1u32;
    loop {
        // Barging acquire: take lock whenever LOCKED_BIT == 0, even if waiters > 0,
        // preserving the exact waiter count in bits 31..1.
        if (state & CS_LOCKED_BIT) == 0 {
            let desired = owner_hi | (state & CS_WAITERS_MASK) | CS_LOCKED_BIT;
            match state_atomic.compare_exchange_weak(state, desired, Acquire, Relaxed) {
                Ok(_) => {
                    // SAFETY: exclusive ownership was just acquired via CAS; `[lock + 0x10]` is depth.
                    unsafe { (lock.add(0x10) as *mut u32).write(1) };
                    #[cfg(feature = "diagnostics")]
                    if (state & CS_WAITERS_MASK) != 0 {
                        CS_FUTEX_BARGES.fetch_add(1, Relaxed);
                    }
                    return;
                }
                Err(actual) => {
                    state = actual;
                    continue;
                }
            }
        }
        // Adaptive TTAS spin with progressive 1->2->4->8 PAUSE backoff to stay gentle on SMT siblings.
        if pauses < spin_limit {
            for _ in 0..step {
                core::hint::spin_loop();
            }
            pauses = pauses.saturating_add(step);
            if step < 8 {
                step <<= 1;
            }
            state = state_atomic.load(Relaxed);
            continue;
        }
        // Register as a sleeping waiter ONLY while LOCKED_BIT == 1 (serialized on `state_atomic`).
        let waiting = state.wrapping_add(CS_WAITER_INC);
        match state_atomic.compare_exchange_weak(state, waiting, AcqRel, Relaxed) {
            Ok(_) => {
                #[cfg(feature = "diagnostics")]
                CS_FUTEX_WAITS.fetch_add(1, Relaxed);
                wait_fn(lock, waiting);
                // Unregister immediately on wakeup; bits 31..1 >= 1 so fetch_sub cannot touch bit 0 or owner_hi.
                state = state_atomic
                    .fetch_sub(CS_WAITER_INC, AcqRel)
                    .wrapping_sub(CS_WAITER_INC);
                pauses = 0;
                step = 1;
            }
            Err(actual) => {
                state = actual;
            }
        }
    }
}

/// Barging `WaitOnAddress` recursive mutex lock sharing RAGE's 32-byte layout:
/// - `[lock + 0x00]`: `AtomicU64` (`owner_tid << 32 | waiters_in_bits_31_1 | locked_bit_0`;
///   unlocked without waiters = `0xffff_ffff_0000_0000`)
/// - `[lock + 0x10]`: `u32` recursion depth
#[inline(always)]
unsafe fn critical_section_lock_futex_inner(
    lock: *mut u8,
    tid_slot: *mut u32,
    spin_limit: impl FnOnce() -> u32,
    get_init_tid: impl FnOnce() -> InitTlsTidFn,
    wait_fn: impl FnMut(*mut u8, u64),
) {
    // SAFETY: caller ensures `lock` and `tid_slot` are valid for `[+0x00..+0x14)`.
    let state_atomic = unsafe { &*(lock as *const AtomicU64) };
    let state = state_atomic.load(Relaxed);

    // SAFETY: `tid_slot` is this thread's TLS slot.
    let mut tid = unsafe { tid_slot.read() };
    if tid == u32::MAX {
        // SAFETY: `tid_slot` is valid and `get_init_tid` returns the initializer.
        tid = unsafe { init_tid_slow(tid_slot, get_init_tid) };
    }

    if (state >> 32) as u32 == tid {
        // SAFETY: current thread already owns `lock`.
        unsafe {
            let depth = lock.add(0x10) as *mut u32;
            depth.write(depth.read().wrapping_add(1));
        }
        return;
    }

    let owner_hi = (tid as u64) << 32;
    let observed = if (state & CS_LOCKED_BIT) == 0 {
        let desired = owner_hi | (state & CS_WAITERS_MASK) | CS_LOCKED_BIT;
        match state_atomic.compare_exchange(state, desired, Acquire, Relaxed) {
            Ok(_) => {
                // SAFETY: exclusive ownership acquired via CAS; `[lock + 0x10]` is recursion depth.
                unsafe { (lock.add(0x10) as *mut u32).write(1) };
                return;
            }
            Err(actual) => actual,
        }
    } else {
        state
    };

    // SAFETY: delegated to caller; `lock` is valid for `[+0x00..+0x20)`.
    unsafe { critical_section_lock_futex_slow(lock, tid, state_atomic, observed, spin_limit(), wait_fn) };
}

#[inline(always)]
unsafe fn critical_section_lock_if_init_inner(
    lock: *mut u8,
    tid_slot: *mut u32,
    futex_mode: bool,
    spin_limit: u32,
    get_init_tid: impl FnOnce() -> InitTlsTidFn,
    get_slow_wait: impl FnOnce() -> CritSectionWaitFn,
    wait_fn: impl FnMut(*mut u8, u64),
) {
    // SAFETY: `sub_140019BA0` checks `[lock + 0x00] == 0` before touching TLS or other fields.
    if unsafe { (&*(lock as *const AtomicU64)).load(Relaxed) } == 0 {
        return;
    }
    if futex_mode {
        // SAFETY: caller ensures `lock` (`[+0x00..+0x14)`) and `tid_slot` are valid.
        unsafe { critical_section_lock_futex_inner(lock, tid_slot, || spin_limit, get_init_tid, wait_fn) };
    } else {
        // SAFETY: caller ensures `lock` and `tid_slot` are valid for the legacy fallback.
        unsafe { critical_section_lock_inner(lock, tid_slot, get_init_tid, get_slow_wait) };
    }
}

#[inline(always)]
unsafe fn critical_section_try_lock_inner(
    lock: *mut u8,
    tid_slot: *mut u32,
    futex_mode: bool,
    get_init_tid: impl FnOnce() -> InitTlsTidFn,
) -> u8 {
    // SAFETY: caller ensures `lock` and `tid_slot` are valid.
    let state_atomic = unsafe { &*(lock as *const AtomicU64) };
    let state = state_atomic.load(Relaxed);

    // SAFETY: `tid_slot` is this thread's TLS slot.
    let mut tid = unsafe { tid_slot.read() };
    if tid == u32::MAX {
        // SAFETY: `tid_slot` is valid and `get_init_tid` returns the initializer.
        tid = unsafe { init_tid_slow(tid_slot, get_init_tid) };
    }

    if (state >> 32) as u32 == tid {
        // SAFETY: current thread already owns `lock`.
        unsafe {
            let depth = lock.add(0x10) as *mut u32;
            depth.write(depth.read().wrapping_add(1));
        }
        return 1;
    }

    let owner_hi = (tid as u64) << 32;
    if futex_mode {
        if (state & CS_LOCKED_BIT) == 0 {
            let desired = owner_hi | (state & CS_WAITERS_MASK) | CS_LOCKED_BIT;
            if state_atomic.compare_exchange(state, desired, Acquire, Relaxed).is_ok() {
                // SAFETY: exclusive ownership acquired via CAS.
                unsafe { (lock.add(0x10) as *mut u32).write(1) };
                #[cfg(feature = "diagnostics")]
                if (state & CS_WAITERS_MASK) != 0 {
                    CS_FUTEX_BARGES.fetch_add(1, Relaxed);
                }
                return 1;
            }
        }
    } else if state == UNLOCKED_STATE {
        let desired = owner_hi | CS_LOCKED_BIT;
        if state_atomic
            .compare_exchange(UNLOCKED_STATE, desired, Acquire, Relaxed)
            .is_ok()
        {
            // SAFETY: exclusive ownership acquired via CAS.
            unsafe { (lock.add(0x10) as *mut u32).write(1) };
            return 1;
        }
    }
    0
}

pub extern "win64" fn recomp_critical_section_lock(lock: *mut u8) {
    // SAFETY: globals initialized once at install before any title thread runs.
    unsafe {
        let tls = current_title_tls_block();
        let tid_slot = tls.add(TLS_TID_OFFSET) as *mut u32;
        if CS_FUTEX_ACTIVE.load(Relaxed) {
            critical_section_lock_futex_inner(
                lock,
                tid_slot,
                || {
                    // SAFETY: inside `recomp_critical_section_lock` slow path, `lock` is a 32-byte `sysCriticalSectionToken`.
                    let raw_budget = (lock.add(0x1c) as *const u32).read();
                    raw_budget.clamp(256, 2000)
                },
                || load_init_tls_tid(),
                |ptr, exp| {
                    // SAFETY: `ptr` points to the live aligned `u64` state word.
                    futex_wait_u64(ptr, exp);
                },
            );
        } else {
            critical_section_lock_inner(lock, tid_slot, || load_init_tls_tid(), || load_crit_wait());
        }
    }
}

pub extern "win64" fn recomp_critical_section_lock_if_init(lock: *mut u8) {
    // SAFETY: early zero check happens inside `critical_section_lock_if_init_inner` before touching TLS.
    unsafe {
        let tls = current_title_tls_block();
        let tid_slot = tls.add(TLS_TID_OFFSET) as *mut u32;
        critical_section_lock_if_init_inner(
            lock,
            tid_slot,
            CS_FUTEX_ACTIVE.load(Relaxed),
            CS_IF_INIT_SPIN_LIMIT,
            || load_init_tls_tid(),
            || load_crit_wait(),
            |ptr, exp| {
                // SAFETY: `ptr` points to the live aligned `u64` state word.
                futex_wait_u64(ptr, exp);
            },
        );
    }
}

pub extern "win64" fn recomp_critical_section_try_lock(lock: *mut u8) -> u8 {
    // SAFETY: globals initialized once at install before any title thread runs.
    unsafe {
        let tls = current_title_tls_block();
        let tid_slot = tls.add(TLS_TID_OFFSET) as *mut u32;
        critical_section_try_lock_inner(lock, tid_slot, CS_FUTEX_ACTIVE.load(Relaxed), || load_init_tls_tid())
    }
}

// ---------------------------------------------------------------------------
// 2. `vic_MpmcPriorityPop` (`+0x4d9d9f0`, inlining `+0x4d9da50` & `+0x4d9da60`).

const MPMC_RING_STRIDE: usize = 0x6008;
const MPMC_RING_MASK: u32 = 0x7ff; // 2048 slots
const MPMC_RING_CAP: u32 = 0x800;

/// Lock-free multi-priority Vyukov MPMC queue popper.
///
/// Layout of `pool` (`*const u8`):
/// - `[pool + 0x08]`: `*mut u8` base pointer to array of priority rings
/// - `[pool + 0x18]`: `i32` highest priority index (inclusive; `< 0` means none)
///
/// Layout of each ring (`0x6008` bytes):
/// - `[ring + 0x00]`: `AtomicU32` enqueue head
/// - `[ring + 0x04]`: `AtomicU32` dequeue tail
/// - `[ring + 0x08..0x2008]`: `[AtomicU32; 2048]` per-slot sequence numbers
/// - `[ring + 0x2008..0x6008]`: `[u64; 2048]` per-slot payloads
pub extern "win64" fn recomp_mpmc_priority_pop(pool: *const u8) -> usize {
    // SAFETY: `pool` is a valid RAGE priority queue array passed by the title.
    unsafe {
        let top_prio = (pool.add(0x18) as *const i32).read();
        if top_prio < 0 {
            return 0;
        }
        let mut prio = top_prio as isize;
        let base = (pool.add(0x08) as *const *mut u8).read();

        while prio >= 0 {
            let ring = base.add((prio as usize) * MPMC_RING_STRIDE);
            let head = (&*(ring as *const AtomicU32)).load(Relaxed);
            let tail_atomic = &*(ring.add(0x04) as *const AtomicU32);
            let mut tail = tail_atomic.load(Relaxed);

            // Fast empty check (inlined `+0x4d9da50`).
            if head != tail {
                // Vyukov bounded MPMC dequeue (inlined `+0x4d9da60`).
                loop {
                    let slot_idx = (tail & MPMC_RING_MASK) as usize;
                    let seq_atomic = &*(ring.add(0x08 + slot_idx * 4) as *const AtomicU32);
                    let seq = seq_atomic.load(Acquire);
                    let diff = seq.wrapping_sub(tail.wrapping_add(1)) as i32;
                    if diff == 0 {
                        match tail_atomic.compare_exchange_weak(
                            tail,
                            tail.wrapping_add(1),
                            Relaxed,
                            Relaxed,
                        ) {
                            Ok(_) => {
                                let val = (ring.add(0x2008 + slot_idx * 8) as *const usize).read();
                                seq_atomic.store(tail.wrapping_add(MPMC_RING_CAP), Release);
                                if val != 0 {
                                    return val;
                                }
                                break;
                            }
                            Err(actual) => {
                                tail = actual;
                            }
                        }
                    } else if diff > 0 {
                        // Another consumer advanced `tail`; reload and retry.
                        tail = tail_atomic.load(Relaxed);
                    } else {
                        // Queue is empty (`diff < 0`); try next lower priority.
                        break;
                    }
                }
            }
            prio -= 1;
        }
        0
    }
}

// ---------------------------------------------------------------------------
// 3. `vic_MarkStreamingBit` (`+0x4d9ed60`) & `vic_MarkStreamingBitRaw` (`+0x4d9edf0`).

#[inline(always)]
unsafe fn mark_streaming_bit_raw_inner(mgr: *const u8, id: u32) {
    let idx = id & 0x0fff_ffff;
    // SAFETY: `mgr` points to the title's initialized streaming residency table.
    unsafe {
        if idx == 0x0fff_ffff {
            let base = (mgr.add(0x7678) as *const *const u8).read();
            let slot = &*(base.add(0x10_4948) as *const AtomicU32);
            if (slot.load(Relaxed) & 0x4000) == 0 {
                slot.fetch_or(0x4000, Relaxed);
            }
            return;
        }

        // Exact magic-multiply division by 503 (`0x1f7`): `2^37 / 503 = 0x104949cd`.
        let prod = (idx as u64).wrapping_mul(0x1049_49cd);
        let q = (prod >> 37) as u32;
        let word_idx = (prod >> 42) as usize;
        let rem = idx.wrapping_sub(q.wrapping_mul(503)) as usize;
        let bit_mask = 1u32 << (q & 31);

        let table_ptr = (mgr.add(rem * 160 + 0x58) as *const *const AtomicU32).read();
        let slot = &*table_ptr.add(word_idx);
        // Test-before-LOCK OR: avoids exclusive cache-line RFOs when already marked.
        if (slot.load(Relaxed) & bit_mask) == 0 {
            slot.fetch_or(bit_mask, Relaxed);
        }
    }
}

pub extern "win64" fn recomp_mark_streaming_bit(base_id: u32, packed: u32) {
    // SAFETY: `STREAMING_MGR_SLOT` points to `[image_base + 0x764b240]`.
    unsafe {
        let mgr_slot = STREAMING_MGR_SLOT.load(Relaxed) as *const *const u8;
        let mgr = mgr_slot.read();
        let low = packed & 0x003f_ffff;
        let delta = if low == 0x003f_ffff { u32::MAX } else { low };
        let id = delta.wrapping_add(base_id);
        mark_streaming_bit_raw_inner(mgr, id);
    }
}

pub extern "win64" fn recomp_mark_streaming_bit_raw(mgr: *const u8, id: u32) {
    unsafe { mark_streaming_bit_raw_inner(mgr, id) };
}

// ---------------------------------------------------------------------------
// 4. `vic_MpmcDrainQueue` (`+0x4d9d900` — #12 hottest self).

type DrainItemFn = unsafe extern "win64" fn(*mut u8);

/// Drains a lock-free Vyukov MPMC queue (`+0x4d9d900`), replacing the title's
/// implicit-`LOCK` `XCHG [mem], reg` sequence release with a plain `Release`
/// store (`MOV` on x86-64) and hoisting ring metadata outside the loop.
#[inline(always)]
unsafe fn mpmc_drain_queue_inner(q: *mut u8, handle_item: DrainItemFn) {
    // SAFETY: offsets verified against `+0x4d9d900` disassembly.
    unsafe {
        *q.add(0x11) = 1;
        let tail_atomic = &*(q.add(0x2c) as *const AtomicU32);
        let head_atomic = &*(q.add(0x30) as *const AtomicU32);

        if tail_atomic.load(Relaxed) == head_atomic.load(Relaxed) {
            return;
        }

        let cap = (q.add(0x28) as *const u32).read();
        let mask = cap.wrapping_sub(1);
        let seq_base = *(q.add(0x38) as *const *const AtomicU32);
        let val_base = *(q.add(0x40) as *const *const *mut u8);

        while tail_atomic.load(Relaxed) != head_atomic.load(Relaxed) {
            loop {
                let tail = tail_atomic.load(Relaxed);
                let slot = (tail & mask) as usize;
                let seq_atomic = &*seq_base.add(slot);
                let seq = seq_atomic.load(Acquire);
                let next = tail.wrapping_add(1);
                if seq == next {
                    if tail_atomic
                        .compare_exchange_weak(tail, next, Relaxed, Relaxed)
                        .is_ok()
                    {
                        let item = *val_base.add(slot);
                        // Plain Release store (`MOV`) replaces `XCHG [mem], reg` (`LOCK` barrier).
                        seq_atomic.store(tail.wrapping_add(cap), Release);
                        if (*item.add(0x1c6)).wrapping_sub(1) <= 2 {
                            handle_item(item);
                        }
                        break;
                    }
                } else if next > seq {
                    break;
                }
            }
        }
    }
}

pub extern "win64" fn recomp_mpmc_drain_queue(q: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: `IMAGE_BASE` is initialized once before detours are installed.
    unsafe {
        let handle_item: DrainItemFn = std::mem::transmute(base + MPMC_DRAIN_ITEM_RVA);
        mpmc_drain_queue_inner(q, handle_item);
    }
}

// ---------------------------------------------------------------------------
// 5. `SYNC_UnlockCriticalSection` (`+0x4d9dab0`, 15,073 xrefs).

type CritSectionWakeFn = unsafe extern "win64" fn(*mut u8);

#[cold]
#[inline(never)]
unsafe fn critical_section_wake_slow(lock: *mut u8, get_wake: impl FnOnce() -> CritSectionWakeFn) {
    let wake = get_wake();
    unsafe { wake(lock) };
}

#[cold]
#[inline(never)]
unsafe fn critical_section_unlock_slow(
    lock: *mut u8,
    state_atomic: &AtomicU64,
    mut state: u64,
    get_wake: impl FnOnce() -> CritSectionWakeFn,
) {
    loop {
        let desired = UNLOCKED_STATE | u64::from((state as u32).wrapping_sub(1));
        match state_atomic.compare_exchange_weak(state, desired, Release, Relaxed) {
            Ok(_) => break,
            Err(actual) => {
                state = actual;
                core::hint::spin_loop();
            }
        }
    }
    if (state as u32) & 0xffff_fffe != 0 {
        let wake = get_wake();
        unsafe { wake(lock) };
    }
}

#[inline(always)]
unsafe fn critical_section_unlock_inner(lock: *mut u8, get_wake: impl FnOnce() -> CritSectionWakeFn) {
    // SAFETY: mirrors `+0x4d9dab0` bit-for-bit.
    unsafe {
        let depth_ptr = lock.add(0x10) as *mut u32;
        let next_depth = depth_ptr.read().wrapping_sub(1);
        depth_ptr.write(next_depth);
        if next_depth != 0 {
            return;
        }
        let state_atomic = &*(lock as *const AtomicU64);
        let state = state_atomic.load(Relaxed);
        let desired = UNLOCKED_STATE | u64::from((state as u32).wrapping_sub(1));
        match state_atomic.compare_exchange(state, desired, Release, Relaxed) {
            Ok(_) => {
                if (state as u32) & 0xffff_fffe != 0 {
                    critical_section_wake_slow(lock, get_wake);
                }
            }
            Err(actual) => {
                critical_section_unlock_slow(lock, state_atomic, actual, get_wake);
            }
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn critical_section_futex_wake_slow(lock: *mut u8, mut wake_fn: impl FnMut(*mut u8)) {
    #[cfg(feature = "diagnostics")]
    CS_FUTEX_WAKES.fetch_add(1, Relaxed);
    wake_fn(lock);
}

#[cold]
#[inline(never)]
unsafe fn critical_section_unlock_futex_slow(
    lock: *mut u8,
    state_atomic: &AtomicU64,
    mut state: u64,
    wake_fn: impl FnMut(*mut u8),
) {
    loop {
        let waiters = state & CS_WAITERS_MASK;
        let desired = UNLOCKED_STATE | waiters;
        match state_atomic.compare_exchange_weak(state, desired, AcqRel, Relaxed) {
            Ok(_) => {
                if waiters != 0 {
                    // SAFETY: `wake_fn` uses `lock` only as an opaque futex address.
                    unsafe { critical_section_futex_wake_slow(lock, wake_fn) };
                }
                return;
            }
            Err(actual) => {
                state = actual;
                core::hint::spin_loop();
            }
        }
    }
}

#[inline(always)]
unsafe fn critical_section_unlock_futex_inner(lock: *mut u8, wake_fn: impl FnMut(*mut u8)) {
    // SAFETY: caller holds exclusive ownership of `lock`.
    unsafe {
        let depth_ptr = lock.add(0x10) as *mut u32;
        let next_depth = depth_ptr.read().wrapping_sub(1);
        depth_ptr.write(next_depth);
        if next_depth != 0 {
            return;
        }
        let state_atomic = &*(lock as *const AtomicU64);
        let state = state_atomic.load(Relaxed);
        let waiters = state & CS_WAITERS_MASK;
        let desired = UNLOCKED_STATE | waiters;
        match state_atomic.compare_exchange(state, desired, AcqRel, Relaxed) {
            Ok(_) => {
                if waiters != 0 {
                    critical_section_futex_wake_slow(lock, wake_fn);
                }
            }
            Err(actual) => {
                critical_section_unlock_futex_slow(lock, state_atomic, actual, wake_fn);
            }
        }
    }
}

#[inline(always)]
unsafe fn critical_section_unlock_if_init_inner(
    lock: *mut u8,
    futex_mode: bool,
    get_wake: impl FnOnce() -> CritSectionWakeFn,
    wake_fn: impl FnMut(*mut u8),
) {
    // SAFETY: `sub_144DEB500` checks `[lock + 0x00] == 0` before decrementing `[lock + 0x10]`.
    if unsafe { (&*(lock as *const AtomicU64)).load(Relaxed) } == 0 {
        return;
    }
    if futex_mode {
        // SAFETY: caller owns initialized `lock`.
        unsafe { critical_section_unlock_futex_inner(lock, wake_fn) };
    } else {
        // SAFETY: caller owns initialized `lock`.
        unsafe { critical_section_unlock_inner(lock, get_wake) };
    }
}

pub extern "win64" fn recomp_critical_section_unlock(lock: *mut u8) {
    if CS_FUTEX_ACTIVE.load(Relaxed) {
        // SAFETY: `lock` is a valid initialized `sysCriticalSectionToken`.
        unsafe {
            critical_section_unlock_futex_inner(lock, |ptr| {
                // SAFETY: `ptr` is the aligned futex state word key.
                futex_wake_one(ptr);
            });
        }
    } else {
        // SAFETY: `IMAGE_BASE` is initialized before detours are installed.
        unsafe { critical_section_unlock_inner(lock, || load_crit_wake()) };
    }
}

pub extern "win64" fn recomp_critical_section_unlock_if_init(lock: *mut u8) {
    // SAFETY: null check runs inside `critical_section_unlock_if_init_inner` before dereferencing `[lock + 0x10]`.
    unsafe {
        critical_section_unlock_if_init_inner(
            lock,
            CS_FUTEX_ACTIVE.load(Relaxed),
            || load_crit_wake(),
            |ptr| {
                // SAFETY: `ptr` is the aligned futex state word key.
                futex_wake_one(ptr);
            },
        );
    }
}

// ---------------------------------------------------------------------------
// 6. `SYNC_PushMpmcPriorityQueue` (`+0x4da41a0`).

pub extern "win64" fn recomp_mpmc_priority_push(queue: *mut u8, item: *mut u8) {
    // SAFETY: mirrors `+0x4da41a0` bit-for-bit with `spin_loop()` backoff.
    unsafe {
        let prio = item.add(0x0c).read() as usize;
        let ring = queue.add(prio * 0x6008);
        let tail_atomic = &*(ring as *const AtomicU32);
        let mut pos = tail_atomic.load(Relaxed);
        loop {
            let slot = (pos & 0x7ff) as usize;
            let seq_slot = &*(ring.add(0x08 + slot * 4) as *const AtomicU32);
            if seq_slot.load(Acquire) != pos {
                core::hint::spin_loop();
                pos = tail_atomic.load(Relaxed);
                continue;
            }
            let next = pos.wrapping_add(1);
            match tail_atomic.compare_exchange_weak(pos, next, Relaxed, Relaxed) {
                Ok(_) => {
                    (ring.add(0x2008 + slot * 8) as *mut *mut u8).write(item);
                    seq_slot.store(next, Release);
                    return;
                }
                Err(actual) => {
                    pos = actual;
                    core::hint::spin_loop();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 7. RWLock acquire/release family (`+0x00716e0`, `+0x00fd6e0`, `+0x02c59f0`, `+0x0465670`).

type GetRwTidFn = unsafe extern "win64" fn() -> u64;
type WaitEventSlowFn = unsafe extern "win64" fn(*mut u8, u32, *mut i64) -> u8;

#[inline(always)]
unsafe fn rwlock_thread_id(base: usize) -> u64 {
    // SAFETY: collapses 3-4 redundant `gs:[0x58]` TLS redirect calls into 1 inline read.
    unsafe {
        let tls = current_title_tls_block();
        let init_flag = tls.add(TLS_RWLOCK_INIT_OFFSET);
        let tid_slot = tls.add(TLS_RWLOCK_TID_OFFSET) as *mut u64;
        if init_flag.read() != 1 {
            init_flag.write(1);
            let get_tid: GetRwTidFn = std::mem::transmute(base + RWLOCK_GET_TID_RVA);
            let id = get_tid();
            tid_slot.write(id);
            id
        } else {
            tid_slot.read()
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn rwlock_sem_acquire(sem: *mut u8, base: usize) {
    // SAFETY: mirrors the exact spin + `WAIT_EVENT_ACQ_SLOW_RVA` semaphore wait.
    unsafe {
        let sem_atomic = &*(sem as *const AtomicI64);
        let mut spins = ((sem_atomic.load(Relaxed) as u64 as u32) >> 7) & 0x00ff_ffff;
        let mut cur = sem_atomic.load(Relaxed);
        while spins != 0 {
            if cur >= 0x1_0000_0000i64 {
                match sem_atomic.compare_exchange_weak(cur, cur.wrapping_sub(0x1_0000_0000), Acquire, Relaxed) {
                    Ok(_) => return,
                    Err(actual) => cur = actual,
                }
            } else {
                core::hint::spin_loop();
                cur = sem_atomic.load(Relaxed);
            }
            spins -= 1;
        }
        let slow: WaitEventSlowFn = std::mem::transmute(base + WAIT_EVENT_ACQ_SLOW_RVA);
        let mut state = sem_atomic.load(Relaxed);
        loop {
            if state < 0x1_0000_0000i64 {
                if slow(sem, 1, &mut state) != 0 {
                    return;
                }
            } else {
                match sem_atomic.compare_exchange_weak(state, state.wrapping_sub(0x1_0000_0000), Acquire, Relaxed) {
                    Ok(_) => return,
                    Err(actual) => state = actual,
                }
            }
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn rwlock_sem_release(sem: *mut u8, count: u32, base: usize) {
    // SAFETY: mirrors the exact semaphore release + `WAIT_EVENT_REL_SLOW_RVA` wake.
    unsafe {
        let sem_atomic = &*(sem as *const AtomicI64);
        let add = i64::from(count) << 32;
        let slow: WaitEventSlowFn = std::mem::transmute(base + WAIT_EVENT_REL_SLOW_RVA);
        let mut state = sem_atomic.load(Relaxed);
        loop {
            if state < 0 {
                if slow(sem, count, &mut state) != 0 {
                    return;
                }
            } else {
                match sem_atomic.compare_exchange_weak(state, state.wrapping_add(add), Release, Relaxed) {
                    Ok(_) => return,
                    Err(actual) => {
                        state = actual;
                        core::hint::spin_loop();
                    }
                }
            }
        }
    }
}

#[inline(always)]
unsafe fn rwlock_wake_waiters(lock: *mut u8, state_atomic: &AtomicU32, mut cur: u32, base: usize) {
    // SAFETY: mirrors `+0x02c5a51..+0x02c5b4c` and `+0x0465693..+0x0465787`.
    unsafe {
        if (cur & 0x00ff_0000) != 0 {
            while (cur & 0x00ff_0000) != 0 {
                match state_atomic.compare_exchange_weak(cur, cur.wrapping_sub(0x1_0000), AcqRel, Relaxed) {
                    Ok(_) => {
                        rwlock_sem_release(lock.add(0x10), 1, base);
                        return;
                    }
                    Err(actual) => {
                        cur = actual;
                        core::hint::spin_loop();
                    }
                }
            }
            return;
        }
        if (cur & 0xff00) != 0 {
            let mut old = state_atomic.load(Relaxed);
            loop {
                match state_atomic.compare_exchange_weak(old, old & 0xffff_00ff, AcqRel, Relaxed) {
                    Ok(_) => break,
                    Err(actual) => {
                        old = actual;
                        core::hint::spin_loop();
                    }
                }
            }
            let readers = (old >> 8) & 0xff;
            if readers != 0 {
                rwlock_sem_release(lock.add(0x08), readers, base);
            }
        }
    }
}

pub extern "win64" fn recomp_rwlock_acquire_read(lock: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x00716e0`.
    unsafe {
        let owner = (lock.add(0x18) as *const u64).read();
        if rwlock_thread_id(base) == owner {
            return;
        }
        let state_atomic = &*(lock as *const AtomicU32);
        let mut state = state_atomic.load(Relaxed);
        loop {
            if (state & 0x01ff_0000) == 0 {
                match state_atomic.compare_exchange_weak(state, state.wrapping_add(1), Acquire, Relaxed) {
                    Ok(_) => return,
                    Err(actual) => {
                        state = actual;
                        core::hint::spin_loop();
                    }
                }
            } else {
                match state_atomic.compare_exchange_weak(state, state.wrapping_add(0x100), Acquire, Relaxed) {
                    Ok(_) => {
                        rwlock_sem_acquire(lock.add(0x08), base);
                        state = state_atomic.load(Relaxed);
                    }
                    Err(actual) => {
                        state = actual;
                        core::hint::spin_loop();
                    }
                }
            }
        }
    }
}

pub extern "win64" fn recomp_rwlock_acquire_write(lock: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x00fd6e0`.
    unsafe {
        let tid = rwlock_thread_id(base);
        if (lock.add(0x18) as *const u64).read() == tid {
            let depth = lock.add(0x20);
            depth.write(depth.read().wrapping_add(1));
            return;
        }
        let state_atomic = &*(lock as *const AtomicU32);
        let mut state = state_atomic.load(Relaxed);
        loop {
            if (state & 0x0100_00ff) == 0 {
                match state_atomic.compare_exchange_weak(state, state | 0x0100_0000, Acquire, Relaxed) {
                    Ok(_) => {
                        lock.add(0x20).write(1);
                        (lock.add(0x18) as *mut u64).write(tid);
                        return;
                    }
                    Err(actual) => {
                        state = actual;
                        core::hint::spin_loop();
                    }
                }
            } else {
                match state_atomic.compare_exchange_weak(state, state.wrapping_add(0x1_0000), Acquire, Relaxed) {
                    Ok(_) => {
                        rwlock_sem_acquire(lock.add(0x10), base);
                        state = state_atomic.load(Relaxed);
                    }
                    Err(actual) => {
                        state = actual;
                        core::hint::spin_loop();
                    }
                }
            }
        }
    }
}

pub extern "win64" fn recomp_rwlock_unlock_read(lock: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x02c59f0`.
    unsafe {
        let owner = (lock.add(0x18) as *const u64).read();
        if rwlock_thread_id(base) == owner {
            return;
        }
        let state_atomic = &*(lock as *const AtomicU32);
        let cur = state_atomic.fetch_sub(1, Release).wrapping_sub(1);
        if (cur & 0xff) != 0 {
            return;
        }
        rwlock_wake_waiters(lock, state_atomic, cur, base);
    }
}

pub extern "win64" fn recomp_rwlock_unlock_write(lock: *mut u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x0465670`.
    unsafe {
        let state_atomic = &*(lock as *const AtomicU32);
        let prev = state_atomic.fetch_and(0xfeff_ffff, Release);
        rwlock_wake_waiters(lock, state_atomic, prev & 0xfeff_ffff, base);
    }
}

// ---------------------------------------------------------------------------
// 8. `D3D12_WaitGfxFlushSyncSignal` (`+0x0037a50`, 808 xrefs).

type FlushWaitObjFn = unsafe extern "win64" fn(*mut u8, u32);

pub extern "win64" fn recomp_wait_gfx_flush_sync(sync_ptr: *mut u32, mode: u8, flag: u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x0037a50`.
    unsafe {
        let tls = current_title_tls_block();
        let thread_idx = tls.add(TLS_GFX_THREAD_IDX_OFFSET).read() as usize;
        let signal_bit = ((thread_idx as u32) << 28).wrapping_add(0x1000_0000);
        let word = &*(sync_ptr as *const AtomicU32);
        let mut cur = word.load(Relaxed);
        if mode != 0 {
            let target = (cur >> 8) & 0xff;
            let mask = (u32::from(flag) << 25) | 0xff;
            loop {
                if target < (cur & mask) {
                    return;
                }
                match word.compare_exchange_weak(cur, cur | signal_bit, AcqRel, Relaxed) {
                    Ok(_) => break,
                    Err(actual) => {
                        cur = actual;
                        core::hint::spin_loop();
                    }
                }
            }
        } else {
            loop {
                if (cur & (1 << 25)) != 0 {
                    return;
                }
                match word.compare_exchange_weak(cur, cur | signal_bit, AcqRel, Relaxed) {
                    Ok(_) => break,
                    Err(actual) => {
                        cur = actual;
                        core::hint::spin_loop();
                    }
                }
            }
        }
        let table = (base + GFX_FLUSH_EVENT_TABLE_RVA) as *const *mut u8;
        let event = table.add(thread_idx).read();
        let wait_obj: FlushWaitObjFn = std::mem::transmute(base + GFX_FLUSH_WAIT_OBJ_RVA);
        wait_obj(event, 1);
    }
}

// ---------------------------------------------------------------------------
// Installation & introspection.

/// Replacement for `SYNC_ReleaseSharedRwLockDirect` (`+0x0323580`, 842 xrefs):
/// direct shared-reader RWLock release with `spin_loop()` backoff on waiter
/// wakeup CAS loops.
pub extern "win64" fn recomp_rwlock_release_shared_direct(rw: *mut u8) {
    // SAFETY: verified instruction-by-instruction against `+0x0323580`.
    unsafe {
        let state_atom = &*(rw as *const AtomicU32);
        let mut cur = state_atom.fetch_sub(1, AcqRel).wrapping_sub(1);
        if (cur & 0xff) != 0 {
            return;
        }
        let base = IMAGE_BASE.load(Relaxed);
        if (cur & 0x00ff_0000) != 0 {
            while (cur & 0x00ff_0000) != 0 {
                match state_atom.compare_exchange_weak(
                    cur,
                    cur.wrapping_sub(0x0001_0000),
                    AcqRel,
                    Relaxed,
                ) {
                    Ok(_) => {
                        rwlock_sem_release(rw.add(0x10), 1, base);
                        return;
                    }
                    Err(actual) => {
                        cur = actual;
                        core::hint::spin_loop();
                    }
                }
            }
            return;
        }
        if (cur & 0x0000_ff00) != 0 {
            let mut s = state_atom.load(Relaxed);
            loop {
                match state_atom.compare_exchange_weak(s, s & 0xffff_00ff, AcqRel, Relaxed) {
                    Ok(_) => break,
                    Err(actual) => {
                        s = actual;
                        core::hint::spin_loop();
                    }
                }
            }
            let n_readers = (s >> 8) & 0xff;
            if n_readers != 0 {
                rwlock_sem_release(rw.add(0x08), n_readers, base);
            }
        }
    }
}

/// Initializes image-base globals used by cross-module callers (e.g. `lookup`,
/// `core_rt`, `stream_gc`) even when `VICTORY_RECOMP_SYNC=0`.
#[cfg(windows)]
pub(crate) fn init_base(base: usize) {
    IMAGE_BASE.store(base, Relaxed);
    INIT_TLS_TID_ADDR.store(base + INIT_TLS_TID_RVA, Relaxed);
    CRIT_SECTION_WAIT_ADDR.store(base + CRIT_SECTION_WAIT_RVA, Relaxed);
    STREAMING_MGR_SLOT.store(base + STREAMING_MGR_PTR_RVA, Relaxed);
}

#[cfg(windows)]
fn cs_futex_requested() -> bool {
    std::env::var("VICTORY_RECOMP_CS_FUTEX")
        .ok()
        .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
}

#[cfg(windows)]
pub(crate) unsafe fn apply(base: usize, size: usize, pool: &mut super::DetourPool) -> usize {
    init_base(base);
    CS_FUTEX_ACTIVE.store(false, Release);

    let cs_targets = [
        FunctionTarget {
            name: "vic_CriticalSectionLock",
            offset: CRIT_SECTION_LOCK_RVA,
            prologue: CRIT_SECTION_LOCK_PROLOGUE,
            replacement: recomp_critical_section_lock as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_UnlockCriticalSection",
            offset: CRIT_SECTION_UNLOCK_RVA,
            prologue: CRIT_SECTION_UNLOCK_PROLOGUE,
            replacement: recomp_critical_section_unlock as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_LockCriticalSectionIfInit",
            offset: CRIT_SECTION_LOCK_IF_INIT_RVA,
            prologue: CRIT_SECTION_LOCK_IF_INIT_PROLOGUE,
            replacement: recomp_critical_section_lock_if_init as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_UnlockCriticalSectionIfInit",
            offset: CRIT_SECTION_UNLOCK_IF_INIT_RVA,
            prologue: CRIT_SECTION_UNLOCK_IF_INIT_PROLOGUE,
            replacement: recomp_critical_section_unlock_if_init as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_TryLockCriticalSection",
            offset: CRIT_SECTION_TRY_LOCK_RVA,
            prologue: CRIT_SECTION_TRY_LOCK_PROLOGUE,
            replacement: recomp_critical_section_try_lock as *const () as usize,
        },
    ];

    let other_targets = [
        FunctionTarget {
            name: "vic_MpmcPriorityPop",
            offset: MPMC_PRIORITY_POP_RVA,
            prologue: MPMC_PRIORITY_POP_PROLOGUE,
            replacement: recomp_mpmc_priority_pop as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_PushMpmcPriorityQueue",
            offset: MPMC_PRIORITY_PUSH_RVA,
            prologue: MPMC_PRIORITY_PUSH_PROLOGUE,
            replacement: recomp_mpmc_priority_push as *const () as usize,
        },
        FunctionTarget {
            name: "vic_MpmcDrainQueue",
            offset: MPMC_DRAIN_QUEUE_RVA,
            prologue: MPMC_DRAIN_QUEUE_PROLOGUE,
            replacement: recomp_mpmc_drain_queue as *const () as usize,
        },
        FunctionTarget {
            name: "vic_MarkStreamingBit",
            offset: MARK_STREAMING_BIT_RVA,
            prologue: MARK_STREAMING_BIT_PROLOGUE,
            replacement: recomp_mark_streaming_bit as *const () as usize,
        },
        FunctionTarget {
            name: "vic_MarkStreamingBitRaw",
            offset: MARK_STREAMING_RAW_RVA,
            prologue: MARK_STREAMING_RAW_PROLOGUE,
            replacement: recomp_mark_streaming_bit_raw as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_AcquireRwLockRead",
            offset: RWLOCK_ACQ_READ_RVA,
            prologue: RWLOCK_ACQ_READ_PROLOGUE,
            replacement: recomp_rwlock_acquire_read as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_AcquireRwLockWrite",
            offset: RWLOCK_ACQ_WRITE_RVA,
            prologue: RWLOCK_ACQ_WRITE_PROLOGUE,
            replacement: recomp_rwlock_acquire_write as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_UnlockRwLockRead",
            offset: RWLOCK_REL_READ_RVA,
            prologue: RWLOCK_REL_READ_PROLOGUE,
            replacement: recomp_rwlock_unlock_read as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_UnlockRwLockWrite",
            offset: RWLOCK_REL_WRITE_RVA,
            prologue: RWLOCK_REL_WRITE_PROLOGUE,
            replacement: recomp_rwlock_unlock_write as *const () as usize,
        },
        FunctionTarget {
            name: "SYNC_ReleaseSharedRwLockDirect",
            offset: RWLOCK_REL_SHARED_DIRECT_RVA,
            prologue: RWLOCK_REL_SHARED_DIRECT_PROLOGUE,
            replacement: recomp_rwlock_release_shared_direct as *const () as usize,
        },
        FunctionTarget {
            name: "D3D12_WaitGfxFlushSyncSignal",
            offset: WAIT_GFX_FLUSH_RVA,
            prologue: WAIT_GFX_FLUSH_PROLOGUE,
            replacement: recomp_wait_gfx_flush_sync as *const () as usize,
        },
    ];

    // SAFETY: delegated to caller; verifies all 5 CS targets before activating futex protocol.
    let all_cs_verified = cs_targets
        .iter()
        .all(|t| unsafe { super::verify_target(base, size, t) } == RecompStatus::Done);
    let want_futex = cs_futex_requested();

    let mut replaced = 0usize;
    let mut cs_installed = 0usize;
    for (is_cs, t) in cs_targets.iter().map(|t| (true, t)).chain(other_targets.iter().map(|t| (false, t))) {
        // SAFETY: delegated to caller (`base..base+size` mapped, no title thread executing yet).
        let status = unsafe { super::install_detour(base, size, pool, t) };
        match status {
            RecompStatus::Done => {
                replaced += 1;
                if is_cs {
                    cs_installed += 1;
                }
                tracing::info!(
                    func = t.name,
                    offset = format_args!("{:#x}", t.offset),
                    "surgical recomp [sync]: replaced"
                );
            }
            RecompStatus::Differs => {
                tracing::warn!(
                    func = t.name,
                    offset = format_args!("{:#x}", t.offset),
                    "surgical recomp [sync]: prologue differs, skipped"
                );
            }
            RecompStatus::Failed(why) => {
                tracing::warn!(
                    func = t.name,
                    offset = format_args!("{:#x}", t.offset),
                    why,
                    "surgical recomp [sync]: detour install failed"
                );
            }
        }
    }
    if want_futex && all_cs_verified && cs_installed == cs_targets.len() {
        CS_FUTEX_ACTIVE.store(true, Release);
    }
    let _ = &STATS;
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;

    static INIT_CALLS: AtomicU32 = AtomicU32::new(0);
    static WAIT_CALLS: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn fake_init_tid() -> u32 {
        INIT_CALLS.fetch_add(1, Relaxed);
        0x42
    }

    unsafe extern "win64" fn fake_slow_wait(lock: *mut u8, tid: u32, _state: u64) -> u8 {
        WAIT_CALLS.fetch_add(1, Relaxed);
        // Simulate acquiring the lock inside the OS wait helper.
        unsafe {
            (&*(lock as *const AtomicU64)).store(((tid as u64) << 32) | 1, Release);
            (lock.add(0x10) as *mut u32).write(1);
        }
        1
    }

    #[test]
    fn critical_section_lock_covers_lazy_tid_reentrant_ttas_and_slow_wait() {
        INIT_CALLS.store(0, Relaxed);
        WAIT_CALLS.store(0, Relaxed);

        let mut lock_words = [0u64; 5];
        let lock = lock_words.as_mut_ptr() as *mut u8;
        let mut tid_slot: u32 = u32::MAX;
        unsafe {
            (lock as *mut u64).write(UNLOCKED_STATE);
            (lock.add(0x1c) as *mut u32).write(4);

            // First acquire: initializes lazy TID and acquires via TTAS CAS.
            critical_section_lock_inner(lock, &mut tid_slot, || fake_init_tid, || fake_slow_wait);
            assert_eq!(tid_slot, 0x42);
            assert_eq!(INIT_CALLS.load(Relaxed), 1);
            assert_eq!(WAIT_CALLS.load(Relaxed), 0);
            assert_eq!((lock as *const u64).read(), (0x42u64 << 32) | 1);
            assert_eq!((lock.add(0x10) as *const u32).read(), 1);

            // Reentrant acquire: increments recursion depth without CAS or wait.
            critical_section_lock_inner(lock, &mut tid_slot, || fake_init_tid, || fake_slow_wait);
            assert_eq!((lock.add(0x10) as *const u32).read(), 2);
            assert_eq!(WAIT_CALLS.load(Relaxed), 0);

            // Held by another thread (TID 0x99): exhausts spin budget and calls slow_wait.
            (lock as *mut u64).write((0x99u64 << 32) | 1);
            (lock.add(0x10) as *mut u32).write(1);
            critical_section_lock_inner(lock, &mut tid_slot, || fake_init_tid, || fake_slow_wait);
            assert_eq!(WAIT_CALLS.load(Relaxed), 1);
            assert_eq!((lock as *const u64).read(), (0x42u64 << 32) | 1);
            assert_eq!((lock.add(0x10) as *const u32).read(), 1);
        }
    }

    #[test]
    fn mpmc_priority_pop_pops_highest_nonempty_priority_and_updates_seq() {
        let mut rings = vec![0u8; 2 * MPMC_RING_STRIDE];
        // Ring 0 has one ready item at slot 0: head=1, tail=0, seq[0]=1, val[0]=0x1234_5678.
        // Ring 1 is empty: head=5, tail=5.
        unsafe {
            let r0 = rings.as_mut_ptr();
            (r0 as *mut u32).write(1); // head
            (r0.add(0x04) as *mut u32).write(0); // tail
            (r0.add(0x08) as *mut u32).write(1); // seq[0] = tail + 1
            (r0.add(0x2008) as *mut usize).write(0x1234_5678);

            let r1 = rings.as_mut_ptr().add(MPMC_RING_STRIDE);
            (r1 as *mut u32).write(5);
            (r1.add(0x04) as *mut u32).write(5);

            let mut pool_words = [0u64; 4];
            let pool = pool_words.as_mut_ptr() as *mut u8;
            (pool.add(0x08) as *mut *mut u8).write(rings.as_mut_ptr());
            (pool.add(0x18) as *mut i32).write(1);

            let got = recomp_mpmc_priority_pop(pool);
            assert_eq!(got, 0x1234_5678);
            assert_eq!((r0.add(0x04) as *const u32).read(), 1);
            assert_eq!((r0.add(0x08) as *const u32).read(), MPMC_RING_CAP);

            // Second pop finds both rings empty.
            assert_eq!(recomp_mpmc_priority_pop(pool), 0);
        }
    }

    #[test]
    fn mark_streaming_bit_matches_magic_mod_503_and_sentinel() {
        let mut mgr = vec![0u8; 0x10_0000];
        let mut bitset = vec![0u32; 4096];
        let mut sentinel_buf = vec![0u8; 0x10_5000];

        // Pick idx = 503 * 37 + 19 = 18630 -> q = 37, rem = 19, word = 1, bit = 5.
        let idx: u32 = 503 * 37 + 19;
        unsafe {
            (mgr.as_mut_ptr().add(19 * 160 + 0x58) as *mut *mut u32).write(bitset.as_mut_ptr());
            (mgr.as_mut_ptr().add(0x7678) as *mut *mut u8).write(sentinel_buf.as_mut_ptr());

            mark_streaming_bit_raw_inner(mgr.as_ptr(), idx);
            assert_eq!(bitset[1], 1u32 << 5);

            // Calling again hits the read-only fast path and keeps bit set.
            mark_streaming_bit_raw_inner(mgr.as_ptr(), idx);
            assert_eq!(bitset[1], 1u32 << 5);

            // Sentinel id 0x0fff_ffff sets bit 0x4000 at [base + 0x104948].
            mark_streaming_bit_raw_inner(mgr.as_ptr(), 0xffff_ffff);
            assert_eq!((sentinel_buf.as_ptr().add(0x10_4948) as *const u32).read(), 0x4000);
        }
    }

    static DRAINED: AtomicU32 = AtomicU32::new(0);
    unsafe extern "win64" fn count_drained(_item: *mut u8) {
        DRAINED.fetch_add(1, Relaxed);
    }

    #[test]
    fn mpmc_drain_queue_drains_items_and_filters_state_1_to_3() {
        DRAINED.store(0, Relaxed);
        let mut item0 = vec![0u8; 0x200];
        let mut item1 = vec![0u8; 0x200];
        item0[0x1c6] = 2; // within 1..=3 -> calls handler
        item1[0x1c6] = 0; // outside 1..=3 -> skipped

        let mut seqs = [1u32, 2u32, 0u32, 0u32];
        let vals = [item0.as_mut_ptr(), item1.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut()];
        let mut q_words = [0u64; 10];
        let q = q_words.as_mut_ptr() as *mut u8;
        unsafe {
            (q.add(0x28) as *mut u32).write(4); // cap
            (q.add(0x2c) as *mut u32).write(0); // tail
            (q.add(0x30) as *mut u32).write(2); // head
            (q.add(0x38) as *mut *mut u32).write(seqs.as_mut_ptr());
            (q.add(0x40) as *mut *const *mut u8).write(vals.as_ptr());

            mpmc_drain_queue_inner(q, count_drained);

            assert_eq!(*q.add(0x11), 1);
            assert_eq!((q.add(0x2c) as *const u32).read(), 2);
            assert_eq!(seqs[0], 4);
            assert_eq!(seqs[1], 5);
            assert_eq!(DRAINED.load(Relaxed), 1);
        }
    }

    #[test]
    fn critical_section_futex_uncontended_reentrant_trylock_and_null_guard() {
        INIT_CALLS.store(0, Relaxed);
        let mut lock_words = [0u64; 5];
        let lock = lock_words.as_mut_ptr() as *mut u8;
        let mut tid_slot: u32 = u32::MAX;
        let mut waits = 0u32;
        let mut wakes = 0u32;

        unsafe {
            // Null-guarded zero state returns immediately without reading or initializing TLS TID.
            critical_section_lock_if_init_inner(
                lock,
                &mut tid_slot,
                true,
                CS_IF_INIT_SPIN_LIMIT,
                || fake_init_tid,
                || fake_slow_wait,
                |_, _| waits += 1,
            );
            assert_eq!(tid_slot, u32::MAX);
            assert_eq!(INIT_CALLS.load(Relaxed), 0);
            assert_eq!(waits, 0);
            assert_eq!((lock as *const u64).read(), 0);
            critical_section_unlock_if_init_inner(lock, true, || load_crit_wake(), |_| wakes += 1);
            assert_eq!(wakes, 0);
            assert_eq!((lock as *const u64).read(), 0);

            // Initialize as RAGE constructor does (`0xffff_ffff_0000_0000`).
            (lock as *mut u64).write(UNLOCKED_STATE);
            (lock.add(0x1c) as *mut u32).write(1000);

            // Uncontended acquire initializes TID and sets LOCKED_BIT + depth=1.
            critical_section_lock_futex_inner(
                lock,
                &mut tid_slot,
                || 1000,
                || fake_init_tid,
                |_, _| waits += 1,
            );
            assert_eq!(tid_slot, 0x42);
            assert_eq!(INIT_CALLS.load(Relaxed), 1);
            assert_eq!((lock as *const u64).read(), (0x42u64 << 32) | CS_LOCKED_BIT);
            assert_eq!((lock.add(0x10) as *const u32).read(), 1);

            // Reentrant acquire & reentrant try_lock bump depth.
            critical_section_lock_if_init_inner(
                lock,
                &mut tid_slot,
                true,
                CS_IF_INIT_SPIN_LIMIT,
                || fake_init_tid,
                || fake_slow_wait,
                |_, _| waits += 1,
            );
            assert_eq!(critical_section_try_lock_inner(lock, &mut tid_slot, true, || fake_init_tid), 1);
            assert_eq!((lock.add(0x10) as *const u32).read(), 3);

            // Nested unlocks return cleanly to UNLOCKED_STATE with zero wakes.
            critical_section_unlock_if_init_inner(lock, true, || load_crit_wake(), |_| wakes += 1);
            assert_eq!((lock.add(0x10) as *const u32).read(), 2);
            critical_section_unlock_futex_inner(lock, |_| wakes += 1);
            assert_eq!((lock.add(0x10) as *const u32).read(), 1);
            critical_section_unlock_futex_inner(lock, |_| wakes += 1);
            assert_eq!((lock.add(0x10) as *const u32).read(), 0);
            assert_eq!((lock as *const u64).read(), UNLOCKED_STATE);
            assert_eq!(waits, 0);
            assert_eq!(wakes, 0);

            // try_lock fails when held by another thread, and succeeds when unlocked even with waiters > 0.
            (lock as *mut u64).write((0x99u64 << 32) | (2 * CS_WAITER_INC) | CS_LOCKED_BIT);
            assert_eq!(critical_section_try_lock_inner(lock, &mut tid_slot, true, || fake_init_tid), 0);

            (lock as *mut u64).write(UNLOCKED_STATE | (2 * CS_WAITER_INC));
            assert_eq!(critical_section_try_lock_inner(lock, &mut tid_slot, true, || fake_init_tid), 1);
            assert_eq!((lock as *const u64).read(), (0x42u64 << 32) | (2 * CS_WAITER_INC) | CS_LOCKED_BIT);
            assert_eq!((lock.add(0x10) as *const u32).read(), 1);
            critical_section_unlock_futex_inner(lock, |_| wakes += 1);
            assert_eq!((lock as *const u64).read(), UNLOCKED_STATE | (2 * CS_WAITER_INC));
            assert_eq!(wakes, 1);
        }
    }

    #[test]
    fn critical_section_futex_barges_past_waiters_preserving_count_and_waking() {
        let mut lock_words = [0u64; 5];
        let lock = lock_words.as_mut_ptr() as *mut u8;
        let mut tid_slot: u32 = 0x55;
        let mut waits = 0u32;
        let mut wakes = 0u32;

        unsafe {
            (lock as *mut u64).write(UNLOCKED_STATE | (2 * CS_WAITER_INC));
            critical_section_lock_futex_inner(
                lock,
                &mut tid_slot,
                || 256,
                || fake_init_tid,
                |_, _| waits += 1,
            );
            assert_eq!(waits, 0);
            assert_eq!((lock as *const u64).read(), (0x55u64 << 32) | (2 * CS_WAITER_INC) | CS_LOCKED_BIT);
            assert_eq!((lock.add(0x10) as *const u32).read(), 1);

            critical_section_unlock_futex_inner(lock, |_| wakes += 1);
            assert_eq!(wakes, 1);
            assert_eq!((lock as *const u64).read(), UNLOCKED_STATE | (2 * CS_WAITER_INC));
            assert_eq!((lock.add(0x10) as *const u32).read(), 0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn critical_section_futex_multithreaded_stress_16_threads() {
        use std::cell::UnsafeCell;
        use std::sync::Arc;

        struct SharedState {
            lock_words: UnsafeCell<[u64; 5]>,
            counter: UnsafeCell<u64>,
            active: AtomicU32,
        }

        // SAFETY: `lock_words` accesses are atomic on `[+0x00]` or mutually excluded under the lock;
        // `counter` is accessed exclusively while holding the lock.
        unsafe impl Send for SharedState {}
        // SAFETY: as above.
        unsafe impl Sync for SharedState {}

        const THREADS: usize = 16;
        const ITERS: usize = 15_000;

        for spin_budget in [1000u32, 0u32] {
            let shared = Arc::new(SharedState {
                lock_words: UnsafeCell::new([UNLOCKED_STATE, 0, 0, ((spin_budget as u64) << 32), 0]),
                counter: UnsafeCell::new(0),
                active: AtomicU32::new(0),
            });

            std::thread::scope(|s| {
                for t_idx in 0..THREADS {
                    let st = Arc::clone(&shared);
                    s.spawn(move || {
                        let lock = st.lock_words.get() as *mut u8;
                        let mut tid_slot: u32 = (t_idx + 1) as u32;
                        for iter in 0..ITERS {
                            // SAFETY: each thread uses a unique non-u32::MAX `tid_slot` and valid `lock`.
                            unsafe {
                                let nested = match (iter + t_idx) % 4 {
                                    0 | 2 => {
                                        critical_section_lock_futex_inner(
                                            lock,
                                            &mut tid_slot,
                                            || spin_budget,
                                            || fake_init_tid,
                                            |ptr, exp| futex_wait_u64(ptr, exp),
                                        );
                                        false
                                    }
                                    1 => {
                                        critical_section_lock_if_init_inner(
                                            lock,
                                            &mut tid_slot,
                                            true,
                                            spin_budget,
                                            || fake_init_tid,
                                            || fake_slow_wait,
                                            |ptr, exp| futex_wait_u64(ptr, exp),
                                        );
                                        assert_eq!(st.active.load(Acquire), 0);
                                        critical_section_lock_futex_inner(
                                            lock,
                                            &mut tid_slot,
                                            || spin_budget,
                                            || fake_init_tid,
                                            |ptr, exp| futex_wait_u64(ptr, exp),
                                        );
                                        assert_eq!((lock.add(0x10) as *const u32).read(), 2);
                                        true
                                    }
                                    _ => {
                                        if critical_section_try_lock_inner(lock, &mut tid_slot, true, || fake_init_tid) == 1 {
                                            assert_eq!(st.active.load(Acquire), 0);
                                            assert_eq!(
                                                critical_section_try_lock_inner(lock, &mut tid_slot, true, || fake_init_tid),
                                                1
                                            );
                                            assert_eq!((lock.add(0x10) as *const u32).read(), 2);
                                            true
                                        } else {
                                            critical_section_lock_futex_inner(
                                                lock,
                                                &mut tid_slot,
                                                || spin_budget,
                                                || fake_init_tid,
                                                |ptr, exp| futex_wait_u64(ptr, exp),
                                            );
                                            false
                                        }
                                    }
                                };

                                assert_eq!(st.active.fetch_add(1, AcqRel), 0);
                                *st.counter.get() += 1;
                                if iter & 127 == 0 {
                                    std::thread::yield_now();
                                }
                                assert_eq!(st.active.fetch_sub(1, AcqRel), 1);

                                if nested {
                                    critical_section_unlock_futex_inner(lock, |ptr| futex_wake_one(ptr));
                                    assert_eq!((lock.add(0x10) as *const u32).read(), 1);
                                }
                                critical_section_unlock_if_init_inner(
                                    lock,
                                    true,
                                    || load_crit_wake(),
                                    |ptr| futex_wake_one(ptr),
                                );
                            }
                        }
                    });
                }
            });

            // SAFETY: all scoped worker threads have joined; exclusive access to `shared`.
            unsafe {
                let lock = shared.lock_words.get() as *const u8;
                assert_eq!(*shared.counter.get(), (THREADS * ITERS) as u64);
                assert_eq!(shared.active.load(Acquire), 0);
                assert_eq!((lock as *const u64).read(), UNLOCKED_STATE);
                assert_eq!((lock.add(0x10) as *const u32).read(), 0);
            }
        }
    }
}
