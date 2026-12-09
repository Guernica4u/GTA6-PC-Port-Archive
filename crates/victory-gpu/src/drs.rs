//! Adaptive render scale (DRS) targeting a frame time: `VICTORY_DRS=1`, off
//! by default (`VICTORY_DRS_TARGET_FPS`, `VICTORY_DRS_MIN_SCALE`,
//! `VICTORY_DRS_MAX_SCALE`, each with a default; the overlay's F1 menu has
//! the on/off switch for the next start too, saved in `overlay.txt`).
//!
//! [`Controller`] is pure: presented title-frame times in (one sample per
//! frame), a render scale out, clamped to `[min_scale, max_scale]`, quantized
//! to [`STEP`], with a dead band around the target frame time, a cooldown
//! after each change, and an up-step slower than a down-step (a load spike
//! lowers it quickly; a quiet scene raises it carefully). It changes nothing
//! while the frame times are in the band, ignores a one-off hitch, and settles
//! for a moment at the start of a run.
//!
//! **Where the scale is applied.** The title sizes its scene render targets
//! from a scale constant inside its own image *before its code runs*
//! (`apps/victory/src/fsr_4k.rs` writes it into the loaded image; the FSR
//! upscaling dispatch then receives that size each frame and is not ours to
//! change without the title re-creating those targets). So this run's scale
//! was fixed at load: the controller reads the frame times of this run and
//! keeps the scale the *next* start will use, saved as `drs_scale` in
//! `overlay.txt` and applied by `fsr_4k.rs` at the next load — its "safe
//! point". Making it live needs the title to re-derive the render size and
//! re-create the FSR context and its scene targets mid-run; the pieces the
//! frame-time stream feeds ([`Status`], the saved scale) are what that would
//! drive.
//!
//! Default off: without `VICTORY_DRS=1` nothing here reads a sample, and the
//! FSR path uses the preset's own render scale exactly as before.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The render-scale step the controller moves in (5% of the output).
pub const STEP: f32 = 0.05;
/// The smallest render scale offered unless `VICTORY_DRS_MIN_SCALE` asks for
/// another (0.5: half the output's width and height).
pub const DEFAULT_MIN_SCALE: f32 = 0.5;
/// The largest render scale, the output size itself.
pub const DEFAULT_MAX_SCALE: f32 = 1.0;
/// The frame rate used when no target is asked for.
pub const DEFAULT_TARGET_FPS: f32 = 60.0;
/// The accepted target frame rate range.
pub const MIN_TARGET_FPS: f32 = 10.0;
pub const MAX_TARGET_FPS: f32 = 480.0;

/// Half-width of the dead band around the target frame time: within ±6% the
/// scale is left alone.
const BAND: f32 = 0.06;
/// Frames over target it takes to step down.
const DOWN_FRAMES: u32 = 6;
/// Frames under target it takes to step up (slower than down).
const UP_FRAMES: u32 = 24;
/// Frames ignored after a change while the scene settles.
const COOLDOWN_FRAMES: u32 = 30;
/// Frames ignored at the start of a run (loading, shaders compiling).
const SETTLE_FRAMES: u32 = 45;
/// A frame time above this is a hitch (a stall or a tab-out), not a load;
/// it is ignored rather than stepping the scale down for one frame.
const HITCH_MS: f32 = 400.0;
/// Seconds between the periodic `tracing::debug!` status lines.
const LOG_EVERY_SECS: u64 = 5;
/// What a scale compares equal to within this.
const EPSILON: f32 = 0.001;

/// The switches this run was given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    /// `VICTORY_DRS=1` (or the F1 menu's switch, remembered for the next
    /// start).
    pub enabled: bool,
    /// `VICTORY_DRS_TARGET_FPS`: the frame rate the controller holds.
    pub target_fps: f32,
    /// `VICTORY_DRS_MIN_SCALE`: 0.25 to 1.0 (or `25` to `100`), a multiple
    /// of [`STEP`] once parsed.
    pub min_scale: f32,
    /// `VICTORY_DRS_MAX_SCALE`: 0.25 to 1.0 (or `25` to `100`), a multiple
    /// of [`STEP`] once parsed.
    pub max_scale: f32,
}

