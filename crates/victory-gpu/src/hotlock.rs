//! Opt-in hot-page locking (`VICTORY_LOCK_HOT=1`): pins a bounded budget of
//! the big blocks we allocate ourselves (`crate::bigalloc`: `VirtualAlloc`
//! blocks of 1 MiB and more) into physical memory, so the pages a run keeps
//! reading and writing are not faulted in again after a trim or a working-set
//! sweep. Off unless asked for: the switch is read once, at the first big
//! block (no allocation), and from then on [`allocated`] and [`freeing`] see
//! the cached plan and make no system call, so the allocator then behaves
//! exactly as before.
//!
//! The quota comes first: Windows lets a process lock only about its minimum
//! working set's worth of pages, so [`raise_quota`] raises the working-set
//! minimum (and the maximum, when it is below it) past the byte cap before
//! the first `VirtualLock`, keeping whatever hard/soft flags the process had.
//! The raise follows the documented contract of `SetProcessWorkingSetSizeEx`
//! (Microsoft Learn): the minimum must be positive and no larger than the
//! maximum, and the maximum must be *less than the system-wide maximum* —
//! "the number of available pages minus 512 pages". A game reports its own
//! maximum as an enormous value, and passing that back is refused with
//! `ERROR_INVALID_PARAMETER` (87), so the maximum is clamped to the documented
//! bound. Raising either bound above its current value also needs
//! `SeIncreaseWorkingSetPrivilege`, so the token is asked to enable it first.
//! A refused flags word is tried once more with `flags = 0` (both limits
//! soft); a failure still leaves the run as it was, reports the exact error
//! code, and the switch then locks nothing.
//!
//! The bounds: at most 512 MiB (`VICTORY_LOCK_HOT_MAX_MB`, 0-4096; 0 turns
//! the whole thing off), only blocks of at least 4 MiB
//! (`VICTORY_LOCK_HOT_MIN_KB`, 1024-262144), at most [`PLACES`] ranges at
//! once, and only while the PC keeps 1 GiB of free physical memory and page
//! file above what would be locked. A lock that would take free memory below
//! that floor is refused and counted, never attempted.
//!
//! What is locked, and what is not: a block is locked when the big-block
//! allocator makes it ([`allocated`]) and unlocked when that allocator really
//! gives it back, just before `VirtualFree` ([`freeing`]). A block kept for
//! reuse (`VICTORY_BIG_KEEP`) keeps its pages and is not counted or locked
//! twice when it is reused. Memory that is not a private `VirtualAlloc` block
//! of ours is never locked: the title's own memory (it is not ours to pin and
//! its pages are mapped by the title's own calls), D3D12 resources and their
//! CPU mappings (the shadow's host copies, windows of title memory, staging
//! buffers), mapped file views, and every allocation under 1 MiB (mimalloc /
//! the process heap). Those are the remaining candidates for a later slice.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The byte cap while `VICTORY_LOCK_HOT_MAX_MB` is unset, in MiB.
const DEFAULT_MAX_MIB: u64 = 512;
/// The smallest block worth locking while `VICTORY_LOCK_HOT_MIN_KB` is unset.
const DEFAULT_MIN_KIB: u64 = 4096;
/// Free physical memory and page file kept above what is locked: a lock that
/// would take the PC below this is refused (never attempted).
const FREE_FLOOR: u64 = 1 << 30;
/// The working-set minimum is raised at least this far above the cap.
const QUOTA_SLACK: u64 = 16 << 20;
/// No working-set minimum is raised above this.
const QUOTA_MOST: u64 = 8 << 30;
/// Ranges that can be locked at once.
const PLACES: usize = 256;

/// What the switches ask for: the byte cap and the smallest block worth
/// locking. `max_bytes == 0`: off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) max_bytes: u64,
    pub(crate) min_block: usize,
}

impl Plan {
    const OFF: Plan = Plan {
        max_bytes: 0,
        min_block: 0,
    };
}

/// The plan the switches give, read once (no allocation: this runs inside the
/// global allocator, on the first big block's thread).
fn plan() -> &'static Plan {
    static PLAN: OnceLock<Plan> = OnceLock::new();
    PLAN.get_or_init(|| {
        if !env_is_on("VICTORY_LOCK_HOT") {
            return Plan::OFF;
        }
        let max_mib = env_number("VICTORY_LOCK_HOT_MAX_MB")
            .unwrap_or(DEFAULT_MAX_MIB)
            .min(4096);
        let min_kib = env_number("VICTORY_LOCK_HOT_MIN_KB")
            .unwrap_or(DEFAULT_MIN_KIB)
            .clamp(1024, 262144);
        Plan {
            max_bytes: max_mib << 20,
            min_block: (min_kib << 10) as usize,
        }
    })
}

/// A variable's value read into a stack buffer: no allocation (see [`plan`]).
struct EnvValue {
    text: [u16; 128],
    len: usize,
}

impl EnvValue {
    /// The value as a decimal number, with spaces trimmed; `None` for
    /// anything else (including empty).
    fn as_u64(&self) -> Option<u64> {
        let space = u16::from(b' ');
        let mut from = 0;
        while from < self.len && self.text[from] == space {
            from += 1;
        }
        let mut to = self.len;
        while to > from && self.text[to - 1] == space {
            to -= 1;
        }
        if from == to {
            return None;
        }
        let mut number = 0u64;
        for &unit in &self.text[from..to] {
            let digit = unit.checked_sub(u16::from(b'0'))?;
            if digit > 9 {
                return None;
            }
            number = number.checked_mul(10)?.checked_add(u64::from(digit))?;
        }
        Some(number)
    }
}

