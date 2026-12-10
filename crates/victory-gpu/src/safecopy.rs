//! Copies between our memory and the title's that fail instead of faulting.
//!
//! Title memory may be unmapped, remapped or made read-only by the title's
//! other threads while we copy it, so copies went through the kernel
//! (`ReadProcessMemory`, `NtWriteVirtualMemory`), which reports a missing
//! page instead of faulting: some 35,000 calls a frame, each of which locks
//! the pages it copies, 39 ms of kernel time on the submitting thread alone.
//!
//! [`copy`] is one `rep movsb` (32-byte SSE2 moves under [`small_copy`]'s
//! limit). Above it, copies *into write-combined memory* go by 128-byte AVX2
//! moves, ported from larp #3568, which measured ~5 GB/s for `rep movsb` into
//! write-combined upload memory on Zen 4/5 against 35-55 GB/s for those; that
//! result cannot be assumed for write-back memory, which keeps `rep movsb`
//! ([`avx_large_copy_for`], [`crate::watch::write_combined`]). A fault in it
//! is taken by the handler of [`crate::watch`] (`on_write`, the first in the
//! process), which opens a block we guard ourselves and lets the copy go on,
//! and otherwise sends it to its failing exit. `VICTORY_SAFE_COPY=0`: through
//! the kernel, as before; `VICTORY_COPY_AVX2=0`: `rep movsb` for the large
//! copies, as before.
//!
//! With `VICTORY_COPY_AVX2` on, the frame log's 5-second group prints what the
//! arm did ([`avx_line`]): the copy calls and bytes that went by it, and the
//! large copies it was not taken for and why (the destination's blocks not
//! marked write-combined, a range out of the marked blocks, or under the
//! 128-byte block). Every one of those counters stays zero while the switch is
//! off, and the line is silent.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

std::arch::global_asm!(
    ".globl victory_safe_copy",
    ".globl victory_safe_copy_at",
    ".globl victory_safe_copy_after",
    ".globl victory_safe_copy_failed",
    // rcx destination, rdx source, r8 bytes, r9 the small-copy limit
    // ([`small_copy`]), the fifth argument ([`copy_with_limit`]'s decision
    // [`avx_large_copy_for`]) whether the large copies go by 128-byte AVX2
    // moves (1) or `rep movsb` (0); eax: whether all were copied. A leaf that
    // leaves the stack alone (the two registers it must give back are kept in
    // volatile ones), so a stack walk through it works.
    "victory_safe_copy:",
    "mov r10, rsi",
    "mov r11, rdi",
    "mov rdi, rcx",
    "mov rsi, rdx",
    "mov rcx, r8",
    "victory_safe_copy_at:",
    // Under the limit ([`small_copy`]): 32-byte SSE2 moves, then 8-byte ones
    // and single bytes, all inside the fault range, so a fault leaves through
    // the failing exit as one in `rep movsb` does. `rep movsb` starts slowly
    // on Zen 2: 256-byte pieces went 3.9-6.0 GB/s against memcpy's 15-16 GB/s
    // (Darner's copy_costs on a Ryzen 7 3700X); from 4 KiB it is as fast as
    // anything (memory bound).
    "cmp rcx, r9",
    "jae 20f",
    "cmp rcx, 32",
    "jb 13f",
    "12:",
    "movdqu xmm0, xmmword ptr [rsi]",
    "movdqu xmm1, xmmword ptr [rsi + 16]",
    "movdqu xmmword ptr [rdi], xmm0",
    "movdqu xmmword ptr [rdi + 16], xmm1",
    "add rsi, 32",
    "add rdi, 32",
    "sub rcx, 32",
    "cmp rcx, 32",
    "jae 12b",
    "13:",
    "cmp rcx, 8",
    "jb 15f",
    "14:",
    "mov rax, qword ptr [rsi]",
    "mov qword ptr [rdi], rax",
    "add rsi, 8",
    "add rdi, 8",
    "sub rcx, 8",
    "cmp rcx, 8",
    "jae 14b",
    "15:",
    "test rcx, rcx",
    "jz victory_safe_copy_after",
    "16:",
    "mov al, byte ptr [rsi]",
    "mov byte ptr [rdi], al",
    "inc rsi",
    "inc rdi",
    "dec rcx",
    "jnz 16b",
    "jmp victory_safe_copy_after",
    // The rest ([`small_copy`]'s limit or more): 128-byte AVX2 moves when
    // [`avx_large_copy_for`] asks for them (`VICTORY_COPY_AVX2` and a
    // write-combined destination, larp #3568: into write-combined upload
    // memory `rep movsb` reaches ~5 GB/s on Zen 4/5 where these reach
    // 35-55 GB/s), `rep movsb` otherwise.
    "20:",
    "cmp qword ptr [rsp + 40], 0",
    "je 17f",
    "cmp rcx, 128",
    "jb 22f",
    // Align the destination to 32 bytes with an unaligned 32-byte head.
    "vmovdqu ymm0, ymmword ptr [rsi]",
    "vmovdqu ymmword ptr [rdi], ymm0",
    "mov rax, rdi",
    "and rax, 31",
    "mov r9, 32",
    "sub r9, rax",
    "add rsi, r9",
    "add rdi, r9",
    "sub rcx, r9",
    "cmp rcx, 128",
    "jb 22f",
    ".p2align 4",
    "21:",
    "vmovdqu ymm0, ymmword ptr [rsi]",
    "vmovdqu ymm1, ymmword ptr [rsi + 32]",
    "vmovdqu ymm2, ymmword ptr [rsi + 64]",
    "vmovdqu ymm3, ymmword ptr [rsi + 96]",
    "vmovdqa ymmword ptr [rdi], ymm0",
    "vmovdqa ymmword ptr [rdi + 32], ymm1",
    "vmovdqa ymmword ptr [rdi + 64], ymm2",
    "vmovdqa ymmword ptr [rdi + 96], ymm3",
    "add rsi, 128",
    "add rdi, 128",
    "sub rcx, 128",
    "cmp rcx, 128",
    "jae 21b",
    "22:",
    "cmp rcx, 32",
    "jb 23f",
    "vmovdqu ymm0, ymmword ptr [rsi]",
    "vmovdqu ymmword ptr [rdi], ymm0",
    "add rsi, 32",
    "add rdi, 32",
    "sub rcx, 32",
    "jmp 22b",
    "23:",
    "cmp rcx, 8",
    "jb 25f",
    "24:",
    "mov rax, qword ptr [rsi]",
    "mov qword ptr [rdi], rax",
    "add rsi, 8",
    "add rdi, 8",
    "sub rcx, 8",
    "cmp rcx, 8",
    "jae 24b",
    "25:",
    "test rcx, rcx",
    "jz 26f",
    "27:",
    "mov al, byte ptr [rsi]",
    "mov byte ptr [rdi], al",
    "inc rsi",
    "inc rdi",
    "dec rcx",
    "jnz 27b",
    "26:",
    "vzeroupper",
    "jmp victory_safe_copy_after",
    "17:",
    "rep movsb",
    "victory_safe_copy_after:",
    "mov eax, 1",
    "mov rsi, r10",
    "mov rdi, r11",
    "ret",
    "victory_safe_copy_failed:",
    // A fault can be taken inside the AVX2 loop: leave the upper halves clean,
    // as the successful exit does.
    "vzeroupper",
    "xor eax, eax",
    "mov rsi, r10",
    "mov rdi, r11",
    "ret",
    ".globl victory_safe_put",
    ".globl victory_safe_put_at",
    ".globl victory_safe_put_after",
    ".globl victory_safe_put_failed",
    // rcx destination, rdx what was there, r8 what is to be there, r9 blocks
    // of eight dwords: stores the dwords in which the two differ, and no
    // other byte. eax: whether all could be stored.
    "victory_safe_put:",
    "test r9, r9",
    "jz 4f",
    "vpcmpeqd ymm3, ymm3, ymm3",
    "2:",
    "vmovdqu ymm1, ymmword ptr [r8]",
    "vpcmpeqd ymm2, ymm1, ymmword ptr [rdx]",
    "vmovmskps eax, ymm2",
    "cmp eax, 255",
    "je 3f",
    "vpxor ymm2, ymm2, ymm3",
    "victory_safe_put_at:",
    "vpmaskmovd ymmword ptr [rcx], ymm2, ymm1",
    "victory_safe_put_after:",
    "nop",
    "3:",
    "add rcx, 32",
    "add rdx, 32",
    "add r8, 32",
    "dec r9",
    "jnz 2b",
    "vzeroupper",
    "4:",
    "mov eax, 1",
    "ret",
    "victory_safe_put_failed:",
    "vzeroupper",
    "xor eax, eax",
    "ret",
    ".globl victory_safe_merge",
    ".globl victory_safe_merge_at",
    ".globl victory_safe_merge_after",
    ".globl victory_safe_merge_failed",
    // rcx title memory, rdx what the card holds, r8 what it held when last
    // looked at, r9 blocks of 32 bytes, fifth where the two counts go. Where
    // a byte of the second differs from the third, it goes into title memory
    // (as whole dwords, and only dwords that then differ from what is there)
    // and into the third; each block of title memory is read just before it
    // is written. rax: the blocks left when a page of title memory could not
    // be read or written (0: all done). The counts: blocks in which the
    // second and third differed, dwords stored in title memory.
    "victory_safe_merge:",
    "xor r10d, r10d",
    "xor r11d, r11d",
    "test r9, r9",
    "jz 6f",
    "vpcmpeqd ymm5, ymm5, ymm5",
    "2:",
    "vmovdqu ymm0, ymmword ptr [rdx]",
    "vpcmpeqb ymm1, ymm0, ymmword ptr [r8]",
    "vpmovmskb eax, ymm1",
    "cmp eax, -1",
    "je 5f",
    "victory_safe_merge_at:",
    "vmovdqu ymm2, ymmword ptr [rcx]",
    "vpblendvb ymm3, ymm0, ymm2, ymm1",
    "vpcmpeqd ymm4, ymm3, ymm2",
    "vmovmskps eax, ymm4",
    "xor eax, 255",
    "jz 4f",
    "cmp eax, 255",
    "je 3f",
    "vpxor ymm4, ymm4, ymm5",
    "vpmaskmovd ymmword ptr [rcx], ymm4, ymm3",
    "jmp 7f",
    "3:",
    "vmovdqu ymmword ptr [rcx], ymm3",
    "victory_safe_merge_after:",
    "7:",
    "popcnt eax, eax",
    "add r11, rax",
    "4:",
    "inc r10",
    "vmovdqu ymmword ptr [r8], ymm0",
    "5:",
    "add rcx, 32",
    "add rdx, 32",
    "add r8, 32",
    "dec r9",
    "jnz 2b",
    "6:",
    "victory_safe_merge_failed:",
    "vzeroupper",
    "mov rax, qword ptr [rsp + 40]",
    "mov qword ptr [rax], r10",
    "mov qword ptr [rax + 8], r11",
    "mov rax, r9",
    "ret",
    ".globl victory_safe_changed",
    ".globl victory_safe_changed_at",
    ".globl victory_safe_changed_after",
    ".globl victory_safe_changed_failed",
    // rcx title memory, rdx what was last seen there, r8 records of 32
    // bytes, r9 a bit per record (zeroed by the caller): each record of
    // title memory is read once; where it differs from the one last seen it
    // goes over that one, and then its bit is set. eax: whether all could
    // be read (where one could not, those before it are done).
    "victory_safe_changed:",
    "xor r10d, r10d",
    "test r8, r8",
    "jz 3f",
    "2:",
    "victory_safe_changed_at:",
    "vmovdqu ymm0, ymmword ptr [rcx]",
    "victory_safe_changed_after:",
    "vpcmpeqb ymm1, ymm0, ymmword ptr [rdx]",
    "vpmovmskb eax, ymm1",
    "cmp eax, -1",
    "je 4f",
    "vmovdqu ymmword ptr [rdx], ymm0",
    "bts qword ptr [r9], r10",
    "4:",
    "add rcx, 32",
    "add rdx, 32",
    "inc r10",
    "cmp r10, r8",
    "jb 2b",
    "3:",
    "vzeroupper",
    "mov eax, 1",
    "ret",
    "victory_safe_changed_failed:",
    "vzeroupper",
    "xor eax, eax",
    "ret",
);

