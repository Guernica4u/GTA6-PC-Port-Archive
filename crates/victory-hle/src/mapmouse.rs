//! The mouse on the title's world map (`VICTORY_MAP_MOUSE=1`; off by default),
//! for build 1.0.2.1 (RVAs from the preferred base `0x1_4000_0000`).
//!
//! Ported from gamingwithhomie/larp `crates/larp-hle/src/mapmouse.rs`
//! (GPL-3.0-or-later), itself from Darner (`crates/darner-hle/src/mousehook.rs`
//! and `modules/gameinput.rs`, GPL-3.0, TrustNo1,
//! git.gtahub.st/trustno1/Darner, release v2026.12.04.01): the map hooks and
//! the map's share of the mouse state.
//!
//! While the map is open the mouse is let go (`gameinput` releases its capture
//! and takes it back when the map closes) and:
//! - the map's own cursor follows the Windows cursor;
//! - a left click (no drag) presses A: a waypoint where the cursor is, or the
//!   blip under it;
//! - holding the left button and moving pans the map 1:1 under the cursor for
//!   the whole hold (the pan is fed by every move and, while the button is
//!   down, by the pad poll too, so a lost move message cannot stop it); letting
//!   go — on the map or off it, with the focus or after the map closed — ends
//!   the pan;
//! - the wheel zooms around the cursor;
//! - a middle click presses X, a right click B (back), the side buttons LB and
//!   RB. The middle button never pans: only the left one does.
//!
//! Hooks: `MapInputHandler` update / bind / unbind / destructor (which handler
//! is live), the call that fetches the handler's `MapCam` (where the cursor,
//! drag and zoom are applied, on the title's own map thread), and the call
//! that centres the map's cursor (kept where the mouse is). Every hook waits
//! for its prologue to match this build's bytes, and the title's state is read
//! with `ReadProcessMemory`, so a stale pointer only makes the map look closed.
//!
//! The pure parts (the cursor mapping, the wheel and drag arithmetic, the
//! clicks' pad pulses and the pointer handoff) are tested without the title.

// `HWND` is a raw pointer the real API would trust; ours only reads the
// client rectangle.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

#[cfg(windows)]
use std::sync::LazyLock;

/// What the map's clicks press on the pad in one poll (`gameinput` turns it
/// into pad bits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MapPad {
    pub(crate) a: bool,
    pub(crate) b: bool,
    pub(crate) x: bool,
    pub(crate) left_shoulder: bool,
    pub(crate) right_shoulder: bool,
    pub(crate) left_trigger: bool,
    pub(crate) right_trigger: bool,
}

impl MapPad {
    fn press(&mut self, press: Press) {
        match press {
            Press::A => self.a = true,
            Press::B => self.b = true,
            Press::X => self.x = true,
            Press::LeftShoulder => self.left_shoulder = true,
            Press::RightShoulder => self.right_shoulder = true,
            Press::LeftTrigger => self.left_trigger = true,
            Press::RightTrigger => self.right_trigger = true,
        }
    }
}

/// A mouse button the map presses on the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    A,
    B,
    X,
    LeftShoulder,
    RightShoulder,
    LeftTrigger,
    RightTrigger,
}

/// The mouse buttons a window message names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MapButton {
    Left,
    Middle,
    Right,
    Side1,
    Side2,
}

/// The pad press a map click makes: the left button on release (so a drag is
/// not a click), the middle, right and side buttons on press, as in play.
/// The middle button is X and nothing else; it does not drag.
fn click_press(button: MapButton, down: bool) -> Option<Press> {
    match (button, down) {
        (MapButton::Left, false) => Some(Press::A),
        (MapButton::Middle, true) => Some(Press::X),
        (MapButton::Right, true) => Some(Press::B),
        (MapButton::Side1, true) => Some(Press::LeftShoulder),
        (MapButton::Side2, true) => Some(Press::RightShoulder),
        _ => None,
    }
}

/// The default pixels-to-world drag scale.
const DEFAULT_MAP_DRAG_SENS: f32 = 2.5;
/// A press moves this far (squared, client pixels) before it is a drag.
const MAP_DRAG_THRESHOLD_SQ: i32 = 16;

/// Whether `VICTORY_MAP_MOUSE` asks for the map mouse.
fn switch_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

#[cfg(windows)]
fn requested() -> bool {
    static ON: LazyLock<bool> =
        LazyLock::new(|| switch_on(std::env::var("VICTORY_MAP_MOUSE").ok().as_deref()));
    *ON
}

/// BLAKE3 of the original executable of the one build whose offsets these are
/// (the hash `mousehook` and `vehicle` check too).
const SUPPORTED_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

fn build_supported(hash: &str) -> bool {
    hash.eq_ignore_ascii_case(SUPPORTED_BUILD)
}

/// The Windows cursor position in client pixels as a share of the client area
/// `(width, height)`, clamped to it. `None` for an empty area.
fn map_cursor_norm(x: i32, y: i32, width: i32, height: i32) -> Option<[f32; 2]> {
    (width > 0 && height > 0).then(|| {
        [
            (x as f32 / width as f32).clamp(0.0, 1.0),
            (y as f32 / height as f32).clamp(0.0, 1.0),
        ]
    })
}

/// A `WM_MOUSEWHEEL`'s turn (its `wparam`'s high word: 120 a notch, up
/// positive).
fn wheel_delta(wparam: usize) -> i32 {
    i32::from(((wparam >> 16) & 0xffff) as i16)
}

/// The trigger a wheel turn presses where the wheel zooms by presses (no zoom
/// call on this build): the right one (in) up, the left one (out) down; one
/// press a message, however many notches it holds.
fn wheel_press(delta: i32) -> Option<Press> {
    match delta.signum() {
        1 => Some(Press::RightTrigger),
        -1 => Some(Press::LeftTrigger),
        _ => None,
    }
}

/// The zoom factor one wheel message asks for: 1.24 a notch, up (positive)
/// zooming in, clamped to twelve notches a message.
fn zoom_factor(wheel_delta: i32) -> Option<f32> {
    if wheel_delta == 0 {
        return None;
    }
    let steps = (wheel_delta as f32 / 120.0).clamp(-12.0, 12.0);
    let factor = 1.24_f32.powf(steps);
    (factor.is_finite() && factor > 0.0).then_some(factor)
}

/// The zoom call's factor and pivot for a wheel turn, around `cursor`: the map
/// point under the cursor stays under it.
fn map_zoom(wheel_delta: i32, cursor: [f32; 2]) -> Option<(f32, [f32; 4])> {
    let factor = zoom_factor(wheel_delta)?;
    Some((factor, [cursor[0], cursor[1], 0.0, 0.0]))
}

/// A drag step queued from the window's thread for the map's thread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DragStep {
    prev_norm: [f32; 2],
    cur_norm: [f32; 2],
    dx_px: i32,
    dy_px: i32,
}

/// Client-pixel drag to a world delta for `MapCam::AddTargetDelta`, turned by
/// the map's heading and scaled by its zoom.
fn map_drag_world_delta(dx_px: i32, dy_px: i32, heading_deg: f32, zoom: f32) -> [f32; 2] {
    if dx_px == 0 && dy_px == 0 {
        return [0.0, 0.0];
    }
    let u = -(dx_px as f32);
    let v = dy_px as f32;
    let safe_zoom = if zoom.is_finite() && zoom > 0.05 {
        zoom
    } else {
        1.0
    };
    let scale = DEFAULT_MAP_DRAG_SENS / safe_zoom;
    let rad = if heading_deg.is_finite() {
        heading_deg.to_radians()
    } else {
        0.0
    };
    let (sin_h, cos_h) = rad.sin_cos();
    [
        (u * cos_h + v * sin_h) * scale,
        (v * cos_h - u * sin_h) * scale,
    ]
}

/// Keeps a drag's two cursor positions inside the part of the map the title's
/// screen-to-world call can take.
fn clamp_drag_ray_pair(prev_norm: [f32; 2], cur_norm: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let in_safe_viewport =
        |p: [f32; 2]| (0.02..=0.98).contains(&p[0]) && (0.12..=0.98).contains(&p[1]);
    if in_safe_viewport(prev_norm) && in_safe_viewport(cur_norm) {
        return (prev_norm, cur_norm);
    }
    let dnx = (cur_norm[0] - prev_norm[0]).clamp(-0.8, 0.8);
    let dny = (cur_norm[1] - prev_norm[1]).clamp(-0.7, 0.7);
    (
        [0.5 - 0.5 * dnx, 0.5 - 0.5 * dny],
        [0.5 + 0.5 * dnx, 0.5 + 0.5 * dny],
    )
}

