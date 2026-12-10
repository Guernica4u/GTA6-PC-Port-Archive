//! Hot-page locking (**on by default**, opt out with `VICTORY_LOCK_HOT=0`):
//! pins a bounded budget of the big blocks we allocate ourselves
//! (`crate::bigalloc`: `VirtualAlloc` blocks of 1 MiB and more) into physical
//! memory, so the pages a run keeps reading and writing are not faulted in
//! again after a trim or a working-set sweep. The switch is read once, at the
//! first big block (no system call; the text forms allocate once), and from
//! then on [`allocated`] and [`freeing`] see the cached plan and make no system
//! call. `VICTORY_LOCK_HOT=0` (or `off`/`false`/`no`) leaves the allocator
//! exactly as before; unit tests default to off so the suite stays hermetic.
//!
//! The quota comes first: Windows lets a process lock only about its minimum
//! working set's worth of pages, so [`raise_quota`] raises the working-set
//! minimum (and the maximum, when it is below it) past the byte cap before
//! the first `VirtualLock`, keeping whatever hard/soft flags the process had.
//!
//! Launch ordering: the launcher (the only process that can raise our quota on
//! this host) decides the plan from the **child's effective settings** — the
//! environment it is about to hand us, built by the launcher, never its own
//! process environment — through [`plan_from`], creates a named event before
//! the spawn, raises the quota with [`raise_launched`], and only then sets the
//! event. The child names that event in `VICTORY_HOTLOCK_SIGNAL`; before its
//! first `VirtualLock` it waits for it (bounded, [`LAUNCHER_SIGNAL_WAIT_MS`])
//! and then reads the raised minimum, so the lock cannot run against the old
//! quota and fail for a block that is never retried. A launch that already
//! has a raised quota (an external raiser, or the launcher's raise already
//! in) locks directly; one started another way (no signal named) keeps the
//! existing bounded poll and helper fallback.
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
//! reuse (`VICTORY_BIG_KEEP`) keeps its pages and is not locked twice when it
//! is reused: its bytes move to `retained` while it waits ([`retained`]) and
//! back to `active` when it is taken again. Memory that is not a private
//! `VirtualAlloc` block of ours is never locked: the title's own memory (it is
//! not ours to pin and its pages are mapped by the title's own calls), D3D12
//! resources and their
//! CPU mappings (the shadow's host copies, windows of title memory, staging
//! buffers), mapped file views, and every allocation under 1 MiB (mimalloc /
//! the process heap). Those are the remaining candidates for a later slice.
//!
//! Evidence, not policy (the P3 source audit, `proposal.md` 2026-12-10). The
//! policy is unchanged: it still takes big blocks in allocation order and a
//! block kept for reuse stays pinned. What was missing was a record of what is
//! actually pinned and what the locking costs, so [`evidence`] reports the
//! bytes owned by a live allocation (`active`) apart from the bytes whose owner
//! let them go and the size-class cache kept for reuse (`retained`; the two
//! together are the pinned total the cap is counted against), the allocation
//! classes of the blocks, the time spent inside every `VirtualLock` call, the
//! raw Win32 error code of every failed lock, the refusals by policy reason,
//! and the working-set quota the locks ran against. A kept block that is
//! reused moves its bytes from `retained` back to `active` ([`allocated`] sees
//! it again); [`freeing`] removes a block that is really given back. The
//! purpose is attribution evidence: which pages are pinned, whether they are
//! wanted or leftovers, and what the OS said. None of it can be read as fewer
//! page faults — the process fault counter counts soft and hard faults
//! together ([`crate::pgfault`]), so a paging claim still needs the frame-time
//! tail at the same spot and a paging trace (`Memory\Pages Input/sec` or ETW).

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
/// How long the child waits for the launcher's raise signal before its first
/// lock: the launcher raises right after the spawn, so this is only a safety
/// bound (a launcher that crashed between the spawn and its raise must not
/// hang the allocating thread forever).
const LAUNCHER_SIGNAL_WAIT_MS: u32 = 2000;
/// The variable naming the launcher's raise event. The launcher sets it in the
/// child's constructed environment only (it is not inherited), so a child
/// started another way (a bench watcher's launch, a manual run) has none and
/// keeps the existing poll-and-helper fallback.
const LAUNCHER_SIGNAL: &str = "VICTORY_HOTLOCK_SIGNAL";

/// What the switches ask for: the byte cap and the smallest block worth
/// locking. `max_bytes == 0`: off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub(crate) max_bytes: u64,
    pub(crate) min_block: usize,
}

impl Plan {
    pub(crate) const OFF: Plan = Plan {
        max_bytes: 0,
        min_block: 0,
    };

    /// Whether the switches ask for any locking at all.
    pub fn on(&self) -> bool {
        self.max_bytes != 0
    }

    /// The byte cap the plan locks up to (0 when off).
    pub fn cap_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// The smallest block worth locking, in bytes.
    pub fn smallest_block(&self) -> usize {
        self.min_block
    }
}

/// Whether a switch's exact text turns it off (`0`, `off`, `false`, `no`);
/// unset or empty means on, the default for `VICTORY_LOCK_HOT`.
fn switch_is_off(text: &str) -> bool {
    let text = text.trim();
    text == "0"
        || text.eq_ignore_ascii_case("off")
        || text.eq_ignore_ascii_case("false")
        || text.eq_ignore_ascii_case("no")
}

/// A decimal number in a switch value with the same rules as [`EnvValue`]:
/// surrounding spaces trimmed, ASCII digits only, and overflow is not a
/// number (it falls back to the default, as unset does).
fn switch_number(text: &str) -> Option<u64> {
    let text = text.trim_matches(' ');
    if text.is_empty() {
        return None;
    }
    let mut number = 0u64;
    for digit in text.bytes() {
        let digit = digit.checked_sub(b'0')?;
        if digit > 9 {
            return None;
        }
        number = number.checked_mul(10)?.checked_add(u64::from(digit))?;
    }
    Some(number)
}

/// The plan from an already-parsed switch and numeric bounds. Pure: both
/// [`plan_from`] (explicit values, the launcher's case) and [`plan`] (this
/// process's environment) go through it, so the two can never drift.
fn plan_of(off: bool, max_mib: Option<u64>, min_kib: Option<u64>) -> Plan {
    if off {
        return Plan::OFF;
    }
    let max_mib = max_mib.unwrap_or(DEFAULT_MAX_MIB).min(4096);
    let min_kib = min_kib.unwrap_or(DEFAULT_MIN_KIB).clamp(1024, 262144);
    Plan {
        max_bytes: max_mib << 20,
        min_block: (min_kib << 10) as usize,
    }
}

/// The plan explicit switch values ask for. Pure, so [`plan`] can apply it to
/// this process's environment and the launcher can apply it to the environment
/// it is about to hand the child: a per-launch override has to decide both the
/// raise and the child's own locking, and the launcher's own environment must
/// never stand in for the child's.
pub fn plan_from(lock_hot: Option<&str>, max_mib: Option<&str>, min_kib: Option<&str>) -> Plan {
    plan_of(
        lock_hot.is_some_and(switch_is_off),
        max_mib.and_then(switch_number),
        min_kib.and_then(switch_number),
    )
}

