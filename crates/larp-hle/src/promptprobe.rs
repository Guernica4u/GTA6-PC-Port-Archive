//! Probe of the button prompts the title builds (build 1.0.2.1, RVAs from
//! the preferred base `0x140000000`). Log only, off by default:
//! `LARP_PROMPT_PROBE=1`.
//!
//! Read from the 1.0.2.1 binary for this module:
//! - A prompt keeps actions, not buttons: pairs `{u16 id, u8 user, u8}` at
//!   `prompt + 0x6c` (count `+0x84`). The text builders `0xbb75b0(prompt, ..)`
//!   (the prompts: footers, interaction options, world prompts; style byte
//!   `+0xc`, three strings at `+0x38`/`+0x48`/`+0x58` kept inline when the
//!   string's last byte has its high bit set) and `0xb1ea80` (another
//!   builder of the same pairs) call `0xbb77e0([0xab77bd8], [0xab7a315],
//!   &out, id, user)` for each pair, which reads the u32 at `+0x128` of the
//!   0x160-byte record `[0xab77bd8] + id * 0x160` (`0x501bdd0`: only when
//!   `id != 0` and `user` is the current user), and the builder writes it
//!   into the text as a token (`0xbb7810`: `"%s%s0x%08x"`, `INPUT`, `HC_`).
//!   Other callers of `0xbb77e0`: `0x47e480`, `0x2261000`, `0x4517c10`.
//! - At draw time the token's `{id, user}` is looked up in the action
//!   manager `0xab778d0` (`0x50c420`) and `0x1b4e450` -> `0x1b4e4a0` walks
//!   the action's compiled sources `{param, param2, flags}`; `0x1b4e590` ->
//!   `0x1b4e7c0` turns each parameter into an icon number (table
//!   `0x619d170`: only `PAD_*` give one; `KEY_*`/`MOUSE_*` give -1) into a
//!   list (icons `i32` at `+0`, count `+0x18`). `0x1b4e3d0(id, user, list,
//!   flag)` does the whole lookup for one pair (the title calls it from
//!   `0x1d87150`, `0x2260630`, `0x2271cb0`, `0x22d9920`).
//! - The active contexts: one stack per slot (`crate::contextprobe`);
//!   `0x41cb7a0(&out, user, slot)` gives a slot's top context (the hash at
//!   `+0x84` of its record), with the mapper's lock held.
//!
//! What it does:
//! - A detour on `0xbb75b0` notes the prompt object for its thread (the
//!   strings and the style), a detour on `0xbb77e0` logs, after the title's
//!   function, the action of each pair: `id`, `user`, the u32 (`hash`) and
//!   the action's name (by the hash, both joaat forms, and by `id` as an
//!   index of the action enum: the log says which one holds), the builder
//!   (the caller's return address) and the contexts on top of each slot
//!   (read in the tick, `crate::nativekbm::install_tick`) plus the last
//!   switched one (`[0x76cfb18]`). Lines: the first [`FIRST_LINES`] per
//!   (action, builder), then a summary every ~5 s.
//! - For each logged line, the next tick (the mapper's update, the input
//!   lock held) calls the title's `0x1b4e3d0` for the pair and logs the icon
//!   numbers the title picks (30 = A, 31 = B, 32 = X, 33 = Y...) with the
//!   pad source they stand for.
//!
//! Where the interaction options come from: no `INPUT_*` is in the
//! interaction data (`interactionpersistencemappings`,
//! `PedTargetScoringData`, `prompts.xml`); [I] the scripts register the
//! options as prompts with an action, so they reach `0xbb75b0` like every
//! other prompt, with
//! `InteractionLockOn` (`0xbf0250a2`) on a slot's top. The lines decide it.
//!
//! Hook patterns as `crate::menumappings` (code bytes of build 1.0.2.1
//! compared first; another build gets no hook and a warning), whose mouse
//! handling is ported from Darner (GPL-3.0, TrustNo1,
//! git.gtahub.st/trustno1/Darner, release v2026.12.04.01); this module is
//! under the same licence.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use crate::inputnames::{action_by_hash, action_by_index};

const PREFERRED: usize = 0x1_4000_0000;

