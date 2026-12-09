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
//!
//! The same key can drive more than one action; [`Bindings::conflicts`] finds
//! those and the F1 menu's Keyboard & Mouse page says which ones they are. A
//! table can also be carried to another PC as a profile file:
//! [`export_profile`] writes one (a header and the same `action = key` text),
//! [`parse_profile`] checks one strictly, and [`import_profile`] writes it
//! over `bindings.txt`, keeping the old file as `bindings.txt.bak`.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{SystemTime, UNIX_EPOCH};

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

    /// The keys that drive more than one action: sorted by key, each action
    /// list in the menu's order. One action binding the same key twice is not
    /// a conflict, and neither is a generic modifier beside one of its sides
    /// (`Shift` beside `LShift` is the same physical key as far as the input
    /// layer is concerned, so it is one); `LShift` and `RShift` are two keys,
    /// so binding them to two actions does not conflict. Where a generic
    /// modifier meets one of its sides, the side is the key named.
    #[must_use]
    pub fn conflicts(&self) -> Vec<(u8, Vec<Action>)> {
        let mut found: Vec<(u8, Vec<Action>)> = Vec::new();
        for (index, &action) in Action::ALL.iter().enumerate() {
            for &other in &Action::ALL[index + 1..] {
                let Some(key) = shared_key(self.keys_for(action), self.keys_for(other)) else {
                    continue;
                };
                match found.iter_mut().find(|(found, _)| *found == key) {
                    Some((_, actions)) => {
                        actions.push(action);
                        actions.push(other);
                    }
                    None => found.push((key, vec![action, other])),
                }
            }
        }
        for (_, actions) in &mut found {
            actions.sort_by_key(|action| *action as usize);
            actions.dedup();
        }
        found.sort_by_key(|(key, _)| *key);
        found
    }

    /// A readable line per conflict from [`Bindings::conflicts`]: the key's
    /// cap name then the actions' menu names (`P → Pause / map, Phone`), each
    /// on its own line; `None` when every key drives one action.
    #[must_use]
    pub fn conflict_summary(&self) -> Option<String> {
        let conflicts = self.conflicts();
        if conflicts.is_empty() {
            return None;
        }
        Some(
            conflicts
                .iter()
                .map(|(key, actions)| {
                    let label = key_label(*key).map_or_else(|| format!("0x{key:02X}"), str::to_owned);
                    let names: Vec<&str> = actions.iter().map(|action| action.label()).collect();
                    format!("{label} \u{2192} {}", names.join(", "))
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
}

/// The key two actions share: the same key, or a generic modifier and one of
/// its sides (which the input layer reports as held for the generic key). The
/// side is named when that is the one that makes the two keys one.
fn shared_key(keys: &[u8], other: &[u8]) -> Option<u8> {
    for &key in keys {
        for &side in other {
            if key == side {
                return Some(key);
            }
            if modifier_sides(key).is_some_and(|sides| sides.contains(&side)) {
                return Some(side);
            }
            if modifier_sides(side).is_some_and(|sides| sides.contains(&key)) {
                return Some(key);
            }
        }
    }
    None
}

/// The two keys a generic modifier stands for: `Shift` is `LShift` and
/// `RShift`, and so on for `Ctrl` and `Alt`.
fn modifier_sides(generic: u8) -> Option<[u8; 2]> {
    Some(match generic {
        0x10 => [0xA0, 0xA1],
        0x11 => [0xA2, 0xA3],
        0x12 => [0xA4, 0xA5],
        _ => return None,
    })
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

/// The profile format's first line: [`parse_profile`] takes a file with this
/// line and nothing else as its header.
pub const PROFILE_HEADER: &str = "# ReVIctory keyboard and mouse bindings profile, format 1";

/// The largest profile [`parse_profile`] reads, so a profile from anywhere
/// cannot make the game hold an unbounded file.
pub const MAX_PROFILE_BYTES: usize = 64 * 1024;

/// The most keys one action may have in a profile.
pub const MAX_KEYS_PER_ACTION: usize = 8;

/// The profile written for `bindings`: [`PROFILE_HEADER`], the build and the
/// time, then the same `action = key` text as `bindings.txt`.
#[must_use]
pub fn export_profile(bindings: &Bindings) -> String {
    export_profile_at(bindings, env!("CARGO_PKG_VERSION"), SystemTime::now())
}

/// [`export_profile`] with the build and the time passed in (the command line
/// names `victory`'s own version; a test fixes the time).
#[must_use]
pub fn export_profile_at(bindings: &Bindings, version: &str, exported: SystemTime) -> String {
    let mut text = format!(
        "{PROFILE_HEADER}\n\
         # Written by ReVIctory {version} on {}.\n\
         # Import with `victory bindings-import <this file>`; the current bindings.txt is \
         kept as bindings.txt.bak.\n\
         \n",
        utc_stamp(exported)
    );
    text.push_str(&bindings.to_file());
    text
}

/// The time as `YYYY-MM-DD HH:MM:SS UTC`.
fn utc_stamp(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let day = seconds % 86_400;
    let (year, month, date) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{date:02} {:02}:{:02}:{:02} UTC",
        day / 3_600,
        (day / 60) % 60,
        day % 60
    )
}

/// The civil date `days` days after 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let date = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, u32::try_from(month).unwrap_or(1), u32::try_from(date).unwrap_or(1))
}

/// The bindings a profile holds, checked strictly: it must start with
/// [`PROFILE_HEADER`], be at most [`MAX_PROFILE_BYTES`] long, name only the
/// game's actions (each once, all of them), and bind each action at most
/// [`MAX_KEYS_PER_ACTION`] keys that each name a key, no key twice.
pub fn parse_profile(text: &str) -> Result<Bindings, String> {
    if text.len() > MAX_PROFILE_BYTES {
        return Err(format!(
            "the profile is {} bytes; the limit is {MAX_PROFILE_BYTES}",
            text.len()
        ));
    }
    // A file saved by Notepad may start with a byte-order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return Err("the profile is empty".to_owned());
    };
    if header.trim() != PROFILE_HEADER {
        return Err(format!(
            "this is not a ReVIctory bindings profile: its first line must be `{PROFILE_HEADER}`"
        ));
    }
    let mut bindings = Bindings::built_in();
    let mut seen = [false; ACTIONS];
    for (index, raw) in lines.enumerate() {
        let number = index + 2;
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!("line {number}: expected `action = key, key`"));
        };
        let Some(action) = Action::from_name(name) else {
            return Err(format!("line {number}: `{}` is not an action this game has", name.trim()));
        };
        if seen[action as usize] {
            return Err(format!("line {number}: `{}` is listed twice", action.name()));
        }
        seen[action as usize] = true;
        let mut keys = Vec::new();
        let value = value.trim();
        if !value.is_empty() {
            for key in value.split(',') {
                let key = key.trim();
                if key.is_empty() {
                    return Err(format!("line {number}: a key name is missing"));
                }
                let Some(vk) = key_name(key) else {
                    return Err(format!("line {number}: `{key}` is not a key"));
                };
                if keys.contains(&vk) {
                    return Err(format!("line {number}: `{key}` is listed twice for `{}`", action.name()));
                }
                keys.push(vk);
            }
        }
        if keys.len() > MAX_KEYS_PER_ACTION {
            return Err(format!(
                "line {number}: `{}` has {} keys; the profile limit is {MAX_KEYS_PER_ACTION}",
                action.name(),
                keys.len()
            ));
        }
        bindings.set(action, keys);
    }
    let missing: Vec<&str> =
        Action::ALL.iter().filter(|action| !seen[**action as usize]).map(|action| action.name()).collect();
    if !missing.is_empty() {
        return Err(format!("the profile does not list every action (missing {})", missing.join(", ")));
    }
    Ok(bindings)
}