/// Where the pointer is: client pixels and its share of the map.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pointer {
    x: i32,
    y: i32,
    norm: [f32; 2],
}

/// A pan the left button is holding: where the press went down and where the
/// pointer was last seen, so every move of the hold adds its own step.
#[derive(Clone, Copy, Debug)]
struct Drag {
    origin: (i32, i32),
    last: (i32, i32),
    last_norm: [f32; 2],
    /// The press has moved past the threshold: it pans, and it is not a click.
    moved: bool,
}

impl Drag {
    fn new(at: Pointer) -> Self {
        Self {
            origin: (at.x, at.y),
            last: (at.x, at.y),
            last_norm: at.norm,
            moved: false,
        }
    }

    /// The pan `at` makes: the whole move from the press on the first step
    /// past the threshold, then each move's own step, for as long as the
    /// button is held.
    fn step(&mut self, at: Pointer) -> Option<(i32, i32, [f32; 2])> {
        let step = if self.moved {
            Some((at.x - self.last.0, at.y - self.last.1, self.last_norm))
        } else {
            let (dx, dy) = (at.x - self.origin.0, at.y - self.origin.1);
            (dx * dx + dy * dy >= MAP_DRAG_THRESHOLD_SQ).then(|| {
                self.moved = true;
                (dx, dy, self.last_norm)
            })
        };
        if self.moved {
            self.last = (at.x, at.y);
            self.last_norm = at.norm;
        }
        step
    }
}

#[derive(Clone, Copy, Debug)]
struct Pulse {
    press: Press,
    start_us: u64,
    polls: u32,
}

#[derive(Debug)]
struct Ui {
    /// The map was open at the last look.
    on_map: bool,
    /// The left button's pan, from its press to its release.
    drag: Option<Drag>,
    /// Buttons held when the map opened: theirs until let go.
    swallow_lmb: bool,
    swallow_mmb: bool,
    swallow_rmb: bool,
    pulses: Vec<Pulse>,
}

impl Ui {
    const fn new() -> Self {
        Self {
            on_map: false,
            drag: None,
            swallow_lmb: false,
            swallow_mmb: false,
            swallow_rmb: false,
            pulses: Vec::new(),
        }
    }

    fn push(&mut self, press: Press, now: u64) {
        self.pulses.retain(|p| p.press != press);
        self.pulses.push(Pulse {
            press,
            start_us: now,
            polls: 0,
        });
    }

    /// The left button went down at `at`: the pan (if any) starts here.
    fn begin_drag(&mut self, at: Pointer) {
        self.drag = Some(Drag::new(at));
    }

    /// A click's press: the middle is X, the right B, the side buttons LB and
    /// RB. The left button's A comes on release, and only when it did not pan.
    fn press_button(&mut self, button: MapButton, now: u64) {
        if let Some(press) = click_press(button, true) {
            self.push(press, now);
        }
    }

    /// The left button is up, wherever that happened: the pan ends, and the
    /// press was a drag only if it moved past the threshold.
    fn end_drag(&mut self) -> Option<bool> {
        self.drag.take().map(|drag| drag.moved)
    }

    fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// A move to `at`: the pan step it makes while the left button is held.
    fn moved(&mut self, at: Pointer) -> Option<(i32, i32, [f32; 2])> {
        self.drag.as_mut().and_then(|drag| drag.step(at))
    }

    /// Nothing of the map's is held any more (the map closed, the focus went):
    /// a press in progress is forgotten, so its release is not a click.
    fn clear(&mut self) {
        let on_map = self.on_map;
        *self = Self::new();
        self.on_map = on_map;
    }
}

/// The map's pointer handoff: while it is open the capture is let go once,
/// and it is taken back once when the map closes (only if the map let it go).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PointerHandoff {
    released: bool,
}

/// What the pointer handoff asks for at the end of a poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerChange {
    /// Nothing changes.
    None,
    /// The map opened while the mouse was captured: let the pointer go.
    Release,
    /// The map closed after the map let the pointer go: take it back.
    Take,
}

impl PointerHandoff {
    /// Follows the map opening and closing; `captured` is whether the KB+M
    /// layer holds the pointer now. `Release` comes once per open, `Take` once
    /// per close.
    pub(crate) fn sync(&mut self, map_open: bool, captured: bool) -> PointerChange {
        match (map_open, captured, self.released) {
            (true, true, false) => {
                self.released = true;
                PointerChange::Release
            }
            (false, _, true) => {
                self.released = false;
                PointerChange::Take
            }
            _ => PointerChange::None,
        }
    }

