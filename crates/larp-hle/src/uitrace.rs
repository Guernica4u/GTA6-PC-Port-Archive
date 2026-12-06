//! Live UI tracer (build 1.0.2.1; RVAs from the preferred base
//! `0x140000000`). Measurement only, off by default: `LARP_UI_TRACE=1`.
//! Guide: `docs/ui-tracer.md`.
//!
//! Why: two mouse fixes deduced from the binary failed in the game. This
//! records what the title itself does while the menus are driven with the
//! pad (message, receiver, order, result, focus, scroll, script events,
//! callers), so the mouse can replay the same path instead of guessing it.
//!
//! Read from the 1.0.2.1 binary for this module (static analysis):
//! - The screen's input context (vtable `0x619e180`, built by `0x58696b0`;
//!   its event handler `0x583f9b0` is slot 4) owns the input message
//!   dispatch: `0x22beda0(ctx, msg)` is called for every message whose type
//!   is the input message base (`0x1b15260`, type `[0x6969740]`). It walks the
//!   context's layer stack (`+0x60` entries, `+0x5c` count; an entry is
//!   `key + 8`, the key being the layer widget's name hash): the top layer's
//!   lists (`0x22bee30`: `+0x1c/+0x20`, `+0x0c/+0x10`, then `+0x2c/+0x30` for
//!   the message class of `0x2a4f070`), lower layers by `0x22beea0`, and an
//!   unhandled message goes to `0x22beed0` (Accept/Back/... of the context).
//! - Each list `{count, items[16 B]}` is walked by `0x22bf000`, which gives
//!   every item to `0x22bf0f0(item, msg)`: item `{obj, u8 kind}`; kind 0 is
//!   a behaviour, `0x235b8e0` jumps to its slot 21 (`vt+0xa8`, the message
//!   handler) when `+0x3c` (on) is 1, else slot 22; kind 1 an object whose
//!   slot 21 is called when its `+0x3c` is 1 (`0x2a84130`). Result 0 (not
//!   for me), 1, 2 (taken). This is the "message X to behaviour Y" point.
//! - Behaviours: `+0x30` widget holder (widget `[holder + 0x10]`, `0x530dc70`),
//!   `+0x38` name hash [I: as menupointer reads it for hotkeys], `+0x3c` on.
//!   Widgets: `+0x70` parent, `+0x134` name hash (the widget path of
//!   `0x50c330`). Class: the getter the object's IsA calls (slot 3 for
//!   behaviours and widgets, slot 1/0 for messages) reads the class type id,
//!   whose first u32 is joaat(class name) as written.
//! - `uiScreenSecondaryScrollBehavior` (vtable `0x61bebd0`): slot 21
//!   `0x232d0d0` takes `AnalogMoveSecondary` (`[0x6969c58]`, `{dx, dy}` f32 at
//!   `+0x10/+0x14`) and calls `0x232d230(widget, &delta)`, which scrolls the
//!   `rage__fwuiScrollViewer` (`0x232b3d0`) by `0x2a3ef90` -> `0x2a2a4e0(viewer,
//!   &delta, flag)`: new offset = `[viewer + 0x3b0]` (2 x f32) + delta [I:
//!   offset field read from `0x2a2a4e0`; the trace logs it before and after].
//! - Script events: `0x1b96760(queue, event hash, &payload)` posts one (the
//!   focused script event behaviour `0x233a700` posts `[beh + 0x40]` this way);
//!   `0x4043390(ctx, hash)` is the event hash an activation's operation list
//!   (`0x230bb90`, `[beh + 0x78]`) sends.
//!
//! How: entry hooks (`larp_loader::callhook::hook_entry`) on the functions of
//! [`POINTS`], each placed only when the function's first bytes are 1.0.2.1's
//! (compared through `crate::memcheck`; one whose entry another module has
//! detoured is left out, with a warning). With the recording off a hook only
//! tests a flag. With it on, the hook writes an "in" line (arguments, the
//! objects they point at, the callers) and takes the function's return
//! (`callhook::after_stub`) to write an "out" line (result and the fields it
//! may have changed). Nothing in the title is written but the hooked entries;
//! no title function is called; every read of title memory goes through
//! `crate::memcheck`.
//!
//! F11 (polled by the UI's per-frame update `0x31f560`, the game window in
//! front) turns the recording on and off. Lines go to
//! `<LARP_DATA_DIR or %LOCALAPPDATA%\larp\data>\ui-trace-<local date>.log`
//! (JSON, one object a line, appended); the normal log gets
//! `ui trace: recording on/off` and a summary.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use larp_loader::callhook::{self, Before, Regs};

use crate::memcheck;

const PREFERRED: usize = 0x1_4000_0000;

/// What a hooked function is, for what its lines carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// The UI's per-frame update: F11, scroll offsets (no line of its own).
    Frame,
    Dispatch,
    Deliver,
    /// A behaviour's message handler (slot 21): `(behaviour, message)`.
    Handler,
    ActivateSel,
    Activate,
    FocusNearest,
    DropBranch,
    ItemUnfocused,
    ItemFocused,
    FocusSet,
    NavStep,
    NavMove,
    BringIntoView,
    ScrollState,
    FocusLinear,
    TabSelect,
    TabApply,
    ValueStep,
    ValueSet,
    ViewerScrollBy,
    WidgetScrollBy,
    ScriptPost,
    FocusedScriptEvent,
    EventHash,
    Preview,
}

/// One hooked function: its name in the lines, RVA, the bytes of 1.0.2.1
/// compared before the hook (whole instructions, no `gs:` access), how many
/// of them the entry hook displaces (whole instructions, 5 or more).
struct Point {
    name: &'static str,
    rva: usize,
    check: &'static [u8],
    prologue: usize,
    what: What,
}

const fn p(name: &'static str, rva: usize, check: &'static [u8], prologue: usize, what: What) -> Point {
    Point { name, rva, check, prologue, what }
}

/// The hooked functions (bytes read from the 1.0.2.1 executable).
const POINTS: [Point; 33] = [
    // push r14; push rsi; push rdi; push rbx; sub rsp, 0x28; mov rsi, [rip+..]
    p("frame", 0x031_f560, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x35, 0xa0, 0x58, 0xb0, 0x09], 5, What::Frame),
    p("dispatch", 0x22b_eda0, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x41, 0x5c, 0x48, 0x89, 0xd6, 0x48, 0x89, 0xcf], 7, What::Dispatch),
    p("deliver", 0x22b_f0f0, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xd6, 0x48, 0x89, 0xcf], 6, What::Deliver),
    p("selectable.msg", 0x232_c680, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x98, 0x00, 0x00, 0x00], 5, What::Handler),
    p("hotkey.msg", 0x233_1730, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53], 6, What::Handler),
    p("mapcursor.msg", 0x232_36e0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53], 6, What::Handler),
    p("handler_2350ba0.msg", 0x235_0ba0, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x50, 0x48, 0x8d, 0x5c, 0x24, 0x44, 0x48, 0x89, 0xce], 7, What::Handler),
    p("adjustable.msg", 0x233_2a60, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xcf, 0x48, 0x89, 0xd6], 7, What::Handler),
    p("tabselectable.msg", 0x232_9b40, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x98, 0x00, 0x00, 0x00], 6, What::Handler),
    p("tabcontrol.msg", 0x232_aa60, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xcf, 0x8a, 0x89, 0xd1, 0x02, 0x00, 0x00], 7, What::Handler),
    p("secondaryscroll.msg", 0x232_d0d0, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8b, 0x02], 5, What::Handler),
    p("selectable.activate", 0x232_cc00, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcf, 0x48, 0x8b, 0x49, 0x30, 0x89, 0xd6], 7, What::ActivateSel),
    p("activate", 0x232_9e60, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28], 6, What::Activate),
    p("nav.focus_nearest", 0x232_ed00, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53], 6, What::FocusNearest),
    p("nav.drop_branch", 0x232_e8a0, &[0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xc8, 0x66, 0x83, 0x78, 0x68, 0x00, 0x74, 0x13], 5, What::DropBranch),
    p("item.unfocused", 0x230_b540, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x7c, 0x24, 0x28, 0x48, 0x89, 0xce], 7, What::ItemUnfocused),
    p("item.focused", 0x230_b790, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x7c, 0x24, 0x28, 0x48, 0x89, 0xce], 6, What::ItemFocused),
    p("focus.set", 0x230_b6e0, &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcf, 0x49, 0x89, 0xd6], 5, What::FocusSet),
    p("nav.step", 0x232_fe90, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8b, 0x02], 5, What::NavStep),
    p("nav.move", 0x232_ffc0, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x66, 0x83, 0x79, 0x68, 0x00, 0x44, 0x89, 0xc7], 7, What::NavMove),
    p("bring_into_view", 0x2a2_8b90, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcf, 0x48, 0x89, 0xd6, 0x48, 0x89, 0xd1], 7, What::BringIntoView),
    p("scroll_state", 0x57c_eda0, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38], 5, What::ScrollState),
    p("focus_linear_index", 0x232_e4f0, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x44, 0x89, 0xc6, 0x44, 0x8b, 0x44, 0x24, 0x78], 6, What::FocusLinear),
    p("tabheader.select", 0x2a2_eb70, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0xce], 5, What::TabSelect),
    p("tabcontrol.apply", 0x232_be50, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x39, 0x91, 0x90, 0x02, 0x00, 0x00, 0x74, 0x46], 7, What::TabApply),
    p("value.step", 0x233_6470, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x85, 0xd2, 0x0f, 0x84, 0x75, 0x01, 0x00, 0x00], 6, What::ValueStep),
    p("value.set", 0x233_6600, &[0x56, 0x48, 0x83, 0xec, 0x20, 0xc5, 0xfb, 0x10, 0x81, 0xc0, 0x00, 0x00, 0x00], 5, What::ValueSet),
    p("scrollviewer.scroll_by", 0x2a2_a4e0, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x78], 5, What::ViewerScrollBy),
    p("widget.scroll_by", 0x232_d230, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0xd6, 0xe8, 0x92, 0xe1, 0xff, 0xff], 6, What::WidgetScrollBy),
    p("script_event.post", 0x1b9_6760, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53], 6, What::ScriptPost),
    p("focused_script_event", 0x233_a700, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x58, 0x48, 0x89, 0xce], 5, What::FocusedScriptEvent),
    p("event_hash", 0x404_3390, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x89, 0xd6, 0x48, 0x89, 0xcf, 0xe8, 0x50, 0xd4, 0xd9, 0x01], 6, What::EventHash),
    p("controls.preview", 0x23a_ccd0, &[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x7c, 0x24, 0x24], 6, What::Preview),
];
const N: usize = POINTS.len();
const FRAME: usize = 0;

