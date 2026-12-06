//! Self-test of the keys INSIDE the game (`LARP_KEY_AUTOTEST=<group>`; off by
//! default; build 1.0.2.1). Guide: `docs/key-autotest.md`.
//!
//! The user puts the character where the group's contexts are on (on foot
//! in the open, in a parked car, the map open, the pause menu, a
//! confirmation window) and presses F12 (or creates the file
//! `autoteste-iniciar` in the data folder). Then, one key at a time, for each
//! binding of the table (`crate::keymap`, the keys in use) whose context is
//! on now:
//! 1. a short baseline: which actions are already non-zero (noise);
//! 2. the key goes in by the SAME path a real key takes: the keyboard+mouse
//!    device's update (`crate::nativekbm`) calls the title's key sender
//!    `0x43a1890(device, key, down)` for it, so it goes through our listener
//!    (`keymap_key`: Esc routed to the pause's 0xE8 outside the menus) and
//!    the mapper's queue as a typed key. Down, held as long as the action's
//!    sequence needs (the title's pad mapping's sequences, read at the
//!    compile: tap, hold N ms, double press...), up;
//! 3. while it is down and for a moment after, every mapper update, the
//!    action records (`crate::actionprobe`'s reads: all of them in one copy
//!    of the records array, `+0x158` flags, `+0xd0` value) say which actions
//!    went non-zero: the expected one (value with the planned sign, or its key
//!    binding fired), and every OTHER one (the door opening by itself: an
//!    action without this key in the table), with the contexts on top of the
//!    slots (`0x41cb7a0`).
//!
//! It proves the key reaches the action and nothing else; not what the game
//! does with it (entering the car, the menu reacting): that is the user's
//! test. Bindings whose context is not on are "out-of-context", never "ok".
//!
//! Keys whose live bindings include a harmful action (detonate, drop the
//! weapon, attack...) are skipped unless `LARP_KEY_AUTOTEST_ALL=1`. Keys that
//! open something (pause, map, wheels, leaving the car...) go last; when the
//! contexts do not come back after a key, the test stops and asks (in the
//! log) for the character to be put back and F12 again. F12 during a test
//! stops it (partial report).
//!
//! Report: `<LARP_DATA_DIR or %LOCALAPPDATA%\larp\data>\autotest-<group>-<date>.tsv`
//! (columns in [`HEADER`]).
//!
//! Needs `LARP_NATIVE_KBM=1`, `LARP_NATIVE_KEYMAP=1` (the keys by action) and
//! `LARP_ACTION_PROBE=1` (its reads, placed after its build check). Nothing
//! of the title's is written; every read of its heap is `crate::memcheck`'s.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use crate::actionprobe::{self, IdMap, RECORD_FLAGS, RECORD_SIZE, RECORD_VALUES};
use crate::inputnames::action_by_hash;
use crate::keymap::{self, Binding};

const KEY_F12: u8 = 0x7b;
/// The confirmation window's context (`0xD60D9673`).
const WARNING_CONTEXT: u32 = 0xd60d_9673;
/// Before the key: the actions already non-zero are noise.
const BASELINE_MS: u64 = 350;
/// After the last release (a tap's action fires on the release).
const SETTLE_MS: u64 = 700;
/// After a key that changed the contexts, how long they get to come back.
const RETURN_MS: u64 = 2500;
/// A tap's down time (the key stays down at least one device update).
const TAP_MS: u32 = 80;
/// A hold's time past the sequence's.
const HOLD_MARGIN_MS: u32 = 300;
/// An unknown "hold, then more" sequence.
const LONG_HOLD_MS: u32 = 600;
const FILE_CHECK_US: u64 = 1_000_000;
const TRIGGER_FILE: &str = "autoteste-iniciar";

/// The report's columns (one row per binding and key).
pub(crate) const HEADER: &str = "key\texpected_action\tfired\tother_actions\tcontext\tnote\tresult\taction_hash\ttable_group\tsame_key\tsequence\tpress\theld_ms\tvalue";

/// Actions a key must not trigger by surprise (the key is skipped when one
/// of them is live on it, unless `LARP_KEY_AUTOTEST_ALL=1`).
const DANGEROUS: &[&str] = &[
    "INPUT_DETONATE",
    "INPUT_DROP_WEAPON",
    "INPUT_DROP_AMMO",
    // Firing (a wanted level). A punch or a grab in an empty place does
    // nothing (F and E stay in the test).
    "INPUT_ATTACK",
    "INPUT_ATTACK2",
    "INPUT_MELEE_GRAPPLE_ATTACK",
    "INPUT_VEH_ATTACK",
    "INPUT_VEH_ATTACK2",
    "INPUT_VEH_CAR_ATTACK",
    "INPUT_VEH_PASSENGER_ATTACK",
    "INPUT_VEH_FLY_ATTACK",
    "INPUT_VEH_BOAT_ATTACK",
    "INPUT_VEH_DRAFT_ATTACK",
    "INPUT_VEH_DROP_PROJECTILE",
    "INPUT_PARACHUTE_DETACH",
    "INPUT_MERCY_KILL",
    "INPUT_CARRIABLE_SUICIDE",
    "INPUT_HOGTIE",
    "INPUT_ARREST",
    "INPUT_INTERACT_LOCKON_ROB",
    "INPUT_THROW_GRENADE",
    "INPUT_QUIT",
    "INPUT_MINIGAME_QUIT",
    "INPUT_FRONTEND_DELETE",
    "INPUT_ENTER_CHEAT_CODE",
];

/// Actions that open or close something (the contexts change): their keys
/// go last.
const OPENERS: &[&str] = &[
    "INPUT_FRONTEND_PAUSE",
    "INPUT_FRONTEND_PAUSE_ALTERNATE",
    "INPUT_MAP",
    "INPUT_PLAYER_MENU",
    "INPUT_OPEN_WHEEL_MENU",
    "INPUT_OPEN_EMOTE_WHEEL",
    "INPUT_SELECT_ITEM_WHEEL",
    "INPUT_QUICK_USE_ITEM",
    "INPUT_CHARACTER_WHEEL",
    "INPUT_FRONTEND_PHOTO_MODE",
    "INPUT_FRONTEND_SOCIAL_CLUB",
    "INPUT_PHONE",
    "INPUT_ENTER",
    "INPUT_VEH_EXIT",
    "INPUT_COVER",
    "INPUT_FRONTEND_ACCEPT",
    "INPUT_FRONTEND_RDOWN",
    "INPUT_FRONTEND_CANCEL",
    "INPUT_FRONTEND_RRIGHT",
    "INPUT_FRONTEND_KEYMAPPING_CANCEL",
    "INPUT_GAME_MENU_ACCEPT",
    "INPUT_GAME_MENU_CANCEL",
    "INPUT_MAP_MENU_ACCEPT",
    "INPUT_MAP_MENU_CANCEL",
    "INPUT_MAP_MENU_SELECT",
    "INPUT_CELLPHONE_CANCEL",
    "INPUT_FEED_INTERACT",
    // The confirmation window's "Yes" and "No".
    "INPUT_FEED_MESSAGE_ACCEPT",
    "INPUT_FEED_MESSAGE_BACK",
];

