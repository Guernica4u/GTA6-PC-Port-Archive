//! Two opt-in vehicle controls for mouse and keyboard, build 1.0.2.1 only
//! (RVAs from the preferred base `0x140000000`; the image's BLAKE3 hash is
//! checked, and the bytes of the one call hooked). Both are off by default:
//! the title then behaves as before.
//!
//! - Keyboard driving (`controls.ini` `keyboard_driving = 1`, or
//!   `LARP_KEYBOARD_DRIVING=1`): in the driver's seat of a car, boat or bike
//!   (not an aircraft), the move up / down keys (W / S) are the right / left
//!   triggers (gas / brake), Shift / Ctrl lean (left stick up / down), and
//!   the mouse's left / right buttons are the right / left shoulders.
//!   `gameinput::mouse` applies it; [`seat`] tells it where the player sits.
//! - Pilot-seat flight keys (`flight_*` / `flight_gear` in `controls.ini`,
//!   bound by the Classic PC controls profile, unbound by default): in the
//!   pilot's seat of a plane or helicopter the keys send GTA VI's aircraft
//!   pad inputs (WASD / numpad pitch and roll, Q / E / numpad yaw, ...);
//!   [`seat`]'s `AircraftPilot` turns them on.
//! - No vehicle camera auto-center (`controls.ini` `vehicle_auto_center = 0`,
//!   or `LARP_VEHICLE_AUTO_CENTER=0`): the call to the follow camera's
//!   auto-center update is hooked; while the player is in a vehicle the
//!   camera is held where the player left it, its springs at rest.
//! - The flight mouse (`LARP_NATIVE_FLIGHT_MOUSE=1`, `crate::input_gates`; needs
//!   `LARP_NATIVE_MOUSE_LOOK`): [`seat`] is read at each mapper update by
//!   `crate::nativekbm` ([`update_flight_mouse`]); in the pilot's seat of an
//!   aircraft (model type 1 plane, 5 helicopter, 6 blimp) the mouse is the
//!   flight stick and `crate::mouselook` leaves the camera to the title
//!   ([`flight_mouse_active`]). The seat path reads through `crate::memcheck`.
//!
//! Ported (reduced) from Darner (`crates/darner-hle/src/mousehook.rs`,
//! GPL-3.0, TrustNo1; the same upstream as `crate::mousehook`): the seat read from the
//! title's entity / component state, and the auto-center bypass.

use std::cell::RefCell;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use larp_loader::callhook::{self, Regs};

use crate::modules::gameinput::mouse::{self, AutoCenterMode};

/// The first 16 hex digits of build 1.0.2.1's BLAKE3 hash.
const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;

/// The follow camera's call to its auto-center update
/// (`0x1407c5ee1: call 0x140b69900`).
const AUTO_CENTER_CALL_SITE: usize = 0x007c_5ee1;
const AUTO_CENTER_UPDATE: usize = 0x00b6_9900;
/// `camInterface` camera director globals (`0x145715680`, `0x144e747b0`, `0x1450ea1c0`):
/// - `CAM_GAMEPLAY_DIRECTOR` (`0x099f_ece8`): `camGameplayDirector` (`0x3e9ed27f`)
/// - `CAM_CINEMATIC_DIRECTOR` (`0x098c_1470`): `camCinematicDirector` (`0xd9b9a56e`)
/// - `CAM_CINEMATIC_ALT_DIRECTOR` (`0x098c_1478`): secondary cinematic director (`0xfe7349f3`)
/// - `CAM_DOMINANT_DIRECTOR` (`0x098c_14e8`): `camInterface::ms_DominantRenderedDirector`
const CAM_GAMEPLAY_DIRECTOR: usize = 0x099f_ece8;
const CAM_CINEMATIC_DIRECTOR: usize = 0x098c_1470;
const CAM_CINEMATIC_ALT_DIRECTOR: usize = 0x098c_1478;
const CAM_DOMINANT_DIRECTOR: usize = 0x098c_14e8;
/// `camBaseDirector::m_RenderState` (`0=rendering, 1=in, 2=out, 3=not rendering`; `0x1401a1f1c`, `0x1420096c3`).
const CAM_DIR_RENDER_STATE_OFF: u64 = 0x258;
const CAM_DIR_PAUSED_OFF: u64 = 0x25e;
/// In `auto` mode, hold the vehicle camera free for 1.5 s after mouse motion,
/// then let the title smoothly auto-center behind the vehicle.
const AUTO_CENTER_IDLE_DELAY_US: u64 = 1_500_000;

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
const PED_COMP_WEAPON: usize = 0x4b;
const PED_WEAPON_HASH_OFF: u64 = 0x1714;
const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
/// The ped pool, and the entity pools' ped entry.
const PED_POOL: usize = 0x0abb_6918;
const ENTITY_POOL_PED: usize = 0x0abb_e7d8;
/// The per-entity-type component registry; `+0x77` the seat component's slot.
const GLOBAL_COMP_REGISTRY: usize = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: usize = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: usize = 0x77;

