//! The player's keyboard and mouse bindings: which key or mouse button drives
//! each action of the keyboard's stand-in gamepad.
//!
//! The file is `%LOCALAPPDATA%\revictory\bindings.txt`, the house's plain
//! settings style (like `overlay.txt`): one action per line, `action = key,
//! key`, the keys that drive it after the `=`, first choice first (the first
//! is the key its prompt shows), and `#` starting a comment. A missing file
//! is the built-in table ([`Bindings::built_in`]); a line that does not read
//! is logged once and ignored, never stopping the run. The keyboard and mouse
//! layer (`VICTORY_KBM_GTA=1`) reads the file at the start of a run, and the
//! F1 menu's Keyboard & Mouse page edits it and applies it live.
//!
//! The input layer and the prompts both read the bindings, so the keys that
//! work are the keys shown: [`key_label`] is what a prompt or the menu draws
//! for a key.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::pad::{
    PadControl, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
};

/// The actions the game has a control for, in the order the menu and the file
/// list them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Forward,
    Back,
    Left,
    Right,
    LookUp,
    LookDown,
    LookLeft,
    LookRight,
    Camera,
    LookBehind,
    Sprint,
    Jump,
    Crouch,
    EnterVehicle,
    Interact,
    Reload,
    Cover,
    WeaponWheel,
    Phone,
    CharacterWheel,
    Throw,
    Pause,
    Aim,
    Shoot,
}

/// Every action, in the order the file lists them.
pub const ACTIONS: usize = 24;

impl Action {
    /// Every action, grouped as the menu shows them.
    pub const ALL: [Action; ACTIONS] = [
        Action::Forward,
        Action::Back,
        Action::Left,
        Action::Right,
        Action::LookUp,
        Action::LookDown,
        Action::LookLeft,
        Action::LookRight,
        Action::Camera,
        Action::LookBehind,
        Action::Sprint,
        Action::Jump,
        Action::Crouch,
        Action::EnterVehicle,
        Action::Interact,
        Action::Reload,
        Action::Cover,
        Action::WeaponWheel,
        Action::Phone,
        Action::CharacterWheel,
        Action::Throw,
        Action::Pause,
        Action::Aim,
        Action::Shoot,
    ];

