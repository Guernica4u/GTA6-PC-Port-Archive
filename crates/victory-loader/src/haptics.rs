//! DualSense haptics and speaker (`VICTORY_DUALSENSE=1`): the PS5 build's
//! haptic sounds on the controller's actuators, and its pad-speaker sounds on
//! the controller's speaker.
//!
//! Sounds meant for the pad's actuators carry effect route 7, which both
//! builds' mixers send to the `PadHaptics` mix group. A mix group is one of
//! the title's software submixes: per channel, a buffer of 256 floats each
//! mixer frame (pointers at group+0x670, channel count at group+0x7d0). The
//! PS5 build hands that stereo submix to its pad's haptics port; the Xbox
//! build makes the same group but gives it no output (no sends, nothing at
//! group+0x7b0), so it reaches no speaker.
//!
//! A hook in front of the mixer's per-group output step (`0x144e59960`, run
//! on the title's mixer thread once per frame for each live group) copies the
//! group's channels into a ring; a thread of ours plays the ring on the
//! controller's 4-channel USB audio endpoint, "Speakers (DualSense Wireless
//! Controller)", through WASAPI in shared mode. `PadHaptics` goes to channels
//! 3 and 4 (the actuators).
//!
//! The sounds behind the title's own "Controller Speaker" setting carry effect
//! route 6. The PS5 build sends route 6 to a mono `Pad` mix group, which feeds
//! only its pad's speaker port. The Xbox build never creates `Pad`, so its
//! route lookup (`0x4de7250`) returns 0 for route 6 and those sounds fall back
//! into the normal mix and play on the TV.
//!
//! `VICTORY_DUALSENSE_SPEAKER=1` (off by default) recreates the PS5 routing:
//! at the group-creation hook it makes the same mono `Pad` group with the
//! title's own `0x14180e380`, puts it on the mixer's render list, and patches
//! the route-6 jump-table entry (`0x674f470`, index 4) to return its index.
//! The Xbox mixer also rewrites a route-6 voice to route 2 (`SFX Mix`, the TV)
//! before it looks the route up (`mov edi, 2` at `0x4de69cf`) and has a
//! route-6 special branch (`0x4de6bc0`); both are patched to keep those voices
//! on route 6, so the voice is mixed into `Pad` itself. The group is then
//! played on channels 1 and 2, exactly as `PadHaptics` goes to 3 and 4.
//! Because the sounds move to a group with no TV output, they leave the TV
//! instead of being copied.
//!
//! The routing is only live while the speaker stream plays. Until the player
//! has a stream on the controller's audio endpoint, the stub returns the Xbox
//! build's fall-through (0) and the `SFX Mix` remap and the special branch are
//! the title's own, so the pad-speaker sounds stay on the TV. A pad or
//! endpoint that disappears puts all three back the same way, and
//! `VICTORY_DUALSENSE_SPEAKER=1` with no DualSense at all never takes the
//! sounds off the TV.
//!
//! `VICTORY_DUALSENSE_SPEAKER_SCANNER=1` adds the cop scanner, which is what
//! the PS5 build's "Controller Cop Scanner" toggle does. The scanner is
//! positional, so rerouting its effect routes into `Pad` leaves it silent
//! (`Pad` has none of the scanner bus's graph connections); the loader instead
//! captures its own `ScannerPos`/`ScannerFE` buses while the speaker stream
//! plays, which keeps the scanner on the TV and also plays it on the
//! controller speaker.
//!
//! A second hook at the group-creation function (`0x14180e380`) adds the
//! `Pad` group when the title creates `PadHaptics`.
//!
//! Gain: the title's audio settings give haptics +14 dB on PC with a PS5
//! controller (`Haptics_PC_With_PS5_Controller_Gain`, our case: Windows
//! audio to the controller) and +20 dB on the PS5 (`Haptics_PS5_Gain`); the
//! Xbox build applies neither. The default is +8 dB: in play the group peaks
//! around -5 dBFS, so +14 clips the loudest events, and +8 felt right on a
//! wired pad. `VICTORY_HAPTICS_GAIN_DB` overrides it.
//! `VICTORY_DUALSENSE_SPEAKER_GAIN_DB` does the same for the speaker (default
//! 10 dB). `VICTORY_HAPTICS_LOG=1` logs the levels and frame counts every few
//! seconds.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

/// The mixer's per-group output step (title offset) and its first 17 bytes
/// (`push rsi; push rdi; push rbx; sub rsp, 0xa0; mov rsi, [rcx+0x7b0]`, all
/// position independent).
const OUTPUT_STEP: usize = 0x4e5_9960;
const OUTPUT_PROLOGUE: [u8; 17] = [
    0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xa0, 0x00, 0x00, 0x00, 0x48, 0x8b, 0xb1, 0xb0, 0x07, 0x00,
    0x00,
];
/// The mix-group creation function (`0x14180e380`) and its first 12 bytes
/// (`push r15; push r14; push rsi; push rdi; push rbp; push rbx; sub rsp, 0x38`).
const GROUP_CREATE: usize = 0x0180_e380;
const GROUP_CREATE_PROLOGUE: [u8; 12] = [
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38,
];
/// The effect-route lookup (`0x4de7250`) and its jump table for routes 2..14
/// (`0x674f470`, one i32 displacement per route, relative to the table).
/// Route 7 returns the `PadHaptics` index; route 6, the PS5 build's pad-speaker
/// route, falls through and returns 0, so those sounds stay in the normal mix
/// (the TV). The PS5 build creates a mono `Pad` group and sends route 6 there.
const ROUTE_LOOKUP: usize = 0x4de_7250;
const ROUTE_TABLE: usize = 0x674_f470;
const ROUTE_FIRST: usize = 2;
const ROUTE_FALLBACK: usize = 0x4de_7317;
/// The effect route the PS5 build sends to the pad speaker.
const PAD_EFFECT_ROUTE: usize = 6;
/// Where the Xbox mixer turns a route-6 voice into a route-2 (`SFX Mix`)
/// voice (`mov edi, 2` at `0x4de69cf`; the immediate starts here), and the
/// route-6 special branch in the mixer (`je 0x4de6fbc` at `0x4de6bc0`). The
/// PS5 build keeps such voices on route 6, which reaches `Pad`; leaving the
/// Xbox remap in place mixes them into `SFX Mix` (the TV) instead.
const PAD_REMAP: usize = 0x4de_69d0;
const PAD_REMAP_FROM: u32 = 2;
const PAD_BRANCH: usize = 0x4de_6bc0;
const PAD_BRANCH_EXPECTED: [u8; 6] = [0x0f, 0x84, 0xf6, 0x03, 0x00, 0x00];
/// The mono mix-bus setup the title runs right after creating `HdSt`,
/// `ScannerPos` and the other routed groups (`0x83fcd0`: index, channel count,
/// flag). A group created without it crashes the mixer when a positional
/// voice is mixed into it.
const GROUP_CHAN_SETUP: usize = 0x83f_cd0;
/// The PS5 build's controller-speaker mix group.
const PAD_NAME: &[u8] = b"Pad\0";
/// Lower-case joaat of `Pad`, the name hash the title stores at group+0x810.
const PAD_HASH: u32 = 0x4a0c_ad48;
/// The mix group manager (a pointer, title offset) and the `PadHaptics`
/// group's index (u16, a field of the title's audio engine object).
const MANAGER: usize = 0xa92_4088;
const PAD_HAPTICS_ID: usize = 0xaa3_6944;
/// The `SFX Mix` and cop-scanner group indices (u16). `SFX Mix` renders after
/// the buses that send into it, which is where they are captured; a group
/// that has not been created yet holds 0xffff.
const SFX_MIX_ID: usize = 0xaa3_6932;
const SCANNER_FE_ID: usize = 0xaa3_692e;
const SCANNER_POS_ID: usize = 0xaa3_6930;
/// In the manager: group count (u32) and the groups (pointer).
const GROUP_COUNT: usize = 0x14;
const GROUPS: usize = 0x18;
const GROUP_SIZE: usize = 0x820;
/// In a group: channel buffer pointers, channel count, and its creation index.
const GROUP_BUFFERS: usize = 0x670;
const GROUP_CHANNELS: usize = 0x7d0;
/// In a group: its creation index and its name hash (both u32; the creator
/// writes the index with a 32-bit store).
const GROUP_INDEX: usize = 0x7d4;
const GROUP_HASH: usize = 0x810;
/// In the manager: the list of groups the mixer renders each frame, its count,
/// and the "list changed" flag the title sets when it appends to it.
const ACTIVE_LIST: usize = 0x1240;
const ACTIVE_COUNT: usize = 0x12d0;
const ACTIVE_DIRTY: usize = 0x1558;
/// A guard against running off the end of the title's activelist storage.
const ACTIVE_MAX: usize = 1024;

