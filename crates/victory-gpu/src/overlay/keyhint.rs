//! The KeyHint legend: the keys of what the player is doing right now, at the
//! bottom of the picture — on foot, at the wheel, aiming, on the phone, or in
//! cover. Which one it is comes from the title's own state, published into
//! [`feed`] by `victory_hle::modules::gameinput`; F4 shows and hides it, and
//! `overlay.txt` remembers that across restarts (`crate::overlay`).
//!
//! The keys are the player's own: every row names its action from
//! `victory_core::bindings`, so a rebound jump shows the new key, the same
//! key the game reads and the F1 Keyboard & Mouse page shows. A row lights
//! while the stand-in pad carries that action's control
//! ([`victory_gpu::overlay::feed::pad`]), so what is lit is what the title is
//! being told.
//!
//! Drawn in the Tactical Slate family the F3 HUD and the F1 menu use: a dark
//! glass strip, one hairline, key caps and short actions, no interaction.

use egui::{Align, Align2, Color32, Layout, Margin, RichText, Stroke, vec2};
use victory_core::bindings::{self, Action, Bindings};
use victory_core::pad::PadControl;

use super::feed::{Context, Pad};
use super::ui;

const TEXT: Color32 = Color32::from_rgb(238, 241, 246);
const SUBTEXT: Color32 = Color32::from_rgb(196, 203, 216);
const DIM: Color32 = Color32::from_rgb(138, 147, 166);
const AMBER: Color32 = Color32::from_rgb(240, 178, 58);
const ORANGE: Color32 = Color32::from_rgb(235, 140, 62);
const BORDER: Color32 = Color32::from_rgba_premultiplied(255, 255, 255, 38);

// The stand-in pad's buttons, as `gameinput` sends them; the KeyHint rows
// light from the same reading the title gets.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// A row of the legend: the actions that drive it and what it does here.
struct Row {
    actions: &'static [Action],
    label: &'static str,
}

/// One drawn row: the keys that drive it, its action, and whether it is held.
pub(crate) struct Hint {
    keys: String,
    label: &'static str,
    lit: bool,
}

const fn row(actions: &'static [Action], label: &'static str) -> Row {
    Row { actions, label }
}

/// On foot: move, sprint, jump, crouch, cover, interact, reload, the weapon
/// wheel, the phone, enter / exit a vehicle, aim and shoot.
const WALKING: &[Row] = &[
    row(&[Action::Forward, Action::Left, Action::Back, Action::Right], "Move"),
    row(&[Action::Sprint], "Sprint"),
    row(&[Action::Jump], "Jump"),
    row(&[Action::Crouch], "Crouch"),
    row(&[Action::Cover], "Cover"),
    row(&[Action::Interact], "Interact"),
    row(&[Action::Reload], "Reload"),
    row(&[Action::WeaponWheel], "Weapon wheel"),
    row(&[Action::Phone], "Phone"),
    row(&[Action::EnterVehicle], "Enter / exit vehicle"),
    row(&[Action::Aim], "Aim"),
    row(&[Action::Shoot], "Shoot"),
];

/// At the wheel: the triggers are throttle and brake, the left / right keys
/// steer, Jump is the handbrake, Crouch the horn and Cover the drive-by shot.
const DRIVING: &[Row] = &[
    row(&[Action::Shoot], "Throttle"),
    row(&[Action::Aim], "Brake / reverse"),
    row(&[Action::Left, Action::Right], "Steer"),
    row(&[Action::Jump], "Handbrake"),
    row(&[Action::Cover], "Drive-by shot"),
    row(&[Action::Crouch], "Horn"),
    row(&[Action::EnterVehicle], "Exit vehicle"),
    row(&[Action::LookBehind], "Look back"),
    row(&[Action::WeaponWheel], "Weapon wheel"),
    row(&[Action::Pause], "Map"),
    row(&[Action::Camera], "Camera"),
];

/// Aiming: the trigger, the shot, the reload and what is still in reach.
const AIMING: &[Row] = &[
    row(&[Action::Aim], "Aim"),
    row(&[Action::Shoot], "Fire"),
    row(&[Action::Reload], "Reload"),
    row(&[Action::Cover], "Cover"),
    row(&[Action::WeaponWheel], "Weapon wheel"),
    row(&[Action::Jump], "Jump"),
    row(&[Action::Crouch], "Crouch"),
    row(&[Action::Camera], "Camera"),
];

