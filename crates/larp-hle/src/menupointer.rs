//! The mouse on the title's list menus (pause menu, start screens), build
//! 1.0.2.1 (RVAs from the preferred base `0x140000000`). `LARP_MENU_POINTER`:
//! `1` (default when `LARP_MENU_CURSOR=1`) logs and acts, `log` only logs,
//! `0` is off.
//!
//! Why: a test run showed the menus have only focus behaviours
//! (`uiScreenFocusable/Selectable/NavigationBehavior`), no cursor ones, so
//! `INPUT_CURSOR_*` (`crate::menumappings`) moves nothing. While a menu with
//! the cursor actions is on (`crate::contextprobe::cursor_context_active`),
//! the mouse is let go and not on the world map (`crate::mapmouse` owns it)
//! and the `F10` menu is closed, this module:
//! - no input is simulated (no pad pulses): everything goes through the
//!   title's functions, inside the title's own calls of the screen's
//!   navigation ("looks");
//! - hover: the focusable item under the mouse (against the last look's
//!   rects; only a real move of a few pixels retargets it) gets the focus at
//!   the next look: same nav, the title's `0x232ed00(nav, centre)`; another
//!   nav (panel), first the branch that had the focus under the common parent
//!   loses it (`0x232e8a0`, what the D-pad's move between panels does), then
//!   `0x232ed00`. (`0x232ed00` alone between panels left two or three items
//!   lit.)
//! - mouse on no item: the focused item gets the title's "lost the focus"
//!   message (`0x230b540(item, 0)`; the nav's index stays) and "got the
//!   focus" (`0x230b790`) when the mouse is back on it. In a test run the
//!   item stayed lit: the visual is read elsewhere; the dumps log the focus
//!   behaviour's bytes per item (the PC reference: `uiScreenFocusableBehavior +0x20` bit
//!   `0x100` = hover) to find it.
//! - wheel: one D-pad step per notch in the focused list, the title's own
//!   step (`0x232fe90` with its step message `0x63179f0 {dx, dy}`, what the
//!   navigation's handler `0x18601e0` sends for a direction): the list
//!   scrolls with the focus (`0x232ffc0` -> `0x2a28b90` bring into view,
//!   `0x57ceda0` -> `0x232e4f0` scroll/`FocusLinearIndex`), also to rows a
//!   virtualizing list has not built yet. The PC reference does the same: its screen
//!   listener's `Wheel` (`4c4bc8` -> `4df358`) calls the nav's step
//!   `4b382c(nav, dir, dir)`. (`0x232ed00`, used earlier, only focuses
//!   a built row and never scrolls: the focus left the screen, measured in
//!   a test log.) Wheel and keys suspend the hover
//!   until the mouse really moves;
//! - left click on an item: focused natively; accepting it: no native path
//!   found yet (nothing pressed, logged); right click (back): same.
//! - per frame: the looks run in the UI's per-frame update (`0x31f560`,
//!   after its queue drain `0x31f670`: owner thread, data store locked);
//!   hover = `Widget::SetHovered` (`0x2a2fb80`) on the item under the mouse,
//!   the cursor manager the title lost (the PC reference `4df57c`), rebuilt here;
//! - pending: accept, back, tabs (`uiScreenHotkeyBehavior` logged with rects), values.
//!
//! Read from the 1.0.2.1 binary for this module (`uiScreenNavigationBehavior`,
//! vtable `0x1461b9f10`, 0x1b8 bytes):
//! - `+0x30` widget holder (widget = `[holder + 0x10]`, `0x1530dc70`),
//!   `+0x3c` active byte, `+0x60`/`+0x68` (u16) child navigation behaviours
//!   (registered by `0x232fc80`), `+0x70` parent navigation, `+0x78` focus
//!   state (`0x230b6e0` sets it; `+0x150`/`+0x154` its two indices),
//!   `+0x159` bit 4 "items are the widget's children", `+0x19c`/`+0x1a0`
//!   grid indices (`0x232e8f0`/`0x232e910`), `+0x1a8` must be non-zero for
//!   `0x232ed00` to focus in a leaf, `+0x1b1` "has the focus" (`0x232e930`).
//! - `0x232ed00(nav, &point)`: for a nav with child navs, the child whose
//!   widget's centre is nearest the point (recursing into it); for a leaf,
//!   the nearest focusable child widget (`0x2a295e0` = widget `vt+0x330`
//!   walks the children with a functor `{ctx, fn, 0x1422e66b0, 0x140004380}`,
//!   `fn(ctx, child)`, 1 = stop), then sets the focus (`0x230b6e0`), the
//!   indices, the "has focus" byte and tells the parents (`0x232e720`).
//!   Focusable: `0x0c80b90(widget)` in a leaf, `0x232f250(widget)` for a
//!   child nav's widget.
//! - `0x108abf0(widget, &rect)`: the widget's rect `{x, y, w, h}` with the
//!   parents' offsets (`0x108ac40` + `0x108ac70`); the centre is
//!   `xy + 0.5 * wh` (`0x2a29640`, 0.5 at `0x145fc6edc`).
//! - `0x232f110(nav)`: the focused leaf widget under a nav.
//! - Class tests (after the crash at `larp-image+0x230a693`): an
//!   object is a widget only by the title's `0x5359d40` (`vt[3]` IsA with the
//!   widget type of `0x66a3d0`), asked only of a heap object (VirtualQuery)
//!   whose `.rdata` vtable has an IsA-shaped slot 3; a widget's behaviour
//!   list (`+0x78`, `{data, u16 count}`) is walked here, not by `0x0c80c30`.
//! - [I] The rects are in the coordinates of the top widget (followed through
//!   `widget + 0x70`); the mouse is placed in them as a share of the top
//!   widget's rect. The probe's lines (the top's rect and each item's) decide
//!   it. If no item has a rect, the Y of the mouse picks the index of the
//!   list (explicit fallback, `LARP_MENU_POINTER_LIST=top,spacing` as shares
//!   of the client area).
//!
//! Where it runs: the navigation class's vtable slots 8 (`0x18601e0`, its
//! event handler), 10, 13 and 15 (empty functions the UI calls) point at a
//! thunk that notes the object and, on whatever thread the title runs that
//! call (a test run saw the event handler on many threads: the UI runs as
//! jobs), looks at that nav's own screen only (its root through `+0x70`),
//! one look at a time (`try_lock`), at most every ~8 ms per screen; then it
//! jumps to the title's function. Slot 0 (`0x232f510`, destructor)
//! forgets the object. Only the pointers in `.rdata` change, before the
//! title runs, and only when every function used has build 1.0.2.1's
//! bytes; with `LARP_UI_CURSOR_PROBE` the probe's thunks stay underneath.
//!
//! Lines: `menu pointer: ...` (items on screen with pointer, index, focus and
//! rect; each focus moved, each click, a summary every ~5 s).
//!
//! Hook pattern as `crate::mapmouse` (ported from Darner, GPL-3.0, TrustNo1,
//! git.gtahub.st/trustno1/Darner, release v2026.12.04.01); this module is
//! under the same licence.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use larp_loader::callhook;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

const PREFERRED: usize = 0x1_4000_0000;

/// `uiScreenNavigationBehavior`'s vtable and its slots 0..2 in build 1.0.2.1.
const NAV_VTABLE: usize = 0x061b_9f10;
const NAV_FIRST: [usize; 3] = [0x0232_f510, 0x0232_f590, 0x0232_e340];
/// The slots taken: (slot, the function it holds in build 1.0.2.1).
const NAV_SLOTS: [(usize, usize); 5] = [
    (0, 0x0232_f510),
    (8, 0x0186_01e0),
    (10, 0x0595_5790),
    (13, 0x0000_4380),
    (15, 0x0000_4380),
];
const SLOT_DTOR: u32 = 0;

/// The title's functions called, with their first bytes in build 1.0.2.1.
const FOCUS_NEAREST: usize = 0x0232_ed00;
/// The navigation's "focus state from the focused widget" (`0x57ceda0`, the
/// nav in rcx, nothing else read): finds the focused item, its grid x/y
/// (`0x2a824f0`) and calls `0x232e4f0(nav, name, x, y, ...)`, which stores
/// `FocusLinearIndex` (`nav + 0x1a4`) and notifies its bindings
/// (`0x1a3f260`). The D-pad's `nav.step` calls it after each move
/// (ui-trace-completo trecho 12, q33316: `scroll_state` ->
/// `focus_linear_index rdx=0xe66bd5c6 r8=6 r9=6`); `0x232ed00` does not. The
/// Progress grid's panel and counter follow `navigable.FocusLinearIndex`
/// (XML: bound one way to `progress.DataProvider.CurrentItemIndex`).
const FOCUS_SYNC: usize = 0x057c_eda0;
const FOCUS_SYNC_CODE: [u8; 16] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38, 0x66, 0x83, 0x79, 0x68];
static FOCUS_SYNC_OK: AtomicBool = AtomicBool::new(false);
static FOCUS_SYNCS: AtomicU64 = AtomicU64::new(0);
const FOCUS_NEAREST_CODE: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xe8, 0x00, 0x00,
    0x00,
];
/// The title's "lost the focus" / "got the focus" messages to an item
/// (`0x230b6e0` sends them when the nav's focus moves): they light or dim
/// the item, the nav's index is not touched.
const ITEM_UNFOCUSED: usize = 0x0230_b540;
const ITEM_UNFOCUSED_CODE: [u8; 12] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x7c, 0x24, 0x28];
const ITEM_FOCUSED: usize = 0x0230_b790;
const ITEM_FOCUSED_CODE: [u8; 11] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x7c, 0x24, 0x28];
/// The item's focus state, as `0x230b540`/`0x230b790` set it: the type id of
/// its focus behaviour (`0x0c80c20` reads `[0x14685aaa0]`), the behaviour
/// lookup in a widget's list (`0x0c80c30`) and the "the widget keeps it
/// itself" test (`0x230b170`): widget `+0x1c1` (`0x2a320b0`) or behaviour
/// `+0x40` (`0x230b020`).
const FOCUS_TYPE_READ: usize = 0x00c8_0c20;
const FOCUS_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x7a, 0x9e, 0xbd, 0x05, 0x89, 0x01, 0xc3];
const FOCUS_TYPE_ID: usize = 0x0685_aaa0;
const BEHAVIOUR_FIND: usize = 0x00c8_0c30;
const BEHAVIOUR_FIND_CODE: [u8; 9] = [0x48, 0x83, 0xec, 0x28, 0x48, 0x85, 0xc9, 0x74, 0x11];
const ITEM_KEEPS_FOCUS: usize = 0x0230_b170;
const ITEM_KEEPS_FOCUS_CODE: [u8; 11] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x7c, 0x24, 0x24];
/// `uiScreenHotkeyBehavior` (the tab bars' LB/RB are candidates): its
/// vtable, slots 0..2 and the slots noted (0 destructor, 8 event handler).
const HOTKEY_VTABLE: usize = 0x061b_ea00;
const HOTKEY_FIRST: [usize; 3] = [0x0232_cec0, 0x022f_9850, 0x0067_f210];
const HOTKEY_SLOTS: [(usize, usize); 2] = [(0, 0x0232_cec0), (8, 0x00f2_c1d0)];
/// The UI's per-frame update (`0x31f560`, the game skeleton's entry of hash
/// `0x2a907de0`): takes the UI owner object `[0x149e24e10]` for its thread,
/// locks the UI data store `[0x149e24da8]` and drains the UI message queue
/// (`call 0x31f670` at `0x31f5f2`). Our cursor update runs right after that
/// call returns: the UI's owner thread, the store locked, the queue drained
///.
const FRAME_UPDATE: usize = 0x0031_f560;
const FRAME_UPDATE_CODE: [u8; 9] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28];
const QUEUE_DRAIN_SITE: usize = 0x0031_f5f2;
const QUEUE_DRAIN: usize = 0x0031_f670;
const QUEUE_DRAIN_CODE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x50];
const UI_OWNER: usize = 0x09e2_4e10;
/// `Widget::SetHovered(widget, on)` (`0x2a2fb80`): `+0x1c0`, then HoverOn
/// (`0x146317380`) / HoverOff (`0x1463173c0`) to the widget's behaviours;
/// the focusable's handler (`0x1a3eee0`) calls `Focusable::SetHovered`
/// (`0x230afe0`, `+0x41`, publishes `Hovered`). The start of that chain (the
/// cursor manager, the PC reference `4df57c`) was removed from the title: we are it.
const SET_HOVERED: usize = 0x02a2_fb80;
const SET_HOVERED_CODE: [u8; 12] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x38, 0x91, 0xc0, 0x01, 0x00, 0x00];
/// Type ids (as the classes' "type id" getters read them) of
/// `uiScreenSelectableBehavior` (`0x232ccd0` reads `[0x146868c70]`), the tab's
/// selectable (`0x1461ba540`, `0x232a000` reads `[0x146869000]`) and the ranged
/// value behaviour (`0x1461b89a0`, `0x23367c0` reads `[0x146867658]`).
const SEL_TYPE_READ: usize = 0x0232_ccd0;
const SEL_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x9a, 0xbf, 0x53, 0x04, 0x89, 0x01, 0xc3];
const SEL_TYPE_ID: usize = 0x0686_8c70;
const TAB_TYPE_READ: usize = 0x0232_a000;
const TAB_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0xfa, 0xef, 0x53, 0x04, 0x89, 0x01, 0xc3];
const TAB_TYPE_ID: usize = 0x0686_9000;
const RANGED_TYPE_READ: usize = 0x0233_67c0;
const RANGED_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x92, 0x0e, 0x53, 0x04, 0x89, 0x01, 0xc3];
const RANGED_TYPE_ID: usize = 0x0686_7658;
/// The selectable's activation (`0x232cc00(this, flags)`): what its message
/// handler (slot 21, `0x232c680`) calls once the message is its accept:
/// flags `0x200` for a cursor click (code 1), `8` for the pad's accept; it
/// checks `+0x58 & 2` and "can activate" (`0x2329df0`), then `0x2329e60`.
/// The tab's selectable (slot 21 `0x2329b40`) ends in the same `0x2329e60`.
const ACTIVATE: usize = 0x0232_cc00;
const ACTIVATE_CODE: [u8; 12] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcf, 0x48, 0x8b];
/// The ranged value behaviour (`0x1461b89a0`): one step `0x2336470(this, dir)`
/// (slot 29), a normalized position `0x2336600(this, t: f32)` (slot 30).
const RANGED_STEP: usize = 0x0233_6470;
const RANGED_STEP_CODE: [u8; 10] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x85, 0xd2, 0x0f, 0x84];
const RANGED_SET: usize = 0x0233_6600;
const RANGED_SET_CODE: [u8; 12] = [0x56, 0x48, 0x83, 0xec, 0x20, 0xc5, 0xfb, 0x10, 0x81, 0xc0, 0x00, 0x00];
/// The tab's selectable (`0x1461ba540`): slots 0..2 and the ones noted.
const TAB_VTABLE: usize = 0x061b_a540;
const TAB_FIRST: [usize; 3] = [0x0232_9990, 0x022f_9850, 0x0232_9660];
const TAB_SLOTS: [(usize, usize); 2] = [(0, 0x0232_9990), (8, 0x0232_9a90)];
/// The tab control (`0x1461ba3e0`, 0x2d8 bytes): type id read by `0x232c380`
/// (`[0x146868fb8]`), current index `+0x290`, count `+0x288`; `0x232be50(this,
/// old, dir)` applies a new index (what LB/RB's `0x232be00`/`0x232bdb0` call
/// after writing `+0x290`).
const CONTROL_TYPE_READ: usize = 0x0232_c380;
const CONTROL_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x32, 0xcc, 0x53, 0x04, 0x89, 0x01, 0xc3];
const CONTROL_TYPE_ID: usize = 0x0686_8fb8;
const CONTROL_VTABLE: usize = 0x061b_a3e0;
const TAB_APPLY: usize = 0x0232_be50;
const TAB_APPLY_CODE: [u8; 12] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x39, 0x91, 0x90, 0x02, 0x00];
/// The adjustable behaviour base (`uiScreenAdjustableBehaviorBase`, 0xa0
/// bytes; type id read by `0x23330c0`, `[0x146867ff0]`): its message handler
/// (slot 21, `0x2332a60`) takes the left/right message whose type
/// `0x2333060(+0x90, +0x94, &type)` gives, then `vt+0xe0(this, msg)` reads the
/// direction as the signed byte `msg+8` (`0x2335d00` → `vt+0xe8`, the step).
const ADJ_TYPE_READ: usize = 0x0233_30c0;
const ADJ_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x2a, 0x4f, 0x53, 0x04, 0x89, 0x01, 0xc3];
const ADJ_TYPE_ID: usize = 0x0686_7ff0;
const ADJ_MESSAGE_TYPE: usize = 0x0233_3060;
const ADJ_MESSAGE_TYPE_CODE: [u8; 10] = [0x89, 0xc8, 0x4c, 0x89, 0xc1, 0xf6, 0xc2, 0x01, 0x74, 0x07];
/// The message handlers (slot 21) we hand our message to: selectable,
/// hotkey, tab selectable, adjustable. A behaviour whose slot 21 is another
/// function is not given a message.
const HANDLERS: [usize; 4] = [0x0232_c680, 0x0233_1730, 0x0232_9b40, 0x0233_2a60];
const HANDLER_CODES: [[u8; 8]; 4] = [
    [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53],
    [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57],
    [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57],
    [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48],
];
/// The tab control's previous / next (LB / RB).
const TAB_PREV: usize = 0x0232_be00;
const TAB_PREV_CODE: [u8; 12] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x8b, 0xb9, 0x90, 0x02, 0x00, 0x00];
const TAB_NEXT: usize = 0x0232_bdb0;
const TAB_NEXT_CODE: [u8; 12] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x81, 0x88, 0x02, 0x00, 0x00];
/// The navigation's step by a direction (`0x232fe90(nav, &message)`): the
/// one caller is the navigation's handler `0x18601e0` (D-pad message
/// `0xf700add2`), which builds the step message on its stack. For the
/// message type `0xc80b7bdc` it reads `dx`/`dy` as bytes at `+0x10`/`+0x11`
/// (`0x232ff3e`), steps with `0x232ffc0(nav, dx, dy)` (child navs: the
/// focused one first; leaf: the next index, `0x230b6e0` focus,
/// `0x2a28b90` bring into view) and, on 2 (moved), `0x57ceda0` (scroll
/// state, `FocusLinearIndex`) and the moved message to the listeners
/// (`0x23c2c40`). Returns 0 (no move: end of the list), 1 or 2.
const NAV_STEP: usize = 0x0232_fe90;
const NAV_STEP_CODE: [u8; 24] = [
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8b, 0x02, 0x48, 0x8d, 0x5c, 0x24, 0x34, 0x48, 0x89,
    0xcf, 0x48, 0x89, 0xd6, 0x48,
];
/// `movsx ebx, byte [rsi+0x10]; movsx r8d, byte [rsi+0x11]`: the step's bytes.
const NAV_STEP_BYTES_AT: usize = 0x0232_ff3e;
const NAV_STEP_BYTES_CODE: [u8; 9] = [0x0f, 0xbe, 0x5e, 0x10, 0x44, 0x0f, 0xbe, 0x46, 0x11];
/// `cmp eax, 0xc80b7bdc` in the step: the message type it reads as bytes.
const NAV_STEP_TYPE_CMP: usize = 0x0232_feef;
const NAV_STEP_TYPE_CMP_CODE: [u8; 5] = [0x3d, 0xdc, 0x7b, 0x0b, 0xc8];
/// The step message's class (`.rdata`): slot 0 IsA (`0x2a543b0`), slot 1
/// its type (`0x2a543f0`, through `0x2a299a0` = `[0x6969c18]`).
const STEP_MESSAGE_VTABLE: usize = 0x0631_79f0;
const STEP_MESSAGE_SLOTS: [usize; 2] = [0x02a5_43b0, 0x02a5_43f0];
const STEP_MESSAGE_TYPE_ID: usize = 0x0696_9c18;
const STEP_MESSAGE_TYPE: u32 = 0xc80b_7bdc;
const DROP_BRANCH: usize = 0x0232_e8a0;
const DROP_BRANCH_CODE: [u8; 13] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xc8, 0x66, 0x83, 0x78, 0x68, 0x00];
const FOCUSED_WIDGET: usize = 0x0232_f110;
const FOCUSED_WIDGET_CODE: [u8; 13] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xc8, 0x66, 0x83, 0x78, 0x68, 0x00];
const WIDGET_RECT: usize = 0x0108_abf0;
const WIDGET_RECT_CODE: [u8; 14] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89, 0xcf, 0x48, 0x8b, 0x49, 0x70];
const WIDGET_CHILDREN: usize = 0x02a2_95e0;
const WIDGET_CHILDREN_CODE: [u8; 13] = [0x48, 0x8b, 0x01, 0x48, 0x8b, 0x80, 0x30, 0x03, 0x00, 0x00, 0x48, 0xff, 0xe0];
const WIDGET_FOCUSABLE: usize = 0x00c8_0b90;
const WIDGET_FOCUSABLE_CODE: [u8; 15] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xce, 0xe8, 0x41, 0x00, 0x00, 0x00,
];
const NAV_WIDGET_FOCUSABLE: usize = 0x0232_f250;
const NAV_WIDGET_FOCUSABLE_CODE: [u8; 14] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x7c, 0x24, 0x24, 0x48, 0x89, 0xce];
/// The functor's copy function and empty function, as `0x232ed00` passes them.
const FUNCTOR_MANAGER: usize = 0x022e_66b0;
const FUNCTOR_MANAGER_CODE: [u8; 9] = [0x48, 0x85, 0xc9, 0x74, 0x10, 0x48, 0x8b, 0x42, 0x20];
const EMPTY_FUNCTION: usize = 0x0000_4380;
/// The title's "as widget" (`0x5359d40`: `vt[3](obj, &type)` with the widget
/// type id of `0x066a3d0`, `[0x146974ae8]`; the object or 0): the class test
/// the widget's own child walk (`0x5359cc0`) makes before reading
/// `+0x16c`/`+0x170`.
const AS_WIDGET: usize = 0x0535_9d40;
const AS_WIDGET_CODE: [u8; 25] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x7c, 0x24, 0x24, 0x48, 0x89, 0xce, 0x48, 0x89, 0xf9, 0xe8, 0x7a, 0x06,
    0x31, 0xfb, 0x48, 0x8b, 0x06,
];
const WIDGET_TYPE_READ: usize = 0x0066_a3d0;
const WIDGET_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x12, 0xa7, 0x30, 0x06, 0x89, 0x01, 0xc3];
/// The widget base class's IsA (slot 3 of `0x146310470`, its vtable).
const WIDGET_ISA: usize = 0x02a2_c600;
/// Sizes read as one block before an object is handed to the title: the
/// widget base class (its deleting destructor `0x22cc910` frees 0x1c0), the
/// navigation (0x1b8), the tab control (0x2d8), the smallest behaviour field
/// read through the list (`+0x41`, focusable).
const WIDGET_BYTES: u64 = 0x1c0;
const NAV_BYTES: u64 = 0x1b8;
const CONTROL_BYTES: u64 = 0x2d8;
const HOTKEY_BYTES: u64 = 0xa8;
const BEHAVIOUR_BYTES: u64 = 0x48;
/// More behaviours than this on one widget: not a behaviour list.
const MAX_BEHAVIOURS: u64 = 64;
/// The Settings screen's tab bar is not a `uiScreenTabControlBehavior`: it
/// is a widget, `rage__fwuiTabHeaderControl` (`COR_TabHeaderControl` in
/// `SCRN_SettingsMenu`, vtable `0x1463149a0`, 0x350 bytes; type id
/// `[0x146975dc8]` = joaat of the name, read by `0x2a2fd10`), whose tab
/// items are `rage__fwuiTabItemControl` widgets (`controls/user/tab_shard`,
/// type id `[0x146975b80]`, `0x2a2c1c0`). Read in the binary:
/// - `+0x310`: the items' container path holder (`0x2a2c040`: widget
///   `[holder + 8]`), its children (`+0x16c`/`+0x170`) are the tabs and
///   their index is the tab index; `+0x33c` current index; `+0x34d` = 2 while
///   a change runs (the LB/RB handler finishes it first);
/// - `0x2a2eb70(header, index, forward)`: select a tab (what the LB/RB
///   handler `0x2a2e820`, message `rage__fwuiInputMessageItemNavigatePage`,
///   calls after `0x2a2ea40` next / `0x2a2ead0` previous visible index).
const TAB_HEADER_TYPE_READ: usize = 0x02a2_fd10;
const TAB_HEADER_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0xb2, 0x60, 0xf4, 0x03, 0x89, 0x01, 0xc3];
const TAB_HEADER_TYPE_ID: usize = 0x0697_5dc8;
const TAB_ITEM_TYPE_READ: usize = 0x02a2_c1c0;
const TAB_ITEM_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0xba, 0x99, 0xf4, 0x03, 0x89, 0x01, 0xc3];
const TAB_ITEM_TYPE_ID: usize = 0x0697_5b80;
const TAB_SELECT: usize = 0x02a2_eb70;
const TAB_SELECT_CODE: [u8; 19] = [
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x89, 0x30, 0x03, 0x00, 0x00,
];
const TAB_NEXT_VISIBLE: usize = 0x02a2_ea40;
const TAB_NEXT_VISIBLE_CODE: [u8; 15] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcb, 0x48];
const TAB_PREV_VISIBLE: usize = 0x02a2_ead0;
const TAB_PREV_VISIBLE_CODE: [u8; 15] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xcf, 0x48];
/// The tab bar's own input object, the one LB/RB reach (recorded:
/// ui-trace-a recording trecho 5, q14735: `ItemNavigatePage dx=1` is delivered
/// as a kind-1 item to `0x137fc7ca8` = header `0x137fc7ad0` + 0x1d8, vtable
/// `0x6314fe0` (class hash `0x60153ffa`), result 2; inside it the header's
/// select (from `0x2a2e8fc`) and `MAP_MENU 5c38eb29 01` (the page change);
/// next the layers are `[SUB_Brief, SCRN_Main]` and the D-pad reaches
/// `SP_Index`. Measured (Progress menu): header `0x137c41690`,
/// object `0x137c41868`, the same + 0x1d8). Its slot 21 `0x2a26ce0`: the
/// message IsA `[obj + 0x90]` (msg slot 0), `+0x3c` on, the header's
/// `+0x153` (enabled) 1, then `0x2a26700`: the message's type (msg slot 2)
/// against `[0x6969bb8]` (joaat `rage__fwuiInputMessageItemNavigate`, as
/// written) gives the step from the i8 at `+0x10`; `0x2a261a0` selects.
const TAB_INPUT_OFFSET: u64 = 0x1d8;
const TAB_INPUT_VTABLE: usize = 0x0631_4fe0;
const TAB_INPUT_HANDLER: usize = 0x02a2_6ce0;
const TAB_INPUT_HANDLER_CODE: [u8; 15] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x8b, 0x81, 0x90, 0x00, 0x00, 0x00];
const TAB_INPUT_WANTS: u64 = 0x90;
const NAV_MESSAGE_TYPE_ID: usize = 0x0696_9bb8;
const NAV_MESSAGE_TYPE_VALUE: u32 = 0xcdf9_7b9d;
const HEADER_BYTES: u64 = 0x350;
const HEADER_ITEMS: u64 = 0x310;
const HEADER_INDEX: u64 = 0x33c;
const HEADER_CHANGING: u64 = 0x34d;
/// The pad A's message type (`rage__fwuiInputMessageAccept`, `[0x1469697a0]`,
/// read by `0x2a506f0`). A list row of the Settings can have two selectables
/// (`settings_list_item_radio_toggle`: `selectable` waits for Accept and
/// fires `radio_button_pressed` → `0x23accd0`, the preview;
/// `restoreDefaultsSingleHotkey` waits for `ResetDefaultSingleOption`,
/// `[0x146969860]`): the click goes to the one that waits for Accept.
const ACCEPT_TYPE_READ: usize = 0x02a5_06f0;
const ACCEPT_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0xaa, 0x90, 0xf1, 0x03, 0x89, 0x01, 0xc3];
const ACCEPT_TYPE_ID: usize = 0x0696_97a0;
const RESET_SINGLE_TYPE_ID: usize = 0x0696_9860;
/// The world map's cursor behaviour (`uiMapCursorBehavior`, 0x170 bytes,
/// vtable `0x1461bae50`; the "MapInputHandler" of `crate::mapmouse`): slots
/// 0..2 and the ones noted, 0 (destructor) and 7 (its per-frame update), so
/// the map screen's widget tree is known while the map is open (holder
/// `+0x30`, widget `[holder + 0x10]`, the `UIMapViewNavigable` of `SCRN_Map`).
const MAP_CURSOR_VTABLE: usize = 0x061b_ae50;
const MAP_CURSOR_FIRST: [usize; 3] = [0x0232_2dc0, 0x022f_9850, 0x0232_28c0];
const MAP_CURSOR_SLOTS: [(usize, usize); 2] = [(0, 0x0232_2dc0), (7, 0x0232_2ea0)];
const MAP_CURSOR_BYTES: u64 = 0x170;
/// `rage__fwuiInputMessageMenuOption` (the D-pad right's message on the map:
/// `INPUT_MAP_MENU_RIGHT`, XML `MAP` context): its type id (joaat of the name,
/// read by `0x2a503a0`), and the name hash (`+0x38`, joaat as written) of the
/// map screen's hotkey that waits for it, `drillIn` (`SCRN_Map`:
/// ScriptEventOp `MAP_MENU`/`DRILL_IN`, enabled by
/// `UiMapDataProvider._isDrillInItemSelected`). A hotkey keeps the type it
/// waits for at `+0x98` and is on while `+0x3c` is 1 (its handler
/// `0x2331730` reads both).
const MENU_OPTION_TYPE_ID: usize = 0x0696_98a0;
const MENU_OPTION_TYPE_VALUE: u32 = 0x7099_428d;
const DRILL_IN_NAME: u32 = 0xfdd3_fe36;
const HOTKEY_NAME: u64 = 0x38;
const HOTKEY_ON: u64 = 0x3c;
const HOTKEY_WANTS: u64 = 0x98;
/// The map screen's `back` hotkey (on `SUB_Map`, the subscreen that also has
/// `drillIn`; XML `000028`: Message `rage__fwuiInputMessagePreAccept`,
/// ScriptEventOp `MAP_MENU`/`BACK`): its name hash (`+0x38`, joaat as
/// written) and the type id it waits for (`+0x98`, joaat of
/// `rage__fwuiInputMessagePreAccept` as written). Recorded with the pad
/// (ui-trace-a recording trecho 6, q16373): the D-pad left in the opened index
/// gives `Msg.PreAccept` (vt `0x6318110`); the dispatcher offers it to `exit`
/// (result 0: it waits for Back) and then to this hotkey (result 2), which
/// posts `MAP_MENU 8c9841b8 01 74864137` (BACK); the index closes and the
/// D-pad goes to the side bar again (q16451). Not `exit`/Back: that one is
/// `MenuExit`, which closes the map when no index is open.
const BACK_NAME: u32 = 0x3741_8674;
const PRE_ACCEPT_TYPE_VALUE: u32 = 0x234c_3672;

/// Nav fields (see the module's notes).
const NAV_HOLDER: u64 = 0x30;
const NAV_ACTIVE: u64 = 0x3c;
const NAV_CHILDREN: u64 = 0x60;
const NAV_CHILD_COUNT: u64 = 0x68;
const NAV_PARENT: u64 = 0x70;
const NAV_FOCUS_INDEX: u64 = 0x150;
const NAV_FLAGS: u64 = 0x159;
const NAV_GRID: u64 = 0x19c;
const NAV_READY: u64 = 0x1a8;
const NAV_HAS_FOCUS: u64 = 0x1b1;
const WIDGET_PARENT: u64 = 0x70;

const LIVE_MAX: usize = 64;
/// A nav counts as on screen while one of its slots ran this recently.
const LIVE_FRESH_US: u64 = 300_000;
const TICK_EVERY_US: u64 = 8_000;
const SUMMARY_EVERY_US: u64 = 5_000_000;
const MAX_DEPTH: usize = 8;
const MAX_ITEMS: usize = 256;
const MAX_DUMPS: u32 = 40;
const DUMP_SETTLE_US: u64 = 1_500_000;
const ACTION_LINES: u32 = 40;
const WHEEL_NOTCH: i32 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    Log,
    On,
}

static MODE: LazyLock<Mode> = LazyLock::new(|| match std::env::var("LARP_MENU_POINTER") {
    Ok(v) if v.trim() == "1" => Mode::On,
    Ok(v) if v.trim().eq_ignore_ascii_case("log") => Mode::Log,
    Ok(v) if v.trim() == "0" => Mode::Off,
    _ if std::env::var("LARP_MENU_CURSOR").is_ok_and(|v| v.trim() == "1") => Mode::On,
    _ => Mode::Off,
});

/// The world map's side bar and tab bar (`LARP_MENU_POINTER_MAP`, on unless
/// `0`): see [`map_on`].
static MAP_MODE: LazyLock<bool> =
    LazyLock::new(|| !std::env::var("LARP_MENU_POINTER_MAP").is_ok_and(|v| v.trim() == "0"));

/// The Y fallback's list: top and spacing, as shares of the client area.
static LIST_FALLBACK: LazyLock<(f32, f32, bool)> = LazyLock::new(|| {
    let parsed = std::env::var("LARP_MENU_POINTER_LIST").ok().and_then(|v| {
        let mut it = v.split(',').map(|s| s.trim().parse::<f32>().ok());
        match (it.next().flatten(), it.next().flatten()) {
            (Some(top), Some(spacing)) if top.is_finite() && spacing.is_finite() && spacing > 0.0 => Some((top, spacing)),
            _ => None,
        }
    });
    match parsed {
        Some((top, spacing)) => (top, spacing, true),
        None => (0.30, 0.055, false),
    }
});