    /// The action's name in the file.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Action::Forward => "forward",
            Action::Back => "back",
            Action::Left => "left",
            Action::Right => "right",
            Action::LookUp => "look_up",
            Action::LookDown => "look_down",
            Action::LookLeft => "look_left",
            Action::LookRight => "look_right",
            Action::Camera => "camera",
            Action::LookBehind => "look_behind",
            Action::Sprint => "sprint",
            Action::Jump => "jump",
            Action::Crouch => "crouch",
            Action::EnterVehicle => "enter_vehicle",
            Action::Interact => "interact",
            Action::Reload => "reload",
            Action::Cover => "cover",
            Action::WeaponWheel => "weapon_wheel",
            Action::Phone => "phone",
            Action::CharacterWheel => "character_wheel",
            Action::Throw => "throw",
            Action::Pause => "pause",
            Action::Aim => "aim",
            Action::Shoot => "shoot",
        }
    }

    /// The action's name in the menu.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Action::Forward => "Forward",
            Action::Back => "Back",
            Action::Left => "Left",
            Action::Right => "Right",
            Action::LookUp => "Look up",
            Action::LookDown => "Look down",
            Action::LookLeft => "Look left",
            Action::LookRight => "Look right",
            Action::Camera => "Camera",
            Action::LookBehind => "Look behind",
            Action::Sprint => "Sprint",
            Action::Jump => "Jump",
            Action::Crouch => "Crouch",
            Action::EnterVehicle => "Enter / exit vehicle",
            Action::Interact => "Interact",
            Action::Reload => "Reload",
            Action::Cover => "Take cover",
            Action::WeaponWheel => "Weapon wheel",
            Action::Phone => "Phone",
            Action::CharacterWheel => "Character wheel",
            Action::Throw => "Throw",
            Action::Pause => "Pause / map",
            Action::Aim => "Aim / brake",
            Action::Shoot => "Shoot / gas",
        }
    }

    /// The action's meaning in the game, as the menu's hint says it.
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Action::Forward => "Left stick up: walk and run forward",
            Action::Back => "Left stick down: walk and run back",
            Action::Left => "Left stick left: move left",
            Action::Right => "Left stick right: move right",
            Action::LookUp => "Right stick up: turn the camera up, beside the mouse",
            Action::LookDown => "Right stick down: turn the camera down, beside the mouse",
            Action::LookLeft => "Right stick left: turn the camera left, beside the mouse",
            Action::LookRight => "Right stick right: turn the camera right, beside the mouse",
            Action::Camera => "View: the camera, third person and first person",
            Action::LookBehind => "R3: look behind, special ability, horn",
            Action::Sprint => "A: sprint, confirm in menus",
            Action::Jump => "X: jump, climb, vault",
            Action::Crouch => "L3: crouch, stealth, horn",
            Action::EnterVehicle => "Y: interact, enter and leave a vehicle",
            Action::Interact => "D-pad right: interact, talk",
            Action::Reload => "B: reload, back out of menus",
            Action::Cover => "RB: take cover, handbrake",
            Action::WeaponWheel => "LB: weapon wheel, inventory",
            Action::Phone => "D-pad up: phone",
            Action::CharacterWheel => "D-pad down: character wheel, minimap",
            Action::Throw => "D-pad left: throw, context left",
            Action::Pause => "Menu: pause, map",
            Action::Aim => "LT: aim, brake and reverse",
            Action::Shoot => "RT: shoot, attack, gas",
        }
    }

    /// The heading the menu groups the action under.
    #[must_use]
    pub const fn section(self) -> &'static str {
        match self {
            Action::Forward | Action::Back | Action::Left | Action::Right => "Movement",
            Action::LookUp
            | Action::LookDown
            | Action::LookLeft
            | Action::LookRight
            | Action::Camera
            | Action::LookBehind => "Camera",
            Action::Sprint
            | Action::Jump
            | Action::Crouch
            | Action::EnterVehicle
            | Action::Interact
            | Action::Reload
            | Action::Cover
            | Action::WeaponWheel => "On foot & vehicle",
            Action::Phone | Action::CharacterWheel | Action::Throw => "D-pad",
            Action::Pause => "Menus",
            Action::Aim | Action::Shoot => "Mouse",
        }
    }

    /// The stand-in gamepad control the action drives.
    #[must_use]
    pub const fn control(self) -> PadControl {
        match self {
            Action::Forward => PadControl::LeftStickUp,
            Action::Back => PadControl::LeftStickDown,
            Action::Left => PadControl::LeftStickLeft,
            Action::Right => PadControl::LeftStickRight,
            Action::LookUp => PadControl::RightStickUp,
            Action::LookDown => PadControl::RightStickDown,
            Action::LookLeft => PadControl::RightStickLeft,
            Action::LookRight => PadControl::RightStickRight,
            Action::Camera => PadControl::View,
            Action::LookBehind => PadControl::RightStick,
            Action::Sprint => PadControl::A,
            Action::Jump => PadControl::X,
            Action::Crouch => PadControl::LeftStick,
            Action::EnterVehicle => PadControl::Y,
            Action::Interact => PadControl::Right,
            Action::Reload => PadControl::B,
            Action::Cover => PadControl::RightShoulder,
            Action::WeaponWheel => PadControl::LeftShoulder,
            Action::Phone => PadControl::Up,
            Action::CharacterWheel => PadControl::Down,
            Action::Throw => PadControl::Left,
            Action::Pause => PadControl::Menu,
            Action::Aim => PadControl::LeftTrigger,
            Action::Shoot => PadControl::RightTrigger,
        }
    }

    /// The action `name` names (the file's spelling, ASCII case and `-` or
    /// space for `_` ignored), if any.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Action> {
        let normalized: String = name
            .trim()
            .chars()
            .map(|c| if c == '-' || c == ' ' { '_' } else { c })
            .collect::<String>()
            .to_ascii_lowercase();
        Action::ALL.iter().copied().find(|action| action.name() == normalized)
    }
}

/// The keys the built-in table binds to each action: the game's PC keyboard
/// and mouse controls, which is what a run without a file uses.
fn built_in_keys(action: Action) -> &'static [u8] {
    match action {
        Action::Forward => b"W",
        Action::Back => b"S",
        Action::Left => b"A",
        Action::Right => b"D",
        Action::LookUp => b"I",
        Action::LookDown => b"K",
        Action::LookLeft => b"J",
        Action::LookRight => b"L",
        Action::Camera => b"V",
        // C, H, Caps Lock, and the middle mouse button as before.
        Action::LookBehind => &[b'C', b'H', 0x14, 0x04],
        // Left or right Shift, and Enter for menus.
        Action::Sprint => &[0x10, VK_RETURN],
        Action::Jump => &[0x20, b'X'],
        Action::Crouch => &[0x11],
        Action::EnterVehicle => b"F",
        Action::Interact => &[b'E', VK_RIGHT],
        Action::Reload => &[b'R', VK_BACK],
        Action::Cover => b"Q",
        Action::WeaponWheel => &[VK_TAB],
        Action::Phone => &[VK_UP, b'M'],
        Action::CharacterWheel => &[VK_DOWN, b'Z'],
        Action::Throw => &[VK_LEFT, b'G'],
        Action::Pause => &[VK_ESCAPE, b'P'],
        Action::Aim => &[0x02],
        Action::Shoot => &[0x01],
    }
}

