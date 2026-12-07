//! Probe of the actions' state in the title's input mapper (build 1.0.2.1,
//! RVAs from the preferred base `0x140000000`). Log only, off by default:
//! `LARP_ACTION_PROBE=1`. It says, per watched action and only when it
//! changes, what the title computed from our `KEY_*`/`MOUSE_*` bindings
//! (`crate::keymap`, `crate::menumappings`) against the pad's: the value,
//! "pressed" / "just pressed", every binding (live, state, which source),
//! and which source record gave the value.
//!
//! Read from the 1.0.2.1 binary for this module (Ghidra decompilations of
//! the mapper update `0x41cb8e0` and its callees):
//! - An action record is `[0xab77bd8] + id * 0x160` (`0x501bdd0`, only for
//!   `id != 0` and the current user `[0xab7a315]`), its hash (joaat of the
//!   lower-case name) at `+0x128`, flags at `+0x158` (bit 1: the record is
//!   on, `0x501bc50`; bit 0: non-zero this update, `0xa04ab0`), its
//!   bindings at `+4` (count) / `+8` (pointers, `0x3d3f80`). Its value
//!   history is at `+0xd0` (`0x501bc70`): `+0xd4` count, `+0xd8` items of
//!   0x30 bytes (`0x4db8680`); item 0 `+4` is the value the title's getters
//!   read (`0x4db8640`), `+0xc` the other one (`0x501bd10`).
//! - A binding (one per mapping `{sequence, source}`): `+8` the sequence
//!   object, `+0x10` its compiled source (`+4` count, `+8` items `{param,
//!   param2, flags}`), `+0x18` the action id, `+0x1a` the user, `+0x1c` the
//!   sequence state (`0xeeae10`/`0xee8a40`: 3..6 running, 5/6 = waiting for
//!   more (hold / double press), 7 = done), `+0x40` fired, `+0x41 == 1` live
//!   (`0x20b6080`, `0x54cf590`, `0x41cc4b0` skip the others), `+0x48` the
//!   hold progress some callers read (`0x1736ef0`).
//! - The source records: a map at `0xab77e80` (`{u32 groups, u32 size, ptr}`,
//!   groups of 0x790 bytes = 16 control bytes + 16 entries of 0x78; key =
//!   the parameter, murmur3 fmix32 hash, `0x5091ff0` (which INSERTS when
//!   absent: not called here, the map is walked read-only)). Entry `+0x1c`
//!   count and `+0x20` pointers of the bindings on that parameter, `+0x28`
//!   the binding that owns it (`0xeeae10`: a binding whose sequence is done
//!   takes the source unless an earlier binding of another action is still
//!   waiting, and the earlier ones are reset by `0x14f3840`), `+0x30` the
//!   last event `{param << 8 | device, flags, 0, value}` (value `+0x3c`),
//!   `+0x40` the one before (`0x41cbcc0` copies it each update).
//! - Several title paths read only the action's FIRST binding (`0x50c420`,
//!   entry [0] of `0x3d3f80`'s vector, the data's pad binding: our key
//!   mappings are added after the compile) and look at its sequence state:
//!   `0x50c3c0` (`+0x41`, `+0x1c < 4`), `0x89f7a0` (`+0x1c` in 5..6: held),
//!   `0x18a7fc0` (three actions of the ped's control at `+0x2f28/+0x2f2c/
//!   +0x2f44`: `+0x1c` 5..7 or `+0x40`), `0x1736ef0` (`+0x48` when `+0x1c >
//!   3`), `0x12e17b0`/`0x199be80` (write into it). The probe logs that
//!   first binding's state next to the key binding's, so a run shows whether
//!   the key drives the action while [0] (the pad's) stays idle.
//!
//! What it does: in the mapper's tick (`crate::nativekbm::install_tick`,
//! before the title's update, the mapper lock taken), for each watched
//! action, reads the record and its bindings (every pointer checked with
//! `VirtualQuery`, through a small region cache) and logs a line when the
//! value, the flags or a binding's live/state/fired changes; plus a line
//! when the contexts on top of the slots (`0x41cb7a0`) change. Watched:
//! [`DEFAULT_ACTIONS`], the table's bindings on the pad buttons `PAD_RUP`,
//! `PAD_SELECT`, `PAD_L1`, `PAD_R2`, `PAD_L2` (the role actions without a
//! name too) and `LARP_ACTION_PROBE_ACTIONS=INPUT_X,0x1234ABCD,...`. Nothing
//! of the title's is written.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use crate::contextprobe::joaat;
use crate::inputnames::{action_by_hash, param_label};
use crate::memcheck::{read, readable};

const PREFERRED: usize = 0x1_4000_0000;