impl Config {
    /// Off, with the defaults: what a run without `VICTORY_DRS` has.
    pub const OFF: Config = Config {
        enabled: false,
        target_fps: DEFAULT_TARGET_FPS,
        min_scale: DEFAULT_MIN_SCALE,
        max_scale: DEFAULT_MAX_SCALE,
    };

    /// The switches as given: `drs`, `target`, `min`, `max` are the values
    /// of the four variables (`None`: unset), `default_target` the frame
    /// rate to hold when no target is given (the run's frame cap). `Err`:
    /// what is wrong with them; the caller says so and leaves DRS off.
    pub fn parse(
        drs: Option<&str>,
        target: Option<&str>,
        min: Option<&str>,
        max: Option<&str>,
        default_target: f32,
    ) -> Result<Config, String> {
        let enabled = match drs.map(str::trim) {
            None | Some("" | "0" | "off" | "false" | "no") => false,
            Some("1" | "on" | "true" | "yes") => true,
            Some(other) => {
                return Err(format!("VICTORY_DRS={other}: expected 1 (on) or 0 (off)"));
            }
        };
        let target_fps = match target.map(str::trim).filter(|v| !v.is_empty()) {
            None => default_target,
            Some(spec) => {
                let fps: f32 = spec
                    .parse::<f32>()
                    .ok()
                    .filter(|fps| fps.is_finite())
                    .ok_or_else(|| {
                        format!("VICTORY_DRS_TARGET_FPS={spec}: expected a frame rate")
                    })?;
                if !(MIN_TARGET_FPS..=MAX_TARGET_FPS).contains(&fps) {
                    return Err(format!(
                        "VICTORY_DRS_TARGET_FPS={spec}: expected {MIN_TARGET_FPS} to {MAX_TARGET_FPS}"
                    ));
                }
                fps
            }
        };
        let min_scale = quantize(parse_scale(
            "VICTORY_DRS_MIN_SCALE",
            min,
            DEFAULT_MIN_SCALE,
        )?);
        let max_scale = quantize(parse_scale(
            "VICTORY_DRS_MAX_SCALE",
            max,
            DEFAULT_MAX_SCALE,
        )?);
        if min_scale > max_scale {
            return Err(format!(
                "VICTORY_DRS_MIN_SCALE={min_scale} is above VICTORY_DRS_MAX_SCALE={max_scale}"
            ));
        }
        Ok(Config {
            enabled,
            target_fps,
            min_scale,
            max_scale,
        })
    }

    /// The frame time the controller holds, in milliseconds.
    pub fn target_frame_ms(&self) -> f32 {
        1000.0 / self.target_fps
    }

    /// The frame rate a run capped at `interval_ms` should hold: the cap
    /// itself (scaling cannot beat a frame cap), else [`DEFAULT_TARGET_FPS`].
    pub fn target_for_cap(interval_ms: Option<f32>) -> f32 {
        match interval_ms.filter(|ms| ms.is_finite() && *ms > 0.0) {
            Some(ms) => (1000.0 / ms).clamp(MIN_TARGET_FPS, MAX_TARGET_FPS),
            None => DEFAULT_TARGET_FPS,
        }
    }
}

/// `spec` as a scale: a fraction (`0.65`) or a percentage (`65`, `65%`); a
/// multiple of [`STEP`] in either form. `None` or empty: `default`.
fn parse_scale(name: &str, spec: Option<&str>, default: f32) -> Result<f32, String> {
    let Some(spec) = spec.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(default);
    };
    let (text, percent) = match spec.strip_suffix('%') {
        Some(text) => (text.trim(), true),
        None => (spec, false),
    };
    let value: f32 = text
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| {
            format!("{name}={spec}: expected a scale from 0.25 to 1.0 (or 25 to 100%)")
        })?;
    // `65` or `65%` is a percentage; `0.65` and `1` are fractions.
    let scale = if percent || value >= 2.0 {
        value / 100.0
    } else {
        value
    };
    if !(0.25..=1.0).contains(&scale) {
        return Err(format!(
            "{name}={spec}: expected a scale from 0.25 to 1.0 (or 25 to 100%)"
        ));
    }
    Ok(scale)
}

