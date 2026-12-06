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
fn loop_iv_ne_step2_folds_bounds_and_alignment() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let (k0, k1, k2, k14, k16) = (k.m.i32(0), k.m.i32(1), k.m.i32(2), k.m.i32(14), k.m.i32(16));
    let (head, exit) = (k.m.new_block(), k.m.new_block());
    k.m.terminate(k.b, Term::Br(head));

    let iv = k.m.phi(head, i32t);
    let lt16 = k.m.cmp(head, pred::IULT, iv, k16);
    let le14 = k.m.cmp(head, pred::IULE, iv, k14);
    let lt14 = k.m.cmp(head, pred::IULT, iv, k14);
    let odd = k.m.bin(head, Bin::And, iv, k1);
    let z_lt16 = k.m.cast(head, Cast::ZExt, lt16, i32t);
    let z_le14 = k.m.cast(head, Cast::ZExt, le14, i32t);
    let z_lt14 = k.m.cast(head, Cast::ZExt, lt14, i32t);
    k.m.call(head, k.writes, vec![z_lt16, z_le14]);
    k.m.call(head, k.writes, vec![z_lt14, odd]);
    let next = k.m.bin(head, Bin::Add, iv, k2);
    let more = k.m.cmp(head, pred::NE, next, k16);
    k.m.terminate(head, Term::CondBr(more, head, exit));
    k.m.set_phi(iv, vec![(k0, k.b), (next, head)]);
    k.m.terminate(exit, Term::Ret);

    k.m.optimise(ALL);
    let s = stores(&k.m, head);
    assert_eq!(s.len(), 2);
    assert_eq!(s[0], vec![k1, k1], "iv < 16 and iv <= 14 must fold to 1");
    assert_eq!(s[1][1], k0, "iv & 1 must fold to 0 via step=2 alignment");
    assert_ne!(s[1][0], k1, "iv < 14 must NOT fold because iv reaches 14");
    k.m.write();
}

#[test]
fn loop_iv_or_exit_guard_folds_bounds() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let (k0, k1, k32) = (k.m.i32(0), k.m.i32(1), k.m.i32(32));
    let (head, exit) = (k.m.new_block(), k.m.new_block());
    k.m.terminate(k.b, Term::Br(head));

    let iv = k.m.phi(head, i32t);
    let in_bounds = k.m.cmp(head, pred::IULT, iv, k32);
    let z_in = k.m.cast(head, Cast::ZExt, in_bounds, i32t);
    let data = k.m.call(head, k.reads, vec![iv, k0]);
    k.m.call(head, k.writes, vec![z_in, data]);
    let next = k.m.bin(head, Bin::Add, iv, k1);
    let early = k.m.cmp(head, pred::EQ, data, k0);
    let done_cnt = k.m.cmp(head, pred::IUGE, next, k32);
    let stop = k.m.bin(head, Bin::Or, early, done_cnt);
    // Backedge taken when `stop == false`, so both `early == false` and `next < 32`.
    k.m.terminate(head, Term::CondBr(stop, exit, head));
    k.m.set_phi(iv, vec![(k0, k.b), (next, head)]);
    k.m.terminate(exit, Term::Ret);

    k.m.optimise(ALL);
    let s = stores(&k.m, head);
    assert_eq!(s.len(), 1);
    assert_eq!(
        s[0][0], k1,
        "iv < 32 must fold to 1 under negated Or exit guard"
    );
    k.m.write();
}

#[test]
fn loop_iv_unsafe_cases_do_not_fold() {
    // 1. Non-divisible NE limit (`init=0, step=2, limit=15`) wraps past 15.
    {
        let mut k = kit();
        let i32t = k.m.int(32);
        let (k0, k2, k15, k16) = (k.m.i32(0), k.m.i32(2), k.m.i32(15), k.m.i32(16));
        let (head, exit) = (k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::Br(head));
        let iv = k.m.phi(head, i32t);
        let lt16 = k.m.cmp(head, pred::IULT, iv, k16);
        let z = k.m.cast(head, Cast::ZExt, lt16, i32t);
        k.m.call(head, k.writes, vec![z, iv]);
        let next = k.m.bin(head, Bin::Add, iv, k2);
        let more = k.m.cmp(head, pred::NE, next, k15);
        k.m.terminate(head, Term::CondBr(more, head, exit));
        k.m.set_phi(iv, vec![(k0, k.b), (next, head)]);
        k.m.terminate(exit, Term::Ret);
        k.m.optimise(ALL);
        let k1 = k.m.i32(1);
        assert_ne!(
            stores(&k.m, head)[0][0],
            k1,
            "non-divisible NE limit must not fold"
        );
        k.m.write();
    }
    // 2. Wrapping `cap + step > u32::MAX` (`step=2, next <= u32::MAX - 1`).
    {
        let mut k = kit();
        let i32t = k.m.int(32);
        let (k0, k2, kmax1, kmax) = (
            k.m.i32(0),
            k.m.i32(2),
            k.m.i32(u32::MAX - 1),
            k.m.i32(u32::MAX),
        );
        let (head, exit) = (k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::Br(head));
        let iv = k.m.phi(head, i32t);
        let lt_max = k.m.cmp(head, pred::IULT, iv, kmax);
        let z = k.m.cast(head, Cast::ZExt, lt_max, i32t);
        k.m.call(head, k.writes, vec![z, iv]);
        let next = k.m.bin(head, Bin::Add, iv, k2);
        let more = k.m.cmp(head, pred::IULE, next, kmax1);
        k.m.terminate(head, Term::CondBr(more, head, exit));
        k.m.set_phi(iv, vec![(k0, k.b), (next, head)]);
        k.m.terminate(exit, Term::Ret);
        k.m.optimise(ALL);
        let k1 = k.m.i32(1);
        assert_ne!(
            stores(&k.m, head)[0][0],
            k1,
            "wrapping IULE cap + step must not fold"
        );
        k.m.write();
    }
    // 3. Multi-latch loop must not fold.
    {
        let mut k = kit();
        let i32t = k.m.int(32);
        let (k0, k1, k8, k16) = (k.m.i32(0), k.m.i32(1), k.m.i32(8), k.m.i32(16));
        let (head, l1, l2, exit) = (
            k.m.new_block(),
            k.m.new_block(),
            k.m.new_block(),
            k.m.new_block(),
        );
        k.m.terminate(k.b, Term::Br(head));
        let iv = k.m.phi(head, i32t);
        let lt16 = k.m.cmp(head, pred::IULT, iv, k16);
        let z = k.m.cast(head, Cast::ZExt, lt16, i32t);
        let r = k.m.call(head, k.reads, vec![iv, k0]);
        k.m.call(head, k.writes, vec![z, r]);
        let c = k.m.cmp(head, pred::EQ, r, k0);
        k.m.terminate(head, Term::CondBr(c, l1, l2));
        let n1 = k.m.bin(l1, Bin::Add, iv, k1);
        let m1 = k.m.cmp(l1, pred::IULT, n1, k16);
        k.m.terminate(l1, Term::CondBr(m1, head, exit));
        let n2 = k.m.bin(l2, Bin::Add, iv, k8);
        let m2 = k.m.cmp(l2, pred::IULT, n2, k16);
        k.m.terminate(l2, Term::CondBr(m2, head, exit));
        k.m.set_phi(iv, vec![(k0, k.b), (n1, l1), (n2, l2)]);
        k.m.terminate(exit, Term::Ret);
        k.m.optimise(ALL);
        assert_ne!(
            stores(&k.m, head)[0][0],
            k1,
            "multi-latch loop must not fold"
        );
        k.m.write();
    }
}

#[test]
fn select_clamp_refines_int_range() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let (k0, k1, k31) = (k.m.i32(0), k.m.i32(1), k.m.i32(31));
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);

    // `select(raw < 31, raw, 31)` -> `<= 31`.
    let c_lt = k.m.cmp(k.b, pred::IULT, raw, k31);
    let cl1 = k.m.select(k.b, c_lt, raw, k31);
    let ok1 = k.m.cmp(k.b, pred::IULE, cl1, k31);
    let tight1 = k.m.cmp(k.b, pred::IULT, cl1, k31);

    // `select(raw > 31, 31, raw)` -> `<= 31`.
    let c_gt = k.m.cmp(k.b, pred::IUGT, raw, k31);
    let cl2 = k.m.select(k.b, c_gt, k31, raw);
    let ok2 = k.m.cmp(k.b, pred::IULE, cl2, k31);

    // Negative: `select(raw < 31, 31, raw)` is `max(raw, 31)`, NOT `<= 31`.
    let bad = k.m.select(k.b, c_lt, k31, raw);
    let not_ok = k.m.cmp(k.b, pred::IULE, bad, k31);

    let z1 = k.m.cast(k.b, Cast::ZExt, ok1, i32t);
    let zt = k.m.cast(k.b, Cast::ZExt, tight1, i32t);
    let z2 = k.m.cast(k.b, Cast::ZExt, ok2, i32t);
    let zb = k.m.cast(k.b, Cast::ZExt, not_ok, i32t);
    k.m.call(k.b, k.writes, vec![z1, z2]);
    k.m.call(k.b, k.writes, vec![zt, zb]);
    k.m.terminate(k.b, Term::Ret);

    k.m.optimise(ALL);
    let s = stores(&k.m, k.b);
    assert_eq!(s.len(), 2);
    assert_eq!(
        s[0],
        vec![k1, k1],
        "both min-clamp selects must prove <= 31"
    );
    assert_ne!(s[1][0], k1, "cl1 < 31 must stay (can equal 31)");
    assert_ne!(s[1][1], k1, "max-clamp select must NOT fold <= 31");
    k.m.write();
}

