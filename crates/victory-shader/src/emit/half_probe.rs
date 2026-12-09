//! Native SM 6.2 `half` operations probed on the host's driver and device
//! (`half_probe`): the small kernel below is compiled and run once on the
//! host GPU, and its answers decide whether native 16-bit codegen is the
//! default (upstream larp-amd #833: `VICTORY_NATIVE_FP16`).
//!
//! Why a probe at all: the translator's native `half` path (SM 6.2 `half`
//! types, `legacyF32ToF16` / `legacyF16ToF32` and the 16-bit arithmetic
//! instructions) is only right where the driver's conversions round toward
//! zero, as the console's `v_cvt_f16_f32` does by default, and where the
//! 16-bit arithmetic follows IEEE binary16 (round to nearest, ties to
//! even). Both are the driver's business: D3D lets `f32tof16` round toward
//! zero, and the console's MODE register makes some programs round the
//! other way. The kernel runs the same fixed cases the reference below
//! computes, and one difference (a conversion that rounded to nearest, an
//! arithmetic that truncated) keeps the old spelled-out codegen.
//!
//! Everything except [`probe_container`] is pure: the reference is computed
//! here, and [`run`] takes the device's answers as closures, so the probe's
//! logic is tested without a GPU. The device path only fails where the
//! reference and the readback differ; the caller (`victory-gpu`'s host
//! startup) turns that into one warning and leaves
//! [`super::native_fp16`] at its old, opt-in form.

// The reference and its closures are only read by the tests; the device
// probe itself only compares the readback (`check`).
#![cfg_attr(not(test), allow(dead_code))]

use super::bitcode::{Attr, Bin, Cast, Term, V};

/// One operation the probe runs, with its operands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Case {
    /// `f32tof16` (toward zero) of this value.
    ToHalf(f32),
    /// `f16tof32` of these bits.
    ToFloat(u16),
    /// A 16-bit float add of these bits.
    HalfAdd(u16, u16),
    /// A 16-bit float multiply of these bits.
    HalfMul(u16, u16),
}

/// The fixed cases, in the order the kernel answers them.
pub(crate) const CASES: &[Case] = &[
    // Exactly representable: the answer is the same under either rounding.
    Case::ToHalf(0.0),
    Case::ToHalf(-0.0),
    Case::ToHalf(1.0),
    Case::ToHalf(-1.0),
    Case::ToHalf(0.5),
    Case::ToHalf(2.0),
    Case::ToHalf(1024.0),
    Case::ToHalf(65504.0),
    // 1 + 3*2^-11 is halfway between 0x3C01 and 0x3C02: toward zero gives
    // 0x3C01, to nearest the even 0x3C02.
    Case::ToHalf(f32::from_bits(0x3F80_3000)),
    Case::ToHalf(f32::from_bits(0xBF80_3000)),
    // 0.75 of the smallest subnormal half: toward zero gives 0, to nearest
    // 0x0001.
    Case::ToHalf(f32::from_bits(0x3340_0000)),
    Case::ToHalf(f32::from_bits(0xB340_0000)),
    // The smallest subnormal half, exact.
    Case::ToHalf(f32::from_bits(0x3380_0000)),
    // Past the largest half: toward zero saturates to 0x7BFF, to nearest
    // overflows to infinity.
    Case::ToHalf(65520.0),
    Case::ToHalf(70000.0),
    Case::ToHalf(f32::INFINITY),
    Case::ToHalf(f32::NEG_INFINITY),
    Case::ToHalf(f32::NAN),
    // f16 -> f32 is exact whatever the driver: these catch a wrong
    // conversion table (subnormals, the exponent split, infinities).
    Case::ToFloat(0x0000),
    Case::ToFloat(0x8000),
    Case::ToFloat(0x3C00),
    Case::ToFloat(0xBC00),
    Case::ToFloat(0x0001),
    Case::ToFloat(0x03FF),
    Case::ToFloat(0x0400),
    Case::ToFloat(0x7BFF),
    Case::ToFloat(0x7C00),
    Case::ToFloat(0xFC00),
    Case::ToFloat(0x3555),
    // Additions: the first are exact (either rounding gives the same), the
    // rest tell a driver that rounds 16-bit arithmetic toward zero (the
    // console's `v_add_f16` under a rounding MODE) from IEEE's.
    Case::HalfAdd(0x3C00, 0x4000), // 1 + 2 = 3
    Case::HalfAdd(0x3C00, 0xC000), // 1 + -2 = -1
    Case::HalfAdd(0x3800, 0x3400), // 0.5 + 0.25 = 0.75
    Case::HalfAdd(0x0001, 0x0001), // the smallest subnormal, twice
    Case::HalfAdd(0x3C00, 0x1700), // 1 + 7*2^-12: 0x3C02 IEEE, 0x3C01 to zero
    Case::HalfAdd(0x7BFF, 0x7BFF), // overflows: infinity IEEE, 0x7BFF to zero
    // Multiplications, likewise.
    Case::HalfMul(0x3E00, 0x4000), // 1.5 * 2 = 3
    Case::HalfMul(0xBE00, 0x4000), // -1.5 * 2 = -3
    Case::HalfMul(0x3800, 0x3800), // 0.5 * 0.5 = 0.25
    Case::HalfMul(0x3C00, 0x1600), // 1 * 3*2^-11, exact
    // 3 * 1.0009765625 = 3.0029296875, halfway between 0x4201 and 0x4202:
    // to nearest (even) 0x4202, toward zero 0x4201.
    Case::HalfMul(0x4200, 0x3C01),
    Case::HalfMul(0x7BFF, 0x4000), // overflows: infinity IEEE, 0x7BFF to zero
];