/// `scale` as the nearest multiple of [`STEP`] (0.5 to 1.0), not clamped to
/// a [`Config`]'s limits.
pub fn quantize(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_MAX_SCALE;
    }
    (scale / STEP).round() * STEP
}

/// `scale` clamped to `min`..=`max` (whichever way round they are given) and
/// quantized to [`STEP`]; a scale a [`Config`] accepts, within its limits.
pub fn clamp_quantize(scale: f32, config: &Config) -> f32 {
    let (low, high) = if config.min_scale <= config.max_scale {
        (config.min_scale, config.max_scale)
    } else {
        (config.max_scale, config.min_scale)
    };
    quantize(scale).clamp(low, high)
}

/// The scale a run starts at with DRS on: the scale the last run settled on
/// (`saved`), quantized and clamped; the preset's own scale if there is none
/// yet. With DRS off, the preset's scale exactly (the old behaviour).
pub fn start_scale(config: &Config, preset_scale: f32, saved: Option<f32>) -> f32 {
    if !config.enabled {
        return preset_scale;
    }
    clamp_quantize(
        saved
            .filter(|scale| scale.is_finite())
            .unwrap_or(preset_scale),
        config,
    )
}

/// A hair above a scale, written into the title's image instead of the scale
/// itself: its single-precision render-size arithmetic rounds some exact
/// products a hair below the integer (f32 `0.65` is just under 0.65, so
/// `0.65 × 1280` would be 831 and not 832), and the sizes the controller
/// picked are even. The bias moves at most 0.08 of a pixel at 5120 wide and
/// never across the next pixel.
const SCALE_LITERAL_BIAS: f32 = 1.0 / 65_536.0;

/// The scale the title's image is patched with, for a scale the controller
/// picked: `scale` raised by [`SCALE_LITERAL_BIAS`], so the title's own
/// arithmetic lands on the picked size. (When DRS is off the preset's own
/// scale is written unchanged.)
pub fn scale_literal(scale: f32) -> f32 {
    (scale + SCALE_LITERAL_BIAS).min(1.0)
}

/// The size the scene is drawn at for `output` and the scale literal the
/// image is patched with, as the title's own code computes it (single
/// precision, cut off). Every scale the controller emits, written as
/// [`scale_literal`], keeps both dimensions even at the stock outputs (their
/// sizes are multiples of 20 pixels, and the scales are multiples of
/// [`STEP`]).
pub fn render_size(output: [u32; 2], literal: f32) -> [u32; 2] {
    let literal = if literal.is_finite() {
        literal.clamp(0.0, 1.0)
    } else {
        1.0
    };
    output.map(|size| (size as f32 * literal) as u32)
}

/// Why the controller left the scale where it is (or moved it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The first frames of a run: everything is ignored while it settles.
    Settling,
    /// The frame time is inside the band around the target.
    InBand,
    /// The frame time was a one-off hitch, not a load: ignored.
    Hitch,
    /// A change was made and the scene is given time to settle.
    CoolingDown,
    /// The scale moved down: the frame time was over target.
    SteppedDown,
    /// The scale moved up: the frame time was under target.
    SteppedUp,
    /// The scale is at the minimum and the frame time is over target.
    AtMin,
    /// The scale is at the maximum and the frame time is under target.
    AtMax,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Settling => "settling",
            Self::InBand => "in band",
            Self::Hitch => "hitch",
            Self::CoolingDown => "cooling down",
            Self::SteppedDown => "down",
            Self::SteppedUp => "up",
            Self::AtMin => "at min",
            Self::AtMax => "at max",
        }
    }
}

/// What [`Controller::sample`] decided from one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decision {
    /// The render scale after this sample.
    pub scale: f32,
    /// Why it is where it is.
    pub reason: Reason,
    /// Whether this sample moved it.
    pub changed: bool,
}

/// The pure controller: title-frame times in, a render scale out.
#[derive(Clone, Debug)]
pub struct Controller {
    config: Config,
    scale: f32,
    /// Consecutive frames over the band's top.
    over: u32,
    /// Consecutive frames under the band's bottom.
    under: u32,
    /// Samples since the last change (starts past the cooldown).
    since_change: u32,
    /// Samples taken in this run.
    samples: u32,
}

