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
//!
//! Scalar rumble (`SetRumbleState(low, high)`) is fused into the same 48 kHz
//! stream by [`RumbleSynth`] when USB audio haptics is streaming
//! (gamingwithhomie/larp#1909): the DualSense's HID rumble emulation would
//! otherwise take the voice-coil motors over and mute USB channels 3-4. The
//! motor levels become band-limited stereo VCM waveforms (4 ms attack, 18 ms
//! release), ducked under strong authored `PadHaptics`, and a soft-knee
//! limiter replaces hard clipping. While the stream runs the HID writer keeps
//! the controller's rumble mode bits clear (`victory-hle` `gameinput`); on
//! stop it takes the motors back. `VICTORY_HAPTICS_RUMBLE_MIX` scales the
//! synthesized rumble (default 0.65; `0` leaves authored haptics only).

use std::cell::UnsafeCell;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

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
/// Where the route stub's `imm32` starts: after the `mov eax, imm32` opcode.
const ROUTE_STUB_IMM: usize = 1;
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
/// The first 20 bytes of `GROUP_CHAN_SETUP`: the stack frame and the mono
/// channel config it builds. Verified before the function is called, so a
/// different build never reaches it.
const GROUP_CHAN_SETUP_PROLOGUE: [u8; 21] = [
    0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x44, 0x24, 0x2c, 0xc7, 0x00, 0x38, 0x00, 0x00, 0x03, 0x89,
    0x50, 0x04, 0x48, 0x89, 0xc2,
];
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
/// Default level of the synthesized (scalar) rumble under `PadHaptics`.
const DEFAULT_RUMBLE_MIX: f32 = 0.65;
/// The soft-knee limiter is transparent below this absolute level.
const LIMITER_KNEE: f32 = 0.75;
const LIMITER_HEADROOM: f32 = 1.0 - LIMITER_KNEE;

static IMAGE: AtomicUsize = AtomicUsize::new(0);
/// The image's `SizeOfImage`, for bounds checks that happen after startup.
static IMAGE_SIZE: AtomicUsize = AtomicUsize::new(0);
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
/// The route-6 stub's address (the `mov eax, imm32`, not the immediate).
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
/// Whether the WASAPI stream to the controller's actuators is running.
static STREAMING: AtomicBool = AtomicBool::new(false);
/// Synthesized-rumble mix level (`0.0..=1.5`), as f32 bits.
static RUMBLE_MIX: AtomicU32 = AtomicU32::new(0);
/// Latest `SetRumbleState` motor levels packed as `(low_u16 << 16) | high_u16`.
static RUMBLE_LEVELS: AtomicU32 = AtomicU32::new(0);

/// Stereo frames from the mixer to the player: one producer (the title's
/// mixer thread) and one consumer (our player thread). The ring is allocated
/// once at startup; [`take`] only writes slots and publishes an index, with no
/// mutex and no heap allocation on the audio thread.
struct Ring {
    data: Box<[UnsafeCell<[f32; 2]>]>,
    /// Monotonic counters (wrapping); `write - read` is the frame count.
    read: AtomicUsize,
    write: AtomicUsize,
    /// For the log: mixer frames seen, frames dropped, peak before gain.
    frames: AtomicU64,
    dropped: AtomicU64,
    peak: AtomicU32,
}

// SAFETY: the producer writes a slot before publishing it in `write`, and the
// consumer only reads slots below the `write` it loaded. `read` is published
// back the same way, and the capacity is fixed, so the two sides never touch
// the same slot at once.
unsafe impl Sync for Ring {}

impl Ring {
    fn new(capacity: usize) -> Self {
        debug_assert!(capacity.is_power_of_two());
        let data = (0..capacity)
            .map(|_| UnsafeCell::new([0.0; 2]))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            data,
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            peak: AtomicU32::new(0),
        }
    }

    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.data.len()
    }

    /// The slot for a monotonic frame index. The capacity is a power of two.
    fn slot(&self, index: usize) -> *mut [f32; 2] {
        self.data[index & (self.data.len() - 1)].get()
    }

    fn push(&self, left: &[f32], right: &[f32]) {
        let cap = self.data.len();
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        let len = write.wrapping_sub(read).min(cap);
        let n = left.len().min(right.len());
        let take = n.min(cap - len);
        let mut peak = 0.0f32;
        for (i, (&l, &r)) in left.iter().zip(right).take(take).enumerate() {
            // SAFETY: this producer owns `write + i`; it is beyond the
            // consumer's published `read` and not visible until the store
            // below.
            unsafe { std::ptr::write(self.slot(write.wrapping_add(i)), [l, r]) };
            peak = peak.max(l.abs()).max(r.abs());
        }
        if take > 0 {
            self.write
                .store(write.wrapping_add(take), Ordering::Release);
            if peak > 0.0 {
                self.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
        }
        if take < n {
            self.dropped.fetch_add((n - take) as u64, Ordering::Relaxed);
        }
        self.frames.fetch_add(1, Ordering::Relaxed);
    }

    /// Takes up to `out.len()` frames; returns how many. This runs on the
    /// player thread and is a pure read of the preallocated slots.
    fn pop_into(&self, out: &mut [[f32; 2]]) -> usize {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);
        let n = out.len().min(write.wrapping_sub(read));
        for (i, o) in out[..n].iter_mut().enumerate() {
            // SAFETY: the producer published these slots before `write` and
            // does not reuse them until `read` passes them.
            *o = unsafe { std::ptr::read(self.slot(read.wrapping_add(i))) };
        }
        self.read.store(read.wrapping_add(n), Ordering::Release);
        n
    }

    /// Drops the oldest frames beyond `max`, so latency stays bounded when
    /// the mixer runs a little faster than the controller.
    fn trim(&self, max: usize) {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);
        let len = write.wrapping_sub(read);
        if len > max {
            let extra = len - max;
            self.read.store(read.wrapping_add(extra), Ordering::Release);
            self.dropped.fetch_add(extra as u64, Ordering::Relaxed);
        }
    }

    fn clear(&self) {
        let write = self.write.load(Ordering::Acquire);
        self.read.store(write, Ordering::Release);
    }

    fn stats(&self) -> (u64, u64, f32) {
        (
            self.frames.load(Ordering::Relaxed),
            self.dropped.load(Ordering::Relaxed),
            f32::from_bits(self.peak.load(Ordering::Relaxed)),
        )
    }

    fn reset_stats(&self) -> (u64, u64, f32) {
        (
            self.frames.swap(0, Ordering::Relaxed),
            self.dropped.swap(0, Ordering::Relaxed),
            f32::from_bits(self.peak.swap(0, Ordering::Relaxed)),
        )
    }
}

/// The rings the mixer fills. The speaker has one fixed ring per captured
/// group so the mixer thread never allocates a ring or grows a list.
const SPEAKER_SLOTS: usize = 3;
const _: () = assert!(SPEAKER_SLOTS == 3);

struct Rings {
    haptics: Ring,
    speaker: [Ring; SPEAKER_SLOTS],
}

impl Rings {
    fn new(capacity: usize) -> Self {
        Self {
            haptics: Ring::new(capacity),
            speaker: std::array::from_fn(|_| Ring::new(capacity)),
        }
    }

    fn ring(&self, target: Target) -> &Ring {
        match target {
            Target::Haptics => &self.haptics,
            Target::Speaker => &self.speaker[0],
            Target::ScannerPos => &self.speaker[1],
            Target::ScannerFe => &self.speaker[2],
        }
    }

