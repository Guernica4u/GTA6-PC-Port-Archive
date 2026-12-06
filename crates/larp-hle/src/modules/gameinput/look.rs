//! The mouse's camera look as the title's right stick, turning the camera as
//! far as the mouse moved: PhialsBasement's gta6-mnk-mod (`look_model.py`,
//! `look_sender.py`, `gta_tuning.py`), in process. `crate::modules::gameinput`
//! `mouse` asks it for the stick in place of its velocity curve when
//! `LARP_LOOK_MODEL=1` (off by default: the model assumes the camera settings
//! below).
//!
//! The title turns the camera by the stick through its own response curve,
//! so a stick linear in the mouse's speed turns it slower for slow motion
//! and faster for fast. Each poll this sends the stick whose turn rate,
//! by that curve (the look model), equals the mouse's mean rate over the
//! last game frame. After 10 s of play the look actions' scale is raised to
//! `LARP_MNK_LOOK_SCALE` (3; 0 leaves it stock), so a fast sweep is not
//! held to full stick, and the look speed's slew and axis snap are turned
//! off; the model follows the scale the title really has.
//!
//! The model assumes the title's camera settings: right stick dead zone 0,
//! sensitivity sliders at maximum, free aim, the default response curve.
//! `LARP_MNK_SPEED` (16000) is the mouse counts a second that turn the
//! camera at its fastest, divided by the mouse sensitivity of
//! `controls.ini` (1.0: as it is).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

// ---- the look model (look_model.py) ---------------------------------------

/// The in-game dead zone slider at 0.
const DEADZONE: f64 = 0.01;
/// The sensitivity sliders at maximum.
const SENSITIVITY: f64 = 1.65;
const INVERSE_STEPS: usize = 4096;

/// Segments `(outStart, inStart, inEnd, outEnd, exp)` of a response curve.
type Curve = &'static [(f64, f64, f64, f64, f64)];
/// Response curve "set1", on foot (tuning block + 336, slot +168).
const ON_FOOT_CURVE: Curve = &[(0.0, 0.0, 0.9, 0.7, 2.0), (0.7, 0.9, 1.0, 0.75, 0.5)];
/// Free aim (slot +8).
const AIM_CURVE: Curve = &[(0.0, 0.0, 1.0, 0.6, 1.25)];
/// MaxHeadingSpeed, MaxPitchSpeed (degrees a second).
const ON_FOOT_MAX_SPEEDS: (f64, f64) = (170.0, 108.0);
const AIM_MAX_SPEEDS: (f64, f64) = (216.0, 138.0);

fn segment_curve(segments: Curve, m: f64) -> f64 {
    for &(out_start, in_start, in_end, out_end, exp) in segments {
        if in_end < m {
            continue;
        }
        let span = in_end - in_start;
        let x = if span > 0.0 { (m - in_start) / span } else { 1.0 };
        return (out_start + (out_end - out_start).max(0.0) * x.max(0.0).powf(exp)).clamp(0.0, 1.0);
    }
    segments.last().map_or(0.0, |s| s.3)
}

/// The title's right stick to camera turn rate, and its inverse.
struct LookModel {
    curve: Curve,
    gain: (f64, f64),
    scale: f64,
    mag_at_1: f64,
    /// `g(r) = r * MAG(r)` on `[0, 1]`: monotone, inverted by table.
    g: Vec<f64>,
}

impl LookModel {
    fn new(curve: Curve, max_speeds: (f64, f64), scale: f64) -> LookModel {
        let mag = |m: f64| segment_curve(curve, m).min(m);
        let g = (0..=INVERSE_STEPS).map(|i| i as f64 / INVERSE_STEPS as f64).map(|r| r * mag(r)).collect();
        LookModel {
            curve,
            gain: (SENSITIVITY * max_speeds.0, SENSITIVITY * max_speeds.1),
            scale,
            mag_at_1: mag(1.0),
            g,
        }
    }

    fn mag(&self, m: f64) -> f64 {
        segment_curve(self.curve, m).min(m)
    }

    /// Turn rate (degrees a second; right and down positive) for the stick
    /// the title reads.
    fn rate(&self, fx: f64, fy: f64) -> (f64, f64) {
        let f = fx.hypot(fy);
        if f <= DEADZONE {
            return (0.0, 0.0);
        }
        let t = ((f - DEADZONE) / (1.0 - DEADZONE)).min(1.0);
        let k = t * self.scale / f;
        let (vx, vy) = (fx * k, fy * k);
        let mag = self.mag(vx.hypot(vy).min(1.0));
        (mag * self.gain.0 * vx, mag * self.gain.1 * vy)
    }

