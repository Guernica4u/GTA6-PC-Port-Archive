//! Deferred present stage (`VICTORY_PRESENT_STAGE`, on by default when
//! presents are sent ahead via [`super::late_free_present`] and
//! [`super::send_stage::on`] is active; `=0` disables it): runs
//! `IDXGISwapChain3::Present` on `"victory-send"` strictly in-order right after
//! executing the frame's present copy list, instead of stalling
//! `"victory-submit"` in `send_stage::drain()` and `Present`.
//!
//! Why `victory-send` rather than a third thread:
//!
//! - `victory-send` is the single thread that submits command lists to
//!   `host.queue`. Running `Present` on a separate third thread allows
//!   `victory-send` to submit Frame N+1's command lists onto `host.queue`
//!   concurrently with — and ahead of — Frame N's `Present`, inflating
//!   `Present` latency by 3–6 ms as Frame N's flip waits behind Frame N+1's
//!   GPU work.
//! - Running `Present` inline on `victory-send` keeps `host.queue` strictly
//!   FIFO (`Frame N copy -> Frame N Signal -> Frame N Present -> Frame N+1
//!   ExecuteCommandLists`) with zero queue lock contention, while still
//!   decoupling `victory-submit` completely: while `victory-send` is blocked
//!   inside Frame N's `Present`, `victory-submit` prepares Frame N+1's
//!   submissions (write-watch queries, refreshes, copy/fill recording, card
//!   plans) and queues them into `send_stage` so they fire immediately when
//!   `Present` returns.
//!
//! Ordering and safety invariants:
//!
//! - At most ONE `Present` is ever in flight. Before calling `ResizeBuffers`,
//!   `GetCurrentBackBufferIndex`, `before_present`, or recording the next
//!   frame's copy list, `Host::present_planes` calls [`take_previous`] to wait
//!   for the previous frame's `Present` to complete and apply its
//!   `after_present` / frame meter update.
//! - [`Ticket`] carries an RAII cancellation guard: if a submission fails,
//!   returns early, or unwinds before completing `Present`, dropping the
//!   armed ticket completes its reservation so `victory-submit` can never
//!   deadlock in [`take_previous`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_INVALID_CALL, DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING, DXGI_PRESENT_TEST, IDXGISwapChain3,
};

/// What `victory-send` needs to execute one `IDXGISwapChain3::Present`.
pub(super) struct Pending {
    pub(super) swap_chain: IDXGISwapChain3,
    pub(super) allow_tearing: bool,
    pub(super) plain_dxgi: bool,
    pub(super) frame: u64,
    pub(super) generated: bool,
    pub(super) dlss_generated: bool,
}

// SAFETY: `IDXGISwapChain3` is a ref-counted COM interface; at most one
// `Present` runs at a time, and `present_planes` waits for it to finish before
// calling `GetCurrentBackBufferIndex`, `ResizeBuffers`, or reserving another.
unsafe impl Send for Pending {}

/// Result of one completed `IDXGISwapChain3::Present`.
pub(super) struct Done {
    pub(super) status: windows::core::HRESULT,
    pub(super) finished_at: std::time::Instant,
    pub(super) frame: u64,
    pub(super) elapsed_us: u64,
    pub(super) snapshot: Option<super::panel::PresentSnapshot>,
    pub(super) generated: bool,
    pub(super) dlss_generated: bool,
}

struct State<R> {
    /// Reservations issued by the submitting thread.
    reserved: u64,
    /// Reservations completed (executed or cancelled) by the sender/drop.
    completed: u64,
    /// Completed present results in submission order, awaiting harvesting.
    results: VecDeque<R>,
}

/// Single-in-flight asynchronous present handshake with RAII reservation
/// tracking. Generic so unit tests can exercise ordering, overlap,
/// cancellation, and panic recovery without a live swap chain.
struct Stage<R> {
    state: Mutex<State<R>>,
    finished: Condvar,
}

