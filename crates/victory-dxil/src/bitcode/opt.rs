//! Clean-up of a finished module before it is written: the lowering emits
//! one instruction after another as the console code names them, and
//! nothing stands between it and the driver's compiler. Every pass here is
//! exact: the module computes the same values and has the same effects for
//! every input.
//!
//! - [`DEAD`]: instructions without an effect whose result nothing reads
//!   are left out (the lowering computes every dword of every register a
//!   console instruction writes; a guarded write reads the register's old
//!   value whether anything reads the new one or not).
//! - [`FOLD`]: integer arithmetic on constants is done here, and identities
//!   (`x + 0`, `x & -1`, a select between a value and itself, a cast there
//!   and back, a join of one value) give their operand. Float arithmetic is
//!   left alone: `x + 0.0` and `x * 1.0` are not `x` for every `x`.
//! - [`REUSE`]: an instruction without an effect whose operands are those
//!   of an earlier one that every path to it has run gives that one's
//!   result (a descriptor handle made again in each block, an index clamped
//!   again, a register read as a float again).
//! - [`FACTS`]: in the blocks only one side of a branch leads to, the
//!   branch's condition is that side's constant, and so is what the
//!   condition was made of (both terms of an `and` that held, the opposite
//!   comparison). The lowering branches on a lane's condition and then
//!   guards each instruction behind the branch with the same condition.
//! - [`LOADS`]: within a block, a read of the same place as an earlier read
//!   gives that one's result while no store, atomic, barrier or other call
//!   with an effect stands between them (another thread's unsynchronised
//!   store may fall between any two reads or before both: the title's code
//!   cannot tell which).
//! - [`DOM_LOADS`]: extends this to raw SRV loads across dominated blocks
//!   when every path from the first load is free of writes and barriers.
//!
//! Which passes run is `emit::shader_opt()` (`VICTORY_SHADER_OPT`), part of
//! the translation and so of the shader cache's key.

use std::collections::{HashMap, HashSet};

use super::{
    Attr, Bin, Cast, Const, Func, Inst, MdDef, Module, Op, Rmw, Tag, Term, Ty, TypeDef, V,
    for_each_operand, pred, successors,
};

/// Space and root SRV slots populated by the host runtime (`SLOT_MEMORY_VAS`,
/// `SLOT_MEMORY`, `SLOT_STRIDES` in `victory-shader`): read-only tables never
/// written or aliased by shaders.
const HOST_TABLE_SPACE: u64 = 1;
const HOST_TABLE_SLOTS: [u64; 3] = [252, 254, 255];

/// Dead-code elimination.
pub const DEAD: u32 = 1;
/// Constants folded, identities removed.
pub const FOLD: u32 = 2;
/// One instruction for one value.
pub const REUSE: u32 = 4;
/// What a branch taken says about its condition.
pub const FACTS: u32 = 8;
/// One read for one place within a block, while nothing is stored.
pub const LOADS: u32 = 16;
/// Not a pass over the module: the lowering of a first-lane read in a
/// wave64 program run as two host waves skips the exchange that asks which
/// half has a lane where every lane is in EXEC (`valu.rs`,
/// `v_readfirstlane_b32`).
pub const FIRST: u32 = 32;
/// Not a pass over the module either: the lowering reads the dwords of one
/// console load (`s_buffer_load_dwordx2` to `x16` from an SRV, a
/// `global_load_dwordx2` to `x4`) by one call for every four of them, not
/// by a call each (`lower.rs`, `raw_dwords`). The same bytes are read.
/// From fxceless/victory-fork c36971b2. On an RX 7900 XTX it is worth nothing:
/// the yard's frame replayed turn by turn, dispatches and draws 18.47 -> 18.45
/// ms (12 loops) and 18.23 -> 18.16 (5 loops): the driver joins the loads.
pub const WIDE: u32 = 64;
/// Reuse raw SRV loads across blocks dominated by the original load, while
/// every path preserves its memory. Opt in (`VICTORY_SHADER_OPT=191`) until
/// replay timings are verified.
pub const DOM_LOADS: u32 = 128;
/// Pressure-aware sinking of pure expressions across dominating branches
/// (`emit::shader` enables this on mesh and compute stages).
pub const SINK: u32 = 256;
/// The passes over the module.
pub const MODULE: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | DOM_LOADS | SINK;
/// Every pass.
pub const ALL: u32 = MODULE | FIRST | WIDE;
/// The established passes (`63`). [`WIDE`] (`127`), [`DOM_LOADS`] (`191`),
/// and stage-targeted [`SINK`] (`256`) are orthogonal to this default mask.
pub const DEFAULT: u32 = ALL & !(WIDE | DOM_LOADS | SINK);

/// What the instructions a module writes use, of the features a shader
/// declares by flag (the validator's "flags must match usage").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// A wave or quad operation.
    pub wave_ops: bool,
    /// A rasterizer ordered view.
    pub rovs: bool,
    /// A 64-bit integer, as a result or an operand.
    pub int64: bool,
    /// A typed load of several components from a UAV.
    pub typed_uav_loads: bool,
    /// A handle from the view heap.
    pub heap_views: bool,
    /// A handle from the sampler heap.
    pub heap_samplers: bool,
    /// A 64-bit atomic.
    pub atomic64: bool,
    /// A 16-bit floating-point (`half`) or integer (`i16`) value.
    pub low_precision: bool,
    /// DXR 1.1 inline ray tracing (`RayQuery`, `VICTORY_HW_RT`).
    pub raytracing_tier_1_1: bool,
}

/// What makes two instructions without an effect the same value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    BufferRead(usize, u32, Vec<V>),
    TexRead(usize, u32, Vec<V>),
    RayQueryRead(usize, u32, Vec<V>),
    Bin(u8, u8, V, V),
    Cast(u8, Ty, V),
    Cmp(u8, V, V),
    Select(V, V, V),
    Extract(V, u32),
    Call(u32, Vec<V>),
    Gep(Ty, V, Vec<V>),
    Load(V),
}

/// The blocks reached from the entry, each after the blocks that dominate
/// it, and each block's children in the dominator tree.
struct Tree {
    order: Vec<usize>,
    idom: Vec<usize>,
    children: Vec<Vec<usize>>,
    /// Per block: the reached blocks that branch to it, once per edge.
    preds: Vec<Vec<usize>>,
}

/// The comparison that holds exactly when `p` does not (floats 0-15,
/// integers 32-41).
fn opposite(p: u8) -> u8 {
    match p {
        0..=15 => 15 - p,
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IUGT => pred::IULE,
        pred::IULE => pred::IUGT,
        pred::IUGE => pred::IULT,
        pred::IULT => pred::IUGE,
        pred::SGT => pred::SLE,
        pred::SLE => pred::SGT,
        pred::SGE => pred::SLT,
        _ => pred::SGE,
    }
}

fn swap_int_pred(p: u8) -> u8 {
    match p {
        pred::IUGT => pred::IULT,
        pred::IULT => pred::IUGT,
        pred::IUGE => pred::IULE,
        pred::IULE => pred::IUGE,
        pred::SGT => pred::SLT,
        pred::SLT => pred::SGT,
        pred::SGE => pred::SLE,
        pred::SLE => pred::SGE,
        _ => p,
    }
}

fn next_pow2_m1(u: u64) -> u64 {
    if u == 0 {
        0
    } else {
        u64::MAX >> u.leading_zeros()
    }
}

fn low_zero_mask(bits: u32, tz: u32) -> u64 {
    let tz = tz.min(bits);
    let keep = if tz >= 64 { 0 } else { !((1u64 << tz) - 1) };
    mask(bits) & keep
}

/// Sound unsigned `[min, max]` range and may-be-one bitmask for an integer value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntRange {
    min: u64,
    max: u64,
    may_one: u64,
}

impl IntRange {
    fn new(bits: u32, min: u64, max: u64, may_one: u64) -> Self {
        let m = mask(bits);
        let max = max.min(m);
        let mut may_one = may_one & m & next_pow2_m1(max);
        let max = max.min(may_one);
        may_one &= next_pow2_m1(max);
        let min = min.min(max);
        if min == max {
            may_one = min;
        }
        Self { min, max, may_one }
    }

    fn top(bits: u32) -> Self {
        let m = mask(bits);
        Self { min: 0, max: m, may_one: m }
    }

    fn exact(bits: u32, k: u64) -> Self {
        let k = k & mask(bits);
        Self { min: k, max: k, may_one: k }
    }

    fn clamp_max(self, bits: u32, cap: u64) -> Self {
        Self::new(bits, self.min, self.max.min(cap), self.may_one)
    }

    fn clamp_min(self, bits: u32, floor: u64) -> Self {
        Self::new(bits, self.min.max(floor), self.max, self.may_one)
    }

    fn join(bits: u32, a: Self, b: Self) -> Self {
        Self::new(bits, a.min.min(b.min), a.max.max(b.max), a.may_one | b.may_one)
    }
}

/// What holds in the block being walked: values that are a known bit there,
/// comparisons (by their operands) with a known outcome, and unsigned bounds
/// on integer instructions.
#[derive(Default)]
struct Facts {
    bits: HashMap<V, bool>,
    compares: HashMap<(u8, V, V), bool>,
    max_u: HashMap<V, u64>,
    min_u: HashMap<V, u64>,
    or_pairs: HashSet<(V, V)>,
    finite_f: HashSet<V>,
    nonzero_f: HashSet<V>,
}

impl Facts {
    fn pair_key(a: V, b: V) -> (V, V) {
        if a <= b { (a, b) } else { (b, a) }
    }

    fn record_or_pair(&mut self, a: V, b: V, learned: &mut Learned) {
        if a == b {
            return;
        }
        let key = Self::pair_key(a, b);
        if self.or_pairs.insert(key) {
            learned.or_pairs.push(key);
        }
    }

    fn has_or_pair(&self, a: V, b: V) -> bool {
        self.or_pairs.contains(&Self::pair_key(a, b))
    }

    fn record_finite(&mut self, v: V, learned: &mut Learned) {
        if matches!(v, V::Inst(_)) && self.finite_f.insert(v) {
            learned.finite_f.push(v);
        }
    }

    fn record_nonzero(&mut self, v: V, learned: &mut Learned) {
        if matches!(v, V::Inst(_)) && self.nonzero_f.insert(v) {
            learned.nonzero_f.push(v);
        }
    }
}

/// The facts a block added, to forget when its part of the tree is done.
#[derive(Default)]
struct Learned {
    bits: Vec<V>,
    compares: Vec<(u8, V, V)>,
    max_u: Vec<(V, Option<u64>)>,
    min_u: Vec<(V, Option<u64>)>,
    or_pairs: Vec<(V, V)>,
    finite_f: Vec<V>,
    nonzero_f: Vec<V>,
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 { !0 } else { (1 << bits) - 1 }
}

/// `x` of `bits` bits as a signed number.
fn signed(bits: u32, x: u64) -> i64 {
    if bits < 64 && x >> (bits - 1) & 1 != 0 {
        (x | !mask(bits)) as i64
    } else {
        x as i64
    }
}

/// What `v` stands for after the replacements so far.
fn resolve(repl: &[Option<V>], mut v: V) -> V {
    while let V::Inst(i) = v {
        match repl[i as usize] {
            Some(r) => v = r,
            None => break,
        }
    }
    v
}

/// Replaces every value `op` reads by `f` of it.
fn map_operands(op: &mut Op, mut f: impl FnMut(V) -> V) {
    match op {
        Op::Bin(_, a, b) | Op::Cmp(_, a, b) | Op::Store(a, b) | Op::AtomicRmw(_, a, b) => {
            *a = f(*a);
            *b = f(*b);
        }
        Op::Cast(_, v) | Op::Extract(v, _) | Op::Load(v) => *v = f(*v),
        Op::Select(a, b, c) | Op::CmpXchg(a, b, c) => {
            *a = f(*a);
            *b = f(*b);
            *c = f(*c);
        }
        Op::Call(_, args) => args.iter_mut().for_each(|a| *a = f(*a)),
        Op::Phi(inc) => inc.iter_mut().for_each(|x| x.0 = f(x.0)),
        Op::Gep(_, p, idx) => {
            *p = f(*p);
            idx.iter_mut().for_each(|i| *i = f(*i));
        }
    }
}

/// What a call does besides returning its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    /// Nothing, and the result depends on the arguments alone for the whole
    /// run of the shader (arithmetic, handles, inputs, constant buffers,
    /// resource sizes).
    Pure,
    /// Nothing, but the result depends on memory a store may change
    /// (buffer and texture reads).
    Reads,
    /// Nothing, but the result depends on which lanes run the instruction
    /// (wave and quad operations).
    Lanes,
    /// Stores, atomics, barriers, outputs, discards: always kept.
    Writes,
}

pub(super) fn effect(f: &Func) -> Effect {
    let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
    match f.attr {
        Some(Attr::ReadNone) => Effect::Pure,
        // A shader cannot write a constant buffer, resize a resource, or change its lane index.
        Some(Attr::ReadOnly)
            if name.starts_with("cbufferLoadLegacy")
                || name.starts_with("getDimensions")
                || name == "waveGetLaneIndex" =>
        {
            Effect::Pure
        }
        Some(Attr::ReadOnly) if name.starts_with("wave") => Effect::Lanes,
        Some(Attr::ReadOnly) => Effect::Reads,
        // Declared with the attribute of calls that have effects, and have
        // none: they read the other lanes' values.
        _ if name.starts_with("wave") || name.starts_with("quad") => Effect::Lanes,
        _ => Effect::Writes,
    }
}

impl Module {
    /// Runs the clean-up passes named in `passes` ([`ALL`]: every one).
    pub fn optimise(&mut self, passes: u32) {
        if passes & (FOLD | REUSE | FACTS | LOADS | DOM_LOADS) != 0 {
            // Values merged in one round can make two joins the same in
            // the next (a loop's registers that only go round), and a
            // branch that goes one way leaves blocks with one way in.
            // Defer `hoist_normalised_legacy_muls()` until the `merge()` +
            // `peel_select_bitops()` fixed-point stabilizes so `oct_decode_len_sq`
            // -> `nonzero_same_sign_offset` cascades eliminate octahedral/ONB
            // legacy muls directly before hoisting runs.
            let mut hoisted_norm = false;
            for round in 0..6 {
                // (What is finite is looked at again once a round has joined
                // the values it made the same.)
                self.nonfinite_cache = None;
                let mut changed = self.merge(passes);
                if passes & FOLD != 0 {
                    changed |= self.prune_consumer_guarded_legacy_muls();
                    changed |= self.narrow_guarded_selects();
                    changed |= self.simplify_bool_and_nested_selects();
                    changed |= self.simplify_v51_selects_and_cmps();
                    changed |= self.fold_flag_phi_selects_and_trampolines();
                    changed |= self.peel_select_bitops();
                    changed |= self.collapse_nested_selects();
                    changed |= self.thread_correlated_branches();
                    changed |= self.dedup_guarded_diamonds(passes & DOM_LOADS != 0);
                    if passes & DOM_LOADS != 0 {
                        changed |= self.hoist_anticipable_diamond_raw_loads();
                        changed |= self.hoist_anticipable_srv_raw_loads();
                    }
                    changed |= self.prune();
                    changed |= self.simplify_cfg();
                }
                if passes & REUSE != 0 {
                    changed |= self.hoist_loop_invariant(passes & DOM_LOADS != 0);
                    changed |= self.hoist_heap_handles();
                }
                if passes & FOLD != 0 {
                    changed |= self.fold_wave_ballot_idioms();
                    changed |= self.fold_uniform_wave_reads();
                    changed |= self.collapse_invariant_wave_waterfalls();
                    changed |= self.eliminate_bounded_loop_counters();
                }
                if !changed {
                    if passes & FOLD != 0 && self.finite_reads && !hoisted_norm {
                        hoisted_norm = true;
                        if self.hoist_normalised_legacy_muls() {
                            continue;
                        }
                    }
                    break;
                }
                if round == 4 && passes & FOLD != 0 && self.finite_reads && !hoisted_norm {
                    hoisted_norm = true;
                    self.hoist_normalised_legacy_muls();
                }
            }
        }
        if passes & FOLD != 0 && self.coalesce_mesh_emit_indices() {
            self.nonfinite_cache = None;
            self.thread_correlated_branches();
            self.merge(passes);
            self.peel_select_bitops();
            self.merge(passes);
            self.simplify_cfg();
        }
        if passes & FOLD != 0 && self.hoist_set_mesh_output_counts() {
            self.nonfinite_cache = None;
            self.merge(passes);
            self.simplify_cfg();
        }
        if passes & FOLD != 0 && self.hoist_mesh_vertex_stores() {
            self.nonfinite_cache = None;
            self.simplify_cfg();
            self.merge(passes);
            self.simplify_cfg();
            if passes & DEAD != 0 {
                self.drop_dead();
            }
        }
        if passes & DEAD != 0 {
            self.drop_dead();
            self.trim_raw_loads();
            if passes & FOLD != 0 {
                let mut post_changed = self.fold_flag_phi_selects_and_trampolines();
                post_changed |= self.merge_identical_regions();
                post_changed |= self.dedup_guarded_diamonds(passes & DOM_LOADS != 0);
                if passes & DOM_LOADS != 0 {
                    post_changed |= self.hoist_anticipable_diamond_raw_loads();
                    post_changed |= self.hoist_anticipable_srv_raw_loads();
                }
                post_changed |= self.thread_correlated_branches();
                post_changed |= self.simplify_cfg();
                if post_changed {
                    self.nonfinite_cache = None;
                    self.merge(passes);
                    if self.peel_select_bitops() {
                        self.merge(passes);
                    }
                    self.fold_flag_phi_selects_and_trampolines();
                    self.dedup_guarded_diamonds(passes & DOM_LOADS != 0);
                    self.thread_correlated_branches();
                    self.merge(passes);
                    self.simplify_cfg();
                    self.drop_dead();
                    self.trim_raw_loads();
                }
            }
        }
        if passes & FOLD != 0 && self.promote_indexed_select_chains() && passes & DEAD != 0 {
            self.drop_dead();
        }
        if passes & FOLD != 0 {
            self.narrow_barriers();
            self.mark_no_unroll_large_loops();
        }
        if passes & SINK != 0 {
            self.sink();
            if passes & FOLD != 0 && self.simplify_cfg() {
                self.nonfinite_cache = None;
                self.merge(passes);
                if passes & DEAD != 0 {
                    self.drop_dead();
                }
            }
        }
        // Run `prevent_cold_loop_licm()` AFTER `sink()` so `sink()` cannot sink
        // a loop header's `s_zero` into an inner-loop preheader.
        if passes & FOLD != 0 {
            self.prevent_cold_loop_licm();
        }
    }

    /// Dominator DFS timestamps (`tin`, `tout`), postorder, and per-block loop depth.
    fn dfs_and_loop_depths(&self, tree: &Tree) -> (Vec<usize>, Vec<usize>, Vec<usize>, Vec<u32>) {
        let n = self.blocks.len();
        let mut tin = vec![0usize; n];
        let mut tout = vec![0usize; n];
        let mut post = Vec::with_capacity(n);
        let mut time = 0usize;
        enum Dfs {
            Enter(usize),
            Exit(usize),
        }
        let mut stk = vec![Dfs::Enter(0)];
        while let Some(ev) = stk.pop() {
            match ev {
                Dfs::Enter(b) => {
                    time += 1;
                    tin[b] = time;
                    stk.push(Dfs::Exit(b));
                    for &c in tree.children[b].iter().rev() {
                        stk.push(Dfs::Enter(c));
                    }
                }
                Dfs::Exit(b) => {
                    tout[b] = time;
                    post.push(b);
                }
            }
        }
        let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];
        let mut loop_depth = vec![0u32; n];
        for b in 0..n {
            if tin[b] == 0 {
                continue;
            }
            let Some(term) = self.blocks[b].term else {
                continue;
            };
            for &h in successors(Some(term)).iter() {
                if !dominates(h, b) {
                    continue;
                }
                let mut in_loop = vec![false; n];
                in_loop[h] = true;
                let mut w = Vec::new();
                if b != h {
                    in_loop[b] = true;
                    w.push(b);
                }
                while let Some(cur) = w.pop() {
                    for &p in &tree.preds[cur] {
                        if !in_loop[p] && dominates(h, p) {
                            in_loop[p] = true;
                            w.push(p);
                        }
                    }
                }
                for (blk_i, &inside) in in_loop.iter().enumerate() {
                    if inside {
                        loop_depth[blk_i] += 1;
                    }
                }
            }
        }
        (tin, tout, post, loop_depth)
    }

    /// Deepest valid sink target block for pure instruction `i` in block `b`,
    /// staying at or outside `b`'s loop depth.
    #[allow(clippy::too_many_arguments)]
    fn sink_lca(
        &self,
        i: u32,
        b: usize,
        effects: &[Effect],
        tree: &Tree,
        tin: &[usize],
        tout: &[usize],
        loop_depth: &[u32],
        def_blk: &[usize],
        use_insts: &[Vec<u32>],
        term_uses: &[Vec<usize>],
    ) -> Option<usize> {
        let safe_op = match &self.insts[i as usize].op {
            // Keep `Extract` adjacent to its multi-word `ResRet`/`CBufRet` producer,
            // and keep handle constructors/annotators pinned for driver/DXIL rules.
            Op::Phi(_) | Op::Load(_) | Op::Extract(..) => false,
            Op::Call(f, _) => {
                let name = self.funcs[*f as usize].name.as_str();
                !matches!(
                    name,
                    "dx.op.getDimensions"
                        | "dx.op.createHandleFromHeap"
                        | "dx.op.createHandleFromBinding"
                        | "dx.op.annotateHandle"
                ) && self.class(effects, i) == Effect::Pure
            }
            _ => self.class(effects, i) == Effect::Pure,
        };
        if !safe_op {
            return None;
        }
        let dominates = |a: usize, x: usize| tin[a] != 0 && tin[a] <= tin[x] && tout[x] <= tout[a];
        let lca_two = |mut x: usize, mut y: usize| -> usize {
            while !dominates(x, y) {
                x = tree.idom[x];
            }
            while !dominates(y, x) {
                y = tree.idom[y];
            }
            if dominates(x, y) { x } else { y }
        };
        let mut lca: Option<usize> = None;
        for &tb in &term_uses[i as usize] {
            lca = Some(lca.map_or(tb, |cur| lca_two(cur, tb)));
        }
        for &ui in &use_insts[i as usize] {
            if let Op::Phi(inc) = &self.insts[ui as usize].op {
                for &(v, pred_b) in inc {
                    if v == V::Inst(i) {
                        if tin[pred_b] == 0 {
                            return None;
                        }
                        lca = Some(lca.map_or(pred_b, |cur| lca_two(cur, pred_b)));
                    }
                }
            } else {
                let ub = def_blk[ui as usize];
                if ub == usize::MAX || tin[ub] == 0 {
                    return None;
                }
                lca = Some(lca.map_or(ub, |cur| lca_two(cur, ub)));
            }
        }
        let mut target = lca?;
        if !dominates(b, target) {
            return None;
        }
        while target != b && loop_depth[target] > loop_depth[b] {
            target = tree.idom[target];
        }
        (target != b).then_some(target)
    }

    /// Strips `Cast::Bitcast` chains so vector register accounting tracks unique
    /// underlying values rather than type aliases or `i1` predicates.
    fn strip_bitcast(&self, mut v_inst: u32) -> u32 {
        while let Op::Cast(Cast::Bitcast, V::Inst(inner)) = self.insts[v_inst as usize].op {
            v_inst = inner;
        }
        v_inst
    }

    /// Whether sinking `grp` out of block `b` avoids expanding live registers across
    /// intermediate blocks (`saved >= added_deps` and within the ops-per-saved cap).
    fn sink_worthwhile(
        &self,
        b: usize,
        grp: &[u32],
        in_group: &[bool],
        def_blk: &[usize],
        use_insts: &[Vec<u32>],
        term_uses: &[Vec<usize>],
    ) -> bool {
        // Reject large multi-op subtrees that collapse only a couple of live values;
        // moving hundreds of ops downstream tends to stack temporaries in the target block.
        const MAX_OPS_PER_SAVED: usize = 10;

        let is_real_vgpr = |v_inst: u32| -> bool {
            let root = self.strip_bitcast(v_inst);
            !matches!(
                &self.types[self.insts[root as usize].ty.0 as usize],
                TypeDef::Int(1) | TypeDef::Struct(..) | TypeDef::Void
            )
        };
        let mut saved_roots: Vec<u32> = Vec::new();
        let mut added_deps: Vec<u32> = Vec::new();
        for &i in grp {
            if !is_real_vgpr(i) {
                continue;
            }
            let used_outside = !term_uses[i as usize].is_empty()
                || use_insts[i as usize].iter().any(|&ui| !in_group[ui as usize]);
            if used_outside {
                let root = self.strip_bitcast(i);
                if !saved_roots.contains(&root) {
                    saved_roots.push(root);
                }
            }
            for_each_operand(&self.insts[i as usize].op, |v| {
                let V::Inst(d) = v else { return };
                if in_group[d as usize] || !is_real_vgpr(d) {
                    return;
                }
                let d_root = self.strip_bitcast(d);
                if in_group[d_root as usize] || added_deps.contains(&d_root) {
                    return;
                }
                let already_live_out = term_uses[d as usize].iter().any(|&tb| tb != b)
                    || use_insts[d as usize].iter().any(|&ui| {
                        if in_group[ui as usize] {
                            return false;
                        }
                        if let Op::Phi(inc) = &self.insts[ui as usize].op {
                            inc.iter().any(|&(val, from)| val == V::Inst(d) && from != b)
                        } else {
                            def_blk[ui as usize] != b
                        }
                    });
                if !already_live_out {
                    added_deps.push(d_root);
                }
            });
        }
        let saved = saved_roots.len();
        saved >= added_deps.len()
            && saved > 0
            && grp.len() <= MAX_OPS_PER_SAVED.saturating_mul(saved)
    }

    /// Reverts a rejected sink target `tgt` back into block `b`, pulling back any
    /// tentatively sunk operand in `b` whose use just returned to `b`.
    fn revert_sink_target(
        &self,
        b: usize,
        tgt: usize,
        tent: &mut [(u32, usize)],
        def_blk: &mut [usize],
        use_insts: &[Vec<u32>],
    ) {
        for pos in (0..tent.len()).rev() {
            let (i, t) = tent[pos];
            if t == tgt {
                tent[pos].1 = b;
                def_blk[i as usize] = b;
            } else if t != b {
                let used_in_b = use_insts[i as usize].iter().any(|&ui| {
                    if let Op::Phi(inc) = &self.insts[ui as usize].op {
                        inc.iter().any(|&(v, from)| v == V::Inst(i) && from == b)
                    } else {
                        def_blk[ui as usize] == b
                    }
                });
                if used_in_b {
                    tent[pos].1 = b;
                    def_blk[i as usize] = b;
                }
            }
        }
    }

    /// [`SINK`]: sinks pure expression groups from dominating blocks down to the
    /// lowest common ancestor of their uses (outside deeper loops) when doing so
    /// shrinks or preserves live register count across intermediate blocks.
    fn sink(&mut self) {
        if self.blocks.is_empty() {
            return;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let n = self.blocks.len();
        let (tin, tout, post, loop_depth) = self.dfs_and_loop_depths(&tree);

        let mut def_blk = vec![usize::MAX; self.insts.len()];
        let mut use_insts: Vec<Vec<u32>> = vec![Vec::new(); self.insts.len()];
        let mut term_uses: Vec<Vec<usize>> = vec![Vec::new(); self.insts.len()];
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                def_blk[p as usize] = b;
                for_each_operand(&self.insts[p as usize].op, |v| {
                    if let V::Inst(d) = v {
                        use_insts[d as usize].push(p);
                    }
                });
            }
            for &i in &self.blocks[b].body {
                def_blk[i as usize] = b;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(d) = v {
                        use_insts[d as usize].push(i);
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = self.blocks[b].term {
                term_uses[c as usize].push(b);
            }
        }

        let mut in_group = vec![false; self.insts.len()];
        let mut sunk_front: Vec<Vec<u32>> = vec![Vec::new(); n];
        for &b in &post {
            if self.blocks[b].body.is_empty() {
                continue;
            }
            let body_len = self.blocks[b].body.len();
            let mut tent: Vec<(u32, usize)> = vec![(0, b); body_len];
            for pos in (0..body_len).rev() {
                let i = self.blocks[b].body[pos];
                tent[pos] = (i, b);
                if let Some(target) = self.sink_lca(
                    i,
                    b,
                    &effects,
                    &tree,
                    &tin,
                    &tout,
                    &loop_depth,
                    &def_blk,
                    &use_insts,
                    &term_uses,
                ) {
                    def_blk[i as usize] = target;
                    tent[pos].1 = target;
                }
            }
            let mut targets: Vec<usize> = tent
                .iter()
                .filter_map(|&(_, t)| (t != b).then_some(t))
                .collect();
            targets.sort_unstable_by(|&x, &y| tin[y].cmp(&tin[x]));
            targets.dedup();
            for tgt in targets {
                let mut grp: Vec<u32> = Vec::new();
                for &(i, t) in &tent {
                    if t == tgt {
                        grp.push(i);
                        in_group[i as usize] = true;
                    }
                }
                if !grp.is_empty()
                    && !self.sink_worthwhile(b, &grp, &in_group, &def_blk, &use_insts, &term_uses)
                {
                    self.revert_sink_target(b, tgt, &mut tent, &mut def_blk, &use_insts);
                }
                for &i in &grp {
                    in_group[i as usize] = false;
                }
            }
            let mut new_body = Vec::with_capacity(tent.len());
            for &(i, t) in tent.iter().rev() {
                if t == b {
                    new_body.push(i);
                } else {
                    sunk_front[t].push(i);
                }
            }
            new_body.reverse();
            self.blocks[b].body = new_body;
        }
        for (target, mut front) in sunk_front.into_iter().enumerate() {
            if !front.is_empty() {
                front.reverse();
                front.extend(std::mem::take(&mut self.blocks[target].body));
                self.blocks[target].body = front;
            }
        }
    }

    /// Per function: what a call of it does.
    pub(super) fn effects(&self) -> Vec<Effect> {
        self.funcs.iter().map(effect).collect()
    }

    /// The blocks reached from the entry.
    pub(super) fn reached(&self) -> Vec<bool> {
        let mut seen = vec![false; self.blocks.len()];
        if self.blocks.is_empty() {
            return seen;
        }
        let mut stack = vec![0usize];
        seen[0] = true;
        while let Some(b) = stack.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if !seen[s] {
                    seen[s] = true;
                    stack.push(s);
                }
            }
        }
        seen
    }

    fn dominator_tree(&self) -> Tree {
        let n = self.blocks.len();
        let succs = |b: usize| successors(self.blocks[b].term);
        // Reverse postorder, as `write` lays the blocks out.
        let mut seen = vec![false; n];
        let mut post = Vec::new();
        let mut stack = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            top.1 += 1;
            match succs(b).get(k) {
                Some(&s) if !seen[s] => {
                    seen[s] = true;
                    stack.push((s, 0));
                }
                Some(_) => {}
                None => {
                    post.push(b);
                    stack.pop();
                }
            }
        }
        post.reverse();
        let order = post;
        let mut number = vec![usize::MAX; n];
        for (k, &b) in order.iter().enumerate() {
            number[b] = k;
        }
        let mut preds = vec![Vec::new(); n];
        for &b in &order {
            for &s in succs(b).iter() {
                preds[s].push(b);
            }
        }
        // Immediate dominators (Cooper, Harvey and Kennedy's iteration).
        let mut idom = vec![usize::MAX; n];
        idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &order[1..] {
                let mut new = usize::MAX;
                for &p in &preds[b] {
                    if idom[p] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = p;
                        continue;
                    }
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while number[x] > number[y] {
                            x = idom[x];
                        }
                        while number[y] > number[x] {
                            y = idom[y];
                        }
                    }
                    new = x;
                }
                if idom[b] != new {
                    idom[b] = new;
                    changed = true;
                }
            }
        }
        let mut children = vec![Vec::new(); n];
        for &b in &order[1..] {
            children[idom[b]].push(b);
        }
        Tree {
            order,
            idom,
            children,
            preds,
        }
    }

    fn bool_not(&self, v: V) -> Option<V> {
        let V::Inst(xi) = v else { return None };
        let Op::Bin(Bin::Xor, x, y) = self.insts[xi as usize].op else {
            return None;
        };
        if self.int_k(y) == Some((1, 1)) {
            Some(x)
        } else if self.int_k(x) == Some((1, 1)) {
            Some(y)
        } else {
            None
        }
    }

    /// Notes that `v` (an i1) is `holds` in the block being walked, and what
    /// follows from it for the values `v` was made of.
    fn learn(&self, v: V, holds: bool, facts: &mut Facts, learned: &mut Learned, depth: u32) {
        let V::Inst(i) = v else { return };
        if facts.bits.contains_key(&v) {
            return;
        }
        facts.bits.insert(v, holds);
        learned.bits.push(v);
        if depth == 0 {
            return;
        }
        match self.insts[i as usize].op {
            // Both terms of an `and` that holds hold; neither of an `or`
            // that does not.
            Op::Bin(Bin::And, a, b) => {
                if holds {
                    self.learn(a, true, facts, learned, depth - 1);
                    self.learn(b, true, facts, learned, depth - 1);
                } else if let (Some(na), Some(nb)) = (self.bool_not(a), self.bool_not(b)) {
                    facts.record_or_pair(na, nb, learned);
                }
            }
            Op::Bin(Bin::Or, a, b) => {
                if holds {
                    facts.record_or_pair(a, b, learned);
                } else {
                    self.learn(a, false, facts, learned, depth - 1);
                    self.learn(b, false, facts, learned, depth - 1);
                }
            }
            Op::Bin(Bin::Xor, a, b) => {
                let (x, k) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((1, k))) => (a, k),
                    (Some((1, k)), None) => (b, k),
                    _ => return,
                };
                self.learn(x, holds != (k != 0), facts, learned, depth - 1);
            }
            Op::Select(c, t, f) if self.int_bits(self.insts[i as usize].ty) == Some(1) => {
                let kt = self.int_k(t).map(|k| k.1);
                let kf = self.int_k(f).map(|k| k.1);
                if holds {
                    if kt == Some(0) {
                        self.learn(c, false, facts, learned, depth - 1);
                        self.learn(f, true, facts, learned, depth - 1);
                    } else if kf == Some(0) {
                        self.learn(c, true, facts, learned, depth - 1);
                        self.learn(t, true, facts, learned, depth - 1);
                    } else if kt == Some(1) {
                        facts.record_or_pair(c, f, learned);
                    }
                } else if kt == Some(1) {
                    self.learn(c, false, facts, learned, depth - 1);
                    self.learn(f, false, facts, learned, depth - 1);
                } else if kf == Some(1) {
                    self.learn(c, true, facts, learned, depth - 1);
                    self.learn(t, false, facts, learned, depth - 1);
                } else if kt == Some(0)
                    && let Some(nf) = self.bool_not(f)
                {
                    facts.record_or_pair(c, nf, learned);
                }
            }
            // The opposite comparison of the same operands, plus any unsigned
            // upper bound implied for integer comparisons against a constant.
            Op::Cmp(p, a, b) => {
                let key = (opposite(p), a, b);
                if let std::collections::hash_map::Entry::Vacant(e) = facts.compares.entry(key) {
                    e.insert(!holds);
                    learned.compares.push(key);
                }
                if (pred::EQ..=pred::SLE).contains(&p) {
                    let ep = if holds { p } else { opposite(p) };
                    let bound = if let (V::Inst(_), Some((bits, k))) = (a, self.int_k(b)) {
                        Some((a, bits, k, ep))
                    } else if let (Some((bits, k)), V::Inst(_)) = (self.int_k(a), b) {
                        Some((b, bits, k, swap_int_pred(ep)))
                    } else {
                        None
                    };
                    if let Some((x, bits, k, np)) = bound {
                        let sign_bit = if bits > 1 { 1u64 << (bits - 1) } else { 0 };
                        let nonneg_pair = || {
                            bits > 1
                                && k < sign_bit
                                && self
                                    .int_range(x, facts)
                                    .is_some_and(|(_, r)| r.max < sign_bit)
                        };
                        let cap = match np {
                            pred::IULT => k.checked_sub(1),
                            pred::IULE | pred::EQ => Some(k),
                            pred::SLT if nonneg_pair() => k.checked_sub(1),
                            pred::SLE if nonneg_pair() => Some(k),
                            pred::SGE | pred::SGT if bits > 1 && k < sign_bit => Some(sign_bit - 1),
                            _ => None,
                        };
                        if let Some(cap) = cap
                            && facts.max_u.get(&x).is_none_or(|&old| cap < old)
                        {
                            let prev = facts.max_u.insert(x, cap);
                            learned.max_u.push((x, prev));
                        }
                        let floor = match np {
                            pred::IUGE | pred::EQ => Some(k),
                            pred::IUGT if k < mask(bits) => Some(k + 1),
                            pred::NE if k == 0 => Some(1),
                            pred::SGE if bits > 1 && k < sign_bit => Some(k),
                            pred::SGT if bits > 1 && k + 1 < sign_bit => Some(k + 1),
                            _ => None,
                        };
                        if let Some(floor) = floor
                            && floor > 0
                            && facts.min_u.get(&x).is_none_or(|&old| floor > old)
                        {
                            let prev = facts.min_u.insert(x, floor);
                            learned.min_u.push((x, prev));
                        }
                    }
                } else if p <= pred::TRUE {
                    let eff_p = if holds { p } else { p ^ 0x0F };
                    if let Some(nz) = self.cmp_proves_nonzero_f(eff_p, a, b) {
                        facts.record_nonzero(nz, learned);
                    }
                    if self.finite_reads
                        && let Some((nf, mn, mi)) = self.nonfinite_cache.as_ref()
                    {
                        let mut proven = Vec::new();
                        self.cmps_prove_finite(&[(eff_p, a, b)], nf, mn, mi, &mut proven);
                        for fv in proven {
                            if !self.finite_data(fv, nf) {
                                facts.record_finite(fv, learned);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Simplifies boolean/select expressions implied by dominated [`Facts`].
    fn fold_with_facts(&self, facts: &Facts, i: u32, yes: V) -> Option<V> {
        match self.insts[i as usize].op {
            Op::Bin(Bin::Or, a, b) if facts.has_or_pair(a, b) => Some(yes),
            Op::Select(c, t, f) => {
                let V::Inst(fi) = f else { return None };
                match self.insts[fi as usize].op {
                    Op::Bin(Bin::And, p, q)
                        if (p == t && facts.has_or_pair(c, q))
                            || (q == t && facts.has_or_pair(c, p)) =>
                    {
                        Some(t)
                    }
                    Op::Select(c2, t2, _) if t2 == t && facts.has_or_pair(c, c2) => Some(t),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn int_bits(&self, ty: Ty) -> Option<u32> {
        match self.types[ty.0 as usize] {
            TypeDef::Int(bits) => Some(bits),
            _ => None,
        }
    }

    /// An integer constant's width and value (the bits of that width).
    pub fn int_k(&self, v: V) -> Option<(u32, u64)> {
        let V::Const(i) = v else { return None };
        let (ty, Const::Int(x)) = &self.consts[i as usize] else {
            return None;
        };
        let bits = self.int_bits(*ty)?;
        Some((bits, *x as u64 & mask(bits)))
    }

    /// The bits of a 32-bit float that is a constant, given as one or as a
    /// cast of an integer constant.
    pub fn float_k(&self, v: V) -> Option<f32> {
        let (v, cast) = match v {
            V::Inst(i) => match self.insts[i as usize].op {
                Op::Cast(Cast::Bitcast, x) => (x, true),
                _ => return None,
            },
            _ => (v, false),
        };
        let V::Const(i) = v else { return None };
        match &self.consts[i as usize].1 {
            Const::Float(bits) if !cast => Some(f32::from_bits(*bits)),
            Const::Int(_) if cast => {
                let (bits, x) = self.int_k(v)?;
                (bits == 32).then_some(f32::from_bits(x as u32))
            }
            _ => None,
        }
    }

    /// The bits of a 16-bit half float that is a constant, given as one or as a
    /// cast of a 16-bit integer constant.
    pub fn half_k(&self, v: V) -> Option<u16> {
        let (v, cast) = match v {
            V::Inst(i) => match self.insts[i as usize].op {
                Op::Cast(Cast::Bitcast, x) => (x, true),
                _ => return None,
            },
            _ => (v, false),
        };
        let V::Const(i) = v else { return None };
        match &self.consts[i as usize].1 {
            Const::Half(bits) if !cast => Some(*bits),
            Const::Int(_) if cast => {
                let (bits, x) = self.int_k(v)?;
                (bits == 16).then_some(x as u16)
            }
            _ => None,
        }
    }

    /// For a float that is a number and not an infinity whatever the program
    /// reads: a power of two its magnitude does not pass.
    pub fn bounded(&self, v: V, depth: u32) -> Option<f32> {
        self.bounded_in(v, depth, false)
    }

    /// [`Module::bounded`]; `joins`: through joins (a register's join is of
    /// integers, read as a float by a cast).
    fn bounded_in(&self, v: V, depth: u32, joins: bool) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then(|| k.abs().max(1e-30).log2().ceil());
        }
        let V::Inst(i) = v else { return None };
        let depth = depth.checked_sub(1)?;
        let of = |v: V| self.bounded_in(v, depth, joins);
        if joins && !matches!(self.types[self.type_of(v).0 as usize], TypeDef::Float) {
            // An integer register: only as the bits of a float it holds.
            return match &self.insts[i as usize].op {
                Op::Phi(incoming) if !incoming.is_empty() => {
                    let mut most = f32::MIN;
                    for &(x, _) in incoming {
                        most = most.max(of(x)?);
                    }
                    Some(most)
                }
                Op::Cast(Cast::Bitcast, x) if matches!(self.types[self.type_of(*x).0 as usize], TypeDef::Float) => of(*x),
                Op::Select(_, a, b) => Some(of(*a)?.max(of(*b)?)),
                _ => None,
            };
        }
        if joins {
            match &self.insts[i as usize].op {
                Op::Phi(incoming) if !incoming.is_empty() => {
                    let mut most = f32::MIN;
                    for &(x, _) in incoming {
                        most = most.max(of(x)?);
                    }
                    return Some(most);
                }
                Op::Cast(Cast::Bitcast, x) => {
                    // A float kept in an integer register, or such a register read.
                    if let Some(b) = of(*x) {
                        return Some(b);
                    }
                }
                _ => {}
            }
        }
        if !matches!(self.types[self.type_of(v).0 as usize], TypeDef::Float) {
            return None;
        }
        // (A power that overflows, or might with rounding, is no bound.)
        let held = |b: f32| (b < 126.0).then_some(b);
        match &self.insts[i as usize].op {
            Op::Cast(Cast::UiToFp, x) => {
                let bits = self.int_bits(self.type_of(*x))?;
                if bits <= 32 {
                    let mut ub = self.u32_upper_bound(*x, 4);
                    if let Some((_, r)) = self.int_range(*x, &Facts::default()) {
                        ub = ub.min(r.max.min(u64::from(u32::MAX)) as u32);
                    }
                    let exp = if ub == 0 {
                        0.0
                    } else {
                        (32 - ub.leading_zeros()) as f32
                    };
                    held(exp.min(bits as f32))
                } else {
                    held(bits as f32)
                }
            }
            Op::Cast(Cast::SiToFp, x) => {
                let bits = self.int_bits(self.type_of(*x))?;
                held(bits as f32)
            }
            Op::Cast(Cast::Bitcast, x) => match *x {
                V::Inst(j) => match self.insts[j as usize].op {
                    Op::Cast(Cast::Bitcast, y) if self.type_of(y) == self.type_of(v) => of(y),
                    _ => None,
                },
                _ => None,
            },
            Op::Bin(Bin::Mul, a, b) => held(of(*a)? + of(*b)?),
            Op::Bin(Bin::Add | Bin::Sub, a, b) => held(of(*a)?.max(of(*b)?) + 1.0),
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) => {
                if let Some(k) = self.float_k(*b).filter(|k| k.is_finite() && *k != 0.0) {
                    held(of(*a)? - k.abs().log2().floor() + 1.0)
                } else if let Some(lo) = self.exact_non_nan_floor(*b, depth).filter(|&lo| lo > 0.0) {
                    held(of(*a)? - lo.log2().floor() + 1.0)
                } else if let Some(hi) = self.exact_exp_upper(*b, depth).filter(|&hi| hi < 0.0) {
                    held(of(*a)? - (-hi).log2().floor() + 1.0)
                } else {
                    None
                }
            }
            Op::Select(_, a, b) => Some(of(*a)?.max(of(*b)?)),
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (4, [sig_id, _, col, _])
                        if self.sv_position_input.is_some_and(|id| self.int_k(*sig_id) == Some((32, u64::from(id))))
                            && self.int_k(*col).is_some_and(|(_, c)| c <= 1) =>
                    {
                        Some(16.0)
                    }
                    // Saturated, a fraction, a cosine or sine (of a number).
                    (7, [_]) => Some(0.0),
                    (6, [x]) => of(*x),
                    (22 | 12 | 13, [x]) => of(*x).map(|_| 0.0),
                    (21, [x]) => of(*x)
                        .and_then(|e| (e <= 6.0).then(|| 2.0f32.powf(e).ceil().max(0.0)))
                        .or_else(|| {
                            self.exact_exp_upper(*x, depth)
                                .filter(|&h| h <= 64.0)
                                .map(|h| h.ceil().max(0.0))
                        }),
                    (24, [x]) => {
                        let e = of(*x)?;
                        self.exact_nonneg(*x, depth, joins).then(|| (e * 0.5).ceil())
                    }
                    // `rsqrt(x)` for exact `x >= lo > 0` (even if `x = +inf`, where `rsqrt(+inf) = 0`):
                    // strictly finite and bounded by `1 / sqrt(lo)`.
                    (25, [x]) => {
                        let lo = self.exact_non_nan_floor(*x, depth).filter(|&lo| lo > 0.0)?;
                        held((-0.5 * lo.log2()).ceil().max(0.0) + 1.0)
                    }
                    (26..=29, [x]) => held(of(*x)? + 1.0),
                    // Of two numbers; or one of them the other way round: the
                    // minimum (36) of a constant and a maximum of another.
                    (35 | 36, [a, b]) => match (of(*a), of(*b)) {
                        (Some(x), Some(y)) => Some(x.max(y)),
                        _ => {
                            let other = if code == 35 { 36 } else { 35 };
                            let (inner, k) = if self.float_k(*b).is_some() { (*a, *b) } else { (*b, *a) };
                            let k = self.float_k(k).and_then(|_| of(k))?;
                            let V::Inst(j) = self.strip(inner) else { return None };
                            let Op::Call(_, inner) = &self.insts[j as usize].op else { return None };
                            let (_, code) = self.int_k(*inner.first()?)?;
                            let low = inner[1..].iter().find(|x| self.float_k(**x).is_some())?;
                            (code == other).then_some(())?;
                            Some(k.max(of(*low)?))
                        }
                    },
                    (46, [a, b, c]) => held((of(*a)? + of(*b)?).max(of(*c)?) + 1.0),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Exact non-NaN upper bound allowing `-inf` (never assumes memory reads
    /// are finite): safe for proving `exp2(v)` is strictly finite and bounded.
    fn exact_exp_upper(&self, v: V, depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        let V::Inst(i) = self.strip(v) else { return None };
        let depth = depth.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => self.exact_exp_upper(*x, depth),
            Op::Bin(Bin::Add, a, b) if float => {
                let s = self.exact_exp_upper(*a, depth)? + self.exact_exp_upper(*b, depth)?;
                s.is_finite().then_some(s)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                let d = self.exact_exp_upper(*a, depth)? - self.exact_non_nan_floor(*b, depth)?;
                d.is_finite().then_some(d)
            }
            Op::Select(_, a, b) => Some(self.exact_exp_upper(*a, depth)?.max(self.exact_exp_upper(*b, depth)?)),
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (36, [a, b]) => match (self.exact_exp_upper(*a, depth), self.exact_exp_upper(*b, depth)) {
                        (Some(ha), Some(hb)) => Some(ha.min(hb)),
                        (Some(ha), None) => Some(ha),
                        (None, Some(hb)) => Some(hb),
                        (None, None) => None,
                    },
                    (35, [a, b]) => Some(self.exact_exp_upper(*a, depth)?.max(self.exact_exp_upper(*b, depth)?)),
                    (7, [_]) => Some(1.0),
                    (26, [x]) => self.exact_exp_upper(*x, depth).map(f32::round_ties_even),
                    (27, [x]) => self.exact_exp_upper(*x, depth).map(f32::floor),
                    (28, [x]) => self.exact_exp_upper(*x, depth).map(f32::ceil),
                    (29, [x]) => self.exact_exp_upper(*x, depth).map(f32::trunc),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Exact non-NaN lower bound allowing `+inf` (dual of [`Module::exact_exp_upper`]).
    fn exact_non_nan_floor(&self, v: V, depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        let V::Inst(i) = self.strip(v) else { return None };
        let depth = depth.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let known_non_nan = |x: V| -> bool {
            self.exact_non_nan_floor(x, depth).is_some()
                || self.exact_exp_upper(x, depth).is_some()
                || self.bounded_in(x, depth, false).is_some()
        };
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => self.exact_non_nan_floor(*x, depth),
            Op::Cast(Cast::UiToFp, x) => {
                let lo = self
                    .int_range(*x, &Facts::default())
                    .map_or(0.0, |(_, r)| r.min as f32);
                Some(lo)
            }
            Op::Bin(Bin::Add, a, b) if float => {
                let s = self.exact_non_nan_floor(*a, depth)? + self.exact_non_nan_floor(*b, depth)?;
                s.is_finite().then_some(s)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                let d = self.exact_non_nan_floor(*a, depth)? - self.exact_exp_upper(*b, depth)?;
                d.is_finite().then_some(d)
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                if let (Some(la), Some(lb)) = (
                    self.exact_non_nan_floor(*a, depth).filter(|&x| x >= 0.0),
                    self.exact_non_nan_floor(*b, depth).filter(|&x| x >= 0.0),
                ) {
                    let p = la * lb;
                    p.is_finite().then_some(p)
                } else if self.strip(*a) == self.strip(*b) && known_non_nan(*a) {
                    Some(0.0)
                } else {
                    None
                }
            }
            Op::Select(_, a, b) => Some(self.exact_non_nan_floor(*a, depth)?.min(self.exact_non_nan_floor(*b, depth)?)),
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (4, [sig_id, _, col, _])
                        if self.sv_position_input.is_some_and(|id| self.int_k(*sig_id) == Some((32, u64::from(id))))
                            && self.int_k(*col).is_some_and(|(_, c)| c <= 1) =>
                    {
                        Some(0.0)
                    }
                    (6, [x]) => {
                        if let Some(lo) = self.exact_non_nan_floor(*x, depth) {
                            Some(lo.max(0.0))
                        } else if let Some(hi) = self.exact_exp_upper(*x, depth) {
                            Some((-hi).max(0.0))
                        } else if self.bounded_in(*x, depth, false).is_some() {
                            Some(0.0)
                        } else {
                            None
                        }
                    }
                    (35, [a, b]) => match (self.exact_non_nan_floor(*a, depth), self.exact_non_nan_floor(*b, depth)) {
                        (Some(la), Some(lb)) => Some(la.max(lb)),
                        (Some(la), None) => Some(la),
                        (None, Some(lb)) => Some(lb),
                        (None, None) => None,
                    },
                    (36, [a, b]) => Some(self.exact_non_nan_floor(*a, depth)?.min(self.exact_non_nan_floor(*b, depth)?)),
                    (7, [_]) => Some(0.0),
                    (21, [x]) => {
                        if let Some(lo) = self.exact_non_nan_floor(*x, depth) {
                            Some(if lo >= -120.0 {
                                2.0f32.powf(lo.min(120.0))
                            } else {
                                0.0
                            })
                        } else {
                            self.exact_exp_upper(*x, depth).map(|_| 0.0)
                        }
                    }
                    (22, [x]) => self.bounded_in(*x, depth, false).map(|_| 0.0),
                    (24, [x]) => self
                        .exact_non_nan_floor(*x, depth)
                        .filter(|&lo| lo >= 0.0)
                        .map(f32::sqrt),
                    (25, [x]) => self
                        .exact_non_nan_floor(*x, depth)
                        .filter(|&lo| lo > 0.0)
                        .map(|_| 0.0),
                    (26, [x]) => self.exact_non_nan_floor(*x, depth).map(f32::round_ties_even),
                    (27, [x]) => self.exact_non_nan_floor(*x, depth).map(f32::floor),
                    (28, [x]) => self.exact_non_nan_floor(*x, depth).map(f32::ceil),
                    (29, [x]) => self.exact_non_nan_floor(*x, depth).map(f32::trunc),
                    (46, [a, b, c]) => {
                        let lc = self.exact_non_nan_floor(*c, depth)?;
                        if let (Some(la), Some(lb)) = (
                            self.exact_non_nan_floor(*a, depth).filter(|&x| x >= 0.0),
                            self.exact_non_nan_floor(*b, depth).filter(|&x| x >= 0.0),
                        ) {
                            let s = la * lb + lc;
                            s.is_finite().then_some(s)
                        } else if self.strip(*a) == self.strip(*b) && known_non_nan(*a) {
                            Some(lc)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether `v` (already known finite by [`Module::bounded_in`]) is
    /// guaranteed `>= 0.0` (exact, no approximations).
    fn exact_nonneg(&self, v: V, depth: u32, joins: bool) -> bool {
        if let Some(k) = self.float_k(v) {
            return k.is_finite() && k >= 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = self.strip(v) else { return false };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Cast(Cast::UiToFp, _) => true,
            Op::Bin(Bin::Add, a, b) if float => {
                self.exact_nonneg(*a, depth, joins) && self.exact_nonneg(*b, depth, joins)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                // `k - Saturate(x)` and `k - Frc(x)` are exact `>= 0.0` for finite `k >= 1.0`.
                self.float_k(*a).is_some_and(|ka| ka.is_finite() && ka >= 1.0)
                    && match self.strip(*b) {
                        V::Inst(bi) => match &self.insts[bi as usize].op {
                            Op::Call(_, args) if args.len() == 2 => match self.int_k(args[0]) {
                                Some((_, 7)) => true,
                                Some((_, 22)) => self.bounded_in(args[1], depth, joins).is_some(),
                                _ => false,
                            },
                            _ => false,
                        },
                        _ => false,
                    }
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                (self.strip(*a) == self.strip(*b) && self.bounded_in(*a, depth, joins).is_some())
                    || (self.exact_nonneg(*a, depth, joins) && self.exact_nonneg(*b, depth, joins))
            }
            Op::Select(_, a, b) if float => {
                self.exact_nonneg(*a, depth, joins) && self.exact_nonneg(*b, depth, joins)
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else { return false };
                match (code, &args[1..]) {
                    (4, [sig_id, _, col, _])
                        if self.sv_position_input.is_some_and(|id| self.int_k(*sig_id) == Some((32, u64::from(id))))
                            && self.int_k(*col).is_some_and(|(_, c)| c <= 1) =>
                    {
                        true
                    }
                    (7, [_]) => true,
                    (6 | 22, [x]) => self.bounded_in(*x, depth, joins).is_some(),
                    (21, [x]) => {
                        self.bounded_in(*x, depth, joins).is_some_and(|e| e <= 6.0)
                            || self.exact_exp_upper(*x, depth).is_some_and(|h| h <= 64.0)
                    }
                    (24, [x]) => self.bounded_in(*x, depth, joins).is_some() && self.exact_nonneg(*x, depth, joins),
                    (26..=29, [x]) => self.exact_nonneg(*x, depth, joins),
                    (35, [a, b]) => {
                        self.exact_nonneg(*a, depth, joins) || self.exact_nonneg(*b, depth, joins)
                    }
                    (36, [a, b]) => {
                        if self.exact_nonneg(*a, depth, joins) && self.exact_nonneg(*b, depth, joins) {
                            return true;
                        }
                        for (inner, hi_v) in [(*a, *b), (*b, *a)] {
                            if self.float_k(hi_v).is_some_and(|k| k.is_finite() && k >= 0.0)
                                && let V::Inst(ji) = self.strip(inner)
                                && let Op::Call(_, iargs) = &self.insts[ji as usize].op
                                && let [iop, ia, ib] = iargs.as_slice()
                                && self.int_k(*iop) == Some((32, 35))
                                && (self.float_k(*ia).is_some_and(|k| k.is_finite() && k >= 0.0)
                                    || self.float_k(*ib).is_some_and(|k| k.is_finite() && k >= 0.0))
                            {
                                return true;
                            }
                        }
                        false
                    }
                    (46, [a, b, c]) => {
                        self.exact_nonneg(*c, depth, joins)
                            && ((self.strip(*a) == self.strip(*b) && self.bounded_in(*a, depth, joins).is_some())
                                || (self.exact_nonneg(*a, depth, joins) && self.exact_nonneg(*b, depth, joins)))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Exact non-NaN finite upper bound for `v` (even when `v` may be `-inf`,
    /// e.g. `FMin(uitofp(u), unknown)` where DXIL `FMin` with a finite operand
    /// never produces NaN and never exceeds that finite operand).
    fn exact_non_nan_upper(&self, v: V, depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        if let Some(exp) = self.bounded_in(v, depth, true) {
            let b = 2.0f32.powf(exp);
            if b.is_finite() {
                return Some(b);
            }
        }
        let depth = depth.checked_sub(1)?;
        let V::Inst(i) = self.strip(v) else { return None };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Bin(Bin::Add, a, b) if float => {
                let s = self.exact_non_nan_upper(*a, depth)? + self.exact_non_nan_upper(*b, depth)?;
                s.is_finite().then_some(s)
            }
            Op::Select(_, a, b) if float => {
                Some(self.exact_non_nan_upper(*a, depth)?.max(self.exact_non_nan_upper(*b, depth)?))
            }
            Op::Call(_, args) if float => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (36, [a, b]) => match (
                        self.exact_non_nan_upper(*a, depth),
                        self.exact_non_nan_upper(*b, depth),
                    ) {
                        (Some(ha), Some(hb)) => Some(ha.min(hb)),
                        (Some(ha), None) => Some(ha),
                        (None, Some(hb)) => Some(hb),
                        (None, None) => None,
                    },
                    (35, [a, b]) => {
                        Some(self.exact_non_nan_upper(*a, depth)?.max(self.exact_non_nan_upper(*b, depth)?))
                    }
                    (7, [_]) => Some(1.0),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether `v` is guaranteed finite and strictly `> 0.0` (exact).
    fn exact_pos_finite(&self, v: V, depth: u32) -> bool {
        if let Some(k) = self.float_k(v) {
            return k.is_finite() && k > 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = v else { return false };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => match *x {
                V::Inst(j) => match self.insts[j as usize].op {
                    Op::Cast(Cast::Bitcast, y) if self.type_of(y) == self.type_of(v) => {
                        self.exact_pos_finite(y, depth)
                    }
                    _ => false,
                },
                _ => false,
            },
            Op::Bin(Bin::Add, a, b) if float => {
                self.bounded_in(v, depth, true).is_some()
                    && ((self.exact_nonneg(*a, depth, true) && self.exact_pos_finite(*b, depth))
                        || (self.exact_pos_finite(*a, depth) && self.exact_nonneg(*b, depth, true)))
            }
            Op::Bin(Bin::Sub, z, x) if float && self.float_k(*z) == Some(0.0) => {
                self.exact_neg_finite(*x, depth)
            }
            Op::Select(_, a, b) if float => {
                self.exact_pos_finite(*a, depth) && self.exact_pos_finite(*b, depth)
            }
            Op::Call(_, args) if float => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else { return false };
                match (code, &args[1..]) {
                    (6, [x]) => {
                        self.exact_pos_finite(*x, depth) || self.exact_neg_finite(*x, depth)
                    }
                    (21, [x]) => self.bounded_in(*x, depth, true).is_some_and(|e| e <= 6.0),
                    (24, [x]) => self.exact_pos_finite(*x, depth),
                    (35, [a, b]) => {
                        self.bounded_in(v, depth, true).is_some()
                            && (self.exact_pos_finite(*a, depth) || self.exact_pos_finite(*b, depth))
                    }
                    (36, [a, b]) => {
                        self.exact_pos_finite(*a, depth) && self.exact_pos_finite(*b, depth)
                    }
                    (46, [a, b, c]) => {
                        self.bounded_in(v, depth, true).is_some()
                            && self.exact_pos_finite(*c, depth)
                            && ((self.strip(*a) == self.strip(*b)
                                && self.bounded_in(*a, depth, true).is_some())
                                || (self.exact_nonneg(*a, depth, true)
                                    && self.exact_nonneg(*b, depth, true)))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether `v` is guaranteed finite and strictly `< 0.0` (exact).
    fn exact_neg_finite(&self, v: V, depth: u32) -> bool {
        if let Some(k) = self.float_k(v) {
            return k.is_finite() && k < 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = v else { return false };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Bin(Bin::Sub, z, x) if float && self.float_k(*z) == Some(0.0) => {
                self.exact_pos_finite(*x, depth)
            }
            Op::Select(_, a, b) if float => {
                self.exact_neg_finite(*a, depth) && self.exact_neg_finite(*b, depth)
            }
            Op::Call(_, args) if float => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else { return false };
                match (code, &args[1..]) {
                    (35, [a, b]) => {
                        self.exact_neg_finite(*a, depth) && self.exact_neg_finite(*b, depth)
                    }
                    (36, [a, b]) => {
                        self.bounded_in(v, depth, true).is_some()
                            && (self.exact_neg_finite(*a, depth) || self.exact_neg_finite(*b, depth))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether `v` is guaranteed never `±0.0` (exact; may still be `±Inf` or `NaN`).
    fn exact_nonzero(&self, v: V, depth: u32) -> bool {
        if let Some(k) = self.float_k(v) {
            return k != 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = v else { return false };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => match *x {
                V::Inst(j) => match self.insts[j as usize].op {
                    Op::Cast(Cast::Bitcast, y) if self.type_of(y) == self.type_of(v) => {
                        self.exact_nonzero(y, depth)
                    }
                    _ => false,
                },
                _ => false,
            },
            Op::Bin(Bin::Add, a, b) if float => {
                (self.exact_nonneg(*a, depth, true) && self.exact_pos_finite(*b, depth))
                    || (self.exact_pos_finite(*a, depth) && self.exact_nonneg(*b, depth, true))
                    || (self.exact_neg_finite(*a, depth) && self.exact_neg_finite(*b, depth))
            }
            Op::Bin(Bin::Sub, z, x) if float && self.float_k(*z) == Some(0.0) => {
                self.exact_nonzero(*x, depth)
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                self.float_k(*a).is_some_and(|k| {
                    k.is_finite()
                        && ((k.abs() >= 4.0 && self.bounded_in(*b, depth, true).is_some())
                            || (k.abs() >= 1.0 && self.bounded_in(*b, depth, true).is_some_and(|e| e <= 125.0)))
                })
            }
            Op::Select(_, a, b) if float => {
                self.exact_nonzero(*a, depth) && self.exact_nonzero(*b, depth)
            }
            Op::Call(_, args) if float => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else { return false };
                match (code, &args[1..]) {
                    (6, [x]) => self.exact_nonzero(*x, depth),
                    (21, [x]) => self.bounded_in(*x, depth, true).is_some_and(|e| e <= 6.0),
                    (24, [x]) => self.exact_pos_finite(*x, depth),
                    // For any finite `x`: `x > 0` gives `rsqrt(x) > 2^-64` (strictly
                    // normal even under FTZ), `x == ±0` gives `±inf != 0`, and `x < 0`
                    // gives `NaN` (`NaN OEQ 0.0` is false). Only `x == +inf` yields `0.0`.
                    (25, [x]) => self.bounded_in(*x, depth, true).is_some(),
                    (35, [a, b]) => {
                        self.exact_pos_finite(*a, depth) || self.exact_pos_finite(*b, depth)
                    }
                    (36, [a, b]) => {
                        self.exact_neg_finite(*a, depth) || self.exact_neg_finite(*b, depth)
                    }
                    (46, [a, b, c]) => {
                        self.exact_pos_finite(*c, depth)
                            && ((self.strip(*a) == self.strip(*b)
                                && self.bounded_in(*a, depth, true).is_some())
                                || (self.exact_nonneg(*a, depth, true)
                                    && self.exact_nonneg(*b, depth, true)))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// A legacy product's select ([`Module::legacy`]),
    /// `select(a == 0 || b == 0, 0, a * b)` or RDNA's
    /// `select(FMin(FAbs(a), FAbs(b)) == 0, 0, a * b)`, now that every join is
    /// known: the product where both factors are finite (or neither zero check
    /// is needed), a test of `a` alone where `b` is finite or `b != 0` (if `a`
    /// is 0 the product is 0 whatever `b` is; if not, `a * b` is the legacy
    /// product, an infinity or no number of `b` included), and likewise of `b`.
    /// Finite is [`Module::bounded_late`], and with [`Module::finite_reads`]
    /// also [`Module::finite_data`].
    ///
    /// Returns `(replacement, new_cond_inst)`: if `replacement` is `Some(v)`,
    /// `i` simplifies to `v`; if `new_cond_inst` is `Some(cmp_id)`, a fresh
    /// single-factor `fcmp oeq` instruction was appended to `self.insts` and
    /// must be inserted right before `i` in its block.
    fn legacy_product(&mut self, i: u32, facts: &Facts, changed: &mut bool) -> (Option<V>, Option<u32>) {
        let Op::Select(cond, zero, m) = self.insts[i as usize].op else { return (None, None) };
        if self.float_k(zero) != Some(0.0) {
            return (None, None);
        }
        let V::Inst(mi) = m else { return (None, None) };
        let Op::Bin(Bin::Mul, a, b) = self.insts[mi as usize].op else { return (None, None) };
        let strip_sign = |s: &Self, mut v: V| -> V {
            loop {
                v = s.strip(v);
                if let V::Inst(vi) = v {
                    match &s.insts[vi as usize].op {
                        Op::Bin(Bin::Sub, z, x) if s.float_k(*z) == Some(0.0) => {
                            v = *x;
                            continue;
                        }
                        Op::Call(_, args)
                            if args.len() == 2
                                && s.int_k(args[0]).is_some_and(|(_, code)| code == 6) =>
                        {
                            v = args[1];
                            continue;
                        }
                        _ => {}
                    }
                }
                return v;
            }
        };
        let is_fabs_of = |s: &Self, v: V, x: V| -> bool {
            if strip_sign(s, v) == strip_sign(s, x) {
                return true;
            }
            if let (Some(kv), Some(kx)) = (s.float_k(v), s.float_k(x)) {
                return kv == kx.abs();
            }
            false
        };
        let test_of = |s: &Self, c: V, x: V| match c {
            V::Inst(ci) => matches!(s.insts[ci as usize].op,
                Op::Cmp(p, y, k) if p == pred::OEQ && s.float_k(k) == Some(0.0)
                    && is_fabs_of(s, y, x)),
            _ => false,
        };
        let is_fmin_pair = |s: &Self, c: V| -> bool {
            let V::Inst(ci) = c else { return false };
            let Op::Cmp(p, mn, k) = s.insts[ci as usize].op else { return false };
            if p != pred::OEQ || s.float_k(k) != Some(0.0) {
                return false;
            }
            let V::Inst(mni) = mn else { return false };
            let Op::Call(_, args) = &s.insts[mni as usize].op else { return false };
            if args.len() != 3 || !s.int_k(args[0]).is_some_and(|(_, code)| code == 36) {
                return false;
            }
            let (u, w) = (args[1], args[2]);
            (is_fabs_of(s, u, a) && is_fabs_of(s, w, b))
                || (is_fabs_of(s, u, b) && is_fabs_of(s, w, a))
        };
        enum Form {
            Or(V, V),
            FMin(Ty),
            SingleA,
            SingleB,
        }
        let form = match cond {
            V::Inst(ci) => match self.insts[ci as usize].op {
                Op::Bin(Bin::Or, x, y) if test_of(self, x, a) && test_of(self, y, b) => Form::Or(x, y),
                Op::Bin(Bin::Or, x, y) if test_of(self, x, b) && test_of(self, y, a) => Form::Or(y, x),
                _ if is_fmin_pair(self, cond) => Form::FMin(self.insts[ci as usize].ty),
                _ if test_of(self, cond, a) => Form::SingleA,
                _ if test_of(self, cond, b) => Form::SingleB,
                _ => return (None, None),
            },
            _ => return (None, None),
        };
        if strip_sign(self, a) == strip_sign(self, b) {
            LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
            let fm = self.fast_math;
            if fm != 0 && !self.insts[mi as usize].precise {
                self.set_flags(m, fm);
            }
            return (Some(m), None);
        }
        if self.finite_reads && self.nonfinite_cache.is_none() {
            self.nonfinite_cache = Some(self.nonfinite_and_nan());
        }
        let nf = self.nonfinite_cache.as_ref().map_or(&[][..], |c| c.0.as_slice());
        let may_inf = self.nonfinite_cache.as_ref().map_or(&[][..], |c| c.2.as_slice());
        let finite = |x: V| {
            self.bounded_late(x)
                || (self.finite_reads
                    && (self.finite_data(x, nf)
                        || (!facts.finite_f.is_empty()
                            && facts.finite_f.contains(&self.strip(x)))))
        };
        let nonzero_data = |x: V| -> bool {
            if self.floor(x, nf).is_some_and(|f| f > 0.0)
                || self.ceiling(x, nf).is_some_and(|c| c < 0.0)
            {
                return true;
            }
            // `Rsqrt(s) == 0.0` only when `s == +inf` (`Rsqrt(NaN) == NaN`,
            // and `fcmp oeq NaN, 0.0` is false), so `non_inf_data` suffices.
            let is_finite_rsqrt = |u: V| -> bool {
                if let V::Inst(j) = self.strip_sign(u)
                    && let Op::Call(_, args) = &self.insts[j as usize].op
                    && args.len() == 2
                    && self.int_k(args[0]).is_some_and(|k| k.1 == 25)
                {
                    return self.non_inf_data(args[1], nf, may_inf);
                }
                false
            };
            let is_ge1 = |u: V| -> bool {
                if let Some(k) = self.float_k(u) {
                    return k.is_finite() && k.abs() >= 1.0;
                }
                if let V::Inst(j) = self.strip(u)
                    && let Op::Select(_, ta, fb) = self.insts[j as usize].op
                    && self.float_k(ta).is_some_and(|k| k.is_finite() && k.abs() >= 1.0)
                    && self.float_k(fb).is_some_and(|k| k.is_finite() && k.abs() >= 1.0)
                {
                    return true;
                }
                false
            };
            if is_finite_rsqrt(x) {
                return true;
            }
            if let V::Inst(j) = self.strip_sign(x) {
                match &self.insts[j as usize].op {
                    Op::Call(_, args)
                        if args.len() == 2
                            && self.int_k(args[0]) == Some((32, 21))
                            && self.floor(args[1], nf).is_some_and(|f| f >= -125.0) =>
                    {
                        true
                    }
                    Op::Bin(Bin::Mul, u, v) => {
                        (is_finite_rsqrt(*u) && is_ge1(*v)) || (is_finite_rsqrt(*v) && is_ge1(*u))
                    }
                    Op::Bin(Bin::SDiv | Bin::UDiv, num, den) => {
                        self.float_k(*num).is_some_and(|k| k.is_finite() && k.abs() >= 4.0)
                            && self.non_inf_data(*den, nf, may_inf)
                    }
                    _ => false,
                }
            } else {
                false
            }
        };
        let nonzero = |x: V| {
            self.exact_nonzero(x, 8)
                || (!facts.nonzero_f.is_empty() && facts.nonzero_f.contains(&self.strip(x)))
                || (self.finite_reads && nonzero_data(x))
        };
        let (fa, fb) = (finite(a), finite(b));
        let need_a = !fb && !nonzero(a);
        let need_b = !fa && !nonzero(b);
        if !need_a && !need_b {
            LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
            let fm = self.fast_math;
            if fm != 0 && !self.insts[mi as usize].precise {
                self.set_flags(m, fm);
            }
            return (Some(m), None);
        }
        match (need_a, need_b, form) {
            (true, false, Form::Or(t, _)) | (false, true, Form::Or(_, t)) => {
                self.insts[i as usize].op = Op::Select(t, zero, m);
                *changed = true;
                (None, None)
            }
            (true, false, Form::FMin(i1_ty)) => {
                let cmp_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty: i1_ty,
                    op: Op::Cmp(pred::OEQ, a, zero),
                    flags: 0,
                    precise: false,
                });
                if let Some((nf, mn, mi)) = &mut self.nonfinite_cache {
                    nf.push(false);
                    mn.push(false);
                    mi.push(false);
                }
                self.insts[i as usize].op = Op::Select(V::Inst(cmp_id), zero, m);
                *changed = true;
                (None, Some(cmp_id))
            }
            (false, true, Form::FMin(i1_ty)) => {
                let cmp_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty: i1_ty,
                    op: Op::Cmp(pred::OEQ, b, zero),
                    flags: 0,
                    precise: false,
                });
                if let Some((nf, mn, mi)) = &mut self.nonfinite_cache {
                    nf.push(false);
                    mn.push(false);
                    mi.push(false);
                }
                self.insts[i as usize].op = Op::Select(V::Inst(cmp_id), zero, m);
                *changed = true;
                (None, Some(cmp_id))
            }
            _ => (None, None),
        }
    }

    /// [`Module::bounded`], through joins whose values are all bounded (none
    /// of a loop: a join met again on the way is no bound).
    pub fn bounded_late(&self, v: V) -> bool {
        self.bounded_in(v, 12, true).is_some()
    }

    /// Whether the 32-bit value `v` (a float, or an integer whose bits are
    /// read as one) is a number and not an infinity when everything the
    /// program reads is: what memory, constants and inputs hold, and what
    /// other lanes send, is taken to be finite, and so are sums and products
    /// of finite values (no overflow). Only what the program makes itself can
    /// be an infinity or no number: a quotient, a reciprocal square root, a
    /// logarithm or a square root of what may be 0 or below, a power, the
    /// registers it keeps in arrays. A saturation and a clamp between two
    /// constants are numbers whatever they are given; a component times the
    /// reciprocal length of its vector is taken to be one (no underflow: the
    /// length is 0 only where the component is, and the legacy product is 0).
    /// 16-bit arithmetic is as finite as what it is given (no overflow).
    /// (`VICTORY_LEGACY_MUL=data`, an approximation; [`Module::bounded`] is
    /// the exact test.) `nonfinite`: [`Module::nonfinite`].
    pub fn finite_data(&self, v: V, nonfinite: &[bool]) -> bool {
        match v {
            V::Inst(i) => !nonfinite.get(i as usize).copied().unwrap_or(true),
            V::Const(_) => self.const_finite(v),
            _ => false,
        }
    }

    /// A constant's value, or its bits read as a float, is finite.
    fn const_finite(&self, v: V) -> bool {
        if let Some(k) = self.float_k(v) {
            return k.is_finite();
        }
        if let V::Const(i) = v
            && let Const::Half(bits) = self.consts[i as usize].1
        {
            return (bits & 0x7C00) != 0x7C00;
        }
        self.int_k(v).is_some_and(|(bits, x)| bits != 32 || f32::from_bits(x as u32).is_finite())
    }

    /// A constant's value, or its bits read as a float, is not NaN (`±inf` allowed).
    fn const_non_nan(&self, v: V) -> bool {
        if let Some(k) = self.float_k(v) {
            return !k.is_nan();
        }
        if let V::Const(i) = v
            && let Const::Half(bits) = self.consts[i as usize].1
        {
            return (bits & 0x7C00) != 0x7C00 || (bits & 0x03FF) == 0;
        }
        self.int_k(v).is_some_and(|(bits, x)| bits != 32 || !f32::from_bits(x as u32).is_nan())
    }

    /// Whether `v` is guaranteed never NaN in [`Module::finite_data`]'s model
    /// (`±inf` allowed). `mn` is the coupled `may_be_nan` fixpoint bitvector
    /// (empty slice falls back to [`Module::finite_data`]).
    fn non_nan_data(&self, v: V, nf: &[bool], mn: &[bool]) -> bool {
        if self.finite_data(v, nf) {
            return true;
        }
        match v {
            V::Inst(i) => !mn.get(i as usize).copied().unwrap_or(true),
            V::Const(_) => self.const_non_nan(v),
            _ => false,
        }
    }

    /// Per instruction: whether its value may be an infinity or no number in
    /// [`Module::finite_data`]'s sense. Coupled with a parallel `may_be_nan`
    /// fixpoint (values like `1.0 / finite` and `lightPos - worldPos` may be
    /// `±inf` without ever being `NaN`, allowing `normalised()` and
    /// `non_nan_floor()` to prove downstream `normalize()` and `rsqrt(eps + s²)`
    /// strictly finite). Both flags start optimistic (`false`) and increase
    /// monotonically to their least fixed point. Joins must be complete.
    pub fn nonfinite(&self) -> Vec<bool> {
        self.nonfinite_and_nan().0
    }

    /// Collects values proven strictly finite by float comparison `(eff_p, a, b)`
    /// holding true via upper/lower finite sandwiching: e.g. `a > b` (ordered,
    /// or both non-NaN) with `a <= U` and `b >= L` implies `L <= b < a <= U`,
    /// so `a`, `b`, and any lower-bounded argument of `b = FMax(..)` (or
    /// upper-bounded argument of `a = FMin(..)`) are strictly finite.
    fn dom_cmp_proves_finite(
        &self,
        eff_p: u8,
        a: V,
        b: V,
        nf: &[bool],
        mn: &[bool],
        out: &mut Vec<V>,
    ) {
        let ordered = (eff_p & 8) == 0
            || (self.non_nan_data(a, nf, mn) && self.non_nan_data(b, nf, mn));
        if !ordered {
            return;
        }
        let mut push_inst = |v: V| {
            self.propagate_proven_finite(v, out, 3);
        };
        let gt = (eff_p & 2) != 0;
        let lt = (eff_p & 4) != 0;
        let eq = (eff_p & 1) != 0;
        let check_sandwich = |hi_v: V, lo_v: V, push: &mut dyn FnMut(V)| {
            if self.has_finite_upper(hi_v, nf, mn, 24) && self.has_finite_lower(lo_v, nf, mn, 24) {
                push(hi_v);
                push(lo_v);
                // If `lo_v = FMax(u, w)`, any non-NaN lower-bounded arg `y`
                // satisfies `L_y <= y <= FMax(u, w) <= hi_v <= U`.
                if let V::Inst(li) = self.strip(lo_v)
                    && let Op::Call(_, args) = &self.insts[li as usize].op
                    && args.len() == 3
                    && self.int_k(args[0]) == Some((32, 35))
                {
                    for &arg in &[args[1], args[2]] {
                        if self.has_finite_lower(arg, nf, mn, 24) {
                            push(arg);
                        }
                    }
                }
                // Symmetrically, if `hi_v = FMin(u, w)`, any non-NaN
                // upper-bounded arg `y` satisfies `L <= lo_v <= FMin(u, w) <= y <= U_y`.
                if let V::Inst(hi) = self.strip(hi_v)
                    && let Op::Call(_, args) = &self.insts[hi as usize].op
                    && args.len() == 3
                    && self.int_k(args[0]) == Some((32, 36))
                {
                    for &arg in &[args[1], args[2]] {
                        if self.has_finite_upper(arg, nf, mn, 24) {
                            push(arg);
                        }
                    }
                }
            }
        };
        if gt && !lt {
            check_sandwich(a, b, &mut push_inst);
        } else if lt && !gt {
            check_sandwich(b, a, &mut push_inst);
        } else if eq && !gt && !lt {
            check_sandwich(a, b, &mut push_inst);
            check_sandwich(b, a, &mut push_inst);
        }
    }

    pub(super) fn nonfinite_and_nan(&self) -> (Vec<bool>, Vec<bool>, Vec<bool>) {
        let mut nf = vec![false; self.insts.len()];
        let mut mn = vec![false; self.insts.len()];
        let mut mi = vec![false; self.insts.len()];
        // Collect single-predecessor float-compare branch edges only when the
        // module actually branches on a float comparison.
        let has_float_branch = self.blocks.iter().any(|blk| {
            matches!(blk.term, Some(Term::CondBr(V::Inst(_), t, f)) if t != f)
                && matches!(blk.term, Some(Term::CondBr(c, _, _)) if {
                    let mut conj = Vec::new();
                    self.collect_cond_conjuncts(c, true, &mut conj, 3);
                    conj.iter().any(|&(cv, _)| {
                        matches!(cv, V::Inst(ci) if matches!(self.insts[ci as usize].op, Op::Cmp(p, _, _) if p <= pred::TRUE))
                    })
                })
        });
        let (blk_of, dom_edges, has_dom_edge) = if has_float_branch && !self.blocks.is_empty() {
            let n = self.blocks.len();
            let tree = self.dominator_tree();
            let mut blk_of = vec![usize::MAX; self.insts.len()];
            let mut edge_cmps: Vec<Vec<(u8, V, V)>> = vec![Vec::new(); n];
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    blk_of[p as usize] = b;
                }
                for &id in &self.blocks[b].body {
                    blk_of[id as usize] = b;
                }
                if let [pred_b] = tree.preds[b][..]
                    && let Some(Term::CondBr(c, t, f)) = self.blocks[pred_b].term
                    && t != f
                {
                    let mut conj = Vec::new();
                    self.collect_cond_conjuncts(c, b == t, &mut conj, 4);
                    for (cv, tk) in conj {
                        if let V::Inst(ci) = cv
                            && let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op
                            && p <= pred::TRUE
                        {
                            let eff_p = if tk { p } else { p ^ 0x0F };
                            if eff_p != pred::FALSE && eff_p != pred::TRUE {
                                edge_cmps[b].push((eff_p, lhs, rhs));
                            }
                        }
                    }
                }
            }
            // Propagate edge_cmps down the dominator tree (small list per block).
            let mut dom_edges: Vec<Vec<(u8, V, V)>> = vec![Vec::new(); n];
            let mut any_edge = false;
            for &b in &tree.order {
                let mut edges = if b > 0 && tree.idom[b] < n {
                    dom_edges[tree.idom[b]].clone()
                } else {
                    Vec::new()
                };
                if !edge_cmps[b].is_empty() {
                    edges.extend_from_slice(&edge_cmps[b]);
                    any_edge = true;
                }
                dom_edges[b] = edges;
            }
            if any_edge {
                (blk_of, dom_edges, true)
            } else {
                (Vec::new(), Vec::new(), false)
            }
        } else {
            (Vec::new(), Vec::new(), false)
        };
        let mut dom_fin: Vec<Vec<V>> = if has_dom_edge {
            vec![Vec::new(); self.blocks.len()]
        } else {
            Vec::new()
        };
        let mut dom_nonneg: Vec<Vec<V>> = if has_dom_edge {
            vec![Vec::new(); self.blocks.len()]
        } else {
            Vec::new()
        };
        let mut dom_pos: Vec<Vec<V>> = if has_dom_edge {
            vec![Vec::new(); self.blocks.len()]
        } else {
            Vec::new()
        };
        let mut live_insts: Vec<usize> = Vec::with_capacity(self.insts.len());
        for blk in &self.blocks {
            for &id in blk.phis.iter().chain(&blk.body) {
                live_insts.push(id as usize);
            }
        }
        loop {
            if has_dom_edge {
                for (b, edges) in dom_edges.iter().enumerate() {
                    dom_fin[b].clear();
                    dom_nonneg[b].clear();
                    dom_pos[b].clear();
                    if !edges.is_empty() {
                        self.cmps_prove_finite(edges, &nf, &mn, &mi, &mut dom_fin[b]);
                    }
                    for &(eff_p, a, b_op) in edges {
                        let norm = if let Some(k) = self.float_k(b_op) {
                            Some((a, k, eff_p))
                        } else if let Some(k) = self.float_k(a) {
                            let sw = (eff_p & 9) | ((eff_p & 2) << 1) | ((eff_p & 4) >> 1);
                            Some((b_op, k, sw))
                        } else {
                            None
                        };
                        if let Some((var, k, p_norm)) = norm
                            && k.is_finite()
                            && ((p_norm & 8) == 0 || self.non_nan_data(var, &nf, &mn))
                        {
                            let gt = (p_norm & 2) != 0;
                            let lt = (p_norm & 4) != 0;
                            let eq = (p_norm & 1) != 0;
                            let sv = self.strip(var);
                            if matches!(sv, V::Inst(_)) {
                                if ((gt && !lt && k >= 0.0) || (eq && !gt && !lt && k >= 0.0))
                                    && !dom_nonneg[b].contains(&sv)
                                {
                                    dom_nonneg[b].push(sv);
                                }
                                if ((gt && !lt && ((!eq && k >= 0.0) || (eq && k > 0.0)))
                                    || (eq && !gt && !lt && k > 0.0))
                                    && !dom_pos[b].contains(&sv)
                                {
                                    dom_pos[b].push(sv);
                                }
                            }
                        }
                    }
                }
            }
            let mut changed = false;
            for &i in &live_insts {
                let b = if has_dom_edge { blk_of[i] } else { usize::MAX };
                if !nf[i] && self.may_be_nonfinite(i, &nf, &mn, &mi, &dom_fin, &dom_nonneg, &dom_pos, b) {
                    nf[i] = true;
                    changed = true;
                }
                if !mn[i] && nf[i] && self.may_be_nan(i, &nf, &mn, &dom_fin, &dom_nonneg, b) {
                    mn[i] = true;
                    changed = true;
                }
                if !mi[i] && nf[i] && self.may_be_inf(i, &nf, &mn, &mi, &dom_fin, b) {
                    mi[i] = true;
                    changed = true;
                }
            }
            if !changed {
                return (nf, mn, mi);
            }
        }
    }

    fn may_be_nan(
        &self,
        i: usize,
        nf: &[bool],
        mn: &[bool],
        dom_fin: &[Vec<V>],
        dom_nonneg: &[Vec<V>],
        blk: usize,
    ) -> bool {
        let inst = &self.insts[i];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let half = matches!(self.types[inst.ty.0 as usize], TypeDef::Half);
        let local_fin: &[V] = dom_fin.get(blk).map_or(&[], Vec::as_slice);
        let local_nn: &[V] = dom_nonneg.get(blk).map_or(&[], Vec::as_slice);
        let fin = |x: V| {
            self.finite_data(x, nf)
                || (!local_fin.is_empty() && local_fin.contains(&self.strip(x)))
        };
        let ok = |x: V| {
            self.non_nan_data(x, nf, mn)
                || (!local_fin.is_empty() && local_fin.contains(&self.strip(x)))
        };
        let nz_fin = |x: V| {
            fin(x)
                && (self.float_k(x).is_some_and(|k| k != 0.0 && k.is_finite())
                    || self.floor(x, nf).is_some_and(|f| f > 0.0)
                    || self.ceiling(x, nf).is_some_and(|c| c < 0.0))
        };
        let nz_ok = |x: V| {
            ok(x)
                && (self.float_k(x).is_some_and(|k| k != 0.0 && k.is_finite())
                    || self.non_nan_floor(x, nf, mn, 6).is_some_and(|f| f > 0.0)
                    || self.exp_arg_bounded_above(x, nf, mn, 6).is_some_and(|c| c < 0.0))
        };
        match &inst.op {
            Op::Cast(Cast::Bitcast | Cast::FpExt | Cast::FpTrunc, x) => !ok(*x),
            Op::Cast(_, _) => false,
            Op::Bin(Bin::Add, a, b) if float || half => {
                !((fin(*a) && ok(*b))
                    || (ok(*a) && fin(*b))
                    || (self.non_nan_floor(*a, nf, mn, 6).is_some()
                        && self.non_nan_floor(*b, nf, mn, 6).is_some())
                    || (self.exp_arg_bounded_above(*a, nf, mn, 6).is_some()
                        && self.exp_arg_bounded_above(*b, nf, mn, 6).is_some()))
            }
            Op::Bin(Bin::Sub, a, b) if float || half => {
                !((fin(*a) && ok(*b))
                    || (ok(*a) && fin(*b))
                    || (self.non_nan_floor(*a, nf, mn, 6).is_some()
                        && self.exp_arg_bounded_above(*b, nf, mn, 6).is_some())
                    || (self.exp_arg_bounded_above(*a, nf, mn, 6).is_some()
                        && self.non_nan_floor(*b, nf, mn, 6).is_some()))
            }
            Op::Bin(Bin::Mul, a, b) if float || half => {
                !((fin(*a) && fin(*b))
                    || (self.strip_sign(*a) == self.strip_sign(*b) && ok(*a))
                    || (ok(*a)
                        && ok(*b)
                        && (fin(*a) || nz_ok(*b))
                        && (fin(*b) || nz_ok(*a))))
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                !((nz_fin(*a) && ok(*b))
                    || (fin(*a) && nz_ok(*b))
                    || (ok(*a) && nz_fin(*b)))
            }
            Op::Bin(_, _, _) if float || half => true,
            Op::Bin(Bin::Xor, a, b) => match (self.int_k(*a), self.int_k(*b)) {
                (_, Some((32, 0x8000_0000))) => !ok(*a),
                (Some((32, 0x8000_0000)), _) => !ok(*b),
                _ => !self.f32_bits_finite(i),
            },
            Op::Bin(Bin::And, a, b) => {
                if self.f32_bits_finite(i) {
                    false
                } else {
                    match (self.int_k(*a), self.int_k(*b)) {
                        (_, Some((32, 0x7FFF_FFFF))) => !ok(*a),
                        (Some((32, 0x7FFF_FFFF)), _) => !ok(*b),
                        _ => true,
                    }
                }
            }
            Op::Bin(Bin::Or, a, b) => {
                if self.f32_bits_finite(i) {
                    false
                } else {
                    match (self.int_k(*a), self.int_k(*b)) {
                        (_, Some((32, 0x8000_0000))) => !ok(*a),
                        (Some((32, 0x8000_0000)), _) => !ok(*b),
                        _ => true,
                    }
                }
            }
            Op::Bin(_, _, _) => false,
            // Legacy guarded product: `0.0 * (±inf) == 0.0`, so never NaN when
            // both multiplicands are non-NaN.
            Op::Select(_, zero, m)
                if self.legacy.contains(&(i as u32)) && self.float_k(*zero) == Some(0.0) =>
            {
                match *m {
                    V::Inst(mi) => match self.insts[mi as usize].op {
                        Op::Bin(Bin::Mul, p, q) => !(ok(p) && ok(q)),
                        _ => !ok(*m),
                    },
                    _ => !ok(*m),
                }
            }
            Op::Select(cond, a, b) => {
                let (oa, ob) = (ok(*a), ok(*b));
                !((oa && ob)
                    || (!oa && ob && self.select_branch_non_nan(*cond, true, *a, nf, mn))
                    || (oa && !ob && self.select_branch_non_nan(*cond, false, *b, nf, mn)))
            }
            Op::Phi(incoming) => {
                incoming.is_empty()
                    || incoming.iter().any(|&(x, from)| {
                        !self.non_nan_data(x, nf, mn)
                            && !dom_fin.get(from).is_some_and(|lf| lf.contains(&self.strip(x)))
                    })
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return true;
                };
                match (code, &args[1..]) {
                    (4 | 81 | 137 | 89 | 90 | 91 | 7, _) => false,
                    (114 | 115 | 116 | 117 | 118 | 119 | 121 | 122 | 123 | 125 | 126 | 130 | 131, [x, ..]) => !ok(*x),
                    // `FAbs`, `Exp2`, and roundings map `±inf` to `±inf`/`0.0`, never NaN.
                    (6 | 21 | 26..=29, [x]) => !ok(*x),
                    // `Log2`, `Sqrt`, `Rsqrt` are non-NaN on `[0.0, +inf]` (including `±0.0`).
                    (23..=25, [x]) => {
                        !(self.non_nan_floor(*x, nf, mn, 6).is_some_and(|lo| lo >= 0.0)
                            || (!local_nn.is_empty() && local_nn.contains(&self.strip(*x))))
                    }
                    // DXIL `FMax`/`FMin` return the non-NaN operand if either is non-NaN.
                    (35 | 36, [a, b]) => !ok(*a) && !ok(*b),
                    (46, [a, b, c]) => {
                        let non_nan_fma = (fin(*a) && fin(*b) && ok(*c))
                            || (self.strip(*a) == self.strip(*b)
                                && ok(*a)
                                && self.non_nan_floor(*c, nf, mn, 6).is_some())
                            || (fin(*c)
                                && ok(*a)
                                && ok(*b)
                                && (self.strip_sign(*a) == self.strip_sign(*b)
                                    || ((fin(*a) || nz_ok(*b)) && (fin(*b) || nz_ok(*a)))));
                        !non_nan_fma
                    }
                    _ => float || half,
                }
            }
            _ => float || half,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn may_be_nonfinite(
        &self,
        i: usize,
        nf: &[bool],
        mn: &[bool],
        mi: &[bool],
        dom_fin: &[Vec<V>],
        dom_nonneg: &[Vec<V>],
        dom_pos: &[Vec<V>],
        blk: usize,
    ) -> bool {
        let inst = &self.insts[i];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let half = matches!(self.types[inst.ty.0 as usize], TypeDef::Half);
        let local_fin: &[V] = dom_fin.get(blk).map_or(&[], Vec::as_slice);
        let local_nn: &[V] = dom_nonneg.get(blk).map_or(&[], Vec::as_slice);
        let local_pos: &[V] = dom_pos.get(blk).map_or(&[], Vec::as_slice);
        let bad = |x: V| {
            !self.finite_data(x, nf)
                && (local_fin.is_empty() || !local_fin.contains(&self.strip(x)))
        };
        match &inst.op {
            Op::Cast(Cast::Bitcast | Cast::FpExt, x) => bad(*x),
            // Narrowing `f32 -> half` is finite whenever `|x| <= 65504.0`
            // (max finite IEEE-754 half; `bounded_in < 16.0` implies `|x| <= 2^15 = 32768`).
            Op::Cast(Cast::FpTrunc, x) => {
                !(self.finite_data(*x, nf)
                    && (self.bounded_in(*x, 6, true).is_some_and(|e| e < 16.0)
                        || (self.floor(*x, nf).is_some_and(|lo| lo >= -65504.0)
                            && self.ceiling(*x, nf).is_some_and(|hi| hi <= 65504.0))))
            }
            // Integers made from floats or other integers, and floats from
            // integers.
            Op::Cast(_, _) => false,
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if half => bad(*a) || bad(*b),
            Op::Bin(_, _, _) if half => true,
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                // A quotient of a finite number by a non-zero finite constant,
                // a finite value strictly above/below 0, or a non-NaN value
                // bounded away from 0 (allowing `+-inf`, since `a / +-inf == 0`)
                // when `|a| / bound` is finite.
                let num_abs_le = |denom_mag: f32| -> bool {
                    if let Some(ka) = self.float_k(*a) {
                        return ka.is_finite() && (ka.abs() / denom_mag).is_finite();
                    }
                    self.ceiling(*a, nf)
                        .zip(self.floor(*a, nf))
                        .is_some_and(|(hi, lo)| (hi.abs().max(lo.abs()) / denom_mag).is_finite())
                };
                let by = self.float_k(*b).is_some_and(|k| k != 0.0 && k.is_finite())
                    || self.floor(*b, nf).is_some_and(|f| f > 0.0)
                    || self.ceiling(*b, nf).is_some_and(|c| c < 0.0)
                    || self.non_nan_floor(*b, nf, mn, 6).is_some_and(|f| f > 0.0 && num_abs_le(f))
                    || self.exp_arg_bounded_above(*b, nf, mn, 6).is_some_and(|c| c < 0.0 && num_abs_le(-c))
                    || self.select_denom_nonzero(*b, nf)
                    || self.nonzero_same_sign_offset(*b, nf)
                    || self.nonzero_fminmax_clamp(*b);
                !by || bad(*a)
            }
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if float => bad(*a) || bad(*b),
            Op::Bin(_, _, _) if float => true,
            // A sign or magnitude taken with a mask keeps an infinity, unless
            // bit-level analysis proves at least one f32 exponent bit is 0.
            Op::Bin(Bin::And | Bin::Or | Bin::Xor, a, b) => {
                if self.f32_bits_finite(i) {
                    false
                } else {
                    match (self.int_k(*a), self.int_k(*b)) {
                        (_, Some(_)) => bad(*a),
                        (Some(_), _) => bad(*b),
                        _ => bad(*a) || bad(*b),
                    }
                }
            }
            // Other integer arithmetic: the bits of a number it computes.
            Op::Bin(_, _, _) => false,
            // A legacy product of a component and the reciprocal length of
            // its vector (a normalisation): the length is 0 only where every
            // component is (no underflow), and then the product is 0. Also
            // recognizes shared-guard hoisted `select(valid, c * rsqrt(dot), 0.0)`
            // where `valid` proves `0 < dot <= f32::MAX`.
            Op::Select(cond, a, b)
                if (self.legacy.contains(&(i as u32))
                    && self.float_k(*a) == Some(0.0)
                    && self.normalised(*b, nf, mn))
                    || (self.float_k(*b) == Some(0.0)
                        && self.normalised(*a, nf, mn)
                        && self.valid_norm_guard(*cond, *a, nf, mn)) =>
            {
                false
            }
            Op::Select(cond, a, b) => {
                let (ba, bb) = (bad(*a), bad(*b));
                !((!ba && !bb)
                    || (ba && !bb && self.select_branch_guarded(*cond, true, *a, nf, mn, mi))
                    || (!ba && bb && self.select_branch_guarded(*cond, false, *b, nf, mn, mi)))
            }
            Op::Phi(incoming) => {
                incoming.is_empty()
                    || incoming.iter().any(|&(x, from)| {
                        !self.finite_data(x, nf)
                            && !dom_fin.get(from).is_some_and(|lf| lf.contains(&self.strip(x)))
                    })
            }
            Op::Extract(x, _) => {
                let read = match *x {
                    V::Inst(j) => matches!(&self.insts[j as usize].op, Op::Call(_, args)
                        if args.first().and_then(|a| self.int_k(*a)).is_some_and(|(_, code)| reads_data(code))),
                    _ => false,
                };
                float && !read
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else { return true };
                match (code, &args[1..]) {
                    // Inputs and values of other lanes.
                    (4 | 81 | 137 | 89 | 90 | 91, _) => false,
                    (114 | 115 | 116 | 117 | 118 | 119 | 121 | 122 | 123 | 125 | 126, [x, ..]) => bad(*x),
                    // A saturation is a number whatever it is given (no number
                    // gives 0), and so is a clamp between two constants or two
                    // finite runtime values (`FMin(hi, FMax(lo, x))` /
                    // `FMax(lo, FMin(hi, x))`).
                    (7, [_]) => false,
                    (35 | 36, [_, _]) if self.bounded(V::Inst(i as u32), 2).is_some() => false,
                    (36, [a, b])
                        if (!bad(*a) && self.has_finite_lower(*b, nf, mn, 4))
                            || (!bad(*b) && self.has_finite_lower(*a, nf, mn, 4)) =>
                    {
                        false
                    }
                    (35, [a, b])
                        if (!bad(*a) && self.has_finite_upper(*b, nf, mn, 4))
                            || (!bad(*b) && self.has_finite_upper(*a, nf, mn, 4)) =>
                    {
                        false
                    }
                    // Absolute value, fraction, roundings, cosine and sine.
                    (6 | 22 | 26..=29 | 12 | 13, [x]) => bad(*x),
                    (35 | 36, [a, b]) => bad(*a) || bad(*b),
                    (46, [a, b, c]) => bad(*a) || bad(*b) || bad(*c),
                    // A square root of a value not below 0; a reciprocal
                    // square root and a logarithm of one kept above 0
                    // (`rsqrt(max(x, 1e-6))`, the normalisations); `exp2` of a
                    // bounded exponent (`<= 64`, never overflows `f32`) or
                    // `pow(sat, pos_exp)` (`exp2(log2([0, 1]) * pos_exp)`).
                    (21, [x]) => {
                        let ok = self.bounded_in(*x, 6, true).is_some_and(|e| e <= 6.0)
                            || (self.finite_data(*x, nf) && self.ceiling(*x, nf).is_some_and(|hi| hi <= 64.0))
                            || self.exp_arg_bounded_above(*x, nf, mn, 8).is_some_and(|hi| hi <= 64.0)
                            || self.pow_exp_finite(*x, nf);
                        !ok
                    }
                    (24, [x]) => {
                        !(self.floor(*x, nf).is_some_and(|f| f >= 0.0)
                            || (!bad(*x) && !local_nn.is_empty() && local_nn.contains(&self.strip(*x))))
                    }
                    (23, [x]) => {
                        !(self.floor(*x, nf).is_some_and(|f| f > 0.0)
                            || (!bad(*x) && !local_pos.is_empty() && local_pos.contains(&self.strip(*x))))
                    }
                    // `rsqrt(+inf) == 0.0` is finite, so any non-NaN lower bound `> 0`
                    // guarantees a finite result even if `x` can reach `+inf`.
                    (25, [x]) => {
                        !(self.non_nan_floor(*x, nf, mn, 6).is_some_and(|f| f > 0.0)
                            || (!local_pos.is_empty() && local_pos.contains(&self.strip(*x))))
                    }
                    // Dot products (`dot2`/`dot3`/`dot4`/`fdot2`) and derivatives of finite operands.
                    (54..=56 | 162, xs) => xs.iter().any(|&x| bad(x)),
                    (83..=86, [x]) => bad(*x),
                    // A 16-bit float made and widened again (the 16-bit
                    // arithmetic): as finite as what it was made of, the bits
                    // of halves read from memory being data.
                    (130 | 131, [x]) => bad(*x),
                    // Integer results (thread ids, bit counts ...) are data;
                    // other floats (powers ...) are not.
                    _ => float,
                }
            }
            // Constant tables (immutable LUTs) and LDS (`space == 3`) are finite
            // in `finite_data` mode, just like buffer/texture reads; writable
            // private arrays stay conservative.
            Op::Load(p) => {
                let mut cur = *p;
                for _ in 0..4 {
                    match cur {
                        V::Inst(j) => match &self.insts[j as usize].op {
                            Op::Gep(_, base, _) | Op::Cast(Cast::Bitcast, base) => cur = *base,
                            _ => break,
                        },
                        _ => break,
                    }
                }
                match cur {
                    V::Global(g) => self
                        .globals
                        .get(g as usize)
                        .is_none_or(|gl| !(gl.space == 3 || (gl.init.is_some() && !gl.writable))),
                    _ => true,
                }
            }
            // Atomics' old values and other effects.
            _ => true,
        }
    }

    /// Whether `x` is a non-NaN `<= 64.0` exponent for `exp2(x)` — in
    /// particular `log2(base) * exp` (or `legacy_mul(log2(base), exp)`) where
    /// `base` is in `[0, 1]` (so `log2(base)` is in `[-inf, 0]`, never NaN)
    /// and `exp` is finite `>= 0` (either strictly `> 0`, or via legacy mul so
    /// `-inf * 0 = 0`). `exp2(-inf) = 0.0` is finite!
    fn pow_exp_finite(&self, x: V, nf: &[bool]) -> bool {
        let log2_of = |v: V| match self.strip(v) {
            V::Inst(j) => match &self.insts[j as usize].op {
                Op::Call(_, args) if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 23) => Some(args[1]),
                _ => None,
            },
            _ => None,
        };
        let check_base = |base: V| {
            self.floor(base, nf).is_some_and(|lo| lo >= 0.0)
                && self.ceiling(base, nf).is_some_and(|hi| hi <= 1.0)
        };
        // Direct `log2(base)` with `base` in `[0, 1]` has `log2(base) in [-inf, 0]`,
        // and `floor(log2(base))` / `trunc(log2(base))` for any finite `base >= 0`
        // is `<= 127.0` (`exp2(127.0) = 1.70e38 < f32::MAX / 2`, `exp2(-inf) = 0.0`).
        if let Some(base) = log2_of(x)
            && check_base(base)
        {
            return true;
        }
        if let V::Inst(ri) = self.strip(x)
            && let Op::Call(_, ref rargs) = self.insts[ri as usize].op
            && rargs.len() == 2
            && matches!(self.int_k(rargs[0]), Some((32, 27 | 29)))
            && let Some(base) = log2_of(rargs[1])
            && self.finite_data(base, nf)
            && self.floor(base, nf).is_some_and(|lo| lo >= 0.0)
        {
            return true;
        }
        let V::Inst(xi) = self.strip(x) else { return false };
        let (is_legacy, mul_v) = match self.insts[xi as usize].op {
            Op::Select(_, zero, m) if self.legacy.contains(&xi) && self.float_k(zero) == Some(0.0) => (true, m),
            _ => (false, V::Inst(xi)),
        };
        let V::Inst(mi) = self.strip(mul_v) else { return false };
        let Op::Bin(Bin::Mul, p, q) = self.insts[mi as usize].op else { return false };
        let (base, exp) = match (log2_of(p), log2_of(q)) {
            (Some(base), _) => (base, q),
            (_, Some(base)) => (base, p),
            _ => return false,
        };
        if !check_base(base) || !self.finite_data(exp, nf) {
            return false;
        }
        let Some(exp_lo) = self.floor(exp, nf) else { return false };
        if is_legacy { exp_lo >= 0.0 } else { exp_lo > 0.0 }
    }

    /// Finite upper bound for a non-NaN argument `v` that may take `-inf`
    /// (safe for `exp2(v)` because `exp2(-inf) == 0.0` is finite).
    /// Handles patterns like `exp2(-FMax(0.0, x))` and `exp2(FMin(k, x))`
    /// where `x` may be NaN or `±inf`, since DXIL `FMax`/`FMin` with a finite
    /// operand never returns NaN.
    fn exp_arg_bounded_above(&self, v: V, nf: &[bool], mn: &[bool], depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        if self.finite_data(v, nf)
            && let Some(h) = self.ceiling_in(v, nf, depth)
        {
            return Some(h);
        }
        let V::Inst(i) = self.strip(v) else { return None };
        let depth = depth.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => self.exp_arg_bounded_above(*x, nf, mn, depth),
            Op::Bin(Bin::Add, a, b) if float => {
                // Both operands are in `[-inf, hi]`, so neither is `+inf` or NaN:
                // `(-inf) + (-inf) == -inf` (never NaN).
                let s = self.exp_arg_bounded_above(*a, nf, mn, depth)?
                    + self.exp_arg_bounded_above(*b, nf, mn, depth)?;
                s.is_finite().then_some(s)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                // `[-inf, ha] - [lb, +inf] = [-inf, ha - lb]` (never `(+inf) - (+inf)` or NaN).
                let d = self.exp_arg_bounded_above(*a, nf, mn, depth)?
                    - self.non_nan_floor(*b, nf, mn, depth)?;
                d.is_finite().then_some(d)
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                // `[-inf, hi <= 0] * [lo >= 0, +inf]` stays in `[-inf, hi * lo <= 0]`
                // whenever `0.0 * ±inf` cannot occur.
                let opp_signs = |neg_v: V, pos_v: V| -> Option<f32> {
                    let hi = self.exp_arg_bounded_above(neg_v, nf, mn, depth).filter(|&h| h <= 0.0)?;
                    let lo = self.non_nan_floor(pos_v, nf, mn, depth).filter(|&l| l >= 0.0)?;
                    let fin_neg = self.finite_data(neg_v, nf);
                    let fin_pos = self.finite_data(pos_v, nf);
                    if !((fin_neg || lo > 0.0) && (fin_pos || hi < 0.0)) {
                        return None;
                    }
                    let p = hi * lo;
                    Some(if p.is_finite() { p.min(0.0) } else { 0.0 })
                };
                opp_signs(*a, *b).or_else(|| opp_signs(*b, *a))
            }
            Op::Select(_, zero, m)
                if float
                    && self.legacy.contains(&i)
                    && self.float_k(*zero) == Some(0.0) =>
            {
                if let V::Inst(mi) = self.strip(*m)
                    && let Op::Bin(Bin::Mul, a, b) = self.insts[mi as usize].op
                {
                    let opp_signs = |neg_v: V, pos_v: V| -> Option<f32> {
                        let hi = self.exp_arg_bounded_above(neg_v, nf, mn, depth).filter(|&h| h <= 0.0)?;
                        let lo = self.non_nan_floor(pos_v, nf, mn, depth).filter(|&l| l >= 0.0)?;
                        // Legacy mul maps `0.0 * ±inf -> 0.0`, so product is non-NaN and `<= 0.0`.
                        let p = hi * lo;
                        Some(if p.is_finite() { p.min(0.0) } else { 0.0 })
                    };
                    if let Some(ub) = opp_signs(a, b).or_else(|| opp_signs(b, a)) {
                        return Some(ub);
                    }
                }
                Some(0.0f32.max(self.exp_arg_bounded_above(*m, nf, mn, depth)?))
            }
            Op::Select(_, a, b) => Some(
                self.exp_arg_bounded_above(*a, nf, mn, depth)?
                    .max(self.exp_arg_bounded_above(*b, nf, mn, depth)?),
            ),
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (36, [a, b]) => match (
                        self.exp_arg_bounded_above(*a, nf, mn, depth),
                        self.exp_arg_bounded_above(*b, nf, mn, depth),
                    ) {
                        (Some(ha), Some(hb)) => Some(ha.min(hb)),
                        (Some(ha), None) => Some(ha),
                        (None, Some(hb)) => Some(hb),
                        (None, None) => None,
                    },
                    (35, [a, b]) => Some(
                        self.exp_arg_bounded_above(*a, nf, mn, depth)?
                            .max(self.exp_arg_bounded_above(*b, nf, mn, depth)?),
                    ),
                    (7, [_]) => Some(1.0),
                    (23, [x]) => {
                        let lo = self.non_nan_floor(*x, nf, mn, depth)?;
                        let hi = self.exp_arg_bounded_above(*x, nf, mn, depth)?;
                        (lo >= 0.0 && hi > 0.0).then(|| hi.log2())
                    }
                    (26, [x]) => self.exp_arg_bounded_above(*x, nf, mn, depth).map(f32::round_ties_even),
                    (27, [x]) => self.exp_arg_bounded_above(*x, nf, mn, depth).map(f32::floor),
                    (28, [x]) => self.exp_arg_bounded_above(*x, nf, mn, depth).map(f32::ceil),
                    (29, [x]) => self.exp_arg_bounded_above(*x, nf, mn, depth).map(f32::trunc),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether `v` is guaranteed non-NaN and bounded below by some finite value
    /// (allowing `+inf`), including symbolic `FMax(finite, x)`.
    fn has_finite_lower(&self, v: V, nf: &[bool], mn: &[bool], depth: u32) -> bool {
        let mut budget = 128u32;
        let mut stack = Vec::new();
        self.has_finite_lower_in(v, nf, mn, depth, &mut budget, &mut stack)
    }

    /// Whether `v` is guaranteed non-NaN and bounded above by some finite value
    /// (allowing `-inf`), including symbolic `FMin(finite, x)`.
    fn has_finite_upper(&self, v: V, nf: &[bool], mn: &[bool], depth: u32) -> bool {
        let mut budget = 128u32;
        let mut stack = Vec::new();
        self.has_finite_upper_in(v, nf, mn, depth, &mut budget, &mut stack)
    }

    /// Finite lower bound for a non-NaN value `v` that may take `+inf` (dual of
    /// [`Module::exp_arg_bounded_above`]): DXIL `FMax(k, x)` with finite `k` is
    /// unconditionally non-NaN and `>= k`; squares, `FMad(x, x, c)`, `FAbs`,
    /// `Exp2`, `Sqrt`, and `Rsqrt` of non-NaN operands are `>= 0` (or `>= c`).
    fn non_nan_floor(&self, v: V, nf: &[bool], mn: &[bool], depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        if self.finite_data(v, nf)
            && let Some(lo) = self.floor_in(v, nf, depth)
        {
            return Some(lo);
        }
        let V::Inst(i) = self.strip(v) else { return None };
        let depth = depth.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => self.non_nan_floor(*x, nf, mn, depth),
            Op::Bin(Bin::Add, a, b) if float => {
                let s = self.non_nan_floor(*a, nf, mn, depth)? + self.non_nan_floor(*b, nf, mn, depth)?;
                s.is_finite().then_some(s)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                let d = self.non_nan_floor(*a, nf, mn, depth)?
                    - self.exp_arg_bounded_above(*b, nf, mn, depth)?;
                d.is_finite().then_some(d)
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                // Positive finite constant divided by a non-NaN strictly-positive or
                // sign-bit-clear non-negative value (`FAbs(x)` or `x*x`, never `-0.0`)
                // is guaranteed in `[0.0, +inf]` (never `-inf` or NaN).
                let ka = self.float_k(*a).filter(|k| k.is_finite() && *k > 0.0)?;
                let _ = ka;
                if self.non_nan_floor(*b, nf, mn, depth).is_some_and(|lo| lo > 0.0) {
                    return Some(0.0);
                }
                if let V::Inst(bi) = self.strip(*b) {
                    let plus_zero_nonneg = match &self.insts[bi as usize].op {
                        Op::Call(_, args)
                            if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 6) =>
                        {
                            self.non_nan_data(args[1], nf, mn)
                        }
                        Op::Bin(Bin::Mul, x, y) if self.strip(*x) == self.strip(*y) => {
                            self.non_nan_data(*x, nf, mn)
                        }
                        _ => false,
                    };
                    if plus_zero_nonneg {
                        return Some(0.0);
                    }
                }
                None
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                if self.strip(*a) == self.strip(*b) && self.non_nan_data(*a, nf, mn) {
                    return Some(if self.is_u8_snorm_nonzero(*a) { 1e-5 } else { 0.0 });
                }
                let pos_scale = |c: V, x: V| -> Option<f32> {
                    let k = self.float_k(c).filter(|k| k.is_finite() && *k > 0.0)?;
                    let lo = self.non_nan_floor(x, nf, mn, depth)?;
                    let p = k * lo;
                    p.is_finite().then_some(p)
                };
                if let Some(lo) = pos_scale(*a, *b).or_else(|| pos_scale(*b, *a)) {
                    return Some(lo);
                }
                let la = self.non_nan_floor(*a, nf, mn, depth).filter(|&l| l >= 0.0)?;
                let lb = self.non_nan_floor(*b, nf, mn, depth).filter(|&l| l >= 0.0)?;
                let fin_a = self.finite_data(*a, nf);
                let fin_b = self.finite_data(*b, nf);
                if (fin_a || lb > 0.0) && (fin_b || la > 0.0) {
                    let p = la * lb;
                    return Some(if p.is_finite() { p.max(0.0) } else { 0.0 });
                }
                None
            }
            Op::Select(_, zero, m)
                if float
                    && self.legacy.contains(&i)
                    && self.float_k(*zero) == Some(0.0) =>
            {
                if let V::Inst(mi) = self.strip(*m)
                    && let Op::Bin(Bin::Mul, a, b) = self.insts[mi as usize].op
                    && let Some(la) = self.non_nan_floor(a, nf, mn, depth).filter(|&l| l >= 0.0)
                    && let Some(lb) = self.non_nan_floor(b, nf, mn, depth).filter(|&l| l >= 0.0)
                {
                    let p = la * lb;
                    return Some(if p.is_finite() { p.max(0.0) } else { 0.0 });
                }
                Some(0.0f32.min(self.non_nan_floor(*m, nf, mn, depth)?))
            }
            Op::Select(cond, a, b) => {
                let arm_lo = |val: V, taken: bool| -> Option<f32> {
                    if let Some(lo) = self.non_nan_floor(val, nf, mn, depth) {
                        return Some(lo);
                    }
                    if self.select_branch_non_nan(*cond, taken, val, nf, mn)
                        && let V::Inst(vi) = self.strip(val)
                        && let Op::Call(_, args) = &self.insts[vi as usize].op
                        && args.len() == 2
                        && matches!(self.int_k(args[0]), Some((_, 21 | 24 | 25)))
                    {
                        return Some(0.0);
                    }
                    None
                };
                Some(arm_lo(*a, true)?.min(arm_lo(*b, false)?))
            }
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (35, [a, b]) => match (
                        self.non_nan_floor(*a, nf, mn, depth),
                        self.non_nan_floor(*b, nf, mn, depth),
                    ) {
                        (Some(la), Some(lb)) => Some(la.max(lb)),
                        (Some(la), None) => Some(la),
                        (None, Some(lb)) => Some(lb),
                        (None, None) => None,
                    },
                    (36, [a, b]) => Some(
                        self.non_nan_floor(*a, nf, mn, depth)?
                            .min(self.non_nan_floor(*b, nf, mn, depth)?),
                    ),
                    (7, [_]) => Some(0.0),
                    (6 | 21, [x]) if self.non_nan_data(*x, nf, mn) => Some(0.0),
                    (24 | 25, [x]) if self.non_nan_floor(*x, nf, mn, depth).is_some_and(|lo| lo >= 0.0) => Some(0.0),
                    (46, [a, b, c]) if self.strip(*a) == self.strip(*b) && self.non_nan_data(*a, nf, mn) => {
                        let base = self.non_nan_floor(*c, nf, mn, depth)?;
                        let s = base + if self.is_u8_snorm_nonzero(*a) { 1e-5 } else { 0.0 };
                        s.is_finite().then_some(s)
                    }
                    (26, [x]) => self.non_nan_floor(*x, nf, mn, depth).map(f32::round_ties_even),
                    (27, [x]) => self.non_nan_floor(*x, nf, mn, depth).map(f32::floor),
                    (28, [x]) => self.non_nan_floor(*x, nf, mn, depth).map(f32::ceil),
                    (29, [x]) => self.non_nan_floor(*x, nf, mn, depth).map(f32::trunc),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `m` is `c × rsqrt(s)` (possibly scaled/signed by a finite factor on
    /// either side) with `c` non-NaN and `s` a sum of squares of non-NaN values,
    /// `c²` among them (if any component is `±inf`, `s = +inf`, `rsqrt(+inf) = 0`,
    /// and the outer legacy product returns `0.0`), OR `c × (1.0 / s)` with `s`
    /// a sum of non-negative finite terms including `c` or `c²`.
    fn normalised(&self, m: V, nf: &[bool], mn: &[bool]) -> bool {
        let V::Inst(mi) = m else { return false };
        let Op::Bin(Bin::Mul, p, q) = self.insts[mi as usize].op else { return false };
        let direct_rsqrt = |x: V| match self.strip_sign(x) {
            V::Inst(j) => match &self.insts[j as usize].op {
                Op::Call(_, args) if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 25) => Some(args[1]),
                _ => None,
            },
            _ => None,
        };
        let rsqrt_of = |x: V| -> Option<V> {
            if let Some(s) = direct_rsqrt(x) {
                return Some(s);
            }
            let cur = match self.strip_sign(x) {
                V::Inst(j) => match self.insts[j as usize].op {
                    Op::Select(_, z, inner) if self.legacy.contains(&j) && self.float_k(z) == Some(0.0) => inner,
                    _ => V::Inst(j),
                },
                other => other,
            };
            if let V::Inst(j) = self.strip_sign(cur)
                && let Op::Bin(Bin::Mul, a, b) = self.insts[j as usize].op
            {
                if let Some(s) = direct_rsqrt(a) && self.finite_data(b, nf) {
                    return Some(s);
                }
                if let Some(s) = direct_rsqrt(b) && self.finite_data(a, nf) {
                    return Some(s);
                }
            }
            None
        };
        let rcp_of = |x: V| match x {
            V::Inst(j) => match &self.insts[j as usize].op {
                Op::Bin(Bin::SDiv | Bin::UDiv, num, den) if self.float_k(*num).is_some_and(|k| k.is_finite()) => {
                    Some(*den)
                }
                _ => None,
            },
            _ => None,
        };
        if let Some((c, s)) = match (rsqrt_of(p), rsqrt_of(q)) {
            (_, Some(s)) => Some((p, s)),
            (Some(s), _) => Some((q, s)),
            _ => None,
        } {
            if !self.non_nan_data(c, nf, mn) {
                return false;
            }
            let mut squares = Vec::new();
            if !self.sum_of_squares_in(s, nf, Some(mn), &mut squares, 8) {
                return false;
            }
            let matches_sq = |u: V| squares.contains(&self.strip(u)) || squares.contains(&self.strip_sign(u));
            if matches_sq(c) {
                return true;
            }
            // Scaled component `(k * base) * rsqrt(s)` with `k` finite (and `c` non-NaN).
            if let V::Inst(ci) = self.strip_sign(c)
                && let Op::Bin(Bin::Mul, a, b) = self.insts[ci as usize].op
                && ((matches_sq(a) && self.finite_data(b, nf)) || (matches_sq(b) && self.finite_data(a, nf)))
            {
                return true;
            }
            return false;
        }
        let (c, s) = match (rcp_of(p), rcp_of(q)) {
            (_, Some(s)) => (p, s),
            (Some(s), _) => (q, s),
            _ => return false,
        };
        if !self.finite_data(c, nf) {
            return false;
        }
        let mut terms = Vec::new();
        let base = self.strip_sign(c);
        self.sum_of_nonneg(s, nf, &mut terms, 8) && (terms.contains(&self.strip(c)) || terms.contains(&base))
    }

    /// Whether `cond == true` guards `m = c * rsqrt(dot)` by proving
    /// `0.0 < dot <= f32::MAX` (so both `c` and `rsqrt(dot)` are strictly finite
    /// on the taken branch of `select(cond, m, 0.0)`).
    fn valid_norm_guard(&self, cond: V, m: V, nf: &[bool], mn: &[bool]) -> bool {
        let V::Inst(mi) = m else { return false };
        let Op::Bin(Bin::Mul, p, q) = self.insts[mi as usize].op else { return false };
        let direct_rsqrt = |x: V| match self.strip_sign(x) {
            V::Inst(j) => match &self.insts[j as usize].op {
                Op::Call(_, args) if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 25) => Some(args[1]),
                _ => None,
            },
            _ => None,
        };
        let rsqrt_of = |x: V| -> Option<V> {
            if let Some(s) = direct_rsqrt(x) {
                return Some(s);
            }
            if let V::Inst(j) = self.strip_sign(x)
                && let Op::Bin(Bin::Mul, a, b) = self.insts[j as usize].op
            {
                if let Some(s) = direct_rsqrt(a) && self.finite_data(b, nf) {
                    return Some(s);
                }
                if let Some(s) = direct_rsqrt(b) && self.finite_data(a, nf) {
                    return Some(s);
                }
            }
            None
        };
        let Some(dot) = rsqrt_of(p).or_else(|| rsqrt_of(q)) else {
            return false;
        };
        let sdot = self.strip(dot);
        let mut conj = Vec::new();
        self.collect_cond_conjuncts(cond, true, &mut conj, 6);
        let mut has_pos = self.non_nan_floor(dot, nf, mn, 6).is_some_and(|lo| lo > 0.0);
        let mut has_fin = self.finite_data(dot, nf);
        for (cv, tk) in conj {
            if !has_pos
                && self
                    .float_cmp_guard(cv, tk)
                    .is_some_and(|(gv, _, _, _, ord_pos)| ord_pos && gv == sdot)
            {
                has_pos = true;
            }
            if !has_fin
                && let V::Inst(ci) = cv
                && let Op::Cmp(cp, lhs, rhs) = self.insts[ci as usize].op
                && cp <= pred::TRUE
            {
                let eff_p = if tk { cp } else { cp ^ 0x0F };
                let (var, k, p_norm) = if let Some(k) = self.float_k(rhs) {
                    (lhs, k, eff_p)
                } else if let Some(k) = self.float_k(lhs) {
                    let sw = (eff_p & 9) | ((eff_p & 2) << 1) | ((eff_p & 4) >> 1);
                    (rhs, k, sw)
                } else {
                    continue;
                };
                if self.strip(var) != sdot || (p_norm & 8) != 0 {
                    continue;
                }
                let gt = (p_norm & 2) != 0;
                let lt = (p_norm & 4) != 0;
                let eq = (p_norm & 1) != 0;
                if lt && !gt && (k.is_finite() || (!eq && k == f32::INFINITY)) {
                    has_fin = true;
                }
            }
        }
        has_pos && has_fin
    }

    /// Strips bitcasts plus float negation/abs (`0 - x`, `FAbs(x)`,
    /// sign-bit flip/clear) so `-c * rsqrt(...)` and `|c| * rsqrt(...)` match `c`.
    fn strip_sign(&self, v: V) -> V {
        let mut cur = self.strip(v);
        for _ in 0..4 {
            let V::Inst(i) = cur else { break };
            match &self.insts[i as usize].op {
                Op::Bin(Bin::Sub, z, x) if self.float_k(*z) == Some(0.0) => cur = self.strip(*x),
                Op::Bin(Bin::Xor, x, m) if self.int_k(*m) == Some((32, 0x8000_0000)) => cur = self.strip(*x),
                Op::Bin(Bin::And, x, m) if self.int_k(*m) == Some((32, 0x7FFF_FFFF)) => cur = self.strip(*x),
                Op::Call(_, args) if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 6) => {
                    cur = self.strip(args[1]);
                }
                _ => break,
            }
        }
        cur
    }

    /// Decomposes `(cond, taken)` into atomic `(cmp_inst, eff_taken)` boolean
    /// conjuncts that must all hold simultaneously when `cond == taken`.
    fn collect_cond_conjuncts(&self, cond: V, taken: bool, out: &mut Vec<(V, bool)>, depth: u32) {
        let Some(depth) = depth.checked_sub(1) else {
            out.push((cond, taken));
            return;
        };
        let V::Inst(ci) = cond else {
            return;
        };
        match self.insts[ci as usize].op {
            Op::Bin(Bin::And, a, b) if taken => {
                self.collect_cond_conjuncts(a, true, out, depth);
                self.collect_cond_conjuncts(b, true, out, depth);
            }
            Op::Bin(Bin::Or, a, b) if !taken => {
                self.collect_cond_conjuncts(a, false, out, depth);
                self.collect_cond_conjuncts(b, false, out, depth);
            }
            Op::Bin(Bin::Xor, a, b) => {
                if self.int_k(b) == Some((1, 1)) {
                    self.collect_cond_conjuncts(a, !taken, out, depth);
                } else if self.int_k(a) == Some((1, 1)) {
                    self.collect_cond_conjuncts(b, !taken, out, depth);
                } else {
                    out.push((cond, taken));
                }
            }
            Op::Select(c, t, f) if self.int_bits(self.insts[ci as usize].ty) == Some(1) => {
                let kt = self.int_k(t).map(|k| k.1);
                let kf = self.int_k(f).map(|k| k.1);
                if taken && kt == Some(0) {
                    self.collect_cond_conjuncts(c, false, out, depth);
                    self.collect_cond_conjuncts(f, true, out, depth);
                } else if taken && kf == Some(0) {
                    self.collect_cond_conjuncts(c, true, out, depth);
                    self.collect_cond_conjuncts(t, true, out, depth);
                } else if !taken && kt == Some(1) {
                    self.collect_cond_conjuncts(c, false, out, depth);
                    self.collect_cond_conjuncts(f, false, out, depth);
                } else if !taken && kf == Some(1) {
                    self.collect_cond_conjuncts(c, true, out, depth);
                    self.collect_cond_conjuncts(t, false, out, depth);
                } else {
                    out.push((cond, taken));
                }
            }
            _ => out.push((cond, taken)),
        }
    }

    /// Extracts `(stripped_var, pos_if_finite, nonneg_if_finite, nonzero, ordered_pos)`
    /// guaranteed by a single float comparison `(cmp_v, taken)` against a finite constant.
    fn float_cmp_guard(&self, cmp_v: V, taken: bool) -> Option<(V, bool, bool, bool, bool)> {
        let V::Inst(ci) = cmp_v else { return None };
        let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op else { return None };
        if p > pred::TRUE {
            return None;
        }
        let eff_p = if taken { p } else { p ^ 0x0F };
        let (var, k, p_norm) = if let Some(k) = self.float_k(rhs) {
            (lhs, k, eff_p)
        } else {
            let k = self.float_k(lhs)?;
            let sw = (eff_p & 9) | ((eff_p & 2) << 1) | ((eff_p & 4) >> 1);
            (rhs, k, sw)
        };
        if !k.is_finite() {
            return None;
        }
        let ordered = (p_norm & 8) == 0;
        let gt = (p_norm & 2) != 0;
        let lt = (p_norm & 4) != 0;
        let eq = (p_norm & 1) != 0;
        let pos = ordered && gt && !lt && ((!eq && k >= 0.0) || (eq && k > 0.0));
        let nonneg = pos || (ordered && gt && !lt && eq && k == 0.0);
        let neg = ordered && lt && !gt && ((!eq && k <= 0.0) || (eq && k < 0.0));
        // Note: `!(x == 0.0)` is `UNE` (`p_norm == 14`, unordered=true, gt&lt&!eq);
        // when `x` is finite (`finite_data(x)`), `UNE(x, 0.0)` implies `x != 0.0`,
        // and `UGE(x, 0.0)` (`!(x < 0.0)`) implies `x >= 0.0`!
        let nonzero = pos || neg || (gt && lt && !eq && k == 0.0);
        let nonneg_if_finite = nonneg || (gt && !lt && eq && k == 0.0);
        let pos_if_finite = pos || (gt && !lt && ((!eq && k >= 0.0) || (eq && k > 0.0)));
        if !nonzero && !nonneg_if_finite && !pos_if_finite {
            return None;
        }
        // Only allow unordered predicates (`p_norm & 8 != 0`) when the caller
        // also verifies `finite_data(var, nf)`; `ordered_pos` (`pos`) holds
        // unconditionally even for NaN/`±inf` inputs.
        Some((self.strip(var), pos_if_finite, nonneg_if_finite, nonzero, pos))
    }

    /// True if `b = select(cond, d1, d2)` has both `d1` (under `cond == true`)
    /// and `d2` (under `cond == false`) finite and guaranteed non-zero.
    fn select_denom_nonzero(&self, b: V, nf: &[bool]) -> bool {
        let V::Inst(si) = self.strip(b) else { return false };
        let Op::Select(cond, d1, d2) = self.insts[si as usize].op else { return false };
        let check_arm = |d: V, taken: bool| -> bool {
            if self.float_k(d).is_some_and(|k| k != 0.0 && k.is_finite())
                || self.floor(d, nf).is_some_and(|f| f > 0.0)
                || self.ceiling(d, nf).is_some_and(|c| c < 0.0)
            {
                return true;
            }
            if !self.finite_data(d, nf) {
                return false;
            }
            let mut conj = Vec::new();
            self.collect_cond_conjuncts(cond, taken, &mut conj, 6);
            let var_nonzero = |v: V| -> bool {
                let sv = self.strip(v);
                self.finite_data(sv, nf)
                    && conj.iter().any(|&(cv, tk)| {
                        self.float_cmp_guard(cv, tk)
                            .is_some_and(|(gv, _, _, nz, _)| nz && gv == sv)
                    })
            };
            if var_nonzero(d) {
                return true;
            }
            if let V::Inst(di) = self.strip(d) {
                match self.insts[di as usize].op {
                    Op::Bin(Bin::Add, x, y) if self.strip(x) == self.strip(y) => var_nonzero(x),
                    Op::Bin(Bin::Mul, x, y) => {
                        (self.float_k(x).is_some_and(|k| k != 0.0 && k.is_finite()) && var_nonzero(y))
                            || (self.float_k(y).is_some_and(|k| k != 0.0 && k.is_finite())
                                && var_nonzero(x))
                    }
                    _ => false,
                }
            } else {
                false
            }
        };
        check_arm(d1, true) && check_arm(d2, false)
    }

    /// Checks whether `cond` being `taken` guarantees that `branch_val`
    /// (typically a guarded division `a / d`, `rsqrt(d)`, `sqrt(d)`, or
    /// `log2(d)`, or finite arithmetic combining one) is finite.
    fn select_branch_guarded(
        &self,
        cond: V,
        taken: bool,
        branch_val: V,
        nf: &[bool],
        mn: &[bool],
        mi: &[bool],
    ) -> bool {
        let V::Inst(ci) = cond else { return false };
        let stripped_branch = self.strip(branch_val);
        // `select(isFinite(y), y, fallback)` or `select((bits(y) & 0x7FFF_FFFF) < 0x7F80_0000, y, fallback)`:
        // proves `y` itself is finite on the taken branch.
        match &self.insts[ci as usize].op {
            Op::Call(f, args)
                if taken
                    && self
                        .funcs
                        .get(*f as usize)
                        .is_some_and(|func| func.name == "dx.op.isSpecialFloat.f32")
                    && args.len() >= 2
                    && self.int_k(args[0]) == Some((32, 10))
                    && self.strip(args[1]) == stripped_branch =>
            {
                return true;
            }
            Op::Cmp(p, lhs, rhs) if *p > pred::TRUE => {
                let (x, k, np) = if let Some((_, k)) = self.int_k(*rhs) {
                    (*lhs, k, *p)
                } else if let Some((_, k)) = self.int_k(*lhs) {
                    let sw = match *p {
                        pred::IULT => pred::IUGT,
                        pred::IULE => pred::IUGE,
                        pred::IUGT => pred::IULT,
                        pred::IUGE => pred::IULE,
                        other => other,
                    };
                    (*rhs, k, sw)
                } else {
                    return false;
                };
                let proves_finite = k == 0x7F80_0000
                    && ((taken && np == pred::IULT) || (!taken && np == pred::IUGE));
                if proves_finite
                    && let V::Inst(ai) = x
                    && let Op::Bin(Bin::And, u, v) = self.insts[ai as usize].op
                    && let Some(src) = match (self.int_k(u), self.int_k(v)) {
                        (None, Some((_, 0x7FFF_FFFF))) => Some(u),
                        (Some((_, 0x7FFF_FFFF)), None) => Some(v),
                        _ => None,
                    }
                    && self.strip(src) == stripped_branch
                {
                    return true;
                }
                return false;
            }
            _ => {}
        }
        let mut conj = Vec::new();
        self.collect_cond_conjuncts(cond, taken, &mut conj, 6);
        let mut cmps: Vec<(u8, V, V)> = Vec::new();
        let mut guards: Vec<(V, bool, bool, bool, bool)> = Vec::new();
        for &(cv, tk) in &conj {
            if let Some(g) = self.float_cmp_guard(cv, tk) {
                guards.push(g);
            } else if tk
                && let V::Inst(oi) = cv
                && let Op::Bin(Bin::Or, u, w) = self.insts[oi as usize].op
                && let (Some((gu, _, _, _, pos_u)), Some((gw, _, _, _, pos_w))) =
                    (self.float_cmp_guard(u, true), self.float_cmp_guard(w, true))
                && gu == gw
                && (pos_u || pos_w)
            {
                let is_ord_neg_zero = |x: V| -> bool {
                    let V::Inst(xi) = x else { return false };
                    let Op::Cmp(p, lhs, rhs) = self.insts[xi as usize].op else { return false };
                    if p > pred::TRUE || (p & 8) != 0 {
                        return false;
                    }
                    let (var, k, p_norm) = if let Some(k) = self.float_k(rhs) {
                        (lhs, k, p)
                    } else if let Some(k) = self.float_k(lhs) {
                        let sw = (p & 9) | ((p & 2) << 1) | ((p & 4) >> 1);
                        (rhs, k, sw)
                    } else {
                        return false;
                    };
                    self.strip(var) == gu
                        && k.is_finite()
                        && (p_norm & 4) != 0
                        && (p_norm & 2) == 0
                        && ((p_norm & 1) == 0 && k <= 0.0 || (p_norm & 1) != 0 && k < 0.0)
                };
                if (pos_u && is_ord_neg_zero(w)) || (pos_w && is_ord_neg_zero(u)) {
                    guards.push((gu, false, false, true, false));
                }
            }
            if let V::Inst(fci) = cv
                && let Op::Cmp(p, lhs, rhs) = self.insts[fci as usize].op
                && p <= pred::TRUE
            {
                let eff_p = if tk { p } else { p ^ 0x0F };
                if eff_p != pred::FALSE && eff_p != pred::TRUE {
                    cmps.push((eff_p, lhs, rhs));
                }
            }
        }
        let mut proven_fin = Vec::new();
        if !cmps.is_empty() {
            self.cmps_prove_finite(&cmps, nf, mn, mi, &mut proven_fin);
        }
        self.val_guarded_by(branch_val, cond, taken, &guards, &proven_fin, nf, mn, 3)
    }

    /// Dual of [`Module::select_branch_guarded`] for `may_be_nan`: checks whether
    /// `cond == taken` guarantees `branch_val` is never NaN (allowing `±inf`),
    /// notably `select(0 < x, Sqrt(x), k)` and `select((0 < d) || (0 > d), legacy_mul(a, 1/d), k)`.
    fn select_branch_non_nan(&self, cond: V, taken: bool, branch_val: V, nf: &[bool], mn: &[bool]) -> bool {
        let mut conj = Vec::new();
        self.collect_cond_conjuncts(cond, taken, &mut conj, 6);
        let mut ord_nonneg: Vec<V> = Vec::new();
        let mut ord_nonzero: Vec<V> = Vec::new();
        for (cv, tk) in conj {
            if let V::Inst(ci) = cv
                && let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op
                && p <= pred::TRUE
            {
                let eff_p = if tk { p } else { p ^ 0x0F };
                let (var, k, p_norm) = if let Some(k) = self.float_k(rhs) {
                    (lhs, k, eff_p)
                } else if let Some(k) = self.float_k(lhs) {
                    let sw = (eff_p & 9) | ((eff_p & 2) << 1) | ((eff_p & 4) >> 1);
                    (rhs, k, sw)
                } else {
                    continue;
                };
                if k.is_finite() && ((p_norm & 8) == 0 || self.non_nan_data(var, nf, mn)) {
                    let gt = (p_norm & 2) != 0;
                    let lt = (p_norm & 4) != 0;
                    let eq = (p_norm & 1) != 0;
                    if (gt && !lt && k >= 0.0) || (eq && !gt && !lt && k >= 0.0) {
                        ord_nonneg.push(self.strip(var));
                    }
                    if (gt && !lt && ((!eq && k >= 0.0) || (eq && k > 0.0)))
                        || (lt && !gt && ((!eq && k <= 0.0) || (eq && k < 0.0)))
                        || (gt && lt && !eq && k == 0.0)
                        || (eq && !gt && !lt && k != 0.0)
                    {
                        ord_nonzero.push(self.strip(var));
                    }
                }
            } else if tk
                && let V::Inst(ci) = cv
                && let Op::Bin(Bin::Or, u, w) = self.insts[ci as usize].op
                && let (Some((gu, _, _, _, pos_u)), Some((gw, _, _, _, pos_w))) =
                    (self.float_cmp_guard(u, true), self.float_cmp_guard(w, true))
                && gu == gw
                && (pos_u || pos_w)
            {
                // `(0 < d) || (0 > d)` (both ordered against `0.0`) proves `d != 0` and `!is_nan(d)`.
                let is_ord_neg_zero = |x: V| -> bool {
                    let V::Inst(xi) = x else { return false };
                    let Op::Cmp(p, lhs, rhs) = self.insts[xi as usize].op else { return false };
                    if p > pred::TRUE || (p & 8) != 0 {
                        return false;
                    }
                    let (var, k, p_norm) = if let Some(k) = self.float_k(rhs) {
                        (lhs, k, p)
                    } else if let Some(k) = self.float_k(lhs) {
                        let sw = (p & 9) | ((p & 2) << 1) | ((p & 4) >> 1);
                        (rhs, k, sw)
                    } else {
                        return false;
                    };
                    self.strip(var) == gu
                        && k.is_finite()
                        && (p_norm & 4) != 0
                        && (p_norm & 2) == 0
                        && ((p_norm & 1) == 0 && k <= 0.0 || (p_norm & 1) != 0 && k < 0.0)
                };
                if (pos_u && is_ord_neg_zero(w)) || (pos_w && is_ord_neg_zero(u)) {
                    ord_nonzero.push(gu);
                }
            }
        }
        if ord_nonneg.is_empty() && ord_nonzero.is_empty() {
            return false;
        }
        self.val_non_nan_guarded_by(branch_val, &ord_nonneg, &ord_nonzero, nf, mn, 4)
    }

    fn val_non_nan_guarded_by(
        &self,
        val: V,
        ord_nonneg: &[V],
        ord_nonzero: &[V],
        nf: &[bool],
        mn: &[bool],
        depth: u32,
    ) -> bool {
        if self.non_nan_data(val, nf, mn) {
            return true;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(vi) = self.strip(val) else { return false };
        let inst = &self.insts[vi as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let ok = |x: V| self.val_non_nan_guarded_by(x, ord_nonneg, ord_nonzero, nf, mn, depth);
        let nz_ok = |x: V| {
            ord_nonzero.contains(&self.strip(x))
                || (ok(x)
                    && (self.float_k(x).is_some_and(|k| k != 0.0 && k.is_finite())
                        || self.non_nan_floor(x, nf, mn, 6).is_some_and(|f| f > 0.0)
                        || self.exp_arg_bounded_above(x, nf, mn, 6).is_some_and(|hi| hi < 0.0)))
        };
        match &inst.op {
            Op::Select(_, zero, m)
                if self.legacy.contains(&vi) && self.float_k(*zero) == Some(0.0) =>
            {
                match *m {
                    V::Inst(mi) => match self.insts[mi as usize].op {
                        Op::Bin(Bin::Mul, p, q) => ok(p) && ok(q),
                        _ => ok(*m),
                    },
                    _ => ok(*m),
                }
            }
            Op::Select(_, a, b) => ok(*a) && ok(*b),
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                let sb = self.strip(*b);
                ord_nonzero.contains(&sb)
                    && ((self.finite_data(sb, nf) && ok(*a)) || self.finite_data(*a, nf))
            }
            Op::Bin(Bin::Add | Bin::Sub, a, b) if float => {
                (self.finite_data(*a, nf) && ok(*b)) || (self.finite_data(*b, nf) && ok(*a))
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                (self.finite_data(*a, nf) && self.finite_data(*b, nf))
                    || (self.strip_sign(*a) == self.strip_sign(*b) && ok(*a))
                    || (ok(*a)
                        && ok(*b)
                        && (self.finite_data(*a, nf) || nz_ok(*b))
                        && (self.finite_data(*b, nf) || nz_ok(*a)))
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return false;
                };
                match (code, &args[1..]) {
                    (23..=25, [x]) => ord_nonneg.contains(&self.strip(*x)),
                    (6 | 21 | 26..=29, [x]) => ok(*x),
                    (35 | 36, [a, b]) => ok(*a) || ok(*b),
                    (46, [a, b, c]) => {
                        (self.finite_data(*a, nf) && self.finite_data(*b, nf) && ok(*c))
                            || (self.strip(*a) == self.strip(*b)
                                && ok(*a)
                                && self.non_nan_floor(*c, nf, mn, 6).is_some())
                            || (self.finite_data(*c, nf)
                                && ok(*a)
                                && ok(*b)
                                && (self.strip_sign(*a) == self.strip_sign(*b)
                                    || ((self.finite_data(*a, nf) || nz_ok(*b))
                                        && (self.finite_data(*b, nf) || nz_ok(*a)))))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Recognizes 8-bit unorm-to-snorm unpack `fma(2/255, uitofp(u8), -1.0)`
    /// (`0x3C008081`), which takes 256 discrete values with `|v| >= 1/255 > 0.0039`
    /// (so `v^2 >= 1.5e-5 > 1e-5 > 0.0`, eliminating dead `Rsqrt` zero-guards).
    fn is_u8_snorm_nonzero(&self, v: V) -> bool {
        let V::Inst(vi) = self.strip_sign(v) else { return false };
        const K_2_OVER_255: u32 = 0x3C00_8081;
        let is_u8_fp = |x: V| -> bool {
            let V::Inst(xi) = self.strip(x) else { return false };
            matches!(self.insts[xi as usize].op, Op::Cast(Cast::UiToFp, u) if self.u32_upper_bound(u, 4) <= 255)
        };
        let is_k = |x: V| self.float_k(x).is_some_and(|k| k.to_bits() == K_2_OVER_255);
        match &self.insts[vi as usize].op {
            Op::Call(_, args)
                if args.len() == 4
                    && self.int_k(args[0]) == Some((32, 46))
                    && self.float_k(args[3]) == Some(-1.0) =>
            {
                (is_k(args[1]) && is_u8_fp(args[2])) || (is_k(args[2]) && is_u8_fp(args[1]))
            }
            Op::Bin(Bin::Add, a, b) => {
                let (mul_v, bias_v) = if self.float_k(*b) == Some(-1.0) {
                    (*a, *b)
                } else if self.float_k(*a) == Some(-1.0) {
                    (*b, *a)
                } else {
                    return false;
                };
                let _ = bias_v;
                let V::Inst(mi) = self.strip(mul_v) else { return false };
                matches!(
                    self.insts[mi as usize].op,
                    Op::Bin(Bin::Mul, p, q) if (is_k(p) && is_u8_fp(q)) || (is_k(q) && is_u8_fp(p))
                )
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn val_guarded_by(
        &self,
        val: V,
        cond: V,
        taken: bool,
        guards: &[(V, bool, bool, bool, bool)],
        proven_fin: &[V],
        nf: &[bool],
        mn: &[bool],
        depth: u32,
    ) -> bool {
        let is_fin = |x: V| {
            self.finite_data(x, nf)
                || (!proven_fin.is_empty() && proven_fin.contains(&self.strip(x)))
        };
        if is_fin(val) {
            return true;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(bi) = self.strip(val) else { return false };
        let inst = &self.insts[bi as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Select(c2, ta, fb) if *c2 == cond => {
                let arm = if taken { *ta } else { *fb };
                self.val_guarded_by(arm, cond, taken, guards, proven_fin, nf, mn, depth)
            }
            Op::Select(_, ta, fb) => {
                self.val_guarded_by(*ta, cond, taken, guards, proven_fin, nf, mn, depth)
                    && self.val_guarded_by(*fb, cond, taken, guards, proven_fin, nf, mn, depth)
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                let sb = self.strip(*b);
                is_fin(sb)
                    && guards.iter().any(|&(gv, _, _, nz, _)| nz && gv == sb)
                    && self.val_guarded_by(*a, cond, taken, guards, proven_fin, nf, mn, depth)
            }
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if float => {
                self.val_guarded_by(*a, cond, taken, guards, proven_fin, nf, mn, depth)
                    && self.val_guarded_by(*b, cond, taken, guards, proven_fin, nf, mn, depth)
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return false;
                };
                match (code, &args[1..]) {
                    // `select(c, Exp2(select(c, tx, fx)), z)`: evaluate `Exp2` on the live arm under `c == taken`.
                    (21, [x]) => {
                        if let V::Inst(xi) = self.strip(*x)
                            && let Op::Select(c2, tx, fx) = self.insts[xi as usize].op
                            && c2 == cond
                        {
                            let eff = if taken { tx } else { fx };
                            return self.bounded_in(eff, 6, true).is_some_and(|e| e <= 6.0)
                                || (self.finite_data(eff, nf)
                                    && self.ceiling(eff, nf).is_some_and(|hi| hi <= 64.0))
                                || self.exp_arg_bounded_above(eff, nf, mn, 8).is_some_and(|hi| hi <= 64.0)
                                || self.pow_exp_finite(eff, nf);
                        }
                        false
                    }
                    (23, [x]) => {
                        let sx = self.strip(*x);
                        is_fin(sx) && guards.iter().any(|&(gv, pos, _, _, _)| pos && gv == sx)
                    }
                    // `rsqrt(+inf) == 0.0` is finite, so an ordered `x > 0.0`
                    // (or `x >= k > 0`) guard makes `rsqrt(x)` unconditionally
                    // finite even if `x` is not statically `finite_data`.
                    (25, [x]) => {
                        let sx = self.strip(*x);
                        let fin_x = is_fin(sx);
                        guards
                            .iter()
                            .any(|&(gv, pos, _, _, ord_pos)| gv == sx && (ord_pos || (fin_x && pos)))
                    }
                    (24, [x]) => {
                        let sx = self.strip(*x);
                        is_fin(sx)
                            && guards.iter().any(|&(gv, _, nonneg, _, _)| nonneg && gv == sx)
                    }
                    (6, [x]) => self.val_guarded_by(*x, cond, taken, guards, proven_fin, nf, mn, depth),
                    (35 | 36, [a, b]) => {
                        self.val_guarded_by(*a, cond, taken, guards, proven_fin, nf, mn, depth)
                            && self.val_guarded_by(*b, cond, taken, guards, proven_fin, nf, mn, depth)
                    }
                    (46, [a, b, c]) => {
                        self.val_guarded_by(*a, cond, taken, guards, proven_fin, nf, mn, depth)
                            && self.val_guarded_by(*b, cond, taken, guards, proven_fin, nf, mn, depth)
                            && self.val_guarded_by(*c, cond, taken, guards, proven_fin, nf, mn, depth)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether `s` is a sum of finite non-negative values; collects each summand
    /// (and squared base) into `out`.
    fn sum_of_nonneg(&self, s: V, nf: &[bool], out: &mut Vec<V>, depth: u32) -> bool {
        if let Some(k) = self.float_k(s) {
            return k.is_finite() && k >= 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let stripped = self.strip(s);
        let V::Inst(i) = stripped else { return false };
        match &self.insts[i as usize].op {
            Op::Bin(Bin::Add, a, b) => {
                self.sum_of_nonneg(*a, nf, out, depth) && self.sum_of_nonneg(*b, nf, out, depth)
            }
            Op::Bin(Bin::Mul, a, b) if self.strip(*a) == self.strip(*b) => {
                // Only `a*a / (a*a + ...)` is bounded in `[0, 1]`; unsquared
                // `a / (a*a + ...)` overflows to `inf` when tiny `a` underflows
                // `a*a` to `0.0`.
                out.push(stripped);
                self.finite_data(*a, nf)
            }
            Op::Call(_, args)
                if args.len() == 4
                    && self.int_k(args[0]).is_some_and(|k| k.1 == 46)
                    && self.strip(args[1]) == self.strip(args[2]) =>
            {
                self.finite_data(args[1], nf) && self.sum_of_nonneg(args[3], nf, out, depth)
            }
            _ if self.finite_data(stripped, nf) && self.floor(stripped, nf).is_some_and(|lo| lo >= 0.0) => {
                out.push(stripped);
                true
            }
            _ => false,
        }
    }

    /// A float through casts there and back.
    pub fn strip(&self, mut v: V) -> V {
        while let V::Inst(i) = v {
            match self.insts[i as usize].op {
                Op::Cast(Cast::Bitcast, x) => v = x,
                _ => break,
            }
        }
        v
    }

    /// Whether `s` is a sum of squares of finite values (and finite constants
    /// not below 0); the values squared go to `out`.
    fn sum_of_squares(&self, s: V, nf: &[bool], out: &mut Vec<V>, depth: u32) -> bool {
        self.sum_of_squares_in(s, nf, None, out, depth)
    }

    /// Like [`Module::sum_of_squares`], optionally accepting non-NaN (`±inf`)
    /// components when `mn` is `Some` (sound for outer legacy-guarded
    /// `normalize()` products since `rsqrt(+inf) == 0.0` and `legacy_mul(±inf, 0.0) == 0.0`).
    fn sum_of_squares_in(&self, s: V, nf: &[bool], mn: Option<&[bool]>, out: &mut Vec<V>, depth: u32) -> bool {
        if let Some(k) = self.float_k(s) {
            return k.is_finite() && k >= 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = self.strip(s) else { return false };
        let square = |u: V, out: &mut Vec<V>| {
            out.push(self.strip(u));
            match mn {
                Some(mn) => self.non_nan_data(u, nf, mn),
                None => self.finite_data(u, nf),
            }
        };
        match &self.insts[i as usize].op {
            Op::Bin(Bin::Mul, a, b) if self.strip(*a) == self.strip(*b) => square(*a, out),
            Op::Bin(Bin::Add, a, b) => {
                self.sum_of_squares_in(*a, nf, mn, out, depth) && self.sum_of_squares_in(*b, nf, mn, out, depth)
            }
            Op::Call(_, args)
                if args.len() == 4 && self.int_k(args[0]).is_some_and(|k| k.1 == 46) && self.strip(args[1]) == self.strip(args[2]) =>
            {
                square(args[1], out) && self.sum_of_squares_in(args[3], nf, mn, out, depth)
            }
            _ => false,
        }
    }

    /// For a finite float ([`Module::finite_data`]'s sense): a value it is
    /// never below. Tracks lower bounds through sums, non-negative products,
    /// squares, `fma`, `fmax`/`fmin` (including `clamp`), `saturate`, `abs`,
    /// `frc`, `sqrt`/`rsqrt`/`exp2`, `select`, unsigned casts, and quotients.
    fn floor(&self, v: V, nf: &[bool]) -> Option<f32> {
        self.floor_in(v, nf, 8)
    }

    fn ceiling(&self, v: V, nf: &[bool]) -> Option<f32> {
        self.ceiling_in(v, nf, 8)
    }

    fn ceiling_in(&self, v: V, nf: &[bool], depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        let V::Inst(i) = self.strip(v) else {
            return self.float_k(self.strip(v)).filter(|k| k.is_finite());
        };
        let depth = depth.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let finite = |x: V| self.finite_data(x, nf);
        let hi = |x: V| self.ceiling_in(x, nf, depth);
        let lo = |x: V| self.floor_in(x, nf, depth);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => hi(*x),
            Op::Cast(Cast::UiToFp, x) if float => {
                let ub = self.u32_upper_bound(*x, 4);
                if ub <= 0x00FF_FFFF {
                    Some(ub as f32)
                } else if ub < 0xFFFF_FF00 {
                    // Round conservatively past f32 24-bit ULP (at most 256 for u32).
                    Some(((ub as u64) + 256) as f32)
                } else {
                    Some(4_294_967_296.0)
                }
            }
            Op::Cast(Cast::SiToFp, _) if float => Some(2_147_483_648.0),
            Op::Bin(Bin::Add, a, b) if float => {
                let s = hi(*a)? + hi(*b)?;
                s.is_finite().then_some(s)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                let d = hi(*a)? - lo(*b)?;
                d.is_finite().then_some(d)
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                let (la, ha, lb, hb) = (lo(*a), hi(*a), lo(*b), hi(*b));
                if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, ha, lb, hb) {
                    let p = (la * lb).max(la * hb).max(ha * lb).max(ha * hb);
                    return p.is_finite().then_some(p);
                }
                if let (Some(ha), Some(lb)) = (ha, lb)
                    && ha <= 0.0
                    && lb >= 0.0
                    && finite(*b)
                {
                    return Some(0.0);
                }
                if let (Some(la), Some(hb)) = (la, hb)
                    && la >= 0.0
                    && hb <= 0.0
                    && finite(*a)
                {
                    return Some(0.0);
                }
                None
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                let ha = hi(*a)?;
                if ha < 0.0 {
                    return None;
                }
                if let Some(lb) = self.non_nan_floor(*b, nf, &[], depth)
                    && lb > 0.0
                {
                    let q = ha / lb;
                    return q.is_finite().then_some(q);
                }
                None
            }
            Op::Select(_, a, b) => Some(hi(*a)?.max(hi(*b)?)),
            Op::Phi(incoming) if !incoming.is_empty() && !incoming.iter().any(|&(x, _)| x == V::Inst(i)) => {
                let mut best = f32::NEG_INFINITY;
                for &(x, _) in incoming {
                    best = best.max(hi(x)?);
                }
                best.is_finite().then_some(best)
            }
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (4, [sig_id, _, col, _])
                        if self.sv_position_input.is_some_and(|id| self.int_k(*sig_id) == Some((32, u64::from(id))))
                            && self.int_k(*col).is_some_and(|(_, c)| c <= 1) =>
                    {
                        Some(65536.0)
                    }
                    (36, [a, b]) => match (hi(*a), hi(*b)) {
                        (Some(ha), Some(hb)) => Some(ha.min(hb)),
                        (Some(ha), None) if finite(*b) => Some(ha),
                        (None, Some(hb)) if finite(*a) => Some(hb),
                        _ => None,
                    },
                    (35, [a, b]) => Some(hi(*a)?.max(hi(*b)?)),
                    (7, [_]) => Some(1.0),
                    (12 | 13, [x]) => finite(*x).then_some(1.0),
                    (21, [x]) => {
                        let hx = hi(*x)?;
                        (hx <= 127.0 && finite(v)).then(|| 2.0f32.powf(hx)).filter(|r| r.is_finite())
                    }
                    (22, [x]) => finite(*x).then_some(1.0),
                    (23, [x]) => {
                        let hx = hi(*x)?;
                        (hx > 0.0 && lo(*x).is_some_and(|l| l >= 0.0)).then(|| hx.log2())
                    }
                    (24, [x]) => {
                        let hx = hi(*x)?;
                        (hx >= 0.0 && lo(*x).is_some_and(|l| l >= 0.0)).then(|| hx.sqrt())
                    }
                    (25, [x]) => {
                        let lx = lo(*x)?;
                        (lx > 0.0 && finite(v)).then(|| 1.0 / lx.sqrt()).filter(|r| r.is_finite())
                    }
                    (26, [x]) => hi(*x).map(f32::round_ties_even),
                    (27, [x]) => hi(*x).map(f32::floor),
                    (28, [x]) => hi(*x).map(f32::ceil),
                    (29, [x]) => hi(*x).map(f32::trunc),
                    (130 | 131, [x]) => hi(*x).map(|h| h.clamp(-65504.0, 65504.0)).or_else(|| finite(*x).then_some(65504.0)),
                    (46, [a, b, c]) => {
                        let hc = hi(*c)?;
                        let (la, ha, lb, hb) = (lo(*a), hi(*a), lo(*b), hi(*b));
                        if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, ha, lb, hb) {
                            let p = (la * lb).max(la * hb).max(ha * lb).max(ha * hb) + hc;
                            return p.is_finite().then_some(p);
                        }
                        if let (Some(ha), Some(lb)) = (ha, lb)
                            && ha <= 0.0
                            && lb >= 0.0
                            && finite(*b)
                        {
                            let p = ha * lb + hc;
                            return p.is_finite().then_some(p);
                        }
                        if let (Some(la), Some(hb)) = (la, hb)
                            && la >= 0.0
                            && hb <= 0.0
                            && finite(*a)
                        {
                            let p = la * hb + hc;
                            return p.is_finite().then_some(p);
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn floor_in(&self, v: V, nf: &[bool], depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        let V::Inst(i) = self.strip(v) else {
            return self.float_k(self.strip(v)).filter(|k| k.is_finite());
        };
        let depth = depth.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let finite = |x: V| self.finite_data(x, nf);
        let of = |x: V| self.floor_in(x, nf, depth);
        let hi = |x: V| self.ceiling_in(x, nf, depth);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => of(*x),
            Op::Cast(Cast::UiToFp, _) => Some(0.0),
            Op::Cast(Cast::SiToFp, _) if float => Some(-2_147_483_648.0),
            Op::Bin(Bin::Add, a, b) if float => {
                let s = of(*a)? + of(*b)?;
                if s <= 0.0 && self.oct_decode_len_sq(v, nf) {
                    return Some(0.0625);
                }
                s.is_finite().then_some(s)
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                let hi_b = self.ceiling_in(*b, nf, depth)?;
                let d = of(*a)? - hi_b;
                d.is_finite().then_some(d)
            }
            Op::Bin(Bin::And, a, b) => match (self.int_k(*a), self.int_k(*b)) {
                (_, Some((32, 0x7FFF_FFFF))) if finite(*a) => Some(0.0),
                (Some((32, 0x7FFF_FFFF)), _) if finite(*b) => Some(0.0),
                _ => None,
            },
            Op::Bin(Bin::Mul, a, b) if float => {
                if self.strip(*a) == self.strip(*b) {
                    if !finite(*a) {
                        return None;
                    }
                    if let Some(fa) = of(*a)
                        && fa > 0.0
                    {
                        let sq = fa * fa;
                        if sq.is_finite() {
                            return Some(sq);
                        }
                    }
                    if self.is_u8_snorm_nonzero(*a) {
                        return Some(1e-5);
                    }
                    return Some(0.0);
                }
                let (la, ha, lb, hb) = (of(*a), hi(*a), of(*b), hi(*b));
                if let (Some(fa), Some(fb)) = (la, lb)
                    && fa >= 0.0
                    && fb >= 0.0
                {
                    let p = fa * fb;
                    return p.is_finite().then_some(p);
                }
                if let (Some(ha), Some(hb)) = (ha, hb)
                    && ha <= 0.0
                    && hb <= 0.0
                    && finite(*a)
                    && finite(*b)
                {
                    let p = ha * hb;
                    return p.is_finite().then_some(p);
                }
                if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, ha, lb, hb) {
                    let p = (la * lb).min(la * hb).min(ha * lb).min(ha * hb);
                    return p.is_finite().then_some(p);
                }
                None
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                let fa = of(*a)?;
                if fa < 0.0 {
                    return None;
                }
                if let Some(k) = self.float_k(*b)
                    && k.is_finite()
                    && k > 0.0
                {
                    let q = fa / k;
                    return q.is_finite().then_some(q);
                }
                if of(*b).is_some_and(|fb| fb > 0.0)
                    || self.non_nan_floor(*b, nf, &[], depth).is_some_and(|fb| fb > 0.0)
                {
                    // Float division `a / b` can underflow to `0.0` (and
                    // `a / +inf == 0.0`), so only `>= 0.0` is sound.
                    Some(0.0)
                } else {
                    None
                }
            }
            Op::Select(_, a, b) => Some(of(*a)?.min(of(*b)?)),
            Op::Phi(incoming) if !incoming.is_empty() && !incoming.iter().any(|&(x, _)| x == V::Inst(i)) => {
                let mut best = f32::INFINITY;
                for &(x, _) in incoming {
                    best = best.min(of(x)?);
                }
                best.is_finite().then_some(best)
            }
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (4, [sig_id, _, col, _])
                        if self.sv_position_input.is_some_and(|id| self.int_k(*sig_id) == Some((32, u64::from(id))))
                            && self.int_k(*col).is_some_and(|(_, c)| c <= 1) =>
                    {
                        Some(0.0)
                    }
                    (35, [a, b]) => match (of(*a), of(*b)) {
                        (Some(fa), Some(fb)) => Some(fa.max(fb)),
                        (Some(fa), None) if finite(*b) => Some(fa),
                        (None, Some(fb)) if finite(*a) => Some(fb),
                        _ => None,
                    },
                    (36, [a, b]) => Some(of(*a)?.min(of(*b)?)),
                    (7, [_]) => Some(0.0),
                    (12 | 13, [x]) => finite(*x).then_some(-1.0),
                    (6 | 22, [x]) => finite(*x).then_some(0.0),
                    (21, [x]) => {
                        if let Some(lo) = of(*x)
                            && lo >= -126.0
                            && finite(v)
                        {
                            Some(2.0f32.powf(lo).max(f32::MIN_POSITIVE))
                        } else {
                            finite(v).then_some(0.0)
                        }
                    }
                    (25, [x]) => finite(v).then_some(if finite(*x) { f32::MIN_POSITIVE } else { 0.0 }),
                    (24, [x]) => finite(v).then(|| of(*x).filter(|&f| f >= 0.0).map_or(0.0, f32::sqrt)),
                    (26, [x]) => of(*x).map(f32::round_ties_even),
                    (27, [x]) => of(*x).map(f32::floor),
                    (28, [x]) => of(*x).map(f32::ceil),
                    (29, [x]) => of(*x).map(f32::trunc),
                    (130 | 131, [x]) => of(*x).map(|f| f.clamp(-65504.0, 65504.0)),
                    (46, [a, b, c]) => {
                        let fc = of(*c)?;
                        if self.strip(*a) == self.strip(*b) {
                            if !finite(*a) {
                                return None;
                            }
                            if let Some(fa) = of(*a)
                                && fa > 0.0
                            {
                                let lo = fa * fa + fc;
                                if lo.is_finite() {
                                    return Some(lo);
                                }
                            }
                            if fc <= 0.0 && self.oct_decode_len_sq(v, nf) {
                                return Some(0.0625);
                            }
                            if fc >= 0.0 && self.is_u8_snorm_nonzero(*a) {
                                let lo = 1e-5 + fc;
                                if lo.is_finite() {
                                    return Some(lo);
                                }
                            }
                            return Some(fc);
                        }
                        let (la, ha, lb, hb) = (of(*a), hi(*a), of(*b), hi(*b));
                        if let (Some(fa), Some(fb)) = (la, lb)
                            && fa >= 0.0
                            && fb >= 0.0
                        {
                            let lo = fa * fb + fc;
                            return lo.is_finite().then_some(lo);
                        }
                        if let (Some(ha), Some(hb)) = (ha, hb)
                            && ha <= 0.0
                            && hb <= 0.0
                            && finite(*a)
                            && finite(*b)
                        {
                            let lo = ha * hb + fc;
                            return lo.is_finite().then_some(lo);
                        }
                        if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, ha, lb, hb) {
                            let lo = (la * lb).min(la * hb).min(ha * lb).min(ha * hb) + fc;
                            return lo.is_finite().then_some(lo);
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Sound unsigned upper bound and may-one bitmask of integer value `v`.
    fn int_range(&self, v: V, facts: &Facts) -> Option<(u32, IntRange)> {
        let mut budget = 64u32;
        self.int_range_in(v, facts, 10, &mut budget)
    }

    fn int_range_in(
        &self,
        v: V,
        facts: &Facts,
        depth: u32,
        budget: &mut u32,
    ) -> Option<(u32, IntRange)> {
        if let Some((bits, k)) = self.int_k(v) {
            return Some((bits, IntRange::exact(bits, k)));
        }
        let bits = self.int_bits(self.type_of(v))?;
        let apply_fact = |mut r: IntRange| {
            if let Some(&cap) = facts.max_u.get(&v) {
                r = r.clamp_max(bits, cap);
            }
            if let Some(&floor) = facts.min_u.get(&v) {
                r = r.clamp_min(bits, floor);
            }
            r
        };
        if depth == 0 || *budget == 0 {
            return Some((bits, apply_fact(IntRange::top(bits))));
        }
        *budget -= 1;
        let V::Inst(i) = v else {
            return Some((bits, apply_fact(IntRange::top(bits))));
        };
        let next_depth = depth - 1;
        let rec = |u: V, budget: &mut u32| self.int_range_in(u, facts, next_depth, budget);
        let range = match &self.insts[i as usize].op {
            Op::Cast(Cast::ZExt, x) => rec(*x, budget)
                .map_or_else(|| IntRange::top(bits), |(_, rx)| IntRange::new(bits, rx.min, rx.max, rx.may_one)),
            Op::Cast(Cast::Trunc, x) => rec(*x, budget).map_or_else(
                || IntRange::top(bits),
                |(_, rx)| {
                    let m = mask(bits);
                    let may_one = rx.may_one & m;
                    let (min, max) = if rx.max <= m { (rx.min, rx.max) } else { (0, may_one) };
                    IntRange::new(bits, min, max, may_one)
                },
            ),
            Op::Cast(Cast::SExt, x) => rec(*x, budget).map_or_else(
                || IntRange::top(bits),
                |(sb, rx)| {
                    if sb > 0 && rx.max < (1u64 << (sb - 1)) {
                        IntRange::new(bits, rx.min, rx.max, rx.may_one)
                    } else {
                        IntRange::top(bits)
                    }
                },
            ),
            Op::Bin(Bin::And, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    IntRange::new(bits, 0, ra.max.min(rb.max), ra.may_one & rb.may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Or, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let min = if (ra.may_one & rb.may_one) == 0 {
                        ra.min.saturating_add(rb.min)
                    } else {
                        ra.min.max(rb.min)
                    };
                    IntRange::new(bits, min, ra.max.saturating_add(rb.max), ra.may_one | rb.may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Xor, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let min = if (ra.may_one & rb.may_one) == 0 {
                        ra.min.saturating_add(rb.min)
                    } else {
                        0
                    };
                    IntRange::new(bits, min, ra.max.saturating_add(rb.max), ra.may_one | rb.may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::LShr, a, b) => match rec(*a, budget) {
                Some((_, ra)) => match self.int_k(*b) {
                    Some((_, sh)) if sh < u64::from(bits) => {
                        IntRange::new(bits, ra.min >> sh, ra.max >> sh, ra.may_one >> sh)
                    }
                    _ => IntRange::new(bits, 0, ra.max, mask(bits)),
                },
                None => IntRange::top(bits),
            },
            Op::Bin(Bin::AShr, a, b) => match rec(*a, budget) {
                Some((_, ra)) if bits > 1 && ra.max < (1u64 << (bits - 1)) => match self.int_k(*b) {
                    Some((_, sh)) if sh < u64::from(bits) => {
                        IntRange::new(bits, ra.min >> sh, ra.max >> sh, ra.may_one >> sh)
                    }
                    _ => IntRange::new(bits, 0, ra.max, mask(bits)),
                },
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Shl, a, b) => match (self.int_k(*b), rec(*a, budget)) {
                (Some((_, sh)), Some((_, ra))) if sh < u64::from(bits) => {
                    let sh = sh as u32;
                    let m = mask(bits);
                    let may_one = ra.may_one.wrapping_shl(sh) & m;
                    let shifted = u128::from(ra.max) << sh;
                    let (min, max) = if shifted <= u128::from(m) {
                        (ra.min << sh, shifted as u64)
                    } else {
                        (0, may_one)
                    };
                    IntRange::new(bits, min, max, may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Add, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let m = mask(bits);
                    let sum = u128::from(ra.max) + u128::from(rb.max);
                    let (min, max) = if sum <= u128::from(m) {
                        (ra.min + rb.min, sum as u64)
                    } else {
                        (0, m)
                    };
                    let may_one = if (ra.may_one & rb.may_one) == 0 {
                        (ra.may_one | rb.may_one) & m
                    } else {
                        let tz = (ra.may_one | rb.may_one).trailing_zeros();
                        low_zero_mask(bits, tz)
                    };
                    IntRange::new(bits, min, max, may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Sub, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let (min, max) = if ra.min >= rb.max {
                        (ra.min - rb.max, ra.max - rb.min)
                    } else {
                        (0, mask(bits))
                    };
                    let tz = (ra.may_one | rb.may_one).trailing_zeros();
                    IntRange::new(bits, min, max, low_zero_mask(bits, tz))
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Mul, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let m = mask(bits);
                    let prod = u128::from(ra.max) * u128::from(rb.max);
                    let (min, max) = if prod <= u128::from(m) {
                        (ra.min * rb.min, prod as u64)
                    } else {
                        (0, m)
                    };
                    let tz = ra
                        .may_one
                        .trailing_zeros()
                        .saturating_add(rb.may_one.trailing_zeros());
                    IntRange::new(bits, min, max, low_zero_mask(bits, tz))
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::UDiv, a, b) => match rec(*a, budget) {
                Some((_, ra)) => match self.int_k(*b) {
                    Some((_, k)) if k > 0 => IntRange::new(bits, ra.min / k, ra.max / k, mask(bits)),
                    _ => IntRange::new(bits, 0, ra.max, mask(bits)),
                },
                None => IntRange::top(bits),
            },
            Op::Bin(Bin::URem, a, b) => match rec(*a, budget) {
                Some((_, ra)) => match self.int_k(*b) {
                    Some((_, k)) if k > 0 => {
                        if ra.max < k {
                            IntRange::new(bits, ra.min, ra.max, ra.may_one)
                        } else {
                            IntRange::new(bits, 0, ra.max.min(k - 1), mask(bits))
                        }
                    }
                    _ => match rec(*b, budget) {
                        Some((_, rb)) => IntRange::new(bits, 0, ra.max.min(rb.max), mask(bits)),
                        None => IntRange::new(bits, 0, ra.max, mask(bits)),
                    },
                },
                None => IntRange::top(bits),
            },
            Op::Select(_, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => IntRange::join(bits, ra, rb),
                _ => IntRange::top(bits),
            },
            Op::Phi(incoming)
                if !incoming.is_empty() && !incoming.iter().any(|&(x, _)| x == v) =>
            {
                let mut joined: Option<IntRange> = None;
                let mut ok = true;
                for &(x, _) in incoming {
                    // Incoming operands hold at their predecessor edges, not
                    // under dominator branch facts that only hold at `v`.
                    let Some((_, rx)) =
                        self.int_range_in(x, &Facts::default(), next_depth, budget)
                    else {
                        ok = false;
                        break;
                    };
                    joined = Some(match joined {
                        None => rx,
                        Some(cur) => IntRange::join(bits, cur, rx),
                    });
                }
                if ok {
                    joined.unwrap_or_else(|| IntRange::top(bits))
                } else {
                    IntRange::top(bits)
                }
            }
            Op::Call(f, args) => {
                let fname = self.funcs.get(*f as usize).map_or("", |fn_| fn_.name.as_str());
                if let Some((_, code)) = args.first().and_then(|&a| self.int_k(a)) {
                    match (code, &args[1..]) {
                        (95, [axis])
                            if fname == "dx.op.threadIdInGroup.i32"
                                && self.threads.is_some()
                                && self.int_k(*axis).is_some_and(|(_, ax)| ax < 3) =>
                        {
                            let dim = self.threads.expect("checked")[self.int_k(*axis).expect("checked").1 as usize];
                            if dim > 0 {
                                IntRange::new(bits, 0, u64::from(dim - 1), mask(bits))
                            } else {
                                IntRange::top(bits)
                            }
                        }
                        (96, [])
                            if fname == "dx.op.flattenedThreadIdInGroup.i32"
                                && self.threads.is_some() =>
                        {
                            let [tx, ty, tz] = self.threads.expect("checked");
                            let tot = u128::from(tx) * u128::from(ty) * u128::from(tz);
                            match tot.checked_sub(1).and_then(|m| u64::try_from(m).ok()) {
                                Some(max_id) => IntRange::new(bits, 0, max_id, mask(bits)),
                                None => IntRange::top(bits),
                            }
                        }
                        (111, [])
                            if fname == "dx.op.waveGetLaneIndex"
                                && self.wave_size.is_some_and(|w| w > 0) =>
                        {
                            let w = self.wave_size.expect("checked");
                            IntRange::new(bits, 0, u64::from(w - 1), mask(bits))
                        }
                        (135, [_])
                            if matches!(fname, "dx.op.waveAllBitCount" | "dx.op.waveAllOp")
                                && self.wave_size.is_some_and(|w| w > 0) =>
                        {
                            let w = self.wave_size.expect("checked");
                            IntRange::new(bits, 0, u64::from(w), mask(bits))
                        }
                        (136, [_])
                            if matches!(fname, "dx.op.wavePrefixBitCount" | "dx.op.wavePrefixOp")
                                && self.wave_size.is_some_and(|w| w > 0) =>
                        {
                            let w = self.wave_size.expect("checked");
                            IntRange::new(bits, 0, u64::from(w - 1), mask(bits))
                        }
                        (37, [a, b]) if fname.starts_with("dx.op.binary.") => match (rec(*a, budget), rec(*b, budget)) {
                            (Some((_, ra)), Some((_, rb)))
                                if bits > 1 && ra.max < (1u64 << (bits - 1)) && rb.max < (1u64 << (bits - 1)) =>
                            {
                                IntRange::new(bits, ra.min.max(rb.min), ra.max.max(rb.max), ra.may_one | rb.may_one)
                            }
                            _ => IntRange::top(bits),
                        },
                        (38, [a, b]) if fname.starts_with("dx.op.binary.") => match (rec(*a, budget), rec(*b, budget)) {
                            (Some((_, ra)), Some((_, rb)))
                                if bits > 1 && ra.max < (1u64 << (bits - 1)) && rb.max < (1u64 << (bits - 1)) =>
                            {
                                IntRange::new(bits, ra.min.min(rb.min), ra.max.min(rb.max), ra.may_one | rb.may_one)
                            }
                            _ => IntRange::top(bits),
                        },
                        (40, [a, b]) if fname.starts_with("dx.op.binary.") => match (rec(*a, budget), rec(*b, budget)) {
                            (Some((_, ra)), Some((_, rb))) => {
                                IntRange::new(bits, ra.min.min(rb.min), ra.max.min(rb.max), ra.may_one | rb.may_one)
                            }
                            _ => IntRange::top(bits),
                        },
                        (39, [a, b]) if fname.starts_with("dx.op.binary.") => match (rec(*a, budget), rec(*b, budget)) {
                            (Some((_, ra)), Some((_, rb))) => {
                                IntRange::new(bits, ra.min.max(rb.min), ra.max.max(rb.max), ra.may_one | rb.may_one)
                            }
                            _ => IntRange::top(bits),
                        },
                        (op @ (51 | 52), [w, off, val]) if fname == "dx.op.tertiary.i32" && bits == 32 => {
                            let signed = op == 51;
                            match self.int_k(*w) {
                                Some((_, wk)) => {
                                    let w31 = (wk & 31) as u32;
                                    if w31 == 0 {
                                        IntRange::exact(bits, 0)
                                    } else if let Some((_, ok)) = self.int_k(*off) {
                                        let o31 = (ok & 31) as u32;
                                        let eff_w = w31.min(32 - o31);
                                        let wm = if eff_w == 32 { u64::from(u32::MAX) } else { (1u64 << eff_w) - 1 };
                                        let sign_bit = 1u64 << (o31 + eff_w - 1);
                                        let rv = rec(*val, budget);
                                        if signed && rv.is_none_or(|(_, r)| (r.may_one & sign_bit) != 0) {
                                            IntRange::top(bits)
                                        } else {
                                            let may_one = rv.map_or(wm, |(_, r)| (r.may_one >> o31) & wm);
                                            IntRange::new(bits, 0, may_one, may_one)
                                        }
                                    } else if !signed {
                                        let wm = (1u64 << w31) - 1;
                                        IntRange::new(bits, 0, wm, wm)
                                    } else {
                                        IntRange::top(bits)
                                    }
                                }
                                None => IntRange::top(bits),
                            }
                        }
                        (118, [x]) if fname.starts_with("dx.op.waveReadLaneFirst.") => {
                            // `WaveReadLaneFirst(x)` reads `x` from an active lane at its
                            // definition point, so drop downstream branch `facts` (as for Phi).
                            self.int_range_in(*x, &Facts::default(), next_depth, budget)
                                .map_or_else(|| IntRange::top(bits), |(_, rx)| rx)
                        }
                        (31, [arg]) if fname.starts_with("dx.op.unaryBits.") => self.int_bits(self.type_of(*arg)).map_or_else(
                            || IntRange::top(bits),
                            |abits| IntRange::new(bits, 0, u64::from(abits), mask(bits)),
                        ),
                        (130, [_]) if fname == "dx.op.legacyF32ToF16" => IntRange::new(bits, 0, 0xFFFF, 0xFFFF),
                        _ => IntRange::top(bits),
                    }
                } else {
                    IntRange::top(bits)
                }
            }
            _ => IntRange::top(bits),
        };
        Some((bits, apply_fact(range)))
    }

    /// Reinterprets `v` as `dst_ty` without a new `Bitcast` when it already
    /// has `dst_ty`, is a `Bitcast` from `dst_ty`, or is a scalar constant.
    fn try_bitcast_value(&mut self, v: V, dst_ty: Ty) -> Option<V> {
        let from = self.type_of(v);
        if from == dst_ty {
            return Some(v);
        }
        if let V::Inst(j) = v
            && let Op::Cast(Cast::Bitcast, inner) = self.insts[j as usize].op
            && self.type_of(inner) == dst_ty
        {
            return Some(inner);
        }
        let V::Const(c) = v else { return None };
        let to_float = matches!(self.types[dst_ty.0 as usize], TypeDef::Float);
        let to_half = matches!(self.types[dst_ty.0 as usize], TypeDef::Half);
        let dst_int_bits = self.int_bits(dst_ty);
        match self.consts[c as usize].1 {
            Const::Int(bits) if to_float && self.int_bits(from) == Some(32) => {
                Some(self.f32(bits as u32))
            }
            Const::Float(bits) if dst_int_bits == Some(32) => {
                Some(self.int_const(dst_ty, i64::from(bits as i32)))
            }
            Const::Int(bits) if to_half && self.int_bits(from) == Some(16) => {
                Some(self.f16(bits as u16))
            }
            Const::Half(bits) if dst_int_bits == Some(16) => {
                Some(self.int_const(dst_ty, i64::from(bits as i16)))
            }
            _ => None,
        }
    }

    /// The constant `x` of the integer type `ty`, kept sign-extended as
    /// [`Module::i32`] and [`Module::bool`] keep theirs.
    fn k(&mut self, ty: Ty, bits: u32, x: u64) -> V {
        self.int_const(ty, signed(bits, x & mask(bits)))
    }

    /// The value instruction `i` is known to have without it, if any: a
    /// constant or an earlier value. May instead give `i` simpler operands
    /// (`changed` says so).
    fn match_mbcnt_clamped_32(&self, v: V) -> Option<V> {
        let V::Inst(idx) = v else {
            return None;
        };
        match &self.insts[idx as usize].op {
            Op::Select(cond, t, f) => {
                let V::Inst(ci) = *cond else { return None };
                let Op::Cmp(p, x, k) = self.insts[ci as usize].op else {
                    return None;
                };
                if self.int_k(k) != Some((32, 32)) {
                    return None;
                }
                match p {
                    pred::IUGE if self.int_k(*t) == Some((32, 32)) && *f == x => Some(x),
                    pred::IULT if self.int_k(*f) == Some((32, 32)) && *t == x => Some(x),
                    _ => None,
                }
            }
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.binary.i32" => {
                let [op_v, a, b] = args.as_slice() else {
                    return None;
                };
                if self.int_k(*op_v) != Some((32, 40)) {
                    return None;
                }
                if self.int_k(*b) == Some((32, 32)) {
                    Some(*a)
                } else if self.int_k(*a) == Some((32, 32)) {
                    Some(*b)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn match_mbcnt_excess_32(&self, v: V) -> Option<V> {
        let V::Inst(idx) = v else {
            return None;
        };
        let Op::Select(cond, t, f) = self.insts[idx as usize].op else {
            return None;
        };
        let V::Inst(ci) = cond else { return None };
        let Op::Cmp(p, x, k) = self.insts[ci as usize].op else {
            return None;
        };
        if self.int_k(k) != Some((32, 32)) {
            return None;
        }
        let is_sub_32 = |sub_v: V| -> bool {
            let V::Inst(si) = sub_v else { return false };
            matches!(
                self.insts[si as usize].op,
                Op::Bin(Bin::Sub, a, b) if a == x && self.int_k(b) == Some((32, 32))
            )
        };
        match p {
            pred::IULT if self.int_k(t) == Some((32, 0)) && is_sub_32(f) => Some(x),
            pred::IUGE if self.int_k(f) == Some((32, 0)) && is_sub_32(t) => Some(x),
            _ => None,
        }
    }

    fn u32_upper_bound(&self, v: V, depth: u32) -> u32 {
        if let Some((32, k)) = self.int_k(v) {
            return k as u32;
        }
        if depth == 0 {
            return u32::MAX;
        }
        let V::Inst(idx) = v else {
            return u32::MAX;
        };
        match &self.insts[idx as usize].op {
            Op::Bin(Bin::And, a, b) => self
                .u32_upper_bound(*a, depth - 1)
                .min(self.u32_upper_bound(*b, depth - 1)),
            Op::Bin(Bin::LShr, a, b) => {
                if let Some((32, sh)) = self.int_k(*b)
                    && sh < 32
                {
                    self.u32_upper_bound(*a, depth - 1) >> sh
                } else {
                    u32::MAX
                }
            }
            Op::Bin(Bin::Add, a, b) => self
                .u32_upper_bound(*a, depth - 1)
                .saturating_add(self.u32_upper_bound(*b, depth - 1)),
            Op::Cast(Cast::ZExt, x) => {
                if let Some(from_bits) = self.int_bits(self.type_of(*x))
                    && from_bits < 32
                {
                    let src_max = ((1u64 << from_bits) - 1) as u32;
                    self.u32_upper_bound(*x, depth - 1).min(src_max)
                } else {
                    u32::MAX
                }
            }
            Op::Select(_cond, t, f) => {
                if let Some(x) = self.match_mbcnt_excess_32(v) {
                    let ub = self.u32_upper_bound(x, depth - 1);
                    if ub < u32::MAX {
                        return ub.saturating_sub(32);
                    }
                }
                self.u32_upper_bound(*t, depth - 1)
                    .max(self.u32_upper_bound(*f, depth - 1))
            }
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.binary.i32" => {
                if let [op_v, a, b] = args.as_slice()
                    && self.int_k(*op_v) == Some((32, 40))
                {
                    self.u32_upper_bound(*a, depth - 1)
                        .min(self.u32_upper_bound(*b, depth - 1))
                } else {
                    u32::MAX
                }
            }
            _ => u32::MAX,
        }
    }

    fn split_add_sub_k(&self, bits: u32, v: V) -> Option<(V, u64)> {
        let V::Inst(id) = v else { return None };
        match self.insts[id as usize].op {
            Op::Bin(Bin::Add, a, b) => {
                if let Some((b_bits, kb)) = self.int_k(b)
                    && b_bits == bits
                {
                    Some((a, kb))
                } else if let Some((a_bits, ka)) = self.int_k(a)
                    && a_bits == bits
                {
                    Some((b, ka))
                } else {
                    None
                }
            }
            Op::Bin(Bin::Sub, a, b) => {
                if let Some((b_bits, kb)) = self.int_k(b)
                    && b_bits == bits
                {
                    Some((a, kb.wrapping_neg()))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Exact set-theoretic relation between two integer constant comparisons
    /// `a` and `b` on the same operand `(x, bits)` in a shared signed or
    /// unsigned domain: `(a_implies_b, b_implies_a, disjoint, exhaustive)`.
    fn icmp_pair_rel(&self, a: V, b: V) -> Option<(bool, bool, bool, bool)> {
        #[derive(Clone, Copy)]
        struct Set {
            inv: bool,
            lo: u64,
            hi: u64,
            max: u64,
        }
        impl Set {
            fn ranges(self) -> [Option<(u64, u64)>; 2] {
                if !self.inv {
                    [Some((self.lo, self.hi)), None]
                } else {
                    let left = (self.lo > 0).then(|| (0, self.lo - 1));
                    let right = (self.hi < self.max).then(|| (self.hi + 1, self.max));
                    [left, right]
                }
            }
            fn comp(self) -> Self {
                Self { inv: !self.inv, ..self }
            }
            fn disjoint(self, other: Self) -> bool {
                for r1 in self.ranges().into_iter().flatten() {
                    for r2 in other.ranges().into_iter().flatten() {
                        if !(r1.1 < r2.0 || r2.1 < r1.0) {
                            return false;
                        }
                    }
                }
                true
            }
        }
        let parse = |v: V| -> Option<(V, u32, u8, u64)> {
            let V::Inst(id) = v else { return None };
            let Op::Cmp(p, lhs, rhs) = self.insts[id as usize].op else {
                return None;
            };
            if p < pred::EQ {
                return None;
            }
            let (x, k, np) = if let Some((_, k)) = self.int_k(rhs) {
                (lhs, k, p)
            } else if let Some((_, k)) = self.int_k(lhs) {
                (rhs, k, swap_int_pred(p))
            } else {
                return None;
            };
            let bits = self.int_bits(self.type_of(x))?;
            if bits == 0 || bits > 64 {
                return None;
            }
            Some((x, bits, np, k & mask(bits)))
        };
        let (x1, bits1, p1, k1) = parse(a)?;
        let (x2, bits2, p2, k2) = parse(b)?;
        if x1 != x2 || bits1 != bits2 {
            return None;
        }
        let is_signed = |p: u8| matches!(p, pred::SGT | pred::SGE | pred::SLT | pred::SLE);
        let is_unsigned = |p: u8| matches!(p, pred::IUGT | pred::IUGE | pred::IULT | pred::IULE);
        if (is_signed(p1) && is_unsigned(p2)) || (is_unsigned(p1) && is_signed(p2)) {
            return None;
        }
        let signed_space = is_signed(p1) || is_signed(p2);
        let max = mask(bits1);
        let sign_bit = 1u64 << (bits1 - 1);
        let to_set = |p: u8, k: u64| -> Set {
            let ku = if signed_space { k ^ sign_bit } else { k };
            let up = match p {
                pred::SLT => pred::IULT,
                pred::SLE => pred::IULE,
                pred::SGT => pred::IUGT,
                pred::SGE => pred::IUGE,
                other => other,
            };
            match up {
                pred::EQ => Set { inv: false, lo: ku, hi: ku, max },
                pred::NE => Set { inv: true, lo: ku, hi: ku, max },
                pred::IULT => {
                    if ku == 0 {
                        Set { inv: true, lo: 0, hi: max, max }
                    } else {
                        Set { inv: false, lo: 0, hi: ku - 1, max }
                    }
                }
                pred::IULE => Set { inv: false, lo: 0, hi: ku, max },
                pred::IUGT => {
                    if ku == max {
                        Set { inv: true, lo: 0, hi: max, max }
                    } else {
                        Set { inv: false, lo: ku + 1, hi: max, max }
                    }
                }
                pred::IUGE => Set { inv: false, lo: ku, hi: max, max },
                _ => unreachable!(),
            }
        };
        let s1 = to_set(p1, k1);
        let s2 = to_set(p2, k2);
        let a_imp_b = s1.disjoint(s2.comp());
        let b_imp_a = s2.disjoint(s1.comp());
        let disj = s1.disjoint(s2);
        let exh = s1.comp().disjoint(s2.comp());
        Some((a_imp_b, b_imp_a, disj, exh))
    }

    fn simplify(
        &mut self,
        i: u32,
        facts: &Facts,
        changed: &mut bool,
        emit_before: &mut Option<u32>,
    ) -> Option<V> {
        let ty = self.insts[i as usize].ty;
        if self.legacy.contains(&i) {
            let (repl_v, new_cmp) = self.legacy_product(i, facts, changed);
            if let Some(v) = repl_v {
                return Some(v);
            }
            if let Some(cmp_id) = new_cmp {
                *emit_before = Some(cmp_id);
            }
        }
        match self.insts[i as usize].op {
            Op::Bin(op, a, b) => {
                // Floats: `x + 0.0`, `x * 1.0` and the like are not `x` for
                // every `x` (a negative zero, a signalling NaN).
                let bits = self.int_bits(ty)?;
                let (ka, kb) = (self.int_k(a).map(|k| k.1), self.int_k(b).map(|k| k.1));
                let all = mask(bits);
                if let (Some(x), Some(y)) = (ka, kb) {
                    // A shift by the width or more and a division by zero
                    // have no defined result: left as they are.
                    let amount = u32::try_from(y).ok().filter(|&y| y < bits);
                    let r = match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                        Bin::Shl => x << amount?,
                        Bin::LShr => x >> amount?,
                        Bin::AShr => (signed(bits, x) >> amount?) as u64,
                        Bin::UDiv if y != 0 => x / y,
                        Bin::URem if y != 0 => x % y,
                        _ => return None,
                    };
                    return Some(self.k(ty, bits, r));
                }
                match (op, ka, kb) {
                    (
                        Bin::Add | Bin::Sub | Bin::Or | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                        _,
                        Some(0),
                    ) => Some(a),
                    (Bin::Add | Bin::Or | Bin::Xor, Some(0), _) => Some(b),
                    (Bin::Mul | Bin::UDiv, _, Some(1)) => Some(a),
                    (Bin::Mul, Some(1), _) => Some(b),
                    (Bin::Mul | Bin::And, _, Some(0)) => Some(b),
                    (Bin::Mul | Bin::And, Some(0), _) => Some(a),
                    (Bin::And, _, Some(m)) if m == all => Some(a),
                    (Bin::And, Some(m), _) if m == all => Some(b),
                    (Bin::Or, _, Some(m)) if m == all => Some(b),
                    (Bin::Or, Some(m), _) if m == all => Some(a),
                    (Bin::And | Bin::Or, _, _) if a == b => Some(a),
                    (Bin::And | Bin::Or, _, _) if bits == 1 => {
                        if self.bool_not(a) == Some(b) || self.bool_not(b) == Some(a) {
                            return Some(self.bool(op == Bin::Or));
                        }
                        // Combine two float comparisons of the same operands into one
                        // (`fcmp` predicates 0..=15 are a 4-bit mask: EQ|GT|LT|UNO).
                        // Never emit `pred::ONE` (AMD D3D12 treats it as `UNE`); emit
                        // `pred::UNE` for `OLT | OGT` only when both operands are finite.
                        if let (V::Inst(ai), V::Inst(bi)) = (a, b)
                            && let (&Op::Cmp(p1, x1, y1), &Op::Cmp(p2, x2, y2)) =
                                (&self.insts[ai as usize].op, &self.insts[bi as usize].op)
                            && p1 <= pred::TRUE
                            && p2 <= pred::TRUE
                        {
                            let swap_fp = |pred_v: u8| -> u8 {
                                (pred_v & 9) | ((pred_v & 2) << 1) | ((pred_v & 4) >> 1)
                            };
                            let p2_aligned = if x1 == x2 && y1 == y2 {
                                Some(p2)
                            } else if x1 == y2 && y1 == x2 {
                                Some(swap_fp(p2))
                            } else {
                                None
                            };
                            if let Some(p2a) = p2_aligned {
                                let mut comb = if op == Bin::Or { p1 | p2a } else { p1 & p2a };
                                if comb == pred::FALSE {
                                    return Some(self.bool(false));
                                }
                                if comb == pred::TRUE {
                                    return Some(self.bool(true));
                                }
                                if comb == pred::ONE {
                                    if !(self.bounded_late(x1) && self.bounded_late(y1)) {
                                        return None;
                                    }
                                    comb = pred::UNE;
                                }
                                self.insts[i as usize].op = Op::Cmp(comb, x1, y1);
                                *changed = true;
                            }
                        }
                        if let Some((a_imp_b, b_imp_a, disj, exh)) = self.icmp_pair_rel(a, b) {
                            if op == Bin::And {
                                if disj {
                                    return Some(self.bool(false));
                                }
                                if a_imp_b {
                                    return Some(a);
                                }
                                if b_imp_a {
                                    return Some(b);
                                }
                            } else {
                                if exh {
                                    return Some(self.bool(true));
                                }
                                if a_imp_b {
                                    return Some(b);
                                }
                                if b_imp_a {
                                    return Some(a);
                                }
                            }
                        }
                        // Mesh `emit_indices` duplicate bounds-check elimination:
                        // `culled = (sel <s 0) | ((sel >> sh) & m >=u nv)` where
                        // `sel = select(oob, neg_k, raw)` and `oob` already tests
                        // `raw_component >=u nv` (or `nv <=u raw_component`) with
                        // `((raw >> sh) & m) <=u raw_component`.
                        if op == Bin::Or && bits == 1 {
                            if self.or_implied_by_oob_select(a, b, facts) {
                                return Some(a);
                            }
                            if self.or_implied_by_oob_select(b, a, facts) {
                                return Some(b);
                            }
                        }
                        None
                    }
                    (Bin::Sub | Bin::Xor, _, _) if a == b => Some(self.k(ty, bits, 0)),
                    (Bin::Shl, _, Some(kb)) if (bits == 32 || bits == 16) && kb > 0 && kb < u64::from(bits) => {
                        // Bit-exact `shl(a, kb) -> 0` when all settable bits shift out.
                        if self
                            .int_range(a, facts)
                            .is_some_and(|(_, ra)| (ra.may_one.wrapping_shl(kb as u32) & all) == 0)
                        {
                            return Some(self.k(ty, bits, 0));
                        }
                        if let V::Inst(oi) = a
                            && let Op::Bin(Bin::Or, u, v) = self.insts[oi as usize].op
                        {
                            if self
                                .int_range(u, facts)
                                .is_some_and(|(_, ru)| (ru.may_one.wrapping_shl(kb as u32) & all) == 0)
                            {
                                self.insts[i as usize].op = Op::Bin(Bin::Shl, v, b);
                                *changed = true;
                                return None;
                            }
                            if self
                                .int_range(v, facts)
                                .is_some_and(|(_, rv)| (rv.may_one.wrapping_shl(kb as u32) & all) == 0)
                            {
                                self.insts[i as usize].op = Op::Bin(Bin::Shl, u, b);
                                *changed = true;
                                return None;
                            }
                        }
                        if let V::Inst(si) = a
                            && let Op::Bin(Bin::Shl, _, sh_kv) = self.insts[si as usize].op
                            && let Some((sb, ka)) = self.int_k(sh_kv)
                            && sb == bits
                            && ka + kb >= u64::from(bits)
                        {
                            return Some(self.k(ty, bits, 0));
                        }
                        if let V::Inst(si) = a
                            && let Op::Bin(Bin::LShr, x, shr_kv) = self.insts[si as usize].op
                            && let Some((sb, ka)) = self.int_k(shr_kv)
                            && sb == bits
                            && ka == kb
                        {
                            let low_bits = (1u64 << kb) - 1;
                            if self
                                .int_range(x, facts)
                                .is_some_and(|(_, rx)| (rx.may_one & low_bits) == 0)
                            {
                                return Some(x);
                            }
                            let hi_mask = self.k(ty, bits, all & !low_bits);
                            self.insts[i as usize].op = Op::Bin(Bin::And, x, hi_mask);
                            *changed = true;
                            return None;
                        }
                        None
                    }
                    (Bin::AShr, _, Some(kb)) if (bits == 32 || bits == 16) && kb > 0 && kb < u64::from(bits) => {
                        if let V::Inst(si) = a
                            && let Op::Bin(Bin::Shl, x, shl_kv) = self.insts[si as usize].op
                            && let Some((sb, ka)) = self.int_k(shl_kv)
                            && sb == bits
                            && ka == kb
                            && self
                                .int_range(x, facts)
                                .is_some_and(|(_, rx)| rx.max < (1u64 << (u64::from(bits) - ka - 1)))
                        {
                            return Some(x);
                        }
                        None
                    }
                    (Bin::LShr, _, Some(kb)) if (bits == 32 || bits == 16) && kb > 0 && kb < u64::from(bits) => {
                        if let V::Inst(si) = a
                            && let Op::Bin(Bin::Shl, x, shl_kv) = self.insts[si as usize].op
                            && let Some((sb, ka)) = self.int_k(shl_kv)
                            && sb == bits
                            && ka > 0
                            && ka < u64::from(bits)
                        {
                            let no_loss = self
                                .int_range(x, facts)
                                .is_some_and(|(_, rx)| rx.max <= (all >> (ka as u32)));
                            if no_loss {
                                if ka == kb {
                                    return Some(x);
                                } else if ka < kb {
                                    let diff = self.k(ty, bits, kb - ka);
                                    self.insts[i as usize].op = Op::Bin(Bin::LShr, x, diff);
                                    *changed = true;
                                    return None;
                                } else {
                                    let diff = self.k(ty, bits, ka - kb);
                                    self.insts[i as usize].op = Op::Bin(Bin::Shl, x, diff);
                                    *changed = true;
                                    return None;
                                }
                            }
                            // Unconditionally bit-exact for all `x`: `lshr(shl(x, k), k) == and(x, mask(bits - k))`.
                            if ka == kb {
                                let low_mask = self.k(ty, bits, all >> (kb as u32));
                                self.insts[i as usize].op = Op::Bin(Bin::And, x, low_mask);
                                *changed = true;
                                return None;
                            }
                        }
                        if bits != 32 {
                            return None;
                        }
                        // Unconditional zero-carry fold: `lshr(add(base, k), r) -> lshr(base, r)`
                        // when `0 < k < (1 << r)` and `base` has all low `r` bits known 0
                        // (`base + k == base | k` with zero carry into bit `r` for ALL 32-bit `base`).
                        if let V::Inst(ai) = a
                            && let Op::Bin(Bin::Add, u, v) = self.insts[ai as usize].op
                            && let Some((base_v, add_k)) = match (self.int_k(u), self.int_k(v)) {
                                (None, Some((32, k))) => Some((u, k)),
                                (Some((32, k)), None) => Some((v, k)),
                                _ => None,
                            }
                            && add_k > 0
                            && add_k < (1u64 << kb)
                            && self
                                .int_range(base_v, facts)
                                .is_some_and(|(_, rb)| (rb.may_one & ((1u64 << kb) - 1)) == 0)
                        {
                            self.insts[i as usize].op = Op::Bin(Bin::LShr, base_v, b);
                            *changed = true;
                            return None;
                        }
                        // Distribute `lshr(add(shl(x, s), k), r)` -> `add(shl(x, s - r), k >> r)`
                        // when `s >= r`, `k < (1 << s)`, `(k & ((1 << r) - 1)) == 0`, and
                        // `x << s` does not lose top bits (zero carry and zero shift loss).
                        if let V::Inst(ai) = a
                            && let Op::Bin(Bin::Add, u, v) = self.insts[ai as usize].op
                            && let Some((base_v, add_k)) = match (self.int_k(u), self.int_k(v)) {
                                (None, Some((32, k))) => Some((u, k)),
                                (Some((32, k)), None) => Some((v, k)),
                                _ => None,
                            }
                            && add_k != 0
                            && (add_k & ((1u64 << kb) - 1)) == 0
                            && let V::Inst(si) = base_v
                            && let Op::Bin(Bin::Shl, x, shl_kv) = self.insts[si as usize].op
                            && let Some((32, ka)) = self.int_k(shl_kv)
                            && ka >= kb
                            && ka < 32
                            && add_k < (1u64 << ka)
                            && self
                                .int_range(x, facts)
                                .is_some_and(|(_, rx)| rx.max <= u64::from(u32::MAX >> (ka as u32)))
                        {
                            let shifted_k = self.k(ty, 32, add_k >> kb);
                            let lhs = if ka == kb {
                                x
                            } else {
                                let diff = self.k(ty, 32, ka - kb);
                                let shl_id = self.insts.len() as u32;
                                self.insts.push(super::Inst {
                                    ty,
                                    flags: 0,
                                    op: Op::Bin(Bin::Shl, x, diff),
                                    precise: false,
                                });
                                *emit_before = Some(shl_id);
                                V::Inst(shl_id)
                            };
                            self.insts[i as usize].op = Op::Bin(Bin::Add, lhs, shifted_k);
                            *changed = true;
                        }
                        // Bit-exact `lshr(a, kb) -> 0` when all bits at `>= kb` are known zero.
                        if kb < u64::from(bits)
                            && self.int_range(a, facts).is_some_and(|(_, ra)| (ra.may_one >> kb) == 0)
                        {
                            return Some(self.k(ty, bits, 0));
                        }
                        // Bit-exact `lshr(or(u, v), kb)`: drop an arm whose bits all
                        // shift out (`may_one >> kb == 0`), e.g. mesh `m0 = (np << 12) | nv`.
                        if let V::Inst(oi) = a
                            && let Op::Bin(Bin::Or, u, v) = self.insts[oi as usize].op
                        {
                            if self.int_range(v, facts).is_some_and(|(_, rv)| (rv.may_one >> kb) == 0) {
                                self.insts[i as usize].op = Op::Bin(Bin::LShr, u, b);
                                *changed = true;
                                return None;
                            }
                            if self.int_range(u, facts).is_some_and(|(_, ru)| (ru.may_one >> kb) == 0) {
                                self.insts[i as usize].op = Op::Bin(Bin::LShr, v, b);
                                *changed = true;
                                return None;
                            }
                        }
                        None
                    }
                    // `And(ZExt(x: i16), 0xFFFF)` -> `ZExt(x: i16)`, plus sound bitmask elimination.
                    (Bin::And, None, Some(m)) | (Bin::And, Some(m), None) => {
                        let (non_k, kv) = if ka.is_none() { (a, b) } else { (b, a) };
                        if bits == 32
                            && let V::Inst(li) = non_k
                            && let Op::Bin(Bin::LShr, sv, lshr_kv) = self.insts[li as usize].op
                            && let Some((32, k_sh)) = self.int_k(lshr_kv)
                            && k_sh > 0
                            && k_sh < 32
                        {
                            if let V::Inst(si) = sv
                                && let Op::Bin(Bin::Shl, x, shl_kv) = self.insts[si as usize].op
                                && self.int_k(shl_kv) == Some((32, k_sh))
                                && ((m as u32) >> (32 - k_sh)) == 0
                            {
                                self.insts[i as usize].op = Op::Bin(Bin::And, x, kv);
                                *changed = true;
                                return None;
                            }
                            // Unwrap bit-slice extraction through disjoint `Or` / `And` / `Shl` / `LShr`
                            // (e.g. mesh `emitIndices` unpacking `(i0 | (i1<<10) | (i2<<20))`).
                            if m > 0
                                && m < u64::from(u32::MAX)
                                && (m + 1).is_power_of_two()
                            {
                                let w = m.trailing_ones();
                                if (k_sh as u32) + w <= 32
                                    && let Some((new_val, new_off, new_mask)) =
                                        self.unwrap_bit_slice(sv, k_sh as u32, w, facts)
                                {
                                    if new_mask == 0 {
                                        return Some(self.k(ty, 32, 0));
                                    }
                                    if new_off == 0 {
                                        let km = self.k(ty, 32, u64::from(new_mask));
                                        self.insts[i as usize].op = Op::Bin(Bin::And, new_val, km);
                                        *changed = true;
                                        return None;
                                    }
                                    if let Some(&ubfe_fn) = self.func_ids.get("dx.op.tertiary.i32") {
                                        let new_w = new_mask.trailing_ones();
                                        let op_ubfe = self.k(ty, 32, 52);
                                        let wv = self.k(ty, 32, u64::from(new_w));
                                        let ov = self.k(ty, 32, u64::from(new_off));
                                        self.insts[i as usize].op =
                                            Op::Call(ubfe_fn, vec![op_ubfe, wv, ov, new_val]);
                                        *changed = true;
                                        return None;
                                    }
                                    if emit_before.is_none() {
                                        let ov = self.k(ty, 32, u64::from(new_off));
                                        let km = self.k(ty, 32, u64::from(new_mask));
                                        let sh_id = self.insts.len() as u32;
                                        self.insts.push(super::Inst {
                                            ty,
                                            flags: 0,
                                            op: Op::Bin(Bin::LShr, new_val, ov),
                                            precise: false,
                                        });
                                        *emit_before = Some(sh_id);
                                        self.insts[i as usize].op =
                                            Op::Bin(Bin::And, V::Inst(sh_id), km);
                                        *changed = true;
                                        return None;
                                    }
                                }
                            }
                            // Unconditional aligned low-bit extraction:
                            // `((base + k) >> k_sh) & m == ((k as u32) >> k_sh) & (m as u32)`
                            // whenever `base` is a multiple of `1 << top` (`top = k_sh + bit_width(m) <= 32`).
                            if m > 0
                                && let V::Inst(ai) = sv
                                && let Op::Bin(Bin::Add, u, v) = self.insts[ai as usize].op
                                && let Some((base_v, add_k)) = match (self.int_k(u), self.int_k(v)) {
                                    (None, Some((32, k))) => Some((u, k)),
                                    (Some((32, k)), None) => Some((v, k)),
                                    _ => None,
                                }
                            {
                                let top = k_sh + u64::from(64 - m.leading_zeros());
                                if top <= 32 {
                                    let align_mask = if top == 32 {
                                        u64::from(u32::MAX)
                                    } else {
                                        (1u64 << top) - 1
                                    };
                                    if self
                                        .int_range(base_v, facts)
                                        .is_some_and(|(_, rb)| (rb.may_one & align_mask) == 0)
                                    {
                                        return Some(self.k(
                                            ty,
                                            32,
                                            u64::from(((add_k as u32) >> k_sh) & (m as u32)),
                                        ));
                                    }
                                }
                            }
                        }
                        if bits == 32
                            && m > 0
                            && let V::Inst(ai) = non_k
                            && let Op::Bin(Bin::Add, u, v) = self.insts[ai as usize].op
                            && let Some((base_v, add_k)) = match (self.int_k(u), self.int_k(v)) {
                                (None, Some((32, k))) => Some((u, k)),
                                (Some((32, k)), None) => Some((v, k)),
                                _ => None,
                            }
                        {
                            let top = u64::from(64 - m.leading_zeros());
                            if top <= 32 {
                                let align_mask = if top == 32 {
                                    u64::from(u32::MAX)
                                } else {
                                    (1u64 << top) - 1
                                };
                                if self
                                    .int_range(base_v, facts)
                                    .is_some_and(|(_, rb)| (rb.may_one & align_mask) == 0)
                                {
                                    return Some(self.k(ty, 32, add_k & m));
                                }
                            }
                        }
                        if bits == 32
                            && (m as u32) < u32::MAX
                            && (m as u32 + 1).is_power_of_two()
                            && self.u32_upper_bound(non_k, 4) <= m as u32
                        {
                            return Some(non_k);
                        }
                        if let Some((_, r)) = self.int_range(non_k, facts) {
                            if (r.may_one & m) == 0 {
                                return Some(self.k(ty, bits, 0));
                            }
                            if (r.may_one & !m) == 0 {
                                return Some(non_k);
                            }
                        }
                        if let V::Inst(zi) = non_k
                            && let Op::Cast(Cast::ZExt, inner) = self.insts[zi as usize].op
                            && let Some(src_bits) = self.int_bits(self.type_of(inner))
                            && src_bits < bits
                            && (m & mask(src_bits)) == mask(src_bits)
                        {
                            return Some(non_k);
                        }
                        // Bit-exact `and(or(u, v), m)`: drop an arm that has zero
                        // bits overlapping `m`, e.g. mesh `m0 = (np << 12) | nv`.
                        if let V::Inst(oi) = non_k
                            && let Op::Bin(Bin::Or, u, v) = self.insts[oi as usize].op
                        {
                            if self.int_range(u, facts).is_some_and(|(_, ru)| (ru.may_one & m) == 0) {
                                self.insts[i as usize].op = Op::Bin(Bin::And, v, kv);
                                *changed = true;
                                return None;
                            }
                            if self.int_range(v, facts).is_some_and(|(_, rv)| (rv.may_one & m) == 0) {
                                self.insts[i as usize].op = Op::Bin(Bin::And, u, kv);
                                *changed = true;
                                return None;
                            }
                        }
                        // Reassociate `And(And(x, k1), k2) -> And(x, k1 & k2)`.
                        if let V::Inst(ai) = non_k
                            && let Op::Bin(Bin::And, x, y) = self.insts[ai as usize].op
                        {
                            let inner_k = match (self.int_k(x), self.int_k(y)) {
                                (None, Some((_, k1))) => Some((x, k1)),
                                (Some((_, k1)), None) => Some((y, k1)),
                                _ => None,
                            };
                            if let Some((base, k1)) = inner_k {
                                let combined = self.k(ty, bits, k1 & m);
                                self.insts[i as usize].op = Op::Bin(Bin::And, base, combined);
                                *changed = true;
                            }
                        }
                        None
                    }
                    // Reassociate `Add((x +/- k1), k2)` and `Sub((x +/- k1), k2)`.
                    (Bin::Add, None, Some(k2)) | (Bin::Add, Some(k2), None) => {
                        let non_k = if ka.is_none() { a } else { b };
                        if let Some((base, k1)) = self.split_add_sub_k(bits, non_k) {
                            let net = k1.wrapping_add(k2) & all;
                            if net == 0 {
                                return Some(base);
                            }
                            let combined = self.k(ty, bits, net);
                            self.insts[i as usize].op = Op::Bin(Bin::Add, base, combined);
                            *changed = true;
                        }
                        None
                    }
                    (Bin::Sub, None, Some(k2)) => {
                        if let Some((base, k1)) = self.split_add_sub_k(bits, a) {
                            let net = k1.wrapping_sub(k2) & all;
                            if net == 0 {
                                return Some(base);
                            }
                            let combined = self.k(ty, bits, net);
                            self.insts[i as usize].op = Op::Bin(Bin::Add, base, combined);
                            *changed = true;
                        }
                        None
                    }
                    // Reassociate `Or(Or(x, k1), k2) -> Or(x, k1 | k2)`.
                    (Bin::Or, None, Some(k2)) | (Bin::Or, Some(k2), None) => {
                        let non_k = if ka.is_none() { a } else { b };
                        if let V::Inst(ai) = non_k
                            && let Op::Bin(Bin::Or, x, y) = self.insts[ai as usize].op
                        {
                            let inner_k = match (self.int_k(x), self.int_k(y)) {
                                (None, Some((_, k1))) => Some((x, k1)),
                                (Some((_, k1)), None) => Some((y, k1)),
                                _ => None,
                            };
                            if let Some((base, k1)) = inner_k {
                                let combined = self.k(ty, bits, k1 | k2);
                                self.insts[i as usize].op = Op::Bin(Bin::Or, base, combined);
                                *changed = true;
                            }
                        }
                        None
                    }
                    (Bin::Add | Bin::Or, None, None) => {
                        let masked_bits = |v: V| -> Option<(V, u64)> {
                            let V::Inst(vi) = v else { return None };
                            match self.insts[vi as usize].op {
                                Op::Bin(Bin::And, u, w) => match (self.int_k(u), self.int_k(w)) {
                                    (None, Some((_, km))) => Some((u, km & all)),
                                    (Some((_, km)), None) => Some((w, km & all)),
                                    _ => None,
                                },
                                Op::Bin(Bin::Shl, u, sh1) => {
                                    let (_, k1) = self.int_k(sh1)?;
                                    if k1 == 0 || k1 >= u64::from(bits) {
                                        return None;
                                    }
                                    let V::Inst(ui) = u else { return None };
                                    let Op::Bin(Bin::LShr, base, sh2) = self.insts[ui as usize].op
                                    else {
                                        return None;
                                    };
                                    (self.int_k(sh2) == Some((bits, k1)))
                                        .then(|| (base, all & !((1u64 << k1) - 1)))
                                }
                                _ => None,
                            }
                        };
                        if let (Some((x1, m1)), Some((x2, m2))) = (masked_bits(a), masked_bits(b))
                            && x1 == x2
                            && ((m1 | m2) & all) == all
                            && (op == Bin::Or || (m1 & m2) == 0)
                        {
                            return Some(x1);
                        }
                        if op == Bin::Add {
                            if let (Some(x1), Some(x2)) =
                                (self.match_mbcnt_clamped_32(a), self.match_mbcnt_excess_32(b))
                                && x1 == x2
                            {
                                return Some(x1);
                            }
                            if let (Some(x1), Some(x2)) =
                                (self.match_mbcnt_clamped_32(b), self.match_mbcnt_excess_32(a))
                                && x1 == x2
                            {
                                return Some(x1);
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Op::Cmp(p, a, b) if p <= pred::TRUE => {
                // Two float constants compare one way (`v_mul_legacy` asks
                // whether its constant factor is zero).
                if let (V::Const(x), V::Const(y)) = (a, b)
                    && let (Const::Float(x), Const::Float(y)) =
                        (&self.consts[x as usize].1, &self.consts[y as usize].1)
                {
                    let (x, y) = (f32::from_bits(*x), f32::from_bits(*y));
                    let unordered = x.is_nan() || y.is_nan();
                    // Bits 0-2 of a predicate: equal, greater, less; bit 3:
                    // or unordered.
                    let holds = if unordered {
                        p & 8 != 0
                    } else {
                        (p & 1 != 0 && x == y) || (p & 2 != 0 && x > y) || (p & 4 != 0 && x < y)
                    };
                    return Some(self.bool(holds));
                }
                // One operand is a finite constant and the other is provably
                // finite with a strict magnitude bound (e.g. `fptoui`/`fptosi`
                // overflow checks `x > 4294967040.0` / `x > 2147483520.0`).
                let swap_fp = |pred_v: u8| -> u8 {
                    let eq = pred_v & 1;
                    let gt = (pred_v & 2) << 1;
                    let lt = (pred_v & 4) >> 1;
                    (pred_v & 8) | eq | gt | lt
                };
                let (x, k, np) = if let Some(kb) = self.float_k(b).filter(|k| k.is_finite()) {
                    (a, kb, p)
                } else {
                    let ka = self.float_k(a).filter(|k| k.is_finite())?;
                    (b, ka, swap_fp(p))
                };
                if let Some(exp) = self.bounded_in(x, 12, true) {
                    let bound = 2.0f32.powf(exp);
                    if k > 0.0 && bound < k {
                        // Strictly `x < k` and `x` is finite (not NaN).
                        let holds = match np {
                            pred::OGT | pred::UGT | pred::OGE | pred::UGE | pred::OEQ | pred::UEQ => {
                                Some(false)
                            }
                            pred::OLT | pred::ULT | pred::OLE | pred::ULE | pred::ONE | pred::UNE => {
                                Some(true)
                            }
                            _ => None,
                        };
                        if let Some(h) = holds {
                            return Some(self.bool(h));
                        }
                    } else if k < 0.0 && bound < -k {
                        // Strictly `x > k` and `x` is finite (not NaN).
                        let holds = match np {
                            pred::OLT | pred::ULT | pred::OLE | pred::ULE | pred::OEQ | pred::UEQ => {
                                Some(false)
                            }
                            pred::OGT | pred::UGT | pred::OGE | pred::UGE | pred::ONE | pred::UNE => {
                                Some(true)
                            }
                            _ => None,
                        };
                        if let Some(h) = holds {
                            return Some(self.bool(h));
                        }
                    } else if k == 0.0 && self.exact_nonneg(x, 12, true) {
                        // `x >= 0.0` and `x` is finite (not NaN).
                        let holds = match np {
                            pred::OLT | pred::ULT => Some(false),
                            pred::OGE | pred::UGE => Some(true),
                            _ => None,
                        };
                        if let Some(h) = holds {
                            return Some(self.bool(h));
                        }
                    }
                } else if k > 0.0
                    && let Some(hi) = self.exact_non_nan_upper(x, 8)
                    && hi < k
                {
                    // `x` is non-NaN and strictly `< k` (even if `x` can be `-inf`).
                    let holds = match np {
                        pred::OGT | pred::UGT | pred::OGE | pred::UGE | pred::OEQ | pred::UEQ => {
                            Some(false)
                        }
                        pred::OLT | pred::ULT | pred::OLE | pred::ULE | pred::ONE | pred::UNE => {
                            Some(true)
                        }
                        _ => None,
                    };
                    if let Some(h) = holds {
                        return Some(self.bool(h));
                    }
                }
                None
            }
            Op::Cmp(p, a, b) => {
                if !(pred::EQ..=pred::SLE).contains(&p) {
                    return None;
                }
                let holds = |x: u64, y: u64, bits: u32| {
                    let (sx, sy) = (signed(bits, x), signed(bits, y));
                    match p {
                        pred::EQ => x == y,
                        pred::NE => x != y,
                        pred::IUGT => x > y,
                        pred::IUGE => x >= y,
                        pred::IULT => x < y,
                        pred::IULE => x <= y,
                        pred::SGT => sx > sy,
                        pred::SGE => sx >= sy,
                        pred::SLT => sx < sy,
                        _ => sx <= sy,
                    }
                };
                if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                    return Some(self.bool(holds(x, y, bits)));
                }
                if a == b {
                    return Some(self.bool(holds(0, 0, 32)));
                }
                if let Some((32, kb)) = self.int_k(b) {
                    let ub = self.u32_upper_bound(a, 4);
                    if ub < kb as u32 {
                        return match p {
                            pred::IULT | pred::IULE | pred::NE => Some(self.bool(true)),
                            pred::IUGE | pred::IUGT | pred::EQ => Some(self.bool(false)),
                            _ => None,
                        };
                    }
                }
                // A bit widened and tested again is the bit.
                if p == pred::NE
                    && self.int_k(b).is_some_and(|k| k.1 == 0)
                    && let V::Inst(z) = a
                    && let Op::Cast(Cast::ZExt, x) = self.insts[z as usize].op
                    && self.type_of(x) == ty
                {
                    return Some(x);
                }
                let cmp_const = if let Some((_, k)) = self.int_k(b) {
                    Some((a, k, p))
                } else if let Some((_, k)) = self.int_k(a) {
                    Some((b, k, swap_int_pred(p)))
                } else {
                    None
                };
                if let Some((x, k, np)) = cmp_const
                    && let Some((bits, r)) = self.int_range(x, facts)
                {
                    let sign_bit = if bits > 1 { 1u64 << (bits - 1) } else { 0 };
                    let folded = match np {
                        pred::IULT => {
                            if r.max < k {
                                Some(true)
                            } else if r.min >= k {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        pred::IULE => {
                            if r.max <= k {
                                Some(true)
                            } else if r.min > k {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        pred::IUGE => {
                            if r.min >= k {
                                Some(true)
                            } else if r.max < k {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        pred::IUGT => {
                            if r.min > k {
                                Some(true)
                            } else if r.max <= k {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        pred::EQ => {
                            if r.min == r.max && r.min == k {
                                Some(true)
                            } else if r.max < k || r.min > k || (k & !r.may_one) != 0 {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        pred::NE => {
                            if r.min == r.max && r.min == k {
                                Some(false)
                            } else if r.max < k || r.min > k || (k & !r.may_one) != 0 {
                                Some(true)
                            } else {
                                None
                            }
                        }
                        pred::SLT | pred::SLE | pred::SGT | pred::SGE
                            if bits > 1 && r.max < sign_bit =>
                        {
                            if k >= sign_bit {
                                Some(matches!(np, pred::SGT | pred::SGE))
                            } else {
                                match np {
                                    pred::SLT => (r.max < k).then_some(true).or_else(|| (r.min >= k).then_some(false)),
                                    pred::SLE => (r.max <= k).then_some(true).or_else(|| (r.min > k).then_some(false)),
                                    pred::SGE => (r.min >= k).then_some(true).or_else(|| (r.max < k).then_some(false)),
                                    pred::SGT => (r.min > k).then_some(true).or_else(|| (r.max <= k).then_some(false)),
                                    _ => None,
                                }
                            }
                        }
                        _ => None,
                    };
                    if let Some(res) = folded {
                        return Some(self.bool(res));
                    }
                }
                if cmp_const.is_none()
                    && let (Some((bits, ra)), Some((_, rb))) =
                        (self.int_range(a, facts), self.int_range(b, facts))
                {
                    let sign_bit = if bits > 1 { 1u64 << (bits - 1) } else { 0 };
                    let folded = match p {
                        pred::IULT => (ra.max < rb.min).then_some(true).or_else(|| (ra.min >= rb.max).then_some(false)),
                        pred::IULE => (ra.max <= rb.min).then_some(true).or_else(|| (ra.min > rb.max).then_some(false)),
                        pred::IUGT => (ra.min > rb.max).then_some(true).or_else(|| (ra.max <= rb.min).then_some(false)),
                        pred::IUGE => (ra.min >= rb.max).then_some(true).or_else(|| (ra.max < rb.min).then_some(false)),
                        pred::EQ => (ra.max < rb.min || rb.max < ra.min).then_some(false),
                        pred::NE => (ra.max < rb.min || rb.max < ra.min).then_some(true),
                        pred::SLT if bits > 1 && ra.max < sign_bit && rb.max < sign_bit => {
                            (ra.max < rb.min).then_some(true).or_else(|| (ra.min >= rb.max).then_some(false))
                        }
                        pred::SLE if bits > 1 && ra.max < sign_bit && rb.max < sign_bit => {
                            (ra.max <= rb.min).then_some(true).or_else(|| (ra.min > rb.max).then_some(false))
                        }
                        pred::SGT if bits > 1 && ra.max < sign_bit && rb.max < sign_bit => {
                            (ra.min > rb.max).then_some(true).or_else(|| (ra.max <= rb.min).then_some(false))
                        }
                        pred::SGE if bits > 1 && ra.max < sign_bit && rb.max < sign_bit => {
                            (ra.min >= rb.max).then_some(true).or_else(|| (ra.max < rb.min).then_some(false))
                        }
                        _ => None,
                    };
                    if let Some(res) = folded {
                        return Some(self.bool(res));
                    }
                }
                if let Some((x, 0, np)) = cmp_const
                    && matches!(np, pred::SLT | pred::SGE)
                    && self.int_bits(self.type_of(x)) == Some(32)
                    && let V::Inst(si) = x
                    && let Op::Select(sc, st, sf) = self.insts[si as usize].op
                {
                    let is_neg = |v: V| -> bool {
                        self.int_k(v).is_some_and(|(b, k)| b == 32 && (k & 0x8000_0000) != 0)
                            || self.int_range(v, facts).is_some_and(|(b, r)| b == 32 && r.min >= 0x8000_0000)
                    };
                    let is_nonneg = |v: V| -> bool {
                        self.int_range(v, facts).is_some_and(|(b, r)| b == 32 && r.max < 0x8000_0000)
                    };
                    if (np == pred::SLT && is_neg(st) && is_nonneg(sf))
                        || (np == pred::SGE && is_nonneg(st) && is_neg(sf))
                    {
                        return Some(sc);
                    }
                    if (np == pred::SLT && is_nonneg(st) && is_neg(sf))
                        || (np == pred::SGE && is_neg(st) && is_nonneg(sf))
                    {
                        let yes = self.bool(true);
                        self.insts[i as usize].op = Op::Bin(Bin::Xor, sc, yes);
                        *changed = true;
                        return None;
                    }
                }
                if let Some((x, 0x7F80_0000, np)) = cmp_const
                    && matches!(np, pred::IUGT | pred::IULE | pred::IULT | pred::IUGE | pred::EQ | pred::NE)
                    && self.int_bits(self.type_of(x)) == Some(32)
                    && let V::Inst(ai) = x
                    && let Op::Bin(Bin::And, u, v) = self.insts[ai as usize].op
                    && let Some(src) = match (self.int_k(u), self.int_k(v)) {
                        (None, Some((_, 0x7FFF_FFFF))) => Some(u),
                        (Some((_, 0x7FFF_FFFF)), None) => Some(v),
                        _ => None,
                    }
                {
                    if self.bounded_late(src) {
                        return Some(self.bool(matches!(np, pred::IULE | pred::IULT | pred::NE)));
                    }
                    // Strictly exact non-NaN bounds (`exact_non_nan_floor` / `exact_exp_upper`,
                    // NEVER `finite_data`): values may still be `+-inf`, so ONLY `IUGT` (is-NaN)
                    // and `IULE` (not-NaN) fold.
                    if matches!(np, pred::IUGT | pred::IULE)
                        && (self.exact_non_nan_floor(src, 8).is_some()
                            || self.exact_exp_upper(src, 8).is_some())
                    {
                        return Some(self.bool(np == pred::IULE));
                    }
                }
                None
            }
            Op::Select(mut c, mut t, mut f) => {
                if let Some((_, c)) = self.int_k(c) {
                    return Some(if c != 0 { t } else { f });
                }
                let mut inner = false;
                if let Some(nc) = self.bool_not(c) {
                    c = nc;
                    std::mem::swap(&mut t, &mut f);
                    inner = true;
                }
                // Under the same condition an inner select is one of its
                // operands (two guarded writes of one register in a row).
                while let V::Inst(x) = t
                    && let Op::Select(c2, t2, _) = self.insts[x as usize].op
                    && c2 == c
                {
                    (t, inner) = (t2, true);
                }
                while let V::Inst(x) = f
                    && let Op::Select(c2, _, f2) = self.insts[x as usize].op
                    && c2 == c
                {
                    (f, inner) = (f2, true);
                }
                if t == f {
                    return Some(t);
                }
                // Bit-exact unsigned clamp identity via `int_range`:
                // `select(x <u k, x, k) -> x` when `x.max <= k` (e.g. mesh `nv.min(128)`),
                // and `select(x >u k, x, k) -> x` when `x.min >= k`.
                if let V::Inst(ci) = c
                    && let Op::Cmp(p, ca, cb) = self.insts[ci as usize].op
                {
                    let norm = match (self.int_k(ca), self.int_k(cb)) {
                        (None, Some((_, kv))) => Some((ca, cb, kv, p)),
                        (Some((_, kv)), None) => match p {
                            pred::IULT => Some((cb, ca, kv, pred::IUGT)),
                            pred::IULE => Some((cb, ca, kv, pred::IUGE)),
                            pred::IUGT => Some((cb, ca, kv, pred::IULT)),
                            pred::IUGE => Some((cb, ca, kv, pred::IULE)),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((x, k_v, kv, np)) = norm
                        && let Some((_, rx)) = self.int_range(x, facts)
                    {
                        let upper_clamp = (matches!(np, pred::IULT | pred::IULE) && t == x && f == k_v)
                            || (matches!(np, pred::IUGT | pred::IUGE) && t == k_v && f == x);
                        if upper_clamp && rx.max <= kv {
                            return Some(x);
                        }
                        let lower_clamp = (matches!(np, pred::IUGT | pred::IUGE) && t == x && f == k_v)
                            || (matches!(np, pred::IULT | pred::IULE) && t == k_v && f == x);
                        if lower_clamp && rx.min >= kv {
                            return Some(x);
                        }
                    }
                }
                // Bit-exact zero-cost nested select absorption:
                // `select(c, select(c & x, a, f), f) == select(c & x, a, f)`
                // `select(c, t, select(c | x, t, b)) == select(c | x, t, b)`
                if let V::Inst(ti) = t
                    && let Op::Select(V::Inst(c2i), _, b2) = self.insts[ti as usize].op
                    && b2 == f
                    && let Op::Bin(Bin::And, u, v) = self.insts[c2i as usize].op
                    && (u == c || v == c)
                {
                    return Some(t);
                }
                if let V::Inst(fi) = f
                    && let Op::Select(V::Inst(c2i), a2, _) = self.insts[fi as usize].op
                    && a2 == t
                    && let Op::Bin(Bin::Or, u, v) = self.insts[c2i as usize].op
                    && (u == c || v == c)
                {
                    return Some(f);
                }
                if self.int_bits(ty) == Some(1) {
                    let tk = self.int_k(t).map(|k| k.1 != 0);
                    let fk = self.int_k(f).map(|k| k.1 != 0);
                    if tk == Some(true) && fk == Some(false) {
                        return Some(c);
                    }
                    // `select(c, false, f)` == `!c && f`
                    if tk == Some(false) {
                        if f == c {
                            return Some(self.bool(false));
                        }
                        if let Some((_, f_imp_c, disj, _)) = self.icmp_pair_rel(c, f) {
                            if disj {
                                return Some(f);
                            }
                            if f_imp_c {
                                return Some(self.bool(false));
                            }
                        }
                    }
                    // `select(c, t, false)` == `c && t`
                    if fk == Some(false) {
                        if t == c {
                            return Some(c);
                        }
                        if let Some((c_imp_t, t_imp_c, disj, _)) = self.icmp_pair_rel(c, t) {
                            if disj {
                                return Some(self.bool(false));
                            }
                            if c_imp_t {
                                return Some(c);
                            }
                            if t_imp_c {
                                return Some(t);
                            }
                        }
                    }
                    // `select(c, true, f)` == `c || f`
                    if tk == Some(true) {
                        if f == c {
                            return Some(c);
                        }
                        if let Some((c_imp_f, f_imp_c, _, exh)) = self.icmp_pair_rel(c, f) {
                            if exh {
                                return Some(self.bool(true));
                            }
                            if c_imp_f {
                                return Some(f);
                            }
                            if f_imp_c {
                                return Some(c);
                            }
                        }
                    }
                    // `select(c, t, true)` == `!c || t`
                    if fk == Some(true) {
                        if t == c {
                            return Some(self.bool(true));
                        }
                        if let Some((c_imp_t, _, _, exh)) = self.icmp_pair_rel(c, t) {
                            if c_imp_t {
                                return Some(self.bool(true));
                            }
                            if exh {
                                return Some(t);
                            }
                        }
                    }
                }
                if inner {
                    self.insts[i as usize].op = Op::Select(c, t, f);
                    *changed = true;
                }
                None
            }
            Op::Cast(op, x) => {
                let through = match x {
                    V::Inst(y) => match self.insts[y as usize].op {
                        Op::Cast(op2, z) => Some((op2, z)),
                        _ => None,
                    },
                    _ => None,
                };
                match op {
                    Cast::Bitcast => {
                        if let Some(v) = self.try_bitcast_value(x, ty) {
                            return Some(v);
                        }
                        if let V::Inst(si) = x
                            && let Op::Select(c, ta, fb) = self.insts[si as usize].op
                            && let (Some(a0), Some(b0)) =
                                (self.try_bitcast_value(ta, ty), self.try_bitcast_value(fb, ty))
                        {
                            if a0 == b0 {
                                return Some(a0);
                            }
                            self.insts[i as usize].op = Op::Select(c, a0, b0);
                            *changed = true;
                        }
                        None
                    }
                    Cast::ZExt | Cast::SExt | Cast::Trunc => {
                        let to = self.int_bits(ty)?;
                        if let Some((bits, k)) = self.int_k(x) {
                            let k = if op == Cast::SExt {
                                signed(bits, k) as u64
                            } else {
                                k
                            };
                            return Some(self.k(ty, to, k));
                        }
                        // Widened and narrowed again.
                        if op == Cast::Trunc
                            && let Some((Cast::ZExt | Cast::SExt, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        // `Trunc(And(x, m), to) -> Trunc(x, to)` when `m` preserves all low `to` bits.
                        if op == Cast::Trunc
                            && let V::Inst(ai) = x
                            && let Op::Bin(Bin::And, a, b) = self.insts[ai as usize].op
                        {
                            let to_mask = mask(to);
                            if let Some(src) = match (self.int_k(a), self.int_k(b)) {
                                (_, Some((_, m))) if (m & to_mask) == to_mask => Some(a),
                                (Some((_, m)), _) if (m & to_mask) == to_mask => Some(b),
                                _ => None,
                            } {
                                self.insts[i as usize].op = Op::Cast(Cast::Trunc, src);
                                *changed = true;
                                return None;
                            }
                        }
                        // `Trunc(legacyF32ToF16(FpExt(h: half, f32)), i16) -> Bitcast(h, i16)`:
                        // every IEEE-754 half value round-trips identically through f32.
                        if op == Cast::Trunc
                            && to == 16
                            && let V::Inst(ci) = x
                            && let Op::Call(_, ref cargs) = self.insts[ci as usize].op
                            && cargs.len() == 2
                            && self.int_k(cargs[0]) == Some((32, 130))
                            && let V::Inst(ei) = cargs[1]
                            && let Op::Cast(Cast::FpExt, h) = self.insts[ei as usize].op
                            && matches!(self.types[self.type_of(h).0 as usize], TypeDef::Half)
                        {
                            self.insts[i as usize].op = Op::Cast(Cast::Bitcast, h);
                            *changed = true;
                            return None;
                        }
                        // Pack/unpack peepholes for 16-bit half-word pairs packed in i32:
                        // 1) `Trunc(Or(lo, Shl(hi, 16)), i16)` -> `Trunc(lo, i16)`
                        // 2) `Trunc(LShr(Or(lo16, Shl(ZExt(hi: i16), 16)), 16), i16)` -> `hi`
                        if op == Cast::Trunc && to == 16 && let V::Inst(xi) = x {
                            match self.insts[xi as usize].op {
                                Op::Bin(Bin::Or, a, b) => {
                                    let is_hi_only = |v: V| {
                                        self.int_range(v, facts)
                                            .is_some_and(|(_, r)| (r.may_one & 0xFFFF) == 0)
                                            || matches!(v, V::Inst(s) if matches!(self.insts[s as usize].op, Op::Bin(Bin::Shl, _, sh) if self.int_k(sh).is_some_and(|k| k.1 >= 16)))
                                    };
                                    if is_hi_only(b) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, a);
                                        *changed = true;
                                        return None;
                                    }
                                    if is_hi_only(a) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, b);
                                        *changed = true;
                                        return None;
                                    }
                                }
                                Op::Bin(Bin::LShr, src, sh) if self.int_k(sh).is_some_and(|k| k.1 == 16) => {
                                    if let V::Inst(oi) = src
                                        && let Op::Bin(Bin::Or, a, b) = self.insts[oi as usize].op
                                    {
                                        let is_lo16 = |v: V| {
                                            self.int_range(v, facts)
                                                .is_some_and(|(_, r)| (r.may_one >> 16) == 0)
                                        };
                                        let shl16_of_i16 = |v: V| -> Option<V> {
                                            let V::Inst(si) = v else { return None };
                                            let Op::Bin(Bin::Shl, val, s) = self.insts[si as usize].op else {
                                                return None;
                                            };
                                            if !self.int_k(s).is_some_and(|k| k.1 == 16) {
                                                return None;
                                            }
                                            let V::Inst(zi) = val else { return None };
                                            if let Op::Cast(Cast::ZExt | Cast::SExt, inner) = self.insts[zi as usize].op
                                                && self.type_of(inner) == ty
                                            {
                                                return Some(inner);
                                            }
                                            None
                                        };
                                        if is_lo16(a) && let Some(hi) = shl16_of_i16(b) {
                                            return Some(hi);
                                        }
                                        if is_lo16(b) && let Some(hi) = shl16_of_i16(a) {
                                            return Some(hi);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        None
                    }
                    Cast::FpToUi | Cast::FpToSi => {
                        // `fptoui(uitofp(y))` / `fptosi(uitofp(y))` -> `y` when `y <= 2^24`
                        // (every integer in `[0, 16_777_216]` is exact in IEEE-754 f32).
                        if let V::Inst(xi) = x
                            && let Op::Cast(Cast::UiToFp, y) = self.insts[xi as usize].op
                            && self.type_of(y) == ty
                            && matches!(self.types[self.type_of(x).0 as usize], TypeDef::Float)
                            && let Some((_, r)) = self.int_range(y, facts)
                            && r.max <= (1u64 << 24)
                        {
                            return Some(y);
                        }
                        if op == Cast::FpToUi {
                            // `fptoui(FMax(y, 0.0))` -> `fptoui(y)` when `y` is
                            // provably finite and `>= 0.0` (`fptoui(-0.0) == 0`).
                            if let V::Inst(xi) = x
                                && let Op::Call(f, ref args) = self.insts[xi as usize].op
                                && self.funcs[f as usize].name == "dx.op.binary.f32"
                                && let [op_code, a, b] = args.as_slice()
                                && self.int_k(*op_code) == Some((32, 35))
                            {
                                let inner = if self.float_k(*b) == Some(0.0) {
                                    Some(*a)
                                } else if self.float_k(*a) == Some(0.0) {
                                    Some(*b)
                                } else {
                                    None
                                };
                                if let Some(y) = inner
                                    && self.bounded_in(y, 12, true).is_some()
                                    && self.exact_nonneg(y, 12, true)
                                {
                                    self.insts[i as usize].op = Op::Cast(Cast::FpToUi, y);
                                    *changed = true;
                                }
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Op::Call(f, ref args) if !args.is_empty() => {
                let name = self.funcs[f as usize].name.as_str();
                let code = self.int_k(args[0])?.1;
                if name == "dx.op.unary.i32"
                    && code == 30
                    && let [_, x] = args.as_slice()
                    && let Some((32, kx)) = self.int_k(*x)
                {
                    return Some(self.k(ty, 32, u64::from((kx as u32).reverse_bits())));
                }
                if name == "dx.op.binary.f32"
                    && matches!(code, 35 | 36)
                    && let [_, a, b] = args.as_slice()
                {
                    let (a, b) = (*a, *b);
                    if let (Some(ka), Some(kb)) = (self.float_k(a), self.float_k(b))
                        && ka.is_finite()
                        && kb.is_finite()
                        && !(ka == 0.0 && kb == 0.0 && ka.to_bits() != kb.to_bits())
                    {
                        let res = if code == 35 { ka.max(kb) } else { ka.min(kb) };
                        return Some(self.f32(res.to_bits()));
                    }
                    if a == b && self.bounded(a, 4).is_some() {
                        return Some(a);
                    }
                    // Redundant clamp elimination: when `x` is provably finite
                    // and strictly inside the clamp bound (`|x| < |k|`), the
                    // clamp cannot change either the value or sign of `-0.0`.
                    let one_const = if let Some(kb) = self.float_k(b).filter(|k| k.is_finite()) {
                        Some((a, kb))
                    } else {
                        self.float_k(a).filter(|k| k.is_finite()).map(|ka| (b, ka))
                    };
                    if let Some((x, k)) = one_const {
                        if let Some(exp) = self.bounded_in(x, 12, true) {
                            let bound = 2.0f32.powf(exp);
                            if (code == 36 && k > 0.0 && bound < k)
                                || (code == 35 && k < 0.0 && bound < -k)
                            {
                                return Some(x);
                            }
                        } else if code == 36
                            && k > 0.0
                            && let Some(hi) = self.exact_non_nan_upper(x, 8)
                            && hi < k
                        {
                            return Some(x);
                        }
                    }
                    let same_op = |v: V| -> Option<(V, V)> {
                        let V::Inst(vi) = v else { return None };
                        let Op::Call(vf, vargs) = &self.insts[vi as usize].op else {
                            return None;
                        };
                        if self.funcs[*vf as usize].name == "dx.op.binary.f32"
                            && let [vop, va, vb] = vargs.as_slice()
                            && self.int_k(*vop) == Some((32, code))
                        {
                            Some((*va, *vb))
                        } else {
                            None
                        }
                    };
                    if let Some((ia, ib)) = same_op(a)
                        && (ia == b || ib == b)
                    {
                        return Some(a);
                    }
                    if let Some((ia, ib)) = same_op(b)
                        && (ia == a || ib == a)
                    {
                        return Some(b);
                    }
                    for (nested, outer_k_v) in [(a, b), (b, a)] {
                        if let Some(k2) = self.float_k(outer_k_v)
                            && k2.is_finite()
                            && let Some((ia, ib)) = same_op(nested)
                        {
                            for (inner_x, inner_k_v) in [(ia, ib), (ib, ia)] {
                                if let Some(k1) = self.float_k(inner_k_v)
                                    && k1.is_finite()
                                    && !(k1 == 0.0 && k2 == 0.0 && k1.to_bits() != k2.to_bits())
                                {
                                    let merged_k =
                                        if code == 35 { k1.max(k2) } else { k1.min(k2) };
                                    let kv = self.f32(merged_k.to_bits());
                                    if let Op::Call(_, ref mut mut_args) =
                                        self.insts[i as usize].op
                                    {
                                        mut_args[1] = inner_x;
                                        mut_args[2] = kv;
                                        *changed = true;
                                    }
                                    return None;
                                }
                            }
                        }
                    }
                }
                if name == "dx.op.tertiary.f32"
                    && code == 46
                    && let [_, a, b, c] = args.as_slice()
                {
                    let (a, b, c) = (*a, *b, *c);
                    if let (Some(ka), Some(kb), Some(kc)) =
                        (self.float_k(a), self.float_k(b), self.float_k(c))
                        && ka.is_finite()
                        && kb.is_finite()
                        && kc.is_finite()
                    {
                        let res = ka.mul_add(kb, kc);
                        if res != 0.0
                            || ((ka.is_sign_negative() ^ kb.is_sign_negative())
                                == kc.is_sign_negative())
                        {
                            return Some(self.f32(res.to_bits()));
                        }
                    }
                    // `FMad(a, b, -0.0)` is bit-identical to `fmul(a, b)` for all IEEE-754 floats;
                    // `FMad(a, b, +0.0)` is identical under `nsz` (`fast_math & 0x08`), saving
                    // redundant `v_add_f32 x, 0.0` when `!dx.precise` prevents driver FMA fusion.
                    if let Some(kc) = self.float_k(c)
                        && kc == 0.0
                        && (kc.is_sign_negative() || (self.fast_math & 0x08) != 0)
                        && !self.insts[i as usize].precise
                    {
                        self.insts[i as usize].op = Op::Bin(Bin::Mul, a, b);
                        self.insts[i as usize].flags = self.fast_math;
                        *changed = true;
                        return None;
                    }
                    // `FMad(a, 1.0, c)` and `FMad(1.0, b, c)` are bit-identical to `fadd`.
                    if !self.insts[i as usize].precise {
                        let unit = if self.float_k(b) == Some(1.0) {
                            Some(a)
                        } else if self.float_k(a) == Some(1.0) {
                            Some(b)
                        } else {
                            None
                        };
                        if let Some(x) = unit {
                            self.insts[i as usize].op = Op::Bin(Bin::Add, x, c);
                            self.insts[i as usize].flags = self.fast_math;
                            *changed = true;
                            return None;
                        }
                    }
                }
                if name == "dx.op.unaryBits.i32"
                    && code == 31
                    && let [_, x] = args.as_slice()
                {
                    let x = *x;
                    let extract_low_mask_shift = |val: V| -> Option<V> {
                        let V::Inst(sub_i) = val else { return None };
                        let Op::Bin(Bin::Sub, shl_v, one_v) = self.insts[sub_i as usize].op else {
                            return None;
                        };
                        if self.int_k(one_v) != Some((32, 1)) {
                            return None;
                        }
                        let V::Inst(shl_i) = shl_v else { return None };
                        let Op::Bin(Bin::Shl, one2_v, sh_v) = self.insts[shl_i as usize].op else {
                            return None;
                        };
                        (self.int_k(one2_v) == Some((32, 1))).then_some(sh_v)
                    };
                    if let Some(sh_v) = extract_low_mask_shift(x) {
                        if let V::Inst(sh_i) = sh_v
                            && let Op::Bin(Bin::And, _, m31) = self.insts[sh_i as usize].op
                            && self.int_k(m31) == Some((32, 31))
                        {
                            return Some(sh_v);
                        }
                        if self.u32_upper_bound(sh_v, 4) < 32 {
                            return Some(sh_v);
                        }
                    }
                    let mut rewrite_select = None;
                    if let V::Inst(sel_i) = x
                        && let Op::Select(cond, t, f_arm) = self.insts[sel_i as usize].op
                        && let V::Inst(cmp_i) = cond
                        && let Op::Cmp(p, below, k32) = self.insts[cmp_i as usize].op
                        && self.int_k(k32) == Some((32, 32))
                    {
                        let matches_low_mask = |val: V| -> bool {
                            let Some(sh_v) = extract_low_mask_shift(val) else {
                                return false;
                            };
                            if sh_v == below {
                                return true;
                            }
                            let V::Inst(and_i) = sh_v else { return false };
                            let Op::Bin(Bin::And, lhs, rhs) = self.insts[and_i as usize].op else {
                                return false;
                            };
                            let b2 = if self.int_k(rhs) == Some((32, 31)) {
                                lhs
                            } else if self.int_k(lhs) == Some((32, 31)) {
                                rhs
                            } else {
                                return false;
                            };
                            if b2 == below {
                                return true;
                            }
                            if let V::Inst(bi) = below
                                && let Op::Bin(Bin::And, bx, bm) = self.insts[bi as usize].op
                            {
                                (bx == b2 && self.int_k(bm).is_some_and(|(w, m)| w == 32 && (m & 31) == 31))
                                    || (bm == b2 && self.int_k(bx).is_some_and(|(w, m)| w == 32 && (m & 31) == 31))
                            } else {
                                false
                            }
                        };
                        if p == pred::IUGE
                            && self.int_k(t) == Some((32, 0xffff_ffff))
                            && matches_low_mask(f_arm)
                        {
                            rewrite_select = Some(Op::Select(cond, k32, below));
                        } else if p == pred::IULT
                            && self.int_k(f_arm) == Some((32, 0xffff_ffff))
                            && matches_low_mask(t)
                        {
                            rewrite_select = Some(Op::Select(cond, below, k32));
                        }
                    }
                    if let Some(op) = rewrite_select {
                        self.insts[i as usize].op = op;
                        *changed = true;
                        return None;
                    }
                }
                match (code, &args[1..]) {
                    // `Saturate(Saturate(x)) -> Saturate(x)` and
                    // `Saturate(FMax(x, x)) / Saturate(FMin(x, x)) -> Saturate(x)` (op 7).
                    (7, &[x]) => {
                        if let V::Inst(xi) = x
                            && let Op::Call(_, ref inner) = self.insts[xi as usize].op
                        {
                            if inner.first().and_then(|v| self.int_k(*v)).is_some_and(|k| k.1 == 7) {
                                return Some(x);
                            }
                            if inner
                                .first()
                                .and_then(|v| self.int_k(*v))
                                .is_some_and(|k| matches!(k.1, 35 | 36))
                                && inner.len() == 3
                                && inner[1] == inner[2]
                            {
                                let x_inner = inner[1];
                                self.insts[i as usize].op = Op::Call(f, vec![args[0], x_inner]);
                                *changed = true;
                                return None;
                            }
                        }
                        None
                    }
                    // `FAbs(FAbs(x)) -> FAbs(x)`, `FAbs(Saturate(x)) -> Saturate(x)` (op 6).
                    (6, &[x]) => {
                        if let V::Inst(xi) = x
                            && let Op::Call(_, ref inner) = self.insts[xi as usize].op
                            && inner.first().and_then(|v| self.int_k(*v)).is_some_and(|k| matches!(k.1, 6 | 7))
                        {
                            return Some(x);
                        }
                        None
                    }
                    // `isSpecialFloat.f32`: `IsNaN` (8), `IsInf` (9), `IsFinite` (10), `IsNormal` (11).
                    (8..=11, &[x]) if self.funcs[f as usize].name == "dx.op.isSpecialFloat.f32" => {
                        if let Some(k) = self.float_k(x) {
                            let res = match code {
                                8 => k.is_nan(),
                                9 => k.is_infinite(),
                                10 => k.is_finite(),
                                _ => k.is_normal(),
                            };
                            return Some(self.bool(res));
                        }
                        // Exact `bounded_late` (never `finite_data`) so explicit NaN/Inf guards on memory reads survive.
                        if code != 11 && self.bounded_late(x) {
                            return Some(self.bool(code == 10));
                        }
                        None
                    }
                    // `IMax` (37), `IMin` (38), `UMax` (39), `UMin` (40):
                    // constant fold, identity, range dominance, and nested constant reassociation.
                    (37..=40, &[a, b]) => {
                        let signed = matches!(code, 37 | 38);
                        let is_max = matches!(code, 37 | 39);
                        if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                            let res = if signed && bits == 32 {
                                let (sx, sy) = (x as u32 as i32, y as u32 as i32);
                                u64::from((if is_max { sx.max(sy) } else { sx.min(sy) }) as u32)
                            } else if signed && bits == 16 {
                                let (sx, sy) = (x as u16 as i16, y as u16 as i16);
                                u64::from((if is_max { sx.max(sy) } else { sx.min(sy) }) as u16)
                            } else if !signed {
                                if is_max { x.max(y) } else { x.min(y) }
                            } else {
                                return None;
                            };
                            return Some(self.k(ty, bits, res));
                        }
                        if a == b {
                            return Some(a);
                        }
                        let (non_k, bits, k2) = match (self.int_k(a), self.int_k(b)) {
                            (None, Some((bits, k))) => (a, bits, k),
                            (Some((bits, k)), None) => (b, bits, k),
                            _ => return None,
                        };
                        if let Some((_, r)) = self.int_range(non_k, facts) {
                            if !signed {
                                if !is_max && r.max <= k2 {
                                    return Some(non_k);
                                }
                                if !is_max && r.min >= k2 {
                                    return Some(self.k(ty, bits, k2));
                                }
                                if is_max && r.min >= k2 {
                                    return Some(non_k);
                                }
                                if is_max && r.max <= k2 {
                                    return Some(self.k(ty, bits, k2));
                                }
                            } else if bits == 32 {
                                let sign_bit = 1u64 << 31;
                                if r.max < sign_bit {
                                    let sk2 = k2 as u32 as i32;
                                    if !is_max && sk2 >= 0 && r.max <= k2 {
                                        return Some(non_k);
                                    }
                                    if is_max && (sk2 < 0 || r.min >= k2) {
                                        return Some(non_k);
                                    }
                                }
                            }
                        }
                        if let V::Inst(ui) = non_k
                            && let Op::Call(_, ref inner) = self.insts[ui as usize].op
                            && inner.len() == 3
                            && inner.first().and_then(|v| self.int_k(*v)).is_some_and(|k| k.1 == code)
                        {
                            let (ia, ib) = (inner[1], inner[2]);
                            let inner_k = match (self.int_k(ia), self.int_k(ib)) {
                                (None, Some((_, k1))) => Some((ia, k1)),
                                (Some((_, k1)), None) => Some((ib, k1)),
                                _ => None,
                            };
                            if let Some((base, k1)) = inner_k {
                                let comb = if signed && bits == 32 {
                                    let (s1, s2) = (k1 as u32 as i32, k2 as u32 as i32);
                                    u64::from((if is_max { s1.max(s2) } else { s1.min(s2) }) as u32)
                                } else if !signed {
                                    if is_max { k1.max(k2) } else { k1.min(k2) }
                                } else {
                                    return None;
                                };
                                let kcomb = self.k(ty, bits, comb);
                                if let Op::Call(_, ref mut cur_args) = self.insts[i as usize].op {
                                    cur_args[1] = base;
                                    cur_args[2] = kcomb;
                                    *changed = true;
                                }
                            }
                        }
                        None
                    }
                    // `Ibfe` (51) and `Ubfe` (52): `dx.op.tertiary.i32(op, width, offset, value)`.
                    (51 | 52, &[w, off, val]) if self.int_bits(ty) == Some(32) => {
                        let signed = code == 51;
                        if let Some((_, wk)) = self.int_k(w) {
                            let w31 = (wk & 31) as u32;
                            if w31 == 0 {
                                return Some(self.k(ty, 32, 0));
                            }
                            if let Some((_, ok)) = self.int_k(off) {
                                let o31 = (ok & 31) as u32;
                                if let Some((_, vk)) = self.int_k(val) {
                                    let v32 = vk as u32;
                                    let res = if o31 + w31 >= 32 {
                                        if signed {
                                            ((v32 as i32) >> o31) as u32
                                        } else {
                                            v32 >> o31
                                        }
                                    } else {
                                        let sh_l = 32 - (o31 + w31);
                                        let sh_r = 32 - w31;
                                        if signed {
                                            (((v32 << sh_l) as i32) >> sh_r) as u32
                                        } else {
                                            (v32 << sh_l) >> sh_r
                                        }
                                    };
                                    return Some(self.k(ty, 32, u64::from(res)));
                                }
                                if o31 + w31 >= 32 {
                                    if o31 == 0 {
                                        return Some(val);
                                    }
                                    let sh = self.k(ty, 32, u64::from(o31));
                                    self.insts[i as usize].op =
                                        Op::Bin(if signed { Bin::AShr } else { Bin::LShr }, val, sh);
                                    *changed = true;
                                    return None;
                                }
                                if !signed && o31 == 0 {
                                    let m = self.k(ty, 32, (1u64 << w31) - 1);
                                    self.insts[i as usize].op = Op::Bin(Bin::And, val, m);
                                    *changed = true;
                                    return None;
                                }
                                if !signed
                                    && o31 + w31 <= 32
                                    && let Some((new_val, new_off, new_mask)) =
                                        self.unwrap_bit_slice(val, o31, w31, facts)
                                {
                                    if new_mask == 0 {
                                        return Some(self.k(ty, 32, 0));
                                    }
                                    if new_off == 0 {
                                        let m = self.k(ty, 32, u64::from(new_mask));
                                        self.insts[i as usize].op = Op::Bin(Bin::And, new_val, m);
                                        *changed = true;
                                        return None;
                                    }
                                    let new_w = self.k(ty, 32, u64::from(new_mask.trailing_ones()));
                                    let new_o = self.k(ty, 32, u64::from(new_off));
                                    if let Op::Call(_, ref mut mut_args) = self.insts[i as usize].op {
                                        mut_args[1] = new_w;
                                        mut_args[2] = new_o;
                                        mut_args[3] = new_val;
                                        *changed = true;
                                    }
                                    return None;
                                }
                            }
                        }
                        None
                    }
                    // `legacyF16ToF32` (op 131): only reads the low 16 bits.
                    // Peel redundant low-16 masks / upper-half packings and fold
                    // `ZExt(Bitcast(h: half, i16), i32)` directly to `FpExt(h, f32)`.
                    (131, &[x]) => {
                        let mut cur = x;
                        for _ in 0..3 {
                            let V::Inst(ci) = cur else { break };
                            match self.insts[ci as usize].op {
                                Op::Bin(Bin::And, a, b) => {
                                    if let Some(src) = match (self.int_k(a), self.int_k(b)) {
                                        (_, Some((_, m))) if (m & 0xFFFF) == 0xFFFF => Some(a),
                                        (Some((_, m)), _) if (m & 0xFFFF) == 0xFFFF => Some(b),
                                        _ => None,
                                    } {
                                        cur = src;
                                        continue;
                                    }
                                    break;
                                }
                                Op::Bin(Bin::Or, a, b) => {
                                    let is_hi = |v: V| {
                                        matches!(v, V::Inst(s) if matches!(self.insts[s as usize].op, Op::Bin(Bin::Shl, _, sh) if self.int_k(sh).is_some_and(|k| k.1 >= 16)))
                                    };
                                    if is_hi(b) {
                                        cur = a;
                                        continue;
                                    }
                                    if is_hi(a) {
                                        cur = b;
                                        continue;
                                    }
                                    break;
                                }
                                Op::Bin(Bin::LShr, src, sh)
                                    if self.int_k(sh).is_some_and(|k| k.1 == 16) =>
                                {
                                    if let V::Inst(oi) = src
                                        && let Op::Bin(Bin::Or, a, b) = self.insts[oi as usize].op
                                    {
                                        let is_lo16 = |v: V| {
                                            self.int_range(v, facts)
                                                .is_some_and(|(_, r)| (r.may_one >> 16) == 0)
                                        };
                                        let shl16_inner = |v: V| -> Option<V> {
                                            let V::Inst(si) = v else { return None };
                                            let Op::Bin(Bin::Shl, inner, s) = self.insts[si as usize].op else {
                                                return None;
                                            };
                                            self.int_k(s).is_some_and(|k| k.1 == 16).then_some(inner)
                                        };
                                        if is_lo16(a) && let Some(hi) = shl16_inner(b) {
                                            cur = hi;
                                            continue;
                                        }
                                        if is_lo16(b) && let Some(hi) = shl16_inner(a) {
                                            cur = hi;
                                            continue;
                                        }
                                    }
                                    break;
                                }
                                _ => break,
                            }
                        }
                        if let V::Inst(zi) = cur
                            && let Op::Cast(Cast::ZExt, b) = self.insts[zi as usize].op
                            && let V::Inst(bi) = b
                            && let Op::Cast(Cast::Bitcast, h) = self.insts[bi as usize].op
                            && matches!(self.types[self.type_of(h).0 as usize], TypeDef::Half)
                        {
                            self.insts[i as usize].op = Op::Cast(Cast::FpExt, h);
                            *changed = true;
                        } else if cur != x
                            && let Op::Call(_, ref mut cargs) = self.insts[i as usize].op
                        {
                            cargs[1] = cur;
                            *changed = true;
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// What kind of instruction `i` is for merging.
    fn class(&self, effects: &[Effect], i: u32) -> Effect {
        match &self.insts[i as usize].op {
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Gep(..) => Effect::Pure,
            Op::Load(p) => {
                // A constant table reads the same whatever is stored.
                let base = match *p {
                    V::Inst(g) => match &self.insts[g as usize].op {
                        Op::Gep(_, base, _) => *base,
                        _ => *p,
                    },
                    _ => *p,
                };
                match base {
                    V::Global(g)
                        if self.globals[g as usize].init.is_some() && !self.globals[g as usize].writable =>
                    {
                        Effect::Pure
                    }
                    _ => Effect::Reads,
                }
            }
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => Effect::Writes,
            Op::Phi(_) => Effect::Lanes,
            Op::Call(f, _) => {
                if self.pure_reads.contains(&i) || self.is_host_table_read(i) {
                    Effect::Pure
                } else {
                    effects[*f as usize]
                }
            }
        }
    }

    fn key(&self, i: u32) -> Option<Key> {
        let inst = &self.insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                // Integer sums, products and bit operations whichever way
                // round; float ones as written (which NaN an operation of
                // two NaNs gives is the hardware's choice by operand).
                let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && self.int_bits(inst.ty).is_some();
                let (a, b) = if commutes && b < a {
                    (*b, *a)
                } else {
                    (*a, *b)
                };
                Key::Bin(*op as u8, inst.flags, a, b)
            }
            Op::Cast(op, v) => Key::Cast(*op as u8, inst.ty, *v),
            Op::Cmp(p, a, b) => {
                let (p, a, b) = if b < a {
                    let sw = if *p <= pred::TRUE {
                        (*p & 9) | ((*p & 2) << 1) | ((*p & 4) >> 1)
                    } else {
                        match *p {
                            pred::IUGT => pred::IULT,
                            pred::IUGE => pred::IULE,
                            pred::IULT => pred::IUGT,
                            pred::IULE => pred::IUGE,
                            pred::SGT => pred::SLT,
                            pred::SGE => pred::SLE,
                            pred::SLT => pred::SGT,
                            pred::SLE => pred::SGE,
                            other => other,
                        }
                    };
                    (sw, *b, *a)
                } else {
                    (*p, *a, *b)
                };
                Key::Cmp(p, a, b)
            }
            Op::Select(c, t, f) => Key::Select(*c, *t, *f),
            Op::Extract(a, n) => Key::Extract(*a, *n),
            // A size query stays where the lowering put it: AMD's D3D12
            // compiler (amdxc64 32.0.32029.2010, RDNA4) crashes making the
            // pipeline of some compute programs when one `getDimensions`
            // serves the uses of another below it (29 of the title's
            // `CS_RaytracingResolve` programs; RDNA2 makes them either way).
            Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.getDimensions" => return None,
            Op::Call(f, args) => {
                let mut norm = args.clone();
                if let Some((_, code)) = args.first().and_then(|&v| self.int_k(v)) {
                    if matches!(code, 37..=40) && norm.len() == 3 && norm[2] < norm[1] {
                        norm.swap(1, 2);
                    } else if code == 163 && norm.len() == 4 && norm[3] < norm[2] {
                        norm.swap(2, 3);
                    }
                }
                Key::Call(*f, norm)
            }
            Op::Gep(ty, p, idx) => Key::Gep(*ty, *p, idx.clone()),
            Op::Load(p) => Key::Load(*p),
            _ => return None,
        })
    }

    /// Whether instruction `i` can modify or synchronize global buffer memory
    /// (potentially aliasing a `RawBuffer` SRV): only buffer UAV stores,
    /// buffer atomics, and global UAV barriers (`dx.op.barrier` with bit 2).
    /// LDS / private `Op::Store`, `Op::AtomicRmw`, `storeOutput`,
    /// `textureStore`, and group/LDS-only barriers cannot modify a `RawBuffer` SRV.
    fn is_global_buffer_write(&self, effects: &[Effect], i: u32) -> bool {
        if self.class(effects, i) != Effect::Writes {
            return false;
        }
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => false,
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                let short = name.strip_prefix("dx.op.").unwrap_or(name);
                if short.starts_with("storeOutput")
                    || short.starts_with("storePatchConstant")
                    || short.starts_with("storeVertexOutput")
                    || short.starts_with("storePrimitiveOutput")
                    || short.starts_with("setMeshOutputCounts")
                    || short.starts_with("emitStream")
                    || short.starts_with("cutStream")
                    || short.starts_with("discard")
                    || short.starts_with("textureStore")
                    || short.starts_with("rayQuery_")
                    || short == "allocateRayQuery"
                {
                    return false;
                }
                if short == "barrier" {
                    // DXIL barrier mode bit 2 = UAV_FENCE_GLOBAL, bit 4 = UAV_FENCE_THREAD_GROUP;
                    // bit 1 = SYNC_THREAD_GROUP, bit 8 = TGSM_FENCE.
                    return args.get(1).and_then(|v| self.int_k(*v)).is_none_or(|(_, m)| m & 6 != 0);
                }
                true
            }
            _ => true,
        }
    }

    /// Whether instruction `i` can modify or synchronize global texture memory
    /// (potentially aliasing a read-only `Texture*` SRV). LDS / private stores,
    /// buffer stores, stage outputs, and TGSM-only barriers cannot modify a
    /// `Texture*` SRV.
    fn is_global_texture_write(&self, effects: &[Effect], i: u32) -> bool {
        if self.class(effects, i) != Effect::Writes {
            return false;
        }
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => false,
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                let short = name.strip_prefix("dx.op.").unwrap_or(name);
                if short.starts_with("storeOutput")
                    || short.starts_with("storePatchConstant")
                    || short.starts_with("storeVertexOutput")
                    || short.starts_with("storePrimitiveOutput")
                    || short.starts_with("setMeshOutputCounts")
                    || short.starts_with("emitStream")
                    || short.starts_with("cutStream")
                    || short.starts_with("discard")
                    || short.starts_with("bufferStore")
                    || short.starts_with("rawBufferStore")
                    || short.starts_with("rayQuery_")
                    || short == "allocateRayQuery"
                {
                    return false;
                }
                if short == "barrier" {
                    return args.get(1).and_then(|v| self.int_k(*v)).is_none_or(|(_, m)| m & 6 != 0);
                }
                true
            }
            _ => true,
        }
    }

    /// Global-buffer-only memory regions for read-only `RawBuffer` SRVs (`kind 11`,
    /// including `-Cbv` raw constant buffer twins). If the shader performs no
    /// global buffer writes at all, returns all zeros (full cross-block &
    /// cross-loop CSE!).
    fn srv_memory_regions(&self, tree: &Tree, effects: &[Effect]) -> Vec<usize> {
        let n = self.blocks.len();
        let any_global = tree
            .order
            .iter()
            .any(|&b| self.blocks[b].body.iter().any(|&i| self.is_global_buffer_write(effects, i)));
        if !any_global {
            return vec![0; n];
        }
        let mut entry: Vec<_> = (0..n).collect();
        let mut exit = vec![None; n];
        for &b in &tree.order {
            if let Some((&p, rest)) = tree.preds[b].split_first()
                && let Some(region) = exit[p]
                && rest.iter().all(|&p| exit[p] == Some(region))
            {
                entry[b] = region;
            }
            exit[b] = Some(
                self.blocks[b]
                    .body
                    .iter()
                    .rev()
                    .find(|&&i| self.is_global_buffer_write(effects, i))
                    .map_or(entry[b], |&i| n + i as usize),
            );
        }
        entry
    }

    /// Whether instruction `i` mutates per-lane `RayQuery` handle state
    /// (`TraceRayInline`, `Proceed`, `Abort`, `CommitNonOpaqueTriangleHit`,
    /// `CommitProceduralPrimitiveHit`).
    fn is_rayquery_mutator(&self, i: u32) -> bool {
        let Op::Call(f, _) = &self.insts[i as usize].op else {
            return false;
        };
        matches!(
            self.funcs[*f as usize].name.as_str(),
            "dx.op.rayQuery_TraceRayInline"
                | "dx.op.rayQuery_Proceed.i1"
                | "dx.op.rayQuery_Abort"
                | "dx.op.rayQuery_CommitNonOpaqueTriangleHit"
                | "dx.op.rayQuery_CommitProceduralPrimitiveHit"
        )
    }

    /// Whether instruction `i` is a side-effect-free `RayQuery` state read
    /// (`StateScalar`, `StateVector`, `StateMatrix`), returning `(func, args)`.
    fn rayquery_state_read(&self, i: u32) -> Option<(u32, &[V])> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        let name = self.funcs[*f as usize].name.as_str();
        (name.starts_with("dx.op.rayQuery_StateScalar.")
            || name.starts_with("dx.op.rayQuery_StateVector.")
            || name.starts_with("dx.op.rayQuery_StateMatrix."))
            .then_some((*f, args.as_slice()))
    }

    /// Per-block `RayQuery` state regions for dominator-tree CSE of
    /// `rayQuery_State*` reads across blocks with no intervening mutating
    /// `rayQuery_*` call (`TraceRayInline`, `Proceed`, `Abort`, `Commit*`).
    /// Returns `None` immediately for non-RT shaders (zero overhead).
    fn rayquery_regions(&self, tree: &Tree) -> Option<Vec<usize>> {
        let any_rq = tree
            .order
            .iter()
            .any(|&b| self.blocks[b].body.iter().any(|&i| self.rayquery_state_read(i).is_some()));
        if !any_rq {
            return None;
        }
        let n = self.blocks.len();
        let mut entry: Vec<_> = (0..n).collect();
        let mut exit = vec![None; n];
        for &b in &tree.order {
            if let Some((&p, rest)) = tree.preds[b].split_first()
                && let Some(region) = exit[p]
                && rest.iter().all(|&p| exit[p] == Some(region))
            {
                entry[b] = region;
            }
            exit[b] = Some(
                self.blocks[b]
                    .body
                    .iter()
                    .rev()
                    .find(|&&i| self.is_rayquery_mutator(i))
                    .map_or(entry[b], |&i| n + i as usize),
            );
        }
        Some(entry)
    }

    /// For a raw-buffer SRV `dx.op.rawBufferLoad.*` (`ResourceProperties` kind
    /// `11`), returns `(func, args, source_handle)` from `annotateHandle`.
    fn raw_srv_load(&self, i: u32) -> Option<(u32, &[V], V)> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        if !self.funcs[*f as usize]
            .name
            .starts_with("dx.op.rawBufferLoad.")
        {
            return None;
        }
        let V::Inst(handle) = *args.get(1)? else {
            return None;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return None;
        };
        if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(props) = *a.get(2)? else {
            return None;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return None;
        };
        let src = *a.get(1)?;
        (self.int_k(V::Const(*words.first()?)) == Some((32, 11)))
            .then_some((*f, args.as_slice(), src))
    }

    /// Host-populated read-only root SRV tables (`SLOT_STRIDES`, `SLOT_MEMORY`,
    /// `SLOT_MEMORY_VAS`) in `ROOT_CBV_SPACE` are never written or aliased by
    /// shaders, so reads from them are pure.
    fn is_host_table_read(&self, i: u32) -> bool {
        let Some((_, _, V::Inst(create))) = self.raw_srv_load(i) else {
            return false;
        };
        let Op::Call(f, args) = &self.insts[create as usize].op else {
            return false;
        };
        if self.funcs[*f as usize].name != "dx.op.createHandleFromBinding" {
            return false;
        }
        let Some(V::Const(bind)) = args.get(1) else {
            return false;
        };
        let Const::Aggregate(fields) = &self.consts[*bind as usize].1 else {
            return false;
        };
        let [lower, upper, space, kind] = fields.as_slice() else {
            return false;
        };
        let Some((32, slot)) = self.int_k(V::Const(*lower)) else {
            return false;
        };
        self.int_k(V::Const(*upper)) == Some((32, slot))
            && self.int_k(V::Const(*space)) == Some((32, HOST_TABLE_SPACE))
            && self.int_k(V::Const(*kind)) == Some((8, 0))
            && HOST_TABLE_SLOTS.contains(&slot)
    }

    fn raw_srv_key(&self, i: u32, region: usize) -> Option<Key> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        let fname = self.funcs.get(*f as usize)?.name.as_str();
        let is_raw = fname.starts_with("dx.op.rawBufferLoad.");
        let is_typed = !is_raw && fname.starts_with("dx.op.bufferLoad.");
        if !is_raw && !is_typed {
            return None;
        }
        let V::Inst(handle) = *args.get(1)? else {
            return None;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return None;
        };
        if self.funcs.get(*annotate as usize)?.name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(props) = *a.get(2)? else {
            return None;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return None;
        };
        // Read-only SRVs with no UAV/coherent/ROV flags:
        // RawBuffer SRV (kind 11), StructuredBuffer SRV (kind 12), TypedBuffer SRV (kind 10).
        let kind = self.int_k(V::Const(*words.first()?));
        let ok = if is_raw {
            matches!(kind, Some((32, 11 | 12)))
        } else {
            kind == Some((32, 10))
        };
        ok.then(|| Key::BufferRead(region, *f, args.clone()))
    }

    /// Global-texture-only memory regions for read-only explicit-LOD `Texture*`
    /// SRVs (`kind 1..=9`). If the shader has no global texture writes, returns
    /// all zeros (full cross-block CSE!).
    fn tex_srv_memory_regions(&self, tree: &Tree, effects: &[Effect]) -> Vec<usize> {
        let n = self.blocks.len();
        let any_global = tree
            .order
            .iter()
            .any(|&b| self.blocks[b].body.iter().any(|&i| self.is_global_texture_write(effects, i)));
        if !any_global {
            return vec![0; n];
        }
        let mut entry: Vec<_> = (0..n).collect();
        let mut exit = vec![None; n];
        for &b in &tree.order {
            if let Some((&p, rest)) = tree.preds[b].split_first()
                && let Some(region) = exit[p]
                && rest.iter().all(|&p| exit[p] == Some(region))
            {
                entry[b] = region;
            }
            exit[b] = Some(
                self.blocks[b]
                    .body
                    .iter()
                    .rev()
                    .find(|&&i| self.is_global_texture_write(effects, i))
                    .map_or(entry[b], |&i| n + i as usize),
            );
        }
        entry
    }

    /// For a read-only explicit-LOD `Texture*` SRV read (`textureLoad` 66,
    /// `sampleLevel` 62, `sampleGrad` 63, `sampleCmpLevelZero` 65,
    /// `textureGather` 73, `textureGatherCmp` 74 — NEVER implicit-derivative
    /// `sample`/`sampleBias`/`sampleCmp`), returns a dominator-CSE key scoped
    /// to `tex_region`.
    fn tex_srv_key(&self, i: u32, tex_region: usize) -> Option<Key> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        let code = args.first().and_then(|&v| self.int_k(v))?.1;
        if !matches!(code, 62 | 63 | 65 | 66 | 73 | 74) {
            return None;
        }
        let V::Inst(handle) = *args.get(1)? else {
            return None;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return None;
        };
        if self.funcs.get(*annotate as usize)?.name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(props) = *a.get(2)? else {
            return None;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return None;
        };
        let (_, kind) = self.int_k(V::Const(*words.first()?))?;
        (1..=9).contains(&kind).then(|| Key::TexRead(tex_region, *f, args.clone()))
    }

    /// [`FOLD`], [`REUSE`], [`FACTS`], [`LOADS`] and [`DOM_LOADS`]: one walk
    /// over the dominator tree. Returns whether anything changed.
    fn merge(&mut self, passes: u32) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let regions = (passes & DOM_LOADS != 0).then(|| self.srv_memory_regions(&tree, &effects));
        let tex_regions = (passes & DOM_LOADS != 0).then(|| self.tex_srv_memory_regions(&tree, &effects));
        let rq_regions = (passes & (LOADS | DOM_LOADS) != 0)
            .then(|| self.rayquery_regions(&tree))
            .flatten();
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        // Joins of one value: until none is left (one gone can leave
        // another with one value).
        if passes & FOLD != 0 {
            let mut again = true;
            while again {
                again = false;
                for &b in &tree.order {
                    for &p in &self.blocks[b].phis {
                        if repl[p as usize].is_some() {
                            continue;
                        }
                        let Op::Phi(incoming) = &self.insts[p as usize].op else {
                            continue;
                        };
                        let mut one = None;
                        let mut same = true;
                        for &(v, _) in incoming {
                            let v = resolve(&repl, v);
                            if v == V::Inst(p) {
                                continue;
                            }
                            match one {
                                None => one = Some(v),
                                Some(o) if o == v => {}
                                Some(_) => same = false,
                            }
                        }
                        if let (true, Some(v)) = (same, one) {
                            repl[p as usize] = Some(v);
                            again = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        // The values every path to the block being walked has computed
        // (those of the blocks above it in the tree, and its own so far).
        let mut dom_depth = vec![0usize; self.blocks.len()];
        for &b in tree.order.iter().skip(1) {
            dom_depth[b] = dom_depth[tree.idom[b]] + 1;
        }
        let max_buf_dom_dist = if self.blocks.len() > 64 { 2 } else { usize::MAX };
        let mut known: HashMap<Key, (V, usize)> = HashMap::new();
        // The reads of the block being walked since its last store.
        let mut read: HashMap<Key, V> = HashMap::new();
        let mut facts = Facts::default();
        if passes & FACTS != 0 && self.finite_reads && self.nonfinite_cache.is_none() {
            self.nonfinite_cache = Some(self.nonfinite_and_nan());
        }
        let (yes, no) = (self.bool(true), self.bool(false));
        enum Step {
            Enter(usize),
            Leave(Vec<(Key, Option<(V, usize)>)>, Learned),
        }
        let mut steps = vec![Step::Enter(0)];
        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(keys, learned) => {
                    for (k, prev) in keys.into_iter().rev() {
                        match prev {
                            Some(old) => {
                                known.insert(k, old);
                            }
                            None => {
                                known.remove(&k);
                            }
                        }
                    }
                    for v in learned.bits {
                        facts.bits.remove(&v);
                    }
                    for k in learned.compares {
                        facts.compares.remove(&k);
                    }
                    for (v, prev) in learned.max_u.into_iter().rev() {
                        match prev {
                            Some(old) => {
                                facts.max_u.insert(v, old);
                            }
                            None => {
                                facts.max_u.remove(&v);
                            }
                        }
                    }
                    for (v, prev) in learned.min_u.into_iter().rev() {
                        match prev {
                            Some(old) => {
                                facts.min_u.insert(v, old);
                            }
                            None => {
                                facts.min_u.remove(&v);
                            }
                        }
                    }
                    for pair in learned.or_pairs {
                        facts.or_pairs.remove(&pair);
                    }
                    for v in learned.finite_f {
                        facts.finite_f.remove(&v);
                    }
                    for v in learned.nonzero_f {
                        facts.nonzero_f.remove(&v);
                    }
                    continue;
                }
            };
            let mut added = Vec::new();
            // Reached from one block alone, by one side of its branch: the
            // condition is that side's, here and in every block below.
            let mut learned = Learned::default();
            if passes & FACTS != 0
                && let [p] = tree.preds[b][..]
                && let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                self.learn(resolve(&repl, c), b == t, &mut facts, &mut learned, 8);
            }
            let resolve_fact_val = |insts: &[Inst], repl: &[Option<V>], facts: &Facts, mut cur: V| -> V {
                if passes & FACTS != 0 {
                    for _ in 0..4 {
                        if let Some(&bit) = facts.bits.get(&cur) {
                            return if bit { yes } else { no };
                        }
                        if let V::Inst(si) = cur
                            && let Op::Select(sc, st, sf) = insts[si as usize].op
                            && let Some(&bit) = facts.bits.get(&resolve(repl, sc))
                        {
                            cur = resolve(repl, if bit { st } else { sf });
                            continue;
                        }
                        break;
                    }
                }
                cur
            };
            let mut region = regions.as_ref().map_or(0, |r| r[b]);
            let mut tex_region = tex_regions.as_ref().map_or(0, |r| r[b]);
            let mut rq_region = rq_regions.as_ref().map_or(0, |r| r[b]);
            read.clear();
            // Two joins of the same values from the same blocks are one.
            if passes & REUSE != 0 && self.blocks[b].phis.len() > 1 {
                let mut joins: HashMap<Vec<(usize, V)>, V> = HashMap::new();
                for &p in &self.blocks[b].phis {
                    if repl[p as usize].is_some() {
                        continue;
                    }
                    let ty = self.insts[p as usize].ty;
                    let Op::Phi(incoming) = &self.insts[p as usize].op else {
                        continue;
                    };
                    let mut key: Vec<(usize, V)> = incoming
                        .iter()
                        .map(|&(v, from)| (from, resolve(&repl, v)))
                        .collect();
                    key.sort();
                    // The type too: an undefined value of one type is not
                    // that of another.
                    key.push((ty.0 as usize, V::Global(u32::MAX)));
                    match joins.get(&key) {
                        Some(&first) => {
                            repl[p as usize] = Some(first);
                            changed = true;
                        }
                        None => {
                            joins.insert(key, V::Inst(p));
                        }
                    }
                }
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                let mut op = std::mem::replace(&mut self.insts[i as usize].op, Op::Load(V::Global(0)));
                map_operands(&mut op, |v| {
                    let r = resolve(&repl, v);
                    let cur = resolve_fact_val(&self.insts, &repl, &facts, r);
                    changed |= cur != r;
                    cur
                });
                self.insts[i as usize].op = op;
                if let Op::Cmp(p, x, y) = self.insts[i as usize].op
                    && let Some(&holds) = facts.compares.get(&(p, x, y))
                {
                    repl[i as usize] = Some(if holds { yes } else { no });
                    changed = true;
                    continue;
                }
                if passes & FOLD != 0 {
                    let mut emit_before = None;
                    let simplified = self.simplify(i, &facts, &mut changed, &mut emit_before);
                    if let Some(cmp_id) = emit_before {
                        if repl.len() <= cmp_id as usize {
                            repl.resize(cmp_id as usize + 1, None);
                        }
                        kept.push(cmp_id);
                    }
                    if let Some(v) = simplified {
                        repl[i as usize] = Some(v);
                        changed = true;
                        continue;
                    }
                }
                if passes & FACTS != 0
                    && let Some(v) = self.fold_with_facts(&facts, i, yes)
                {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                let class = self.class(&effects, i);
                let across = if passes & REUSE != 0 && class == Effect::Pure {
                    self.key(i)
                } else if class == Effect::Reads {
                    if rq_regions.is_some()
                        && let Some((f, args)) = self.rayquery_state_read(i)
                    {
                        Some(Key::RayQueryRead(rq_region, f, args.to_vec()))
                    } else if regions.is_some()
                        && let Some(k) = self.raw_srv_key(i, region)
                    {
                        Some(k)
                    } else if tex_regions.is_some() {
                        self.tex_srv_key(i, tex_region)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(key) = across {
                    if let Some(&(first, def_d)) = known.get(&key) {
                        let max_dist = match &key {
                            Key::BufferRead(..) | Key::TexRead(..) => max_buf_dom_dist,
                            _ => usize::MAX,
                        };
                        if dom_depth[b].saturating_sub(def_d) <= max_dist {
                            repl[i as usize] = Some(first);
                            changed = true;
                            continue;
                        }
                        // Distance exceeded: shadow with this local definition so
                        // immediate descendants can reuse `i` without extending
                        // `first`'s live range across dozens of blocks.
                        let prev = known.insert(key.clone(), (V::Inst(i), dom_depth[b]));
                        added.push((key, prev));
                    } else {
                        known.insert(key.clone(), (V::Inst(i), dom_depth[b]));
                        added.push((key, None));
                    }
                }
                // Reads of memory, and wave operations (the same lanes run
                // the whole block): the block's own earlier one.
                if passes & LOADS != 0
                    && matches!(class, Effect::Reads | Effect::Lanes)
                    && let Some(key) = self.key(i)
                {
                    if let Some(&first) = read.get(&key) {
                        repl[i as usize] = Some(first);
                        changed = true;
                        continue;
                    }
                    read.insert(key, V::Inst(i));
                }
                if class == Effect::Writes {
                    if self.is_global_buffer_write(&effects, i) {
                        region = self.blocks.len() + i as usize;
                    }
                    if self.is_global_texture_write(&effects, i) {
                        tex_region = self.blocks.len() + i as usize;
                    }
                    if rq_regions.is_some() && self.is_rayquery_mutator(i) {
                        rq_region = self.blocks.len() + i as usize;
                    }
                    // Stage output writes modify neither memory nor active lane masks.
                    let is_stage_output = matches!(
                        &self.insts[i as usize].op,
                        Op::Call(f, _) if {
                            let name = self.funcs[*f as usize].name.as_str();
                            let short = name.strip_prefix("dx.op.").unwrap_or(name);
                            short.starts_with("storeOutput")
                                || short.starts_with("storePatchConstant")
                                || short.starts_with("storeVertexOutput")
                                || short.starts_with("storePrimitiveOutput")
                                || short.starts_with("setMeshOutputCounts")
                                || short.starts_with("emitIndices")
                        }
                    );
                    if !is_stage_output {
                        read.clear();
                    }
                }
                if !facts.finite_f.is_empty()
                    && self.finite_reads
                    && let Some((nf, _, _)) = self.nonfinite_cache.as_ref()
                    && !self.finite_data(V::Inst(i), nf)
                {
                    let is_fin = |x: V| {
                        self.finite_data(x, nf) || facts.finite_f.contains(&self.strip(x))
                    };
                    let float_ty = matches!(
                        self.types[self.insts[i as usize].ty.0 as usize],
                        TypeDef::Float | TypeDef::Half
                    );
                    let becomes_fin = match &self.insts[i as usize].op {
                        Op::Cast(Cast::Bitcast | Cast::FpExt, x) => is_fin(*x),
                        Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if float_ty => {
                            is_fin(*a) && is_fin(*b)
                        }
                        Op::Select(_, a, b) => is_fin(*a) && is_fin(*b),
                        Op::Call(_, args) => match (
                            args.first().and_then(|v| self.int_k(*v)).map(|(_, c)| c),
                            args.get(1..),
                        ) {
                            (Some(6 | 22 | 26..=29 | 12 | 13), Some([x])) => is_fin(*x),
                            (Some(35 | 36), Some([a, b])) => is_fin(*a) && is_fin(*b),
                            (Some(46), Some([a, b, c])) => is_fin(*a) && is_fin(*b) && is_fin(*c),
                            _ => false,
                        },
                        _ => false,
                    };
                    if becomes_fin {
                        facts.record_finite(V::Inst(i), &mut learned);
                    }
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                let r = resolve(&repl, c);
                let cur = resolve_fact_val(&self.insts, &repl, &facts, r);
                if cur != r {
                    changed = true;
                }
                self.blocks[b].term = Some(Term::CondBr(cur, t, f));
            }
            if passes & FACTS != 0 {
                let mut succ_edges: [(usize, Option<(V, bool)>); 2] = [(usize::MAX, None); 2];
                let succ_len = match self.blocks[b].term {
                    Some(Term::Br(s)) => {
                        succ_edges[0] = (s, None);
                        1
                    }
                    Some(Term::CondBr(c, t, f)) => {
                        let rc = resolve(&repl, c);
                        if t == f {
                            succ_edges[0] = (t, None);
                            1
                        } else {
                            succ_edges[0] = (t, Some((rc, true)));
                            succ_edges[1] = (f, Some((rc, false)));
                            2
                        }
                    }
                    _ => 0,
                };
                for &(succ, edge_bit) in &succ_edges[..succ_len] {
                    let phi_count = self.blocks[succ].phis.len();
                    for pi in 0..phi_count {
                        let p = self.blocks[succ].phis[pi];
                        if repl[p as usize].is_some() {
                            continue;
                        }
                        let mut op = std::mem::replace(
                            &mut self.insts[p as usize].op,
                            Op::Load(V::Global(0)),
                        );
                        if let Op::Phi(ref mut incoming) = op {
                            for (v, from) in incoming.iter_mut() {
                                if *from != b {
                                    continue;
                                }
                                let r = resolve(&repl, *v);
                                let mut cur = r;
                                for _ in 0..4 {
                                    let bit = facts.bits.get(&cur).copied().or_else(|| {
                                        edge_bit.and_then(|(ec, eb)| (cur == ec).then_some(eb))
                                    });
                                    if let Some(bv) = bit {
                                        cur = if bv { yes } else { no };
                                        break;
                                    }
                                    if let V::Inst(si) = cur
                                        && let Op::Select(sc, st, sf) = self.insts[si as usize].op
                                    {
                                        let rsc = resolve(&repl, sc);
                                        let sbit = facts.bits.get(&rsc).copied().or_else(|| {
                                            edge_bit.and_then(|(ec, eb)| (rsc == ec).then_some(eb))
                                        });
                                        if let Some(bv) = sbit {
                                            cur = resolve(&repl, if bv { st } else { sf });
                                            continue;
                                        }
                                    }
                                    break;
                                }
                                if cur != r {
                                    *v = cur;
                                    changed = true;
                                }
                            }
                        }
                        self.insts[p as usize].op = op;
                    }
                }
            }
            steps.push(Step::Leave(added, learned));
            for &c in tree.children[b].iter().rev() {
                steps.push(Step::Enter(c));
            }
        }
        if !changed {
            return false;
        }
        // Everything that read a replaced value reads its replacement
        // (joins read values from blocks walked after them).
        for blk in &mut self.blocks {
            blk.phis.retain(|&p| repl[p as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(&repl, v));
            }
        }
        true
    }

    /// [`FOLD`]: a branch on a constant goes one way. The side not taken
    /// loses the branching block's values at its joins, and so do the joins
    /// of blocks that nothing reaches any more. Returns whether a branch
    /// changed.
    fn prune(&mut self) -> bool {
        let mut changed = false;
        for b in 0..self.blocks.len() {
            let Some(Term::CondBr(c, t, f)) = self.blocks[b].term else {
                continue;
            };
            // Both sides one block: two edges into it, left as they are.
            if t == f {
                continue;
            }
            let Some((_, k)) = self.int_k(c) else {
                continue;
            };
            let (taken, not) = if k != 0 { (t, f) } else { (f, t) };
            self.blocks[b].term = Some(Term::Br(taken));
            changed = true;
            for n in 0..self.blocks[not].phis.len() {
                let p = self.blocks[not].phis[n];
                if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                    incoming.retain(|&(_, from)| from != b);
                }
            }
        }
        if !changed {
            return false;
        }
        let reached = self.reached();
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for (_, blk) in blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &p in &blk.phis {
                if let Op::Phi(incoming) = &mut insts[p as usize].op {
                    incoming.retain(|&(_, from)| reached[from]);
                }
            }
        }
        true
    }

    /// [`FOLD`]: contracts empty unconditional forward trampoline blocks,
    /// folds degenerate `CondBr(c, s, s)`, and merges linear single-predecessor
    /// chains (`P -> B`) while preserving loop headers and critical-edge phi
    /// trampolines.
    fn simplify_cfg(&mut self) -> bool {
        if self.blocks.len() <= 1 {
            return false;
        }
        let mut any_changed = false;
        for _ in 0..24 {
            let n = self.blocks.len();
            let tree = self.dominator_tree();
            let mut rpo = vec![usize::MAX; n];
            for (idx, &b) in tree.order.iter().enumerate() {
                rpo[b] = idx;
            }
            let mut is_loop_header = vec![false; n];
            for &b in &tree.order {
                for &p in &tree.preds[b] {
                    if rpo[p] != usize::MAX && rpo[p] >= rpo[b] {
                        is_loop_header[b] = true;
                        break;
                    }
                }
            }

            let mut round_changed = false;

            // Pass A: fold identical CondBr(c, s, s) -> Br(s) when phi values match.
            for &b in &tree.order {
                let Some(Term::CondBr(_, t, f)) = self.blocks[b].term else {
                    continue;
                };
                if t != f {
                    continue;
                }
                let s = t;
                let phis_ok = self.blocks[s].phis.iter().all(|&p| {
                    let Op::Phi(incoming) = &self.insts[p as usize].op else {
                        return true;
                    };
                    let mut first: Option<V> = None;
                    for &(v, from) in incoming {
                        if from == b {
                            match first {
                                None => first = Some(v),
                                Some(prev) if prev != v => return false,
                                _ => {}
                            }
                        }
                    }
                    true
                });
                if !phis_ok {
                    continue;
                }
                self.blocks[b].term = Some(Term::Br(s));
                for &p in &self.blocks[s].phis {
                    if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                        let mut kept_one = false;
                        incoming.retain(|&(_, from)| {
                            if from != b {
                                true
                            } else if !kept_one {
                                kept_one = true;
                                true
                            } else {
                                false
                            }
                        });
                    }
                }
                round_changed = true;
            }

            // Pass A2: collapse empty diamonds `B -> (T, F)` where `T` and `F` are
            // distinct single-predecessor empty non-header blocks both jumping to the
            // same successor `S`, and all phis in `S` agree on `T` and `F` (e.g. the
            // leftover `tid == 0` diamond after hoisting mesh `GS_ALLOC_REQ`).
            for &b in &tree.order {
                let Some(Term::CondBr(_, t, f)) = self.blocks[b].term else {
                    continue;
                };
                if t == f || t == 0 || f == 0 || is_loop_header[t] || is_loop_header[f] {
                    continue;
                }
                if tree.preds[t].len() != 1 || tree.preds[f].len() != 1 {
                    continue;
                }
                if !self.blocks[t].phis.is_empty()
                    || !self.blocks[t].body.is_empty()
                    || !self.blocks[f].phis.is_empty()
                    || !self.blocks[f].body.is_empty()
                {
                    continue;
                }
                let (Some(Term::Br(st)), Some(Term::Br(sf))) = (self.blocks[t].term, self.blocks[f].term) else {
                    continue;
                };
                if st != sf || st == t || st == f || st == b {
                    continue;
                }
                let s = st;
                let b_already_pred = tree.preds[s].contains(&b);
                let phis_ok = self.blocks[s].phis.iter().all(|&p| {
                    let Op::Phi(incoming) = &self.insts[p as usize].op else {
                        return true;
                    };
                    let vt = incoming.iter().find(|&&(_, from)| from == t).map(|&(v, _)| v);
                    let vf = incoming.iter().find(|&&(_, from)| from == f).map(|&(v, _)| v);
                    let (Some(vt), Some(vf)) = (vt, vf) else {
                        return false;
                    };
                    if vt != vf {
                        return false;
                    }
                    if b_already_pred {
                        let vb = incoming.iter().find(|&&(_, from)| from == b).map(|&(v, _)| v);
                        return vb == Some(vt);
                    }
                    true
                });
                if !phis_ok {
                    continue;
                }
                self.blocks[b].term = Some(Term::Br(s));
                for &p in &self.blocks[s].phis {
                    if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                        if b_already_pred {
                            incoming.retain(|&(_, from)| from != t && from != f);
                        } else {
                            let mut replaced = false;
                            incoming.retain_mut(|entry| {
                                if entry.1 == t && !replaced {
                                    entry.1 = b;
                                    replaced = true;
                                    true
                                } else {
                                    entry.1 != t && entry.1 != f
                                }
                            });
                        }
                    }
                }
                round_changed = true;
            }

            // Pass B: bypass empty unconditional non-header trampolines `P -> B -> S`.
            for &b in &tree.order {
                if b == 0 || is_loop_header[b] {
                    continue;
                }
                let Some(Term::Br(s)) = self.blocks[b].term else {
                    continue;
                };
                if s == b || !self.blocks[b].phis.is_empty() || !self.blocks[b].body.is_empty() {
                    continue;
                }
                let preds = tree.preds[b].clone();
                let s_has_phis = !self.blocks[s].phis.is_empty();
                for p in preds {
                    if p == b || rpo[p] == usize::MAX {
                        continue;
                    }
                    let Some(p_term) = self.blocks[p].term else {
                        continue;
                    };
                    if matches!(p_term, Term::CondBr(_, t, f) if t == b && f == b) {
                        continue;
                    }
                    let already_pred = successors(Some(p_term)).contains(&s);
                    // Do not undo critical-edge splitting into multi-predecessor joins or
                    // loop headers when `p` stays a `CondBr` (collapsing `CondBr -> Br(s)`
                    // when `already_pred` is true is still safe).
                    if matches!(p_term, Term::CondBr(_, t, f) if t != s && f != s)
                        && (tree.preds[s].len() >= 2 || is_loop_header[s])
                    {
                        continue;
                    }
                    if s_has_phis && already_pred {
                        let compatible = self.blocks[s].phis.iter().all(|&phi| {
                            let Op::Phi(incoming) = &self.insts[phi as usize].op else {
                                return true;
                            };
                            let vb = incoming.iter().find(|&&(_, from)| from == b).map(|&(v, _)| v);
                            let vp = incoming.iter().find(|&&(_, from)| from == p).map(|&(v, _)| v);
                            vb.is_some() && vb == vp
                        });
                        if !compatible {
                            continue;
                        }
                    }
                    let new_term = match p_term {
                        Term::Br(x) if x == b => Term::Br(s),
                        Term::CondBr(c, t, f) if t == b => {
                            if f == s {
                                Term::Br(s)
                            } else {
                                Term::CondBr(c, s, f)
                            }
                        }
                        Term::CondBr(c, t, f) if f == b => {
                            if t == s {
                                Term::Br(s)
                            } else {
                                Term::CondBr(c, t, s)
                            }
                        }
                        _ => continue,
                    };
                    self.blocks[p].term = Some(new_term);
                    if s_has_phis && !already_pred {
                        for &phi in &self.blocks[s].phis {
                            if let Op::Phi(incoming) = &mut self.insts[phi as usize].op
                                && let Some(&(v, _)) = incoming.iter().find(|&&(_, from)| from == b)
                            {
                                incoming.push((v, p));
                            }
                        }
                    }
                    round_changed = true;
                }
            }

            if round_changed {
                let reached = self.reached();
                let (blocks, insts) = (&mut self.blocks, &mut self.insts);
                for (b, blk) in blocks.iter_mut().enumerate() {
                    if reached[b] {
                        for &p in &blk.phis {
                            if let Op::Phi(incoming) = &mut insts[p as usize].op {
                                incoming.retain(|&(_, from)| reached[from]);
                            }
                        }
                    } else {
                        blk.body.clear();
                        blk.phis.clear();
                        blk.term = None;
                    }
                }
                any_changed = true;
                continue;
            }

            // Pass C: merge linear single-predecessor chain `P -> B` (`P.term == Br(B)`).
            let mut touched = vec![false; n];
            for &b in &tree.order {
                if b == 0 || is_loop_header[b] || touched[b] || !self.blocks[b].phis.is_empty() {
                    continue;
                }
                if tree.preds[b].len() != 1 {
                    continue;
                }
                let p = tree.preds[b][0];
                if p == b
                    || touched[p]
                    || !matches!(self.blocks[p].term, Some(Term::Br(t)) if t == b)
                {
                    continue;
                }
                let Some(b_term) = self.blocks[b].term else {
                    continue;
                };
                let mut b_body = std::mem::take(&mut self.blocks[b].body);
                self.blocks[p].body.append(&mut b_body);
                self.blocks[p].term = Some(b_term);
                self.blocks[b].term = None;
                let succs = successors(Some(b_term));
                for (idx, &s) in succs.iter().enumerate() {
                    if succs[..idx].contains(&s) {
                        continue;
                    }
                    for &phi in &self.blocks[s].phis {
                        if let Op::Phi(incoming) = &mut self.insts[phi as usize].op {
                            for (_, from) in incoming.iter_mut() {
                                if *from == b {
                                    *from = p;
                                }
                            }
                        }
                    }
                }
                touched[p] = true;
                touched[b] = true;
                round_changed = true;
            }
            if round_changed {
                any_changed = true;
                continue;
            }
            // Pass D: coalesce consecutive same- or opposite-condition diamonds:
            //   B: CondBr(c1, t1, f1) -> {true_arm?, false_arm?} -> J -> CondBr(c2, t2, f2)
            // where `c2` is equivalent to `c1` or `!c1`, `J.body` is empty, and
            // `preds[J] == {true_src, false_src}`. Supports empty or non-empty
            // `J.phis`: threads phi values into `next_t`/`next_f`, updates phi
            // uses at their unique diamond rejoin `K`, and relocates any still-
            // live `J.phis` into `K.phis`.
            let swap_fp = |pred_v: u8| -> u8 {
                let eq = pred_v & 1;
                let gt = (pred_v & 2) << 1;
                let lt = (pred_v & 4) >> 1;
                (pred_v & 8) | eq | gt | lt
            };
            let cond_relation = |this: &Self, c1: V, c2: V| -> Option<bool> {
                let peel_not = |mut v: V| -> (V, bool) {
                    let mut inv = false;
                    while let Some(inner) = this.bool_not(v) {
                        v = inner;
                        inv = !inv;
                    }
                    (v, inv)
                };
                let (r1, inv1) = peel_not(c1);
                let (r2, inv2) = peel_not(c2);
                if r1 == r2 {
                    return Some(inv1 ^ inv2);
                }
                let (V::Inst(i1), V::Inst(i2)) = (r1, r2) else {
                    return None;
                };
                let (Op::Cmp(p1, a1, b1), Op::Cmp(p2, a2, b2)) =
                    (&this.insts[i1 as usize].op, &this.insts[i2 as usize].op)
                else {
                    return None;
                };
                let is_fp1 = *p1 <= pred::TRUE;
                let is_fp2 = *p2 <= pred::TRUE;
                if is_fp1 != is_fp2 {
                    return None;
                }
                if !is_fp1
                    && (!(pred::EQ..=pred::SLE).contains(p1) || !(pred::EQ..=pred::SLE).contains(p2))
                {
                    return None;
                }
                let p2_aligned = if (*a1, *b1) == (*a2, *b2) {
                    *p2
                } else if (*a1, *b1) == (*b2, *a2) {
                    if is_fp2 {
                        swap_fp(*p2)
                    } else {
                        swap_int_pred(*p2)
                    }
                } else {
                    return None;
                };
                if *p1 == p2_aligned {
                    Some(inv1 ^ inv2)
                } else if p2_aligned == opposite(*p1) {
                    Some(inv1 ^ inv2 ^ true)
                } else {
                    None
                }
            };
            for &b in &tree.order {
                if touched[b] {
                    continue;
                }
                let Some(Term::CondBr(c1, t1, f1)) = self.blocks[b].term else {
                    continue;
                };
                if t1 == f1 {
                    continue;
                }
                let arm_of = |succ: usize| -> (Option<usize>, usize, usize) {
                    if succ != 0
                        && succ != b
                        && !touched[succ]
                        && !is_loop_header[succ]
                        && tree.preds[succ].len() == 1
                        && tree.preds[succ][0] == b
                        && self.blocks[succ].phis.is_empty()
                        && let Some(Term::Br(target)) = self.blocks[succ].term
                        && target != succ
                    {
                        (Some(succ), succ, target)
                    } else {
                        (None, b, succ)
                    }
                };
                let (true_arm, true_src, jt) = arm_of(t1);
                let (false_arm, false_src, jf) = arm_of(f1);
                if jt != jf || (true_arm.is_none() && false_arm.is_none()) {
                    continue;
                }
                let j = jt;
                if j == 0
                    || j == b
                    || Some(j) == true_arm
                    || Some(j) == false_arm
                    || touched[j]
                    || is_loop_header[j]
                    || !self.blocks[j].body.is_empty()
                    || tree.preds[j].len() != 2
                    || !tree.preds[j].contains(&true_src)
                    || !tree.preds[j].contains(&false_src)
                {
                    continue;
                }
                let Some(Term::CondBr(c2, t2, f2)) = self.blocks[j].term else {
                    continue;
                };
                if t2 == f2 {
                    continue;
                }
                let Some(inverted) = cond_relation(self, c1, c2) else {
                    continue;
                };
                let (next_t, next_f) = if inverted { (f2, t2) } else { (t2, f2) };
                if next_t == 0
                    || next_f == 0
                    || next_t == j
                    || next_f == j
                    || next_t == b
                    || next_f == b
                    || Some(next_t) == true_arm
                    || Some(next_f) == true_arm
                    || Some(next_t) == false_arm
                    || Some(next_f) == false_arm
                    || touched[next_t]
                    || touched[next_f]
                    || is_loop_header[next_t]
                    || is_loop_header[next_f]
                    || tree.preds[next_t].contains(&true_src)
                    || tree.preds[next_f].contains(&false_src)
                {
                    continue;
                }

                let mut phi_map: HashMap<u32, (V, V)> = HashMap::new();
                let mut rejoin: Option<(usize, usize, usize)> = None;
                let mut keep_at_k: HashSet<u32> = HashSet::new();
                let nt_single = tree.preds[next_t].len() == 1 && tree.preds[next_t][0] == j;
                let nf_single = tree.preds[next_f].len() == 1 && tree.preds[next_f][0] == j;

                if !self.blocks[j].phis.is_empty() {
                    let j_phi_set: HashSet<u32> = self.blocks[j].phis.iter().copied().collect();
                    if let V::Inst(ci) = c2
                        && j_phi_set.contains(&ci)
                    {
                        continue;
                    }
                    let mut phis_ok = true;
                    for &p in &self.blocks[j].phis {
                        let Op::Phi(incoming) = &self.insts[p as usize].op else {
                            phis_ok = false;
                            break;
                        };
                        if incoming.len() != 2 {
                            phis_ok = false;
                            break;
                        }
                        let vt = incoming
                            .iter()
                            .find_map(|&(v, from)| (from == true_src).then_some(v));
                        let vf = incoming
                            .iter()
                            .find_map(|&(v, from)| (from == false_src).then_some(v));
                        let (Some(vt), Some(vf)) = (vt, vf) else {
                            phis_ok = false;
                            break;
                        };
                        if matches!(vt, V::Inst(x) if j_phi_set.contains(&x))
                            || matches!(vf, V::Inst(x) if j_phi_set.contains(&x))
                        {
                            phis_ok = false;
                            break;
                        }
                        phi_map.insert(p, (vt, vf));
                    }
                    if !phis_ok {
                        continue;
                    }

                    let cand_rejoin = if nt_single
                        && nf_single
                        && let Some(Term::Br(kt)) = self.blocks[next_t].term
                        && let Some(Term::Br(kf)) = self.blocks[next_f].term
                        && kt == kf
                        && tree.preds[kt].len() == 2
                        && tree.preds[kt].contains(&next_t)
                        && tree.preds[kt].contains(&next_f)
                    {
                        Some((kt, next_t, next_f))
                    } else if nt_single
                        && matches!(self.blocks[next_t].term, Some(Term::Br(kt)) if kt == next_f)
                        && tree.preds[next_f].len() == 2
                        && tree.preds[next_f].contains(&j)
                        && tree.preds[next_f].contains(&next_t)
                    {
                        Some((next_f, next_t, false_src))
                    } else if nf_single
                        && matches!(self.blocks[next_f].term, Some(Term::Br(kf)) if kf == next_t)
                        && tree.preds[next_t].len() == 2
                        && tree.preds[next_t].contains(&j)
                        && tree.preds[next_t].contains(&next_f)
                    {
                        Some((next_t, true_src, next_f))
                    } else {
                        None
                    };
                    if let Some((kb, kt_pred, kf_pred)) = cand_rejoin
                        && kb != 0
                        && kb != b
                        && kb != j
                        && Some(kb) != true_arm
                        && Some(kb) != false_arm
                        && !touched[kb]
                        && !is_loop_header[kb]
                    {
                        rejoin = Some((kb, kt_pred, kf_pred));
                    }

                    let rejoin_blk = rejoin.map(|(kb, _, _)| kb);
                    let mut uses_ok = true;
                    for &ub in &tree.order {
                        if ub == j {
                            continue;
                        }
                        for &id in &self.blocks[ub].phis {
                            if let Op::Phi(incoming) = &self.insts[id as usize].op {
                                for &(v, from) in incoming {
                                    let V::Inst(p) = v else { continue };
                                    if !phi_map.contains_key(&p) {
                                        continue;
                                    }
                                    if (ub == next_t || ub == next_f) && from == j {
                                        continue;
                                    }
                                    if let Some(kb) = rejoin_blk {
                                        if ub == kb
                                            && ((from == next_t && next_t != kb)
                                                || (from == next_f && next_f != kb))
                                        {
                                            continue;
                                        }
                                        if ub != next_t
                                            && ub != next_f
                                            && ub != kb
                                            && Self::dominates(&tree.idom, kb, from)
                                        {
                                            keep_at_k.insert(p);
                                            continue;
                                        }
                                    }
                                    uses_ok = false;
                                    break;
                                }
                            }
                            if !uses_ok {
                                break;
                            }
                        }
                        if !uses_ok {
                            break;
                        }
                        let mut check_use = |v: V| {
                            let V::Inst(p) = v else { return };
                            if !phi_map.contains_key(&p) {
                                return;
                            }
                            if ub == next_t && Some(ub) != rejoin_blk {
                                if !nt_single {
                                    uses_ok = false;
                                }
                            } else if ub == next_f && Some(ub) != rejoin_blk {
                                if !nf_single {
                                    uses_ok = false;
                                }
                            } else if let Some(kb) = rejoin_blk
                                && Self::dominates(&tree.idom, kb, ub)
                            {
                                keep_at_k.insert(p);
                            } else {
                                uses_ok = false;
                            }
                        };
                        for &id in &self.blocks[ub].body {
                            for_each_operand(&self.insts[id as usize].op, &mut check_use);
                        }
                        if let Some(Term::CondBr(c, ..)) = self.blocks[ub].term {
                            check_use(c);
                        }
                        if !uses_ok {
                            break;
                        }
                    }
                    if !uses_ok {
                        continue;
                    }
                }

                if let Some(at) = true_arm {
                    self.blocks[at].term = Some(Term::Br(next_t));
                }
                if let Some(af) = false_arm {
                    self.blocks[af].term = Some(Term::Br(next_f));
                }
                let new_t1 = true_arm.unwrap_or(next_t);
                let new_f1 = false_arm.unwrap_or(next_f);
                self.blocks[b].term = Some(Term::CondBr(c1, new_t1, new_f1));

                for &phi in &self.blocks[next_t].phis {
                    if let Op::Phi(incoming) = &mut self.insts[phi as usize].op {
                        for (v, from) in incoming.iter_mut() {
                            if *from == j {
                                *from = true_src;
                                if let V::Inst(p) = *v
                                    && let Some(&(vt, _)) = phi_map.get(&p)
                                {
                                    *v = vt;
                                }
                            }
                        }
                    }
                }
                for &phi in &self.blocks[next_f].phis {
                    if let Op::Phi(incoming) = &mut self.insts[phi as usize].op {
                        for (v, from) in incoming.iter_mut() {
                            if *from == j {
                                *from = false_src;
                                if let V::Inst(p) = *v
                                    && let Some(&(_, vf)) = phi_map.get(&p)
                                {
                                    *v = vf;
                                }
                            }
                        }
                    }
                }

                if !phi_map.is_empty() {
                    let rejoin_blk = rejoin.map(|(kb, _, _)| kb);
                    if nt_single && Some(next_t) != rejoin_blk {
                        for &id in &self.blocks[next_t].body {
                            map_operands(&mut self.insts[id as usize].op, |v| {
                                if let V::Inst(p) = v
                                    && let Some(&(vt, _)) = phi_map.get(&p)
                                {
                                    vt
                                } else {
                                    v
                                }
                            });
                        }
                        if let Some(Term::CondBr(V::Inst(p), t, f)) = self.blocks[next_t].term
                            && let Some(&(vt, _)) = phi_map.get(&p)
                        {
                            self.blocks[next_t].term = Some(Term::CondBr(vt, t, f));
                        }
                    }
                    if nf_single && Some(next_f) != rejoin_blk {
                        for &id in &self.blocks[next_f].body {
                            map_operands(&mut self.insts[id as usize].op, |v| {
                                if let V::Inst(p) = v
                                    && let Some(&(_, vf)) = phi_map.get(&p)
                                {
                                    vf
                                } else {
                                    v
                                }
                            });
                        }
                        if let Some(Term::CondBr(V::Inst(p), t, f)) = self.blocks[next_f].term
                            && let Some(&(_, vf)) = phi_map.get(&p)
                        {
                            self.blocks[next_f].term = Some(Term::CondBr(vf, t, f));
                        }
                    }
                    if let Some((kb, k_true_pred, k_false_pred)) = rejoin {
                        for &phi in &self.blocks[kb].phis {
                            if let Op::Phi(incoming) = &mut self.insts[phi as usize].op {
                                for (v, from) in incoming.iter_mut() {
                                    let V::Inst(p) = *v else { continue };
                                    if let Some(&(vt, vf)) = phi_map.get(&p) {
                                        if next_t != kb && *from == next_t {
                                            *v = vt;
                                        } else if next_f != kb && *from == next_f {
                                            *v = vf;
                                        }
                                    }
                                }
                            }
                        }
                        let moved: Vec<u32> = self.blocks[j]
                            .phis
                            .iter()
                            .copied()
                            .filter(|p| keep_at_k.contains(p))
                            .collect();
                        for p in moved {
                            let (vt, vf) = phi_map[&p];
                            self.insts[p as usize].op =
                                Op::Phi(vec![(vt, k_true_pred), (vf, k_false_pred)]);
                            self.blocks[kb].phis.push(p);
                        }
                        touched[kb] = true;
                    }
                }

                self.blocks[j].phis.clear();
                self.blocks[j].term = None;
                touched[b] = true;
                if let Some(at) = true_arm {
                    touched[at] = true;
                }
                if let Some(af) = false_arm {
                    touched[af] = true;
                }
                touched[j] = true;
                touched[next_t] = true;
                touched[next_f] = true;
                round_changed = true;
            }
            if !round_changed {
                break;
            }
            any_changed = true;
        }
        any_changed
    }

    /// [`FOLD`]: merges structurally identical single-entry dominator subtrees
    /// (tail-duplicated branches such as multi-stage culling pipelines) bottom-up.
    /// Two disjoint subtrees with identical enclosing loop, empty root phis,
    /// identical external operands, identical external exits and exit-phi
    /// incoming values, no wave/quad/barrier/ray-query ops, and no non-phi
    /// escaping definitions collapse into one by redirecting the duplicate's
    /// predecessors to the canonical survivor.
    fn merge_identical_regions(&mut self) -> bool {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        enum CanonV {
            Local(u32),
            Ext(V),
        }
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        enum CanonBlk {
            Local(u32),
            Ext(usize),
        }
        #[derive(PartialEq, Eq, Hash)]
        enum CanonOp {
            Bin(Bin, CanonV, CanonV),
            Cast(Cast, CanonV),
            Cmp(u8, CanonV, CanonV),
            Select(CanonV, CanonV, CanonV),
            Extract(CanonV, u32),
            Call(u32, Vec<CanonV>),
            Gep(Ty, CanonV, Vec<CanonV>),
            Load(CanonV),
            Store(CanonV, CanonV),
            AtomicRmw(Rmw, CanonV, CanonV),
            CmpXchg(CanonV, CanonV, CanonV),
        }
        #[derive(PartialEq, Eq, Hash)]
        enum CanonTerm {
            Br(CanonBlk),
            CondBr(CanonV, CanonBlk, CanonBlk),
            Ret,
        }
        #[derive(PartialEq, Eq, Hash)]
        struct CanonBlock {
            phis: Vec<(Ty, Vec<(CanonV, CanonBlk)>)>,
            body: Vec<(Ty, u8, bool, bool, bool, Option<Tag>, CanonOp)>,
            term: CanonTerm,
            exit_phis: Vec<(usize, Vec<CanonV>)>,
        }
        #[derive(PartialEq, Eq, Hash)]
        struct RegionKey {
            loop_hdr: Option<usize>,
            blocks: Vec<CanonBlock>,
        }

        const MAX_REGION_BLOCKS: usize = 256;
        let mut any_changed = false;

        for _ in 0..10 {
            let n = self.blocks.len();
            if n <= 2 {
                break;
            }
            let tree = self.dominator_tree();
            let effects = self.effects();
            let (tin, tout, _, _) = self.dfs_and_loop_depths(&tree);
            let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];

            let mut is_loop_header = vec![false; n];
            let mut innermost_loop: Vec<Option<usize>> = vec![None; n];
            for &h in &tree.order {
                let mut back_preds = Vec::new();
                for &p in &tree.preds[h] {
                    if dominates(h, p) {
                        back_preds.push(p);
                    }
                }
                if back_preds.is_empty() {
                    continue;
                }
                is_loop_header[h] = true;
                let mut in_loop = vec![false; n];
                in_loop[h] = true;
                let mut work = Vec::new();
                for p in back_preds {
                    if !in_loop[p] {
                        in_loop[p] = true;
                        work.push(p);
                    }
                }
                while let Some(cur) = work.pop() {
                    for &p in &tree.preds[cur] {
                        if !in_loop[p] && dominates(h, p) {
                            in_loop[p] = true;
                            work.push(p);
                        }
                    }
                }
                for (b, &inside) in in_loop.iter().enumerate() {
                    if inside
                        && innermost_loop[b].is_none_or(|prev| tin[h] > tin[prev])
                    {
                        innermost_loop[b] = Some(h);
                    }
                }
            }

            let mut forbidden_blk = vec![false; n];
            let mut use_sites: Vec<Vec<(usize, Option<usize>)>> = vec![Vec::new(); self.insts.len()];
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    if let Op::Phi(inc) = &self.insts[p as usize].op {
                        for &(v, from) in inc {
                            if let V::Inst(id) = v {
                                use_sites[id as usize].push((b, Some(from)));
                            }
                        }
                    }
                }
                for &id in &self.blocks[b].body {
                    let eff = self.class(&effects, id);
                    if eff == Effect::Lanes {
                        forbidden_blk[b] = true;
                    } else if let Op::Call(f, _) = &self.insts[id as usize].op {
                        let name = self.funcs[*f as usize].name.as_str();
                        if name == "dx.op.barrier"
                            || name == "dx.op.allocateRayQuery"
                            || name.starts_with("dx.op.rayQuery_")
                        {
                            forbidden_blk[b] = true;
                        }
                    }
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            use_sites[u as usize].push((b, None));
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(c), _, _)) = self.blocks[b].term {
                    use_sites[c as usize].push((b, None));
                }
            }

            // Collect candidate single-entry dominator subtrees.
            let mut candidates: Vec<(usize, Vec<usize>)> = Vec::new();
            let mut vis = vec![0u32; n];
            let mut stamp = 0u32;
            for &u in &tree.order {
                if u == 0
                    || is_loop_header[u]
                    || !self.blocks[u].phis.is_empty()
                    || self.blocks[u].term.is_none()
                    || forbidden_blk[u]
                {
                    continue;
                }
                stamp += 1;
                let mut sub = Vec::new();
                let mut stk = vec![u];
                let mut ok = true;
                while let Some(b) = stk.pop() {
                    if vis[b] == stamp {
                        continue;
                    }
                    vis[b] = stamp;
                    if forbidden_blk[b] || sub.len() >= MAX_REGION_BLOCKS {
                        ok = false;
                        break;
                    }
                    let Some(term) = self.blocks[b].term else {
                        ok = false;
                        break;
                    };
                    sub.push(b);
                    match term {
                        Term::Br(t) => {
                            if dominates(u, t) {
                                stk.push(t);
                            }
                        }
                        Term::CondBr(_, t, f) => {
                            if t == f {
                                ok = false;
                                break;
                            }
                            if dominates(u, f) {
                                stk.push(f);
                            }
                            if dominates(u, t) {
                                stk.push(t);
                            }
                        }
                        Term::Ret => {}
                    }
                }
                if !ok {
                    continue;
                }
                if sub.len() == 1 && self.blocks[u].body.is_empty() {
                    continue;
                }
                // Verify no instruction defined in `sub` escapes except through
                // a direct external successor's phi along an edge from `sub`.
                let in_sub = |x: usize| dominates(u, x);
                let mut escapes = false;
                'esc: for &b in &sub {
                    for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                        for &(ub, pred_opt) in &use_sites[id as usize] {
                            if in_sub(ub) {
                                continue;
                            }
                            let ok_exit_phi = pred_opt.is_some_and(&in_sub);
                            if !ok_exit_phi {
                                escapes = true;
                                break 'esc;
                            }
                        }
                    }
                }
                if escapes {
                    continue;
                }
                candidates.push((u, sub));
            }

            // Bottom-up order: smallest subtrees first, earliest RPO breaks ties.
            candidates.sort_by_key(|(u, sub)| (sub.len(), tin[*u]));

            let mut local_blk = vec![u32::MAX; n];
            let mut local_val = vec![u32::MAX; self.insts.len()];
            let mut survivors: HashMap<RegionKey, (usize, Vec<usize>)> = HashMap::new();
            let mut dirty = vec![false; n];
            let mut killed = vec![false; n];
            let mut round_changed = false;

            for (u, sub) in candidates {
                if sub.iter().any(|&b| dirty[b] || killed[b]) {
                    continue;
                }
                if tree.preds[u].iter().any(|&p| dirty[p] || killed[p]) {
                    continue;
                }
                for (idx, &b) in sub.iter().enumerate() {
                    local_blk[b] = idx as u32;
                }
                let mut next_val = 0u32;
                for &b in &sub {
                    for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                        local_val[id as usize] = next_val;
                        next_val += 1;
                    }
                }
                let canon_v = |v: V| -> CanonV {
                    if let V::Inst(id) = v {
                        let lv = local_val[id as usize];
                        if lv != u32::MAX {
                            return CanonV::Local(lv);
                        }
                    }
                    CanonV::Ext(v)
                };
                let canon_blk = |b: usize| -> CanonBlk {
                    let lb = local_blk[b];
                    if lb != u32::MAX {
                        CanonBlk::Local(lb)
                    } else {
                        CanonBlk::Ext(b)
                    }
                };

                let mut cblocks = Vec::with_capacity(sub.len());
                let mut key_ok = true;
                for &b in &sub {
                    let mut cphis = Vec::with_capacity(self.blocks[b].phis.len());
                    for &p in &self.blocks[b].phis {
                        let inst = &self.insts[p as usize];
                        let Op::Phi(inc) = &inst.op else {
                            key_ok = false;
                            break;
                        };
                        let mut pairs: Vec<(CanonV, CanonBlk)> =
                            inc.iter().map(|&(v, from)| (canon_v(v), canon_blk(from))).collect();
                        pairs.sort_by_key(|&(_, fb)| fb);
                        cphis.push((inst.ty, pairs));
                    }
                    if !key_ok {
                        break;
                    }
                    let mut cbody = Vec::with_capacity(self.blocks[b].body.len());
                    for &id in &self.blocks[b].body {
                        let inst = &self.insts[id as usize];
                        let cop = match &inst.op {
                            Op::Bin(op, a, b) => CanonOp::Bin(*op, canon_v(*a), canon_v(*b)),
                            Op::Cast(op, a) => CanonOp::Cast(*op, canon_v(*a)),
                            Op::Cmp(p, a, b) => CanonOp::Cmp(*p, canon_v(*a), canon_v(*b)),
                            Op::Select(c, t, f) => CanonOp::Select(canon_v(*c), canon_v(*t), canon_v(*f)),
                            Op::Extract(a, k) => CanonOp::Extract(canon_v(*a), *k),
                            Op::Call(f, args) => {
                                CanonOp::Call(*f, args.iter().map(|&a| canon_v(a)).collect())
                            }
                            Op::Gep(ty, p, idx) => {
                                CanonOp::Gep(*ty, canon_v(*p), idx.iter().map(|&x| canon_v(x)).collect())
                            }
                            Op::Load(p) => CanonOp::Load(canon_v(*p)),
                            Op::Store(p, v) => CanonOp::Store(canon_v(*p), canon_v(*v)),
                            Op::AtomicRmw(op, p, v) => CanonOp::AtomicRmw(*op, canon_v(*p), canon_v(*v)),
                            Op::CmpXchg(p, e, v) => {
                                CanonOp::CmpXchg(canon_v(*p), canon_v(*e), canon_v(*v))
                            }
                            Op::Phi(_) => {
                                key_ok = false;
                                break;
                            }
                        };
                        cbody.push((
                            inst.ty,
                            inst.flags,
                            inst.precise,
                            self.legacy.contains(&id),
                            self.pure_reads.contains(&id),
                            self.tags.get(&id).copied(),
                            cop,
                        ));
                    }
                    if !key_ok {
                        break;
                    }
                    let term = self.blocks[b].term.expect("checked");
                    let cterm = match term {
                        Term::Br(t) => CanonTerm::Br(canon_blk(t)),
                        Term::CondBr(c, t, f) => CanonTerm::CondBr(canon_v(c), canon_blk(t), canon_blk(f)),
                        Term::Ret => CanonTerm::Ret,
                    };
                    let mut exit_phis = Vec::new();
                    let ext_succs: Vec<usize> = match term {
                        Term::Br(t) if local_blk[t] == u32::MAX => vec![t],
                        Term::CondBr(_, t, f) => {
                            let mut v = Vec::new();
                            if local_blk[t] == u32::MAX {
                                v.push(t);
                            }
                            if local_blk[f] == u32::MAX && f != t {
                                v.push(f);
                            }
                            v
                        }
                        _ => Vec::new(),
                    };
                    for e in ext_succs {
                        if !self.blocks[e].phis.is_empty() {
                            let mut vals = Vec::with_capacity(self.blocks[e].phis.len());
                            for &ep in &self.blocks[e].phis {
                                let Op::Phi(inc) = &self.insts[ep as usize].op else {
                                    key_ok = false;
                                    break;
                                };
                                let Some(&(val, _)) = inc.iter().find(|&&(_, from)| from == b) else {
                                    key_ok = false;
                                    break;
                                };
                                vals.push(canon_v(val));
                            }
                            if !key_ok {
                                break;
                            }
                            exit_phis.push((e, vals));
                        }
                    }
                    if !key_ok {
                        break;
                    }
                    cblocks.push(CanonBlock {
                        phis: cphis,
                        body: cbody,
                        term: cterm,
                        exit_phis,
                    });
                }

                // Clean up scratch maps before deciding whether to merge.
                for &b in &sub {
                    local_blk[b] = u32::MAX;
                    for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                        local_val[id as usize] = u32::MAX;
                    }
                }
                if !key_ok {
                    continue;
                }
                let key = RegionKey {
                    loop_hdr: innermost_loop[u],
                    blocks: cblocks,
                };
                if let Some((surv, surv_sub)) = survivors.get(&key) {
                    let surv = *surv;
                    if surv == u
                        || surv_sub.iter().any(|&b| dirty[b] || killed[b])
                        || tree.preds[u].iter().any(|&p| dominates(surv, p))
                    {
                        continue;
                    }
                    // Redirect all predecessors of `u` to `surv`.
                    for &p in &tree.preds[u] {
                        match self.blocks[p].term {
                            Some(Term::Br(t)) if t == u => {
                                self.blocks[p].term = Some(Term::Br(surv));
                                dirty[p] = true;
                            }
                            Some(Term::CondBr(c, t, f)) if t == u || f == u => {
                                let nt = if t == u { surv } else { t };
                                let nf = if f == u { surv } else { f };
                                self.blocks[p].term = Some(if nt == nf {
                                    Term::Br(nt)
                                } else {
                                    Term::CondBr(c, nt, nf)
                                });
                                dirty[p] = true;
                            }
                            _ => {}
                        }
                    }
                    // Drop exit-phi incoming edges from `sub` and clear dead blocks.
                    for &b in &sub {
                        if let Some(term) = self.blocks[b].term {
                            for &e in successors(Some(term)).iter() {
                                if !dominates(u, e) {
                                    for &ep in &self.blocks[e].phis {
                                        if let Op::Phi(inc) = &mut self.insts[ep as usize].op {
                                            inc.retain(|&(_, from)| from != b);
                                        }
                                    }
                                    dirty[e] = true;
                                }
                            }
                        }
                        killed[b] = true;
                        dirty[b] = true;
                        self.blocks[b].phis.clear();
                        self.blocks[b].body.clear();
                        self.blocks[b].term = None;
                    }
                    round_changed = true;
                } else {
                    survivors.insert(key, (u, sub));
                }
            }

            if !round_changed {
                break;
            }
            any_changed = true;
            self.simplify_cfg();
        }
        any_changed
    }

    /// Whether instruction `i` must stay whatever reads it.
    fn has_effect(&self, effects: &[Effect], i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, _) => effects[*f as usize] == Effect::Writes,
            _ => false,
        }
    }

    /// [`DEAD`]: keeps the instructions with an effect, the branch
    /// conditions, and what they read, transitively; the rest leave their
    /// blocks. Blocks no branch reaches are emptied (they are not written).
    fn drop_dead(&mut self) {
        let effects = self.effects();
        let reached = self.reached();
        let mut live = vec![false; self.insts.len()];
        let mut work: Vec<u32> = Vec::new();
        let mark = |live: &mut [bool], work: &mut Vec<u32>, v: V| {
            if let V::Inst(i) = v
                && !live[i as usize]
            {
                live[i as usize] = true;
                work.push(i);
            }
        };
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in &blk.body {
                if self.has_effect(&effects, i) {
                    mark(&mut live, &mut work, V::Inst(i));
                }
            }
            if let Some(Term::CondBr(c, ..)) = blk.term {
                mark(&mut live, &mut work, c);
            }
        }
        while let Some(i) = work.pop() {
            for_each_operand(&self.insts[i as usize].op, |v| {
                mark(&mut live, &mut work, v)
            });
        }
        for (b, blk) in self.blocks.iter_mut().enumerate() {
            if reached[b] {
                blk.body.retain(|&i| live[i as usize]);
                blk.phis.retain(|&i| live[i as usize]);
            } else {
                blk.body.clear();
                blk.phis.clear();
            }
        }
        self.drop_unused_functions();
        self.drop_unused_tables();
    }

    fn is_raw_buffer_handle(&self, h: V) -> bool {
        let V::Inst(a) = h else {
            return false;
        };
        let Op::Call(f, args) = &self.insts[a as usize].op else {
            return false;
        };
        if self.funcs[*f as usize].name != "dx.op.annotateHandle" {
            return false;
        }
        let Some(&V::Const(props)) = args.get(2) else {
            return false;
        };
        let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
            return false;
        };
        fields
            .first()
            .and_then(|&c| match self.consts[c as usize].1 {
                Const::Int(kind) => Some((kind & 0xFF) == 11),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// Shrinks live `dx.op.rawBufferLoad.*` component masks after [`drop_dead`]
    /// and splits sparse/shifted 32-bit RawBuffer loads so unused components
    /// do not reserve contiguous VGPRs or trigger wasted fetches.
    fn trim_raw_loads(&mut self) {
        let reached = self.reached();
        let n_insts = self.insts.len();
        let mut used_lanes = vec![0u8; n_insts];
        let mut bad_use = vec![false; n_insts];

        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                if let Op::Extract(V::Inst(src), lane) = self.insts[id as usize].op {
                    if lane < 4 {
                        used_lanes[src as usize] |= 1u8 << lane;
                    } else {
                        bad_use[src as usize] = true;
                    }
                } else {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(src) = v {
                            bad_use[src as usize] = true;
                        }
                    });
                }
            }
            if let Some(Term::CondBr(V::Inst(src), ..)) = blk.term {
                bad_use[src as usize] = true;
            }
        }

        let mut extract_remap: HashMap<(u32, u32), (V, u32)> = HashMap::new();
        let mut any_remap = false;

        for b in 0..self.blocks.len() {
            if !reached[b] {
                continue;
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(body.len());

            for i in body {
                let parsed = if let Op::Call(f, ref args) = self.insts[i as usize].op
                    && args.len() == 6
                    && !bad_use[i as usize]
                    && self.int_k(args[0]) == Some((32, 139))
                {
                    let fname = self.funcs[f as usize].name.as_str();
                    if fname.starts_with("dx.op.rawBufferLoad.") {
                        self.int_k(args[4]).map(|(_, m)| {
                            (
                                f,
                                fname == "dx.op.rawBufferLoad.f32"
                                    || fname == "dx.op.rawBufferLoad.i32",
                                (m & 0xF) as u8,
                            )
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };

                let Some((f, is_32, orig_mask)) = parsed else {
                    new_body.push(i);
                    continue;
                };
                let used = used_lanes[i as usize] & orig_mask;
                if used == 0 || used == orig_mask {
                    new_body.push(i);
                    continue;
                }

                let (handle, base_off, elem_off, align_v) = {
                    let Op::Call(_, ref args) = self.insts[i as usize].op else {
                        unreachable!()
                    };
                    (args[1], args[2], args[3], args[5])
                };
                let undef_elem = matches!(
                    elem_off,
                    V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef)
                );
                let can_shift = is_32 && undef_elem && self.is_raw_buffer_handle(handle);

                if !can_shift {
                    let max_lane = 7 - used.leading_zeros();
                    let new_mask = (1u8 << (max_lane + 1)) - 1;
                    if new_mask < orig_mask {
                        let m_val = self.i8(new_mask);
                        if let Op::Call(_, ref mut args) = self.insts[i as usize].op {
                            args[4] = m_val;
                        }
                    }
                    new_body.push(i);
                    continue;
                }

                // Decompose `used` bits in 0..4 into maximal contiguous runs `(start, len)`.
                let mut runs: Vec<(u32, u32)> = Vec::new();
                let mut lane = 0u32;
                while lane < 4 {
                    if (used >> lane) & 1 != 0 {
                        let start = lane;
                        while lane < 4 && ((used >> lane) & 1 != 0) {
                            lane += 1;
                        }
                        runs.push((start, lane - start));
                    } else {
                        lane += 1;
                    }
                }

                let base_k = self.int_k(base_off).filter(|&(bits, _)| bits == 32).map(|(_, k)| k as u32);
                let orig_align = self.int_k(align_v).map(|(_, a)| a as u32);
                let orig_flags = self.insts[i as usize].flags;
                let orig_ty = self.insts[i as usize].ty;
                let orig_precise = self.insts[i as usize].precise;
                let op_k = self.i32(139);
                let is_pure = self.pure_reads.contains(&i);

                for (idx, &(start, len)) in runs.iter().enumerate() {
                    let off_v = if start == 0 {
                        base_off
                    } else if let Some(bk) = base_k {
                        self.i32(bk.wrapping_add(4 * start))
                    } else {
                        let delta_v = self.i32(4 * start);
                        let add_id = self.insts.len() as u32;
                        let i32t = self.int(32);
                        self.insts.push(super::Inst {
                            ty: i32t,
                            flags: 0,
                            op: Op::Bin(Bin::Add, base_off, delta_v),
                            precise: false,
                        });
                        new_body.push(add_id);
                        V::Inst(add_id)
                    };
                    let mask_v = self.i8((1u8 << len) - 1);
                    let al_v = match orig_align {
                        Some(al) if start > 0 && al > 4 => {
                            let new_al = if start % 2 == 1 { 4 } else { al.min(8) };
                            if new_al == al {
                                align_v
                            } else {
                                self.i32(new_al)
                            }
                        }
                        _ => align_v,
                    };
                    let call_id = if idx == 0 {
                        if let Op::Call(_, ref mut args) = self.insts[i as usize].op {
                            args[2] = off_v;
                            args[4] = mask_v;
                            args[5] = al_v;
                        }
                        new_body.push(i);
                        i
                    } else {
                        let new_id = self.insts.len() as u32;
                        self.insts.push(super::Inst {
                            ty: orig_ty,
                            flags: orig_flags,
                            op: Op::Call(f, vec![op_k, handle, off_v, elem_off, mask_v, al_v]),
                            precise: orig_precise,
                        });
                        if is_pure {
                            self.pure_reads.insert(new_id);
                        }
                        new_body.push(new_id);
                        new_id
                    };
                    if start > 0 || idx > 0 {
                        any_remap = true;
                        for k in 0..len {
                            extract_remap.insert((i, start + k), (V::Inst(call_id), k));
                        }
                    }
                }
            }

            self.blocks[b].body = new_body;
        }

        if any_remap {
            for (b, blk) in self.blocks.iter().enumerate() {
                if !reached[b] {
                    continue;
                }
                for &id in &blk.body {
                    if let Op::Extract(V::Inst(src), k) = self.insts[id as usize].op
                        && let Some(&(new_src, new_k)) = extract_remap.get(&(src, k))
                    {
                        self.insts[id as usize].op = Op::Extract(new_src, new_k);
                    }
                }
            }
        }
    }

    fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
        loop {
            if b == a {
                return true;
            }
            let p = idom[b];
            if p == b || p == usize::MAX {
                return false;
            }
            b = p;
        }
    }

    /// True if `v` is provably clamped to a bounded descriptor-heap slot
    /// (constant, `dx.op.binary.i32` UMin against a constant limit, or a raw-twin
    /// `or`/`add` of such a clamped index with a constant offset). Speculatively
    /// hoisting a uniform `createHandleFromHeap` on such an index into a loop
    /// preheader is always in-bounds and fault-free.
    fn is_clamped_heap_index(&self, v: V) -> bool {
        if self.int_k(v).is_some() {
            return true;
        }
        let V::Inst(id) = v else {
            return false;
        };
        match &self.insts[id as usize].op {
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                (name == "dx.op.binary.i32"
                    && args.first().is_some_and(|&op| self.int_k(op) == Some((32, 40)))
                    && args.get(2).is_some_and(|&lim| self.int_k(lim).is_some()))
                    || (name == "dx.op.waveReadLaneFirst.i32"
                        && args.get(1).is_some_and(|&src| self.is_clamped_heap_index(src)))
            }
            Op::Bin(Bin::Or | Bin::Add, a, b) => {
                (self.int_k(*b).is_some() && self.is_clamped_heap_index(*a))
                    || (self.int_k(*a).is_some() && self.is_clamped_heap_index(*b))
            }
            _ => false,
        }
    }

    /// True if `idx` can execute in the loop preheader without altering faults or
    /// wave/quad semantics (`in_header`: block unconditionally executes whenever
    /// the loop header runs).
    fn is_hoistable_pure(
        &self,
        effects: &[Effect],
        global_uni: &[bool],
        idx: u32,
        in_header: bool,
    ) -> bool {
        if self.class(effects, idx) != Effect::Pure {
            return false;
        }
        let is_u = |v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(u) => global_uni[u as usize],
        };
        match &self.insts[idx as usize].op {
            Op::Bin(op, ..) => in_header || !matches!(op, Bin::SDiv | Bin::UDiv | Bin::URem),
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                let short = name.strip_prefix("dx.op.").unwrap_or(name);
                if short.starts_with("deriv") || name == "dx.op.getDimensions" {
                    return false;
                }
                if name == "dx.op.createHandleFromHeap" {
                    let non_uniform = args
                        .get(3)
                        .is_some_and(|&v| self.int_k(v) == Some((1, 1)));
                    if non_uniform {
                        return false;
                    }
                    // A uniform heap handle may only hoist out of a loop when its index is
                    // provably globally wave-uniform; otherwise hoisting out of a waterfall
                    // or divergent branch runs it with divergent lanes active.
                    let idx_uniform = args.get(1).is_some_and(|&v| is_u(v));
                    return idx_uniform
                        && (in_header
                            || args.get(1).is_some_and(|&v| self.is_clamped_heap_index(v)));
                }
                if name == "dx.op.createHandleFromBinding" {
                    let non_uniform = args
                        .get(3)
                        .is_some_and(|&v| self.int_k(v) == Some((1, 1)));
                    if non_uniform || !args.get(2).is_none_or(|&v| is_u(v)) {
                        return false;
                    }
                }
                if self.pure_reads.contains(&idx) || self.is_host_table_read(idx) {
                    return in_header;
                }
                true
            }
            _ => true,
        }
    }

    fn operands_outside_loop(&self, def_block: &[usize], in_loop: &[bool], op: &Op) -> bool {
        let mut ok = true;
        for_each_operand(op, |v| {
            if let V::Inst(d) = v {
                let db = def_block[d as usize];
                if db == usize::MAX || in_loop[db] {
                    ok = false;
                }
            }
        });
        ok
    }

    /// True if `idx` is a read-only `dx.op.rawBufferLoad.*` on a
    /// `ByteAddressBuffer` SRV (`ResourceProperties` kind 11). Hardware bounds
    /// checks guarantee out-of-bounds returns 0 with no faults; when `in_header`
    /// is true (unconditionally executed on entry), any loop-invariant offset is
    /// safe; outside the header we require a constant offset.
    fn is_hoistable_raw_srv_load(&self, idx: u32, in_header: bool) -> bool {
        let Some((_, args, _)) = self.raw_srv_load(idx) else {
            return false;
        };
        in_header || args.get(2).is_some_and(|&off| self.int_k(off).is_some())
    }

    /// True if `idx` is a read-only `dx.op.textureLoad.*` on a `Texture*` SRV
    /// (`ResourceProperties` kind `1..=9`). When `in_header` is true, any
    /// loop-invariant coordinates are safe; outside the header we require
    /// constant/undef coordinates.
    fn is_hoistable_tex_srv_load(&self, idx: u32, in_header: bool) -> bool {
        let Op::Call(f, args) = &self.insts[idx as usize].op else {
            return false;
        };
        if !self.funcs[*f as usize].name.starts_with("dx.op.textureLoad.") {
            return false;
        }
        let Some(&V::Inst(handle)) = args.get(1) else {
            return false;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return false;
        };
        if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
            return false;
        }
        let Some(&V::Const(props)) = a.get(2) else {
            return false;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return false;
        };
        let Some((_, kind)) = words.first().and_then(|&w| self.int_k(V::Const(w))) else {
            return false;
        };
        // Read-only Texture1D..TextureCubeArray (`1..=9`), no UAV (`0x1000`) or ROV (`0x2000`) bits.
        if !(1..=9).contains(&kind) {
            return false;
        }
        in_header
            || args.get(2..).is_some_and(|rest| {
                rest.iter().all(|&v| {
                    self.int_k(v).is_some()
                        || matches!(v, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
                })
            })
    }

    /// [`REUSE`]: hoists pure loop-invariant instructions (handles, annotations,
    /// cbuffer/immutable-table loads, invariant address arithmetic) out of
    /// natural loops into their single unconditional preheader. When
    /// `hoist_raw_srv` (`DOM_LOADS`) is set, also hoists constant-offset
    /// read-only `rawBufferLoad`s and constant-coordinate read-only
    /// `textureLoad`s out of loops with no aliasing global writes or UAV fences.
    fn hoist_loop_invariant(&mut self, hoist_raw_srv: bool) -> bool {
        let n = self.blocks.len();
        if n == 0 {
            return false;
        }
        let tree = self.dominator_tree();
        let effects = self.effects();
        let global_uni = self.wave_uniform_set();
        let mut headers: HashMap<usize, Vec<usize>> = HashMap::new();
        for &h in &tree.order {
            for &p in &tree.preds[h] {
                if Self::dominates(&tree.idom, h, p) {
                    headers.entry(h).or_default().push(p);
                }
            }
        }
        if headers.is_empty() {
            return false;
        }
        let mut def_block = vec![usize::MAX; self.insts.len()];
        let mut unique_heap_handles: HashSet<(V, V, V)> = HashSet::new();
        let mut handles_in_blk = vec![0usize; n];
        for &b in &tree.order {
            let blk = &self.blocks[b];
            for &p in &blk.phis {
                def_block[p as usize] = b;
            }
            for &id in &blk.body {
                def_block[id as usize] = b;
                if let Op::Call(f, args) = &self.insts[id as usize].op
                    && self.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                    && args.len() >= 4
                {
                    unique_heap_handles.insert((args[1], args[2], args[3]));
                    handles_in_blk[b] += 1;
                }
            }
        }
        let total_heap_handles = unique_heap_handles.len();
        let cap_handles = self.cap_heap_handle_hoist && total_heap_handles > 10;
        let mut any_changed = false;
        loop {
            let mut round_changed = false;
            for &h in tree.order.iter().rev() {
                let Some(tails) = headers.get(&h) else {
                    continue;
                };
                let preheader = tree.idom[h];
                if preheader == h
                    || preheader >= n
                    || !matches!(self.blocks[preheader].term, Some(Term::Br(t)) if t == h)
                {
                    continue;
                }
                let mut in_loop = vec![false; n];
                in_loop[h] = true;
                let mut work = Vec::new();
                for &t in tails {
                    if !in_loop[t] {
                        in_loop[t] = true;
                        work.push(t);
                    }
                }
                while let Some(b) = work.pop() {
                    for &p in &tree.preds[b] {
                        if p < n && !in_loop[p] {
                            in_loop[p] = true;
                            work.push(p);
                        }
                    }
                }
                if !tree.preds[h].iter().all(|&p| in_loop[p] || p == preheader) {
                    continue;
                }
                let loop_blocks: Vec<usize> = tree
                    .order
                    .iter()
                    .copied()
                    .filter(|&b| in_loop[b])
                    .collect();
                let high_pressure_loop = total_heap_handles > 40
                    || (total_heap_handles > 20 && loop_blocks.len() > 16);
                let loop_no_buf_write = hoist_raw_srv
                    && !high_pressure_loop
                    && loop_blocks.iter().all(|&b| {
                        self.blocks[b]
                            .body
                            .iter()
                            .all(|&id| !self.is_global_buffer_write(&effects, id))
                    });
                let loop_no_tex_write = !high_pressure_loop
                    && loop_blocks.iter().all(|&b| {
                        self.blocks[b]
                            .body
                            .iter()
                            .all(|&id| !self.is_global_texture_write(&effects, id))
                    });
                let mut hoisted = Vec::new();
                let mut hoisted_raw_srv = 0usize;
                let mut hoisted_tex_srv = 0usize;
                let mut hoisted_hp_cbv = 0usize;
                let mut hoisted_hp_heap = 0usize;
                let mut hoisted_hp_scalar = 0usize;
                for &b in &loop_blocks {
                    let in_header = b == h;
                    let body = std::mem::take(&mut self.blocks[b].body);
                    let mut keep = Vec::with_capacity(body.len());
                    for id in body {
                        if high_pressure_loop {
                            let is_cbv = in_header
                                && hoisted_hp_cbv < 2
                                && matches!(
                                    &self.insts[id as usize].op,
                                    Op::Call(f, _)
                                        if self.funcs[*f as usize]
                                            .name
                                            .starts_with("dx.op.cbufferLoadLegacy.")
                                );
                            let is_hp_heap = in_header
                                && hoisted_hp_heap < 1
                                && handles_in_blk[preheader] < 6
                                && matches!(
                                    &self.insts[id as usize].op,
                                    Op::Call(f, _)
                                        if self.funcs[*f as usize].name
                                            == "dx.op.createHandleFromHeap"
                                );
                            let is_hp_scalar = in_header
                                && hoisted_hp_scalar < 4
                                && match &self.insts[id as usize].op {
                                    Op::Bin(Bin::SDiv | Bin::UDiv, _, _) => matches!(
                                        self.types[self.insts[id as usize].ty.0 as usize],
                                        TypeDef::Float | TypeDef::Half
                                    ),
                                    Op::Bin(Bin::Sub, z, _) => {
                                        matches!(
                                            self.types[self.insts[id as usize].ty.0 as usize],
                                            TypeDef::Float | TypeDef::Half
                                        ) && self.float_k(*z) == Some(0.0)
                                    }
                                    Op::Bin(Bin::Mul | Bin::Add, _, _) => {
                                        self.int_bits(self.insts[id as usize].ty).is_some()
                                    }
                                    Op::Cast(Cast::UiToFp | Cast::SiToFp, _) => true,
                                    Op::Call(_, args) => {
                                        args.len() == 3
                                            && matches!(
                                                args.first().and_then(|v| self.int_k(*v)),
                                                Some((_, 35 | 36))
                                            )
                                    }
                                    _ => false,
                                };
                            let is_essential = in_header
                                && (self.is_host_table_read(id)
                                    || is_cbv
                                    || is_hp_heap
                                    || is_hp_scalar
                                    || matches!(
                                        &self.insts[id as usize].op,
                                        Op::Call(f, _)
                                            if matches!(
                                                self.funcs[*f as usize].name.as_str(),
                                                "dx.op.createHandleFromBinding" | "dx.op.annotateHandle"
                                            )
                                    ))
                                && self.is_hoistable_pure(&effects, &global_uni, id, in_header);
                            if is_essential
                                && self.operands_outside_loop(
                                    &def_block,
                                    &in_loop,
                                    &self.insts[id as usize].op,
                                )
                            {
                                if is_cbv {
                                    hoisted_hp_cbv += 1;
                                }
                                if is_hp_heap {
                                    hoisted_hp_heap += 1;
                                    handles_in_blk[b] = handles_in_blk[b].saturating_sub(1);
                                    handles_in_blk[preheader] += 1;
                                }
                                if is_hp_scalar {
                                    hoisted_hp_scalar += 1;
                                }
                                def_block[id as usize] = preheader;
                                hoisted.push(id);
                                round_changed = true;
                                any_changed = true;
                            } else {
                                keep.push(id);
                            }
                            continue;
                        }
                        let is_heap_handle = matches!(
                            &self.insts[id as usize].op,
                            Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                        );
                        if is_heap_handle
                            && cap_handles
                            && (!in_header || handles_in_blk[preheader] >= 6)
                        {
                            keep.push(id);
                            continue;
                        }
                        let is_raw_srv = loop_no_buf_write
                            && hoisted_raw_srv < 4
                            && self.is_hoistable_raw_srv_load(id, in_header);
                        let is_tex_srv = loop_no_tex_write
                            && hoisted_tex_srv < 4
                            && self.is_hoistable_tex_srv_load(id, in_header);
                        let hoistable = self.is_hoistable_pure(&effects, &global_uni, id, in_header)
                            || is_raw_srv
                            || is_tex_srv;
                        if hoistable
                            && self.operands_outside_loop(
                                &def_block,
                                &in_loop,
                                &self.insts[id as usize].op,
                            )
                        {
                            if is_heap_handle {
                                handles_in_blk[b] = handles_in_blk[b].saturating_sub(1);
                                handles_in_blk[preheader] += 1;
                            }
                            if is_raw_srv {
                                hoisted_raw_srv += 1;
                            }
                            if is_tex_srv {
                                hoisted_tex_srv += 1;
                            }
                            def_block[id as usize] = preheader;
                            hoisted.push(id);
                            round_changed = true;
                            any_changed = true;
                        } else {
                            keep.push(id);
                        }
                    }
                    self.blocks[b].body = keep;
                }
                // Wrapping-exact integer `mul(mul(inv1, x), inv2) -> mul(x, mul(inv1, inv2))`
                // reassociation: hoists the invariant product into `preheader`.
                let reassoc_cap = if high_pressure_loop { 4 } else { 8 };
                let mut reassoc_pairs: HashMap<(Ty, V, V), u32> = HashMap::new();
                for &b in &loop_blocks {
                    let body_len = self.blocks[b].body.len();
                    for bi in 0..body_len {
                        let id = self.blocks[b].body[bi];
                        let ty = self.insts[id as usize].ty;
                        if self.int_bits(ty).is_none() {
                            continue;
                        }
                        let Op::Bin(Bin::Mul, a, b_op) = self.insts[id as usize].op else {
                            continue;
                        };
                        let is_inv = |v: V| match v {
                            V::Inst(d) => {
                                let db = def_block[d as usize];
                                db != usize::MAX && !in_loop[db]
                            }
                            _ => true,
                        };
                        let (inv2, inner_v) = if is_inv(a) && !is_inv(b_op) {
                            (a, b_op)
                        } else if is_inv(b_op) && !is_inv(a) {
                            (b_op, a)
                        } else {
                            continue;
                        };
                        let V::Inst(inner_id) = inner_v else {
                            continue;
                        };
                        if self.insts[inner_id as usize].ty != ty {
                            continue;
                        }
                        let Op::Bin(Bin::Mul, u, w) = self.insts[inner_id as usize].op else {
                            continue;
                        };
                        let (inv1, var_x) = if is_inv(u) && !is_inv(w) {
                            (u, w)
                        } else if is_inv(w) && !is_inv(u) {
                            (w, u)
                        } else {
                            continue;
                        };
                        let key = if inv1 <= inv2 {
                            (ty, inv1, inv2)
                        } else {
                            (ty, inv2, inv1)
                        };
                        let prod_id = if let Some(&existing) = reassoc_pairs.get(&key) {
                            existing
                        } else {
                            if reassoc_pairs.len() >= reassoc_cap {
                                continue;
                            }
                            let nid = self.insts.len() as u32;
                            self.insts.push(Inst {
                                ty,
                                op: Op::Bin(Bin::Mul, key.1, key.2),
                                flags: 0,
                                precise: false,
                            });
                            def_block.push(preheader);
                            if let Some((nf, mn, mi)) = &mut self.nonfinite_cache {
                                nf.push(false);
                                mn.push(false);
                                mi.push(true);
                            }
                            hoisted.push(nid);
                            reassoc_pairs.insert(key, nid);
                            nid
                        };
                        self.insts[id as usize].op = Op::Bin(Bin::Mul, var_x, V::Inst(prod_id));
                        self.insts[id as usize].flags = 0;
                        round_changed = true;
                        any_changed = true;
                    }
                }
                if !hoisted.is_empty() {
                    self.blocks[preheader].body.extend(hoisted);
                }
            }
            if !round_changed {
                break;
            }
        }
        any_changed
    }


    /// Whether `v` is a DXIL `FMax(k, x)` with finite `k > 0.0` or `FMin(k, x)`
    /// with finite `k < 0.0`. Because DXIL `FMax`/`FMin` suppress `NaN` (returning
    /// the non-NaN operand `k`), the result is guaranteed never `NaN` and strictly
    /// bounded away from `0.0` (possibly `+-inf`, for which `finite / +-inf = 0.0`
    /// is still finite).
    fn nonzero_fminmax_clamp(&self, v: V) -> bool {
        let V::Inst(i) = self.strip(v) else {
            return false;
        };
        let Op::Call(_, args) = &self.insts[i as usize].op else {
            return false;
        };
        let [op, a, b] = args.as_slice() else {
            return false;
        };
        match self.int_k(*op) {
            Some((_, 35)) => {
                self.float_k(*a).is_some_and(|k| k.is_finite() && k > 0.0)
                    || self.float_k(*b).is_some_and(|k| k.is_finite() && k > 0.0)
            }
            Some((_, 36)) => {
                self.float_k(*a).is_some_and(|k| k.is_finite() && k < 0.0)
                    || self.float_k(*b).is_some_and(|k| k.is_finite() && k < 0.0)
            }
            _ => false,
        }
    }

    /// Whether `v` is `x + select(x >= 0, k_pos, k_neg)` (or `FMad(p, q, sel)`
    /// with `x = p * q`) where `x` is finite and `k_pos > 0.0`, `k_neg < 0.0`
    /// (e.g. Frisvad/Duff ONB `n.z + (n.z >= 0 ? 1 : -1)`), guaranteeing `v` is
    /// strictly non-zero for every finite `x`.
    fn nonzero_same_sign_offset(&self, v: V, nf: &[bool]) -> bool {
        let V::Inst(vi) = self.strip(v) else { return false };
        let matches_mul = |var: V, p: V, q: V| -> bool {
            let V::Inst(vi) = self.strip(var) else { return false };
            let m = match self.insts[vi as usize].op {
                Op::Select(_, zero, mul)
                    if self.legacy.contains(&vi) && self.float_k(zero) == Some(0.0) =>
                {
                    mul
                }
                _ => V::Inst(vi),
            };
            let V::Inst(mi) = self.strip(m) else { return false };
            matches!(
                self.insts[mi as usize].op,
                Op::Bin(Bin::Mul, a, b)
                    if (self.strip(a) == self.strip(p) && self.strip(b) == self.strip(q))
                        || (self.strip(a) == self.strip(q) && self.strip(b) == self.strip(p))
            )
        };
        let check_sel = |sel: V, match_var: &dyn Fn(V) -> bool| -> bool {
            let V::Inst(si) = self.strip(sel) else { return false };
            let Op::Select(cond, tv, fv) = self.insts[si as usize].op else {
                return false;
            };
            let (Some(kt), Some(kf)) = (self.float_k(tv), self.float_k(fv)) else {
                return false;
            };
            if !kt.is_finite() || !kf.is_finite() || kt == 0.0 || kf == 0.0 {
                return false;
            }
            let V::Inst(ci) = cond else { return false };
            let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op else {
                return false;
            };
            if p > pred::TRUE || (p & 8) != 0 {
                return false;
            }
            // Normalize `var cmp 0.0`.
            let (var, p_norm) = if self.float_k(rhs) == Some(0.0) {
                (lhs, p)
            } else if self.float_k(lhs) == Some(0.0) {
                let sw = (p & 9) | ((p & 2) << 1) | ((p & 4) >> 1);
                (rhs, sw)
            } else {
                return false;
            };
            if !match_var(var) {
                return false;
            }
            let gt = (p_norm & 2) != 0;
            let lt = (p_norm & 4) != 0;
            if gt && !lt {
                // `var > 0` or `var >= 0` selects `kt`, `var < 0` selects `kf`.
                kt > 0.0 && kf < 0.0
            } else if lt && !gt {
                // `var < 0` or `var <= 0` selects `kt`, `var > 0` selects `kf`.
                kt < 0.0 && kf > 0.0
            } else {
                false
            }
        };
        match &self.insts[vi as usize].op {
            Op::Bin(Bin::Add, a, b)
                if matches!(self.types[self.insts[vi as usize].ty.0 as usize], TypeDef::Float) =>
            {
                (self.finite_data(*a, nf) && check_sel(*b, &|u| self.strip(u) == self.strip(*a)))
                    || (self.finite_data(*b, nf)
                        && check_sel(*a, &|u| self.strip(u) == self.strip(*b)))
            }
            Op::Call(_, args)
                if args.len() == 4
                    && self.int_k(args[0]).is_some_and(|k| k.1 == 46)
                    && self.finite_data(args[1], nf)
                    && self.finite_data(args[2], nf) =>
            {
                let (p, q, c) = (args[1], args[2], args[3]);
                check_sel(c, &|u| matches_mul(u, p, q))
            }
            _ => false,
        }
    }

    /// Recognizes the octahedral normal decode squared length
    /// `z^2 + x'^2 + y'^2`, where `z = 1 - |x| - |y|`, `t = saturate(-z)` (or
    /// `max(-z, 0)`), and `x' = x + (x >= 0 ? -t : t)`, `y' = y + (y >= 0 ? -t : t)`.
    /// For every finite `(x, y)` in `f32`, `z^2 + x'^2 + y'^2 >= 1/3 > 0.0625`.
    fn oct_decode_len_sq(&self, s: V, nf: &[bool]) -> bool {
        let mut sq = Vec::new();
        if !self.sum_of_squares(s, nf, &mut sq, 8) || sq.len() < 3 {
            return false;
        }
        let unwrap_abs = |v: V| -> Option<V> {
            let V::Inst(i) = self.strip(v) else { return None };
            match &self.insts[i as usize].op {
                Op::Call(_, args)
                    if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 6) =>
                {
                    Some(self.strip(args[1]))
                }
                Op::Bin(Bin::And, a, b) => match (self.int_k(*a), self.int_k(*b)) {
                    (_, Some((32, 0x7FFF_FFFF))) => Some(self.strip(*a)),
                    (Some((32, 0x7FFF_FFFF)), _) => Some(self.strip(*b)),
                    _ => None,
                },
                _ => None,
            }
        };
        let unwrap_neg = |v: V| -> Option<V> {
            let V::Inst(i) = self.strip(v) else { return None };
            match &self.insts[i as usize].op {
                Op::Bin(Bin::Sub, z, x) if self.float_k(*z) == Some(0.0) => Some(self.strip(*x)),
                Op::Bin(Bin::Xor, a, b) => match (self.int_k(*a), self.int_k(*b)) {
                    (_, Some((32, 0x8000_0000))) => Some(self.strip(*a)),
                    (Some((32, 0x8000_0000)), _) => Some(self.strip(*b)),
                    _ => None,
                },
                _ => None,
            }
        };
        let match_oct_z = |z: V| -> Option<(V, V)> {
            let V::Inst(zi) = self.strip(z) else { return None };
            let Op::Bin(Bin::Sub, lhs, rhs) = self.insts[zi as usize].op else {
                return None;
            };
            let y = unwrap_abs(rhs)?;
            let V::Inst(li) = self.strip(lhs) else { return None };
            let Op::Bin(Bin::Sub, one, abs_x) = self.insts[li as usize].op else {
                return None;
            };
            if self.float_k(one) != Some(1.0) {
                return None;
            }
            let x = unwrap_abs(abs_x)?;
            (self.finite_data(x, nf) && self.finite_data(y, nf)).then_some((x, y))
        };
        let is_fold_t = |t: V, z: V| -> bool {
            let mut cur = self.strip(t);
            if let V::Inst(ti) = cur
                && let Op::Call(_, args) = &self.insts[ti as usize].op
                && args.len() == 2
                && self.int_k(args[0]).is_some_and(|k| k.1 == 7)
            {
                cur = self.strip(args[1]);
                // Allow `Saturate(FMax(-z, -z))` or `Saturate(FMax(-z, 0.0))`.
                if let V::Inst(mi) = cur
                    && let Op::Call(_, margs) = &self.insts[mi as usize].op
                    && margs.len() == 3
                    && self.int_k(margs[0]).is_some_and(|k| k.1 == 35)
                {
                    if self.strip(margs[1]) == self.strip(margs[2]) {
                        cur = self.strip(margs[1]);
                    } else if self.float_k(margs[1]) == Some(0.0) {
                        cur = self.strip(margs[2]);
                    } else if self.float_k(margs[2]) == Some(0.0) {
                        cur = self.strip(margs[1]);
                    }
                }
                return unwrap_neg(cur) == Some(self.strip(z));
            }
            if let V::Inst(mi) = cur
                && let Op::Call(_, margs) = &self.insts[mi as usize].op
                && margs.len() == 3
                && self.int_k(margs[0]).is_some_and(|k| k.1 == 35)
            {
                let other = if self.float_k(margs[1]) == Some(0.0) {
                    Some(margs[2])
                } else if self.float_k(margs[2]) == Some(0.0) {
                    Some(margs[1])
                } else {
                    None
                };
                return other.and_then(unwrap_neg) == Some(self.strip(z));
            }
            false
        };
        let match_folded_coord = |coord: V, orig: V, z: V| -> bool {
            let V::Inst(ci) = self.strip(coord) else { return false };
            let Op::Bin(Bin::Add, a, b) = self.insts[ci as usize].op else {
                return false;
            };
            let off = if self.strip(a) == orig {
                b
            } else if self.strip(b) == orig {
                a
            } else {
                return false;
            };
            let V::Inst(si) = self.strip(off) else { return false };
            let Op::Select(cond, tv, fv) = self.insts[si as usize].op else {
                return false;
            };
            // Either `select(orig >= 0, -t, t)` or `select(orig < 0, t, -t)`.
            let neg_on_true = if unwrap_neg(tv) == Some(self.strip(fv)) && is_fold_t(fv, z) {
                true
            } else if unwrap_neg(fv) == Some(self.strip(tv)) && is_fold_t(tv, z) {
                false
            } else {
                return false;
            };
            let V::Inst(ki) = cond else { return false };
            let Op::Cmp(p, lhs, rhs) = self.insts[ki as usize].op else {
                return false;
            };
            if p > pred::TRUE || (p & 8) != 0 {
                return false;
            }
            let (var, p_norm) = if self.float_k(rhs) == Some(0.0) {
                (lhs, p)
            } else if self.float_k(lhs) == Some(0.0) {
                let sw = (p & 9) | ((p & 2) << 1) | ((p & 4) >> 1);
                (rhs, sw)
            } else {
                return false;
            };
            if self.strip(var) != orig {
                return false;
            }
            let gt = (p_norm & 2) != 0;
            let lt = (p_norm & 4) != 0;
            if neg_on_true { gt && !lt } else { lt && !gt }
        };
        for (zi, &z) in sq.iter().enumerate() {
            if let Some((x, y)) = match_oct_z(z) {
                let mut found_x = None;
                let mut found_y = None;
                for (idx, &term) in sq.iter().enumerate() {
                    if idx == zi {
                        continue;
                    }
                    if found_x.is_none() && match_folded_coord(term, x, z) {
                        found_x = Some(idx);
                    } else if found_y.is_none() && match_folded_coord(term, y, z) {
                        found_y = Some(idx);
                    }
                }
                if found_x.is_some() && found_y.is_some() {
                    return true;
                }
            }
        }
        false
    }

    /// [`FOLD`]: lowers remaining `i1` selects and De Morgan pairs to SALU
    /// boolean ops (`and`/`or`/`xor`), flips negated conditional branches, and
    /// collapses single-use nested selects (`select(c1, select(c2, t, f), f)`
    /// -> `select(c1 & c2, t, f)` and its duals) so AMD's backend keeps lane
    /// predicates in SGPRs instead of emitting `v_cndmask_b32` chains.
    fn simplify_bool_and_nested_selects(&mut self) -> bool {
        let reached = self.reached();
        let mut uses = vec![0u32; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                uses[u as usize] += 1;
            }
        }

        let i1_ty = self.int(1);
        let b_true = self.bool(true);
        let mut changed = false;

        let push_i1 = |insts: &mut Vec<Inst>, new_body: &mut Vec<u32>, op: Op| -> V {
            let id = insts.len() as u32;
            insts.push(Inst { ty: i1_ty, op, flags: 0, precise: false });
            new_body.push(id);
            V::Inst(id)
        };
        let get_not = |insts: &mut Vec<Inst>, new_body: &mut Vec<u32>, v: V| -> V {
            if let V::Inst(vi) = v
                && let Op::Bin(Bin::Xor, a, b) = insts[vi as usize].op
            {
                if b == b_true {
                    return a;
                }
                if a == b_true {
                    return b;
                }
            }
            push_i1(insts, new_body, Op::Bin(Bin::Xor, v, b_true))
        };

        for b in 0..self.blocks.len() {
            if !reached[b] {
                continue;
            }
            // Flip `CondBr(xor(x, true), tb, fb)` -> `CondBr(x, fb, tb)`.
            if let Some(Term::CondBr(c, tb, fb)) = self.blocks[b].term
                && let Some(nc) = self.bool_not(c)
            {
                self.blocks[b].term = Some(Term::CondBr(nc, fb, tb));
                changed = true;
            }

            let old_body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(old_body.len());

            for id in old_body {
                let ty = self.insts[id as usize].ty;
                let is_i1 = self.int_bits(ty) == Some(1);
                let op = self.insts[id as usize].op.clone();

                // De Morgan for double-negated `i1` `and`/`or`:
                // `(!a) & (!b)` -> `!(a | b)` and `(!a) | (!b)` -> `!(a & b)`
                // when at least one negation is single-use.
                if is_i1
                    && let Op::Bin(bin @ (Bin::And | Bin::Or), a, b_op) = op
                    && let (Some(na), Some(nb)) = (self.bool_not(a), self.bool_not(b_op))
                {
                    let ua = match a {
                        V::Inst(u) => uses.get(u as usize).copied().unwrap_or(0),
                        _ => 2,
                    };
                    let ub = match b_op {
                        V::Inst(u) => uses.get(u as usize).copied().unwrap_or(0),
                        _ => 2,
                    };
                    if ua == 1 || ub == 1 {
                        let dual = if bin == Bin::And { Bin::Or } else { Bin::And };
                        let combined = push_i1(&mut self.insts, &mut new_body, Op::Bin(dual, na, nb));
                        self.insts[id as usize].op = Op::Bin(Bin::Xor, combined, b_true);
                        new_body.push(id);
                        changed = true;
                        continue;
                    }
                }

                if let Op::Select(c, t, f) = op
                    && !self.legacy.contains(&id)
                {
                    // Boolean (`i1`) select lowering.
                    if is_i1 {
                        let kt = self.int_k(t).map(|k| k.1);
                        let kf = self.int_k(f).map(|k| k.1);
                        // `select c, false, f` -> `!(c | y)` if `f == !y`, else `(!c) & f`.
                        if kt == Some(0) {
                            if let Some(ny) = self.bool_not(f) {
                                let o = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Or, c, ny));
                                self.insts[id as usize].op = Op::Bin(Bin::Xor, o, b_true);
                            } else {
                                let nc = get_not(&mut self.insts, &mut new_body, c);
                                self.insts[id as usize].op = Op::Bin(Bin::And, nc, f);
                            }
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                        // `select c, t, true` -> `!(c & y)` if `t == !y`, else `(!c) | t`.
                        if kf == Some(1) {
                            if let Some(ny) = self.bool_not(t) {
                                let a = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::And, c, ny));
                                self.insts[id as usize].op = Op::Bin(Bin::Xor, a, b_true);
                            } else {
                                let nc = get_not(&mut self.insts, &mut new_body, c);
                                self.insts[id as usize].op = Op::Bin(Bin::Or, nc, t);
                            }
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                        // `select c, t, !t` -> `!(c ^ t)`.
                        if self.bool_not(f) == Some(t) {
                            let x = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Xor, c, t));
                            self.insts[id as usize].op = Op::Bin(Bin::Xor, x, b_true);
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                        // Absorption: `select c, t, (t & y)` -> `t & (c | y)` and
                        // `select c, t, (t | y)` -> `t | ((!c) & y)`.
                        if let V::Inst(fi) = f
                            && let Op::Bin(fop @ (Bin::And | Bin::Or), p, q) = self.insts[fi as usize].op
                            && (p == t || q == t)
                        {
                            let y = if p == t { q } else { p };
                            if fop == Bin::And {
                                let o = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Or, c, y));
                                self.insts[id as usize].op = Op::Bin(Bin::And, t, o);
                            } else if let Some(ny) = self.bool_not(y) {
                                let o = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Or, c, ny));
                                let no = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Xor, o, b_true));
                                self.insts[id as usize].op = Op::Bin(Bin::Or, t, no);
                            } else {
                                let nc = get_not(&mut self.insts, &mut new_body, c);
                                let a = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::And, nc, y));
                                self.insts[id as usize].op = Op::Bin(Bin::Or, t, a);
                            }
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                        // Absorption: `select c, (f & x), f` -> `f & ((!c) | x)` and
                        // `select c, (f | x), f` -> `f | (c & x)`.
                        if let V::Inst(ti) = t
                            && let Op::Bin(top @ (Bin::And | Bin::Or), p, q) = self.insts[ti as usize].op
                            && (p == f || q == f)
                        {
                            let x = if p == f { q } else { p };
                            if top == Bin::Or {
                                let a = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::And, c, x));
                                self.insts[id as usize].op = Op::Bin(Bin::Or, f, a);
                            } else if let Some(nx) = self.bool_not(x) {
                                let a = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::And, c, nx));
                                let na = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Xor, a, b_true));
                                self.insts[id as usize].op = Op::Bin(Bin::And, f, na);
                            } else {
                                let nc = get_not(&mut self.insts, &mut new_body, c);
                                let o = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Or, nc, x));
                                self.insts[id as usize].op = Op::Bin(Bin::And, f, o);
                            }
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                    }

                    // Single-use nested select collapse (any type):
                    // `select(c1, select(c2, t2, f), f)` -> `select(c1 & c2, t2, f)`
                    // `select(c1, select(c2, f, f2), f)` -> `select(c1 & !c2, f2, f)`
                    if let V::Inst(ti) = t
                        && uses.get(ti as usize).copied().unwrap_or(0) == 1
                        && !self.legacy.contains(&ti)
                        && let Op::Select(c2, t2, f2) = self.insts[ti as usize].op
                    {
                        if f2 == f {
                            let nc = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::And, c, c2));
                            self.insts[id as usize].op = Op::Select(nc, t2, f);
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                        if t2 == f {
                            let nc2 = get_not(&mut self.insts, &mut new_body, c2);
                            let nc = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::And, c, nc2));
                            self.insts[id as usize].op = Op::Select(nc, f2, f);
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                    }
                    // `select(c1, t, select(c2, t, f2))` -> `select(c1 | c2, t, f2)`
                    // `select(c1, t, select(c2, t2, t))` -> `select(c1 | !c2, t, t2)`
                    if let V::Inst(fi) = f
                        && uses.get(fi as usize).copied().unwrap_or(0) == 1
                        && !self.legacy.contains(&fi)
                        && let Op::Select(c2, t2, f2) = self.insts[fi as usize].op
                    {
                        if t2 == t {
                            let nc = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Or, c, c2));
                            self.insts[id as usize].op = Op::Select(nc, t, f2);
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                        if f2 == t {
                            let nc2 = get_not(&mut self.insts, &mut new_body, c2);
                            let nc = push_i1(&mut self.insts, &mut new_body, Op::Bin(Bin::Or, c, nc2));
                            self.insts[id as usize].op = Op::Select(nc, t, t2);
                            new_body.push(id);
                            changed = true;
                            continue;
                        }
                    }
                }

                // Single-use `Trunc(Select(c, a, b), i16)` pushdown when at least
                // one arm simplifies past a dead high-16 RMW `(x & 0xFFFF0000) | zext(y_i16)`,
                // `ZExt/SExt(y_i16)`, or nested single-use `Select`.
                if self.int_bits(ty) == Some(16)
                    && let Op::Cast(Cast::Trunc, V::Inst(si)) = op
                    && uses.get(si as usize).copied().unwrap_or(0) == 1
                    && !self.legacy.contains(&si)
                    && let Op::Select(c, a, b_arm) = self.insts[si as usize].op
                {
                    let is_hi16_only = |v: V| -> bool {
                        if let Some((_, kv)) = self.int_k(v) {
                            return (kv & 0xFFFF) == 0;
                        }
                        let V::Inst(vi) = v else { return false };
                        match self.insts[vi as usize].op {
                            Op::Bin(Bin::Shl, _, sh) => self.int_k(sh).is_some_and(|k| k.1 >= 16),
                            Op::Bin(Bin::And, u, w) => {
                                self.int_k(u).is_some_and(|(_, k)| (k & 0xFFFF) == 0)
                                    || self.int_k(w).is_some_and(|(_, k)| (k & 0xFFFF) == 0)
                            }
                            _ => false,
                        }
                    };
                    enum Arm16 {
                        Const(u64),
                        Val(V),
                        None,
                    }
                    let simplify_arm = |v: V| -> Arm16 {
                        if let Some((_, kv)) = self.int_k(v) {
                            return Arm16::Const(kv & 0xFFFF);
                        }
                        let mut cur = v;
                        for _ in 0..4 {
                            let V::Inst(vi) = cur else { break };
                            match self.insts[vi as usize].op {
                                Op::Cast(Cast::ZExt | Cast::SExt, inner)
                                    if self.type_of(inner) == ty =>
                                {
                                    return Arm16::Val(inner);
                                }
                                Op::Bin(Bin::Or, u, w) if is_hi16_only(w) => cur = u,
                                Op::Bin(Bin::Or, u, w) if is_hi16_only(u) => cur = w,
                                _ => break,
                            }
                        }
                        Arm16::None
                    };
                    let sa = simplify_arm(a);
                    let sb = simplify_arm(b_arm);
                    if !matches!(sa, Arm16::None) || !matches!(sb, Arm16::None) {
                        let ta = match sa {
                            Arm16::Const(kv) => self.k(ty, 16, kv),
                            Arm16::Val(v) => v,
                            Arm16::None => {
                                let tid = self.insts.len() as u32;
                                self.insts.push(Inst {
                                    ty,
                                    op: Op::Cast(Cast::Trunc, a),
                                    flags: 0,
                                    precise: false,
                                });
                                new_body.push(tid);
                                V::Inst(tid)
                            }
                        };
                        let tb = match sb {
                            Arm16::Const(kv) => self.k(ty, 16, kv),
                            Arm16::Val(v) => v,
                            Arm16::None => {
                                let tid = self.insts.len() as u32;
                                self.insts.push(Inst {
                                    ty,
                                    op: Op::Cast(Cast::Trunc, b_arm),
                                    flags: 0,
                                    precise: false,
                                });
                                new_body.push(tid);
                                V::Inst(tid)
                            }
                        };
                        self.insts[id as usize].op = Op::Select(c, ta, tb);
                        new_body.push(id);
                        changed = true;
                        continue;
                    }
                }

                new_body.push(id);
            }

            self.blocks[b].body = new_body;
        }
        changed
    }

    fn narrow_guarded_selects(&mut self) -> bool {
        let reached = self.reached();
        let mut uses = vec![0u32; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                uses[u as usize] += 1;
            }
        }
        let is_safe_passthrough = |id: u32, insts: &[Inst], funcs: &[Func]| -> bool {
            match &insts[id as usize].op {
                Op::Bin(b, ..) => !matches!(b, Bin::SDiv | Bin::UDiv | Bin::URem),
                Op::Cast(..) | Op::Cmp(..) | Op::Extract(..) | Op::Select(..) => true,
                // Explicit total-ALU intrinsic whitelist (NEVER `deriv*`, handles, or memory reads).
                Op::Call(f, _) => {
                    let name = funcs[*f as usize].name.as_str();
                    let short = name.strip_prefix("dx.op.").unwrap_or(name);
                    short.starts_with("unary.")
                        || short.starts_with("unaryBits.")
                        || short.starts_with("binary.")
                        || short.starts_with("tertiary.")
                        || short.starts_with("isSpecialFloat.")
                        || short == "legacyF32ToF16"
                        || short == "legacyF16ToF32"
                        || short.starts_with("dot")
                        || short == "fdot2"
                }
                _ => false,
            }
        };
        let mut dead_q = Vec::new();
        let drop_dead_uses = |dead_q: &mut Vec<u32>,
                              uses: &mut [u32],
                              insts: &[Inst],
                              funcs: &[Func]| {
            while let Some(d) = dead_q.pop() {
                let is_pure = match &insts[d as usize].op {
                    Op::Call(f, _) => effect(&funcs[*f as usize]) == Effect::Pure,
                    Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => false,
                    _ => true,
                };
                if !is_pure {
                    continue;
                }
                for_each_operand(&insts[d as usize].op, |v| {
                    if let V::Inst(op) = v
                        && uses[op as usize] > 0
                    {
                        uses[op as usize] -= 1;
                        if uses[op as usize] == 0 {
                            dead_q.push(op);
                        }
                    }
                });
            }
        };

        let mut changed = false;
        let block_count = self.blocks.len();
        for b in (0..block_count).rev() {
            if !reached[b] {
                continue;
            }
            for idx in (0..self.blocks[b].body.len()).rev() {
                let s_id = self.blocks[b].body[idx];
                let Op::Select(cond, t, f) = self.insts[s_id as usize].op else {
                    continue;
                };
                let mut stack = vec![(t, true), (f, false)];
                let mut seen = HashSet::new();
                while let Some((val, want)) = stack.pop() {
                    let V::Inst(u) = val else {
                        continue;
                    };
                    if uses[u as usize] != 1
                        || !seen.insert(u)
                        || !is_safe_passthrough(u, &self.insts, &self.funcs)
                    {
                        continue;
                    }
                    let mut op = self.insts[u as usize].op.clone();
                    let mut local_changed = false;
                    let mut next = Vec::new();
                    map_operands(&mut op, |v| {
                        if let V::Inst(s2) = v
                            && let Op::Select(c2, t2, f2) = self.insts[s2 as usize].op
                            && c2 == cond
                        {
                            let chosen = if want { t2 } else { f2 };
                            if chosen != v {
                                if uses[s2 as usize] > 0 {
                                    uses[s2 as usize] -= 1;
                                    if uses[s2 as usize] == 0 {
                                        dead_q.push(s2);
                                    }
                                }
                                if let V::Inst(cn) = chosen {
                                    uses[cn as usize] += 1;
                                }
                                drop_dead_uses(&mut dead_q, &mut uses, &self.insts, &self.funcs);
                                local_changed = true;
                                next.push(chosen);
                                return chosen;
                            }
                        }
                        next.push(v);
                        v
                    });
                    if local_changed {
                        self.insts[u as usize].op = op;
                        changed = true;
                    }
                    for nv in next {
                        stack.push((nv, want));
                    }
                }
            }
        }
        changed
    }

    /// Matches a two-arm shared-value nested select:
    /// - `select(c, select(a, x, y), select(b, x, y))` -> `swapped = false`, `select(select(c, a, b), x, y)`
    /// - `select(c, select(a, x, y), select(b, y, x))` -> `swapped = true`,  `select(select(c, a, !b), x, y)`
    fn match_two_arm_nested_select(
        insts: &[Inst],
        op: &Op,
    ) -> Option<(u32, u32, bool, V, V, V, V, V)> {
        let Op::Select(c, V::Inst(ti), V::Inst(fi)) = *op else {
            return None;
        };
        if ti == fi {
            return None;
        }
        let Op::Select(a, tx, ty) = insts[ti as usize].op else {
            return None;
        };
        let Op::Select(b, fx, fy) = insts[fi as usize].op else {
            return None;
        };
        if tx == ty {
            return None;
        }
        if tx == fx && ty == fy {
            Some((ti, fi, false, c, a, b, tx, ty))
        } else if tx == fy && ty == fx {
            Some((ti, fi, true, c, a, b, tx, ty))
        } else {
            None
        }
    }

    /// Matches a nested shared-arm select `(inner_id, kind, c1, c2, nt, nf)`:
    /// - `kind 0`: `select(c1, select(c2, a, f), f)` -> `select(c1 & c2, a, f)`
    /// - `kind 1`: `select(c1, select(c2, f, b), f)` -> `select(c1 & !c2, b, f)`
    /// - `kind 2`: `select(c1, t, select(c2, t, b))` -> `select(c1 | c2, t, b)`
    /// - `kind 3`: `select(c1, t, select(c2, a, t))` -> `select(!c1 & c2, a, t)`
    fn match_nested_select(insts: &[Inst], op: &Op) -> Option<(u32, u8, V, V, V, V)> {
        let Op::Select(c1, t, f) = *op else {
            return None;
        };
        if t == f {
            return None;
        }
        if let V::Inst(ti) = t
            && let Op::Select(c2, a, b_val) = insts[ti as usize].op
        {
            if b_val == f {
                return Some((ti, 0, c1, c2, a, f));
            }
            if a == f {
                return Some((ti, 1, c1, c2, b_val, f));
            }
        }
        if let V::Inst(fi) = f
            && let Op::Select(c2, a, b_val) = insts[fi as usize].op
        {
            if a == t {
                return Some((fi, 2, c1, c2, t, b_val));
            }
            if b_val == t {
                return Some((fi, 3, c1, c2, a, t));
            }
        }
        None
    }

    /// Unwraps a `(off, width)` unsigned bit-slice extraction (`width in 1..=31`,
    /// `off + width <= 32`) through disjoint `Or` arms, tighter `And` masks, and
    /// lossless `Shl`/`LShr` shifts using `int_range(..., facts).may_one`.
    /// Returns `Some((base, new_off, new_mask))` when simplified (`new_mask` is
    /// either `0` or `(1 << new_width) - 1`).
    fn unwrap_bit_slice(&self, val: V, off: u32, width: u32, facts: &Facts) -> Option<(V, u32, u32)> {
        if width == 0 || width >= 32 || off + width > 32 {
            return None;
        }
        let mut cur = val;
        let mut cur_off = off;
        let mut cur_mask: u32 = (1u32 << width) - 1;
        let mut changed = false;
        for _ in 0..6 {
            let cur_w = 32 - cur_mask.leading_zeros();
            if cur_w == 0 || cur_off + cur_w > 32 {
                break;
            }
            let src_mask = cur_mask << cur_off;
            let V::Inst(vi) = cur else { break };
            match self.insts[vi as usize].op {
                Op::Bin(Bin::Or, u, v) => {
                    if self
                        .int_range(u, facts)
                        .is_some_and(|(_, ru)| (ru.may_one as u32 & src_mask) == 0)
                    {
                        cur = v;
                        changed = true;
                        continue;
                    }
                    if self
                        .int_range(v, facts)
                        .is_some_and(|(_, rv)| (rv.may_one as u32 & src_mask) == 0)
                    {
                        cur = u;
                        changed = true;
                        continue;
                    }
                    break;
                }
                Op::Bin(Bin::And, u, v) => {
                    let pair = match (self.int_k(u), self.int_k(v)) {
                        (None, Some((32, k))) => Some((u, k as u32)),
                        (Some((32, k)), None) => Some((v, k as u32)),
                        _ => None,
                    };
                    if let Some((other, k)) = pair {
                        let km = (k >> cur_off) & cur_mask;
                        if km == 0 {
                            return Some((other, 0, 0));
                        }
                        if km < u32::MAX && (km + 1).is_power_of_two() {
                            cur = other;
                            cur_mask = km;
                            changed = true;
                            continue;
                        }
                    }
                    break;
                }
                Op::Bin(Bin::Shl, x, sh_v) => {
                    if let Some((32, s)) = self.int_k(sh_v)
                        && s > 0
                        && s <= u64::from(cur_off)
                    {
                        cur = x;
                        cur_off -= s as u32;
                        changed = true;
                        continue;
                    }
                    break;
                }
                Op::Bin(Bin::LShr, x, sh_v) => {
                    if let Some((32, s)) = self.int_k(sh_v)
                        && s > 0
                        && cur_off + (s as u32) + cur_w <= 32
                    {
                        cur = x;
                        cur_off += s as u32;
                        changed = true;
                        continue;
                    }
                    break;
                }
                _ => break,
            }
        }
        changed.then_some((cur, cur_off, cur_mask))
    }

    /// [`FOLD`]: peels a 1–2-step pure bit-extraction chain (`And`/`LShr`/`Ubfe`)
    /// applied to an inner `select(sc, dead, live)` inside an outer `select(c, t, f)`
    /// whenever `c`'s active arm implies `sc`'s value (e.g. mesh `emitIndices`
    /// `select(culled, 0, (select(oob, 0x80000000, packed) >> k) & 511)`).
    fn peel_select_bitops(&mut self) -> bool {
        fn cond_in_or(insts: &[Inst], needle: V, hay: V, depth: u8) -> bool {
            if needle == hay {
                return true;
            }
            if depth == 0 {
                return false;
            }
            if let V::Inst(hi) = hay
                && let Op::Bin(Bin::Or, a, b) = insts[hi as usize].op
            {
                return cond_in_or(insts, needle, a, depth - 1)
                    || cond_in_or(insts, needle, b, depth - 1);
            }
            false
        }
        fn cond_in_and(insts: &[Inst], needle: V, hay: V, depth: u8) -> bool {
            if needle == hay {
                return true;
            }
            if depth == 0 {
                return false;
            }
            if let V::Inst(hi) = hay
                && let Op::Bin(Bin::And, a, b) = insts[hi as usize].op
            {
                return cond_in_and(insts, needle, a, depth - 1)
                    || cond_in_and(insts, needle, b, depth - 1);
            }
            false
        }
        #[derive(Clone, Copy)]
        enum BitStep {
            And(V),
            LShr(V),
            Ubfe(u32, V, V, V),
        }
        let match_arm = |m: &Self, arm: V, outer_c: V, want_true: bool| -> Option<(V, Vec<BitStep>)> {
            let mut steps = Vec::new();
            let mut cur = arm;
            for _ in 0..2 {
                let V::Inst(ci) = cur else { return None };
                match &m.insts[ci as usize].op {
                    Op::Bin(Bin::And, a, b) => {
                        if m.int_k(*b).is_some() {
                            steps.push(BitStep::And(*b));
                            cur = *a;
                        } else if m.int_k(*a).is_some() {
                            steps.push(BitStep::And(*a));
                            cur = *b;
                        } else {
                            return None;
                        }
                    }
                    Op::Bin(Bin::LShr, a, b) if m.int_k(*b).is_some() => {
                        steps.push(BitStep::LShr(*b));
                        cur = *a;
                    }
                    Op::Call(f, args)
                        if m.funcs[*f as usize].name == "dx.op.tertiary.i32"
                            && args.len() == 4
                            && m.int_k(args[0]) == Some((32, 52))
                            && m.int_k(args[1]).is_some()
                            && m.int_k(args[2]).is_some() =>
                    {
                        steps.push(BitStep::Ubfe(*f, args[0], args[1], args[2]));
                        cur = args[3];
                    }
                    _ => break,
                }
            }
            if steps.is_empty() {
                return None;
            }
            let V::Inst(si) = cur else { return None };
            let Op::Select(sc, st, sf) = m.insts[si as usize].op else {
                return None;
            };
            if !want_true && cond_in_or(&m.insts, sc, outer_c, 4) {
                steps.reverse();
                return Some((sf, steps));
            }
            if want_true && cond_in_and(&m.insts, sc, outer_c, 4) {
                steps.reverse();
                return Some((st, steps));
            }
            None
        };

        let mut changed = false;
        let block_count = self.blocks.len();
        for b in 0..block_count {
            if self.blocks[b].body.is_empty() {
                continue;
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(body.len());
            for id in body {
                if let Op::Select(c, t, f) = self.insts[id as usize].op
                    && self.int_bits(self.insts[id as usize].ty) == Some(32)
                {
                    let ty = self.insts[id as usize].ty;
                    let mut nt = t;
                    let mut nf = f;
                    let mut did = false;
                    if let Some((live, steps)) = match_arm(self, f, c, false) {
                        let mut v = live;
                        for st in steps {
                            let op = match st {
                                BitStep::And(k) => Op::Bin(Bin::And, v, k),
                                BitStep::LShr(k) => Op::Bin(Bin::LShr, v, k),
                                BitStep::Ubfe(fn_id, op_k, w, off) => {
                                    Op::Call(fn_id, vec![op_k, w, off, v])
                                }
                            };
                            let nid = self.insts.len() as u32;
                            self.insts.push(Inst { ty, op, flags: 0, precise: false });
                            new_body.push(nid);
                            v = V::Inst(nid);
                        }
                        nf = v;
                        did = true;
                    }
                    if let Some((live, steps)) = match_arm(self, t, c, true) {
                        let mut v = live;
                        for st in steps {
                            let op = match st {
                                BitStep::And(k) => Op::Bin(Bin::And, v, k),
                                BitStep::LShr(k) => Op::Bin(Bin::LShr, v, k),
                                BitStep::Ubfe(fn_id, op_k, w, off) => {
                                    Op::Call(fn_id, vec![op_k, w, off, v])
                                }
                            };
                            let nid = self.insts.len() as u32;
                            self.insts.push(Inst { ty, op, flags: 0, precise: false });
                            new_body.push(nid);
                            v = V::Inst(nid);
                        }
                        nt = v;
                        did = true;
                    }
                    if did {
                        self.insts[id as usize].op = Op::Select(c, nt, nf);
                        changed = true;
                    }
                }
                new_body.push(id);
            }
            self.blocks[b].body = new_body;
        }
        if changed {
            self.nonfinite_cache = None;
        }
        changed
    }

    /// [`FOLD`]: jump-threads correlated diamonds `B --(cond)--> {b_t, b_f} --> m --(cond/!cond)--> {s_t, s_f}`
    /// when `m` has only dead/internal pure body ops and every phi of `m` is used solely
    /// under single-predecessor `t_dst`/`f_dst`, eliminating the redundant branch and exposing
    /// each arm's concrete value directly to downstream folds (e.g. mesh `emitIndices`).
    fn thread_correlated_branches(&mut self) -> bool {
        let mut any_changed = false;
        for _ in 0..32 {
            let effects = self.effects();
            let tree = self.dominator_tree();
            let (tin, tout, _, _) = self.dfs_and_loop_depths(&tree);
            let dominates = |a: usize, x: usize| tin[a] != 0 && tin[a] <= tin[x] && tout[x] <= tout[a];

            let mut used_in_body_or_term: Vec<Vec<usize>> = vec![Vec::new(); self.insts.len()];
            let mut used_in_phi: Vec<Vec<(usize, u32, usize)>> = vec![Vec::new(); self.insts.len()];
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    if let Op::Phi(ref inc) = self.insts[p as usize].op {
                        for &(v, pred_b) in inc {
                            if let V::Inst(u) = v {
                                used_in_phi[u as usize].push((b, p, pred_b));
                            }
                        }
                    }
                }
                for &id in &self.blocks[b].body {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            used_in_body_or_term[u as usize].push(b);
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term {
                    used_in_body_or_term[u as usize].push(b);
                }
            }

            let mut did = false;
            for &b in &tree.order {
                let Some(Term::CondBr(cond, b_t, b_f)) = self.blocks[b].term else {
                    continue;
                };
                if b_t == b_f || b_t == b || b_f == b {
                    continue;
                }
                if tree.preds[b_t].as_slice() != [b] || tree.preds[b_f].as_slice() != [b] {
                    continue;
                }
                let (Some(Term::Br(m)), Some(Term::Br(m2))) =
                    (self.blocks[b_t].term, self.blocks[b_f].term)
                else {
                    continue;
                };
                if m != m2 || m == b || m == b_t || m == b_f {
                    continue;
                }
                if tree.preds[m].len() != 2
                    || !tree.preds[m].contains(&b_t)
                    || !tree.preds[m].contains(&b_f)
                {
                    continue;
                }
                let Some(Term::CondBr(c2, s_t, s_f)) = self.blocks[m].term else {
                    continue;
                };
                if s_t == s_f || s_t == m || s_f == m {
                    continue;
                }
                let same_sense = if c2 == cond {
                    true
                } else if self.bool_not(c2) == Some(cond) || self.bool_not(cond) == Some(c2) {
                    false
                } else {
                    continue;
                };
                let (t_dst, f_dst) = if same_sense { (s_t, s_f) } else { (s_f, s_t) };
                if tree.preds[t_dst].contains(&b_t) || tree.preds[f_dst].contains(&b_f) {
                    continue;
                }
                let t_single = tree.preds[t_dst].as_slice() == [m];
                let f_single = tree.preds[f_dst].as_slice() == [m];
                // Case 1: `m.body` is pure and unused outside `m` -> thread `b_t -> t_dst`
                // and `b_f -> f_dst` directly, bypassing `m` completely.
                let m_body_dead_outside = self.blocks[m].body.iter().all(|&id| {
                    self.class(&effects, id) == Effect::Pure
                        && used_in_body_or_term[id as usize].iter().all(|&ub| ub == m)
                        && used_in_phi[id as usize].is_empty()
                });
                let mut phi_plan: Vec<(u32, V, V)> = Vec::with_capacity(self.blocks[m].phis.len());
                let mut phis_ok = m_body_dead_outside;
                if phis_ok {
                    for &p in &self.blocks[m].phis {
                        let Op::Phi(ref inc) = self.insts[p as usize].op else {
                            phis_ok = false;
                            break;
                        };
                        let vt = inc.iter().find(|&&(_, pb)| pb == b_t).map(|&(v, _)| v);
                        let vf = inc.iter().find(|&&(_, pb)| pb == b_f).map(|&(v, _)| v);
                        let (Some(vt), Some(vf)) = (vt, vf) else {
                            phis_ok = false;
                            break;
                        };
                        for &ub in &used_in_body_or_term[p as usize] {
                            if ub == m {
                                continue;
                            }
                            if t_single && dominates(t_dst, ub) {
                                continue;
                            }
                            if f_single && dominates(f_dst, ub) {
                                continue;
                            }
                            phis_ok = false;
                            break;
                        }
                        if !phis_ok {
                            break;
                        }
                        for &(pb, _, from_b) in &used_in_phi[p as usize] {
                            if pb == t_dst && from_b == m {
                                continue;
                            }
                            if pb == f_dst && from_b == m {
                                continue;
                            }
                            // SSA PHI operands are evaluated at the end of `from_b`,
                            // so edge dominance from `t_dst`/`f_dst` to `from_b` suffices!
                            if t_single && dominates(t_dst, from_b) {
                                continue;
                            }
                            if f_single && dominates(f_dst, from_b) {
                                continue;
                            }
                            phis_ok = false;
                            break;
                        }
                        if !phis_ok {
                            break;
                        }
                        phi_plan.push((p, vt, vf));
                    }
                }
                if phis_ok {
                    // Rewrite uses of `m.phis` under `t_dst` / `f_dst`.
                    for &(p, vt, vf) in &phi_plan {
                        let target_v = V::Inst(p);
                        for &ub in &tree.order {
                            if ub == m {
                                continue;
                            }
                            for &pid in &self.blocks[ub].phis {
                                if let Op::Phi(ref mut inc) = self.insts[pid as usize].op {
                                    for (v, pred_b) in inc.iter_mut() {
                                        if *v != target_v {
                                            continue;
                                        }
                                        if ub == t_dst && *pred_b == m {
                                            *v = vt;
                                        } else if ub == f_dst && *pred_b == m {
                                            *v = vf;
                                        } else if t_single && dominates(t_dst, *pred_b) {
                                            *v = vt;
                                        } else if f_single && dominates(f_dst, *pred_b) {
                                            *v = vf;
                                        }
                                    }
                                }
                            }
                            let repl = if t_single && dominates(t_dst, ub) {
                                Some(vt)
                            } else if f_single && dominates(f_dst, ub) {
                                Some(vf)
                            } else {
                                None
                            };
                            if let Some(rv) = repl {
                                for &id in &self.blocks[ub].body {
                                    map_operands(&mut self.insts[id as usize].op, |v| {
                                        if v == target_v { rv } else { v }
                                    });
                                }
                                if let Some(Term::CondBr(ref mut cv, ..)) = self.blocks[ub].term
                                    && *cv == target_v
                                {
                                    *cv = rv;
                                }
                            }
                        }
                    }
                    // Update incoming predecessor labels in `t_dst` / `f_dst` phis from `m` to `b_t` / `b_f`.
                    for (dst, new_pred) in [(t_dst, b_t), (f_dst, b_f)] {
                        for &pid in &self.blocks[dst].phis {
                            if let Op::Phi(ref mut inc) = self.insts[pid as usize].op {
                                for (_, pred_b) in inc.iter_mut() {
                                    if *pred_b == m {
                                        *pred_b = new_pred;
                                    }
                                }
                            }
                        }
                    }
                    self.blocks[b_t].term = Some(Term::Br(t_dst));
                    self.blocks[b_f].term = Some(Term::Br(f_dst));
                    self.blocks[m].phis.clear();
                    self.blocks[m].body.clear();
                    self.blocks[m].term = None;
                    did = true;
                    any_changed = true;
                    break;
                }

                // Case 2: Consecutive same-condition diamond fusion
                // `b -> {b_t, b_f} -> m (pure body) -> {t_dst, f_dst} -> j2`:
                // when `m.body` is all `Effect::Pure` and neither `t_dst`, `f_dst`,
                // nor `j2.phis` depends on `m.body`, move `t_dst`/`f_dst` into
                // `b_t`/`b_f`, hoist `j2.phis` into `m.phis`, and append `j2.body`
                // after `m.body`. Eliminates the redundant branch, merges PHIs, and
                // exposes duplicate arm computations/loads to CSE in `merge()`.
                if !t_single || !f_single {
                    continue;
                }
                if t_dst == b || t_dst == b_t || t_dst == b_f || f_dst == b || f_dst == b_t || f_dst == b_f {
                    continue;
                }
                if !self.blocks[t_dst].phis.is_empty() || !self.blocks[f_dst].phis.is_empty() {
                    continue;
                }
                let (Some(Term::Br(j2)), Some(Term::Br(j2_b))) =
                    (self.blocks[t_dst].term, self.blocks[f_dst].term)
                else {
                    continue;
                };
                if j2 != j2_b
                    || j2 == b
                    || j2 == b_t
                    || j2 == b_f
                    || j2 == m
                    || j2 == t_dst
                    || j2 == f_dst
                {
                    continue;
                }
                if tree.preds[j2].len() != 2
                    || !tree.preds[j2].contains(&t_dst)
                    || !tree.preds[j2].contains(&f_dst)
                {
                    continue;
                }
                let j2_succs_ok = successors(self.blocks[j2].term)
                    .iter()
                    .all(|&s| s != j2 && !tree.preds[s].contains(&m));
                if !j2_succs_ok {
                    continue;
                }
                let m_body_pure = self.blocks[m]
                    .body
                    .iter()
                    .all(|&id| self.class(&effects, id) == Effect::Pure);
                if !m_body_pure {
                    continue;
                }
                let m_body_set: HashSet<u32> = self.blocks[m].body.iter().copied().collect();
                let uses_m_body = |op: &Op| -> bool {
                    let mut hit = false;
                    for_each_operand(op, |v| {
                        if let V::Inst(u) = v && m_body_set.contains(&u) {
                            hit = true;
                        }
                    });
                    hit
                };
                if self.blocks[t_dst].body.iter().any(|&id| uses_m_body(&self.insts[id as usize].op))
                    || self.blocks[f_dst].body.iter().any(|&id| uses_m_body(&self.insts[id as usize].op))
                    || self.blocks[j2].phis.iter().any(|&id| uses_m_body(&self.insts[id as usize].op))
                {
                    continue;
                }
                let mut m_phi_t: HashMap<u32, V> = HashMap::with_capacity(self.blocks[m].phis.len());
                let mut m_phi_f: HashMap<u32, V> = HashMap::with_capacity(self.blocks[m].phis.len());
                let mut m_phis_valid = true;
                for &p in &self.blocks[m].phis {
                    let Op::Phi(ref inc) = self.insts[p as usize].op else {
                        m_phis_valid = false;
                        break;
                    };
                    let vt = inc.iter().find(|&&(_, pb)| pb == b_t).map(|&(v, _)| v);
                    let vf = inc.iter().find(|&&(_, pb)| pb == b_f).map(|&(v, _)| v);
                    let (Some(vt), Some(vf)) = (vt, vf) else {
                        m_phis_valid = false;
                        break;
                    };
                    m_phi_t.insert(p, vt);
                    m_phi_f.insert(p, vf);
                }
                if !m_phis_valid {
                    continue;
                }
                // Move `t_dst.body` -> `b_t.body` (remapping `m.phis` -> `vt`),
                // `f_dst.body` -> `b_f.body` (remapping `m.phis` -> `vf`).
                let t_body = std::mem::take(&mut self.blocks[t_dst].body);
                for &id in &t_body {
                    map_operands(&mut self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            m_phi_t.get(&u).copied().unwrap_or(v)
                        } else {
                            v
                        }
                    });
                }
                self.blocks[b_t].body.extend(t_body);
                let f_body = std::mem::take(&mut self.blocks[f_dst].body);
                for &id in &f_body {
                    map_operands(&mut self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            m_phi_f.get(&u).copied().unwrap_or(v)
                        } else {
                            v
                        }
                    });
                }
                self.blocks[b_f].body.extend(f_body);
                // Hoist `j2.phis` into `m.phis`, remapping incoming `(v, t_dst/f_dst)`
                // -> `(remap(v), b_t/b_f)`.
                let j2_phis = std::mem::take(&mut self.blocks[j2].phis);
                for &pid in &j2_phis {
                    if let Op::Phi(ref mut inc) = self.insts[pid as usize].op {
                        for (v, pred_b) in inc.iter_mut() {
                            if *pred_b == t_dst {
                                *pred_b = b_t;
                                if let V::Inst(u) = *v
                                    && let Some(&rv) = m_phi_t.get(&u)
                                {
                                    *v = rv;
                                }
                            } else if *pred_b == f_dst {
                                *pred_b = b_f;
                                if let V::Inst(u) = *v
                                    && let Some(&rv) = m_phi_f.get(&u)
                                {
                                    *v = rv;
                                }
                            }
                        }
                    }
                }
                self.blocks[m].phis.extend(j2_phis);
                let j2_body = std::mem::take(&mut self.blocks[j2].body);
                self.blocks[m].body.extend(j2_body);
                self.blocks[m].term = self.blocks[j2].term.take();
                self.blocks[t_dst].term = None;
                self.blocks[f_dst].term = None;
                // Update any downstream PHI referencing predecessor `j2` -> `m`.
                for &ub in &tree.order {
                    if ub == j2 || ub == t_dst || ub == f_dst {
                        continue;
                    }
                    for &pid in &self.blocks[ub].phis {
                        if let Op::Phi(ref mut inc) = self.insts[pid as usize].op {
                            for (_, pred_b) in inc.iter_mut() {
                                if *pred_b == j2 {
                                    *pred_b = m;
                                }
                            }
                        }
                    }
                }
                did = true;
                any_changed = true;
                break;
            }
            if !did {
                // Pass B: Constant-PHI branch jump-threading (`P -> M -> {T, F}`):
                // when `M` is not a loop header, branches on `i1 phi_M` or `icmp pred phi_M, K`,
                // `M.body` is pure and unused outside `M`, `P` jumps unconditionally to `M`,
                // `phi_M[P]` statically picks `dst in {T, F}`, and `dst` stays structured (either an
                // exit/discard block with no PHIs or `preds[dst].len() < 4`), redirect `P -> dst`.
                // When `preds[dst] == [M]`, any PHI of `M` used inside `dst`'s dominated subtree
                // gets promoted into a fresh PHI in `dst` (`[(mp, M), (mp[P], P)]`).
                for &m in &tree.order {
                    if m == 0
                        || tree.preds[m].len() < 2
                        || self.blocks[m].phis.is_empty()
                        || tree.preds[m].iter().any(|&p| dominates(m, p))
                    {
                        continue;
                    }
                    let Some(Term::CondBr(cond, s_t, s_f)) = self.blocks[m].term else {
                        continue;
                    };
                    if s_t == s_f || s_t == m || s_f == m {
                        continue;
                    }
                    // `m.body` must be pure and used exclusively inside `m`.
                    let m_body_local = self.blocks[m].body.iter().all(|&id| {
                        self.class(&effects, id) == Effect::Pure
                            && used_in_body_or_term[id as usize].iter().all(|&ub| ub == m)
                            && used_in_phi[id as usize].is_empty()
                    });
                    if !m_body_local {
                        continue;
                    }
                    // Check whether `cond` is a direct/negated `i1` PHI or integer `icmp` of a PHI in `m`.
                    let (base_c, inv) = match self.bool_not(cond) {
                        Some(nc) => (nc, true),
                        None => (cond, false),
                    };
                    let mut phi_cond: Option<(u32, Option<(u8, u32, u64, bool)>)> = None;
                    if let V::Inst(fp) = base_c
                        && self.blocks[m].phis.contains(&fp)
                    {
                        phi_cond = Some((fp, None));
                    } else if let V::Inst(ci) = base_c
                        && let Op::Cmp(cp, ca, cb) = self.insts[ci as usize].op
                        && (pred::EQ..=pred::SLE).contains(&cp)
                    {
                        if let (V::Inst(fp), Some((bits, kv))) = (ca, self.int_k(cb))
                            && self.blocks[m].phis.contains(&fp)
                        {
                            phi_cond = Some((fp, Some((cp, bits, kv, false))));
                        } else if let (Some((bits, kv)), V::Inst(fp)) = (self.int_k(ca), cb)
                            && self.blocks[m].phis.contains(&fp)
                        {
                            phi_cond = Some((fp, Some((cp, bits, kv, true))));
                        }
                    }
                    let Some((fp, cmp_spec)) = phi_cond else {
                        continue;
                    };
                    let Op::Phi(ref fp_inc) = self.insts[fp as usize].op else {
                        continue;
                    };
                    let mut chosen: Option<(usize, usize, Vec<u32>)> = None;
                    for &(val, pred_b) in fp_inc {
                        if pred_b == m
                            || !tree.preds[m].contains(&pred_b)
                            || !matches!(self.blocks[pred_b].term, Some(Term::Br(dst)) if dst == m)
                            || dominates(m, pred_b)
                        {
                            continue;
                        }
                        let Some((_, cv)) = self.int_k(val) else {
                            continue;
                        };
                        let cond_val = match cmp_spec {
                            None => (cv != 0) ^ inv,
                            Some((cp, bits, kv, swapped)) => {
                                let (lhs, rhs) = if swapped { (kv, cv) } else { (cv, kv) };
                                let (sx, sy) = (signed(bits, lhs), signed(bits, rhs));
                                let r = match cp {
                                    pred::EQ => lhs == rhs,
                                    pred::NE => lhs != rhs,
                                    pred::IUGT => lhs > rhs,
                                    pred::IUGE => lhs >= rhs,
                                    pred::IULT => lhs < rhs,
                                    pred::IULE => lhs <= rhs,
                                    pred::SGT => sx > sy,
                                    pred::SGE => sx >= sy,
                                    pred::SLT => sx < sy,
                                    pred::SLE => sx <= sy,
                                    _ => false,
                                };
                                r ^ inv
                            }
                        };
                        let dst = if cond_val { s_t } else { s_f };
                        let other = if dst == s_t { s_f } else { s_t };
                        if dst == pred_b || dominates(dst, pred_b) || tree.preds[dst].contains(&pred_b) {
                            continue;
                        }
                        let is_exit_dst = self.blocks[dst].phis.is_empty()
                            && matches!(self.blocks[dst].term, Some(Term::Ret));
                        if !is_exit_dst && tree.preds[dst].len() >= 4 {
                            continue;
                        }
                        // Verify every use of every PHI in `m` remains SSA-valid after `pred_b -> dst`:
                        // - inside `m` itself: valid;
                        // - in `s_t`/`s_f` PHIs on edge `m`: handled by updating `dst.phis`;
                        // - inside `dst`'s dominated subtree: valid iff `preds[dst] == [m]` (promoted into a new PHI in `dst`);
                        // - inside `other`'s dominated subtree: valid iff `preds[other] == [m]` (`m` still strictly dominates `other`).
                        let dst_single = tree.preds[dst].len() == 1;
                        let other_single = tree.preds[other].len() == 1;
                        let mut need_dst_phi: Vec<u32> = Vec::new();
                        let mut phis_ok = true;
                        for &mp in &self.blocks[m].phis {
                            let mut promote = false;
                            for &ub in &used_in_body_or_term[mp as usize] {
                                if ub == m {
                                    continue;
                                }
                                if dst_single && dominates(dst, ub) {
                                    promote = true;
                                } else if other_single && dominates(other, ub) {
                                    // Still strictly dominated by `m`.
                                } else {
                                    phis_ok = false;
                                    break;
                                }
                            }
                            if !phis_ok {
                                break;
                            }
                            for &(pb, _, from_b) in &used_in_phi[mp as usize] {
                                if from_b == m && (pb == s_t || pb == s_f) {
                                    continue;
                                }
                                if dst_single && dominates(dst, from_b) {
                                    promote = true;
                                } else if other_single && dominates(other, from_b) {
                                    // Still strictly dominated by `m`.
                                } else {
                                    phis_ok = false;
                                    break;
                                }
                            }
                            if !phis_ok {
                                break;
                            }
                            if promote {
                                need_dst_phi.push(mp);
                            }
                        }
                        if !phis_ok {
                            continue;
                        }
                        chosen = Some((pred_b, dst, need_dst_phi));
                        break;
                    }
                    let Some((pred_b, dst, need_dst_phi)) = chosen else {
                        continue;
                    };
                    // Map `m.phis` -> incoming value from `pred_b` before stripping `pred_b`.
                    let mut m_val_from_p: HashMap<u32, V> = HashMap::with_capacity(self.blocks[m].phis.len());
                    let mut ok = true;
                    for &mp in &self.blocks[m].phis {
                        let Op::Phi(ref inc) = self.insts[mp as usize].op else {
                            ok = false;
                            break;
                        };
                        let Some(&(v, _)) = inc.iter().find(|&&(_, pb)| pb == pred_b) else {
                            ok = false;
                            break;
                        };
                        m_val_from_p.insert(mp, v);
                    }
                    if !ok {
                        continue;
                    }
                    // Add incoming edge `(resolved_v, pred_b)` to every existing PHI in `dst`.
                    for &dp in &self.blocks[dst].phis {
                        if let Op::Phi(ref mut inc) = self.insts[dp as usize].op
                            && let Some(&(v_from_m, _)) = inc.iter().find(|&&(_, pb)| pb == m)
                        {
                            let v_for_p = if let V::Inst(u) = v_from_m {
                                m_val_from_p.get(&u).copied().unwrap_or(v_from_m)
                            } else {
                                v_from_m
                            };
                            inc.push((v_for_p, pred_b));
                        }
                    }
                    // Promote PHIs of `m` used inside `dst`'s dominated subtree into fresh PHIs in `dst`.
                    for mp in need_dst_phi {
                        let ty = self.insts[mp as usize].ty;
                        let v_for_p = m_val_from_p[&mp];
                        let new_p = self.phi(dst, ty);
                        self.set_phi(new_p, vec![(V::Inst(mp), m), (v_for_p, pred_b)]);
                        let target_v = V::Inst(mp);
                        for &ub in &tree.order {
                            if dominates(dst, ub) {
                                for &id in &self.blocks[ub].body {
                                    map_operands(&mut self.insts[id as usize].op, |v| {
                                        if v == target_v { new_p } else { v }
                                    });
                                }
                                if let Some(Term::CondBr(ref mut cv, ..)) = self.blocks[ub].term
                                    && *cv == target_v
                                {
                                    *cv = new_p;
                                }
                            }
                            for &pid in &self.blocks[ub].phis {
                                if let Op::Phi(ref mut inc) = self.insts[pid as usize].op {
                                    for (val, from_b) in inc.iter_mut() {
                                        if *val == target_v && dominates(dst, *from_b) {
                                            *val = new_p;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Remove `pred_b` from `m.phis` and redirect `pred_b -> dst`.
                    for &mp in &self.blocks[m].phis {
                        if let Op::Phi(ref mut inc) = self.insts[mp as usize].op {
                            inc.retain(|&(_, pb)| pb != pred_b);
                        }
                    }
                    self.blocks[pred_b].term = Some(Term::Br(dst));
                    did = true;
                    any_changed = true;
                    break;
                }
            }
            if !did {
                break;
            }
        }
        if any_changed {
            self.nonfinite_cache = None;
        }
        any_changed
    }

    /// [`FOLD`]: deduplicates identical read-only guarded-load diamonds (`if (c) { load... } else k`):
    /// (1) head-hoists an identical diamond shared by both arms of a branch `P -> {s1, s2}`, and
    /// (2) CSEs a dominated identical diamond when no memory write/barrier lies on any path between them.
    fn dedup_guarded_diamonds(&mut self, allow_dom_srv: bool) -> bool {
        struct Diamond {
            head: usize,
            cond: V,
            work_is_true: bool,
            work_arm: usize,
            empty_arm: usize,
            join: usize,
            phis: Vec<(u32, V, V)>, // (phi_id, work_val, empty_val)
        }
        let mut any_changed = false;
        for _ in 0..16 {
            let effects = self.effects();
            let tree = self.dominator_tree();
            let (tin, tout, _, _) = self.dfs_and_loop_depths(&tree);
            let dominates = |a: usize, x: usize| tin[a] != 0 && tin[a] <= tin[x] && tout[x] <= tout[a];

            let mut use_blocks: Vec<Vec<(usize, bool)>> = vec![Vec::new(); self.insts.len()];
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    for_each_operand(&self.insts[p as usize].op, |v| {
                        if let V::Inst(u) = v {
                            use_blocks[u as usize].push((b, true));
                        }
                    });
                }
                for &id in &self.blocks[b].body {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            use_blocks[u as usize].push((b, false));
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term {
                    use_blocks[u as usize].push((b, false));
                }
            }

            let match_diamond = |m: &Self, h: usize| -> Option<Diamond> {
                let Some(Term::CondBr(cond, b_t, b_f)) = m.blocks[h].term else {
                    return None;
                };
                if b_t == b_f || b_t == h || b_f == h {
                    return None;
                }
                if tree.preds[b_t].as_slice() != [h] || tree.preds[b_f].as_slice() != [h] {
                    return None;
                }
                if !m.blocks[b_t].phis.is_empty() || !m.blocks[b_f].phis.is_empty() {
                    return None;
                }
                let (Some(Term::Br(j1)), Some(Term::Br(j2))) =
                    (m.blocks[b_t].term, m.blocks[b_f].term)
                else {
                    return None;
                };
                if j1 != j2 || j1 == h || j1 == b_t || j1 == b_f {
                    return None;
                }
                if tree.preds[j1].len() != 2
                    || !tree.preds[j1].contains(&b_t)
                    || !tree.preds[j1].contains(&b_f)
                {
                    return None;
                }
                let (work_is_true, work_arm, empty_arm) =
                    if m.blocks[b_f].body.is_empty() && !m.blocks[b_t].body.is_empty() {
                        (true, b_t, b_f)
                    } else if m.blocks[b_t].body.is_empty() && !m.blocks[b_f].body.is_empty()
                    {
                        (false, b_f, b_t)
                    } else {
                        return None;
                    };
                let wlen = m.blocks[work_arm].body.len();
                if wlen == 0 || wlen > 24 {
                    return None;
                }
                if m.blocks[j1].phis.is_empty() || m.blocks[j1].phis.len() > 4 {
                    return None;
                }
                for &id in &m.blocks[work_arm].body {
                    let cls = m.class(&effects, id);
                    if cls != Effect::Pure && m.raw_srv_load(id).is_none() {
                        return None;
                    }
                    if matches!(
                        m.insts[id as usize].op,
                        Op::Load(_) | Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..)
                    ) {
                        return None;
                    }
                    if !use_blocks[id as usize]
                        .iter()
                        .all(|&(ub, is_phi)| ub == work_arm || (ub == j1 && is_phi))
                    {
                        return None;
                    }
                }
                let mut phis = Vec::with_capacity(m.blocks[j1].phis.len());
                for &p in &m.blocks[j1].phis {
                    let Op::Phi(ref inc) = m.insts[p as usize].op else {
                        return None;
                    };
                    let wv = inc.iter().find(|&&(_, pb)| pb == work_arm).map(|&(v, _)| v)?;
                    let ev = inc.iter().find(|&&(_, pb)| pb == empty_arm).map(|&(v, _)| v)?;
                    if let V::Inst(eu) = ev
                        && (m.blocks[work_arm].body.contains(&eu)
                            || m.blocks[j1].phis.contains(&eu))
                    {
                        return None;
                    }
                    phis.push((p, wv, ev));
                }
                Some(Diamond {
                    head: h,
                    cond,
                    work_is_true,
                    work_arm,
                    empty_arm,
                    join: j1,
                    phis,
                })
            };

            let isomorphic = |m: &Self, d1: &Diamond, d2: &Diamond| -> bool {
                if d1.cond != d2.cond
                    || d1.work_is_true != d2.work_is_true
                    || d1.phis.len() != d2.phis.len()
                {
                    return false;
                }
                let b1 = &m.blocks[d1.work_arm].body;
                let b2 = &m.blocks[d2.work_arm].body;
                if b1.len() != b2.len() {
                    return false;
                }
                let mut vmap: HashMap<u32, u32> = HashMap::with_capacity(b1.len());
                let map_v = |vm: &HashMap<u32, u32>, v: V| -> V {
                    match v {
                        V::Inst(u) => vm.get(&u).copied().map_or(v, V::Inst),
                        other => other,
                    }
                };
                for (&i1, &i2) in b1.iter().zip(b2.iter()) {
                    let a = &m.insts[i1 as usize];
                    let b = &m.insts[i2 as usize];
                    if a.ty != b.ty || a.flags != b.flags || a.precise != b.precise {
                        return false;
                    }
                    let same_op = match (&a.op, &b.op) {
                        (Op::Bin(o1, x1, y1), Op::Bin(o2, x2, y2)) => {
                            o1 == o2 && *x1 == map_v(&vmap, *x2) && *y1 == map_v(&vmap, *y2)
                        }
                        (Op::Cast(o1, x1), Op::Cast(o2, x2)) => {
                            o1 == o2 && *x1 == map_v(&vmap, *x2)
                        }
                        (Op::Cmp(p1, x1, y1), Op::Cmp(p2, x2, y2)) => {
                            p1 == p2 && *x1 == map_v(&vmap, *x2) && *y1 == map_v(&vmap, *y2)
                        }
                        (Op::Select(c1, t1, f1), Op::Select(c2, t2, f2)) => {
                            *c1 == map_v(&vmap, *c2)
                                && *t1 == map_v(&vmap, *t2)
                                && *f1 == map_v(&vmap, *f2)
                        }
                        (Op::Extract(x1, k1), Op::Extract(x2, k2)) => {
                            k1 == k2 && *x1 == map_v(&vmap, *x2)
                        }
                        (Op::Call(f1, a1), Op::Call(f2, a2)) => {
                            f1 == f2
                                && a1.len() == a2.len()
                                && a1.iter().zip(a2.iter()).all(|(x, y)| *x == map_v(&vmap, *y))
                        }
                        (Op::Gep(t1, p1, idx1), Op::Gep(t2, p2, idx2)) => {
                            t1 == t2
                                && *p1 == map_v(&vmap, *p2)
                                && idx1.len() == idx2.len()
                                && idx1.iter().zip(idx2.iter()).all(|(x, y)| *x == map_v(&vmap, *y))
                        }
                        _ => false,
                    };
                    if !same_op {
                        return false;
                    }
                    vmap.insert(i2, i1);
                }
                for (&(p1, w1, e1), &(p2, w2, e2)) in d1.phis.iter().zip(d2.phis.iter()) {
                    if m.insts[p1 as usize].ty != m.insts[p2 as usize].ty
                        || e1 != e2
                        || w1 != map_v(&vmap, w2)
                    {
                        return false;
                    }
                }
                true
            };

            let replace_uses = |m: &mut Self, old_id: u32, new_id: u32| {
                let from = V::Inst(old_id);
                let to = V::Inst(new_id);
                for blk in &mut m.blocks {
                    for &pid in &blk.phis {
                        map_operands(&mut m.insts[pid as usize].op, |v| {
                            if v == from { to } else { v }
                        });
                    }
                    for &id in &blk.body {
                        map_operands(&mut m.insts[id as usize].op, |v| {
                            if v == from { to } else { v }
                        });
                    }
                    if let Some(Term::CondBr(ref mut cv, ..)) = blk.term
                        && *cv == from
                    {
                        *cv = to;
                    }
                }
            };

            // Part 1: Sibling diamond head-hoist `P --(c_p)--> {s1, s2}`.
            let mut did = false;
            for &p in &tree.order {
                let Some(Term::CondBr(c_p, s1, s2)) = self.blocks[p].term else {
                    continue;
                };
                if s1 == s2 || s1 == p || s2 == p {
                    continue;
                }
                if tree.preds[s1].as_slice() != [p] || tree.preds[s2].as_slice() != [p] {
                    continue;
                }
                if !self.blocks[s1].phis.is_empty()
                    || !self.blocks[s1].body.is_empty()
                    || !self.blocks[s2].phis.is_empty()
                    || !self.blocks[s2].body.is_empty()
                {
                    continue;
                }
                let (Some(d1), Some(d2)) = (match_diamond(self, s1), match_diamond(self, s2)) else {
                    continue;
                };
                let all8 = [s1, s2, d1.work_arm, d1.empty_arm, d1.join, d2.work_arm, d2.empty_arm, d2.join];
                if (0..all8.len()).any(|a| all8[a] == p || all8[a + 1..].contains(&all8[a])) {
                    continue;
                }
                if !isomorphic(self, &d1, &d2) {
                    continue;
                }
                // Hoist `d1` before `CondBr(c_p, d1.join, d2.join)` using `s1` as the hoisted join.
                let (bt, bf) = if d1.work_is_true {
                    (d1.work_arm, d1.empty_arm)
                } else {
                    (d1.empty_arm, d1.work_arm)
                };
                self.blocks[p].term = Some(Term::CondBr(d1.cond, bt, bf));
                self.blocks[d1.work_arm].term = Some(Term::Br(s1));
                self.blocks[d1.empty_arm].term = Some(Term::Br(s1));
                self.blocks[s1].phis = std::mem::take(&mut self.blocks[d1.join].phis);
                self.blocks[s1].term = Some(Term::CondBr(c_p, d1.join, d2.join));
                let pairs: Vec<(u32, u32)> =
                    d2.phis.iter().zip(&d1.phis).map(|(p2, p1)| (p2.0, p1.0)).collect();
                self.blocks[d2.join].phis.clear();
                self.blocks[s2].term = None;
                self.blocks[d2.work_arm].term = None;
                self.blocks[d2.empty_arm].term = None;
                for (old_p, new_p) in pairs {
                    replace_uses(self, old_p, new_p);
                }
                did = true;
                any_changed = true;
                break;
            }
            if did {
                continue;
            }

            // Part 2: Dominated identical diamond CSE.
            let mut diamonds: Vec<Diamond> = Vec::new();
            for &b in &tree.order {
                if let Some(d) = match_diamond(self, b) {
                    diamonds.push(d);
                }
            }
            let block_has_write = |m: &Self, blk_idx: usize| -> bool {
                m.blocks[blk_idx].body.iter().any(|&id| {
                    m.class(&effects, id) == Effect::Writes
                        || matches!(
                            m.insts[id as usize].op,
                            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..)
                        )
                })
            };
            let no_writes_between = |m: &Self, start_join: usize, target_head: usize| -> bool {
                if block_has_write(m, start_join) || block_has_write(m, target_head) {
                    return false;
                }
                if start_join == target_head {
                    return true;
                }
                let mut seen = vec![false; m.blocks.len()];
                seen[start_join] = true;
                seen[target_head] = true;
                let mut stack: Vec<usize> = tree.preds[target_head].clone();
                while let Some(cur) = stack.pop() {
                    if seen[cur] {
                        continue;
                    }
                    seen[cur] = true;
                    if block_has_write(m, cur) {
                        return false;
                    }
                    for &pr in &tree.preds[cur] {
                        if !seen[pr] {
                            stack.push(pr);
                        }
                    }
                }
                true
            };
            'outer: for i2 in 1..diamonds.len() {
                let d2 = &diamonds[i2];
                let d2_reads_srv = self.blocks[d2.work_arm]
                    .body
                    .iter()
                    .any(|&id| self.class(&effects, id) != Effect::Pure);
                if d2_reads_srv && !allow_dom_srv {
                    continue;
                }
                for i1 in 0..i2 {
                    let d1 = &diamonds[i1];
                    if !dominates(d1.join, d2.head) || !isomorphic(self, d1, d2) {
                        continue;
                    }
                    if !no_writes_between(self, d1.join, d2.head) {
                        continue;
                    }
                    let pairs: Vec<(u32, u32)> =
                        d2.phis.iter().zip(&d1.phis).map(|(p2, p1)| (p2.0, p1.0)).collect();
                    let h2 = d2.head;
                    let j2 = d2.join;
                    let w2 = d2.work_arm;
                    let e2 = d2.empty_arm;
                    self.blocks[h2].term = Some(Term::Br(j2));
                    self.blocks[j2].phis.clear();
                    self.blocks[w2].term = None;
                    self.blocks[e2].term = None;
                    for (old_p, new_p) in pairs {
                        replace_uses(self, old_p, new_p);
                    }
                    did = true;
                    any_changed = true;
                    break 'outer;
                }
            }
            if !did {
                break;
            }
        }
        if any_changed {
            self.nonfinite_cache = None;
        }
        any_changed
    }

    /// [`FOLD`]: collapses bit-exact nested shared-arm selects whose inner
    /// select has at most 4 uses and every use is a collapsible outer select,
    /// so `merge()` CSEs the shared `i1` lane mask across all attributes and
    /// the inner VGPR `v_cndmask` is deleted completely.
    fn collapse_nested_selects(&mut self) -> bool {
        let n_insts = self.insts.len();
        let mut uses = vec![0u32; n_insts];
        let mut collapsible_uses = vec![0u32; n_insts];
        for blk in &self.blocks {
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            for &id in &blk.body {
                if let Some((inner_id, ..)) =
                    Self::match_nested_select(&self.insts, &self.insts[id as usize].op)
                {
                    collapsible_uses[inner_id as usize] += 1;
                } else if let Some((ti, fi, ..)) =
                    Self::match_two_arm_nested_select(&self.insts, &self.insts[id as usize].op)
                {
                    collapsible_uses[ti as usize] += 1;
                    collapsible_uses[fi as usize] += 1;
                }
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                uses[u as usize] += 1;
            }
        }
        let can_collapse: Vec<bool> = uses
            .iter()
            .zip(&collapsible_uses)
            .map(|(&u, &cu)| u > 0 && u <= 4 && cu == u)
            .collect();
        if !can_collapse.iter().any(|&x| x) {
            return false;
        }
        let yes = self.bool(true);
        let mut changed = false;
        let block_count = self.blocks.len();
        for b in 0..block_count {
            if self.blocks[b].body.is_empty() {
                continue;
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(body.len());
            for id in body {
                if (id as usize) < can_collapse.len()
                    && can_collapse[id as usize]
                    && uses[id as usize] == 0
                {
                    continue;
                }
                let rewrite = Self::match_nested_select(&self.insts, &self.insts[id as usize].op)
                    .filter(|&(inner_id, ..)| {
                        (inner_id as usize) < can_collapse.len() && can_collapse[inner_id as usize]
                    });
                if let Some((inner_id, kind, c1, c2, nt, nf)) = rewrite {
                    let i1_ty = self.type_of(c1);
                    let existing_nc1 = (kind == 3).then(|| self.bool_not(c1)).flatten();
                    let existing_nc2 = (kind == 1).then(|| self.bool_not(c2)).flatten();
                    let mut emit_i1 = |op: Op| -> V {
                        let nid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i1_ty,
                            op,
                            flags: 0,
                            precise: false,
                        });
                        if let Some((nf, mn, mi)) = &mut self.nonfinite_cache {
                            nf.push(false);
                            mn.push(false);
                            mi.push(false);
                        }
                        uses.push(1);
                        new_body.push(nid);
                        V::Inst(nid)
                    };
                    let cond = match kind {
                        0 => emit_i1(Op::Bin(Bin::And, c1, c2)),
                        1 => {
                            let nc2 = existing_nc2
                                .unwrap_or_else(|| emit_i1(Op::Bin(Bin::Xor, c2, yes)));
                            emit_i1(Op::Bin(Bin::And, c1, nc2))
                        }
                        2 => emit_i1(Op::Bin(Bin::Or, c1, c2)),
                        _ => {
                            let nc1 = existing_nc1
                                .unwrap_or_else(|| emit_i1(Op::Bin(Bin::Xor, c1, yes)));
                            emit_i1(Op::Bin(Bin::And, nc1, c2))
                        }
                    };
                    self.insts[id as usize].op = Op::Select(cond, nt, nf);
                    uses[inner_id as usize] = uses[inner_id as usize].saturating_sub(1);
                    changed = true;
                } else if let Some((ti, fi, swapped, c, a, b_cond, x, y)) =
                    Self::match_two_arm_nested_select(&self.insts, &self.insts[id as usize].op)
                        .filter(|&(ti, fi, ..)| {
                            (ti as usize) < can_collapse.len()
                                && (fi as usize) < can_collapse.len()
                                && can_collapse[ti as usize]
                                && can_collapse[fi as usize]
                        })
                {
                    let i1_ty = self.type_of(c);
                    let existing_nb = swapped.then(|| self.bool_not(b_cond)).flatten();
                    let mut emit_i1 = |op: Op| -> V {
                        let nid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i1_ty,
                            op,
                            flags: 0,
                            precise: false,
                        });
                        if let Some((nf, mn, mi)) = &mut self.nonfinite_cache {
                            nf.push(false);
                            mn.push(false);
                            mi.push(false);
                        }
                        uses.push(1);
                        new_body.push(nid);
                        V::Inst(nid)
                    };
                    let b_eff = if swapped {
                        existing_nb.unwrap_or_else(|| emit_i1(Op::Bin(Bin::Xor, b_cond, yes)))
                    } else {
                        b_cond
                    };
                    let cond = emit_i1(Op::Select(c, a, b_eff));
                    self.insts[id as usize].op = Op::Select(cond, x, y);
                    uses[ti as usize] = uses[ti as usize].saturating_sub(1);
                    uses[fi as usize] = uses[fi as usize].saturating_sub(1);
                    changed = true;
                }
                new_body.push(id);
            }
            self.blocks[b].body = new_body;
        }
        if changed {
            for blk in &mut self.blocks {
                blk.body.retain(|&id| {
                    !((id as usize) < can_collapse.len()
                        && can_collapse[id as usize]
                        && uses[id as usize] == 0)
                });
            }
        }
        changed
    }

    /// [`REUSE`]: hoists duplicate pure `createHandleFromHeap` / `annotateHandle`
    /// chains across sibling branches to their lowest common dominator when all
    /// operands already dominate that block, then lets `merge()` deduplicate them.
    fn hoist_heap_handles(&mut self) -> bool {
        let effects = self.effects();
        let global_uni = self.wave_uniform_set();
        let is_u = |v: V| match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(u) => global_uni[u as usize],
        };
        let is_safe_heap_handle = |args: &[V]| -> bool {
            let clamped = args.get(1).is_some_and(|&idx| self.is_clamped_heap_index(idx));
            if !clamped {
                return false;
            }
            // Uniform handles can hoist freely; non-uniform handles are also
            // eligible here and gated by exact anticipability (`anticipable_at`)
            // below so inactive lanes never execute extra waterfall loops.
            let is_uni = args.get(3).is_some_and(|&nu| self.int_k(nu) == Some((1, 0)))
                && args.get(1).is_some_and(|&idx| is_u(idx));
            let is_nu = args.get(3).is_some_and(|&nu| self.int_k(nu) == Some((1, 1)));
            is_uni || is_nu
        };
        let is_nonuniform_handle = |m: &Self, id: u32| -> bool {
            match &m.insts[id as usize].op {
                Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap" => {
                    args.get(3).is_some_and(|&nu| m.int_k(nu) == Some((1, 1)))
                }
                Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.annotateHandle" => {
                    if let Some(&V::Inst(h)) = args.get(1)
                        && let Op::Call(hf, hargs) = &m.insts[h as usize].op
                        && m.funcs[*hf as usize].name == "dx.op.createHandleFromHeap"
                    {
                        hargs.get(3).is_some_and(|&nu| m.int_k(nu) == Some((1, 1)))
                    } else {
                        false
                    }
                }
                _ => false,
            }
        };
        let is_pure_handle_op = |id: u32| -> bool {
            if self.class(&effects, id) != Effect::Pure {
                return false;
            }
            match &self.insts[id as usize].op {
                Op::Bin(op, ..) => !matches!(op, Bin::SDiv | Bin::UDiv | Bin::URem),
                Op::Cmp(..) | Op::Select(..) | Op::Cast(..) => true,
                Op::Call(f, args) => {
                    let f = &self.funcs[*f as usize];
                    let short = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
                    if short.starts_with("deriv") {
                        return false;
                    }
                    f.attr == Some(Attr::ReadNone)
                        && (f.name != "dx.op.createHandleFromHeap" || is_safe_heap_handle(args))
                }
                _ => false,
            }
        };

        let mut needed = vec![false; self.insts.len()];
        let mut work = Vec::new();
        for blk in &self.blocks {
            for &id in &blk.body {
                if let Op::Call(f, args) = &self.insts[id as usize].op
                    && self.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                    && is_safe_heap_handle(args)
                    && !needed[id as usize]
                {
                    needed[id as usize] = true;
                    work.push(id);
                }
            }
        }
        if work.is_empty() {
            return false;
        }
        // Count unique `createHandleFromHeap` instructions in reachable blocks so
        // SGPR-heavy pixel shaders (e.g. `PS_TiledLighting`, `PS_CompositeNMB`
        // with 25-56 handles, running Wave64 on RDNA with half the VGPR pool)
        // do not pin dozens of 4-8 SGPR descriptors in Block 0 across hundreds
        // of blocks, which overflows RDNA's 106-SGPR budget into
        // `v_writelane`/`v_readlane` VGPR spills.
        let mut unique_handles: HashSet<(V, V, V)> = HashSet::new();
        for &id in &work {
            if let Op::Call(_, ref args) = self.insts[id as usize].op
                && args.len() >= 4
            {
                unique_handles.insert((args[1], args[2], args[3]));
            }
        }
        let total_heap_handles = unique_handles.len();
        let cap_handle_hoist = self.cap_heap_handle_hoist && total_heap_handles > 10;
        let is_handle_call = |inst: &Inst, funcs: &[Func]| -> bool {
            matches!(
                &inst.op,
                Op::Call(f, _)
                    if matches!(
                        funcs[*f as usize].name.as_str(),
                        "dx.op.createHandleFromHeap" | "dx.op.annotateHandle"
                    )
            )
        };
        while let Some(id) = work.pop() {
            for_each_operand(&self.insts[id as usize].op, |v| {
                if let V::Inst(u) = v
                    && !needed[u as usize]
                    && is_pure_handle_op(u)
                {
                    needed[u as usize] = true;
                    work.push(u);
                }
            });
        }
        for blk in &self.blocks {
            for &id in &blk.body {
                if let Op::Call(f, args) = &self.insts[id as usize].op
                    && self.funcs[*f as usize].name == "dx.op.annotateHandle"
                    && let Some(&V::Inst(h)) = args.get(1)
                    && needed[h as usize]
                {
                    needed[id as usize] = true;
                }
            }
        }

        let mut any_changed = false;
        for _ in 0..8 {
            let tree = self.dominator_tree();
            if tree.order.len() < 3 {
                break;
            }
            let n = self.blocks.len();
            let mut depth = vec![0usize; n];
            for &b in tree.order.iter().skip(1) {
                depth[b] = depth[tree.idom[b]] + 1;
            }
            let lca_of = |mut a: usize, mut b: usize| -> usize {
                while depth[a] > depth[b] {
                    a = tree.idom[a];
                }
                while depth[b] > depth[a] {
                    b = tree.idom[b];
                }
                while a != b {
                    a = tree.idom[a];
                    b = tree.idom[b];
                }
                a
            };

            let mut def_block = vec![usize::MAX; self.insts.len()];
            for &b in &tree.order {
                for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    def_block[id as usize] = b;
                }
            }

            let mut index_by_key: HashMap<Key, usize> = HashMap::new();
            let mut groups: Vec<Vec<(usize, u32)>> = Vec::new();
            for &b in &tree.order {
                if b == 0 {
                    continue;
                }
                for &id in &self.blocks[b].body {
                    if !needed[id as usize] {
                        continue;
                    }
                    let Some(key) = self.key(id) else {
                        continue;
                    };
                    if let Some(&gi) = index_by_key.get(&key) {
                        groups[gi].push((b, id));
                    } else {
                        index_by_key.insert(key, groups.len());
                        groups.push(vec![(b, id)]);
                    }
                }
            }

            let mut handles_in_blk = vec![0usize; n];
            if cap_handle_hoist {
                for &b in &tree.order {
                    handles_in_blk[b] = self.blocks[b]
                        .body
                        .iter()
                        .filter(|&&id| {
                            matches!(
                                &self.insts[id as usize].op,
                                Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                            )
                        })
                        .count();
                }
            }

            // True when every path from `start` to function exit (`Ret`) passes
            // through at least one block in `occs` (exact anticipability).
            let anticipable_at = |start: usize, occs: &[(usize, u32)]| -> bool {
                let mut seen = vec![false; n];
                let mut stack = vec![start];
                seen[start] = true;
                while let Some(cur) = stack.pop() {
                    if occs.iter().any(|&(ob, _)| ob == cur) {
                        continue;
                    }
                    let succs = successors(self.blocks[cur].term);
                    if succs.is_empty() {
                        return false;
                    }
                    for &s in succs.iter() {
                        if s < n && !seen[s] {
                            seen[s] = true;
                            stack.push(s);
                        }
                    }
                }
                true
            };

            let mut move_out = vec![false; self.insts.len()];
            let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
            let mut hoist_to: Vec<Vec<u32>> = vec![Vec::new(); n];
            let mut round_changed = false;

            for occs in groups {
                if occs.len() < 2 {
                    continue;
                }
                let first_b = occs[0].0;
                if occs.iter().all(|&(b, _)| b == first_b) {
                    continue;
                }
                let lca = occs.iter().skip(1).fold(first_b, |acc, &(b, _)| lca_of(acc, b));
                if occs.iter().any(|&(b, _)| b == lca) {
                    continue;
                }
                let rep = occs[0].1;
                let non_uni = is_nonuniform_handle(self, rep);
                let antic = (non_uni || cap_handle_hoist) && anticipable_at(lca, &occs);
                if non_uni && !antic {
                    continue;
                }
                if cap_handle_hoist && is_handle_call(&self.insts[rep as usize], &self.funcs) {
                    // Only hoist across immediate sibling branches (depth delta
                    // <= 2, or <= 4 when strictly anticipable on every path) and
                    // never flood Block 0 / a single dominator past long-lived
                    // heap handle limits.
                    let max_delta = occs
                        .iter()
                        .map(|&(b, _)| depth[b].saturating_sub(depth[lca]))
                        .max()
                        .unwrap_or(0);
                    let delta_cap = if antic { 4 } else { 2 };
                    let blk_cap = if non_uni { 12 } else if antic { 10 } else { 6 };
                    if lca == 0 || max_delta > delta_cap || handles_in_blk[lca] >= blk_cap {
                        continue;
                    }
                }
                let mut ready = true;
                for_each_operand(&self.insts[rep as usize].op, |v| {
                    if let V::Inst(op) = v {
                        let db = def_block[op as usize];
                        if db == usize::MAX || !Self::dominates(&tree.idom, db, lca) {
                            ready = false;
                        }
                    }
                });
                if !ready {
                    continue;
                }
                if cap_handle_hoist
                    && matches!(
                        &self.insts[rep as usize].op,
                        Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                    )
                {
                    handles_in_blk[lca] += 1;
                }
                move_out[rep as usize] = true;
                hoist_to[lca].push(rep);
                for &(_, other) in &occs[1..] {
                    repl[other as usize] = Some(V::Inst(rep));
                }
                round_changed = true;
            }

            if !round_changed {
                break;
            }
            any_changed = true;
            for &b in &tree.order {
                self.blocks[b]
                    .body
                    .retain(|&id| !move_out[id as usize] && repl[id as usize].is_none());
                if !hoist_to[b].is_empty() {
                    self.blocks[b].body.extend(hoist_to[b].iter().copied());
                }
            }
            for blk in &mut self.blocks {
                for &id in blk.phis.iter().chain(&blk.body) {
                    map_operands(&mut self.insts[id as usize].op, |v| resolve(&repl, v));
                }
                if let Some(Term::CondBr(c, t, f)) = blk.term {
                    blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
                }
            }
        }
        any_changed
    }

    /// Coalesces multiple `dx.op.emitIndices` calls (typically the prologue
    /// degenerate `(0, 0, 0)` init and the real primitive export) that share
    /// the same primitive index operand (`flat`) into a single `emitIndices`
    /// call at the earliest post-dominator `m_blk` of `setMeshOutputCounts`
    /// after all original calls.
    ///
    /// RDNA4 `amdxc64` requires a single `emitIndices` site to enable direct
    /// VGPR mesh exports (`export prim` / `export pos` / `export param`);
    /// multiple `emitIndices` sites force every vertex output to round-trip
    /// through LDS (`3-28 KB` LDS + `ds_mskor` + `ds_store`/`ds_load`).
    fn coalesce_mesh_emit_indices(&mut self) -> bool {
        let n = self.blocks.len();
        if n == 0 {
            return false;
        }
        let tree = self.dominator_tree();
        let (tin, tout, _post, loop_depth) = self.dfs_and_loop_depths(&tree);
        let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];

        // 1. Find the unique reachable `setMeshOutputCounts` and all reachable `emitIndices`.
        let mut set_counts: Option<(usize, usize, V)> = None;
        let mut emits: Vec<(usize, usize, u32, u32, V, [V; 3])> = Vec::new();
        for &b in &tree.order {
            for (pos, &id) in self.blocks[b].body.iter().enumerate() {
                let Op::Call(f, args) = &self.insts[id as usize].op else {
                    continue;
                };
                match self.funcs[*f as usize].name.as_str() {
                    "dx.op.setMeshOutputCounts"
                        if args.len() == 3 && self.int_k(args[0]) == Some((32, 168)) =>
                    {
                        if set_counts.is_some() {
                            return false;
                        }
                        set_counts = Some((b, pos, args[2]));
                    }
                    "dx.op.emitIndices"
                        if args.len() == 5 && self.int_k(args[0]) == Some((32, 169)) =>
                    {
                        emits.push((b, pos, id, *f, args[1], [args[2], args[3], args[4]]));
                    }
                    _ => {}
                }
            }
        }
        let Some((s_blk, s_pos, np)) = set_counts else {
            return false;
        };
        if emits.len() < 2 || loop_depth[s_blk] != 0 {
            return false;
        }
        let emit_func = emits[0].3;
        let flat = emits[0].4;
        for &(eb, epos, _, ef, eflat, _) in &emits {
            if ef != emit_func || eflat != flat || loop_depth[eb] != 0 {
                return false;
            }
            if eb == s_blk {
                if epos <= s_pos {
                    return false;
                }
            } else if !dominates(s_blk, eb) {
                return false;
            }
        }

        // Verify `np` and `flat` are defined in or dominate `s_blk`.
        let mut def_blk = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_blk[id as usize] = b;
            }
        }
        for v in [np, flat] {
            if let V::Inst(id) = v {
                let db = def_blk[id as usize];
                if db == usize::MAX || !dominates(db, s_blk) {
                    return false;
                }
            }
        }

        // 2. Forward reachability from `s_blk` and immediate post-dominators to virtual `exit`.
        let mut reach_s = vec![false; n];
        let mut stk = vec![s_blk];
        reach_s[s_blk] = true;
        while let Some(b) = stk.pop() {
            let Some(term) = self.blocks[b].term else {
                return false;
            };
            for &s in successors(Some(term)).iter() {
                if s >= n {
                    return false;
                }
                if !reach_s[s] {
                    reach_s[s] = true;
                    stk.push(s);
                }
            }
        }
        let exit = n;
        let mut rev_succ: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        let mut rev_pred: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        for b in 0..n {
            if !reach_s[b] {
                continue;
            }
            match self.blocks[b].term {
                Some(Term::Ret) => {
                    rev_succ[exit].push(b);
                    rev_pred[b].push(exit);
                }
                Some(t) => {
                    for &s in successors(Some(t)).iter() {
                        rev_succ[s].push(b);
                        rev_pred[b].push(s);
                    }
                }
                None => return false,
            }
        }
        if rev_succ[exit].is_empty() {
            return false;
        }
        let mut r_seen = vec![false; n + 1];
        let mut r_post = Vec::new();
        let mut r_stk: Vec<(usize, usize)> = vec![(exit, 0)];
        r_seen[exit] = true;
        while let Some((u, idx)) = r_stk.last_mut() {
            let u = *u;
            if *idx < rev_succ[u].len() {
                let next = rev_succ[u][*idx];
                *idx += 1;
                if !r_seen[next] {
                    r_seen[next] = true;
                    r_stk.push((next, 0));
                }
            } else {
                r_post.push(u);
                r_stk.pop();
            }
        }
        if !r_seen[s_blk] {
            return false;
        }
        for b in 0..n {
            if reach_s[b] && !r_seen[b] {
                return false;
            }
        }
        r_post.reverse();
        let mut r_pos = vec![usize::MAX; n + 1];
        for (i, &u) in r_post.iter().enumerate() {
            r_pos[u] = i;
        }
        let mut ipdom = vec![usize::MAX; n + 1];
        ipdom[exit] = exit;
        let intersect_pdom = |mut a: usize, mut b: usize, ipdom: &[usize]| -> usize {
            while a != b {
                while r_pos[a] > r_pos[b] {
                    a = ipdom[a];
                }
                while r_pos[b] > r_pos[a] {
                    b = ipdom[b];
                }
            }
            a
        };
        let mut pdom_changed = true;
        while pdom_changed {
            pdom_changed = false;
            for &u in r_post.iter().skip(1) {
                let mut new_id = usize::MAX;
                for &p in &rev_pred[u] {
                    if ipdom[p] != usize::MAX {
                        new_id = if new_id == usize::MAX {
                            p
                        } else {
                            intersect_pdom(p, new_id, &ipdom)
                        };
                    }
                }
                if new_id != usize::MAX && ipdom[u] != new_id {
                    ipdom[u] = new_id;
                    pdom_changed = true;
                }
            }
        }

        // 3. Find the earliest post-dominator `m_blk` of `s_blk` with no `emitIndices`
        // reachable after it.
        let mut has_emit = vec![false; n];
        let mut emit_last_val: Vec<Option<[V; 3]>> = vec![None; n];
        for &(eb, _, _, _, _, vals) in &emits {
            has_emit[eb] = true;
            emit_last_val[eb] = Some(vals);
        }
        let mut can_reach_emit_after = vec![false; n];
        let mut q: Vec<usize> = (0..n).filter(|&b| has_emit[b]).collect();
        while let Some(u) = q.pop() {
            for &p in &rev_succ[u] {
                if p < n && !can_reach_emit_after[p] {
                    can_reach_emit_after[p] = true;
                    q.push(p);
                }
            }
        }

        let mut m_blk = None;
        let mut cur = s_blk;
        let mut guard_steps = 0usize;
        while cur != exit && guard_steps <= n {
            guard_steps += 1;
            if dominates(s_blk, cur) && loop_depth[cur] == 0 && !can_reach_emit_after[cur] {
                m_blk = Some(cur);
                break;
            }
            let next = ipdom[cur];
            if next == usize::MAX || next == cur {
                break;
            }
            cur = next;
        }
        let Some(m_blk) = m_blk else {
            return false;
        };

        // 4. Build single-entry (`s_blk`), single-exit (`m_blk`) region and verify
        // reducibility & closedness before mutating any IR.
        let mut in_region = vec![false; n];
        let mut reg_stk = vec![s_blk];
        in_region[s_blk] = true;
        while let Some(b) = reg_stk.pop() {
            if b == m_blk {
                continue;
            }
            for &s in successors(self.blocks[b].term).iter() {
                if !in_region[s] {
                    in_region[s] = true;
                    reg_stk.push(s);
                }
            }
        }
        if !in_region[m_blk] {
            return false;
        }
        for &(eb, ..) in &emits {
            if !in_region[eb] {
                return false;
            }
        }
        // `m_blk` must not reach back into `region`.
        let mut after_m = vec![false; n];
        let mut am_stk: Vec<usize> = successors(self.blocks[m_blk].term).to_vec();
        for &s in &am_stk {
            if s < n {
                after_m[s] = true;
            }
        }
        while let Some(b) = am_stk.pop() {
            if in_region[b] {
                return false;
            }
            for &s in successors(self.blocks[b].term).iter() {
                if s < n && !after_m[s] {
                    after_m[s] = true;
                    am_stk.push(s);
                }
            }
        }

        let mut rpo = vec![usize::MAX; n];
        for (idx, &b) in tree.order.iter().enumerate() {
            rpo[b] = idx;
        }
        let region_order: Vec<usize> = tree
            .order
            .iter()
            .copied()
            .filter(|&b| in_region[b])
            .collect();
        for &b in &region_order {
            if !dominates(s_blk, b) {
                return false;
            }
            if b == s_blk {
                continue;
            }
            if tree.preds[b].is_empty() {
                return false;
            }
            for &p in &tree.preds[b] {
                if !in_region[p] || p == m_blk {
                    return false;
                }
                if rpo[p] >= rpo[b] && !dominates(b, p) {
                    return false;
                }
            }
        }

        // 5. Symbolic SSA threading of `(v0, v1, v2)` initialized to `(0, 0, 0)`.
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Sym {
            Val(V),
            Phi(usize, usize),
        }
        let z = self.i32(0);
        let zero3 = [Sym::Val(z); 3];
        let mut in_state: Vec<[Sym; 3]> = vec![zero3; n];
        let mut out_state: Vec<[Sym; 3]> = vec![zero3; n];
        let mut needed_phis: Vec<(usize, usize)> = Vec::new();
        for &b in &region_order {
            let st = if b == s_blk {
                zero3
            } else {
                let mut cur = [Sym::Val(z); 3];
                for k in 0..3 {
                    let mut first: Option<Sym> = None;
                    let mut differs = false;
                    for &p in &tree.preds[b] {
                        if dominates(b, p) {
                            continue;
                        }
                        let pv = out_state[p][k];
                        match first {
                            None => first = Some(pv),
                            Some(f) if f != pv => {
                                differs = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                    let Some(first) = first else {
                        return false;
                    };
                    if differs {
                        needed_phis.push((b, k));
                        cur[k] = Sym::Phi(b, k);
                    } else {
                        cur[k] = first;
                    }
                }
                cur
            };
            in_state[b] = st;
            out_state[b] = if let Some(vals) = emit_last_val[b] {
                [Sym::Val(vals[0]), Sym::Val(vals[1]), Sym::Val(vals[2])]
            } else {
                st
            };
        }
        // Verify every predecessor (including natural-loop backedges) matches when
        // no phi was created at `(b, k)`.
        for &b in &region_order {
            if b == s_blk {
                continue;
            }
            for k in 0..3 {
                if matches!(in_state[b][k], Sym::Phi(..)) {
                    continue;
                }
                for &p in &tree.preds[b] {
                    if out_state[p][k] != in_state[b][k] {
                        return false;
                    }
                }
            }
        }

        // 6. Materialize phis, remove all original `emitIndices`, and insert one at `m_blk`.
        let i32_ty = self.int(32);
        let mut phi_map: HashMap<(usize, usize), V> = HashMap::with_capacity(needed_phis.len());
        for &(b, k) in &needed_phis {
            let pv = self.phi(b, i32_ty);
            phi_map.insert((b, k), pv);
        }
        let resolve_sym = |s: Sym| -> V {
            match s {
                Sym::Val(v) => v,
                Sym::Phi(b, k) => phi_map[&(b, k)],
            }
        };
        for &(b, k) in &needed_phis {
            let pv = phi_map[&(b, k)];
            let incoming: Vec<(V, usize)> = tree.preds[b]
                .iter()
                .map(|&p| (resolve_sym(out_state[p][k]), p))
                .collect();
            self.set_phi(pv, incoming);
        }

        let final_vals = [
            resolve_sym(out_state[m_blk][0]),
            resolve_sym(out_state[m_blk][1]),
            resolve_sym(out_state[m_blk][2]),
        ];

        let mut is_old_emit = vec![false; self.insts.len()];
        for &(_, _, id, ..) in &emits {
            is_old_emit[id as usize] = true;
        }
        // Compute split position in `m_blk` after deleting any `emitIndices` inside `m_blk`.
        let mut split_idx = 0usize;
        if has_emit[m_blk] {
            let mut non_emit_before = 0usize;
            for &id in &self.blocks[m_blk].body {
                if is_old_emit[id as usize] {
                    split_idx = non_emit_before;
                } else {
                    non_emit_before += 1;
                }
            }
        }
        for &b in &region_order {
            if has_emit[b] {
                self.blocks[b].body.retain(|&id| !is_old_emit[id as usize]);
            }
        }

        let op_emit = self.i32(169);
        let emit_args = vec![op_emit, flat, final_vals[0], final_vals[1], final_vals[2]];
        let always_in_bounds = self.threads.is_some_and(|[tx, ty, tz]| {
            let total = u64::from(tx) * u64::from(ty) * u64::from(tz);
            self.int_k(np).is_some_and(|(_, k)| k >= total)
        });
        if always_in_bounds {
            let TypeDef::Func(ret, _) = self.types[self.funcs[emit_func as usize].ty.0 as usize]
            else {
                unreachable!()
            };
            let eid = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: ret,
                op: Op::Call(emit_func, emit_args),
                flags: 0,
                precise: false,
            });
            self.blocks[m_blk].body.insert(split_idx, eid);
        } else {
            let tail_body = self.blocks[m_blk].body.split_off(split_idx);
            let tail_term = self.blocks[m_blk].term.take();
            let emit_blk = self.new_block();
            let tail_blk = self.new_block();
            let cond = self.cmp(m_blk, pred::IULT, flat, np);
            self.blocks[m_blk].term = Some(Term::CondBr(cond, emit_blk, tail_blk));
            self.call(emit_blk, V::Func(emit_func), emit_args);
            self.blocks[emit_blk].term = Some(Term::Br(tail_blk));
            self.blocks[tail_blk].body = tail_body;
            self.blocks[tail_blk].term = tail_term;
            for &succ in successors(tail_term).iter() {
                for &phi_id in &self.blocks[succ].phis {
                    if let Op::Phi(inc) = &mut self.insts[phi_id as usize].op {
                        for &mut (_, ref mut from) in inc {
                            if *from == m_blk {
                                *from = tail_blk;
                            }
                        }
                    }
                }
            }
        }
        true
    }

    fn wave_rlf_arg(&self, v: V) -> Option<V> {
        let V::Inst(id) = v else { return None };
        let Op::Call(f, args) = &self.insts[id as usize].op else {
            return None;
        };
        if self.funcs[*f as usize]
            .name
            .starts_with("dx.op.waveReadLaneFirst.")
            && args.first().is_some_and(|&op| self.int_k(op) == Some((32, 118)))
        {
            args.get(1).copied()
        } else {
            None
        }
    }

    /// Computes which SSA values are guaranteed wave-uniform across all active lanes.
    fn wave_uniform_set(&self) -> Vec<bool> {
        let mut uni = vec![false; self.insts.len()];
        let tree = (!self.blocks.is_empty()).then(|| self.dominator_tree());
        let mut def_block = vec![usize::MAX; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            for &p in &blk.phis {
                def_block[p as usize] = b;
            }
        }
        let op_uniform = |id: u32, uni: &[bool]| -> bool {
            let is_u = |v: V| match v {
                V::Const(_) | V::Global(_) | V::Func(_) => true,
                V::Inst(i) => uni[i as usize],
            };
            match &self.insts[id as usize].op {
                Op::Bin(_, a, b) | Op::Cmp(_, a, b) => is_u(*a) && is_u(*b),
                Op::Cast(_, v) | Op::Extract(v, _) => is_u(*v),
                Op::Select(c, t, f) => is_u(*c) && is_u(*t) && is_u(*f),
                Op::Phi(incoming) => {
                    let Some(ref tree) = tree else {
                        return false;
                    };
                    let b = def_block[id as usize];
                    if b == usize::MAX || b == 0 || tree.idom[b] == usize::MAX {
                        return false;
                    }
                    if !incoming.iter().all(|&(v, _)| is_u(v)) {
                        return false;
                    }
                    let n_blocks = self.blocks.len();
                    let mut visited = vec![false; n_blocks];
                    let mut can_escape = vec![false; n_blocks];
                    let mut region = Vec::new();
                    let mut stack = Vec::new();
                    for &(_, pred) in incoming {
                        if pred >= n_blocks || tree.idom[pred] == usize::MAX {
                            return false;
                        }
                        let stop = if Self::dominates(&tree.idom, b, pred) {
                            b
                        } else {
                            tree.idom[b]
                        };
                        for &u in &region {
                            visited[u] = false;
                            can_escape[u] = false;
                        }
                        region.clear();
                        stack.clear();
                        stack.push(pred);
                        visited[pred] = true;
                        region.push(pred);
                        while let Some(x) = stack.pop() {
                            if x == stop {
                                continue;
                            }
                            if x == 0 {
                                return false;
                            }
                            for &p in &tree.preds[x] {
                                if !visited[p] {
                                    visited[p] = true;
                                    region.push(p);
                                    stack.push(p);
                                }
                            }
                        }
                        let mut changed_esc = true;
                        while changed_esc {
                            changed_esc = false;
                            for &u in &region {
                                if u == pred || u == stop || can_escape[u] {
                                    continue;
                                }
                                let escapes = successors(self.blocks[u].term).iter().any(|&s| {
                                    !visited[s]
                                        || (stop == b && s == stop)
                                        || (s != pred && s != stop && can_escape[s])
                                });
                                if escapes {
                                    can_escape[u] = true;
                                    changed_esc = true;
                                }
                            }
                        }
                        for &x in &region {
                            let Some(Term::CondBr(c, t, f)) = self.blocks[x].term else {
                                continue;
                            };
                            if is_u(c) {
                                continue;
                            }
                            if x == pred || x == stop {
                                return false;
                            }
                            if !visited[t]
                                || !visited[f]
                                || (stop == b && (t == stop || f == stop))
                                || can_escape[t]
                                || can_escape[f]
                            {
                                return false;
                            }
                        }
                    }
                    true
                }
                Op::Gep(_, base, idx) => is_u(*base) && idx.iter().all(|&v| is_u(v)),
                Op::Load(ptr) => {
                    is_u(*ptr) && {
                        let mut cur = *ptr;
                        for _ in 0..4 {
                            match cur {
                                V::Inst(j) => match &self.insts[j as usize].op {
                                    Op::Gep(_, base, _) | Op::Cast(Cast::Bitcast, base) => cur = *base,
                                    _ => break,
                                },
                                _ => break,
                            }
                        }
                        matches!(cur, V::Global(g) if {
                            let gl = &self.globals[g as usize];
                            gl.init.is_some() && !gl.writable
                        })
                    }
                }
                Op::Call(f, args) => {
                    let Some(func) = self.funcs.get(*f as usize) else {
                        return false;
                    };
                    let name = func.name.as_str();
                    let short = name.strip_prefix("dx.op.").unwrap_or(name);
                    if short.starts_with("groupId.") {
                        true
                    } else if short == "createHandleFromBinding" {
                        args.get(3).is_none_or(|&nu| self.int_k(nu) == Some((1, 0)))
                            && args.get(2).is_none_or(|&idx| is_u(idx))
                    } else if short.starts_with("cbufferLoadLegacy.") {
                        args.get(1).is_some_and(|&h| is_u(h))
                            && args.get(2).is_some_and(|&row| is_u(row))
                    } else if short == "createHandleFromHeap" {
                        args.get(1).is_some_and(|&idx| is_u(idx))
                    } else if short == "annotateHandle" {
                        args.get(1).is_some_and(|&h| is_u(h))
                    } else if short == "getDimensions" {
                        args.get(1).is_some_and(|&h| is_u(h))
                            && args.get(2).is_none_or(|&mip| {
                                matches!(mip, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
                                    || is_u(mip)
                            })
                    } else if short.starts_with("rawBufferLoad.") || short.starts_with("bufferLoad.") {
                        self.raw_srv_key(id, 0).is_some()
                            && args.get(1).is_some_and(|&h| is_u(h))
                            && args.get(2).is_some_and(|&idx| is_u(idx))
                            && args.get(3).is_none_or(|&off| {
                                matches!(
                                    off,
                                    V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef)
                                ) || is_u(off)
                            })
                    } else if short.starts_with("textureLoad.")
                        || short.starts_with("sampleLevel.")
                        || short.starts_with("sampleCmpLevelZero.")
                    {
                        self.tex_srv_key(id, 0).is_some()
                            && args.iter().skip(1).all(|&a| {
                                matches!(a, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
                                    || is_u(a)
                            })
                    } else if short.starts_with("unary.")
                        || short.starts_with("unaryBits.")
                        || short.starts_with("binary.")
                        || short.starts_with("tertiary.")
                        || short.starts_with("isSpecialFloat.")
                        || short == "legacyF16ToF32"
                        || short == "legacyF32ToF16"
                        || short == "fdot2"
                        || short.starts_with("dot")
                    {
                        args.iter().skip(1).all(|&a| is_u(a))
                    } else {
                        false
                    }
                }
                _ => false,
            }
        };
        let mut live_ids: Vec<u32> = Vec::with_capacity(self.insts.len());
        for blk in &self.blocks {
            for &id in blk.phis.iter().chain(&blk.body) {
                live_ids.push(id);
                if matches!(
                    self.insts[id as usize].op,
                    Op::Bin(..)
                        | Op::Cmp(..)
                        | Op::Cast(..)
                        | Op::Extract(..)
                        | Op::Select(..)
                        | Op::Phi(..)
                        | Op::Gep(..)
                        | Op::Load(..)
                        | Op::Call(..)
                ) {
                    uni[id as usize] = true;
                }
            }
        }
        loop {
            let mut changed = false;
            for &id in &live_ids {
                if uni[id as usize] && !op_uniform(id, &uni) {
                    uni[id as usize] = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        uni
    }

    /// Checks that `rlf_v`, after replacing `dx.op.waveReadLaneFirst(118, arg)`
    /// calls inside `hdr` with `arg`, is structurally equal to loop-invariant `inv_v`.
    fn strip_rlf_eq(&self, in_hdr: &[bool], rlf_v: V, inv_v: V, depth: u8) -> bool {
        if depth > 16 {
            return false;
        }
        if let Some(arg) = self.wave_rlf_arg(rlf_v) {
            return self.strip_rlf_eq(in_hdr, arg, inv_v, depth + 1);
        }
        if let (Some(ka), Some(kb)) = (self.int_k(rlf_v), self.int_k(inv_v)) {
            return ka == kb;
        }
        if let V::Inst(ri) = rlf_v
            && !in_hdr[ri as usize]
        {
            return rlf_v == inv_v;
        }
        let (V::Inst(ri), V::Inst(ii)) = (rlf_v, inv_v) else {
            return rlf_v == inv_v;
        };
        if in_hdr[ii as usize] {
            return false;
        }
        match (&self.insts[ri as usize].op, &self.insts[ii as usize].op) {
            (Op::Cast(ca, xa), Op::Cast(cb, xb)) => {
                ca == cb && self.strip_rlf_eq(in_hdr, *xa, *xb, depth + 1)
            }
            (Op::Extract(xa, ia), Op::Extract(xb, ib)) => {
                ia == ib && self.strip_rlf_eq(in_hdr, *xa, *xb, depth + 1)
            }
            (Op::Bin(oa, la, ra), Op::Bin(ob, lb, rb)) if oa == ob => {
                let direct = self.strip_rlf_eq(in_hdr, *la, *lb, depth + 1)
                    && self.strip_rlf_eq(in_hdr, *ra, *rb, depth + 1);
                if direct {
                    return true;
                }
                matches!(oa, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && self.strip_rlf_eq(in_hdr, *la, *rb, depth + 1)
                    && self.strip_rlf_eq(in_hdr, *ra, *lb, depth + 1)
            }
            (Op::Cmp(pa, la, ra), Op::Cmp(pb, lb, rb)) if pa == pb => {
                let direct = self.strip_rlf_eq(in_hdr, *la, *lb, depth + 1)
                    && self.strip_rlf_eq(in_hdr, *ra, *rb, depth + 1);
                if direct {
                    return true;
                }
                matches!(
                    *pa,
                    pred::EQ | pred::NE | pred::OEQ | pred::ONE | pred::UEQ | pred::UNE
                ) && self.strip_rlf_eq(in_hdr, *la, *rb, depth + 1)
                    && self.strip_rlf_eq(in_hdr, *ra, *lb, depth + 1)
            }
            (Op::Select(ca, ta, fa), Op::Select(cb, tb, fb)) => {
                self.strip_rlf_eq(in_hdr, *ca, *cb, depth + 1)
                    && self.strip_rlf_eq(in_hdr, *ta, *tb, depth + 1)
                    && self.strip_rlf_eq(in_hdr, *fa, *fb, depth + 1)
            }
            _ => false,
        }
    }

    fn flatten_bool_and(&self, v: V, out: &mut Vec<V>, depth: u8) {
        if depth < 16
            && let V::Inst(id) = v
            && let Op::Bin(Bin::And, a, b) = self.insts[id as usize].op
        {
            self.flatten_bool_and(a, out, depth + 1);
            self.flatten_bool_and(b, out, depth + 1);
            return;
        }
        out.push(v);
    }

    fn collect_negated_conjuncts(&self, v: V, out: &mut Vec<V>, depth: u8) -> bool {
        if depth > 16 {
            return false;
        }
        let V::Inst(id) = v else { return false };
        match self.insts[id as usize].op {
            Op::Bin(Bin::Xor, a, b) => {
                if self.int_k(b) == Some((1, 1)) {
                    self.flatten_bool_and(a, out, 0);
                    true
                } else if self.int_k(a) == Some((1, 1)) {
                    self.flatten_bool_and(b, out, 0);
                    true
                } else {
                    false
                }
            }
            Op::Select(cond, t, f) if self.int_k(f) == Some((1, 1)) => {
                self.flatten_bool_and(cond, out, 0);
                self.collect_negated_conjuncts(t, out, depth + 1)
            }
            Op::Select(cond, t, f) if self.int_k(t) == Some((1, 1)) => {
                let V::Inst(cid) = cond else { return false };
                let Op::Bin(Bin::Xor, a, b) = self.insts[cid as usize].op else {
                    return false;
                };
                if self.int_k(b) == Some((1, 1)) {
                    self.flatten_bool_and(a, out, 0);
                } else if self.int_k(a) == Some((1, 1)) {
                    self.flatten_bool_and(b, out, 0);
                } else {
                    return false;
                }
                self.collect_negated_conjuncts(f, out, depth + 1)
            }
            Op::Bin(Bin::Or, a, b) => {
                self.collect_negated_conjuncts(a, out, depth + 1)
                    && self.collect_negated_conjuncts(b, out, depth + 1)
            }
            _ => false,
        }
    }

    /// [`FOLD`]: collapses single-block `dx.op.waveReadLaneFirst` waterfall
    /// self-loops (including empty spinloops) whose match payload is loop-invariant
    /// and whose match condition compares `waveReadLaneFirst`-scalarized words
    /// against the lane's own pre-loop words over `>= 64` iterations.
    fn collapse_invariant_wave_waterfalls(&mut self) -> bool {
        let n_blocks = self.blocks.len();
        if n_blocks < 3 {
            return false;
        }
        let effects = self.effects();
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n_blocks];
        for (b, blk) in self.blocks.iter().enumerate() {
            for &s in successors(blk.term).iter() {
                preds[s].push(b);
            }
        }
        let mut uses = vec![0u32; self.insts.len()];
        for blk in &self.blocks {
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), _, _)) = blk.term {
                uses[c as usize] += 1;
            }
        }

        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut any = false;

        for hdr in 1..n_blocks {
            if preds[hdr].len() != 2 {
                continue;
            }
            let pre = if preds[hdr][0] == hdr && preds[hdr][1] != hdr {
                preds[hdr][1]
            } else if preds[hdr][1] == hdr && preds[hdr][0] != hdr {
                preds[hdr][0]
            } else {
                continue;
            };
            if !matches!(self.blocks[pre].term, Some(Term::Br(t)) if t == hdr) {
                continue;
            }
            let Some(Term::CondBr(cond_v, t_blk, f_blk)) = self.blocks[hdr].term else {
                continue;
            };
            let (cont_on_true, exit_b) = if t_blk == hdr && f_blk != hdr {
                (true, f_blk)
            } else if f_blk == hdr && t_blk != hdr {
                (false, t_blk)
            } else {
                continue;
            };
            if self.blocks[hdr].phis.is_empty() {
                continue;
            }

            let effects_ok = self.blocks[hdr].body.iter().all(|&id| {
                match self.class(&effects, id) {
                    Effect::Pure | Effect::Reads => true,
                    Effect::Lanes => self.wave_rlf_arg(V::Inst(id)).is_some(),
                    Effect::Writes => false,
                }
            });
            if !effects_ok {
                continue;
            }

            let mut in_hdr = vec![false; self.insts.len()];
            for &id in self.blocks[hdr].phis.iter().chain(&self.blocks[hdr].body) {
                in_hdr[id as usize] = true;
            }

            let two_arm = |phi_id: u32| -> Option<(V, V)> {
                let Op::Phi(inc) = &self.insts[phi_id as usize].op else {
                    return None;
                };
                if inc.len() != 2 {
                    return None;
                }
                if inc[0].1 == pre && inc[1].1 == hdr {
                    Some((inc[0].0, inc[1].0))
                } else if inc[1].1 == pre && inc[0].1 == hdr {
                    Some((inc[1].0, inc[0].0))
                } else {
                    None
                }
            };

            let mut counter: Option<(u32, u32, u32)> = None;
            let mut acc_phis: Vec<(u32, u32)> = Vec::new();
            let mut match_cond: Option<V> = None;
            let mut phis_ok = true;
            for &phi_id in &self.blocks[hdr].phis {
                let Some((pre_v, back_v)) = two_arm(phi_id) else {
                    phis_ok = false;
                    break;
                };
                if let Some((w, 0)) = self.int_k(pre_v)
                    && let V::Inst(next_id) = back_v
                    && in_hdr[next_id as usize]
                    && let Op::Bin(Bin::Add, a, b) = self.insts[next_id as usize].op
                    && ((a == V::Inst(phi_id) && self.int_k(b) == Some((w, 1)))
                        || (b == V::Inst(phi_id) && self.int_k(a) == Some((w, 1))))
                {
                    if counter.is_some() {
                        phis_ok = false;
                        break;
                    }
                    counter = Some((phi_id, w, next_id));
                    continue;
                }
                let V::Inst(upd_id) = back_v else {
                    phis_ok = false;
                    break;
                };
                let Op::Select(sel_c, _, sel_f) = self.insts[upd_id as usize].op else {
                    phis_ok = false;
                    break;
                };
                if !in_hdr[upd_id as usize] || sel_f != V::Inst(phi_id) {
                    phis_ok = false;
                    break;
                }
                match match_cond {
                    None => match_cond = Some(sel_c),
                    Some(prev_c) if prev_c == sel_c => {}
                    Some(_) => {
                        phis_ok = false;
                        break;
                    }
                }
                acc_phis.push((phi_id, upd_id));
            }
            if !phis_ok {
                continue;
            }
            let Some((i_phi, cnt_w, i_next)) = counter else {
                continue;
            };
            if acc_phis.is_empty() != match_cond.is_none() {
                continue;
            }

            let V::Inst(cond_id) = cond_v else {
                continue;
            };
            let is_bound = |v: V| -> bool {
                let V::Inst(id) = v else { return false };
                let Op::Cmp(p, x, y) = self.insts[id as usize].op else {
                    return false;
                };
                let next_v = V::Inst(i_next);
                if cont_on_true {
                    match (p, x == next_v, y == next_v) {
                        (pred::IULT, true, false) => {
                            self.int_k(y).is_some_and(|(w, k)| w == cnt_w && k >= 64)
                        }
                        (pred::IULE, true, false) => {
                            self.int_k(y).is_some_and(|(w, k)| w == cnt_w && k >= 63)
                        }
                        (pred::IUGT, false, true) => {
                            self.int_k(x).is_some_and(|(w, k)| w == cnt_w && k >= 64)
                        }
                        (pred::IUGE, false, true) => {
                            self.int_k(x).is_some_and(|(w, k)| w == cnt_w && k >= 63)
                        }
                        _ => false,
                    }
                } else {
                    match (p, x == next_v, y == next_v) {
                        (pred::IUGE, true, false) => {
                            self.int_k(y).is_some_and(|(w, k)| w == cnt_w && k >= 64)
                        }
                        (pred::IUGT, true, false) => {
                            self.int_k(y).is_some_and(|(w, k)| w == cnt_w && k >= 63)
                        }
                        (pred::IULE, false, true) => {
                            self.int_k(x).is_some_and(|(w, k)| w == cnt_w && k >= 64)
                        }
                        (pred::IULT, false, true) => {
                            self.int_k(x).is_some_and(|(w, k)| w == cnt_w && k >= 63)
                        }
                        _ => false,
                    }
                }
            };
            let mut conjs = Vec::new();
            let mut branch_ok = false;
            match self.insts[cond_id as usize].op {
                Op::Bin(Bin::And, ca, cb) if cont_on_true => {
                    let no_match = if is_bound(cb) {
                        Some(ca)
                    } else if is_bound(ca) {
                        Some(cb)
                    } else {
                        None
                    };
                    if let (Some(no_match), Some(mc)) = (no_match, match_cond) {
                        self.flatten_bool_and(mc, &mut conjs, 0);
                        let mut neg_conjs = Vec::new();
                        if self.collect_negated_conjuncts(no_match, &mut neg_conjs, 0)
                            && conjs.len() == neg_conjs.len()
                            && conjs.iter().all(|c| neg_conjs.contains(c))
                            && neg_conjs.iter().all(|c| conjs.contains(c))
                        {
                            branch_ok = true;
                        }
                    }
                }
                Op::Bin(Bin::Or, ca, cb) if !cont_on_true => {
                    let pos_match = if is_bound(cb) {
                        Some(ca)
                    } else if is_bound(ca) {
                        Some(cb)
                    } else {
                        None
                    };
                    if let Some(pm) = pos_match {
                        self.flatten_bool_and(pm, &mut conjs, 0);
                        if let Some(mc) = match_cond {
                            let mut mc_conjs = Vec::new();
                            self.flatten_bool_and(mc, &mut mc_conjs, 0);
                            branch_ok = conjs.len() == mc_conjs.len()
                                && conjs.iter().all(|c| mc_conjs.contains(c))
                                && mc_conjs.iter().all(|c| conjs.contains(c));
                        } else {
                            branch_ok = !conjs.is_empty();
                        }
                    }
                }
                _ => {}
            }
            if !branch_ok {
                continue;
            }

            let conjuncts_ok = conjs.iter().all(|&c| {
                let V::Inst(cid) = c else { return false };
                let Op::Cmp(pred::EQ, lhs, rhs) = self.insts[cid as usize].op else {
                    return false;
                };
                let inv_lhs = !matches!(lhs, V::Inst(i) if in_hdr[i as usize]);
                let inv_rhs = !matches!(rhs, V::Inst(i) if in_hdr[i as usize]);
                (inv_rhs && self.strip_rlf_eq(&in_hdr, lhs, rhs, 0))
                    || (inv_lhs && self.strip_rlf_eq(&in_hdr, rhs, lhs, 0))
            });
            if !conjuncts_ok {
                continue;
            }

            if uses[i_phi as usize] != 1
                || acc_phis.iter().any(|&(acc, _)| uses[acc as usize] != 1)
            {
                continue;
            }

            let mut is_upd = vec![false; self.insts.len()];
            let mut roots = Vec::new();
            for &(_, upd_id) in &acc_phis {
                is_upd[upd_id as usize] = true;
                let Op::Select(_, val_m, _) = self.insts[upd_id as usize].op else {
                    unreachable!();
                };
                roots.push(val_m);
            }
            let mut ext_uses = vec![0u32; self.insts.len()];
            for &id in self.blocks[hdr].phis.iter().chain(&self.blocks[hdr].body) {
                ext_uses[id as usize] = uses[id as usize];
            }
            for &id in self.blocks[hdr].phis.iter().chain(&self.blocks[hdr].body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v
                        && in_hdr[u as usize]
                    {
                        ext_uses[u as usize] -= 1;
                    }
                });
            }
            if let Term::CondBr(V::Inst(c), _, _) = self.blocks[hdr].term.unwrap()
                && in_hdr[c as usize]
            {
                ext_uses[c as usize] -= 1;
            }
            if ext_uses[i_phi as usize] != 0
                || ext_uses[i_next as usize] != 0
                || acc_phis.iter().any(|&(acc, _)| ext_uses[acc as usize] != 0)
            {
                continue;
            }
            for &id in &self.blocks[hdr].body {
                if !is_upd[id as usize] && ext_uses[id as usize] > 0 {
                    roots.push(V::Inst(id));
                }
            }

            let global_uni = self.wave_uniform_set();
            let mut hoist_mark = vec![false; self.insts.len()];
            let mut stack = roots;
            let mut payload_ok = true;
            while let Some(v) = stack.pop() {
                let V::Inst(id) = v else { continue };
                if !in_hdr[id as usize] || hoist_mark[id as usize] {
                    continue;
                }
                let divergent_uniform_handle = matches!(
                    &self.insts[id as usize].op,
                    Op::Call(f, args)
                        if self.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                            && args.get(3).is_some_and(|&nu| self.int_k(nu) == Some((1, 0)))
                            && !args.get(1).is_some_and(|&idx| match idx {
                                V::Const(_) | V::Global(_) | V::Func(_) => true,
                                V::Inst(u) => global_uni[u as usize],
                            })
                );
                if matches!(self.insts[id as usize].op, Op::Phi(..))
                    || is_upd[id as usize]
                    || matches!(self.class(&effects, id), Effect::Lanes | Effect::Writes)
                    || divergent_uniform_handle
                {
                    payload_ok = false;
                    break;
                }
                hoist_mark[id as usize] = true;
                for_each_operand(&self.insts[id as usize].op, |op| stack.push(op));
            }
            if !payload_ok {
                continue;
            }

            let hoisted: Vec<u32> = self.blocks[hdr]
                .body
                .iter()
                .copied()
                .filter(|&id| hoist_mark[id as usize])
                .collect();
            self.blocks[pre].body.extend(hoisted);
            for &(_, upd_id) in &acc_phis {
                let Op::Select(_, val_m, _) = self.insts[upd_id as usize].op else {
                    unreachable!();
                };
                repl[upd_id as usize] = Some(val_m);
            }

            self.blocks[pre].term = Some(Term::Br(exit_b));
            for &phi_id in &self.blocks[exit_b].phis {
                if let Op::Phi(inc) = &mut self.insts[phi_id as usize].op {
                    for (_, b) in inc.iter_mut() {
                        if *b == hdr {
                            *b = pre;
                        }
                    }
                }
            }
            self.blocks[hdr].phis.clear();
            self.blocks[hdr].body.clear();
            self.blocks[hdr].term = Some(Term::Ret);
            preds[hdr].clear();
            preds[exit_b].retain(|&p| p != hdr);
            preds[exit_b].push(pre);
            any = true;
        }

        if !any {
            return false;
        }
        for inst in &mut self.insts {
            map_operands(&mut inst.op, |v| resolve(&repl, v));
        }
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        true
    }

    /// Soundly eliminates synthetic `Tag::Counter` loop guards (and makes plain-jump
    /// PS `abort_block` `discard`s unreachable, restoring Early-Z/Hi-Z and driver
    /// SCEV unrolling) whenever a single-back-edge natural loop has a dominating
    /// exit check proving termination strictly below the synthetic iteration limit:
    ///
    /// 1. Monotone bit-clearing / right-shift IVs (`m & (m - 1)`,
    ///    `m & ~(1 << FirstbitLo/Hi(m))`, `LShr(m, k>=1)`, `UDiv(m, k>=2)`) exiting
    ///    on `m == 0` (at most `bits` iterations, e.g. 32 < 128).
    /// 2. Affine IVs (`iv += step` / `iv -= dec`) with constant non-zero step,
    ///    no wraparound before `limit`, and a loop-invariant constant or
    ///    `int_range`-bounded exit check proving `< limit` back-edges (respecting
    ///    exact pre- vs post-increment off-by-one bounds).
    ///
    /// Unbounded or dynamically-bounded loops keep their `Tag::Counter` intact.
    fn eliminate_bounded_loop_counters(&mut self) -> bool {
        if self.blocks.is_empty() || self.loop_counters.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let n = self.blocks.len();
        let mut def_block = vec![usize::MAX; self.insts.len()];
        let mut uses = vec![0u32; self.insts.len()];
        for &b in &tree.order {
            let blk = &self.blocks[b];
            for &id in blk.phis.iter().chain(&blk.body) {
                def_block[id as usize] = b;
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                uses[u as usize] += 1;
            }
        }
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut any = false;
        let yes = self.bool(true);
        let no = self.bool(false);
        let empty_facts = Facts::default();

        for &h in &tree.order {
            let back_preds: Vec<usize> = tree.preds[h]
                .iter()
                .copied()
                .filter(|&p| p < n && Self::dominates(&tree.idom, h, p))
                .collect();
            if back_preds.len() != 1 {
                continue;
            }
            let latch = back_preds[0];
            // Collect natural loop body for `(h, latch)`.
            let mut in_loop = vec![false; n];
            in_loop[h] = true;
            let mut work = Vec::new();
            if latch != h {
                in_loop[latch] = true;
                work.push(latch);
            }
            while let Some(b) = work.pop() {
                for &p in &tree.preds[b] {
                    if p < n && !in_loop[p] {
                        in_loop[p] = true;
                        work.push(p);
                    }
                }
            }
            // Find the synthetic `Tag::Counter` PHI in header `h`.
            let mut found_counter: Option<(u32, u32, u32, u64, bool)> = None;
            for &phi_id in &self.blocks[h].phis {
                if !self.loop_counters.contains(&phi_id) || uses[phi_id as usize] != 1 {
                    continue;
                }
                let Op::Phi(ref inc) = self.insts[phi_id as usize].op else {
                    continue;
                };
                let mut back_v = None;
                let mut entries_zero = !inc.is_empty();
                for &(v, pred_b) in inc {
                    if pred_b == latch {
                        back_v = Some(v);
                    } else if self.int_k(v) != Some((32, 0)) {
                        entries_zero = false;
                    }
                }
                let Some(V::Inst(next_id)) = back_v else {
                    continue;
                };
                if !entries_zero
                    || !self.loop_counters.contains(&next_id)
                    || uses[next_id as usize] != 2
                {
                    continue;
                }
                let is_inc1 = match self.insts[next_id as usize].op {
                    Op::Bin(Bin::Add, a, b) => {
                        (a == V::Inst(phi_id) && self.int_k(b) == Some((32, 1)))
                            || (b == V::Inst(phi_id) && self.int_k(a) == Some((32, 1)))
                    }
                    _ => false,
                };
                if !is_inc1 {
                    continue;
                }
                // Find the unique `Tag::Counter` compare on `next_id` in `latch`.
                for &cid in &self.blocks[latch].body {
                    if !self.loop_counters.contains(&cid) || uses[cid as usize] != 1 {
                        continue;
                    }
                    let Op::Cmp(p, x, y) = self.insts[cid as usize].op else {
                        continue;
                    };
                    if x == V::Inst(next_id)
                        && let Some((32, lim)) = self.int_k(y)
                        && lim >= 2
                        && matches!(p, pred::IULT | pred::IUGE)
                    {
                        found_counter = Some((phi_id, next_id, cid, lim, p == pred::IULT));
                        break;
                    }
                }
                if found_counter.is_some() {
                    break;
                }
            }
            let Some((cnt_phi, _cnt_next, cnt_cmp, limit, is_iult)) = found_counter else {
                continue;
            };
            // Verify `cnt_cmp` is actually guarding the latch back-edge.
            let Some(Term::CondBr(latch_cond, lt, lf)) = self.blocks[latch].term else {
                continue;
            };
            let mut exit_checks: Vec<(V, bool)> = Vec::new();
            let push_conj = |cond: V, want: bool, out: &mut Vec<(V, bool)>| {
                let mut stk = vec![(cond, want)];
                while let Some((cv, w)) = stk.pop() {
                    if let V::Inst(ci) = cv {
                        match self.insts[ci as usize].op {
                            Op::Bin(Bin::And, a, b) if w => {
                                stk.push((a, true));
                                stk.push((b, true));
                                continue;
                            }
                            Op::Bin(Bin::Or, a, b) if !w => {
                                stk.push((a, false));
                                stk.push((b, false));
                                continue;
                            }
                            _ => {}
                        }
                    }
                    out.push((cv, w));
                }
            };
            let latch_uses_cnt = if latch_cond == V::Inst(cnt_cmp) {
                (is_iult && lt == h && !in_loop[lf]) || (!is_iult && lf == h && !in_loop[lt])
            } else if let V::Inst(lci) = latch_cond {
                match self.insts[lci as usize].op {
                    Op::Bin(Bin::And, a, b) if is_iult && lt == h && !in_loop[lf] => {
                        if a == V::Inst(cnt_cmp) {
                            push_conj(b, true, &mut exit_checks);
                            true
                        } else if b == V::Inst(cnt_cmp) {
                            push_conj(a, true, &mut exit_checks);
                            true
                        } else {
                            false
                        }
                    }
                    Op::Bin(Bin::Or, a, b) if !is_iult && lf == h && !in_loop[lt] => {
                        if a == V::Inst(cnt_cmp) {
                            push_conj(b, false, &mut exit_checks);
                            true
                        } else if b == V::Inst(cnt_cmp) {
                            push_conj(a, false, &mut exit_checks);
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            } else {
                false
            };
            if !latch_uses_cnt {
                continue;
            }
            // Collect all other dominating exit checks inside the loop.
            for &eb in &tree.order {
                if !in_loop[eb] || eb == latch || !Self::dominates(&tree.idom, eb, latch) {
                    continue;
                }
                if let Some(Term::CondBr(cond, t, f)) = self.blocks[eb].term {
                    let t_in = t < n && in_loop[t];
                    let f_in = f < n && in_loop[f];
                    if t_in != f_in {
                        push_conj(cond, t_in, &mut exit_checks);
                    }
                }
            }
            if exit_checks.is_empty() {
                continue;
            }
            let invert_int_pred = |p: u8| -> Option<u8> {
                Some(match p {
                    pred::EQ => pred::NE,
                    pred::NE => pred::EQ,
                    pred::IULT => pred::IUGE,
                    pred::IUGE => pred::IULT,
                    pred::IULE => pred::IUGT,
                    pred::IUGT => pred::IULE,
                    pred::SLT => pred::SGE,
                    pred::SGE => pred::SLT,
                    pred::SLE => pred::SGT,
                    pred::SGT => pred::SLE,
                    _ => return None,
                })
            };
            let swap_int_pred = |p: u8| -> u8 {
                match p {
                    pred::IULT => pred::IUGT,
                    pred::IULE => pred::IUGE,
                    pred::IUGT => pred::IULT,
                    pred::IUGE => pred::IULE,
                    pred::SLT => pred::SGT,
                    pred::SLE => pred::SGE,
                    pred::SGT => pred::SLT,
                    pred::SGE => pred::SLE,
                    other => other,
                }
            };
            let is_inv = |v: V| -> bool {
                match v {
                    V::Inst(id) => {
                        let db = def_block[id as usize];
                        db < n && !in_loop[db]
                    }
                    _ => true,
                }
            };
            let is_nonzero_check = |target: V, cond: V, want: bool| -> bool {
                let V::Inst(ci) = cond else { return false };
                let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op else {
                    return false;
                };
                let Some(eff) = (if want { Some(p) } else { invert_int_pred(p) }) else {
                    return false;
                };
                let (x, k, np) = if self.int_k(rhs).is_some_and(|(_, v)| v == 0) {
                    (lhs, 0u64, eff)
                } else if self.int_k(lhs).is_some_and(|(_, v)| v == 0) {
                    (rhs, 0u64, swap_int_pred(eff))
                } else {
                    return false;
                };
                x == target && k == 0 && matches!(np, pred::NE | pred::IUGT)
            };

            let mut proved = false;
            for &iv in &self.blocks[h].phis {
                if iv == cnt_phi {
                    continue;
                }
                let Some(bits) = self.int_bits(self.insts[iv as usize].ty) else {
                    continue;
                };
                if bits != 32 && bits != 64 {
                    continue;
                }
                let Op::Phi(ref inc) = self.insts[iv as usize].op else {
                    continue;
                };
                let mut back_v = None;
                let mut entry_v: Option<V> = None;
                let mut same_entry = !inc.is_empty();
                for &(v, pred_b) in inc {
                    if pred_b == latch {
                        back_v = Some(v);
                    } else {
                        match entry_v {
                            None => entry_v = Some(v),
                            Some(e) if e == v => {}
                            Some(_) => same_entry = false,
                        }
                    }
                }
                let Some(V::Inst(iv_next_id)) = back_v else {
                    continue;
                };
                // Pattern A: Monotone bit-clearing or right-shift IV exiting on `iv == 0`.
                let is_bit_clear = match self.insts[iv_next_id as usize].op {
                    Op::Bin(Bin::LShr, a, sh) => {
                        a == V::Inst(iv) && self.int_k(sh).is_some_and(|(w, k)| w == bits && k >= 1 && k < u64::from(bits))
                    }
                    Op::Bin(Bin::UDiv, a, d) => {
                        a == V::Inst(iv) && self.int_k(d).is_some_and(|(w, k)| w == bits && k >= 2)
                    }
                    Op::Bin(Bin::And, a, b) => {
                        let other = if a == V::Inst(iv) {
                            Some(b)
                        } else if b == V::Inst(iv) {
                            Some(a)
                        } else {
                            None
                        };
                        other.is_some_and(|ov| {
                            let V::Inst(oi) = ov else { return false };
                            let all_ones = mask(bits);
                            match self.insts[oi as usize].op {
                                // `m & (m - 1)` or `m & (m + -1)`
                                Op::Bin(Bin::Add, x, y) => {
                                    (x == V::Inst(iv) && self.int_k(y) == Some((bits, all_ones)))
                                        || (y == V::Inst(iv) && self.int_k(x) == Some((bits, all_ones)))
                                }
                                Op::Bin(Bin::Sub, x, y) => {
                                    x == V::Inst(iv) && self.int_k(y) == Some((bits, 1))
                                }
                                // `m & ~(1 << FirstbitLo/Hi(m))`
                                Op::Bin(Bin::Xor, x, y) => {
                                    let bit_sh = if self.int_k(y) == Some((bits, all_ones)) {
                                        Some(x)
                                    } else if self.int_k(x) == Some((bits, all_ones)) {
                                        Some(y)
                                    } else {
                                        None
                                    };
                                    bit_sh.is_some_and(|sv| {
                                        let V::Inst(si) = sv else { return false };
                                        let Op::Bin(Bin::Shl, one_v, pos_v) = self.insts[si as usize].op else {
                                            return false;
                                        };
                                        if self.int_k(one_v) != Some((bits, 1)) {
                                            return false;
                                        }
                                        let V::Inst(pi) = pos_v else { return false };
                                        matches!(
                                            &self.insts[pi as usize].op,
                                            Op::Call(_, args)
                                                if args.len() == 2
                                                    && args[1] == V::Inst(iv)
                                                    && self
                                                        .int_k(args[0])
                                                        .is_some_and(|(_, c)| c == 32 || c == 33)
                                        )
                                    })
                                }
                                _ => false,
                            }
                        })
                    }
                    _ => false,
                };
                if is_bit_clear {
                    for &(cond, want) in &exit_checks {
                        if (is_nonzero_check(V::Inst(iv_next_id), cond, want) && limit >= u64::from(bits))
                            || (is_nonzero_check(V::Inst(iv), cond, want) && limit > u64::from(bits))
                        {
                            proved = true;
                            break;
                        }
                    }
                    if proved {
                        break;
                    }
                }
                // Pattern B: Affine 32-bit IV with constant step and loop-invariant bound.
                if bits != 32 || !same_entry {
                    continue;
                }
                let Some(init_v) = entry_v else {
                    continue;
                };
                let step_i64: Option<i64> = match self.insts[iv_next_id as usize].op {
                    Op::Bin(Bin::Add, a, b) => {
                        if a == V::Inst(iv) {
                            self.int_k(b).map(|(_, k)| i64::from(k as u32 as i32))
                        } else if b == V::Inst(iv) {
                            self.int_k(a).map(|(_, k)| i64::from(k as u32 as i32))
                        } else {
                            None
                        }
                    }
                    Op::Bin(Bin::Sub, a, b) if a == V::Inst(iv) => {
                        self.int_k(b).map(|(_, k)| -i64::from(k as u32 as i32))
                    }
                    _ => None,
                };
                let Some(step) = step_i64.filter(|&s| s != 0) else {
                    continue;
                };
                for &(cond, want) in &exit_checks {
                    let V::Inst(ci) = cond else { continue };
                    let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op else {
                        continue;
                    };
                    let Some(eff) = (if want { Some(p) } else { invert_int_pred(p) }) else {
                        continue;
                    };
                    let (is_post, bound_v, np) = if lhs == V::Inst(iv) && is_inv(rhs) {
                        (false, rhs, eff)
                    } else if rhs == V::Inst(iv) && is_inv(lhs) {
                        (false, lhs, swap_int_pred(eff))
                    } else if lhs == V::Inst(iv_next_id) && is_inv(rhs) {
                        (true, rhs, eff)
                    } else if rhs == V::Inst(iv_next_id) && is_inv(lhs) {
                        (true, lhs, swap_int_pred(eff))
                    } else {
                        continue;
                    };
                    let fits = |iters: u64| if is_post { iters <= limit } else { iters < limit };
                    if step > 0 {
                        let st = step as u64;
                        let Some((32, init)) = self.int_k(init_v) else {
                            continue;
                        };
                        match np {
                            pred::IULT | pred::IULE => {
                                if u128::from(init) + u128::from(limit) * u128::from(st)
                                    > u128::from(u32::MAX)
                                {
                                    continue;
                                }
                                let Some((_, rb)) = self.int_range(bound_v, &empty_facts) else {
                                    continue;
                                };
                                let excl = if np == pred::IULE { rb.max + 1 } else { rb.max };
                                let iters = if excl <= init { 0 } else { (excl - init).div_ceil(st) };
                                if fits(iters) {
                                    proved = true;
                                    break;
                                }
                            }
                            pred::NE => {
                                if u128::from(init) + u128::from(limit) * u128::from(st)
                                    > u128::from(u32::MAX)
                                {
                                    continue;
                                }
                                if let Some((32, bk)) = self.int_k(bound_v)
                                    && bk >= init
                                    && (bk - init).is_multiple_of(st)
                                {
                                    let iters = (bk - init) / st;
                                    if fits(iters) {
                                        proved = true;
                                        break;
                                    }
                                }
                            }
                            pred::SLT | pred::SLE => {
                                let s_init = i64::from(init as u32 as i32);
                                if s_init + (limit as i64) * step > i64::from(i32::MAX) {
                                    continue;
                                }
                                let sb_max = if let Some((32, bk)) = self.int_k(bound_v) {
                                    Some(i64::from(bk as u32 as i32))
                                } else if let Some((_, rb)) = self.int_range(bound_v, &empty_facts)
                                    && rb.max < (1u64 << 31)
                                {
                                    Some(rb.max as i64)
                                } else {
                                    None
                                };
                                if let Some(sb) = sb_max {
                                    let excl = if np == pred::SLE { sb + 1 } else { sb };
                                    let iters = if excl <= s_init {
                                        0
                                    } else {
                                        ((excl - s_init) as u64).div_ceil(st)
                                    };
                                    if fits(iters) {
                                        proved = true;
                                        break;
                                    }
                                }
                            }
                            _ => {}
                        }
                    } else {
                        // Counting down: `step < 0`, `dec = (-step) as u64 > 0`.
                        let dec = (-step) as u64;
                        if !is_inv(init_v) {
                            continue;
                        }
                        let Some((_, ri)) = self.int_range(init_v, &empty_facts) else {
                            continue;
                        };
                        let Some((32, bk)) = self.int_k(bound_v) else {
                            continue;
                        };
                        match np {
                            pred::IUGT if dec == 1 || bk >= dec - 1 => {
                                let iters = if ri.max <= bk { 0 } else { (ri.max - bk).div_ceil(dec) };
                                if fits(iters) {
                                    proved = true;
                                    break;
                                }
                            }
                            pred::IUGE if bk >= dec => {
                                let iters = if ri.max < bk { 0 } else { (ri.max - bk + 1).div_ceil(dec) };
                                if fits(iters) {
                                    proved = true;
                                    break;
                                }
                            }
                            pred::NE if dec == 1 && bk == 0 => {
                                if fits(ri.max) {
                                    proved = true;
                                    break;
                                }
                            }
                            pred::SGT | pred::SGE if ri.max < (1u64 << 31) => {
                                let sbk = i64::from(bk as u32 as i32);
                                if sbk >= 0 && dec <= i32::MAX as u64 {
                                    let diff = if np == pred::SGE {
                                        (ri.max as i64) - sbk + 1
                                    } else {
                                        (ri.max as i64) - sbk
                                    };
                                    let iters = if diff <= 0 { 0 } else { (diff as u64).div_ceil(dec) };
                                    if fits(iters) {
                                        proved = true;
                                        break;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if proved {
                    break;
                }
            }
            if proved {
                repl[cnt_cmp as usize] = Some(if is_iult { yes } else { no });
                any = true;
            }
        }
        if !any {
            return false;
        }
        for inst in &mut self.insts {
            map_operands(&mut inst.op, |v| resolve(&repl, v));
        }
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        true
    }

    /// Whether any reachable instruction reads input signature element `sig_id`
    /// (`loadInput`, `evalSnapped`, `evalSampleIndex`, `evalCentroid`, `getAttributeAtVertex`).
    pub fn uses_input(&self, sig_id: u32) -> bool {
        let reached = self.reached();
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in &blk.body {
                if let Op::Call(_, args) = &self.insts[id as usize].op
                    && args.len() >= 2
                    && let Some((_, code)) = self.int_k(args[0])
                    && matches!(code, 4 | 87 | 88 | 89 | 137)
                    && self.int_k(args[1]) == Some((32, u64::from(sig_id)))
                {
                    return true;
                }
            }
        }
        false
    }

    /// Whether any reachable instruction calls `dx.op.getAttributeAtVertex` (opcode 137).
    pub fn uses_get_attribute_at_vertex(&self) -> bool {
        let reached = self.reached();
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in &blk.body {
                if let Op::Call(_, args) = &self.insts[id as usize].op
                    && let Some((_, 137)) = args.first().and_then(|&a| self.int_k(a))
                {
                    return true;
                }
            }
        }
        false
    }

    /// See [`Usage`]: over the blocks reached from the entry.
    pub fn usage(&self) -> Usage {
        let mut u = Usage::default();
        let reached = self.reached();
        let wide = |ty: Ty| self.types[ty.0 as usize] == TypeDef::Int(64);
        let low16 = |ty: Ty| matches!(self.types[ty.0 as usize], TypeDef::Half | TypeDef::Int(16));
        // The first field of a handle's annotation: its kind, with the UAV
        // bit; the second: the component type and count.
        let annotation = |h: V| -> Option<(i64, i64)> {
            let V::Inst(a) = h else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            if self.funcs[*f as usize].name != "dx.op.annotateHandle" {
                return None;
            }
            let V::Const(props) = *args.get(2)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
                return None;
            };
            match (
                &self.consts[fields[0] as usize].1,
                &self.consts[fields[1] as usize].1,
            ) {
                (Const::Int(kind), Const::Int(components)) => Some((*kind, *components)),
                _ => None,
            }
        };
        for (_, blk) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &i in blk.phis.iter().chain(&blk.body) {
                let inst = &self.insts[i as usize];
                u.int64 |= wide(inst.ty);
                u.low_precision |= low16(inst.ty);
                for_each_operand(&inst.op, |v| {
                    let t = self.type_of(v);
                    u.int64 |= wide(t);
                    u.low_precision |= low16(t);
                });
                let Op::Call(f, args) = &inst.op else {
                    continue;
                };
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                if name.starts_with("wave") || name.starts_with("quad") {
                    u.wave_ops = true;
                } else if name == "createHandleFromHeap" {
                    match args.get(2).and_then(|&s| self.int_k(s)) {
                        Some((_, 0)) => u.heap_views = true,
                        _ => u.heap_samplers = true,
                    }
                } else if name == "annotateHandle" {
                    u.rovs |= annotation(V::Inst(i)).is_some_and(|(kind, _)| kind & 0x2000 != 0);
                } else if name.starts_with("atomic") && name.ends_with(".i64") {
                    u.atomic64 = true;
                } else if name == "allocateRayQuery" || name.starts_with("rayQuery_") {
                    u.raytracing_tier_1_1 = true;
                } else if name.starts_with("textureLoad") || name.starts_with("bufferLoad") {
                    u.typed_uav_loads |= args.get(1).and_then(|&h| annotation(h)).is_none_or(
                        |(kind, components)| kind & 0x1000 != 0 && components >> 8 & 0xff > 1,
                    );
                }
            }
        }
        u
    }

    /// A constant table no remaining load reads leaves the module (the
    /// validator refuses an internal declaration nothing uses). Shared
    /// memory stays declared whether it is read or not.
    fn drop_unused_tables(&mut self) {
        let mut used: Vec<bool> = self.globals.iter().map(|g| g.init.is_none()).collect();
        if used.iter().all(|&u| u) {
            return;
        }
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Global(g) = v {
                        used[g as usize] = true;
                    }
                });
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Global(g)) = md {
                used[*g as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.globals.retain(|_| {
            old += 1;
            used[old - 1]
        });
        let renumber = |v: V| match v {
            V::Global(g) if used[g as usize] => V::Global(new[g as usize]),
            v => v,
        };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, renumber);
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, v) = md {
                *v = renumber(*v);
            }
        }
    }

    /// Declarations no remaining call names leave the module (the validator
    /// refuses an external function nothing uses); the others keep their
    /// order, so `main` stays function 0.
    fn drop_unused_functions(&mut self) {
        let mut used: Vec<bool> = self.funcs.iter().map(|f| f.body).collect();
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                if let Op::Call(f, _) = self.insts[i as usize].op {
                    used[f as usize] = true;
                }
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                used[*f as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.funcs.retain(|_| {
            old += 1;
            used[old - 1]
        });
        self.func_ids = self
            .funcs
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.clone(), i as u32))
            .collect();
        // Instructions that left their block keep a stale number: nothing
        // reads them again. Only remap instructions still in blocks so
        // repeated rounds never index `used` with an out-of-range id from
        // an earlier dead call.
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                if let Op::Call(f, _) = &mut self.insts[i as usize].op {
                    *f = new[*f as usize];
                }
            }
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                *f = new[*f as usize];
            }
        }
    }

}

thread_local! {
    /// Legacy products whose tests the clean-up dropped, on this thread (tests).
    pub static LEGACY_DROPPED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether `dx.op` `code` reads memory or constants (its result's fields are
/// data, [`Module::finite_data`]).
fn reads_data(code: u64) -> bool {
    matches!(code, 59 | 60..=66 | 68 | 73 | 74 | 116 | 139)
}

#[path = "opt_passes.rs"]
mod opt_passes;

#[cfg(test)]
#[path = "opt_tests.rs"]
mod tests;