impl Controller {
    /// A controller for this run, starting at `start_scale` ([`start_scale`]
    /// gives it) clamped and quantized into `config`'s limits.
    pub fn new(config: Config, start_scale: f32) -> Controller {
        Controller {
            config,
            scale: clamp_quantize(start_scale, &config),
            over: 0,
            under: 0,
            since_change: COOLDOWN_FRAMES,
            samples: 0,
        }
    }

    pub fn config(&self) -> Config {
        self.config
    }

    /// The scale the next frame would be drawn at, did this title support it.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// One presented title-frame time (`frame_ms`), in milliseconds.
    pub fn sample(&mut self, frame_ms: f32) -> Decision {
        self.samples = self.samples.saturating_add(1);
        let mut decision = Decision {
            scale: self.scale,
            reason: Reason::InBand,
            changed: false,
        };
        if self.samples <= SETTLE_FRAMES {
            decision.reason = Reason::Settling;
            return decision;
        }
        if !frame_ms.is_finite() || frame_ms <= 0.0 || frame_ms > HITCH_MS {
            decision.reason = Reason::Hitch;
            return decision;
        }
        self.since_change = self.since_change.saturating_add(1);
        let target = self.config.target_frame_ms();
        if frame_ms > target * (1.0 + BAND) {
            self.over = self.over.saturating_add(1);
            self.under = 0;
        } else if frame_ms < target * (1.0 - BAND) {
            self.under = self.under.saturating_add(1);
            self.over = 0;
        } else {
            self.over = 0;
            self.under = 0;
        }
        let cooling = self.since_change < COOLDOWN_FRAMES;
        if self.over >= DOWN_FRAMES {
            if self.scale <= self.config.min_scale + EPSILON {
                decision.reason = Reason::AtMin;
            } else if cooling {
                decision.reason = Reason::CoolingDown;
            } else {
                let next = clamp_quantize(self.scale - STEP, &self.config);
                if next < self.scale - EPSILON {
                    self.scale = next;
                    self.over = 0;
                    self.since_change = 0;
                    decision.scale = next;
                    decision.reason = Reason::SteppedDown;
                    decision.changed = true;
                } else {
                    decision.reason = Reason::AtMin;
                }
            }
        } else if self.under >= UP_FRAMES {
            if self.scale >= self.config.max_scale - EPSILON {
                decision.reason = Reason::AtMax;
            } else if cooling {
                decision.reason = Reason::CoolingDown;
            } else {
                let next = clamp_quantize(self.scale + STEP, &self.config);
                if next > self.scale + EPSILON {
                    self.scale = next;
                    self.under = 0;
                    self.since_change = 0;
                    decision.scale = next;
                    decision.reason = Reason::SteppedUp;
                    decision.changed = true;
                } else {
                    decision.reason = Reason::AtMax;
                }
            }
        }
        decision
    }
}

/// What the live controller saw and decided, for the overlay's F1 readout
/// (`overlay/ui.rs`) and the periodic log line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub config: Config,
    /// The scale this run started at (written into the title's image).
    pub applied: f32,
    /// The scale the next start would use after this run's frame times.
    pub scale: f32,
    /// The frame rate measured over the last frames (smoothed).
    pub fps: f32,
    /// The last decision.
    pub reason: Reason,
}

/// The scale the loaded image was patched with, if this run has the PC
/// upscaler at all (`fsr_4k.rs` notes it at load; 0: not patched).
static RUN_SCALE: AtomicU32 = AtomicU32::new(0);

/// The run's render scale, once the image has been patched.
pub fn run_scale() -> Option<f32> {
    let bits = RUN_SCALE.load(Relaxed);
    (bits != 0).then(|| f32::from_bits(bits))
}

/// Tells the controller the scale this run's image was patched with, so its
/// decisions start from what the title actually draws at.
pub fn note_run_scale(scale: f32) {
    RUN_SCALE.store(scale.to_bits(), Relaxed);
}

/// The run ended up without the PC upscaler after all (its profile could not
/// be applied): the controller has nothing to drive.
pub fn clear_run_scale() {
    RUN_SCALE.store(0, Relaxed);
}