/// The image, once it is known to be build 1.0.2.1 and a feature is on (0: off).
static BASE: AtomicUsize = AtomicUsize::new(0);
static AC_AFTER: AtomicUsize = AtomicUsize::new(0);
static AC_HOOKED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_DRIVING: AtomicBool = AtomicBool::new(false);
/// The flight mouse is on now: the player is the pilot of an aircraft
/// (written at each mapper update, [`update_flight_mouse`]).
static FLIGHT_MOUSE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// The model type of the vehicle the player sits in at the last [`seat`]
/// (`[model_info + 0x1dc]`; `u32::MAX`: none or not read), for the log.
static LAST_VEH_TYPE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
static AUTO_CENTER_MODE: AtomicU8 = AtomicU8::new(AutoCenterMode::On as u8);
static LAST_MOUSE_MOVE_US: AtomicU64 = AtomicU64::new(0);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_us() -> u64 {
    START.elapsed().as_micros() as u64 + 1
}

/// Records live mouse motion for `vehicle_auto_center = auto` (1.5 s hold).
pub fn note_mouse_motion() {
    if AC_HOOKED.load(Ordering::Relaxed)
        && AUTO_CENTER_MODE.load(Ordering::Relaxed) == AutoCenterMode::Auto as u8
    {
        LAST_MOUSE_MOVE_US.store(now_us(), Ordering::Relaxed);
    }
}

/// Whether the vehicle camera auto-center call hook is installed (`F8` cycling available).
pub fn auto_center_hook_active() -> bool {
    AC_HOOKED.load(Ordering::Relaxed)
}

fn should_bypass_auto_center_at(mode: AutoCenterMode, last_move_us: u64, now: u64) -> bool {
    match mode {
        AutoCenterMode::Off => true,
        AutoCenterMode::On => false,
        AutoCenterMode::Auto => {
            last_move_us != 0 && now.saturating_sub(last_move_us) < AUTO_CENTER_IDLE_DELAY_US
        }
    }
}

fn should_bypass_auto_center() -> bool {
    let mode = AutoCenterMode::from_u8(AUTO_CENTER_MODE.load(Ordering::Relaxed));
    should_bypass_auto_center_at(mode, LAST_MOUSE_MOVE_US.load(Ordering::Relaxed), now_us())
}

/// Updates the live vehicle camera auto-center mode (used by `F10 -> Controls`).
pub fn set_auto_center_mode(mode: AutoCenterMode) {
    AUTO_CENTER_MODE.store(mode as u8, Ordering::Release);
}

/// Cycles vehicle camera auto-center mode live (`F8`: `auto -> off -> on -> auto`).
pub fn cycle_auto_center() -> AutoCenterMode {
    let mut cur = AUTO_CENTER_MODE.load(Ordering::Acquire);
    let next = loop {
        let next_mode = match AutoCenterMode::from_u8(cur) {
            AutoCenterMode::Auto => AutoCenterMode::Off,
            AutoCenterMode::Off => AutoCenterMode::On,
            AutoCenterMode::On => AutoCenterMode::Auto,
        };
        match AUTO_CENTER_MODE.compare_exchange_weak(
            cur,
            next_mode as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break next_mode,
            Err(observed) => cur = observed,
        }
    };
    tracing::info!(
        mode = next.as_str(),
        "vehicle controls: camera auto-center cycled (F8)"
    );
    next
}

thread_local! {
    /// Auto-center updates under way on this thread, bypassed:
    /// `(real_ret, auto_center, heading, pitch)`.
    static AC_CALLS: RefCell<Vec<(u64, u64, f32, f32)>> = const { RefCell::new(Vec::new()) };
}

/// Where the local player sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    #[default]
    None,
    Driver,
    AircraftPilot,
    Passenger,
}

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

fn ptr_ok_u16(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 1) == 0
}

/// Keyboard driving is on (and the build known).
pub fn keyboard_driving() -> bool {
    KEYBOARD_DRIVING.load(Ordering::Relaxed)
}

/// Turns on what `controls.ini` / the environment ask for, if the image is
/// build 1.0.2.1 (`blake3_hex`).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let driving = mouse::keyboard_driving_wanted();
    let ac_mode = mouse::vehicle_auto_center_mode();
    let hook_auto_center = ac_mode != AutoCenterMode::On || crate::mousehook::active();
    let weapon_read = mouse::weapon_read_wanted();
    let flight_keys = mouse::flight_keys_wanted();
    let flight_mouse = crate::input_gates::gates().flight_mouse;
    if !driving && !hook_auto_center && !weapon_read && !flight_keys && !flight_mouse {
        return;
    }
    if !blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        tracing::warn!(
            "vehicle controls: not for this build, keyboard driving and the auto-center switch stay off"
        );
        return;
    }
    BASE.store(base, Ordering::Release);
    if flight_mouse {
        tracing::info!(
            "vehicle controls: flight mouse on (LARP_NATIVE_FLIGHT_MOUSE): in the pilot's seat of a plane, helicopter or blimp the mouse is the flight stick (X roll, Y pitch) and the camera follows the aircraft"
        );
    }
    AUTO_CENTER_MODE.store(ac_mode as u8, Ordering::Release);
    if driving {
        KEYBOARD_DRIVING.store(true, Ordering::Relaxed);
        tracing::info!(
            "vehicle controls: keyboard driving on (W / S are gas / brake at the wheel)"
        );
    }
    if hook_auto_center {
        // SAFETY: the caller's promise.
        unsafe { install_auto_center(base, ac_mode) };
    }
}

