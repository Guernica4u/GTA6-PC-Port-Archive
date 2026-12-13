//! Where every thread is: `VICTORY_STACKS=<seconds>[,<seconds>...]` prints
//! each thread's unwound stack as `module+rva` that many seconds after
//! [`dump_stacks_on_schedule`], to find what a title waits on.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationThread, ThreadBasicInformation, ThreadQuerySetWin32StartAddress,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BAD_LENGTH, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    SYSTEMTIME, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, CONTEXT_FULL_AMD64, CONTEXT_INTEGER_AMD64,
    GetThreadContext, ReadProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, GetThreadId,
    OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
    THREAD_SUSPEND_RESUME, THREAD_SYNCHRONIZE, WaitForSingleObject,
};

use crate::crash::{MAX_FRAMES, fast_unwind_into, locate, unwind_checks_enabled, unwind_into};

/// Reads `VICTORY_STACKS` and, if set, starts a thread that prints every
/// thread's stack at each listed time (seconds from now).
pub fn dump_stacks_on_schedule() {
    let Ok(list) = std::env::var("VICTORY_STACKS") else {
        return;
    };
    let times = schedule(&list);
    let start = std::time::Instant::now();
    std::thread::spawn(move || {
        for at in times {
            std::thread::sleep(at.saturating_sub(start.elapsed()));
            dump_stacks();
        }
    });
}

/// The times in a `VICTORY_STACKS` list (seconds, comma-separated), in
/// order. Negative times are now; times no `Duration` holds (`inf`, `NaN`,
/// `1e20`) are left out instead of panicking the dump thread.
fn schedule(list: &str) -> Vec<std::time::Duration> {
    let mut times: Vec<_> = list
        .split(',')
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .filter(|t| !t.is_nan())
        .filter_map(|t| std::time::Duration::try_from_secs_f64(t.max(0.0)).ok())
        .collect();
    times.sort();
    times
}

/// `THREAD_BASIC_INFORMATION` (ntddk).
#[repr(C)]
struct BasicInfo {
    exit_status: i32,
    teb: *const usize,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

/// `GetThreadContext` wants a 16-byte aligned context.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// The ids of this process's threads but the caller's.
pub(crate) fn other_threads() -> Vec<u32> {
    // SAFETY: plain queries and a snapshot of this process's threads.
    let (me, process, snapshot) = unsafe {
        (
            GetCurrentThreadId(),
            GetCurrentProcessId(),
            CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0),
        )
    };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut ids = Vec::new();
    // SAFETY: zeroed is a valid THREADENTRY32; its size is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    // SAFETY: `snapshot` is open; `entry` is sized.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == process && entry.th32ThreadID != me {
            ids.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: we opened it.
    unsafe { CloseHandle(snapshot) };
    ids
}

/// Writes every other thread's stack to `out`. Each thread is suspended only
/// while its context is read and unwound into a pre-allocated buffer.
fn write_stacks(out: &mut dyn std::io::Write, header: Option<&str>) {
    let ids = other_threads();
    match header {
        Some(h) => {
            let _ = writeln!(out, "=== {h} (threads={}) ===", ids.len());
        }
        None => {
            let _ = writeln!(out, "VIctory: stacks of {} threads", ids.len());
        }
    }
    for id in ids {
        // SAFETY: opens a thread of our own process.
        let thread = unsafe {
            OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                0,
                id,
            )
        };
        if thread.is_null() {
            continue;
        }
        let (frames, (priority, base, affinity)) = frames_of(thread);
        let _ = writeln!(
            out,
            "  thread {id} \"{}\" start {} priority {priority} (base {base}) affinity {affinity:#x}",
            name_of(thread),
            locate(start_of(thread))
        );
        for (i, pc) in frames.into_iter().enumerate() {
            let _ = writeln!(out, "    #{i:<2} {}", locate(pc as usize));
        }
        // SAFETY: we opened it.
        unsafe { CloseHandle(thread) };
    }
    let _ = out.flush();
}

