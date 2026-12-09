//! The keyboard's stand-in gamepad: which key drives each gamepad control.
//!
//! Input reads the keys through it, and anything that shows a control to
//! the player names the key from it, so both agree. It knows nothing of
//! readings or devices.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Instant;

/// The physical input device the player most recently used, driving automatic
/// mid-game button prompt swapping (`VICTORY_PROMPTS=auto`) and automatic
/// achievement popup styling (`VICTORY_ACHIEVEMENT_STYLE=auto`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ActiveDevice {
    /// Xbox / XInput / generic gamepad (frame 0 of the multi-style icon movie).
    Xbox = 0,
    /// Sony DualSense / DualShock 4 (frame 1 of the multi-style icon movie).
    PlayStation = 1,
    /// Keyboard & mouse (frame 2 of the multi-style icon movie).
    KeyboardMouse = 2,
}

impl ActiveDevice {
    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::PlayStation,
            2 => Self::KeyboardMouse,
            _ => Self::Xbox,
        }
    }
}

/// Minimum interval (ms) between automatic device switches so simultaneous
/// stick bump + mouse micro-movement cannot flicker prompts back and forth.
const SWITCH_DEBOUNCE_MS: u64 = 180;

static ACTIVE_DEVICE: AtomicU8 = AtomicU8::new(ActiveDevice::Xbox as u8);
static LAST_SWITCH_MS: AtomicU64 = AtomicU64::new(0);

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
    // Offset by 1 so 0 remains the "never switched yet" sentinel.
    u64::try_from(elapsed).unwrap_or(u64::MAX - 1).saturating_add(1)
}

/// What the title's button prompts show, over the automatic device swap.
///
/// The launcher's `VICTORY_PROMPTS=auto` redraws the title's icon movie with
/// all three styles packed as frames (0 = Xbox, 1 = PlayStation, 2 = keyboard
/// key caps), and the title's sprite hooks pick the frame from
/// [`active_device`]. The F1 menu's picker (`gamingwithhomie/larp#3548`);
/// choosing a style there pins it, and [`Auto`](PromptStyle::Auto) follows the
/// active device again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PromptStyle {
    /// Follow the device the player last used (the default).
    #[default]
    Auto = 0,
    /// Xbox / XInput button pictures.
    Xbox = 1,
    /// PlayStation symbols.
    PlayStation = 2,
    /// Keyboard key caps.
    Keyboard = 3,
}

impl PromptStyle {
    pub const ALL: [PromptStyle; 4] = [
        PromptStyle::Auto,
        PromptStyle::Xbox,
        PromptStyle::PlayStation,
        PromptStyle::Keyboard,
    ];

    /// The style's code, as `overlay.txt` and `VICTORY_PROMPT_STYLE` spell it.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            PromptStyle::Auto => "auto",
            PromptStyle::Xbox => "xbox",
            PromptStyle::PlayStation => "playstation",
            PromptStyle::Keyboard => "keyboard",
        }
    }

    /// The style's name in the menu.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            PromptStyle::Auto => "Auto (last device)",
            PromptStyle::Xbox => "Xbox",
            PromptStyle::PlayStation => "PlayStation",
            PromptStyle::Keyboard => "Keyboard",
        }
    }

    /// The style `code` names (`xbox`, `ps`, `playstation`, `keyboard`/`kbm`/`keycaps`, `auto`).
    #[must_use]
    pub fn parse(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "auto" | "device" | "" => Some(PromptStyle::Auto),
            "xbox" | "xinput" | "series" => Some(PromptStyle::Xbox),
            "playstation" | "ps" | "ps5" | "ps4" | "dualsense" => Some(PromptStyle::PlayStation),
            "keyboard" | "keycaps" | "kbm" | "keys" => Some(PromptStyle::Keyboard),
            _ => None,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => PromptStyle::Xbox,
            2 => PromptStyle::PlayStation,
            3 => PromptStyle::Keyboard,
            _ => PromptStyle::Auto,
        }
    }
}