/// The value of `name`, without allocating; `None` when unset or longer than
/// the buffer (the names here are ours and short).
fn env_value(name: &str) -> Option<EnvValue> {
    use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
    debug_assert!(name.len() < 64, "environment names here are short");
    let mut wide = [0u16; 64];
    for (to, from) in wide.iter_mut().zip(name.encode_utf16()) {
        *to = from;
    }
    let mut text = [0u16; 128];
    // SAFETY: a terminated name and a buffer of the size given.
    let n = unsafe { GetEnvironmentVariableW(wide.as_ptr(), text.as_mut_ptr(), text.len() as u32) };
    if n == 0 || n as usize > text.len() {
        return None;
    }
    Some(EnvValue {
        text,
        len: n as usize - 1,
    })
}

/// Whether `name` is set and is not `0`: the meaning every `VICTORY_*` switch
/// has (`crate::switch`).
fn env_is_on(name: &str) -> bool {
    env_value(name).is_some_and(|value| !(value.len == 1 && value.text[0] == u16::from(b'0')))
}

/// A decimal number in `name`, if set and readable.
fn env_number(name: &str) -> Option<u64> {
    env_value(name)?.as_u64()
}

/// The system's page size.
fn page_size() -> usize {
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    static SIZE: OnceLock<usize> = OnceLock::new();
    *SIZE.get_or_init(|| {
        // SAFETY: plain data the call fills in.
        let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: a pointer to the sized structure above.
        unsafe { GetSystemInfo(&mut info) };
        (info.dwPageSize as usize).max(4096)
    })
}

/// `size` rounded up to whole pages: what `VirtualLock` takes.
fn round_up_page(size: usize) -> usize {
    let page = page_size();
    size.div_ceil(page) * page
}

/// The PC's free physical memory and free page file, in bytes (0, 0 when the
/// question fails: then nothing is locked).
fn free_memory() -> (u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a pointer to the sized structure above.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return (0, 0);
    }
    (status.ullAvailPhys, status.ullAvailPageFile)
}

/// The process's page fault count.
fn last_error() -> u32 {
    // SAFETY: a plain thread-local query.
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

/// The working-set bounds the process has now, and their flags.
fn current_quota() -> (u64, u64, u32) {
    use windows_sys::Win32::System::Memory::GetProcessWorkingSetSizeEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let (mut min, mut max, mut flags) = (0usize, 0usize, 0u32);
    // SAFETY: our own process and out pointers of the right types.
    let ok =
        unsafe { GetProcessWorkingSetSizeEx(GetCurrentProcess(), &mut min, &mut max, &mut flags) };
    if ok == 0 {
        (0, 0, 0)
    } else {
        (min as u64, max as u64, flags)
    }
}

/// What a raise left: the bounds asked for, the flags word it took with, and
/// the process's own flags when those were refused first (then the raise is
/// soft limits, `flags = 0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Quota {
    pub(crate) min: u64,
    pub(crate) max: u64,
    pub(crate) flags: u32,
    pub(crate) refused: Option<u32>,
}

/// Why a raise did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuotaError {
    /// The PC's free memory or page file is inside [`FREE_FLOOR`].
    Tight,
    /// `SetProcessWorkingSetSizeEx` refused (error code).
    Api(u32),
}

/// The working-set minimum and maximum to raise past `cap` for it, or `None`
/// when the PC's free memory and page file leave no room above the floor.
///
/// Pure: the tests below pin down the bounds.
fn quota_target(
    current_min: u64,
    current_max: u64,
    cap: u64,
    avail_phys: u64,
    avail_pagefile: u64,
    page: u64,
) -> Option<(u64, u64)> {
    if cap == 0
        || page == 0
        || avail_phys < cap.saturating_add(FREE_FLOOR)
        || avail_pagefile < FREE_FLOOR
    {
        return None;
    }
    let pages = avail_phys / page;
    if pages <= 513 {
        return None;
    }
    // Documented contract of `SetProcessWorkingSetSizeEx`: the maximum must be
    // less than the system-wide maximum, "the number of available pages minus
    // 512 pages". A game reports its own maximum as an enormous value (often
    // beyond physical RAM) and handing that value straight back is refused with
    // `ERROR_INVALID_PARAMETER` (87) even when the flags are accepted.
    let system_max = pages.saturating_sub(513).saturating_mul(page);
    // The minimum must be positive and no larger than the maximum.
    let min = current_min
        .max(cap.saturating_add(QUOTA_SLACK))
        .min(QUOTA_MOST)
        .min(system_max);
    if min == 0 {
        return None;
    }
    let max = current_max.max(min).min(system_max).max(min);
    Some((min, max))
}

