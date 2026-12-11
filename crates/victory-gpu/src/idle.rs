//! Menu and alt-tab frame rates (`VICTORY_MENU_FPS`, `VICTORY_ALT_TAB_FPS`;
//! 30 each by default, 0: off; changed live in the menu): a floor under our
//! frame clock's interval ([`crate::frame::set_idle_floor`]) while the title
//! shows its pause menu or a loading screen, or while the player is
//! alt-tabbed (the window not in front, or minimized).
//!
//! Without a cap the pause menu ran at about 123 frames a second and loading
//! screens at 500-900, alt-tabbed as well (a session of 1 h 56 min:
//! 26 min in the pause menu, 35 more there with the window alt-tabbed), on
//! the processor most of all. The console shows its menus at 30
//! (`victory_loader::frame_rate`).
//!
//! - A menu is told from play by the draws of each presented frame: the pause
//!   menu drew 84-119 a frame, loading screens 12-18, play 3,000-8,500 (the
//!   same session). Frames of fewer than [`LIGHT_DRAWS`] for [`MENU_AFTER`]
//!   on end: a menu; the first frame of more ends it, so play is back at its
//!   full rate from its first frame. A black screen (a fade, "wasted") is
//!   light too and held as well: there is nothing to see. The map and other
//!   menus with a scene behind them (650-850) are not held.
//! - Alt-tabbed: the window not the foreground one for [`ALT_TAB_AFTER`];
//!   the full rate again as soon as it is.
//! - Neither while the overlay's menu is open (it is drawn at the full rate),
//!   nor in benchmark runs (`VICTORY_BENCH`), whose numbers must not change.
//!
//! Only our clock slows: the title's own rate stays what the menu's cap made
//! it, so its own limiter does not wait and its step follows the real time.

use std::time::{Duration, Instant};

/// A frame of fewer draws than this is light (a menu, a loading screen).
pub(crate) const LIGHT_DRAWS: u64 = 300;
/// Light frames for this long: a menu.
pub(crate) const MENU_AFTER: Duration = Duration::from_millis(500);
/// The window not in front for this long: held.
pub(crate) const ALT_TAB_AFTER: Duration = Duration::from_secs(1);
/// The foreground window is looked at every this many presents.
const FOCUS_EVERY: u32 = 8;

/// A presented frame, as the floor is judged by.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen {
    /// Draws since the last present.
    pub(crate) draws: u64,
    /// The title's window is the foreground one.
    pub(crate) focused: bool,
    /// The overlay's menu is open.
    pub(crate) overlay_open: bool,
}

/// The rates asked for (frames a second; 0: not held).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rates {
    pub(crate) menu: f32,
    pub(crate) alt_tab: f32,
}

/// Why the clock is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Held {
    /// The pause menu or a loading screen.
    Menu,
    /// Alt-tabbed: the window not in front (or minimized).
    AltTab,
}

impl Held {
    /// For the log: "held while ...".
    pub(crate) fn why(self) -> &'static str {
        match self {
            Held::Menu => "a menu or loading screen is shown",
            Held::AltTab => "alt-tabbed (the window is not in front)",
        }
    }

    /// For the stats line (`held=...`).
    pub(crate) fn key(self) -> &'static str {
        match self {
            Held::Menu => "menu",
            Held::AltTab => "alt-tab",
        }
    }

    /// The F3 HUD's badge next to the frame rate.
    pub(crate) fn badge(self) -> &'static str {
        match self {
            Held::Menu => "MENU LOCK",
            Held::AltTab => "ALT-TAB LOCK",
        }
    }

    /// Packed with a floor (`crate::frame`): 1 or 2 (0 is no floor).
    pub(crate) fn code(self) -> u64 {
        match self {
            Held::Menu => 1,
            Held::AltTab => 2,
        }
    }

    pub(crate) fn from_code(code: u64) -> Option<Held> {
        match code {
            1 => Some(Held::Menu),
            2 => Some(Held::AltTab),
            _ => None,
        }
    }
}

/// What the frames so far say.
#[derive(Default)]
pub(crate) struct Idle {
    /// Since when every frame was light (`None`: the last one was not).
    light_since: Option<Instant>,
    /// Since when the window has not been in front.
    away_since: Option<Instant>,
}