/// The style the menu pinned, over [`active_device`].
static PROMPT_STYLE: AtomicU8 = AtomicU8::new(PromptStyle::Auto as u8);
/// The style the run started with (the menu marks changes against it).
static PROMPT_STYLE_START: AtomicU8 = AtomicU8::new(PromptStyle::Auto as u8);

/// The style the menu pinned (`Auto` until changed).
#[must_use]
pub fn prompt_style() -> PromptStyle {
    PromptStyle::from_u8(PROMPT_STYLE.load(Ordering::Relaxed))
}

/// The style the run started with (English `Auto` when nothing set it).
#[must_use]
pub fn prompt_style_start() -> PromptStyle {
    PromptStyle::from_u8(PROMPT_STYLE_START.load(Ordering::Relaxed))
}

/// Pins the prompts to `style` (`Auto` follows the active device again).
pub fn set_prompt_style(style: PromptStyle) {
    PROMPT_STYLE.store(style as u8, Ordering::Relaxed);
}

/// The start of a run: `style` (from `VICTORY_PROMPT_STYLE` or the menu's saved
/// setting) and the run's start mark.
pub fn init_prompt_style(style: PromptStyle) {
    PROMPT_STYLE_START.store(style as u8, Ordering::Relaxed);
    PROMPT_STYLE.store(style as u8, Ordering::Relaxed);
}

/// The device the title's icon movie should show: the menu's pinned style,
/// else the device the player last used. Only the `Auto` movie (three frames
/// per icon) has a frame for each of these.
#[must_use]
pub fn prompt_device() -> ActiveDevice {
    match prompt_style() {
        PromptStyle::Auto => active_device(),
        PromptStyle::Xbox => ActiveDevice::Xbox,
        PromptStyle::PlayStation => ActiveDevice::PlayStation,
        PromptStyle::Keyboard => ActiveDevice::KeyboardMouse,
    }
}

/// Returns the most recently used physical input device.
#[must_use]
pub fn active_device() -> ActiveDevice {
    ActiveDevice::from_u8(ACTIVE_DEVICE.load(Ordering::Relaxed))
}

/// Sets the active input device immediately (without debounce, e.g. at boot).
pub fn set_active_device(device: ActiveDevice) {
    ACTIVE_DEVICE.store(device as u8, Ordering::Relaxed);
    LAST_SWITCH_MS.store(0, Ordering::Relaxed);
}

/// Records real activity from `device`, switching [`active_device`] once the
/// debounce window has elapsed. Returns `true` when the active device changed.
pub fn note_input_device(device: ActiveDevice) -> bool {
    if ACTIVE_DEVICE.load(Ordering::Relaxed) == device as u8 {
        return false;
    }
    note_input_device_at(device, monotonic_ms())
}

fn note_input_device_at(device: ActiveDevice, now_ms: u64) -> bool {
    let cur = ACTIVE_DEVICE.load(Ordering::Relaxed);
    if cur == device as u8 {
        return false;
    }
    let last = LAST_SWITCH_MS.load(Ordering::Relaxed);
    if last != 0 && now_ms.saturating_sub(last) < SWITCH_DEBOUNCE_MS {
        return false;
    }
    if LAST_SWITCH_MS
        .compare_exchange(last, now_ms, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return false;
    }
    ACTIVE_DEVICE.store(device as u8, Ordering::Release);
    true
}

/// The Windows virtual key of Backspace.
pub const VK_BACK: u8 = 0x08;
/// The Windows virtual key of Tab.
pub const VK_TAB: u8 = 0x09;
/// The Windows virtual key of Enter.
pub const VK_RETURN: u8 = 0x0D;
/// The Windows virtual key of Esc.
pub const VK_ESCAPE: u8 = 0x1B;
/// The Windows virtual key of the left arrow.
pub const VK_LEFT: u8 = 0x25;
/// The Windows virtual key of the up arrow.
pub const VK_UP: u8 = 0x26;
/// The Windows virtual key of the right arrow.
pub const VK_RIGHT: u8 = 0x27;
/// The Windows virtual key of the down arrow.
pub const VK_DOWN: u8 = 0x28;

