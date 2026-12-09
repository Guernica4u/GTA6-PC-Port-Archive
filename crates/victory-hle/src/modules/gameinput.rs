//! `gameinput.dll`: input devices from the host. Gamepads come from XInput
//! (host slots 0-3); while none is connected, the keyboard drives one
//! stand-in gamepad (`FALLBACK_BUTTONS`, or the player's bindings with the
//! keyboard and mouse layer on: `victory_core::bindings`). The keyboard is a
//! device of its own too. A poll thread turns host state into readings (a new
//! one per change) and runs device callbacks on connect and disconnect.
#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};
use victory_core::bindings::{Action, Bindings};
use victory_core::pad::{fallback_key, PadControl};

mod hid;
#[cfg(windows)]
pub mod mousehook;
/// Raw Input mouse counts for the KB+M layer (`VICTORY_MOUSE_RAW`).
#[cfg(windows)]
mod rawmouse;

// ---------------------------------------------------------------------------
// The loader's USB DualSense audio-haptics stream and the HID rumble writer
// live either side of the crate border (haptics is in `victory-loader`, the
// HID pad reader here). These two switches are the whole bridge: the loader
// says when its 4-channel WASAPI stream owns the actuators, and hands over a
// sink for the title's `SetRumbleState` levels so scalar rumble can be fused
// into that stream instead of switching the controller to HID rumble
// emulation (which mutes USB audio haptics — see gamingwithhomie/larp#1909).
// ---------------------------------------------------------------------------

/// Whether the loader's 4-channel USB DualSense audio-haptics stream is
/// streaming right now. While it is, HID rumble keeps the DualSense's
/// mode-select bits clear so the hardware does not mute USB channels 3 and 4.
static USB_HAPTICS_STREAMING: AtomicBool = AtomicBool::new(false);

/// Called by the loader's `haptics` module when its WASAPI stream starts or stops.
pub fn set_usb_haptics_streaming(on: bool) {
    USB_HAPTICS_STREAMING.store(on, Ordering::Release);
}

/// Whether USB audio haptics currently owns a wired DualSense's actuators.
pub fn usb_haptics_streaming() -> bool {
    USB_HAPTICS_STREAMING.load(Ordering::Acquire)
}

/// A sink for `SetRumbleState` motor levels (each `0.0..=1.0`) while USB audio
/// haptics streams: the loader's haptics module fuses them into the 48 kHz
/// actuator waveform.
pub type RumbleSink = fn(low: f32, high: f32);

static RUMBLE_SINK: AtomicUsize = AtomicUsize::new(0);

/// Registers (or with `None`, clears) the rumble sink; called by the loader's
/// `haptics` module when its hook is installed.
pub fn set_rumble_sink(sink: Option<RumbleSink>) {
    RUMBLE_SINK.store(sink.map_or(0, |f| f as usize), Ordering::Release);
}

/// The registered sink, if any.
pub(crate) fn rumble_sink() -> Option<RumbleSink> {
    let at = RUMBLE_SINK.load(Ordering::Acquire);
    // SAFETY: only `set_rumble_sink` stores, and only a real `fn(f32, f32)`
    // address it was given; a cleared sink is zero and never transmuted.
    (at != 0).then(|| unsafe { std::mem::transmute::<usize, RumbleSink>(at) })
}

/// Feeds one `WM_INPUT` message to the KB+M raw sink. No-op unless the layer
/// registered it (`VICTORY_KBM_GTA=1` and `VICTORY_MOUSE_RAW` not zero).
#[cfg(windows)]
pub(crate) fn raw_mouse_input(lparam: isize) {
    rawmouse::input(lparam);
}

/// The documented errors.
pub const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

/// Input kinds (bits) our devices have.
const KEYBOARD_KIND: u32 = 0x10;
const GAMEPAD_KIND: u32 = 0x4_0000;
/// Device status of a connected device: connected, input enabled.
const STATUS_CONNECTED: u32 = 0x3;
const ASYNC_ENUMERATION: u32 = 1;

/// Gamepad buttons; the title maps each bit to one of its pad buttons.
/// The four bits `vehicle` composes at the wheel are `pub(crate)`.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
pub(crate) const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
pub(crate) const LEFT_SHOULDER: u32 = 0x400;
pub(crate) const RIGHT_SHOULDER: u32 = 0x800;
pub(crate) const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// Devices: host pad slots, the keyboard's stand-in pad, the keyboard.
const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const DEVICES: usize = PADS + 2;

/// Readings kept per device for next/previous lookups.
const HISTORY: usize = 256;
const POLL: Duration = Duration::from_millis(8);

/// The keyboard's stand-in gamepad (virtual key, button); README lists it.
/// Sticks: W/A/S/D left, I/J/K/L right; triggers Z and C. The keys are
/// [`victory_core::pad::fallback_key`]'s, which anything that shows a
/// control to the player reads, so the input and the prompts agree.
const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (fallback_key(PadControl::Menu), MENU), // Esc
    (fallback_key(PadControl::View), VIEW), // Tab
    (fallback_key(PadControl::A), A),       // Enter
    (fallback_key(PadControl::B), B),       // Backspace
    (fallback_key(PadControl::X), X),
    (fallback_key(PadControl::Y), Y),
    (fallback_key(PadControl::Up), UP), // arrows
    (fallback_key(PadControl::Down), DOWN),
    (fallback_key(PadControl::Left), LEFT),
    (fallback_key(PadControl::Right), RIGHT),
    (fallback_key(PadControl::LeftShoulder), LEFT_SHOULDER),
    (fallback_key(PadControl::RightShoulder), RIGHT_SHOULDER),
    (fallback_key(PadControl::LeftStick), LEFT_STICK),
    (fallback_key(PadControl::RightStick), RIGHT_STICK),
];

