//! Step 1 of the native key-mapping row (build 1.0.2.1, RVAs from the
//! preferred base `0x140000000`):
//! log-only probes of how a list picks the prefab of each row. Off by
//! default: `LARP_KEYMAP_ROW_PROBE=1`. Nothing is changed: each hook calls the
//! title's function with the title's arguments and returns its answer.
//!
//! Read from the 1.0.2.1 binary:
//! - `0x230eaa0(map, default, &out, key)` (a leaf; only caller `0x230e990`,
//!   from the item creator `0x1998470` of the `rage__fwuiVirtualizingItemCreatorConversion`
//!   and the plain `UIItemCreatorConversion`): the type -> prefab lookup in
//!   the creator's dictionary (a "swiss table", `+0x18` groups, `+0x20` the
//!   groups); `*out` = the value found for `key` (the hash of the prefab's
//!   `Id`), else `default` (the `DefaultType`). The row's type is the key
//!   (`GeneralInfo` `0x19dc391b`, `Button` `0xb45c2d5a`...): open Settings ->
//!   Controls and the lines say which keys and values the page uses.
//! - `0x18e4f70(registry, prefab, &handle)`: puts a prefab in the global
//!   registry `[0x74fa580]` (`0x2a85b30` finds the last one registered with
//!   a hash); `[prefab + 0x58]` is the hash of its `Id`, the handle gets
//!   `{hash, id}`. Called when a `rage__fwuiPrefabStreamingDependencyResource`
//!   is loaded (`0x18e4cd0`).
//!
//! The prefab's bytes are read through `crate::memcheck` only. Lines: each
//! distinct (key, value) of the lookup and each registration, the first
//! [`MOST_LINES`] of each, then a summary every ~5 s while they keep coming.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

const PREFERRED: usize = 0x1_4000_0000;

/// The type -> prefab lookup (`rcx` = map, `edx` = default, `r8` = out, `r9d` = key).
const LOOKUP: usize = 0x0230_eaa0;
/// `push rsi; push rdi; mov [r8], edx; test rcx, rcx` (the `je` after it
/// stays in place: the flags of the `test` survive the jump back).
const LOOKUP_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x41, 0x89, 0x10, 0x48, 0x85, 0xc9];
const LOOKUP_CODE: [u8; 0x30] = [
    0x56, 0x57, 0x41, 0x89, 0x10, 0x48, 0x85, 0xc9, 0x0f, 0x84, 0x97, 0x00, 0x00, 0x00, 0x44, 0x8b,
    0x59, 0x18, 0x45, 0x85, 0xdb, 0x0f, 0x84, 0x87, 0x00, 0x00, 0x00, 0x44, 0x89, 0xce, 0x48, 0x8b,
    0x41, 0x20, 0x45, 0x89, 0xca, 0x41, 0xff, 0xcb, 0x40, 0x80, 0xe6, 0x7f, 0x41, 0xc1, 0xea, 0x07,
];
/// The prefab registration (`rcx` = registry, `rdx` = prefab, `r8` = handle).
const REGISTER: usize = 0x018e_4f70;
/// `push r15; push r14; push r13; push r12; push rsi; push rdi; push rbp;
/// push rbx; sub rsp, 0x28`.
const REGISTER_PROLOGUE: [u8; 16] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
];
/// Up to the first `call` (whose target is relative).
const REGISTER_CODE: [u8; 0x2c] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0x8b, 0x6a, 0x58, 0x4c, 0x8b, 0x21, 0x44, 0x8b, 0x71, 0x08, 0x4c, 0x89, 0xc6, 0x48, 0x89, 0xd7,
    0x48, 0x89, 0xcb, 0x4c, 0x89, 0xe1, 0x44, 0x89, 0xf2, 0x41, 0x89, 0xe8,
];
/// The global prefab registry's pointer (`0x225b4f0` returns it).
const REGISTRY: usize = 0x074f_a580;
/// A prefab's `Id` hash.
const PREFAB_ID_HASH: usize = 0x58;

/// Lines of each kind at most (the rest counted in the summaries).
const MOST_LINES: u64 = 200;
const SUMMARY_EVERY_US: u64 = 5_000_000;

static ON: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_KEYMAP_ROW_PROBE").is_ok_and(|v| v.trim() == "1"));

static BASE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_LOOKUP: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_REGISTER: AtomicUsize = AtomicUsize::new(0);
static LOOKUP_LINES: AtomicU64 = AtomicU64::new(0);
static REGISTER_LINES: AtomicU64 = AtomicU64::new(0);
static NEXT_SUMMARY_US: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Counts {
    /// (key, value) -> calls since the last summary.
    lookups: HashMap<(u32, u32), u64>,
    registrations: u64,
}

static COUNTS: LazyLock<Mutex<Counts>> = LazyLock::new(|| Mutex::new(Counts::default()));

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

fn bytes_match(base: usize, rva: usize, expected: &[u8]) -> bool {
    if rva.saturating_add(expected.len()) > image_size(base) {
        return false;
    }
    // SAFETY: inside the mapped image, whose headers gave its size.
    unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) == expected }
}

fn summary_if_due() {
    let now = now_us();
    let next = NEXT_SUMMARY_US.load(Ordering::Relaxed);
    if now < next
        || NEXT_SUMMARY_US
            .compare_exchange(next, now + SUMMARY_EVERY_US, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let mut counts = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    if counts.lookups.is_empty() && counts.registrations == 0 {
        return;
    }
    let mut pairs: Vec<((u32, u32), u64)> = counts.lookups.drain().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1));
    let listing: Vec<String> =
        pairs.iter().take(24).map(|((k, v), n)| format!("{k:08x}->{v:08x}x{n}")).collect();
    tracing::info!(
        lookups = pairs.iter().map(|p| p.1).sum::<u64>(),
        distinct = pairs.len(),
        registrations = std::mem::take(&mut counts.registrations),
        top = %listing.join(" "),
        frame = larp_gpu::frame::current(),
        "row probe: the last ~5 s (0x230eaa0 key->value, 0x18e4f70 prefab registrations)"
    );
}