/// Declares the gamepad's controls and the list of all of them from one
/// list, so that the list cannot miss a control.
macro_rules! pad_controls {
    ($($control:ident),* $(,)?) => {
        /// A control of a gamepad.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum PadControl {
            $($control),*
        }

        impl PadControl {
            /// Every control, in the order declared.
            pub const ALL: &[Self] = &[$(Self::$control),*];
        }
    };
}

pad_controls!(
    Menu,
    View,
    A,
    B,
    X,
    Y,
    Up,
    Down,
    Left,
    Right,
    LeftShoulder,
    RightShoulder,
    LeftStick,
    RightStick,
    LeftTrigger,
    RightTrigger,
    LeftStickUp,
    LeftStickDown,
    LeftStickLeft,
    LeftStickRight,
    RightStickUp,
    RightStickDown,
    RightStickLeft,
    RightStickRight,
);

/// The virtual key that drives `control` on the keyboard's stand-in gamepad;
/// README lists them.
#[must_use]
pub const fn fallback_key(control: PadControl) -> u8 {
    match control {
        PadControl::Menu => VK_ESCAPE,
        PadControl::View => VK_TAB,
        PadControl::A => VK_RETURN,
        PadControl::B => VK_BACK,
        PadControl::X => b'X',
        PadControl::Y => b'Y',
        PadControl::Up => VK_UP,
        PadControl::Down => VK_DOWN,
        PadControl::Left => VK_LEFT,
        PadControl::Right => VK_RIGHT,
        PadControl::LeftShoulder => b'Q',
        PadControl::RightShoulder => b'E',
        PadControl::LeftStick => b'F',
        PadControl::RightStick => b'H',
        PadControl::LeftTrigger => b'Z',
        PadControl::RightTrigger => b'C',
        PadControl::LeftStickUp => b'W',
        PadControl::LeftStickDown => b'S',
        PadControl::LeftStickLeft => b'A',
        PadControl::LeftStickRight => b'D',
        PadControl::RightStickUp => b'I',
        PadControl::RightStickDown => b'K',
        PadControl::RightStickLeft => b'J',
        PadControl::RightStickRight => b'L',
    }
}

/// Where the stand-in pad's letters are on the keyboard: scan code (set 1) and the letter a
/// US layout prints there. These letters are read by their place, not by what a layout
/// prints on them, so the same keys are under the fingers on every layout (Z/Q/S/D on
/// AZERTY); other letters are read as the layout prints them.
pub const LETTER_POSITIONS: [(u32, u8); 17] = [
    (0x10, b'Q'),
    (0x11, b'W'),
    (0x12, b'E'),
    (0x13, b'R'),
    (0x15, b'Y'),
    (0x17, b'I'),
    (0x1E, b'A'),
    (0x1F, b'S'),
    (0x20, b'D'),
    (0x21, b'F'),
    (0x23, b'H'),
    (0x24, b'J'),
    (0x25, b'K'),
    (0x26, b'L'),
    (0x2C, b'Z'),
    (0x2D, b'X'),
    (0x2E, b'C'),
];

/// The scan code of the stand-in pad's letter `vk` on a US layout.
#[must_use]
pub fn letter_position(vk: u8) -> Option<u32> {
    LETTER_POSITIONS.iter().find(|(_, letter)| *letter == vk).map(|&(scan, _)| scan)
}

/// The key a layout has where the US layout has `letter`, for the letters read by their
/// place ([`LETTER_POSITIONS`]); `scan_to_vk` is the layout's scan code to virtual key
/// (`MapVirtualKeyExW`). Any other key, or a place where the layout has no letter: `letter`.
#[must_use]
pub fn letter_in_layout(letter: u8, scan_to_vk: impl Fn(u32) -> u32) -> u8 {
    match letter_position(letter).map(scan_to_vk) {
        Some(vk @ 0x41..=0x5A) => vk as u8,
        _ => letter,
    }
}

