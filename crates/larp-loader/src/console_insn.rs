//! Instructions of the console's processor that the host's may lack, done in
//! software.
//!
//! The title was compiled for the console's processor (Zen 2) and uses some
//! of its instructions that other processors do not have: `clzero`, `rdpru`,
//! `monitorx` and `mwaitx`, SSE4a's `extrq` and `insertq`, and `rdpid` and
//! `clwb`, which older processors lack. On a host without one, the
//! instruction raises an illegal-instruction exception; [`emulate`], called
//! by the crate's vectored handler on the faulting thread, does its work on
//! the thread's context and steps over it. Everything else is left to the
//! caller (`ud2`, the title's own trap, among it).
//!
//! The handler runs very often: the title zeroes memory with a `clzero` loop
//! all through a frame, one exception per 64-byte line. So that loop is
//! recognised and done whole in one exception, and Windows is asked as little
//! as possible. Whether memory may be written is asked once per region and
//! remembered per thread ([`Regions`]): a `VirtualQuery` walks the pages of
//! the region it answers for and takes milliseconds in the title's large
//! heaps. Whether the page after the faulting instruction's may be read, once
//! per instruction address ([`Answers`]). Nothing on the path of every
//! exception allocates or blocks.
//!
//! The decoding, the bit-field arithmetic and the loop's arithmetic touch no
//! Windows interface; the rest is compiled for Windows only.

use iced_x86::{Code, Decoder, DecoderError, DecoderOptions, OpKind, Register};
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, FlushInstructionCache, M128A};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_NOCACHE,
    PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOMBINE, PAGE_WRITECOPY, VirtualAlloc, VirtualFree,
    VirtualProtect, VirtualQuery,
};
#[cfg(windows)]
use windows_sys::Win32::System::Performance::QueryPerformanceCounter;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessorNumber};

/// The host's page size: the faulting instruction's page is readable, the
/// next one need not be.
const PAGE: u64 = 0x1000;
/// The line `clzero` zeroes.
const LINE: u64 = 64;
/// The bytes decoded at `Rip`: the zeroing loop's four instructions at their
/// longest (15 bytes each).
const WINDOW: usize = 64;
/// The most bytes one exception zeroes in a loop; the loop resumes with the
/// next exception.
const ZERO_BUDGET: u64 = 1 << 30;
/// The answers a remembered region gives before it is forgotten, so that a
/// region freed or protected meanwhile does not stay writable for long.
const REGION_USES: u32 = 4096;
/// The lengths a `clwb` with a memory operand can have.
const CLWB_LEN: std::ops::RangeInclusive<u64> = 4..=15;
/// The bytes left in the faulting instruction's page from which the caller
/// tells a `clwb` (it reads no further than the page).
const CALLER_READS: u64 = 15;
/// The emulated count from which every power of two is reported.
const REPORT_FROM: u64 = 1 << 16;

/// The arithmetic flags in RFLAGS.
const CF: u32 = 1 << 0;
const PF: u32 = 1 << 2;
const AF: u32 = 1 << 4;
const ZF: u32 = 1 << 6;
const SF: u32 = 1 << 7;
const OF: u32 = 1 << 11;
const ARITHMETIC: u32 = CF | PF | AF | ZF | SF | OF;

/// The instructions handled, by what they do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    /// `clzero`; with an address-size prefix the address is EAX.
    Clzero {
        addr32: bool,
    },
    /// The title's zeroing loop at `Rip`: `clzero` (64-bit address), `add rax,
    /// 40h`, `cmp rax, limit`, `jb` back to the `clzero`. `limit` is a general
    /// register's number.
    ZeroLoop {
        limit: usize,
    },
    Rdpru,
    /// `rdpid`, into the general register of this number.
    Rdpid {
        reg: usize,
    },
    Monitorx,
    Mwaitx,
    /// `clwb`. `plain`: encoded as the caller's own handling knows it (`66`,
    /// a REX prefix or none, `0F AE`).
    Clwb {
        plain: bool,
    },
    /// SSE4a `extrq` on XMM register `dst`.
    Extrq {
        dst: usize,
        field: Field,
    },
    /// SSE4a `insertq` of XMM register `src`'s low bits into `dst`.
    Insertq {
        dst: usize,
        src: usize,
        field: Field,
    },
    /// A short jump, near jump to one of our stubs, or wait-nop where an
    /// instruction faulted: another thread replaced the instruction after this
    /// one faulted on it, so the thread resumes at the same address.
    Replaced,
}

/// Where an `extrq` or `insertq` takes its field's length and index from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    /// The two immediates, length first.
    Immediate { len: u8, index: u8 },
    /// The source register: its low quadword for `extrq`, its high one for
    /// `insertq` (see [`field_of`]).
    Register(usize),
}

impl Op {
    /// The name in the log, and the bit that says it was logged once.
    fn kind(self) -> (&'static str, u32) {
        match self {
            Op::Clzero { .. } => ("clzero", 1 << 0),
            Op::ZeroLoop { .. } => ("clzero loop", 1 << 1),
            Op::Rdpru => ("rdpru", 1 << 2),
            Op::Rdpid { .. } => ("rdpid", 1 << 3),
            Op::Monitorx => ("monitorx", 1 << 4),
            Op::Mwaitx => ("mwaitx", 1 << 5),
            Op::Clwb { .. } => ("clwb", 1 << 6),
            Op::Extrq { .. } => ("extrq", 1 << 7),
            Op::Insertq { .. } => ("insertq", 1 << 8),
            Op::Replaced => ("replaced clwb", 1 << 9),
        }
    }
}

/// What the bytes at an address are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decoded {
    /// None: nothing of this module's.
    op: Option<Op>,
    /// The address after the instruction, or after the loop's `jb`.
    next: u64,
    /// The bytes ended before the answer was certain: the instruction at
    /// the address, or the loop that may follow a `clzero`, runs past them.
    short: bool,
}

