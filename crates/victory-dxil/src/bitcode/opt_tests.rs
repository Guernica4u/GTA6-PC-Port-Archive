use super::*;

/// `main` with one block and a function of each kind of effect.
struct Kit {
    m: Module,
    b: usize,
    pure: V,
    reads: V,
    writes: V,
}

fn kit() -> Kit {
    let mut m = Module::default();
    let i32t = m.int(32);
    let void = m.void();
    let fty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(fty);
    let pure = m.function("dx.op.binary.i32", fty, Some(Attr::ReadNone), false);
    let reads = m.function("dx.op.bufferLoad.i32", fty, Some(Attr::ReadOnly), false);
    let writes = m.function("dx.op.bufferStore.i32", fty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    Kit {
        m,
        b,
        pure,
        reads,
        writes,
    }
}

fn body(m: &Module, b: usize) -> usize {
    m.blocks[b].body.len()
}

#[test]
fn unread_results_without_effect_are_dropped() {
    let Kit {
        mut m,
        b,
        pure,
        reads,
        writes,
    } = kit();
    let (one, two) = (m.i32(1), m.i32(2));
    let used = m.call(b, reads, vec![one, two]);
    let dead = m.call(b, reads, vec![two, one]);
    let chain = m.bin(b, Bin::Add, dead, one);
    let _unread = m.call(b, pure, vec![chain, two]);
    // A store's result is unread and stays, with what it reads.
    let kept = m.bin(b, Bin::Add, used, two);
    m.call(b, writes, vec![kept, one]);
    m.terminate(b, Term::Ret);
    m.optimise(DEAD);
    assert_eq!(body(&m, b), 3, "the load, the add and the store");
    m.write();
}

#[test]
fn branch_conditions_and_phi_cycles() {
    let Kit {
        mut m,
        b,
        reads,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let (zero, one) = (m.i32(0), m.i32(1));
    let (head, exit) = (m.new_block(), m.new_block());
    m.terminate(b, Term::Br(head));
    // A counter that decides the branch, and a register that only
    // feeds itself round the loop.
    let count = m.phi(head, i32t);
    let idle = m.phi(head, i32t);
    let next = m.bin(head, Bin::Add, count, one);
    let idle_next = m.call(head, reads, vec![idle, one]);
    let more = m.cmp(head, pred::IULT, next, one);
    m.terminate(head, Term::CondBr(more, head, exit));
    m.set_phi(count, vec![(zero, b), (next, head)]);
    m.set_phi(idle, vec![(zero, b), (idle_next, head)]);
    m.call(exit, writes, vec![zero, one]);
    m.terminate(exit, Term::Ret);
    m.optimise(DEAD);
    assert_eq!(m.blocks[head].phis.len(), 1, "the counter");
    assert_eq!(body(&m, head), 2, "the step and the test");
    assert_eq!(body(&m, exit), 1);
    m.write();
}

#[test]
fn wave_operations_have_no_effect_of_their_own() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let first = k.m.function(
        "dx.op.waveReadLaneFirst.i32",
        fty,
        Some(Attr::NoUnwind),
        false,
    );
    let barrier =
        k.m.function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
    let one = k.m.i32(1);
    k.m.call(k.b, first, vec![one, one]);
    k.m.call(k.b, barrier, vec![one, one]);
    k.m.terminate(k.b, Term::Ret);
    k.m.optimise(DEAD);
    assert_eq!(body(&k.m, k.b), 1, "the barrier");
    // The declarations nothing calls any more are gone, and the call
    // that stayed names its function by the new number.
    let names: Vec<&str> = k.m.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["main", "dx.op.barrier"]);
    let Op::Call(f, _) = k.m.insts[k.m.blocks[k.b].body[0] as usize].op else {
        panic!("a call");
    };
    assert_eq!(k.m.funcs[f as usize].name, "dx.op.barrier");
    k.m.write();
}

/// The operands of each store left in block `b`.
fn stores(m: &Module, b: usize) -> Vec<Vec<V>> {
    m.blocks[b]
        .body
        .iter()
        .filter_map(|&i| match &m.insts[i as usize].op {
            Op::Call(g, args) if m.funcs[*g as usize].name.contains("Store") => {
                Some(args.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn constants_and_identities_fold() {
    let Kit {
        mut m,
        b,
        reads,
        writes,
        ..
    } = kit();
    let (i32t, f32t) = (m.int(32), m.float());
    let (zero, one, all) = (m.i32(0), m.i32(1), m.i32(u32::MAX));
    let x = m.call(b, reads, vec![one, one]);
    // x + 0, -1 & x, x >> 0, x * 1, x | x: all x.
    let a = m.bin(b, Bin::Add, x, zero);
    let a = m.bin(b, Bin::And, all, a);
    let a = m.bin(b, Bin::LShr, a, zero);
    let a = m.bin(b, Bin::Mul, a, one);
    let a = m.bin(b, Bin::Or, a, a);
    // There and back.
    let f = m.cast(b, Cast::Bitcast, a, f32t);
    let a = m.cast(b, Cast::Bitcast, f, i32t);
    // Constants: (262168 >> 16) & 127 = 4, 7 & 31 = 7, -8 >>s 1 = -4.
    let k = m.i32(262168);
    let sixteen = m.i32(16);
    let k = m.bin(b, Bin::LShr, k, sixteen);
    let k127 = m.i32(127);
    let k = m.bin(b, Bin::And, k, k127);
    let minus8 = m.i32(-8i32 as u32);
    let s = m.bin(b, Bin::AShr, minus8, one);
    // A shift by the width is left alone.
    let k32 = m.i32(32);
    let wide = m.bin(b, Bin::Shl, one, k32);
    // A select between a value and itself, and on a constant.
    let c = m.cmp(b, pred::IULT, zero, one);
    let sel = m.select(b, c, a, wide);
    let same = m.select(b, c, sel, sel);
    m.call(b, writes, vec![same, k]);
    m.call(b, writes, vec![s, wide]);
    m.terminate(b, Term::Ret);
    m.optimise(FOLD | DEAD);
    assert_eq!(body(&m, b), 4, "the read, the wide shift and two stores");
    let four = m.i32(4);
    let minus4 = m.i32(-4i32 as u32);
    let stores = stores(&m, b);
    assert_eq!(stores, [vec![x, four], vec![minus4, wide]]);
    m.write();
}

#[test]
fn float_arithmetic_is_not_folded() {
    let Kit {
        mut m, b, writes, ..
    } = kit();
    let f32t = m.float();
    let fty = m.func_ty(f32t, vec![f32t, f32t]);
    let input = m.function("dx.op.loadInput.f32", fty, Some(Attr::ReadNone), false);
    let (zero, one, two) = (m.f32(0), m.f32(1.0f32.to_bits()), m.f32(2.0f32.to_bits()));
    let x = m.call(b, input, vec![zero, zero]);
    let y = m.call(b, input, vec![one, one]);
    let a = m.bin(b, Bin::Add, x, zero);
    let p = m.bin(b, Bin::Mul, a, one);
    // The same sum the other way round is another instruction.
    let xy = m.bin(b, Bin::Add, x, y);
    let yx = m.bin(b, Bin::Add, y, x);
    // Constants compare here: 1 < 2, and nothing equals a NaN.
    let nan = m.f32(f32::NAN.to_bits());
    let lt = m.cmp(b, pred::OLT, one, two);
    let eq = m.cmp(b, pred::OEQ, nan, nan);
    let une = m.cmp(b, pred::UNE, nan, one);
    let sel = m.select(b, lt, xy, yx);
    let sel = m.select(b, eq, p, sel);
    let sel = m.select(b, une, sel, p);
    m.call(b, writes, vec![sel, p]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);
    // Two inputs, x + 0.0, * 1.0, x + y and the store: y + x and the
    // selects are gone.
    assert_eq!(body(&m, b), 6);
    assert_eq!(stores(&m, b), [[xy, p]]);
    m.write();
}

/// entry: `c = x < y`, branch to `then` or `other`, which join.
struct Diamond {
    k: Kit,
    x: V,
    y: V,
    c: V,
    then: usize,
    other: usize,
    join: usize,
}

fn diamond() -> Diamond {
    let mut k = kit();
    let (one, two) = (k.m.i32(1), k.m.i32(2));
    let x = k.m.call(k.b, k.reads, vec![one, one]);
    let y = k.m.call(k.b, k.reads, vec![two, two]);
    let c = k.m.cmp(k.b, pred::IULT, x, y);
    let (then, other, join) = (k.m.new_block(), k.m.new_block(), k.m.new_block());
    k.m.terminate(k.b, Term::CondBr(c, then, other));
    k.m.terminate(then, Term::Br(join));
    k.m.terminate(other, Term::Br(join));
    k.m.terminate(join, Term::Ret);
    Diamond {
        k,
        x,
        y,
        c,
        then,
        other,
        join,
    }
}

#[test]
fn a_value_is_reused_below_its_block_and_not_beside_it() {
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                pure,
                writes,
                ..
            },
        x,
        y,
        then,
        other,
        join,
        ..
    } = diamond();
    // The entry's value again in a branch; a branch's value again in
    // the other branch and in the join (neither is on every path).
    let top = m.call(b, pure, vec![x, y]);
    m.call(b, writes, vec![top, top]);
    let again = m.call(then, pure, vec![x, y]);
    let side = m.bin(then, Bin::Add, y, x);
    m.call(then, writes, vec![again, side]);
    let beside = m.bin(other, Bin::Add, x, y);
    m.call(other, writes, vec![beside, beside]);
    let after = m.bin(join, Bin::Add, x, y);
    m.call(join, writes, vec![after, after]);
    m.optimise(REUSE);
    assert_eq!(stores(&m, then), [[top, side]]);
    assert_eq!(body(&m, then), 2);
    assert_eq!(body(&m, other), 2);
    assert_eq!(body(&m, join), 2);
    m.write();
}

#[test]
fn a_size_query_is_not_reused() {
    let Diamond {
        k: Kit { mut m, b, writes, .. },
        x,
        y,
        then,
        ..
    } = diamond();
    let i32t = m.int(32);
    let fty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(fty);
    let dims = m.function("dx.op.getDimensions", fty, Some(Attr::ReadOnly), false);
    let top = m.call(b, dims, vec![x, y]);
    m.call(b, writes, vec![top, top]);
    let again = m.call(then, dims, vec![x, y]);
    m.call(then, writes, vec![again, again]);
    m.optimise(REUSE);
    assert_eq!(stores(&m, then), [[again, again]]);
    assert_eq!(body(&m, then), 2);
    m.write();
}

#[test]
fn a_branch_taken_says_what_its_condition_is() {
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                reads,
                writes,
                ..
            },
        x,
        y,
        c,
        then,
        other,
        join,
    } = diamond();
    let three = m.i32(3);
    let d = m.call(b, reads, vec![three, three]);
    let d = m.cmp(b, pred::NE, d, three);
    let both = m.bin(b, Bin::And, c, d);
    // Behind the branch: the condition again (a guard), its opposite
    // comparison, and a guarded write.
    let guard = m.bin(then, Bin::And, c, d);
    let old = m.select(then, guard, x, y);
    let not = m.cmp(then, pred::IUGE, x, y);
    let new = m.select(then, not, y, old);
    m.call(then, writes, vec![new, new]);
    let kept = m.select(other, c, x, y);
    m.call(other, writes, vec![kept, kept]);
    // After the join nothing is known.
    let open = m.select(join, c, x, y);
    m.call(join, writes, vec![open, open]);
    m.optimise(FOLD | FACTS);
    // then: select(d, x, y) and the store; other: y is stored.
    assert_eq!(body(&m, then), 2);
    let V::Inst(sel) = stores(&m, then)[0][0] else {
        panic!()
    };
    assert!(matches!(m.insts[sel as usize].op, Op::Select(g, a, z) if (g, a, z) == (d, x, y)));
    assert_eq!(stores(&m, other), [[y, y]]);
    assert_eq!(body(&m, join), 2);
    let _ = both;
    m.write();

    // Both terms of an `and` that held hold behind it.
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                reads,
                writes,
                ..
            },
        x,
        y,
        c,
        ..
    } = diamond();
    let three = m.i32(3);
    let d = m.call(b, reads, vec![three, three]);
    let d = m.cmp(b, pred::NE, d, three);
    let both = m.bin(b, Bin::And, c, d);
    let (inner, out) = (m.new_block(), m.new_block());
    m.terminate(b, Term::CondBr(both, inner, out));
    let a = m.select(inner, c, x, y);
    let z = m.select(inner, d, a, y);
    m.call(inner, writes, vec![z, z]);
    m.terminate(inner, Term::Br(out));
    // Where the `and` did not hold either term may.
    let w = m.select(out, d, x, y);
    m.call(out, writes, vec![w, w]);
    m.terminate(out, Term::Ret);
    m.optimise(FOLD | FACTS);
    assert_eq!(stores(&m, inner), [[x, x]]);
    assert_eq!(body(&m, out), 2);
    m.write();
}

#[test]
fn a_branch_on_a_constant_goes_one_way() {
    let Diamond {
        k: Kit {
            mut m, b, writes, ..
        },
        x,
        y,
        c,
        then,
        other,
        join,
    } = diamond();
    let i32t = m.int(32);
    // Behind the branch the same test again: its other side is never
    // run, and the join behind it has one value.
    let (deep, never, meet) = (m.new_block(), m.new_block(), m.new_block());
    m.terminate(then, Term::CondBr(c, deep, never));
    m.terminate(deep, Term::Br(meet));
    m.call(never, writes, vec![y, y]);
    m.terminate(never, Term::Br(meet));
    let p = m.phi(meet, i32t);
    m.set_phi(p, vec![(x, deep), (y, never)]);
    m.call(meet, writes, vec![p, p]);
    m.terminate(meet, Term::Br(join));
    let q = m.phi(join, i32t);
    m.set_phi(q, vec![(p, meet), (y, other)]);
    m.call(join, writes, vec![q, q]);
    m.optimise(ALL);
    // `simplify_cfg` bypasses empty `then` and `deep` trampolines into
    // single-predecessor `meet` so `entry` branches straight to `meet`, while
    // `other` (critical edge into 2-pred `join`) is preserved.
    assert!(matches!(m.blocks[b].term, Some(Term::CondBr(_, t, f)) if t == meet && f == other));
    assert_eq!(stores(&m, meet), [[x, x]]);
    assert!(m.blocks[meet].phis.is_empty());
    assert_eq!(body(&m, never), 0, "emptied: nothing reaches it");
    let Op::Phi(incoming) = &m.insts[m.blocks[join].phis[0] as usize].op else {
        panic!()
    };
    assert_eq!(incoming, &vec![(x, meet), (y, other)]);
    m.write();
}

#[test]
fn a_read_is_reused_within_its_block_until_a_store() {
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                reads,
                writes,
                ..
            },
        x,
        y,
        then,
        ..
    } = diamond();
    let i32t = m.int(32);
    // The entry reads (1, 1) for x: again in the entry it is x; in the
    // next block it is read again.
    let one = m.i32(1);
    let again = m.call(b, reads, vec![one, one]);
    m.call(b, writes, vec![again, y]);
    let after = m.call(b, reads, vec![one, one]);
    let twice = m.call(b, reads, vec![one, one]);
    let sum = m.bin(b, Bin::Add, after, twice);
    m.call(b, writes, vec![sum, sum]);
    let below = m.call(then, reads, vec![one, one]);
    m.call(then, writes, vec![below, below]);
    // A constant buffer cannot change: one load for the function.
    let cfty = m.func_ty(i32t, vec![i32t, i32t]);
    let cb = m.function(
        "dx.op.cbufferLoadLegacy.i32",
        cfty,
        Some(Attr::ReadOnly),
        false,
    );
    let top = m.call(b, cb, vec![one, one]);
    m.call(b, writes, vec![top, top]);
    let under = m.call(then, cb, vec![one, one]);
    m.call(then, writes, vec![under, under]);
    m.optimise(REUSE | LOADS);
    let stores = stores(&m, b);
    assert_eq!(stores[0], [x, y], "the second read is the first");
    let V::Inst(sum) = stores[1][0] else { panic!() };
    assert!(
        matches!(m.insts[sum as usize].op, Op::Bin(Bin::Add, a, z) if a == after && z == after),
        "read again after the store, once"
    );
    assert_eq!(stores[2], [top, top]);
    assert_eq!(
        super::tests::stores(&m, then),
        [vec![below, below], vec![top, top]]
    );
    m.write();
}

#[test]
fn raw_srv_reuse_requires_dominance_and_an_unbroken_memory_region() {
    for (uav, write, back_edge, different_offset, same) in [
        (false, false, false, false, true),
        (false, true, false, false, false),
        (false, false, true, false, false),
        (true, false, false, false, false),
        (false, false, false, true, false),
    ] {
        let Diamond {
            k: Kit { mut m, b, writes, .. },
            then,
            other,
            join,
            x,
            y,
            c,
        } = diamond();
        let i32t = m.int(32);
        let props = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let ty = m.func_ty(i32t, vec![i32t, i32t, props]);
        let annotate = m.function("dx.op.annotateHandle", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let load = m.function("dx.op.rawBufferLoad.i32", ty, Some(Attr::ReadOnly), false);
        let (op, zero) = (m.i32(216), m.i32(0));
        let kind = m.i32(if uav { 0x100b } else { 11 });
        let desc = m.aggregate(props, &[kind, zero]);
        let h = m.call(b, annotate, vec![op, x, desc]);
        let op = m.i32(139);
        let first = m.call(b, load, vec![op, h, x]);
        if write {
            m.call(other, writes, vec![x, y]);
        }
        if back_edge {
            let tail = m.new_block();
            m.terminate(join, Term::CondBr(c, then, tail));
            m.terminate(tail, Term::Ret);
            // The next iteration observes this store before reaching join.
            m.call(then, writes, vec![y, x]);
        }
        let second = m.call(join, load, vec![op, h, if different_offset { y } else { x }]);
        m.call(join, writes, vec![first, second]);
        m.optimise(DOM_LOADS);
        assert_eq!(stores(&m, join), [vec![first, if same { first } else { second }]]);
    }
}

/// The page directory a title-memory access is lowered through
/// (`victory-shader`'s `Lower::memory_lookup`) is the host's copy on the
/// card: a store a shader makes cannot change an entry, so the lowering marks
/// its read pure (`Module::mark_pure`) and one lookup serves the next across
/// a store on a branch (the fault note of a page without a copy is such a
/// store). PR #166 of `lobomfz/VIctory-xmem`, via the closed
/// `xmem-windows-ports` branch.
#[test]
fn a_read_marked_pure_is_reused_past_a_store_on_a_branch() {
    for marked in [true, false] {
        let Diamond {
            k:
                Kit {
                    mut m,
                    b,
                    reads,
                    writes,
                    ..
                },
            other,
            join,
            x,
            y,
            ..
        } = diamond();
        let first = m.call(b, reads, vec![x, y]);
        m.call(other, writes, vec![x, y]);
        let second = m.call(join, reads, vec![x, y]);
        let elsewhere = m.call(join, reads, vec![y, x]);
        if marked {
            for v in [first, second, elsewhere] {
                m.mark_pure(v);
            }
        }
        m.call(join, writes, vec![first, second]);
        m.call(join, writes, vec![first, elsewhere]);
        m.optimise(REUSE | LOADS);
        assert_eq!(
            stores(&m, join),
            [
                vec![first, if marked { first } else { second }],
                vec![first, elsewhere]
            ]
        );
        m.write();
    }
}

#[test]
fn a_join_of_one_value_and_two_equal_joins() {
    let Diamond {
        k: Kit { mut m, writes, .. },
        x,
        y,
        then,
        other,
        join,
        ..
    } = diamond();
    let i32t = m.int(32);
    let one = m.phi(join, i32t);
    m.set_phi(one, vec![(x, then), (x, other)]);
    let p = m.phi(join, i32t);
    m.set_phi(p, vec![(x, then), (y, other)]);
    let q = m.phi(join, i32t);
    m.set_phi(q, vec![(y, other), (x, then)]);
    m.call(join, writes, vec![one, p]);
    let sum = m.bin(join, Bin::Add, p, q);
    m.call(join, writes, vec![sum, q]);
    m.optimise(FOLD | REUSE);
    assert_eq!(
        m.blocks[join].phis,
        [match p {
            V::Inst(i) => i,
            _ => unreachable!(),
        }]
    );
    let stores = stores(&m, join);
    assert_eq!(stores[0], [x, p]);
    assert_eq!(stores[1][1], p);
    m.write();
}

// ---- the passes against an interpreter, on random programs ----

/// Runs `m` on `inputs`: the stores it makes, in order (and how it
/// ended). Reads a value before its definition ran: a panic.
fn run(m: &Module, inputs: &[u32]) -> Vec<(String, Vec<u64>)> {
    let mut vals: Vec<Option<u64>> = vec![None; m.insts.len()];
    let mut memory = [0u64; 16];
    let mut trace = Vec::new();
    let eval = |vals: &[Option<u64>], v: V| -> u64 {
        match v {
            V::Inst(i) => vals[i as usize].expect("a value defined before its use"),
            V::Const(c) => {
                match (&m.consts[c as usize].1, m.int_bits(m.consts[c as usize].0)) {
                    (Const::Int(x), Some(bits)) => *x as u64 & mask(bits),
                    (Const::Float(bits), _) => u64::from(*bits),
                    _ => 0,
                }
            }
            _ => panic!("a global or function as a value"),
        }
    };
    let (mut b, mut from) = (0usize, usize::MAX);
    for _ in 0..4000 {
        let blk = &m.blocks[b];
        // Joins take their values together, before any is assigned.
        let joined: Vec<(u32, u64)> = blk
            .phis
            .iter()
            .map(|&p| {
                let Op::Phi(incoming) = &m.insts[p as usize].op else {
                    panic!("a join")
                };
                let v = incoming
                    .iter()
                    .find(|x| x.1 == from)
                    .expect("a value for the edge taken");
                (p, eval(&vals, v.0))
            })
            .collect();
        for (p, x) in joined {
            vals[p as usize] = Some(x);
        }
        for &i in &blk.body {
            let inst = &m.insts[i as usize];
            let bits = m.int_bits(inst.ty);
            let float = |x: u64| f32::from_bits(x as u32);
            let r = match &inst.op {
                Op::Bin(op, x, y) => {
                    let (x, y) = (eval(&vals, *x), eval(&vals, *y));
                    match bits {
                        Some(bits) => {
                            let r = match op {
                                Bin::Add => x.wrapping_add(y),
                                Bin::Sub => x.wrapping_sub(y),
                                Bin::Mul => x.wrapping_mul(y),
                                Bin::And => x & y,
                                Bin::Or => x | y,
                                Bin::Xor => x ^ y,
                                Bin::Shl => x << y,
                                Bin::LShr => x >> y,
                                Bin::AShr => (signed(bits, x) >> y) as u64,
                                _ => panic!("no divisions here"),
                            };
                            r & mask(bits)
                        }
                        None => {
                            let (x, y) = (float(x), float(y));
                            let r = match op {
                                Bin::Add => x + y,
                                Bin::Sub => x - y,
                                _ => x * y,
                            };
                            u64::from(r.to_bits())
                        }
                    }
                }
                Op::Cmp(p, x, y) => {
                    let wide = m.int_bits(m.type_of(*x));
                    let (x, y) = (eval(&vals, *x), eval(&vals, *y));
                    let holds = match wide {
                        Some(bits) => {
                            let (sx, sy) = (signed(bits, x), signed(bits, y));
                            match *p {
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
                        }
                        None => {
                            let (x, y) = (float(x), float(y));
                            if x.is_nan() || y.is_nan() {
                                p & 8 != 0
                            } else {
                                (p & 1 != 0 && x == y)
                                    || (p & 2 != 0 && x > y)
                                    || (p & 4 != 0 && x < y)
                            }
                        }
                    };
                    u64::from(holds)
                }
                Op::Select(c, t, f) => {
                    if eval(&vals, *c) != 0 {
                        eval(&vals, *t)
                    } else {
                        eval(&vals, *f)
                    }
                }
                Op::Cast(op, x) => {
                    let from_bits = m.int_bits(m.type_of(*x));
                    let x = eval(&vals, *x);
                    match (op, from_bits, bits) {
                        (Cast::Bitcast, _, _) => x,
                        (Cast::ZExt, _, _) => x,
                        (Cast::SExt, Some(f), Some(t)) => signed(f, x) as u64 & mask(t),
                        (Cast::Trunc, _, Some(t)) => x & mask(t),
                        _ => panic!("a cast the generator does not make"),
                    }
                }
                Op::Call(f, args) => {
                    let a: Vec<u64> = args.iter().map(|&v| eval(&vals, v)).collect();
                    let name = m.funcs[*f as usize].name.as_str();
                    match name {
                        "dx.op.loadInput.i32" => {
                            u64::from(inputs[(a[0] ^ a[1]) as usize % inputs.len()])
                        }
                        "dx.op.binary.i32" => a[0].min(a[1]),
                        "dx.op.cbufferLoadLegacy.i32" => u64::from(
                            inputs[a[0] as usize % inputs.len()].rotate_left(a[1] as u32 & 31),
                        ),
                        "dx.op.bufferLoad.i32" => memory[(a[0] ^ a[1]) as usize % 16],
                        "dx.op.waveReadLaneFirst.i32" => a[0] ^ a[1],
                        _ => {
                            memory[a[0] as usize % 16] = a[1];
                            trace.push((name.to_owned(), a));
                            0
                        }
                    }
                }
                _ => panic!("an instruction the generator does not make"),
            };
            vals[i as usize] = Some(r);
        }
        from = b;
        b = match blk.term.expect("a terminator") {
            Term::Ret => {
                trace.push(("ret".into(), Vec::new()));
                return trace;
            }
            Term::Br(t) => t,
            Term::CondBr(c, t, f) => {
                if eval(&vals, c) != 0 {
                    t
                } else {
                    f
                }
            }
        };
    }
    trace.push(("still running".into(), Vec::new()));
    trace
}

/// A random structured program over a few registers, as the lowering
/// makes them: every register joined at every join, conditions tested
/// again behind their branch, values computed again.
struct Gen {
    k: Kit,
    rng: u64,
    regs: Vec<V>,
    conds: Vec<V>,
    cur: usize,
    input: V,
    table: V,
    wave: V,
    /// The operands of the block's last read (to read the place again,
    /// and to store to it).
    last: Option<(V, V)>,
}

impl Gen {
    fn next(&mut self, n: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) % n
    }

    fn reg(&mut self) -> V {
        let n = self.next(self.regs.len() as u64) as usize;
        self.regs[n]
    }

    /// A register or a small constant.
    fn value(&mut self) -> V {
        match self.next(4) {
            0 => {
                let k = [0u32, 1, 2, 31, u32::MAX, 0x8000_0000, 7][self.next(7) as usize];
                self.k.m.i32(k)
            }
            _ => self.reg(),
        }
    }

    fn cond(&mut self) -> V {
        let c = self.cur;
        let made = match self.next(6) {
            0 if !self.conds.is_empty() => {
                let n = self.next(self.conds.len() as u64) as usize;
                return self.conds[n];
            }
            1 if self.conds.len() > 1 => {
                let (a, b) = (
                    self.next(self.conds.len() as u64),
                    self.next(self.conds.len() as u64),
                );
                let op = [Bin::And, Bin::Or, Bin::Xor][self.next(3) as usize];
                self.k
                    .m
                    .bin(c, op, self.conds[a as usize], self.conds[b as usize])
            }
            2 if !self.conds.is_empty() => {
                let n = self.next(self.conds.len() as u64) as usize;
                let t = self.k.m.bool(true);
                self.k.m.bin(c, Bin::Xor, self.conds[n], t)
            }
            _ => {
                let p = pred::EQ + self.next(10) as u8;
                let (x, y) = (self.reg(), self.value());
                self.k.m.cmp(c, p, x, y)
            }
        };
        self.conds.push(made);
        made
    }

    fn statement(&mut self) {
        let c = self.cur;
        let d = self.next(self.regs.len() as u64) as usize;
        let i32t = self.k.m.int(32);
        let f32t = self.k.m.float();
        let r = match self.next(14) {
            0..=3 => {
                let op = [Bin::Add, Bin::Sub, Bin::Mul, Bin::And, Bin::Or, Bin::Xor]
                    [self.next(6) as usize];
                let (x, y) = (self.value(), self.value());
                self.k.m.bin(c, op, x, y)
            }
            4 => {
                let op = [Bin::Shl, Bin::LShr, Bin::AShr][self.next(3) as usize];
                let x = self.value();
                let by = self.next(32) as u32;
                let by = self.k.m.i32(by);
                self.k.m.bin(c, op, x, by)
            }
            5 | 6 => {
                // A guarded write: the old value where the guard fails.
                let g = self.cond();
                let x = self.value();
                self.k.m.select(self.cur, g, x, self.regs[d])
            }
            7 => {
                let (x, y) = (self.value(), self.value());
                let f = [self.k.pure, self.input, self.table, self.wave][self.next(4) as usize];
                self.k.m.call(c, f, vec![x, y])
            }
            8 | 9 => {
                let again = self.next(2) == 0;
                let (x, y) = match self.last {
                    Some(last) if again => last,
                    _ => (self.value(), self.value()),
                };
                self.last = Some((x, y));
                self.k.m.call(c, self.k.reads, vec![x, y])
            }
            10 => {
                // A store, half the time to the place read last.
                let (mut x, y) = (self.value(), self.value());
                let there = self.next(2) == 0;
                if let Some((a, b)) = self.last
                    && there
                {
                    x = self.k.m.bin(c, Bin::Xor, a, b);
                }
                self.k.m.call(c, self.k.writes, vec![x, y]);
                return;
            }
            11 => {
                // Float arithmetic, read back as bits.
                let (x, y) = (self.value(), self.value());
                let (x, y) = (
                    self.k.m.cast(c, Cast::Bitcast, x, f32t),
                    self.k.m.cast(c, Cast::Bitcast, y, f32t),
                );
                let op = [Bin::Add, Bin::Sub, Bin::Mul][self.next(3) as usize];
                let f = self.k.m.bin(c, op, x, y);
                if self.next(2) == 0 {
                    let p = self.next(16) as u8;
                    let t = self.k.m.cmp(c, p, f, y);
                    self.conds.push(t);
                }
                self.k.m.cast(c, Cast::Bitcast, f, i32t)
            }
            12 => {
                let g = self.cond();
                self.k.m.cast(self.cur, Cast::ZExt, g, i32t)
            }
            _ => {
                let x = self.value();
                let f = self.k.m.cast(c, Cast::Bitcast, x, f32t);
                self.k.m.cast(c, Cast::Bitcast, f, i32t)
            }
        };
        self.regs[d] = r;
    }

    fn code(&mut self, depth: u32) {
        for _ in 0..1 + self.next(6) {
            match self.next(8) {
                0 | 1 if depth > 0 => self.branch(depth - 1),
                2 if depth > 0 => self.repeat(depth - 1),
                _ => self.statement(),
            }
        }
    }

    /// if / else, every register joined.
    fn branch(&mut self, depth: u32) {
        let c = self.cond();
        let i32t = self.k.m.int(32);
        let (then, other, join) = (
            self.k.m.new_block(),
            self.k.m.new_block(),
            self.k.m.new_block(),
        );
        self.k.m.terminate(self.cur, Term::CondBr(c, then, other));
        let (before, known) = (self.regs.clone(), self.conds.len());
        self.cur = then;
        self.last = None;
        self.code(depth);
        let (then_regs, then_end) = (std::mem::replace(&mut self.regs, before), self.cur);
        self.k.m.terminate(then_end, Term::Br(join));
        self.conds.truncate(known);
        self.cur = other;
        self.last = None;
        if self.next(3) != 0 {
            self.code(depth);
        }
        let other_end = self.cur;
        self.k.m.terminate(other_end, Term::Br(join));
        self.conds.truncate(known);
        for (r, &t) in then_regs.iter().enumerate() {
            let p = self.k.m.phi(join, i32t);
            self.k
                .m
                .set_phi(p, vec![(t, then_end), (self.regs[r], other_end)]);
            self.regs[r] = p;
        }
        self.cur = join;
        self.last = None;
    }

    /// A loop that runs at most a few times, every register joined at
    /// its head.
    fn repeat(&mut self, depth: u32) {
        let i32t = self.k.m.int(32);
        let (head, exit) = (self.k.m.new_block(), self.k.m.new_block());
        let before = self.cur;
        self.k.m.terminate(before, Term::Br(head));
        let entering = self.regs.clone();
        let joins: Vec<V> = (0..self.regs.len())
            .map(|_| self.k.m.phi(head, i32t))
            .collect();
        let count = self.k.m.phi(head, i32t);
        self.regs = joins.clone();
        let known = self.conds.len();
        self.cur = head;
        self.last = None;
        self.code(depth);
        let one = self.k.m.i32(1);
        let next = self.k.m.bin(self.cur, Bin::Add, count, one);
        let limit = 1 + self.next(3) as u32;
        let limit = self.k.m.i32(limit);
        let mut more = self.k.m.cmp(self.cur, pred::IULT, next, limit);
        if self.next(2) == 0 {
            let c = self.cond();
            more = self.k.m.bin(self.cur, Bin::And, more, c);
        }
        let latch = self.cur;
        self.k.m.terminate(latch, Term::CondBr(more, head, exit));
        for (r, &p) in joins.iter().enumerate() {
            self.k
                .m
                .set_phi(p, vec![(entering[r], before), (self.regs[r], latch)]);
        }
        let zero = self.k.m.i32(0);
        self.k.m.set_phi(count, vec![(zero, before), (next, latch)]);
        self.conds.truncate(known);
        self.cur = exit;
        self.last = None;
    }
}

fn random_program(seed: u64) -> Module {
    let mut k = kit();
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let input =
        k.m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
    let table = k.m.function(
        "dx.op.cbufferLoadLegacy.i32",
        fty,
        Some(Attr::ReadOnly),
        false,
    );
    let wave = k.m.function(
        "dx.op.waveReadLaneFirst.i32",
        fty,
        Some(Attr::NoUnwind),
        false,
    );
    let b = k.b;
    let mut g = Gen {
        k,
        rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        regs: Vec::new(),
        conds: Vec::new(),
        cur: b,
        input,
        table,
        wave,
        last: None,
    };
    for r in 0..5 {
        let (x, y) = (g.k.m.i32(r), g.k.m.i32(r * 3));
        let v = g.k.m.call(b, input, vec![x, y]);
        g.regs.push(v);
    }
    g.code(3);
    g.code(2);
    // Every register is read at the end.
    for r in 0..g.regs.len() {
        let at = g.k.m.i32(r as u32);
        g.k.m.call(g.cur, g.k.writes, vec![at, g.regs[r]]);
    }
    g.k.m.terminate(g.cur, Term::Ret);
    g.k.m
}

#[test]
fn every_pass_leaves_what_random_programs_store() {
    let mut removed = 0;
    for seed in 1..=400u64 {
        let plain = random_program(seed);
        let inputs: Vec<Vec<u32>> = (0..6u32)
            .map(|n| {
                (0..7u32)
                    .map(|i| match n {
                        0 => 0,
                        1 => i,
                        2 => u32::MAX - i,
                        _ => {
                            (seed as u32 ^ n)
                                .wrapping_mul(0x9E37_79B9)
                                .rotate_left(i * 5)
                                ^ (i << 28)
                        }
                    })
                    .collect()
            })
            .collect();
        let expected: Vec<_> = inputs.iter().map(|i| run(&plain, i)).collect();
        let written: usize = plain
            .blocks
            .iter()
            .map(|b| b.body.len() + b.phis.len())
            .sum();
        for passes in [
            DEAD,
            FOLD,
            REUSE,
            FACTS,
            LOADS,
            FOLD | FACTS,
            FOLD | REUSE | DEAD,
            ALL,
        ] {
            let mut m = random_program(seed);
            m.optimise(passes);
            for (i, want) in inputs.iter().zip(&expected) {
                assert_eq!(&run(&m, i), want, "seed {seed}, passes {passes}");
            }
            if passes == ALL {
                let left: usize = m.blocks.iter().map(|b| b.body.len() + b.phis.len()).sum();
                removed += written - left;
            }
            m.write();
        }
    }
    // The programs are of the wasteful kind: the passes find work.
    assert!(removed > 4000, "{removed} instructions removed");
}

#[test]
fn floor_and_bounded_prove_positive_divisors_and_keep_unsafe_ones_guarded() {
    let mut k = kit();
    let b = k.b;
    let i32t = k.m.int(32);
    let f32t = k.m.float();
    let in_ty = k.m.func_ty(f32t, vec![i32t, i32t]);
    let input = k.m.function("dx.op.loadInput.f32", in_ty, Some(Attr::ReadNone), false);
    let u_ty = k.m.func_ty(f32t, vec![i32t, f32t]);
    let unary = k.m.function("dx.op.unary.f32", u_ty, Some(Attr::ReadNone), false);
    let b_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let binary = k.m.function("dx.op.binary.f32", b_ty, Some(Attr::ReadNone), false);
    let t_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
    let tertiary = k.m.function("dx.op.tertiary.f32", t_ty, Some(Attr::ReadNone), false);

    let load_op = k.m.i32(4);
    let zero = k.m.i32(0);
    let one_i = k.m.i32(1);
    let x = k.m.call(b, input, vec![load_op, zero]);
    let y = k.m.call(b, input, vec![load_op, one_i]);

    let op_abs = k.m.i32(6);
    let op_sat = k.m.i32(7);
    let op_exp2 = k.m.i32(21);
    let op_sqrt = k.m.i32(24);
    let op_rsqrt = k.m.i32(25);
    let op_fmax = k.m.i32(35);
    let op_fmin = k.m.i32(36);
    let op_fma = k.m.i32(46);

    let one = k.m.f32(1.0f32.to_bits());
    let two = k.m.f32(2.0f32.to_bits());
    let eps = k.m.f32(1e-6f32.to_bits());

    // 1. rsqrt(fma(x, x, 1e-6)) — previously failed because floor returned 0.0.
    let fma_sq = k.m.call(b, tertiary, vec![op_fma, x, x, eps]);
    let rsqrt_fma = k.m.call(b, unary, vec![op_rsqrt, fma_sq]);

    // 2. 1.0 / clamp(x, 1e-6, 1.0) = 1.0 / fmin(fmax(x, 1e-6), 1.0).
    let clamped_lo = k.m.call(b, binary, vec![op_fmax, x, eps]);
    let clamped = k.m.call(b, binary, vec![op_fmin, clamped_lo, one]);
    let div_clamped = k.m.bin(b, Bin::SDiv, one, clamped);

    // 3. rsqrt(x*x + y*y + 1e-6).
    let x2 = k.m.bin(b, Bin::Mul, x, x);
    let y2 = k.m.bin(b, Bin::Mul, y, y);
    let x2_y2 = k.m.bin(b, Bin::Add, x2, y2);
    let x2_y2_eps = k.m.bin(b, Bin::Add, x2_y2, eps);
    let rsqrt_sum = k.m.call(b, unary, vec![op_rsqrt, x2_y2_eps]);

    // 4. 1.0 / (abs(x) + 1e-6) and 1.0 / (exp2(saturate(x)) + 1e-6).
    let abs_x = k.m.call(b, unary, vec![op_abs, x]);
    let abs_eps = k.m.bin(b, Bin::Add, abs_x, eps);
    let div_abs = k.m.bin(b, Bin::SDiv, one, abs_eps);

    let sat_x = k.m.call(b, unary, vec![op_sat, x]);
    let exp_sat = k.m.call(b, unary, vec![op_exp2, sat_x]);
    let exp_eps = k.m.bin(b, Bin::Add, exp_sat, eps);
    let div_exp = k.m.bin(b, Bin::SDiv, one, exp_eps);

    // 5. Exact bounded_late: exp2(saturate(x)), sqrt(saturate(x)), saturate(x) / 2.0.
    let sqrt_sat = k.m.call(b, unary, vec![op_sqrt, sat_x]);
    let sat_half = k.m.bin(b, Bin::SDiv, sat_x, two);

    // 6. Unsafe cases that MUST remain non-finite.
    let div_x = k.m.bin(b, Bin::SDiv, one, x);
    let rsqrt_x2 = k.m.call(b, unary, vec![op_rsqrt, x2]);
    let exp_x = k.m.call(b, unary, vec![op_exp2, x]);
    let sqrt_x = k.m.call(b, unary, vec![op_sqrt, x]);
    let x_minus_1 = k.m.bin(b, Bin::Sub, x, one);
    let div_sub = k.m.bin(b, Bin::SDiv, one, x_minus_1);

    k.m.terminate(b, Term::Ret);
    let nf = k.m.nonfinite();

    assert!(k.m.finite_data(rsqrt_fma, &nf), "rsqrt(fma(x, x, 1e-6)) should be finite");
    assert!(k.m.finite_data(div_clamped, &nf), "1 / clamp(x, 1e-6, 1) should be finite");
    assert!(k.m.finite_data(rsqrt_sum, &nf), "rsqrt(x*x + y*y + 1e-6) should be finite");
    assert!(k.m.finite_data(div_abs, &nf), "1 / (abs(x) + 1e-6) should be finite");
    assert!(k.m.finite_data(exp_sat, &nf), "exp2(saturate(x)) should be finite");
    assert!(k.m.finite_data(div_exp, &nf), "1 / (exp2(saturate(x)) + 1e-6) should be finite");

    assert!(k.m.bounded_late(exp_sat), "exp2(saturate(x)) should be bounded");
    assert!(k.m.bounded_late(sqrt_sat), "sqrt(saturate(x)) should be bounded");
    assert!(k.m.bounded_late(sat_half), "saturate(x) / 2.0 should be bounded");

    assert!(!k.m.finite_data(div_x, &nf), "1 / x may divide by zero");
    assert!(!k.m.finite_data(rsqrt_x2, &nf), "rsqrt(x*x) may divide by zero");
    assert!(!k.m.finite_data(exp_x, &nf), "exp2(x) may overflow");
    assert!(!k.m.finite_data(sqrt_x, &nf), "sqrt(x) may take negative input");
    assert!(!k.m.finite_data(div_sub, &nf), "1 / (x - 1) may divide by zero");
    assert!(!k.m.bounded_late(exp_x), "exp2(x) is unbounded");
    assert!(!k.m.bounded_late(sqrt_x), "sqrt(x) is unbounded");
}

#[test]
fn simplify_cfg_contracts_empty_trampolines_and_merges_linear_chains() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let (k0, k1, k2) = (k.m.i32(0), k.m.i32(1), k.m.i32(2));
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let cond = k.m.cmp(k.b, pred::NE, raw, k0);

    let t1 = k.m.new_block();
    let t2 = k.m.new_block();
    let f1 = k.m.new_block();
    let join = k.m.new_block();
    let tail = k.m.new_block();

    // entry -> CondBr(t1, f1); t1 -> t2 -> join (empty chain); f1 -> join (empty); join -> tail
    k.m.terminate(k.b, Term::CondBr(cond, t1, f1));
    k.m.terminate(t1, Term::Br(t2));
    k.m.terminate(t2, Term::Br(join));
    k.m.terminate(f1, Term::Br(join));

    // Phi at join distinguishes t2 vs f1: one critical-edge trampoline must stay,
    // while t1->t2 collapses to a single hop and join->tail merges cleanly.
    let p = k.m.phi(join, i32t);
    k.m.set_phi(p, vec![(k1, t2), (k2, f1)]);
    k.m.terminate(join, Term::Br(tail));
    k.m.call(tail, k.writes, vec![p, raw]);
    k.m.terminate(tail, Term::Ret);

    k.m.optimise(FOLD | DEAD);
    let reached = k.m.reached();
    let live_blocks = reached.iter().filter(|&&r| r).count();
    // t1->t2 collapsed to a single critical-edge hop, critical edges into 2-pred `join`
    // are preserved, and `tail` merged cleanly into `join` (6 -> 4 live blocks).
    assert_eq!(
        live_blocks, 4,
        "expected 4 live blocks after trampoline contraction & linear merge, got {live_blocks}"
    );
    k.m.write();
}