/// Prints every other thread's stack to stderr. Each thread is suspended
/// only while its context is read and unwound into a buffer allocated
/// beforehand (it may hold the heap lock).
pub fn dump_stacks() {
    let mut err = std::io::stderr().lock();
    write_stacks(&mut err, None);
}

/// Writes every other thread's stack to `out` under `header`. Each thread is
/// suspended only while its context is read and unwound.
pub fn dump_stacks_to(out: &mut dyn std::io::Write, header: &str) {
    write_stacks(out, Some(header));
}

struct CapturedThread {
    id: u32,
    handle: HANDLE,
    name: String,
    start: usize,
    teb: usize,
    stack_low: usize,
    stack_high: usize,
    priority: i32,
    base_priority: i32,
    affinity: usize,
}

impl Drop for CapturedThread {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `handle` was opened by `NtGetNextThread` or `OpenThread`.
            unsafe { CloseHandle(self.handle) };
        }
    }
}

/// Pre-opened thread set for low-overhead multi-snapshot raw stack capture
/// without loader locks, `CreateToolhelp32Snapshot`, or per-frame `VirtualQuery` on hot snapshots.
pub struct CaptureSet {
    title_range: Option<(usize, usize)>,
    all_threads: bool,
    threads: Vec<CapturedThread>,
    modules: Vec<(u64, u64)>,
}

// SAFETY: `CaptureSet` owns Win32 thread `HANDLE`s and plain integer metadata, all safe to transfer across threads behind synchronization.
unsafe impl Send for CaptureSet {}

/// One raw in-memory snapshot captured by [`CaptureSet::capture_raw`].
pub struct RawSnapshot {
    header: String,
    timestamp: String,
    capture_us: u64,
    entries: Vec<RawThreadEntry>,
}

struct RawThreadEntry {
    id: u32,
    name: String,
    start: usize,
    priority: i32,
    base_priority: i32,
    affinity: usize,
    frames: Vec<u64>,
}

fn is_core_pipeline_thread(name: &str) -> bool {
    matches!(
        name,
        "title-main"
            | "victory-submit"
            | "victory-send"
            | "victory-relay"
            | "victory-present"
            | "victory-late-wait"
            | "victory-textures"
            | "victory-heap-sync"
            | "victory-alias-mapper"
            | "victory-window"
            | "victory-maps-0"
            | "victory-maps-1"
            | "victory-list-urgent-0"
            | "victory-list-urgent-1"
    )
}

fn local_timestamp_hms_ms() -> String {
    // SAFETY: `GetLocalTime` fills the initialized `SYSTEMTIME` struct.
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

type NtGetNextThreadFn = unsafe extern "system" fn(
    process_handle: HANDLE,
    thread_handle: HANDLE,
    desired_access: u32,
    handle_attributes: u32,
    flags: u32,
    new_thread_handle: *mut HANDLE,
) -> i32;

fn nt_get_next_thread_fn() -> Option<NtGetNextThreadFn> {
    static FN: OnceLock<Option<NtGetNextThreadFn>> = OnceLock::new();
    *FN.get_or_init(|| {
        const NTDLL: &[u16] = &[
            b'n' as u16, b't' as u16, b'd' as u16, b'l' as u16, b'l' as u16, b'.' as u16,
            b'd' as u16, b'l' as u16, b'l' as u16, 0,
        ];
        // SAFETY: `ntdll.dll` is always loaded in every Win32 process.
        let ntdll = unsafe { GetModuleHandleW(NTDLL.as_ptr()) };
        if ntdll.is_null() {
            return None;
        }
        // SAFETY: standard NTDLL symbol lookup; verified non-null before transmuting.
        let proc = unsafe { GetProcAddress(ntdll, c"NtGetNextThread".as_ptr().cast()) };
        proc.map(|p| {
            // SAFETY: `NtGetNextThread` matches `NtGetNextThreadFn` ABI on Windows x64.
            unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, NtGetNextThreadFn>(p) }
        })
    })
}

