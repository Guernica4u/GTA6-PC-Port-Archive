//! The rewrites of `emit::cost` on the host: each program is translated with
//! every rewrite off, with one on, and with all on, then run with the same
//! inputs (denormals, zeros of both signs, NaNs, infinities and ordinary
//! numbers in every operand) on the card and on WARP; every translation must
//! store the same bits. The rewrites must also have work in the programs
//! here: they write fewer instructions (by the census, `emit::census`). From
//! Darner's `valu_tests/cost_checks.rs`; the median between +0 and a constant
//! is checked against the console's median instead (the general form leaves
//! `x = -0` to the host there).

use super::*;
use crate::emit::census::{self, Census, KINDS};
use crate::emit::cost::{self, Rewrite};

const NONZERO: u32 = Rewrite::MinMaxNonzero as u32;
const CLAMP: u32 = Rewrite::Med3Clamp as u32;

/// `body` translated with exactly the rewrites of `set` on, and the counts
/// of what was written.
fn built(set: u32, body: &[u32]) -> (HostShader, Census) {
    cost::with(set, || {
        census::counting(|| {
            let shader = build_valu_cs(body);
            let counts = census::take(&shader.dxil).expect("the module was counted");
            (shader, counts)
        })
    })
}

fn count(c: &Census, kind: &str) -> u32 {
    c.counts[KINDS.iter().position(|k| *k == kind).expect("a kind")]
}

/// What `shader` stores for each case, on each host.
fn stored(shader: &HostShader, cases: &[[u32; 4]]) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    run_cases(shader, cases, |backend, i, _, got| out.push((format!("{backend} case {i}"), got)));
    out
}

/// Floats of every kind: zeros of both signs, the denormals at the ends of
/// their range, the smallest and largest normals, NaNs of both signs and
/// quiet or not, infinities, and ordinary numbers either side of 0 and 1.
const FLOATS: [u32; 20] = [
    0x0000_0000, // +0
    0x8000_0000, // -0
    0x0000_0001, // the smallest denormal
    0x8000_0001,
    0x007F_FFFF, // the largest denormal
    0x807F_FFFF,
    0x0080_0000, // the smallest normal
    0x3F80_0000, // 1.0
    0xBF80_0000, // -1.0
    0x3F00_0000, // 0.5
    0xBF00_0000, // -0.5
    0x4020_0000, // 2.5
    0xC0A0_0000, // -5.0
    0x3F7F_FFFF, // below 1.0
    0x7F7F_FFFF, // the largest finite
    0x7F80_0000, // +inf
    0xFF80_0000, // -inf
    0x7FC0_0000, // a quiet NaN
    0xFFC0_0001, // a negative quiet NaN
    0x7F80_0001, // a signalling NaN
];

/// The floats of `FLOATS` that two operands take, and three (one of each
/// kind: the runs of cases would take long otherwise).
const PAIR_FLOATS: [usize; 14] = [0, 1, 2, 3, 4, 6, 7, 8, 9, 12, 15, 16, 17, 18];
const TRIPLE_FLOATS: [usize; 7] = [0, 1, 2, 7, 8, 12, 17];

/// `FLOATS` in `n` operands, every combination (the rest of the four root
/// constants 0); two operands take the floats of `PAIR_FLOATS`, three those of
/// `TRIPLE_FLOATS`.
fn cases(n: usize) -> Vec<[u32; 4]> {
    let pick = |of: &[usize]| of.iter().map(|&i| FLOATS[i]).collect::<Vec<u32>>();
    let floats = match n {
        1 => FLOATS.to_vec(),
        2 => pick(&PAIR_FLOATS),
        _ => pick(&TRIPLE_FLOATS),
    };
    let mut out = vec![[0u32; 4]];
    for k in 0..n {
        out = out
            .iter()
            .flat_map(|c| {
                floats.iter().map(move |&f| {
                    let mut c = *c;
                    c[k] = f;
                    c
                })
            })
            .collect();
    }
    out
}

/// Every rewrite alone (up to two operands; three take long to run) and all
/// together store what none does. Those named by `fewer` write fewer
/// instructions, alone and (if `fewer` is not 0) together; the others no
/// more. Returns the counts with none and with all.
fn agree(what: &str, body: &[u32], operands: usize, fewer: u32) -> (Census, Census) {
    let cases = cases(operands);
    let (none, none_counts) = built(0, body);
    let want = stored(&none, &cases);
    let mut all_counts = none_counts.clone();
    let alone: &[u32] = if operands <= 2 { &[NONZERO, CLAMP] } else { &[] };
    for set in alone.iter().copied().chain([cost::ALL]) {
        let (shader, counts) = built(set, body);
        assert_eq!(stored(&shader, &cases), want, "{what}: rewrites {set:#b} store other bits");
        let (now, before) = (count(&counts, "total"), count(&none_counts, "total"));
        if (set == cost::ALL && fewer != 0) || (set != cost::ALL && set & fewer != 0) {
            assert!(now < before, "{what}: rewrites {set:#b} write {now} instructions, none write {before}");
        } else {
            assert!(now <= before, "{what}: rewrites {set:#b} write {now} instructions, none write {before}");
        }
        if set == cost::ALL {
            all_counts = counts;
        }
    }
    eprintln!(
        "{what}: {} instructions with no rewrite, {} with all ({} selects, {} calls, {} bitcasts before; {}, {}, {} after)",
        count(&none_counts, "total"),
        count(&all_counts, "total"),
        count(&none_counts, "select"),
        count(&none_counts, "math_call"),
        count(&none_counts, "bitcast"),
        count(&all_counts, "select"),
        count(&all_counts, "math_call"),
        count(&all_counts, "bitcast"),
    );
    (none_counts, all_counts)
}