/// The plan the switches give, read once from this process's environment (the
/// first call allocates for the text forms; the hot path never calls it again).
fn plan() -> &'static Plan {
    static PLAN: OnceLock<Plan> = OnceLock::new();
    PLAN.get_or_init(|| {
        let lock_hot = env_text("VICTORY_LOCK_HOT");
        // The unit-test suite never touches the OS working-set quota unless the
        // switch is set explicitly, so it stays hermetic; production defaults on.
        if cfg!(test) && lock_hot.is_none() {
            return Plan::OFF;
        }
        plan_of(
            lock_hot.as_deref().is_some_and(switch_is_off),
            env_number("VICTORY_LOCK_HOT_MAX_MB"),
            env_number("VICTORY_LOCK_HOT_MIN_KB"),
        )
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
    // `GetEnvironmentVariableW` returns the character count *excluding* the
    // terminating NUL (Microsoft Learn), so the length is `n`, not `n - 1`.
    // Subtracting one here made every value an empty string, which read the
    // switch as "on": `VICTORY_LOCK_HOT=0` was treated as the treatment.
    Some(EnvValue {
        text,
        len: n as usize,
    })
}

/// Whether the process's minimum working set is already at least what
/// `VirtualLock` needs: a launcher (external caller) can raise it before the
/// title starts, and then the title itself must not try to raise it again
/// (its self-raise is refused with 1314 on this host).
fn already_raised(current_min: u64, cap: u64) -> bool {
    cap > 0 && current_min >= cap.saturating_add(QUOTA_SLACK)
}

/// The exact text of a switch's environment value, trimmed for a log line.
/// After this init-time call it allocates once; the hot path does not use it.
fn env_text(name: &str) -> Option<String> {
    let value = env_value(name)?;
    let text: String = value.text[..value.len]
        .iter()
        .map(|unit| char::from_u32(u32::from(*unit)).unwrap_or('?'))
        .collect();
    Some(text)
}

/// A decimal number in `name`, if set and readable.
fn env_number(name: &str) -> Option<u64> {
    env_value(name)?.as_u64()
}

/// What the first lock attempt does about the quota, in order. Pure, so the
/// ordering is pinned by tests without a second process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstLock {
    /// The quota is already raised (an external caller did it): lock directly.
    AlreadyRaised,
    /// A launcher named its raise signal: wait for that raise to finish before
    /// anything else, then read the quota it left.
    WaitForLauncher,
    /// Nothing named a raise: the process's own raise, then the existing poll.
    SelfRaise,
}

/// The order of the first attempt: an already-raised quota locks directly (the
/// fast path that avoids the refused self-raise), a launcher that named its
/// signal is waited for first, and only then does the process try its own
/// raise. The launcher's raise finishing before the child's first
/// `VirtualLock` is what makes a refused lock impossible to strand: the child
/// reads the minimum the launcher left, it never guesses.
fn first_lock_choice(current_min: u64, cap: u64, launcher_named_signal: bool) -> FirstLock {
    if already_raised(current_min, cap) {
        FirstLock::AlreadyRaised
    } else if launcher_named_signal {
        FirstLock::WaitForLauncher
    } else {
        FirstLock::SelfRaise
    }
}

/// The launcher's raise event name, when this launch named one (only the
/// launcher writes `VICTORY_HOTLOCK_SIGNAL`, into the child's environment).
fn launcher_signal_name() -> Option<String> {
    env_text(LAUNCHER_SIGNAL).filter(|name| !name.is_empty())
}

/// Waits (bounded) for the launcher's quota raise to be done, so the first
/// `VirtualLock` cannot run against the old quota and fail for a block that is
/// never retried. `true` when the launcher signalled: its raise may have
/// succeeded or failed, and the caller reads the quota (which is the result).
/// `false` when the event is missing — already gone, or this launch has no
/// launcher — or when the wait timed out.
fn wait_for_launcher_signal(name: &str, timeout_ms: u32) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{OpenEventW, WaitForSingleObject};
    // `SYNCHRONIZE` (0x0010_0000): the access right `WaitForSingleObject`
    // needs; windows-sys only names it under the file-access-rights module.
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let mut wide = [0u16; 160];
    let mut len = 0usize;
    for unit in name.encode_utf16() {
        if len + 1 >= wide.len() {
            return false;
        }
        wide[len] = unit;
        len += 1;
    }
    wide[len] = 0;
    // SAFETY: the name is NUL-terminated in the stack buffer above.
    let event = unsafe { OpenEventW(SYNCHRONIZE, 0, wide.as_ptr()) };
    if event.is_null() {
        tracing::info!(
            error = last_error(),
            "hot-page locking: launcher raise signal not found; not waiting"
        );
        return false;
    }
    // SAFETY: the event handle opened above, and a bounded wait.
    let waited = unsafe { WaitForSingleObject(event, timeout_ms) };
    // SAFETY: the handle opened above, closed once.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(event) };
    waited == WAIT_OBJECT_0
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
    let opened = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    };
    if opened == 0 {
        let error = last_error();
        tracing::info!(error, "hot-page locking: OpenProcessToken failed");
        return Some(error);
    }
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: a wide privilege name constant and an out LUID.
    let looked =
        unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_INC_WORKING_SET_NAME, &mut luid) };
    if looked == 0 {
        let error = last_error();
        tracing::info!(error, "hot-page locking: LookupPrivilegeValueW failed");
        // SAFETY: the token opened above.
        unsafe { CloseHandle(token) };
        return Some(error);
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
    tracing::info!(
        adjusted,
        error,
        luid_low = luid.LowPart,
        luid_high = luid.HighPart,
        "hot-page locking: AdjustTokenPrivileges result (diagnostic)"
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

/// The helper-mode spec: `pid:min_mb:max_mb` (decimal MiB bounds the parent
/// already clamped). Pure, so the parsing is tested without spawning anything.
fn parse_helper_spec(text: &str) -> Option<(u32, u64, u64)> {
    let mut parts = text.trim().split(':');
    let pid: u32 = parts.next()?.trim().parse().ok()?;
    let min_mb: u64 = parts.next()?.trim().parse().ok()?;
    let max_mb: u64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() || pid == 0 || min_mb == 0 || max_mb < min_mb {
        return None;
    }
    if (max_mb << 20) > QUOTA_MOST {
        return None;
    }
    Some((pid, min_mb, max_mb))
}

/// Helper mode for `victory.exe`: when `VICTORY_HOTLOCK_RAISE` is set, raise
/// the parent process's working set from *this separate process*. The title
/// process itself is refused with `ERROR_PRIVILEGE_NOT_HELD` (1314) even with
/// the privilege enabled, while an external caller holding
/// `PROCESS_SET_QUOTA` succeeds, so the raise moves to a helper. `Some(exit
/// code)` means the helper mode ran and the process must exit.
pub fn run_helper_from_env() -> Option<i32> {
    let text = std::env::var("VICTORY_HOTLOCK_RAISE").ok()?;
    let Some((pid, min_mb, max_mb)) = parse_helper_spec(&text) else {
        eprintln!("hotlock helper: bad VICTORY_HOTLOCK_RAISE spec");
        return Some(2);
    };
    match raise_for_process(pid, min_mb << 20, max_mb << 20) {
        Ok(()) => Some(0),
        Err(code) => {
            eprintln!("hotlock helper: raising pid {pid} failed, error {code}");
            Some(1)
        }
    }
}

/// Raises `pid`'s working set from this (external) process: what the title
/// process cannot do for itself. Bounds are clamped to the documented contract
/// (min <= max, max below available-pages-512); the plain API is the fallback.
fn raise_for_process(pid: u32, min: u64, max: u64) -> Result<(), u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
    };
    let _ = enable_working_set_privilege();
    // SAFETY: a plain process open by PID; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid) };
    if handle.is_null() {
        return Err(last_error());
    }
    let result = raise_on(handle, min, max);
    // SAFETY: the handle opened above.
    unsafe { CloseHandle(handle) };
    result
}