/// One routine per point (the entry thunk passes only the registers).
unsafe extern "C" fn before<const I: usize>(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers, as `entered` expects.
    unsafe { entered(I, regs) }
}

const BEFORES: [Before; N] = [
    before::<0>, before::<1>, before::<2>, before::<3>, before::<4>, before::<5>, before::<6>, before::<7>,
    before::<8>, before::<9>, before::<10>, before::<11>, before::<12>, before::<13>, before::<14>, before::<15>,
    before::<16>, before::<17>, before::<18>, before::<19>, before::<20>, before::<21>, before::<22>, before::<23>,
    before::<24>, before::<25>, before::<26>, before::<27>, before::<28>, before::<29>, before::<30>, before::<31>,
    before::<32>,
];

// Fields read (see the module's notes).
const BEH_HOLDER: usize = 0x30;
const BEH_NAME: usize = 0x38;
const BEH_ON: usize = 0x3c;
const HOLDER_WIDGET: usize = 0x10;
const WIDGET_PARENT: usize = 0x70;
const WIDGET_NAME: usize = 0x134;
const NAV_INDEX: usize = 0x150;
const NAV_INDEX2: usize = 0x154;
const NAV_GRID: usize = 0x19c;
const NAV_HAS_FOCUS: usize = 0x1b1;
const CTX_ROOT: usize = 0x10;
const CTX_DEPTH: usize = 0x5c;
const CTX_STACK: usize = 0x60;
const ITEM_KIND: usize = 0x8;
const VIEWER_OFFSET: usize = 0x3b0;
const HEADER_INDEX: usize = 0x33c;
const CONTROL_INDEX: usize = 0x290;
const RANGED_VALUE: usize = 0xa0;
const FOCUS_STATE_I1: usize = 0xd8;
const FOCUS_STATE_I2: usize = 0xdc;
/// The register block `callhook` passes: the return slot (the stack at the
/// function's entry) at `+0x40`.
const REGS_RET: usize = 0x40;

/// Callers kept per line, and the stack scanned for them.
const STACK_FRAMES: usize = 8;
const STACK_SCAN_QWORDS: usize = 384;
/// Widget path depth, layer keys per dispatch line, viewers watched.
const PATH_DEPTH: usize = 12;
const LAYERS_SHOWN: usize = 6;
const VIEWERS_MAX: usize = 32;
/// F11 is polled at most this often (µs).
const POLL_EVERY_US: u64 = 30_000;
const FLUSH_EVERY_US: u64 = 1_000_000;
const VK_F11: i32 = 0x7a;

static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("LARP_UI_TRACE").is_ok_and(|v| v.trim() == "1"));
static RECORDING: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
static IMAGE_END: AtomicUsize = AtomicUsize::new(0);
static TEXT_START: AtomicUsize = AtomicUsize::new(0);
static TEXT_END: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);
static SEQ: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);
static COUNTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static SEGMENT: AtomicU64 = AtomicU64::new(0);
static LAST_POLL_US: AtomicU64 = AtomicU64::new(0);
static LAST_FLUSH_US: AtomicU64 = AtomicU64::new(0);
static F11_DOWN: AtomicBool = AtomicBool::new(false);
static WRITER: Mutex<Option<(std::io::BufWriter<std::fs::File>, PathBuf)>> = Mutex::new(None);
/// Vtable -> class hash (0: none found).
static CLASSES: LazyLock<Mutex<HashMap<usize, u32>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// The scroll viewers seen: `(viewer, vtable, x, y)`.
static VIEWERS: Mutex<Vec<(usize, usize, f32, f32)>> = Mutex::new(Vec::new());

/// A call under way whose return this thread took.
struct Pending {
    ret: u64,
    point: usize,
    seq: u64,
    args: [u64; 5],
}

thread_local! {
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
}

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

