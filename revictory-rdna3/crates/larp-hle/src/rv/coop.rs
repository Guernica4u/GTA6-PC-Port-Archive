//! Co-op on the game's side (`rv_coop`): our pose out to the lobby about 20
//! times a second, a teleport to a friend when the overlay asks, and a copy
//! of each nearby friend's car ("puppet"), spawned by the game's own vehicle
//! factory and moved to their pose every frame.
//!
//! All of it runs on the game's update (or its task queue 4, through
//! `cheats::on_game_phase`), never on the session's or the overlay's
//! threads. When not in a lobby, [`update_point`] costs one atomic load.
//!
//! Every entity is looked up by its id (`cheats::resolve_entity`) and its
//! model checked before its address is touched, as the Delete cheat does.

use rv_coop::Pose;

use super::bench::{Mat34, heading_from_forward, pack_sector_pos, unpack_sector_pos};

/// The vehicle in a pose when the player is in one whose model hash could
/// not be confirmed: friends see "in a car", but no copy is made of it.
pub const UNKNOWN_VEHICLE: u32 = 1;
/// Our pose goes out this often (about 20 times a second).
const PUBLISH_EVERY_MS: u32 = 50;
/// At most this many copies of friends' cars at once.
const MAX_COPIES: usize = 8;
/// A copy that failed is tried again after this long.
const RETRY_MS: u32 = 2_000;
/// A model load or a spawn not done in this long is given up.
const WAIT_MS: u32 = 10_000;
/// A copy is made for a friend this close to us...
const SPAWN_M: f32 = 400.0;
/// ...and removed when they are further than this.
const DROP_M: f32 = 500.0;
/// A teleport lands this far behind a friend on foot, and behind a friend
/// in a car (clear of the copy of it).
const BEHIND_ON_FOOT_M: f32 = 3.0;
const BEHIND_CAR_M: f32 = 7.0;
/// A teleport goes only to a place this close to the world's origin across
/// (well inside the sector format's reach of about 1,048,000 m)...
const WORLD_XY_M: f32 = 100_000.0;
/// ...and this far up or down at most.
const WORLD_Z_M: f32 = 10_000.0;
/// How long after leaving a lobby a spawn still coming is waited for.
const ORPHAN_WAIT_MS: u32 = 60_000;

// ---------------------------------------------------------------------------
// Pure pieces
// ---------------------------------------------------------------------------

/// `v` scaled to length 1, or `fallback` when it has no length (or is not a
/// number).
pub(crate) fn unit_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len.is_finite() && len > 1e-4 { [v[0] / len, v[1] / len, v[2] / len] } else { fallback }
}

/// A pose from an entity's transform: the world position from column 3
/// (sector-packed) and the forward vector from column 1.
pub(crate) fn pose_from_matrix(mat: &Mat34, vehicle: u32) -> Option<Pose> {
    let (x, y, z) = unpack_sector_pos(mat.cols[3]);
    if !(x.is_finite() && y.is_finite() && z.is_finite()) {
        return None;
    }
    let f = mat.cols[1];
    Some(Pose { pos: [x, y, z], fwd: unit_or([f[0], f[1], f[2]], [0.0, 1.0, 0.0]), vehicle, t_ms: 0 })
}

/// The transform that puts an entity at `pose`, upright apart from the
/// pose's pitch: right = forward x up, up = right x forward. The `.w` lanes
/// of `existing` stay (engine data, as `Mat34::for_teleport` keeps them).
pub(crate) fn matrix_from_pose(existing: &Mat34, pose: &Pose) -> Mat34 {
    let f = unit_or(pose.fwd, [0.0, 1.0, 0.0]);
    let r = unit_or([f[1], -f[0], 0.0], [1.0, 0.0, 0.0]);
    let u = [r[1] * f[2] - r[2] * f[1], r[2] * f[0] - r[0] * f[2], r[0] * f[1] - r[1] * f[0]];
    let mut out = *existing;
    out.cols[0] = [r[0], r[1], r[2], existing.cols[0][3]];
    out.cols[1] = [f[0], f[1], f[2], existing.cols[1][3]];
    out.cols[2] = [u[0], u[1], u[2], existing.cols[2][3]];
    out.cols[3] = pack_sector_pos(pose.pos[0], pose.pos[1], pose.pos[2]);
    out
}