/// Samples per channel in a mixer frame.
const FRAME: usize = 256;
/// The mixer's and the controller's rate.
const RATE: u32 = 48_000;
/// Ring capacity in stereo frames (~85 ms); older audio is dropped beyond it.
const RING: usize = 4096;
/// Most frames kept waiting for the player (~43 ms).
const BACKLOG: usize = 2048;
const DEFAULT_HAPTICS_GAIN_DB: f32 = 8.0;
const DEFAULT_SPEAKER_GAIN_DB: f32 = 10.0;

static IMAGE: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static CREATE_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
/// Whether effect route 6 is sent to the `Pad` group (the controller speaker).
static PAD_ROUTE_ON: AtomicBool = AtomicBool::new(false);
/// Whether the cop-scanner buses are captured to the controller speaker too.
static SCANNER_ON: AtomicBool = AtomicBool::new(false);
/// The `Pad` group's creation index, or `u32::MAX` until it exists.
static PAD_INDEX: AtomicU32 = AtomicU32::new(u32::MAX);
/// The manager the current `Pad` group belongs to.
static PAD_MANAGER: AtomicUsize = AtomicUsize::new(0);
/// The immediate of the route-6 stub, where the `Pad` group's index is written.
static PAD_STUB: AtomicUsize = AtomicUsize::new(0);
/// Whether a stream of ours is playing on the controller's audio endpoint now;
/// the route-6 voices only leave the TV while one plays.
static PLAYING: AtomicBool = AtomicBool::new(false);
static LOG: AtomicBool = AtomicBool::new(false);
/// Linear gains, as f32 bits.
static HAPTICS_GAIN: AtomicU32 = AtomicU32::new(0);
static SPEAKER_GAIN: AtomicU32 = AtomicU32::new(0);
/// Whether the speaker path is asked for.
static SPEAKER_ON: AtomicBool = AtomicBool::new(false);

/// Stereo frames from the mixer to the player.
struct Ring {
    data: Box<[[f32; 2]]>,
    start: usize,
    len: usize,
    /// For the log: mixer frames seen, frames dropped, peak before gain.
    frames: u64,
    dropped: u64,
    peak: f32,
}

impl Ring {
    fn new(capacity: usize) -> Self {
        Self {
            data: vec![[0.0; 2]; capacity].into_boxed_slice(),
            start: 0,
            len: 0,
            frames: 0,
            dropped: 0,
            peak: 0.0,
        }
    }

    fn push(&mut self, left: &[f32], right: &[f32]) {
        let cap = self.data.len();
        for (&l, &r) in left.iter().zip(right) {
            if self.len == cap {
                self.start = (self.start + 1) % cap;
                self.len -= 1;
                self.dropped += 1;
            }
            self.data[(self.start + self.len) % cap] = [l, r];
            self.len += 1;
            self.peak = self.peak.max(l.abs()).max(r.abs());
        }
        self.frames += 1;
    }

    /// Takes up to `out.len()` frames; returns how many.
    fn pop_into(&mut self, out: &mut [[f32; 2]]) -> usize {
        let n = out.len().min(self.len);
        let cap = self.data.len();
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = self.data[(self.start + i) % cap];
        }
        self.start = (self.start + n) % cap;
        self.len -= n;
        n
    }

    /// Drops the oldest frames beyond `max`, so latency stays bounded when
    /// the mixer runs a little faster than the controller.
    fn trim(&mut self, max: usize) {
        if self.len > max {
            let extra = self.len - max;
            self.start = (self.start + extra) % self.data.len();
            self.len = max;
            self.dropped += extra as u64;
        }
    }

    fn clear(&mut self) {
        self.start = 0;
        self.len = 0;
    }
}

struct Rings {
    haptics: Ring,
    /// One ring per selected group, so several groups can be summed on
    /// playback without needing a shared frame boundary on the mixer thread.
    speaker: Vec<(usize, Ring)>,
}

static RINGS: Mutex<Option<Rings>> = Mutex::new(None);

fn rings() -> std::sync::MutexGuard<'static, Option<Rings>> {
    RINGS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Writes the haptics and speaker frames into `out`, an interleaved buffer of
/// `channels` channels. The speaker is on channels 1 and 2, the haptics on 3
/// and 4 when the endpoint has them; every other channel is zero. The
/// controller's speaker is mono and
/// is fed from the right source channel, so the speaker downmix goes to both
/// of its channels. Either stream may be shorter than the other; the missing
/// frames are silence.
fn interleave(
    haptics: &[[f32; 2]],
    speaker: &[[f32; 2]],
    haptics_gain: f32,
    speaker_gain: f32,
    channels: usize,
    out: &mut [f32],
) {
    out.fill(0.0);
    if channels < 2 {
        return;
    }
    let frames = haptics.len().max(speaker.len());
    for (i, o) in out.chunks_exact_mut(channels).take(frames).enumerate() {
        let s = speaker.get(i).copied().unwrap_or([0.0; 2]);
        let h = haptics.get(i).copied().unwrap_or([0.0; 2]);
        let mono = ((s[0] + s[1]) * 0.5 * speaker_gain).clamp(-1.0, 1.0);
        o[0] = mono;
        o[1] = mono;
        if channels >= 4 {
            o[2] = (h[0] * haptics_gain).clamp(-1.0, 1.0);
            o[3] = (h[1] * haptics_gain).clamp(-1.0, 1.0);
        }
    }
}