    /// The stick (right and down positive) for a turn rate, at most full stick.
    fn stick(&self, rate_h: f64, rate_p: f64) -> (f64, f64) {
        let (wx, wy) = (rate_h / self.gain.0, rate_p / self.gain.1);
        let w = wx.hypot(wy);
        if w == 0.0 {
            return (0.0, 0.0);
        }
        let v = if w >= self.mag_at_1 {
            (w / self.mag_at_1).min(self.scale)
        } else {
            let i = self.g.partition_point(|&g| g < w).clamp(1, INVERSE_STEPS);
            let (g0, g1) = (self.g[i - 1], self.g[i]);
            let r0 = (i - 1) as f64 / INVERSE_STEPS as f64;
            r0 + (w - g0) / (g1 - g0) / INVERSE_STEPS as f64
        };
        let f = (DEADZONE + (1.0 - DEADZONE) * v / self.scale).min(1.0);
        (f * wx / w, f * wy / w)
    }

    /// Fastest heading turn (degrees a second): full stick across.
    fn max_rate(&self) -> f64 {
        self.rate(1.0, 0.0).0
    }
}

// ---- the look sender (look_sender.py) -------------------------------------

/// Counts in one poll are spread over this much time (s).
const COUNT_SPAN_S: f64 = 0.002;

/// Mouse counts in, the stick out, so the camera turns as far as the mouse:
/// the stick always shows the mouse's mean rate over the last game frame,
/// whenever the title reads it.
#[derive(Default)]
struct LookSender {
    total: (f64, f64),
    /// `(time, total x, total y)`, oldest first.
    points: VecDeque<(f64, f64, f64)>,
}

impl LookSender {
    fn record(&mut self, now: f64, dx: f64, dy: f64) {
        if self.points.back().is_none_or(|p| p.0 < now - COUNT_SPAN_S) {
            self.points.push_back((now - COUNT_SPAN_S, self.total.0, self.total.1));
        }
        self.total = (self.total.0 + dx, self.total.1 + dy);
        self.points.push_back((now, self.total.0, self.total.1));
    }

    fn total_at(&self, t: f64) -> (f64, f64) {
        let (t0, x0, y0) = self.points[0];
        let (t1, x1, y1) = self.points[1];
        if t <= t0 {
            return (x0, y0);
        }
        let k = (t - t0) / (t1 - t0);
        (x0 + k * (x1 - x0), y0 + k * (y1 - y0))
    }

    /// The stick (right and down positive) for this moment.
    fn step(&mut self, now: f64, dx: f64, dy: f64, deg_per_count: f64, model: &LookModel, frame_s: f64) -> (f64, f64) {
        if dx != 0.0 || dy != 0.0 {
            self.record(now, dx, dy);
        }
        let start = now - frame_s;
        while self.points.len() >= 2 && self.points[1].0 <= start {
            self.points.pop_front();
        }
        if self.points.len() < 2 {
            self.points.clear();
            return (0.0, 0.0);
        }
        let (sx, sy) = self.total_at(start);
        let rate_h = deg_per_count * (self.total.0 - sx) / frame_s;
        let rate_p = deg_per_count * (self.total.1 - sy) / frame_s;
        model.stick(rate_h, rate_p)
    }
}

// ---- the title's state (cmd_gta.c, through the action table) --------------

/// The input system's actions: u32 count, then the array (title offsets;
/// the Vertex kit's `keyboard_events`).
const ACTION_COUNT: usize = 0xab7_7bd4;
const ACTION_ARRAY: usize = 0xab7_7bd8;
const ACTION_SIZE: usize = 0x160;
const ACTION_ID_AT: usize = 0x128;
const ACTION_FLAGS_AT: usize = 0x158;
const ACTIVE_BIT: u32 = 2;
/// The action's value object (+0xD0) and its scale (+0x40 in it).
const ACTION_SCALE_AT: usize = 0xD0 + 0x40;
const VEH_ACCELERATE: u32 = 0x5B9F_D4E2;
const MOVE_UP_ONLY: u32 = 0x8FD0_15D8;
const LOOK_LR: u32 = 0xA987_235F;
const LOOK_UD: u32 = 0xD204_7988;
/// The camera's frame time (float, s): the title's `dt`, read by its
/// look-speed code (`0x140A055F0`, the reversal brake).
const CAMERA_DT: usize = 0xabb_ef4c;

