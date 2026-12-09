//! The presenter's part of the overlay ([`super`]): egui runs while the
//! drawer is open, every frame, and its meshes are drawn onto the swap
//! chain's buffer before the present ([`draw`]). Closed, nothing is
//! recorded, unless a co-op lobby's HUD shows (`super::coop`).

use std::sync::Mutex;
use std::time::Instant;

use egui::epaint::ClippedPrimitive;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::input;
use super::paint::{Painter, Rec};
use super::ui::{self, Action, MenuState, Stats};
use crate::host::{Host, transition};

/// The overlay's state, kept between presents.
struct Panel {
    began: Instant,
    ctx: Option<egui::Context>,
    painter: Option<Painter>,
    failed: bool,
    primitives: Vec<ClippedPrimitive>,
    /// The target size and the size it is shown at that the drawer was last
    /// laid out for, and what showed then ([`Showing`]): [`draw`]'s `again`
    /// paints that layout only for the same. Cleared when nothing is shown,
    /// so a reopened drawer never paints an old layout first.
    laid_for: Option<(u32, u32, [u32; 2], Showing)>,
    menu: MenuState,
    actions: Vec<Action>,
    stats: Stats,
}

static PANEL: Mutex<Option<Panel>> = Mutex::new(None);

/// What a layout was made with: the F1 menu, the co-op HUD (the menu shut,
/// in a lobby) and its chat line. Neither: larp's panels only.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Showing {
    menu: bool,
    hud: bool,
    chat: bool,
}

/// Asks the title to shut down as its own window's close menu does: a
/// `WM_SYSCOMMAND` with `SC_CLOSE` on its window, which larp turns into the
/// title's own shutdown (its saves) before the process ends.
fn close_title_window() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_CLOSE, WM_SYSCOMMAND};
    let window = input::window();
    if window.is_null() {
        return;
    }
    // SAFETY: a message posted to the title's window; no memory is passed.
    unsafe { PostMessageW(window, WM_SYSCOMMAND, SC_CLOSE as usize, 0) };
}

/// The window's messages since the last frame as egui's events, for a
/// screen `points` large.
fn events(points: egui::Vec2) -> (Vec<egui::Event>, egui::Modifiers) {
    use input::Raw;
    let mut modifiers = egui::Modifiers::default();
    let mut events = Vec::new();
    for (raw, mods) in input::take() {
        modifiers = egui::Modifiers {
            alt: mods.alt,
            ctrl: mods.ctrl,
            shift: mods.shift,
            mac_cmd: false,
            command: mods.ctrl,
        };
        let at = |[x, y]: [f32; 2]| egui::pos2(x * points.x, y * points.y);
        events.push(match raw {
            Raw::Moved(p) => egui::Event::PointerMoved(at(p)),
            Raw::Button {
                at: p,
                button,
                pressed,
            } => egui::Event::PointerButton {
                pos: at(p),
                button: match button {
                    0 => egui::PointerButton::Primary,
                    1 => egui::PointerButton::Secondary,
                    _ => egui::PointerButton::Middle,
                },
                pressed,
                modifiers,
            },
            Raw::Wheel([x, y]) => egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(x, y),
                modifiers,
            },
            Raw::Key {
                vk,
                pressed,
                repeat,
            } => {
                let Some(key) = input::key(vk) else { continue };
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat,
                    modifiers,
                }
            }
            Raw::Text(text) => egui::Event::Text(text),
            Raw::Gone => egui::Event::PointerGone,
        });
    }
    (events, modifiers)
}

/// Whether the overlay draws this frame (the presenter asks before it
/// brings the buffer to a render target).
pub(crate) fn shown() -> bool {
    input::poll();
    super::menu_open() || super::larp_panels::shown() || super::coop::hud_shown()
}

