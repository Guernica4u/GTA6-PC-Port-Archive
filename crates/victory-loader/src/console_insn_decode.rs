//! Instructions the console's CPU (Zen 2) has and a PC's may lack – a title raises
//! STATUS_ILLEGAL_INSTRUCTION on them on an Intel CPU before Ice Lake / Alder Lake (CLWB,
//! SHA) or on any Intel CPU (CLZERO, RDPRU, MONITORX / MWAITX and SSE4a's EXTRQ / INSERTQ,
//! which are AMD's). The exception handler (`eh`) emulates the ones decoded here and steps over
//! them.
//!
//! The instruction encodings come from AMD's and Intel's instruction-set references.
//! XCL (github.com/ivall/xcl, GPL-2.0-only) was consulted as a reference for *which*
//! console-only instructions this title uses and for the shape of the exception
//! handler; no XCL source is copied here. XCL itself was removed by a DMCA takedown
//! on 2026-12-03, so the tree keeps this decoder self-contained: rewriting it from the
//! public encodings is what lets the repository stay GPL-3.0-or-later. See
//! `THIRD_PARTY.md`.
/// A console-only instruction at the faulting address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleOnly {
    /// `clwb m8`: write a cache line back – nothing to do, the PC's memory is coherent
    Clwb,
    /// `clzero`: zero the 64-byte cache line at rAX
    Clzero,
    /// `clzero` loop: `clzero; add rax, 0x40; cmp rax, <reg>; jb -12` – zero `[rax..reg)`
    ClzeroLoop { end_reg: u8 },
    /// `rdpru`: ecx = 0 MPERF / 1 APERF → edx:eax (a counter)
    Rdpru,
    /// `monitorx` / `mwaitx`: a wait the emulation skips
    Monitorx,
    Mwaitx,
    /// `rdpid r64`: TSC_AUX (the processor number) into the register (CONTEXT order: rax, rcx,
    /// rdx, rbx, rsp, rbp, rsi, rdi, r8..r15)
    Rdpid(u8),
    /// SSE4a `extrq xmm, imm8 (length), imm8 (index)` / `extrq xmm1, xmm2` (`src` Some: the
    /// length and index in xmm2's bits 5:0 and 13:8): a bit field of the low quadword, moved
    /// down and zero-extended (the high quadword zeroed). Registers are XMM numbers 0..15.
    Extrq { dst: u8, src: Option<u8>, len: u8, idx: u8 },
    /// SSE4a `insertq xmm1, xmm2, imm8 (length), imm8 (index)` / `insertq xmm1, xmm2` (`reg`:
    /// the length and index in xmm2's bits 69:64 and 77:72): the low bits of xmm2 put into a
    /// bit field of xmm1's low quadword.
    Insertq { dst: u8, src: u8, reg: bool, len: u8, idx: u8 },
    /// `ud2`: the title's own trap (not emulated)
    Ud2,
}

/// A field length of SSE4a's six bits: 0 is 64.
fn field_len(len: u8) -> u32 {
    match len & 63 {
        0 => 64,
        n => n as u32,
    }
}

/// EXTRQ on a low quadword: `len` bits from bit `idx`, zero-extended (a field past bit 63 is
/// undefined on the console; here it is what a shift gives).
pub fn extrq(v: u64, len: u8, idx: u8) -> u64 {
    let (len, idx) = (field_len(len), (idx & 63) as u32);
    let field = v.checked_shr(idx).unwrap_or(0);
    if len >= 64 {
        field
    } else {
        field & ((1u64 << len) - 1)
    }
}

/// INSERTQ on a low quadword: the low `len` bits of `src` put at bit `idx` of `dst`.
pub fn insertq(dst: u64, src: u64, len: u8, idx: u8) -> u64 {
    let (len, idx) = (field_len(len), (idx & 63) as u32);
    let ones = if len >= 64 { u64::MAX } else { (1u64 << len) - 1 };
    let mask = ones.checked_shl(idx).unwrap_or(0);
    (dst & !mask) | ((src & ones).checked_shl(idx).unwrap_or(0) & mask)
}

/// The legacy prefixes this decoder cares about. `rep` is the last of `F2`/`F3` (they
/// disagree on SSE4a: `F2` is INSERTQ, `F3` is #UD there), and a REX byte counts only
/// when it is the last prefix before the opcode.
#[derive(Default)]
struct Prefixes {
    operand_size: bool,
    rep: Option<u8>,
    rex: u8,
}