/// The player's bindings: the keys and mouse buttons that drive each action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bindings {
    keys: [Vec<u8>; ACTIONS],
}

impl Bindings {
    /// The built-in table: the game's PC keyboard and mouse controls.
    #[must_use]
    pub fn built_in() -> Self {
        let mut bindings = Self { keys: std::array::from_fn(|_| Vec::new()) };
        for action in Action::ALL {
            bindings.keys[action as usize] = built_in_keys(action).to_vec();
        }
        bindings
    }

    /// The keys that drive `action`, first choice first; empty when unbound.
    #[must_use]
    pub fn keys_for(&self, action: Action) -> &[u8] {
        &self.keys[action as usize]
    }

    /// Has `action` driven by `keys` (which replaces what it had).
    pub fn set(&mut self, action: Action, keys: Vec<u8>) {
        self.keys[action as usize] = keys;
    }

    /// Whether any of `action`'s keys is held.
    pub fn held(&self, action: Action, held: impl Fn(u8) -> bool) -> bool {
        self.keys_for(action).iter().copied().any(|key| held_by(key, &held))
    }

    /// Whether any action is currently bound to `vk`.
    #[must_use]
    pub fn uses_key(&self, vk: u8) -> bool {
        self.keys.iter().any(|list| list.contains(&vk))
    }

    /// Every action with the keys the prompts show for its control; an action
    /// with no key is left out, so its control keeps its gamepad picture.
    #[must_use]
    pub fn prompt_keys(&self) -> Vec<(PadControl, Vec<u8>)> {
        Action::ALL
            .iter()
            .filter(|action| !self.keys_for(**action).is_empty())
            .map(|&action| (action.control(), self.keys_for(action).to_vec()))
            .collect()
    }

    /// The file's text: the header, then every action with its keys, grouped
    /// under its heading.
    #[must_use]
    pub fn to_file(&self) -> String {
        let mut text = String::from(HEADER);
        let mut section = "";
        for action in Action::ALL {
            if action.section() != section {
                section = action.section();
                text.push('\n');
                text.push_str("# ");
                text.push_str(section);
                text.push('\n');
            }
            let keys: Vec<String> = self.keys_for(action).iter().map(|&key| file_name(key)).collect();
            text.push_str(action.name());
            if keys.is_empty() {
                text.push_str(" =\n");
            } else {
                text.push_str(" = ");
                text.push_str(&keys.join(", "));
                text.push('\n');
            }
        }
        text
    }
}

impl Default for Bindings {
    fn default() -> Self {
        Self::built_in()
    }
}

/// Why a line of the file did not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    /// The line's number in the file, counting from one.
    pub line: usize,
    /// The line as the file has it.
    pub text: String,
}

/// The bindings `text` holds, and the lines that did not read. A line names
/// one action; every action a file does not name keeps the built-in keys.
#[must_use]
pub fn parse_file(text: &str) -> (Bindings, Vec<Issue>) {
    let mut bindings = Bindings::built_in();
    let mut issues = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let issue = |line: &str| Issue { line: index + 1, text: line.to_owned() };
        let Some((name, value)) = line.split_once('=') else {
            issues.push(issue(line));
            continue;
        };
        let Some(action) = Action::from_name(name) else {
            issues.push(issue(line));
            continue;
        };
        let mut keys = Vec::new();
        let mut read = true;
        for key in value.split(',') {
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            match key_name(key) {
                Some(vk) if !keys.contains(&vk) => keys.push(vk),
                Some(_) => {}
                None => read = false,
            }
        }
        // A line with a key that does not read is ignored whole, not applied
        // with only some of its keys.
        if read {
            bindings.set(action, keys);
        } else {
            issues.push(issue(line));
        }
    }
    (bindings, issues)
}