/// The phone: the D-pad moves through it, the phone key puts it away and the
/// back key leaves a page.
const PHONE: &[Row] = &[
    row(&[Action::Phone], "Put away"),
    row(&[Action::Throw], "Previous"),
    row(&[Action::CharacterWheel], "Next"),
    row(&[Action::Interact], "Select"),
    row(&[Action::Reload], "Back"),
    row(&[Action::Pause], "Pause"),
];

/// In cover: what can be done without leaving it.
const COVER: &[Row] = &[
    row(&[Action::Cover], "Leave cover"),
    row(&[Action::Shoot], "Fire"),
    row(&[Action::Aim], "Aim"),
    row(&[Action::Reload], "Reload"),
    row(&[Action::Interact], "Interact"),
    row(&[Action::Jump], "Vault"),
    row(&[Action::Crouch], "Crouch"),
    row(&[Action::WeaponWheel], "Weapon wheel"),
];

/// The rows of `context`; an unknown context has none.
fn rows(context: Context) -> &'static [Row] {
    match context {
        Context::Walking => WALKING,
        Context::Driving => DRIVING,
        Context::Aiming => AIMING,
        Context::Phone => PHONE,
        Context::Cover => COVER,
    }
}

/// The legend's title for `context`.
fn heading(context: Context) -> &'static str {
    match context {
        Context::Walking => "On foot",
        Context::Driving => "Driving",
        Context::Aiming => "Aiming",
        Context::Phone => "Phone",
        Context::Cover => "In cover",
    }
}

/// The key caps a row shows: the first key of each of its actions (the one
/// its prompt shows), named by the bindings. A one-key-per-direction row
/// reads as one cap (`WASD`); anything else is joined with `/`. Empty when
/// none of the actions is bound.
fn key_text(bindings: &Bindings, actions: &[Action]) -> String {
    let mut labels: Vec<String> = Vec::new();
    for action in actions {
        let Some(&key) = bindings.keys_for(*action).first() else { continue };
        labels.push(bindings::key_label(key).map_or_else(|| format!("0x{key:02X}"), str::to_owned));
    }
    if labels.len() > 2 && labels.iter().all(|label| label.chars().count() == 1) {
        labels.concat()
    } else {
        labels.join(" / ")
    }
}

/// Whether the control `action` drives is held on `pad`.
fn held(action: Action, pad: Pad) -> bool {
    let down = |bit: u32| pad.buttons & bit != 0;
    let axis = |v: f32, positive: bool| if positive { v > 0.35 } else { v < -0.35 };
    match action.control() {
        PadControl::Menu => down(MENU),
        PadControl::View => down(VIEW),
        PadControl::A => down(A),
        PadControl::B => down(B),
        PadControl::X => down(X),
        PadControl::Y => down(Y),
        PadControl::Up => down(UP),
        PadControl::Down => down(DOWN),
        PadControl::Left => down(LEFT),
        PadControl::Right => down(RIGHT),
        PadControl::LeftShoulder => down(LEFT_SHOULDER),
        PadControl::RightShoulder => down(RIGHT_SHOULDER),
        PadControl::LeftStick => down(LEFT_STICK),
        PadControl::RightStick => down(RIGHT_STICK),
        PadControl::LeftTrigger => pad.left_trigger > 0.5,
        PadControl::RightTrigger => pad.right_trigger > 0.5,
        PadControl::LeftStickUp => axis(pad.left_y, true),
        PadControl::LeftStickDown => axis(pad.left_y, false),
        PadControl::LeftStickLeft => axis(pad.left_x, false),
        PadControl::LeftStickRight => axis(pad.left_x, true),
        PadControl::RightStickUp => axis(pad.right_y, true),
        PadControl::RightStickDown => axis(pad.right_y, false),
        PadControl::RightStickLeft => axis(pad.right_x, false),
        PadControl::RightStickRight => axis(pad.right_x, true),
    }
}