/// The prompt text builder (`rcx` = prompt), detoured (notes the prompt).
const PROMPT_TEXT: usize = 0x00bb_75b0;
/// `push r15; push r14; push r13`.
const PROMPT_TEXT_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
const PROMPT_TEXT_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x88,
    0x00, 0x00, 0x00, 0x8a, 0x41, 0x30, 0x49, 0x89, 0xd6, 0x4c, 0x8d, 0x3d, 0xeb, 0x5b, 0xbd, 0x05,
];
const PROMPT_TEXT_SIZE: usize = 0x22f;
/// The world prompt filler (`rcx` = the world prompt, `rdx` = the prompt
/// it fills: text, then the pairs `{id, user}` at `+0x6c`, count `+0x84`,
/// calling `0xbb77e0` for each), detoured to note `rdx`: the prompts drawn
/// in the world ("Open" at a car's boot) come through it, often without a
/// `0xbb75b0` of their own.
const WORLD_PROMPT: usize = 0x0047_e480;
/// `push r15; push r14; push r13`.
const WORLD_PROMPT_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
/// The second prompt text builder (`rcx` = the widget, `rdx` = the prompt:
/// pairs at `+0x6c`, count `+0x84`), detoured like `0x47e480` to note `rdx`
/// (the car boot's "X" prompt comes through it, measured).
const PROMPT_TEXT_2: usize = 0x00b1_ea80;
const PROMPT_TEXT_2_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x78,
    0x48, 0x89, 0xd7, 0x48, 0x89, 0xce, 0x8b, 0x52, 0x68, 0x8b, 0x86, 0xdc, 0x02, 0x00, 0x00, 0x85,
];
const WORLD_PROMPT_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38,
    0x31, 0xc0, 0x80, 0xb9, 0x7c, 0x0c, 0x00, 0x00, 0x00, 0x48, 0x89, 0xce, 0x48, 0x89, 0xd7, 0x44,
];
/// The HUD's prompt list (`rcx` = the list's owner, `rdx` = the ids already
/// listed, `r8` = the HUD prompt; returns a byte the caller ORs): the most
/// prompts of the world (`0x2261390` calls it for each). Read from the 1.0.2.1
/// binary (decompilation of `0x2261000`): the action is the pair
/// `{u16 id, u8 user}` at `+0xd0`/`+0xd2` (or a text hash at `+0xd4` instead),
/// the prompt's id at `+0xc`, and its TEXT a C string inline at `+0x1a`
/// (`0x79e350(&string, prompt + 0x1a)`: `strlen` then copy), already the
/// player's language. Detoured to note `r8`, so the text of these prompts
/// (corpses, doors, boot...) is logged too.
const HUD_PROMPT: usize = 0x0226_1000;
const HUD_PROMPT_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xd8,
    0x00, 0x00, 0x00, 0x4c, 0x89, 0xc6, 0x49, 0x89, 0xd4, 0x49, 0x89, 0xcf, 0xe8, 0x1f, 0x7b, 0xc6,
];
/// The text of a HUD prompt: inline at `+0x1a`, up to `+0xc0` (the next field).
const HUD_PROMPT_TEXT: usize = 0x1a;
const HUD_PROMPT_TEXT_MAX: usize = 0xc0 - 0x1a;

/// The action of a pair (`rcx` = records, `edx` = user, `r8` = out, `r9w` =
/// id, 5th = user byte), detoured (the whole function is compared).
const ACTION_TOKEN: usize = 0x00bb_77e0;
/// `push rsi; sub rsp, 0x20`.
const ACTION_TOKEN_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];
const ACTION_TOKEN_CODE: [u8; 0x2f] = [
    0x56, 0x48, 0x83, 0xec, 0x20, 0x44, 0x89, 0xc8, 0x44, 0x8a, 0x4c, 0x24, 0x50, 0x4c, 0x89, 0xc6,
    0x41, 0x89, 0xc0, 0xe8, 0xd8, 0x45, 0x46, 0x04, 0x48, 0x85, 0xc0, 0x74, 0x08, 0x8b, 0x80, 0x28,
    0x01, 0x00, 0x00, 0xeb, 0x02, 0x31, 0xc0, 0x89, 0x06, 0x48, 0x83, 0xc4, 0x20, 0x5e, 0xc3,
];
/// The icons of a pair (`cx` = id, `dl` = user, `r8` = list, `r9d` = flag), called.
const PAIR_ICONS: usize = 0x01b4_e3d0;
const PAIR_ICONS_CODE: [u8; 0x20] = [
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0x4c, 0x89, 0xc6, 0x4c, 0x8d, 0x44, 0x24,
    0x34, 0x48, 0x8d, 0x7c, 0x24, 0x38, 0x44, 0x89, 0xcb, 0x66, 0x41, 0x89, 0x08, 0x41, 0x88, 0x50,
];
/// A slot's top context (`rcx` = out, `edx` = user, `r8d` = slot), called.
const CONTEXT_TOP: usize = 0x041c_b7a0;
const CONTEXT_TOP_CODE: [u8; 0x20] = [
    0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x44, 0x89, 0xc3, 0x41, 0x89, 0xd0, 0x48, 0x89,
    0xce, 0x8b, 0x0d, 0x5d, 0xd0, 0x9a, 0x06, 0x8a, 0x15, 0x58, 0xeb, 0x9a, 0x06, 0x41, 0x89, 0xd9,
];
/// Context slots made so far, the current user byte, the last switched context.
const CONTEXT_SLOTS: usize = 0x0ab7_8814;
/// The most slots read (the title makes ~40; its lists have room for 0x100).
const MOST_SLOTS: u32 = 0x100;
const CURRENT_USER: usize = 0x0ab7_a315;
const SWITCH_CURRENT: usize = 0x076c_fb18;

