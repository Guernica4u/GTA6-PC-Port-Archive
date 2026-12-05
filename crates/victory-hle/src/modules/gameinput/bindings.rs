//! The player's keyboard and mouse bindings: which keys and mouse buttons
//! drive each control of the keyboard's stand-in gamepad.
//!
//! Read from `VICTORY_MNK_BINDINGS` or, by default,
//! `%LOCALAPPDATA%\revictory\bindings.ini`; a file that is not there is
//! written with [`DEFAULT_BINDINGS`] on the first start. `VICTORY_MNK=1`
//! turns the layer, and the file, on (off by default), and `VICTORY_KBM_GTA=1` keeps the old
//! fixed layout instead (deprecated). The file is read once, at the start of
//! a run, and is the player's to edit (the format is described in the file
//! itself and in the README).
//!
//! The rest of this module is pure: [`parse`] turns the file into
//! [`Bindings`], and [`Bindings::pad`] and [`Bindings::prompt_keys`] turn the
//! keys held into the stand-in pad's reading and into the keys the title's
//! prompts show.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use victory_core::pad::{fallback_key, PadControl};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// The gamepad buttons the file can bind (name, button bit).
const BUTTONS: &[(&str, u32)] = &[
    ("A", A),
    ("B", B),
    ("X", X),
    ("Y", Y),
    ("LB", LEFT_SHOULDER),
    ("RB", RIGHT_SHOULDER),
    ("LS", LEFT_STICK),
    ("RS", RIGHT_STICK),
    ("Menu", MENU),
    ("View", VIEW),
    ("DpadUp", UP),
    ("DpadDown", DOWN),
    ("DpadLeft", LEFT),
    ("DpadRight", RIGHT),
];

/// The axes the file can bind, in the order [`Bindings::axes`] keeps them.
const AXES: [&str; 10] = [
    "LT",
    "RT",
    "MoveLeft",
    "MoveRight",
    "MoveDown",
    "MoveUp",
    // The right stick from keys: the camera turned without the mouse (and beside it).
    "LookLeft",
    "LookRight",
    "LookDown",
    "LookUp",
];

/// The camera's keys that `bindings.ini` does not name (a file written before
/// they existed, or one where only some lines were kept): I, K, J and L, as
/// the camera's keys of PC action games, each only where no other line of the
/// file uses it.
const LOOK_DEFAULTS: [(usize, u8); 4] = [(6, b'J'), (7, b'L'), (8, b'K'), (9, b'I')];

/// The mouse wheel as two pseudo virtual keys. Real keyboards have no VK 0x0E
/// or 0x0F (both unassigned, above the mouse buttons 0x01-0x06), so they
/// cannot collide with a key.
pub(crate) const WHEEL_UP: u8 = 0x0E;
pub(crate) const WHEEL_DOWN: u8 = 0x0F;
/// One wheel notch, as `WM_MOUSEWHEEL` counts (`WHEEL_DELTA`).
const WHEEL_DELTA: i32 = 120;
/// A notch presses its pseudo key this long, then lets go for [`WHEEL_GAP_MS`]:
/// a few polls of a title that reads the pad once a frame, so a press is not
/// missed, and notches queued behind each other are separate presses.
const WHEEL_PULSE_MS: u64 = 70;
const WHEEL_GAP_MS: u64 = 40;
/// Notches waiting to be pressed, at most: a wild spin is not played back for
/// seconds.
const WHEEL_QUEUE_MAX: usize = 16;

/// The mouse sensitivity the shipped file has, and what [`Bindings::sensitivity`]
/// is measured against: 0.135 is the default, higher turns faster.
pub(crate) const DEFAULT_SENSITIVITY: f32 = 0.135;

/// The file written on the first start: the README's defaults (sixmoon's).
pub(crate) const DEFAULT_BINDINGS: &str = include_str!("../../../../../bindings.example.txt");

