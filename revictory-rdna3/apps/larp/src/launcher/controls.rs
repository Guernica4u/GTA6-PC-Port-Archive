//! Mouse & keyboard settings and key bindings, as larp reads them from a
//! `controls.ini` (`larp_hle::modules::gameinput::mouse`): the launcher keeps
//! one at `%LOCALAPPDATA%\revictory\controls.ini` and passes it to each run as
//! `LARP_CONTROLS_INI`, so the game's own F10 Controls page saves to the same
//! file and the launcher shows what was changed there.

use std::path::{Path, PathBuf};

/// The actions shown in the launcher: `controls.ini` key, label, default key
/// (names as larp's `parse_vk` takes them).
pub(super) const ACTIONS: [(&str, &str, &str); 24] = [
    ("move_up", "Move forward", "W"),
    ("move_down", "Move back", "S"),
    ("move_left", "Move left", "A"),
    ("move_right", "Move right", "D"),
    ("sprint", "Sprint (pad A)", "SHIFT"),
    ("jump", "Jump (pad X)", "SPACE"),
    ("crouch", "Crouch / stealth", "CTRL"),
    ("enter_vehicle", "Enter / exit vehicle", "F"),
    ("interact", "Interact", "E"),
    ("reload", "Reload", "R"),
    ("cover", "Take cover", "Q"),
    ("weapon_wheel", "Weapon wheel", "TAB"),
    ("look_behind", "Look behind", "C"),
    ("view", "Camera view", "V"),
    ("aim_key", "Aim (key)", "Z"),
    ("shoot_key", "Shoot (key)", "X"),
    ("confirm", "Confirm", "ENTER"),
    ("cancel", "Back / cancel", "BACKSPACE"),
    ("map", "Map", "M"),
    ("pause", "Pause", "P"),
    ("dpad_up", "Phone / D-pad up", "UP"),
    ("dpad_down", "D-pad down", "DOWN"),
    ("dpad_left", "D-pad left", "LEFT"),
    ("dpad_right", "D-pad right", "RIGHT"),
];

/// Mouse sensitivities offered (larp takes any number above 0.01).
pub(super) const SENSITIVITIES: [&str; 11] =
    ["0.25", "0.5", "0.75", "1.0", "1.25", "1.5", "1.75", "2.0", "2.5", "3.0", "4.0"];

/// What `controls.ini` holds that the launcher shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Controls {
    /// One of [`SENSITIVITIES`] (the nearest, when the file has another).
    pub sensitivity: String,
    pub invert_y: bool,
    pub wheel_invert: bool,
    pub auto_center: bool,
    pub keyboard_driving: bool,
    /// The key of each of [`ACTIONS`].
    pub keys: Vec<String>,
}

impl Default for Controls {
    fn default() -> Self {
        Controls {
            sensitivity: "1.0".to_owned(),
            invert_y: false,
            wheel_invert: false,
            auto_center: true,
            keyboard_driving: false,
            keys: ACTIONS.iter().map(|(_, _, k)| (*k).to_owned()).collect(),
        }
    }
}

/// Where the launcher keeps it.
pub(super) fn path() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("revictory").join("controls.ini"))
}