/// The documented bounds the API accepts, applied to a target handle.
fn raise_on(handle: windows_sys::Win32::Foundation::HANDLE, min: u64, max: u64) -> Result<(), u32> {
    use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
    use windows_sys::Win32::System::Threading::SetProcessWorkingSetSize;
    let (avail_phys, avail_pagefile) = free_memory();
    let page = page_size() as u64;
    if page == 0 || avail_phys < FREE_FLOOR || avail_pagefile < FREE_FLOOR {
        return Err(0);
    }
    let pages = avail_phys / page;
    if pages <= 513 {
        return Err(0);
    }
    let system_max = pages.saturating_sub(513).saturating_mul(page);
    let min = min.min(system_max);
    let max = max.max(min).min(system_max).max(min);
    if min == 0 {
        return Err(0);
    }
    // Keep the minimum enforced (that is what VirtualLock counts against); a
    // refused flags word falls back to soft limits, then to the plain API.
    let mut last = 0;
    for flags in [1u32, 0] {
        // SAFETY: an opened process handle and documented sizes.
        let raised =
            unsafe { SetProcessWorkingSetSizeEx(handle, min as usize, max as usize, flags) };
        if raised != 0 {
            last = 0;
            break;
        }
        last = last_error();
    }
    if last != 0 {
        // SAFETY: an opened process handle and documented sizes.
        let plain = unsafe { SetProcessWorkingSetSize(handle, min as usize, max as usize) };
        if plain == 0 {
            return Err(last_error());
        }
    }
    // Verify through the same handle: the raise must be readable back.
    let (read_min, _read_max, _flags) = quota_of(handle);
    if read_min >= min { Ok(()) } else { Err(1314) }
}

/// The working-set bounds of an arbitrary process handle (0s when the query
/// fails).
fn quota_of(handle: windows_sys::Win32::Foundation::HANDLE) -> (u64, u64, u32) {
    use windows_sys::Win32::System::Memory::GetProcessWorkingSetSizeEx;
    let (mut min, mut max, mut flags) = (0usize, 0usize, 0u32);
    // SAFETY: an opened process handle and out pointers of the right types.
    let ok = unsafe { GetProcessWorkingSetSizeEx(handle, &mut min, &mut max, &mut flags) };
    if ok == 0 {
        (0, 0, 0)
    } else {
        (min as u64, max as u64, flags)
    }
}

/// Raises `pid`'s working-set quota for the launcher, from the launcher's own
/// process (an external caller): the child cannot raise itself on this host
/// (`ERROR_PRIVILEGE_NOT_HELD` 1314 even with the privilege enabled), while an
/// external caller holding `PROCESS_SET_QUOTA` succeeds.
///
/// `plan` is the plan decided from the **child's effective settings** — the
/// environment the launcher constructed for it (see [`plan_from`]) — never
/// from the launcher's own process environment: a per-launch override may turn
/// the child's locking off (no quota is then needed) or change its cap, and the
/// raise must follow the child, not the launcher.
pub fn raise_launched(pid: u32, plan: Plan) -> bool {
    if !plan.on() || pid == 0 {
        return false;
    }
    let (avail_phys, avail_pagefile) = free_memory();
    let page = page_size() as u64;
    if page == 0
        || avail_phys < plan.max_bytes.saturating_add(FREE_FLOOR)
        || avail_pagefile < FREE_FLOOR
    {
        return false;
    }
    let pages = avail_phys / page;
    if pages <= 513 {
        return false;
    }
    let system_max = pages.saturating_sub(513).saturating_mul(page);
    let want = plan
        .max_bytes
        .saturating_add(QUOTA_SLACK)
        .min(QUOTA_MOST)
        .min(system_max);
    if want == 0 {
        return false;
    }
    let raised = raise_for_process(pid, want, want).is_ok();
    tracing::info!(
        pid,
        want_mb = want >> 20,
        raised,
        "hot-page locking: launcher pre-raise"
    );
    raised
}

/// Spawns `current_exe` in helper mode to raise this process's quota; true
/// when the helper exited successfully.
fn spawn_helper(min: u64, max: u64) -> bool {
    use std::process::{Command, Stdio};
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let spec = format!("{}:{}:{}", std::process::id(), min >> 20, max >> 20);
    let mut command = Command::new(exe);
    command
        .env("VICTORY_HOTLOCK_RAISE", spec)
        .env_remove("VICTORY_LOCK_HOT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let Ok(mut child) = command.spawn() else {
        tracing::info!("hot-page locking: could not spawn the quota-raise helper");
        return false;
    };
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(3) {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    use std::io::Read;
                    let _ = pipe.read_to_string(&mut text);
                }
                tracing::info!(
                    success = status.success(),
                    code = status.code(),
                    helper_output = %text.trim(),
                    "hot-page locking: quota-raise helper finished"
                );
                return status.success();
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(_) => return false,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    tracing::info!("hot-page locking: quota-raise helper timed out");
    false
}

/// Whether `SeIncreaseWorkingSetPrivilege` is enabled on this process's token
/// now: the enable call can report success while the bit is not effective.
fn working_set_privilege_enabled() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupPrivilegeValueW, SE_INC_WORKING_SET_NAME, TOKEN_QUERY,
        TokenPrivileges,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = std::ptr::null_mut();
    // SAFETY: our own process; `token` is a valid out-handle on success.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut wanted = 0u64;
    // SAFETY: a wide privilege name and an out LUID.
    let looked = unsafe {
        LookupPrivilegeValueW(
            std::ptr::null(),
            SE_INC_WORKING_SET_NAME,
            (&raw mut wanted).cast(),
        )
    };
    if looked == 0 {
        // SAFETY: the token opened above.
        unsafe { CloseHandle(token) };
        return false;
    }
    let mut buffer = [0u8; 4096];
    let mut needed = 0u32;
    // SAFETY: a sized buffer for TokenPrivileges.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenPrivileges,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut needed,
        )
    };
    // SAFETY: the token opened above.
    unsafe { CloseHandle(token) };
    if ok == 0 || needed as usize > buffer.len() {
        return false;
    }
    let count = u32::from_ne_bytes(buffer[0..4].try_into().unwrap_or([0; 4])) as usize;
    let wanted_low = wanted as u32;
    let wanted_high = (wanted >> 32) as i32;
    for index in 0..count.min(64) {
        let at = 4 + index * 12;
        let Some(entry) = buffer.get(at..at + 12) else {
            break;
        };
        let low = u32::from_ne_bytes(entry[0..4].try_into().unwrap_or([0; 4]));
        let high = i32::from_ne_bytes(entry[4..8].try_into().unwrap_or([0; 4]));
        let attributes = u32::from_ne_bytes(entry[8..12].try_into().unwrap_or([0; 4]));
        if low == wanted_low && high == wanted_high {
            return attributes & 2 != 0;
        }
    }
    false
}

/// Whether the process runs inside a job and, if so, its working-set limits
/// (`(limit_flags, min_bytes, max_bytes)`): a job with
/// `JOB_OBJECT_LIMIT_WORKINGSET` documents that its processes can empty their
/// working sets but not change their min/max, which is a candidate explanation
/// for the self-raise refusal.
fn job_working_set() -> Option<(u32, u64, u64)> {
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut in_job = 0i32;
    // SAFETY: the pseudo-handle of this process and an out BOOL.
    let asked = unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) };
    if asked == 0 || in_job == 0 {
        return None;
    }
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a null job handle asks about this process's job; a sized structure.
    let ok = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut info).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Some((0, 0, 0));
    }
    Some((
        info.BasicLimitInformation.LimitFlags,
        info.BasicLimitInformation.MinimumWorkingSetSize as u64,
        info.BasicLimitInformation.MaximumWorkingSetSize as u64,
    ))
}