/// What the bytes at `ip` are, decoded in 64-bit mode.
fn classify(bytes: &[u8], ip: u64) -> Decoded {
    let mut decoder = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE);
    let ins = decoder.decode();
    let short = decoder.last_error() == DecoderError::NoMoreBytes;
    let next = ins.next_ip();
    let xmm = |i: u32| xmm_number(ins.op_register(i));
    let op = match ins.code() {
        Code::Clzeroq => match zero_loop(&mut decoder, ip) {
            Tail::Loop { limit, end } => {
                return Decoded {
                    op: Some(Op::ZeroLoop { limit }),
                    next: end,
                    short: false,
                };
            }
            Tail::Not => Some(Op::Clzero { addr32: false }),
            Tail::Short => {
                return Decoded {
                    op: Some(Op::Clzero { addr32: false }),
                    next,
                    short: true,
                };
            }
        },
        Code::Clzerod => Some(Op::Clzero { addr32: true }),
        Code::Rdpru => Some(Op::Rdpru),
        Code::Rdpid_r64 => gpr_number(ins.op0_register()).map(|reg| Op::Rdpid { reg }),
        Code::Monitorxq | Code::Monitorxd => Some(Op::Monitorx),
        Code::Mwaitx => Some(Op::Mwaitx),
        Code::Clwb_m8 if ins.op0_kind() == OpKind::Memory => Some(Op::Clwb {
            plain: matches!(
                bytes,
                [0x66, 0x0f, 0xae, ..] | [0x66, 0x40..=0x4f, 0x0f, 0xae, ..]
            ),
        }),
        Code::Extrq_xmm_imm8_imm8 => xmm(0).map(|dst| Op::Extrq {
            dst,
            field: Field::Immediate {
                len: ins.immediate8(),
                index: ins.immediate8_2nd(),
            },
        }),
        Code::Extrq_xmm_xmm => match (xmm(0), xmm(1)) {
            (Some(dst), Some(src)) => Some(Op::Extrq {
                dst,
                field: Field::Register(src),
            }),
            _ => None,
        },
        Code::Insertq_xmm_xmm_imm8_imm8 => match (xmm(0), xmm(1)) {
            (Some(dst), Some(src)) => Some(Op::Insertq {
                dst,
                src,
                field: Field::Immediate {
                    len: ins.immediate8(),
                    index: ins.immediate8_2nd(),
                },
            }),
            _ => None,
        },
        Code::Insertq_xmm_xmm => match (xmm(0), xmm(1)) {
            (Some(dst), Some(src)) => Some(Op::Insertq {
                dst,
                src,
                field: Field::Register(src),
            }),
            _ => None,
        },
        Code::Jmp_rel8_64
            if ins.len() == 2 && CLWB_LEN.contains(&ins.near_branch_target().wrapping_sub(ip)) =>
        {
            Some(Op::Replaced)
        }
        #[cfg(windows)]
        Code::Jmp_rel32_64 if ins.len() == 5 && in_stubs(ins.near_branch_target()) => {
            Some(Op::Replaced)
        }
        _ if bytes.starts_with(&[0x0f, 0x1f, 0x00]) || bytes.starts_with(&[0xf3, 0x90, 0x90]) => {
            Some(Op::Replaced)
        }
        _ => None,
    };
    Decoded { op, next, short }
}

/// What follows a `clzero`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// The zeroing loop, with its limit register's number and the address
    /// after its `jb`.
    Loop {
        limit: usize,
        end: u64,
    },
    Not,
    /// The bytes end before the loop could be told from other code.
    Short,
}

/// Whether the instructions after the `clzero` at `at` (the decoder is past
/// it) are the rest of the zeroing loop.
fn zero_loop(decoder: &mut Decoder<'_>, at: u64) -> Tail {
    // Each step decodes one instruction and checks it; the bytes running out
    // at any step leave the answer open.
    let mut next = || {
        let ins = decoder.decode();
        (decoder.last_error() != DecoderError::NoMoreBytes).then_some(ins)
    };
    let Some(add) = next() else {
        return Tail::Short;
    };
    let adds = matches!(
        add.code(),
        Code::Add_rm64_imm8 | Code::Add_rm64_imm32 | Code::Add_RAX_imm32
    ) && add.op0_kind() == OpKind::Register
        && add.op0_register() == Register::RAX
        && add.try_immediate(1).is_ok_and(|v| v == LINE);
    if !adds {
        return Tail::Not;
    }
    let Some(cmp) = next() else {
        return Tail::Short;
    };
    let limit = match cmp.code() {
        Code::Cmp_rm64_r64 | Code::Cmp_r64_rm64
            if cmp.op0_kind() == OpKind::Register
                && cmp.op1_kind() == OpKind::Register
                && cmp.op0_register() == Register::RAX
                && cmp.op1_register() != Register::RAX =>
        {
            gpr_number(cmp.op1_register())
        }
        _ => None,
    };
    let Some(limit) = limit else { return Tail::Not };
    let Some(jb) = next() else { return Tail::Short };
    if matches!(jb.code(), Code::Jb_rel8_64 | Code::Jb_rel32_64) && jb.near_branch_target() == at {
        Tail::Loop {
            limit,
            end: jb.next_ip(),
        }
    } else {
        Tail::Not
    }
}

/// A 64-bit general register's number in the encoding (RAX 0 to R15 15).
fn gpr_number(reg: Register) -> Option<usize> {
    reg.is_gpr64().then(|| reg.number())
}

/// An XMM register's number, for the 16 a context holds.
fn xmm_number(reg: Register) -> Option<usize> {
    (reg.is_xmm() && reg.number() < 16).then(|| reg.number())
}

/// The mask of a field of this length (six bits; 0 means 64).
fn field_mask(len: u8) -> u64 {
    match len & 63 {
        0 => u64::MAX,
        n => (1 << n) - 1,
    }
}

/// `extrq`: the field of `value` at `index`, moved down to bit 0 and
/// zero-extended. A field that runs past bit 63 gives the bits up to 63.
fn extrq(value: u64, len: u8, index: u8) -> u64 {
    (value >> (index & 63)) & field_mask(len)
}

/// `insertq`: `dst` with its field at `index` replaced by the low bits of
/// `src`. The bits of a field that would run past bit 63 are dropped.
fn insertq(dst: u64, src: u64, len: u8, index: u8) -> u64 {
    let mask = field_mask(len);
    let at = index & 63;
    (dst & !(mask << at)) | ((src & mask) << at)
}

/// A field's length and index as a register holds them: bits 5:0 and 13:8
/// of the quadword (`extrq`'s source's low one, `insertq`'s source's high
/// one).
fn field_of(control: u64) -> (u8, u8) {
    ((control & 63) as u8, ((control >> 8) & 63) as u8)
}

/// The arithmetic flags of `cmp a, b` (of `a - b`).
fn cmp_flags(a: u64, b: u64) -> u32 {
    let r = a.wrapping_sub(b);
    let mut flags = 0;
    if a < b {
        flags |= CF;
    }
    if (r as u8).count_ones().is_multiple_of(2) {
        flags |= PF;
    }
    if (a ^ b ^ r) & 0x10 != 0 {
        flags |= AF;
    }
    if r == 0 {
        flags |= ZF;
    }
    if r >> 63 != 0 {
        flags |= SF;
    }
    if ((a ^ b) & (a ^ r)) >> 63 != 0 {
        flags |= OF;
    }
    flags
}

/// A stretch of the zeroing loop's iterations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    /// Iterations run, 1 or more.
    iterations: u64,
    /// RAX after them.
    rax: u64,
    /// The arithmetic flags of the last one's `cmp`.
    flags: u32,
    /// That `cmp` found RAX below the limit: the loop goes on.
    more: bool,
}