/// `key = value` lines, lower-case keys; comments (`;`, `#`) and sections left out.
fn entries(text: &str) -> Vec<(String, String)> {
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|line| {
            let code = line.split([';', '#']).next()?.trim();
            if code.starts_with('[') {
                return None;
            }
            let (k, v) = code.split_once('=')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect()
}

impl Controls {
    /// From a `controls.ini`'s text; what it does not set keeps its default.
    pub(super) fn parse(text: &str) -> Controls {
        let mut c = Controls::default();
        let on = |v: &str| matches!(v.trim(), "1" | "true" | "on" | "yes");
        for (k, v) in entries(text) {
            match k.as_str() {
                "sensitivity" | "mouse_sensitivity" => {
                    // Kept exactly as the file has it (the game's F10 page
                    // writes values like 1.30 that the list does not hold),
                    // so saving it back changes nothing.
                    if v.trim().parse::<f32>().is_ok_and(|n| n.is_finite() && n >= 0.01) {
                        c.sensitivity = v.trim().to_owned();
                    }
                }
                "invert_y" => c.invert_y = on(&v),
                "wheel_invert" => c.wheel_invert = on(&v),
                "vehicle_auto_center" => c.auto_center = !matches!(v.trim(), "0" | "off" | "false"),
                "keyboard_driving" => c.keyboard_driving = on(&v),
                _ => {
                    if let Some(i) = ACTIONS.iter().position(|(key, _, _)| *key == k) {
                        c.keys[i] = v.to_ascii_uppercase();
                    }
                }
            }
        }
        c
    }

    /// The file's text with these values put in: each line of a value replaced
    /// in place (comments and other lines kept), missing ones added at the end.
    pub(super) fn into_text(&self, old: &str) -> String {
        let bit = |b: bool| if b { "1" } else { "0" };
        let mut values: Vec<(&str, String)> = vec![
            ("sensitivity", self.sensitivity.clone()),
            ("invert_y", bit(self.invert_y).to_owned()),
            ("wheel_invert", bit(self.wheel_invert).to_owned()),
            ("vehicle_auto_center", bit(self.auto_center).to_owned()),
            ("keyboard_driving", bit(self.keyboard_driving).to_owned()),
        ];
        for (i, (key, _, _)) in ACTIONS.iter().enumerate() {
            values.push((key, self.keys[i].clone()));
        }
        let mut done = vec![false; values.len()];
        let mut out: Vec<String> = Vec::new();
        for line in old.trim_start_matches('\u{FEFF}').lines() {
            let code = line.split([';', '#']).next().unwrap_or("").trim();
            let key = code.split_once('=').map(|(k, _)| k.trim().to_ascii_lowercase());
            if let Some(key) = key
                && !code.starts_with('[')
                && let Some(i) = values.iter().position(|(k, _)| *k == key || (key == "mouse_sensitivity" && *k == "sensitivity"))
            {
                if !done[i] {
                    out.push(format!("{} = {}", values[i].0, values[i].1));
                    done[i] = true;
                }
                continue;
            }
            out.push(line.to_owned());
        }
        if out.is_empty() {
            out.push("; Mouse & keyboard for ReVictory-RDNA3 (its launcher and the game's F10 Controls page edit this file)".to_owned());
        }
        for (i, (k, v)) in values.iter().enumerate() {
            if !done[i] {
                out.push(format!("{k} = {v}"));
            }
        }
        let mut text = out.join("\r\n");
        text.push_str("\r\n");
        text
    }
}

/// Reads the launcher's `controls.ini` (defaults when there is none).
pub(super) fn load() -> Controls {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map_or_else(Controls::default, |t| Controls::parse(&t))
}

/// Writes it, keeping what else the file holds.
pub(super) fn save(c: &Controls) -> std::io::Result<()> {
    let Some(path) = path() else {
        return Err(std::io::Error::other("no LOCALAPPDATA"));
    };
    save_at(&path, c)
}

fn save_at(path: &Path, c: &Controls) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let new = c.into_text(&old);
    if new == old {
        return Ok(());
    }
    let tmp = path.with_extension("ini.new");
    std::fs::write(&tmp, new)?;
    std::fs::rename(&tmp, path)
}