/// What [`import_profile`] wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    /// The bindings the profile held, now in `bindings.txt`.
    pub bindings: Bindings,
    /// The file that was there before, kept as `<name>.bak`; `None` when there
    /// was no `bindings.txt` to keep.
    pub backup: Option<PathBuf>,
}

/// Checks `text` as a profile and writes its bindings to `target`, keeping the
/// file that was there as `<name>.bak` first (so a profile one does not like
/// can be undone by copying the backup back).
pub fn import_profile(target: &Path, text: &str) -> Result<Imported, String> {
    let bindings = parse_profile(text)?;
    let backup = if target.exists() {
        let backup = target.with_extension("txt.bak");
        std::fs::copy(target, &backup).map_err(|error| {
            format!("could not back up {} to {}: {error}", target.display(), backup.display())
        })?;
        Some(backup)
    } else {
        None
    };
    save_to(target, &bindings)
        .map_err(|error| format!("could not write {}: {error}", target.display()))?;
    Ok(Imported { bindings, backup })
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
# Esc, Space, Left, Up, Right, Down, CapsLock, or a Windows virtual-key code
# such as 0xNN (hex).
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

    #[test]
    fn a_key_bound_to_two_actions_is_a_conflict() {
        // The built-in table drives every action from its own keys.
        let built_in = Bindings::built_in();
        assert!(built_in.conflicts().is_empty());
        assert_eq!(built_in.conflict_summary(), None);

        // A key two actions share is named once, with both actions, and the
        // summary names the key cap as a prompt would.
        let mut bindings = built_in.clone();
        bindings.set(Action::Jump, vec![b'W']);
        assert_eq!(bindings.conflicts(), vec![(b'W', vec![Action::Forward, Action::Jump])]);
        assert_eq!(bindings.conflict_summary().unwrap(), "W \u{2192} Forward, Jump");

        // Two shared keys are two entries, sorted by key; each action list is
        // in the menu's order, not the order the keys were set.
        bindings.set(Action::Phone, vec![b'P']);
        assert_eq!(
            bindings.conflicts(),
            vec![
                (b'P', vec![Action::Phone, Action::Pause]),
                (b'W', vec![Action::Forward, Action::Jump]),
            ]
        );
        assert_eq!(
            bindings.conflict_summary().unwrap(),
            "P \u{2192} Phone, Pause / map\nW \u{2192} Forward, Jump"
        );

        // An action's own duplicate key is not a conflict; an empty table has
        // none either.
        bindings.set(Action::Jump, vec![b'W', b'W']);
        assert_eq!(bindings.conflicts().len(), 2);
        let mut empty = Bindings::built_in();
        for action in Action::ALL {
            empty.set(action, Vec::new());
        }
        assert!(empty.conflicts().is_empty());
        assert_eq!(empty.conflict_summary(), None);
    }

    #[test]
    fn a_modifier_conflicts_with_its_sides_but_the_two_sides_do_not_conflict() {
        let mut bindings = Bindings::built_in();
        // The input layer reports a side as held for the generic key, so
        // `Shift` and `LShift` are one physical key (named by its side).
        bindings.set(Action::Sprint, vec![0x10]);
        bindings.set(Action::Crouch, vec![0xA0]);
        assert_eq!(bindings.conflicts(), vec![(0xA0, vec![Action::Sprint, Action::Crouch])]);
        assert_eq!(bindings.conflict_summary().unwrap(), "Shift \u{2192} Sprint, Crouch");

        // But the left and right sides are two keys.
        bindings.set(Action::Sprint, vec![0xA0]);
        bindings.set(Action::Crouch, vec![0xA1]);
        assert!(bindings.conflicts().is_empty(), "{:?}", bindings.conflicts());

        // The generic key beside itself is one key too.
        bindings.set(Action::Sprint, vec![0x10]);
        bindings.set(Action::Crouch, vec![0x10]);
        assert_eq!(bindings.conflicts(), vec![(0x10, vec![Action::Sprint, Action::Crouch])]);
    }

    #[test]
    fn a_profile_round_trips_to_the_same_bindings() {
        let mut bindings = Bindings::built_in();
        bindings.set(Action::Jump, vec![0x05, 0x20, 0xFF]);
        bindings.set(Action::Forward, Vec::new());
        bindings.set(Action::Pause, vec![VK_ESCAPE, b'P']);
        let text = export_profile(&bindings);
        assert!(text.starts_with(PROFILE_HEADER), "{text}");
        assert_eq!(parse_profile(&text).unwrap(), bindings);

        // The header names the build and the time; the time is fixed here so
        // the text does not change with the clock.
        let text = export_profile_at(&bindings, "9.9.9", UNIX_EPOCH);
        assert!(
            text.contains("# Written by ReVIctory 9.9.9 on 1970-01-01 00:00:00 UTC."),
            "{text}"
        );
        assert_eq!(parse_profile(&text).unwrap(), bindings);
        assert_eq!(utc_stamp(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)), "2023-11-14 22:13:20 UTC");
    }

    #[test]
    fn a_profile_that_does_not_read_is_refused_whole() {
        let header = format!("{PROFILE_HEADER}\n");
        let all_actions = Bindings::built_in().to_file();
        let error = |text: &str| parse_profile(text).expect_err("the profile should not read");

        assert!(error("").contains("empty"));
        assert!(error("# some other file\n").contains("not a ReVIctory bindings profile"));

        // Only the game's actions.
        assert!(error(&format!("{header}banana = Q\n")).contains("not an action"));

        // Only key names the file already reads.
        assert!(error(&format!("{header}forward = Banana\n")).contains("is not a key"));
        assert!(error(&format!("{header}forward = W,, Q\n")).contains("key name is missing"));

        // Each action once, each key once per action, at most the limit.
        assert!(error(&format!("{header}jump = X\njump = Z\n")).contains("listed twice"));
        assert!(error(&format!("{header}jump = Space, Space\n")).contains("listed twice for `jump`"));
        assert!(error(&format!("{header}jump = A, B, C, D, E, F, G, H, I\n")).contains("limit is 8"));

        // A profile of a whole table names every action.
        assert!(error(&header).contains("does not list every action"));
        let missing = all_actions.replace("jump = Space, X\n", "");
        assert!(error(&format!("{header}{missing}")).contains("missing jump"));

        // More than a profile can hold is refused before anything parses.
        let oversized = format!("{header}{}", "#".repeat(MAX_PROFILE_BYTES));
        assert!(error(&oversized).contains("limit is"));
    }

    #[test]
    fn importing_keeps_the_old_bindings_as_a_backup() {
        let folder = tempfile::tempdir().unwrap();
        let target = folder.path().join("bindings.txt");
        let old = Bindings::built_in().to_file();
        std::fs::write(&target, &old).unwrap();

        let mut wanted = Bindings::built_in();
        wanted.set(Action::Jump, vec![b'Z']);
        let profile = export_profile(&wanted);
        let imported = import_profile(&target, &profile).unwrap();
        assert_eq!(imported.bindings, wanted);
        assert_eq!(load_from(&target), wanted);
        let backup = imported.backup.unwrap();
        assert_eq!(backup, target.with_extension("txt.bak"));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), old);

        // A profile that does not read writes nothing and keeps the backup as
        // it was.
        let before = std::fs::read_to_string(&target).unwrap();
        assert!(import_profile(&target, "not a profile").is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), before);

        // Nothing to keep when there is no file yet.
        let fresh = folder.path().join("fresh").join("bindings.txt");
        let imported = import_profile(&fresh, &profile).unwrap();
        assert!(imported.backup.is_none());
        assert_eq!(load_from(&fresh), wanted);
        assert!(!fresh.with_extension("txt.bak").exists());
    }
}