/// The bindings file's path: `%LOCALAPPDATA%\revictory\bindings.txt` (else the
/// platform's user folder, as [`crate::config`] resolves it).
#[must_use]
pub fn path() -> Option<PathBuf> {
    crate::config::default_dir("bindings.txt").ok()
}

/// Whether the keyboard and mouse layer is on (`VICTORY_KBM_GTA=1`, the switch
/// the launcher sets): only then do the bindings drive the game.
#[must_use]
pub fn enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var("VICTORY_KBM_GTA").is_ok_and(|value| flag(&value)));
    *ENABLED
}

/// The switch's spellings: `1`, `true`, `yes`, `on`, ASCII case and
/// surrounding space ignored.
fn flag(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// The bindings in `path`, or the built-in table when it is missing or does
/// not read; each line that does not read is logged once.
#[must_use]
pub fn load_from(path: &Path) -> Bindings {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Bindings::built_in(),
        Err(error) => {
            tracing::warn!(error = %error, path = %path.display(), "bindings: the file did not read; the built-in keys are used");
            return Bindings::built_in();
        }
    };
    let (bindings, issues) = parse_file(&text);
    for issue in issues {
        tracing::warn!(line = issue.line, text = %issue.text, "bindings: a line did not read and is ignored");
    }
    bindings
}

/// Writes `bindings` to `path` atomically (temp file + rename), making its folder.
pub fn save_to(path: &Path, bindings: &Bindings) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let content = bindings.to_file();
    let tmp = path.with_extension("txt.new");
    if std::fs::write(&tmp, &content).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, content)
}

/// The bindings for a run: the file's, or the built-in table when it is
/// missing; a missing file is written with the built-in table when the layer
/// is on, so the player has one to edit.
#[must_use]
pub fn load() -> Bindings {
    let Some(path) = path() else {
        tracing::warn!("bindings: there is no user folder; the built-in keys are used");
        return Bindings::built_in();
    };
    let missing = !path.exists();
    let bindings = load_from(&path);
    if missing && enabled()
        && let Err(error) = save_to(&path, &bindings)
    {
        tracing::warn!(error = %error, path = %path.display(), "bindings: the file could not be written");
    }
    bindings
}

/// The bindings the running game reads: [`load`] once at the start, then the
/// F1 menu's edits.
static CURRENT: LazyLock<RwLock<Bindings>> = LazyLock::new(|| RwLock::new(Bindings::built_in()));

fn current_mut() -> RwLockWriteGuard<'static, Bindings> {
    CURRENT.write().unwrap_or_else(PoisonError::into_inner)
}

/// The bindings the running game reads.
pub fn current() -> RwLockReadGuard<'static, Bindings> {
    CURRENT.read().unwrap_or_else(PoisonError::into_inner)
}

/// A copy of the bindings the running game reads (for a frame that draws
/// them).
#[must_use]
pub fn snapshot() -> Bindings {
    current().clone()
}

/// Has the running game and the prompts use `bindings`.
pub fn install(bindings: Bindings) {
    *current_mut() = bindings;
}

/// Has `action` driven by `keys` from now on and writes the file; `Err` says
/// why the file could not be written (the game still uses the new keys).
pub fn set(action: Action, keys: Vec<u8>) -> Result<(), String> {
    let bindings = {
        let mut bindings = current_mut();
        bindings.set(action, keys);
        bindings.clone()
    };
    write_file(&bindings)
}

/// Unbinds `action` and writes the file.
pub fn clear(action: Action) -> Result<(), String> {
    set(action, Vec::new())
}

/// The keys the built-in table binds to `action`.
#[must_use]
pub fn built_in_keys_for(action: Action) -> Vec<u8> {
    built_in_keys(action).to_vec()
}

/// Puts `action` back to its built-in key(s) and writes the file, leaving the
/// other actions as they are — the per-control reset of
/// gamingwithhomie/larp#3637's keys tab.
pub fn reset_action(action: Action) -> Result<(), String> {
    set(action, built_in_keys_for(action))
}

/// Puts every action back to the built-in key and writes the file.
pub fn reset() -> Result<(), String> {
    let bindings = Bindings::built_in();
    install(bindings.clone());
    write_file(&bindings)
}