/// Where a teleport to a friend at `pose` lands: a few metres behind them,
/// a little up, facing their way. `(x, y, z, heading_deg)`.
pub(crate) fn behind(pose: &Pose) -> (f32, f32, f32, f32) {
    let f = unit_or([pose.fwd[0], pose.fwd[1], 0.0], [0.0, 1.0, 0.0]);
    let back = if pose.vehicle != 0 { BEHIND_CAR_M } else { BEHIND_ON_FOOT_M };
    (pose.pos[0] - f[0] * back, pose.pos[1] - f[1] * back, pose.pos[2] + 0.5, heading_from_forward(f[0], f[1]))
}

/// Whether `pos` is a number and inside the world's bounds
/// ([`WORLD_XY_M`] across, [`WORLD_Z_M`] up or down).
pub(crate) fn in_world(pos: [f32; 3]) -> bool {
    pos.iter().all(|v| v.is_finite())
        && pos[0].abs() <= WORLD_XY_M
        && pos[1].abs() <= WORLD_XY_M
        && pos[2].abs() <= WORLD_Z_M
}

/// Where a teleport to a friend at `pose` lands ([`behind`] them), or `None`
/// when their position, or the landing, is not in the world: a pose comes
/// off the network, and a far one would put our player where nothing
/// streams or the sector format cannot hold it.
pub(crate) fn teleport_target(pose: &Pose) -> Option<(f32, f32, f32, f32)> {
    if !in_world(pose.pos) {
        return None;
    }
    let (x, y, z, heading) = behind(pose);
    (in_world([x, y, z]) && heading.is_finite()).then_some((x, y, z, heading))
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// What a copy is doing, as [`plan`] sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Phase {
    /// Its model streams in, or the factory makes it.
    Busy,
    /// In the world.
    Live,
    /// Failed or lost at `at` (ms); tried again [`RETRY_MS`] later.
    Failed { at: u32 },
}

/// One row of the copies table, as [`plan`] sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slot {
    pub(crate) friend: u8,
    pub(crate) model: u32,
    pub(crate) phase: Phase,
}

/// What to do to the copies table this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    /// Forget the friend's row, deleting its car if it has one.
    Drop(u8),
    /// Start a copy of model `.1` for friend `.0` (replacing a failed row).
    Spawn(u8, u32),
}

/// Whether a friend at `pose` wants a copy, `within` metres of us at `me`.
fn wants_copy(pose: Option<Pose>, me: Option<[f32; 3]>, within: f32) -> Option<u32> {
    let p = pose?;
    let near = me.is_some_and(|m| distance(m, p.pos) <= within);
    (p.vehicle != 0 && p.vehicle != UNKNOWN_VEHICLE && near).then_some(p.vehicle)
}

/// The table's changes for this frame, from the friends (id, smoothed pose),
/// the table, our position (`None`: not in the world) and the clock: a row
/// goes when its friend left, left their car, changed car or is far; a copy
/// starts for a friend in a car near us with no row, or whose row failed
/// [`RETRY_MS`] ago, while fewer than [`MAX_COPIES`] are made or in hand.
/// At most one start per frame.
pub(crate) fn plan(friends: &[(u8, Option<Pose>)], slots: &[Slot], me: Option<[f32; 3]>, now: u32) -> Vec<Action> {
    let pose_of = |id: u8| friends.iter().find(|f| f.0 == id).and_then(|f| f.1);
    let mut out = Vec::new();
    let mut kept: Vec<&Slot> = Vec::new();
    for s in slots {
        if wants_copy(pose_of(s.friend), me, DROP_M) == Some(s.model) {
            kept.push(s);
        } else {
            out.push(Action::Drop(s.friend));
        }
    }
    let in_hand = kept.iter().filter(|s| !matches!(s.phase, Phase::Failed { .. })).count();
    for &(id, pose) in friends {
        if in_hand >= MAX_COPIES {
            break;
        }
        let Some(model) = wants_copy(pose, me, SPAWN_M) else { continue };
        let start = match kept.iter().find(|s| s.friend == id) {
            None => true,
            Some(s) => matches!(s.phase, Phase::Failed { at } if now.wrapping_sub(at) >= RETRY_MS),
        };
        if start {
            out.push(Action::Spawn(id, model));
            break;
        }
    }
    out
}

/// Whether one of our cars may be deleted: it still resolves by its id to
/// the same address (`same`), its model info now (`info`) is the one asked
/// for (`expected`), and the player is not in it (`ours`).
pub(crate) fn may_delete(same: bool, info: usize, expected: usize, ours: bool) -> bool {
    same && info != 0 && info == expected && !ours
}