/// `0x501bdd0`: the record of `{id, user}` (`imul rcx, rcx, 0x160`).
const RECORD_OF: usize = 0x0501_bdd0;
const RECORD_OF_CODE: [u8; 0x2c] = [
    0x66, 0x45, 0x85, 0xc0, 0x48, 0x89, 0xc8, 0x0f, 0x95, 0xc1, 0x45, 0x84, 0xc9, 0x74, 0x1d, 0x41,
    0x38, 0xd1, 0x0f, 0x94, 0xc2, 0x84, 0xc9, 0x74, 0x17, 0x84, 0xd2, 0x74, 0x17, 0x41, 0x0f, 0xb7,
    0xc8, 0x48, 0x69, 0xc9, 0x60, 0x01, 0x00, 0x00, 0x48, 0x01, 0xc8, 0xc3,
];
/// `0x501bc70`: the value history at `+0xd0`.
const VALUES_OF: usize = 0x0501_bc70;
const VALUES_OF_CODE: [u8; 8] = [0x48, 0x8d, 0x81, 0xd0, 0x00, 0x00, 0x00, 0xc3];
/// `0x4db8680`: item `i` of 0x30 bytes (`lea rcx, [rcx + rcx*2]; shl rcx, 4`).
const ITEM_OF: usize = 0x04db_8680;
const ITEM_OF_CODE: [u8; 0x17] = [
    0x44, 0x39, 0xc1, 0x76, 0x12, 0x44, 0x89, 0xc1, 0x48, 0x89, 0xd0, 0x48, 0x8d, 0x0c, 0x49, 0x48,
    0xc1, 0xe1, 0x04, 0x48, 0x01, 0xc8, 0xc3,
];
/// `0x4db8640` reads the item's `+4` (`vmovss xmm1, [rax + 4]` at `+0x1b`).
const VALUE_GET: usize = 0x04db_8640;
const VALUE_GET_CODE: [u8; 0x20] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xcf, 0x44, 0x89, 0xc6, 0x41, 0x89, 0xd0, 0x8b,
    0x49, 0x04, 0x48, 0x8b, 0x57, 0x08, 0xe8, 0x25, 0x00, 0x00, 0x00, 0xc5, 0xfa, 0x10, 0x48, 0x04,
];
/// `0x5091ff0`: the source map's hash (murmur3 fmix32) and group size 0x790.
const SOURCE_FIND: usize = 0x0509_1ff0;
const SOURCE_FIND_CODE: [u8; 0x50] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x44, 0x8b,
    0x11, 0x45, 0x85, 0xd2, 0x0f, 0x84, 0x83, 0x02, 0x00, 0x00, 0x41, 0x8b, 0x30, 0x41, 0x8d, 0x5a,
    0xff, 0x89, 0xf0, 0xc1, 0xe8, 0x10, 0x31, 0xf0, 0x69, 0xc0, 0x6b, 0xca, 0xeb, 0x85, 0x41, 0x89,
    0xc1, 0x41, 0xc1, 0xe9, 0x0d, 0x41, 0x31, 0xc1, 0x41, 0x69, 0xc1, 0x35, 0xae, 0xb2, 0xc2, 0x41,
    0x89, 0xc1, 0x41, 0xc1, 0xe9, 0x10, 0x41, 0x31, 0xc1, 0x48, 0x8b, 0x41, 0x08, 0x45, 0x89, 0xcb,
];
/// A slot's top context (`rcx` = out, `edx` = user, `r8d` = slot), called
/// with the mapper lock (as `crate::promptprobe`).
const CONTEXT_TOP: usize = 0x041c_b7a0;
const CONTEXT_TOP_CODE: [u8; 0x20] = [
    0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x44, 0x89, 0xc3, 0x41, 0x89, 0xd0, 0x48, 0x89,
    0xce, 0x8b, 0x0d, 0x5d, 0xd0, 0x9a, 0x06, 0x8a, 0x15, 0x58, 0xeb, 0x9a, 0x06, 0x41, 0x89, 0xd9,
];
const CONTEXT_SLOTS: usize = 0x0ab7_8814;
/// The most slots read (the title makes ~40; its lists have room for 0x100).
const MOST_SLOTS: u32 = 0x100;

const ACTION_RECORDS: usize = 0x0ab7_7bd8;
const CURRENT_USER: usize = 0x0ab7_a315;
const SOURCE_MAP: usize = 0x0ab7_7e80;
const LAST_INPUT: usize = 0x0ab7_b114;

pub(crate) const RECORD_SIZE: usize = 0x160;
const RECORD_BINDINGS: usize = 0x04;
const RECORD_HASH: usize = 0x128;
pub(crate) const RECORD_FLAGS: usize = 0x158;
pub(crate) const RECORD_VALUES: usize = 0xd0;
const VALUE_ITEM_SIZE: usize = 0x30;
const BINDING_SIZE: usize = 0x50;
const GROUP_SIZE: usize = 0x790;
const ENTRY_SIZE: usize = 0x78;
/// Ids scanned for the watched hashes (the enum has 858 actions).
const MOST_IDS: usize = 1024;
const MOST_BINDINGS: u32 = 16;
const MOST_ITEMS: u32 = 8;
/// Lines per second at most (the rest counted, said in the summary).
const LINES_PER_SECOND: u32 = 200;
const SUMMARY_EVERY_US: u64 = 5_000_000;

