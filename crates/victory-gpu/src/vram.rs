//! The card's memory as both of its users see it. Host copies of textures
//! are let go by the process's whole use of the card
//! ([`crate::host::vram_keep`]), and title memory on the card counts in
//! that use: given 3.5 GB more of it (a trial on a 12 GB card, issue #119),
//! the title ran 10 % faster and copies idle for a second went, so textures
//! came back blurred or not at all. The texture side says here what it
//! compares, and both users are counted for the `vram` line.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// What the texture side compares with [`crate::host::keep_line`], in
/// bytes: the budget, the process's use of the card, what of it is coming
/// back (texture blocks being emptied) and what is kept for render targets
/// ([`crate::resource::targets_room_kept`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Side {
    pub(crate) budget: u64,
    pub(crate) used: u64,
    pub(crate) coming_back: u64,
    pub(crate) kept: u64,
}

impl Side {
    /// As [`crate::host::vram_plan`] compares it: what is in use and stays,
    /// with what is kept for render targets.
    pub(crate) fn value(&self) -> u64 {
        self.used.saturating_sub(self.coming_back) + self.kept
    }
}

/// Which band of [`crate::host::vram_keep`] `value` falls in
/// ([`crate::host::keep_band`]): 0 keeps idle copies for ten minutes; 1, 2
/// and 3 let them go sooner. Without a budget, 0.
pub(crate) fn band(budget: u64, value: u64) -> u8 {
    crate::host::keep_band(budget, value)
}

/// [`Side`] at the texture side's last look (before every submission, in
/// `resource::let_go_idle`) and when, by [`crate::host::now_ms`] (at least
/// 1). Its fields are stored one by one: a reader may get two looks mixed,
/// a few MB apart.
static SIDE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A look older than this is none: the texture side does not look while
/// nothing is submitted (menus, loading).
const FRESH_MS: u64 = 2_000;

pub(crate) fn seen(side: Side) {
    SIDE[0].store(side.budget, Relaxed);
    SIDE[1].store(side.used, Relaxed);
    SIDE[2].store(side.coming_back, Relaxed);
    SIDE[3].store(side.kept, Relaxed);
    SIDE[4].store(crate::host::now_ms().max(1), Relaxed);
}

/// The texture side's last look, if it is recent.
pub(crate) fn side() -> Option<Side> {
    fresh(SIDE[4].load(Relaxed), crate::host::now_ms()).then(|| Side {
        budget: SIDE[0].load(Relaxed),
        used: SIDE[1].load(Relaxed),
        coming_back: SIDE[2].load(Relaxed),
        kept: SIDE[3].load(Relaxed),
    })
}

fn fresh(at_ms: u64, now_ms: u64) -> bool {
    at_ms != 0 && now_ms.saturating_sub(at_ms) <= FRESH_MS
}

/// A host copy made again this soon after it was let go was let go for
/// nothing: the camera turned back, or the texture never left the scene.
pub(crate) const REMADE_WITHIN_MS: u64 = 5_000;

/// Whether a copy made at `now_ms` comes [`REMADE_WITHIN_MS`] or less after
/// it was let go at `let_go_ms` (0: never let go).
pub(crate) fn remade_soon(let_go_ms: u64, now_ms: u64) -> bool {
    let_go_ms != 0 && now_ms.saturating_sub(let_go_ms) <= REMADE_WITHIN_MS
}

/// Host copies made again [`REMADE_WITHIN_MS`] or less after they were let
/// go, and their bytes, since the start.
pub(crate) static REMADE_SOON: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Slots the texture pass found due whose texture's host copy was let go
/// and is not made again yet: the frame reads nothing there until it is.
pub(crate) static SLOTS_AFTER_LET_GO: AtomicU64 = AtomicU64::new(0);

/// Textures whose host copy was let go at least once.
pub(crate) static TEXTURES_LET_GO: AtomicU64 = AtomicU64::new(0);

/// The card's room for title memory at the last paging pass.
pub(crate) static ROOM_NOW: AtomicU64 = AtomicU64::new(0);

/// Whether the last paging pass found the card pressed (too little free, or
/// title memory past its room).
pub(crate) static PRESSED: AtomicBool = AtomicBool::new(false);

/// A second of frames with this many draws each or more is the world:
/// menus and loading screens draw under 500.
const WORLD_DRAWS: f64 = 2_000.0;

/// When the world was first drawn since it was last left (`host::now_ms`,
/// at least 1; 0: not in it).
pub(crate) static WORLD_MS: AtomicU64 = AtomicU64::new(0);

/// Since when the world is not drawn while [`WORLD_MS`] says it was (0: it
/// is drawn).
static OUT_MS: AtomicU64 = AtomicU64::new(0);