/// `drs_scale` saved by an earlier run (the controller's last answer).
fn saved_scale() -> Option<f32> {
    #[cfg(windows)]
    let saved = crate::overlay::saved("drs_scale");
    #[cfg(not(windows))]
    let saved: Option<String> = None;
    saved?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|scale| scale.is_finite() && (0.0..=1.0).contains(scale))
}

/// Saves the controller's answer for the next start (only when it changes).
fn save_scale(scale: f32) {
    #[cfg(windows)]
    crate::overlay::save("drs_scale", &format!("{scale:.2}"));
    #[cfg(not(windows))]
    let _ = scale;
}

/// The switches this run wants: the four variables, else what the F1 menu
/// saved for the next start (only its on/off switch and target are saved).
/// Read once; logs the one `tracing::info!` that says DRS is on.
pub fn config() -> Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    *CONFIG.get_or_init(|| {
        #[cfg(windows)]
        let saved = |key: &str| crate::overlay::saved(key);
        #[cfg(not(windows))]
        let saved = |_: &str| -> Option<String> { None };
        let draft = |name: &str, saved_key: &str| -> Option<String> {
            std::env::var(name).ok().or_else(|| saved(saved_key))
        };
        let interval_ms = crate::frame::asked().map(|interval| interval.as_secs_f32() * 1000.0);
        let default_target = Config::target_for_cap(interval_ms);
        let parsed = Config::parse(
            draft("VICTORY_DRS", "drs").as_deref(),
            draft("VICTORY_DRS_TARGET_FPS", "drs_target").as_deref(),
            std::env::var("VICTORY_DRS_MIN_SCALE").ok().as_deref(),
            std::env::var("VICTORY_DRS_MAX_SCALE").ok().as_deref(),
            default_target,
        );
        match parsed {
            Ok(config) => {
                if config.enabled {
                    tracing::info!(
                        target_fps = config.target_fps,
                        min_scale = config.min_scale,
                        max_scale = config.max_scale,
                        step = STEP,
                        applied_from = if saved_scale().is_some() { "the last run" } else { "the preset's scale" },
                        "adaptive render scale (VICTORY_DRS): the next start's scale comes from this run's frame times (the title's render targets are sized at load)"
                    );
                }
                config
            }
            Err(why) => {
                tracing::warn!(%why, "adaptive render scale (VICTORY_DRS) is off");
                Config::OFF
            }
        }
    })
}

/// The scale the next start should use: [`start_scale`] with the saved one.
/// Called by the FSR path at load, before the title's image is patched.
pub fn next_start_scale(config: &Config, preset_scale: f32) -> f32 {
    start_scale(config, preset_scale, saved_scale())
}

/// The live controller of this run: the present meter fights it a sample per
/// presented title frame.
enum Live {
    /// DRS was asked for, but this run has no PC upscaler render size to
    /// drive (said so once).
    Nothing,
    On(Box<On>),
}