/// How hard a DualSense's adaptive triggers push back (the F1 menu's Trigger
/// strength, `VICTORY_DS_TRIGGER_STRENGTH`; after gamingwithhomie/larp
/// 018661f): a level from 0 (no effects, the triggers free) to 8, where 3 is
/// the title's own effects and each level is the title's strength times
/// level / 3. The pad has eight resistance steps and the title's effects sit
/// at two or three of them (a pistol's R2 at 3), so the title's most common
/// strength goes one pad step per level, 1 to 8. The overlay sets it, the
/// pad's writer reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerStrength(u8);

impl Default for TriggerStrength {
    fn default() -> Self {
        Self::GAME
    }
}

impl TriggerStrength {
    /// No adaptive trigger effects: the triggers stay free.
    pub const OFF: Self = Self(0);
    /// The title's own effects (the default).
    pub const GAME: Self = Self(3);
    /// The strongest level.
    pub const MAX: Self = Self(8);
    /// Every level, Off first.
    pub const ALL: [Self; 9] = [Self(0), Self(1), Self(2), Self(3), Self(4), Self(5), Self(6), Self(7), Self(8)];

    /// The strength at `level`, at most [`Self::MAX`].
    #[must_use]
    pub const fn at(level: u8) -> Self {
        Self(if level > Self::MAX.0 { Self::MAX.0 } else { level })
    }

    /// Its level, 0 (off) to 8; 3 is the title's own.
    #[must_use]
    pub const fn level(self) -> u8 {
        self.0
    }

    /// The strength's code, as `overlay.txt` and `VICTORY_DS_TRIGGER_STRENGTH`
    /// spell it: its level.
    #[must_use]
    pub fn code(self) -> &'static str {
        ["0", "1", "2", "3", "4", "5", "6", "7", "8"][usize::from(self.0.min(8))]
    }

    /// The strength's name in the menu.
    #[must_use]
    pub fn label(self) -> &'static str {
        ["Off", "1", "2", "3 (the game's)", "4", "5", "6", "7", "8"][usize::from(self.0.min(8))]
    }

    /// The strength `code` names: a level `0` to `8`, or a name (`off`,
    /// `weak` 1, `medium` 2, `strong`/`game`/`default` 3, `max` 8), case and
    /// spaces ignored.
    #[must_use]
    pub fn parse(code: &str) -> Option<Self> {
        let code = code.trim().to_ascii_lowercase();
        if let Ok(level) = code.parse::<u8>() {
            return (level <= Self::MAX.0).then_some(Self(level));
        }
        match code.as_str() {
            "off" | "none" => Some(Self::OFF),
            "weak" | "low" => Some(Self(1)),
            "medium" | "med" => Some(Self(2)),
            "strong" | "game" | "default" | "normal" => Some(Self::GAME),
            "max" | "full" => Some(Self::MAX),
            _ => None,
        }
    }

    /// A trigger effect's strength or amplitude `level` (1 to 8; 0 is none)
    /// at this strength: times the strength's level / 3, rounded up so an
    /// effect that is on stays on (at least 1), and at most 8; Off is 0.
    #[must_use]
    pub fn scale(self, level: u8) -> u8 {
        match (self.0, level) {
            (0, _) | (_, 0) => 0,
            (3, level) => level,
            (n, level) => (u16::from(level) * u16::from(n)).div_ceil(3).min(8) as u8,
        }
    }
}

