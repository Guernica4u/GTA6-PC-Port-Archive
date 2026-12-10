//! Opt-in merging of consecutive compatible `DrawInstanced` calls into one
//! `ExecuteIndirect` batch (`VICTORY_DRAW_MERGE`, default off).
//!
//! The title records 1.3k-7.5k draws a frame, mostly through
//! `DrawInstanced`, and most of the CPU side of a draw is the host call and
//! the state it re-checks. Draws that follow each other with *exactly* the
//! same state — same host pipeline, root signature, heaps, root arguments,
//! vertex and index buffers, render targets and viewports/scissors — need
//! only their four argument words recorded apart: one `ExecuteIndirect` can
//! run them all. [`Plan`] holds that decision as pure state; [`Merger`]
//! records the batch through [`open_cpu`].
//!
//! What makes the merge safe is what is checked, not what is assumed:
//!
//! - The batch's `ExecuteIndirect` is recorded where its first draw was, and
//!   no later member records anything: every member after the first is
//!   appended only while [`Key`] — the title's own state digest
//!   (`State::title_digest`) plus the host list's binding stamps — is
//!   unchanged. A state setter, dispatch, indirect execution, barrier, copy,
//!   clear, resolve, wait or list close *breaks* the run
//!   (`list::with_state`, and `list::merge_break` on the list-level calls),
//!   so nothing can be recorded between the batch's execution and a later
//!   member's draw but idempotent re-binds of the very same state.
//! - Pipelines that do anything beyond a single draw step are outside the
//!   class: UAV stores, mesh and compute, the rectangle geometry stage, the
//!   decoration bake, light probes, ambient stand-ins, watched and UI
//!   composite passes. Those keep the old path bit for bit.
//! - Draws that provably do nothing — no vertices or no instances, or a
//!   scissor that is empty — are culled (counted as `culled_draws`).
//! - If scratch memory or the host command signature is unavailable the draw
//!   is recorded exactly as before. A plan that cannot prove compatibility
//!   never merges: the fallback is the old path, not a guess.
//!
//! The GPU-driven half — argument generation and order-preserving culling by
//! a compute shader — is [`source`] with its CPU reference ([`reference`]).
//! It is compiled and run on WARP by the tests here, but the live recording
//! path uses the CPU-built argument buffer ([`open_cpu`]): a mapped upload
//! buffer is legal as indirect arguments but not as a shader resource view on
//! every host, so the live compute path needs a shader-readable record buffer
//! (a per-list mapped shared buffer, as `crate::shadow` uses) which is the
//! next slice. `VICTORY_DRAW_MERGE=gpu` is therefore not wired yet; the pass
//! and its reference are the tested scaffold for it.
//!
//! Limits of this slice (shortcuts, all logged in the switch's line):
//!
//! - Only non-indexed `DrawInstanced` is merged; indexed draws keep the old
//!   path.
//! - A batch holds at most [`CAP`] records; a longer run starts another batch.
//! - The argument buffer's size is per batch: a list with tiny runs of
//!   compatible draws pays one small scratch block each, not one record each.
//! - Culling is what the arguments and the scissor already say. Real culling
//!   (frustum, HZB occlusion) needs per-draw bounds the title does not pass
//!   to these draws; the compute pass is the hook for it (it takes a visible
//!   per-record flag and compacts in order).
//! - In-game pixel comparison is owed (README: the A/B recipe).
//!
//! What the counters mean (evidence, not a claim): `merged_draws` counts the
//! first, and only, record of a batch as merged, so one whole batch can save
//! zero D3D12 draw calls. `calls_saved` is the real count — every appended
//! record, that is `batch size - 1` summed — and the batch-size histogram
//! says how many batches are one record long (saving nothing while still
//! costing one `ExecuteIndirect`). Direct draws are split by class: indexed,
//! pipeline outside the class, rectangle topology, missing scratch/signature.
//! The three costs this switch adds are timed per frame: key construction
//! (title digest plus binding stamps), upload (the mapped argument records)
//! and recording (the `ExecuteIndirect` call). A one-record batch keeps the
//! current recording, one `ExecuteIndirect`; the counters just count it as
//! zero saved, so a later "leave singletons on `DrawInstanced`" change has a
//! baseline. Timing adds a few clock reads per candidate draw (key
//! construction, and the upload/record of an open or appended batch); it is
//! evidence, not intended to stay on the hot path forever.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Records one batch holds: one 64-lane group in the GPU pass.
pub(crate) const CAP: u32 = 64;
/// The words of a draw's arguments (`D3D12_DRAW_ARGUMENTS`).
pub(crate) const WORDS: usize = 4;
/// The bytes of a draw's arguments.
pub(crate) const RECORD_BYTES: u64 = 16;
/// One batch's CPU-mode upload block: the count, then the argument records.
pub(crate) const CPU_BLOCK: u64 = 16 + CAP as u64 * RECORD_BYTES;
/// A record of the GPU argument pass: the four argument words and a visible
/// flag.
#[cfg(test)]
pub(crate) const GPU_RECORD_BYTES: u64 = 20;
/// The GPU argument pass's record block: the count, then the records.
#[cfg(test)]
pub(crate) const GPU_BLOCK: u64 = 16 + CAP as u64 * GPU_RECORD_BYTES;
/// The card buffer the GPU pass writes: the arguments, then the count.
#[cfg(test)]
pub(crate) const GPU_ARGS_BYTES: u64 = CAP as u64 * RECORD_BYTES;
#[cfg(test)]
pub(crate) const GPU_COUNT_AT: u64 = GPU_ARGS_BYTES;
#[cfg(test)]
pub(crate) const GPU_CARD_BYTES: u64 = GPU_ARGS_BYTES + 8;

/// The switch: `VICTORY_DRAW_MERGE` on (any value but `0`) merges; default
/// off, where every draw takes the old path with no digest computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    /// Arguments built on the CPU into a mapped upload block.
    Cpu,
}

impl Mode {
    const fn from_on(on: bool) -> Self {
        if on { Mode::Cpu } else { Mode::Off }
    }

    pub(crate) const fn on(self) -> bool {
        matches!(self, Mode::Cpu)
    }

    /// The mode this run has, read once.
    pub(crate) fn current() -> Self {
        static MODE: OnceLock<Mode> = OnceLock::new();
        *MODE.get_or_init(|| {
            let mode = Mode::from_on(crate::switch::on("VICTORY_DRAW_MERGE"));
            if mode.on() {
                tracing::info!(
                    "draw merge on: consecutive compatible DrawInstanced calls become one ExecuteIndirect \
                     batch (VICTORY_DRAW_MERGE; unset or 0: the old path)"
                );
            }
            mode
        })
    }
}

/// Whether the merge is on at all, for the break hooks (a lock-free load when
/// it is off, which it is by default).
pub(crate) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| Mode::current().on())
}

/// One draw's arguments, the same words `DrawInstanced` takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DrawArgs {
    pub vertex_count: u32,
    pub instance_count: u32,
    pub start_vertex: u32,
    pub start_instance: u32,
}

impl DrawArgs {
    pub(crate) const fn new(
        vertex_count: u32,
        instance_count: u32,
        start_vertex: u32,
        start_instance: u32,
    ) -> Self {
        Self {
            vertex_count,
            instance_count,
            start_vertex,
            start_instance,
        }
    }

    pub(crate) const fn words(self) -> [u32; WORDS] {
        [
            self.vertex_count,
            self.instance_count,
            self.start_vertex,
            self.start_instance,
        ]
    }