// ---------------------------------------------------------------------------
// The groups (where the user puts the character).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    OnFoot,
    Vehicle,
    Map,
    Menu,
    Warning,
    All,
    /// The bindings of the contexts on when F12 is pressed (rule R1,
    /// `crate::contextprobe::active_contexts`): any screen, the gun shop too.
    Now,
    /// The keys drawn in the prompts of the last [`PROMPTS_AGE_US`]
    /// (`crate::prompticons::recent_prompt_keys`): the key the prompt shows
    /// must reach the prompt's action.
    Prompts,
}

/// How far back the prompts count for the group `prompts`.
const PROMPTS_AGE_US: u64 = 30_000_000;

/// What the groups `now` and `prompts` select, read when the run starts.
#[derive(Default)]
struct Selection {
    active: Vec<u32>,
    prompts: Vec<(u32, u32)>,
}

impl Selection {
    fn now(group: Group) -> Self {
        match group {
            Group::Now => Self {
                active: crate::contextprobe::active_contexts().unwrap_or_else(actionprobe::context_tops),
                prompts: Vec::new(),
            },
            Group::Prompts => Self {
                active: Vec::new(),
                prompts: crate::prompticons::recent_prompt_keys(PROMPTS_AGE_US),
            },
            _ => Self::default(),
        }
    }

    /// The group takes this binding's `key`.
    fn wants(&self, group: Group, b: &Binding, key: u32) -> bool {
        match group {
            Group::Now => self.active.iter().any(|&c| crate::inputrules::owns(c, b.action_hash)),
            Group::Prompts => {
                let param = keymap::mapped_param(b, key);
                self.prompts.iter().any(|&(action, shown)| {
                    action == b.action_hash
                        && (param == Some(shown) || (shown == keymap::KEY_ESC_GAME && key == keymap::KEY_ESCAPE))
                })
            }
            _ => group.wants(b),
        }
    }
}

impl Group {
    fn parse(s: &str) -> Option<Self> {
        // The English names, plus pt-BR aliases.
        match s.trim().to_ascii_lowercase().as_str() {
            "onfoot" | "ape" | "a-pe" => Some(Self::OnFoot),
            "vehicle" | "veiculo" | "carro" => Some(Self::Vehicle),
            "map" | "mapa" => Some(Self::Map),
            "menu" => Some(Self::Menu),
            "warning" | "aviso" => Some(Self::Warning),
            "all" | "todos" => Some(Self::All),
            "now" | "agora" => Some(Self::Now),
            "prompts" | "avisos" => Some(Self::Prompts),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::OnFoot => "onfoot",
            Self::Vehicle => "vehicle",
            Self::Map => "map",
            Self::Menu => "menu",
            Self::Warning => "warning",
            Self::All => "all",
            Self::Now => "now",
            Self::Prompts => "prompts",
        }
    }

    /// The table's bindings this group tests (by the contexts column).
    fn wants(self, b: &Binding) -> bool {
        let has = |c: &str| b.contexts.iter().any(|x| x == c);
        match self {
            Self::OnFoot => has("OnFoot"),
            Self::Vehicle => has("InVehicle"),
            Self::Map => has("map"),
            Self::Menu => has("FrontendMenu") || has("GameMenu") || has("GameMenuMouse"),
            Self::Warning => b.own_contexts.contains(&WARNING_CONTEXT) || b.note.contains("0xD60D9673"),
            Self::All => true,
            // Decided when the run starts ([`Selection`]).
            Self::Now | Self::Prompts => false,
        }
    }
}

static GROUP: LazyLock<Option<Group>> = LazyLock::new(|| {
    let v = std::env::var("LARP_KEY_AUTOTEST").ok()?;
    let v = v.trim();
    if v.is_empty() || v == "0" {
        return None;
    }
    let g = Group::parse(v);
    if g.is_none() {
        tracing::warn!(value = v, "autotest: LARP_KEY_AUTOTEST is not onfoot, vehicle, map, menu, warning, all, now or prompts: off");
    }
    g
});
static ALL_KEYS: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_KEY_AUTOTEST_ALL").is_ok_and(|v| v.trim() == "1"));

/// `LARP_KEY_AUTOTEST=<group>` was asked for.
pub(crate) fn requested() -> bool {
    GROUP.is_some()
}