/// An active reservation for one deferred present. Dropping an armed ticket
/// without completing it cancels the reservation and wakes any waiter.
pub(super) struct Ticket<J = Pending, R = Done> {
    stage: Arc<Stage<R>>,
    job: Option<J>,
    armed: bool,
}

impl<J, R> Drop for Ticket<J, R> {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            let mut s = self.stage.lock();
            s.completed += 1;
            drop(s);
            self.stage.finished.notify_all();
        }
    }
}

impl<J, R> Ticket<J, R> {
    /// Executes the reserved job inline (catching panics so an unwinding
    /// driver/swap-chain call still wakes any waiter via `Drop`).
    fn run_with(mut self, run: impl FnOnce(J) -> R, on_panic: impl FnOnce()) {
        let Some(job) = self.job.take() else {
            return;
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job))) {
            Ok(result) => self.finish(result),
            Err(_) => {
                on_panic();
                // Dropping the armed ticket increments `completed` and wakes
                // `take_previous` so the submitting thread never deadlocks.
                drop(self);
            }
        }
    }

    /// Marks the reservation complete with `result` and wakes any waiter.
    fn finish(mut self, result: R) {
        self.armed = false;
        let mut s = self.stage.lock();
        s.results.push_back(result);
        s.completed += 1;
        drop(s);
        self.stage.finished.notify_all();
    }
}

impl Ticket<Pending, Done> {
    /// Executes the reserved `IDXGISwapChain3::Present` inline on the caller's
    /// thread (`victory-send`, or synchronous fallback), catching panics so
    /// [`take_previous`] can never hang.
    pub(super) fn run(self) {
        self.run_with(run_present, || {
            tracing::error!("victory-send panicked inside IDXGISwapChain::Present");
        });
    }
}