    /// The draw is a no-op by the D3D12 rules: no primitives, or no
    /// instances of them, rasterize.
    pub(crate) const fn idle(self) -> bool {
        self.vertex_count == 0 || self.instance_count == 0
    }
}

/// The host list's binding stamps a batch's draws must share, beside the
/// title's own state digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct HostKey {
    /// Which host list (a cut's new one, or this one after its reset, has
    /// another) — [`crate::host::HostList::use_id`].
    pub list: u64,
    /// The host pipeline last set.
    pub pso: u64,
    /// The graphics root signature last set.
    pub root_signature: u64,
    /// The descriptor heaps last set, and whether a set was recorded.
    pub heaps: [u64; 2],
    pub heaps_set: bool,
    /// The host's primitive topology (`u32::MAX`: none set).
    pub topology: u32,
    /// The host's vertex buffer views: slots, and the memo stamp they were
    /// given at.
    pub vertex: Option<[u64; 4]>,
    /// The host's index buffer view and its memo stamp.
    pub index: Option<[u64; 3]>,
    /// The targets' state readiness stamp: list epoch and depth state.
    pub targets_ready: Option<[u64; 2]>,
    /// The list's epochs: any transition or buffer change moves them.
    pub epoch: u64,
    pub buffer_epoch: u64,
    /// [`crate::shadow::copies_changed`]: any host copy refreshed moves it.
    pub copies: u64,
    /// [`crate::host::moment`]: copies of memory outside buffers note it when
    /// they are asked for (it moves every 100 ms, so it also bounds a batch's
    /// age).
    pub moment: u64,
    /// The part of a cut recording (state is replayed into a new part).
    pub part: u64,
    /// Tables made afresh in this list and dynamic slots taken so far: both
    /// only grow, and a table binding that needed one is another binding.
    pub fresh_tables: u64,
    pub dynamic: u64,
    /// The table-entry memo's stamps and map size.
    pub entries: [u64; 3],
    /// Root views brought up to date in this list so far.
    pub root_views: u64,
    /// Work counters of the list's table memos.
    pub tables: [u64; 4],
    /// Which of the title's direct fixed-function state setters the host list
    /// has been given (they record at once, not at the next draw).
    pub flags: u32,
}

/// Everything about a draw that must be equal for it to join the open batch:
/// the title's state digest and the host list's binding stamps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub title: [u64; 8],
    pub host: HostKey,
}

/// Why a draw was recorded directly instead of merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// An indexed draw: only non-indexed `DrawInstanced` is merged so far.
    Indexed,
    /// The pipeline is outside the class (stores, mesh, rectangles, bake,
    /// probes, ambient, watched, UI composite).
    Pipeline,
    /// The draw would be expanded on the CPU (rectangle topology).
    Topology,
    /// No scratch memory or host command signature: the old path.
    Memory,
}

/// Closed batches by size: the batch-size histogram. The number that matters
/// most is [`Sizes::one`] — a one-record batch saves no D3D12 draw call, it
/// only costs an `ExecuteIndirect`; [`Plan::opened`] counts that first (and
/// only) record as merged, so `merged == saved` is the case with no savings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sizes {
    pub one: u64,
    pub two: u64,
    pub three_four: u64,
    pub five_eight: u64,
    pub nine_sixteen: u64,
    pub seventeen_thirtytwo: u64,
    pub thirtythree_sixtyfour: u64,
}

impl Sizes {
    /// Counts one closed batch of `n` records (`1..=CAP`).
    fn add(&mut self, n: u32) {
        let bucket = match n {
            0 => return,
            1 => &mut self.one,
            2 => &mut self.two,
            3..=4 => &mut self.three_four,
            5..=8 => &mut self.five_eight,
            9..=16 => &mut self.nine_sixteen,
            17..=32 => &mut self.seventeen_thirtytwo,
            _ => &mut self.thirtythree_sixtyfour,
        };
        *bucket += 1;
    }

    /// The closed batches the histogram counts.
    pub(crate) fn batches(self) -> u64 {
        self.one
            + self.two
            + self.three_four
            + self.five_eight
            + self.nine_sixteen
            + self.seventeen_thirtytwo
            + self.thirtythree_sixtyfour
    }
}

/// Counters of the plan, per frame for the stats lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Records folded into a batch (opened + appended): draws that no longer
    /// each record a `DrawInstanced` of their own.
    pub merged: u64,
    /// D3D12 draw calls the batches really save: every appended record, that
    /// is the summed `batch size - 1`. A one-record batch saves **zero**.
    pub saved: u64,
    /// Draws the plan proved do nothing.
    pub culled: u64,
    /// `ExecuteIndirect` executions recorded.
    pub batches: u64,
    /// Runs ended by a state change, a new host list or a full batch.
    pub splits: u64,
    /// Recorded indexed draws left direct: their class is not merged yet.
    pub indexed: u64,
    /// Non-indexed draws left direct because the pipeline is outside the
    /// class.
    pub pipeline: u64,
    /// Draws left direct because the rectangle geometry stage expands them.
    pub topology: u64,
    /// Draws left direct for want of scratch memory or a signature.
    pub memory: u64,
    /// Closed batches by size.
    pub sizes: Sizes,
    /// Nanoseconds in key construction of a candidate draw.
    pub key_ns: u64,
    /// Nanoseconds writing a batch's mapped argument records.
    pub upload_ns: u64,
    /// Nanoseconds in a batch's `ExecuteIndirect` call.
    pub record_ns: u64,
}

impl Counts {
    pub(crate) fn is_empty(self) -> bool {
        self == Counts::default()
    }

    /// Draws left on the old path, all classes together.
    pub(crate) fn direct(self) -> u64 {
        self.indexed + self.pipeline + self.topology + self.memory
    }
}

/// What to do with one draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The merge is off: record as before.
    Off,

    /// The draw provably does nothing: record nothing.
    Cull,
    /// Append as record `at` of the open batch.
    Append { at: u32 },
    /// Start a new batch; record it, then [`Plan::opened`] and append at 0.
    Open,
}

/// One open batch: its key, its list, and how many records it holds.
#[derive(Clone, Debug)]
struct Run {
    key: Key,
    list: u64,
    len: u32,
}

/// The merge plan: is a batch open, and may this draw join it? Pure state; the
/// recording is [`Merger`]'s.
#[derive(Debug)]
pub(crate) struct Plan {
    mode: Mode,
    run: Option<Run>,
    counts: Counts,
}

impl Plan {
    pub(crate) fn new(mode: Mode) -> Self {
        Self {
            mode,
            run: None,
            counts: Counts::default(),
        }
    }

    pub(crate) const fn mode(&self) -> Mode {
        self.mode
    }

    /// The decisions for one draw, given its state key, its host list and
    /// whether the draw provably does nothing.
    ///
    /// A culled draw never opens a batch (there is nothing to record), and
    /// leaves an open one alone: it can still take a later compatible draw.
    pub(crate) fn step(&mut self, key: &Key, list: u64, cull: bool) -> Step {
        if !self.mode.on() {
            self.run = None;
            return Step::Off;
        }
        let same = self
            .run
            .as_ref()
            .is_some_and(|run| run.key == *key && run.list == list && run.len < CAP);
        if cull {
            self.counts.culled += 1;
            return Step::Cull;
        }
        if same {
            // SAFETY: `same` says a run is open.
            let run = self.run.as_mut().expect("an open run");
            let at = run.len;
            run.len += 1;
            return Step::Append { at };
        }
        if let Some(run) = self.run.take() {
            // The open batch ends here, full or on a state change: its size
            // joins the histogram.
            self.counts.sizes.add(run.len);
            self.counts.splits += 1;
        }
        Step::Open
    }