// ---------------------------------------------------------------------------
// How a key is pressed: from the sequences of the action's mappings.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Press {
    /// Down a moment (one device update at least), then up.
    Tap,
    /// Down for the sequence's time plus a margin.
    Hold(u32),
    /// Down, up, down in one device update (the title's double press is
    /// within 99 ms: shorter than a frame here), then held `ms` (0 = a tap).
    Double(u32),
    /// `n` taps.
    Mash(u8),
    /// A tap, then down again held `ms`.
    TapHold(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Step {
    down: bool,
    /// Since the step before.
    after_ms: u32,
    /// May go in the same device update as the step before.
    same_update: bool,
}

impl Press {
    fn steps(self) -> Vec<Step> {
        let s = |down, after_ms, same_update| Step { down, after_ms, same_update };
        match self {
            Self::Tap => vec![s(true, 0, false), s(false, TAP_MS, false)],
            Self::Hold(ms) => vec![s(true, 0, false), s(false, ms + HOLD_MARGIN_MS, false)],
            Self::Double(ms) => vec![
                s(true, 0, false),
                s(false, 0, true),
                s(true, 0, true),
                s(false, if ms == 0 { TAP_MS } else { ms + HOLD_MARGIN_MS }, false),
            ],
            Self::Mash(n) => (0..n)
                .flat_map(|i| [s(true, if i == 0 { 0 } else { TAP_MS }, false), s(false, TAP_MS, false)])
                .collect(),
            Self::TapHold(ms) => vec![
                s(true, 0, false),
                s(false, TAP_MS, false),
                s(true, 0, false),
                s(false, ms + HOLD_MARGIN_MS, false),
            ],
        }
    }

    /// About how long the key is busy (to pick the cheapest of an action's
    /// sequences and to say how long the test takes).
    fn total_ms(self) -> u32 {
        self.steps().iter().map(|s| s.after_ms).sum()
    }

    fn label(self) -> String {
        match self {
            Self::Tap => "tap".to_owned(),
            Self::Hold(ms) => format!("hold {} ms", ms + HOLD_MARGIN_MS),
            Self::Double(0) => "double tap".to_owned(),
            Self::Double(ms) => format!("double tap and hold {} ms", ms + HOLD_MARGIN_MS),
            Self::Mash(n) => format!("{n} taps"),
            Self::TapHold(ms) => format!("tap and hold {} ms", ms + HOLD_MARGIN_MS),
        }
    }
}

/// The sequences of the title's control mappings: hash, how to press, what it is.
const SEQUENCES: &[(u32, Press, &str)] = &[
    (0x96d0_4da8, Press::Tap, "NONZERO"),
    (0xac1d_2ebd, Press::Tap, "NONZERO"),
    (0xc3c5_9df7, Press::Tap, "NONZERO"),
    (0x7a23_5616, Press::Tap, "PRESSED"),
    (0x672f_4642, Press::Tap, "PRESSED"),
    (0xd5aa_92c7, Press::Tap, "DOWN"),
    (0x43a6_47ae, Press::Tap, "RELEASED"),
    (0x5463_1318, Press::Tap, "RELEASED"),
    (0xe68a_4a98, Press::Tap, "weapon (threshold 0.8)"),
    (0x0f4e_4851, Press::Tap, "tap 600 ms"),
    (0x2061_b9e9, Press::Tap, "tap 1000 ms"),
    (0x33af_1186, Press::Tap, "tap 250 ms"),
    (0x4ef8_5216, Press::Tap, "tap 300 ms"),
    (0x643b_144a, Press::Tap, "tap 350 ms"),
    (0xac2f_cc52, Press::Tap, "tap 200 ms"),
    (0xf802_192c, Press::Tap, "tap 200 ms"),
    (0x3d83_2647, Press::Tap, "RELEASED -> PRESSED 132 ms -> RELEASED 132 ms"),
    (0xb5a8_e5e0, Press::Tap, "RELEASED -> PRESSED 132 ms -> RELEASED 132 ms"),
    (0x1f8c_af0e, Press::Hold(100), "hold 100 ms"),
    (0x64cb_29f8, Press::Hold(100), "hold 100 ms"),
    (0x3514_be4e, Press::Hold(150), "hold 150 ms"),
    (0x2cdb_8317, Press::Hold(200), "hold 200 ms"),
    (0x44a2_7fb3, Press::Hold(200), "hold 200 ms"),
    (0xa228_0bf7, Press::Hold(200), "hold 200 ms"),
    (0x8007_9af3, Press::Hold(250), "hold 250 ms"),
    (0x9c27_5d02, Press::Hold(250), "hold 250 ms"),
    (0x7cf7_dbba, Press::Hold(250), "DOWN 250 ms"),
    (0x8585_e370, Press::Hold(300), "hold 300 ms"),
    (0x8b9b_59fb, Press::Hold(300), "hold 300 ms"),
    (0xb84e_23a5, Press::Hold(300), "hold 300 ms"),
    (0xc3d1_55ca, Press::Hold(300), "hold 300 ms"),
    (0xbb28_6e83, Press::Hold(500), "hold 500 ms"),
    (0x2715_4641, Press::Hold(700), "hold 700 ms"),
    (0xff7a_7cb6, Press::Hold(1000), "DOWN 1000 ms"),
    (0xdf22_90a9, Press::Hold(225), "PRESSED -> DOWN 150 ms -> DOWN 75 ms"),
    (0x9bf6_9f5c, Press::Hold(320), "PRESSED 20 ms -> DOWN 150 ms -> DOWN 150 ms"),
    (0x54bd_588a, Press::Hold(480), "PRESSED -> DOWN 200 ms -> DOWN 200 ms -> DOWN 80 ms"),
    (0x63e2_5320, Press::Hold(500), "PRESSED -> DOWN 350 ms -> DOWN 150 ms"),
    (0x996b_3358, Press::Hold(725), "PRESSED -> DOWN 350 ms -> DOWN 300 ms -> DOWN 75 ms"),
    (0x1334_3b57, Press::Hold(LONG_HOLD_MS), "PRESSED -> DOWN 200 ms -> ?"),
    (0x254b_1c19, Press::Hold(LONG_HOLD_MS), "PRESSED -> DOWN -> ?"),
    (0x6735_d26f, Press::Hold(LONG_HOLD_MS), "PRESSED -> DOWN 250 ms -> ?"),
    (0x7403_d847, Press::Hold(LONG_HOLD_MS), "PRESSED -> DOWN 200 ms -> ?"),
    (0xfd26_1a5e, Press::Hold(700), "PRESSED+? -> DOWN+NONZERO 200 ms -> DOWN"),
    (0xfbe1_582a, Press::Double(0), "PRESSED+PRESSED 99 ms (double tap)"),
    (0x26f5_da58, Press::Double(LONG_HOLD_MS), "PRESSED+PRESSED 99 ms -> DOWN"),
    (0x4e32_8ea0, Press::Double(LONG_HOLD_MS), "PRESSED+PRESSED 99 ms -> DOWN"),
    (0x86c9_12c8, Press::Mash(5), "PRESSED x5 in 400 ms"),
    (0x45b4_af31, Press::TapHold(400), "DOWN+PRESSED -> RELEASED 150 ms -> DOWN"),
];

fn sequence(seq: u32) -> (Press, String) {
    SEQUENCES
        .iter()
        .find(|s| s.0 == seq)
        .map_or_else(|| (Press::Tap, format!("unknown {seq:#010x}")), |s| (s.1, s.2.to_owned()))
}

/// How to press for these sequences (the cheapest that fires one), and
/// their names.
fn press_of(seqs: &[u32]) -> (Press, String) {
    if seqs.is_empty() {
        return (Press::Tap, "NONZERO (no sequence read)".to_owned());
    }
    let all: Vec<(Press, String)> = seqs.iter().map(|&s| sequence(s)).collect();
    let press = all.iter().map(|a| a.0).min_by_key(|p| (p.total_ms(), *p)).unwrap_or(Press::Tap);
    let names: Vec<String> = all.into_iter().map(|a| a.1).collect();
    (press, names.join("; "))
}

// ---------------------------------------------------------------------------
// The keys pressed by the device's update (`crate::nativekbm`).
// ---------------------------------------------------------------------------

struct Script {
    key: u32,
    steps: Vec<Step>,
    next: usize,
    /// When and in which device update the last step went.
    last: Option<(Instant, u64)>,
    down_since: Option<Instant>,
    held_ms: u32,
    is_down: bool,
    abort: bool,
    done_at: Option<Instant>,
}

static SCRIPT: Mutex<Option<Script>> = Mutex::new(None);
static DEVICE_UPDATES: AtomicU64 = AtomicU64::new(0);
static TRIGGER: AtomicBool = AtomicBool::new(false);
static F12_DOWN: AtomicBool = AtomicBool::new(false);
/// A real key was down while a key of ours was being pressed.
static INTERFERENCE: AtomicBool = AtomicBool::new(false);

/// In the keyboard+mouse device's update, after its key loop: F12 (the
/// trigger) and the steps of the key being tested, by `send(param, down)`
/// (the title's `0x43a1890` with the device: a typed key's path).
pub(crate) fn device_update(send: &dyn Fn(u32, bool)) {
    let n = DEVICE_UPDATES.fetch_add(1, Ordering::Relaxed) + 1;
    let f12 = crate::nativekbm::real_key_down(KEY_F12);
    if f12 {
        if !F12_DOWN.swap(true, Ordering::Relaxed) {
            TRIGGER.store(true, Ordering::Relaxed);
        }
    } else {
        F12_DOWN.store(false, Ordering::Relaxed);
    }
    let mut guard = SCRIPT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = guard.as_mut() else {
        return;
    };
    if s.done_at.is_some() {
        return;
    }
    let now = Instant::now();
    if (0u8..0xff).any(|vk| vk != KEY_F12 && crate::nativekbm::real_key_down(vk)) {
        INTERFERENCE.store(true, Ordering::Relaxed);
    }
    if s.abort {
        if s.is_down {
            send(s.key, false);
            s.is_down = false;
        }
        s.done_at = Some(now);
        return;
    }
    while s.next < s.steps.len() {
        let step = s.steps[s.next];
        let due = match s.last {
            None => true,
            Some((at, update)) => {
                now.duration_since(at).as_millis() >= u128::from(step.after_ms) && (step.same_update || update != n)
            }
        };
        if !due {
            break;
        }
        send(s.key, step.down);
        if step.down {
            s.down_since = Some(now);
        } else if let Some(since) = s.down_since.take() {
            s.held_ms += now.duration_since(since).as_millis() as u32;
        }
        s.is_down = step.down;
        s.last = Some((now, n));
        s.next += 1;
    }
    if s.next == s.steps.len() {
        s.done_at = Some(now);
    }
}

fn take_trigger() -> bool {
    TRIGGER.swap(false, Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// The plan of a run.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Row {
    b: Binding,
    /// The key sent (as typed).
    key: u32,
    /// As it reaches the mapper (Esc of the pause: 0xE8); `None` = no mapping.
    param: Option<u32>,
    /// The value the key gives the action (+1, -1, 0); `None` = not planned.
    value: Option<i8>,
    sequences: String,
}

struct Item {
    key: u32,
    press: Press,
    rows: Vec<usize>,
    opener: bool,
}

#[derive(Clone, Default)]
struct Outcome {
    fired: Option<bool>,
    others: Vec<String>,
    same_key: Vec<String>,
    context: String,
    note: String,
    result: &'static str,
    held_ms: u32,
    value: f32,
}

fn label_of(hash: u32) -> String {
    action_by_hash(hash).map_or_else(|| format!("0x{hash:08X}"), str::to_owned)
}

fn is_listed(list: &[&str], b: &Binding) -> bool {
    list.iter().any(|&n| n == b.action || n.eq_ignore_ascii_case(&b.action))
}

fn key_label(key: u32) -> String {
    keymap::key_name(key)
}

/// The rows and the presses for a group: one press per key and way of
/// pressing; the keys that open things last.
#[cfg(test)]
fn plan_rows(group: Group, all: &[Binding]) -> (Vec<Row>, Vec<Item>) {
    plan_rows_of(group, all, &Selection::default())
}

fn plan_rows_of(group: Group, all: &[Binding], sel: &Selection) -> (Vec<Row>, Vec<Item>) {
    let mut rows = Vec::new();
    for b in all {
        for key in b.keys.iter().flatten().copied().filter(|&k| sel.wants(group, b, k)) {
            let planned = keymap::planned(&b.id);
            let (seqs, value) = match &planned {
                Some((s, v)) => (s.clone(), Some(*v)),
                None => (Vec::new(), None),
            };
            let (_, names) = press_of(&seqs);
            rows.push(Row {
                b: b.clone(),
                key,
                param: keymap::mapped_param(b, key),
                value,
                sequences: names,
            });
        }
    }
    let mut items: Vec<Item> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let seqs = keymap::planned(&r.b.id).map(|p| p.0).unwrap_or_default();
        let (press, _) = press_of(&seqs);
        match items.iter_mut().find(|it| it.key == r.key && it.press == press) {
            Some(it) => {
                it.rows.push(i);
                it.opener |= is_listed(OPENERS, &r.b);
            }
            None => items.push(Item {
                key: r.key,
                press,
                rows: vec![i],
                opener: is_listed(OPENERS, &r.b),
            }),
        }
    }
    items.sort_by_key(|it| (it.opener, it.key, it.press));
    (rows, items)
}

// ---------------------------------------------------------------------------
// The reads (`crate::actionprobe`'s; with the mapper lock held).
// ---------------------------------------------------------------------------

struct Records {
    base: usize,
    count: usize,
    ids: IdMap,
    id_of: HashMap<u32, u16>,
}

impl Records {
    fn scan(base: usize) -> Option<Self> {
        let ids = actionprobe::all_ids(base);
        let max = ids.hash_of.keys().copied().max()?;
        let mut id_of = HashMap::new();
        for (&id, &h) in &ids.hash_of {
            id_of.entry(h).or_insert(id);
        }
        Some(Self {
            base,
            count: usize::from(max) + 1,
            ids,
            id_of,
        })
    }

    fn hash(&self, id: u16) -> u32 {
        self.ids.hash_of.get(&id).copied().unwrap_or(0)
    }

    /// The actions non-zero now: `(id, value)` (value 0 = only the
    /// "non-zero this update" bit). One copy of the whole array.
    fn nonzero(&self, buf: &mut Vec<u8>) -> Option<Vec<(u16, f32)>> {
        use crate::memcheck::read;
        buf.resize(self.count * RECORD_SIZE, 0);
        let bulk = crate::memcheck::read_bytes(self.base, buf);
        let word = |r: &[u8], at: usize| u32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]);
        let mut out = Vec::new();
        let mut any = false;
        for id in 1..self.count {
            // One copy of the array, or record by record when it is not
            // one readable span.
            let (flags, count, items) = if bulk {
                let r = &buf[id * RECORD_SIZE..(id + 1) * RECORD_SIZE];
                let items = u64::from(word(r, RECORD_VALUES + 8)) | (u64::from(word(r, RECORD_VALUES + 12)) << 32);
                (r[RECORD_FLAGS], word(r, RECORD_VALUES + 4), items as usize)
            } else {
                let at = self.base + id * RECORD_SIZE;
                let Some(flags) = read::<u8>(at + RECORD_FLAGS) else {
                    continue;
                };
                any = true;
                if flags & 3 == 0 {
                    continue;
                }
                let count = read::<u32>(at + RECORD_VALUES + 4).unwrap_or(0);
                (flags, count, read::<usize>(at + RECORD_VALUES + 8).unwrap_or(0))
            };
            if flags & 3 == 0 {
                continue;
            }
            let value = if flags & 2 != 0 && count > 0 && items != 0 {
                read::<f32>(items + 4).unwrap_or(0.0)
            } else {
                0.0
            };
            if (value != 0.0 && value.is_finite()) || flags & 1 != 0 {
                out.push((id as u16, if value.is_finite() { value } else { 0.0 }));
            }
        }
        (bulk || any).then_some(out)
    }

    /// The key binding of an action (`param` among its sources): live, its
    /// state and fired byte, and the probe's line for it.
    fn key_binding(&self, hash: u32, param: u32) -> Option<(bool, u32, bool, String)> {
        let id = *self.id_of.get(&hash)?;
        let now = actionprobe::action_now(self.base + usize::from(id) * RECORD_SIZE)?;
        let (i, b) = now.bindings.iter().enumerate().find(|(_, b)| b.params.contains(&param))?;
        Some((b.live == 1, b.state, b.fired != 0 || b.state == 7, actionprobe::binding_line(i, b, &self.ids)))
    }
}

