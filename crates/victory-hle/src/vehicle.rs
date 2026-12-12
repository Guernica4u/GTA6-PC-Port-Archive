//! Two opt-in vehicle controls for the keyboard and mouse, title build
//! 1.0.2.1 only (image offsets; the build's BLAKE3 hash and the five bytes of
//! the one call hooked are checked). Both are off by default: the title then
//! behaves exactly as without them, and nothing of it is read.
//!
//! - Keyboard driving (`VICTORY_KEYBOARD_DRIVING=1`): in the driver's seat of
//!   a car, boat or bike (not an aircraft), the move up / down keys (W / S)
//!   become the right / left triggers (gas / brake), Shift / Ctrl the left
//!   stick's up / down (lean), and the mouse's left / right buttons the
//!   right / left shoulders. `seated` applies it to the stand-in pad,
//!   [`seat`] reads where the player sits from the title's entity / component
//!   state.
//! - No vehicle camera auto-center (`VICTORY_VEHICLE_AUTO_CENTER=0`): the
//!   call at `image + 0x007c_5ee1` to the follow camera's auto-center update
//!   (`+0x00b6_9900`) is redirected through a stub of ours. While the player
//!   sits in a vehicle, the heading and pitch the update follows are kept and
//!   its springs left at rest, so the camera stays where the player left it.
//!
//! Ported from gamingwithhomie/larp vehicle.rs (GPL-3.0-or-later), from
//! Darner (TrustNo1).
//!
//! Why a stub of our own rather than the loader's `callhook` entry hook: that
//! hook replaces a function's *first* bytes and takes that function's return,
//! which fits the update's entry, not this one call. The update is called
//! from elsewhere too, and the bytes of its entry are not the ones this port
//! knows. So the five bytes at the call site (checked to be `call update`)
//! become `call stub`; the stub saves the volatile registers and xmm0-5, runs
//! `ac_entered` with them, restores them, points the update's return at the
//! loader's after stub and jumps to the update. The after stub lands in
//! `ac_returned`, which puts the heading / pitch back and returns to the
//! instruction after the call, exactly as the call would have.
//!
//! `VICTORY_VEHICLE_AUTO_CENTER=auto` is the GTA V PC feel: after mouse
//! motion the camera is held where the player left it for 1.5 s, then the
//! title's own auto-center brings it back behind the vehicle (its springs are
//! left at rest at the held heading, so the return is smooth). The KB+M
//! layer's capture is what knows when the mouse last moved: `mouse_pad` calls
//! [`note_mouse_motion`], one function call beside the pad call it already
//! makes.

#[cfg(windows)]
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::modules::gameinput::{A, KeyState, LEFT_SHOULDER, LEFT_STICK, PadState, RIGHT_SHOULDER};
use victory_core::bindings::Action;

/// BLAKE3 of build 1.0.2.1's original executable: the same value the adjacent
/// hooks and `run.rs`'s `SUPPORTED` accept.
#[cfg(windows)]
const SUPPORTED_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

// Title globals, image offsets from the preferred base `0x1_4000_0000`.
const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;

/// The follow camera's call to its auto-center update
/// (`0x1407c5ee1: call 0x140b69900`), and the update itself.
#[cfg(any(windows, test))]
const AUTO_CENTER_CALL_SITE: usize = 0x007c_5ee1;
#[cfg(any(windows, test))]
const AUTO_CENTER_UPDATE: usize = 0x00b6_9900;

const ENTITY_TYPE_VEHICLE: u8 = 2;
const ENTITY_TYPE_PED: u8 = 3;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;
/// The vehicle's model info (`[veh + 0x20]`): `(u8 [+0x99] & 7) == 5` is a
/// vehicle's; `u32 [+0x1dc]` its type (1 plane, 5 helicopter, 6 blimp).
const MODEL_TYPE_MASK: u8 = 0x07;
const MODEL_TYPE_VEHICLE: u8 = 5;
const VEH_MODEL_TYPE_OFF: u64 = 0x1dc;
const VEH_TYPE_AIRCRAFT_MASK: u32 = 0x62;
/// The peds' component table: stride (u32), map (*u16), pools.
const PED_COMP_STRIDE: usize = 0x0abb_eecc;
const PED_COMP_MAP: usize = 0x0abb_eed8;
const PED_COMP_POOLS: usize = 0x0abb_eee8;
const PED_COMP_VEH_ALT: usize = 0x46;
const PED_COMP_VEHICLE: usize = 0x47;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
/// The ped pool, and the entity pools' ped entry.
const PED_POOL: usize = 0x0abb_6918;
const ENTITY_POOL_PED: usize = 0x0abb_e7d8;
/// The per-entity-type component registry; `+0x77` the seat component's slot.
const GLOBAL_COMP_REGISTRY: usize = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: usize = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: usize = 0x77;

/// The image, once it is known to be build 1.0.2.1 and a feature is on
/// (0: nothing installed, and nothing of the title is read).
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Returns the verified build-1.0.2.1 title image base (or `0` if not attached).
#[cfg(windows)]
pub(crate) fn image_base() -> usize {
    BASE.load(Ordering::Acquire)
}
/// `VICTORY_KEYBOARD_DRIVING=1` and the build is the one the offsets are for.
static KEYBOARD_DRIVING: AtomicBool = AtomicBool::new(false);
/// What `VICTORY_VEHICLE_AUTO_CENTER` asks of the title's auto-center:
/// `Off` (unset or `1`: the title's own), `Always` (`0`: held free), or `Auto`
/// (free for [`AUTO_CENTER_IDLE`] after mouse motion, then the title centers
/// again).
#[cfg(windows)]
static AUTO_CENTER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// When the mouse last moved, µs since [`START`] (0: never).
static LAST_MOTION_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// How long `auto` keeps the camera free after the last mouse motion
/// (upstream's `AUTO_CENTER_IDLE_DELAY_US`).
const AUTO_CENTER_IDLE: std::time::Duration = std::time::Duration::from_millis(1_500);

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

fn ptr_ok_u16(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 1) == 0
}

// ---------------------------------------------------------------------------
// Switches (pure, so the unit tests need no title).
// ---------------------------------------------------------------------------