unsafe extern "system" {
    fn victory_safe_copy(dst: *mut u8, src: *const u8, len: usize, small: usize, avx: usize) -> u32;
    fn victory_safe_copy_at();
    fn victory_safe_copy_after();
    fn victory_safe_copy_failed();
    fn victory_safe_put(dst: *mut u8, was: *const u8, now: *const u8, blocks: usize) -> u32;
    fn victory_safe_put_at();
    fn victory_safe_put_after();
    fn victory_safe_put_failed();
    fn victory_safe_merge(title: *mut u8, now: *const u8, held: *mut u8, blocks: usize, counts: *mut [u64; 2]) -> usize;
    fn victory_safe_merge_at();
    fn victory_safe_merge_after();
    fn victory_safe_merge_failed();
    fn victory_safe_changed(title: *const u8, seen: *mut u8, records: usize, bits: *mut u64) -> u32;
    fn victory_safe_changed_at();
    fn victory_safe_changed_after();
    fn victory_safe_changed_failed();
}

/// The records of 32 bytes at `title` (`records` of them) that differ from
/// those in `seen`: each is read once, goes over the one in `seen`, and gets
/// its bit in `bits` (record n: bit n % 64 of word n / 64). False if a page
/// of title memory could not be read: then the records before it are done,
/// and the others are as they were.
///
/// # Safety
/// `seen` holds `records * 32` bytes of ours that nothing else reads or
/// writes meanwhile, and `bits` at least `records.div_ceil(64)` words, all
/// 0; `title` is as [`copy`]'s source. [`on`] must have been asked.
pub(crate) unsafe fn changed(title: *const u8, seen: *mut u8, records: usize, bits: &mut [u64]) -> bool {
    assert!(bits.len() >= records.div_ceil(64));
    // SAFETY: a fault reading title memory leaves through the failing exit
    // ([`failing_exit`]); the rest is the caller's.
    unsafe { victory_safe_changed(title, seen, records, bits.as_mut_ptr()) != 0 }
}

/// What [`merge`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Merged {
    /// Blocks of 32 bytes in which the card's bytes were new.
    pub(crate) new: u64,
    /// Dwords stored in title memory.
    pub(crate) dwords: u64,
    /// Whether title memory could be read and written wherever it had to be.
    pub(crate) there: bool,
}

/// What shaders wrote goes into title memory: every byte of `now` that
/// differs from the one in `held` goes to `title` and into `held`, every
/// other byte of both stays as it is. Title memory is read 32 bytes at a
/// time, each just before what changes of them is stored, and only the
/// dwords that change are stored (at ends that are no dword's, bytes): the
/// title's own threads may be writing those beside them.
///
/// Where title memory cannot be read or written, the rest of `held` takes
/// `now` if `take` says so (the caller has the card's bytes nowhere else),
/// else it stays.
///
/// # Safety
/// `now` and `held` are `len` bytes of ours, not overlapping, that nothing
/// else writes (but for `now` the card: it is read once); `title` is as
/// [`copy`]'s. The stretch lies in one page of 4 KiB of title memory. [`on`]
/// must have been asked.
pub(crate) unsafe fn merge(title: *mut u8, now: *const u8, held: *mut u8, len: usize, take: bool) -> Merged {
    let mut out = Merged { there: true, ..Merged::default() };
    let mut at = 0;
    while at < len {
        let address = title.addr() + at;
        let left = len - at;
        if !address.is_multiple_of(4) || left < 4 {
            // A dword only partly in the stretch: its bytes one by one.
            // SAFETY: inside the stretch.
            unsafe {
                let byte = now.add(at).read_volatile();
                let mut there = 0u8;
                if byte != held.add(at).read() {
                    out.new += 1;
                    let mut ok = copy(&mut there, title.add(at), 1);
                    if ok && there != byte {
                        ok = copy(title.add(at), &byte, 1);
                        out.dwords += u64::from(ok);
                    }
                    out.there &= ok;
                    if ok || take {
                        held.add(at).write(byte);
                    }
                }
            }
            at += 1;
            continue;
        }
        let into = address % 32;
        let mut counts = [0u64; 2];
        if into != 0 || left < 32 {
            // Part of a block: in a block of its own, equal beside the part.
            let n = (32 - into).min(left) & !3;
            let (mut new, mut old) = ([0u8; 32], [0u8; 32]);
            // SAFETY: inside the stretch; the block of title memory around
            // it lies in the same page, and nothing of it outside the part
            // is stored (the two arrays are equal there).
            unsafe {
                std::ptr::copy_nonoverlapping(now.add(at), new.as_mut_ptr().add(into), n);
                std::ptr::copy_nonoverlapping(held.add(at), old.as_mut_ptr().add(into), n);
                let stuck = victory_safe_merge(title.wrapping_add(at).wrapping_sub(into), new.as_ptr(), old.as_mut_ptr(), 1, &mut counts);
                out.there &= stuck == 0;
                let from = if stuck != 0 && take { new.as_ptr() } else { old.as_ptr() };
                std::ptr::copy_nonoverlapping(from.add(into), held.add(at), n);
            }
            at += n;
        } else {
            let blocks = left / 32;
            // SAFETY: whole blocks of the stretch.
            let stuck = unsafe { victory_safe_merge(title.add(at), now.add(at), held.add(at), blocks, &mut counts) };
            if stuck != 0 {
                out.there = false;
                if take {
                    let from = at + (blocks - stuck) * 32;
                    // SAFETY: the blocks that were not done.
                    unsafe { std::ptr::copy_nonoverlapping(now.add(from), held.add(from), stuck * 32) };
                }
            }
            at += blocks * 32;
        }
        out.new += counts[0];
        out.dwords += counts[1];
    }
    out
}