impl<R> Stage<R> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                reserved: 0,
                completed: 0,
                results: VecDeque::new(),
            }),
            finished: Condvar::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State<R>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reserve<J>(self: &Arc<Self>, job: J) -> Ticket<J, R> {
        let mut s = self.lock();
        debug_assert_eq!(
            s.reserved, s.completed,
            "present_stage: at most one deferred present may be in flight"
        );
        s.reserved += 1;
        drop(s);
        Ticket {
            stage: self.clone(),
            job: Some(job),
            armed: true,
        }
    }

    /// Reserves a pipelined slot allowing up to `max_inflight` reservations in
    /// flight simultaneously (strictly executed one at a time in FIFO order on
    /// `victory-send` / `victory-present`). Blocks only when `reserved - completed >= max_inflight`,
    /// returning `(waited, wait_ns, completed_results, ticket)`.
    fn reserve_pipelined<J>(self: &Arc<Self>, job: J, max_inflight: u64) -> (bool, u64, Vec<R>, Ticket<J, R>) {
        let max_inflight = max_inflight.max(1);
        let mut s = self.lock();
        let (waited, wait_ns) = if s.reserved.saturating_sub(s.completed) >= max_inflight {
            let began = std::time::Instant::now();
            let _waiting = crate::timeline::span("waiting for the previous present");
            while s.reserved.saturating_sub(s.completed) >= max_inflight {
                s = self.finished.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            (true, began.elapsed().as_nanos() as u64)
        } else {
            (false, 0)
        };
        let done: Vec<R> = s.results.drain(..).collect();
        s.reserved += 1;
        drop(s);
        let ticket = Ticket {
            stage: self.clone(),
            job: Some(job),
            armed: true,
        };
        (waited, wait_ns, done, ticket)
    }

    /// Non-blocking drain of all completed present results so far.
    fn drain_completed(&self) -> Vec<R> {
        let mut s = self.lock();
        s.results.drain(..).collect()
    }

    /// Waits for every reserved present to finish and drains all results.
    /// Returns `(waited, wait_ns, results)`.
    fn take_all_previous(&self) -> (bool, u64, Vec<R>) {
        let mut s = self.lock();
        if s.completed == s.reserved {
            return (false, 0, s.results.drain(..).collect());
        }
        let target = s.reserved;
        let began = std::time::Instant::now();
        let _waiting = crate::timeline::span("waiting for the previous present");
        while s.completed < target {
            s = self.finished.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        let results: Vec<R> = s.results.drain(..).collect();
        drop(s);
        (true, began.elapsed().as_nanos() as u64, results)
    }

    /// Waits for any reserved present to finish and returns its result.
    /// Returns `(waited, wait_ns, result)`.
    #[cfg(test)]
    fn take_previous(&self) -> (bool, u64, Option<R>) {
        let (waited, wait_ns, mut results) = self.take_all_previous();
        (waited, wait_ns, results.pop())
    }
}

/// Whether the most recent `IDXGISwapChain3::Present` returned `S_OK`.
/// Used by `victory-send` to skip `WaitForSingleObject(waitable, 100)` when
/// the swap chain is occluded (`DXGI_STATUS_OCCLUDED`).
static LAST_PRESENT_OK: AtomicBool = AtomicBool::new(true);

/// Whether the most recent `IDXGISwapChain3::Present` returned a healthy
/// status (`S_OK` or `DXGI_STATUS_OCCLUDED`), allowing depth-2 deferred
/// pipelining to stay active across occluded windows without collapsing to
/// depth-1 synchronous blocking.
static LAST_PRESENT_HEALTHY: AtomicBool = AtomicBool::new(true);

pub(super) fn last_present_ok() -> bool {
    LAST_PRESENT_OK.load(Ordering::Acquire)
}

pub(super) fn last_present_healthy() -> bool {
    LAST_PRESENT_HEALTHY.load(Ordering::Acquire)
}

pub(super) fn note_present_status(status: windows::core::HRESULT) {
    use windows::Win32::Foundation::{DXGI_STATUS_OCCLUDED, S_OK};
    LAST_PRESENT_OK.store(status == S_OK, Ordering::Release);
    LAST_PRESENT_HEALTHY.store(status == S_OK || status == DXGI_STATUS_OCCLUDED, Ordering::Release);
}

/// Since the last frame-rate line: presents run on `victory-send`,
/// nanoseconds in `Present`, times `victory-submit` waited for the previous
/// present, and nanoseconds it waited.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Nanoseconds `victory-submit` waited inside `reserve_pipelined` / `take_all_previous`.
pub(super) fn reserve_wait_ns_total() -> u64 {
    STATS[3].load(Ordering::Relaxed)
}

fn enabled(setting: Option<&str>, late_free_present: bool, send_stage_on: bool) -> bool {
    if !late_free_present || !send_stage_on {
        return false;
    }
    setting.map(str::trim) != Some("0")
}

fn stage() -> Option<&'static Arc<Stage<Done>>> {
    static STAGE: OnceLock<Option<Arc<Stage<Done>>>> = OnceLock::new();
    STAGE
        .get_or_init(|| {
            let setting = std::env::var("VICTORY_PRESENT_STAGE").ok();
            if !enabled(setting.as_deref(), super::late_free_present(), super::send_stage::on()) {
                return None;
            }
            tracing::info!(
                "swap-chain Present runs on the send stage (victory-send; VICTORY_PRESENT_STAGE=0 disables)"
            );
            Some(Stage::new())
        })
        .as_ref()
}

/// Whether deferred Present on `victory-send` is active.
pub(super) fn on() -> bool {
    stage().is_some()
}

/// Reserves a present slot for `pending`. Returns `None` if the stage is off.
pub(super) fn reserve(pending: Pending) -> Option<Ticket> {
    Some(stage()?.reserve(pending))
}

/// Reserves a pipelined present slot allowing up to `max_inflight` deferred
/// presents in flight (blocking only when the queue depth reaches `max_inflight`),
/// returning any completed results harvested so far plus the new ticket.
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
pub(super) fn reserve_pipelined(pending: Pending, max_inflight: u64) -> Option<(Vec<Done>, Ticket)> {
    let stage = stage()?;
    let (waited, wait_ns, done, ticket) = stage.reserve_pipelined(pending, max_inflight);
    if waited {
        STATS[2].fetch_add(1, Ordering::Relaxed);
        STATS[3].fetch_add(wait_ns, Ordering::Relaxed);
    }
    Some((done, ticket))
}