/// Whether a boolean switch value is on: `1`, `true`, `yes` or `on`, in any
/// case and with surrounding whitespace, the spellings `gameinput`'s flags
/// take. Nothing set, or anything else: off.
fn switch_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// What `VICTORY_VEHICLE_AUTO_CENTER` asks of the title's auto-center.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoCenter {
    /// Unset or `1`: the title's own auto-center, as before.
    Off,
    /// `0`: the camera is held where the player left it, in every vehicle seat.
    Always,
    /// `auto`: held after mouse motion, then the title centers again.
    Auto,
}

impl AutoCenter {
    /// Whether the auto-center update is bypassed now, given how long ago the
    /// mouse last moved (`None`: never, or the KB+M layer is off).
    fn bypass(self, since_motion: Option<std::time::Duration>) -> bool {
        match self {
            Self::Off => false,
            Self::Always => true,
            Self::Auto => since_motion.is_some_and(|age| age < AUTO_CENTER_IDLE),
        }
    }
}

/// [`AutoCenter`] from the switch's text: `0`/`false`/`no`/`off` hold the
/// camera free always, `auto` after mouse motion, anything else (unset, `1`,
/// `true`, `yes`, `on`) the title's own. Pure, so the tests need no title.
fn auto_center_mode(value: Option<&str>) -> AutoCenter {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "false" | "no" | "off") => AutoCenter::Always,
        Some("auto") => AutoCenter::Auto,
        _ => AutoCenter::Off,
    }
}

/// Whether the title executable is the build whose offsets these are.
#[cfg(windows)]
fn build_supported(hash: &str) -> bool {
    hash.eq_ignore_ascii_case(SUPPORTED_BUILD)
}

/// Keyboard driving is on, the build matched, and a driver's seat is read.
pub fn keyboard_driving() -> bool {
    KEYBOARD_DRIVING.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Where the player sits (pure decision over the raw fields; `seat` reads them).
// ---------------------------------------------------------------------------

/// Where the local player sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    /// On foot, out of play, or no player.
    #[default]
    None,
    /// The driver's seat of a car, boat or bike.
    Driver,
    /// The pilot's seat of an aircraft (keyboard driving leaves it alone).
    AircraftPilot,
    /// A vehicle, but not the driver's seat.
    Passenger,
}

/// The raw fields the seat decision is made from, read by [`seat`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SeatFacts {
    /// A local player exists and is a ped.
    ped: bool,
    /// The ped's vehicle component names a vehicle entity.
    in_vehicle: bool,
    /// The driver seat of that vehicle holds the local player.
    driver: bool,
    /// The vehicle's model type is an aircraft (plane, helicopter, blimp).
    aircraft: bool,
}

/// The seat those fields describe. Pure: the tests feed it the fields.
fn seat_from(facts: SeatFacts) -> Seat {
    if !facts.ped || !facts.in_vehicle {
        return Seat::None;
    }
    if !facts.driver {
        return Seat::Passenger;
    }
    if facts.aircraft {
        return Seat::AircraftPilot;
    }
    Seat::Driver
}

#[cfg(windows)]
mod seat_read {
    use super::*;
    use crate::modules::gameinput::mousehook::{read_u8, read_u16, read_u32, read_u64};

    pub(super) fn seat_facts(base: usize) -> Option<SeatFacts> {
        for offset in [UI_FRONTEND_ACTIVE, USER_PAUSE, MENU_PAUSE, SYS_PAUSE] {
            if read_u8(base + offset)? != 0 {
                return Some(SeatFacts::default());
            }
        }
        let player = read_u64(base + LOCAL_PLAYER)?;
        if player == 0 {
            return Some(SeatFacts::default());
        }
        if !ptr_ok(player) || read_u8(player as usize + 0x30)? != ENTITY_TYPE_PED {
            return None;
        }
        let handle = read_u32(player as usize + 0x9c)?;
        let Some(veh) = vehicle_ped_is_in(base, handle)? else {
            return Some(SeatFacts { ped: true, ..SeatFacts::default() });
        };
        let driver = is_driver_of(base, veh, player)?;
        Some(SeatFacts {
            ped: true,
            in_vehicle: true,
            driver,
            aircraft: driver && is_aircraft(veh)?,
        })
    }