    fn clear(&self) {
        self.haptics.clear();
        for ring in &self.speaker {
            ring.clear();
        }
    }
}

static RINGS: OnceLock<Rings> = OnceLock::new();

fn rings() -> Option<&'static Rings> {
    RINGS.get()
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

/// `VICTORY_HAPTICS_RUMBLE_MIX`: level of the synthesized rumble in the
/// actuator stream (`0` leaves authored `PadHaptics` only; `off`/`no`/`false`
/// are `0` too). Values are clamped to `0.0..=1.5`.
fn parse_rumble_mix(raw: Option<&str>) -> f32 {
    let Some(val) = raw.map(str::trim) else {
        return DEFAULT_RUMBLE_MIX;
    };
    if val.is_empty() {
        return DEFAULT_RUMBLE_MIX;
    }
    if val == "0"
        || val.eq_ignore_ascii_case("off")
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("no")
    {
        return 0.0;
    }
    val.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map_or(DEFAULT_RUMBLE_MIX, |v| v.clamp(0.0, 1.5))
}

#[cfg(windows)]
fn rumble_mix_from_env() -> f32 {
    parse_rumble_mix(std::env::var("VICTORY_HAPTICS_RUMBLE_MIX").ok().as_deref())
}

/// Whether the USB 4-channel WASAPI DualSense haptics stream is active. While
/// it is, the HID rumble writer clears the DualSense's rumble mode bits so the
/// controller does not mute USB channels 3 and 4.
pub fn is_streaming() -> bool {
    STREAMING.load(Ordering::Acquire)
}

/// Records the title's latest `SetRumbleState(low, high)` motor levels for
/// lock-free fusion into the actuator stream.
pub fn set_rumble(low: f32, high: f32) {
    let pack = |v: f32| {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16
        } else {
            0
        }
    };
    RUMBLE_LEVELS.store(
        (u32::from(pack(low)) << 16) | u32::from(pack(high)),
        Ordering::Relaxed,
    );
}

/// The levels [`set_rumble`] last recorded, both `0.0..=1.0`.
fn current_rumble() -> (f32, f32) {
    let packed = RUMBLE_LEVELS.load(Ordering::Relaxed);
    let low = f32::from((packed >> 16) as u16) / f32::from(u16::MAX);
    let high = f32::from((packed & 0xFFFF) as u16) / f32::from(u16::MAX);
    (low, high)
}

/// The HID writer's scalar-rumble sink (`victory-hle` `gameinput`): the
/// title's `SetRumbleState` levels, each `0.0..=1.0`, fused into the actuator
/// stream while it streams (see [`is_streaming`]). The host registers this.
pub fn rumble_sink(low: f32, high: f32) {
    set_rumble(low, high);
}

/// Who to tell when the stream starts or stops: the host wires this to
/// `victory-hle`'s HID rumble writer, which must clear the controller's rumble
/// mode bits while USB audio haptics owns the actuators.
static STREAMING_REPORTER: AtomicUsize = AtomicUsize::new(0);

/// Registers (or with `None`, clears) the streaming-state reporter.
pub fn set_streaming_reporter(reporter: Option<fn(bool)>) {
    STREAMING_REPORTER.store(reporter.map_or(0, |f| f as usize), Ordering::Release);
}

#[cfg(windows)]
fn report_streaming(on: bool) {
    let at = STREAMING_REPORTER.load(Ordering::Acquire);
    if at != 0 {
        // SAFETY: only `set_streaming_reporter` stores, and only a real
        // `fn(bool)` address it was given; zero is never transmuted.
        let reporter = unsafe { std::mem::transmute::<usize, fn(bool)>(at) };
        reporter(on);
    }
}

/// C1-continuous soft-knee limiter: transparent for `|x| <= 0.75`, smoothly
/// saturating into `(-1.0, 1.0)` above the knee, so loud transients do not
/// flat-top clip on the controller's voice coils.
pub fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let a = x.abs();
    if a <= LIMITER_KNEE {
        x
    } else {
        let y = LIMITER_KNEE + LIMITER_HEADROOM * ((a - LIMITER_KNEE) / LIMITER_HEADROOM).tanh();
        y.copysign(x)
    }
}

/// Band-limited stereo VCM waveform synthesizer that fuses scalar
/// `SetRumbleState` levels into the 48 kHz DualSense actuator stream,
/// sidechain-ducked when authored `PadHaptics` is loud so both play together
/// without switching the controller to HID rumble emulation.
pub struct RumbleSynth {
    phase_low: f32,
    phase_high: f32,
    phase_high2: f32,
    env_low: f32,
    env_high: f32,
    pad_env: f32,
}

impl Default for RumbleSynth {
    fn default() -> Self {
        Self::new()
    }
}

impl RumbleSynth {
    pub fn new() -> Self {
        Self {
            phase_low: 0.0,
            phase_high: 0.0,
            phase_high2: 0.0,
            env_low: 0.0,
            env_high: 0.0,
            pad_env: 0.0,
        }
    }

    /// Whether there is anything for the synth to play (or still decaying):
    /// non-zero motor levels, live envelopes, and a non-zero mix.
    pub fn is_active(&self, target_low: f32, target_high: f32, mix: f32) -> bool {
        mix > 0.0
            && (target_low > 0.0
                || target_high > 0.0
                || self.env_low >= 1e-4
                || self.env_high >= 1e-4)
    }

    /// Mixes one stereo 48 kHz `PadHaptics` frame (before `pad_gain`) with the
    /// synthesized rumble and applies [`soft_limit`].
    pub fn process_frame(
        &mut self,
        pad: [f32; 2],
        pad_gain: f32,
        target_low: f32,
        target_high: f32,
        mix: f32,
    ) -> [f32; 2] {
        // 1-pole smoothing coefficients at 48 kHz: ~4 ms attack, ~18 ms release.
        const ATTACK: f32 = 0.005_195;
        const RELEASE: f32 = 0.001_157;
        const PAD_ATTACK: f32 = 0.010_363;
        const PAD_RELEASE: f32 = 0.000_417;

        let c_low = if target_low > self.env_low {
            ATTACK
        } else {
            RELEASE
        };
        let c_high = if target_high > self.env_high {
            ATTACK
        } else {
            RELEASE
        };
        self.env_low += (target_low - self.env_low) * c_low;
        self.env_high += (target_high - self.env_high) * c_high;
        if self.env_low < 1e-5 && target_low == 0.0 {
            self.env_low = 0.0;
        }
        if self.env_high < 1e-5 && target_high == 0.0 {
            self.env_high = 0.0;
        }

        let pad_l = pad[0] * pad_gain;
        let pad_r = pad[1] * pad_gain;
        let pad_mag = pad_l.abs().max(pad_r.abs());
        let c_pad = if pad_mag > self.pad_env {
            PAD_ATTACK
        } else {
            PAD_RELEASE
        };
        self.pad_env += (pad_mag - self.pad_env) * c_pad;

        if mix <= 0.0 || (self.env_low < 1e-4 && self.env_high < 1e-4) {
            return [soft_limit(pad_l), soft_limit(pad_r)];
        }

        // Duck the synthesized rumble to 35% when authored haptics are strong,
        // so the title's own transients stay crisp.
        let duck = 1.0 - 0.65 * (self.pad_env / 0.35).clamp(0.0, 1.0);
        let inv_rate = 1.0 / RATE as f32;

        // Low-frequency actuator carrier (52..68 Hz body + 2nd harmonic).
        let f_low = 52.0 + 16.0 * self.env_low;
        self.phase_low = (self.phase_low + f_low * inv_rate).fract();
        let w_low =
            ((TAU * self.phase_low).sin() + 0.30 * (2.0 * TAU * self.phase_low).sin()) * 0.78;

        // High-frequency actuator carrier (145..185 Hz texture + 1.62x overtone).
        let f_high = 145.0 + 40.0 * self.env_high;
        self.phase_high = (self.phase_high + f_high * inv_rate).fract();
        self.phase_high2 = (self.phase_high2 + (f_high * 1.62) * inv_rate).fract();
        let w_high =
            ((TAU * self.phase_high).sin() + 0.28 * (TAU * self.phase_high2).sin()) * 0.78;

        let s_low = self.env_low * w_low;
        let s_high = self.env_high * w_high;
        let scale = mix * duck;
        // Left-weighted low motor, right-weighted high motor.
        let synth_l = (s_low * 1.0 + s_high * 0.80) * scale;
        let synth_r = (s_low * 0.85 + s_high * 1.0) * scale;

        [soft_limit(pad_l + synth_l), soft_limit(pad_r + synth_r)]
    }
}