/// The player's bindings: the keys and mouse buttons that drive each of the
/// stand-in pad's controls, and the mouse's sensitivity.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Bindings {
    /// Keys that press a gamepad button: virtual key and button bit.
    pub(crate) buttons: Vec<(u8, u32)>,
    /// Keys of each axis of [`AXES`]: held or not (not an amount).
    pub(crate) axes: [Vec<u8>; 10],
    /// The mouse's speed, [`DEFAULT_SENSITIVITY`] by default.
    pub(crate) sensitivity: f32,
}

/// The Windows virtual key a key's name stands for; `None` for a name that
/// names no key. `A`-`Z`, `0`-`9`, `0xNN` (hex), and the names below.
fn key(name: &str) -> Option<u8> {
    let name = name.trim().to_ascii_uppercase();
    if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(name.as_bytes()[0]);
    }
    if let Some(hex) = name.strip_prefix("0X") {
        return u8::from_str_radix(hex, 16)
            .ok()
            .filter(|v| *v > 0 && *v < 255);
    }
    Some(match name.as_str() {
        "MOUSE1" => 1,
        "MOUSE2" => 2,
        "MOUSE3" => 4,
        "MOUSE4" => 5,
        "MOUSE5" => 6,
        "WHEELUP" => WHEEL_UP,
        "WHEELDOWN" => WHEEL_DOWN,
        "BACKSPACE" => 8,
        "TAB" => 9,
        "ENTER" => 13,
        "SHIFT" => 16,
        "CTRL" => 17,
        "ALT" => 18,
        "LSHIFT" => 0xA0,
        "RSHIFT" => 0xA1,
        "LCTRL" => 0xA2,
        "RCTRL" => 0xA3,
        "LALT" => 0xA4,
        "RALT" => 0xA5,
        "ESC" => 27,
        "SPACE" => 32,
        "LEFT" => 37,
        "UP" => 38,
        "RIGHT" => 39,
        "DOWN" => 40,
        _ => return None,
    })
}

/// Puts a key on an action unless the action already has it: a line typed
/// twice, or the same key twice on one line, binds it once.
fn push_unique(keys: &mut Vec<u8>, key: u8) {
    if !keys.contains(&key) {
        keys.push(key);
    }
}

/// The bindings `file` holds, or why the file does not read.
pub(crate) fn parse(file: &str) -> Result<Bindings, String> {
    let mut bindings = Bindings {
        buttons: Vec::new(),
        axes: Default::default(),
        sensitivity: DEFAULT_SENSITIVITY,
    };
    let mut named = [false; 10];
    for (i, line) in file.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let err = || format!("invalid binding on line {}: {line}", i + 1);
        let (out, input) = line.split_once('=').ok_or_else(err)?;
        let out = out.trim();
        if out.eq_ignore_ascii_case("Sensitivity") {
            bindings.sensitivity = input
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|s| s.is_finite() && *s > 0.0)
                .ok_or_else(err)?;
            continue;
        }
        let keys = input
            .split(',')
            .map(|k| key(k).ok_or_else(err))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((_, bit)) = BUTTONS.iter().find(|(name, _)| name.eq_ignore_ascii_case(out)) {
            for key in keys {
                let button = (key, *bit);
                if !bindings.buttons.contains(&button) {
                    bindings.buttons.push(button);
                }
            }
        } else {
            let index = AXES
                .iter()
                .position(|s| s.eq_ignore_ascii_case(out))
                .ok_or_else(err)?;
            named[index] = true;
            for key in keys {
                push_unique(&mut bindings.axes[index], key);
            }
        }
    }
    for (axis, vk) in LOOK_DEFAULTS {
        let used = bindings
            .buttons
            .iter()
            .any(|(key, _)| *key == vk)
            || bindings.axes.iter().any(|keys| keys.contains(&vk));
        if !named[axis] && !used {
            push_unique(&mut bindings.axes[axis], vk);
        }
    }
    Ok(bindings)
}

/// Whether a key bound as `bound` is held: the key itself, or for a modifier
/// its left or right key (the keyboard device reports those, not the generic
/// virtual key `Shift`/`Ctrl`/`Alt` name).
fn held_by(bound: u8, held: &impl Fn(u8) -> bool) -> bool {
    if held(bound) {
        return true;
    }
    const EITHER: [(u8, [u8; 2]); 3] = [(16, [0xA0, 0xA1]), (17, [0xA2, 0xA3]), (18, [0xA4, 0xA5])];
    EITHER
        .iter()
        .find(|(generic, _)| *generic == bound)
        .is_some_and(|(_, sides)| sides.iter().any(|&side| held(side)))
}