/// What becomes of a car the factory delivered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Arrival {
    /// A row waits for it: it becomes that row's copy.
    Take,
    /// A spawn given up this session: it is deleted.
    Delete,
    /// Not ours to touch (a spawn from an earlier session, or one we have
    /// no record of), or not what was asked for, or the player is in it:
    /// left as an ordinary game car (a waiting row fails).
    Leave,
}

/// Judges a delivered car with spawn ticket `ticket`, when this session's
/// first ticket was `first_ticket`. `wanted` is `Some(true)` when a row
/// waits for the ticket, `Some(false)` when it is an orphan, `None` when
/// neither; `expected` is the model info that spawn asked for. `same`,
/// `info` and `ours` are as for [`may_delete`].
pub(crate) fn judge_arrival(
    ticket: u32,
    first_ticket: u32,
    wanted: Option<bool>,
    expected: usize,
    same: bool,
    info: usize,
    ours: bool,
) -> Arrival {
    if ticket < first_ticket || !may_delete(same, info, expected, ours) {
        return Arrival::Leave;
    }
    match wanted {
        Some(true) => Arrival::Take,
        Some(false) => Arrival::Delete,
        None => Arrival::Leave,
    }
}

// ---------------------------------------------------------------------------
// The game side
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub(crate) use game::update_point;

#[cfg(windows)]
mod game {
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

    use rv_coop::Pose;

    use super::{Action, Arrival, Phase, Slot, judge_arrival, may_delete, plan};
    use crate::rv::{bench, cheats};

    /// What a row of the copies table holds.
    enum State {
        /// Its model streams in (the request is held until spawned).
        Loading { model: cheats::ModelLoad, since: u32 },
        /// Handed to the vehicle factory with `ticket`, for model info `info`.
        Spawning { ticket: u32, since: u32, info: usize },
        /// The car, by id, address and model info (checked each frame).
        Live { id: u32, entity: usize, info: usize },
        Failed { at: u32 },
    }

    struct Row {
        friend: u8,
        model: u32,
        state: State,
    }

    impl Row {
        fn slot(&self) -> Slot {
            let phase = match self.state {
                State::Loading { .. } | State::Spawning { .. } => Phase::Busy,
                State::Live { .. } => Phase::Live,
                State::Failed { at } => Phase::Failed { at },
            };
            Slot { friend: self.friend, model: self.model, phase }
        }
    }

    /// One session's co-op state: from the first frame in a lobby until the
    /// wind-down after leaving it is done.
    struct Coop {
        rows: Vec<Row>,
        /// Spawns given up or no longer wanted, by ticket and the model info
        /// asked for: if the car still comes this session, and is still that
        /// model, it is deleted. Kept while in the lobby (at most
        /// [`MAX_ORPHANS`]) and [`super::ORPHAN_WAIT_MS`] after leaving it.
        orphans: Vec<(u32, usize)>,
        /// This session's first spawn ticket: a car with an earlier one is
        /// from an earlier session and is not touched.
        first_ticket: u32,
        /// When the wind-down after leaving the lobby began.
        left_at: Option<u32>,
        published_at: Option<u32>,
        /// The hash of the car we sit in, by its address and model info.
        our_car: Option<(usize, usize, u32)>,
    }

    impl Coop {
        /// A new session: arrivals and cancellations from earlier ones are
        /// dropped (their cars stay as ordinary game cars).
        fn new() -> Self {
            ARRIVED.lock().unwrap_or_else(|e| e.into_inner()).clear();
            CANCELLED.lock().unwrap_or_else(|e| e.into_inner()).clear();
            Coop {
                rows: Vec::new(),
                orphans: Vec::new(),
                first_ticket: NEXT_TICKET.load(Relaxed),
                left_at: None,
                published_at: None,
                our_car: None,
            }
        }
    }

    /// At most this many orphans are remembered; the oldest go first (a car
    /// of theirs that still comes is then left as a game car).
    const MAX_ORPHANS: usize = 64;

    static COOP: Mutex<Option<Coop>> = Mutex::new(None);
    /// Cars the factory made, by the spawn's ticket: `(ticket, entity, id)`.
    /// Its own lock: the factory's callback may run inside our call to it.
    static ARRIVED: Mutex<Vec<(u32, usize, u32)>> = Mutex::new(Vec::new());
    /// Spawns the factory cancelled, by ticket.
    static CANCELLED: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    /// Copies or spawns outstanding: the wind-down after leaving a lobby
    /// runs until this is false.
    static OUTSTANDING: AtomicBool = AtomicBool::new(false);
    /// When a step was handed to the game's task queue (ms + 1), 0 when none
    /// waits: one at a time.
    static HANDED_AT: AtomicU32 = AtomicU32::new(0);
    /// The next spawn's ticket (never reused while the process runs).
    static NEXT_TICKET: AtomicU32 = AtomicU32::new(1);