/// The title's joaat as written (no case folding): class and message names
/// hash this way (`rage__fwuiInputMessageMenuOption` = `0x7099428d`).
pub(crate) fn joaat(s: &str) -> u32 {
    let mut h: u32 = 0;
    for &c in s.as_bytes() {
        h = h.wrapping_add(u32::from(c));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// UI class and message names of the title's screens (the `type=` of the
/// title's UI XML and the class names in its executable).
const NAMES: [&str; 425] = [
    "rage__fwuiAggregateNarrationSource", "rage__fwuiAnimationEventCellphoneNotification",
    "rage__fwuiAnimationEventEnterScreenInput", "rage__fwuiAnimationEventEnterSubscreenInput",
    "rage__fwuiAnimationEventExitScreenInput", "rage__fwuiAnimationEventExitSubscreenInput",
    "rage__fwuiAnimationEventPlayAnimation", "rage__fwuiAnimationEventPlayAnimationInChildren",
    "rage__fwuiAnimationEventToastFeedEnter", "rage__fwuiAnimationNode",
    "rage__fwuiAnimationNodeGraphStreamingDependencyResource", "rage__fwuiAnimationOpGotoNodeV2",
    "rage__fwuiAnimationOpSetValueV2", "rage__fwuiAnimationOpToggleFadeV2",
    "rage__fwuiAnimationOpTriggerAnimationEventV2", "rage__fwuiAnimationOpTweenV2",
    "rage__fwuiAnimationOpWaitSyncV2", "rage__fwuiAnimationOpWaitV2",
    "rage__fwuiAnimationTargetUiObjectAnimatablePropertyV2", "rage__fwuiAnimationTargetUiObjectV2",
    "rage__fwuiBindingContextBehavior", "rage__fwuiBlipValueConversion", "rage__fwuiBoolConstStringConversion",
    "rage__fwuiBoolHashValueConversion", "rage__fwuiBoolTxdHashValueConversion", "rage__fwuiBoolValueConversion",
    "rage__fwuiBoolValueConversionBase", "rage__fwuiButtonControl", "rage__fwuiCanvas",
    "rage__fwuiCategoryFilterControl", "rage__fwuiCategoryHeaderControl", "rage__fwuiCategoryIndicatorControl",
    "rage__fwuiConditionCheckDataBool", "rage__fwuiConditionUIObjectHasStyle", "rage__fwuiConditionUIObjectVisible",
    "rage__fwuiConditionalNarrationSource", "rage__fwuiDataTabControl", "rage__fwuiDisplayObjectBehavior",
    "rage__fwuiDistanceValueConverter", "rage__fwuiExitMenuHoldInputMessage", "rage__fwuiFloatValueConversion",
    "rage__fwuiFlowBlockStreamingDependencyResource", "rage__fwuiGradientParameters", "rage__fwuiGrid",
    "rage__fwuiHashStringDictionaryConversion", "rage__fwuiIndexValueConversion", "rage__fwuiInputMessageAccept",
    "rage__fwuiInputMessageAcceptHold", "rage__fwuiInputMessageAnalogAdjustHorizontal",
    "rage__fwuiInputMessageAnalogAdjustVertical", "rage__fwuiInputMessageAnalogInput",
    "rage__fwuiInputMessageAnalogMove", "rage__fwuiInputMessageAnalogMoveSecondary",
    "rage__fwuiInputMessageApplySettings", "rage__fwuiInputMessageBack", "rage__fwuiInputMessageBackHold",
    "rage__fwuiInputMessageDataAdjustableHorizontal", "rage__fwuiInputMessageDataAdjustableVertical",
    "rage__fwuiInputMessageDelete", "rage__fwuiInputMessageDeleteSavegame", "rage__fwuiInputMessageExitMenu",
    "rage__fwuiInputMessageInspect", "rage__fwuiInputMessageItemNavigateAll",
    "rage__fwuiInputMessageItemNavigateHorizontal", "rage__fwuiInputMessageItemNavigatePage",
    "rage__fwuiInputMessageItemNavigatePageSecondary", "rage__fwuiInputMessageItemNavigateVertical",
    "rage__fwuiInputMessageMapAddPlayerMarker", "rage__fwuiInputMessageMapAddWaypoint",
    "rage__fwuiInputMessageMapRemoveWaypoint", "rage__fwuiInputMessageMapShowPlayerCard",
    "rage__fwuiInputMessageMapToggleInteriors", "rage__fwuiInputMessageMapTogglePerspective",
    "rage__fwuiInputMessageMenuOption", "rage__fwuiInputMessageMenuOptionHold", "rage__fwuiInputMessagePreAccept",
    "rage__fwuiInputMessageRename", "rage__fwuiInputMessageResetDefaultSingleOption",
    "rage__fwuiInputMessageResetDefaults", "rage__fwuiInputMessageSecondaryDataAdjustableHorizontal",
    "rage__fwuiInputMessageToggle", "rage__fwuiInputMessageToggleHold",
    "rage__fwuiIntConstStringDictionaryConversion", "rage__fwuiIntFloatDictionaryConversion",
    "rage__fwuiIntHashString64DictionaryConversion", "rage__fwuiIntHashStringDictionaryConversion",
    "rage__fwuiIntIntDictionaryConversion", "rage__fwuiIntLiteralHashStringDictionaryConversion",
    "rage__fwuiIntRoundedStringValueConversion", "rage__fwuiIntValueConversion", "rage__fwuiLinkType",
    "rage__fwuiLinkTypeBackward", "rage__fwuiLinkTypeForward", "rage__fwuiMapInstanceDependencyResource",
    "rage__fwuiNarrationSourceAllChildrenAsOtherBehavior",
    "rage__fwuiNarrationSourceAllChildrenAsPostInputHintsBehavior", "rage__fwuiNarrationSourceChildOtherBehavior",
    "rage__fwuiNarrationSourceCollection", "rage__fwuiNarrationSourceFocusIndexBehavior",
    "rage__fwuiNarrationSourceLocalized", "rage__fwuiNarrationSourceOnFocusBehavior",
    "rage__fwuiNarrationSourceOnReactionBehavior", "rage__fwuiNarrationSourceOtherBehavior",
    "rage__fwuiNarrationSourceUIBehavior", "rage__fwuiNarrationSourceUIObject",
    "rage__fwuiNarrationSourceUniqueInterruptingBehavior", "rage__fwuiNavigationSupportControl",
    "rage__fwuiObjectBase", "rage__fwuiObjectDataTemplateConversion", "rage__fwuiPanel",
    "rage__fwuiPercentValueConversion", "rage__fwuiPrefabStreamingDependencyResource", "rage__fwuiRadialPanel",
    "rage__fwuiScreenInputNarrationEventOperation", "rage__fwuiScreenInputScriptEventOperation",
    "rage__fwuiScrollBarControl", "rage__fwuiScrollViewer", "rage__fwuiSeamlessScrollViewer",
    "rage__fwuiSetRootPredicateBehavior", "rage__fwuiSimpleControlTest", "rage__fwuiSolidColorParameters",
    "rage__fwuiStackPanel", "rage__fwuiStretchParams", "rage__fwuiStyleThemeBehavior", "rage__fwuiSubScreen",
    "rage__fwuiTabControl", "rage__fwuiTabHeaderControl", "rage__fwuiTabItemControl",
    "rage__fwuiTextDependencyResource", "rage__fwuiTextureDictionaryDependencyResource",
    "rage__fwuiTiledTextureDependencyResource", "rage__fwuiTimeOfDayStringValueConversion",
    "rage__fwuiTimeStringValueConversion", "rage__fwuiUIItemCreatorConversion",
    "rage__fwuiUIItemSourceCountConversion", "rage__fwuiValueBool", "rage__fwuiValueConversionFromRegistry",
    "rage__fwuiValueFloat", "rage__fwuiValueHashString", "rage__fwuiValueInt", "rage__fwuiValueInt64",
    "rage__fwuiValueLiteralHashString", "rage__fwuiValueString", "rage__fwuiValueTxdHashString",
    "rage__fwuiValueUInt", "rage__fwuiValueVec2f", "rage__fwuiViewbox",
    "rage__fwuiVirtualizingItemCreatorConversion", "rage__fwuiVirtualizingStackPanel",
    "rage__fwuiVirtualizingWrapPanel", "rage__fwuiWrapPanel", "uiActionTranslation", "uiAdornmentBehaviorBase",
    "uiAdornmentHostBehavior", "uiAdornmentIndexBehavior", "uiAdornmentMaskBehavior",
    "uiAdornmentScrollViewerTargetBehavior", "uiAdornmentTargetBehavior", "uiAdornmentToggleBehavior",
    "uiAlertScreenEventData", "uiAnimationBoolDictionaryDataBindingTriggerBehavior",
    "uiAnimationEventToggleComponentContentChange", "uiAnimationHashStringDictionaryDataBindingTriggerBehavior",
    "uiAnimationIntDictionaryDataBindingTriggerBehavior", "uiAnimationTriggerBehavior",
    "uiAppManagerLaunchAppEventData", "uiAutoRotateBehavior", "uiBaseInputContext", "uiBehaviorConditionalProperty",
    "uiBehaviorConditionalPropertyBase", "uiBehaviorConditionalPropertyLocal",
    "uiBehaviorConditionalPropertyLocal_IsNetworkGame", "uiBehaviorConditionalPropertyMultiTarget",
    "uiBehaviorConditionalPropertyMultiTarget_IsNetworkGame", "uiBehaviorConditionalPropertyWithCondition",
    "uiBehaviorLegalScreenFadeInAudio", "uiBehaviorStyledState", "uiBehaviorStyledStateBase",
    "uiBehaviorStyledStateLocal", "uiBehaviorStyledStateMultiTarget", "uiBindingContextSyncBehavior",
    "uiBindingTriggerAnimationBehavior", "uiBinkMovieCompleteEventBehavior", "uiBinkMovieDisplayBehavior",
    "uiBinkMoviePhoneDisplayBehavior", "uiBlipIdToLocalizedNameConversion", "uiBoundsClampingBehavior",
    "uiCellphoneCameraGalleryMessage", "uiCellphoneCameraLightModeMessage", "uiCellphoneCameraTakePhotoMessage",
    "uiCellphoneCameraToggleCameraModeMessage", "uiCellphoneCameraToggleGridMessage",
    "uiClickableAdjustableHorizontalBehavior", "uiCompassBlipBarMonitorBehavior", "uiCompassView", "uiConditionAnd",
    "uiConditionNot", "uiConditionOr", "uiConditionUIScriptContextLookup", "uiConditionValueEqual",
    "uiControllerConfigNarrationSource", "uiCreditsCanvasScrollerBehavior", "uiCursorInteractionBehaviorBase",
    "uiDownloadableBehaviorBase", "uiDownloadableTextureBehavior", "uiDrawableBehaviorBase", "uiEntityFrameBehavior",
    "uiEventDataBase", "uiFeedbackContextBehavior", "uiFeedbackContextStreamingDependencyResource",
    "uiFirstLastIndexConversionBehavior", "uiFocusStrengthCaptureBehavior", "uiFocusUnchangedEventBehavior",
    "uiFocusedBlipBehavior", "uiFocusedCodeEventBehavior", "uiFocusedPropertyBehavior",
    "uiFocusedScriptEventBehavior", "uiFocusedSetPropertyOnTargetBehaviorBool",
    "uiFocusedSetPropertyOnTargetBehaviorHashString", "uiGamerHandleBlob", "uiGenericEventDataBase",
    "uiGenericEventData_HashString", "uiHdrCalibrationTextureRenderBehavior", "uiHoverableBehavior",
    "uiHudInputCollectionBehavior", "uiHudInputContextBehavior", "uiHudNavigationBehavior",
    "uiImageAnimatedBehavior", "uiInWorldHintMeasurementBehavior", "uiIndexScrollTargetBehavior",
    "uiInfoPanelCheckboxItem", "uiInfoPanelCounterItem", "uiInfoPanelFloatLabelItem", "uiInfoPanelLabelItem",
    "uiInfoPanelMedalItem", "uiInfoPanelMeterItem", "uiInfoPanelRacingClassItem", "uiInfoPanelSubheadingItem",
    "uiInfoPanelUnlockableFloatLabelItem", "uiInputContextAnalogMoveAction", "uiInputContextCompoundAction",
    "uiInputContextHoldAction", "uiInputContextNavigateAction", "uiInputContextNavigateAllAction",
    "uiInputContextPhoneInteractionAnalogMoveAction", "uiInputContextPromptOnlyAction", "uiInputContextSimpleAction",
    "uiInputContextStyle", "uiInputCursorInteractionProxyBehavior", "uiInputIconCursorInteractionBehavior",
    "uiInputMappingEventData", "uiInputMessageCancelInputMapping", "uiInputMessageClickableBehaviorBase",
    "uiInputMessageControlConfigToggle", "uiInputMessageCustomizeInputs", "uiInputMessageCycleImage",
    "uiInputMessageDeleteInputMapping", "uiInputMessageEnterCheats", "uiInputMessageEquipLoadout",
    "uiInputMessageFeedAccept", "uiInputMessageFeedBack", "uiInputMessageFeedHoldAccept",
    "uiInputMessageFeedHoldBack", "uiInputMessageFeedHoldOption", "uiInputMessageFeedHoldOptionAlt",
    "uiInputMessageFeedHoldStart", "uiInputMessageFeedInteract", "uiInputMessageFeedOption",
    "uiInputMessageFeedOptionAlt", "uiInputMessageFeedStart", "uiInputMessagePhotoEditRotate",
    "uiInputMessagePhotoMode", "uiInputMessageRenameLoadout", "uiInputMessageRunBenchmark",
    "uiInputMessageSimpleMenuScrollUp", "uiInputMessageSortLoadout", "uiInputMessageToAccountPicker",
    "uiInputMessageToggleExtraInfo", "uiInputMessageToggleFreeCamera", "uiInputMessageTogglePin",
    "uiInputMessageToggleStatsInfo", "uiInputMessageWheelChangeAmmo", "uiInputMessageWheelDropTarget",
    "uiInputMessageWheelDropTargetLoot", "uiInputMessageWheelEnterModifyMode", "uiInputMessageWheelExitModifyMode",
    "uiInputMessageWheelNextItem", "uiInputMessageWheelNextItemTray", "uiInputMessageWheelPrevItem",
    "uiInputMessageWheelPrevItemTray", "uiInputMessageWheelQuickDown", "uiInputMessageWheelQuickRight",
    "uiInputMessageWheelQuickUp", "uiInputMessageWheelQuickUsePrimary", "uiInputMessageWheelQuickUseSecondary",
    "uiInputMessageWheelStowTarget", "uiInputMessageWheelToggleFlashlight",
    "uiInputMessageWheelToggleStatsVisibility", "uiInputMessageWheelToggleSuppressor",
    "uiInputMessageWheelToggleTracklistVisibility", "uiInputNormalizedAreaBehavior", "uiLocalisedTextureBehavior",
    "uiMap", "uiMapCursorBehavior", "uiMapInputContext", "uiMap_Area_cb", "uiMap_Discovery_cb", "uiMap_DrawMap_cb",
    "uiMap_FoW_cb", "uiMap_Gps_cb", "uiMaskBehavior", "uiMaskBehaviorBase", "uiMaskRetargetableBehavior",
    "uiMovieDisplayObjectBehavior", "uiNavTelemetryEventOnTextChangeBehavior", "uiOcclusionBehavior",
    "uiOptionStepperEventData", "uiPivotRotationBehavior", "uiPlayerStatusMessageConversion",
    "uiPolicyTextDynamicItem", "uiPolicyTypeDynamicItem", "uiPriorityCanvas", "uiPriorityFeedSeenCountBehavior",
    "uiPromptCursorInteractionBehavior", "uiPromptPickerAnimationBehavior", "uiProportionalOffsetBehavior",
    "uiProportionalOffsetBehaviorBase", "uiProportionalPaddingBehavior", "uiProportionalPaddingBehaviorBase",
    "uiRandomNumberBehavior", "uiRawColorBehavior", "uiRawOffsetBehavior", "uiRawPaddingBehavior",
    "uiRenderTargetBehaviorBase", "uiRenderTargetModelBehavior", "uiReticleObject", "uiRotationBehaviorBase",
    "uiSafezone", "uiSceneBindingHelperBase", "uiScreenAdjustableBehaviorBase", "uiScreenAdjustableEventBehavior",
    "uiScreenAdjustableHotkeyEventBehavior", "uiScreenAnalogAdjustBehavior", "uiScreenFeedInputDeepLinkOperation",
    "uiScreenFocusableBehavior", "uiScreenFocuslessCursorBehavior", "uiScreenFocuslessIndexClickableBehavior",
    "uiScreenFocuslessInputMessageClickableBehavior", "uiScreenHotKeyBankBehavior", "uiScreenHotkeyBehavior",
    "uiScreenInputBehaviorBase", "uiScreenInputDataAdjustableBehaviorBase", "uiScreenInputDeepLinkOperation",
    "uiScreenInputDoubleDataAdjustableBehavior", "uiScreenInputDoubleRangedDataAdjustableBehavior",
    "uiScreenInputFloatDataAdjustableBehavior", "uiScreenInputFloatRangedDataAdjustableBehavior",
    "uiScreenInputIntDataAdjustableBehavior", "uiScreenInputIntRangedDataAdjustableBehavior",
    "uiScreenInputOpTriggerBehavior", "uiScreenInputOperationTriggerBehavior", "uiScreenInputSubScreenOperation",
    "uiScreenInputTranslationOperation", "uiScreenInputUnsignedDataAdjustableBehavior",
    "uiScreenInputUnsignedRangedDataAdjustableBehavior", "uiScreenNavigationActiveSelectableBehavior",
    "uiScreenNavigationBehavior", "uiScreenScrollButtonBehavior", "uiScreenSecondaryScrollBehavior",
    "uiScreenSelectableBehavior", "uiScreenTabControlBehavior", "uiScreenTabSelectableBehavior",
    "uiScrollBehaviorBase", "uiScrollTargetBehavior", "uiSdrCalibrationTextureRenderBehavior",
    "uiSetAppActivityOnFocusBehavior", "uiSetFocusOnNavigableBehavior", "uiShaderSwatch", "uiSimpleMenuInputContext",
    "uiSoundLoopingBehavior", "uiSoundNavigationFeedback", "uiSoundSubscreenFeedback", "uiSoundTriggerBehavior",
    "uiSpeakerConfigInfoBoxBehavior", "uiSubscreenBindingTriggerBehavior", "uiSubscreenSwitcher",
    "uiSubscreenSwitcherControlConverter", "uiSubtitlesStack", "uiSubtitlesStackChildParams",
    "uiTabIndicatorBehavior", "uiTabItemBehavior", "uiTabSlideshowBehavior", "uiTextAnimatedBehavior",
    "uiTextAutoscrollBehavior", "uiTextCacheEmbeddedBlipsBehavior", "uiTextModifyBehaviorBase",
    "uiTextModifyCaseBehavior", "uiTextModifyReplaceBehavior", "uiThreatIndicatorRing", "uiTickerFeedStack",
    "uiTransformationPivotBehavior", "uiTrapezoid", "uiTriggeredBehaviorBase", "uiTriggeredFeedbackSound",
    "uiUVCoordOverrideBehavior", "uiUVCoordScreenSpaceRemapBehavior", "uiUnlockDataContainerCountConverter",
    "uiUnlockDataDisplayTiledTextureConverter", "uiUnlockDataShouldShowLockedOverlayConverter",
    "uiUnlockDataUnlockedConverter", "uiUnlockEvaluatorCheatsTunable", "uiUnlockEvaluatorCollectible",
    "uiUnlockEvaluatorDiscoverable", "uiUnlockEvaluatorEnterprises", "uiUnlockEvaluatorGangs",
    "uiUnlockEvaluatorInventoryItem", "uiUnlockEvaluatorMission", "uiUnlockEvaluatorStat",
    "uiVariantCodeEventBehavior", "uiVehicleInstrumentBehavior", "uiVirtualKeyboardExit",
    "uiVisibilityAnimationBehavior", "uiVisibilityBehavior",
    "uiVisibilityTriggerBehaviorrage__fwuiInputMessageAccept", "uiWorldSpaceAnchorBehavior",
];

static NAME_OF: LazyLock<HashMap<u32, &'static str>> =
    LazyLock::new(|| NAMES.iter().map(|&n| (joaat(n), n)).collect());

fn name_of(hash: u32) -> Option<&'static str> {
    NAME_OF.get(&hash).copied()
}

// ---------------------------------------------------------------------------
// Reads (all through `crate::memcheck`).
// ---------------------------------------------------------------------------

fn rd<T: Copy>(at: usize) -> Option<T> {
    if at < 0x1_0000 || (at as u64) >> 47 != 0 {
        return None;
    }
    memcheck::read::<T>(at)
}

fn rd_ptr(at: usize) -> Option<usize> {
    rd::<u64>(at).map(|v| v as usize).filter(|&v| v >= 0x1_0000 && (v as u64) >> 47 == 0)
}

fn in_image(at: usize) -> bool {
    let base = BASE.load(Ordering::Relaxed);
    base != 0 && at >= base && at < IMAGE_END.load(Ordering::Relaxed)
}

fn in_text(at: usize) -> bool {
    at >= TEXT_START.load(Ordering::Relaxed) && at < TEXT_END.load(Ordering::Relaxed)
}

fn rva(at: usize) -> usize {
    at.wrapping_sub(BASE.load(Ordering::Relaxed))
}

/// The target of the first `call rel32` in `code` (at address `at`).
fn first_call(code: &[u8], at: usize) -> Option<usize> {
    (0..code.len().saturating_sub(4)).find_map(|i| {
        (code[i] == 0xe8).then(|| {
            let rel = i32::from_le_bytes([code[i + 1], code[i + 2], code[i + 3], code[i + 4]]);
            (at + i + 5).wrapping_add_signed(rel as isize)
        })
    })
}

/// What a type getter at `at` gives: `mov eax, [rip+d]; mov [rcx], eax; ret`
/// (the address of the type id) or `mov dword [rcx], imm32; ret` (the id).
#[derive(Debug, PartialEq, Eq)]
enum Getter {
    Global(usize),
    Immediate(u32),
}

fn getter(code: &[u8], at: usize) -> Option<Getter> {
    if code.len() >= 9 && code[0] == 0x8b && code[1] == 0x05 && code[6..9] == [0x89, 0x01, 0xc3] {
        let d = i32::from_le_bytes([code[2], code[3], code[4], code[5]]);
        return Some(Getter::Global((at + 6).wrapping_add_signed(d as isize)));
    }
    if code.len() >= 7 && code[0] == 0xc7 && code[1] == 0x01 && code[6] == 0xc3 {
        return Some(Getter::Immediate(u32::from_le_bytes([code[2], code[3], code[4], code[5]])));
    }
    None
}

/// The class hash of an object: the getter its IsA/type slot calls.
/// `message` tries slots 1 and 0 (messages and events), else 3 and 0
/// (behaviours and widgets). Cached per vtable.
fn class_of(obj: usize, message: bool) -> Option<(usize, u32)> {
    let vt = rd_ptr(obj)?;
    if !in_image(vt) {
        return None;
    }
    if let Some(&h) = CLASSES.lock().unwrap_or_else(|e| e.into_inner()).get(&vt) {
        return (h != 0).then_some((vt, h));
    }
    let slots: &[usize] = if message { &[1, 0] } else { &[3, 0, 1] };
    let mut found = 0u32;
    for &slot in slots {
        let Some(f) = rd_ptr(vt + slot * 8).filter(|&f| in_text(f)) else { continue };
        let mut code = [0u8; 40];
        if !memcheck::read_bytes(f, &mut code) {
            continue;
        }
        let Some(g) = first_call(&code, f).filter(|&g| in_text(g)) else { continue };
        let mut gcode = [0u8; 9];
        if !memcheck::read_bytes(g, &mut gcode) {
            continue;
        }
        let hash = match getter(&gcode, g) {
            Some(Getter::Global(at)) if in_image(at) => rd::<u32>(at),
            Some(Getter::Immediate(v)) => Some(v),
            _ => None,
        };
        if let Some(h) = hash.filter(|&h| h != 0) {
            found = h;
            break;
        }
    }
    CLASSES.lock().unwrap_or_else(|e| e.into_inner()).insert(vt, found);
    (found != 0).then_some((vt, found))
}

fn class_json(j: &mut String, obj: usize, message: bool) -> Option<u32> {
    match class_of(obj, message) {
        Some((vt, h)) => {
            let _ = write!(j, ",\"vt\":\"{:x}\",\"cls\":\"{}\"", rva(vt), cls_name(h));
            Some(h)
        }
        None => {
            if let Some(vt) = rd_ptr(obj) {
                let _ = write!(j, ",\"vt\":\"{:x}\"", rva(vt));
            }
            None
        }
    }
}

fn cls_name(h: u32) -> String {
    name_of(h).map_or_else(|| format!("0x{h:08x}"), str::to_string)
}

/// A widget's path of name hashes, leaf first.
fn widget_path(widget: usize) -> Vec<u32> {
    let mut path = Vec::new();
    let mut w = widget;
    for _ in 0..PATH_DEPTH {
        let Some(name) = rd::<u32>(w + WIDGET_NAME) else { break };
        path.push(name);
        match rd_ptr(w + WIDGET_PARENT) {
            Some(parent) if parent != w => w = parent,
            _ => break,
        }
    }
    path
}

fn widget_json(widget: usize) -> String {
    let mut j = format!("{{\"p\":\"{widget:#x}\"");
    class_json(&mut j, widget, false);
    let path: Vec<String> = widget_path(widget).iter().map(|h| format!("\"{h:08x}\"")).collect();
    let _ = write!(j, ",\"path\":[{}]}}", path.join(","));
    j
}

fn behaviour_widget(beh: usize) -> Option<usize> {
    rd_ptr(beh + BEH_HOLDER).and_then(|holder| rd_ptr(holder + HOLDER_WIDGET))
}

/// A behaviour: class, name hash, on, its widget.
fn behaviour_json(beh: usize) -> String {
    let mut j = format!("{{\"p\":\"{beh:#x}\"");
    class_json(&mut j, beh, false);
    if let Some(name) = rd::<u32>(beh + BEH_NAME) {
        let _ = write!(j, ",\"nm\":\"{name:08x}\"");
    }
    if let Some(on) = rd::<u8>(beh + BEH_ON) {
        let _ = write!(j, ",\"on\":{on}");
    }
    if let Some(w) = behaviour_widget(beh) {
        let _ = write!(j, ",\"w\":{}", widget_json(w));
    }
    j.push('}');
    j
}

fn nav_fields(nav: usize) -> String {
    let i1 = rd::<i32>(nav + NAV_INDEX).unwrap_or(i32::MIN);
    let i2 = rd::<i32>(nav + NAV_INDEX2).unwrap_or(i32::MIN);
    let g = rd::<[i32; 2]>(nav + NAV_GRID).unwrap_or([i32::MIN; 2]);
    let has = rd::<u8>(nav + NAV_HAS_FOCUS).map_or(-1, i32::from);
    format!("{{\"i\":{i1},\"i2\":{i2},\"grid\":[{},{}],\"has\":{has}}}", g[0], g[1])
}

/// A message: class (type), its first bytes after the vtable.
fn message_json(msg: usize) -> String {
    let mut j = format!("{{\"p\":\"{msg:#x}\"");
    class_json(&mut j, msg, true);
    let mut b = [0u8; 24];
    if memcheck::read_bytes(msg + 8, &mut b) {
        let _ = write!(j, ",\"b\":\"{}\"", hex(&b));
    }
    j.push('}');
    j
}

/// Any object: class and `+0x3c`.
fn object_json(obj: usize) -> String {
    let mut j = format!("{{\"p\":\"{obj:#x}\"");
    class_json(&mut j, obj, false);
    if let Some(on) = rd::<u8>(obj + BEH_ON) {
        let _ = write!(j, ",\"on\":{on}");
    }
    j.push('}');
    j
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::with_capacity(b.len() * 2), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn f32s(at: usize) -> Option<[f32; 2]> {
    rd::<[f32; 2]>(at)
}

fn f32s_json(v: Option<[f32; 2]>) -> String {
    match v {
        Some([x, y]) if x.is_finite() && y.is_finite() => format!("[{x},{y}]"),
        _ => "null".to_string(),
    }
}

fn f64_json(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x}"),
        _ => "null".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Callers.
// ---------------------------------------------------------------------------

/// Whether the 7 bytes before a return address end with a call.
fn after_call(b: &[u8; 7]) -> bool {
    let reg2 = |m: u8| (m >> 3) & 7 == 2;
    // call rel32
    if b[2] == 0xe8 {
        return true;
    }
    // call reg (ff d0+r, also after a REX prefix)
    if b[5] == 0xff && b[6] >> 6 == 3 && reg2(b[6]) {
        return true;
    }
    // call [reg+disp8]
    if b[4] == 0xff && b[5] >> 6 == 1 && reg2(b[5]) && b[5] & 7 != 4 {
        return true;
    }
    // call [reg+sib+disp8]
    if b[3] == 0xff && b[4] >> 6 == 1 && reg2(b[4]) && b[4] & 7 == 4 {
        return true;
    }
    // call [reg+disp32] / [rip+disp32]
    if b[1] == 0xff && reg2(b[2]) && (b[2] >> 6 == 2 && b[2] & 7 != 4 || b[2] >> 6 == 0 && b[2] & 7 == 5) {
        return true;
    }
    // call [reg+sib+disp32]
    b[0] == 0xff && b[1] >> 6 == 2 && reg2(b[1]) && b[1] & 7 == 4
}

/// The callers: the return address of this call, then the call sites'
/// returns on the stack above it (a scan; our return stubs are replaced by
/// the real returns this thread keeps).
fn callers(entry_rsp: usize, ret: u64, outer: &[u64]) -> Vec<usize> {
    let stub = AFTER.load(Ordering::Relaxed) as u64;
    let mut outer = outer.iter().rev();
    let mut out = Vec::with_capacity(STACK_FRAMES);
    let push = |v: u64, out: &mut Vec<usize>| {
        let v = v as usize;
        if in_text(v) {
            out.push(rva(v));
        }
    };
    if ret == stub {
        if let Some(&r) = outer.next() {
            push(r, &mut out);
        }
    } else {
        push(ret, &mut out);
    }
    for q in 1..=STACK_SCAN_QWORDS {
        if out.len() >= STACK_FRAMES {
            break;
        }
        let Some(v) = rd::<u64>(entry_rsp + q * 8) else { break };
        if v == stub {
            if let Some(&r) = outer.next() {
                push(r, &mut out);
            }
            continue;
        }
        let a = v as usize;
        if !in_text(a) {
            continue;
        }
        let mut b = [0u8; 7];
        if memcheck::read_bytes(a - 7, &mut b) && after_call(&b) {
            out.push(rva(a));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The lines.
// ---------------------------------------------------------------------------

fn tid() -> u32 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

fn write_line(line: &str) {
    let mut w = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((file, _)) = w.as_mut() {
        let _ = file.write_all(line.as_bytes());
        let _ = file.write_all(b"\n");
        LINES.fetch_add(1, Ordering::Relaxed);
    }
}

/// The fields of an "in" line.
fn enter_fields(what: What, regs: &Regs, arg5: u64) -> String {
    let (rcx, rdx, r8, r9) = (regs.rcx as usize, regs.rdx as usize, regs.r8, regs.r9);
    let mut j = String::new();
    let mut pre = [0u64; 2];
    match what {
        What::Frame => {}
        What::Dispatch => {
            let depth = rd::<u32>(rcx + CTX_DEPTH).unwrap_or(0);
            let _ = write!(j, ",\"ctx\":{}", object_json(rcx));
            if let Some(root) = rd_ptr(rcx + CTX_ROOT) {
                let _ = write!(j, ",\"root\":{}", widget_json(root));
            }
            let mut layers = Vec::new();
            if let Some(stack) = rd_ptr(rcx + CTX_STACK) {
                for k in (0..depth.min(64) as usize).rev().take(LAYERS_SHOWN) {
                    if let Some(e) = rd_ptr(stack + k * 8) {
                        layers.push(rd::<u32>(e - 8).map_or("null".to_string(), |h| format!("\"{h:08x}\"")));
                    }
                }
            }
            let _ = write!(j, ",\"depth\":{depth},\"layers\":[{}],\"msg\":{}", layers.join(","), message_json(rdx));
        }
        What::Deliver => {
            let kind = rd::<u8>(rcx + ITEM_KIND).unwrap_or(0xff);
            let obj = rd_ptr(rcx).unwrap_or(0);
            let _ = write!(j, ",\"kind\":{kind}");
            if obj != 0 {
                let _ = write!(j, ",\"obj\":{}", if kind == 0 { behaviour_json(obj) } else { object_json(obj) });
            }
            let _ = write!(j, ",\"msg\":\"{rdx:#x}\"");
            if let Some((_, h)) = class_of(rdx, true) {
                let _ = write!(j, ",\"type\":\"{}\"", cls_name(h));
            }
        }
        What::Handler => {
            let _ = write!(j, ",\"beh\":{},\"msg\":{}", behaviour_json(rcx), message_json(rdx));
            if let Some(w) = rd::<u64>(rcx + 0x98) {
                let _ = write!(j, ",\"wants\":\"{w:#x}\"");
            }
        }
        What::ActivateSel => {
            let _ = write!(j, ",\"beh\":{},\"flags\":\"{:#x}\"", behaviour_json(rcx), regs.rdx as u32);
        }
        What::Activate => {
            let ev = rd::<u32>(rcx + 0x78).unwrap_or(0);
            let ops: Vec<String> = [0x60, 0x68, 0x70]
                .iter()
                .map(|&o| format!("\"{:#x}\"", rd::<u64>(rcx + o).unwrap_or(0)))
                .collect();
            let _ = write!(
                j,
                ",\"beh\":{},\"rdx\":\"{rdx:#x}\",\"flags\":\"{:#x}\",\"event\":\"{ev:08x}\",\"ops\":[{}]",
                behaviour_json(rcx),
                r8 as u32,
                ops.join(",")
            );
        }
        What::FocusNearest => {
            let _ = write!(j, ",\"nav\":{},\"at\":{},\"pt\":{}", behaviour_json(rcx), nav_fields(rcx), f32s_json(f32s(rdx)));
        }
        What::DropBranch => {
            let _ = write!(j, ",\"nav\":{},\"at\":{}", behaviour_json(rcx), nav_fields(rcx));
        }
        What::ItemUnfocused => {
            let _ = write!(j, ",\"w\":{},\"flag\":{}", widget_json(rcx), regs.rdx as u8);
            note_viewers_above(rcx);
        }
        What::ItemFocused => {
            let _ = write!(j, ",\"w\":{}", widget_json(rcx));
            note_viewers_above(rcx);
        }
        What::FocusSet => {
            pre = [
                u64::from(rd::<u32>(rcx + FOCUS_STATE_I1).unwrap_or(u32::MAX)),
                u64::from(rd::<u32>(rcx + FOCUS_STATE_I2).unwrap_or(u32::MAX)),
            ];
            let new = r8 as usize;
            let _ = write!(
                j,
                ",\"state\":\"{rcx:#x}\",\"rdx\":\"{rdx:#x}\",\"new\":{},\"i1\":{},\"i2\":{},\"old\":[{},{}]",
                if new != 0 { widget_json(new) } else { "null".to_string() },
                r9 as i32,
                arg5 as i32,
                pre[0] as i32,
                pre[1] as i32
            );
        }
        What::NavStep => {
            let _ = write!(j, ",\"nav\":{},\"at\":{},\"msg\":{}", behaviour_json(rcx), nav_fields(rcx), message_json(rdx));
        }
        What::NavMove => {
            let _ = write!(j, ",\"nav\":{},\"at\":{},\"dx\":{},\"dy\":{}", behaviour_json(rcx), nav_fields(rcx), rdx as i32, r8 as i32);
        }
        What::BringIntoView => {
            let _ = write!(j, ",\"a\":{},\"b\":{}", object_json(rcx), if rdx != 0 { object_json(rdx) } else { "null".to_string() });
            note_viewer(rcx);
        }
        What::ScrollState | What::FocusLinear => {
            let _ = write!(j, ",\"a\":{},\"rdx\":\"{rdx:#x}\",\"r8\":\"{r8:#x}\",\"r9\":\"{r9:#x}\",\"a5\":\"{arg5:#x}\"", object_json(rcx));
        }
        What::TabSelect => {
            pre[0] = u64::from(rd::<u32>(rcx + HEADER_INDEX).unwrap_or(u32::MAX));
            let _ = write!(j, ",\"header\":{},\"index\":{},\"fwd\":{},\"old\":{}", widget_json(rcx), rdx as i32, r8 as u8, pre[0] as i32);
        }
        What::TabApply => {
            pre[0] = u64::from(rd::<u32>(rcx + CONTROL_INDEX).unwrap_or(u32::MAX));
            let _ = write!(j, ",\"ctl\":{},\"arg\":{},\"dir\":{},\"old\":{}", behaviour_json(rcx), rdx as i32, r8 as i32, pre[0] as i32);
        }
        What::ValueStep | What::ValueSet => {
            let v = rd::<f64>(rcx + RANGED_VALUE);
            // The step's direction is `edx`; the set's position is in `xmm1` (not kept).
            let dir = if what == What::ValueStep { format!(",\"dir\":{}", rdx as i32) } else { String::new() };
            let _ = write!(j, ",\"beh\":{}{dir},\"old\":{}", behaviour_json(rcx), f64_json(v));
        }
        What::ViewerScrollBy => {
            let old = f32s(rcx + VIEWER_OFFSET);
            let _ = write!(
                j,
                ",\"viewer\":{},\"delta\":{},\"flag\":{},\"old\":{}",
                widget_json(rcx),
                f32s_json(f32s(rdx)),
                r8 as u8,
                f32s_json(old)
            );
            note_viewer(rcx);
        }
        What::WidgetScrollBy => {
            let _ = write!(j, ",\"w\":{},\"delta\":{}", widget_json(rcx), f32s_json(f32s(rdx)));
        }
        What::ScriptPost => {
            let mut b = [0u8; 24];
            let payload = if memcheck::read_bytes(r8 as usize, &mut b) { hex(&b) } else { String::new() };
            let named = name_of(regs.rdx as u32).map_or(String::new(), |n| format!(",\"name\":\"{n}\""));
            let _ = write!(j, ",\"queue\":\"{rcx:#x}\",\"event\":\"{:08x}\"{named},\"payload\":\"{payload}\"", regs.rdx as u32);
        }
        What::FocusedScriptEvent => {
            let ev = rd::<u32>(rcx + 0x40).unwrap_or(0);
            let extra = rd::<u32>(rcx + 0x44).unwrap_or(0);
            let _ = write!(
                j,
                ",\"beh\":{},\"kind\":\"{:08x}\",\"flag\":{},\"event\":\"{ev:08x}\",\"extra\":\"{extra:08x}\"",
                behaviour_json(rcx),
                regs.rdx as u32,
                r8 as u8
            );
        }
        What::EventHash => {
            let _ = write!(j, ",\"ctx\":\"{rcx:#x}\",\"event\":\"{:08x}\"", regs.rdx as u32);
        }
        What::Preview => {
            let _ = write!(j, ",\"provider\":\"{rcx:#x}\",\"rdx\":\"{rdx:#x}\"");
        }
    }
    j
}

/// The fields of an "out" line: the result and what the call changed.
fn return_fields(what: What, p: &Pending, rax: u64) -> String {
    let [rcx, ..] = p.args;
    let rcx = rcx as usize;
    let mut j = String::new();
    match what {
        What::Dispatch => {
            let _ = write!(j, ",\"r\":{}", rax as u8);
        }
        What::Deliver | What::Handler | What::ActivateSel | What::Activate | What::WidgetScrollBy | What::BringIntoView => {
            let _ = write!(j, ",\"r\":{}", rax as u32);
        }
        What::FocusNearest | What::DropBranch | What::NavStep | What::NavMove => {
            let _ = write!(j, ",\"r\":{},\"at\":{}", rax as u32, nav_fields(rcx));
        }
        What::FocusSet => {
            let i1 = rd::<i32>(rcx + FOCUS_STATE_I1).unwrap_or(i32::MIN);
            let i2 = rd::<i32>(rcx + FOCUS_STATE_I2).unwrap_or(i32::MIN);
            let _ = write!(j, ",\"now\":[{i1},{i2}]");
        }
        What::TabSelect => {
            let _ = write!(j, ",\"r\":{},\"now\":{}", rax as u8, rd::<i32>(rcx + HEADER_INDEX).unwrap_or(i32::MIN));
        }
        What::TabApply => {
            let _ = write!(j, ",\"now\":{}", rd::<i32>(rcx + CONTROL_INDEX).unwrap_or(i32::MIN));
        }
        What::ValueStep | What::ValueSet => {
            let _ = write!(j, ",\"now\":{}", f64_json(rd::<f64>(rcx + RANGED_VALUE)));
        }
        What::ViewerScrollBy => {
            let _ = write!(j, ",\"r\":{},\"now\":{}", rax as u8, f32s_json(f32s(rcx + VIEWER_OFFSET)));
        }
        What::ItemUnfocused | What::ItemFocused | What::EventHash | What::ScriptPost | What::FocusedScriptEvent => {
            let _ = write!(j, ",\"r\":\"{:#x}\"", rax & 0xff);
        }
        What::ScrollState | What::FocusLinear | What::Preview | What::Frame => {
            let _ = write!(j, ",\"rax\":\"{rax:#x}\"");
        }
    }
    j
}

/// A hooked function was entered (`callhook`'s routine).
///
/// # Safety
/// `regs` is the block `callhook`'s thunk saved, on the caller's stack.
unsafe fn entered(point: usize, regs: *mut Regs) {
    if point == FRAME {
        frame_tick();
        return;
    }
    if !RECORDING.load(Ordering::Relaxed) {
        return;
    }
    let stub = AFTER.load(Ordering::Relaxed);
    if stub == 0 || point >= N {
        return;
    }
    // SAFETY: the caller's promise.
    let regs = unsafe { &mut *regs };
    let entry_rsp = regs as *mut Regs as usize + REGS_RET;
    let arg5 = rd::<u64>(entry_rsp + 0x28).unwrap_or(0);
    let what = POINTS[point].what;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    COUNTS[point].fetch_add(1, Ordering::Relaxed);
    let (outer, depth): (Vec<u64>, usize) = PENDING.with(|p| {
        let p = p.borrow();
        (p.iter().map(|x| x.ret).collect(), p.len())
    });
    let stack = callers(entry_rsp, regs.ret, &outer);
    let fields = enter_fields(what, regs, arg5);
    let stack: Vec<String> = stack.iter().map(|r| format!("\"{r:x}\"")).collect();
    let line = format!(
        "{{\"k\":\"in\",\"seq\":{seq},\"d\":{depth},\"f\":{},\"t\":{},\"us\":{},\"fn\":\"{}\",\"rva\":\"{:x}\"{fields},\"stack\":[{}]}}",
        larp_gpu::frame::current(),
        tid(),
        now_us(),
        POINTS[point].name,
        POINTS[point].rva,
        stack.join(",")
    );
    write_line(&line);
    PENDING.with(|p| {
        p.borrow_mut().push(Pending {
            ret: regs.ret,
            point,
            seq,
            args: [regs.rcx, regs.rdx, regs.r8, regs.r9, arg5],
        })
    });
    regs.ret = stub as u64;
}

/// A function whose return `entered` took returned.
unsafe extern "C" fn returned(rax: u64, slot: *mut u64) {
    let Some(p) = PENDING.with(|c| c.borrow_mut().pop()) else {
        // A return of ours with nothing kept cannot go anywhere.
        std::process::abort();
    };
    // SAFETY: the stub's return-address slot on the stack.
    unsafe { *slot = p.ret };
    let what = POINTS[p.point].what;
    let fields = return_fields(what, &p, rax);
    let line = format!(
        "{{\"k\":\"out\",\"seq\":{},\"f\":{},\"fn\":\"{}\"{fields}}}",
        p.seq,
        larp_gpu::frame::current(),
        POINTS[p.point].name
    );
    write_line(&line);
}

// ---------------------------------------------------------------------------
// Scroll viewers.
// ---------------------------------------------------------------------------

fn is_viewer_class(h: u32) -> bool {
    static VIEWER_HASHES: LazyLock<[u32; 2]> =
        LazyLock::new(|| [joaat("rage__fwuiScrollViewer"), joaat("rage__fwuiSeamlessScrollViewer")]);
    VIEWER_HASHES.contains(&h)
}

/// Watches `obj` if it is a scroll viewer.
fn note_viewer(obj: usize) {
    let Some((vt, h)) = class_of(obj, false) else { return };
    if !is_viewer_class(h) {
        return;
    }
    let mut v = VIEWERS.lock().unwrap_or_else(|e| e.into_inner());
    if v.iter().any(|e| e.0 == obj) {
        return;
    }
    let [x, y] = f32s(obj + VIEWER_OFFSET).unwrap_or([f32::NAN; 2]);
    if v.len() >= VIEWERS_MAX {
        v.remove(0);
    }
    v.push((obj, vt, x, y));
    drop(v);
    write_line(&format!(
        "{{\"k\":\"viewer\",\"f\":{},\"viewer\":{},\"offset\":{}}}",
        larp_gpu::frame::current(),
        widget_json(obj),
        f32s_json(Some([x, y]))
    ));
}

/// Watches the scroll viewers above a widget.
fn note_viewers_above(widget: usize) {
    let mut w = widget;
    for _ in 0..PATH_DEPTH {
        match rd_ptr(w + WIDGET_PARENT) {
            Some(parent) if parent != w => {
                note_viewer(parent);
                w = parent;
            }
            _ => break,
        }
    }
}

/// Lines for the watched viewers whose offset moved since the last frame.
fn viewers_tick() {
    let mut moved = Vec::new();
    {
        let mut v = VIEWERS.lock().unwrap_or_else(|e| e.into_inner());
        v.retain_mut(|(obj, vt, x, y)| {
            if rd_ptr(*obj) != Some(*vt) {
                return false;
            }
            let Some([nx, ny]) = f32s(*obj + VIEWER_OFFSET) else { return false };
            if nx.to_bits() != x.to_bits() || ny.to_bits() != y.to_bits() {
                moved.push((*obj, [*x, *y], [nx, ny]));
                *x = nx;
                *y = ny;
            }
            true
        });
    }
    for (obj, old, now) in moved {
        write_line(&format!(
            "{{\"k\":\"scroll\",\"f\":{},\"viewer\":{},\"old\":{},\"now\":{}}}",
            larp_gpu::frame::current(),
            widget_json(obj),
            f32s_json(Some(old)),
            f32s_json(Some(now))
        ));
    }
}

// ---------------------------------------------------------------------------
// F11, the file.
// ---------------------------------------------------------------------------

/// The data folder (`LARP_DATA_DIR`, else `%LOCALAPPDATA%\larp\data`),
/// never the game's folder.
fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("LARP_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("larp").join("data"))
}

/// `SYSTEMTIME`, filled by `GetLocalTime`.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)]
struct LocalTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocalTime(out: *mut LocalTime);
}

fn local_now() -> (String, String) {
    let mut t = LocalTime::default();
    // SAFETY: a SYSTEMTIME-shaped struct of ours.
    unsafe { GetLocalTime(&mut t) };
    (
        format!("{:04}-{:02}-{:02}", t.year, t.month, t.day),
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}", t.year, t.month, t.day, t.hour, t.minute, t.second, t.ms),
    )
}

fn trace_file_name(date: &str) -> String {
    format!("ui-trace-{date}.log")
}

fn open_file() -> Option<PathBuf> {
    let mut w = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, path)) = w.as_ref() {
        return Some(path.clone());
    }
    let dir = data_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(trace_file_name(&local_now().0));
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(f) => {
            *w = Some((std::io::BufWriter::with_capacity(1 << 20, f), path.clone()));
            Some(path)
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "ui trace: the trace file cannot be opened: nothing recorded");
            None
        }
    }
}

