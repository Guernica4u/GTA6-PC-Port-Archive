//! The last title-facing D3D12 call, kept always on for the freeze report:
//! a few relaxed atomic stores on the hot record path (an enum code and the
//! thread), no allocation, no diagnostics feature.

use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

static OP: AtomicU32 = AtomicU32::new(0);
static TID: AtomicU32 = AtomicU32::new(0);

/// Records that the title just made call `op` (see [`last`] for the names).
pub(crate) fn note(op: u8) {
    // SAFETY: plain query.
    let tid = unsafe { GetCurrentThreadId() };
    OP.store(u32::from(op), Ordering::Relaxed);
    TID.store(tid, Ordering::Relaxed);
}

/// The last recorded call as a report line.
pub(crate) fn last() -> String {
    let op = OP.load(Ordering::Relaxed);
    if op == 0 {
        return "no title call recorded yet\\n".to_owned();
    }
    let name = match op {
        1 => "ExecuteCommandLists",
        2 => "Queue::Signal",
        3 => "Queue::Wait",
        4 => "Present",
        5 => "DrawInstanced",
        6 => "Dispatch",
        7 => "DispatchMesh",
        8 => "Close",
        9 => "ResourceBarrier",
        10 => "CopyResource",
        _ => "a recorded call",
    };
    format!("{name} (thread {})\\n", TID.load(Ordering::Relaxed))
}