/// One case's answer, as the driver is expected to give it.
fn expect(case: Case) -> u32 {
    match case {
        Case::ToHalf(x) => u32::from(f32_to_f16_toward_zero(x)),
        Case::ToFloat(h) => f16_to_f32_bits(h),
        Case::HalfAdd(a, b) => u32::from(half_add(a, b)),
        Case::HalfMul(a, b) => u32::from(half_mul(a, b)),
    }
}

/// What the device's answers must be, in [`CASES`] order.
pub(crate) fn expected() -> Vec<u32> {
    CASES.iter().copied().map(expect).collect()
}

/// The first case that came out other than the console's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch {
    /// Position in [`CASES`].
    pub case: usize,
    /// The value the device gave.
    pub got: u32,
    /// The value expected.
    pub want: u32,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "case {} ({:?}): the device gave {:#06x}, expected {:#06x}",
            self.case, CASES[self.case], self.got, self.want
        )
    }
}

/// Compares a device's answers with [`expected`].
pub fn check(got: &[u32]) -> Result<(), Mismatch> {
    let want = expected();
    if got.len() != want.len() {
        return Err(Mismatch {
            case: got.len().min(want.len()),
            got: got.get(want.len()).copied().unwrap_or(0),
            want: want.get(got.len()).copied().unwrap_or(0),
        });
    }
    for (case, (&got, &want)) in got.iter().zip(&want).enumerate() {
        if got != want {
            return Err(Mismatch { case, got, want });
        }
    }
    Ok(())
}

/// A device's answers, as closures: the conversions and the two arithmetic
/// operations the probe runs. Pure callers use the model in this module,
/// tests a driver they describe.
pub struct Ops<'a> {
    /// `f32tof16`, the 16-bit float's bits.
    pub to_half: &'a mut dyn FnMut(f32) -> u16,
    /// `f16tof32`.
    pub to_float: &'a mut dyn FnMut(u16) -> f32,
    /// The sum of two 16-bit floats, rounded as the driver rounds it.
    pub add: &'a mut dyn FnMut(u16, u16) -> u16,
    /// The product of two 16-bit floats, likewise.
    pub mul: &'a mut dyn FnMut(u16, u16) -> u16,
}