fn tops_label(tops: &[u32]) -> String {
    let mut seen = Vec::new();
    for &h in tops {
        if h != 0 && !seen.contains(&h) {
            seen.push(h);
        }
    }
    if seen.is_empty() {
        return "none".to_owned();
    }
    seen.iter().map(|&h| crate::contextprobe::context_label(h)).collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// The run.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RowSeen {
    live: bool,
    fired: bool,
    max_state: u32,
    line: String,
}

#[derive(Default)]
struct Window {
    noise: HashSet<u16>,
    /// id -> the signed value of largest size seen.
    fired: HashMap<u16, f32>,
    rows: Vec<RowSeen>,
    tops: Vec<u32>,
    samples: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Baseline,
    Pressing,
    Settling,
    Returning,
}

enum Phase {
    /// The keys are not by action in the mapper yet.
    Waiting,
    /// Waiting for F12 (or the file).
    Armed,
    Item { at: usize, stage: Stage, since: Instant },
    /// The contexts changed: waiting for F12 to go on at `at`.
    Paused { at: usize },
}

struct Run {
    group: Group,
    rows: Vec<Row>,
    items: Vec<Item>,
    outcomes: Vec<Option<Outcome>>,
    /// The table's actions on each key (any group): `(action, param, name)`.
    on_key: HashMap<u32, Vec<(u32, u32, String)>>,
    rec: Records,
    start_tops: Vec<u32>,
    started: Instant,
    pauses: u32,
}

