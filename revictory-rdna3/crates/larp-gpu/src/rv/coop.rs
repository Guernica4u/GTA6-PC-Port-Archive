//! Co-op on the overlay (`rv_coop`): what the drawer's Online tab and the
//! co-op HUD (`ui::online`) share with the presenter and the window's input.
//!
//! - The game's build ([`set_build`]): only the same build may join a lobby.
//! - The camera of the last upscaler dispatch ([`camera_seen`], from
//!   `crate::dlssfg::dispatched`), for the name tags over friends
//!   ([`world_to_screen`]).
//! - The chat line (T while in a lobby): open, it has the keyboard and the
//!   mouse as the drawer does (`super::captured`).
//! - The radar's sums ([`radar_offset`]).
//!
//! Not in a lobby, a frame costs one look at `rv_coop::connected`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The first 8 bytes of the game executable's BLAKE3.
static BUILD: OnceLock<[u8; 8]> = OnceLock::new();

/// Tells co-op which build of the game runs (the first 8 bytes of its
/// executable's BLAKE3): a lobby takes only players of the same build.
/// Called once by the launcher before the title runs; without it every
/// build counts as the same.
pub fn set_build(build: &[u8; 8]) {
    let _ = BUILD.set(*build);
}

/// The build [`set_build`] was told, else zeros.
pub(crate) fn build() -> [u8; 8] {
    BUILD.get().copied().unwrap_or_default()
}

/// Whether the co-op HUD shows: in a lobby (the drawer then shows it only
/// while it is closed). One atomic load when not in a lobby.
pub(crate) fn hud_shown() -> bool {
    rv_coop::connected() && super::enabled()
}

// ----------------------------------------------------------------------------
// The chat line
// ----------------------------------------------------------------------------

/// The chat line is open.
static CHAT: AtomicBool = AtomicBool::new(false);
/// The character the key that opened the chat line types is not to land in
/// it: the next `WM_CHAR` goes, unless another key comes first.
static SKIP_CHAR: AtomicBool = AtomicBool::new(false);

/// Whether the chat line is open (and has the keyboard). It closes by
/// itself when the lobby is gone.
pub(crate) fn chat_open() -> bool {
    if !CHAT.load(Relaxed) {
        return false;
    }
    if !rv_coop::connected() {
        close_chat();
        return false;
    }
    true
}

/// When the co-op HUD was last drawn: milliseconds since [`epoch`], plus one
/// (0: never).
static HUD_DRAWN: AtomicU64 = AtomicU64::new(0);

/// The clock [`HUD_DRAWN`] counts from.
fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// The HUD went to the screen this frame (`super::panel::draw`).
pub(crate) fn hud_drawn() {
    let ms = u64::try_from(epoch().elapsed().as_millis()).unwrap_or(u64::MAX - 1);
    HUD_DRAWN.store(ms + 1, Relaxed);
}

/// The HUD counts as drawing if a frame drew it this long ago or less.
const HUD_FRESH_MS: u64 = 500;

/// Whether a HUD last drawn at `drawn` (as [`HUD_DRAWN`] keeps it) is still
/// on screen at `now` (milliseconds since [`epoch`]).
fn hud_fresh(drawn: u64, now: u64) -> bool {
    drawn != 0 && now.saturating_add(1).saturating_sub(drawn) <= HUD_FRESH_MS
}

/// Whether the HUD (and so the chat line) is being drawn now.
fn hud_drawing() -> bool {
    let now = u64::try_from(epoch().elapsed().as_millis()).unwrap_or(u64::MAX - 1);
    hud_fresh(HUD_DRAWN.load(Relaxed), now)
}

/// Whether the chat line may open, by what stands: the overlay on and able
/// to draw, in a lobby, neither our drawer nor larp's settings menu (F10)
/// open, and the HUD (which draws the line) on the screen.
fn may_open_chat(
    enabled: bool,
    broken: bool,
    connected: bool,
    menu: bool,
    larp_menu: bool,
    drawing: bool,
) -> bool {
    enabled && !broken && connected && !menu && !larp_menu && drawing
}