    /// A batch was recorded for the draw that asked to [`Step::Open`], and
    /// its first (visible) record was written: it is open from here. The
    /// ExecuteIndirect it records already replaces this one draw's call, so
    /// it saves nothing yet.
    pub(crate) fn opened(&mut self, key: Key, list: u64) {
        self.run = Some(Run { key, list, len: 1 });
        self.counts.batches += 1;
        self.counts.merged += 1;
    }

    /// The draw that asked to [`Step::Append`] was written into the open
    /// batch: it saves exactly one D3D12 draw call. (Called after the write
    /// so a failed append is never counted as merged or saved.)
    pub(crate) fn appended(&mut self) {
        self.counts.merged += 1;
        self.counts.saved += 1;
    }

    /// Whatever is open ends here (a state change, a command of the title's,
    /// a list close, an unavailable batch). The batch's size joins the
    /// histogram; true if a batch was open.
    pub(crate) fn close(&mut self) -> bool {
        let Some(run) = self.run.take() else {
            return false;
        };
        self.counts.sizes.add(run.len);
        true
    }

    pub(crate) fn note_reject(&mut self, why: Why) {
        match why {
            Why::Indexed => self.counts.indexed += 1,
            Why::Pipeline => self.counts.pipeline += 1,
            Why::Topology => self.counts.topology += 1,
            Why::Memory => self.counts.memory += 1,
        }
    }

    /// Time of one draw's key construction (the title digest plus the host
    /// list's binding stamps), nanoseconds.
    pub(crate) fn key_ns(&mut self, ns: u64) {
        self.counts.key_ns += ns;
    }

    /// Time writing argument records into a batch's mapped block, nanoseconds.
    pub(crate) fn upload_ns(&mut self, ns: u64) {
        self.counts.upload_ns += ns;
    }

    /// Time in a batch's `ExecuteIndirect` call, nanoseconds.
    pub(crate) fn record_ns(&mut self, ns: u64) {
        self.counts.record_ns += ns;
    }

    /// The counters since the last call.
    pub(crate) fn take_counts(&mut self) -> Counts {
        std::mem::take(&mut self.counts)
    }

    #[cfg(test)]
    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }
}

/// The live half: the plan and the open batch's memory.
pub(crate) struct Merger {
    plan: Plan,
    #[cfg(windows)]
    batch: Option<CpuBatch>,
}

impl Default for Merger {
    fn default() -> Self {
        Self {
            plan: Plan::new(Mode::current()),
            #[cfg(windows)]
            batch: None,
        }
    }
}

impl Merger {
    pub(crate) fn mode(&self) -> Mode {
        self.plan.mode()
    }

    /// Ends the open batch here. Cheap and lock-free when the merge is off.
    pub(crate) fn break_(&mut self) {
        if self.plan.mode().on() {
            let had = self.plan.close();
            #[cfg(windows)]
            {
                self.batch = None;
            }
            if had {
                // The closed batch's size and the counters so far reach the
                // frame lines even when no draw follows to publish them.
                self.publish();
            }
        }
    }

    pub(crate) fn step(&mut self, key: &Key, list: u64, cull: bool) -> Step {
        self.plan.step(key, list, cull)
    }

    pub(crate) fn opened(&mut self, key: Key, list: u64) {
        self.plan.opened(key, list);
    }

    pub(crate) fn note_reject(&mut self, why: Why) {
        self.plan.note_reject(why);
    }

    /// Time of one draw's key construction, from [`State::merge_key`].
    pub(crate) fn key_taken(&mut self, elapsed: std::time::Duration) {
        self.plan.key_ns(elapsed.as_nanos() as u64);
    }

    /// Records a new CPU-built batch: a scratch block holding the count and
    /// the first record, and one `ExecuteIndirect` of up to [`CAP`] records.
    pub(crate) fn open_cpu(
        &mut self,
        list: &crate::host::HostList,
        args: DrawArgs,
        writes_uav: bool,
    ) -> bool {
        #[cfg(windows)]
        {
            if let Some(batch) = open_cpu(list, args, writes_uav) {
                self.plan.upload_ns(batch.upload_ns);
                self.plan.record_ns(batch.record_ns);
                self.batch = Some(batch);
                true
            } else {
                self.plan.note_reject(Why::Memory);
                false
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (self, list, args, writes_uav);
            false
        }
    }

    /// Appends one record to the open batch. False if there is none, or it is
    /// full (the caller records the draw as before then). A written record is
    /// one D3D12 draw call saved, so both counters move only on true.
    pub(crate) fn append(&mut self, args: DrawArgs) -> bool {
        let started = std::time::Instant::now();
        #[cfg(windows)]
        let ok = self.batch.as_ref().is_some_and(|batch| batch.append(args));
        #[cfg(not(windows))]
        let ok = {
            let _ = args;
            false
        };
        if ok {
            self.plan.appended();
            self.plan.upload_ns(started.elapsed().as_nanos() as u64);
        }
        ok
    }

    /// Publishes the plan's counters to the frame line's atomics.
    pub(crate) fn publish(&mut self) {
        let counts = self.plan.take_counts();
        if !counts.is_empty() {
            publish(counts);
        }
    }
}

/// The counters since the last frame line, atomics the presenting thread
/// takes without touching any list.
static MERGED: AtomicU64 = AtomicU64::new(0);
static SAVED: AtomicU64 = AtomicU64::new(0);
static CULLED: AtomicU64 = AtomicU64::new(0);
static BATCHES: AtomicU64 = AtomicU64::new(0);
static SPLITS: AtomicU64 = AtomicU64::new(0);
static INDEXED: AtomicU64 = AtomicU64::new(0);
static PIPELINE: AtomicU64 = AtomicU64::new(0);
static TOPOLOGY: AtomicU64 = AtomicU64::new(0);
static MEMORY: AtomicU64 = AtomicU64::new(0);
static SIZE_ONE: AtomicU64 = AtomicU64::new(0);
static SIZE_TWO: AtomicU64 = AtomicU64::new(0);
static SIZE_THREE_FOUR: AtomicU64 = AtomicU64::new(0);
static SIZE_FIVE_EIGHT: AtomicU64 = AtomicU64::new(0);
static SIZE_NINE_SIXTEEN: AtomicU64 = AtomicU64::new(0);
static SIZE_SEVENTEEN_THIRTYTWO: AtomicU64 = AtomicU64::new(0);
static SIZE_THIRTYTHREE_SIXTYFOUR: AtomicU64 = AtomicU64::new(0);
static KEY_NS: AtomicU64 = AtomicU64::new(0);
static UPLOAD_NS: AtomicU64 = AtomicU64::new(0);
static RECORD_NS: AtomicU64 = AtomicU64::new(0);

fn publish(counts: Counts) {
    MERGED.fetch_add(counts.merged, Ordering::Relaxed);
    SAVED.fetch_add(counts.saved, Ordering::Relaxed);
    CULLED.fetch_add(counts.culled, Ordering::Relaxed);
    BATCHES.fetch_add(counts.batches, Ordering::Relaxed);
    SPLITS.fetch_add(counts.splits, Ordering::Relaxed);
    INDEXED.fetch_add(counts.indexed, Ordering::Relaxed);
    PIPELINE.fetch_add(counts.pipeline, Ordering::Relaxed);
    TOPOLOGY.fetch_add(counts.topology, Ordering::Relaxed);
    MEMORY.fetch_add(counts.memory, Ordering::Relaxed);
    SIZE_ONE.fetch_add(counts.sizes.one, Ordering::Relaxed);
    SIZE_TWO.fetch_add(counts.sizes.two, Ordering::Relaxed);
    SIZE_THREE_FOUR.fetch_add(counts.sizes.three_four, Ordering::Relaxed);
    SIZE_FIVE_EIGHT.fetch_add(counts.sizes.five_eight, Ordering::Relaxed);
    SIZE_NINE_SIXTEEN.fetch_add(counts.sizes.nine_sixteen, Ordering::Relaxed);
    SIZE_SEVENTEEN_THIRTYTWO.fetch_add(counts.sizes.seventeen_thirtytwo, Ordering::Relaxed);
    SIZE_THIRTYTHREE_SIXTYFOUR.fetch_add(counts.sizes.thirtythree_sixtyfour, Ordering::Relaxed);
    KEY_NS.fetch_add(counts.key_ns, Ordering::Relaxed);
    UPLOAD_NS.fetch_add(counts.upload_ns, Ordering::Relaxed);
    RECORD_NS.fetch_add(counts.record_ns, Ordering::Relaxed);
}

/// The counters taken for the frame line, and whether the merge is on.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Taken {
    pub on: bool,
    pub counts: Counts,
}