struct State {
    phase: Phase,
    run: Option<Run>,
    win: Window,
    buf: Vec<u8>,
    last_file_check_us: u64,
    warned: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        phase: Phase::Waiting,
        run: None,
        win: Window::default(),
        buf: Vec::new(),
        last_file_check_us: 0,
        warned: false,
    })
});

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

/// The data folder (`LARP_DATA_DIR`, else `%LOCALAPPDATA%\larp\data`): the
/// report and the trigger file, never the game's folder.
fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("LARP_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("larp").join("data"))
}

/// The mapper's tick (`crate::nativekbm`, before the title's update).
pub(crate) fn tick() {
    let Some(group) = *GROUP else {
        return;
    };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !actionprobe::active() {
        if !state.warned {
            state.warned = true;
            tracing::warn!(
                "autotest: LARP_KEY_AUTOTEST needs LARP_ACTION_PROBE=1 (its reads of the action records, placed after the build check): no test"
            );
        }
        take_trigger();
        return;
    }
    // The trigger file, once a second.
    let now = now_us();
    let mut file_trigger = false;
    if now.saturating_sub(state.last_file_check_us) >= FILE_CHECK_US {
        state.last_file_check_us = now;
        if let Some(path) = data_dir().map(|d| d.join(TRIGGER_FILE))
            && path.exists()
        {
            let _ = std::fs::remove_file(&path);
            file_trigger = true;
        }
    }
    let trigger = take_trigger() || file_trigger;
    let report = crate::nativekbm::with_mapper_lock(|| state.step(group, trigger));
    drop(state);
    if let Some(report) = report {
        write_report(group, &report);
    }
}

/// What a finished run writes.
struct Report {
    lines: Vec<String>,
    counts: Vec<(&'static str, usize)>,
    seconds: u64,
    pauses: u32,
}

impl State {
    fn step(&mut self, group: Group, trigger: bool) -> Option<Report> {
        match self.phase {
            Phase::Waiting => {
                if keymap::live() {
                    self.phase = Phase::Armed;
                    tracing::info!(
                        group = group.name(),
                        all = *ALL_KEYS,
                        frame = larp_gpu::frame::current(),
                        "autotest: armed: put the character in place and press F12 (or create autoteste-iniciar in the data folder); keep hands off the keyboard and mouse until 'autotest: finished'"
                    );
                }
                None
            }
            Phase::Armed => {
                if trigger {
                    self.start(group);
                    return self.next_item(0);
                }
                None
            }
            Phase::Paused { at } => {
                if trigger {
                    if let Some(run) = self.run.as_mut() {
                        run.start_tops = actionprobe::context_tops();
                        tracing::info!(
                            item = at,
                            tops = %tops_label(&run.start_tops),
                            "autotest: going on (these contexts are the reference from now on)"
                        );
                    }
                    return self.next_item(at);
                }
                None
            }
            Phase::Item { at, stage, since } => {
                if trigger {
                    return self.abort(at);
                }
                self.item_tick(at, stage, since)
            }
        }
    }

    fn start(&mut self, group: Group) {
        let all = keymap::bindings();
        let sel = Selection::now(group);
        let (rows, items) = plan_rows_of(group, &all, &sel);
        if matches!(group, Group::Now | Group::Prompts) {
            tracing::info!(
                group = group.name(),
                contexts = %sel.active.iter().map(|&h| crate::contextprobe::context_label(h)).collect::<Vec<_>>().join(","),
                prompts = %sel
                    .prompts
                    .iter()
                    .map(|&(a, k)| format!("{}={}", label_of(a), keymap::key_name(k)))
                    .collect::<Vec<_>>()
                    .join(","),
                bindings = rows.len(),
                "autotest: what the group takes now (now: the contexts on; prompts: the keys of the prompts of the last 30 s)"
            );
        }
        let mut on_key: HashMap<u32, Vec<(u32, u32, String)>> = HashMap::new();
        for b in &all {
            for key in b.keys.iter().flatten().copied() {
                if let Some(p) = keymap::mapped_param(b, key) {
                    on_key.entry(key).or_default().push((b.action_hash, p, b.action.clone()));
                }
            }
        }
        let Some(rec) = Records::scan(actionprobe::records_base()) else {
            tracing::warn!("autotest: the action records are not readable now: try F12 again in a moment");
            return;
        };
        let seconds: u64 = items
            .iter()
            .map(|it| BASELINE_MS + u64::from(it.press.total_ms()) + SETTLE_MS + 150)
            .sum::<u64>()
            / 1000;
        let start_tops = actionprobe::context_tops();
        tracing::info!(
            group = group.name(),
            bindings = rows.len(),
            presses = items.len(),
            about_s = seconds,
            all = *ALL_KEYS,
            records = rec.count,
            tops = %tops_label(&start_tops),
            frame = larp_gpu::frame::current(),
            "autotest: started (F12 again stops it)"
        );
        self.run = Some(Run {
            group,
            outcomes: vec![None; rows.len()],
            rows,
            items,
            on_key,
            rec,
            start_tops,
            started: Instant::now(),
            pauses: 0,
        });
    }