    /// The outer option is the read result. An empty slot is a successful
    /// read and lets the caller check the alternate component.
    fn ecs_slot_ptr(ent_idx: usize, stride: usize, map: u64, pools: u64, comp_id: usize) -> Option<Option<u64>> {
        if ent_idx == INVALID_HANDLE_IDX as usize
            || !(1..=512).contains(&stride)
            || comp_id >= stride
            || !ptr_ok_u16(map)
            || !ptr_ok(pools)
        {
            return None;
        }
        let slot = read_u16(map as usize + (ent_idx * stride + comp_id) * 2)?;
        if slot == 0xffff {
            return Some(None);
        }
        let pool = pools as usize + comp_id * 16;
        let pool_base = read_u64(pool)?;
        let elem_size = read_u64(pool + 8)?;
        if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
            return None;
        }
        let comp = pool_base.checked_add(u64::from(slot).checked_mul(elem_size)?)?;
        ptr_ok(comp).then_some(Some(comp))
    }

    fn vehicle_ped_is_in(base: usize, handle: u32) -> Option<Option<u64>> {
        if (handle & 0x003e_0000) != 0x0006_0000 {
            return None;
        }
        let idx = (handle & INVALID_HANDLE_IDX) as usize;
        let stride = read_u32(base + PED_COMP_STRIDE)? as usize;
        let map = read_u64(base + PED_COMP_MAP)?;
        let pools = read_u64(base + PED_COMP_POOLS)?;
        if let Some(comp) = ecs_slot_ptr(idx, stride, map, pools, PED_COMP_VEHICLE)?
            && read_u32(comp as usize + 0x10)? & PED_IN_VEHICLE_BIT != 0
        {
            return checked_vehicle(read_u64(comp as usize + 0x898)?).map(Some);
        }
        if let Some(comp) = ecs_slot_ptr(idx, stride, map, pools, PED_COMP_VEH_ALT)?
            && read_u8(comp as usize + 0xdb2)? & 1 != 0
        {
            return checked_vehicle(read_u64(comp as usize + 0xda0)?).map(Some);
        }
        Some(None)
    }

    fn checked_vehicle(veh: u64) -> Option<u64> {
        (ptr_ok(veh) && read_u8(veh as usize + 0x30)? == ENTITY_TYPE_VEHICLE).then_some(veh)
    }

    fn ped_from_pool_ref(base: usize, ped_ref: u32) -> Option<u64> {
        let idx = ped_ref & INVALID_HANDLE_IDX;
        let mut pool = read_u64(base + PED_POOL)?;
        if !ptr_ok(pool) {
            pool = read_u64(base + ENTITY_POOL_PED)?;
        }
        if !ptr_ok(pool) {
            return None;
        }
        let pool = pool as usize;
        let storage = read_u64(pool)?;
        let elem_size = u64::from(read_u32(pool + 0x08)?);
        let flags_ptr = read_u64(pool + 0x28)?;
        let occ_mask = read_u32(pool + 0x30)?;
        if !ptr_ok(storage) || !ptr_ok(flags_ptr) || occ_mask == 0 || !(1..=0x4_0000).contains(&elem_size) {
            return None;
        }
        let flag = read_u32(flags_ptr as usize + idx as usize * 4)?;
        if (flag & occ_mask) != occ_mask || (flag & 0x07fe_0000) != (ped_ref & 0xfffe_0000) {
            return None;
        }
        let ped = storage.checked_add(u64::from(idx).checked_mul(elem_size)?)?;
        (ptr_ok(ped) && read_u8(ped as usize + 0x30)? == ENTITY_TYPE_PED).then_some(ped)
    }

    fn is_driver_of(base: usize, veh: u64, player: u64) -> Option<bool> {
        let handle = read_u32(veh as usize + 0x9c)?;
        if (handle & 0x003e_0000) != 0x0004_0000 {
            return None;
        }
        let idx = (handle & INVALID_HANDLE_IDX) as usize;
        let ty = ((handle >> 17) & 0x1f) as usize;
        let reg = base + GLOBAL_COMP_REGISTRY + ty * GLOBAL_COMP_REG_STRIDE;
        let stride = read_u32(reg + 0x14)? as usize;
        let comp_slot = read_u8(reg + VEH_SEAT_COMP_SLOT_OFF)? as usize;
        let map = read_u64(reg + 0x20)?;
        let pools = read_u64(reg + 0x30)?;
        let seat_comp = ecs_slot_ptr(idx, stride, map, pools, comp_slot)??;
        let seat_mgr = seat_comp as usize + 0x40;
        let driver_seat = read_u8(seat_mgr)? as usize;
        if driver_seat > 0x0f {
            return None;
        }
        let ped_ref = read_u32(seat_mgr + 0x44 + driver_seat * 4)?;
        if ped_ref & INVALID_HANDLE_IDX == INVALID_HANDLE_IDX {
            return Some(false);
        }
        Some(ped_from_pool_ref(base, ped_ref)? == player)
    }

    fn is_aircraft(veh: u64) -> Option<bool> {
        let model_info = read_u64((veh & !0x0f) as usize + 0x20)?;
        if !ptr_ok(model_info)
            || read_u8(model_info as usize + 0x99)? & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE
        {
            return None;
        }
        let veh_type = read_u32(model_info as usize + VEH_MODEL_TYPE_OFF as usize)?;
        Some(veh_type <= 6 && (VEH_TYPE_AIRCRAFT_MASK >> veh_type) & 1 != 0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // The last aligned address in the supported x64 user range cannot
        // supply an eight-byte field.
        const UNREADABLE: u64 = 0x7fff_ffff_fffc;

        #[test]
        fn empty_component_is_distinct_from_an_unreadable_pool() {
            let map = [0xffff_u16, 0];
            let map = map.as_ptr() as u64;
            assert_eq!(ecs_slot_ptr(0, 1, map, UNREADABLE, 0), Some(None));
            assert_eq!(ecs_slot_ptr(1, 1, map, UNREADABLE, 0), None);
        }

        #[test]
        fn failed_model_reads_do_not_classify_as_a_road_vehicle() {
            let classify = |model: u64| {
                let veh = [0, 0, u128::from(model), 0];
                is_aircraft(veh.as_ptr() as u64)
            };
            assert_eq!(classify(0), None);
            assert_eq!(classify(UNREADABLE), None);

            let mut model = [0_u32; 128];
            model[0x99 / 4] = u32::from(MODEL_TYPE_VEHICLE) << 8;
            assert_eq!(classify(model.as_ptr() as u64), Some(false));
            model[VEH_MODEL_TYPE_OFF as usize / 4] = 5;
            assert_eq!(classify(model.as_ptr() as u64), Some(true));
        }
    }
}

/// Where the local player sits: [`Seat::None`] on foot, out of play, or when
/// neither feature is on (nothing of the title is read then).
pub fn seat() -> Seat {
    #[cfg(not(windows))]
    return Seat::None;

    #[cfg(windows)]
    current_seat()
}

#[cfg(windows)]
fn current_seat() -> Seat {
    static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let base = BASE.load(Ordering::Acquire);
    let seat = if base == 0 {
        Seat::None
    } else {
        seat_read::seat_facts(base).map_or(Seat::None, seat_from)
    };
    let code = seat as u8;
    if LAST.swap(code, Ordering::Relaxed) != code {
        tracing::debug!(?seat, "vehicle controls: seat changed");
    }
    seat
}

// ---------------------------------------------------------------------------
// Keyboard driving: the stand-in pad at the wheel.
// ---------------------------------------------------------------------------

/// Whether the keyboard-driving overrides apply: keyboard driving is on, the
/// player is the driver, and no pause / shop menu has the controls. A radial
/// wheel or a cinematic vehicle camera leaves them on but special-cases what
/// they do.
fn driving_active(keyboard_driving: bool, seat: Seat, menu_or_shop_open: bool) -> bool {
    keyboard_driving && !menu_or_shop_open && seat == Seat::Driver
}

/// What the title shows that the keyboard-driving overrides must yield to:
/// `(the weapon / equipment / radio wheel, a pause or shop menu)`, read and
/// cached by the 8 ms input poll (`mousehook::refresh_hud_state_cache`, which
/// the direct-camera hook already walks). Without that hook (or off Windows)
/// nothing is read and the overrides keep their old behaviour.
fn hud_state() -> (bool, bool) {
    #[cfg(windows)]
    {
        crate::modules::gameinput::mousehook::hud_state_for_poll()
    }
    #[cfg(not(windows))]
    {
        (false, false)
    }
}