/// Takes the counters for the frame line (they are per frame, as `draws` is).
pub(crate) fn take() -> Taken {
    let counts = Counts {
        merged: MERGED.swap(0, Ordering::Relaxed),
        saved: SAVED.swap(0, Ordering::Relaxed),
        culled: CULLED.swap(0, Ordering::Relaxed),
        batches: BATCHES.swap(0, Ordering::Relaxed),
        splits: SPLITS.swap(0, Ordering::Relaxed),
        indexed: INDEXED.swap(0, Ordering::Relaxed),
        pipeline: PIPELINE.swap(0, Ordering::Relaxed),
        topology: TOPOLOGY.swap(0, Ordering::Relaxed),
        memory: MEMORY.swap(0, Ordering::Relaxed),
        sizes: Sizes {
            one: SIZE_ONE.swap(0, Ordering::Relaxed),
            two: SIZE_TWO.swap(0, Ordering::Relaxed),
            three_four: SIZE_THREE_FOUR.swap(0, Ordering::Relaxed),
            five_eight: SIZE_FIVE_EIGHT.swap(0, Ordering::Relaxed),
            nine_sixteen: SIZE_NINE_SIXTEEN.swap(0, Ordering::Relaxed),
            seventeen_thirtytwo: SIZE_SEVENTEEN_THIRTYTWO.swap(0, Ordering::Relaxed),
            thirtythree_sixtyfour: SIZE_THIRTYTHREE_SIXTYFOUR.swap(0, Ordering::Relaxed),
        },
        key_ns: KEY_NS.swap(0, Ordering::Relaxed),
        upload_ns: UPLOAD_NS.swap(0, Ordering::Relaxed),
        record_ns: RECORD_NS.swap(0, Ordering::Relaxed),
    };
    Taken {
        on: wanted(),
        counts,
    }
}

impl Taken {
    /// The per-frame note of the frame line (`None`: the merge is off and did
    /// nothing).
    pub(crate) fn note(&self, frames: f64) -> Option<String> {
        if !self.on && self.counts.is_empty() {
            return None;
        }
        let per = |n: u64| n as f64 / frames;
        Some(format!(
            "merge: merged_draws={:.0} calls_saved={:.0} culled_draws={:.0} indirect_batches={:.0} run_splits={:.0}",
            per(self.counts.merged),
            per(self.counts.saved),
            per(self.counts.culled),
            per(self.counts.batches),
            per(self.counts.splits),
        ))
    }

    /// The draws that stayed direct, split by class, when the merge is on and
    /// something did (the 5 s line; [`Self::note`] carries the per-frame
    /// counts).
    pub(crate) fn rejects(&self, frames: f64) -> Option<String> {
        if !self.on || self.counts.direct() == 0 {
            return None;
        }
        let per = |n: u64| n as f64 / frames;
        Some(format!(
            "draw merge direct draws a frame: indexed {:.0}, pipeline outside the class {:.0}, \
             rectangle topology {:.0}, no scratch or signature {:.0} (of {:.0} merged records) \
             (VICTORY_DRAW_MERGE)",
            per(self.counts.indexed),
            per(self.counts.pipeline),
            per(self.counts.topology),
            per(self.counts.memory),
            per(self.counts.merged),
        ))
    }

    /// The batch-size histogram of closed batches, and the share of merged
    /// records that really saved a call (the 5 s line). A frame whose batches
    /// are mostly one record saves almost nothing even with `merged > 0`.
    pub(crate) fn sizes(&self, frames: f64) -> Option<String> {
        if !self.on || self.counts.sizes.batches() == 0 {
            return None;
        }
        let per = |n: u64| n as f64 / frames;
        let saved = if self.counts.merged == 0 {
            0.0
        } else {
            100.0 * self.counts.saved as f64 / self.counts.merged as f64
        };
        Some(format!(
            "draw merge batches a frame: {:.0} ({:.0} of one record), sizes 1:{:.0} 2:{:.0} 3-4:{:.0} \
             5-8:{:.0} 9-16:{:.0} 17-32:{:.0} 33-64:{:.0}; {:.1}% of merged records saved \
             (VICTORY_DRAW_MERGE)",
            per(self.counts.sizes.batches()),
            per(self.counts.sizes.one),
            per(self.counts.sizes.one),
            per(self.counts.sizes.two),
            per(self.counts.sizes.three_four),
            per(self.counts.sizes.five_eight),
            per(self.counts.sizes.nine_sixteen),
            per(self.counts.sizes.seventeen_thirtytwo),
            per(self.counts.sizes.thirtythree_sixtyfour),
            saved,
        ))
    }

    /// Key construction, upload and recording time (the 5 s line), the three
    /// costs the switch adds on top of the old path.
    pub(crate) fn timings(&self, frames: f64) -> Option<String> {
        if !self.on
            || (self.counts.key_ns == 0 && self.counts.upload_ns == 0 && self.counts.record_ns == 0)
        {
            return None;
        }
        let us = |n: u64| n as f64 / frames / 1000.0;
        Some(format!(
            "draw merge time a frame: key {:.1} us, upload {:.1} us, record {:.1} us over {:.0} merged \
             records and {:.0} batches (VICTORY_DRAW_MERGE)",
            us(self.counts.key_ns),
            us(self.counts.upload_ns),
            us(self.counts.record_ns),
            self.counts.merged as f64 / frames,
            self.counts.batches as f64 / frames,
        ))
    }
}

/// What [`Merger`] did with a draw, for the caller's recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drawn {
    /// Recorded as (or culled by) a batch: no `DrawInstanced` of its own.
    Merged,
    /// Not merged: record it as before.
    Direct,
}

/// One CPU-built batch: the mapped argument records and their count.
#[cfg(windows)]
pub(crate) struct CpuBatch {
    /// The first argument record's host address (the count is 16 bytes
    /// before it, in the same scratch block).
    args: usize,
    count: usize,
    /// Nanoseconds making the block ready (signature lookup and the first
    /// record's write).
    upload_ns: u64,
    /// Nanoseconds in the batch's `ExecuteIndirect` call.
    record_ns: u64,
}

#[cfg(windows)]
impl CpuBatch {
    /// Appends one record, if the batch has room.
    pub(crate) fn append(&self, args: DrawArgs) -> bool {
        // SAFETY: the list's own mapped scratch memory, alive until it is
        // reset and read by the GPU only after this recording closes.
        let n = unsafe { (self.count as *const u32).read_volatile() };
        if n >= CAP {
            return false;
        }
        // SAFETY: `n < CAP` records fit the block.
        unsafe {
            write_args(
                (self.args as *mut u8).add(n as usize * RECORD_BYTES as usize),
                args,
            );
            (self.count as *mut u32).write_volatile(n + 1);
        }
        true
    }
}