/// The callers of `ACTION_TOKEN` (start, size, name).
const BUILDERS: [(usize, usize, &str); 5] = [
    (PROMPT_TEXT, PROMPT_TEXT_SIZE, "prompt text (0xbb75b0)"),
    (PROMPT_TEXT_2, 0x237, "prompt text 2 (0xb1ea80)"),
    (WORLD_PROMPT, 0x1e4, "world prompt (0x47e480)"),
    (HUD_PROMPT, 0x2e9, "HUD prompt list (0x2261000)"),
    (0x0451_7c10, 0x53, "0x4517c10"),
];

/// Lines per (action, builder) at first, and distinct pairs logged at most.
const FIRST_LINES: u64 = 3;
const MAX_PAIRS_LOGGED: usize = 400;
/// Icon lookups done per tick at most, and waiting at most.
const ICONS_PER_TICK: usize = 4;
const ICONS_WAITING_MAX: usize = 64;
const SUMMARY_EVERY_US: u64 = 5_000_000;
const SUMMARY_TOP: usize = 16;

static PROBE_ON: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_PROMPT_PROBE").is_ok_and(|v| v.trim() == "1"));

static BASE: AtomicUsize = AtomicUsize::new(0);
static IMAGE_SIZE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_PROMPT_TEXT: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_WORLD_PROMPT: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_PROMPT_TEXT_2: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_HUD_PROMPT: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_ACTION_TOKEN: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The prompt `0xbb75b0` works on now, on this thread.
    static PROMPT: Cell<usize> = const { Cell::new(0) };
    /// The prompt `0x47e480` is filling on this thread (its `rdx`).
    static WORLD: Cell<usize> = const { Cell::new(0) };
    /// The HUD prompt `0x2261000` is listing on this thread (its `r8`).
    static HUD: Cell<usize> = const { Cell::new(0) };
}

/// `LARP_PROMPT_PROBE=1`: the probe places its hooks (then
/// `crate::promptroute` does not place its own on the same functions;
/// [`action_token_hook`] notes the prompts of the key routes instead).
pub(crate) fn requested() -> bool {
    *PROBE_ON
}

/// The probe is in (its tick work is wanted).
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

fn read_u32(rva: usize) -> u32 {
    // SAFETY: an RVA inside the mapped image (checked against its size at install).
    unsafe { ((base() + rva) as *const u32).read_unaligned() }
}

/// The last text the title gave a prompt of each action (`text_a`, by the
/// action's hash): what `crate::prompticons` quotes when a prompt's key and
/// the action disagree.
static TEXTS: LazyLock<Mutex<HashMap<u32, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn text_of(hash: u32) -> Option<String> {
    TEXTS.lock().unwrap_or_else(|e| e.into_inner()).get(&hash).cloned()
}

/// What the tick last read: the contexts on top of the slots.
static CONTEXTS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn contexts_text() -> String {
    let tops = CONTEXTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if tops.is_empty() {
        return "none".to_owned();
    }
    tops.iter()
        .map(|&h| crate::contextprobe::context_label(h))
        .collect::<Vec<_>>()
        .join(",")
}

