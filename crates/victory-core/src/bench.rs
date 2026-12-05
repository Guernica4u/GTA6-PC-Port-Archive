//! The benchmark run the menu starts: `run.sh` restarts the game with
//! `VICTORY_BENCH=rt` or `nort` over the user's settings, and the game
//! closes itself after `VICTORY_BENCH_MINUTES`. Here: what was asked, and
//! the frame rate figures.
//!
//! `VICTORY_BENCH_ROUTE` adds a fixed route the player is taken along (see
//! [`Route`]; driven by `victory_loader::bench_route`). In a benchmark run
//! with a route, the run's clock and its figures start when the route does.

/// Minutes at the start left out of the figures (loading and menus), in
/// runs of at least twice this.
pub const SKIPPED_SECONDS: f64 = 60.0;

/// Whether this process is a benchmark run.
pub fn running() -> bool {
    std::env::var("VICTORY_BENCH").is_ok_and(|v| v == "rt" || v == "nort")
}

/// How long the run lasts: `VICTORY_BENCH_MINUTES`, 5 without it.
pub fn minutes() -> u64 {
    std::env::var("VICTORY_BENCH_MINUTES")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|m| (1..=240).contains(m))
        .unwrap_or(5)
}

/// The seconds from the title's first look at the input in which a benchmark
/// run presses Enter, to get past the start screens.
const ENTER_SECONDS: std::ops::Range<f64> = 5.0..65.0;

/// Whether Enter is down at `seconds`: briefly, once a second.
fn enter_down(seconds: f64) -> bool {
    ENTER_SECONDS.contains(&seconds) && seconds.fract() < 0.15
}

static FIRST_RUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This is a first run that gets into the world by itself.
pub fn set_first_run() {
    FIRST_RUN.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a benchmark or a first run holds Enter down now.
pub fn presses_enter() -> bool {
    static SINCE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    (running() || FIRST_RUN.load(std::sync::atomic::Ordering::Relaxed))
        && enter_down(
            SINCE
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_secs_f64(),
        )
}

/// A fixed route for benchmark runs (`VICTORY_BENCH_ROUTE`): the same
/// places, the same way, on every machine (game build 1.0.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// `downtown`: a noclip flight around a 2400 m square over the city, at
    /// 30 m/s, 40 m above the ground, the camera sweeping side to side.
    Downtown,
    /// `drive`: the game's AI drives the player's car around a fixed loop of
    /// waypoints, with traffic.
    Drive,
}

impl Route {
    /// The route `VICTORY_BENCH_ROUTE` names (case ignored), if any.
    pub fn parse(name: &str) -> Option<Route> {
        match name.trim().to_ascii_lowercase().as_str() {
            "downtown" => Some(Route::Downtown),
            "drive" => Some(Route::Drive),
            _ => None,
        }
    }

    /// Its name, as `VICTORY_BENCH_ROUTE` takes it.
    pub fn name(self) -> &'static str {
        match self {
            Route::Downtown => "downtown",
            Route::Drive => "drive",
        }
    }
}

/// The route asked for with `VICTORY_BENCH_ROUTE`, if a known one.
pub fn route() -> Option<Route> {
    static ROUTE: std::sync::OnceLock<Option<Route>> = std::sync::OnceLock::new();
    *ROUTE.get_or_init(|| {
        std::env::var("VICTORY_BENCH_ROUTE")
            .ok()
            .and_then(|v| Route::parse(&v))
    })
}