/// Enables `SeIncreaseWorkingSetPrivilege` in this process's token: the
/// documented requirement when either working-set bound is raised above its
/// current value. All users generally hold it, but a token may carry it
/// disabled. A refusal is not fatal: a small raise can still be accepted.
fn enable_working_set_privilege() -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, LUID};
    use windows_sys::Win32::Security::LUID_AND_ATTRIBUTES;
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, SE_INC_WORKING_SET_NAME,
        SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = std::ptr::null_mut();
    // SAFETY: our own process; `token` is a valid out-handle on success.
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    } == 0
    {
        return Some(last_error());
    }
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: a wide privilege name constant and an out LUID.
    if unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_INC_WORKING_SET_NAME, &mut luid) } == 0 {
        // SAFETY: the token opened above.
        unsafe { CloseHandle(token) };
        return Some(last_error());
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // A partial success is reported through the last error, and a successful
    // call leaves the last error untouched: clear it first so a stale code from
    // some earlier call cannot look like a failed assignment.
    // SAFETY: a plain thread-local write, as Win32 documents for this pattern.
    unsafe { windows_sys::Win32::Foundation::SetLastError(0) };
    // SAFETY: the token above and a one-entry privilege list.
    let adjusted = unsafe {
        AdjustTokenPrivileges(
            token,
            0,
            &privileges,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // A partial success is reported through the last error: not all assigned.
    let error = last_error();
    tracing::debug!(
        adjusted,
        error,
        "hot-page locking: asked to enable SeIncreaseWorkingSetPrivilege"
    );
    // SAFETY: the token opened above.
    unsafe { CloseHandle(token) };
    if adjusted != 0 && error == ERROR_SUCCESS {
        return None;
    }
    Some(if error == ERROR_SUCCESS { 0 } else { error })
}

/// A short hint for a refused `SetProcessWorkingSetSizeEx` error code.
fn api_hint(code: u32) -> &'static str {
    match code {
        5 => "ERROR_ACCESS_DENIED: no PROCESS_SET_QUOTA right on this handle",
        87 => {
            "ERROR_INVALID_PARAMETER: a bound is outside the documented range (min <= max, and max              below the available pages minus 512 pages)"
        }
        1314 => "ERROR_PRIVILEGE_NOT_HELD: SeIncreaseWorkingSetPrivilege could not be enabled",
        _ => "unexpected error",
    }
}

/// The flags a refused raise is tried again with: zero, both working-set
/// limits soft. `None` when the refused flags were zero already: there is
/// nothing to change, and the failure is the API's own.
///
/// Windows refuses some flags words a process reports for itself: a live run
/// here reported `0xA` (`QUOTA_LIMITS_HARDWS_MIN_DISABLE |
/// QUOTA_LIMITS_HARDWS_MAX_DISABLE`, i.e. both limits soft) and answered
/// `SetProcessWorkingSetSizeEx` with `ERROR_INVALID_PARAMETER` (87), while the
/// same bounds with `flags = 0` were taken.
fn retry_flags(refused: u32) -> Option<u32> {
    (refused != 0).then_some(0)
}

/// Raises the working-set bounds through `set` (minimum, maximum, flags): the
/// process's own flags word first, then — when that is refused and the flags
/// were not zero — once more with [`retry_flags`]. Pure, so the retry decision
/// is tested with a made-up `set` (the tests below); answers what the raise
/// took with, or the first refusal's error when neither call was taken.
fn raise_flags_with(
    mut set: impl FnMut(usize, usize, u32) -> Result<(), u32>,
    mut plain: impl FnMut(usize, usize) -> Result<(), u32>,
    min: u64,
    max: u64,
    flags: u32,
) -> Result<Quota, u32> {
    match set(min as usize, max as usize, flags) {
        Ok(()) => Ok(Quota {
            min,
            max,
            flags,
            refused: None,
        }),
        Err(first) => match retry_flags(flags) {
            Some(soft) => match set(min as usize, max as usize, soft) {
                Ok(()) => Ok(Quota {
                    min,
                    max,
                    flags: soft,
                    refused: Some(flags),
                }),
                Err(_) => match plain(min as usize, max as usize) {
                    Ok(()) => Ok(Quota {
                        min,
                        max,
                        flags: soft,
                        refused: Some(flags),
                    }),
                    Err(_) => Err(first),
                },
            },
            None => match plain(min as usize, max as usize) {
                Ok(()) => Ok(Quota {
                    min,
                    max,
                    flags,
                    refused: None,
                }),
                Err(_) => Err(first),
            },
        },
    }
}

/// Raises the working-set minimum (and maximum, when it is below it) past
/// `cap`: what `VirtualLock` counts its locked pages against.
fn raise_quota(cap: u64) -> Result<Quota, QuotaError> {
    use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // Documented requirement when a bound rises above its current value; not
    // fatal when refused (a small raise can still be inside the quota).
    let privilege_error = enable_working_set_privilege();
    let privileged = privilege_error.is_none();
    if let Some(error) = privilege_error {
        tracing::info!(
            error,
            "hot-page locking: enabling SeIncreaseWorkingSetPrivilege failed"
        );
    }
    let (current_min, current_max, flags) = current_quota();
    let (avail_phys, avail_pagefile) = free_memory();
    let page = page_size() as u64;
    let Some((min, max)) = quota_target(
        current_min,
        current_max,
        cap,
        avail_phys,
        avail_pagefile,
        page,
    ) else {
        return Err(QuotaError::Tight);
    };
    raise_flags_with(
        |min, max, flags| {
            // SAFETY: our own process, sizes in bytes, `flags` a working-set
            // flags word.
            let raised =
                unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), min, max, flags) };
            if raised != 0 {
                Ok(())
            } else {
                let error = last_error();
                Err(error)
            }
        },
        |min, max| {
            // SAFETY: our own process and sizes in bytes; this is the older
            // function documented to set the same bounds without a flags word.
            let raised = unsafe {
                SetProcessWorkingSetSize(GetCurrentProcess(), min as usize, max as usize)
            };
            if raised != 0 {
                Ok(())
            } else {
                let error = last_error();
                Err(error)
            }
        },
        min,
        max,
        flags,
    )
    .map_err(QuotaError::Api)
}