#[test]
fn int_range_prunes_provably_in_bounds_lds_branch() {
    let mut k = kit();
    k.m.threads = Some([64, 1, 1]);
    let i32t = k.m.int(32);
    let zero = k.m.i32(0);
    let four = k.m.i32(4);
    let end = k.m.i32(252);
    let op95 = k.m.i32(95);
    let tid_fn_ty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let tid_fn = k.m.function("dx.op.threadIdInGroup.i32", tid_fn_ty, Some(Attr::ReadNone), false);
    let lds_ty = k.m.array(256, i32t);
    let lds = k.m.global("lds", lds_ty, 3);

    let tid_x = k.m.call(k.b, tid_fn, vec![op95, zero]);
    let idx0 = k.m.bin(k.b, Bin::Mul, tid_x, four);
    let all_in = k.m.cmp(k.b, pred::IULE, idx0, end);
    let fast = k.m.new_block();
    let slow = k.m.new_block();
    let join = k.m.new_block();
    k.m.terminate(k.b, Term::CondBr(all_in, fast, slow));

    let p_fast = k.m.element(fast, lds, idx0);
    let v_fast = k.m.load(fast, p_fast);
    k.m.terminate(fast, Term::Br(join));

    let p_slow = k.m.element(slow, lds, zero);
    let v_slow = k.m.load(slow, p_slow);
    k.m.terminate(slow, Term::Br(join));

    let phi = k.m.phi(join, i32t);
    k.m.set_phi(phi, vec![(v_fast, fast), (v_slow, slow)]);
    k.m.call(join, k.writes, vec![phi, zero]);
    k.m.terminate(join, Term::Ret);

    k.m.optimise(ALL);
    let live_blocks = k.m.reached().iter().filter(|&&r| r).count();
    assert_eq!(live_blocks, 1, "bounded idx0 <= 252 should fold and collapse into 1 block");
    k.m.write();
}

#[test]
fn int_range_overflow_stays_sound() {
    let mut k = kit();
    k.m.threads = Some([64, 1, 1]);
    let i32t = k.m.int(32);
    let tid_fn_ty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let tid_fn = k.m.function("dx.op.threadIdInGroup.i32", tid_fn_ty, Some(Attr::ReadNone), false);
    let (k0, k1, k30, k95, k100, k_max_m1) = (
        k.m.i32(0),
        k.m.i32(1),
        k.m.i32(30),
        k.m.i32(95),
        k.m.i32(100),
        k.m.i32(0xFFFF_FFFE),
    );
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let tid = k.m.call(k.b, tid_fn, vec![k95, k0]);
    // Shift left by 30 on [0..63] may overflow u32 -> must NOT assume bound.
    let overflow_shl = k.m.bin(k.b, Bin::Shl, tid, k30);
    let overflow_add = k.m.bin(k.b, Bin::Add, raw, k1);
    let cmp_shl = k.m.cmp(k.b, pred::IULT, overflow_shl, k100);
    let cmp_add = k.m.cmp(k.b, pred::IULE, overflow_add, k_max_m1);
    k.m.call(k.b, k.writes, vec![cmp_shl, cmp_add]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);
    assert_eq!(body(&k.m, k.b), 7, "potentially overflowing ops must not fold comparisons");
    k.m.write();
}

#[test]
fn int_range_known_zero_low_bits_and_umin() {
    let mut k = kit();
    k.m.threads = Some([64, 1, 1]);
    k.m.wave_size = Some(64);
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t]);
    let tid_fn_ty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let tid_fn = k.m.function("dx.op.threadIdInGroup.i32", tid_fn_ty, Some(Attr::ReadNone), false);
    let lane_fn = k.m.function("dx.op.waveGetLaneIndex", fty, Some(Attr::ReadOnly), false);
    let (k0, k1, k2, k3, k4, k31, k40, k63, k95, k111, kff) = (
        k.m.i32(0),
        k.m.i32(1),
        k.m.i32(2),
        k.m.i32(3),
        k.m.i32(4),
        k.m.i32(31),
        k.m.i32(40),
        k.m.i32(63),
        k.m.i32(95),
        k.m.i32(111),
        k.m.i32(0xFF),
    );
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);

    // `(raw << 1) + 4` has bit 0 == 0, so `& 3 == 3` is impossible (`false`).
    let sh1 = k.m.bin(k.b, Bin::Shl, raw, k1);
    let addr = k.m.bin(k.b, Bin::Add, sh1, k4);
    let within = k.m.bin(k.b, Bin::And, addr, k3);
    let straddles = k.m.cmp(k.b, pred::EQ, within, k3);

    // `(raw << 2) & 3` folds to 0.
    let sh2 = k.m.bin(k.b, Bin::Shl, raw, k2);
    let low2 = k.m.bin(k.b, Bin::And, sh2, k3);

    // `tid & 0xFF` and `UMin(lane, 63)` fold to their operands.
    let tid = k.m.call(k.b, tid_fn, vec![k95, k0]);
    let tid_masked = k.m.bin(k.b, Bin::And, tid, kff);
    let lane = k.m.call(k.b, lane_fn, vec![k111]);
    let umin_63 = k.m.call(k.b, k.pure, vec![k40, lane, k63]);
    let umin_31 = k.m.call(k.b, k.pure, vec![k40, lane, k31]);

    k.m.call(k.b, k.writes, vec![straddles, low2]);
    k.m.call(k.b, k.writes, vec![tid_masked, umin_63]);
    k.m.call(k.b, k.writes, vec![umin_31, lane]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);
    // `raw` itself becomes dead once both bit-pattern checks fold;
    // remaining: tid, lane, umin_31, plus 3 writes = 6 ops.
    let straddles_folded = matches!(
        k.m.insts[k.m.blocks[k.b].body[k.m.blocks[k.b].body.len() - 3] as usize].op,
        Op::Call(_, ref args) if k.m.int_k(args[0]) == Some((1, 0)) && k.m.int_k(args[1]) == Some((32, 0))
    );
    assert!(straddles_folded, "aligned low-bit check and zero mask should fold to false/0");
    assert_eq!(body(&k.m, k.b), 6);
    k.m.write();
}

#[test]
fn int_range_dominator_facts_are_scoped() {
    let mut k = kit();
    let i1t = k.m.int(1);
    let (k0, k1, k4, k16, k60, b_false) = (
        k.m.i32(0),
        k.m.i32(1),
        k.m.i32(4),
        k.m.i32(16),
        k.m.i32(60),
        k.m.bool(false),
    );
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let in_guard = k.m.cmp(k.b, pred::IULT, raw, k16);
    let then_b = k.m.new_block();
    let else_b = k.m.new_block();
    let join_b = k.m.new_block();
    k.m.terminate(k.b, Term::CondBr(in_guard, then_b, else_b));

    let scaled_then = k.m.bin(then_b, Bin::Mul, raw, k4);
    let check_then = k.m.cmp(then_b, pred::IULE, scaled_then, k60);
    k.m.terminate(then_b, Term::Br(join_b));

    k.m.terminate(else_b, Term::Br(join_b));

    let joined_check = k.m.phi(join_b, i1t);
    k.m.set_phi(joined_check, vec![(check_then, then_b), (b_false, else_b)]);
    // Outside `then_b`, `raw` is NOT guaranteed < 16!
    let scaled_after = k.m.bin(join_b, Bin::Mul, raw, k4);
    let check_after = k.m.cmp(join_b, pred::IULE, scaled_after, k60);
    k.m.call(join_b, k.writes, vec![joined_check, check_after]);
    k.m.terminate(join_b, Term::Ret);

    k.m.optimise(ALL);
    // Inside `then_b`, `check_then` folded to `true` (so `scaled_then` became dead);
    // `join_b` must keep `check_after`.
    assert!(body(&k.m, then_b) == 0, "then_b check should fold to true and leave no body");
    assert!(body(&k.m, join_b) >= 3, "join_b must preserve check_after outside dominated branch");
    k.m.write();
}

#[test]
fn int_range_phi_backedge_ignores_loop_body_facts() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let (k0, k1, k4, k7, k8, k40) = (
        k.m.i32(0),
        k.m.i32(1),
        k.m.i32(4),
        k.m.i32(7),
        k.m.i32(8),
        k.m.i32(40),
    );
    let raw0 = k.m.call(k.b, k.reads, vec![k0, k1]);
    let init = k.m.call(k.b, k.pure, vec![k40, raw0, k4]);
    let loop_hdr = k.m.new_block();
    let then_b = k.m.new_block();
    let else_b = k.m.new_block();
    let exit_b = k.m.new_block();
    k.m.terminate(k.b, Term::Br(loop_hdr));

    let p = k.m.phi(loop_hdr, i32t);
    let step = k.m.call(loop_hdr, k.reads, vec![k0, k1]);
    let stop = k.m.call(loop_hdr, k.reads, vec![k1, k0]);
    let step_lt8 = k.m.cmp(loop_hdr, pred::IULT, step, k8);
    k.m.terminate(loop_hdr, Term::CondBr(step_lt8, then_b, else_b));

    // Inside `then_b`, `step < 8` holds (`max_u[step] = 7`), but `p` may have
    // arrived from `else_b` on the previous iteration with `step >= 8`.
    let check_p = k.m.cmp(then_b, pred::IULE, p, k7);
    let check_u32 = k.m.cast(then_b, Cast::ZExt, check_p, i32t);
    k.m.call(then_b, k.writes, vec![check_u32, k0]);
    let done_then = k.m.cmp(then_b, pred::EQ, stop, k0);
    k.m.terminate(then_b, Term::CondBr(done_then, exit_b, loop_hdr));

    let done_else = k.m.cmp(else_b, pred::EQ, stop, k0);
    k.m.terminate(else_b, Term::CondBr(done_else, exit_b, loop_hdr));

    k.m.set_phi(p, vec![(init, k.b), (step, then_b), (step, else_b)]);
    k.m.terminate(exit_b, Term::Ret);

    k.m.optimise(ALL);
    // `check_p` and `check_u32` must stay alive in `then_b`; the write's first arg must not become const 1.
    let write_call = k.m.blocks[then_b].body.iter().find_map(|&id| match &k.m.insts[id as usize].op {
        Op::Call(f, args) if k.m.funcs[*f as usize].name == "dx.op.bufferStore.i32" => Some(args[0]),
        _ => None,
    });
    assert_eq!(k.m.int_k(write_call.expect("write call")), None, "loop phi must not inherit loop-body branch fact on backedge");
    k.m.write();
}

#[test]
fn int_range_wave_bit_counts_use_opcodes_135_and_136_and_i64_countbits() {
    let mut k = kit();
    k.m.wave_size = Some(64);
    let i1t = k.m.int(1);
    let i32t = k.m.int(32);
    let i64t = k.m.int(64);
    let wave_ty = k.m.func_ty(i32t, vec![i32t, i1t]);
    let all_fn = k.m.function("dx.op.waveAllOp", wave_ty, Some(Attr::NoUnwind), false);
    let pfx_fn = k.m.function("dx.op.wavePrefixOp", wave_ty, Some(Attr::NoUnwind), false);
    let cb64_ty = k.m.func_ty(i32t, vec![i32t, i64t]);
    let cb64_fn = k.m.function("dx.op.unaryBits.i64", cb64_ty, Some(Attr::ReadNone), false);
    let (k0, k1, k31, k32, k63, k64, k135, k136) = (
        k.m.i32(0),
        k.m.i32(1),
        k.m.i32(31),
        k.m.i32(32),
        k.m.i32(63),
        k.m.i32(64),
        k.m.i32(135),
        k.m.i32(136),
    );
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let flag = k.m.cmp(k.b, pred::NE, raw, k0);
    let all_bc = k.m.call(k.b, all_fn, vec![k135, flag]);
    let pfx_bc = k.m.call(k.b, pfx_fn, vec![k136, flag]);
    let all_le_64 = k.m.cmp(k.b, pred::IULE, all_bc, k64);
    let all_lt_64 = k.m.cmp(k.b, pred::IULT, all_bc, k64);
    let pfx_lt_64 = k.m.cmp(k.b, pred::IULT, pfx_bc, k64);
    let pfx_lt_63 = k.m.cmp(k.b, pred::IULT, pfx_bc, k63);
    let raw64 = k.m.cast(k.b, Cast::ZExt, raw, i64t);
    let cb64 = k.m.call(k.b, cb64_fn, vec![k31, raw64]);
    let cb64_le_32 = k.m.cmp(k.b, pred::IULE, cb64, k32);
    let cb64_le_64 = k.m.cmp(k.b, pred::IULE, cb64, k64);
    k.m.call(k.b, k.writes, vec![all_le_64, all_lt_64]);
    k.m.call(k.b, k.writes, vec![pfx_lt_64, pfx_lt_63]);
    k.m.call(k.b, k.writes, vec![cb64_le_32, cb64_le_64]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);
    let calls: Vec<(Option<(u32, u64)>, Option<(u32, u64)>)> = k.m.blocks[k.b]
        .body
        .iter()
        .filter_map(|&id| match &k.m.insts[id as usize].op {
            Op::Call(f, args) if k.m.funcs[*f as usize].name == "dx.op.bufferStore.i32" => {
                Some((k.m.int_k(args[0]), k.m.int_k(args[1])))
            }
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0], (Some((1, 1)), None), "waveAllOp(135) is bounded to 0..=64");
    assert_eq!(calls[1], (Some((1, 1)), None), "wavePrefixOp(136) is bounded to 0..=63");
    assert_eq!(calls[2], (None, Some((1, 1))), "i64 countbits(31) is bounded to 0..=64, not 32");
    k.m.write();
}

#[test]
fn bitcast_select_mixed_const_folds() {
    let mut k = kit();
    let f32t = k.m.float();
    let (k0, k1, fzero) = (k.m.i32(0), k.m.i32(1), k.m.f32(0));
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let cond = k.m.cmp(k.b, pred::IULT, raw, k1);
    let as_f = k.m.cast(k.b, Cast::Bitcast, raw, f32t);
    let sel_f = k.m.select(k.b, cond, as_f, fzero);
    let i32t = k.m.int(32);
    let back_i = k.m.cast(k.b, Cast::Bitcast, sel_f, i32t);
    k.m.call(k.b, k.writes, vec![back_i, k0]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);
    let has_bitcast = k.m.blocks[k.b]
        .body
        .iter()
        .any(|&i| matches!(k.m.insts[i as usize].op, Op::Cast(Cast::Bitcast, _)));
    assert!(!has_bitcast, "Bitcast(Select(c, Bitcast(raw), f32(0))) should fold without Bitcast");
    let has_select = k.m.blocks[k.b]
        .body
        .iter()
        .any(|&i| matches!(k.m.insts[i as usize].op, Op::Select(_, a, b) if a == raw && b == k0));
    assert!(has_select, "expected folded integer Select(cond, raw, 0)");
    k.m.write();
}

#[test]
fn is_nan_f32_folds_for_finite_med3() {
    // Part A: strictly bounded float (without `finite_reads`) folds `is_nan_f32`
    // in both operand orders (`abs > inf` -> false, `inf < abs` -> false).
    let mut k = kit();
    let (i32t, f32t) = (k.m.int(32), k.m.float());
    let (k0, k1, kabs, kinf) = (k.m.i32(0), k.m.i32(1), k.m.i32(0x7FFF_FFFF), k.m.i32(0x7F80_0000));
    let raw_int = k.m.call(k.b, k.reads, vec![k0, k1]);
    let bounded_f = k.m.cast(k.b, Cast::UiToFp, raw_int, f32t);
    let bits = k.m.cast(k.b, Cast::Bitcast, bounded_f, i32t);
    let abs = k.m.bin(k.b, Bin::And, bits, kabs);
    let is_nan = k.m.cmp(k.b, pred::IUGT, abs, kinf);
    let is_nan_comm = k.m.cmp(k.b, pred::IULT, kinf, abs);
    k.m.call(k.b, k.writes, vec![is_nan, is_nan_comm]);
    k.m.terminate(k.b, Term::Ret);
    k.m.optimise(ALL);
    let b_false = k.m.bool(false);
    let folded_false = k.m.blocks[k.b].body.iter().any(|&i| {
        matches!(&k.m.insts[i as usize].op, Op::Call(_, args) if args[0] == b_false && args[1] == b_false)
    });
    assert!(folded_false, "strictly bounded float must fold is_nan_f32 to false in both operand orders");
    k.m.write();

    // Part B: arbitrary data reads are NEVER proven finite for `is_nan_f32`
    // (must stay unfolded even when `finite_reads = true`, since BVH boxes,
    // NAN_SCRUB, and HDR_CLAMP depend on catching loaded NaNs).
    for finite_reads in [false, true] {
        let mut m = Module { finite_reads, ..Module::default() };
        let (i32t, i8t, f32t, void) = (m.int(32), m.int(8), m.float(), m.void());
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let p_i8 = m.ptr(i8t);
        let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
        let raw_load_ty = m.func_ty(res_ty, vec![i32t, hty, i32t, i32t, i8t, i32t]);
        let raw_load = m.function("dx.op.rawBufferLoad.f32", raw_load_ty, Some(Attr::ReadOnly), false);
        let write_ty = m.func_ty(void, vec![i32t, i32t]);
        let writes = m.function("dx.op.bufferStore.i32", write_ty, Some(Attr::NoUnwind), false);
        let h_ty = m.func_ty(hty, vec![i32t]);
        let get_h = m.function("dx.op.createHandleFromHeap", h_ty, Some(Attr::ReadNone), false);
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let (k0, k139, m1, k4, iu, kabs, kinf) = (
            m.i32(0),
            m.i32(139),
            m.i8(1),
            m.i32(4),
            m.undef(i32t),
            m.i32(0x7FFF_FFFF),
            m.i32(0x7F80_0000),
        );
        let h = m.call(b, get_h, vec![k0]);
        let ret = m.call(b, raw_load, vec![k139, h, k0, iu, m1, k4]);
        let fval = m.extract(b, ret, 0);
        let bits = m.cast(b, Cast::Bitcast, fval, i32t);
        let abs = m.bin(b, Bin::And, bits, kabs);
        let is_nan = m.cmp(b, pred::IUGT, abs, kinf);
        m.call(b, writes, vec![is_nan, k0]);
        m.terminate(b, Term::Ret);
        m.optimise(ALL);
        let cmp_left = m.blocks[b]
            .body
            .iter()
            .any(|&i| matches!(m.insts[i as usize].op, Op::Cmp(pred::IUGT, _, _)));
        assert!(cmp_left, "rawBufferLoad is_nan_f32 must remain unfolded for finite_reads={finite_reads}");
        m.write();
    }
}

#[test]
fn is_nan_f32_preserved_for_nonfinite() {
    let mut k = kit();
    k.m.finite_reads = true;
    let (i32t, f32t) = (k.m.int(32), k.m.float());
    let (k0, k1, kabs, kinf, knan_bits) = (
        k.m.i32(0),
        k.m.i32(1),
        k.m.i32(0x7FFF_FFFF),
        k.m.i32(0x7F80_0000),
        k.m.i32(0x7FC0_0000),
    );
    let r1 = k.m.call(k.b, k.reads, vec![k0, k1]);
    let r2 = k.m.call(k.b, k.reads, vec![k1, k0]);
    let f1 = k.m.cast(k.b, Cast::UiToFp, r1, f32t);
    let f2 = k.m.cast(k.b, Cast::UiToFp, r2, f32t);
    // Unguarded division may produce Inf or NaN -> must NOT fold is_nan_f32.
    let q = k.m.bin(k.b, Bin::SDiv, f1, f2);
    let q_bits = k.m.cast(k.b, Cast::Bitcast, q, i32t);
    let q_abs = k.m.bin(k.b, Bin::And, q_bits, kabs);
    let q_nan = k.m.cmp(k.b, pred::IUGT, q_abs, kinf);
    // Pure integer arithmetic that may yield NaN bit-patterns must NOT fold either.
    let int_pat = k.m.bin(k.b, Bin::Add, r1, knan_bits);
    let int_abs = k.m.bin(k.b, Bin::And, int_pat, kabs);
    let int_nan = k.m.cmp(k.b, pred::IUGT, int_abs, kinf);
    k.m.call(k.b, k.writes, vec![q_nan, int_nan]);
    k.m.terminate(k.b, Term::Ret);
    k.m.optimise(ALL);
    let cmps = k.m.blocks[k.b]
        .body
        .iter()
        .filter(|&&i| matches!(k.m.insts[i as usize].op, Op::Cmp(pred::IUGT, _, _)))
        .count();
    assert_eq!(cmps, 2, "nonfinite division and integer bit math must keep is_nan_f32 checks");
    k.m.write();
}

#[test]
fn is_nan_f16_preserved_for_data_loads_and_nonfinite() {
    let mut m = Module { finite_reads: true, ..Module::default() };
    let (i32t, i16t, i8t, f32t, f16t, void) = (
        m.int(32),
        m.int(16),
        m.int(8),
        m.float(),
        m.half(),
        m.void(),
    );
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let raw_load_ty = m.func_ty(res_ty, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let raw_load = m.function("dx.op.rawBufferLoad.f32", raw_load_ty, Some(Attr::ReadOnly), false);
    let cvt_ty = m.func_ty(i32t, vec![i32t, f32t]);
    let cvt_f16 = m.function("dx.op.legacyF32ToF16", cvt_ty, Some(Attr::ReadNone), false);
    let h_ty = m.func_ty(hty, vec![i32t]);
    let get_h = m.function("dx.op.createHandleFromHeap", h_ty, Some(Attr::ReadNone), false);
    let write_ty = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", write_ty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    let (k0, k130, k139, m1, k4, iu) = (
        m.i32(0),
        m.i32(130),
        m.i32(139),
        m.i8(1),
        m.i32(4),
        m.undef(i32t),
    );
    let (k16_mask, k16_inf) = (m.int_const(i16t, 0x7FFF), m.int_const(i16t, 0x7C00));
    let h = m.call(b, get_h, vec![k0]);
    let ret = m.call(b, raw_load, vec![k139, h, k0, iu, m1, k4]);
    let f0 = m.extract(b, ret, 0);
    let i0 = m.cast(b, Cast::Bitcast, f0, i32t);
    let t0 = m.cast(b, Cast::Trunc, i0, i16t);
    let h0 = m.cast(b, Cast::Bitcast, t0, f16t);
    let bits_fin = m.cast(b, Cast::Bitcast, h0, i16t);
    let abs_fin = m.bin(b, Bin::And, bits_fin, k16_mask);
    let nan_fin = m.cmp(b, pred::IUGT, abs_fin, k16_inf);

    // Nonfinite f32 division converted via legacyF32ToF16 must stay un-folded.
    let ret1 = m.call(b, raw_load, vec![k139, h, k4, iu, m1, k4]);
    let f1 = m.extract(b, ret1, 0);
    let div = m.bin(b, Bin::SDiv, f0, f1);
    let pk = m.call(b, cvt_f16, vec![k130, div]);
    let t_bad = m.cast(b, Cast::Trunc, pk, i16t);
    let h_bad = m.cast(b, Cast::Bitcast, t_bad, f16t);
    let bits_bad = m.cast(b, Cast::Bitcast, h_bad, i16t);
    let abs_bad = m.bin(b, Bin::And, bits_bad, k16_mask);
    let nan_bad = m.cmp(b, pred::IUGT, abs_bad, k16_inf);

    let z_fin = m.cast(b, Cast::ZExt, nan_fin, i32t);
    let z_bad = m.cast(b, Cast::ZExt, nan_bad, i32t);
    m.call(b, writes, vec![z_fin, z_bad]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);
    let cmps = m.blocks[b]
        .body
        .iter()
        .filter(|&&i| matches!(m.insts[i as usize].op, Op::Cmp(pred::IUGT, _, _)))
        .count();
    assert_eq!(cmps, 2, "both rawBufferLoad+Trunc and nonfinite-derived is_nan_f16 checks must remain");
    m.write();
}

#[test]
fn host_table_reads_hoist_out_of_loops_and_reuse_across_writes() {
    let Kit { mut m, b: pre, writes, .. } = kit();
    let i1t = m.int(1);
    let i8t = m.int(8);
    let i32t = m.int(32);
    let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let create_ty = m.func_ty(i32t, vec![i32t, bind_ty, i32t, i1t]);
    let create = m.function("dx.op.createHandleFromBinding", create_ty, Some(Attr::ReadNone), false);
    let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
    let annotate = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load = m.function("dx.op.rawBufferLoad.i32", load_ty, Some(Attr::ReadOnly), false);
    let gid_ty = m.func_ty(i32t, vec![i32t]);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);

    let slot_c = m.i32(254);
    let space_c = m.i32(1);
    let srv_kind = m.i8(0);
    let bind = m.aggregate(bind_ty, &[slot_c, slot_c, space_c, srv_kind]);
    let (zero, one, limit, eleven) = (m.i32(0), m.i32(1), m.i32(4), m.i32(11));
    let props = m.aggregate(props_ty, &[eleven, zero]);
    let (op_create, op_ann, op_load, f_false) = (m.i32(217), m.i32(216), m.i32(139), m.bool(false));

    let hdr = m.new_block();
    let exit = m.new_block();
    let idx = m.call(pre, gid_fn, vec![zero]);
    m.terminate(pre, Term::Br(hdr));

    let iv = m.phi(hdr, i32t);
    let raw_tbl = m.call(hdr, create, vec![op_create, bind, slot_c, f_false]);
    let tbl = m.call(hdr, annotate, vec![op_ann, raw_tbl, props]);
    let inv_read = m.call(hdr, load, vec![op_load, tbl, idx]);
    let var_read = m.call(hdr, load, vec![op_load, tbl, iv]);
    m.call(hdr, writes, vec![inv_read, var_read]);
    let next_iv = m.bin(hdr, Bin::Add, iv, one);
    m.set_phi(iv, vec![(zero, pre), (next_iv, hdr)]);
    let cond = m.cmp(hdr, pred::IULT, next_iv, limit);
    m.terminate(hdr, Term::CondBr(cond, hdr, exit));
    m.terminate(exit, Term::Ret);

    m.optimise(REUSE);

    let pre_loads = m.blocks[pre]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.rawBufferLoad.i32"))
        .count();
    let hdr_loads = m.blocks[hdr]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.rawBufferLoad.i32"))
        .count();
    assert_eq!(pre_loads, 1, "loop-invariant host table read should hoist to preheader");
    assert_eq!(hdr_loads, 1, "only loop-variant host table read should remain in loop");
}

#[test]
fn empty_and_invariant_wave_waterfalls_and_uniform_reads_collapse() {
    let Kit { mut m, b: entry, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k5 = m.i32(5);
    let k256 = m.i32(256);
    let bfalse = m.bool(false);
    let btrue = m.bool(true);

    let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
    let rlf_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let rlf_fn = m.function("dx.op.waveReadLaneFirst.i32", rlf_ty, Some(Attr::NoUnwind), false);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
    let load_in_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_in_ty, Some(Attr::ReadNone), false);

    // 1. Uniform waveReadLaneFirst + uniform heap handle nonUniformIndex clearing
    let k94 = m.i32(94);
    let k118 = m.i32(118);
    let k218 = m.i32(218);
    let k4 = m.i32(4);
    let gid = m.call(entry, gid_fn, vec![k94, k0]);
    let scaled = m.bin(entry, Bin::Shl, gid, k5);
    let rlf_uni = m.call(entry, rlf_fn, vec![k118, scaled]);
    let nu_h = m.call(entry, heap_fn, vec![k218, rlf_uni, bfalse, btrue]);

    // 2. Empty waveReadLaneFirst waterfall spinloop
    let idx = m.call(entry, load_in, vec![k4, k0, k0]);
    let hdr = m.new_block();
    let exit = m.new_block();
    m.terminate(entry, Term::Br(hdr));
    let i_phi = m.phi(hdr, i32t);
    let rlf = m.call(hdr, rlf_fn, vec![k118, idx]);
    let eq = m.cmp(hdr, pred::EQ, rlf, idx);
    let i_next = m.bin(hdr, Bin::Add, i_phi, k1);
    let bound = m.cmp(hdr, pred::IUGE, i_next, k256);
    let exit_cond = m.bin(hdr, Bin::Or, eq, bound);
    m.terminate(hdr, Term::CondBr(exit_cond, exit, hdr));
    m.set_phi(i_phi, vec![(k0, entry), (i_next, hdr)]);

    m.call(exit, writes, vec![nu_h, idx]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);
    let reached = m.reached();
    assert!(!reached[hdr], "empty waterfall spinloop should collapse");
    for (b, blk) in m.blocks.iter().enumerate() {
        if !reached[b] {
            continue;
        }
        for &id in &blk.body {
            if let Op::Call(f, args) = &m.insts[id as usize].op {
                assert_ne!(m.funcs[*f as usize].name, "dx.op.waveReadLaneFirst.i32");
                if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap" {
                    assert_eq!(m.int_k(args[3]), Some((1, 0)), "uniform heap handle clears nonUniformIndex");
                }
            }
        }
    }
}

#[test]
fn countbits_mask_pair_and_select_facts_fold() {
    let Kit { mut m, b: entry, reads, writes, .. } = kit();
    let i32t = m.int(32);
    let fty = m.func_ty(i32t, vec![i32t, i32t]);
    let unary_bits = m.function("dx.op.unaryBits.i32", fty, Some(Attr::ReadNone), false);
    let (k63, k32, k31, k1, k0, km1) = (m.i32(63), m.i32(32), m.i32(31), m.i32(1), m.i32(0), m.i32(u32::MAX));

    let tid = m.call(entry, reads, vec![k0, k0]);
    let cl = m.bin(entry, Bin::And, tid, k63);
    // Low half countbits
    let sh_lo = m.bin(entry, Bin::And, cl, k31);
    let s1_lo = m.bin(entry, Bin::Shl, k1, sh_lo);
    let sub_lo = m.bin(entry, Bin::Sub, s1_lo, k1);
    let uge_lo = m.cmp(entry, pred::IUGE, cl, k32);
    let sel_lo = m.select(entry, uge_lo, km1, sub_lo);
    let cnt_lo = m.call(entry, unary_bits, vec![k31, sel_lo]);
    // High half countbits
    let ult_cl = m.cmp(entry, pred::IULT, cl, k32);
    let cl_m32 = m.bin(entry, Bin::Sub, cl, k32);
    let below_hi = m.select(entry, ult_cl, k0, cl_m32);
    let sh_hi = m.bin(entry, Bin::And, below_hi, k31);
    let s1_hi = m.bin(entry, Bin::Shl, k1, sh_hi);
    let sub_hi = m.bin(entry, Bin::Sub, s1_hi, k1);
    let uge_hi = m.cmp(entry, pred::IUGE, below_hi, k32);
    let sel_hi = m.select(entry, uge_hi, km1, sub_hi);
    let cnt_hi = m.call(entry, unary_bits, vec![k31, sel_hi]);
    let total = m.bin(entry, Bin::Add, cnt_hi, cnt_lo);
    // Also test add/sub constant cancellation: (total + 17336) - 17336 -> total
    let k17336 = m.i32(17336);
    let plus = m.bin(entry, Bin::Add, total, k17336);
    let cancel = m.bin(entry, Bin::Sub, plus, k17336);
    m.call(entry, writes, vec![cancel, k0]);
    m.terminate(entry, Term::Ret);

    m.optimise(ALL);
    let kept_cb = m.blocks[entry]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.unaryBits.i32"))
        .count();
    assert_eq!(kept_cb, 0, "countbits low+high pair should collapse to console lane");
    let has_17336 = m.blocks[entry].body.iter().any(|&id| match m.insts[id as usize].op {
        Op::Bin(Bin::Add | Bin::Sub, _, k) => m.int_k(k) == Some((32, 17336)),
        _ => false,
    });
    assert!(!has_17336, "add/sub constant pair should cancel");
}