fn write_file(bindings: &Bindings) -> Result<(), String> {
    let Some(path) = path() else {
        return Err("there is no user folder for bindings.txt".to_owned());
    };
    save_to(&path, bindings).map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// The file's name for a virtual key.
fn file_name(key: u8) -> String {
    // F1..F12 are names, not the letters their codes would read as.
    if (0x70..=0x7B).contains(&key) {
        return format!("F{}", key - 0x6F);
    }
    let name = match key {
        0x01 => "Mouse1",
        0x02 => "Mouse2",
        0x04 => "Mouse3",
        0x05 => "Mouse4",
        0x06 => "Mouse5",
        // The mouse wheel: one notch is one press of this key (`gameinput`).
        0x0E => "WheelUp",
        0x0F => "WheelDown",
        VK_BACK => "Backspace",
        VK_TAB => "Tab",
        VK_RETURN => "Enter",
        0x10 => "Shift",
        0x11 => "Ctrl",
        0x12 => "Alt",
        0x14 => "CapsLock",
        0xA0 => "LShift",
        0xA1 => "RShift",
        0xA2 => "LCtrl",
        0xA3 => "RCtrl",
        0xA4 => "LAlt",
        0xA5 => "RAlt",
        VK_ESCAPE => "Esc",
        0x20 => "Space",
        VK_LEFT => "Left",
        VK_UP => "Up",
        VK_RIGHT => "Right",
        VK_DOWN => "Down",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x23 => "End",
        0x24 => "Home",
        0x2D => "Insert",
        0x2E => "Delete",
        _ => "",
    };
    if !name.is_empty() {
        name.to_owned()
    } else if key.is_ascii_digit() || key.is_ascii_uppercase() {
        // Characters are their own names; every other key is hex, so that a
        // virtual key such as F1 (`0x70`) never reads back as the letter P.
        char::from(key).to_string()
    } else {
        format!("0x{key:02X}")
    }
}

/// The virtual key a file's key name stands for; `None` for a name that names
/// no key. `A`-`Z`, `0`-`9`, `0xNN` (hex), the mouse buttons and the names
/// [`file_name`] writes.
fn key_name(name: &str) -> Option<u8> {
    let name = name.trim().to_ascii_uppercase();
    if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(name.as_bytes()[0]);
    }
    if let Some(hex) = name.strip_prefix("0X") {
        return u8::from_str_radix(hex, 16).ok().filter(|key| *key > 0);
    }
    // F1..F12: a number after an F, nothing else.
    if let Some(number) = name.strip_prefix('F').and_then(|digits| digits.parse::<u8>().ok())
        && (1..=12).contains(&number)
    {
        return Some(0x6F + number);
    }
    Some(match name.as_str() {
        "MOUSE1" => 0x01,
        "MOUSE2" => 0x02,
        "MOUSE3" => 0x04,
        "MOUSE4" => 0x05,
        "MOUSE5" => 0x06,
        "WHEELUP" => 0x0E,
        "WHEELDOWN" => 0x0F,
        "BACKSPACE" => VK_BACK,
        "TAB" => VK_TAB,
        "ENTER" => VK_RETURN,
        "SHIFT" => 0x10,
        "CTRL" => 0x11,
        "ALT" => 0x12,
        "CAPSLOCK" | "CAPS" => 0x14,
        "LSHIFT" => 0xA0,
        "RSHIFT" => 0xA1,
        "LCTRL" => 0xA2,
        "RCTRL" => 0xA3,
        "LALT" => 0xA4,
        "RALT" => 0xA5,
        "ESC" => VK_ESCAPE,
        "SPACE" => 0x20,
        "LEFT" => VK_LEFT,
        "UP" => VK_UP,
        "RIGHT" => VK_RIGHT,
        "DOWN" => VK_DOWN,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "END" => 0x23,
        "HOME" => 0x24,
        "INSERT" | "INS" => 0x2D,
        "DELETE" | "DEL" => 0x2E,
        _ => return None,
    })
}

/// Whether the key bound as `bound` is held: the key itself or, for a
/// modifier named apart from its sides, either side (devices report the sides
/// as `0xA0..=0xA5`, not the generic `Shift`/`Ctrl`/`Alt`).
fn held_by(bound: u8, held: &impl Fn(u8) -> bool) -> bool {
    if held(bound) {
        return true;
    }
    const EITHER: [(u8, [u8; 2]); 3] = [
        (0x10, [0xA0, 0xA1]),
        (0x11, [0xA2, 0xA3]),
        (0x12, [0xA4, 0xA5]),
    ];
    EITHER
        .iter()
        .find(|(generic, _)| *generic == bound)
        .is_some_and(|(_, sides)| sides.iter().any(|&side| held(side)))
}