    thread_local! {
        /// The update thread's own note that it was in a lobby and has not
        /// wound down yet. Not an atomic, so a frame out of a lobby costs
        /// only `rv_coop::connected()`.
        static WINDING: Cell<bool> = const { Cell::new(false) };
    }

    const STEP: u32 = 0xC0_0B01;
    const WIND_DOWN: u32 = 0xC0_0B00;

    /// The game's update, once a frame: in a lobby, our pose out, a waiting
    /// teleport and the friends' cars; after leaving one, the cars removed.
    /// One atomic load otherwise.
    pub(crate) fn update_point() {
        if rv_coop::connected() {
            WINDING.with(|w| w.set(true));
            hand(STEP);
        } else if WINDING.with(Cell::get) {
            if OUTSTANDING.load(Relaxed) {
                hand(WIND_DOWN);
            } else {
                WINDING.with(|w| w.set(false));
                *COOP.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // The session is over: a car that still comes is left as an
                // ordinary game car, never judged in a later session.
                ARRIVED.lock().unwrap_or_else(|e| e.into_inner()).clear();
                CANCELLED.lock().unwrap_or_else(|e| e.into_inner()).clear();
            }
        }
    }

    /// Runs a step as the game's work (its task queue when this thread has
    /// one), or here when the spawner's checks failed (then only the pose
    /// and teleport run, which the benchmark tools also do here).
    fn hand(code: u32) {
        if !cheats::coop_ok() {
            run(code);
            return;
        }
        let now = rv_coop::clock_ms().wrapping_add(1);
        let was = HANDED_AT.load(Relaxed);
        if was != 0 && now.wrapping_sub(was) < 2_000 {
            return;
        }
        HANDED_AT.store(now, Relaxed);
        cheats::on_game_phase(run_handed, code);
    }

    extern "system" fn run_handed(code: *const u32) {
        // SAFETY: the 4-byte capture the queue copied (or ours, called at once).
        let code = unsafe { code.read() };
        HANDED_AT.store(0, Relaxed);
        if code == STEP || code == WIND_DOWN {
            run(code);
        }
    }

    fn run(code: u32) {
        let _ = std::panic::catch_unwind(|| step(code == STEP));
    }

    fn step(connected: bool) {
        let base = cheats::base();
        let Some((mat, our_vehicle)) = bench::player_matrix() else { return };
        let now = rv_coop::clock_ms();
        let puppets = cheats::coop_ok();
        let mut guard = COOP.lock().unwrap_or_else(|e| e.into_inner());
        let coop = guard.get_or_insert_with(Coop::new);
        if connected {
            coop.left_at = None;
        } else {
            let left = *coop.left_at.get_or_insert(now);
            if now.wrapping_sub(left) >= super::ORPHAN_WAIT_MS {
                coop.orphans.clear();
            }
        }

        let me = super::pose_from_matrix(&mat, 0);
        if connected {
            if coop.published_at.is_none_or(|at| now.wrapping_sub(at) >= super::PUBLISH_EVERY_MS)
                && let Some(mut pose) = me
            {
                pose.vehicle = our_car_hash(coop, base, our_vehicle, puppets);
                rv_coop::publish_local(pose);
                coop.published_at = Some(now);
            }
            if let Some(friend) = rv_coop::take_teleport() {
                match super::teleport_target(&friend) {
                    Some((x, y, z, heading)) => match bench::tools_teleport(x, y, z, Some(heading)) {
                        Ok(what) => tracing::info!(target: "coop", "teleport to a friend: {what}"),
                        Err(why) => tracing::info!(target: "coop", "teleport to a friend not made: {why}"),
                    },
                    None => tracing::info!(target: "coop", "teleport to a friend not made: their position is out of the world"),
                }
            }
        }

        if puppets && base != 0 {
            let friends: Vec<(u8, Option<Pose>)> =
                if connected { rv_coop::friends().into_iter().map(|f| (f.id, f.pose)).collect() } else { Vec::new() };
            copies(coop, base, &friends, me.map(|p| p.pos), our_vehicle, now);
        }
        OUTSTANDING.store(!coop.rows.is_empty() || !coop.orphans.is_empty(), Relaxed);
    }