/// # Safety
/// As [`install`].
unsafe fn install_auto_center(base: usize, mode: AutoCenterMode) {
    let stub = match callhook::after_stub(ac_returned) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "vehicle controls: auto-center not hooked (after_stub failed)");
            return;
        }
    };
    AC_AFTER.store(stub, Ordering::Relaxed);
    // SAFETY: the caller's promise; `redirect_call` checks the 5 bytes are
    // that call before it writes anything.
    match unsafe {
        callhook::redirect_call(
            base + AUTO_CENTER_CALL_SITE,
            base + AUTO_CENTER_UPDATE,
            ac_entered,
        )
    } {
        Ok(()) => {
            AC_HOOKED.store(true, Ordering::Release);
            tracing::info!(
                mode = mode.as_str(),
                "vehicle controls: camera auto-center hook installed (F8 cycles auto/off/on)"
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "vehicle controls: auto-center call not hooked, the title's auto-center stays")
        }
    }
}

/// Before the auto-center update `(rcx = auto_center, dl = flag)`: when it is
/// to be bypassed, the heading / pitch it follows now are kept and its
/// return taken, so [`ac_returned`] can put them back.
unsafe extern "C" fn ac_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let Ok(Some((h, p))) = std::panic::catch_unwind(|| auto_center_state(regs.rcx, regs.rdx))
    else {
        return;
    };
    AC_CALLS.with(|c| c.borrow_mut().push((regs.ret, regs.rcx, h, p)));
    regs.ret = AC_AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn ac_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, ac, h, p)) = AC_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot on the stack.
    unsafe { *slot = ret };
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `ac` was checked in `auto_center_state` for this call.
        unsafe { hold(ac, h, p) };
    });
}

/// The heading / pitch the auto-center at `ac` follows, when its update is
/// to be bypassed (flag 0, the player in a vehicle).
fn auto_center_state(ac: u64, flag: u64) -> Option<(f32, f32)> {
    if !should_bypass_auto_center() || (flag & 0xff) != 0 || !ptr_ok(ac) || seat() == Seat::None {
        return None;
    }
    // `ac + 0xd8` / `ac + 0xe0` hold pointers to the current heading and
    // pitch (the auto-center's layout in 1.0.2.1), each read through memcheck.
    let h_ptr = rd::<u64>(ac + 0xd8, "auto-center heading pointer")?;
    let p_ptr = rd::<u64>(ac + 0xe0, "auto-center pitch pointer")?;
    if !ptr_ok(h_ptr) || !ptr_ok(p_ptr) {
        return None;
    }
    let h = rd::<f32>(h_ptr, "auto-center heading")?;
    let p = rd::<f32>(p_ptr, "auto-center pitch")?;
    (h.is_finite() && p.is_finite()).then_some((h, p))
}

/// A damped spring (0x1c bytes) at rest at `val`.
///
/// # Safety
/// `spring` is one.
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

/// Reads refused by `crate::memcheck` in the seat path (memory not readable).
static SEAT_REFUSED: AtomicU64 = AtomicU64::new(0);
/// The next time a refusal may be logged ([`now_ms`]); 0 = at once.
static SEAT_REFUSED_NEXT_LOG_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// `T` at `at` through `crate::memcheck` (VirtualQuery, kept answers, the
/// watched copy): never a raw read. Refused = `None` and a line at most
/// every 10 s (the count of all refusals in it): the caller then says "not
/// the pilot" (no seat).
fn rd<T: Copy>(at: u64, what: &'static str) -> Option<T> {
    let value = usize::try_from(at).ok().and_then(crate::memcheck::read::<T>);
    if value.is_none() {
        let refused = SEAT_REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
        let now = now_ms();
        let next = SEAT_REFUSED_NEXT_LOG_MS.load(Ordering::Relaxed);
        if now >= next
            && SEAT_REFUSED_NEXT_LOG_MS
                .compare_exchange(next, now + 10_000, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            tracing::warn!(
                what,
                at = format_args!("{at:#x}"),
                refused_in_run = refused,
                "vehicle controls: a seat read was refused (memory not readable): the player counts as not the pilot this update (at most one line every 10 s)"
            );
        }
    }
    value
}

/// The title is in play: no front end, pause or map, and a local player.
fn in_play(base: usize) -> bool {
    if crate::mapmouse::is_map_active() {
        return false;
    }
    let base = base as u64;
    let zero = |rva: usize, what: &'static str| rd::<u8>(base + rva as u64, what) == Some(0);
    zero(UI_FRONTEND_ACTIVE, "front end flag")
        && zero(USER_PAUSE, "user pause flag")
        && zero(MENU_PAUSE, "menu pause flag")
        && zero(SYS_PAUSE, "system pause flag")
        && rd::<u64>(base + LOCAL_PLAYER as u64, "local player").is_some_and(|p| p != 0)
}