#[test]
fn divergent_heap_handles_do_not_hoist_out_of_loops_or_across_branches() {
    let Kit { mut m, b: entry, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let (k0, k1, k4, k40, k100, k218) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(40),
        m.i32(100),
        m.i32(218),
    );
    let bfalse = m.bool(false);

    let load_in_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_in_ty, Some(Attr::ReadNone), false);
    let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let bin_fn = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);

    // Divergent per-lane index, clamped to heap limit (as with VICTORY_HEAP_FIRST_LANE=0).
    let lane_idx = m.call(entry, load_in, vec![k4, k0, k0]);
    let clamped = m.call(entry, bin_fn, vec![k40, lane_idx, k100]);
    let cond = m.cmp(entry, pred::EQ, lane_idx, k0);

    // 1. Sibling divergent branches each create a uniform handle on `clamped`.
    // Must NOT hoist to `entry` (LCA) because `clamped` is divergent at `entry`.
    let then_b = m.new_block();
    let else_b = m.new_block();
    let join_b = m.new_block();
    m.terminate(entry, Term::CondBr(cond, then_b, else_b));

    let h_then = m.call(then_b, heap_fn, vec![k218, clamped, bfalse, bfalse]);
    m.call(then_b, writes, vec![h_then, k0]);
    m.terminate(then_b, Term::Br(join_b));

    let h_else = m.call(else_b, heap_fn, vec![k218, clamped, bfalse, bfalse]);
    m.call(else_b, writes, vec![h_else, k1]);
    m.terminate(else_b, Term::Br(join_b));

    // 2. Natural loop with a guarded body creating a uniform handle on `clamped`.
    // Must NOT hoist into `join_b` (the preheader) because `clamped` is divergent there.
    let hdr = m.new_block();
    let body = m.new_block();
    let exit = m.new_block();
    m.terminate(join_b, Term::Br(hdr));

    let iv = m.phi(hdr, i32t);
    let m_cond = m.cmp(hdr, pred::EQ, lane_idx, iv);
    m.terminate(hdr, Term::CondBr(m_cond, body, exit));

    let h_loop = m.call(body, heap_fn, vec![k218, clamped, bfalse, bfalse]);
    m.call(body, writes, vec![h_loop, iv]);
    let next_iv = m.bin(body, Bin::Add, iv, k1);
    m.set_phi(iv, vec![(k0, join_b), (next_iv, body)]);
    m.terminate(body, Term::Br(hdr));
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);

    let count_heap_in = |blk: usize| -> usize {
        m.blocks[blk]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.createHandleFromHeap"))
            .count()
    };
    assert_eq!(count_heap_in(entry), 0, "divergent heap handle must not hoist across branches to LCA");
    assert_eq!(count_heap_in(join_b), 0, "divergent heap handle must not hoist out of loop to preheader");
    assert_eq!(count_heap_in(then_b), 1, "then-branch heap handle must remain in then_b");
    assert_eq!(count_heap_in(else_b), 1, "else-branch heap handle must remain in else_b");
    assert_eq!(count_heap_in(body), 1, "loop-body heap handle must remain in body");
}

#[test]
fn wave_read_lane_first_from_divergent_loop_is_not_uniform_at_exit() {
    let Kit { mut m, b: pre, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let (k0, k1, k4, k118, k218) = (m.i32(0), m.i32(1), m.i32(4), m.i32(118), m.i32(218));
    let bfalse = m.bool(false);
    let btrue = m.bool(true);

    let load_in_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_in_ty, Some(Attr::ReadNone), false);
    let rlf_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let rlf_fn = m.function("dx.op.waveReadLaneFirst.i32", rlf_ty, Some(Attr::NoUnwind), false);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);

    let lane_val = m.call(pre, load_in, vec![k4, k0, k0]);
    let hdr = m.new_block();
    let exit = m.new_block();
    m.terminate(pre, Term::Br(hdr));

    let iv = m.phi(hdr, i32t);
    let rlf = m.call(hdr, rlf_fn, vec![k118, lane_val]);
    let matched = m.cmp(hdr, pred::EQ, rlf, lane_val);
    let next_iv = m.bin(hdr, Bin::Add, iv, k1);
    m.set_phi(iv, vec![(k0, pre), (next_iv, hdr)]);
    // Lanes exit on different iterations, so `rlf` holds different per-lane values at `exit`!
    m.terminate(hdr, Term::CondBr(matched, exit, hdr));

    // At `exit`, `rlf` is temporally divergent: `nonUniformIndex` must stay true and
    // a new `waveReadLaneFirst(rlf)` must NOT be eliminated.
    let nu_h = m.call(exit, heap_fn, vec![k218, rlf, bfalse, btrue]);
    let rlf2 = m.call(exit, rlf_fn, vec![k118, rlf]);
    m.call(exit, writes, vec![nu_h, rlf2]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);

    let mut saw_heap = false;
    let mut saw_exit_rlf = false;
    for &id in &m.blocks[exit].body {
        if let Op::Call(f, args) = &m.insts[id as usize].op {
            let name = m.funcs[*f as usize].name.as_str();
            if name == "dx.op.createHandleFromHeap" {
                saw_heap = true;
                assert_eq!(
                    m.int_k(args[3]),
                    Some((1, 1)),
                    "post-loop heap handle from divergent loop's waveReadLaneFirst must keep nonUniformIndex=true"
                );
            } else if name == "dx.op.waveReadLaneFirst.i32" {
                saw_exit_rlf = true;
            }
        }
    }
    assert!(saw_heap, "expected heap handle in exit block");
    assert!(saw_exit_rlf, "post-loop waveReadLaneFirst must not be folded away");
}

#[test]
fn divergent_nonuniform_false_handle_does_not_taint_raw_srv_load_as_uniform() {
    let Kit { mut m, b: entry, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let (k0, k4, k11, k139, k216, k218) = (
        m.i32(0),
        m.i32(4),
        m.i32(11),
        m.i32(139),
        m.i32(216),
        m.i32(218),
    );
    let props = m.aggregate(props_ty, &[k11, k0]);
    let bfalse = m.bool(false);
    let btrue = m.bool(true);

    let load_in_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_in_ty, Some(Attr::ReadNone), false);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
    let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let raw_load = m.function("dx.op.rawBufferLoad.i32", load_ty, Some(Attr::ReadOnly), false);

    // Handle has `nonUniform=false` (e.g. VICTORY_HEAP_FIRST_LANE=0) on a divergent index.
    let lane_idx = m.call(entry, load_in, vec![k4, k0, k0]);
    let h1 = m.call(entry, heap_fn, vec![k218, lane_idx, bfalse, bfalse]);
    let ah1 = m.call(entry, ann_fn, vec![k216, h1, props]);
    let loaded_idx = m.call(entry, raw_load, vec![k139, ah1, k0]);
    // Downstream non-uniform heap handle using `loaded_idx` MUST keep nonUniform=true!
    let h2 = m.call(entry, heap_fn, vec![k218, loaded_idx, bfalse, btrue]);
    m.call(entry, writes, vec![h2, k0]);
    m.terminate(entry, Term::Ret);

    m.optimise(ALL);

    let V::Inst(h2_id) = h2 else { unreachable!() };
    let Op::Call(_, args) = &m.insts[h2_id as usize].op else {
        unreachable!();
    };
    assert_eq!(
        m.int_k(args[3]),
        Some((1, 1)),
        "rawBufferLoad from a divergent nonUniform=false handle must not clear downstream nonUniformIndex"
    );
}

#[test]
fn waterfall_with_divergent_uniform_heap_handle_does_not_collapse() {
    let Kit { mut m, b: pre, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let (k0, k1, k4, k118, k218, k256) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(118),
        m.i32(218),
        m.i32(256),
    );
    let bfalse = m.bool(false);

    let load_in_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_in_ty, Some(Attr::ReadNone), false);
    let rlf_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let rlf_fn = m.function("dx.op.waveReadLaneFirst.i32", rlf_ty, Some(Attr::NoUnwind), false);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);

    let lane_idx = m.call(pre, load_in, vec![k4, k0, k0]);
    let hdr = m.new_block();
    let exit = m.new_block();
    m.terminate(pre, Term::Br(hdr));

    let i_phi = m.phi(hdr, i32t);
    let acc_phi = m.phi(hdr, i32t);
    let rlf = m.call(hdr, rlf_fn, vec![k118, lane_idx]);
    let matched = m.cmp(hdr, pred::EQ, rlf, lane_idx);
    // Uniform handle created inside the waterfall loop on `lane_idx`: collapsing the
    // loop would hoist this into `pre` where `lane_idx` is divergent!
    let h = m.call(hdr, heap_fn, vec![k218, lane_idx, bfalse, bfalse]);
    let upd = m.select(hdr, matched, h, acc_phi);
    let i_next = m.bin(hdr, Bin::Add, i_phi, k1);
    let bound = m.cmp(hdr, pred::IUGE, i_next, k256);
    let exit_cond = m.bin(hdr, Bin::Or, matched, bound);
    m.set_phi(i_phi, vec![(k0, pre), (i_next, hdr)]);
    m.set_phi(acc_phi, vec![(k0, pre), (upd, hdr)]);
    m.terminate(hdr, Term::CondBr(exit_cond, exit, hdr));

    m.call(exit, writes, vec![upd, k0]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);

    let reached = m.reached();
    assert!(
        reached[hdr],
        "waterfall loop whose payload creates a non-uniform-indexed uniform heap handle must NOT collapse"
    );
}

#[test]
fn sink_moves_net_saving_pure_chain_to_use_branch() {
    let Kit {
        mut m,
        b,
        pure,
        reads,
        writes,
    } = kit();
    let (one, two) = (m.i32(1), m.i32(2));
    let (left, right) = (m.new_block(), m.new_block());

    let cond_val = m.call(b, reads, vec![one, two]);
    let cond = m.cmp(b, pred::IULT, cond_val, one);
    let shared = m.call(b, reads, vec![two, one]);
    // Pure chain used exclusively in `left`, while `shared` is already live in `right`
    // (`added_deps = 0`, `saved = 1`, `grp.len() = 2`).
    let step1 = m.bin(b, Bin::Add, shared, one);
    let step2 = m.call(b, pure, vec![step1, two]);
    m.terminate(b, Term::CondBr(cond, left, right));

    m.call(left, writes, vec![step2, one]);
    m.terminate(left, Term::Ret);
    m.call(right, writes, vec![shared, two]);
    m.terminate(right, Term::Ret);

    let (V::Inst(step1_i), V::Inst(step2_i)) = (step1, step2) else {
        panic!("expected instruction values");
    };
    m.optimise(SINK);
    assert_eq!(body(&m, b), 3, "only loads and cmp remain in entry block");
    assert!(!m.blocks[b].body.contains(&step1_i));
    assert!(!m.blocks[b].body.contains(&step2_i));
    assert_eq!(&m.blocks[left].body[..2], &[step1_i, step2_i]);
    m.write();
}

#[test]
fn sink_rejects_pressure_expansion_and_over_cap_subtrees() {
    // 1. Net pressure expansion (`saved = 1` vs `added_deps = 2`) must stay put.
    {
        let Kit {
            mut m,
            b,
            reads,
            writes,
            ..
        } = kit();
        let (one, two) = (m.i32(1), m.i32(2));
        let (left, right) = (m.new_block(), m.new_block());

        let cond_val = m.call(b, reads, vec![one, two]);
        let cond = m.cmp(b, pred::IULT, cond_val, one);
        let x = m.call(b, reads, vec![one, one]);
        let y = m.call(b, reads, vec![two, two]);
        let sum = m.bin(b, Bin::Add, x, y);
        m.terminate(b, Term::CondBr(cond, left, right));

        m.call(left, writes, vec![sum, one]);
        m.terminate(left, Term::Ret);
        m.terminate(right, Term::Ret);

        let V::Inst(sum_i) = sum else { unreachable!() };
        m.optimise(SINK);
        assert!(m.blocks[b].body.contains(&sum_i), "net-expanding sink must be rejected");
        assert_eq!(body(&m, left), 1, "only the store should be in `left`");
        m.write();
    }

    // 2. Large pure chain exceeding `MAX_OPS_PER_SAVED` (11 ops for 1 saved root) stays put.
    {
        let Kit {
            mut m,
            b,
            reads,
            writes,
            ..
        } = kit();
        let (one, two) = (m.i32(1), m.i32(2));
        let (left, right) = (m.new_block(), m.new_block());

        let cond_val = m.call(b, reads, vec![one, two]);
        let cond = m.cmp(b, pred::IULT, cond_val, one);
        let shared = m.call(b, reads, vec![two, one]);
        let mut cur = shared;
        for _ in 0..11 {
            cur = m.bin(b, Bin::Add, cur, one);
        }
        m.terminate(b, Term::CondBr(cond, left, right));

        m.call(left, writes, vec![cur, one]);
        m.terminate(left, Term::Ret);
        m.call(right, writes, vec![shared, two]);
        m.terminate(right, Term::Ret);

        m.optimise(SINK);
        assert_eq!(body(&m, b), 14, "all 11 ops must stay in `b` when exceeding ops-per-saved cap");
        assert_eq!(body(&m, left), 1, "only the store should be in `left`");
        m.write();
    }
}

#[test]
fn trim_raw_loads_shrinks_masks_shifts_offsets_and_splits_holes() {
    let mut m = Module::default();
    let (i1t, i8t, i32t, f32t, void) = (m.int(1), m.int(8), m.int(32), m.float(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let ch_ty = m.func_ty(hty, vec![i32t, i32t, i1t, i1t]);
    let ch_fn = m.function("dx.op.createHandleFromHeap", ch_ty, Some(Attr::ReadNone), false);
    let ann_ty = m.func_ty(hty, vec![i32t, hty, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let raw_ty = m.func_ty(res_ty, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
    let in_ty = m.func_ty(i32t, vec![i32t]);
    let in_fn = m.function("dx.op.loadInput.i32", in_ty, Some(Attr::ReadNone), false);
    let w_ty = m.func_ty(void, vec![f32t, f32t]);
    let writes = m.function("dx.op.bufferStore.f32", w_ty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);

    let b = m.new_block();
    let (k0, k11, k16, k32, k139, k216, k218, m15, iu, bf) = (
        m.i32(0), m.i32(11), m.i32(16), m.i32(32), m.i32(139), m.i32(216), m.i32(218), m.i8(15),
        m.undef(i32t), m.bool(false),
    );
    let dyn_off = m.call(b, in_fn, vec![k0]);
    let props = m.aggregate(props_ty, &[k11, k0]);
    let ch = m.call(b, ch_fn, vec![k218, k0, bf, bf]);
    let h = m.call(b, ann_fn, vec![k216, ch, props]);

    // 1) Trailing trim: uses only lanes {0, 1} -> mask=3.
    let r_trail = m.call(b, raw_fn, vec![k139, h, k0, iu, m15, k16]);
    let t0 = m.extract(b, r_trail, 0);
    let t1 = m.extract(b, r_trail, 1);
    m.call(b, writes, vec![t0, t1]);

    // 2) Leading gap shift: uses only lanes {2, 3} -> byte=32+8=40, mask=3, align=8.
    let r_shift = m.call(b, raw_fn, vec![k139, h, k32, iu, m15, k16]);
    let s2 = m.extract(b, r_shift, 2);
    let s3 = m.extract(b, r_shift, 3);
    m.call(b, writes, vec![s2, s3]);

    // 3) Hole split on dynamic offset: uses lanes {0, 2} -> two mask=1 loads at dyn_off and dyn_off+8.
    let r_hole = m.call(b, raw_fn, vec![k139, h, dyn_off, iu, m15, k16]);
    let h0 = m.extract(b, r_hole, 0);
    let h2 = m.extract(b, r_hole, 2);
    m.call(b, writes, vec![h0, h2]);
    m.terminate(b, Term::Ret);

    m.optimise(DEAD | FOLD);
    let loads: Vec<(Option<u64>, u64, Option<u64>)> = m.blocks[b]
        .body
        .iter()
        .filter_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.rawBufferLoad.f32" => Some((
                m.int_k(args[2]).map(|(_, k)| k),
                m.int_k(args[4]).unwrap().1,
                m.int_k(args[5]).map(|(_, k)| k),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(loads.len(), 4, "hole load should split into 2 single loads: {loads:?}");
    assert_eq!(loads[0], (Some(0), 3, Some(16)));
    assert_eq!(loads[1], (Some(40), 3, Some(8)));
    assert_eq!(loads[2].1, 1);
    assert_eq!(loads[3].1, 1);
    assert_eq!(loads[3].2, Some(8));
    m.write();
}

#[test]
fn bounded_fptoui_and_fptosi_wrappers_strip_clamps_while_unbounded_stays_guarded() {
    let Kit { mut m, b, writes, .. } = kit();
    let f32t = m.float();
    let i32t = m.int(32);
    let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let binary_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let binary = m.function("dx.op.binary.f32", binary_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(f32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.f32", load_ty, Some(Attr::ReadNone), false);

    let (k4, k0, k7, k23, k35, k36) = (
        m.i32(4),
        m.i32(0),
        m.i32(7),
        m.i32(23),
        m.i32(35),
        m.i32(36),
    );
    let raw = m.call(b, load_in, vec![k4, k0, k0]);

    // 1. Provably bounded [0, 255]: Saturate(raw) * 255.0 -> fptoui wrapper collapses completely.
    let sat = m.call(b, unary, vec![k7, raw]);
    let c255 = m.f32(255.0f32.to_bits());
    let scaled = m.bin(b, Bin::Mul, sat, c255);
    let f0 = m.f32(0.0f32.to_bits());
    let fmax_u = m.f32(4_294_967_040.0f32.to_bits());
    let t1 = m.call(b, binary, vec![k35, scaled, f0]);
    let t2 = m.call(b, binary, vec![k36, t1, fmax_u]);
    let over = m.cmp(b, pred::OGT, scaled, fmax_u);
    let cvt = m.cast(b, Cast::FpToUi, t2, i32t);
    let top_u = m.i32(u32::MAX);
    let bounded_u = m.select(b, over, top_u, cvt);

    // 2. Unbounded log2(raw): fptosi clamp and overflow select MUST remain intact.
    let lg = m.call(b, unary, vec![k23, raw]);
    let fmin_s = m.f32((-2_147_483_648.0f32).to_bits());
    let fmax_s = m.f32(2_147_483_520.0f32.to_bits());
    let u1 = m.call(b, binary, vec![k35, lg, fmin_s]);
    let u2 = m.call(b, binary, vec![k36, u1, fmax_s]);
    let uover = m.cmp(b, pred::OGT, lg, fmax_s);
    let ucvt = m.cast(b, Cast::FpToSi, u2, i32t);
    let top_s = m.i32(i32::MAX as u32);
    let unbounded_s = m.select(b, uover, top_s, ucvt);

    m.call(b, writes, vec![bounded_u, unbounded_s]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    // Only the unbounded `log2` conversion should still have `fcmp ogt` and `select`.
    let fcmp_count = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::OGT, _, _)))
        .count();
    let sel_count = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
        .count();
    assert_eq!(fcmp_count, 1, "bounded fptoui overflow compare must fold, unbounded log2 must stay");
    assert_eq!(sel_count, 1, "bounded fptoui overflow select must fold, unbounded log2 must stay");
    // And the `fptoui` cast must take `scaled` directly (no `FMax(scaled, 0.0)` wrapper).
    let fptoui_inst = m.blocks[b]
        .body
        .iter()
        .find_map(|&id| match m.insts[id as usize].op {
            Op::Cast(Cast::FpToUi, src) => Some(src),
            _ => None,
        })
        .expect("fptoui instruction must remain");
    assert_eq!(fptoui_inst, scaled, "fptoui should read bounded nonneg value directly");
}

#[test]
fn cap_heap_handle_hoist_prevents_block0_flood_on_pixel_shaders() {
    let build_module = |cap: bool| {
        let Kit { mut m, b: entry, writes, .. } = kit();
        m.cap_heap_handle_hoist = cap;
        let i1t = m.int(1);
        let i32t = m.int(32);
        let (k0, k4, k218) = (m.i32(0), m.i32(4), m.i32(218));
        let bfalse = m.bool(false);
        let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
        let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
        let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);

        let cond_v = m.call(entry, load_in, vec![k4, k0, k0]);
        let cond = m.cmp(entry, pred::NE, cond_v, k0);
        let then_b = m.new_block();
        let else_b = m.new_block();
        let join_b = m.new_block();
        m.terminate(entry, Term::CondBr(cond, then_b, else_b));

        // 12 constant heap handles duplicated in two distinct branches (24 total > 10 threshold).
        for idx in 1..=12u32 {
            let k = m.i32(idx);
            let k_else = m.i32(idx + 100);
            let ht = m.call(then_b, heap_fn, vec![k218, k, bfalse, bfalse]);
            let he = m.call(else_b, heap_fn, vec![k218, k, bfalse, bfalse]);
            m.call(then_b, writes, vec![ht, k]);
            m.call(else_b, writes, vec![he, k_else]);
        }
        m.terminate(then_b, Term::Br(join_b));
        m.terminate(else_b, Term::Br(join_b));
        m.terminate(join_b, Term::Ret);

        m.optimise(ALL);
        m.blocks[entry]
            .body
            .iter()
            .filter(|&&id| {
                matches!(
                    &m.insts[id as usize].op,
                    Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                )
            })
            .count()
    };

    let uncapped_entry_handles = build_module(false);
    let capped_entry_handles = build_module(true);
    assert_eq!(
        uncapped_entry_handles, 12,
        "uncapped compute shaders should keep hoisting shared handles to entry"
    );
    assert_eq!(
        capped_entry_handles, 0,
        "capped pixel shaders must not flood Block 0 when total_heap_handles > 10"
    );
}

#[test]
fn rdna_legacy_product_fmin_fabs_drops_and_shrinks_exact() {
    let Kit { mut m, b, writes, .. } = kit();
    m.fast_math = 0x10;
    let f32t = m.float();
    let i32t = m.int(32);
    let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let binary_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let binary = m.function("dx.op.binary.f32", binary_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(f32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.f32", load_ty, Some(Attr::ReadNone), false);

    let (k0, k1, k4, k6, k7, k35, k36) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(6),
        m.i32(7),
        m.i32(35),
        m.i32(36),
    );
    let zero = m.f32(0.0f32.to_bits());
    let eps = m.f32(1e-4f32.to_bits());
    let u = m.call(b, load_in, vec![k4, k0, k0]);
    let w = m.call(b, load_in, vec![k4, k1, k0]);
    let fin = m.call(b, unary, vec![k7, u]); // Saturate(u): bounded [0, 1]
    let pos = m.call(b, binary, vec![k35, w, eps]); // FMax(w, 1e-4): exact_nonzero, may be +Inf
    let fin_pos = m.call(b, binary, vec![k35, fin, eps]); // FMax(Saturate(u), 1e-4): finite AND exact_nonzero

    let emit_rdna_legacy = |m: &mut Module, b: usize, x: V, y: V| -> V {
        let prod = m.bin(b, Bin::Mul, x, y);
        let ax = m.call(b, unary, vec![k6, x]);
        let ay = m.call(b, unary, vec![k6, y]);
        let mn = m.call(b, binary, vec![k36, ax, ay]);
        let z = m.cmp(b, pred::OEQ, mn, zero);
        let r = m.select(b, z, zero, prod);
        if let V::Inst(i) = r {
            m.legacy.insert(i);
        }
        r
    };

    // 1. Self-square with negation (-u * u) -> drops entire guard!
    let neg_u = m.bin(b, Bin::Sub, zero, u);
    let r_self = emit_rdna_legacy(&mut m, b, neg_u, u);
    // 2. Finite-nonzero (fin_pos) * unbounded-nonzero (pos) -> drops entire guard!
    let r_both_nz = emit_rdna_legacy(&mut m, b, fin_pos, pos);
    // 3. Finite-may-be-zero (fin) * unbounded (w) -> shrinks FMin(FAbs, FAbs) to single `fcmp oeq(fin, 0.0)`!
    let r_shrink = emit_rdna_legacy(&mut m, b, fin, w);
    // 4. Unbounded (u) * unbounded (w) -> must keep full FMin(FAbs, FAbs) guard!
    let r_keep = emit_rdna_legacy(&mut m, b, u, w);

    let b0 = m.cast(b, Cast::Bitcast, r_self, i32t);
    let b1 = m.cast(b, Cast::Bitcast, r_both_nz, i32t);
    let b2 = m.cast(b, Cast::Bitcast, r_shrink, i32t);
    let b3 = m.cast(b, Cast::Bitcast, r_keep, i32t);
    m.call(b, writes, vec![b0, b1]);
    m.call(b, writes, vec![b2, b3]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    let selects: Vec<u32> = m.blocks[b]
        .body
        .iter()
        .copied()
        .filter(|&id| matches!(m.insts[id as usize].op, Op::Select(..)))
        .collect();
    // Cases 1 and 2 drop their selects completely; cases 3 and 4 keep 1 select each.
    assert_eq!(selects.len(), 2, "expected 2 remaining legacy selects (cases 3 & 4), got {}", selects.len());
    // Case 3's select must compare `fin` directly against 0.0 (no FMin/FAbs).
    let single_cmp_on_fin = selects.iter().any(|&sid| {
        matches!(m.insts[sid as usize].op, Op::Select(V::Inst(ci), _, _)
            if matches!(m.insts[ci as usize].op, Op::Cmp(pred::OEQ, x, z) if x == fin && m.float_k(z) == Some(0.0)))
    });
    assert!(single_cmp_on_fin, "finite * unbounded RDNA legacy mul must shrink to single fcmp oeq(fin, 0.0)");
    // Only case 4 should still retain an FMin(36) call.
    let fmin_count = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(&m.insts[id as usize].op, Op::Call(_, args) if args.first().and_then(|a| m.int_k(*a)) == Some((32, 36))))
        .count();
    assert_eq!(fmin_count, 1, "only unbounded * unbounded should retain FMin, got {fmin_count}");
}

#[test]
fn simplify_cfg_coalesces_consecutive_same_condition_diamonds() {
    let Kit { mut m, b: entry, writes, .. } = kit();
    let i32t = m.int(32);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
    let (k0, k4) = (m.i32(0), m.i32(4));
    let x = m.call(entry, load_in, vec![k4, k0, k0]);
    let c = m.cmp(entry, pred::NE, x, k0);

    // 4 consecutive `if (c) { writes(i, x); }` diamonds (the dynamic mesh export pattern).
    let mut cur = entry;
    for step in 1..=4u32 {
        let arm = m.new_block();
        let join = m.new_block();
        m.terminate(cur, Term::CondBr(c, arm, join));
        let k = m.i32(step);
        m.call(arm, writes, vec![k, x]);
        m.terminate(arm, Term::Br(join));
        cur = join;
    }
    m.terminate(cur, Term::Ret);

    m.optimise(ALL);

    let cond_brs = m
        .blocks
        .iter()
        .filter(|blk| matches!(blk.term, Some(Term::CondBr(..))))
        .count();
    let write_calls: usize = m
        .blocks
        .iter()
        .flat_map(|blk| blk.body.iter())
        .filter(|&&id| {
            matches!(
                &m.insts[id as usize].op,
                Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.bufferStore.i32"
            )
        })
        .count();
    assert_eq!(cond_brs, 1, "4 consecutive same-condition diamonds must coalesce into 1 CondBr, got {cond_brs}");
    assert_eq!(write_calls, 4, "all 4 guarded calls must survive coalescing");
}

#[test]
fn icmp_pair_rel_simplifies_implied_and_select_and_negated_select() {
    let Kit { mut m, b, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
    let (k0, k1, k2, k3, k4) = (m.i32(0), m.i32(1), m.i32(2), m.i32(3), m.i32(4));
    let x = m.call(b, load_in, vec![k4, k0, k0]);
    let y = m.call(b, load_in, vec![k4, k1, k0]);
    let b_false = m.bool(false);
    let b_true = m.bool(true);

    let gt2 = m.cmp(b, pred::IUGT, x, k2);
    let gt3 = m.cmp(b, pred::IUGT, x, k3);
    let eq1 = m.cmp(b, pred::EQ, x, k1);
    let sgt3 = m.cmp(b, pred::SGT, x, k3);

    // 1. and(x u> 2, x u> 3) -> x u> 3
    let r_and = m.bin(b, Bin::And, gt2, gt3);
    // 2. or(x u> 2, x u> 3) -> x u> 2
    let r_or = m.bin(b, Bin::Or, gt2, gt3);
    // 3. select(x u> 2, false, x == 1) -> x == 1 (since x == 1 implies !(x u> 2))
    let r_sel = m.select(b, gt2, b_false, eq1);
    // 4. select(!c, x, y) -> select(c, y, x)
    let neg = m.bin(b, Bin::Xor, eq1, b_true);
    let r_flip = m.select(b, neg, x, y);
    // 5. Mixed signed/unsigned: conservatively NOT folded by `icmp_pair_rel`.
    let r_mix = m.bin(b, Bin::And, gt2, sgt3);
    // 6. Disjoint: and(x u> 2, x == 1) -> false
    let r_disj = m.bin(b, Bin::And, gt2, eq1);

    let z_and = m.cast(b, Cast::ZExt, r_and, i32t);
    let z_or = m.cast(b, Cast::ZExt, r_or, i32t);
    let z_sel = m.cast(b, Cast::ZExt, r_sel, i32t);
    let z_mix = m.cast(b, Cast::ZExt, r_mix, i32t);
    let z_disj = m.cast(b, Cast::ZExt, r_disj, i32t);
    let _ = i1t;
    m.call(b, writes, vec![z_and, z_or]);
    m.call(b, writes, vec![z_sel, r_flip]);
    m.call(b, writes, vec![z_mix, z_disj]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    // Same-signedness And/Or/disjoint and negated select xor must all fold,
    // leaving only the conservative mixed signed/unsigned `r_mix` AND.
    let i1_logic = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| {
            matches!(m.insts[id as usize].op, Op::Bin(Bin::And | Bin::Or | Bin::Xor, ..))
                && matches!(m.types[m.insts[id as usize].ty.0 as usize], TypeDef::Int(1))
        })
        .count();
    assert_eq!(i1_logic, 1, "only the mixed signed/unsigned AND should remain, got {i1_logic}");
    let i1_selects = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| {
            matches!(m.insts[id as usize].op, Op::Select(..))
                && matches!(m.types[m.insts[id as usize].ty.0 as usize], TypeDef::Int(1))
        })
        .count();
    assert_eq!(i1_selects, 0, "implied i1 select must simplify away, got {i1_selects}");
    // The final store's second arg (z_disj) must fold to constant 0.
    let last_store_args = m.blocks[b]
        .body
        .iter()
        .rev()
        .find_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.bufferStore.i32" => Some(args.clone()),
            _ => None,
        })
        .expect("store must remain");
    assert_eq!(m.int_k(last_store_args[1]), Some((32, 0)), "disjoint icmp AND must fold to 0");
}

#[test]
fn int_range_min_and_wave_read_lane_first_fold_nonzero() {
    let Kit { mut m, b, writes, .. } = kit();
    let i32t = m.int(32);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
    let wrlf_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let wrlf = m.function("dx.op.waveReadLaneFirst.i32", wrlf_ty, Some(Attr::NoUnwind), false);

    let (k0, k1, k4, k118, k255) = (m.i32(0), m.i32(1), m.i32(4), m.i32(118), m.i32(255));
    let raw = m.call(b, load_in, vec![k4, k0, k0]);
    let bounded = m.bin(b, Bin::And, raw, k255); // [0, 255]
    let nv_lane = m.bin(b, Bin::Add, bounded, k1); // [1, 256]
    let nv = m.call(b, wrlf, vec![k118, nv_lane]); // WaveReadLaneFirst preserves [1, 256]!

    let is_zero = m.cmp(b, pred::EQ, nv, k0);
    let is_pos = m.cmp(b, pred::IUGE, nv, k1);
    let z0 = m.cast(b, Cast::ZExt, is_zero, i32t);
    let z1 = m.cast(b, Cast::ZExt, is_pos, i32t);
    m.call(b, writes, vec![z0, z1]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    let store_args = m.blocks[b]
        .body
        .iter()
        .find_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.bufferStore.i32" => {
                Some((m.int_k(args[0]), m.int_k(args[1])))
            }
            _ => None,
        })
        .expect("store must remain");
    assert_eq!(
        store_args,
        (Some((32, 0)), Some((32, 1))),
        "WaveReadLaneFirst((x & 255) + 1) must prove == 0 false and >= 1 true"
    );
    m.write();
}

#[test]
fn simplify_cfg_pass_d_coalesces_phi_and_negated_diamonds() {
    // Part A: Complementary two-sided diamond with PHI:
    //   if (c) { a = x + 1 } else {} ; p = phi [a, arm_t], [poison, arm_f] ;
    //   if (c) {} else { b = x + 2 } ; q = phi [p, next_t], [b, next_f]
    // Must collapse into a single `if (c) { a = x + 1 } else { b = x + 2 }; q = phi [a], [b]`,
    // eliminating the garbage `poison` incoming value and the second branch.
    let Kit { mut m, b: entry, writes, .. } = kit();
    let i32t = m.int(32);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
    let (k0, k1, k2, k4, k99) = (m.i32(0), m.i32(1), m.i32(2), m.i32(4), m.i32(99));
    let x = m.call(entry, load_in, vec![k4, k0, k0]);
    let c = m.cmp(entry, pred::NE, x, k0);
    let c_neg = m.cmp(entry, pred::EQ, x, k0);

    let arm_t = m.new_block();
    let arm_f = m.new_block();
    let mid = m.new_block();
    let next_t = m.new_block();
    let next_f = m.new_block();
    let rejoin = m.new_block();

    m.terminate(entry, Term::CondBr(c, arm_t, arm_f));
    let va = m.bin(arm_t, Bin::Add, x, k1);
    m.terminate(arm_t, Term::Br(mid));
    m.terminate(arm_f, Term::Br(mid));

    let p_dead = m.phi(mid, i32t);
    let p_live = m.phi(mid, i32t);
    m.set_phi(p_dead, vec![(va, arm_t), (k99, arm_f)]);
    m.set_phi(p_live, vec![(k1, arm_t), (k2, arm_f)]);
    // Negated condition `c_neg` flips true/false arms: true->next_f, false->next_t!
    m.terminate(mid, Term::CondBr(c_neg, next_f, next_t));

    m.terminate(next_t, Term::Br(rejoin));
    let vb = m.bin(next_f, Bin::Add, x, k2);
    m.terminate(next_f, Term::Br(rejoin));

    let q = m.phi(rejoin, i32t);
    m.set_phi(q, vec![(p_dead, next_t), (vb, next_f)]);
    // `p_live` is used AFTER `rejoin`, so Pass D must relocate it into `rejoin.phis`!
    m.call(rejoin, writes, vec![q, p_live]);
    m.terminate(rejoin, Term::Ret);

    m.optimise(ALL);

    let cond_brs = m
        .blocks
        .iter()
        .filter(|blk| matches!(blk.term, Some(Term::CondBr(..))))
        .count();
    assert_eq!(cond_brs, 1, "complementary negated PHI diamonds must collapse to 1 CondBr, got {cond_brs}");
    let mentions_99 = m.blocks.iter().any(|blk| {
        blk.phis.iter().chain(&blk.body).any(|&id| match &m.insts[id as usize].op {
            Op::Phi(inc) => inc.iter().any(|&(v, _)| m.int_k(v) == Some((32, 99))),
            _ => false,
        })
    });
    assert!(!mentions_99, "unreachable poison incoming value (99) must be eliminated from phis");
    m.write();
}

#[test]
fn lshr_of_shifted_add_and_masked_recombine_fold() {
    let Kit { mut m, b, writes, .. } = kit();
    let i32t = m.int(32);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
    let (k0, k2, k4, k6, k7, k8, k63, k255) = (
        m.i32(0),
        m.i32(2),
        m.i32(4),
        m.i32(6),
        m.i32(7),
        m.i32(8),
        m.i32(63),
        m.i32(255),
    );
    let raw = m.call(b, load_in, vec![k4, k0, k0]);
    let x = m.bin(b, Bin::And, raw, k255); // [0, 255] -> (x << 7) + 8 cannot overflow!
    let sh7 = m.bin(b, Bin::Shl, x, k7);
    let add8 = m.bin(b, Bin::Add, sh7, k8);
    let shr2 = m.bin(b, Bin::LShr, add8, k2); // -> (x << 5) + 2

    // ((raw >> 6) << 6) + (raw & 63) -> raw
    let hi = m.bin(b, Bin::LShr, raw, k6);
    let hi_sh = m.bin(b, Bin::Shl, hi, k6);
    let lo = m.bin(b, Bin::And, raw, k63);
    let recombined = m.bin(b, Bin::Add, hi_sh, lo);

    m.call(b, writes, vec![shr2, recombined]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    let lshr_count = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::LShr, ..)))
        .count();
    assert_eq!(lshr_count, 0, "both LShr expressions should fold away, got {lshr_count}");
    let store_args = m.blocks[b]
        .body
        .iter()
        .find_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.bufferStore.i32" => {
                Some((args[0], args[1]))
            }
            _ => None,
        })
        .expect("store must remain");
    assert_eq!(store_args.1, raw, "((raw >> 6) << 6) + (raw & 63) must fold to raw");
    m.write();
}