static ROUTE_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The route is under way (or gave up): a benchmark run starts its clock.
pub fn set_route_started() {
    ROUTE_STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the route asked for has started (or gave up).
pub fn route_started() -> bool {
    ROUTE_STARTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The `downtown` flight: the square's corner (x, y), the ground height the
/// flight is measured from where the ground has not streamed in yet, the
/// side in metres, the speed in m/s and the height above the ground.
pub const DOWNTOWN_CORNER: (f32, f32) = (-2600.0, -1000.0);
pub const DOWNTOWN_GROUND: f32 = 5.0;
pub const DOWNTOWN_SIDE: f32 = 2400.0;
pub const DOWNTOWN_SPEED: f32 = 30.0;
pub const DOWNTOWN_UP: f32 = 40.0;

/// The `drive` loop's waypoints (absolute map x, y), driven in order and
/// around again; the car starts at the first, facing the second. Points the
/// game's AI was seen to reach on its roads (a dirt road in the hills): off
/// the road network its route finding stalls.
pub const DRIVE_WAYPOINTS: [(f32, f32); 3] =
    [(-2556.0, 6948.0), (-2399.0, 7172.0), (-2566.0, 7202.0)];

/// The game's heading (degrees, 0 north, counter-clockwise) of travel from
/// `from` to `to`.
pub fn heading(from: (f32, f32), to: (f32, f32)) -> f32 {
    (-(to.0 - from.0)).atan2(to.1 - from.1).to_degrees()
}

/// Where the `downtown` flight is `seconds` after it started: (x, y), the
/// heading, and the laps completed. Corner, then +x, +y, back -x, -y.
pub fn downtown_at(seconds: f32) -> ((f32, f32), f32, u32) {
    let side = DOWNTOWN_SIDE;
    let corners = [
        (0.0, 0.0),
        (side, 0.0),
        (side, side),
        (0.0, side),
        (0.0, 0.0),
    ];
    let travelled = seconds.max(0.0) * DOWNTOWN_SPEED;
    let d = travelled % (4.0 * side);
    let leg = ((d / side) as usize).min(3);
    let f = (d - leg as f32 * side) / side;
    let (a, b) = (corners[leg], corners[leg + 1]);
    let (x0, y0) = DOWNTOWN_CORNER;
    let at = (x0 + a.0 + (b.0 - a.0) * f, y0 + a.1 + (b.1 - a.1) * f);
    (at, heading(a, b), (travelled / (4.0 * side)) as u32)
}

/// The camera's sweep (radians, relative to the heading) `seconds` into the
/// flight: +-60 degrees over a 6 s period.
pub fn downtown_sweep(seconds: f32) -> f32 {
    (seconds * std::f32::consts::TAU / 6.0).sin() * 60f32.to_radians()
}

/// The flight's height over smoothed ground `ground` (none yet: the
/// reference height).
pub fn downtown_height(ground: Option<f32>) -> f32 {
    let floor = DOWNTOWN_GROUND + DOWNTOWN_UP;
    ground.map_or(floor, |g| floor.max(g + DOWNTOWN_UP))
}

/// The times between presented frames, in seconds.
#[derive(Default)]
pub struct Recorder {
    frames: Vec<f64>,
}

#[derive(Debug, PartialEq)]
pub struct Summary {
    /// The seconds the figures cover, and the frames in them.
    pub seconds: f64,
    pub frames: usize,
    pub average: f64,
    /// The frame rate of the frame 99% are quicker than.
    pub low_1pct: f64,
    /// The slowest and quickest whole second.
    pub lowest: f64,
    pub highest: f64,
}

impl Recorder {
    pub fn add(&mut self, seconds: f64) {
        if seconds > 0.0 {
            self.frames.push(seconds);
        }
    }

    pub fn summary(&self) -> Option<Summary> {
        let total: f64 = self.frames.iter().sum();
        // (A 2 minute run's frames add up to just under 2 minutes: the last
        // one is not among them.)
        let skip = if total >= 2.0 * SKIPPED_SECONDS - 10.0 {
            SKIPPED_SECONDS
        } else {
            0.0
        };
        self.summary_skipping(skip)
    }

    /// The figures, leaving out the first `skip` seconds of frames.
    pub fn summary_skipping(&self, skip: f64) -> Option<Summary> {
        let mut at = 0.0;
        let first = self.frames.iter().position(|dt| {
            at += dt;
            at > skip
        })?;
        let frames = &self.frames[first..];
        let seconds: f64 = frames.iter().sum();
        let average = frames.len() as f64 / seconds;
        let mut sorted = frames.to_vec();
        sorted.sort_by(f64::total_cmp);
        let slow = sorted[((sorted.len() as f64 * 0.99) as usize).min(sorted.len() - 1)];
        let (mut lowest, mut highest) = (f64::INFINITY, 0.0f64);
        let (mut span, mut count) = (0.0, 0u32);
        for dt in frames {
            span += dt;
            count += 1;
            if span >= 1.0 {
                let fps = f64::from(count) / span;
                lowest = lowest.min(fps);
                highest = highest.max(fps);
                (span, count) = (0.0, 0);
            }
        }
        if highest == 0.0 {
            (lowest, highest) = (average, average);
        }
        Some(Summary {
            seconds,
            frames: frames.len(),
            average,
            low_1pct: 1.0 / slow,
            lowest,
            highest,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_minute_of_a_long_run_is_left_out() {
        let mut r = Recorder::default();
        (0..60).for_each(|_| r.add(1.0));
        (0..3000).for_each(|_| r.add(0.02));
        (0..300).for_each(|_| r.add(0.1));
        let s = r.summary().unwrap();
        assert_eq!(s.frames, 3300);
        assert!((s.average - 3300.0 / 90.0).abs() < 0.01);
        assert!((s.lowest - 10.0).abs() < 0.5 && (s.highest - 50.0).abs() < 0.5);
        assert!((s.low_1pct - 10.0).abs() < 0.01);
    }

    #[test]
    fn enter_is_tapped_once_a_second_for_the_first_minute() {
        assert!(!enter_down(1.05));
        assert!(enter_down(5.05) && !enter_down(5.5) && enter_down(64.1));
        assert!(!enter_down(65.05));
    }

    #[test]
    fn a_two_minute_run_leaves_the_first_minute_out_too() {
        let mut r = Recorder::default();
        (0..2399).for_each(|_| r.add(0.05));
        assert!(r.summary().unwrap().seconds < 60.0);
    }

    #[test]
    fn a_short_run_keeps_every_frame() {
        let mut r = Recorder::default();
        (0..100).for_each(|_| r.add(0.05));
        assert_eq!(r.summary().unwrap().frames, 100);
        assert_eq!(Recorder::default().summary(), None);
    }

    #[test]
    fn routes_are_named_as_documented() {
        assert_eq!(Route::parse("downtown"), Some(Route::Downtown));
        assert_eq!(Route::parse(" Drive "), Some(Route::Drive));
        assert_eq!(Route::parse("beach"), None);
        assert_eq!(Route::Drive.name(), "drive");
    }

    #[test]
    fn the_flight_goes_around_the_square() {
        let close = |a: f32, b: f32| (a - b).abs() < 0.01;
        let ((x, y), h, laps) = downtown_at(0.0);
        assert!(close(x, -2600.0) && close(y, -1000.0) && laps == 0);
        // East first (heading -90: the game's headings turn left from north).
        assert!(close(h, -90.0));
        let ((x, y), h, _) = downtown_at(40.0);
        assert!(close(x, -2600.0 + 1200.0) && close(y, -1000.0) && close(h, -90.0));
        let ((x, y), h, _) = downtown_at(100.0);
        assert!(close(x, -200.0) && close(y, -1000.0 + 600.0) && close(h, 0.0));
        let ((x, y), _, laps) = downtown_at(320.0 + 10.0);
        assert!(close(x, -2300.0) && close(y, -1000.0) && laps == 1);
        assert!(close(downtown_sweep(1.5), 60f32.to_radians()));
        assert!(close(downtown_height(None), 45.0));
        assert!(close(downtown_height(Some(100.0)), 140.0));
        assert!(close(downtown_height(Some(-20.0)), 45.0));
    }

    #[test]
    fn the_drive_starts_toward_the_first_leg() {
        assert!(heading(DRIVE_WAYPOINTS[0], DRIVE_WAYPOINTS[1]) < 0.0);
    }
}