    /// The model hash of the car we sit in (0 on foot), looked up once per car.
    fn our_car_hash(coop: &mut Coop, base: usize, vehicle: usize, lookups: bool) -> u32 {
        if vehicle == 0 {
            return 0;
        }
        let info = cheats::entity_model(vehicle);
        if let Some((v, i, hash)) = coop.our_car
            && v == vehicle
            && i == info
        {
            return hash;
        }
        let found = if lookups { cheats::vehicle_model_hash(base, vehicle) } else { None };
        let hash = found.unwrap_or(super::UNKNOWN_VEHICLE);
        coop.our_car = Some((vehicle, info, hash));
        hash
    }

    /// The copies of friends' cars for one frame: arrivals and cancellations
    /// first, each car checked, then [`plan`]'s changes, then every car moved
    /// to its friend's pose.
    fn copies(coop: &mut Coop, base: usize, friends: &[(u8, Option<Pose>)], me: Option<[f32; 3]>, our_vehicle: usize, now: u32) {
        let arrived = std::mem::take(&mut *ARRIVED.lock().unwrap_or_else(|e| e.into_inner()));
        let cancelled = std::mem::take(&mut *CANCELLED.lock().unwrap_or_else(|e| e.into_inner()));
        for (ticket, entity, id) in arrived {
            let row = coop.rows.iter_mut().find(|r| matches!(r.state, State::Spawning { ticket: t, .. } if t == ticket));
            let (wanted, expected) = match &row {
                Some(r) => match r.state {
                    State::Spawning { info, .. } => (Some(true), info),
                    _ => (None, 0),
                },
                None => match coop.orphans.iter().position(|o| o.0 == ticket) {
                    Some(at) => (Some(false), coop.orphans.swap_remove(at).1),
                    None => (None, 0),
                },
            };
            // Looked up by id and model this frame, in this session.
            let same = cheats::resolve_entity(base, id) == entity;
            let info = if same { cheats::entity_model(entity) } else { 0 };
            let fate = judge_arrival(ticket, coop.first_ticket, wanted, expected, same, info, entity == our_vehicle);
            match fate {
                Arrival::Take => {
                    cheats::set_frozen(entity, true);
                    if let Some(row) = row {
                        row.state = State::Live { id, entity, info };
                    }
                }
                Arrival::Delete => cheats::delete_entity(base, entity),
                Arrival::Leave => {
                    if let Some(row) = row {
                        row.state = State::Failed { at: now };
                    }
                }
            }
        }
        for ticket in cancelled {
            coop.orphans.retain(|o| o.0 != ticket);
            if let Some(row) = coop.rows.iter_mut().find(|r| matches!(r.state, State::Spawning { ticket: t, .. } if t == ticket)) {
                row.state = State::Failed { at: now };
            }
        }

        for row in &mut coop.rows {
            let state = std::mem::replace(&mut row.state, State::Failed { at: now });
            row.state = match state {
                State::Loading { model, since } => {
                    if cheats::model_loaded(base, &model) {
                        let ticket = NEXT_TICKET.fetch_add(1, Relaxed).max(1);
                        let info = model.info;
                        let pose = friends.iter().find(|f| f.0 == row.friend).and_then(|f| f.1);
                        let done = pose.map_or(Err("no pose".to_owned()), |p| {
                            let f = super::unit_or([p.fwd[0], p.fwd[1], 0.0], [0.0, 1.0, 0.0]);
                            cheats::queue_coop_spawn(base, &model, p.pos, [f[0], f[1]], ticket, on_spawned, on_cancelled)
                        });
                        cheats::release_model(base, model);
                        match done {
                            Ok(()) => State::Spawning { ticket, since: now, info },
                            Err(why) => {
                                tracing::debug!(target: "coop", friend = row.friend, "copy of a friend's car not made: {why}");
                                State::Failed { at: now }
                            }
                        }
                    } else if now.wrapping_sub(since) >= super::WAIT_MS {
                        cheats::release_model(base, model);
                        State::Failed { at: now }
                    } else {
                        State::Loading { model, since }
                    }
                }
                State::Spawning { ticket, since, info } if now.wrapping_sub(since) >= super::WAIT_MS => {
                    add_orphan(&mut coop.orphans, ticket, info);
                    State::Failed { at: now }
                }
                State::Live { id, entity, info } => {
                    let same = cheats::resolve_entity(base, id) == entity && cheats::entity_model(entity) == info;
                    // Gone (a load, the game's cleanup), or the player took it:
                    // then it is theirs, not deleted.
                    if !same || entity == our_vehicle {
                        if same {
                            cheats::set_frozen(entity, false);
                        }
                        State::Failed { at: now }
                    } else {
                        State::Live { id, entity, info }
                    }
                }
                other => other,
            };
        }

        let slots: Vec<Slot> = coop.rows.iter().map(Row::slot).collect();
        for action in plan(friends, &slots, me, now) {
            match action {
                Action::Drop(friend) => {
                    let Some(at) = coop.rows.iter().position(|r| r.friend == friend) else { continue };
                    match coop.rows.swap_remove(at).state {
                        State::Loading { model, .. } => cheats::release_model(base, model),
                        State::Spawning { ticket, info, .. } => add_orphan(&mut coop.orphans, ticket, info),
                        State::Live { id, entity, info } => {
                            let same = cheats::resolve_entity(base, id) == entity;
                            let now_info = if same { cheats::entity_model(entity) } else { 0 };
                            if may_delete(same, now_info, info, entity == our_vehicle) {
                                cheats::delete_entity(base, entity);
                            } else if same && now_info == info {
                                // The player is in it: theirs now, not deleted.
                                cheats::set_frozen(entity, false);
                            }
                        }
                        State::Failed { .. } => {}
                    }
                }
                Action::Spawn(friend, model) => {
                    coop.rows.retain(|r| r.friend != friend);
                    let state = match cheats::request_model(base, model) {
                        Ok(model) => State::Loading { model, since: now },
                        Err(why) => {
                            tracing::debug!(target: "coop", friend, "copy of a friend's car not made: {why}");
                            State::Failed { at: now }
                        }
                    };
                    coop.rows.push(Row { friend, model, state });
                }
            }
        }

        for row in &coop.rows {
            let State::Live { entity, .. } = row.state else { continue };
            let Some(pose) = friends.iter().find(|f| f.0 == row.friend).and_then(|f| f.1) else { continue };
            if let Some(existing) = bench::entity_matrix(entity) {
                let _ = bench::set_entity_matrix(entity, &super::matrix_from_pose(&existing, &pose));
            }
        }
    }

