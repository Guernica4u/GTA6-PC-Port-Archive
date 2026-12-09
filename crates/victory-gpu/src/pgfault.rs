//! The process's page-fault count and resident bytes, for the bench's
//! per-spot metric and the periodic memory line.
//!
//! `PageFaultCount` in `PROCESS_MEMORY_COUNTERS` counts both hard and soft
//! faults and only grows, so the difference between two reads is what a
//! stretch of the title ran through: the metric a plan that pins hot pages
//! has to move (`BENCH_SPOT_END`/`BENCH_SCORECARD`, `copystat`'s line).
//! `WorkingSetSize` is the same structure's resident bytes at the read.
//! `None` when the question fails (an old host, a restricted process).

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

/// The process's page fault count since it started (`PageFaultCount`: soft and
/// hard faults together). 0 when the system will not say.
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