    /// The capture went away for another reason (focus lost, the KB+M layer
    /// off): there is nothing to take back when the map closes.
    pub(crate) fn forget(&mut self) {
        self.released = false;
    }
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex, MutexGuard};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    use victory_loader::callhook::{self, Regs};

    use super::*;

    // Title code, image offsets from the preferred base `0x1_4000_0000`.
    const MAP_MGR: usize = 0x074f_c260;
    const MAP_INPUT_HANDLER_VTABLE: usize = 0x061b_ae50;
    const MAP_UPDATE_ENTRY: usize = 0x0232_2ea0;
    const MAP_UPDATE_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
    const MAP_BIND_INPUT: usize = 0x0232_3df0;
    const MAP_BIND_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40];
    const MAP_UNBIND_INPUT: usize = 0x0232_2a20;
    const MAP_UNBIND_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];
    const MAP_UNBIND_CHECK: [u8; 10] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x83, 0x79, 0x48, 0x00];
    const MAP_DTOR_ENTRY: usize = 0x0232_2dc0;
    const MAP_DTOR_PROLOGUE: [u8; 6] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28];
    const MAP_GET_CAM_SITE: usize = 0x0232_2ec3;
    const MAP_GET_CAM_TARGET: usize = 0x0232_4020;
    const MAP_CENTER_CURSOR_SITE: usize = 0x0232_3392;
    const MAP_ADD_TARGET_DELTA: usize = 0x022d_aac0;
    const MAP_ADD_TARGET_DELTA_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x60];
    const MAP_ZOOM_STEP_PIVOT: usize = 0x022d_af20;
    const MAP_ZOOM_STEP_PIVOT_PROLOGUE: [u8; 12] = [
        0x48, 0x83, 0xec, 0x28, 0x48, 0x83, 0xb9, 0xc0, 0x01, 0x00, 0x00, 0x00,
    ];
    const MAP_SCREEN_NORM_TO_WORLD: usize = 0x022d_a8c0;
    const MAP_SCREEN_NORM_TO_WORLD_PROLOGUE: [u8; 8] =
        [0x56, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xce];
    const MAP_ON_DRAG_POST: usize = 0x022c_9be0;
    const MAP_ON_DRAG_POST_PROLOGUE: [u8; 8] = [0x56, 0x48, 0x83, 0xec, 0x40, 0xc4, 0xe2, 0x79];
    const MAP_SET_CURSOR_NORM: usize = 0x0232_46d0;
    const MAP_SET_CURSOR_NORM_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x50, 0xc5];
    const MAP_INIT_CURSOR: usize = 0x0232_4060;
    const MAP_INIT_CURSOR_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x48, 0x48, 0x89];
    const MAP_SET_CURSOR_ACTIVE: usize = 0x0232_40c0;
    const MAP_SET_CURSOR_ACTIVE_PROLOGUE: [u8; 8] =
        [0x48, 0x81, 0xc1, 0x59, 0x01, 0x00, 0x00, 0x45];
    const MAP_MARK_PANNED: usize = 0x0232_4120;
    const MAP_MARK_PANNED_PROLOGUE: [u8; 8] = [0x38, 0x91, 0x5b, 0x01, 0x00, 0x00, 0x75, 0x01];
    const MAP_MGR_RESET_IDLE: usize = 0x022d_dfc0;
    const MAP_MGR_RESET_IDLE_PROLOGUE: [u8; 8] = [0xc7, 0x81, 0xb8, 0x04, 0x00, 0x00, 0x00, 0x00];
    /// The map counts as open while its handler updated this recently.
    const MAP_UPDATE_STALE_US: u64 = 250_000;
    /// A pulsed button is held at least this long and for this many polls.
    const PULSE_MIN_US: u64 = 60_000;
    const PULSE_MIN_POLLS: u32 = 2;
    const PULSE_MAX_US: u64 = 150_000;
    /// The window's moves have not landed for this long: the pad poll takes
    /// over feeding the drag from the pointer (see `keep_drag`).
    const MOVE_STALE_US: u64 = 40_000;

    /// The image, once the map hooks are in (0: not hooked).
    static BASE: AtomicUsize = AtomicUsize::new(0);
    /// The after stub the `MapCam` getter returns to (see `callhook`).
    static MAP_CAM_AFTER: AtomicUsize = AtomicUsize::new(0);
    static LIVE_MAP_HANDLER: AtomicUsize = AtomicUsize::new(0);
    static LIVE_MAP_CAM: AtomicUsize = AtomicUsize::new(0);
    static LAST_MAP_UPDATE_US: AtomicU64 = AtomicU64::new(0);
    static ZOOM_OK: AtomicBool = AtomicBool::new(false);
    static HELPERS_OK: AtomicBool = AtomicBool::new(false);
    static RAYCAST_OK: AtomicBool = AtomicBool::new(false);

    /// The Windows cursor over the window, as a share of its client area.
    static CURSOR_NX: AtomicU32 = AtomicU32::new(0x3f00_0000);
    static CURSOR_NY: AtomicU32 = AtomicU32::new(0x3f00_0000);
    /// The window the map's mouse messages come from (0: none yet).
    static MAP_HWND: AtomicUsize = AtomicUsize::new(0);
    /// The mouse has moved on the open map: the map's cursor follows it.
    static CURSOR_ACTIVE: AtomicBool = AtomicBool::new(false);
    /// When the last `WM_MOUSEMOVE` landed (the pad poll feeds the drag when
    /// they stop; see `keep_drag`).
    static LAST_MOVE_US: AtomicU64 = AtomicU64::new(0);
    /// Wheel turns not yet handed to the map thread.
    static WHEEL_DELTA: AtomicI32 = AtomicI32::new(0);
    static DRAG_STEP: Mutex<Option<DragStep>> = Mutex::new(None);
    static UI: Mutex<Ui> = Mutex::new(Ui::new());

    thread_local! {
        /// Calls of the `MapCam` getter under way on this thread: their real return.
        static MAP_CAM_CALLS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }

    /// Our own aligned four floats for the title's SIMD calls.
    #[repr(C, align(16))]
    #[derive(Clone, Copy, Default)]
    struct AlignedVec4([f32; 4]);

    fn ptr_ok(at: u64) -> bool {
        at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
    }

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Microseconds since the first use of the map code.
    fn now_us() -> u64 {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        START.elapsed().as_micros() as u64
    }

    fn cursor_norm() -> [f32; 2] {
        [
            f32::from_bits(CURSOR_NX.load(Ordering::Relaxed)),
            f32::from_bits(CURSOR_NY.load(Ordering::Relaxed)),
        ]
    }

    fn image_size(base: usize) -> usize {
        // SAFETY: a mapped image keeps its headers.
        unsafe {
            let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
            ((nt + 0x50) as *const u32).read_unaligned() as usize
        }
    }

    fn bytes_match(base: usize, size: usize, rva: usize, expected: &[u8]) -> bool {
        if rva.saturating_add(expected.len()) > size.min(image_size(base)) {
            return false;
        }
        // SAFETY: inside the mapped image, whose headers gave its size.
        unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) == expected }
    }

    /// N bytes of our own process at `at`, if the kernel can read them.
    fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut out = [0u8; N];
        let mut done = 0usize;
        // SAFETY: the kernel copies at most N bytes into `out`, and fails where
        // there is nothing to read.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                at as *const _,
                out.as_mut_ptr().cast(),
                N,
                &mut done,
            )
        };
        (ok != 0 && done == N).then_some(out)
    }

    fn read_u8(at: usize) -> Option<u8> {
        read::<1>(at).map(|b| b[0])
    }

    fn read_u32(at: usize) -> Option<u32> {
        read::<4>(at).map(u32::from_le_bytes)
    }

    fn read_u64(at: usize) -> Option<u64> {
        read::<8>(at).map(u64::from_le_bytes)
    }

    fn read_f32(at: usize) -> Option<f32> {
        read_u32(at).map(f32::from_bits)
    }

    /// The widget behind a holder (`0x14530dc70` reads `+0x10`).
    fn widget_from_holder(holder: u64) -> Option<u64> {
        if !ptr_ok(holder) {
            return None;
        }
        let w = read_u64((holder + 0x10) as usize)?;
        ptr_ok(w).then_some(w)
    }

    /// A visible `fwuiWidget`: no hidden flag, shown and enabled.
    fn is_widget_visible(w: u64) -> bool {
        if !ptr_ok(w) {
            return false;
        }
        let Some(vtbl) = read_u64(w as usize) else {
            return false;
        };
        if !ptr_ok(vtbl) {
            return false;
        }
        read_u32((w + 0x148) as usize).is_some_and(|flags| flags & 0x400 == 0)
            && read_u8((w + 0x153) as usize) == Some(1)
            && read_u8((w + 0x155) as usize) == Some(1)
    }

    /// `handler` is the map's input handler, active and bound to input.
    fn is_map_handler_bound(base: usize, handler: u64) -> bool {
        if base == 0 || !ptr_ok(handler) {
            return false;
        }
        read_u64(handler as usize) == Some((base + MAP_INPUT_HANDLER_VTABLE) as u64)
            && read_u8((handler + 0x3c) as usize).is_some_and(|active| active != 0)
            && read_u64((handler + 0x48) as usize).is_some_and(ptr_ok)
    }

    fn is_map_active_at(
        base: usize,
        handler: u64,
        map_cam_override: u64,
        recent_update: bool,
    ) -> bool {
        if !recent_update || !is_map_handler_bound(base, handler) {
            return false;
        }
        let map_cam = if ptr_ok(map_cam_override) && (map_cam_override & 0x0f) == 0 {
            map_cam_override
        } else {
            match read_u64((handler + 0x30) as usize).and_then(widget_from_holder) {
                Some(cam) => cam,
                None => return false,
            }
        };
        is_widget_visible(map_cam) && read_u64((map_cam + 0x1c0) as usize).is_some_and(ptr_ok)
    }

    /// Whether the title's interactive world map is open and updating (and the
    /// overlay menu is closed).
    pub fn is_map_active() -> bool {
        let base = BASE.load(Ordering::Acquire);
        if base == 0 || victory_gpu::overlay::feed::menu_open() {
            return false;
        }
        let handler = LIVE_MAP_HANDLER.load(Ordering::Acquire) as u64;
        let map_cam = LIVE_MAP_CAM.load(Ordering::Acquire) as u64;
        let last = LAST_MAP_UPDATE_US.load(Ordering::Acquire);
        let recent = last != 0 && now_us().saturating_sub(last) <= MAP_UPDATE_STALE_US;
        is_map_active_at(base, handler, map_cam, recent)
    }

    fn forget_map() {
        LIVE_MAP_HANDLER.store(0, Ordering::Release);
        LIVE_MAP_CAM.store(0, Ordering::Release);
        LAST_MAP_UPDATE_US.store(0, Ordering::Release);
        CURSOR_ACTIVE.store(false, Ordering::Relaxed);
        // What was queued for the map must not land on the next open.
        *lock(&DRAG_STEP) = None;
        WHEEL_DELTA.store(0, Ordering::Relaxed);
    }

    unsafe extern "C" fn map_update_entered(regs: *mut Regs) {
        // SAFETY: `callhook`'s saved volatile registers.
        let handler = unsafe { (*regs).rcx };
        let base = BASE.load(Ordering::Acquire);
        if base == 0 || !ptr_ok(handler) {
            return;
        }
        if read_u64(handler as usize) != Some((base + MAP_INPUT_HANDLER_VTABLE) as u64) {
            return;
        }
        if is_map_handler_bound(base, handler) {
            LIVE_MAP_HANDLER.store(handler as usize, Ordering::Release);
            LAST_MAP_UPDATE_US.store(now_us(), Ordering::Release);
        } else if LIVE_MAP_HANDLER.load(Ordering::Relaxed) == handler as usize {
            forget_map();
        }
    }

    unsafe extern "C" fn map_bind_entered(regs: *mut Regs) {
        // SAFETY: `callhook`'s saved volatile registers.
        let handler = unsafe { (*regs).rcx };
        let base = BASE.load(Ordering::Acquire);
        if base == 0
            || !ptr_ok(handler)
            || read_u64(handler as usize) != Some((base + MAP_INPUT_HANDLER_VTABLE) as u64)
            || !is_map_handler_bound(base, handler)
        {
            return;
        }
        LIVE_MAP_HANDLER.store(handler as usize, Ordering::Release);
        LAST_MAP_UPDATE_US.store(now_us(), Ordering::Release);
        if let Some(cam) = read_u64((handler + 0x30) as usize).and_then(widget_from_holder)
            && (cam & 0x0f) == 0
        {
            LIVE_MAP_CAM.store(cam as usize, Ordering::Release);
        }
    }

    unsafe extern "C" fn map_unbind_or_dtor_entered(regs: *mut Regs) {
        // SAFETY: `callhook`'s saved volatile registers.
        let handler = unsafe { (*regs).rcx as usize };
        if handler != 0 && LIVE_MAP_HANDLER.load(Ordering::Acquire) == handler {
            forget_map();
        }
    }

    /// Before the title centres the map's cursor: put it where the mouse is.
    unsafe extern "C" fn map_center_cursor_before(regs: *mut Regs) {
        if victory_gpu::overlay::feed::menu_open() || !CURSOR_ACTIVE.load(Ordering::Relaxed) {
            return;
        }
        // SAFETY: `callhook`'s saved volatile registers at the call to the
        // cursor setter: `rcx` the handler, `rdx` the `[f32; 2]` buffer.
        let regs = unsafe { &*regs };
        let base = BASE.load(Ordering::Acquire);
        if base == 0 || !ptr_ok(regs.rcx) || !ptr_ok(regs.rdx) {
            return;
        }
        let norm = cursor_norm();
        // SAFETY: `rdx` points to the call's stack buffer; the helper's
        // prologue was checked at install.
        unsafe {
            (regs.rdx as *mut [f32; 2]).write_unaligned(norm);
            if HELPERS_OK.load(Ordering::Relaxed) && read_u8((regs.rcx + 0x159) as usize) == Some(0)
            {
                type SetCursorActiveFn = unsafe extern "C" fn(u64, u8);
                let set_active: SetCursorActiveFn =
                    std::mem::transmute::<usize, SetCursorActiveFn>(base + MAP_SET_CURSOR_ACTIVE);
                set_active(regs.rcx, 1);
            }
        }
    }

    unsafe extern "C" fn map_get_cam_before(regs: *mut Regs) {
        // SAFETY: `callhook`'s saved volatile registers.
        let regs = unsafe { &mut *regs };
        let after = MAP_CAM_AFTER.load(Ordering::Relaxed);
        if after == 0 {
            return;
        }
        MAP_CAM_CALLS.with(|c| c.borrow_mut().push(regs.ret));
        regs.ret = after as u64;
    }

    /// Stops a pan the title is easing toward, so the drag wins.
    unsafe fn cancel_map_pan_lerp(map_cam: u64) {
        if read_u32((map_cam + 0x350) as usize) != Some(0) {
            // SAFETY: a live `MapCam*` on the map's thread.
            unsafe {
                ((map_cam + 0x350) as *mut u32).write_unaligned(0);
                ((map_cam + 0x478) as *mut u32).write_unaligned(0);
            }
        }
    }

    /// Turns the map's cursor on if it is off, as `MapInputHandler::OnInputEvent` does.
    unsafe fn ensure_map_cursor_ready(base: usize, handler: u64) {
        if !HELPERS_OK.load(Ordering::Relaxed) {
            return;
        }
        if read_u8((handler + 0x159) as usize) == Some(0) {
            // SAFETY: a live handler on the map's thread; prologues matched at install.
            unsafe {
                type InitCursorFn = unsafe extern "C" fn(u64);
                type SetCursorActiveFn = unsafe extern "C" fn(u64, u8);
                let init_cursor: InitCursorFn =
                    std::mem::transmute::<usize, InitCursorFn>(base + MAP_INIT_CURSOR);
                let set_active: SetCursorActiveFn =
                    std::mem::transmute::<usize, SetCursorActiveFn>(base + MAP_SET_CURSOR_ACTIVE);
                init_cursor(handler);
                set_active(handler, 1);
            }
        }
    }

    /// Tells the map it was panned or zoomed (its idle timer, the "panned" flag).
    unsafe fn notify_map_pan_or_zoom(base: usize, handler: u64) {
        if !HELPERS_OK.load(Ordering::Relaxed) {
            return;
        }
        // SAFETY: pointers validated before each call; prologues matched at install.
        unsafe {
            if let Some(map_mgr) = read_u64(base + MAP_MGR).filter(|&p| ptr_ok(p)) {
                type ResetIdleFn = unsafe extern "C" fn(u64);
                let reset_idle: ResetIdleFn =
                    std::mem::transmute::<usize, ResetIdleFn>(base + MAP_MGR_RESET_IDLE);
                reset_idle(map_mgr);
            }
            type MarkPannedFn = unsafe extern "C" fn(u64, u8);
            let mark_panned: MarkPannedFn =
                std::mem::transmute::<usize, MarkPannedFn>(base + MAP_MARK_PANNED);
            mark_panned(handler, 1);
        }
    }

    unsafe fn after_pan_or_zoom(base: usize, map_cam: u64, handler: u64) {
        if !HELPERS_OK.load(Ordering::Relaxed) {
            return;
        }
        // SAFETY: the caller's live `MapCam*` and handler; prologues matched at install.
        unsafe {
            ((map_cam + 0x48b) as *mut u8).write(2);
            type OnDragPostFn = unsafe extern "C" fn(u64);
            let on_drag_post: OnDragPostFn =
                std::mem::transmute::<usize, OnDragPostFn>(base + MAP_ON_DRAG_POST);
            on_drag_post(map_cam);
            notify_map_pan_or_zoom(base, handler);
        }
    }

    /// The world points under the drag's two cursor positions, through the
    /// map's own screen-to-world call: the map moves exactly with the mouse.
    unsafe fn raycast_map_drag_world_delta(
        base: usize,
        map_cam: u64,
        prev_norm: [f32; 2],
        cur_norm: [f32; 2],
    ) -> Option<[f32; 2]> {
        if !RAYCAST_OK.load(Ordering::Relaxed)
            || prev_norm == cur_norm
            || !prev_norm
                .iter()
                .chain(cur_norm.iter())
                .all(|v| v.is_finite())
        {
            return None;
        }
        let vp_ctx = read_u64((map_cam + 0x1c0) as usize)?;
        if !ptr_ok(vp_ctx) {
            return None;
        }
        let z_plane = read_f32((map_cam + 0x308) as usize)?;
        if !z_plane.is_finite() {
            return None;
        }
        type NormToWorldFn = unsafe extern "C" fn(u64, *const [f32; 4], f32, *mut [f32; 4]) -> u8;
        // SAFETY: `map_cam` is a live `MapCam*`; the call's prologue matched at install.
        unsafe {
            let to_world: NormToWorldFn =
                std::mem::transmute::<usize, NormToWorldFn>(base + MAP_SCREEN_NORM_TO_WORLD);
            let (safe_prev, safe_cur) = clamp_drag_ray_pair(prev_norm, cur_norm);
            let a = AlignedVec4([safe_prev[0], safe_prev[1], 0.0, 0.0]);
            let b = AlignedVec4([safe_cur[0], safe_cur[1], 0.0, 0.0]);
            let mut wa = AlignedVec4([f32::NAN; 4]);
            let mut wb = AlignedVec4([f32::NAN; 4]);
            if to_world(vp_ctx, &a.0, z_plane, &mut wa.0) == 0
                || to_world(vp_ctx, &b.0, z_plane, &mut wb.0) == 0
            {
                return None;
            }
            let dx = wa.0[0] - wb.0[0];
            let dy = wa.0[1] - wb.0[1];
            if !dx.is_finite()
                || !dy.is_finite()
                || (dx == 0.0 && dy == 0.0)
                || dx.hypot(dy) > 8_000.0
            {
                return None;
            }
            Some([dx, dy])
        }
    }

    fn take_map_inputs() -> (Option<DragStep>, i32) {
        (
            lock(&DRAG_STEP).take(),
            WHEEL_DELTA.swap(0, Ordering::AcqRel),
        )
    }

    /// The map's `MapCam` getter returned (on the title's map thread): put the
    /// map's cursor where the mouse is, and apply the drag and the wheel.
    unsafe extern "C" fn map_cam_returned(rax: u64, slot: *mut u64) {
        let Some(ret) = MAP_CAM_CALLS.with(|c| c.borrow_mut().pop()) else {
            std::process::abort();
        };
        // SAFETY: `after_code`'s return-address slot on the stack.
        unsafe { *slot = ret };

        let base = BASE.load(Ordering::Acquire);
        if base == 0 || !ptr_ok(rax) || (rax & 0x0f) != 0 {
            let _ = take_map_inputs();
            return;
        }
        LIVE_MAP_CAM.store(rax as usize, Ordering::Release);
        let handler = LIVE_MAP_HANDLER.load(Ordering::Acquire) as u64;
        if !is_map_active_at(base, handler, rax, true) {
            let _ = take_map_inputs();
            return;
        }
        LAST_MAP_UPDATE_US.store(now_us(), Ordering::Release);
        // While the map is still opening, keep what was queued.
        if read_u32((rax + 0x450) as usize) != Some(0) {
            return;
        }
        let (drag_step, wheel_delta) = take_map_inputs();
        let mouse_cursor = CURSOR_ACTIVE.load(Ordering::Relaxed);
        if !mouse_cursor && drag_step.is_none() && wheel_delta == 0 {
            return;
        }

        let _ = std::panic::catch_unwind(|| {
            // SAFETY: `handler` and `rax` are validated this frame, and every
            // helper's prologue matched at install.
            unsafe {
                if HELPERS_OK.load(Ordering::Relaxed) && mouse_cursor {
                    ensure_map_cursor_ready(base, handler);
                    // Keeps the cursor from locking onto a blip or pulling the map toward it.
                    ((rax + 0x48b) as *mut u8).write(2);
                    let norm = cursor_norm();
                    type SetCursorNormFn = unsafe extern "C" fn(u64, *const [f32; 2]);
                    type SetCursorActiveFn = unsafe extern "C" fn(u64, u8);
                    let set_norm: SetCursorNormFn =
                        std::mem::transmute::<usize, SetCursorNormFn>(base + MAP_SET_CURSOR_NORM);
                    let set_active: SetCursorActiveFn =
                        std::mem::transmute::<usize, SetCursorActiveFn>(
                            base + MAP_SET_CURSOR_ACTIVE,
                        );
                    set_norm(handler, &norm);
                    set_active(handler, 1);
                }

                if let Some(drag) = drag_step {
                    ensure_map_cursor_ready(base, handler);
                    cancel_map_pan_lerp(rax);
                    let world =
                        raycast_map_drag_world_delta(base, rax, drag.prev_norm, drag.cur_norm)
                            .unwrap_or_else(|| {
                                let heading = read_f32((rax + 0x238) as usize).unwrap_or(0.0);
                                let zoom = read_f32((rax + 0x314) as usize).unwrap_or(1.0);
                                map_drag_world_delta(drag.dx_px, drag.dy_px, heading, zoom)
                            });
                    if world[0].is_finite()
                        && world[1].is_finite()
                        && (world[0] != 0.0 || world[1] != 0.0)
                    {
                        let delta = AlignedVec4([world[0], world[1], 0.0, 0.0]);
                        type AddTargetDeltaFn = unsafe extern "C" fn(u64, *const [f32; 4]) -> u8;
                        let add_delta: AddTargetDeltaFn =
                            std::mem::transmute::<usize, AddTargetDeltaFn>(
                                base + MAP_ADD_TARGET_DELTA,
                            );
                        let _ = add_delta(rax, &delta.0);
                        after_pan_or_zoom(base, rax, handler);
                    }
                }

                if wheel_delta != 0
                    && ZOOM_OK.load(Ordering::Relaxed)
                    && let Some((factor, pivot)) = map_zoom(wheel_delta, cursor_norm())
                {
                    ensure_map_cursor_ready(base, handler);
                    cancel_map_pan_lerp(rax);
                    let pivot = AlignedVec4(pivot);
                    type ZoomStepPivotFn = unsafe extern "C" fn(u64, f32, *const [f32; 4]) -> u8;
                    let zoom_step: ZoomStepPivotFn =
                        std::mem::transmute::<usize, ZoomStepPivotFn>(base + MAP_ZOOM_STEP_PIVOT);
                    let _ = zoom_step(rax, factor, &pivot.0);
                    after_pan_or_zoom(base, rax, handler);
                }
            }
        });
    }

    fn client_norm(hwnd: HWND, x: i32, y: i32) -> Option<[f32; 2]> {
        let mut rect = RECT::default();
        // SAFETY: a plain query on a live window.
        if unsafe { wm::GetClientRect(hwnd, &mut rect) } == 0 {
            return None;
        }
        map_cursor_norm(x, y, rect.right - rect.left, rect.bottom - rect.top)
    }

    fn queue_drag(dx: i32, dy: i32, prev_norm: [f32; 2], cur_norm: [f32; 2]) {
        let mut step = lock(&DRAG_STEP);
        match step.as_mut() {
            Some(s) => {
                s.cur_norm = cur_norm;
                s.dx_px = s.dx_px.saturating_add(dx);
                s.dy_px = s.dy_px.saturating_add(dy);
            }
            None => {
                *step = Some(DragStep {
                    prev_norm,
                    cur_norm,
                    dx_px: dx,
                    dy_px: dy,
                })
            }
        }
    }

    /// Where the Windows cursor is over `hwnd` now: client pixels and their
    /// share of the map.
    fn pointer_now(hwnd: HWND) -> Option<Pointer> {
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: plain queries on the desktop's cursor and a live window.
        if unsafe { wm::GetCursorPos(&mut point) } == 0
            || unsafe { ScreenToClient(hwnd, &mut point) } == 0
        {
            return None;
        }
        Some(Pointer {
            x: point.x,
            y: point.y,
            norm: client_norm(hwnd, point.x, point.y)?,
        })
    }

    /// Keeps the held left drag fed from the pointer: every poll while the
    /// button is down adds the move since the last one, so the pan goes on for
    /// the whole hold even when move messages stop; a button that is already
    /// up ends it, wherever it was released. The press that never became a
    /// drag still clicks A, as its button-up would have.
    ///
    /// The window's own moves feed the drag while they land; the poll only
    /// reads the pointer once they have been quiet for [`MOVE_STALE_US`], so
    /// it cannot race a queued (older) move and step the pan backwards.
    fn keep_drag(ui: &mut Ui, now: u64) {
        if !ui.dragging() {
            return;
        }
        // SAFETY: a plain key-state query.
        let down = unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) } < 0;
        if !down {
            if let Some(was_drag) = ui.end_drag() {
                *lock(&DRAG_STEP) = None;
                if !was_drag && let Some(press) = click_press(MapButton::Left, false) {
                    ui.push(press, now);
                }
            }
            return;
        }
        if now.saturating_sub(LAST_MOVE_US.load(Ordering::Relaxed)) < MOVE_STALE_US {
            return;
        }
        let hwnd = MAP_HWND.load(Ordering::Relaxed) as HWND;
        if hwnd.is_null() {
            return;
        }
        let Some(at) = pointer_now(hwnd) else {
            return;
        };
        // The map's cursor follows the polled pointer too, should a move
        // message not have landed.
        CURSOR_NX.store(at.norm[0].to_bits(), Ordering::Relaxed);
        CURSOR_NY.store(at.norm[1].to_bits(), Ordering::Relaxed);
        CURSOR_ACTIVE.store(true, Ordering::Relaxed);
        if let Some((dx, dy, prev_norm)) = ui.moved(at)
            && (dx != 0 || dy != 0)
        {
            queue_drag(dx, dy, prev_norm, at.norm);
        }
    }

    /// The window's mouse messages (its thread). The title still gets them.
    pub(crate) fn on_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) {
        if BASE.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut ui = lock(&UI);
        if !ui.sync(is_map_active()) {
            return;
        }
        MAP_HWND.store(hwnd as usize, Ordering::Relaxed);
        let (x, y) = (
            (lparam & 0xffff) as i16 as i32,
            ((lparam >> 16) & 0xffff) as i16 as i32,
        );
        let now = now_us();
        match message {
            wm::WM_MOUSEMOVE => {
                let Some(norm) = client_norm(hwnd, x, y) else {
                    return;
                };
                CURSOR_NX.store(norm[0].to_bits(), Ordering::Relaxed);
                CURSOR_NY.store(norm[1].to_bits(), Ordering::Relaxed);
                CURSOR_ACTIVE.store(true, Ordering::Relaxed);
                LAST_MOVE_US.store(now, Ordering::Relaxed);
                if let Some((dx, dy, prev_norm)) = ui.moved(Pointer { x, y, norm })
                    && (dx != 0 || dy != 0)
                {
                    queue_drag(dx, dy, prev_norm, norm);
                }
            }
            wm::WM_LBUTTONDOWN => {
                let norm = client_norm(hwnd, x, y).unwrap_or_else(cursor_norm);
                CURSOR_NX.store(norm[0].to_bits(), Ordering::Relaxed);
                CURSOR_NY.store(norm[1].to_bits(), Ordering::Relaxed);
                CURSOR_ACTIVE.store(true, Ordering::Relaxed);
                if !ui.swallow_lmb {
                    ui.begin_drag(Pointer { x, y, norm });
                }
            }
            wm::WM_LBUTTONUP => {
                ui.swallow_lmb = false;
                if ui.end_drag() == Some(false)
                    && let Some(press) = click_press(MapButton::Left, false)
                {
                    ui.push(press, now);
                }
            }
            wm::WM_MBUTTONDOWN => {
                let norm = client_norm(hwnd, x, y).unwrap_or_else(cursor_norm);
                CURSOR_NX.store(norm[0].to_bits(), Ordering::Relaxed);
                CURSOR_NY.store(norm[1].to_bits(), Ordering::Relaxed);
                CURSOR_ACTIVE.store(true, Ordering::Relaxed);
                // The middle button is X, never a pan (it does not touch
                // `drag`).
                if !ui.swallow_mmb {
                    ui.press_button(MapButton::Middle, now);
                }
            }
            wm::WM_MBUTTONUP => ui.swallow_mmb = false,
            wm::WM_RBUTTONDOWN => {
                if !ui.swallow_rmb {
                    ui.press_button(MapButton::Right, now);
                }
            }
            wm::WM_RBUTTONUP => ui.swallow_rmb = false,
            wm::WM_XBUTTONDOWN => {
                let side = match (wparam >> 16) & 0xffff {
                    1 => Some(MapButton::Side1),
                    2 => Some(MapButton::Side2),
                    _ => None,
                };
                if let Some(side) = side {
                    ui.press_button(side, now);
                }
            }
            wm::WM_MOUSEWHEEL => {
                let delta = wheel_delta(wparam);
                CURSOR_ACTIVE.store(true, Ordering::Relaxed);
                if ZOOM_OK.load(Ordering::Relaxed) {
                    WHEEL_DELTA.fetch_add(delta, Ordering::Relaxed);
                } else if let Some(press) = wheel_press(delta) {
                    // No zoom call on this build: the triggers zoom.
                    ui.push(press, now);
                }
            }
            _ => {}
        }
    }

    /// The window lost the focus: no button-up messages are coming.
    pub(crate) fn on_focus_lost() {
        let mut ui = lock(&UI);
        ui.clear();
        *lock(&DRAG_STEP) = None;
        WHEEL_DELTA.store(0, Ordering::Relaxed);
    }

    /// The map's share of one poll of the pad: the clicks' pulses, and the
    /// left drag kept fed (or let go) from the pointer.
    pub(crate) fn pad() -> MapPad {
        let mut pad = MapPad::default();
        if BASE.load(Ordering::Relaxed) == 0 {
            return pad;
        }
        let mut ui = lock(&UI);
        if !ui.sync(is_map_active()) {
            return pad;
        }
        let now = now_us();
        keep_drag(&mut ui, now);
        ui.pulses.retain(|p| {
            let age = now.saturating_sub(p.start_us);
            age < PULSE_MAX_US && (age < PULSE_MIN_US || p.polls < PULSE_MIN_POLLS)
        });
        for p in &mut ui.pulses {
            p.polls += 1;
            pad.press(p.press);
        }
        pad
    }

    impl Ui {
        /// Follows the map opening and closing; true while it is open.
        fn sync(&mut self, on_map: bool) -> bool {
            if on_map != self.on_map {
                self.clear();
                self.on_map = on_map;
                // What was queued for the map must not land on the next open.
                *lock(&DRAG_STEP) = None;
                if on_map {
                    // SAFETY: plain key state queries.
                    let down = |vk: u16| unsafe { GetAsyncKeyState(i32::from(vk)) < 0 };
                    self.swallow_lmb = down(0x01);
                    self.swallow_rmb = down(0x02);
                    self.swallow_mmb = down(0x04);
                }
            }
            on_map
        }
    }

    /// Places the map hooks when `VICTORY_MAP_MOUSE` asks for them and the image
    /// is build 1.0.2.1.
    ///
    /// # Safety
    /// `base` is the mapped title image and no title thread runs yet. Every
    /// hook's prologue is checked first, so another build gets no hook.
    pub unsafe fn install_if_asked(base: usize, size: usize, hash: &str) {
        if !requested() {
            return;
        }
        if !build_supported(hash) {
            tracing::warn!(
                build = %hash,
                "map mouse: not for this build; the mouse stays as it is (VICTORY_MAP_MOUSE=1)"
            );
            return;
        }
        if !bytes_match(base, size, MAP_UPDATE_ENTRY, &MAP_UPDATE_PROLOGUE)
            || !bytes_match(base, size, MAP_BIND_INPUT, &MAP_BIND_PROLOGUE)
            || !bytes_match(base, size, MAP_DTOR_ENTRY, &MAP_DTOR_PROLOGUE)
        {
            tracing::info!("map mouse: the map is not this build's; no mouse on the map");
            return;
        }
        BASE.store(base, Ordering::Release);
        // SAFETY: the caller's promise; `hook_entry` checks the prologue again.
        if let Err(e) = unsafe {
            callhook::hook_entry(
                base + MAP_UPDATE_ENTRY,
                &MAP_UPDATE_PROLOGUE,
                map_update_entered,
            )
        } {
            BASE.store(0, Ordering::Release);
            tracing::warn!(error = %e, "map mouse: no mouse on the map (its update differs)");
            return;
        }
        // SAFETY: as above, each checked.
        unsafe {
            if let Err(e) =
                callhook::hook_entry(base + MAP_BIND_INPUT, &MAP_BIND_PROLOGUE, map_bind_entered)
            {
                tracing::warn!(error = %e, "map mouse: map bind hook not placed");
            }
            if bytes_match(base, size, MAP_UNBIND_INPUT, &MAP_UNBIND_CHECK)
                && let Err(e) = callhook::hook_entry(
                    base + MAP_UNBIND_INPUT,
                    &MAP_UNBIND_PROLOGUE,
                    map_unbind_or_dtor_entered,
                )
            {
                tracing::warn!(error = %e, "map mouse: map unbind hook not placed");
            }
            if let Err(e) = callhook::hook_entry(
                base + MAP_DTOR_ENTRY,
                &MAP_DTOR_PROLOGUE,
                map_unbind_or_dtor_entered,
            ) {
                tracing::warn!(error = %e, "map mouse: map destructor hook not placed");
            }
        }
        if !bytes_match(
            base,
            size,
            MAP_ADD_TARGET_DELTA,
            &MAP_ADD_TARGET_DELTA_PROLOGUE,
        ) {
            tracing::warn!(
                "map mouse: the map's pan call differs: clicks only, no cursor, drag or wheel zoom"
            );
            return;
        }
        let stub = match callhook::after_stub(map_cam_returned) {
            Ok(stub) => stub,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "map mouse: map cursor, drag and zoom off (after_stub failed)"
                );
                return;
            }
        };
        MAP_CAM_AFTER.store(stub, Ordering::Relaxed);
        // SAFETY: the caller's promise; `redirect_call` checks the call's target.
        if let Err(e) = unsafe {
            callhook::redirect_call(
                base + MAP_GET_CAM_SITE,
                base + MAP_GET_CAM_TARGET,
                map_get_cam_before,
            )
        } {
            tracing::warn!(
                error = %e,
                "map mouse: map cursor, drag and zoom off (call site differs)"
            );
            return;
        }
        let zoom_ok = bytes_match(
            base,
            size,
            MAP_ZOOM_STEP_PIVOT,
            &MAP_ZOOM_STEP_PIVOT_PROLOGUE,
        );
        ZOOM_OK.store(zoom_ok, Ordering::Release);
        let raycast_ok = bytes_match(
            base,
            size,
            MAP_SCREEN_NORM_TO_WORLD,
            &MAP_SCREEN_NORM_TO_WORLD_PROLOGUE,
        );
        RAYCAST_OK.store(raycast_ok, Ordering::Release);
        let helpers_ok = bytes_match(base, size, MAP_ON_DRAG_POST, &MAP_ON_DRAG_POST_PROLOGUE)
            && bytes_match(
                base,
                size,
                MAP_SET_CURSOR_NORM,
                &MAP_SET_CURSOR_NORM_PROLOGUE,
            )
            && bytes_match(base, size, MAP_INIT_CURSOR, &MAP_INIT_CURSOR_PROLOGUE)
            && bytes_match(
                base,
                size,
                MAP_SET_CURSOR_ACTIVE,
                &MAP_SET_CURSOR_ACTIVE_PROLOGUE,
            )
            && bytes_match(base, size, MAP_MARK_PANNED, &MAP_MARK_PANNED_PROLOGUE)
            && bytes_match(base, size, MAP_MGR_RESET_IDLE, &MAP_MGR_RESET_IDLE_PROLOGUE);
        HELPERS_OK.store(helpers_ok, Ordering::Release);
        let cursor_kept = helpers_ok
            // SAFETY: the caller's promise; `redirect_call` checks the call's target.
            && match unsafe {
                callhook::redirect_call(
                    base + MAP_CENTER_CURSOR_SITE,
                    base + MAP_SET_CURSOR_NORM,
                    map_center_cursor_before,
                )
            } {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "map mouse: map cursor centring hook not placed");
                    false
                }
            };
        tracing::info!(
            at = format_args!("{:#x}", 0x1_4000_0000usize + MAP_GET_CAM_SITE),
            zoom_ok,
            raycast_ok,
            helpers_ok,
            cursor_kept,
            drag_sens = DEFAULT_MAP_DRAG_SENS,
            "map mouse: hooks installed (click = A, drag pans, wheel zooms, right click = B; VICTORY_MAP_MOUSE=1)"
        );
    }
}