/// Always watched: the cases measured in test runs (E, M, Space, Shift, the
/// mouse buttons, Tab and its wheel) and the actions on the same keys.
const DEFAULT_ACTIONS: &[&str] = &[
    "INPUT_ENTER",
    "INPUT_VEH_EXIT",
    "INPUT_CONTEXT_Y",
    "INPUT_DYNAMIC_SCENARIO",
    "INPUT_IGNITE",
    "INPUT_INTERACT_LOCKON_ROB",
    "INPUT_INTERACT_LOCKON_Y",
    "INPUT_LOOT",
    "INPUT_LOOT2",
    "INPUT_SHOP_BUY",
    "INPUT_MAP_POI",
    "INPUT_SURRENDER",
    "INPUT_REVIVE",
    "INPUT_MELEE_GRAPPLE",
    "INPUT_MELEE_GRAPPLE_ATTACK",
    "INPUT_FRONTEND_RB",
    "INPUT_MAP",
    "INPUT_REGULAR_RADAR",
    "INPUT_FRONTEND_SELECT",
    "INPUT_JUMP",
    "INPUT_SPRINT",
    "INPUT_ATTACK",
    "INPUT_ATTACK2",
    "INPUT_AIM",
    "INPUT_VEH_ATTACK",
    "INPUT_VEH_ATTACK2",
    "INPUT_VEH_CAR_ATTACK",
    "INPUT_VEH_PASSENGER_ATTACK",
    "INPUT_MELEE_ATTACK",
    "INPUT_MELEE_ATTACK_LIGHT",
    "INPUT_MELEE_ATTACK_HEAVY",
    "INPUT_INTERACT_LOCKON",
    "INPUT_OPEN_WHEEL_MENU",
    "INPUT_QUICK_EQUIP_ITEM",
    "INPUT_SELECT_ITEM_WHEEL",
    "INPUT_SELECT_NEXT_WHEEL",
    "INPUT_TOGGLE_HOLSTER",
    "INPUT_PICKUP",
    "INPUT_SELECT_WEAPON",
    "INPUT_SELECT_NEXT_WEAPON",
    "INPUT_SELECT_PREV_WEAPON",
    "INPUT_NEXT_WEAPON",
    "INPUT_PREV_WEAPON",
    "INPUT_WEAPON_WHEEL_LR",
    "INPUT_WEAPON_WHEEL_UD",
    "INPUT_WEAPON_WHEEL_NEXT",
    "INPUT_WEAPON_WHEEL_PREV",
    "INPUT_RADIAL_MENU_NAV_LR",
    "INPUT_RADIAL_MENU_NAV_UD",
    "INPUT_RADIAL_MENU_SLOT_NAV_NEXT",
    "INPUT_RADIAL_MENU_SLOT_NAV_PREV",
    "INPUT_RADIAL_MENU_SLOT_NAV_NEXT_ALTERNATE",
    "INPUT_RADIAL_MENU_SLOT_NAV_PREV_ALTERNATE",
    "INPUT_GAME_MENU_RIGHT_AXIS_Y",
    // The middle button: Focus, free look and two actions of the PC reference
    // layout share it; a run shows whether one press fires more than one.
    "INPUT_SPECIAL_ABILITY",
    "INPUT_PC_FREE_LOOK",
    "INPUT_EMOTES_MANAGE",
    "INPUT_QUICK_SELECT_INSPECT",
];
/// Watched by hash (from a round of key tests): the wheel's hold, the grapple's
/// strikes and the car theft's minigame axes, each to be measured.
const DEFAULT_HASHES: &[(u32, &str)] = &[
    (0xc294_bf44, "LB hold of the wheel/boot stash, 0x632DF0AF"),
    (0x16b3_b441, "Inventory of the boot menu, LB"),
    (0xb8cf_12de, "LB of the wheel, PRESSED-DOWN 350-DOWN 150"),
    (0x98f5_e04c, "INPUT_MELEE_GRAPPLE_ATTACK_LIGHT"),
    (0xe717_2434, "INPUT_MELEE_GRAPPLE_ATTACK_HEAVY"),
    (0x4d43_7b2c, "X of the grapple, NONZERO, no name"),
    (0x74db_afdd, "INPUT_MELEE_GRAPPLE_TURN"),
    (0xdc34_8a49, "INPUT_MELEE_GRAPPLE_RELEASE"),
    (0x8ca2_e22a, "car theft minigame X, 0xF4FDC93B"),
    (0x0d1c_ac3e, "RT of the door / throw prompt"),
    (0xf114_2fe4, "INPUT_DYNAMIC_REST_SCENARIO, B of the door prompt"),
    (0xf2bb_78bb, "Y of the loot prompt (Take / Loot)"),
    (0xbba2_a415, "car theft minigame Y, 0xF4FDC93B"),
];
/// Watched by their record's "on" bit only (`+0x158` bit 1, what `0x501bc50`
/// checks): whether the title turns the camera's look off while the weapon
/// wheel is open (the mouse look must then stop too).
const FLAGS_ONLY_ACTIONS: &[&str] = &["INPUT_LOOK_LR", "INPUT_LOOK_UD"];
/// The table's bindings in these contexts of the title are watched too
/// (own contexts, the title's control data): the interaction context the car
/// boot's menu draws its prompts in (`0x8EB0CFEB`: "Open" 0x47496305, then
/// 0xC231BB0F (Y), 0x28CA46BF (X), 0x16B3B441 (LB), measured in a test run) and
/// the weapon wheel's (`0x632DF0AF`, with its axes 0xC3F35F77/0xD234FBFA).
const WATCHED_CONTEXTS: &[u32] = &[0x8eb0_cfeb, 0x632d_f0af];
/// The table's bindings on this key are watched too (Tab: the wheel, the
/// pickup, the quick equip, the holster...).
const WATCHED_KEYS: &[u32] = &[0x09];
/// Lines per action per second at most (an axis on the mouse moves every frame).
const LINES_PER_ACTION_SECOND: u32 = 12;
/// The table's bindings on these pad buttons are watched too.
const WATCHED_PADS: &[&str] = &["PAD_RUP", "PAD_SELECT", "PAD_L1", "PAD_R2", "PAD_L2"];