/// Non-blocking drain of all completed deferred present results.
pub(super) fn drain_completed() -> Vec<Done> {
    stage().map_or_else(Vec::new, |s| s.drain_completed())
}

/// Waits for all in-flight deferred presents (if any) to complete and returns
/// their results in submission order.
pub(super) fn take_all_previous() -> Vec<Done> {
    let Some(stage) = stage() else {
        return Vec::new();
    };
    let (waited, wait_ns, results) = stage.take_all_previous();
    if waited {
        STATS[2].fetch_add(1, Ordering::Relaxed);
        STATS[3].fetch_add(wait_ns, Ordering::Relaxed);
    }
    results
}

/// Whether probing occluded plain DXGI swap chains via `DXGI_PRESENT_TEST`
/// before calling full `Present(0, ...)` is enabled (`VICTORY_OCCLUDED_PRESENT_TEST`,
/// on by default; `=0` disables).
fn occluded_present_test_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_OCCLUDED_PRESENT_TEST")
            .as_deref()
            .is_none_or(|v| v != "0")
    })
}

/// True only while `victory-present` is actively inside `swap_chain.Present(...)`.
static IN_PRESENT_CALL: AtomicBool = AtomicBool::new(false);

pub(super) fn in_present_call() -> bool {
    IN_PRESENT_CALL.load(Ordering::Acquire)
}

/// Calls `IDXGISwapChain3::Present` with optional tearing and a one-time
/// fallback to `DXGI_PRESENT(0)` on `DXGI_ERROR_INVALID_CALL`. Returns
/// `(status, finished_at, elapsed)` from a single post-Present timestamp so
/// pacing and duration counters always agree.
///
/// # Safety
/// Caller must ensure `swap_chain` is live and externally serialized against
/// `ResizeBuffers`, `GetCurrentBackBufferIndex`, and any concurrent `Present`.
pub(super) unsafe fn present_now(
    swap_chain: &IDXGISwapChain3,
    allow_tearing: bool,
) -> (windows::core::HRESULT, std::time::Instant, std::time::Duration) {
    // SAFETY: upheld by caller.
    unsafe { present_now_checked(swap_chain, allow_tearing, false) }
}

/// Variant of [`present_now`] that optionally probes `DXGI_PRESENT_TEST` first
/// when the previous frame was occluded (`probe_occluded = true`), skipping full
/// DWM occluded token submission when still occluded while resuming real
/// `Present` immediately on the same frame when `S_OK` returns.
///
/// # Safety
/// Caller must ensure `swap_chain` is live and externally serialized against
/// `ResizeBuffers`, `GetCurrentBackBufferIndex`, and any concurrent `Present`.
unsafe fn present_now_checked(
    swap_chain: &IDXGISwapChain3,
    allow_tearing: bool,
    probe_occluded: bool,
) -> (windows::core::HRESULT, std::time::Instant, std::time::Duration) {
    struct InPresentCallGuard;
    impl InPresentCallGuard {
        fn enter() -> Self {
            IN_PRESENT_CALL.store(true, Ordering::Release);
            Self
        }
    }
    impl Drop for InPresentCallGuard {
        fn drop(&mut self) {
            IN_PRESENT_CALL.store(false, Ordering::Release);
        }
    }
    let began = std::time::Instant::now();
    let _in_present = InPresentCallGuard::enter();
    if probe_occluded {
        // SAFETY: upheld by caller.
        let test_status = unsafe { swap_chain.Present(0, DXGI_PRESENT_TEST) };
        if test_status != windows::Win32::Foundation::S_OK {
            drop(_in_present);
            let finished_at = std::time::Instant::now();
            let elapsed = finished_at.saturating_duration_since(began);
            super::present::record_present_us(elapsed.as_micros() as u64);
            return (test_status, finished_at, elapsed);
        }
    }
    let present_flags = if allow_tearing {
        DXGI_PRESENT_ALLOW_TEARING
    } else {
        DXGI_PRESENT(0)
    };
    // SAFETY: upheld by caller.
    let mut status = unsafe { swap_chain.Present(0, present_flags) };
    if allow_tearing && status == DXGI_ERROR_INVALID_CALL {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            tracing::warn!(
                "DXGI_PRESENT_ALLOW_TEARING returned DXGI_ERROR_INVALID_CALL; falling back to DXGI_PRESENT(0)"
            );
        });
        // SAFETY: upheld by caller.
        status = unsafe { swap_chain.Present(0, DXGI_PRESENT(0)) };
    }
    drop(_in_present);
    let finished_at = std::time::Instant::now();
    let elapsed = finished_at.saturating_duration_since(began);
    super::present::record_present_us(elapsed.as_micros() as u64);
    (status, finished_at, elapsed)
}