#[test]
fn float_interval_folds_guarded_fptoui_and_fptosi() {
    // Runs with `finite_reads = false` and `fast_math = 0`: must still fold
    // exact bounded float conversions completely.
    let mut m = Module::default();
    let (i32t, f32t, void) = (m.int(32), m.float(), m.void());
    let read_ty = m.func_ty(f32t, vec![i32t]);
    let read_f = m.function("dx.op.bufferLoad.f32", read_ty, Some(Attr::ReadOnly), false);
    let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary_f = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let bin_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);
    let write_ty = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function(
        "dx.op.bufferStore.i32",
        write_ty,
        Some(Attr::NoUnwind),
        false,
    );
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k7, k31, k35, k36, kumax, kimax) = (
        m.i32(0),
        m.i32(7),
        m.i32(31),
        m.i32(35),
        m.i32(36),
        m.i32(u32::MAX),
        m.i32(i32::MAX as u32),
    );
    let (kabs, kinf) = (m.i32(0x7FFF_FFFF), m.i32(0x7F80_0000));
    let (f0, f5, f31, fu_hi, fs_lo, fs_hi) = (
        m.f32(0.0f32.to_bits()),
        m.f32(5.0f32.to_bits()),
        m.f32(31.0f32.to_bits()),
        m.f32(4_294_967_040.0f32.to_bits()),
        m.f32((-2_147_483_648.0f32).to_bits()),
        m.f32(2_147_483_520.0f32.to_bits()),
    );

    let raw = m.call(b, read_f, vec![k0]);
    let sat = m.call(b, unary_f, vec![k7, raw]);
    let scaled = m.bin(b, Bin::Mul, sat, f31);

    // Full valu.rs guarded `v_cvt_u32_f32(31.0 * sat(raw))`.
    let bits = m.cast(b, Cast::Bitcast, scaled, i32t);
    let abs = m.bin(b, Bin::And, bits, kabs);
    let nan = m.cmp(b, pred::IUGT, abs, kinf);
    let t1 = m.call(b, bin_f, vec![k35, scaled, f0]);
    let t2 = m.call(b, bin_f, vec![k36, t1, fu_hi]);
    let over = m.cmp(b, pred::OGT, scaled, fu_hi);
    let clamped = m.select(b, nan, f0, t2);
    let r0 = m.cast(b, Cast::FpToUi, clamped, i32t);
    let ures = m.select(b, over, kumax, r0);
    // Followed by redundant min-clamp `select(ures < 31, ures, 31)`.
    let c31 = m.cmp(b, pred::IULT, ures, k31);
    let uclamped = m.select(b, c31, ures, k31);

    // Full guarded `v_cvt_i32_f32(select(cond, 5.0, 0.0))` (cubeid pattern).
    let cond = m.cmp(b, pred::OGT, raw, f0);
    let face = m.select(b, cond, f5, f0);
    let fbits = m.cast(b, Cast::Bitcast, face, i32t);
    let fabs = m.bin(b, Bin::And, fbits, kabs);
    let fnan = m.cmp(b, pred::IUGT, fabs, kinf);
    let ft1 = m.call(b, bin_f, vec![k35, face, fs_lo]);
    let ft2 = m.call(b, bin_f, vec![k36, ft1, fs_hi]);
    let fover = m.cmp(b, pred::OGT, face, fs_hi);
    let fclamped = m.select(b, fnan, f0, ft2);
    let fr0 = m.cast(b, Cast::FpToSi, fclamped, i32t);
    let sres = m.select(b, fover, kimax, fr0);

    m.call(b, writes, vec![uclamped, sres]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let has_fminmax = m.blocks[b].body.iter().any(|&i| {
        matches!(&m.insts[i as usize].op, Op::Call(_, args) if args.first().and_then(|v| m.int_k(*v)).is_some_and(|(_, c)| c == 35 || c == 36))
    });
    assert!(!has_fminmax, "all FMax/FMin clamps must fold away");
    let selects = m.blocks[b]
        .body
        .iter()
        .filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..)))
        .count();
    assert_eq!(
        selects, 1,
        "only the face Select(cond, 5.0, 0.0) should remain"
    );
    let casts: Vec<_> = m.blocks[b]
        .body
        .iter()
        .filter(|&&i| {
            matches!(
                m.insts[i as usize].op,
                Op::Cast(Cast::FpToUi | Cast::FpToSi, _)
            )
        })
        .collect();
    assert_eq!(
        casts.len(),
        2,
        "both fptoui and fptosi remain directly on scaled/face"
    );
    m.write();
}

#[test]
fn float_interval_preserves_unsafe_bounds_and_signed_zero() {
    // 1. UiToFp(u32) can reach 2^32 > 4294967040.0; SiToFp(i32) can reach 2^31 > 2147483520.0.
    // 2. Saturate(x) - 0.5 can be negative so FMax(a, 0.0) must stay.
    // 3. Standalone FMax(sat(x), 0.0) must stay when fast_math == 0 (signed zero),
    //    and fold when fast_math has nsz (0x08).
    // 4. FMin(FMax(unbounded_div, -10.0), 20.0) is finite in [-10, 20] even on div-by-0.
    for fast_math in [0u8, 0x18u8] {
        let mut m = Module {
            fast_math,
            ..Module::default()
        };
        let (i32t, f32t, void) = (m.int(32), m.float(), m.void());
        let read_i_ty = m.func_ty(i32t, vec![i32t]);
        let read_i = m.function(
            "dx.op.bufferLoad.i32",
            read_i_ty,
            Some(Attr::ReadOnly),
            false,
        );
        let read_f_ty = m.func_ty(f32t, vec![i32t]);
        let read_f = m.function(
            "dx.op.bufferLoad.f32",
            read_f_ty,
            Some(Attr::ReadOnly),
            false,
        );
        let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary_f = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
        let bin_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let bin_f = m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);
        let write_ty = m.func_ty(void, vec![i32t, i32t]);
        let writes = m.function(
            "dx.op.bufferStore.i32",
            write_ty,
            Some(Attr::NoUnwind),
            false,
        );
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();

        let (k0, k1, k7, k35, k36) = (m.i32(0), m.i32(1), m.i32(7), m.i32(35), m.i32(36));
        let (f0, fhalf, fm10, f20, fu_hi, fs_hi) = (
            m.f32(0.0f32.to_bits()),
            m.f32(0.5f32.to_bits()),
            m.f32((-10.0f32).to_bits()),
            m.f32(20.0f32.to_bits()),
            m.f32(4_294_967_040.0f32.to_bits()),
            m.f32(2_147_483_520.0f32.to_bits()),
        );
        let raw_i = m.call(b, read_i, vec![k0]);
        let uf = m.cast(b, Cast::UiToFp, raw_i, f32t);
        let sf = m.cast(b, Cast::SiToFp, raw_i, f32t);
        let u_over = m.cmp(b, pred::OGT, uf, fu_hi);
        let s_over = m.cmp(b, pred::OGT, sf, fs_hi);

        let raw_f = m.call(b, read_f, vec![k1]);
        let sat = m.call(b, unary_f, vec![k7, raw_f]);
        let shifted = m.bin(b, Bin::Sub, sat, fhalf);
        let keep_neg = m.call(b, bin_f, vec![k35, shifted, f0]);
        let standalone_zero = m.call(b, bin_f, vec![k35, sat, f0]);

        // Clamp idiom on potentially nonfinite division: must prove <= 20.0.
        let div = m.bin(b, Bin::SDiv, raw_f, shifted);
        let cl_lo = m.call(b, bin_f, vec![k35, div, fm10]);
        let cl_hi = m.call(b, bin_f, vec![k36, cl_lo, f20]);
        let cl_over = m.cmp(b, pred::OGT, cl_hi, fs_hi);

        let zu = m.cast(b, Cast::ZExt, u_over, i32t);
        let zs = m.cast(b, Cast::ZExt, s_over, i32t);
        let zc = m.cast(b, Cast::ZExt, cl_over, i32t);
        let b1 = m.cast(b, Cast::Bitcast, keep_neg, i32t);
        let b2 = m.cast(b, Cast::Bitcast, standalone_zero, i32t);
        m.call(b, writes, vec![zu, zs]);
        m.call(b, writes, vec![b1, b2]);
        m.call(b, writes, vec![zc, k0]);
        m.terminate(b, Term::Ret);
        m.optimise(ALL);

        let s = stores(&m, b);
        assert_ne!(
            s[0][0], k0,
            "UiToFp(u32) > 4294967040 must NOT fold (can be 2^32)"
        );
        assert_ne!(
            s[0][1], k0,
            "SiToFp(i32) > 2147483520 must NOT fold (can be 2^31)"
        );
        assert_eq!(
            s[2][0], k0,
            "FMin(FMax(div, -10), 20) > 2147483520 must fold to false"
        );
        let fmax_count = m.blocks[b].body.iter().filter(|&&i| {
            matches!(&m.insts[i as usize].op, Op::Call(_, args) if args.first().and_then(|v| m.int_k(*v)).is_some_and(|(_, c)| c == 35))
        }).count();
        // `cl_lo` became dead once `cl_over` folded to false, so only `keep_neg` (1)
        // plus `standalone_zero` (1 when fast_math == 0, 0 when nsz is set) remain.
        let expected_fmax = if fast_math == 0 { 2 } else { 1 };
        assert_eq!(fmax_count, expected_fmax, "fast_math={fast_math:#x}");
        m.write();
    }
}