fn gain_from_env(name: &str, default: f32) -> f32 {
    let db = std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|db| db.is_finite())
        .unwrap_or(default);
    10f32.powf(db / 20.0)
}

/// A group's index field (a u16 in the title's audio engine object), resolved
/// to the group's address, once the group exists.
///
/// # Safety
/// The title's image is mapped at `base`.
unsafe fn group_by_id(base: usize, id_offset: usize) -> Option<usize> {
    // SAFETY: globals of the mapped image; the manager and its groups are the
    // title's, alive while its mixer runs.
    unsafe {
        let manager = std::ptr::read_volatile((base + MANAGER) as *const usize);
        if manager == 0 {
            return None;
        }
        let id = std::ptr::read_volatile((base + id_offset) as *const u16);
        let count = std::ptr::read_volatile((manager + GROUP_COUNT) as *const u32);
        let groups = std::ptr::read_volatile((manager + GROUPS) as *const usize);
        (id != 0xffff && u32::from(id) < count && groups != 0)
            .then(|| groups + usize::from(id) * GROUP_SIZE)
    }
}

/// A group by the index logged at its creation.
///
/// # Safety
/// The title's image is mapped at `base`.
unsafe fn group_by_index(base: usize, index: usize) -> Option<usize> {
    // SAFETY: globals of the mapped image; the manager and its groups are the
    // title's, alive while its mixer runs.
    unsafe {
        let manager = std::ptr::read_volatile((base + MANAGER) as *const usize);
        if manager == 0 {
            return None;
        }
        let count = std::ptr::read_volatile((manager + GROUP_COUNT) as *const u32) as usize;
        let groups = std::ptr::read_volatile((manager + GROUPS) as *const usize);
        (index < count && groups != 0).then(|| groups + index * GROUP_SIZE)
    }
}

/// Adds `group` to the mixer's render list so the title mixes and calls its
/// output step, which it otherwise skips when no controller-speaker output
/// device exists.
///
/// # Safety
/// The title's manager and its render list are alive on the mixer thread.
unsafe fn activate(base: usize, group: usize) -> bool {
    // SAFETY: globals and fields of the mapped title, as in `group_by_id`.
    unsafe {
        let manager = std::ptr::read_volatile((base + MANAGER) as *const usize);
        if manager == 0 {
            return false;
        }
        let count_ptr = (manager + ACTIVE_COUNT) as *mut u32;
        let count = std::ptr::read_volatile(count_ptr) as usize;
        let list = (manager + ACTIVE_LIST) as *mut usize;
        for i in 0..count {
            if std::ptr::read_volatile(list.add(i)) == group {
                return false;
            }
        }
        if count >= ACTIVE_MAX {
            tracing::warn!(
                count,
                "audio: render list is unexpectedly large, not forcing the bus"
            );
            return false;
        }
        std::ptr::write_volatile(list.add(count), group);
        std::ptr::write_volatile(count_ptr, (count + 1) as u32);
        std::ptr::write_volatile((manager + ACTIVE_DIRTY) as *mut u8, 1);
        tracing::info!(
            group = format_args!("{group:#x}"),
            count = count + 1,
            "audio: put the controller-speaker bus on the mixer's render list"
        );
        true
    }
}

/// Creates the PS5 build's mono `Pad` group and points effect route 6 at it.
/// The Xbox build never makes this group, so route-6 sounds (the controller
/// speaker's phone, radio, GPS and mini-game audio) fall back into the normal
/// mix and play on the TV.
///
/// # Safety
/// Called on the thread that owns the title's mixer manager, from the
/// group-creation hook, after the manager and its group array are live.
unsafe fn create_pad_group(base: usize, manager: usize) {
    if !PAD_ROUTE_ON.load(Ordering::Relaxed) || base == 0 || manager == 0 {
        return;
    }
    // Keep the group across a re-created `PadHaptics` while it is still the
    // group we made; recreate it if the manager was rebuilt.
    if PAD_MANAGER.load(Ordering::Relaxed) == manager {
        let index = PAD_INDEX.load(Ordering::Relaxed);
        if index != u32::MAX {
            // SAFETY: as `group_by_index`; the group, if present, is live.
            if let Some(group) = unsafe { group_by_index(base, index as usize) } {
                // SAFETY: the name hash field of a live title group.
                let hash = unsafe { std::ptr::read_volatile((group + GROUP_HASH) as *const u32) };
                if hash == PAD_HASH {
                    return;
                }
            }
        }
    }
    let trampoline = CREATE_TRAMPOLINE.load(Ordering::Relaxed);
    if trampoline == 0 {
        return;
    }
    // SAFETY: the trampoline runs the displaced prologue and the rest of the
    // title's group-creation function. Mono, like the PS5 build's `Pad`.
    let group = unsafe {
        std::mem::transmute::<
            usize,
            unsafe extern "system" fn(usize, *const u8, u32, u8, u32, u32) -> usize,
        >(trampoline)(manager, PAD_NAME.as_ptr(), 1, 1, 0, 0xffff_ffff)
    };
    if group == 0 {
        return;
    }
    // SAFETY: fields of the group the title just made.
    let index = unsafe { std::ptr::read_volatile((group + GROUP_INDEX) as *const u32) };
    // SAFETY: the title's own mono mix-bus setup, exactly as `HdSt` and
    // `ScannerPos` get it. Without it the mixer faults when a positional
    // voice (cop scanner, radio) is mixed into the group.
    unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(u32, u32, u8)>(
            base + GROUP_CHAN_SETUP,
        )(index, 1, 1)
    };
    PAD_MANAGER.store(manager, Ordering::Relaxed);
    PAD_INDEX.store(index, Ordering::Relaxed);
    // SAFETY: the title's manager and render list are live on this thread.
    let active = unsafe { activate(base, group) };
    // The group exists now: point route 6 at it if a stream already plays,
    // and leave the Xbox routing alone otherwise.
    #[cfg(windows)]
    set_pad_route(PLAYING.load(Ordering::Relaxed));
    tracing::info!(
        index,
        group = format_args!("{group:#x}"),
        active,
        route = PAD_EFFECT_ROUTE,
        "audio: created the pad-speaker mix group; its effect route reaches it while the speaker plays"
    );
}

/// The `PadHaptics` group, once the title has made it.
///
/// # Safety
/// The title's image is mapped at `base`.
unsafe fn pad_haptics_group(base: usize) -> Option<usize> {
    // SAFETY: as `group_by_id`.
    unsafe { group_by_id(base, PAD_HAPTICS_ID) }
}

#[derive(Clone, Copy)]
enum Target {
    Haptics,
    Speaker,
}