/// The loop's next iterations from `rax`, `max` (1 or more) at most, as the
/// processor runs them: iteration k zeroes the line of `rax + 64k`, then
/// compares `rax + 64(k + 1)` with `limit`, going on while it is below. The
/// lines zeroed are the `iterations` lines from `rax`'s.
fn zero_loop_run(rax: u64, limit: u64, max: u64) -> Run {
    let start = u128::from(rax);
    let line = u128::from(LINE);
    // The iteration whose `cmp` first finds RAX not below, counted without
    // wrapping. RAX cannot wrap before it (a wrap passes every limit), only
    // at it: then the wrapped value is compared, as the processor does, and
    // the loop may go on from there.
    let until_end = (u128::from(limit).saturating_sub(start))
        .div_ceil(line)
        .max(1);
    let iterations = until_end.min(u128::from(max.max(1)));
    let after = (start + line * iterations) as u64;
    Run {
        iterations: iterations as u64,
        rax: after,
        flags: cmp_flags(after, limit),
        more: after < limit,
    }
}

/// Writable regions Windows named, remembered by a thread.
#[derive(Debug, Clone, Copy)]
struct Regions {
    /// Start, end, answers left (0: the slot is empty).
    slots: [(u64, u64, u32); 4],
    /// The slot the next region takes.
    next: usize,
}

impl Regions {
    const EMPTY: Regions = Regions {
        slots: [(0, 0, 0); 4],
        next: 0,
    };

    /// The end of a remembered region that holds `at`; each answer is one of
    /// the region's [`REGION_USES`].
    fn find(&mut self, at: u64) -> Option<u64> {
        let slot = self
            .slots
            .iter_mut()
            .find(|(start, end, uses)| *uses > 0 && *start <= at && at < *end)?;
        slot.2 -= 1;
        Some(slot.1)
    }

    fn remember(&mut self, start: u64, end: u64) {
        let i = self
            .slots
            .iter()
            .position(|s| s.2 == 0)
            .unwrap_or(self.next % self.slots.len());
        if let Some(slot) = self.slots.get_mut(i) {
            *slot = (start, end, REGION_USES);
        }
        self.next = (i + 1) % self.slots.len();
    }
}

/// Answers Windows gave a thread about the page after an instruction's: the
/// instruction's address, and whether that page is readable.
#[derive(Debug, Clone, Copy)]
struct Answers {
    slots: [Option<(u64, bool)>; 4],
    next: usize,
}

impl Answers {
    const EMPTY: Answers = Answers {
        slots: [None; 4],
        next: 0,
    };

    fn get(&self, at: u64) -> Option<bool> {
        self.slots
            .iter()
            .flatten()
            .find(|(a, _)| *a == at)
            .map(|(_, readable)| *readable)
    }

    fn put(&mut self, at: u64, readable: bool) {
        let i = self.next % self.slots.len();
        if let Some(slot) = self.slots.get_mut(i) {
            *slot = Some((at, readable));
        }
        self.next = (i + 1) % self.slots.len();
    }
}

#[cfg(windows)]
thread_local! {
    static REGIONS: std::cell::Cell<Regions> = const { std::cell::Cell::new(Regions::EMPTY) };
    static ANSWERS: std::cell::Cell<Answers> = const { std::cell::Cell::new(Answers::EMPTY) };
}

/// Exceptions handled (diagnostics).
#[cfg(windows)]
static EMULATED: AtomicU64 = AtomicU64::new(0);
/// Questions to Windows about memory (diagnostics).
#[cfg(windows)]
static QUERIES: AtomicU64 = AtomicU64::new(0);
/// Bytes the zeroing loops zeroed (diagnostics).
#[cfg(windows)]
static ZEROED: AtomicU64 = AtomicU64::new(0);
/// The kinds of [`Op`] logged once, by [`Op::kind`]'s bits.
#[cfg(windows)]
static LOGGED: AtomicU32 = AtomicU32::new(0);
/// A thread is replacing an instruction in place (see [`replace_within_word`]).
#[cfg(windows)]
static REPLACING: AtomicBool = AtomicBool::new(false);
/// Executable stub pools (`(base, used)`) and built per-site stubs (`(at, stub)`)
/// allocated within `jmp rel32` reach of patched `clzero` loops.
#[cfg(windows)]
struct StubStore {
    pools: Vec<(usize, usize)>,
    sites: Vec<(u64, u64)>,
}

#[cfg(windows)]
static STUBS: std::sync::Mutex<StubStore> = std::sync::Mutex::new(StubStore {
    pools: Vec::new(),
    sites: Vec::new(),
});
#[cfg(windows)]
const STUBS_LEN: usize = 64 << 10;

/// Reads an opt-out environment switch that defaults to enabled unless
/// explicitly turned off (`0`, `off`, `false`, `no`, or blank, ignoring case
/// and surrounding whitespace via `larp_core::switch::on`).
#[cfg(windows)]
fn env_default_on(var: &str) -> bool {
    std::env::var_os(var).is_none() || larp_core::switch::on(var)
}

/// Whether `monitorx` and `mwaitx` are replaced in place on first fault
/// (`LARP_PATCH_WAITS=0` keeps emulating every execution).
#[cfg(windows)]
fn patches_waits() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_default_on("LARP_PATCH_WAITS"))
}

/// Whether 12-byte `clzero` zeroing loops are replaced on first fault with a
/// jump to a plain-store loop stub (`LARP_PATCH_CLZERO=0` keeps emulating).
#[cfg(windows)]
fn patches_clzero() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_default_on("LARP_PATCH_CLZERO"))
}

/// True if `addr` lies inside one of our allocated stub pools.
/// Uses a blocking lock so a concurrent late-faulting thread never misses a
/// valid stub due to contention.
#[cfg(windows)]
fn in_stubs(addr: u64) -> bool {
    let store = STUBS.lock().unwrap_or_else(|e| e.into_inner());
    let addr = addr as usize;
    store
        .pools
        .iter()
        .any(|&(base, used)| addr >= base && addr < base + used)
}

/// `jmp rel32` from `at` to `to`, if reachable within signed 32-bit displacement.
#[cfg(any(windows, test))]
fn jmp_rel32(at: u64, to: u64) -> Option<[u8; 5]> {
    let rel = i32::try_from((to as i128) - (at as i128 + 5)).ok()?;
    let [a, b, c, d] = rel.to_le_bytes();
    Some([0xe9, a, b, c, d])
}

/// Fixed length of a plain-store `clzero` replacement stub built by [`clzero_stub`].
#[cfg(any(windows, test))]
const CLZERO_STUB_LEN: usize = 87;

/// Whether `cmp` is a supported 3-byte `cmp rax, <reg != rax>` (`48/4C 39 C0..FF`)
/// encoding for [`clzero_stub`].
#[cfg(any(windows, test))]
fn valid_clzero_cmp(cmp: [u8; 3]) -> bool {
    matches!(cmp[0], 0x48 | 0x4c)
        && cmp[1] == 0x39
        && (cmp[2] & 0xc7) == 0xc0
        && !(cmp[0] == 0x48 && cmp[2] == 0xc0)
}