impl Ops<'_> {
    /// The answers these closures give, in [`CASES`] order.
    pub fn answers(&mut self) -> Vec<u32> {
        CASES
            .iter()
            .map(|&case| match case {
                Case::ToHalf(x) => u32::from((self.to_half)(x)),
                Case::ToFloat(h) => (self.to_float)(h).to_bits(),
                Case::HalfAdd(a, b) => u32::from((self.add)(a, b)),
                Case::HalfMul(a, b) => u32::from((self.mul)(a, b)),
            })
            .collect()
    }
}

/// Runs the probe's cases through `ops` and compares them with the
/// console's answers. This is the whole decision: a device that agrees is
/// one native `half` codegen may be used on.
pub fn run(ops: &mut Ops<'_>) -> Result<(), Mismatch> {
    check(&ops.answers())
}

/// [`super::native_fp16`]'s decision, without the process environment or the
/// once-only cache: the switch's text (`VICTORY_NATIVE_FP16`), whether the
/// device has SM 6.2 native 16-bit operations, and the probe's answer
/// (`None`: no device ran it). Pure, for testing.
///
/// The switch wins: `1`/`on`/`true` forces native codegen wherever the
/// device has the operations, `0`/`off`/`false` keeps the old spelled-out
/// form, and unset follows the probe. No device (or one that never
/// answered) means no native codegen by default, as before the probe.
pub(crate) fn enabled(switch: Option<&str>, host_supports: bool, probe: Option<bool>) -> bool {
    match switch.map(str::trim) {
        Some("0") | Some("off") | Some("false") => false,
        Some("1") | Some("on") | Some("true") => host_supports,
        _ => host_supports && probe == Some(true),
    }
}

/// `x` as IEEE binary16, rounding toward zero (the console's `v_cvt_f16_f32`
/// default and D3D's `f32tof16`): an overflow saturates to the largest
/// finite half, an underflow to zero, and a NaN is the canonical quiet NaN.
pub(crate) fn f32_to_f16_toward_zero(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = (bits >> 23) & 0xFF;
    let mant = bits & 0x7F_FFFF;
    if exp == 0xFF {
        // Infinity, or a NaN (one canonical NaN for any payload).
        return if mant != 0 { 0x7E00 } else { sign | 0x7C00 };
    }
    if exp == 0 {
        // An f32 subnormal is below the smallest half: toward zero, 0.
        return sign;
    }
    let e = exp as i32 - 127;
    if e > 15 {
        // Past the largest finite half: toward zero, that largest half.
        return sign | 0x7BFF;
    }
    if e >= -14 {
        let e16 = (e + 15) as u16;
        return sign | (e16 << 10) | (mant >> 13) as u16;
    }
    // A half subnormal: the significand with its implicit bit, shifted so
    // that its last place is 2^-24, truncated (toward zero).
    let shift = (13 + (-14 - e)) as u32;
    if shift >= 24 {
        return sign;
    }
    let m = ((1 << 23) | mant) >> shift;
    sign | m as u16
}

/// The f32 bits of the IEEE binary16 value `h` (exact).
pub(crate) fn f16_to_f32_bits(h: u16) -> u32 {
    (f16_to_f64(h) as f32).to_bits()
}

/// The value of the IEEE binary16 bits `h`, exactly.
fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (h >> 10) & 0x1F;
    let mant = h & 0x3FF;
    let magnitude = match exp {
        0 if mant == 0 => 0.0,
        0 => f64::from(mant) * 2.0f64.powi(-24),
        0x1F if mant == 0 => f64::INFINITY,
        0x1F => f64::NAN,
        _ => (1.0 + f64::from(mant) / 1024.0) * 2.0f64.powi(i32::from(exp) - 15),
    };
    sign * magnitude
}