/// Where the local player sits: none on foot, out of play, or when no feature
/// that reads it is on (keyboard driving, the auto-center switch, the flight mouse).
/// Every read goes through `crate::memcheck` ([`rd`]); a refused one is
/// `None` (not the pilot).
pub fn seat() -> Seat {
    static LAST: AtomicU8 = AtomicU8::new(0);
    let base = BASE.load(Ordering::Acquire);
    let seat = if base == 0 || !in_play(base) {
        Seat::None
    } else {
        seat_of_player(base)
    };
    let code = seat as u8;
    if LAST.swap(code, Ordering::Relaxed) != code {
        let veh_type = match LAST_VEH_TYPE.load(Ordering::Relaxed) {
            u32::MAX => "-".to_owned(),
            t => t.to_string(),
        };
        tracing::debug!(
            ?seat,
            %veh_type,
            refused_reads = SEAT_REFUSED.load(Ordering::Relaxed),
            "vehicle controls: seat changed (veh_type = the model's [+0x1dc]: 1 plane, 5 helicopter, 6 blimp)"
        );
    }
    seat
}

/// The local player's seat, `base` the 1.0.2.1 image in play.
fn seat_of_player(base: usize) -> Seat {
    let Some(player) = rd::<u64>(base as u64 + LOCAL_PLAYER as u64, "local player").filter(|&p| ptr_ok(p)) else {
        return Seat::None;
    };
    let Some(handle) = rd::<u32>(player + 0x9c, "player handle") else {
        return Seat::None;
    };
    let veh = vehicle_ped_is_in(base, player, handle);
    LAST_VEH_TYPE.store(veh.and_then(veh_type).unwrap_or(u32::MAX), Ordering::Relaxed);
    match veh {
        None => Seat::None,
        Some(veh) if is_driver_of(base, veh, player) => {
            if is_aircraft(veh) {
                Seat::AircraftPilot
            } else {
                Seat::Driver
            }
        }
        Some(_) => Seat::Passenger,
    }
}

/// The flight mouse is on now (the last [`update_flight_mouse`]): the
/// player is the pilot of an aircraft and `LARP_NATIVE_FLIGHT_MOUSE` is on.
pub fn flight_mouse_active() -> bool {
    FLIGHT_MOUSE_ACTIVE.load(Ordering::Relaxed)
}

/// Reads the seat once (each mapper update, `crate::nativekbm`'s tick) and
/// keeps whether the flight mouse is on; off out of play (pause, menus,
/// map: [`seat`] is `None` there), when a read is refused, and when the
/// switch is off.
pub fn update_flight_mouse() -> bool {
    let on = crate::input_gates::gates().flight_mouse
        && BASE.load(Ordering::Acquire) != 0
        && seat() == Seat::AircraftPilot;
    FLIGHT_MOUSE_ACTIVE.store(on, Ordering::Relaxed);
    on
}

unsafe fn director_rendering(dir: u64, dominant: u64) -> bool {
    if !ptr_ok(dir) {
        return false;
    }
    if dir == dominant {
        return true;
    }
    // SAFETY: `dir` is a pointer-checked `camBaseDirector*` from `.data`; `+0x258` is
    // `m_RenderState` (`< 3` = rendering / blending) and `+0x25e` is `m_Paused` (`0x1420096c3`).
    unsafe {
        let render_state = ((dir + CAM_DIR_RENDER_STATE_OFF) as *const u32).read_unaligned();
        let paused = ((dir + CAM_DIR_PAUSED_OFF) as *const u8).read();
        paused == 0 && render_state < 3
    }
}

unsafe fn cinematic_camera_active_in(base: usize) -> (bool, &'static str) {
    // SAFETY: caller guarantees `base` points to the validated v1.0.2.1 image
    // (or a test arena covering all director pointer slots).
    unsafe {
        let dominant = ((base + CAM_DOMINANT_DIRECTOR) as *const u64).read_unaligned();
        let gameplay = ((base + CAM_GAMEPLAY_DIRECTOR) as *const u64).read_unaligned();
        let cin_a = ((base + CAM_CINEMATIC_DIRECTOR) as *const u64).read_unaligned();
        let cin_b = ((base + CAM_CINEMATIC_ALT_DIRECTOR) as *const u64).read_unaligned();
        if director_rendering(cin_a, dominant) {
            (true, "cinematic_1470")
        } else if director_rendering(cin_b, dominant) {
            (true, "cinematic_1478")
        } else if ptr_ok(dominant) && ptr_ok(gameplay) && dominant != gameplay {
            (true, "non_gameplay")
        } else {
            (false, "gameplay")
        }
    }
}

/// Returns `true` when the title's Cinematic Camera (or another non-gameplay camera
/// director) is rendering (`0x144e747b0`, `0x1420096c3`, `0x14123ede3`).
pub fn is_cinematic_camera_active() -> bool {
    static LAST: AtomicBool = AtomicBool::new(false);
    let base = BASE.load(Ordering::Acquire);
    let (active, director) = if base == 0 || !in_play(base) {
        (false, "inactive")
    } else {
        // SAFETY: `BASE` is set only for build 1.0.2.1; all director globals lie in `.data`.
        unsafe { cinematic_camera_active_in(base) }
    };
    if LAST.swap(active, Ordering::Relaxed) != active {
        tracing::debug!(cinematic = active, director, "vehicle controls: cinematic camera changed");
    }
    active
}