static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("LARP_ACTION_PROBE").is_ok_and(|v| v.trim() == "1"));
static BASE: AtomicUsize = AtomicUsize::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// `LARP_ACTION_PROBE=1` and the probe is placed.
pub(crate) fn active() -> bool {
    *ON && BASE.load(Ordering::Acquire) != 0
}

fn now_us() -> u64 {
    static START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    START.elapsed().as_micros() as u64
}

// ---------------------------------------------------------------------------
// Reads (every pointer of the title's heap checked first).
// ---------------------------------------------------------------------------

fn image<T: Copy>(rva: usize) -> T {
    // SAFETY: an RVA inside the mapped image (checked against its size at install).
    unsafe { ((BASE.load(Ordering::Acquire) + rva) as *const T).read_unaligned() }
}

// ---------------------------------------------------------------------------
// What is watched.
// ---------------------------------------------------------------------------

struct Watched {
    hash: u32,
    name: String,
    /// Only its record's "on" bit is logged (the look axes move every frame).
    flags_only: bool,
}

fn watched() -> Vec<Watched> {
    let mut list: Vec<Watched> = Vec::new();
    let mut add = |hash: u32, name: String| {
        if !list.iter().any(|w| w.hash == hash) {
            list.push(Watched {
                hash,
                name,
                flags_only: false,
            });
        }
    };
    for name in DEFAULT_ACTIONS {
        add(joaat(name), (*name).to_owned());
    }
    for &(hash, why) in DEFAULT_HASHES {
        add(hash, format!("{hash:#010X} ({why})"));
    }
    // The stick minigames' axes that take the mouse (their amplitude).
    for (action, _, _) in crate::menumappings::mouse_axes() {
        let hash = action
            .strip_prefix("0x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| joaat(action));
        add(hash, (*action).to_owned());
    }
    // The aircraft's axes the native flight mouse drives (`LARP_NATIVE_FLIGHT_MOUSE`).
    for (action, _) in crate::menumappings::flight_mouse_axes() {
        add(joaat(action), (*action).to_owned());
    }
    for b in crate::keymap::bindings() {
        let pad = b.pad.split('/').next().unwrap_or("");
        if WATCHED_PADS.contains(&pad)
            || b.own_contexts.iter().any(|c| WATCHED_CONTEXTS.contains(c))
            || b.keys.iter().flatten().any(|k| WATCHED_KEYS.contains(k))
        {
            add(b.action_hash, b.action.clone());
        }
    }
    if let Ok(extra) = std::env::var("LARP_ACTION_PROBE_ACTIONS") {
        for item in extra.split([',', ';', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
            match item.strip_prefix("0x").or_else(|| item.strip_prefix("0X")) {
                Some(hex) => match u32::from_str_radix(hex, 16) {
                    Ok(h) => add(h, item.to_owned()),
                    Err(_) => tracing::warn!(item, "action probe: not a hash, skipped"),
                },
                None => add(joaat(item), item.to_owned()),
            }
        }
    }
    for name in FLAGS_ONLY_ACTIONS {
        if !list.iter().any(|w| w.hash == joaat(name)) {
            list.push(Watched {
                hash: joaat(name),
                name: (*name).to_owned(),
                flags_only: true,
            });
        }
    }
    list
}

fn action_label(hash: u32) -> String {
    action_by_hash(hash).map_or_else(|| format!("{hash:#010x}"), str::to_owned)
}

// ---------------------------------------------------------------------------
// One action's state.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
pub(crate) struct BindingNow {
    at: usize,
    pub(crate) params: Vec<u32>,
    pub(crate) live: u8,
    pub(crate) state: u32,
    pub(crate) fired: u8,
    /// The sources' values (the source records' last event), per param.
    /// Per param, the source record's last event: value, flags (3 = value,
    /// |4 pressed, |8 released) and its third word (`0xee90a0` hands it to
    /// the sequences as the source's state: `0xeeb2d0` fires on 5).
    source_values: Vec<Option<SourceEvent>>,
    /// Some source of it is owned by another binding (the action it is of).
    pub(crate) owned_by_other: Option<u16>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SourceEvent {
    value: f32,
    flags: u32,
    third: u32,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ActionNow {
    pub(crate) flags: u8,
    pub(crate) value: f32,
    other: f32,
    /// Item 0 of the value history, its 12 words as read (the words beside
    /// the value: what a reader could filter the value by).
    item: [u32; 12],
    pub(crate) bindings: Vec<BindingNow>,
}

impl ActionNow {
    fn same(&self, b: &Self) -> bool {
        let near = |x: f32, y: f32| (x - y).abs() < 0.02 || (x == 0.0) == (y == 0.0) && (x - y).abs() < 0.2;
        self.flags & 3 == b.flags & 3
            && near(self.value, b.value)
            && near(self.other, b.other)
            && self.bindings.len() == b.bindings.len()
            && self.bindings.iter().zip(&b.bindings).all(|(x, y)| {
                x.at == y.at
                    && x.params == y.params
                    && x.live == y.live
                    && x.state == y.state
                    && x.fired == y.fired
                    && x.owned_by_other == y.owned_by_other
                    && x.source_values.iter().zip(&y.source_values).all(|(a, b)| match (a, b) {
                        (Some(a), Some(b)) => (a.value != 0.0) == (b.value != 0.0) && a.flags == b.flags && a.third == b.third,
                        _ => a.is_none() == b.is_none(),
                    })
            })
    }
}

/// The source record of a parameter (entry start), read-only walk of the
/// title's map (`0x5091ff0` without its insert).
fn source_entry(param: u32) -> Option<usize> {
    let groups: u32 = image(SOURCE_MAP);
    let data: usize = image(SOURCE_MAP + 8);
    if groups == 0 || !groups.is_power_of_two() || groups > 0x1_0000 || data == 0 {
        return None;
    }
    let mut h = param;
    h = ((h >> 16) ^ h).wrapping_mul(0x85eb_ca6b);
    h = ((h >> 13) ^ h).wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    let tag = (h & 0x7f) as u8;
    let mut g = (h >> 7) & (groups - 1);
    for _ in 0..groups {
        let group = data + g as usize * GROUP_SIZE;
        let control: [u8; 16] = read(group)?;
        for (slot, &c) in control.iter().enumerate() {
            if c == tag {
                let entry = group + 0x10 + slot * ENTRY_SIZE;
                if read::<u32>(entry)? == param {
                    return Some(entry);
                }
            }
        }
        if control.iter().any(|&c| c == 0x80) {
            return None;
        }
        g = (g + 1) & (groups - 1);
    }
    None
}

fn binding_now(at: usize) -> Option<BindingNow> {
    if !readable(at, BINDING_SIZE) {
        return None;
    }
    let compiled: usize = read(at + 0x10)?;
    let mut params = Vec::new();
    if compiled != 0 {
        let count: u32 = read(compiled + 4)?;
        let items: usize = read(compiled + 8)?;
        let count = count.min(MOST_ITEMS) as usize;
        if count > 0 && readable(items, count * 12) {
            for i in 0..count {
                let param: u32 = read(items + i * 12)?;
                let param2: u32 = read(items + i * 12 + 4)?;
                params.push(param);
                if param2 != 0xf000 && param2 != 0 {
                    params.push(param2);
                }
            }
        }
    }
    let mut source_values = Vec::new();
    let mut owned_by_other = None;
    for &p in &params {
        match source_entry(p) {
            Some(e) => {
                source_values.push(match (read::<f32>(e + 0x3c), read::<u32>(e + 0x34), read::<u32>(e + 0x38)) {
                    (Some(value), Some(flags), Some(third)) => Some(SourceEvent { value, flags, third }),
                    _ => None,
                });
                let owner: usize = read(e + 0x28).unwrap_or(0);
                if owner != 0 && owner != at {
                    owned_by_other = read::<u16>(owner + 0x18).or(Some(0));
                }
            }
            None => source_values.push(None),
        }
    }
    Some(BindingNow {
        at,
        params,
        live: read(at + 0x41)?,
        state: read(at + 0x1c)?,
        fired: read(at + 0x40)?,
        source_values,
        owned_by_other,
    })
}

pub(crate) fn action_now(record: usize) -> Option<ActionNow> {
    if !readable(record, RECORD_SIZE) {
        return None;
    }
    let flags: u8 = read(record + RECORD_FLAGS)?;
    let count: u32 = read(record + RECORD_VALUES + 4)?;
    let items: usize = read(record + RECORD_VALUES + 8)?;
    let (value, other, item) = if count > 0 && readable(items, VALUE_ITEM_SIZE) {
        (read::<f32>(items + 4)?, read::<f32>(items + 0xc)?, read::<[u32; 12]>(items)?)
    } else {
        (0.0, 0.0, [0; 12])
    };
    let n: u32 = read(record + RECORD_BINDINGS)?;
    let list: usize = read(record + RECORD_BINDINGS + 4)?;
    let n = n.min(MOST_BINDINGS) as usize;
    let mut bindings = Vec::new();
    if n > 0 && readable(list, n * 8) {
        for i in 0..n {
            let b: usize = read(list + i * 8)?;
            if let Some(now) = binding_now(b) {
                bindings.push(now);
            }
        }
    }
    Some(ActionNow { flags, value, other, item, bindings })
}

// ---------------------------------------------------------------------------
// The ids of the watched hashes (scanned once per records array).
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct IdMap {
    records: usize,
    /// hash -> id
    by_hash: HashMap<u32, u16>,
    /// id -> hash (every id read, for the owners' names)
    pub(crate) hash_of: HashMap<u16, u32>,
}

fn scan_ids(records: usize, wanted: &[Watched]) -> IdMap {
    let mut map = IdMap {
        records,
        ..IdMap::default()
    };
    for id in 1..MOST_IDS {
        let rec = records + id * RECORD_SIZE;
        let Some(hash) = read::<u32>(rec + RECORD_HASH) else {
            break;
        };
        let n: u32 = read(rec + RECORD_BINDINGS).unwrap_or(u32::MAX);
        if hash == 0 || n > 64 {
            continue;
        }
        map.hash_of.insert(id as u16, hash);
        if wanted.iter().any(|w| w.hash == hash) {
            map.by_hash.entry(hash).or_insert(id as u16);
        }
    }
    map
}

struct State {
    watched: Vec<Watched>,
    ids: IdMap,
    last: HashMap<u32, ActionNow>,
    flags_only: HashMap<u32, bool>,
    /// Idle actions going off/on with a context, not logged one by one.
    quiet_changes: u64,
    contexts: Vec<u32>,
    second: u64,
    lines_this_second: u32,
    /// Lines per action this second.
    action_lines: HashMap<u32, u32>,
    next_summary_us: u64,
    ticks: u64,
    logged_missing: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        watched: watched(),
        ids: IdMap::default(),
        last: HashMap::new(),
        flags_only: HashMap::new(),
        quiet_changes: 0,
        contexts: Vec::new(),
        second: 0,
        lines_this_second: 0,
        action_lines: HashMap::new(),
        next_summary_us: 0,
        ticks: 0,
        logged_missing: false,
    })
});

fn may_log(state: &mut State) -> bool {
    let s = now_us() / 1_000_000;
    if state.second != s {
        state.second = s;
        state.lines_this_second = 0;
        state.action_lines.clear();
    }
    if state.lines_this_second >= LINES_PER_SECOND {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    state.lines_this_second += 1;
    LINES.fetch_add(1, Ordering::Relaxed);
    true
}

/// [`may_log`] for one action's line, with its own cap per second.
fn may_log_action(state: &mut State, hash: u32) -> bool {
    let s = now_us() / 1_000_000;
    if state.second != s {
        state.second = s;
        state.lines_this_second = 0;
        state.action_lines.clear();
    }
    let n = state.action_lines.entry(hash).or_default();
    if *n >= LINES_PER_ACTION_SECOND {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    *n += 1;
    may_log(state)
}

fn params_label(params: &[u32]) -> String {
    if params.is_empty() {
        return "none".to_owned();
    }
    params.iter().map(|&p| param_label(p)).collect::<Vec<_>>().join("+")
}

pub(crate) fn binding_line(i: usize, b: &BindingNow, ids: &IdMap) -> String {
    let values: Vec<String> = b
        .params
        .iter()
        .zip(&b.source_values)
        .map(|(&p, v)| match v {
            Some(v) => format!("{}={:.2}/fl{}/st{}", param_label(p), v.value, v.flags, v.third),
            None => format!("{}=no-record", param_label(p)),
        })
        .collect();
    let owner = b.owned_by_other.map_or_else(String::new, |id| {
        format!(
            " source owned by {}",
            ids.hash_of.get(&id).map_or_else(|| format!("id {id}"), |&h| action_label(h))
        )
    });
    format!(
        "[{i}] {}{} live={} state={} fired={} src {}{owner}",
        params_label(&b.params),
        if i == 0 { " (first: what 0x50c420 gives)" } else { "" },
        b.live,
        b.state,
        b.fired,
        values.join(",")
    )
}

/// The mapper tick (`crate::nativekbm`), before the title's update.
pub(crate) fn tick() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let frame = larp_gpu::frame::current();
    crate::nativekbm::with_mapper_lock(|| {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.ticks += 1;
        let records: usize = image(ACTION_RECORDS);
        if records == 0 {
            return;
        }
        if state.ids.records != records {
            let ids = scan_ids(records, &state.watched);
            tracing::info!(
                records = format_args!("{records:#x}"),
                watched = state.watched.len(),
                found = ids.by_hash.len(),
                ids_read = ids.hash_of.len(),
                "action probe: action records found (ids of the watched actions by the hash at +0x128)"
            );
            state.ids = ids;
            state.last.clear();
            state.flags_only.clear();
            state.logged_missing = false;
        }
        if !state.logged_missing {
            state.logged_missing = true;
            let missing: Vec<&str> = state
                .watched
                .iter()
                .filter(|w| !state.ids.by_hash.contains_key(&w.hash))
                .map(|w| w.name.as_str())
                .collect();
            if !missing.is_empty() {
                tracing::info!(missing = %missing.join(","), "action probe: watched names without an action record (not an action of the title)");
            }
        }

        // The contexts on top of the slots.
        let user: u8 = image(CURRENT_USER);
        let tops = context_tops();
        if tops != state.contexts {
            state.contexts = tops.clone();
            if may_log(&mut state) {
                tracing::info!(
                    frame,
                    tops = %tops.iter().enumerate().filter(|&(_, &h)| h != 0).map(|(i, &h)| format!("slot{i}={}", crate::contextprobe::context_label(h))).collect::<Vec<_>>().join(" "),
                    slots = tops.len(),
                    "action probe: contexts on top of the slots changed"
                );
            }
        }

        let last_input: u32 = image(LAST_INPUT);
        let watched: Vec<(u32, String, u16, bool)> = state
            .watched
            .iter()
            .filter_map(|w| state.ids.by_hash.get(&w.hash).map(|&id| (w.hash, w.name.clone(), id, w.flags_only)))
            .collect();
        for (hash, name, id, flags_only) in watched {
            let record = records + usize::from(id) * RECORD_SIZE;
            if flags_only {
                let Some(flags) = read::<u8>(record + RECORD_FLAGS) else {
                    continue;
                };
                let on = flags & 2 != 0;
                let before = state.flags_only.insert(hash, on);
                if before != Some(on) && may_log(&mut state) {
                    tracing::info!(
                        frame,
                        action = %name,
                        id,
                        record_on = on,
                        flags = format_args!("{flags:#04x}"),
                        "action probe: an action's record turned on/off (+0x158 bit 1; the look axes are watched by this bit only)"
                    );
                }
                continue;
            }
            let Some(now) = action_now(record) else {
                continue;
            };
            let changed = state.last.get(&hash).map_or(true, |old| !old.same(&now));
            if !changed {
                continue;
            }
            let before = state.last.insert(hash, now.clone());
            let was_on = before.as_ref().is_some_and(|b| b.value != 0.0);
            if before.is_none() && now.value == 0.0 && now.bindings.iter().all(|b| b.state <= 2 && b.fired == 0) {
                // The first read of an idle action: no line.
                continue;
            }
            // Idle bindings going off/on with their context (state 0/4, no
            // value, nothing fired, every source at 0): counted, not logged.
            let zero = |v: &Option<SourceEvent>| v.map_or(true, |e| e.value == 0.0);
            let quiet = |a: &ActionNow| {
                a.value == 0.0
                    && a.bindings.iter().all(|b| {
                        b.fired == 0 && matches!(b.state, 0..=2 | 4 | 8) && b.source_values.iter().all(zero)
                    })
            };
            if quiet(&now) && before.as_ref().map_or(true, |b| quiet(b)) {
                state.quiet_changes += 1;
                continue;
            }
            if !may_log_action(&mut state, hash) {
                continue;
            }
            let pressed = now.value != 0.0;
            let lines: Vec<String> = now.bindings.iter().enumerate().map(|(i, b)| binding_line(i, b, &state.ids)).collect();
            let driving: Vec<String> = now
                .bindings
                .iter()
                .enumerate()
                .filter(|(_, b)| b.source_values.iter().any(|v| v.is_some_and(|v| v.value != 0.0)))
                .map(|(i, b)| format!("[{i}] {}", params_label(&b.params)))
                .collect();
            let value_from = if driving.is_empty() {
                "no source of a binding is non-zero".to_owned()
            } else {
                driving.join(" ")
            };
            tracing::info!(
                frame,
                action = %name,
                id,
                user,
                value = format_args!("{:.3}", now.value),
                other = format_args!("{:.3}", now.other),
                pressed,
                just_pressed = pressed && !was_on,
                just_released = !pressed && was_on,
                record_on = now.flags & 2 != 0,
                nonzero_flag = now.flags & 1 != 0,
                flags = format_args!("{:#04x}", now.flags),
                value_from = %value_from,
                item0 = %now.item.iter().map(|w| format!("{w:08x}")).collect::<Vec<_>>().join(" "),
                device_in_use = format_args!("{last_input:#010x}"),
                bindings = %lines.join(" | "),
                "action probe: an action changed (value = item 0 +4 of the record's +0xd0, what 0x4db8640 reads; other = +0xc, 0x501bd10)"
            );
        }

        let now_us = now_us();
        if now_us >= state.next_summary_us {
            state.next_summary_us = now_us + SUMMARY_EVERY_US;
            tracing::info!(
                frame,
                ticks = state.ticks,
                lines = LINES.load(Ordering::Relaxed),
                dropped = DROPPED.load(Ordering::Relaxed),
                idle_on_off = state.quiet_changes,
                watched = state.watched.len(),
                found = state.ids.by_hash.len(),
                "action probe: summary"
            );
        }
    });
}

type ContextTopFn = unsafe extern "C" fn(*mut u32, u32, u32);

// ---------------------------------------------------------------------------
// The same reads for `crate::keyautotest` (the probe placed: `active()`).
// ---------------------------------------------------------------------------

/// The contexts on top of the mapper's slots (`0x41cb7a0` per slot). Call
/// with the mapper lock held (`crate::nativekbm::with_mapper_lock`).
pub(crate) fn context_tops() -> Vec<u32> {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return Vec::new();
    }
    let user: u8 = image(CURRENT_USER);
    // Every slot the title made (measured: the menus sit in slots 16 and up).
    let slots = image::<u32>(CONTEXT_SLOTS).min(MOST_SLOTS);
    // SAFETY: the title's function (bytes compared at install), its lock held.
    let top = unsafe { std::mem::transmute::<usize, ContextTopFn>(base + CONTEXT_TOP) };
    let mut tops = Vec::new();
    for slot in 0..slots {
        let mut out = 0u32;
        // SAFETY: as above; a slot the title made.
        unsafe { top(&mut out, u32::from(user), slot) };
        tops.push(out);
    }
    tops
}

/// The action records' array (`[0xab77bd8]`, 0 before the title makes it).
pub(crate) fn records_base() -> usize {
    if BASE.load(Ordering::Acquire) == 0 { 0 } else { image(ACTION_RECORDS) }
}

/// Every id of the records array with its hash (`+0x128`), read as the
/// probe's own scan does.
pub(crate) fn all_ids(records: usize) -> IdMap {
    scan_ids(records, &[])
}

// ---------------------------------------------------------------------------
// Install.
// ---------------------------------------------------------------------------

fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

fn bytes_match(base: usize, rva: usize, expected: &[u8]) -> bool {
    if rva.saturating_add(expected.len()) > image_size(base) {
        return false;
    }
    // SAFETY: inside the mapped image, whose headers gave its size.
    unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) == expected }
}