/// Builds a plain-store replacement stub at `stub` for a 12-byte `clzero` loop
/// at `at` (`clzero; add rax, 0x40; cmp rax, reg; jb at`), preserving every
/// register and arithmetic flag, then jumping back to `at + 12`.
#[cfg(any(windows, test))]
fn clzero_stub(at: u64, stub: u64, cmp: [u8; 3]) -> Option<[u8; CLZERO_STUB_LEN]> {
    if !valid_clzero_cmp(cmp) {
        return None;
    }
    let mut code = [0u8; CLZERO_STUB_LEN];
    let mut len = 0usize;
    let push = |buf: &mut [u8], pos: &mut usize, bytes: &[u8]| {
        buf[*pos..*pos + bytes.len()].copy_from_slice(bytes);
        *pos += bytes.len();
    };
    push(
        &mut code,
        &mut len,
        &[
            0x51, // push rcx
            0x48, 0x89, 0xc1, // mov rcx, rax
            0x48, 0x83, 0xe1, 0xc0, // and rcx, -64
        ],
    );
    for k in 0u8..8 {
        push(&mut code, &mut len, &[0x48, 0xc7, 0x41, k * 8, 0, 0, 0, 0]); // mov qword [rcx + 8*k], 0
    }
    push(&mut code, &mut len, &[0x59, 0x48, 0x83, 0xc0, 0x40]); // pop rcx; add rax, 0x40
    push(&mut code, &mut len, &cmp);
    let back = -(len as i64 + 2);
    push(&mut code, &mut len, &[0x72, i8::try_from(back).ok()? as u8]); // jb start
    let end = stub + len as u64;
    push(&mut code, &mut len, &jmp_rel32(end, at + 12)?);
    debug_assert_eq!(len, CLZERO_STUB_LEN);
    Some(code)
}

/// Does the work of the instruction at `ctx.Rip` if it is one the console's
/// processor has and this one may lack. Returns -1
/// (`EXCEPTION_CONTINUE_EXECUTION`) when it did, `ctx` then holding the
/// state the instruction would have left; 0 when it did not, `ctx`
/// unchanged.
///
/// # Safety
/// `ctx` is the faulting thread's context, from the exception being dispatched.
#[cfg(windows)]
pub(crate) unsafe fn emulate(ctx: &mut CONTEXT) -> i32 {
    let rip = ctx.Rip;
    let mut bytes = [0u8; WINDOW];
    let room = (PAGE - (rip & (PAGE - 1))).min(WINDOW as u64) as usize;
    // SAFETY: `room` bytes from `Rip` stay inside its page, which the
    // processor fetched the instruction from.
    unsafe { std::ptr::copy_nonoverlapping(rip as *const u8, bytes.as_mut_ptr(), room) };
    let mut decoded = classify(bytes.get(..room).unwrap_or(&[]), rip);
    if decoded.short && room < WINDOW && next_page_readable(rip) {
        // SAFETY: the rest of the window lies in the page after `Rip`'s,
        // which Windows said is readable.
        unsafe { std::ptr::copy_nonoverlapping(rip as *const u8, bytes.as_mut_ptr(), WINDOW) };
        decoded = classify(&bytes, rip);
    }
    let Some(op) = decoded.op else { return 0 };
    // SAFETY: forwarded from the caller.
    if !unsafe { apply(ctx, op, decoded.next, &bytes) } {
        return 0;
    }
    let (name, bit) = op.kind();
    if LOGGED.fetch_or(bit, Relaxed) & bit == 0 {
        tracing::debug!(
            at = format_args!("{rip:#x}"),
            "console instruction: emulating {name}"
        );
    }
    let count = EMULATED.fetch_add(1, Relaxed) + 1;
    if count >= REPORT_FROM && count.is_power_of_two() {
        tracing::debug!(
            emulated = count,
            memory_queries = QUERIES.load(Relaxed),
            zeroed_mib = ZEROED.load(Relaxed) >> 20,
            "console instructions"
        );
    }
    -1
}

/// Does `op`'s work on `ctx`, `next` the address after it. False when it
/// cannot be done (memory that may not be written), `ctx` then unchanged.
///
/// # Safety
/// As [`emulate`].
#[cfg(windows)]
unsafe fn apply(ctx: &mut CONTEXT, op: Op, next: u64, code: &[u8; WINDOW]) -> bool {
    match op {
        Op::Clzero { addr32 } => {
            let address = if addr32 {
                ctx.Rax & 0xffff_ffff
            } else {
                ctx.Rax
            };
            let line = address & !(LINE - 1);
            if writable_end(line).is_some() {
                // SAFETY: the line lies in a region Windows said is writable
                // (lines are aligned, regions are whole pages).
                unsafe { std::ptr::write_bytes(line as *mut u8, 0, LINE as usize) };
            } else if !unsafe { zero_through_fault(line) } {
                return false;
            }
        }
        Op::ZeroLoop { limit } => {
            let Some(limit) = gpr(ctx, limit).map(|r| *r) else {
                return false;
            };
            let rip = ctx.Rip;
            // SAFETY: forwarded from the caller.
            if !unsafe { zero(ctx, limit, next) } {
                return false;
            }
            if patches_clzero() && next.wrapping_sub(rip) == 12 {
                // SAFETY: `rip` is the 12-byte loop we just decoded and emulated.
                unsafe { patch_clzero_loop(rip, &code[..12]) };
            }
            return true;
        }
        Op::Rdpru => {
            // MPERF and APERF; any other register reads as zero.
            let value = if ctx.Rcx as u32 <= 1 {
                let mut count = 0i64;
                // SAFETY: writes the counter to a local.
                unsafe { QueryPerformanceCounter(&mut count) };
                count as u64
            } else {
                0
            };
            ctx.Rax = value & 0xffff_ffff;
            ctx.Rdx = value >> 32;
        }
        Op::Rdpid { reg } => {
            // SAFETY: no arguments; reads the thread's processor number.
            let processor = unsafe { GetCurrentProcessorNumber() };
            let Some(r) = gpr(ctx, reg) else { return false };
            *r = u64::from(processor);
        }
        Op::Monitorx => {
            if patches_waits() && next.wrapping_sub(ctx.Rip) == 3 {
                // SAFETY: 3-byte `monitorx` replaced atomically by a 3-byte NOP.
                let _ = unsafe { replace_within_word(ctx.Rip, &[0x0f, 0x1f, 0x00]) };
            }
        }
        Op::Mwaitx => {
            if patches_waits() && next.wrapping_sub(ctx.Rip) == 3 {
                // SAFETY: 3-byte `mwaitx` replaced atomically by `pause; nop`.
                let _ = unsafe { replace_within_word(ctx.Rip, &[0xf3, 0x90, 0x90]) };
            }
            std::hint::spin_loop();
        }
        Op::Clwb { plain } => {
            let len = next.saturating_sub(ctx.Rip) as usize;
            // SAFETY: the instruction's bytes, which the processor fetched.
            let replaced = unsafe { jump_over(ctx.Rip, len) };
            // One that stays faults at every execution, and the title
            // writes whole buffers back with a loop of them: the caller
            // does such a loop in one exception, so it is left to the
            // caller wherever the caller knows it: in its plain encoding,
            // with enough of the page left for the caller to read.
            if !replaced && plain && PAGE - (ctx.Rip & (PAGE - 1)) >= CALLER_READS {
                return false;
            }
        }
        Op::Extrq { dst, field } => {
            // SAFETY: an exception's context carries the XMM registers.
            let xmm = unsafe { &mut ctx.Anonymous.FltSave.XmmRegisters };
            let (len, index) = match field {
                Field::Immediate { len, index } => (len, index),
                Field::Register(src) => match xmm.get(src) {
                    Some(s) => field_of(s.Low),
                    None => return false,
                },
            };
            let Some(d) = xmm.get_mut(dst) else {
                return false;
            };
            *d = M128A {
                Low: extrq(d.Low, len, index),
                High: 0,
            };
        }
        Op::Insertq { dst, src, field } => {
            // SAFETY: as above.
            let xmm = unsafe { &mut ctx.Anonymous.FltSave.XmmRegisters };
            let Some(&s) = xmm.get(src) else { return false };
            let (len, index) = match field {
                Field::Immediate { len, index } => (len, index),
                Field::Register(_) => field_of(s.High as u64),
            };
            let Some(d) = xmm.get_mut(dst) else {
                return false;
            };
            *d = M128A {
                Low: insertq(d.Low, s.Low, len, index),
                High: 0,
            };
        }
        Op::Replaced => return true,
    }
    ctx.Rip = next;
    true
}