struct On {
    controller: Controller,
    applied: f32,
    last_token: u64,
    last_at: Option<Instant>,
    fps: f32,
    reason: Reason,
    last_log: Instant,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

impl On {
    fn new(config: Config, applied: f32) -> On {
        On {
            controller: Controller::new(config, applied),
            applied,
            last_token: u64::MAX,
            last_at: None,
            fps: 0.0,
            reason: Reason::Settling,
            last_log: Instant::now(),
        }
    }
}

/// A presented title frame (`token` is the title's frame number,
/// `crate::frame::current`): the present meter calls this with every present,
/// and presents that carry no new title frame (frame generation, repeated
/// presents) are left out. Cheap when DRS is off: one cached-switch check.
pub fn sample(token: u64, now: Instant) {
    let config = config();
    if !config.enabled {
        return;
    }
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let live = live.get_or_insert_with(|| {
        let Some(applied) = run_scale() else {
            tracing::warn!(
                "adaptive render scale (VICTORY_DRS) is on, but this run has no PC upscaler render size to scale (start with -Fsr3/-Fsr4K, VICTORY_FSR_4K, or the menu's Upscaler quality); it does nothing"
            );
            return Live::Nothing;
        };
        Live::On(Box::new(On::new(config, applied)))
    });
    let Live::On(on) = live else {
        return;
    };
    if on.last_token == token {
        return;
    }
    on.last_token = token;
    let Some(last) = on.last_at.replace(now) else {
        return;
    };
    let dt_ms = now.saturating_duration_since(last).as_secs_f32() * 1000.0;
    if !dt_ms.is_finite() || dt_ms <= 0.0 {
        return;
    }
    let decision = on.controller.sample(dt_ms);
    on.reason = decision.reason;
    let instant_fps = 1000.0 / dt_ms;
    on.fps = if on.fps > 0.0 {
        on.fps * 0.9 + instant_fps * 0.1
    } else {
        instant_fps
    };
    if decision.changed {
        save_scale(decision.scale);
    }
    if now.saturating_duration_since(on.last_log).as_secs() >= LOG_EVERY_SECS {
        on.last_log = now;
        tracing::debug!(
            scale = on.controller.scale(),
            applied = on.applied,
            fps = on.fps,
            target_fps = on.controller.config().target_fps,
            reason = decision.reason.label(),
            "adaptive render scale (VICTORY_DRS)"
        );
    }
}

/// The live controller's state, for the F1 menu's readout; `None` when DRS
/// is off or has not seen a frame yet.
pub fn status() -> Option<Status> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    match live.as_ref()? {
        Live::Nothing => None,
        Live::On(on) => Some(Status {
            config: on.controller.config(),
            applied: on.applied,
            scale: on.controller.scale(),
            fps: on.fps,
            reason: on.reason,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(min: &str, max: &str) -> Config {
        Config::parse(Some("1"), Some("60"), Some(min), Some(max), 60.0).unwrap()
    }

    #[test]
    fn switches_parse_with_defaults_and_bounds() {
        let off = Config::parse(None, None, None, None, 60.0).unwrap();
        assert_eq!(off, Config::OFF);
        assert!(!off.enabled);
        assert_eq!(off.target_fps, 60.0);
        assert_eq!(off.min_scale, 0.5);
        assert_eq!(off.max_scale, 1.0);
        assert_eq!(off.target_frame_ms(), 1000.0 / 60.0);

        let on = Config::parse(Some("1"), Some("30"), Some("60%"), Some("90"), 60.0).unwrap();
        assert!(on.enabled);
        assert_eq!(on.target_fps, 30.0);
        assert!((on.min_scale - 0.6).abs() < 1e-5, "{}", on.min_scale);
        assert!((on.max_scale - 0.9).abs() < 1e-5, "{}", on.max_scale);

        for spec in ["0", "off", "false", "no", ""] {
            assert!(
                !Config::parse(Some(spec), None, None, None, 60.0)
                    .unwrap()
                    .enabled
            );
        }
        for spec in ["1", "on", "true", "yes"] {
            assert!(
                Config::parse(Some(spec), None, None, None, 60.0)
                    .unwrap()
                    .enabled
            );
        }
        for bad in ["maybe", "2", "-1"] {
            assert!(
                Config::parse(Some(bad), None, None, None, 60.0).is_err(),
                "{bad}"
            );
        }
        // Bounds, and limits snapped to the 5% step.
        assert!(Config::parse(Some("1"), Some("0"), None, None, 60.0).is_err());
        assert!(Config::parse(Some("1"), Some("481"), None, None, 60.0).is_err());
        assert!(Config::parse(Some("1"), None, Some("0.1"), None, 60.0).is_err());
        assert!(Config::parse(Some("1"), None, None, Some("1.5"), 60.0).is_err());
        assert!(Config::parse(Some("1"), None, None, Some("150"), 60.0).is_err());
        assert!(Config::parse(Some("1"), None, Some("90"), Some("60"), 60.0).is_err());
        let snapped = Config::parse(Some("1"), None, Some("53"), Some("97"), 60.0).unwrap();
        assert!(
            (snapped.min_scale - 0.55).abs() < 1e-5,
            "{}",
            snapped.min_scale
        );
        assert!(
            (snapped.max_scale - 0.95).abs() < 1e-5,
            "{}",
            snapped.max_scale
        );
        // A frame cap is the target that makes sense: scaling cannot beat it.
        assert_eq!(Config::target_for_cap(None), 60.0);
        assert!((Config::target_for_cap(Some(33.333)) - 30.0).abs() < 0.01);
        assert!((Config::target_for_cap(Some(16.667)) - 60.0).abs() < 0.01);
        assert_eq!(Config::target_for_cap(Some(0.0)), 60.0);
    }

    #[test]
    fn scales_quantize_and_clamp() {
        assert!((quantize(0.6667) - 0.65).abs() < 1e-5);
        assert!((quantize(0.5882) - 0.6).abs() < 1e-5);
        assert!((quantize(0.51) - 0.5).abs() < 1e-5);
        assert!((quantize(1.04) - 1.05).abs() < 1e-5);
        assert_eq!(quantize(f32::NAN), 1.0);
        let limits = config("60", "80");
        assert!((clamp_quantize(0.9, &limits) - 0.8).abs() < 1e-5);
        assert!((clamp_quantize(0.4, &limits) - 0.6).abs() < 1e-5);
        assert!((clamp_quantize(0.71, &limits) - 0.7).abs() < 1e-5);
        // Reversed limits are not a scale out of the requested range.
        let reversed = Config {
            min_scale: 0.8,
            max_scale: 0.6,
            ..Config::OFF
        };
        assert!((clamp_quantize(1.0, &reversed) - 0.8).abs() < 1e-5);
        assert!((clamp_quantize(0.0, &reversed) - 0.6).abs() < 1e-5);
    }

    #[test]
    fn start_scale_uses_the_saved_answer_or_the_preset() {
        let on = config("60", "80");
        assert!((start_scale(&on, 2.0 / 3.0, None) - 0.65).abs() < 1e-5);
        assert!((start_scale(&on, 2.0 / 3.0, Some(0.9)) - 0.8).abs() < 1e-5);
        assert!((start_scale(&on, 2.0 / 3.0, Some(0.4)) - 0.6).abs() < 1e-5);
        // DRS off: the preset's own scale, unquantized, exactly as before.
        assert_eq!(start_scale(&Config::OFF, 2.0 / 3.0, Some(0.9)), 2.0 / 3.0);
    }

    #[test]
    fn render_sizes_follow_the_output_and_stay_even() {
        let outputs = [
            [1280u32, 720],
            [1920, 1080],
            [2560, 1440],
            [3440, 1440],
            [3840, 2160],
            [5120, 2160],
        ];
        let mut steps = 0;
        for output in outputs {
            for step in 0..=10 {
                let scale = 0.5 + step as f32 * STEP;
                let literal = scale_literal(scale);
                let size = render_size(output, literal);
                // The scale's own size: output × (10 + step) / 20 exactly,
                // which is even for every stock output (all multiples of 20).
                let expected = [output[0] / 20 * (10 + step), output[1] / 20 * (10 + step)];
                assert_eq!(size, expected, "{output:?} at {scale}: {literal}");
                assert_eq!(size[0] % 2, 0, "{output:?} at {scale}: {size:?} is odd");
                assert_eq!(size[1] % 2, 0, "{output:?} at {scale}: {size:?} is odd");
                assert!(size[0] <= output[0] && size[1] <= output[1]);
                steps += 1;
            }
        }
        assert_eq!(steps, 66);
        // The sizes the FSR dispatch will actually see.
        assert_eq!(render_size([1920, 1080], scale_literal(0.5)), [960, 540]);
        assert_eq!(render_size([1920, 1080], scale_literal(0.65)), [1248, 702]);
        assert_eq!(render_size([2560, 1440], scale_literal(0.65)), [1664, 936]);
        assert_eq!(render_size([3840, 2160], scale_literal(0.5)), [1920, 1080]);
        assert_eq!(render_size([3840, 2160], scale_literal(1.0)), [3840, 2160]);
        assert_eq!(render_size([3840, 2160], scale_literal(0.65)), [2496, 1404]);
        // Nonsense literals do not make nonsense sizes.
        assert_eq!(render_size([3840, 2160], f32::NAN), [3840, 2160]);
        assert_eq!(render_size([3840, 2160], 2.0), [3840, 2160]);
    }

    #[test]
    fn in_band_frames_hold_the_scale() {
        let mut controller = Controller::new(config("50", "100"), 0.85);
        for frame in 0..1000 {
            let decision = controller.sample(1000.0 / 60.0);
            assert!(!decision.changed, "{}", decision.reason.label());
            if frame >= SETTLE_FRAMES {
                assert_eq!(decision.reason, Reason::InBand);
            }
        }
        assert!((controller.scale() - 0.85).abs() < 1e-5);
    }

    #[test]
    fn settling_frames_are_ignored() {
        let mut controller = Controller::new(config("50", "100"), 1.0);
        for _ in 0..SETTLE_FRAMES {
            let decision = controller.sample(200.0);
            assert_eq!(decision.reason, Reason::Settling);
            assert!(!decision.changed);
        }
    }

    #[test]
    fn noise_around_the_target_does_not_oscillate() {
        let mut controller = Controller::new(config("50", "100"), 0.85);
        // Alternating fast and slow samples: neither run of frames is long
        // enough to cross the hysteresis.
        for frame in 0..5000 {
            let frame_ms = if frame % 2 == 0 { 15.0 } else { 18.6 };
            controller.sample(frame_ms);
        }
        assert!((controller.scale() - 0.85).abs() < 1e-5);
        let mut controller = Controller::new(config("50", "100"), 0.85);
        // Jitter inside the band on both sides.
        for frame in 0..5000 {
            let frame_ms = 15.0 + (frame % 7) as f32 * 0.45;
            controller.sample(frame_ms);
        }
        assert!((controller.scale() - 0.85).abs() < 1e-5);
    }

    #[test]
    fn a_load_spike_steps_down_and_recovery_steps_up_more_slowly() {
        // A load spike: sustained longer frames step the scale down.
        let mut down = Controller::new(config("50", "100"), 0.9);
        let mut down_at = None;
        for frame in 0..500 {
            if down.sample(30.0).changed {
                down_at = Some(frame);
                break;
            }
        }
        let down_at = down_at.expect("a sustained load must step the scale down");
        assert!((down.scale() - 0.85).abs() < 1e-5);

        // A single hitch is not a load.
        let mut hitched = Controller::new(config("50", "100"), 0.9);
        for _ in 0..100 {
            hitched.sample(1000.0 / 60.0);
        }
        assert_eq!(hitched.sample(600.0).reason, Reason::Hitch);
        assert!((hitched.scale() - 0.9).abs() < 1e-5);

        // Recovery: the same controller, comfortably under target.
        let mut up = Controller::new(config("50", "100"), 0.6);
        let mut up_at = None;
        for frame in 0..500 {
            if up.sample(8.0).changed {
                up_at = Some(frame);
                break;
            }
        }
        let up_at = up_at.expect("a comfortably fast run must step the scale up");
        assert!((up.scale() - 0.65).abs() < 1e-5);
        assert!(
            up_at > down_at,
            "up {up_at} should take more frames than down {down_at}"
        );
    }

    #[test]
    fn the_scale_never_leaves_its_bounds() {
        let mut controller = Controller::new(config("60", "80"), 1.0);
        assert!((controller.scale() - 0.8).abs() < 1e-5, "start is clamped");
        for _ in 0..4000 {
            let scale = controller.sample(100.0).scale;
            assert!((0.6 - 1e-5..=0.8 + 1e-5).contains(&scale), "{scale}");
        }
        assert!((controller.scale() - 0.6).abs() < 1e-5);
        assert_eq!(controller.sample(100.0).reason, Reason::AtMin);
        for _ in 0..4000 {
            let scale = controller.sample(4.0).scale;
            assert!((0.6 - 1e-5..=0.8 + 1e-5).contains(&scale), "{scale}");
        }
        assert!((controller.scale() - 0.8).abs() < 1e-5);
        assert_eq!(controller.sample(4.0).reason, Reason::AtMax);
    }

    #[test]
    fn a_cooldown_follows_each_change() {
        let mut controller = Controller::new(config("50", "100"), 0.9);
        let mut changes = Vec::new();
        for frame in 0..200 {
            if controller.sample(30.0).changed {
                changes.push(frame);
            }
        }
        assert!(changes.len() >= 2, "{changes:?}");
        assert!(
            changes[1] - changes[0] >= COOLDOWN_FRAMES as usize,
            "{changes:?}"
        );
    }
}