fn flush() {
    let mut w = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((f, _)) = w.as_mut() {
        let _ = f.flush();
    }
}

fn foreground_is_ours() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries; `pid` is ours.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        GetWindowThreadProcessId(hwnd, &mut pid);
        pid == windows_sys::Win32::System::Threading::GetCurrentProcessId()
    }
}

fn set_recording(on: bool) {
    let frame = larp_gpu::frame::current();
    let stamp = local_now().1;
    if on {
        let Some(path) = open_file() else { return };
        let segment = SEGMENT.fetch_add(1, Ordering::Relaxed) + 1;
        for c in &COUNTS {
            c.store(0, Ordering::Relaxed);
        }
        LINES.store(0, Ordering::Relaxed);
        write_line(&format!(
            "{{\"k\":\"rec\",\"on\":true,\"seg\":{segment},\"f\":{frame},\"time\":\"{stamp}\",\"base\":\"{:#x}\",\"pid\":{}}}",
            BASE.load(Ordering::Relaxed),
            std::process::id()
        ));
        RECORDING.store(true, Ordering::Release);
        tracing::info!(segment, frame, file = %path.display(), "ui trace: recording on (F11)");
    } else {
        RECORDING.store(false, Ordering::Release);
        let segment = SEGMENT.load(Ordering::Relaxed);
        let lines = LINES.load(Ordering::Relaxed);
        write_line(&format!("{{\"k\":\"rec\",\"on\":false,\"seg\":{segment},\"f\":{frame},\"time\":\"{stamp}\",\"lines\":{lines}}}"));
        flush();
        let mut counts = String::new();
        for (i, c) in COUNTS.iter().enumerate() {
            let n = c.load(Ordering::Relaxed);
            if n != 0 {
                let _ = write!(counts, "{}{}={n}", if counts.is_empty() { "" } else { " " }, POINTS[i].name);
            }
        }
        let path = WRITER.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, p)| p.display().to_string());
        tracing::info!(
            segment,
            frame,
            lines,
            calls = %if counts.is_empty() { "none".to_string() } else { counts },
            file = path.as_deref().unwrap_or("-"),
            "ui trace: recording off (F11)"
        );
    }
}