static TRIGGER_STRENGTH: AtomicU8 = AtomicU8::new(TriggerStrength::GAME.level());
static TRIGGER_STRENGTH_START: AtomicU8 = AtomicU8::new(TriggerStrength::GAME.level());
/// Whether the title's trigger-motor rumble plays on a trigger that has no
/// adaptive effect (on unless switched off).
static TRIGGER_RUMBLE: AtomicU8 = AtomicU8::new(1);
static TRIGGER_RUMBLE_START: AtomicU8 = AtomicU8::new(1);
/// Who to tell when either trigger setting changes (the pad's writer, so the
/// change shows at once).
static TRIGGER_SETTINGS_CHANGED: OnceLock<fn()> = OnceLock::new();
/// Whether this run shows a DualSense's trigger effects (`VICTORY_DUALSENSE=1`):
/// the menu offers the trigger settings only then.
static TRIGGER_SETTINGS_SHOWN: AtomicU8 = AtomicU8::new(0);

/// Whether this run shows a DualSense's trigger effects, so the trigger
/// settings mean something.
#[must_use]
pub fn trigger_settings_shown() -> bool {
    TRIGGER_SETTINGS_SHOWN.load(Ordering::Relaxed) != 0
}

/// Marks this run as one that shows a DualSense's trigger effects.
pub fn show_trigger_settings() {
    TRIGGER_SETTINGS_SHOWN.store(1, Ordering::Relaxed);
}

/// The trigger strength now.
#[must_use]
pub fn trigger_strength() -> TriggerStrength {
    TriggerStrength::at(TRIGGER_STRENGTH.load(Ordering::Relaxed))
}

/// The trigger strength the run started with (the menu marks changes against it).
#[must_use]
pub fn trigger_strength_start() -> TriggerStrength {
    TriggerStrength::at(TRIGGER_STRENGTH_START.load(Ordering::Relaxed))
}

/// Sets the trigger strength, live.
pub fn set_trigger_strength(strength: TriggerStrength) {
    if TRIGGER_STRENGTH.swap(strength.level(), Ordering::Relaxed) != strength.level() {
        trigger_settings_changed();
    }
}

/// Whether the title's trigger-motor rumble plays on free triggers now.
#[must_use]
pub fn trigger_rumble() -> bool {
    TRIGGER_RUMBLE.load(Ordering::Relaxed) != 0
}

/// Whether trigger rumble was on when the run started.
#[must_use]
pub fn trigger_rumble_start() -> bool {
    TRIGGER_RUMBLE_START.load(Ordering::Relaxed) != 0
}

/// Switches trigger rumble, live.
pub fn set_trigger_rumble(on: bool) {
    if TRIGGER_RUMBLE.swap(u8::from(on), Ordering::Relaxed) != u8::from(on) {
        trigger_settings_changed();
    }
}

/// The start of a run: the trigger settings (from their switches or the
/// menu's saved ones) and the run's start marks.
pub fn init_trigger_settings(strength: TriggerStrength, rumble: bool) {
    TRIGGER_STRENGTH_START.store(strength.level(), Ordering::Relaxed);
    TRIGGER_STRENGTH.store(strength.level(), Ordering::Relaxed);
    TRIGGER_RUMBLE_START.store(u8::from(rumble), Ordering::Relaxed);
    TRIGGER_RUMBLE.store(u8::from(rumble), Ordering::Relaxed);
}

/// Registers who to tell when a trigger setting changes (once).
pub fn on_trigger_settings_changed(hook: fn()) {
    let _ = TRIGGER_SETTINGS_CHANGED.set(hook);
}

fn trigger_settings_changed() {
    if let Some(hook) = TRIGGER_SETTINGS_CHANGED.get() {
        hook();
    }
}

#[cfg(test)]
mod tests {
    use super::{PadControl, fallback_key, letter_in_layout};

    /// The active device and the pinned prompt style are process-wide: the
    /// tests that change them take this in turn.
    static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// An AZERTY layout's letters at the US letters' places (A and Q, W and Z swapped;
    /// the US M place holds a comma).
    fn azerty(scan: u32) -> u32 {
        match scan {
            0x10 => u32::from(b'A'),
            0x11 => u32::from(b'Z'),
            0x1E => u32::from(b'Q'),
            0x2C => u32::from(b'W'),
            0x32 => 0xBC,
            0x12 => u32::from(b'E'),
            0x1F => u32::from(b'S'),
            0x20 => u32::from(b'D'),
            _ => 0,
        }
    }

