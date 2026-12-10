//! A DXIL module and its LLVM 3.7 bitcode, written with unabbreviated
//! records only (the format DXIL fixes; codes from LLVM's `LLVMBitCodes.h`).
//!
//! Values are symbolic while the module is built ([`V`]) and numbered when
//! it is written: functions, then constants (all at module level), then the
//! instructions of `main` in block order.

use std::collections::HashMap;

pub mod census;
pub mod opt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ty(u32);

/// What the lowering made an instruction for, where it says so (counted by
/// [`census`], nothing else reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tag {
    /// The select that keeps a register's old value in lanes a guard masks.
    Guard,
    /// An index clamp the translation adds (the console has none).
    Clamp,
    /// The iteration counter and limit test the translation adds to a loop.
    Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TypeDef {
    Void,
    Int(u32),
    Half,
    Float,
    Double,
    /// Pointee and address space.
    Ptr(Ty, u32),
    Struct(Option<String>, Vec<Ty>),
    Array(u32, Ty),
    Func(Ty, Vec<Ty>),
}

/// A value: a global variable, a function, a module constant, or an
/// instruction result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum V {
    Global(u32),
    Func(u32),
    Const(u32),
    Inst(u32),
}

/// A global variable declaration (thread-group shared memory).
struct Global {
    name: String,
    ty: Ty,
    /// Its pointer type.
    ptr: Ty,
    space: u32,
    /// An internal constant with this initialiser (a constant table).
    init: Option<u32>,
    /// With `init`: an internal variable of each invocation's own (HLSL
    /// `static`), not a constant.
    writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Const {
    Int(i64),
    Half(u16),
    Float(u32),
    Undef,
    Aggregate(Vec<u32>),
}

/// LLVM binary opcodes (the same codes serve the float forms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bin {
    Add = 0,
    Sub = 1,
    Mul = 2,
    UDiv = 3,
    SDiv = 4,
    URem = 5,
    Shl = 7,
    LShr = 8,
    AShr = 9,
    And = 10,
    Or = 11,
    Xor = 12,
}

/// `atomicrmw` operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rmw {
    Xchg = 0,
    Add = 1,
    Sub = 2,
    And = 3,
    Or = 5,
    Xor = 6,
    Max = 7,
    Min = 8,
    UMax = 9,
    UMin = 10,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cast {
    Trunc = 0,
    ZExt = 1,
    SExt = 2,
    FpToUi = 3,
    FpToSi = 4,
    UiToFp = 5,
    SiToFp = 6,
    // f32->f16 uses dx.op.legacyF32ToF16 (`f16_result` / `f16_toward_zero`)
    // where RDNA rounding/overflow semantics are required.
    FpTrunc = 7,
    FpExt = 8,
    Bitcast = 11,
}

/// Compare predicates: floats 0-15, integers 32-41.
pub mod pred {
    pub const FALSE: u8 = 0;
    pub const OEQ: u8 = 1;
    pub const OGT: u8 = 2;
    pub const OGE: u8 = 3;
    pub const OLT: u8 = 4;
    pub const OLE: u8 = 5;
    // Not emitted: the AMD D3D12 driver treats it as UNE, so `v_cmp_lg`
    // lowers as OLT | OGT instead.
    pub const ONE: u8 = 6;
    pub const ORD: u8 = 7;
    pub const UNO: u8 = 8;
    pub const UEQ: u8 = 9;
    pub const UGT: u8 = 10;
    pub const UGE: u8 = 11;
    pub const ULT: u8 = 12;
    pub const ULE: u8 = 13;
    pub const UNE: u8 = 14;
    pub const TRUE: u8 = 15;
    pub const EQ: u8 = 32;
    pub const NE: u8 = 33;
    pub const IUGT: u8 = 34;
    pub const IUGE: u8 = 35;
    pub const IULT: u8 = 36;
    pub const IULE: u8 = 37;
    pub const SGT: u8 = 38;
    pub const SGE: u8 = 39;
    pub const SLT: u8 = 40;
    pub const SLE: u8 = 41;
}

#[derive(Debug, Clone)]
enum Op {
    Bin(Bin, V, V),
    Cast(Cast, V),
    Cmp(u8, V, V),
    Select(V, V, V),
    Extract(V, u32),
    Call(u32, Vec<V>),
    /// Filled in later: (value, block).
    Phi(Vec<(V, usize)>),
    /// `getelementptr` over the pointee type, from a pointer.
    Gep(Ty, V, Vec<V>),
    Load(V),
    /// Pointer, value.
    Store(V, V),
    AtomicRmw(Rmw, V, V),
    /// Pointer, expected, new; returns `{i32, i1}`.
    CmpXchg(V, V, V),
}

#[derive(Debug, Clone)]
struct Inst {
    ty: Ty,
    op: Op,
    /// LLVM 3.7 `FastMathFlags` for float `Op::Bin` (0 = strict IEEE).
    flags: u8,
    /// Emit `!dx.precise !{i32 1}` on this instruction (e.g. `SV_Position`
    /// chain for cross-pass `DepthFunc = EQUAL` invariance).
    precise: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Term {
    Br(usize),
    CondBr(V, usize, usize),
    Ret,
}

#[derive(Debug, Clone, Default)]
struct Block {
    phis: Vec<u32>,
    body: Vec<u32>,
    term: Option<Term>,
    /// Attach `!llvm.loop` (`!"llvm.loop.unroll.disable"`) on this block's
    /// terminator to prevent host shader compilers from over-unrolling large
    /// texture/atomic loops past L0 I-cache.
    no_unroll: bool,
}

/// Function attributes of a `dx.op` declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attr {
    ReadNone = 1,
    NoUnwind = 2,
    ReadOnly = 3,
    /// Barriers.
    NoDuplicate = 4,
}

struct Func {
    name: String,
    ty: Ty,
    attr: Option<Attr>,
    body: bool,
}

/// A metadata node operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Md(u32);

enum MdDef {
    Str(String),
    Value(Ty, V),
    Node(Vec<Option<Md>>),
}

#[derive(Default)]
pub struct Module {
    types: Vec<TypeDef>,
    type_ids: HashMap<TypeDef, u32>,
    consts: Vec<(Ty, Const)>,
    const_ids: HashMap<(Ty, Const), u32>,
    globals: Vec<Global>,
    funcs: Vec<Func>,
    func_ids: HashMap<String, u32>,
    insts: Vec<Inst>,
    blocks: Vec<Block>,
    mds: Vec<MdDef>,
    named: Vec<(String, Vec<Md>)>,
    /// See [`Tag`]: by instruction.
    tags: HashMap<u32, Tag>,
    /// Synthetic loop-guard instructions (`Tag::Counter`: counter PHI, increment,
    /// and limit compare), tracked unconditionally even when `VICTORY_CENSUS` is off.
    pub loop_counters: std::collections::HashSet<u32>,
    /// Selects of legacy products (`select(a == 0 || b == 0, 0, a * b)`,
    /// `VICTORY_LEGACY_MUL=late` or `data`) whose tests the clean-up drops
    /// for factors it finds finite once every join is known
    /// (`opt::Module::legacy`).
    pub legacy: std::collections::HashSet<u32>,
    /// `rawBufferLoad` instructions that read a place no store in the shader
    /// can change: immutable constant buffers read raw (`VICTORY_PORT_CBV=1`),
    /// and the host's page directory a lowering reads title memory through
    /// (`victory-shader`'s `Lower::memory_lookup`). Treated as `Effect::Pure`
    /// by the optimiser so the loads CSE across stores, barriers and loops
    /// just like `cbufferLoadLegacy`.
    pub pure_reads: std::collections::HashSet<u32>,
    /// With [`Module::legacy`]: what the program reads is taken to be finite
    /// (`Module::finite_data`).
    pub finite_reads: bool,
    /// Optional fast-math flags applied when legacy NaN guards are simplified.
    pub fast_math: u8,
    /// Optional float32 denormal mode string for the entry function's attribute group.
    pub f32_denorm: Option<&'static str>,
    /// Metadata node `!{i32 1}` attached as `!dx.precise` when any instruction
    /// is marked precise ([`Module::mark_precise_output`]).
    precise_md: Option<Md>,
    /// Thread-group dimensions `[x, y, z]` (`[numthreads]`) when known, used by
    /// `opt` to bound `threadIdInGroup` and `flattenedThreadIdInGroup`.
    pub threads: Option<[u32; 3]>,
    /// Declared wave size (32 or 64) when known, used by `opt` to bound
    /// `waveGetLaneIndex` and wave bit counts.
    pub wave_size: Option<u32>,
    /// Minimum wave lane count guaranteed by the host GPU (`32` on AMD/NVIDIA,
    /// `0` when unknown/disabled), used by `opt` to downgrade single-wave LDS
    /// reduction barriers (`tid < min_wave`) from cross-wave sync to fence-only.
    pub host_wave_min: u32,
    /// Pixel-shader `SV_Position` input signature ID when present, used by
    /// `opt` to bound `SV_Position.xy` in `[0, 65536]` for `v_cvt_u32_f32`.
    pub sv_position_input: Option<u32>,
    /// Cap non-loop `hoist_heap_handles` hoisting across distant blocks into
    /// high-handle dominators (enabled on pixel shaders, which run in Wave64
    /// on RDNA and suffer severe SGPR-to-VGPR spills when dozens of handles
    /// stay live from Block 0).
    pub cap_heap_handle_hoist: bool,
    /// [`Module::nonfinite_and_nan`], made once the joins are complete: `(may_be_nonfinite, may_be_nan, may_be_inf)`.
    nonfinite_cache: Option<(Vec<bool>, Vec<bool>, Vec<bool>)>,
}