#[test]
fn fdiv_by_positive_fmax_proves_finiteness() {
    let Kit { mut m, b, writes, .. } = kit();
    m.finite_reads = true;
    let f32t = m.float();
    let i32t = m.int(32);
    let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let binary_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let binary = m.function("dx.op.binary.f32", binary_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(f32t, vec![i32t, i32t, i32t]);
    let load_in = m.function("dx.op.loadInput.f32", load_ty, Some(Attr::ReadNone), false);

    let (k0, k1, k4, k6, k7, k35, k36) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(6),
        m.i32(7),
        m.i32(35),
        m.i32(36),
    );
    let zero = m.f32(0.0f32.to_bits());
    let one = m.f32(1.0f32.to_bits());
    let eps = m.f32(1e-8f32.to_bits());

    let raw = m.call(b, load_in, vec![k4, k0, k0]);
    let u = m.call(b, load_in, vec![k4, k1, k0]);
    let sat = m.call(b, unary, vec![k7, u]); // [0, 1] finite
    let den = m.call(b, binary, vec![k35, raw, eps]); // FMax(raw, 1e-8) >= 1e-8 (may be +Inf, never NaN)
    let inv = m.bin(b, Bin::SDiv, one, den); // finite in [0, 1e8]!

    let prod = m.bin(b, Bin::Mul, inv, sat);
    let a1 = m.call(b, unary, vec![k6, inv]);
    let a2 = m.call(b, unary, vec![k6, sat]);
    let mn = m.call(b, binary, vec![k36, a1, a2]);
    let z = m.cmp(b, pred::OEQ, mn, zero);
    let r = m.select(b, z, zero, prod);
    if let V::Inst(i) = r {
        m.legacy.insert(i);
    }
    let bits = m.cast(b, Cast::Bitcast, r, i32t);
    m.call(b, writes, vec![bits, k0]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    let selects = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
        .count();
    assert_eq!(selects, 0, "1.0 / FMax(raw, 1e-8) * Saturate(u) must drop legacy guard, got {selects} selects");
    m.write();
}

#[test]
fn sv_position_input_and_exp_arg_bounded_above_prove_finiteness() {
    let Kit { mut m, b, writes, .. } = kit();
    let f32t = m.float();
    let i32t = m.int(32);
    let i8t = m.int(8);
    let load_f_ty = m.func_ty(f32t, vec![i32t, i32t, i32t, i8t, i32t]);
    let load_f = m.function("dx.op.loadInput.f32", load_f_ty, Some(Attr::ReadNone), false);
    let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let binary_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let binary = m.function("dx.op.binary.f32", binary_ty, Some(Attr::ReadNone), false);

    m.sv_position_input = Some(0);
    let (k0, k1, k4, k6, k21, k35, k36) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(6),
        m.i32(21),
        m.i32(35),
        m.i32(36),
    );
    let col0 = m.i8(0);
    let col2 = m.i8(2);
    let zero = m.f32(0.0f32.to_bits());
    let one = m.f32(1.0f32.to_bits());
    let undef = m.undef(i32t);

    // SV_Position.x (sig 0, col 0) is finite in [0, 65536].
    let sv_x = m.call(b, load_f, vec![k4, k0, k0, col0, undef]);
    // Unbounded input (sig 1, col 2).
    let arb = m.call(b, load_f, vec![k4, k1, k0, col2, undef]);
    // exp2(-FMax(0.0, arb)) is finite in [0, 1] even though `arb` may be NaN or +inf.
    let fmax0 = m.call(b, binary, vec![k35, zero, arb]);
    let neg_fmax = m.bin(b, Bin::Sub, zero, fmax0);
    let exp_val = m.call(b, unary, vec![k21, neg_fmax]);

    // Legacy mul of (sv_x + 1.0) * (exp_val + 1.0) must drop its entire guard because both are finite and nonzero!
    let a = m.bin(b, Bin::Add, sv_x, one);
    let c = m.bin(b, Bin::Add, exp_val, one);
    let prod = m.bin(b, Bin::Mul, a, c);
    let aa = m.call(b, unary, vec![k6, a]);
    let ac = m.call(b, unary, vec![k6, c]);
    let mn = m.call(b, binary, vec![k36, aa, ac]);
    let z = m.cmp(b, pred::OEQ, mn, zero);
    let r = m.select(b, z, zero, prod);
    if let V::Inst(i) = r {
        m.legacy.insert(i);
    }
    let bits = m.cast(b, Cast::Bitcast, r, i32t);
    m.call(b, writes, vec![bits, k0]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    let selects = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
        .count();
    assert_eq!(selects, 0, "SV_Position.x and exp2(-FMax(0, x)) must prove legacy mul finite & nonzero, got {selects} selects");
}

#[test]
fn coalesce_mesh_emit_indices_merges_prologue_and_real_export() {
    let build_and_run = |threads: [u32; 3], np_const: u32, early_exit: bool| {
        let Kit { mut m, b: entry, .. } = kit();
        m.threads = Some(threads);
        let void = m.void();
        let i32t = m.int(32);
        let flat_ty = m.func_ty(i32t, vec![i32t]);
        let flat_fn = m.function("dx.op.flattenedThreadIdInGroup.i32", flat_ty, Some(Attr::ReadNone), false);
        let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let load_in = m.function("dx.op.loadInput.i32", load_ty, Some(Attr::ReadNone), false);
        let sc_ty = m.func_ty(void, vec![i32t, i32t, i32t]);
        let sc_fn = m.function("dx.op.setMeshOutputCounts", sc_ty, Some(Attr::NoUnwind), false);
        let em_ty = m.func_ty(void, vec![i32t, i32t, i32t, i32t, i32t]);
        let em_fn = m.function("dx.op.emitIndices", em_ty, Some(Attr::NoUnwind), false);

        let (k0, k1, k2, k4, k96, k168, k169) = (
            m.i32(0),
            m.i32(1),
            m.i32(2),
            m.i32(4),
            m.i32(96),
            m.i32(168),
            m.i32(169),
        );
        let nv = m.i32(64);
        let np = m.i32(np_const);
        let flat = m.call(entry, flat_fn, vec![k96]);
        let flag = m.call(entry, load_in, vec![k4, k0, k0]);
        m.call(entry, sc_fn, vec![k168, nv, np]);

        // Prologue guarded degenerate `(0, 0, 0)` emitIndices.
        let p_then = m.new_block();
        let after_pro = m.new_block();
        let in_b = m.cmp(entry, pred::IULT, flat, np);
        m.terminate(entry, Term::CondBr(in_b, p_then, after_pro));
        m.call(p_then, em_fn, vec![k169, flat, k0, k0, k0]);
        m.terminate(p_then, Term::Br(after_pro));

        let mid = if early_exit {
            let early_ret = m.new_block();
            let cont = m.new_block();
            let is_zero = m.cmp(after_pro, pred::EQ, flag, k0);
            m.terminate(after_pro, Term::CondBr(is_zero, early_ret, cont));
            m.terminate(early_ret, Term::Ret);
            cont
        } else {
            after_pro
        };

        // Real guarded emitIndices with non-zero triangle indices.
        let r_then = m.new_block();
        let done = m.new_block();
        let active = m.cmp(mid, pred::NE, flag, k0);
        m.terminate(mid, Term::CondBr(active, r_then, done));
        let v0 = m.bin(r_then, Bin::Add, flat, k0);
        let v1 = m.bin(r_then, Bin::Add, flat, k1);
        let v2 = m.bin(r_then, Bin::Add, flat, k2);
        m.call(r_then, em_fn, vec![k169, flat, v0, v1, v2]);
        m.terminate(r_then, Term::Br(done));
        m.terminate(done, Term::Ret);

        m.optimise(ALL);

        let emit_calls = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| {
                matches!(
                    &m.insts[id as usize].op,
                    Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.emitIndices"
                )
            })
            .count();
        let cond_brs = m
            .blocks
            .iter()
            .filter(|blk| matches!(blk.term, Some(Term::CondBr(..))))
            .count();
        m.write();
        (emit_calls, cond_brs)
    };

    // 1. Dynamic/partial np < threads: coalesces 2 emitIndices -> 1 guarded emitIndices.
    let (emits, _) = build_and_run([128, 1, 1], 64, false);
    assert_eq!(emits, 1, "expected 1 coalesced emitIndices when np < threads");

    // 2. Full np >= threads: coalesces 2 emitIndices -> 1 unguarded emitIndices (no extra CondBr).
    let (emits_full, brs_full) = build_and_run([64, 1, 1], 64, false);
    assert_eq!(emits_full, 1, "expected 1 unguarded coalesced emitIndices when np >= threads");
    assert_eq!(brs_full, 1, "prologue branch should collapse completely, leaving only the active branch");

    // 3. Early return after setMeshOutputCounts (no single post-dominator after real emit): must bail safely.
    let (emits_early, _) = build_and_run([128, 1, 1], 64, true);
    assert_eq!(emits_early, 2, "early-exit mesh shader must keep both emitIndices intact");
}

#[test]
fn shift_pair_masks_and_nested_shared_arm_selects_collapse() {
    let Kit { mut m, b, reads, writes, .. } = kit();
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k2 = m.i32(2);
    let k3 = m.i32(3);
    let k4 = m.i32(4);
    let k16 = m.i32(16);
    let k8 = m.i32(8);

    // 1. Unbounded `lshr(shl(x, 16), 16)` -> `and(x, 0xFFFF)` and `shl(lshr(y, 8), 8)` -> `and(y, 0xFFFFFF00)`.
    let x = m.call(b, reads, vec![k0, k1]);
    let y = m.call(b, reads, vec![k1, k2]);
    let x_shl = m.bin(b, Bin::Shl, x, k16);
    let x_low = m.bin(b, Bin::LShr, x_shl, k16);
    let y_shr = m.bin(b, Bin::LShr, y, k8);
    let y_hi = m.bin(b, Bin::Shl, y_shr, k8);
    m.call(b, writes, vec![x_low, y_hi]);

    // 2. All 4 bit-exact single-use nested shared-arm selects collapse to 1 select each,
    // and an inner select whose *all* uses (<= 4) are collapsible outer selects also collapses.
    let a = m.call(b, reads, vec![k2, k3]);
    let d = m.call(b, reads, vec![k3, k4]);
    let c1 = m.cmp(b, pred::IUGT, x, y);
    let c2 = m.cmp(b, pred::IULT, a, d);

    // Pattern 0 (single-use): select(c1, select(c2, a, d), d) -> select(c1 & c2, a, d)
    let in0 = m.select(b, c2, a, d);
    let out0 = m.select(b, c1, in0, d);
    // Pattern 1 (single-use): select(c1, select(c2, x, a), x) -> select(c1 & !c2, a, x)
    let in1 = m.select(b, c2, x, a);
    let out1 = m.select(b, c1, in1, x);
    // Pattern 2 (single-use): select(c1, y, select(c2, y, a)) -> select(c1 | c2, y, a)
    let in2 = m.select(b, c2, y, a);
    let out2 = m.select(b, c1, y, in2);
    // Pattern 3 (single-use): select(c1, y, select(c2, x, y)) -> select(!c1 & c2, x, y)
    let in3 = m.select(b, c2, x, y);
    let out3 = m.select(b, c1, y, in3);
    // Multi-use inner where BOTH uses are collapsible outer selects -> 3 selects collapse to 2.
    let both_in = m.select(b, c2, d, x);
    let both_out_t = m.select(b, c1, both_in, x);
    let both_out_f = m.select(b, c1, x, both_in);
    // Multi-use inner with a non-collapsible user (`writes`) must NOT collapse.
    let multi_in = m.select(b, c2, a, y);
    let multi_out = m.select(b, c1, multi_in, y);

    m.call(b, writes, vec![out0, out1]);
    m.call(b, writes, vec![out2, out3]);
    m.call(b, writes, vec![both_out_t, both_out_f]);
    m.call(b, writes, vec![multi_in, multi_out]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);

    let mut shifts = 0usize;
    let mut selects = 0usize;
    let mut has_low_mask = false;
    let mut has_hi_mask = false;
    for &id in &m.blocks[b].body {
        match m.insts[id as usize].op {
            Op::Bin(Bin::Shl | Bin::LShr, ..) => shifts += 1,
            Op::Bin(Bin::And, _, k) => {
                if m.int_k(k) == Some((32, 0xFFFF)) {
                    has_low_mask = true;
                }
                if m.int_k(k) == Some((32, 0xFFFF_FF00)) {
                    has_hi_mask = true;
                }
            }
            Op::Select(..) => selects += 1,
            _ => {}
        }
    }
    assert_eq!(shifts, 0, "both shift pairs should fold to single And masks");
    assert!(has_low_mask && has_hi_mask, "expected 0xFFFF and 0xFFFFFF00 masks");
    // 4 collapsed single-use selects + 2 collapsed all-collapsible multi-use selects
    // + 2 preserved non-collapsible multi-use selects = 8 (down from 13).
    assert_eq!(selects, 8, "expected all-collapsible nested selects collapsed and escaping multi-use kept");
    m.write();
}

#[test]
fn merge_identical_regions_collapses_duplicated_subtrees_and_skips_wave_ops() {
    // 1. Two-level duplicated branch tree: 4 copies of a guarded write+join subtree
    //    collapse into 1 survivor via bottom-up dominator-subtree merging.
    let Kit { mut m, b: entry, reads, writes, .. } = kit();
    let (k0, k1, k2, k7) = (m.i32(0), m.i32(1), m.i32(2), m.i32(7));
    let x = m.call(entry, reads, vec![k0, k1]);
    let y = m.call(entry, reads, vec![k1, k2]);
    let c_outer = m.cmp(entry, pred::NE, x, k0);
    let c_inner = m.cmp(entry, pred::NE, y, k0);
    let exit_b = m.new_block();

    // Build two branches `arm_a` and `arm_b`, each doing distinct work then
    // branching to two identical tail subtrees that exit to `exit_b`.
    let make_tail = |m: &mut Module, val_phi: &mut Vec<(V, usize)>| -> usize {
        let t_head = m.new_block();
        let t_yes = m.new_block();
        let t_no = m.new_block();
        let test = m.cmp(t_head, pred::IUGT, x, k7);
        m.terminate(t_head, Term::CondBr(test, t_yes, t_no));
        let sum = m.bin(t_yes, Bin::Add, x, y);
        m.call(t_yes, writes, vec![sum, k1]);
        m.terminate(t_yes, Term::Br(exit_b));
        m.terminate(t_no, Term::Br(exit_b));
        val_phi.push((sum, t_yes));
        val_phi.push((k0, t_no));
        t_head
    };

    let mut exit_incoming = Vec::new();
    let arm_a = m.new_block();
    let arm_b = m.new_block();
    m.terminate(entry, Term::CondBr(c_outer, arm_a, arm_b));
    let ta1 = make_tail(&mut m, &mut exit_incoming);
    let ta2 = make_tail(&mut m, &mut exit_incoming);
    m.call(arm_a, writes, vec![x, k1]);
    m.terminate(arm_a, Term::CondBr(c_inner, ta1, ta2));
    let tb1 = make_tail(&mut m, &mut exit_incoming);
    let tb2 = make_tail(&mut m, &mut exit_incoming);
    m.call(arm_b, writes, vec![y, k2]);
    m.terminate(arm_b, Term::CondBr(c_inner, tb1, tb2));

    let i32t = m.int(32);
    let exit_phi = m.phi(exit_b, i32t);
    m.set_phi(exit_phi, exit_incoming);
    m.call(exit_b, writes, vec![exit_phi, k7]);
    m.terminate(exit_b, Term::Ret);

    m.optimise(ALL);

    let add_count = m
        .blocks
        .iter()
        .flat_map(|blk| &blk.body)
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Add, ..)))
        .count();
    assert_eq!(add_count, 1, "all 4 identical tail subtrees must merge into 1");
    m.write();

    // 2. Identical branches containing a wave op must NOT merge (would alter active lane set).
    let Kit { mut m, b: entry, reads, writes, .. } = kit();
    let i32t = m.int(32);
    let (k0, k1, k118) = (m.i32(0), m.i32(1), m.i32(118));
    let wave_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let wave_first = m.function("dx.op.waveReadLaneFirst.i32", wave_ty, Some(Attr::ReadOnly), false);
    let x = m.call(entry, reads, vec![k0, k1]);
    let cond = m.cmp(entry, pred::NE, x, k0);
    let b1 = m.new_block();
    let b2 = m.new_block();
    let join = m.new_block();
    m.terminate(entry, Term::CondBr(cond, b1, b2));
    let w1 = m.call(b1, wave_first, vec![k118, x]);
    m.call(b1, writes, vec![w1, k1]);
    m.terminate(b1, Term::Br(join));
    let w2 = m.call(b2, wave_first, vec![k118, x]);
    m.call(b2, writes, vec![w2, k1]);
    m.terminate(b2, Term::Br(join));
    m.terminate(join, Term::Ret);

    m.optimise(ALL);

    let wave_count = m
        .blocks
        .iter()
        .flat_map(|blk| &blk.body)
        .filter(|&&id| {
            matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.waveReadLaneFirst.i32")
        })
        .count();
    assert_eq!(wave_count, 2, "branches containing wave ops must never be merged");
    m.write();
}

#[test]
fn hoist_loop_invariant_hoists_const_tex_and_raw_srv_loads_past_lds_stores_and_fptoui_folds() {
    let Kit { mut m, b: entry, reads, writes, .. } = kit();
    let i1t = m.int(1);
    let i8t = m.int(8);
    let i32t = m.int(32);
    let f32t = m.float();
    let i8p = m.ptr(i8t);
    let handle_ty = m.named_struct("dx.types.Handle", vec![i8p]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ret = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);

    let heap_ty = m.func_ty(handle_ty, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
    let ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let tex_load_ty = m.func_ty(
        res_ret,
        vec![i32t, handle_ty, i32t, i32t, i32t, i32t, i32t, i32t, i32t],
    );
    let tex_load_fn = m.function("dx.op.textureLoad.f32", tex_load_ty, Some(Attr::ReadOnly), false);
    let raw_load_ty = m.func_ty(res_ret, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);
    let raw_load_fn = m.function("dx.op.rawBufferLoad.f32", raw_load_ty, Some(Attr::ReadOnly), false);

    let lds_arr = m.array(64, i32t);
    let lds = m.global("lds", lds_arr, 3);

    let (k0, k1, k2, k4, k8, k66, k139, k216, k218) = (
        m.i32(0),
        m.i32(1),
        m.i32(2),
        m.i32(4),
        m.i32(8),
        m.i32(66),
        m.i32(139),
        m.i32(216),
        m.i32(218),
    );
    let k11 = m.i32(11);
    let f1 = m.f32(1.0f32.to_bits());
    let bfalse = m.bool(false);
    let iu = m.undef(i32t);
    let m1 = m.i8(1);

    let tex_props = m.aggregate(props_ty, &[k2, k0]); // Texture2D SRV (kind 2)
    let buf_props = m.aggregate(props_ty, &[k11, k0]); // ByteAddressBuffer SRV (kind 11)

    let h_tex_raw = m.call(entry, heap_fn, vec![k218, k1, bfalse, bfalse]);
    let h_tex = m.call(entry, ann_fn, vec![k216, h_tex_raw, tex_props]);
    let h_buf_raw = m.call(entry, heap_fn, vec![k218, k2, bfalse, bfalse]);
    let h_buf = m.call(entry, ann_fn, vec![k216, h_buf_raw, buf_props]);
    let x = m.call(entry, reads, vec![k0, k1]);
    let xf = m.cast(entry, Cast::Bitcast, x, f32t);

    // Also test exact-range `fptoui(uitofp(x & 7))` -> `x & 7`.
    let k7 = m.i32(7);
    let small = m.bin(entry, Bin::And, x, k7);
    let small_f = m.cast(entry, Cast::UiToFp, small, f32t);
    let small_back = m.cast(entry, Cast::FpToUi, small_f, i32t);
    m.call(entry, writes, vec![small_back, k0]);

    let hdr = m.new_block();
    let body = m.new_block();
    let latch = m.new_block();
    let done = m.new_block();
    m.terminate(entry, Term::Br(hdr));

    let iv = m.phi(hdr, i32t);
    let inv = m.bin(hdr, Bin::SDiv, f1, xf);
    let guard = m.cmp(hdr, pred::IULT, iv, k4);
    m.terminate(hdr, Term::CondBr(guard, body, latch));

    // Non-header guarded block inside loop: LDS store + const SRV textureLoad + const SRV rawBufferLoad.
    let ptr = m.element(body, lds, iv);
    m.store(body, ptr, iv);
    let tl = m.call(body, tex_load_fn, vec![k66, h_tex, k0, k2, k0, iu, iu, iu, iu]);
    let t0 = m.extract(body, tl, 0);
    let rl = m.call(body, raw_load_fn, vec![k139, h_buf, k0, iu, m1, k4]);
    let r0 = m.extract(body, rl, 0);
    let prod = m.bin(body, Bin::Mul, t0, r0);
    let out = m.bin(body, Bin::Add, prod, inv);
    let out_i = m.cast(body, Cast::Bitcast, out, i32t);
    m.store(body, ptr, out_i);
    m.terminate(body, Term::Br(latch));

    let next = m.bin(latch, Bin::Add, iv, k1);
    let cont = m.cmp(latch, pred::IULT, next, k8);
    m.terminate(latch, Term::CondBr(cont, hdr, done));
    m.set_phi(iv, vec![(k0, entry), (next, latch)]);

    let fin = m.element(done, lds, k0);
    let fin_v = m.load(done, fin);
    m.call(done, writes, vec![fin_v, k1]);
    m.terminate(done, Term::Ret);

    m.optimise(ALL);

    let in_entry = |pred: fn(&Module, u32) -> bool| -> bool {
        m.blocks[entry].body.iter().any(|&id| pred(&m, id))
    };
    assert!(
        in_entry(|m, id| matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.textureLoad.f32")),
        "const-coord read-only SRV textureLoad must hoist past LDS stores"
    );
    assert!(
        in_entry(|m, id| matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.rawBufferLoad.f32")),
        "const-offset read-only SRV rawBufferLoad must hoist past LDS stores"
    );
    assert!(
        in_entry(|m, id| matches!(m.insts[id as usize].op, Op::Bin(Bin::SDiv, ..))),
        "invariant header float fdiv must hoist out of loop"
    );
    let fptoui_count = m
        .blocks
        .iter()
        .flat_map(|blk| &blk.body)
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cast(Cast::FpToUi, _)))
        .count();
    assert_eq!(fptoui_count, 0, "fptoui(uitofp(x & 7)) must fold directly to x & 7");
    m.write();
}

#[test]
fn eliminate_bounded_loop_counters_proves_bitclear_and_affine_and_keeps_unbounded() {
    use crate::bitcode::Tag;

    // Helper: build a single-back-edge loop guarded by a Tag::Counter PHI/add/cmp
    // with `limit`, exiting to `abort` when `cnt >= limit`, else back-edge if `natural_cond`.
    // Returns whether any `Tag::Counter` or `discard` survives `m.optimise(ALL)`.
    let run_case = |kind: &str, limit: u32| -> (usize, usize) {
        let Kit { mut m, b: entry, reads, writes, .. } = kit();
        let void = m.void();
        let i32t = m.int(32);
        let i1t = m.int(1);
        let disc_ty = m.func_ty(void, vec![i32t, i1t]);
        let disc_fn = m.function("dx.op.discard", disc_ty, Some(Attr::NoUnwind), false);

        let (k0, k1, k16, k82, klim) = (m.i32(0), m.i32(1), m.i32(16), m.i32(82), m.i32(limit));
        let start = m.call(entry, reads, vec![k0, k1]);

        let hdr = m.new_block();
        let latch = m.new_block();
        let abort = m.new_block();
        let done = m.new_block();
        m.terminate(entry, Term::Br(hdr));

        let cnt = m.phi(hdr, i32t);
        m.tag(cnt, Tag::Counter);
        let iv = m.phi(hdr, i32t);
        let acc = m.phi(hdr, i32t);

        let next_acc = m.bin(hdr, Bin::Add, acc, iv);
        let (next_iv, nat_cond) = match kind {
            "bitclear" => {
                let m1 = m.bin(hdr, Bin::Sub, iv, k1);
                let cleared = m.bin(hdr, Bin::And, iv, m1);
                let more = m.cmp(hdr, pred::NE, cleared, k0);
                (cleared, more)
            }
            "affine_lt" => {
                let ni = m.bin(hdr, Bin::Add, iv, k1);
                let more = m.cmp(hdr, pred::IULT, ni, k16);
                (ni, more)
            }
            "affine_le" => {
                let ni = m.bin(hdr, Bin::Add, iv, k1);
                let more = m.cmp(hdr, pred::IULE, ni, k16);
                (ni, more)
            }
            _ => {
                let ni = m.call(hdr, reads, vec![iv, k1]);
                let more = m.cmp(hdr, pred::NE, ni, k0);
                (ni, more)
            }
        };
        m.terminate(hdr, Term::CondBr(nat_cond, latch, done));

        let next_cnt = m.bin(latch, Bin::Add, cnt, k1);
        m.tag(next_cnt, Tag::Counter);
        let under = m.cmp(latch, pred::IULT, next_cnt, klim);
        m.tag(under, Tag::Counter);
        m.terminate(latch, Term::CondBr(under, hdr, abort));

        m.set_phi(cnt, vec![(k0, entry), (next_cnt, latch)]);
        let iv_init = if kind == "bitclear" || kind == "unbounded" { start } else { k0 };
        m.set_phi(iv, vec![(iv_init, entry), (next_iv, latch)]);
        m.set_phi(acc, vec![(k0, entry), (next_acc, latch)]);

        let yes = m.bool(true);
        m.call(abort, disc_fn, vec![k82, yes]);
        m.terminate(abort, Term::Ret);

        m.call(done, writes, vec![next_acc, k0]);
        m.terminate(done, Term::Ret);

        m.optimise(ALL);

        let disc_left = m
            .blocks
            .iter()
            .flat_map(|blk| &blk.body)
            .filter(|&&id| matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.discard"))
            .count();
        let cnt_left = m
            .blocks
            .iter()
            .flat_map(|blk| blk.phis.iter().chain(&blk.body))
            .filter(|&&id| m.loop_counters.contains(&id))
            .count();
        m.write();
        (disc_left, cnt_left)
    };

    // Bit-clearing `m & (m - 1)` takes at most 32 iterations -> proved under limit 64.
    assert_eq!(run_case("bitclear", 64), (0, 0), "bitclear loop counter & abort discard must vanish");
    // Post-increment `ni = i + 1; ni < 16` takes at most 15 back-edges (< 16) -> proved.
    assert_eq!(run_case("affine_lt", 16), (0, 0), "affine i<16 loop counter must vanish for limit 16");
    // Post-increment `ni = i + 1; ni <= 16` takes 16 back-edges (hits limit 16!) -> MUST STAY GUARDED.
    let (disc_le, cnt_le) = run_case("affine_le", 16);
    assert!(disc_le > 0 && cnt_le > 0, "affine i<=16 at limit 16 must keep guard");
    // Unbounded dynamic loop -> MUST STAY GUARDED.
    let (disc_u, cnt_u) = run_case("unbounded", 1024);
    assert!(disc_u > 0 && cnt_u > 0, "unbounded loop must keep guard");
}

#[test]
fn view_id_deps_tracks_independent_outputs_control_deps_and_globals() {
    let Kit { mut m, b: entry, .. } = kit();
    let void = m.void();
    let i32t = m.int(32);
    let i8t = m.int(8);
    let f32t = m.float();
    let load_ty = m.func_ty(f32t, vec![i32t, i32t, i32t, i8t, i32t]);
    let load_fn = m.function("dx.op.loadInput.f32", load_ty, Some(Attr::ReadNone), false);
    let store_ty = m.func_ty(void, vec![i32t, i32t, i32t, i8t, f32t]);
    let store_fn = m.function("dx.op.storeOutput.f32", store_ty, Some(Attr::NoUnwind), false);

    let arr2 = m.array(2, f32t);
    let g = m.global("scratch", arr2, 3);
    let (k0, k1, k2, k4, k5, c0, iu) = (
        m.i32(0),
        m.i32(1),
        m.i32(2),
        m.i32(4),
        m.i32(5),
        m.i8(0),
        m.undef(i32t),
    );
    let (f0, f1) = (m.f32(0.0f32.to_bits()), m.f32(1.0f32.to_bits()));

    let in0 = m.call(entry, load_fn, vec![k4, k0, k0, c0, iu]);
    let in1 = m.call(entry, load_fn, vec![k4, k1, k0, c0, iu]);
    let in2 = m.call(entry, load_fn, vec![k4, k2, k0, c0, iu]);

    // Output 0 depends only on Input 0 (direct dataflow).
    m.call(entry, store_fn, vec![k5, k0, k0, c0, in0]);

    // Output 2 depends only on Input 2 (through Global memory store/load).
    let p0 = m.element(entry, g, k0);
    m.store(entry, p0, in2);
    let g_val = m.load(entry, p0);
    m.call(entry, store_fn, vec![k5, k2, k0, c0, g_val]);

    // Output 1 depends only on Input 1 (through control dependence + Phi).
    let t_blk = m.new_block();
    let f_blk = m.new_block();
    let join = m.new_block();
    let cond = m.cmp(entry, pred::OGT, in1, f0);
    m.terminate(entry, Term::CondBr(cond, t_blk, f_blk));
    m.terminate(t_blk, Term::Br(join));
    m.terminate(f_blk, Term::Br(join));
    let phi = m.phi(join, f32t);
    m.set_phi(phi, vec![(f1, t_blk), (f0, f_blk)]);
    m.call(join, store_fn, vec![k5, k1, k0, c0, phi]);
    m.terminate(join, Term::Ret);

    let inputs = [(Some(0), 0, 1), (Some(1), 0, 1), (Some(2), 0, 1)];
    let outputs = [(Some(0), 0, 1), (Some(1), 0, 1), (Some(2), 0, 1)];
    let deps = m.view_id_deps(&inputs, &outputs).expect("exact view_id_deps");
    // Row 0 col 0 -> slot 0 (bit 0 = 1), row 1 col 0 -> slot 4 (bit 4 = 16), row 2 col 0 -> slot 8 (bit 8 = 256).
    assert_eq!(deps, vec![1, 0, 0, 0, 16, 0, 0, 0, 256]);
}

#[test]
fn track_b_dxil_folds_zero_carry_shift_f16_peel_bfe_imax_and_tex_cse() {
    let Kit { mut m, b: entry, reads, writes, .. } = kit();
    let i32t = m.int(32);
    let i16t = m.int(16);
    let i1t = m.int(1);
    let f32t = m.float();
    let f16t = m.half();
    let i8t = m.int(8);
    let i8p = m.ptr(i8t);
    let handle = m.named_struct("dx.types.Handle", vec![i8p]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ret = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);

    let heap_ty = m.func_ty(handle, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadOnly), false);
    let ann_ty = m.func_ty(handle, vec![i32t, handle, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let tex_load_ty = m.func_ty(res_ret, vec![i32t, handle, i32t, i32t, i32t, i32t, i32t, i32t, i32t]);
    let tex_load_fn = m.function("dx.op.textureLoad.f32", tex_load_ty, Some(Attr::ReadOnly), false);
    let f16_to_f32_ty = m.func_ty(f32t, vec![i32t, i32t]);
    let f16_to_f32_fn = m.function("dx.op.legacyF16ToF32", f16_to_f32_ty, Some(Attr::ReadNone), false);
    let bin_i32_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let bin_i32_fn = m.function("dx.op.binary.i32", bin_i32_ty, Some(Attr::ReadNone), false);
    let ter_i32_ty = m.func_ty(i32t, vec![i32t, i32t, i32t, i32t]);
    let ter_i32_fn = m.function("dx.op.tertiary.i32", ter_i32_ty, Some(Attr::ReadNone), false);

    let (k0, k1, k2, k3, k4, k8, k37, k52, k66, k131, k216, k218) = (
        m.i32(0),
        m.i32(1),
        m.i32(2),
        m.i32(3),
        m.i32(4),
        m.i32(8),
        m.i32(37),
        m.i32(52),
        m.i32(66),
        m.i32(131),
        m.i32(216),
        m.i32(218),
    );
    let bfalse = m.bool(false);
    let iu = m.undef(i32t);
    let k409 = m.i32(0x409);
    let tex_props = m.aggregate(props_ty, &[k2, k409]);
    let h_raw = m.call(entry, heap_fn, vec![k218, k0, bfalse, bfalse]);
    let h_tex = m.call(entry, ann_fn, vec![k216, h_raw, tex_props]);

    // 1. Zero-carry LShr(Add(base & ~7, 3), 3) -> LShr(base & ~7, 3) (Add disappears!).
    let x = m.call(entry, reads, vec![k0, k1]);
    let k_n7 = m.i32(!7u32);
    let aligned = m.bin(entry, Bin::And, x, k_n7);
    let plus3 = m.bin(entry, Bin::Add, aligned, k3);
    let shifted = m.bin(entry, Bin::LShr, plus3, k3);

    // 2. legacyF16ToF32(And(ZExt(Bitcast(h, i16), i32), 0xFFFF)) -> FpExt(h).
    let xf = m.cast(entry, Cast::Bitcast, x, f32t);
    let h = m.cast(entry, Cast::FpTrunc, xf, f16t);
    let h_i16 = m.cast(entry, Cast::Bitcast, h, i16t);
    let h_i32 = m.cast(entry, Cast::ZExt, h_i16, i32t);
    let k_ffff = m.i32(0xFFFF);
    let h_masked = m.bin(entry, Bin::And, h_i32, k_ffff);
    let peeled = m.call(entry, f16_to_f32_fn, vec![k131, h_masked]);
    let peeled_i = m.cast(entry, Cast::Bitcast, peeled, i32t);

    // 3. Constant IMax(37) and Ubfe(52) fold completely.
    let neg5 = m.i32((-5i32) as u32);
    let c_imax = m.call(entry, bin_i32_fn, vec![k37, neg5, k3]);
    let k_abcd = m.i32(0xABCD);
    let c_ubfe = m.call(entry, ter_i32_fn, vec![k52, k8, k4, k_abcd]);
    let comb = m.bin(entry, Bin::Add, c_imax, c_ubfe);

    // 4. Cross-block explicit-LOD read-only SRV textureLoad CSE.
    let t1 = m.call(entry, tex_load_fn, vec![k66, h_tex, k0, x, k0, iu, iu, iu, iu]);
    let t1_0 = m.extract(entry, t1, 0);
    let child = m.new_block();
    let other = m.new_block();
    let cond = m.cmp(entry, pred::NE, x, k0);
    m.terminate(entry, Term::CondBr(cond, child, other));

    let t2 = m.call(child, tex_load_fn, vec![k66, h_tex, k0, x, k0, iu, iu, iu, iu]);
    let t2_0 = m.extract(child, t2, 0);
    let sum_f = m.bin(child, Bin::Add, t1_0, t2_0);
    let sum_i = m.cast(child, Cast::Bitcast, sum_f, i32t);
    m.call(child, writes, vec![shifted, peeled_i]);
    m.call(child, writes, vec![comb, sum_i]);
    m.terminate(child, Term::Ret);
    m.terminate(other, Term::Ret);

    m.optimise(ALL);

    let mut tex_loads = 0usize;
    let mut legacy_f16 = 0usize;
    let mut folded_const_seen = false;
    for blk in &m.blocks {
        for &id in &blk.body {
            match &m.insts[id as usize].op {
                Op::Call(f, args) => {
                    let name = m.funcs[*f as usize].name.as_str();
                    if name == "dx.op.textureLoad.f32" {
                        tex_loads += 1;
                    }
                    if name == "dx.op.legacyF16ToF32" {
                        legacy_f16 += 1;
                    }
                    if name == "dx.op.bufferStore.i32" && m.int_k(args[0]) == Some((32, 3 + 0xBC)) {
                        folded_const_seen = true;
                    }
                }
                Op::Bin(Bin::Add, _, k) if m.int_k(*k) == Some((32, 3)) => {
                    panic!("zero-carry Add(base & ~7, 3) before LShr(_, 3) should have folded");
                }
                _ => {}
            }
        }
    }
    assert_eq!(tex_loads, 1, "identical read-only textureLoad in dominated child must CSE");
    assert_eq!(legacy_f16, 0, "legacyF16ToF32 of masked half bitcast must peel to FpExt");
    assert!(folded_const_seen, "IMax(-5, 3) + Ubfe(8, 4, 0xABCD) must fold to 3 + 0xBC");
    m.write();
}

#[test]
fn batch_d_normalize_hoist_mesh_folds_empty_diamond_wave_ballot_and_is_nan() {
    // 1. D3b: finite normalize(x, y, z) hoists 1 `select(dot > 0, rsqrt, 0)` and
    // drops all 3 legacy selects; non-finite `(1/d)` component stays guarded.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        m.finite_reads = true;
        let i8t = m.int(8);
        let i8p = m.ptr(i8t);
        let i32t = m.int(32);
        let f32t = m.float();
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k1, k2, k25, k139, k4) = (m.i32(0), m.i32(1), m.i32(2), m.i32(25), m.i32(139), m.i32(4));
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);
        let one_f = m.f32(1.0f32.to_bits());

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let x = m.extract(b, ld, 0);
        let y = m.extract(b, ld, 1);
        let z = m.extract(b, ld, 2);
        let d = m.extract(b, ld, 3);
        let xx = m.bin(b, Bin::Mul, x, x);
        let yy = m.bin(b, Bin::Mul, y, y);
        let zz = m.bin(b, Bin::Mul, z, z);
        let dot0 = m.bin(b, Bin::Add, xx, yy);
        let dot = m.bin(b, Bin::Add, dot0, zz);
        let r = m.call(b, unary_f32, vec![k25, dot]);

        let make_legacy = |m: &mut Module, c: V, rf: V| -> V {
            let prod = m.bin(b, Bin::Mul, c, rf);
            let cz = m.cmp(b, pred::OEQ, c, zf);
            let rz = m.cmp(b, pred::OEQ, rf, zf);
            let orz = m.bin(b, Bin::Or, cz, rz);
            let sel = m.select(b, orz, zf, prod);
            if let V::Inst(si) = sel {
                m.legacy.insert(si);
            }
            sel
        };
        let nx = make_legacy(&mut m, x, r);
        let ny = make_legacy(&mut m, y, r);
        let nz = make_legacy(&mut m, z, r);

        // Non-NaN vector: components come from unguarded `1.0 / d` (may be +-inf, never NaN).
        // Hoists via shared `valid = (dot > 0.0) & (dot <= f32::MAX)` with `select(valid, c * r, 0.0)`.
        let inv_d = m.bin(b, Bin::SDiv, one_f, d);
        let nf_sq = m.bin(b, Bin::Mul, inv_d, inv_d);
        let nf_dot = m.bin(b, Bin::Add, nf_sq, xx);
        let nf_r = m.call(b, unary_f32, vec![k25, nf_dot]);
        let nf_nx = make_legacy(&mut m, inv_d, nf_r);
        let nf_ny = make_legacy(&mut m, x, nf_r);

        // May-be-NaN vector: `y / d` can produce `0.0 / 0.0 = NaN` -> MUST stay in `m.legacy`!
        let nan_q = m.bin(b, Bin::SDiv, y, d);
        let nan_sq = m.bin(b, Bin::Mul, nan_q, nan_q);
        let nan_dot = m.bin(b, Bin::Add, nan_sq, zz);
        let nan_r = m.call(b, unary_f32, vec![k25, nan_dot]);
        let nan_nx = make_legacy(&mut m, nan_q, nan_r);
        let nan_ny = make_legacy(&mut m, z, nan_r);

        let nx_i = m.cast(b, Cast::Bitcast, nx, i32t);
        let ny_i = m.cast(b, Cast::Bitcast, ny, i32t);
        let nz_i = m.cast(b, Cast::Bitcast, nz, i32t);
        let nf_nx_i = m.cast(b, Cast::Bitcast, nf_nx, i32t);
        let nf_ny_i = m.cast(b, Cast::Bitcast, nf_ny, i32t);
        let nan_nx_i = m.cast(b, Cast::Bitcast, nan_nx, i32t);
        let nan_ny_i = m.cast(b, Cast::Bitcast, nan_ny, i32t);
        m.call(b, writes, vec![nx_i, ny_i]);
        m.call(b, writes, vec![nz_i, nf_nx_i]);
        m.call(b, writes, vec![nf_ny_i, nan_nx_i]);
        m.call(b, writes, vec![nan_ny_i, k1]);
        let _ = (reads, k2);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        // Finite + non-NaN normalize groups hoist out of `m.legacy`, while the
        // may-be-NaN `y / d` group MUST remain guarded in `m.legacy`.
        assert!(
            m.legacy.len() <= 2 && !m.legacy.is_empty(),
            "finite & non-NaN normalize legacy muls must hoist while may-be-NaN y/d stays guarded (legacy={:?})",
            m.legacy
        );
        let ole_max_count = m.blocks[0]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::OLE, _, rhs) if m.float_k(rhs) == Some(f32::MAX)))
            .count();
        assert_eq!(ole_max_count, 1, "expected 1 shared `dot <= f32::MAX` guard for non-NaN 1/d normalize");
        m.write();
    }

    // 2. Mesh 2a + 2b + 2d: `m0` unpack/clamp + empty-diamond CFG collapse + `emit_indices` dup check.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let (k0, k1, k10, k12, k127, k128, kfff, k1ff, kneg) = (
            m.i32(0),
            m.i32(1),
            m.i32(10),
            m.i32(12),
            m.i32(127),
            m.i32(128),
            m.i32(0xFFF),
            m.i32(0x1FF),
            m.i32(0x8000_0000),
        );
        let raw_v = m.call(b0, reads, vec![k0, k1]);
        let raw_p = m.call(b0, reads, vec![k1, k0]);
        let nv_m = m.bin(b0, Bin::And, raw_v, k127);
        let nv = m.bin(b0, Bin::Add, nv_m, k1); // [1, 128]
        let np_m = m.bin(b0, Bin::And, raw_p, k127);
        let np = m.bin(b0, Bin::Add, np_m, k1); // [1, 128]
        let np_sh = m.bin(b0, Bin::Shl, np, k12);
        let m0 = m.bin(b0, Bin::Or, np_sh, nv);
        let un_nv = m.bin(b0, Bin::And, m0, kfff);
        let un_np = m.bin(b0, Bin::LShr, m0, k12);
        let lt128 = m.cmp(b0, pred::IULT, un_nv, k128);
        let clamped_nv = m.select(b0, lt128, un_nv, k128);

        // Duplicate `emit_indices` bounds check:
        let i0 = m.bin(b0, Bin::And, raw_v, k1ff);
        let i1 = m.bin(b0, Bin::And, raw_p, k1ff);
        let i1_sh = m.bin(b0, Bin::Shl, i1, k10);
        let raw_packed = m.bin(b0, Bin::Or, i0, i1_sh);
        let oob0 = m.cmp(b0, pred::IUGE, i0, clamped_nv);
        let oob1 = m.cmp(b0, pred::IUGE, i1, clamped_nv);
        let oob = m.bin(b0, Bin::Or, oob0, oob1);
        let sel = m.select(b0, oob, kneg, raw_packed);
        let slt = m.cmp(b0, pred::SLT, sel, k0);
        let e0 = m.bin(b0, Bin::And, sel, k1ff);
        let dup0 = m.cmp(b0, pred::IUGE, e0, clamped_nv);
        let culled = m.bin(b0, Bin::Or, slt, dup0);
        let i32t = m.int(32);
        let culled_i = m.cast(b0, Cast::ZExt, culled, i32t);

        // Empty diamond `b0 -> (bt, bf) -> bm`.
        let bt = m.new_block();
        let bf = m.new_block();
        let bm = m.new_block();
        let cond = m.cmp(b0, pred::EQ, raw_v, k0);
        m.terminate(b0, Term::CondBr(cond, bt, bf));
        m.terminate(bt, Term::Br(bm));
        m.terminate(bf, Term::Br(bm));
        m.call(bm, writes, vec![clamped_nv, un_np]);
        m.call(bm, writes, vec![culled_i, sel]);
        m.terminate(bm, Term::Ret);

        m.optimise(ALL);

        let cond_brs = m.blocks.iter().filter(|blk| matches!(blk.term, Some(Term::CondBr(..)))).count();
        assert_eq!(cond_brs, 0, "empty diamond must collapse to unconditional branch");
        let iuge_count = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::IUGE, _, _)))
            .count();
        assert_eq!(iuge_count, 2, "duplicate emit_indices IUGE check must fold away (only oob0 + oob1 remain)");
        m.write();
    }

    // 3. D4b-2 + D4a: same-block WaveAnyTrue & WaveReadLaneFirst(ballot(true)),
    // while conditional ballot and cross-block ballot stay un-folded, and
    // exact `is_nan_f32` folds `IUGT` on `exp2` while preserving `IULT`.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        m.wave_size = Some(32);
        let i32t = m.int(32);
        let i1t = m.int(1);
        let f32t = m.float();
        let i4_ty = m.named_struct("dx.types.i4", vec![i32t; 4]);
        let bal_ty = m.func_ty(i4_ty, vec![i32t, i1t]);
        let bal_fn = m.function("dx.op.waveActiveBallot", bal_ty, Some(Attr::NoUnwind), false);
        let u1i_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let unary_i = m.function("dx.op.unary.i32", u1i_ty, Some(Attr::ReadNone), false);
        let rla_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let rla_fn = m.function("dx.op.waveReadLaneAt.i32", rla_ty, Some(Attr::NoUnwind), false);
        let u1f_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f = m.function("dx.op.unary.f32", u1f_ty, Some(Attr::ReadNone), false);

        let (k0, k1, k21, k32, k116, k117) = (m.i32(0), m.i32(1), m.i32(21), m.i32(32), m.i32(116), m.i32(117));
        let ktrue = m.bool(true);
        let x = m.call(b0, reads, vec![k0, k1]);
        let cond = m.cmp(b0, pred::NE, x, k0);

        // Positive WaveAnyTrue + negative conditional WaveReadLaneAt
        let b_cond = m.call(b0, bal_fn, vec![k116, cond]);
        let lo_cond = m.extract(b0, b_cond, 0);
        let any_c = m.cmp(b0, pred::NE, lo_cond, k0);
        let first_cond = m.call(b0, unary_i, vec![k32, lo_cond]);
        let rla_cond = m.call(b0, rla_fn, vec![k117, x, first_cond]);

        // Positive WaveReadLaneFirst from ballot(true)
        let b_true = m.call(b0, bal_fn, vec![k116, ktrue]);
        let lo_true = m.extract(b0, b_true, 0);
        let first_true = m.call(b0, unary_i, vec![k32, lo_true]);
        let rla_true = m.call(b0, rla_fn, vec![k117, x, first_true]);

        // D4a: FMax(exp2(x), 0.0) has exact_non_nan_floor(0.0) (never NaN) but can be +inf.
        let b2f_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f = m.function("dx.op.binary.f32", b2f_ty, Some(Attr::ReadNone), false);
        let xf = m.cast(b0, Cast::Bitcast, x, f32t);
        let zf = m.f32(0);
        let k35 = m.i32(35);
        let ex0 = m.call(b0, unary_f, vec![k21, xf]);
        let ex = m.call(b0, bin_f, vec![k35, ex0, zf]);
        let ex_i = m.cast(b0, Cast::Bitcast, ex, i32t);
        let k7fff = m.i32(0x7FFF_FFFF);
        let k7f80 = m.i32(0x7F80_0000);
        let abs_ex = m.bin(b0, Bin::And, ex_i, k7fff);
        let is_nan = m.cmp(b0, pred::IUGT, abs_ex, k7f80);
        let is_fin = m.cmp(b0, pred::IULT, abs_ex, k7f80);

        // Cross-block ballot check MUST NOT fold in b1.
        let b1 = m.new_block();
        let b2 = m.new_block();
        m.terminate(b0, Term::CondBr(cond, b1, b2));
        let cross_any = m.cmp(b1, pred::NE, lo_cond, k0);
        let cross_i = m.cast(b1, Cast::ZExt, cross_any, i32t);
        let any_i = m.cast(b1, Cast::ZExt, any_c, i32t);
        let nan_i = m.cast(b1, Cast::ZExt, is_nan, i32t);
        let fin_i = m.cast(b1, Cast::ZExt, is_fin, i32t);
        m.call(b1, writes, vec![any_i, rla_true]);
        m.call(b1, writes, vec![rla_cond, cross_i]);
        m.call(b1, writes, vec![nan_i, fin_i]);
        m.terminate(b1, Term::Ret);
        m.terminate(b2, Term::Ret);

        m.optimise(ALL);

        let count_fn = |name: &str| {
            m.blocks
                .iter()
                .flat_map(|blk| blk.body.iter())
                .filter(|&&id| matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == name))
                .count()
        };
        assert_eq!(count_fn("dx.op.waveAnyTrue"), 1, "only same-block ballot must fold to WaveAnyTrue");
        assert_eq!(count_fn("dx.op.waveReadLaneFirst.i32"), 1, "ballot(true) must fold to WaveReadLaneFirst");
        assert_eq!(count_fn("dx.op.waveReadLaneAt.i32"), 1, "conditional ballot must keep WaveReadLaneAt");
        let iugt_nan = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::IUGT, _, k) if m.int_k(k) == Some((32, 0x7F80_0000))))
            .count();
        let iult_fin = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::IULT, _, k) if m.int_k(k) == Some((32, 0x7F80_0000))))
            .count();
        assert_eq!(iugt_nan, 0, "exp2 is_nan (IUGT) must fold to false");
        assert_eq!(iult_fin, 1, "exp2 is_finite (IULT) must NOT fold because exp2 can be +inf");
        m.write();
    }
}