/// The zeroing loop at `ctx.Rip`, `end` the address after its `jb`: runs
/// it to its end, region by region, or until a line that may not be written
/// or [`ZERO_BUDGET`]; then `Rip` stays at the `clzero` and the loop goes on
/// from there (with a fault of the processor's own at a line it may not
/// write). False when not even the first line may be written.
///
/// # Safety
/// As [`emulate`].
#[cfg(windows)]
unsafe fn zero(ctx: &mut CONTEXT, limit: u64, end: u64) -> bool {
    let mut rax = ctx.Rax;
    let mut flags = None;
    let mut zeroed = 0u64;
    let mut done = false;
    while zeroed < ZERO_BUDGET {
        let line = rax & !(LINE - 1);
        let Some(region_end) = writable_end(line) else {
            // Committed but write-protected (e.g. write-watch guard): zero one
            // line with a plain store so the guard's VEH can unprotect the page.
            if !unsafe { zero_through_fault(line) } {
                break;
            }
            let run = zero_loop_run(rax, limit, 1);
            zeroed += LINE;
            rax = run.rax;
            flags = Some(run.flags);
            if !run.more {
                done = true;
                break;
            }
            continue;
        };
        let fits = region_end.saturating_sub(line) / LINE;
        let run = zero_loop_run(rax, limit, fits.min((ZERO_BUDGET - zeroed) / LINE));
        let bytes = run.iterations * LINE;
        // SAFETY: `run.iterations` lines from `line`'s, which fit in the
        // writable region that holds it.
        unsafe { std::ptr::write_bytes(line as *mut u8, 0, bytes as usize) };
        zeroed += bytes;
        rax = run.rax;
        flags = Some(run.flags);
        if !run.more {
            done = true;
            break;
        }
    }
    let Some(flags) = flags else { return false };
    ZEROED.fetch_add(zeroed, Relaxed);
    ctx.Rax = rax;
    ctx.EFlags = (ctx.EFlags & !ARITHMETIC) | flags;
    if done {
        ctx.Rip = end;
    }
    true
}

/// The general register of this number in `ctx`.
#[cfg(windows)]
fn gpr(ctx: &mut CONTEXT, number: usize) -> Option<&mut u64> {
    Some(match number {
        0 => &mut ctx.Rax,
        1 => &mut ctx.Rcx,
        2 => &mut ctx.Rdx,
        3 => &mut ctx.Rbx,
        4 => &mut ctx.Rsp,
        5 => &mut ctx.Rbp,
        6 => &mut ctx.Rsi,
        7 => &mut ctx.Rdi,
        8 => &mut ctx.R8,
        9 => &mut ctx.R9,
        10 => &mut ctx.R10,
        11 => &mut ctx.R11,
        12 => &mut ctx.R12,
        13 => &mut ctx.R13,
        14 => &mut ctx.R14,
        15 => &mut ctx.R15,
        _ => return None,
    })
}

/// What Windows says of the region that holds `at`.
#[cfg(windows)]
fn query(at: u64) -> Option<MEMORY_BASIC_INFORMATION> {
    QUERIES.fetch_add(1, Relaxed);
    // SAFETY: the structure is plain data, which VirtualQuery fills.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: asks about an address, any address, into a local.
    (unsafe { VirtualQuery(at as *const _, &mut info, size) } != 0).then_some(info)
}

/// The end of the writable region that holds `at`, or None if `at` may not
/// be written. Writable: committed, read-write or execute-read-write (a
/// caching modifier aside; a guard page is not). Asks Windows only when the
/// thread remembers no such region.
#[cfg(windows)]
fn writable_end(at: u64) -> Option<u64> {
    let remembered = REGIONS.try_with(|r| {
        let mut regions = r.get();
        let end = regions.find(at);
        r.set(regions);
        end
    });
    if let Ok(Some(end)) = remembered {
        return Some(end);
    }
    let info = query(at)?;
    let protect = info.Protect & !(PAGE_NOCACHE | PAGE_WRITECOMBINE);
    if info.State != MEM_COMMIT || (protect != PAGE_READWRITE && protect != PAGE_EXECUTE_READWRITE)
    {
        return None;
    }
    let start = info.BaseAddress as u64;
    let end = start.saturating_add(info.RegionSize as u64);
    let _ = REGIONS.try_with(|r| {
        let mut regions = r.get();
        regions.remember(start, end);
        r.set(regions);
    });
    Some(end)
}

/// Whether the page after the one holding `rip` is readable, asked once per
/// address and thread.
#[cfg(windows)]
fn next_page_readable(rip: u64) -> bool {
    if let Ok(Some(readable)) = ANSWERS.try_with(|a| a.get().get(rip)) {
        return readable;
    }
    let page = (rip & !(PAGE - 1)).wrapping_add(PAGE);
    let readable = query(page).is_some_and(|info| {
        let readable = [
            PAGE_READONLY,
            PAGE_READWRITE,
            PAGE_WRITECOPY,
            PAGE_EXECUTE_READ,
            PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY,
        ];
        info.State == MEM_COMMIT
            && info.Protect & PAGE_GUARD == 0
            && readable.contains(&(info.Protect & 0xff))
    });
    let _ = ANSWERS.try_with(|a| {
        let mut answers = a.get();
        answers.put(rip, readable);
        a.set(answers);
    });
    readable
}