/// `v` as IEEE binary16, rounding to nearest, ties to even (`v` must be the
/// exact result of the operation, which the reference's f64 arithmetic
/// makes it for the sums and products of two halves).
fn f64_to_f16_nearest(v: f64) -> u16 {
    if v.is_nan() {
        return 0x7E00;
    }
    let sign = if v.is_sign_negative() { 0x8000u16 } else { 0 };
    let a = v.abs();
    if a == f64::INFINITY {
        return sign | 0x7C00;
    }
    if a < 2.0f64.powi(-25) {
        // Below half of the smallest subnormal: nearest is zero.
        return sign;
    }
    if a < 2.0f64.powi(-14) {
        // A half subnormal: round a / 2^-24 to an integer, ties to even.
        let m = (a * 2.0f64.powi(24)).round_ties_even() as u32;
        return sign | m as u16;
    }
    // A normal half (or past it): round a / 2^(e-10), ties to even, where
    // 2^e <= a < 2^(e+1).
    let mut e = binade(a);
    let mut m = (a / 2.0f64.powi(e - 10)).round_ties_even() as u32;
    if m == 2048 {
        // Rounded up into the next binade.
        m = 1024;
        e += 1;
    }
    if e > 15 {
        return sign | 0x7C00;
    }
    sign | (((e + 15) as u16) << 10) | (m as u16 - 1024)
}

/// `2^e <= a < 2^(e+1)` for a normal, finite, positive `a`.
fn binade(a: f64) -> i32 {
    let exp = ((a.to_bits() >> 52) & 0x7FF) as i32;
    debug_assert!(a.is_finite() && exp != 0 && a > 0.0);
    exp - 1023
}

/// The sum of two 16-bit floats, rounded to nearest, ties to even.
pub(crate) fn half_add(a: u16, b: u16) -> u16 {
    f64_to_f16_nearest(f16_to_f64(a) + f16_to_f64(b))
}

/// The product of two 16-bit floats, rounded to nearest, ties to even.
pub(crate) fn half_mul(a: u16, b: u16) -> u16 {
    f64_to_f16_nearest(f16_to_f64(a) * f16_to_f64(b))
}