#[test]
fn batch_g_consumer_guarded_legacy_mul_and_finite_select_denom_and_fmad_zero() {
    // 1. Consumer-guarded legacy_mul pruning (positive: Saturate / FMax(+0.0) / FMin(-1.0);
    //    negative: FMax(-0.0) or unguarded FAdd consumer must stay guarded), plus `FMad(a, b, ±0.0)`.
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.fast_math = 0x18; // nsz | arcp
        m.finite_reads = true;
        let i8t = m.int(8);
        let i8p = m.ptr(i8t);
        let i32t = m.int(32);
        let f32t = m.float();
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1f_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f = m.function("dx.op.unary.f32", u1f_ty, Some(Attr::ReadNone), false);
        let b2f_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f = m.function("dx.op.binary.f32", b2f_ty, Some(Attr::ReadNone), false);
        let t3f_ty = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
        let ter_f = m.function("dx.op.tertiary.f32", t3f_ty, Some(Attr::ReadNone), false);

        let h = m.undef(h_ty);
        let mask15 = m.int_const(i8t, 15);
        let (k0, k4, k7, k16, k25, k35, k36, k46, k139) = (
            m.i32(0),
            m.i32(4),
            m.i32(7),
            m.i32(16),
            m.i32(25),
            m.i32(35),
            m.i32(36),
            m.i32(46),
            m.i32(139),
        );
        let (f0, fneg0, f1, fneg1, feps) = (
            m.f32(0.0f32.to_bits()),
            m.f32((-0.0f32).to_bits()),
            m.f32(1.0f32.to_bits()),
            m.f32((-1.0f32).to_bits()),
            m.f32(1e-4f32.to_bits()),
        );

        let ld0 = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let ld1 = m.call(b, raw_fn, vec![k139, h, k16, k0, mask15, k4]);
        let x0 = m.extract(b, ld0, 0);
        let x1 = m.extract(b, ld0, 1);
        let x2 = m.extract(b, ld0, 2);
        let x3 = m.extract(b, ld0, 3);
        let x4 = m.extract(b, ld1, 0);
        let y = m.extract(b, ld1, 1);
        let inv_y = m.bin(b, Bin::SDiv, f1, y); // potentially non-finite

        let make_legacy = |m: &mut Module, lhs: V, rhs: V| -> V {
            let prod = m.bin(b, Bin::Mul, lhs, rhs);
            let cz = m.cmp(b, pred::OEQ, lhs, f0);
            let rz = m.cmp(b, pred::OEQ, rhs, f0);
            let orz = m.bin(b, Bin::Or, cz, rz);
            let sel = m.select(b, orz, f0, prod);
            if let V::Inst(si) = sel {
                m.legacy.insert(si);
            }
            sel
        };

        // Positive cases: all 3 should drop their legacy guard (distinct lhs so CSE does not merge).
        let l_sat = make_legacy(&mut m, x0, inv_y);
        let o_sat = m.call(b, unary_f, vec![k7, l_sat]);
        let l_max = make_legacy(&mut m, x1, inv_y);
        let o_max = m.call(b, bin_f, vec![k35, l_max, f0]);
        let l_min = make_legacy(&mut m, x2, inv_y);
        let o_min = m.call(b, bin_f, vec![k36, l_min, fneg1]);

        // Negative cases: `FMax(-0.0)` and raw `fadd` MUST keep their legacy guard!
        let l_neg0 = make_legacy(&mut m, x3, inv_y);
        let o_neg0 = m.call(b, bin_f, vec![k35, l_neg0, fneg0]);
        let l_add = make_legacy(&mut m, x4, inv_y);
        let o_add = m.bin(b, Bin::Add, l_add, f1);

        // `Rsqrt(FMax(inv_y, 1e-4))` is finite (`rsqrt(+inf) == 0.0`, floor `1e-4 > 0.0`).
        let pos_nf = m.call(b, bin_f, vec![k35, inv_y, feps]);
        let rsq = m.call(b, unary_f, vec![k25, pos_nf]);
        let l_rsq = make_legacy(&mut m, rsq, feps);

        // `select_denom_nonzero`: `fdiv(1.0, select(x0 > 0, x0, -1.0))` is finite.
        let x_gt0 = m.cmp(b, pred::OGT, x0, f0);
        let safe_d = m.select(b, x_gt0, x0, fneg1);
        let safe_q = m.bin(b, Bin::SDiv, f1, safe_d);
        let l_q = make_legacy(&mut m, safe_q, feps);

        // `FMad(x0, y, +0.0)` -> `fmul`, `FMad(x0, 1.0, y)` -> `fadd`.
        let fm_z = m.call(b, ter_f, vec![k46, x0, y, f0]);
        let fm_1 = m.call(b, ter_f, vec![k46, x0, f1, y]);

        // `1.0 - Frc(x0)` is provably non-negative (`exact_nonneg`) -> `FMax(0.0, 1.0 - Frc(x0))` drops.
        let k22 = m.i32(22);
        let frc = m.call(b, unary_f, vec![k22, x0]);
        let one_m_frc = m.bin(b, Bin::Sub, f1, frc);
        let max_frc = m.call(b, bin_f, vec![k35, one_m_frc, f0]);

        let mut sink = |v: V| m.cast(b, Cast::Bitcast, v, i32t);
        let (s1, s2, s3, s4, s5, s6, s7, s8, s9, s10) = (
            sink(o_sat),
            sink(o_max),
            sink(o_min),
            sink(o_neg0),
            sink(o_add),
            sink(l_rsq),
            sink(l_q),
            sink(fm_z),
            sink(fm_1),
            sink(max_frc),
        );
        m.call(b, writes, vec![s1, s2]);
        m.call(b, writes, vec![s3, s4]);
        m.call(b, writes, vec![s5, s6]);
        m.call(b, writes, vec![s7, s8]);
        m.call(b, writes, vec![s9, s10]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let live_legacy = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| m.legacy.contains(&id))
            .count();
        assert_eq!(
            live_legacy,
            2,
            "only FMax(-0.0) and unguarded FAdd legacy muls should remain live"
        );
        let fmad_left = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.tertiary.f32"))
            .count();
        assert_eq!(fmad_left, 0, "FMad(a, b, 0.0) and FMad(a, 1.0, c) must simplify");
        m.write();
    }
}

#[test]
fn batch_g_ubfe_oob_hoist_mesh_counts_and_indexed_select_chain() {
    // 1. `Ubfe` in `or_implied_by_oob_select` + `hoist_set_mesh_output_counts`.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let void = m.void();
        let t3i_ty = m.func_ty(i32t, vec![i32t, i32t, i32t, i32t]);
        let ter_i = m.function("dx.op.tertiary.i32", t3i_ty, Some(Attr::ReadNone), false);
        let smc_ty = m.func_ty(void, vec![i32t, i32t, i32t]);
        let smc_fn = m.function("dx.op.setMeshOutputCounts", smc_ty, Some(Attr::NoUnwind), false);

        let (k0, k1, k9, k10, k52, k127, k168, k1ff, kneg) = (
            m.i32(0),
            m.i32(1),
            m.i32(9),
            m.i32(10),
            m.i32(52),
            m.i32(127),
            m.i32(168),
            m.i32(0x1FF),
            m.i32(0x8000_0000),
        );
        let raw_v = m.call(b0, reads, vec![k0, k1]);
        let raw_p = m.call(b0, reads, vec![k1, k0]);
        let nv_m = m.bin(b0, Bin::And, raw_v, k127);
        let nv = m.bin(b0, Bin::Add, nv_m, k1);
        let np_m = m.bin(b0, Bin::And, raw_p, k127);
        let np = m.bin(b0, Bin::Add, np_m, k1);

        // Diamond after `b0`, then `SetMeshOutputCounts` in `join` -> must hoist to `b0`!
        let bt = m.new_block();
        let bf = m.new_block();
        let join = m.new_block();
        let cond = m.cmp(b0, pred::NE, raw_v, k0);
        m.terminate(b0, Term::CondBr(cond, bt, bf));
        m.call(bt, writes, vec![raw_v, k0]);
        m.terminate(bt, Term::Br(join));
        m.call(bf, writes, vec![raw_p, k1]);
        m.terminate(bf, Term::Br(join));

        m.call(join, smc_fn, vec![k168, nv, np]);

        // Duplicate bounds check: `oob` checks `Ubfe(10, 10, raw_p)` while `emit_indices`
        // re-checks `(sel >> 10) & 0x1FF`.
        let u0 = m.bin(join, Bin::And, raw_p, k1ff);
        let u1 = m.call(join, ter_i, vec![k52, k10, k10, raw_p]);
        let oob0 = m.cmp(join, pred::IUGE, u0, nv);
        let oob1 = m.cmp(join, pred::IUGE, u1, nv);
        let oob = m.bin(join, Bin::Or, oob0, oob1);
        let sel = m.select(join, oob, kneg, raw_p);
        let slt = m.cmp(join, pred::SLT, sel, k0);
        let sh1 = m.bin(join, Bin::LShr, sel, k10);
        let e1 = m.bin(join, Bin::And, sh1, k1ff);
        let dup1 = m.cmp(join, pred::IUGE, e1, nv);
        let culled = m.bin(join, Bin::Or, slt, dup1);
        let culled_i = m.cast(join, Cast::ZExt, culled, i32t);
        m.call(join, writes, vec![culled_i, sel]);
        let _ = k9;
        m.terminate(join, Term::Ret);

        m.optimise(ALL);

        let smc_in_b0 = m.blocks[b0]
            .body
            .iter()
            .filter(|&&id| matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.setMeshOutputCounts"))
            .count();
        assert_eq!(smc_in_b0, 1, "SetMeshOutputCounts must hoist to entry block b0");
        let iuge_count = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::IUGE, _, _)))
            .count();
        assert_eq!(iuge_count, 2, "duplicate Ubfe emit_indices IUGE check must fold away");
        m.write();
    }

    // 2. `promote_indexed_select_chains`: 16-element loop-nested select chain promotes to private global.
    {
        let Kit { mut m, b: pre, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let (k0, k1, k16) = (m.i32(0), m.i32(1), m.i32(16));
        let mut elems = Vec::new();
        for idx in 0..16u32 {
            let ki = m.i32(idx);
            elems.push(m.call(pre, reads, vec![ki, k0]));
        }
        let hdr = m.new_block();
        let exit = m.new_block();
        m.terminate(pre, Term::Br(hdr));

        let iv = m.phi(hdr, i32t);
        let acc = m.phi(hdr, i32t);
        let mut cur = k0;
        for idx in 0..16u32 {
            let ki = m.i32(idx);
            let eq = m.cmp(hdr, pred::EQ, iv, ki);
            cur = m.select(hdr, eq, elems[idx as usize], cur);
        }
        let next_acc = m.bin(hdr, Bin::Add, acc, cur);
        let next_iv = m.bin(hdr, Bin::Add, iv, k1);
        m.set_phi(iv, vec![(k0, pre), (next_iv, hdr)]);
        m.set_phi(acc, vec![(k0, pre), (next_acc, hdr)]);
        let cont = m.cmp(hdr, pred::IULT, next_iv, k16);
        m.terminate(hdr, Term::CondBr(cont, hdr, exit));

        m.call(exit, writes, vec![next_acc, k0]);
        m.terminate(exit, Term::Ret);

        m.optimise(ALL);

        let sels_in_hdr = m.blocks[hdr]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
            .count();
        assert!(
            sels_in_hdr <= 1,
            "16-element loop-nested select chain must promote to indexed private global (leaving at most 1 OOB select, got {sels_in_hdr})"
        );
        assert!(
            m.globals.iter().any(|g| g.space == 0 && g.name.starts_with("__movrel_")),
            "expected __movrel_ private global to be created"
        );
        m.write();
    }
}

#[test]
fn batch_i_rsqrt_nonuniform_barriers_and_no_unroll() {
    // 1. Positive-floor `Rsqrt` (op 25) and `FDiv` bounds are exact while unguarded `Rsqrt` stays unbounded.
    {
        let Kit { mut m, b, reads, .. } = kit();
        let i32t = m.int(32);
        let f32t = m.float();
        let fmax_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        m.ptr(fmax_ty);
        let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
        m.ptr(unary_ty);
        let bin_f = m.function("dx.op.binary.f32", fmax_ty, Some(Attr::ReadNone), false);
        let un_f = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
        let (k0, k1, op_rsqrt, op_fmax) = (m.i32(0), m.i32(1), m.i32(25), m.i32(35));
        let raw_i = m.call(b, reads, vec![k0, k0]);
        let raw_f = m.cast(b, Cast::Bitcast, raw_i, f32t);
        let eps = m.f32(1e-6f32.to_bits());
        let safe_pos = m.call(b, bin_f, vec![op_fmax, raw_f, eps]);
        let rsqrt_safe = m.call(b, un_f, vec![op_rsqrt, safe_pos]);
        let rsqrt_unsafe = m.call(b, un_f, vec![op_rsqrt, raw_f]);
        let nz_u = m.bin(b, Bin::Or, raw_i, k1);
        let nz_f = m.cast(b, Cast::UiToFp, nz_u, f32t);
        let one = m.f32(1.0f32.to_bits());
        let fdiv_safe = m.bin(b, Bin::SDiv, one, nz_f);
        m.terminate(b, Term::Ret);

        assert!(m.bounded(rsqrt_safe, 8).is_some(), "rsqrt(max(x, 1e-6)) must be bounded");
        assert!(m.bounded(rsqrt_unsafe, 8).is_none(), "unguarded rsqrt(x) must stay unbounded");
        assert!(m.bounded(fdiv_safe, 8).is_some(), "1.0 / uitofp(u | 1) must be bounded");
    }

    // 2. Anticipable clamped `NonUniform` handle hoists across siblings (3 -> 1),
    //    whereas non-anticipable sibling with early `Ret` does NOT hoist.
    {
        let Kit { mut m, b: entry, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let i1t = m.int(1);
        let i8t = m.int(8);
        let i8p = m.ptr(i8t);
        let hty = m.named_struct("dx.types.Handle", vec![i8p]);
        let create_ty = m.func_ty(hty, vec![i32t, i32t, i1t, i1t]);
        m.ptr(create_ty);
        let create = m.function("dx.op.createHandleFromHeap", create_ty, Some(Attr::ReadNone), false);
        let umin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(umin_ty);
        let bin_i = m.function("dx.op.binary.i32", umin_ty, Some(Attr::ReadNone), false);
        let use_ty = m.func_ty(i32t, vec![hty]);
        m.ptr(use_ty);
        let use_h = m.function("use_handle", use_ty, Some(Attr::ReadOnly), false);

        let (k0, k1, op_umin, op_create) = (m.i32(0), m.i32(1), m.i32(40), m.i32(218));
        let (lim, raw_bit) = (m.i32(2097151), m.i32(2097152));
        let (no, yes) = (m.bool(false), m.bool(true));

        let cond_v = m.call(entry, reads, vec![k0, k0]);
        let idx_src = m.call(entry, reads, vec![k1, k0]);
        let cond = m.cmp(entry, pred::EQ, cond_v, k0);
        let left = m.new_block();
        let right = m.new_block();
        let merge = m.new_block();
        m.terminate(entry, Term::CondBr(cond, left, right));

        let emit_h = |m: &mut Module, blk: usize| -> V {
            let c = m.call(blk, bin_i, vec![op_umin, idx_src, lim]);
            let o = m.bin(blk, Bin::Or, c, raw_bit);
            let h = m.call(blk, create, vec![op_create, o, no, yes]);
            m.call(blk, use_h, vec![h])
        };
        let vl = emit_h(&mut m, left);
        m.terminate(left, Term::Br(merge));
        let vr = emit_h(&mut m, right);
        m.terminate(right, Term::Br(merge));
        let phi = m.phi(merge, i32t);
        m.set_phi(phi, vec![(vl, left), (vr, right)]);
        let vm = emit_h(&mut m, merge);
        let sum = m.bin(merge, Bin::Add, phi, vm);
        m.call(merge, writes, vec![sum, k0]);
        m.terminate(merge, Term::Ret);

        m.optimise(ALL);
        let handle_count = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| {
                matches!(
                    &m.insts[id as usize].op,
                    Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                )
            })
            .count();
        assert_eq!(handle_count, 1, "anticipable NonUniform handle chain must hoist and CSE 3 -> 1");
    }

    // 3. `narrow_barriers`: clears UAV fence when no UAV writes reach it, downgrades
    //    Wave-0-only reduction barrier (`tid < 32 -> tid < 16`) to `8`, keeps `9`
    //    before full-group LDS read.
    {
        let mut m = Module {
            threads: Some([128, 1, 1]),
            host_wave_min: 32,
            ..Default::default()
        };
        let i32t = m.int(32);
        let voidt = m.void();
        let lds_ty = m.array(64, i32t);
        let lds = m.global("lds", lds_ty, 3);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tid_ty);
        let tid_fn = m.function("dx.op.threadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let bar_ty = m.func_ty(voidt, vec![i32t, i32t]);
        m.ptr(bar_ty);
        let bar_fn = m.function("dx.op.barrier", bar_ty, Some(Attr::NoDuplicate), false);
        let w_ty = m.func_ty(voidt, vec![i32t]);
        m.ptr(w_ty);
        let uav_w = m.function("dx.op.rawBufferStore.i32", w_ty, None, false);
        let main_ty = m.func_ty(voidt, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);

        let entry = m.new_block();
        let w32 = m.new_block();
        let skip32 = m.new_block();
        let mid = m.new_block();
        let w16 = m.new_block();
        let skip16 = m.new_block();
        let end = m.new_block();

        let (k0, k16, k32, op_tid, op_bar, m2, m3, m11) = (
            m.i32(0),
            m.i32(16),
            m.i32(32),
            m.i32(95),
            m.i32(80),
            m.i32(2),
            m.i32(3),
            m.i32(11),
        );
        let tid = m.call(entry, tid_fn, vec![op_tid, k0]);
        let ptr0 = m.element(entry, lds, tid);
        m.store(entry, ptr0, tid);
        let b_uav2 = m.call(entry, bar_fn, vec![op_bar, m2]); // pure UAV fence -> must stay 2 (never 0)
        let b_uav3 = m.call(entry, bar_fn, vec![op_bar, m3]); // sync + UAV fence only -> must stay 3 (never invalid 1)
        let b_all = m.call(entry, bar_fn, vec![op_bar, m11]); // full-group write before -> must stay sync (9)
        let c32 = m.cmp(entry, pred::IULT, tid, k32);
        m.terminate(entry, Term::CondBr(c32, w32, skip32));

        let v32 = m.load(w32, ptr0);
        m.store(w32, ptr0, v32);
        m.terminate(w32, Term::Br(mid));
        m.terminate(skip32, Term::Br(mid));

        let b_wave0 = m.call(mid, bar_fn, vec![op_bar, m11]); // tid<32 -> tid<16 only -> must become fence-only (8)
        let c16 = m.cmp(mid, pred::IULT, tid, k16);
        m.terminate(mid, Term::CondBr(c16, w16, skip16));

        let v16 = m.load(w16, ptr0);
        m.store(w16, ptr0, v16);
        m.terminate(w16, Term::Br(end));
        m.terminate(skip16, Term::Br(end));

        let b_bcast = m.call(end, bar_fn, vec![op_bar, m11]); // all 128 lanes read after -> must stay sync (9)
        let p_zero = m.element(end, lds, k0);
        let out = m.load(end, p_zero);
        m.call(end, uav_w, vec![out]);
        m.terminate(end, Term::Ret);

        m.optimise(ALL);

        let mode_of = |v: V| -> u64 {
            let V::Inst(id) = v else { panic!("barrier must be inst") };
            let Op::Call(_, ref args) = m.insts[id as usize].op else { panic!("not call") };
            m.int_k(args[1]).expect("const mode").1
        };
        assert_eq!(mode_of(b_uav2), 2, "pure UAV fence (mode 2) must never strip to 0");
        assert_eq!(mode_of(b_uav3), 3, "sync+UAV fence without LDS (mode 3) must never strip to invalid mode 1");
        assert_eq!(mode_of(b_all), 9, "full-group LDS write barrier must drop UAV bit (11->9) and keep sync");
        assert_eq!(mode_of(b_wave0), 8, "Wave-0-only reduction barrier must downgrade 11->8");
        assert_eq!(mode_of(b_bcast), 9, "broadcast barrier before all-lane LDS read must stay 9");
    }

    // 4. `mark_no_unroll_large_loops`: marks heavy texture/atomic loop with `!llvm.loop.unroll.disable`
    //    and writes valid bitcode containing the metadata string.
    {
        let mut m = Module {
            threads: Some([8, 8, 1]),
            ..Default::default()
        };
        let i32t = m.int(32);
        let voidt = m.void();
        let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(gid_ty);
        let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
        let tex_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tex_ty);
        let tex_fn = m.function("dx.op.textureLoad.i32", tex_ty, Some(Attr::ReadOnly), false);
        let w_ty = m.func_ty(voidt, vec![i32t]);
        m.ptr(w_ty);
        let w_fn = m.function("dx.op.rawBufferStore.i32", w_ty, None, false);
        let main_ty = m.func_ty(voidt, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);

        let pre = m.new_block();
        let hdr = m.new_block();
        let exit = m.new_block();
        let (k0, k1, k63, op_gid) = (m.i32(0), m.i32(1), m.i32(63), m.i32(94));
        let gid = m.call(pre, gid_fn, vec![op_gid, k0]);
        m.terminate(pre, Term::Br(hdr));

        let iv = m.phi(hdr, i32t);
        let acc = m.phi(hdr, i32t);
        let mut cur = acc;
        for step in 0..4u32 {
            let ks = m.i32(step);
            let t = m.call(hdr, tex_fn, vec![iv, ks]);
            cur = m.bin(hdr, Bin::Add, cur, t);
        }
        // Pad with >= 90 pure-dependent ops so body exceeds threshold.
        for step in 0..92u32 {
            let ks = m.i32(step + 10);
            cur = m.bin(hdr, Bin::Xor, cur, ks);
        }
        let next_iv = m.bin(hdr, Bin::Add, iv, k1);
        m.set_phi(iv, vec![(k0, pre), (next_iv, hdr)]);
        m.set_phi(acc, vec![(k0, pre), (cur, hdr)]);
        let done = m.cmp(hdr, pred::IUGT, next_iv, k63);
        m.terminate(hdr, Term::CondBr(done, exit, hdr));
        let out_v = m.bin(exit, Bin::Add, cur, gid);
        m.call(exit, w_fn, vec![out_v]);
        m.terminate(exit, Term::Ret);

        m.optimise(ALL);
        assert!(m.blocks[hdr].no_unroll, "heavy texture loop must be marked no_unroll");
        let bc_with = m.write();
        m.blocks[hdr].no_unroll = false;
        let bc_without = m.write();
        assert!(
            bc_with.len() > bc_without.len(),
            "written bitcode must embed !llvm.loop metadata attachment when no_unroll is set"
        );
        // Verify constant `63` in the latch compare was obscured via entry `groupId.i32`.
        let Some(Term::CondBr(V::Inst(cid), _, _)) = m.blocks[hdr].term else {
            panic!("expected CondBr on latch");
        };
        let Op::Cmp(_, _, rhs) = m.insts[cid as usize].op else {
            panic!("expected Cmp on latch");
        };
        assert!(
            m.int_k(rhs).is_none(),
            "latch trip bound must be obscured to an entry-block uniform select"
        );
    }
}

