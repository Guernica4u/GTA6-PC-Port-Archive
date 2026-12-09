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
    /// The pipeline is outside the class (stores, mesh, rectangles, bake,
    /// probes, ambient, watched, UI composite).
    Pipeline,
    /// The draw would be expanded on the CPU (rectangle topology).
    Topology,
    /// No scratch memory or host command signature: the old path.
    Memory,
}

/// Counters of the plan, per frame for the stats line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Draws folded into a batch and run through `ExecuteIndirect`.
    pub merged: u64,
    /// Draws the plan proved do nothing.
    pub culled: u64,
    /// `ExecuteIndirect` executions recorded.
    pub batches: u64,
    /// Runs ended by a state change, a new host list or a full batch.
    pub splits: u64,
    /// Draws outside the merge class.
    pub not_mergeable: u64,
    /// Draws left direct for want of scratch memory or a signature.
    pub no_memory: u64,
}

impl Counts {
    pub(crate) fn is_empty(self) -> bool {
        self == Counts::default()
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
    pub(crate) const fn new(mode: Mode) -> Self {
        Self {
            mode,
            run: None,
            counts: Counts {
                merged: 0,
                culled: 0,
                batches: 0,
                splits: 0,
                not_mergeable: 0,
                no_memory: 0,
            },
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
            self.counts.merged += 1;
            return Step::Append { at };
        }
        if self.run.is_some() {
            self.counts.splits += 1;
        }
        self.run = None;
        Step::Open
    }

    /// A batch was recorded for the draw that asked to [`Step::Open`], and
    /// its first (visible) record was written: it is open from here.
    pub(crate) fn opened(&mut self, key: Key, list: u64) {
        self.run = Some(Run { key, list, len: 1 });
        self.counts.batches += 1;
        self.counts.merged += 1;
    }

    /// Whatever is open ends here (a state change, a command of the title's, a
    /// list close, an unavailable batch).
    pub(crate) fn close(&mut self) {
        self.run = None;
    }

    pub(crate) fn note_reject(&mut self, why: Why) {
        match why {
            Why::Pipeline | Why::Topology => self.counts.not_mergeable += 1,
            Why::Memory => self.counts.no_memory += 1,
        }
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
            self.plan.close();
            #[cfg(windows)]
            {
                self.batch = None;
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
    /// full (the caller records the draw as before then).
    pub(crate) fn append(&mut self, args: DrawArgs) -> bool {
        #[cfg(windows)]
        if let Some(batch) = &self.batch {
            return batch.append(args);
        }
        let _ = args;
        false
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
static CULLED: AtomicU64 = AtomicU64::new(0);
static BATCHES: AtomicU64 = AtomicU64::new(0);
static SPLITS: AtomicU64 = AtomicU64::new(0);
static NOT_MERGEABLE: AtomicU64 = AtomicU64::new(0);
static NO_MEMORY: AtomicU64 = AtomicU64::new(0);

fn publish(counts: Counts) {
    MERGED.fetch_add(counts.merged, Ordering::Relaxed);
    CULLED.fetch_add(counts.culled, Ordering::Relaxed);
    BATCHES.fetch_add(counts.batches, Ordering::Relaxed);
    SPLITS.fetch_add(counts.splits, Ordering::Relaxed);
    NOT_MERGEABLE.fetch_add(counts.not_mergeable, Ordering::Relaxed);
    NO_MEMORY.fetch_add(counts.no_memory, Ordering::Relaxed);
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
        culled: CULLED.swap(0, Ordering::Relaxed),
        batches: BATCHES.swap(0, Ordering::Relaxed),
        splits: SPLITS.swap(0, Ordering::Relaxed),
        not_mergeable: NOT_MERGEABLE.swap(0, Ordering::Relaxed),
        no_memory: NO_MEMORY.swap(0, Ordering::Relaxed),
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
            "merge: merged_draws={:.0} culled_draws={:.0} indirect_batches={:.0} run_splits={:.0}",
            per(self.counts.merged),
            per(self.counts.culled),
            per(self.counts.batches),
            per(self.counts.splits),
        ))
    }

    /// The rejected reasons, when the merge is on and something was left
    /// direct (the 5 s line; [`Self::note`] carries the per-frame counts).
    pub(crate) fn rejects(&self, frames: f64) -> Option<String> {
        if !self.on || (self.counts.not_mergeable == 0 && self.counts.no_memory == 0) {
            return None;
        }
        let per = |n: u64| n as f64 / frames;
        Some(format!(
            "draw merge: {:.0} draws a frame stayed on the old path: outside the class (indexed, stores, probes, \
             bake, UI, rectangles) {:.0}, no scratch or signature {:.0} (VICTORY_DRAW_MERGE)",
            per(self.counts.not_mergeable + self.counts.no_memory),
            per(self.counts.not_mergeable),
            per(self.counts.no_memory),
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
    let signature = crate::draw::host_signature(0, RECORD_BYTES as u32)?;
    let (buffer, _gpu, at, data) = list.scratch_held_at(CPU_BLOCK)?;
    let count = data.cast::<u32>();
    // SAFETY: the list's own mapped scratch memory: the count, then the
    // records. Nothing reads it before the list runs, and it lives until the
    // list is reset.
    unsafe {
        count.write_volatile(1);
        write_args(data.add(16), args);
        // SAFETY: an open list with everything set; the scratch block is live
        // and the signature is cached. Arguments at +16 and the count at 0,
        // both 4-byte aligned, both in the same live buffer.
        list.list
            .list_for_indirect(false, writes_uav)
            .ExecuteIndirect(signature, CAP, &buffer, at + 16, Some(&buffer), at);
    }
    Some(CpuBatch {
        args: data as usize + 16,
        count: count as usize,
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
    /// the recording sees them, and the batches recorded.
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
                culled: 0,
                batches: 1,
                splits: 0,
                not_mergeable: 0,
                no_memory: 0
            }
        );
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
        assert_eq!(plan.counts().merged, 2);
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
    fn rejects_are_counted_by_reason() {
        let mut plan = Plan::new(Mode::Cpu);
        plan.note_reject(Why::Pipeline);
        plan.note_reject(Why::Topology);
        plan.note_reject(Why::Memory);
        let counts = plan.take_counts();
        assert_eq!(counts.not_mergeable, 2);
        assert_eq!(counts.no_memory, 1);
        assert_eq!(plan.take_counts(), Counts::default(), "taken once");
    }

    #[test]
    fn the_frame_note_says_the_per_frame_numbers() {
        let taken = Taken {
            on: true,
            counts: Counts {
                merged: 18,
                culled: 2,
                batches: 6,
                splits: 4,
                not_mergeable: 9,
                no_memory: 1,
            },
        };
        assert_eq!(
            taken.note(2.0).unwrap(),
            "merge: merged_draws=9 culled_draws=1 indirect_batches=3 run_splits=2"
        );
        let rejects = taken.rejects(1.0).unwrap();
        assert!(rejects.contains("outside the class"));
        assert!(rejects.contains("no scratch or signature 1"));
        // Off and nothing done: no line.
        assert!(
            Taken {
                on: false,
                counts: Counts::default()
            }
            .note(1.0)
            .is_none()
        );
        assert!(
            Taken {
                on: false,
                counts: Counts::default()
            }
            .rejects(1.0)
            .is_none()
        );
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