impl Module {
    fn ty(&mut self, def: TypeDef) -> Ty {
        if let Some(&t) = self.type_ids.get(&def) {
            return Ty(t);
        }
        let t = self.types.len() as u32;
        self.types.push(def.clone());
        self.type_ids.insert(def, t);
        Ty(t)
    }

    pub fn void(&mut self) -> Ty {
        self.ty(TypeDef::Void)
    }
    pub fn int(&mut self, bits: u32) -> Ty {
        self.ty(TypeDef::Int(bits))
    }
    pub fn half(&mut self) -> Ty {
        self.ty(TypeDef::Half)
    }
    pub fn float(&mut self) -> Ty {
        self.ty(TypeDef::Float)
    }
    pub fn double(&mut self) -> Ty {
        self.ty(TypeDef::Double)
    }
    pub fn ptr(&mut self, to: Ty) -> Ty {
        self.ty(TypeDef::Ptr(to, 0))
    }
    pub fn ptr_in(&mut self, to: Ty, space: u32) -> Ty {
        self.ty(TypeDef::Ptr(to, space))
    }
    pub fn array(&mut self, n: u32, of: Ty) -> Ty {
        self.ty(TypeDef::Array(n, of))
    }
    pub fn named_struct(&mut self, name: &str, fields: Vec<Ty>) -> Ty {
        self.ty(TypeDef::Struct(Some(name.into()), fields))
    }
    pub fn func_ty(&mut self, ret: Ty, params: Vec<Ty>) -> Ty {
        self.ty(TypeDef::Func(ret, params))
    }

    fn is_void(&self, t: Ty) -> bool {
        self.types[t.0 as usize] == TypeDef::Void
    }

    fn constant(&mut self, ty: Ty, c: Const) -> V {
        if let Some(&i) = self.const_ids.get(&(ty, c.clone())) {
            return V::Const(i);
        }
        let i = self.consts.len() as u32;
        self.consts.push((ty, c.clone()));
        self.const_ids.insert((ty, c), i);
        V::Const(i)
    }

    pub fn int_const(&mut self, ty: Ty, v: i64) -> V {
        self.constant(ty, Const::Int(v))
    }
    pub fn i32(&mut self, v: u32) -> V {
        let t = self.int(32);
        self.int_const(t, i64::from(v as i32))
    }
    pub fn i8(&mut self, v: u8) -> V {
        let t = self.int(8);
        self.int_const(t, i64::from(v as i8))
    }
    pub fn bool(&mut self, v: bool) -> V {
        let t = self.int(1);
        self.int_const(t, -i64::from(v))
    }
    pub fn f16(&mut self, bits: u16) -> V {
        let t = self.half();
        self.constant(t, Const::Half(bits))
    }
    pub fn f32(&mut self, bits: u32) -> V {
        let t = self.float();
        self.constant(t, Const::Float(bits))
    }
    pub fn undef(&mut self, ty: Ty) -> V {
        self.constant(ty, Const::Undef)
    }
    /// A constant struct or array of constants.
    pub fn aggregate(&mut self, ty: Ty, fields: &[V]) -> V {
        let ids = fields
            .iter()
            .map(|f| match f {
                V::Const(i) => *i,
                _ => panic!("aggregate of a non-constant"),
            })
            .collect();
        self.constant(ty, Const::Aggregate(ids))
    }

    /// The value of an integer constant; `None` for anything else.
    pub fn int_value(&self, v: V) -> Option<i64> {
        match v {
            V::Const(i) => match self.consts[i as usize].1 {
                Const::Int(x) => Some(x),
                _ => None,
            },
            _ => None,
        }
    }

    /// The low 32 bits of an integer constant; `None` for anything else.
    pub fn const_u32(&self, v: V) -> Option<u32> {
        self.int_value(v).map(|x| x as u32)
    }

    /// Strips round-trip `bitcast(bitcast(x))` pairs preserving type.
    pub fn strip_bitcasts(&self, mut v: V) -> V {
        let ty = self.type_of(v);
        for _ in 0..8 {
            let V::Inst(i) = v else { break };
            if let Op::Cast(Cast::Bitcast, mid) = self.insts[i as usize].op
                && let V::Inst(j) = mid
                && let Op::Cast(Cast::Bitcast, inner) = self.insts[j as usize].op
                && self.type_of(inner) == ty
            {
                v = inner;
            } else {
                break;
            }
        }
        v
    }