static BASE: AtomicUsize = AtomicUsize::new(0);
static LIVE: [AtomicU64; LIVE_MAX] = [const { AtomicU64::new(0) }; LIVE_MAX];
static LIVE_SEEN: [AtomicU64; LIVE_MAX] = [const { AtomicU64::new(0) }; LIVE_MAX];
static LAST_TICK_US: AtomicU64 = AtomicU64::new(0);
static NEXT_SUMMARY_US: AtomicU64 = AtomicU64::new(0);
static SLOT_CALLS: [AtomicU64; NAV_SLOTS.len()] = [const { AtomicU64::new(0) }; NAV_SLOTS.len()];
static TICKS: AtomicU64 = AtomicU64::new(0);
static OUTSIDE: AtomicU64 = AtomicU64::new(0);
static BACKS: AtomicU64 = AtomicU64::new(0);
static WHEELS: AtomicU64 = AtomicU64::new(0);
/// Wheel notches the title's step moved the focus by; wheel batches that moved nothing (list end).
static WHEEL_LIST_STEPS: AtomicU64 = AtomicU64::new(0);
static WHEEL_LIST_ENDS: AtomicU64 = AtomicU64::new(0);

/// The mouse over the client area (share of it), and counters of its moves
/// and left clicks (the window's thread writes, the looks read).
static POS_X: AtomicU32 = AtomicU32::new(0x3f00_0000);
static POS_Y: AtomicU32 = AtomicU32::new(0x3f00_0000);
static WHEEL_REST: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

static STATE: Mutex<State> = Mutex::new(State::new());

thread_local! {
    static IN_TICK: Cell<bool> = const { Cell::new(false) };
    /// The look runs from the UI's per-frame update (the owner thread).
    static FROM_FRAME: Cell<bool> = const { Cell::new(false) };
    /// Calls of the queue drain under way on this thread: their real return.
    static DRAIN_CALLS: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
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

// ---------------------------------------------------------------------------
// The title's objects.
// ---------------------------------------------------------------------------

/// # Safety
/// `T` is plain data (integers, floats): every bit pattern valid.
unsafe fn rd<T: Copy>(at: u64) -> T {
    // Every read of the title's memory is checked first: committed, readable,
    // not a guard page (a value that only looks like a pointer, such as
    // 0x400000000, gave an access violation in our code), and
    // copied by `crate::memcheck`'s watched copy (a page gone since the check
    // fails the read instead of faulting). An unreadable address reads as
    // zero (callers take 0 as "no").
    if (at >> 47) != 0 {
        UNREADABLE.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the plain integer / float types read here are valid as zero.
        return unsafe { std::mem::zeroed() };
    }
    match crate::memcheck::read::<T>(at as usize) {
        Some(v) => v,
        None => {
            UNREADABLE.fetch_add(1, Ordering::Relaxed);
            // SAFETY: as above.
            unsafe { std::mem::zeroed() }
        }
    }
}

static UNREADABLE: AtomicU64 = AtomicU64::new(0);

/// `[at, at + len)` is committed, readable memory, no guard page
/// (`crate::memcheck`: the answers it keeps for 0.2 s, shared by every
/// thread; a mapped view asked again).
fn readable(at: u64, len: usize) -> bool {
    if (at >> 47) != 0 {
        return false;
    }
    crate::memcheck::readable(at as usize, len)
}

/// The title image's ranges (absolute): the whole image, `.text`, `.rdata`.
#[derive(Clone, Copy, Debug)]
struct Sections {
    image: (u64, u64),
    text: (u64, u64),
    rdata: (u64, u64),
}

static SECTIONS: std::sync::OnceLock<Sections> = std::sync::OnceLock::new();

/// The image's `.text` and `.rdata` from its section headers.
fn sections_of(base: usize) -> Option<Sections> {
    let size = image_size(base);
    // SAFETY: a mapped image keeps its headers; every read is bounds-checked
    // against the image size the headers gave.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        let count = ((nt + 6) as *const u16).read_unaligned() as usize;
        let optional = ((nt + 0x14) as *const u16).read_unaligned() as usize;
        let first = nt + 0x18 + optional;
        let (mut text, mut rdata) = (None, None);
        for i in 0..count.min(96) {
            let s = first + i * 40;
            if s + 40 > base + size {
                break;
            }
            let name = std::slice::from_raw_parts(s as *const u8, 8);
            let vsize = ((s + 8) as *const u32).read_unaligned() as u64;
            let va = ((s + 12) as *const u32).read_unaligned() as u64;
            if va + vsize > size as u64 {
                continue;
            }
            let range = (base as u64 + va, base as u64 + va + vsize);
            if name == b".text\0\0\0" && text.is_none() {
                text = Some(range);
            } else if name == b".rdata\0\0" && rdata.is_none() {
                rdata = Some(range);
            }
        }
        Some(Sections {
            image: (base as u64, (base + size) as u64),
            text: text?,
            rdata: rdata?,
        })
    }
}

fn inside(range: (u64, u64), at: u64, len: u64) -> bool {
    at >= range.0 && at.checked_add(len).is_some_and(|end| end <= range.1)
}

/// A heap object of the title: 8-aligned, outside the image, `[p, p + len)`
/// committed and readable (VirtualQuery). The crash of a test run (
/// `larp-image+0x230a693`) came from an "object" inside the image: a `.rdata`
/// vtable taken for a widget, whose `+0x78` (a slot: code at `0x52cac70`) went
/// to `0x0c80c30` as its behaviour list.
fn heap_object(s: &Sections, p: u64, len: u64) -> bool {
    ptr_ok(p) && p & 7 == 0 && !inside(s.image, p, 1) && readable(p, len as usize)
}

/// The `IsA(this, &type_id)` shapes of the title (vtable slot 3), checked on
/// the 1.0.2.1 binary: every widget class (42 functions reaching
/// `0x2a2c600`, the widget's) and every behaviour class this module asks for
/// (`0x2329a00`, `0x232a690`, `0x232c610`, `0x2333100`, `0x2336410`,
/// `0x230af30`) is one of the two: read the class's type id with a getter,
/// compare, else ask the parent class (tail call). No other effect.
const ISA_SHAPE_A: [u8; 18] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x7c, 0x24, 0x24, 0x48, 0x89, 0xd6, 0x48, 0x89, 0xf9, 0xe8,
];
const ISA_SHAPE_B: [u8; 22] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x5c, 0x24, 0x2c, 0x48, 0x89, 0xce, 0x48, 0x89, 0xd7, 0x48, 0x89,
    0xd9, 0xe8,
];

fn code_is(s: &Sections, at: u64, expected: &[u8]) -> bool {
    inside(s.text, at, expected.len() as u64)
        && readable(at, expected.len())
        // SAFETY: inside the image's `.text`, found readable.
        && unsafe { std::slice::from_raw_parts(at as *const u8, expected.len()) } == expected
}

/// `f` has an IsA shape and its first call is a type-id getter
/// (`mov eax, [rip+x]; mov [rcx], eax; ret` or `mov dword [rcx], imm; ret`).
fn isa_shaped(s: &Sections, f: u64) -> bool {
    let len = if code_is(s, f, &ISA_SHAPE_A) {
        ISA_SHAPE_A.len()
    } else if code_is(s, f, &ISA_SHAPE_B) {
        ISA_SHAPE_B.len()
    } else {
        return false;
    } as u64;
    let at = f + len;
    if !inside(s.text, at, 4) {
        return false;
    }
    // SAFETY: inside `.text` (readable, checked by `code_is` on the same page run).
    let rel = unsafe { (at as *const i32).read_unaligned() };
    let getter = (at + 4).wrapping_add(rel as i64 as u64);
    if !inside(s.text, getter, 9) || !readable(getter, 9) {
        return false;
    }
    // SAFETY: inside `.text`, found readable.
    let g = unsafe { std::slice::from_raw_parts(getter as *const u8, 9) };
    (g[0] == 0x8b && g[1] == 0x05 && g[6..9] == [0x89, 0x01, 0xc3]) || (g[0] == 0xc7 && g[1] == 0x01 && g[6] == 0xc3)
}

/// What we know of a vtable: its slot 3 is a title IsA we may call; whether
/// its class is a widget (the title's own `0x5359d40`).
#[derive(Clone, Copy)]
struct ClassSeen {
    isa: bool,
    widget: Option<bool>,
}

thread_local! {
    /// Per vtable (static data of the image: the answers never change).
    static CLASSES: std::cell::RefCell<std::collections::HashMap<u64, ClassSeen>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn class_seen(vtable: u64) -> Option<ClassSeen> {
    CLASSES.with(|c| c.borrow().get(&vtable).copied())
}

fn class_note(vtable: u64, seen: ClassSeen) {
    CLASSES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 4096 {
            c.clear();
        }
        c.insert(vtable, seen);
    });
}

/// The vtable is in `.rdata`, readable through slot 3, and slot 3 is an IsA
/// of the title's shape (so calling it only answers a class question).
fn vtable_isa(s: &Sections, vtable: u64) -> bool {
    if let Some(seen) = class_seen(vtable) {
        return seen.isa;
    }
    let ok = vtable & 7 == 0
        && inside(s.rdata, vtable, 0x20)
        && readable(vtable, 0x20)
        // SAFETY: inside `.rdata`, found readable.
        && isa_shaped(s, unsafe { ((vtable + 0x18) as *const u64).read_unaligned() });
    class_note(vtable, ClassSeen { isa: ok, widget: None });
    ok
}

/// The title's IsA (slot 3) on an object whose vtable passed [`vtable_isa`].
///
/// # Safety
/// `obj` is a readable heap object whose vtable passed [`vtable_isa`].
unsafe fn title_isa(obj: u64, type_id: u32) -> bool {
    type IsAFn = unsafe extern "C" fn(u64, *const u32) -> u8;
    // SAFETY: the caller's promise: slot 3 is an IsA of the title's shape.
    unsafe {
        let isa = rd::<u64>(rd::<u64>(obj) + 0x18) as usize;
        std::mem::transmute::<usize, IsAFn>(isa)(obj, &type_id) & 1 != 0
    }
}

thread_local! {
    /// Per (vtable, type id): the IsA answer (static: a class's chain).
    static IS_A: std::cell::RefCell<std::collections::HashMap<(u64, u32), bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// `obj` is of the class `type_id` (or a subclass), by its own IsA (slot 3),
/// asked only of a heap object whose vtable passed [`vtable_isa`]; kept per
/// (vtable, type).
fn class_is(obj: u64, type_id: u32, bytes: u64) -> bool {
    let Some(s) = SECTIONS.get() else {
        return false;
    };
    if type_id == 0 || !heap_object(s, obj, bytes) {
        return false;
    }
    // SAFETY: a checked read.
    let vtable = unsafe { rd::<u64>(obj) };
    if !vtable_isa(s, vtable) {
        return false;
    }
    if let Some(&yes) = IS_A.with(|c| c.borrow().get(&(vtable, type_id)).copied()).as_ref() {
        return yes;
    }
    // SAFETY: a heap object whose slot 3 is an IsA of the title's shape.
    let yes = unsafe { title_isa(obj, type_id) };
    IS_A.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 4096 {
            c.clear();
        }
        c.insert((vtable, type_id), yes);
    });
    yes
}

/// A type id of the title (its `.data` global, checked at install).
fn type_id_at(rva: usize) -> u32 {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return 0;
    }
    // SAFETY: inside the mapped image (`.data`), checked at install.
    unsafe { ((base + rva) as *const u32).read_unaligned() }
}

static NOT_WIDGET: AtomicU64 = AtomicU64::new(0);
static BAD_BEHAVIOURS: AtomicU64 = AtomicU64::new(0);