/// The legend's rows for `context`, the keys named by `bindings` and lit by
/// `pad`. `None` (no context yet, or one this build does not know) has no
/// rows: the legend shows nothing rather than the last context's rows.
pub(crate) fn hints(context: Option<Context>, bindings: &Bindings, pad: Option<Pad>) -> Vec<Hint> {
    let Some(context) = context else { return Vec::new() };
    rows(context)
        .iter()
        .filter_map(|row| {
            let keys = key_text(bindings, row.actions);
            if keys.is_empty() {
                return None;
            }
            let lit = pad.is_some_and(|pad| row.actions.iter().any(|action| held(*action, pad)));
            Some(Hint { keys, label: row.label, lit })
        })
        .collect()
}

/// Whether the legend is to be drawn this frame: the switch on, a context the
/// title's input layer has published, and not the title's starting screen
/// (there is no player there to describe).
pub(crate) fn visible() -> bool {
    super::keyhint_shown() && !super::feed::boot_screen_active() && super::feed::context().is_some()
}

/// Paints the legend at the bottom centre of the picture.
pub(crate) fn draw(ctx: &egui::Context) {
    let Some(context) = super::feed::context() else { return };
    let bindings = bindings::snapshot();
    let hints = hints(Some(context), &bindings, super::feed::pad());
    if hints.is_empty() {
        return;
    }
    let opacity = (0.42 * crate::live::HUD_OPACITY.get()).clamp(0.25, 0.7);
    egui::Area::new(egui::Id::new("victory keyhint"))
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0))
        .interactable(false)
        .order(egui::Order::Background)
        .show(ctx, |ui| {
            let shown = egui::Frame::new()
                .fill(rgba_f(16, 6, 34, opacity))
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(11.0)
                .inner_margin(Margin { left: 18, right: 18, top: 6, bottom: 6 })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 3.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("KEYHINT").size(8.5).monospace().strong().color(AMBER));
                        ui.add_space(7.0);
                        ui.label(RichText::new(heading(context)).size(12.5).strong().color(TEXT));
                        ui.add_space(9.0);
                        ui.label(RichText::new("F4 · hide").size(8.5).monospace().color(DIM));
                    });
                    ui.add_space(4.0);
                    let half = hints.len().div_ceil(2);
                    ui.horizontal_top(|ui| {
                        column(ui, &hints[..half]);
                        ui.add_space(44.0);
                        column(ui, &hints[half..]);
                    });
                })
                .response;
            // The title's sunset line along the top edge, inset from the
            // rounded corners so the hairline follows them.
            let line =
                egui::Rect::from_min_size(shown.rect.min + vec2(11.0, 0.0), vec2(shown.rect.width() - 22.0, 1.5));
            ui.painter().rect_filled(line, 0.75, ORANGE);
        });
}

/// One column of hints; a held key is lit.
fn column(ui: &mut egui::Ui, hints: &[Hint]) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        for item in hints {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.allocate_ui_with_layout(vec2(86.0, 17.0), Layout::left_to_right(Align::Center), |ui| {
                    ui::keycap(ui, &item.keys, item.lit);
                });
                ui.label(RichText::new(item.label).size(10.5).color(if item.lit { TEXT } else { SUBTEXT }));
            });
        }
    });
}