#[test]
fn non_nan_normalised_and_select_exp2_and_movrel_cap() {
    // 1. Depth-to-world (`1.0 / d -> legacy_mul -> worldPos -> L = light - worldPos -> normalize(L)`):
    //    `L_norm` is proven finite (downstream legacy guard drops) while the outer normalize
    //    keeps its own guard (`±inf * 0 == 0`). Meanwhile `(+inf) - (+inf)` stays may-be-NaN,
    //    and `1.0 / rsqrt(eps + (1/d)^2)` stays nonfinite since `rsqrt(+inf) == 0.0`.
    {
        let mut k = kit();
        k.m.finite_reads = true;
        let f32t = k.m.float();
        let i32t = k.m.int(32);
        let u1_ty = k.m.func_ty(f32t, vec![i32t, f32t]);
        let b2_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let fma_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
        let unary = k.m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let bin_f = k.m.function("dx.op.binary.f32", b2_ty, Some(Attr::ReadNone), false);
        let fma_f = k.m.function("dx.op.tertiary.f32", fma_ty, Some(Attr::ReadNone), false);
        let read_f = |k: &mut Kit, idx: u32| -> V {
            let ki = k.m.i32(idx);
            let k0 = k.m.i32(0);
            let r = k.m.call(k.b, k.reads, vec![ki, k0]);
            k.m.cast(k.b, Cast::Bitcast, r, f32t)
        };
        let leg_mul = |k: &mut Kit, a: V, b: V| -> V {
            let z = k.m.f32(0);
            let m = k.m.bin(k.b, Bin::Mul, a, b);
            let za = k.m.cmp(k.b, pred::OEQ, a, z);
            let zb = k.m.cmp(k.b, pred::OEQ, b, z);
            let any_z = k.m.bin(k.b, Bin::Or, za, zb);
            let sel = k.m.select(k.b, any_z, z, m);
            if let V::Inst(si) = sel {
                k.m.legacy.insert(si);
            }
            sel
        };

        let d = read_f(&mut k, 0);
        let e = read_f(&mut k, 1);
        let dir_x = read_f(&mut k, 2);
        let dir_y = read_f(&mut k, 3);
        let light_x = read_f(&mut k, 4);
        let light_y = read_f(&mut k, 5);
        let one = k.m.f32(1.0f32.to_bits());
        let eps = k.m.f32(1.0e-4f32.to_bits());
        let neg10 = k.m.f32((-10.0f32).to_bits());
        let zero = k.m.f32(0);
        let op_rsqrt = k.m.i32(25);
        let op_exp2 = k.m.i32(21);
        let op_fmax = k.m.i32(35);
        let op_fma = k.m.i32(46);

        let inv_d = k.m.bin(k.b, Bin::SDiv, one, d);
        let inv_e = k.m.bin(k.b, Bin::SDiv, one, e);
        let wx = leg_mul(&mut k, inv_d, dir_x);
        let wy = leg_mul(&mut k, inv_d, dir_y);
        let lx = k.m.bin(k.b, Bin::Sub, light_x, wx);
        let ly = k.m.bin(k.b, Bin::Sub, light_y, wy);
        let lx2 = k.m.bin(k.b, Bin::Mul, lx, lx);
        let dot = k.m.call(k.b, fma_f, vec![op_fma, ly, ly, lx2]);
        let rsqrt_dot = k.m.call(k.b, unary, vec![op_rsqrt, dot]);
        let l_norm_x = leg_mul(&mut k, lx, rsqrt_dot);

        // Soundness: `(1/d) - (1/e)` can be `(+inf) - (+inf) == NaN`, so its `normalize` stays nonfinite.
        let bad_x = k.m.bin(k.b, Bin::Sub, inv_d, inv_e);
        let bad_sq = k.m.bin(k.b, Bin::Mul, bad_x, bad_x);
        let bad_rsqrt = k.m.call(k.b, unary, vec![op_rsqrt, bad_sq]);
        let bad_norm = leg_mul(&mut k, bad_x, bad_rsqrt);

        // `rsqrt(eps + inv_d^2)` is finite (`non_nan_floor = eps > 0`), but `1 / rsqrt(...)`
        // stays nonfinite because `rsqrt(+inf) == 0.0`.
        let eps_dot = k.m.call(k.b, fma_f, vec![op_fma, inv_d, inv_d, eps]);
        let rsqrt_eps = k.m.call(k.b, unary, vec![op_rsqrt, eps_dot]);
        let div_rsqrt_eps = k.m.bin(k.b, Bin::SDiv, one, rsqrt_eps);

        // `select(c, Exp2(select(c, -10*FMax(0, x), x)), x)` is finite; flipped arm stays nonfinite.
        let pos_x = k.m.call(k.b, bin_f, vec![op_fmax, zero, d]);
        let cond = k.m.cmp(k.b, pred::OGT, one, pos_x);
        let neg_scaled = k.m.bin(k.b, Bin::Mul, neg10, pos_x);
        let arg_good = k.m.select(k.b, cond, neg_scaled, pos_x);
        let exp_good = k.m.call(k.b, unary, vec![op_exp2, arg_good]);
        let sel_exp_good = k.m.select(k.b, cond, exp_good, pos_x);
        let arg_bad = k.m.select(k.b, cond, pos_x, neg_scaled);
        let exp_bad = k.m.call(k.b, unary, vec![op_exp2, arg_bad]);
        let sel_exp_bad = k.m.select(k.b, cond, exp_bad, pos_x);

        let nf = k.m.nonfinite();
        assert!(!k.m.finite_data(inv_d, &nf), "1/d may be +-inf");
        assert!(!k.m.finite_data(lx, &nf), "lightPos - worldPos may be +-inf");
        assert!(k.m.finite_data(l_norm_x, &nf), "normalize(lightPos - worldPos) must be finite");
        assert!(!k.m.finite_data(bad_norm, &nf), "normalize((1/d) - (1/e)) may be NaN");
        assert!(k.m.finite_data(rsqrt_eps, &nf), "rsqrt(eps + (1/d)^2) must be finite");
        assert!(!k.m.finite_data(div_rsqrt_eps, &nf), "1 / rsqrt(eps + (1/d)^2) may divide by rsqrt(+inf) == 0");
        assert!(k.m.finite_data(sel_exp_good, &nf), "select(c, Exp2(select(c, <=0, x)), x) must be finite");
        assert!(!k.m.finite_data(sel_exp_bad, &nf), "select(c, Exp2(select(c, x, <=0)), x) may overflow");
    }

    // 2. `promote_indexed_select_chains` caps array length at <= 24 so huge chains
    //    (e.g. 63-element `764ca63d`) do not balloon VGPRs via private array indexing.
    {
        let Kit { mut m, b: pre, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let (k0, k1, k28) = (m.i32(0), m.i32(1), m.i32(28));
        let mut elems = Vec::new();
        for idx in 0..28u32 {
            let ki = m.i32(idx);
            elems.push(m.call(pre, reads, vec![ki, k0]));
        }
        let hdr = m.new_block();
        let exit = m.new_block();
        m.terminate(pre, Term::Br(hdr));

        let iv = m.phi(hdr, i32t);
        let acc = m.phi(hdr, i32t);
        let mut cur = k0;
        for idx in 0..28u32 {
            let ki = m.i32(idx);
            let eq = m.cmp(hdr, pred::EQ, iv, ki);
            cur = m.select(hdr, eq, elems[idx as usize], cur);
        }
        let next_acc = m.bin(hdr, Bin::Add, acc, cur);
        let next_iv = m.bin(hdr, Bin::Add, iv, k1);
        m.set_phi(iv, vec![(k0, pre), (next_iv, hdr)]);
        m.set_phi(acc, vec![(k0, pre), (next_acc, hdr)]);
        let cont = m.cmp(hdr, pred::IULT, next_iv, k28);
        m.terminate(hdr, Term::CondBr(cont, hdr, exit));

        m.call(exit, writes, vec![next_acc, k0]);
        m.terminate(exit, Term::Ret);

        m.optimise(ALL);
        assert!(
            !m.globals.iter().any(|g| g.space == 0 && g.name.starts_with("__movrel_")),
            "28-element select chain (> 24 cap) must not promote to private global"
        );
        m.write();
    }
}

#[test]
fn batch_k2_finite_clamp_exp_log_rsqrt_guard_mesh_emit_and_diamond_dedup() {
    // 1. Symbolic finite-data clamp `FMin(hi, FMax(lo, x))`, `Exp2(floor(Log2(x)))`,
    //    and `select(x > 0, rsqrt(x), 0)` without requiring `finite_data(x)`.
    {
        let mut k = kit();
        k.m.finite_reads = true;
        let f32t = k.m.float();
        let i32t = k.m.int(32);
        let unary_ty = k.m.func_ty(f32t, vec![i32t, f32t]);
        let unary = k.m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
        let bin_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f = k.m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);
        let read_f = |k: &mut Kit, idx: u32| {
            let a = k.m.i32(idx);
            let z = k.m.i32(0);
            let r = k.m.call(k.b, k.reads, vec![a, z]);
            k.m.cast(k.b, Cast::Bitcast, r, f32t)
        };
        let lo = read_f(&mut k, 0);
        let hi = read_f(&mut k, 1);
        let d = read_f(&mut k, 2);
        let one = k.m.f32(1.0f32.to_bits());
        let zero = k.m.f32(0);
        let inv_d = k.m.bin(k.b, Bin::SDiv, one, d); // nonfinite
        let op_fmax = k.m.i32(35);
        let op_fmin = k.m.i32(36);
        let op_exp2 = k.m.i32(21);
        let op_log2 = k.m.i32(23);
        let op_rsqrt = k.m.i32(25);
        let op_floor = k.m.i32(27);
        let op_ceil = k.m.i32(28);

        let fmax_lo = k.m.call(k.b, bin_f, vec![op_fmax, lo, inv_d]);
        let clamped_min_max = k.m.call(k.b, bin_f, vec![op_fmin, hi, fmax_lo]);
        let fmin_hi = k.m.call(k.b, bin_f, vec![op_fmin, hi, inv_d]);
        let clamped_max_min = k.m.call(k.b, bin_f, vec![op_fmax, lo, fmin_hi]);
        let unclamped = k.m.call(k.b, bin_f, vec![op_fmin, hi, inv_d]);

        let nonneg_d = k.m.call(k.b, bin_f, vec![op_fmax, zero, d]);
        let log_d = k.m.call(k.b, unary, vec![op_log2, nonneg_d]);
        let fl_log = k.m.call(k.b, unary, vec![op_floor, log_d]);
        let exp_floor_log = k.m.call(k.b, unary, vec![op_exp2, fl_log]);
        let ce_log = k.m.call(k.b, unary, vec![op_ceil, log_d]);
        let exp_ceil_log = k.m.call(k.b, unary, vec![op_exp2, ce_log]);

        let pos_inv = k.m.cmp(k.b, pred::OGT, inv_d, zero);
        let rsqrt_inv = k.m.call(k.b, unary, vec![op_rsqrt, inv_d]);
        let guarded_rsqrt = k.m.select(k.b, pos_inv, rsqrt_inv, zero);
        let log_inv = k.m.call(k.b, unary, vec![op_log2, inv_d]);
        let guarded_log = k.m.select(k.b, pos_inv, log_inv, zero);

        let nf = k.m.nonfinite();
        assert!(k.m.finite_data(clamped_min_max, &nf), "FMin(hi, FMax(lo, x)) must be finite");
        assert!(k.m.finite_data(clamped_max_min, &nf), "FMax(lo, FMin(hi, x)) must be finite");
        assert!(!k.m.finite_data(unclamped, &nf), "one-sided FMin(hi, 1/d) may be -inf");
        assert!(k.m.finite_data(exp_floor_log, &nf), "Exp2(floor(Log2(max(0, d)))) must be finite");
        assert!(!k.m.finite_data(exp_ceil_log, &nf), "Exp2(ceil(Log2(d))) may overflow at f32::MAX");
        assert!(k.m.finite_data(guarded_rsqrt, &nf), "select(x > 0, rsqrt(x), 0) must be finite even for +inf");
        assert!(!k.m.finite_data(guarded_log, &nf), "select(x > 0, log2(x), 0) may be +inf when x == +inf");
    }

    // 2. Mesh `emitIndices` pack -> correlated branch -> OOB -> sentinel -> unpack -> cull folds cleanly.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let t3i_ty = m.func_ty(i32t, vec![i32t, i32t, i32t, i32t]);
        let ter_i = m.function("dx.op.tertiary.i32", t3i_ty, Some(Attr::ReadNone), false);
        let (k0, k1, k3, k6, k10, k20) = (m.i32(0), m.i32(1), m.i32(3), m.i32(6), m.i32(10), m.i32(20));
        let (k52, k127, k511, k1023) = (m.i32(52), m.i32(127), m.i32(511), m.i32(1023));
        let (km1, km2, kneg) = (m.i32(127 << 10), m.i32(127 << 20), m.i32(0x8000_0000));
        let nv = m.call(b0, reads, vec![k0, k0]);
        let np = m.call(b0, reads, vec![k1, k0]);
        let tid = m.call(b0, reads, vec![k3, k0]);
        let raw = m.call(b0, reads, vec![k6, k0]);
        let active = m.cmp(b0, pred::IUGT, np, tid);

        let b_load = m.new_block();
        let b_skip = m.new_block();
        let b_mid = m.new_block();
        let b_emit = m.new_block();
        let b_done = m.new_block();
        m.terminate(b0, Term::CondBr(active, b_load, b_skip));
        m.terminate(b_skip, Term::Br(b_mid));

        let sh3 = m.bin(b_load, Bin::Shl, raw, k3);
        let sh6 = m.bin(b_load, Bin::Shl, raw, k6);
        let p0 = m.bin(b_load, Bin::And, raw, k127);
        let p1 = m.bin(b_load, Bin::And, sh3, km1);
        let p2 = m.bin(b_load, Bin::And, sh6, km2);
        let o01 = m.bin(b_load, Bin::Or, p0, p1);
        let packed = m.bin(b_load, Bin::Or, o01, p2);
        m.terminate(b_load, Term::Br(b_mid));

        let phi_p = m.phi(b_mid, i32t);
        m.set_phi(phi_p, vec![(k0, b_skip), (packed, b_load)]);
        let btrue = m.bool(true);
        let not_active = m.bin(b_mid, Bin::Xor, active, btrue);
        m.terminate(b_mid, Term::CondBr(not_active, b_done, b_emit));

        let u1 = m.call(b_emit, ter_i, vec![k52, k10, k10, phi_p]);
        let u2 = m.call(b_emit, ter_i, vec![k52, k10, k20, phi_p]);
        let u0 = m.bin(b_emit, Bin::And, phi_p, k1023);
        let c0 = m.cmp(b_emit, pred::IULE, nv, u0);
        let c1 = m.cmp(b_emit, pred::IULE, nv, u1);
        let c2 = m.cmp(b_emit, pred::IULE, nv, u2);
        let c12 = m.bin(b_emit, Bin::Or, c1, c2);
        let oob = m.bin(b_emit, Bin::Or, c0, c12);
        let sent = m.select(b_emit, oob, kneg, phi_p);
        let slt = m.cmp(b_emit, pred::SLT, sent, k0);
        let e0 = m.bin(b_emit, Bin::And, sent, k511);
        let shr1 = m.bin(b_emit, Bin::LShr, sent, k10);
        let e1 = m.bin(b_emit, Bin::And, shr1, k511);
        let shr2 = m.bin(b_emit, Bin::LShr, sent, k20);
        let e2 = m.bin(b_emit, Bin::And, shr2, k511);
        let o0 = m.select(b_emit, slt, k0, e0);
        let o1 = m.select(b_emit, slt, k0, e1);
        let o2 = m.select(b_emit, slt, k0, e2);
        m.call(b_emit, writes, vec![o0, o1]);
        m.call(b_emit, writes, vec![o2, k0]);
        m.terminate(b_emit, Term::Br(b_done));
        m.terminate(b_done, Term::Ret);

        m.optimise(ALL);

        let cond_brs = m.blocks.iter().filter(|blk| matches!(blk.term, Some(Term::CondBr(..)))).count();
        assert_eq!(cond_brs, 1, "correlated branch must thread away leaving 1 conditional branch");
        let shl_count = m.blocks.iter().flat_map(|blk| blk.body.iter()).filter(|&&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Shl, ..))).count();
        assert_eq!(shl_count, 0, "redundant 3x7-bit -> 3x10-bit packing shifts must be eliminated");
        let slt_count = m.blocks.iter().flat_map(|blk| blk.body.iter()).filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::SLT, ..))).count();
        assert_eq!(slt_count, 0, "sentinel <s 0 check must fold directly to oob");
        m.write();
    }

    // 3. `dedup_guarded_diamonds` collapses sibling identical diamonds and dominated copy (3 -> 1).
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let (k0, k1, km1, k48, k36, k1540, k1544) = (
            m.i32(0), m.i32(1), m.i32(u32::MAX), m.i32(48), m.i32(36), m.i32(1540), m.i32(1544),
        );
        let idx = m.call(b0, reads, vec![k0, k0]);
        let mode = m.call(b0, reads, vec![k1, k0]);
        let c_d = m.cmp(b0, pred::SGT, idx, km1);
        let c_p = m.cmp(b0, pred::EQ, mode, k0);

        let make_diamond = |m: &mut Module, head: usize| -> (usize, V) {
            let empty = m.new_block();
            let work = m.new_block();
            let join = m.new_block();
            m.terminate(head, Term::CondBr(c_d, work, empty));
            m.terminate(empty, Term::Br(join));
            let mul = m.bin(work, Bin::Mul, idx, k48);
            let add = m.bin(work, Bin::Add, mul, k36);
            m.terminate(work, Term::Br(join));
            let phi = m.phi(join, i32t);
            m.set_phi(phi, vec![(km1, empty), (add, work)]);
            (join, phi)
        };

        let s1 = m.new_block();
        let s2 = m.new_block();
        m.terminate(b0, Term::CondBr(c_p, s1, s2));
        let (j1, p1) = make_diamond(&mut m, s1);
        let (j2, p2) = make_diamond(&mut m, s2);
        let r1 = m.bin(j1, Bin::Add, p1, k1544);
        let r2 = m.bin(j2, Bin::Add, p2, k1540);
        let mid = m.new_block();
        m.terminate(j1, Term::Br(mid));
        m.terminate(j2, Term::Br(mid));
        let r_phi = m.phi(mid, i32t);
        m.set_phi(r_phi, vec![(r1, j1), (r2, j2)]);
        // 3rd dominated copy after `mid`:
        let (j3, p3) = make_diamond(&mut m, mid);
        m.call(j3, writes, vec![r_phi, p3]);
        m.terminate(j3, Term::Ret);

        m.optimise(ALL);

        let muls = m.blocks.iter().flat_map(|blk| blk.body.iter()).filter(|&&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Mul, ..))).count();
        assert_eq!(muls, 1, "all 3 identical guarded diamonds must collapse into 1");
        m.write();
    }
}

#[test]
fn bounded_int_to_fp_respects_source_width_and_float_dest() {
    let mut k = kit();
    let (i32t, i64t, f32t, f16t) = (k.m.int(32), k.m.int(64), k.m.float(), k.m.half());
    let (k0, k1, kabs, kinf) = (k.m.i32(0), k.m.i32(1), k.m.i32(0x7FFF_FFFF), k.m.i32(0x7F80_0000));
    let k2_80 = k.m.f32(2.0_f32.powi(80).to_bits());
    let k32 = k.m.int_const(i64t, 32);

    // Dynamic 64-bit unsigned values built from two 32-bit reads can reach ~2^64.
    // Multiplying by 2^80 can overflow f32 to +Inf, and subtracting two +Infs yields NaN,
    // so bounded_late must NOT fold the is_nan_f32 check for i64 -> f32.
    let lo1 = k.m.call(k.b, k.reads, vec![k0, k1]);
    let hi1 = k.m.call(k.b, k.reads, vec![k1, k0]);
    let lo2 = k.m.call(k.b, k.reads, vec![k1, k1]);
    let hi2 = k.m.call(k.b, k.reads, vec![k0, k0]);
    let lo1_64 = k.m.cast(k.b, Cast::ZExt, lo1, i64t);
    let hi1_64 = k.m.cast(k.b, Cast::ZExt, hi1, i64t);
    let hi1_sh = k.m.bin(k.b, Bin::Shl, hi1_64, k32);
    let u64_a = k.m.bin(k.b, Bin::Or, hi1_sh, lo1_64);
    let lo2_64 = k.m.cast(k.b, Cast::ZExt, lo2, i64t);
    let hi2_64 = k.m.cast(k.b, Cast::ZExt, hi2, i64t);
    let hi2_sh = k.m.bin(k.b, Bin::Shl, hi2_64, k32);
    let u64_b = k.m.bin(k.b, Bin::Or, hi2_sh, lo2_64);

    let f64_a = k.m.cast(k.b, Cast::UiToFp, u64_a, f32t);
    let f64_b = k.m.cast(k.b, Cast::UiToFp, u64_b, f32t);
    let big_a = k.m.bin(k.b, Bin::Mul, f64_a, k2_80);
    let big_b = k.m.bin(k.b, Bin::Mul, f64_b, k2_80);
    let diff = k.m.bin(k.b, Bin::Sub, big_a, big_b);
    let diff_bits = k.m.cast(k.b, Cast::Bitcast, diff, i32t);
    let diff_abs = k.m.bin(k.b, Bin::And, diff_bits, kabs);
    let diff_nan = k.m.cmp(k.b, pred::IUGT, diff_abs, kinf);

    // By contrast, i32 -> f32 * 2^80 stays <= 2^112 < 2^126 (always finite) and still folds.
    let f32_ok = k.m.cast(k.b, Cast::UiToFp, lo1, f32t);
    let ok_scaled = k.m.bin(k.b, Bin::Mul, f32_ok, k2_80);
    let ok_bits = k.m.cast(k.b, Cast::Bitcast, ok_scaled, i32t);
    let ok_abs = k.m.bin(k.b, Bin::And, ok_bits, kabs);
    let ok_nan = k.m.cmp(k.b, pred::IUGT, ok_abs, kinf);

    // And i32 -> f16 can overflow half's 65504 max finite, so bounded_late must be false.
    let h_ovf = k.m.cast(k.b, Cast::UiToFp, lo1, f16t);
    assert!(!k.m.bounded_late(h_ovf), "i32 -> f16 can overflow half and must not be bounded");
    assert!(!k.m.bounded_late(diff), "(i64 -> f32) * 2^80 diff may be NaN and must not be bounded");
    assert!(k.m.bounded_late(ok_scaled), "(i32 -> f32) * 2^80 stays finite and remains bounded");

    let diff_z = k.m.cast(k.b, Cast::ZExt, diff_nan, i32t);
    let ok_z = k.m.cast(k.b, Cast::ZExt, ok_nan, i32t);
    k.m.call(k.b, k.writes, vec![diff_z, ok_z]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);
    let cmps = k.m.blocks[k.b]
        .body
        .iter()
        .filter(|&&i| matches!(k.m.insts[i as usize].op, Op::Cmp(pred::IUGT, _, _)))
        .count();
    assert_eq!(cmps, 1, "i64->f32 overflow NaN check must stay while i32->f32 finite check folds");
    k.m.write();
}


#[test]
fn oct_decode_rsqrt_and_frisvad_onb_div_are_proven_finite() {
    let mut k = kit();
    k.m.finite_reads = true;
    let (i32t, f32t) = (k.m.int(32), k.m.float());
    let unary_ty = k.m.func_ty(f32t, vec![i32t, f32t]);
    let unary = k.m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let binary_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let binary = k.m.function("dx.op.binary.f32", binary_ty, Some(Attr::ReadNone), false);
    let tert_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
    let tert = k.m.function("dx.op.tertiary.f32", tert_ty, Some(Attr::ReadNone), false);

    let (k0, k1, k2) = (k.m.i32(0), k.m.i32(1), k.m.i32(2));
    let (op_abs, op_sat, op_rsqrt, op_fmax, op_fmad) =
        (k.m.i32(6), k.m.i32(7), k.m.i32(25), k.m.i32(35), k.m.i32(46));
    let (f0, fn0, f1, fm1) = (
        k.m.f32(0.0f32.to_bits()),
        k.m.f32((-0.0f32).to_bits()),
        k.m.f32(1.0f32.to_bits()),
        k.m.f32((-1.0f32).to_bits()),
    );

    let rx = k.m.call(k.b, k.reads, vec![k0, k1]);
    let ry = k.m.call(k.b, k.reads, vec![k1, k0]);
    let rw = k.m.call(k.b, k.reads, vec![k2, k0]);
    let x = k.m.cast(k.b, Cast::Bitcast, rx, f32t);
    let y = k.m.cast(k.b, Cast::Bitcast, ry, f32t);
    let w = k.m.cast(k.b, Cast::Bitcast, rw, f32t);

    // Octahedral decode: z = 1 - |x| - |y|, t = sat(max(-z, -z)), x' = x + (x>=0?-t:t), y' = y + (y>=0?-t:t)
    let ax = k.m.call(k.b, unary, vec![op_abs, x]);
    let ay = k.m.call(k.b, unary, vec![op_abs, y]);
    let z0 = k.m.bin(k.b, Bin::Sub, f1, ax);
    let z = k.m.bin(k.b, Bin::Sub, z0, ay);
    let nz = k.m.bin(k.b, Bin::Sub, fn0, z);
    let nz_m = k.m.call(k.b, binary, vec![op_fmax, nz, nz]);
    let t = k.m.call(k.b, unary, vec![op_sat, nz_m]);
    let nt = k.m.bin(k.b, Bin::Sub, fn0, t);
    let cx = k.m.cmp(k.b, pred::OLE, f0, x);
    let cy = k.m.cmp(k.b, pred::OLE, f0, y);
    let dx = k.m.select(k.b, cx, nt, t);
    let dy = k.m.select(k.b, cy, nt, t);
    let xp = k.m.bin(k.b, Bin::Add, dx, x);
    let yp = k.m.bin(k.b, Bin::Add, dy, y);
    let y2 = k.m.bin(k.b, Bin::Mul, yp, yp);
    let xy2 = k.m.call(k.b, tert, vec![op_fmad, xp, xp, y2]);
    let len2 = k.m.call(k.b, tert, vec![op_fmad, z, z, xy2]);
    let rlen = k.m.call(k.b, unary, vec![op_rsqrt, len2]);

    // Legacy product `rlen * z` should drop its zero guard because `rlen` is finite.
    let m_nz = k.m.bin(k.b, Bin::Mul, rlen, z);
    let cz = k.m.cmp(k.b, pred::OEQ, z, f0);
    let leg_nz = k.m.select(k.b, cz, f0, m_nz);
    if let V::Inst(id) = leg_nz {
        k.m.legacy.insert(id);
    }

    // Frisvad ONB safe denominator: `FMad(rlen, z, select(0 <= leg_nz, 1.0, -1.0))` -> strictly nonzero!
    let c_sgn = k.m.cmp(k.b, pred::OLE, f0, leg_nz);
    let sgn = k.m.select(k.b, c_sgn, f1, fm1);
    let onb_den = k.m.call(k.b, tert, vec![op_fmad, rlen, z, sgn]);
    let onb_rcp = k.m.bin(k.b, Bin::SDiv, f1, onb_den);
    let m_onb = k.m.bin(k.b, Bin::Mul, w, onb_rcp);
    let cw = k.m.cmp(k.b, pred::OEQ, w, f0);
    let leg_onb = k.m.select(k.b, cw, f0, m_onb);
    if let V::Inst(id) = leg_onb {
        k.m.legacy.insert(id);
    }

    // Unsafe opposite-sign denominator: `w + select(0 <= w, -1.0, 1.0)` CAN be zero at `w = +-1`!
    let cw_ge = k.m.cmp(k.b, pred::OLE, f0, w);
    let bad_sgn = k.m.select(k.b, cw_ge, fm1, f1);
    let bad_den = k.m.bin(k.b, Bin::Add, w, bad_sgn);
    let bad_rcp = k.m.bin(k.b, Bin::SDiv, f1, bad_den);
    let m_bad = k.m.bin(k.b, Bin::Mul, x, bad_rcp);
    let cx0 = k.m.cmp(k.b, pred::OEQ, x, f0);
    let leg_bad = k.m.select(k.b, cx0, f0, m_bad);
    if let V::Inst(id) = leg_bad {
        k.m.legacy.insert(id);
    }

    let b1 = k.m.cast(k.b, Cast::Bitcast, leg_onb, i32t);
    let b2 = k.m.cast(k.b, Cast::Bitcast, leg_bad, i32t);
    k.m.call(k.b, k.writes, vec![b1, b2]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);

    let legacy_selects_left = k.m.blocks[k.b]
        .body
        .iter()
        .filter(|&&id| k.m.legacy.contains(&id) && matches!(k.m.insts[id as usize].op, Op::Select(..)))
        .count();
    assert_eq!(
        legacy_selects_left, 1,
        "OctDecode rsqrt and Frisvad ONB legacy_muls must drop, while opposite-sign unsafe denom stays guarded"
    );
    k.m.write();
}


#[test]
fn bool_select_and_nested_select_lowering_preserves_semantics() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let (k0, k1, k2, k3) = (k.m.i32(0), k.m.i32(1), k.m.i32(2), k.m.i32(3));
    let (bt, bf) = (k.m.bool(true), k.m.bool(false));

    let a = k.m.call(k.b, k.reads, vec![k0, k1]);
    let b = k.m.call(k.b, k.reads, vec![k1, k0]);
    let c = k.m.call(k.b, k.reads, vec![k2, k0]);
    let d = k.m.call(k.b, k.reads, vec![k3, k0]);
    let c1 = k.m.cmp(k.b, pred::NE, a, k0);
    let c2 = k.m.cmp(k.b, pred::NE, b, k0);
    let c3 = k.m.cmp(k.b, pred::NE, c, k0);

    // 1. `select c1, false, !c2` -> `!(c1 | c2)` (no i1 select left)
    let nc2 = k.m.bin(k.b, Bin::Xor, c2, bt);
    let s_false_not = k.m.select(k.b, c1, bf, nc2);
    // 2. `select c1, c2, (c2 & c3)` -> `c2 & (c1 | c3)` (no i1 select left)
    let c23 = k.m.bin(k.b, Bin::And, c2, c3);
    let s_absorb = k.m.select(k.b, c1, c2, c23);
    // 3. `select !c1, a, b` -> `select c1, b, a`
    let nc1 = k.m.bin(k.b, Bin::Xor, c1, bt);
    let s_neg = k.m.select(k.b, nc1, a, b);
    // 4. Single-use nested i32 select: `select(c1, select(c2, c, d), d)` -> `select(c1 & c2, c, d)`
    let inner = k.m.select(k.b, c2, c, d);
    let outer = k.m.select(k.b, c1, inner, d);

    let z1 = k.m.cast(k.b, Cast::ZExt, s_false_not, i32t);
    let z2 = k.m.cast(k.b, Cast::ZExt, s_absorb, i32t);
    let sum1 = k.m.bin(k.b, Bin::Add, z1, z2);
    let sum2 = k.m.bin(k.b, Bin::Add, s_neg, outer);

    // 5. Negated branch `CondBr(!c3, t_blk, f_blk)` -> `CondBr(c3, f_blk, t_blk)`
    let nc3 = k.m.bin(k.b, Bin::Xor, c3, bt);
    let t_blk = k.m.new_block();
    let f_blk = k.m.new_block();
    k.m.terminate(k.b, Term::CondBr(nc3, t_blk, f_blk));
    k.m.call(t_blk, k.writes, vec![sum1, sum2]);
    k.m.terminate(t_blk, Term::Ret);
    k.m.call(f_blk, k.writes, vec![sum2, sum1]);
    k.m.terminate(f_blk, Term::Ret);

    k.m.optimise(ALL);

    let i1_selects = k.m.blocks[k.b]
        .body
        .iter()
        .filter(|&&id| {
            k.m.int_bits(k.m.insts[id as usize].ty) == Some(1)
                && matches!(k.m.insts[id as usize].op, Op::Select(..))
        })
        .count();
    assert_eq!(i1_selects, 0, "constant-arm and absorption i1 selects must lower to SALU boolean ops");

    let i32_selects = k.m.blocks[k.b]
        .body
        .iter()
        .filter(|&&id| {
            k.m.int_bits(k.m.insts[id as usize].ty) == Some(32)
                && matches!(k.m.insts[id as usize].op, Op::Select(..))
        })
        .count();
    assert_eq!(i32_selects, 2, "single-use nested i32 select must collapse from 2 selects to 1");

    assert!(
        matches!(
            k.m.blocks[k.b].term,
            Some(Term::CondBr(c, tb, fb)) if c == c3 && tb == f_blk && fb == t_blk
        ),
        "CondBr(!c3, t, f) must invert to CondBr(c3, f, t), got {:?}",
        k.m.blocks[k.b].term
    );
    k.m.write();
}