/// # Safety
/// `map` and `pools` may be any values.
unsafe fn ecs_slot_ptr_with_size(
    ent_idx: usize,
    stride: usize,
    map: u64,
    pools: u64,
    comp_id: usize,
) -> Option<(u64, u64)> {
    if ent_idx == INVALID_HANDLE_IDX as usize
        || !(1..=512).contains(&stride)
        || comp_id >= stride
        || !ptr_ok_u16(map)
        || !ptr_ok(pools)
    {
        return None;
    }
    // SAFETY: pointer-shaped tables, the component below the stride.
    unsafe {
        let slot = (map as *const u16)
            .add(ent_idx * stride + comp_id)
            .read_unaligned();
        if slot == 0xffff {
            return None;
        }
        let pool_base = ((pools + (comp_id * 16) as u64) as *const u64).read_unaligned();
        let elem_size = ((pools + (comp_id * 16 + 8) as u64) as *const u64).read_unaligned();
        if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
            return None;
        }
        let comp = pool_base.checked_add(u64::from(slot).checked_mul(elem_size)?)?;
        ptr_ok(comp).then_some((comp, elem_size))
    }
}

/// The component of entity `ent_idx` in a component table (`map` of u16
/// slots by `stride`, `pools` of `{base, element size}`).
fn ecs_slot_ptr(ent_idx: usize, stride: usize, map: u64, pools: u64, comp_id: usize) -> Option<u64> {
    if ent_idx == INVALID_HANDLE_IDX as usize
        || !(1..=512).contains(&stride)
        || comp_id >= stride
        || !ptr_ok_u16(map)
        || !ptr_ok(pools)
    {
        return None;
    }
    let slot = rd::<u16>(map.checked_add(((ent_idx * stride + comp_id) * 2) as u64)?, "component slot")?;
    if slot == 0xffff {
        return None;
    }
    let pool_base = rd::<u64>(pools + (comp_id * 16) as u64, "component pool")?;
    let elem_size = rd::<u64>(pools + (comp_id * 16 + 8) as u64, "component size")?;
    if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
        return None;
    }
    let comp = pool_base.checked_add(u64::from(slot).checked_mul(elem_size)?)?;
    ptr_ok(comp).then_some(comp)
}

/// # Safety
/// `base` is the 1.0.2.1 image.
unsafe fn ped_comp_with_size(base: usize, ped_handle: u32, comp_id: usize) -> Option<(u64, u64)> {
    if (ped_handle & 0x003e_0000) != 0x0006_0000 {
        return None;
    }
    // SAFETY: `.data` globals of the image.
    unsafe {
        let stride = ((base + PED_COMP_STRIDE) as *const u32).read_unaligned() as usize;
        let map = ((base + PED_COMP_MAP) as *const u64).read_unaligned();
        let pools = ((base + PED_COMP_POOLS) as *const u64).read_unaligned();
        ecs_slot_ptr_with_size(
            (ped_handle & INVALID_HANDLE_IDX) as usize,
            stride,
            map,
            pools,
            comp_id,
        )
    }
}

/// A ped's component `comp_id` (`base` the 1.0.2.1 image).
fn ped_comp(base: usize, ped_handle: u32, comp_id: usize) -> Option<u64> {
    if (ped_handle & 0x003e_0000) != 0x0006_0000 {
        return None;
    }
    let base = base as u64;
    let stride = rd::<u32>(base + PED_COMP_STRIDE as u64, "ped component stride")? as usize;
    let map = rd::<u64>(base + PED_COMP_MAP as u64, "ped component map")?;
    let pools = rd::<u64>(base + PED_COMP_POOLS as u64, "ped component pools")?;
    ecs_slot_ptr((ped_handle & INVALID_HANDLE_IDX) as usize, stride, map, pools, comp_id)
}

/// The ped of a pool reference (`base` the 1.0.2.1 image).
fn ped_from_pool_ref(base: usize, ped_ref: u32) -> Option<u64> {
    let idx = ped_ref & INVALID_HANDLE_IDX;
    if idx == INVALID_HANDLE_IDX {
        return None;
    }
    let base = base as u64;
    let mut pool = rd::<u64>(base + PED_POOL as u64, "ped pool")?;
    if !ptr_ok(pool) {
        pool = rd::<u64>(base + ENTITY_POOL_PED as u64, "entity ped pool")?;
    }
    if !ptr_ok(pool) {
        return None;
    }
    let storage = rd::<u64>(pool, "ped pool storage")?;
    let elem_size = u64::from(rd::<u32>(pool + 0x08, "ped pool element size")?);
    let flags_ptr = rd::<u64>(pool + 0x28, "ped pool flags")?;
    let occ_mask = rd::<u32>(pool + 0x30, "ped pool mask")?;
    if !ptr_ok(storage) || !ptr_ok(flags_ptr) || occ_mask == 0 || !(1..=0x4_0000).contains(&elem_size) {
        return None;
    }
    let flag = rd::<u32>(flags_ptr + u64::from(idx) * 4, "ped pool flag")?;
    if (flag & occ_mask) != occ_mask || (flag & 0x07fe_0000) != (ped_ref & 0xfffe_0000) {
        return None;
    }
    let ped = storage.checked_add(u64::from(idx).checked_mul(elem_size)?)?;
    (ptr_ok(ped) && rd::<u8>(ped + 0x30, "ped type")? == ENTITY_TYPE_PED).then_some(ped)
}