impl Prefixes {
    /// Reads the prefixes before the `0F` escape. `None` when the first byte is not
    /// one of them (only console-only opcodes go through this path).
    fn read(code: &[u8]) -> Option<(Self, usize)> {
        let mut prefixes = Prefixes::default();
        let mut at = 0;
        loop {
            let byte = *code.get(at)?;
            match byte {
                0x66 => prefixes.operand_size = true,
                0xF2 | 0xF3 => prefixes.rep = Some(byte),
                0x2E | 0x3E | 0x26 | 0x36 | 0x64 | 0x65 | 0x67 => {}
                0x40..=0x4F => {
                    prefixes.rex = byte;
                    at += 1;
                    continue;
                }
                _ => return Some((prefixes, at)),
            }
            // A legacy prefix between a REX and the opcode voids the REX.
            prefixes.rex = 0;
            at += 1;
        }
    }

    fn rex_r(&self) -> u8 {
        (self.rex & 0x04) << 1
    }

    fn rex_b(&self) -> u8 {
        (self.rex & 0x01) << 3
    }
}

/// The length of a ModRM-encoded memory operand (ModRM, SIB, displacement) at
/// `bytes[0]`: `None` when the bytes end first.
fn memory_operand_len(bytes: &[u8]) -> Option<usize> {
    let modrm = *bytes.first()?;
    let (mode, rm) = (modrm >> 6, modrm & 7);
    if mode == 3 {
        return Some(1);
    }
    let mut len = 1;
    let mut base = rm;
    if rm == 4 {
        base = *bytes.get(1)? & 7;
        len += 1;
    }
    let displacement = match mode {
        0 if base == 5 => 4, // disp32: RIP-relative, or a SIB with no base
        0 => 0,
        1 => 1,
        _ => 4,
    };
    len += displacement;
    (bytes.len() >= len).then_some(len)
}

/// `0F 01 /<n>`: the console-only system instructions, and the title's `clzero` loop.
fn decode_0f01(code: &[u8], at: usize, selector: u8) -> Option<(ConsoleOnly, usize)> {
    match selector {
        // `clzero` (0F 01 FC), then the title's zero loop:
        // add rax, 0x40 (48 83 C0 40); cmp rax, <reg> ([48|4C] 39 modrm); jb -12 (72 F4).
        // An `0x67` before it addresses EAX and the `jb` goes back past the prefix,
        // so only the single `clzero` is stepped there.
        0xFC => {
            let loop_form = code.get(at + 3..at + 12).is_some_and(|rest| {
                rest[0..4] == [0x48, 0x83, 0xC0, 0x40]
                    && (rest[4] == 0x48 || rest[4] == 0x4C)
                    && rest[5] == 0x39
                    && rest[7..9] == [0x72, 0xF4]
            }) && !code[..at].contains(&0x67);
            if loop_form {
                let rex_r = (code[at + 7] & 0x04) << 1;
                let end_reg = ((code[at + 9] >> 3) & 7) | rex_r;
                Some((ConsoleOnly::ClzeroLoop { end_reg }, at + 12))
            } else {
                Some((ConsoleOnly::Clzero, at + 3))
            }
        }
        0xFD => Some((ConsoleOnly::Rdpru, at + 3)),
        0xFA => Some((ConsoleOnly::Monitorx, at + 3)),
        0xFB => Some((ConsoleOnly::Mwaitx, at + 3)),
        _ => None,
    }
}

/// `0F 78` / `0F 79` with register operands: SSE4a's EXTRQ / INSERTQ. `rep == F2` is
/// INSERTQ; with no REP, `66` makes it EXTRQ (an `F3` form is #UD on the CPU).
fn decode_sse4a(code: &[u8], at: usize, opcode: u8, modrm: u8, prefixes: &Prefixes) -> Option<(ConsoleOnly, usize)> {
    if modrm >> 6 != 3 {
        return None;
    }
    let insertq_form = prefixes.rep == Some(0xF2);
    if !insertq_form && !(prefixes.rep.is_none() && prefixes.operand_size) {
        return None;
    }
    let reg = ((modrm >> 3) & 7) | prefixes.rex_r();
    let rm = (modrm & 7) | prefixes.rex_b();
    let immediate = |index: usize| code.get(at + 3 + index).copied();
    match (opcode, insertq_form) {
        // extrq xmm(rm), imm8, imm8: the ModRM reg field is /0
        (0x78, false) if (modrm >> 3) & 7 == 0 => {
            let len = immediate(0)?;
            let idx = immediate(1)?;
            Some((ConsoleOnly::Extrq { dst: rm, src: None, len, idx }, at + 5))
        }
        // extrq xmm(dst), xmm(src): length and index are in xmm(src)
        (0x79, false) => Some((ConsoleOnly::Extrq { dst: reg, src: Some(rm), len: 0, idx: 0 }, at + 3)),
        // insertq xmm(dst), xmm(src), imm8, imm8
        (0x78, true) => {
            let len = immediate(0)?;
            let idx = immediate(1)?;
            Some((ConsoleOnly::Insertq { dst: reg, src: rm, reg: false, len, idx }, at + 5))
        }
        // insertq xmm(dst), xmm(src): length and index are in xmm(src)
        (0x79, true) => Some((ConsoleOnly::Insertq { dst: reg, src: rm, reg: true, len: 0, idx: 0 }, at + 3)),
        _ => None,
    }
}