#[test]
fn srv_texture_load_and_fdiv_hoist_past_lds_atomics_but_not_texture_stores() {
    use super::super::Rmw;
    let mut m = Module::default();
    let (i1t, i8t, i32t, f32t, void) = (m.int(1), m.int(8), m.int(32), m.float(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);

    let lds_arr = m.array(64, i32t);
    let lds = m.global("lds", lds_arr, 3);

    let heap_ty = m.func_ty(hty, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
    let ann_ty = m.func_ty(hty, vec![i32t, hty, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let tex_load_ty = m.func_ty(res_ty, vec![i32t, hty, i32t, i32t, i32t, i32t, i32t, i32t, i32t]);
    let tex_load_fn = m.function("dx.op.textureLoad.f32", tex_load_ty, Some(Attr::ReadOnly), false);
    let tex_store_ty = m.func_ty(void, vec![i32t, hty, i32t, i32t, i32t, f32t, f32t, f32t, f32t, i8t]);
    let tex_store_fn = m.function("dx.op.textureStore.f32", tex_store_ty, Some(Attr::NoUnwind), false);
    let fmad_ty = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
    let fmad_fn = m.function("dx.op.tertiary.f32", fmad_ty, Some(Attr::ReadNone), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);

    let (k0, k1, k2, k8, k46, k66, k67, k216, k218) = (
        m.i32(0), m.i32(1), m.i32(2), m.i32(8), m.i32(46), m.i32(66), m.i32(67), m.i32(216), m.i32(218),
    );
    let (bfalse, m1, iu) = (m.bool(false), m.i8(1), m.undef(i32t));
    let (f1, f2) = (m.f32(1.0f32.to_bits()), m.f32(2.0f32.to_bits()));
    let k1033 = m.i32(1033);
    let kuav_tex = m.i32(0x1002);
    let srv_props = m.aggregate(props_ty, &[k2, k1033]);
    let uav_props = m.aggregate(props_ty, &[kuav_tex, k1033]);

    // Loop 1: LDS atomicrmw only -> SRV textureLoad + dependent FMad + conditional fdiv hoist to preheader.
    let pre1 = m.new_block();
    let hdr1 = m.new_block();
    let body1 = m.new_block();
    let latch1 = m.new_block();
    let pre2 = m.new_block();
    let hdr2 = m.new_block();
    let exit = m.new_block();

    let h_srv = m.call(pre1, heap_fn, vec![k218, k0, bfalse, bfalse]);
    let a_srv = m.call(pre1, ann_fn, vec![k216, h_srv, srv_props]);
    let h_uav = m.call(pre1, heap_fn, vec![k218, k1, bfalse, bfalse]);
    let a_uav = m.call(pre1, ann_fn, vec![k216, h_uav, uav_props]);
    m.terminate(pre1, Term::Br(hdr1));

    let i1 = m.phi(hdr1, i32t);
    let cond1 = m.cmp(hdr1, pred::IULT, i1, k8);
    m.terminate(hdr1, Term::CondBr(cond1, body1, latch1));

    let tl1 = m.call(body1, tex_load_fn, vec![k66, a_srv, k0, k2, k0, iu, iu, iu, iu]);
    let ex1 = m.extract(body1, tl1, 0);
    let mad1 = m.call(body1, fmad_fn, vec![k46, ex1, f2, f1]);
    let div1 = m.bin(body1, Bin::SDiv, f1, mad1); // conditional fdiv stays in conditional block
    let idiv1 = m.bin(body1, Bin::SDiv, k8, k2); // integer sdiv stays in conditional block
    let bits1 = m.cast(body1, Cast::Bitcast, div1, i32t);
    let sum1 = m.bin(body1, Bin::Add, bits1, idiv1);
    let ptr1 = m.element(body1, lds, i1);
    m.atomic(body1, Rmw::Add, ptr1, sum1);
    m.terminate(body1, Term::Br(latch1));

    let i1_next = m.bin(latch1, Bin::Add, i1, k1);
    let done1 = m.cmp(latch1, pred::IUGE, i1_next, k8);
    m.set_phi(i1, vec![(k0, pre1), (i1_next, latch1)]);
    m.terminate(latch1, Term::CondBr(done1, pre2, hdr1));

    // Loop 2: has textureStore -> SRV textureLoad must NOT hoist out.
    m.terminate(pre2, Term::Br(hdr2));
    let i2 = m.phi(hdr2, i32t);
    let tl2 = m.call(hdr2, tex_load_fn, vec![k66, a_srv, k0, k2, k0, iu, iu, iu, iu]);
    let ex2 = m.extract(hdr2, tl2, 0);
    m.call(hdr2, tex_store_fn, vec![k67, a_uav, i2, k0, iu, ex2, ex2, ex2, ex2, m1]);
    let i2_next = m.bin(hdr2, Bin::Add, i2, k1);
    let done2 = m.cmp(hdr2, pred::IUGE, i2_next, k8);
    m.set_phi(i2, vec![(k0, pre2), (i2_next, hdr2)]);
    m.terminate(hdr2, Term::CondBr(done2, exit, hdr2));

    m.terminate(exit, Term::Ret);

    m.optimise(DEFAULT);

    let V::Inst(tl1_id) = tl1 else { unreachable!() };
    let V::Inst(mad1_id) = mad1 else { unreachable!() };
    let V::Inst(div1_id) = div1 else { unreachable!() };
    let V::Inst(tl2_id) = tl2 else { unreachable!() };
    assert!(m.blocks[pre1].body.contains(&tl1_id), "const-coord SRV textureLoad must hoist past LDS atomicrmw");
    assert!(m.blocks[pre1].body.contains(&mad1_id), "dependent FMad must hoist into preheader");
    assert!(!m.blocks[pre1].body.contains(&div1_id), "conditional fdiv must NOT speculatively hoist");
    assert!(!m.blocks[pre2].body.contains(&tl2_id), "SRV textureLoad must NOT hoist past textureStore");
    m.write();
}


#[test]
fn bounded_fptoui_clamp_and_saturate_fmax_and_nonzero_fmax_divisor_fold() {
    let mut k = kit();
    k.m.finite_reads = true;
    let (i32t, f32t) = (k.m.int(32), k.m.float());
    let unary_ty = k.m.func_ty(f32t, vec![i32t, f32t]);
    let unary = k.m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let bin_ty = k.m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin = k.m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);

    let (k7, k23, k35, k36) = (k.m.i32(7), k.m.i32(23), k.m.i32(35), k.m.i32(36));
    let f0 = k.m.f32(0.0f32.to_bits());
    let f1 = k.m.f32(1.0f32.to_bits());
    let feps = k.m.f32(1e-5f32.to_bits());
    let f31 = k.m.f32(31.0f32.to_bits());
    let fhi = k.m.f32(4_294_967_040.0f32.to_bits());
    let umax = k.m.i32(u32::MAX);

    let k0 = k.m.i32(0);
    let raw = k.m.call(k.b, k.reads, vec![k0]);
    let rf = k.m.cast(k.b, Cast::Bitcast, raw, f32t);
    // 1) `1.0 / FMax(1e-5, log2(rf))` is finite even though `log2(rf)` is nonfinite.
    let lg = k.m.call(k.b, unary, vec![k23, rf]);
    let denom = k.m.call(k.b, bin, vec![k35, feps, lg]);
    let inv = k.m.bin(k.b, Bin::SDiv, f1, denom);
    let nf = k.m.nonfinite();
    assert!(k.m.finite_data(inv, &nf), "1.0 / FMax(1e-5, x) must be proven finite");

    // 2) `Saturate(FMax(rf, rf)) * 31.0` clamped for `v_cvt_u32_f32` folds away all clamps.
    let dup = k.m.call(k.b, bin, vec![k35, rf, rf]);
    let sat = k.m.call(k.b, unary, vec![k7, dup]);
    let scaled = k.m.bin(k.b, Bin::Mul, f31, sat);
    let lo = k.m.call(k.b, bin, vec![k35, scaled, f0]);
    let hi = k.m.call(k.b, bin, vec![k36, lo, fhi]);
    let over = k.m.cmp(k.b, pred::OGT, scaled, fhi);
    let cvt = k.m.cast(k.b, Cast::FpToUi, hi, i32t);
    let out = k.m.select(k.b, over, umax, cvt);

    k.m.call(k.b, k.writes, vec![out, k0]);
    k.m.terminate(k.b, Term::Ret);
    k.m.optimise(DEFAULT);

    let body = &k.m.blocks[k.b].body;
    assert!(
        !body.iter().any(|&i| matches!(k.m.insts[i as usize].op, Op::Select(..))),
        "bounded 31.0 * Saturate(x) fptoui overflow select must fold away"
    );
    assert!(
        !body.iter().any(|&i| matches!(k.m.insts[i as usize].op, Op::Call(f, _) if k.m.funcs[f as usize].name == "dx.op.binary.f32")),
        "redundant FMax(x, x), FMax(x, 0.0), and FMin(x, 2^32-256) must fold away"
    );
    k.m.write();
}

#[test]
fn batch_l2_two_arm_select_and_reconvergent_uniform_loop_wave_reads() {
    // 1. Two-arm shared-value nested select: `select(c, select(a, x, y), select(b, y, x))`
    //    collapses into `select(select(c, a, !b), x, y)` so only one data select remains.
    {
        let mut k = kit();
        let (k0, k1, k2, k3, k4) = (k.m.i32(0), k.m.i32(1), k.m.i32(2), k.m.i32(3), k.m.i32(4));
        let x = k.m.call(k.b, k.reads, vec![k0]);
        let y = k.m.call(k.b, k.reads, vec![k1]);
        let rc = k.m.call(k.b, k.reads, vec![k2]);
        let ra = k.m.call(k.b, k.reads, vec![k3]);
        let rb = k.m.call(k.b, k.reads, vec![k4]);
        let c = k.m.cmp(k.b, pred::NE, rc, k0);
        let a = k.m.cmp(k.b, pred::NE, ra, k0);
        let b = k.m.cmp(k.b, pred::NE, rb, k0);
        let st = k.m.select(k.b, a, x, y);
        let sf = k.m.select(k.b, b, y, x);
        let out = k.m.select(k.b, c, st, sf);
        k.m.call(k.b, k.writes, vec![out, k0]);
        k.m.terminate(k.b, Term::Ret);
        k.m.optimise(DEFAULT);
        let i32_selects = k.m.blocks[k.b]
            .body
            .iter()
            .filter(|&&id| {
                matches!(k.m.insts[id as usize].op, Op::Select(..))
                    && k.m.int_bits(k.m.insts[id as usize].ty) == Some(32)
            })
            .count();
        assert_eq!(i32_selects, 1, "two-arm shared-value select must collapse to a single i32 select");
        k.m.write();
    }

    // 2. Pixel `TL_PS_PBR` pattern: WaveActiveBit-seeded loop with divergent interior
    //    branch that reconverges cleanly at the uniform exit block folds both
    //    `waveReadLaneFirst(phi)` and `select(isHelperLane(), phi, rlf(phi))` to `phi`.
    {
        let mut k = kit();
        let i32t = k.m.int(32);
        let i1t = k.m.int(1);
        let i8t = k.m.int(8);
        let wab_ty = k.m.func_ty(i32t, vec![i32t, i32t, i8t]);
        let wab_fn = k.m.function("dx.op.waveActiveBit.i32", wab_ty, Some(Attr::NoUnwind), false);
        let rlf_ty = k.m.func_ty(i32t, vec![i32t, i32t]);
        let rlf_fn = k.m.function("dx.op.waveReadLaneFirst.i32", rlf_ty, Some(Attr::ReadNone), false);
        let hl_ty = k.m.func_ty(i1t, vec![i32t]);
        let hl_fn = k.m.function("dx.op.isHelperLane.i1", hl_ty, Some(Attr::ReadNone), false);
        let (k0, k1, k118, k120, k221) = (k.m.i32(0), k.m.i32(1), k.m.i32(118), k.m.i32(120), k.m.i32(221));
        let op_or = k.m.int_const(i8t, 1);

        let raw = k.m.call(k.b, k.reads, vec![k0]);
        let seed = k.m.call(k.b, wab_fn, vec![k120, raw, op_or]);
        let hdr = k.m.new_block();
        let arm_t = k.m.new_block();
        let arm_f = k.m.new_block();
        let merge = k.m.new_block();
        let exit = k.m.new_block();
        k.m.terminate(k.b, Term::Br(hdr));

        let mask_phi = k.m.phi(hdr, i32t);
        let acc_phi = k.m.phi(hdr, i32t);
        let rlf = k.m.call(hdr, rlf_fn, vec![k118, mask_phi]);
        let hl = k.m.call(hdr, hl_fn, vec![k221]);
        let umask = k.m.select(hdr, hl, mask_phi, rlf);
        let div_and = k.m.bin(hdr, Bin::And, raw, umask);
        let div_c = k.m.cmp(hdr, pred::NE, div_and, k0);
        k.m.terminate(hdr, Term::CondBr(div_c, arm_t, arm_f));

        let t_val = k.m.bin(arm_t, Bin::Add, acc_phi, umask);
        k.m.terminate(arm_t, Term::Br(merge));
        k.m.terminate(arm_f, Term::Br(merge));

        let acc_next = k.m.phi(merge, i32t);
        k.m.set_phi(acc_next, vec![(t_val, arm_t), (acc_phi, arm_f)]);
        let next_mask = k.m.bin(merge, Bin::LShr, umask, k1);
        let done = k.m.cmp(merge, pred::EQ, next_mask, k0);
        k.m.terminate(merge, Term::CondBr(done, exit, hdr));

        k.m.set_phi(mask_phi, vec![(seed, k.b), (next_mask, merge)]);
        k.m.set_phi(acc_phi, vec![(k0, k.b), (acc_next, merge)]);

        k.m.call(exit, k.writes, vec![acc_next, k0]);
        k.m.terminate(exit, Term::Ret);
        k.m.optimise(DEFAULT);

        let rlf_left = k.m.blocks.iter().flat_map(|b| b.body.iter()).filter(|&&id| {
            matches!(&k.m.insts[id as usize].op, Op::Call(f, _) if k.m.funcs[*f as usize].name == "dx.op.waveReadLaneFirst.i32")
        }).count();
        let hl_left = k.m.blocks.iter().flat_map(|b| b.body.iter()).filter(|&&id| {
            matches!(&k.m.insts[id as usize].op, Op::Call(f, _) if k.m.funcs[*f as usize].name == "dx.op.isHelperLane.i1")
        }).count();
        assert_eq!(rlf_left, 0, "reconvergent uniform loop must eliminate waveReadLaneFirst");
        assert_eq!(hl_left, 0, "reconvergent uniform loop must eliminate isHelperLane wrapper");
        k.m.write();
    }
}

#[test]
fn wave4_hoist_mesh_vertex_stores_and_uitofp_rcp_legacy_muls() {
    // 1. `hoist_mesh_vertex_stores`: vertex diamond -> PHIs -> EmitIndices ->
    //    negated-guard StoreVertexOutput block hoists into `v_end`, eliminating
    //    the second vertex branch and dead PHIs (and skips when a barrier intervenes).
    let run_mesh = |with_barrier: bool| -> (usize, usize, usize) {
        let Kit { mut m, b: entry, reads, .. } = kit();
        let void = m.void();
        let i32t = m.int(32);
        let i8t = m.int(8);
        let i1t = m.int(1);
        let f32t = m.float();
        let flat_ty = m.func_ty(i32t, vec![i32t]);
        let flat_fn = m.function("dx.op.flattenedThreadIdInGroup.i32", flat_ty, Some(Attr::ReadNone), false);
        let sc_ty = m.func_ty(void, vec![i32t, i32t, i32t]);
        let sc_fn = m.function("dx.op.setMeshOutputCounts", sc_ty, Some(Attr::NoUnwind), false);
        let em_ty = m.func_ty(void, vec![i32t, i32t, i32t, i32t, i32t]);
        let em_fn = m.function("dx.op.emitIndices", em_ty, Some(Attr::NoUnwind), false);
        let sv_ty = m.func_ty(void, vec![i32t, i32t, i32t, i8t, f32t, i32t]);
        let sv_fn = m.function("dx.op.storeVertexOutput.f32", sv_ty, Some(Attr::NoUnwind), false);
        let bar_ty = m.func_ty(void, vec![i32t, i32t]);
        let bar_fn = m.function("dx.op.barrier", bar_ty, Some(Attr::NoUnwind), false);

        let (k0, k1, k2, k80, k96, k168, k169, k171) = (
            m.i32(0), m.i32(1), m.i32(2), m.i32(80), m.i32(96), m.i32(168), m.i32(169), m.i32(171),
        );
        let col0 = m.i8(0);
        let col1 = m.i8(1);
        let btrue = m.bool(true);
        let tid = m.call(entry, flat_fn, vec![k96]);
        let nv = m.call(entry, reads, vec![k0, k1]);
        let np = m.call(entry, reads, vec![k1, k2]);
        m.call(entry, sc_fn, vec![k168, nv, np]);
        let active_v = m.cmp(entry, pred::IUGT, nv, tid);

        let v_work = m.new_block();
        let v_skip = m.new_block();
        let join = m.new_block();
        let emit_b = m.new_block();
        let emit_skip = m.new_block();
        let e_branch = m.new_block();
        let e_store = m.new_block();
        let e_done = m.new_block();

        m.terminate(entry, Term::CondBr(active_v, v_work, v_skip));
        let raw0 = m.call(v_work, reads, vec![tid, k0]);
        let raw1 = m.call(v_work, reads, vec![tid, k1]);
        m.terminate(v_work, Term::Br(join));
        m.terminate(v_skip, Term::Br(join));

        let p0 = m.phi(join, i32t);
        let p1 = m.phi(join, i32t);
        m.set_phi(p0, vec![(raw0, v_work), (k0, v_skip)]);
        m.set_phi(p1, vec![(raw1, v_work), (k0, v_skip)]);
        let active_p = m.cmp(join, pred::IUGT, np, tid);
        m.terminate(join, Term::CondBr(active_p, emit_b, emit_skip));

        m.call(emit_b, em_fn, vec![k169, tid, k0, k1, k2]);
        if with_barrier {
            m.call(emit_b, bar_fn, vec![k80, k1]);
        }
        m.terminate(emit_b, Term::Br(e_branch));
        m.terminate(emit_skip, Term::Br(e_branch));

        let not_v = m.bin(e_branch, Bin::Xor, active_v, btrue);
        let _ = i1t;
        m.terminate(e_branch, Term::CondBr(not_v, e_done, e_store));

        let f0 = m.cast(e_store, Cast::Bitcast, p0, f32t);
        let f1 = m.cast(e_store, Cast::Bitcast, p1, f32t);
        m.call(e_store, sv_fn, vec![k171, k0, k0, col0, f0, tid]);
        m.call(e_store, sv_fn, vec![k171, k0, k0, col1, f1, tid]);
        m.terminate(e_store, Term::Br(e_done));
        m.terminate(e_done, Term::Ret);

        m.optimise(ALL);
        let phis: usize = m.blocks.iter().map(|b| b.phis.len()).sum();
        let cond_brs = m.blocks.iter().filter(|b| matches!(b.term, Some(Term::CondBr(..)))).count();
        let stores = m.blocks.iter().flat_map(|b| b.body.iter()).filter(|&&id| {
            matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.storeVertexOutput.f32")
        }).count();
        m.write();
        (phis, cond_brs, stores)
    };

    let (phis_ok, brs_ok, stores_ok) = run_mesh(false);
    assert_eq!(stores_ok, 2, "both StoreVertexOutput calls must survive");
    assert_eq!(phis_ok, 0, "all vertex PHIs must vanish once StoreVertexOutput hoists into v_work");
    assert_eq!(brs_ok, 2, "only the 1 vertex branch + 1 EmitIndices branch should remain");

    let (phis_bar, brs_bar, stores_bar) = run_mesh(true);
    assert_eq!(stores_bar, 2, "barrier case must preserve both StoreVertexOutput calls");
    assert_eq!(phis_bar, 2, "barrier between join and e_branch must prevent hoisting");
    assert_eq!(brs_bar, 3, "barrier case must preserve the second vertex branch");

    // 2. `hoist_normalised_legacy_muls` Family C: `c * (1.0 / uitofp(n))` where `c`
    //    contains finite factor `uitofp(n)` hoists ONE `select(d > 0, 1/d, 0)` and
    //    eliminates per-product legacy select guards.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        m.finite_reads = true;
        let f32t = m.float();
        let i32t = m.int(32);
        let (k0, k1, k2, k255) = (m.i32(0), m.i32(1), m.i32(2), m.i32(255));
        let zero = m.f32(0.0f32.to_bits());
        let one = m.f32(1.0f32.to_bits());

        let raw_n = m.call(b, reads, vec![k0, k1]);
        let n_u = m.bin(b, Bin::And, raw_n, k255);
        let d = m.cast(b, Cast::UiToFp, n_u, f32t);
        let inv = m.bin(b, Bin::SDiv, one, d);

        let r_a = m.call(b, reads, vec![k1, k2]);
        let r_b = m.call(b, reads, vec![k2, k0]);
        let fa = m.cast(b, Cast::UiToFp, r_a, f32t);
        let fb = m.cast(b, Cast::UiToFp, r_b, f32t);
        let ca = m.bin(b, Bin::Mul, fa, d);
        let cb = m.bin(b, Bin::Mul, fb, d);

        let pa = m.bin(b, Bin::Mul, ca, inv);
        let za = m.cmp(b, pred::OEQ, ca, zero);
        let sa = m.select(b, za, zero, pa);
        if let V::Inst(i) = sa { m.legacy.insert(i); }

        let pb = m.bin(b, Bin::Mul, cb, inv);
        let zb = m.cmp(b, pred::OEQ, cb, zero);
        let sb = m.select(b, zb, zero, pb);
        if let V::Inst(i) = sb { m.legacy.insert(i); }

        let ba = m.cast(b, Cast::Bitcast, sa, i32t);
        let bb = m.cast(b, Cast::Bitcast, sb, i32t);
        m.call(b, writes, vec![ba, bb]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let selects = m.blocks[b].body.iter().filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..))).count();
        assert_eq!(selects, 1, "2 uitofp-factor legacy muls must hoist into 1 shared r_safe select, got {selects}");
        m.write();
    }
}

#[test]
fn wave5b_diamond_fusion_flag_phi_rmw16_and_exp_neg_mul() {
    // 1. Consecutive same-condition diamond fusion with non-empty pure join body:
    //    `b0 -> {b_t1, b_f1} -> m (pure body used after j2) -> {b_t2, b_f2} -> j2`
    //    fuses into a single diamond and lets `merge()` CSE duplicate arm ops.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let k0 = m.i32(0);
        let k1 = m.i32(1);
        let k2 = m.i32(2);
        let k48 = m.i32(48);
        let x = m.call(b0, reads, vec![k0, k1]);
        let cond = m.cmp(b0, pred::EQ, x, k0);
        let bt1 = m.new_block();
        let bf1 = m.new_block();
        let mid = m.new_block();
        let bt2 = m.new_block();
        let bf2 = m.new_block();
        let j2 = m.new_block();
        m.terminate(b0, Term::CondBr(cond, bt1, bf1));

        m.terminate(bt1, Term::Br(mid));
        let f1_addr = m.bin(bf1, Bin::Add, x, k48);
        let f1_val = m.call(bf1, reads, vec![f1_addr, k2]);
        m.terminate(bf1, Term::Br(mid));

        let p1 = m.phi(mid, i32t);
        m.set_phi(p1, vec![(k0, bt1), (f1_val, bf1)]);
        let mid_pure = m.bin(mid, Bin::Add, p1, k1);
        m.terminate(mid, Term::CondBr(cond, bt2, bf2));

        m.terminate(bt2, Term::Br(j2));
        let f2_addr = m.bin(bf2, Bin::Add, x, k48);
        let f2_val = m.call(bf2, reads, vec![f2_addr, k2]);
        m.terminate(bf2, Term::Br(j2));

        let p2 = m.phi(j2, i32t);
        m.set_phi(p2, vec![(k1, bt2), (f2_val, bf2)]);
        m.call(j2, writes, vec![mid_pure, p2]);
        m.terminate(j2, Term::Ret);

        let before = run(&m, &[5, 7, 11]);
        let before_z = run(&m, &[0, 7, 11]);
        m.optimise(ALL);
        assert_eq!(run(&m, &[5, 7, 11]), before);
        assert_eq!(run(&m, &[0, 7, 11]), before_z);
        let cond_brs = m
            .blocks
            .iter()
            .filter(|b| matches!(b.term, Some(Term::CondBr(..))))
            .count();
        assert_eq!(cond_brs, 1, "consecutive same-condition diamonds must fuse into 1 CondBr");
        m.write();
    }

    // 2. Empty PHI trampoline inlining + constant-flag-PHI `select` folding.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let k0 = m.i32(0);
        let k1 = m.i32(1);
        let kneg1 = m.i32(u32::MAX);
        let a = m.call(b0, reads, vec![k0, k0]);
        let b_v = m.call(b0, reads, vec![k0, k1]);
        let fallback = m.call(b0, reads, vec![k1, k0]);
        let c1 = m.cmp(b0, pred::EQ, a, k0);
        let c2 = m.cmp(b0, pred::EQ, b_v, k0);
        let b_outer = m.new_block();
        let b_inner = m.new_block();
        let b_t1 = m.new_block();
        let b_t2 = m.new_block();
        let b_tramp = m.new_block();
        let b_merge = m.new_block();
        m.terminate(b0, Term::CondBr(c1, b_outer, b_inner));
        m.terminate(b_outer, Term::Br(b_merge));
        m.terminate(b_inner, Term::CondBr(c2, b_t1, b_t2));
        let computed = m.bin(b_t1, Bin::Add, a, b_v);
        m.terminate(b_t1, Term::Br(b_tramp));
        m.terminate(b_t2, Term::Br(b_tramp));
        let tp_val = m.phi(b_tramp, i32t);
        m.set_phi(tp_val, vec![(computed, b_t1), (a, b_t2)]);
        let tp_flag = m.phi(b_tramp, i32t);
        m.set_phi(tp_flag, vec![(kneg1, b_t1), (k0, b_t2)]);
        m.terminate(b_tramp, Term::Br(b_merge));

        let mp_val = m.phi(b_merge, i32t);
        m.set_phi(mp_val, vec![(tp_val, b_tramp), (a, b_outer)]);
        let mp_flag = m.phi(b_merge, i32t);
        m.set_phi(mp_flag, vec![(tp_flag, b_tramp), (k0, b_outer)]);
        let is_set = m.cmp(b_merge, pred::EQ, mp_flag, kneg1);
        let sel = m.select(b_merge, is_set, mp_val, fallback);
        m.call(b_merge, writes, vec![sel, k0]);
        m.terminate(b_merge, Term::Ret);

        let r0 = run(&m, &[0, 0, 9]);
        let r1 = run(&m, &[3, 0, 9]);
        let r2 = run(&m, &[3, 4, 9]);
        m.optimise(ALL);
        assert_eq!(run(&m, &[0, 0, 9]), r0);
        assert_eq!(run(&m, &[3, 0, 9]), r1);
        assert_eq!(run(&m, &[3, 4, 9]), r2);
        let selects: usize = m
            .blocks
            .iter()
            .flat_map(|blk| blk.body.iter())
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
            .count();
        assert_eq!(selects, 0, "flag-PHI select must fold into merge PHI");
        m.write();
    }

    // 3. Dead high-16 RMW elimination: `Trunc((x & 0xFFFF0000) | zext(y_i16), i16) -> y_i16`
    //    and `LShr(zext(y_i16), 16) -> 0` and `Trunc(Select(c, rmw16, zext(z_i16)), i16)`.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        let i16t = m.int(16);
        let i32t = m.int(32);
        let k0 = m.i32(0);
        let k1 = m.i32(1);
        let k16 = m.i32(16);
        let khi = m.i32(0xFFFF_0000);
        let x = m.call(b, reads, vec![k0, k0]);
        let y32 = m.call(b, reads, vec![k0, k1]);
        let z32 = m.call(b, reads, vec![k1, k0]);
        let cond = m.cmp(b, pred::EQ, x, k0);
        let y16 = m.cast(b, Cast::Trunc, y32, i16t);
        let z16 = m.cast(b, Cast::Trunc, z32, i16t);
        let yz = m.cast(b, Cast::ZExt, y16, i32t);
        let zz = m.cast(b, Cast::ZExt, z16, i32t);
        let hi_only = m.bin(b, Bin::And, x, khi);
        let packed = m.bin(b, Bin::Or, hi_only, yz);
        let sel = m.select(b, cond, packed, zz);
        let lo16 = m.cast(b, Cast::Trunc, sel, i16t);
        let lo32 = m.cast(b, Cast::ZExt, lo16, i32t);
        let zero_hi = m.bin(b, Bin::LShr, yz, k16);
        m.call(b, writes, vec![lo32, zero_hi]);
        m.terminate(b, Term::Ret);

        let before = run(&m, &[0, 0x1234_5678, 0x9ABC_DEF0]);
        let before2 = run(&m, &[7, 0x1234_5678, 0x9ABC_DEF0]);
        m.optimise(ALL);
        assert_eq!(run(&m, &[0, 0x1234_5678, 0x9ABC_DEF0]), before);
        assert_eq!(run(&m, &[7, 0x1234_5678, 0x9ABC_DEF0]), before2);
        let has_rmw = m.blocks[b]
            .body
            .iter()
            .any(|&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Or | Bin::LShr, ..)));
        assert!(!has_rmw, "dead high-16 RMW and lshr(zext i16, 16) must eliminate completely");
        m.write();
    }

    // 4. `exp_arg_bounded_above` on legacy-wrapped & signed `Mul` (`Exp2(legacy_mul(pos, -dist))`)
    //    proves `Exp2` finite while rejecting unsafe plain `(-inf) * 0.0`.
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.finite_reads = true;
        let i8t = m.int(8);
        let i8p = m.ptr(i8t);
        let i32t = m.int(32);
        let f32t = m.float();
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let b2_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let binary_f32 = m.function("dx.op.binary.f32", b2_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k4, k6, k21, k35, k139) = (m.i32(0), m.i32(4), m.i32(6), m.i32(21), m.i32(35), m.i32(139));
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let a = m.extract(b, ld, 0);
        let d = m.extract(b, ld, 1);
        let one_f = m.f32(1.0f32.to_bits());
        // `inv_abs = 1.0 / FAbs(d)` is non-NaN in `[0, +inf]` (not finite!).
        let abs_d = m.call(b, unary_f32, vec![k6, d]);
        let inv_abs = m.bin(b, Bin::SDiv, one_f, abs_d);
        let neg_inv = m.bin(b, Bin::Sub, zf, inv_abs); // in `[-inf, 0]` (non-finite!)
        let pos = m.call(b, binary_f32, vec![k35, a, zf]); // FMax(a, 0.0) in `[0, +inf]` (finite!)
        // Legacy-wrapped product of `pos >= 0` and `neg_inv <= 0` -> `<= 0` -> `Exp2` is finite!
        let prod = m.bin(b, Bin::Mul, pos, neg_inv);
        let z1 = m.cmp(b, pred::OEQ, pos, zf);
        let z2 = m.cmp(b, pred::OEQ, neg_inv, zf);
        let oz = m.bin(b, Bin::Or, z1, z2);
        let lmul = m.select(b, oz, zf, prod);
        if let V::Inst(si) = lmul { m.legacy.insert(si); }
        let exp_v = m.call(b, unary_f32, vec![k21, lmul]);
        // Downstream legacy mul with `exp_v` and finite `a` MUST drop!
        let dp = m.bin(b, Bin::Mul, exp_v, a);
        let dz1 = m.cmp(b, pred::OEQ, exp_v, zf);
        let dz2 = m.cmp(b, pred::OEQ, a, zf);
        let doz = m.bin(b, Bin::Or, dz1, dz2);
        let dsel = m.select(b, doz, zf, dp);
        if let V::Inst(si) = dsel { m.legacy.insert(si); }
        // Unsafe plain product `pos * neg_inv` (`0.0 * -inf = NaN`) -> `Exp2` MUST NOT be proven finite!
        let unsafe_prod = m.bin(b, Bin::Mul, pos, neg_inv);
        let unsafe_exp = m.call(b, unary_f32, vec![k21, unsafe_prod]);
        let up = m.bin(b, Bin::Mul, unsafe_exp, a);
        let uz1 = m.cmp(b, pred::OEQ, unsafe_exp, zf);
        let uz2 = m.cmp(b, pred::OEQ, a, zf);
        let uoz = m.bin(b, Bin::Or, uz1, uz2);
        let usel = m.select(b, uoz, zf, up);
        if let V::Inst(si) = usel { m.legacy.insert(si); }

        let out_i = m.cast(b, Cast::Bitcast, dsel, i32t);
        let uout_i = m.cast(b, Cast::Bitcast, usel, i32t);
        m.call(b, writes, vec![out_i, uout_i]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let live_legacy: Vec<u32> = m.blocks[b]
            .body
            .iter()
            .copied()
            .filter(|id| m.legacy.contains(id))
            .collect();
        // `lmul` stays (pos * neg_inv can be 0 * -inf), `dsel` DROPS (`exp_v` is finite!),
        // and `usel` MUST STAY (`unsafe_exp` can be NaN!).
        let V::Inst(dsel_id) = dsel else { unreachable!() };
        let V::Inst(usel_id) = usel else { unreachable!() };
        assert!(
            !live_legacy.contains(&dsel_id),
            "downstream legacy mul after Exp2(legacy_mul(pos, -inv)) must drop (live_legacy={live_legacy:?})"
        );
        assert!(
            live_legacy.contains(&usel_id),
            "downstream legacy mul after Exp2(plain_mul(0, -inf)) must stay guarded (live_legacy={live_legacy:?})"
        );
        m.write();
    }
}

#[test]
fn step_a_dead_shl_const_phi_thread_guarded_sqrt_fdiv_and_u8_snorm() {
    // 1. Dead `Shl` shift-out: `Shl(And(x, 0x10000), 16) -> 0` and `Shl(Shl(x, 16), 16) -> 0`.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        let (k0, k16, kmask) = (m.i32(0), m.i32(16), m.i32(0x0001_0000));
        let x = m.call(b, reads, vec![k0, k0]);
        let masked = m.bin(b, Bin::And, x, kmask);
        let s1 = m.bin(b, Bin::Shl, masked, k16);
        let s2a = m.bin(b, Bin::Shl, x, k16);
        let s2 = m.bin(b, Bin::Shl, s2a, k16);
        m.call(b, writes, vec![s1, s2]);
        m.terminate(b, Term::Ret);
        let before = run(&m, &[0xFFFF_FFFF, 0]);
        m.optimise(ALL);
        assert_eq!(run(&m, &[0xFFFF_FFFF, 0]), before);
        assert!(
            !m.blocks[b].body.iter().any(|&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Shl, ..))),
            "dead Shl shift-outs must fold to 0"
        );
        m.write();
    }

    // 2. Constant-PHI branch jump-threading: `P -> M -> {T, F}` where `M` branches on `icmp(phi, K)`
    //    threads `P` straight to `T` or `F` without increasing pred fan-in over 3.
    {
        let Kit { mut m, b: b0, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let (k0, k1, k2) = (m.i32(0), m.i32(1), m.i32(2));
        let x = m.call(b0, reads, vec![k0, k0]);
        let c = m.cmp(b0, pred::EQ, x, k0);
        let p1 = m.new_block();
        let p2 = m.new_block();
        let mid = m.new_block();
        let bt = m.new_block();
        let bf = m.new_block();
        let exit = m.new_block();
        m.terminate(b0, Term::CondBr(c, p1, p2));
        let v1 = m.bin(p1, Bin::Add, x, k1);
        m.terminate(p1, Term::Br(mid));
        let v2 = m.bin(p2, Bin::Add, x, k2);
        m.terminate(p2, Term::Br(mid));
        let flag = m.phi(mid, i32t);
        m.set_phi(flag, vec![(k1, p1), (k0, p2)]);
        let val = m.phi(mid, i32t);
        m.set_phi(val, vec![(v1, p1), (v2, p2)]);
        let is_one = m.cmp(mid, pred::EQ, flag, k1);
        m.terminate(mid, Term::CondBr(is_one, bt, bf));
        let rt = m.bin(bt, Bin::Add, val, k2);
        m.terminate(bt, Term::Br(exit));
        let rf = m.bin(bf, Bin::Sub, val, k1);
        m.terminate(bf, Term::Br(exit));
        let out = m.phi(exit, i32t);
        m.set_phi(out, vec![(rt, bt), (rf, bf)]);
        m.call(exit, writes, vec![out, k0]);
        m.terminate(exit, Term::Ret);
        let before0 = run(&m, &[0, 0]);
        let before5 = run(&m, &[5, 0]);
        m.optimise(ALL);
        assert_eq!(run(&m, &[0, 0]), before0);
        assert_eq!(run(&m, &[5, 0]), before5);
        let cond_brs = m.blocks.iter().filter(|blk| matches!(blk.term, Some(Term::CondBr(..)))).count();
        assert_eq!(cond_brs, 1, "constant-PHI dispatch block must be jump-threaded away");
        m.write();
    }

    // 3. Guarded `Sqrt(x)` (`select(0 < x, Sqrt(x), 0)`) and `u8` snorm nonzero
    //    (`fma(2/255, uitofp(u & 255), -1)^2 >= 1e-5`) prove finiteness & drop downstream legacy guards.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        m.finite_reads = true;
        let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let fmad_ty = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
        let fmad_fn = m.function("dx.op.tertiary.f32", fmad_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k4, k24, k25, k46, k139, k255) = (
            m.i32(0), m.i32(4), m.i32(24), m.i32(25), m.i32(46), m.i32(139), m.i32(255),
        );
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);
        let neg1 = m.f32((-1.0f32).to_bits());
        let scale = m.f32(0x3C00_8081); // 2.0 / 255.0

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let x = m.extract(b, ld, 0);
        // Guarded Sqrt: `select(x > 0, Sqrt(x), 0.0)` is finite (never NaN).
        let pos = m.cmp(b, pred::OGT, x, zf);
        let sq = m.call(b, unary_f32, vec![k24, x]);
        let gsq = m.select(b, pos, sq, zf);
        let dp1 = m.bin(b, Bin::Mul, gsq, x);
        let dz1 = m.cmp(b, pred::OEQ, gsq, zf);
        let dz2 = m.cmp(b, pred::OEQ, x, zf);
        let doz1 = m.bin(b, Bin::Or, dz1, dz2);
        let dsel1 = m.select(b, doz1, zf, dp1);
        if let V::Inst(si) = dsel1 { m.legacy.insert(si); }

        // u8 snorm nonzero: `nx = fma(2/255, uitofp(u & 255), -1.0)`, `len_sq = fma(nx, nx, x*x)`, `Rsqrt(len_sq)`.
        let raw_u = m.call(b, reads, vec![k0, k0]);
        let u8v = m.bin(b, Bin::And, raw_u, k255);
        let u8f = m.cast(b, Cast::UiToFp, u8v, f32t);
        let nx = m.call(b, fmad_fn, vec![k46, scale, u8f, neg1]);
        let xx = m.bin(b, Bin::Mul, x, x);
        let len_sq = m.call(b, fmad_fn, vec![k46, nx, nx, xx]);
        let rsq = m.call(b, unary_f32, vec![k25, len_sq]);
        let dp2 = m.bin(b, Bin::Mul, rsq, nx);
        let dz3 = m.cmp(b, pred::OEQ, rsq, zf);
        let dz4 = m.cmp(b, pred::OEQ, nx, zf);
        let doz2 = m.bin(b, Bin::Or, dz3, dz4);
        let dsel2 = m.select(b, doz2, zf, dp2);
        if let V::Inst(si) = dsel2 { m.legacy.insert(si); }

        let o1 = m.cast(b, Cast::Bitcast, dsel1, i32t);
        let o2 = m.cast(b, Cast::Bitcast, dsel2, i32t);
        m.call(b, writes, vec![o1, o2]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let live_legacy: Vec<u32> = m.blocks[b]
            .body
            .iter()
            .copied()
            .filter(|id| m.legacy.contains(id))
            .collect();
        let V::Inst(d1) = dsel1 else { unreachable!() };
        let V::Inst(d2) = dsel2 else { unreachable!() };
        assert!(
            !live_legacy.contains(&d1),
            "guarded Sqrt(x) legacy mul must drop (live_legacy={live_legacy:?})"
        );
        assert!(
            !live_legacy.contains(&d2),
            "Rsqrt(fma(u8_snorm, u8_snorm, x*x)) legacy mul must drop (live_legacy={live_legacy:?})"
        );
        m.write();
    }

    // 4. `select_branch_non_nan`: `select(q > 0, Sqrt(q), 0.0)` where `q = x / d` (may be `±inf` or NaN)
    //    is non-NaN (still may be `+inf`), so `Exp2(0.0 - select(...))` IS finite and drops its legacy mul!
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.finite_reads = true;
        let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k4, k21, k24, k139) = (m.i32(0), m.i32(4), m.i32(21), m.i32(24), m.i32(139));
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let a = m.extract(b, ld, 0);
        let d = m.extract(b, ld, 1);
        let q = m.bin(b, Bin::SDiv, a, d); // may be ±inf or NaN
        let q_pos = m.cmp(b, pred::OGT, q, zf);
        let sq = m.call(b, unary_f32, vec![k24, q]);
        let gsq = m.select(b, q_pos, sq, zf); // non-NaN in [0, +inf]
        let neg_gsq = m.bin(b, Bin::Sub, zf, gsq); // non-NaN in [-inf, 0]
        let exp_v = m.call(b, unary_f32, vec![k21, neg_gsq]); // finite in [0, 1]!
        let prod = m.bin(b, Bin::Mul, exp_v, a);
        let z1 = m.cmp(b, pred::OEQ, exp_v, zf);
        let z2 = m.cmp(b, pred::OEQ, a, zf);
        let oz = m.bin(b, Bin::Or, z1, z2);
        let lmul = m.select(b, oz, zf, prod);
        if let V::Inst(si) = lmul { m.legacy.insert(si); }
        let out_i = m.cast(b, Cast::Bitcast, lmul, i32t);
        m.call(b, writes, vec![out_i, k0]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let V::Inst(lm_id) = lmul else { unreachable!() };
        assert!(
            !m.blocks[b].body.contains(&lm_id),
            "Exp2(-select(q > 0, Sqrt(q), 0.0)) must be finite via select_branch_non_nan"
        );
        m.write();
    }
}