/// Zeroes one 64-byte line with ordinary stores when `writable_end` refused it
/// because the page is committed but write-protected (for example, a write-watch
/// guard page). Plain stores raise `STATUS_ACCESS_VIOLATION` so a write-watch
/// VEH can unprotect guarded pages, while genuinely read-only committed pages
/// still fault as an unhandled access violation (matching hardware `clzero`).
/// Returns `false` without writing for `MEM_FREE`, `MEM_RESERVE`, or
/// `PAGE_NOACCESS` pages so those remain unhandled illegal-instruction faults.
///
/// # Safety
/// `line` is 64-byte aligned and came from a faulting `clzero` instruction.
#[cfg(windows)]
unsafe fn zero_through_fault(line: u64) -> bool {
    let Some(info) = query(line) else {
        return false;
    };
    if info.State != MEM_COMMIT || (info.Protect & 0xff) == PAGE_NOACCESS {
        return false;
    }
    let ptr = line as *mut u64;
    // SAFETY: committed, non-NOACCESS page; any write-protection fault is
    // handled by the write-watch VEH just as a normal title store would be.
    for i in 0..8 {
        unsafe { ptr.add(i).write_volatile(0) };
    }
    true
}

/// Walks `VirtualQuery` over `MEM_FREE` regions within `jmp rel32` reach of
/// `at` and allocates a 64 KiB `PAGE_EXECUTE_READ` stub pool (W^X at rest).
/// Runs outside the `STUBS` mutex so `in_stubs()` never blocks behind allocation.
#[cfg(windows)]
fn alloc_near(at: u64) -> Option<usize> {
    const GRAN: usize = 64 << 10;
    const SPAN: usize = 0x7000_0000;
    let base = (at as usize) & !(GRAN - 1);
    let min_addr = base.saturating_sub(SPAN).max(GRAN);
    let max_addr = base.saturating_add(SPAN);
    let try_alloc = |candidate: usize| -> Option<usize> {
        let aligned = candidate.next_multiple_of(GRAN);
        if aligned < min_addr || aligned.saturating_add(STUBS_LEN) > max_addr {
            return None;
        }
        // SAFETY: reserves and commits free virtual memory at an aligned free slot.
        let got = unsafe {
            VirtualAlloc(
                aligned as *const _,
                STUBS_LEN,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READ,
            )
        } as usize;
        (got != 0).then_some(got)
    };
    // Probe forward from `base`, skipping whole existing regions via `VirtualQuery`.
    let mut cursor = base;
    while cursor < max_addr {
        let Some(info) = query(cursor as u64) else {
            break;
        };
        let region_end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if info.State == MEM_FREE {
            let start = cursor.max(info.BaseAddress as usize).next_multiple_of(GRAN);
            if start.saturating_add(STUBS_LEN) <= region_end {
                if let Some(got) = try_alloc(start) {
                    return Some(got);
                }
            }
        }
        if region_end <= cursor {
            break;
        }
        cursor = region_end;
    }
    // Probe backward from `base` if nothing was free above.
    let mut cursor = base;
    while cursor > min_addr {
        let probe = cursor.saturating_sub(GRAN);
        let Some(info) = query(probe as u64) else {
            break;
        };
        let region_base = info.BaseAddress as usize;
        let region_end = region_base.saturating_add(info.RegionSize);
        if info.State == MEM_FREE {
            let top = region_end.min(cursor) & !(GRAN - 1);
            if let Some(start) = top.checked_sub(STUBS_LEN) {
                if start >= region_base {
                    if let Some(got) = try_alloc(start) {
                        return Some(got);
                    }
                }
            }
        }
        if region_base >= cursor {
            break;
        }
        cursor = region_base;
    }
    None
}

/// RAII guard for a freshly reserved 64 KiB stub pool allocated outside `STUBS`:
/// calls `VirtualFree(..., MEM_RELEASE)` on drop unless committed into `StubStore`.
#[cfg(windows)]
struct PoolGuard {
    base: usize,
}

#[cfg(windows)]
impl PoolGuard {
    fn new(base: usize) -> Self {
        Self { base }
    }

    fn commit(mut self) -> usize {
        let base = self.base;
        self.base = 0;
        base
    }
}

#[cfg(windows)]
impl Drop for PoolGuard {
    fn drop(&mut self) {
        if self.base != 0 {
            // SAFETY: `self.base` was reserved/committed by `alloc_near` and never published in `STUBS`.
            unsafe { VirtualFree(self.base as *mut _, 0, MEM_RELEASE) };
        }
    }
}

/// Writes `body` into a `PAGE_EXECUTE_READ` stub pool reachable by `jmp rel32`
/// from `at`, reusing an already-built stub for `at` if one exists.
#[cfg(windows)]
fn put_stub(at: u64, body: impl FnOnce(u64) -> Option<[u8; CLZERO_STUB_LEN]>) -> Option<u64> {
    put_stub_with(&STUBS, at, alloc_near, body)
}

#[cfg(windows)]
fn put_stub_with(
    stubs: &std::sync::Mutex<StubStore>,
    at: u64,
    alloc_pool: impl FnOnce(u64) -> Option<usize>,
    body: impl FnOnce(u64) -> Option<[u8; CLZERO_STUB_LEN]>,
) -> Option<u64> {
    let reach = |place: usize| {
        jmp_rel32(at, place as u64).is_some()
            && jmp_rel32(at, (place + STUBS_LEN) as u64).is_some()
    };
    // Check for an existing stub or available pool under the lock first.
    let needs_pool = {
        let store = stubs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(_, stub)) = store.sites.iter().find(|&&(site, _)| site == at) {
            return Some(stub);
        }
        !store
            .pools
            .iter()
            .any(|&(place, used)| reach(place) && used + CLZERO_STUB_LEN <= STUBS_LEN)
    };
    // Allocate outside the `STUBS` lock so `in_stubs()` never stalls on `VirtualQuery`/`VirtualAlloc`.
    // `PoolGuard` releases the region if another thread wins the race or writing fails.
    let mut fresh_pool = if needs_pool {
        Some(PoolGuard::new(alloc_pool(at)?))
    } else {
        None
    };
    let mut store = stubs.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, stub)) = store.sites.iter().find(|&&(site, _)| site == at) {
        return Some(stub);
    }
    // Re-check whether another thread already made a reachable pool with room.
    let existing = store
        .pools
        .iter()
        .position(|&(place, used)| reach(place) && used + CLZERO_STUB_LEN <= STUBS_LEN);
    let stub = match existing {
        Some(room) => {
            let (place, used) = store.pools[room];
            (place + used) as u64
        }
        None => fresh_pool.as_ref()?.base as u64,
    };
    let code = body(stub)?;
    // Temporarily flip only the written range to RWX while copying, then restore
    // `PAGE_EXECUTE_READ` (W^X at rest, without ever removing execute permission
    // from live stubs in the same pool).
    let mut old = 0;
    // SAFETY: unexecuted range inside our allocated stub pool.
    let ok = unsafe {
        if VirtualProtect(stub as *const _, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            false
        } else {
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
            let flushed =
                FlushInstructionCache(GetCurrentProcess(), stub as *const _, code.len()) != 0;
            let _ = VirtualProtect(stub as *const _, code.len(), PAGE_EXECUTE_READ, &mut old);
            flushed
        }
    };
    if !ok {
        return None;
    }
    let advance = code.len().next_multiple_of(16);
    match existing {
        Some(room) => {
            store.pools[room].1 += advance;
        }
        None => {
            let base = fresh_pool.take().expect("fresh pool present").commit();
            store.pools.push((base, advance));
        }
    }
    store.sites.push((at, stub));
    Some(stub)
}

