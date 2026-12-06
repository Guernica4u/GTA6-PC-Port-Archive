//! UI behaviour probe (build 1.0.2.1; RVAs from the preferred base
//! `0x140000000`). Measurement only, off by default: `LARP_UI_CURSOR_PROBE=1`.
//!
//! Question it answers: which
//! of the title's UI behaviour classes that handle a cursor, hovering,
//! clicking or focus have live instances on each screen (pause menu, start
//! screens, ...). If the cursor classes (`uiHoverableBehavior`,
//! `ui...CursorInteractionBehavior`, `ui...ClickableBehavior`) never run on
//! a menu, the menus will not react to `INPUT_CURSOR_*` whatever the mapper
//! gives them, and the mouse has to go through focus and A (study §3.3,
//! "path C", like `crate::mapmouse`).
//!
//! How: every slot of each class's vtable (the §2.2 table, read from the
//! 1.0.2.1 binary) is pointed at a small thunk of ours that notes the
//! object (`rcx`) and the slot, then jumps to the title's function with the
//! argument registers (`rcx`, `rdx`, `r8`, `r9`, `xmm0..5`) and the stack it
//! was called with (`rax`, `r10`, `r11` and the flags, which carry no
//! argument, are not kept). No CFG in this build (load config `GuardFlags`
//! 0), so an indirect call may land on our page. The title's code is
//! not touched: only these vtables' pointers in `.rdata`, before the title
//! runs. Slots are taken while they point into `.text`, up to the next
//! vtable of the table or [`MAX_SLOTS`]; vtables follow one another in
//! `.rdata`, so the last slots of a class may be another class's (the
//! summary names the slots seen, which tells).
//!
//! Lines: one at install per class (slots hooked), the first call of each
//! class, and every ~5 s the classes called (objects seen / calls / slots),
//! with the menu context state (`crate::contextprobe`) and the mouse's.
//!
//! The reads of `INPUT_CURSOR_X/Y/ACCEPT` by the title (the other way to
//! measure it) are not here: the function that gives an action's value to
//! the UI was not found in the binary (the action ids `0x235`, `0x239`,
//! `0x23a` as immediates lead to `0x453c660` / `0x4535320`, which index a
//! table of shorts, not the mapper).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::LazyLock;
use std::time::Instant;

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};

const PREFERRED: usize = 0x1_4000_0000;

/// The classes (the PC reference names whose joaat the 1.0.2.1 parser registers),
/// their vtables (§2.2; `uiMapCursorBehavior` is `crate::mapmouse`'s and
/// left alone; `uiScreenFocuslessCursorBehavior`'s vtable is not known) and
/// the functions in their slots 0..2 in build 1.0.2.1 (compared first: a
/// class whose slots differ is left alone).
const CLASSES: [(&str, usize, [usize; 3]); 16] = [
    ("uiCursorInteractionBehaviorBase", 0x061b_7070, [0x232_ddb0, 0x22f_9850, 0x232_de30]),
    ("uiPromptCursorInteractionBehavior", 0x061b_8300, [0x233_7900, 0x22f_9850, 0x233_75d0]),
    ("uiInputIconCursorInteractionBehavior", 0x061b_8030, [0x233_8840, 0x22f_9850, 0x233_8750]),
    ("uiInputCursorInteractionProxyBehavior", 0x061b_e110, [0x232_d750, 0x22f_9850, 0x233_8930]),
    ("uiHoverableBehavior", 0x061a_a740, [0x22f_9a40, 0x22f_9850, 0x22f_9a70]),
    ("uiInputNormalizedAreaBehavior", 0x061b_e3e0, [0x233_7f90, 0x22f_9850, 0x233_79e0]),
    ("uiScreenFocuslessIndexClickableBehavior", 0x061b_e5e0, [0x233_2650, 0x22f_9850, 0x233_2260]),
    ("uiScreenFocuslessInputMessageClickableBehavior", 0x061b_e7f0, [0x233_1fb0, 0x22f_9850, 0x233_1c20]),
    ("uiInputMessageClickableBehaviorBase", 0x061b_8150, [0x21b_9c40, 0x22f_9850, 0x233_80f0]),
    ("uiScreenSelectableBehavior", 0x061b_ed90, [0x232_c4d0, 0x22f_9850, 0x232_c390]),
    ("uiScreenFocusableBehavior", 0x061b_9ae0, [0x22f_9a40, 0x22f_9850, 0x233_2830]),
    ("uiScreenNavigationBehavior", 0x061b_9f10, [0x232_f510, 0x232_f590, 0x232_e340]),
    ("uiScreenInputBehaviorBase", 0x061b_9c20, [0x21b_9c40, 0x22f_9850, 0x232_2990]),
    ("uiScreenHotkeyBehavior", 0x061b_ea00, [0x232_cec0, 0x22f_9850, 0x067_f210]),
    ("uiScreenScrollButtonBehavior", 0x061b_a1c0, [0x232_dc80, 0x22f_9850, 0x232_d300]),
    ("uiSetFocusOnNavigableBehavior", 0x061b_9200, [0x233_4030, 0x22f_9850, 0x5ea_a5f0]),
];
const N: usize = CLASSES.len();
/// The map's vtable: a slot scan stops there too.
const MAP_VTABLE: usize = 0x061b_ae50;
/// The most slots taken from one vtable.
const MAX_SLOTS: usize = 64;
/// Objects remembered per class and summary window.
const SEEN_PER_CLASS: usize = 32;
const SUMMARY_EVERY_US: u64 = 5_000_000;