/// Whether the `len` bytes at `a` and `b` differ.
///
/// # Safety
/// Both are `len` bytes that can be read; the card may be writing them.
pub(crate) unsafe fn differ(a: *const u8, b: *const u8, len: usize) -> bool {
    use std::arch::x86_64::{__m256i, _mm256_loadu_si256, _mm256_or_si256, _mm256_setzero_si256, _mm256_testz_si256, _mm256_xor_si256};
    /// # Safety
    /// [`differ`]'s; the processor has AVX2 (as the code above assumes).
    #[target_feature(enable = "avx2")]
    unsafe fn blocks(a: *const u8, b: *const u8, n: usize) -> bool {
        let mut at = 0;
        while at < n {
            let mut any = _mm256_setzero_si256();
            for k in at..n.min(at + 4) {
                // SAFETY: block `k`, inside both.
                let (x, y) = unsafe {
                    (_mm256_loadu_si256(a.add(k * 32).cast::<__m256i>()), _mm256_loadu_si256(b.add(k * 32).cast::<__m256i>()))
                };
                any = _mm256_or_si256(any, _mm256_xor_si256(x, y));
            }
            if _mm256_testz_si256(any, any) == 0 {
                return true;
            }
            at += 4;
        }
        false
    }
    // SAFETY: the caller's.
    if unsafe { blocks(a, b, len / 32) } {
        return true;
    }
    // SAFETY: the bytes behind the blocks.
    (len / 32 * 32..len).any(|i| unsafe { a.add(i).read_volatile() != b.add(i).read_volatile() })
}

/// Puts `now` at `dst` where it differs from `was`, whole dwords (as `dst`
/// is aligned) and not a byte beside them: other threads may be writing
/// those. At the ends, single bytes of a dword only partly in the stretch.
/// False if a page could not be written; then some may have been.
///
/// # Safety
/// As [`copy`]'s.
pub(crate) unsafe fn put_changed(dst: *mut u8, was: &[u8], now: &[u8]) -> bool {
    assert_eq!(was.len(), now.len());
    let n = now.len();
    let head = dst.addr().wrapping_neg() & 3;
    let head = head.min(n);
    let blocks = (n - head) / 32;
    let tail = head + blocks * 32;
    let mut all = true;
    if blocks > 0 {
        // SAFETY: the two slices hold the blocks; the destination's faults
        // leave through the failing exit.
        all &= unsafe { victory_safe_put(dst.add(head), was[head..].as_ptr(), now[head..].as_ptr(), blocks) != 0 };
    }
    let single = |from: usize, to: usize| {
        let mut all = true;
        let mut i = from;
        while i < to {
            // A whole aligned dword, or the bytes there are of one.
            let len = (4 - (dst.addr() + i) % 4).min(to - i);
            if was[i..i + len] != now[i..i + len] {
                // SAFETY: inside the stretch.
                all &= unsafe { copy(dst.add(i), now[i..].as_ptr(), len) };
            }
            i += len;
        }
        all
    };
    all &= single(0, head);
    all &= single(tail, n);
    all
}

/// Whether copies are made here and not by the kernel.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_SAFE_COPY").is_none_or(|v| v != "0");
        if on {
            crate::watch::install();
            // The AVX2 arm's counters on the frame log's 5-second group (it
            // prints nothing itself while VICTORY_COPY_AVX2 is off).
            crate::recomp_mem::register_periodic_log(avx_line);
        }
        on
    })
}

/// Copies `len` bytes. False if a page of the source cannot be read or one
/// of the destination cannot be written; then some of the bytes may have
/// been copied.
///
/// # Safety
/// Of the two ranges, what is not title memory must be valid, and no Rust
/// reference may cover the destination. [`on`] must have been asked.
pub(crate) unsafe fn copy(dst: *mut u8, src: *const u8, len: usize) -> bool {
    // SAFETY: the caller's; the limit is the same for every call.
    unsafe { copy_with_limit(dst, src, len, small_copy()) }
}

/// [`copy`], with the small-copy limit given: copies under `limit` bytes go
/// by SSE2 moves and the rest by [`avx_large_copy_for`]'s method (`0`: all by
/// the large arm). Tests call it to try both methods on the same bytes.
///
/// # Safety
/// As [`copy`]'s.
unsafe fn copy_with_limit(dst: *mut u8, src: *const u8, len: usize, limit: usize) -> bool {
    let avx = avx_large_copy_for(dst, len, limit);
    // SAFETY: a fault on either side leaves through the failing exit
    // ([`failing_exit`]); the rest is the caller's.
    unsafe { copy_with_limit_avx(dst, src, len, limit, avx) }
}

/// [`copy_with_limit`] with the large copies' method given as well: `avx`
/// false forces `rep movsb`, true the AVX2 moves (tests try both).
///
/// # Safety
/// As [`copy`]'s.
unsafe fn copy_with_limit_avx(dst: *mut u8, src: *const u8, len: usize, limit: usize, avx: bool) -> bool {
    // SAFETY: as above.
    unsafe { victory_safe_copy(dst, src, len, limit, usize::from(avx)) != 0 }
}

/// What the AVX2 arm did since the last frame-log line ([`avx_line`]), and what
/// it was not taken for. [`avx_line`] takes (clears) them every 5 s; all stay
/// zero while `VICTORY_COPY_AVX2` is off, since [`avx_large_copy_for_with`]
/// counts nothing then.
struct AvxCounters {
    /// Copy calls that went by the arm (its 128-byte blocks) and their bytes.
    calls: AtomicU64,
    bytes: AtomicU64,
    /// Large copies not taken: no 64 KiB block of the destination is marked
    /// write-combined (ordinary write-back memory, or a heap not marked yet).
    unmarked: AtomicU64,
    /// Large copies not taken: the range reaches out of the marked blocks (the
    /// block-granular check over-approximates the container's edge).
    edge: AtomicU64,
    /// Large copies not taken: under the arm's 128-byte block (only reachable
    /// with `VICTORY_SMALL_COPY_KB=0`); the arm would take its 32-byte tail.
    below_128: AtomicU64,
}

impl AvxCounters {
    const fn new() -> AvxCounters {
        AvxCounters {
            calls: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            unmarked: AtomicU64::new(0),
            edge: AtomicU64::new(0),
            below_128: AtomicU64::new(0),
        }
    }
}

/// The process's AVX2 arm counters: [`avx_large_copy_for_with`] fills them,
/// [`avx_line`] prints and clears them.
static AVX: AvxCounters = AvxCounters::new();

/// Whether the `len` bytes to `dst` take the large arm's 128-byte AVX2 moves:
/// asked for (`VICTORY_COPY_AVX2`), long enough for the large arm (not under
/// `limit`), and into write-combined title memory.
///
/// The 35-55 GB/s that larp #3568 measured were into write-combined upload
/// memory on Zen 4/5; that result cannot be assumed for ordinary memory,
/// which keeps `rep movsb`, as before. The callers carry no destination class
/// (`crate::host::refresh::read_plain` writes into our write-back buffers,
/// `write_mapped` and `zero` into title memory, which is write-combined for
/// the title's upload heaps only), so the destination is classified where it
/// is known: [`crate::watch::write_combined`] is the same XMem write-combined
/// heap marking the title's own WC copies are skipped by (per 64 KiB block,
/// [`crate::watch::PAGE`], as the title's WC heaps are far larger). Its
/// bit-table check is one atomic word of lookups per 64 KiB block, and only
/// for copies already going by the large arm.
fn avx_large_copy_for(dst: *mut u8, len: usize, limit: usize) -> bool {
    avx_large_copy_for_with(dst, len, limit, avx_copy(), &AVX)
}