/// In front of the mixer's per-group output step.
unsafe extern "system" fn output_step(group: usize) {
    let base = IMAGE.load(Ordering::Relaxed);
    // SAFETY: the title's group, on its mixer thread, after the frame's mix and effects.
    unsafe {
        // The group we created for the PS5 build's pad-speaker route. It is a
        // normal active group, so take its own output step, once per frame.
        // Nothing plays it (and the route is the title's own) unless our
        // stream is live, in which case the TV is not missing anything.
        let playing = PLAYING.load(Ordering::Relaxed);
        let pad = if PAD_INDEX.load(Ordering::Relaxed) != u32::MAX {
            group_by_index(base, PAD_INDEX.load(Ordering::Relaxed) as usize)
        } else {
            None
        };
        if SPEAKER_ON.load(Ordering::Relaxed) && playing && pad == Some(group) {
            take(group, Target::Speaker);
        }
        // The cop scanner is captured at `SFX Mix`, which the engine renders
        // after its children (they all send into it): once per frame, with
        // this frame's buffers complete.
        if SPEAKER_ON.load(Ordering::Relaxed)
            && playing
            && SCANNER_ON.load(Ordering::Relaxed)
            && group_by_id(base, SFX_MIX_ID) == Some(group)
        {
            for id in [SCANNER_POS_ID, SCANNER_FE_ID] {
                if let Some(other) = group_by_id(base, id) {
                    take(other, Target::Speaker);
                }
            }
        }
        if pad_haptics_group(base) == Some(group) {
            take(group, Target::Haptics);
        }
        let original = TRAMPOLINE.load(Ordering::Relaxed);
        std::mem::transmute::<usize, unsafe extern "system" fn(usize)>(original)(group);
    }
}

/// The group-creation hook: adds the pad-speaker group once the title has
/// created `PadHaptics`.
unsafe extern "system" fn group_create(
    manager: usize,
    name: *const u8,
    channels: u32,
    flag: u8,
    arg5: u32,
    arg6: u32,
) -> usize {
    let original = CREATE_TRAMPOLINE.load(Ordering::Relaxed);
    // SAFETY: calling the displaced prologue and the rest of the title's
    // function with its own arguments.
    let group = unsafe {
        std::mem::transmute::<
            usize,
            unsafe extern "system" fn(usize, *const u8, u32, u8, u32, u32) -> usize,
        >(original)(manager, name, channels, flag, arg5, arg6)
    };
    if group != 0 && !name.is_null() {
        // SAFETY: `name` is the title's NUL-terminated group name, valid for
        // this call.
        let text = unsafe {
            let mut len = 0;
            while len < 96 && *name.add(len) != 0 {
                len += 1;
            }
            std::str::from_utf8(std::slice::from_raw_parts(name, len)).unwrap_or("")
        };
        // The title creates `PadHaptics` near the end of its group setup. Add
        // the PS5 build's `Pad` group here: the manager is live, and appending
        // it now leaves every existing group index alone.
        if text.eq_ignore_ascii_case("PadHaptics") {
            // SAFETY: the title's manager is live on this thread.
            unsafe {
                create_pad_group(IMAGE.load(Ordering::Relaxed), manager);
            }
        }
    }
    group
}

/// Copies the group's frame into one of the rings.
///
/// # Safety
/// `group` is one of the title's mix groups, during its output step.
unsafe fn take(group: usize, target: Target) {
    // SAFETY: fields of the title's group; its buffers hold FRAME floats each.
    unsafe {
        let channels = std::ptr::read_volatile((group + GROUP_CHANNELS) as *const u32) as usize;
        let buffers = (group + GROUP_BUFFERS) as *const *const f32;
        if channels == 0 {
            return;
        }
        let left = *buffers;
        let right = if channels >= 2 { *buffers.add(1) } else { left };
        if left.is_null() || right.is_null() {
            return;
        }
        let left = std::slice::from_raw_parts(left, FRAME);
        let right = std::slice::from_raw_parts(right, FRAME);
        let mut guard = rings();
        let Some(state) = guard.as_mut() else {
            return;
        };
        match target {
            Target::Haptics => state.haptics.push(left, right),
            Target::Speaker => {
                if let Some((_, ring)) = state.speaker.iter_mut().find(|(g, _)| *g == group) {
                    ring.push(left, right);
                } else {
                    let mut ring = Ring::new(RING);
                    ring.push(left, right);
                    state.speaker.push((group, ring));
                }
            }
        }
    }
}

/// A 12-byte absolute jump (`mov rax, imm64; jmp rax`).
#[cfg(windows)]
pub(crate) fn jump(to: usize) -> [u8; 12] {
    let mut j = [0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xe0];
    j[2..10].copy_from_slice(&(to as u64).to_le_bytes());
    j
}

/// Finds a run of at least 16 `int3` padding bytes near `at`, inside
/// `[base, base + size)`, and returns its address. A short function prologue
/// (under 12 bytes) needs a relay there for the absolute jump.
///
/// Only a run that directly follows a `ret` (0xC3) is accepted: padding after
/// a function is real padding, while a lone `0xCC` after a branch opcode is
/// that branch's displacement byte. A cave on such a byte corrupts the
/// branch.
///
/// # Safety
/// The image at `base` is mapped and never executes the padding.
#[cfg(windows)]
unsafe fn find_code_cave(at: usize, base: usize, size: usize) -> Option<usize> {
    const REACH: usize = 8 * 1024 * 1024;
    const NEED: usize = 16;
    let end = base.checked_add(size)?;
    let low = at.saturating_sub(REACH).max(base);
    let high = at.saturating_add(REACH).min(end.saturating_sub(NEED));
    let mut best: Option<(usize, usize)> = None;
    let mut addr = low.max(base + 1);
    while addr < high {
        let mut run = 0usize;
        while run < NEED && (addr + run) < end {
            // SAFETY: inside the mapped image, which stays mapped.
            if unsafe { std::ptr::read_volatile((addr + run) as *const u8) } != 0xcc {
                break;
            }
            run += 1;
        }
        // SAFETY: `addr` is above `base`, so the preceding byte is mapped.
        let after_ret = unsafe { std::ptr::read_volatile((addr - 1) as *const u8) } == 0xc3;
        if run == NEED && after_ret {
            let distance = addr.abs_diff(at);
            if best.is_none_or(|(d, _)| distance < d) {
                best = Some((distance, addr));
            }
            addr += NEED;
        } else {
            addr += 1;
        }
    }
    best.map(|(_, cave)| cave)
}