#[test]
fn bit_intrinsics_constant_fold_respects_function_name() {
    let mut m = Module::default();
    let (i32t, void) = (m.int(32), m.void());
    let u_ty = m.func_ty(i32t, vec![i32t, i32t]);
    let unary = m.function("dx.op.unary.i32", u_ty, Some(Attr::ReadNone), false);
    let ubits = m.function("dx.op.unaryBits.i32", u_ty, Some(Attr::ReadNone), false);
    let load_in = m.function("dx.op.loadInput.i32", u_ty, Some(Attr::ReadNone), false);
    let b_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let binary = m.function("dx.op.binary.i32", b_ty, Some(Attr::ReadNone), false);
    let w_ty = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", w_ty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k4, k7, k15, k30, k31, k37, k38, k39, ka5, km5) = (
        m.i32(4),
        m.i32(7),
        m.i32(15),
        m.i32(30),
        m.i32(31),
        m.i32(37),
        m.i32(38),
        m.i32(39),
        m.i32(0xA5),
        m.i32(-5i32 as u32),
    );
    let rev = m.call(b, unary, vec![k30, k4]);
    let cnt = m.call(b, ubits, vec![k31, ka5]);
    // Non-unary function with first arg 30 must NOT fold as Bfrev!
    let not_rev = m.call(b, load_in, vec![k30, k4]);
    let imax = m.call(b, binary, vec![k37, km5, k4]);
    let imin = m.call(b, binary, vec![k38, km5, k4]);
    let masked = m.bin(b, Bin::And, not_rev, k7);
    let umax = m.call(b, binary, vec![k39, masked, k15]);

    m.call(b, writes, vec![rev, cnt]);
    m.call(b, writes, vec![imax, imin]);
    m.call(b, writes, vec![umax, not_rev]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let s = stores(&m, b);
    assert_eq!(s[0][0], m.i32(4u32.reverse_bits()), "Bfrev(4) must fold");
    assert_eq!(s[0][1], m.i32(4), "Countbits(0xA5) must fold to 4");
    assert_eq!(s[1], vec![k4, km5], "IMax/IMin on constants must fold");
    assert_eq!(s[2][0], k15, "UMax(x & 7, 15) must fold to 15");
    assert_eq!(
        s[2][1], not_rev,
        "dx.op.loadInput(30, 4) must NOT fold as Bfrev"
    );
    m.write();
}