/// A title widget (`fwuiWidget` or a subclass), by the title's own class
/// test: `0x5359d40` (what the widget's child walk `0x5359cc0` runs before
/// reading `+0x16c`/`+0x170`) = `vt[3](obj, &type 0x66a3d0)`. It is called
/// only on a heap object (VirtualQuery) with a `.rdata` vtable whose slot 3
/// has the IsA shape; the answer is kept per vtable. Earlier, this only
/// checked that the first word pointed into the image, which any vtable in
/// `.rdata` also does.
fn is_widget(w: u64) -> bool {
    let Some(s) = SECTIONS.get() else {
        return false;
    };
    if !heap_object(s, w, WIDGET_BYTES) {
        return false;
    }
    // SAFETY: a checked read.
    let vtable = unsafe { rd::<u64>(w) };
    if !vtable_isa(s, vtable) {
        NOT_WIDGET.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    if let Some(widget) = class_seen(vtable).and_then(|c| c.widget) {
        return widget;
    }
    let base = BASE.load(Ordering::Relaxed);
    type AsWidgetFn = unsafe extern "C" fn(u64) -> u64;
    // SAFETY: bytes matched at install; a heap object whose slot 3 is an IsA.
    let widget = unsafe { std::mem::transmute::<usize, AsWidgetFn>(base + AS_WIDGET)(w) } == w;
    class_note(vtable, ClassSeen { isa: true, widget: Some(widget) });
    if !widget {
        NOT_WIDGET.fetch_add(1, Ordering::Relaxed);
    }
    widget
}

/// The widget's behaviour list (`[w + 0x78]`, what `0x0c80c30` walks:
/// `{data, u16 count}`, `0x230a660`) read by us: on the heap, at most
/// [`MAX_BEHAVIOURS`] entries, each 0 or a heap object whose vtable's slot 3
/// is an IsA. `None`: not plausible (nothing of the title is called on it).
fn behaviour_list(s: &Sections, w: u64) -> Option<Vec<u64>> {
    // SAFETY: checked reads.
    unsafe {
        let list = rd::<u64>(w + 0x78);
        if list == 0 {
            return Some(Vec::new());
        }
        if !heap_object(s, list, 0x10) {
            return None;
        }
        let data = rd::<u64>(list);
        let count = u64::from(rd::<u16>(list + 8));
        if count == 0 {
            return Some(Vec::new());
        }
        if count > MAX_BEHAVIOURS || !heap_object(s, data, count * 8) {
            return None;
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let b = rd::<u64>(data + i * 8);
            if b == 0 {
                continue;
            }
            if !heap_object(s, b, BEHAVIOUR_BYTES) || !vtable_isa(s, rd::<u64>(b)) {
                return None;
            }
            out.push(b);
        }
        Some(out)
    }
}

/// A widget the title's functions may be handed: a widget by the class test
/// and with a plausible behaviour list (every call of ours that reaches
/// `0x0c80c30` inside the title: focusable tests, focus messages, hover).
fn widget_ok(w: u64) -> bool {
    let Some(s) = SECTIONS.get() else {
        return false;
    };
    if !is_widget(w) {
        return false;
    }
    if behaviour_list(s, w).is_none() {
        BAD_BEHAVIOURS.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// A widget's children as the title's walk reads them (`0x5359cc0`: count
/// `+0x16c`, array `+0x170`, after the class test), at most `max`, the
/// array on the heap; only children that are widgets.
fn child_widgets(w: u64, max: u32) -> Vec<u64> {
    let Some(s) = SECTIONS.get() else {
        return Vec::new();
    };
    if !is_widget(w) {
        return Vec::new();
    }
    // SAFETY: checked reads of a widget.
    unsafe {
        let n = u64::from(rd::<u32>(w + 0x16c).min(max));
        let list = rd::<u64>(w + 0x170);
        if n == 0 || !heap_object(s, list, n * 8) {
            return Vec::new();
        }
        (0..n).map(|i| rd::<u64>(list + i * 8)).filter(|&c| is_widget(c)).collect()
    }
}

/// A live `uiScreenNavigationBehavior` (a heap object of its size whose
/// vtable pointer is the class's).
fn is_nav(base: usize, nav: u64) -> bool {
    let Some(s) = SECTIONS.get() else {
        return false;
    };
    // SAFETY: checked first; a behaviour starts with its vtable.
    heap_object(s, nav, NAV_BYTES) && unsafe { rd::<u64>(nav) } == (base + NAV_VTABLE) as u64
}

/// A behaviour of the class whose vtable is `vtable` (heap object, `bytes` readable).
fn is_behaviour(base: usize, b: u64, vtable: usize, bytes: u64) -> bool {
    let Some(s) = SECTIONS.get() else {
        return false;
    };
    // SAFETY: checked first.
    heap_object(s, b, bytes) && unsafe { rd::<u64>(b) } == (base + vtable) as u64
}

fn nav_widget(nav: u64) -> Option<u64> {
    // SAFETY: a validated nav; its holder keeps the widget at `+0x10`.
    unsafe {
        let holder = rd::<u64>(nav + NAV_HOLDER);
        if !ptr_ok(holder) {
            return None;
        }
        let w = rd::<u64>(holder + 0x10);
        is_widget(w).then_some(w)
    }
}

/// `fwuiWidget` visibility as `crate::mapmouse` reads it.
fn widget_visible(w: u64) -> bool {
    if !is_widget(w) {
        return false;
    }
    // SAFETY: a validated widget.
    unsafe {
        rd::<u32>(w + 0x148) & 0x400 == 0
            && rd::<u8>(w + 0x153) == 1
            && rd::<u8>(w + 0x155) == 1
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct Rect16([f32; 4]);

/// The widget's rect `{x, y, w, h}` (`0x108abf0`).
///
/// # Safety
/// Inside a call of the title on that screen, a live widget, the call's bytes matched at install.
unsafe fn widget_rect(base: usize, w: u64) -> [f32; 4] {
    // Not a widget: an empty rect (`rect_ok` refuses it). `0x108abf0` climbs
    // the parents (`+0x70`), which the class test does not vouch for: those
    // stay the title's own pointers.
    if !is_widget(w) {
        return [f32::NAN; 4];
    }
    let mut r = Rect16::default();
    type RectFn = unsafe extern "C" fn(u64, *mut [f32; 4]);
    // SAFETY: the caller's promise.
    unsafe { std::mem::transmute::<usize, RectFn>(base + WIDGET_RECT)(w, &mut r.0) };
    r.0
}

fn rect_ok(r: &[f32; 4]) -> bool {
    r.iter().all(|v| v.is_finite()) && r[2] > 0.0 && r[3] > 0.0
}

fn contains(r: &[f32; 4], p: [f32; 2]) -> bool {
    rect_ok(r) && p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

fn centre(r: &[f32; 4]) -> [f32; 2] {
    [r[0] + 0.5 * r[2], r[1] + 0.5 * r[3]]
}

/// The functor `0x2a295e0` hands each child to (`{ctx, fn, manager, empty}`;
/// the manager copies 0x28 bytes).
#[repr(C, align(16))]
struct Functor {
    ctx: usize,
    call: usize,
    manager: usize,
    empty: usize,
    rest: [usize; 4],
}

struct Children {
    list: Vec<u64>,
}

unsafe extern "C" fn collect_child(ctx: *mut Children, child: u64) -> u32 {
    // SAFETY: `ctx` is the `Children` of `widget_children`, alive for the call.
    let children = unsafe { &mut *ctx };
    if ptr_ok(child) && children.list.len() < children.list.capacity() {
        children.list.push(child);
    }
    0
}

/// The widget's children as the title walks them (`0x2a295e0`).
///
/// # Safety
/// Inside a call of the title on that screen, a live widget, the calls' bytes matched at install.
unsafe fn widget_children(base: usize, w: u64) -> Vec<u64> {
    if !is_widget(w) {
        return Vec::new();
    }
    let mut children = Children {
        list: Vec::with_capacity(MAX_ITEMS),
    };
    let functor = Functor {
        ctx: &mut children as *mut Children as usize,
        call: collect_child as *const () as usize,
        manager: base + FUNCTOR_MANAGER,
        empty: base + EMPTY_FUNCTION,
        rest: [0; 4],
    };
    type ChildrenFn = unsafe extern "C" fn(u64, *const Functor);
    // SAFETY: the caller's promise; the functor and its context outlive the call.
    unsafe { std::mem::transmute::<usize, ChildrenFn>(base + WIDGET_CHILDREN)(w, &functor) };
    children.list.into_iter().filter(|&c| is_widget(c)).collect()
}

/// # Safety
/// Inside a call of the title on that screen, a live widget, the calls' bytes matched at install.
unsafe fn focusable(base: usize, w: u64, leaf: bool) -> bool {
    // Both tests walk the widget's behaviour list (`0x0c80c30`).
    if !widget_ok(w) {
        return false;
    }
    type TestFn = unsafe extern "C" fn(u64) -> u8;
    let at = if leaf { WIDGET_FOCUSABLE } else { NAV_WIDGET_FOCUSABLE };
    // SAFETY: the caller's promise.
    unsafe { std::mem::transmute::<usize, TestFn>(base + at)(w) & 1 != 0 }
}

/// # Safety
/// Inside a call of the title on that screen, a live nav, the call's bytes matched at install.
unsafe fn focused_widget(base: usize, nav: u64) -> u64 {
    if !is_nav(base, nav) {
        return 0;
    }
    type FocusedFn = unsafe extern "C" fn(u64) -> u64;
    // SAFETY: the caller's promise.
    unsafe { std::mem::transmute::<usize, FocusedFn>(base + FOCUSED_WIDGET)(nav) }
}

/// The title's "focus the item nearest to a point" in a nav (`0x232ed00`).
///
/// # Safety
/// Inside a call of the title on that screen, a live nav, the call's bytes matched at install.
unsafe fn focus_nearest(base: usize, nav: u64, point: [f32; 2]) -> u8 {
    if !is_nav(base, nav) {
        return 0;
    }
    let p = Rect16([point[0], point[1], 0.0, 0.0]);
    type NearestFn = unsafe extern "C" fn(u64, *const [f32; 4]) -> u8;
    // SAFETY: the caller's promise; the point is read as 8 bytes.
    let took = unsafe { std::mem::transmute::<usize, NearestFn>(base + FOCUS_NEAREST)(nav, &p.0) & 1 };
    if took == 1 && FOCUS_SYNC_OK.load(Ordering::Relaxed) {
        // What the D-pad's step does after its move: the nav's focus state
        // (FocusLinearIndex and its bindings) from the item now focused.
        type SyncFn = unsafe extern "C" fn(u64);
        // SAFETY: the caller's promise; a validated nav, the function's bytes matched at install.
        unsafe { std::mem::transmute::<usize, SyncFn>(base + FOCUS_SYNC)(nav) };
        FOCUS_SYNCS.fetch_add(1, Ordering::Relaxed);
    }
    took
}

/// The title's "this branch loses the focus" (`0x232e8a0`): down to its
/// focused leaf, clears the leaf's focus state and its "has focus" byte.
/// The D-pad's move between panels (`0x2330070`) calls it on the child it
/// leaves.
///
/// # Safety
/// Inside a call of the title on that screen, a live nav, the call's bytes matched at install.
unsafe fn drop_branch_focus(base: usize, nav: u64) {
    if !is_nav(base, nav) {
        return;
    }
    type DropFn = unsafe extern "C" fn(u64);
    // SAFETY: the caller's promise.
    unsafe { std::mem::transmute::<usize, DropFn>(base + DROP_BRANCH)(nav) };
}

/// The title's step message (class `0x63179f0`), laid out as the
/// navigation's handler `0x18601e0` builds it on its stack: vtable, a zero
/// dword at `+8`, a zero byte at `+0xc`, `dx`/`dy` bytes at `+0x10`/`+0x11`.
/// The tail is zeroed room (nothing past `+0x11` was seen read).
#[repr(C, align(16))]
#[allow(dead_code)] // the fields are read by the title's code, not ours
struct StepMessage {
    vtable: u64,
    zero: u32,
    flag: u8,
    pad: [u8; 3],
    dx: i8,
    dy: i8,
    tail: [u8; 0x2e],
}

/// The title's D-pad step in `nav` (`0x232fe90`, see [`NAV_STEP`]): 2 when
/// the focus moved (and the list scrolled with it), 0/1 when it did not.
///
/// # Safety
/// The UI's owner thread (the frame look), a live nav, the calls' bytes and
/// the message class matched at install.
unsafe fn nav_step(base: usize, nav: u64, dx: i8, dy: i8) -> u32 {
    if !is_nav(base, nav) {
        return 0;
    }
    let message = StepMessage {
        vtable: (base + STEP_MESSAGE_VTABLE) as u64,
        zero: 0,
        flag: 0,
        pad: [0; 3],
        dx,
        dy,
        tail: [0; 0x2e],
    };
    type StepFn = unsafe extern "C" fn(u64, *const StepMessage) -> u32;
    // SAFETY: the caller's promise; the message lives across the call.
    unsafe { std::mem::transmute::<usize, StepFn>(base + NAV_STEP)(nav, &message) }
}

/// The step a wheel notch takes in a leaf nav: up = back one row, down =
/// one row on (`dy`); a list with only a column index (`+0x19c` set,
/// `+0x1a0` = -1) is horizontal and steps by `dx`. The step's own pairing
/// (`0x232ffc0` -> `0x230b9f0`): `dx` with `+0x19c`, `dy` with `+0x1a0`;
/// the Settings list reads `-1, row` there (`leaf_grid` lines).
fn wheel_direction(column: i32, row: i32, notch_up: bool) -> (i8, i8) {
    let step = if notch_up { -1 } else { 1 };
    if row == -1 && column != -1 { (step, 0) } else { (0, step) }
}

/// `LARP_MENU_WHEEL=content`: the wheel scrolls the content under the mouse
/// instead of stepping the focus (default: the step). Off until the UI trace
/// confirms the title's own path. A panel with the right stick's scroll
/// (below) takes the wheel in every mode but `focus`.
static WHEEL_CONTENT: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_MENU_WHEEL").is_ok_and(|v| v.trim().eq_ignore_ascii_case("content")));
/// The wheel over a panel scrolls it (user's choice A: the wheel moves
/// the focus in the lists and scrolls the content in the panels); off only
/// with `LARP_MENU_WHEEL=focus` (the D-pad step everywhere, as before).
static WHEEL_PANELS: LazyLock<bool> =
    LazyLock::new(|| !std::env::var("LARP_MENU_WHEEL").is_ok_and(|v| v.trim().eq_ignore_ascii_case("focus")));
/// Stick deflection per wheel notch handed to the panel (`LARP_MENU_WHEEL_STICK`,
/// default 8, kept in 0.1..=64): the panel moves by its own speed (`0x232d1c0`:
/// speed `[0x1a326f0(+0xa0)]` times the frame time times the deflection), so
/// one notch = 8 frames' worth of the right stick pushed all the way.
static WHEEL_PANEL_STICK: LazyLock<f32> = LazyLock::new(|| {
    std::env::var("LARP_MENU_WHEEL_STICK")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(8.0, |v| v.clamp(0.1, 64.0))
});
static WHEEL_PANEL_SCROLLS: AtomicU64 = AtomicU64::new(0);

/// `uiScreenSecondaryScrollBehavior` (`SV_Brief` of the Log, the info
/// panels' `SV_Paragraph`/`SV_Text`/`SV_List`: what the right stick
/// scrolls): its vtable, its message handler (slot 21, `0x232d0d0`: the
/// message's `vt[1](msg, &type)` must give `AnalogMoveSecondary`
/// (`0x2a4f500` reads `[0x6969c58]`), then `0x232d1c0(&delta, dx at +0x10,
/// dy at +0x14, speed id [+0xa0])` and `0x232d230(widget, &delta)`).
const SECONDARY_SCROLL_VTABLE: usize = 0x061b_ebd0;
const SECONDARY_SCROLL_HANDLER: usize = 0x0232_d0d0;
const SECONDARY_SCROLL_HANDLER_CODE: [u8; 16] =
    [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8b, 0x02, 0x48, 0x8d, 0x5c, 0x24];
const SECONDARY_SCROLL_SPEED: usize = 0x0232_d1c0;
const SECONDARY_SCROLL_SPEED_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xec, 0x50, 0xc5, 0x78, 0x29, 0x44, 0x24, 0x40, 0xc5, 0xf8, 0x29, 0x7c, 0x24];
const ANALOG_SECONDARY_TYPE_READ: usize = 0x02a4_f500;
const ANALOG_SECONDARY_TYPE_READ_CODE: [u8; 9] = [0x8b, 0x05, 0x52, 0xa7, 0xf1, 0x03, 0x89, 0x01, 0xc3];
const ANALOG_SECONDARY_TYPE_ID: usize = 0x0696_9c58;
const ANALOG_SECONDARY_TYPE_VALUE: u32 = 0xe68e_3e29;
/// The behaviour's bytes the handler reads (up to `+0xa4`).
const SECONDARY_SCROLL_BYTES: u64 = 0xa8;
static SECONDARY_SCROLL_OK: AtomicBool = AtomicBool::new(false);
/// Widgets walked at most when looking for the panel under the mouse.
const PANEL_WALK_MAX: usize = 4096;

/// The `uiScreenSecondaryScrollBehavior` of the smallest visible widget of
/// the screen (`top`'s tree, hidden branches skipped) whose rect holds `p`:
/// (behaviour, widget, rect).
///
/// # Safety
/// The UI's owner thread (the frame look), the calls' bytes matched at install.
unsafe fn secondary_scroll_at(base: usize, top: u64, p: [f32; 2]) -> Option<(u64, u64, [f32; 4])> {
    let s = SECTIONS.get()?;
    let mut best: Option<(u64, u64, [f32; 4])> = None;
    let mut stack = vec![top];
    let mut walked = 0usize;
    while let Some(w) = stack.pop() {
        walked += 1;
        // The UI's root itself is not tested (only what hangs from it).
        if walked > PANEL_WALK_MAX || (w != top && !widget_visible(w)) || !is_widget(w) {
            continue;
        }
        if let Some(list) = behaviour_list(s, w) {
            let panel = list.into_iter().find(|&b| {
                heap_object(s, b, SECONDARY_SCROLL_BYTES)
                    // SAFETY: checked first; a behaviour starts with its vtable.
                    && unsafe { rd::<u64>(b) } == (base + SECONDARY_SCROLL_VTABLE) as u64
            });
            if let Some(b) = panel {
                // SAFETY: the caller's promise; a visible widget.
                let r = unsafe { widget_rect(base, w) };
                let area = |r: &[f32; 4]| r[2] * r[3];
                if contains(&r, p) && best.as_ref().is_none_or(|(_, _, br)| area(&r) < area(br)) {
                    best = Some((b, w, r));
                }
            }
        }
        // SAFETY: the caller's promise; a visible widget.
        stack.extend(unsafe { widget_children(base, w) });
    }
    best
}
/// Offset per notch, in the viewer's units before its scale (`LARP_MENU_WHEEL_PX`,
/// default 136: one Settings row, `rect` h = 136.65 at 3840x2160).
static WHEEL_CONTENT_PX: LazyLock<f32> = LazyLock::new(|| {
    std::env::var("LARP_MENU_WHEEL_PX")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0 && *v < 4096.0)
        .unwrap_or(136.0)
});
static WHEEL_CONTENT_SCROLLS: AtomicU64 = AtomicU64::new(0);

/// The title's "scroll this widget's viewer by an offset" (`0x232d230(widget,
/// &{dx, dy})`): `0x232b3d0` keeps the widget only if it is a
/// `rage__fwuiScrollViewer` (IsA, type `[0x69751d8]`), then `0x2a3ef90(viewer,
/// &delta, 0)` (the offset at `+0x108` moves by delta times the widget scale,
/// `0x2a2a4e0`) and the scroll bar is told (`0x58c8980` -> `vt+0x288`).
/// Returns 0 (not a viewer), 1 (no move: at its end), 2 (scrolled). Callers
/// in the title: `uiScreenSecondaryScrollBehavior`'s handler `0x232d0d0`
/// (direction message `[0x6969c58]` {dx, dy} at `+0x10`/`+0x14`, speed by
/// `0x232d1c0`) and the navigation's step for a leaf without indexed items
/// (`0x232ffc0` -> `0x2330720` -> `0x2330760`): the pad's way of scrolling
/// a text panel. The focus is not touched.
const SCROLL_VIEWER_BY: usize = 0x0232_d230;
const SCROLL_VIEWER_BY_CODE: [u8; 14] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0xd6, 0xe8, 0x92, 0xe1, 0xff, 0xff];
/// `0x232b3d0`: the IsA test `0x232d230` runs first (its `call` above lands here).
const AS_SCROLL_VIEWER: usize = 0x0232_b3d0;
const AS_SCROLL_VIEWER_CODE: [u8; 11] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x85, 0xc9, 0x74, 0x28];

/// The key-mapping row (`keymap_page::row_of`, class and kind checked
/// there with checked reads) behind a list item: the item itself, else a
/// pointer held in its first 0x240 bytes (the row's data; the offset found is
/// logged). (row value, offset; `u64::MAX` = the item itself.)
fn keymap_row_of(widget: u64) -> Option<(u32, u64)> {
    if let Some(row) = keymap_page::row_of(widget as usize) {
        return Some((row, u64::MAX));
    }
    (8..0x240u64).step_by(8).find_map(|off| {
        // SAFETY: a checked read (zero when unreadable).
        let p = unsafe { rd::<u64>(widget + off) };
        (p > 0x1_0000 && p >> 47 == 0 && p % 8 == 0)
            .then(|| keymap_page::row_of(p as usize))
            .flatten()
            .map(|row| (row, off))
    })
}

/// From `start` up its parents (`+0x70`, at most 12): the first widget that
/// is a scroll viewer gets the offset (`0x232d230`). (viewer, result, depth).
///
/// # Safety
/// The UI's owner thread (the frame look), the calls' bytes matched at install.
unsafe fn scroll_content(base: usize, start: u64, dy: f32) -> (u64, u32, u32) {
    let delta = [0.0f32, dy];
    type ByFn = unsafe extern "C" fn(u64, *const [f32; 2]) -> u32;
    let mut at = start;
    for depth in 0..12u32 {
        if at == 0 || !is_widget(at) {
            break;
        }
        // SAFETY: the caller's promise; a widget by the class test (its IsA
        // slot is what `0x232b3d0` calls); the delta is read as 8 bytes.
        let result = unsafe { std::mem::transmute::<usize, ByFn>(base + SCROLL_VIEWER_BY)(at, &delta) } & 0xff;
        if result != 0 {
            return (at, result, depth);
        }
        // SAFETY: a validated widget.
        at = unsafe { rd::<u64>(at + WIDGET_PARENT) };
    }
    (0, 0, 0)
}

/// Puts the title's focus on `target` with the title's functions: when it
/// is in another nav than the focused item, the branch that has the focus
/// under their common parent loses it first (`0x232e8a0`, as the D-pad's
/// move between panels does), then the target's nav focuses it
/// (`0x232ed00`, which also tells the parents, `0x232e720`).
///
/// # Safety
/// Inside a call of the title on that screen, the calls' bytes matched at install.
unsafe fn focus_native(base: usize, st: &mut State, r: &Root, target: &Item, cause: &str) -> bool {
    let from = r.items.iter().find(|i| i.widget == r.focused).copied();
    let mut dropped = 0u64;
    if let Some(from) = from
        && from.leaf != target.leaf
    {
        // The target's ancestors (itself included).
        let mut ancestors = Vec::new();
        let mut at = target.leaf;
        for _ in 0..16 {
            if !is_nav(base, at) {
                break;
            }
            ancestors.push(at);
            // SAFETY: a validated nav.
            at = unsafe { rd::<u64>(at + NAV_PARENT) };
            if at == 0 {
                break;
            }
        }
        // Climb from the old leaf to the child of the common parent.
        let mut child = from.leaf;
        for _ in 0..16 {
            if !is_nav(base, child) {
                break;
            }
            // SAFETY: a validated nav.
            let parent = unsafe { rd::<u64>(child + NAV_PARENT) };
            if parent == 0 || ancestors.contains(&parent) {
                break;
            }
            child = parent;
        }
        if is_nav(base, child) && !ancestors.contains(&child) {
            // SAFETY: the caller's promise; a validated nav of this screen.
            unsafe { drop_branch_focus(base, child) };
            dropped = child;
            BRANCH_DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let point = centre(&target.rect);
    // SAFETY: the caller's promise; `target.leaf` was validated this look.
    let took = unsafe { focus_nearest(base, target.leaf, point) };
    // SAFETY: as above.
    let now_focused = unsafe { focused_widget(base, r.nav) };
    LAST_STEP_US.store(now_us(), Ordering::Relaxed);
    let ok = now_focused == target.widget;
    if ok {
        NATIVE_FOCUS.fetch_add(1, Ordering::Relaxed);
    } else {
        NATIVE_REFUSED.fetch_add(1, Ordering::Relaxed);
    }
    if st.line() {
        // SAFETY: a validated leaf nav.
        let ready = unsafe { rd::<u32>(target.leaf + NAV_READY) };
        tracing::info!(
            cause,
            ok,
            took,
            item = format_args!("{:#x}", target.widget),
            index = target.index,
            leaf = format_args!("{:#x}", target.leaf),
            from_leaf = format_args!("{:#x}", from.map_or(0, |f| f.leaf)),
            branch_dropped = format_args!("{dropped:#x}"),
            leaf_ready = ready,
            focused_now = format_args!("{now_focused:#x}"),
            "menu pointer: focus put on the item natively (0x232e8a0 on the old branch when the panel changes, then 0x232ed00)"
        );
    }
    ok
}

#[derive(Clone, Copy, Debug)]
struct Item {
    leaf: u64,
    widget: u64,
    index: usize,
    rect: [f32; 4],
}

/// The focusable items under `nav`, as `0x232ed00` would see them.
///
/// # Safety
/// Inside a call of the title on that screen, a live nav, the calls' bytes matched at install.
unsafe fn scan(base: usize, nav: u64, depth: usize, out: &mut Vec<Item>) {
    if depth > MAX_DEPTH || out.len() >= MAX_ITEMS || !is_nav(base, nav) {
        return;
    }
    let Some(widget) = nav_widget(nav) else {
        return;
    };
    // SAFETY: a validated nav.
    let (count, flags) = unsafe { (rd::<u16>(nav + NAV_CHILD_COUNT), rd::<u8>(nav + NAV_FLAGS)) };
    if flags & 4 == 0 && count != 0 {
        // SAFETY: the child list holds `count` pointers.
        let list = unsafe { rd::<u64>(nav + NAV_CHILDREN) };
        if !ptr_ok(list) {
            return;
        }
        for i in 0..u64::from(count.min(64)) {
            // SAFETY: inside the list.
            let child = unsafe { rd::<u64>(list + i * 8) };
            if !is_nav(base, child) {
                continue;
            }
            let Some(child_widget) = nav_widget(child) else {
                continue;
            };
            // SAFETY: the caller's promise.
            if unsafe { focusable(base, child_widget, false) } {
                // SAFETY: as above.
                unsafe { scan(base, child, depth + 1, out) };
            }
        }
        return;
    }
    // SAFETY: the caller's promise.
    let children = unsafe { widget_children(base, widget) };
    let mut index = 0;
    for child in children {
        if out.len() >= MAX_ITEMS {
            break;
        }
        // SAFETY: the caller's promise; the title's own test and rect.
        unsafe {
            if !focusable(base, child, count == 0) {
                continue;
            }
            out.push(Item {
                leaf: nav,
                widget: child,
                index,
                rect: widget_rect(base, child),
            });
        }
        index += 1;
    }
}

/// The top widget above `w` (through `+0x70`).
fn top_widget(w: u64) -> u64 {
    let mut top = w;
    for _ in 0..64 {
        // SAFETY: validated before each read.
        let parent = unsafe { rd::<u64>(top + WIDGET_PARENT) };
        if !is_widget(parent) {
            break;
        }
        top = parent;
    }
    top
}

/// A root of the navigation tree on screen now, with its items.
struct Root {
    nav: u64,
    widget: u64,
    canvas: [f32; 4],
    focused: u64,
    items: Vec<Item>,
}

/// The root of the navigation tree `nav` is in (through `+0x70`).
fn root_of(base: usize, nav: u64) -> Option<u64> {
    let mut at = nav;
    for _ in 0..16 {
        if !is_nav(base, at) {
            return None;
        }
        // SAFETY: a validated nav.
        let parent = unsafe { rd::<u64>(at + NAV_PARENT) };
        if parent == 0 {
            return Some(at);
        }
        at = parent;
    }
    None
}

/// The screen of the nav whose call we are in: its root, if that root is
/// on screen (active, widget visible). Only that screen is read or changed
/// from this call: the title runs its UI on several threads (the event
/// handler was seen on many), and a screen's own call is where its state is
/// the caller's.
///
/// # Safety
/// Inside a call of the title on `root`'s tree, the calls' bytes matched at install.
unsafe fn roots(base: usize, root: u64) -> Vec<Root> {
    let mut out = Vec::new();
    if !is_nav(base, root) {
        return out;
    }
    // SAFETY: a validated nav.
    let (active, parent) = unsafe { (rd::<u8>(root + NAV_ACTIVE), rd::<u64>(root + NAV_PARENT)) };
    if active != 1 || parent != 0 {
        return out;
    }
    let Some(widget) = nav_widget(root).filter(|&w| widget_visible(w)) else {
        return out;
    };
    let mut items = Vec::new();
    // SAFETY: the caller's promise.
    unsafe { scan(base, root, 0, &mut items) };
    let top = top_widget(widget);
    out.push(Root {
        nav: root,
        widget,
        // SAFETY: the caller's promise; the top widget was validated.
        canvas: unsafe { widget_rect(base, top) },
        // SAFETY: as above.
        focused: unsafe { focused_widget(base, root) },
        items,
    });
    out
}

/// Per root: the items' signature, since when, and whether the settled
/// dump was written; the last look.
#[derive(Clone, Copy)]
struct RootSeen {
    root: u64,
    signature: u64,
    since_us: u64,
    settled: bool,
    last_tick_us: u64,
    /// The mouse moves this root (without the focus) looked at last.
    moves_seen: u64,
}

// ---------------------------------------------------------------------------
// The look at a screen (from its navigation's own calls).
// ---------------------------------------------------------------------------

struct State {
    seen: Vec<RootSeen>,
    dumps: u32,
    focus_logged: u64,
    action_lines: u32,
    /// The item whose highlight we took off (mouse off every item), if any.
    dimmed: u64,
    /// The item we set hovered (`0x2a2fb80`), if any.
    hovered: u64,
    /// The last non-zero focused item; the moves already looked at; the last cursor line.
    last_focus: u64,
    /// The item the cursor stands for (changes on real moves only).
    pointer: u64,
    /// A bar being dragged: (item, ranged behaviour, bar rect), last position.
    drag: Option<(u64, u64, [f32; 4])>,
    drag_t: f32,
    /// The tab control of the screen and its header widgets in index order.
    tab_control: u64,
    tab_headers: Vec<u64>,
    /// The screen's `rage__fwuiTabHeaderControl` (Settings' tab bar), if any.
    tab_header: u64,
    moves_seen: u64,
    cursor_logged: (u64, u64, u64, u64),
    /// The tabs of the focused screen (scanned every ~0.25 s) and for which root.
    tabs: Vec<(u64, u64)>,
    tabs_root: u64,
    tabs_scan_us: u64,
}

impl State {
    const fn new() -> Self {
        Self {
            seen: Vec::new(),
            dumps: 0,
            focus_logged: 0,
            action_lines: 0,
            dimmed: 0,
            hovered: 0,
            last_focus: 0,
            pointer: 0,
            drag: None,
            drag_t: -1.0,
            tab_control: 0,
            tab_headers: Vec::new(),
            tab_header: 0,
            moves_seen: 0,
            cursor_logged: (0, 0, 0, 0),
            tabs: Vec::new(),
            tabs_root: 0,
            tabs_scan_us: 0,
        }
    }

    fn line(&mut self) -> bool {
        self.action_lines += 1;
        self.action_lines <= ACTION_LINES
    }
}

/// The mouse may act on a menu now: a cursor context on, the mouse let go,
/// no world map, no `F10` menu.
fn menu_on() -> bool {
    BASE.load(Ordering::Relaxed) != 0
        && *MODE == Mode::On
        && context_steady()
        && !crate::modules::gameinput::mouse::mouse_captured()
        && (!crate::mapmouse::is_map_open_now() || map_on())
        && !crate::settings::is_open()
}

/// A cursor context is on, or was less than [`CONTEXT_GRACE_US`] ago:
/// switching tabs or screens drops it for a few frames (a test run), which
/// must not stop the mouse (`crate::menucursor` decides the capture).
fn context_steady() -> bool {
    let now = now_us();
    if crate::contextprobe::cursor_context_active() {
        CONTEXT_LAST_ON_US.store(now.max(1), Ordering::Relaxed);
        return true;
    }
    let last = CONTEXT_LAST_ON_US.load(Ordering::Relaxed);
    last != 0 && now.saturating_sub(last) < CONTEXT_GRACE_US
}

const CONTEXT_GRACE_US: u64 = 300_000;
static CONTEXT_LAST_ON_US: AtomicU64 = AtomicU64::new(0);
/// The hover waits for a real mouse move (after the wheel or keys moved the focus).
static HOVER_SUSPENDED: AtomicBool = AtomicBool::new(false);
static ANCHOR: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_STEP_US: AtomicU64 = AtomicU64::new(0);
/// A move this far (client pixels, either axis) is a real move.
const MOVE_THRESHOLD_PX: i32 = 3;
/// The root the window's thread works against (the latest focused screen).
static CHOSEN_ROOT: AtomicU64 = AtomicU64::new(0);

fn suspend_hover(why: &str) {
    GOAL.store(0, Ordering::Relaxed);
    OFF_ITEMS.store(false, Ordering::Relaxed);
    if !HOVER_SUSPENDED.swap(true, Ordering::Relaxed) {
        static LINES: AtomicU32 = AtomicU32::new(0);
        if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
            tracing::info!(why, "menu pointer: hover suspended by wheel/keys (until the mouse really moves)");
        }
    }
}

/// A menu with the cursor actions is on (the probe's lines), whatever the mouse does.
fn menu_shown() -> bool {
    context_steady()
        && (!crate::mapmouse::is_map_open_now() || map_on())
        && !crate::settings::is_open()
}

// ---------------------------------------------------------------------------
// The world map's side bar and tab bar.
//
// The map screen (`map_scripted/screens/map_scripted_tab_map`, `SCRN_Map`)
// has, besides the map (`UIMapViewNavigable` + `uiMapCursorBehavior`, which
// `crate::mapmouse` drives: cursor, click, drag, wheel):
// - the side bar `VB_LeftSide/PRE_Map_Index`: the legend list `SV_List` and
//   the filter toolbar `SP_Filter_Toolbar`, items with
//   `uiScreenFocusableBehavior` + `uiFocusedScriptEventBehavior`
//   (`IndexListItem` / `FilterToolbarItem` on the channel `MAP_MENU`), under
//   two `uiScreenNavigationBehavior`s (`navigable`, enabled by
//   `UiMapDataProvider._isMapIndexNavigable`). The blade opens
//   (`anim_in` = `map_index_blade_open`, header and filters visible) on
//   `UiMapDataProvider._isMapIndexOpen`, which the map's script sets when the
//   FOCUS goes into that list (the focused item's script event): with the
//   pad, the navigation's move between panels. Here: the item under the mouse
//   gets the focus by the same native calls the menus use (`focus_native`:
//   `0x232e8a0` on the branch that had it, then `0x232ed00`), so the title's
//   own focus event opens the blade. No hover visual in those prefabs other
//   than the focus one (`uiBehaviorStyledState`).
// - the tab bar `map_scripted/controls/header_tab_group`
//   (`rage__fwuiTabHeaderControl` `COR_TabHeaderControl`, four
//   `rage__fwuiTabItemControl` `PRE_Tab_*`, arrows `ICON_Left`/`ICON_right`
//   inside its grid `GRD_TabGroup`): the Settings' class, clicked with
//   `0x2a2eb70` (no hover state in the prefab: click and wheel only).
// The screen's widget tree is reached from the map's cursor behaviour (its
// update noted through vtable slot 7), its navigations by walking that tree.
// Clicks and the wheel on the map itself stay `crate::mapmouse`'s: this part
// acts only inside the rects it publishes ([`map_ui_at`]).
// ---------------------------------------------------------------------------

/// The map's cursor behaviour seen updating (0: none) and when.
static MAP_CURSOR: AtomicU64 = AtomicU64::new(0);
static MAP_CURSOR_SEEN: AtomicU64 = AtomicU64::new(0);
/// The map's cursor behaviour updated this recently: the map screen is up.
const MAP_CURSOR_FRESH_US: u64 = 300_000;
/// An item larger than this share of the canvas is the map itself, not the side bar.
const MAP_ITEM_MAX_SHARE: f32 = 0.25;

/// The noting thunk of the map cursor's slots 0 (destructor) and 7 (update).
unsafe extern "C" fn on_map_cursor(id: u32, this: u64) {
    if id == 0 {
        let _ = MAP_CURSOR.compare_exchange(this, 0, Ordering::AcqRel, Ordering::Relaxed);
        return;
    }
    MAP_CURSOR.store(this, Ordering::Release);
    MAP_CURSOR_SEEN.store(now_us().max(1), Ordering::Release);
}

/// The world map is open, its cursor behaviour updating, and this part is on.
fn map_on() -> bool {
    *MAP_MODE
        && BASE.load(Ordering::Relaxed) != 0
        && crate::mapmouse::is_map_open_now()
        && MAP_CURSOR.load(Ordering::Relaxed) != 0
        && now_us().saturating_sub(MAP_CURSOR_SEEN.load(Ordering::Relaxed)) <= MAP_CURSOR_FRESH_US
}

/// What the map's UI covers, as shares of the client area (the mouse's
/// coordinates): the tab bar (the map's frame) and the side bar's items and
/// lists (per navigation root, from the looks).
struct MapUi {
    header: [f32; 4],
    side: Vec<(u64, [f32; 4], u64)>,
    at_us: u64,
}

static MAP_UI: Mutex<MapUi> = Mutex::new(MapUi {
    header: [f32::NAN; 4],
    side: Vec::new(),
    at_us: 0,
});

/// A rect in UI coordinates as a share of the canvas (the mouse's space).
fn share_of(canvas: &[f32; 4], r: &[f32; 4]) -> [f32; 4] {
    if !rect_ok(canvas) || !rect_ok(r) {
        return [f32::NAN; 4];
    }
    [(r[0] - canvas[0]) / canvas[2], (r[1] - canvas[1]) / canvas[3], r[2] / canvas[2], r[3] / canvas[3]]
}

/// The mouse (share of the client area) is on the map's tab bar or side bar:
/// a click or the wheel there is this module's, not the map's. For
/// `crate::mapmouse` too (its click, drag and wheel would skip these rects).
pub(crate) fn map_ui_at(pos: [f32; 2]) -> bool {
    let ui = lock(&MAP_UI);
    let now = now_us();
    if ui.at_us == 0 || now.saturating_sub(ui.at_us) > 500_000 {
        return false;
    }
    contains(&ui.header, pos) || ui.side.iter().any(|(_, r, at)| now.saturating_sub(*at) <= 300_000 && contains(r, pos))
}

/// A look at a map screen root publishes its side-bar rects (shares).
fn map_publish_side(root: u64, rects: Vec<[f32; 4]>) {
    let now = now_us();
    let mut ui = lock(&MAP_UI);
    ui.side.retain(|(r, _, at)| *r != root && now.saturating_sub(*at) <= 300_000);
    ui.side.extend(rects.into_iter().filter(rect_ok).map(|r| (root, r, now)));
}

/// An item of the map screen that is the map itself (a large rect).
fn map_item_is_map(canvas: &[f32; 4], rect: &[f32; 4]) -> bool {
    rect_ok(canvas) && rect_ok(rect) && rect[2] * rect[3] > MAP_ITEM_MAX_SHARE * canvas[2] * canvas[3]
}

/// The map screen's state between frames.
struct MapScan {
    top: u64,
    header: u64,
    /// The map screen's `drillIn` hotkey (0: not found).
    drill: u64,
    /// The `back` hotkey on the same subscreen as `drillIn` (0: not found).
    back: u64,
    roots: Vec<u64>,
    at_us: u64,
    logged_header: u64,
    logged_roots: usize,
}

static MAP_SCAN: Mutex<MapScan> = Mutex::new(MapScan {
    top: 0,
    header: 0,
    drill: 0,
    back: 0,
    roots: Vec::new(),
    at_us: 0,
    logged_header: u64::MAX,
    logged_roots: usize::MAX,
});
static MAP_TAB_CLICKS: AtomicU64 = AtomicU64::new(0);
static MAP_SIDE_FOCUS: AtomicU64 = AtomicU64::new(0);

/// One walk of the tree under `top` (breadth first, as [`scan_tab_header`]):
/// the first visible tab bar, the roots of the navigations found in the
/// widgets' behaviour lists (read with checks), deduplicated, and the
/// `drillIn` hotkey.
fn map_tree_scan(base: usize, top: u64) -> (u64, Vec<u64>, u64, u64) {
    let Some(s) = SECTIONS.get() else {
        return (0, Vec::new(), 0, 0);
    };
    let mut header = 0;
    let mut drill = 0;
    let mut backs: Vec<u64> = Vec::new();
    let mut roots = Vec::new();
    let mut queue = VecDeque::from([(top, 0usize)]);
    let mut seen = 0usize;
    while let Some((w, depth)) = queue.pop_front() {
        seen += 1;
        if seen > 40_000 {
            break;
        }
        if !is_widget(w) {
            continue;
        }
        if header == 0 && is_tab_header(w) && widget_visible(w) {
            header = w;
        }
        if let Some(list) = behaviour_list(s, w) {
            for b in list {
                if is_nav(base, b)
                    && let Some(root) = root_of(base, b)
                    && !roots.contains(&root)
                {
                    roots.push(root);
                }
                if drill == 0 && is_drill_in(base, b) {
                    drill = b;
                }
                if backs.len() < 8 && is_map_back(base, b) {
                    backs.push(b);
                }
            }
        }
        if depth < 24 {
            queue.extend(child_widgets(w, 512).into_iter().map(|c| (c, depth + 1)));
        }
    }
    // Several subscreens of the map have a `back`; the one wanted is
    // `SUB_Map`'s, the holder `drillIn` sits on (checked reads inside
    // validated hotkeys).
    let back = if drill == 0 {
        0
    } else {
        // SAFETY: `drill` and each candidate were validated (0xa8 bytes readable).
        let holder = unsafe { rd::<u64>(drill + NAV_HOLDER) };
        backs.into_iter().find(|&e| unsafe { rd::<u64>(e + NAV_HOLDER) } == holder).unwrap_or(0)
    };
    (header, roots, drill, back)
}

/// `b` is a live `uiScreenHotkeyBehavior` named `back` that waits for
/// `rage__fwuiInputMessagePreAccept` (class by vtable, 0xa8 bytes readable).
fn is_map_back(base: usize, b: u64) -> bool {
    is_behaviour(base, b, HOTKEY_VTABLE, HOTKEY_BYTES)
        // SAFETY: checked reads inside the hotkey (0xa8 bytes).
        && unsafe { rd::<u32>(b + HOTKEY_NAME) } == BACK_NAME
        && unsafe { rd::<u32>(b + HOTKEY_WANTS) } == PRE_ACCEPT_TYPE_VALUE
}

/// `b` is a live `uiScreenHotkeyBehavior` named `drillIn` that waits for
/// `MenuOption` (class by vtable, 0xa8 bytes readable).
fn is_drill_in(base: usize, b: u64) -> bool {
    is_behaviour(base, b, HOTKEY_VTABLE, HOTKEY_BYTES)
        // SAFETY: checked reads inside the hotkey (0xa8 bytes).
        && unsafe { rd::<u32>(b + HOTKEY_NAME) } == DRILL_IN_NAME
        && unsafe { rd::<u32>(b + HOTKEY_WANTS) } == type_id_at(MENU_OPTION_TYPE_ID)
}

/// A click on a side-bar item asks for the D-pad right's `MenuOption` once
/// the item has the focus: (item, since).
static DRILL_PENDING: Mutex<Option<(u64, u64)>> = Mutex::new(None);
static DRILLS: AtomicU64 = AtomicU64::new(0);
/// How long a click waits for the `drillIn` hotkey to be on (the map's
/// script enables it from the focused item, `_isDrillInItemSelected`).
const DRILL_WAIT_US: u64 = 600_000;

/// The pending side-bar click: the `MenuOption` message to the `drillIn`
/// hotkey's own handler (slot 21, `0x2331730`), as `INPUT_MAP_MENU_RIGHT`
/// gives it, once the hotkey is on.
///
/// # Safety
/// The UI's owner thread, every call's bytes matched at install.
unsafe fn map_drill_in(base: usize, drill: u64) {
    let Some((item, since)) = *lock(&DRILL_PENDING) else {
        return;
    };
    let now = now_us();
    if now.saturating_sub(since) > 2 * DRILL_WAIT_US {
        // An old click (the map closed meanwhile): dropped.
        *lock(&DRILL_PENDING) = None;
        return;
    }
    // The scan's hotkey, else one noted by its event handler.
    let hotkey = if is_drill_in(base, drill) {
        drill
    } else {
        HOT_LIVE.iter().map(|c| c.load(Ordering::Acquire)).find(|&h| h != 0 && is_drill_in(base, h)).unwrap_or(0)
    };
    // SAFETY: a checked read inside a validated hotkey.
    let on = hotkey != 0 && unsafe { rd::<u8>(hotkey + HOTKEY_ON) } == 1;
    if !on {
        if now.saturating_sub(since) > DRILL_WAIT_US {
            *lock(&DRILL_PENDING) = None;
            tracing::info!(
                item = format_args!("{item:#x}"),
                hotkey = format_args!("{hotkey:#x}"),
                "menu pointer: map: side-bar click: the drillIn hotkey stayed off (the item has nothing to open), no MenuOption sent"
            );
        }
        return;
    }
    *lock(&DRILL_PENDING) = None;
    // SAFETY: the owner thread; a validated hotkey whose handler is checked inside.
    let result = unsafe { hand_message(base, hotkey, rd::<u32>(hotkey + HOTKEY_WANTS), 0) };
    DRILLS.fetch_add(1, Ordering::Relaxed);
    static LINES: AtomicU32 = AtomicU32::new(0);
    if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
        tracing::info!(
            item = format_args!("{item:#x}"),
            hotkey = format_args!("{hotkey:#x}"),
            handled = ?result,
            waited_ms = now.saturating_sub(since) / 1000,
            "menu pointer: map: side-bar click: MenuOption handed to the drillIn hotkey's own handler (0x2331730, slot 21), as INPUT_MAP_MENU_RIGHT does"
        );
    }
}

// ---------------------------------------------------------------------------
// The map's side bar while its index is open (a test run, ui-trace
// trecho 2): after a drill-in the side bar's navigation goes `active=0` and
// the opened list's `active=1` (log 07:51:27.47); `roots` then skips the
// side bar, its rects stop being published, `map_ui_at` says no and
// `crate::mapmouse` turned the next six clicks on the icons into waypoints
// (07:51:28.02..30.26); the icon hovered last stayed lit. The title's way
// out is the one recorded with the pad (D-pad left, ui-trace-a recording trecho
// 6, q16373): `Msg.PreAccept` to `SUB_Map`'s `back` hotkey (`MAP_MENU`/
// `BACK`), after which the side bar has the D-pad again.
// ---------------------------------------------------------------------------

/// A map root looked at while it had the focus: its items and their rects
/// (shares of the window), kept so the side bar stays the mouse's while the
/// index has the focus.
struct MapKept {
    root: u64,
    items: Vec<Item>,
    shares: Vec<[f32; 4]>,
    at_us: u64,
}

static MAP_KEPT: Mutex<Vec<MapKept>> = Mutex::new(Vec::new());
/// A click on a side-bar icon while the index was open, after the `PreAccept`:
/// (side root, the icon, since).
static EXIT_PENDING: Mutex<Option<(u64, Item, u64)>> = Mutex::new(None);
/// The index state last logged: (open, side root, list root).
static INDEX_LOGGED: Mutex<(bool, u64, u64)> = Mutex::new((false, 0, 0));
static INDEX_BACKS: AtomicU64 = AtomicU64::new(0);
/// How long a clicked icon waits for the side bar to be active again.
const EXIT_WAIT_US: u64 = 1_500_000;

/// A focused look on the map: its root's items and rects (shares).
fn map_keep_root(root: u64, items: &[Item], shares: Vec<[f32; 4]>) {
    let now = now_us();
    let mut kept = lock(&MAP_KEPT);
    kept.retain(|k| k.root != root);
    if kept.len() >= 8 {
        kept.remove(0);
    }
    kept.push(MapKept {
        root,
        items: items.to_vec(),
        shares,
        at_us: now,
    });
}

/// The map's index is open: no visible tab bar (its `Enabled` is
/// `!UiMapDataProvider._isMapIndexOpen`), a kept side root that is now
/// `active=0`, and another root of the screen `active=1` with the focus and
/// shown (the opened list). (open, side root, list root).
///
/// # Safety
/// The UI's owner thread.
unsafe fn map_index_state(base: usize, header: u64, roots: &[u64]) -> (bool, u64, u64) {
    let header_shown = header != 0 && is_tab_header(header) && widget_visible(header);
    let side = {
        let kept = lock(&MAP_KEPT);
        kept.iter()
            .filter(|k| roots.contains(&k.root) && is_nav(base, k.root))
            // SAFETY: a validated nav.
            .filter(|k| unsafe { rd::<u8>(k.root + NAV_ACTIVE) } == 0)
            .max_by_key(|k| k.at_us)
            .map_or(0, |k| k.root)
    };
    let list = roots
        .iter()
        .copied()
        .filter(|&r| r != side && is_nav(base, r))
        // SAFETY: validated navs.
        .find(|&r| unsafe { rd::<u8>(r + NAV_ACTIVE) == 1 && rd::<u8>(r + NAV_HAS_FOCUS) != 0 } && nav_widget(r).is_some_and(widget_visible))
        .unwrap_or(0);
    (!header_shown && side != 0 && list != 0, side, list)
}

/// The navs' active / focus bytes for the log (validated navs, else 255).
fn nav_bytes(base: usize, nav: u64) -> (u8, u8) {
    if is_nav(base, nav) {
        // SAFETY: a validated nav.
        unsafe { (rd::<u8>(nav + NAV_ACTIVE), rd::<u8>(nav + NAV_HAS_FOCUS)) }
    } else {
        (255, 255)
    }
}

/// Every frame with the map on (after [`map_frame`], before the looks): with
/// the index open, the side bar's rects stay published (for [`map_ui_at`] and
/// `crate::mapmouse`'s gate), its icons' hover is turned off, and a click on
/// an icon hands `PreAccept` to the `back` hotkey (the recorded D-pad left); once the
/// side bar is active again the icon gets the native focus and the
/// `MenuOption` to `drillIn` ([`map_drill_in`]), as a click does there.
///
/// # Safety
/// The UI's owner thread with its store locked, every call's bytes matched at install.
unsafe fn map_index_frame(base: usize, st: &mut State) {
    let (header, roots, back) = {
        let scan = lock(&MAP_SCAN);
        (scan.header, scan.roots.clone(), scan.back)
    };
    // SAFETY: the caller's promise.
    let (open, side, list) = unsafe { map_index_state(base, header, &roots) };
    let now = now_us();
    {
        let mut logged = lock(&INDEX_LOGGED);
        if *logged != (open, side, list) {
            *logged = (open, side, list);
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 60 {
                let (side_active, side_focus) = nav_bytes(base, side);
                let (list_active, list_focus) = nav_bytes(base, list);
                tracing::info!(
                    open,
                    side = format_args!("{side:#x}"),
                    side_active,
                    side_focus,
                    list = format_args!("{list:#x}"),
                    list_active,
                    list_focus,
                    tab_bar_shown = header != 0 && widget_visible(header),
                    back_hotkey = format_args!("{back:#x}"),
                    "menu pointer: map: index state (open = no tab bar, side bar active=0, list active=1 with the focus)"
                );
            }
        }
    }
    if open {
        let (items, shares) = {
            let kept = lock(&MAP_KEPT);
            kept.iter().find(|k| k.root == side).map_or((Vec::new(), Vec::new()), |k| (k.items.clone(), k.shares.clone()))
        };
        // The side bar stays the mouse's (no waypoint on its icons).
        map_publish_side(side, shares.clone());
        // Its icons' hover off (the side bar gets no look while inactive).
        let mut unlit = 0usize;
        for i in &items {
            // SAFETY: the owner thread; widgets of a kept look, class-tested inside.
            if unsafe { hover_byte(base, i.widget) }.is_some_and(|b| b != 0) && unsafe { set_hovered(base, i.widget, false) } {
                unlit += 1;
            }
            if st.hovered == i.widget {
                st.hovered = 0;
            }
            if st.pointer == i.widget {
                st.pointer = 0;
            }
        }
        if unlit != 0 {
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
                tracing::info!(side = format_args!("{side:#x}"), unlit, "menu pointer: map: index open: side-bar hover turned off (0x2a2fb80, false)");
            }
        }
        // A click on an icon: the recorded Esc path, then the drill-in.
        if CLICK_PENDING.load(Ordering::Relaxed) {
            let pos = [f32::from_bits(CLICK_POS_X.load(Ordering::Relaxed)), f32::from_bits(CLICK_POS_Y.load(Ordering::Relaxed))];
            let hit = items.iter().zip(shares.iter()).find(|(_, s)| contains(s, pos)).map(|(i, _)| *i);
            if let Some(item) = hit {
                CLICK_PENDING.store(false, Ordering::Relaxed);
                // Checked again right before: never a PreAccept with the index closed.
                // SAFETY: the owner thread.
                let (still_open, side_now, list_now) = unsafe { map_index_state(base, header, &roots) };
                let back_ok = is_map_back(base, back);
                // SAFETY: a checked read inside a validated hotkey.
                let back_on = back_ok && unsafe { rd::<u8>(back + HOTKEY_ON) } == 1;
                let (side_active, side_focus) = nav_bytes(base, side_now);
                let (list_active, list_focus) = nav_bytes(base, list_now);
                let result = if still_open && side_now == side && back_on {
                    // SAFETY: the owner thread; a validated hotkey whose handler is checked inside.
                    unsafe { hand_message(base, back, PRE_ACCEPT_TYPE_VALUE, 0) }
                } else {
                    None
                };
                if result == Some(2) {
                    INDEX_BACKS.fetch_add(1, Ordering::Relaxed);
                    *lock(&EXIT_PENDING) = Some((side, item, now));
                }
                let why = if !still_open || side_now != side {
                    "nothing done: the index is not open any more"
                } else if !back_ok {
                    "nothing done: no back hotkey on the drillIn subscreen"
                } else if !back_on {
                    "nothing done: the back hotkey is off"
                } else if result == Some(2) {
                    "PreAccept taken: waiting for the side bar to be active again"
                } else {
                    "PreAccept not taken by the back hotkey"
                };
                static LINES: AtomicU32 = AtomicU32::new(0);
                if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                    tracing::info!(
                        item = format_args!("{:#x}", item.widget),
                        index = item.index,
                        side = format_args!("{side:#x}"),
                        side_active,
                        side_focus,
                        list = format_args!("{list_now:#x}"),
                        list_active,
                        list_focus,
                        back_hotkey = format_args!("{back:#x}"),
                        back_on,
                        handled = ?result,
                        why,
                        "menu pointer: map: click on a side-bar icon with the index open: Msg.PreAccept to the back hotkey's own handler (slot 21, as the D-pad left: MAP_MENU BACK)"
                    );
                }
            }
        }
    }
    // After the PreAccept: the side bar active again, then focus + drill-in.
    let pending = *lock(&EXIT_PENDING);
    if let Some((side_root, item, since)) = pending {
        let (side_active, side_focus) = nav_bytes(base, side_root);
        if side_active == 1 {
            *lock(&EXIT_PENDING) = None;
            let chosen = CHOSEN_ROOT.load(Ordering::Relaxed);
            let from = if chosen != side_root && nav_bytes(base, chosen).1 != 0 && nav_bytes(base, chosen).1 != 255 {
                chosen
            } else {
                0
            };
            // SAFETY: the owner thread; a live nav and an item of its last look.
            let ok = is_nav(base, item.leaf) && unsafe { focus_across(base, from, side_root, &item) };
            if ok {
                MAP_SIDE_FOCUS.fetch_add(1, Ordering::Relaxed);
                *lock(&DRILL_PENDING) = Some((item.widget, now_us()));
            }
            let (open_now, _, list_now) = unsafe { map_index_state(base, header, &roots) };
            let (list_active, list_focus) = nav_bytes(base, list_now);
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                tracing::info!(
                    item = format_args!("{:#x}", item.widget),
                    index = item.index,
                    side = format_args!("{side_root:#x}"),
                    side_active,
                    side_focus,
                    index_open = open_now,
                    list = format_args!("{list_now:#x}"),
                    list_active,
                    list_focus,
                    focused = ok,
                    waited_ms = now.saturating_sub(since) / 1000,
                    "menu pointer: map: after the PreAccept the side bar is active again: focus put on the icon natively (0x232e8a0/0x232ed00), MenuOption to drillIn next"
                );
            }
        } else if now.saturating_sub(since) > EXIT_WAIT_US {
            *lock(&EXIT_PENDING) = None;
            tracing::info!(
                item = format_args!("{:#x}", item.widget),
                side = format_args!("{side_root:#x}"),
                side_active,
                side_focus,
                "menu pointer: map: after the PreAccept the side bar stayed inactive (1.5 s): no focus, no drill-in"
            );
        }
    }
}

