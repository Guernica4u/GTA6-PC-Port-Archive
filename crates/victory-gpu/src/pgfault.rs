//! The process's page-fault count and resident bytes, for the bench's
//! per-spot metric and the periodic memory line.
//!
//! `PageFaultCount` in `PROCESS_MEMORY_COUNTERS` counts **both hard and soft
//! faults together** and only grows, so the difference between two reads is
//! what a stretch of the title ran through: the metric a plan that pins hot
//! pages has to move (`BENCH_SPOT_END`/`BENCH_SCORECARD`, `copystat`'s line).
//! `WorkingSetSize` is the same structure's resident bytes at the read.
//! `None` when the question fails (an old host, a restricted process).
//!
//! Hard/soft split — not attempted, because Windows does not expose it cheaply
//! for our own process. `GetProcessMemoryInfo`/`K32GetProcessMemoryInfo`
//! (Microsoft Learn, `PROCESS_MEMORY_COUNTERS`) has only the combined
//! `PageFaultCount`; the Process performance object's `Page Faults/sec` says
//! the same ("the total number of faults (hard and soft faults)"). The
//! hard-fault-only count lives in `SYSTEM_PROCESS_INFORMATION.HardFaultCount`,
//! which needs a system-wide `NtQuerySystemInformation(SystemProcessInformation)`
//! enumeration (the structure is undocumented and the buffer grows with every
//! process on the PC) — not a per-metric read we can afford per spot, and not
//! something to fake with a working-set or I/O count that means something
//! else. **Caveat:** a drop in this counter can be fewer soft faults
//! (working-set trimming and cheap re-touches) and does not by itself prove
//! avoided paging; the claim has to be supported by the frame-time tail at the
//! same draw-matched spot, and (if paging is the question) by
//! `Memory\Pages Input/sec` or an ETW page-fault trace, not by this number
//! alone.
//!
//! The P3 source audit (2026-12-10) asked for the missing pinning evidence and
//! said plainly what it is worth: `hotlock::evidence` now reports what
//! `VICTORY_LOCK_HOT` pinned, in which state (active or retained), at what
//! size, at what `VirtualLock` cost and with which raw Win32 errors, but this
//! counter still cannot show that those pages are behind copy stalls. A drop
//! here is **not** a fewer-soft-faults claim: soft faults are exactly what
//! working-set touches and cheap re-touches produce, and both are in this
//! number. Any claim that pinning avoided paging has to come from a paging
//! trace (`Memory\Pages Input/sec`, an ETW page-fault trace) paired with the
//! frame-time tail at the same draw-matched spot; the combined count may only
//! be reported as what it is, faults of both kinds together.
//!
//! Sources: Microsoft Learn `PROCESS_MEMORY_COUNTERS` (psapi.h),
//! `GetProcessMemoryInfo`, `NtQuerySystemInformation` and the Process object's
//! `Page Faults/sec` counter; `SYSTEM_PROCESS_INFORMATION.HardFaultCount` as
//! used by Chromium's `base/process/process_metrics_win.cc`.

/// This process's `(page faults, working set bytes)`, or `None` when the
/// system will not say.
fn counters() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    let asked = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (asked != 0).then_some((u64::from(c.PageFaultCount), c.WorkingSetSize as u64))
}

/// The process's page fault count since it started. `PageFaultCount` counts
/// soft and hard faults together (see the module note: Windows has no cheap
/// per-process hard-fault counter), so this alone cannot attribute a hitch
/// reduction to avoided paging. 0 when the system will not say.
pub fn page_faults() -> u64 {
    counters().map_or(0, |(faults, _)| faults)
}

/// The process's working set (resident) bytes now. 0 when the system will not
/// say.
pub fn resident_bytes() -> u64 {
    counters().map_or(0, |(_, resident)| resident)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two reads are one question of the same process: the fault count
    /// only grows and the resident bytes are a working set's size.
    #[test]
    fn the_counters_are_of_this_process_and_only_grow() {
        let Some((first, resident)) = counters() else {
            eprintln!("skip: this process cannot ask K32GetProcessMemoryInfo");
            return;
        };
        assert!(resident > 0, "a running process has resident bytes");
        let _ = vec![0u8; 1 << 20];
        let (again, _) = counters().expect("the counters were readable a moment ago");
        assert!(again >= first, "page faults do not go back: {first} -> {again}");
        assert!(page_faults() >= again, "the public read is the same question");
        assert!(resident_bytes() > 0, "the process has resident bytes");
    }
}