    /// Remembers a spawn given up, dropping the oldest past [`MAX_ORPHANS`].
    fn add_orphan(orphans: &mut Vec<(u32, usize)>, ticket: u32, info: usize) {
        orphans.push((ticket, info));
        if orphans.len() > MAX_ORPHANS {
            orphans.remove(0);
        }
    }

    /// The factory made a copy (on the game's thread); taken up next frame.
    extern "system" fn on_spawned(capture: *const u32, _request: i32, vehicle: usize) {
        let _ = std::panic::catch_unwind(|| {
            if capture.is_null() || vehicle == 0 {
                return;
            }
            // SAFETY: the 4-byte capture the factory copied from ours.
            let ticket = unsafe { capture.read() };
            if let Some(id) = cheats::entity_id(vehicle) {
                ARRIVED.lock().unwrap_or_else(|e| e.into_inner()).push((ticket, vehicle, id));
                OUTSTANDING.store(true, Relaxed);
            }
        });
    }

    /// The factory cancelled a copy.
    extern "system" fn on_cancelled(capture: *const u32) {
        let _ = std::panic::catch_unwind(|| {
            if capture.is_null() {
                return;
            }
            // SAFETY: the 4-byte capture the factory copied from ours.
            let ticket = unsafe { capture.read() };
            CANCELLED.lock().unwrap_or_else(|e| e.into_inner()).push(ticket);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(pos: [f32; 3], vehicle: u32) -> Pose {
        Pose { pos, fwd: [0.0, 1.0, 0.0], vehicle, t_ms: 0 }
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3)
    }

    #[test]
    fn forward_is_made_unit_and_falls_back_when_empty() {
        assert!(close(unit_or([3.0, 4.0, 0.0], [0.0, 1.0, 0.0]), [0.6, 0.8, 0.0]));
        assert_eq!(unit_or([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);
        assert_eq!(unit_or([f32::NAN, 1.0, 0.0], [1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn pose_comes_from_the_matrix_and_back() {
        let existing = Mat34 { cols: [[1.0, 0.0, 0.0, 7.0], [0.0, 1.0, 0.0, 8.0], [0.0, 0.0, 1.0, 9.0], [0.0; 4]] };
        let at = Mat34::for_teleport(&existing, -1234.5, 678.25, 31.0, Some(90.0));
        let mut scaled = at;
        scaled.cols[1][0] *= 2.0;
        scaled.cols[1][1] *= 2.0;
        let p = pose_from_matrix(&scaled, 42).unwrap();
        assert!(close(p.pos, [-1234.5, 678.25, 31.0]));
        // Heading 90 faces -X; the doubled column comes back unit length.
        assert!(close(p.fwd, [-1.0, 0.0, 0.0]));
        assert_eq!(p.vehicle, 42);

        let back = matrix_from_pose(&existing, &p);
        assert_eq!([back.cols[0][3], back.cols[1][3], back.cols[2][3]], [7.0, 8.0, 9.0], ".w lanes kept");
        assert!(close([back.cols[0][0], back.cols[0][1], back.cols[0][2]], [at.cols[0][0], at.cols[0][1], at.cols[0][2]]));
        assert!(close([back.cols[1][0], back.cols[1][1], back.cols[1][2]], [-1.0, 0.0, 0.0]));
        assert!(close([back.cols[2][0], back.cols[2][1], back.cols[2][2]], [0.0, 0.0, 1.0]));
        assert_eq!(back.cols[3], pack_sector_pos(-1234.5, 678.25, 31.0));
        assert!(close(pose_from_matrix(&back, 0).unwrap().pos, p.pos));
    }

    #[test]
    fn a_pitched_pose_keeps_an_orthonormal_matrix() {
        let existing = Mat34 { cols: [[0.0; 4]; 4] };
        let p = Pose { pos: [0.0; 3], fwd: [0.0, 3.0, 4.0], vehicle: 0, t_ms: 0 };
        let m = matrix_from_pose(&existing, &p);
        let col = |i: usize| [m.cols[i][0], m.cols[i][1], m.cols[i][2]];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        for i in 0..3 {
            assert!((dot(col(i), col(i)) - 1.0).abs() < 1e-4);
            assert!(dot(col(i), col((i + 1) % 3)).abs() < 1e-4);
        }
        assert!(col(2)[2] > 0.0, "up points up");
    }

    #[test]
    fn a_teleport_lands_behind_the_friend() {
        let (x, y, z, h) = behind(&pose([10.0, 20.0, 5.0], 0));
        assert!(close([x, y, z], [10.0, 20.0 - BEHIND_ON_FOOT_M, 5.5]));
        assert!(h.abs() < 1e-3);
        let (_, y, _, _) = behind(&pose([10.0, 20.0, 5.0], 99));
        assert!((y - (20.0 - BEHIND_CAR_M)).abs() < 1e-3);
    }

    #[test]
    fn a_teleport_to_a_friend_out_of_the_world_is_refused() {
        assert!(teleport_target(&pose([10.0, 20.0, 5.0], 0)).is_some());
        assert!(teleport_target(&pose([-WORLD_XY_M + 10.0, WORLD_XY_M - 10.0, -50.0], 0)).is_some());
        for far in [
            [1e9, -1e9, 5e8],
            [WORLD_XY_M + 1.0, 0.0, 0.0],
            [0.0, -WORLD_XY_M - 1.0, 0.0],
            [0.0, 0.0, WORLD_Z_M + 1.0],
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
        ] {
            assert_eq!(teleport_target(&pose(far, 0)), None, "{far:?}");
        }
        // The friend is at the edge, but the landing behind them is not.
        assert_eq!(teleport_target(&pose([0.0, -WORLD_XY_M + 1.0, 0.0], 0)), None);
    }

    #[test]
    fn a_car_is_deleted_only_when_it_is_still_ours_and_nobody_is_in_it() {
        const INFO: usize = 0x1000;
        assert!(may_delete(true, INFO, INFO, false));
        assert!(!may_delete(false, INFO, INFO, false), "gone or reused id");
        assert!(!may_delete(true, 0x2000, INFO, false), "another model now");
        assert!(!may_delete(true, 0, 0, false), "no model");
        assert!(!may_delete(true, INFO, INFO, true), "the player is in it");
    }

    #[test]
    fn a_late_car_is_judged_only_in_its_own_session() {
        const INFO: usize = 0x1000;
        let first = 10;
        // A row waits for it: taken, when it is the model asked for.
        assert_eq!(judge_arrival(12, first, Some(true), INFO, true, INFO, false), Arrival::Take);
        assert_eq!(judge_arrival(12, first, Some(true), INFO, true, 0x2000, false), Arrival::Leave);
        // An orphan of this session: deleted, unless the player is in it.
        assert_eq!(judge_arrival(12, first, Some(false), INFO, true, INFO, false), Arrival::Delete);
        assert_eq!(judge_arrival(12, first, Some(false), INFO, true, INFO, true), Arrival::Leave);
        assert_eq!(judge_arrival(12, first, Some(false), INFO, false, 0, false), Arrival::Leave);
        // From an earlier session, or with no record: never touched.
        assert_eq!(judge_arrival(9, first, Some(false), INFO, true, INFO, false), Arrival::Leave);
        assert_eq!(judge_arrival(9, first, Some(true), INFO, true, INFO, false), Arrival::Leave);
        assert_eq!(judge_arrival(12, first, None, 0, true, INFO, false), Arrival::Leave);
    }

    const ME: Option<[f32; 3]> = Some([0.0, 0.0, 0.0]);

    #[test]
    fn a_friend_in_a_car_near_us_gets_one_copy() {
        let friends = [(1, Some(pose([10.0, 0.0, 0.0], 77))), (2, Some(pose([20.0, 0.0, 0.0], 0)))];
        assert_eq!(plan(&friends, &[], ME, 0), vec![Action::Spawn(1, 77)]);
        let busy = [Slot { friend: 1, model: 77, phase: Phase::Busy }];
        assert_eq!(plan(&friends, &busy, ME, 0), vec![]);
        let live = [Slot { friend: 1, model: 77, phase: Phase::Live }];
        assert_eq!(plan(&friends, &live, ME, 0), vec![]);
    }

    #[test]
    fn copies_go_when_their_friend_leaves_their_car_changes_it_leaves_or_is_far() {
        let row = |friend| Slot { friend, model: 77, phase: Phase::Live };
        let friends = [
            (1, Some(pose([10.0, 0.0, 0.0], 0))),
            (2, Some(pose([10.0, 0.0, 0.0], 78))),
            (4, Some(pose([DROP_M + 1.0, 0.0, 0.0], 77))),
            (5, None),
        ];
        let actions = plan(&friends, &[row(1), row(2), row(3), row(4), row(5)], ME, 0);
        assert!(actions.contains(&Action::Drop(1)));
        assert!(actions.contains(&Action::Drop(2)));
        assert!(actions.contains(&Action::Drop(3)));
        assert!(actions.contains(&Action::Drop(4)));
        assert!(actions.contains(&Action::Drop(5)));
        // The changed car starts again (one start a frame).
        assert!(actions.contains(&Action::Spawn(2, 78)));
        // Out of the world (loading): all go.
        assert_eq!(plan(&friends[1..2], &[row(2)], None, 0), vec![Action::Drop(2)]);
        // Out of a lobby: no friends, all go.
        assert_eq!(plan(&[], &[row(1), row(2)], ME, 0), vec![Action::Drop(1), Action::Drop(2)]);
    }

    #[test]
    fn a_far_friend_or_an_unknown_car_gets_no_copy() {
        let friends = [(1, Some(pose([SPAWN_M + 10.0, 0.0, 0.0], 77))), (2, Some(pose([5.0, 0.0, 0.0], UNKNOWN_VEHICLE)))];
        assert_eq!(plan(&friends, &[], ME, 0), vec![]);
        // Between the two distances a copy is kept but not started.
        let live = [Slot { friend: 1, model: 77, phase: Phase::Live }];
        assert_eq!(plan(&friends, &live, ME, 0), vec![]);
    }

    #[test]
    fn a_failed_copy_is_tried_again_after_the_wait() {
        let friends = [(1, Some(pose([10.0, 0.0, 0.0], 77)))];
        let failed = [Slot { friend: 1, model: 77, phase: Phase::Failed { at: 1_000 } }];
        assert_eq!(plan(&friends, &failed, ME, 1_000 + RETRY_MS - 1), vec![]);
        assert_eq!(plan(&friends, &failed, ME, 1_000 + RETRY_MS), vec![Action::Spawn(1, 77)]);
    }

    #[test]
    fn no_more_than_eight_copies_and_one_start_a_frame() {
        let friends: Vec<(u8, Option<Pose>)> = (0..12).map(|i| (i, Some(pose([i as f32, 0.0, 0.0], 77)))).collect();
        let mut slots: Vec<Slot> = Vec::new();
        for _ in 0..20 {
            let actions = plan(&friends, &slots, ME, 0);
            assert!(actions.len() <= 1);
            for a in actions {
                let Action::Spawn(friend, model) = a else { panic!("{a:?}") };
                slots.push(Slot { friend, model, phase: Phase::Live });
            }
        }
        assert_eq!(slots.len(), MAX_COPIES);
        // Failed rows do not count toward the limit.
        slots[0].phase = Phase::Failed { at: 0 };
        assert_eq!(plan(&friends, &slots, ME, 0), vec![Action::Spawn(8, 77)]);
    }
}