/// The map closed: nothing kept from it.
fn map_index_forget() {
    lock(&MAP_KEPT).clear();
    *lock(&EXIT_PENDING) = None;
    *lock(&INDEX_LOGGED) = (false, 0, 0);
}

// ---------------------------------------------------------------------------
// The pause menu's tab bar on every page (a test run: the bar was only
// handled from a screen whose navigation had the focus; the REGISTRO page's
// list never has it, so its clicks were never looked at).
// ---------------------------------------------------------------------------

/// The tab bar known now (a `rage__fwuiTabHeaderControl` seen visible) and
/// when it was last searched for.
static TAB_BAR: Mutex<(u64, u64)> = Mutex::new((0, 0));

/// A tab bar seen visible by a look or by the map's frame.
fn note_tab_bar(header: u64) {
    let mut bar = lock(&TAB_BAR);
    if bar.0 != header {
        bar.0 = header;
        static LINES: AtomicU32 = AtomicU32::new(0);
        if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
            tracing::info!(header = format_args!("{header:#x}"), "menu pointer: tab bar known (clicks and wheel on it on every page)");
        }
    }
}

/// Every frame with a menu on: the tab bar's clicks and wheel, whatever page
/// is shown and whether its list has the focus. The bar is the one known
/// (still a visible tab bar), else searched for (every ~0.25 s) under the
/// top widgets of the screens' navigations and of the visible hotkeys.
///
/// # Safety
/// The UI's per-frame update only, every call's bytes matched at install.
unsafe fn tab_bar_frame(base: usize, roots: &[u64]) {
    let now = now_us();
    let mut header = lock(&TAB_BAR).0;
    if !(is_tab_header(header) && widget_visible(header)) {
        header = 0;
        let searched = lock(&TAB_BAR).1;
        // Not found lately: searched again at most every second (a page
        // without a bar must not walk the whole tree each 0.25 s).
        if now.saturating_sub(searched) < 1_000_000 {
            return;
        }
        lock(&TAB_BAR).1 = now;
        let mut tops: Vec<u64> = Vec::new();
        let navs = roots.iter().copied().filter_map(nav_widget);
        let hotkeys = HOT_LIVE
            .iter()
            .map(|c| c.load(Ordering::Acquire))
            .filter(|&h| h != 0 && is_behaviour(base, h, HOTKEY_VTABLE, HOTKEY_BYTES))
            .filter_map(nav_widget)
            .filter(|&w| widget_visible(w));
        for w in navs.chain(hotkeys) {
            let t = top_widget(w);
            if !tops.contains(&t) {
                tops.push(t);
            }
        }
        if let Some(h) = tops.iter().find_map(|&t| scan_tab_header(t)) {
            note_tab_bar(h);
            header = h;
        }
        if header == 0 {
            return;
        }
    }
    // SAFETY: the owner thread; a header by its class.
    let (canvas, bar) = unsafe { (widget_rect(base, top_widget(header)), widget_rect(base, header)) };
    if !rect_ok(&bar) {
        return;
    }
    // A click on the bar (a tab or its arrows), the title's way.
    if CLICK_PENDING.load(Ordering::Relaxed) {
        let pos = [f32::from_bits(CLICK_POS_X.load(Ordering::Relaxed)), f32::from_bits(CLICK_POS_Y.load(Ordering::Relaxed))];
        if let Some(p) = ui_point(&canvas, pos).filter(|p| contains(&tab_band(&bar), *p)) {
            CLICK_PENDING.store(false, Ordering::Relaxed);
            // A click in the band's margin hits the tab above or below it.
            let in_rect = contains(&bar, p);
            let p = into_bar(&bar, p);
            // SAFETY: the owner thread; the header checked by class inside.
            let hit = unsafe { tab_header_hit(base, header, p) };
            let (from, to, done) = match &hit {
                // SAFETY: as above.
                Some(h) => unsafe { tab_header_select(base, header, h) },
                None => (-1, -1, false),
            };
            if done {
                MAP_TAB_CLICKS.fetch_add(1, Ordering::Relaxed);
                ACCEPTED.fetch_add(1, Ordering::Relaxed);
            }
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 60 {
                let what = match hit {
                    Some(TabHit::Tab(_)) => "tab",
                    Some(TabHit::Prev) => "previous arrow",
                    Some(TabHit::Next) => "next arrow",
                    None => "the bar, no tab nor arrow",
                };
                tracing::info!(
                    header = format_args!("{header:#x}"),
                    what,
                    from,
                    to,
                    done,
                    on_map = map_on(),
                    in_bar_rect = in_rect,
                    bar = ?bar,
                    "menu pointer: click on the tab bar (any page): 0x2a2eb70(header, index) (not done: same tab or a change running)"
                );
            }
        }
    }
    // The wheel over the bar: previous / next tab.
    if WHEEL_STEPS.load(Ordering::Relaxed) != 0 {
        let pos = [f32::from_bits(POS_X.load(Ordering::Relaxed)), f32::from_bits(POS_Y.load(Ordering::Relaxed))];
        if ui_point(&canvas, pos).is_some_and(|p| contains(&tab_band(&bar), p)) {
            let wheel = WHEEL_STEPS.swap(0, Ordering::Relaxed);
            let hit = if wheel > 0 { TabHit::Prev } else { TabHit::Next };
            // SAFETY: the owner thread.
            let (from, to, done) = unsafe { tab_header_select(base, header, &hit) };
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
                tracing::info!(wheel, from, to, done, "menu pointer: wheel over the tab bar (any page): 0x2a2ead0/0x2a2ea40 then 0x2a2eb70");
            }
        }
    }
}

/// The live hotkey, on, waiting for Accept, whose widget is the nearest
/// ancestor of `item` (itself included): what the dispatcher reaches with the
/// pad's A when the focused item has no selectable of its own.
///
/// # Safety
/// The UI's owner thread; checked reads.
unsafe fn screen_accept_hotkey(base: usize, item: u64) -> Option<u64> {
    let accept = type_id_at(ACCEPT_TYPE_ID);
    let mut ancestors = Vec::new();
    let mut at = item;
    for _ in 0..48 {
        if !is_widget(at) {
            break;
        }
        ancestors.push(at);
        // SAFETY: a checked read of a widget.
        at = unsafe { rd::<u64>(at + WIDGET_PARENT) };
    }
    HOT_LIVE
        .iter()
        .map(|c| c.load(Ordering::Acquire))
        .filter(|&h| h != 0 && is_behaviour(base, h, HOTKEY_VTABLE, HOTKEY_BYTES))
        // SAFETY: checked reads inside validated hotkeys (0xa8 bytes).
        .filter(|&h| unsafe { rd::<u8>(h + HOTKEY_ON) == 1 && rd::<u32>(h + HOTKEY_WANTS) == accept })
        .filter_map(|h| nav_widget(h).and_then(|w| ancestors.iter().position(|&a| a == w)).map(|d| (d, h)))
        .min_by_key(|&(d, _)| d)
        .map(|(_, h)| h)
}

/// The tab bar's click band: its layout rect and half its height above and
/// below., Settings: the click on "CONTROL SCHEME"
/// came at UI (682.7, 229.9), inside that tab's x (408..899) but 5.9 below the
/// bar's layout rect [160, 152, 1816, 72] (bottom 224), on what the player
/// sees as the tab; nothing of the pages sits that close (the Settings list
/// starts at 348, the map's side bar well below its bar at 56..144.5).
fn tab_band(bar: &[f32; 4]) -> [f32; 4] {
    let m = 0.5 * bar[3];
    [bar[0], bar[1] - m, bar[2], bar[3] + 2.0 * m]
}

/// A point of the band moved into the bar's rect (same x).
fn into_bar(bar: &[f32; 4], p: [f32; 2]) -> [f32; 2] {
    [p[0], p[1].clamp(bar[1] + 1.0, bar[1] + bar[3] - 1.0)]
}

/// The map's frame (the UI's owner thread, after its queue drain): finds the
/// screen's tree from the map's cursor behaviour, its tab bar and its
/// navigations (every ~0.25 s), takes a click or the wheel that lands on the
/// tab bar (`0x2a2eb70`, as LB/RB), and returns the navigation roots for the
/// looks (the side bar's hover and clicks, [`tick`]).
///
/// # Safety
/// From the UI's per-frame update only, every call's bytes matched at install.
unsafe fn map_frame(base: usize) -> Vec<u64> {
    let cursor = MAP_CURSOR.load(Ordering::Acquire);
    if !is_behaviour(base, cursor, MAP_CURSOR_VTABLE, MAP_CURSOR_BYTES) {
        return Vec::new();
    }
    let now = now_us();
    let mut scan = lock(&MAP_SCAN);
    if now.saturating_sub(scan.at_us) > 500_000 || !is_widget(scan.top) {
        // SAFETY: checked reads: the behaviour's holder and its widget.
        let widget = unsafe {
            let holder = rd::<u64>(cursor + NAV_HOLDER);
            if ptr_ok(holder) { rd::<u64>(holder + 0x10) } else { 0 }
        };
        if !is_widget(widget) {
            return Vec::new();
        }
        scan.top = top_widget(widget);
        (scan.header, scan.roots, scan.drill, scan.back) = map_tree_scan(base, scan.top);
        scan.at_us = now;
        if scan.header != scan.logged_header || scan.roots.len() != scan.logged_roots {
            scan.logged_header = scan.header;
            scan.logged_roots = scan.roots.len();
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                // SAFETY: the owner thread; a header by its class (or 0: nothing read).
                let tabs = unsafe { tab_header_items(base, scan.header) };
                let list: Vec<String> = tabs.iter().map(|(i, w, r)| format!("{i}:{w:#x}@{r:?}")).collect();
                let roots: Vec<String> = scan
                    .roots
                    .iter()
                    .map(|&r| {
                        // SAFETY: validated navs (active byte, child count).
                        let (active, kids) = unsafe { (rd::<u8>(r + NAV_ACTIVE), rd::<u16>(r + NAV_CHILD_COUNT)) };
                        let shown = nav_widget(r).is_some_and(widget_visible);
                        format!("{r:#x}(active={active},children={kids},shown={shown})")
                    })
                    .collect();
                tracing::info!(
                    cursor = format_args!("{cursor:#x}"),
                    top = format_args!("{:#x}", scan.top),
                    header = format_args!("{:#x}", scan.header),
                    drill_in_hotkey = format_args!("{:#x}", scan.drill),
                    back_hotkey = format_args!("{:#x}", scan.back),
                    tabs = tabs.len(),
                    tab_list = %list.join(" "),
                    nav_roots = %roots.join(" "),
                    "menu pointer: map screen (tree from uiMapCursorBehavior): tab bar = rage__fwuiTabHeaderControl (click/wheel: 0x2a2eb70), side bar = the navigations' items (hover/click: native focus)"
                );
            }
        }
    }
    let top = scan.top;
    let header = scan.header;
    let drill = scan.drill;
    let roots = scan.roots.clone();
    drop(scan);
    // SAFETY: the owner thread; validated widgets.
    let canvas = unsafe { widget_rect(base, top) };
    let bar = if header != 0 && is_tab_header(header) && widget_visible(header) {
        note_tab_bar(header);
        // SAFETY: as above.
        unsafe { widget_rect(base, header) }
    } else {
        [f32::NAN; 4]
    };
    {
        let mut ui = lock(&MAP_UI);
        ui.header = share_of(&canvas, &tab_band(&bar));
        ui.at_us = now;
    }
    // A side-bar click waiting for its `MenuOption`.
    // SAFETY: the caller's promise.
    unsafe { map_drill_in(base, drill) };
    roots
}

fn signature(roots: &[Root]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x100_0000_01b3);
    };
    for r in roots {
        mix(r.nav);
        for i in &r.items {
            mix(i.widget);
        }
    }
    h
}

/// The navigation tree under `nav`, one line per nav (parent, children,
/// "has focus", focused item, widget rect).
///
/// # Safety
/// Inside a call of the title on that screen, the calls' bytes matched at install.
unsafe fn log_tree(base: usize, nav: u64, depth: usize, root: u64) {
    if depth > MAX_DEPTH || !is_nav(base, nav) {
        return;
    }
    // SAFETY: a validated nav.
    let (parent, count, has_focus, active, flags, ready) = unsafe {
        (
            rd::<u64>(nav + NAV_PARENT),
            rd::<u16>(nav + NAV_CHILD_COUNT),
            rd::<u8>(nav + NAV_HAS_FOCUS),
            rd::<u8>(nav + NAV_ACTIVE),
            rd::<u8>(nav + NAV_FLAGS),
            rd::<u32>(nav + NAV_READY),
        )
    };
    let widget = nav_widget(nav).unwrap_or(0);
    // SAFETY: the caller's promise.
    let (focused, rect) = unsafe {
        (
            focused_widget(base, nav),
            if widget != 0 { widget_rect(base, widget) } else { [0.0; 4] },
        )
    };
    tracing::info!(
        root = format_args!("{root:#x}"),
        depth,
        nav = format_args!("{nav:#x}"),
        parent = format_args!("{parent:#x}"),
        child_navs = count,
        has_focus,
        active,
        flags = format_args!("{flags:#x}"),
        ready,
        focused = format_args!("{focused:#x}"),
        widget = format_args!("{widget:#x}"),
        rect = ?rect,
        "menu pointer: navigation tree"
    );
    if flags & 4 == 0 && count != 0 {
        // SAFETY: the child list holds `count` pointers.
        let list = unsafe { rd::<u64>(nav + NAV_CHILDREN) };
        if ptr_ok(list) {
            for i in 0..u64::from(count.min(64)) {
                // SAFETY: inside the list; the caller's promise.
                unsafe { log_tree(base, rd::<u64>(list + i * 8), depth + 1, root) };
            }
        }
    }
}

/// # Safety
/// Inside a call of the title on that screen, the calls' bytes matched at install.
unsafe fn dump(base: usize, roots: &[Root], why: &str, thread: u32, mouse: [f32; 2]) {
    for r in roots {
        // SAFETY: validated navs (this look).
        let (has_focus, children) = unsafe { (rd::<u8>(r.nav + NAV_HAS_FOCUS), rd::<u16>(r.nav + NAV_CHILD_COUNT)) };
        tracing::info!(
            why,
            frame = larp_gpu::frame::current(),
            nav = format_args!("{:#x}", r.nav),
            widget = format_args!("{:#x}", r.widget),
            has_focus,
            child_navs = children,
            items = r.items.len(),
            focused = format_args!("{:#x}", r.focused),
            canvas = ?r.canvas,
            thread,
            mouse = ?mouse,
            ui_point = ?ui_point(&r.canvas, mouse),
            "menu pointer: navigation root on screen (canvas = the top widget's rect {{x, y, w, h}}; the mouse goes in as a share of it [I])"
        );
        // SAFETY: the caller's promise.
        unsafe { log_tree(base, r.nav, 0, r.nav) };
        // SAFETY: the caller's promise.
        unsafe { log_hotkeys(base, &r.canvas) };
        for cell in &TAB_LIVE {
            let t = cell.load(Ordering::Acquire);
            if t == 0 || !is_behaviour(base, t, TAB_VTABLE, BEHAVIOUR_BYTES) {
                continue;
            }
            let Some(w) = nav_widget(t) else {
                continue;
            };
            // SAFETY: the caller's promise; a validated widget and tab.
            let (rect, focused) = unsafe { (widget_rect(base, w), rd::<u8>(t + 0xa1)) };
            tracing::info!(
                tab = format_args!("{t:#x}"),
                widget = format_args!("{w:#x}"),
                visible = widget_visible(w),
                tab_focused_a1 = focused,
                rect = ?rect,
                "menu pointer: tab on screen (click = its selectable's activation)"
            );
        }
        for i in r.items.iter().take(64) {
            // SAFETY: validated leaf navs (this look).
            let (ready, grid_a, grid_b, idx_a, idx_b, flags) = unsafe {
                (
                    rd::<u32>(i.leaf + NAV_READY),
                    rd::<i32>(i.leaf + NAV_GRID),
                    rd::<i32>(i.leaf + NAV_GRID + 4),
                    rd::<i32>(i.leaf + NAV_FOCUS_INDEX),
                    rd::<i32>(i.leaf + NAV_FOCUS_INDEX + 4),
                    rd::<u8>(i.leaf + NAV_FLAGS),
                )
            };
            // SAFETY: the caller's promise; a live item of this look.
            let (keeps, state, behaviour) = unsafe { focus_state(base, i.widget) };
            // SAFETY: as above.
            let ranged = unsafe { behaviour_of(base, i.widget, RANGED_TYPE_ID) };
            if ranged != 0 {
                // The row's children (bar, arrows) with their rects, to replace the zones.
                // SAFETY: as above.
                let children = unsafe { widget_children(base, i.widget) };
                let list: Vec<String> = children
                    .iter()
                    .take(16)
                    // SAFETY: as above; children of a live item.
                    .map(|&c| format!("{c:#x}={:?}", unsafe { widget_rect(base, c) }))
                    .collect();
                // SAFETY: the ranged behaviour (0xd0 bytes).
                let (value, step, min, max) = unsafe {
                    (rd::<f64>(ranged + 0xa0), rd::<f64>(ranged + 0xa8), rd::<f64>(ranged + 0xb8), rd::<f64>(ranged + 0xc0))
                };
                tracing::info!(
                    item = format_args!("{:#x}", i.widget),
                    behaviour = format_args!("{ranged:#x}"),
                    value,
                    step,
                    min,
                    max,
                    rect = ?i.rect,
                    children = %list.join(" "),
                    "menu pointer: value item (ranged behaviour) and its children"
                );
            }
            let beh_bytes: String = if ptr_ok(behaviour) {
                // SAFETY: the focus behaviour (0x48 bytes at least).
                (0..0x50).step_by(4).map(|o| format!("{:08x}", unsafe { rd::<u32>(behaviour + o) })).collect::<Vec<_>>().join(" ")
            } else {
                String::new()
            };
            tracing::info!(
                root = format_args!("{:#x}", r.nav),
                leaf = format_args!("{:#x}", i.leaf),
                item = format_args!("{:#x}", i.widget),
                index = i.index,
                focused = i.widget == r.focused,
                focus_kept_by_widget = keeps,
                focus_state = state,
                focus_behaviour = format_args!("{behaviour:#x}"),
                focus_behaviour_00_50 = %beh_bytes,
                rect = ?i.rect,
                rect_ok = rect_ok(&i.rect),
                visible = widget_visible(i.widget),
                leaf_ready = ready,
                leaf_grid = format_args!("{grid_a},{grid_b}"),
                leaf_focus_index = format_args!("{idx_a},{idx_b}"),
                leaf_flags = format_args!("{flags:#x}"),
                "menu pointer: focusable item"
            );
        }
    }
}

/// The mouse in the UI's coordinates (a share of the root's canvas).
fn ui_point(canvas: &[f32; 4], pos: [f32; 2]) -> Option<[f32; 2]> {
    rect_ok(canvas).then(|| [canvas[0] + pos[0] * canvas[2], canvas[1] + pos[1] * canvas[3]])
}

/// # Safety
/// Inside a call of the title on that screen, a live widget, the call's bytes matched at install.
unsafe fn highlight(base: usize, item: u64, on: bool) {
    type OffFn = unsafe extern "C" fn(u64, u32);
    type OnFn = unsafe extern "C" fn(u64);
    // Only on a widget that keeps the focus byte or has a focus behaviour
    // (the class test `has_hover_bytes` uses, or `0x0c80c30` by type).
    // `0x230b540`/`0x230b790` walk the widget's behaviour list themselves.
    if !widget_ok(item) {
        CLASS_SKIPS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: the caller's promise.
    let (keeps, _, behaviour) = unsafe { focus_state(base, item) };
    if !keeps && behaviour == 0 {
        CLASS_SKIPS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: the caller's promise; the class test passed.
    unsafe {
        if on {
            std::mem::transmute::<usize, OnFn>(base + ITEM_FOCUSED)(item);
        } else {
            std::mem::transmute::<usize, OffFn>(base + ITEM_UNFOCUSED)(item, 0);
        }
    }
}

/// The item's focus state as the title keeps it: (kept by the widget
/// itself, the state byte or -1, the focus behaviour).
///
/// # Safety
/// Inside a call of the title on that screen, a live item, the calls' bytes matched at install.
unsafe fn focus_state(base: usize, item: u64) -> (bool, i32, u64) {
    if !is_widget(item) {
        return (false, -1, 0);
    }
    // SAFETY: the caller's promise; a widget (class test).
    unsafe {
        let behaviour = behaviour_of(base, item, FOCUS_TYPE_ID);
        let keeps = has_hover_bytes(base, item);
        let state = if keeps {
            i32::from(rd::<u8>(item + 0x1c1))
        } else if ptr_ok(behaviour) {
            i32::from(rd::<u8>(behaviour + 0x40))
        } else {
            -1
        };
        (keeps, state, behaviour)
    }
}

/// The screens worked against: `root` with (usable) or without the focus.
fn note_root(root: u64, usable: bool, has_focus: bool, focused: u64, items: usize, now: u64) {
    let mut cache = lock(&CACHE);
    let before = CHOSEN_ROOT.load(Ordering::Relaxed);
    if usable {
        let entry = CacheRoot {
            root,
            focused,
            at_us: now,
            // A focus the layer itself gave (`focus_across`) is not "the
            // screen took the focus last" in the tie below.
            since_us: if focus_by_us(root, now) { 0 } else { now },
        };
        match cache.iter_mut().find(|c| c.root == root) {
            Some(c) => {
                if c.focused != entry.focused {
                    CACHE_GEN.fetch_add(1, Ordering::Relaxed);
                }
                c.focused = entry.focused;
                c.at_us = entry.at_us;
            }
            None => {
                CACHE_GEN.fetch_add(1, Ordering::Relaxed);
                if cache.len() >= 8 {
                    cache.remove(0);
                }
                cache.push(entry);
            }
        }
    } else {
        cache.retain(|c| c.root != root);
    }
    cache.retain(|c| now.saturating_sub(c.at_us) < CACHE_FRESH_US);
    // A cached screen whose widget is hidden now (a subscreen of another
    // tab, still in the cache) is not chosen (Progress: one frame on
    // the hidden Log's root).
    let base = BASE.load(Ordering::Relaxed);
    let hidden = |r: u64| is_nav(base, r) && nav_widget(r).is_some_and(|w| !widget_visible(w));
    let mut chosen = cache.iter().filter(|c| c.root == root || !hidden(c.root)).max_by_key(|c| c.at_us).map_or(0, |c| c.root);
    // Two screens with the focus at once in different input contexts (
    //, PROGRESS: the tiles of the map's page and the Stats
    // list it opened swapped 502 times in 6 s, the clicks went to the tile
    // under the list): the input goes to one only. The one whose input
    // context's top layer holds it wins; else the one that took the focus
    // last (the screen opened on top); in doubt the current one stays.
    if usable && before != 0 && chosen == root && root != before && cache.iter().any(|c| c.root == before) {
        // SAFETY: checked reads only (`rd` through `crate::memcheck`).
        let (a, b) = unsafe { (input_layer_of(before), input_layer_of(root)) };
        if let (Some(old), Some(new)) = (a, b)
            && old.0 != new.0
        {
            let since = |r: u64| cache.iter().find(|c| c.root == r).map_or(0, |c| c.since_us);
            let take_new = if old.2 != new.2 { new.2 } else { since(root) > since(before) };
            let (kept, aside) = if take_new { (root, before) } else { (before, root) };
            chosen = kept;
            *lock(&SET_ASIDE) = (aside, now);
            let mut last = lock(&SET_ASIDE_LOGGED);
            if *last != (kept, aside) {
                *last = (kept, aside);
                static LINES: AtomicU32 = AtomicU32::new(0);
                if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                    let (ka, kb) = if take_new { (new, old) } else { (old, new) };
                    tracing::info!(
                        kept = format_args!("{kept:#x}"),
                        kept_context = format_args!("{:#x}", ka.0),
                        kept_top_layer = format_args!("{:08x}", ka.1),
                        kept_in_top_layer = ka.2,
                        set_aside = format_args!("{aside:#x}"),
                        aside_context = format_args!("{:#x}", kb.0),
                        aside_top_layer = format_args!("{:08x}", kb.1),
                        aside_in_top_layer = kb.2,
                        why = if ka.2 != kb.2 { "the kept screen is in its context's top layer, the other not" } else if take_new { "both in their top layers: the one that took the focus last" } else { "both in their top layers: the current one took the focus last or at once" },
                        "menu pointer: two screens with the focus in different input contexts: the input goes to one (layer stack: screen + 0x1f8, +0x5c depth, +0x60 entries)"
                    );
                }
            }
        }
    }
    if chosen != before {
        CHOSEN_ROOT.store(chosen, Ordering::Relaxed);
        CACHE_GEN.fetch_add(1, Ordering::Relaxed);
        let why = if usable {
            "this screen has the focus"
        } else if !has_focus {
            "the old screen lost the focus"
        } else {
            "the old screen has no focused item"
        };
        tracing::info!(
            from = format_args!("{before:#x}"),
            to = format_args!("{chosen:#x}"),
            why,
            looked_at = format_args!("{root:#x}"),
            items,
            "menu pointer: root switched"
        );
    }
}

/// The screen's input context: inside the screen's widget (`UIScreen`,
/// `uiSubscreenSwitcher`) at `+0x1f8` (measured: 401 dispatches of ui-trace
/// and a recording, `ctx - root` = 0x1f8 every time), vtable
/// `0x619e180` (built by `0x58696b0`; slot 4 its event handler `0x583f9b0`,
/// checked at install). Its layer stack, as the dispatcher `0x22beda0` walks
/// it (top first): `+0x5c` depth, `+0x60` entries, an entry's `-8` the
/// layer widget's name hash. Widgets: `+0x134` name hash.
const CTX_IN_SCREEN: u64 = 0x1f8;
const CTX_VTABLE: usize = 0x0619_e180;
const CTX_HANDLER_SLOT: usize = 4;
const CTX_HANDLER: usize = 0x0583_f9b0;
const CTX_DEPTH: u64 = 0x5c;
const CTX_STACK: u64 = 0x60;
const WIDGET_NAME: u64 = 0x134;
static CTX_OK: AtomicBool = AtomicBool::new(false);
/// A screen with the focus that lost the input to another: (root, when).
static SET_ASIDE: Mutex<(u64, u64)> = Mutex::new((0, 0));
static SET_ASIDE_LOGGED: Mutex<(u64, u64)> = Mutex::new((0, 0));

/// The input context of the screen that holds `root`'s widget, its top
/// layer's name hash, and whether that layer holds the root: (context, top
/// layer, in it). `None`: no context found or its stack unreadable.
///
/// # Safety
/// Checked reads only.
unsafe fn input_layer_of(root: u64) -> Option<(u64, u32, bool)> {
    let base = BASE.load(Ordering::Relaxed) as u64;
    if base == 0 || !CTX_OK.load(Ordering::Relaxed) {
        return None;
    }
    let mut at = nav_widget(root)?;
    let mut names = Vec::new();
    let mut ctx = 0;
    for _ in 0..48 {
        if !is_widget(at) {
            break;
        }
        // SAFETY: checked reads (`rd` through `crate::memcheck`) of a widget.
        unsafe {
            names.push(rd::<u32>(at + WIDGET_NAME));
            if rd::<u64>(at + CTX_IN_SCREEN) == base + CTX_VTABLE as u64 {
                ctx = at + CTX_IN_SCREEN;
                break;
            }
            at = rd::<u64>(at + WIDGET_PARENT);
        }
    }
    if ctx == 0 {
        return None;
    }
    // SAFETY: checked reads inside a context found by its vtable.
    unsafe {
        let depth = rd::<u32>(ctx + CTX_DEPTH);
        let stack = rd::<u64>(ctx + CTX_STACK);
        if depth == 0 || depth > 64 || !ptr_ok(stack) {
            return None;
        }
        let entry = rd::<u64>(stack + u64::from(depth - 1) * 8);
        if !ptr_ok(entry) {
            return None;
        }
        let top = rd::<u32>(entry - 8);
        Some((ctx, top, top != 0 && names.contains(&top)))
    }
}

/// `root` lost the input to a screen of another input context (fresh).
fn root_set_aside(root: u64, now: u64) -> bool {
    let (aside, at) = *lock(&SET_ASIDE);
    aside == root && CHOSEN_ROOT.load(Ordering::Relaxed) != root && now.saturating_sub(at) < CACHE_FRESH_US
}

/// The screens without the focus seen lately: (root, its visible items, its
/// canvas, when scanned). Rescanned at most every [`UNFOCUSED_FRESH_US`].
static UNFOCUSED: Mutex<Vec<(u64, Vec<Item>, [f32; 4], u64)>> = Mutex::new(Vec::new());
const UNFOCUSED_FRESH_US: u64 = 250_000;
/// The items of the screens without the focus, as shares of the window
/// (the focused screen's click leaves a click on them to their look).
static UNFOCUSED_RECTS: Mutex<Vec<(u64, [f32; 4], u64)>> = Mutex::new(Vec::new());
static CROSS_FOCUS: AtomicU64 = AtomicU64::new(0);

/// The click (share of the window) lands on an item of a screen without the focus.
fn click_on_unfocused(pos: [f32; 2]) -> bool {
    let now = now_us();
    lock(&UNFOCUSED_RECTS).iter().any(|(_, r, at)| now.saturating_sub(*at) <= 2 * UNFOCUSED_FRESH_US && contains(r, pos))
}

/// The title's focus moved from the screen that has it (`from`, 0: none
/// known) to `target` in another screen: what the D-pad's move between
/// panels does (`0x232e8a0` on the branch that loses it, then `0x232ed00` on
/// the target's list), here between two navigation roots of the page. The
/// item's own focus event follows (the map's `IndexListItem`, the REGISTRO
/// page's `BRIEF_*`: the page answers as to the keys).
///
/// # Safety
/// The UI's owner thread, live navs, the calls' bytes matched at install.
unsafe fn focus_across(base: usize, from: u64, target_root: u64, target: &Item) -> bool {
    // SAFETY: the caller's promise; navs validated inside each call.
    unsafe {
        // The target first (Log: `0x232ed00` refused a list in
        // transition after the old screen's focus was dropped, so no screen
        // had it and the hover gave it back to the screen underneath, every
        // frame): active (`+0x3c`), ready (`+0x1a8`), the item's widget visible.
        // The world map's side bar keeps its measured path (`map_index_frame`).
        let guarded = !map_on();
        let ready = is_nav(base, target_root)
            && rd::<u8>(target_root + NAV_ACTIVE) == 1
            && is_nav(base, target.leaf)
            && rd::<u32>(target.leaf + NAV_READY) != 0
            && widget_visible(target.widget);
        if guarded && !ready {
            NATIVE_REFUSED.fetch_add(1, Ordering::Relaxed);
            CROSS_REFUSED_EARLY.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let dropping = from != 0 && from != target_root;
        // Where the old screen's focus was, to give it back if the target refuses.
        let back_at = if dropping && guarded {
            let w = focused_widget(base, from);
            let r = widget_rect(base, w);
            (w != 0 && rect_ok(&r)).then(|| centre(&r))
        } else {
            None
        };
        if dropping {
            drop_branch_focus(base, from);
        }
        let took = focus_nearest(base, target.leaf, centre(&target.rect));
        LAST_STEP_US.store(now_us(), Ordering::Relaxed);
        let now_focused = focused_widget(base, target_root);
        let ok = now_focused == target.widget;
        if ok {
            NATIVE_FOCUS.fetch_add(1, Ordering::Relaxed);
            CROSS_FOCUS.fetch_add(1, Ordering::Relaxed);
            note_focus_by_us(target_root);
        } else {
            NATIVE_REFUSED.fetch_add(1, Ordering::Relaxed);
            if let Some(p) = back_at {
                // The old screen gets its focus back where it was (`0x232ed00`).
                let back = focus_nearest(base, from, p);
                let restored = focused_widget(base, from);
                note_focus_by_us(from);
                CROSS_GIVEN_BACK.fetch_add(1, Ordering::Relaxed);
                static LINES: AtomicU32 = AtomicU32::new(0);
                if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                    tracing::info!(
                        from_root = format_args!("{from:#x}"),
                        to_root = format_args!("{target_root:#x}"),
                        item = format_args!("{:#x}", target.widget),
                        back,
                        restored = format_args!("{restored:#x}"),
                        "menu pointer: the target list refused the focus (0x232ed00): the old screen got it back where it was"
                    );
                }
            }
        }
        let _ = took;
        ok
    }
}

/// Cross-screen focus moves refused before anything was dropped (target not
/// ready), and the times the old screen got its focus back.
static CROSS_REFUSED_EARLY: AtomicU64 = AtomicU64::new(0);
static CROSS_GIVEN_BACK: AtomicU64 = AtomicU64::new(0);
static CROSS_NOT_SAME_CONTEXT: AtomicU64 = AtomicU64::new(0);

/// The roots the layer itself gave the focus to lately: (root, when). Such a
/// focus does not count as "the screen that took the focus last" in
/// [`note_root`] (Log: the grid under the opened list won the tie
/// because the layer had just given it the focus back).
static FOCUS_BY_US: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
const FOCUS_BY_US_FRESH_US: u64 = 1_000_000;

fn note_focus_by_us(root: u64) {
    let now = now_us();
    let mut list = lock(&FOCUS_BY_US);
    list.retain(|&(r, at)| r != root && now.saturating_sub(at) < FOCUS_BY_US_FRESH_US);
    if list.len() >= 16 {
        list.remove(0);
    }
    list.push((root, now));
}

fn focus_by_us(root: u64, now: u64) -> bool {
    lock(&FOCUS_BY_US).iter().any(|&(r, at)| r == root && now.saturating_sub(at) < FOCUS_BY_US_FRESH_US)
}

/// Whether the mouse may move the focus from the screen that has it
/// (`chosen`, 0: none) to `root`, a screen without it: never to a screen
/// set aside for another input context ([`root_set_aside`]); only within the
/// same input context as `chosen`, and only to a screen in its context's top
/// layer ([`input_layer_of`]): the D-pad's move between panels (`0x2330070`)
/// never leaves one screen's tree. `Err` = why not.
///
/// # Safety
/// Checked reads only.
unsafe fn may_focus_across(chosen: u64, root: u64, now: u64) -> Result<(), &'static str> {
    if root_set_aside(root, now) {
        return Err("the screen was set aside for another input context");
    }
    // SAFETY: the caller's promise (checked reads).
    let (target, from) = unsafe { (input_layer_of(root), if chosen != 0 { input_layer_of(chosen) } else { None }) };
    if let Some(t) = target
        && !t.2
    {
        return Err("the screen is not in its input context's top layer");
    }
    if let (Some(t), Some(f)) = (target, from)
        && t.0 != f.0
    {
        return Err("the screen is in another input context than the focused one");
    }
    Ok(())
}