/// Replaces a 12-byte `clzero` loop at `at` with a 5-byte `jmp rel32` to a
/// plain-store stub when the jump fits inside a single aligned 8-byte word.
///
/// # Safety
/// `at` points to the 12-byte loop that just faulted.
#[cfg(windows)]
unsafe fn patch_clzero_loop(at: u64, loop_bytes: &[u8]) -> bool {
    if loop_bytes.len() != 12
        || (at & 7) > 3
        || REPLACING.load(std::sync::atomic::Ordering::Acquire)
    {
        return false;
    }
    // Standard 12-byte form: `0F 01 FC` (3B) + `48 83 C0 40` (4B) + `cmp rax, reg` (3B) + `72 F4` (2B).
    if loop_bytes[..7] != [0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc0, 0x40] || loop_bytes[10..12] != [0x72, 0xf4] {
        return false;
    }
    let cmp = [loop_bytes[7], loop_bytes[8], loop_bytes[9]];
    if !valid_clzero_cmp(cmp) {
        return false;
    }
    let Some(stub) = put_stub(at, |s| clzero_stub(at, s, cmp)) else {
        return false;
    };
    let Some(jump) = jmp_rel32(at, stub) else {
        return false;
    };
    // SAFETY: 5-byte `jmp rel32` fits inside one aligned 8-byte word (`(at & 7) <= 3`).
    unsafe { replace_within_word(at, &jump) }
}