fn loaded_module_ranges() -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    let mut snapshot = INVALID_HANDLE_VALUE;
    for _ in 0..4 {
        // SAFETY: snapshots modules in the current process (`0` -> current PID).
        snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0) };
        if snapshot != INVALID_HANDLE_VALUE {
            break;
        }
        // SAFETY: plain error query.
        if unsafe { GetLastError() } != ERROR_BAD_LENGTH {
            return ranges;
        }
    }
    if snapshot == INVALID_HANDLE_VALUE {
        return ranges;
    }
    // SAFETY: zeroed is a valid `MODULEENTRY32W`; `dwSize` is set before use.
    let mut me: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    me.dwSize = size_of::<MODULEENTRY32W>() as u32;
    // SAFETY: `snapshot` and `me` are valid.
    let mut more = unsafe { Module32FirstW(snapshot, &mut me) } != 0;
    while more {
        let base = me.modBaseAddr as u64;
        let size = u64::from(me.modBaseSize);
        if base != 0 && size != 0 {
            ranges.push((base, base.saturating_add(size)));
        }
        // SAFETY: as above.
        more = unsafe { Module32NextW(snapshot, &mut me) } != 0;
    }
    // SAFETY: we opened `snapshot`.
    unsafe { CloseHandle(snapshot) };
    ranges.sort_unstable();
    ranges.dedup();
    ranges
}

fn query_thread_meta(thread: HANDLE) -> Option<(usize, usize, usize, i32, i32, usize)> {
    let mut info = BasicInfo {
        exit_status: 0,
        teb: std::ptr::null(),
        client_id: [0; 2],
        affinity: 0,
        priority: 0,
        base_priority: 0,
    };
    // SAFETY: writes `BasicInfo` into our stack buffer.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadBasicInformation,
            (&raw mut info).cast(),
            size_of::<BasicInfo>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status != 0 || info.teb.is_null() {
        return None;
    }
    let mut stack_bounds = [0usize; 2];
    let mut read = 0usize;
    // SAFETY: reads `NT_TIB.StackBase` (`teb+8`) and `StackLimit` (`teb+16`) safely via `ReadProcessMemory`.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            info.teb.add(1).cast(),
            stack_bounds.as_mut_ptr().cast(),
            size_of::<[usize; 2]>(),
            &mut read,
        )
    } != 0
        && read == size_of::<[usize; 2]>();
    let (high, low) = if ok {
        (stack_bounds[0], stack_bounds[1])
    } else {
        (0, 0)
    };
    Some((
        info.teb as usize,
        low,
        high,
        info.priority,
        info.base_priority,
        info.affinity,
    ))
}

impl CaptureSet {
    /// Creates a pre-maintained [`CaptureSet`] and performs an initial off-hot-path scan.
    pub fn new(title_range: Option<(usize, usize)>, all_threads: bool) -> Self {
        let mut set = Self {
            title_range,
            all_threads,
            threads: Vec::with_capacity(if all_threads { 64 } else { 24 }),
            modules: Vec::new(),
        };
        set.refresh();
        set
    }

    /// Backwards-compatible alias for [`CaptureSet::new`].
    pub fn open_filtered(title_range: Option<(usize, usize)>, all_threads: bool) -> Self {
        Self::new(title_range, all_threads)
    }

    fn matches_filter(&self, name: &str, start: usize) -> bool {
        let in_title = self
            .title_range
            .is_some_and(|(base, size)| start >= base && start < base.saturating_add(size));
        self.all_threads || in_title || is_core_pipeline_thread(name)
    }

