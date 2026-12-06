//! The keyboard picture for the title's Controls screen (step K3b of
//! the study notes): drawn here, at run time, in the style of
//! the pad the console build shows there, and put by `larp_gpu::texswap`
//! in place of that pad's texture while the title's "device in use" is
//! the keyboard+mouse.
//!
//! **The texture it replaces.** The Controls screen's right panel
//! (`ui_content.rpf` entry 000773, prefab
//! `settings_menu/controls/info_boxes/info_box_controller`) has one
//! `UIImage`, `IMG_Gamepad`, `TiledTextureId` `CONTROLLER`, laid out
//! 972×648 with `Stretch FILL`. Its texture is the one texture of
//! `data\ttdb\ui\platform.ttpf` (the platform's own UI pool: on this build
//! the Xbox pad): BC7_UNORM 1024×512, one level, the whole texture (UV 0,0
//! to 1,1), drawn squashed to 2:1 so that the 1.5:1 box stretches it back.
//! The picture here is drawn in the box's 972×648 units and squashed the
//! same way ([`render`]). The console build has no keyboard art anywhere
//! (prefabs, Scaleform movies, joaat names): this is the missing piece.
//!
//! **What it shows.** A keyboard (F row, the main block, the arrows) and a
//! mouse, white faces and black outline with the pad's lavender shading;
//! the keys of the actions the screen's 18 cells (`PRE_Button_*`) show for
//! the preview the player has selected (the list PREVIEW: on foot, aiming,
//! melee, swimming, parachute, land/water vehicles, aircraft, bicycles) are
//! dark with white labels, as the pad's face buttons are.
//! - The preview: the title's controller model (`provider + 0x1550`, built
//!   by `0x5b88c70`) holds it at `+0x43c` (enum `.rdata 0x61c2c70`: entries
//!   `{joaat, value}` of `ON_FOOT` 0, `MELEE` 1, `SWIMMING` 2, `PARACHUTE`
//!   3, `CAR_BOAT_MOTORCYCLE` 4, `AIRCRAFT` 5, `BICYCLE` 6, `ON_FOOT_AIM` 7;
//!   the hashes checked against the binary), written by `0x23903c0` when a
//!   preview row is focused. It is read (only read) after each run of the
//!   Controls tab's update `0x23ace00(provider)` (a thunk: `add rcx,
//!   0x1550; jmp 0x23903f0`), detoured here (bytes checked).
//! - The cells' labels per preview: `uiSettingsGamepadControlsData`, layout
//!   STANDARD (taps and holds; the other layouts put the same labels on
//!   other buttons, and only the set of keys is drawn), [`CONTEXTS`].
//! - A label's actions: [`actions_of`] (bindings of `larp_hle::keymap`,
//!   ids as it names them); their keys come from the keymap's public API
//!   (`bindings`: its default table and the user's `keymappings.xml`),
//!   handed in by the caller ([`watch`]'s `bindings`). `LOOK` is the
//!   mouse's movement. A rebind changes what the API gives: redrawn.
//!
//! **When.** [`watch`] reads the title's device in use each 100 ms: the
//! device byte of the last input, `[0xab7b114]` (written each frame by
//! `0x2232ff0`, bytes checked), against the input mapper's slots (slot 0 is
//! the user's pad; the keyboard+mouse device attached by
//! `larp_hle::nativekbm` sits in another). `LARP_KEYBOARD_ART=on|off|auto`
//! (auto by default): always the keyboard, never, or by the device in use.
//! Nothing of the title's is written: its memory is read at checked
//! addresses, the picture goes into larp's upload memory
//! (`larp_gpu::texswap`, only for the texture whose hash is the pad's).

/// The texture's size.
pub const WIDTH: usize = 1024;
pub const HEIGHT: usize = 512;
/// The box the title draws it in (`IMG_Gamepad`): the units drawn in.
const BOX_W: f32 = 972.0;
const BOX_H: f32 = 648.0;
/// Drawn at this many canvas pixels per box unit, then averaged down.
const SCALE: f32 = 2.0;

/// The previews (the model's `+0x43c`, in the enum's order) and the labels
/// their 18 cells show (layout STANDARD, taps then holds).
pub const CONTEXTS: [(&str, &[&str]); 8] = [
    (
        "ON_FOOT",
        &[
            "TOUCHPAD_CONDITIONAL", "HOLSTER", "PHONE", "RADIO_TOGGLE", "HUD", "DETONATE", "DUCK", "MOVE", "PAUSE",
            "COVER", "ATTACK", "ENTER_INTERACT", "JUMP", "MELEE", "SPRINT", "LOOK", "LOADOUT", "AIM", "PHONE_SCANNER",
            "RADIO_MENU", "HUD_NAVIGATE", "SWITCH_CHARACTER", "REST", "LOOK_BEHIND",
        ],
    ),
    ("MELEE", &["TOUCHPAD_CONDITIONAL", "MOVE", "PAUSE", "MELEE_GRAPPLE", "MELEE_DODGE", "MELEE_ATTACK", "LOOK", "MELEE_LOCK_ON"]),
    (
        "SWIMMING",
        &[
            "TOUCHPAD_CONDITIONAL", "HOLSTER", "RADIO_TOGGLE", "HUD", "MOVE", "PAUSE", "SWIM_DIVE", "ATTACK",
            "SWIM_SURFACE", "MELEE", "SWIM_SPEED", "LOOK", "LOADOUT", "SWIM_STRAFE", "RADIO_MENU", "HUD_NAVIGATE",
            "SWITCH_CHARACTER", "LOOK_BEHIND",
        ],
    ),
    (
        "PARACHUTE",
        &[
            "TOUCHPAD_CONDITIONAL", "HOLSTER", "PARACHUTE_LEFT", "PHONE", "RADIO_TOGGLE", "HUD", "PARACHUTE_TURN",
            "PAUSE", "ATTACK", "PARACHUTE_RIGHT", "PARACHUTE_DETACH", "PARACHUTE_OPEN", "LOOK", "LOADOUT",
            "PHONE_SCANNER", "RADIO_MENU", "HUD_NAVIGATE", "SWITCH_CHARACTER", "LOOK_BEHIND",
        ],
    ),
    (
        "CAR_BOAT_MOTORCYCLE",
        &[
            "TOUCHPAD_CONDITIONAL", "HOLSTER", "VEHICLE_BRAKE", "PHONE", "VEHICLE_INDICATE_LEFT", "HUD",
            "VEHICLE_INDICATE_RIGHT", "VEHICLE_HORN", "VEHICLE_TURN", "PAUSE", "ATTACK", "VEHICLE_ACCELERATE",
            "VEHICLE_EXIT", "VEHICLE_HEADLIGHTS", "MELEE", "VEHICLE_HANDBRAKE", "LOOK", "LOADOUT", "VEHICLE_ILO",
            "VEHICLE_MENU", "HUD_NAVIGATE", "SWITCH_CHARACTER", "VEHICLE_DUCK", "LOOK_BEHIND",
        ],
    ),
    (
        "AIRCRAFT",
        &[
            "TOUCHPAD_CONDITIONAL", "AIRCRAFT_THROTTLE_DOWN", "PHONE", "RADIO_TOGGLE", "HUD", "SWITCH_CHARACTER",
            "AIRCRAFT_UNDERCARRIAGE", "AIRCRAFT_PITCH_ROLL", "PAUSE", "ATTACK", "AIRCRAFT_THROTTLE_UP", "VEHICLE_EXIT",
            "AIRCRAFT_YAW_LEFT", "AIRCRAFT_YAW_RIGHT", "LOOK", "LOADOUT", "VEHICLE_MENU", "HUD_NAVIGATE", "LOOK_BEHIND",
        ],
    ),
    (
        "BICYCLE",
        &[
            "TOUCHPAD_CONDITIONAL", "HOLSTER", "CYCLE_BRAKE_REAR", "HUD", "CYCLE_BRAKE_BELL", "CYCLE_TURN", "PAUSE",
            "ATTACK", "CYCLE_BRAKE_FRONT", "CYCLE_DISMOUNT", "CYCLE_BUNNYHOP", "MELEE", "CYCLE_PEDAL_SPRINT", "LOOK",
            "LOADOUT", "VEHICLE_ILO", "HUD_NAVIGATE", "SWITCH_CHARACTER", "LOOK_BEHIND",
        ],
    ),
    (
        "ON_FOOT_AIM",
        &[
            "TOUCHPAD_CONDITIONAL", "HOLSTER", "SCOPE_ZOOM_IN", "SWITCH_SHOULDER", "SCOPE_ZOOM_OUT", "DETONATE",
            "DUCK_AIM", "MOVE", "PAUSE", "COVER", "ATTACK", "QUICK_SWAP", "JUMP", "MELEE", "SPRINT", "ACCURATE_AIM",
            "LOOK", "LOADOUT", "AIM", "QUICK_THROW",
        ],
    ),
];