// ---------------------------------------------------------------------------
// The state.
// ---------------------------------------------------------------------------

/// A pair whose icons the next ticks look up.
#[derive(Clone, Copy)]
struct Waiting {
    id: u16,
    user: u8,
    hash: u32,
}

#[derive(Default)]
struct State {
    /// Lines given per (action key, builder).
    lines: HashMap<(u32, usize), u64>,
    /// Calls per action key in this window, and in the run.
    window: HashMap<u32, u64>,
    total: HashMap<u32, u64>,
    not_logged: u64,
    calls: u64,
    waiting: VecDeque<Waiting>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

/// The action's name, by the hash only: the id is the action record's, not
/// the enum's index (measured: `INPUT_GAME_MENU_ACCEPT` is enum
/// 425 and id 597; the map's `INPUT_MAP_MENU_CANCEL` 0xb28245d7, id 67, was
/// named `INPUT_MOVE_UP_ONLY` by the index).
fn action_text(_id: u16, hash: u32) -> String {
    action_by_hash(hash).map_or_else(|| format!("?({hash:#010x})"), str::to_owned)
}

/// A string of the prompt: inline when its 16th byte has the high bit set.
///
/// # Safety
/// `prompt` is the title's live prompt (`0xbb75b0` reads the same fields).
unsafe fn prompt_string(prompt: usize, at: usize) -> String {
    // SAFETY: the prompt's 16-byte string field, by contract.
    let (inline, pointer) = unsafe {
        (
            ((prompt + at + 0xf) as *const i8).read() < 0,
            ((prompt + at) as *const usize).read_unaligned(),
        )
    };
    let text = if inline { prompt + at } else { pointer };
    if text < 0x1_0000 || (!inline && !readable(text, 96)) {
        return String::new();
    }
    let limit = if inline { 15 } else { 96 };
    let mut bytes = Vec::with_capacity(limit);
    for i in 0..limit {
        // SAFETY: the title reads this string as a C string; we stop at its end.
        let b = unsafe { ((text + i) as *const u8).read() };
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    // The player's language (accents included): UTF-8 as the title keeps it.
    String::from_utf8_lossy(&bytes).chars().filter(|c| !c.is_control()).collect()
}

/// Whether `len` bytes at `at` are committed, readable memory (a string
/// pointer of a prompt still being filled is checked before it is read).
fn readable(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_READONLY,
        PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    // SAFETY: plain data, filled by the call.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query of our own process's address space.
    let got = unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
    let flags = PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE;
    got != 0
        && info.State == MEM_COMMIT
        && info.Protect & PAGE_GUARD == 0
        && info.Protect & flags != 0
        && at.saturating_add(len) <= info.BaseAddress as usize + info.RegionSize
}

fn builder_of(rva: usize) -> &'static str {
    BUILDERS
        .iter()
        .find(|&&(start, size, _)| (start..start + size).contains(&rva))
        .map_or("other", |&(_, _, name)| name)
}

/// The title's return addresses above our hook, as RVAs (at most 3).
fn title_callers() -> Vec<usize> {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let (base, size) = (base(), IMAGE_SIZE.load(Ordering::Relaxed));
    let mut frames = [std::ptr::null_mut(); 8];
    // SAFETY: fills at most `frames.len()` return addresses.
    let n = unsafe { RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) };
    frames[..usize::from(n)]
        .iter()
        .map(|&f| f as usize)
        .filter(|&a| a > base && a < base + size)
        .map(|a| a - base)
        .take(3)
        .collect()
}

// ---------------------------------------------------------------------------
// The detours.
// ---------------------------------------------------------------------------

type PromptTextFn = unsafe extern "C" fn(usize, usize, usize, usize);
type ActionTokenFn = unsafe extern "C" fn(usize, usize, *mut u32, u32, usize);
type PairIconsFn = unsafe extern "C" fn(u32, u32, *mut u8, u32);
type ContextTopFn = unsafe extern "C" fn(*mut u32, u32, u32);

/// In place of `0xbb75b0`: notes the prompt for this thread, then the title's.
unsafe extern "C" fn prompt_text_hook(prompt: usize, a2: usize, a3: usize, a4: usize) {
    let before = PROMPT.with(|p| p.replace(prompt));
    let original = ORIGINAL_PROMPT_TEXT.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached;
    // the title's arguments.
    unsafe { std::mem::transmute::<usize, PromptTextFn>(original)(prompt, a2, a3, a4) };
    PROMPT.with(|p| p.set(before));
}