/// Whether the room kept for render targets was given back
/// ([`released`]); taken back when the world is left.
pub(crate) static GIVEN: AtomicBool = AtomicBool::new(false);

/// Seconds of frames under [`WORLD_DRAWS`] that leave the world: a load
/// back to a menu, or to another world whose targets are made anew.
const LEAVE_MS: u64 = 5_000;

fn world_frame(draws: f64) -> bool {
    draws >= WORLD_DRAWS
}

/// [`WORLD_MS`] and [`OUT_MS`] after a second of `draws` a frame at `now`,
/// and whether the world was left then.
fn in_world(draws: f64, now: u64, world: u64, out: u64) -> (u64, u64, bool) {
    if world_frame(draws) {
        return (if world == 0 { now.max(1) } else { world }, 0, false);
    }
    if world == 0 {
        return (0, 0, false);
    }
    let out = if out == 0 { now.max(1) } else { out };
    if now.saturating_sub(out) >= LEAVE_MS {
        (0, 0, true)
    } else {
        (world, out, false)
    }
}

/// Told each second the draws a frame (`host::Host::frame`). Leaving the
/// world takes the room for render targets back: the next world's targets
/// are made with no room test, as the first's were.
pub(crate) fn drew(draws: f64) {
    let now = crate::host::now_ms();
    let (world, out, left) = in_world(draws, now, WORLD_MS.load(Relaxed), OUT_MS.load(Relaxed));
    WORLD_MS.store(world, Relaxed);
    OUT_MS.store(out, Relaxed);
    if left && GIVEN.swap(false, Relaxed) {
        tracing::info!("the world was left: the room for render targets is kept again");
    }
}

/// How long render targets must have stopped growing, and the world been
/// drawn, before the room kept for them is given back.
pub(crate) const SETTLE_MS: u64 = 20_000;

/// Whether the room kept for render targets
/// ([`crate::resource::targets_room_kept`]) is given back to textures: they
/// grew by no 64 MiB in `quiet_ms`, and either hold half of the `most` kept
/// for them (as before: Series X's 2.2 GB and more at its first world
/// frame) or the world has been drawn for `world_for_ms`. Series S's
/// targets (some 1,450 MB, 720p inside 1080p) never reach half, and their
/// 1.7 GB stayed kept for the whole run (play-20261202-112605: the texture
/// side at 90 % of the budget with 2.8 GB of the card free, copies idle for
/// 2 s let go, 117,000 of them in 160 s).
pub(crate) fn give_back(targets: u64, most: u64, quiet_ms: u64, world_for_ms: u64) -> bool {
    quiet_ms >= SETTLE_MS && (targets >= most / 2 || world_for_ms >= SETTLE_MS)
}

/// What stays kept for render targets once [`give_back`] said so: room for
/// them to grow by this much over what they hold, as they grow, within the
/// `most` kept before. Series S's targets grew by 190 MB in the two minutes
/// after the give-back (1,233 to 1,426 MB, play-20261204-130712); Series
/// X's at 4K grow from 2.3 GB at the first world frame to 2.8 to 3.1 GB two
/// minutes on, near the whole reserve, which then keeps what is left of it.
pub(crate) const HEADROOM: u64 = 512 << 20;

/// [`HEADROOM`] over `targets`, within what `most` leaves.
pub(crate) fn kept_after(targets: u64, most: u64) -> u64 {
    HEADROOM.min(most.saturating_sub(targets))
}

/// With `VICTORY_RESERVE_RELEASE=1`, what is kept for `targets` of the
/// `most`, and whether the room is given back (`given`: it was). Where the
/// rule without it gives the room back (half of it held, settled), nothing
/// is kept, as without it; else once [`give_back`] says so, [`kept_after`]
/// until the world is left ([`drew`]).
pub(crate) fn released(
    targets: u64,
    most: u64,
    quiet_ms: u64,
    world_for_ms: u64,
    given: bool,
) -> (u64, bool) {
    if quiet_ms >= SETTLE_MS && targets >= most / 2 {
        // Given back for this world only once it has been drawn for a
        // while: targets still held when the world is left (a 4K world, back
        // to a menu) must not mark the next world's room given back.
        (0, given || world_for_ms >= SETTLE_MS)
    } else if given || give_back(targets, most, quiet_ms, world_for_ms) {
        (kept_after(targets, most), true)
    } else {
        (most.saturating_sub(targets), false)
    }
}

/// `VICTORY_RESERVE_RELEASE=1`: [`released`].
pub(crate) fn releasing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_RESERVE_RELEASE"))
}