static ON: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_UI_CURSOR_PROBE").is_ok_and(|v| v.trim() == "1"));

static CALLS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static SLOTS_SEEN: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static SEEN: [[AtomicU64; SEEN_PER_CLASS]; N] =
    [const { [const { AtomicU64::new(0) }; SEEN_PER_CLASS] }; N];
static MORE: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static FIRST: [AtomicBool; N] = [const { AtomicBool::new(false) }; N];
static TOTAL_OBJECTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static NEXT_SUMMARY_US: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

/// Notes a call of `class`'s vtable slot `slot` on `this` (from a thunk;
/// `id` = class << 16 | slot).
unsafe extern "C" fn note(id: u32, this: u64) {
    let class = (id >> 16) as usize;
    let slot = id & 0xffff;
    if class >= N {
        return;
    }
    CALLS[class].fetch_add(1, Ordering::Relaxed);
    if slot < 64 {
        SLOTS_SEEN[class].fetch_or(1 << slot, Ordering::Relaxed);
    }
    let mut placed = false;
    for cell in &SEEN[class] {
        let v = cell.load(Ordering::Relaxed);
        if v == this {
            placed = true;
            break;
        }
        if v == 0
            && cell
                .compare_exchange(0, this, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            TOTAL_OBJECTS[class].fetch_add(1, Ordering::Relaxed);
            placed = true;
            break;
        }
        if cell.load(Ordering::Relaxed) == this {
            placed = true;
            break;
        }
    }
    if !placed {
        MORE[class].fetch_add(1, Ordering::Relaxed);
    }
    if !FIRST[class].swap(true, Ordering::Relaxed) {
        tracing::info!(
            class = CLASSES[class].0,
            slot,
            this = format_args!("{this:#x}"),
            frame = larp_gpu::frame::current(),
            menu_context = crate::contextprobe::cursor_context_active(),
            "ui cursor probe: first call of the class"
        );
    }
    maybe_summary();
}