/// Opens the chat line if we are in a lobby, nothing else (our drawer,
/// larp's F10 menu) has the keys and the HUD is on the screen; false if it
/// did not open (the key is then the title's or larp's menu's).
pub(crate) fn open_chat() -> bool {
    if !may_open_chat(
        super::enabled(),
        super::drawer_is_broken(),
        rv_coop::connected(),
        super::menu_open(),
        super::larp_menu_open(),
        hud_drawing(),
    ) {
        return false;
    }
    if !CHAT.swap(true, Relaxed) {
        super::input::menu_changed(true);
    }
    SKIP_CHAR.store(true, Relaxed);
    true
}

/// Closes the chat line, if open.
pub(crate) fn close_chat() {
    SKIP_CHAR.store(false, Relaxed);
    if CHAT.swap(false, Relaxed) {
        super::input::menu_changed(false);
    }
}

/// A key went down: a character after it is its own.
pub(crate) fn key_went_down() {
    SKIP_CHAR.store(false, Relaxed);
}

/// Whether this typed character is the one of the key that opened the chat
/// line (then dropped).
pub(crate) fn take_skipped_char() -> bool {
    SKIP_CHAR.swap(false, Relaxed)
}

// ----------------------------------------------------------------------------
// The camera
// ----------------------------------------------------------------------------

/// The title's camera in the world, as the upscaler dispatch had it: its
/// axes (unit length), its position, its vertical field of view in radians,
/// its aspect (width over height) and its near plane.
///
/// The camera's record is taken to be in plain world metres, as friends'
/// poses are (the entities' sector-packed positions unpacked): the HUD
/// checks it by hiding the tags while the camera is far from our own pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shot {
    pub(crate) right: [f32; 3],
    pub(crate) up: [f32; 3],
    pub(crate) forward: [f32; 3],
    pub(crate) at: [f32; 3],
    pub(crate) fov: f32,
    pub(crate) aspect: f32,
    pub(crate) near: f32,
}

/// The last camera and when it came.
static CAMERA: Mutex<Option<(Shot, Instant)>> = Mutex::new(None);

/// A camera older than this is not used (a menu, a load or a cutscene
/// without the upscaler's dispatch).
const FRESH: Duration = Duration::from_millis(250);

/// The upscaler dispatch's camera, checked (`crate::dlssfg`): kept for the
/// name tags. Called on the thread that records the dispatch, only while in
/// a lobby.
pub(crate) fn camera_seen(shot: Shot) {
    *CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = Some((shot, Instant::now()));
}