impl Bindings {
    /// The stand-in pad's reading from the keys `held` names: the buttons any
    /// of their keys press, and each axis full when any of its keys is held
    /// (both ways at once cancelling).
    pub(crate) fn pad(&self, held: impl Fn(u8) -> bool) -> PadState {
        let axes = self.axes.each_ref().map(|keys| {
            u8::from(keys.iter().copied().any(|key| held_by(key, &held))) as f32
        });
        PadState {
            buttons: self
                .buttons
                .iter()
                .filter(|(key, _)| held_by(*key, &held))
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: axes[0],
            right_trigger: axes[1],
            left_x: axes[3] - axes[2],
            left_y: axes[5] - axes[4],
            right_x: axes[7] - axes[6],
            right_y: axes[9] - axes[8],
        }
    }

    /// The keys that drive `control`, first choice first; none when the file
    /// leaves the control unbound.
    pub(crate) fn keys_for(&self, control: PadControl) -> Vec<u8> {
        use PadControl as C;
        let bit = match control {
            C::A => A,
            C::B => B,
            C::X => X,
            C::Y => Y,
            C::LeftShoulder => LEFT_SHOULDER,
            C::RightShoulder => RIGHT_SHOULDER,
            C::LeftStick => LEFT_STICK,
            C::RightStick => RIGHT_STICK,
            C::Menu => MENU,
            C::View => VIEW,
            C::Up => UP,
            C::Down => DOWN,
            C::Left => LEFT,
            C::Right => RIGHT,
            _ => {
                let axis = match control {
                    C::LeftTrigger => 0,
                    C::RightTrigger => 1,
                    C::LeftStickLeft => 2,
                    C::LeftStickRight => 3,
                    C::LeftStickDown => 4,
                    C::LeftStickUp => 5,
                    C::RightStickLeft => 6,
                    C::RightStickRight => 7,
                    C::RightStickDown => 8,
                    C::RightStickUp => 9,
                    // Every control is in one of the two tables above.
                    _ => return Vec::new(),
                };
                return self.axes[axis].clone();
            }
        };
        self.buttons
            .iter()
            .filter(|(_, pressed)| *pressed == bit)
            .map(|(key, _)| *key)
            .collect()
    }

    /// Every control with the keys the title's prompts should show for it: the
    /// client's own keys, or the stand-in pad's key (README) for a control the
    /// file leaves unbound. The prompts then show key caps of the player's
    /// keyboard, mouse and wheel as the player bound them.
    pub(crate) fn prompt_keys(&self) -> Vec<(PadControl, Vec<u8>)> {
        PadControl::ALL
            .iter()
            .map(|&control| {
                let mut keys = self.keys_for(control);
                if keys.is_empty() {
                    keys.push(fallback_key(control));
                }
                (control, keys)
            })
            .collect()
    }
}

/// Turns wheel deltas into key presses. A wheel has no held state, so each
/// whole notch is one short press of its pseudo key, played one after another.
#[derive(Debug, Default)]
pub(crate) struct Wheel {
    /// Delta short of a whole notch (smooth-scroll wheels and touchpads send
    /// fractions).
    rest: i32,
    queue: std::collections::VecDeque<u8>,
    /// The key being pressed, and until when (ms).
    now: Option<(u8, u64)>,
    /// No new press before this time (ms).
    free_at: u64,
}

impl Wheel {
    /// Takes a wheel delta (positive: away from the user, up) and queues the
    /// notches it completes. A turn the other way drops what was left of the
    /// first.
    pub(crate) fn scroll(&mut self, delta: i32) {
        if delta != 0 && self.rest != 0 && (delta < 0) != (self.rest < 0) {
            self.rest = 0;
        }
        self.rest = self.rest.saturating_add(delta);
        let key = if self.rest > 0 { WHEEL_UP } else { WHEEL_DOWN };
        let notches = (self.rest / WHEEL_DELTA).unsigned_abs() as usize;
        self.rest %= WHEEL_DELTA;
        for _ in 0..notches {
            if self.queue.len() < WHEEL_QUEUE_MAX {
                self.queue.push_back(key);
            }
        }
    }