/// Whether GTA mouse-look lock (`~` / `F2`) is currently active; read by
/// `lifecycle` on `WM_SETCURSOR` to auto-hide the Windows cursor inside the
/// game window's client area while locked.
#[cfg(windows)]
static CURSOR_LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the cursor is auto-hidden because a physical controller is actively
/// being used; cleared on real mouse movement or clicks via [`note_mouse_activity`].
#[cfg(windows)]
static GAMEPAD_CURSOR_HIDDEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether a physical controller reading has intentional user input (above a
/// small deadzone so idle stick drift does not hide the cursor while using KBM).
fn pad_has_activity(pad: &PadState) -> bool {
    pad.buttons != 0
        || pad.left_trigger > 0.15
        || pad.right_trigger > 0.15
        || pad.left_x.abs() > 0.25
        || pad.left_y.abs() > 0.25
        || pad.right_x.abs() > 0.25
        || pad.right_y.abs() > 0.25
}

/// Whether an axis reading is a real push this sample: above the deadzone and
/// either newly above it or moved by at least this much since the last sample.
/// A resting stick's drift, a release back to zero and a held control's
/// unchanged packet are not.
#[cfg(windows)]
fn axis_activity(before: f32, now: f32, deadzone: f32) -> bool {
    now.is_finite()
        && before.is_finite()
        && now.abs() > deadzone
        && (before.abs() <= deadzone || (now - before).abs() >= 0.04)
}

/// Whether the pad reading changed in a way that is the player's own input this
/// sample: a newly pressed button, a trigger or stick pushed past its deadzone
/// or moved on. Held controls, drift and releases are not new activity, so
/// prompts stay with the device the player is actually using (#658).
#[cfg(windows)]
fn pad_activity(before: &PadState, now: &PadState) -> bool {
    now.buttons & !before.buttons != 0
        || axis_activity(before.left_trigger, now.left_trigger, 0.15)
        || axis_activity(before.right_trigger, now.right_trigger, 0.15)
        || [
            (before.left_x, now.left_x),
            (before.left_y, now.left_y),
            (before.right_x, now.right_x),
            (before.right_y, now.right_y),
        ]
        .into_iter()
        .any(|(before, now)| axis_activity(before, now, 0.25))
}

/// The keyboard's keys held at the last poll: prompts switch to the keyboard
/// and mouse on a *new* press, not while a key stays held, so a held key cannot
/// keep re-taking the prompts from a pad the player picked up (#658).
#[cfg(windows)]
static KEY_WAS_HELD: Mutex<[bool; 256]> = Mutex::new([false; 256]);

/// Whether `held` holds a gameplay key that was not held at the last poll; the
/// new held set is remembered. A key released and pressed again counts again.
#[cfg(windows)]
fn new_key_press(held: &[u8]) -> bool {
    let mut was = KEY_WAS_HELD.lock().unwrap_or_else(|e| e.into_inner());
    let mut current = [false; 256];
    let mut pressed = false;
    for &vk in held {
        if !is_gameplay_key(vk) {
            continue;
        }
        let at = usize::from(vk);
        current[at] = true;
        if !was[at] {
            pressed = true;
        }
    }
    *was = current;
    pressed
}

/// How long a tap the title has not read yet stays reported as held. The
/// title reads the held keys once a frame, so a press and release that both
/// land between two reads must wait for the next one; the bound keeps a tap no
/// one reads (a paused or busy title) from sticking.
const TAP_HOLD: Duration = Duration::from_millis(100);

/// The most unread taps the latch keeps at once: a tap is one key going down
/// and up between two reads, so this many at once is a stuck keyboard, not
/// play.
const MOST_TAPS: usize = 8;

/// A press and a release that both landed between two reads of the title's.
/// The title samples the held keys once a frame (its current reading), so all
/// it would see is the release. The latch reports the key held once more,
/// until the title reads a reading or [`TAP_HOLD`] passes after the release,
/// whichever comes first: a short tap is never lost, and one no one reads does
/// not stick. Allocation-free and bounded (`MOST_TAPS` keys, 256 virtual keys).
struct TapLatch {
    /// Keys held at the last sample.
    down: [bool; 256],
    /// Keys pressed since the title last read a reading.
    unread: [bool; 256],
    /// The state of the press of a key in `unread` (scan code and character).
    pressed: [KeyState; 256],
    /// The unread presses already released: reported held until read.
    taps: [KeyState; MOST_TAPS],
    taps_len: usize,
    /// When the oldest of `taps` was released (the [`TAP_HOLD`] clock).
    released_at: Option<Instant>,
    /// The title's reads seen at the last sample.
    reads: u64,
}

impl Default for TapLatch {
    fn default() -> Self {
        TapLatch {
            down: [false; 256],
            unread: [false; 256],
            pressed: std::array::from_fn(|_| KeyState::default()),
            taps: [KeyState::default(); MOST_TAPS],
            taps_len: 0,
            released_at: None,
            reads: 0,
        }
    }
}

impl TapLatch {
    /// Samples the host's held `keys`, the number of readings the title has
    /// read so far, and the time. `keys` becomes what to publish: the held
    /// keys plus the unread taps still within [`TAP_HOLD`].
    fn sample(&mut self, keys: &mut Vec<KeyState>, reads: u64, now: Instant) {
        // The title read a reading since the last sample: it saw every key
        // held then, and every tap was held for it.
        if reads != self.reads {
            self.reads = reads;
            self.unread = [false; 256];
            self.let_go();
        }
        // A tap the title did not come back for in time is dropped: the next
        // sample publishes the release, and nothing sticks.
        if self
            .released_at
            .is_some_and(|at| now.saturating_duration_since(at) >= TAP_HOLD)
        {
            self.let_go();
        }
        let mut held = [false; 256];
        for key in keys.iter() {
            let at = usize::from(key.virtual_key);
            held[at] = true;
            if !self.down[at] {
                self.unread[at] = true;
                self.pressed[at] = *key;
            }
        }
        // A press released before the title read it is a tap: the release has
        // to keep reporting the press for it.
        for vk in 0..256 {
            if !self.down[vk] || held[vk] || !self.unread[vk] {
                continue;
            }
            self.unread[vk] = false;
            let key = self.pressed[vk];
            if self.taps_len < MOST_TAPS
                && !self.taps[..self.taps_len]
                    .iter()
                    .any(|tap| tap.virtual_key == key.virtual_key)
            {
                self.taps[self.taps_len] = key;
                self.taps_len += 1;
                self.released_at.get_or_insert(now);
            }
        }
        self.down = held;
        for i in 0..self.taps_len {
            let tap = self.taps[i];
            // A key pressed again is reported by the press itself.
            if !held[usize::from(tap.virtual_key)] {
                keys.push(tap);
            }
        }
    }

    /// Forgets the unread taps: the title read them, or they waited too long.
    fn let_go(&mut self) {
        self.taps_len = 0;
        self.released_at = None;
    }
}

#[cfg(windows)]
fn note_device(device: victory_core::pad::ActiveDevice) {
    if victory_core::pad::note_input_device(device) {
        tracing::info!(?device, "prompts: active input device changed");
    }
}

/// Clears controller-driven cursor hiding when the user moves or clicks the
/// mouse inside the game window. Returns `true` if the cursor was hidden for
/// controller input and should be restored immediately.
#[cfg(windows)]
pub(crate) fn note_mouse_activity() -> bool {
    if !overlay_captured() {
        note_device(victory_core::pad::ActiveDevice::KeyboardMouse);
    }
    GAMEPAD_CURSOR_HIDDEN.swap(false, Ordering::AcqRel)
}

/// Whether `vk` is a gameplay key (excluding overlay / function hotkeys like
/// F1/F3/F6-F12 so toggling the overlay never flips prompts from gamepad to KBM).
#[cfg(windows)]
fn is_gameplay_key(vk: u8) -> bool {
    // Exclude F1..=F12 (0x70..=0x7B), PrintScreen/ScrollLock/Pause (0x2C, 0x91, 0x13),
    // and lock toggle keys (CapsLock/NumLock).
    !(0x70..=0x7B).contains(&vk) && !matches!(vk, 0x13 | 0x14 | 0x2C | 0x90 | 0x91)
}

/// Returns true while GTA mouse-look lock (`~` / `F2`), Free-Cam flight mouse
/// aim, or active physical controller input should hide the cursor inside the
/// client area. Always false while the overlay menu is open so the cursor stays visible.
#[cfg(windows)]
pub(crate) fn cursor_locked() -> bool {
    !victory_gpu::overlay::feed::menu_open()
        && (CURSOR_LOCKED.load(Ordering::Relaxed)
            || GAMEPAD_CURSOR_HIDDEN.load(Ordering::Relaxed)
            || victory_gpu::overlay::feed::freecam_enabled())
}

/// Whether the overlay's menu or the in-world phone YouTube app has input:
/// the title then reads nothing held.
fn overlay_captured() -> bool {
    #[cfg(windows)]
    {
        victory_gpu::overlay::captured() || victory_gpu::phone_screen::is_capturing_input()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
static SWALLOW_B_UNTIL_RELEASE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Translates physical gamepad input into virtual cursor / scroll / click /
/// back / search / play-pause events for the in-world phone YouTube app.
#[cfg(windows)]
fn drive_phone_pad(pad: PadState) {
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    use victory_gpu::phone_screen::{self, PhoneInput};

    struct Prev {
        buttons: u32,
        last_tick: Instant,
    }
    static PREV: Mutex<Option<Prev>> = Mutex::new(None);

    let now = Instant::now();
    let mut guard = PREV.lock().unwrap_or_else(|e| e.into_inner());
    let prev = guard.get_or_insert(Prev {
        buttons: pad.buttons,
        last_tick: now,
    });
    let dt = now.saturating_duration_since(prev.last_tick).as_secs_f32().clamp(0.001, 0.05);
    prev.last_tick = now;

    // Left stick moves virtual cursor smoothly across the phone screen.
    let lx = if pad.left_x.abs() > 0.16 { pad.left_x } else { 0.0 };
    let ly = if pad.left_y.abs() > 0.16 { -pad.left_y } else { 0.0 };
    if lx != 0.0 || ly != 0.0 {
        let speed = 0.75; // full screen width in ~1.3s
        let (nx, ny) = phone_screen::move_cursor_delta(lx * speed * dt, ly * speed * dt);
        phone_screen::push_input(PhoneInput::MouseMove { nx, ny });
    }

    // Right stick Y or D-Pad Up/Down scrolls YouTube.
    let mut scroll = 0i32;
    if pad.right_y.abs() > 0.18 {
        scroll += (pad.right_y * 900.0 * dt) as i32;
    }
    if pad.buttons & UP != 0 {
        scroll += (650.0 * dt) as i32;
    }
    if pad.buttons & DOWN != 0 {
        scroll -= (650.0 * dt) as i32;
    }
    if scroll != 0 {
        phone_screen::push_input(PhoneInput::PadScroll(scroll));
    }

    let pressed = pad.buttons & !prev.buttons;
    let released = prev.buttons & !pad.buttons;

    if pressed & A != 0 {
        phone_screen::push_input(PhoneInput::PadClick(true));
    }
    if released & A != 0 {
        phone_screen::push_input(PhoneInput::PadClick(false));
    }
    if pressed & X != 0 {
        phone_screen::push_input(PhoneInput::PadSearch);
    }
    if pressed & Y != 0 {
        phone_screen::push_input(PhoneInput::PadPlayPause);
    }
    if pressed & LEFT != 0 {
        phone_screen::push_input(PhoneInput::Key { vk: 0x25, down: true });
        phone_screen::push_input(PhoneInput::Key { vk: 0x25, down: false });
    }
    if pressed & RIGHT != 0 {
        phone_screen::push_input(PhoneInput::Key { vk: 0x27, down: true });
        phone_screen::push_input(PhoneInput::Key { vk: 0x27, down: false });
    }
    // Press B: go back in YouTube history if available, otherwise close YouTube
    // back to the phone home screen. Mask B from reaching GTA until released so
    // closing YouTube never accidentally puts the phone away too.
    if pressed & B != 0 {
        SWALLOW_B_UNTIL_RELEASE.store(true, Ordering::Release);
        phone_screen::push_input(PhoneInput::PadBack);
    }
    if pressed & VIEW != 0 {
        phone_screen::set_youtube_open(false);
    }

    prev.buttons = pad.buttons;
}

/// Drives the controller-first floating Mod Menu (`victory_gpu::overlay::modmenu`)
/// and live controller bind capture from the primary physical gamepad (slot 0).
///
/// - When bind capture is active (F1 → HUD & Overlay), captures the next single
///   button or 2-button combo and masks buttons from reaching the game.
/// - Otherwise, detects the user's bound toggle button/combo and, while the Mod
///   Menu is open, translates D-Pad (with hold-repeat), A, and B into menu
///   navigation while masking only those navigation/toggle buttons so sticks
///   and triggers remain free for movement and driving.
#[cfg(windows)]
fn drive_modmenu_pad(pad: &mut PadState, captured: bool, phone_capturing: bool) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use victory_gpu::overlay::modmenu::{self, Nav};

    struct ModPad {
        prev_buttons: u32,
        swallow_until_release: u32,
        repeat_dir: Option<(u32, Instant, Instant)>,
    }
    static MOD_PAD: Mutex<ModPad> = Mutex::new(ModPad {
        prev_buttons: 0,
        swallow_until_release: 0,
        repeat_dir: None,
    });

    let raw = pad.buttons;
    let mut st = MOD_PAD.lock().unwrap_or_else(|e| e.into_inner());

    // Live controller bind capture in F1 -> HUD & Overlay runs even while F1 captures input.
    if modmenu::is_capturing_bind() {
        let committed = modmenu::feed_bind_capture(raw);
        if committed {
            st.swallow_until_release |= raw;
        }
        st.prev_buttons = raw;
        st.repeat_dir = None;
        pad.buttons = 0;
        return;
    }

    // Release any previously swallowed buttons once physically let go.
    st.swallow_until_release &= raw;

    if captured || phone_capturing || !modmenu::is_enabled() {
        st.repeat_dir = None;
        st.prev_buttons = raw;
        pad.buttons &= !st.swallow_until_release;
        return;
    }

    let bind = modmenu::bind_mask();
    let combo_now = (raw & bind) == bind;
    let combo_prev = (st.prev_buttons & bind) == bind;
    if combo_now && !combo_prev {
        modmenu::push_nav(Nav::Toggle);
        st.swallow_until_release |= bind;
        st.repeat_dir = None;
        st.prev_buttons = raw;
        pad.buttons &= !st.swallow_until_release;
        return;
    }

    if modmenu::is_open() {
        let now = Instant::now();
        let pressed = raw & !st.prev_buttons;

        if pressed & A != 0 {
            modmenu::push_nav(Nav::Confirm);
            st.swallow_until_release |= A;
        }
        if pressed & B != 0 {
            let still_open = modmenu::push_nav(Nav::Back);
            st.swallow_until_release |= B;
            if !still_open {
                st.repeat_dir = None;
            }
        }

        if modmenu::is_open() {
            const DIRS: [(u32, Nav); 4] = [
                (UP, Nav::Up),
                (DOWN, Nav::Down),
                (LEFT, Nav::Left),
                (RIGHT, Nav::Right),
            ];
            let mut fired_edge = false;
            for &(bit, nav) in &DIRS {
                if pressed & bit != 0 {
                    modmenu::push_nav(nav);
                    st.repeat_dir = Some((bit, now, now));
                    st.swallow_until_release |= bit;
                    fired_edge = true;
                    break;
                }
            }
            if !fired_edge
                && let Some((bit, started, last)) = st.repeat_dir
            {
                if raw & bit == 0 {
                    st.repeat_dir = None;
                } else {
                    let held_for = now.saturating_duration_since(started);
                    if held_for >= Duration::from_millis(300) {
                        let interval = if held_for >= Duration::from_millis(700) {
                            Duration::from_millis(50)
                        } else {
                            Duration::from_millis(95)
                        };
                        if now.saturating_duration_since(last) >= interval {
                            if let Some(&(_, nav)) = DIRS.iter().find(|&&(b, _)| b == bit) {
                                modmenu::push_nav(nav);
                            }
                            st.repeat_dir = Some((bit, started, now));
                        }
                    }
                }
            }
        }

        // Mask navigation buttons from the game while the Mod Menu is open,
        // leaving sticks, triggers, bumpers, X/Y, Menu/View free for gameplay.
        pad.buttons &= !(UP | DOWN | LEFT | RIGHT | A | B | st.swallow_until_release);
    } else {
        st.repeat_dir = None;
        pad.buttons &= !st.swallow_until_release;
    }

    st.prev_buttons = raw;
}

/// Parses an opt-in boolean environment variable (`1`, `true`, `yes`, `on`,
/// ignoring surrounding whitespace and ASCII case).
fn parse_env_flag(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// GTA V PC-style keyboard + mouse stand-in pad (`VICTORY_KBM_GTA=1`).
/// Off by default so the existing keyboard table and tests stay unchanged.
fn gta_kbm() -> bool {
    victory_core::bindings::enabled()
}

/// Mouse-look sensitivity multiplier for `VICTORY_KBM_GTA=1`
/// (`VICTORY_MOUSE_SENS`, default `1.0`).
#[cfg(windows)]
fn mouse_sens() -> f32 {
    static SENS: LazyLock<f32> = LazyLock::new(|| {
        std::env::var("VICTORY_MOUSE_SENS")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0)
    });
    *SENS
}

/// Invert mouse Y axis for `VICTORY_KBM_GTA=1` (`VICTORY_MOUSE_INVERT_Y=1`).
#[cfg(windows)]
fn mouse_invert_y() -> bool {
    static INVERT: LazyLock<bool> =
        LazyLock::new(|| std::env::var("VICTORY_MOUSE_INVERT_Y").is_ok_and(|v| parse_env_flag(&v)));
    *INVERT
}

/// Exponentially smoothed mouse-delta to right-stick velocity converter.
///
/// The poll loop runs at 125 Hz (8 ms) while 3D gameplay may render at low
/// framerates (~5 FPS). A 45 ms half-life keeps flicks alive long enough for
/// the next rendered frame to sample them while settling cleanly to zero.
#[cfg(any(windows, test))]
#[derive(Default)]
struct MouseLook {
    vx: f32,
    vy: f32,
}

#[cfg(any(windows, test))]
impl MouseLook {
    const BASE_SENS: f32 = 0.022;
    const HALF_LIFE_SECS: f32 = 0.045;
    const DEADZONE: f32 = 0.015;

    fn reset(&mut self) {
        self.vx = 0.0;
        self.vy = 0.0;
    }

    fn step(&mut self, dx: i32, dy: i32, dt: Duration, sens: f32, invert_y: bool) -> (f32, f32) {
        let dt_secs = dt.as_secs_f32().clamp(0.001, 0.25);
        let decay = 0.5_f32.powf(dt_secs / Self::HALF_LIFE_SECS);
        let scale = Self::BASE_SENS * sens;
        let y_sign = if invert_y { 1.0 } else { -1.0 };
        self.vx = (self.vx * decay + dx as f32 * scale).clamp(-1.0, 1.0);
        self.vy = (self.vy * decay + dy as f32 * scale * y_sign).clamp(-1.0, 1.0);
        // Only snap tiny residual decay to zero at rest so low-sensitivity
        // 1-pixel movements are never dropped.
        if dx == 0 && self.vx.abs() < Self::DEADZONE {
            self.vx = 0.0;
        }
        if dy == 0 && self.vy.abs() < Self::DEADZONE {
            self.vy = 0.0;
        }
        (self.vx, self.vy)
    }
}

/// The mouse buttons a binding can name, as virtual keys: left, right,
/// middle, and the two side buttons.
const MOUSE_KEYS: [u8; 5] = [0x01, 0x02, 0x04, 0x05, 0x06];

/// The mouse wheel as keys a binding can name (`WheelUp` / `WheelDown`,
/// virtual keys 0x0E / 0x0F). One notch is one press of the key, held for
/// [`WheelPresses::HOLD`] and let go for [`WheelPresses::GAP`], so a title that
/// reads its input once a frame sees every press and every release (#689).
const KEY_WHEEL_UP: u8 = 0x0E;
const KEY_WHEEL_DOWN: u8 = 0x0F;
/// Wheel units (one notch is 120) the window was sent since the last poll.
#[cfg(any(windows, test))]
static WHEEL_MOVED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// `VICTORY_WHEEL_KEYS=0`: the wheel is not a key (the old behaviour).
#[cfg(windows)]
fn wheel_keys_enabled() -> bool {
    static ON: LazyLock<bool> =
        LazyLock::new(|| std::env::var("VICTORY_WHEEL_KEYS").map_or(true, |v| v.trim() != "0"));
    *ON
}

/// The title's window was sent a turn of the mouse wheel (`WM_MOUSEWHEEL`).
#[cfg(windows)]
pub(crate) fn wheel_moved(delta: i16) {
    WHEEL_MOVED.fetch_add(i32::from(delta), Ordering::Relaxed);
}

/// The wheel keys' press state: each notch is a press held [`Self::HOLD`],
/// then let go for [`Self::GAP`] before the next, so both a press and a release
/// land in some frame's input.
#[cfg(any(windows, test))]
#[derive(Default)]
struct WheelPresses {
    /// Movement not yet a whole notch.
    rest: i32,
    /// Notches waiting for their press: up positive.
    waiting: i32,
    /// The key held and since when.
    held: Option<(u8, Instant)>,
    /// When the last press was let go.
    released: Option<Instant>,
}

#[cfg(any(windows, test))]
impl WheelPresses {
    const NOTCH: i32 = 120;
    const HOLD: Duration = Duration::from_millis(100);
    const GAP: Duration = Duration::from_millis(70);
    /// Presses kept waiting at most: a fast spin does not run on for seconds.
    const MOST_WAITING: i32 = 3;

    /// Adds `moved` (wheel units) and gives the wheel key held now, if any.
    fn step(&mut self, moved: i32, now: Instant) -> Option<u8> {
        if moved != 0 {
            // A turn the other way drops what was left of the last one.
            if self.rest.signum() * moved.signum() < 0 || self.waiting.signum() * moved.signum() < 0 {
                self.rest = 0;
                self.waiting = 0;
            }
            self.rest += moved;
            let notches = self.rest / Self::NOTCH;
            self.rest -= notches * Self::NOTCH;
            self.waiting = (self.waiting + notches).clamp(-Self::MOST_WAITING, Self::MOST_WAITING);
        }
        if let Some((key, since)) = self.held {
            if now.duration_since(since) < Self::HOLD {
                return Some(key);
            }
            self.held = None;
            self.released = Some(now);
            return None;
        }
        if self.released.is_some_and(|at| now.duration_since(at) < Self::GAP) || self.waiting == 0 {
            return None;
        }
        let key = if self.waiting > 0 {
            KEY_WHEEL_UP
        } else {
            KEY_WHEEL_DOWN
        };
        self.waiting -= self.waiting.signum();
        self.held = Some((key, now));
        Some(key)
    }
}

/// The wheel key held now, with the KB+M layer on, the wheel keys enabled,
/// and at least one binding using `WheelUp` or `WheelDown`; `focused`: the
/// title's window has the keyboard (turns are dropped otherwise).
#[cfg(windows)]
fn wheel_key(focused: bool) -> Option<u8> {
    static PRESSES: LazyLock<Mutex<WheelPresses>> = LazyLock::new(|| Mutex::new(WheelPresses::default()));
    let moved = WHEEL_MOVED.swap(0, Ordering::Relaxed);
    if !gta_kbm() || !wheel_keys_enabled() {
        return None;
    }
    let (up_bound, down_bound) = {
        let bindings = victory_core::bindings::current();
        (bindings.uses_key(KEY_WHEEL_UP), bindings.uses_key(KEY_WHEEL_DOWN))
    };
    let mut presses = PRESSES.lock().unwrap_or_else(|e| e.into_inner());
    if !focused || (!up_bound && !down_bound) {
        *presses = WheelPresses::default();
        return None;
    }
    presses.step(moved, Instant::now()).filter(|&vk| {
        (vk == KEY_WHEEL_UP && up_bound) || (vk == KEY_WHEEL_DOWN && down_bound)
    })
}

/// Edge-captured state for the mouse buttons in [`MOUSE_KEYS`] so holding one
/// on window chrome or in another app and dragging into the client area never
/// fires what it is bound to.
#[cfg(any(windows, test))]
#[derive(Default)]
struct MouseButtons {
    seeded: bool,
    prev: [bool; MOUSE_KEYS.len()],
    captured: [bool; MOUSE_KEYS.len()],
}

#[cfg(any(windows, test))]
impl MouseButtons {
    fn reset(&mut self) {
        self.seeded = false;
        self.prev = [false; MOUSE_KEYS.len()];
        self.captured = [false; MOUSE_KEYS.len()];
    }

    fn update(&mut self, down: [bool; MOUSE_KEYS.len()], eligible: bool) -> [bool; MOUSE_KEYS.len()] {
        if !self.seeded {
            self.seeded = true;
            self.prev = down;
            self.captured = [false; MOUSE_KEYS.len()];
            return self.captured;
        }
        for ((&is_down, prev), captured) in down.iter().zip(&mut self.prev).zip(&mut self.captured) {
            if !is_down {
                *captured = false;
            } else if !*prev && eligible {
                *captured = true;
            }
            *prev = is_down;
        }
        self.captured
    }
}

/// A gamepad reading: triggers 0 to 1, sticks -1 to 1 (up positive).
/// `vehicle` builds the driving one from this.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PadState {
    pub(crate) buttons: u32,
    pub(crate) left_trigger: f32,
    pub(crate) right_trigger: f32,
    pub(crate) left_x: f32,
    pub(crate) left_y: f32,
    pub(crate) right_x: f32,
    pub(crate) right_y: f32,
}

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct KeyState {
    pub(crate) scan_code: u32,
    pub(crate) code_point: u32,
    pub(crate) virtual_key: u8,
    pub(crate) dead_key: bool,
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

/// Host input, or a fake in tests.
trait Source: Send {
    /// The pad in host slot `slot`, `None` when the slot is empty.
    fn pad(&mut self, slot: usize) -> Option<PadState>;
    /// Keys held down; none while the title's window lacks focus.
    fn keys(&mut self) -> Vec<KeyState>;
    /// Motor speeds: low frequency (left), high frequency (right).
    fn rumble(&mut self, slot: usize, low: u16, high: u16);
    /// Extra stand-in pad input from the mouse when `VICTORY_KBM_GTA=1`.
    /// When `active` is false (a physical controller owns input), any active
    /// mouse-look capture must be released without warping the cursor.
    fn mouse_pad(&mut self, _active: bool) -> PadState {
        PadState::default()
    }
}

fn fallback(keys: &[KeyState]) -> PadState {
    if gta_kbm() {
        fallback_for(keys, &victory_core::bindings::current())
    } else {
        stand_in(keys)
    }
}

/// The stand-in pad from the keys of [`FALLBACK_BUTTONS`] (the KB+M layer off):
/// W/A/S/D the left stick, I/J/K/L the right, Z and C the triggers.
fn stand_in(keys: &[KeyState]) -> PadState {
    let on = |vk: u8| f32::from(u8::from(keys.iter().any(|key| key.virtual_key == vk)));
    PadState {
        buttons: FALLBACK_BUTTONS
            .iter()
            .filter(|(vk, _)| on(*vk) != 0.0)
            .fold(0, |all, (_, bit)| all | bit),
        left_trigger: on(b'Z'),
        right_trigger: on(b'C'),
        left_x: on(b'D') - on(b'A'),
        left_y: on(b'W') - on(b'S'),
        right_x: on(b'L') - on(b'J'),
        right_y: on(b'I') - on(b'K'),
    }
}

/// The stand-in pad from the player's bindings (`bindings.txt`): the buttons
/// their keys press, the triggers and each stick full while any of its keys
/// is held.
fn fallback_for(keys: &[KeyState], bindings: &Bindings) -> PadState {
    let held = |vk: u8| keys.iter().any(|key| key.virtual_key == vk);
    let pressed = |action: Action| bindings.held(action, held);
    let full = |pressed: bool| f32::from(u8::from(pressed));
    PadState {
        buttons: button_bits(bindings, &held),
        left_trigger: full(pressed(Action::Aim)),
        right_trigger: full(pressed(Action::Shoot)),
        left_x: full(pressed(Action::Right)) - full(pressed(Action::Left)),
        left_y: full(pressed(Action::Forward)) - full(pressed(Action::Back)),
        right_x: full(pressed(Action::LookRight)) - full(pressed(Action::LookLeft)),
        right_y: full(pressed(Action::LookUp)) - full(pressed(Action::LookDown)),
    }
}

/// The buttons the bindings press through `held`: every action that is a
/// gamepad button (the sticks' directions and the triggers are not).
fn button_bits(bindings: &Bindings, held: &impl Fn(u8) -> bool) -> u32 {
    const BUTTONS: [(Action, u32); 14] = [
        (Action::Sprint, A),
        (Action::Jump, X),
        (Action::Crouch, LEFT_STICK),
        (Action::EnterVehicle, Y),
        (Action::Interact, RIGHT),
        (Action::Reload, B),
        (Action::Cover, RIGHT_SHOULDER),
        (Action::WeaponWheel, LEFT_SHOULDER),
        (Action::Phone, UP),
        (Action::CharacterWheel, DOWN),
        (Action::Throw, LEFT),
        (Action::Pause, MENU),
        (Action::Camera, VIEW),
        (Action::LookBehind, RIGHT_STICK),
    ];
    BUTTONS
        .iter()
        .filter(|(action, _)| bindings.held(*action, held))
        .fold(0, |all, (_, bit)| all | bit)
}

/// Two pads as one: buttons of both, and of each axis and trigger the one
/// pushed further.
fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

/// The world map's clicks as pad input (`VICTORY_MAP_MOUSE=1`): A, B, X, LB,
/// RB and, where the title has no zoom call, the triggers.
#[cfg(windows)]
fn map_mouse_pad() -> PadState {
    let map = crate::mapmouse::pad();
    let mut buttons = 0u32;
    for (pressed, bit) in [
        (map.a, A),
        (map.b, B),
        (map.x, X),
        (map.left_shoulder, LEFT_SHOULDER),
        (map.right_shoulder, RIGHT_SHOULDER),
    ] {
        if pressed {
            buttons |= bit;
        }
    }
    PadState {
        buttons,
        left_trigger: f32::from(u8::from(map.left_trigger)),
        right_trigger: f32::from(u8::from(map.right_trigger)),
        ..Default::default()
    }
}

/// Whether the title sees one pad that is always there, fed by the keyboard
/// and by every host pad (on by default; `VICTORY_ONE_PAD=0` shows each host
/// pad as a device of its own, and the stand-in only while there is none).
/// The title keeps to the pad it started with: with the stand-in taken away
/// when a pad was switched on, it showed its controller-disconnected screen
/// until the pad was off again. It also keeps a pad the host lists twice (its
/// own slot and a remapper's) from being two players.
fn one_pad() -> bool {
    std::env::var_os("VICTORY_ONE_PAD").is_none_or(|v| v != "0")
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

/// The input object; one per hub.
#[repr(C)]
pub struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub struct Device {
    vtable: &'static Table<22>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)] // read by title code
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    /// Counts and optional detail pointers.
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"victory");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            // Low and high frequency.
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: &DEVICE,
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::new`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
}

#[repr(C)]
pub struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
        }
    }
}

/// A counted reference to a reading.
struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    /// Another reference, for the title.
    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "system" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    /// One device's address, or 0 for any.
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
}

struct State {
    slots: [Slot; DEVICES],
    callbacks: Vec<Registration>,
    /// Asynchronous enumerations, delivered by the next poll.
    pending: Vec<Event>,
    /// Device callbacks running now: token and thread.
    running: Vec<(u64, ThreadId)>,
    /// Taps (a press and release between two of the title's reads) kept for
    /// the title's next read, so it never sees only the release.
    taps: TapLatch,
}

pub struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    /// Apart from the state: XInput can be slow, and the title reads
    /// readings every frame.
    source: Mutex<Box<dyn Source>>,
    /// The title sees one pad ([`one_pad`]).
    one_pad: bool,
    state: Mutex<State>,
    /// How many readings the title has read, so [`TapLatch`] knows its presses
    /// were seen (any read is one frame of input sampled).
    reads: AtomicU64,
    /// A device callback returned.
    returned: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn new(source: Box<dyn Source>, one_pad: bool) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            one_pad,
            state: Mutex::new(State {
                slots: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
                taps: TapLatch::default(),
            }),
            reads: AtomicU64::new(0),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    /// A hub over the host's input, polled from now on.
    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::new(source, one_pad());
        hub.poll();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(POLL);
                hub.poll();
            }
        });
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Reads the host once; device callbacks run on the calling thread.
    /// While the overlay's menu has the input every pad reads as at rest
    /// (still connected), no key as held, and the mouse stand-in lets the
    /// cursor go.
    fn poll(&self) {
        let captured = overlay_captured();
        #[cfg(windows)]
        let phone_capturing = victory_gpu::phone_screen::is_capturing_input();
        let (mut pads, keys, mut mouse) = {
            let mut source = lock(&self.source);
            let pads: [_; PADS] = std::array::from_fn(|slot| {
                source.pad(slot).map(|mut pad| {
                    #[cfg(windows)]
                    if slot == 0 {
                        if phone_capturing {
                            drive_phone_pad(pad);
                        } else if SWALLOW_B_UNTIL_RELEASE.load(std::sync::atomic::Ordering::Acquire) {
                            if pad.buttons & B != 0 {
                                pad.buttons &= !B;
                            } else {
                                SWALLOW_B_UNTIL_RELEASE
                                    .store(false, std::sync::atomic::Ordering::Release);
                            }
                        }
                        drive_modmenu_pad(&mut pad, captured, phone_capturing);
                    }
                    if captured { PadState::default() } else { pad }
                })
            });
            let keys = if captured { Vec::new() } else { source.keys() };
            let stand_in_active = self.one_pad || pads.iter().all(Option::is_none);
            let mouse = source.mouse_pad(stand_in_active && !captured);
            (pads, keys, mouse)
        };
        // The world map's clicks (`VICTORY_MAP_MOUSE=1`) press the pad as in
        // play; the title still reads nothing while the overlay's menu is up.
        #[cfg(windows)]
        if !captured {
            mouse = merged(mouse, map_mouse_pad());
        }
        if let Some(bench) = crate::bench::pad_state() {
            let synth = PadState {
                buttons: bench.buttons,
                left_trigger: bench.left_trigger,
                right_trigger: bench.right_trigger,
                left_x: bench.left_x,
                left_y: bench.left_y,
                right_x: bench.right_x,
                right_y: bench.right_y,
            };
            mouse = merged(mouse, synth);
            if !self.one_pad
                && let Some(pad) = pads.iter_mut().flatten().next() {
                    *pad = merged(*pad, synth);
                }
        }
        let events = self.state().poll(
            &self.devices,
            self.one_pad,
            pads,
            keys,
            mouse,
            captured,
            self.reads.load(Ordering::Relaxed),
        );
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

impl State {
    #[allow(clippy::too_many_arguments)]
    fn poll(
        &mut self,
        devices: &[Device; DEVICES],
        one_pad: bool,
        pads: [Option<PadState>; PADS],
        mut keys: Vec<KeyState>,
        mouse: PadState,
        captured: bool,
        reads: u64,
    ) -> Vec<Event> {
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        // The overlay's menu or the phone has the input: no tap of the title's
        // waits there.
        if captured {
            self.taps = TapLatch::default();
        }
        // A press and release between two of the title's reads stays held for
        // its next read, so it does not see only the release.
        self.taps.sample(&mut keys, reads, Instant::now());
        // At the wheel (`VICTORY_KEYBOARD_DRIVING=1`): W / S gas / brake,
        // Shift / Ctrl lean, and the mouse buttons the shoulders. One call;
        // with the switch off it is one atomic load and the pad is unchanged.
        let stand_in = crate::vehicle::seated(merged(fallback(&keys), mouse), &keys, mouse);
        if one_pad {
            let pad = pads.into_iter().flatten().fold(stand_in, merged);
            self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
            self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
            return events;
        }
        let any_pad = pads.iter().any(Option::is_some);
        for (slot, pad) in pads.into_iter().enumerate() {
            self.update(devices, slot, pad.map(Value::Pad), now, &mut events);
        }
        let fallback = (!any_pad).then_some(Value::Pad(stand_in));
        self.update(devices, FALLBACK, fallback, now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        events
    }

    /// Records a device's state: a reading when it changed, callbacks when
    /// the device came or went.
    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let (current, previous) = if was {
                (0, STATUS_CONNECTED)
            } else {
                (STATUS_CONNECTED, 0)
            };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

#[cfg(windows)]
fn host() -> Box<dyn Source> {
    Box::new(host::Host::default())
}

#[cfg(not(windows))]
fn host() -> Box<dyn Source> {
    struct Nothing;
    impl Source for Nothing {
        fn pad(&mut self, _: usize) -> Option<PadState> {
            None
        }
        fn keys(&mut self) -> Vec<KeyState> {
            Vec::new()
        }
        fn rumble(&mut self, _: usize, _: u16, _: u16) {}
    }
    Box::new(Nothing)
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

/// The DLL's only export (ordinal 1): the input object, static and shared.
pub extern "system" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

/// Clears a COM out pointer and returns `hr`.
fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

/// Gives the title a reference to `reading`, or fails as with none.
fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

extern "system" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
/// The input object and devices live as long as the process.
extern "system" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "system" fn timestamp(_: This) -> u64 {
    now()
}

extern "system" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    // A change of the title's settings the overlay's menu asked for may be
    // taken here, on the title's thread (one load while none waits).
    #[cfg(windows)]
    victory_gpu::overlay::feed::title_thread_point();
    let hub = hub(this);
    let state = hub.state();
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    if found.is_some() {
        // The title sampled this frame's input: a tap the latch held was read.
        hub.reads.fetch_add(1, Ordering::Relaxed);
    }
    hand(out, found)
}

/// The reading after (`forward`) or before `reference` on its device.
fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    // shortcut: with no device given only the reference's device is walked,
    // not every device's readings in time order; the title walks
    // only keyboard readings (one device) and the current pad's previous one.
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    if found.is_some() {
        // The title walked to a reading: it has sampled the input.
        hub.reads.fetch_add(1, Ordering::Relaxed);
    }
    hand(out, found)
}
extern "system" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "system" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
/// The device's reading at `time`, among those still kept.
extern "system" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let state = hub.state();
    let history = &state.slots[index].history;
    hand(out, history.iter().rev().find(|r| r.timestamp <= time))
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "system" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Device callbacks run on our poll thread when a device comes or goes.
/// Enumeration reports the devices already there: blocking on the caller's
/// thread before we return (the title registers holding a lock its callback
/// takes again), asynchronous on the next poll.
extern "system" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, STATUS_CONNECTED, 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "system" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "system" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "system" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub.returned.wait(state).unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

/// Dispatcher and aggregate device: no title of ours asks for them.
extern "system" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
/// Lookup by object, platform handle or platform string: our devices have
/// none of these.
extern "system" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "system" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "system" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "system" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "system" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.hub().state().slots[device.index].connected {
        STATUS_CONNECTED
    } else {
        0
    }
}
// shortcut: trigger motors are dropped (XInput has none). The host API that
// drives them without a redistributable is Windows.Gaming.Input (WinRT
// `Gamepad.Vibration`), which needs WinRT bindings this crate lacks outside
// diagnostics builds; the title sends trigger levels in slot 0x50.
extern "system" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    let one_pad = device.hub().one_pad;
    if device.index >= PADS && !(one_pad && device.index == FALLBACK) {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let speed = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let mut source = lock(&device.hub().source);
    if one_pad {
        // The one pad is every host pad.
        for slot in 0..PADS {
            if source.pad(slot).is_some() {
                source.rumble(slot, speed(low), speed(high));
            }
        }
    } else {
        source.rumble(device.index, speed(low), speed(high));
    }
}
extern "system" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

/// The device interface (`GameInput.h`, `IGameInputDevice`): 22 methods, up
/// to exclusive raw access taken (0xa0) and given back (0xa8).
static DEVICE: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (), // battery
    unsupported::<0x30> as *const (), // force feedback
    unsupported::<0x38> as *const (), //
    unsupported::<0x40> as *const (), //
    unsupported::<0x48> as *const (), // haptics
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (), // input synchronization
    unsupported::<0x60> as *const (), //
    unsupported::<0x68> as *const (), // power off
    unsupported::<0x70> as *const (), // raw device access
    unsupported::<0x78> as *const (), //
    unsupported::<0x80> as *const (), //
    unsupported::<0x88> as *const (), //
    unsupported::<0x90> as *const (), //
    unsupported::<0x98> as *const (), //
    unsupported::<0xa0> as *const (), // exclusive raw access
    unsupported::<0xa8> as *const (), //
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "system" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "system" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "system" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "system" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "system" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "system" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "system" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) => 0,
    }
}
extern "system" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "system" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    match &reading(this).value {
        Value::Pad(state) if !out.is_null() => {
            // SAFETY: checked non-null.
            unsafe { out.write(*state) };
            true
        }
        _ => false,
    }
}
/// Kinds our devices do not have: no count, no state.
extern "system" fn nothing(_: *const c_void) -> usize {
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing as *const (),           // 0x38 raw report
    nothing as *const (),           // 0x40 controller axes, buttons, switches
    nothing as *const (),           // 0x48
    nothing as *const (),           // 0x50
    nothing as *const (),           // 0x58
    nothing as *const (),           // 0x60
    nothing as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    nothing as *const (),           // 0x80 mouse
    nothing as *const (),           // 0x88 touch
    nothing as *const (),           // 0x90
    nothing as *const (),           // 0x98 motion
    nothing as *const (),           // 0xa0 arcade stick
    nothing as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing as *const (),           // 0xb8 racing wheel
    nothing as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        // Titles import it by ordinal only.
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

/// Host input: XInput pads, the keyboard while our process has focus.
#[cfg(windows)]
mod host {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW,
    };
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB,
        XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START,
        XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE, XINPUT_VIBRATION, XInputGetState,
        XInputSetState,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ClipCursor, GetCursorPos, GetForegroundWindow, GetWindowInfo, GetWindowThreadProcessId,
        HTCLIENT, PostMessageW, SetCursorPos, WINDOWINFO, WM_MOUSEMOVE, WM_SETCURSOR,
    };

    use super::*;

    /// Asking XInput about an empty slot is slow; look again this often.
    const EMPTY_SLOT_RECHECK: Duration = Duration::from_secs(1);

    const BUTTONS: [(u16, u32); 14] = [
        (XINPUT_GAMEPAD_START, MENU),
        (XINPUT_GAMEPAD_BACK, VIEW),
        (XINPUT_GAMEPAD_A, A),
        (XINPUT_GAMEPAD_B, B),
        (XINPUT_GAMEPAD_X, X),
        (XINPUT_GAMEPAD_Y, Y),
        (XINPUT_GAMEPAD_DPAD_UP, UP),
        (XINPUT_GAMEPAD_DPAD_DOWN, DOWN),
        (XINPUT_GAMEPAD_DPAD_LEFT, LEFT),
        (XINPUT_GAMEPAD_DPAD_RIGHT, RIGHT),
        (XINPUT_GAMEPAD_LEFT_SHOULDER, LEFT_SHOULDER),
        (XINPUT_GAMEPAD_RIGHT_SHOULDER, RIGHT_SHOULDER),
        (XINPUT_GAMEPAD_LEFT_THUMB, LEFT_STICK),
        (XINPUT_GAMEPAD_RIGHT_THUMB, RIGHT_STICK),
    ];

    /// Raw values, no dead zone: titles apply their own.
    pub(super) fn convert(pad: &XINPUT_GAMEPAD) -> PadState {
        let stick = |v: i16| (f32::from(v) / 32767.0).max(-1.0);
        PadState {
            buttons: BUTTONS
                .iter()
                .filter(|(host, _)| pad.wButtons & host != 0)
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: f32::from(pad.bLeftTrigger) / 255.0,
            right_trigger: f32::from(pad.bRightTrigger) / 255.0,
            left_x: stick(pad.sThumbLX),
            left_y: stick(pad.sThumbLY),
            right_x: stick(pad.sThumbRX),
            right_y: stick(pad.sThumbRY),
        }
    }

    #[derive(Default)]
    pub(super) struct Host {
        empty_until: [Option<Instant>; PADS],
        /// Pads XInput does not list (a DualSense, a DualShock 4, other HID
        /// pads), and which of them sits in each slot XInput leaves empty.
        hid: super::hid::Pads,
        hid_slots: [Option<u64>; PADS],
        mouse_locked: bool,
        /// The last locked poll read raw device counts (not cursor deltas).
        raw_live: bool,
        /// Screen-coordinate client rect currently passed to `ClipCursor` so
        /// Raw Input mouse clicks cannot escape the window in windowed /
        /// multi-monitor play and steal focus.
        clipped_rect: Option<(i32, i32, i32, i32)>,
        just_locked: bool,
        toggle_was_down: bool,
        anchor: (i32, i32),
        mouse_last_poll: Option<Instant>,
        mouse_look: MouseLook,
        mouse_buttons: MouseButtons,
        /// The last sample of each host pad, for telling a new press from a
        /// held control (`pad_activity`, #658).
        pad_before: [PadState; PADS],
        /// The world map has the pointer (`VICTORY_MAP_MOUSE=1`).
        map_pointer: crate::mapmouse::PointerHandoff,
    }

    impl Drop for Host {
        fn drop(&mut self) {
            self.unclip_cursor();
        }
    }

    impl Host {
        fn clip_cursor(&mut self, rect: (i32, i32, i32, i32)) {
            if rect.2 <= rect.0 || rect.3 <= rect.1 || self.clipped_rect == Some(rect) {
                return;
            }
            let r = RECT {
                left: rect.0,
                top: rect.1,
                right: rect.2,
                bottom: rect.3,
            };
            // SAFETY: valid pointer to an initialized RECT in screen coordinates.
            if unsafe { ClipCursor(&r) } != 0 {
                self.clipped_rect = Some(rect);
            }
        }

        fn unclip_cursor(&mut self) {
            if self.clipped_rect.take().is_some() {
                // SAFETY: NULL releases any cursor confinement.
                unsafe {
                    let _ = ClipCursor(std::ptr::null());
                }
            }
        }

        fn set_mouse_locked(&mut self, locked: bool, hwnd: Option<HWND>) {
            if self.mouse_locked == locked {
                return;
            }
            self.mouse_locked = locked;
            if locked {
                rawmouse::begin();
            } else {
                rawmouse::end();
                self.unclip_cursor();
            }
            CURSOR_LOCKED.store(locked, Ordering::Release);
            if let Some(hwnd) = hwnd {
                // Prompt the window's UI thread to run WM_SETCURSOR right away
                // so the cursor hides/reappears the instant `~`/`F2`/`Esc`/`P`
                // is pressed, even before moving the mouse.
                let lparam = (HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16);
                // SAFETY: asynchronous post to our own process's foreground window.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_SETCURSOR, hwnd as usize, lparam);
                }
            }
        }

        /// Hands the pointer back to the client centre when a raw-look
        /// session ends. The raw path never calls `SetCursorPos` while it is
        /// live; without this the hidden pointer could be left at a screen
        /// edge when the overlay menu or a title menu takes the pointer.
        fn restore_pointer(&mut self, hwnd: HWND) {
            if !std::mem::take(&mut self.raw_live) {
                return;
            }
            if let Some((left, top, right, bottom)) = client_rect_screen(hwnd) {
                let _ = recenter_cursor(left + (right - left) / 2, top + (bottom - top) / 2);
            }
        }

        fn disarm_mouse(&mut self, hwnd: Option<HWND>, reason: &'static str) {
            self.unclip_cursor();
            self.map_pointer.forget();
            if self.mouse_locked {
                self.set_mouse_locked(false, hwnd);
                tracing::info!(reason, "mouse look unlocked");
            }
            self.raw_live = false;
            self.just_locked = false;
            self.mouse_look.reset();
            self.mouse_last_poll = None;
            self.toggle_was_down = false;
            self.mouse_buttons.reset();
        }
    }

    impl Host {
        /// An XInput pad in this slot, or `None` while XInput leaves the
        /// slot empty.
        fn xinput(&mut self, slot: usize) -> Option<PadState> {
            if self.empty_until[slot].is_some_and(|until| Instant::now() < until) {
                return None;
            }
            let mut state = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { XInputGetState(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_SLOT_RECHECK);
                return None;
            }
            self.empty_until[slot] = None;
            Some(convert(&state.Gamepad))
        }

        /// The HID pad in this slot: the one it had while that one is still
        /// connected, else the oldest one in no slot yet. Returns `(pad, is_sony)`.
        fn hid(&mut self, slot: usize) -> Option<(PadState, bool)> {
            let connected = self.hid.connected_with_kind();
            let kept = self.hid_slots[slot].filter(|id| connected.iter().any(|(c, _, _)| c == id));
            let id = kept.or_else(|| {
                connected
                    .iter()
                    .map(|&(id, _, _)| id)
                    .find(|id| !self.hid_slots.contains(&Some(*id)))
            });
            self.hid_slots[slot] = id;
            connected
                .into_iter()
                .find(|&(c, _, _)| Some(c) == id)
                .map(|(_, pad, is_sony)| (pad, is_sony))
        }
    }

    impl Source for Host {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            #[cfg_attr(not(feature = "diagnostics"), allow(unused_mut))]
            let (mut pad, device_kind) = match self.xinput(slot) {
                Some(pad) => {
                    // An XInput pad takes the slot; a HID pad there moves
                    // to a free one.
                    self.hid_slots[slot] = None;
                    (pad, victory_core::pad::ActiveDevice::Xbox)
                }
                None => {
                    let Some((pad, is_sony)) = self.hid(slot) else {
                        // The slot's pad is gone: its next sample is a new one.
                        self.pad_before[slot] = PadState::default();
                        return None;
                    };
                    let kind = if is_sony {
                        victory_core::pad::ActiveDevice::PlayStation
                    } else {
                        victory_core::pad::ActiveDevice::Xbox
                    };
                    (pad, kind)
                }
            };
            // Only a *new* push switches the prompts (#658): a held control's
            // renewed packets, a resting stick's drift and a release are not
            // the player picking the pad up, so a key or mouse that is still
            // in use keeps the prompts.
            let switching = pad_activity(&self.pad_before[slot], &pad);
            self.pad_before[slot] = pad;
            if pad_has_activity(&pad)
                && !victory_gpu::overlay::feed::menu_open()
                && !victory_gpu::phone_screen::is_capturing_input()
            {
                if switching {
                    note_device(device_kind);
                }
                if let Some(hwnd) = foreground_window()
                    && !GAMEPAD_CURSOR_HIDDEN.swap(true, Ordering::AcqRel)
                {
                    let lparam = (HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16);
                    // SAFETY: asynchronous post to our own process's foreground window.
                    unsafe {
                        let _ = PostMessageW(hwnd, WM_SETCURSOR, hwnd as usize, lparam);
                    }
                }
            }
            // The scripted keys (`VICTORY_KEYS`) also press the first
            // pad's buttons, by the stand-in pad's table: with a real pad
            // connected the stand-in is not there, and a title that listens
            // to the pad (the title's start screen) saw nothing.
            #[cfg(feature = "diagnostics")]
            if slot == 0 {
                for vk in scripted() {
                    if let Some(&(_, button)) = super::FALLBACK_BUTTONS.iter().find(|(key, _)| *key == vk) {
                        pad.buttons |= button;
                    }
                }
            }
            Some(pad)
        }

        fn keys(&mut self) -> Vec<KeyState> {
            #[cfg(feature = "diagnostics")]
            let mut down = scripted();
            #[cfg(not(feature = "diagnostics"))]
            let mut down = Vec::new();
            if focused() {
                // Left/right modifier keys only, as devices report them; no
                // mouse buttons (below 0x08).
                let held: Vec<u8> = (0x08..=0xFE_u8)
                    .filter(|vk| !(0x10..=0x12).contains(vk) && !down.contains(vk))
                    // SAFETY: plain queries.
                    .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
                    .collect();
                if !overlay_captured() && new_key_press(&held) {
                    note_device(victory_core::pad::ActiveDevice::KeyboardMouse);
                }
                down.extend(held);
            }
            // The mouse wheel's notches are `WheelUp` / `WheelDown` presses
            // (#689), so a binding can name them. Polled every time: an
            // unfocused window drops a queued turn.
            #[cfg(windows)]
            if let Some(wheel) = wheel_key(focused()) {
                down.push(wheel);
            }
            down.into_iter()
                .map(|vk| KeyState {
                    // SAFETY: plain query.
                    scan_code: unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) },
                    virtual_key: vk,
                    // shortcut: no characters (code point 0);
                    // the title reads scan codes and virtual keys only.
                    ..Default::default()
                })
                .collect()
        }

        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            let speeds = XINPUT_VIBRATION {
                wLeftMotorSpeed: low,
                wRightMotorSpeed: high,
            };
            // SAFETY: a valid vibration; an empty slot just fails.
            unsafe { XInputSetState(slot as u32, &speeds) };
            if let Some(id) = self.hid_slots[slot] {
                self.hid.rumble(id, low, high);
            }
        }

        fn mouse_pad(&mut self, active: bool) -> PadState {
            // While the overlay menu is open, Free-Cam owns mouse look, or the
            // in-world phone YouTube app is capturing input, pause GTA mouse-look
            // recentering so the cursor stays free and never snaps to center.
            if victory_gpu::overlay::feed::menu_open()
                || victory_gpu::overlay::feed::freecam_enabled()
                || victory_gpu::phone_screen::is_capturing_input()
            {
                self.unclip_cursor();
                // Raw look leaves the hidden pointer where the device moved
                // it; hand it back to the client centre once, as the cursor
                // path kept it, before the menu or Free-Cam uses it.
                if self.mouse_locked && let Some(hwnd) = foreground_window() {
                    self.restore_pointer(hwnd);
                } else {
                    self.raw_live = false;
                }
                rawmouse::pause();
                self.mouse_look.reset();
                self.mouse_last_poll = None;
                self.just_locked = self.mouse_locked;
                return PadState::default();
            }
            // The world map (`VICTORY_MAP_MOUSE=1`): while it is open the
            // pointer is let go once, and it is taken back once when the map
            // closes. The map's own messages move its cursor, and its clicks,
            // drag and wheel drive the map (`crate::mapmouse`).
            let map_hwnd = foreground_window();
            let on_map = crate::mapmouse::is_map_active();
            match self.map_pointer.sync(on_map, self.mouse_locked) {
                crate::mapmouse::PointerChange::Release => {
                    self.set_mouse_locked(false, map_hwnd);
                    self.raw_live = false;
                    self.just_locked = false;
                    self.mouse_look.reset();
                    self.mouse_last_poll = None;
                    // A button held when the map opened is the map's click,
                    // not a press in play when the map closes.
                    self.mouse_buttons.reset();
                    tracing::info!(
                        "map mouse: the world map is open; the pointer is let go (VICTORY_MAP_MOUSE=1)"
                    );
                }
                crate::mapmouse::PointerChange::Take => {
                    if let Some(hwnd) = map_hwnd {
                        self.set_mouse_locked(true, Some(hwnd));
                        self.just_locked = self.mouse_locked;
                        self.mouse_look.reset();
                        self.mouse_last_poll = None;
                        tracing::info!("map mouse: the world map closed; the pointer is taken back");
                    } else {
                        // No focus to capture into; nothing to take back.
                        self.map_pointer.forget();
                    }
                }
                crate::mapmouse::PointerChange::None => {}
            }
            if on_map {
                self.mouse_look.reset();
                self.mouse_last_poll = None;
                return PadState::default();
            }
            if !gta_kbm() || !active {
                self.disarm_mouse(foreground_window(), "stand-in inactive");
                return PadState::default();
            }
            let Some(hwnd) = foreground_window() else {
                self.disarm_mouse(None, "focus lost");
                return PadState::default();
            };
            // Register while the KB+M layer is active (not only while locked)
            // so the sink is ready on the first F2. The sink checks the switch
            // itself, so `VICTORY_MOUSE_RAW=0` never calls this API.
            rawmouse::ensure(hwnd as isize);

            let key_down = |vk: i32| {
                // SAFETY: plain async key state query.
                unsafe { GetAsyncKeyState(vk) < 0 }
            };

            // Toggle mouse-look lock with F2 (0x71, layout-independent) or
            // VK_OEM_3 (0xC0, `` ` `` / `~` on US layouts).
            let toggle_down = key_down(0x71) || key_down(0xC0);
            if toggle_down && !self.toggle_was_down {
                let next = !self.mouse_locked;
                self.set_mouse_locked(next, Some(hwnd));
                self.just_locked = next;
                self.mouse_look.reset();
                if !next {
                    self.restore_pointer(hwnd);
                }
                tracing::info!(locked = next, "mouse look toggled");
            }
            self.toggle_was_down = toggle_down;

            // Esc (0x1B) or the bound Pause key opens the pause menu and frees
            // the mouse so the user is never trapped in mouse-look mode.
            let bindings = victory_core::bindings::current();
            if self.mouse_locked
                && (key_down(0x1B) || bindings.held(Action::Pause, |vk| key_down(i32::from(vk))))
            {
                self.set_mouse_locked(false, Some(hwnd));
                self.just_locked = false;
                self.mouse_look.reset();
                self.restore_pointer(hwnd);
                tracing::info!("mouse look unlocked (menu key)");
            }

            let Some((c_left, c_top, c_right, c_bottom)) = client_rect_screen(hwnd) else {
                self.disarm_mouse(Some(hwnd), "client unavailable");
                return PadState::default();
            };
            let mut pos = POINT::default();
            // SAFETY: valid pointer to our initialized POINT.
            if unsafe { GetCursorPos(&mut pos) } == 0 {
                self.disarm_mouse(Some(hwnd), "cursor query failed");
                return PadState::default();
            }

            let now = Instant::now();
            let dt = self
                .mouse_last_poll
                .replace(now)
                .map_or(POLL, |prev| now.saturating_duration_since(prev));

            // Raw Input device counts while the sink is live; cursor deltas
            // otherwise. Both land in the same `(dx, dy)` tuple, which is
            // also what the native camera's `add_motion` seam consumes.
            let raw_counts = if self.mouse_locked {
                rawmouse::take()
            } else {
                None
            };
            let mut raw = (0, 0);
            let (mut right_x, mut right_y) = if self.mouse_locked {
                self.clip_cursor((c_left, c_top, c_right, c_bottom));
                let cx = c_left + (c_right - c_left) / 2;
                let cy = c_top + (c_bottom - c_top) / 2;
                let (dx, dy) = if self.just_locked {
                    self.just_locked = false;
                    // One anchor warp per lock, as today: it puts the hidden
                    // pointer inside the client and gives the cursor fallback
                    // a current anchor. Raw counts then take over without
                    // further warps.
                    if let Some(anchor) = recenter_cursor(cx, cy) {
                        self.anchor = anchor;
                        raw_counts.unwrap_or((0, 0))
                    } else {
                        self.set_mouse_locked(false, Some(hwnd));
                        self.mouse_look.reset();
                        tracing::warn!("mouse look unlocked (cursor warp failed)");
                        (0, 0)
                    }
                } else if let Some((dx, dy)) = raw_counts {
                    (dx, dy)
                } else {
                    let dx = pos.x - self.anchor.0;
                    let dy = pos.y - self.anchor.1;
                    if dx != 0 || dy != 0 {
                        if let Some(anchor) = recenter_cursor(cx, cy) {
                            self.anchor = anchor;
                            (dx, dy)
                        } else {
                            self.set_mouse_locked(false, Some(hwnd));
                            self.mouse_look.reset();
                            tracing::warn!("mouse look unlocked (cursor warp failed)");
                            (0, 0)
                        }
                    } else {
                        (0, 0)
                    }
                };
                self.raw_live = raw_counts.is_some() && self.mouse_locked;
                if self.mouse_locked {
                    raw = (dx, dy);
                    if dx != 0 || dy != 0 {
                        // The vehicle camera's `auto` mode holds it free for
                        // 1.5 s after the mouse moved (`crate::vehicle`).
                        crate::vehicle::note_mouse_motion();
                    }
                    self.mouse_look
                        .step(dx, dy, dt, mouse_sens(), mouse_invert_y())
                } else {
                    (0.0, 0.0)
                }
            } else {
                self.raw_live = false;
                self.mouse_look.reset();
                (0.0, 0.0)
            };

            // `VICTORY_MOUSE_CAMERA` (requires `VICTORY_KBM_GTA=1`): while the
            // title asks for its look camera and no wheel or menu may be up,
            // the raw counts go to the camera hook and the right stick reads
            // rest. Otherwise the counts stay on the stick as before, and
            // anything banked is dropped so the view cannot jump later.
            if self.mouse_locked && super::mousehook::active() {
                super::mousehook::refresh_radial_wheel_cache();
                if super::mousehook::camera_live() {
                    super::mousehook::add_motion(raw.0, raw.1);
                    right_x = 0.0;
                    right_y = 0.0;
                } else {
                    super::mousehook::clear_motion();
                }
            }

            let in_client =
                (c_left..c_right).contains(&pos.x) && (c_top..c_bottom).contains(&pos.y);
            let buttons = self.mouse_buttons.update(
                [
                    key_down(i32::from(MOUSE_KEYS[0])),
                    key_down(i32::from(MOUSE_KEYS[1])),
                    key_down(i32::from(MOUSE_KEYS[2])),
                    key_down(i32::from(MOUSE_KEYS[3])),
                    key_down(i32::from(MOUSE_KEYS[4])),
                ],
                self.mouse_locked || in_client,
            );
            let held = |vk: u8| {
                MOUSE_KEYS
                    .iter()
                    .position(|&key| key == vk)
                    .is_some_and(|at| buttons[at])
            };
            let pressed = |action: Action| bindings.held(action, held);
            let axis = |pos: Action, neg: Action| {
                f32::from(u8::from(pressed(pos))) - f32::from(u8::from(pressed(neg)))
            };
            let left_x = axis(Action::Right, Action::Left);
            let left_y = axis(Action::Forward, Action::Back);
            let right_x = (right_x + axis(Action::LookRight, Action::LookLeft)).clamp(-1.0, 1.0);
            let right_y = (right_y + axis(Action::LookUp, Action::LookDown)).clamp(-1.0, 1.0);
            // The mouse's buttons drive whatever the bindings give them; by
            // default left is shoot (RT), right aim (LT), middle look behind.
            let state = PadState {
                left_x,
                left_y,
                right_x,
                right_y,
                buttons: button_bits(&bindings, &held),
                left_trigger: f32::from(u8::from(pressed(Action::Aim))),
                right_trigger: f32::from(u8::from(pressed(Action::Shoot))),
            };
            if raw.0.abs() > 2 || raw.1.abs() > 2 || pad_has_activity(&state) {
                note_device(victory_core::pad::ActiveDevice::KeyboardMouse);
            }
            state
        }
    }

    /// Debugging aid: `VICTORY_KEYS=<seconds>:<key>,...` holds each key for
    /// 0.2 s that long after input starts (`<from>-<to>:<key>`: all that
    /// time), with or without focus. A key is a
    /// letter, a digit, or `Enter`, `Esc`, `Tab`, `Back`, `Up`, `Down`,
    /// `Left`, `Right` (the stand-in pad's table maps them to buttons).
    #[cfg(feature = "diagnostics")]
    fn scripted() -> Vec<u8> {
        static SCRIPT: LazyLock<(Instant, Vec<(Duration, Duration, u8)>)> = LazyLock::new(|| {
            let list = std::env::var("VICTORY_KEYS").unwrap_or_default();
            let keys = list.split(',').filter_map(|entry| {
                let (at, key) = entry.split_once(':')?;
                let vk = match key.trim() {
                    "Enter" => 0x0D,
                    "Esc" => 0x1B,
                    "Tab" => 0x09,
                    "Back" => 0x08,
                    "Up" => 0x26,
                    "Down" => 0x28,
                    "Left" => 0x25,
                    "Right" => 0x27,
                    k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                        k.as_bytes()[0].to_ascii_uppercase()
                    }
                    _ => return None,
                };
                let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
                let (from, to) = match at.split_once('-') {
                    Some((from, to)) => (time(from)?, time(to)?),
                    None => (time(at)?, time(at)? + Duration::from_millis(200)),
                };
                Some((from, to, vk))
            });
            (Instant::now(), keys.collect())
        });
        let (start, keys) = &*SCRIPT;
        let now = start.elapsed();
        keys.iter()
            .filter(|&&(from, to, _)| (from..to).contains(&now))
            .map(|&(_, _, vk)| vk)
            .collect()
    }

    /// The foreground window if it belongs to our process.
    fn foreground_window() -> Option<HWND> {
        let mut process = 0;
        // SAFETY: plain queries; a null window gives process 0.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, &mut process);
            (process == GetCurrentProcessId()).then_some(hwnd)
        }
    }

    /// The foreground window is one of ours (the title's or our fallback).
    fn focused() -> bool {
        foreground_window().is_some()
    }

    /// Recenters the cursor at `(cx, cy)` and reads back its actual screen
    /// position so fractional DPI scaling never introduces phantom drift.
    /// Returns `None` if either Win32 call fails.
    fn recenter_cursor(cx: i32, cy: i32) -> Option<(i32, i32)> {
        // SAFETY: recenters the cursor inside our own foreground window.
        if unsafe { SetCursorPos(cx, cy) } == 0 {
            return None;
        }
        let mut settled = POINT::default();
        // SAFETY: valid pointer to our initialized POINT.
        if unsafe { GetCursorPos(&mut settled) } == 0 {
            return None;
        }
        Some((settled.x, settled.y))
    }

    /// Client area in screen coordinates directly from Win32 `GetWindowInfo`.
    fn client_rect_screen(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
        let mut info = WINDOWINFO {
            cbSize: size_of::<WINDOWINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: valid initialized WINDOWINFO with cbSize set.
        if unsafe { GetWindowInfo(hwnd, &mut info) } == 0 {
            return None;
        }
        let rc = info.rcClient;
        if rc.right - rc.left < 64 || rc.bottom - rc.top < 64 {
            return None;
        }
        Some((rc.left, rc.top, rc.right, rc.bottom))
    }

    #[test]
    fn host_pads_convert_to_console_pads() {
        let pad = XINPUT_GAMEPAD {
            wButtons: XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_START | XINPUT_GAMEPAD_DPAD_LEFT,
            bLeftTrigger: 255,
            sThumbLX: -32768,
            sThumbLY: 32767,
            ..Default::default()
        };
        let state = convert(&pad);
        assert_eq!(state.buttons, A | MENU | LEFT);
        assert_eq!(
            (
                state.left_trigger,
                state.left_x,
                state.left_y,
                state.right_x
            ),
            (1.0, -1.0, 1.0, 0.0)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    use crate::HleResolver;
    use crate::HostPolicy;
    use victory_loader::Provenance;
    use victory_pe::ImportSymbol;

    /// The interface tables are as long as the header's: input 22 (to
    /// 0xa8), device 22 (to 0xa8), reading 25 (to 0xc0).
    #[test]
    fn tables_are_the_headers_length() {
        assert_eq!(INPUT.0.len() * 8, 0xb0);
        assert_eq!(DEVICE.0.len() * 8, 0xb0);
        let device: extern "system" fn(*const c_void) -> HRESULT =
            // SAFETY: the slot holds a method of that shape.
            unsafe { std::mem::transmute(DEVICE.0[0xa8 / 8]) };
        assert_eq!(device(std::ptr::null()), E_NOTIMPL);
    }

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        mouse: PadState,
        mouse_active_log: Vec<bool>,
        rumble: Vec<(usize, u16, u16)>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            self.0.lock().unwrap().pads[slot]
        }
        fn keys(&mut self) -> Vec<KeyState> {
            self.0.lock().unwrap().keys.clone()
        }
        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            self.0.lock().unwrap().rumble.push((slot, low, high));
        }
        fn mouse_pad(&mut self, active: bool) -> PadState {
            let mut host = self.0.lock().unwrap();
            host.mouse_active_log.push(active);
            if active {
                host.mouse
            } else {
                PadState::default()
            }
        }
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        fake_with(false)
    }

    fn fake_with(one_pad: bool) -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::new(Box::new(Fake(Arc::clone(&host))), one_pad);
        hub.poll();
        (hub, host)
    }

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    /// Device callbacks seen: device index, current and previous status.
    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "system" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let context = log as *const Log as *mut c_void;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(record),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "system" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "system" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "system" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "system" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "system" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "system" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn ordinal_one_resolves_to_create() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("GameInput.dll", &ImportSymbol::Ordinal(1)),
            Some(Provenance::Hle)
        );
        assert_eq!(r.classify("GameInput.dll", &ImportSymbol::Ordinal(2)), None);
    }

    #[test]
    fn pads_connect_report_and_disconnect() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        // Blocking enumeration ran before registration returned: with no
        // host pad the keyboard's stand-in is the only one.
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        host.lock().unwrap().pads[1] = Some(PadState {
            buttons: A,
            left_x: 0.5,
            ..Default::default()
        });
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[1..],
            [(1, STATUS_CONNECTED, 0), (FALLBACK, 0, STATUS_CONNECTED)]
        );

        let first = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(first).buttons, A);
        assert_eq!(pad(first).left_x, 0.5);
        // No change, no new reading.
        hub.poll();
        let again = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(again, first);
        release(again);

        std::thread::sleep(Duration::from_millis(2));
        host.lock().unwrap().pads[1].as_mut().unwrap().buttons = B;
        hub.poll();
        let second = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(second).buttons, B);
        let (t1, s1) = stamp(first);
        let (t2, s2) = stamp(second);
        assert!(t2 > t1 && s2 == s1 + 1);
        assert!(t2 <= now());

        // The title's edge check: previous of current, and back again.
        assert_eq!(walk(hub, 0x30, second), Ok(first));
        assert_eq!(walk(hub, 0x28, first), Ok(second));
        assert_eq!(walk(hub, 0x28, second), Err(READING_NOT_FOUND));
        assert_eq!(walk(hub, 0x30, first), Err(READING_NOT_FOUND));
        for r in [first, first, second, second] {
            release(r);
        }

        host.lock().unwrap().pads[1] = None;
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[3..],
            [(1, 0, STATUS_CONNECTED), (FALLBACK, STATUS_CONNECTED, 0)]
        );
        assert_eq!(current(hub, GAMEPAD_KIND, 1), Err(DEVICE_DISCONNECTED));
        // The stand-in is back, at rest.
        let rest = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(rest), PadState::default());
        release(rest);
    }

    #[test]
    fn keys_feed_the_keyboard_and_the_stand_in_pad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        let keys = vec![key(b'W'), key(0x0D), key(b'L'), key(b'C')];
        host.lock().unwrap().keys = keys.clone();
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "system" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "system" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(
            pad(r),
            PadState {
                buttons: A,
                left_y: 1.0,
                right_x: 1.0,
                right_trigger: 1.0,
                ..Default::default()
            }
        );
        release(r);
        // A keyboard reading is no gamepad reading.
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    /// A press and release that both land between two of the title's reads:
    /// the title is handed the press once more instead of only the release.
    #[test]
    fn a_tap_between_two_reads_is_held_once() {
        let t = Instant::now();
        let mut latch = TapLatch::default();
        let x = key(b'X');
        // Press sampled; the title reads nothing between the two samples.
        let mut keys = vec![x];
        latch.sample(&mut keys, 0, t);
        assert_eq!(keys, [x], "a press is a hold as before");
        // Released between the title's reads: the press waits for one.
        let mut keys = Vec::new();
        latch.sample(&mut keys, 0, t + POLL);
        assert_eq!(keys, [x], "the tap is still reported held");
        // The title read it: the next sample publishes the release.
        let mut keys = Vec::new();
        latch.sample(&mut keys, 1, t + POLL * 2);
        assert!(keys.is_empty(), "read once, then released");
    }

    /// A tap the title does not read within [`TAP_HOLD`] is dropped, so a tap
    /// no one reads cannot stick.
    #[test]
    fn a_tap_no_one_reads_is_dropped_after_the_bound() {
        let t = Instant::now();
        let mut latch = TapLatch::default();
        let x = key(b'X');
        let mut keys = vec![x];
        latch.sample(&mut keys, 0, t);
        assert_eq!(keys, [x]);
        let mut keys = Vec::new();
        latch.sample(&mut keys, 0, t + POLL);
        assert_eq!(keys, [x]);
        // Still unread, just inside the bound: held.
        let mut keys = Vec::new();
        latch.sample(&mut keys, 0, t + POLL + TAP_HOLD - Duration::from_millis(1));
        assert_eq!(keys, [x]);
        // Past it: released, so nothing sticks.
        let mut keys = Vec::new();
        latch.sample(&mut keys, 0, t + POLL + TAP_HOLD);
        assert!(keys.is_empty(), "the release comes after the bound");
    }

    /// A press held across a read, and its release after it, are unchanged: no
    /// tap is invented for a key the title already saw held.
    #[test]
    fn a_normal_press_and_release_are_unchanged() {
        let t = Instant::now();
        let mut latch = TapLatch::default();
        let x = key(b'X');
        let mut keys = vec![x];
        latch.sample(&mut keys, 0, t);
        assert_eq!(keys, [x]);
        // Held while the title reads it.
        let mut keys = vec![x];
        latch.sample(&mut keys, 1, t + POLL);
        assert_eq!(keys, [x]);
        // Released after the read: just the release.
        let mut keys = Vec::new();
        latch.sample(&mut keys, 1, t + POLL * 2);
        assert!(keys.is_empty());
    }

    /// Two keys tapped between reads are both held for the next read.
    #[test]
    fn two_taps_are_each_reported_once() {
        let t = Instant::now();
        let mut latch = TapLatch::default();
        let (a, b) = (key(b'A'), key(b'B'));
        let mut keys = vec![a, b];
        latch.sample(&mut keys, 0, t);
        let mut keys = Vec::new();
        latch.sample(&mut keys, 0, t + POLL);
        assert_eq!(keys, [a, b]);
        let mut keys = Vec::new();
        latch.sample(&mut keys, 1, t + POLL * 2);
        assert!(keys.is_empty());
    }

    /// From the title's side: its current reading shows the tap's press once,
    /// then the release, so a short tap is not lost between two frames.
    #[test]
    fn a_tap_is_in_the_titles_next_current_reading() {
        let (hub, host) = fake();
        let reading_keys = |hub: &Hub| {
            let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
            let count = slot::<extern "system" fn(*const Reading) -> u32, _>(r, 0x70);
            let state =
                slot::<extern "system" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
            let mut keys = [KeyState::default(); 8];
            let n = state(r, 8, keys.as_mut_ptr()) as usize;
            assert!(n as u32 <= count(r));
            release(r);
            keys[..n].to_vec()
        };
        assert!(reading_keys(hub).is_empty());
        host.lock().unwrap().keys = vec![key(b'X')];
        hub.poll();
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(
            reading_keys(hub),
            vec![key(b'X')],
            "the tap's press is read once"
        );
        hub.poll();
        assert!(reading_keys(hub).is_empty(), "then its release");
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake_with(true);
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub).left_x, 1.0);
        // The title reads the held key, as it does every frame: the tap latch
        // then has nothing to keep when the key is released below.
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        // A pad is switched on, in any slot: its input arrives, beside the
        // keyboard's, and no device comes or goes.
        host.lock().unwrap().pads[2] = Some(PadState { buttons: A, left_y: -0.5, ..Default::default() });
        hub.poll();
        let p = pad(hub);
        assert_eq!((p.buttons, p.left_x, p.left_y), (A, 1.0, -0.5));
        let device: *const Device = &hub.devices[FALLBACK];
        set_rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0)]);
        // And off again.
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(unregister(&hub.object, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::atomic::AtomicBool;
        static INSIDE: AtomicBool = AtomicBool::new(false);
        static LEAVE: AtomicBool = AtomicBool::new(false);
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "system" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            // From inside its own callback, unregistering fails at once.
            let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            INSIDE.store(true, Ordering::SeqCst);
            while !LEAVE.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let (hub, host) = fake();
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let mut token = 0;
        let context = (&raw const hub.object).cast_mut().cast();
        assert_eq!(
            register(&hub.object, std::ptr::null(), GAMEPAD_KIND, 1, 0, context, Some(slow), &mut token),
            S_OK
        );
        host.lock().unwrap().pads[1] = Some(PadState::default());
        let poller = std::thread::spawn(|| hub.poll());
        while !INSIDE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(!unregister(&hub.object, token, 5000), "times out while it runs");
        let leave = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            LEAVE.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(unregister(&hub.object, token, u64::MAX), "waits for it");
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        leave.join().unwrap();
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[2] as *const Device;
        let info = slot::<extern "system" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "system" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "system" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        rumble(device, &[0.5, 1.0, 1.0, 1.0]);
        rumble(&hub.devices[FALLBACK], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, 32767, 65535), (2, 0, 0)]);
    }

    #[test]
    fn gta_kbm_maps_pc_style_keys_and_smooths_mouse_look() {
        let keys = vec![
            key(b'W'),
            key(0xA0), // Left Shift -> A (Sprint)
            key(0x20), // Space -> X (Jump)
            key(b'R'), // R -> B (Reload)
            key(b'F'), // F -> Y (Enter/Exit vehicle)
            key(0x09), // Tab -> LB (Weapon wheel)
            key(b'Q'), // Q -> RB (Cover)
            key(0xA2), // Left Ctrl -> L3 (Crouch)
            key(b'C'), // C -> R3 (Look behind), not RT
            key(b'E'), // E -> D-pad Right (Interact)
            key(b'Z'), // Z -> D-pad Down (Minimap), not LT
            key(b'V'), // V -> View (Camera)
            key(0x1B), // Esc -> Menu
        ];
        // The built-in table is the game's PC controls; a file the player
        // edited is the table the layer reads.
        let mapped = fallback_for(&keys, &Bindings::built_in());
        assert_eq!(
            mapped.buttons,
            A | X
                | B
                | Y
                | LEFT_SHOULDER
                | RIGHT_SHOULDER
                | LEFT_STICK
                | RIGHT_STICK
                | RIGHT
                | DOWN
                | VIEW
                | MENU
        );
        assert_eq!(mapped.left_y, 1.0);
        assert_eq!(mapped.left_trigger, 0.0);
        assert_eq!(mapped.right_trigger, 0.0);

        // Mouse pad merges cleanly into the stand-in pad.
        let (hub, host) = fake_with(true);
        {
            let mut h = host.lock().unwrap();
            h.keys = vec![key(b'W')];
            h.mouse = PadState {
                buttons: RIGHT_STICK,
                left_trigger: 1.0,
                right_trigger: 1.0,
                right_x: 0.75,
                right_y: -0.25,
                ..Default::default()
            };
        }
        hub.poll();
        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        let got = pad(r);
        assert_eq!(got.buttons, RIGHT_STICK);
        assert_eq!(
            (
                got.left_y,
                got.left_trigger,
                got.right_trigger,
                got.right_x,
                got.right_y
            ),
            (1.0, 1.0, 1.0, 0.75, -0.25)
        );
        release(r);

        let mut look = MouseLook::default();
        let (rx, ry) = look.step(20, -10, POLL, 1.0, false);
        assert!(
            (0.3..=1.0).contains(&rx),
            "mouse right should push +right_x, got {rx}"
        );
        assert!(
            (0.15..=1.0).contains(&ry),
            "mouse up (-dy) should push +right_y, got {ry}"
        );
        // Inverted Y flips the vertical axis.
        look.reset();
        let (_, ry_inv) = look.step(0, -10, POLL, 1.0, true);
        assert!(ry_inv < -0.15, "invert_y should flip right_y, got {ry_inv}");
        // Decays back to zero when the mouse stops moving.
        for _ in 0..40 {
            look.step(0, 0, POLL, 1.0, false);
        }
        assert_eq!(look.step(0, 0, POLL, 1.0, false), (0.0, 0.0));
        // Low-sensitivity 1-pixel movement is not swallowed by the rest deadzone.
        let (fine_x, _) = look.step(1, 0, POLL, 0.3, false);
        assert!(
            fine_x > 0.0,
            "1px low-sens motion should stay non-zero, got {fine_x}"
        );

        // Strict boolean env parsing rejects "false", "0", " 0 ", and "".
        assert!(parse_env_flag("1"));
        assert!(parse_env_flag(" true "));
        assert!(parse_env_flag("YES"));
        assert!(!parse_env_flag("0"));
        assert!(!parse_env_flag(" 0 "));
        assert!(!parse_env_flag("false"));
        assert!(!parse_env_flag(""));

        // Dragging a held button from outside (chrome / another app) into the
        // client area must not fire triggers until released and pressed fresh.
        let mut buttons = MouseButtons::default();
        let none = [false; 5];
        let left = [true, false, false, false, false];
        let left_and_middle = [true, false, true, false, false];
        assert_eq!(buttons.update(left, true), none);
        assert_eq!(buttons.update(left, true), none);
        assert_eq!(buttons.update(none, true), none);
        assert_eq!(buttons.update(left, false), none);
        assert_eq!(buttons.update(left, true), none);
        assert_eq!(buttons.update(none, true), none);
        assert_eq!(buttons.update(left_and_middle, true), left_and_middle);
        assert_eq!(buttons.update(left_and_middle, false), left_and_middle);
        assert_eq!(buttons.update(none, false), none);
    }

    #[test]
    fn the_players_bindings_are_the_action_map_the_pad_reads() {
        let mut bindings = Bindings::built_in();
        bindings.set(Action::Forward, vec![0x70]); // F1, re-bound
        bindings.set(Action::Shoot, vec![b'K']);
        let pad = fallback_for(&[key(0x70), key(b'K')], &bindings);
        assert_eq!((pad.left_y, pad.right_trigger), (1.0, 1.0));
        // The key the file replaced no longer drives the action.
        assert_eq!(fallback_for(&[key(b'W')], &bindings).left_y, 0.0);
        // A key the file leaves out keeps its built-in action.
        assert_eq!(fallback_for(&[key(0x28)], &bindings).buttons, DOWN);
    }

    #[test]
    fn physical_controller_takeover_disarms_mouse_pad_when_not_one_pad() {
        let (hub, host) = fake_with(false);
        host.lock().unwrap().pads[0] = Some(PadState {
            buttons: A,
            ..Default::default()
        });
        hub.poll();
        assert_eq!(host.lock().unwrap().mouse_active_log.last(), Some(&false));

        host.lock().unwrap().pads[0] = None;
        hub.poll();
        assert_eq!(host.lock().unwrap().mouse_active_log.last(), Some(&true));
    }

    #[test]
    fn pad_activity_ignores_minor_drift_and_detects_real_input() {
        assert!(!pad_has_activity(&PadState::default()));
        assert!(!pad_has_activity(&PadState {
            left_x: 0.12,
            left_y: -0.20,
            right_x: 0.24,
            left_trigger: 0.10,
            ..Default::default()
        }));
        assert!(pad_has_activity(&PadState {
            buttons: A,
            ..Default::default()
        }));
        assert!(pad_has_activity(&PadState {
            left_x: 0.30,
            ..Default::default()
        }));
        assert!(pad_has_activity(&PadState {
            right_trigger: 0.20,
            ..Default::default()
        }));

        #[cfg(windows)]
        {
            GAMEPAD_CURSOR_HIDDEN.store(true, Ordering::Release);
            assert!(cursor_locked());
            assert!(note_mouse_activity());
            assert!(!note_mouse_activity());
            assert!(!GAMEPAD_CURSOR_HIDDEN.load(Ordering::Acquire));
        }
    }

    // The prompt-input detection of upstream #658: only a new push or a new
    // key press is the player picking a device up.
    #[cfg(windows)]
    #[test]
    fn drift_release_and_held_controls_do_not_take_prompts_back() {
        let idle = PadState::default();
        let drift = PadState {
            left_x: 0.2,
            right_y: -0.2,
            left_trigger: 0.1,
            ..idle
        };
        assert!(!pad_activity(&idle, &drift), "resting drift is not the player");
        let held = PadState {
            buttons: A,
            left_x: 0.8,
            ..idle
        };
        assert!(pad_activity(&idle, &held), "a fresh press is");
        assert!(!pad_activity(&held, &held), "a held control's renewed packet is not");
        assert!(!pad_activity(&held, &idle), "a release is not");
        assert!(
            !pad_activity(&held, &PadState { left_x: 0.81, ..held }),
            "a held stick's unchanged reading is not"
        );
        assert!(
            pad_activity(&held, &PadState { left_x: -0.8, ..held }),
            "a real move is"
        );
    }

    #[cfg(windows)]
    #[test]
    fn triggers_buttons_and_nonfinite_axes() {
        let idle = PadState::default();
        assert!(pad_activity(&idle, &PadState { right_trigger: 0.4, ..idle }));
        assert!(pad_activity(&idle, &PadState { buttons: 1, ..idle }));
        assert!(
            !pad_activity(&idle, &PadState { right_x: f32::NAN, ..idle }),
            "an unreadable axis is not input"
        );
        assert!(!pad_activity(&idle, &PadState { left_y: f32::INFINITY, ..idle }));
    }

    #[cfg(windows)]
    #[test]
    fn prompts_switch_on_a_new_key_press_not_while_a_key_is_held() {
        // The latch is process-wide, so this test drives it through one
        // sequence (no other test in the crate uses it).
        assert!(new_key_press(b"W"), "a fresh key press switches the prompts");
        assert!(!new_key_press(b"W"), "holding it does not");
        assert!(new_key_press(b"WA"), "a second key does");
        assert!(!new_key_press(b"WA"));
        assert!(!new_key_press(&[]), "a release is not a press");
        assert!(new_key_press(b"W"), "pressed again after a release");
        // Hotkeys and lock keys never switch the prompts (F1, CapsLock).
        assert!(!new_key_press(&[b'W', 0x70, 0x14]));
        assert!(!new_key_press(&[0x70, 0x14]));
    }

    // The wheel keys of upstream #689: a notch is a press, held and released.
    #[cfg(windows)]
    #[test]
    fn one_wheel_notch_is_one_press_of_its_key() {
        let t = Instant::now();
        let mut w = WheelPresses::default();
        assert_eq!(w.step(120, t), Some(KEY_WHEEL_UP));
        assert_eq!(
            w.step(0, t + Duration::from_millis(50)),
            Some(KEY_WHEEL_UP),
            "the press is held a moment"
        );
        assert_eq!(w.step(0, t + Duration::from_millis(120)), None, "then let go");
        assert_eq!(
            w.step(-240, t + Duration::from_millis(200)),
            Some(KEY_WHEEL_DOWN),
            "two notches down are one press down"
        );
        // A partial notch waits for the rest of it.
        let mut partial = WheelPresses::default();
        assert_eq!(partial.step(60, t), None);
        assert_eq!(partial.step(60, t + Duration::from_millis(10)), Some(KEY_WHEEL_UP));
        // A turn the other way drops what was left of the last one.
        let mut flip = WheelPresses::default();
        assert_eq!(flip.step(240, t), Some(KEY_WHEEL_UP));
        assert_eq!(flip.step(0, t + Duration::from_millis(120)), None);
        assert_eq!(flip.step(-120, t + Duration::from_millis(200)), Some(KEY_WHEEL_DOWN));
        // A fast spin does not run on for seconds: three presses wait at most.
        let mut spin = WheelPresses::default();
        assert_eq!(spin.step(120 * 20, t), Some(KEY_WHEEL_UP));
        assert_eq!(spin.waiting, WheelPresses::MOST_WAITING - 1);
    }
}