/// What happened to one block: the answer of [`decide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    Lock,
    Off,
    TooSmall,
    OverCap,
    LowMemory,
    Full,
    LockFailed,
}

/// Whether a block of `len` bytes (page rounded) may be locked now: the whole
/// policy, pure, so the bounds are tested without touching the OS.
fn decide(
    plan: Plan,
    len: usize,
    locked: u64,
    ranges: usize,
    avail_phys: u64,
    avail_pagefile: u64,
) -> Decision {
    if plan.max_bytes == 0 {
        return Decision::Off;
    }
    let len = len as u64;
    if len < plan.min_block as u64 {
        return Decision::TooSmall;
    }
    if len > plan.max_bytes.saturating_sub(locked) {
        return Decision::OverCap;
    }
    if ranges >= PLACES {
        return Decision::Full;
    }
    if avail_phys < locked.saturating_add(len).saturating_add(FREE_FLOOR) {
        return Decision::LowMemory;
    }
    if avail_pagefile < FREE_FLOOR {
        return Decision::LowMemory;
    }
    Decision::Lock
}

/// The ranges locked now: their start and page-rounded length (start 0: a
/// free place).
struct Locked {
    ranges: [(usize, usize); PLACES],
    count: usize,
}

impl Locked {
    const fn new() -> Locked {
        Locked {
            ranges: [(0, 0); PLACES],
            count: 0,
        }
    }

    fn find(&self, at: usize) -> Option<usize> {
        self.ranges.iter().position(|&(start, _)| start == at)
    }

    /// Records a range; `false` when it was already there or there is no
    /// place left (nothing is changed then).
    fn insert(&mut self, at: usize, len: usize) -> bool {
        if at == 0 || self.find(at).is_some() {
            return false;
        }
        let Some(place) = self.ranges.iter().position(|&(start, _)| start == 0) else {
            return false;
        };
        self.ranges[place] = (at, len);
        self.count += 1;
        true
    }

    /// Takes a range out; its length, or `None` when it was not there.
    fn remove(&mut self, at: usize) -> Option<usize> {
        let place = self.find(at)?;
        let (_, len) = std::mem::take(&mut self.ranges[place]);
        self.count -= 1;
        Some(len)
    }
}

/// Bytes and blocks locked now, blocks refused (cap, free memory, places,
/// `VirtualLock`), blocks too small to be worth it.
static LOCKED_BYTES: AtomicU64 = AtomicU64::new(0);
static LOCKED_BLOCKS: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// Set while the one summary line is written: a big allocation it makes is
/// not locked (it would log from inside the allocator again).
static LOGGING: AtomicBool = AtomicBool::new(false);

static LOCKED: Mutex<Locked> = Mutex::new(Locked::new());

fn held() -> MutexGuard<'static, Locked> {
    LOCKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the planner decided, and why when it refused.
struct Init {
    usable: bool,
    plan: Plan,
    quota: Option<Quota>,
    why: String,
}

impl Init {
    const OFF: Init = Init {
        usable: false,
        plan: Plan::OFF,
        quota: None,
        why: String::new(),
    };
}

fn build_init() -> Init {
    let plan = *plan();
    if plan.max_bytes == 0 {
        return Init::OFF;
    }
    match raise_quota(plan.max_bytes) {
        Ok(quota) => Init {
            usable: true,
            plan,
            quota: Some(quota),
            why: String::new(),
        },
        Err(QuotaError::Tight) => Init {
            usable: false,
            plan,
            quota: None,
            why: "the PC's free physical memory or page file is inside the floor".to_owned(),
        },
        Err(QuotaError::Api(code)) => Init {
            usable: false,
            plan,
            quota: None,
            why: format!(
                "the working-set quota raise failed: error {code} ({})",
                api_hint(code)
            ),
        },
    }
}

fn init() -> &'static Init {
    static INIT: OnceLock<Init> = OnceLock::new();
    if let Some(done) = INIT.get() {
        return done;
    }
    let fresh = build_init();
    let done = match INIT.set(fresh) {
        Ok(()) => INIT.get().expect("set just above"),
        Err(_) => INIT.get().expect("set by another thread"),
    };
    say_once(done);
    done
}

/// The one summary line: what the switch settled on, before any block is
/// locked. Off stays silent, as before.
fn say_once(done: &'static Init) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        if done.plan.max_bytes == 0 {
            return;
        }
        LOGGING.store(true, Relaxed);
        match done.quota {
            // The process's own flags were refused and soft limits were taken:
            // say so, so an A/B can tell the two paths apart.
            Some(Quota { min, max, refused: Some(refused), .. }) => tracing::info!(
                "hot-page locking on (VICTORY_LOCK_HOT): up to {} MiB of our own big blocks (of {} KiB and \
                 more) locked, at most {} ranges, working set {}..{} MiB (soft limits: the process's own \
                 quota flags {:#x} were refused); A/B owed: compare page faults a second and per-spot \
                 gt50/gt100/max_ms at the same route (VICTORY_BENCH)",
                done.plan.max_bytes >> 20,
                done.plan.min_block >> 10,
                PLACES,
                min >> 20,
                max >> 20,
                refused,
            ),
            Some(Quota { min, max, .. }) => tracing::info!(
                "hot-page locking on (VICTORY_LOCK_HOT): up to {} MiB of our own big blocks (of {} KiB and \
                 more) locked, at most {} ranges, working set {}..{} MiB; A/B owed: compare page faults a \
                 second and per-spot gt50/gt100/max_ms at the same route (VICTORY_BENCH)",
                done.plan.max_bytes >> 20,
                done.plan.min_block >> 10,
                PLACES,
                min >> 20,
                max >> 20,
            ),
            None => tracing::info!(
                "hot-page locking asked for but not available, nothing is locked (VICTORY_LOCK_HOT): {}",
                done.why.as_str(),
            ),
        }
        LOGGING.store(false, Relaxed);
    });
}