/// Records the drawer onto `target` (of that size and format, in state
/// `held`, and left in it), in `list`. Returns what the list uses, which the
/// caller keeps until it has run; `None` if nothing was drawn. `again`: a
/// picture frame generation made between the title's frames, which gets
/// the last layout painted as it is (laid out again for each, the drawer
/// ran its UI two to four times a frame).
pub(crate) fn draw(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    target: &ID3D12Resource,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    held: D3D12_RESOURCE_STATES,
    again: bool,
) -> Option<Vec<ID3D12Resource>> {
    let menu = super::menu_open();
    let hud = !menu && super::coop::hud_shown();
    let showing = Showing {
        menu,
        hud,
        chat: hud && super::coop::chat_open(),
    };
    if !menu && !hud && !super::larp_panels::shown() {
        if let Some(p) = PANEL.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.primitives.clear();
            p.laid_for = None;
        }
        return None;
    }
    let mut guard = PANEL.lock().unwrap_or_else(|e| e.into_inner());
    let p = guard.get_or_insert_with(|| Panel {
        began: Instant::now(),
        ctx: None,
        painter: None,
        failed: false,
        primitives: Vec::new(),
        laid_for: None,
        menu: MenuState::default(),
        actions: Vec::new(),
        stats: Stats::default(),
    });
    if p.failed {
        return None;
    }
    if p.painter.is_none() {
        match Painter::new(&host.device) {
            Ok(painter) => p.painter = Some(painter),
            Err(e) => {
                tracing::warn!(error = %e, "overlay: no painter; the ReVictory drawer is not shown");
                p.failed = true;
                super::drawer_broken();
                return None;
            }
        }
    }
    // The size the target is shown at: the layout is made for it, and the
    // painter squeezes it onto the target, so that a window of another shape
    // (a 32:9 monitor, say) does not stretch the drawer with the target.
    let shown = super::paint::shown_size((width, height));
    let shown_key = [shown[0] as u32, shown[1] as u32];
    let pixels_per_point = super::pixels_per_point(shown_key[1], super::scale());
    if again && p.laid_for == Some((width, height, shown_key, showing)) && !p.primitives.is_empty() {
        let painter = p.painter.as_mut()?;
        let mut rec = Rec { list, kept: Vec::new() };
        // SAFETY: an open list; the target is in `held` and goes back to it.
        unsafe { list.ResourceBarrier(&[transition(target, held, D3D12_RESOURCE_STATE_RENDER_TARGET)]) };
        if let Err(e) = painter.paint(host, 0, &mut rec, target, format, (width, height), shown, pixels_per_point, &p.primitives) {
            tracing::warn!(error = %e, "overlay: not drawn; the ReVictory drawer is off for this run");
            p.failed = true;
            super::drawer_broken();
        } else if hud {
            // On the screen: the chat line may open (`super::coop::open_chat`).
            super::coop::hud_drawn();
        }
        // SAFETY: as above.
        unsafe { list.ResourceBarrier(&[transition(target, D3D12_RESOURCE_STATE_RENDER_TARGET, held)]) };
        return Some(rec.kept);
    }
    p.laid_for = Some((width, height, shown_key, showing));
    let ctx = p.ctx.get_or_insert_with(|| {
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        ctx
    });
    // (The mouse comes as a share of the window's client area, which is
    // what `shown` measures: it maps onto these points as it is.)
    let points = egui::vec2(shown[0] / pixels_per_point, shown[1] / pixels_per_point);
    // (Only the drawer and the chat line take input; larp's panels are its
    // own to drive.)
    let (events, modifiers) = if menu || showing.chat {
        events(points)
    } else {
        (Vec::new(), egui::Modifiers::default())
    };
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
        time: Some(p.began.elapsed().as_secs_f64()),
        modifiers,
        events,
        focused: true,
        max_texture_side: Some(8192),
        ..Default::default()
    };
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(pixels_per_point);
    let (stats, state, actions) = (&p.stats, &mut p.menu, &mut p.actions);
    let mut closed = false;
    let output = ctx.run(raw, |ctx| {
        super::larp_panels::draw(ctx);
        if hud {
            ui::coop_hud(ctx, state);
        }
        if menu && !ui::menu(ctx, stats, state, actions) {
            closed = true;
        }
    });
    if closed {
        super::set_menu(false);
    }
    ui::set_wants_keyboard((menu || showing.chat) && ctx.wants_keyboard_input());
    input::set_cursor(match output.platform_output.cursor_icon {
        egui::CursorIcon::Text => input::Cursor::Text,
        egui::CursorIcon::PointingHand => input::Cursor::Hand,
        egui::CursorIcon::ResizeHorizontal | egui::CursorIcon::ResizeColumn => {
            input::Cursor::SizeWe
        }
        egui::CursorIcon::ResizeVertical | egui::CursorIcon::ResizeRow => input::Cursor::SizeNs,
        egui::CursorIcon::Grab | egui::CursorIcon::Grabbing | egui::CursorIcon::Move => {
            input::Cursor::SizeAll
        }
        _ => input::Cursor::Arrow,
    });
    p.primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    for action in std::mem::take(&mut p.actions) {
        match action {
            Action::Quit => close_title_window(),
            Action::Restart => {
                // The launcher starts the game again on this code.
                RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
                close_title_window();
            }
            _ => {}
        }
    }
    let painter = p.painter.as_mut()?;
    let mut rec = Rec {
        list,
        kept: Vec::new(),
    };
    painter.set_textures(host, &mut rec, &output.textures_delta);
    painter.free_textures(&mut rec, &output.textures_delta);
    let l = list;
    // SAFETY: an open list; the target is in `held` and goes back to it.
    unsafe { l.ResourceBarrier(&[transition(target, held, D3D12_RESOURCE_STATE_RENDER_TARGET)]) };
    if let Err(e) = painter.paint(
        host,
        0,
        &mut rec,
        target,
        format,
        (width, height),
        shown,
        pixels_per_point,
        &p.primitives,
    ) {
        tracing::warn!(error = %e, "overlay: not drawn; the ReVictory drawer is off for this run");
        p.failed = true;
        super::drawer_broken();
    } else if hud {
        // On the screen: the chat line may open (`super::coop::open_chat`).
        super::coop::hud_drawn();
    }
    // SAFETY: as above.
    unsafe { l.ResourceBarrier(&[transition(target, D3D12_RESOURCE_STATE_RENDER_TARGET, held)]) };
    Some(rec.kept)
}

/// The drawer's "Restart game" was clicked: the process is to end with the
/// launcher's restart code ([`restart_asked`]).
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether "Restart game" was asked for (the process then ends with code 75,
/// on which ReVictory's launcher starts the game again).
pub fn restart_asked() -> bool {
    RESTART.load(std::sync::atomic::Ordering::SeqCst)
}