impl Idle {
    /// The floor after a frame presented at `now` (the longer interval of
    /// the two that hold), with why; `None`: the full rate.
    pub(crate) fn observe(
        &mut self,
        now: Instant,
        seen: Seen,
        rates: Rates,
    ) -> Option<(Duration, Held)> {
        if seen.draws < LIGHT_DRAWS {
            self.light_since.get_or_insert(now);
        } else {
            self.light_since = None;
        }
        if seen.focused {
            self.away_since = None;
        } else {
            self.away_since.get_or_insert(now);
        }
        if seen.overlay_open {
            return None;
        }
        let lasted = |since: Option<Instant>, at_least: Duration| {
            since.is_some_and(|t| now.saturating_duration_since(t) >= at_least)
        };
        let menu = lasted(self.light_since, MENU_AFTER);
        let away = lasted(self.away_since, ALT_TAB_AFTER);
        [
            (away, rates.alt_tab, Held::AltTab),
            (menu, rates.menu, Held::Menu),
        ]
        .into_iter()
        .filter_map(|(on, fps, why)| {
            if on {
                interval_of(fps).map(|d| (d, why))
            } else {
                None
            }
        })
        .max_by_key(|&(d, _)| d)
    }
}

/// The interval of `fps` frames a second, to the nanosecond (`None` for 0:
/// not held).
fn interval_of(fps: f32) -> Option<Duration> {
    let fps = f64::from(fps.round());
    (fps.is_finite() && fps >= 1.0)
        .then(|| Duration::from_nanos((1e9 / fps.min(1000.0)).round() as u64))
}

/// The presenting side: what each present gives [`Idle`], and the floor set.
pub(crate) struct Watch {
    idle: Idle,
    drawn: Option<u64>,
    focused: bool,
    presents: u32,
}

impl Watch {
    pub(crate) fn new() -> Self {
        Watch {
            idle: Idle::default(),
            drawn: None,
            focused: true,
            presents: 0,
        }
    }

    /// After each present (shown or not: a minimized window's are not), at
    /// `now`; `focused` says whether the title's window is the foreground one
    /// (asked every few presents).
    pub(crate) fn presented(&mut self, now: Instant, focused: impl FnOnce() -> bool) {
        if !on() {
            return;
        }
        let drawn = crate::draw::drawn();
        let draws = drawn.saturating_sub(self.drawn.replace(drawn).unwrap_or(drawn));
        if self.presents.is_multiple_of(FOCUS_EVERY) {
            self.focused = focused();
        }
        self.presents = self.presents.wrapping_add(1);
        let seen = Seen {
            draws,
            focused: self.focused,
            overlay_open: crate::overlay::menu_open(),
        };
        let rates = Rates {
            menu: crate::live::MENU_FPS.get(),
            alt_tab: crate::live::ALT_TAB_FPS.get(),
        };
        crate::frame::set_idle_floor(self.idle.observe(now, seen, rates));
    }
}