/// The probe kernel: one thread, no inputs but the root UAV `u0`, one
/// result dword per case at byte `4 * n`. Its answers are read back and
/// [`check`]ed.
#[cfg(windows)]
pub(crate) fn probe_container() -> Vec<u8> {
    use super::shader::Shader;
    let mut s = Shader::new(false);
    s.threads = Some([1, 1, 1]);
    let b = s.entry;
    let handle = s.root_uav_handle(0);
    let (i32t, void) = (s.t.i32, s.t.void);
    // A half from its bits (an i16 bitcast), and the half's bits as an i32.
    let half = |s: &mut Shader, b: usize, bits: u16| {
        let i16t = s.i16_ty();
        let f16t = s.f16_ty();
        let c = s.m.int_const(i16t, i64::from(bits));
        s.m.cast(b, Cast::Bitcast, c, f16t)
    };
    let half_bits = |s: &mut Shader, b: usize, h: V| {
        let i16t = s.i16_ty();
        let low = s.m.cast(b, Cast::Bitcast, h, i16t);
        s.m.cast(b, Cast::ZExt, low, i32t)
    };
    let mut answers = Vec::with_capacity(CASES.len());
    for &case in CASES {
        let value = match case {
            Case::ToHalf(x) => {
                let f = s.m.f32(x.to_bits());
                let h = s.op(b, "legacyF32ToF16", Attr::ReadNone, i32t, 130, &[f]);
                let mask = s.m.i32(0xFFFF);
                s.m.bin(b, Bin::And, h, mask)
            }
            Case::ToFloat(h) => {
                let x = s.m.i32(u32::from(h));
                let f = s.op(b, "legacyF16ToF32", Attr::ReadNone, s.t.f32, 131, &[x]);
                s.m.cast(b, Cast::Bitcast, f, i32t)
            }
            Case::HalfAdd(a, c) => {
                let (x, y) = (half(&mut s, b, a), half(&mut s, b, c));
                let r = s.m.bin(b, Bin::Add, x, y);
                half_bits(&mut s, b, r)
            }
            Case::HalfMul(a, c) => {
                let (x, y) = (half(&mut s, b, a), half(&mut s, b, c));
                let r = s.m.bin(b, Bin::Mul, x, y);
                half_bits(&mut s, b, r)
            }
        };
        answers.push(value);
    }
    let iu = s.m.undef(i32t);
    for (n, value) in answers.into_iter().enumerate() {
        let at = s.m.i32((4 * n) as u32);
        let mask = s.m.i8(1);
        let align = s.m.i32(4);
        s.op(
            b,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            void,
            140,
            // (handle, byte index, element offset (undef for a raw buffer),
            // four values, write mask, alignment: bit 0 of the mask writes
            // the first value at the byte index)
            &[handle, at, iu, value, iu, iu, iu, mask, align],
        );
    }
    s.m.terminate(b, Term::Ret);
    s.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_answers_as_the_console_does_passes() {
        let mut ops = Ops {
            to_half: &mut f32_to_f16_toward_zero,
            to_float: &mut |h| f16_to_f64(h) as f32,
            add: &mut half_add,
            mul: &mut half_mul,
        };
        run(&mut ops).expect("the reference device passes");
    }

    /// The switch is the operator's; whatever it does not say, the probe
    /// decides, and without a probed device the old form stays.
    #[test]
    fn the_switch_forces_and_the_probe_decides_the_default() {
        // Forcing either way, where the device has the operations.
        assert!(enabled(Some("1"), true, None));
        assert!(enabled(Some("on"), true, Some(false)));
        assert!(enabled(Some("true"), true, None), "forcing does not need the probe");
        assert!(!enabled(Some("0"), true, Some(true)));
        assert!(!enabled(Some("off"), true, Some(true)));
        assert!(!enabled(Some("false"), true, None));
        // Forcing cannot make a device without SM 6.2 native ops compile
        // half instructions.
        assert!(!enabled(Some("1"), false, None));
        assert!(!enabled(Some("1"), false, Some(true)));
        // Unset: the probe, and only a device that passed.
        assert!(enabled(None, true, Some(true)));
        assert!(!enabled(None, true, Some(false)));
        assert!(!enabled(None, true, None));
        assert!(!enabled(None, false, Some(true)));
        assert!(enabled(Some(" 1 "), true, None), "the value is trimmed");
        assert!(!enabled(Some("auto"), true, Some(false)), "an unknown value follows the probe");
    }

    #[test]
    fn a_device_that_rounds_conversions_to_nearest_is_refused() {
        // A driver whose `f32tof16` rounds to nearest (an option D3D
        // allows): the halfway and out-of-range cases come out differently,
        // and native conversion codegen would be wrong.
        let mut ops = Ops {
            to_half: &mut |x| f64_to_f16_nearest(f64::from(x)),
            to_float: &mut |h| f16_to_f64(h) as f32,
            add: &mut half_add,
            mul: &mut half_mul,
        };
        let mismatch = run(&mut ops).expect_err("a nearest conversion is not the console's");
        assert_eq!(mismatch.case, 8, "{mismatch}");
        assert_eq!((mismatch.got, mismatch.want), (0x3C02, 0x3C01));
    }

    #[test]
    fn a_device_that_truncates_half_arithmetic_is_refused() {
        // A driver whose 16-bit adds and multiplies round toward zero:
        // native 16-bit arithmetic would not be IEEE's.
        let rtz = |v: f64| -> u16 {
            if v.is_nan() {
                return 0x7E00;
            }
            let sign = if v.is_sign_negative() { 0x8000u16 } else { 0 };
            let a = v.abs();
            if a == f64::INFINITY {
                return sign | 0x7C00;
            }
            if a >= 65504.0 {
                return sign | 0x7BFF;
            }
            if a < 2.0f64.powi(-24) {
                return sign;
            }
            if a < 2.0f64.powi(-14) {
                return sign | (a * 2.0f64.powi(24)) as u16;
            }
            let e = binade(a);
            let m = (a / 2.0f64.powi(e - 10)) as u32;
            sign | (((e + 15) as u16) << 10) | (m as u16 - 1024)
        };
        let mut ops = Ops {
            to_half: &mut f32_to_f16_toward_zero,
            to_float: &mut |h| f16_to_f64(h) as f32,
            add: &mut |a, b| rtz(f16_to_f64(a) + f16_to_f64(b)),
            mul: &mut |a, b| rtz(f16_to_f64(a) * f16_to_f64(b)),
        };
        let mismatch = run(&mut ops).expect_err("truncating arithmetic is not IEEE's");
        assert_eq!(mismatch.case, 33, "{mismatch}");
        assert_eq!((mismatch.got, mismatch.want), (0x3C01, 0x3C02));
    }

    #[test]
    fn the_reference_converts_toward_zero_and_arithmetic_to_nearest() {
        // Conversions.
        assert_eq!(f32_to_f16_toward_zero(0.0), 0x0000);
        assert_eq!(f32_to_f16_toward_zero(-0.0), 0x8000);
        assert_eq!(f32_to_f16_toward_zero(1.0), 0x3C00);
        assert_eq!(f32_to_f16_toward_zero(65504.0), 0x7BFF);
        assert_eq!(
            f32_to_f16_toward_zero(f32::from_bits(0x3F80_3000)),
            0x3C01,
            "toward zero, where nearest takes the even 0x3C02"
        );
        assert_eq!(f32_to_f16_toward_zero(f32::from_bits(0x3340_0000)), 0x0000);
        assert_eq!(f32_to_f16_toward_zero(2.0f32.powi(-24)), 0x0001);
        assert_eq!(f32_to_f16_toward_zero(65520.0), 0x7BFF);
        assert_eq!(f32_to_f16_toward_zero(70000.0), 0x7BFF);
        assert_eq!(f32_to_f16_toward_zero(f32::INFINITY), 0x7C00);
        assert_eq!(f32_to_f16_toward_zero(f32::NEG_INFINITY), 0xFC00);
        assert_eq!(f32_to_f16_toward_zero(f32::NAN), 0x7E00);
        // The exact conversion back.
        assert_eq!(f16_to_f32_bits(0x3C00), 1.0f32.to_bits());
        assert_eq!(f16_to_f32_bits(0xBC00), (-1.0f32).to_bits());
        assert_eq!(f16_to_f32_bits(0x0001), 2.0f32.powi(-24).to_bits());
        assert_eq!(
            f16_to_f32_bits(0x03FF),
            (1023.0f32 * 2.0f32.powi(-24)).to_bits()
        );
        assert_eq!(f16_to_f32_bits(0x0400), 2.0f32.powi(-14).to_bits());
        assert_eq!(f16_to_f32_bits(0x7BFF), 65504.0f32.to_bits());
        assert_eq!(f16_to_f32_bits(0x7C00), f32::INFINITY.to_bits());
        assert_eq!(f16_to_f32_bits(0xFC00), f32::NEG_INFINITY.to_bits());
        // Arithmetic, IEEE nearest-even.
        assert_eq!(half_add(0x3C00, 0x4000), 0x4200);
        assert_eq!(half_add(0x3C00, 0xC000), 0xBC00);
        assert_eq!(half_add(0x3800, 0x3400), 0x3A00);
        assert_eq!(half_add(0x0001, 0x0001), 0x0002);
        assert_eq!(half_add(0x3C00, 0x1700), 0x3C02);
        assert_eq!(half_add(0x7BFF, 0x7BFF), 0x7C00);
        assert_eq!(half_mul(0x3E00, 0x4000), 0x4200);
        assert_eq!(half_mul(0xBE00, 0x4000), 0xC200);
        assert_eq!(half_mul(0x3800, 0x3800), 0x3400);
        assert_eq!(half_mul(0x3C00, 0x1600), 0x1600);
        assert_eq!(half_mul(0x4200, 0x3C01), 0x4202);
        assert_eq!(half_mul(0x7BFF, 0x4000), 0x7C00);
    }

    /// The kernel is a compute program whose answers are the cases' dwords.
    #[cfg(windows)]
    #[test]
    fn the_kernel_is_a_valid_compute_program() {
        let container = probe_container();
        assert!(!container.is_empty());
        // Validated where dxil.dll is installed (as the other emitter tests
        // do, on the whole container); the answers themselves need a device.
        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            let mut copy = container;
            v.validate(&mut copy).expect("the probe kernel validates");
        }
    }
}