/// What a key cap shows for a virtual key; `None` for a key without a name.
/// The input layer and the prompts both name a key here, so the key that
/// works is the key shown. The mouse buttons are virtual keys 1, 2 and 4-6.
#[must_use]
pub fn key_label(virtual_key: u8) -> Option<&'static str> {
    const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const DIGITS: &str = "0123456789";
    const F_LABELS: [&str; 12] =
        ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"];
    Some(match virtual_key {
        0x01 => "LMB",
        0x02 => "RMB",
        0x04 => "MMB",
        0x05 => "M4",
        0x06 => "M5",
        0x0E => "Wheel\u{2191}",
        0x0F => "Wheel\u{2193}",
        VK_BACK => "\u{232B}",
        VK_TAB => "Tab",
        VK_RETURN => "\u{21B5}",
        0x10 | 0xA0 | 0xA1 => "Shift",
        0x11 | 0xA2 | 0xA3 => "Ctrl",
        0x12 | 0xA4 | 0xA5 => "Alt",
        0x14 => "Caps",
        VK_ESCAPE => "Esc",
        0x20 => "Space",
        VK_LEFT => "\u{2190}",
        VK_UP => "\u{2191}",
        VK_RIGHT => "\u{2192}",
        VK_DOWN => "\u{2193}",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x2D => "Ins",
        0x2E => "Del",
        0x70..=0x7B => F_LABELS[usize::from(virtual_key - 0x70)],
        b'0'..=b'9' => {
            let at = usize::from(virtual_key - b'0');
            DIGITS.get(at..=at)?
        }
        b'A'..=b'Z' => {
            let at = usize::from(virtual_key - b'A');
            LETTERS.get(at..=at)?
        }
        _ => return None,
    })
}