/// Places the probe when `LARP_ACTION_PROBE=1` and the code it relies on is
/// build 1.0.2.1's.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !*ON {
        return;
    }
    let checks: [(&str, usize, &[u8]); 6] = [
        ("501bdd0 (an action's record)", RECORD_OF, &RECORD_OF_CODE),
        ("501bc70 (its values at +0xd0)", VALUES_OF, &VALUES_OF_CODE),
        ("4db8680 (value item of 0x30)", ITEM_OF, &ITEM_OF_CODE),
        ("4db8640 (value at +4)", VALUE_GET, &VALUE_GET_CODE),
        ("5091ff0 (source map)", SOURCE_FIND, &SOURCE_FIND_CODE),
        ("41cb7a0 (a slot's top context)", CONTEXT_TOP, &CONTEXT_TOP_CODE),
    ];
    if let Some(&(what, rva, _)) = checks.iter().find(|&&(_, rva, code)| !bytes_match(base, rva, code)) {
        tracing::warn!(
            at = format_args!("{:#x}", PREFERRED + rva),
            function = what,
            "action probe: not build 1.0.2.1's code: no probe (LARP_ACTION_PROBE ignored)"
        );
        return;
    }
    let size = image_size(base);
    if [ACTION_RECORDS + 8, CURRENT_USER + 1, SOURCE_MAP + 0x10, LAST_INPUT + 4, CONTEXT_SLOTS + 4]
        .iter()
        .any(|&end| end > size)
    {
        tracing::warn!("action probe: the image is too small for build 1.0.2.1: no probe");
        return;
    }
    // SAFETY: the caller's promise.
    if !unsafe { crate::nativekbm::install_tick(base) } {
        tracing::warn!("action probe: no tick in the mapper's update: no probe");
        return;
    }
    BASE.store(base, Ordering::Release);
    tracing::info!(
        watched = STATE.lock().unwrap_or_else(|e| e.into_inner()).watched.len(),
        "action probe: placed (LARP_ACTION_PROBE=1): a line per watched action when its value, flags or a binding's live/state/fired changes"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_actions_hash_as_the_data() {
        assert_eq!(joaat("INPUT_ENTER"), 0xcefd_9220);
        assert_eq!(joaat("INPUT_MAP"), 0xe31c_6a41);
    }

    #[test]
    fn same_ignores_small_value_noise() {
        let a = ActionNow { flags: 2, value: 0.5, other: 0.0, item: [0; 12], bindings: Vec::new() };
        let b = ActionNow { flags: 2, value: 0.51, other: 0.0, item: [0; 12], bindings: Vec::new() };
        let c = ActionNow { flags: 3, value: 0.0, other: 0.0, item: [0; 12], bindings: Vec::new() };
        assert!(a.same(&b));
        assert!(!a.same(&c));
    }
}