/// In place of `0x47e480`: notes the prompt it fills for this thread, then the title's.
unsafe extern "C" fn world_prompt_hook(world: usize, prompt: usize, a3: usize, a4: usize) {
    let before = WORLD.with(|p| p.replace(prompt));
    let original = ORIGINAL_WORLD_PROMPT.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached;
    // the title's arguments (the 4th register is passed through unread).
    unsafe { std::mem::transmute::<usize, PromptTextFn>(original)(world, prompt, a3, a4) };
    WORLD.with(|p| p.set(before));
}

/// In place of `0xb1ea80`: notes the prompt (its `rdx`) for this thread, then the title's.
unsafe extern "C" fn prompt_text_2_hook(widget: usize, prompt: usize, a3: usize, a4: usize) {
    let before = WORLD.with(|p| p.replace(prompt));
    let original = ORIGINAL_PROMPT_TEXT_2.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached;
    // the title's arguments (the 4th register is passed through unread).
    unsafe { std::mem::transmute::<usize, PromptTextFn>(original)(widget, prompt, a3, a4) };
    WORLD.with(|p| p.set(before));
}

type HudPromptFn = unsafe extern "C" fn(usize, usize, usize) -> u32;

/// In place of `0x2261000`: notes the HUD prompt (its `r8`) for this thread,
/// then the title's, whose value goes back as it was.
unsafe extern "C" fn hud_prompt_hook(owner: usize, listed: usize, prompt: usize) -> u32 {
    let before = HUD.with(|p| p.replace(prompt));
    let original = ORIGINAL_HUD_PROMPT.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached;
    // the title's arguments.
    let ret = unsafe { std::mem::transmute::<usize, HudPromptFn>(original)(owner, listed, prompt) };
    HUD.with(|p| p.set(before));
    ret
}

/// The text of a HUD prompt (`+0x1a`, a C string in the player's language),
/// read through `crate::memcheck` (the object is the title's, being listed).
fn hud_prompt_text(prompt: usize) -> String {
    if prompt < 0x1_0000 || !crate::memcheck::readable(prompt + HUD_PROMPT_TEXT, HUD_PROMPT_TEXT_MAX) {
        return String::new();
    }
    let mut buf = [0u8; HUD_PROMPT_TEXT_MAX];
    if !crate::memcheck::read_bytes(prompt + HUD_PROMPT_TEXT, &mut buf) {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).chars().filter(|c| !c.is_control()).collect()
}

/// In place of `0xbb77e0`: the title's, then the line.
unsafe extern "C" fn action_token_hook(records: usize, user_now: usize, out: *mut u32, id: u32, user: usize) {
    let original = ORIGINAL_ACTION_TOKEN.load(Ordering::Acquire);
    // SAFETY: as above.
    unsafe { std::mem::transmute::<usize, ActionTokenFn>(original)(records, user_now, out, id, user) };
    let id = (id & 0xffff) as u16;
    let user = (user & 0xff) as u8;
    // SAFETY: the title's out slot, just written.
    let hash = if out.is_null() { 0 } else { unsafe { out.read_unaligned() } };
    // The key table's routes by prompt (`crate::promptroute`'s work while
    // the probe holds these hooks): the prompt's text, now.
    if hash != 0 && crate::keymap::prompt_watched(hash) {
        crate::keymap::note_prompt(hash, &prompt_text_now());
    }
    note(id, user, hash, (user_now & 0xff) as u8);
}

/// The first text (`+0x38`) of the prompts this thread's builders work on
/// now (`0xbb75b0`'s and `0x47e480`/`0xb1ea80`'s), for the routes by prompt.
fn prompt_text_now() -> String {
    let mut text = String::new();
    for prompt in [PROMPT.with(Cell::get), WORLD.with(Cell::get)] {
        if prompt != 0 {
            // SAFETY: the prompt a builder of this thread is filling now (as `note` reads it).
            text.push_str(&unsafe { prompt_string(prompt, 0x38) });
            text.push(' ');
        }
    }
    text
}

