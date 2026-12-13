//! The send stage (`VICTORY_SEND_STAGE=1`; off by default; does nothing
//! without [`super::late`]): the end of a submission sent ahead goes to a
//! thread of its own ("victory-send"), strictly in the order the
//! submissions were prepared.
//!
//! The thread that prepares submissions ("victory-submit") was the frame's
//! limit: 30-38 ms of work a frame in busy scenes while the title waited
//! 13-26 ms at each present and the card stood idle 22-35 ms. The last part
//! of each submission, the wait for the heaps' records (`SyncedHeaps`), the
//! slots that waited for a texture's host copy, `ExecuteCommandLists` per
//! part and the fence's signal, and the landed lists' reset, does not need
//! the submission lock: here it runs beside the preparing of the next
//! submission.
//!
//! What stays with the preparing thread, in order, and why that is enough:
//!
//! - The submission's fence value is given there (`*submitted += 1`) and its
//!   flight joins the line (`LINE`) there, before the next submission is
//!   looked at: that one's `late_blocked`, card-step and stale checks see
//!   what this one declared. The relay and the settling thread wait for a
//!   value with `SetEventOnCompletion`, which is fine for a value not
//!   signalled yet, and every value given out is handed here and signalled
//!   (a job is never dropped; a failed signal ends the run).
//! - Everything else that goes to the drawing queue first waits until what
//!   was handed here is on it ([`drain`]): a settle (and so every
//!   submission waited for, a present waited for, the sweep, a resize), the
//!   sends to copies in the card's memory (`Host::card_before`, so
//!   `QUEUE_ORDER` keeps its meaning: what it numbers goes to the queue
//!   under it, behind every earlier submission), a present sent ahead
//!   (`Host::execute_own` returns only once its copy is on the queue, so
//!   DXGI's Present follows every earlier `ExecuteCommandLists`).
//! - A step of the next submission that writes a heap's title memory first
//!   waits for the round of the heaps' records handed here
//!   ([`before_heap_write`]): that round must not see records written for a
//!   later submission.
//! - The relay's fetch on the drawing queue says which flights it ran behind
//!   by the last value really signalled ([`sent_fence`]), not by the line.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATES,
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::core::Interface;

/// Whether the send stage is on: `VICTORY_SEND_STAGE=1`, submissions are
/// sent ahead ([`super::late`]) and its thread could be started.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if !std::env::var_os("VICTORY_SEND_STAGE").is_some_and(|v| v == "1") {
            return false;
        }
        if !super::late() {
            tracing::info!("VICTORY_SEND_STAGE=1 does nothing: submissions are not sent ahead (VICTORY_LATE_WAIT, VICTORY_RELAY)");
            return false;
        }
        match std::thread::Builder::new().name("victory-send".into()).spawn(worker) {
            Ok(_) => {
                tracing::info!(
                    "the end of each submission (the wait for the heaps' records, the lists sent, the landed lists reset) is done by a thread of its own (VICTORY_SEND_STAGE=1)"
                );
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no thread for the send stage: submissions are sent by the preparing thread (VICTORY_SEND_STAGE=1)");
                false
            }
        }
    })
}

/// Whether mergeable `card_before` `pre_sync` lists are folded into the main
/// submission's `ExecuteCommandLists` batch (`VICTORY_MERGE_PRE_SYNC=0`
/// disables; on by default).
pub(super) fn merge_pre_sync() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var_os("VICTORY_MERGE_PRE_SYNC").is_some_and(|v| v == "0"))
}

/// A `card_before` sync command list handed to `victory-send`, either already
/// closed or left open (`sync_can_merge`) so `prepare()` can append a leading
/// `preludes[0]` batch directly onto its tail before closing once.
pub(super) enum PreSyncList {
    Closed(ID3D12CommandList),
    Open(ID3D12GraphicsCommandList),
}

// SAFETY: D3D12 command lists are free-threaded and owned by the submission's `Flight`.
unsafe impl Send for PreSyncList {}

impl PreSyncList {
    fn close_into_cmd(self) -> windows::core::Result<ID3D12CommandList> {
        match self {
            Self::Closed(cmd) => Ok(cmd),
            Self::Open(list) => {
                // SAFETY: open `pre_sync` list whose referenced resources stay live in `Flight`.
                unsafe { list.Close()? };
                list.cast()
            }
        }
    }
}

/// Deferred `card_before` sync work executed on `victory-send` before the
/// submission's lists, avoiding a `send_stage::drain()` stall on `victory-submit`.
pub(super) struct PreSync {
    pub(super) up_wait: Option<(windows::Win32::Graphics::Direct3D12::ID3D12Fence, u64)>,
    pub(super) sync: Option<PreSyncList>,
    /// True when `sync` transitioned all written buffers back to `COMMON` so it
    /// can be prepended into the submission's `ExecuteCommandLists` call when
    /// running on the same queue with no cross-queue waits or `extra` lists.
    pub(super) sync_can_merge: bool,
    /// Host queue (`GRAPHICS` or `COMPUTE`) that executes `sync` and owns `up_wait`.
    pub(super) sync_queue: usize,
    /// Cross-queue fence value `sync_queue` must wait on before `sync` executes (0: none).
    pub(super) sync_wait_other: u64,
    pub(super) sync_wait_why: usize,
    pub(super) extra: Vec<ID3D12CommandList>,
    pub(super) sent_as: u64,
}

/// A work command list left open by `HostList::close()` so `victory-send` can
/// append the next prelude batch onto its tail and close it once before
/// `ExecuteCommandLists`, eliminating mid-submission prelude command lists.
pub(super) struct TailClose {
    pub(super) rec: super::rec::Rec,
    pub(super) batch: Option<super::PreludeBatch>,
    pub(super) timer: Option<std::sync::Arc<super::gpu_timings::ListTimer>>,
    /// Conservative upper bound on un-drained producer stages (`STAGE_*` low
    /// nibble) propagated across preceding lists in submission order.
    pub(super) stage_cap: u16,
}

// SAFETY: `Rec` wraps `Arc<RecInner>` (free-threaded D3D12 list + Mutex) and
// `PreludeBatch` is `Send`; resources stay alive in the submission's `Flight`.
unsafe impl Send for TailClose {}

/// Plain single-plane swap-chain copy deferred onto `victory-send` so
/// `victory-submit` does not block on Frame N-1's `Present`, waitable object,
/// `GetCurrentBackBufferIndex`, or `Host::submit`. Fuses directly onto Frame N's
/// open `TailClose` when available (0 extra command lists / `ExecuteCommandLists`).
pub(super) struct DeferredCopy {
    pub(super) texture: ID3D12Resource,
    pub(super) state: D3D12_RESOURCE_STATES,
    pub(super) swap_chain: IDXGISwapChain3,
    pub(super) waitable: Option<usize>,
    pub(super) max_latency: u32,
    pub(super) overlay: Option<std::sync::Arc<crate::overlay::paint::DeferredOverlay>>,
}

// SAFETY: D3D12/DXGI COM interfaces are ref-counted and free-threaded; swap-chain
// calls run strictly on `victory-send` after `present_worker_wait_idle()`, and
// `waitable` stays owned by `Presenter` until `finish_previous` + `settle`.
unsafe impl Send for DeferredCopy {}

/// What is left of a submission once it is prepared.
pub(super) struct Job {
    /// Target host queue (`crate::queues::GRAPHICS` or `COMPUTE`).
    pub(super) queue: usize,
    /// If `pre.extra` runs on `GRAPHICS`, the compute fence value `GRAPHICS`
    /// must wait for before running `pre.extra` (0: none).
    pub(super) pre_wait_compute: u64,
    /// If a `COMPUTE` submission placed `pre.extra` (or a graphics-only
    /// `sync`) on `GRAPHICS`, the graphics fence value to signal after it
    /// so `COMPUTE` waits behind it (0: none).
    pub(super) pre_sync_signal: u64,
    /// Fence value on `other(queue)` that `queue` must wait for before
    /// executing `lists` (0: none), and the wait reason (`crate::queues::WHY_*`).
    pub(super) wait_other: u64,
    pub(super) wait_why: usize,
    /// Deferred card-copy sync list + optional up-queue fence wait.
    pub(super) pre_sync: Option<PreSync>,
    /// The round of the heaps' records the lists need; waited for first.
    pub(super) heaps: crate::descriptor::SyncedHeaps,
    /// `crate::port_journal::on()` when it was begun.
    pub(super) heaps_on: bool,
    /// The textures made since the last submission, whose waiting slots are
    /// made before the lists run (`crate::descriptor::take_made_late`).
    pub(super) made: Vec<usize>,
    /// Deferred prelude recordings `(index_in_lists, batch)` recorded on
    /// `victory-send` in parallel with `heaps` before `ExecuteCommandLists`.
    pub(super) preludes: Vec<(usize, super::PreludeBatch)>,
    /// Coalesced mid-batch `pre_sync` lists `(index_in_lists, sync, optional_fused_prelude0)`
    /// spliced between merged graphics jobs after `WaitForAll` and closed in `prepare()`.
    pub(super) mid_syncs: Vec<(usize, PreSyncList, Option<super::PreludeBatch>)>,
    /// Deferred work-list closes with optional fused tail prelude batches.
    pub(super) tail_closes: Vec<TailClose>,
    /// True when `tail_closes.last()` is the exact final list in `lists` and
    /// can safely absorb a coalesced next job's leading prelude batch.
    pub(super) tail_can_fuse: bool,
    /// True when a title memory-value wait preceded this submission's first
    /// part, requiring a full `WaitForAll` drain if coalesced behind an earlier
    /// graphics job.
    pub(super) needs_full_wait: bool,
    pub(super) lists: Vec<Option<ID3D12CommandList>>,
    /// Where a part begins in `lists`: each goes in a call of its own.
    pub(super) cuts: Vec<usize>,
    /// Monotonic submission number (`STARTED`/`FINISHED` domain) used to track
    /// pooled prelude allocators/lists and prefill upload buffer lifetime.
    pub(super) submission: u64,
    /// The value signalled on the host's fence behind them (may advance faster
    /// than `submission` when cross-queue pre-sync signals are issued).
    pub(super) value: u64,
    /// Snapshot of copy-queue upload sequence queued before this submission was
    /// prepared (`0` for host-owned/empty submissions that need no texture land).
    pub(super) ahead_seq: u64,
    /// Optional plain single-plane swap-chain copy to record on `victory-send`
    /// (fused onto Frame N's open `TailClose` when available).
    pub(super) deferred_copy: Option<DeferredCopy>,
    /// Optional swap-chain present to run inline on `victory-send` once this
    /// job's lists have been executed and signalled on `host.queue` (strictly
    /// before popping any subsequent frame's submissions).
    pub(super) post_present: Option<super::present_stage::Ticket>,
    /// True when `behind` observed that the immediate next item on
    /// `victory-submit` is a `Present`, so `victory-send` waits briefly on
    /// `MORE` to fuse the imminent `present_copy` onto this graphics batch.
    pub(super) followed_by_present: bool,
    /// For the timeline.
    #[cfg(feature = "diagnostics")]
    pub(super) stamp: Option<usize>,
}

/// Prefill upload buffers created while recording preludes on `victory-send`,
/// kept alive until their submission finishes on the card.
struct KeptPrefills(VecDeque<(u64, Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>)>);
// SAFETY: D3D12 resources are free-threaded; guarded by mutex.
unsafe impl Send for KeptPrefills {}

static PRELUDE_KEPT: Mutex<KeptPrefills> = Mutex::new(KeptPrefills(VecDeque::new()));

struct KeptPresent(
    VecDeque<(
        u64,
        Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>,
        Option<std::sync::Arc<crate::overlay::paint::DeferredOverlay>>,
    )>,
);
// SAFETY: D3D12 resources and `DeferredOverlay` are free-threaded; guarded by mutex.
unsafe impl Send for KeptPresent {}

/// Swap-chain back buffers, source textures, and deferred overlay snapshots
/// retained by deferred `present_copy` commands until their graphics fence
/// completes (or drained explicitly right after `settle_now` before
/// `ResizeBuffers` / shutdown).
static PRESENT_KEPT: Mutex<KeptPresent> = Mutex::new(KeptPresent(VecDeque::new()));