    /// The pseudo key pressed at time `ms` (rising), if any.
    pub(crate) fn poll(&mut self, ms: u64) -> Option<u8> {
        if let Some((key, until)) = self.now {
            if ms < until {
                return Some(key);
            }
            self.now = None;
            self.free_at = until + WHEEL_GAP_MS;
        }
        if ms >= self.free_at
            && let Some(key) = self.queue.pop_front()
        {
            self.now = Some((key, ms + WHEEL_PULSE_MS));
            return Some(key);
        }
        None
    }
}

/// Whether the keyboard and mouse layer is on (`VICTORY_MNK=1` turns it on;
/// it is off by default).
fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("VICTORY_MNK").is_ok_and(|v| super::parse_env_flag(&v))
    });
    *ON
}

/// The file the bindings are read from: `VICTORY_MNK_BINDINGS` when set,
/// else `%LOCALAPPDATA%\revictory\bindings.ini`.
fn path() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("VICTORY_MNK_BINDINGS").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(named));
    }
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("revictory").join("bindings.ini"))
}

/// Writes the shipped defaults to `file` (with its folder) when it is not
/// there yet, so that the player has something to edit.
fn write_defaults(file: &Path) {
    if file.exists() {
        return;
    }
    let written = (|| {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(file, DEFAULT_BINDINGS)
    })();
    match written {
        Ok(()) => tracing::info!(path = %file.display(), "wrote the default mouse and keyboard bindings"),
        Err(error) => tracing::warn!(path = %file.display(), %error, "could not write the default mouse and keyboard bindings"),
    }
}