/// An unmultiplied colour with `alpha` (against the picture, not our own).
fn rgba_f(r: u8, g: u8, b: u8, alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u16;
    Color32::from_rgba_premultiplied(
        ((r as u16 * a + 127) / 255) as u8,
        ((g as u16 * a + 127) / 255) as u8,
        ((b as u16 * a + 127) / 255) as u8,
        a as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(hints: &[Hint]) -> Vec<&'static str> {
        hints.iter().map(|hint| hint.label).collect()
    }

    #[test]
    fn the_context_picks_the_rows() {
        let bindings = Bindings::built_in();
        let walking = hints(Some(Context::Walking), &bindings, None);
        let driving = hints(Some(Context::Driving), &bindings, None);
        let aiming = hints(Some(Context::Aiming), &bindings, None);
        let phone = hints(Some(Context::Phone), &bindings, None);
        assert!(labels(&walking).contains(&"Jump"));
        assert!(labels(&walking).contains(&"Weapon wheel"));
        assert!(labels(&driving).contains(&"Throttle"));
        assert!(labels(&driving).contains(&"Handbrake"));
        assert!(labels(&aiming).contains(&"Aim"));
        assert!(labels(&aiming).contains(&"Reload"));
        assert!(labels(&phone).contains(&"Put away"));
        assert!(labels(&phone).contains(&"Select"));
        // The rows are the context's, not the last context's: a driver has no
        // jump, a walker no throttle.
        assert!(!labels(&driving).contains(&"Jump"));
        assert!(!labels(&walking).contains(&"Throttle"));
        assert!(!labels(&phone).contains(&"Handbrake"));
    }

    #[test]
    fn a_row_names_the_key_the_bindings_give_it() {
        let mut bindings = Bindings::built_in();
        // The built-in jump is Space, and its row reads as one cap.
        let walking = hints(Some(Context::Walking), &bindings, None);
        assert_eq!(walking.iter().find(|hint| hint.label == "Jump").unwrap().keys, "Space");
        // Rebound, the row follows the file: a mouse side button...
        bindings.set(Action::Jump, vec![0x05]);
        let walking = hints(Some(Context::Walking), &bindings, None);
        assert_eq!(walking.iter().find(|hint| hint.label == "Jump").unwrap().keys, "M4");
        // ...and a letter.
        bindings.set(Action::Jump, vec![b'Z']);
        let walking = hints(Some(Context::Walking), &bindings, None);
        assert_eq!(walking.iter().find(|hint| hint.label == "Jump").unwrap().keys, "Z");
        // The movement row is the four bound directions, in one cap.
        for (action, key) in [(Action::Forward, b'W'), (Action::Back, b'S'), (Action::Left, b'A'), (Action::Right, b'D')] {
            bindings.set(action, vec![key]);
        }
        let walking = hints(Some(Context::Walking), &bindings, None);
        assert_eq!(walking.iter().find(|hint| hint.label == "Move").unwrap().keys, "WASD");
        // An unbound action has no key to show, so its row is left out
        // rather than shown as a blank cap.
        bindings.set(Action::Jump, Vec::new());
        let walking = hints(Some(Context::Walking), &bindings, None);
        assert!(!labels(&walking).contains(&"Jump"));
    }

    #[test]
    fn an_unknown_context_shows_nothing_rather_than_stale_rows() {
        let bindings = Bindings::built_in();
        // The bytes outside the five known contexts are unknown.
        assert_eq!(Context::from_byte(0), None);
        assert_eq!(Context::from_byte(6), None);
        assert_eq!(Context::from_byte(255), None);
        // A context that was drawn leaves nothing behind: the panel asks for
        // the current context's rows each frame and keeps no copy.
        let walking = hints(Some(Context::Walking), &bindings, None);
        assert!(!walking.is_empty());
        assert!(hints(None, &bindings, None).is_empty());
    }

    #[test]
    fn a_held_control_lights_its_row() {
        let bindings = Bindings::built_in();
        let walker = |pad| hints(Some(Context::Walking), &bindings, Some(pad));
        let jump = |hints: &[Hint]| hints.iter().find(|hint| hint.label == "Jump").unwrap().lit;
        assert!(!jump(&walker(Pad::default())));
        // Space is the jump, and the stand-in pad carries X while it is held.
        assert!(jump(&walker(Pad { buttons: X, ..Pad::default() })));
        assert!(!jump(&walker(Pad { buttons: A, ..Pad::default() })));
        // Sprint is A too: the same reading lights both rows it drives.
        let sprint = walker(Pad { buttons: A, ..Pad::default() });
        assert!(sprint.iter().find(|hint| hint.label == "Sprint").unwrap().lit);
        // A stick direction lights only its own row.
        let moving = walker(Pad { left_y: 1.0, ..Pad::default() });
        assert!(moving.iter().find(|hint| hint.label == "Move").unwrap().lit);
        assert!(!jump(&moving));
        // Nothing published: nothing lit, the rows stay.
        let quiet = hints(Some(Context::Walking), &bindings, None);
        assert!(quiet.iter().all(|hint| !hint.lit));
    }
}