    /// From item `from` on, the first that needs a key; the others get
    /// their outcome now. At the end, the report.
    fn next_item(&mut self, from: usize) -> Option<Report> {
        let Some(run) = self.run.as_mut() else {
            self.phase = Phase::Armed;
            return None;
        };
        for at in from..run.items.len() {
            if begin(run, at, &mut self.win) {
                self.phase = Phase::Item {
                    at,
                    stage: Stage::Baseline,
                    since: Instant::now(),
                };
                return None;
            }
        }
        Some(self.finish("finished"))
    }

    fn sample(&mut self, at: usize, record_fired: bool) {
        let Some(run) = self.run.as_ref() else {
            return;
        };
        let Some(nonzero) = run.rec.nonzero(&mut self.buf) else {
            return;
        };
        self.win.samples += 1;
        if record_fired {
            for (id, v) in nonzero {
                if self.win.noise.contains(&id) {
                    continue;
                }
                let e = self.win.fired.entry(id).or_insert(0.0);
                if v.abs() > e.abs() {
                    *e = v;
                }
            }
            for (k, &ri) in run.items[at].rows.iter().enumerate() {
                let row = &run.rows[ri];
                let seen = &mut self.win.rows[k];
                if !seen.live {
                    continue;
                }
                if let Some(p) = row.param
                    && let Some((_, state, fired, line)) = run.rec.key_binding(row.b.action_hash, p)
                {
                    seen.fired |= fired;
                    seen.max_state = seen.max_state.max(state);
                    if !seen.fired {
                        seen.line = line;
                    }
                }
            }
        } else {
            self.win.noise.extend(nonzero.into_iter().map(|(id, _)| id));
        }
    }

    fn item_tick(&mut self, at: usize, stage: Stage, since: Instant) -> Option<Report> {
        let elapsed = since.elapsed().as_millis() as u64;
        match stage {
            Stage::Baseline => {
                self.sample(at, false);
                if elapsed >= BASELINE_MS && self.win.samples >= 2 {
                    let run = self.run.as_ref()?;
                    let item = &run.items[at];
                    INTERFERENCE.store(false, Ordering::Relaxed);
                    *SCRIPT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Script {
                        key: item.key,
                        steps: item.press.steps(),
                        next: 0,
                        last: None,
                        down_since: None,
                        held_ms: 0,
                        is_down: false,
                        abort: false,
                        done_at: None,
                    });
                    self.phase = Phase::Item {
                        at,
                        stage: Stage::Pressing,
                        since: Instant::now(),
                    };
                }
                None
            }
            Stage::Pressing => {
                self.sample(at, true);
                let done = SCRIPT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|s| s.done_at);
                if let Some(done) = done {
                    self.phase = Phase::Item {
                        at,
                        stage: Stage::Settling,
                        since: done,
                    };
                } else if elapsed > 10_000 {
                    // The device's update stopped (no key went in).
                    return self.abort(at);
                }
                None
            }
            Stage::Settling => {
                self.sample(at, true);
                if elapsed < SETTLE_MS {
                    return None;
                }
                self.evaluate(at);
                let run = self.run.as_ref()?;
                if actionprobe::context_tops() == run.start_tops {
                    return self.next_item(at + 1);
                }
                self.phase = Phase::Item {
                    at,
                    stage: Stage::Returning,
                    since: Instant::now(),
                };
                None
            }
            Stage::Returning => {
                let run = self.run.as_mut()?;
                let tops = actionprobe::context_tops();
                if tops == run.start_tops {
                    return self.next_item(at + 1);
                }
                if elapsed >= RETURN_MS {
                    run.pauses += 1;
                    let item = &run.items[at];
                    tracing::warn!(
                        key = %key_label(item.key),
                        actions = %item.rows.iter().map(|&r| run.rows[r].b.id.as_str()).collect::<Vec<_>>().join(","),
                        before = %tops_label(&run.start_tops),
                        now = %tops_label(&tops),
                        left = run.items.len() - at - 1,
                        "autotest: PAUSED: the contexts changed after this key and did not come back: put the character back where it was (close what opened) and press F12 to go on"
                    );
                    self.phase = Phase::Paused { at: at + 1 };
                }
                None
            }
        }
    }

    fn evaluate(&mut self, at: usize) {
        let Some(run) = self.run.as_mut() else {
            return;
        };
        let (held_ms, pressed) = SCRIPT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .map_or((0, false), |s| (s.held_ms, s.next > 0));
        let interference = INTERFERENCE.swap(false, Ordering::Relaxed);
        let item = &run.items[at];
        let context = tops_label(&self.win.tops);
        let row_actions: HashSet<u32> = item.rows.iter().map(|&r| run.rows[r].b.action_hash).collect();
        let key_actions: HashSet<u32> =
            run.on_key.get(&item.key).map(|v| v.iter().map(|a| a.0).collect()).unwrap_or_default();
        let mut others = Vec::new();
        let mut same_key = Vec::new();
        for (&id, &v) in &self.win.fired {
            let hash = run.rec.hash(id);
            if row_actions.contains(&hash) {
                continue;
            }
            let name = if v == 0.0 { label_of(hash) } else { format!("{}={v:+.2}", label_of(hash)) };
            if key_actions.contains(&hash) {
                same_key.push(name);
            } else {
                others.push(name);
            }
        }
        others.sort();
        same_key.sort();
        let mut fails = Vec::new();
        for (k, &ri) in item.rows.iter().enumerate() {
            let row = &run.rows[ri];
            let seen = &self.win.rows[k];
            if !seen.live {
                continue;
            }
            let id = run.rec.id_of.get(&row.b.action_hash).copied();
            let v = id.and_then(|id| self.win.fired.get(&id).copied());
            let in_noise = id.is_some_and(|id| self.win.noise.contains(&id));
            let want = row.value.unwrap_or(1);
            let clean = if others.is_empty() { "ok" } else { "double" };
            let (fired, mut note, mut result) = if in_noise {
                (None, "the action was already non-zero before the key (noise): no conclusion".to_owned(), "inconclusive")
            } else {
                match v {
                    Some(v) if v != 0.0 && want != 0 && (v > 0.0) != (want > 0) => (
                        Some(false),
                        format!("fired with the opposite sign ({v:+.2}; expected {want:+})"),
                        "fail",
                    ),
                    Some(v) if v != 0.0 => (Some(true), format!("value {v:+.2}"), clean),
                    Some(_) => (Some(true), "the record's 'non-zero' bit, no value read".to_owned(), clean),
                    None if seen.fired => (
                        Some(true),
                        "the key's binding completed (fired/state 7) without a value on the action".to_owned(),
                        clean,
                    ),
                    None => (
                        Some(false),
                        format!("did not fire; the key's binding (max state {}): {}", seen.max_state, seen.line),
                        "fail",
                    ),
                }
            };
            if !pressed {
                note = format!("the key was not sent; {note}");
                result = "fail";
            }
            if interference {
                note = format!("a real key was pressed during the test; {note}");
                result = "interference";
            }
            if result == "fail" {
                fails.push(row.b.id.clone());
            }
            run.outcomes[ri] = Some(Outcome {
                fired,
                others: others.clone(),
                same_key: same_key.clone(),
                context: context.clone(),
                note,
                result,
                held_ms,
                value: v.unwrap_or(0.0),
            });
        }
        tracing::info!(
            item = at,
            key = %key_label(item.key),
            press = %item.press.label(),
            held_ms,
            expected = %item.rows.iter().filter(|&&r| run.outcomes[r].as_ref().is_some_and(|o| o.fired.is_some())).map(|&r| {
                let o = run.outcomes[r].as_ref().map_or("-", |o| o.result);
                format!("{}={o}", run.rows[r].b.id)
            }).collect::<Vec<_>>().join(","),
            failed = %fails.join(","),
            others = %others.join(","),
            same_key = %same_key.join(","),
            contexts = %context,
            interference,
            "autotest: key tested (others = actions without this key in the table that went non-zero; same_key = other actions of this key)"
        );
    }

    fn abort(&mut self, at: usize) -> Option<Report> {
        if let Some(s) = SCRIPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            s.abort = true;
        }
        tracing::warn!(item = at, "autotest: stopped (F12 or no device update): partial report");
        Some(self.finish("stopped"))
    }

    fn finish(&mut self, how: &str) -> Report {
        self.phase = Phase::Armed;
        let Some(run) = self.run.take() else {
            return Report { lines: Vec::new(), counts: Vec::new(), seconds: 0, pauses: 0 };
        };
        let mut counts: Vec<(&'static str, usize)> = Vec::new();
        let mut lines = Vec::new();
        for (i, row) in run.rows.iter().enumerate() {
            let o = run.outcomes[i].clone().unwrap_or_else(|| Outcome {
                result: "interrupted",
                note: "the test stopped before this key".to_owned(),
                ..Outcome::default()
            });
            match counts.iter_mut().find(|c| c.0 == o.result) {
                Some(c) => c.1 += 1,
                None => counts.push((o.result, 1)),
            }
            let press = keymap::planned(&row.b.id).map(|p| press_of(&p.0).0.label()).unwrap_or_default();
            let cells = [
                key_label(row.key),
                row.b.id.clone(),
                match o.fired {
                    Some(true) => "y".to_owned(),
                    Some(false) => "n".to_owned(),
                    None => "-".to_owned(),
                },
                o.others.join(","),
                o.context,
                o.note,
                o.result.to_owned(),
                format!("0x{:08X}", row.b.action_hash),
                row.b.group.clone(),
                o.same_key.join(","),
                row.sequences.clone(),
                press,
                o.held_ms.to_string(),
                format!("{:.3}", o.value),
            ];
            lines.push(cells.iter().map(|c| cell(c)).collect::<Vec<_>>().join("\t"));
        }
        let seconds = run.started.elapsed().as_secs();
        tracing::info!(
            group = run.group.name(),
            how,
            seconds,
            pauses = run.pauses,
            counts = %counts.iter().map(|(r, n)| format!("{r}={n}")).collect::<Vec<_>>().join(" "),
            frame = larp_gpu::frame::current(),
            "autotest: finished (F12 runs it again; report below)"
        );
        Report { lines, counts, seconds, pauses: run.pauses }
    }
}