/// Stateful linear resampler for endpoints whose Windows shared-mode mix rate
/// differs from 48 kHz (identity when `out_rate == 48_000`).
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: [f32; 2],
    has_prev: bool,
}

impl Resampler {
    pub fn new(out_rate: u32) -> Self {
        let step = if out_rate == 0 {
            1.0
        } else {
            f64::from(RATE) / f64::from(out_rate)
        };
        Self {
            step,
            pos: 0.0,
            prev: [0.0; 2],
            has_prev: false,
        }
    }

    /// Resamples `input` (at 48 kHz) into `out` (at the endpoint's rate),
    /// returning how many output frames were written.
    pub fn process(&mut self, input: &[[f32; 2]], out: &mut [[f32; 2]]) -> usize {
        if input.is_empty() || out.is_empty() {
            return 0;
        }
        let mut written = 0;
        while written < out.len() {
            let idx = self.pos.floor() as isize;
            if idx >= input.len() as isize {
                break;
            }
            let frac = (self.pos - idx as f64) as f32;
            let a = if idx < 0 {
                if self.has_prev {
                    self.prev
                } else {
                    input[0]
                }
            } else {
                input[idx as usize]
            };
            let next_idx = idx + 1;
            let b = if next_idx < 0 {
                a
            } else if (next_idx as usize) < input.len() {
                input[next_idx as usize]
            } else {
                break;
            };
            out[written] = [a[0] + (b[0] - a[0]) * frac, a[1] + (b[1] - a[1]) * frac];
            written += 1;
            self.pos += self.step;
        }
        if let Some(last) = input.last() {
            self.prev = *last;
            self.has_prev = true;
        }
        self.pos = (self.pos - input.len() as f64).max(-1.0);
        written
    }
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
    // The mono mix-bus setup is a hardcoded RVA. Verify its prologue again
    // here, on the thread that is about to call it: a different build must
    // never reach a guessed function.
    let size = IMAGE_SIZE.load(Ordering::Acquire);
    if !group_chan_setup_ok(base, size) {
        tracing::warn!(
            "audio: the mono mix-bus setup is not the expected code; not creating the pad-speaker group"
        );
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
    // SAFETY: the prologue was just verified inside the image; this is the
    // title's own mono mix-bus setup, exactly as `HdSt` and `ScannerPos` get
    // it. Without it the mixer faults when a positional voice (cop scanner,
    // radio) is mixed into the group.
    unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(u32, u32, u8)>(
            base + GROUP_CHAN_SETUP,
        )(index, 1, 1)
    };
    PAD_MANAGER.store(manager, Ordering::Relaxed);
    PAD_INDEX.store(index, Ordering::Release);
    // SAFETY: the title's manager and render list are live on this thread.
    let active = unsafe { activate(base, group) };
    // The group exists now: ask the single patch writer to point route 6 at
    // it if a stream already plays. This is the title's mixer/audio thread, so
    // it never writes code itself.
    #[cfg(windows)]
    request_pad_route(PLAYING.load(Ordering::Acquire));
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
    /// The `Pad` group's mono frame (the pad-speaker effects).
    Speaker,
    /// The cop scanner's positional and front-end buses, captured for the
    /// optional `VICTORY_DUALSENSE_SPEAKER_SCANNER` path.
    ScannerPos,
    ScannerFe,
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
        if SPEAKER_ON.load(Ordering::Acquire) && playing && pad == Some(group) {
            take(group, Target::Speaker);
        }
        // The cop scanner is captured at `SFX Mix`, which the engine renders
        // after its children (they all send into it): once per frame, with
        // this frame's buffers complete.
        if SPEAKER_ON.load(Ordering::Acquire)
            && playing
            && SCANNER_ON.load(Ordering::Relaxed)
            && group_by_id(base, SFX_MIX_ID) == Some(group)
        {
            for (id, target) in [
                (SCANNER_POS_ID, Target::ScannerPos),
                (SCANNER_FE_ID, Target::ScannerFe),
            ] {
                if let Some(other) = group_by_id(base, id) {
                    take(other, target);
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
        // The rings were allocated once before the title ran; this path only
        // writes preallocated slots. It must never lock or allocate: it runs
        // on the title's mixer thread.
        let Some(state) = rings() else {
            return;
        };
        state.ring(target).push(left, right);
    }
}

/// An RVA and length that are wholly inside the image, or `None`.
fn checked_site(size: usize, rva: usize, len: usize) -> Option<usize> {
    let end = rva.checked_add(len)?;
    (end <= size).then_some(rva)
}

/// The route-6 patch sites, after bounds and byte checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PadRoutePlan {
    entry: usize,
    remap: usize,
    branch: usize,
    lookup: usize,
}

fn read_u32(bytes: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*bytes)
}

fn read_i32(bytes: &[u8; 4]) -> i32 {
    i32::from_le_bytes(*bytes)
}

/// Verifies every hardcoded RVA that [`install_pad_route`] reads or writes and
/// the bytes found there. Nothing is patched unless the whole plan matches, so
/// another title build simply keeps the Xbox routing.
fn plan_pad_route(
    size: usize,
    entry: &[u8; 4],
    remap: &[u8; 4],
    branch: &[u8; 6],
) -> Option<PadRoutePlan> {
    // `ROUTE_TABLE + 20` is the end of the route-6 entry; check the whole span
    // the patcher relies on, not only the four bytes it writes.
    checked_site(size, ROUTE_TABLE, 20)?;
    let entry_at = checked_site(size, ROUTE_TABLE + (PAD_EFFECT_ROUTE - ROUTE_FIRST) * 4, 4)?;
    let remap_at = checked_site(size, PAD_REMAP, 4)?;
    let branch_at = checked_site(size, PAD_BRANCH, PAD_BRANCH_EXPECTED.len())?;
    // The cave search is centred on the lookup; it must be inside the image.
    let lookup_at = checked_site(size, ROUTE_LOOKUP, 1)?;
    let expected = i32::try_from(ROUTE_FALLBACK as i64 - ROUTE_TABLE as i64).ok()?;
    if read_i32(entry) != expected
        || read_u32(remap) != PAD_REMAP_FROM
        || branch != &PAD_BRANCH_EXPECTED
    {
        return None;
    }
    Some(PadRoutePlan {
        entry: entry_at,
        remap: remap_at,
        branch: branch_at,
        lookup: lookup_at,
    })
}