struct PresentCopySlot {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    timer: Option<std::sync::Arc<super::gpu_timings::ListTimer>>,
    flown_fence: u64,
}

// SAFETY: D3D12 allocators/lists are free-threaded and only touched on
// `victory-send` once `host.fence.GetCompletedValue() >= flown_fence`.
unsafe impl Send for PresentCopySlot {}

static PRESENT_COPY_POOL: Mutex<Vec<PresentCopySlot>> = Mutex::new(Vec::new());

fn release_prefills() {
    let finished = super::FINISHED.load(Ordering::Acquire);
    let mut done = Vec::new();
    let mut kept = PRELUDE_KEPT.lock().unwrap_or_else(|e| e.into_inner());
    while kept.0.front().is_some_and(|(s, _)| *s <= finished) {
        if let Some((_, res)) = kept.0.pop_front() {
            done.push(res);
        }
    }
    drop(kept);
    drop(done);
}

fn release_present_kept_done(completed_fence: u64) {
    let mut done = Vec::new();
    let mut kept = PRESENT_KEPT.lock().unwrap_or_else(|e| e.into_inner());
    while kept.0.front().is_some_and(|(v, _, _)| *v <= completed_fence) {
        if let Some((_, res, ov)) = kept.0.pop_front() {
            done.push((res, ov));
        }
    }
    drop(kept);
    drop(done);
}

/// Drops all swap-chain back buffers and source textures held for deferred
/// `present_copy` lists. Caller must ensure `send_stage::drain()` and GPU
/// settle have completed (e.g. right before `ResizeBuffers` or shutdown).
pub(super) fn release_present_kept() {
    let mut kept = PRESENT_KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::mem::take(&mut kept.0);
    drop(kept);
    drop(done);
}

