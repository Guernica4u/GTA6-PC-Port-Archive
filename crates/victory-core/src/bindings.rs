//! The player's keyboard and mouse bindings: which key or mouse button drives
//! each action of the keyboard's stand-in gamepad.
//!
//! The file is `%LOCALAPPDATA%\revictory\bindings.txt`, the house's plain
//! settings style (like `overlay.txt`): one action per line, `action = key,
//! key`, the keys that drive it after the `=`, first choice first (the first
//! is the key its prompt shows), and `#` starting a comment. A missing file
//! is the built-in table ([`Bindings::built_in`]); a line that does not read
//! is logged once and ignored, never stopping the run. The same file is also
//! looked for in the title's storage folder, beside its `settings.xml` (the
//! title's own settings), each place once: ours wins when both are there.
//! The keyboard and mouse layer (`VICTORY_KBM_GTA=1`) reads the file at the
//! start of a run, and the F1 menu's Keyboard & Mouse page edits it and
//! applies it live.
//!
//! The input layer and the prompts both read the bindings, so the keys that
//! work are the keys shown: [`key_label`] is what a prompt or the menu draws
//! for a key.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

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

/// The file's name: in our user folder and beside the title's `settings.xml`.
const FILE: &str = "bindings.txt";

/// The bindings file's path: `%LOCALAPPDATA%\revictory\bindings.txt` (else the
/// platform's user folder, as [`crate::config`] resolves it).
#[must_use]
pub fn path() -> Option<PathBuf> {
    crate::config::default_dir(FILE).ok()
}

/// The places a `bindings.txt` is looked for, in order: `primary` (ours), then
/// the folder of the title's `settings.xml` (its storage folder), each place
/// once -- the same path can be named twice, e.g. when our user folder is the
/// title's.
fn places(primary: Option<PathBuf>, settings_file: Option<&Path>) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = primary.into_iter().collect();
    if let Some(dir) = settings_file.and_then(Path::parent).filter(|d| !d.as_os_str().is_empty()) {
        places.push(dir.join(FILE));
    }
    let mut seen = HashSet::new();
    places.retain(|place| seen.insert(place.clone()));
    places
}

/// The file the running game read, if one was found: the menu writes its edits
/// back there, never to a second copy the player did not expect us to make.
static LOADED: Mutex<Option<PathBuf>> = Mutex::new(None);

fn remember(place: Option<PathBuf>) {
    *LOADED.lock().unwrap_or_else(PoisonError::into_inner) = place;
}

/// The file a run reads and the menu writes: the place it was loaded from,
/// else [`path`].
#[must_use]
pub fn current_path() -> Option<PathBuf> {
    let loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    loaded.or_else(path)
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

/// The text of the file at `place`, if it reads; a missing file is `None` and
/// a file that does not read is logged.
fn read_text(place: &Path) -> Option<String> {
    match std::fs::read_to_string(place) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            tracing::warn!(error = %error, path = %place.display(), "bindings: the file did not read");
            None
        }
    }
}

/// `text` as a table; each line that does not read is logged once.
fn parse_text(text: &str) -> Bindings {
    let (bindings, issues) = parse_file(text);
    for issue in issues {
        tracing::warn!(line = issue.line, text = %issue.text, "bindings: a line did not read and is ignored");
    }
    bindings
}

/// The bindings in the first of `places` that reads, with that place; the
/// built-in table and no place when none does.
fn first_readable(places: &[PathBuf]) -> (Bindings, Option<&Path>) {
    for place in places {
        if let Some(text) = read_text(place) {
            return (parse_text(&text), Some(place));
        }
    }
    (Bindings::built_in(), None)
}