/// A click's accept on an item: its selectable gets the message its own
/// handler waits for (`+0x98`), as from the pad's A; else its activation.
/// (selectable, kind, message, handled, fallback results).
///
/// # Safety
/// The UI's owner thread, a live item, the calls' bytes matched at install.
unsafe fn accept_item(base: usize, widget: u64) -> (u64, &'static str, u32, Option<u32>, Option<(u32, u32)>) {
    // SAFETY: the caller's promise; checked reads.
    unsafe {
        let (sel, kind) = selectable_of(base, widget);
        let message = if sel != 0 { rd::<u32>(sel + 0x98) } else { 0 };
        let handed = if sel != 0 { hand_message(base, sel, message, 0) } else { None };
        let fallback = if handed.is_none() || handed == Some(0) {
            let f = accept_with(base, widget, 8);
            Some((f.2, f.3))
        } else {
            None
        };
        (sel, kind, message, handed, fallback)
    }
}

/// A look at a screen without the focus: its items (scanned at most every
/// ~0.25 s), the map's side-bar rects, and the mouse: a real move onto one
/// of its items or a click on one moves the title's focus there
/// ([`focus_across`]); the click then does what it does in a focused list
/// (the map's side bar: `MenuOption` to `drillIn`; elsewhere the item's accept).
///
/// # Safety
/// The UI's owner thread (or the nav's own call), every call's bytes matched at install.
unsafe fn unfocused_look(base: usize, st: &mut State, root: u64, slot: usize, thread: u32) {
    let now = now_us();
    let cached = lock(&UNFOCUSED)
        .iter()
        .find(|(r, _, _, at)| *r == root && now.saturating_sub(*at) < UNFOCUSED_FRESH_US)
        .map(|(_, items, canvas, _)| (items.clone(), *canvas));
    let (items, canvas) = match cached {
        Some(c) => c,
        None => {
            // SAFETY: the caller's promise.
            let roots = unsafe { roots(base, root) };
            let Some(r) = roots.first() else {
                lock(&UNFOCUSED).retain(|(x, _, _, _)| *x != root);
                return;
            };
            let sig = signature(&roots);
            if sig != st.seen[slot].signature {
                st.seen[slot].signature = sig;
                st.seen[slot].since_us = now;
                st.seen[slot].settled = false;
                let pos = [f32::from_bits(POS_X.load(Ordering::Relaxed)), f32::from_bits(POS_Y.load(Ordering::Relaxed))];
                if st.dumps < MAX_DUMPS {
                    st.dumps += 1;
                    // SAFETY: the caller's promise.
                    unsafe { dump(base, &roots, "items changed (no focus)", thread, pos) };
                }
            }
            let items: Vec<Item> = r.items.iter().filter(|i| widget_visible(i.widget)).copied().collect();
            let mut list = lock(&UNFOCUSED);
            list.retain(|(x, _, _, at)| *x != root && now.saturating_sub(*at) < 10 * UNFOCUSED_FRESH_US);
            if list.len() >= 16 {
                list.remove(0);
            }
            list.push((root, items.clone(), r.canvas, now));
            (items, r.canvas)
        }
    };
    note_root(root, false, false, 0, items.len(), now);
    if !menu_on() || (frame_live() && !FROM_FRAME.with(Cell::get)) {
        return;
    }
    let on_map = map_on();
    // The screen that has the focus now.
    let chosen = CHOSEN_ROOT.load(Ordering::Relaxed);
    // Only a screen of the focused one's input context, in its top layer,
    // not set aside (Log: the Progress's grid under the list it
    // opened took the focus back every frame). Its items are then not the
    // mouse's: their rects go, so a click there stays the focused screen's.
    // The world map's side bar keeps its measured path.
    if !on_map
        && chosen != root
        // SAFETY: checked reads only.
        && let Err(why) = unsafe { may_focus_across(chosen, root, now) }
    {
        lock(&UNFOCUSED_RECTS).retain(|(x, _, _)| *x != root);
        CROSS_NOT_SAME_CONTEXT.fetch_add(1, Ordering::Relaxed);
        static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));
        let mut last = lock(&LAST);
        if *last != (chosen, root) {
            *last = (chosen, root);
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                tracing::info!(
                    focused_root = format_args!("{chosen:#x}"),
                    root = format_args!("{root:#x}"),
                    why,
                    "menu pointer: a screen without the focus is not the mouse's (input context / top layer / set aside): no focus move to it"
                );
            }
        }
        return;
    }
    let ours: Vec<Item> = items.into_iter().filter(|i| !on_map || !map_item_is_map(&canvas, &i.rect)).collect();
    {
        let shares: Vec<[f32; 4]> = ours.iter().map(|i| share_of(&canvas, &i.rect)).collect();
        let mut rects = lock(&UNFOCUSED_RECTS);
        rects.retain(|(x, _, at)| *x != root && now.saturating_sub(*at) <= 2 * UNFOCUSED_FRESH_US);
        rects.extend(shares.iter().copied().filter(rect_ok).map(|r| (root, r, now)));
        if on_map {
            map_publish_side(root, shares);
        }
    }
    if ours.is_empty() {
        return;
    }
    // The screen that has the focus now (validated), to drop it from.
    // SAFETY: a checked read of a validated nav.
    let from = if chosen != root && is_nav(base, chosen) && unsafe { rd::<u8>(chosen + NAV_HAS_FOCUS) } != 0 {
        chosen
    } else {
        0
    };
    let hit_at = |pos: [f32; 2]| ui_point(&canvas, pos).and_then(|p| ours.iter().find(|i| contains(&i.rect, p)).copied());
    let moves = MOVES.load(Ordering::Relaxed);
    let moved = moves != st.seen[slot].moves_seen;
    st.seen[slot].moves_seen = moves;
    let click_pos = [f32::from_bits(CLICK_POS_X.load(Ordering::Relaxed)), f32::from_bits(CLICK_POS_Y.load(Ordering::Relaxed))];
    let clicked = if CLICK_PENDING.load(Ordering::Relaxed) { hit_at(click_pos) } else { None };
    if clicked.is_some() {
        CLICK_PENDING.store(false, Ordering::Relaxed);
    }
    let pos = [f32::from_bits(POS_X.load(Ordering::Relaxed)), f32::from_bits(POS_Y.load(Ordering::Relaxed))];
    let hovered = if moved && !HOVER_SUSPENDED.load(Ordering::Relaxed) { hit_at(pos) } else { None };
    let Some(item) = clicked.or(hovered) else {
        return;
    };
    let cause = match (clicked.is_some(), on_map) {
        (true, true) => "click on the map's side bar (its list without the focus)",
        (true, false) => "click on a list without the focus",
        (false, true) => "hover on the map's side bar (its list without the focus)",
        (false, false) => "hover on a list without the focus",
    };
    // SAFETY: the caller's promise; live navs and items of this look.
    let ok = unsafe { focus_across(base, from, root, &item) };
    if ok && on_map {
        MAP_SIDE_FOCUS.fetch_add(1, Ordering::Relaxed);
    }
    let mut accepted = None;
    if clicked.is_some() && ok {
        if on_map {
            // The side bar's click: `MenuOption` to `drillIn` once it is on.
            *lock(&DRILL_PENDING) = Some((item.widget, now_us()));
        } else {
            // SAFETY: the owner thread; a live item.
            accepted = Some(unsafe { accept_item(base, item.widget) });
            ACCEPTED.fetch_add(1, Ordering::Relaxed);
        }
    }
    static LINES: AtomicU32 = AtomicU32::new(0);
    if LINES.fetch_add(1, Ordering::Relaxed) < 80 {
        tracing::info!(
            cause,
            ok,
            from_root = format_args!("{from:#x}"),
            to_root = format_args!("{root:#x}"),
            item = format_args!("{:#x}", item.widget),
            index = item.index,
            accept = ?accepted.map(|(sel, kind, msg, handled, fallback)| (format!("{sel:#x}"), kind, format!("{msg:#x}"), handled, fallback)),
            "menu pointer: focus moved to a list without it: 0x232e8a0 on the screen that had it, then 0x232ed00 (the D-pad's move between panels)"
        );
    }
}