/// Writes a draw's four argument words to `dst` (4-byte aligned).
#[cfg(windows)]
unsafe fn write_args(dst: *mut u8, args: DrawArgs) {
    for (i, word) in args.words().into_iter().enumerate() {
        // SAFETY: the caller's `dst` has room for the four words.
        unsafe { dst.add(i * 4).cast::<u32>().write_volatile(word) };
    }
}

/// Records a new CPU-built batch for `args` at a fresh scratch block of
/// `list`: the count, the first record and one `ExecuteIndirect` of up to
/// [`CAP`] records, arguments and count in the same block. `None` if the
/// scratch memory or the host command signature is unavailable.
#[cfg(windows)]
pub(crate) fn open_cpu(
    list: &crate::host::HostList,
    args: DrawArgs,
    writes_uav: bool,
) -> Option<CpuBatch> {
    let started = std::time::Instant::now();
    let signature = crate::draw::host_signature(0, RECORD_BYTES as u32)?;
    let (buffer, _gpu, at, data) = list.scratch_held_at(CPU_BLOCK)?;
    let count = data.cast::<u32>();
    // SAFETY: the list's own mapped scratch memory: the count, then the
    // records. Nothing reads it before the list runs, and it lives until the
    // list is reset.
    unsafe {
        count.write_volatile(1);
        write_args(data.add(16), args);
    }
    let upload_ns = started.elapsed().as_nanos() as u64;
    let started = std::time::Instant::now();
    // SAFETY: an open list with everything set; the scratch block is live
    // and the signature is cached. Arguments at +16 and the count at 0,
    // both 4-byte aligned, both in the same live buffer.
    unsafe {
        list.list
            .list_for_indirect(false, writes_uav)
            .ExecuteIndirect(signature, CAP, &buffer, at + 16, Some(&buffer), at);
    }
    Some(CpuBatch {
        args: data as usize + 16,
        count: count as usize,
        upload_ns,
        record_ns: started.elapsed().as_nanos() as u64,
    })
}

// ---------------------------------------------------------------------------
// The GPU argument generator (scaffold for the next slice): an HLSL compute
// pass that reads the compact records and writes the indirect arguments and
// their count, culling the records whose visible flag is zero while keeping
// the order of the rest. It is compiled through the same FXC path the other
// hand-written passes use (`D3DCompile`, a 5.1 compute shader with its root
// signature inside) and run on WARP by the tests; it is not yet named by the
// live recording path (`open_cpu` above is), for the reason in the module
// docs.

/// The compute pass over [`GPU_BLOCK`] of records into [`GPU_CARD_BYTES`] of
/// card memory.
#[cfg(all(windows, test))]
pub(crate) const SOURCE: &str = r#"
#define RS "SRV(t0), UAV(u0), UAV(u1)"
#define CAP 64u
ByteAddressBuffer records : register(t0);
RWByteAddressBuffer args : register(u0);
RWByteAddressBuffer count : register(u1);
groupshared uint alive[CAP];
[RootSignature(RS)]
[numthreads(CAP, 1, 1)]
void main(uint gi : SV_GroupIndex) {
    // The records appended so far, read at execution time: the CPU goes on
    // filling the block while the title list is recorded.
    uint n = records.Load(0);
    uint at = 16u + gi * 20u;
    uint4 words = uint4(0, 0, 0, 0);
    uint visible = 0;
    if (gi < n) {
        words = records.Load4(at);
        visible = records.Load(at + 16u);
    }
    alive[gi] = visible != 0u ? 1u : 0u;
    GroupMemoryBarrierWithGroupSync();
    // Inclusive prefix sum of the visible flags, in lane order: the compacted
    // draw keeps its place among the others.
    [unroll]
    for (uint d = 1u; d < CAP; d <<= 1u) {
        uint add = gi >= d ? alive[gi - d] : 0u;
        GroupMemoryBarrierWithGroupSync();
        alive[gi] += add;
        GroupMemoryBarrierWithGroupSync();
    }
    if (gi < n && visible != 0u) {
        args.Store4((alive[gi] - 1u) * 16u, words);
    }
    if (gi == 0u) {
        uint kept = alive[CAP - 1u];
        count.Store(0u, kept);
        count.Store(4u, n - min(n, kept));
    }
}
"#;

/// What [`SOURCE`] must write for `records`: the visible draws' arguments in
/// order, and how many were culled.
#[cfg(all(windows, test))]
pub(crate) fn reference(records: &[(DrawArgs, bool)]) -> (Vec<DrawArgs>, u32) {
    let kept: Vec<DrawArgs> = records
        .iter()
        .filter(|(_, visible)| *visible)
        .map(|(args, _)| *args)
        .collect();
    let culled = records.len() - kept.len();
    (kept, culled as u32)
}

/// The compiled GPU argument pass.
#[cfg(all(windows, test))]
pub(crate) struct Pass {
    pub(crate) root: windows::Win32::Graphics::Direct3D12::ID3D12RootSignature,
    pub(crate) pso: windows::Win32::Graphics::Direct3D12::ID3D12PipelineState,
}

/// The GPU argument pass compiled for `device`.
#[cfg(all(windows, test))]
pub(crate) fn make_for(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
) -> windows::core::Result<Pass> {
    use windows::Win32::Graphics::Direct3D12::*;
    let code = compile(SOURCE)?;
    // SAFETY: the blob's own bytes; the root signature is inside the shader.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(Pass { root, pso })
    }
}