/// One line with the facts that decide why a self-raise is refused: whether the
/// privilege bit is effective, whether a job limits the working set, and
/// whether an explicit self-handle (instead of the pseudo-handle) is accepted.
fn log_self_raise_diagnostics(min: u64, max: u64) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
    };
    let privileged = working_set_privilege_enabled();
    let job = job_working_set();
    // SAFETY: a plain self open by PID; the handle is closed below.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA,
            0,
            GetCurrentProcessId(),
        )
    };
    let explicit = if handle.is_null() {
        Err(last_error())
    } else {
        // SAFETY: our own process through an explicit handle and documented sizes.
        let raised = unsafe { SetProcessWorkingSetSizeEx(handle, min as usize, max as usize, 0) };
        let explicit = if raised != 0 {
            Ok(())
        } else {
            Err(last_error())
        };
        // SAFETY: the handle opened above.
        unsafe { CloseHandle(handle) };
        explicit
    };
    tracing::info!(
        privilege_enabled = privileged,
        job = ?job,
        explicit_self_handle = ?explicit,
        min_mb = min >> 20,
        max_mb = max >> 20,
        "hot-page locking: self-raise diagnostics"
    );
}

/// Raises the working-set minimum (and maximum, when it is below it) past
/// `cap`: what `VirtualLock` counts its locked pages against. The launcher's
/// raise is waited for first when this launch named one, so the child cannot
/// try its first lock against the old quota.
fn raise_quota(cap: u64) -> Result<Quota, QuotaError> {
    use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // A title-side thread can carry an impersonation token; the working-set
    // privilege is checked against the effective token, so return to the
    // process token first (a no-op when nothing is impersonated).
    // SAFETY: no arguments, returns to the process token of this thread.
    unsafe { windows_sys::Win32::Security::RevertToSelf() };
    // Documented requirement when a bound rises above its current value; not
    // fatal when refused (a small raise can still be inside the quota).
    if let Some(error) = enable_working_set_privilege() {
        tracing::info!(
            error,
            "hot-page locking: enabling SeIncreaseWorkingSetPrivilege failed"
        );
    }
    let (current_min, current_max, flags) = current_quota();
    let signal = launcher_signal_name();
    // `true` once the launcher answered (either way): its chance is spent, so a
    // refused self-raise does not also poll for an external raise afterwards.
    let mut launcher_answered = false;
    match first_lock_choice(current_min, cap, signal.is_some()) {
        FirstLock::AlreadyRaised => {
            // The launcher (an external caller) already raised this process's
            // quota: the title's own raise is refused on this host, so go
            // straight to the locks the caller made possible.
            tracing::info!(
                current_min_mb = current_min >> 20,
                cap_mb = cap >> 20,
                "hot-page locking: quota already raised for us, locking without a self-raise"
            );
            return Ok(Quota {
                min: current_min,
                max: current_max,
                flags,
                refused: None,
            });
        }
        FirstLock::WaitForLauncher => {
            // The launcher raises the quota right after the spawn and then sets
            // this event; waiting here is what makes "raised before the first
            // lock" true instead of scheduling-dependent.
            let signalled = signal
                .as_deref()
                .is_some_and(|name| wait_for_launcher_signal(name, LAUNCHER_SIGNAL_WAIT_MS));
            launcher_answered = signalled;
            // The result of the raise is the process's own minimum now, not a
            // message: read it.
            let (read_min, read_max, read_flags) = current_quota();
            if already_raised(read_min, cap) {
                tracing::info!(
                    read_min_mb = read_min >> 20,
                    cap_mb = cap >> 20,
                    signalled,
                    "hot-page locking: launcher raised the quota before the first lock, locking directly"
                );
                return Ok(Quota {
                    min: read_min,
                    max: read_max,
                    flags: read_flags,
                    refused: None,
                });
            }
            tracing::info!(
                signalled,
                "hot-page locking: no raised quota after waiting for the launcher; trying the self-raise"
            );
        }
        FirstLock::SelfRaise => {}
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
    log_self_raise_diagnostics(min, max);
    let raised = raise_flags_with(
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
            let raised = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), min, max) };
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
    );
    match raised {
        Ok(quota) => Ok(quota),
        Err(code) => {
            // The self-raise is refused on this host even with the privilege
            // enabled (1314), while an external process holding
            // PROCESS_SET_QUOTA can raise it. When no launcher named its signal,
            // wait briefly for that external raise before trying a helper; when
            // one did, it already answered, so polling again would only delay
            // the fallback.
            if !launcher_answered {
                for _ in 0..60 {
                    let (read_min, read_max, read_flags) = current_quota();
                    if already_raised(read_min, cap) {
                        tracing::info!(
                            read_min_mb = read_min >> 20,
                            "hot-page locking: external caller raised the quota, locking without a self-raise"
                        );
                        return Ok(Quota {
                            min: read_min,
                            max: read_max,
                            flags: read_flags,
                            refused: Some(code),
                        });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            // Spawn the same binary in helper mode, then verify our own quota
            // before locking anything.
            if spawn_helper(min, max) {
                let (read_min, read_max, _) = current_quota();
                if read_min >= min {
                    return Ok(Quota {
                        min: read_min,
                        max: read_max,
                        flags: 0,
                        refused: Some(code),
                    });
                }
            }
            Err(QuotaError::Api(code))
        }
    }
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

/// How many page-rounded block lengths the evidence keeps, and how many raw
/// Win32 error codes it keeps: fixed tables, no allocation on the passing path.
const CLASS_PLACES: usize = 16;
const WIN32_PLACES: usize = 8;

/// One allocation class of the pinned blocks: the page-rounded block length the
/// allocator made (big blocks are made at their size class) and how many pinned
/// blocks of it are alive now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Class {
    pub len: usize,
    pub blocks: u64,
}

/// What the locking evidence says now: the plan and the quota it runs against,
/// what is pinned and in which state, the allocation classes, the time inside
/// `VirtualLock`, the raw errors of the locks that failed, and the refusals by
/// policy reason. Read with [`evidence`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// The plan the switch settled on: the byte cap (0 when off), the smallest
    /// block worth locking and how many ranges can be tracked.
    pub cap_bytes: u64,
    pub min_block: usize,
    pub places: usize,
    /// Whether the quota raise succeeded, so locks are attempted at all.
    pub usable: bool,
    /// The raised working-set bounds in bytes (0 when no raise happened), the
    /// flags word it took with, and the process's own word when that was
    /// refused and the raise fell back to soft limits.
    pub quota_min: u64,
    pub quota_max: u64,
    pub quota_flags: u32,
    pub quota_refused: Option<u32>,
    /// Pinned bytes and blocks now: owned by a live allocation (`active`), or
    /// let go by the owner and kept by the size-class cache (`retained`: still
    /// pinned, not locked twice). `active + retained` is the pinned total.
    pub active_bytes: u64,
    pub retained_bytes: u64,
    pub active_blocks: u64,
    pub retained_blocks: u64,
    /// Pinned blocks by allocation class; distinct classes beyond
    /// [`CLASS_PLACES`] are only counted in `classes_other`.
    pub classes: [Class; CLASS_PLACES],
    pub classes_other: u64,
    /// Kept (retained) blocks taken for a new allocation since the start: the
    /// reuse side of the policy.
    pub retained_reused: u64,
    /// `VirtualLock` calls made and the time spent inside them (microseconds:
    /// all of them, and the longest single call).
    pub lock_attempts: u64,
    pub lock_us_total: u64,
    pub lock_us_max: u64,
    /// Refusals by policy: over the byte cap, free physical memory or page file
    /// inside the floor, no range place left, and `VirtualLock` failed. Blocks
    /// under the minimum are passed over, not attempted: `too_small`.
    pub over_cap: u64,
    pub low_memory: u64,
    pub full: u64,
    pub lock_failed: u64,
    pub too_small: u64,
    /// Raw Win32 codes of the failed locks: `(code, times)` for every distinct
    /// code that fitted the table (code 0 marks a free place: Windows returns
    /// no 0 for a failure), the codes that did not, and the last code seen.
    /// Every failed lock's raw code is recorded here, not just the last one.
    pub win32: [(u32, u64); WIN32_PLACES],
    pub win32_other: u64,
    pub last_win32: u32,
}

impl Evidence {
    /// Bytes pinned now: a live block's plus a block let go and kept for reuse.
    pub fn pinned_bytes(&self) -> u64 {
        self.active_bytes + self.retained_bytes
    }

    /// Blocks pinned now, active and retained together.
    pub fn pinned_blocks(&self) -> u64 {
        self.active_blocks + self.retained_blocks
    }

    /// Blocks refused (over the cap, low memory, no place, lock failed); blocks
    /// under the minimum are counted separately in [`Evidence::too_small`].
    pub fn refused(&self) -> u64 {
        self.over_cap + self.low_memory + self.full + self.lock_failed
    }

    /// Whether there is anything to report: the switch asked for locking or
    /// something is pinned. Off runs (and an unarmed switch) stay silent.
    pub fn reported(&self) -> bool {
        self.cap_bytes != 0 || self.pinned_bytes() != 0
    }
}

/// One pinned range: where it is, its page-rounded length, and whether its
/// owner let it go and the size-class cache kept it for reuse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Range {
    at: usize,
    len: usize,
    retained: bool,
}