// The camera tuning patches (gta_tuning.py), found in this exe:
// - `0x140A050A0` CamParam_LookSpeed_Update, `0x140A05140` _Apply,
//   `0x140A05220` the speed slew; same layout as on the PS5.
// - `0x140E4E680` calls the update directly (the camera's look component
//   calls it so, never through the vtable): that call goes to us, we tune
//   the param and call the update.

/// The one call of CamParam_LookSpeed_Update: `call rel32` here.
const UPDATE_CALL: usize = 0xe4_e799;
const PARAM_UPDATE: usize = 0xa0_50a0;
/// 1000.0 in read-only data: the slew limits point here.
const CONST_1000: usize = 0x615_9c28;
const PARAM_ID_AT: usize = 24;
const LOOK_SPEED_ID: u32 = 58;
/// The param's accel and decel pointers (`_ApproachSpeeds`).
const SLEW_PTRS: [usize; 2] = [0x68, 0x70];
/// Its MaxSpeeds contributors: u32 count at +12, array at +16; the active
/// one is the last (`_Apply`).
const CONTRIBUTORS: (usize, usize) = (12, 16);

/// The title's frame update for look-speed params, ours in front.
static PARAM_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// Where the snap enable byte sits from a contributor, once found by its
/// data (enable 1, then 20.0 and 10.0 degrees).
static SNAP_AT: AtomicIsize = AtomicIsize::new(isize::MIN);
static TUNED: AtomicUsize = AtomicUsize::new(0);

/// Slew off and axis snap off for one live look-speed param.
///
/// # Safety
/// `param` is a param the title is updating on this thread.
unsafe fn tune(param: *mut u8, base: usize) {
    // SAFETY: fields of a live param and of its live contributor.
    unsafe {
        if param.add(PARAM_ID_AT).cast::<u32>().read() != LOOK_SPEED_ID {
            return;
        }
        let one = base + CONST_1000;
        for off in SLEW_PTRS {
            let ptr = param.add(off).cast::<usize>();
            if ptr.read() != one {
                ptr.write(one);
            }
        }
        let count = param.add(CONTRIBUTORS.0).cast::<u32>().read() as usize;
        let array = param.add(CONTRIBUTORS.1).cast::<*const usize>().read();
        if count == 0 || count > 64 || array.is_null() {
            return;
        }
        let contributor = array.add(count - 1).read();
        if contributor == 0 {
            return;
        }
        let mut at = SNAP_AT.load(Ordering::Relaxed);
        if at == isize::MIN {
            let snap = |k: isize| {
                let p = (contributor as isize + k) as *const u8;
                p.read() == 1 && p.add(4).cast::<f32>().read() == 20.0 && p.add(8).cast::<f32>().read() == 10.0
            };
            let Some(k) = (-0x40..=0x80).step_by(4).find(|&k| snap(k)) else { return };
            at = k;
            SNAP_AT.store(k, Ordering::Relaxed);
            let speeds = (contributor as *const u8).add(16).cast::<[f32; 2]>().read();
            tracing::info!(snap_at = k, max_speeds = ?speeds, "mouse look: the look input's axis snap found");
        }
        let flag = (contributor as isize + at) as *mut u8;
        if flag.read() == 1 && flag.add(4).cast::<f32>().read() == 20.0 {
            flag.write(0);
        }
    }
    if TUNED.fetch_add(1, Ordering::Relaxed) == 0 {
        tracing::info!("mouse look: look speed slew and axis snap off (mod tuning patches)");
    }
}

extern "system" fn look_speed_update(param: *mut u8) -> isize {
    if let Some(base) = crate::runtime::main_image() {
        // SAFETY: the title calls this for a live param, on its thread.
        unsafe { tune(param, base) };
    }
    let original = PARAM_ORIGINAL.load(Ordering::Relaxed);
    // SAFETY: the title's own update, of this signature.
    let original: extern "system" fn(*mut u8) -> isize = unsafe { std::mem::transmute(original) };
    original(param)
}