    #[test]
    fn the_letters_read_by_place_are_named_as_the_layout_prints_them() {
        let shown = |letter| letter_in_layout(letter, azerty);
        // W/A/S/D are Z/Q/S/D on AZERTY; Q (left shoulder) is A there, Z (left trigger) W.
        assert_eq!(b"WASDQZ".map(shown), *b"ZQSDAW");
        // M is read as the layout prints it, so it keeps its name; so does a place with no letter.
        assert_eq!(shown(b'M'), b'M');
        assert_eq!(letter_in_layout(b'E', |_| 0), b'E');
        // A US layout changes nothing.
        let us = |scan| super::LETTER_POSITIONS.iter().find(|(s, _)| *s == scan).map_or(0, |&(_, l)| u32::from(l));
        assert!(super::LETTER_POSITIONS.iter().all(|&(_, l)| letter_in_layout(l, us) == l));
    }

    #[test]
    fn every_control_has_a_key_of_its_own() {
        let mut keys: Vec<u8> = PadControl::ALL.iter().map(|&c| fallback_key(c)).collect();
        keys.sort_unstable();
        keys.dedup();

        assert_eq!(keys.len(), 24);
    }

    #[test]
    fn active_device_switches_with_debounce() {
        use super::{ActiveDevice, SWITCH_DEBOUNCE_MS, active_device, note_input_device_at, set_active_device};

        let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_active_device(ActiveDevice::Xbox);
        assert_eq!(active_device(), ActiveDevice::Xbox);

        // First real switch succeeds immediately (sentinel 0).
        assert!(note_input_device_at(ActiveDevice::KeyboardMouse, 1000));
        assert_eq!(active_device(), ActiveDevice::KeyboardMouse);

        // Immediate opposite bump within debounce window is ignored.
        assert!(!note_input_device_at(ActiveDevice::PlayStation, 1050));
        assert_eq!(active_device(), ActiveDevice::KeyboardMouse);

        // Once the debounce window passes, switching succeeds.
        assert!(note_input_device_at(ActiveDevice::PlayStation, 1000 + SWITCH_DEBOUNCE_MS));
        assert_eq!(active_device(), ActiveDevice::PlayStation);

        // Re-noting the same device is a no-op.
        assert!(!note_input_device_at(ActiveDevice::PlayStation, 2000));
    }

    #[test]
    fn the_menu_can_pin_the_prompt_style_over_the_active_device() {
        use super::{
            ActiveDevice, PromptStyle, init_prompt_style, prompt_device, prompt_style, prompt_style_start,
            set_active_device, set_prompt_style,
        };

        // The strings are the launcher's / overlay.txt's, and the menu's.
        let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(PromptStyle::parse("auto"), Some(PromptStyle::Auto));
        assert_eq!(PromptStyle::parse(" PLAYSTATION "), Some(PromptStyle::PlayStation));
        assert_eq!(PromptStyle::parse("ps5"), Some(PromptStyle::PlayStation));
        assert_eq!(PromptStyle::parse("kbm"), Some(PromptStyle::Keyboard));
        assert_eq!(PromptStyle::parse("keycaps"), Some(PromptStyle::Keyboard));
        assert_eq!(PromptStyle::parse("banana"), None);
        assert!(PromptStyle::ALL.iter().all(|s| !s.label().is_empty() && PromptStyle::parse(s.code()) == Some(*s)));

        // Auto follows the player's device...
        init_prompt_style(PromptStyle::Auto);
        set_active_device(ActiveDevice::Xbox);
        assert_eq!(prompt_device(), ActiveDevice::Xbox);
        set_active_device(ActiveDevice::KeyboardMouse);
        assert_eq!(prompt_device(), ActiveDevice::KeyboardMouse);
        // ...a pinned style stays whatever the device is.
        set_prompt_style(PromptStyle::PlayStation);
        assert_eq!(prompt_device(), ActiveDevice::PlayStation);
        set_prompt_style(PromptStyle::Xbox);
        assert_eq!(prompt_device(), ActiveDevice::Xbox);
        set_prompt_style(PromptStyle::Keyboard);
        assert_eq!(prompt_device(), ActiveDevice::KeyboardMouse);
        // The run's start is what the menu marks changes against.
        set_prompt_style(PromptStyle::Auto);
        assert_eq!(prompt_style_start(), PromptStyle::Auto);
        init_prompt_style(PromptStyle::Keyboard);
        assert_eq!((prompt_style(), prompt_style_start()), (PromptStyle::Keyboard, PromptStyle::Keyboard));
        init_prompt_style(PromptStyle::Auto);
    }

