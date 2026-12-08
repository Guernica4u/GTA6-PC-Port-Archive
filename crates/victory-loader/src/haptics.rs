//! DualSense haptics (`VICTORY_DUALSENSE=1`): the PS5 build's haptic sounds,
//! played on the controller's actuators.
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
//! on the title's mixer thread once per frame for each live group) copies
//! that group's two channels into a ring; a thread of ours plays the ring on
//! channels 3 and 4 (the actuators) of the controller's 4-channel USB audio
//! endpoint, "Speakers (DualSense Wireless Controller)", through WASAPI in
//! shared mode. Channels 1 and 2 (the pad's speaker) stay silent. When the
//! group has nothing to play the title skips it, and the endpoint plays
//! silence.
//!
//! Gain: the title's audio settings give haptics +14 dB on PC with a PS5
//! controller (`Haptics_PC_With_PS5_Controller_Gain`, our case: Windows
//! audio to the controller) and +20 dB on the PS5 (`Haptics_PS5_Gain`); the
//! Xbox build applies neither. The default is +8 dB: in play the group peaks
//! around -5 dBFS, so +14 clips the loudest events, and +8 felt right on a
//! wired pad. `VICTORY_HAPTICS_GAIN_DB` overrides it. `VICTORY_HAPTICS_LOG=1`
//! logs the group's state once and the levels and frame counts every few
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

use std::f32::consts::TAU;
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
/// The mix group manager (a pointer, title offset) and the `PadHaptics`
/// group's index (u16, a field of the audio engine object at 0x14aa31d00).
const MANAGER: usize = 0xa92_4088;
const PAD_HAPTICS_ID: usize = 0xaa3_6944;
/// In the manager: group count (u32) and the groups (pointer).
const GROUP_COUNT: usize = 0x14;
const GROUPS: usize = 0x18;
const GROUP_SIZE: usize = 0x820;
/// In a group: channel buffer pointers, channel count, output object,
/// output (send) count.
const GROUP_BUFFERS: usize = 0x670;
const GROUP_CHANNELS: usize = 0x7d0;
const GROUP_OUTPUT: usize = 0x7b0;
const GROUP_SENDS: usize = 0x7cc;

/// Samples per channel in a mixer frame.
const FRAME: usize = 256;
/// The mixer's and the controller's rate.
const RATE: u32 = 48_000;
/// Ring capacity in stereo frames (~85 ms); older audio is dropped beyond it.
const RING: usize = 4096;
/// Most frames kept waiting for the player (~43 ms).
const BACKLOG: usize = 2048;
const DEFAULT_GAIN_DB: f32 = 8.0;
/// Default level of the synthesized (scalar) rumble under `PadHaptics`.
const DEFAULT_RUMBLE_MIX: f32 = 0.65;
/// The soft-knee limiter is transparent below this absolute level.
const LIMITER_KNEE: f32 = 0.75;
const LIMITER_HEADROOM: f32 = 1.0 - LIMITER_KNEE;

static IMAGE: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static LOG: AtomicBool = AtomicBool::new(false);
static DESCRIBED: AtomicBool = AtomicBool::new(false);
/// Linear gain, as f32 bits.
static GAIN: AtomicU32 = AtomicU32::new(0);
/// Whether the WASAPI stream to the controller's actuators is running.
static STREAMING: AtomicBool = AtomicBool::new(false);
/// Synthesized-rumble mix level (`0.0..=1.5`), as f32 bits.
static RUMBLE_MIX: AtomicU32 = AtomicU32::new(0);
/// Latest `SetRumbleState` motor levels packed as `(low_u16 << 16) | high_u16`.
static RUMBLE_LEVELS: AtomicU32 = AtomicU32::new(0);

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

static RING_STATE: Mutex<Option<Ring>> = Mutex::new(None);

fn lock() -> std::sync::MutexGuard<'static, Option<Ring>> {
    RING_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Writes `frames` (stereo, before gain) into `out`, an interleaved buffer of
/// `channels` channels, on channels 3 and 4; every other channel is zero.
fn interleave(frames: &[[f32; 2]], gain: f32, channels: usize, out: &mut [f32]) {
    out.fill(0.0);
    if channels < 4 {
        return;
    }
    for (frame, o) in frames.iter().zip(out.chunks_exact_mut(channels)) {
        o[2] = (frame[0] * gain).clamp(-1.0, 1.0);
        o[3] = (frame[1] * gain).clamp(-1.0, 1.0);
    }
}

fn gain_from_env() -> f32 {
    let db = std::env::var("VICTORY_HAPTICS_GAIN_DB")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|db| db.is_finite())
        .unwrap_or(DEFAULT_GAIN_DB);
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
    if val == "0" || val.eq_ignore_ascii_case("off") || val.eq_ignore_ascii_case("false") || val.eq_ignore_ascii_case("no") {
        return 0.0;
    }
    val.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map_or(DEFAULT_RUMBLE_MIX, |v| v.clamp(0.0, 1.5))
}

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
    RUMBLE_LEVELS.store((u32::from(pack(low)) << 16) | u32::from(pack(high)), Ordering::Relaxed);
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