fn maybe_summary() {
    let now = now_us();
    let next = NEXT_SUMMARY_US.load(Ordering::Relaxed);
    if next == 0 {
        let _ = NEXT_SUMMARY_US.compare_exchange(0, now + SUMMARY_EVERY_US, Ordering::Relaxed, Ordering::Relaxed);
        return;
    }
    if now < next
        || NEXT_SUMMARY_US
            .compare_exchange(next, now + SUMMARY_EVERY_US, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let mut text = String::new();
    for class in 0..N {
        let calls = CALLS[class].swap(0, Ordering::Relaxed);
        let slots = SLOTS_SEEN[class].swap(0, Ordering::Relaxed);
        let more = MORE[class].swap(0, Ordering::Relaxed);
        let objects = SEEN[class]
            .iter()
            .filter(|c| c.swap(0, Ordering::Relaxed) != 0)
            .count();
        if calls == 0 {
            continue;
        }
        let list: Vec<String> = (0..64).filter(|s| slots & (1u64 << s) != 0).map(|s| s.to_string()).collect();
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!(
            "{}={}{}/{}[{}]",
            CLASSES[class].0,
            objects,
            if more != 0 { "+" } else { "" },
            calls,
            list.join(",")
        ));
    }
    if text.is_empty() {
        text.push_str("none");
    }
    tracing::info!(
        frame = larp_gpu::frame::current(),
        classes = %text,
        menu_context = crate::contextprobe::cursor_context_active(),
        menu_context_from = crate::contextprobe::cursor_context_source(),
        mouse_captured = crate::modules::gameinput::mouse::mouse_captured(),
        "ui cursor probe: UI behaviours called in the last ~5 s (class=objects/calls[slots])"
    );
}

/// The slots this probe pointed at its thunks: (address of the slot, the
/// title's function it held). `crate::menupointer` goes on top of them.
static HOOKED: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

/// The title's function a vtable slot held before this probe pointed it at
/// its thunk (`None`: not one of this probe's slots).
pub(crate) fn original_at(at: usize) -> Option<usize> {
    let hooked = HOOKED.lock().unwrap_or_else(|e| e.into_inner());
    hooked.iter().find(|&&(slot, _)| slot == at).map(|&(_, original)| original)
}

/// The thunk for one slot: notes (`id`, `rcx`) and jumps to `original`
/// with the caller's argument registers, `xmm0..5` and stack.
fn thunk(id: u32, original: usize) -> Vec<u8> {
    thunk_with(id, note as *const () as usize, original)
}

/// The same thunk with another `callback(id: u32, this: u64)` (C ABI),
/// called before the jump to `original` (`crate::menupointer`).
pub(crate) fn thunk_with(id: u32, callback: usize, original: usize) -> Vec<u8> {
    let mut c = vec![0x51, 0x52, 0x41, 0x50, 0x41, 0x51]; // push rcx; push rdx; push r8; push r9
    c.extend([0x48, 0x81, 0xEC, 0x88, 0, 0, 0]); // sub rsp, 0x88 (16-byte aligned at the call)
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x7F, 0x44 | x << 3, 0x24, 0x20 + 0x10 * x]); // movdqu [rsp+0x20+16x], xmmX
    }
    c.extend([0x48, 0x89, 0xCA]); // mov rdx, rcx (this)
    c.push(0xB9); // mov ecx, id
    c.extend(id.to_le_bytes());
    c.extend([0x48, 0xB8]); // mov rax, callback
    c.extend((callback as u64).to_le_bytes());
    c.extend([0xFF, 0xD0]); // call rax
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x6F, 0x44 | x << 3, 0x24, 0x20 + 0x10 * x]); // movdqu xmmX, [rsp+..]
    }
    c.extend([0x48, 0x81, 0xC4, 0x88, 0, 0, 0]); // add rsp, 0x88
    c.extend([0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]); // pop r9; pop r8; pop rdx; pop rcx
    c.extend([0xFF, 0x25, 0, 0, 0, 0]); // jmp [rip]
    c.extend((original as u64).to_le_bytes());
    c
}

/// The mapped image's `.text` as RVAs.
fn text_range(base: usize) -> Option<(usize, usize)> {
    // SAFETY: a mapped image keeps its headers.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        let sections = usize::from(((nt + 6) as *const u16).read_unaligned());
        let optional = usize::from(((nt + 0x14) as *const u16).read_unaligned());
        let first = nt + 0x18 + optional;
        (0..sections).find_map(|i| {
            let s = first + i * 40;
            let name = std::slice::from_raw_parts(s as *const u8, 8);
            (name.starts_with(b".text")).then(|| {
                let size = ((s + 8) as *const u32).read_unaligned() as usize;
                let rva = ((s + 12) as *const u32).read_unaligned() as usize;
                (rva, rva + size)
            })
        })
    }
}

fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

/// Points the vtables' slots at thunks of ours when `LARP_UI_CURSOR_PROBE=1`.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet. Each
/// vtable's first three slots are compared with build 1.0.2.1's first.
pub unsafe fn install(base: usize) {
    if !*ON {
        return;
    }
    let Some((text_start, text_end)) = text_range(base) else {
        tracing::warn!("ui cursor probe: no .text in the image: no hook");
        return;
    };
    let size = image_size(base);
    let starts: Vec<usize> = CLASSES.iter().map(|c| c.1).chain([MAP_VTABLE]).collect();
    let slot_at = |rva: usize| -> usize {
        // SAFETY: inside the mapped image (checked against its size by the caller).
        unsafe { ((base + rva) as *const usize).read_unaligned() }
    };
    // The slots of each class: (class, slot, address of the slot, original).
    let mut slots: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (class, &(name, vtable, first)) in CLASSES.iter().enumerate() {
        if vtable + 3 * 8 > size || (0..3).any(|i| slot_at(vtable + i * 8) != base + first[i]) {
            tracing::warn!(
                class = name,
                vtable = format_args!("{:#x}", PREFERRED + vtable),
                "ui cursor probe: not build 1.0.2.1's vtable: class left alone"
            );
            continue;
        }
        let mut taken = 0;
        for slot in 0..MAX_SLOTS {
            let rva = vtable + slot * 8;
            if rva + 8 > size || (slot > 0 && starts.contains(&rva)) {
                break;
            }
            let target = slot_at(rva);
            if target < base + text_start || target >= base + text_end {
                break;
            }
            slots.push((class, slot, base + rva, target));
            taken += 1;
        }
        tracing::info!(
            class = name,
            vtable = format_args!("{:#x}", PREFERRED + vtable),
            slots = taken,
            "ui cursor probe: vtable slots to watch"
        );
    }
    if slots.is_empty() {
        tracing::warn!("ui cursor probe: no vtable slot points into .text: not build 1.0.2.1's vtables, no hook");
        return;
    }
    // The thunks, 16-byte aligned, on pages of ours.
    let codes: Vec<Vec<u8>> = slots
        .iter()
        .map(|&(class, slot, _, original)| thunk(((class as u32) << 16) | slot as u32, original))
        .collect();
    let stride = codes.iter().map(Vec::len).max().unwrap_or(0).next_multiple_of(16);
    let bytes = stride * codes.len();
    // SAFETY: a fresh allocation of ours.
    let page = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
    if page == 0 {
        tracing::warn!("ui cursor probe: no memory for the thunks: no hook");
        return;
    }
    for (i, code) in codes.iter().enumerate() {
        // SAFETY: inside our allocation.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (page + i * stride) as *mut u8, code.len()) };
    }
    let mut old = 0;
    // SAFETY: our allocation.
    if unsafe { VirtualProtect(page as _, bytes, PAGE_EXECUTE_READ, &mut old) } == 0 {
        tracing::warn!("ui cursor probe: the thunks could not be made executable: no hook");
        return;
    }
    BASE.store(base, Ordering::Release);
    let mut written = 0;
    for (i, &(_, _, at, original)) in slots.iter().enumerate() {
        let mut was = 0;
        // SAFETY: the slot is an 8-byte pointer in the image's `.rdata`,
        // read above; no title thread runs, so nothing reads it meanwhile.
        unsafe {
            if VirtualProtect(at as _, 8, PAGE_READWRITE, &mut was) == 0 {
                continue;
            }
            if (at as *const usize).read_unaligned() == original {
                (at as *mut usize).write_unaligned(page + i * stride);
                written += 1;
                HOOKED.lock().unwrap_or_else(|e| e.into_inner()).push((at, original));
            }
            VirtualProtect(at as _, 8, was, &mut was);
        }
    }
    LIVE.store(written > 0, Ordering::Release);
    tracing::info!(
        classes = N,
        slots = written,
        "ui cursor probe: the UI behaviour classes' vtable slots go through a counter (log only; the title's functions run as before)"
    );
}