/// The header [`Bindings::to_file`] writes above the actions.
const HEADER: &str = "\
# ReVIctory keyboard and mouse bindings (VICTORY_KBM_GTA=1).
#
# One action per line: `action = key, key`. Every key after the `=` drives
# the action, and the first is the key its prompt shows. `#` starts a
# comment. Delete a line, or this file, for the built-in GTA V keys; a line
# that does not read is logged once and skipped, never stopping the run.
#
# Keys: A-Z, 0-9, Mouse1-Mouse5 (the mouse buttons), WheelUp / WheelDown (one
# notch of the wheel presses the key once), Backspace, Tab, Enter, Shift, Ctrl,
# Alt (either side; LShift, RShift, LCtrl, RCtrl, LAlt, RAlt name one side),
# Esc, Space, Left, Up, Right, Down, CapsLock, Insert / Delete, Home, End,
# PageUp / PageDown, F1-F12, or a Windows virtual-key code such as 0xNN (hex).
#
# The F1 menu's Keyboard & Mouse page edits this file and applies it live;
# the title's key-cap prompts use it from the next start.
";

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Bindings {
        let (bindings, issues) = parse_file(text);
        assert!(issues.is_empty(), "{issues:?}");
        bindings
    }

    #[test]
    fn a_file_binds_the_actions_it_names_and_keeps_the_rest() {
        let bindings = parsed("forward = Up\njump = Mouse4, Space\n");
        assert_eq!(bindings.keys_for(Action::Forward), [VK_UP]);
        assert_eq!(bindings.keys_for(Action::Jump), [0x05, 0x20]);
        // A line the file leaves out keeps the built-in key.
        assert_eq!(bindings.keys_for(Action::Back), b"S");
        assert_eq!(bindings.keys_for(Action::Sprint), [0x10, VK_RETURN]);
    }

    #[test]
    fn names_read_as_written_with_either_case_or_a_dash() {
        let bindings = parsed("Look-Up = I\nENTER_VEHICLE = F\n");
        assert_eq!(bindings.keys_for(Action::LookUp), b"I");
        assert_eq!(bindings.keys_for(Action::EnterVehicle), b"F");
    }

    #[test]
    fn a_missing_file_is_the_built_in_table() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("bindings.txt");
        assert_eq!(load_from(&missing), Bindings::built_in());
    }

    #[test]
    fn a_line_that_does_not_read_is_ignored_and_the_others_apply() {
        let (bindings, issues) = parse_file(
            "jump = Space\n\
             this line has no equals sign\n\
             forward = Banana\n\
             not_an_action = F\n\
             cover = Q\n",
        );
        assert_eq!(issues.iter().map(|issue| issue.line).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(bindings.keys_for(Action::Jump), [0x20]);
        assert_eq!(bindings.keys_for(Action::Cover), b"Q");
        // A line with one key that does not read is ignored whole.
        assert_eq!(bindings.keys_for(Action::Forward), b"W");
    }

    #[test]
    fn a_binding_drives_the_action_the_game_reads() {
        let bindings = parsed("forward = Up\nlook_left = Q\n");
        let held = |vk: u8| vk == VK_UP || vk == b'Q';
        assert!(bindings.held(Action::Forward, held));
        assert!(bindings.held(Action::LookLeft, held));
        assert!(!bindings.held(Action::Back, held));
        // W no longer forwards: the file replaced the built-in key.
        assert!(!bindings.held(Action::Forward, |vk| vk == b'W'));
    }

    #[test]
    fn a_modifier_named_generally_follows_either_side() {
        let bindings = Bindings::built_in();
        assert!(bindings.held(Action::Sprint, |vk| vk == 0xA0), "left Shift");
        assert!(bindings.held(Action::Sprint, |vk| vk == 0xA1), "right Shift");
        assert!(bindings.held(Action::Crouch, |vk| vk == 0xA3), "right Ctrl");
        assert!(!bindings.held(Action::Crouch, |vk| vk == 0xA1));
    }

    #[test]
    fn an_empty_value_unbinds_the_action() {
        let bindings = parsed("jump =\n");
        assert!(bindings.keys_for(Action::Jump).is_empty());
        assert!(!bindings.held(Action::Jump, |_| true));
        // Its control keeps its gamepad picture: no key is shown for it.
        assert!(!bindings.prompt_keys().iter().any(|(control, _)| *control == PadControl::X));
    }

    #[test]
    fn the_file_round_trips_through_its_own_text() {
        let mut bindings = Bindings::built_in();
        bindings.set(Action::Jump, vec![0x05, 0x20, 0xFF]);
        bindings.set(Action::Forward, Vec::new());
        let text = bindings.to_file();
        assert!(text.contains("jump = Mouse4, Space, 0xFF"), "{text}");
        assert!(text.contains("forward =\n"), "{text}");
        assert_eq!(parsed(&text), bindings);
    }

    #[test]
    fn saving_and_loading_keeps_the_bindings() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nested").join("bindings.txt");
        let mut bindings = Bindings::built_in();
        bindings.set(Action::Pause, vec![VK_ESCAPE, b'P', 0x70]);
        save_to(&path, &bindings).unwrap();
        assert_eq!(load_from(&path), bindings);
    }

    #[test]
    fn the_built_in_table_is_the_games_pc_controls() {
        let bindings = Bindings::built_in();
        assert_eq!(bindings.keys_for(Action::Sprint), [0x10, VK_RETURN]);
        assert_eq!(bindings.keys_for(Action::Pause), [VK_ESCAPE, b'P']);
        assert_eq!(bindings.keys_for(Action::Shoot), [0x01]);
        assert_eq!(bindings.keys_for(Action::Aim), [0x02]);
        assert_eq!(bindings, Bindings::default());
        // Every action has a key, and every control keeps its prompt.
        assert!(Action::ALL.iter().all(|action| !bindings.keys_for(*action).is_empty()));
        assert_eq!(bindings.prompt_keys().len(), ACTIONS);
    }

    #[test]
    fn one_action_goes_back_to_its_built_in_keys_alone() {
        // What the keyboard page's per-action reset writes (it goes through
        // `set`, which the file test covers): only that action changes.
        let built_in = Bindings::built_in();
        let mut bindings = built_in.clone();
        bindings.set(Action::Sprint, vec![b'X']);
        bindings.set(Action::Jump, vec![b'Z']);
        assert_ne!(bindings.keys_for(Action::Sprint), built_in.keys_for(Action::Sprint));
        bindings.set(Action::Sprint, built_in_keys_for(Action::Sprint));
        assert_eq!(bindings.keys_for(Action::Sprint), built_in.keys_for(Action::Sprint));
        assert_eq!(bindings.keys_for(Action::Jump), [b'Z']);
        // Every action has a built-in key for the reset to put back.
        for action in Action::ALL {
            assert_eq!(built_in_keys_for(action), built_in.keys_for(action).to_vec(), "{action:?}");
            assert!(!built_in_keys_for(action).is_empty(), "{action:?}");
        }
    }

    #[test]
    fn the_prompts_name_every_control_from_its_first_key() {
        let bindings = Bindings::built_in();
        let prompts = bindings.prompt_keys();
        for action in Action::ALL {
            let (_, keys) = prompts.iter().find(|(control, _)| *control == action.control()).unwrap();
            let label = keys.iter().find_map(|&key| key_label(key));
            assert!(label.is_some(), "{action:?} has no key a prompt can name");
        }
        // The first key is the one the prompt shows.
        assert_eq!(key_label(bindings.keys_for(Action::Sprint)[0]), Some("Shift"));
        assert_eq!(key_label(bindings.keys_for(Action::Shoot)[0]), Some("LMB"));
    }

    #[test]
    fn every_name_a_file_can_hold_reads_back() {
        for key in [
            0x01, 0x02, 0x04, 0x05, 0x06, 0x0E, 0x0F, VK_BACK, VK_TAB, VK_RETURN, 0x10, 0x11, 0x12,
            0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, VK_ESCAPE, 0x20, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN,
            b'A', b'Z', b'0', b'9', 0x70, 0xFF,
        ] {
            let text = file_name(key);
            assert_eq!(key_name(&text), Some(key), "{text}");
        }
        assert_eq!(key_name("Banana"), None);
        assert_eq!(key_name("0x00"), None);
    }

    /// Q0-4: the keys beyond letters/digits have file names, prompt caps and a
    /// way back from their name — a bound F5 or PageUp renders instead of a
    /// blank key cap.
    #[test]
    fn extended_keys_are_named_bound_and_shown() {
        for (key, name, cap) in [
            (0x21, "PageUp", "PgUp"),
            (0x22, "PageDown", "PgDn"),
            (0x23, "End", "End"),
            (0x24, "Home", "Home"),
            (0x2D, "Insert", "Ins"),
            (0x2E, "Delete", "Del"),
            (0x70, "F1", "F1"),
            (0x7B, "F12", "F12"),
        ] {
            assert_eq!(file_name(key), name, "file name of {key:#04x}");
            assert_eq!(key_name(name), Some(key), "{name} reads back");
            assert_eq!(key_label(key), Some(cap), "cap of {key:#04x}");
        }
        // Case and aliases.
        assert_eq!(key_name("pageup"), Some(0x21));
        assert_eq!(key_name("pgdn"), Some(0x22));
        assert_eq!(key_name("Ins"), Some(0x2D));
        assert_eq!(key_name("f5"), Some(0x74));
        assert_eq!(key_name("F13"), None);
        // A lone letter still binds the letter.
        assert_eq!(key_name("F"), Some(b'F'));
    }

    #[test]
    fn the_mouse_side_buttons_and_the_wheel_are_bindable_and_labelled() {
        // #689: Mouse4 / Mouse5 were read but never pressed on the old scan,
        // and the wheel could not be bound at all. Both are keys of the file
        // here; the wheel's virtual keys are the ones the input layer presses
        // one notch each.
        for (name, key) in [
            ("Mouse4", 0x05),
            ("Mouse5", 0x06),
            ("WheelUp", 0x0E),
            ("WheelDown", 0x0F),
            ("MOUSE4", 0x05),
            ("WHEELUP", 0x0E),
            ("wheeldown", 0x0F),
        ] {
            assert_eq!(key_name(name), Some(key), "{name}");
        }
        // A rebind through the file reaches a prompt a key cap can draw.
        let (bindings, issues) = parse_file("forward = WheelUp\nshoot = Mouse4\n");
        assert!(issues.is_empty());
        assert_eq!(bindings.keys_for(Action::Forward), [0x0E]);
        assert_eq!(bindings.keys_for(Action::Shoot), [0x05]);
        assert_eq!(key_label(0x0E), Some("Wheel\u{2191}"));
        assert_eq!(key_label(0x0F), Some("Wheel\u{2193}"));
        assert_eq!(key_label(0x05), Some("M4"));
        assert_eq!(key_label(0x06), Some("M5"));
    }

    #[test]
    fn the_menu_lists_the_actions_in_their_sections() {
        assert_eq!(Action::ALL.len(), ACTIONS);
        let mut seen = Vec::new();
        for action in Action::ALL {
            if seen.last() != Some(&action.section()) {
                seen.push(action.section());
            }
        }
        assert_eq!(
            seen,
            ["Movement", "Camera", "On foot & vehicle", "D-pad", "Menus", "Mouse"]
        );
        assert_eq!(Action::from_name("Shoot"), Some(Action::Shoot));
        assert_eq!(Action::from_name("banana"), None);
    }

    #[test]
    fn the_layer_reads_the_switch_the_launcher_sets() {
        // The variable is read once for the whole process, so only the
        // spelling of the value is checked here.
        assert!(flag("1"));
        assert!(flag(" true "));
        assert!(flag("YES"));
        assert!(!flag("0"));
        assert!(!flag("false"));
        assert!(!flag(""));
    }
}