/// The stand-in pad while the player drives, else `pad` unchanged.
///
/// In the driver's seat of a car, boat or bike: the keys bound to Forward /
/// Back are the right / left triggers (gas / brake, added to whatever the pad
/// has), those bound to Sprint / Crouch the left stick's up / down (lean,
/// replacing gas / brake there), and the mouse's left / right buttons the
/// right / left shoulders instead of the triggers. The keys' on-foot
/// bindings (Sprint sprints, Crouch crouches) yield while they lean. With
/// `VICTORY_KEYBOARD_DRIVING` unset this is one atomic load, and no title
/// memory is read.
///
/// The overrides yield while a pause / shop menu is up (the menu's own
/// keyboard controls then work) and, at a radial wheel, the mouse's buttons
/// stay the triggers so the wheel's slot items cycle (`Tab + Q` sends `RB`,
/// `LMB` / `RMB` cycle `1/2`<->`2/2`), exactly as upstream #3173.
pub(crate) fn seated(pad: PadState, keys: &[KeyState], mouse: PadState) -> PadState {
    if !keyboard_driving() {
        return pad;
    }
    let seat = seat();
    let (wheel_open, menu_or_shop) = if seat == Seat::Driver {
        hud_state()
    } else {
        (false, false)
    };
    if !driving_active(true, seat, menu_or_shop) {
        return pad;
    }
    seated_overrides(pad, keys, mouse, wheel_open)
}

/// The overrides themselves (`seated`'s body, pure, so the precedence is
/// tested without the title). `wheel_open`: the radial wheel is up, which
/// keeps the mouse's buttons on the triggers and lets `W` / `S` add gas /
/// brake beside them; leaning still applies, as upstream #3173 has it.
fn seated_overrides(pad: PadState, keys: &[KeyState], mouse: PadState, wheel_open: bool) -> PadState {
    // The overrides are on (the driver's seat): gas / brake, lean, and the
    // mouse's shoulders. Nothing here runs in a pause / shop menu.
    let held = |vk: u8| keys.iter().any(|k| k.virtual_key == vk);
    let bindings = victory_core::bindings::current();
    let bound = |action| bindings.held(action, held);
    // The bindings name Sprint and Crouch apart from their sides; the GTA
    // bindings use the sides (`0xA0..=0xA3`), not the generic `0x10..=0x12`.
    // Exclude Enter (`0x0D`) from driving lean so Enter still confirms in
    // pause/phone/shop menus while seated in a vehicle.
    let shift = bindings.held(Action::Sprint, |vk| vk != 0x0D && held(vk));
    let ctrl = bound(Action::Crouch);
    let mut pad = pad;
    if shift {
        pad.buttons &= !A; // sprint yields to lean
    }
    if ctrl {
        pad.buttons &= !LEFT_STICK; // crouch / horn yields to lean
    }
    pad.left_y = f32::from(u8::from(shift)) - f32::from(u8::from(ctrl));
    let gas = f32::from(u8::from(bound(Action::Forward)));
    let brake = f32::from(u8::from(bound(Action::Back)));
    // While the radial wheel is up the mouse's left / right buttons stay
    // `RT` / `LT` (the wheel's slot item cycling) and `W` / `S` add gas /
    // brake beside them: the on-foot bindings navigate the wheel, not the
    // car (`Tab + Q` sends `RB`, `LMB` / `RMB` cycle `1/2`<->`2/2`).
    if wheel_open {
        pad.right_trigger = pad.right_trigger.max(gas);
        pad.left_trigger = pad.left_trigger.max(brake);
        return pad;
    }
    // At the wheel the mouse buttons that shoot and aim are the shoulders, so
    // they do not stay on the triggers.
    let shoot = mouse.right_trigger > 0.5;
    let aim = mouse.left_trigger > 0.5;
    pad.right_trigger = if shoot {
        gas
    } else {
        pad.right_trigger.max(gas)
    };
    pad.left_trigger = if aim {
        brake
    } else {
        pad.left_trigger.max(brake)
    };
    if shoot {
        pad.buttons |= RIGHT_SHOULDER;
    }
    if aim {
        pad.buttons |= LEFT_SHOULDER;
    }
    pad
}

// ---------------------------------------------------------------------------
// The auto-center call hook.
// ---------------------------------------------------------------------------

/// The five bytes of `call target` at `site`, if the displacement fits.
#[cfg(any(windows, test))]
fn call_to(site: usize, target: usize) -> Option<[u8; 5]> {
    let rel = i32::try_from(target as i64 - (site as i64 + 5)).ok()?;
    let [a, b, c, d] = rel.to_le_bytes();
    Some([0xe8, a, b, c, d])
}

/// Whether `found` are the five bytes of `call target` at `site`.
#[cfg(any(windows, test))]
fn is_call_to(found: &[u8], site: usize, target: usize) -> bool {
    call_to(site, target).is_some_and(|call| found == call)
}

#[cfg(windows)]
thread_local! {
    /// Auto-center calls under way on this thread:
    /// `(real return address, (auto center, heading, pitch) to hold)`.
    static AC_CALLS: RefCell<Vec<(u64, Option<(u64, f32, f32)>)>> = const { RefCell::new(Vec::new()) };
}

/// Records that the mouse moved now, for `VICTORY_VEHICLE_AUTO_CENTER=auto`:
/// the KB+M layer's capture calls this beside the pad it builds. One atomic
/// store; harmless when no hook is installed.
pub fn note_mouse_motion() {
    let start = *START.get_or_init(std::time::Instant::now);
    let us = start.elapsed().as_micros().min(u64::MAX as u128) as u64;
    LAST_MOTION_US.store(us, Ordering::Relaxed);
}

/// How long ago the mouse last moved, `None` when it never did.
fn since_last_motion() -> Option<std::time::Duration> {
    let last = LAST_MOTION_US.load(Ordering::Relaxed);
    if last == 0 {
        return None;
    }
    let start = *START.get_or_init(std::time::Instant::now);
    start.elapsed().checked_sub(std::time::Duration::from_micros(last))
}