/// Whether the title's mono mix-bus setup at `GROUP_CHAN_SETUP` is the code we
/// know. `base` is the mapped image and `size` its `SizeOfImage`.
fn group_chan_setup_ok(base: usize, size: usize) -> bool {
    let Some(at) = checked_site(size, GROUP_CHAN_SETUP, GROUP_CHAN_SETUP_PROLOGUE.len()) else {
        return false;
    };
    let Some(at) = base.checked_add(at) else {
        return false;
    };
    // SAFETY: `at` was checked against the image's size and is mapped.
    let found =
        unsafe { std::slice::from_raw_parts(at as *const u8, GROUP_CHAN_SETUP_PROLOGUE.len()) };
    found == GROUP_CHAN_SETUP_PROLOGUE
}

/// Writes executable bytes under `VirtualProtect`, restores the old
/// protection and flushes the instruction cache. Used both at startup (nothing
/// runs yet) and by the live route writer.
#[cfg(windows)]
fn write_code(at: usize, bytes: &[u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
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
        let restored = VirtualProtect(at as *const _, bytes.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
        restored != 0
    }
}

/// Finds a run of at least 16 `int3` padding bytes near `at`, inside
/// `[base, base + size)`, and returns its address. The route stub needs a
/// six-byte home in executable memory.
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

/// Points effect route 6 at a small stub that returns the `Pad` group's index.
/// It is laid out **once**, exactly `route_stub()` (6 bytes: `mov eax, imm32;
/// ret`), and installed with the immediate 0 (the Xbox build's fall-through).
/// [`apply_pad_route`] later rewrites only that 4-byte immediate, never the
/// opcode or `ret`, so the bytes can never become `b8 b8 …`.
///
/// # Safety
/// The image of `size` bytes at `base` is mapped and nothing of it runs yet.
#[cfg(windows)]
unsafe fn install_pad_route(base: usize, size: usize) -> Option<usize> {
    let entry_at = checked_site(size, ROUTE_TABLE + (PAD_EFFECT_ROUTE - ROUTE_FIRST) * 4, 4)?;
    let remap_at = checked_site(size, PAD_REMAP, 4)?;
    let branch_at = checked_site(size, PAD_BRANCH, PAD_BRANCH_EXPECTED.len())?;
    let entry_address = base.checked_add(entry_at)?;
    let remap_address = base.checked_add(remap_at)?;
    let branch_address = base.checked_add(branch_at)?;
    // SAFETY: every site was checked against the image's size.
    let (entry, remap, branch) = unsafe {
        (
            &*(entry_address as *const [u8; 4]),
            &*(remap_address as *const [u8; 4]),
            &*(branch_address as *const [u8; 6]),
        )
    };
    let plan = plan_pad_route(size, entry, remap, branch)?;
    let table = base.checked_add(ROUTE_TABLE)?;
    let lookup = base.checked_add(plan.lookup)?;
    // SAFETY: an `int3` cave near the route lookup, inside the mapped image.
    let cave = unsafe { find_code_cave(lookup, base, size) }?;
    let displacement = i32::try_from(cave as i64 - table as i64).ok()?;
    // The stub's 6 bytes are written once, before the jump table points at
    // it. The table write is last: if it fails, route 6 still uses the
    // original fall-through and the half-written cave is never reached.
    if !write_code(cave, &route_stub(0)) || !write_code(entry_address, &displacement.to_le_bytes())
    {
        return None;
    }
    Some(cave)
}

/// The route-6 stub: `mov eax, index; ret`, exactly 6 bytes.
const fn route_stub(index: u32) -> [u8; 6] {
    let i = index.to_le_bytes();
    [0xb8, i[0], i[1], i[2], i[3], 0xc3]
}

/// The only bytes of the stub that a live switch rewrites.
fn route_stub_imm(index: u32) -> [u8; 4] {
    index.to_le_bytes()
}

/// The stub as it looks after a live switch: useful in tests and as the one
/// definition of the `b8 <imm32> c3` layout.
#[cfg(test)]
fn assembled_route_stub(index: u32) -> [u8; 6] {
    let mut stub = route_stub(0);
    stub[ROUTE_STUB_IMM..ROUTE_STUB_IMM + 4].copy_from_slice(&route_stub_imm(index));
    stub
}

/// A request from the mixer/audio thread to the one thread that may patch
/// executable bytes. The audio thread only posts this; it never writes code.
#[cfg(windows)]
#[derive(Clone, Copy)]
struct PadRouteRequest {
    active: bool,
    index: u32,
    revision: u64,
}

#[cfg(windows)]
static PAD_ROUTE_REQUEST: Mutex<PadRouteRequest> = Mutex::new(PadRouteRequest {
    active: false,
    index: u32::MAX,
    revision: 0,
});
#[cfg(windows)]
static PAD_ROUTE_WAKE: Condvar = Condvar::new();
/// Serializes the three live route writes. Only the writer thread takes it, but
/// a second writer can never appear unnoticed.
#[cfg(windows)]
static PAD_PATCH: Mutex<()> = Mutex::new(());

/// Posts the desired route state to the writer thread. Safe to call from the
/// title's mixer/audio thread: it takes a mutex that is never held while code
/// is patched, and does not touch executable memory.
#[cfg(windows)]
fn request_pad_route(active: bool) {
    let index = PAD_INDEX.load(Ordering::Acquire);
    let mut request = PAD_ROUTE_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
    request.active = active;
    request.index = index;
    request.revision = request.revision.wrapping_add(1);
    drop(request);
    PAD_ROUTE_WAKE.notify_one();
}

/// The single live patch writer. It waits for requests and applies them in
/// order; no other thread writes these three sites.
#[cfg(windows)]
fn pad_writer_run() {
    let mut applied = 0u64;
    loop {
        let (active, index) = {
            let mut request = PAD_ROUTE_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
            while request.revision == applied {
                request = PAD_ROUTE_WAKE
                    .wait(request)
                    .unwrap_or_else(|e| e.into_inner());
            }
            applied = request.revision;
            (request.active, request.index)
        };
        apply_pad_route(active, index);
    }
}

/// Points effect route 6 at the `Pad` group while `active`, and puts the Xbox
/// build's routing back while it is not: the `SFX Mix` remap, the route-6
/// special branch and the lookup's stub immediate. With the switch on but no
/// controller (or no audio endpoint) the pad-speaker sounds therefore stay on
/// the TV instead of moving to a group nothing plays.
///
/// # Cross-modifying code
/// The title's mixer thread executes these bytes while we patch them. All
/// three writes happen on this single writer thread (never on the audio
/// thread), each under `VirtualProtect`, and each is followed by
/// `FlushInstructionCache`. The order is chosen so a transient state still
/// routes route-6 voices to the TV: turning on publishes the remap and branch
/// before the index; turning off zeroes the index before restoring them.
#[cfg(windows)]
fn apply_pad_route(active: bool, index: u32) {
    let _serial = PAD_PATCH.lock().unwrap_or_else(|e| e.into_inner());
    let stub = PAD_STUB.load(Ordering::Acquire);
    let base = IMAGE.load(Ordering::Acquire);
    if stub == 0 || base == 0 {
        return;
    }
    let active = active && SPEAKER_ON.load(Ordering::Acquire) && index != u32::MAX;
    let remap = if active {
        PAD_EFFECT_ROUTE as u32
    } else {
        PAD_REMAP_FROM
    };
    let branch: &[u8; 6] = if active {
        &[0x90; 6]
    } else {
        &PAD_BRANCH_EXPECTED
    };
    let imm = if active { index } else { 0 };
    // Only the immediate is written; the `mov eax` and `ret` laid out by
    // `install_pad_route` stay untouched.
    let stub_imm = stub + ROUTE_STUB_IMM;
    let moved = if active {
        write_code(base + PAD_BRANCH, branch)
            && write_code(base + PAD_REMAP, &remap.to_le_bytes())
            && write_code(stub_imm, &route_stub_imm(imm))
    } else {
        write_code(stub_imm, &route_stub_imm(0))
            && write_code(base + PAD_BRANCH, branch)
            && write_code(base + PAD_REMAP, &remap.to_le_bytes())
    };
    if !moved {
        tracing::warn!("audio: could not move effect route 6; it keeps its last routing");
    }
}

/// Tells the mixer whether a stream of ours plays on the controller now; the
/// pad-speaker effects only leave the TV while one does. Called from the
/// player thread and the mixer thread, so it only posts a request.
#[cfg(windows)]
fn speaker_stream(playing: bool) {
    PLAYING.store(playing, Ordering::Release);
    request_pad_route(playing);
}

/// Which hooks the two switches ask for. The group-creation hook exists only
/// for the controller speaker, so `VICTORY_DUALSENSE=1` with the speaker off
/// leaves the title's group creation untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlannedHooks {
    output_step: bool,
    group_create: bool,
    pad_route: bool,
}