/// The name larp takes for a Windows virtual-key code, if it takes one.
/// Left and right mouse buttons are not offered: they always shoot and aim.
pub(super) fn vk_name(vk: u32) -> Option<String> {
    let name = match vk {
        0x30..=0x39 | 0x41..=0x5A => return Some(char::from(vk as u8).to_string()),
        0x04 => "MOUSE3",
        0x05 => "MOUSE4",
        0x06 => "MOUSE5",
        0x08 => "BACKSPACE",
        0x09 => "TAB",
        0x0D => "ENTER",
        0x10 => "SHIFT",
        0x11 => "CTRL",
        0x12 => "ALT",
        0x14 => "CAPSLOCK",
        0x1B => "ESC",
        0x20 => "SPACE",
        0x21 => "PAGEUP",
        0x22 => "PAGEDOWN",
        0x23 => "END",
        0x24 => "HOME",
        0x25 => "LEFT",
        0x26 => "UP",
        0x27 => "RIGHT",
        0x28 => "DOWN",
        0x2D => "INSERT",
        0x2E => "DELETE",
        0x60..=0x69 => return Some(format!("NUM{}", vk - 0x60)),
        // F9 and F10 are larp's panel and menu.
        0x70..=0x77 | 0x7A | 0x7B => return Some(format!("F{}", vk - 0x6F)),
        0xA0 => "LSHIFT",
        0xA1 => "RSHIFT",
        0xA2 => "LCTRL",
        0xA3 => "RCTRL",
        0xA4 => "LALT",
        0xA5 => "RALT",
        0xBA => "SEMICOLON",
        0xBB => "EQUALS",
        0xBC => "COMMA",
        0xBD => "MINUS",
        0xBE => "PERIOD",
        0xBF => "SLASH",
        0xC0 => "GRAVE",
        0xDB => "LBRACKET",
        0xDC => "BACKSLASH",
        0xDD => "RBRACKET",
        0xDE => "QUOTE",
        _ => return None,
    };
    Some(name.to_owned())
}

/// A key's name as shown (`SHIFT` → `Shift`, `MOUSE4` → `Mouse 4`).
pub(super) fn shown(name: &str) -> String {
    match name {
        "" | "NONE" | "UNBOUND" => "—".to_owned(),
        "MOUSE3" => "Mouse 3".to_owned(),
        "MOUSE4" => "Mouse 4".to_owned(),
        "MOUSE5" => "Mouse 5".to_owned(),
        n if n.len() == 1 => n.to_owned(),
        n => {
            let mut s = n.to_ascii_lowercase();
            if let Some(first) = s.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_keeping_the_rest() {
        let old = "; mine\nsensitivity = 1.6\ninvert_y = 1\njump = Space\n[x]\nfocus = Mouse4\n";
        let mut c = Controls::parse(old);
        // Exactly as written, not rounded to the list (the game's F10 page
        // writes such values): saved back unchanged.
        assert_eq!(c.sensitivity, "1.6");
        assert!(c.clone().into_text(old).contains("sensitivity = 1.6"));
        assert!(c.invert_y && c.auto_center && !c.keyboard_driving);
        let jump = ACTIONS.iter().position(|(k, _, _)| *k == "jump").unwrap();
        assert_eq!(c.keys[jump], "SPACE");
        c.keys[jump] = "J".into();
        c.sensitivity = "2.0".into();
        let text = c.into_text(old);
        assert!(text.contains("; mine") && text.contains("focus = Mouse4"));
        assert!(text.contains("jump = J") && text.contains("sensitivity = 2.0"));
        assert_eq!(text.matches("jump =").count(), 1);
        assert_eq!(Controls::parse(&text), c);
    }

    #[test]
    fn key_names_are_larps() {
        assert_eq!(vk_name(0x41).as_deref(), Some("A"));
        assert_eq!(vk_name(0x10).as_deref(), Some("SHIFT"));
        assert_eq!(vk_name(0x05).as_deref(), Some("MOUSE4"));
        assert_eq!(vk_name(0x74).as_deref(), Some("F5"));
        assert_eq!(vk_name(0x79), None);
        assert_eq!(vk_name(0x01), None);
        assert_eq!(shown("SHIFT"), "Shift");
        assert_eq!(shown("MOUSE4"), "Mouse 4");
    }
}