    /// Refreshes loaded PE module bounds and live filtered thread handles off the hot path.
    pub fn refresh(&mut self) {
        let mods = loaded_module_ranges();
        if !mods.is_empty() {
            self.modules = mods;
        }
        let access = THREAD_SUSPEND_RESUME
            | THREAD_GET_CONTEXT
            | THREAD_QUERY_INFORMATION
            | THREAD_SYNCHRONIZE;
        // SAFETY: plain query for the caller's thread ID.
        let me = unsafe { GetCurrentThreadId() };
        let mut existing: HashMap<u32, CapturedThread> =
            self.threads.drain(..).map(|t| (t.id, t)).collect();
        let mut next_list = Vec::with_capacity(existing.len().max(24));
        let mut enumerated_via_nt = false;

        if let Some(nt_next) = nt_get_next_thread_fn() {
            // SAFETY: pseudo handle to the current process.
            let process = unsafe { GetCurrentProcess() };
            let mut cur: HANDLE = std::ptr::null_mut();
            let mut cur_kept = false;
            loop {
                let mut next: HANDLE = std::ptr::null_mut();
                // SAFETY: iterates current process threads; `cur` stays valid until after this call advances it.
                let status = unsafe { nt_next(process, cur, access, 0, 0, &mut next) };
                if !cur.is_null() && !cur_kept {
                    // SAFETY: `cur` was opened by `NtGetNextThread` and not retained in `next_list`.
                    unsafe { CloseHandle(cur) };
                }
                if status != 0 || next.is_null() {
                    break;
                }
                enumerated_via_nt = true;
                cur = next;
                cur_kept = false;
                // SAFETY: `cur` is a valid handle returned by `NtGetNextThread`.
                let id = unsafe { GetThreadId(cur) };
                if id == 0 || id == me {
                    continue;
                }
                if let Some(mut old) = existing.remove(&id) {
                    // SAFETY: checks whether the kept thread has exited.
                    if unsafe { WaitForSingleObject(old.handle, 0) } == WAIT_TIMEOUT {
                        if let Some((teb, low, high, prio, base_prio, aff)) =
                            query_thread_meta(old.handle)
                        {
                            old.teb = teb;
                            if high > low && low != 0 {
                                old.stack_low = low;
                                old.stack_high = high;
                            }
                            old.priority = prio;
                            old.base_priority = base_prio;
                            old.affinity = aff;
                        }
                        next_list.push(old);
                        continue;
                    }
                }
                let name = name_of(cur);
                let start = start_of(cur);
                if self.matches_filter(&name, start)
                    && let Some((teb, stack_low, stack_high, priority, base_priority, affinity)) =
                        query_thread_meta(cur)
                {
                    next_list.push(CapturedThread {
                        id,
                        handle: cur,
                        name,
                        start,
                        teb,
                        stack_low,
                        stack_high,
                        priority,
                        base_priority,
                        affinity,
                    });
                    cur_kept = true;
                }
            }
        }

        if !enumerated_via_nt {
            for id in other_threads() {
                if let Some(mut old) = existing.remove(&id) {
                    // SAFETY: checks whether the kept thread has exited.
                    if unsafe { WaitForSingleObject(old.handle, 0) } == WAIT_TIMEOUT {
                        if let Some((teb, low, high, prio, base_prio, aff)) =
                            query_thread_meta(old.handle)
                        {
                            old.teb = teb;
                            if high > low && low != 0 {
                                old.stack_low = low;
                                old.stack_high = high;
                            }
                            old.priority = prio;
                            old.base_priority = base_prio;
                            old.affinity = aff;
                        }
                        next_list.push(old);
                        continue;
                    }
                }
                // SAFETY: opens a thread of our own process.
                let handle = unsafe { OpenThread(access, 0, id) };
                if handle.is_null() {
                    continue;
                }
                let name = name_of(handle);
                let start = start_of(handle);
                if self.matches_filter(&name, start)
                    && let Some((teb, stack_low, stack_high, priority, base_priority, affinity)) =
                        query_thread_meta(handle)
                {
                    next_list.push(CapturedThread {
                        id,
                        handle,
                        name,
                        start,
                        teb,
                        stack_low,
                        stack_high,
                        priority,
                        base_priority,
                        affinity,
                    });
                } else {
                    // SAFETY: handle opened above and not kept.
                    unsafe { CloseHandle(handle) };
                }
            }
        }

        self.threads = next_list;
    }