type LookupFn = unsafe extern "C" fn(usize, u32, *mut u32, u32) -> u64;
type RegisterFn = unsafe extern "C" fn(usize, usize, *mut u8) -> u64;

/// In place of `0x230eaa0`: the title's lookup, then its key and answer logged.
unsafe extern "C" fn lookup_hook(map: usize, default: u32, out: *mut u32, key: u32) -> u64 {
    let original = ORIGINAL_LOOKUP.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached;
    // the title's own arguments.
    let ret = unsafe { std::mem::transmute::<usize, LookupFn>(original)(map, default, out, key) };
    let value = crate::memcheck::read::<u32>(out as usize);
    let value_or = value.unwrap_or(default);
    let first = {
        let mut counts = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
        let n = counts.lookups.entry((key, value_or)).or_insert(0);
        *n += 1;
        *n == 1
    };
    if first && LOOKUP_LINES.fetch_add(1, Ordering::Relaxed) < MOST_LINES {
        let groups = crate::memcheck::read::<u32>(map + 0x18);
        tracing::info!(
            key = format_args!("{key:#010x}"),
            value = %value.map_or_else(|| "unreadable".to_owned(), |v| format!("{v:#010x}")),
            default = format_args!("{default:#010x}"),
            found = value.is_some_and(|v| v != default),
            map = format_args!("{map:#x}"),
            groups = ?groups,
            frame = larp_gpu::frame::current(),
            "row probe: 0x230eaa0 (type -> prefab of a list's item creator): a new key/value (value = the hash of the prefab's Id; default = the DefaultType's)"
        );
    }
    summary_if_due();
    ret
}

/// In place of `0x18e4f70`: the title's registration, then the prefab logged.
unsafe extern "C" fn register_hook(registry: usize, prefab: usize, handle: *mut u8) -> u64 {
    let id_hash = crate::memcheck::read::<u32>(prefab + PREFAB_ID_HASH);
    let original = ORIGINAL_REGISTER.load(Ordering::Acquire);
    // SAFETY: as in `lookup_hook`.
    let ret = unsafe { std::mem::transmute::<usize, RegisterFn>(original)(registry, prefab, handle) };
    let handle_after = crate::memcheck::read::<[u32; 4]>(handle as usize);
    COUNTS.lock().unwrap_or_else(|e| e.into_inner()).registrations += 1;
    if REGISTER_LINES.fetch_add(1, Ordering::Relaxed) < MOST_LINES {
        let base = BASE.load(Ordering::Acquire);
        let global = crate::memcheck::read::<usize>(base + REGISTRY);
        tracing::info!(
            registry = format_args!("{registry:#x}"),
            the_global_registry = global == Some(registry),
            prefab = format_args!("{prefab:#x}"),
            id_hash = %id_hash.map_or_else(|| "unreadable".to_owned(), |h| format!("{h:#010x}")),
            handle = %handle_after.map_or_else(|| "unreadable".to_owned(), |h| format!("{:08x} {:08x}", h[0], h[1])),
            frame = larp_gpu::frame::current(),
            "row probe: 0x18e4f70 (a prefab put in the registry; id_hash = [prefab + 0x58], the hash of its Id)"
        );
    }
    summary_if_due();
    ret
}

/// Places the probes when `LARP_KEYMAP_ROW_PROBE=1` and the code is build 1.0.2.1's.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !*ON {
        return;
    }
    if REGISTRY + 8 > image_size(base) {
        tracing::warn!("row probe: the image is too small for build 1.0.2.1: no probe");
        return;
    }
    BASE.store(base, Ordering::Release);
    let hooks: [(&str, usize, &[u8], &[u8], usize, &AtomicUsize); 2] = [
        (
            "230eaa0 (type -> prefab)",
            LOOKUP,
            &LOOKUP_CODE,
            &LOOKUP_PROLOGUE,
            lookup_hook as *const () as usize,
            &ORIGINAL_LOOKUP,
        ),
        (
            "18e4f70 (prefab registration)",
            REGISTER,
            &REGISTER_CODE,
            &REGISTER_PROLOGUE,
            register_hook as *const () as usize,
            &ORIGINAL_REGISTER,
        ),
    ];
    for (what, rva, code, prologue, hook, original) in hooks {
        if !bytes_match(base, rva, code) {
            tracing::warn!(
                at = format_args!("{:#x}", PREFERRED + rva),
                function = what,
                "row probe: not build 1.0.2.1's code: no hook"
            );
            continue;
        }
        // SAFETY: the caller's promise; the prologue is whole instructions
        // without branches or RIP-relative operands, and no branch of the
        // function lands inside it.
        match unsafe { larp_loader::detour(base + rva, prologue, &[], hook, original) } {
            Ok(()) => tracing::info!(
                at = format_args!("{:#x}", PREFERRED + rva),
                function = what,
                "row probe: hook placed (LARP_KEYMAP_ROW_PROBE=1, log only: the title's value is returned unchanged)"
            ),
            Err(e) => tracing::warn!(function = what, error = %e, "row probe: hook not placed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prologues_are_the_codes_start() {
        assert_eq!(&LOOKUP_CODE[..LOOKUP_PROLOGUE.len()], &LOOKUP_PROLOGUE);
        assert_eq!(&REGISTER_CODE[..REGISTER_PROLOGUE.len()], &REGISTER_PROLOGUE);
    }
}