#[cfg(windows)]
pub use win::install_if_asked;
#[cfg(windows)]
pub(crate) use win::{is_map_active, on_focus_lost, on_message, pad};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_takes_one_true_yes_and_on() {
        for on in ["1", "true", "TRUE", " yes ", "on", "On"] {
            assert!(switch_on(Some(on)), "{on:?}");
        }
        for off in ["0", "false", "no", "off", "", "2", "map"] {
            assert!(!switch_on(Some(off)), "{off:?}");
        }
        assert!(!switch_on(None));
    }

    #[test]
    fn only_the_supported_build_is_accepted() {
        assert!(build_supported(SUPPORTED_BUILD));
        assert!(build_supported(&SUPPORTED_BUILD.to_ascii_uppercase()));
        assert!(!build_supported(&SUPPORTED_BUILD[..16]));
        assert!(!build_supported(""));
    }

    #[test]
    fn a_client_pixel_is_a_share_of_the_map() {
        assert_eq!(map_cursor_norm(0, 0, 1920, 1080), Some([0.0, 0.0]));
        assert_eq!(map_cursor_norm(960, 540, 1920, 1080), Some([0.5, 0.5]));
        assert_eq!(map_cursor_norm(1920, 1080, 1920, 1080), Some([1.0, 1.0]));
        // Off the client area: clamped to its edge.
        assert_eq!(map_cursor_norm(-40, 2000, 1920, 1080), Some([0.0, 1.0]));
        // No client area: no map position.
        assert_eq!(map_cursor_norm(0, 0, 0, 1080), None);
        assert_eq!(map_cursor_norm(0, 0, 1920, 0), None);
    }

    #[test]
    fn a_wheel_message_turns_by_its_high_word() {
        // A `WM_MOUSEWHEEL`'s wparam: the turn in the high word, the keys and
        // buttons held in the low one.
        let wparam = |delta: i16| usize::from(delta as u16) << 16;
        assert_eq!(wheel_delta(wparam(120)), 120);
        assert_eq!(wheel_delta(wparam(-120)), -120);
        assert_eq!(wheel_delta(wparam(120) | 0x0001), 120); // MK_LBUTTON held
        // Several notches in one message, and part of one (a fine wheel).
        assert_eq!(wheel_delta(wparam(360)), 360);
        assert_eq!(wheel_delta(wparam(-30)), -30);
    }

    #[test]
    fn the_wheel_zooms_in_on_the_cursor_and_out_the_other_way() {
        // Up a notch zooms in (factor > 1), down zooms out, and the map point
        // under the cursor is the zoom's pivot.
        let cursor = [0.3, 0.7];
        let (in_factor, in_pivot) = map_zoom(120, cursor).expect("one notch in");
        let (out_factor, out_pivot) = map_zoom(-120, cursor).expect("one notch out");
        assert!(in_factor > 1.0, "up must zoom in");
        assert!(out_factor < 1.0, "down must zoom out");
        assert!((in_factor * out_factor - 1.0).abs() < 1e-5);
        assert_eq!(in_pivot, [0.3, 0.7, 0.0, 0.0]);
        assert_eq!(out_pivot, [0.3, 0.7, 0.0, 0.0]);
        // More notches, more zoom; twelve a message is the most.
        assert!(zoom_factor(360).unwrap() > zoom_factor(120).unwrap());
        assert_eq!(zoom_factor(120 * 100), zoom_factor(120 * 12));
        assert_eq!(zoom_factor(0), None);
        assert_eq!(map_zoom(0, cursor), None);
    }

    #[test]
    fn a_click_presses_the_pads_button() {
        // Left on release (a drag is not a click), middle X on press (it never
        // drags), right B on press, the side buttons LB and RB on press.
        assert_eq!(click_press(MapButton::Left, false), Some(Press::A));
        assert_eq!(click_press(MapButton::Left, true), None);
        assert_eq!(click_press(MapButton::Middle, true), Some(Press::X));
        assert_eq!(click_press(MapButton::Middle, false), None);
        assert_eq!(click_press(MapButton::Right, true), Some(Press::B));
        assert_eq!(click_press(MapButton::Right, false), None);
        assert_eq!(
            click_press(MapButton::Side1, true),
            Some(Press::LeftShoulder)
        );
        assert_eq!(
            click_press(MapButton::Side2, true),
            Some(Press::RightShoulder)
        );
        assert_eq!(click_press(MapButton::Side1, false), None);

        // Each press becomes its pad bit, and only its bit.
        for (press, bit) in [
            (
                Press::A,
                MapPad {
                    a: true,
                    ..Default::default()
                },
            ),
            (
                Press::B,
                MapPad {
                    b: true,
                    ..Default::default()
                },
            ),
            (
                Press::X,
                MapPad {
                    x: true,
                    ..Default::default()
                },
            ),
            (
                Press::LeftShoulder,
                MapPad {
                    left_shoulder: true,
                    ..Default::default()
                },
            ),
            (
                Press::RightShoulder,
                MapPad {
                    right_shoulder: true,
                    ..Default::default()
                },
            ),
            (
                Press::LeftTrigger,
                MapPad {
                    left_trigger: true,
                    ..Default::default()
                },
            ),
            (
                Press::RightTrigger,
                MapPad {
                    right_trigger: true,
                    ..Default::default()
                },
            ),
        ] {
            let mut pad = MapPad::default();
            pad.press(press);
            assert_eq!(pad, bit, "{press:?}");
        }
    }

    #[test]
    fn a_wheel_message_presses_one_trigger_by_the_way_it_turns() {
        assert_eq!(wheel_press(120), Some(Press::RightTrigger));
        assert_eq!(wheel_press(360), Some(Press::RightTrigger));
        assert_eq!(wheel_press(30), Some(Press::RightTrigger));
        assert_eq!(wheel_press(-120), Some(Press::LeftTrigger));
        assert_eq!(wheel_press(-240), Some(Press::LeftTrigger));
        assert_eq!(wheel_press(0), None);
        // A press pushed again while its pulse runs starts that pulse again:
        // quick turns hold the trigger, they do not queue presses.
        let mut ui = Ui::new();
        ui.push(Press::RightTrigger, 0);
        ui.push(Press::RightTrigger, 10);
        assert_eq!(ui.pulses.len(), 1);
        assert_eq!(ui.pulses[0].start_us, 10);
    }

    #[test]
    fn the_pointer_is_let_go_once_per_open_and_taken_once_per_close() {
        let mut handoff = PointerHandoff::default();
        // Captured when the map opens: let go once.
        assert_eq!(handoff.sync(true, true), PointerChange::Release);
        assert_eq!(handoff.sync(true, false), PointerChange::None);
        assert_eq!(handoff.sync(true, true), PointerChange::None);
        // The map closes: take it back once.
        assert_eq!(handoff.sync(false, false), PointerChange::Take);
        assert_eq!(handoff.sync(false, false), PointerChange::None);
        assert_eq!(handoff.sync(false, true), PointerChange::None);

        // A second open/close cycle does the same again.
        assert_eq!(handoff.sync(true, true), PointerChange::Release);
        assert_eq!(handoff.sync(false, true), PointerChange::Take);

        // A map that opens with nothing captured releases nothing, so nothing
        // is taken back.
        let mut uncaptured = PointerHandoff::default();
        assert_eq!(uncaptured.sync(true, false), PointerChange::None);
        assert_eq!(uncaptured.sync(false, false), PointerChange::None);
        assert_eq!(uncaptured.sync(false, true), PointerChange::None);

        // The capture went away while the map was open: nothing to take back.
        let mut lost = PointerHandoff::default();
        assert_eq!(lost.sync(true, true), PointerChange::Release);
        lost.forget();
        assert_eq!(lost.sync(false, false), PointerChange::None);
    }

    #[test]
    fn a_short_press_is_no_drag() {
        let mut ui = Ui::new();
        ui.begin_drag(Pointer {
            x: 100,
            y: 100,
            norm: [0.5, 0.5],
        });
        assert_eq!(
            ui.moved(Pointer {
                x: 102,
                y: 102,
                norm: [0.5, 0.5]
            }),
            None
        );
        assert!(!ui.end_drag().expect("the press was held"));
    }

    #[test]
    fn a_long_move_drags_from_the_origin_then_steps() {
        let mut ui = Ui::new();
        ui.begin_drag(Pointer {
            x: 100,
            y: 100,
            norm: [0.1, 0.1],
        });
        assert_eq!(
            ui.moved(Pointer {
                x: 105,
                y: 100,
                norm: [0.2, 0.1]
            }),
            Some((5, 0, [0.1, 0.1]))
        );
        assert_eq!(
            ui.moved(Pointer {
                x: 107,
                y: 103,
                norm: [0.3, 0.2]
            }),
            Some((2, 3, [0.2, 0.1]))
        );
    }

    #[test]
    fn a_held_drag_pans_on_every_move_until_the_button_is_released() {
        let at = |x, y| Pointer {
            x,
            y,
            norm: [x as f32 / 200.0, y as f32 / 200.0],
        };
        let mut ui = Ui::new();
        ui.begin_drag(at(100, 100));
        assert!(ui.dragging());
        // Short of the threshold: no pan yet, and still a click's press.
        assert_eq!(ui.moved(at(102, 101)), None);
        // Past it: the move from the press pans, and so does every move after
        // it for as long as the button is held — not one pulse per press.
        assert_eq!(ui.moved(at(110, 100)), Some((10, 0, [0.5, 0.5])));
        assert_eq!(ui.moved(at(115, 104)), Some((5, 4, [0.55, 0.5])));
        assert_eq!(ui.moved(at(120, 104)), Some((5, 0, [0.575, 0.52])));
        // Letting go ends the pan; a release with no drag in it is a click.
        assert_eq!(ui.end_drag(), Some(true));
        assert!(!ui.dragging());
        assert_eq!(ui.moved(at(130, 104)), None);
        assert_eq!(ui.end_drag(), None);
    }

    #[test]
    fn losing_the_drag_ends_it() {
        // The focus went, the map closed, or the button came up where no
        // button-up message was coming: the pan is gone, and the release is
        // not a click (it was a drag).
        let mut ui = Ui::new();
        ui.begin_drag(Pointer {
            x: 100,
            y: 100,
            norm: [0.1, 0.1],
        });
        assert!(
            ui.moved(Pointer {
                x: 120,
                y: 100,
                norm: [0.2, 0.1]
            })
            .is_some()
        );
        ui.clear();
        assert!(!ui.dragging());
        assert_eq!(
            ui.moved(Pointer {
                x: 140,
                y: 100,
                norm: [0.4, 0.1]
            }),
            None
        );
        assert_eq!(ui.end_drag(), None);

        // A release outside the map is the same: the drag ends, no click.
        ui.begin_drag(Pointer {
            x: 100,
            y: 100,
            norm: [0.1, 0.1],
        });
        let _ = ui.moved(Pointer {
            x: 110,
            y: 100,
            norm: [0.2, 0.1],
        });
        assert_eq!(ui.end_drag(), Some(true));
    }

    #[test]
    fn the_middle_button_presses_x_and_never_drags() {
        // A middle press is X, on the press itself; its release presses
        // nothing else.
        assert_eq!(click_press(MapButton::Middle, true), Some(Press::X));
        assert_eq!(click_press(MapButton::Middle, false), None);
        // The press that the window's middle-button message makes is one X
        // pulse, and it starts no pan (only the left button has a drag).
        let mut ui = Ui::new();
        ui.press_button(MapButton::Middle, 0);
        assert!(!ui.dragging());
        assert_eq!(ui.pulses.len(), 1);
        assert_eq!(ui.pulses[0].press, Press::X);
        // Moves with no left press held make no pan step at all.
        assert_eq!(
            ui.moved(Pointer {
                x: 40,
                y: 40,
                norm: [0.2, 0.2]
            }),
            None
        );
        assert_eq!(ui.end_drag(), None);
        // A middle click must not swallow its X press while the left button
        // pans: both go their own way.
        ui.begin_drag(Pointer {
            x: 100,
            y: 100,
            norm: [0.1, 0.1],
        });
        let _ = ui.moved(Pointer {
            x: 110,
            y: 100,
            norm: [0.2, 0.1],
        });
        ui.press_button(MapButton::Middle, 10);
        assert!(ui.dragging());
        assert!(
            ui.pulses
                .iter()
                .any(|p| p.press == Press::X && p.start_us == 10),
            "a middle click still presses X while the left button pans"
        );
        // The press becomes the pad's X bit, and only that.
        let mut pad = MapPad::default();
        pad.press(Press::X);
        assert_eq!(
            pad,
            MapPad {
                x: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_drag_turns_with_the_map_and_scales_with_its_zoom() {
        // Left drag moves the map right; a map turned 90 degrees up instead.
        let d = map_drag_world_delta(10, 0, 0.0, 1.0);
        assert!((d[0] + 10.0 * DEFAULT_MAP_DRAG_SENS).abs() < 1e-4 && d[1].abs() < 1e-4);
        let d = map_drag_world_delta(10, 0, 90.0, 1.0);
        assert!(d[0].abs() < 1e-3 && (d[1] - 10.0 * DEFAULT_MAP_DRAG_SENS).abs() < 1e-3);
        // Zoomed in twice as far: the same drag moves half the world.
        let near = map_drag_world_delta(10, 0, 0.0, 1.0);
        let far = map_drag_world_delta(10, 0, 0.0, 2.0);
        assert!((near[0] / far[0] - 2.0).abs() < 1e-4);
        // No move, no delta; a nonsense zoom falls back to 1.
        assert_eq!(map_drag_world_delta(0, 0, 0.0, 1.0), [0.0, 0.0]);
        assert_eq!(
            map_drag_world_delta(10, 0, 0.0, f32::NAN),
            map_drag_world_delta(10, 0, 0.0, 1.0)
        );
    }

    #[test]
    fn a_drag_ray_stays_in_the_part_of_the_map_that_unprojects() {
        // Both inside: unchanged.
        assert_eq!(
            clamp_drag_ray_pair([0.4, 0.4], [0.6, 0.6]),
            ([0.4, 0.4], [0.6, 0.6])
        );
        // One outside: a short pair around the middle, same direction.
        let (a, b) = clamp_drag_ray_pair([0.0, 0.0], [0.4, 0.4]);
        assert!(a[0] < 0.5 && a[1] < 0.5 && b[0] > 0.5 && b[1] > 0.5);
        assert!((b[0] - a[0] - 0.4).abs() < 1e-6);
        assert!((b[1] - a[1] - 0.4).abs() < 1e-6);
    }
}