    /// Captures all kept thread stacks using cached handles, cached module ranges,
    /// `CONTEXT_CONTROL | CONTEXT_INTEGER`, and zero-syscall [`fast_unwind_into`].
    pub fn capture_fast(&self, header: String) -> RawSnapshot {
        let timestamp = local_timestamp_hms_ms();
        let began = std::time::Instant::now();
        let mut entries = Vec::with_capacity(self.threads.len());
        for t in &self.threads {
            let mut frames = Vec::with_capacity(MAX_FRAMES);
            // SAFETY: `t.handle` is a kept handle to another thread of this process.
            if unsafe { SuspendThread(t.handle) } != u32::MAX {
                // Verify thread has not terminated before reading its TEB stack bounds.
                // SAFETY: `t.handle` is suspended above.
                let alive = unsafe { WaitForSingleObject(t.handle, 0) } == WAIT_TIMEOUT;
                if alive {
                    let (high, low) = if t.teb != 0 {
                        let teb = t.teb as *const usize;
                        // SAFETY: suspended live thread TEB holds `StackBase` (+8) and `StackLimit` (+0x10).
                        unsafe { (teb.add(1).read(), teb.add(2).read()) }
                    } else {
                        (t.stack_high, t.stack_low)
                    };
                    if low != 0 && high > low {
                        // SAFETY: zeroed is a valid `CONTEXT`.
                        let mut context = Aligned(unsafe { std::mem::zeroed() });
                        context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
                        // SAFETY: reads control + integer registers from suspended thread.
                        if unsafe { GetThreadContext(t.handle, &mut context.0) } != 0 {
                            fast_unwind_into(context.0, low, high, &self.modules, &mut frames);
                        }
                    }
                }
                // SAFETY: suspended above.
                unsafe { ResumeThread(t.handle) };
            }
            entries.push(RawThreadEntry {
                id: t.id,
                name: t.name.clone(),
                start: t.start,
                priority: t.priority,
                base_priority: t.base_priority,
                affinity: t.affinity,
                frames,
            });
        }
        RawSnapshot {
            header,
            timestamp,
            capture_us: began.elapsed().as_micros() as u64,
            entries,
        }
    }

    /// Captures all kept thread stacks into RAM with zero symbol resolution or file I/O.
    pub fn capture_raw(&self, header: String) -> RawSnapshot {
        let timestamp = local_timestamp_hms_ms();
        let began = std::time::Instant::now();
        let mut entries = Vec::with_capacity(self.threads.len());
        for t in &self.threads {
            let (frames, (priority, base_priority, affinity)) = frames_of(t.handle);
            entries.push(RawThreadEntry {
                id: t.id,
                name: t.name.clone(),
                start: t.start,
                priority,
                base_priority,
                affinity,
                frames,
            });
        }
        RawSnapshot {
            header,
            timestamp,
            capture_us: began.elapsed().as_micros() as u64,
            entries,
        }
    }
}

/// Symbolizes `snaps` via a local `HashMap` address cache and writes them in the
/// `=== ... ===` / `  thread ...` / `    #N ...` format to `out`.
pub fn write_resolved(snaps: &[RawSnapshot], out: &mut impl std::io::Write) {
    let mut cache: HashMap<usize, String> = HashMap::new();
    let mut resolve = |addr: usize| -> String {
        if let Some(s) = cache.get(&addr) {
            return s.clone();
        }
        let resolved = locate(addr);
        cache.insert(addr, resolved.clone());
        resolved
    };
    for snap in snaps {
        let _ = writeln!(
            out,
            "=== {} ts={} capture_ms={:.2} (threads={}) ===",
            snap.header,
            snap.timestamp,
            snap.capture_us as f64 / 1000.0,
            snap.entries.len()
        );
        for e in &snap.entries {
            let _ = writeln!(
                out,
                "  thread {} \"{}\" start {} priority {} (base {}) affinity {:#x}",
                e.id,
                e.name,
                resolve(e.start),
                e.priority,
                e.base_priority,
                e.affinity
            );
            for (i, &pc) in e.frames.iter().enumerate() {
                let _ = writeln!(out, "    #{i:<2} {}", resolve(pc as usize));
            }
        }
    }
    let _ = out.flush();
}