#[test]
fn v49_rank1_rank2_rank4_passes() {
    // 1. Rank #1: `1.0 / nonfinite_non_nan` is non-NaN, unordered `UGE` on non-NaN
    //    guards `Sqrt`, and dom-branch `fcmp ogt a, b` with upper/lower bounds
    //    proves both `a` and `b` finite on the true branch (and NOT on the false branch).
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.finite_reads = true;
        let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let b2_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f32 = m.function("dx.op.binary.f32", b2_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k4, k6, k21, k24, k35, k36, k139) = (
            m.i32(0), m.i32(4), m.i32(6), m.i32(21), m.i32(24), m.i32(35), m.i32(36), m.i32(139),
        );
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);
        let one = m.f32(1.0f32.to_bits());
        let ten = m.f32(10.0f32.to_bits());

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let d = m.extract(b, ld, 0);
        let y = m.extract(b, ld, 1);
        // `r1 = 1.0 / d` is non-NaN nonfinite (`±inf` allowed); `r2 = 1.0 / r1`
        // must ALSO be non-NaN (`nz_fin(1.0) && ok(r1)`).
        let r1 = m.bin(b, Bin::SDiv, one, d);
        let r2 = m.bin(b, Bin::SDiv, one, r1);
        // Unordered `UGE(r2, 0.0)` on non-NaN `r2` guards `Sqrt(r2)` as non-NaN.
        let r2_uge = m.cmp(b, pred::UGE, r2, zf);
        let sq = m.call(b, unary_f32, vec![k24, r2]);
        let gsq = m.select(b, r2_uge, sq, zf);
        let neg_gsq = m.bin(b, Bin::Sub, zf, gsq);
        let exp_v = m.call(b, unary_f32, vec![k21, neg_gsq]); // finite!
        let p_exp = m.bin(b, Bin::Mul, exp_v, y);
        let ez1 = m.cmp(b, pred::OEQ, exp_v, zf);
        let ez2 = m.cmp(b, pred::OEQ, y, zf);
        let eoz = m.bin(b, Bin::Or, ez1, ez2);
        let lmul_exp = m.select(b, eoz, zf, p_exp);
        if let V::Inst(si) = lmul_exp { m.legacy.insert(si); }

        // Dom-branch finiteness: `hi_v = FMin(10.0, r1)` (bounded above, may be `-inf`),
        // `lo_v = FMax(0.0, r2)` (bounded below, may be `+inf`).
        let hi_v = m.call(b, bin_f32, vec![k36, ten, r1]);
        let lo_v = m.call(b, bin_f32, vec![k35, zf, r2]);
        let br_cond = m.cmp(b, pred::OGT, hi_v, lo_v);
        let bt = m.new_block();
        let bf = m.new_block();
        let bm = m.new_block();
        m.terminate(b, Term::CondBr(br_cond, bt, bf));

        // On `bt` (`hi_v > lo_v`), both `hi_v` and `lo_v` are strictly finite!
        let diff_t = m.bin(bt, Bin::Sub, hi_v, lo_v);
        let pt = m.bin(bt, Bin::Mul, diff_t, y);
        let tz1 = m.cmp(bt, pred::OEQ, diff_t, zf);
        let tz2 = m.cmp(bt, pred::OEQ, y, zf);
        let toz = m.bin(bt, Bin::Or, tz1, tz2);
        let lmul_t = m.select(bt, toz, zf, pt);
        if let V::Inst(si) = lmul_t { m.legacy.insert(si); }
        m.terminate(bt, Term::Br(bm));

        // On `bf` (`!(hi_v > lo_v)`), `hi_v` may still be `-inf`, so `hi_v * y` MUST stay guarded.
        let abs_hi = m.call(bf, unary_f32, vec![k6, hi_v]);
        let pf = m.bin(bf, Bin::Mul, abs_hi, y);
        let fz1 = m.cmp(bf, pred::OEQ, abs_hi, zf);
        let fz2 = m.cmp(bf, pred::OEQ, y, zf);
        let foz = m.bin(bf, Bin::Or, fz1, fz2);
        let lmul_f = m.select(bf, foz, zf, pf);
        if let V::Inst(si) = lmul_f { m.legacy.insert(si); }
        m.terminate(bf, Term::Br(bm));

        let joined = m.phi(bm, f32t);
        m.set_phi(joined, vec![(lmul_t, bt), (lmul_f, bf)]);
        let o1 = m.cast(bm, Cast::Bitcast, lmul_exp, i32t);
        let o2 = m.cast(bm, Cast::Bitcast, joined, i32t);
        m.call(bm, writes, vec![o1, o2]);
        m.terminate(bm, Term::Ret);

        m.optimise(ALL);
        let V::Inst(id_exp) = lmul_exp else { unreachable!() };
        let V::Inst(id_t) = lmul_t else { unreachable!() };
        let V::Inst(id_f) = lmul_f else { unreachable!() };
        assert!(
            !m.blocks[b].body.contains(&id_exp),
            "1.0/nonfinite + UGE Sqrt -> Exp2 legacy mul must drop"
        );
        assert!(
            !m.blocks[bt].body.contains(&id_t),
            "dom-branch sandwiched fsub(hi_v, lo_v) legacy mul on true branch must drop"
        );
        assert!(
            m.blocks[bf].body.contains(&id_f),
            "unbounded false branch legacy mul must remain guarded"
        );
        m.write();
    }

    // 2. Rank #2: wrapping-exact integer `mul(mul(inv1, x), inv2)` reassociation in loops.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let (k0, k1, k16) = (m.i32(0), m.i32(1), m.i32(16));
        let inv1 = m.call(b, reads, vec![k0, k0]);
        let inv2 = m.call(b, reads, vec![k1, k0]);
        let hdr = m.new_block();
        let exit = m.new_block();
        m.terminate(b, Term::Br(hdr));

        let idx = m.phi(hdr, i32t);
        let acc = m.phi(hdr, i32t);
        let m1 = m.bin(hdr, Bin::Mul, inv1, idx);
        let m2 = m.bin(hdr, Bin::Mul, m1, inv2);
        let next_acc = m.bin(hdr, Bin::Add, acc, m2);
        let next_idx = m.bin(hdr, Bin::Add, idx, k1);
        let done = m.cmp(hdr, pred::EQ, next_idx, k16);
        m.terminate(hdr, Term::CondBr(done, exit, hdr));
        m.set_phi(idx, vec![(k0, b), (next_idx, hdr)]);
        m.set_phi(acc, vec![(k0, b), (next_acc, hdr)]);
        m.call(exit, writes, vec![next_acc, k0]);
        m.terminate(exit, Term::Ret);

        m.optimise(ALL);
        let loop_muls = m.blocks[hdr]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Mul, _, _)))
            .count();
        let pre_muls = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Mul, _, _)))
            .count();
        assert_eq!(pre_muls, 1, "invariant mul(inv1, inv2) must hoist to preheader");
        assert_eq!(loop_muls, 1, "only one mul(idx, inv1*inv2) should remain in loop");
        m.write();
    }

    // 3. Rank #4A: anticipable post-dom diamond `rawBufferLoad` hoist (positive & negative).
    for has_uav_store in [false, true] {
        let Kit { mut m, b, reads, writes, .. } = kit();
        let (i1t, i8t, i32t, f32t, void_ty) = (m.int(1), m.int(8), m.int(32), m.float(), m.void());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let heap_ty = m.func_ty(h_ty, vec![i32t, i32t, i1t, i1t]);
        let ann_ty = m.func_ty(h_ty, vec![i32t, h_ty, props_ty]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let store_ty = m.func_ty(void_ty, vec![i32t, h_ty, i32t, i32t, f32t, f32t, f32t, f32t, i8t, i32t]);
        let heap_fn = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
        let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let store_fn = m.function("dx.op.rawBufferStore.f32", store_ty, None, false);

        let (k0, k4, k11, k139, k140, k216, k218) = (
            m.i32(0), m.i32(4), m.i32(11), m.i32(139), m.i32(140), m.i32(216), m.i32(218),
        );
        let (no, mask1, mask3, undef_i32, zf) = (
            m.bool(false), m.int_const(i8t, 1), m.int_const(i8t, 3), m.undef(i32t), m.f32(0),
        );
        let srv_props = m.aggregate(props_ty, &[k11, k0]);

        let raw_h = m.call(b, heap_fn, vec![k218, k0, no, no]);
        let srv_h = m.call(b, ann_fn, vec![k216, raw_h, srv_props]);
        let flag = m.call(b, reads, vec![k0, k0]);
        let cond = m.cmp(b, pred::EQ, flag, k0);
        let ba = m.new_block();
        let bb = m.new_block();
        let bm = m.new_block();
        m.terminate(b, Term::CondBr(cond, ba, bb));

        // Arm A: subset load `mask=1`
        let sub_ld = m.call(ba, raw_fn, vec![k139, srv_h, k0, undef_i32, mask1, k4]);
        let sub_x = m.extract(ba, sub_ld, 0);
        let sub_i = m.cast(ba, Cast::Bitcast, sub_x, i32t);
        m.terminate(ba, Term::Br(bm));

        // Arm B: independent read (plus optional UAV store blocking hoist)
        let alt_i = m.call(bb, reads, vec![k4, k0]);
        if has_uav_store {
            m.call(bb, store_fn, vec![k140, srv_h, k0, undef_i32, zf, zf, zf, zf, mask1, k4]);
        }
        m.terminate(bb, Term::Br(bm));

        // Merge M: post-dominating wider load `mask=3`
        let chosen = m.phi(bm, i32t);
        m.set_phi(chosen, vec![(sub_i, ba), (alt_i, bb)]);
        let wide_ld = m.call(bm, raw_fn, vec![k139, srv_h, k0, undef_i32, mask3, k4]);
        let w0 = m.extract(bm, wide_ld, 0);
        let w1 = m.extract(bm, wide_ld, 1);
        let w0i = m.cast(bm, Cast::Bitcast, w0, i32t);
        let w1i = m.cast(bm, Cast::Bitcast, w1, i32t);
        let sum = m.bin(bm, Bin::Add, chosen, w0i);
        m.call(bm, writes, vec![sum, w1i]);
        m.terminate(bm, Term::Ret);

        m.optimise(ALL);
        let count_rbl = |blk_id: usize| {
            m.blocks[blk_id]
                .body
                .iter()
                .filter(|&&id| {
                    matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.rawBufferLoad.f32")
                })
                .count()
        };
        if !has_uav_store {
            assert_eq!(count_rbl(b), 1, "post-dom rawBufferLoad must hoist to entry P");
            assert_eq!(count_rbl(ba), 0, "redundant subset rawBufferLoad in arm A must vanish");
            assert_eq!(count_rbl(bm), 0, "hoisted load must be removed from merge M");
        } else {
            assert_eq!(count_rbl(b), 0, "UAV store in arm B must block hoisting to P");
            assert_eq!(count_rbl(bm), 1, "merge M load must stay in M after UAV store");
        }
        m.write();
    }

    // 4. Rank #4B: branch-known `select` substitution in dominated blocks and PHI edges.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        let i32t = m.int(32);
        let (k0, k1, k7, k99) = (m.i32(0), m.i32(1), m.i32(7), m.i32(99));
        let x = m.call(b, reads, vec![k0, k0]);
        let c = m.cmp(b, pred::EQ, x, k0);
        let sel = m.select(b, c, k7, k99);
        let bt = m.new_block();
        let bf = m.new_block();
        let bm = m.new_block();
        m.terminate(b, Term::CondBr(c, bt, bf));

        // Inside `bt`, `c == true` -> `sel == 7`, so `sel + 1` folds to `8`!
        let vt = m.bin(bt, Bin::Add, sel, k1);
        m.call(bt, writes, vec![vt, k0]);
        m.terminate(bt, Term::Br(bm));
        // Inside `bf`, `c == false` -> `sel == 99`, so `sel + 1` folds to `100`!
        let vf = m.bin(bf, Bin::Add, sel, k1);
        m.call(bf, writes, vec![vf, k1]);
        m.terminate(bf, Term::Br(bm));

        let res = m.phi(bm, i32t);
        m.set_phi(res, vec![(vt, bt), (vf, bf)]);
        let sel_phi = m.phi(bm, i32t);
        m.set_phi(sel_phi, vec![(sel, bt), (sel, bf)]);
        m.call(bm, writes, vec![res, sel_phi]);
        m.terminate(bm, Term::Ret);

        m.optimise(ALL);
        let V::Inst(sel_id) = sel else { unreachable!() };
        let any_add = m.blocks.iter().any(|blk| {
            blk.body
                .iter()
                .any(|&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::Add, ..)))
        });
        assert!(!any_add, "sel + 1 must constant-fold to 8 / 100 in dominated blocks");
        assert!(
            !m.blocks[bt].body.iter().any(|&id| {
                let mut used = false;
                for_each_operand(&m.insts[id as usize].op, |v| used |= v == V::Inst(sel_id));
                used
            }) && !m.blocks[bf].body.iter().any(|&id| {
                let mut used = false;
                for_each_operand(&m.insts[id as usize].op, |v| used |= v == V::Inst(sel_id));
                used
            }),
            "dominated blocks bt/bf must not reference branch-known select"
        );
        m.write();
    }

    // 5. Branch-guarded `Sqrt` + self-reducing `FMin` / self-increasing `FMax` loop
    //    accumulators + `FMax` unwrap on `fcmp ogt hi, FMax(0, lo)` (`7a071f90` pattern).
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.finite_reads = true;
        let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let b2_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f32 = m.function("dx.op.binary.f32", b2_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k1, k4, k8, k24, k35, k36, k139) = (
            m.i32(0), m.i32(1), m.i32(4), m.i32(8), m.i32(24), m.i32(35), m.i32(36), m.i32(139),
        );
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);
        let one = m.f32(1.0f32.to_bits());

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let disc = m.extract(b, ld, 0);
        let denom = m.extract(b, ld, 1);
        let coeff = m.extract(b, ld, 2);
        let nonneg_br = m.cmp(b, pred::OLE, zf, disc);
        let b_sq = m.new_block();
        let b_skip = m.new_block();
        let b_loop = m.new_block();
        let b_after = m.new_block();
        let b_hit = m.new_block();
        let b_done = m.new_block();
        m.terminate(b, Term::CondBr(nonneg_br, b_sq, b_skip));

        // Branch-guarded `Sqrt(disc)` is strictly finite in `b_sq`!
        let sq = m.call(b_sq, unary_f32, vec![k24, disc]);
        let hi_init = m.bin(b_sq, Bin::Add, coeff, sq);
        let lo_init = m.bin(b_sq, Bin::Sub, coeff, sq);
        m.terminate(b_sq, Term::Br(b_loop));

        m.terminate(b_skip, Term::Br(b_done));

        // Monotonic loop: `hi = FMin(hi, 1/denom)`, `lo = FMax(lo, 1/denom)`
        let idx = m.phi(b_loop, i32t);
        let hi_phi = m.phi(b_loop, f32t);
        let lo_phi = m.phi(b_loop, f32t);
        let inv = m.bin(b_loop, Bin::SDiv, one, denom); // non-NaN nonfinite (`±inf`)
        let hi_next = m.call(b_loop, bin_f32, vec![k36, hi_phi, inv]);
        let lo_next = m.call(b_loop, bin_f32, vec![k35, lo_phi, inv]);
        let idx_next = m.bin(b_loop, Bin::Add, idx, k1);
        let loop_done = m.cmp(b_loop, pred::EQ, idx_next, k8);
        m.terminate(b_loop, Term::CondBr(loop_done, b_after, b_loop));
        m.set_phi(idx, vec![(k0, b_sq), (idx_next, b_loop)]);
        m.set_phi(hi_phi, vec![(hi_init, b_sq), (hi_next, b_loop)]);
        m.set_phi(lo_phi, vec![(lo_init, b_sq), (lo_next, b_loop)]);

        // Post-loop check: `hi_next > FMax(0.0, lo_next)` proves `hi_next` AND `lo_next` finite!
        let lo_clamped = m.call(b_after, bin_f32, vec![k35, zf, lo_next]);
        let hit_cond = m.cmp(b_after, pred::OGT, hi_next, lo_clamped);
        m.terminate(b_after, Term::CondBr(hit_cond, b_hit, b_done));

        let p_hi = m.bin(b_hit, Bin::Mul, hi_next, coeff);
        let hz1 = m.cmp(b_hit, pred::OEQ, hi_next, zf);
        let hz2 = m.cmp(b_hit, pred::OEQ, coeff, zf);
        let hoz = m.bin(b_hit, Bin::Or, hz1, hz2);
        let lmul_hi = m.select(b_hit, hoz, zf, p_hi);
        if let V::Inst(si) = lmul_hi { m.legacy.insert(si); }

        let p_lo = m.bin(b_hit, Bin::Mul, lo_next, coeff);
        let lz1 = m.cmp(b_hit, pred::OEQ, lo_next, zf);
        let loz = m.bin(b_hit, Bin::Or, lz1, hz2);
        let lmul_lo = m.select(b_hit, loz, zf, p_lo);
        if let V::Inst(si) = lmul_lo { m.legacy.insert(si); }

        let o1 = m.cast(b_hit, Cast::Bitcast, lmul_hi, i32t);
        let o2 = m.cast(b_hit, Cast::Bitcast, lmul_lo, i32t);
        m.call(b_hit, writes, vec![o1, o2]);
        m.terminate(b_hit, Term::Br(b_done));

        m.terminate(b_done, Term::Ret);

        m.optimise(ALL);
        let V::Inst(id_hi) = lmul_hi else { unreachable!() };
        let V::Inst(id_lo) = lmul_lo else { unreachable!() };
        assert!(
            !m.blocks[b_hit].body.contains(&id_hi),
            "FMin loop accumulator hi_next must be proven finite on hi > FMax(0, lo) branch"
        );
        assert!(
            !m.blocks[b_hit].body.contains(&id_lo),
            "FMax loop accumulator lo_next (unwrapped from FMax(0, lo)) must be proven finite on hi > FMax(0, lo) branch"
        );
        m.write();
    }
}

#[test]
fn v50_non_inf_affine_sandwich_and_wave_uitofp_rcp() {
    // 1. Half-normalized vector (`fpext half * Rsqrt(sum_of_squares)`) is never `±inf`,
    //    so `select(0 < disc, -b - Sqrt(disc), -MAX)` where `disc = FMad(b, b, c)` is
    //    proven strictly finite; AND affine-sandwich `select((0 < FMad(t, a, b)) & (FMad(t, a, b) < hi), t, -MAX)`
    //    proves `t` strictly finite even when `t` came from an unguarded `1 / denom`.
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.finite_reads = true;
        let (i8t, i16t, i32t, f16t, f32t) = (m.int(8), m.int(16), m.int(32), m.half(), m.float());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let u1_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f32 = m.function("dx.op.unary.f32", u1_ty, Some(Attr::ReadNone), false);
        let b2_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f32 = m.function("dx.op.binary.f32", b2_ty, Some(Attr::ReadNone), false);
        let t3_ty = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
        let tri_f32 = m.function("dx.op.tertiary.f32", t3_ty, Some(Attr::ReadNone), false);
        let h = m.undef(h_ty);
        let (k0, k4, k24, k25, k35, k46, k139) = (
            m.i32(0), m.i32(4), m.i32(24), m.i32(25), m.i32(35), m.i32(46), m.i32(139),
        );
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);
        let one = m.f32(1.0f32.to_bits());
        let neg_max = m.f32((-f32::MAX).to_bits());

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let e0 = m.extract(b, ld, 0);
        let e1 = m.extract(b, ld, 1);
        let w0 = m.cast(b, Cast::Bitcast, e0, i32t);
        let w1 = m.cast(b, Cast::Bitcast, e1, i32t);
        let hi_bound = m.extract(b, ld, 2);
        let denom = m.extract(b, ld, 3);

        // Two `fpext half` components normalized by `Rsqrt(hx^2 + hy^2)`.
        let t0 = m.cast(b, Cast::Trunc, w0, i16t);
        let bh0 = m.cast(b, Cast::Bitcast, t0, f16t);
        let h0 = m.cast(b, Cast::FpExt, bh0, f32t);
        let t1 = m.cast(b, Cast::Trunc, w1, i16t);
        let bh1 = m.cast(b, Cast::Bitcast, t1, f16t);
        let h1 = m.cast(b, Cast::FpExt, bh1, f32t);
        let sq0 = m.bin(b, Bin::Mul, h0, h0);
        let dot = m.call(b, tri_f32, vec![k46, h1, h1, sq0]);
        let rsq = m.call(b, unary_f32, vec![k25, dot]);
        let nx = m.bin(b, Bin::Mul, rsq, h0); // `[-1, 1] U {NaN}`, never `±inf`!
        let disc = m.call(b, tri_f32, vec![k46, nx, nx, hi_bound]);
        let pos_disc = m.cmp(b, pred::OLT, zf, disc);
        let sq = m.call(b, unary_f32, vec![k24, disc]);
        let root = m.bin(b, Bin::Sub, sq, nx);
        let arm_half = m.select(b, pos_disc, root, neg_max);

        // Affine-sandwich: `y = FMad(t, nx, hi_bound)` with `0 < y && y < hi_bound` proves `t` finite!
        let inv_d = m.bin(b, Bin::SDiv, one, denom); // may be `±inf`
        let aff = m.call(b, tri_f32, vec![k46, inv_d, nx, hi_bound]);
        let c_lo = m.cmp(b, pred::OLT, zf, aff);
        let c_hi = m.cmp(b, pred::OLT, aff, hi_bound);
        let c_both = m.bin(b, Bin::And, c_lo, c_hi);
        let arm_aff = m.select(b, c_both, inv_d, neg_max);

        let comb = m.call(b, bin_f32, vec![k35, arm_half, arm_aff]);
        // Legacy mul by finite `hi_bound`: drops completely iff `comb` is strictly finite!
        let prod = m.bin(b, Bin::Mul, comb, hi_bound);
        let z1 = m.cmp(b, pred::OEQ, comb, zf);
        let z2 = m.cmp(b, pred::OEQ, hi_bound, zf);
        let z = m.bin(b, Bin::Or, z1, z2);
        let lmul = m.select(b, z, zf, prod);
        if let V::Inst(si) = lmul { m.legacy.insert(si); }

        let out = m.cast(b, Cast::Bitcast, lmul, i32t);
        m.call(b, writes, vec![out, w0]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let V::Inst(lmul_id) = lmul else { unreachable!() };
        assert!(
            !m.blocks[b].body.contains(&lmul_id),
            "non-inf half-norm Sqrt select and affine-sandwich FMad select must both prove finite and drop legacy mul"
        );
        m.write();
    }

    // 2. Family C `WaveReadLaneFirst(uitofp(n))` rcp legacy-mul hoisting (`0a5ecfee` pattern).
    {
        let Kit { mut m, b, writes, .. } = kit();
        m.finite_reads = true;
        m.fast_math = 0x10;
        let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
        let i8p = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
        let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
        let rlf_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let rlf_fn = m.function("dx.op.waveReadLaneFirst.i32", rlf_ty, Some(Attr::NoUnwind), false);
        let h = m.undef(h_ty);
        let (k0, k4, k118, k139) = (m.i32(0), m.i32(4), m.i32(118), m.i32(139));
        let mask15 = m.int_const(i8t, 15);
        let zf = m.f32(0);
        let one = m.f32(1.0f32.to_bits());

        let ld = m.call(b, raw_fn, vec![k139, h, k0, k0, mask15, k4]);
        let n_raw = m.extract(b, ld, 0);
        let n_bits = m.cast(b, Cast::Bitcast, n_raw, i32t);
        let a = m.extract(b, ld, 1);
        let c = m.extract(b, ld, 2);
        let nf_u = m.cast(b, Cast::UiToFp, n_bits, f32t);
        let nf_i = m.cast(b, Cast::Bitcast, nf_u, i32t);
        let rlf = m.call(b, rlf_fn, vec![k118, nf_i]);
        let d = m.cast(b, Cast::Bitcast, rlf, f32t);
        let inv_d = m.bin(b, Bin::SDiv, one, d);
        let ax = m.bin(b, Bin::Mul, d, a);
        let cx = m.bin(b, Bin::Mul, d, c);

        let mut emit_lmul = |lhs: V| -> V {
            let p = m.bin(b, Bin::Mul, lhs, inv_d);
            let z = m.cmp(b, pred::OEQ, lhs, zf);
            let s = m.select(b, z, zf, p);
            if let V::Inst(si) = s { m.legacy.insert(si); }
            s
        };
        let r1 = emit_lmul(ax);
        let r2 = emit_lmul(cx);
        let o1 = m.cast(b, Cast::Bitcast, r1, i32t);
        let o2 = m.cast(b, Cast::Bitcast, r2, i32t);
        m.call(b, writes, vec![o1, o2]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let oeq_count = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::OEQ, ..)))
            .count();
        let ogt_count = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::OGT, ..)))
            .count();
        assert_eq!(oeq_count, 0, "WaveReadLaneFirst(uitofp) rcp legacy muls must hoist to shared OGT guard");
        assert_eq!(ogt_count, 1, "expected 1 shared `d > 0.0` guard");
        m.write();
    }
}

#[test]
fn dead_call_stale_func_id_no_panic() {
    // Regression: `drop_unused_functions()` shrinks `self.funcs` and leaves
    // removed (dead) `Op::Call` entries in `self.insts` with stale function IDs.
    // Subsequent `wave_uniform_set()` and `nonfinite_and_nan()` must skip dead
    // instructions and never panic on out-of-range function indices.
    let Kit { mut m, b, writes, .. } = kit();
    let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
    let i8p = m.ptr(i8t);
    let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let gid_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
    let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
    let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);
    let ann_ty = m.func_ty(h_ty, vec![i32t, h_ty, props_ty]);
    // Declared AFTER `raw_fn`, so when both become dead and `drop_unused_functions()`
    // removes `ann_fn`, `self.funcs.len()` shrinks below `ann_fn`'s stale index.
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);

    let (k0, k4, k11, k94, k139, k216) =
        (m.i32(0), m.i32(4), m.i32(11), m.i32(94), m.i32(139), m.i32(216));
    let mask15 = m.int_const(i8t, 15);
    let props = m.aggregate(props_ty, &[k11, k0]);
    let uh = m.undef(h_ty);

    // Live rawBufferLoad (keeps `raw_fn` alive) + dead annotated rawBufferLoad
    // (removed by `drop_dead()`, dropping `ann_fn` and shrinking `self.funcs`).
    let live_ld = m.call(b, raw_fn, vec![k139, uh, k0, k0, mask15, k4]);
    let live_x = m.extract(b, live_ld, 0);
    let live_i = m.cast(b, Cast::Bitcast, live_x, i32t);
    let gid = m.call(b, gid_fn, vec![k94, k0]);
    let dead_ann = m.call(b, ann_fn, vec![k216, uh, props]);
    let _dead_ld = m.call(b, raw_fn, vec![k139, dead_ann, k0, k0, mask15, k4]);
    m.call(b, writes, vec![live_i, gid]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);
    let _ = m.wave_uniform_set();
    let _ = m.nonfinite_and_nan();
    m.write();
}

#[test]
fn v51_rsqrt_non_inf_and_isinf_abs_same_cond_sel_and_sel01_icmp() {
    // 1. `isinf_abs`: `select(IsInf(r), FAbs(r), r)` folds to `r` for `r = 1.0 / (x*x)`
    //    (denominator can never be `-0.0` or negative), while preserving it for `r = 1.0 / x`
    //    where `x == -0.0` yields `-inf` and `FAbs(-inf) = +inf != -inf`.
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        m.finite_reads = true;
        let (i1t, i32t, f32t) = (m.int(1), m.int(32), m.float());
        let un_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let un_fn = m.function("dx.op.unary.f32", un_ty, Some(Attr::ReadNone), false);
        let sp_ty = m.func_ty(i1t, vec![i32t, f32t]);
        let sp_fn = m.function("dx.op.isSpecialFloat.f32", sp_ty, Some(Attr::ReadNone), false);
        let (k6, k9, f1) = (m.i32(6), m.i32(9), m.f32(1.0f32.to_bits()));

        let xi = m.call(b, reads, vec![]);
        let x = m.cast(b, Cast::Bitcast, xi, f32t);
        let xx = m.bin(b, Bin::Mul, x, x);
        let r_safe = m.bin(b, Bin::SDiv, f1, xx);
        let inf_safe = m.call(b, sp_fn, vec![k9, r_safe]);
        let abs_safe = m.call(b, un_fn, vec![k6, r_safe]);
        let sel_safe = m.select(b, inf_safe, abs_safe, r_safe);

        let r_unsafe = m.bin(b, Bin::SDiv, f1, x);
        let inf_unsafe = m.call(b, sp_fn, vec![k9, r_unsafe]);
        let abs_unsafe = m.call(b, un_fn, vec![k6, r_unsafe]);
        let sel_unsafe = m.select(b, inf_unsafe, abs_unsafe, r_unsafe);

        let o1 = m.cast(b, Cast::Bitcast, sel_safe, i32t);
        let o2 = m.cast(b, Cast::Bitcast, sel_unsafe, i32t);
        m.call(b, writes, vec![o1, o2]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let isinf_calls = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| {
                matches!(&m.insts[id as usize].op, Op::Call(f, args)
                    if m.funcs[*f as usize].name == "dx.op.isSpecialFloat.f32"
                        && m.int_k(args[0]) == Some((32, 9)))
            })
            .count();
        assert_eq!(isinf_calls, 1, "safe 1/(x*x) IsInf must fold, unsafe 1/x must remain");
        m.write();
    }

    // 2. `same_cond_sel` (1-op pure wrapper) + `sel01_to_icmp` (`icmp eq (select c, 1, 0), 1 -> c`).
    {
        let Kit { mut m, b, reads, writes, .. } = kit();
        let (k0, k1, k7, k99) = (m.i32(0), m.i32(1), m.i32(7), m.i32(99));
        let a = m.call(b, reads, vec![]);
        let c = m.cmp(b, pred::NE, a, k0);
        let inner = m.select(b, c, a, k99);
        let wrapped = m.bin(b, Bin::Add, inner, k7);
        let outer = m.select(b, c, wrapped, k0);
        let flag01 = m.select(b, c, k1, k0);
        let flag_cmp = m.cmp(b, pred::EQ, flag01, k1);
        let out2 = m.select(b, flag_cmp, outer, k7);
        m.call(b, writes, vec![out2, k0]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let sel_count = m.blocks[b]
            .body
            .iter()
            .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
            .count();
        assert_eq!(sel_count, 1, "same_cond_sel + sel01_to_icmp should collapse to 1 select");
        m.write();
    }
}

#[test]
fn v51_hoist_anticipable_srv_raw_loads_multi_level() {
    // 2-level sibling branches both load the same read-only SRV offset -> must hoist to entry `b0`.
    let Kit { mut m, b: b0, reads, writes, .. } = kit();
    let (i8t, i32t, f32t) = (m.int(8), m.int(32), m.float());
    let i8p = m.ptr(i8t);
    let h_ty = m.named_struct("dx.types.Handle", vec![i8p]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let ann_ty = m.func_ty(h_ty, vec![i32t, h_ty, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let raw_ty = m.func_ty(res_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
    let raw_fn = m.function("dx.op.rawBufferLoad.f32", raw_ty, Some(Attr::ReadOnly), false);

    let (k0, k4, k11, k139, k216, k592) =
        (m.i32(0), m.i32(4), m.i32(11), m.i32(139), m.i32(216), m.i32(592));
    let mask1 = m.int_const(i8t, 1);
    let props = m.aggregate(props_ty, &[k11, k0]);
    let uh = m.undef(h_ty);
    let h = m.call(b0, ann_fn, vec![k216, uh, props]);
    let cond_in = m.call(b0, reads, vec![]);
    let cond = m.cmp(b0, pred::NE, cond_in, k0);
    let b1 = m.new_block();
    let b1b = m.new_block();
    let b2 = m.new_block();
    let b2b = m.new_block();
    let bm = m.new_block();
    m.terminate(b0, Term::CondBr(cond, b1, b2));
    m.terminate(b1, Term::Br(b1b));
    let ld1 = m.call(b1b, raw_fn, vec![k139, h, k592, k0, mask1, k4]);
    let x1 = m.extract(b1b, ld1, 0);
    let i1 = m.cast(b1b, Cast::Bitcast, x1, i32t);
    let i1p = m.bin(b1b, Bin::Add, i1, k4);
    m.terminate(b1b, Term::Br(bm));

    m.terminate(b2, Term::Br(b2b));
    let ld2 = m.call(b2b, raw_fn, vec![k139, h, k592, k0, mask1, k4]);
    let x2 = m.extract(b2b, ld2, 0);
    let i2 = m.cast(b2b, Cast::Bitcast, x2, i32t);
    let i2p = m.bin(b2b, Bin::Add, i2, k11);
    m.terminate(b2b, Term::Br(bm));

    let phi = m.phi(bm, i32t);
    m.set_phi(phi, vec![(i1p, b1b), (i2p, b2b)]);
    m.call(bm, writes, vec![phi, k0]);
    m.terminate(bm, Term::Ret);

    m.optimise(ALL);
    let raw_loads: usize = m
        .blocks
        .iter()
        .flat_map(|blk| &blk.body)
        .filter(|&&id| {
            matches!(&m.insts[id as usize].op, Op::Call(f, _)
                if m.funcs[*f as usize].name == "dx.op.rawBufferLoad.f32")
        })
        .count();
    assert_eq!(raw_loads, 1, "anticipable 2-level sibling SRV rawBufferLoad must hoist to 1 load");
    m.write();
}

#[test]
fn v52_f32_bits_finite_exp_nonpos_and_nonzero_facts() {
    let Kit { mut m, b: b0, reads, writes, .. } = kit();
    m.finite_reads = true;
    let (i32t, f32t) = (m.int(32), m.float());
    let u1f_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary_f = m.function("dx.op.unary.f32", u1f_ty, Some(Attr::ReadNone), false);
    let k21 = m.i32(21); // Exp
    let k0f = m.f32(0);
    let k_neg2 = m.f32((-2.0f32).to_bits());
    let k_sign = m.i32(0x8000_0000);
    let k_one_bits = m.i32(0x3F80_0000);

    // 1. `(x & 0x8000_0000) | 0x3F80_0000` (`±1.0f`) is strictly finite even when `x` is nonfinite.
    let raw_i = m.call(b0, reads, vec![]);
    let fin_f = m.cast(b0, Cast::UiToFp, raw_i, f32t);
    let raw_f = m.cast(b0, Cast::Bitcast, raw_i, f32t);
    let raw_f2 = m.call(b0, reads, vec![]);
    let raw_f2 = m.cast(b0, Cast::Bitcast, raw_f2, f32t);
    let maybe_nan = m.bin(b0, Bin::SDiv, raw_f, raw_f2);
    let maybe_nan_i = m.cast(b0, Cast::Bitcast, maybe_nan, i32t);
    let sign_only = m.bin(b0, Bin::And, maybe_nan_i, k_sign);
    let pm_one_i = m.bin(b0, Bin::Or, sign_only, k_one_bits);
    let pm_one = m.cast(b0, Cast::Bitcast, pm_one_i, f32t);
    let legacy_pm = m.bin(b0, Bin::Mul, pm_one, fin_f);
    let pm_eq0 = m.cmp(b0, pred::OEQ, pm_one, k0f);
    let rf_eq0 = m.cmp(b0, pred::OEQ, fin_f, k0f);
    let pm_or = m.bin(b0, Bin::Or, pm_eq0, rf_eq0);
    let pm_sel = m.select(b0, pm_or, k0f, legacy_pm);
    if let V::Inst(id) = pm_sel {
        m.legacy.insert(id);
    }

    // 2. `Exp(-2.0 * (maybe_nan * maybe_nan))` is never `±inf` (`!may_be_inf`), so under
    //    ordered `0.0 < exp_val` it becomes strictly finite and non-zero, stripping both
    //    `fcmp oeq` checks of a downstream legacy product with `1.0 / exp_val`.
    let sq = m.bin(b0, Bin::Mul, maybe_nan, maybe_nan);
    let neg_sq = m.bin(b0, Bin::Mul, k_neg2, sq);
    let exp_v = m.call(b0, unary_f, vec![k21, neg_sq]);
    let pos_cond = m.cmp(b0, pred::OLT, k0f, exp_v);
    let bt = m.new_block();
    let bf = m.new_block();
    m.terminate(b0, Term::CondBr(pos_cond, bt, bf));

    let k1f = m.f32(1.0f32.to_bits());
    let rcp = m.bin(bt, Bin::SDiv, k1f, exp_v);
    let prod = m.bin(bt, Bin::Mul, exp_v, rcp);
    let e_eq0 = m.cmp(bt, pred::OEQ, exp_v, k0f);
    let r_eq0 = m.cmp(bt, pred::OEQ, rcp, k0f);
    let er_or = m.bin(bt, Bin::Or, e_eq0, r_eq0);
    let er_sel = m.select(bt, er_or, k0f, prod);
    if let V::Inst(id) = er_sel {
        m.legacy.insert(id);
    }
    let out1 = m.cast(bt, Cast::Bitcast, pm_sel, i32t);
    let out2 = m.cast(bt, Cast::Bitcast, er_sel, i32t);
    m.call(bt, writes, vec![out1, out2]);
    m.terminate(bt, Term::Ret);
    m.terminate(bf, Term::Ret);

    m.optimise(ALL);
    let oeq_count: usize = m
        .blocks
        .iter()
        .flat_map(|blk| &blk.body)
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::OEQ, _, _)))
        .count();
    assert_eq!(
        oeq_count, 0,
        "±1.0 bitcast must prove finite (stripping pm_one legacy guard) and ordered `0 < Exp(-2*x^2)` must strip both legacy checks"
    );
    m.write();
}

#[test]
fn ashr_of_shl_preserves_sign_extension_and_folds_strictly_nonneg() {
    let Kit { mut m, b, reads, writes, .. } = kit();
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k16 = m.i32(16);
    let k24 = m.i32(24);
    let k_ff = m.i32(0xFF);
    let k_ffff = m.i32(0xFFFF);
    let k_7f = m.i32(0x7F);
    let k_7fff = m.i32(0x7FFF);

    let raw = m.call(b, reads, vec![k0, k1]);

    // 8-bit (`rx.max = 255`) and 16-bit (`rx.max = 65535`) sign extensions must stay intact
    // because bit `bits - k - 1` (the sign bit of the shifted value) may be 1.
    let m8 = m.bin(b, Bin::And, raw, k_ff);
    let s8 = m.bin(b, Bin::Shl, m8, k24);
    let ext8 = m.bin(b, Bin::AShr, s8, k24);

    let m16 = m.bin(b, Bin::And, raw, k_ffff);
    let s16 = m.bin(b, Bin::Shl, m16, k16);
    let ext16 = m.bin(b, Bin::AShr, s16, k16);

    // Strictly non-negative ranges (`rx.max = 127 < 128`, `32767 < 32768`) fold `AShr(Shl(x, k), k)` -> `x`.
    let p7 = m.bin(b, Bin::And, raw, k_7f);
    let sp7 = m.bin(b, Bin::Shl, p7, k24);
    let fold8 = m.bin(b, Bin::AShr, sp7, k24);

    let p15 = m.bin(b, Bin::And, raw, k_7fff);
    let sp15 = m.bin(b, Bin::Shl, p15, k16);
    let fold16 = m.bin(b, Bin::AShr, sp15, k16);

    m.call(b, writes, vec![ext8, ext16]);
    m.call(b, writes, vec![fold8, fold16]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);
    let remaining_ashr: Vec<V> = m.blocks[b]
        .body
        .iter()
        .copied()
        .filter(|&id| matches!(m.insts[id as usize].op, Op::Bin(Bin::AShr, _, _)))
        .map(V::Inst)
        .collect();
    assert_eq!(
        remaining_ashr.len(),
        2,
        "only sign-extending 8-bit/16-bit AShr(Shl) must remain; non-negative 7-bit/15-bit must fold"
    );
    assert!(
        remaining_ashr.contains(&ext8) && remaining_ashr.contains(&ext16),
        "expected ext8 and ext16 to retain Bin::AShr"
    );
    m.write();
}

#[test]
fn int_range_ibfe_proves_nonneg_only_when_sign_bit_zero() {
    let Kit { mut m, b, reads, writes, .. } = kit();
    let i32t = m.int(32);
    let ter_ty = m.func_ty(i32t, vec![i32t, i32t, i32t, i32t]);
    m.ptr(ter_ty);
    let tertiary = m.function("dx.op.tertiary.i32", ter_ty, Some(Attr::ReadNone), false);

    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k4 = m.i32(4);
    let k5 = m.i32(5);
    let k_ff = m.i32(0xFF);
    let op_ibfe = m.i32(51);

    let raw = m.call(b, reads, vec![k0, k1]);
    let masked = m.bin(b, Bin::And, raw, k_ff);

    // Width 0 -> exact 0 (never negative).
    let w0 = m.call(b, tertiary, vec![op_ibfe, k0, k4, raw]);
    // Width 5, off 4 on `(raw & 0xFF)` extracts bits 4..=8; bit 8 is 0 -> proven non-negative [0, 15].
    let safe_pos = m.call(b, tertiary, vec![op_ibfe, k5, k4, masked]);
    // Width 4, off 4 on `(raw & 0xFF)` extracts bits 4..=7; bit 7 may be 1 -> must NOT prove non-negative.
    let may_neg = m.call(b, tertiary, vec![op_ibfe, k4, k4, masked]);

    let neg0 = m.cmp(b, pred::SLT, w0, k0);
    let neg_safe = m.cmp(b, pred::SLT, safe_pos, k0);
    let neg_may = m.cmp(b, pred::SLT, may_neg, k0);
    let c0 = m.select(b, neg0, k1, k0);
    let c1 = m.select(b, neg_safe, k1, k0);
    let c2 = m.select(b, neg_may, k1, k0);
    m.call(b, writes, vec![c0, c1]);
    m.call(b, writes, vec![c2, k0]);
    m.terminate(b, Term::Ret);

    m.optimise(ALL);
    let slt_count: usize = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::SLT, _, _)))
        .count();
    assert_eq!(
        slt_count, 1,
        "only `may_neg` Ibfe(4, 4, x & 0xFF) should retain `icmp slt < 0`; w=0 and clear-sign-bit Ibfe must fold"
    );
    m.write();
}