/// The ranges pinned now and the evidence about them, under one lock so the two
/// cannot disagree.
struct Book {
    ranges: [Range; PLACES],
    count: usize,
    active_bytes: u64,
    retained_bytes: u64,
    active_blocks: u64,
    retained_blocks: u64,
    classes: [Class; CLASS_PLACES],
    classes_other: u64,
    retained_reused: u64,
    lock_attempts: u64,
    lock_us_total: u64,
    lock_us_max: u64,
    over_cap: u64,
    low_memory: u64,
    full: u64,
    lock_failed: u64,
    too_small: u64,
    win32: [(u32, u64); WIN32_PLACES],
    win32_other: u64,
    last_win32: u32,
}

impl Book {
    const fn new() -> Book {
        Book {
            ranges: [Range { at: 0, len: 0, retained: false }; PLACES],
            count: 0,
            active_bytes: 0,
            retained_bytes: 0,
            active_blocks: 0,
            retained_blocks: 0,
            classes: [Class { len: 0, blocks: 0 }; CLASS_PLACES],
            classes_other: 0,
            retained_reused: 0,
            lock_attempts: 0,
            lock_us_total: 0,
            lock_us_max: 0,
            over_cap: 0,
            low_memory: 0,
            full: 0,
            lock_failed: 0,
            too_small: 0,
            win32: [(0, 0); WIN32_PLACES],
            win32_other: 0,
            last_win32: 0,
        }
    }

    fn find(&self, at: usize) -> Option<usize> {
        self.ranges.iter().position(|r| r.at == at)
    }

    /// Records a newly locked block as active, in its class. `false` when it
    /// was already there or there is no place left (nothing is changed then).
    fn insert(&mut self, at: usize, len: usize) -> bool {
        if at == 0 || len == 0 || self.find(at).is_some() {
            return false;
        }
        let Some(place) = self.ranges.iter().position(|r| r.at == 0) else {
            return false;
        };
        self.ranges[place] = Range { at, len, retained: false };
        self.count += 1;
        self.active_bytes += len as u64;
        self.active_blocks += 1;
        self.class_add(len);
        true
    }

    /// The owner let the block go but the allocator kept it for reuse: it stays
    /// pinned and its bytes move from active to retained. `false` when it was
    /// not pinned or is retained already (nothing changes then).
    fn retain(&mut self, at: usize) -> bool {
        let Some(place) = self.find(at) else {
            return false;
        };
        if self.ranges[place].retained {
            return false;
        }
        let len = self.ranges[place].len as u64;
        self.ranges[place].retained = true;
        self.active_bytes -= len;
        self.active_blocks -= 1;
        self.retained_bytes += len;
        self.retained_blocks += 1;
        true
    }

    /// A kept block was taken for a new allocation: its bytes move back from
    /// retained to active. `false` when it was not pinned or was active already.
    fn reactivate(&mut self, at: usize) -> bool {
        let Some(place) = self.find(at) else {
            return false;
        };
        if !self.ranges[place].retained {
            return false;
        }
        let len = self.ranges[place].len as u64;
        self.ranges[place].retained = false;
        self.retained_bytes -= len;
        self.retained_blocks -= 1;
        self.active_bytes += len;
        self.active_blocks += 1;
        self.retained_reused += 1;
        true
    }

    /// Takes a range out when the block is really given back: its length, or
    /// `None` when it was not pinned. Its bytes leave the state they were in.
    fn remove(&mut self, at: usize) -> Option<usize> {
        let place = self.find(at)?;
        let gone =
            std::mem::replace(&mut self.ranges[place], Range { at: 0, len: 0, retained: false });
        self.count -= 1;
        if gone.retained {
            self.retained_bytes -= gone.len as u64;
            self.retained_blocks -= 1;
        } else {
            self.active_bytes -= gone.len as u64;
            self.active_blocks -= 1;
        }
        self.class_remove(gone.len);
        Some(gone.len)
    }

    fn class_add(&mut self, len: usize) {
        if let Some(slot) = self.classes.iter_mut().find(|c| c.len == len) {
            slot.blocks += 1;
            return;
        }
        if let Some(slot) = self.classes.iter_mut().find(|c| c.len == 0) {
            slot.len = len;
            slot.blocks = 1;
            return;
        }
        self.classes_other += 1;
    }

    fn class_remove(&mut self, len: usize) {
        if let Some(slot) = self.classes.iter_mut().find(|c| c.len == len) {
            slot.blocks -= 1;
            if slot.blocks == 0 {
                slot.len = 0;
            }
            return;
        }
        self.classes_other = self.classes_other.saturating_sub(1);
    }

    /// One `VirtualLock` call that took `us` microseconds (only blocks the
    /// policy allows are attempted).
    fn note_lock(&mut self, us: u64) {
        self.lock_attempts += 1;
        self.lock_us_total = self.lock_us_total.saturating_add(us);
        self.lock_us_max = self.lock_us_max.max(us);
    }

    /// The raw Win32 code of a failed `VirtualLock`. Every failed lock's code
    /// lands here: a new code gets a table place, a known one only a count.
    fn note_win32(&mut self, code: u32) {
        if code == 0 {
            return;
        }
        self.last_win32 = code;
        if let Some(slot) = self.win32.iter_mut().find(|slot| slot.0 == code) {
            slot.1 += 1;
            return;
        }
        if let Some(slot) = self.win32.iter_mut().find(|slot| slot.0 == 0) {
            *slot = (code, 1);
            return;
        }
        self.win32_other += 1;
    }

    /// Counts a refusal and returns the refusal total after it, for the
    /// once-only log line.
    fn refuse(&mut self, why: Decision) -> u64 {
        match why {
            Decision::OverCap => self.over_cap += 1,
            Decision::LowMemory => self.low_memory += 1,
            Decision::Full => self.full += 1,
            Decision::LockFailed => self.lock_failed += 1,
            Decision::TooSmall | Decision::Off | Decision::Lock => {}
        }
        self.refused()
    }

    fn refused(&self) -> u64 {
        self.over_cap + self.low_memory + self.full + self.lock_failed
    }

    /// A block under the minimum size is passed over, not refused.
    fn skip(&mut self) {
        self.too_small += 1;
    }