/// `now` less what `last` held, which becomes `now`.
fn since(last: &AtomicU64, now: u64) -> u64 {
    now.saturating_sub(last.swap(now, Relaxed))
}

/// The `vram` line, every 5 s after the frame line: how the card's memory
/// is shared between title memory and host copies of textures, and what the
/// copies lost for it since the last line. MB, or counts; `-1`: the texture
/// side has not looked lately.
pub(crate) fn line() {
    static LAST: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
    let mb = |bytes: u64| bytes >> 20;
    let [budget, used, ..] = crate::host::host()
        .and_then(|h| h.video_memory())
        .unwrap_or_default();
    let (held_back, free) = crate::um::residency::held_back_and_free();
    let [live, fixed, _] = crate::um::on_card();
    let copies = crate::resource::KINDS[1].load(Relaxed);
    // Render targets and the other host textures the title does not fill.
    let targets = crate::resource::HOST_TEXTURES[1]
        .load(Relaxed)
        .saturating_sub(copies);
    let block_free = crate::pool::texture_room();
    let [texture_side_mb, band_now, kept_mb] = side().map_or([-1; 3], |s| {
        [
            mb(s.value()) as i64,
            i64::from(band(s.budget, s.value())),
            mb(s.kept) as i64,
        ]
    });
    let kinds = &crate::resource::KINDS;
    let now = [
        kinds[2].load(Relaxed),
        kinds[3].load(Relaxed),
        REMADE_SOON[0].load(Relaxed),
        REMADE_SOON[1].load(Relaxed),
        SLOTS_AFTER_LET_GO.load(Relaxed),
        crate::draw::HEAP_TEXTURES_AWAY.load(Relaxed),
        crate::draw::HEAP_TEXTURES_FULL.load(Relaxed),
    ];
    let [
        let_go,
        let_go_bytes,
        remade,
        remade_bytes,
        slots,
        streamed_out,
        refused,
    ] = std::array::from_fn(|i| since(&LAST[i], now[i]));
    let textures_let_go = TEXTURES_LET_GO.load(Relaxed);
    tracing::info!(
        target: "stats",
        budget_mb = mb(budget),
        used_mb = mb(used),
        free_mb = mb(free),
        texture_side_mb,
        band = band_now,
        kept_mb,
        title_movable_mb = mb(live.saturating_sub(fixed)),
        title_fixed_mb = mb(fixed),
        title_room_mb = mb(ROOM_NOW.load(Relaxed)),
        held_back,
        pressed = u8::from(PRESSED.load(Relaxed)),
        copies_mb = mb(copies),
        idle_copies_mb = mb(crate::resource::LET_GO_FOR[4].load(Relaxed)),
        targets_mb = mb(targets),
        block_free_mb = mb(block_free),
        others_mb = mb(used
            .saturating_sub(copies)
            .saturating_sub(live)
            .saturating_sub(targets)
            .saturating_sub(block_free)),
        let_go,
        let_go_mb = mb(let_go_bytes),
        remade_soon = remade,
        remade_soon_mb = mb(remade_bytes),
        slots_after_let_go = slots,
        textures_let_go,
        streamed_out,
        refused_passes = refused,
        "vram"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: u64 = 1 << 20;
    const G: u64 = 1 << 30;

    #[test]
    fn side_value_is_what_vram_plan_compares() {
        let side = Side {
            budget: 11_452 * M,
            used: 8_000 * M,
            coming_back: 300 * M,
            kept: 500 * M,
        };
        assert_eq!(side.value(), 8_200 * M);
        assert_eq!(
            Side {
                coming_back: 9_000 * M,
                ..side
            }
            .value(),
            500 * M
        );
    }

    #[test]
    fn bands_follow_vram_keep() {
        assert_eq!(band(100 * G, 79 * G), 0);
        assert_eq!(band(100 * G, 82 * G), 1);
        assert_eq!(band(100 * G, 88 * G), 2);
        assert_eq!(band(100 * G, 95 * G), 3);
        assert_eq!(band(0, 7), 0);
    }

    #[test]
    fn an_old_look_is_no_look() {
        assert!(!fresh(0, 5));
        assert!(fresh(1_000, 3_000));
        assert!(!fresh(1_000, 3_001));
    }

    #[test]
    fn since_the_last_line_counts_once() {
        let last = AtomicU64::new(0);
        assert_eq!(since(&last, 10), 10);
        assert_eq!(since(&last, 25), 15);
        assert_eq!(since(&last, 25), 0);
    }

    const MOST: u64 = 3 * G;

    #[test]
    fn before_the_world_the_reserve_stays() {
        // Run 193: 652 MB of render targets before the world, settled.
        assert!(!give_back(652 * M, MOST, 60_000, 0));
    }

    #[test]
    fn series_s_targets_give_it_back_once_the_world_settles() {
        // Series S (720p inside 1080p): some 1,450 MB of targets, under 1.5 GiB.
        assert!(give_back(1_450 * M, MOST, 20_000, 20_000));
        assert!(!give_back(1_450 * M, MOST, 19_999, 60_000));
        assert!(!give_back(1_450 * M, MOST, 60_000, 19_999));
    }

    #[test]
    fn targets_of_half_the_reserve_give_it_back_as_before() {
        assert!(give_back(MOST / 2, MOST, 20_000, 0));
        assert!(!give_back(MOST / 2, MOST, 19_999, 0));
    }

    #[test]
    fn once_given_back_a_headroom_follows_the_targets() {
        // Series S after the give-back: 1,233 MB of targets, then 1,426.
        assert_eq!(kept_after(1_233 * M, MOST), HEADROOM);
        assert_eq!(kept_after(1_426 * M, MOST), HEADROOM);
        // Series X at 4K: targets near the whole reserve keep what is left.
        assert_eq!(kept_after(2_900 * M, MOST), MOST - 2_900 * M);
        assert_eq!(kept_after(MOST + G, MOST), 0);
    }

    #[test]
    fn where_the_room_came_back_before_nothing_is_kept() {
        // Targets at half the reserve or more, settled: 0, as off.
        assert_eq!(released(1_600 * M, MOST, 20_000, 0, false), (0, false));
        assert_eq!(released(1_600 * M, MOST, 20_000, 20_000, false), (0, true));
        assert_eq!(released(2_300 * M, MOST, 20_000, 60_000, true), (0, true));
        // Growing again: the headroom, not the whole room.
        assert_eq!(
            released(2_300 * M, MOST, 1_000, 60_000, true),
            (HEADROOM, true)
        );
        // Series S settled in the world: the headroom.
        assert_eq!(
            released(1_233 * M, MOST, 20_000, 20_000, false),
            (HEADROOM, true)
        );
        // Not yet: all of it.
        assert_eq!(
            released(1_233 * M, MOST, 20_000, 5_000, false),
            (MOST - 1_233 * M, false)
        );
    }

    #[test]
    fn targets_held_past_the_world_do_not_give_the_next_room_back() {
        // A 4K world given back, left with its 2.3 GB of targets not freed
        // yet: nothing kept, as off, but not given back for the next world.
        assert_eq!(released(2_300 * M, MOST, 30_000, 0, false), (0, false));
        // They drop in the menu, and the next world's come against the
        // whole room, as off.
        assert_eq!(
            released(600 * M, MOST, 1_000, 0, false),
            (MOST - 600 * M, false)
        );
        assert_eq!(
            released(1_000 * M, MOST, 1_000, 5_000, false),
            (MOST - 1_000 * M, false)
        );
        // A big-target world that grows again after its give-back keeps the
        // headroom, not the whole room.
        assert_eq!(
            released(2_100 * M, MOST, 1_000, 60_000, true),
            (HEADROOM, true)
        );
    }

    #[test]
    fn leaving_the_world_takes_the_room_back() {
        let (mut world, mut out) = (0, 0);
        let mut left_at = None;
        // 30 s of world, then a load: 300 draws a frame.
        for s in 0..45u64 {
            let draws = if s < 30 { 8_000.0 } else { 300.0 };
            let (w, o, left) = in_world(draws, 1_000 + s * 1_000, world, out);
            (world, out) = (w, o);
            if left {
                left_at.get_or_insert(s);
            }
        }
        assert_eq!(left_at, Some(35));
        assert_eq!(world, 0);
        // The next world starts its own count.
        let (w, _, _) = in_world(8_000.0, 50_000, world, out);
        assert_eq!(w, 50_000);
    }

    #[test]
    fn a_few_light_seconds_are_no_leaving() {
        let (world, out, left) = in_world(300.0, 10_000, 1_000, 0);
        assert!(!left);
        let (world, out, left) = in_world(300.0, 13_000, world, out);
        assert!(!left);
        let (world, out, left) = in_world(8_000.0, 14_000, world, out);
        assert_eq!((world, out, left), (1_000, 0, false));
    }

    #[test]
    fn a_world_is_thousands_of_draws() {
        assert!(!world_frame(450.0));
        assert!(world_frame(2_000.0));
    }

    #[test]
    fn remade_soon_is_within_five_seconds() {
        assert!(!remade_soon(0, 10_000));
        assert!(remade_soon(1_000, 6_000));
        assert!(!remade_soon(1_000, 6_001));
    }
}