/// Records the exact plain single-plane `present_copy` barriers + `CopyResource`
/// onto an open graphics command list (`texture` `state -> COPY_SOURCE -> state`,
/// `back` `PRESENT -> COPY_DEST -> PRESENT`).
///
/// # Safety
/// `list` must be open; `texture` and `back` must stay alive until GPU completion.
unsafe fn record_plain_present_copy(
    host: &super::Host,
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
    state: D3D12_RESOURCE_STATES,
    back: &ID3D12Resource,
    overlay: Option<&crate::overlay::paint::DeferredOverlay>,
) {
    // SAFETY: caller guarantees an open command list and live resources.
    unsafe {
        if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
            list.ResourceBarrier(&[
                super::transition(texture, state, D3D12_RESOURCE_STATE_COPY_SOURCE),
                super::transition(back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST),
            ]);
            list.CopyResource(back, texture);
            if let Some(ov) = overlay {
                list.ResourceBarrier(&[
                    super::transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state),
                    super::transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET),
                ]);
                ov.record(host, list, back);
                list.ResourceBarrier(&[super::transition(
                    back,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            } else {
                list.ResourceBarrier(&[
                    super::transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state),
                    super::transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT),
                ]);
            }
        } else {
            list.ResourceBarrier(&[super::transition(
                back,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            list.CopyResource(back, texture);
            if let Some(ov) = overlay {
                list.ResourceBarrier(&[super::transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                ov.record(host, list, back);
                list.ResourceBarrier(&[super::transition(
                    back,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            } else {
                list.ResourceBarrier(&[super::transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            }
        }
    }
}

fn record_pooled_present_copy(
    host: &super::Host,
    texture: &ID3D12Resource,
    state: D3D12_RESOURCE_STATES,
    back: &ID3D12Resource,
    overlay: Option<&crate::overlay::paint::DeferredOverlay>,
    fence_value: u64,
) -> ID3D12CommandList {
    // SAFETY: monotonic graphics fence query.
    let completed = unsafe { host.fence.GetCompletedValue() };
    let mut slot = {
        let mut pool = PRESENT_COPY_POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.iter()
            .position(|s| s.flown_fence <= completed)
            .map(|i| pool.swap_remove(i))
    };
    if let Some(ref mut s) = slot {
        if let Some(timer) = s.timer.as_deref() {
            timer.harvest(host.timestamp_frequency(), false, (0, 0, 0));
        }
        // SAFETY: `s.flown_fence <= completed`, so GPU execution has finished.
        if let Err(e) = unsafe { s.allocator.Reset().and_then(|()| s.list.Reset(&s.allocator, None)) } {
            super::fail(format_args!("pooled deferred present_copy list did not reset ({e})"));
        }
    } else {
        // SAFETY: plain D3D12 allocator + direct command list creation.
        let (allocator, list) = unsafe {
            let alloc: ID3D12CommandAllocator = match host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) {
                Ok(a) => a,
                Err(e) => super::fail(format_args!("deferred present_copy allocator failed ({e})")),
            };
            let list: ID3D12GraphicsCommandList = match host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) {
                Ok(l) => l,
                Err(e) => super::fail(format_args!("deferred present_copy command list failed ({e})")),
            };
            (alloc, list)
        };
        let timer = super::gpu_timings::on()
            .then(|| super::gpu_timings::ListTimer::new(&host.device).map(std::sync::Arc::new))
            .flatten();
        slot = Some(PresentCopySlot {
            allocator,
            list,
            timer,
            flown_fence: 0,
        });
    }
    let mut slot = slot.unwrap();
    if let Some(timer) = slot.timer.as_deref() {
        timer.mark(&slot.list, "present_copy");
    }
    // SAFETY: `slot.list` is open; `texture`, `back`, and `overlay` are retained in `PRESENT_KEPT`.
    unsafe { record_plain_present_copy(host, &slot.list, texture, state, back, overlay) };
    if let Some(timer) = slot.timer.as_deref() {
        timer.finish(&slot.list);
        timer.mark_submitted();
    }
    // SAFETY: `slot.list` is open and ready to close.
    if let Err(e) = unsafe { slot.list.Close() } {
        super::fail(format_args!("pooled deferred present_copy list did not close ({e})"));
    }
    let cmd: ID3D12CommandList = match slot.list.cast() {
        Ok(c) => c,
        Err(e) => super::fail(format_args!("pooled deferred present_copy cast failed ({e})")),
    };
    slot.flown_fence = fence_value;
    PRESENT_COPY_POOL.lock().unwrap_or_else(|e| e.into_inner()).push(slot);
    cmd
}

fn close_open_tail(tc: TailClose) {
    if let Some(timer) = tc.timer.as_deref() {
        timer.finish(tc.rec.list_for_query());
    }
    // SAFETY: `tc.rec` is open and ready to close before `ExecuteCommandLists`.
    if let Err(e) = unsafe { tc.rec.close_now() } {
        super::fail(format_args!("an open tail command list did not close ({e})"));
    }
}

/// Executes a `ReadyJob`'s pending `deferred_pre`, `wait_other`, `merged_pre`,
/// `extra_sent_as`, and `lists` onto `host.queue_of(queue)`. When `early_signal`
/// is true (flushing ahead of a `Present`/`waitable` wait), also signals any
/// fused `prefix_fence` and notifies `host.card_sent()` so `victory-relay` can
/// land finished graphics lists and release waiting title fences immediately.
fn dispatch_prefix(host: &super::Host, ready: &mut ReadyJob, early_signal: bool) {
    let queue = ready.queue;
    // Submit unmerged `pre_sync` right before the main batch (after prelude
    // recording, tail closes, and heap sync) so the copy queue has maximal
    // time to finish before `up_wait` checks `GetCompletedValue()`.
    if let Some(pre) = ready.deferred_pre.take() {
        if pre.sync.is_some() || pre.sent_as > 0 {
            if pre.sync_wait_other > 0 {
                host.order(pre.sync_queue, pre.sync_wait_other, pre.sync_wait_why);
            }
            let sync_q = host.queue_of(pre.sync_queue);
            if let Some((fence, val)) = pre.up_wait {
                // SAFETY: a fence of ours that the copy queue signals.
                if unsafe { fence.GetCompletedValue() } < val
                    && let Err(e) = unsafe { sync_q.Wait(&fence, val) }
                {
                    tracing::warn!(error = %e, "the queue could not wait for the up queue: waited on the CPU");
                    // SAFETY: as above; a null event waits until the value is reached.
                    let _ = unsafe { fence.SetEventOnCompletion(val, windows::Win32::Foundation::HANDLE::default()) };
                }
            }
            let mut order = super::DRAW_ORDER.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(sync) = pre.sync {
                let cmd = match sync.close_into_cmd() {
                    Ok(cmd) => cmd,
                    Err(e) => super::fail(format_args!("a deferred pre-sync list did not close ({e})")),
                };
                // SAFETY: closed sync list for `pre.sync_queue`; live buffers held by the flight.
                unsafe { sync_q.ExecuteCommandLists(&[Some(cmd)]) };
            }
            if pre.sent_as > 0 {
                *order = (*order).max(pre.sent_as);
            }
            drop(order);
        }
        if !pre.extra.is_empty() {
            if ready.pre_wait_compute > 0 {
                host.order(crate::queues::GRAPHICS, ready.pre_wait_compute, crate::queues::WHY_SEND);
                ready.pre_wait_compute = 0;
            }
            let batch: Vec<Option<ID3D12CommandList>> = pre.extra.into_iter().map(Some).collect();
            // SAFETY: closed DIRECT pre-transition lists; live textures held by the flight.
            unsafe { host.queue.ExecuteCommandLists(&batch) };
        }
        if ready.pre_sync_signal > 0 {
            let sig = std::mem::replace(&mut ready.pre_sync_signal, 0);
            // SAFETY: our graphics queue and graphics fence; monotonic value.
            if let Err(e) = unsafe { host.queue.Signal(&host.fence, sig) } {
                super::fail(format_args!("pre-sync signal on graphics queue failed ({e})"));
            }
            host.signalled[crate::queues::GRAPHICS].store(sig, Ordering::Release);
            SENT_FENCE.store(sig, Ordering::Release);
        }
    }
    if ready.wait_other > 0 {
        let wait_other = std::mem::replace(&mut ready.wait_other, 0);
        host.order(queue, wait_other, ready.wait_why);
    }
    let mut lists = std::mem::take(&mut ready.lists);
    let mut cuts = std::mem::take(&mut ready.cuts);
    if let Some((up_wait, sync, sent_as)) = ready.merged_pre.take() {
        let sync_q = host.queue_of(queue);
        if let Some((fence, val)) = up_wait {
            // SAFETY: a fence of ours that the copy queue signals.
            if unsafe { fence.GetCompletedValue() } < val
                && let Err(e) = unsafe { sync_q.Wait(&fence, val) }
            {
                tracing::warn!(error = %e, "the queue could not wait for the up queue: waited on the CPU");
                // SAFETY: as above; a null event waits until the value is reached.
                let _ = unsafe { fence.SetEventOnCompletion(val, windows::Win32::Foundation::HANDLE::default()) };
            }
        }
        if sent_as > 0 {
            let mut order = super::DRAW_ORDER.lock().unwrap_or_else(|e| e.into_inner());
            *order = (*order).max(sent_as);
        }
        if let Some(cmd) = sync {
            lists.insert(0, Some(cmd));
            cuts.iter_mut().for_each(|c| *c += 1);
        }
    }
    if ready.extra_sent_as > 0 {
        let extra = std::mem::replace(&mut ready.extra_sent_as, 0);
        let mut order = super::DRAW_ORDER.lock().unwrap_or_else(|e| e.into_inner());
        *order = (*order).max(extra);
    }
    let had_lists = !lists.is_empty();
    if had_lists {
        if !ready.queue_noted {
            host.note_queue_sent(queue);
            ready.queue_noted = true;
        }
        // SAFETY: closed lists; the fence is signalled by `dispatch` (or early below once all lists
        // excluding any deferred `present_copy` have been submitted).
        unsafe {
            host.send_parts_on_with_ahead(queue, &lists, cuts, ready.value, 0);
        }
    }
    if early_signal {
        if let Some(pf) = ready.prefix_fence.take()
            && pf < ready.value
            && pf > host.signalled[queue].load(Ordering::Acquire)
        {
            // SAFETY: our queue and monotonic fence value preceding `ready.value`.
            if let Err(e) = unsafe { host.queue_of(queue).Signal(host.fence_of(queue), pf) } {
                super::fail(format_args!("an early prefix signal failed ({e})"));
            }
            host.signalled[queue].store(pf, Ordering::Release);
            if queue == crate::queues::GRAPHICS {
                SENT_FENCE.store(pf, Ordering::Release);
            }
            host.card_sent();
        } else if had_lists {
            host.card_sent();
        }
    }
}

static OCCLUDED_PRESENT_FENCES: Mutex<VecDeque<u64>> = Mutex::new(VecDeque::new());

fn occluded_keep_in_flight() -> usize {
    static KEEP: OnceLock<usize> = OnceLock::new();
    *KEEP.get_or_init(|| {
        std::env::var("VICTORY_OCCLUDED_KEEP_IN_FLIGHT")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(2)
            .max(1)
    })
}

fn occluded_wait_event() -> Option<windows::Win32::Foundation::HANDLE> {
    static EVENT: OnceLock<usize> = OnceLock::new();
    let raw = *EVENT.get_or_init(|| {
        // SAFETY: manual-reset unnamed event kept open for the process lifetime.
        unsafe {
            windows::Win32::System::Threading::CreateEventW(None, true, false, windows::core::PCWSTR::null())
                .map_or(0, |h| h.0 as usize)
        }
    });
    (raw != 0).then_some(windows::Win32::Foundation::HANDLE(raw as *mut std::ffi::c_void))
}

/// Finalizes any `DeferredCopy` (and/or still-open `TailClose`) on `victory-send`
/// strictly after `present_worker_wait_idle()` so swap-chain calls never race
/// with Frame N-1's `Present`.
fn resolve_deferred_present(host: &super::Host, ready: &mut ReadyJob) {
    let Some(copy) = ready.deferred_copy.take() else {
        if let Some(tc) = ready.open_tail.take() {
            close_open_tail(tc);
        }
        return;
    };
    // SAFETY: monotonic graphics fence query.
    release_present_kept_done(unsafe { host.fence.GetCompletedValue() });
    let mut occluded_pacing = false;
    if super::present_stage::last_present_ok() {
        {
            let mut fences = OCCLUDED_PRESENT_FENCES.lock().unwrap_or_else(|e| e.into_inner());
            if !fences.is_empty() {
                fences.clear();
            }
        }
        if let Some(h) = copy.waitable {
            let handle = windows::Win32::Foundation::HANDLE(h as *mut std::ffi::c_void);
            // Probe the frame-latency waitable without blocking first. If it is not
            // yet signaled and this submission carries Frame N's final graphics
            // work, close `open_tail` and dispatch that graphics work onto
            // `host.queue` immediately so the GPU stays busy while we wait for the
            // swap chain, then record the `present_copy` on a pooled list right
            // before `dispatch` signals `ready.value` (strict FIFO preserved).
            // SAFETY: live handle from `GetFrameLatencyWaitableObject`, kept alive by `Presenter`.
            let probe = unsafe { windows::Win32::System::Threading::WaitForSingleObject(handle, 0) };
            if probe != windows::Win32::Foundation::WAIT_OBJECT_0 {
                if !ready.lists.is_empty() || ready.deferred_pre.is_some() || ready.merged_pre.is_some() {
                    if let Some(tc) = ready.open_tail.take() {
                        close_open_tail(tc);
                    }
                    dispatch_prefix(host, ready, true);
                }
                let wait_began = std::time::Instant::now();
                {
                    let _stall = crate::StallProbe::begin("present_waitable", 0, 0);
                    // SAFETY: live handle from `GetFrameLatencyWaitableObject`, kept alive by `Presenter`.
                    unsafe {
                        windows::Win32::System::Threading::WaitForSingleObject(handle, 100);
                    }
                }
                WAITABLE_NS_TOTAL.fetch_add(wait_began.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
        }
    } else if super::present_stage::last_present_healthy() {
        occluded_pacing = true;
        // DXGI stops signaling `waitable` while `DXGI_STATUS_OCCLUDED` yet still
        // enforces `SetMaximumFrameLatency` inside `Present()`. Keeping up to
        // `min(occluded_keep_in_flight, max_latency)` presents in flight avoids
        // DXGI latency stalls as well as collapsing `max_latency = 2` into
        // 1-frame serial GPU lockstep (`present_occluded_wait` on `N - 1`).
        // Drain older GPU presents on `host.fence` while Frame N's graphics
        // work runs first so `Present()` completes without blocking
        // `victory-send` or racing `host.queue`.
        let keep_in_flight = occluded_keep_in_flight().min((copy.max_latency as usize).max(1));
        let mut to_wait = None;
        {
            let mut fences = OCCLUDED_PRESENT_FENCES.lock().unwrap_or_else(|e| e.into_inner());
            while fences.len() >= keep_in_flight {
                to_wait = fences.pop_front();
            }
        }
        if let Some(oldest) = to_wait
            // SAFETY: monotonic graphics fence query.
            && unsafe { host.fence.GetCompletedValue() } < oldest
            && let Some(evt) = occluded_wait_event()
        {
            if !ready.lists.is_empty() || ready.deferred_pre.is_some() || ready.merged_pre.is_some() {
                if let Some(tc) = ready.open_tail.take() {
                    close_open_tail(tc);
                }
                dispatch_prefix(host, ready, true);
            }
            let wait_began = std::time::Instant::now();
            // SAFETY: live manual-reset event and live graphics fence; reset before arming.
            let armed = unsafe {
                let _ = windows::Win32::System::Threading::ResetEvent(evt);
                host.fence.SetEventOnCompletion(oldest, evt).is_ok()
            };
            if armed {
                let _stall = crate::StallProbe::begin("present_occluded_wait", keep_in_flight, 0);
                // SAFETY: live event handle.
                unsafe {
                    windows::Win32::System::Threading::WaitForSingleObject(evt, 100);
                }
            }
            WAITABLE_NS_TOTAL.fetch_add(wait_began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
    }
    // SAFETY: `present_worker_wait_idle()` has returned; swap chain is live and idle.
    let back = unsafe {
        let index = copy.swap_chain.GetCurrentBackBufferIndex();
        copy.swap_chain.GetBuffer::<ID3D12Resource>(index)
    };
    match (back, ready.open_tail.take()) {
        (Ok(back), Some(tc)) => {
            let list = tc.rec.list_for_copy_texture();
            if let Some(timer) = tc.timer.as_deref() {
                timer.mark(list, "present_copy");
            }
            // SAFETY: `tc.rec` is open and unique; `back`, `copy.texture`, and `copy.overlay` are retained in `PRESENT_KEPT`.
            unsafe {
                record_plain_present_copy(host, list, &copy.texture, copy.state, &back, copy.overlay.as_deref())
            };
            close_open_tail(tc);
            if occluded_pacing {
                OCCLUDED_PRESENT_FENCES
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back(ready.value);
            }
            PRESENT_KEPT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .0
                .push_back((ready.value, vec![back, copy.texture], copy.overlay));
        }
        (Ok(back), None) => {
            let cmd = record_pooled_present_copy(
                host,
                &copy.texture,
                copy.state,
                &back,
                copy.overlay.as_deref(),
                ready.value,
            );
            ready.lists.push(Some(cmd));
            if occluded_pacing {
                OCCLUDED_PRESENT_FENCES
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back(ready.value);
            }
            PRESENT_KEPT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .0
                .push_back((ready.value, vec![back, copy.texture], copy.overlay));
        }
        (Err(e), open_tail) => {
            if let Some(tc) = open_tail {
                close_open_tail(tc);
            }
            tracing::warn!(error = %e, "deferred present_copy: swap_chain.GetBuffer failed; cancelling present");
            // Drops armed `Ticket`, incrementing `completed` and waking any waiter.
            ready.post_present = None;
        }
    }
}

// SAFETY: D3D12 lists (free-threaded), closed, which nothing records into
// until their submission has run; the rest is plain data.
unsafe impl Send for Job {}

struct Sends {
    jobs: VecDeque<Job>,
    /// Jobs handed so far, and of them done (sent, signalled).
    given: u64,
    done: u64,
    /// True while `victory-send` is waiting on `MORE`.
    waiting: bool,
}

static SENDS: Mutex<Sends> = Mutex::new(Sends {
    jobs: VecDeque::new(),
    given: 0,
    done: 0,
    waiting: false,
});
/// Told when a job is handed.
static MORE: Condvar = Condvar::new();
/// Told when a job is done.
static DONE: Condvar = Condvar::new();
/// Number of callers currently waiting inside [`drain`]; wakes any brief
/// `followed_by_present` coalescing wait immediately so `drain` never stalls.
static DRAINING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The last value signalled on the host's fence by this thread (on the
/// queue: everything before it is too).
static SENT_FENCE: AtomicU64 = AtomicU64::new(0);

/// The round of the heaps' records of the last job handed (0: none).
static HANDED_ROUND: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static SENDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Since the last frame line: jobs; nanoseconds of the thread waiting for
/// the heaps' records, making waiting slots, sending, resetting landed
/// lists; the preparing thread's waits for the jobs before ([`drain`]) and
/// their nanoseconds; its waits for the round handed before a step writes a
/// heap's memory ([`before_heap_write`]) and their nanoseconds.
static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
static WAITABLE_NS_TOTAL: AtomicU64 = AtomicU64::new(0);
static SEND_PREP_NS_TOTAL: AtomicU64 = AtomicU64::new(0);
static SEND_EXEC_NS_TOTAL: AtomicU64 = AtomicU64::new(0);
static PRESENT_WAIT_IDLE_NS_TOTAL: AtomicU64 = AtomicU64::new(0);

pub(super) fn record_waitable_ns(ns: u64) {
    WAITABLE_NS_TOTAL.fetch_add(ns, Ordering::Relaxed);
}

/// Monotonic cumulative `(waitable_ns, send_prep_ns, send_exec_ns, present_wait_idle_ns)`
/// for `SLOW_PRESENT`.
pub(super) fn hitch_counters_ns() -> [u64; 4] {
    [
        WAITABLE_NS_TOTAL.load(Ordering::Relaxed),
        SEND_PREP_NS_TOTAL.load(Ordering::Relaxed),
        SEND_EXEC_NS_TOTAL.load(Ordering::Relaxed),
        PRESENT_WAIT_IDLE_NS_TOTAL.load(Ordering::Relaxed),
    ]
}

fn sends() -> std::sync::MutexGuard<'static, Sends> {
    SENDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Hands the end of a submission to the thread; called under the
/// submission lock, so jobs come in the order of their fence values.
pub(super) fn hand(job: Job) {
    if let Some(round) = job.heaps.round() {
        HANDED_ROUND.fetch_max(round, Ordering::AcqRel);
    }
    let mut s = sends();
    s.jobs.push_back(job);
    s.given += 1;
    let wake = s.waiting;
    #[cfg(feature = "diagnostics")]
    crate::diag_state::set_send_depth(s.jobs.len());
    drop(s);
    if wake {
        MORE.notify_one();
    }
}

/// Single-slot asynchronous present worker (`victory-present`): executes
/// `IDXGISwapChain3::Present` while `victory-send` concurrently prepares the
/// next frame's first submission (`record_pooled`, `tail_closes`, `heaps`,
/// `make_waiting_of` — none of which touch `host.queue`). `victory-send` waits
/// on [`present_worker_wait_idle`] strictly before touching `host.queue` for
/// the next submission, preserving exact `host.queue` FIFO ordering
/// (`Execute(copy N) -> Signal -> Present(N) returns -> Execute(N+1 Job 1)`).
struct PresentWorker {
    state: Mutex<PresentWorkerState>,
    has_work: Condvar,
    idle: Condvar,
    idle_event: crate::queue::WakeEvent,
}

struct PresentWorkerState {
    pending: Option<Box<dyn FnOnce() + Send>>,
    busy: bool,
    in_present: bool,
    present_gen: u64,
    bypassed_gen: u64,
}

impl PresentWorker {
    fn new() -> Self {
        let idle_event = crate::queue::WakeEvent::new();
        let _ = idle_event.raw();
        Self {
            state: Mutex::new(PresentWorkerState {
                pending: None,
                busy: false,
                in_present: false,
                present_gen: 0,
                bypassed_gen: 0,
            }),
            has_work: Condvar::new(),
            idle: Condvar::new(),
            idle_event,
        }
    }

    fn start_fn(&self, job: Box<dyn FnOnce() + Send>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while st.busy {
            st = self.idle.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.present_gen = st.present_gen.wrapping_add(1);
        st.pending = Some(job);
        st.busy = true;
        st.in_present = false;
        self.idle_event.reset();
        drop(st);
        self.has_work.notify_one();
    }

    fn wait_idle(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.busy {
            return;
        }
        let began = std::time::Instant::now();
        while st.busy {
            st = self.idle.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        PRESENT_WAIT_IDLE_NS_TOTAL.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    fn wait_idle_timeout(&self, max_wait: std::time::Duration) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.busy {
            return true;
        }
        if st.bypassed_gen == st.present_gen {
            return false;
        }
        let began = std::time::Instant::now();
        let normal_deadline = began + max_wait;
        let wakeup_deadline = began + max_wait.max(std::time::Duration::from_millis(2));
        while st.busy {
            // While `Present(N)` is still queued before `victory-present` picks it up,
            // wait up to `wakeup_deadline` (2 ms safety cap) so Frame N+1 does not cut ahead
            // of Frame N in DXGI queue order. Once in flight, allow up to `normal_deadline`
            // (even when occluded) so `IDXGISwapChain3::Present` can acquire `host.queue` ahead
            // of Frame N+1's `ExecuteCommandLists`.
            let now = std::time::Instant::now();
            let in_call = st.in_present || super::present_stage::in_present_call();
            let deadline = if in_call { normal_deadline } else { wakeup_deadline };
            let Some(rem) = deadline.checked_duration_since(now) else {
                st.bypassed_gen = st.present_gen;
                PRESENT_WAIT_IDLE_NS_TOTAL.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
                return false;
            };
            drop(st);
            let wait_us = (rem.as_micros().clamp(1, u64::MAX as u128)) as u64;
            self.idle_event.wait_high_res_us(wait_us);
            st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        }
        PRESENT_WAIT_IDLE_NS_TOTAL.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        true
    }

    fn is_busy(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).busy
    }

    fn run_one(&self, job: Box<dyn FnOnce() + Send>) {
        struct BusyGuard<'a>(&'a PresentWorker);
        impl Drop for BusyGuard<'_> {
            fn drop(&mut self) {
                let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                st.busy = false;
                st.in_present = false;
                drop(st);
                self.0.idle.notify_all();
                self.0.idle_event.signal();
            }
        }
        let _guard = BusyGuard(self);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
}

static PRESENT_WORKER: OnceLock<Option<&'static PresentWorker>> = OnceLock::new();

fn present_worker() -> Option<&'static PresentWorker> {
    *PRESENT_WORKER.get_or_init(|| {
        let w: &'static PresentWorker = Box::leak(Box::new(PresentWorker::new()));
        match std::thread::Builder::new().name("victory-present".into()).spawn(move || {
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
            };
            // SAFETY: this thread's own priority.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
            crate::cores::keep_on_other_cores("victory-present");
            loop {
                let job = {
                    let mut st = w.state.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(job) = st.pending.take() {
                            break job;
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::diag_state::set_present(crate::diag_state::WorkerBusyState::Idle);
                        st = w.has_work.wait(st).unwrap_or_else(|e| e.into_inner());
                    }
                };
                #[cfg(feature = "diagnostics")]
                crate::diag_state::set_present(crate::diag_state::WorkerBusyState::Active);
                w.run_one(job);
                #[cfg(feature = "diagnostics")]
                crate::diag_state::set_present(crate::diag_state::WorkerBusyState::Idle);
            }
        }) {
            Ok(_) => Some(w),
            Err(_) => None,
        }
    })
}

fn present_worker_start(ticket: super::present_stage::Ticket) {
    if let Some(w) = present_worker() {
        w.start_fn(Box::new(move || ticket.run()));
    } else {
        ticket.run();
    }
}

fn present_worker_wait_idle() {
    if let Some(Some(w)) = PRESENT_WORKER.get() {
        w.wait_idle();
    }
}

fn present_worker_wait_idle_timeout(max_wait: std::time::Duration) {
    if let Some(Some(w)) = PRESENT_WORKER.get() {
        let _ = w.wait_idle_timeout(max_wait);
    }
}

fn present_worker_is_busy() -> bool {
    PRESENT_WORKER
        .get()
        .and_then(|o| o.as_ref())
        .is_some_and(|w| w.is_busy())
}

fn present_wait_budget() -> std::time::Duration {
    static US: OnceLock<u64> = OnceLock::new();
    let us = *US.get_or_init(|| {
        std::env::var("VICTORY_PRESENT_WAIT_US")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(500)
            .min(100_000)
    });
    std::time::Duration::from_micros(us)
}

/// Waits until every job handed so far is on the queue (and any deferred
/// `Present` launched by the send stage has completed). Nothing if the stage
/// is off, or on its own thread.
pub(super) fn drain() {
    if !on() || SENDER.get() {
        return;
    }
    let _stall = crate::StallProbe::begin("send_stage_drain", 0, 0);
    struct DrainGuard;
    impl Drop for DrainGuard {
        fn drop(&mut self) {
            DRAINING.fetch_sub(1, Ordering::Release);
        }
    }
    DRAINING.fetch_add(1, Ordering::AcqRel);
    let _guard = DrainGuard;
    let mut s = sends();
    if s.waiting {
        MORE.notify_one();
    }
    if s.done < s.given {
        let target = s.given;
        let began = std::time::Instant::now();
        let _waiting = crate::timeline::span("waiting for the send stage");
        while s.done < target {
            s = DONE.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        drop(s);
        STATS[5].fetch_add(1, Ordering::Relaxed);
        STATS[6].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    } else {
        drop(s);
    }
    present_worker_wait_idle();
}

/// A step of the submission being prepared is about to write title memory
/// of a heap of descriptors (or may): the round handed with the submission
/// before it reads the title's records, and must not see these.
pub(super) fn before_heap_write() {
    if !on() {
        return;
    }
    let round = HANDED_ROUND.load(Ordering::Acquire);
    let began = std::time::Instant::now();
    if crate::descriptor::wait_round(round) {
        STATS[7].fetch_add(1, Ordering::Relaxed);
        STATS[8].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
}

/// The last value of the host's fence known to be on the drawing queue.
pub(super) fn sent_fence() -> u64 {
    SENT_FENCE.load(Ordering::Acquire)
}

fn worker() {
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
        // SAFETY: this thread's own priority.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    }
    crate::cores::keep_on_fast_cores("victory-send");
    SENDER.set(true);
    let Some(host) = super::host() else {
        return;
    };
    loop {
        let mut extra_heaps: Vec<crate::descriptor::SyncedHeaps> = Vec::new();
        let mut extra_sent_as: u64 = 0;
        let mut done_count = 1u64;
        let (job, keep_tail_open) = {
            let mut s = sends();
            let mut first = loop {
                if let Some(job) = s.jobs.pop_front() {
                    break job;
                }
                #[cfg(feature = "diagnostics")]
                {
                    crate::diag_state::set_send_depth(0);
                    crate::diag_state::set_send(crate::diag_state::SendState::Idle);
                }
                s.waiting = true;
                s = MORE.wait(s).unwrap_or_else(|e| e.into_inner());
                s.waiting = false;
            };
            #[cfg(feature = "diagnostics")]
            crate::diag_state::set_send(crate::diag_state::SendState::Prepare);
            // Coalesce consecutive compatible `GRAPHICS` jobs already waiting in
            // `SENDS` into one `ExecuteCommandLists` + `Signal` batch, fusing
            // each merged job's leading prelude onto the previous open tail list.
            // Guarded by Enhanced Barriers so legacy-only hosts keep separate
            // `ExecuteCommandLists` decay boundaries for `COPY_DEST` buffers.
            if super::join_send()
                && super::place::enhanced_barriers(host)
                && first.can_coalesce_graphics_head()
            {
                while s.jobs.front().is_some_and(|next| first.can_coalesce_graphics_next(next)) {
                    let next = s.jobs.pop_front().unwrap();
                    first.merge_graphics_next(next, &mut extra_heaps, &mut extra_sent_as);
                    STATS[0].fetch_add(1, Ordering::Relaxed);
                    done_count += 1;
                }
            }
            let keep_tail_open = first.queue == crate::queues::GRAPHICS
                && first.post_present.is_none()
                && first.tail_can_fuse
                && !first.tail_closes.is_empty()
                && (first.followed_by_present
                    || s.jobs.front().is_some_and(|j| j.is_fusable_present() && j.deferred_copy.is_some()));
            #[cfg(feature = "diagnostics")]
            crate::diag_state::set_send_depth(s.jobs.len());
            (first, keep_tail_open)
        };
        let value = job.value;
        // Phase 1 (`prepare`): CPU-side prelude recording, deferred work-list
        // closes, heap sync, waiting texture views, and copy-queue landing —
        // zero `host.queue` calls, so Frame N+1 Job 1 prepares concurrently
        // with Frame N's in-flight `IDXGISwapChain3::Present` on `victory-present`.
        let mut ready = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prepare(host, job, extra_heaps, extra_sent_as, keep_tail_open)
        })) {
            Ok(ready) => ready,
            Err(_) => {
                present_worker_wait_idle();
                super::fail(format_args!("the send stage panicked preparing the submission of fence value {value} (VICTORY_SEND_STAGE=1)"));
            }
        };
        // Wait briefly for `Present(N-1)` so normal fast presents keep strict
        // queue FIFO order with zero display-latency inflation; if `Present`
        // stalls (e.g., DWM/DXGI wait), release non-swapchain Frame N+1 GPU
        // batches once the budget expires so `victory-send` and `victory-relay`
        // keep feeding the GPU instead of starving the title.
        // Wait briefly for `Present(N-1)` only on non-present batches so normal fast
        // presents keep strict queue FIFO order while stalling presents latch once
        // per `present_gen`. Batches carrying `deferred_copy`/`post_present` proceed
        // through coalescing and `dispatch_prefix` (flushing graphics work first)
        // before waiting at the unconditional swap-chain gate below.
        if ready.deferred_copy.is_none() && ready.post_present.is_none() {
            #[cfg(feature = "diagnostics")]
            crate::diag_state::set_send(crate::diag_state::SendState::WaitPresent);
            let budget = present_wait_budget();
            if !budget.is_zero() {
                present_worker_wait_idle_timeout(budget);
            }
        }
        // Coalesce an already-queued trailing `present_copy` / `DeferredCopy`
        // onto Frame N's last graphics submission, fusing plain copies directly
        // onto `ready.open_tail` (0 extra command lists / `ExecuteCommandLists`
        // / `Signal`). Because `next.value > ready.value`, signalling
        // `next.value` satisfies all waiters for both.
        if ready.can_coalesce_present() {
            #[cfg(feature = "diagnostics")]
            crate::diag_state::set_send(crate::diag_state::SendState::CoalesceWait);
            let next_present = {
                let mut s = sends();
                if ready.followed_by_present
                    && s.jobs.is_empty()
                    && DRAINING.load(Ordering::Acquire) == 0
                    && !present_worker_is_busy()
                {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_micros(150);
                    while s.jobs.is_empty() && DRAINING.load(Ordering::Acquire) == 0 {
                        let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                            break;
                        };
                        s.waiting = true;
                        let (guard, res) = MORE.wait_timeout(s, rem).unwrap_or_else(|e| e.into_inner());
                        s = guard;
                        s.waiting = false;
                        if res.timed_out() {
                            break;
                        }
                    }
                }
                if s.jobs.front().is_some_and(Job::is_fusable_present) {
                    s.jobs.pop_front()
                } else {
                    None
                }
            };
            if let Some(next_job) = next_present {
                STATS[0].fetch_add(1, Ordering::Relaxed);
                drop(next_job.heaps);
                if next_job.lists.is_empty() && ready.value < next_job.value {
                    ready.prefix_fence = Some(ready.value);
                }
                ready.lists.extend(next_job.lists);
                ready.deferred_copy = next_job.deferred_copy;
                ready.value = next_job.value;
                ready.post_present = next_job.post_present;
                done_count += 1;
            }
        }
        // Unconditional swap-chain gate strictly after `can_coalesce_present()`:
        // if a previous `Present` is still running, flush any pending offscreen
        // graphics work first so the GPU stays busy, then wait for `Present(N-1)`
        // before touching `IDXGISwapChain3` (`GetCurrentBackBufferIndex` / `Present`).
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_send(crate::diag_state::SendState::Dispatch);
        if ready.deferred_copy.is_some() || ready.post_present.is_some() {
            if present_worker_is_busy()
                && (!ready.lists.is_empty() || ready.deferred_pre.is_some() || ready.merged_pre.is_some())
            {
                if let Some(tc) = ready.open_tail.take() {
                    close_open_tail(tc);
                }
                dispatch_prefix(host, &mut ready, true);
            }
            present_worker_wait_idle();
        }
        let dispatch_value = ready.value;
        // Phase 2 (`dispatch`): resolve deferred `present_copy` / open tail,
        // then `ExecuteCommandLists` + `Signal` on `host.queue`.
        let post_present = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            resolve_deferred_present(host, &mut ready);
            dispatch(host, ready)
        })) {
            Ok(post_present) => post_present,
            Err(_) => {
                super::fail(format_args!("the send stage panicked sending the submission of fence value {dispatch_value} (VICTORY_SEND_STAGE=1)"));
            }
        };
        // Launch deferred `IDXGISwapChain3::Present` on `victory-present` so
        // `victory-send` can immediately pop and `prepare()` Frame N+1 Job 1
        // while `Present(N)` runs, firing `ExecuteCommandLists(N+1)` within
        // microseconds of `Present(N)` returning.
        let launched_present = if let Some(present) = post_present {
            present_worker_start(present);
            true
        } else {
            false
        };
        let mut s = sends();
        s.done += done_count;
        let has_more = !s.jobs.is_empty();
        #[cfg(feature = "diagnostics")]
        crate::diag_state::set_send_depth(s.jobs.len());
        drop(s);
        DONE.notify_all();
        // When `victory-late-wait` (`super::relay()`) is active, it resets landed
        // lists and harvests timers concurrently off the critical path; only fall
        // back to synchronous `super::land()` when the relay is off.
        if !has_more && !launched_present && !super::relay() {
            #[cfg(feature = "diagnostics")]
            crate::diag_state::set_send(crate::diag_state::SendState::Land);
            let landing = std::time::Instant::now();
            let _landing = crate::timeline::span("send stage: landed lists reset and given back");
            super::land();
            release_prefills();
            // SAFETY: monotonic graphics fence query.
            release_present_kept_done(unsafe { host.fence.GetCompletedValue() });
            STATS[4].fetch_add(landing.elapsed().as_nanos() as u64, Ordering::Relaxed);
        } else if !has_more || dispatch_value.is_multiple_of(8) {
            release_prefills();
            // SAFETY: monotonic graphics fence query.
            release_present_kept_done(unsafe { host.fence.GetCompletedValue() });
        }
    }
}

impl Job {
    /// Whether this job can serve as the head of a coalesced `GRAPHICS` batch.
    fn can_coalesce_graphics_head(&self) -> bool {
        #[cfg(feature = "diagnostics")]
        if self.stamp.is_some() {
            return false;
        }
        self.queue == crate::queues::GRAPHICS
            && self.post_present.is_none()
            && !self.lists.is_empty()
    }

    /// Whether `next` can be merged onto `self` without altering GPU barrier,
    /// `pre_sync`, or cross-queue ordering.
    fn can_coalesce_graphics_next(&self, next: &Job) -> bool {
        #[cfg(feature = "diagnostics")]
        if next.stamp.is_some() {
            return false;
        }
        next.queue == crate::queues::GRAPHICS
            && next.post_present.is_none()
            && !next.lists.is_empty()
            && next.wait_other == 0
            && next.pre_wait_compute == 0
            && next.pre_sync_signal == 0
            && next.pre_sync.as_ref().is_none_or(|p| {
                let sync_ok = p.sync.is_none()
                    || (merge_pre_sync() && p.sync_can_merge && p.sync_queue == crate::queues::GRAPHICS);
                let up_wait_ok = p.up_wait.as_ref().is_none_or(|(fence, val)| {
                    // SAFETY: monotonic copy-queue fence already signalled before enqueue.
                    unsafe { fence.GetCompletedValue() >= *val }
                });
                sync_ok && up_wait_ok && p.extra.is_empty() && p.sync_wait_other == 0
            })
            && self.lists.len() + next.lists.len() + usize::from(next.pre_sync.as_ref().is_some_and(|p| p.sync.is_some())) <= 192
    }

    /// Merges compatible `GRAPHICS` job `next` into `self`, inserting only the
    /// minimal boundary barrier needed (`WaitForAll` if a title wait preceded
    /// `next`, narrowed `SyncBeforeCopy` if `next` runs a mid-batch card copy,
    /// or none for clean back-to-back graphics lists) and fusing `next`'s
    /// leading prelude (or clean `pre_sync.sync` + leading prelude) cleanly.
    fn merge_graphics_next(
        &mut self,
        mut next: Job,
        extra_heaps: &mut Vec<crate::descriptor::SyncedHeaps>,
        extra_sent_as: &mut u64,
    ) {
        let mut next_sync = None;
        if let Some(mut pre) = next.pre_sync.take() {
            if pre.sent_as > 0 {
                *extra_sent_as = (*extra_sent_as).max(pre.sent_as);
            }
            next_sync = pre.sync.take();
        }
        extra_heaps.push(next.heaps);
        let has_sync = next_sync.is_some();
        let mut boundary = if next.needs_full_wait {
            Some(super::PreludeItem::WaitForAll)
        } else if has_sync {
            Some(super::PreludeItem::SyncBeforeCopy)
        } else {
            None
        };
        let fused_on_tail = if self.tail_can_fuse
            && let Some(tc) = self.tail_closes.last_mut()
        {
            let has_leading_prelude = !has_sync && next.preludes.first().is_some_and(|&(idx, _)| idx == 0);
            if boundary.is_some() || has_leading_prelude {
                let batch = tc.batch.get_or_insert_with(|| super::PreludeBatch { items: Vec::new() });
                if let Some(b) = boundary.take() {
                    batch.items.push(b);
                }
                if has_leading_prelude {
                    let (_, batch0) = next.preludes.remove(0);
                    next.lists.remove(0);
                    for (idx, _) in &mut next.preludes {
                        *idx -= 1;
                    }
                    for (idx, _, _) in &mut next.mid_syncs {
                        *idx -= 1;
                    }
                    for cut in &mut next.cuts {
                        *cut = cut.saturating_sub(1);
                    }
                    batch.items.extend(batch0.items);
                }
            }
            true
        } else {
            false
        };
        if let Some(sync) = next_sync {
            let fused_prelude0 = if matches!(sync, PreSyncList::Open(_))
                && next.preludes.first().is_some_and(|&(idx, _)| idx == 0)
            {
                Some(next.preludes.remove(0).1)
            } else {
                None
            };
            if fused_prelude0.is_none() {
                next.lists.insert(0, None);
                for (idx, _) in &mut next.preludes {
                    *idx += 1;
                }
                for (idx, _, _) in &mut next.mid_syncs {
                    *idx += 1;
                }
                for cut in &mut next.cuts {
                    *cut += 1;
                }
            }
            next.mid_syncs.insert(0, (0, sync, fused_prelude0));
            if !fused_on_tail
                && let Some(b) = boundary.take()
            {
                next.lists.insert(0, None);
                for (idx, _) in &mut next.preludes {
                    *idx += 1;
                }
                for (idx, _, _) in &mut next.mid_syncs {
                    *idx += 1;
                }
                for cut in &mut next.cuts {
                    *cut += 1;
                }
                next.preludes.insert(0, (0, super::PreludeBatch { items: vec![b] }));
            }
        } else if !fused_on_tail
            && let Some(b) = boundary.take()
        {
            if let Some((idx, batch0)) = next.preludes.first_mut()
                && *idx == 0
            {
                batch0.items.insert(0, b);
            } else {
                next.lists.insert(0, None);
                for (idx, _) in &mut next.preludes {
                    *idx += 1;
                }
                for (idx, _, _) in &mut next.mid_syncs {
                    *idx += 1;
                }
                for cut in &mut next.cuts {
                    *cut += 1;
                }
                next.preludes.insert(0, (0, super::PreludeBatch { items: vec![b] }));
            }
        }
        let offset = self.lists.len();
        self.lists.extend(next.lists);
        self.preludes.extend(next.preludes.into_iter().map(|(idx, b)| (idx + offset, b)));
        self.mid_syncs.extend(next.mid_syncs.into_iter().map(|(idx, s, b)| (idx + offset, s, b)));
        self.cuts.extend(next.cuts.into_iter().map(|c| c + offset));
        self.tail_closes.extend(next.tail_closes);
        self.tail_can_fuse = next.tail_can_fuse;
        self.made.extend(next.made);
        self.ahead_seq = self.ahead_seq.max(next.ahead_seq);
        self.submission = next.submission;
        self.value = next.value;
        self.followed_by_present = next.followed_by_present;
    }

    /// Whether this job is a plain trailing `present_copy` submission with no
    /// cross-queue waits, preludes, tail closes, cuts, or pending descriptor
    /// updates, safe to append onto the end of Frame N's last graphics job.
    fn is_fusable_present(&self) -> bool {
        #[cfg(feature = "diagnostics")]
        if self.stamp.is_some() {
            return false;
        }
        self.queue == crate::queues::GRAPHICS
            && self.post_present.is_some()
            && self.pre_sync.is_none()
            && self.wait_other == 0
            && self.pre_wait_compute == 0
            && self.pre_sync_signal == 0
            && self.preludes.is_empty()
            && self.tail_closes.is_empty()
            && self.cuts.is_empty()
            && self.made.is_empty()
            && self.ahead_seq == 0
    }
}

struct ReadyJob {
    queue: usize,
    pre_wait_compute: u64,
    pre_sync_signal: u64,
    wait_other: u64,
    wait_why: usize,
    deferred_pre: Option<PreSync>,
    /// `(up_wait, optional_prepend_list, sent_as)`. When `optional_prepend_list`
    /// is `None`, the `pre_sync` list was fused with `preludes[0]` directly into
    /// `lists[0]` during `prepare()`.
    merged_pre: Option<(Option<(windows::Win32::Graphics::Direct3D12::ID3D12Fence, u64)>, Option<ID3D12CommandList>, u64)>,
    extra_sent_as: u64,
    lists: Vec<Option<ID3D12CommandList>>,
    cuts: Vec<usize>,
    open_tail: Option<TailClose>,
    deferred_copy: Option<DeferredCopy>,
    value: u64,
    prefix_fence: Option<u64>,
    post_present: Option<super::present_stage::Ticket>,
    followed_by_present: bool,
    queue_noted: bool,
    #[cfg(feature = "diagnostics")]
    stamp: Option<usize>,
}

impl ReadyJob {
    fn can_coalesce_present(&self) -> bool {
        self.queue == crate::queues::GRAPHICS && self.post_present.is_none()
    }
}

fn prepare(
    host: &super::Host,
    job: Job,
    extra_heaps: Vec<crate::descriptor::SyncedHeaps>,
    extra_sent_as: u64,
    keep_tail_open: bool,
) -> ReadyJob {
    let Job {
        queue,
        pre_wait_compute,
        pre_sync_signal,
        wait_other,
        wait_why,
        pre_sync,
        heaps,
        heaps_on,
        made,
        mut preludes,
        mid_syncs,
        mut tail_closes,
        tail_can_fuse: _,
        needs_full_wait: _,
        mut lists,
        cuts,
        submission,
        value,
        ahead_seq,
        deferred_copy,
        post_present,
        followed_by_present,
        #[cfg(feature = "diagnostics")]
        stamp,
    } = job;
    let mut open_tail = if keep_tail_open { tail_closes.pop() } else { None };
    STATS[0].fetch_add(1, Ordering::Relaxed);
    let mut kept: Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource> = Vec::new();
    let mut merged_pre: Option<(Option<(windows::Win32::Graphics::Direct3D12::ID3D12Fence, u64)>, Option<ID3D12CommandList>, u64)> =
        None;
    // Submit deferred `card_before` sync work first when it cannot be merged
    // into the main `ExecuteCommandLists` batch (cross-queue, `extra` lists, or
    // hash/upcheck sync). When mergeable on the same queue, fold it into the
    // main `ExecuteCommandLists` call below (and fuse a leading `preludes[0]`
    // directly onto the still-open `pre_sync` list when present) to eliminate
    // both an extra WDDM submission and a separate pooled prelude list.
    let can_merge_pre = merge_pre_sync()
        && pre_sync.as_ref().is_some_and(|pre| {
            pre.sync_can_merge
                && pre.sync.is_some()
                && pre.sync_queue == queue
                && pre.extra.is_empty()
                && pre.sync_wait_other == 0
                && pre_sync_signal == 0
                && wait_other == 0
        });
    let mut deferred_pre: Option<PreSync> = None;
    if can_merge_pre {
        if let Some(mut pre) = pre_sync
            && let Some(sync) = pre.sync.take()
        {
            match sync {
                PreSyncList::Open(sync_list) if preludes.first().is_some_and(|&(idx, _)| idx == 0) => {
                    let (_, plan) = preludes.remove(0);
                    // SAFETY: `sync_list` is open (left open by `card_before` with all
                    // buffers back in `COMMON`) and kept alive by this submission's `Flight`.
                    unsafe { plan.record_into(host, &sync_list, &mut |r| kept.push(r.clone())) };
                    let cmd = match PreSyncList::Open(sync_list).close_into_cmd() {
                        Ok(cmd) => cmd,
                        Err(e) => super::fail(format_args!("a fused pre-sync prelude list did not close ({e})")),
                    };
                    lists[0] = Some(cmd);
                    merged_pre = Some((pre.up_wait.take(), None, pre.sent_as));
                }
                other => {
                    let cmd = match other.close_into_cmd() {
                        Ok(cmd) => cmd,
                        Err(e) => super::fail(format_args!("a deferred pre-sync list did not close ({e})")),
                    };
                    merged_pre = Some((pre.up_wait.take(), Some(cmd), pre.sent_as));
                }
            }
        }
    } else if let Some(mut pre) = pre_sync {
        if let Some(sync) = pre.sync.take() {
            let cmd = match sync.close_into_cmd() {
                Ok(cmd) => cmd,
                Err(e) => super::fail(format_args!("a deferred pre-sync list did not close ({e})")),
            };
            pre.sync = Some(PreSyncList::Closed(cmd));
        }
        deferred_pre = Some(pre);
    }
    // Record deferred preludes and close deferred work lists (appending any
    // fused mid-submission prelude batches onto their tails) before waiting on
    // `heaps` so D3D12 recording overlaps with the heaps round.
    if !preludes.is_empty() || !mid_syncs.is_empty() || !tail_closes.is_empty() || open_tail.is_some() {
        let _rec = crate::timeline::span("send stage: recording preludes");
        for (idx, sync, fused_prelude) in mid_syncs {
            let cmd = match (sync, fused_prelude) {
                (PreSyncList::Open(sync_list), Some(plan)) => {
                    // SAFETY: `sync_list` was left open by `card_before` with all
                    // buffers in `COMMON`, and kept alive by this submission's `Flight`.
                    unsafe { plan.record_into(host, &sync_list, &mut |r| kept.push(r.clone())) };
                    match PreSyncList::Open(sync_list).close_into_cmd() {
                        Ok(cmd) => cmd,
                        Err(e) => super::fail(format_args!("a coalesced mid pre-sync prelude list did not close ({e})")),
                    }
                }
                (other, _) => match other.close_into_cmd() {
                    Ok(cmd) => cmd,
                    Err(e) => super::fail(format_args!("a coalesced mid pre-sync list did not close ({e})")),
                },
            };
            lists[idx] = Some(cmd);
        }
        for (idx, plan) in preludes {
            lists[idx] = Some(plan.record_pooled(host, submission, &mut |r| kept.push(r.clone())));
        }
        if tail_closes.len() >= 3 {
            let slots: Vec<Mutex<Option<TailClose>>> = tail_closes.into_iter().map(|tc| Mutex::new(Some(tc))).collect();
            let per_kept: Vec<Mutex<Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>>> =
                (0..slots.len()).map(|_| Mutex::new(Vec::new())).collect();
            crate::land::each_close(slots.len(), &|i| {
                let Some(tc) = slots[i].lock().unwrap_or_else(|e| e.into_inner()).take() else {
                    return;
                };
                let mut local_kept = Vec::new();
                if let Some(batch) = tc.batch {
                    tc.rec.narrow_stage_state(tc.stage_cap);
                    // SAFETY: `tc.rec` is unique, open, and kept alive by this submission's `Flight`.
                    unsafe { batch.record_onto_rec(host, &tc.rec, tc.timer.as_deref(), &mut |r| local_kept.push(r.clone())) };
                }
                if let Some(timer) = tc.timer.as_deref() {
                    timer.finish(tc.rec.list_for_query());
                }
                // SAFETY: `tc.rec` is unique, open, and ready to close before `ExecuteCommandLists`.
                if let Err(e) = unsafe { tc.rec.close_now() } {
                    super::fail(format_args!("a deferred host command list did not close ({e})"));
                }
                if !local_kept.is_empty() {
                    *per_kept[i].lock().unwrap_or_else(|e| e.into_inner()) = local_kept;
                }
            });
            for k in per_kept {
                kept.extend(k.into_inner().unwrap_or_else(|e| e.into_inner()));
            }
        } else {
            for tc in tail_closes {
                if let Some(batch) = tc.batch {
                    tc.rec.narrow_stage_state(tc.stage_cap);
                    // SAFETY: `tc.rec` is open and kept alive by this submission's `Flight`.
                    unsafe { batch.record_onto_rec(host, &tc.rec, tc.timer.as_deref(), &mut |r| kept.push(r.clone())) };
                }
                if let Some(timer) = tc.timer.as_deref() {
                    timer.finish(tc.rec.list_for_query());
                }
                // SAFETY: `tc.rec` is open and ready to close before `ExecuteCommandLists`.
                if let Err(e) = unsafe { tc.rec.close_now() } {
                    super::fail(format_args!("a deferred host command list did not close ({e})"));
                }
            }
        }
        if let Some(ref mut tc) = open_tail
            && let Some(batch) = tc.batch.take()
        {
            tc.rec.narrow_stage_state(tc.stage_cap);
            // SAFETY: `tc.rec` is open and kept alive by this submission's `Flight`.
            unsafe { batch.record_onto_rec(host, &tc.rec, tc.timer.as_deref(), &mut |r| kept.push(r.clone())) };
        }
    }
    if !kept.is_empty() {
        PRELUDE_KEPT.lock().unwrap_or_else(|e| e.into_inner()).0.push_back((submission, kept));
    }
    let mut stage = crate::timeline::span("send stage: waiting for the heaps' records");
    let began = std::time::Instant::now();
    drop(heaps);
    drop(extra_heaps);
    let waited = began.elapsed().as_nanos() as u64;
    crate::port_journal::heaps_waited(waited, heaps_on);
    STATS[1].fetch_add(waited, Ordering::Relaxed);
    stage.next("send stage: slots that waited for a texture");
    let making = std::time::Instant::now();
    crate::descriptor::make_waiting_of(made);
    let make_ns = making.elapsed().as_nanos() as u64;
    STATS[2].fetch_add(make_ns, Ordering::Relaxed);
    SEND_PREP_NS_TOTAL.fetch_add(waited.saturating_add(make_ns), Ordering::Relaxed);
    // Land copy-queue texture uploads during `prepare()` only while the graphics
    // queue genuinely has `> 1` batch in flight (re-checked every 250 us so
    // best-effort anti-pop-in waits never starve the graphics queue).
    if ahead_seq > 0 {
        let sent = SENT_FENCE.load(Ordering::Acquire);
        crate::texture::ahead::land_through_with_headroom(ahead_seq, || {
            // SAFETY: monotonic graphics fence query.
            sent > unsafe { host.fence.GetCompletedValue() }.saturating_add(1)
        });
    }
    ReadyJob {
        queue,
        pre_wait_compute,
        pre_sync_signal,
        wait_other,
        wait_why,
        deferred_pre,
        merged_pre,
        extra_sent_as,
        lists,
        cuts,
        open_tail,
        deferred_copy,
        value,
        prefix_fence: None,
        post_present,
        followed_by_present,
        queue_noted: false,
        #[cfg(feature = "diagnostics")]
        stamp,
    }
}

fn dispatch(host: &super::Host, mut ready: ReadyJob) -> Option<super::present_stage::Ticket> {
    let _stage = crate::timeline::span("send stage: sending");
    let sending_began = std::time::Instant::now();
    let queue = ready.queue;
    let value = ready.value;
    #[cfg(feature = "diagnostics")]
    let stamp = ready.stamp;
    dispatch_prefix(host, &mut ready, false);
    if !ready.queue_noted {
        host.note_queue_sent(queue);
    }
    #[cfg(feature = "diagnostics")]
    let sending = crate::timeline::ticks();
    // SAFETY: closed lists already submitted by `dispatch_prefix`; fence values
    // are monotonic in job order.
    let signalled = unsafe { host.queue_of(queue).Signal(host.fence_of(queue), value) };
    if let Err(e) = signalled {
        super::fail(format_args!("a submission sent ahead could not be followed by a signal ({e})"));
    }
    host.signalled[queue].store(value, Ordering::Release);
    if queue == crate::queues::GRAPHICS {
        SENT_FENCE.store(value, Ordering::Release);
    }
    super::awake::sent(&host.device);
    #[cfg(feature = "diagnostics")]
    crate::timeline::sent(sending, value, stamp);
    host.card_sent();
    let exec_ns = sending_began.elapsed().as_nanos() as u64;
    STATS[3].fetch_add(exec_ns, Ordering::Relaxed);
    SEND_EXEC_NS_TOTAL.fetch_add(exec_ns, Ordering::Relaxed);
    ready.post_present
}

/// For the split of the preparing on the frame line: empty when the stage
/// is off (the line stays as it was).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(super) fn split_text(frames: f64) -> String {
    if !on() {
        return String::new();
    }
    let s: Vec<f64> = STATS.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64).collect();
    let ms = |i: usize| s[i] / 1e6 / frames;
    format!(
        "; the send stage (VICTORY_SEND_STAGE=1), a thread of its own: {:.1} submissions, {:.1} ms waiting for the heaps' records, \
         {:.1} making slots that waited for a texture, {:.1} sending the lists, {:.1} resetting landed lists; the submitting thread waited \
         for it {:.1} times ({:.1} ms), and for its round of the heaps' records before a step wrote a heap {:.1} times ({:.1} ms)",
        s[0] / frames,
        ms(1),
        ms(2),
        ms(3),
        ms(4),
        s[5] / frames,
        ms(6),
        s[7] / frames,
        ms(8),
    )
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::Interface;

    use crate::host::transition;

    /// A `pre_sync`-style copy list that transitions its written card buffer
    /// `COPY_DEST -> COMMON` before closing can execute in the same
    /// `ExecuteCommandLists` batch ahead of a consumer list reading that buffer
    /// with zero D3D12 debug-layer errors and exact data visibility.
    #[test]
    fn merged_pre_sync_copy_to_common_visible_in_same_execute() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let _ = host.log_messages();
        let (Some((src, src_ptr)), Some(card), Some((back, back_ptr))) =
            (host.shared_buffer(256), host.uav_buffer(64 << 10), host.shared_buffer(256))
        else {
            return;
        };
        // SAFETY: mapped 256-byte buffers, idle.
        unsafe {
            src_ptr.cast::<u32>().write_volatile(0xCAFE_BABE);
            back_ptr.cast::<u32>().write_volatile(0);
        }
        // SAFETY: plain D3D12 object creation & recording.
        unsafe {
            let alloc1: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let sync_list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc1, None).unwrap();
            sync_list.CopyBufferRegion(&card, 0, &src, 0, 4);
            sync_list.ResourceBarrier(&[transition(&card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
            sync_list.Close().unwrap();

            let alloc2: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let consumer: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc2, None).unwrap();
            // Implicitly promotes `card` from `COMMON` to `COPY_SOURCE` in the same ExecuteCommandLists call.
            consumer.CopyBufferRegion(&back, 0, &card, 0, 4);
            consumer.Close().unwrap();

            let batch: [Option<ID3D12CommandList>; 2] = [Some(sync_list.cast().unwrap()), Some(consumer.cast().unwrap())];
            host.queue.ExecuteCommandLists(&batch);
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            host.queue.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            assert_eq!(back_ptr.cast::<u32>().read_volatile(), 0xCAFE_BABE);
        }
        assert_eq!(host.log_messages(), None, "D3D12 debug layer reported an error on merged pre_sync");
        drop(src);
        drop(back);
    }

    /// Merging a `pre_sync` list that leaves a hashed buffer in `COMMON` and
    /// a `card.check`-style list using an Enhanced `D3D12_BUFFER_BARRIER`
    /// (`ALL_SHADING | COPY -> COMPUTE_SHADING`, `COMMON -> SHADER_RESOURCE`)
    /// after an earlier `CopyBufferRegion` promotion executes cleanly in one
    /// `ExecuteCommandLists` batch with zero D3D12 debug-layer errors.
    #[test]
    fn merged_hashed_pre_sync_and_enhanced_check_in_same_execute() {
        let Some(host) = crate::host::host() else {
            return;
        };
        if !crate::host::place::enhanced_barriers(host) {
            return;
        }
        let _ = host.log_messages();
        let (Some((src, src_ptr)), Some(card), Some(before), Some((back, back_ptr))) = (
            host.shared_buffer(256),
            host.uav_buffer(64 << 10),
            host.uav_buffer(256),
            host.shared_buffer(256),
        ) else {
            return;
        };
        // SAFETY: mapped 256-byte buffers, idle.
        unsafe {
            src_ptr.cast::<u32>().write_volatile(0xDEAD_BEEF);
            back_ptr.cast::<u32>().write_volatile(0);
        }
        // SAFETY: plain D3D12 object creation & recording.
        unsafe {
            let alloc1: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let sync_list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc1, None).unwrap();
            sync_list.CopyBufferRegion(&card, 0, &src, 0, 4);
            sync_list.ResourceBarrier(&[transition(
                &card,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            )]);
            sync_list.ResourceBarrier(&[transition(
                &card,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
            sync_list.Close().unwrap();

            let alloc2: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let work_list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc2, None).unwrap();
            // Simulate a work list promoting `card` to `COPY_DEST` without transitioning back.
            work_list.CopyBufferRegion(&card, 0, &src, 0, 4);
            work_list.Close().unwrap();

            let alloc3: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let check_list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc3, None).unwrap();
            let list7: ID3D12GraphicsCommandList7 = check_list.cast().unwrap();
            let p = std::mem::transmute_copy::<ID3D12Resource, ID3D12Resource>(&card);
            let bar = [D3D12_BUFFER_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL_SHADING | D3D12_BARRIER_SYNC_COPY,
                SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING | D3D12_BARRIER_SYNC_COPY,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                pResource: std::mem::ManuallyDrop::new(Some(p)),
                Offset: 0,
                Size: u64::MAX,
            }];
            list7.Barrier(&[D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_BUFFER,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pBufferBarriers: bar.as_ptr(),
                },
            }]);
            check_list.CopyBufferRegion(&back, 0, &card, 0, 4);
            check_list.Close().unwrap();

            let batch: [Option<ID3D12CommandList>; 3] = [
                Some(sync_list.cast().unwrap()),
                Some(work_list.cast().unwrap()),
                Some(check_list.cast().unwrap()),
            ];
            host.queue.ExecuteCommandLists(&batch);
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            host.queue.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            assert_eq!(back_ptr.cast::<u32>().read_volatile(), 0xDEAD_BEEF);
        }
        assert_eq!(
            host.log_messages(),
            None,
            "D3D12 debug layer reported an error on merged hashed pre_sync + enhanced check"
        );
        drop(src);
        drop(before);
        drop(back);
    }

    /// `PresentWorker` allows `victory-send` to overlap CPU-side `prepare()`
    /// work with an in-flight `Present` while `wait_idle()` strictly gates
    /// `dispatch()` until `Present` completes — even if the present closure
    /// panics.
    #[test]
    fn present_worker_overlaps_prepare_and_recovers_from_panic() {
        use super::{Condvar, Mutex, Ordering, PresentWorker};
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let w = Arc::new(PresentWorker::new());
        let w_bg = w.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let bg = std::thread::spawn(move || {
            loop {
                let job = {
                    let mut st = w_bg.state.lock().unwrap();
                    loop {
                        if let Some(j) = st.pending.take() {
                            break Some(j);
                        }
                        if stop_bg.load(Ordering::Acquire) {
                            break None;
                        }
                        st = w_bg.has_work.wait(st).unwrap();
                    }
                };
                let Some(job) = job else { break };
                w_bg.run_one(job);
            }
        });

        // 1. Verify overlap: `prepare` runs while `present` holds a barrier,
        //    and `wait_idle` blocks until `present` finishes.
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let (e2, r2, f2) = (entered.clone(), release.clone(), finished.clone());
        w.start_fn(Box::new(move || {
            e2.store(true, Ordering::Release);
            let mut go = r2.0.lock().unwrap();
            while !*go {
                go = r2.1.wait(go).unwrap();
            }
            f2.store(true, Ordering::Release);
        }));
        while !entered.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        // Simulated Frame N+1 `prepare()` runs concurrently while Present is still active!
        assert!(!finished.load(Ordering::Acquire));
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        w.wait_idle();
        assert!(finished.load(Ordering::Acquire));

        // 2. Verify panic inside present does not deadlock `wait_idle`.
        w.start_fn(Box::new(|| panic!("simulated driver present panic")));
        w.wait_idle();

        stop.store(true, Ordering::Release);
        w.has_work.notify_all();
        bg.join().unwrap();
    }

    /// Leaving `pre_sync` open (`PreSyncList::Open`) and appending a leading
    /// `PreludeBatch` directly onto its tail before closing executes cleanly in
    /// one `ExecuteCommandLists` call with zero D3D12 debug-layer errors.
    #[test]
    fn fused_open_pre_sync_with_leading_prelude_clean() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let _ = host.log_messages();
        let (Some((src, src_ptr)), Some(card), Some((back, back_ptr))) =
            (host.shared_buffer(256), host.uav_buffer(64 << 10), host.shared_buffer(256))
        else {
            return;
        };
        // SAFETY: mapped 256-byte buffers, idle.
        unsafe {
            src_ptr.cast::<u32>().write_volatile(0xDEAD_BEEF);
            back_ptr.cast::<u32>().write_volatile(0);
        }
        // SAFETY: plain D3D12 recording and synchronization.
        unsafe {
            let alloc: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let sync_list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).unwrap();
            sync_list.CopyBufferRegion(&card, 0, &src, 0, 4);
            sync_list.ResourceBarrier(&[transition(&card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
            // Append an empty/barrier prelude onto the still-open `pre_sync` list before closing.
            let batch = super::super::PreludeBatch {
                items: vec![super::super::PreludeItem::WaitForAll],
            };
            let mut kept = Vec::new();
            batch.record_into(host, &sync_list, &mut |r| kept.push(r.clone()));
            let cmd = super::PreSyncList::Open(sync_list).close_into_cmd().unwrap();

            let alloc2: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let consumer: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc2, None).unwrap();
            consumer.CopyBufferRegion(&back, 0, &card, 0, 4);
            consumer.Close().unwrap();

            let batch_cmds: [Option<ID3D12CommandList>; 2] = [Some(cmd), Some(consumer.cast().unwrap())];
            host.queue.ExecuteCommandLists(&batch_cmds);
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            host.queue.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            assert_eq!(back_ptr.cast::<u32>().read_volatile(), 0xDEAD_BEEF);
        }
        assert_eq!(host.log_messages(), None, "D3D12 debug layer reported an error on fused open pre_sync");
        drop(src);
        drop(back);
    }

    #[test]
    fn coalesce_graphics_jobs_fuses_leading_prelude_and_preserves_order() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let make_job = |lists_n: usize, submission: u64, value: u64, pre_sync: Option<super::PreSync>| super::Job {
            queue: crate::queues::GRAPHICS,
            pre_wait_compute: 0,
            pre_sync_signal: 0,
            wait_other: 0,
            wait_why: 0,
            pre_sync,
            heaps: crate::descriptor::SyncedHeaps::none(),
            heaps_on: false,
            made: vec![submission as usize],
            preludes: Vec::new(),
            mid_syncs: Vec::new(),
            tail_closes: Vec::new(),
            tail_can_fuse: false,
            needs_full_wait: false,
            lists: (0..lists_n).map(|_| None).collect(),
            cuts: Vec::new(),
            submission,
            value,
            ahead_seq: submission,
            deferred_copy: None,
            post_present: None,
            followed_by_present: false,
            #[cfg(feature = "diagnostics")]
            stamp: None,
        };

        // 1. Compatible graphics job with zero-GPU pre_sync (only `sent_as`) merges cleanly
        //    and fuses `next.preludes[0]` onto `job.tail_closes.last()` with a `WaitForAll`.
        let list_a = host.new_list().unwrap();
        let mut job_a = make_job(1, 10, 100, None);
        job_a.tail_closes.push(super::TailClose {
            rec: list_a.list.clone(),
            batch: None,
            timer: None,
            stage_cap: super::super::rec::STAGE_ALL,
        });
        job_a.tail_can_fuse = true;

        let mut job_b = make_job(
            3,
            11,
            101,
            Some(super::PreSync {
                up_wait: None,
                sync: None,
                sync_can_merge: false,
                sync_queue: crate::queues::GRAPHICS,
                sync_wait_other: 0,
                sync_wait_why: 0,
                extra: Vec::new(),
                sent_as: 77,
            }),
        );
        job_b.preludes.push((0, super::super::PreludeBatch { items: vec![super::super::PreludeItem::WaitForAll] }));
        job_b.preludes.push((2, super::super::PreludeBatch { items: vec![super::super::PreludeItem::WaitForAll] }));
        job_b.cuts.push(2);
        job_b.followed_by_present = true;

        assert!(job_a.can_coalesce_graphics_head());
        assert!(job_a.can_coalesce_graphics_next(&job_b));

        let mut extra_heaps = Vec::new();
        let mut extra_sent_as = 0u64;
        job_a.merge_graphics_next(job_b, &mut extra_heaps, &mut extra_sent_as);

        // `job_b.lists[0]` (the leading prelude placeholder) was fused onto `job_a.tail_closes[0]`
        // without injecting a synthetic `WaitForAll` because `job_b.needs_full_wait == false`.
        assert_eq!(job_a.lists.len(), 3);
        assert_eq!(job_a.preludes.len(), 1);
        assert_eq!(job_a.preludes[0].0, 2); // shifted: (2 - 1) + 1 = 2
        assert_eq!(job_a.cuts, vec![2]);
        assert_eq!(job_a.tail_closes[0].batch.as_ref().unwrap().items.len(), 1);
        assert_eq!(job_a.submission, 11);
        assert_eq!(job_a.value, 101);
        assert_eq!(job_a.ahead_seq, 11);
        assert_eq!(job_a.made, vec![10, 11]);
        assert!(job_a.followed_by_present);
        assert_eq!(extra_sent_as, 77);
        assert_eq!(extra_heaps.len(), 1);
        assert!(!job_a.tail_can_fuse);

        // 2. Job with cross-queue wait or non-mergeable GPU `pre_sync` must NOT coalesce,
        //    whereas a clean `sync_can_merge` graphics `pre_sync` coalesces cleanly with
        //    its leading prelude fused onto the open sync list after `WaitForAll`.
        let mut blocked_wait = make_job(1, 12, 102, None);
        blocked_wait.wait_other = 5;
        assert!(!job_a.can_coalesce_graphics_next(&blocked_wait));

        let alloc: ID3D12CommandAllocator =
            unsafe { host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.unwrap();
        let sync_l: ID3D12GraphicsCommandList =
            unsafe { host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }.unwrap();
        let mut mergeable_sync = make_job(
            2,
            13,
            103,
            Some(super::PreSync {
                up_wait: None,
                sync: Some(super::PreSyncList::Open(sync_l)),
                sync_can_merge: true,
                sync_queue: crate::queues::GRAPHICS,
                sync_wait_other: 0,
                sync_wait_why: 0,
                extra: Vec::new(),
                sent_as: 78,
            }),
        );
        mergeable_sync.preludes.push((0, super::super::PreludeBatch { items: vec![super::super::PreludeItem::WaitForAll] }));
        assert!(job_a.can_coalesce_graphics_next(&mergeable_sync));
        job_a.merge_graphics_next(mergeable_sync, &mut extra_heaps, &mut extra_sent_as);
        assert_eq!(extra_sent_as, 78);
        assert_eq!(job_a.mid_syncs.len(), 1);
        assert!(job_a.mid_syncs[0].2.is_some());
        // Leading `SyncBeforeCopy` prelude was inserted before `mid_syncs[0]` because `job_a.tail_can_fuse` was false.
        assert_eq!(job_a.preludes.len(), 2);
        assert_eq!(job_a.mid_syncs[0].0, job_a.preludes[1].0 + 1);
        // Verify recording `SyncBeforeCopy` onto a real D3D12 command list closes cleanly under debug layer.
        let test_list = host.new_list().unwrap();
        let sync_batch = super::super::PreludeBatch {
            items: vec![super::super::PreludeItem::SyncBeforeCopy],
        };
        unsafe {
            sync_batch.record_onto_rec(host, &test_list.list, None, &mut |_| {});
            test_list.list.close().expect("SyncBeforeCopy barrier must be valid on ID3D12GraphicsCommandList7");
        }

        let alloc2: ID3D12CommandAllocator =
            unsafe { host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.unwrap();
        let sync_l2: ID3D12GraphicsCommandList =
            unsafe { host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc2, None) }.unwrap();
        let blocked_sync = make_job(
            1,
            14,
            104,
            Some(super::PreSync {
                up_wait: None,
                sync: Some(super::PreSyncList::Open(sync_l2)),
                sync_can_merge: false,
                sync_queue: crate::queues::GRAPHICS,
                sync_wait_other: 0,
                sync_wait_why: 0,
                extra: Vec::new(),
                sent_as: 79,
            }),
        );
        assert!(!job_a.can_coalesce_graphics_next(&blocked_sync));
    }

    /// Fusing plain `present_copy` legacy `ResourceBarrier` + `CopyResource`
    /// onto an open `Rec` tail list that already emitted Enhanced `Barrier()`
    /// executes cleanly in a single command list under the D3D12 debug layer
    /// and copies exact texture pixels.
    #[test]
    fn fused_present_copy_on_open_enhanced_tail_clean() {
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        let Some(host) = crate::host::host() else {
            return;
        };
        let _ = host.log_messages();
        let make_tex = |initial: D3D12_RESOURCE_STATES| -> Option<ID3D12Resource> {
            let props = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 4,
                Height: 4,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                ..Default::default()
            };
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: plain 4x4 RGBA8 default texture.
            unsafe {
                host.device
                    .CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, initial, None, &mut res)
                    .ok()?;
            }
            res
        };
        let (Some(src), Some(dst), Some((up, up_ptr)), Some((rb, rb_ptr))) = (
            make_tex(D3D12_RESOURCE_STATE_COPY_DEST),
            make_tex(D3D12_RESOURCE_STATE_PRESENT),
            host.shared_buffer(4096),
            host.shared_buffer(4096),
        ) else {
            return;
        };
        // SAFETY: mapped 4 KiB staging buffers.
        unsafe {
            up_ptr.cast::<u32>().write_volatile(0x1122_3344);
            rb_ptr.cast::<u32>().write_volatile(0);
        }
        let work = host.new_list().unwrap();
        let footprint = D3D12_SUBRESOURCE_FOOTPRINT {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Width: 4,
            Height: 4,
            Depth: 1,
            RowPitch: 256,
        };
        // SAFETY: open command list, live resources, synchronized via fence before readback.
        unsafe {
            // Upload pixel `(0,0) = 0x1122_3344` into `src` and transition to `PIXEL_SHADER_RESOURCE`.
            let list = work.list.list_for_copy_texture();
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(src.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(up.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: footprint,
                    },
                },
            };
            list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
            std::mem::ManuallyDrop::into_inner(src_loc.pResource);
            list.ResourceBarrier(&[transition(
                &src,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            )]);
            // Also emit an Enhanced `WaitForAll` barrier onto the same open `Rec` list!
            let batch = super::super::PreludeBatch {
                items: vec![super::super::PreludeItem::WaitForAll],
            };
            batch.record_onto_rec(host, &work.list, None, &mut |_| {});
            // Now fuse `record_plain_present_copy` directly onto the same open `Rec` tail!
            super::record_plain_present_copy(
                host,
                work.list.list_for_copy_texture(),
                &src,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                &dst,
                None,
            );
            // Copy `dst` back to readback buffer to verify exact pixels.
            let list2 = work.list.list_for_copy_texture();
            list2.ResourceBarrier(&[transition(
                &dst,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let rb_dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(rb.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: footprint,
                    },
                },
            };
            let rb_src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(dst.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list2.CopyTextureRegion(&rb_dst, 0, 0, 0, &rb_src, None);
            std::mem::ManuallyDrop::into_inner(rb_dst.pResource);
            std::mem::ManuallyDrop::into_inner(rb_src.pResource);
            work.list.close_now().unwrap();

            let cmd = work.list.as_command_list().unwrap();
            host.queue.ExecuteCommandLists(&[Some(cmd)]);
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            host.queue.Signal(&fence, 1).unwrap();
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            assert_eq!(rb_ptr.cast::<u32>().read_volatile(), 0x1122_3344);
        }
        assert_eq!(
            host.log_messages(),
            None,
            "D3D12 debug layer reported an error on fused present_copy on open enhanced tail"
        );
        drop(src);
        drop(dst);
        drop(up);
        drop(rb);
    }

    #[test]
    fn present_worker_timeout_latches_once_per_present_gen() {
        use super::{Condvar, Mutex, Ordering, PresentWorker};
        use std::sync::{Arc, Barrier};
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let w = Arc::new(PresentWorker::new());
        let w_bg = w.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let bg = std::thread::spawn(move || {
            loop {
                let job = {
                    let mut st = w_bg.state.lock().unwrap();
                    while st.pending.is_none() {
                        if stop_bg.load(Ordering::Acquire) {
                            return;
                        }
                        st = w_bg.has_work.wait(st).unwrap();
                    }
                    st.in_present = true;
                    let job = st.pending.take().unwrap();
                    drop(st);
                    w_bg.idle.notify_all();
                    w_bg.idle_event.signal();
                    job
                };
                w_bg.run_one(job);
            }
        });

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_job = entered.clone();
        let release_job = release.clone();
        w.start_fn(Box::new(move || {
            entered_job.wait();
            let mut g = release_job.0.lock().unwrap();
            while !*g {
                g = release_job.1.wait(g).unwrap();
            }
        }));
        entered.wait();

        assert!(!w.wait_idle_timeout(Duration::from_millis(2)));
        // Same `present_gen` latches bypassed: second timeout returns immediately without sleeping 50ms.
        let t0 = Instant::now();
        assert!(!w.wait_idle_timeout(Duration::from_millis(50)));
        assert!(t0.elapsed() < Duration::from_millis(15));

        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        w.wait_idle();

        // Next `start_fn` advances `present_gen` and clears the latch cleanly.
        let done = Arc::new(AtomicBool::new(false));
        let done_job = done.clone();
        w.start_fn(Box::new(move || {
            done_job.store(true, Ordering::Release);
        }));
        assert!(w.wait_idle_timeout(Duration::from_millis(500)));
        assert!(done.load(Ordering::Acquire));

        stop.store(true, Ordering::Release);
        w.has_work.notify_all();
        let _ = bg.join();
    }

    #[test]
    fn present_worker_waits_for_queued_present_past_short_budget_before_entering_present() {
        use super::{Ordering, PresentWorker};
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let w = PresentWorker::new();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_job = ran.clone();

        // Enqueue a job with no worker popping it yet (`in_present == false`).
        w.start_fn(Box::new(move || {
            ran_job.store(true, Ordering::Release);
        }));

        // Waiting with `max_wait = 50 us` while `!in_present` must NOT bypass at 50 us;
        // it must wait up to `wakeup_deadline` (~2 ms safety cap) before timing out.
        let t0 = Instant::now();
        assert!(!w.wait_idle_timeout(Duration::from_micros(50)));
        assert!(t0.elapsed() >= Duration::from_millis(1));
        assert!(!ran.load(Ordering::Acquire));

        // Now pop and run the queued job manually.
        let job = {
            let mut st = w.state.lock().unwrap();
            st.in_present = true;
            let job = st.pending.take().unwrap();
            drop(st);
            w.idle.notify_all();
            w.idle_event.signal();
            job
        };
        w.run_one(job);
        assert!(ran.load(Ordering::Acquire));

        // Subsequent job finishes cleanly and clears `bypassed_gen` / `in_present`.
        let next_ran = Arc::new(AtomicBool::new(false));
        let next_ran_job = next_ran.clone();
        w.start_fn(Box::new(move || {
            next_ran_job.store(true, Ordering::Release);
        }));
        let job2 = {
            let mut st = w.state.lock().unwrap();
            st.in_present = true;
            st.pending.take().unwrap()
        };
        w.run_one(job2);
        assert!(w.wait_idle_timeout(Duration::from_millis(500)));
        assert!(next_ran.load(Ordering::Acquire));
    }

    #[test]
    fn present_worker_wakes_early_when_present_completes_and_enforces_min_in_present_wait() {
        use super::{Condvar, Mutex, Ordering, PresentWorker};
        use std::sync::{Arc, Barrier};
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let w = Arc::new(PresentWorker::new());
        let w_bg = w.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let bg = std::thread::spawn(move || {
            loop {
                let job = {
                    let mut st = w_bg.state.lock().unwrap();
                    while st.pending.is_none() {
                        if stop_bg.load(Ordering::Acquire) {
                            return;
                        }
                        st = w_bg.has_work.wait(st).unwrap();
                    }
                    st.in_present = true;
                    let job = st.pending.take().unwrap();
                    drop(st);
                    w_bg.idle.notify_all();
                    w_bg.idle_event.signal();
                    job
                };
                w_bg.run_one(job);
            }
        });

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_job = entered.clone();
        let release_job = release.clone();
        w.start_fn(Box::new(move || {
            entered_job.wait();
            let mut g = release_job.0.lock().unwrap();
            while !*g {
                g = release_job.1.wait(g).unwrap();
            }
        }));
        entered.wait();

        // While `in_present == true` and blocked, `wait_idle_timeout` must respect
        // `max_wait` (no 0 us FIFO bypass).
        let t0 = Instant::now();
        assert!(!w.wait_idle_timeout(Duration::from_millis(4)));
        assert!(t0.elapsed() >= Duration::from_millis(2));

        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        w.wait_idle();

        // Signaling completion via `idle_event` wakes a long timeout well before 500 ms.
        let entered2 = Arc::new(Barrier::new(2));
        let entered2_job = entered2.clone();
        w.start_fn(Box::new(move || {
            entered2_job.wait();
            std::thread::sleep(Duration::from_millis(2));
        }));
        entered2.wait();
        let wake_t0 = Instant::now();
        assert!(w.wait_idle_timeout(Duration::from_millis(500)));
        assert!(wake_t0.elapsed() < Duration::from_millis(50));

        stop.store(true, Ordering::Release);
        w.has_work.notify_all();
        let _ = bg.join();
    }

    #[test]
    fn start_fn_resets_stale_idle_event_from_previous_completion() {
        use super::PresentWorker;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let w = PresentWorker::new();
        // Complete a first job with no timeout waiter, leaving `idle_event` signaled.
        w.start_fn(Box::new(|| {}));
        let first_job = w.state.lock().unwrap().pending.take().unwrap();
        w.run_one(first_job);

        // Enqueue a second job that has not entered `Present`; `start_fn` must
        // clear the stale `idle_event` so `wait_idle_timeout(50us)` enforces
        // `wakeup_deadline` instead of waking immediately on the leftover signal.
        let ran = Arc::new(AtomicBool::new(false));
        let ran_job = ran.clone();
        w.start_fn(Box::new(move || {
            ran_job.store(true, Ordering::Release);
        }));
        let t0 = Instant::now();
        assert!(!w.wait_idle_timeout(Duration::from_micros(50)));
        assert!(t0.elapsed() >= Duration::from_millis(1));
        assert!(!ran.load(Ordering::Acquire));

        let second_job = w.state.lock().unwrap().pending.take().unwrap();
        w.run_one(second_job);
    }
}