/// Counts a refusal, and says once (the first) why blocks are not being
/// locked.
fn refuse(at: *mut u8, len: usize, why: Decision) {
    let refused = REFUSED.fetch_add(1, Relaxed) + 1;
    if refused != 1
        || LOGGING
            .compare_exchange(false, true, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let reason = match why {
        Decision::OverCap => "the byte cap is reached",
        Decision::LowMemory => "free physical memory or page file inside the floor",
        Decision::Full => "all tracked ranges are taken",
        Decision::LockFailed => "VirtualLock failed (quota or privilege)",
        _ => "not lockable",
    };
    tracing::info!(
        "hot-page locking: block of {} KiB at {:#x} not locked: {}; {} refused so far",
        len >> 10,
        at as usize,
        reason,
        refused,
    );
    LOGGING.store(false, Relaxed);
}

/// Called by the big-block allocator after a block of `size` bytes was made
/// at `at` (a `VirtualAlloc` allocation of ours, page aligned). Locks it when
/// the plan allows; nothing when the switch is off.
pub(crate) fn allocated(at: *mut u8, size: usize) {
    if at.is_null() || LOGGING.load(Relaxed) {
        return;
    }
    let done = init();
    if !done.usable {
        return;
    }
    let len = round_up_page(size);
    if len == 0 {
        return;
    }
    let outcome = {
        let mut locked = held();
        if locked.find(at as usize).is_some() {
            // Kept and locked before it was reused: counted already.
            return;
        }
        let (avail_phys, avail_pagefile) = free_memory();
        match decide(
            done.plan,
            len,
            LOCKED_BYTES.load(Relaxed),
            locked.count,
            avail_phys,
            avail_pagefile,
        ) {
            Decision::Lock => {
                // SAFETY: a block the allocator just made with `VirtualAlloc`,
                // page aligned, wholly ours, its first `len` bytes committed.
                if unsafe { windows_sys::Win32::System::Memory::VirtualLock(at.cast(), len) } != 0 {
                    if locked.insert(at as usize, len) {
                        LOCKED_BYTES.fetch_add(len as u64, Relaxed);
                        LOCKED_BLOCKS.fetch_add(1, Relaxed);
                        Ok(())
                    } else {
                        // No place to remember it: unlock again rather than
                        // leave pages nobody can unlock before the free.
                        // SAFETY: the range locked a moment ago.
                        unsafe {
                            windows_sys::Win32::System::Memory::VirtualUnlock(at.cast(), len)
                        };
                        Err(Decision::Full)
                    }
                } else {
                    Err(Decision::LockFailed)
                }
            }
            Decision::TooSmall => {
                SKIPPED.fetch_add(1, Relaxed);
                Ok(())
            }
            other => Err(other),
        }
    };
    if let Err(why) = outcome {
        refuse(at, len, why);
    }
}

/// Called by the big-block allocator just before it really gives a block back
/// (`VirtualFree`): unlocks the block's pages, if they were locked. A block
/// kept for reuse is not freed and keeps its pages.
pub(crate) fn freeing(at: *mut u8) {
    if at.is_null() || LOCKED_BLOCKS.load(Relaxed) == 0 {
        return;
    }
    let unlocked = {
        let mut locked = held();
        locked.remove(at as usize)
    };
    let Some(len) = unlocked else { return };
    // SAFETY: the range was locked by `allocated` (same start, same
    // page-rounded length) and the block is still ours: freed right after.
    unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(at.cast(), len) };
    LOCKED_BYTES.fetch_sub(len as u64, Relaxed);
    LOCKED_BLOCKS.fetch_sub(1, Relaxed);
}

/// Bytes and blocks locked now, refused blocks, blocks too small (in that
/// order), for the stats lines and the bench scorecard.
pub(crate) fn totals() -> [u64; 4] {
    [
        LOCKED_BYTES.load(Relaxed),
        LOCKED_BLOCKS.load(Relaxed),
        REFUSED.load(Relaxed),
        SKIPPED.load(Relaxed),
    ]
}