#[test]
fn hoist_heap_handles_merges_sibling_uniform_handles_and_skips_nonuniform() {
    let mut m = Module::default();
    let (i1t, i8t, i32t, f32t, void) = (m.int(1), m.int(8), m.int(32), m.float(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let load_in_ty = m.func_ty(i32t, vec![i32t]);
    let load_in = m.function(
        "dx.op.loadInput.i32",
        load_in_ty,
        Some(Attr::ReadNone),
        false,
    );
    let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let bin_i = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
    let ch_ty = m.func_ty(hty, vec![i32t, i32t, i1t, i1t]);
    let ch_fn = m.function(
        "dx.op.createHandleFromHeap",
        ch_ty,
        Some(Attr::ReadNone),
        false,
    );
    let ann_ty = m.func_ty(hty, vec![i32t, hty, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let raw_ty = m.func_ty(res_ty, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let raw_fn = m.function(
        "dx.op.rawBufferLoad.f32",
        raw_ty,
        Some(Attr::ReadOnly),
        false,
    );
    let w_ty = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", w_ty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);

    let (entry, then_b, else_b, join_b) =
        (m.new_block(), m.new_block(), m.new_block(), m.new_block());
    let (k0, k4, k5, k40, k64, k139, k216, k218, klim, m1, iu) = (
        m.i32(0),
        m.i32(4),
        m.i32(5),
        m.i32(40),
        m.i32(64),
        m.i32(139),
        m.i32(216),
        m.i32(218),
        m.i32(2_097_151),
        m.i8(1),
        m.undef(i32t),
    );
    let (bfalse, btrue) = (m.bool(false), m.bool(true));
    let k11 = m.i32(11);
    let props = m.aggregate(props_ty, &[k11, k0]);

    let k1 = m.i32(1);
    let base = m.call(entry, load_in, vec![k0]);
    let flag = m.call(entry, load_in, vec![k1]);
    let cond = m.cmp(entry, pred::NE, flag, k0);
    m.terminate(entry, Term::CondBr(cond, then_b, else_b));

    let make_load = |m: &mut Module, blk: usize, nu: V| -> V {
        let a = m.bin(blk, Bin::Add, base, k64);
        let sh = m.bin(blk, Bin::LShr, a, k5);
        let idx = m.call(blk, bin_i, vec![k40, sh, klim]);
        let h = m.call(blk, ch_fn, vec![k218, idx, bfalse, nu]);
        let ah = m.call(blk, ann_fn, vec![k216, h, props]);
        let r = m.call(blk, raw_fn, vec![k139, ah, k0, iu, m1, k4]);
        let f = m.extract(blk, r, 0);
        m.cast(blk, Cast::Bitcast, f, i32t)
    };
    let v_t = make_load(&mut m, then_b, bfalse);
    let nu_t = make_load(&mut m, then_b, btrue);
    m.terminate(then_b, Term::Br(join_b));

    let v_e = make_load(&mut m, else_b, bfalse);
    let nu_e = make_load(&mut m, else_b, btrue);
    m.terminate(else_b, Term::Br(join_b));

    let p_u = m.phi(join_b, i32t);
    m.set_phi(p_u, vec![(v_t, then_b), (v_e, else_b)]);
    let p_nu = m.phi(join_b, i32t);
    m.set_phi(p_nu, vec![(nu_t, then_b), (nu_e, else_b)]);
    m.call(join_b, writes, vec![p_u, p_nu]);
    m.terminate(join_b, Term::Ret);

    m.optimise(ALL);
    let count_ch = |blk: usize| {
        m.blocks[blk]
            .body
            .iter()
            .filter(|&&i| {
                matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap")
            })
            .count()
    };
    assert_eq!(
        count_ch(entry),
        1,
        "uniform sibling handles must hoist into LCA entry block"
    );
    assert_eq!(
        count_ch(then_b),
        1,
        "only nonUniform handle must stay in then_b"
    );
    assert_eq!(
        count_ch(else_b),
        1,
        "only nonUniform handle must stay in else_b"
    );
    m.write();
}

#[test]
fn simplify_cfg_preserves_critical_edge_trampoline_into_zero_phi_join() {
    let mut k = kit();
    let (k0, k1) = (k.m.i32(0), k.m.i32(1));
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let cond = k.m.cmp(k.b, pred::NE, raw, k0);
    let (t_tramp, f_work, join) = (k.m.new_block(), k.m.new_block(), k.m.new_block());
    k.m.terminate(k.b, Term::CondBr(cond, t_tramp, f_work));
    k.m.terminate(t_tramp, Term::Br(join));
    k.m.call(f_work, k.writes, vec![k1, raw]);
    k.m.terminate(f_work, Term::Br(join));
    k.m.call(join, k.writes, vec![k0, raw]);
    k.m.terminate(join, Term::Ret);

    k.m.optimise(FOLD | DEAD);
    assert!(
        matches!(k.m.blocks[k.b].term, Some(Term::CondBr(_, t, f)) if t == t_tramp && f == f_work),
        "critical-edge trampoline into multi-predecessor join must be preserved even with zero PHIs"
    );
    assert!(
        k.m.reached()[t_tramp],
        "critical-edge trampoline must remain reachable"
    );
    k.m.write();
}

#[test]
fn exp_of_non_nan_upper_bounded_value_is_proven_finite() {
    // Runs with `finite_reads = false` and `fast_math = 0`:
    // `exp2(-0.0 - FMax(0.0, Log(raw)))` is guaranteed in `[0.0, 1.0]` even if
    // `Log(raw)` is NaN or `-Inf` or `+Inf`!
    let mut m = Module::default();
    let (i32t, f32t, void) = (m.int(32), m.float(), m.void());
    let read_ty = m.func_ty(f32t, vec![i32t]);
    let read_f = m.function("dx.op.bufferLoad.f32", read_ty, Some(Attr::ReadOnly), false);
    let unary_ty = m.func_ty(f32t, vec![i32t, f32t]);
    let unary_f = m.function("dx.op.unary.f32", unary_ty, Some(Attr::ReadNone), false);
    let bin_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);
    let write_ty = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function(
        "dx.op.bufferStore.i32",
        write_ty,
        Some(Attr::NoUnwind),
        false,
    );
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k21, k23, k35, kabs, kinf) = (
        m.i32(0),
        m.i32(21),
        m.i32(23),
        m.i32(35),
        m.i32(0x7FFF_FFFF),
        m.i32(0x7F80_0000),
    );
    let (f0, fn0, f1) = (
        m.f32(0.0f32.to_bits()),
        m.f32((-0.0f32).to_bits()),
        m.f32(1.0f32.to_bits()),
    );

    let raw = m.call(b, read_f, vec![k0]);
    let lg = m.call(b, unary_f, vec![k23, raw]);
    let mip = m.call(b, bin_f, vec![k35, f0, lg]);
    let neg_mip = m.bin(b, Bin::Sub, fn0, mip);
    let scale = m.call(b, unary_f, vec![k21, neg_mip]);
    let bits = m.cast(b, Cast::Bitcast, scale, i32t);
    let abs = m.bin(b, Bin::And, bits, kabs);
    let is_nan = m.cmp(b, pred::IUGT, abs, kinf);
    let gt1 = m.cmp(b, pred::OGT, scale, f1);

    // Negative: `exp2(FMax(0.0, raw))` can overflow to `+Inf`, must NOT fold `> 1.0`.
    let pos = m.call(b, bin_f, vec![k35, f0, raw]);
    let big_exp = m.call(b, unary_f, vec![k21, pos]);
    let big_gt1 = m.cmp(b, pred::OGT, big_exp, f1);

    let z1 = m.cast(b, Cast::ZExt, is_nan, i32t);
    let z2 = m.cast(b, Cast::ZExt, gt1, i32t);
    let z3 = m.cast(b, Cast::ZExt, big_gt1, i32t);
    m.call(b, writes, vec![z1, z2]);
    m.call(b, writes, vec![z3, k0]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let s = stores(&m, b);
    assert_eq!(
        s[0],
        vec![k0, k0],
        "exp2(-FMax(0, log(x))) must be proven finite and <= 1.0"
    );
    assert_ne!(s[1][0], k0, "exp2(FMax(0, x)) can exceed 1.0 and overflow");
    m.write();
}

#[test]
fn legacy_f16_conversions_preserve_bounds_and_overflow() {
    let mut m = Module {
        finite_reads: true,
        ..Module::default()
    };
    let (i32t, i8t, f32t, void) = (m.int(32), m.int(8), m.float(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let res_f32 = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let t_h = m.func_ty(hty, vec![i32t]);
    let h_fn = m.function(
        "dx.op.createHandleFromHeap",
        t_h,
        Some(Attr::ReadNone),
        false,
    );
    let t_lf = m.func_ty(res_f32, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let load_f = m.function("dx.op.rawBufferLoad.f32", t_lf, Some(Attr::ReadOnly), false);
    let t_bf = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", t_bf, Some(Attr::ReadNone), false);
    let f16_to_f32_ty = m.func_ty(f32t, vec![i32t, i32t]);
    let f16_to_f32_fn = m.function(
        "dx.op.legacyF16ToF32",
        f16_to_f32_ty,
        Some(Attr::ReadNone),
        false,
    );
    let f32_to_f16_ty = m.func_ty(i32t, vec![i32t, f32t]);
    let f32_to_f16_fn = m.function(
        "dx.op.legacyF32ToF16",
        f32_to_f16_ty,
        Some(Attr::ReadNone),
        false,
    );
    let w_ty = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", w_ty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k1, k4, k35, k36, k130, k131, k139, k_f16_inf, m1, iu) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(35),
        m.i32(36),
        m.i32(130),
        m.i32(131),
        m.i32(139),
        m.i32(0x7C00),
        m.i8(1),
        m.undef(i32t),
    );
    let (f0, f1, f2, f65504, f100k) = (
        m.f32(0.0f32.to_bits()),
        m.f32(1.0f32.to_bits()),
        m.f32(2.0f32.to_bits()),
        m.f32(65504.0f32.to_bits()),
        m.f32(100_000.0f32.to_bits()),
    );

    // Case A: non-constant f in [1.0, 2.0] bitcast to i32 (e.g. 1.0 -> 0x3F80_0000 -> low16=0x0000 -> 0.0_f16!).
    // floor_in/ceiling_in must NEVER strip Bitcast on legacyF16ToF32's i32 operand.
    let h = m.call(b, h_fn, vec![k0]);
    let rf = m.call(b, load_f, vec![k139, h, k0, iu, m1, k4]);
    let x = m.extract(b, rf, 0);
    let c1 = m.call(b, bin_f, vec![k35, x, f1]);
    let c2 = m.call(b, bin_f, vec![k36, c1, f2]);
    let bc_f = m.cast(b, Cast::Bitcast, c2, i32t);
    let from_bc = m.call(b, f16_to_f32_fn, vec![k131, bc_f]);
    let bc_ge_one = m.cmp(b, pred::OGE, from_bc, f1);
    let bc_is_zero = m.cmp(b, pred::OEQ, from_bc, f0);

    // Case B: legacyF16ToF32(0x7C00) is +Inf (> 65504.0)!
    let from_inf = m.call(b, f16_to_f32_fn, vec![k131, k_f16_inf]);
    let inf_gt_max = m.cmp(b, pred::OGT, from_inf, f65504);

    // Case C: legacyF32ToF16(100_000.0) overflows binary16 to +Inf (> 65504.0)!
    let packed_ovf = m.call(b, f32_to_f16_fn, vec![k130, f100k]);
    let unpacked_ovf = m.call(b, f16_to_f32_fn, vec![k131, packed_ovf]);
    let ovf_gt_max = m.cmp(b, pred::OGT, unpacked_ovf, f65504);

    let z0 = m.cast(b, Cast::ZExt, bc_is_zero, i32t);
    let z1 = m.cast(b, Cast::ZExt, bc_ge_one, i32t);
    let z2 = m.cast(b, Cast::ZExt, inf_gt_max, i32t);
    let z3 = m.cast(b, Cast::ZExt, ovf_gt_max, i32t);
    m.call(b, writes, vec![z0, z1]);
    m.call(b, writes, vec![z2, z3]);
    m.terminate(b, Term::Ret);

    let nf = m.nonfinite();
    assert!(
        m.floor(from_bc, &nf).is_none_or(|lo| lo <= 0.0),
        "floor(legacyF16ToF32(bitcast([1,2]))) must allow 0.0"
    );
    assert!(
        !m.finite_data(from_inf, &nf),
        "legacyF16ToF32(0x7C00) must be nonfinite"
    );
    assert!(
        !m.finite_data(unpacked_ovf, &nf),
        "legacyF16ToF32(legacyF32ToF16(100000)) must be nonfinite"
    );

    m.optimise(ALL);

    let s = stores(&m, b);
    assert_ne!(
        s[0][0], k0,
        "legacyF16ToF32(Bitcast([1,2])) == 0.0 must NOT fold to false"
    );
    assert_ne!(
        s[0][1], k1,
        "legacyF16ToF32(Bitcast([1,2])) >= 1.0 must NOT fold to true"
    );
    assert_ne!(
        s[1][0], k0,
        "legacyF16ToF32(0x7C00) > 65504.0 must NOT fold to false"
    );
    assert_ne!(
        s[1][1], k0,
        "legacyF16ToF32(legacyF32ToF16(100000.0)) > 65504.0 must NOT fold to false"
    );
    m.write();
}

#[test]
fn finite_reads_overflow_does_not_fold_fcmp_or_strip_fptosi_clamp() {
    let mut m = Module {
        finite_reads: true,
        ..Module::default()
    };
    let (i32t, i8t, f32t, f16t, void) = (m.int(32), m.int(8), m.float(), m.half(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let res_f32 = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let res_f16 = m.named_struct("dx.types.ResRet.f16", vec![f16t, f16t, f16t, f16t, i32t]);
    let t_h = m.func_ty(hty, vec![i32t]);
    let h_fn = m.function(
        "dx.op.createHandleFromHeap",
        t_h,
        Some(Attr::ReadNone),
        false,
    );
    let t_lf32 = m.func_ty(res_f32, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let load_f32 = m.function(
        "dx.op.rawBufferLoad.f32",
        t_lf32,
        Some(Attr::ReadOnly),
        false,
    );
    let t_lf16 = m.func_ty(res_f16, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let load_f16 = m.function(
        "dx.op.rawBufferLoad.f16",
        t_lf16,
        Some(Attr::ReadOnly),
        false,
    );
    let t_uf = m.func_ty(f32t, vec![i32t, f32t]);
    let unary_f = m.function("dx.op.unary.f32", t_uf, Some(Attr::ReadNone), false);
    let t_bf = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", t_bf, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k1, k4, k13, k35, k36, k139, m1, iu) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(13),
        m.i32(35),
        m.i32(36),
        m.i32(139),
        m.i8(1),
        m.undef(i32t),
    );
    let (fs_lo, fs_hi, f65504) = (
        m.f32((-2_147_483_648.0f32).to_bits()),
        m.f32(2_147_483_520.0f32.to_bits()),
        m.f32(65504.0f32.to_bits()),
    );
    let h = m.call(b, h_fn, vec![k0]);
    let rf = m.call(b, load_f32, vec![k139, h, k0, iu, m1, k4]);
    let x = m.extract(b, rf, 0);
    // Finite x = 1e20 -> x * x overflows to +Inf -> sin(+Inf) = NaN!
    let sq = m.bin(b, Bin::Mul, x, x);
    let s = m.call(b, unary_f, vec![k13, sq]);
    let s_eq_s = m.cmp(b, pred::OEQ, s, s);
    let c1 = m.call(b, bin_f, vec![k35, s, fs_lo]);
    let c2 = m.call(b, bin_f, vec![k36, c1, fs_hi]);
    let si = m.cast(b, Cast::FpToSi, c2, i32t);

    // Finite half loads 50000 + 50000 overflow to +Inf_f16 -> fpext is +Inf_f32 (> 65504.0)!
    let rh = m.call(b, load_f16, vec![k139, h, k4, iu, m1, k4]);
    let h0 = m.extract(b, rh, 0);
    let h1 = m.extract(b, rh, 1);
    let hsum = m.bin(b, Bin::Add, h0, h1);
    let fext = m.cast(b, Cast::FpExt, hsum, f32t);
    let h_gt_max = m.cmp(b, pred::OGT, fext, f65504);

    let zs = m.cast(b, Cast::ZExt, s_eq_s, i32t);
    let zh = m.cast(b, Cast::ZExt, h_gt_max, i32t);
    m.call(b, writes, vec![zs, si]);
    m.call(b, writes, vec![zh, k0]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let st = stores(&m, b);
    assert_ne!(
        st[0][0], k1,
        "sin(x*x) == sin(x*x) must NOT fold to true when x*x can overflow to +Inf"
    );
    assert_ne!(
        st[1][0], k0,
        "fpext(h0 + h1) > 65504.0 must NOT fold to false when half add can overflow"
    );
    let has_clamp = m.blocks[b].body.iter().any(|&i| {
        matches!(&m.insts[i as usize].op, Op::Call(_, args) if args.first().and_then(|v| m.int_k(*v)).is_some_and(|(_, c)| c == 35 || c == 36))
    });
    assert!(
        has_clamp,
        "FMax/FMin clamp before FpToSi(sin(x*x)) must NOT be stripped"
    );
    m.write();
}

#[test]
fn fmad_interval_accounts_for_unfused_rounding_and_overflow() {
    let mut m = Module::default();
    let (i32t, f32t, void) = (m.int(32), m.float(), m.void());
    let t_tf = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
    let tert_f = m.function("dx.op.tertiary.f32", t_tf, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k1, k46) = (m.i32(0), m.i32(1), m.i32(46));
    let f0 = m.f32(0.0f32.to_bits());
    // Unfused FMad((1+2^-23), (1+2^-23), -(1+2^-22)) == 0.0 (whereas fused fma == +2^-46).
    let a = m.f32((1.0f32 + f32::EPSILON).to_bits());
    let c = m.f32((-(1.0f32 + 2.0 * f32::EPSILON)).to_bits());
    let mad_round = m.call(b, tert_f, vec![k46, a, a, c]);
    let gt0 = m.cmp(b, pred::OGT, mad_round, f0);
    let eq0 = m.cmp(b, pred::OEQ, mad_round, f0);

    // Unfused FMad(2^64, 2^64, -2^127) overflows 2^64*2^64 to +Inf -> +Inf!
    let p64 = m.f32((2.0f32.powi(64)).to_bits());
    let neg_p127 = m.f32((-2.0f32.powi(127)).to_bits());
    let pos_p127 = m.f32((2.0f32.powi(127)).to_bits());
    let mad_ovf = m.call(b, tert_f, vec![k46, p64, p64, neg_p127]);
    let le_p127 = m.cmp(b, pred::OLE, mad_ovf, pos_p127);

    let z0 = m.cast(b, Cast::ZExt, gt0, i32t);
    let z1 = m.cast(b, Cast::ZExt, eq0, i32t);
    let z2 = m.cast(b, Cast::ZExt, le_p127, i32t);
    m.call(b, writes, vec![z0, z1]);
    m.call(b, writes, vec![z2, k0]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let st = stores(&m, b);
    assert_ne!(
        st[0][0], k1,
        "FMad((1+eps),(1+eps),-(1+2eps)) > 0 must NOT fold to true (unfused == 0)"
    );
    assert_ne!(
        st[0][1], k0,
        "FMad((1+eps),(1+eps),-(1+2eps)) == 0 must NOT fold to false (unfused == 0)"
    );
    assert_ne!(
        st[1][0], k1,
        "FMad(2^64, 2^64, -2^127) <= 2^127 must NOT fold to true (unfused == +Inf)"
    );
    m.write();
}

#[test]
fn transcendental_bounds_respect_hardware_ulp_and_type() {
    let mut m = Module {
        finite_reads: true,
        ..Module::default()
    };
    let (i32t, i8t, f32t, f16t, void) = (m.int(32), m.int(8), m.float(), m.half(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let res_f32 = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let t_h = m.func_ty(hty, vec![i32t]);
    let h_fn = m.function(
        "dx.op.createHandleFromHeap",
        t_h,
        Some(Attr::ReadNone),
        false,
    );
    let t_lf = m.func_ty(res_f32, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let load_f = m.function("dx.op.rawBufferLoad.f32", t_lf, Some(Attr::ReadOnly), false);
    let t_uf = m.func_ty(f32t, vec![i32t, f32t]);
    let unary_f = m.function("dx.op.unary.f32", t_uf, Some(Attr::ReadNone), false);
    let t_bf = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", t_bf, Some(Attr::ReadNone), false);
    let t_uh = m.func_ty(f16t, vec![i32t, f16t]);
    let unary_h = m.function("dx.op.unary.f16", t_uh, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k1, k4, k21, k23, k25, k35, k36, k139, m1, iu) = (
        m.i32(0),
        m.i32(1),
        m.i32(4),
        m.i32(21),
        m.i32(23),
        m.i32(25),
        m.i32(35),
        m.i32(36),
        m.i32(139),
        m.i8(1),
        m.undef(i32t),
    );
    let h = m.call(b, h_fn, vec![k0]);
    let rf = m.call(b, load_f, vec![k139, h, k0, iu, m1, k4]);
    let raw = m.extract(b, rf, 0);
    let f05 = m.f32(0.5f32.to_bits());
    let f01 = m.f32(0.1f32.to_bits());
    let exact_ceil_sqrt2 = m.f32(f64_to_f32_ceil(2.0f64.powf(0.5)).unwrap().to_bits());
    let x_le_half = m.call(b, bin_f, vec![k36, raw, f05]);
    let exp_half = m.call(b, unary_f, vec![k21, x_le_half]);
    let exp_le_exact = m.cmp(b, pred::OLE, exp_half, exact_ceil_sqrt2);

    // Log2(3.0) exact is 1.584962500721... > 3.0f32.log2() (1.5849625).
    // Rsqrt(3.0) exact is 0.577350269189... > 1.0f32 / 3.0f32.sqrt() (0.57735026).
    // Exp2(0.1) exact is 1.071773462536... < 2.0f32.powf(0.1) (1.0717735).
    let (f1, f3) = (m.f32(1.0f32.to_bits()), m.f32(3.0f32.to_bits()));
    let c_lo = m.call(b, bin_f, vec![k35, raw, f1]);
    let c_hi = m.call(b, bin_f, vec![k36, c_lo, f3]);
    let lg = m.call(b, unary_f, vec![k23, c_hi]);
    let ge3 = m.call(b, bin_f, vec![k35, raw, f3]);
    let rsq_3 = m.call(b, unary_f, vec![k25, ge3]);
    let ge01 = m.call(b, bin_f, vec![k35, raw, f01]);
    let cl01_1 = m.call(b, bin_f, vec![k36, ge01, f1]);
    let exp_lo = m.call(b, unary_f, vec![k21, cl01_1]);

    // Half Exp(20.0_f16) overflows f16 to +Inf!
    let h20 = m.f16(0x4D00); // 20.0 in IEEE binary16
    let h_exp = m.call(b, unary_h, vec![k21, h20]);
    let h_ext = m.cast(b, Cast::FpExt, h_exp, f32t);
    let h_bits = m.cast(b, Cast::Bitcast, h_ext, i32t);

    let z0 = m.cast(b, Cast::ZExt, exp_le_exact, i32t);
    let lg_bits = m.cast(b, Cast::Bitcast, lg, i32t);
    let rsq_bits = m.cast(b, Cast::Bitcast, rsq_3, i32t);
    let elo_bits = m.cast(b, Cast::Bitcast, exp_lo, i32t);
    m.call(b, writes, vec![z0, lg_bits]);
    m.call(b, writes, vec![rsq_bits, elo_bits]);
    m.call(b, writes, vec![h_bits, k0]);
    m.terminate(b, Term::Ret);

    let nf = m.nonfinite();
    let lg_hi = m
        .ceiling(lg, &nf)
        .expect("bounded log2 should have ceiling");
    assert!(
        f64::from(lg_hi) > 3.0f64.log2(),
        "ceiling(log2([1, 3]))={lg_hi} must exceed exact log2(3)"
    );
    let rsq_hi = m
        .ceiling(rsq_3, &nf)
        .expect("bounded rsqrt should have ceiling");
    assert!(
        f64::from(rsq_hi) > 1.0 / 3.0f64.sqrt(),
        "ceiling(rsqrt(>=3))={rsq_hi} must exceed exact 1/sqrt(3)"
    );
    let elo = m
        .floor(exp_lo, &nf)
        .expect("bounded exp2 should have floor");
    assert!(
        f64::from(elo) < 2.0f64.powf(0.1),
        "floor(exp2([0.1,1]))={elo} must be below exact 2^0.1"
    );
    assert!(
        !m.finite_data(h_exp, &nf),
        "Exp.f16(20.0) overflows half and must be nonfinite"
    );

    m.optimise(ALL);
    let st = stores(&m, b);
    assert_ne!(
        st[0][0], k1,
        "exp2(<= 0.5) <= f64_to_f32_ceil(2^0.5) must allow GPU 3-ULP error"
    );
    m.write();
}

#[test]
fn fptosi_i64_boundary_rejects_2_pow_63_overflow() {
    let mut m = Module::default();
    let (i32t, i64t, f32t, void) = (m.int(32), m.int(64), m.float(), m.void());
    let t_rf = m.func_ty(f32t, vec![i32t]);
    let read_f = m.function("dx.op.bufferLoad.f32", t_rf, Some(Attr::ReadOnly), false);
    let t_bf = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", t_bf, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k1, k35, k36) = (m.i32(0), m.i32(1), m.i32(35), m.i32(36));
    let f0 = m.f32(0.0f32.to_bits());
    let f2p63 = m.f32((2.0f32.powi(63)).to_bits()); // i64::MAX + 1 -> UB for fptosi to i64!
    let i64_sign = m.int_const(i64t, i64::MIN);

    let raw = m.call(b, read_f, vec![k0]);
    let c1 = m.call(b, bin_f, vec![k35, raw, f0]);
    let c2 = m.call(b, bin_f, vec![k36, c1, f2p63]);
    let s64 = m.cast(b, Cast::FpToSi, c2, i64t);
    let lt_sign = m.cmp(b, pred::IULT, s64, i64_sign);
    let z = m.cast(b, Cast::ZExt, lt_sign, i32t);
    m.call(b, writes, vec![z, k0]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let st = stores(&m, b);
    assert_ne!(
        st[0][0], k1,
        "fptosi([0, 2^63]) < 2^63 must NOT fold (2^63 overflows i64::MAX)"
    );
    m.write();
}

#[test]
fn hoist_heap_handles_skips_clamped_wave_getdimensions_and_non_umin() {
    let mut m = Module::default();
    let (i1t, i8t, i32t, void) = (m.int(1), m.int(8), m.int(32), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let dims_ty = m.named_struct("dx.types.Dimensions", vec![i32t, i32t, i32t, i32t]);
    let t_li = m.func_ty(i32t, vec![i32t]);
    let load_in = m.function("dx.op.loadInput.i32", t_li, Some(Attr::ReadNone), false);
    let t_f40 = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let fake_40 = m.function(
        "dx.op.loadInput.i32.extra",
        t_f40,
        Some(Attr::ReadNone),
        false,
    );
    let t_wv = m.func_ty(i32t, vec![i32t, i32t]);
    let wave_fn = m.function(
        "dx.op.waveReadLaneFirst.i32",
        t_wv,
        Some(Attr::NoUnwind),
        false,
    );
    let t_bi = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let bin_i = m.function("dx.op.binary.i32", t_bi, Some(Attr::ReadNone), false);
    let t_ch = m.func_ty(hty, vec![i32t, i32t, i1t, i1t]);
    let ch_fn = m.function(
        "dx.op.createHandleFromHeap",
        t_ch,
        Some(Attr::ReadNone),
        false,
    );
    let t_ann = m.func_ty(hty, vec![i32t, hty, props_ty]);
    let ann_fn = m.function("dx.op.annotateHandle", t_ann, Some(Attr::ReadNone), false);
    let res_i32 = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);
    let raw_ty = m.func_ty(res_i32, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let raw_fn = m.function(
        "dx.op.rawBufferLoad.i32",
        raw_ty,
        Some(Attr::ReadOnly),
        false,
    );
    let t_gd = m.func_ty(dims_ty, vec![i32t, hty, i32t]);
    let gdim_fn = m.function("dx.op.getDimensions", t_gd, Some(Attr::ReadOnly), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);

    let (entry, then_b, else_b, join_b) =
        (m.new_block(), m.new_block(), m.new_block(), m.new_block());
    let (k0, k1, k2, k4, k11, k40, k72, k118, k139, k216, k218, klim, m1, iu) = (
        m.i32(0),
        m.i32(1),
        m.i32(2),
        m.i32(4),
        m.i32(11),
        m.i32(40),
        m.i32(72),
        m.i32(118),
        m.i32(139),
        m.i32(216),
        m.i32(218),
        m.i32(2_097_151),
        m.i8(1),
        m.undef(i32t),
    );
    let bfalse = m.bool(false);
    let props = m.aggregate(props_ty, &[k11, k0]);

    let base = m.call(entry, load_in, vec![k0]);
    let other = m.call(entry, load_in, vec![k1]);
    let flag = m.call(entry, load_in, vec![k2]);
    let w_idx = m.call(entry, wave_fn, vec![k118, base]);
    let cond = m.cmp(entry, pred::NE, flag, k0);
    m.terminate(entry, Term::CondBr(cond, then_b, else_b));

    // Case A: UMin(waveReadLaneFirst(base), klim) feeding rawBufferLoad -> MUST NOT hoist (wave leaf!).
    let cl_t = m.call(then_b, bin_i, vec![k40, w_idx, klim]);
    let h_t = m.call(then_b, ch_fn, vec![k218, cl_t, bfalse, bfalse]);
    let ah_t = m.call(then_b, ann_fn, vec![k216, h_t, props]);
    let r_t = m.call(then_b, raw_fn, vec![k139, ah_t, k0, iu, m1, k4]);
    let w_t = m.extract(then_b, r_t, 0);
    // Case B: Non-binary function with arg0 == 40 and swapped args (base, other) vs (other, base) -> MUST NOT merge!
    let f_t = m.call(then_b, fake_40, vec![k40, base, other]);
    let hf_t = m.call(then_b, ch_fn, vec![k218, f_t, bfalse, bfalse]);
    let ahf_t = m.call(then_b, ann_fn, vec![k216, hf_t, props]);
    let rf_t = m.call(then_b, raw_fn, vec![k139, ahf_t, k0, iu, m1, k4]);
    let wf_t = m.extract(then_b, rf_t, 0);
    // Case C: Plain uniform handle feeding getDimensions -> MUST NOT hoist (amdxc64 workaround!).
    let hg_t = m.call(then_b, ch_fn, vec![k218, base, bfalse, bfalse]);
    let ahg_t = m.call(then_b, ann_fn, vec![k216, hg_t, props]);
    let dg_t = m.call(then_b, gdim_fn, vec![k72, ahg_t, k0]);
    let wg_t = m.extract(then_b, dg_t, 0);
    m.terminate(then_b, Term::Br(join_b));

    let cl_e = m.call(else_b, bin_i, vec![k40, w_idx, klim]);
    let h_e = m.call(else_b, ch_fn, vec![k218, cl_e, bfalse, bfalse]);
    let ah_e = m.call(else_b, ann_fn, vec![k216, h_e, props]);
    let r_e = m.call(else_b, raw_fn, vec![k139, ah_e, k0, iu, m1, k4]);
    let w_e = m.extract(else_b, r_e, 0);
    let f_e = m.call(else_b, fake_40, vec![k40, other, base]);
    let hf_e = m.call(else_b, ch_fn, vec![k218, f_e, bfalse, bfalse]);
    let ahf_e = m.call(else_b, ann_fn, vec![k216, hf_e, props]);
    let rf_e = m.call(else_b, raw_fn, vec![k139, ahf_e, k0, iu, m1, k4]);
    let wf_e = m.extract(else_b, rf_e, 0);
    let hg_e = m.call(else_b, ch_fn, vec![k218, base, bfalse, bfalse]);
    let ahg_e = m.call(else_b, ann_fn, vec![k216, hg_e, props]);
    let dg_e = m.call(else_b, gdim_fn, vec![k72, ahg_e, k0]);
    let wg_e = m.extract(else_b, dg_e, 0);
    m.terminate(else_b, Term::Br(join_b));

    let p1 = m.phi(join_b, i32t);
    m.set_phi(p1, vec![(w_t, then_b), (w_e, else_b)]);
    let p2 = m.phi(join_b, i32t);
    m.set_phi(p2, vec![(wf_t, then_b), (wf_e, else_b)]);
    let p3 = m.phi(join_b, i32t);
    m.set_phi(p3, vec![(wg_t, then_b), (wg_e, else_b)]);
    m.call(join_b, writes, vec![p1, p2]);
    m.call(join_b, writes, vec![p3, k0]);
    m.terminate(join_b, Term::Ret);
    m.optimise(ALL);

    let count_ch = |blk: usize| {
        m.blocks[blk]
            .body
            .iter()
            .filter(|&&i| {
                matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap")
            })
            .count()
    };
    assert_eq!(
        count_ch(entry),
        0,
        "clamped waveReadLaneFirst, non-UMin, and getDimensions handles must NOT hoist into entry"
    );
    m.write();
}

#[test]
fn non_nan_one_sided_bounds_compose_exact_interval() {
    let mut m = Module::default();
    let (i32t, f32t, void) = (m.int(32), m.float(), m.void());
    let t_rf = m.func_ty(f32t, vec![i32t]);
    let read_f = m.function("dx.op.bufferLoad.f32", t_rf, Some(Attr::ReadOnly), false);
    let t_bf = m.func_ty(f32t, vec![i32t, f32t, f32t]);
    let bin_f = m.function("dx.op.binary.f32", t_bf, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k1, k35, k36) = (m.i32(0), m.i32(1), m.i32(35), m.i32(36));
    let (f0, f1, f10) = (
        m.f32(0.0f32.to_bits()),
        m.f32(1.0f32.to_bits()),
        m.f32(10.0f32.to_bits()),
    );
    // `FMin(FMax(raw, 0.0) + 1.0, 10.0)` is proven finite in `[1.0, 10.0]` for ALL IEEE inputs.
    let raw = m.call(b, read_f, vec![k0]);
    let ge0 = m.call(b, bin_f, vec![k35, raw, f0]);
    let plus1 = m.bin(b, Bin::Add, ge0, f1);
    let clamped = m.call(b, bin_f, vec![k36, plus1, f10]);
    let ge1 = m.cmp(b, pred::OGE, clamped, f1);
    let le10 = m.cmp(b, pred::OLE, clamped, f10);
    let z1 = m.cast(b, Cast::ZExt, ge1, i32t);
    let z2 = m.cast(b, Cast::ZExt, le10, i32t);
    m.call(b, writes, vec![z1, z2]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);

    let st = stores(&m, b);
    assert_eq!(
        st[0],
        vec![k1, k1],
        "composed non-NaN bounds must prove [1.0, 10.0]"
    );
    m.write();
}

#[test]
fn log2_zero_and_subnormal_div_stay_nonfinite() {
    let mut m = Module {
        finite_reads: true,
        ..Module::default()
    };
    let (i32t, i8t, f32t, void) = (m.int(32), m.int(8), m.float(), m.void());
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let res_f32 = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let t_h = m.func_ty(hty, vec![i32t]);
    let h_fn = m.function(
        "dx.op.createHandleFromHeap",
        t_h,
        Some(Attr::ReadNone),
        false,
    );
    let t_lf = m.func_ty(res_f32, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let load_f = m.function("dx.op.rawBufferLoad.f32", t_lf, Some(Attr::ReadOnly), false);
    let t_uf = m.func_ty(f32t, vec![i32t, f32t]);
    let unary_f = m.function("dx.op.unary.f32", t_uf, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k4, k7, k23, k24, k25, k139, m1, iu) = (
        m.i32(0),
        m.i32(4),
        m.i32(7),
        m.i32(23),
        m.i32(24),
        m.i32(25),
        m.i32(139),
        m.i8(1),
        m.undef(i32t),
    );
    let (kabs, kinf) = (m.i32(0x7FFF_FFFF), m.i32(0x7F80_0000));
    let (f1, fsub) = (m.f32(1.0f32.to_bits()), m.f32(1));

    let h = m.call(b, h_fn, vec![k0]);
    let r0 = m.call(b, load_f, vec![k139, h, k0, iu, m1, k4]);
    let raw1 = m.extract(b, r0, 0);
    let raw2 = m.extract(b, r0, 1);
    let s1 = m.call(b, unary_f, vec![k7, raw1]);
    let s2 = m.call(b, unary_f, vec![k7, raw2]);
    // Case A: log2(sat(raw1)) can be -Inf; (-Inf) * 0.0 = NaN -> 1 / (prod - 1) = NaN.
    let lg = m.call(b, unary_f, vec![k23, s1]);
    let prod = m.bin(b, Bin::Mul, lg, s2);
    let den = m.bin(b, Bin::Sub, prod, f1);
    let q_nan = m.bin(b, Bin::SDiv, f1, den);

    // Case B: 1.0 - log2(sat(raw1)) can be +Inf; (+Inf) * 0.0 = NaN -> sqrt(NaN) = NaN,
    // and rsqrt(+Inf) = 0.0 -> 1.0 / rsqrt(+Inf) = +Inf.
    let pos_inf = m.bin(b, Bin::Sub, f1, lg);
    let inf_zero = m.bin(b, Bin::Mul, pos_inf, s2);
    let sq_nan = m.call(b, unary_f, vec![k24, inf_zero]);
    let rsq_inf = m.call(b, unary_f, vec![k25, pos_inf]);
    let inv_rsq = m.bin(b, Bin::SDiv, f1, rsq_inf);

    // Case C: division by positive subnormal flushes divisor to 0 under FTZ.
    let q_sub = m.bin(b, Bin::SDiv, s1, fsub);
    let sq_sub = m.call(b, unary_f, vec![k24, q_sub]);

    let make_is_nan = |m: &mut Module, val: V| {
        let bits = m.cast(b, Cast::Bitcast, val, i32t);
        let abs = m.bin(b, Bin::And, bits, kabs);
        let cmp = m.cmp(b, pred::IUGT, abs, kinf);
        m.cast(b, Cast::ZExt, cmp, i32t)
    };
    let n1 = make_is_nan(&mut m, q_nan);
    let n2 = make_is_nan(&mut m, sq_nan);
    let n3 = make_is_nan(&mut m, inv_rsq);
    let n4 = make_is_nan(&mut m, sq_sub);
    m.call(b, writes, vec![n1, n2]);
    m.call(b, writes, vec![n3, n4]);
    m.terminate(b, Term::Ret);

    let nf = m.nonfinite();
    assert!(
        !m.finite_data(q_nan, &nf),
        "1 / (log2(sat)*sat - 1) can be NaN"
    );
    assert!(
        !m.finite_data(sq_nan, &nf),
        "sqrt((1 - log2(sat))*sat) can be NaN"
    );
    assert!(
        !m.finite_data(inv_rsq, &nf),
        "1 / rsqrt(1 - log2(sat)) can be +Inf"
    );
    assert!(
        m.floor(q_sub, &nf).is_none(),
        "sat / subnormal can flush to /0 under FTZ"
    );
    assert!(
        !m.finite_data(sq_sub, &nf),
        "sqrt(sat / subnormal) can be nonfinite under FTZ"
    );

    m.optimise(ALL);
    let cmps = m.blocks[b]
        .body
        .iter()
        .filter(|&&i| matches!(m.insts[i as usize].op, Op::Cmp(pred::IUGT, _, _)))
        .count();
    assert_eq!(cmps, 4, "all four nonfinite is_nan_f32 checks must remain");
    m.write();
}

#[test]
fn is_nan_preserved_through_bitcast_select_lshr_and_f32_trunc() {
    let mut m = Module {
        finite_reads: true,
        ..Module::default()
    };
    let (i32t, i16t, i8t, f32t, f16t, void) = (
        m.int(32),
        m.int(16),
        m.int(8),
        m.float(),
        m.half(),
        m.void(),
    );
    let p_i8 = m.ptr(i8t);
    let hty = m.named_struct("dx.types.Handle", vec![p_i8]);
    let res_f32 = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let t_h = m.func_ty(hty, vec![i32t]);
    let h_fn = m.function(
        "dx.op.createHandleFromHeap",
        t_h,
        Some(Attr::ReadNone),
        false,
    );
    let t_lf = m.func_ty(res_f32, vec![i32t, hty, i32t, i32t, i8t, i32t]);
    let load_f = m.function("dx.op.rawBufferLoad.f32", t_lf, Some(Attr::ReadOnly), false);
    let t_ri = m.func_ty(i32t, vec![i32t]);
    let load_i = m.function("dx.op.loadInput.i32", t_ri, Some(Attr::ReadNone), false);
    let t_cvt = m.func_ty(i32t, vec![i32t, f32t]);
    let cvt_f16 = m.function("dx.op.legacyF32ToF16", t_cvt, Some(Attr::ReadNone), false);
    let t_w = m.func_ty(void, vec![i32t, i32t]);
    let writes = m.function("dx.op.bufferStore.i32", t_w, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();

    let (k0, k4, k16, k130, k139, m1, iu) = (
        m.i32(0),
        m.i32(4),
        m.i32(16),
        m.i32(130),
        m.i32(139),
        m.i8(1),
        m.undef(i32t),
    );
    let (kabs32, kinf32, knan32) = (m.i32(0x7FFF_FFFF), m.i32(0x7F80_0000), m.i32(0x7FC0_0000));
    let (kabs16, kinf16) = (m.int_const(i16t, 0x7FFF), m.int_const(i16t, 0x7C00));
    let t_f16_to_f32 = m.func_ty(f32t, vec![i32t, i32t]);
    let f16_to_f32 = m.function(
        "dx.op.legacyF16ToF32",
        t_f16_to_f32,
        Some(Attr::ReadNone),
        false,
    );
    let k131 = m.i32(131);

    let h = m.call(b, h_fn, vec![k0]);
    let r0 = m.call(b, load_f, vec![k139, h, k0, iu, m1, k4]);
    let f0 = m.extract(b, r0, 0);
    let f1 = m.extract(b, r0, 1);
    let raw_i = m.call(b, load_i, vec![k0]);
    let cond = m.cmp(b, pred::NE, raw_i, k0);

    // Case A: LShr(bitcast(f0 / f1, i32), 16) can be 0x7FC0 (f16 NaN).
    let div = m.bin(b, Bin::SDiv, f0, f1);
    let div_i = m.cast(b, Cast::Bitcast, div, i32t);
    let div_hi = m.bin(b, Bin::LShr, div_i, k16);
    let div_t16 = m.cast(b, Cast::Trunc, div_hi, i16t);
    let div_h16 = m.cast(b, Cast::Bitcast, div_t16, f16t);
    let div_b16 = m.cast(b, Cast::Bitcast, div_h16, i16t);
    let a_abs = m.bin(b, Bin::And, div_b16, kabs16);
    let a_nan = m.cmp(b, pred::IUGT, a_abs, kinf16);

    // Case B: Select(cond, bitcast(raw_i + 0x7FC0_0000, f32), f0) can be qNaN.
    let int_pat = m.bin(b, Bin::Add, raw_i, knan32);
    let pat_f = m.cast(b, Cast::Bitcast, int_pat, f32t);
    let sel_f = m.select(b, cond, pat_f, f0);
    let sel_i = m.cast(b, Cast::Bitcast, sel_f, i32t);
    let b_abs = m.bin(b, Bin::And, sel_i, kabs32);
    let b_nan = m.cmp(b, pred::IUGT, b_abs, kinf32);

    // Case C: Low 16 mantissa bits of a computed finite f32 (e.g. 0x3F80_7FC0) can be f16 NaN.
    let sum = m.bin(b, Bin::Add, f0, f1);
    let sum_i = m.cast(b, Cast::Bitcast, sum, i32t);
    let sum_lo16 = m.cast(b, Cast::Trunc, sum_i, i16t);
    let sum_h16 = m.cast(b, Cast::Bitcast, sum_lo16, f16t);
    let sum_b16 = m.cast(b, Cast::Bitcast, sum_h16, i16t);
    let c_abs = m.bin(b, Bin::And, sum_b16, kabs16);
    let c_nan = m.cmp(b, pred::IUGT, c_abs, kinf16);

    // Case D: Packed upper f16 from nonfinite legacyF32ToF16(div) shifted left by 16 then unpacked
    // and widened via legacyF16ToF32 must stay nonfinite and keep its is_nan_f32 check.
    let pk_good = m.call(b, cvt_f16, vec![k130, f0]);
    let pk_bad = m.call(b, cvt_f16, vec![k130, div]);
    let sh_bad = m.bin(b, Bin::Shl, pk_bad, k16);
    let packed = m.bin(b, Bin::Or, pk_good, sh_bad);
    let unpk_hi = m.bin(b, Bin::LShr, packed, k16);
    let d_f32 = m.call(b, f16_to_f32, vec![k131, unpk_hi]);
    let d_bits = m.cast(b, Cast::Bitcast, d_f32, i32t);
    let d_abs = m.bin(b, Bin::And, d_bits, kabs32);
    let d_nan = m.cmp(b, pred::IUGT, d_abs, kinf32);

    let za = m.cast(b, Cast::ZExt, a_nan, i32t);
    let zb = m.cast(b, Cast::ZExt, b_nan, i32t);
    let zc = m.cast(b, Cast::ZExt, c_nan, i32t);
    let zd = m.cast(b, Cast::ZExt, d_nan, i32t);
    m.call(b, writes, vec![za, zb]);
    m.call(b, writes, vec![zc, zd]);
    m.terminate(b, Term::Ret);

    let nf = m.nonfinite();
    assert!(
        !m.finite_data(unpk_hi, &nf) && !m.finite_data(d_f32, &nf),
        "Shl/LShr pack/unpack of nonfinite legacyF32ToF16 must stay nonfinite"
    );

    m.optimise(ALL);
    let cmps = m.blocks[b]
        .body
        .iter()
        .filter(|&&i| matches!(m.insts[i as usize].op, Op::Cmp(pred::IUGT, _, _)))
        .count();
    assert_eq!(
        cmps, 4,
        "all four unsafe is_nan_f32/is_nan_f16 checks must remain"
    );
    m.write();
}

#[test]
fn f64_to_f32_rounding_helpers_handle_signed_zero_subnormals_and_bounds() {
    let pos_sub = f32::from_bits(1);
    let neg_sub = f32::from_bits(0x8000_0001);

    // `-0.0` and `+0.0` canonicalize to `+0.0` in both helpers.
    for z in [-0.0f64, 0.0f64] {
        assert_eq!(f64_to_f32_floor(z).unwrap().to_bits(), 0);
        assert_eq!(f64_to_f32_ceil(z).unwrap().to_bits(), 0);
    }
    // Positive subnormals flush down to `+0.0` in floor, stay > 0 in ceil.
    assert_eq!(f64_to_f32_floor(f64::from(pos_sub)).unwrap().to_bits(), 0);
    assert_eq!(f64_to_f32_ceil(f64::from(pos_sub)).unwrap(), pos_sub);
    // Negative subnormals stay < 0 in floor, flush up to `+0.0` in ceil.
    assert_eq!(f64_to_f32_floor(f64::from(neg_sub)).unwrap(), neg_sub);
    assert_eq!(f64_to_f32_ceil(f64::from(neg_sub)).unwrap().to_bits(), 0);
    // Smallest normal boundaries stay exact.
    assert_eq!(
        f64_to_f32_floor(f64::from(f32::MIN_POSITIVE)),
        Some(f32::MIN_POSITIVE)
    );
    assert_eq!(
        f64_to_f32_ceil(f64::from(-f32::MIN_POSITIVE)),
        Some(-f32::MIN_POSITIVE)
    );
    // Extreme finite bounds and out-of-range / non-finite values.
    assert_eq!(f64_to_f32_floor(f64::from(f32::MAX)), Some(f32::MAX));
    assert_eq!(f64_to_f32_ceil(f64::from(f32::MAX)), Some(f32::MAX));
    assert_eq!(f64_to_f32_floor(f64::from(f32::MIN)), Some(f32::MIN));
    assert_eq!(f64_to_f32_ceil(f64::from(f32::MIN)), Some(f32::MIN));
    for bad in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from(f32::MAX) * 1.0001,
        f64::from(f32::MIN) * 1.0001,
    ] {
        assert_eq!(f64_to_f32_floor(bad), None);
        assert_eq!(f64_to_f32_ceil(bad), None);
    }
    // `pad_ulp_down` / `pad_ulp_up` FTZ safety and overflow.
    assert_eq!(pad_ulp_down(f32::MIN_POSITIVE, 1, true), Some(0.0));
    assert_eq!(pad_ulp_up(-f32::MIN_POSITIVE, 1), Some(0.0));
    assert_eq!(pad_ulp_up(f32::MAX, 1), None);
    assert_eq!(pad_ulp_down(f32::MIN, 1, false), None);
}

#[test]
fn simplify_cfg_collapses_already_pred_trampoline_into_unconditional_br() {
    let mut k = kit();
    let (k0, k1) = (k.m.i32(0), k.m.i32(1));
    let raw = k.m.call(k.b, k.reads, vec![k0, k1]);
    let cond = k.m.cmp(k.b, pred::NE, raw, k0);
    let (tramp, join) = (k.m.new_block(), k.m.new_block());
    // `CondBr(cond, tramp, join)` where `tramp -> join`: `join` has 2 preds,
    // yet collapsing `CondBr -> Br(join)` eliminates the branch entirely!
    k.m.terminate(k.b, Term::CondBr(cond, tramp, join));
    k.m.terminate(tramp, Term::Br(join));
    k.m.call(join, k.writes, vec![k0, raw]);
    k.m.terminate(join, Term::Ret);

    k.m.optimise(FOLD | DEAD);
    assert!(
        matches!(k.m.blocks[k.b].term, Some(Term::Ret)),
        "CondBr(c, tramp, join) -> Br(join) -> merged straight into entry Ret"
    );
    assert!(!k.m.reached()[tramp], "trampoline must be eliminated");
    k.m.write();
}