/// A page within reach of a `rel32` from `near`, executable: `jmp [rip]`
/// to `target`.
fn stub_near(near: usize, target: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    const STEP: usize = 64 << 10;
    let start = near & !(STEP - 1);
    // Below the image first (its own range is taken), then above.
    let tries = (1..16384).map(|i| start.wrapping_sub(i * STEP)).chain((1..16384).map(|i| start + i * STEP));
    for at in tries {
        if at.abs_diff(near) >= 0x7fff_0000 {
            continue;
        }
        // SAFETY: a fresh page at an address of our choosing, or null.
        let page = unsafe { VirtualAlloc(at as _, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) } as usize;
        if page == 0 {
            continue;
        }
        let mut code = [0xFFu8, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        code[6..].copy_from_slice(&target.to_le_bytes());
        // SAFETY: our page, 14 bytes of it.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len()) };
        return Some(page);
    }
    None
}

/// Points the title's one call of the look-speed update at
/// [`look_speed_update`], if the call is as expected.
fn hook_look_speed(base: usize) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    let call = base + UPDATE_CALL;
    let original = base + PARAM_UPDATE;
    let rel = |to: usize| (to as i64 - (call as i64 + 5)) as i32;
    if read::<u8>(call) != Some(0xE8) || read::<i32>(call + 1) != Some(rel(original)) {
        tracing::warn!("mouse look: the look-speed update call is not as expected; tuning patches off");
        return false;
    }
    let Some(stub) = stub_near(call, look_speed_update as *const () as usize) else {
        tracing::warn!("mouse look: no page near the title for the look-speed hook");
        return false;
    };
    PARAM_ORIGINAL.store(original, Ordering::Relaxed);
    let mut old = 0;
    // SAFETY: the call's 4-byte operand, made writable for one store (within
    // one cache line: a thread sees old or new) and protected again.
    unsafe {
        if VirtualProtect((call + 1) as _, 4, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        ((call + 1) as *mut i32).write_unaligned(rel(stub));
        VirtualProtect((call + 1) as _, 4, old, &mut old);
    }
    tracing::info!(stub = format_args!("{stub:#x}"), "mouse look: look-speed update hooked at its call");
    true
}

/// Play this long (s) before the look scale is written: while the title
/// brings its tables up a write could land in freed memory.
const PATCH_SETTLE_S: f64 = 10.0;
const PATCH_CHECK_S: f64 = 5.0;
/// How often (s) the title's state is read.
const STATE_EVERY_S: f64 = 0.05;

fn read<T: Copy + Default>(at: usize) -> Option<T> {
    let mut value = T::default();
    let mut got = 0;
    // SAFETY: a read of our own process that fails on unmapped memory.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), at as _, (&raw mut value).cast(), size_of::<T>(), &mut got)
    };
    (ok != 0 && got == size_of::<T>()).then_some(value)
}

/// A plain store, as the title's own: the layer write-guards title pages,
/// and its fault handler takes a store (WriteProcessMemory under Wine
/// refuses a guarded page).
fn write_f32(at: usize, value: f32) -> bool {
    // SAFETY: a float of a live title object the caller read and checked;
    // aligned (the action's fields are).
    unsafe { (at as *mut f32).write_volatile(value) };
    read::<f32>(at) == Some(value)
}

/// The title's input actions, found by id and kept until they move.
#[derive(Default)]
struct Actions {
    found: Vec<(u32, usize)>,
}

impl Actions {
    fn table() -> Option<(usize, usize)> {
        let base = crate::runtime::main_image()?;
        let count = read::<u32>(base + ACTION_COUNT)? as usize;
        let array = read::<usize>(base + ACTION_ARRAY)?;
        (array != 0 && (1..4096).contains(&count)).then_some((array, count))
    }

    /// The action with id `id`, if the table holds it now.
    fn get(&mut self, id: u32) -> Option<usize> {
        if let Some(&(_, at)) = self.found.iter().find(|(i, _)| *i == id)
            && read::<u32>(at + ACTION_ID_AT) == Some(id)
        {
            return Some(at);
        }
        self.found.retain(|(i, _)| *i != id);
        let (array, count) = Self::table()?;
        let at = (0..count).map(|i| array + i * ACTION_SIZE).find(|&a| read::<u32>(a + ACTION_ID_AT) == Some(id))?;
        self.found.push((id, at));
        Some(at)
    }

    fn active(&mut self, id: u32) -> Option<bool> {
        let at = self.get(id)?;
        Some(read::<u32>(at + ACTION_FLAGS_AT)? & ACTIVE_BIT != 0)
    }
}