/// The player's bindings, read once. `None` when the fixed GTA layout was
/// asked for (`VICTORY_KBM_GTA=1`, kept exactly as it was), the layer is off
/// (`VICTORY_MNK=0`), the file cannot be found on this PC, or it does not
/// read: the stand-in pad then keeps its built-in keys.
pub(crate) fn load() -> Option<Bindings> {
    if super::gta_kbm() {
        tracing::info!(
            "keeping the fixed VICTORY_KBM_GTA keyboard layout; bindings.ini is not read until VICTORY_KBM_GTA is unset"
        );
        return None;
    }
    if !on() {
        tracing::info!("keyboard and mouse bindings off (set VICTORY_MNK=1 to turn them on)");
        return None;
    }
    let Some(file) = path() else {
        tracing::warn!("keyboard and mouse bindings off: neither VICTORY_MNK_BINDINGS nor %LOCALAPPDATA% is set");
        return None;
    };
    write_defaults(&file);
    match std::fs::read_to_string(&file)
        .map_err(|e| e.to_string())
        .and_then(|text| parse(&text))
    {
        Ok(bindings) => {
            tracing::info!(path = %file.display(), "mouse and keyboard bindings read");
            Some(bindings)
        }
        Err(error) => {
            tracing::warn!(path = %file.display(), %error, "mouse and keyboard bindings off until the file reads; the stand-in pad keeps its built-in keys");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `held` that names just these virtual keys.
    fn held(keys: &[u8]) -> impl Fn(u8) -> bool + '_ {
        move |vk| keys.contains(&vk)
    }

    #[test]
    fn the_shipped_file_has_the_source_defaults() {
        let bindings = parse(DEFAULT_BINDINGS).unwrap();
        assert_eq!(bindings.sensitivity, DEFAULT_SENSITIVITY);
        // Left mouse shoots (RT), right aims (LT).
        assert_eq!(bindings.axes[1], [1]);
        assert_eq!(bindings.axes[0], [2]);
        // Movement on W/A/S/D, the camera on I/J/K/L.
        assert_eq!(
            (
                &bindings.axes[5],
                &bindings.axes[4],
                &bindings.axes[2],
                &bindings.axes[3]
            ),
            (&vec![b'W'], &vec![b'S'], &vec![b'A'], &vec![b'D'])
        );
        assert_eq!(
            (
                &bindings.axes[6],
                &bindings.axes[7],
                &bindings.axes[8],
                &bindings.axes[9]
            ),
            (&vec![b'J'], &vec![b'L'], &vec![b'K'], &vec![b'I'])
        );
        // Menus keep Enter and Esc, and the arrows stay the D-pad.
        assert!(bindings.buttons.contains(&(0x0D, A)));
        assert!(bindings.buttons.contains(&(0x1B, MENU)));
        assert!(bindings.buttons.contains(&(38, UP)));
        // A key name the file does not know is an error, not a silent no-op.
        assert!(parse("RT = NotAKey").is_err());
    }

    #[test]
    fn key_names_and_codes_parse_as_their_windows_keys() {
        assert_eq!(key("w"), Some(b'W'));
        assert_eq!(key(" 7 "), Some(b'7'));
        assert_eq!(key("Mouse1"), Some(1));
        assert_eq!(key("mouse5"), Some(6));
        assert_eq!(key("WheelUp"), Some(WHEEL_UP));
        assert_eq!(key("wheeldown"), Some(WHEEL_DOWN));
        assert_eq!(key("Enter"), Some(13));
        assert_eq!(key("0xA2"), Some(0xA2));
        assert_eq!(key("0x0e"), Some(WHEEL_UP));
        assert_eq!(key("0x00"), None);
        assert_eq!(key("0xFF"), None);
        assert_eq!(key("Shift+W"), None);
        assert!(parse("A = Space, NotAKey").is_err());
    }

    #[test]
    fn a_key_is_bound_once_even_if_the_file_names_it_twice() {
        let bindings = parse("A = Space, Space\nA = space").unwrap();
        let keys = bindings.keys_for(PadControl::A);
        assert_eq!(keys, [0x20]);
        let axes = parse("LookUp = I\nLookUp = Up, Up").unwrap();
        assert_eq!(axes.axes[9], [b'I', 38]);
    }

    #[test]
    fn modifiers_match_either_side_and_specific_keys_only_their_own() {
        let bindings = parse("A = Shift\nB = Ctrl\nX = Alt\nY = LShift").unwrap();
        let pad = |keys: &[u8]| bindings.pad(held(keys));
        assert_ne!(pad(&[0xA0]).buttons & A, 0, "left shift presses a Shift binding");
        assert_ne!(pad(&[0xA1]).buttons & A, 0, "right shift too");
        assert_ne!(pad(&[0xA2]).buttons & B, 0, "left ctrl presses a Ctrl binding");
        assert_ne!(pad(&[0xA3]).buttons & B, 0);
        assert_ne!(pad(&[0xA4]).buttons & X, 0, "left alt presses an Alt binding");
        assert_ne!(pad(&[0xA5]).buttons & X, 0);
        // `LShift` names that key only: the right one is another key.
        assert_ne!(pad(&[0xA0]).buttons & Y, 0);
        assert_eq!(pad(&[0xA1]).buttons & Y, 0);
        // The generic virtual keys themselves still match (a raw state query).
        assert_ne!(pad(&[0x10]).buttons & A, 0);
    }

    #[test]
    fn prompt_keys_show_the_players_keys_and_the_defaults_beside() {
        let bindings = parse(
            "A = Space, Enter\nRT = Mouse1\nDpadUp = WheelUp\nSensitivity = 2",
        )
        .unwrap();
        let prompts = bindings.prompt_keys();
        let keys = |control: PadControl| {
            prompts
                .iter()
                .find(|(c, _)| *c == control)
                .map(|(_, keys)| keys.clone())
                .unwrap()
        };
        assert_eq!(keys(PadControl::A), [0x20, 0x0D]);
        assert_eq!(keys(PadControl::RightTrigger), [1]);
        assert_eq!(keys(PadControl::Up), [WHEEL_UP]);
        // A control the file leaves unbound keeps the stand-in pad's key (View: Tab).
        assert_eq!(keys(PadControl::View), [fallback_key(PadControl::View)]);
        assert_eq!(prompts.len(), PadControl::ALL.len());
    }

    #[test]
    fn camera_keys_come_to_files_without_them() {
        // A file from before the camera's keys: I, J, K and L, unless another line has the key.
        let old = parse("MoveUp = W\nA = Space\nY = I").unwrap();
        assert_eq!(old.axes[9], Vec::<u8>::new(), "I is Y's here");
        assert_eq!(
            (&old.axes[6], &old.axes[7], &old.axes[8]),
            (&vec![b'J'], &vec![b'L'], &vec![b'K'])
        );
        // A file that names one of them keeps its own, and the others still come.
        let own = parse("LookUp = Up").unwrap();
        assert_eq!(own.axes[9], vec![38]);
        assert_eq!(
            (&own.axes[6], &own.axes[7], &own.axes[8]),
            (&vec![b'J'], &vec![b'L'], &vec![b'K'])
        );
        // The right stick is the sum of both directions, full over each way.
        let bindings = parse("LookUp = I\nLookRight = L").unwrap();
        let pad = bindings.pad(held(b"IL"));
        assert_eq!((pad.right_x, pad.right_y), (1.0, 1.0));
    }

    #[test]
    fn a_broken_line_names_itself() {
        let error = parse("A = Space\n\nB = NotAKey").unwrap_err();
        assert!(error.contains("line 3"), "{error}");
        assert!(error.contains("B = NotAKey"), "{error}");
        assert!(parse("Sensitivity = 0").is_err());
        assert!(parse("Sensitivity = fast").is_err());
        assert!(parse("NoSuchAction = W").is_err());
        // A file with nothing but comments still gets the camera's keys.
        let empty = parse("# nothing").unwrap();
        assert_eq!(
            (
                &empty.axes[6],
                &empty.axes[7],
                &empty.axes[8],
                &empty.axes[9]
            ),
            (&vec![b'J'], &vec![b'L'], &vec![b'K'], &vec![b'I'])
        );
    }

    #[test]
    fn a_missing_file_is_written_with_the_defaults_and_a_present_one_is_kept() {
        let folder = std::env::temp_dir().join(format!("revictory-bindings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let file = folder.join("bindings.ini");
        write_defaults(&file);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), DEFAULT_BINDINGS);
        // The player's file is never rewritten.
        std::fs::write(&file, "A = Space\n").unwrap();
        write_defaults(&file);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "A = Space\n");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn wheel_notch_is_one_pulse_then_gap() {
        let mut wheel = Wheel::default();
        wheel.scroll(120);
        assert_eq!(wheel.poll(1000), Some(WHEEL_UP));
        assert_eq!(wheel.poll(1069), Some(WHEEL_UP));
        assert_eq!(wheel.poll(1070), None);
        wheel.scroll(-240);
        // Two queued notches are two presses, with a gap between.
        assert_eq!(wheel.poll(1080), None);
        assert_eq!(wheel.poll(1110), Some(WHEEL_DOWN));
        assert_eq!(wheel.poll(1179), Some(WHEEL_DOWN));
        assert_eq!(wheel.poll(1180), None);
        assert_eq!(wheel.poll(1219), None);
        assert_eq!(wheel.poll(1220), Some(WHEEL_DOWN));
        assert_eq!(wheel.poll(1290), None);
        assert_eq!(wheel.poll(2000), None);
    }

    #[test]
    fn wheel_fractions_add_up_and_reversal_drops_them() {
        let mut wheel = Wheel::default();
        wheel.scroll(60);
        assert_eq!(wheel.poll(0), None);
        wheel.scroll(60);
        assert_eq!(wheel.poll(0), Some(WHEEL_UP));
        let mut wheel = Wheel::default();
        wheel.scroll(100);
        wheel.scroll(-100);
        assert_eq!(wheel.poll(0), None);
        let mut wheel = Wheel::default();
        wheel.scroll(120 * 100);
        assert_eq!(wheel.queue.len(), WHEEL_QUEUE_MAX);
    }
}
