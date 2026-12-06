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
    Attr, Bin, Cast, Const, Func, Inst, MdDef, Module, Op, Term, Ty, TypeDef, V, for_each_operand,
    pred, successors,
};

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
/// The passes over the module.
pub const MODULE: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | DOM_LOADS;
/// Every pass.
pub const ALL: u32 = MODULE | FIRST | WIDE;
/// The established passes (`63`). [`WIDE`] (`127`) and [`DOM_LOADS`] (`191`)
/// can be opted into separately via `VICTORY_SHADER_OPT`.
pub const DEFAULT: u32 = ALL & !(WIDE | DOM_LOADS);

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
/// it, each block's immediate dominator, and each block's children in the
/// dominator tree.
struct Tree {
    order: Vec<usize>,
    idom: Vec<usize>,
    children: Vec<Vec<usize>>,
    /// Per block: the reached blocks that branch to it, once per edge.
    preds: Vec<Vec<usize>>,
}

fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    if a == b {
        return true;
    }
    if idom.get(b).copied().unwrap_or(usize::MAX) == usize::MAX {
        return false;
    }
    while b != 0 {
        b = idom[b];
        if b == a {
            return true;
        }
    }
    a == 0
}

fn dom_lca(idom: &[usize], depth: &[usize], mut a: usize, mut b: usize) -> usize {
    while depth[a] > depth[b] {
        a = idom[a];
    }
    while depth[b] > depth[a] {
        b = idom[b];
    }
    while a != b {
        a = idom[a];
        b = idom[b];
    }
    a
}

/// Pure, trap-free integer index expression tree for hoisting repeated
/// uniform `createHandleFromHeap` + `annotateHandle` pairs to their dominator LCA.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum PureIdx {
    Leaf(V),
    Bin(u8, u32, Box<PureIdx>, Box<PureIdx>),
    Cast(u8, u32, Box<PureIdx>),
    UMin(u32, u32, V, Box<PureIdx>, Box<PureIdx>),
}

impl PureIdx {
    fn leaves_dominate(&self, idom: &[usize], def_block: &[usize], lca: usize) -> bool {
        match self {
            PureIdx::Leaf(V::Inst(i)) => {
                let db = def_block.get(*i as usize).copied().unwrap_or(usize::MAX);
                db != usize::MAX && dominates(idom, db, lca)
            }
            PureIdx::Leaf(_) => true,
            PureIdx::Bin(_, _, a, b) | PureIdx::UMin(_, _, _, a, b) => {
                a.leaves_dominate(idom, def_block, lca) && b.leaves_dominate(idom, def_block, lca)
            }
            PureIdx::Cast(_, _, x) => x.leaves_dominate(idom, def_block, lca),
        }
    }

    fn has_wave_leaf(&self, insts: &[Inst], funcs: &[Func]) -> bool {
        match self {
            PureIdx::Leaf(V::Inst(i)) => matches!(
                insts[*i as usize].op,
                Op::Call(f, _)
                    if funcs[f as usize].name.starts_with("dx.op.wave")
                        || funcs[f as usize].name.starts_with("dx.op.quad")
            ),
            PureIdx::Leaf(_) => false,
            PureIdx::Bin(_, _, a, b) | PureIdx::UMin(_, _, _, a, b) => {
                a.has_wave_leaf(insts, funcs) || b.has_wave_leaf(insts, funcs)
            }
            PureIdx::Cast(_, _, x) => x.has_wave_leaf(insts, funcs),
        }
    }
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

/// Largest finite `f32` <= `x`, clamping positive subnormals down to `0.0`
/// for GPU FTZ soundness. Returns `None` if `x` is non-finite or outside
/// `[f32::MIN, f32::MAX]`.
fn f64_to_f32_floor(x: f64) -> Option<f32> {
    if !x.is_finite() || x < f64::from(f32::MIN) || x > f64::from(f32::MAX) {
        return None;
    }
    let mut f = x as f32;
    if !f.is_finite() {
        return None;
    }
    if f64::from(f) > x {
        f = f.next_down();
        if !f.is_finite() {
            return None;
        }
    }
    if (0.0..f32::MIN_POSITIVE).contains(&f) {
        f = 0.0;
    }
    Some(f)
}

/// Smallest finite `f32` >= `x`, clamping negative subnormals up to `0.0`
/// for GPU FTZ soundness. Returns `None` if `x` is non-finite or outside
/// `[f32::MIN, f32::MAX]`.
fn f64_to_f32_ceil(x: f64) -> Option<f32> {
    if !x.is_finite() || x < f64::from(f32::MIN) || x > f64::from(f32::MAX) {
        return None;
    }
    let mut f = x as f32;
    if !f.is_finite() {
        return None;
    }
    if f64::from(f) < x {
        f = f.next_up();
        if !f.is_finite() {
            return None;
        }
    }
    if f > -f32::MIN_POSITIVE && f <= 0.0 {
        f = 0.0;
    }
    Some(f)
}

/// Largest finite `f32` whose exact integer value is `<= limit`.
fn max_f32_le_u64(limit: u64) -> f32 {
    let mut f = limit as f32;
    while !f.is_finite() || (f as u128) > u128::from(limit) {
        f = f.next_down();
    }
    f
}

/// Smallest finite `f32` whose exact value is `>= val`.
fn u64_to_f32_ceil(val: u64) -> f32 {
    let mut f = val as f32;
    if (f as u128) < u128::from(val) {
        f = f.next_up();
    }
    f
}

/// Widens `f` upward by `ulps` ULPs (FTZ-safe for negative subnormals).
fn pad_ulp_up(mut f: f32, ulps: u32) -> Option<f32> {
    for _ in 0..ulps {
        f = f.next_up();
        if !f.is_finite() {
            return None;
        }
    }
    if f < 0.0 && f > -f32::MIN_POSITIVE {
        f = 0.0;
    }
    Some(f)
}

/// Widens `f` downward by `ulps` ULPs (FTZ-safe for positive subnormals).
fn pad_ulp_down(mut f: f32, ulps: u32, nonneg: bool) -> Option<f32> {
    for _ in 0..ulps {
        if nonneg && f <= 0.0 {
            return Some(0.0);
        }
        f = f.next_down();
        if !f.is_finite() {
            return None;
        }
    }
    if nonneg && f < 0.0 {
        f = 0.0;
    }
    if f > 0.0 && f < f32::MIN_POSITIVE {
        f = 0.0;
    }
    Some(f)
}

/// Decodes a finite IEEE-754 binary16 bit pattern to an FTZ-safe `f32` interval
/// (`None` for NaN/Inf). Subnormals return `[0, mag]` or `[-mag, 0]` to stay
/// sound whether or not binary16 subnormals flush to zero.
fn f16_to_f32_interval(bits: u16) -> Option<(f32, f32)> {
    let exp = (bits >> 10) & 0x1F;
    if exp == 0x1F {
        return None;
    }
    let neg = (bits & 0x8000) != 0;
    let frac = u32::from(bits & 0x03FF);
    if exp == 0 {
        if frac == 0 {
            return Some((0.0, 0.0));
        }
        let mag = (frac as f32) * f32::from_bits(0x3380_0000);
        return Some(if neg { (-mag, 0.0) } else { (0.0, mag) });
    }
    let mag = f32::from_bits(((u32::from(exp) + 112) << 23) | (frac << 13));
    let f = if neg { -mag } else { mag };
    Some((f, f))
}

/// Sound unsigned upper bound and may-be-one bitmask for an integer value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntRange {
    max: u64,
    may_one: u64,
}

impl IntRange {
    fn new(bits: u32, max: u64, may_one: u64) -> Self {
        let m = mask(bits);
        let max = max.min(m);
        let mut may_one = may_one & m & next_pow2_m1(max);
        let max = max.min(may_one);
        may_one &= next_pow2_m1(max);
        Self { max, may_one }
    }

    fn top(bits: u32) -> Self {
        let m = mask(bits);
        Self { max: m, may_one: m }
    }

    fn exact(bits: u32, k: u64) -> Self {
        let k = k & mask(bits);
        Self { max: k, may_one: k }
    }

    fn clamp_max(self, bits: u32, cap: u64) -> Self {
        Self::new(bits, self.max.min(cap), self.may_one)
    }

    fn join(bits: u32, a: Self, b: Self) -> Self {
        Self::new(bits, a.max.max(b.max), a.may_one | b.may_one)
    }
}

/// What holds in the block being walked: values that are a known bit there,
/// comparisons (by their operands) with a known outcome, unsigned upper
/// bounds on integer instructions, and proven loop induction-variable ranges.
#[derive(Default)]
struct Facts {
    bits: HashMap<V, bool>,
    compares: HashMap<(u8, V, V), bool>,
    max_u: HashMap<V, u64>,
    loop_ivs: HashMap<V, IntRange>,
}