/// Off in benchmark runs (`VICTORY_BENCH`).
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let bench = std::env::var_os("VICTORY_BENCH").is_some_and(|v| !v.is_empty());
        if bench {
            tracing::info!(
                "menu and alt-tab frame rates: not held in a benchmark run (VICTORY_BENCH)"
            );
        }
        !bench
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATES: Rates = Rates {
        menu: 30.0,
        alt_tab: 30.0,
    };
    const THIRTIETH: Duration = Duration::from_nanos(33_333_333);

    fn frame(draws: u64, focused: bool) -> Seen {
        Seen {
            draws,
            focused,
            overlay_open: false,
        }
    }

    /// `n` frames `every` apart from `at`, the floor after the last.
    fn frames(
        idle: &mut Idle,
        at: &mut Instant,
        n: u32,
        every: Duration,
        seen: Seen,
        rates: Rates,
    ) -> Option<(Duration, Held)> {
        let mut floor = None;
        for _ in 0..n {
            floor = idle.observe(*at, seen, rates);
            *at += every;
        }
        floor
    }

    #[test]
    fn a_menu_is_held_after_half_a_second_and_play_is_not() {
        let mut idle = Idle::default();
        let mut at = Instant::now();
        let tick = Duration::from_millis(8);
        // Play: never held.
        assert_eq!(
            frames(&mut idle, &mut at, 300, tick, frame(5_000, true), RATES),
            None
        );
        // The pause menu: not at once...
        assert_eq!(
            frames(&mut idle, &mut at, 60, tick, frame(100, true), RATES),
            None
        );
        // ...but after half a second.
        let held = frames(&mut idle, &mut at, 10, tick, frame(100, true), RATES);
        assert_eq!(held, Some((THIRTIETH, Held::Menu)));
        // The first frame of play ends it.
        assert_eq!(idle.observe(at, frame(4_000, true), RATES), None);
        // Short light moments in play (a frame or two) are not a menu.
        for _ in 0..100 {
            at += tick;
            assert_eq!(idle.observe(at, frame(50, true), RATES), None);
            at += tick;
            assert_eq!(idle.observe(at, frame(6_000, true), RATES), None);
        }
    }

    #[test]
    fn alt_tab_is_held_after_a_second_and_released_at_once() {
        let mut idle = Idle::default();
        let mut at = Instant::now();
        let tick = Duration::from_millis(25);
        // Play alt-tabbed: held after a second, not before.
        assert_eq!(
            frames(&mut idle, &mut at, 39, tick, frame(5_000, false), RATES),
            None
        );
        let held = frames(&mut idle, &mut at, 2, tick, frame(5_000, false), RATES);
        assert_eq!(held, Some((THIRTIETH, Held::AltTab)));
        // Back in front: the full rate from that frame.
        assert_eq!(idle.observe(at, frame(5_000, true), RATES), None);
    }

    #[test]
    fn the_slower_of_the_two_rates_holds_and_zero_is_off() {
        let mut idle = Idle::default();
        let mut at = Instant::now();
        let tick = Duration::from_millis(10);
        let rates = Rates {
            menu: 30.0,
            alt_tab: 10.0,
        };
        let held = frames(&mut idle, &mut at, 200, tick, frame(90, false), rates);
        assert_eq!(held, Some((Duration::from_millis(100), Held::AltTab)));
        // Alt-tab off: the menu's rate.
        let rates = Rates {
            menu: 30.0,
            alt_tab: 0.0,
        };
        assert_eq!(
            idle.observe(at, frame(90, false), rates),
            Some((THIRTIETH, Held::Menu))
        );
        // Both off: never held.
        let off = Rates {
            menu: 0.0,
            alt_tab: 0.0,
        };
        assert_eq!(idle.observe(at, frame(90, false), off), None);
    }

    #[test]
    fn nothing_is_held_while_the_overlay_menu_is_open() {
        let mut idle = Idle::default();
        let mut at = Instant::now();
        let open = Seen {
            draws: 90,
            focused: false,
            overlay_open: true,
        };
        assert_eq!(
            frames(
                &mut idle,
                &mut at,
                300,
                Duration::from_millis(10),
                open,
                RATES
            ),
            None
        );
        // Closed again: held at once (the time it was light and away counts).
        assert!(idle.observe(at, frame(90, false), RATES).is_some());
    }

    #[test]
    fn rates_become_intervals() {
        assert_eq!(interval_of(0.0), None);
        assert_eq!(interval_of(0.4), None);
        assert_eq!(interval_of(f32::NAN), None);
        assert_eq!(interval_of(30.0), Some(THIRTIETH));
        assert_eq!(interval_of(29.7), Some(THIRTIETH));
        assert_eq!(interval_of(60.0), Some(Duration::from_nanos(16_666_667)));
    }

    #[test]
    fn why_it_is_held_packs_and_reads_back() {
        for held in [Held::Menu, Held::AltTab] {
            assert_eq!(Held::from_code(held.code()), Some(held));
        }
        assert_eq!(Held::from_code(0), None);
        assert_eq!(Held::Menu.badge(), "MENU LOCK");
        assert_eq!(Held::AltTab.key(), "alt-tab");
    }
}