#[cfg(windows)]
fn should_bypass_auto_center() -> bool {
    let mode = match AUTO_CENTER.load(Ordering::Relaxed) {
        1 => AutoCenter::Always,
        2 => AutoCenter::Auto,
        _ => AutoCenter::Off,
    };
    mode.bypass(since_last_motion())
}

/// The heading / pitch the auto-center at `ac` follows, when its update is to
/// be bypassed (flag 0, in a vehicle).
#[cfg(windows)]
fn auto_center_state(ac: u64, flag: u64) -> Option<(u64, f32, f32)> {
    if !should_bypass_auto_center() || (flag & 0xff) != 0 || !ptr_ok(ac) || seat() == Seat::None {
        return None;
    }
    // SAFETY: `ac + 0xd8` / `ac + 0xe0` hold pointers to the current heading
    // and pitch (the auto-center's layout in 1.0.2.1), each checked.
    let (h, p) = unsafe {
        let h_ptr = ((ac + 0xd8) as *const u64).read_unaligned();
        let p_ptr = ((ac + 0xe0) as *const u64).read_unaligned();
        if !ptr_ok(h_ptr) || !ptr_ok(p_ptr) {
            return None;
        }
        (
            (h_ptr as *const f32).read_unaligned(),
            (p_ptr as *const f32).read_unaligned(),
        )
    };
    (h.is_finite() && p.is_finite()).then_some((ac, h, p))
}

/// A damped spring (0x1c bytes) at rest at `val`.
///
/// # Safety
/// `spring` points into the live auto-center.
#[cfg(any(windows, test))]
unsafe fn reset_spring(spring: *mut u8, val: f32) {
    // SAFETY: the caller's.
    unsafe {
        spring.cast::<f32>().write_unaligned(val);
        spring.add(0x04).cast::<f32>().write_unaligned(0.0);
        spring.add(0x10).cast::<f32>().write_unaligned(val);
        spring.add(0x18).cast::<f32>().write_unaligned(1.0);
    }
}

/// The auto-center's outputs held at `(h, p)`, its springs at rest.
///
/// # Safety
/// `ac` is the live auto-center whose update just returned.
#[cfg(any(windows, test))]
unsafe fn hold(ac: u64, h: f32, p: f32) {
    let out = [h, p, 0.0f32, 0.0f32];
    // SAFETY: the caller's; the output pointer is checked before use.
    unsafe {
        let out_ptr = ((ac + 0xe8) as *const u64).read_unaligned();
        if ptr_ok(out_ptr) {
            (out_ptr as *mut [f32; 4]).write_unaligned(out);
        }
        let a = ac as *mut u8;
        a.add(0xf0).cast::<[f32; 4]>().write_unaligned(out);
        reset_spring(a.add(0x48), 0.0);
        reset_spring(a.add(0x64), 0.0);
        reset_spring(a.add(0x80), h);
        reset_spring(a.add(0x9c), p);
        a.add(0x178).cast::<f32>().write_unaligned(0.0);
    }
}

/// Runs before the auto-center update `(rcx = auto center, dl = flag)`:
/// records the heading / pitch to hold and the call's real return address.
/// The stub always sends the update's return to the after stub, so this runs
/// for every call and the after stub decides what to do.
///
/// # Safety
/// `callhook`'s saved volatile registers and stack return slot.
#[cfg(windows)]
unsafe extern "C" fn ac_entered(regs: *mut victory_loader::callhook::Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    let (ret, ac, flag) = (regs.ret, regs.rcx, regs.rdx);
    let state = std::panic::catch_unwind(|| auto_center_state(ac, flag))
        .ok()
        .flatten();
    AC_CALLS.with(|c| c.borrow_mut().push((ret, state)));
}

/// Runs after the auto-center update: puts the heading / pitch back and the
/// springs at rest, then returns to the instruction after the call.
///
/// # Safety
/// Called by `callhook`'s after stub with the update's `rax` and the writable
/// return-address slot.
#[cfg(windows)]
unsafe extern "C" fn ac_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, state)) = AC_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot on the stack.
    unsafe { *slot = ret };
    if let Some((ac, h, p)) = state {
        // The hook must never unwind into the title's stack.
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: `ac` was checked in `auto_center_state` for this call.
            unsafe { hold(ac, h, p) }
        });
    }
}

/// The stub the call site is redirected to: save flags, the volatile general
/// registers and xmm0-5, call `before` with the saved registers, restore
/// everything, point the call's return at `after` and jump to `target`.
///
/// Stack: the call to this stub pushed the return address, so `rsp` is
/// `8 mod 16` on entry, as at the original call. Eight 8-byte pushes and
/// `sub rsp, 0x88` (which leaves the Win64 shadow space at `rsp`) make `rsp`
/// 16-byte aligned before the call to `before`, and the eight pushes plus the
/// `0x88` bytes are undone before `jmp target`, so the update sees the same
/// `rsp`, arguments, flags and xmm registers as without the redirect.
#[cfg(windows)]
fn redirect_stub(before: usize, after: usize, target: usize) -> Vec<u8> {
    let mut c = vec![0x9c]; // pushfq
    c.extend([0x50, 0x51, 0x52]); // push rax, rcx, rdx
    c.extend([0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]); // push r8..r11
    c.extend([0x48, 0x81, 0xec, 0x88, 0, 0, 0]); // sub rsp, 0x88
    for x in 0..6u8 {
        // movdqu [rsp + 0x20 + 0x10 * x], xmmN
        c.extend([0xf3, 0x0f, 0x7f, 0x44 | x << 3, 0x24, 0x20 + 0x10 * x]);
    }
    c.extend([0x48, 0x8d, 0x8c, 0x24, 0x88, 0, 0, 0]); // lea rcx, [rsp + 0x88]
    c.extend([0x48, 0xb8]); // mov rax, before
    c.extend((before as u64).to_le_bytes());
    c.extend([0xff, 0xd0]); // call rax
    for x in 0..6u8 {
        // movdqu xmmN, [rsp + 0x20 + 0x10 * x]
        c.extend([0xf3, 0x0f, 0x6f, 0x44 | x << 3, 0x24, 0x20 + 0x10 * x]);
    }
    c.extend([0x48, 0x81, 0xc4, 0x88, 0, 0, 0]); // add rsp, 0x88
    c.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58]); // pop r11..r8
    c.extend([0x5a, 0x59, 0x58, 0x9d]); // pop rdx, rcx, rax, popfq
    c.extend([0x48, 0xb8]); // mov rax, after
    c.extend((after as u64).to_le_bytes());
    c.extend([0x48, 0x89, 0x04, 0x24]); // mov [rsp], rax
    c.extend([0xff, 0x25, 0, 0, 0, 0]); // jmp qword ptr [rip]
    c.extend((target as u64).to_le_bytes());
    c
}