/// The facts a block added, to forget when its part of the tree is done.
#[derive(Default)]
struct Learned {
    bits: Vec<V>,
    compares: Vec<(u8, V, V)>,
    max_u: Vec<(V, Option<u64>)>,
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
        // A shader cannot write a constant buffer or resize a resource.
        Some(Attr::ReadOnly)
            if name.starts_with("cbufferLoadLegacy") || name.starts_with("getDimensions") =>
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
            for _ in 0..4 {
                // (What is finite is looked at again once a round has joined
                // the values it made the same.)
                self.nonfinite_cache = None;
                let mut changed = self.merge(passes);
                if passes & FOLD != 0 {
                    changed |= self.prune();
                    changed |= self.simplify_cfg();
                }
                if !changed {
                    break;
                }
            }
        }
        if passes & REUSE != 0 && self.hoist_heap_handles() {
            self.nonfinite_cache = None;
            if passes & (FOLD | REUSE | FACTS | LOADS | DOM_LOADS) != 0 {
                self.merge(passes);
            }
        }
        if passes & DEAD != 0 {
            self.drop_dead();
            if passes & FOLD != 0 && self.simplify_cfg() {
                self.drop_dead();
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

    /// Collects integer comparison facts `(eff_pred, lhs, rhs)` implied when
    /// boolean `v` evaluates to `holds`.
    fn collect_cond_cmps(&self, v: V, holds: bool, out: &mut Vec<(u8, V, V)>, depth: u32) {
        let V::Inst(i) = v else { return };
        if depth == 0 {
            return;
        }
        match self.insts[i as usize].op {
            Op::Bin(Bin::And, a, b) if holds => {
                self.collect_cond_cmps(a, true, out, depth - 1);
                self.collect_cond_cmps(b, true, out, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.collect_cond_cmps(a, false, out, depth - 1);
                self.collect_cond_cmps(b, false, out, depth - 1);
            }
            Op::Bin(Bin::Xor, a, b) => {
                let (x, k) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((1, k))) => (a, k),
                    (Some((1, k)), None) => (b, k),
                    _ => return,
                };
                self.collect_cond_cmps(x, holds != (k != 0), out, depth - 1);
            }
            Op::Cmp(p, a, b) if (pred::EQ..=pred::SLE).contains(&p) => {
                let ep = if holds { p } else { opposite(p) };
                out.push((ep, a, b));
            }
            _ => {}
        }
    }

    /// Proves sound unsigned ranges and low-bit alignment for simple single-latch
    /// monotonic loop induction variables (`phi = [init, pre], [phi + step, latch]`).
    fn find_loop_iv_ranges(&self, tree: &Tree) -> HashMap<V, IntRange> {
        let mut out = HashMap::new();
        for &h in &tree.order {
            if self.blocks[h].phis.is_empty() {
                continue;
            }
            let mut latches = Vec::new();
            for &p in &tree.preds[h] {
                if dominates(&tree.idom, h, p) && !latches.contains(&p) {
                    latches.push(p);
                }
            }
            if latches.len() != 1 {
                continue;
            }
            let latch = latches[0];
            let Some(Term::CondBr(cond, t, f)) = self.blocks[latch].term else {
                continue;
            };
            let cont_holds = if t == h && f != h {
                true
            } else if f == h && t != h {
                false
            } else {
                continue;
            };
            let mut cmps = Vec::new();
            self.collect_cond_cmps(cond, cont_holds, &mut cmps, 8);
            if cmps.is_empty() {
                continue;
            }
            for &pid in &self.blocks[h].phis {
                let phi_v = V::Inst(pid);
                let Some(bits) = self.int_bits(self.insts[pid as usize].ty) else {
                    continue;
                };
                if !(2..=64).contains(&bits) {
                    continue;
                }
                let Op::Phi(incoming) = &self.insts[pid as usize].op else {
                    continue;
                };
                let mut step_v: Option<V> = None;
                let mut init_min = u64::MAX;
                let mut init_max = 0u64;
                let mut init_or = 0u64;
                let mut has_init = false;
                let mut ok = true;
                for &(val, from) in incoming {
                    if from == latch {
                        match step_v {
                            None => step_v = Some(val),
                            Some(prev) if prev != val => {
                                ok = false;
                                break;
                            }
                            _ => {}
                        }
                    } else if let Some((_, k)) = self.int_k(val) {
                        has_init = true;
                        init_min = init_min.min(k);
                        init_max = init_max.max(k);
                        init_or |= k;
                    } else {
                        ok = false;
                        break;
                    }
                }
                let Some(step_v) = step_v.filter(|_| ok && has_init) else {
                    continue;
                };
                let V::Inst(si) = step_v else {
                    continue;
                };
                let Op::Bin(Bin::Add, a, b) = self.insts[si as usize].op else {
                    continue;
                };
                let step_k = match (a == phi_v, b == phi_v) {
                    (true, false) => self.int_k(b).map(|(_, k)| k),
                    (false, true) => self.int_k(a).map(|(_, k)| k),
                    _ => None,
                };
                let Some(step) = step_k.filter(|&s| s > 0) else {
                    continue;
                };
                let m = mask(bits);
                let exact_init = init_min == init_max;
                let tz = (init_or | step).trailing_zeros();
                let align_mask = low_zero_mask(bits, tz);
                let mut best: Option<IntRange> = None;
                for &(ep, lhs, rhs) in &cmps {
                    let norm = if let (V::Inst(_), Some((_, k))) = (lhs, self.int_k(rhs)) {
                        Some((lhs, ep, k))
                    } else if let (Some((_, k)), V::Inst(_)) = (self.int_k(lhs), rhs) {
                        Some((rhs, swap_int_pred(ep), k))
                    } else {
                        None
                    };
                    let Some((target, np, limit)) = norm else {
                        continue;
                    };
                    let cand_max = if target == step_v {
                        match np {
                            pred::NE
                                if exact_init
                                    && limit > init_min
                                    && limit <= m
                                    && (limit - init_min).is_multiple_of(step) =>
                            {
                                Some(limit - step)
                            }
                            pred::IULT | pred::IULE => {
                                let cap = if np == pred::IULT {
                                    limit.checked_sub(1)
                                } else {
                                    Some(limit)
                                };
                                cap.filter(|&c| {
                                    init_max <= c
                                        && u128::from(c) + u128::from(step) <= u128::from(m)
                                })
                            }
                            _ => None,
                        }
                    } else if target == phi_v {
                        match np {
                            pred::IULT | pred::IULE => {
                                let gcap = if np == pred::IULT {
                                    limit.checked_sub(1)
                                } else {
                                    Some(limit)
                                };
                                gcap.and_then(|c| {
                                    let top = u128::from(c) + u128::from(step);
                                    (top <= u128::from(m)).then(|| init_max.max(top as u64))
                                })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(max_val) = cand_max {
                        let r = IntRange::new(bits, max_val, align_mask);
                        best = Some(match best {
                            None => r,
                            Some(cur) => {
                                IntRange::new(bits, cur.max.min(r.max), cur.may_one & r.may_one)
                            }
                        });
                    }
                }
                if let Some(r) = best {
                    out.insert(phi_v, r);
                }
            }
        }
        out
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
            Op::Bin(Bin::And, a, b) if holds => {
                self.learn(a, true, facts, learned, depth - 1);
                self.learn(b, true, facts, learned, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.learn(a, false, facts, learned, depth - 1);
                self.learn(b, false, facts, learned, depth - 1);
            }
            Op::Bin(Bin::Xor, a, b) => {
                let (x, k) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((1, k))) => (a, k),
                    (Some((1, k)), None) => (b, k),
                    _ => return,
                };
                self.learn(x, holds != (k != 0), facts, learned, depth - 1);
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
                        let nonneg_pair = || {
                            bits > 1
                                && k < (1u64 << (bits - 1))
                                && self
                                    .int_range(x, facts)
                                    .is_some_and(|(_, r)| r.max < (1u64 << (bits - 1)))
                        };
                        let cap = match np {
                            pred::IULT => k.checked_sub(1),
                            pred::IULE | pred::EQ => Some(k),
                            pred::SLT if nonneg_pair() => k.checked_sub(1),
                            pred::SLE if nonneg_pair() => Some(k),
                            _ => None,
                        };
                        if let Some(cap) = cap
                            && facts.max_u.get(&x).is_none_or(|&old| cap < old)
                        {
                            let prev = facts.max_u.insert(x, cap);
                            learned.max_u.push((x, prev));
                        }
                    }
                }
            }
            _ => {}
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
        // (A power that overflows, or might with rounding, is no bound.)
        let held = |b: f32| (b < 126.0).then_some(b);
        match &self.insts[i as usize].op {
            Op::Cast(Cast::UiToFp | Cast::SiToFp, _) => Some(32.0),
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
                let k = self.float_k(*b).filter(|k| k.is_finite() && *k != 0.0)?;
                held(of(*a)? - k.abs().log2().floor() + 1.0)
            }
            Op::Select(_, a, b) => Some(of(*a)?.max(of(*b)?)),
            Op::Call(_, args) => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    // Saturated, a fraction, a cosine or sine (of a number).
                    (7, [_]) => Some(0.0),
                    (6, [x]) => of(*x),
                    (22 | 12 | 13, [x]) => of(*x).map(|_| 0.0),
                    (21, [x]) => of(*x)
                        .and_then(|e| (e <= 6.0).then(|| 2.0f32.powf(e).ceil().max(0.0) + 1.0))
                        .or_else(|| {
                            self.non_nan_upper_bound(*x, 8)
                                .filter(|&hi| hi <= 64.0)
                                .map(|hi| {
                                    let b = hi.ceil().max(0.0);
                                    if hi.fract() == 0.0 { b } else { b + 1.0 }
                                })
                        }),
                    (24, [x]) => {
                        let e = of(*x)?;
                        self.exact_nonneg(*x, depth, joins).then(|| (e * 0.5).ceil())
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
                    (7, [_]) => true,
                    (6 | 22, [x]) => self.bounded_in(*x, depth, joins).is_some(),
                    (21, [x]) => self.bounded_in(*x, depth, joins).is_some_and(|e| e <= 6.0),
                    (24, [x]) => self.bounded_in(*x, depth, joins).is_some() && self.exact_nonneg(*x, depth, joins),
                    (35, [a, b]) => {
                        (self.exact_nonneg(*a, depth, joins) && self.bounded_in(*b, depth, joins).is_some())
                            || (self.exact_nonneg(*b, depth, joins) && self.bounded_in(*a, depth, joins).is_some())
                    }
                    (36, [a, b]) => self.exact_nonneg(*a, depth, joins) && self.exact_nonneg(*b, depth, joins),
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

    /// A legacy product's select ([`Module::legacy`]),
    /// `select(a == 0 || b == 0, 0, a * b)`, now that every join is known:
    /// the product where both factors are finite, a test of `a` alone where
    /// `a` is (if `a` is 0 the product is 0 whatever `b` is; if not, `a * b`
    /// is the legacy product, an infinity or no number of `b` included), and
    /// likewise of `b`. Finite is [`Module::bounded_late`], and with
    /// [`Module::finite_reads`] also [`Module::finite_data`].
    fn legacy_product(&mut self, i: u32, changed: &mut bool) -> Option<V> {
        let Op::Select(cond, zero, m) = self.insts[i as usize].op else { return None };
        if self.float_k(zero) != Some(0.0) {
            return None;
        }
        let V::Inst(mi) = m else { return None };
        let Op::Bin(Bin::Mul, a, b) = self.insts[mi as usize].op else { return None };
        let test_of = |s: &Self, c: V, x: V| match c {
            V::Inst(ci) => matches!(s.insts[ci as usize].op,
                Op::Cmp(p, y, k) if p == pred::OEQ && y == x && s.float_k(k) == Some(0.0)),
            _ => false,
        };
        // (Only the form the lowering makes, or one test left of it.)
        let (ta, tb) = match cond {
            V::Inst(ci) => match self.insts[ci as usize].op {
                Op::Bin(Bin::Or, x, y) if test_of(self, x, a) && test_of(self, y, b) => (Some(x), Some(y)),
                _ if test_of(self, cond, a) => (Some(cond), None),
                _ if test_of(self, cond, b) => (None, Some(cond)),
                _ => return None,
            },
            _ => return None,
        };
        if self.strip(a) == self.strip(b) {
            LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
            let fm = self.fast_math;
            if fm != 0 {
                self.set_flags(m, fm);
            }
            return Some(m);
        }
        if self.finite_reads && self.nonfinite_cache.is_none() {
            self.nonfinite_cache = Some(self.nonfinite());
        }
        let nf = self.nonfinite_cache.as_deref().unwrap_or(&[]);
        let finite = |x: V| self.bounded_late(x) || self.finite_reads && self.finite_data(x, nf);
        let nonzero = |x: V| {
            self.float_k(x).is_some_and(|k| k != 0.0 && k.is_finite())
                || (self.finite_reads
                    && (self.floor(x, nf).is_some_and(|f| f > 0.0)
                        || self.ceiling(x, nf).is_some_and(|c| c < 0.0)))
        };
        let (fa, fb) = (finite(a), finite(b));
        let need_a = !fb && !nonzero(a);
        let need_b = !fa && !nonzero(b);
        if !need_a && !need_b {
            LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
            let fm = self.fast_math;
            if fm != 0 {
                self.set_flags(m, fm);
            }
            return Some(m);
        }
        let keep = match (need_a, need_b, ta, tb) {
            (true, false, Some(t), Some(_)) => t,
            (false, true, Some(_), Some(t)) => t,
            _ => return None,
        };
        self.insts[i as usize].op = Op::Select(keep, zero, m);
        *changed = true;
        None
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

    /// Per instruction: whether its value may be an infinity or no number in
    /// [`Module::finite_data`]'s sense. Taken to be finite at first, then
    /// marked where an operand or the operation itself may not be, until
    /// nothing changes (so a loop's join stays finite only if each step is).
    /// Joins must be complete.
    pub fn nonfinite(&self) -> Vec<bool> {
        let mut nf = vec![false; self.insts.len()];
        loop {
            let mut changed = false;
            for i in 0..self.insts.len() {
                if !nf[i] && self.may_be_nonfinite(i, &nf) {
                    nf[i] = true;
                    changed = true;
                }
            }
            if !changed {
                return nf;
            }
        }
    }

    fn may_be_nonfinite(&self, i: usize, nf: &[bool]) -> bool {
        let inst = &self.insts[i];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let half = matches!(self.types[inst.ty.0 as usize], TypeDef::Half);
        let bad = |x: V| !self.finite_data(x, nf);
        match &inst.op {
            Op::Cast(Cast::Bitcast | Cast::FpExt, x) => bad(*x),
            // Narrowing `f32 -> half` can overflow finite inputs `|x| >= 65520`
            // to `+-Inf`, so stay conservative.
            Op::Cast(Cast::FpTrunc, _) => true,
            // Integers made from floats or other integers, and floats from
            // integers.
            Op::Cast(_, _) => false,
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if half => bad(*a) || bad(*b),
            Op::Bin(_, _, _) if half => true,
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) if float => {
                // (A quotient by a normal non-zero constant, or by a value
                // kept strictly away from 0 / FTZ subnormals, of a finite number.)
                let by = self
                    .float_k(*b)
                    .is_some_and(|k| k.is_finite() && k.abs() >= f32::MIN_POSITIVE)
                    || self.floor(*b, nf).is_some_and(|f| f >= f32::MIN_POSITIVE)
                    || self
                        .ceiling(*b, nf)
                        .is_some_and(|c| c <= -f32::MIN_POSITIVE);
                !by || bad(*a)
            }
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if float => bad(*a) || bad(*b),
            Op::Bin(_, _, _) if float => true,
            // A sign or magnitude taken with a mask keeps an infinity, and 16-bit
            // pack/unpack shifts preserve the nonfinite status of packed halves.
            Op::Bin(Bin::And | Bin::Or | Bin::Xor, a, b) => match (self.int_k(*a), self.int_k(*b)) {
                (_, Some(_)) => bad(*a),
                (Some(_), _) => bad(*b),
                _ => bad(*a) || bad(*b),
            },
            Op::Bin(Bin::LShr | Bin::Shl, a, sh)
                if self.int_k(*sh).is_some_and(|(_, k)| k == 16) =>
            {
                bad(*a)
            }
            // Other integer arithmetic: the bits of a number it computes.
            Op::Bin(_, _, _) => false,
            // A legacy product of a component and the reciprocal length of
            // its vector (a normalisation): the length is 0 only where every
            // component is (no underflow), and then the product is 0.
            Op::Select(_, _, m) if self.legacy.contains(&(i as u32)) && self.normalised(*m, nf) => false,
            Op::Select(cond, a, b) => {
                let (ba, bb) = (bad(*a), bad(*b));
                !((!ba && !bb)
                    || (ba && !bb && self.select_branch_guarded(*cond, true, *a, nf))
                    || (!ba && bb && self.select_branch_guarded(*cond, false, *b, nf)))
            }
            Op::Phi(incoming) => incoming.is_empty() || incoming.iter().any(|&(x, _)| bad(x)),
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
                    // gives 0), and so is a clamp between two constants.
                    (7, [_]) => false,
                    (35 | 36, [_, _]) if self.bounded(V::Inst(i as u32), 2).is_some() => false,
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
                        let ok = float
                            && (self.bounded_in(*x, 6, true).is_some_and(|e| e <= 6.0)
                                || self.non_nan_upper_bound(*x, 8).is_some_and(|hi| hi <= 64.0)
                                || (self.finite_data(*x, nf)
                                    && self.ceiling(*x, nf).is_some_and(|hi| hi <= 64.0))
                                || self.pow_exp_finite(*x, nf));
                        !ok
                    }
                    (24, [x]) => !float || !self.floor(*x, nf).is_some_and(|f| f >= 0.0),
                    (23 | 25, [x]) => !float || !self.floor(*x, nf).is_some_and(|f| f > 0.0),
                    // A 16-bit float made and widened again (the 16-bit
                    // arithmetic): check binary16 Inf/NaN bit patterns and
                    // constant overflow explicitly.
                    (130, [x]) => {
                        self.float_k(*x)
                            .is_some_and(|k| !k.is_finite() || k.abs() >= 65520.0)
                            || bad(*x)
                    }
                    (131, [x]) => match self.int_k(*x) {
                        Some((_, bits)) => (bits & 0x7C00) == 0x7C00,
                        None => bad(*x),
                    },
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
                    V::Global(g) => {
                        let gl = &self.globals[g as usize];
                        !(gl.space == 3 || (gl.init.is_some() && !gl.writable))
                    }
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
        // Direct `log2(base)` with `base` in `[0, 1]` has `log2(base) in [-inf, 0]`.
        if let Some(base) = log2_of(x)
            && check_base(base)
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

    /// `m` is `c × rsqrt(s)` with `c` finite and `s` a sum of squares of
    /// finite values, `c²` among them, OR `c × (1.0 / s)` with `s` a sum of
    /// non-negative finite terms including `c` or `c²`.
    fn normalised(&self, m: V, nf: &[bool]) -> bool {
        let V::Inst(mi) = m else { return false };
        let Op::Bin(Bin::Mul, p, q) = self.insts[mi as usize].op else { return false };
        let rsqrt_of = |x: V| match x {
            V::Inst(j) => match &self.insts[j as usize].op {
                Op::Call(_, args) if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 25) => Some(args[1]),
                _ => None,
            },
            _ => None,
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
            if !self.finite_data(c, nf) {
                return false;
            }
            let mut squares = Vec::new();
            let base = self.strip_sign(c);
            return self.sum_of_squares(s, nf, &mut squares, 8)
                && (squares.contains(&self.strip(c)) || squares.contains(&base));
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

    /// Checks whether `cond` being `taken` guarantees that `branch_val`
    /// (typically a guarded division `a / d`, `rsqrt(d)`, `sqrt(d)`, or
    /// `log2(d)`) is finite.
    fn select_branch_guarded(&self, cond: V, taken: bool, branch_val: V, nf: &[bool]) -> bool {
        let V::Inst(ci) = cond else { return false };
        let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op else { return false };
        if p > pred::TRUE {
            return false;
        }
        // Extract `(var, kind)` guaranteed on `var` when `cond == taken`:
        // kind: 0 = strictly positive (`> 0`), 1 = non-negative (`>= 0`), 2 = non-zero (`!= 0`).
        let eff_p = if taken { p } else { p ^ 0x0F };
        // Normalize `k cmp x` -> `x swapped_cmp k`.
        let (var, k, p_norm) = if let Some(k) = self.float_k(rhs) {
            (lhs, k, eff_p)
        } else if let Some(k) = self.float_k(lhs) {
            // Swap GT (2) <-> LT (4).
            let sw = (eff_p & 9) | ((eff_p & 2) << 1) | ((eff_p & 4) >> 1);
            (rhs, k, sw)
        } else {
            return false;
        };
        if !k.is_finite() {
            return false;
        }
        // Check ordered predicates (bit 3 clear => NaN does not satisfy `p_norm`).
        let ordered = (p_norm & 8) == 0;
        let gt = (p_norm & 2) != 0;
        let lt = (p_norm & 4) != 0;
        let eq = (p_norm & 1) != 0;
        let pos = ordered && gt && !lt && ((!eq && k >= 0.0) || (eq && k > 0.0));
        let nonneg = pos || (ordered && gt && !lt && eq && k == 0.0);
        let neg = ordered && lt && !gt && ((!eq && k <= 0.0) || (eq && k < 0.0));
        let nonzero = pos || neg || (ordered && gt && lt && !eq && k == 0.0);
        if !nonzero && !nonneg {
            return false;
        }
        let guarded_var = self.strip(var);
        let V::Inst(bi) = self.strip(branch_val) else { return false };
        match &self.insts[bi as usize].op {
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b)
                if matches!(self.types[self.insts[bi as usize].ty.0 as usize], TypeDef::Float) =>
            {
                nonzero && self.strip(*b) == guarded_var && self.finite_data(*a, nf)
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return false;
                };
                match (code, &args[1..]) {
                    (23 | 25, [x]) => pos && self.strip(*x) == guarded_var && self.finite_data(*x, nf),
                    (24, [x]) => nonneg && self.strip(*x) == guarded_var && self.finite_data(*x, nf),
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
    fn strip(&self, mut v: V) -> V {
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
        if let Some(k) = self.float_k(s) {
            return k.is_finite() && k >= 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = self.strip(s) else { return false };
        let square = |u: V, out: &mut Vec<V>| {
            out.push(self.strip(u));
            self.finite_data(u, nf)
        };
        match &self.insts[i as usize].op {
            Op::Bin(Bin::Mul, a, b) if self.strip(*a) == self.strip(*b) => square(*a, out),
            Op::Bin(Bin::Add, a, b) => {
                self.sum_of_squares(*a, nf, out, depth) && self.sum_of_squares(*b, nf, out, depth)
            }
            Op::Call(_, args)
                if args.len() == 4 && self.int_k(args[0]).is_some_and(|k| k.1 == 46) && self.strip(args[1]) == self.strip(args[2]) =>
            {
                square(args[1], out) && self.sum_of_squares(args[3], nf, out, depth)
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
            Op::Cast(Cast::FpExt, x)
                if float
                    && matches!(self.types[self.type_of(*x).0 as usize], TypeDef::Half)
                    && finite(*x) =>
            {
                Some(65504.0)
            }
            Op::Cast(Cast::UiToFp, x) if float => self
                .int_bits(self.type_of(*x))
                .filter(|&b| b <= 64)
                .map(|b| u64_to_f32_ceil(mask(b))),
            Op::Cast(Cast::SiToFp, x) if float => self
                .int_bits(self.type_of(*x))
                .filter(|&b| (1..=64).contains(&b))
                .map(|b| u64_to_f32_ceil(((1u128 << (b - 1)) - 1) as u64)),
            Op::Bin(Bin::Add, a, b) if float => {
                f64_to_f32_ceil(f64::from(hi(*a)?) + f64::from(hi(*b)?))
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                f64_to_f32_ceil(f64::from(hi(*a)?) - f64::from(lo(*b)?))
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                let (la, ha, lb, hb) = (lo(*a), hi(*a), lo(*b), hi(*b));
                if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, ha, lb, hb) {
                    let (la, ha, lb, hb) =
                        (f64::from(la), f64::from(ha), f64::from(lb), f64::from(hb));
                    let p = (la * lb).max(la * hb).max(ha * lb).max(ha * hb);
                    return f64_to_f32_ceil(p);
                }
                if let (Some(ha), Some(lb)) = (ha, lb)
                    && ha <= 0.0
                    && lb >= 0.0
                    && finite(*a)
                    && finite(*b)
                {
                    return Some(0.0);
                }
                if let (Some(la), Some(hb)) = (la, hb)
                    && la >= 0.0
                    && hb <= 0.0
                    && finite(*a)
                    && finite(*b)
                {
                    return Some(0.0);
                }
                None
            }
            Op::Select(_, a, b) if float => Some(hi(*a)?.max(hi(*b)?)),
            Op::Phi(incoming)
                if float
                    && !incoming.is_empty()
                    && !incoming.iter().any(|&(x, _)| x == V::Inst(i)) =>
            {
                let mut best = f32::NEG_INFINITY;
                for &(x, _) in incoming {
                    best = best.max(hi(x)?);
                }
                best.is_finite().then_some(best)
            }
            Op::Call(f, args) if float && self.funcs[*f as usize].name.starts_with("dx.op.") => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (36, [a, b]) => match (hi(*a), hi(*b)) {
                        (Some(ha), Some(hb)) => Some(ha.min(hb)),
                        (Some(ha), None) if finite(*b) => Some(ha),
                        (None, Some(hb)) if finite(*a) => Some(hb),
                        _ => None,
                    },
                    (35, [a, b]) => Some(hi(*a)?.max(hi(*b)?)),
                    (6, [x]) => Some(lo(*x)?.abs().max(hi(*x)?.abs())),
                    (7, [_]) => Some(1.0),
                    (12 | 13, [x]) => finite(*x).then_some(1.0),
                    (21, [x]) => {
                        let hx = hi(*x).or_else(|| self.non_nan_upper_bound(*x, 8))?;
                        if !(hx <= 127.0 && finite(v)) {
                            return None;
                        }
                        let top = f64_to_f32_ceil(2.0f64.powf(f64::from(hx)))?;
                        if hx.fract() == 0.0 {
                            Some(top)
                        } else {
                            pad_ulp_up(top, 4)
                        }
                    }
                    (22, [x]) => finite(*x).then_some(1.0),
                    (23, [x]) => {
                        let hx = hi(*x)?;
                        if !(hx > 0.0 && lo(*x).is_some_and(|l| l >= f32::MIN_POSITIVE)) {
                            return None;
                        }
                        let top = f64_to_f32_ceil(f64::from(hx).log2())?;
                        if hx.to_bits() & 0x007F_FFFF == 0 {
                            Some(top)
                        } else {
                            pad_ulp_up(top, 4)
                        }
                    }
                    (24, [x]) => {
                        let hx = hi(*x)?;
                        if !(hx >= 0.0 && lo(*x).is_some_and(|l| l >= 0.0)) {
                            return None;
                        }
                        let top = f64_to_f32_ceil(f64::from(hx).sqrt())?;
                        if hx == 0.0 || hx == 1.0 {
                            Some(top)
                        } else {
                            pad_ulp_up(top, 1)
                        }
                    }
                    (25, [x]) => {
                        let lx = lo(*x)?;
                        if !(lx > 0.0 && finite(v)) {
                            return None;
                        }
                        let top = f64_to_f32_ceil(1.0 / f64::from(lx).sqrt())?;
                        pad_ulp_up(top, 2)
                    }
                    (26, [x]) => Some(hi(*x)?.round_ties_even()),
                    (27, [x]) => Some(hi(*x)?.floor()),
                    (28, [x]) => Some(hi(*x)?.ceil()),
                    (29, [x]) => Some(hi(*x)?.trunc()),
                    (131, [x]) => {
                        if let Some((_, bits)) = self.int_k(*x) {
                            f16_to_f32_interval(bits as u16).map(|(_, hi)| hi)
                        } else {
                            finite(v).then_some(65504.0)
                        }
                    }
                    (46, [a, b, c]) => {
                        let hc = f64::from(hi(*c)?);
                        let (la, ha, lb, hb) = (
                            f64::from(lo(*a)?),
                            f64::from(hi(*a)?),
                            f64::from(lo(*b)?),
                            f64::from(hi(*b)?),
                        );
                        let prod_hi =
                            f64_to_f32_ceil((la * lb).max(la * hb).max(ha * lb).max(ha * hb))?;
                        f64_to_f32_ceil(f64::from(prod_hi) + hc)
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
            Op::Cast(Cast::FpExt, x)
                if float
                    && matches!(self.types[self.type_of(*x).0 as usize], TypeDef::Half)
                    && finite(*x) =>
            {
                Some(-65504.0)
            }
            Op::Cast(Cast::UiToFp, _) if float => Some(0.0),
            Op::Cast(Cast::SiToFp, x) if float => self
                .int_bits(self.type_of(*x))
                .filter(|&b| (1..=64).contains(&b))
                .and_then(|b| f64_to_f32_floor((-(1i128 << (b - 1))) as f64)),
            Op::Bin(Bin::Add, a, b) if float => {
                f64_to_f32_floor(f64::from(of(*a)?) + f64::from(of(*b)?))
            }
            Op::Bin(Bin::Sub, a, b) if float => {
                let hi_b = self.ceiling_in(*b, nf, depth)?;
                f64_to_f32_floor(f64::from(of(*a)?) - f64::from(hi_b))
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
                        && let Some(sq) = f64_to_f32_floor(f64::from(fa) * f64::from(fa))
                    {
                        return Some(sq);
                    }
                    return Some(0.0);
                }
                let (la, lb) = (of(*a), of(*b));
                if let (Some(fa), Some(fb)) = (la, lb)
                    && fa >= 0.0
                    && fb >= 0.0
                    && finite(*a)
                    && finite(*b)
                {
                    return f64_to_f32_floor(f64::from(fa) * f64::from(fb));
                }
                if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, hi(*a), lb, hi(*b)) {
                    let (la, ha, lb, hb) =
                        (f64::from(la), f64::from(ha), f64::from(lb), f64::from(hb));
                    let p = (la * lb).min(la * hb).min(ha * lb).min(ha * hb);
                    return f64_to_f32_floor(p);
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
                    && k >= f32::MIN_POSITIVE
                {
                    let q = f64_to_f32_floor(f64::from(fa) / f64::from(k))?;
                    let ulps = if k.to_bits() & 0x007F_FFFF == 0 || q <= 0.0 {
                        0
                    } else if (inst.flags & 0x10) != 0 {
                        3
                    } else {
                        1
                    };
                    return pad_ulp_down(q, ulps, true);
                }
                if of(*b).is_some_and(|fb| fb >= f32::MIN_POSITIVE) {
                    // Float division `a / b` can underflow to `0.0` even when
                    // `a > 0` and `b` is finite, so only `>= 0.0` is sound.
                    Some(0.0)
                } else {
                    None
                }
            }
            Op::Select(_, a, b) if float => Some(of(*a)?.min(of(*b)?)),
            Op::Phi(incoming)
                if float
                    && !incoming.is_empty()
                    && !incoming.iter().any(|&(x, _)| x == V::Inst(i)) =>
            {
                let mut best = f32::INFINITY;
                for &(x, _) in incoming {
                    best = best.min(of(x)?);
                }
                best.is_finite().then_some(best)
            }
            Op::Call(f, args) if float && self.funcs[*f as usize].name.starts_with("dx.op.") => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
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
                        if !finite(v) {
                            return None;
                        }
                        if let Some(lo) = of(*x)
                            && lo >= -126.0
                            && let Some(raw) = f64_to_f32_floor(2.0f64.powf(f64::from(lo)))
                        {
                            let padded = if lo.fract() == 0.0 {
                                Some(raw)
                            } else {
                                pad_ulp_down(raw, 4, true)
                            };
                            return Some(padded.unwrap_or(0.0));
                        }
                        Some(0.0)
                    }
                    (25, [_]) => finite(v).then_some(f32::MIN_POSITIVE),
                    (24, [x]) => finite(v).then(|| {
                        of(*x)
                            .filter(|&f| f >= 0.0)
                            .and_then(|f| {
                                let raw = f64_to_f32_floor(f64::from(f).sqrt())?;
                                if f == 0.0 || f == 1.0 {
                                    Some(raw)
                                } else {
                                    pad_ulp_down(raw, 1, true)
                                }
                            })
                            .unwrap_or(0.0)
                    }),
                    (26, [x]) => Some(of(*x)?.round_ties_even()),
                    (27, [x]) => Some(of(*x)?.floor()),
                    (28, [x]) => Some(of(*x)?.ceil()),
                    (29, [x]) => Some(of(*x)?.trunc()),
                    (131, [x]) => {
                        if let Some((_, bits)) = self.int_k(*x) {
                            f16_to_f32_interval(bits as u16).map(|(lo, _)| lo)
                        } else {
                            finite(v).then_some(-65504.0)
                        }
                    }
                    (46, [a, b, c]) => {
                        let fc = of(*c)?;
                        let fcd = f64::from(fc);
                        if self.strip(*a) == self.strip(*b) {
                            if !finite(*a) {
                                return None;
                            }
                            if let Some(fa) = of(*a)
                                && fa > 0.0
                                && let Some(sq) = f64_to_f32_floor(f64::from(fa) * f64::from(fa))
                                && let Some(lo) = f64_to_f32_floor(f64::from(sq) + fcd)
                            {
                                return Some(lo);
                            }
                            return Some(fc);
                        }
                        let (la, lb) = (of(*a), of(*b));
                        if let (Some(fa), Some(fb)) = (la, lb)
                            && fa >= 0.0
                            && fb >= 0.0
                            && finite(*a)
                            && finite(*b)
                        {
                            let prod_lo = f64_to_f32_floor(f64::from(fa) * f64::from(fb))?;
                            return f64_to_f32_floor(f64::from(prod_lo) + fcd);
                        }
                        if let (Some(la), Some(ha), Some(lb), Some(hb)) = (la, hi(*a), lb, hi(*b)) {
                            let (la, ha, lb, hb) =
                                (f64::from(la), f64::from(ha), f64::from(lb), f64::from(hb));
                            let prod_lo =
                                f64_to_f32_floor((la * lb).min(la * hb).min(ha * lb).min(ha * hb))?;
                            return f64_to_f32_floor(f64::from(prod_lo) + fcd);
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Exact non-NaN upper bound `hi` (`v` is guaranteed not NaN and `<= hi`,
    /// though possibly `-Inf`, for all IEEE-754 inputs regardless of `finite_reads`).
    fn non_nan_upper_bound(&self, v: V, depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        let depth = depth.checked_sub(1)?;
        let V::Inst(i) = self.strip(v) else {
            return self.float_k(self.strip(v)).filter(|k| k.is_finite());
        };
        let inst = &self.insts[i as usize];
        if !matches!(self.types[inst.ty.0 as usize], TypeDef::Float) {
            return None;
        }
        match &inst.op {
            Op::Cast(Cast::UiToFp, x) => self
                .int_bits(self.type_of(*x))
                .filter(|&b| b <= 64)
                .map(|b| u64_to_f32_ceil(mask(b))),
            Op::Cast(Cast::SiToFp, x) => self
                .int_bits(self.type_of(*x))
                .filter(|&b| (1..=64).contains(&b))
                .map(|b| u64_to_f32_ceil(((1u128 << (b - 1)) - 1) as u64)),
            Op::Bin(Bin::Add, a, b) => {
                // `[-inf, ha] + [-inf, hb]`: never `(+inf) + (-inf)`, so never NaN.
                let ha = self.non_nan_upper_bound(*a, depth)?;
                let hb = self.non_nan_upper_bound(*b, depth)?;
                f64_to_f32_ceil(f64::from(ha) + f64::from(hb))
            }
            Op::Bin(Bin::Sub, a, b) => {
                // `[-inf, ha] - [lb, +inf]`: never `inf - inf`, so never NaN.
                let ha = self.non_nan_upper_bound(*a, depth)?;
                let lb = self.non_nan_lower_bound(*b, depth)?;
                f64_to_f32_ceil(f64::from(ha) - f64::from(lb))
            }
            Op::Select(_, a, b) => Some(
                self.non_nan_upper_bound(*a, depth)?
                    .max(self.non_nan_upper_bound(*b, depth)?),
            ),
            Op::Call(f, args) if self.funcs[*f as usize].name.starts_with("dx.op.") => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (7, [_]) => Some(1.0),
                    (36, [a, b]) => {
                        // DXIL `FMin` is IEEE `minNum`: if either operand is non-NaN and `<= h`,
                        // the result is non-NaN and `<= h` even if the other is NaN or `+Inf`.
                        match (
                            self.non_nan_upper_bound(*a, depth),
                            self.non_nan_upper_bound(*b, depth),
                        ) {
                            (Some(ha), Some(hb)) => Some(ha.min(hb)),
                            (Some(ha), None) => Some(ha),
                            (None, Some(hb)) => Some(hb),
                            (None, None) => None,
                        }
                    }
                    (35, [a, b]) => Some(
                        self.non_nan_upper_bound(*a, depth)?
                            .max(self.non_nan_upper_bound(*b, depth)?),
                    ),
                    (26, [x]) => Some(self.non_nan_upper_bound(*x, depth)?.round_ties_even()),
                    (27, [x]) => Some(self.non_nan_upper_bound(*x, depth)?.floor()),
                    (28, [x]) => Some(self.non_nan_upper_bound(*x, depth)?.ceil()),
                    (29, [x]) => Some(self.non_nan_upper_bound(*x, depth)?.trunc()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Exact non-NaN lower bound `lo` (`v` is guaranteed not NaN and `>= lo`,
    /// though possibly `+Inf`, for all IEEE-754 inputs regardless of `finite_reads`).
    fn non_nan_lower_bound(&self, v: V, depth: u32) -> Option<f32> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some(k);
        }
        let depth = depth.checked_sub(1)?;
        let V::Inst(i) = self.strip(v) else {
            return self.float_k(self.strip(v)).filter(|k| k.is_finite());
        };
        let inst = &self.insts[i as usize];
        if !matches!(self.types[inst.ty.0 as usize], TypeDef::Float) {
            return None;
        }
        match &inst.op {
            Op::Cast(Cast::UiToFp, _) => Some(0.0),
            Op::Cast(Cast::SiToFp, x) => self
                .int_bits(self.type_of(*x))
                .filter(|&b| (1..=64).contains(&b))
                .and_then(|b| f64_to_f32_floor((-(1i128 << (b - 1))) as f64)),
            Op::Bin(Bin::Add, a, b) => {
                // `[la, +inf] + [lb, +inf]`: never `(+inf) + (-inf)`, so never NaN.
                let la = self.non_nan_lower_bound(*a, depth)?;
                let lb = self.non_nan_lower_bound(*b, depth)?;
                f64_to_f32_floor(f64::from(la) + f64::from(lb))
            }
            Op::Bin(Bin::Sub, a, b) => {
                // `[la, +inf] - [-inf, hb]`: never `inf - inf`, so never NaN.
                let la = self.non_nan_lower_bound(*a, depth)?;
                let hb = self.non_nan_upper_bound(*b, depth)?;
                f64_to_f32_floor(f64::from(la) - f64::from(hb))
            }
            Op::Select(_, a, b) => Some(
                self.non_nan_lower_bound(*a, depth)?
                    .min(self.non_nan_lower_bound(*b, depth)?),
            ),
            Op::Call(f, args) if self.funcs[*f as usize].name.starts_with("dx.op.") => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (7, [_]) => Some(0.0),
                    (6 | 21, [x]) => (self.non_nan_lower_bound(*x, depth).is_some()
                        || self.non_nan_upper_bound(*x, depth).is_some())
                    .then_some(0.0),
                    (35, [a, b]) => {
                        // DXIL `FMax` is IEEE `maxNum`: if either operand is non-NaN and `>= l`,
                        // the result is non-NaN and `>= l` even if the other is NaN or `-Inf`.
                        match (
                            self.non_nan_lower_bound(*a, depth),
                            self.non_nan_lower_bound(*b, depth),
                        ) {
                            (Some(la), Some(lb)) => Some(la.max(lb)),
                            (Some(la), None) => Some(la),
                            (None, Some(lb)) => Some(lb),
                            (None, None) => None,
                        }
                    }
                    (36, [a, b]) => Some(
                        self.non_nan_lower_bound(*a, depth)?
                            .min(self.non_nan_lower_bound(*b, depth)?),
                    ),
                    (26, [x]) => Some(self.non_nan_lower_bound(*x, depth)?.round_ties_even()),
                    (27, [x]) => Some(self.non_nan_lower_bound(*x, depth)?.floor()),
                    (28, [x]) => Some(self.non_nan_lower_bound(*x, depth)?.ceil()),
                    (29, [x]) => Some(self.non_nan_lower_bound(*x, depth)?.trunc()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Sound finite `[lo, hi]` interval for 32-bit float `v`, proven without
    /// assuming memory/inputs are finite (`finite_reads == false` safe).
    fn exact_float_interval_in(
        &self,
        v: V,
        facts: &Facts,
        depth: u32,
        budget: &mut u32,
    ) -> Option<(f32, f32)> {
        if let Some(k) = self.float_k(v) {
            return k.is_finite().then_some((k, k));
        }
        let depth = depth.checked_sub(1)?;
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        let V::Inst(i) = self.strip(v) else {
            return self
                .float_k(self.strip(v))
                .filter(|k| k.is_finite())
                .map(|k| (k, k));
        };
        let inst = &self.insts[i as usize];
        if !matches!(self.types[inst.ty.0 as usize], TypeDef::Float) {
            return None;
        }
        match &inst.op {
            Op::Cast(Cast::UiToFp, x) => {
                let hi = if let Some((_, r)) = self.int_range_in(*x, facts, depth, budget) {
                    u64_to_f32_ceil(r.max)
                } else {
                    let bits = self.int_bits(self.type_of(*x)).filter(|&b| b <= 64)?;
                    u64_to_f32_ceil(mask(bits))
                };
                Some((0.0, hi))
            }
            Op::Cast(Cast::SiToFp, x) => {
                let bits = self
                    .int_bits(self.type_of(*x))
                    .filter(|&b| (1..=64).contains(&b))?;
                if bits > 1
                    && let Some((_, r)) = self.int_range_in(*x, facts, depth, budget)
                    && r.max < (1u64 << (bits - 1))
                {
                    return Some((0.0, u64_to_f32_ceil(r.max)));
                }
                let lo = f64_to_f32_floor((-(1i128 << (bits - 1))) as f64)?;
                let hi = u64_to_f32_ceil(((1u128 << (bits - 1)) - 1) as u64);
                Some((lo, hi))
            }
            Op::Cast(Cast::FpExt, x) => {
                let h = self.half_k(*x)?;
                f16_to_f32_interval(h)
            }
            Op::Bin(Bin::Add, a, b) => {
                let (la, ha) = self.exact_float_interval_in(*a, facts, depth, budget)?;
                let (lb, hb) = self.exact_float_interval_in(*b, facts, depth, budget)?;
                let lo = f64_to_f32_floor(f64::from(la) + f64::from(lb))?;
                let hi = f64_to_f32_ceil(f64::from(ha) + f64::from(hb))?;
                Some((lo, hi))
            }
            Op::Bin(Bin::Sub, a, b) => {
                let (la, ha) = self.exact_float_interval_in(*a, facts, depth, budget)?;
                let (lb, hb) = self.exact_float_interval_in(*b, facts, depth, budget)?;
                let lo = f64_to_f32_floor(f64::from(la) - f64::from(hb))?;
                let hi = f64_to_f32_ceil(f64::from(ha) - f64::from(lb))?;
                Some((lo, hi))
            }
            Op::Bin(Bin::Mul, a, b) => {
                let (la, ha) = self.exact_float_interval_in(*a, facts, depth, budget)?;
                if self.strip(*a) == self.strip(*b) {
                    let (lad, had) = (f64::from(la), f64::from(ha));
                    let sq_lo = if la <= 0.0 && ha >= 0.0 {
                        0.0
                    } else {
                        (lad * lad).min(had * had)
                    };
                    let sq_hi = (lad * lad).max(had * had);
                    return Some((f64_to_f32_floor(sq_lo)?, f64_to_f32_ceil(sq_hi)?));
                }
                let (lb, hb) = self.exact_float_interval_in(*b, facts, depth, budget)?;
                let (la, ha, lb, hb) = (f64::from(la), f64::from(ha), f64::from(lb), f64::from(hb));
                let (c0, c1, c2, c3) = (la * lb, la * hb, ha * lb, ha * hb);
                let lo = f64_to_f32_floor(c0.min(c1).min(c2).min(c3))?;
                let hi = f64_to_f32_ceil(c0.max(c1).max(c2).max(c3))?;
                Some((lo, hi))
            }
            Op::Bin(Bin::SDiv | Bin::UDiv, a, b) => {
                let (la, ha) = self.exact_float_interval_in(*a, facts, depth, budget)?;
                let (lb, hb) = self.exact_float_interval_in(*b, facts, depth, budget)?;
                // Divisor must stay strictly away from 0 and FTZ subnormals.
                if !(lb >= f32::MIN_POSITIVE || hb <= -f32::MIN_POSITIVE) {
                    return None;
                }
                let exact_pow2 = self
                    .float_k(*b)
                    .is_some_and(|k| k.is_finite() && (k.to_bits() & 0x007F_FFFF) == 0);
                let (la, ha, lb, hb) = (f64::from(la), f64::from(ha), f64::from(lb), f64::from(hb));
                let (c0, c1, c2, c3) = (la / lb, la / hb, ha / lb, ha / hb);
                let c_min = c0.min(c1).min(c2).min(c3);
                let c_max = c0.max(c1).max(c2).max(c3);
                let mut lo = f64_to_f32_floor(c_min)?;
                let mut hi = f64_to_f32_ceil(c_max)?;
                if !exact_pow2 {
                    let ulps = if (inst.flags & 0x10) != 0 { 3 } else { 1 };
                    lo = pad_ulp_down(lo, ulps, c_min >= 0.0)?;
                    hi = pad_ulp_up(hi, ulps)?;
                    if c_max <= 0.0 && hi > 0.0 {
                        hi = 0.0;
                    }
                }
                Some((lo, hi))
            }
            Op::Select(_, a, b) => {
                let (la, ha) = self.exact_float_interval_in(*a, facts, depth, budget)?;
                let (lb, hb) = self.exact_float_interval_in(*b, facts, depth, budget)?;
                Some((la.min(lb), ha.max(hb)))
            }
            Op::Phi(incoming)
                if !incoming.is_empty() && !incoming.iter().any(|&(x, _)| x == V::Inst(i)) =>
            {
                let mut lo = f32::INFINITY;
                let mut hi = f32::NEG_INFINITY;
                for &(x, _) in incoming {
                    // Incoming operands hold at their predecessor edges, not
                    // under dominator branch facts that only hold at `v`.
                    let (lx, hx) = self.exact_float_interval_in(x, &Facts::default(), depth, budget)?;
                    lo = lo.min(lx);
                    hi = hi.max(hx);
                }
                (lo.is_finite() && hi.is_finite() && lo <= hi).then_some((lo, hi))
            }
            Op::Call(f, args) if self.funcs[*f as usize].name.starts_with("dx.op.") => {
                let (_, code) = self.int_k(*args.first()?)?;
                match (code, &args[1..]) {
                    (7, [_]) => Some((0.0, 1.0)),
                    (6, [x]) => {
                        let (lx, hx) = self.exact_float_interval_in(*x, facts, depth, budget)?;
                        let lo = if lx >= 0.0 {
                            lx
                        } else if hx <= 0.0 {
                            -hx
                        } else {
                            0.0
                        };
                        Some((lo, lx.abs().max(hx.abs())))
                    }
                    (21, [x]) => {
                        let hi = self.non_nan_upper_bound(*x, 8)?;
                        if hi > 64.0 {
                            return None;
                        }
                        let raw_top = f64_to_f32_ceil(2.0f64.powf(f64::from(hi)))?;
                        let top = if hi.fract() == 0.0 {
                            raw_top
                        } else {
                            pad_ulp_up(raw_top, 4)?
                        };
                        Some((0.0, top))
                    }
                    (22, [x]) => {
                        self.exact_float_interval_in(*x, facts, depth, budget)?;
                        Some((0.0, 1.0))
                    }
                    (12 | 13, [x]) => {
                        self.exact_float_interval_in(*x, facts, depth, budget)?;
                        Some((-1.0, 1.0))
                    }
                    (24, [x]) => {
                        let (lx, hx) = self.exact_float_interval_in(*x, facts, depth, budget)?;
                        if lx < 0.0 {
                            return None;
                        }
                        let raw_lo = f64_to_f32_floor(f64::from(lx).sqrt())?;
                        let raw_hi = f64_to_f32_ceil(f64::from(hx).sqrt())?;
                        let lo = if lx == 0.0 || lx == 1.0 {
                            raw_lo
                        } else {
                            pad_ulp_down(raw_lo, 1, true)?
                        };
                        let hi = if hx == 0.0 || hx == 1.0 {
                            raw_hi
                        } else {
                            pad_ulp_up(raw_hi, 1)?
                        };
                        Some((lo, hi))
                    }
                    (26, [x]) => {
                        let (lx, hx) = self.exact_float_interval_in(*x, facts, depth, budget)?;
                        Some((lx.round_ties_even(), hx.round_ties_even()))
                    }
                    (27, [x]) => {
                        let (lx, hx) = self.exact_float_interval_in(*x, facts, depth, budget)?;
                        Some((lx.floor(), hx.floor()))
                    }
                    (28, [x]) => {
                        let (lx, hx) = self.exact_float_interval_in(*x, facts, depth, budget)?;
                        Some((lx.ceil(), hx.ceil()))
                    }
                    (29, [x]) => {
                        let (lx, hx) = self.exact_float_interval_in(*x, facts, depth, budget)?;
                        Some((lx.trunc(), hx.trunc()))
                    }
                    (131, [x]) => {
                        let (_, bits) = self.int_k(*x)?;
                        f16_to_f32_interval(bits as u16)
                    }
                    (35 | 36, [a, b]) => {
                        let ia = self.exact_float_interval_in(*a, facts, depth, budget);
                        let ib = self.exact_float_interval_in(*b, facts, depth, budget);
                        match (ia, ib) {
                            (Some((la, ha)), Some((lb, hb))) => {
                                if code == 35 {
                                    Some((la.max(lb), ha.max(hb)))
                                } else {
                                    Some((la.min(lb), ha.min(hb)))
                                }
                            }
                            _ => {
                                let lo = self.non_nan_lower_bound(v, 8)?;
                                let hi = self.non_nan_upper_bound(v, 8)?;
                                (lo.is_finite() && hi.is_finite() && lo <= hi).then_some((lo, hi))
                            }
                        }
                    }
                    (46, [a, b, c]) => {
                        let (la, ha) = self.exact_float_interval_in(*a, facts, depth, budget)?;
                        let (lb, hb) = self.exact_float_interval_in(*b, facts, depth, budget)?;
                        let (lc, hc) = self.exact_float_interval_in(*c, facts, depth, budget)?;
                        let (la, ha, lb, hb, lc, hc) = (
                            f64::from(la),
                            f64::from(ha),
                            f64::from(lb),
                            f64::from(hb),
                            f64::from(lc),
                            f64::from(hc),
                        );
                        // Bound `a * b` in `f32` first so the result is sound for BOTH
                        // fused `fma(a, b, c)` and unfused `round_f32(a * b) + c`
                        // (including intermediate rounding, FTZ, and intermediate overflow).
                        let (c0, c1, c2, c3) = (la * lb, la * hb, ha * lb, ha * hb);
                        let prod_lo = f64_to_f32_floor(c0.min(c1).min(c2).min(c3))?;
                        let prod_hi = f64_to_f32_ceil(c0.max(c1).max(c2).max(c3))?;
                        Some((
                            f64_to_f32_floor(f64::from(prod_lo) + lc)?,
                            f64_to_f32_ceil(f64::from(prod_hi) + hc)?,
                        ))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Sound finite `[lo, hi]` interval for 32-bit float `v`, proven strictly
    /// for all IEEE-754 inputs (never relies on `finite_reads` no-overflow
    /// assumptions).
    fn float_interval_in(
        &self,
        v: V,
        facts: &Facts,
        depth: u32,
        budget: &mut u32,
    ) -> Option<(f32, f32)> {
        if let Some(iv) = self.exact_float_interval_in(v, facts, depth, budget) {
            return Some(iv);
        }
        let lo = self.non_nan_lower_bound(v, 8)?;
        let hi = self.non_nan_upper_bound(v, 8)?;
        (lo.is_finite() && hi.is_finite() && lo <= hi).then_some((lo, hi))
    }

    fn float_interval(&self, v: V, facts: &Facts) -> Option<(f32, f32)> {
        let mut budget = 64u32;
        self.float_interval_in(v, facts, 10, &mut budget)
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
        let apply_fact = |r: IntRange| match facts.max_u.get(&v) {
            Some(&cap) => r.clamp_max(bits, cap),
            None => r,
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
                .map_or_else(|| IntRange::top(bits), |(_, rx)| IntRange::new(bits, rx.max, rx.may_one)),
            Op::Cast(Cast::Trunc, x) => rec(*x, budget).map_or_else(
                || IntRange::top(bits),
                |(_, rx)| {
                    let m = mask(bits);
                    let may_one = rx.may_one & m;
                    let max = if rx.max <= m { rx.max } else { may_one };
                    IntRange::new(bits, max, may_one)
                },
            ),
            Op::Cast(Cast::FpToUi, x) => {
                let max_f = max_f32_le_u64(mask(bits));
                if let Some((lo, hi)) = self.float_interval_in(*x, facts, next_depth, budget)
                    && lo >= 0.0
                    && hi <= max_f
                {
                    IntRange::new(bits, (hi.floor() as u64).min(mask(bits)), mask(bits))
                } else {
                    IntRange::top(bits)
                }
            }
            Op::Cast(Cast::FpToSi, x) if bits >= 2 => {
                let s_max = (1u64 << (bits - 1)) - 1;
                let max_f = max_f32_le_u64(s_max);
                if let Some((lo, hi)) = self.float_interval_in(*x, facts, next_depth, budget)
                    && lo >= 0.0
                    && hi <= max_f
                {
                    IntRange::new(bits, (hi.floor() as u64).min(s_max), mask(bits))
                } else {
                    IntRange::top(bits)
                }
            }
            Op::Bin(Bin::And, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    IntRange::new(bits, ra.max.min(rb.max), ra.may_one & rb.may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Or | Bin::Xor, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    IntRange::new(bits, ra.max.saturating_add(rb.max), ra.may_one | rb.may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::LShr, a, b) => match rec(*a, budget) {
                Some((_, ra)) => match self.int_k(*b) {
                    Some((_, sh)) if sh < u64::from(bits) => {
                        IntRange::new(bits, ra.max >> sh, ra.may_one >> sh)
                    }
                    _ => IntRange::new(bits, ra.max, mask(bits)),
                },
                None => IntRange::top(bits),
            },
            Op::Bin(Bin::Shl, a, b) => match (self.int_k(*b), rec(*a, budget)) {
                (Some((_, sh)), Some((_, ra))) if sh < u64::from(bits) => {
                    let sh = sh as u32;
                    let m = mask(bits);
                    let may_one = ra.may_one.wrapping_shl(sh) & m;
                    let shifted = u128::from(ra.max) << sh;
                    let max = if shifted <= u128::from(m) {
                        shifted as u64
                    } else {
                        may_one
                    };
                    IntRange::new(bits, max, may_one)
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Add, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let m = mask(bits);
                    let sum = u128::from(ra.max) + u128::from(rb.max);
                    let max = if sum <= u128::from(m) { sum as u64 } else { m };
                    let tz = (ra.may_one | rb.may_one).trailing_zeros();
                    IntRange::new(bits, max, low_zero_mask(bits, tz))
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Sub, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let tz = (ra.may_one | rb.may_one).trailing_zeros();
                    IntRange::new(bits, mask(bits), low_zero_mask(bits, tz))
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::Mul, a, b) => match (rec(*a, budget), rec(*b, budget)) {
                (Some((_, ra)), Some((_, rb))) => {
                    let m = mask(bits);
                    let prod = u128::from(ra.max) * u128::from(rb.max);
                    let max = if prod <= u128::from(m) { prod as u64 } else { m };
                    let tz = ra
                        .may_one
                        .trailing_zeros()
                        .saturating_add(rb.may_one.trailing_zeros());
                    IntRange::new(bits, max, low_zero_mask(bits, tz))
                }
                _ => IntRange::top(bits),
            },
            Op::Bin(Bin::UDiv, a, b) => match rec(*a, budget) {
                Some((_, ra)) => match self.int_k(*b) {
                    Some((_, k)) if k > 0 => IntRange::new(bits, ra.max / k, mask(bits)),
                    _ => IntRange::new(bits, ra.max, mask(bits)),
                },
                None => IntRange::top(bits),
            },
            Op::Bin(Bin::URem, a, b) => match rec(*a, budget) {
                Some((_, ra)) => match self.int_k(*b) {
                    Some((_, k)) if k > 0 => IntRange::new(bits, ra.max.min(k - 1), mask(bits)),
                    _ => match rec(*b, budget) {
                        Some((_, rb)) => IntRange::new(bits, ra.max.min(rb.max), mask(bits)),
                        None => IntRange::new(bits, ra.max, mask(bits)),
                    },
                },
                None => IntRange::top(bits),
            },
            Op::Select(cond, a, b) => {
                let (mut cap_t, mut cap_f) = (None, None);
                if let V::Inst(ci) = *cond
                    && let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op
                    && (pred::EQ..=pred::SLE).contains(&p)
                {
                    let norm = if let (V::Inst(_), Some((_, k))) = (lhs, self.int_k(rhs)) {
                        Some((lhs, k, p))
                    } else if let (Some((_, k)), V::Inst(_)) = (self.int_k(lhs), rhs) {
                        Some((rhs, k, swap_int_pred(p)))
                    } else {
                        None
                    };
                    if let Some((x, k, np)) = norm {
                        let cap_for = |pred_u: u8| match pred_u {
                            pred::IULT => k.checked_sub(1),
                            pred::IULE | pred::EQ => Some(k),
                            _ => None,
                        };
                        cap_t = cap_for(np).map(|c| (x, c));
                        cap_f = cap_for(opposite(np)).map(|c| (x, c));
                    }
                }
                let ra = rec(*a, budget).map(|(_, r)| match cap_t {
                    Some((x, cap)) if *a == x => r.clamp_max(bits, cap),
                    _ => r,
                });
                let rb = rec(*b, budget).map(|(_, r)| match cap_f {
                    Some((x, cap)) if *b == x => r.clamp_max(bits, cap),
                    _ => r,
                });
                match (ra, rb) {
                    (Some(ra), Some(rb)) => IntRange::join(bits, ra, rb),
                    _ => IntRange::top(bits),
                }
            }
            Op::Phi(incoming) => {
                if let Some(&r) = facts.loop_ivs.get(&v) {
                    r
                } else if !incoming.is_empty() && !incoming.iter().any(|&(x, _)| x == v) {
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
                } else {
                    IntRange::top(bits)
                }
            }
            Op::Call(f, args) if self.funcs[*f as usize].name.starts_with("dx.op.") => {
                if let Some((_, code)) = args.first().and_then(|&a| self.int_k(a)) {
                    let fname = self.funcs[*f as usize].name.as_str();
                    match (code, &args[1..]) {
                        (95, [axis])
                            if fname.starts_with("dx.op.threadIdInGroup.")
                                && self.threads.is_some()
                                && self.int_k(*axis).is_some_and(|(_, ax)| ax < 3) =>
                        {
                            let dim = self.threads.expect("checked")[self.int_k(*axis).expect("checked").1 as usize];
                            if dim > 0 {
                                IntRange::new(bits, u64::from(dim - 1), mask(bits))
                            } else {
                                IntRange::top(bits)
                            }
                        }
                        (96, [])
                            if fname.starts_with("dx.op.flattenedThreadIdInGroup.")
                                && self.threads.is_some() =>
                        {
                            let [tx, ty, tz] = self.threads.expect("checked");
                            let tot = u128::from(tx) * u128::from(ty) * u128::from(tz);
                            match tot.checked_sub(1).and_then(|m| u64::try_from(m).ok()) {
                                Some(max_id) => IntRange::new(bits, max_id, mask(bits)),
                                None => IntRange::top(bits),
                            }
                        }
                        (111, [])
                            if fname == "dx.op.waveGetLaneIndex"
                                && self.wave_size.is_some_and(|w| w > 0) =>
                        {
                            let w = self.wave_size.expect("checked");
                            IntRange::new(bits, u64::from(w - 1), mask(bits))
                        }
                        (135, [_])
                            if fname.starts_with("dx.op.wave")
                                && self.wave_size.is_some_and(|w| w > 0) =>
                        {
                            let w = self.wave_size.expect("checked");
                            IntRange::new(bits, u64::from(w), mask(bits))
                        }
                        (136, [_])
                            if fname.starts_with("dx.op.wave")
                                && self.wave_size.is_some_and(|w| w > 0) =>
                        {
                            let w = self.wave_size.expect("checked");
                            IntRange::new(bits, u64::from(w - 1), mask(bits))
                        }
                        (40, [a, b]) if fname.starts_with("dx.op.binary.") => {
                            match (rec(*a, budget), rec(*b, budget)) {
                                (Some((_, ra)), Some((_, rb))) => {
                                    IntRange::new(bits, ra.max.min(rb.max), ra.may_one | rb.may_one)
                                }
                                _ => IntRange::top(bits),
                            }
                        }
                        (39, [a, b]) if fname.starts_with("dx.op.binary.") => {
                            match (rec(*a, budget), rec(*b, budget)) {
                                (Some((_, ra)), Some((_, rb))) => {
                                    IntRange::new(bits, ra.max.max(rb.max), ra.may_one | rb.may_one)
                                }
                                _ => IntRange::top(bits),
                            }
                        }
                        (31, [arg]) if fname.starts_with("dx.op.unaryBits.") => {
                            self.int_bits(self.type_of(*arg)).map_or_else(
                                || IntRange::top(bits),
                                |abits| IntRange::new(bits, u64::from(abits), mask(bits)),
                            )
                        }
                        (130, [_]) if fname == "dx.op.legacyF32ToF16" => {
                            IntRange::new(bits, 0xFFFF, 0xFFFF)
                        }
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
    fn simplify(&mut self, i: u32, facts: &Facts, changed: &mut bool) -> Option<V> {
        let ty = self.insts[i as usize].ty;
        if self.legacy.contains(&i)
            && let Some(v) = self.legacy_product(i, changed)
        {
            return Some(v);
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
                    // `And(ZExt(x: i16), 0xFFFF)` -> `ZExt(x: i16)`, plus sound bitmask elimination.
                    (Bin::And, None, Some(m)) | (Bin::And, Some(m), None) => {
                        let non_k = if ka.is_none() { a } else { b };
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
                    // Reassociate `Add(Add(x, k1), k2) -> Add(x, k1 + k2)` and
                    // `Or(Or(x, k1), k2) -> Or(x, k1 | k2)`.
                    (Bin::Add | Bin::Or, None, Some(k2)) | (Bin::Add | Bin::Or, Some(k2), None) => {
                        let non_k = if ka.is_none() { a } else { b };
                        if let V::Inst(ai) = non_k
                            && let Op::Bin(op2, x, y) = self.insts[ai as usize].op
                            && op2 == op
                        {
                            let inner_k = match (self.int_k(x), self.int_k(y)) {
                                (None, Some((_, k1))) => Some((x, k1)),
                                (Some((_, k1)), None) => Some((y, k1)),
                                _ => None,
                            };
                            if let Some((base, k1)) = inner_k {
                                let r = if op == Bin::Add { k1.wrapping_add(k2) } else { k1 | k2 };
                                let combined = self.k(ty, bits, r);
                                self.insts[i as usize].op = Op::Bin(op, base, combined);
                                *changed = true;
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Op::Cmp(p, a, b) if p <= pred::TRUE => {
                if p == pred::FALSE {
                    return Some(self.bool(false));
                }
                if p == pred::TRUE {
                    return Some(self.bool(true));
                }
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
                // Sound finite-interval comparison folding (`float_interval`
                // guarantees neither operand is NaN or Inf).
                let (eq, gt, lt) = (p & 1 != 0, p & 2 != 0, p & 4 != 0);
                if a == b && self.float_interval(a, facts).is_some() {
                    return Some(self.bool(eq));
                }
                if let (Some((la, ha)), Some((lb, hb))) =
                    (self.float_interval(a, facts), self.float_interval(b, facts))
                {
                    let can_lt = la < hb;
                    let can_gt = ha > lb;
                    let can_eq = la <= hb && lb <= ha;
                    let all_true = (!can_lt || lt) && (!can_gt || gt) && (!can_eq || eq);
                    let all_false = (!can_lt || !lt) && (!can_gt || !gt) && (!can_eq || !eq);
                    if all_true {
                        return Some(self.bool(true));
                    }
                    if all_false {
                        return Some(self.bool(false));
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
                    && let Some((_, r)) = self.int_range(x, facts)
                {
                    let folded = match np {
                        pred::IULT => {
                            if k == 0 {
                                Some(false)
                            } else if r.max < k {
                                Some(true)
                            } else {
                                None
                            }
                        }
                        pred::IULE => (r.max <= k).then_some(true),
                        pred::IUGE => {
                            if k == 0 {
                                Some(true)
                            } else if r.max < k {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        pred::IUGT => (r.max <= k).then_some(false),
                        pred::EQ => (r.max < k || (k & !r.may_one) != 0).then_some(false),
                        pred::NE => (r.max < k || (k & !r.may_one) != 0).then_some(true),
                        _ => None,
                    };
                    if let Some(res) = folded {
                        return Some(self.bool(res));
                    }
                }
                if let Some((x, 0x7F80_0000, np)) = cmp_const
                    && matches!(np, pred::IUGT | pred::IULE)
                    && self.int_bits(self.type_of(x)) == Some(32)
                    && let V::Inst(ai) = x
                    && let Op::Bin(Bin::And, u, v) = self.insts[ai as usize].op
                    && let Some(src) = match (self.int_k(u), self.int_k(v)) {
                        (None, Some((_, 0x7FFF_FFFF))) => Some(u),
                        (Some((_, 0x7FFF_FFFF)), None) => Some(v),
                        _ => None,
                    }
                    && (self.bounded_late(src) || {
                        let mut budget = 64u32;
                        self.exact_float_interval_in(self.strip(src), facts, 10, &mut budget)
                            .is_some()
                    })
                {
                    return Some(self.bool(np == pred::IULE));
                }
                None
            }
            Op::Select(c, mut t, mut f) => {
                if let Some((_, c)) = self.int_k(c) {
                    return Some(if c != 0 { t } else { f });
                }
                // Under the same condition an inner select is one of its
                // operands (two guarded writes of one register in a row).
                let mut inner = false;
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
                if self.int_bits(ty) == Some(1)
                    && self.int_k(t).is_some_and(|k| k.1 == 1)
                    && self.int_k(f).is_some_and(|k| k.1 == 0)
                {
                    return Some(c);
                }
                // Redundant unsigned min-clamp: `select(x < k, x, k)` or
                // `select(x >= k, k, x)` when `x <= k` is already proven.
                if let V::Inst(ci) = c
                    && let Op::Cmp(p, lhs, rhs) = self.insts[ci as usize].op
                    && (pred::EQ..=pred::SLE).contains(&p)
                {
                    let norm = if let (V::Inst(_), Some((_, k))) = (lhs, self.int_k(rhs)) {
                        Some((lhs, k, p))
                    } else if let (Some((_, k)), V::Inst(_)) = (self.int_k(lhs), rhs) {
                        Some((rhs, k, swap_int_pred(p)))
                    } else {
                        None
                    };
                    if let Some((x, k, np)) = norm {
                        let redundant = (np == pred::IULT
                            && t == x
                            && self.int_k(f).is_some_and(|(_, kf)| kf == k))
                            || (np == pred::IUGE
                                && f == x
                                && self.int_k(t).is_some_and(|(_, kt)| kt == k));
                        if redundant && self.int_range(x, facts).is_some_and(|(_, r)| r.max <= k) {
                            return Some(x);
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
                        // Pack/unpack peepholes for 16-bit half-word pairs packed in i32:
                        // 1) `Trunc(Or(lo, Shl(hi, 16)), i16)` -> `Trunc(lo, i16)`
                        // 2) `Trunc(LShr(Or(lo16, Shl(ZExt(hi: i16), 16)), 16), i16)` -> `hi`
                        if op == Cast::Trunc && to == 16 && let V::Inst(xi) = x {
                            match self.insts[xi as usize].op {
                                Op::Bin(Bin::Or, a, b) => {
                                    let is_hi_shift = |v: V| {
                                        matches!(v, V::Inst(s) if matches!(self.insts[s as usize].op, Op::Bin(Bin::Shl, _, sh) if self.int_k(sh).is_some_and(|k| k.1 >= 16)))
                                    };
                                    if is_hi_shift(b) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, a);
                                        *changed = true;
                                        return None;
                                    }
                                    if is_hi_shift(a) {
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
                                            if let Some((_, k)) = self.int_k(v) {
                                                return (k >> 16) == 0;
                                            }
                                            let V::Inst(vi) = v else { return false };
                                            match self.insts[vi as usize].op {
                                                Op::Cast(Cast::ZExt, inner) => {
                                                    self.int_bits(self.type_of(inner)).is_some_and(|b| b <= 16)
                                                }
                                                Op::Bin(Bin::And, x, y) => {
                                                    self.int_k(x)
                                                        .or_else(|| self.int_k(y))
                                                        .is_some_and(|k| (k.1 >> 16) == 0)
                                                }
                                                _ => false,
                                            }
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
                        // `-0.0` and `+0.0` both convert to integer `0`, so a redundant
                        // `FMax`/`FMin` clamp operand can be stripped even without `nsz`.
                        if let V::Inst(xi) = x
                            && matches!(
                                self.types[self.insts[xi as usize].ty.0 as usize],
                                TypeDef::Float
                            )
                            && let Op::Call(cf, ref cargs) = self.insts[xi as usize].op
                            && self.funcs[cf as usize].name.starts_with("dx.op.binary.")
                            && cargs.len() == 3
                            && let Some((_, code)) = self.int_k(cargs[0])
                            && matches!(code, 35 | 36)
                        {
                            let (a, b) = (cargs[1], cargs[2]);
                            if let (Some((la, ha)), Some((lb, hb))) =
                                (self.float_interval(a, facts), self.float_interval(b, facts))
                            {
                                let pick = match code {
                                    35 if la >= hb => Some(a),
                                    35 if lb >= ha => Some(b),
                                    36 if ha <= lb => Some(a),
                                    36 if hb <= la => Some(b),
                                    _ => None,
                                };
                                if let Some(inner_v) = pick {
                                    self.insts[i as usize].op = Op::Cast(op, inner_v);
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
                let code = self.int_k(args[0])?.1;
                let fname = self.funcs[f as usize].name.as_str();
                match (code, &args[1..]) {
                    // `Saturate(Saturate(x)) -> Saturate(x)` (op 7).
                    (7, &[x]) if fname.starts_with("dx.op.unary.") => {
                        if let V::Inst(xi) = x
                            && let Op::Call(_, ref inner) = self.insts[xi as usize].op
                            && inner.first().and_then(|v| self.int_k(*v)).is_some_and(|k| k.1 == 7)
                        {
                            return Some(x);
                        }
                        None
                    }
                    // `FAbs(FAbs(x)) -> FAbs(x)`, `FAbs(Saturate(x)) -> Saturate(x)` (op 6).
                    (6, &[x]) if fname.starts_with("dx.op.unary.") => {
                        if let V::Inst(xi) = x
                            && let Op::Call(_, ref inner) = self.insts[xi as usize].op
                            && inner.first().and_then(|v| self.int_k(*v)).is_some_and(|k| matches!(k.1, 6 | 7))
                        {
                            return Some(x);
                        }
                        None
                    }
                    // `FMax(a, b)` (35) and `FMin(a, b)` (36) on proven-finite non-overlapping intervals.
                    (35 | 36, &[a, b])
                        if fname.starts_with("dx.op.binary.")
                            && matches!(self.types[ty.0 as usize], TypeDef::Float) =>
                    {
                        if a == b && self.float_interval(a, facts).is_some() {
                            return Some(a);
                        }
                        if let (Some((la, ha)), Some((lb, hb))) =
                            (self.float_interval(a, facts), self.float_interval(b, facts))
                        {
                            let nsz = (self.fast_math & 0x08) != 0;
                            let a_ge_b = la > hb || (la >= hb && (la > 0.0 || hb < 0.0 || nsz));
                            let b_ge_a = lb > ha || (lb >= ha && (lb > 0.0 || ha < 0.0 || nsz));
                            if a_ge_b {
                                return Some(if code == 35 { a } else { b });
                            }
                            if b_ge_a {
                                return Some(if code == 35 { b } else { a });
                            }
                        }
                        None
                    }
                    // `Bfrev(k)` (op 30) and `Countbits(k)` (op 31) on 32-bit constants.
                    (30, &[x]) if fname.starts_with("dx.op.unary.") => {
                        let (bits, k) = self.int_k(x)?;
                        (bits == 32).then(|| self.k(ty, 32, u64::from((k as u32).reverse_bits())))
                    }
                    (31, &[x]) if fname.starts_with("dx.op.unaryBits.") => {
                        let (bits, k) = self.int_k(x)?;
                        (bits == 32).then(|| self.k(ty, 32, u64::from((k as u32).count_ones())))
                    }
                    // `IMax` (37), `IMin` (38), `UMax` (39) on constants or identical operands.
                    (37..=39, &[a, b]) if fname.starts_with("dx.op.binary.") => {
                        if a == b {
                            return Some(a);
                        }
                        if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                            let r = match code {
                                37 => signed(bits, x).max(signed(bits, y)) as u64,
                                38 => signed(bits, x).min(signed(bits, y)) as u64,
                                _ => x.max(y),
                            };
                            return Some(self.k(ty, bits, r));
                        }
                        if code == 39 {
                            let (non_k, k2) = match (self.int_k(a), self.int_k(b)) {
                                (None, Some((_, k))) => (a, k),
                                (Some((_, k)), None) => (b, k),
                                _ => return None,
                            };
                            if self
                                .int_range(non_k, facts)
                                .is_some_and(|(_, r)| r.max <= k2)
                            {
                                return Some(if self.int_k(a).is_some() { a } else { b });
                            }
                        }
                        None
                    }
                    // `UMin(k1, k2) -> min(k1, k2)` & `UMin(UMin(x, k1), k2) -> UMin(x, min(k1, k2))` (op 40).
                    (40, &[a, b]) if fname.starts_with("dx.op.binary.") => {
                        if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                            return Some(self.k(ty, bits, x.min(y)));
                        }
                        if a == b {
                            return Some(a);
                        }
                        let (non_k, bits, k2) = match (self.int_k(a), self.int_k(b)) {
                            (None, Some((bits, k))) => (a, bits, k),
                            (Some((bits, k)), None) => (b, bits, k),
                            _ => return None,
                        };
                        if let Some((_, r)) = self.int_range(non_k, facts)
                            && r.max <= k2
                        {
                            return Some(non_k);
                        }
                        if let V::Inst(ui) = non_k
                            && let Op::Call(_, ref inner) = self.insts[ui as usize].op
                            && inner.len() == 3
                            && inner.first().and_then(|v| self.int_k(*v)).is_some_and(|k| k.1 == 40)
                        {
                            let (ia, ib) = (inner[1], inner[2]);
                            let inner_k = match (self.int_k(ia), self.int_k(ib)) {
                                (None, Some((_, k1))) => Some((ia, k1)),
                                (Some((_, k1)), None) => Some((ib, k1)),
                                _ => None,
                            };
                            if let Some((base, k1)) = inner_k {
                                let kmin = self.k(ty, bits, k1.min(k2));
                                if let Op::Call(_, ref mut cur_args) = self.insts[i as usize].op {
                                    cur_args[1] = base;
                                    cur_args[2] = kmin;
                                    *changed = true;
                                }
                            }
                        }
                        None
                    }
                    // `legacyF16ToF32(ZExt(Bitcast(h: half, i16), i32)) -> FpExt(h, f32)` (op 131).
                    (131, &[x]) => {
                        if let V::Inst(zi) = x
                            && let Op::Cast(Cast::ZExt, b) = self.insts[zi as usize].op
                            && let V::Inst(bi) = b
                            && let Op::Cast(Cast::Bitcast, h) = self.insts[bi as usize].op
                            && matches!(self.types[self.type_of(h).0 as usize], TypeDef::Half)
                        {
                            self.insts[i as usize].op = Op::Cast(Cast::FpExt, h);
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
                if self.pure_reads.contains(&i) {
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
            Op::Cmp(p, a, b) => Key::Cmp(*p, *a, *b),
            Op::Select(c, t, f) => Key::Select(*c, *t, *f),
            Op::Extract(a, n) => Key::Extract(*a, *n),
            // A size query stays where the lowering put it: AMD's D3D12
            // compiler (amdxc64 32.0.32029.2010, RDNA4) crashes making the
            // pipeline of some compute programs when one `getDimensions`
            // serves the uses of another below it (29 of the title's
            // `CS_RaytracingResolve` programs; RDNA2 makes them either way).
            Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.getDimensions" => return None,
            Op::Call(f, args) => Key::Call(*f, args.clone()),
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

    fn raw_srv_key(&self, i: u32, region: usize) -> Option<Key> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        let fname = self.funcs[*f as usize].name.as_str();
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
        if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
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

    /// [`FOLD`], [`REUSE`], [`FACTS`], [`LOADS`] and [`DOM_LOADS`]: one walk
    /// over the dominator tree. Returns whether anything changed.
    fn merge(&mut self, passes: u32) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let regions = (passes & DOM_LOADS != 0).then(|| self.srv_memory_regions(&tree, &effects));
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
        let mut known: HashMap<Key, V> = HashMap::new();
        // The reads of the block being walked since its last store.
        let mut read: HashMap<Key, V> = HashMap::new();
        let mut facts = Facts {
            loop_ivs: if passes & FOLD != 0 {
                self.find_loop_iv_ranges(&tree)
            } else {
                HashMap::new()
            },
            ..Facts::default()
        };
        if passes & FOLD != 0 && self.finite_reads && self.nonfinite_cache.is_none() {
            self.nonfinite_cache = Some(self.nonfinite());
        }
        let (yes, no) = (self.bool(true), self.bool(false));
        enum Step {
            Enter(usize),
            Leave(Vec<Key>, Learned),
        }
        let mut steps = vec![Step::Enter(0)];
        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(keys, learned) => {
                    for k in keys {
                        known.remove(&k);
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
            let known_bit = |facts: &Facts, v: V| match facts.bits.get(&v) {
                Some(true) => yes,
                Some(false) => no,
                None => v,
            };
            let mut region = regions.as_ref().map_or(0, |r| r[b]);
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
                map_operands(&mut self.insts[i as usize].op, |v| {
                    let v = resolve(&repl, v);
                    let bit = known_bit(&facts, v);
                    changed |= bit != v;
                    bit
                });
                if let Op::Cmp(p, x, y) = self.insts[i as usize].op
                    && let Some(&holds) = facts.compares.get(&(p, x, y))
                {
                    repl[i as usize] = Some(if holds { yes } else { no });
                    changed = true;
                    continue;
                }
                if passes & FOLD != 0
                    && let Some(v) = self.simplify(i, &facts, &mut changed)
                {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                let class = self.class(&effects, i);
                let across = if passes & REUSE != 0 && class == Effect::Pure {
                    self.key(i)
                } else if regions.is_some() && class == Effect::Reads {
                    self.raw_srv_key(i, region)
                } else {
                    None
                };
                if let Some(key) = across {
                    if let Some(&first) = known.get(&key) {
                        repl[i as usize] = Some(first);
                        changed = true;
                        continue;
                    }
                    known.insert(key.clone(), V::Inst(i));
                    added.push(key);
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
                    read.clear();
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                let c = known_bit(&facts, resolve(&repl, c));
                self.blocks[b].term = Some(Term::CondBr(c, t, f));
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
        for _ in 0..8 {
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
            if !round_changed {
                break;
            }
            any_changed = true;
        }
        any_changed
    }

    fn pure_idx(&self, v: V, depth: u32) -> PureIdx {
        if depth == 0 {
            return PureIdx::Leaf(v);
        }
        let V::Inst(i) = v else {
            return PureIdx::Leaf(v);
        };
        let inst = &self.insts[i as usize];
        let Some(bits) = self.int_bits(inst.ty) else {
            return PureIdx::Leaf(v);
        };
        match &inst.op {
            Op::Bin(op, a, b)
                if matches!(
                    op,
                    Bin::Add
                        | Bin::Sub
                        | Bin::Mul
                        | Bin::And
                        | Bin::Or
                        | Bin::Xor
                        | Bin::Shl
                        | Bin::LShr
                        | Bin::AShr
                ) =>
            {
                if matches!(op, Bin::Shl | Bin::LShr | Bin::AShr)
                    && !self.int_k(*b).is_some_and(|(_, sh)| sh < u64::from(bits))
                {
                    return PureIdx::Leaf(v);
                }
                let mut pa = self.pure_idx(*a, depth - 1);
                let mut pb = self.pure_idx(*b, depth - 1);
                if matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor) && pb < pa {
                    std::mem::swap(&mut pa, &mut pb);
                }
                PureIdx::Bin(*op as u8, inst.ty.0, Box::new(pa), Box::new(pb))
            }
            Op::Cast(op @ (Cast::ZExt | Cast::SExt | Cast::Trunc), x) => {
                PureIdx::Cast(*op as u8, inst.ty.0, Box::new(self.pure_idx(*x, depth - 1)))
            }
            Op::Call(f, args)
                if args.len() == 3
                    && self.funcs[*f as usize].name.starts_with("dx.op.binary.")
                    && self.int_k(args[0]).is_some_and(|(_, c)| c == 40) =>
            {
                let mut pa = self.pure_idx(args[1], depth - 1);
                let mut pb = self.pure_idx(args[2], depth - 1);
                if pb < pa {
                    std::mem::swap(&mut pa, &mut pb);
                }
                PureIdx::UMin(*f, inst.ty.0, args[0], Box::new(pa), Box::new(pb))
            }
            _ => PureIdx::Leaf(v),
        }
    }

    fn emit_pure_idx(&mut self, block: usize, expr: &PureIdx, memo: &mut HashMap<PureIdx, V>) -> V {
        if let Some(&v) = memo.get(expr) {
            return v;
        }
        let v = match expr {
            PureIdx::Leaf(v) => *v,
            PureIdx::Bin(op_u8, _, a, b) => {
                let va = self.emit_pure_idx(block, a, memo);
                let vb = self.emit_pure_idx(block, b, memo);
                let op = match *op_u8 {
                    x if x == Bin::Add as u8 => Bin::Add,
                    x if x == Bin::Sub as u8 => Bin::Sub,
                    x if x == Bin::Mul as u8 => Bin::Mul,
                    x if x == Bin::And as u8 => Bin::And,
                    x if x == Bin::Or as u8 => Bin::Or,
                    x if x == Bin::Xor as u8 => Bin::Xor,
                    x if x == Bin::Shl as u8 => Bin::Shl,
                    x if x == Bin::LShr as u8 => Bin::LShr,
                    _ => Bin::AShr,
                };
                self.bin(block, op, va, vb)
            }
            PureIdx::Cast(op_u8, ty_id, x) => {
                let vx = self.emit_pure_idx(block, x, memo);
                let op = match *op_u8 {
                    x if x == Cast::ZExt as u8 => Cast::ZExt,
                    x if x == Cast::SExt as u8 => Cast::SExt,
                    _ => Cast::Trunc,
                };
                self.cast(block, op, vx, Ty(*ty_id))
            }
            PureIdx::UMin(f, _, op_k, a, b) => {
                let va = self.emit_pure_idx(block, a, memo);
                let vb = self.emit_pure_idx(block, b, memo);
                self.call(block, V::Func(*f), vec![*op_k, va, vb])
            }
        };
        memo.insert(expr.clone(), v);
        v
    }

    /// [`REUSE`]: hoists repeated uniform `createHandleFromHeap` + `annotateHandle`
    /// pairs across non-dominating sibling branches to their dominator LCA so
    /// redundant SMEM descriptor fetches (`s_load_b256`) collapse into one.
    fn hoist_heap_handles(&mut self) -> bool {
        if self.blocks.len() <= 1 {
            return false;
        }
        let tree = self.dominator_tree();
        let mut dom_depth = vec![0usize; self.blocks.len()];
        for &b in &tree.order {
            if b != 0 && tree.idom[b] != usize::MAX {
                dom_depth[b] = dom_depth[tree.idom[b]] + 1;
            }
        }
        let old_len = self.insts.len();
        let mut def_block = vec![usize::MAX; old_len];
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_block[i as usize] = b;
            }
        }

        #[derive(Clone, PartialEq, Eq, Hash)]
        struct HandleKey {
            idx: PureIdx,
            ch_f: u32,
            ch_op: V,
            sampler: V,
            ann_f: u32,
            ann_op: V,
            props: V,
        }

        // Never hoist or merge handles consumed by `dx.op.getDimensions` (amdxc64
        // crash workaround for `CS_RaytracingResolve`: size queries must keep their
        // own handles distinct from sibling branches and reads).
        let mut get_dims_handles = HashSet::new();
        for &b in &tree.order {
            for &i in &self.blocks[b].body {
                if let Op::Call(f, args) = &self.insts[i as usize].op
                    && self.funcs[*f as usize].name == "dx.op.getDimensions"
                    && let Some(&V::Inst(h)) = args.get(1)
                {
                    get_dims_handles.insert(h);
                }
            }
        }

        let mut group_id: HashMap<HandleKey, usize> = HashMap::new();
        let mut groups: Vec<(HandleKey, Vec<(usize, usize, u32)>)> = Vec::new();
        for &b in &tree.order {
            for (pos, &ah) in self.blocks[b].body.iter().enumerate() {
                if get_dims_handles.contains(&ah) {
                    continue;
                }
                let Op::Call(ann_f, ann_args) = &self.insts[ah as usize].op else {
                    continue;
                };
                if ann_args.len() != 3 || self.funcs[*ann_f as usize].name != "dx.op.annotateHandle"
                {
                    continue;
                }
                if !matches!(ann_args[0], V::Const(_)) || !matches!(ann_args[2], V::Const(_)) {
                    continue;
                }
                let V::Inst(ch) = ann_args[1] else {
                    continue;
                };
                let Op::Call(ch_f, ch_args) = &self.insts[ch as usize].op else {
                    continue;
                };
                if ch_args.len() != 4
                    || self.funcs[*ch_f as usize].name != "dx.op.createHandleFromHeap"
                {
                    continue;
                }
                if !matches!(ch_args[0], V::Const(_)) || !matches!(ch_args[2], V::Const(_)) {
                    continue;
                }
                // Only hoist uniform heap handles (`nonUniformIndex == false`).
                if self.int_k(ch_args[3]) != Some((1, 0)) {
                    continue;
                }
                let idx = self.pure_idx(ch_args[1], 6);
                // Keep `waveReadLaneFirst` / wave-derived handles distinct (even when
                // wrapped inside `UMin(..., VIEW_LIMIT)` by `heap_handle_at`).
                if idx.has_wave_leaf(&self.insts, &self.funcs) {
                    continue;
                }
                let key = HandleKey {
                    idx,
                    ch_f: *ch_f,
                    ch_op: ch_args[0],
                    sampler: ch_args[2],
                    ann_f: *ann_f,
                    ann_op: ann_args[0],
                    props: ann_args[2],
                };
                let gid = match group_id.get(&key) {
                    Some(&g) => g,
                    None => {
                        let g = groups.len();
                        group_id.insert(key.clone(), g);
                        groups.push((key, Vec::new()));
                        g
                    }
                };
                groups[gid].1.push((b, pos, ah));
            }
        }

        let mut repl: Vec<Option<V>> = vec![None; old_len];
        let mut lca_memos: HashMap<usize, HashMap<PureIdx, V>> = HashMap::new();
        let mut changed = false;
        let b_false = self.bool(false);

        let total_groups = groups.len();
        for (key, occs) in groups {
            if occs.len() < 2 {
                continue;
            }
            let mut lca = occs[0].0;
            for &(b, _, _) in &occs[1..] {
                lca = dom_lca(&tree.idom, &dom_depth, lca, b);
            }
            if !key.idx.leaves_dominate(&tree.idom, &def_block, lca) {
                continue;
            }
            let existing = occs
                .iter()
                .filter(|&&(b, _, _)| b == lca)
                .min_by_key(|&&(_, pos, _)| pos)
                .map(|&(_, _, ah)| ah);
            // Hoisting a low-multiplicity handle strictly upward extends its
            // 8-SGPR live range across sibling branches; in handle-heavy
            // shaders (> 32 / > 48 unique handles) that can push `amdxc64`
            // into SGPR-to-VGPR spills and knock a shader off a VGPR occupancy cliff.
            let min_upward_occs = if total_groups > 48 {
                4
            } else if total_groups > 32 {
                3
            } else {
                2
            };
            if existing.is_none() && occs.len() < min_upward_occs {
                continue;
            }
            let hoisted = if let Some(existing) = existing {
                V::Inst(existing)
            } else {
                let memo = lca_memos.entry(lca).or_default();
                let idx_v = self.emit_pure_idx(lca, &key.idx, memo);
                let h = self.call(
                    lca,
                    V::Func(key.ch_f),
                    vec![key.ch_op, idx_v, key.sampler, b_false],
                );
                self.call(lca, V::Func(key.ann_f), vec![key.ann_op, h, key.props])
            };
            for &(_, _, ah) in &occs {
                if V::Inst(ah) != hoisted {
                    repl[ah as usize] = Some(hoisted);
                    changed = true;
                }
            }
        }

        if !changed {
            return false;
        }
        let resolve_old = |v: V| match v {
            V::Inst(i) if (i as usize) < old_len => repl[i as usize].unwrap_or(v),
            _ => v,
        };
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut self.insts[i as usize].op, resolve_old);
            }
        }
        true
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
        // reads them again.
        for inst in &mut self.insts {
            if let Op::Call(f, _) = &mut inst.op
                && used[*f as usize]
            {
                *f = new[*f as usize];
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

#[cfg(test)]
#[path = "opt_tests.rs"]
mod tests;