const V_MIN_F32: u16 = 0x10F;
const V_MAX_F32: u16 = 0x110;
const V_MAX3_F32: u16 = 0x154;
const V_MED3_F32: u16 = 0x157;
const V_FMA_F32: u16 = 0x14B;
/// Inline constants 0, 1.0, -1.0, 2.0 and -2.0 as VOP3 sources.
const ZERO: u16 = 128;
const ONE: u16 = 242;
const MINUS_ONE: u16 = 243;
const TWO: u16 = 244;
const LITERAL: u16 = 255;

fn v(n: u8) -> u16 {
    vgpr(n)
}

/// A maximum or minimum with a constant that is not zero is never one of
/// two zeros, so it needs no test for two zeros; with a zero it still does.
/// (The test is on the bits: a denormal or NaN constant is not zero to it.)
#[test]
fn a_maximum_with_a_constant_that_is_not_zero_leaves_out_the_test_for_two_zeros() {
    for (what, op, a, b) in [
        ("max(x, 1.0)", V_MAX_F32, v(1), ONE),
        ("min(-1.0, x)", V_MIN_F32, MINUS_ONE, v(1)),
        ("max(2.0, x)", V_MAX_F32, TWO, v(1)),
    ] {
        let body = vop3(op, 0, a, b, 0);
        agree(what, &body, 1, NONZERO);
    }
    // a denormal or a NaN constant is no zero to the test, which is on the bits
    for (what, bits) in [("a denormal constant", 0x0000_0001u32), ("a NaN constant", 0x7FC0_0000)] {
        let mut body = Vec::new();
        body.extend(vop3(V_MAX_F32, 0, v(1), LITERAL, 0));
        body.push(bits);
        agree(&format!("max(x, {what})"), &body, 1, NONZERO);
    }
    // a zero constant keeps the test
    for (what, op) in [("max(x, 0)", V_MAX_F32), ("min(x, 0)", V_MIN_F32)] {
        let body = vop3(op, 0, v(1), ZERO, 0);
        agree(what, &body, 1, 0);
    }
}

/// The median of a value and two constants is the clamp of the value; the
/// constants may come in either order and either place. A bound that is -0
/// or a denormal, or a NaN, is left as it was.
#[test]
fn the_median_of_a_value_and_two_constants_is_a_clamp() {
    for (what, a, b, c) in [
        ("med3(x, -1, 2)", v(1), MINUS_ONE, TWO),
        ("med3(2, x, -1)", TWO, v(1), MINUS_ONE),
        ("med3(-1, 2, x)", MINUS_ONE, TWO, v(1)),
        ("med3(x, 2, 1)", v(1), TWO, ONE),
        ("med3(1, x, 2)", ONE, v(1), TWO),
    ] {
        let body = vop3(V_MED3_F32, 0, a, b, c);
        let (none, all) = agree(what, &body, 1, CLAMP);
        // Main's `med3` already lowers two constants in order to two min/max
        // calls where `float_forms()` has MED3 (AMD); the rewrite takes the
        // general form's NaN tests, select and calls out of the rest. Check
        // what it must do on either: fewer instructions, no select of the
        // median's own, and fewer calls.
        assert!(
            count(&all, "total") < count(&none, "total")
                && count(&all, "select") < count(&none, "select")
                && count(&all, "math_call") < count(&none, "math_call"),
            "{what}: the median's own code is gone"
        );
    }
    let mut body = Vec::new();
    body.extend(vop3(V_MED3_F32, 0, v(1), LITERAL, ONE));
    body.push(0x8000_0000);
    agree("med3(x, -0, 1)", &body, 1, 0);
    for (what, bound) in [("a denormal", 0x0000_0001u32), ("a negative denormal", 0x8000_0001)] {
        let mut body = Vec::new();
        body.extend(vop3(V_MED3_F32, 0, v(1), LITERAL, ONE));
        body.push(bound);
        agree(&format!("med3(x, {what}, 1)"), &body, 1, 0);
    }
    let body = vop3(V_MED3_F32, 0, v(1), ONE, ONE);
    agree("med3(x, 1, 1)", &body, 1, CLAMP);
    // two variables and a constant stay as they were
    let body = vop3(V_MED3_F32, 0, v(1), v(2), ONE);
    agree("med3(x, y, 1)", &body, 2, 0);
    // a constant that is a NaN stays as it was too
    let mut body = Vec::new();
    body.extend(vop3(V_MED3_F32, 0, v(1), LITERAL, ONE));
    body.push(0x7FC0_0000);
    agree("med3(x, NaN, 1)", &body, 1, 0);
}