fn note(id: u16, user: u8, hash: u32, user_now: u8) {
    let callers = title_callers();
    let builder_rva = callers.first().copied().unwrap_or(0);
    let builder = builder_of(builder_rva);
    let key = if hash != 0 { hash } else { 0xffff_0000 | u32::from(id) };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.calls += 1;
    *state.window.entry(key).or_default() += 1;
    *state.total.entry(key).or_default() += 1;
    let distinct = state.lines.len();
    let builder_start = BUILDERS
        .iter()
        .find(|&&(_, _, n)| n == builder)
        .map_or(builder_rva, |&(s, _, _)| s);
    let lines = state.lines.entry((key, builder_start)).or_default();
    if *lines >= FIRST_LINES || (*lines == 0 && distinct >= MAX_PAIRS_LOGGED) {
        state.not_logged += 1;
        return;
    }
    *lines += 1;
    let line = *lines;
    if state.waiting.len() < ICONS_WAITING_MAX && hash != 0 {
        state.waiting.push_back(Waiting { id, user, hash });
    }
    drop(state);
    let world = builder_start == WORLD_PROMPT || builder_start == PROMPT_TEXT_2;
    let hud = if builder_start == HUD_PROMPT { HUD.with(Cell::get) } else { 0 };
    let prompt = if world { WORLD.with(Cell::get) } else { PROMPT.with(Cell::get) };
    let from_prompt = prompt != 0 && (builder_start == PROMPT_TEXT || world);
    let (text_a, text_b, text_c, style, pairs) = if hud != 0 {
        (hud_prompt_text(hud), String::new(), String::new(), 0, 1)
    } else if from_prompt {
        // SAFETY: the prompt `0xbb75b0` is working on, on this thread.
        unsafe {
            (
                prompt_string(prompt, 0x38),
                prompt_string(prompt, 0x58),
                prompt_string(prompt, 0x48),
                ((prompt + 0xc) as *const u8).read(),
                ((prompt + 0x84) as *const i32).read_unaligned(),
            )
        }
    } else {
        (String::new(), String::new(), String::new(), 0, 0)
    };
    if hash != 0 && !text_a.is_empty() {
        let mut texts = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
        if texts.len() < 1024 || texts.contains_key(&hash) {
            texts.insert(hash, text_a.clone());
        }
    }
    tracing::info!(
        action = %action_text(id, hash),
        hash = format_args!("{hash:#010x}"),
        id,
        id_as_index = action_by_index(id).unwrap_or("?"),
        user,
        user_now,
        builder,
        callers = %callers.iter().map(|r| format!("{:#x}", PREFERRED + r)).collect::<Vec<_>>().join(","),
        contexts = %contexts_text(),
        switched = %crate::contextprobe::context_label(read_u32(SWITCH_CURRENT)),
        prompt = format_args!("{:#x}", if hud != 0 { hud } else if from_prompt { prompt } else { 0 }),
        text_a = %text_a,
        text_b = %text_b,
        text_c = %text_c,
        style,
        pairs,
        line,
        frame = larp_gpu::frame::current(),
        "prompt probe: the title builds a prompt with this action"
    );
}

// ---------------------------------------------------------------------------
// The tick (`crate::nativekbm`'s, in the mapper's update).
// ---------------------------------------------------------------------------

/// The pad source an icon number stands for (the table at `0x619d170`).
fn icon_name(icon: i32) -> &'static str {
    match icon {
        30 => "A (PAD_RDOWN)",
        31 => "B (PAD_RRIGHT)",
        32 => "X (PAD_RLEFT)",
        33 => "Y (PAD_RUP)",
        34 => "LB (PAD_L1)",
        35 => "LT (PAD_L2)",
        36 => "RB (PAD_R1)",
        37 => "RT (PAD_R2)",
        38 => "Menu (PAD_START)",
        39 => "View (PAD_SELECT)",
        4 => "DPAD_UP (PAD_LUP)",
        5 => "DPAD_DOWN (PAD_LDOWN)",
        6 => "DPAD_LEFT (PAD_LLEFT)",
        7 => "DPAD_RIGHT (PAD_LRIGHT)",
        16 => "L3 (PAD_L3)",
        17 => "left stick (PAD_LY)",
        25 => "R3 (PAD_R3)",
        26 => "right stick (PAD_RY)",
        -1 => "none",
        _ => "?",
    }
}

static NEXT_SUMMARY_US: AtomicU64 = AtomicU64::new(0);