    fn evidence(&self, plan: Plan, quota: Option<Quota>, usable: bool) -> Evidence {
        let (quota_min, quota_max, quota_flags, quota_refused) = match quota {
            Some(quota) => (quota.min, quota.max, quota.flags, quota.refused),
            None => (0, 0, 0, None),
        };
        Evidence {
            cap_bytes: plan.max_bytes,
            min_block: plan.min_block,
            places: PLACES,
            usable,
            quota_min,
            quota_max,
            quota_flags,
            quota_refused,
            active_bytes: self.active_bytes,
            retained_bytes: self.retained_bytes,
            active_blocks: self.active_blocks,
            retained_blocks: self.retained_blocks,
            classes: self.classes,
            classes_other: self.classes_other,
            retained_reused: self.retained_reused,
            lock_attempts: self.lock_attempts,
            lock_us_total: self.lock_us_total,
            lock_us_max: self.lock_us_max,
            over_cap: self.over_cap,
            low_memory: self.low_memory,
            full: self.full,
            lock_failed: self.lock_failed,
            too_small: self.too_small,
            win32: self.win32,
            win32_other: self.win32_other,
            last_win32: self.last_win32,
        }
    }
}

/// Set while the one summary line is written: a big allocation it makes is
/// not locked (it would log from inside the allocator again).
static LOGGING: AtomicBool = AtomicBool::new(false);

/// The book of pinned ranges and their evidence, under one lock.
static BOOK: Mutex<Book> = Mutex::new(Book::new());

/// Pinned blocks now: the free path's fast check, without taking the lock.
static PINNED_BLOCKS: AtomicU64 = AtomicU64::new(0);

fn held() -> MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|e| e.into_inner())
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

/// The switch's decision, made once, at the first big block (see [`init`]).
/// [`evidence`] reads it without arming the switch.
static INIT: OnceLock<Init> = OnceLock::new();

fn build_init() -> Init {
    if let Some(text) = env_text("VICTORY_LOCK_HOT") {
        tracing::info!(
            value = %text,
            len = text.len(),
            "hot-page locking: switch value read (diagnostic)"
        );
    }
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

/// Books one `VirtualLock` attempt: `us` spent inside the call, `locked` its
/// outcome, and `code` the raw Win32 error when it failed. A success pins the
/// block as active; a failure records the code and refuses the block, so its
/// bytes never enter the active budget. `false` when nothing was pinned.
fn book_lock(book: &mut Book, at: usize, len: usize, us: u64, locked: bool, code: u32) -> bool {
    book.note_lock(us);
    if locked {
        book.insert(at, len)
    } else {
        book.note_win32(code);
        book.refuse(Decision::LockFailed);
        false
    }
}

/// Counts a refusal (already counted in the book) and says once (the first) why
/// blocks are not being locked.
fn refuse(at: *mut u8, len: usize, why: Decision, refused: u64, raw: Option<u32>) {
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
    let raw = match raw {
        Some(code) => format!(" (raw Win32 error {code})"),
        None => String::new(),
    };
    tracing::info!(
        "hot-page locking: block of {} KiB at {:#x} not locked: {}{}; {} refused so far",
        len >> 10,
        at as usize,
        reason,
        raw,
        refused,
    );
    LOGGING.store(false, Relaxed);
}

/// Called by the big-block allocator after a block of `size` bytes was made at
/// `at` (a `VirtualAlloc` allocation of ours, page aligned). Locks it when the
/// plan allows; a block the allocator kept for reuse comes back here and is
/// reactivated instead of locked twice.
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
        let mut book = held();
        if book.find(at as usize).is_some() {
            // A kept block taken for a new allocation: still pinned, its bytes
            // move from retained back to active. (An active range seen again
            // would be a double allocation; there is nothing to change.)
            book.reactivate(at as usize);
            return;
        }
        let (avail_phys, avail_pagefile) = free_memory();
        match decide(
            done.plan,
            len,
            book.active_bytes + book.retained_bytes,
            book.count,
            avail_phys,
            avail_pagefile,
        ) {
            Decision::Lock => {
                let started = std::time::Instant::now();
                // SAFETY: a block the allocator just made with `VirtualAlloc`,
                // page aligned, wholly ours, its first `len` bytes committed.
                let locked =
                    unsafe { windows_sys::Win32::System::Memory::VirtualLock(at.cast(), len) };
                // The raw code, read before anything else touches the thread's
                // last-error word.
                let code = if locked == 0 { last_error() } else { 0 };
                let us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
                if book_lock(&mut book, at as usize, len, us, locked != 0, code) {
                    PINNED_BLOCKS.fetch_add(1, Relaxed);
                    Ok(())
                } else if locked != 0 {
                    // No place to remember it: unlock again rather than leave
                    // pages nobody can unlock before the free.
                    // SAFETY: the range locked a moment ago.
                    unsafe {
                        windows_sys::Win32::System::Memory::VirtualUnlock(at.cast(), len)
                    };
                    let refused = book.refuse(Decision::Full);
                    Err((Decision::Full, refused, None))
                } else {
                    Err((Decision::LockFailed, book.refused(), Some(code)))
                }
            }
            Decision::TooSmall => {
                book.skip();
                Ok(())
            }
            other => {
                let refused = book.refuse(other);
                Err((other, refused, None))
            }
        }
    };
    if let Err((why, refused, raw)) = outcome {
        refuse(at, len, why, refused, raw);
    }
}

/// Called by the big-block allocator when a block's owner let it go and the
/// allocator kept it for reuse instead of giving it back: the pages stay pinned
/// and the evidence moves its bytes from active to retained. Nothing when the
/// block is not pinned (too small, refused, or the switch off).
pub(crate) fn retained(at: *mut u8) {
    if at.is_null() || LOGGING.load(Relaxed) || PINNED_BLOCKS.load(Relaxed) == 0 {
        return;
    }
    held().retain(at as usize);
}

/// Called by the big-block allocator just before it really gives a block back
/// (`VirtualFree`): unlocks the block's pages, if they were pinned. A block
/// kept for reuse is not freed and keeps its pages.
pub(crate) fn freeing(at: *mut u8) {
    if at.is_null() || PINNED_BLOCKS.load(Relaxed) == 0 {
        return;
    }
    let unlocked = {
        let mut book = held();
        book.remove(at as usize)
    };
    let Some(len) = unlocked else { return };
    // SAFETY: the range was locked by `allocated` (same start, same
    // page-rounded length) and the block is still ours: freed right after.
    unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(at.cast(), len) };
    PINNED_BLOCKS.fetch_sub(1, Relaxed);
}

/// Bytes and blocks pinned now (active and retained together), blocks refused,
/// blocks too small (in that order). [`evidence`] is the split record.
pub(crate) fn totals() -> [u64; 4] {
    let book = held();
    [
        book.active_bytes + book.retained_bytes,
        book.active_blocks + book.retained_blocks,
        book.refused(),
        book.too_small,
    ]
}