/// The mouse's movement (the cells' `LOOK`): no binding, drawn as such.
pub const LOOK: [&str; 2] = ["MOUSE_X", "MOUSE_Y"];

/// The keymap bindings (`larp_hle::keymap` ids) of a cell's label in a
/// preview. Empty: no keyboard action of the keymap does it (logged).
pub fn actions_of(context: &str, label: &str) -> &'static [&'static str] {
    let vehicle = matches!(context, "CAR_BOAT_MOTORCYCLE" | "BICYCLE");
    let air = context == "AIRCRAFT";
    match label {
        "TOUCHPAD_CONDITIONAL" | "MAP" => &["INPUT_MAP"],
        "PAUSE" => &["INPUT_FRONTEND_PAUSE"],
        "HOLSTER" => &["INPUT_TOGGLE_HOLSTER"],
        "LOADOUT" => &["INPUT_OPEN_WHEEL_MENU"],
        "PHONE" | "PHONE_SCANNER" => &["INPUT_PHONE"],
        "RADIO_TOGGLE" | "RADIO_MENU" | "VEHICLE_MENU" => &["INPUT_VEH_NEXT_RADIO", "INPUT_VEH_PREV_RADIO"],
        "HUD" | "HUD_NAVIGATE" => &["INPUT_REVEAL_HUD"],
        "DETONATE" => &["INPUT_DETONATE"],
        "SWITCH_CHARACTER" => &["INPUT_CHARACTER_WHEEL"],
        "DUCK" | "DUCK_AIM" => &["INPUT_DUCK"],
        "MOVE" => &["INPUT_MOVE_UD:UP", "INPUT_MOVE_LR:LEFT", "INPUT_MOVE_UD:DOWN", "INPUT_MOVE_LR:RIGHT"],
        "COVER" => &["INPUT_COVER"],
        "ATTACK" if air => &["INPUT_VEH_FLY_ATTACK"],
        "ATTACK" if vehicle => &["INPUT_VEH_ATTACK"],
        "ATTACK" => &["INPUT_ATTACK"],
        "AIM" | "MELEE_LOCK_ON" | "SWIM_STRAFE" => &["INPUT_AIM"],
        "ACCURATE_AIM" => &["INPUT_ACCURATE_AIM"],
        "ENTER_INTERACT" => &["INPUT_ENTER"],
        "JUMP" | "SWIM_SURFACE" => &["INPUT_JUMP"],
        "MELEE" => &["INPUT_MELEE_ATTACK"],
        "MELEE_ATTACK" => &["INPUT_MELEE_ATTACK_LIGHT", "INPUT_MELEE_ATTACK_HEAVY"],
        "MELEE_DODGE" => &["INPUT_MELEE_BLOCK"],
        "MELEE_GRAPPLE" => &["INPUT_MELEE_GRAPPLE"],
        "SPRINT" | "SWIM_SPEED" => &["INPUT_SPRINT"],
        "SWIM_DIVE" => &["INPUT_DIVE"],
        "LOOK_BEHIND" => &["INPUT_LOOK_BEHIND"],
        "SCOPE_ZOOM_IN" => &["INPUT_SNIPER_ZOOM_IN_ONLY"],
        "SCOPE_ZOOM_OUT" => &["INPUT_SNIPER_ZOOM_OUT_ONLY"],
        "SWITCH_SHOULDER" => &["INPUT_SWITCH_SHOULDER"],
        "QUICK_SWAP" => &["INPUT_QUICK_SELECT_SET_FOR_SWAP"],
        "PARACHUTE_OPEN" => &["INPUT_PARACHUTE_DEPLOY"],
        "PARACHUTE_TURN" => &[
            "INPUT_PARACHUTE_TURN_LR:LEFT",
            "INPUT_PARACHUTE_TURN_LR:RIGHT",
            "INPUT_PARACHUTE_PITCH_UD:UP",
            "INPUT_PARACHUTE_PITCH_UD:DOWN",
        ],
        "PARACHUTE_LEFT" => &["INPUT_PARACHUTE_BRAKE_LEFT"],
        "PARACHUTE_RIGHT" => &["INPUT_PARACHUTE_BRAKE_RIGHT"],
        "PARACHUTE_DETACH" => &["INPUT_PARACHUTE_DETACH"],
        "VEHICLE_ACCELERATE" => &["INPUT_VEH_ACCELERATE"],
        "VEHICLE_BRAKE" => &["INPUT_VEH_BRAKE"],
        "VEHICLE_HANDBRAKE" => &["INPUT_VEH_HANDBRAKE"],
        "VEHICLE_EXIT" | "CYCLE_DISMOUNT" => &["INPUT_VEH_EXIT"],
        "VEHICLE_HORN" | "CYCLE_BRAKE_BELL" => &["INPUT_VEH_HORN"],
        "VEHICLE_HEADLIGHTS" => &["INPUT_VEH_HEADLIGHT"],
        "VEHICLE_DUCK" => &["INPUT_VEH_DUCK"],
        "VEHICLE_TURN" | "CYCLE_TURN" => &["INPUT_VEH_MOVE_LR:LEFT", "INPUT_VEH_MOVE_LR:RIGHT"],
        "VEHICLE_INDICATE_LEFT" => &["INPUT_VEH_INDICATOR_LEFT"],
        "VEHICLE_INDICATE_RIGHT" => &["INPUT_VEH_INDICATOR_RIGHT"],
        "CYCLE_BRAKE_REAR" | "CYCLE_BRAKE" => &["INPUT_VEH_PUSHBIKE_REAR_BRAKE"],
        "CYCLE_BRAKE_FRONT" => &["INPUT_VEH_PUSHBIKE_FRONT_BRAKE"],
        "CYCLE_BUNNYHOP" => &["INPUT_VEH_JUMP"],
        "CYCLE_PEDAL_SPRINT" | "CYCLE_PEDAL" | "CYCLE_SPRINT" => &["INPUT_VEH_PUSHBIKE_PEDAL", "INPUT_VEH_PUSHBIKE_SPRINT"],
        "AIRCRAFT_THROTTLE_UP" => &["INPUT_VEH_FLY_THROTTLE_UP"],
        "AIRCRAFT_THROTTLE_DOWN" => &["INPUT_VEH_FLY_THROTTLE_DOWN"],
        "AIRCRAFT_YAW_LEFT" => &["INPUT_VEH_FLY_YAW_LEFT"],
        "AIRCRAFT_YAW_RIGHT" => &["INPUT_VEH_FLY_YAW_RIGHT"],
        "AIRCRAFT_PITCH_ROLL" => &[
            "INPUT_VEH_FLY_PITCH_UD:UP",
            "INPUT_VEH_FLY_PITCH_UD:DOWN",
            "INPUT_VEH_FLY_ROLL_LR:LEFT",
            "INPUT_VEH_FLY_ROLL_LR:RIGHT",
        ],
        "AIRCRAFT_UNDERCARRIAGE" => &["INPUT_VEH_FLY_UNDERCARRIAGE"],
        _ => &[],
    }
}