/// Per mapper update: the contexts on top, the icon lookups waiting, the summary.
pub(crate) fn tick() {
    let base = base();
    if base == 0 {
        return;
    }
    // SAFETY: the title's function (bytes compared at install).
    let top = unsafe { std::mem::transmute::<usize, ContextTopFn>(base + CONTEXT_TOP) };
    let tops = crate::nativekbm::with_mapper_lock(|| {
        // Every slot the title made (measured: the menus sit in slots 16 and up).
        let slots = read_u32(CONTEXT_SLOTS).min(MOST_SLOTS);
        // SAFETY: a byte of the image.
        let user = unsafe { ((base + CURRENT_USER) as *const u8).read() };
        let mut tops = Vec::new();
        for slot in 0..slots {
            let mut out = 0u32;
            // SAFETY: the title's function, its lock held, a slot it made.
            unsafe { top(&mut out, u32::from(user), slot) };
            if out != 0 {
                tops.push(out);
            }
        }
        tops
    });
    *CONTEXTS.lock().unwrap_or_else(|e| e.into_inner()) = tops;

    let waiting: Vec<Waiting> = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let n = state.waiting.len().min(ICONS_PER_TICK);
        state.waiting.drain(..n).collect()
    };
    // SAFETY: the title's function (bytes compared at install).
    let icons_of = unsafe { std::mem::transmute::<usize, PairIconsFn>(base + PAIR_ICONS) };
    for w in waiting {
        #[repr(C, align(16))]
        struct List([u8; 0x100]);
        let mut list = List([0; 0x100]);
        // SAFETY: the title's lookup with a pair a prompt of the title just
        // used; the list has room for far more than its 6 icons and its flags.
        unsafe { icons_of(u32::from(w.id), u32::from(w.user), list.0.as_mut_ptr(), 1) };
        let count = i32::from_le_bytes(list.0[0x18..0x1c].try_into().expect("four bytes"));
        let icons: Vec<i32> = (0..count.clamp(0, 6) as usize)
            .map(|i| i32::from_le_bytes(list.0[i * 4..i * 4 + 4].try_into().expect("four bytes")))
            .collect();
        tracing::info!(
            action = %action_text(w.id, w.hash),
            id = w.id,
            user = w.user,
            count,
            icons = %icons.iter().map(|&i| format!("{i}={}", icon_name(i))).collect::<Vec<_>>().join(","),
            contexts = %contexts_text(),
            frame = larp_gpu::frame::current(),
            "prompt probe: the icons the title picks for the action (0x1b4e3d0)"
        );
    }

    let now = now_us();
    let next = NEXT_SUMMARY_US.load(Ordering::Relaxed);
    if next == 0 {
        NEXT_SUMMARY_US.store(now + SUMMARY_EVERY_US, Ordering::Relaxed);
        return;
    }
    if now < next {
        return;
    }
    NEXT_SUMMARY_US.store(now + SUMMARY_EVERY_US, Ordering::Relaxed);
    let (calls, not_logged, mut top_actions, distinct) = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let window: Vec<(u32, u64)> = state.window.drain().collect();
        (
            std::mem::take(&mut state.calls),
            std::mem::take(&mut state.not_logged),
            window,
            state.total.len(),
        )
    };
    if calls == 0 {
        return;
    }
    top_actions.sort_by(|a, b| b.1.cmp(&a.1));
    let shown = top_actions
        .iter()
        .take(SUMMARY_TOP)
        .map(|&(key, n)| {
            let name = if key >> 16 == 0xffff {
                format!("id {}", key & 0xffff)
            } else {
                action_by_hash(key).map_or_else(|| format!("{key:#010x}"), str::to_owned)
            };
            format!("{name}={n}")
        })
        .collect::<Vec<_>>()
        .join(" ");
    tracing::info!(
        frame = larp_gpu::frame::current(),
        calls,
        actions = top_actions.len(),
        actions_in_run = distinct,
        lines_not_logged = not_logged,
        contexts = %contexts_text(),
        top = %shown,
        "prompt probe: prompt actions built in the last ~5 s"
    );
}

// ---------------------------------------------------------------------------
// Install.
// ---------------------------------------------------------------------------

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