/// The vehicle the player ped is in (`base` the 1.0.2.1 image; `player` a
/// pointer-shaped value).
fn vehicle_ped_is_in(base: usize, player: u64, ped_handle: u32) -> Option<u64> {
    if rd::<u8>(player + 0x30, "player type")? != ENTITY_TYPE_PED {
        return None;
    }
    if let Some(comp) = ped_comp(base, ped_handle, PED_COMP_VEHICLE) {
        let flags = rd::<u32>(comp + 0x10, "ped vehicle flags")?;
        let veh = rd::<u64>(comp + 0x898, "ped vehicle")?;
        if flags & PED_IN_VEHICLE_BIT != 0 && ptr_ok(veh) && rd::<u8>(veh + 0x30, "vehicle type")? == ENTITY_TYPE_VEHICLE {
            return Some(veh);
        }
    }
    if let Some(comp) = ped_comp(base, ped_handle, PED_COMP_VEH_ALT)
        && rd::<u8>(comp + 0xdb2, "ped vehicle (alt) flag")? & 1 != 0
    {
        let veh = rd::<u64>(comp + 0xda0, "ped vehicle (alt)")?;
        if ptr_ok(veh) && rd::<u8>(veh + 0x30, "vehicle type")? == ENTITY_TYPE_VEHICLE {
            return Some(veh);
        }
    }
    None
}

/// The vehicle's seat component (`base` the 1.0.2.1 image).
fn veh_seat_comp(base: usize, veh_handle: u32) -> Option<u64> {
    if (veh_handle & 0x003e_0000) != 0x0004_0000 {
        return None;
    }
    let ent_idx = (veh_handle & INVALID_HANDLE_IDX) as usize;
    let type_idx = ((veh_handle >> 17) & 0x1f) as usize;
    let reg = (base + GLOBAL_COMP_REGISTRY + type_idx * GLOBAL_COMP_REG_STRIDE) as u64;
    let stride = rd::<u32>(reg + 0x14, "registry stride")? as usize;
    let comp_slot = rd::<u8>(reg + VEH_SEAT_COMP_SLOT_OFF as u64, "registry seat slot")? as usize;
    if comp_slot == 0xff {
        return None;
    }
    let map = rd::<u64>(reg + 0x20, "registry map")?;
    let pools = rd::<u64>(reg + 0x30, "registry pools")?;
    ecs_slot_ptr(ent_idx, stride, map, pools, comp_slot)
}

/// The player is the vehicle's driver (`base` the 1.0.2.1 image). A refused
/// read is "no".
fn is_driver_of(base: usize, veh: u64, player: u64) -> bool {
    let driver = || -> Option<bool> {
        let veh_handle = rd::<u32>(veh + 0x9c, "vehicle handle")?;
        let seat_mgr = veh_seat_comp(base, veh_handle)? + 0x40;
        let driver_seat = rd::<u8>(seat_mgr, "driver seat")? as u64;
        if driver_seat > 0x0f {
            return Some(false);
        }
        let ped_ref = rd::<u32>(seat_mgr + 0x44 + driver_seat * 4, "driver ped")?;
        Some(ped_from_pool_ref(base, ped_ref) == Some(player))
    };
    driver().unwrap_or(false)
}

/// The vehicle is a plane, helicopter or blimp (model type 1, 5, 6).
fn is_aircraft(veh: u64) -> bool {
    veh_type(veh).is_some_and(|t| t <= 6 && (VEH_TYPE_AIRCRAFT_MASK >> t) & 1 != 0)
}

/// The vehicle's model type (`[model_info + 0x1dc]`), when its model info
/// is a vehicle's; `None` for any value that is not one (or not readable).
fn veh_type(veh: u64) -> Option<u32> {
    let veh = veh & !0x0f;
    if !ptr_ok(veh) {
        return None;
    }
    let model_info = rd::<u64>(veh + 0x20, "vehicle model info")?;
    if !ptr_ok(model_info) || rd::<u8>(model_info + 0x99, "model kind")? & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE {
        return None;
    }
    rd::<u32>(model_info + VEH_MODEL_TYPE_OFF, "vehicle model type")
}

/// # Safety
/// `base` must point to a validated build 1.0.2.1 image (or synthetic test arena
/// covering `.data` slots `LOCAL_PLAYER` and `PED_COMP_*`).
unsafe fn equipped_weapon_hash_in(base: usize) -> Option<u32> {
    // SAFETY: caller guarantees `base` has valid `.data` slots; all dereferenced
    // pointers pass `ptr_ok`, entity type, and `elem_size` bounds checks.
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        if !ptr_ok(player) || ((player + 0x30) as *const u8).read() != ENTITY_TYPE_PED {
            return None;
        }
        let ped_handle = ((player + 0x9c) as *const u32).read_unaligned();
        let (comp, elem_size) = ped_comp_with_size(base, ped_handle, PED_COMP_WEAPON)?;
        if elem_size < PED_WEAPON_HASH_OFF + 4 {
            return None;
        }
        Some(((comp + PED_WEAPON_HASH_OFF) as *const u32).read_unaligned())
    }
}

/// Returns the local player's currently equipped weapon hash from ECS component
/// `0x4b` (`+0x1714`), or `None` when out of play or on unsupported builds.
pub fn equipped_weapon_hash() -> Option<u32> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !in_play(base) {
        return None;
    }
    // SAFETY: `BASE` is set only for build 1.0.2.1 and `in_play` verified active gameplay.
    unsafe { equipped_weapon_hash_in(base) }
}

