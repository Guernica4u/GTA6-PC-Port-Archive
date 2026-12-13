//! Lock-free diagnostics state tags for pipeline worker threads and queues.

use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// State tag for `victory-submit`.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum SubmitState {
    Init = 0,
    IdleEmpty = 1,
    SpinVal = 2,
    WaitVal = 3,
    HelpLists = 4,
    WaitWork = 5,
    Look = 6,
    JobGo = 7,
}

/// State tag for `victory-send`.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum SendState {
    Init = 0,
    Idle = 1,
    Prepare = 2,
    WaitPresent = 3,
    CoalesceWait = 4,
    Dispatch = 5,
    Land = 6,
}

/// State tag for `victory-relay`.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum RelayState {
    Init = 0,
    Idle = 1,
    WaitFence = 2,
    Land = 3,
}

/// State tag for `victory-late-wait`.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum LateWaitState {
    Init = 0,
    Idle = 1,
    WaitFence = 2,
    Settle = 3,
}

/// Binary state tag for helper workers (`victory-present`, `victory-textures`, `victory-heap-sync`).
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum WorkerBusyState {
    Init = 0,
    Idle = 1,
    Active = 2,
}

static SUBMIT: AtomicU8 = AtomicU8::new(0);
static SEND: AtomicU8 = AtomicU8::new(0);
static PRESENT: AtomicU8 = AtomicU8::new(1);
static RELAY: AtomicU8 = AtomicU8::new(0);
static LATE_WAIT: AtomicU8 = AtomicU8::new(0);
static TEXTURES: AtomicU8 = AtomicU8::new(0);
static HEAP_SYNC: AtomicU8 = AtomicU8::new(0);

static LANE_PRESENTS: AtomicUsize = AtomicUsize::new(0);
static LANE_RUNS: AtomicUsize = AtomicUsize::new(0);
static WAIT_PRESENTS_N: AtomicU64 = AtomicU64::new(0);
static WAIT_RUNS_N: AtomicU64 = AtomicU64::new(0);
static SEND_DEPTH: AtomicUsize = AtomicUsize::new(0);
static RELAY_TARGET: AtomicU64 = AtomicU64::new(0);

pub(crate) fn set_submit(s: SubmitState) {
    SUBMIT.store(s as u8, Relaxed);
}

pub(crate) fn set_send(s: SendState) {
    SEND.store(s as u8, Relaxed);
}

pub(crate) fn set_present(s: WorkerBusyState) {
    PRESENT.store(s as u8, Relaxed);
}

pub(crate) fn set_relay(s: RelayState) {
    RELAY.store(s as u8, Relaxed);
}

pub(crate) fn set_late_wait(s: LateWaitState) {
    LATE_WAIT.store(s as u8, Relaxed);
}

pub(crate) fn set_textures(s: WorkerBusyState) {
    TEXTURES.store(s as u8, Relaxed);
}

pub(crate) fn set_heap_sync(s: WorkerBusyState) {
    HEAP_SYNC.store(s as u8, Relaxed);
}

pub(crate) fn set_lane_counts(presents: usize, runs: usize) {
    LANE_PRESENTS.store(presents, Relaxed);
    LANE_RUNS.store(runs, Relaxed);
}

pub(crate) fn bump_wait_presents() {
    WAIT_PRESENTS_N.fetch_add(1, Relaxed);
}

pub(crate) fn bump_wait_runs() {
    WAIT_RUNS_N.fetch_add(1, Relaxed);
}

pub(crate) fn set_send_depth(depth: usize) {
    SEND_DEPTH.store(depth, Relaxed);
}

pub(crate) fn set_relay_target(target: u64) {
    RELAY_TARGET.store(target, Relaxed);
}

fn submit_name(v: u8) -> &'static str {
    match v {
        1 => "idle_empty",
        2 => "spin_val",
        3 => "wait_val",
        4 => "help_lists",
        5 => "wait_work",
        6 => "look",
        7 => "job_go",
        _ => "init",
    }
}

fn send_name(v: u8) -> &'static str {
    match v {
        1 => "idle",
        2 => "prepare",
        3 => "wait_pres",
        4 => "coal_wait",
        5 => "dispatch",
        6 => "land",
        _ => "init",
    }
}

fn relay_name(v: u8) -> &'static str {
    match v {
        1 => "idle",
        2 => "wait_fence",
        3 => "land",
        _ => "init",
    }
}

fn late_wait_name(v: u8) -> &'static str {
    match v {
        1 => "idle",
        2 => "wait_fence",
        3 => "settle",
        _ => "init",
    }
}

fn worker_name(v: u8) -> &'static str {
    match v {
        1 => "idle",
        2 => "active",
        _ => "init",
    }
}

/// Formats all lock-free pipeline thread states and queue depths into one compact summary.
pub(crate) fn pipeline_state_summary() -> String {
    format!(
        "sub={} send={} pres={} rel={} lw={} tex={} hsync={} lane_p={} lane_r={} wp={} wr={} send_q={} rel_tgt={}",
        submit_name(SUBMIT.load(Relaxed)),
        send_name(SEND.load(Relaxed)),
        worker_name(PRESENT.load(Relaxed)),
        relay_name(RELAY.load(Relaxed)),
        late_wait_name(LATE_WAIT.load(Relaxed)),
        worker_name(TEXTURES.load(Relaxed)),
        worker_name(HEAP_SYNC.load(Relaxed)),
        LANE_PRESENTS.load(Relaxed),
        LANE_RUNS.load(Relaxed),
        WAIT_PRESENTS_N.load(Relaxed),
        WAIT_RUNS_N.load(Relaxed),
        SEND_DEPTH.load(Relaxed),
        RELAY_TARGET.load(Relaxed),
    )
}