/// Atomically replaces `replacement.len()` bytes (1..=8) at `at` when they lie
/// within a single aligned 8-byte word, so concurrent threads see either the
/// old instruction or the new bytes whole, never a torn instruction.
///
/// # Safety
/// `replacement.len()` bytes at `at` are executable code of this process.
#[cfg(windows)]
unsafe fn replace_within_word(at: u64, replacement: &[u8]) -> bool {
    if replacement.is_empty() || replacement.len() > 8 {
        return false;
    }
    let word = at & !7;
    let offset = (at - word) as usize;
    if offset + replacement.len() > 8 {
        return false;
    }
    let shift = 8 * offset;
    let mut value = 0u64;
    let mut mask = 0u64;
    for (i, &b) in replacement.iter().enumerate() {
        value |= u64::from(b) << (shift + 8 * i);
        mask |= 0xffu64 << (shift + 8 * i);
    }
    if REPLACING.swap(true, std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let mut old = 0;
    // SAFETY: an aligned 8-byte word of code, temporarily made RWX for a single
    // atomic read-modify-write, then restored and flushed.
    let replaced = unsafe {
        let writable = VirtualProtect(word as *const _, 8, PAGE_EXECUTE_READWRITE, &mut old) != 0;
        if writable {
            let cell = AtomicU64::from_ptr(word as *mut u64);
            let _ = cell.fetch_update(Relaxed, Relaxed, |v| Some((v & !mask) | value));
            VirtualProtect(word as *const _, 8, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, replacement.len());
        }
        writable
    };
    REPLACING.store(false, std::sync::atomic::Ordering::Release);
    replaced
}

/// Puts a short jump to the next instruction over the first two bytes of
/// the `len`-byte instruction at `at`, so that a `clwb` there does not fault
/// again.
///
/// # Safety
/// `len` bytes at `at` are code of the process.
#[cfg(windows)]
unsafe fn jump_over(at: u64, len: usize) -> bool {
    // `EB rel8`: the displacement counts from the jump's end.
    let Some(Ok(displacement)) = len.checked_sub(2).map(i8::try_from) else {
        return false;
    };
    // SAFETY: forwarded from caller.
    unsafe { replace_within_word(at, &[0xeb, displacement as u8]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clzero_stub_decodes_cleanly_and_jumps_past_loop() {
        let at = 0x1_4000_1000u64;
        let stub = 0x1_4010_0000u64;
        // `cmp rax, rdx` = 48 39 D0; `cmp rax, r8` = 4C 39 C0.
        for cmp in [[0x48, 0x39, 0xd0], [0x4c, 0x39, 0xc0]] {
            let code = clzero_stub(at, stub, cmp).expect("valid cmp form");
            let mut decoder = Decoder::with_ip(64, &code, stub, DecoderOptions::NONE);
            let mut last = iced_x86::Instruction::default();
            let mut count = 0;
            while decoder.can_decode() {
                last = decoder.decode();
                assert_eq!(decoder.last_error(), DecoderError::None);
                count += 1;
            }
            assert!(count >= 14);
            assert_eq!(last.code(), Code::Jmp_rel32_64);
            assert_eq!(last.near_branch_target(), at + 12);
        }
        // `cmp rax, rax` (48 39 C0) is rejected.
        assert!(clzero_stub(at, stub, [0x48, 0x39, 0xc0]).is_none());
    }

    #[test]
    fn classify_recognizes_patched_wait_instructions_as_replaced() {
        let nop3 = [0x0f, 0x1f, 0x00, 0x90];
        let pause_nop = [0xf3, 0x90, 0x90, 0x90];
        assert_eq!(classify(&nop3, 0x1000).op, Some(Op::Replaced));
        assert_eq!(classify(&pause_nop, 0x1000).op, Some(Op::Replaced));
    }

    #[cfg(windows)]
    #[test]
    fn replace_within_word_rejects_cross_boundary_writes() {
        let mut buf = [0x90u8; 16];
        let base = buf.as_mut_ptr() as u64;
        let aligned = (base + 7) & !7;
        // 5 bytes starting at offset 4 would cross the 8-byte boundary.
        assert!(!unsafe { replace_within_word(aligned + 4, &[0xe9, 0, 0, 0, 0]) });
        // 3 bytes starting at offset 6 would cross the 8-byte boundary.
        assert!(!unsafe { replace_within_word(aligned + 6, &[0x0f, 0x1f, 0x00]) });
    }

    #[cfg(windows)]
    #[test]
    fn put_stub_reuses_site_sets_rx_protection_and_patch_executes_live() {
        // Allocate an executable page holding a callable wrapper:
        //   mov rax, rcx        (48 89 C8)    -- start ptr
        //   [offset 8, aligned]: 12-byte clzero loop (`cmp rax, rdx`):
        //     clzero            (0F 01 FC)
        //     add rax, 0x40     (48 83 C0 40)
        //     cmp rax, rdx      (48 39 D0)
        //     jb -12            (72 F4)
        //   ret                 (C3)
        // Pad 5 NOPs before offset 8 so the 12-byte loop starts at an 8-byte aligned address.
        let page = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        } as *mut u8;
        assert!(!page.is_null());
        let code: [u8; 21] = [
            0x48, 0x89, 0xc8, // mov rax, rcx
            0x90, 0x90, 0x90, 0x90, 0x90, // pad to offset 8
            0x0f, 0x01, 0xfc, // clzero
            0x48, 0x83, 0xc0, 0x40, // add rax, 0x40
            0x48, 0x39, 0xd0, // cmp rax, rdx
            0x72, 0xf4, // jb -12
            0xc3, // ret
        ];
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            FlushInstructionCache(GetCurrentProcess(), page as *const _, code.len());
        }
        let loop_at = page as u64 + 8;
        let loop_bytes = &code[8..20];
        assert!(unsafe { patch_clzero_loop(loop_at, loop_bytes) });
        // Second call for the same site reuses the same stub address.
        let stub1 = put_stub(loop_at, |_| None).expect("reused stub");
        let stub2 = put_stub(loop_at, |_| None).expect("reused stub");
        assert_eq!(stub1, stub2);
        assert!(in_stubs(stub1));
        // Stub pool must be PAGE_EXECUTE_READ (W^X at rest).
        let info = query(stub1).expect("query stub");
        assert_eq!(info.Protect & 0xff, PAGE_EXECUTE_READ);
        // Classify must recognize the patched jmp rel32 as Op::Replaced.
        let patched = unsafe { std::slice::from_raw_parts(loop_at as *const u8, 12) };
        assert_eq!(classify(patched, loop_at).op, Some(Op::Replaced));

        // Execute the patched function live on a 256-byte buffer (4 cache lines).
        #[repr(align(64))]
        struct AlignedBuf([u8; 256]);
        let mut buf = AlignedBuf([0xAAu8; 256]);
        let start = buf.0.as_mut_ptr() as u64;
        let limit = start + 256;
        let f: extern "C" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(page) };
        let end_rax = f(start, limit);
        assert_eq!(end_rax, limit);
        assert!(buf.0.iter().all(|&b| b == 0));

        unsafe {
            VirtualFree(page as *mut _, 0, MEM_RELEASE);
        }
    }

    #[cfg(windows)]
    #[test]
    fn zero_through_fault_zeroes_committed_and_rejects_noaccess() {
        let rw = unsafe {
            VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
        } as *mut u8;
        assert!(!rw.is_null());
        unsafe { std::ptr::write_bytes(rw, 0xCC, 64) };
        assert!(unsafe { zero_through_fault(rw as u64) });
        assert!(unsafe { std::slice::from_raw_parts(rw, 64) }.iter().all(|&b| b == 0));

        // Flip to PAGE_NOACCESS: zero_through_fault must return false without writing.
        let mut old = 0;
        assert_ne!(unsafe { VirtualProtect(rw as *const _, 4096, PAGE_NOACCESS, &mut old) }, 0);
        assert!(!unsafe { zero_through_fault(rw as u64) });

        unsafe {
            VirtualFree(rw as *mut _, 0, MEM_RELEASE);
        }
    }

    #[cfg(windows)]
    #[test]
    fn put_stub_releases_unused_pool_on_same_site_and_room_races() {
        let anchor = put_stub_releases_unused_pool_on_same_site_and_room_races as *const () as usize as u64;
        let cmp = [0x48, 0x39, 0xd0];

        // 1. Same-site race: another thread records `site` while we are allocating outside the lock.
        let store = std::sync::Mutex::new(StubStore {
            pools: Vec::new(),
            sites: Vec::new(),
        });
        let mut leaked_candidate = 0usize;
        let winner_stub = anchor + 0x100;
        let got = put_stub_with(
            &store,
            anchor,
            |at| {
                let pool = alloc_near(at)?;
                leaked_candidate = pool;
                // Simulate winning thread publishing the same site before we re-lock.
                store.lock().unwrap().sites.push((at, winner_stub));
                Some(pool)
            },
            |s| clzero_stub(anchor, s, cmp),
        );
        assert_eq!(got, Some(winner_stub));
        assert_ne!(leaked_candidate, 0);
        assert!(store.lock().unwrap().pools.is_empty());
        assert_eq!(
            query(leaked_candidate as u64).expect("query released pool").State,
            MEM_FREE,
            "unused pool from same-site race must be released via VirtualFree"
        );

        // 2. Different-site race: another thread adds a reachable pool with room while we allocate.
        let store = std::sync::Mutex::new(StubStore {
            pools: Vec::new(),
            sites: Vec::new(),
        });
        let existing_pool = alloc_near(anchor).expect("existing pool");
        let mut redundant_pool = 0usize;
        let got = put_stub_with(
            &store,
            anchor,
            |at| {
                let pool = alloc_near(at)?;
                redundant_pool = pool;
                // Simulate another thread pushing a pool with room before we re-lock.
                store.lock().unwrap().pools.push((existing_pool, 0));
                Some(pool)
            },
            |s| clzero_stub(anchor, s, cmp),
        );
        assert_eq!(got, Some(existing_pool as u64));
        assert_eq!(store.lock().unwrap().pools.len(), 1);
        assert_eq!(
            query(redundant_pool as u64).expect("query redundant pool").State,
            MEM_FREE,
            "unused pool when existing pool already has room must be released"
        );
        unsafe { VirtualFree(existing_pool as *mut _, 0, MEM_RELEASE) };

        // 3. Concurrent multi-threaded same-site race: all threads get the exact same stub and
        // only one pool is retained; every losing thread's pool is freed.
        let store = std::sync::Arc::new(std::sync::Mutex::new(StubStore {
            pools: Vec::new(),
            sites: Vec::new(),
        }));
        let allocated = std::sync::Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let store = store.clone();
            let allocated = allocated.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                put_stub_with(
                    &store,
                    anchor,
                    |at| {
                        let pool = alloc_near(at)?;
                        allocated.lock().unwrap().push(pool);
                        // Force all threads that entered allocation to finish allocating before re-locking.
                        barrier.wait();
                        Some(pool)
                    },
                    |s| clzero_stub(anchor, s, cmp),
                )
            }));
        }
        let results: Vec<Option<u64>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let winner = results[0].expect("winner stub");
        assert!(results.iter().all(|&r| r == Some(winner)));
        let kept_pools = store.lock().unwrap().pools.clone();
        assert_eq!(kept_pools.len(), 1);
        let kept_base = kept_pools[0].0;
        for &pool in allocated.lock().unwrap().iter() {
            if pool != kept_base {
                assert_eq!(
                    query(pool as u64).expect("query losing pool").State,
                    MEM_FREE,
                    "losing thread's pool must be released via VirtualFree"
                );
            }
        }
        unsafe { VirtualFree(kept_base as *mut _, 0, MEM_RELEASE) };
    }

    #[cfg(windows)]
    #[test]
    fn patch_clzero_loop_rejects_unsupported_cmp_before_pool_alloc() {
        // `cmp rax, rax` (48 39 C0) is invalid and must return false immediately.
        let bad_loop: [u8; 12] = [
            0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc0, 0x40, 0x48, 0x39, 0xc0, 0x72, 0xf4,
        ];
        assert!(!valid_clzero_cmp([0x48, 0x39, 0xc0]));
        assert!(!unsafe { patch_clzero_loop(0x1_4000_0000, &bad_loop) });
    }
}