// ---- the look ---------------------------------------------------------------

fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).filter(|v: &f64| v.is_finite()).unwrap_or(default)
}

/// Whether the look model turns the camera (`LARP_LOOK_MODEL=1`; otherwise
/// the mouse module's velocity curve does).
pub(super) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        let on = std::env::var_os("LARP_LOOK_MODEL").is_some_and(|v| v == "1");
        tracing::info!(on, "mouse look: the camera turns as far as the mouse moved (look model, LARP_LOOK_MODEL)");
        on
    });
    *ON
}

struct Look {
    start: Instant,
    /// Mouse counts a second that turn the camera at its fastest.
    speed: f64,
    look_scale: f64,
    /// The look scale the title has now, and models for it.
    scale_now: f64,
    foot: LookModel,
    aim: LookModel,
    sender: LookSender,
    actions: Actions,
    /// In a vehicle, by the title's actions: no free aim there.
    vehicle: bool,
    in_world_since: Option<f64>,
    next_patch_check: f64,
    next_state: f64,
    /// The look-speed hook was tried (once).
    hooked: bool,
    said: Vec<String>,
    /// The game's frame time ([`Look::follow_frames`]).
    frame_s: f64,
}

static LOOK: LazyLock<Mutex<Look>> = LazyLock::new(|| {
    let look_scale = env_f64("LARP_MNK_LOOK_SCALE", 3.0).max(0.0);
    let speed = env_f64("LARP_MNK_SPEED", 16000.0).max(1.0);
    tracing::info!(speed, look_scale, "mouse look: the look model's settings (LARP_MNK_SPEED, LARP_MNK_LOOK_SCALE)");
    Mutex::new(Look {
        start: Instant::now(),
        speed,
        look_scale,
        scale_now: 1.0,
        foot: LookModel::new(ON_FOOT_CURVE, ON_FOOT_MAX_SPEEDS, 1.0),
        aim: LookModel::new(AIM_CURVE, AIM_MAX_SPEEDS, 1.0),
        sender: LookSender::default(),
        actions: Actions::default(),
        vehicle: false,
        in_world_since: None,
        next_patch_check: 0.0,
        next_state: 0.0,
        hooked: false,
        said: Vec::new(),
        frame_s: 1.0 / 30.0,
    })
});

impl Look {
    /// The game's frame time: the camera's own `dt`, as the mod reads it;
    /// the last good one while it is unreadable.
    fn follow_frames(&mut self) {
        if let Some(base) = crate::runtime::main_image()
            && let Some(dt) = read::<f32>(base + CAMERA_DT)
            && (1.0 / 240.0..=0.1).contains(&f64::from(dt))
        {
            self.frame_s = f64::from(dt);
        }
    }

    /// In the world (not a menu, by the title's actions) for
    /// `PATCH_SETTLE_S`: the look scale kept applied and the look speed's
    /// tuning hooked.
    fn follow_title(&mut self, now: f64) {
        if now < self.next_state {
            return;
        }
        self.next_state = now + STATE_EVERY_S;
        let play = self.actions.active(MOVE_UP_ONLY) == Some(true);
        self.vehicle = play && self.actions.active(VEH_ACCELERATE) == Some(true);
        if !play {
            self.in_world_since = None;
            return;
        }
        let since = *self.in_world_since.get_or_insert(now);
        if now - since < PATCH_SETTLE_S || now < self.next_patch_check {
            return;
        }
        self.next_patch_check = now + PATCH_CHECK_S;
        self.keep_look_scale();
        if !self.hooked
            && let Some(base) = crate::runtime::main_image()
        {
            self.hooked = true;
            hook_look_speed(base);
        }
    }