/// The locking evidence now: the plan, the working-set quota, what is pinned
/// and in which state, the allocation classes, the time inside `VirtualLock`
/// and the raw Win32 failures. Reads only: it does not arm the switch or raise
/// the quota (the first big block does, through [`init`]).
pub fn evidence() -> Evidence {
    let plan = *plan();
    let (usable, quota) = match INIT.get() {
        Some(done) => (done.usable, done.quota),
        None => (false, None),
    };
    held().evidence(plan, quota, usable)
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

    /// The enable call must really turn the token bit on: an earlier game run
    /// reported `AdjustTokenPrivileges` success while the re-read said the bit
    /// was off, so this pins the two calls down in a plain process.
    #[test]
    fn the_enable_call_really_turns_the_token_bit_on() {
        let error = enable_working_set_privilege();
        assert!(error.is_none(), "enable failed: {error:?}");
        assert!(
            working_set_privilege_enabled(),
            "the token bit must be on after a successful enable"
        );
    }

    /// A launcher-raised quota is detected as already raised; a default one is
    /// not. This is the branch that avoids the refused self-raise.
    #[test]
    fn an_already_raised_quota_is_detected() {
        assert!(!already_raised(0, 512 * MIB));
        assert!(!already_raised(512 * MIB, 512 * MIB));
        assert!(already_raised(512 * MIB + QUOTA_SLACK, 512 * MIB));
        assert!(already_raised(1 << 30, 512 * MIB));
        assert!(!already_raised(1 << 30, 0));
    }

    /// The plan is exactly the switch values it is given, which is what lets
    /// the launcher decide the child's plan from the child's own environment.
    /// Unset and empty stay the default (on), the off words turn it off, and
    /// the bounds clamp the same way the in-process read does.
    #[test]
    fn the_plan_comes_from_the_values_it_is_given() {
        let default = plan_from(None, None, None);
        assert!(default.on(), "hot-page locking is on by default");
        assert_eq!(default.cap_bytes(), DEFAULT_MAX_MIB << 20);
        assert_eq!(default.smallest_block(), (DEFAULT_MIN_KIB << 10) as usize);
        assert_eq!(
            plan_from(Some(""), Some(""), Some("")),
            default,
            "an empty value is unset, not off"
        );
        for off in ["0", " off ", "OFF", "false", "no"] {
            assert_eq!(plan_from(Some(off), None, None), Plan::OFF, "{off:?}");
        }
        assert!(plan_from(Some("1"), None, None).on());
        let tuned = plan_from(Some("1"), Some("128"), Some("8192"));
        assert_eq!(tuned.cap_bytes(), 128 << 20);
        assert_eq!(tuned.smallest_block(), 8192 << 10);
        assert_eq!(
            plan_from(None, Some("99999"), None).cap_bytes(),
            4096 << 20,
            "the cap clamps to 4096 MiB"
        );
        assert_eq!(plan_from(None, None, Some("1")).smallest_block(), 1024 << 10);
        assert_eq!(
            plan_from(None, None, Some("999999")).smallest_block(),
            262144 << 10,
            "the minimum block clamps to 262144 KiB"
        );
        assert!(
            !plan_from(None, Some("0"), None).on(),
            "a cap of 0 turns it off, like the in-process read"
        );
    }

    /// The order of the first attempt: an already-raised quota locks directly
    /// (the fast path is kept), a launch that named the launcher's signal
    /// waits for the raise before trying its own, and nothing named means the
    /// old self-raise path.
    #[test]
    fn the_first_lock_waits_for_the_launcher_before_its_own_raise() {
        let cap = 512 * MIB;
        assert_eq!(
            first_lock_choice(cap + QUOTA_SLACK, cap, true),
            FirstLock::AlreadyRaised,
            "a quota raised already is used directly, signal or not"
        );
        assert_eq!(
            first_lock_choice(cap + QUOTA_SLACK, cap, false),
            FirstLock::AlreadyRaised
        );
        assert_eq!(
            first_lock_choice(0, cap, true),
            FirstLock::WaitForLauncher,
            "the launcher's raise must finish before the first lock"
        );
        assert_eq!(
            first_lock_choice(0, cap, false),
            FirstLock::SelfRaise,
            "no launcher named a raise: the old path"
        );
        assert_eq!(
            first_lock_choice(0, cap, true),
            FirstLock::WaitForLauncher,
            "a signal named by the launcher is waited for even with a default quota"
        );
    }

    /// A named event this test opens (manual reset, initially unsignalled).
    fn test_event(name: &str) -> windows_sys::Win32::Foundation::HANDLE {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated name, default attributes, manual reset.
        let event =
            unsafe { windows_sys::Win32::System::Threading::CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
        assert!(!event.is_null(), "CreateEventW failed: {}", last_error());
        event
    }

    /// A unique kernel event name for this test process.
    fn test_event_name(what: &str) -> String {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        format!(
            "Local\\ReVIctoryHotlockTest-{what}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Relaxed)
        )
    }

    /// The ordering fix in one process: the first lock's wait blocks until the
    /// launcher's signal arrives, so the quota it then reads is the raised one
    /// (the test that follows pins the bound and the missing-event fallback).
    #[test]
    fn the_launcher_signal_is_waited_for_before_the_quota_is_read() {
        use std::time::{Duration, Instant};
        let name = test_event_name("signalled");
        let event = test_event(&name);
        let raw = event as usize;
        let signaller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            // SAFETY: the event handle the test opened; it stays open until the
            // join below.
            unsafe {
                windows_sys::Win32::System::Threading::SetEvent(
                    raw as windows_sys::Win32::Foundation::HANDLE,
                )
            };
        });
        let start = Instant::now();
        let signalled = wait_for_launcher_signal(&name, 2_000);
        let waited = start.elapsed();
        signaller.join().expect("the signaller thread");
        // SAFETY: the handle opened above, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(event) };
        assert!(signalled, "the launcher's signal must be seen");
        assert!(
            waited >= Duration::from_millis(50),
            "the child must wait for the launcher's raise, waited {waited:?}"
        );
    }

    /// A launcher that never signals is a bounded wait (the allocating thread
    /// must not hang), and a missing event returns at once instead of waiting.
    #[test]
    fn a_launcher_signal_that_never_comes_is_bounded() {
        use std::time::{Duration, Instant};
        let missing = test_event_name("missing");
        let start = Instant::now();
        assert!(!wait_for_launcher_signal(&missing, 2_000));
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "a missing event is not waited for"
        );
        let name = test_event_name("never-set");
        let event = test_event(&name);
        let start = Instant::now();
        assert!(!wait_for_launcher_signal(&name, 50));
        let waited = start.elapsed();
        // SAFETY: the handle opened above, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(event) };
        assert!(
            waited >= Duration::from_millis(40),
            "an event that exists but is never set is the timeout, waited {waited:?}"
        );
        assert!(
            waited < Duration::from_secs(2),
            "the wait is bounded, waited {waited:?}"
        );
    }

    /// The control path: an off plan raises nothing (no process is opened) and
    /// the policy locks nothing.
    #[test]
    fn a_disabled_plan_raises_nothing_and_locks_nothing() {
        let off = plan_from(Some("0"), None, None);
        assert!(!off.on());
        assert!(
            !raise_launched(std::process::id(), off),
            "no raise for a launch whose child turned the switch off"
        );
        assert!(!raise_launched(0, plan_from(None, None, None)), "no pid, no raise");
        assert_eq!(
            decide(off, MIB as usize, 0, 0, 64 << 30, 64 << 30),
            Decision::Off,
            "the policy locks nothing when the switch is off"
        );
    }

    /// The helper's spec parsing is bounded and refuses junk.
    #[test]
    fn helper_specs_parse_and_refuse_junk() {
        assert_eq!(parse_helper_spec("1234:528:528"), Some((1234, 528, 528)));
        assert_eq!(
            parse_helper_spec(" 1234 : 528 : 529 "),
            Some((1234, 528, 529))
        );
        assert_eq!(parse_helper_spec("0:528:528"), None);
        assert_eq!(parse_helper_spec("1234:0:528"), None);
        assert_eq!(parse_helper_spec("1234:529:528"), None);
        assert_eq!(parse_helper_spec("1234:528"), None);
        assert_eq!(parse_helper_spec("1234:528:528:1"), None);
        assert_eq!(parse_helper_spec("x:528:528"), None);
        assert_eq!(
            parse_helper_spec("1234:4096:4097"),
            Some((1234, 4096, 4097))
        );
        assert_eq!(parse_helper_spec("1234:8193:8194"), None);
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
        let mut locked = Book::new();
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
        let mut locked = Book::new();
        for i in 0..PLACES {
            assert!(locked.insert(0x1000_0000 + i * 0x10_0000, 0x10_0000));
        }
        assert!(!locked.insert(0x9000_0000, 0x10_0000));
        assert_eq!(locked.count, PLACES);
        assert_eq!(locked.remove(0x1000_0000), Some(0x10_0000));
        assert!(locked.insert(0x9000_0000, 0x10_0000));
    }

    /// The evidence's first invariant: what is pinned is the active bytes plus
    /// the retained bytes, and it equals the sum of the recorded ranges. The
    /// classes count the same blocks.
    #[test]
    fn active_plus_retained_is_the_pinned_total() {
        let mut book = Book::new();
        for (i, len) in [4 * MIB, 4 * MIB, 7 * MIB].iter().enumerate() {
            assert!(book.insert(0x1000_0000 + i * 0x1000_0000, *len as usize));
        }
        let ranges: u64 = book.ranges.iter().filter(|r| r.at != 0).map(|r| r.len as u64).sum();
        assert_eq!(
            book.active_bytes + book.retained_bytes,
            ranges,
            "active + retained is the total pinned, and it is the sum of the ranges"
        );
        assert_eq!(book.active_bytes, 15 * MIB);
        assert_eq!(book.retained_bytes, 0);
        assert_eq!(book.classes[0], Class { len: (4 * MIB) as usize, blocks: 2 });
        assert_eq!(book.classes[1], Class { len: (7 * MIB) as usize, blocks: 1 });
        let classed: u64 = book.classes.iter().map(|c| c.blocks).sum::<u64>() + book.classes_other;
        assert_eq!(classed, book.active_blocks + book.retained_blocks, "every block is in a class");
    }

    /// A block its owner let go but the allocator kept for reuse moves from
    /// active to retained: it stays pinned (the total is unchanged) and is not
    /// locked twice. A kept block taken again moves back to active.
    #[test]
    fn a_block_let_go_for_reuse_moves_to_retained_and_stays_pinned() {
        let mut book = Book::new();
        let a = 0x1000_0000;
        let len = 8 * MIB as usize;
        assert!(book.insert(a, len));
        assert_eq!((book.active_bytes, book.retained_bytes), (len as u64, 0));
        assert!(book.retain(a), "the owner let it go and the allocator kept it");
        assert_eq!(
            (book.active_bytes, book.retained_bytes),
            (0, len as u64),
            "the bytes moved to retained"
        );
        assert_eq!(book.active_bytes + book.retained_bytes, len as u64, "still pinned");
        assert_eq!(book.active_blocks + book.retained_blocks, 1, "not locked twice");
        assert!(!book.retain(a), "retaining again changes nothing");
        assert!(book.reactivate(a), "the kept block was taken again");
        assert_eq!((book.active_bytes, book.retained_bytes), (len as u64, 0));
        assert_eq!(book.retained_reused, 1);
        assert!(book.retain(a));
        assert_eq!(book.remove(a), Some(len), "a retained block really freed");
        assert_eq!(
            (book.active_bytes, book.retained_bytes, book.active_blocks, book.retained_blocks),
            (0, 0, 0, 0)
        );
        assert_eq!(book.count, 0);
        assert!(book.classes.iter().all(|c| c.blocks == 0), "the class went with the block");
    }

    /// A lock that failed keeps its bytes out of the active budget: the raw
    /// Win32 code is recorded, the block is refused, and nothing is pinned.
    #[test]
    fn a_lock_failure_keeps_the_bytes_out_of_active() {
        let mut book = Book::new();
        let len = 4 * MIB as usize;
        assert!(!book_lock(&mut book, 0x1000_0000, len, 31, false, 1453));
        assert_eq!(
            (book.active_bytes, book.retained_bytes),
            (0, 0),
            "a lock that failed pins nothing"
        );
        assert_eq!(book.lock_attempts, 1);
        assert_eq!(book.lock_us_total, 31);
        assert_eq!(book.lock_us_max, 31);
        assert_eq!(book.lock_failed, 1, "the refusal is counted as a lock failure");
        assert_eq!(book.last_win32, 1453);
        assert_eq!(book.win32[0], (1453, 1));
        assert!(book.classes.iter().all(|c| c.blocks == 0));
        // The same book takes a successful lock: now the bytes are active.
        assert!(book_lock(&mut book, 0x2000_0000, len, 8, true, 0));
        assert_eq!(book.active_bytes, len as u64);
        assert_eq!(book.active_bytes + book.retained_bytes, len as u64);
        assert_eq!(book.lock_attempts, 2, "both attempts timed");
        assert_eq!((book.lock_us_total, book.lock_us_max), (39, 31));
        assert_eq!(book.win32[0], (1453, 1), "a success records no code");
    }

    /// Every failed lock's raw code lands in the table: a known code only adds
    /// a count, a new one takes a place, and extra distinct codes are counted
    /// without displacing the first ones.
    #[test]
    fn the_raw_win32_codes_are_kept_per_failed_lock() {
        let mut book = Book::new();
        book.note_win32(1453);
        book.note_win32(1453);
        book.note_win32(5);
        assert_eq!(book.win32[0], (1453, 2));
        assert_eq!(book.win32[1], (5, 1));
        assert_eq!(book.last_win32, 5, "the last failed lock's code is kept");
        for code in 100..100 + WIN32_PLACES as u32 {
            book.note_win32(code);
        }
        // Two places were taken by 1453 and 5, so six of these eight fit.
        assert_eq!(book.win32_other, 2, "codes beyond the table are only counted");
        assert_eq!(book.win32[0], (1453, 2), "a full table keeps the first codes");
    }

    /// Refusals are counted by what refused the block, and a block under the
    /// minimum is passed over (not a refusal). The evidence read carries the
    /// plan, the quota it runs against and the pinned split.
    #[test]
    fn refusals_are_counted_by_reason_and_the_evidence_carries_the_quota() {
        let mut book = Book::new();
        assert_eq!(book.refuse(Decision::OverCap), 1);
        assert_eq!(book.refuse(Decision::LowMemory), 2);
        assert_eq!(book.refuse(Decision::Full), 3);
        assert_eq!(book.refuse(Decision::LockFailed), 4);
        assert_eq!(book.refused(), 4);
        book.skip();
        assert_eq!(book.too_small, 1, "under-minimum blocks are not refusals");
        assert_eq!(book.refused(), 4, "a skipped block is not a refusal");

        assert!(book.insert(0x1000_0000, (4 * MIB) as usize));
        assert!(book.retain(0x1000_0000));
        let plan = plan_of(512, 4096);
        let quota = Quota { min: 528 * MIB, max: 4 << 30, flags: 0, refused: Some(0xa) };
        let evidence = book.evidence(plan, Some(quota), true);
        assert_eq!((evidence.cap_bytes, evidence.min_block), (512 * MIB, (4096 << 10) as usize));
        assert_eq!((evidence.active_bytes, evidence.retained_bytes), (0, 4 * MIB));
        assert_eq!(evidence.pinned_bytes(), 4 * MIB);
        assert_eq!(evidence.pinned_blocks(), 1);
        assert_eq!(
            (evidence.quota_min, evidence.quota_max, evidence.quota_flags, evidence.quota_refused),
            (528 * MIB, 4 << 30, 0, Some(0xa))
        );
        assert_eq!((evidence.over_cap, evidence.low_memory, evidence.full, evidence.lock_failed), (1, 1, 1, 1));
        assert_eq!(evidence.too_small, 1);
        assert!(evidence.reported());
        let off = Book::new().evidence(plan_of(0, 4096), None, false);
        assert!(!off.reported(), "an off plan with nothing pinned is silent");
        assert_eq!((off.quota_min, off.quota_max, off.quota_refused), (0, 0, None));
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