/// The thread's frames and its current and base scheduling priority (0-31).
pub(crate) fn frames_of(thread: HANDLE) -> (Vec<u64>, (i32, i32, usize)) {
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    let checks = unwind_checks_enabled();
    let mut info: BasicInfo = BasicInfo {
        exit_status: 0,
        teb: std::ptr::null(),
        client_id: [0; 2],
        affinity: 0,
        priority: 0,
        base_priority: 0,
    };
    // Suspended first: a running thread may exit and free its TEB between
    // the query and the read below.
    // SAFETY: a thread of this process that is not this one.
    if unsafe { SuspendThread(thread) } == u32::MAX {
        return (frames, (0, 0, 0));
    }
    // SAFETY: writes `info`, whose layout and size are the system's.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadBasicInformation,
            (&raw mut info).cast(),
            size_of::<BasicInfo>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status != 0 || info.teb.is_null() {
        // SAFETY: suspended above.
        unsafe { ResumeThread(thread) };
        return (frames, (0, 0, 0));
    }
    // SAFETY: the TEB of a suspended thread of this process: its NT_TIB
    // holds the stack base at +8 and the stack limit at +0x10.
    let (high, low) = unsafe { (info.teb.add(1).read(), info.teb.add(2).read()) };
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    // SAFETY: reads and resumes the thread suspended above; nothing until
    // the resume allocates or takes a lock the thread could hold besides
    // the unwinder's own.
    unsafe {
        if GetThreadContext(thread, &mut context.0) != 0 {
            unwind_into(context.0, low, high, &mut frames, checks);
        }
        ResumeThread(thread);
    }
    (frames, (info.priority, info.base_priority, info.affinity))
}

pub(crate) fn start_of(thread: HANDLE) -> usize {
    let mut start = 0usize;
    // SAFETY: writes one pointer-sized start address.
    unsafe {
        NtQueryInformationThread(
            thread,
            ThreadQuerySetWin32StartAddress,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    start
}

pub(crate) fn name_of(thread: HANDLE) -> String {
    let mut name = std::ptr::null_mut();
    // SAFETY: the system allocates the string; we free it with LocalFree.
    unsafe {
        if GetThreadDescription(thread, &mut name) < 0 || name.is_null() {
            return String::new();
        }
        let len = (0..).take_while(|&i| *name.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
        LocalFree(name.cast::<c_void>());
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_threads_stack_unwinds_to_its_start() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let parked = std::thread::spawn(move || {
            // SAFETY: plain query.
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            stop_rx.recv().ok();
        });
        let id = rx.recv().unwrap();
        // SAFETY: a thread of this process.
        let thread = unsafe {
            OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                0,
                id,
            )
        };
        assert!(!thread.is_null());
        let (frames, _) = frames_of(thread);
        // Waiting in the kernel, several frames down from the thread start.
        assert!(frames.len() >= 3, "{frames:?}");
        assert!(start_of(thread) != 0);
        // SAFETY: opened above.
        unsafe { CloseHandle(thread) };
        dump_stacks();
        stop_tx.send(()).unwrap();
        parked.join().unwrap();
    }

    /// Times no `Duration` holds are left out instead of panicking the dump
    /// thread (`from_secs_f64` panicked on `inf`); the rest come in order.
    #[test]
    fn schedules_skip_times_out_of_range() {
        let secs = |list| {
            schedule(list)
                .iter()
                .map(|d| d.as_secs_f64())
                .collect::<Vec<_>>()
        };
        assert_eq!(secs("30, 5,x,-2,inf,NaN,1e20"), [0.0, 5.0, 30.0]);
        assert!(schedule("").is_empty());
    }

    #[test]
    fn capture_set_refresh_and_capture_fast_unwinds_helper_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let parked = std::thread::spawn(move || {
            // SAFETY: plain query.
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            stop_rx.recv().ok();
        });
        let id = rx.recv().unwrap();
        let mut set = CaptureSet::new(None, true);
        set.refresh();
        let snap = set.capture_fast("unit".to_owned());
        let entry = snap
            .entries
            .iter()
            .find(|e| e.id == id)
            .expect("helper thread present in CaptureSet");
        assert!(entry.frames.len() >= 3, "{:?}", entry.frames);
        assert!(snap.capture_us < 50_000, "capture_us={} too slow", snap.capture_us);
        stop_tx.send(()).unwrap();
        parked.join().unwrap();
    }
}