    #[test]
    fn each_trigger_strength_level_is_a_pad_step_for_the_titles_effects() {
        use super::TriggerStrength;
        let at = |effect: u8| TriggerStrength::ALL.map(|s| s.scale(effect));
        // A pistol's R2 (3): one pad step per level, the title's own at 3.
        assert_eq!(at(3), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        // An aim zone (2): on at every level but Off, never past 8.
        assert_eq!(at(2), [0, 1, 2, 2, 3, 4, 4, 5, 6]);
        assert_eq!(at(8), [0, 3, 6, 8, 8, 8, 8, 8, 8]);
        assert_eq!(at(0), [0; 9]);
        // The title's own level leaves every effect as it is.
        assert!((0..=u8::MAX).all(|l| TriggerStrength::GAME.scale(l) == l));
        // Every code names its level again; the old names still read.
        for s in TriggerStrength::ALL {
            assert_eq!(TriggerStrength::parse(s.code()), Some(s));
        }
        assert_eq!(TriggerStrength::parse(" Weak "), Some(TriggerStrength::at(1)));
        assert_eq!(TriggerStrength::parse("medium"), Some(TriggerStrength::at(2)));
        assert_eq!(TriggerStrength::parse("strong"), Some(TriggerStrength::GAME));
        assert_eq!(TriggerStrength::parse("off"), Some(TriggerStrength::OFF));
        assert_eq!(TriggerStrength::parse("max"), Some(TriggerStrength::MAX));
        assert_eq!(TriggerStrength::parse("9"), None);
        assert_eq!(TriggerStrength::parse("loud"), None);
        assert_eq!(TriggerStrength::at(200), TriggerStrength::MAX);
        assert_eq!(TriggerStrength::default(), TriggerStrength::GAME);
    }

    #[test]
    fn a_changed_trigger_setting_is_told_once() {
        use super::{
            TriggerStrength, init_trigger_settings, on_trigger_settings_changed, set_trigger_rumble,
            set_trigger_strength, trigger_rumble, trigger_strength, trigger_strength_start,
        };
        use std::sync::atomic::{AtomicU32, Ordering};
        static TOLD: AtomicU32 = AtomicU32::new(0);
        fn told() {
            TOLD.fetch_add(1, Ordering::Relaxed);
        }
        let _turn = STATE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        on_trigger_settings_changed(told);
        init_trigger_settings(TriggerStrength::at(2), true);
        let before = TOLD.load(Ordering::Relaxed);
        set_trigger_strength(TriggerStrength::at(2));
        set_trigger_rumble(true);
        assert_eq!(TOLD.load(Ordering::Relaxed), before, "nothing changed");
        set_trigger_strength(TriggerStrength::at(1));
        set_trigger_rumble(false);
        assert_eq!(TOLD.load(Ordering::Relaxed), before + 2);
        assert_eq!((trigger_strength(), trigger_strength_start()), (TriggerStrength::at(1), TriggerStrength::at(2)));
        assert!(!trigger_rumble());
        init_trigger_settings(TriggerStrength::GAME, true);
    }
}