/// A keymap binding as the caller hands it: its id and its two keys by
/// the engine's names (`KEY_W`, `MOUSE_LEFT`).
pub type Binding = (String, [Option<String>; 2]);

/// What a preview lights: the keys (in order, without repeats), and the
/// labels no binding gives a key to.
pub struct Lit {
    pub keys: Vec<String>,
    pub keyless: Vec<&'static str>,
}

/// The keys of the cells of preview `context` (an index of [`CONTEXTS`]).
pub fn lit_for(context: usize, bindings: &[Binding]) -> Lit {
    let (name, labels) = CONTEXTS[context.min(CONTEXTS.len() - 1)];
    let mut keys: Vec<String> = Vec::new();
    let mut keyless = Vec::new();
    fn push(k: &str, keys: &mut Vec<String>) {
        if !keys.iter().any(|x| x == k) {
            keys.push(k.to_owned());
        }
    }
    for &label in labels {
        if label == "LOOK" {
            for k in LOOK {
                push(k, &mut keys);
            }
            continue;
        }
        let mut any = false;
        for id in actions_of(name, label) {
            if let Some((_, slots)) = bindings.iter().find(|(b, _)| b == id) {
                for k in slots.iter().flatten() {
                    push(k, &mut keys);
                    any = true;
                }
            }
        }
        if !any {
            keyless.push(label);
        }
    }
    Lit { keys, keyless }
}

// ---------------------------------------------------------------------------
// Drawing.

type Rgba = [f32; 4];

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

/// The pad's palette (sampled from its texture).
const OUTLINE: Rgba = rgb(0, 0, 0);
const BODY: Rgba = rgb(239, 239, 239);
const LAVENDER: Rgba = rgb(203, 192, 238);
const PLATE: Rgba = rgb(222, 222, 228);
const KEY_FACE: Rgba = rgb(252, 252, 252);
const KEY_SIDE: Rgba = rgb(196, 196, 204);
const KEY_EDGE: Rgba = rgb(70, 70, 78);
const KEY_TEXT: Rgba = rgb(96, 96, 106);
const LIT_FACE: Rgba = rgb(28, 28, 32);
const LIT_SHINE: Rgba = rgb(70, 66, 86);
const LIT_TEXT: Rgba = rgb(255, 255, 255);

/// A premultiplied RGBA canvas in box units × [`SCALE`].
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Rgba>,
}

/// A rounded rectangle, in box units.
#[derive(Clone, Copy)]
struct RRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
}

impl RRect {
    fn inset(self, d: f32) -> RRect {
        RRect { x: self.x + d, y: self.y + d, w: self.w - 2.0 * d, h: self.h - 2.0 * d, r: (self.r - d).max(0.0) }
    }
    /// Signed distance of a point (box units): negative inside.
    fn sd(&self, px: f32, py: f32) -> f32 {
        let (cx, cy) = (self.x + self.w / 2.0, self.y + self.h / 2.0);
        let r = self.r.min(self.w / 2.0).min(self.h / 2.0);
        let qx = (px - cx).abs() - (self.w / 2.0 - r);
        let qy = (py - cy).abs() - (self.h / 2.0 - r);
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        outside + qx.max(qy).min(0.0) - r
    }
}

impl Canvas {
    fn new() -> Canvas {
        let (w, h) = ((BOX_W * SCALE) as usize, (BOX_H * SCALE) as usize);
        Canvas { w, h, px: vec![[0.0; 4]; w * h] }
    }

    /// Paints `color(y)` with `cover(x, y)` (box units, 0..1) over the
    /// pixels of the box-unit rectangle `[x0, x1) × [y0, y1)`.
    fn paint(&mut self, bounds: (f32, f32, f32, f32), cover: impl Fn(f32, f32) -> f32, color: impl Fn(f32) -> Rgba) {
        let (x0, y0, x1, y1) = bounds;
        let px0 = ((x0 * SCALE).floor().max(0.0)) as usize;
        let py0 = ((y0 * SCALE).floor().max(0.0)) as usize;
        let px1 = ((x1 * SCALE).ceil().max(0.0) as usize).min(self.w);
        let py1 = ((y1 * SCALE).ceil().max(0.0) as usize).min(self.h);
        for py in py0..py1 {
            let y = (py as f32 + 0.5) / SCALE;
            let c = color(y);
            for px in px0..px1 {
                let x = (px as f32 + 0.5) / SCALE;
                let k = cover(x, y) * c[3];
                if k <= 0.0 {
                    continue;
                }
                let d = &mut self.px[py * self.w + px];
                for i in 0..3 {
                    d[i] = c[i] * k + d[i] * (1.0 - k);
                }
                d[3] = k + d[3] * (1.0 - k);
            }
        }
    }

    /// Coverage from a signed distance in box units.
    fn cover(d: f32) -> f32 {
        (0.5 - d * SCALE).clamp(0.0, 1.0)
    }

    fn fill(&mut self, r: RRect, color: Rgba) {
        self.fill_with(r, |_| color);
    }

    fn fill_with(&mut self, r: RRect, color: impl Fn(f32) -> Rgba) {
        self.paint((r.x - 1.0, r.y - 1.0, r.x + r.w + 1.0, r.y + r.h + 1.0), |x, y| Self::cover(r.sd(x, y)), color);
    }

    /// `r` filled, only inside `clip` (a plain rectangle).
    fn fill_clipped(&mut self, r: RRect, clip: (f32, f32, f32, f32), color: Rgba) {
        let (cx0, cy0, cx1, cy1) = clip;
        self.paint(
            (r.x.max(cx0) - 1.0, r.y.max(cy0) - 1.0, (r.x + r.w).min(cx1) + 1.0, (r.y + r.h).min(cy1) + 1.0),
            |x, y| {
                let dc = (cx0 - x).max(x - cx1).max(cy0 - y).max(y - cy1);
                Self::cover(r.sd(x, y).max(dc))
            },
            |_| color,
        );
    }

    fn stroke(&mut self, r: RRect, width: f32, color: Rgba) {
        let half = width / 2.0;
        self.paint(
            (r.x - half - 1.0, r.y - half - 1.0, r.x + r.w + half + 1.0, r.y + r.h + half + 1.0),
            |x, y| Self::cover(r.sd(x, y).abs() - half),
            |_| color,
        );
    }