/// Replaces `prologue` at `at` with a jump to `hook`, and returns a
/// trampoline that runs the displaced prologue and jumps back. The displaced
/// bytes must not contain a RIP-relative reference, because the trampoline
/// runs them at another address.
///
/// # Safety
/// `at` is inside the mapped image, its first bytes are `prologue`, and
/// nothing of it runs yet.
#[cfg(windows)]
pub(crate) unsafe fn install_hook(
    at: usize,
    prologue: &[u8],
    hook: usize,
    base: usize,
    size: usize,
) -> Option<usize> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
        VirtualAlloc, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if prologue.len() < 5 {
        return None;
    }
    // SAFETY: inside the mapped image (checked by the caller); nothing runs yet.
    let found = unsafe { std::slice::from_raw_parts(at as *const u8, prologue.len()) };
    if found != prologue {
        return None;
    }
    // SAFETY: a fresh writable page of our own for the trampoline, switched to
    // RX after writing.
    let trampoline = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            64,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    }
    .cast::<u8>();
    if trampoline.is_null() {
        return None;
    }
    // SAFETY: our page: the displaced prologue, then a jump back after it,
    // then mark RX and flush the instruction cache.
    unsafe {
        std::ptr::copy_nonoverlapping(prologue.as_ptr(), trampoline, prologue.len());
        let back = jump(at + prologue.len());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(prologue.len()), back.len());
        let mut old_tramp = 0;
        if VirtualProtect(trampoline.cast(), 64, PAGE_EXECUTE_READ, &mut old_tramp) == 0 {
            return None;
        }
        FlushInstructionCache(GetCurrentProcess(), trampoline.cast(), 64);
    }
    let mut patch = [0x90u8; 32];
    let patch = &mut patch[..prologue.len()];
    let mut old = 0;
    if prologue.len() >= 12 {
        patch[..12].copy_from_slice(&jump(hook));
    } else {
        // The prologue is too short for the 12-byte absolute jump. Put that
        // jump in a nearby code cave and reach it with a 5-byte relative jump.
        // SAFETY: the cave is `int3` padding inside the mapped image.
        let cave = unsafe { find_code_cave(at, base, size) }?;
        let offset = cave as i64 - (at as i64 + 5);
        let offset = i32::try_from(offset).ok()?;
        let mut cave_old = 0;
        unsafe {
            if VirtualProtect(cave as *const _, 12, PAGE_EXECUTE_READWRITE, &mut cave_old) == 0 {
                return None;
            }
            std::ptr::copy_nonoverlapping(jump(hook).as_ptr(), cave as *mut u8, 12);
            VirtualProtect(cave as *const _, 12, cave_old, &mut cave_old);
            FlushInstructionCache(GetCurrentProcess(), cave as *const _, 12);
        }
        patch[0] = 0xe9;
        patch[1..5].copy_from_slice(&offset.to_le_bytes());
    }
    // SAFETY: the title's function head (checked above), made writable for the write and put back.
    unsafe {
        if VirtualProtect(
            at as *const _,
            patch.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        ) == 0
        {
            return None;
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, patch.len());
        VirtualProtect(at as *const _, patch.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, patch.len());
    }
    Some(trampoline as usize)
}