fn report_streaming(on: bool) {
    let at = STREAMING_REPORTER.load(Ordering::Acquire);
    if at != 0 {
        // SAFETY: only `set_streaming_reporter` stores, and only a real
        // `fn(bool)` address it was given; zero is never transmuted.
        let reporter: fn(bool) = unsafe { std::mem::transmute(at) };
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

        let c_low = if target_low > self.env_low { ATTACK } else { RELEASE };
        let c_high = if target_high > self.env_high { ATTACK } else { RELEASE };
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
        let c_pad = if pad_mag > self.pad_env { PAD_ATTACK } else { PAD_RELEASE };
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
        let w_low = ((TAU * self.phase_low).sin() + 0.30 * (2.0 * TAU * self.phase_low).sin()) * 0.78;

        // High-frequency actuator carrier (145..185 Hz texture + 1.62x overtone).
        let f_high = 145.0 + 40.0 * self.env_high;
        self.phase_high = (self.phase_high + f_high * inv_rate).fract();
        self.phase_high2 = (self.phase_high2 + (f_high * 1.62) * inv_rate).fract();
        let w_high = ((TAU * self.phase_high).sin() + 0.28 * (TAU * self.phase_high2).sin()) * 0.78;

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

/// The `PadHaptics` group, once the title has made it.
///
/// # Safety
/// The title's image is mapped at `base`.
unsafe fn pad_haptics_group(base: usize) -> Option<usize> {
    // SAFETY: globals of the mapped image; the manager and its groups are the
    // title's, alive while its mixer runs.
    unsafe {
        let manager = std::ptr::read_volatile((base + MANAGER) as *const usize);
        if manager == 0 {
            return None;
        }
        let id = std::ptr::read_volatile((base + PAD_HAPTICS_ID) as *const u16);
        let count = std::ptr::read_volatile((manager + GROUP_COUNT) as *const u32);
        let groups = std::ptr::read_volatile((manager + GROUPS) as *const usize);
        (id != 0xffff && u32::from(id) < count && groups != 0)
            .then(|| groups + usize::from(id) * GROUP_SIZE)
    }
}

/// In front of the mixer's per-group output step.
unsafe extern "system" fn output_step(group: usize) {
    let base = IMAGE.load(Ordering::Relaxed);
    // SAFETY: the title's group, on its mixer thread, after the frame's mix and effects.
    unsafe {
        if pad_haptics_group(base) == Some(group) {
            take(group);
        }
        let original = TRAMPOLINE.load(Ordering::Relaxed);
        std::mem::transmute::<usize, unsafe extern "system" fn(usize)>(original)(group);
    }
}

/// Copies the group's frame into the ring.
///
/// # Safety
/// `group` is the title's `PadHaptics` group, during its output step.
unsafe fn take(group: usize) {
    // SAFETY: fields of the title's group; its buffers hold FRAME floats each.
    unsafe {
        let channels = std::ptr::read_volatile((group + GROUP_CHANNELS) as *const u32) as usize;
        let buffers = (group + GROUP_BUFFERS) as *const *const f32;
        if LOG.load(Ordering::Relaxed) && !DESCRIBED.swap(true, Ordering::Relaxed) {
            tracing::info!(
                group = format_args!("{group:#x}"),
                channels,
                output = format_args!(
                    "{:#x}",
                    std::ptr::read_volatile((group + GROUP_OUTPUT) as *const usize)
                ),
                sends = std::ptr::read_volatile((group + GROUP_SENDS) as *const u32),
                "haptics: first PadHaptics frame"
            );
        }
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
        if let Some(ring) = lock().as_mut() {
            ring.push(left, right);
        }
    }
}

/// Puts the hook in front of the mixer's output step and starts the player,
/// when `VICTORY_DUALSENSE` asks for it.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
    if !on("VICTORY_DUALSENSE") {
        return;
    }
    LOG.store(on("VICTORY_HAPTICS_LOG"), Ordering::Relaxed);
    RUMBLE_MIX.store(rumble_mix_from_env().to_bits(), Ordering::Relaxed);
    if OUTPUT_STEP + OUTPUT_PROLOGUE.len() > size {
        return;
    }
    let at = base + OUTPUT_STEP;
    // SAFETY: inside the mapped image (checked above); nothing runs yet.
    let found = unsafe { std::slice::from_raw_parts(at as *const u8, OUTPUT_PROLOGUE.len()) };
    if found != OUTPUT_PROLOGUE {
        tracing::warn!(
            "haptics: not hooked, the mixer's output step is not the expected code (another build?)"
        );
        return;
    }
    let jump = |to: usize| -> [u8; 14] {
        let mut j = [0xff, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        j[6..].copy_from_slice(&(to as u64).to_le_bytes());
        j
    };
    // SAFETY: a fresh writable page of our own for the trampoline, switched
    // to RX after writing.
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
        return;
    }
    // SAFETY: our page: the displaced prologue, then a jump back after it,
    // then mark RX and flush instruction cache.
    unsafe {
        std::ptr::copy_nonoverlapping(OUTPUT_PROLOGUE.as_ptr(), trampoline, OUTPUT_PROLOGUE.len());
        let back = jump(at + OUTPUT_PROLOGUE.len());
        std::ptr::copy_nonoverlapping(
            back.as_ptr(),
            trampoline.add(OUTPUT_PROLOGUE.len()),
            back.len(),
        );
        let mut old_tramp = 0;
        if VirtualProtect(trampoline.cast(), 64, PAGE_EXECUTE_READ, &mut old_tramp) == 0 {
            tracing::warn!("haptics: not hooked, trampoline would not become executable");
            // W^X hygiene: the writable page is never left for an unwritable
            // trampoline to sit in.
            let _ = VirtualFree(trampoline.cast(), 0, MEM_RELEASE);
            return;
        }
        FlushInstructionCache(GetCurrentProcess(), trampoline.cast(), 64);
    }
    *lock() = Some(Ring::new(RING));
    GAIN.store(gain_from_env().to_bits(), Ordering::Relaxed);
    TRAMPOLINE.store(trampoline as usize, Ordering::Relaxed);
    IMAGE.store(base, Ordering::Relaxed);
    let mut patch = [0x90u8; OUTPUT_PROLOGUE.len()];
    patch[..14].copy_from_slice(&jump(
        output_step as unsafe extern "system" fn(usize) as usize,
    ));
    let mut old = 0;
    // SAFETY: the title's function head (checked above), made writable for the write and put back.
    unsafe {
        if VirtualProtect(
            at as *const _,
            patch.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        ) == 0
        {
            tracing::warn!("haptics: not hooked, the mixer's code would not become writable");
            let _ = VirtualFree(trampoline.cast(), 0, MEM_RELEASE);
            TRAMPOLINE.store(0, Ordering::Relaxed);
            return;
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, patch.len());
        VirtualProtect(at as *const _, patch.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, patch.len());
    }
    // The host (`apps/victory`) wires the HID writer's scalar-rumble sink and
    // this module's streaming-state reporter: scalar rumble is fused into the
    // stream instead of switching the DualSense to HID rumble emulation, which
    // mutes USB channels 3-4.
    if let Err(e) = std::thread::Builder::new()
        .name("victory-haptics".into())
        .spawn(player::run)
    {
        tracing::warn!(error = %e, "haptics: the player thread did not start");
        TRAMPOLINE.store(0, Ordering::Relaxed);
        // SAFETY: the fresh page is ours and nothing runs from it any more.
        let _ = unsafe { VirtualFree(trampoline.cast(), 0, MEM_RELEASE) };
        return;
    }
    tracing::info!(
        gain_db = format_args!(
            "{:.1}",
            20.0 * f32::from_bits(GAIN.load(Ordering::Relaxed)).log10()
        ),
        log = LOG.load(Ordering::Relaxed),
        "haptics: the PadHaptics submix goes to the DualSense's actuators (VICTORY_DUALSENSE, VICTORY_HAPTICS_GAIN_DB, VICTORY_HAPTICS_LOG)"
    );
}

/// Plays the ring on the controller's audio endpoint.
#[cfg(windows)]
mod player {
    use super::{
        BACKLOG, FRAME, GAIN, LOG, RATE, RUMBLE_MIX, Resampler, RumbleSynth, current_rumble,
        interleave, lock,
    };
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient, IMMDevice,
        IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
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

    pub fn run() {
        // SAFETY: COM on this thread of ours.
        if let Err(e) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
            tracing::warn!(error = %e, "haptics: no COM; not played");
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
                        tracing::warn!(error = %e, "haptics: playback stopped; looking for the controller again");
                    }
                }
                Ok(None) if !announced => {
                    tracing::warn!(
                        "haptics: no 4-channel DualSense audio endpoint (connect it by USB); looking again every few seconds"
                    );
                    announced = true;
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "haptics: could not list audio endpoints"),
            }
            if let Some(ring) = lock().as_mut() {
                ring.clear();
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }

    /// Whether an endpoint name is the controller's.
    pub(super) fn is_dualsense(name: &str) -> bool {
        name.contains("DualSense") || name.contains("Wireless Controller")
    }

    /// The controller's endpoint: a render endpoint by its name, with 4 channels.
    unsafe fn find() -> windows::core::Result<Option<(IMMDevice, String)>> {
        // SAFETY: COM calls with parameters built here; the property and the
        // mix format are read, then freed.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let list = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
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
                let channels = (*format).nChannels;
                CoTaskMemFree(Some(format as *const _));
                if channels == 4 {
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
            let result =
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, BUFFER_HNS, 0, format, None);
            CoTaskMemFree(Some(format as *const _));
            result?;
            if !(float && bits == 32 || !float && bits == 16) {
                tracing::warn!(
                    bits,
                    float,
                    "haptics: the controller's mix format is not 32-bit float or 16-bit; not played"
                );
                return Ok(());
            }
            if rate != RATE {
                tracing::info!(
                    rate,
                    "haptics: the controller's mix rate is not 48 kHz; haptics is resampled to it"
                );
            }
            let size = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;
            let _streaming = StreamingGuard::enter();
            tracing::info!(
                name,
                channels,
                rate,
                bits,
                buffer = size,
                rumble_mix =
                    format_args!("{:.2}", f32::from_bits(RUMBLE_MIX.load(Ordering::Relaxed))),
                "haptics: playing PadHaptics + fused rumble on the controller's channels 3 and 4"
            );
            let target = (u64::from(rate) * 25 / 1000) as u32;
            let target = target.max(FRAME as u32).min(size);
            // Source frames for `size` endpoint frames (the mixer is 48 kHz).
            let in_cap = ((size as f64 * f64::from(RATE) / f64::from(rate.max(1))).ceil() as usize
                + 4)
            .max(size as usize);
            let mut frames = vec![[0f32; 2]; in_cap];
            let mut resampled = vec![[0f32; 2]; size as usize];
            let mut mixed = vec![0f32; size as usize * channels];
            let mut synth = RumbleSynth::new();
            let mut resampler = Resampler::new(rate);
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
                    want.min(frames.len())
                } else {
                    ((want as f64 * f64::from(RATE) / f64::from(rate.max(1))).floor() as usize)
                        .max(1)
                        .min(frames.len())
                };
                let (mut got, stats) = {
                    let mut guard = lock();
                    let Some(ring) = guard.as_mut() else {
                        return Ok(());
                    };
                    ring.trim(BACKLOG);
                    let got = ring.pop_into(&mut frames[..in_want]);
                    let stats = (ring.frames, ring.dropped, ring.peak);
                    if LOG.load(Ordering::Relaxed) && logged.elapsed() >= Duration::from_secs(5) {
                        ring.frames = 0;
                        ring.dropped = 0;
                        ring.peak = 0.0;
                    }
                    (got, stats)
                };
                let (target_low, target_high) = current_rumble();
                let mix = f32::from_bits(RUMBLE_MIX.load(Ordering::Relaxed));
                // When PadHaptics is quiet but SetRumbleState is active (or
                // decaying), synthesize a short chunk so rumble stays responsive
                // without adding latency ahead of the next haptic sound.
                if got == 0 && synth.is_active(target_low, target_high, mix) {
                    got = in_want.min(FRAME);
                    frames[..got].fill([0.0; 2]);
                }
                // Nothing to play: let the endpoint run dry (it plays silence)
                // rather than add latency ahead of the next haptic sound.
                if got > 0 {
                    // PadHaptics + fused scalar rumble, then the endpoint's rate.
                    let gain = f32::from_bits(GAIN.load(Ordering::Relaxed));
                    for frame in &mut frames[..got] {
                        *frame = synth.process_frame(*frame, gain, target_low, target_high, mix);
                    }
                    let ready: &[[f32; 2]] = if rate == RATE {
                        &frames[..got]
                    } else {
                        let out_n = resampler.process(&frames[..got], &mut resampled[..want]);
                        &resampled[..out_n]
                    };
                    if !ready.is_empty() {
                        let out_frames = ready.len();
                        let data = render.GetBuffer(out_frames as u32)?;
                        let out = &mut mixed[..out_frames * channels];
                        interleave(ready, 1.0, channels, out);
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
                        mixer_frames_per_s = stats.0 as f32 / secs,
                        dropped = stats.1,
                        peak_db = 20.0 * stats.2.max(1e-9).log10(),
                        played_per_s = played as f32 / secs,
                        starved,
                        "haptics: levels"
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
    fn interleaves_on_channels_3_and_4() {
        let mut out = [9.0f32; 8];
        interleave(&[[0.1, -0.2], [0.5, 0.9]], 2.0, 4, &mut out);
        assert_eq!(out, [0.0, 0.0, 0.2, -0.4, 0.0, 0.0, 1.0, 1.0]);
        // Fewer than 4 channels: nothing is played.
        let mut out = [9.0f32; 4];
        interleave(&[[0.1, 0.2], [0.3, 0.4]], 1.0, 2, &mut out);
        assert_eq!(out, [0.0; 4]);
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