/// Whether the switch asked for locking at all (for a log line and tests).
#[cfg(test)]
fn asked() -> bool {
    plan().max_bytes != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn plan_of(max_mib: u64, min_kib: u64) -> Plan {
        Plan {
            max_bytes: max_mib << 20,
            min_block: (min_kib << 10) as usize,
        }
    }

    /// A value's number parses the way the switches do: spaces trimmed,
    /// digits only, nothing for the rest.
    #[test]
    fn env_numbers_parse_without_allocating() {
        let value = |text: &str| {
            let mut wide = [0u16; 128];
            for (to, from) in wide.iter_mut().zip(text.encode_utf16()) {
                *to = from;
            }
            EnvValue {
                text: wide,
                len: text.encode_utf16().count(),
            }
        };
        assert_eq!(value("512").as_u64(), Some(512));
        assert_eq!(value(" 512 ").as_u64(), Some(512));
        assert_eq!(value("0").as_u64(), Some(0));
        assert_eq!(value("").as_u64(), None);
        assert_eq!(value("12a").as_u64(), None);
        assert_eq!(value("-1").as_u64(), None);
        assert_eq!(value("99999999999999999999999").as_u64(), None, "overflow");
    }

    /// Blocks under the minimum size are passed over, not refused.
    #[test]
    fn blocks_are_chosen_by_size() {
        let plan = plan_of(512, 4096);
        assert_eq!(
            decide(plan, (4 * MIB) as usize, 0, 0, 64 << 30, 64 << 30),
            Decision::Lock
        );
        assert_eq!(
            decide(plan, (4 * MIB - 1) as usize, 0, 0, 64 << 30, 64 << 30),
            Decision::TooSmall
        );
        assert_eq!(
            decide(
                plan_of(512, 16 * 1024),
                (8 * MIB) as usize,
                0,
                0,
                64 << 30,
                64 << 30
            ),
            Decision::TooSmall
        );
    }

    /// The byte cap is a hard bound: a block that would pass it is refused.
    #[test]
    fn the_cap_refuses_what_would_go_over_it() {
        let plan = plan_of(512, 4096);
        let room = (512 * MIB - 496 * MIB) as usize; // 16 MiB left
        assert_eq!(
            decide(plan, room, 496 * MIB, 0, 64 << 30, 64 << 30),
            Decision::Lock
        );
        assert_eq!(
            decide(plan, room + 1, 496 * MIB, 0, 64 << 30, 64 << 30),
            Decision::OverCap
        );
        assert_eq!(
            decide(
                plan_of(0, 4096),
                (64 * MIB) as usize,
                0,
                0,
                64 << 30,
                64 << 30
            ),
            Decision::Off
        );
    }

    /// A lock that would take free physical memory or page file inside the
    /// floor is refused before it is attempted.
    #[test]
    fn memory_pressure_refuses_rather_than_hurting() {
        let plan = plan_of(512, 4096);
        let size = (64 * MIB) as usize;
        let tight = FREE_FLOOR + 63 * MIB;
        assert_eq!(
            decide(plan, size, 0, 0, tight, 64 << 30),
            Decision::LowMemory
        );
        assert_eq!(
            decide(plan, size, 0, 0, 64 << 30, FREE_FLOOR - 1),
            Decision::LowMemory
        );
        assert_eq!(
            decide(plan, size, 0, 0, FREE_FLOOR + 64 * MIB, 64 << 30),
            Decision::Lock
        );
    }

    /// The fixed table of ranges limits how many blocks can be held.
    #[test]
    fn the_places_bound_the_tracked_ranges() {
        let plan = plan_of(4096, 1024);
        assert_eq!(
            decide(plan, MIB as usize, 0, PLACES, 64 << 30, 64 << 30),
            Decision::Full
        );
        assert_eq!(
            decide(plan, MIB as usize, 0, PLACES - 1, 64 << 30, 64 << 30),
            Decision::Lock
        );
    }

    /// The quota is raised past the cap with a slack, keeping a larger
    /// minimum the process already had; no raise when memory is tight.
    #[test]
    fn the_quota_target_covers_the_cap() {
        assert_eq!(
            quota_target(0, 0, 512 * MIB, 64 << 30, 64 << 30, 4096),
            Some((512 * MIB + QUOTA_SLACK, 512 * MIB + QUOTA_SLACK))
        );
        assert_eq!(
            quota_target(3 << 30, 4 << 30, 512 * MIB, 64 << 30, 64 << 30, 4096),
            Some((3 << 30, 4 << 30))
        );
        assert_eq!(quota_target(0, 0, 0, 64 << 30, 64 << 30, 4096), None);
        assert_eq!(
            quota_target(0, 0, 512 * MIB, 512 * MIB + FREE_FLOOR - 1, 64 << 30, 4096),
            None
        );
        assert_eq!(
            quota_target(0, 0, 512 * MIB, 64 << 30, FREE_FLOOR - 1, 4096),
            None
        );
        assert_eq!(
            quota_target(16 << 30, 16 << 30, 4096 * MIB, 64 << 30, 64 << 30, 4096),
            Some((QUOTA_MOST, 16 << 30))
        );
        // A game's own maximum can be enormous; the documented system-wide bound
        // (available pages - 512 pages) must clamp it, else the API refuses it.
        let system_max = ((8u64 << 30) / 4096 - 513) * 4096;
        assert_eq!(
            quota_target(0, u64::MAX, 512 * MIB, 8 << 30, 64 << 30, 4096),
            Some((512 * MIB + QUOTA_SLACK, system_max))
        );
        // The minimum is clamped by the same documented bound: a process whose
        // own minimum is enormous gets the documented system-wide maximum.
        let system_max8 = ((8u64 << 30) / 4096 - 513) * 4096;
        assert_eq!(
            quota_target(100 << 30, 0, 4096 * MIB, 8 << 30, 64 << 30, 4096),
            Some((system_max8, system_max8))
        );
    }

    /// A host that refuses the flags word but takes the plain function: the
    /// documented fallback must count as a working raise (the bounds are the
    /// same; only the flags word differs).
    #[test]
    fn a_plain_raise_is_taken_when_the_flags_word_is_refused() {
        let raised = raise_flags_with(
            |_, _, _| Err(1314),
            |_, _| Ok(()),
            528 * MIB,
            528 * MIB,
            0xa,
        )
        .expect("the plain function is the documented fallback");
        assert_eq!((raised.min, raised.max), (528 * MIB, 528 * MIB));
        assert_eq!((raised.flags, raised.refused), (0, Some(0xa)));
    }

    /// Regression for the flags word a live run reported: `0xA` (both limits
    /// soft) was answered with `ERROR_INVALID_PARAMETER` (87), while the same
    /// bounds with `flags = 0` were taken. A refused raise is retried once
    /// with zero, and that taking is a working raise.
    #[test]
    fn the_refused_process_flags_are_retried_with_soft_limits() {
        let mut tried = Vec::new();
        let raised = raise_flags_with(
            |_, _, flags| {
                tried.push(flags);
                if flags == 0xa { Err(87) } else { Ok(()) }
            },
            |_, _| Err(7),
            528 * MIB,
            528 * MIB,
            0xa,
        )
        .expect("the retry with soft limits is taken");
        assert_eq!(tried, [0xa, 0], "the process's flags first, then flags 0");
        assert_eq!((raised.min, raised.max), (528 * MIB, 528 * MIB));
        assert_eq!((raised.flags, raised.refused), (0, Some(0xa)));
    }

    /// A first try that takes is not retried, and says it took the process's
    /// own flags.
    #[test]
    fn a_first_try_that_takes_is_not_retried() {
        let mut tried = Vec::new();
        let raised = raise_flags_with(
            |_, _, flags| {
                tried.push(flags);
                Ok(())
            },
            |_, _| Err(7),
            MIB,
            2 * MIB,
            0xa,
        )
        .expect("taken first time");
        assert_eq!(tried, [0xa]);
        assert_eq!((raised.flags, raised.refused), (0xa, None));
    }

    /// A retry that fails too is one refusal: the run is inert and the error
    /// reported is the first call's (the one naming the actual cause).
    #[test]
    fn a_retry_that_fails_too_is_the_first_refusal() {
        let mut tried = Vec::new();
        let error = raise_flags_with(
            |_, _, flags| {
                tried.push(flags);
                Err(if flags == 0xa { 87 } else { 5 })
            },
            |_, _| Err(9),
            MIB,
            2 * MIB,
            0xa,
        )
        .unwrap_err();
        assert_eq!(tried, [0xa, 0], "one retry at most");
        assert_eq!(error, 87, "the first refusal is the cause");
    }

    /// Zero flags are not retried: there is nothing to change, and the error
    /// is the API's own. Any other flags word is retried with zero.
    #[test]
    fn only_a_nonzero_flags_word_is_retried() {
        let mut tried = Vec::new();
        let error = raise_flags_with(
            |_, _, flags| {
                tried.push(flags);
                Err(5)
            },
            |_, _| Err(9),
            MIB,
            2 * MIB,
            0,
        )
        .unwrap_err();
        assert_eq!(tried, [0], "no retry with the same (zero) flags");
        assert_eq!(error, 5);
        assert_eq!(retry_flags(0), None);
        for flags in [1u32, 2, 4, 8, 0xa, 0xf, u32::MAX] {
            assert_eq!(retry_flags(flags), Some(0), "{flags:#x}");
        }
    }

    /// Recording the same block twice changes nothing, and taking it out on
    /// free gives its length back for the unlock.
    #[test]
    fn the_range_book_is_idempotent_and_gives_the_length_back() {
        let mut locked = Locked::new();
        assert!(locked.insert(0x1000_0000, 4 * MIB as usize));
        assert!(locked.insert(0x2000_0000, 8 * MIB as usize));
        assert_eq!(locked.count, 2);
        assert!(
            !locked.insert(0x1000_0000, 4 * MIB as usize),
            "already counted"
        );
        assert_eq!(locked.count, 2);
        assert_eq!(locked.remove(0x1000_0000), Some(4 * MIB as usize));
        assert_eq!(locked.remove(0x1000_0000), None, "removed once");
        assert_eq!(locked.count, 1);
    }

    /// A full table refuses new ranges rather than overwriting a live one.
    #[test]
    fn a_full_range_book_refuses_without_losing_one() {
        let mut locked = Locked::new();
        for i in 0..PLACES {
            assert!(locked.insert(0x1000_0000 + i * 0x10_0000, 0x10_0000));
        }
        assert!(!locked.insert(0x9000_0000, 0x10_0000));
        assert_eq!(locked.count, PLACES);
        assert_eq!(locked.remove(0x1000_0000), Some(0x10_0000));
        assert!(locked.insert(0x9000_0000, 0x10_0000));
    }

    /// Rounded lengths are whole pages and never less than asked.
    #[test]
    fn lengths_are_rounded_to_whole_pages() {
        let page = page_size();
        assert_eq!(round_up_page(1), page);
        assert_eq!(round_up_page(page), page);
        assert_eq!(round_up_page(page + 1), 2 * page);
        for size in [1usize, 4096, 4097, 1 << 20, (1 << 20) + 3] {
            let rounded = round_up_page(size);
            assert!(
                rounded >= size && rounded.is_multiple_of(page),
                "{size} -> {rounded}"
            );
        }
    }

    /// Off by default: the switch is unset, so no block is ever locked and the
    /// allocator relays change nothing. (If a run sets `VICTORY_LOCK_HOT`,
    /// the default is not being tested: say so and skip.)
    #[test]
    fn nothing_is_locked_when_the_switch_is_unset() {
        if asked() {
            eprintln!(
                "skip: VICTORY_LOCK_HOT is set in this environment; the default off path is not tested"
            );
            return;
        }
        let before = totals();
        allocated(std::ptr::NonNull::<u8>::dangling().as_ptr(), 64 << 20);
        freeing(std::ptr::NonNull::<u8>::dangling().as_ptr());
        assert_eq!(totals(), before, "no lock bookkeeping with the switch off");
        assert_eq!(before, [0, 0, 0, 0], "nothing locked or refused");
        assert!(!init().usable, "the plan is off");
    }

    /// The OS half, gated: a page range of ours can be locked once the
    /// working-set quota is raised, written while locked, unlocked, and only
    /// then released. Skips with a printed reason where the privilege or the
    /// quota is not available (a service account, a very tight PC).
    #[test]
    fn a_range_can_be_locked_raised_written_and_unlocked() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
            VirtualLock, VirtualUnlock,
        };
        let len = 64 << 10;
        // SAFETY: a fresh reservation and commit of our own.
        let at = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                len,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        }
        .cast::<u8>();
        if at.is_null() {
            eprintln!("skip: VirtualAlloc failed");
            return;
        }
        let quota = match raise_quota(len as u64) {
            Ok(quota) => quota,
            Err(why) => {
                eprintln!(
                    "skip: the working-set quota could not be raised ({why:?}); VirtualLock would be refused"
                );
                // SAFETY: the block above, released whole.
                unsafe { VirtualFree(at.cast(), 0, MEM_RELEASE) };
                return;
            }
        };
        // SAFETY: the range above, page aligned and committed.
        if unsafe { VirtualLock(at.cast(), len) } == 0 {
            eprintln!(
                "skip: VirtualLock refused (error {}); the quota or the privilege is not available",
                last_error()
            );
            // SAFETY: the block above, released whole.
            unsafe { VirtualFree(at.cast(), 0, MEM_RELEASE) };
            return;
        }
        // SAFETY: our range of `len` bytes, locked above.
        unsafe {
            std::ptr::write_bytes(at, 0x5a, len);
            assert_eq!(
                at.read(),
                0x5a,
                "a locked page of ours is readable and writable"
            );
            assert_ne!(
                VirtualUnlock(at.cast(), len),
                0,
                "VirtualUnlock of the range"
            );
            assert_ne!(
                VirtualFree(at.cast(), 0, MEM_RELEASE),
                0,
                "VirtualFree after unlocking"
            );
        }
        eprintln!(
            "locked and unlocked {} KiB with a working set of {}..{} MiB (flags {:#x}, refused {:?})",
            len >> 10,
            quota.min >> 20,
            quota.max >> 20,
            quota.flags,
            quota.refused
        );
    }

    /// The OS half of the `0xA` bug, gated: a live run reported the process's
    /// own quota flags as `0xA` and had the raise refused with
    /// `ERROR_INVALID_PARAMETER` while `flags = 0` was taken. The real API is
    /// asked here with a `0xA` word; where it is refused, the retry with soft
    /// limits must take. Skips with a printed reason where neither does (a
    /// service account) or where this host takes `0xA` directly.
    #[test]
    fn a_raise_with_the_reported_soft_flag_word_works_on_this_host() {
        use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        let (current_min, current_max, _) = current_quota();
        let (avail_phys, avail_pagefile) = free_memory();
        // A small cap: the test only needs the quota path, not a big raise.
        let cap = 64 * MIB;
        let Some((min, max)) = quota_target(
            current_min,
            current_max,
            cap,
            avail_phys,
            avail_pagefile,
            page_size() as u64,
        ) else {
            eprintln!("skip: free physical memory or page file is inside the floor");
            return;
        };
        // The exact word the live run reported, as the first attempt.
        // SAFETY: our own process, sizes in bytes, a working-set flags word.
        let first = unsafe {
            SetProcessWorkingSetSizeEx(GetCurrentProcess(), min as usize, max as usize, 0xa)
        };
        if first != 0 {
            eprintln!(
                "this host takes the 0xA flags word directly (working set {}..{} MiB); the retry is not exercised",
                min >> 20,
                max >> 20
            );
            return;
        }
        let first_error = last_error();
        let raised = raise_flags_with(
            |min, max, flags| {
                // SAFETY: our own process, sizes in bytes, a working-set flags word.
                let ok =
                    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), min, max, flags) };
                if ok != 0 { Ok(()) } else { Err(last_error()) }
            },
            |min, max| {
                // SAFETY: our own process and sizes in bytes.
                let ok = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), min, max) };
                if ok != 0 { Ok(()) } else { Err(last_error()) }
            },
            min,
            max,
            0xa,
        );
        match raised {
            Ok(quota) => {
                assert_eq!(
                    quota.refused,
                    Some(0xa),
                    "the 0xA word was refused, so the raise was retried"
                );
                assert_eq!(quota.flags, 0, "the retry is the soft-limits word");
                eprintln!(
                    "0xA refused with error {first_error}; the soft-limits retry took: working set {}..{} MiB",
                    quota.min >> 20,
                    quota.max >> 20
                );
            }
            Err(error) => eprintln!(
                "skip: the 0xA word (error {first_error}) and the soft-limits retry (error {error}) were both \
                 refused; the quota is not available to this process"
            ),
        }
    }
}