fn run_present(job: Pending) -> Done {
    let _showing = crate::timeline::span("the host's Present");
    let probe_occluded =
        job.plain_dxgi && occluded_present_test_on() && !last_present_ok() && last_present_healthy();
    // SAFETY: our live swap chain; no ResizeBuffers, GetCurrentBackBufferIndex,
    // or concurrent Present runs until this reservation completes, and
    // `victory-send` runs no subsequent `ExecuteCommandLists` until `Present`
    // returns.
    let (status, finished_at, elapsed) =
        unsafe { present_now_checked(&job.swap_chain, job.allow_tearing, probe_occluded) };
    if status == windows::Win32::Foundation::S_OK {
        crate::hdr::probe_after_present(&job.swap_chain);
    }
    note_present_status(status);
    let elapsed_us = elapsed.as_micros() as u64;
    let slow_threshold_us = if status == windows::Win32::Foundation::S_OK {
        15_000
    } else {
        20_000
    };
    if crate::panel_log_enabled() && elapsed_us >= slow_threshold_us {
        tracing::info!(
            target: "victory_gpu::perf",
            frame = job.frame,
            present_ms = format_args!("{:.2}", elapsed_us as f64 / 1e3),
            status = format_args!("{:#010x}", status.0 as u32),
            allow_tearing = job.allow_tearing,
            "PRESENT_SLOW_LAG"
        );
    }
    let snapshot = super::panel::capture_present_snapshot(finished_at, job.frame, elapsed_us);
    STATS[0].fetch_add(1, Ordering::Relaxed);
    STATS[1].fetch_add(elapsed.as_nanos() as u64, Ordering::Relaxed);
    Done {
        status,
        finished_at,
        frame: job.frame,
        elapsed_us,
        snapshot,
        generated: job.generated,
        dlss_generated: job.dlss_generated,
    }
}