/// Before item `at`'s key: which of its rows are live now (the others get
/// "out-of-context"), and whether a harmful action is live on the key ("skipped").
/// True when the key must be pressed.
fn begin(run: &mut Run, at: usize, win: &mut Window) -> bool {
    *win = Window::default();
    win.tops = actionprobe::context_tops();
    let context = tops_label(&win.tops);
    let item = &run.items[at];
    let mut live_rows = Vec::new();
    for &ri in &item.rows {
        let row = &run.rows[ri];
        let out = |note: String| Outcome {
            fired: None,
            context: context.clone(),
            note,
            result: "out-of-context",
            ..Outcome::default()
        };
        let mut seen = RowSeen::default();
        let Some(param) = row.param else {
            run.outcomes[ri] = Some(out("the key has no mapping (a mouse key without LARP_NATIVE_KBM_MOUSE?)".to_owned()));
            win.rows.push(seen);
            continue;
        };
        if row.value.is_none() {
            run.outcomes[ri] = Some(out("the binding is not in the keymap's plan (no compile yet?)".to_owned()));
        } else if row.value == Some(0) {
            run.outcomes[ri] = Some(out("the key gives 0 in this direction with the pad mapping active now".to_owned()));
        } else {
            match run.rec.key_binding(row.b.action_hash, param) {
                None if !run.rec.id_of.contains_key(&row.b.action_hash) => {
                    run.outcomes[ri] = Some(out("the action has no record in the mapper (not an action of the title)".to_owned()))
                }
                None => {
                    run.outcomes[ri] =
                        Some(out("the key's binding does not exist now (the context's set is not loaded)".to_owned()))
                }
                Some((false, state, _, _)) => {
                    run.outcomes[ri] =
                        Some(out(format!("the action's context is not on (the key's binding is not live, state {state})")))
                }
                Some((true, _, _, line)) => {
                    seen.live = true;
                    seen.line = line;
                    live_rows.push(ri);
                }
            }
        }
        win.rows.push(seen);
    }
    if live_rows.is_empty() {
        return false;
    }
    if !*ALL_KEYS {
        let harmful = run.on_key.get(&item.key).and_then(|list| {
            list.iter()
                .find(|(hash, param, name)| {
                    DANGEROUS.contains(&name.as_str()) && run.rec.key_binding(*hash, *param).is_some_and(|b| b.0)
                })
                .map(|a| a.2.clone())
        });
        if let Some(name) = harmful {
            for &ri in &live_rows {
                run.outcomes[ri] = Some(Outcome {
                    fired: None,
                    context: context.clone(),
                    note: format!("the key is also {name}'s, harmful and live now (LARP_KEY_AUTOTEST_ALL=1 tests it)"),
                    result: "skipped",
                    ..Outcome::default()
                });
            }
            tracing::info!(key = %key_label(item.key), dangerous = %name, "autotest: key skipped (a harmful action is live on it)");
            return false;
        }
    }
    true
}