/// The console's median of `x`, +0 and `hi` (a positive number): -0 orders
/// below +0, and with a NaN the least of the three (+0).
fn console_median_from_zero(x: u32, hi: u32) -> u32 {
    let f = f32::from_bits(x);
    if f.is_nan() || f <= 0.0 {
        0
    } else if f < f32::from_bits(hi) {
        x
    } else {
        hi
    }
}

/// The median of a value, +0 and a positive constant (`clamp(x, 0, 1)`, the
/// commonest) is `x > 0 ? min(x, hi) : +0`, in any order of the three: the
/// console's median for every value but a denormal (which a host may read as
/// a zero, here and in the general form alike), -0 included, where the
/// general form gives the host's maximum of -0 and +0. Fewer instructions.
#[test]
fn the_median_between_zero_and_a_constant_is_the_consoles() {
    let mut forms: Vec<(String, Vec<u32>, u32)> = Vec::new();
    for (what, a, b, c) in [
        ("med3(x, 0, 1)", v(1), ZERO, ONE),
        ("med3(0, x, 1)", ZERO, v(1), ONE),
        ("med3(x, 1, 0)", v(1), ONE, ZERO),
        ("med3(1, 0, x)", ONE, ZERO, v(1)),
        ("med3(x, 0, 2)", v(1), ZERO, TWO),
    ] {
        let hi = if a == TWO || b == TWO || c == TWO { 0x4000_0000 } else { 0x3F80_0000 };
        forms.push((what.into(), vop3(V_MED3_F32, 0, a, b, c).to_vec(), hi));
    }
    for (what, hi) in [("med3(x, 0, 2.5)", 0x4020_0000u32), ("med3(x, 0, +inf)", 0x7F80_0000)] {
        let mut body = vop3(V_MED3_F32, 0, v(1), ZERO, LITERAL).to_vec();
        body.push(hi);
        forms.push((what.into(), body, hi));
    }
    let cases = cases(1);
    for (what, body, hi) in forms {
        let (none, none_counts) = built(0, &body);
        let (clamp, clamp_counts) = built(CLAMP, &body);
        let general = stored(&none, &cases);
        let rewritten = stored(&clamp, &cases);
        assert_eq!(general.len(), rewritten.len(), "{what}");
        for ((label, g), (_, r)) in general.iter().zip(&rewritten) {
            let i: usize = label.rsplit(' ').next().and_then(|n| n.parse().ok()).expect("a case number");
            let x = cases[i][0];
            let denormal = x & 0x7F80_0000 == 0 && x & 0x007F_FFFF != 0;
            if denormal {
                assert!(*r == x || *r == 0, "{what}, {label}: x {x:#010x} gives {r:#010x}");
                continue;
            }
            let want = console_median_from_zero(x, hi);
            assert_eq!(*r, want, "{what}, {label}: x {x:#010x} (the general form {g:#010x})");
            // the general form agrees but for -0, where it may give the host's -0
            assert!(*g == want || x == 0x8000_0000 && *g == 0x8000_0000, "{what}, {label}: general {g:#010x}");
        }
        let (now, before) = (count(&clamp_counts, "total"), count(&none_counts, "total"));
        assert!(now < before, "{what}: {now} instructions with the clamp, {before} without");
        eprintln!("{what}: {before} instructions without the rewrite, {now} with it");
    }
}

/// A run of the instructions of a shader's colour math, as the programs
/// have them: every rewrite together, over inputs of every kind (no -0 into
/// the median from zero: the general form leaves it to the host).
#[test]
fn a_run_of_float_math_stores_the_same_bits_with_every_rewrite() {
    let mut body = Vec::new();
    body.extend(vop3(V_MAX_F32, 5, v(1), v(2), 0)); // v5 = max(x, y)
    body.extend(vop3_mod(V_MIN_F32, 6, v(5), v(3), 0, 0b001, 0b010, 0, false)); // v6 = min(|v5|, -z)
    body.extend(vop3(V_MED3_F32, 7, v(6), MINUS_ONE, ONE)); // v7 = clamp(v6, -1, 1)
    body.extend(vop3(V_FMA_F32, 5, v(7), v(5), v(2))); // v5 = v7 * v5 + y
    body.extend(vop3(V_MAX3_F32, 0, v(7), v(5), ONE)); // v0 = max3(v7, v5, 1)
    agree("a run of float math", &body, 3, NONZERO | CLAMP);
}