/// Returns `Some(true)` when the local player is unarmed (`WEAPON_UNARMED`),
/// `Some(false)` when holding a weapon, or `None` when unknown / out of play.
pub fn is_unarmed() -> Option<bool> {
    static LAST: AtomicU8 = AtomicU8::new(u8::MAX);
    let unarmed = equipped_weapon_hash().map(|h| h == WEAPON_UNARMED_HASH);
    let code = match unarmed {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    if LAST.swap(code, Ordering::Relaxed) != code {
        tracing::debug!(?unarmed, "vehicle controls: local player unarmed state changed");
    }
    unarmed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_ne_bytes());
    }

    fn write_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_ne_bytes());
    }

    #[test]
    fn auto_center_mode_delays_for_1_5s_and_cycles() {
        assert!(!should_bypass_auto_center_at(AutoCenterMode::On, 100, 200));
        assert!(should_bypass_auto_center_at(AutoCenterMode::Off, 0, 10_000_000));
        // Auto mode: no mouse motion yet -> allow centering.
        assert!(!should_bypass_auto_center_at(AutoCenterMode::Auto, 0, 500_000));
        // Within 1.5 s of mouse motion -> hold camera free.
        assert!(should_bypass_auto_center_at(
            AutoCenterMode::Auto,
            1_000_000,
            2_499_999
        ));
        // At/after 1.5 s idle -> smoothly auto-center.
        assert!(!should_bypass_auto_center_at(
            AutoCenterMode::Auto,
            1_000_000,
            2_500_000
        ));
        AUTO_CENTER_MODE.store(AutoCenterMode::On as u8, Ordering::SeqCst);
        assert_eq!(cycle_auto_center(), AutoCenterMode::Auto);
        assert_eq!(cycle_auto_center(), AutoCenterMode::Off);
        assert_eq!(cycle_auto_center(), AutoCenterMode::On);
    }

    #[test]
    fn cinematic_camera_active_matches_dominant_director_pointer() {
        let mut arena = vec![0u8; CAM_GAMEPLAY_DIRECTOR + 16];
        let base = arena.as_ptr() as usize;
        let mut cin_a = vec![0u64; 0x60];
        let mut cin_b = vec![0u64; 0x60];
        let gameplay = vec![0u64; 0x60];
        let other = vec![0u64; 0x60];
        let set_rs = |dir: &mut Vec<u64>, val: u32| {
            // SAFETY: `dir` holds 0x60 u64s (0x300 bytes), covering `+0x258`.
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(dir.as_mut_ptr().cast::<u8>(), dir.len() * 8)
            };
            write_u32(bytes, CAM_DIR_RENDER_STATE_OFF as usize, val);
        };
        set_rs(&mut cin_a, 3);
        set_rs(&mut cin_b, 3);
        let cin_a_ptr = cin_a.as_ptr() as u64;
        let cin_b_ptr = cin_b.as_ptr() as u64;
        let game_ptr = gameplay.as_ptr() as u64;
        let other_ptr = other.as_ptr() as u64;
        unsafe {
            assert!(!cinematic_camera_active_in(base).0);
            write_u64(&mut arena, CAM_GAMEPLAY_DIRECTOR, game_ptr);
            write_u64(&mut arena, CAM_CINEMATIC_DIRECTOR, cin_a_ptr);
            write_u64(&mut arena, CAM_CINEMATIC_ALT_DIRECTOR, cin_b_ptr);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, game_ptr);
            assert!(!cinematic_camera_active_in(base).0);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, cin_a_ptr);
            assert_eq!(cinematic_camera_active_in(base), (true, "cinematic_1470"));
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, cin_b_ptr);
            assert_eq!(cinematic_camera_active_in(base), (true, "cinematic_1478"));
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, game_ptr);
            set_rs(&mut cin_b, 1);
            assert_eq!(cinematic_camera_active_in(base), (true, "cinematic_1478"));
            set_rs(&mut cin_b, 3);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, other_ptr);
            assert_eq!(cinematic_camera_active_in(base), (true, "non_gameplay"));
            write_u64(&mut arena, CAM_GAMEPLAY_DIRECTOR, 0);
            write_u64(&mut arena, CAM_CINEMATIC_DIRECTOR, 0x100);
            write_u64(&mut arena, CAM_CINEMATIC_ALT_DIRECTOR, 0x100);
            write_u64(&mut arena, CAM_DOMINANT_DIRECTOR, 0x100);
            assert!(!cinematic_camera_active_in(base).0);
        }
    }

    #[test]
    fn equipped_weapon_hash_detects_unarmed_and_pistol() {
        let mut arena = vec![0u8; PED_COMP_POOLS + 16];
        let mut player = vec![0u8; 0x100];
        player[0x30] = ENTITY_TYPE_PED;
        let ped_idx = 1usize;
        let ped_handle = 0x0046_0000 | ped_idx as u32;
        write_u32(&mut player, 0x9c, ped_handle);

        let stride = PED_COMP_WEAPON + 2;
        let mut comp_map = vec![0xffffu16; (ped_idx + 1) * stride];
        comp_map[ped_idx * stride + PED_COMP_WEAPON] = 0;

        let elem_size = 0x1930usize;
        let mut comp_pool = vec![0u8; elem_size];
        write_u32(&mut comp_pool, PED_WEAPON_HASH_OFF as usize, WEAPON_UNARMED_HASH);

        let mut pools = vec![0u64; stride * 2];
        pools[PED_COMP_WEAPON * 2] = comp_pool.as_ptr() as u64;
        pools[PED_COMP_WEAPON * 2 + 1] = elem_size as u64;

        write_u64(&mut arena, LOCAL_PLAYER, player.as_ptr() as u64);
        write_u32(&mut arena, PED_COMP_STRIDE, stride as u32);
        write_u64(&mut arena, PED_COMP_MAP, comp_map.as_ptr() as u64);
        write_u64(&mut arena, PED_COMP_POOLS, pools.as_ptr() as u64);

        let base = arena.as_ptr() as usize;
        // SAFETY: `arena` covers all `.data` globals read by `equipped_weapon_hash_in`.
        unsafe {
            assert_eq!(equipped_weapon_hash_in(base), Some(WEAPON_UNARMED_HASH));
            write_u32(&mut comp_pool, PED_WEAPON_HASH_OFF as usize, 0xd5dc_4865);
            assert_eq!(equipped_weapon_hash_in(base), Some(0xd5dc_4865));
        }
    }

    /// A fake entity / model info: 16-byte aligned, as the title's.
    #[repr(C, align(16))]
    struct Block([u8; 0x200]);

    fn put_u64(b: &mut Block, at: usize, v: u64) {
        b.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// A reserved, never committed page: pointer-shaped and not readable.
    fn reserved_page() -> u64 {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        // SAFETY: a fresh reservation of ours, never committed nor freed
        // (no other test can get these addresses).
        let at = unsafe { VirtualAlloc(std::ptr::null(), 0x1_0000, MEM_RESERVE, PAGE_READWRITE) } as u64;
        assert_ne!(at, 0);
        at
    }

    /// The vehicle's type and the aircraft test read through `memcheck`: a
    /// real model gives its type, a pointer to memory that is not readable
    /// (the vehicle or its model info) is "no type, not an aircraft" and a
    /// counted refusal, never a raw read.
    #[test]
    fn the_vehicle_type_reads_are_checked() {
        let mut model = Box::new(Block([0; 0x200]));
        model.0[0x99] = MODEL_TYPE_VEHICLE;
        model.0[0x1dc..0x1e0].copy_from_slice(&5u32.to_le_bytes());
        let mut veh = Box::new(Block([0; 0x200]));
        put_u64(&mut veh, 0x20, &*model as *const Block as u64);
        let veh_at = &*veh as *const Block as u64;
        assert_eq!(veh_type(veh_at), Some(5));
        assert!(is_aircraft(veh_at));
        // A car: type 0.
        model.0[0x1dc..0x1e0].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(veh_type(veh_at), Some(0));
        assert!(!is_aircraft(veh_at));
        // The model info is not a vehicle's.
        model.0[0x99] = 0;
        assert_eq!(veh_type(veh_at), None);

        let page = reserved_page();
        let before = SEAT_REFUSED.load(Ordering::Relaxed);
        // The model info points at memory that is not readable.
        put_u64(&mut veh, 0x20, page + 0x100);
        assert_eq!(veh_type(veh_at), None);
        assert!(!is_aircraft(veh_at));
        // The vehicle itself is not readable.
        assert_eq!(veh_type(page + 0x200), None);
        assert!(!is_aircraft(page + 0x200));
        assert!(SEAT_REFUSED.load(Ordering::Relaxed) >= before + 2);
        // Not pointer-shaped: refused before any read.
        assert_eq!(veh_type(0), None);
        assert_eq!(veh_type(0x1000), None);
        assert_eq!(veh_type(0x8000_0000_0000), None);
    }

    /// A player pointer to memory that is not readable: no vehicle, not the
    /// driver (the seat is "not the pilot").
    #[test]
    fn a_player_not_readable_is_not_the_pilot() {
        let page = reserved_page();
        assert_eq!(vehicle_ped_is_in(0x1_4000_0000, page + 0x40, 0x0006_0001), None);
        assert!(!is_driver_of(0x1_4000_0000, page + 0x80, page + 0x40));
        assert_eq!(rd::<u64>(page, "test"), None);
    }

    /// The component table walk on readable fakes, and refused on a table
    /// that is not readable.
    #[test]
    fn the_component_walk_is_checked() {
        // Entity 1, stride 2, component 1: slot index 3 (u16 at (1*2+1)*2).
        let mut map = Box::new(Block([0xff; 0x200]));
        map.0[6..8].copy_from_slice(&4u16.to_le_bytes());
        let mut element = Box::new(Block([0; 0x200]));
        let elements = &mut *element as *mut Block as u64;
        let mut pools = Box::new(Block([0; 0x200]));
        put_u64(&mut pools, 16, elements);
        put_u64(&mut pools, 24, 0x10);
        let map_at = &*map as *const Block as u64;
        let pools_at = &*pools as *const Block as u64;
        assert_eq!(ecs_slot_ptr(1, 2, map_at, pools_at, 1), Some(elements + 0x40));
        // An empty slot.
        assert_eq!(ecs_slot_ptr(0, 2, map_at, pools_at, 1), None);
        // The tables not readable.
        let page = reserved_page();
        assert_eq!(ecs_slot_ptr(1, 2, page, pools_at, 1), None);
        assert_eq!(ecs_slot_ptr(1, 2, map_at, page, 1), None);
        element.0[0] = 0;
    }
}