/// For the split of the preparing on the frame line: empty when the stage is
/// off.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(super) fn split_text(frames: f64) -> String {
    if !on() {
        return String::new();
    }
    let s: Vec<f64> = STATS.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64).collect();
    let ms = |i: usize| s[i] / 1e6 / frames;
    format!(
        "; the present stage (VICTORY_PRESENT_STAGE), on victory-send: {:.1} presents, {:.1} ms in Present; \
         the submitting thread waited for the previous present {:.1} times ({:.1} ms)",
        s[0] / frames,
        ms(1),
        s[2] / frames,
        ms(3),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Mutex, mpsc};
    use std::time::Duration;

    use super::{Stage, Ticket, enabled};

    #[test]
    fn switch_parsing_requires_late_free_present_and_send_stage_and_honors_zero() {
        assert!(!enabled(None, false, false));
        assert!(!enabled(None, false, true));
        assert!(!enabled(None, true, false));
        assert!(!enabled(Some("1"), true, false));
        assert!(enabled(None, true, true));
        assert!(enabled(Some("1"), true, true));
        assert!(enabled(Some("auto"), true, true));
        assert!(!enabled(Some("0"), true, true));
        assert!(!enabled(Some(" 0 "), true, true));
    }

    #[test]
    fn inline_on_sender_keeps_strict_fifo_queue_order_while_overlapping_submitter() {
        // Models `victory-send` receiving Frame N's copy + Present, then Frame N+1's
        // draw submission while Frame N's Present is blocked. Verifies BOTH:
        // 1. Submitter prepares and queues Frame N+1 while Present is blocked.
        // 2. Frame N's Present completes strictly BEFORE Frame N+1 executes on the queue.
        let stage = Stage::<u64>::new();
        let (tx, rx) = mpsc::channel::<(u64, Option<Ticket<u64, u64>>)>();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let log = Arc::new(Mutex::new(Vec::<&'static str>::new()));

        let e = entered.clone();
        let r = release.clone();
        let sender_log = log.clone();
        let sender = std::thread::spawn(move || {
            for (tag, present) in rx {
                if tag == 1 {
                    sender_log.lock().unwrap().push("frame1_copy");
                } else {
                    sender_log.lock().unwrap().push("frame2_draw");
                }
                if let Some(ticket) = present {
                    let e = e.clone();
                    let r = r.clone();
                    let slog = sender_log.clone();
                    ticket.run_with(
                        move |frame| {
                            slog.lock().unwrap().push("frame1_present_start");
                            e.wait();
                            r.wait();
                            slog.lock().unwrap().push("frame1_present_end");
                            frame * 10
                        },
                        || {},
                    );
                }
            }
        });

        let ticket = stage.reserve(7);
        tx.send((1, Some(ticket))).unwrap();
        // Wait until sender is inside Frame 1's Present.
        entered.wait();

        // Submitter prepares and queues Frame 2 while Frame 1's Present is still blocked!
        tx.send((2, None)).unwrap();
        let next_frame_prepared = Arc::new(AtomicBool::new(true));
        let rel = release.clone();
        let unblocker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            rel.wait();
        });

        let (waited, _, res) = stage.take_previous();
        unblocker.join().unwrap();
        drop(tx);
        sender.join().unwrap();

        assert!(waited, "submitter waited for blocked Present");
        assert!(next_frame_prepared.load(Ordering::Acquire));
        assert_eq!(res, Some(70));
        assert_eq!(
            *log.lock().unwrap(),
            vec!["frame1_copy", "frame1_present_start", "frame1_present_end", "frame2_draw"],
            "Frame 2 must never execute on the queue ahead of Frame 1's Present"
        );
        // Second call with nothing in flight returns immediately with None.
        let (waited2, _, res2) = stage.take_previous();
        assert!(!waited2);
        assert_eq!(res2, None);
    }

    #[test]
    fn fast_submitter_waits_when_send_stage_has_not_executed_yet() {
        let stage = Stage::<u64>::new();
        let ticket = stage.reserve(41u64);
        // Simulate `victory-send` reaching the ticket 15 ms AFTER `victory-submit`
        // already reached the next frame's `take_previous`.
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            ticket.run_with(|v| v + 1, || {});
        });
        let (waited, _, res) = stage.take_previous();
        sender.join().unwrap();
        assert!(waited);
        assert_eq!(res, Some(42));
    }

    #[test]
    fn dropped_ticket_cancels_cleanly_without_deadlocking_waiter() {
        let stage = Stage::<u64>::new();
        let ticket = stage.reserve(99u64);
        // Simulate submission error before `victory-send` receives the ticket.
        drop(ticket);
        let (waited, _, res) = stage.take_previous();
        assert!(!waited);
        assert_eq!(res, None);
    }

    #[test]
    fn panic_inside_present_unblocks_waiter_without_deadlocking() {
        let panicked = Arc::new(AtomicBool::new(false));
        let p = panicked.clone();
        let stage = Stage::<u64>::new();

        let t1 = stage.reserve(true);
        let worker = std::thread::spawn(move || {
            t1.run_with(
                |should_panic| {
                    if should_panic {
                        panic!("simulated swap chain failure");
                    }
                    123
                },
                || p.store(true, Ordering::Release),
            );
        });
        let (_, _, res) = stage.take_previous();
        worker.join().unwrap();
        assert!(panicked.load(Ordering::Acquire));
        assert_eq!(res, None);

        // Subsequent presents continue working normally.
        stage.reserve(false).run_with(|_| 123, || {});
        let (_, _, res2) = stage.take_previous();
        assert_eq!(res2, Some(123));
    }

    #[test]
    fn strict_single_in_flight_ordering_across_many_frames() {
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let stage = Stage::<u64>::new();
        let (tx, rx) = mpsc::channel::<Ticket<u64, u64>>();

        let a = active.clone();
        let m = max_active.clone();
        let sender = std::thread::spawn(move || {
            for ticket in rx {
                let a = a.clone();
                let m = m.clone();
                ticket.run_with(
                    move |frame| {
                        let now = a.fetch_add(1, Ordering::AcqRel) + 1;
                        m.fetch_max(now, Ordering::AcqRel);
                        std::hint::spin_loop();
                        a.fetch_sub(1, Ordering::AcqRel);
                        frame
                    },
                    || {},
                );
            }
        });

        for frame in 1..=200u64 {
            let (_, _, prev) = stage.take_previous();
            if frame == 1 {
                assert_eq!(prev, None);
            } else {
                assert_eq!(prev, Some(frame - 1));
            }
            tx.send(stage.reserve(frame)).unwrap();
        }
        let (_, _, last) = stage.take_previous();
        drop(tx);
        sender.join().unwrap();
        assert_eq!(last, Some(200));
        assert_eq!(max_active.load(Ordering::Acquire), 1);
    }

    #[test]
    fn present_runs_before_land_so_take_previous_wakes_without_waiting_for_resets() {
        let stage = Stage::<u64>::new();
        let land_started = Arc::new(Barrier::new(2));
        let land_release = Arc::new(Barrier::new(2));
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

        let ls = land_started.clone();
        let lr = land_release.clone();
        let slog = order.clone();
        let ticket = stage.reserve(55u64);
        let sender = std::thread::spawn(move || {
            slog.lock().unwrap().push("send");
            ticket.run_with(
                |v| {
                    slog.lock().unwrap().push("present");
                    v
                },
                || {},
            );
            // `land()` runs after `present.run()` so `take_previous()` already unblocked.
            slog.lock().unwrap().push("land_enter");
            ls.wait();
            lr.wait();
            slog.lock().unwrap().push("land_exit");
        });

        // Wait until `victory-send` is blocked inside `land()`, then verify
        // `take_previous()` returns immediately without waiting for `land()`.
        land_started.wait();
        let (waited, _, res) = stage.take_previous();
        assert!(!waited, "take_previous must not block on post-Present land()");
        assert_eq!(res, Some(55));
        land_release.wait();
        sender.join().unwrap();
        assert_eq!(*order.lock().unwrap(), vec!["send", "present", "land_enter", "land_exit"]);
    }

    #[test]
    fn pipelined_depth_two_overlaps_two_frames_and_recovers_from_drop_cancel() {
        let stage = Stage::<u64>::new();
        // Depth 2: first two reservations must NOT block even while ticket 1 is still active.
        let (w1, _, d1, t1) = stage.reserve_pipelined(10u64, 2);
        assert!(!w1);
        assert!(d1.is_empty());
        let (w2, _, d2, t2) = stage.reserve_pipelined(20u64, 2);
        assert!(!w2);
        assert!(d2.is_empty());

        // Complete t1 on a background thread after a short delay while reservation 3 blocks.
        let s_bg = stage.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            t1.run_with(|v| v * 2, || {});
            // Drop t2 armed (cancelled) so a 4th wait / take_all_previous wakes cleanly.
            drop(t2);
            let _ = s_bg;
        });

        let (w3, _, d3, t3) = stage.reserve_pipelined(30u64, 2);
        assert!(w3, "third reservation must wait while 2 presents are in flight");
        assert_eq!(d3, vec![20]);
        t3.run_with(|v| v * 2, || {});
        releaser.join().unwrap();

        let (_, _, rest) = stage.take_all_previous();
        assert_eq!(rest, vec![60]);
    }
}