/// Compiles an HLSL source with the system's compiler (FXC) to a 5.1 compute
/// shader. Also the pass's compile test, which needs no device.
#[cfg(all(windows, test))]
pub(crate) fn compile(
    source: &str,
) -> windows::core::Result<windows::Win32::Graphics::Direct3D::ID3DBlob> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::core::s;
    let mut code: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    let mut errors: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out blobs are
    // ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("merge"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("draw merge: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    code.ok_or_else(windows::core::Error::empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_key(n: u64) -> HostKey {
        HostKey {
            list: n,
            pso: 0x1000 + n,
            root_signature: 0x2000 + n,
            heaps: [0x3000 + n, 0x4000 + n],
            heaps_set: true,
            topology: 4,
            vertex: Some([1, 2, 3, 4]),
            index: None,
            targets_ready: Some([7, 0x10]),
            epoch: 9,
            buffer_epoch: 9,
            copies: 5,
            moment: 11,
            part: 0,
            fresh_tables: 0,
            dynamic: 0,
            entries: [5, 100, 11],
            root_views: 0,
            tables: [0; 4],
            flags: 0,
        }
    }

    fn key(n: u64) -> Key {
        let mut title = [0u64; 8];
        title[0] = n;
        Key {
            title,
            host: host_key(n),
        }
    }

    fn args(n: u32) -> DrawArgs {
        DrawArgs::new(3 * n, 1 + n, n * 10, n)
    }

    /// The tiles of a plan for a sequence: `(batch, index in it)` per draw, as
    /// the recording sees them, and the batches recorded. The write of an
    /// appended record is reported back to the plan as the live path does
    /// (`Plan::appended`), so the saved calls are counted where they happen.
    fn record(
        plan: &mut Plan,
        key: &Key,
        list: u64,
        draws: &[DrawArgs],
    ) -> (Vec<Vec<[u32; 4]>>, Vec<Step>) {
        let mut batches: Vec<Vec<[u32; 4]>> = Vec::new();
        let mut steps = Vec::new();
        for &draw in draws {
            let step = plan.step(key, list, false);
            match step {
                Step::Open => {
                    batches.push(vec![draw.words()]);
                    plan.opened(key.clone(), list);
                }
                Step::Append { at } => {
                    let batch = batches.last_mut().expect("a batch for an append");
                    assert_eq!(at as usize, batch.len(), "records are appended in order");
                    batch.push(draw.words());
                    plan.appended();
                }
                other => panic!("unexpected step {other:?}"),
            }
            steps.push(step);
        }
        (batches, steps)
    }

    #[test]
    fn the_switch_is_off_by_default_and_on_otherwise() {
        assert_eq!(Mode::from_on(false), Mode::Off);
        assert_eq!(Mode::from_on(true), Mode::Cpu);
        assert!(!Mode::Off.on());
        assert!(Mode::Cpu.on());
    }

    #[test]
    fn off_never_merges_and_never_culls() {
        let mut plan = Plan::new(Mode::Off);
        for i in 0..10 {
            assert_eq!(plan.step(&key(1), 1, i % 2 == 0), Step::Off);
        }
        assert_eq!(plan.counts(), Counts::default());
    }

    #[test]
    fn compatible_draws_join_one_batch() {
        let mut plan = Plan::new(Mode::Cpu);
        let draws: Vec<DrawArgs> = (0..5).map(args).collect();
        let (batches, steps) = record(&mut plan, &key(1), 1, &draws);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 5);
        assert_eq!(steps[0], Step::Open);
        for (i, step) in steps.iter().enumerate().skip(1) {
            assert_eq!(*step, Step::Append { at: i as u32 });
        }
        assert_eq!(
            plan.counts(),
            Counts {
                merged: 5,
                saved: 4,
                batches: 1,
                ..Counts::default()
            }
        );
        // The batch is still open: only closing counts its size.
        assert_eq!(plan.counts().sizes, Sizes::default());
        assert!(plan.close());
        assert_eq!(plan.counts().sizes.five_eight, 1, "one batch of 5");
    }

    /// The audit's counting: a batch of N really saves N-1 D3D12 draw calls;
    /// a singleton saves none, it only costs one `ExecuteIndirect` (with one
    /// record). `Plan::opened` counting that one record as merged is why
    /// `merged_draws=1, indirect_batches=1` must not be read as a saving.
    #[test]
    fn a_batch_of_n_reports_n_minus_one_calls_saved() {
        for n in 1..=CAP {
            let mut plan = Plan::new(Mode::Cpu);
            let draws: Vec<DrawArgs> = (0..n).map(args).collect();
            let (batches, _) = record(&mut plan, &key(1), 1, &draws);
            assert_eq!(batches.len(), 1, "one batch of {n}");
            assert_eq!(batches[0].len(), n as usize);
            assert_eq!(
                plan.counts().saved,
                u64::from(n) - 1,
                "a batch of {n} saves {} calls",
                n - 1
            );
            assert_eq!(plan.counts().merged, u64::from(n));
            assert_eq!(plan.counts().batches, 1);
        }
        // A singleton: one merged record, one batch, zero saved.
        let mut plan = Plan::new(Mode::Cpu);
        record(&mut plan, &key(1), 1, &[args(1)]);
        let counts = plan.counts();
        assert_eq!((counts.merged, counts.batches, counts.saved), (1, 1, 0));
        assert_eq!(counts.sizes, Sizes::default(), "not closed yet");
        assert!(plan.close());
        assert_eq!(plan.counts().sizes.one, 1, "a one-record batch");
    }

    /// The histogram buckets closed batches by size, including the
    /// one-record batches that save nothing.
    #[test]
    fn closed_batches_are_counted_in_size_buckets() {
        let mut plan = Plan::new(Mode::Cpu);
        let key = key(1);
        for n in [1u32, 2, 3, 5, CAP] {
            let draws: Vec<DrawArgs> = (0..n).map(args).collect();
            record(&mut plan, &key, 1, &draws);
            assert!(plan.close(), "the batch of {n} was open");
        }
        let sizes = plan.counts().sizes;
        assert_eq!(
            (sizes.one, sizes.two, sizes.three_four, sizes.five_eight, sizes.thirtythree_sixtyfour),
            (1, 1, 1, 1, 1)
        );
        assert_eq!(sizes.batches(), 5);
        assert!(!plan.close(), "nothing open: not counted again");
        assert_eq!(plan.counts().sizes.batches(), 5);
    }

    /// A batch ended by a full run (or a state change) joins the histogram at
    /// the split, and the next batch of one at its close: the frame with
    /// `indirect_batches` but tiny batches shows here.
    #[test]
    fn a_split_records_the_full_batch_size() {
        let mut plan = Plan::new(Mode::Cpu);
        let key = key(1);
        let draws: Vec<DrawArgs> = (0..=CAP).map(args).collect();
        record(&mut plan, &key, 1, &draws);
        assert_eq!(plan.counts().batches, 2);
        assert_eq!(plan.counts().splits, 1);
        assert_eq!(plan.counts().sizes.thirtythree_sixtyfour, 1);
        assert!(plan.close());
        assert_eq!(plan.counts().sizes.one, 1);
        assert_eq!(plan.counts().sizes.batches(), 2);
        assert_eq!(plan.counts().saved, u64::from(CAP) - 1, "the one-record batch saves nothing");
    }

    #[test]
    fn merged_arguments_are_the_old_path_arguments_in_order() {
        // The reference of "merged output matches the old path": the record
        // the plan gives every draw is the four words `DrawInstanced` got,
        // and batches keep the draws' order.
        let mut plan = Plan::new(Mode::Cpu);
        let draws: Vec<DrawArgs> = (0..130).map(|i| args(i % 17)).collect();
        let (batches, _) = record(&mut plan, &key(1), 1, &draws);
        assert_eq!(batches.len(), 3, "CAP records a batch");
        let flat: Vec<[u32; 4]> = batches.concat();
        let want: Vec<[u32; 4]> = draws.iter().map(|d| d.words()).collect();
        assert_eq!(flat, want, "every draw's arguments, in the old order");
        // A batch holds at most CAP records.
        assert!(batches.iter().all(|b| b.len() <= CAP as usize));
    }

    #[test]
    fn a_state_change_starts_a_new_batch() {
        let mut plan = Plan::new(Mode::Cpu);
        let (batches, steps) = record(&mut plan, &key(1), 1, &[args(1), args(2), args(3)]);
        assert_eq!(batches.len(), 1);
        // Another pipeline: the batch ends, the next begins.
        let mut other = key(1);
        other.host.pso = 0xfeed;
        let step = plan.step(&other, 1, false);
        assert_eq!(step, Step::Open);
        assert_eq!(plan.counts().splits, 1);
        assert_eq!(steps.len(), 3);
    }

    #[test]
    fn a_new_host_list_starts_a_new_batch() {
        let mut plan = Plan::new(Mode::Cpu);
        record(&mut plan, &key(1), 1, &[args(1), args(2)]);
        assert_eq!(
            plan.step(&key(1), 2, false),
            Step::Open,
            "another host list"
        );
        assert_eq!(plan.counts().splits, 1);
    }

    #[test]
    fn every_host_binding_part_is_in_the_key() {
        // Change each host stamp one at a time: the next draw cannot join.
        let base = key(1);
        let mut variants: Vec<HostKey> = Vec::new();
        let mut v = base.host;
        v.pso += 1;
        variants.push(v);
        let mut v = base.host;
        v.root_signature += 1;
        variants.push(v);
        let mut v = base.host;
        v.heaps[1] += 1;
        variants.push(v);
        let mut v = base.host;
        v.topology += 1;
        variants.push(v);
        let mut v = base.host;
        v.vertex = Some([9, 9, 9, 9]);
        variants.push(v);
        let mut v = base.host;
        v.index = Some([1, 2, 3]);
        variants.push(v);
        let mut v = base.host;
        v.targets_ready = Some([1, 2]);
        variants.push(v);
        let mut v = base.host;
        v.epoch += 1;
        variants.push(v);
        let mut v = base.host;
        v.buffer_epoch += 1;
        variants.push(v);
        let mut v = base.host;
        v.copies += 1;
        variants.push(v);
        let mut v = base.host;
        v.moment += 1;
        variants.push(v);
        let mut v = base.host;
        v.part += 1;
        variants.push(v);
        let mut v = base.host;
        v.fresh_tables += 1;
        variants.push(v);
        let mut v = base.host;
        v.dynamic += 1;
        variants.push(v);
        let mut v = base.host;
        v.entries[0] += 1;
        variants.push(v);
        let mut v = base.host;
        v.entries[2] += 1;
        variants.push(v);
        let mut v = base.host;
        v.root_views += 1;
        variants.push(v);
        let mut v = base.host;
        v.tables[2] += 1;
        variants.push(v);
        let mut v = base.host;
        v.flags |= 1;
        variants.push(v);
        for (i, host) in variants.into_iter().enumerate() {
            let mut plan = Plan::new(Mode::Cpu);
            record(&mut plan, &base, 1, &[args(1)]);
            let changed = Key {
                title: base.title,
                host,
            };
            assert_eq!(plan.step(&changed, 1, false), Step::Open, "host stamp {i}");
        }
        // The title's own digest is part of the key too.
        let mut plan = Plan::new(Mode::Cpu);
        let mut changed = base.clone();
        changed.title[5] ^= 1;
        record(&mut plan, &base, 1, &[args(1)]);
        assert_eq!(plan.step(&changed, 1, false), Step::Open);
    }

    #[test]
    fn idle_draws_are_culled_without_ending_the_batch() {
        let mut plan = Plan::new(Mode::Cpu);
        let key = key(3);
        assert_eq!(plan.step(&key, 1, false), Step::Open);
        plan.opened(key.clone(), 1);
        // A draw with no vertices, then no instances: nothing runs, and the
        // batch still takes a later compatible one.
        assert!(DrawArgs::new(0, 1, 0, 0).idle());
        assert!(DrawArgs::new(3, 0, 0, 0).idle());
        assert_eq!(plan.step(&key, 1, true), Step::Cull);
        assert_eq!(plan.step(&key, 1, true), Step::Cull);
        assert_eq!(plan.step(&key, 1, false), Step::Append { at: 1 });
        // The write of the appended record is what makes it merged.
        plan.appended();
        assert_eq!(plan.counts().merged, 2);
        assert_eq!(plan.counts().saved, 1);
        assert_eq!(plan.counts().culled, 2);
    }

    #[test]
    fn a_culled_draw_does_not_open_a_batch() {
        let mut plan = Plan::new(Mode::Cpu);
        assert_eq!(plan.step(&key(1), 1, true), Step::Cull);
        assert_eq!(
            plan.counts(),
            Counts {
                culled: 1,
                ..Counts::default()
            }
        );
    }

    #[test]
    fn a_full_batch_is_split() {
        let mut plan = Plan::new(Mode::Cpu);
        let key = key(1);
        let draws: Vec<DrawArgs> = (0..(CAP + 1)).map(args).collect();
        let (batches, _) = record(&mut plan, &key, 1, &draws);
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![CAP as usize, 1]
        );
        assert_eq!(plan.counts().batches, 2);
        assert_eq!(plan.counts().splits, 1);
        assert_eq!(plan.counts().merged, u64::from(CAP) + 1);
    }

    #[test]
    fn closing_ends_the_batch() {
        let mut plan = Plan::new(Mode::Cpu);
        let key = key(1);
        record(&mut plan, &key, 1, &[args(1), args(2)]);
        plan.close();
        assert_eq!(plan.step(&key.clone(), 1, false), Step::Open);
        assert_eq!(
            plan.counts().splits,
            0,
            "a close ends the batch, no split is counted"
        );
    }

    #[test]
    fn rejects_are_counted_by_class() {
        let mut plan = Plan::new(Mode::Cpu);
        plan.note_reject(Why::Indexed);
        plan.note_reject(Why::Pipeline);
        plan.note_reject(Why::Topology);
        plan.note_reject(Why::Memory);
        let counts = plan.take_counts();
        assert_eq!(
            (counts.indexed, counts.pipeline, counts.topology, counts.memory),
            (1, 1, 1, 1),
            "each class has its own count, indexed draws included"
        );
        assert_eq!(counts.direct(), 4);
        assert_eq!(plan.take_counts(), Counts::default(), "taken once");
    }

    #[test]
    fn timing_counters_accumulate() {
        let mut plan = Plan::new(Mode::Cpu);
        plan.key_ns(1_000);
        plan.key_ns(500);
        plan.upload_ns(30);
        plan.record_ns(40);
        let counts = plan.counts();
        assert_eq!(
            (counts.key_ns, counts.upload_ns, counts.record_ns),
            (1_500, 30, 40)
        );
        assert!(!counts.is_empty(), "time alone is evidence to publish");
    }

    #[test]
    fn the_frame_lines_say_the_per_frame_numbers_and_the_classes() {
        let taken = Taken {
            on: true,
            counts: Counts {
                merged: 18,
                saved: 12,
                culled: 2,
                batches: 6,
                splits: 4,
                indexed: 9,
                pipeline: 3,
                topology: 2,
                memory: 1,
                sizes: Sizes {
                    one: 3,
                    two: 2,
                    three_four: 1,
                    ..Sizes::default()
                },
                key_ns: 2_000,
                upload_ns: 300,
                record_ns: 400,
            },
        };
        assert_eq!(
            taken.note(2.0).unwrap(),
            "merge: merged_draws=9 calls_saved=6 culled_draws=1 indirect_batches=3 run_splits=2"
        );
        let rejects = taken.rejects(1.0).unwrap();
        assert!(rejects.contains("indexed 9"), "{rejects}");
        assert!(rejects.contains("pipeline outside the class 3"), "{rejects}");
        assert!(rejects.contains("rectangle topology 2"), "{rejects}");
        assert!(rejects.contains("no scratch or signature 1"), "{rejects}");
        let sizes = taken.sizes(1.0).unwrap();
        assert!(sizes.contains("batches a frame: 6"), "{sizes}");
        assert!(sizes.contains("(3 of one record)"), "{sizes}");
        assert!(sizes.contains("sizes 1:3 2:2 3-4:1 5-8:0"), "{sizes}");
        assert!(sizes.contains("66.7% of merged records saved"), "{sizes}");
        let timings = taken.timings(1.0).unwrap();
        assert!(timings.contains("key 2.0 us, upload 0.3 us, record 0.4 us"), "{timings}");
        assert!(timings.contains("18 merged records and 6 batches"), "{timings}");
        // Off and nothing done: no line.
        for line in [
            Taken {
                on: false,
                counts: Counts::default(),
            }
            .note(1.0),
            Taken {
                on: false,
                counts: Counts::default(),
            }
            .rejects(1.0),
            Taken {
                on: false,
                counts: Counts::default(),
            }
            .sizes(1.0),
            Taken {
                on: false,
                counts: Counts::default(),
            }
            .timings(1.0),
        ] {
            assert!(line.is_none());
        }
        // On but a frame with only merged records and no closed batch yet:
        // the note and the class line stay, the histogram does not.
        let quiet = Taken {
            on: true,
            counts: Counts {
                merged: 2,
                saved: 1,
                batches: 1,
                ..Counts::default()
            },
        };
        assert!(quiet.note(1.0).is_some());
        assert!(quiet.rejects(1.0).is_none(), "nothing stayed direct");
        assert!(quiet.sizes(1.0).is_none(), "no batch has closed yet");
        assert!(quiet.timings(1.0).is_none());
    }

    #[test]
    fn the_gpu_argument_pass_compiles() {
        // FXC only: no device is needed for this one.
        compile(SOURCE).expect("the draw merge compute pass must compile (cs_5_1)");
    }

    #[test]
    fn the_gpu_reference_keeps_the_visible_draws_in_order() {
        let records = [
            (DrawArgs::new(3, 1, 0, 0), true),
            (DrawArgs::new(6, 1, 3, 0), false),
            (DrawArgs::new(9, 2, 6, 1), true),
        ];
        let (kept, culled) = reference(&records);
        assert_eq!(
            kept,
            vec![DrawArgs::new(3, 1, 0, 0), DrawArgs::new(9, 2, 6, 1)]
        );
        assert_eq!(culled, 1);
    }

    #[cfg(windows)]
    fn run_gpu_pass(
        warp: &mut crate::indirect::tests::WarpHarness,
        pass: &Pass,
        records: &[(DrawArgs, bool)],
    ) -> (Vec<[u32; 4]>, u32) {
        use windows::Win32::Graphics::Direct3D12::*;
        let (_block, ptr, gpu) = warp.shared_buffer(GPU_BLOCK);
        // SAFETY: the mapping holds GPU_BLOCK bytes.
        unsafe {
            std::ptr::write_bytes(ptr, 0, GPU_BLOCK as usize);
            ptr.cast::<u32>().write_volatile(records.len() as u32);
            for (i, (draw, visible)) in records.iter().enumerate() {
                let at = ptr.add(16 + i * GPU_RECORD_BYTES as usize);
                for (w, word) in draw.words().into_iter().enumerate() {
                    at.add(w * 4).cast::<u32>().write_volatile(word);
                }
                at.add(16).cast::<u32>().write_volatile(u32::from(*visible));
            }
        }
        let card = warp.default_uav(GPU_CARD_BYTES);
        // SAFETY: a live buffer.
        let card_gpu = unsafe { card.GetGPUVirtualAddress() };
        let (readback, read_ptr, _) = warp.shared_buffer(GPU_CARD_BYTES);
        // SAFETY: an open list; the pass's own root signature and pipeline;
        // live buffers. The card buffer comes from `default_uav` in COMMON
        // and promotes implicitly to UAV.
        unsafe {
            warp.list.SetComputeRootSignature(&pass.root);
            warp.list.SetPipelineState(&pass.pso);
            warp.list.SetComputeRootShaderResourceView(0, gpu);
            warp.list.SetComputeRootUnorderedAccessView(1, card_gpu);
            warp.list
                .SetComputeRootUnorderedAccessView(2, card_gpu + GPU_COUNT_AT);
            warp.list.Dispatch(1, 1, 1);
            warp.list.ResourceBarrier(&[crate::host::transition(
                &card,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            warp.list
                .CopyBufferRegion(&readback, 0, &card, 0, GPU_CARD_BYTES);
        }
        warp.submit_and_wait();
        // SAFETY: the work is done; the mapping holds GPU_CARD_BYTES.
        unsafe {
            let kept = (read_ptr as *const u32)
                .add(GPU_COUNT_AT as usize / 4)
                .read_volatile();
            let culled = (read_ptr as *const u32)
                .add(GPU_COUNT_AT as usize / 4 + 1)
                .read_volatile();
            assert!(kept <= CAP, "the pass keeps at most CAP records");
            let words = std::slice::from_raw_parts(read_ptr.cast::<u32>(), kept as usize * WORDS);
            let mut out = Vec::with_capacity(kept as usize);
            for w in words.chunks_exact(WORDS) {
                out.push([w[0], w[1], w[2], w[3]]);
            }
            (out, culled)
        }
    }

    #[cfg(windows)]
    #[test]
    fn warp_the_gpu_argument_pass_compacts_and_counts() {
        let Some(mut warp) = crate::indirect::tests::WarpHarness::new() else {
            return;
        };
        let pass = make_for(&warp.device).expect("the draw merge pass must compile on WARP");
        let cases: [&[(DrawArgs, bool)]; 4] = [
            &[],
            &[(args(1), true)],
            &[
                (args(1), true),
                (args(2), false),
                (args(3), true),
                (args(4), true),
            ],
            // Every other record culled, in order.
            &[
                (args(1), false),
                (args(2), true),
                (args(3), false),
                (args(4), true),
                (args(5), false),
            ],
        ];
        for records in cases {
            let (want, want_culled) = reference(records);
            let (found, culled) = run_gpu_pass(&mut warp, &pass, records);
            assert_eq!(
                found,
                want.iter().map(|d| d.words()).collect::<Vec<_>>(),
                "{records:?}"
            );
            assert_eq!(culled, want_culled, "{records:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn warp_execute_indirect_takes_arguments_and_count_from_one_upload_buffer() {
        // The CPU-built batch puts the count and the argument records in one
        // mapped block and passes the same buffer to `ExecuteIndirect` for
        // both. The dispatch signature here is the draw one's shape (a
        // stride-12 record), so the test stays a compute dispatch: the worker
        // adds one to `hits` per dispatched group.
        let Some(mut warp) = crate::indirect::tests::WarpHarness::new() else {
            return;
        };
        const STRIDE: u32 = 12;
        let (_hits, hits_ptr, hits_gpu) = warp.shared_buffer(256);
        let signature = warp.signature(2, STRIDE);
        // SAFETY: mapped buffers; nothing runs yet.
        unsafe { std::ptr::write_bytes(hits_ptr, 0, 256) };
        for (_round, count) in [(3u32, 4u32), (0, 4)] {
            // Count at 0, four dispatch records at 16: the first `count` run.
            let (block, ptr, _) = warp.shared_buffer(16 + 4 * u64::from(STRIDE));
            // SAFETY: the mapping holds the block.
            unsafe {
                std::ptr::write_bytes(ptr, 0, 16 + 4 * STRIDE as usize);
                ptr.cast::<u32>().write_volatile(count);
                for i in 0..4usize {
                    for (w, word) in [1u32, 1, 1].into_iter().enumerate() {
                        ptr.add(16 + i * STRIDE as usize + w * 4)
                            .cast::<u32>()
                            .write_volatile(word);
                    }
                }
                warp.list.SetComputeRootSignature(&warp.worker.root);
                warp.list.SetPipelineState(&warp.worker.pso);
                warp.list.SetComputeRootUnorderedAccessView(0, hits_gpu);
                // Arguments at +16, the count at 0, the same live buffer.
                warp.list
                    .ExecuteIndirect(&signature, 4, &block, 16, Some(&block), 0);
            }
            warp.submit_and_wait();
            // SAFETY: the list has run; a mapped buffer.
            let found = unsafe { (hits_ptr as *const u32).read_volatile() };
            assert_eq!(
                found, count,
                "round with count {count}: exactly that many records run"
            );
            // SAFETY: as above.
            unsafe {
                std::ptr::write_bytes(hits_ptr, 0, 256);
            }
        }
    }
}