/// [`avx_large_copy_for`] with the switch's value and the counters given, so
/// that tests can count their own decisions (the switch is read once,
/// process-wide, in [`avx_copy`]). The decision is the same either way. A
/// *large* copy (`len` at or over `limit`, not 0) is counted in exactly one
/// bucket: taken by the arm when it is long enough for the 128-byte block and
/// its destination is wholly in marked write-combined blocks; otherwise not
/// taken, by the reason the 128-byte arm cannot run -- under 128 bytes, no
/// block of the destination marked write-combined, or a range that reaches out
/// of the marked blocks. Nothing is counted when the switch is off.
fn avx_large_copy_for_with(dst: *mut u8, len: usize, limit: usize, on: bool, counters: &AvxCounters) -> bool {
    if !on {
        return false;
    }
    let (start, end) = (dst.addr(), dst.addr().wrapping_add(len));
    let large = len >= limit && len != 0;
    let selected = large && crate::watch::write_combined(start, end);
    if large {
        if len < 128 {
            counters.below_128.fetch_add(1, Ordering::Relaxed);
        } else if selected {
            counters.calls.fetch_add(1, Ordering::Relaxed);
            counters.bytes.fetch_add(len as u64, Ordering::Relaxed);
        } else if any_block_write_combined(start, end) {
            counters.edge.fetch_add(1, Ordering::Relaxed);
        } else {
            counters.unmarked.fetch_add(1, Ordering::Relaxed);
        }
    }
    selected
}

/// Whether any 64 KiB block of `[start, end)` is marked write-combined: a range
/// [`crate::watch::write_combined`] refused is at the marked blocks' edge if
/// one of its blocks is marked, and ordinary memory if none is.
fn any_block_write_combined(start: usize, end: usize) -> bool {
    let block = crate::watch::PAGE;
    (start / block..end.div_ceil(block)).any(|n| crate::watch::write_combined(n * block, (n + 1) * block))
}

/// The AVX2 arm's line on the frame log's 5-second group: how many copy calls
/// took it and how many bytes they copied, and what the large copies were not
/// taken for. Printed only while `VICTORY_COPY_AVX2` is on; silent when it is
/// off. Registered in [`on`], so the line joins the periodic lines the frame
/// log already prints.
fn avx_line(frames: f64) {
    if !avx_copy() {
        return;
    }
    let [calls, bytes, unmarked, edge, below] = [
        AVX.calls.swap(0, Ordering::Relaxed),
        AVX.bytes.swap(0, Ordering::Relaxed),
        AVX.unmarked.swap(0, Ordering::Relaxed),
        AVX.edge.swap(0, Ordering::Relaxed),
        AVX.below_128.swap(0, Ordering::Relaxed),
    ];
    let f = frames.max(1.0);
    let mb = bytes as f64 / (1u64 << 20) as f64;
    tracing::info!(
        target: victory_core::logging::STATS_TARGET,
        "safe copies by the AVX2 arm (VICTORY_COPY_AVX2=1): {calls} calls ({:.1} a frame), {mb:.2} MB ({:.3} MB a \
         frame); large copies into write-combined memory taken by it {calls}, not taken {} ({unmarked} container/block \
         not marked write-combined, {edge} block edge, {below} under 128 bytes)",
        calls as f64 / f,
        mb / f,
        unmarked + edge + below
    );
}

/// Whether the large copies into write-combined memory go by 128-byte AVX2
/// moves (`VICTORY_COPY_AVX2=0`: by `rep movsb`, as before; A/B-able). On by
/// default: the rest of this module assumes AVX2 anyway
/// (`victory_safe_changed`, `victory_safe_put`).
fn avx_copy() -> bool {
    crate::toggled!("VICTORY_COPY_AVX2")
}

/// [`avx_copy`] for a value of `VICTORY_COPY_AVX2`: off only for `0`.
#[cfg(test)]
fn avx_copy_from(value: Option<&str>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// The small-copy limit unless `VICTORY_SMALL_COPY_KB` says otherwise: 1024
/// bytes, Darner's measured value (`rep movsb` copied 256-byte pieces at
/// 3.9-6.0 GB/s against a plain memcpy's 15-16 GB/s; from 4 KiB the two were
/// alike, on a Ryzen 7 3700X).
const SMALL_COPY_DEFAULT: usize = 1024;

/// Copies under this many bytes go by SSE2 moves, the rest by `rep movsb`
/// (`VICTORY_SMALL_COPY_KB=<KiB>`, at least 16, `0`: all by `rep movsb`, as
/// before). Unset: [`SMALL_COPY_DEFAULT`].
fn small_copy() -> usize {
    static BYTES: OnceLock<usize> = OnceLock::new();
    *BYTES.get_or_init(|| small_copy_from(std::env::var("VICTORY_SMALL_COPY_KB").ok().as_deref()))
}

/// [`small_copy`] for a value of `VICTORY_SMALL_COPY_KB`: 0 for `0`; KiB
/// clamped to at least 16 otherwise; [`SMALL_COPY_DEFAULT`] when unset or not
/// a number.
fn small_copy_from(value: Option<&str>) -> usize {
    match value.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => 0,
        Some(kib) => kib.max(16).saturating_mul(1024),
        None => SMALL_COPY_DEFAULT,
    }
}