/// Points effect route 6 at a small stub that returns the `Pad` group's index.
/// It is installed with the stub returning 0 (the Xbox build's fall-through),
/// so the routing only changes when a stream plays ([`set_pad_route`]).
///
/// # Safety
/// The image of `size` bytes at `base` is mapped and nothing of it runs yet.
#[cfg(windows)]
unsafe fn install_pad_route(base: usize, size: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    let table = base.checked_add(ROUTE_TABLE)?;
    let entry = table + (PAD_EFFECT_ROUTE - ROUTE_FIRST) * 4;
    let remap = base.checked_add(PAD_REMAP)?;
    let branch = base.checked_add(PAD_BRANCH)?;
    if PAD_BRANCH + PAD_BRANCH_EXPECTED.len() > size || PAD_REMAP + 4 > size {
        return None;
    }
    // Check every site before writing any of them, so a different build
    // leaves the mixer exactly as it was.
    // SAFETY: all three sites are inside the mapped image.
    let (original, from_remap, branch_bytes) = unsafe {
        (
            std::ptr::read_unaligned(entry as *const i32),
            std::ptr::read_unaligned(remap as *const u32),
            std::slice::from_raw_parts(branch as *const u8, PAD_BRANCH_EXPECTED.len()),
        )
    };
    let expected = i32::try_from(ROUTE_FALLBACK as i64 - ROUTE_TABLE as i64).ok()?;
    if original != expected
        || from_remap != PAD_REMAP_FROM
        || branch_bytes != PAD_BRANCH_EXPECTED.as_slice()
    {
        return None;
    }
    // SAFETY: an `int3` cave near the route lookup, inside the mapped image.
    let cave = unsafe { find_code_cave(base + ROUTE_LOOKUP, base, size) }?;
    let displacement = i32::try_from(cave as i64 - table as i64).ok()?;
    let write = |at: usize, bytes: &[u8]| -> bool {
        let mut old = 0;
        // SAFETY: each site is inside the mapped image, made writable for the write and put back.
        unsafe {
            if VirtualProtect(
                at as *const _,
                bytes.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old,
            ) == 0
            {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
            VirtualProtect(at as *const _, bytes.len(), old, &mut old);
        }
        true
    };
    // The stub returns the old fall-through of 0 until the speaker plays; the
    // title's own remap and route-6 branch stay in place until then.
    if !write(cave, &route_stub(0)) || !write(entry, &displacement.to_le_bytes()) {
        return None;
    }
    Some(cave + 1)
}

/// The route-6 stub: `mov eax, index; ret`.
fn route_stub(index: u32) -> [u8; 6] {
    let i = index.to_le_bytes();
    [0xb8, i[0], i[1], i[2], i[3], 0xc3]
}

/// Points effect route 6 at the `Pad` group while `active`, and puts the Xbox
/// build's routing back while it is not: the `SFX Mix` remap, the route-6
/// special branch and the lookup's fall-through. With the switch on but no
/// controller (or no audio endpoint) the pad-speaker sounds therefore stay on
/// the TV instead of moving to a group nothing plays.
#[cfg(windows)]
fn set_pad_route(active: bool) {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let stub = PAD_STUB.load(Ordering::Relaxed);
    let base = IMAGE.load(Ordering::Relaxed);
    let index = PAD_INDEX.load(Ordering::Relaxed);
    if stub == 0 || base == 0 {
        return;
    }
    let active = active && SPEAKER_ON.load(Ordering::Relaxed) && index != u32::MAX;
    let write = |at: usize, bytes: &[u8]| -> bool {
        let mut old = 0;
        // SAFETY: a site inside the mapped title image, made writable for the
        // write and put back.
        unsafe {
            if VirtualProtect(
                at as *const _,
                bytes.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old,
            ) == 0
            {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
            VirtualProtect(at as *const _, bytes.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
        }
        true
    };
    // The remap and the branch first, then the index the stub returns.
    let remap = if active {
        PAD_EFFECT_ROUTE as u32
    } else {
        PAD_REMAP_FROM
    };
    let branch: &[u8] = if active {
        &[0x90; 6]
    } else {
        &PAD_BRANCH_EXPECTED
    };
    let index = if active { index } else { 0 };
    if !write(base + PAD_REMAP, &remap.to_le_bytes())
        || !write(base + PAD_BRANCH, branch)
        || !write(stub, &route_stub(index))
    {
        tracing::warn!("audio: could not move effect route 6; it keeps its last routing");
    }
}

/// Tells the mixer whether a stream of ours plays on the controller now; the
/// pad-speaker effects only leave the TV while one does.
#[cfg(windows)]
fn speaker_stream(playing: bool) {
    PLAYING.store(playing, Ordering::Relaxed);
    set_pad_route(playing);
}

/// Puts the hooks in front of the mixer's output step and group creation, and
/// starts the player, when `VICTORY_DUALSENSE` asks for it.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    let on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
    if !on("VICTORY_DUALSENSE") {
        return;
    }
    LOG.store(on("VICTORY_HAPTICS_LOG"), Ordering::Relaxed);
    if OUTPUT_STEP + OUTPUT_PROLOGUE.len() > size
        || GROUP_CREATE + GROUP_CREATE_PROLOGUE.len() > size
    {
        return;
    }
    let speaker_on = crate::dualsense::speaker_enabled();
    // The PS5 build sends effect route 6 to a mono `Pad` group, which feeds
    // only its pad's speaker port. `VICTORY_DUALSENSE_SPEAKER=1` asks for the
    // same routing; off by default, and the route only moves while our stream
    // plays it (see `set_pad_route`).
    let mut pad_route = speaker_on;
    if pad_route {
        match unsafe { install_pad_route(base, size) } {
            Some(stub) => {
                PAD_STUB.store(stub, Ordering::Relaxed);
                tracing::info!(
                    route = PAD_EFFECT_ROUTE,
                    "audio: route-6 sounds are set up to reach the pad-speaker group"
                );
            }
            None => {
                pad_route = false;
                tracing::warn!(
                    "audio: effect route 6 not patched; the pad-speaker sounds stay on the TV"
                );
            }
        }
    }
    PAD_ROUTE_ON.store(pad_route, Ordering::Relaxed);
    SCANNER_ON.store(
        pad_route && on("VICTORY_DUALSENSE_SPEAKER_SCANNER"),
        Ordering::Relaxed,
    );
    SPEAKER_ON.store(pad_route, Ordering::Relaxed);
    // SAFETY: inside the mapped image (checked above); nothing runs yet.
    let output_trampoline = unsafe {
        install_hook(
            base + OUTPUT_STEP,
            &OUTPUT_PROLOGUE,
            output_step as unsafe extern "system" fn(usize) as usize,
            base,
            size,
        )
    };
    let Some(output_trampoline) = output_trampoline else {
        tracing::warn!(
            "audio: not hooked, the mixer's output step is not the expected code (another build?)"
        );
        return;
    };
    let create_trampoline = unsafe {
        install_hook(
            base + GROUP_CREATE,
            &GROUP_CREATE_PROLOGUE,
            group_create as unsafe extern "system" fn(usize, *const u8, u32, u8, u32, u32) -> usize
                as usize,
            base,
            size,
        )
    };
    if create_trampoline.is_none() {
        tracing::warn!("audio: group creation not hooked; the pad-speaker group cannot be created");
    }
    *rings() = Some(Rings {
        haptics: Ring::new(RING),
        speaker: Vec::new(),
    });
    HAPTICS_GAIN.store(
        gain_from_env("VICTORY_HAPTICS_GAIN_DB", DEFAULT_HAPTICS_GAIN_DB).to_bits(),
        Ordering::Relaxed,
    );
    SPEAKER_GAIN.store(
        gain_from_env("VICTORY_DUALSENSE_SPEAKER_GAIN_DB", DEFAULT_SPEAKER_GAIN_DB).to_bits(),
        Ordering::Relaxed,
    );
    TRAMPOLINE.store(output_trampoline, Ordering::Relaxed);
    if let Some(t) = create_trampoline {
        CREATE_TRAMPOLINE.store(t, Ordering::Relaxed);
    }
    IMAGE.store(base, Ordering::Relaxed);
    if let Err(e) = std::thread::Builder::new()
        .name("victory-haptics".into())
        .spawn(player::run)
    {
        tracing::warn!(error = %e, "audio: the player thread did not start");
        return;
    }
    tracing::info!(
        haptics_gain_db = format_args!(
            "{:.1}",
            20.0 * f32::from_bits(HAPTICS_GAIN.load(Ordering::Relaxed)).log10()
        ),
        speaker_gain_db = format_args!(
            "{:.1}",
            20.0 * f32::from_bits(SPEAKER_GAIN.load(Ordering::Relaxed)).log10()
        ),
        speaker = SPEAKER_ON.load(Ordering::Relaxed),
        speaker_scanner = SCANNER_ON.load(Ordering::Relaxed),
        log = LOG.load(Ordering::Relaxed),
        "audio: PadHaptics goes to the DualSense's actuators, the pad-speaker sounds to its speaker (VICTORY_DUALSENSE, VICTORY_DUALSENSE_SPEAKER, VICTORY_DUALSENSE_SPEAKER_SCANNER, VICTORY_DUALSENSE_SPEAKER_GAIN_DB, VICTORY_HAPTICS_LOG)"
    );
}

/// Plays the rings on the controller's audio endpoint.
#[cfg(windows)]
mod player {
    use super::{BACKLOG, HAPTICS_GAIN, LOG, RATE, SPEAKER_GAIN, interleave, rings};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient, IMMDevice,
        IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        STGM_READ,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::core::GUID;

    /// `PKEY_Device_FriendlyName`.
    const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
    /// Buffer asked of WASAPI and how full we keep it (100 ns units / frames).
    const BUFFER_HNS: i64 = 400_000;
    const TARGET_FRAMES: u32 = RATE / 1000 * 25;
    /// `WAVE_FORMAT_IEEE_FLOAT` and `WAVE_FORMAT_EXTENSIBLE`.
    const FLOAT_TAG: u16 = 3;
    const EXTENSIBLE_TAG: u16 = 0xfffe;
    /// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`.
    const FLOAT_SUBTYPE: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    pub fn run() {
        // SAFETY: COM on this thread of ours.
        if let Err(e) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
            tracing::warn!(error = %e, "audio: no COM; not played");
            return;
        }
        let mut announced = false;
        loop {
            // SAFETY: COM calls with parameters built here.
            match unsafe { find() } {
                Ok(Some((device, name))) => {
                    announced = false;
                    // SAFETY: as above.
                    if let Err(e) = unsafe { play(&device, &name) } {
                        tracing::warn!(error = %e, "audio: playback stopped; looking for the controller again");
                    }
                    // Nothing plays the pad-speaker group now: put the
                    // route-6 sounds back on the TV.
                    super::speaker_stream(false);
                }
                Ok(None) if !announced => {
                    tracing::warn!(
                        "audio: no 4-channel DualSense audio endpoint (connect it by USB); looking again every few seconds"
                    );
                    announced = true;
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "audio: could not list audio endpoints"),
            }
            if let Some(state) = rings().as_mut() {
                state.haptics.clear();
                state.speaker.clear();
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }

    /// Whether an endpoint name is the controller's.
    pub(super) fn is_dualsense(name: &str) -> bool {
        name.contains("DualSense") || name.contains("Wireless Controller")
    }

    /// Logs the controller's endpoints once, so a missing one is visible.
    static LISTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// The controller's endpoint: a render endpoint by its name, with 4
    /// channels (or 2, the speaker alone, if that is all the host exposes).
    unsafe fn find() -> windows::core::Result<Option<(IMMDevice, String)>> {
        // SAFETY: COM calls with parameters built here; the property and the
        // mix format are read, then freed.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let list = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let listed = !LISTED.swap(true, Ordering::Relaxed);
            let mut best = None;
            for i in 0..list.GetCount()? {
                let device = list.Item(i)?;
                let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
                    continue;
                };
                let Ok(mut value) = store.GetValue(&FRIENDLY_NAME) else {
                    continue;
                };
                let inner = &value.Anonymous.Anonymous;
                let name = if inner.vt == VT_LPWSTR && !inner.Anonymous.pwszVal.is_null() {
                    inner.Anonymous.pwszVal.to_string().unwrap_or_default()
                } else {
                    String::new()
                };
                let _ = PropVariantClear(&mut value);
                if !is_dualsense(&name) {
                    continue;
                }
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                let format = client.GetMixFormat()?;
                let f = *format;
                let channels = f.nChannels;
                let mask = if f.wFormatTag == EXTENSIBLE_TAG && f.cbSize >= 22 {
                    Some((format as *const u8).add(20).cast::<u32>().read_unaligned())
                } else {
                    None
                };
                CoTaskMemFree(Some(format as *const _));
                if listed {
                    tracing::info!(
                        name = %name,
                        channels,
                        channel_mask = ?mask,
                        "audio: DualSense render endpoint"
                    );
                }
                // Prefer exactly 4 channels (speaker + actuators); a stereo
                // endpoint can still play the speaker.
                let better = match &best {
                    None => true,
                    Some((c, _, _)) => {
                        (channels == 4 && *c != 4)
                            || (*c < 2 && channels >= 2)
                            || (channels > *c && *c < 4)
                    }
                };
                if better {
                    best = Some((channels, device, name));
                }
            }
            Ok(best.map(|(_, device, name)| (device, name)))
        }
    }

    unsafe fn play(device: &IMMDevice, name: &str) -> windows::core::Result<()> {
        // SAFETY: COM calls with parameters built here; the render buffer is
        // written only between `GetBuffer` and `ReleaseBuffer`.
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let f = *format;
            let float = f.wFormatTag == FLOAT_TAG
                || (f.wFormatTag == EXTENSIBLE_TAG && f.cbSize >= 22 && {
                    // WAVEFORMATEXTENSIBLE: SubFormat after the 18-byte header and 6 more bytes.
                    let sub = (format as *const u8)
                        .add(24)
                        .cast::<GUID>()
                        .read_unaligned();
                    sub == FLOAT_SUBTYPE
                });
            let channels = usize::from(f.nChannels);
            let rate = f.nSamplesPerSec;
            let bits = f.wBitsPerSample;
            let tag = f.wFormatTag;
            let mask = if f.wFormatTag == EXTENSIBLE_TAG && f.cbSize >= 22 {
                Some((format as *const u8).add(20).cast::<u32>().read_unaligned())
            } else {
                None
            };
            let result =
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, BUFFER_HNS, 0, format, None);
            CoTaskMemFree(Some(format as *const _));
            result?;
            // A per-application mute or low volume in the host mixer would
            // consume this stream silently. Report it, then make it audible.
            if let Ok(session) = client.GetService::<ISimpleAudioVolume>() {
                let volume = session.GetMasterVolume().ok();
                let mute = session.GetMute().ok().map(|m| m.as_bool());
                tracing::info!(?volume, ?mute, "audio: stream session volume");
                let _ = session.SetMasterVolume(1.0, std::ptr::null());
                let _ = session.SetMute(false, std::ptr::null());
            }
            if !(float && bits == 32 || !float && bits == 16) {
                tracing::warn!(
                    bits,
                    float,
                    "audio: the controller's mix format is not 32-bit float or 16-bit; not played"
                );
                return Ok(());
            }
            if rate != RATE {
                tracing::warn!(
                    rate,
                    "audio: the controller's rate is not 48 kHz; audio will play off pitch"
                );
            }
            let size = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;
            // Opening the audio interface can reset the controller's routing.
            crate::dualsense::enable_speaker_once();
            // The speaker stream is live: route the pad-speaker effects to the
            // group this plays (until now they stayed on the TV).
            super::speaker_stream(true);
            tracing::info!(
                name,
                channels,
                rate,
                bits,
                tag,
                channel_mask = ?mask,
                buffer = size,
                "audio: playing on the controller's speaker (1/2) and actuators (3/4)"
            );
            let target = TARGET_FRAMES.min(size);
            let mut haptics = vec![[0f32; 2]; size as usize];
            let mut speaker = vec![[0f32; 2]; size as usize];
            let mut part = vec![[0f32; 2]; size as usize];
            let mut mixed = vec![0f32; size as usize * channels];
            let mut logged = Instant::now();
            let (mut played, mut starved) = (0u64, 0u64);
            loop {
                std::thread::sleep(Duration::from_millis(3));
                let padding = client.GetCurrentPadding()?;
                if padding >= target {
                    continue;
                }
                let want = (target - padding) as usize;
                let (got_h, got_s, stats) = {
                    let mut guard = rings();
                    let Some(state) = guard.as_mut() else {
                        return Ok(());
                    };
                    state.haptics.trim(BACKLOG);
                    let got_h = state.haptics.pop_into(&mut haptics[..want]);
                    speaker[..want].fill([0.0; 2]);
                    let mut got_s = 0usize;
                    let mut speaker_frames = 0u64;
                    let mut speaker_dropped = 0u64;
                    let mut speaker_peak = 0f32;
                    for (_, ring) in state.speaker.iter_mut() {
                        ring.trim(BACKLOG);
                        let n = ring.pop_into(&mut part[..want]);
                        got_s = got_s.max(n);
                        for (dst, src) in speaker[..n].iter_mut().zip(&part[..n]) {
                            dst[0] += src[0];
                            dst[1] += src[1];
                            speaker_peak = speaker_peak.max(dst[0].abs()).max(dst[1].abs());
                        }
                        speaker_frames = speaker_frames.max(ring.frames);
                        speaker_dropped += ring.dropped;
                        // `ring.peak` accumulates every frame the mixer
                        // produced since the last report, so the level line
                        // describes the whole interval. The per-pop peak above
                        // only sees the frames played at that instant, which is
                        // often silence.
                        speaker_peak = speaker_peak.max(ring.peak);
                    }
                    let stats = (
                        state.haptics.frames,
                        state.haptics.dropped,
                        state.haptics.peak,
                        speaker_frames,
                        speaker_dropped,
                        speaker_peak,
                    );
                    if LOG.load(Ordering::Relaxed) && logged.elapsed() >= Duration::from_secs(5) {
                        state.haptics.frames = 0;
                        state.haptics.dropped = 0;
                        state.haptics.peak = 0.0;
                        for (_, ring) in state.speaker.iter_mut() {
                            ring.frames = 0;
                            ring.dropped = 0;
                            ring.peak = 0.0;
                        }
                    }
                    (got_h, got_s, stats)
                };
                // Nothing to play: let the endpoint run dry (it plays silence)
                // rather than add latency ahead of the next sound.
                let got = got_h.max(got_s);
                if got > 0 {
                    let data = render.GetBuffer(got as u32)?;
                    let haptics_gain = f32::from_bits(HAPTICS_GAIN.load(Ordering::Relaxed));
                    let speaker_gain = f32::from_bits(SPEAKER_GAIN.load(Ordering::Relaxed));
                    let out = &mut mixed[..got * channels];
                    interleave(
                        &haptics[..got_h],
                        &speaker[..got_s],
                        haptics_gain,
                        speaker_gain,
                        channels,
                        out,
                    );
                    if float {
                        std::ptr::copy_nonoverlapping(out.as_ptr(), data.cast::<f32>(), out.len());
                    } else {
                        let data = std::slice::from_raw_parts_mut(data.cast::<i16>(), out.len());
                        for (d, &s) in data.iter_mut().zip(out.iter()) {
                            *d = (s * 32767.0) as i16;
                        }
                    }
                    render.ReleaseBuffer(got as u32, 0)?;
                    played += got as u64;
                } else if padding == 0 {
                    starved += 1;
                }
                if LOG.load(Ordering::Relaxed) && logged.elapsed() >= Duration::from_secs(5) {
                    let secs = logged.elapsed().as_secs_f32();
                    tracing::info!(
                        haptics_mixer_fps = stats.0 as f32 / secs,
                        haptics_dropped = stats.1,
                        haptics_peak_db = 20.0 * stats.2.max(1e-9).log10(),
                        speaker_mixer_fps = stats.3 as f32 / secs,
                        speaker_dropped = stats.4,
                        speaker_peak_db = 20.0 * stats.5.max(1e-9).log10(),
                        played_per_s = played as f32 / secs,
                        starved,
                        "audio: levels"
                    );
                    logged = Instant::now();
                    played = 0;
                    starved = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_order_and_drops_oldest() {
        let mut r = Ring::new(4);
        r.push(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]);
        r.push(&[4.0, 5.0], &[-4.0, -5.0]);
        assert_eq!(r.dropped, 1);
        assert_eq!(r.frames, 2);
        assert_eq!(r.peak, 5.0);
        let mut out = [[0.0; 2]; 8];
        assert_eq!(r.pop_into(&mut out), 4);
        assert_eq!(
            out[..4],
            [[2.0, -2.0], [3.0, -3.0], [4.0, -4.0], [5.0, -5.0]]
        );
        assert_eq!(r.pop_into(&mut out), 0);
        r.push(&[1.0, 2.0, 3.0], &[0.0; 3]);
        r.trim(1);
        assert_eq!(r.pop_into(&mut out), 1);
        assert_eq!(out[0], [3.0, 0.0]);
    }

    #[test]
    fn interleaves_speaker_and_haptics() {
        let mut out = [9.0f32; 8];
        interleave(
            &[[0.1, -0.2], [0.5, 0.9]],
            &[[0.25, -0.25], [0.75, 0.5]],
            2.0,
            1.0,
            4,
            &mut out,
        );
        assert_eq!(out, [0.0, 0.0, 0.2, -0.4, 0.625, 0.625, 1.0, 1.0]);
        // A stereo endpoint gets the speaker, but has no haptics channels.
        let mut out = [9.0f32; 4];
        interleave(&[[0.1, 0.2]], &[[0.3, 0.7]], 1.0, 1.0, 2, &mut out);
        assert_eq!(out, [0.5, 0.5, 0.0, 0.0]);
        // Fewer than 2 channels: nothing is played.
        let mut out = [9.0f32; 4];
        interleave(&[[0.1, 0.2]], &[[0.3, 0.4]], 1.0, 1.0, 1, &mut out);
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn either_stream_can_be_shorter() {
        let mut out = [0.0f32; 8];
        interleave(&[[0.5, 0.5]], &[], 1.0, 1.0, 4, &mut out);
        assert_eq!(out, [0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0]);
        let mut out = [0.0f32; 8];
        interleave(&[], &[[0.5, -0.25]], 1.0, 1.0, 4, &mut out);
        assert_eq!(out, [0.125, 0.125, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_route_stub_returns_its_index() {
        // `mov eax, imm32; ret`.
        assert_eq!(route_stub(0), [0xb8, 0, 0, 0, 0, 0xc3]);
        assert_eq!(
            route_stub(0x1234_5678),
            [0xb8, 0x78, 0x56, 0x34, 0x12, 0xc3]
        );
    }

    #[cfg(windows)]
    unsafe extern "system" fn a_hook() {}

    #[cfg(windows)]
    #[test]
    fn finds_int3_padding_after_a_ret_only() {
        let mut image = [0x90u8; 64];
        image[8] = 0xc3;
        for b in &mut image[9..40] {
            *b = 0xcc;
        }
        let base = image.as_ptr() as usize;
        // SAFETY: our own buffer; nothing of it runs.
        let cave = unsafe { find_code_cave(base + 8, base, image.len()) };
        assert_eq!(cave, Some(base + 9));
        // A lone `int3` after a `ret` is not a cave.
        let mut lone = [0x90u8; 32];
        lone[8] = 0xc3;
        lone[9] = 0xcc;
        let lone_base = lone.as_ptr() as usize;
        // SAFETY: as above.
        assert_eq!(
            unsafe { find_code_cave(lone_base, lone_base, lone.len()) },
            None
        );
        // Sixteen `int3` bytes after a branch opcode are that branch's
        // displacement bytes, not padding: only a run after a `ret` is taken.
        let mut branch = [0x90u8; 64];
        branch[8] = 0x0f;
        branch[9] = 0x84; // `je`, the `int3` bytes are its displacement
        branch[10..40].fill(0xcc);
        let branch_base = branch.as_ptr() as usize;
        // SAFETY: as above.
        assert_eq!(
            unsafe { find_code_cave(branch_base, branch_base, branch.len()) },
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn installs_a_hook_through_a_code_cave() {
        // A fake image: a 5-byte prologue at 0, a `ret` at 8, padding after it.
        // The 12-byte absolute jump does not fit, so it goes into the cave.
        let mut image = [0x90u8; 64];
        image[8] = 0xc3;
        for b in &mut image[9..40] {
            *b = 0xcc;
        }
        let base = image.as_ptr() as usize;
        let prologue = [0x90u8; 5];
        // SAFETY: our own buffer; nothing of it runs.
        let trampoline = unsafe {
            install_hook(
                base,
                &prologue,
                a_hook as unsafe extern "system" fn() as usize,
                base,
                image.len(),
            )
        }
        .unwrap();
        // The prologue became a 5-byte relative jump to the cave.
        assert_eq!(image[0], 0xe9);
        // The cave holds the absolute jump to the hook.
        let absolute = jump(a_hook as unsafe extern "system" fn() as usize);
        assert_eq!(&image[9..21], &absolute);
        // The trampoline runs the displaced prologue and jumps back.
        // SAFETY: our own page, written by `install_hook`.
        let t = unsafe { std::slice::from_raw_parts(trampoline as *const u8, 5 + 12) };
        assert_eq!(&t[..5], &prologue);
        assert_eq!(&t[5..], &jump(base + 5));
        // SAFETY: the page `install_hook` allocated.
        unsafe {
            use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
            VirtualFree(trampoline as *mut _, 0, MEM_RELEASE);
        }
    }

    #[cfg(windows)]
    #[test]
    fn endpoint_names() {
        assert!(player::is_dualsense(
            "Speakers (DualSense Wireless Controller)"
        ));
        assert!(player::is_dualsense("Speakers (Wireless Controller)"));
        assert!(!player::is_dualsense("Speakers (Realtek(R) Audio)"));
    }
}