/// The console-only instruction at the start of `code` and its length.
pub fn decode(code: &[u8]) -> Option<(ConsoleOnly, usize)> {
    let (prefixes, at) = Prefixes::read(code)?;
    // The two console-only instruction groups all sit behind the 0F escape.
    if *code.get(at)? != 0x0F {
        return None;
    }
    let opcode = *code.get(at + 1)?;
    let third = code.get(at + 2).copied();
    match opcode {
        // 0F 01 /<selector>: the console-only system instructions.
        0x01 => return decode_0f01(code, at, third?),
        // `ud2`: the title's own trap, not an emulated instruction.
        0x0B => return Some((ConsoleOnly::Ud2, at + 2)),
        // SSE4a
        0x78 | 0x79 => return decode_sse4a(code, at, opcode, third?, &prefixes),
        // `66`-prefixed 0F AE /6 with a memory operand: CLWB (without the 66 it is
        // xsaveopt, which the host has).
        0xAE => {
            let modrm = third?;
            if prefixes.operand_size && (modrm >> 3) & 7 == 6 && modrm >> 6 != 3 {
                let len = memory_operand_len(&code[at + 2..])?;
                return Some((ConsoleOnly::Clwb, at + 2 + len));
            }
        }
        // `F3`-prefixed 0F C7 /7 with a register operand: RDPID.
        0xC7 => {
            let modrm = third?;
            if prefixes.rep == Some(0xF3) && (modrm >> 3) & 7 == 7 && modrm >> 6 == 3 {
                return Some((ConsoleOnly::Rdpid((modrm & 7) | prefixes.rex_b()), at + 3));
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXTRQ / INSERTQ as AMD's manual gives them: a length of 0 is 64.
    #[test]
    fn sse4a_bit_fields() {
        assert_eq!(extrq(0x1234_5678_9ABC_DEF0, 8, 16), 0xBC);
        assert_eq!(extrq(0x1234_5678_9ABC_DEF0, 0, 0), 0x1234_5678_9ABC_DEF0);
        assert_eq!(extrq(0x8000_0000_0000_0000, 1, 63), 1);
        assert_eq!(insertq(0xFFFF_FFFF_FFFF_FFFF, 0xAB, 8, 8), 0xFFFF_FFFF_FFFF_ABFF);
        assert_eq!(insertq(0, 0x1FF, 4, 60), 0xF000_0000_0000_0000);
        assert_eq!(insertq(0x1111, 0xDEAD_BEEF_0000_0000, 0, 0), 0xDEAD_BEEF_0000_0000);
        for (v, len, idx) in [(0x0123_4567_89AB_CDEFu64, 12u8, 20u8), (u64::MAX, 63, 1), (0x55, 3, 0)] {
            assert_eq!(extrq(insertq(0, v, len, idx), len, idx), extrq(v, len, 0));
        }
    }

    #[test]
    fn decodes_the_console_only_instructions() {
        assert_eq!(decode(&[0x0F, 0x01, 0xFC]), Some((ConsoleOnly::Clzero, 3)));
        // clzero loop against r10 (4C 39 D0 = cmp rax, r10)
        assert_eq!(
            decode(&[0x0F, 0x01, 0xFC, 0x48, 0x83, 0xC0, 0x40, 0x4C, 0x39, 0xD0, 0x72, 0xF4]),
            Some((ConsoleOnly::ClzeroLoop { end_reg: 10 }, 12))
        );
        // clzero loop against rdx (48 39 D0 = cmp rax, rdx)
        assert_eq!(
            decode(&[0x0F, 0x01, 0xFC, 0x48, 0x83, 0xC0, 0x40, 0x48, 0x39, 0xD0, 0x72, 0xF4]),
            Some((ConsoleOnly::ClzeroLoop { end_reg: 2 }, 12))
        );
        // the same loop after an address-size prefix: that one CLZERO alone
        assert_eq!(decode(&[0x67, 0x0F, 0x01, 0xFC, 0x48, 0x83, 0xC0, 0x40, 0x48, 0x39, 0xD0, 0x72, 0xF4]), Some((ConsoleOnly::Clzero, 4)));
        assert_eq!(decode(&[0x0F, 0x01, 0xFD]), Some((ConsoleOnly::Rdpru, 3)));
        assert_eq!(decode(&[0x0F, 0x01, 0xFA]), Some((ConsoleOnly::Monitorx, 3)));
        assert_eq!(decode(&[0x0F, 0x01, 0xFB]), Some((ConsoleOnly::Mwaitx, 3)));
        assert_eq!(decode(&[0x0F, 0x0B]), Some((ConsoleOnly::Ud2, 2)));
        // clwb [rax]; clwb [rcx+0x40]; clwb [rsp+8]; clwb [rip+disp32]; clwb [r8]
        assert_eq!(decode(&[0x66, 0x0F, 0xAE, 0x30]), Some((ConsoleOnly::Clwb, 4)));
        assert_eq!(decode(&[0x66, 0x0F, 0xAE, 0x71, 0x40]), Some((ConsoleOnly::Clwb, 5)));
        assert_eq!(decode(&[0x66, 0x0F, 0xAE, 0x74, 0x24, 0x08]), Some((ConsoleOnly::Clwb, 6)));
        assert_eq!(decode(&[0x66, 0x0F, 0xAE, 0x35, 1, 2, 3, 4]), Some((ConsoleOnly::Clwb, 8)));
        assert_eq!(decode(&[0x66, 0x41, 0x0F, 0xAE, 0x30]), Some((ConsoleOnly::Clwb, 5)));
        // rdpid rax; rdpid r9
        assert_eq!(decode(&[0xF3, 0x0F, 0xC7, 0xF8]), Some((ConsoleOnly::Rdpid(0), 4)));
        assert_eq!(decode(&[0xF3, 0x41, 0x0F, 0xC7, 0xF9]), Some((ConsoleOnly::Rdpid(9), 5)));
        // not console-only: clflushopt (/7), xsaveopt (no 66), a plain mov, truncated bytes
        // SSE4a, as a retail game has it (#216: insertq xmm0, xmm1 with length / index bytes)
        assert_eq!(decode(&[0xF2, 0x0F, 0x78, 0xC1, 0x08, 0x10]), Some((ConsoleOnly::Insertq { dst: 0, src: 1, reg: false, len: 8, idx: 16 }, 6)));
        assert_eq!(decode(&[0xF2, 0x45, 0x0F, 0x79, 0xC1]), Some((ConsoleOnly::Insertq { dst: 8, src: 9, reg: true, len: 0, idx: 0 }, 5)));
        assert_eq!(decode(&[0x66, 0x0F, 0x78, 0xC2, 0x04, 0x08]), Some((ConsoleOnly::Extrq { dst: 2, src: None, len: 4, idx: 8 }, 6)));
        assert_eq!(decode(&[0x66, 0x0F, 0x79, 0xCA]), Some((ConsoleOnly::Extrq { dst: 1, src: Some(2), len: 0, idx: 0 }, 4)));
        assert_eq!(decode(&[0xF2, 0x0F, 0x78, 0xC1, 0x08]), None, "an immediate missing");
        assert_eq!(decode(&[0x0F, 0x78, 0xC1, 0x08, 0x10]), None, "VMREAD without a prefix is not SSE4a");
        // prefixes as a Zen 5 runs them (Kalmarv on #209): the last of F2 / F3 decides, 66 next
        // to them does not; 0x67 and a REX before a legacy prefix are ignored
        let insertq = Some((ConsoleOnly::Insertq { dst: 0, src: 1, reg: false, len: 16, idx: 16 }, 7));
        for code in [[0x66, 0xF2, 0x0F, 0x78, 0xC1, 0x10, 0x10], [0xF2, 0x66, 0x0F, 0x78, 0xC1, 0x10, 0x10], [0xF3, 0xF2, 0x0F, 0x78, 0xC1, 0x10, 0x10], [0x67, 0xF2, 0x0F, 0x78, 0xC1, 0x10, 0x10], [0x41, 0xF2, 0x0F, 0x78, 0xC1, 0x10, 0x10]] {
            assert_eq!(decode(&code), insertq, "{code:02x?}");
        }
        for code in [[0xF2, 0xF3, 0x0F, 0x78, 0xC1, 0x10, 0x10], [0xF3, 0x66, 0x0F, 0x78, 0xC1, 0x10, 0x10], [0x66, 0xF3, 0x0F, 0x78, 0xC0, 0x10, 0x10]] {
            assert_eq!(decode(&code), None, "#UD on the CPU: {code:02x?}");
        }
        assert_eq!(decode(&[0x67, 0x0F, 0x01, 0xFC]), Some((ConsoleOnly::Clzero, 4)));
        assert_eq!(decode(&[0x66, 0x0F, 0xAE, 0x38]), None);
        assert_eq!(decode(&[0x0F, 0xAE, 0x30]), None);
        assert_eq!(decode(&[0x48, 0x8B, 0x01]), None);
        assert_eq!(decode(&[0x66, 0x0F, 0xAE, 0x74, 0x24]), None);
        assert_eq!(decode(&[0x0F]), None);
    }
}