    /// A line of `width` with round ends.
    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Rgba) {
        let half = width / 2.0;
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        self.paint(
            (a.0.min(b.0) - half - 1.0, a.1.min(b.1) - half - 1.0, a.0.max(b.0) + half + 1.0, a.1.max(b.1) + half + 1.0),
            |x, y| {
                let t = (((x - a.0) * dx + (y - a.1) * dy) / len2).clamp(0.0, 1.0);
                let (ex, ey) = (x - a.0 - t * dx, y - a.1 - t * dy);
                Self::cover((ex * ex + ey * ey).sqrt() - half)
            },
            |_| color,
        );
    }

    /// The canvas averaged down to the texture (box squashed to 1024×512),
    /// straight alpha.
    fn into_texture(self) -> Vec<u8> {
        let mut out = vec![0u8; WIDTH * HEIGHT * 4];
        let (fx, fy) = (self.w as f32 / WIDTH as f32, self.h as f32 / HEIGHT as f32);
        for ty in 0..HEIGHT {
            let (y0, y1) = (ty as f32 * fy, (ty + 1) as f32 * fy);
            for tx in 0..WIDTH {
                let (x0, x1) = (tx as f32 * fx, (tx + 1) as f32 * fx);
                let mut acc = [0f32; 4];
                let mut total = 0f32;
                let mut sy = y0.floor() as usize;
                while (sy as f32) < y1 && sy < self.h {
                    let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
                    let mut sx = x0.floor() as usize;
                    while (sx as f32) < x1 && sx < self.w {
                        let wx = (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                        let p = self.px[sy * self.w + sx];
                        for i in 0..4 {
                            acc[i] += p[i] * wx * wy;
                        }
                        total += wx * wy;
                        sx += 1;
                    }
                    sy += 1;
                }
                let a = acc[3] / total.max(1e-6);
                let o = (ty * WIDTH + tx) * 4;
                if a > 0.0 {
                    for i in 0..3 {
                        out[o + i] = ((acc[i] / acc[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                    out[o + 3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
        out
    }
}

/// Strokes of a glyph on a 4×6 grid (y down), polylines split by `;`.
fn glyph(c: char) -> Option<&'static str> {
    Some(match c {
        'A' => "0,6 2,0 4,6;0.7,4 3.3,4",
        'B' => "0,6 0,0 2.8,0 3.8,0.8 3.8,2.2 2.8,3 0,3;2.8,3 4,3.9 4,5.1 3,6 0,6",
        'C' => "4,1 3,0 1,0 0,1 0,5 1,6 3,6 4,5",
        'D' => "0,0 0,6 2.5,6 4,4.5 4,1.5 2.5,0 0,0",
        'E' => "4,0 0,0 0,6 4,6;0,3 3,3",
        'F' => "4,0 0,0 0,6;0,3 3,3",
        'G' => "4,1 3,0 1,0 0,1 0,5 1,6 3,6 4,5 4,3.2 2.2,3.2",
        'H' => "0,0 0,6;4,0 4,6;0,3 4,3",
        'I' => "1,0 3,0;2,0 2,6;1,6 3,6",
        'J' => "1,0 4,0;3,0 3,5 2,6 1,6 0,5",
        'K' => "0,0 0,6;4,0 0,3.6;1.3,2.8 4,6",
        'L' => "0,0 0,6 4,6",
        'M' => "0,6 0,0 2,3.5 4,0 4,6",
        'N' => "0,6 0,0 4,6 4,0",
        'O' => "1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,1 1,0",
        'P' => "0,6 0,0 3,0 4,1 4,2.4 3,3.4 0,3.4",
        'Q' => "1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,1 1,0;2.5,4.5 4,6.2",
        'R' => "0,6 0,0 3,0 4,1 4,2.4 3,3.4 0,3.4;2,3.4 4,6",
        'S' => "4,1 3,0 1,0 0,1 0,2 1,3 3,3 4,4 4,5 3,6 1,6 0,5",
        'T' => "0,0 4,0;2,0 2,6",
        'U' => "0,0 0,5 1,6 3,6 4,5 4,0",
        'V' => "0,0 2,6 4,0",
        'W' => "0,0 1,6 2,2.5 3,6 4,0",
        'X' => "0,0 4,6;4,0 0,6",
        'Y' => "0,0 2,3;4,0 2,3 2,6",
        'Z' => "0,0 4,0 0,6 4,6",
        '0' => "1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,1 1,0;0.7,5 3.3,1",
        '1' => "1,1.2 2,0 2,6;1,6 3,6",
        '2' => "0,1 1,0 3,0 4,1 4,2 0,6 4,6",
        '3' => "0,1 1,0 3,0 4,1 4,2 3,3 1.5,3;3,3 4,4 4,5 3,6 1,6 0,5",
        '4' => "3,6 3,0 0,4 4,4",
        '5' => "4,0 0,0 0,2.8 3,2.8 4,3.8 4,5 3,6 1,6 0,5",
        '6' => "3.5,0 1.5,0 0,1.5 0,5 1,6 3,6 4,5 4,4 3,3 0,3",
        '7' => "0,0 4,0 1.5,6",
        '8' => "1,0 3,0 4,1 4,2 3,3 1,3 0,2 0,1 1,0;1,3 0,4 0,5 1,6 3,6 4,5 4,4 3,3",
        '9' => "4,3 1,3 0,2 0,1 1,0 3,0 4,1 4,4.5 2.5,6 0.5,6",
        '-' => "0.5,3 3.5,3",
        '=' => "0.5,2.2 3.5,2.2;0.5,3.8 3.5,3.8",
        '+' => "2,1.5 2,4.5;0.5,3 3.5,3",
        '*' => "2,1.2 2,4.8;0.4,2.1 3.6,3.9;3.6,2.1 0.4,3.9",
        '[' => "3,0 1.5,0 1.5,6 3,6",
        ']' => "1,0 2.5,0 2.5,6 1,6",
        '\\' => "0.5,0 3.5,6",
        '/' => "3.5,0 0.5,6",
        ';' => "2,1.8 2,2.1;2,4.4 1.4,6.4",
        '\'' => "2,0 2,1.8",
        ',' => "2,5.2 1.4,6.8",
        '.' => "2,5.8 2,6",
        '`' => "1.4,0 2.6,1.4",
        '↑' => "2,6 2,0;0.4,1.8 2,0 3.6,1.8",
        '↓' => "2,0 2,6;0.4,4.2 2,6 3.6,4.2",
        '←' => "4,3 0,3;1.8,1.4 0,3 1.8,4.6",
        '→' => "0,3 4,3;2.2,1.4 4,3 2.2,4.6",
        _ => return None,
    })
}

/// Draws `text` centred at `(cx, cy)` with cap height `h`.
fn text(c: &mut Canvas, s: &str, cx: f32, cy: f32, h: f32, color: Rgba) {
    let unit = h / 6.0;
    let advance = unit * 4.0 + unit * 1.6;
    let n = s.chars().count() as f32;
    let width = n * advance - unit * 1.6;
    let (x0, y0) = (cx - width / 2.0, cy - h / 2.0);
    let stroke = (unit * 0.95).max(0.9);
    for (i, ch) in s.chars().enumerate() {
        let Some(g) = glyph(ch) else { continue };
        let ox = x0 + i as f32 * advance;
        for poly in g.split(';') {
            let pts: Vec<(f32, f32)> = poly
                .split_whitespace()
                .filter_map(|p| {
                    let (a, b) = p.split_once(',')?;
                    Some((ox + a.parse::<f32>().ok()? * unit, y0 + b.parse::<f32>().ok()? * unit))
                })
                .collect();
            for w in pts.windows(2) {
                c.line(w[0], w[1], stroke, color);
            }
        }
    }
}

/// A key of the drawing: its engine names, its label, where (box units).
struct Key {
    names: &'static [&'static str],
    label: &'static str,
    r: RRect,
}

/// The keyboard's keys and its body. `u`: one key's pitch.
fn keyboard_layout(left: f32, top: f32, u: f32) -> Vec<Key> {
    // (names, label, width in keys); `None`: a gap.
    type Row = &'static [(Option<&'static [&'static str]>, &'static str, f32)];
    const F: Row = &[
        (Some(&["KEY_ESCAPE", "KEY_ESC_GAME(0xe8)"]), "ESC", 1.0),
        (None, "", 1.0),
        (Some(&["KEY_F1"]), "F1", 1.0),
        (Some(&["KEY_F2"]), "F2", 1.0),
        (Some(&["KEY_F3"]), "F3", 1.0),
        (Some(&["KEY_F4"]), "F4", 1.0),
        (None, "", 0.5),
        (Some(&["KEY_F5"]), "F5", 1.0),
        (Some(&["KEY_F6"]), "F6", 1.0),
        (Some(&["KEY_F7"]), "F7", 1.0),
        (Some(&["KEY_F8"]), "F8", 1.0),
        (None, "", 0.5),
        (Some(&["KEY_F9"]), "F9", 1.0),
        (Some(&["KEY_F10"]), "F10", 1.0),
        (Some(&["KEY_F11"]), "F11", 1.0),
        (Some(&["KEY_F12"]), "F12", 1.0),
    ];
    const R1: Row = &[
        (Some(&["KEY_GRAVE", "KEY_OEM_3"]), "`", 1.0),
        (Some(&["KEY_1"]), "1", 1.0),
        (Some(&["KEY_2"]), "2", 1.0),
        (Some(&["KEY_3"]), "3", 1.0),
        (Some(&["KEY_4"]), "4", 1.0),
        (Some(&["KEY_5"]), "5", 1.0),
        (Some(&["KEY_6"]), "6", 1.0),
        (Some(&["KEY_7"]), "7", 1.0),
        (Some(&["KEY_8"]), "8", 1.0),
        (Some(&["KEY_9"]), "9", 1.0),
        (Some(&["KEY_0"]), "0", 1.0),
        (Some(&["KEY_MINUS"]), "-", 1.0),
        (Some(&["KEY_EQUALS", "KEY_PLUS"]), "=", 1.0),
        (Some(&["KEY_BACK"]), "BACK", 2.0),
    ];
    const R2: Row = &[
        (Some(&["KEY_TAB"]), "TAB", 1.5),
        (Some(&["KEY_Q"]), "Q", 1.0),
        (Some(&["KEY_W"]), "W", 1.0),
        (Some(&["KEY_E"]), "E", 1.0),
        (Some(&["KEY_R"]), "R", 1.0),
        (Some(&["KEY_T"]), "T", 1.0),
        (Some(&["KEY_Y"]), "Y", 1.0),
        (Some(&["KEY_U"]), "U", 1.0),
        (Some(&["KEY_I"]), "I", 1.0),
        (Some(&["KEY_O"]), "O", 1.0),
        (Some(&["KEY_P"]), "P", 1.0),
        (Some(&["KEY_LBRACKET", "KEY_OEM_4"]), "[", 1.0),
        (Some(&["KEY_RBRACKET", "KEY_OEM_6"]), "]", 1.0),
        (Some(&["KEY_BACKSLASH", "KEY_OEM_5"]), "\\", 1.5),
    ];
    const R3: Row = &[
        (Some(&["KEY_CAPITAL"]), "CAPS", 1.75),
        (Some(&["KEY_A"]), "A", 1.0),
        (Some(&["KEY_S"]), "S", 1.0),
        (Some(&["KEY_D"]), "D", 1.0),
        (Some(&["KEY_F"]), "F", 1.0),
        (Some(&["KEY_G"]), "G", 1.0),
        (Some(&["KEY_H"]), "H", 1.0),
        (Some(&["KEY_J"]), "J", 1.0),
        (Some(&["KEY_K"]), "K", 1.0),
        (Some(&["KEY_L"]), "L", 1.0),
        (Some(&["KEY_SEMICOLON", "KEY_OEM_1"]), ";", 1.0),
        (Some(&["KEY_APOSTROPHE", "KEY_OEM_7"]), "'", 1.0),
        (Some(&["KEY_RETURN"]), "ENTER", 2.25),
    ];
    const R4: Row = &[
        (Some(&["KEY_LSHIFT"]), "SHIFT", 2.25),
        (Some(&["KEY_Z"]), "Z", 1.0),
        (Some(&["KEY_X"]), "X", 1.0),
        (Some(&["KEY_C"]), "C", 1.0),
        (Some(&["KEY_V"]), "V", 1.0),
        (Some(&["KEY_B"]), "B", 1.0),
        (Some(&["KEY_N"]), "N", 1.0),
        (Some(&["KEY_M"]), "M", 1.0),
        (Some(&["KEY_COMMA"]), ",", 1.0),
        (Some(&["KEY_PERIOD"]), ".", 1.0),
        (Some(&["KEY_SLASH", "KEY_OEM_2"]), "/", 1.0),
        (Some(&["KEY_RSHIFT"]), "SHIFT", 2.75),
    ];
    const R5: Row = &[
        (Some(&["KEY_LCONTROL"]), "CTRL", 1.25),
        (Some(&["KEY_LWIN"]), "WIN", 1.25),
        (Some(&["KEY_LMENU"]), "ALT", 1.25),
        (Some(&["KEY_SPACE"]), "SPACE", 6.25),
        (Some(&["KEY_RMENU"]), "ALT", 1.25),
        (Some(&["KEY_RWIN"]), "WIN", 1.25),
        (Some(&["KEY_APPS"]), "MENU", 1.25),
        (Some(&["KEY_RCONTROL"]), "CTRL", 1.25),
    ];
    let gap = u * 0.1;
    let mut keys = Vec::new();
    let f_h = u * 0.8;
    let rows: [(Row, f32, f32); 6] = [
        (F, top, f_h),
        (R1, top + f_h + u * 0.25, u),
        (R2, top + f_h + u * 1.25, u),
        (R3, top + f_h + u * 2.25, u),
        (R4, top + f_h + u * 3.25, u),
        (R5, top + f_h + u * 4.25, u),
    ];
    for (row, y, h) in rows {
        let mut x = left;
        for &(names, label, w) in row {
            if let Some(names) = names {
                keys.push(Key { names, label, r: RRect { x: x + gap / 2.0, y: y + gap / 2.0, w: w * u - gap, h: h - gap, r: u * 0.14 } });
            }
            x += w * u;
        }
    }
    // The arrows, right of the main block.
    let ax = left + u * 15.35;
    let y4 = top + f_h + u * 3.25;
    let y5 = top + f_h + u * 4.25;
    let arrow = |names: &'static [&'static str], label, x: f32, y: f32| Key {
        names,
        label,
        r: RRect { x: x + gap / 2.0, y: y + gap / 2.0, w: u - gap, h: u - gap, r: u * 0.14 },
    };
    keys.push(arrow(&["KEY_UP"], "↑", ax + u, y4));
    keys.push(arrow(&["KEY_LEFT"], "←", ax, y5));
    keys.push(arrow(&["KEY_DOWN"], "↓", ax + u, y5));
    keys.push(arrow(&["KEY_RIGHT"], "→", ax + 2.0 * u, y5));
    // The six keys above the arrows.
    let y1 = top + f_h + u * 0.25;
    let y2 = top + f_h + u * 1.25;
    keys.push(arrow(&["KEY_INSERT"], "INS", ax, y1));
    keys.push(arrow(&["KEY_HOME"], "HOME", ax + u, y1));
    keys.push(arrow(&["KEY_PAGEUP", "KEY_PRIOR"], "PGUP", ax + 2.0 * u, y1));
    keys.push(arrow(&["KEY_DELETE"], "DEL", ax, y2));
    keys.push(arrow(&["KEY_END"], "END", ax + u, y2));
    keys.push(arrow(&["KEY_PAGEDOWN", "KEY_NEXT"], "PGDN", ax + 2.0 * u, y2));
    // The numeric keypad (aircraft pitch and roll on the classic PC layout and the PC reference).
    let nx = ax + u * 3.35;
    let y3 = top + f_h + u * 2.25;
    let pad = |names: &'static [&'static str], label, col: f32, y: f32, w: f32, h: f32| Key {
        names,
        label,
        r: RRect { x: nx + col * u + gap / 2.0, y: y + gap / 2.0, w: w * u - gap, h: h * u - gap, r: u * 0.14 },
    };
    keys.push(pad(&["KEY_NUMLOCK"], "NUM", 0.0, y1, 1.0, 1.0));
    keys.push(pad(&["KEY_DIVIDE"], "/", 1.0, y1, 1.0, 1.0));
    keys.push(pad(&["KEY_MULTIPLY"], "*", 2.0, y1, 1.0, 1.0));
    keys.push(pad(&["KEY_SUBTRACT"], "-", 3.0, y1, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD7"], "7", 0.0, y2, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD8"], "8", 1.0, y2, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD9"], "9", 2.0, y2, 1.0, 1.0));
    keys.push(pad(&["KEY_ADD"], "+", 3.0, y2, 1.0, 2.0));
    keys.push(pad(&["KEY_NUMPAD4"], "4", 0.0, y3, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD5"], "5", 1.0, y3, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD6"], "6", 2.0, y3, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD1"], "1", 0.0, y4, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD2"], "2", 1.0, y4, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPAD3"], "3", 2.0, y4, 1.0, 1.0));
    keys.push(pad(&["KEY_NUMPADENTER"], "ENT", 3.0, y4, 1.0, 2.0));
    keys.push(pad(&["KEY_NUMPAD0"], "0", 0.0, y5, 2.0, 1.0));
    keys.push(pad(&["KEY_DECIMAL"], ".", 2.0, y5, 1.0, 1.0));
    keys
}

fn draw_key(c: &mut Canvas, k: &Key, lit: bool, u: f32) {
    let r = k.r;
    let depth = u * 0.07;
    // The key's side, a little below its face.
    let side = RRect { y: r.y + depth, ..r };
    c.fill(side, if lit { OUTLINE } else { KEY_SIDE });
    if lit {
        c.fill(r, LIT_FACE);
        c.fill_clipped(r.inset(u * 0.05), (r.x, r.y, r.x + r.w, r.y + r.h * 0.42), LIT_SHINE);
        c.fill(RRect { y: r.y + r.h * 0.2, h: r.h * 0.8, ..r.inset(u * 0.05) }, LIT_FACE);
        c.stroke(r, u * 0.05, OUTLINE);
    } else {
        c.fill(r, KEY_FACE);
        c.stroke(r, u * 0.035, KEY_EDGE);
    }
    let chars = k.label.chars().count();
    let h = match chars {
        1 => u * 0.36,
        2 | 3 => u * 0.24,
        _ => u * 0.2,
    };
    // Narrow keys: the label fits inside the face.
    let width_of = |h: f32| (chars as f32) * (h / 6.0) * 5.6;
    let h = if width_of(h) > r.w * 0.8 { h * r.w * 0.8 / width_of(h) } else { h };
    text(c, k.label, r.x + r.w / 2.0, r.y + r.h * 0.48, h, if lit { LIT_TEXT } else { KEY_TEXT });
}

/// The mouse: body, buttons, wheel, side buttons; the parts lit, and the
/// movement arrows around it when looking is bound to it.
fn draw_mouse(c: &mut Canvas, lit: &dyn Fn(&str) -> bool, x: f32, y: f32, w: f32, h: f32) {
    let body = RRect { x, y, w, h, r: w * 0.48 };
    let split = y + h * 0.42;
    let mid = x + w / 2.0;
    c.fill_with(body, |py| {
        let t = ((py - (y + h * 0.62)) / (h * 0.38)).clamp(0.0, 1.0);
        mix(BODY, LAVENDER, t * 0.9)
    });
    if lit("MOUSE_LEFT") {
        c.fill_clipped(body, (x, y, mid, split), LIT_FACE);
    }
    if lit("MOUSE_RIGHT") {
        c.fill_clipped(body, (mid, y, x + w, split), LIT_FACE);
    }
    c.line((x + 2.0, split), (x + w - 2.0, split), 3.0, OUTLINE);
    c.line((mid, y + 2.0), (mid, split), 3.0, OUTLINE);
    let wheel = RRect { x: mid - w * 0.09, y: y + h * 0.12, w: w * 0.18, h: h * 0.2, r: w * 0.09 };
    let wheel_lit = lit("MOUSE_MIDDLE") || lit("MOUSE_WHEEL_UP") || lit("MOUSE_WHEEL_DOWN");
    c.fill(wheel, if wheel_lit { LIT_FACE } else { KEY_FACE });
    c.stroke(wheel, 2.5, OUTLINE);
    for i in 1..4 {
        let yy = wheel.y + wheel.h * i as f32 / 4.0;
        c.line((wheel.x + 3.0, yy), (wheel.x + wheel.w - 3.0, yy), 1.2, if wheel_lit { LIT_SHINE } else { KEY_SIDE });
    }
    c.stroke(body, 5.0, OUTLINE);
    // Side buttons on the left flank.
    for (i, name) in ["MOUSE_EXTRABTN2", "MOUSE_EXTRABTN1"].iter().enumerate() {
        let b = RRect { x: x - 7.0, y: y + h * (0.47 + 0.11 * i as f32), w: 12.0, h: h * 0.09, r: 4.0 };
        c.fill(b, if lit(name) { LIT_FACE } else { KEY_FACE });
        c.stroke(b, 2.5, OUTLINE);
    }
    // Movement (look): four arrows around the mouse.
    if lit("MOUSE_X") || lit("MOUSE_Y") {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let reach_x = w / 2.0 + 26.0;
        let reach_y = h / 2.0 + 22.0;
        let s = 12.0;
        let arrows = [
            ((cx, cy - reach_y), (0.0, -1.0)),
            ((cx, cy + reach_y), (0.0, 1.0)),
            ((cx - reach_x, cy), (-1.0, 0.0)),
            ((cx + reach_x, cy), (1.0, 0.0)),
        ];
        // White with the black outline, as the drawing's other parts (the
        // menu behind is dark).
        for (width, color) in [(10.0, OUTLINE), (5.0, KEY_FACE)] {
            for ((ax, ay), (dx, dy)) in arrows {
                let tip = (ax + dx * s, ay + dy * s);
                let back = (ax - dx * s, ay - dy * s);
                c.line(back, tip, width, color);
                c.line(tip, (tip.0 - dx * s * 0.8 - dy * s * 0.7, tip.1 - dy * s * 0.8 - dx * s * 0.7), width, color);
                c.line(tip, (tip.0 - dx * s * 0.8 + dy * s * 0.7, tip.1 - dy * s * 0.8 + dx * s * 0.7), width, color);
            }
        }
    }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// The keyboard's width in keys: main block 15, gap, 3, gap, keypad 4.
const KEYS_WIDE: f32 = 22.7;

/// Mouse names the drawing has.
const MOUSE_NAMES: [&str; 10] = [
    "MOUSE_LEFT",
    "MOUSE_RIGHT",
    "MOUSE_MIDDLE",
    "MOUSE_WHEEL_UP",
    "MOUSE_WHEEL_DOWN",
    "MOUSE_EXTRABTN1",
    "MOUSE_EXTRABTN2",
    "MOUSE_X",
    "MOUSE_Y",
    "MOUSE_EXTRABTN3",
];

/// Keyboard pictures kept drawn (2 MiB each), by preview and lit keys.
const DRAWN_KEPT: usize = 4;

/// What [`render`] drew: the picture (RGBA8, [`WIDTH`] × [`HEIGHT`],
/// straight alpha), the keys lit, and the keys asked for it has no place for.
pub struct Picture {
    pub rgba: Vec<u8>,
    pub lit: Vec<String>,
    pub missing: Vec<String>,
}

/// The keyboard and mouse with `wanted` (engine names: `KEY_W`,
/// `MOUSE_LEFT`, [`LOOK`]) lit.
pub fn render(wanted: &[String]) -> Picture {
    let is_lit = |name: &str| wanted.iter().any(|w| w == name);
    let mut c = Canvas::new();
    // Keyboard: 18.35 keys wide, 6.05 high, in a body with a rim.
    // The whole keyboard: main block, the six keys and arrows, the keypad
    // (22.7 keys wide, 6.05 high), in a body with a rim, centred in height.
    let u = 31.5;
    let rim = 14.0;
    let wide = KEYS_WIDE * u;
    let (bx, by0) = (14.0, ((BOX_H - (u * 6.05 + rim * 2.0)) / 2.0).round());
    let (kx, ky) = (bx + rim, by0 + rim);
    let body = RRect { x: bx, y: by0, w: wide + rim * 2.0, h: u * 6.05 + rim * 2.0, r: 24.0 };
    let (by, bh) = (body.y, body.h);
    c.fill_with(body, |py| {
        let t = ((py - (by + bh * 0.55)) / (bh * 0.45)).clamp(0.0, 1.0);
        mix(BODY, LAVENDER, t * 0.85)
    });
    // A lighter band along the top, as the pad's sheen.
    c.fill_clipped(body.inset(6.0), (body.x, body.y, body.x + body.w, body.y + 30.0), rgb(250, 250, 250));
    let plate = RRect { x: kx - 6.0, y: ky - 6.0, w: wide + 12.0, h: u * 6.05 + 12.0, r: 12.0 };
    c.fill(plate, PLATE);
    c.stroke(plate, 1.6, rgb(150, 150, 160));
    let keys = keyboard_layout(kx, ky, u);
    let mut lit = Vec::new();
    for k in &keys {
        let on = k.names.iter().any(|n| is_lit(n));
        if on {
            lit.push(k.names[0].to_owned());
        }
        draw_key(&mut c, k, on, u);
    }
    c.stroke(body, 5.0, OUTLINE);
    // Mouse, right of the keyboard.
    let (mw, mh) = (112.0, 190.0);
    let mx = body.x + body.w + (BOX_W - (body.x + body.w) - mw) / 2.0;
    let my = body.y + (body.h - mh) / 2.0;
    draw_mouse(&mut c, &is_lit, mx, my, mw, mh);
    for m in MOUSE_NAMES {
        if is_lit(m) {
            lit.push(m.to_owned());
        }
    }
    let missing = wanted
        .iter()
        .filter(|w| !keys.iter().any(|k| k.names.contains(&w.as_str())) && !MOUSE_NAMES.contains(&w.as_str()))
        .cloned()
        .collect();
    Picture { rgba: c.into_texture(), lit, missing }
}

// ---------------------------------------------------------------------------
// The watch (title memory, build 1.0.2.1).

/// `0x2232ff0` stores the last input of the frame: `mov [0xab7b114], ecx`.
#[cfg(windows)]
const STORE_AT: usize = 0x0223_302d;
#[cfg(windows)]
const STORE_CODE: [u8; 6] = [0x89, 0x0d, 0xe1, 0x80, 0x94, 0x08];
/// The device byte of the last input, this frame (`[0xab7b114]`).
#[cfg(windows)]
const LAST_INPUT_FRAME: usize = 0x0ab7_b114;
/// The input mapper's 8 slots, the device byte in each.
#[cfg(windows)]
const SLOTS: usize = 0x0ab7_a0c0;
#[cfg(windows)]
const SLOT_SIZE: usize = 0x30;
#[cfg(windows)]
const SLOT_DEVICE: usize = 0x28;
/// `0x23ace00(provider)`: the Controls tab's update, `add rcx, 0x1550; jmp
/// 0x23903f0`. The `add` is displaced; the `jmp` stays in place.
#[cfg(windows)]
const CONTROLS_UPDATE: usize = 0x023a_ce00;
#[cfg(windows)]
const CONTROLS_UPDATE_CODE: [u8; 12] = [0x48, 0x81, 0xc1, 0x50, 0x15, 0x00, 0x00, 0xe9, 0xe4, 0x35, 0xfe, 0xff];
#[cfg(windows)]
const CONTROLS_UPDATE_DISPLACED: usize = 7;
/// The model in the provider, and its preview context.
#[cfg(windows)]
const MODEL: usize = 0x1550;
#[cfg(windows)]
const MODEL_CONTEXT: usize = 0x43c;

#[cfg(windows)]
static ORIGINAL_UPDATE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The preview of the last update (`u32::MAX`: none seen yet).
#[cfg(windows)]
static PREVIEW: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
/// Updates seen, and those whose context was out of the enum (not read).
#[cfg(windows)]
static UPDATES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(windows)]
static ODD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// In place of `0x23ace00`: the title's update, then the model's preview
/// is read (nothing written).
#[cfg(windows)]
unsafe extern "C" fn controls_update(provider: usize) -> u64 {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    let original = ORIGINAL_UPDATE.load(Acquire);
    // SAFETY: the detour stored the trampoline before the hook was reachable.
    let r = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(usize) -> u64>(original)(provider) };
    if provider != 0 && provider.is_multiple_of(8) {
        // SAFETY: the title's provider object (about 0x1c00 bytes, the model
        // at +0x1550 of 0x458 bytes), just updated by the title itself.
        let context = unsafe { ((provider + MODEL + MODEL_CONTEXT) as *const u32).read_volatile() };
        UPDATES.fetch_add(1, Relaxed);
        if (context as usize) < CONTEXTS.len() {
            PREVIEW.store(context, Relaxed);
        } else {
            ODD.fetch_add(1, Relaxed);
        }
    }
    r
}

/// Whether the title's device in use is a keyboard+mouse attached beside
/// the user's pad: the last input's device byte is in a mapper slot that
/// is not slot 0 (the pad's, `0x2232bb0`).
///
/// # Safety
/// `base` is the mapped title image of build 1.0.2.1 (checked by the
/// caller with [`STORE_CODE`]).
#[cfg(windows)]
unsafe fn keyboard_in_use(base: usize) -> bool {
    // SAFETY: `.data` addresses inside the image (the caller's promise).
    let read = |rva: usize| unsafe { ((base + rva) as *const u8).read_volatile() };
    let in_use = read(LAST_INPUT_FRAME);
    let pad = read(SLOTS + SLOT_DEVICE);
    in_use != 0xff && in_use != pad && (1..8).any(|i| read(SLOTS + i * SLOT_SIZE + SLOT_DEVICE) == in_use)
}

/// Starts the watch: each 100 ms, the device in use (or
/// `LARP_KEYBOARD_ART`), the preview selected on the Controls tab and the
/// keymap's bindings (`bindings`: `larp_hle::keymap`'s public API, ids and
/// key names); `publish(Some(rgba))` when the keyboard is to be shown and
/// each time its picture changes, `publish(None)` when the pad is to come
/// back. The preview's detour goes in here, before the title runs.
///
/// # Safety
/// `base` is the mapped title image, kept mapped for the process's life;
/// no title thread runs yet.
#[cfg(windows)]
pub unsafe fn watch(
    base: usize,
    bindings: impl Fn() -> Vec<Binding> + Send + 'static,
    publish: impl Fn(Option<Vec<u8>>) + Send + 'static,
) {
    use std::sync::atomic::Ordering::Relaxed;
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Mode {
        Auto,
        On,
        Off,
    }
    let mode = match std::env::var("LARP_KEYBOARD_ART").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Ok("on" | "1" | "keyboard") => Mode::On,
        Ok("off" | "0" | "pad") => Mode::Off,
        _ => Mode::Auto,
    };
    if mode == Mode::Off {
        tracing::info!("keyboard art: LARP_KEYBOARD_ART=off: the Controls screen keeps the pad");
        return;
    }
    // SAFETY: the caller's promise: code bytes inside the image.
    let bytes = |rva: usize, n: usize| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) };
    let code_ok = bytes(STORE_AT, STORE_CODE.len()) == STORE_CODE;
    if mode == Mode::Auto && !code_ok {
        tracing::warn!(
            at = format_args!("{:#x}", 0x1_4000_0000usize + STORE_AT),
            "keyboard art: not build 1.0.2.1's code (the store of the device in use): the pad stays (LARP_KEYBOARD_ART=on forces the keyboard)"
        );
        return;
    }
    // The preview: a read after the Controls tab's update.
    let preview_hook = if bytes(CONTROLS_UPDATE, CONTROLS_UPDATE_CODE.len()) == CONTROLS_UPDATE_CODE {
        // SAFETY: the function's first instruction (7 bytes, no branch, no
        // RIP-relative operand; the `jmp` after it stays); no title thread
        // runs yet; the hook has its signature and lives for the process.
        match unsafe {
            larp_loader::detour(
                base + CONTROLS_UPDATE,
                &CONTROLS_UPDATE_CODE[..CONTROLS_UPDATE_DISPLACED],
                &[],
                controls_update as *const () as usize,
                &ORIGINAL_UPDATE,
            )
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %e, "keyboard art: no read of the Controls tab's preview: the on-foot keys are drawn");
                false
            }
        }
    } else {
        tracing::warn!(
            at = format_args!("{:#x}", 0x1_4000_0000usize + CONTROLS_UPDATE),
            "keyboard art: not build 1.0.2.1's Controls tab update: the on-foot keys are drawn"
        );
        false
    };
    tracing::info!(
        ?mode,
        preview_hook,
        "keyboard art: watching the title's device in use ([0xab7b114] against the mapper's slots) and the Controls tab's preview (model +0x43c after 0x23ace00)"
    );
    let work = move || {
        let mut shown: Option<(usize, Vec<String>)> = None;
        // Pictures drawn already, by (preview, lit keys): a switch back to
        // the keyboard shows one again without drawing it (~45 ms).
        let mut drawn: Vec<((usize, Vec<String>), Vec<u8>)> = Vec::new();
        let mut said_odd = false;
        loop {
            // SAFETY: the code was checked (auto), the image stays mapped.
            let keyboard = mode == Mode::On || unsafe { keyboard_in_use(base) };
            if keyboard {
                let seen = PREVIEW.load(Relaxed);
                let context = if (seen as usize) < CONTEXTS.len() { seen as usize } else { 0 };
                let lit = lit_for(context, &bindings());
                if shown.as_ref().is_none_or(|(c, k)| *c != context || *k != lit.keys)
                    && let Some((_, rgba)) = drawn.iter().find(|(key, _)| key.0 == context && key.1 == lit.keys)
                {
                    tracing::info!(
                        preview = CONTEXTS[context].0,
                        "keyboard art: keyboard picture for the Controls screen taken from the ones drawn already (device in use: keyboard+mouse)"
                    );
                    publish(Some(rgba.clone()));
                    shown = Some((context, lit.keys));
                } else if shown.as_ref().is_none_or(|(c, k)| *c != context || *k != lit.keys) {
                    let began = std::time::Instant::now();
                    let picture = render(&lit.keys);
                    tracing::info!(
                        redraw = shown.is_some(),
                        preview = CONTEXTS[context].0,
                        preview_read = seen != u32::MAX,
                        lit = %picture.lit.join(","),
                        not_drawn = %picture.missing.join(","),
                        labels_without_key = %lit.keyless.join(","),
                        ms = began.elapsed().as_millis() as u64,
                        "keyboard art: keyboard picture drawn for the Controls screen (device in use: keyboard+mouse)"
                    );
                    if drawn.len() >= DRAWN_KEPT {
                        drawn.remove(0);
                    }
                    drawn.push(((context, lit.keys.clone()), picture.rgba.clone()));
                    publish(Some(picture.rgba));
                    shown = Some((context, lit.keys));
                }
            } else if shown.is_some() {
                tracing::info!("keyboard art: device in use is the pad again: the title's pad picture comes back");
                publish(None);
                shown = None;
            }
            if !said_odd && ODD.load(Relaxed) > 0 {
                said_odd = true;
                tracing::warn!(
                    odd = ODD.load(Relaxed),
                    updates = UPDATES.load(Relaxed),
                    "keyboard art: the model's preview held a value outside the enum: not read (said once)"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    if let Err(e) = std::thread::Builder::new().name("larp-keyboard-art".into()).spawn(work) {
        tracing::warn!("keyboard art: no watch thread ({e}): the pad stays");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(id: &str, k: &str) -> Binding {
        (id.to_owned(), [Some(k.to_owned()), None])
    }

    #[test]
    fn each_preview_lights_its_own_keys() {
        let all = vec![
            b("INPUT_SPRINT", "KEY_RSHIFT"),
            b("INPUT_JUMP", "KEY_SPACE"),
            b("INPUT_ATTACK", "MOUSE_LEFT"),
            b("INPUT_VEH_ACCELERATE", "KEY_W"),
            b("INPUT_VEH_HANDBRAKE", "KEY_SPACE"),
            b("INPUT_VEH_HORN", "KEY_E"),
            b("INPUT_VEH_FLY_PITCH_UD:UP", "KEY_NUMPAD5"),
            b("INPUT_VEH_FLY_ROLL_LR:LEFT", "KEY_NUMPAD4"),
        ];
        // Aircraft: the keypad is drawn, nothing is left out.
        let air = render(&lit_for(5, &all).keys);
        assert!(air.missing.is_empty(), "{:?}", air.missing);
        assert!(air.lit.iter().any(|k| k == "KEY_NUMPAD5") && air.lit.iter().any(|k| k == "KEY_NUMPAD4"));
        let foot = lit_for(0, &all);
        assert!(foot.keys.iter().any(|k| k == "KEY_RSHIFT") && !foot.keys.iter().any(|k| k == "KEY_E"));
        assert!(foot.keys.iter().any(|k| k == "MOUSE_X"));
        let car = lit_for(4, &all);
        assert!(car.keys.iter().any(|k| k == "KEY_E") && !car.keys.iter().any(|k| k == "KEY_RSHIFT"));
        assert!(car.keyless.contains(&"VEHICLE_INDICATE_LEFT"));
        let p = render(&foot.keys);
        assert_eq!(p.rgba.len(), WIDTH * HEIGHT * 4);
        assert!(p.lit.iter().any(|k| k == "KEY_RSHIFT") && !p.lit.iter().any(|k| k == "KEY_LSHIFT"));
        assert!(p.missing.is_empty(), "{:?}", p.missing);
        // Transparent corners, an opaque body.
        assert_eq!(p.rgba[3], 0);
        let mid = (HEIGHT / 2 * WIDTH + WIDTH / 3) * 4;
        assert_eq!(p.rgba[mid + 3], 255);
    }
}