/// Places the auto-center redirect: the call site's bytes are checked first,
/// so another build is left alone and its auto-center stays.
///
/// The stub's page comes from the loader's public `console_insn::near` (the
/// only public allocator for code within `rel32` reach of the title;
/// `victory_loader::tls::near` is crate-private).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
#[cfg(windows)]
unsafe fn install_auto_center(base: usize, size: usize) -> bool {
    let site = base + AUTO_CENTER_CALL_SITE;
    let target = base + AUTO_CENTER_UPDATE;
    if AUTO_CENTER_CALL_SITE + 5 > size {
        tracing::warn!("vehicle camera: the auto-center call lies outside the image");
        return false;
    }
    // SAFETY: inside the mapped image (checked above); nothing runs yet.
    let found = unsafe { std::slice::from_raw_parts(site as *const u8, 5) };
    if !is_call_to(found, site, target) {
        tracing::warn!(
            found = ?found,
            "vehicle camera: the auto-center call is not the expected one (another build?); the title's auto-center stays"
        );
        return false;
    }
    let after = match victory_loader::callhook::after_stub(ac_returned) {
        Ok(after) => after,
        Err(e) => {
            tracing::warn!(error = %e, "vehicle camera: no after stub, the title's auto-center stays");
            return false;
        }
    };
    let Some(page) = victory_loader::console_insn::near(site) else {
        tracing::warn!("vehicle camera: no room for code near the auto-center call");
        return false;
    };
    let code = redirect_stub(ac_entered as *const () as usize, after, target);
    let Some(call) = call_to(site, page) else {
        tracing::warn!("vehicle camera: the stub is out of reach of the call");
        return false;
    };
    // SAFETY: our own fresh page (writable), then the call's five bytes, which
    // were just compared; nothing runs yet.
    unsafe {
        if let Err(why) = victory_loader::constant_ring::write_code(page, &code) {
            tracing::warn!(why, "vehicle camera: the stub could not be written");
            return false;
        }
        if let Err(why) = victory_loader::constant_ring::write_code(site, &call) {
            tracing::warn!(why, "vehicle camera: the call could not be redirected");
            return false;
        }
    }
    tracing::info!(
        at = format_args!("{AUTO_CENTER_CALL_SITE:#x}"),
        "vehicle camera: the follow camera's auto-center is held off in vehicles (VICTORY_VEHICLE_AUTO_CENTER=0)"
    );
    true
}