/// One look at `root`'s screen, from a call of the title on that screen's
/// navigation (whatever thread runs it; `st` is held, so one look at a time).
///
/// # Safety
/// Inside a call of the title on `root`'s tree, the calls' bytes matched at install.
unsafe fn tick(base: usize, st: &mut State, root: u64, thread: u32) {
    let now = now_us();
    if !menu_shown() {
        lock(&CACHE).clear();
        st.dimmed = 0;
        st.hovered = 0;
        return;
    }
    // At most one look per root every ~8 ms.
    let slot = match st.seen.iter().position(|s| s.root == root) {
        Some(i) => i,
        None => {
            if st.seen.len() >= 16 {
                st.seen.remove(0);
            }
            st.seen.push(RootSeen {
                root,
                signature: 0,
                since_us: now,
                settled: false,
                last_tick_us: 0,
                moves_seen: MOVES.load(Ordering::Relaxed),
            });
            st.seen.len() - 1
        }
    };
    if now.saturating_sub(st.seen[slot].last_tick_us) < TICK_EVERY_US {
        return;
    }
    st.seen[slot].last_tick_us = now;
    // A screen without the focus (another list of the page, the map's side
    // bar while its opened panel has it): its items from a scan at most every
    // ~0.25 s, and only the mouse on one of them is looked at (a test run).
    if is_nav(base, root)
        // SAFETY: a validated nav.
        && unsafe { rd::<u8>(root + NAV_HAS_FOCUS) } == 0
    {
        TICKS.fetch_add(1, Ordering::Relaxed);
        note_tick_thread(thread);
        // SAFETY: the caller's promise.
        unsafe { unfocused_look(base, st, root, slot, thread) };
        return;
    }
    // SAFETY: the caller's promise.
    let roots = unsafe { roots(base, root) };
    if roots.is_empty() {
        return;
    }
    TICKS.fetch_add(1, Ordering::Relaxed);
    note_tick_thread(thread);
    // SAFETY: a validated nav.
    let has_focus = unsafe { rd::<u8>(root + NAV_HAS_FOCUS) } != 0;
    if has_focus {
        FOCUS_TICKS.fetch_add(1, Ordering::Relaxed);
    }

    // The probe: what is on screen (with the navigation tree).
    let sig = signature(&roots);
    let pos = [f32::from_bits(POS_X.load(Ordering::Relaxed)), f32::from_bits(POS_Y.load(Ordering::Relaxed))];
    if sig != st.seen[slot].signature {
        st.seen[slot].signature = sig;
        st.seen[slot].since_us = now;
        st.seen[slot].settled = false;
        if st.dumps < MAX_DUMPS {
            st.dumps += 1;
            // SAFETY: the caller's promise.
            unsafe { dump(base, &roots, "items changed", thread, pos) };
        }
    } else if !st.seen[slot].settled && now.saturating_sub(st.seen[slot].since_us) >= DUMP_SETTLE_US {
        st.seen[slot].settled = true;
        if st.dumps < MAX_DUMPS {
            st.dumps += 1;
            // SAFETY: the caller's promise.
            unsafe { dump(base, &roots, "settled (same items 1.5 s later)", thread, pos) };
        }
    }

    // What the window's thread and the pad's poll work from.
    let r = &roots[0];
    // Only a screen with the focus, a focused item and items is worked
    // against; a screen that lost it (another tab, a hidden one) is dropped.
    // (A focused item that reads 0 -- e.g. while its focus visual is off -- keeps the screen.)
    let usable = has_focus && !r.items.is_empty();
    note_root(root, usable, has_focus, r.focused, r.items.len(), now);
    if !usable {
        return;
    }
    // Another screen with the focus in another input context won the input
    // (`note_root`): this one's look does not hover or click.
    if root_set_aside(root, now) {
        return;
    }
    // The focused item (the last one seen while it reads 0).
    if r.focused != 0 {
        st.last_focus = r.focused;
    }
    let focus = if r.focused != 0 { r.focused } else { st.last_focus };
    if focus != st.focus_logged {
        if st.focus_logged != 0
            && now.saturating_sub(LAST_STEP_US.load(Ordering::Relaxed)) > STEP_WAIT_US
            && !HOVER_SUSPENDED.load(Ordering::Relaxed)
        {
            suspend_hover("keys or pad moved the focus");
        }
        st.focus_logged = focus;
        if st.dimmed != 0 && st.dimmed != focus {
            // The keys moved the focus: the title lit the new item itself.
            st.dimmed = 0;
        }
        if let Some(i) = r.items.iter().find(|i| i.widget == focus)
            && st.line()
        {
            tracing::info!(
                root = format_args!("{root:#x}"),
                leaf = format_args!("{:#x}", i.leaf),
                item = format_args!("{focus:#x}"),
                index = i.index,
                rect = ?i.rect,
                thread,
                "menu pointer: the title's focus is now on this item"
            );
        }
    }
    if !menu_on() {
        // F10 menu, world map or captured mouse: nothing of ours stays lit.
        if FROM_FRAME.with(Cell::get) && (st.hovered != 0 || st.dimmed != 0) {
            for i in &r.items {
                // SAFETY: the owner thread; live items of this look.
                if i.widget == st.hovered && unsafe { hover_byte(base, i.widget) }.is_some_and(|b| b != 0) {
                    // SAFETY: as above.
                    unsafe { set_hovered(base, i.widget, false) };
                }
                if i.widget == st.dimmed && i.widget == focus {
                    // SAFETY: as above.
                    unsafe { highlight(base, i.widget, true) };
                }
            }
            st.hovered = 0;
            st.pointer = 0;
            st.dimmed = 0;
            st.drag = None;
        }
        return;
    }
    // Changes only from the UI's per-frame update (its owner thread) once it runs.
    if frame_live() && !FROM_FRAME.with(Cell::get) {
        return;
    }
    // The cursor manager the title lost (the PC reference `4df57c`), every frame: one
    // highlight, where the mouse is. On a real move onto another item the
    // focus goes there (`0x232ed00`, `0x232e8a0` between panels) and the hover
    // with it (`Widget::SetHovered` `0x2a2fb80`); on no item, no hover and the
    // focused item's focus visual off (`0x230b540`, the nav keeps its index);
    // keys / pad / wheel take the focus back (hover off until the mouse moves).
    let pos = [f32::from_bits(POS_X.load(Ordering::Relaxed)), f32::from_bits(POS_Y.load(Ordering::Relaxed))];
    // The world map's screen: only the side bar's items are the mouse's here
    // (an item as large as the map is the map, `crate::mapmouse`'s).
    let on_map = map_on();
    let ours = |i: &Item| !on_map || !map_item_is_map(&r.canvas, &i.rect);
    if on_map {
        let mut rects: Vec<[f32; 4]> = r.items.iter().filter(|i| ours(i)).map(|i| share_of(&r.canvas, &i.rect)).collect();
        let mut leaves: Vec<u64> = r.items.iter().filter(|i| ours(i)).map(|i| i.leaf).collect();
        leaves.sort_unstable();
        leaves.dedup();
        for leaf in leaves {
            if let Some(w) = nav_widget(leaf) {
                // SAFETY: the owner thread; a live leaf's widget.
                let lr = unsafe { widget_rect(base, w) };
                if !map_item_is_map(&r.canvas, &lr) {
                    rects.push(share_of(&r.canvas, &lr));
                }
            }
        }
        // Kept for the time the index has the focus (`map_index_frame`):
        // the items first, in the order of their rects.
        let kept: Vec<Item> = r.items.iter().filter(|i| ours(i)).copied().collect();
        map_keep_root(root, &kept, rects.clone());
        map_publish_side(root, rects);
    }
    let hit_item =
        ui_point(&r.canvas, pos).and_then(|p| r.items.iter().filter(|i| ours(i)).find(|i| contains(&i.rect, p)).copied());
    let hit = hit_item.map_or(0, |i| i.widget);
    let moves = MOVES.load(Ordering::Relaxed);
    let moved = moves != st.moves_seen;
    st.moves_seen = moves;
    let suspended = HOVER_SUSPENDED.load(Ordering::Relaxed);
    if moved
        && !suspended
        && let Some(item) = hit_item
        && item.widget != focus
    {
        let cause = if on_map { "hover on the map's side bar" } else { "hover" };
        // SAFETY: the owner thread; a live item of this look.
        if unsafe { focus_native(base, st, r, &item, cause) } {
            note_latency(now_us().saturating_sub(MOVE_US.load(Ordering::Relaxed)));
            if on_map {
                MAP_SIDE_FOCUS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let focus = {
        // SAFETY: the owner thread (the focus after our change).
        let f = unsafe { focused_widget(base, root) };
        if f != 0 {
            st.last_focus = f;
            f
        } else {
            st.last_focus
        }
    };
    st.focus_logged = focus;
    // The item the cursor stands for: changes only on a real move (a list
    // that scrolls under a still mouse does not move the hover or the focus).
    if moved || suspended || !r.items.iter().any(|i| i.widget == st.pointer) {
        st.pointer = if suspended { 0 } else { hit };
    }
    let pointer = st.pointer;
    // Hover: only the pointer item (`0x2a2fb80`); every other item of the
    // screen read back hovered (`+0x1c0`) is turned off (recycled rows of a
    // scrolled list keep what they had).
    // Every row widget of the screen's lists, also the ones scrolled out or
    // recycled (a scrolled list keeps rows lit that our focusable items do not
    // list): the children of each leaf nav's widget.
    let mut rows: Vec<u64> = r.items.iter().map(|i| i.widget).collect();
    {
        let mut leaves: Vec<u64> = r.items.iter().map(|i| i.leaf).collect();
        leaves.sort_unstable();
        leaves.dedup();
        for leaf in leaves {
            if let Some(w) = nav_widget(leaf) {
                // SAFETY: the owner thread; a live leaf's widget.
                for c in unsafe { widget_children(base, w) } {
                    if !rows.contains(&c) {
                        rows.push(c);
                    }
                }
            }
        }
    }
    let mut hover_fixed = 0usize;
    for &row in &rows {
        // SAFETY: the owner thread; live row widgets of this look.
        let Some(byte) = (unsafe { hover_byte(base, row) }) else {
            // Not of the class with the hover bytes: never touched.
            CLASS_SKIPS.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let on = byte != 0;
        if row == pointer {
            if !on {
                // SAFETY: as above.
                unsafe { set_hovered(base, row, true) };
                HOVER_SETS.fetch_add(1, Ordering::Relaxed);
            }
        } else if on {
            // SAFETY: as above.
            unsafe { set_hovered(base, row, false) };
            hover_fixed += 1;
        }
    }
    st.hovered = pointer;
    // The focus visual: off while the pointer is on no item (mouse in use),
    // back when it returns onto that item or the keys take over. While the
    // mouse is in use, an item other than the focused one whose focus state
    // reads on gets the title's "lost the focus" (one highlight).
    // (Not on the world map: the mouse on the map is the map's, the side
    // bar keeps the focus visual the title gave it.)
    if !on_map && !suspended && pointer == 0 && st.dimmed == 0 && focus != 0 && r.items.iter().any(|i| i.widget == focus) {
        // SAFETY: the owner thread; a live item of this look.
        unsafe { highlight(base, focus, false) };
        st.dimmed = focus;
        DIMS.fetch_add(1, Ordering::Relaxed);
    } else if st.dimmed != 0 && (pointer != 0 || suspended) {
        let dimmed = st.dimmed;
        st.dimmed = 0;
        if dimmed == focus && r.items.iter().any(|i| i.widget == dimmed) {
            // SAFETY: as above.
            unsafe { highlight(base, dimmed, true) };
        }
    }
    // One focus visual, always (wheel and keys too): every row other than the
    // focused one that reads focused gets the title's "lost the focus"; the
    // focused row reads focused unless we dimmed it (mouse on no item). In a
    // scrolled list `0x232ed00` / the title's own moves leave the old row lit
    // (nativo10: lit_focus=5,6,7 after three wheel steps).
    let mut focus_fixed = 0usize;
    for &row in &rows {
        // SAFETY: the owner thread; live row widgets of this look.
        let (keeps, state, behaviour) = unsafe { focus_state(base, row) };
        if !keeps && behaviour == 0 {
            // Neither the widget class with the focus byte nor a focus behaviour: never touched.
            CLASS_SKIPS.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let lit = state == 1;
        if row == focus {
            if !lit && st.dimmed == 0 {
                // SAFETY: as above.
                unsafe { highlight(base, row, true) };
                focus_fixed += 1;
            }
        } else if lit {
            // SAFETY: as above.
            unsafe { highlight(base, row, false) };
            focus_fixed += 1;
        }
    }
    // What the frame decided, when it changes (limited), with every item read
    // back lit: focus state (+0x40 / widget +0x1c1), hover (+0x1c0, +0x41).
    let state = (hit, focus, st.hovered, st.dimmed);
    if state != st.cursor_logged || hover_fixed != 0 || focus_fixed != 0 {
        st.cursor_logged = state;
        static LINES: AtomicU32 = AtomicU32::new(0);
        if LINES.fetch_add(1, Ordering::Relaxed) < 400 {
            let index = |w: u64| r.items.iter().find(|i| i.widget == w).map_or(-1, |i| i.index as i64);
            let mut lit_focus = Vec::new();
            let mut lit_hover = Vec::new();
            for i in &r.items {
                // SAFETY: the owner thread; reads of live items.
                let (fs, (h1, h2)) = unsafe { (focus_state(base, i.widget).1, hover_bytes(base, i.widget)) };
                if fs == 1 {
                    lit_focus.push(i.index.to_string());
                }
                if h1 == 1 || h2 == 1 {
                    lit_hover.push(i.index.to_string());
                }
            }
            tracing::info!(
                under_mouse = index(hit),
                pointer = index(pointer),
                focused = index(focus),
                hovered = index(st.hovered),
                focus_visual_off = index(st.dimmed),
                lit_focus = %lit_focus.join(","),
                lit_hover = %lit_hover.join(","),
                hover_fixed,
                focus_fixed,
                suspended,
                thread,
                "menu pointer: cursor (item indexes; lit_* = every item read back on; *_fixed = turned off by us this frame)"
            );
        }
    }
    // The tabs of this screen, from its widget tree (not from events).
    if st.tabs_root != root || now.saturating_sub(st.tabs_scan_us) > 250_000 {
        // SAFETY: the owner thread; the root's live widget tree.
        let tabs = unsafe { scan_tabs(base, top_widget(r.widget)) };
        // The tab control: from the list's top widget, then from the tops of the
        // screen's hotkeys (Tab/Q live on the full-screen widget), until found;
        // the last one found is kept while it stays the control's.
        let mut origins = vec![top_widget(r.widget)];
        for (cell, seen) in HOT_LIVE.iter().zip(HOT_SEEN.iter()) {
            let h = cell.load(Ordering::Acquire);
            // Only hotkeys whose handler ran lately (as `log_hotkeys`).
            if h != 0
                && now.saturating_sub(seen.load(Ordering::Relaxed)) <= 3_000_000
                && is_behaviour(base, h, HOTKEY_VTABLE, HOTKEY_BYTES)
                && let Some(w) = nav_widget(h)
            {
                let t = top_widget(w);
                if !origins.contains(&t) {
                    origins.push(t);
                }
            }
        }
        let kept = st.tab_control != 0 && is_behaviour(base, st.tab_control, CONTROL_VTABLE, CONTROL_BYTES);
        let control = if kept {
            nav_widget(st.tab_control).map(|w| (st.tab_control, w))
        } else {
            // SAFETY: as above.
            origins.iter().find_map(|&o| unsafe { scan_control(base, o) })
        };
        // The Settings' tab bar: a `rage__fwuiTabHeaderControl` widget (kept while it stays one).
        let tab_header = if st.tab_header != 0 && is_tab_header(st.tab_header) && widget_visible(st.tab_header) {
            Some(st.tab_header)
        } else {
            origins.iter().find_map(|&o| scan_tab_header(o))
        };
        if tab_header.unwrap_or(0) != st.tab_header {
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                let h = tab_header.unwrap_or(0);
                // SAFETY: the owner thread; a header by its class (or 0: nothing read).
                let (items, index, rect) = unsafe { (tab_header_items(base, h), if h != 0 { rd::<i32>(h + HEADER_INDEX) } else { -1 }, widget_rect(base, h)) };
                let list: Vec<String> = items.iter().map(|(i, w, r)| format!("{i}:{w:#x}@{r:?}")).collect();
                tracing::info!(
                    root = format_args!("{root:#x}"),
                    header = format_args!("{h:#x}"),
                    index,
                    rect = ?rect,
                    tabs = items.len(),
                    list = %list.join(" "),
                    "menu pointer: tab bar (rage__fwuiTabHeaderControl) on screen: click = 0x2a2eb70(header, index)"
                );
            }
        }
        st.tab_header = tab_header.unwrap_or(0);
        if st.tab_header != 0 {
            note_tab_bar(st.tab_header);
        }
        if control.is_none() && tab_header.is_none() && st.tabs_root != root {
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
                tracing::info!(
                    root = format_args!("{root:#x}"),
                    origins = origins.len(),
                    "menu pointer: no tab control nor tab bar in the widget trees looked at (list top + hotkeys' tops)"
                );
            }
        }
        let (control_beh, headers) = match control {
            Some((c, w)) => {
                // SAFETY: the owner thread; the live control (0x2d8 bytes).
                let count = unsafe { rd::<u32>(c + 0x288) } as usize;
                // SAFETY: as above.
                (c, unsafe { tab_headers(base, w, count.min(32)) })
            }
            None => (0, Vec::new()),
        };
        if control_beh != st.tab_control || headers.len() != st.tab_headers.len() {
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                // SAFETY: the owner thread; the live control.
                let (index, count) = if control_beh != 0 {
                    unsafe { (rd::<i32>(control_beh + 0x290), rd::<i32>(control_beh + 0x288)) }
                } else {
                    (-1, -1)
                };
                let list: Vec<String> = headers
                    .iter()
                    // SAFETY: as above; live header widgets.
                    .map(|&w| format!("{:?}", unsafe { widget_rect(base, w) }))
                    .collect();
                tracing::info!(
                    root = format_args!("{root:#x}"),
                    control = format_args!("{control_beh:#x}"),
                    index,
                    count,
                    headers = headers.len(),
                    rects = %list.join(" "),
                    "menu pointer: tab control on screen (headers = its widget level with `count` visible widgets, x order) [I]"
                );
            }
        }
        st.tab_control = control_beh;
        st.tab_headers = headers;
        let changed = st.tabs_root != root || tabs.len() != st.tabs.len();
        st.tabs = tabs;
        st.tabs_root = root;
        st.tabs_scan_us = now;
        if changed {
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
                let list: Vec<String> = st
                    .tabs
                    .iter()
                    .take(16)
                    // SAFETY: the owner thread; live tab widgets.
                    .map(|&(t, w)| format!("{t:#x}@{:?}{}", unsafe { widget_rect(base, w) }, if widget_visible(w) { "" } else { "(hidden)" }))
                    .collect();
                tracing::info!(
                    root = format_args!("{root:#x}"),
                    tabs = st.tabs.len(),
                    list = %list.join(" "),
                    "menu pointer: tabs on screen: {} (tab selectables found in the screen's widget tree)",
                    st.tabs.len()
                );
            }
        }
    }
    // Left click (noted by the window's thread), done here with the title's functions.
    let click_at = [f32::from_bits(CLICK_POS_X.load(Ordering::Relaxed)), f32::from_bits(CLICK_POS_Y.load(Ordering::Relaxed))];
    if CLICK_PENDING.load(Ordering::Relaxed) && !click_on_unfocused(click_at) && CLICK_PENDING.swap(false, Ordering::Relaxed) {
        let pos = [f32::from_bits(CLICK_POS_X.load(Ordering::Relaxed)), f32::from_bits(CLICK_POS_Y.load(Ordering::Relaxed))];
        let p = ui_point(&r.canvas, pos);
        let item = p.and_then(|p| r.items.iter().filter(|i| ours(i)).find(|i| contains(&i.rect, p)).copied());
        let tab = p.and_then(|p| tab_at(base, &st.tabs, p));
        // A header of the tab control: select that index the control's way.
        let header = p.and_then(|p| {
            st.tab_headers
                .iter()
                // SAFETY: the owner thread; live header widgets.
                .position(|&w| contains(&unsafe { widget_rect(base, w) }, p))
        });
        static LINES: AtomicU32 = AtomicU32::new(0);
        let log = LINES.fetch_add(1, Ordering::Relaxed) < 40;
        // The tab bar (`rage__fwuiTabHeaderControl`): a tab, or the arrows
        // beside it (on the world map it is the map frame's: `map_frame`).
        let bar_hit = p
            .filter(|_| item.is_none() && st.tab_header != 0 && !on_map)
            // SAFETY: the owner thread; the header checked by class inside.
            .and_then(|p| unsafe { tab_header_hit(base, st.tab_header, p) });
        if let Some(hit) = bar_hit {
            // SAFETY: the owner thread.
            let (from, to, done) = unsafe { tab_header_select(base, st.tab_header, &hit) };
            if done {
                ACCEPTED.fetch_add(1, Ordering::Relaxed);
            }
            if log {
                let what = match hit {
                    TabHit::Tab(_) => "tab",
                    TabHit::Prev => "previous arrow",
                    TabHit::Next => "next arrow",
                };
                tracing::info!(
                    header = format_args!("{:#x}", st.tab_header),
                    what,
                    from,
                    to,
                    done,
                    "menu pointer: click on the tab bar: 0x2a2eb70(header, index) (not done: same tab or a change running)"
                );
            }
        } else if let Some(target) = header.filter(|_| item.is_none() && is_behaviour(base, st.tab_control, CONTROL_VTABLE, CONTROL_BYTES)) {
            let control = st.tab_control;
            type ApplyFn = unsafe extern "C" fn(u64, i32, u8);
            // SAFETY: the owner thread; the live control: what 0x232be00/0x232bdb0
            // do, with the clicked index instead of the next or previous one.
            let (from, to) = unsafe {
                let from = rd::<i32>(control + 0x290);
                let to = target as i32;
                if from != to {
                    ((control + 0x290) as *mut i32).write_unaligned(to);
                    std::mem::transmute::<usize, ApplyFn>(base + TAB_APPLY)(control, from, u8::from(to > from));
                }
                (from, rd::<i32>(control + 0x290))
            };
            ACCEPTED.fetch_add(1, Ordering::Relaxed);
            if log {
                tracing::info!(
                    control = format_args!("{control:#x}"),
                    from,
                    to,
                    clicked = target,
                    "menu pointer: tab clicked: index {from} -> {to} (control +0x290 and 0x232be50, as LB/RB do)"
                );
            }
        } else if let Some((tab_sel, tab_widget, rect)) = tab.filter(|_| item.is_none()) {
            // A tab: its selectable's activation (the same end, 0x2329e60, as its accept).
            // SAFETY: the owner thread; a live tab widget.
            let (sel, kind, first, second) = unsafe { accept(base, tab_widget) };
            ACCEPTED.fetch_add(1, Ordering::Relaxed);
            if log {
                tracing::info!(
                    tab = format_args!("{tab_sel:#x}"),
                    widget = format_args!("{tab_widget:#x}"),
                    rect = ?rect,
                    behaviour = format_args!("{sel:#x}"),
                    kind,
                    result_click = first,
                    result_accept = second,
                    "menu pointer: click on a tab: its selectable activated (0x232cc00 -> 0x2329e60)"
                );
            }
        } else if let Some(item) = item {
            let x = p.map_or(0.0, |p| p[0]);
            let y = p.map_or(0.0, |p| p[1]);
            // SAFETY: the owner thread; a live item.
            let ranged = unsafe { behaviour_of(base, item.widget, RANGED_TYPE_ID) };
            // SAFETY: as above.
            let (left, right, bar) = unsafe { controls_of(base, &item) };
            let in_rect = |r: Option<[f32; 4]>| r.is_some_and(|r| contains(&r, [x, y]) || (x >= r[0] && x < r[0] + r[2]));
            let arrow: Option<i8> = if in_rect(left) {
                Some(-1)
            } else if in_rect(right) {
                Some(1)
            } else {
                None
            };
            let on_bar = ranged != 0 && in_rect(bar);
            if arrow.is_some() || on_bar {
                if r.focused != item.widget {
                    // SAFETY: the owner thread.
                    unsafe { focus_native(base, st, r, &item, "click") };
                }
                let (how, result) = if let Some(dir) = arrow {
                    // SAFETY: as above: the item's adjustable handler, its left/right message.
                    match unsafe { adjust(base, item.widget, dir) } {
                        Some((_, res)) => (if dir < 0 { "arrow -1 (the adjustable's own handler, 0x2332a60)" } else { "arrow +1 (the adjustable's own handler, 0x2332a60)" }, res),
                        None => ("arrow: no adjustable handler on the item", 0),
                    }
                } else {
                    let b = bar.unwrap_or(item.rect);
                    let t = ((x - b[0]) / b[2]).clamp(0.0, 1.0);
                    type SetFn = unsafe extern "C" fn(u64, f32);
                    // SAFETY: as above: the ranged behaviour of a live item.
                    unsafe { std::mem::transmute::<usize, SetFn>(base + RANGED_SET)(ranged, t) };
                    st.drag = Some((item.widget, ranged, b));
                    ("bar position (0x2336600); held = drag", 1)
                };
                VALUE_CHANGES.fetch_add(1, Ordering::Relaxed);
                if log {
                    tracing::info!(
                        item = format_args!("{:#x}", item.widget),
                        how,
                        result,
                        left = ?left,
                        right = ?right,
                        bar = ?bar,
                        "menu pointer: click on a value control (its real rect)"
                    );
                }
            } else if on_map {
                // The map's side bar: the click puts the title's focus on the
                // item (its focus event is what the map's script answers:
                // the blade opens, the blip is shown). The press itself is
                // the map's (`crate::mapmouse` turns a click into the map's
                // accept on release): accepting here too would do it twice.
                // SAFETY: the owner thread.
                let ok = r.focused == item.widget || unsafe { focus_native(base, st, r, &item, "click on the map's side bar") };
                if ok {
                    MAP_SIDE_FOCUS.fetch_add(1, Ordering::Relaxed);
                    // Then the D-pad right's `MenuOption` to the `drillIn`
                    // hotkey (opens the item), once the map's script has
                    // turned that hotkey on for the focused item.
                    *lock(&DRILL_PENDING) = Some((item.widget, now_us()));
                }
                if log {
                    tracing::info!(
                        item = format_args!("{:#x}", item.widget),
                        index = item.index,
                        leaf = format_args!("{:#x}", item.leaf),
                        focused = ok,
                        "menu pointer: map: click on a side-bar item: focus put on it natively (0x232e8a0/0x232ed00), then MenuOption to the drillIn hotkey"
                    );
                }
            } else if let Some((row, found_at)) = keymap_row_of(item.widget) {
                // A row of the CONTROL SCHEME mapping list (`crate::keymapscreen`,
                // K4): the title's focus on it, then that page's own click (left
                // half = key 1, right half = key 2) instead of the plain accept.
                if r.focused != item.widget {
                    // SAFETY: the owner thread.
                    unsafe { focus_native(base, st, r, &item, "click on a mapping row") };
                }
                let fraction = if item.rect[2] > 0.0 { ((x - item.rect[0]) / item.rect[2]).clamp(0.0, 1.0) } else { 0.0 };
                // The row is known by its own value: `click(row, slot)` is what
                // `click_focused(fraction)` does for the focused row, without
                // waiting for the page's next look to see the new focus.
                let capturing = keymap_page::capturing();
                let started = !capturing && keymap_page::click(row, keymap_page::slot_at(fraction));
                if started {
                    ACCEPTED.fetch_add(1, Ordering::Relaxed);
                }
                if log {
                    tracing::info!(
                        item = format_args!("{:#x}", item.widget),
                        index = item.index,
                        row,
                        found_at = format_args!("{found_at:#x}"),
                        fraction,
                        slot = keymap_page::slot_at(fraction) + 1,
                        capturing,
                        started,
                        "menu pointer: click on a key-mapping row: focus natively, then keymapscreen::click (left half = key 1, right half = key 2)"
                    );
                }
            } else {
                if r.focused != item.widget {
                    // SAFETY: the owner thread.
                    unsafe { focus_native(base, st, r, &item, "click") };
                }
                // The accept: the item's selectable gets the message its own
                // handler waits for (`+0x98`), as from the pad's A: it sends its
                // configured message (`+0xa0`) and activates with flags 8.
                // SAFETY: as above.
                let (sel, sel_kind) = unsafe { selectable_of(base, item.widget) };
                // SAFETY: checked reads.
                let sel_message = if sel != 0 { unsafe { rd::<u32>(sel + 0x98) } } else { 0 };
                // SAFETY: as above; the selectable's handler, if known.
                let handed = if sel != 0 { unsafe { hand_message(base, sel, rd::<u32>(sel + 0x98), 0) } } else { None };
                // No selectable on the item: the pad's A goes to the screen's
                // hotkey that waits for Accept (ui-trace-completo trecho 12,
                // q33408: `ForwardTransitionHotkey` on `SUB_GridInfo`,
                // result 2, opens the Progress grid's category).
                let screen_accept = if sel == 0 {
                    // SAFETY: the owner thread; checked reads, a validated hotkey's own handler.
                    unsafe { screen_accept_hotkey(base, item.widget) }.map(|h| {
                        let r = unsafe { hand_message(base, h, type_id_at(ACCEPT_TYPE_ID), 0) };
                        (h, r)
                    })
                } else {
                    None
                };
                if let Some((h, r)) = screen_accept {
                    static SLINES: AtomicU32 = AtomicU32::new(0);
                    if SLINES.fetch_add(1, Ordering::Relaxed) < 40 {
                        // SAFETY: a checked read inside a validated hotkey.
                        let name = unsafe { rd::<u32>(h + HOTKEY_NAME) };
                        tracing::info!(
                            item = format_args!("{:#x}", item.widget),
                            index = item.index,
                            hotkey = format_args!("{h:#x}"),
                            hotkey_name = format_args!("{name:08x}"),
                            handled = ?r,
                            "menu pointer: click on an item without a selectable: Accept to the screen's hotkey that waits for it (its own handler, slot 21), as the pad's A"
                        );
                    }
                }
                let fallback = if (handed.is_none() || handed == Some(0)) && !screen_accept.is_some_and(|(_, r)| r == Some(2)) {
                    // SAFETY: as above.
                    Some(unsafe { accept_with(base, item.widget, 8) })
                } else {
                    None
                };
                ACCEPTED.fetch_add(1, Ordering::Relaxed);
                if log {
                    tracing::info!(
                        item = format_args!("{:#x}", item.widget),
                        index = item.index,
                        behaviour = format_args!("{sel:#x}"),
                        behaviour_kind = sel_kind,
                        message = format_args!("{sel_message:#x}"),
                        handled = ?handed,
                        fallback_activation = ?fallback.map(|f| (f.2, f.3)),
                        "menu pointer: click on an item: accepted by its own handler (the pad A's message, slot 21)"
                    );
                }
            }
        } else {
            OUTSIDE.fetch_add(1, Ordering::Relaxed);
            if log {
                tracing::info!(x = pos[0], y = pos[1], ui_point = ?p, "menu pointer: click outside the items and tabs: nothing done");
            }
        }
    }
    // Right click: on a key-mapping row (K4) that slot is cleared (left half =
    // key 1, right half = key 2); anywhere else nothing (Esc goes back).
    if RCLICK_PENDING.swap(false, Ordering::Relaxed) && !keymap_page::capturing() {
        let pos = [f32::from_bits(RCLICK_POS_X.load(Ordering::Relaxed)), f32::from_bits(RCLICK_POS_Y.load(Ordering::Relaxed))];
        let p = ui_point(&r.canvas, pos);
        let item = p.and_then(|p| r.items.iter().filter(|i| ours(i)).find(|i| contains(&i.rect, p)).copied());
        if let (Some(p), Some(item)) = (p, item)
            && let Some((row, found_at)) = keymap_row_of(item.widget)
        {
            if r.focused != item.widget {
                // SAFETY: the owner thread; a live item of this look.
                unsafe { focus_native(base, st, r, &item, "right click on a mapping row") };
            }
            let fraction = if item.rect[2] > 0.0 { ((p[0] - item.rect[0]) / item.rect[2]).clamp(0.0, 1.0) } else { 0.0 };
            let slot = keymap_page::slot_at(fraction);
            let cleared = keymap_page::clear_click(row, slot);
            static RLINES: AtomicU32 = AtomicU32::new(0);
            if RLINES.fetch_add(1, Ordering::Relaxed) < 40 {
                tracing::info!(
                    item = format_args!("{:#x}", item.widget),
                    index = item.index,
                    row,
                    found_at = format_args!("{found_at:#x}"),
                    fraction,
                    slot = slot + 1,
                    cleared,
                    "menu pointer: right click on a key-mapping row: focus natively, then keymapscreen::clear_click: slot cleared (left half = key 1, right half = key 2)"
                );
            }
        }
    }
    // Drag: the button held after a click on a bar sets the value by position each frame.
    if let Some((widget, ranged, bar)) = st.drag {
        // The ranged behaviour is asked for again each frame (still that item's).
        if !BUTTON_HELD.load(Ordering::Relaxed)
            || !r.items.iter().any(|i| i.widget == widget)
            // SAFETY: the owner thread; checked reads.
            || unsafe { behaviour_of(base, widget, RANGED_TYPE_ID) } != ranged
        {
            st.drag = None;
        } else if let Some(p) = ui_point(&r.canvas, pos) {
            let t = ((p[0] - bar[0]) / bar[2]).clamp(0.0, 1.0);
            if (t - st.drag_t).abs() > 1e-4 {
                st.drag_t = t;
                type SetFn = unsafe extern "C" fn(u64, f32);
                // SAFETY: the owner thread; the ranged behaviour of a live item.
                unsafe { std::mem::transmute::<usize, SetFn>(base + RANGED_SET)(ranged, t) };
                VALUE_CHANGES.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    // Wheel over the tab bar: previous / next tab, the control's own LB/RB.
    let wheel_peek = WHEEL_STEPS.load(Ordering::Relaxed);
    if wheel_peek != 0 && is_behaviour(base, st.tab_control, CONTROL_VTABLE, CONTROL_BYTES) {
        // SAFETY: the owner thread; the live control.
        let over = unsafe { nav_widget(st.tab_control).map(|w| widget_rect(base, w)) };
        if let (Some(bar_rect), Some(p)) = (over, ui_point(&r.canvas, pos))
            && contains(&bar_rect, p)
        {
            let wheel = WHEEL_STEPS.swap(0, Ordering::Relaxed);
            type StepFn = unsafe extern "C" fn(u64) -> u8;
            let f = if wheel > 0 { TAB_PREV } else { TAB_NEXT };
            for _ in 0..wheel.unsigned_abs().min(4) {
                // SAFETY: the owner thread; the live control.
                unsafe { std::mem::transmute::<usize, StepFn>(base + f)(st.tab_control) };
            }
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
                // SAFETY: as above.
                let index = unsafe { rd::<i32>(st.tab_control + 0x290) };
                tracing::info!(wheel, index, "menu pointer: wheel over the tab bar: the control's previous/next (0x232be00/0x232bdb0)");
            }
        }
    }
    // Wheel over the Settings' tab bar: previous / next tab (one per notch
    // batch; a change running takes no other, as with LB/RB).
    if WHEEL_STEPS.load(Ordering::Relaxed) != 0 && st.tab_header != 0 && is_tab_header(st.tab_header) {
        // SAFETY: the owner thread; a header by its class.
        let bar = unsafe { widget_rect(base, st.tab_header) };
        if let Some(p) = ui_point(&r.canvas, pos)
            && contains(&bar, p)
        {
            let wheel = WHEEL_STEPS.swap(0, Ordering::Relaxed);
            let hit = if wheel > 0 { TabHit::Prev } else { TabHit::Next };
            // SAFETY: the owner thread.
            let (from, to, done) = unsafe { tab_header_select(base, st.tab_header, &hit) };
            static LINES: AtomicU32 = AtomicU32::new(0);
            if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
                tracing::info!(wheel, from, to, done, "menu pointer: wheel over the tab bar: 0x2a2ead0/0x2a2ea40 then 0x2a2eb70");
            }
        }
    }
    // Wheel: the title's D-pad step per notch in the focused list (the list
    // scrolls with its focus, as with the pad; the PC reference's `4df358` calls its
    // nav step the same way). The focused item's leaf; no focused item
    // known: the root (the step goes down the focused branch itself).
    let wheel = WHEEL_STEPS.swap(0, Ordering::Relaxed);
    // The user's choice A: over a panel that the right stick scrolls
    // (`uiScreenSecondaryScrollBehavior`: the Log's `SV_Brief`, the info
    // panels) and not over a list's item, the wheel is that stick: the
    // panel's own handler gets `AnalogMoveSecondary` {0, dy} (`0x232d0d0` ->
    // `0x232d1c0` -> `0x232d230`; the focus is not touched). Elsewhere the
    // lists step as below.
    if wheel != 0
        && hit == 0
        && !on_map
        && *WHEEL_PANELS
        && SECONDARY_SCROLL_OK.load(Ordering::Relaxed)
        && let Some(p) = ui_point(&r.canvas, pos)
        // SAFETY: the owner thread (the frame look); the calls' bytes matched at install.
        && let Some((panel, widget, rect)) = unsafe { secondary_scroll_at(base, top_widget(r.widget), p) }
    {
        // Wheel up = the content back (as the pad's up: negative).
        let dy = -(wheel as f32) * *WHEEL_PANEL_STICK;
        let wanted = type_id_at(ANALOG_SECONDARY_TYPE_ID);
        // SAFETY: the owner thread; a live behaviour found this look.
        let result = unsafe { hand_message_with(base, panel, wanted, 0, Some([0.0, dy])) };
        WHEEL_PANEL_SCROLLS.fetch_add(u64::from(result == Some(2)), Ordering::Relaxed);
        static PANEL_LINES: AtomicU32 = AtomicU32::new(0);
        if PANEL_LINES.fetch_add(1, Ordering::Relaxed) < 40 {
            tracing::info!(
                wheel,
                panel = format_args!("{panel:#x}"),
                widget = format_args!("{widget:#x}"),
                rect = ?rect,
                dy,
                result = ?result,
                focused = format_args!("{focus:#x}"),
                "menu pointer: wheel over a panel: AnalogMoveSecondary {{0, dy}} to its uiScreenSecondaryScrollBehavior (0x232d0d0, the right stick's path; result 0 = not handled, 1 = at its end, 2 = scrolled); the focus is not moved"
            );
        }
        return;
    }
    // `LARP_MENU_WHEEL=content` (off by default, waiting for the UI trace):
    // the content under the mouse scrolls, the focus stays (see [`scroll_content`]).
    if wheel != 0 && *WHEEL_CONTENT {
        let start = if hit != 0 {
            hit
        } else {
            let leaf = r.items.iter().find(|i| i.widget == focus).map_or(r.nav, |i| i.leaf);
            nav_widget(leaf).unwrap_or(0)
        };
        // Wheel up = content back (negative offset), as the pad's up in `0x232d1c0`.
        let delta = -(wheel as f32) * *WHEEL_CONTENT_PX;
        // SAFETY: the owner thread (the frame look); the calls' bytes matched at install.
        let (viewer, result, depth) = unsafe { scroll_content(base, start, delta) };
        WHEEL_CONTENT_SCROLLS.fetch_add(u64::from(result == 2), Ordering::Relaxed);
        static CONTENT_LINES: AtomicU32 = AtomicU32::new(0);
        if CONTENT_LINES.fetch_add(1, Ordering::Relaxed) < 40 {
            tracing::info!(
                wheel,
                start = format_args!("{start:#x}"),
                under_mouse = hit != 0,
                viewer = format_args!("{viewer:#x}"),
                depth,
                delta,
                result,
                focused = format_args!("{focus:#x}"),
                "menu pointer: wheel: the content under the mouse scrolls (0x232d230 -> 0x2a3ef90 on the nearest rage__fwuiScrollViewer; 0 = none, 1 = at its end, 2 = scrolled); the focus is not moved"
            );
        }
        return;
    }
    if wheel != 0 {
        let leaf = r.items.iter().find(|i| i.widget == focus).map_or(r.nav, |i| i.leaf);
        // SAFETY: the owner thread; a nav of this look (checked again in the reads).
        let (column, row, index_before) =
            unsafe { (rd::<i32>(leaf + NAV_GRID), rd::<i32>(leaf + NAV_GRID + 4), rd::<i32>(leaf + NAV_FOCUS_INDEX)) };
        let (dx, dy) = wheel_direction(column, row, wheel > 0);
        let mut moved = 0u32;
        let mut last = 0u32;
        for _ in 0..wheel.unsigned_abs() {
            // SAFETY: the owner thread (the frame look); the step's bytes and message class matched at install.
            last = unsafe { nav_step(base, leaf, dx, dy) };
            if last != 2 {
                break;
            }
            moved += 1;
        }
        WHEEL_LIST_STEPS.fetch_add(u64::from(moved), Ordering::Relaxed);
        if moved == 0 {
            WHEEL_LIST_ENDS.fetch_add(1, Ordering::Relaxed);
        }
        static LINES: AtomicU32 = AtomicU32::new(0);
        if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
            // SAFETY: as above.
            let (index_after, focused_after) = unsafe { (rd::<i32>(leaf + NAV_FOCUS_INDEX), focused_widget(base, r.nav)) };
            tracing::info!(
                wheel,
                leaf = format_args!("{leaf:#x}"),
                grid = format_args!("{column},{row}"),
                dx,
                dy,
                moved,
                last_result = last,
                index_before,
                index_after,
                focused_before = format_args!("{focus:#x}"),
                focused_after = format_args!("{focused_after:#x}"),
                "menu pointer: wheel: the D-pad's step in the focused list (0x232fe90, message 0x63179f0 {{dx, dy}}; 2 = moved, the list scrolls with it)"
            );
        }
    }
}

/// The widget is of the class that has the hover / focus bytes (`+0x1c0`,
/// `+0x1c1`): the title's own test before it writes `+0x1c1` (`0x230b170`, its
/// `vt+0x18` IsA). Other children of a list widget can be smaller objects
/// (0x1c0 bytes: `+0x1c0` is the next heap block's header; writing it broke
/// the title's free when the menu closed, test runs). Nothing
/// of ours reads or writes those bytes without this test.
///
/// # Safety
/// The UI's owner thread, the call's bytes matched at install.
unsafe fn has_hover_bytes(base: usize, w: u64) -> bool {
    type KeepsFn = unsafe extern "C" fn(u64) -> u8;
    // SAFETY: the caller's promise; a widget by the class test first (its
    // slot 3, which `0x230b170` calls, is then an IsA).
    is_widget(w) && unsafe { std::mem::transmute::<usize, KeepsFn>(base + ITEM_KEEPS_FOCUS)(w) } & 1 != 0
}

/// The widget's hover byte (`+0x1c0`), `None` when it is not of that class.
///
/// # Safety
/// As [`has_hover_bytes`].
unsafe fn hover_byte(base: usize, w: u64) -> Option<u8> {
    // SAFETY: the caller's promise; read only after the class test.
    unsafe { has_hover_bytes(base, w).then(|| rd::<u8>(w + 0x1c0)) }
}

static CLASS_SKIPS: AtomicU64 = AtomicU64::new(0);

/// `Widget::SetHovered`, only on a widget of that class. False: skipped.
///
/// # Safety
/// The UI's owner thread, a live widget, the call's bytes matched at install.
unsafe fn set_hovered(base: usize, item: u64, on: bool) -> bool {
    // SAFETY: the caller's promise.
    // SetHovered also tells the widget's behaviours (their list walked by the title).
    if !widget_ok(item) || !unsafe { has_hover_bytes(base, item) } {
        CLASS_SKIPS.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    type SetFn = unsafe extern "C" fn(u64, u8);
    // SAFETY: the caller's promise; the class test passed.
    unsafe { std::mem::transmute::<usize, SetFn>(base + SET_HOVERED)(item, u8::from(on)) };
    true
}

/// The item's hover bytes: widget `+0x1c0`, focus behaviour `+0x41` (-1: none).
///
/// # Safety
/// As [`focus_state`].
unsafe fn hover_bytes(base: usize, item: u64) -> (i32, i32) {
    // SAFETY: the caller's promise.
    let (_, _, behaviour) = unsafe { focus_state(base, item) };
    // SAFETY: a validated item and behaviour.
    unsafe {
        (
            hover_byte(base, item).map_or(-1, i32::from),
            if behaviour != 0 { i32::from(rd::<u8>(behaviour + 0x41)) } else { -1 },
        )
    }
}

/// The item's behaviour of a type (by the class's type id read from
/// `type_rva`), or 0: what `0x0c80c30` → `0x230a660` does (the first entry of
/// the widget's list `{data, u16 count}` at `+0x78` whose `vt[3](b, &type)`
/// says yes), walked here with checked reads: the widget by the class test,
/// the list and each entry on the heap ([`behaviour_list`]), and only an
/// entry whose slot 3 has the IsA shape is asked. Earlier, the title's
/// walk ran on any pointer (crash `larp-image+0x230a693`).
///
/// # Safety
/// The UI's owner thread, the bytes of the IsA shapes and type getters matched at install.
unsafe fn behaviour_of(base: usize, widget: u64, type_rva: usize) -> u64 {
    // SAFETY: the caller's promise.
    unsafe { behaviours_of(base, widget, type_rva) }.first().copied().unwrap_or(0)
}

/// Every behaviour of the type on the item, in the list's order (as
/// [`behaviour_of`], which takes the first).
///
/// # Safety
/// As [`behaviour_of`].
unsafe fn behaviours_of(base: usize, widget: u64, type_rva: usize) -> Vec<u64> {
    let Some(s) = SECTIONS.get() else {
        return Vec::new();
    };
    if !is_widget(widget) {
        return Vec::new();
    }
    // SAFETY: inside the image (a type id in `.data`, the getter's bytes matched).
    let type_id = unsafe { ((base + type_rva) as *const u32).read_unaligned() };
    if type_id == 0 {
        return Vec::new();
    }
    let Some(list) = behaviour_list(s, widget) else {
        BAD_BEHAVIOURS.fetch_add(1, Ordering::Relaxed);
        return Vec::new();
    };
    // Each entry passed `vtable_isa` in `behaviour_list`.
    list.into_iter().filter(|&b| class_is(b, type_id, BEHAVIOUR_BYTES)).collect()
}

/// The item's selectable for a click: its tab selectable if it has one, else
/// the `uiScreenSelectableBehavior` that waits for the pad A's message
/// (`+0x98` = Accept); without one, the first that does not wait for "reset
/// this option" (a row can carry `restoreDefaultsSingleHotkey`, a second
/// selectable: the first of the list is not always the one A drives).
///
/// # Safety
/// As [`behaviour_of`].
unsafe fn selectable_of(base: usize, item: u64) -> (u64, &'static str) {
    // SAFETY: the caller's promise.
    unsafe {
        let tab = behaviour_of(base, item, TAB_TYPE_ID);
        if tab != 0 {
            return (tab, "tab");
        }
        let all = behaviours_of(base, item, SEL_TYPE_ID);
        let accept = type_id_at(ACCEPT_TYPE_ID);
        let reset = type_id_at(RESET_SINGLE_TYPE_ID);
        if let Some(&b) = all.iter().find(|&&b| accept != 0 && rd::<u32>(b + 0x98) == accept) {
            return (b, "selectable (Accept)");
        }
        match all.iter().find(|&&b| rd::<u32>(b + 0x98) != reset) {
            Some(&b) => (b, "selectable"),
            None => (0, "none"),
        }
    }
}

/// Accepts the item the title's way: its selectable's (or tab's) activation
/// `0x232cc00(behaviour, 0x200)` (cursor click, as the message handler does
/// for code 1), and `8` (the pad's accept) if that did nothing.
///
/// # Safety
/// The UI's owner thread, a live item, the calls' bytes matched at install.
unsafe fn accept(base: usize, item: u64) -> (u64, &'static str, u32, u32) {
    // SAFETY: the caller's promise.
    unsafe { accept_with(base, item, 8) }
}

/// As [`accept`] with the first flags given (`0x200` click, `8` accept / double click).
///
/// # Safety
/// As [`accept`].
unsafe fn accept_with(base: usize, item: u64, flags: u32) -> (u64, &'static str, u32, u32) {
    type ActivateFn = unsafe extern "C" fn(u64, u32) -> u32;
    // SAFETY: the caller's promise.
    unsafe {
        let (sel, kind) = selectable_of(base, item);
        if sel == 0 {
            return (0, "none", 0, 0);
        }
        let activate = std::mem::transmute::<usize, ActivateFn>(base + ACTIVATE);
        let first = activate(sel, flags);
        let second = if first == 0 && flags != 8 { activate(sel, 8) } else { 0 };
        (sel, kind, first, second)
    }
}

/// The message we hand to a behaviour's own handler (slot 21): an input
/// message of the type the handler waits for (its `vt[0](msg, &type)` says
/// yes only for `wanted`; every other question, such as "is this a cursor
/// message", gets no), with a direction byte at `+8` (what the adjustable's
/// handler reads). It walks the same path as the pad's message: the item's
/// own handler decides, sends its configured message and activates.
///
/// The analog messages (`AnalogMoveSecondary`, the right stick's scroll of
/// a panel) carry `{dx, dy}` at `+0x10`/`+0x14`, and their handler asks the
/// message's type through `vt[1](msg, &type)`: for them the vtable's slot 1
/// gives `wanted` ([`TYPED_MESSAGE_VTABLE`]).
#[repr(C)]
struct UiMessage {
    vtable: *const usize,
    direction: i8,
    _pad: [u8; 3],
    wanted: u32,
    dx: f32,
    dy: f32,
    _tail: [u8; 0x28],
}

const _: () = assert!(std::mem::offset_of!(UiMessage, direction) == 8);
const _: () = assert!(std::mem::offset_of!(UiMessage, wanted) == 0xc);
const _: () = assert!(std::mem::offset_of!(UiMessage, dx) == 0x10);
const _: () = assert!(std::mem::offset_of!(UiMessage, dy) == 0x14);

unsafe extern "C" fn message_is(this: *const UiMessage, type_id: *const u32) -> u8 {
    // SAFETY: called by the title's handler with our message and a type id.
    unsafe { u8::from(!type_id.is_null() && *type_id == (*this).wanted) }
}

unsafe extern "C" fn message_id(_this: *const UiMessage, out: *mut i32) {
    if !out.is_null() {
        // SAFETY: the handler's out parameter (an int: the id it logs).
        unsafe { *out = 0 };
    }
}

unsafe extern "C" fn message_type(this: *const UiMessage, out: *mut u32) {
    if !out.is_null() {
        // SAFETY: the handler's out parameter (the message's type id).
        unsafe { *out = (*this).wanted };
    }
}

unsafe extern "C" fn message_none() -> u64 {
    0
}

static MESSAGE_VTABLE: LazyLock<[usize; 8]> = LazyLock::new(|| {
    let none = message_none as *const () as usize;
    [message_is as *const () as usize, message_id as *const () as usize, none, none, none, none, none, none]
});

static TYPED_MESSAGE_VTABLE: LazyLock<[usize; 8]> = LazyLock::new(|| {
    let none = message_none as *const () as usize;
    [message_is as *const () as usize, message_type as *const () as usize, none, none, none, none, none, none]
});

/// Hands a message of type `wanted` (direction `dir`) to `behaviour`'s handler
/// (slot 21), if that handler is one we know. `None`: not handed.
///
/// # Safety
/// The UI's owner thread, a live behaviour, the handlers' bytes matched at install.
unsafe fn hand_message(base: usize, behaviour: u64, wanted: u32, dir: i8) -> Option<u32> {
    // SAFETY: the caller's promise.
    unsafe { hand_message_with(base, behaviour, wanted, dir, None) }
}

/// [`hand_message`], or with `analog = Some([dx, dy])` the right stick's
/// `AnalogMoveSecondary` to a `uiScreenSecondaryScrollBehavior` (its handler
/// `0x232d0d0`, accepted only for it and only once its bytes, its vtable's
/// slot 21 and the type id matched at install).
///
/// # Safety
/// As [`hand_message`].
unsafe fn hand_message_with(base: usize, behaviour: u64, wanted: u32, dir: i8, analog: Option<[f32; 2]>) -> Option<u32> {
    let s = SECTIONS.get()?;
    let bytes = if analog.is_some() { SECONDARY_SCROLL_BYTES } else { BEHAVIOUR_BYTES };
    if !heap_object(s, behaviour, bytes) {
        return None;
    }
    // SAFETY: the caller's promise; a behaviour starts with its vtable.
    unsafe {
        let vtable = rd::<u64>(behaviour);
        if !ptr_ok(vtable) {
            return None;
        }
        let handler = rd::<u64>(vtable + 21 * 8) as usize;
        let known = match analog {
            None => HANDLERS.iter().any(|&h| base + h == handler),
            Some(_) => {
                SECONDARY_SCROLL_OK.load(Ordering::Relaxed)
                    && vtable == (base + SECONDARY_SCROLL_VTABLE) as u64
                    && handler == base + SECONDARY_SCROLL_HANDLER
            }
        };
        if !known {
            return None;
        }
        let [dx, dy] = analog.unwrap_or([0.0; 2]);
        let msg = UiMessage {
            vtable: if analog.is_some() { TYPED_MESSAGE_VTABLE.as_ptr() } else { MESSAGE_VTABLE.as_ptr() },
            direction: dir,
            _pad: [0; 3],
            wanted,
            dx,
            dy,
            _tail: [0; 0x28],
        };
        type HandleFn = unsafe extern "C" fn(u64, *const UiMessage) -> u32;
        Some(std::mem::transmute::<usize, HandleFn>(handler)(behaviour, &msg))
    }
}

/// One step on an item's value (left/right) through its adjustable
/// behaviour's own handler. `None`: the item has none we can drive.
///
/// # Safety
/// The UI's owner thread, a live item, the calls' bytes matched at install.
unsafe fn adjust(base: usize, item: u64, dir: i8) -> Option<(u64, u32)> {
    // SAFETY: the caller's promise.
    unsafe {
        let adj = behaviour_of(base, item, ADJ_TYPE_ID);
        if adj == 0 {
            return None;
        }
        type TypeFn = unsafe extern "C" fn(u32, u8, *mut u32);
        let mut wanted = 0u32;
        std::mem::transmute::<usize, TypeFn>(base + ADJ_MESSAGE_TYPE)(rd::<u32>(adj + 0x90), rd::<u8>(adj + 0x94), &mut wanted);
        hand_message(base, adj, wanted, dir).map(|r| (adj, r))
    }
}

/// The real rects of an item's controls: its descendants (up to 4 deep),
/// visible, inside the row: the arrows = the two rightmost small ones in the
/// row's right third; the bar = the widest flat one between the middle and
/// the arrows.
///
/// # Safety
/// The UI's owner thread, a live item, the calls' bytes matched at install.
unsafe fn controls_of(base: usize, item: &Item) -> (Option<[f32; 4]>, Option<[f32; 4]>, Option<[f32; 4]>) {
    let row = item.rect;
    let mut rects: Vec<[f32; 4]> = Vec::new();
    let mut level = vec![item.widget];
    for _ in 0..4 {
        let mut next = Vec::new();
        for &w in &level {
            for c in child_widgets(w, 64) {
                next.push(c);
                if widget_visible(c) {
                    // SAFETY: the caller's promise; a widget (class test).
                    let r = unsafe { widget_rect(base, c) };
                    if rect_ok(&r) && r[0] >= row[0] - 1.0 && r[0] + r[2] <= row[0] + row[2] + 1.0 {
                        rects.push(r);
                    }
                }
            }
        }
        level = next;
    }
    let right_third = row[0] + row[2] * (2.0 / 3.0);
    let mut small: Vec<[f32; 4]> = rects
        .iter()
        .copied()
        .filter(|r| r[0] >= right_third && r[2] <= 0.1 * row[2] && r[3] <= row[3])
        .collect();
    small.sort_by(|a, b| a[0].total_cmp(&b[0]));
    small.dedup_by(|a, b| (a[0] - b[0]).abs() < 1.0);
    let (left, right) = if small.len() >= 2 {
        (Some(small[small.len() - 2]), Some(small[small.len() - 1]))
    } else {
        (None, None)
    };
    let arrows_x = left.map_or(row[0] + row[2], |l| l[0]);
    let bar = rects
        .iter()
        .copied()
        .filter(|r| r[0] >= row[0] + 0.4 * row[2] && r[0] + r[2] <= arrows_x + 1.0 && r[3] < 0.5 * row[3] && r[2] > 0.1 * row[2])
        .max_by(|a, b| a[2].total_cmp(&b[2]));
    (left, right, bar)
}

static HOVER_SETS: AtomicU64 = AtomicU64::new(0);
static CLICK_PENDING: AtomicBool = AtomicBool::new(false);
/// The left button is down (a drag on a bar follows it).
static BUTTON_HELD: AtomicBool = AtomicBool::new(false);
static CLICK_POS_X: AtomicU32 = AtomicU32::new(0);
static CLICK_POS_Y: AtomicU32 = AtomicU32::new(0);
/// A right click to look at (the window's thread writes, the look takes it).
static RCLICK_PENDING: AtomicBool = AtomicBool::new(false);
static RCLICK_POS_X: AtomicU32 = AtomicU32::new(0);
static RCLICK_POS_Y: AtomicU32 = AtomicU32::new(0);
static ACCEPTED: AtomicU64 = AtomicU64::new(0);
static VALUE_CHANGES: AtomicU64 = AtomicU64::new(0);
/// Live tab selectables (noted by their event handler; the dumps log their rects).
static TAB_LIVE: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];

unsafe extern "C" fn on_tab(id: u32, this: u64) {
    if id == 0 {
        for cell in &TAB_LIVE {
            let _ = cell.compare_exchange(this, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
        return;
    }
    if TAB_LIVE.iter().any(|c| c.load(Ordering::Relaxed) == this) {
        return;
    }
    for cell in &TAB_LIVE {
        if cell.compare_exchange(0, this, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return;
        }
    }
}

/// The tab under `p` (UI coordinates): (tab selectable, its widget, rect).
fn tab_at(base: usize, tabs: &[(u64, u64)], p: [f32; 2]) -> Option<(u64, u64, [f32; 4])> {
    for &(t, w) in tabs {
        if !is_behaviour(base, t, TAB_VTABLE, BEHAVIOUR_BYTES) || !widget_visible(w) {
            continue;
        }
        // SAFETY: the owner thread (callers), a validated widget.
        let rect = unsafe { widget_rect(base, w) };
        if contains(&rect, p) {
            return Some((t, w, rect));
        }
    }
    None
}

/// The tab control under `top` (walking the widget tree as [`scan_tabs`]):
/// (behaviour, widget).
///
/// # Safety
/// As [`scan_tabs`].
unsafe fn scan_control(base: usize, top: u64) -> Option<(u64, u64)> {
    let mut stack = std::collections::VecDeque::from([(top, 0usize)]);
    let mut seen = 0usize;
    while let Some((w, depth)) = stack.pop_front() {
        seen += 1;
        if seen > 40_000 {
            break;
        }
        // Only widgets by the title's class test get here or into the stack.
        if !is_widget(w) {
            continue;
        }
        // SAFETY: the caller's promise; a widget, its list read with checks.
        let c = unsafe { behaviour_of(base, w, CONTROL_TYPE_ID) };
        if c != 0 && is_behaviour(base, c, CONTROL_VTABLE, CONTROL_BYTES) && widget_visible(w) {
            return Some((c, w));
        }
        if depth >= 24 {
            continue;
        }
        stack.extend(child_widgets(w, 512).into_iter().map(|c| (c, depth + 1)));
    }
    None
}

/// The tab headers of a control's widget: the first level below it (up to 6
/// deep) with exactly `count` visible widgets with a rect, in x order [I: the
/// headers are not tied to the index in the data read so far].
///
/// # Safety
/// As [`scan_tabs`].
unsafe fn tab_headers(base: usize, control_widget: u64, count: usize) -> Vec<u64> {
    let mut level = vec![control_widget];
    for _ in 0..6 {
        let mut next = Vec::new();
        for &w in &level {
            next.extend(child_widgets(w, 256));
        }
        let mut shown: Vec<(f32, u64)> = next
            .iter()
            .filter(|&&w| widget_visible(w))
            // SAFETY: as above.
            .map(|&w| (unsafe { widget_rect(base, w) }, w))
            .filter(|(r, _)| rect_ok(r))
            .map(|(r, w)| (r[0], w))
            .collect();
        if count > 1 && shown.len() == count {
            shown.sort_by(|a, b| a.0.total_cmp(&b.0));
            return shown.into_iter().map(|(_, w)| w).collect();
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    Vec::new()
}

/// The tab selectables under the screen's top widget, found by walking the
/// widget tree (children: count `+0x16c`, array `+0x170`, as `0x2a2c660`
/// walks them) and asking each widget for a tab selectable (`0x0c80c30` by
/// the tab's type id): (behaviour, widget).
///
/// # Safety
/// The UI's owner thread, a live widget, the calls' bytes matched at install.
unsafe fn scan_tabs(base: usize, top: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![(top, 0usize)];
    let mut seen = 0usize;
    while let Some((w, depth)) = stack.pop() {
        seen += 1;
        if seen > 4000 {
            break;
        }
        if !is_widget(w) {
            continue;
        }
        // SAFETY: the caller's promise; a widget, its list read with checks.
        let t = unsafe { behaviour_of(base, w, TAB_TYPE_ID) };
        if t != 0 && is_behaviour(base, t, TAB_VTABLE, BEHAVIOUR_BYTES) {
            out.push((t, w));
        }
        if depth >= 24 {
            continue;
        }
        stack.extend(child_widgets(w, 512).into_iter().map(|c| (c, depth + 1)));
    }
    out
}

/// A `rage__fwuiTabHeaderControl` (the Settings' tab bar): a widget by the
/// class test, of the header's class by its IsA, 0x350 bytes readable.
fn is_tab_header(w: u64) -> bool {
    is_widget(w) && class_is(w, type_id_at(TAB_HEADER_TYPE_ID), HEADER_BYTES)
}

/// The visible tab header under `top` (breadth first, as [`scan_control`]).
fn scan_tab_header(top: u64) -> Option<u64> {
    let mut queue = VecDeque::from([(top, 0usize)]);
    let mut seen = 0usize;
    while let Some((w, depth)) = queue.pop_front() {
        seen += 1;
        if seen > 40_000 {
            break;
        }
        if !is_widget(w) {
            continue;
        }
        if is_tab_header(w) && widget_visible(w) {
            return Some(w);
        }
        if depth < 24 {
            queue.extend(child_widgets(w, 512).into_iter().map(|c| (c, depth + 1)));
        }
    }
    None
}

/// The header's tabs as the title indexes them (`0x2a2f040`, `0x2a2ea40`):
/// the children of the container `[[header + 0x310] + 8]`, index = position
/// in that array; only visible `rage__fwuiTabItemControl`s with a rect are
/// returned, with (index, widget, rect).
///
/// # Safety
/// The UI's owner thread, the rect call's bytes matched at install.
unsafe fn tab_header_items(base: usize, header: u64) -> Vec<(i32, u64, [f32; 4])> {
    let Some(s) = SECTIONS.get() else {
        return Vec::new();
    };
    if !is_tab_header(header) {
        return Vec::new();
    }
    let item_type = type_id_at(TAB_ITEM_TYPE_ID);
    // SAFETY: checked reads.
    unsafe {
        let container = tab_header_container(header);
        if container == 0 {
            return Vec::new();
        }
        let n = rd::<i32>(container + 0x16c).clamp(0, 64) as u64;
        let list = rd::<u64>(container + 0x170);
        if n == 0 || !heap_object(s, list, n * 8) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..n {
            let t = rd::<u64>(list + i * 8);
            if !widget_visible(t) || !class_is(t, item_type, WIDGET_BYTES) {
                continue;
            }
            let r = widget_rect(base, t);
            if rect_ok(&r) {
                out.push((i as i32, t, r));
            }
        }
        out
    }
}

/// Where a click on the tab bar lands: a tab (its index), or the bar's
/// left / right arrow zone (the visible siblings of the header in its parent,
/// `ICON_left`/`PAN_ClickableLeft` and the right ones, to its left or right
/// on the same row).
enum TabHit {
    Tab(i32),
    Prev,
    Next,
}

/// # Safety
/// As [`tab_header_items`].
unsafe fn tab_header_hit(base: usize, header: u64, p: [f32; 2]) -> Option<TabHit> {
    // SAFETY: the caller's promise.
    let items = unsafe { tab_header_items(base, header) };
    if let Some(&(i, _, _)) = items.iter().find(|(_, _, r)| contains(r, p)) {
        return Some(TabHit::Tab(i));
    }
    // SAFETY: as above.
    let bar = unsafe { widget_rect(base, header) };
    if !rect_ok(&bar) {
        return None;
    }
    // The arrows beside the bar (the Settings: siblings of the header) or
    // beside the tabs' container inside it (the map's `header_tab_group`:
    // `ICON_Left`/`PAN_ClickableLeft` and the right ones are siblings of
    // `STACK_TabGroups` in `GRD_TabGroup`).
    // SAFETY: checked reads.
    let container = unsafe { tab_header_container(header) };
    // SAFETY: as above.
    let tabs_rect = if container != 0 { unsafe { widget_rect(base, container) } } else { [f32::NAN; 4] };
    // SAFETY: a checked read.
    let parent = unsafe { rd::<u64>(header + WIDGET_PARENT) };
    let mut levels = vec![(header, parent, bar)];
    if container != 0 && rect_ok(&tabs_rect) {
        // SAFETY: a checked read.
        levels.push((container, unsafe { rd::<u64>(container + WIDGET_PARENT) }, tabs_rect));
    }
    for (own, parent, bar) in levels {
        for sib in child_widgets(parent, 16) {
            if sib == own || !widget_visible(sib) {
                continue;
            }
            // SAFETY: as above.
            let r = unsafe { widget_rect(base, sib) };
            let same_row = rect_ok(&r) && r[1] < bar[1] + bar[3] && r[1] + r[3] > bar[1];
            if same_row && contains(&r, p) {
                if r[0] + r[2] <= bar[0] + 1.0 {
                    return Some(TabHit::Prev);
                }
                if r[0] >= bar[0] + bar[2] - 1.0 {
                    return Some(TabHit::Next);
                }
            }
        }
    }
    None
}

/// The widget holding the header's tabs (`[[header + 0x310] + 8]`, as
/// `0x2a2c040` reads it), or 0.
///
/// # Safety
/// The UI's owner thread.
unsafe fn tab_header_container(header: u64) -> u64 {
    let Some(s) = SECTIONS.get() else {
        return 0;
    };
    if !is_tab_header(header) {
        return 0;
    }
    // SAFETY: checked reads of a header by its class.
    unsafe {
        let holder = rd::<u64>(header + HEADER_ITEMS);
        if !heap_object(s, holder, 0x10) {
            return 0;
        }
        let container = rd::<u64>(holder + 8);
        if is_widget(container) { container } else { 0 }
    }
}

static TAB_SELECTS: AtomicU64 = AtomicU64::new(0);

/// Selects a tab of the header the title's way (`0x2a2eb70(header, index,
/// forward)`; prev/next: the index from `0x2a2ead0`/`0x2a2ea40` first, as the
/// LB/RB handler). Nothing while a change runs (`+0x34d` = 2) or on the
/// current tab. (from, to, done).
///
/// # Safety
/// The UI's owner thread, the calls' bytes matched at install.
unsafe fn tab_header_select(base: usize, header: u64, hit: &TabHit) -> (i32, i32, bool) {
    if !is_tab_header(header) {
        return (-1, -1, false);
    }
    type IndexFn = unsafe extern "C" fn(u64) -> i32;
    type SelectFn = unsafe extern "C" fn(u64, i32, u8);
    // SAFETY: the caller's promise; a header by its class (0x350 bytes readable).
    unsafe {
        let from = rd::<i32>(header + HEADER_INDEX);
        if rd::<u8>(header + HEADER_CHANGING) == 2 {
            return (from, from, false);
        }
        let to = match *hit {
            TabHit::Tab(i) => i,
            TabHit::Prev => std::mem::transmute::<usize, IndexFn>(base + TAB_PREV_VISIBLE)(header),
            TabHit::Next => std::mem::transmute::<usize, IndexFn>(base + TAB_NEXT_VISIBLE)(header),
        };
        if to < 0 || to == from {
            return (from, to, false);
        }
        let forward = match *hit {
            TabHit::Tab(i) => i > from,
            TabHit::Prev => false,
            TabHit::Next => true,
        };
        // The pad's way first: `ItemNavigatePage` to the bar's own input
        // object, one step now, the rest one per frame ([`tab_page_frame`]).
        let step = tab_page_step(base, header, if forward { 1 } else { -1 });
        match step {
            Some(2) => {
                TAB_SELECTS.fetch_add(1, Ordering::Relaxed);
                let now_index = rd::<i32>(header + HEADER_INDEX);
                *lock(&TAB_PAGE_PENDING) = (now_index != to).then(|| (header, to, now_us(), 1));
                tab_page_log(header, from, to, now_index, 1, step, "first step");
                (from, to, true)
            }
            Some(r) => {
                // The bar's object refused (off, or the bar disabled): nothing
                // forced past the title's own refusal.
                tab_page_log(header, from, to, from, 1, Some(r), "refused by the bar's input object: no change");
                (from, to, false)
            }
            None => {
                // No input object of build 1.0.2.1 at +0x1d8: the header's select.
                std::mem::transmute::<usize, SelectFn>(base + TAB_SELECT)(header, to, u8::from(forward));
                TAB_SELECTS.fetch_add(1, Ordering::Relaxed);
                tab_page_log(header, from, to, rd::<i32>(header + HEADER_INDEX), 0, None, "no input object: 0x2a2eb70(header, index) directly");
                (from, to, true)
            }
        }
    }
}

/// The tab bar's input objects can be driven (bytes of 1.0.2.1 checked at install).
static TAB_PAGE_OK: AtomicBool = AtomicBool::new(false);
/// A click several tabs away: (header, target index, since, steps sent).
static TAB_PAGE_PENDING: Mutex<Option<(u64, i32, u64, u32)>> = Mutex::new(None);
const TAB_PAGE_WAIT_US: u64 = 2_000_000;

/// `rage__fwuiInputMessageItemNavigatePage` as the bar's handler reads it:
/// slot 0 IsA (yes for the type the object waits for), slot 2 its type
/// (`ItemNavigate`), the step at `+0x10` (i8 x, `+0x11` y). `+0x08..+0x10`
/// stay 0 (other message kinds' fields the handler tests first).
#[repr(C)]
struct NavPageMessage {
    vtable: *const usize,
    zero: [u8; 8],
    dx: i8,
    dy: i8,
    pad: [u8; 6],
    wanted: u32,
    nav_type: u32,
}

unsafe extern "C" fn nav_page_is(this: *const NavPageMessage, type_id: *const u32) -> u8 {
    // SAFETY: called by the title's handler with our message and a type id.
    unsafe { u8::from(!type_id.is_null() && *type_id == (*this).wanted) }
}

unsafe extern "C" fn nav_page_id(this: *const NavPageMessage, out: *mut u32) -> *mut u32 {
    if !out.is_null() {
        // SAFETY: the caller's out parameter (a type id).
        unsafe { *out = (*this).wanted };
    }
    out
}

unsafe extern "C" fn nav_page_type(this: *const NavPageMessage, out: *mut u32) -> *mut u32 {
    if !out.is_null() {
        // SAFETY: the caller's out parameter (a type id).
        unsafe { *out = (*this).nav_type };
    }
    out
}

static NAV_PAGE_VTABLE: LazyLock<[usize; 8]> = LazyLock::new(|| {
    let none = message_none as *const () as usize;
    [
        nav_page_is as *const () as usize,
        nav_page_id as *const () as usize,
        nav_page_type as *const () as usize,
        none,
        none,
        none,
        none,
        none,
    ]
});

/// One LB/RB step (`dx` = -1 / +1) through the bar's own input object
/// (header `+0x1d8`, vtable `0x6314fe0`, slot 21 `0x2a26ce0`). `None`: no
/// such object (or its bytes not 1.0.2.1's); else the handler's result
/// (2 = taken, the header changes tab and the page follows).
///
/// # Safety
/// The UI's owner thread, a header by its class.
unsafe fn tab_page_step(base: usize, header: u64, dx: i8) -> Option<u32> {
    if !TAB_PAGE_OK.load(Ordering::Relaxed) || !is_tab_header(header) {
        return None;
    }
    let obj = header + TAB_INPUT_OFFSET;
    // SAFETY: inside the header (0x350 bytes, class-checked); the vtable's
    // slot 21 read only once the vtable is the one checked at install.
    unsafe {
        if rd::<u64>(obj) != (base + TAB_INPUT_VTABLE) as u64 || rd::<u64>((base + TAB_INPUT_VTABLE + 21 * 8) as u64) != (base + TAB_INPUT_HANDLER) as u64 {
            return None;
        }
        let msg = NavPageMessage {
            vtable: NAV_PAGE_VTABLE.as_ptr(),
            zero: [0; 8],
            dx,
            dy: 0,
            pad: [0; 6],
            wanted: rd::<u32>(obj + TAB_INPUT_WANTS),
            nav_type: type_id_at(NAV_MESSAGE_TYPE_ID),
        };
        type HandleFn = unsafe extern "C" fn(u64, *const NavPageMessage) -> u32;
        Some(std::mem::transmute::<usize, HandleFn>(base + TAB_INPUT_HANDLER)(obj, &msg))
    }
}

fn tab_page_log(header: u64, from: i32, to: i32, now: i32, steps: u32, result: Option<u32>, what: &str) {
    static LINES: AtomicU32 = AtomicU32::new(0);
    if LINES.fetch_add(1, Ordering::Relaxed) < 80 {
        tracing::info!(
            header = format_args!("{header:#x}"),
            input_object = format_args!("{:#x}", header + TAB_INPUT_OFFSET),
            from,
            to,
            index_now = now,
            steps,
            handled = ?result,
            what,
            "menu pointer: tab click: ItemNavigatePage to the bar's own input object (slot 21 0x2a26ce0), as LB/RB"
        );
    }
}

/// A tab click several tabs away: one more step per frame once the last
/// change ended (`+0x34d` not 2), until the target or 2 s.
///
/// # Safety
/// The UI's owner thread, every call's bytes matched at install.
unsafe fn tab_page_frame(base: usize) {
    let Some((header, to, since, steps)) = *lock(&TAB_PAGE_PENDING) else {
        return;
    };
    if !is_tab_header(header) || now_us().saturating_sub(since) > TAB_PAGE_WAIT_US || steps >= 16 {
        *lock(&TAB_PAGE_PENDING) = None;
        tab_page_log(header, -1, to, -1, steps, None, "dropped: the bar is gone or 2 s passed");
        return;
    }
    // SAFETY: a header by its class (0x350 bytes readable).
    let (now_index, changing) = unsafe { (rd::<i32>(header + HEADER_INDEX), rd::<u8>(header + HEADER_CHANGING)) };
    if now_index == to {
        *lock(&TAB_PAGE_PENDING) = None;
        tab_page_log(header, -1, to, now_index, steps, Some(2), "target reached");
        return;
    }
    if changing == 2 {
        return;
    }
    // SAFETY: the caller's promise.
    let result = unsafe { tab_page_step(base, header, if to > now_index { 1 } else { -1 }) };
    if result == Some(2) {
        *lock(&TAB_PAGE_PENDING) = Some((header, to, since, steps + 1));
    } else {
        *lock(&TAB_PAGE_PENDING) = None;
        tab_page_log(header, -1, to, now_index, steps + 1, result, "next step refused: stopped");
    }
}

static FRAME_UPDATES: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_US: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_THREAD: AtomicU32 = AtomicU32::new(0);
static FRAME_DRAIN_AFTER: AtomicUsize = AtomicUsize::new(0);
static NAV_SAME_THREAD: AtomicU64 = AtomicU64::new(0);
static NAV_OTHER_THREAD: AtomicU64 = AtomicU64::new(0);
static FRAME_THREADS: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

/// The UI's per-frame update ran in the last half second.
fn frame_live() -> bool {
    let last = LAST_FRAME_US.load(Ordering::Relaxed);
    last != 0 && now_us().saturating_sub(last) < 500_000
}

/// Before `call 0x31f670` in `0x31f560`: its return goes through our stub.
unsafe extern "C" fn drain_before(regs: *mut callhook::Regs) {
    let after = FRAME_DRAIN_AFTER.load(Ordering::Relaxed);
    if after == 0 {
        return;
    }
    // SAFETY: `callhook`'s saved registers and stack return slot.
    let regs = unsafe { &mut *regs };
    DRAIN_CALLS.with(|c| c.borrow_mut().push(regs.ret));
    regs.ret = after as u64;
}

/// `0x31f670` returned inside `0x31f560`: the UI's owner thread, its data
/// store locked, its message queue drained. The cursor update runs here.
unsafe extern "C" fn drain_after(_rax: u64, slot: *mut u64) {
    let Some(ret) = DRAIN_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the stub's return-address slot on the stack.
    unsafe { *slot = ret };
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the UI's per-frame update, after its queue drain.
        unsafe { frame_update(base) };
    });
}

/// # Safety
/// From [`drain_after`] only.
unsafe fn frame_update(base: usize) {
    let _timed = crate::memcheck::timed(crate::memcheck::Hook::MenuPointer);
    let now = now_us();
    FRAME_UPDATES.fetch_add(1, Ordering::Relaxed);
    LAST_FRAME_US.store(now, Ordering::Relaxed);
    // SAFETY: a plain thread query.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    LAST_FRAME_THREAD.store(thread, Ordering::Relaxed);
    for cell in &FRAME_THREADS {
        let v = cell.load(Ordering::Relaxed);
        if v == thread {
            break;
        }
        if v == 0 && cell.compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            // SAFETY: a global pointer of the image; the owner object's `+8`.
            let (owner_obj, owner) = unsafe {
                let obj = ((base + UI_OWNER) as *const u64).read_unaligned();
                (obj, if ptr_ok(obj) { rd::<u64>(obj + 8) } else { 0 })
            };
            tracing::info!(
                thread,
                owner_obj = format_args!("{owner_obj:#x}"),
                owner = format_args!("{owner:#x}"),
                frame = larp_gpu::frame::current(),
                "menu pointer: the UI's per-frame update (0x31f560, after its queue drain) runs on this thread"
            );
            break;
        }
    }
    if IN_TICK.with(Cell::get) {
        return;
    }
    let mut st = match STATE.try_lock() {
        Ok(st) => st,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            BUSY.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    // The screens on now: the roots of the navs the title made (and, with
    // the world map open, the map screen's own, found from its tree).
    let mut roots_seen: Vec<u64> = Vec::new();
    if map_on() {
        // SAFETY: the UI's owner thread with its store locked.
        roots_seen = unsafe { map_frame(base) };
        if menu_on() {
            // SAFETY: as above.
            unsafe { map_index_frame(base, &mut st) };
        }
    } else if lock(&MAP_UI).at_us != 0 {
        *lock(&MAP_UI) = MapUi {
            header: [f32::NAN; 4],
            side: Vec::new(),
            at_us: 0,
        };
        map_index_forget();
    }
    for cell in &LIVE {
        let nav = cell.load(Ordering::Acquire);
        if nav == 0 {
            continue;
        }
        if let Some(root) = root_of(base, nav)
            && !roots_seen.contains(&root)
        {
            roots_seen.push(root);
        }
    }
    IN_TICK.with(|c| c.set(true));
    FROM_FRAME.with(|c| c.set(true));
    if menu_on() {
        // SAFETY: the UI's owner thread with its store locked.
        unsafe { tab_page_frame(base) };
        // SAFETY: as above.
        unsafe { tab_bar_frame(base, &roots_seen) };
    }
    for root in roots_seen {
        // SAFETY: the UI's owner thread with its store locked; every call's bytes matched at install.
        unsafe { tick(base, &mut st, root, thread) };
    }
    FROM_FRAME.with(|c| c.set(false));
    IN_TICK.with(|c| c.set(false));
    drop(st);
    summary();
}

/// The threads looks ran on (the first few are logged once each).
static TICK_THREADS: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];
static TICK_THREADS_WINDOW: AtomicU64 = AtomicU64::new(0);
static FOCUS_TICKS: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static DIMS: AtomicU64 = AtomicU64::new(0);
static LAST_SUMMARY_FRAME: AtomicU64 = AtomicU64::new(0);

fn note_tick_thread(thread: u32) {
    for (i, cell) in TICK_THREADS.iter().enumerate() {
        let v = cell.load(Ordering::Relaxed);
        if v == thread {
            TICK_THREADS_WINDOW.fetch_or(1 << i, Ordering::Relaxed);
            return;
        }
        if v == 0 && cell.compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            TICK_THREADS_WINDOW.fetch_or(1 << i, Ordering::Relaxed);
            tracing::info!(thread, "menu pointer: a look at the menu ran on this thread (the navigation's own call)");
            return;
        }
    }
}

fn summary() {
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
    let ticks = TICKS.swap(0, Ordering::Relaxed);
    let frame = larp_gpu::frame::current();
    let frames = frame.saturating_sub(LAST_SUMMARY_FRAME.swap(frame, Ordering::Relaxed));
    let calls: Vec<String> = NAV_SLOTS
        .iter()
        .zip(SLOT_CALLS.iter())
        .map(|(&(slot, _), c)| format!("{slot}={}", c.swap(0, Ordering::Relaxed)))
        .collect();
    let live = LIVE
        .iter()
        .zip(LIVE_SEEN.iter())
        .filter(|(c, s)| c.load(Ordering::Relaxed) != 0 && now.saturating_sub(s.load(Ordering::Relaxed)) <= LIVE_FRESH_US)
        .count();
    let window = TICK_THREADS_WINDOW.swap(0, Ordering::Relaxed);
    let threads: Vec<String> = (0..8)
        .filter(|i| window & (1 << i) != 0)
        .map(|i| TICK_THREADS[i].load(Ordering::Relaxed).to_string())
        .collect();
    if ticks == 0 && !menu_shown() {
        return;
    }
    tracing::info!(
        frame,
        frames,
        mode = ?*MODE,
        menu_on = menu_on(),
        ticks,
        focus_ticks = FOCUS_TICKS.swap(0, Ordering::Relaxed),
        tick_threads = %threads.join(","),
        busy_skips = BUSY.swap(0, Ordering::Relaxed),
        slot_calls = %calls.join(" "),
        live_navs = live,
        frame_updates = FRAME_UPDATES.swap(0, Ordering::Relaxed),
        frame_thread = LAST_FRAME_THREAD.load(Ordering::Relaxed),
        nav_events_on_frame_thread = NAV_SAME_THREAD.swap(0, Ordering::Relaxed),
        nav_events_on_other_threads = NAV_OTHER_THREAD.swap(0, Ordering::Relaxed),
        hover_sets = HOVER_SETS.swap(0, Ordering::Relaxed),
        skipped_by_class = CLASS_SKIPS.swap(0, Ordering::Relaxed),
        unreadable_reads = UNREADABLE.swap(0, Ordering::Relaxed),
        not_widgets = NOT_WIDGET.swap(0, Ordering::Relaxed),
        bad_behaviour_lists = BAD_BEHAVIOURS.swap(0, Ordering::Relaxed),
        tab_bar_selects = TAB_SELECTS.swap(0, Ordering::Relaxed),
        native_focus = NATIVE_FOCUS.swap(0, Ordering::Relaxed),
        native_refused = NATIVE_REFUSED.swap(0, Ordering::Relaxed),
        cross_refused_before_drop = CROSS_REFUSED_EARLY.swap(0, Ordering::Relaxed),
        cross_focus_given_back = CROSS_GIVEN_BACK.swap(0, Ordering::Relaxed),
        cross_other_context_skipped = CROSS_NOT_SAME_CONTEXT.swap(0, Ordering::Relaxed),
        wheel_panel_scrolls = WHEEL_PANEL_SCROLLS.swap(0, Ordering::Relaxed),
        branch_drops = BRANCH_DROPS.swap(0, Ordering::Relaxed),
        hover_latency_ms = %{
            let (p50, p95, n) = take_latency();
            format!("p50={p50} p95={p95} n={n}")
        },
        highlight_off = DIMS.swap(0, Ordering::Relaxed),
        accepted = ACCEPTED.swap(0, Ordering::Relaxed),
        value_changes = VALUE_CHANGES.swap(0, Ordering::Relaxed),
        clicks_outside = OUTSIDE.swap(0, Ordering::Relaxed),
        right_clicks_back_pending = BACKS.swap(0, Ordering::Relaxed),
        wheel_steps = WHEELS.swap(0, Ordering::Relaxed),
        wheel_list_steps = WHEEL_LIST_STEPS.swap(0, Ordering::Relaxed),
        wheel_list_ends = WHEEL_LIST_ENDS.swap(0, Ordering::Relaxed),
        wheel_content_scrolls = WHEEL_CONTENT_SCROLLS.swap(0, Ordering::Relaxed),
        "menu pointer: the last ~5 s"
    );
    let (map_tabs, map_side) = (MAP_TAB_CLICKS.swap(0, Ordering::Relaxed), MAP_SIDE_FOCUS.swap(0, Ordering::Relaxed));
    if map_on() || map_tabs != 0 || map_side != 0 {
        let ui = lock(&MAP_UI);
        tracing::info!(
            map_on = map_on(),
            tab_bar = ?ui.header,
            side_rects = ui.side.len(),
            tab_clicks = map_tabs,
            side_focus_moves = map_side,
            drill_ins = DRILLS.swap(0, Ordering::Relaxed),
            tab_bar_known = format_args!("{:#x}", lock(&TAB_BAR).0),
            "menu pointer: map: the last ~5 s (tab bar and side-bar rects as shares of the window)"
        );
    }
}

/// Live `uiScreenHotkeyBehavior`s (the tabs' LB/RB are candidates), noted
/// by their event handler; logged with their widget's rect in the dumps.
static HOT_LIVE: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static HOT_SEEN: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];