    /// The look actions' scale, raised as the mod's look patch does; the
    /// models follow whatever scale the title has.
    fn keep_look_scale(&mut self) {
        let mut seen = None;
        for id in [LOOK_LR, LOOK_UD] {
            let Some(action) = self.actions.get(id) else {
                self.say_once(format!("look action {id:#x} not in the title's action table"));
                return;
            };
            let at = action + ACTION_SCALE_AT;
            let Some(scale) = read::<f32>(at) else {
                self.say_once(format!("look action {id:#x} at {action:#x}: scale unreadable"));
                return;
            };
            let want = self.look_scale as f32;
            let stock = (scale - 1.0).abs() < 1e-6;
            if want > 0.0 && stock && write_f32(at, want) {
                tracing::info!(action = format_args!("{id:#x}"), scale = want, "mouse look: look scale raised (mod look patch)");
                seen = Some(want);
                continue;
            }
            if want > 0.0 && (scale - want).abs() > 1e-6 {
                self.say_once(format!("look action {id:#x} at {action:#x}: scale reads {scale}, left alone"));
            }
            seen = seen.or(Some(scale));
        }
        if let Some(scale) = seen.map(f64::from).filter(|s| (0.5..=16.0).contains(s))
            && (scale - self.scale_now).abs() > 1e-6
        {
            self.scale_now = scale;
            self.foot = LookModel::new(ON_FOOT_CURVE, ON_FOOT_MAX_SPEEDS, scale);
            self.aim = LookModel::new(AIM_CURVE, AIM_MAX_SPEEDS, scale);
            tracing::info!(scale, "mouse look: the look model follows the title's look scale");
        }
    }

    /// A warning, once per distinct text.
    fn say_once(&mut self, text: String) {
        if !self.said.contains(&text) {
            tracing::warn!("mouse look: {text}");
            self.said.push(text);
        }
    }
}

/// The right stick (x right, y up) for mouse motion `dx`, `dy` (counts since
/// the last poll; down positive), at mouse sensitivity `sens` (1.0: as
/// `LARP_MNK_SPEED` says); the free-aim curve while `aim_held` on foot.
pub(super) fn stick(dx: f32, dy: f32, sens: f32, invert_y: bool, aim_held: bool) -> (f32, f32) {
    let mut look = LOOK.lock().unwrap_or_else(|e| e.into_inner());
    let now = look.start.elapsed().as_secs_f64();
    look.follow_frames();
    look.follow_title(now);
    let dy = if invert_y { -dy } else { dy };
    let sens = if sens.is_finite() && sens > 0.0 { f64::from(sens) } else { 1.0 };
    let deg_per_count = look.foot.max_rate() / look.speed * sens;
    let frame_s = look.frame_s;
    let look = &mut *look;
    let model = if aim_held && !look.vehicle { &look.aim } else { &look.foot };
    // The sender works right and down positive; the pad is up positive.
    let (rx, ry) = look.sender.step(now, f64::from(dx), f64::from(dy), deg_per_count, model, frame_s);
    (rx as f32, -ry as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Degrees a second the models are checked over: slow aim to fast sweeps.
    const RATES: [f64; 6] = [5.0, 20.0, 60.0, 120.0, 200.0, 260.0];

    #[test]
    fn the_stick_for_a_turn_rate_turns_the_camera_at_that_rate() {
        for scale in [1.0, 3.0] {
            for (name, model) in [
                ("on foot", LookModel::new(ON_FOOT_CURVE, ON_FOOT_MAX_SPEEDS, scale)),
                ("aiming", LookModel::new(AIM_CURVE, AIM_MAX_SPEEDS, scale)),
            ] {
                for want in RATES.into_iter().filter(|&r| r < model.max_rate()) {
                    let (sx, sy) = model.stick(want, 0.0);
                    let (got, _) = model.rate(sx, sy);
                    assert!((got - want).abs() < 0.01 * want, "{name}, scale {scale}: asked {want} deg/s, turns {got}");
                }
            }
        }
    }

    #[test]
    fn a_steady_mouse_gives_a_steady_stick_and_stillness_gives_none() {
        let model = LookModel::new(ON_FOOT_CURVE, ON_FOOT_MAX_SPEEDS, 1.0);
        let mut sender = LookSender::default();
        let (poll_s, frame_s, counts_per_poll) = (0.002, 1.0 / 30.0, 4.0);
        let deg_per_count = model.max_rate() / 16000.0;
        let mut last = (0.0, 0.0);
        for i in 0..200 {
            last = sender.step(f64::from(i) * poll_s, counts_per_poll, 0.0, deg_per_count, &model, frame_s);
        }
        let want = deg_per_count * counts_per_poll / poll_s;
        let (got, _) = model.rate(last.0, last.1);
        assert!((got - want).abs() < 0.02 * want, "steady motion of {want} deg/s turns {got}");
        let after = 200.0 * poll_s + frame_s + poll_s;
        assert_eq!(sender.step(after, 0.0, 0.0, deg_per_count, &model, frame_s), (0.0, 0.0));
    }
}