/// For the fault handler: where a fault at instruction `at` is to go on, if
/// it is [`copy`]'s.
pub(crate) fn failing_exit(at: usize) -> Option<usize> {
    let (from, to) = (victory_safe_copy_at as *const () as usize, victory_safe_copy_after as *const () as usize);
    if (from..to).contains(&at) {
        return Some(victory_safe_copy_failed as *const () as usize);
    }
    let (from, to) = (victory_safe_put_at as *const () as usize, victory_safe_put_after as *const () as usize);
    if (from..to).contains(&at) {
        return Some(victory_safe_put_failed as *const () as usize);
    }
    let (from, to) = (victory_safe_changed_at as *const () as usize, victory_safe_changed_after as *const () as usize);
    if (from..to).contains(&at) {
        return Some(victory_safe_changed_failed as *const () as usize);
    }
    let (from, to) = (victory_safe_merge_at as *const () as usize, victory_safe_merge_after as *const () as usize);
    (from..to).contains(&at).then_some(victory_safe_merge_failed as *const () as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
        VirtualQuery,
    };

    struct Pages(*mut u8, usize);

    impl Pages {
        fn new(len: usize) -> Pages {
            // SAFETY: plain allocation.
            let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
            assert!(!at.is_null());
            Pages(at.cast(), len)
        }
        fn fill(&self) {
            for i in 0..self.1 {
                // SAFETY: inside the allocation.
                unsafe { self.0.add(i).write((i * 31 + 7) as u8) };
            }
        }
    }

    impl Drop for Pages {
        fn drop(&mut self) {
            // SAFETY: our allocation.
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn copies_every_length_and_alignment() {
        assert!(on());
        let (a, b) = (Pages::new(1 << 16), Pages::new(1 << 16));
        a.fill();
        for len in [0usize, 1, 3, 4, 8, 31, 64, 255, 4095, 4096, 4097, 60_000] {
            for (da, sa) in [(0usize, 0usize), (1, 0), (0, 3), (5, 2)] {
                // SAFETY: inside the two allocations.
                unsafe {
                    std::ptr::write_bytes(b.0, 0xEE, b.1);
                    assert!(copy(b.0.add(da), a.0.add(sa), len));
                    let (to, from) = (std::slice::from_raw_parts(b.0, b.1), std::slice::from_raw_parts(a.0, a.1));
                    assert_eq!(to[da..da + len], from[sa..sa + len]);
                    assert!(to[..da].iter().chain(&to[da + len..]).all(|&x| x == 0xEE));
                }
            }
        }
    }

    /// The switch: unset is Darner's 1024 bytes, `0` turns the small method
    /// off, values are KiB and at least 16, and anything else is the default.
    #[test]
    fn the_small_copy_limit_is_read_or_the_default() {
        assert_eq!(small_copy_from(None), SMALL_COPY_DEFAULT);
        for junk in ["", " ", "x", "-16", "16.0", "0x10"] {
            assert_eq!(small_copy_from(Some(junk)), SMALL_COPY_DEFAULT, "{junk:?}");
        }
        assert_eq!(small_copy_from(Some("0")), 0);
        // At least 16 KiB: a smaller number is raised, not made smaller.
        assert_eq!(small_copy_from(Some("1")), 16 << 10);
        assert_eq!(small_copy_from(Some("16")), 16 << 10);
        assert_eq!(small_copy_from(Some(" 32 ")), 32 << 10);
        assert_eq!(small_copy_from(Some("1024")), 1 << 20);
        // The large copies' method: AVX2 moves unless the switch is `0`.
        assert!(avx_copy_from(None));
        for on in ["1", " 1 ", "yes", ""] {
            assert!(avx_copy_from(Some(on)), "{on:?}");
        }
        assert!(!avx_copy_from(Some("0")));
    }

    /// Both methods copy the same bytes at every length and alignment: the
    /// small path is SSE2 moves up to its limit, the large one `rep movsb` or
    /// the AVX2 moves (larp #3568), whichever is asked for.
    #[test]
    fn both_copy_methods_copy_identical_bytes() {
        assert!(on());
        let (a, b) = (Pages::new(1 << 16), Pages::new(1 << 16));
        a.fill();
        for len in [
            0usize, 1, 3, 7, 8, 9, 16, 17, 31, 32, 33, 63, 64, 65, 100, 127, 128, 129, 255, 256,
            511, 512, 513, 1023, 1024, 1025, 4096, 4097, 60_000,
        ] {
            for (da, sa) in [(0usize, 0usize), (1, 0), (0, 3), (5, 2), (31, 1), (32, 7)] {
                // 0: all by `rep movsb`/AVX2; usize::MAX: all by SSE2 moves.
                // Each of those with the AVX2 moves off and on.
                for (limit, avx) in [(0usize, false), (0, true), (usize::MAX, false), (usize::MAX, true)] {
                    // SAFETY: inside the two allocations.
                    unsafe {
                        std::ptr::write_bytes(b.0, 0xEE, b.1);
                        let done = copy_with_limit_avx(b.0.add(da), a.0.add(sa), len, limit, avx);
                        assert!(done, "limit {limit} avx {avx} len {len}");
                        let to = std::slice::from_raw_parts(b.0, b.1);
                        let from = std::slice::from_raw_parts(a.0, a.1);
                        assert_eq!(to[da..da + len], from[sa..sa + len], "limit {limit} avx {avx} len {len}");
                        assert!(
                            to[..da].iter().chain(&to[da + len..]).all(|&x| x == 0xEE),
                            "limit {limit} avx {avx} len {len} bytes beside the copy"
                        );
                    }
                }
            }
        }
    }

    /// A size as the throughput table prints it: `4 KiB`, `64 KiB`, `1 MiB`,
    /// `16 MiB`.
    fn size_label(len: usize) -> String {
        if len >= 1 << 20 {
            format!("{} MiB", len >> 20)
        } else {
            format!("{} KiB", len >> 10)
        }
    }

    /// Throughput of the large-copy arm's two instruction paths on ordinary
    /// (write-back) memory, by size and alignment.
    ///
    /// Userland cannot allocate write-combined memory: that takes a WDDM
    /// driver mapping physical pages for the process (`MmMapIoSpace`,
    /// `MmAllocateContiguousMemorySpecifyCache`), which `VirtualAlloc` does
    /// not do, so every allocation here is write-back. The arm exists for
    /// write-combined memory, where larp #3568 measured `rep movsb` at ~5 GB/s
    /// against 35-55 GB/s for these 128-byte moves (Zen 4/5); write-combined
    /// memory cannot be checked from a test, so **the write-combined-vs-write-back
    /// comparison still needs a title run** (the `VICTORY_COPY_AVX2=0` and on
    /// arms, and the frame log's `safe copies by the AVX2 arm` line, as #464's
    /// walk gate did). This measures the two instruction paths on the memory a
    /// test can have: ordinary write-back memory.
    ///
    /// Both arms copy the same bytes at every size and alignment (asserted).
    /// The rates are printed, never asserted, so the default suite stays
    /// deterministic and this is `#[ignore]`d; the numbers are the running
    /// profile's, so compare the two columns rather than the absolute values.
    /// The rows up to 1 MiB stay in the caches on a desktop CPU and so show
    /// the instruction paths; only the 16 MiB rows are memory-bound.
    /// Run it with `cargo test -p victory-gpu --lib safecopy -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "throughput table, no timing assertions: run with --ignored --nocapture"]
    fn large_copy_throughput_by_size_and_alignment() {
        use std::time::Instant;
        assert!(on());
        // The arm's own block is 128 bytes, so 4 KiB is already well over it;
        // 16 MiB stands for the multi-megabyte copies the title's uploads
        // reach.
        const SIZES: [usize; 4] = [4 << 10, 64 << 10, 1 << 20, 16 << 20];
        // 0 and 64 put a 32-byte-aligned destination in front of the AVX2
        // loop's aligned blocks, 1 its unaligned head; 4096 is page aligned.
        const ALIGNMENTS: [usize; 4] = [0, 1, 64, 4096];
        // About 256 MiB copied by each arm at each size and alignment: long
        // enough for a stable rate at 4 KiB, short enough that the ignored run
        // stays seconds.
        const BYTES: usize = 256 << 20;
        let biggest = SIZES[SIZES.len() - 1];
        let (a, b) = (Pages::new(biggest + 4096), Pages::new(biggest + 4096));
        a.fill();
        println!(
            "large copies, ordinary write-back memory only: userland cannot allocate write-combined \
             memory, so the write-combined comparison still needs a title run (VICTORY_COPY_AVX2=0/1 \
             and the `safe copies by the AVX2 arm` frame-log line)"
        );
        println!("rows up to 1 MiB stay in the caches; the 16 MiB rows are memory-bound");
        println!(
            "{:>6}  {:>5}  {:>11}  {:>9}  {:>8}",
            "size", "align", "rep movsb", "AVX2", "AVX2/rep"
        );
        for &len in &SIZES {
            for &align in &ALIGNMENTS {
                let mut rate = [0.0f64; 2];
                for (avx, slot) in [(false, 0usize), (true, 1)] {
                    // Copy once before timing, so both arms start from the same
                    // bytes and every destination page has been faulted in.
                    // SAFETY: inside both allocations (`align + len` is).
                    let done =
                        unsafe { copy_with_limit_avx(b.0.add(align), a.0.add(align), len, 0, avx) };
                    assert!(done, "len {len} align {align} avx {avx}");
                    let iterations = (BYTES / len).max(8);
                    let start = Instant::now();
                    let mut all = true;
                    for _ in 0..iterations {
                        // SAFETY: as above; the large arm in either method.
                        all &= unsafe {
                            copy_with_limit_avx(b.0.add(align), a.0.add(align), len, 0, avx)
                        };
                    }
                    let seconds = start.elapsed().as_secs_f64();
                    rate[slot] = (len * iterations) as f64 / seconds / 1e6;
                    assert!(all, "len {len} align {align} avx {avx}: a copy failed");
                    // Correctness only: the bytes, never the time.
                    // SAFETY: inside both allocations; this arm's copies are done.
                    let (to, from) = unsafe {
                        (
                            std::slice::from_raw_parts(b.0, b.1),
                            std::slice::from_raw_parts(a.0, a.1),
                        )
                    };
                    assert_eq!(
                        to[align..align + len],
                        from[align..align + len],
                        "len {len} align {align} avx {avx}: the bytes"
                    );
                }
                println!(
                    "{:>6}  {:>5}  {:>8.1} MB/s  {:>6.1} MB/s  {:>7.2}x",
                    size_label(len),
                    align,
                    rate[0],
                    rate[1],
                    rate[1] / rate[0]
                );
            }
        }
    }

    /// A page that is not there fails the copy by either method, and the
    /// pages beside it still go through.
    #[test]
    fn both_copy_methods_fail_a_missing_page() {
        assert!(on());
        let (a, b) = (Pages::new(2 << 12), Pages::new(2 << 12));
        a.fill();
        let mut old = 0;
        for (limit, avx) in [(0usize, false), (0, true), (usize::MAX, false), (usize::MAX, true)] {
            // SAFETY: pages of our allocations; the source's second is gone.
            unsafe {
                assert!(copy(b.0, a.0, 4096));
                VirtualProtect(a.0.add(4096).cast(), 4096, PAGE_NOACCESS, &mut old);
                assert!(!copy_with_limit_avx(b.0, a.0, 8192, limit, avx), "limit {limit} avx {avx}");
                assert!(!copy_with_limit_avx(b.0.add(1), a.0.add(4000), 1200, limit, avx), "limit {limit} avx {avx}");
                assert!(copy_with_limit_avx(b.0, a.0, 4096, limit, avx), "limit {limit} avx {avx}");
                VirtualProtect(a.0.add(4096).cast(), 4096, PAGE_READWRITE, &mut old);
                assert!(copy_with_limit_avx(b.0, a.0, 8192, limit, avx), "limit {limit} avx {avx}");
            }
        }
    }

    /// The AVX2 large copy is asked for only into write-combined memory:
    /// ordinary memory keeps `rep movsb` (larp #3568's write-combined result
    /// does not carry over to it), a range only partly write-combined keeps it
    /// too, and under the small-copy limit the large arm is not reached.
    #[test]
    fn avx_large_copies_go_only_into_write_combined_memory() {
        assert!(on());
        let ordinary = Pages::new(1 << 12);
        let wc = Pages::new(1 << 12);
        // The title's write-combined heaps are marked like this by the XMem
        // hooks (`victory_hle`'s `xmem`). The marking is monotonic for the
        // process, as in `finals`' test, and it only picks the instruction
        // path: both arms copy the same bytes and are tested here.
        crate::watch::title_memory_write_combined(wc.0.addr(), wc.1);
        assert!(crate::watch::write_combined(wc.0.addr(), wc.0.addr() + wc.1));
        assert!(!avx_large_copy_for(ordinary.0, 4096, 1024), "ordinary memory must keep rep movsb");
        assert_eq!(avx_large_copy_for(wc.0, 4096, 1024), avx_copy(), "write-combined memory takes the switch's arm");
        // The marking is per 64 KiB block (`watch::PAGE`): inside a marked
        // block the large arm is taken, but a range that reaches out of it is
        // ordinary, so every block of the range must be marked.
        let mixed = Pages::new(3 << 16);
        crate::watch::title_memory_write_combined(mixed.0.addr(), 64 << 10);
        assert_eq!(avx_large_copy_for(mixed.0, 4096, 1024), avx_copy(), "a marked block takes the switch's arm");
        // One page short of the next block, reaching 4 KiB into it.
        // SAFETY: inside the allocation.
        let out = unsafe { mixed.0.add((64 << 10) - 4096) };
        assert!(!avx_large_copy_for(out, 8192, 1024), "a range out of the marked block must keep rep movsb");
        // Under the small-copy limit it is the SSE2 arm, not this one.
        assert!(!avx_large_copy_for(ordinary.0, 1023, 1024), "under the limit is the small arm");
        // The marking is process-wide and monotonic: keep the marked pages
        // mapped, so a parallel test that allocates cannot get their blocks back
        // and find them write-combined.
        std::mem::forget((wc, mixed));
    }

    /// The accounting the frame log's AVX2 line reads: a large copy into marked
    /// write-combined memory is one AVX2 call and its bytes; one into ordinary
    /// memory is a large copy the arm was not taken for, counted by its reason
    /// (no block marked), as is a range out of the marked block (block edge) and
    /// a copy under the 128-byte block (size); and with the switch off nothing
    /// is counted at all.
    #[test]
    fn avx_accounting_counts_the_arm_and_the_reasons_it_was_not_taken() {
        assert!(on());
        let wc = Pages::new(1 << 16);
        let ordinary = Pages::new(1 << 16);
        crate::watch::title_memory_write_combined(wc.0.addr(), wc.1);
        let stats = AvxCounters::new();
        let counts = |stats: &AvxCounters| {
            [
                stats.calls.load(Ordering::Relaxed),
                stats.bytes.load(Ordering::Relaxed),
                stats.unmarked.load(Ordering::Relaxed),
                stats.edge.load(Ordering::Relaxed),
                stats.below_128.load(Ordering::Relaxed),
            ]
        };
        // 4 KiB into marked write-combined memory: the arm is taken, counted.
        assert!(avx_large_copy_for_with(wc.0, 4096, 1024, true, &stats));
        assert_eq!(counts(&stats), [1, 4096, 0, 0, 0]);
        // 4 KiB into ordinary memory: not taken, and no block of it is marked.
        assert!(!avx_large_copy_for_with(ordinary.0, 4096, 1024, true, &stats));
        assert_eq!(counts(&stats), [1, 4096, 1, 0, 0]);
        // One page short of the next block, reaching 4 KiB into it: the range
        // is refused at the marked block's edge, not as ordinary memory.
        let mixed = Pages::new(3 << 16);
        crate::watch::title_memory_write_combined(mixed.0.addr(), 64 << 10);
        // SAFETY: inside the allocation (address arithmetic only).
        let out = unsafe { mixed.0.add((64 << 10) - 4096) };
        assert!(!avx_large_copy_for_with(out, 8192, 1024, true, &stats));
        assert_eq!(counts(&stats), [1, 4096, 1, 1, 0]);
        // Under the 128-byte block (only reachable with the small-copy limit
        // under it): the 128-byte arm cannot run, and that is the reason counted.
        assert!(avx_large_copy_for_with(wc.0, 64, 0, true, &stats));
        assert_eq!(counts(&stats), [1, 4096, 1, 1, 1]);
        // Switch off: neither the arm nor a reason is counted, whatever the
        // destination or size.
        let off = AvxCounters::new();
        for (at, len, limit) in [(wc.0, 4096usize, 1024usize), (ordinary.0, 4096, 1024), (wc.0, 64, 0)] {
            assert!(!avx_large_copy_for_with(at, len, limit, false, &off), "the switch is off");
        }
        assert_eq!(counts(&off), [0, 0, 0, 0, 0]);
        // Copies under the small-copy limit are not this arm's at all.
        assert!(!avx_large_copy_for_with(ordinary.0, 1023, 1024, true, &stats));
        assert_eq!(counts(&stats), [1, 4096, 1, 1, 1]);
        // As in the WC-selection test: the marking is process-wide and
        // monotonic, so the marked pages stay mapped for the test process.
        std::mem::forget((wc, mixed));
    }

    /// Whether the code at `at` runs `vzeroupper` (`C5 F8 77`: VEX.128, map
    /// 0F, opcode 77, its only encoding) within its first instructions. The
    /// successful exit of a copy runs it, and so must the failing one: a fault
    /// taken inside the AVX2 loop leaves the upper YMM halves dirty, and the
    /// SSE code after the copy would pay for them.
    fn clears_ymms(at: usize) -> bool {
        // SAFETY: `at` is a code address of this module (the copy's exits).
        let code = unsafe { std::slice::from_raw_parts(at as *const u8, 16) };
        code.windows(3).any(|bytes| bytes == [0xC5, 0xF8, 0x77])
    }

    /// A fault taken inside the AVX2 large copy, and in the non-AVX arm, leaves
    /// through the failing exit: the call fails, the bytes the copy got to
    /// before the fault are right, none after it is written, no byte is half a
    /// block's, the guard page stays one, and the exit clears the upper YMM
    /// halves instead of leaving them dirty.
    #[test]
    fn a_large_copy_fault_exit_keeps_the_destination_and_clears_the_ymms() {
        assert!(on());
        let source = Pages::new(2 << 12);
        source.fill();
        let mut old = 0;
        // SAFETY: the second page of our allocation becomes a guard page.
        unsafe {
            assert_ne!(
                VirtualProtect(source.0.add(4096).cast(), 4096, PAGE_READWRITE | PAGE_GUARD, &mut old),
                0
            );
        }
        let dst = Pages::new(3 << 12);
        for avx in [true, false] {
            for (da, sa) in [(0usize, 0usize), (3, 0), (0, 5)] {
                // The source is two pages, the second a guard page: the copy
                // walks into it and fails.
                let len = 8192 - sa;
                // How much the copy is sure to have done before its fault (the
                // AVX2 loop takes its whole 128-byte block, so up to that less).
                let copied = 4096 - sa - 128;
                // SAFETY: both allocations are ours.
                unsafe {
                    std::ptr::write_bytes(dst.0, 0xEE, dst.1);
                    let done = copy_with_limit_avx(dst.0.add(da), source.0.add(sa), len, 0, avx);
                    assert!(!done, "avx {avx} da {da} sa {sa}: the guard page must fail the copy");
                    let from = std::slice::from_raw_parts(source.0, 4096);
                    let to = std::slice::from_raw_parts(dst.0, dst.1);
                    assert!(to[..da].iter().all(|&x| x == 0xEE), "avx {avx} da {da} sa {sa}: before the copy");
                    // What the copy got to before the fault is there ...
                    assert_eq!(
                        to[da..da + copied],
                        from[sa..sa + copied],
                        "avx {avx} da {da} sa {sa}: before the fault"
                    );
                    // ... nothing past where the guard page starts is ...
                    assert!(
                        to[da + (4096 - sa)..].iter().all(|&x| x == 0xEE),
                        "avx {avx} da {da} sa {sa}: written past the fault"
                    );
                    // ... and no byte of what was written is a torn half.
                    for i in 0..(4096 - sa) {
                        let byte = to[da + i];
                        assert!(byte == from[sa + i] || byte == 0xEE, "avx {avx} da {da} sa {sa} byte {i}: {byte:#x}");
                    }
                }
                assert!(guarded(source.0.addr() + 4096), "avx {avx} da {da} sa {sa}: the guard flag was consumed");
            }
        }
        // The successful exit clears the YMMs; so must the failing one.
        assert!(
            clears_ymms(victory_safe_copy_failed as *const () as usize),
            "vzeroupper was skipped on the failing exit"
        );
    }

    /// The records that differ get their bits and go over those last seen;
    /// a page that is not there fails, with the records before it done.
    #[test]
    fn changed_records_are_found_and_taken() {
        assert!(on());
        let pages = Pages::new(3 << 12);
        pages.fill();
        let records: usize = (3 << 12) / 32;
        // SAFETY: inside the allocation.
        let title = unsafe { std::slice::from_raw_parts(pages.0, pages.1) }.to_vec();
        let mut seen = title.clone();
        let mut differ = Vec::new();
        for n in [0usize, 1, 63, 64, 65, 200, 383] {
            seen[n * 32 + n % 32] ^= 0x11;
            differ.push(n);
        }
        let mut bits = vec![0u64; records.div_ceil(64)];
        // SAFETY: inside the allocation; `seen` and `bits` are ours.
        assert!(unsafe { changed(pages.0, seen.as_mut_ptr(), records, &mut bits) });
        let found: Vec<usize> = (0..records).filter(|n| bits[n / 64] >> (n % 64) & 1 != 0).collect();
        assert_eq!(found, differ);
        assert_eq!(seen, title);
        bits.fill(0);
        // SAFETY: as above.
        assert!(unsafe { changed(pages.0, seen.as_mut_ptr(), records, &mut bits) });
        assert!(bits.iter().all(|&b| b == 0));
        // The second page is not there: records 0 and 200 (on the third) differ.
        for n in [0usize, 200] {
            seen[n * 32] ^= 0x22;
        }
        // SAFETY: a page of our allocation.
        unsafe { VirtualFree(pages.0.add(4096).cast(), 4096, MEM_DECOMMIT) };
        let mut bits = vec![0u64; records.div_ceil(64)];
        // SAFETY: as above; the page that is not there fails the call.
        assert!(!unsafe { changed(pages.0, seen.as_mut_ptr(), records, &mut bits) });
        let found: Vec<usize> = (0..records).filter(|n| bits[n / 64] >> (n % 64) & 1 != 0).collect();
        assert_eq!(found, [0]);
        assert_eq!(seen[..32], title[..32]);
        assert_ne!(seen[200 * 32..201 * 32], title[200 * 32..201 * 32]);
    }

    /// The dwords that changed are stored, and no byte of any other, at
    /// every alignment and length; a page that is not there fails.
    #[test]
    fn only_changed_dwords_are_put() {
        assert!(on());
        let pages = Pages::new(3 << 12);
        for at in [0usize, 1, 2, 3, 4, 13, 4090] {
            for len in [0usize, 1, 3, 4, 5, 31, 32, 33, 64, 100, 1000, 4096] {
                let was: Vec<u8> = (0..len).map(|i| (i * 13 + 1) as u8).collect();
                for step in [1usize, 5, 17, 64, 10_000] {
                    let mut now = was.clone();
                    for i in (0..len).step_by(step) {
                        now[i] ^= 0x5A;
                    }
                    // Other threads changed everything meanwhile.
                    // SAFETY: inside the allocation.
                    unsafe {
                        std::ptr::write_bytes(pages.0, 0xC3, pages.1);
                        assert!(put_changed(pages.0.add(at), &was, &now));
                        let there = std::slice::from_raw_parts(pages.0, pages.1);
                        let base = pages.0.addr();
                        for (k, &byte) in there.iter().enumerate() {
                            let expect = if (at..at + len).contains(&k) {
                                let dword = (base + k) / 4;
                                let changed = (0..len).any(|i| now[i] != was[i] && (base + at + i) / 4 == dword);
                                if changed { now[k - at] } else { 0xC3 }
                            } else {
                                0xC3
                            };
                            if byte != expect {
                                panic!("at {at} len {len} step {step} byte {k}: {byte:#x}, not {expect:#x}");
                            }
                            if k > at + len + 64 {
                                break;
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: pages of our allocation.
        unsafe {
            VirtualFree(pages.0.add(4096).cast(), 4096, MEM_DECOMMIT);
            let (was, now) = (vec![0u8; 8192], vec![1u8; 8192]);
            assert!(!put_changed(pages.0, &was, &now));
            // Nothing differs on the page that is not there: nothing fails.
            let mut now = was.clone();
            now[0] = 1;
            assert!(put_changed(pages.0, &was, &now));
        }
    }

    /// [`merge`] against what it is to do, byte by byte, for every kind of
    /// start, end and change: the bytes the card changed arrive in title
    /// memory and in what it held, no dword without one is stored.
    #[test]
    fn a_merge_puts_what_the_card_changed_and_nothing_else() {
        assert!(on());
        let pages = Pages::new(1 << 12);
        let mut seed = 1u32;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for round in 0..4000u32 {
            let at = random() as usize % 100;
            let len = random() as usize % 300;
            let (from, to) = (at, (at + len).min(400));
            let n = to - from;
            let base: Vec<u8> = (0..512).map(|_| random() as u8).collect();
            let was: Vec<u8> = base[from..to].to_vec();
            let mut held = was.clone();
            let mut now = was.clone();
            let mut title = base.clone();
            // The card's writes: dwords and single bytes; the title's: some
            // in the same dwords, some the same values.
            for _ in 0..random() % 12 {
                if n > 0 {
                    let i = random() as usize % n;
                    now[i] = random() as u8;
                }
                let i = random() as usize % 512;
                title[i] = if (from..to).contains(&i) && round % 3 == 0 { now[i - from] } else { random() as u8 };
            }
            if round % 7 == 0 {
                now.iter_mut().for_each(|b| *b = b.wrapping_add(1));
            }
            // SAFETY: inside the allocation and the vectors.
            let done = unsafe {
                std::ptr::copy_nonoverlapping(title.as_ptr(), pages.0, 512);
                merge(pages.0.add(from), now.as_ptr(), held.as_mut_ptr(), n, round % 2 == 0)
            };
            assert!(done.there);
            // SAFETY: inside the allocation.
            let there = unsafe { std::slice::from_raw_parts(pages.0, 512) };
            for i in 0..512 {
                let wrote = (from..to).contains(&i) && now[i - from] != was[i - from];
                let expect = if wrote { now[i - from] } else { title[i] };
                assert_eq!(there[i], expect, "round {round} byte {i} of {from}..{to}");
            }
            assert_eq!(held, now, "round {round}");
            assert_eq!(done.new == 0, was == now);
            // Found merged already.
            // SAFETY: as above.
            let again = unsafe { merge(pages.0.add(from), now.as_ptr(), held.as_mut_ptr(), n, false) };
            assert_eq!(again, Merged { new: 0, dwords: 0, there: true });
        }
    }

    /// Title memory that is not there: what the card wrote stays to be
    /// looked at again, or is taken, as asked; a page that only cannot be
    /// written counts the same.
    #[test]
    fn a_merge_into_missing_memory_fails() {
        assert!(on());
        let pages = Pages::new(1 << 13);
        let mut old = 0;
        for (missing, take) in [(true, false), (true, true), (false, false), (false, true)] {
            for (at, len) in [(0usize, 4096usize), (4, 64), (7, 1), (40, 100)] {
                let was = vec![1u8; len];
                let mut now = was.clone();
                now[len - 1] = 9;
                let mut held = was.clone();
                // SAFETY: our allocation.
                let done = unsafe {
                    if missing {
                        VirtualFree(pages.0.cast(), 4096, MEM_DECOMMIT);
                    } else {
                        VirtualProtect(pages.0.cast(), 4096, PAGE_READONLY, &mut old);
                    }
                    let done = merge(pages.0.add(at), now.as_ptr(), held.as_mut_ptr(), len, take);
                    VirtualAlloc(pages.0.cast(), 4096, MEM_COMMIT, PAGE_READWRITE);
                    VirtualProtect(pages.0.cast(), 4096, PAGE_READWRITE, &mut old);
                    done
                };
                assert!(!done.there);
                assert_eq!(held, if take { now.clone() } else { was.clone() }, "{missing} {take} {at} {len}");
                // Nothing to put: nothing fails.
                let mut held = now.clone();
                // SAFETY: as above; the addresses are no one's.
                let done = unsafe { merge(std::ptr::without_provenance_mut(0x1000 + at), now.as_ptr(), held.as_mut_ptr(), len, take) };
                assert!(done.there && done.new == 0);
            }
        }
    }

    /// [`merge`] beside threads that write other dwords of the same memory:
    /// none of their writes is lost or undone.
    #[test]
    fn merges_undo_no_write_of_other_threads() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        assert!(on());
        let pages = Pages::new(1 << 12);
        let base = pages.0 as usize;
        // SAFETY: committed, aligned memory, only touched as atomics or by
        // the merge's stores of whole dwords.
        let dword = |i: usize| unsafe { &*((base + i * 4) as *const AtomicU32) };
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            let writers: Vec<_> = (0..2usize)
                .map(|w| {
                    let stop = &stop;
                    s.spawn(move || {
                        let mut value = 1u32;
                        while !stop.load(Ordering::Relaxed) {
                            for i in (w..1024).step_by(4) {
                                // This thread's own dword: nobody else's value.
                                assert_eq!(dword(i).load(Ordering::Relaxed), value - 1, "dword {i}");
                                dword(i).store(value, Ordering::Relaxed);
                            }
                            value += 1;
                        }
                    })
                })
                .collect();
            // The card's dwords: every fourth, from the third on.
            let mut held = vec![0u8; 4096];
            for round in 1..3000u32 {
                let mut now = held.clone();
                for i in (2..1024).step_by(4) {
                    if i * 7 % 5 != round as usize % 5 {
                        now[i * 4..i * 4 + 4].copy_from_slice(&(round + i as u32).to_le_bytes());
                    }
                }
                // SAFETY: the allocation, whole.
                let done = unsafe { merge(base as *mut u8, now.as_ptr(), held.as_mut_ptr(), 4096, false) };
                assert!(done.there);
                for i in (2..1024).step_by(4) {
                    let expect = u32::from_le_bytes(now[i * 4..i * 4 + 4].try_into().unwrap());
                    assert_eq!(dword(i).load(Ordering::Relaxed), expect);
                }
                for i in (3..1024).step_by(4) {
                    assert_eq!(dword(i).load(Ordering::Relaxed), 0);
                }
            }
            stop.store(true, Ordering::Relaxed);
            for w in writers {
                w.join().expect("no write was undone");
            }
        });
    }

    #[test]
    fn differences_are_seen_wherever_they_are() {
        for len in [0usize, 1, 31, 32, 33, 127, 128, 129, 200] {
            let a = vec![7u8; len];
            // SAFETY: the vectors' bytes.
            assert!(!unsafe { differ(a.as_ptr(), a.clone().as_ptr(), len) });
            for at in 0..len {
                let mut b = a.clone();
                b[at] = 8;
                // SAFETY: as above.
                assert!(unsafe { differ(a.as_ptr(), b.as_ptr(), len) }, "{len} {at}");
            }
        }
    }

    /// Missing, forbidden and read-only pages: the copy fails, at any byte,
    /// and the process goes on.
    #[test]
    fn faults_are_failures() {
        assert!(on());
        let (a, b) = (Pages::new(3 << 12), Pages::new(3 << 12));
        a.fill();
        let mut old = 0;
        // SAFETY: pages of our allocations.
        unsafe {
            assert!(copy(b.0, a.0, b.1));
            VirtualProtect(a.0.add(4096).cast(), 4096, PAGE_NOACCESS, &mut old);
            assert!(!copy(b.0, a.0, b.1));
            assert!(copy(b.0, a.0, 4096));
            assert!(!copy(b.0, a.0.add(8191), 1));
            assert!(copy(b.0, a.0.add(8192), 4096));
            VirtualProtect(a.0.add(4096).cast(), 4096, PAGE_READWRITE, &mut old);
            VirtualFree(a.0.add(8192).cast(), 4096, MEM_DECOMMIT);
            assert!(!copy(b.0, a.0, b.1));
            VirtualProtect(b.0.add(4096).cast(), 4096, PAGE_READONLY, &mut old);
            assert!(!copy(b.0, a.0, 8192));
            assert!(!copy(std::ptr::without_provenance_mut(0x10), a.0, 4));
            assert!(!copy(b.0, std::ptr::without_provenance(usize::MAX - 7), 4));
            VirtualProtect(b.0.add(4096).cast(), 4096, PAGE_READWRITE, &mut old);
        }
        // Many faults, on several threads at once.
        let at = a.0 as usize;
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(move || {
                    let mut to = [0u8; 64];
                    for _ in 0..500 {
                        // SAFETY: a decommitted page and our own buffer.
                        assert!(!unsafe { copy(to.as_mut_ptr(), (at + 8192) as *const u8, 64) });
                    }
                });
            }
        });
    }

    /// Whether the page at `at` is a guard page.
    fn guarded(at: usize) -> bool {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a valid out pointer of the right size.
        assert_ne!(unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) }, 0);
        info.Protect & PAGE_GUARD != 0
    }

    /// A guard page in the source fails the copy, and stays a guard page: the
    /// fault that reported it cleared the flag, so it is set again.
    #[test]
    fn a_guard_page_fails_the_copy_and_stays_a_guard_page() {
        assert!(on());
        let (a, mut to) = (Pages::new(2 << 12), vec![0u8; 2 << 12]);
        let mut old = 0;
        // SAFETY: pages of our allocation; the second is made a guard page.
        unsafe {
            assert_ne!(
                VirtualProtect(a.0.add(4096).cast(), 4096, PAGE_READWRITE | PAGE_GUARD, &mut old),
                0
            );
            assert!(!copy(to.as_mut_ptr(), a.0, 8192));
        }
        assert!(guarded(a.0.addr() + 4096), "the guard flag was consumed");
    }

    /// Two pages, the second a guard page.
    fn guard_second_page() -> Pages {
        let pages = Pages::new(2 << 12);
        let mut old = 0;
        // SAFETY: the second page of our allocation.
        unsafe {
            assert_ne!(
                VirtualProtect(pages.0.add(4096).cast(), 4096, PAGE_READWRITE | PAGE_GUARD, &mut old),
                0
            );
        }
        pages
    }

    /// A copy into a guard page fails by either large-copy arm, and the page
    /// stays a guard page.
    #[test]
    fn a_guard_page_in_the_destination_fails_a_copy_and_stays_guarded() {
        assert!(on());
        let pages = guard_second_page();
        let at = pages.0.addr() + 4096;
        let src = vec![0x5Au8; 4096];
        for avx in [false, true] {
            // SAFETY: the destination is a guard page of our allocation; the source is ours.
            assert!(!unsafe { copy_with_limit_avx(at as *mut u8, src.as_ptr(), 4096, 0, avx) }, "avx {avx}");
        }
        assert!(guarded(at), "the copy's fault cleared the guard flag");
    }

    /// A put into a guard page fails, and the page stays a guard page.
    #[test]
    fn a_guard_page_in_the_destination_fails_a_put_and_stays_guarded() {
        assert!(on());
        let pages = guard_second_page();
        let at = pages.0.addr() + 4096;
        let (was, now) = (vec![0u8; 4096], vec![0x5Au8; 4096]);
        // SAFETY: as above; every dword differs, so every block is written.
        assert!(!unsafe { put_changed(at as *mut u8, &was, &now) });
        assert!(guarded(at), "the put's fault cleared the guard flag");
    }

    /// A merge into a guard page fails, and the page stays a guard page.
    #[test]
    fn a_guard_page_in_the_destination_fails_a_merge_and_stays_guarded() {
        assert!(on());
        let pages = guard_second_page();
        let at = pages.0.addr() + 4096;
        let (now, mut held) = (vec![0x5Au8; 4096], vec![0u8; 4096]);
        // SAFETY: as above; `now` and `held` are ours and do not overlap.
        let merged = unsafe { merge(at as *mut u8, now.as_ptr(), held.as_mut_ptr(), 4096, false) };
        assert!(!merged.there);
        assert!(guarded(at), "the merge's fault cleared the guard flag");
    }
}