/// A report cell: no tabs or line breaks.
fn cell(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

/// `SYSTEMTIME` (filled by `GetLocalTime`; not every field is read).
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)]
struct LocalTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocalTime(out: *mut LocalTime);
}

fn local_stamp() -> (String, String) {
    let mut t = LocalTime::default();
    // SAFETY: a SYSTEMTIME-shaped struct of ours.
    unsafe { GetLocalTime(&mut t) };
    (
        format!("{:04}-{:02}-{:02}_{:02}{:02}{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second),
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second),
    )
}

fn write_report(group: Group, report: &Report) {
    if report.lines.is_empty() {
        return;
    }
    let Some(dir) = data_dir() else {
        tracing::warn!("autotest: no LARP_DATA_DIR nor LOCALAPPDATA: report not written");
        return;
    };
    let (stamp, when) = local_stamp();
    let path = dir.join(format!("autotest-{}-{stamp}.tsv", group.name()));
    let mut text = format!(
        "# autotest group={} date={when} seconds={} pauses={} all_keys={} counts={}\n{HEADER}\n",
        group.name(),
        report.seconds,
        report.pauses,
        u8::from(*ALL_KEYS),
        report.counts.iter().map(|(r, n)| format!("{r}:{n}")).collect::<Vec<_>>().join(",")
    );
    for l in &report.lines {
        text.push_str(l);
        text.push('\n');
    }
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, text)) {
        Ok(()) => tracing::info!(path = %path.display(), rows = report.lines.len(), "autotest: report written"),
        Err(e) => tracing::warn!(path = %path.display(), error = %e, "autotest: report not written"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_parse_and_name() {
        for g in ["onfoot", "vehicle", "map", "menu", "warning", "all", "now", "prompts"] {
            assert_eq!(Group::parse(g).map(Group::name), Some(g));
        }
        assert_eq!(Group::parse("Carro"), Some(Group::Vehicle));
        assert_eq!(Group::parse("x"), None);
    }

    #[test]
    fn sequences_are_listed_once() {
        let mut seen = HashSet::new();
        for s in SEQUENCES {
            assert!(seen.insert(s.0), "{:#x} twice", s.0);
        }
    }

    #[test]
    fn press_takes_the_cheapest_sequence() {
        assert_eq!(press_of(&[]).0, Press::Tap);
        assert_eq!(press_of(&[0x3514_be4e]).0, Press::Hold(150));
        assert_eq!(press_of(&[0x3514_be4e, 0x96d0_4da8]).0, Press::Tap);
        assert_eq!(press_of(&[0xfbe1_582a]).0, Press::Double(0));
        assert!(press_of(&[0x1234_5678]).1.starts_with("unknown"));
    }

    #[test]
    fn steps_hold_long_enough() {
        assert_eq!(Press::Hold(150).total_ms(), 150 + HOLD_MARGIN_MS);
        let d = Press::Double(0).steps();
        assert_eq!(d.iter().filter(|s| s.down).count(), 2);
        assert!(d[1].same_update && d[2].same_update);
        assert_eq!(Press::Mash(5).steps().iter().filter(|s| s.down).count(), 5);
        // Every script ends with the key up.
        for p in [Press::Tap, Press::Hold(100), Press::Double(600), Press::Mash(3), Press::TapHold(400)] {
            assert!(!p.steps().last().unwrap().down);
        }
    }

    #[test]
    fn groups_cover_the_tables_keys() {
        let all = keymap::bindings();
        let with_key: Vec<&Binding> = all.iter().filter(|b| b.keys.iter().any(Option::is_some)).collect();
        assert!(with_key.iter().any(|b| Group::OnFoot.wants(b) && b.id == "INPUT_JUMP"));
        assert!(with_key.iter().any(|b| Group::Vehicle.wants(b) && b.id == "INPUT_VEH_ACCELERATE"));
        assert!(with_key.iter().any(|b| Group::Map.wants(b) && b.id == "INPUT_MAP_MENU_ACCEPT"));
        assert!(with_key.iter().any(|b| Group::Menu.wants(b) && b.id == "INPUT_FRONTEND_ACCEPT"));
        assert!(with_key.iter().any(|b| Group::Warning.wants(b) && b.id == "INPUT_FEED_MESSAGE_ACCEPT"));
        let (rows, items) = plan_rows(Group::All, &all);
        assert_eq!(rows.len(), with_key.iter().map(|b| b.keys.iter().flatten().count()).sum::<usize>());
        assert_eq!(items.iter().map(|i| i.rows.len()).sum::<usize>(), rows.len());
        // The keys that open things go last.
        let first_opener = items.iter().position(|i| i.opener).unwrap_or(items.len());
        assert!(items[first_opener..].iter().all(|i| i.opener));
    }

    /// `now` in the gun shop takes the shop's back (Esc and Backspace);
    /// `prompts` with the shop's "Exit" (Esc drawn) takes Esc only.
    #[test]
    fn now_and_prompts_select_by_the_data() {
        use crate::contextprobe::joaat;
        let all = keymap::bindings();
        let cancel = joaat("INPUT_GAME_MENU_CANCEL");
        let sel = Selection {
            active: vec![joaat("OnFoot"), joaat("NoPlayerControl"), joaat("ShopCatalogue")],
            prompts: Vec::new(),
        };
        let (rows, _) = plan_rows_of(Group::Now, &all, &sel);
        let keys: Vec<u32> = rows.iter().filter(|r| r.b.action_hash == cancel).map(|r| r.key).collect();
        assert!(keys.contains(&keymap::KEY_ESCAPE) && keys.contains(&0x08), "{keys:x?}");
        assert!(!rows.iter().any(|r| r.b.id == "INPUT_JUMP"));
        let sel = Selection {
            active: Vec::new(),
            prompts: vec![(cancel, keymap::KEY_ESCAPE)],
        };
        let (rows, _) = plan_rows_of(Group::Prompts, &all, &sel);
        assert!(!rows.is_empty() && rows.iter().all(|r| r.b.action_hash == cancel && r.key == keymap::KEY_ESCAPE));
    }

    #[test]
    fn dangerous_and_openers_name_actions_of_the_table() {
        let all = keymap::bindings();
        let named = |n: &str| all.iter().any(|b| is_listed(&[n], b));
        for n in ["INPUT_DETONATE", "INPUT_DROP_WEAPON", "INPUT_ATTACK", "INPUT_VEH_ATTACK"] {
            assert!(DANGEROUS.contains(&n) && named(n), "{n}");
        }
        for n in ["INPUT_MAP", "INPUT_FRONTEND_PAUSE", "INPUT_VEH_EXIT", "INPUT_FEED_MESSAGE_ACCEPT"] {
            assert!(OPENERS.contains(&n) && named(n), "{n}");
        }
    }

    #[test]
    fn cells_have_no_tabs() {
        assert_eq!(cell("a\tb\nc"), "a b c");
        assert_eq!(HEADER.split('\t').count(), 14);
    }
}