/// Places the probe when `LARP_PROMPT_PROBE=1` and the code is build 1.0.2.1's.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !*PROBE_ON {
        return;
    }
    let checks: [(&str, usize, &[u8]); 4] = [
        ("bb75b0 (prompt text)", PROMPT_TEXT, &PROMPT_TEXT_CODE),
        ("bb77e0 (action of a pair)", ACTION_TOKEN, &ACTION_TOKEN_CODE),
        ("1b4e3d0 (icons of a pair)", PAIR_ICONS, &PAIR_ICONS_CODE),
        ("41cb7a0 (a slot's top context)", CONTEXT_TOP, &CONTEXT_TOP_CODE),
    ];
    if let Some(&(what, rva, _)) = checks.iter().find(|&&(_, rva, code)| !bytes_match(base, rva, code)) {
        tracing::warn!(
            at = format_args!("{:#x}", PREFERRED + rva),
            function = what,
            "prompt probe: not build 1.0.2.1's code: no probe (LARP_PROMPT_PROBE ignored)"
        );
        return;
    }
    let size = image_size(base);
    if [CONTEXT_SLOTS + 4, CURRENT_USER + 1, SWITCH_CURRENT + 4].iter().any(|&end| end > size) {
        tracing::warn!("prompt probe: the image is too small for build 1.0.2.1: no probe");
        return;
    }
    BASE.store(base, Ordering::Release);
    IMAGE_SIZE.store(size, Ordering::Relaxed);
    // SAFETY: the caller's promise.
    if !unsafe { crate::nativekbm::install_tick(base) } {
        tracing::warn!("prompt probe: no tick in the mapper's update: no probe");
        return;
    }
    // The prompt fillers whose prompt (`rdx`) is noted for the text (optional: a
    // build without them keeps the rest of the probe).
    let fillers: [(&str, usize, &[u8], usize, &AtomicUsize); 3] = [
        ("47e480 (world prompt)", WORLD_PROMPT, &WORLD_PROMPT_CODE, world_prompt_hook as *const () as usize, &ORIGINAL_WORLD_PROMPT),
        ("b1ea80 (prompt text 2)", PROMPT_TEXT_2, &PROMPT_TEXT_2_CODE, prompt_text_2_hook as *const () as usize, &ORIGINAL_PROMPT_TEXT_2),
        ("2261000 (HUD prompt list)", HUD_PROMPT, &HUD_PROMPT_CODE, hud_prompt_hook as *const () as usize, &ORIGINAL_HUD_PROMPT),
    ];
    for (what, rva, code, hook, original) in fillers {
        if !bytes_match(base, rva, code) {
            tracing::warn!(function = what, "prompt probe: not build 1.0.2.1's code: this builder's text is not logged");
            continue;
        }
        // SAFETY: the caller's promise; whole instructions without branches
        // or RIP-relative operands, at the function's entry
        // (`push r15; push r14; push r13`).
        if let Err(e) = unsafe { larp_loader::detour(base + rva, &WORLD_PROMPT_PROLOGUE, &[], hook, original) } {
            tracing::warn!(function = what, error = %e, "prompt probe: hook not placed: this builder's text is not logged");
        }
    }
    let hooks: [(&str, usize, &[u8], usize, &AtomicUsize); 2] = [
        (
            "bb75b0 (prompt text)",
            PROMPT_TEXT,
            &PROMPT_TEXT_PROLOGUE,
            prompt_text_hook as *const () as usize,
            &ORIGINAL_PROMPT_TEXT,
        ),
        (
            "bb77e0 (action of a pair)",
            ACTION_TOKEN,
            &ACTION_TOKEN_PROLOGUE,
            action_token_hook as *const () as usize,
            &ORIGINAL_ACTION_TOKEN,
        ),
    ];
    for (what, rva, prologue, hook, original) in hooks {
        // SAFETY: the caller's promise; whole instructions without branches
        // or RIP-relative operands, at the function's entry.
        if let Err(e) = unsafe { larp_loader::detour(base + rva, prologue, &[], hook, original) } {
            tracing::warn!(function = what, error = %e, "prompt probe: hook not placed: no probe");
            return;
        }
    }
    ACTIVE.store(true, Ordering::Release);
    tracing::info!(
        prompt_text = format_args!("{:#x}", PREFERRED + PROMPT_TEXT),
        action_token = format_args!("{:#x}", PREFERRED + ACTION_TOKEN),
        first_lines = FIRST_LINES,
        "prompt probe: hooks placed (LARP_PROMPT_PROBE=1): each prompt's actions, contexts and icons are logged"
    );
}