    /// Raw IEEE-754 f32 bits of a float constant (including `bitcast(i32_const)`).
    pub fn float_bits(&self, v: V) -> Option<u32> {
        let v = self.strip_bitcasts(v);
        match v {
            V::Const(i) => match self.consts[i as usize].1 {
                Const::Float(bits) => Some(bits),
                _ => None,
            },
            V::Inst(i) => match self.insts[i as usize].op {
                Op::Cast(Cast::Bitcast, V::Const(c)) => match self.consts[c as usize].1 {
                    Const::Int(k) => Some(k as u32),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// True if `a` and `b` denote the same pre-CSE f32 value (including identical
    /// `neg`/`abs` source modifiers and identical float constants).
    pub fn same_float_expr(&self, a: V, b: V, depth: u8) -> bool {
        let a = self.strip_bitcasts(a);
        let b = self.strip_bitcasts(b);
        if a == b {
            return true;
        }
        if let (Some(ka), Some(kb)) = (self.float_bits(a), self.float_bits(b)) {
            return ka == kb;
        }
        let Some(next) = depth.checked_sub(1) else {
            return false;
        };
        let (V::Inst(ai), V::Inst(bi)) = (a, b) else {
            return false;
        };
        match (&self.insts[ai as usize].op, &self.insts[bi as usize].op) {
            (Op::Bin(Bin::Sub, za, xa), Op::Bin(Bin::Sub, zb, xb))
                if self.float_bits(*za) == Some(0x8000_0000)
                    && self.float_bits(*zb) == Some(0x8000_0000) =>
            {
                self.same_float_expr(*xa, *xb, next)
            }
            (Op::Call(fa, aa), Op::Call(fb, ab))
                if self.funcs[*fa as usize].name == "dx.op.unary.f32"
                    && self.funcs[*fb as usize].name == "dx.op.unary.f32"
                    && aa.len() == 2
                    && ab.len() == 2
                    && self.int_value(aa[0]) == Some(6)
                    && self.int_value(ab[0]) == Some(6) =>
            {
                self.same_float_expr(aa[1], ab[1], next)
            }
            _ => false,
        }
    }

    /// Matches `FMad(a, b, c)` or `FAdd(FMul_or_legacy(a, b), c)` (commutative).
    pub fn match_fmad_or_add_mul(&self, v: V) -> Option<(V, V, V)> {
        let v = self.strip_bitcasts(v);
        let V::Inst(i) = v else { return None };
        match &self.insts[i as usize].op {
            Op::Call(f, args)
                if self.funcs[*f as usize].name == "dx.op.tertiary.f32"
                    && args.len() == 4
                    && self.int_value(args[0]) == Some(46) =>
            {
                Some((args[1], args[2], args[3]))
            }
            Op::Bin(Bin::Add, x, y) => {
                let as_mul = |m: V| -> Option<(V, V)> {
                    let m = self.strip_bitcasts(m);
                    let V::Inst(mi) = m else { return None };
                    match self.insts[mi as usize].op {
                        Op::Bin(Bin::Mul, a, b) => Some((a, b)),
                        Op::Select(_, z, prod)
                            if self.legacy.contains(&mi) && self.float_bits(z) == Some(0) =>
                        {
                            let V::Inst(pi) = self.strip_bitcasts(prod) else {
                                return None;
                            };
                            match self.insts[pi as usize].op {
                                Op::Bin(Bin::Mul, a, b) => Some((a, b)),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                };
                if let Some((a, b)) = as_mul(*x) {
                    Some((a, b, *y))
                } else if let Some((a, b)) = as_mul(*y) {
                    Some((a, b, *x))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Matches `1.0 / abs(ma)` (either `FAbs(ma)` or bit-masked sign clear).
    pub fn match_rcp_abs(&self, v: V) -> Option<V> {
        let v = self.strip_bitcasts(v);
        let V::Inst(i) = v else { return None };
        let Op::Bin(Bin::SDiv, one, denom) = self.insts[i as usize].op else {
            return None;
        };
        if self.float_bits(one) != Some(1.0f32.to_bits()) {
            return None;
        }
        let denom = self.strip_bitcasts(denom);
        let V::Inst(di) = denom else { return None };
        match &self.insts[di as usize].op {
            Op::Call(f, args)
                if self.funcs[*f as usize].name == "dx.op.unary.f32"
                    && args.len() == 2
                    && self.int_value(args[0]) == Some(6) =>
            {
                Some(self.strip_bitcasts(args[1]))
            }
            Op::Cast(Cast::Bitcast, V::Inst(mi)) => {
                if let Op::Bin(Bin::And, a, b) = self.insts[*mi as usize].op {
                    let src = if self.int_value(b) == Some(0x7FFF_FFFF) {
                        a
                    } else if self.int_value(a) == Some(0x7FFF_FFFF) {
                        b
                    } else {
                        return None;
                    };
                    if let V::Inst(si) = src
                        && let Op::Cast(Cast::Bitcast, inner) = self.insts[si as usize].op
                        && matches!(self.types[self.type_of(inner).0 as usize], TypeDef::Float)
                    {
                        return Some(self.strip_bitcasts(inner));
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// True if `v` is guaranteed to hold an exact finite integer float value
    /// (rounded by `Round_ne`/`ni`/`pi`/`z`, converted from integer, or an
    /// integer float constant).
    pub fn is_exact_int_float(&self, v: V) -> bool {
        let v = self.strip_bitcasts(v);
        if let Some(bits) = self.float_bits(v) {
            let x = f32::from_bits(bits);
            return x.is_finite() && x.trunc() == x;
        }
        let V::Inst(i) = v else { return false };
        match &self.insts[i as usize].op {
            Op::Cast(Cast::SiToFp | Cast::UiToFp, _) => true,
            Op::Call(f, args)
                if self.funcs[*f as usize].name == "dx.op.unary.f32"
                    && args.len() == 2
                    && matches!(self.int_value(args[0]), Some(26..=29)) =>
            {
                true
            }
            _ => false,
        }
    }

    /// Gives constant `old` the content of `new` (both stay valid).
    pub fn replace_const(&mut self, old: V, new: V) {
        if let (V::Const(o), V::Const(n)) = (old, new) {
            self.consts[o as usize] = self.consts[n as usize].clone();
        }
    }

    /// A function declaration (or `main` with `body`), found by name.
    pub fn function(&mut self, name: &str, ty: Ty, attr: Option<Attr>, body: bool) -> V {
        if let Some(&i) = self.func_ids.get(name) {
            return V::Func(i);
        }
        let i = self.funcs.len() as u32;
        self.funcs.push(Func {
            name: name.into(),
            ty,
            attr,
            body,
        });
        self.func_ids.insert(name.into(), i);
        V::Func(i)
    }

    /// An external global of type `ty` in address space `space` (DXIL
    /// declares thread-group shared memory this way).
    pub fn global(&mut self, name: &str, ty: Ty, space: u32) -> V {
        let ptr = self.ptr_in(ty, space);
        self.globals.push(Global {
            name: name.into(),
            ty,
            ptr,
            space,
            init: None,
            writable: false,
        });
        V::Global(self.globals.len() as u32 - 1)
    }

    /// An internal variable each invocation has its own of (HLSL `static`),
    /// initialised with the constant `init`.
    pub fn private_global(&mut self, name: &str, init: V) -> V {
        let g = self.constant_global(name, init);
        if let V::Global(n) = g {
            self.globals[n as usize].writable = true;
        }
        g
    }

    /// An internal constant global initialised with the constant `init`.
    pub fn constant_global(&mut self, name: &str, init: V) -> V {
        let V::Const(i) = init else {
            panic!("a global initialised with a non-constant")
        };
        let ty = self.consts[i as usize].0;
        let g = self.global(name, ty, 0);
        if let V::Global(n) = g {
            self.globals[n as usize].init = Some(i);
        }
        g
    }

    /// Notes what instruction `v` is for (see [`Tag`]); `Tag::Counter` is always
    /// recorded in [`Module::loop_counters`], while full tag census runs only when
    /// modules are counted.
    pub fn tag(&mut self, v: V, tag: Tag) {
        if let V::Inst(i) = v {
            if tag == Tag::Counter {
                self.loop_counters.insert(i);
            }
            if census::enabled() {
                self.tags.insert(i, tag);
            }
        }
    }

    /// Marks `v`, if it is an instruction, as a read of a place no store in
    /// the shader can change ([`Module::pure_reads`]): the optimiser gives it
    /// the effect of an arithmetic operation and reuses it across stores,
    /// barriers and loops.
    pub fn mark_pure(&mut self, v: V) {
        if let V::Inst(i) = v {
            self.pure_reads.insert(i);
        }
    }

    pub fn new_block(&mut self) -> usize {
        self.blocks.push(Block::default());
        self.blocks.len() - 1
    }

    /// Number of non-terminator instructions currently in `block`.
    pub fn block_len(&self, block: usize) -> usize {
        self.blocks[block].body.len()
    }

    /// Moves instructions pushed to `block` since `mark` to the front of `block`
    /// while preserving their order (used for lazy entry-block initialization).
    pub fn prepend_from(&mut self, block: usize, mark: usize) {
        let body = &mut self.blocks[block].body;
        if mark > 0 && mark < body.len() {
            let shift = body.len() - mark;
            body.rotate_right(shift);
        }
    }

    pub fn type_of(&self, v: V) -> Ty {
        match v {
            V::Global(i) => self.globals[i as usize].ptr,
            V::Const(i) => self.consts[i as usize].0,
            V::Inst(i) => self.insts[i as usize].ty,
            V::Func(i) => {
                let t = self.funcs[i as usize].ty;
                *self
                    .type_ids
                    .get(&TypeDef::Ptr(t, 0))
                    .map(|t| Ty(*t))
                    .as_ref()
                    .expect("function pointer type")
            }
        }
    }

    fn push(&mut self, block: usize, ty: Ty, op: Op) -> V {
        let i = self.insts.len() as u32;
        self.insts.push(Inst {
            ty,
            op,
            flags: 0,
            precise: false,
        });
        // Terminators are kept apart, so a block can still grow at its end.
        self.blocks[block].body.push(i);
        V::Inst(i)
    }

    pub fn bin(&mut self, block: usize, op: Bin, a: V, b: V) -> V {
        let ty = self.type_of(a);
        self.push(block, ty, Op::Bin(op, a, b))
    }

    pub fn bin_flags(&mut self, block: usize, op: Bin, a: V, b: V, flags: u8) -> V {
        let v = self.bin(block, op, a, b);
        if flags != 0 {
            self.set_flags(v, flags);
        }
        v
    }

    pub fn set_flags(&mut self, v: V, flags: u8) {
        if let V::Inst(i) = v {
            self.insts[i as usize].flags = flags;
        }
    }
    pub fn cast(&mut self, block: usize, op: Cast, v: V, to: Ty) -> V {
        self.push(block, to, Op::Cast(op, v))
    }
    pub fn cmp(&mut self, block: usize, pred: u8, a: V, b: V) -> V {
        let t = self.int(1);
        self.push(block, t, Op::Cmp(pred, a, b))
    }
    pub fn select(&mut self, block: usize, c: V, t: V, f: V) -> V {
        let ty = self.type_of(t);
        self.push(block, ty, Op::Select(c, t, f))
    }
    pub fn extract(&mut self, block: usize, agg: V, index: u32) -> V {
        let ty = match &self.types[self.type_of(agg).0 as usize] {
            TypeDef::Struct(_, f) => f[index as usize],
            TypeDef::Array(_, t) => *t,
            t => panic!("extractvalue from {t:?}"),
        };
        self.push(block, ty, Op::Extract(agg, index))
    }
    pub fn call(&mut self, block: usize, f: V, args: Vec<V>) -> V {
        let V::Func(i) = f else {
            panic!("call of a non-function")
        };
        let TypeDef::Func(ret, _) = self.types[self.funcs[i as usize].ty.0 as usize] else {
            unreachable!()
        };
        self.push(block, ret, Op::Call(i, args))
    }
    /// A phi at the top of `block`; incoming values come with [`Module::set_phi`].
    pub fn phi(&mut self, block: usize, ty: Ty) -> V {
        let i = self.insts.len() as u32;
        self.insts.push(Inst {
            ty,
            op: Op::Phi(Vec::new()),
            flags: 0,
            precise: false,
        });
        self.blocks[block].phis.push(i);
        V::Inst(i)
    }
    /// The address of element `index` of the array `ptr` points to.
    pub fn element(&mut self, block: usize, ptr: V, index: V) -> V {
        let TypeDef::Ptr(arr, space) = self.types[self.type_of(ptr).0 as usize] else {
            panic!("element of a non-pointer")
        };
        let TypeDef::Array(_, elem) = self.types[arr.0 as usize] else {
            panic!("element of a non-array")
        };
        let ty = self.ptr_in(elem, space);
        let zero = self.i32(0);
        self.push(block, ty, Op::Gep(arr, ptr, vec![zero, index]))
    }
    pub fn load(&mut self, block: usize, ptr: V) -> V {
        let TypeDef::Ptr(ty, _) = self.types[self.type_of(ptr).0 as usize] else {
            panic!("load from a non-pointer")
        };
        self.push(block, ty, Op::Load(ptr))
    }
    pub fn store(&mut self, block: usize, ptr: V, value: V) {
        let void = self.void();
        self.push(block, void, Op::Store(ptr, value));
    }
    pub fn atomic(&mut self, block: usize, op: Rmw, ptr: V, value: V) -> V {
        let ty = self.type_of(value);
        self.push(block, ty, Op::AtomicRmw(op, ptr, value))
    }
    /// The old value of a compare-exchange.
    pub fn cmpxchg(&mut self, block: usize, ptr: V, expected: V, new: V) -> V {
        let (i32t, i1) = (self.type_of(new), self.int(1));
        let pair = self.ty(TypeDef::Struct(None, vec![i32t, i1]));
        let r = self.push(block, pair, Op::CmpXchg(ptr, expected, new));
        self.extract(block, r, 0)
    }

    pub fn set_phi(&mut self, phi: V, incoming: Vec<(V, usize)>) {
        let V::Inst(i) = phi else { panic!() };
        self.insts[i as usize].op = Op::Phi(incoming);
    }
    pub fn terminate(&mut self, block: usize, t: Term) {
        self.blocks[block].term = Some(t);
    }
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
    pub fn block_term(&self, block: usize) -> Option<Term> {
        self.blocks[block].term
    }

    pub fn md_str(&mut self, s: &str) -> Md {
        self.mds.push(MdDef::Str(s.into()));
        Md(self.mds.len() as u32 - 1)
    }
    pub fn md_value(&mut self, v: V) -> Md {
        let ty = self.type_of(v);
        self.mds.push(MdDef::Value(ty, v));
        Md(self.mds.len() as u32 - 1)
    }
    pub fn md_node(&mut self, ops: Vec<Option<Md>>) -> Md {
        self.mds.push(MdDef::Node(ops));
        Md(self.mds.len() as u32 - 1)
    }
    pub fn named_md(&mut self, name: &str, nodes: Vec<Md>) {
        self.named.push((name.into(), nodes));
    }

    /// Marks every floating-point arithmetic/intrinsic instruction in the
    /// def-use chain feeding `dx.op.storeOutput.f32` / `dx.op.storeVertexOutput.f32`
    /// for signature element `output_sig_id` (typically `SV_Position`) as
    /// `!dx.precise` and clears fast-math flags on them so separate vertex/mesh
    /// passes (e.g. `AlphaPrepass` + `AlphaTransmission` with `DepthFunc = EQUAL`)
    /// compute bit-identical clip positions on host drivers.
    pub fn mark_precise_output(&mut self, output_sig_id: u32) -> usize {
        let mut work: Vec<V> = Vec::new();
        for b in &self.blocks {
            for &i in &b.body {
                if let Op::Call(f, ref args) = self.insts[i as usize].op
                    && args.len() >= 5
                    && matches!(
                        self.funcs[f as usize].name.as_str(),
                        "dx.op.storeOutput.f32" | "dx.op.storeVertexOutput.f32"
                    )
                    && matches!(
                        args[1],
                        V::Const(c) if matches!(self.consts[c as usize].1, Const::Int(v) if v == i64::from(output_sig_id))
                    )
                {
                    work.push(args[4]);
                }
            }
        }
        if work.is_empty() {
            return 0;
        }
        let mut visited = vec![false; self.insts.len()];
        let mut marked = 0usize;
        while let Some(v) = work.pop() {
            let V::Inst(idx) = v else { continue };
            let u = idx as usize;
            if visited[u] {
                continue;
            }
            visited[u] = true;
            let ty = self.insts[u].ty;
            let is_fp = matches!(self.types[ty.0 as usize], TypeDef::Float | TypeDef::Half);
            match self.insts[u].op.clone() {
                Op::Bin(_, a, b) => {
                    if is_fp {
                        self.insts[u].flags = 0;
                        self.insts[u].precise = true;
                        marked += 1;
                    }
                    work.push(a);
                    work.push(b);
                }
                Op::Call(f, args) => {
                    let name = self.funcs[f as usize].name.as_str();
                    if is_fp
                        && (name.starts_with("dx.op.tertiary.")
                            || name.starts_with("dx.op.binary.")
                            || name.starts_with("dx.op.unary.")
                            || name.starts_with("dx.op.dot")
                            || name.starts_with("dx.op.fdot"))
                    {
                        self.insts[u].precise = true;
                        marked += 1;
                        work.extend(args.into_iter().skip(1));
                    }
                }
                Op::Cast(_, src) => work.push(src),
                Op::Select(_, t, f) => {
                    work.push(t);
                    work.push(f);
                }
                Op::Phi(inc) => {
                    for (val, _) in inc {
                        work.push(val);
                    }
                }
                _ => {}
            }
        }
        if marked > 0 && self.precise_md.is_none() {
            let one = self.i32(1);
            let md_one = self.md_value(one);
            self.precise_md = Some(self.md_node(vec![Some(md_one)]));
        }
        marked
    }

    /// Computes the exact row-major `dx.viewIdState` / `PSV0` input-to-output
    /// scalar dependence bitmatrix for a graphics module (post-optimisation).
    ///
    /// Each entry in `inputs` / `outputs` is `(row, col, cols)` indexed by DXIL
    /// signature ID (`row == None` for unallocated system values such as
    /// `SV_VertexID` / `SV_Depth`). Returns `None` if `ni == 0`, `no == 0`,
    /// `ni > 128`, or the CFG has a forward-reachable block that cannot reach
    /// any `Ret` (in which case the caller falls back to the conservative
    /// all-1s matrix).
    pub fn view_id_deps(
        &self,
        inputs: &[(Option<u32>, u8, u8)],
        outputs: &[(Option<u32>, u8, u8)],
    ) -> Option<Vec<u32>> {
        let scalars = |els: &[(Option<u32>, u8, u8)]| -> usize {
            els.iter()
                .filter_map(|&(row, col, cols)| row.map(|r| (r as usize) * 4 + usize::from(col + cols)))
                .max()
                .unwrap_or(0)
        };
        let (ni, no) = (scalars(inputs), scalars(outputs));
        if ni == 0 || no == 0 || ni > 128 || self.blocks.is_empty() {
            return None;
        }
        let n = self.blocks.len();
        // 1. Forward reachability from block 0.
        let mut reached = vec![false; n];
        let mut stack = vec![0usize];
        reached[0] = true;
        while let Some(b) = stack.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if s < n && !reached[s] {
                    reached[s] = true;
                    stack.push(s);
                }
            }
        }
        // 2. Post-dominator tree on reverse CFG rooted at virtual exit `vexit = n`.
        let vexit = n;
        let mut rev_succ: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        let mut rev_pred: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        for b in 0..n {
            if !reached[b] {
                continue;
            }
            match self.blocks[b].term {
                Some(Term::Ret) => {
                    rev_succ[vexit].push(b);
                    rev_pred[b].push(vexit);
                }
                Some(Term::Br(t)) if t < n && reached[t] => {
                    rev_succ[t].push(b);
                    rev_pred[b].push(t);
                }
                Some(Term::CondBr(_, t, f)) => {
                    if t < n && reached[t] {
                        rev_succ[t].push(b);
                        rev_pred[b].push(t);
                    }
                    if f < n && f != t && reached[f] {
                        rev_succ[f].push(b);
                        rev_pred[b].push(f);
                    }
                }
                _ => {}
            }
        }
        // Reverse postorder from `vexit`.
        let mut rev_vis = vec![false; n + 1];
        let mut rev_post = Vec::with_capacity(n + 1);
        let mut dfs: Vec<(usize, usize)> = vec![(vexit, 0)];
        rev_vis[vexit] = true;
        while let Some((u, idx)) = dfs.last_mut() {
            if *idx < rev_succ[*u].len() {
                let nxt = rev_succ[*u][*idx];
                *idx += 1;
                if !rev_vis[nxt] {
                    rev_vis[nxt] = true;
                    dfs.push((nxt, 0));
                }
            } else {
                rev_post.push(*u);
                dfs.pop();
            }
        }
        // If any forward-reachable block cannot reach a `Ret`, stay conservative.
        for b in 0..n {
            if reached[b] && !rev_vis[b] {
                return None;
            }
        }
        rev_post.reverse();
        let mut rpo_idx = vec![usize::MAX; n + 1];
        for (pos, &u) in rev_post.iter().enumerate() {
            rpo_idx[u] = pos;
        }
        let mut ipdom = vec![usize::MAX; n + 1];
        ipdom[vexit] = vexit;
        let intersect = |mut a: usize, mut b: usize, ipdom: &[usize]| -> usize {
            while a != b {
                while rpo_idx[a] > rpo_idx[b] {
                    a = ipdom[a];
                }
                while rpo_idx[b] > rpo_idx[a] {
                    b = ipdom[b];
                }
            }
            a
        };
        let mut pd_changed = true;
        while pd_changed {
            pd_changed = false;
            for &u in rev_post.iter().skip(1) {
                let mut new_ip = usize::MAX;
                for &p in &rev_pred[u] {
                    if ipdom[p] != usize::MAX {
                        new_ip = if new_ip == usize::MAX {
                            p
                        } else {
                            intersect(p, new_ip, &ipdom)
                        };
                    }
                }
                if new_ip != usize::MAX && ipdom[u] != new_ip {
                    ipdom[u] = new_ip;
                    pd_changed = true;
                }
            }
        }
        // 3. Control-dependence sets `cd[w]` = branch blocks `u` on which `w` is control-dependent.
        let mut cd: Vec<Vec<usize>> = vec![Vec::new(); n];
        for u in 0..n {
            if !reached[u] {
                continue;
            }
            if let Some(Term::CondBr(_, t, f)) = self.blocks[u].term
                && t != f
            {
                let stop = ipdom[u];
                for v in [t, f] {
                    if v >= n || !reached[v] {
                        continue;
                    }
                    let mut w = v;
                    while w != vexit && w != stop {
                        if !cd[w].contains(&u) {
                            cd[w].push(u);
                        }
                        let nxt = ipdom[w];
                        if nxt == w || nxt == usize::MAX {
                            break;
                        }
                        w = nxt;
                    }
                }
            }
        }
        // Helpers to read integer constants and resolve global memory targets.
        let const_u32 = |v: V| -> Option<u32> {
            let V::Const(c) = v else { return None };
            match self.consts[c as usize].1 {
                Const::Int(x) => u32::try_from(x).ok(),
                _ => None,
            }
        };
        let all_in_mask: u128 = if ni == 128 { u128::MAX } else { (1u128 << ni) - 1 };
        let resolve_globals = |ptr: V| -> (Vec<usize>, bool) {
            let mut gs = Vec::new();
            let mut seen = Vec::new();
            let mut work = vec![ptr];
            let mut unknown = false;
            while let Some(cur) = work.pop() {
                match cur {
                    V::Global(g) => {
                        let g = g as usize;
                        if !gs.contains(&g) {
                            gs.push(g);
                        }
                    }
                    V::Inst(id) => {
                        if seen.contains(&id) {
                            continue;
                        }
                        seen.push(id);
                        match &self.insts[id as usize].op {
                            Op::Gep(_, base, _) | Op::Cast(Cast::Bitcast, base) => work.push(*base),
                            Op::Select(_, a, b) => {
                                work.push(*a);
                                work.push(*b);
                            }
                            Op::Phi(inc) => {
                                for &(val, _) in inc {
                                    work.push(val);
                                }
                            }
                            _ => unknown = true,
                        }
                    }
                    _ => unknown = true,
                }
            }
            (gs, unknown)
        };
        // Pre-seed direct input-reading instructions.
        let mut base_in_dep = vec![0u128; self.insts.len()];
        for b in 0..n {
            if !reached[b] {
                continue;
            }
            for &id in &self.blocks[b].body {
                if let Op::Call(f, ref args) = self.insts[id as usize].op
                    && args.len() >= 4
                    && let Some(op_code) = const_u32(args[0])
                    && matches!(op_code, 4 | 87 | 88 | 89 | 137)
                    && self.funcs[f as usize].name.starts_with("dx.op.")
                {
                    let mask = if let Some(sig_id) = const_u32(args[1])
                        && let Some(&(row, col, cols)) = inputs.get(sig_id as usize)
                    {
                        if let Some(r) = row {
                            match (const_u32(args[2]), const_u32(args[3])) {
                                (Some(ri), Some(ci)) => {
                                    let lin = (r as usize + ri as usize) * 4 + usize::from(col) + ci as usize;
                                    if lin < ni { 1u128 << lin } else { 0 }
                                }
                                (Some(ri), None) => {
                                    let mut m = 0u128;
                                    for ci in 0..usize::from(cols) {
                                        let lin = (r as usize + ri as usize) * 4 + usize::from(col) + ci;
                                        if lin < ni {
                                            m |= 1u128 << lin;
                                        }
                                    }
                                    m
                                }
                                (None, _) => all_in_mask,
                            }
                        } else {
                            0
                        }
                    } else {
                        all_in_mask
                    };
                    base_in_dep[id as usize] = mask;
                }
            }
        }
        // 4. Forward bitmask fixed-point over reachable blocks, instructions, and globals.
        let mut inst_dep = vec![0u128; self.insts.len()];
        let mut blk_cd_dep = vec![0u128; n];
        let mut global_dep = vec![0u128; self.globals.len()];
        let mut any_global_dep = 0u128;
        let mut discard_dep = 0u128;
        let val_dep = |v: V, inst_dep: &[u128]| -> u128 {
            match v {
                V::Inst(id) => inst_dep[id as usize],
                _ => 0,
            }
        };
        let mut fp_changed = true;
        while fp_changed {
            fp_changed = false;
            for b in 0..n {
                if !reached[b] {
                    continue;
                }
                let mut b_cd = blk_cd_dep[b];
                for &u in &cd[b] {
                    if let Some(Term::CondBr(cond, _, _)) = self.blocks[u].term {
                        b_cd |= val_dep(cond, &inst_dep) | blk_cd_dep[u];
                    }
                }
                if b_cd != blk_cd_dep[b] {
                    blk_cd_dep[b] = b_cd;
                    fp_changed = true;
                }
                for &p in &self.blocks[b].phis {
                    let mut d = inst_dep[p as usize] | b_cd;
                    if let Op::Phi(ref inc) = self.insts[p as usize].op {
                        for &(v, pred_b) in inc {
                            d |= val_dep(v, &inst_dep);
                            if pred_b < n && reached[pred_b] {
                                d |= blk_cd_dep[pred_b];
                            }
                        }
                    }
                    if d != inst_dep[p as usize] {
                        inst_dep[p as usize] = d;
                        fp_changed = true;
                    }
                }
                for &id in &self.blocks[b].body {
                    let mut d = inst_dep[id as usize] | base_in_dep[id as usize] | b_cd;
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        d |= val_dep(v, &inst_dep);
                    });
                    match &self.insts[id as usize].op {
                        Op::Load(ptr) => {
                            let (gs, unk) = resolve_globals(*ptr);
                            if unk {
                                d |= any_global_dep;
                            } else {
                                for g in gs {
                                    d |= global_dep[g];
                                }
                            }
                        }
                        Op::Store(ptr, _) => {
                            let (gs, unk) = resolve_globals(*ptr);
                            if unk {
                                if (any_global_dep | d) != any_global_dep {
                                    any_global_dep |= d;
                                    fp_changed = true;
                                }
                                for gd in &mut global_dep {
                                    if (*gd | d) != *gd {
                                        *gd |= d;
                                        fp_changed = true;
                                    }
                                }
                            } else {
                                for g in gs {
                                    if (global_dep[g] | d) != global_dep[g] {
                                        global_dep[g] |= d;
                                        fp_changed = true;
                                    }
                                    if (any_global_dep | d) != any_global_dep {
                                        any_global_dep |= d;
                                        fp_changed = true;
                                    }
                                }
                            }
                        }
                        Op::AtomicRmw(_, ptr, _) | Op::CmpXchg(ptr, _, _) => {
                            let (gs, unk) = resolve_globals(*ptr);
                            if unk {
                                d |= any_global_dep;
                                if (any_global_dep | d) != any_global_dep {
                                    any_global_dep |= d;
                                    fp_changed = true;
                                }
                                for gd in &mut global_dep {
                                    if (*gd | d) != *gd {
                                        *gd |= d;
                                        fp_changed = true;
                                    }
                                }
                            } else {
                                for &g in &gs {
                                    d |= global_dep[g];
                                }
                                for g in gs {
                                    if (global_dep[g] | d) != global_dep[g] {
                                        global_dep[g] |= d;
                                        fp_changed = true;
                                    }
                                    if (any_global_dep | d) != any_global_dep {
                                        any_global_dep |= d;
                                        fp_changed = true;
                                    }
                                }
                            }
                        }
                        Op::Call(_, args)
                            if args.first().and_then(|&v| const_u32(v)) == Some(82) =>
                        {
                            if (discard_dep | d) != discard_dep {
                                discard_dep |= d;
                                fp_changed = true;
                            }
                        }
                        _ => {}
                    }
                    if d != inst_dep[id as usize] {
                        inst_dep[id as usize] = d;
                        fp_changed = true;
                    }
                }
            }
        }
        // 5. Collect output scalar dependencies from `dx.op.storeOutput.*` (op 5).
        let mut out_dep = vec![0u128; no];
        for b in 0..n {
            if !reached[b] {
                continue;
            }
            for &id in &self.blocks[b].body {
                if let Op::Call(f, ref args) = self.insts[id as usize].op
                    && args.len() >= 5
                    && const_u32(args[0]) == Some(5)
                    && self.funcs[f as usize].name.starts_with("dx.op.storeOutput.")
                {
                    let d = inst_dep[id as usize] | discard_dep;
                    if let Some(sig_id) = const_u32(args[1])
                        && let Some(&(row, col, cols)) = outputs.get(sig_id as usize)
                    {
                        if let Some(r) = row {
                            match (const_u32(args[2]), const_u32(args[3])) {
                                (Some(ri), Some(ci)) => {
                                    let lin = (r as usize + ri as usize) * 4 + usize::from(col) + ci as usize;
                                    if lin < no {
                                        out_dep[lin] |= d;
                                    }
                                }
                                (Some(ri), None) => {
                                    for ci in 0..usize::from(cols) {
                                        let lin = (r as usize + ri as usize) * 4 + usize::from(col) + ci;
                                        if lin < no {
                                            out_dep[lin] |= d;
                                        }
                                    }
                                }
                                (None, _) => {
                                    for od in &mut out_dep {
                                        *od |= d;
                                    }
                                }
                            }
                        }
                    } else {
                        for od in &mut out_dep {
                            *od |= d;
                        }
                    }
                }
            }
        }
        // 6. Transpose into row-major `[ni * words(no)]` bitmatrix (trailing bits >= no stay 0).
        let words = no.div_ceil(32);
        let mut table = vec![0u32; ni * words];
        for (out_s, &deps) in out_dep.iter().enumerate() {
            if deps == 0 {
                continue;
            }
            let word = out_s / 32;
            let bit = 1u32 << (out_s % 32);
            let mut m = deps & all_in_mask;
            while m != 0 {
                let in_s = m.trailing_zeros() as usize;
                table[in_s * words + word] |= bit;
                m &= m - 1;
            }
        }
        Some(table)
    }

    /// The module as bitcode.
    /// Which instructions are written: every body instruction, the branch
    /// conditions, and whatever they read, transitively (a phi nothing reads
    /// is dropped). A worklist visits each instruction once, so a long chain
    /// of merges costs one pass, not one pass per merge.
    fn live(&self) -> Vec<bool> {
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
        for b in &self.blocks {
            for &i in &b.body {
                mark(&mut live, &mut work, V::Inst(i));
            }
            if let Some(Term::CondBr(c, ..)) = b.term {
                mark(&mut live, &mut work, c);
            }
        }
        while let Some(i) = work.pop() {
            for_each_operand(&self.insts[i as usize].op, |v| {
                mark(&mut live, &mut work, v)
            });
        }
        live
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(b"BC\xC0\xDE");
        w.enter(MODULE_BLOCK, 3);
        w.record(1, &[1]); // VERSION: relative value ids

        // Attribute groups 1-4 and one list per group; 5 the entry's float
        // denormal mode when one is asked for ([`super::f32_denorm`]).
        let denorm = self.f32_denorm;
        w.enter(PARAMATTR_GROUP_BLOCK, 3);
        for (id, kinds) in [
            (1, &[18u64, 20][..]),
            (2, &[18]),
            (3, &[18, 21]),
            (4, &[12, 18]),
        ] {
            let mut r = vec![id, 0xFFFF_FFFF];
            for &k in kinds {
                r.extend([0, k]);
            }
            w.record(3, &r);
        }
        if let Some(mode) = denorm {
            // A string attribute (kind 4): key, 0, value, 0.
            let mut r = vec![5, 0xFFFF_FFFF, 4];
            r.extend(chars("fp32-denorm-mode"));
            r.push(0);
            r.extend(chars(mode));
            r.push(0);
            w.record(3, &r);
        }
        w.exit();
        w.enter(PARAMATTR_BLOCK, 3);
        for id in 1..=if denorm.is_some() { 5 } else { 4 } {
            w.record(2, &[id]);
        }
        w.exit();

        w.enter(TYPE_BLOCK, 4);
        w.record(1, &[self.types.len() as u64]);
        for t in &self.types {
            match t {
                TypeDef::Void => w.record(2, &[]),
                TypeDef::Half => w.record(10, &[]),
                TypeDef::Float => w.record(3, &[]),
                TypeDef::Double => w.record(4, &[]),
                TypeDef::Int(b) => w.record(7, &[u64::from(*b)]),
                TypeDef::Ptr(p, space) => w.record(8, &[u64::from(p.0), u64::from(*space)]),
                TypeDef::Array(n, e) => w.record(11, &[u64::from(*n), u64::from(e.0)]),
                TypeDef::Struct(name, fields) => {
                    let mut r = vec![0];
                    r.extend(fields.iter().map(|f| u64::from(f.0)));
                    match name {
                        Some(n) => {
                            w.record(19, &chars(n));
                            w.record(20, &r);
                        }
                        None => w.record(18, &r),
                    }
                }
                TypeDef::Func(ret, params) => {
                    let mut r = vec![0, u64::from(ret.0)];
                    r.extend(params.iter().map(|p| u64::from(p.0)));
                    w.record(21, &r);
                }
            }
        }
        w.exit();

        w.record(2, &chars("dxil-ms-dx"));
        w.record(
            3,
            &chars(
                "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64",
            ),
        );
        let first_const = (self.globals.len() + self.funcs.len()) as u64;
        for g in &self.globals {
            // [type, address space << 2 | explicit type | constant, init id
            // + 1, linkage (external 0, internal 3), log2 alignment + 1,
            // section]
            let (constant, init, linkage) = match g.init {
                Some(i) => (u64::from(!g.writable), first_const + u64::from(i) + 1, 3),
                None => (0, 0, 0),
            };
            w.record(
                7,
                &[
                    u64::from(g.ty.0),
                    u64::from(g.space) << 2 | 2 | constant,
                    init,
                    linkage,
                    3,
                    0,
                ],
            );
        }
        for f in &self.funcs {
            // [type, cc, isproto, linkage, paramattr, align, section,
            // visibility, gc, unnamed_addr, prologue, dllstorage, comdat, prefix]
            let attr = match f.attr {
                Some(a) => a as u64,
                None if f.body && denorm.is_some() => 5,
                None => 0,
            };
            w.record(
                8,
                &[
                    u64::from(f.ty.0),
                    0,
                    u64::from(!f.body),
                    0,
                    attr,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }

        // Value ids: globals, functions, constants, instructions.
        let globals = self.globals.len() as u32;
        let funcs = globals + self.funcs.len() as u32;
        let const_id = |i: u32| u64::from(funcs + i);
        w.enter(CONSTANTS_BLOCK, 4);
        let mut current = None;
        for (ty, c) in &self.consts {
            if current != Some(*ty) {
                w.record(1, &[u64::from(ty.0)]);
                current = Some(*ty);
            }
            match c {
                Const::Undef => w.record(3, &[]),
                Const::Int(v) => w.record(4, &[signed(*v)]),
                Const::Half(bits) => w.record(6, &[u64::from(*bits)]),
                Const::Float(bits) => w.record(6, &[u64::from(*bits)]),
                Const::Aggregate(ids) => {
                    let r: Vec<u64> = ids.iter().map(|&i| const_id(i)).collect();
                    w.record(7, &r);
                }
            }
        }
        w.exit();

        // Phis nothing reads are left out (one register per phi makes many).
        let live = self.live();

        // Blocks are laid out in reverse postorder, so every block follows
        // its forward predecessors (drivers take a branch to an earlier
        // block for a loop's back edge).
        let succs = |b: usize| successors(self.blocks[b].term);
        let mut seen = vec![false; self.blocks.len()];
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
        let mut pos = vec![u64::MAX; self.blocks.len()];
        for (n, &b) in post.iter().enumerate() {
            pos[b] = n as u64;
        }
        // An empty latch (only a branch back to its loop header) is folded
        // into its one predecessor, so the exiting block is the latch as in
        // DXC's loops; the AMD driver hangs on divergent loops otherwise.
        let mut preds = vec![Vec::new(); self.blocks.len()];
        for &b in &post {
            for &s in succs(b).iter() {
                preds[s].push(b);
            }
        }
        let mut fold = vec![None; self.blocks.len()];
        for &b in &post {
            let blk = &self.blocks[b];
            if let (Some(Term::Br(h)), true, [p]) = (
                blk.term,
                blk.phis.iter().all(|&i| !live[i as usize]) && blk.body.is_empty(),
                &preds[b][..],
            ) && pos[h] < pos[b]
                && !succs(*p).contains(&h)
            {
                fold[b] = Some((*p, h));
            }
        }
        let layout: Vec<usize> = post.into_iter().filter(|&b| fold[b].is_none()).collect();
        let mut pos = vec![u64::MAX; self.blocks.len()];
        for (n, &b) in layout.iter().enumerate() {
            pos[b] = n as u64;
        }
        // Branch targets and phi blocks through folded latches.
        let target = |t: usize| fold[t].map_or(pos[t], |(_, h)| pos[h]);
        let from = |b: usize| fold[b].map_or(pos[b], |(p, _)| pos[p]);

        // Instruction value ids, in layout order.
        let base = funcs + self.consts.len() as u32;
        let mut ids = vec![u32::MAX; self.insts.len()];
        let mut next = base;
        for b in layout.iter().map(|&b| &self.blocks[b]) {
            for &i in b.phis.iter().filter(|&&i| live[i as usize]).chain(&b.body) {
                if !self.is_void(self.insts[i as usize].ty) {
                    ids[i as usize] = next;
                    next += 1;
                }
            }
        }
        let abs = |v: V| -> u32 {
            match v {
                V::Global(i) => i,
                V::Func(i) => globals + i,
                V::Const(i) => funcs + i,
                V::Inst(i) => {
                    let id = ids[i as usize];
                    assert_ne!(id, u32::MAX, "use of a void value");
                    id
                }
            }
        };

        // Collect live blocks requesting `!llvm.loop.unroll.disable` before
        // emitting `METADATA_BLOCK` so each loop gets a distinct self-referencing
        // metadata node without mutating `self.mds`.
        let mut loop_md_by_block: HashMap<usize, Md> = HashMap::new();
        let mut extra_loop_mds: Vec<(u64, Vec<u64>)> = Vec::new();
        let no_unroll_blocks: Vec<usize> = layout
            .iter()
            .copied()
            .filter(|&b| self.blocks[b].no_unroll)
            .collect();
        if !no_unroll_blocks.is_empty() {
            let mut next_md = self.mds.len() as u32;
            let str_id = Md(next_md);
            next_md += 1;
            extra_loop_mds.push((1, chars("llvm.loop.unroll.disable")));
            let prop_id = Md(next_md);
            next_md += 1;
            extra_loop_mds.push((3, vec![u64::from(str_id.0) + 1]));
            for b in no_unroll_blocks {
                let self_id = Md(next_md);
                next_md += 1;
                // `METADATA_DISTINCT_NODE = 5`: `distinct !{!self, !prop}`.
                extra_loop_mds.push((
                    5,
                    vec![u64::from(self_id.0) + 1, u64::from(prop_id.0) + 1],
                ));
                loop_md_by_block.insert(b, self_id);
            }
        }

        w.enter(METADATA_BLOCK, 3);
        for m in &self.mds {
            match m {
                MdDef::Str(s) => w.record(1, &chars(s)),
                MdDef::Value(ty, v) => w.record(2, &[u64::from(ty.0), u64::from(abs(*v))]),
                MdDef::Node(ops) => {
                    let r: Vec<u64> = ops
                        .iter()
                        .map(|o| o.map_or(0, |m| u64::from(m.0) + 1))
                        .collect();
                    w.record(3, &r);
                }
            }
        }
        for (code, ops) in &extra_loop_mds {
            w.record(*code, ops);
        }
        for (name, nodes) in &self.named {
            w.record(4, &chars(name));
            let r: Vec<u64> = nodes.iter().map(|m| u64::from(m.0)).collect();
            w.record(10, &r);
        }
        w.exit();
        // The metadata kinds an LLVM 3.7 module declares, as DXC writes them.
        w.enter(METADATA_BLOCK, 3);
        for (id, kind) in [
            "dbg",
            "tbaa",
            "prof",
            "fpmath",
            "range",
            "tbaa.struct",
            "invariant.load",
            "alias.scope",
            "noalias",
            "nontemporal",
            "llvm.mem.parallel_loop_access",
            "nonnull",
            "dereferenceable",
            "dereferenceable_or_null",
        ]
        .into_iter()
        .enumerate()
        {
            let mut r = vec![id as u64];
            r.extend(chars(kind));
            w.record(6, &r);
        }
        if self.precise_md.is_some() || !loop_md_by_block.is_empty() {
            for (id, kind) in [(14u64, "dx.temp"), (DX_PRECISE_KIND, "dx.precise")] {
                let mut r = vec![id];
                r.extend(chars(kind));
                w.record(6, &r);
            }
            if !loop_md_by_block.is_empty() {
                let mut r = vec![LLVM_LOOP_KIND];
                r.extend(chars("llvm.loop"));
                w.record(6, &r);
            }
        }
        w.exit();

        w.enter(VALUE_SYMTAB_BLOCK, 4);
        let names = self.globals.iter().map(|g| &g.name);
        for (i, name) in names.chain(self.funcs.iter().map(|f| &f.name)).enumerate() {
            let mut r = vec![i as u64];
            r.extend(chars(name));
            w.record(1, &r);
        }
        w.exit();

        w.enter(FUNCTION_BLOCK, 4);
        w.record(1, &[layout.len() as u64]);
        let mut inst_id = base;
        let mut inst_no: u64 = 0;
        let mut attachments: Vec<(u64, u64, u64)> = Vec::new();
        // The operands of variable-length records, reused across them.
        let mut r: Vec<u64> = Vec::new();
        for &b_idx in &layout {
            let b = &self.blocks[b_idx];
            for &i in b.phis.iter().filter(|&&i| live[i as usize]).chain(&b.body) {
                let inst = &self.insts[i as usize];
                if inst.precise
                    && let Some(md) = self.precise_md
                {
                    attachments.push((inst_no, DX_PRECISE_KIND, u64::from(md.0)));
                }
                let rel = |v: V| {
                    let a = abs(v);
                    assert!(a < inst_id, "forward reference outside a phi");
                    u64::from(inst_id - a)
                };
                match &inst.op {
                    Op::Bin(op, a, b) => {
                        if inst.flags != 0
                            && matches!(self.types[inst.ty.0 as usize], TypeDef::Float | TypeDef::Half)
                        {
                            w.record(2, &[rel(*a), rel(*b), *op as u64, u64::from(inst.flags)]);
                        } else {
                            w.record(2, &[rel(*a), rel(*b), *op as u64]);
                        }
                    }
                    Op::Cast(op, v) => w.record(3, &[rel(*v), u64::from(inst.ty.0), *op as u64]),
                    Op::Cmp(p, a, b) => w.record(28, &[rel(*a), rel(*b), u64::from(*p)]),
                    Op::Select(c, t, f) => w.record(29, &[rel(*t), rel(*f), rel(*c)]),
                    Op::Extract(a, idx) => w.record(26, &[rel(*a), u64::from(*idx)]),
                    Op::Call(f, args) => {
                        r.clear();
                        r.extend([0, 1 << 15, u64::from(self.funcs[*f as usize].ty.0)]);
                        r.push(rel(V::Func(*f)));
                        r.extend(args.iter().map(|&a| rel(a)));
                        w.record(34, &r);
                    }
                    Op::Phi(incoming) => {
                        r.clear();
                        r.push(u64::from(inst.ty.0));
                        for &(v, b) in incoming {
                            r.push(signed(i64::from(inst_id) - i64::from(abs(v))));
                            r.push(from(b));
                        }
                        w.record(16, &r);
                    }
                    Op::Gep(ty, p, idx) => {
                        r.clear();
                        r.extend([0, u64::from(ty.0), rel(*p)]);
                        r.extend(idx.iter().map(|&i| rel(i)));
                        w.record(43, &r);
                    }
                    // Alignment 4 (log2 + 1), not volatile.
                    Op::Load(p) => w.record(20, &[rel(*p), u64::from(inst.ty.0), 3, 0]),
                    Op::Store(p, v) => w.record(44, &[rel(*p), rel(*v), 3, 0]),
                    // Sequentially consistent, across threads.
                    Op::AtomicRmw(op, p, v) => {
                        w.record(38, &[rel(*p), rel(*v), *op as u64, 0, 6, 1])
                    }
                    Op::CmpXchg(p, c, n) => {
                        w.record(46, &[rel(*p), rel(*c), rel(*n), 0, 6, 1, 6, 0]);
                    }
                }
                if !self.is_void(inst.ty) {
                    inst_id += 1;
                }
                inst_no += 1;
            }
            match b.term.expect("unterminated block") {
                Term::Ret => w.record(10, &[]),
                Term::Br(t) => w.record(11, &[target(t)]),
                Term::CondBr(c, t, f) => {
                    let a = abs(c);
                    assert!(a < inst_id);
                    w.record(11, &[target(t), target(f), u64::from(inst_id - a)]);
                }
            }
            if let Some(&lmd) = loop_md_by_block.get(&b_idx) {
                attachments.push((inst_no, LLVM_LOOP_KIND, u64::from(lmd.0)));
            }
            inst_no += 1;
        }
        if !attachments.is_empty() {
            w.enter(METADATA_ATTACHMENT_BLOCK, 3);
            for (n, kind, md_id) in attachments {
                w.record(11, &[n, kind, md_id]);
            }
            w.exit();
        }
        w.exit();
        w.exit();
        w.finish()
    }
}

const MODULE_BLOCK: u64 = 8;
const PARAMATTR_BLOCK: u64 = 9;
const PARAMATTR_GROUP_BLOCK: u64 = 10;
const CONSTANTS_BLOCK: u64 = 11;
const FUNCTION_BLOCK: u64 = 12;
const VALUE_SYMTAB_BLOCK: u64 = 14;
const METADATA_BLOCK: u64 = 15;
const METADATA_ATTACHMENT_BLOCK: u64 = 16;
const TYPE_BLOCK: u64 = 17;
const DX_PRECISE_KIND: u64 = 15;
const LLVM_LOOP_KIND: u64 = 16;

/// Calls `f` with every value `op` reads, in operand order.
fn for_each_operand(op: &Op, mut f: impl FnMut(V)) {
    match op {
        Op::Bin(_, a, b) | Op::Cmp(_, a, b) | Op::Store(a, b) | Op::AtomicRmw(_, a, b) => {
            f(*a);
            f(*b);
        }
        Op::Cast(_, v) | Op::Extract(v, _) | Op::Load(v) => f(*v),
        Op::Select(a, b, c) | Op::CmpXchg(a, b, c) => {
            f(*a);
            f(*b);
            f(*c);
        }
        Op::Call(_, args) => args.iter().copied().for_each(f),
        Op::Phi(inc) => inc.iter().for_each(|x| f(x.0)),
        Op::Gep(_, p, idx) => {
            f(*p);
            idx.iter().copied().for_each(f);
        }
    }
}

/// A block's successors (at most two), without allocating.
struct Succs {
    to: [usize; 2],
    len: usize,
}

impl std::ops::Deref for Succs {
    type Target = [usize];
    fn deref(&self) -> &[usize] {
        &self.to[..self.len]
    }
}

fn successors(term: Option<Term>) -> Succs {
    match term {
        Some(Term::Br(t)) => Succs { to: [t, 0], len: 1 },
        Some(Term::CondBr(_, t, f)) => Succs { to: [t, f], len: 2 },
        _ => Succs { to: [0, 0], len: 0 },
    }
}

fn chars(s: &str) -> Vec<u64> {
    s.bytes().map(u64::from).collect()
}

/// LLVM's signed VBR operand: magnitude shifted left, sign in bit 0.
fn signed(v: i64) -> u64 {
    if v >= 0 {
        (v as u64) << 1
    } else {
        (v.unsigned_abs() << 1) | 1
    }
}

/// The bitstream: little-endian 32-bit words filled from bit 0.
#[derive(Default)]
struct Writer {
    words: Vec<u32>,
    cur: u64,
    bits: u32,
    /// Per open block: abbreviation width, index of its length word.
    stack: Vec<(u32, usize)>,
}

impl Writer {
    fn width(&self) -> u32 {
        self.stack.last().map_or(2, |b| b.0)
    }

    fn emit(&mut self, v: u64, width: u32) {
        debug_assert!(width == 64 || v >> width == 0);
        self.cur |= v << self.bits;
        self.bits += width;
        while self.bits >= 32 {
            self.words.push(self.cur as u32);
            self.cur >>= 32;
            self.bits -= 32;
        }
    }

    fn vbr(&mut self, mut v: u64, width: u32) {
        let hi = 1u64 << (width - 1);
        while v >= hi {
            self.emit(v & (hi - 1) | hi, width);
            v >>= width - 1;
        }
        self.emit(v, width);
    }

    fn align(&mut self) {
        if self.bits > 0 {
            self.words.push(self.cur as u32);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.emit(u64::from(x), 8);
        }
    }

    fn enter(&mut self, id: u64, width: u32) {
        self.emit(1, self.width()); // ENTER_SUBBLOCK
        self.vbr(id, 8);
        self.vbr(u64::from(width), 4);
        self.align();
        self.words.push(0);
        self.stack.push((width, self.words.len()));
    }

    fn exit(&mut self) {
        self.emit(0, self.width()); // END_BLOCK
        self.align();
        let (_, start) = self.stack.pop().expect("open block");
        self.words[start - 1] = (self.words.len() - start) as u32;
    }

    /// An unabbreviated record.
    fn record(&mut self, code: u64, ops: &[u64]) {
        self.emit(3, self.width());
        self.vbr(code, 6);
        self.vbr(ops.len() as u64, 6);
        for &o in ops {
            self.vbr(o, 6);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vbr_and_blocks() {
        let mut w = Writer::default();
        w.vbr(5, 6);
        w.vbr(100, 6); // two chunks: 100 = 0b1100100 -> 0b100100 | 32, then 3
        assert_eq!(w.cur, 5 | (0b10_0100 << 6) | (3 << 12));
        let mut w = Writer::default();
        w.enter(8, 3);
        w.record(1, &[1]);
        w.exit();
        let bytes = w.finish();
        // header word, length word, one record word, end word.
        assert_eq!(bytes.len() % 4, 0);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1);
        assert_eq!(signed(-3), 7);
        assert_eq!(signed(2), 4);
    }

    /// A structured shader's shape: `stages` if/else diamonds in a row, each
    /// merge with one phi per register (as the lowering makes them), then a
    /// loop, and a tail that reads only the first `read` registers.
    fn synthetic(regs: usize, stages: usize, read: usize) -> Module {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        let f = m.function("dx.op.synthetic", fty, Some(Attr::ReadNone), false);
        let main_ty = m.func_ty(void, vec![]);
        m.function("main", main_ty, None, true);
        let mut b = m.new_block();
        let mut cur: Vec<V> = (0..regs).map(|r| m.i32(r as u32)).collect();
        for s in 0..stages {
            let c = m.cmp(b, pred::EQ, cur[0], cur[s % regs]);
            let (t, e, j) = (m.new_block(), m.new_block(), m.new_block());
            m.terminate(b, Term::CondBr(c, t, e));
            let x = m.call(t, f, vec![cur[s % regs], cur[(s + 1) % regs]]);
            m.terminate(t, Term::Br(j));
            m.terminate(e, Term::Br(j));
            cur = (0..regs)
                .map(|r| {
                    let p = m.phi(j, i32t);
                    let tv = if r == s % regs { x } else { cur[r] };
                    m.set_phi(p, vec![(tv, t), (cur[r], e)]);
                    p
                })
                .collect();
            b = j;
        }
        // A loop: header phis fed back from an empty latch (which is folded).
        let (head, body, latch, exit) =
            (m.new_block(), m.new_block(), m.new_block(), m.new_block());
        m.terminate(b, Term::Br(head));
        let phis: Vec<V> = (0..regs).map(|_| m.phi(head, i32t)).collect();
        let one = m.i32(1);
        let stepped: Vec<V> = phis
            .iter()
            .map(|&p| m.bin(body, Bin::Add, p, one))
            .collect();
        let c = m.cmp(body, pred::IULT, stepped[0], cur[0]);
        m.terminate(head, Term::Br(body));
        m.terminate(body, Term::CondBr(c, latch, exit));
        m.terminate(latch, Term::Br(head));
        for r in 0..regs {
            m.set_phi(phis[r], vec![(cur[r], b), (stepped[r], latch)]);
        }
        let mut acc = stepped[0];
        for &v in &stepped[1..read.max(1)] {
            acc = m.bin(exit, Bin::Add, acc, v);
        }
        let _ = m.call(exit, f, vec![acc, cur[0]]);
        m.terminate(exit, Term::Ret);
        m
    }

    /// FNV-1a, to pin a written module's exact bytes.
    fn fnv(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// Liveness as `write` computed it before the worklist: whole passes over
    /// the instructions until one changes nothing.
    fn live_by_passes(m: &Module) -> Vec<bool> {
        let mut live = vec![false; m.insts.len()];
        for b in &m.blocks {
            for &i in &b.body {
                live[i as usize] = true;
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = b.term {
                live[c as usize] = true;
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for (i, inst) in m.insts.iter().enumerate() {
                if live[i] {
                    for_each_operand(&inst.op, |v| {
                        if let V::Inst(j) = v
                            && !live[j as usize]
                        {
                            live[j as usize] = true;
                            changed = true;
                        }
                    });
                }
            }
        }
        live
    }

    #[test]
    fn worklist_liveness_matches_passes() {
        for (regs, stages, read) in [(1, 0, 1), (1, 1, 1), (4, 3, 1), (8, 17, 3), (16, 40, 16)] {
            let m = synthetic(regs, stages, read);
            let live = m.live();
            assert_eq!(live, live_by_passes(&m), "{regs} regs x {stages} stages");
        }
    }

    #[test]
    fn unread_phis_are_dropped() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let (entry, join) = (m.new_block(), m.new_block());
        let (a, b) = (m.i32(1), m.i32(2));
        m.terminate(entry, Term::Br(join));
        let read = m.phi(join, i32t);
        let unread = m.phi(join, i32t);
        // A cycle of phis that only feed each other stays dead.
        let cyc_a = m.phi(join, i32t);
        let cyc_b = m.phi(join, i32t);
        m.set_phi(read, vec![(a, entry)]);
        m.set_phi(unread, vec![(b, entry)]);
        m.set_phi(cyc_a, vec![(cyc_b, entry)]);
        m.set_phi(cyc_b, vec![(cyc_a, entry)]);
        let sum = m.bin(join, Bin::Add, read, b);
        m.terminate(join, Term::Ret);
        let ids = |v: V| match v {
            V::Inst(i) => i as usize,
            _ => unreachable!(),
        };
        let live = m.live();
        assert!(live[ids(read)] && live[ids(sum)]);
        assert!(!live[ids(unread)] && !live[ids(cyc_a)] && !live[ids(cyc_b)]);
        assert_eq!(live, live_by_passes(&m));
    }

    #[test]
    fn empty_latch_with_dead_phis_is_folded() {
        // Two identical loops except one has an unread phi in its empty latch;
        // both must fold the latch and emit identical bitcode.
        let build = |with_dead_phi: bool| {
            let mut m = Module::default();
            let i32t = m.int(32);
            let void = m.void();
            let fty = m.func_ty(void, vec![i32t]);
            let f = m.function("sink", fty, Some(Attr::NoUnwind), false);
            let main_ty = m.func_ty(void, vec![]);
            m.function("main", main_ty, None, true);
            let (entry, head, body, latch, exit) = (
                m.new_block(),
                m.new_block(),
                m.new_block(),
                m.new_block(),
                m.new_block(),
            );
            let (z, one, ten) = (m.i32(0), m.i32(1), m.i32(10));
            m.terminate(entry, Term::Br(head));
            let i = m.phi(head, i32t);
            m.terminate(head, Term::Br(body));
            let next = m.bin(body, Bin::Add, i, one);
            let cond = m.cmp(body, pred::IULT, next, ten);
            m.terminate(body, Term::CondBr(cond, latch, exit));
            if with_dead_phi {
                let dead = m.phi(latch, i32t);
                m.set_phi(dead, vec![(next, body)]);
            }
            m.terminate(latch, Term::Br(head));
            m.set_phi(i, vec![(z, entry), (next, latch)]);
            let _ = m.call(exit, f, vec![next]);
            m.terminate(exit, Term::Ret);
            m.write()
        };
        assert_eq!(build(false), build(true));
    }

    #[test]
    fn successors_of_each_terminator() {
        assert!(successors(None).is_empty());
        assert!(successors(Some(Term::Ret)).is_empty());
        assert_eq!(&*successors(Some(Term::Br(7))), &[7]);
        assert_eq!(&*successors(Some(Term::CondBr(V::Const(0), 3, 5))), &[3, 5]);
    }

    /// The written bytes are pinned to what the writer produced before the
    /// worklist and the reused record buffers.
    #[test]
    fn written_bytes_unchanged() {
        for ((regs, stages, read), len, hash) in [
            ((64, 64, 64), 38_916, 0x9586_730c_f953_4a45),
            ((128, 256, 32), 295_952, 0x89e5_de2d_64f0_8785),
        ] {
            let bytes = synthetic(regs, stages, read).write();
            assert_eq!((bytes.len(), fnv(&bytes)), (len, hash), "{regs}x{stages}");
        }
    }

    #[test]
    fn mark_precise_output_marks_position_chain_and_clears_fast_math() {
        let mut m = Module::default();
        let void = m.void();
        let i8t = m.int(8);
        let i32t = m.int(32);
        let f32t = m.float();
        let main_ty = m.func_ty(void, vec![]);
        m.function("main", main_ty, None, true);
        let store_ty = m.func_ty(void, vec![i32t, i32t, i32t, i8t, f32t]);
        let store = m.function("dx.op.storeOutput.f32", store_ty, Some(Attr::NoUnwind), false);
        let fmad_ty = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
        let fmad = m.function("dx.op.tertiary.f32", fmad_ty, Some(Attr::ReadNone), false);

        let b = m.new_block();
        let a = m.f32(1.5f32.to_bits());
        let c = m.f32(2.5f32.to_bits());
        let d = m.f32(3.5f32.to_bits());
        let pos_mul = m.bin_flags(b, Bin::Mul, a, c, 0x18);
        let op46 = m.i32(46);
        let pos_mad = m.call(b, fmad, vec![op46, pos_mul, d, a]);
        let uv_mul = m.bin_flags(b, Bin::Mul, c, d, 0x18);
        let op5 = m.i32(5);
        let id0 = m.i32(0);
        let id1 = m.i32(1);
        let col0 = m.i8(0);
        let _ = m.call(b, store, vec![op5, id0, id0, col0, pos_mad]);
        let _ = m.call(b, store, vec![op5, id1, id0, col0, uv_mul]);
        m.terminate(b, Term::Ret);

        let before = m.write();
        let marked = m.mark_precise_output(0);
        assert_eq!(marked, 2);
        let V::Inst(pm) = pos_mul else { unreachable!() };
        let V::Inst(pd) = pos_mad else { unreachable!() };
        let V::Inst(um) = uv_mul else { unreachable!() };
        assert!(m.insts[pm as usize].precise);
        assert_eq!(m.insts[pm as usize].flags, 0);
        assert!(m.insts[pd as usize].precise);
        assert!(!m.insts[um as usize].precise);
        assert_eq!(m.insts[um as usize].flags, 0x18);
        assert!(m.precise_md.is_some());
        let after = m.write();
        assert!(after.len() > before.len());
    }
}