/// The last camera if it is fresh.
pub(crate) fn camera() -> Option<Shot> {
    let held = *CAMERA.lock().unwrap_or_else(|e| e.into_inner());
    held.filter(|(_, at)| at.elapsed() <= FRESH)
        .map(|(shot, _)| shot)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where world point `pos` shows on a screen `size` large (any unit; egui
/// points for the HUD) seen by `shot`, from its top left; `None` behind the
/// camera, nearer than its near plane, or off the screen.
pub(crate) fn project(shot: &Shot, pos: [f32; 3], size: [f32; 2]) -> Option<[f32; 2]> {
    let d = sub(pos, shot.at);
    let depth = dot(d, shot.forward);
    if depth.is_nan() || depth <= shot.near.max(0.01) {
        return None;
    }
    let half = (shot.fov * 0.5).tan();
    if half.is_nan() || half <= 0.0 || shot.aspect.is_nan() || shot.aspect <= 0.0 {
        return None;
    }
    let x = dot(d, shot.right) / (depth * half * shot.aspect);
    let y = dot(d, shot.up) / (depth * half);
    if x.is_nan() || y.is_nan() || x.abs() > 1.0 || y.abs() > 1.0 {
        return None;
    }
    Some([(x + 1.0) * 0.5 * size[0], (1.0 - y) * 0.5 * size[1]])
}

/// Where world point `pos` (metres) shows on a screen `size` points large,
/// from its top left, by the last fresh camera; `None` without one, behind
/// it or off the screen.
pub(crate) fn world_to_screen(pos: [f32; 3], size: [f32; 2]) -> Option<(f32, f32)> {
    project(&camera()?, pos, size).map(|[x, y]| (x, y))
}

// ----------------------------------------------------------------------------
// The radar
// ----------------------------------------------------------------------------

/// Where someone at `them` shows on a north-up radar `radius` points across
/// (centre to edge) centred on us at `me`, covering `range` metres: the
/// offset from its centre in points (+x east, to the right; +y south, down),
/// and whether they are past its edge (then pinned to it). World +X is east
/// and +Y north; height does not count.
pub(crate) fn radar_offset(
    me: [f32; 3],
    them: [f32; 3],
    range: f32,
    radius: f32,
) -> ([f32; 2], bool) {
    let (dx, dy) = (them[0] - me[0], them[1] - me[1]);
    let dist = (dx * dx + dy * dy).sqrt();
    if dist.is_nan() || dist <= 1e-3 || range.is_nan() || range <= 0.0 {
        return ([0.0, 0.0], false);
    }
    let outside = dist > range;
    let scale = if outside {
        radius / dist
    } else {
        radius / range
    };
    ([dx * scale, -dy * scale], outside)
}

/// The radar's arrow for a forward vector: its direction on the radar
/// (+x right, +y down), or north for one that points straight up or down.
pub(crate) fn radar_heading(fwd: [f32; 3]) -> [f32; 2] {
    let len = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt();
    if len.is_nan() || len <= 1e-3 {
        return [0.0, -1.0];
    }
    [fwd[0] / len, -fwd[1] / len]
}

/// How much of a chat line `age` seconds old the HUD shows (1 whole, 0
/// gone): whole for 7 seconds, then fading out by 10.
pub(crate) fn chat_alpha(age: f32) -> f32 {
    const HOLD: f32 = 7.0;
    const GONE: f32 = 10.0;
    ((GONE - age) / (GONE - HOLD)).clamp(0.0, 1.0)
}

/// The distance in metres between two world points.
pub(crate) fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera at the origin looking north (+Y), up +Z, 90 degrees tall,
    /// square.
    fn north() -> Shot {
        Shot {
            right: [1.0, 0.0, 0.0],
            up: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            at: [0.0, 0.0, 0.0],
            fov: std::f32::consts::FRAC_PI_2,
            aspect: 1.0,
            near: 0.1,
        }
    }

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3
    }

    #[test]
    fn a_point_ahead_shows_in_the_middle() {
        let p = project(&north(), [0.0, 10.0, 0.0], [200.0, 100.0]).unwrap();
        assert!(close(p, [100.0, 50.0]), "{p:?}");
    }

    #[test]
    fn right_and_up_land_right_and_up() {
        // 45 degrees half-angle: at 10 m ahead the edges are 10 m out.
        let p = project(&north(), [5.0, 10.0, 5.0], [200.0, 100.0]).unwrap();
        assert!(close(p, [150.0, 25.0]), "{p:?}");
        let p = project(&north(), [-10.0, 10.0, -10.0], [200.0, 100.0]).unwrap();
        assert!(close(p, [0.0, 100.0]), "{p:?}");
    }

    #[test]
    fn the_aspect_widens_the_view() {
        let shot = Shot {
            aspect: 2.0,
            ..north()
        };
        // 20 m out of a 40 m wide view at 10 m: three quarters across.
        let p = project(&shot, [10.0, 10.0, 0.0], [400.0, 100.0]).unwrap();
        assert!(close(p, [300.0, 50.0]), "{p:?}");
    }

    #[test]
    fn behind_near_or_outside_is_not_shown() {
        assert_eq!(project(&north(), [0.0, -10.0, 0.0], [100.0, 100.0]), None);
        assert_eq!(project(&north(), [0.0, 0.05, 0.0], [100.0, 100.0]), None);
        assert_eq!(project(&north(), [30.0, 10.0, 0.0], [100.0, 100.0]), None);
        assert_eq!(
            project(&north(), [f32::NAN, 10.0, 0.0], [100.0, 100.0]),
            None
        );
    }

    #[test]
    fn the_camera_position_counts() {
        let shot = Shot {
            at: [1000.0, -2000.0, 30.0],
            ..north()
        };
        let p = project(&shot, [1000.0, -1990.0, 30.0], [100.0, 100.0]).unwrap();
        assert!(close(p, [50.0, 50.0]), "{p:?}");
    }

    #[test]
    fn radar_is_north_up() {
        let me = [100.0, 100.0, 5.0];
        // 250 m east on a 500 m, 50 point radar: half way to the right.
        let (p, out) = radar_offset(me, [350.0, 100.0, 90.0], 500.0, 50.0);
        assert!(close(p, [25.0, 0.0]) && !out, "{p:?}");
        // North is up the screen.
        let (p, _) = radar_offset(me, [100.0, 600.0, 0.0], 500.0, 50.0);
        assert!(close(p, [0.0, -50.0]), "{p:?}");
    }

    #[test]
    fn radar_pins_the_far_to_its_edge() {
        let (p, out) = radar_offset([0.0; 3], [-3000.0, -4000.0, 0.0], 500.0, 50.0);
        assert!(out);
        assert!(close(p, [-30.0, 40.0]), "{p:?}");
        let (p, out) = radar_offset([0.0; 3], [0.0; 3], 500.0, 50.0);
        assert!(close(p, [0.0, 0.0]) && !out);
    }

    #[test]
    fn chat_lines_fade_after_seven_seconds() {
        assert_eq!(chat_alpha(0.0), 1.0);
        assert_eq!(chat_alpha(7.0), 1.0);
        assert!((chat_alpha(8.5) - 0.5).abs() < 1e-4);
        assert_eq!(chat_alpha(10.0), 0.0);
        assert_eq!(chat_alpha(60.0), 0.0);
    }

    #[test]
    fn chat_does_not_open_without_a_drawn_hud_or_over_a_menu() {
        // All clear: it opens.
        assert!(may_open_chat(true, false, true, false, false, true));
        // The painter failed: nothing would show it.
        assert!(!may_open_chat(true, true, true, false, false, true));
        // The HUD is not on the screen (no presents, a failed frame).
        assert!(!may_open_chat(true, false, true, false, false, false));
        // larp's F10 menu has the keys (T may be a key to bind).
        assert!(!may_open_chat(true, false, true, false, true, true));
        // Our drawer is open, or not in a lobby, or the overlay is off.
        assert!(!may_open_chat(true, false, true, true, false, true));
        assert!(!may_open_chat(true, false, false, false, false, true));
        assert!(!may_open_chat(false, false, true, false, false, true));
    }

    #[test]
    fn the_hud_counts_as_drawing_only_briefly() {
        assert!(!hud_fresh(0, 0), "never drawn");
        assert!(!hud_fresh(0, 10_000), "never drawn");
        // Drawn at 1000 ms (kept as 1001).
        assert!(hud_fresh(1001, 1000));
        assert!(hud_fresh(1001, 1000 + HUD_FRESH_MS));
        assert!(!hud_fresh(1001, 1001 + HUD_FRESH_MS));
    }

    #[test]
    fn a_broken_painter_shuts_the_chat_line() {
        // The flag is for the whole process: put it back however this ends,
        // so later tests can still open the drawer.
        struct Mend;
        impl Drop for Mend {
            fn drop(&mut self) {
                crate::rv::BROKEN.store(false, Relaxed);
            }
        }
        let _mend = Mend;
        CHAT.store(true, Relaxed);
        crate::rv::drawer_broken();
        assert!(!CHAT.load(Relaxed));
        assert!(crate::rv::drawer_is_broken());
    }

    #[test]
    fn radar_heading_follows_forward() {
        assert!(close(radar_heading([0.0, 1.0, 0.0]), [0.0, -1.0]));
        assert!(close(radar_heading([2.0, 0.0, 0.3]), [1.0, 0.0]));
        assert!(close(radar_heading([0.0, 0.0, 1.0]), [0.0, -1.0]));
    }
}