fn planned_hooks(dualsense: bool, speaker: bool) -> PlannedHooks {
    let speaker = dualsense && speaker;
    PlannedHooks {
        output_step: dualsense,
        group_create: speaker,
        pad_route: speaker,
    }
}

/// Puts the hooks in front of the mixer's output step and (only when the
/// controller speaker is on) group creation, and starts the player, when
/// `VICTORY_DUALSENSE` asks for it.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    let on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
    let hooks = planned_hooks(on("VICTORY_DUALSENSE"), crate::dualsense::speaker_enabled());
    if !hooks.output_step {
        return;
    }
    LOG.store(on("VICTORY_HAPTICS_LOG"), Ordering::Relaxed);
    RUMBLE_MIX.store(rumble_mix_from_env().to_bits(), Ordering::Relaxed);
    let Some(output_at) = checked_site(size, OUTPUT_STEP, OUTPUT_PROLOGUE.len()) else {
        tracing::warn!("audio: not hooked, the mixer's output step is outside the image");
        return;
    };
    // The PS5 build sends effect route 6 to a mono `Pad` group, which feeds
    // only its pad's speaker port. `VICTORY_DUALSENSE_SPEAKER=1` asks for the
    // same routing; off by default, and the route only moves while our stream
    // plays it (see `apply_pad_route`).
    let mut pad_route = hooks.pad_route;
    if pad_route {
        if !group_chan_setup_ok(base, size) {
            tracing::warn!(
                "audio: the mono mix-bus setup is not the expected code; the pad-speaker route stays on the TV"
            );
            pad_route = false;
        } else {
            match unsafe { install_pad_route(base, size) } {
                Some(stub) => {
                    PAD_STUB.store(stub, Ordering::Release);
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
    }
    if pad_route {
        // The mixer/audio thread only posts route changes; this thread is the
        // one that writes the live code bytes.
        match std::thread::Builder::new()
            .name("victory-haptics-route".into())
            .spawn(pad_writer_run)
        {
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "audio: the route writer did not start; the pad-speaker stays on the TV");
                pad_route = false;
            }
        }
    }
    PAD_ROUTE_ON.store(pad_route, Ordering::Release);
    SCANNER_ON.store(
        pad_route && on("VICTORY_DUALSENSE_SPEAKER_SCANNER"),
        Ordering::Relaxed,
    );
    SPEAKER_ON.store(pad_route, Ordering::Release);
    IMAGE_SIZE.store(size, Ordering::Release);
    IMAGE.store(base, Ordering::Release);
    // Preallocate every ring before the title runs; the mixer thread only
    // pushes into them afterwards.
    let _ = RINGS.set(Rings::new(RING));
    HAPTICS_GAIN.store(
        gain_from_env("VICTORY_HAPTICS_GAIN_DB", DEFAULT_HAPTICS_GAIN_DB).to_bits(),
        Ordering::Relaxed,
    );
    SPEAKER_GAIN.store(
        gain_from_env("VICTORY_DUALSENSE_SPEAKER_GAIN_DB", DEFAULT_SPEAKER_GAIN_DB).to_bits(),
        Ordering::Relaxed,
    );
    // SAFETY: inside the mapped image (checked above); nothing runs yet. The
    // tree's detour helper uses `jmp [rip+0]`, so it preserves every register
    // (including RAX) and verifies the displaced prologue itself.
    if let Err(e) = unsafe {
        crate::detour::detour(
            base + output_at,
            &OUTPUT_PROLOGUE,
            &[],
            output_step as unsafe extern "system" fn(usize) as usize,
            &TRAMPOLINE,
        )
    } {
        tracing::warn!(error = %e, "audio: not hooked, the mixer's output step is not the expected code (another build?)");
        PAD_ROUTE_ON.store(false, Ordering::Release);
        SPEAKER_ON.store(false, Ordering::Release);
        SCANNER_ON.store(false, Ordering::Release);
        return;
    }
    if pad_route {
        let create_at = checked_site(size, GROUP_CREATE, GROUP_CREATE_PROLOGUE.len());
        let hooked = create_at.is_some_and(|at| {
            // SAFETY: inside the mapped image (checked above); nothing runs yet.
            unsafe {
                crate::detour::detour(
                    base + at,
                    &GROUP_CREATE_PROLOGUE,
                    &[],
                    group_create
                        as unsafe extern "system" fn(usize, *const u8, u32, u8, u32, u32) -> usize
                        as usize,
                    &CREATE_TRAMPOLINE,
                )
            }
            .is_ok()
        });
        if !hooked {
            tracing::warn!(
                "audio: group creation not hooked; the pad-speaker group cannot be created"
            );
            PAD_ROUTE_ON.store(false, Ordering::Release);
            SPEAKER_ON.store(false, Ordering::Release);
            SCANNER_ON.store(false, Ordering::Relaxed);
        }
    }
    // The host (`apps/victory`) wires the HID writer's scalar-rumble sink and
    // this module's streaming-state reporter: scalar rumble is fused into the
    // stream instead of switching the DualSense to HID rumble emulation, which
    // mutes USB channels 3-4. Keep `TRAMPOLINE` intact even if the player
    // thread fails to start so `output_step` can still chain back safely.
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
    use super::{
        BACKLOG, FRAME, HAPTICS_GAIN, LOG, RATE, RUMBLE_MIX, Resampler, RumbleSynth, SPEAKER_GAIN,
        current_rumble, interleave, rings,
    };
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
    /// Buffer asked of WASAPI and how full we keep it (100 ns units).
    const BUFFER_HNS: i64 = 400_000;
    /// `WAVE_FORMAT_IEEE_FLOAT` and `WAVE_FORMAT_EXTENSIBLE`.
    const FLOAT_TAG: u16 = 3;
    const EXTENSIBLE_TAG: u16 = 0xfffe;
    /// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`.
    const FLOAT_SUBTYPE: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    /// The host mixer's per-session state. We only ever read it: the user's
    /// volume and mute are not ours to change.
    pub(super) trait SessionAudit {
        fn volume(&self) -> Option<f32>;
        fn mute(&self) -> Option<bool>;
    }

    struct WasapiSession(ISimpleAudioVolume);

    impl SessionAudit for WasapiSession {
        fn volume(&self) -> Option<f32> {
            // SAFETY: a live COM interface on this thread.
            unsafe { self.0.GetMasterVolume().ok() }
        }

        fn mute(&self) -> Option<bool> {
            // SAFETY: as above.
            unsafe { self.0.GetMute().ok().map(|m| m.as_bool()) }
        }
    }

    /// Reports the session state without changing it.
    pub(super) fn observe_session(session: &impl SessionAudit) {
        // Read unconditionally: the log's level must not decide whether the
        // COM state is observed.
        let volume = session.volume();
        let mute = session.mute();
        tracing::info!(
            ?volume,
            ?mute,
            "audio: stream session volume (left as the user set it)"
        );
    }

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
            if let Some(state) = rings() {
                state.clear();
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }

    /// Whether an endpoint name is the controller's.
    pub(super) fn is_dualsense(name: &str) -> bool {
        name.contains("DualSense") || name.contains("Wireless Controller")
    }

    /// The endpoint must carry both routes: the speaker on channels 1/2 and
    /// the haptics on 3/4. A 1- or 2-channel endpoint would either drop the
    /// haptics or play the wrong channel, so it is skipped rather than used.
    const ROUTE_CHANNELS: u16 = 4;

    pub(super) fn endpoint_channels_ok(channels: u16) -> bool {
        channels == ROUTE_CHANNELS
    }

    /// Logs the controller's endpoints once, so a missing one is visible.
    static LISTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// The controller's endpoint: a render endpoint by its name, with the four
    /// channels both routes need.
    unsafe fn find() -> windows::core::Result<Option<(IMMDevice, String)>> {
        // SAFETY: COM calls with parameters built here; the property and the
        // mix format are read, then freed.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let list = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let listed = !LISTED.swap(true, Ordering::Relaxed);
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
                        usable = endpoint_channels_ok(channels),
                        "audio: DualSense render endpoint"
                    );
                }
                if endpoint_channels_ok(channels) {
                    return Ok(Some((device, name)));
                }
            }
            Ok(None)
        }
    }

    /// Marks the USB audio-haptics stream active while [`play`] runs: the HID
    /// writer (`victory-hle` `gameinput`) keeps the controller's rumble mode
    /// bits clear and hands the title's scalar rumble here to be fused into
    /// the waveform instead of switching the VCMs to HID rumble emulation.
    struct StreamingGuard;

    impl StreamingGuard {
        fn enter() -> Self {
            super::STREAMING.store(true, Ordering::Release);
            super::report_streaming(true);
            Self
        }
    }

    impl Drop for StreamingGuard {
        fn drop(&mut self) {
            super::STREAMING.store(false, Ordering::Release);
            super::report_streaming(false);
            super::RUMBLE_LEVELS.store(0, Ordering::Relaxed);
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
            // Report a per-application mute or low volume in the host mixer,
            // but never change it: that slider belongs to the user.
            if let Ok(session) = client.GetService::<ISimpleAudioVolume>() {
                observe_session(&WasapiSession(session));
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
                tracing::info!(
                    rate,
                    "audio: the controller's mix rate is not 48 kHz; audio is resampled to it"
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
            let _streaming = StreamingGuard::enter();
            tracing::info!(
                name,
                channels,
                rate,
                bits,
                tag,
                channel_mask = ?mask,
                buffer = size,
                rumble_mix =
                    format_args!("{:.2}", f32::from_bits(RUMBLE_MIX.load(Ordering::Relaxed))),
                "audio: playing speaker (1/2) and PadHaptics + fused rumble (3/4)"
            );
            let target = (u64::from(rate) * 25 / 1000) as u32;
            let target = target.max(FRAME as u32).min(size);
            // Source frames for `size` endpoint frames (the mixer is 48 kHz).
            let in_cap = ((size as f64 * f64::from(RATE) / f64::from(rate.max(1))).ceil() as usize
                + 4)
            .max(size as usize);
            let mut haptics = vec![[0f32; 2]; in_cap];
            let mut speaker = vec![[0f32; 2]; in_cap];
            let mut part = vec![[0f32; 2]; in_cap];
            let mut resampled_h = vec![[0f32; 2]; size as usize];
            let mut resampled_s = vec![[0f32; 2]; size as usize];
            let mut mixed = vec![0f32; size as usize * channels];
            let mut synth = RumbleSynth::new();
            let mut haptics_resampler = Resampler::new(rate);
            let mut speaker_resampler = Resampler::new(rate);
            let mut logged = Instant::now();
            let (mut played, mut starved) = (0u64, 0u64);
            loop {
                std::thread::sleep(Duration::from_millis(3));
                let padding = client.GetCurrentPadding()?;
                if padding >= target {
                    continue;
                }
                let want = (target - padding) as usize;
                let in_want = if rate == RATE {
                    want.min(haptics.len())
                } else {
                    ((want as f64 * f64::from(RATE) / f64::from(rate.max(1))).floor() as usize)
                        .max(1)
                        .min(haptics.len())
                };
                let (got_h, got_s, stats) = {
                    let Some(state) = rings() else {
                        return Ok(());
                    };
                    state.haptics.trim(BACKLOG);
                    let got_h = state.haptics.pop_into(&mut haptics[..in_want]);
                    speaker[..in_want].fill([0.0; 2]);
                    let mut got_s = 0usize;
                    for ring in &state.speaker {
                        ring.trim(BACKLOG);
                        let n = ring.pop_into(&mut part[..in_want]);
                        got_s = got_s.max(n);
                        for (dst, src) in speaker[..n].iter_mut().zip(&part[..n]) {
                            dst[0] += src[0];
                            dst[1] += src[1];
                        }
                    }
                    let logging =
                        LOG.load(Ordering::Relaxed) && logged.elapsed() >= Duration::from_secs(5);
                    let mut speaker_frames = 0u64;
                    let mut speaker_dropped = 0u64;
                    let mut speaker_peak = 0f32;
                    let haptics_stats = if logging {
                        state.haptics.reset_stats()
                    } else {
                        state.haptics.stats()
                    };
                    for ring in &state.speaker {
                        // The peak accumulates every frame the mixer produced
                        // since the last report, so the level line describes
                        // the whole interval, not only the frames played at
                        // this instant.
                        let (frames, dropped, peak) = if logging {
                            ring.reset_stats()
                        } else {
                            ring.stats()
                        };
                        speaker_frames += frames;
                        speaker_dropped += dropped;
                        speaker_peak = speaker_peak.max(peak);
                    }
                    (
                        got_h,
                        got_s,
                        (
                            haptics_stats.0,
                            haptics_stats.1,
                            haptics_stats.2,
                            speaker_frames,
                            speaker_dropped,
                            speaker_peak,
                        ),
                    )
                };
                let (target_low, target_high) = current_rumble();
                let mix = f32::from_bits(RUMBLE_MIX.load(Ordering::Relaxed));
                // Nothing to play: let the endpoint run dry (it plays silence)
                // rather than add latency ahead of the next sound.
                let mut got = got_h.max(got_s);
                // When both rings are quiet but SetRumbleState is active (or
                // decaying), synthesize a short chunk so rumble stays responsive
                // without adding latency ahead of the next haptic sound.
                if got == 0 && synth.is_active(target_low, target_high, mix) {
                    got = in_want.min(FRAME);
                    haptics[..got].fill([0.0; 2]);
                    speaker[..got].fill([0.0; 2]);
                } else if got_h < got {
                    haptics[got_h..got].fill([0.0; 2]);
                }
                if got > 0 {
                    // PadHaptics + fused scalar rumble, then the endpoint's rate.
                    let haptics_gain = f32::from_bits(HAPTICS_GAIN.load(Ordering::Relaxed));
                    let speaker_gain = f32::from_bits(SPEAKER_GAIN.load(Ordering::Relaxed));
                    for frame in &mut haptics[..got] {
                        *frame =
                            synth.process_frame(*frame, haptics_gain, target_low, target_high, mix);
                    }
                    let (ready_h, ready_s): (&[[f32; 2]], &[[f32; 2]]) = if rate == RATE {
                        (&haptics[..got], &speaker[..got])
                    } else {
                        let out_h = haptics_resampler.process(&haptics[..got], &mut resampled_h[..want]);
                        let out_s = speaker_resampler.process(&speaker[..got], &mut resampled_s[..want]);
                        let n = out_h.min(out_s);
                        (&resampled_h[..n], &resampled_s[..n])
                    };
                    if !ready_h.is_empty() {
                        let out_frames = ready_h.len();
                        let data = render.GetBuffer(out_frames as u32)?;
                        let out = &mut mixed[..out_frames * channels];
                        interleave(ready_h, ready_s, 1.0, speaker_gain, channels, out);
                        if float {
                            std::ptr::copy_nonoverlapping(
                                out.as_ptr(),
                                data.cast::<f32>(),
                                out.len(),
                            );
                        } else {
                            let data = std::slice::from_raw_parts_mut(data.cast::<i16>(), out.len());
                            for (d, &s) in data.iter_mut().zip(out.iter()) {
                                *d = (s * 32767.0) as i16;
                            }
                        }
                        render.ReleaseBuffer(out_frames as u32, 0)?;
                        played += out_frames as u64;
                    }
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
    fn ring_keeps_order_and_drops_when_full() {
        let r = Ring::new(4);
        r.push(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]);
        r.push(&[4.0, 5.0], &[-4.0, -5.0]);
        let (frames, dropped, peak) = r.stats();
        assert_eq!(dropped, 1);
        assert_eq!(frames, 2);
        assert_eq!(peak, 4.0);
        let mut out = [[0.0; 2]; 8];
        assert_eq!(r.pop_into(&mut out), 4);
        assert_eq!(
            out[..4],
            [[1.0, -1.0], [2.0, -2.0], [3.0, -3.0], [4.0, -4.0]]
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
    fn the_route_stub_is_exactly_mov_imm32_ret() {
        // The stub is laid out once, and a live switch rewrites only its
        // immediate: `b8 <imm32> c3` must stay six bytes for every index.
        assert_eq!(route_stub(0), [0xb8, 0, 0, 0, 0, 0xc3]);
        assert_eq!(assembled_route_stub(0), [0xb8, 0, 0, 0, 0, 0xc3]);
        assert_eq!(
            assembled_route_stub(0x1234_5678),
            [0xb8, 0x78, 0x56, 0x34, 0x12, 0xc3]
        );
        // A different index changes exactly the four immediate bytes.
        let mut first = assembled_route_stub(1);
        let second = assembled_route_stub(2);
        assert_eq!(first[0], 0xb8);
        assert_eq!(first[5], 0xc3);
        assert_eq!(&first[1..5], &[1, 0, 0, 0]);
        first[1..5].copy_from_slice(&route_stub_imm(2));
        assert_eq!(first, second);
        assert_eq!(second, [0xb8, 2, 0, 0, 0, 0xc3]);
        assert_eq!(ROUTE_STUB_IMM, 1);
    }

    #[test]
    fn the_pad_route_is_refused_on_wrong_bytes_or_bounds() {
        let size = ROUTE_TABLE + 20;
        let entry = i32::try_from(ROUTE_FALLBACK as i64 - ROUTE_TABLE as i64)
            .unwrap()
            .to_le_bytes();
        let remap = PAD_REMAP_FROM.to_le_bytes();
        let branch = PAD_BRANCH_EXPECTED;
        let plan = plan_pad_route(size, &entry, &remap, &branch).unwrap();
        assert_eq!(plan.entry, ROUTE_TABLE + 16);
        assert_eq!(plan.remap, PAD_REMAP);
        assert_eq!(plan.branch, PAD_BRANCH);
        assert_eq!(plan.lookup, ROUTE_LOOKUP);
        // One byte short of `ROUTE_TABLE + 20` is refused.
        assert!(plan_pad_route(size - 1, &entry, &remap, &branch).is_none());
        // Every site's bytes are checked before anything is patched.
        let mut wrong = branch;
        wrong[0] = 0x90;
        assert!(plan_pad_route(size, &entry, &remap, &wrong).is_none());
        let mut wrong = remap;
        wrong[0] = 0;
        assert!(plan_pad_route(size, &entry, &wrong, &branch).is_none());
        let mut wrong = entry;
        wrong[0] ^= 0xff;
        assert!(plan_pad_route(size, &wrong, &remap, &branch).is_none());
    }

    #[test]
    fn the_group_channel_setup_is_checked_before_it_is_called() {
        let mut image = vec![0u8; GROUP_CHAN_SETUP + GROUP_CHAN_SETUP_PROLOGUE.len()];
        image[GROUP_CHAN_SETUP..].copy_from_slice(&GROUP_CHAN_SETUP_PROLOGUE);
        let base = image.as_ptr() as usize;
        let size = image.len();
        assert!(group_chan_setup_ok(base, size));
        // Wrong bytes: never call the guessed RVA.
        image[GROUP_CHAN_SETUP] ^= 0xff;
        assert!(!group_chan_setup_ok(base, size));
        // Bounds: one byte short of the prologue.
        image[GROUP_CHAN_SETUP] ^= 0xff;
        assert!(!group_chan_setup_ok(base, size - 1));
    }

    #[test]
    fn hook_installation_follows_both_switches() {
        // VICTORY_DUALSENSE off: nothing installed.
        assert_eq!(
            planned_hooks(false, false),
            PlannedHooks {
                output_step: false,
                group_create: false,
                pad_route: false,
            }
        );
        assert_eq!(planned_hooks(false, true), planned_hooks(false, false));
        // Haptics on, speaker off: only the output step is hooked.
        assert_eq!(
            planned_hooks(true, false),
            PlannedHooks {
                output_step: true,
                group_create: false,
                pad_route: false,
            }
        );
        // Both on: the output step and group creation, and the route setup.
        assert_eq!(
            planned_hooks(true, true),
            PlannedHooks {
                output_step: true,
                group_create: true,
                pad_route: true,
            }
        );
    }

    #[test]
    fn rings_are_preallocated_and_never_grow() {
        assert!(RING.is_power_of_two());
        let rings = Rings::new(16);
        for target in [
            Target::Haptics,
            Target::Speaker,
            Target::ScannerPos,
            Target::ScannerFe,
        ] {
            assert_eq!(rings.ring(target).capacity(), 16);
        }
        // The mixer never allocates: pushing past the fixed capacity drops
        // the incoming frames and counts them.
        for _ in 0..24 {
            rings.ring(Target::Speaker).push(&[0.5], &[0.5]);
        }
        assert_eq!(rings.ring(Target::Speaker).capacity(), 16);
        let (frames, dropped, peak) = rings.ring(Target::Speaker).stats();
        assert_eq!(frames, 24);
        assert_eq!(dropped, 8);
        assert_eq!(peak, 0.5);
        // `take`/pop is a read of those preallocated slots.
        let mut out = [[0.0; 2]; 16];
        assert_eq!(rings.ring(Target::Speaker).pop_into(&mut out), 16);
        assert_eq!(out[0], [0.5, 0.5]);
    }

    #[cfg(windows)]
    #[test]
    fn endpoint_channels_must_carry_both_routes() {
        for channels in [0u16, 1, 2, 3, 6, 8] {
            assert!(!player::endpoint_channels_ok(channels), "{channels}");
        }
        assert!(player::endpoint_channels_ok(4));
    }

    #[cfg(windows)]
    #[test]
    fn the_stream_session_is_only_read() {
        use std::cell::Cell;

        struct RecordingSession {
            volume: Cell<usize>,
            mute: Cell<usize>,
        }

        impl player::SessionAudit for RecordingSession {
            fn volume(&self) -> Option<f32> {
                self.volume.set(self.volume.get() + 1);
                Some(0.25)
            }

            fn mute(&self) -> Option<bool> {
                self.mute.set(self.mute.get() + 1);
                Some(true)
            }
        }

        let session = RecordingSession {
            volume: Cell::new(0),
            mute: Cell::new(0),
        };
        player::observe_session(&session);
        // Only reads: there is no setter in the trait, so play cannot change
        // the user's volume or mute.
        assert_eq!(session.volume.get(), 1);
        assert_eq!(session.mute.get(), 1);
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

    #[test]
    fn the_soft_limiter_is_transparent_until_the_knee_and_bounded_after() {
        for x in [-0.75, -0.1, 0.0, 0.25, 0.75] {
            assert_eq!(soft_limit(x), x);
        }
        assert!((soft_limit(1.0) - (0.75 + 0.25 * 1.0f32.tanh())).abs() < 1e-6);
        assert!((soft_limit(-1.0) + (0.75 + 0.25 * 1.0f32.tanh())).abs() < 1e-6);
        for x in [2.0, 100.0, -100.0] {
            let y = soft_limit(x);
            assert!((-1.0..=1.0).contains(&y), "{x} limited to {y}");
            assert_eq!(y.signum(), x.signum());
        }
        // Well above the knee it is strictly below full scale; only far above
        // (where f32 rounds `tanh`) does it reach it.
        assert!(soft_limit(2.0) < 1.0 && soft_limit(-2.0) > -1.0);
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(soft_limit(f32::INFINITY), 0.0);
    }

    #[test]
    fn the_synth_carries_rumble_and_the_pad_signal() {
        let mut synth = RumbleSynth::new();
        // No pad signal, a low motor at 0.8: after a few milliseconds there is
        // a bounded stereo waveform, left weighted to the low motor.
        let mut last = [0.0f32; 2];
        for _ in 0..480 {
            last = synth.process_frame([0.0, 0.0], 1.0, 0.8, 0.0, 0.65);
            assert!(last[0].abs() < 1.0 && last[1].abs() < 1.0);
        }
        assert!(last[0].abs() > 1e-3 && last[1].abs() > 1e-3);
        // A quiet stream with a zero mix leaves the authored signal only.
        let mut passthrough = RumbleSynth::new();
        let frame = passthrough.process_frame([0.5, -0.5], 1.0, 1.0, 1.0, 0.0);
        assert_eq!(frame, [0.5, -0.5]);
        // Rumble decays back to silence once the motors stop.
        let mut decaying = RumbleSynth::new();
        for _ in 0..480 {
            decaying.process_frame([0.0, 0.0], 1.0, 1.0, 1.0, 0.65);
        }
        let mut tail = [0.0f32; 2];
        for _ in 0..48_000 {
            tail = decaying.process_frame([0.0, 0.0], 1.0, 0.0, 0.0, 0.65);
        }
        assert_eq!(tail, [0.0, 0.0]);
        assert!(!decaying.is_active(0.0, 0.0, 0.65));
    }

    #[test]
    fn the_synth_ducks_under_loud_authored_haptics() {
        let mut quiet = RumbleSynth::new();
        let mut loud = RumbleSynth::new();
        // Warm both envelopes with the same motor levels.
        for _ in 0..4800 {
            quiet.process_frame([0.0, 0.0], 1.0, 1.0, 1.0, 0.65);
            loud.process_frame([0.3, 0.3], 1.0, 1.0, 1.0, 0.65);
        }
        // With the pad loud, the synthesized part is ducked: subtracting the
        // authored signal leaves less than with a silent pad.
        let [ql, qr] = quiet.process_frame([0.0, 0.0], 1.0, 1.0, 1.0, 0.65);
        let [ll, _] = loud.process_frame([0.3, 0.3], 1.0, 1.0, 1.0, 0.65);
        assert!((ll - 0.3).abs() < (ql - 0.0).abs().max(1e-6));
        let _ = qr;
    }

    #[test]
    fn the_resampler_keeps_ratios_and_the_engine_rate_is_identity() {
        let input: Vec<[f32; 2]> = (0..480).map(|i| [i as f32, -(i as f32)]).collect();
        let mut same = Resampler::new(RATE);
        let mut out = vec![[0.0f32; 2]; 512];
        let n = same.process(&input, &mut out);
        // The play loop bypasses the resampler at the engine rate; used anyway,
        // identity keeps every frame (the last has no successor to interpolate to).
        assert!((479..=480).contains(&n));
        assert_eq!(&out[..4], &input[..4]);

        let mut down = Resampler::new(44_100);
        let n = down.process(&input, &mut out);
        // 48 kHz -> 44.1 kHz yields fewer than the input frames.
        assert!(n > 400 && n < 480, "down-sampled {n}");

        let mut up = Resampler::new(96_000);
        let mut big = vec![[0.0f32; 2]; 2048];
        let n = up.process(&input, &mut big);
        assert!(n > 480, "up-sampled {n}");

        // Short output buffers are respected, and an empty input yields nothing.
        let mut short = Resampler::new(44_100);
        let mut two = [[0.0f32; 2]; 2];
        assert!(short.process(&input, &mut two) <= 2);
        assert_eq!(same.process(&[], &mut out), 0);
    }

    #[test]
    fn set_rumble_packs_clamps_and_handles_non_finite() {
        set_rumble(0.5, 1.0);
        let (low, high) = current_rumble();
        assert!((low - 0.5).abs() < 1e-3);
        assert!((high - 1.0).abs() < 1e-3);
        set_rumble(f32::NAN, -0.5);
        let (low, high) = current_rumble();
        assert_eq!(low, 0.0);
        assert_eq!(high, 0.0);
    }

    #[test]
    fn the_rumble_mix_parses_with_off_words_and_clamps() {
        assert_eq!(parse_rumble_mix(None), DEFAULT_RUMBLE_MIX);
        assert_eq!(parse_rumble_mix(Some("")), DEFAULT_RUMBLE_MIX);
        assert_eq!(parse_rumble_mix(Some("0")), 0.0);
        assert_eq!(parse_rumble_mix(Some("off")), 0.0);
        assert_eq!(parse_rumble_mix(Some("no")), 0.0);
        assert_eq!(parse_rumble_mix(Some("0.4")), 0.4);
        assert_eq!(parse_rumble_mix(Some("2.0")), 1.5);
        assert_eq!(parse_rumble_mix(Some("-1")), 0.0);
        assert_eq!(parse_rumble_mix(Some("bogus")), DEFAULT_RUMBLE_MIX);
    }
}