unsafe extern "C" fn on_hotkey(id: u32, this: u64) {
    let now = now_us();
    if id == 0 {
        for cell in &HOT_LIVE {
            let _ = cell.compare_exchange(this, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
        return;
    }
    let mut free = None;
    for (i, cell) in HOT_LIVE.iter().enumerate() {
        let v = cell.load(Ordering::Relaxed);
        if v == this {
            HOT_SEEN[i].store(now, Ordering::Relaxed);
            return;
        }
        if free.is_none() && (v == 0 || now.saturating_sub(HOT_SEEN[i].load(Ordering::Relaxed)) > 3_000_000) {
            free = Some(i);
        }
    }
    if let Some(i) = free {
        HOT_SEEN[i].store(now, Ordering::Relaxed);
        HOT_LIVE[i].store(this, Ordering::Release);
    }
}

/// # Safety
/// Inside a call of the title on a screen, the calls' bytes matched at install.
unsafe fn log_hotkeys(base: usize, canvas: &[f32; 4]) {
    let now = now_us();
    for (cell, seen) in HOT_LIVE.iter().zip(HOT_SEEN.iter()) {
        let h = cell.load(Ordering::Acquire);
        if h == 0 || now.saturating_sub(seen.load(Ordering::Relaxed)) > 3_000_000 {
            continue;
        }
        if !is_behaviour(base, h, HOTKEY_VTABLE, HOTKEY_BYTES) {
            continue;
        }
        let Some(widget) = nav_widget(h) else {
            continue;
        };
        // SAFETY: the caller's promise; a validated widget.
        let rect = unsafe { widget_rect(base, widget) };
        // SAFETY: inside the behaviour (0xa8 bytes).
        let raw: Vec<String> = (0x38..0xa8).step_by(4).map(|o| format!("{:08x}", unsafe { rd::<u32>(h + o) })).collect();
        tracing::info!(
            hotkey = format_args!("{h:#x}"),
            widget = format_args!("{widget:#x}"),
            visible = widget_visible(widget),
            rect = ?rect,
            canvas = ?canvas,
            fields_38_a8 = %raw.join(" "),
            "menu pointer: hotkey behaviour on screen (tabs: LB/RB candidates)"
        );
    }
}

fn remember(nav: u64, now: u64) {
    let mut free = None;
    for (i, cell) in LIVE.iter().enumerate() {
        let v = cell.load(Ordering::Relaxed);
        if v == nav {
            LIVE_SEEN[i].store(now, Ordering::Relaxed);
            return;
        }
        if free.is_none() && (v == 0 || now.saturating_sub(LIVE_SEEN[i].load(Ordering::Relaxed)) > 10 * LIVE_FRESH_US) {
            free = Some(i);
        }
    }
    if let Some(i) = free {
        LIVE_SEEN[i].store(now, Ordering::Relaxed);
        LIVE[i].store(nav, Ordering::Release);
    }
}

fn forget(nav: u64) {
    for cell in &LIVE {
        let _ = cell.compare_exchange(nav, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// From the thunks: `id` = index in [`NAV_SLOTS`], `this` = the nav. On
/// whatever thread the title runs that navigation's call: the look at its
/// screen runs there, one at a time (`STATE` taken with `try_lock`; busy =
/// skipped, the next call looks).
unsafe extern "C" fn on_nav(id: u32, this: u64) {
    let Some(&(slot, _)) = NAV_SLOTS.get(id as usize) else {
        return;
    };
    SLOT_CALLS[id as usize].fetch_add(1, Ordering::Relaxed);
    if slot as u32 == SLOT_DTOR {
        forget(this);
        return;
    }
    let now = now_us();
    remember(this, now);
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || IN_TICK.with(Cell::get) {
        return;
    }
    if frame_live() {
        // The measurement: is the navigation's event handler on the UI's frame thread?
        if slot == 8 {
            // SAFETY: a plain thread query.
            let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
            if thread == LAST_FRAME_THREAD.load(Ordering::Relaxed) {
                NAV_SAME_THREAD.fetch_add(1, Ordering::Relaxed);
            } else {
                NAV_OTHER_THREAD.fetch_add(1, Ordering::Relaxed);
            }
        }
        return;
    }
    // Cheap global gate first (any root), then the per-root one in `tick`.
    if now.saturating_sub(LAST_TICK_US.load(Ordering::Relaxed)) < TICK_EVERY_US / 4 {
        return;
    }
    let Some(root) = root_of(base, this) else {
        return;
    };
    let mut st = match STATE.try_lock() {
        Ok(st) => st,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            BUSY.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    LAST_TICK_US.store(now, Ordering::Relaxed);
    // SAFETY: a plain thread query.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    IN_TICK.with(|c| c.set(true));
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: inside the title's call on `root`'s tree; every call's
        // bytes matched at install.
        unsafe { tick(base, &mut st, root, thread) };
    }));
    drop(st);
    IN_TICK.with(|c| c.set(false));
    summary();
}

// ---------------------------------------------------------------------------
// The mouse (the window's thread). No input is simulated: the window's thread
// only notes where the mouse is and what it asked for; the looks (inside the
// title's own calls of the screen's navigation) do it with the title's
// functions.
// ---------------------------------------------------------------------------

/// A screen as the last look saw it.
#[derive(Clone)]
struct CacheRoot {
    root: u64,
    focused: u64,
    at_us: u64,
    /// When this screen came into the cache with the focus (its focus gain).
    since_us: u64,
}

static CACHE: Mutex<Vec<CacheRoot>> = Mutex::new(Vec::new());
/// Bumped when a look sees another focused item or another screen.
static CACHE_GEN: AtomicU64 = AtomicU64::new(0);
const CACHE_FRESH_US: u64 = 3_000_000;
/// The item the mouse is on (0: none) and since when (the hover's latency).
static GOAL: AtomicU64 = AtomicU64::new(0);
/// The mouse is on no item (the highlight goes off at the next look).
static OFF_ITEMS: AtomicBool = AtomicBool::new(false);
/// Wheel notches not yet applied (+ up, - down).
static WHEEL_STEPS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// A focus change within this long of ours is ours (not the keys').
const STEP_WAIT_US: u64 = 300_000;
/// The hover's latency (mouse onto an item -> a look sees the focus there), ms.
static LATENCY: Mutex<VecDeque<u32>> = Mutex::new(VecDeque::new());
static NATIVE_FOCUS: AtomicU64 = AtomicU64::new(0);
static NATIVE_REFUSED: AtomicU64 = AtomicU64::new(0);
static BRANCH_DROPS: AtomicU64 = AtomicU64::new(0);

fn note_latency(us: u64) {
    let mut l = lock(&LATENCY);
    if l.len() >= 256 {
        l.pop_front();
    }
    l.push_back((us / 1000).min(u64::from(u32::MAX)) as u32);
}

/// p50 and p95 of the latencies since the last call, ms (and the count).
fn take_latency() -> (u32, u32, usize) {
    let mut l = lock(&LATENCY);
    let mut v: Vec<u32> = l.drain(..).collect();
    drop(l);
    if v.is_empty() {
        return (0, 0, 0);
    }
    v.sort_unstable();
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    (at(0.5), at(0.95), v.len())
}

/// What the menu presses on the pad: nothing any more (no input is
/// simulated; kept for `gameinput::mouse`, which merges it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuPad {
    pub a: bool,
    pub b: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
}

/// Always empty: the menus are driven through the title's functions.
pub(crate) fn pad() -> MenuPad {
    MenuPad::default()
}

/// A left click on the let-go mouse is the menu's (not "capture the mouse").
pub(crate) fn wants_clicks() -> bool {
    menu_on()
}

fn client_norm(hwnd: HWND, x: i32, y: i32) -> Option<[f32; 2]> {
    let mut rect = RECT::default();
    // SAFETY: a plain query on a live window.
    if unsafe { wm::GetClientRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    (w > 0 && h > 0).then(|| [(x as f32 / w as f32).clamp(0.0, 1.0), (y as f32 / h as f32).clamp(0.0, 1.0)])
}

/// The mouse really moved (a few pixels): the next frame's cursor manager
/// moves the focus to the item under it.
static MOVES: AtomicU64 = AtomicU64::new(0);
static MOVE_US: AtomicU64 = AtomicU64::new(0);

fn mouse_moved(_pos: [f32; 2]) {
    MOVE_US.store(now_us(), Ordering::Relaxed);
    MOVES.fetch_add(1, Ordering::Relaxed);
}

/// The window's mouse messages (its thread). The title still gets them.
pub(crate) fn on_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) {
    if BASE.load(Ordering::Relaxed) == 0 || *MODE == Mode::Off {
        return;
    }
    let (x, y) = ((lparam & 0xffff) as i16 as i32, ((lparam >> 16) & 0xffff) as i16 as i32);
    match message {
        wm::WM_MOUSEMOVE => {
            // MK_LBUTTON: a button-up missed (focus lost) does not keep a drag going.
            BUTTON_HELD.store(wparam & 0x1 != 0, Ordering::Relaxed);
            if let Some([nx, ny]) = client_norm(hwnd, x, y) {
                POS_X.store(nx.to_bits(), Ordering::Relaxed);
                POS_Y.store(ny.to_bits(), Ordering::Relaxed);
                if menu_on() {
                    // Only a real move (a few pixels from the last one used)
                    // retargets the hover; it also resumes it after wheel/keys.
                    let packed = ANCHOR.load(Ordering::Relaxed);
                    let (ax, ay) = ((packed >> 32) as i32, packed as u32 as i32);
                    let real = packed == u64::MAX
                        || (x - ax).abs() >= MOVE_THRESHOLD_PX
                        || (y - ay).abs() >= MOVE_THRESHOLD_PX;
                    if real {
                        ANCHOR.store(((x as u32 as u64) << 32) | u64::from(y as u32), Ordering::Relaxed);
                        if HOVER_SUSPENDED.swap(false, Ordering::Relaxed) {
                            static LINES: AtomicU32 = AtomicU32::new(0);
                            if LINES.fetch_add(1, Ordering::Relaxed) < 20 {
                                tracing::info!("menu pointer: hover resumed by mouse move");
                            }
                        }
                        mouse_moved([nx, ny]);
                    }
                }
            }
        }
        wm::WM_LBUTTONDOWN => {
            // The key-remap page is capturing (a mouse button may be the new
            // key): the click belongs to it, not to the menu.
            if keymap_page::capturing() {
                return;
            }
            // On the world map only a click on its tab bar or side bar is ours.
            if menu_on()
                && let Some([nx, ny]) = client_norm(hwnd, x, y)
                && (!map_on() || map_ui_at([nx, ny]))
            {
                POS_X.store(nx.to_bits(), Ordering::Relaxed);
                POS_Y.store(ny.to_bits(), Ordering::Relaxed);
                HOVER_SUSPENDED.store(false, Ordering::Relaxed);
                // Done at the next frame look (owner thread): focus, accept,
                // tab or value, with the title's functions.
                CLICK_POS_X.store(nx.to_bits(), Ordering::Relaxed);
                CLICK_POS_Y.store(ny.to_bits(), Ordering::Relaxed);
                CLICK_PENDING.store(true, Ordering::Relaxed);
                BUTTON_HELD.store(true, Ordering::Relaxed);
            }
        }
        wm::WM_LBUTTONUP => BUTTON_HELD.store(false, Ordering::Relaxed),
        wm::WM_RBUTTONDOWN => {
            // The key-remap page is capturing: the button may be the new key.
            if keymap_page::capturing() {
                return;
            }
            if menu_on() {
                // Looked at in the next frame look: a key-mapping row under
                // it gets that slot cleared; anywhere else nothing is done.
                if let Some([nx, ny]) = client_norm(hwnd, x, y)
                    && (!map_on() || map_ui_at([nx, ny]))
                {
                    RCLICK_POS_X.store(nx.to_bits(), Ordering::Relaxed);
                    RCLICK_POS_Y.store(ny.to_bits(), Ordering::Relaxed);
                    RCLICK_PENDING.store(true, Ordering::Relaxed);
                }
                BACKS.fetch_add(1, Ordering::Relaxed);
                static LOGGED: AtomicBool = AtomicBool::new(false);
                if !LOGGED.swap(true, Ordering::Relaxed) {
                    tracing::info!("menu pointer: right click: BACK PENDING (no native back path yet, nothing pressed)");
                }
            }
        }
        wm::WM_MOUSEWHEEL => {
            // On the world map the wheel zooms the map, except over its tab bar or side bar.
            let pos = [f32::from_bits(POS_X.load(Ordering::Relaxed)), f32::from_bits(POS_Y.load(Ordering::Relaxed))];
            if !menu_on() || keymap_page::capturing() || (map_on() && !map_ui_at(pos)) {
                WHEEL_REST.store(0, Ordering::Relaxed);
                return;
            }
            let delta = i32::from(((wparam >> 16) & 0xffff) as u16 as i16);
            let total = WHEEL_REST.fetch_add(delta, Ordering::Relaxed) + delta;
            let notches = total / WHEEL_NOTCH;
            if notches != 0 {
                WHEEL_REST.fetch_sub(notches * WHEEL_NOTCH, Ordering::Relaxed);
                // The wheel owns the focus now, not the item under the mouse.
                suspend_hover("wheel");
                WHEEL_STEPS.fetch_add(notches.clamp(-8, 8), Ordering::Relaxed);
                WHEELS.fetch_add(u64::from(notches.unsigned_abs()), Ordering::Relaxed);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Install.
// ---------------------------------------------------------------------------

/// A class's vtable slots through a noting thunk `callback(slot, this)`.
///
/// # Safety
/// As [`install`].
unsafe fn install_class(base: usize, name: &str, vtable: usize, first: [usize; 3], slots: &[(usize, usize)], callback: usize) {
    let slot_now = |slot: usize| -> usize {
        // SAFETY: inside the mapped image (checked below).
        unsafe { ((base + vtable + slot * 8) as *const usize).read_unaligned() }
    };
    let holds = |slot: usize, function: usize| -> bool {
        slot_now(slot) == base + function
            || crate::uicursorprobe::original_at(base + vtable + slot * 8) == Some(base + function)
    };
    if vtable + 0x100 > image_size(base) || (0..3).any(|i| !holds(i, first[i])) || slots.iter().any(|&(slot, f)| !holds(slot, f)) {
        tracing::warn!(name, "menu pointer: not build 1.0.2.1's vtable: class not noted");
        return;
    }
    let codes: Vec<Vec<u8>> = slots
        .iter()
        .map(|&(slot, _)| crate::uicursorprobe::thunk_with(slot as u32, callback, slot_now(slot)))
        .collect();
    let stride = codes.iter().map(Vec::len).max().unwrap_or(0).next_multiple_of(16);
    let bytes = stride * codes.len();
    // SAFETY: a fresh allocation of ours.
    let page = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
    if page == 0 {
        return;
    }
    for (i, code) in codes.iter().enumerate() {
        // SAFETY: inside our allocation.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (page + i * stride) as *mut u8, code.len()) };
    }
    let mut old = 0;
    // SAFETY: our allocation.
    if unsafe { VirtualProtect(page as _, bytes, PAGE_EXECUTE_READ, &mut old) } == 0 {
        return;
    }
    let mut written = 0;
    for (i, &(slot, _)) in slots.iter().enumerate() {
        let at = base + vtable + slot * 8;
        let expected = slot_now(slot);
        let mut was = 0;
        // SAFETY: an 8-byte pointer in `.rdata`, read above; no title thread runs.
        unsafe {
            if VirtualProtect(at as _, 8, PAGE_READWRITE, &mut was) == 0 {
                continue;
            }
            if (at as *const usize).read_unaligned() == expected {
                (at as *mut usize).write_unaligned(page + i * stride);
                written += 1;
            }
            VirtualProtect(at as _, 8, was, &mut was);
        }
    }
    tracing::info!(name, slots = written, "menu pointer: class noted (its objects are logged with their rects in the dumps)");
}

/// Our cursor update after the UI's queue drain in `0x31f560`.
///
/// # Safety
/// As [`install`].
unsafe fn install_frame(base: usize) {
    if !bytes_match(base, FRAME_UPDATE, &FRAME_UPDATE_CODE) || !bytes_match(base, QUEUE_DRAIN, &QUEUE_DRAIN_CODE) {
        tracing::warn!("menu pointer: not build 1.0.2.1's UI frame update: the looks stay on the navigation's events");
        return;
    }
    let stub = match callhook::after_stub(drain_after) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "menu pointer: no stub for the UI frame update: the looks stay on the navigation's events");
            return;
        }
    };
    FRAME_DRAIN_AFTER.store(stub, Ordering::Relaxed);
    // SAFETY: the caller's promise; `redirect_call` checks the call's target.
    match unsafe { callhook::redirect_call(base + QUEUE_DRAIN_SITE, base + QUEUE_DRAIN, drain_before) } {
        Ok(()) => tracing::info!(
            site = format_args!("{:#x}", PREFERRED + QUEUE_DRAIN_SITE),
            "menu pointer: the cursor update runs in the UI's per-frame update (0x31f560, after its queue drain 0x31f670)"
        ),
        Err(e) => {
            FRAME_DRAIN_AFTER.store(0, Ordering::Relaxed);
            tracing::warn!(error = %e, "menu pointer: the UI frame update's call differs: the looks stay on the navigation's events");
        }
    }
}

/// The hotkey behaviours' slots 0 and 8 through a noting thunk (log only).
///
/// # Safety
/// As [`install`].
unsafe fn install_hotkeys(base: usize) {
    let slot_now = |slot: usize| -> usize {
        // SAFETY: inside the mapped image (the caller checked its size).
        unsafe { ((base + HOTKEY_VTABLE + slot * 8) as *const usize).read_unaligned() }
    };
    let holds = |slot: usize, function: usize| -> bool {
        slot_now(slot) == base + function
            || crate::uicursorprobe::original_at(base + HOTKEY_VTABLE + slot * 8) == Some(base + function)
    };
    if HOTKEY_VTABLE + 0x50 > image_size(base)
        || (0..3).any(|i| !holds(i, HOTKEY_FIRST[i]))
        || HOTKEY_SLOTS.iter().any(|&(slot, f)| !holds(slot, f))
    {
        tracing::warn!("menu pointer: not build 1.0.2.1's hotkey vtable: tabs not logged");
        return;
    }
    let codes: Vec<Vec<u8>> = HOTKEY_SLOTS
        .iter()
        .map(|&(slot, _)| crate::uicursorprobe::thunk_with(slot as u32, on_hotkey as *const () as usize, slot_now(slot)))
        .collect();
    let stride = codes.iter().map(Vec::len).max().unwrap_or(0).next_multiple_of(16);
    let bytes = stride * codes.len();
    // SAFETY: a fresh allocation of ours.
    let page = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
    if page == 0 {
        return;
    }
    for (i, code) in codes.iter().enumerate() {
        // SAFETY: inside our allocation.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (page + i * stride) as *mut u8, code.len()) };
    }
    let mut old = 0;
    // SAFETY: our allocation.
    if unsafe { VirtualProtect(page as _, bytes, PAGE_EXECUTE_READ, &mut old) } == 0 {
        return;
    }
    let mut written = 0;
    for (i, &(slot, _)) in HOTKEY_SLOTS.iter().enumerate() {
        let at = base + HOTKEY_VTABLE + slot * 8;
        let expected = slot_now(slot);
        let mut was = 0;
        // SAFETY: an 8-byte pointer in `.rdata`, read above; no title thread runs.
        unsafe {
            if VirtualProtect(at as _, 8, PAGE_READWRITE, &mut was) == 0 {
                continue;
            }
            if (at as *const usize).read_unaligned() == expected {
                (at as *mut usize).write_unaligned(page + i * stride);
                written += 1;
            }
            VirtualProtect(at as _, 8, was, &mut was);
        }
    }
    tracing::info!(slots = written, "menu pointer: hotkey behaviours noted (tabs are logged with their rects in the dumps)");
}

/// Points the navigation class's slots at thunks of ours when
/// `LARP_MENU_POINTER` is on and every function used is build 1.0.2.1's.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet. Call it
/// after `crate::uicursorprobe::install` (its thunks stay underneath ours).
pub unsafe fn install(base: usize) {
    if *MODE == Mode::Off {
        return;
    }
    let size = image_size(base);
    let code_ok = bytes_match(base, FOCUS_NEAREST, &FOCUS_NEAREST_CODE)
        && bytes_match(base, NAV_STEP, &NAV_STEP_CODE)
        && bytes_match(base, SCROLL_VIEWER_BY, &SCROLL_VIEWER_BY_CODE)
        && bytes_match(base, AS_SCROLL_VIEWER, &AS_SCROLL_VIEWER_CODE)
        && bytes_match(base, NAV_STEP_BYTES_AT, &NAV_STEP_BYTES_CODE)
        && bytes_match(base, NAV_STEP_TYPE_CMP, &NAV_STEP_TYPE_CMP_CODE)
        && bytes_match(base, STEP_MESSAGE_TYPE_ID, &STEP_MESSAGE_TYPE.to_le_bytes())
        && STEP_MESSAGE_SLOTS.iter().enumerate().all(|(i, &f)| {
            bytes_match(base, STEP_MESSAGE_VTABLE + i * 8, &((base + f) as u64).to_le_bytes())
        })
        && bytes_match(base, FOCUSED_WIDGET, &FOCUSED_WIDGET_CODE)
        && bytes_match(base, DROP_BRANCH, &DROP_BRANCH_CODE)
        && bytes_match(base, SET_HOVERED, &SET_HOVERED_CODE)
        && bytes_match(base, SEL_TYPE_READ, &SEL_TYPE_READ_CODE)
        && bytes_match(base, TAB_TYPE_READ, &TAB_TYPE_READ_CODE)
        && bytes_match(base, RANGED_TYPE_READ, &RANGED_TYPE_READ_CODE)
        && bytes_match(base, ACTIVATE, &ACTIVATE_CODE)
        && bytes_match(base, CONTROL_TYPE_READ, &CONTROL_TYPE_READ_CODE)
        && bytes_match(base, TAB_APPLY, &TAB_APPLY_CODE)
        && bytes_match(base, ADJ_TYPE_READ, &ADJ_TYPE_READ_CODE)
        && bytes_match(base, ADJ_MESSAGE_TYPE, &ADJ_MESSAGE_TYPE_CODE)
        && bytes_match(base, TAB_PREV, &TAB_PREV_CODE)
        && bytes_match(base, TAB_NEXT, &TAB_NEXT_CODE)
        && HANDLERS.iter().zip(HANDLER_CODES.iter()).all(|(&f, c)| bytes_match(base, f, c))
        && bytes_match(base, RANGED_STEP, &RANGED_STEP_CODE)
        && bytes_match(base, RANGED_SET, &RANGED_SET_CODE)
        && bytes_match(base, ITEM_UNFOCUSED, &ITEM_UNFOCUSED_CODE)
        && bytes_match(base, ITEM_FOCUSED, &ITEM_FOCUSED_CODE)
        && bytes_match(base, FOCUS_TYPE_READ, &FOCUS_TYPE_READ_CODE)
        && bytes_match(base, BEHAVIOUR_FIND, &BEHAVIOUR_FIND_CODE)
        && bytes_match(base, ITEM_KEEPS_FOCUS, &ITEM_KEEPS_FOCUS_CODE)
        && bytes_match(base, WIDGET_RECT, &WIDGET_RECT_CODE)
        && bytes_match(base, WIDGET_CHILDREN, &WIDGET_CHILDREN_CODE)
        && bytes_match(base, WIDGET_FOCUSABLE, &WIDGET_FOCUSABLE_CODE)
        && bytes_match(base, NAV_WIDGET_FOCUSABLE, &NAV_WIDGET_FOCUSABLE_CODE)
        && bytes_match(base, FUNCTOR_MANAGER, &FUNCTOR_MANAGER_CODE)
        && bytes_match(base, EMPTY_FUNCTION, &[0xc3])
        && bytes_match(base, AS_WIDGET, &AS_WIDGET_CODE)
        && bytes_match(base, WIDGET_TYPE_READ, &WIDGET_TYPE_READ_CODE)
        && bytes_match(base, TAB_HEADER_TYPE_READ, &TAB_HEADER_TYPE_READ_CODE)
        && bytes_match(base, TAB_ITEM_TYPE_READ, &TAB_ITEM_TYPE_READ_CODE)
        && bytes_match(base, TAB_SELECT, &TAB_SELECT_CODE)
        && bytes_match(base, TAB_NEXT_VISIBLE, &TAB_NEXT_VISIBLE_CODE)
        && bytes_match(base, TAB_PREV_VISIBLE, &TAB_PREV_VISIBLE_CODE)
        && bytes_match(base, ACCEPT_TYPE_READ, &ACCEPT_TYPE_READ_CODE)
        // The type ids are joaat of the class names (initialized data).
        && bytes_match(base, TAB_HEADER_TYPE_ID, &0xc717_cd6e_u32.to_le_bytes())
        && bytes_match(base, TAB_ITEM_TYPE_ID, &0x0966_3b0d_u32.to_le_bytes())
        && bytes_match(base, ACCEPT_TYPE_ID, &0x4557_a5df_u32.to_le_bytes())
        && bytes_match(base, RESET_SINGLE_TYPE_ID, &0x8e7c_f5a6_u32.to_le_bytes())
        && bytes_match(base, MENU_OPTION_TYPE_ID, &MENU_OPTION_TYPE_VALUE.to_le_bytes());
    let Some(sections) = sections_of(base) else {
        tracing::warn!("menu pointer: the title's .text/.rdata not found: no mouse on the menus' items");
        return;
    };
    // The widget class's own IsA must have the shape our class test relies on.
    if !code_ok || NAV_VTABLE + 0x100 > size || !isa_shaped(&sections, (base + WIDGET_ISA) as u64) {
        tracing::warn!("menu pointer: not build 1.0.2.1's code: no mouse on the menus' items");
        return;
    }
    // The tab bar's own input object (LB/RB's path): its handler, its
    // vtable's slot 21 and the ItemNavigate type id, all 1.0.2.1's.
    let tab_page_ok = bytes_match(base, TAB_INPUT_HANDLER, &TAB_INPUT_HANDLER_CODE)
        && bytes_match(base, TAB_INPUT_VTABLE + 21 * 8, &((base + TAB_INPUT_HANDLER) as u64).to_le_bytes())
        && bytes_match(base, NAV_MESSAGE_TYPE_ID, &NAV_MESSAGE_TYPE_VALUE.to_le_bytes());
    TAB_PAGE_OK.store(tab_page_ok, Ordering::Relaxed);
    // The panels' scroll (the right stick's message): the handler, its
    // vtable's slot 21, the speed, the type getter and the type id, 1.0.2.1's.
    let secondary_ok = bytes_match(base, SECONDARY_SCROLL_HANDLER, &SECONDARY_SCROLL_HANDLER_CODE)
        && bytes_match(base, SECONDARY_SCROLL_VTABLE + 21 * 8, &((base + SECONDARY_SCROLL_HANDLER) as u64).to_le_bytes())
        && bytes_match(base, SECONDARY_SCROLL_SPEED, &SECONDARY_SCROLL_SPEED_CODE)
        && bytes_match(base, ANALOG_SECONDARY_TYPE_READ, &ANALOG_SECONDARY_TYPE_READ_CODE)
        && bytes_match(base, ANALOG_SECONDARY_TYPE_ID, &ANALOG_SECONDARY_TYPE_VALUE.to_le_bytes());
    SECONDARY_SCROLL_OK.store(secondary_ok, Ordering::Relaxed);
    tracing::info!(
        ok = secondary_ok,
        panels = *WHEEL_PANELS,
        stick_per_notch = *WHEEL_PANEL_STICK,
        content_mode = *WHEEL_CONTENT,
        "menu pointer: wheel over a panel = the right stick's AnalogMoveSecondary to its uiScreenSecondaryScrollBehavior (0x232d0d0); over a list = the D-pad step (LARP_MENU_WHEEL=focus: the step everywhere)"
    );
    // The input context's vtable (its event handler in slot 4).
    let ctx_ok = bytes_match(base, CTX_VTABLE + CTX_HANDLER_SLOT * 8, &((base + CTX_HANDLER) as u64).to_le_bytes());
    CTX_OK.store(ctx_ok, Ordering::Relaxed);
    let focus_sync_ok = bytes_match(base, FOCUS_SYNC, &FOCUS_SYNC_CODE);
    FOCUS_SYNC_OK.store(focus_sync_ok, Ordering::Relaxed);
    tracing::info!(
        ok = focus_sync_ok,
        "menu pointer: after a native focus (0x232ed00) the nav's focus state is synced (0x57ceda0, as the D-pad's step: FocusLinearIndex and its bindings)"
    );
    tracing::info!(
        ok = ctx_ok,
        "menu pointer: input contexts known (screen + 0x1f8, vtable 0x14619e180): two focused screens of different contexts get one input"
    );
    tracing::info!(
        ok = tab_page_ok,
        handler = format_args!("{:#x}", PREFERRED + TAB_INPUT_HANDLER),
        vtable = format_args!("{:#x}", PREFERRED + TAB_INPUT_VTABLE),
        "menu pointer: tab clicks go as LB/RB (ItemNavigatePage to the bar's input object, header + 0x1d8) when ok; else 0x2a2eb70"
    );
    // Each slot holds build 1.0.2.1's function, or the UI probe's thunk of it.
    let slot_now = |slot: usize| -> usize {
        // SAFETY: inside the mapped image (checked above).
        unsafe { ((base + NAV_VTABLE + slot * 8) as *const usize).read_unaligned() }
    };
    let holds = |slot: usize, function: usize| -> bool {
        let now = slot_now(slot);
        now == base + function || crate::uicursorprobe::original_at(base + NAV_VTABLE + slot * 8) == Some(base + function)
    };
    if (0..3).any(|i| !holds(i, NAV_FIRST[i])) || NAV_SLOTS.iter().any(|&(slot, f)| !holds(slot, f)) {
        tracing::warn!(
            vtable = format_args!("{:#x}", PREFERRED + NAV_VTABLE),
            "menu pointer: not build 1.0.2.1's navigation vtable: no mouse on the menus' items"
        );
        return;
    }
    let codes: Vec<Vec<u8>> = NAV_SLOTS
        .iter()
        .enumerate()
        .map(|(i, &(slot, _))| crate::uicursorprobe::thunk_with(i as u32, on_nav as *const () as usize, slot_now(slot)))
        .collect();
    let stride = codes.iter().map(Vec::len).max().unwrap_or(0).next_multiple_of(16);
    let bytes = stride * codes.len();
    // SAFETY: a fresh allocation of ours.
    let page = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
    if page == 0 {
        tracing::warn!("menu pointer: no memory for the thunks: no mouse on the menus' items");
        return;
    }
    for (i, code) in codes.iter().enumerate() {
        // SAFETY: inside our allocation.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (page + i * stride) as *mut u8, code.len()) };
    }
    let mut old = 0;
    // SAFETY: our allocation.
    if unsafe { VirtualProtect(page as _, bytes, PAGE_EXECUTE_READ, &mut old) } == 0 {
        tracing::warn!("menu pointer: the thunks could not be made executable: no mouse on the menus' items");
        return;
    }
    let _ = SECTIONS.set(sections);
    BASE.store(base, Ordering::Release);
    let mut written = 0;
    for (i, &(slot, _)) in NAV_SLOTS.iter().enumerate() {
        let at = base + NAV_VTABLE + slot * 8;
        let expected = slot_now(slot);
        let mut was = 0;
        // SAFETY: an 8-byte pointer in the image's `.rdata`, read above; no
        // title thread runs, so nothing reads it meanwhile.
        unsafe {
            if VirtualProtect(at as _, 8, PAGE_READWRITE, &mut was) == 0 {
                continue;
            }
            if (at as *const usize).read_unaligned() == expected {
                (at as *mut usize).write_unaligned(page + i * stride);
                written += 1;
            }
            VirtualProtect(at as _, 8, was, &mut was);
        }
    }
    if written != NAV_SLOTS.len() {
        tracing::warn!(written, "menu pointer: not every navigation slot could be taken");
    }
    // SAFETY: the caller's promise.
    unsafe { install_hotkeys(base) };
    // SAFETY: the caller's promise.
    unsafe { install_class(base, "tab selectable", TAB_VTABLE, TAB_FIRST, &TAB_SLOTS, on_tab as *const () as usize) };
    if *MAP_MODE {
        // SAFETY: the caller's promise.
        unsafe {
            install_class(
                base,
                "uiMapCursorBehavior (the world map's screen)",
                MAP_CURSOR_VTABLE,
                MAP_CURSOR_FIRST,
                &MAP_CURSOR_SLOTS,
                on_map_cursor as *const () as usize,
            )
        };
    }
    // SAFETY: the caller's promise.
    unsafe { install_frame(base) };
    let (top, spacing, set) = *LIST_FALLBACK;
    tracing::info!(
        mode = ?*MODE,
        slots = written,
        vtable = format_args!("{:#x}", PREFERRED + NAV_VTABLE),
        focus_call = format_args!("{:#x}", PREFERRED + FOCUS_NEAREST),
        list_fallback_top = top,
        list_fallback_spacing = spacing,
        list_fallback_from_env = set,
        step_call = format_args!("{:#x}", PREFERRED + NAV_STEP),
        "menu pointer: the menus' navigation goes through us (no simulated input: hover/click focus natively, the wheel takes the title's D-pad step; accept and back pending)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_just_below_the_settings_tab_bar_hits_its_tab() {
        // Build #12: the bar [160, 152, 1816, 72], the click (682.7, 229.9).
        let bar = [160.0, 152.0, 1816.0, 72.0];
        let p = [682.701_35, 229.889_14];
        assert!(!contains(&bar, p));
        assert!(contains(&tab_band(&bar), p));
        let q = into_bar(&bar, p);
        assert!(contains(&bar, q));
        // Tab 1 ("CONTROL SCHEME") spans 408.45..899.1.
        assert!(q[0] >= 408.45 && q[0] < 899.1);
        // The Settings list (top 348) stays out of the band.
        assert!(!contains(&tab_band(&bar), [682.0, 348.0]));
    }

    /// A fake image: `.text` (an IsA of shape A and its getter, garbage code)
    /// then `.rdata` (a vtable whose slot 3 is the IsA, one whose slot 3 is
    /// garbage), in one buffer; heap objects are separate allocations.
    struct Fake {
        image: Vec<u64>,
        s: Sections,
        isa: u64,
        junk: u64,
        vt_ok: u64,
        vt_junk: u64,
    }

    fn fake() -> Fake {
        let mut image = vec![0u64; 512];
        let start = image.as_mut_ptr() as u64;
        let bytes = unsafe { std::slice::from_raw_parts_mut(start as *mut u8, 512 * 8) };
        // .text = [0, 0x400): IsA at 0x10, its getter at 0x80, junk at 0x100.
        bytes[0x10..0x10 + ISA_SHAPE_A.len()].copy_from_slice(&ISA_SHAPE_A);
        let after_call = 0x10 + ISA_SHAPE_A.len() + 4;
        let rel = (0x80i32) - after_call as i32;
        bytes[0x10 + ISA_SHAPE_A.len()..after_call].copy_from_slice(&rel.to_le_bytes());
        bytes[0x80..0x89].copy_from_slice(&[0x8b, 0x05, 1, 2, 3, 4, 0x89, 0x01, 0xc3]);
        // The crash's slot-15 code: push rsi; push rdi; sub rsp,28; ...
        bytes[0x100..0x108].copy_from_slice(&[0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0xc5, 0xf8]);
        let s = Sections {
            image: (start, start + 512 * 8),
            text: (start, start + 0x400),
            rdata: (start + 0x400, start + 512 * 8),
        };
        // .rdata: vtable at 0x400 (slot 3 = IsA), vtable at 0x500 (slot 3 = junk).
        image[0x400 / 8 + 3] = start + 0x10;
        image[0x500 / 8 + 3] = start + 0x100;
        Fake {
            isa: start + 0x10,
            junk: start + 0x100,
            vt_ok: start + 0x400,
            vt_junk: start + 0x500,
            s,
            image,
        }
    }

    #[test]
    fn isa_shape_is_recognized_and_code_is_not() {
        let f = fake();
        assert!(isa_shaped(&f.s, f.isa));
        assert!(!isa_shaped(&f.s, f.junk));
        // Outside `.text` (in `.rdata`): never.
        assert!(!isa_shaped(&f.s, f.vt_ok));
        assert!(vtable_isa(&f.s, f.vt_ok));
        assert!(!vtable_isa(&f.s, f.vt_junk));
        // A "vtable" in `.text` (the crash: code taken for data).
        assert!(!vtable_isa(&f.s, f.isa & !7));
        let _ = &f.image;
    }

    fn widget_with(list: u64) -> Box<[u64; 0x40]> {
        let mut w = Box::new([0u64; 0x40]);
        w[0x78 / 8] = list;
        w
    }

    #[test]
    fn behaviour_list_refuses_the_crash_shape() {
        let f = fake();
        // `+0x78` pointing into the image's code (the crash).
        let w = widget_with(f.junk);
        assert!(behaviour_list(&f.s, w.as_ptr() as u64).is_none());
        // No list: no behaviours, nothing to refuse.
        let w = widget_with(0);
        assert_eq!(behaviour_list(&f.s, w.as_ptr() as u64), Some(Vec::new()));
    }

    #[test]
    fn behaviour_list_reads_a_plausible_list() {
        let f = fake();
        let mut b1 = Box::new([0u64; 16]);
        let mut b2 = Box::new([0u64; 16]);
        b1[0] = f.vt_ok;
        b2[0] = f.vt_ok;
        let data: Box<[u64; 3]> = Box::new([b1.as_ptr() as u64, 0, b2.as_ptr() as u64]);
        let list: Box<[u64; 2]> = Box::new([data.as_ptr() as u64, 3]);
        let w = widget_with(list.as_ptr() as u64);
        assert_eq!(behaviour_list(&f.s, w.as_ptr() as u64), Some(vec![b1.as_ptr() as u64, b2.as_ptr() as u64]));
        // An entry whose vtable's slot 3 is not an IsA: the whole list is refused.
        b2[0] = f.vt_junk;
        assert!(behaviour_list(&f.s, w.as_ptr() as u64).is_none());
        b2[0] = f.vt_ok;
        // An entry inside the image: refused.
        let data2: Box<[u64; 1]> = Box::new([f.vt_ok]);
        let list2: Box<[u64; 2]> = Box::new([data2.as_ptr() as u64, 1]);
        let w2 = widget_with(list2.as_ptr() as u64);
        assert!(behaviour_list(&f.s, w2.as_ptr() as u64).is_none());
        // A count no widget has: refused.
        let list3: Box<[u64; 2]> = Box::new([data.as_ptr() as u64, MAX_BEHAVIOURS + 1]);
        let w3 = widget_with(list3.as_ptr() as u64);
        assert!(behaviour_list(&f.s, w3.as_ptr() as u64).is_none());
    }

    #[test]
    fn heap_object_refuses_image_and_unmapped() {
        let f = fake();
        let obj = Box::new([0u64; 8]);
        assert!(heap_object(&f.s, obj.as_ptr() as u64, 64));
        assert!(!heap_object(&f.s, f.vt_ok, 8));
        assert!(!heap_object(&f.s, obj.as_ptr() as u64 + 1, 8));
    }
    #[test]
    fn wheel_direction_follows_the_lists_axis() {
        // Settings list: no column, a row (leaf_grid=-1,2): up = previous row.
        assert_eq!(wheel_direction(-1, 2, true), (0, -1));
        assert_eq!(wheel_direction(-1, 2, false), (0, 1));
        // Only a column: a horizontal list.
        assert_eq!(wheel_direction(3, -1, true), (-1, 0));
        assert_eq!(wheel_direction(3, -1, false), (1, 0));
        // A grid or nothing known yet: rows.
        assert_eq!(wheel_direction(1, 1, false), (0, 1));
        assert_eq!(wheel_direction(-1, -1, true), (0, -1));
    }

    #[test]
    fn step_message_has_the_handlers_layout() {
        assert_eq!(std::mem::offset_of!(StepMessage, zero), 8);
        assert_eq!(std::mem::offset_of!(StepMessage, flag), 0xc);
        assert_eq!(std::mem::offset_of!(StepMessage, dx), 0x10);
        assert_eq!(std::mem::offset_of!(StepMessage, dy), 0x11);
        assert_eq!(std::mem::size_of::<StepMessage>(), 0x40);
    }
}

/// The key-mapping page (a later change): none yet, so no list item is
/// one of its rows and nothing is being captured.
mod keymap_page {
    pub fn row_of(_row: usize) -> Option<u32> {
        None
    }
    pub fn capturing() -> bool {
        false
    }
    pub fn click(_row: u32, _slot: usize) -> bool {
        false
    }
    pub fn slot_at(_fraction: f32) -> usize {
        0
    }
    pub fn clear_click(_row: u32, _slot: usize) -> bool {
        false
    }
}