/// Every UI frame (the UI's owner thread): F11, the viewers' offsets.
fn frame_tick() {
    let now = now_us();
    let last = LAST_POLL_US.load(Ordering::Relaxed);
    if now.saturating_sub(last) >= POLL_EVERY_US
        && LAST_POLL_US.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        // SAFETY: a plain query.
        let down = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(VK_F11) } < 0;
        if down {
            if !F11_DOWN.swap(true, Ordering::AcqRel) && foreground_is_ours() {
                set_recording(!RECORDING.load(Ordering::Acquire));
            }
        } else {
            F11_DOWN.store(false, Ordering::Release);
        }
    }
    if RECORDING.load(Ordering::Relaxed) {
        viewers_tick();
        // To disk about once a second (a crash keeps the lines before it).
        let flushed = LAST_FLUSH_US.load(Ordering::Relaxed);
        if now.saturating_sub(flushed) >= FLUSH_EVERY_US
            && LAST_FLUSH_US.compare_exchange(flushed, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
        {
            flush();
        }
    }
}

// ---------------------------------------------------------------------------
// Install.
// ---------------------------------------------------------------------------

/// The mapped image's size and `.text` (RVAs), from its headers.
fn image_layout(base: usize) -> Option<(usize, usize, usize)> {
    let nt = base + rd::<u32>(base + 0x3c)? as usize;
    let size = rd::<u32>(nt + 0x50)? as usize;
    let sections = usize::from(rd::<u16>(nt + 6)?);
    let optional = usize::from(rd::<u16>(nt + 0x14)?);
    let first = nt + 0x18 + optional;
    (0..sections).find_map(|i| {
        let s = first + i * 40;
        let name = rd::<[u8; 8]>(s)?;
        name.starts_with(b".text").then(|| {
            let vsize = rd::<u32>(s + 8)? as usize;
            let va = rd::<u32>(s + 12)? as usize;
            Some((size, va, va + vsize))
        })?
    })
}