/// Turns on what the environment asks for, if the image is build 1.0.2.1.
/// Neither switch set: nothing is installed and nothing of the title is read.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
#[cfg(windows)]
pub unsafe fn install_if_asked(base: usize, size: usize, hash: &str) {
    let driving = switch_on(std::env::var("VICTORY_KEYBOARD_DRIVING").ok().as_deref());
    let mode = auto_center_mode(std::env::var("VICTORY_VEHICLE_AUTO_CENTER").ok().as_deref());
    let held_off = mode != AutoCenter::Off;
    if !driving && !held_off {
        return;
    }
    if !build_supported(hash) {
        tracing::warn!(
            build = %hash,
            "vehicle controls: not for this build, keyboard driving and the auto-center switch stay off"
        );
        return;
    }
    BASE.store(base, Ordering::Release);
    if driving {
        KEYBOARD_DRIVING.store(true, Ordering::Relaxed);
        tracing::info!(
            "vehicle controls: keyboard driving on (W / S are gas / brake at the wheel)"
        );
    }
    if held_off {
        AUTO_CENTER.store(
            match mode {
                AutoCenter::Always => 1,
                AutoCenter::Auto => 2,
                AutoCenter::Off => 0,
            },
            Ordering::Release,
        );
        // SAFETY: the caller's promise.
        let hooked = unsafe { install_auto_center(base, size) };
        if hooked {
            tracing::info!(
                mode = ?mode,
                "vehicle controls: the camera is held where it is left{}",
                if mode == AutoCenter::Auto {
                    " for 1.5 s after mouse motion"
                } else {
                    " while in a vehicle"
                }
            );
        }
        if !hooked {
            AUTO_CENTER.store(0, Ordering::Release);
            if !driving {
                BASE.store(0, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switches_take_the_usual_spellings_and_default_off() {
        for on in ["1", "true", "TRUE", " yes ", "on", "On"] {
            assert!(switch_on(Some(on)), "{on:?} must be on");
        }
        for off in ["0", "false", "no", "off", "", "auto", "2"] {
            assert!(!switch_on(Some(off)), "{off:?} must be off");
        }
        assert!(!switch_on(None));

        for off in ["0", "false", "FALSE", " no ", "off", "Off"] {
            assert_eq!(auto_center_mode(Some(off)), AutoCenter::Always, "{off:?}");
        }
        // Unset, or anything else: the title's own auto-center; `auto`: the
        // idle-delay mode.
        for on in ["1", "true", "on", "", "2"] {
            assert_eq!(auto_center_mode(Some(on)), AutoCenter::Off, "{on:?}");
        }
        assert_eq!(auto_center_mode(Some("auto")), AutoCenter::Auto);
        assert_eq!(auto_center_mode(None), AutoCenter::Off);
    }

    /// `auto` holds the camera free only while the mouse moved within the last
    /// 1.5 s; `0` always holds it; unset never does.
    #[test]
    fn only_auto_lets_the_title_center_again_after_the_idle_delay() {
        use std::time::Duration;
        let age = |ms| Some(Duration::from_millis(ms));
        assert!(
            !AutoCenter::Off.bypass(age(10)),
            "the title's own auto-center is never bypassed"
        );
        assert!(AutoCenter::Always.bypass(None), "0 holds it with no motion");
        assert!(AutoCenter::Auto.bypass(age(0)));
        assert!(AutoCenter::Auto.bypass(age(1_499)));
        assert!(
            !AutoCenter::Auto.bypass(age(1_500)),
            "1.5 s after the mouse stops, the title centers again"
        );
        assert!(!AutoCenter::Auto.bypass(age(5_000)));
        assert!(
            !AutoCenter::Auto.bypass(None),
            "the mouse never moved: the title's own"
        );
    }

    #[test]
    fn with_the_switch_off_the_pad_is_unchanged() {
        // `KEYBOARD_DRIVING` is off unless `install_if_asked` turned it on for
        // the title's build; nothing in this test binary does.
        assert!(!keyboard_driving());
        let pad = PadState {
            buttons: A | LEFT_SHOULDER,
            left_trigger: 0.25,
            right_trigger: 0.5,
            left_x: 0.5,
            left_y: -1.0,
            ..PadState::default()
        };
        let keys = [
            KeyState {
                virtual_key: b'W',
                ..KeyState::default()
            },
            KeyState {
                virtual_key: 0xA0,
                ..KeyState::default()
            },
        ];
        let mouse = PadState {
            right_trigger: 1.0,
            ..PadState::default()
        };
        // No read of the title, no change to the pad: today's behaviour.
        assert_eq!(seated(pad, &keys, mouse), pad);
    }

    #[cfg(windows)]
    #[test]
    fn only_the_supported_build_is_accepted() {
        assert!(build_supported(SUPPORTED_BUILD));
        assert!(build_supported(&SUPPORTED_BUILD.to_ascii_uppercase()));
        // A hash that only shares the prefix is another build.
        assert!(!build_supported(&SUPPORTED_BUILD[..16]));
        assert!(!build_supported(
            "0000000000000000000000000000000000000000000000000000000000000000"
        ));
        assert!(!build_supported(""));
    }

    #[test]
    fn the_seat_decision_follows_the_raw_fields() {
        // No player, or a player that is not a ped: on foot.
        assert_eq!(seat_from(SeatFacts::default()), Seat::None);
        assert_eq!(
            seat_from(SeatFacts {
                ped: true,
                ..SeatFacts::default()
            }),
            Seat::None
        );
        // In a car, boat or bike, at the wheel.
        assert_eq!(
            seat_from(SeatFacts {
                ped: true,
                in_vehicle: true,
                driver: true,
                aircraft: false,
            }),
            Seat::Driver
        );
        // Piloting an aircraft: keyboard driving leaves it alone.
        assert_eq!(
            seat_from(SeatFacts {
                ped: true,
                in_vehicle: true,
                driver: true,
                aircraft: true,
            }),
            Seat::AircraftPilot
        );
        // A vehicle, but not the driver's seat.
        assert_eq!(
            seat_from(SeatFacts {
                ped: true,
                in_vehicle: true,
                driver: false,
                aircraft: false,
            }),
            Seat::Passenger
        );
        // The aircraft flag alone never makes a seat: the driver check comes
        // first, and without a vehicle there is no seat at all.
        assert_eq!(
            seat_from(SeatFacts {
                ped: true,
                in_vehicle: true,
                driver: false,
                aircraft: true,
            }),
            Seat::Passenger
        );
        assert_eq!(
            seat_from(SeatFacts {
                ped: true,
                in_vehicle: false,
                driver: true,
                aircraft: true,
            }),
            Seat::None
        );
    }

    #[test]
    fn the_call_site_must_be_the_auto_center_call() {
        let site = 0x1_4000_0000usize + AUTO_CENTER_CALL_SITE;
        let target = 0x1_4000_0000usize + AUTO_CENTER_UPDATE;
        let call = call_to(site, target).expect("the call is in rel32 reach");
        assert_eq!(call.len(), 5);
        assert_eq!(call[0], 0xe8);
        // The one call, whatever the image base.
        assert!(is_call_to(&call, site, target));
        assert!(is_call_to(&call, site + 0x1_0000, target + 0x1_0000));
        // A different target, one byte off, or another opcode: refused.
        assert!(!is_call_to(&call, site, target + 1));
        assert!(!is_call_to(&call, site, target - 0x1000));
        assert!(!is_call_to(&call, site + 4, target));
        let mut other_opcode = call;
        other_opcode[0] = 0xe9;
        assert!(!is_call_to(&other_opcode, site, target));
        // A short or long read is refused, never padded.
        assert!(!is_call_to(&call[..4], site, target));
        assert!(!is_call_to(&[call.as_slice(), &[0]].concat(), site, target));
        assert!(!is_call_to(&[], site, target));
    }

    #[test]
    fn holding_the_auto_center_resets_its_springs_at_the_kept_heading() {
        // The auto-center is a struct of 0x180 bytes with its output pointer at
        // +0xe8; the springs sit at +0x48, +0x64, +0x80 and +0x9c.
        let mut center = vec![0u64; 0x40];
        let mut out = vec![0u64; 2];
        let ac = center.as_mut_ptr() as usize;
        let out_ptr = out.as_mut_ptr() as usize;
        // SAFETY: both are our allocations, large enough for the offsets used.
        unsafe {
            ((ac + 0xe8) as *mut u64).write_unaligned(out_ptr as u64);
            hold(ac as u64, 1.5, -0.25);
        }
        // SAFETY: `out` is four f32 of our allocation.
        let held = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<f32>(), 4) };
        assert_eq!(held, [1.5, -0.25, 0.0, 0.0]);
        let val = |off: usize| {
            // SAFETY: inside our allocation, 4-byte aligned offsets.
            unsafe { *((ac as *const u8).add(off) as *const f32) }
        };
        // The outputs and the two zeroed springs.
        assert_eq!(val(0xf0), 1.5);
        assert_eq!(val(0xf4), -0.25);
        for spring in [0x48, 0x64] {
            assert_eq!(val(spring), 0.0);
            assert_eq!(val(spring + 4), 0.0);
            assert_eq!(val(spring + 0x10), 0.0);
            assert_eq!(val(spring + 0x18), 1.0);
        }
        // The heading and pitch springs rest at the kept values.
        assert_eq!(val(0x80), 1.5);
        assert_eq!(val(0x9c), -0.25);
        assert_eq!(val(0x178), 0.0);
    }

    #[test]
    fn the_redirect_stub_saves_around_the_call_and_returns_after_the_target() {
        // A structural read of the code: the saved block is the callhook
        // `Regs`, `before` is called with it, and the update is jumped to
        // with the after stub in its return slot.
        let before = 0x1122_3344_5566_7788usize;
        let after = 0x8877_6655_4433_2211usize;
        let target = 0x14_00b6_9900usize;
        let code = redirect_stub(before, after, target);
        assert_eq!(
            &code[..8],
            &[0x9c, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51][..]
        );
        assert!(
            code.windows(7)
                .any(|w| w == &[0x48, 0x8d, 0x8c, 0x24, 0x88, 0, 0][..])
        );
        // `mov rax, before ; call rax`.
        let at = code
            .windows(10)
            .position(|w| w[0] == 0x48 && w[1] == 0xb8 && w[2..] == before.to_le_bytes()[..])
            .expect("before's address");
        assert_eq!(&code[at + 10..at + 12], &[0xff, 0xd0][..]);
        // `mov rax, after ; mov [rsp], rax ; jmp [rip] ; target`.
        let at = code
            .windows(10)
            .position(|w| w[0] == 0x48 && w[1] == 0xb8 && w[2..] == after.to_le_bytes()[..])
            .expect("the after stub's address");
        assert_eq!(
            &code[at + 10..at + 20],
            &[0x48, 0x89, 0x04, 0x24, 0xff, 0x25, 0, 0, 0, 0][..]
        );
        assert_eq!(&code[at + 20..], &target.to_le_bytes()[..]);
        assert_eq!(code.len(), at + 28);
    }

    #[cfg(windows)]
    #[test]
    fn the_stub_runs_before_the_target_and_returns_to_the_caller() {
        use std::sync::Mutex;
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        static SEEN: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
        static RETURNS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        static AFTER: Mutex<Vec<u64>> = Mutex::new(Vec::new());

        unsafe extern "C" fn before(regs: *mut victory_loader::callhook::Regs) {
            // SAFETY: the stub's saved registers.
            let regs = unsafe { &mut *regs };
            SEEN.lock().unwrap().push((regs.rcx, regs.rdx));
            RETURNS.lock().unwrap().push(regs.ret);
        }
        unsafe extern "C" fn after(rax: u64, slot: *mut u64) {
            let ret = RETURNS.lock().unwrap().pop().expect("a taken return");
            AFTER.lock().unwrap().push(rax);
            // SAFETY: the after stub's slot on the stack.
            unsafe { *slot = ret };
        }
        unsafe extern "C" fn update(a: u64, b: u64) -> u64 {
            a * 10 + b
        }

        let page = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        } as usize;
        assert_ne!(page, 0);
        let stub = victory_loader::callhook::after_stub(after).expect("after stub");
        let code = redirect_stub(
            before as *const () as usize,
            stub,
            update as *const () as usize,
        );
        // SAFETY: our own fresh page.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
            FlushInstructionCache(GetCurrentProcess(), page as *const _, code.len());
        }
        // The stub is entered by a call, as the patched call site enters it.
        let call: unsafe extern "C" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(page) };
        assert_eq!(unsafe { call(4, 2) }, 42);
        assert_eq!(*SEEN.lock().unwrap(), [(4, 2)]);
        assert_eq!(*AFTER.lock().unwrap(), [42]);
        // SAFETY: our allocation.
        unsafe { VirtualFree(page as *mut _, 0, MEM_RELEASE) };
    }

    fn key(vk: u8) -> KeyState {
        KeyState {
            virtual_key: vk,
            ..KeyState::default()
        }
    }

    #[test]
    fn the_driving_overrides_yield_to_a_pause_or_shop_menu() {
        // Upstream #3173: sitting in a vehicle in the mechanic's shop (or the
        // pause menu) keeps the seat, but the keyboard drives the menu.
        assert!(driving_active(true, Seat::Driver, false));
        assert!(!driving_active(true, Seat::Driver, true), "a shop / pause menu has the controls");
        assert!(!driving_active(false, Seat::Driver, false), "keyboard driving off");
        assert!(!driving_active(true, Seat::None, false), "on foot");
        assert!(!driving_active(true, Seat::Passenger, false), "not the driver");
        assert!(!driving_active(false, Seat::None, true));
    }

    #[test]
    fn a_radial_wheel_keeps_the_mouse_on_its_triggers_and_the_lean_on_the_stick() {
        // Both mouse buttons held: without the wheel they become the
        // shoulders; with it they stay LT / RT for the wheel's slot items.
        // `seated` is handed the merged stand-in pad and the mouse pad, so
        // the mouse's triggers are already in `pad`.
        let buttons = RIGHT_SHOULDER | LEFT_SHOULDER;
        let pad = PadState {
            left_trigger: 1.0,
            right_trigger: 1.0,
            ..PadState::default()
        };
        let mouse = PadState {
            left_trigger: 1.0,
            right_trigger: 1.0,
            ..PadState::default()
        };
        let closed = seated_overrides(pad, &[], mouse, false);
        assert_ne!(closed.buttons & buttons, 0, "at the wheel the mouse is the shoulders");
        assert_eq!(closed.right_trigger, 0.0, "and no longer the trigger");
        assert_eq!(closed.left_trigger, 0.0);
        let open = seated_overrides(pad, &[], mouse, true);
        assert_eq!(open.buttons & buttons, 0, "the wheel keeps LMB / RMB on RT / LT");
        assert_eq!((open.left_trigger, open.right_trigger), (1.0, 1.0), "the wheel's cycling triggers stay");

        // W / S still add gas / brake beside the wheel's LT / RT, and Shift /
        // Ctrl still lean: the wheel only hands the buttons back.
        let keys = [key(b'W'), key(0xA0)];
        let open = seated_overrides(pad, &keys, mouse, true);
        assert_eq!(open.right_trigger, 1.0, "W adds gas on top of the held RT");
        assert_eq!(open.left_y, 1.0, "Shift still leans with the wheel open");
        assert_eq!(open.buttons & A, 0, "sprint yields to lean as before");
    }
}