/// The bindings in `path`, or the built-in table when it is missing or does
/// not read; each line that does not read is logged once.
#[must_use]
pub fn load_from(path: &Path) -> Bindings {
    read_text(path).map_or_else(Bindings::built_in, |text| parse_text(&text))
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

/// The bindings for a run: the first of our file ([`path`]) and the one beside
/// the title's `settings.xml` (`settings_file`) that reads, each place once;
/// the built-in table when neither does. A missing file is written with the
/// built-in table when the layer is on, so the player has one to edit.
#[must_use]
pub fn load_beside(settings_file: Option<&Path>) -> Bindings {
    let places = places(path(), settings_file);
    let (bindings, found) = first_readable(&places);
    // The menu writes back where the file was read; with none, the place the
    // built-in table is written to.
    let write = found.map_or_else(|| places.first().cloned(), |place| Some(place.to_path_buf()));
    remember(write);
    let missing = !places.iter().any(|place| place.exists());
    if missing
        && enabled()
        && let Some(place) = places.first()
        && let Err(error) = save_to(place, &bindings)
    {
        tracing::warn!(error = %error, path = %place.display(), "bindings: the file could not be written");
    }
    bindings
}

/// [`load_beside`] with no title file: our file alone.
#[must_use]
pub fn load() -> Bindings {
    load_beside(None)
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

/// Puts every action back to the built-in key and writes the file.
pub fn reset() -> Result<(), String> {
    let bindings = Bindings::built_in();
    install(bindings.clone());
    write_file(&bindings)
}

fn write_file(bindings: &Bindings) -> Result<(), String> {
    let Some(path) = current_path() else {
        return Err("there is no user folder for bindings.txt".to_owned());
    };
    save_to(&path, bindings).map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// The file's name for a virtual key.
fn file_name(key: u8) -> String {
    let name = match key {
        0x01 => "Mouse1",
        0x02 => "Mouse2",
        0x04 => "Mouse3",
        0x05 => "Mouse4",
        0x06 => "Mouse5",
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
    Some(match name.as_str() {
        "MOUSE1" => 0x01,
        "MOUSE2" => 0x02,
        "MOUSE3" => 0x04,
        "MOUSE4" => 0x05,
        "MOUSE5" => 0x06,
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
    Some(match virtual_key {
        0x01 => "LMB",
        0x02 => "RMB",
        0x04 => "MMB",
        0x05 => "M4",
        0x06 => "M5",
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
# Keys: A-Z, 0-9, Mouse1-Mouse5 (the mouse buttons), Backspace, Tab, Enter,
# Shift, Ctrl, Alt (either side; LShift, RShift, LCtrl, RCtrl, LAlt, RAlt
# name one side), Esc, Space, Left, Up, Right, Down, or a Windows virtual-key
# code such as 0xNN (hex).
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
    fn the_titles_folder_is_the_second_place_and_each_place_is_named_once() {
        let ours = PathBuf::from("/revictory/bindings.txt");
        let beside = PathBuf::from("/data/7952987A/storage/bindings.txt");
        assert_eq!(
            places(Some(ours.clone()), Some(Path::new("/data/7952987A/storage/settings.xml"))),
            [ours.clone(), beside]
        );
        // The same file named by both places is one place.
        assert_eq!(
            places(Some(ours.clone()), Some(Path::new("/revictory/settings.xml"))),
            vec![ours.clone()]
        );
        // A settings file with no folder names no place.
        assert_eq!(
            places(Some(ours.clone()), Some(Path::new("settings.xml"))),
            vec![ours.clone()]
        );
        assert_eq!(places(Some(ours.clone()), None), [ours]);
    }

    #[test]
    fn ours_wins_then_the_titles_file_then_neither() {
        let our_folder = tempfile::tempdir().unwrap();
        let title_folder = tempfile::tempdir().unwrap();
        let primary = our_folder.path().join("bindings.txt");
        let settings = title_folder.path().join("settings.xml");
        let beside = title_folder.path().join("bindings.txt");
        let lookup = || places(Some(primary.clone()), Some(&settings));

        // Both present: ours wins, as documented.
        std::fs::write(&primary, "jump = X\n").unwrap();
        std::fs::write(&beside, "jump = Y\n").unwrap();
        let current = lookup();
        let (bindings, found) = first_readable(&current);
        assert_eq!(found, Some(primary.as_path()));
        assert_eq!(bindings.keys_for(Action::Jump), b"X");

        // Only the title's: read from beside its settings.xml.
        std::fs::remove_file(&primary).unwrap();
        let current = lookup();
        let (bindings, found) = first_readable(&current);
        assert_eq!(found, Some(beside.as_path()));
        assert_eq!(bindings.keys_for(Action::Jump), b"Y");

        // Only ours.
        std::fs::write(&primary, "jump = Z\n").unwrap();
        std::fs::remove_file(&beside).unwrap();
        let current = lookup();
        let (bindings, found) = first_readable(&current);
        assert_eq!(found, Some(primary.as_path()));
        assert_eq!(bindings.keys_for(Action::Jump), b"Z");

        // Neither: the built-in table, and no place to write back to.
        std::fs::remove_file(&primary).unwrap();
        let current = lookup();
        let (bindings, found) = first_readable(&current);
        assert_eq!(found, None);
        assert_eq!(bindings, Bindings::built_in());
    }

    #[test]
    fn a_found_file_with_no_entries_is_still_the_file_in_use() {
        let folder = tempfile::tempdir().unwrap();
        let beside = folder.path().join("bindings.txt");
        std::fs::write(&beside, "").unwrap();
        let current = places(None, Some(&folder.path().join("settings.xml")));
        let (bindings, found) = first_readable(&current);
        // Found (so the menu writes edits back there), but its empty table is
        // the built-in one.
        assert_eq!(found, Some(beside.as_path()));
        assert_eq!(bindings, Bindings::built_in());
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
            0x01, 0x02, 0x04, 0x05, 0x06, VK_BACK, VK_TAB, VK_RETURN, 0x10, 0x11, 0x12, 0xA0, 0xA1,
            0xA2, 0xA3, 0xA4, 0xA5, VK_ESCAPE, 0x20, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN, b'A', b'Z',
            b'0', b'9', 0x70, 0xFF,
        ] {
            let text = file_name(key);
            assert_eq!(key_name(&text), Some(key), "{text}");
        }
        assert_eq!(key_name("Banana"), None);
        assert_eq!(key_name("0x00"), None);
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