/// Places the hooks when `LARP_UI_TRACE=1`.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet; this goes
/// after the modules that compare or detour the same functions (it hooks
/// only entries whose bytes are still 1.0.2.1's).
pub unsafe fn install(base: usize) {
    if !*ON {
        return;
    }
    let Some((size, text_start, text_end)) = image_layout(base) else {
        tracing::warn!("ui trace: the image's headers cannot be read: no hook");
        return;
    };
    let stub = match callhook::after_stub(returned) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "ui trace: no return stub: no hook");
            return;
        }
    };
    BASE.store(base, Ordering::Release);
    IMAGE_END.store(base + size, Ordering::Release);
    TEXT_START.store(base + text_start, Ordering::Release);
    TEXT_END.store(base + text_end, Ordering::Release);
    AFTER.store(stub, Ordering::Release);
    let mut placed = Vec::new();
    let mut left = Vec::new();
    for (i, point) in POINTS.iter().enumerate() {
        let at = base + point.rva;
        let mut found = vec![0u8; point.check.len()];
        if !memcheck::read_bytes(at, &mut found) || found != point.check {
            tracing::warn!(
                function = point.name,
                at = format_args!("{:#x}", PREFERRED + point.rva),
                found = %hex(&found),
                "ui trace: not 1.0.2.1's bytes (another build, or another module's detour): this point is not traced"
            );
            left.push(point.name);
            continue;
        }
        // SAFETY: the caller's promise; whole instructions without branches
        // or RIP-relative operands, compared just above.
        match unsafe { callhook::hook_entry(at, &point.check[..point.prologue], BEFORES[i]) } {
            Ok(()) => placed.push(point.name),
            Err(e) => {
                tracing::warn!(function = point.name, error = %e, "ui trace: hook not placed");
                left.push(point.name);
            }
        }
    }
    if !placed.contains(&POINTS[FRAME].name) {
        tracing::warn!("ui trace: no per-frame hook, so no F11: recording from the start");
        set_recording(true);
    }
    tracing::info!(
        placed = placed.len(),
        left_out = %if left.is_empty() { "none".to_string() } else { left.join(" ") },
        folder = %data_dir().map_or("-".to_string(), |d| d.display().to_string()),
        "ui trace: hooks placed (LARP_UI_TRACE=1; F11 starts/stops the recording, file ui-trace-<date>.log)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joaat_matches_the_title() {
        assert_eq!(joaat("rage__fwuiInputMessageMenuOption"), 0x7099_428d);
        assert_eq!(joaat("rage__fwuiInputMessageAccept"), 0x4557_a5df);
        assert_eq!(joaat("rage__fwuiInputMessageItemNavigateAll"), 0xc80b_7bdc);
        assert_eq!(joaat("uiScreenSelectableBehavior"), 0x23a8_c131);
        assert_eq!(joaat("rage__fwuiScrollViewer"), 0x45cb_a9cb);
    }

    #[test]
    fn names_are_unique_and_hold_the_messages() {
        let mut seen = std::collections::HashSet::new();
        for n in NAMES {
            assert!(seen.insert(joaat(n)), "{n} twice or a hash clash");
        }
        for n in ["rage__fwuiInputMessageAnalogMoveSecondary", "uiScreenSecondaryScrollBehavior", "uiFocusedScriptEventBehavior"] {
            assert_eq!(name_of(joaat(n)), Some(n));
        }
    }

    #[test]
    fn points_are_well_formed() {
        assert_eq!(BEFORES.len(), POINTS.len());
        assert_eq!(POINTS[FRAME].what, What::Frame);
        let mut rvas = std::collections::HashSet::new();
        for p in &POINTS {
            assert!(p.prologue >= 5 && p.prologue <= p.check.len(), "{}", p.name);
            assert!(rvas.insert(p.rva), "{} twice", p.name);
        }
    }

    #[test]
    fn getters_decode() {
        // mov eax, [rip+0x3f1a752]; mov [rcx], eax; ret  (0x2a4f500 -> 0x6969c58)
        let code = [0x8b, 0x05, 0x52, 0xa7, 0xf1, 0x03, 0x89, 0x01, 0xc3];
        assert_eq!(getter(&code, 0x2a4_f500), Some(Getter::Global(0x696_9c58)));
        // mov dword [rcx], 0xf700add2; ret
        let code = [0xc7, 0x01, 0xd2, 0xad, 0x00, 0xf7, 0xc3, 0xcc, 0xcc];
        assert_eq!(getter(&code, 0), Some(Getter::Immediate(0xf700_add2)));
        assert_eq!(getter(&[0x90; 9], 0), None);
        // push rsi; sub rsp,0x20; mov rcx,rdx; mov rsi,rdx; call 0x2a299a0 (at 0x2a543f0)
        let slot = [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xd1, 0x48, 0x89, 0xd6, 0xe8, 0xa0, 0x55, 0xfd, 0xff];
        assert_eq!(first_call(&slot, 0x2a5_43f0), Some(0x2a2_99a0));
    }

    #[test]
    fn return_addresses_follow_calls() {
        let at = |tail: &[u8]| {
            let mut b = [0x90u8; 7];
            b[7 - tail.len()..].copy_from_slice(tail);
            after_call(&b)
        };
        assert!(at(&[0xe8, 1, 2, 3, 4])); // call rel32
        assert!(at(&[0xff, 0xd0])); // call rax
        assert!(at(&[0x41, 0xff, 0xd3])); // call r11
        assert!(at(&[0xff, 0x50, 0x08])); // call [rax+8]
        assert!(at(&[0xff, 0x90, 0xa8, 0, 0, 0])); // call [rax+0xa8]
        assert!(at(&[0xff, 0x15, 1, 2, 3, 4])); // call [rip+d]
        assert!(at(&[0xff, 0x54, 0x24, 0x08])); // call [rsp+8]
        assert!(!at(&[0x48, 0x89, 0xc1])); // mov rcx, rax
        assert!(!at(&[0xff, 0xe0])); // jmp rax
        assert!(!at(&[0xff, 0x60, 0x08])); // jmp [rax+8]
    }

    #[test]
    fn the_file_is_named_by_date() {
        assert_eq!(trace_file_name("2026-12-06"), "ui-trace-2026-12-06.log");
        let (date, stamp) = local_now();
        assert_eq!(date.len(), 10);
        assert!(stamp.starts_with(&date));
    }
}
