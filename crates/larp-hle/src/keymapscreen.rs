//! The keyboard in the title's own settings screen (study
//! the study notes, stages K3 and K4; build 1.0.2.1, RVAs from
//! the preferred base `0x140000000`). Off by default:
//! `LARP_KEYMAP_SCREEN=log` (the hooks log, nothing changes) or
//! `LARP_KEYMAP_SCREEN=1`. No screen of ours: the cells, the tab, its
//! sections and its rows are the title's objects, made by the title's own
//! functions; only their texts are ours.
//!
//! Read from the 1.0.2.1 binary for this module:
//! - K3, the Controls tab's 18 cells. `0x2390070(model, context entry, PAD_*,
//!   &cell)` fills one cell: the label of the pad source in the layout's
//!   context (`inputs`, then `holdInputs`), through `0x2390250` (label ->
//!   text hash), into a list `{capacity 5, count, {u32 text, u8 hold} x 5}`
//!   given to `0x238faa0(cell, &list)`, which copies it into the cell (`+0`
//!   capacity, `+4` count, `+8` entries), resets the alternation (`+0x34`,
//!   `+0x38`), sets `IsHoldInput` (`+0x39`) and `CurrentAction` (`+0x30`,
//!   published to the binding manager `[0x9e24da8]`). Both fills call it:
//!   `0x238fd00` (the model's rebuild) and `0x23accd0` (the focused preview
//!   row, event `0xC1008322`); the 3-second tap/hold alternation
//!   `0x238fbc0` takes the next entry of the cell.
//! - K4, a tab. `0x23a5490` (screen open) calls `0x23a5590(provider)` once
//!   (`0x23a551c`), which registers the tabs with `0x23a5790(provider, &id,
//!   name, text, style)`. `0x239d470(list = provider + 0x1008, &tab)` builds
//!   a tab's list: the walk of the settings tree, then, for Controls and
//!   Account only, rows made in code: `0x239e120(list, &{text, order})`
//!   finds or adds a section (`list + 0x218` capacity, `+0x21c` count,
//!   `+0x220` sections of 0x20 bytes `{capacity, count, rows*, text,
//!   order}`), `0x239e1f0(section, text, context, selected)` takes a row
//!   from the rows' pool `[0x75277b8]` (empty when its free head is
//!   `0x1fffe`: `int3`), builds a preview row (`0x239fbf0`: type
//!   `RadioToggle` `0x99337444`, `+0x48` kind 1, `+0x4c` context), calls
//!   its vtable `+0x38` and `+0x40` and appends it; `0x239c710(section)`
//!   counts the visible rows. The list ends with `0x230f020(list, rows - 1
//!   (+1 below 2))` (`0x239dc4f`) and `0x5a0eca0(list + 0x228, rows made in
//!   code, 0)` (`0x239dc63`).
//! - `0x239fb60(row, label, description)` builds a `GeneralInfo` row
//!   (`0x19dc391b`, the prefab `settings_list_item_value`, vtable
//!   `0x61c5fb0`): the title makes this class in code itself (`0x239f930`,
//!   and `0x239e2f0` before it turns it into a button). Label `+0x1c`,
//!   description `+0x20`, info box `+0x24`, type `+0x34`, visibility
//!   `+0x38`. `+0x48`/`+0x4c` are only read by `0x23acd20` (kind 1 =
//!   preview row): our rows write a kind of ours there.
//! - The focused row: `provider + 0x1b70` (index), `0x239c580(list, index,
//!   &row, ..)` gives the row (`0x23acd20`, `0x23a70b0`). The screen's update
//!   `0x2350ff0(screen)` runs every frame while the settings are open
//!   (`provider` = `screen + 0x80`); `0x239d1b0(provider)` rebuilds the
//!   current tab (what the title does on a tab change).
//! - Texts: `0x37580d0(&db, key, raw, &found)` is the text databases'
//!   lookup; its two callers `0xc3f5fb` (text objects) and `0x375d28c`.
//!   Entries are 16 bytes `{vtable, char*}` (class learnt from a found
//!   entry, as another module does).
//! - The pad picture `IMG_Gamepad` is `TiledTextureId` `CONTROLLER` of the
//!   prefab `info_box_controller` (`ui_content.rpf` entry `000773`): texture
//!   #0 of `data\ttdb\ui\platform.ttpf` (BC7 1024x512; found by the K3b
//!   agent). No keyboard picture is in the Xbox build
//!   (no `TiledTextureId` of a keyboard in the 1,166 prefabs, no keyboard
//!   movie, `input_icons.gfx` has the 38 pad pictures only): replacing the
//!   picture needs a texture replacement in `larp-gpu` (pending, K3b).
//!
//! What this module does:
//! - K3 (`LARP_KEYMAP_SCREEN=1`, `LARP_KEYMAP_CELLS=0` leaves it out; only
//!   while keyboard+mouse is on, `LARP_CONTROLS` not `pad`): a detour on
//!   `0x2390070`; after the title's fill, each entry of the cell gets a text
//!   key of ours whose text is "<keys> — <the title's own text of the
//!   entry>" (its `SETTINGS_CONTROLS_*` text, looked up, so translated), and
//!   the list is given again to the title's `0x238faa0`. The keys: with the
//!   native keymap live (`crate::keymap`, steps N3/N5) the entry's action's
//!   keys, else the keys of the bindings on that pad button in the preview
//!   context's group; without it the keys the virtual pad binds to that
//!   button (`controls.ini`): what really does it.
//! - K4 (`LARP_KEYMAP_TAB=0` leaves it out): a tab "Keyboard mapping"
//!   registered last by the title's `0x23a5790` (call site `0x23a551c`);
//!   its list (call sites `0x239dc4f`/`0x239dc63`) gets one section per
//!   group of `crate::keymap` (on foot, vehicle, interaction, parachute,
//!   menus...) and one `GeneralInfo` row per named binding, plus a
//!   "restore defaults" row, made by the title's functions above. The row's
//!   label says the action and its two keys; its description the details.
//!   The frame hook (`0x2350ff0`) follows the focused row;
//!   `crate::modules::gameinput` hands each input poll to [`poll`]: Enter
//!   (Shift+Enter: key 2) on a row = "press a key" (the row says so; every
//!   key is kept from the title until it is let go), Esc cancels (the key
//!   of `INPUT_FRONTEND_KEYMAPPING_CANCEL`), a key on a binding that is on
//!   at the same time (`crate::keymap::conflicts`) asks again on the row
//!   (Enter keeps the new key and takes it from the other binding), Delete
//!   (Shift+Delete) clears a key, the last row restores the defaults (Enter
//!   twice). Changes go through `crate::keymap::set_key`/`reset_all`, then
//!   `apply` (the mapper compiles again) and, 1.5 s after the last change,
//!   `save` (`keymappings.xml`, the PC reference's `KeyMappings` layout, only the
//!   differences). After each change the current tab is rebuilt by the
//!   title's `0x239d1b0` (`LARP_KEYMAP_SCREEN_REFRESH=live`: only the texts
//!   change).
//! - "Press a key" also takes the mouse's buttons (left, right, middle, 4,
//!   5) and wheel notches, as the PC reference.
//! - The title's own "restore defaults" (the screen's hotkey, its warning
//!   screen, yes): `StateRestoreDefaultSettings`'s enter `0x27db550` restores
//!   the page's bindings while the tab is shown, then takes the flow's link.
//! - The title's own messages of the `SETTINGS` input context:
//!   `CustomizeInputs`/`DeleteInputMapping`/`CancelInputMapping` (vtables
//!   `0x6199220`/`0x61992c0`/`0x6199310`), seen at the hotkey behaviours'
//!   handler `0x2331730`, start, clear and cancel like the keys of
//!   `INPUT_FRONTEND_ACCEPT`/`_DELETE`/`_KEYMAPPING_CANCEL` (the native table).
//! - A conflict asks on the title's warning screen of its restore flow,
//!   opened by the screen's `restoreDefaultsHotkey`'s own activation
//!   (`0x2329e60`), its title/body keys saying ours while it asks; yes
//!   arrives at `StateRestoreDefaultSettings`'s enter. If it cannot open, the
//!   question goes on the row. [`capturing`] says when the page takes keys.
//! - Every read of the title's memory goes through `crate::memcheck`.
//! - The page (as the PC reference: its Controls list's `keyMapping` item, a
//!   `kSettingDisplay_Button` whose `transition` `to_input_mappings` opens
//!   `input_mappings_flow`): a native `Button` row ("Mouse e teclado")
//!   (the title's `0x239fa00`, prefab `settings_list_item_value_link`) at
//!   the end of the Controls tab's tree section, above "PRÉVIA" (made at
//!   `0x239d6f7`), its `Transition` our link. Its activation's `FlowOp`
//!   sends the link at `0x230bbba`: we take it and the screen's next update
//!   rebuilds the tab by the title's `0x239d1b0`, whose list build
//!   (`0x239d3de`) takes our id while the page is open: the list is the
//!   page's sections (subheaders: the title's own texts of its preview
//!   contexts where they match, the PC reference's 13 `MappingScreensSections`'
//!   order) and rows. The screen's `back` link on the page goes back to the
//!   Controls tab. Each row: action | key 1 | key 2 by the label's rich text
//!   (`TEXTFORMAT TABSTOPS`, `LARP_KEYMAP_COLS`), names from
//!   `pagina_teclas.tsv` (the title's `SETTINGS_CONTROLS_*`, the PC reference's `KMS_*`,
//!   ours).
//! - The separate tab goes right after `inputs` ("CONTROLE"): a rotation of the
//!   provider's tab vector after the title's registrations; its text is in
//!   the title's language (read from its own `Display` tab text).
//! - K3 with the keyboard (as the PC reference's prompts): each cell shows the main
//!   key of the action the title labels there, as that key's own icon (the
//!   input icons' draw `0x2a52d80` gets a copy of the list with
//!   `Main_Button_<0x100 + VK>` in place of the cell's pad icon) beside the
//!   title's text; without a key icon, "<short key> — <text>" and no pad
//!   icon. Key names by the keyboard layout (`GetKeyNameTextW`).
//! - The settings rows' pool `[0x75277b8]` is made (`0x5b03840`, at start)
//!   with room for every binding: the game config's size (80/96/128) asked
//!   at `0x5b03878` is raised to 640 while the tab is on.
//!
//! Hook patterns as `crate::menumappings` (code bytes of build 1.0.2.1
//! compared before anything is written or called, the `gs:[0x58]` reads the
//! loader rewrites left out; another build gets no hook and a warning).
//! Install after another module: it compares the bytes of
//! `0xc3f5f0`, which this module patches, and detours `0x23a5590`,
//! `0x23a5790` and `0x37580d0`, which this module calls (their bytes after
//! the detour's jump are compared). GPL-3.0, like the other input modules.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::contextprobe::joaat;
use crate::inputnames::param_name;

const PREFERRED: usize = 0x1_4000_0000;

// ---------------------------------------------------------------------------
// The title's functions and their code in build 1.0.2.1.
// ---------------------------------------------------------------------------

/// `0x2390070(model, context entry, PAD_*, &cell)`: fills one cell (detoured).
const FILL_CELL: usize = 0x0239_0070;
const FILL_CELL_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x58];
const FILL_CELL_CODE: [u8; 0x20] = [
    0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x58, 0x48, 0xc7, 0x44, 0x24, 0x28, 0x05, 0x00, 0x00,
    0x00, 0x4c, 0x89, 0xce, 0x44, 0x8b, 0x0a, 0x45, 0x85, 0xc9, 0x0f, 0x84, 0xd2, 0x00, 0x00, 0x00,
];
/// `0x238faa0(cell, &list)`: copies the entries and publishes `CurrentAction`.
const SET_CELL: usize = 0x0238_faa0;
const SET_CELL_CODE: [u8; 0x10] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x39, 0xca, 0x74, 0x2c, 0xc7, 0x46,
];

/// `0x37580d0`: the text lookup (maybe detoured by another module:
/// compared from byte 6, after its jump).
const TEXT_LOOKUP: usize = 0x0375_80d0;
const TEXT_LOOKUP_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x78,
    0xc5, 0xf9, 0x7f, 0x74, 0x24, 0x60, 0x4c, 0x89, 0xce, 0x44, 0x89, 0xc5, 0x89, 0xd3, 0x48, 0x89,
];
/// Its two calls.
const TEXT_SITE_A: usize = 0x00c3_f5fb;
const TEXT_SITE_A_CODE: [u8; 5] = [0xe8, 0xd0, 0x8a, 0xb1, 0x02];
const TEXT_SITE_B: usize = 0x0375_d28c;
const TEXT_SITE_B_CODE: [u8; 5] = [0xe8, 0x3f, 0xae, 0xff, 0xff];
/// A key every language's `Settings` database has (`Display`): its entry
/// gives the class of the title's text entries.
const PROBE_TEXT_KEY: u32 = 0xc399_a717;

/// `0x23a5590(provider)`: registers the tabs (maybe detoured), and its call.
const REGISTER_ALL: usize = 0x023a_5590;
const REGISTER_ALL_CODE: [u8; 0x20] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x58, 0x48, 0x89, 0xce, 0x48, 0x81, 0xc1, 0xd8, 0x0e, 0x00, 0x00,
    0xe8, 0x1b, 0x4a, 0x5f, 0x03, 0xe8, 0x96, 0x24, 0x3e, 0xfe, 0x48, 0x8d, 0x54, 0x24, 0x54, 0x4c,
];
const REGISTER_SITE: usize = 0x023a_551c;
const REGISTER_SITE_CODE: [u8; 5] = [0xe8, 0x6f, 0x00, 0x00, 0x00];
/// `0x23a5790(provider, &id, name, text, style)`: registers one tab (maybe detoured).
const REGISTER_ONE: usize = 0x023a_5790;
const REGISTER_ONE_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8b,
    0x81, 0xd8, 0x0e, 0x00, 0x00, 0x44, 0x8b, 0xa4, 0x24, 0xa0, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xb9,
];
/// Detours of other modules put a 5-byte jump and traps over this many
/// bytes of these functions: compared from here on.
const DETOURED_FROM: usize = 6;

/// The end of `0x239d470`: `0x230f020(list, count)` and
/// `0x5a0eca0(list + 0x228, rows made in code, 0)`.
const COUNT_SITE: usize = 0x0239_dc4f;
const COUNT_SITE_CODE: [u8; 5] = [0xe8, 0xcc, 0x13, 0xf7, 0xff];
const SET_COUNT: usize = 0x0230_f020;
const SET_COUNT_CODE: [u8; 0x10] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x89, 0xd6, 0x48, 0x89, 0xcf, 0xe8, 0x4f, 0xaa, 0x89,
];
const SYNTH_SITE: usize = 0x0239_dc63;
const SYNTH_SITE_CODE: [u8; 5] = [0xe8, 0x38, 0x10, 0x67, 0x03];
const SET_SYNTH: usize = 0x05a0_eca0;
const SET_SYNTH_CODE: [u8; 5] = [0xe9, 0x0b, 0x00, 0x00, 0x00];

/// The list's rows made in code.
const ADD_SECTION: usize = 0x0239_e120;
const ADD_SECTION_CODE: [u8; 0x10] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x85, 0xd2, 0x74, 0x0b, 0x48, 0x89, 0xd0, 0x8b,
];
const ADD_PREVIEW_ROW: usize = 0x0239_e1f0;
const ADD_PREVIEW_ROW_CODE: [u8; 0x20] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x0d,
    0xb4, 0x95, 0x18, 0x05, 0x49, 0xbb, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8b,
];
const GENERAL_INFO: usize = 0x0239_fb60;
const GENERAL_INFO_CODE: [u8; 0x10] = [
    0x56, 0x48, 0x83, 0xec, 0x30, 0x45, 0x89, 0xc1, 0x41, 0x89, 0xd0, 0xba, 0x1b, 0x39, 0xdc, 0x19,
];
const COUNT_VISIBLE: usize = 0x0239_c710;
const COUNT_VISIBLE_CODE: [u8; 0x10] = [
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x59, 0x04, 0x48, 0x89,
];
const ROW_AT: usize = 0x0239_c580;
const ROW_AT_CODE: [u8; 0x10] = [
    0x56, 0x57, 0x48, 0x81, 0xec, 0x98, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x84, 0x24, 0xd0, 0x00, 0x00,
];
const BUILD_TAB: usize = 0x0239_d1b0;
const BUILD_TAB_CODE: [u8; 0x10] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x08,
];
/// `0x239d470(list, &tab)` (maybe detoured by another module: compared
/// from byte 6) and its call in the tab rebuild `0x239d1b0` (`0x239d3de`):
/// with the page open the Controls tab's list is built with our id.
const LIST_BUILD: usize = 0x0239_d470;
const LIST_BUILD_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xb8,
    0x01, 0x00, 0x00, 0x44, 0x8b, 0xa1, 0x1c, 0x02, 0x00, 0x00, 0x48, 0x89, 0xd3, 0x48, 0x89, 0xce,
];
const TAB_BUILD_SITE: usize = 0x0239_d3de;
const TAB_BUILD_SITE_CODE: [u8; 5] = [0xe8, 0x8d, 0x00, 0x00, 0x00];

/// The settings list's `Button` row (type `0xb45c2d5a` = joaat("Button"), the
/// prefab `settings_list_item_value_link`, whose `selectableFlowControl` takes
/// its `FlowOp.Link` from the row's `Transition`): `0x239fa00(row)` builds it
/// (the title's "Conta da Rockstar Games" row, `0x239f9c0` in `0x239d470`'s
/// Account branch, before its own subclass), vtable `0x61c5da0`, the link at
/// `+0x48` (`joaat("rsg_account_link")` there, a key of `settings_flow`'s
/// `SettingsScene` link map).
const BUTTON_CTOR: usize = 0x0239_fa00;
const BUTTON_CTOR_CODE: [u8; 0x20] = [
    0x56, 0x48, 0x83, 0xec, 0x60, 0xb0, 0x01, 0x48, 0x8d, 0x54, 0x24, 0x5c, 0x41, 0xb8, 0xf6, 0x87,
    0xbb, 0xac, 0x45, 0x31, 0xc9, 0x48, 0x89, 0xce, 0xc7, 0x44, 0x24, 0x48, 0x11, 0xc2, 0x25, 0x2c,
];
const BUTTON_VTABLE: usize = 0x061c_5da0;
const TYPE_BUTTON: u32 = 0xb45c_2d5a;
const BUTTON_TRANSITION: usize = 0x48;
/// A row's label, description and info box (`0x239ef50`, the rows' base).
const ROW_LABEL: usize = 0x1c;
const ROW_DESCRIPTION: usize = 0x20;
/// The right panel of our rows: none (`0`, what the title's `Button`
/// constructor `0x239fa00` gives): the panel shows the row's title and
/// description only. The `GeneralInfo` rows' own `info_box_info_callout`
/// (`0xc958c72f`, `0x239fb60`) waits for a picture: an empty black box in
///.
const INFO_BOX_NONE: u32 = 0;
/// The row's lock (`0x239ee60`): `+0x38` = 1 (locked, `Enabled` = `+0x38 !=
/// 1` published by `0x239eec0`, the prefab's lock icon and a grey "select")
/// when the user check `[0xaad3ce0]->vt+0xf8(+0x42)` equals `+0x43` and the
/// check of `+0x40` differs from `+0x41`. `0x239fa00` gives the Account
/// row's checks (`0x1f`, 1, `0x22`, 1): locked in (its select
/// activations returned 0 in the trace). The `GeneralInfo` and preview rows
/// (`0x239e760`) have 0, 0, 0, 0: never locked.
const ROW_LOCK_CHECKS: usize = 0x40;
/// The button's label: the title's own "Mouse e teclado" (`Settings`
/// database, every language; `0x88c15863`), one line wide; ours if absent.
const BUTTON_TITLE_TEXT: u32 = 0x88c1_5863;
/// Our button's link: no flow of the title has it; [`link_site`] takes it.
const PAGE_LINK: u32 = joaat("larp_to_keymapping");
/// The screen's `back` link (`back` hotkey, `FlowOp.Link`).
const BACK_LINK: u32 = 0x3741_8674;
const _: () = assert!(joaat("back") == BACK_LINK);
const BUTTON_TEXT: u32 = joaat("LARP_KM_BUTTON");
const BUTTON_DESC: u32 = joaat("LARP_KM_BUTTON_DESC");

/// An activation's operation list `0x230bb90` sends its `FlowOp`'s link by
/// `0x4043390(flow context, link)` at `0x230bbba` (the trace:
/// `to_settings`, `back`, `exit_to_game` came from there). `0x4043390` may
/// be hooked at its entry by `crate::uitrace` (compared from byte 6).
const LINK_SITE: usize = 0x0230_bbba;
const LINK_SITE_CODE: [u8; 5] = [0xe8, 0xd1, 0x77, 0xd3, 0x01];
const FLOW_LINK: usize = 0x0404_3390;
const FLOW_LINK_CODE: [u8; 0x10] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x89, 0xd6, 0x48, 0x89, 0xcf, 0xe8, 0x50, 0xd4, 0xd9, 0x01];

/// The rows' pool (pointer) and its free head's "empty" value.
const ROW_POOL: usize = 0x0752_77b8;
const POOL_EMPTY: u32 = 0x1fffe;

/// `0x2350ff0(screen)`: the settings screen's update (detoured).
const SCREEN_UPDATE: usize = 0x0235_0ff0;
const SCREEN_UPDATE_PROLOGUE: [u8; 9] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48];
const SCREEN_UPDATE_CODE: [u8; 0x10] = [
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0x48, 0x89, 0xce, 0xe8, 0x4f, 0x8a, 0xe8,
];

/// The rows' pool's size: `0x5b03840` (the pool's creation, at start) asks
/// the game config's pool table `0x50cef40(table, buckets, 0xb74ae5dd,
/// default)` twice; the second call (`0x5b03878`) gives the size (the
/// title's own `gameconfig` has 80, 96 and 128 for it; elements of 0x90
/// bytes). The page needs a row per binding: the size asked is at least
/// [`ROW_POOL_WANTED`] while the keyboard tab is on.
const POOL_SIZE_SITE: usize = 0x05b0_3878;
const POOL_SIZE_SITE_CODE: [u8; 5] = [0xe8, 0xc3, 0xb6, 0x5c, 0xff];
const POOL_SIZE_LOOKUP: usize = 0x050c_ef40;
const POOL_SIZE_LOOKUP_CODE: [u8; 0x10] = [
    0x85, 0xd2, 0x74, 0x2a, 0x41, 0x89, 0xd2, 0x44, 0x89, 0xc0, 0x31, 0xd2, 0x41, 0xf7, 0xf2, 0x48,
];
const POOL_SIZE_HASH: u32 = 0xb74a_e5dd;
const ROW_POOL_WANTED: u32 = 640;

/// `StateRestoreDefaultSettings`'s enter (vtable `0x62f5770` slot 4; the
/// state of the title's flow `settings_restore_default_flow` after its
/// warning screen `TITLE_RESTORE_DEFAULT_SETTINGS` answered yes, reached
/// from the screen's hotkey `restoreDefaultsHotkey`: hold
/// `INPUT_FRONTEND_Y`, message `rage__fwuiInputMessageResetDefaults`): it
/// posts the settings' restore event `0x72417e17` and asks its link
/// `0x4bcd2941` (`0x864100(state, link)`: `state + 0x18`). With the
/// keyboard tab shown the page restores its bindings in place of the event.
const RESTORE_STATE_ENTER: usize = 0x027d_b550;
const RESTORE_STATE_PROLOGUE: [u8; 6] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38];
const RESTORE_STATE_CODE: [u8; 0x30] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x7c, 0x24, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d,
    0x54, 0x24, 0x24, 0x48, 0x89, 0xf9, 0xc7, 0x02, 0x17, 0x7e, 0x41, 0x72, 0xe8, 0x7f, 0x2a, 0xb2,
    0xff, 0x48, 0x8d, 0x05, 0x98, 0x80, 0xb1, 0x03, 0x48, 0x89, 0xf9, 0x48, 0x89, 0x07, 0xe8, 0xad,
];
const RESTORE_STATE_VTABLE: usize = 0x062f_5770;
const STATE_SET_LINK: usize = 0x0086_4100;
const STATE_SET_LINK_CODE: [u8; 4] = [0x89, 0x51, 0x18, 0xc3];
const RESTORE_STATE_NEXT: u32 = 0x4bcd_2941;

/// `uiScreenHotkeyBehavior`'s message handler (vtable `0x61bea00` slot 21):
/// every message of the screen goes to every hotkey behaviour, which takes
/// it when the message's `vt[0]` (IsA) says it is of the type at the
/// behaviour's `+0x98` (the class's name hash); then `0x2329e60(behaviour,
/// [[behaviour + 0x30] + 0x10], flags)` runs its ops (`FlowOp`,
/// `CodeEventOp`), if the behaviour is on (`+0x3c`) and its screen too
/// (`+0x153`).
const HOTKEY_HANDLER: usize = 0x0233_1730;
const HOTKEY_HANDLER_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54];
const HOTKEY_HANDLER_CODE: [u8; 0x20] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xb0, 0x00, 0x00,
    0x00, 0x8b, 0x81, 0x98, 0x00, 0x00, 0x00, 0x49, 0x89, 0xd6, 0x48, 0x8d, 0x54, 0x24, 0x70, 0x48,
];
const HOTKEY_VTABLE: usize = 0x061b_ea00;
const HOTKEY_MESSAGE_TYPE: usize = 0x98;
const HOTKEY_ON: usize = 0x3c;
const HOTKEY_OWNER: usize = 0x30;
const OWNER_SCREEN: usize = 0x10;
const SCREEN_ON: usize = 0x153;
const ACTIVATE: usize = 0x0232_9e60;
const ACTIVATE_CODE: [u8; 0x10] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
];
/// The flags the handler gives `0x2329e60` for a message without a cursor
/// (`0x58ca660(&flags, 8)`).
const ACTIVATE_FLAGS: u32 = 8;
/// The screen's `restoreDefaultsHotkey`: its message type (the name hash of
/// `rage__fwuiInputMessageResetDefaults`, as the classes' type cells hold
/// them; both joaat forms).
const RESET_DEFAULTS_TYPES: [u32; 2] = [0xad8a_4056, 0xcd09_9703];
/// The vtables of the three messages the `SETTINGS` input context still
/// binds (`000405`): `uiInputMessageCustomizeInputs` (IsA `0x224fa00`, type
/// cell `0x684b2f0`), `uiInputMessageDeleteInputMapping` (`0x224f900`,
/// `0x684b330`), `uiInputMessageCancelInputMapping` (`0x224f880`, `0x684b350`).
const MSG_CUSTOMIZE_VTABLE: usize = 0x0619_9220;
const MSG_DELETE_VTABLE: usize = 0x0619_92c0;
const MSG_CANCEL_VTABLE: usize = 0x0619_9310;
const MSG_ISA: [(usize, usize); 3] = [(MSG_CUSTOMIZE_VTABLE, 0x0224_fa00), (MSG_DELETE_VTABLE, 0x0224_f900), (MSG_CANCEL_VTABLE, 0x0224_f880)];
/// The warning screen's texts of the restore flow (`settings_restore_default_flow`):
/// while a conflict asks there, these keys say ours (both joaat forms).
const WARNING_TITLE_KEYS: [u32; 2] = [0xdf88_5076, 0x891c_70d8];
const WARNING_BODY_KEYS: [u32; 2] = [0x1f0d_577b, 0xd2f5_4dfc];

/// Offsets: the provider in the screen, the list in the provider, the
/// list's tab, the focused row's index.
const SCREEN_PROVIDER: usize = 0x80;
const PROVIDER_LIST: usize = 0x1008;
const LIST_TAB: usize = 0x22c;
const PROVIDER_FOCUSED: usize = 0x1b70;
/// A list's sections (`0x239e120`: count `+0x21c`, array `+0x220` of 0x20
/// bytes `{capacity, count, rows*, text, order}`).
const LIST_SECTION_COUNT: usize = 0x21c;
const LIST_SECTIONS: usize = 0x220;
const SECTION_SIZE: usize = 0x20;
/// A row's kind and value (read by `0x23acd20` only), and our kind.
const ROW_KIND: usize = 0x48;
const ROW_VALUE: usize = 0x4c;
const KIND_OURS: u32 = 0x4b4d_0001;
/// The classes a row of ours is checked against before anything is
/// written in it: the preview row `0x239e1f0` makes (`0x239fbf0`), the
/// `GeneralInfo` row `0x239fb60` makes (type id at `+0x34`).
const PREVIEW_ROW_VTABLE: usize = 0x061c_6460;
const GENERAL_INFO_VTABLE: usize = 0x061c_5fb0;
const ROW_TYPE: usize = 0x34;
const TYPE_GENERAL_INFO: u32 = 0x19dc_391b;
/// The rows' pool's element size (`pool + 8`): the title writes up to
/// `+0x54` of its rows (`0x239e2f0`); ours up to `+0x4f`.
const POOL_ELEMENT: usize = 0x8;
const POOL_ELEMENT_MIN: u32 = 0x58;
/// The cells: 18 of 0x3c bytes from the model's start (`0x238fd00`).
const CELL_SIZE: usize = 0x3c;
const CELLS_IN_MODEL: usize = 18;
/// A cell's count and entries.
const CELL_COUNT: usize = 4;
const CELL_ENTRIES: usize = 8;
const CELL_MAX: usize = 5;

/// Our tab: id, name, text, style `DEFAULT`.
const TAB_ID: u32 = joaat("larp_keymapping");
const TAB_NAME: u32 = joaat("keymapping");
const TAB_TEXT: u32 = joaat("LARP_KM_TAB");
const STYLE_DEFAULT: u32 = 0xe4df_46d5;
const _: () = assert!(joaat("DEFAULT") == STYLE_DEFAULT);

// ---------------------------------------------------------------------------
// The rows: the bindings of `crate::keymap` (step N3), section by section.
// ---------------------------------------------------------------------------

/// The `crate::keymap` groups the page shows (the context an action shows
/// under). The group `Outros` (actions of no menu context, mostly without a
/// name) is left out unless `LARP_KEYMAP_SCREEN_ALL=1`.
const GROUPS: [&str; 10] = [
    "OnFoot",
    "InVehicle",
    "InteractionLockOn",
    "PARACHUTE",
    "FrontendMenu",
    "GameMenu",
    "map",
    "InspectItem",
    "DocumentMenus",
    "MinigameFishing",
];
const GROUP_OTHERS: &str = "Outros";

/// The page's sections, in the PC reference's order (its `MappingScreensSections` of
/// `x64/data/control/settings.meta`: COMMON, CAMERA, ON_FOOT, ON_MOUNT,
/// IN_VEHICLE, COMBAT, GAME_MENU, HUD, UI_INVENTORY, MINIGAMES, PHOTO_MODE,
/// PORTABLE_CAMERA, MULTIPLAYER), made for the title: no horse; the vehicles
/// split as the title's own preview contexts (land/water, aircraft,
/// bicycles), swimming and parachute added, the multiplayer section's emotes
/// as "gestures". (id, the title's own text of the title where it has one
/// (the Controls tab's preview contexts and its Camera tab), English,
/// Portuguese.)
const SECTIONS: [(&str, Option<u32>, &str, &str); 18] = [
    ("geral", None, "General", "Geral"),
    ("camera", Some(0x41e8_3561), "Camera", "Câmera"),
    ("a_pe", Some(0x5d43_e54a), "On foot", "A pé"),
    ("veiculo", Some(0xab92_a525), "Land / water vehicles", "Veículos terrestres/aquáticos"),
    ("aeronaves", Some(0xbfc9_5cfe), "Aircraft", "Aeronaves"),
    ("bicicletas", Some(0xc3b7_3890), "Bicycles", "Bicicletas"),
    ("nadar", Some(0x1df6_8bdf), "Swimming", "Nadar"),
    ("paraquedas", Some(0xdf22_1095), "Parachute", "Paraquedas"),
    ("combate", None, "Combat", "Combate"),
    ("corpo_a_corpo", Some(0xce1b_b007), "Melee", "Corpo a corpo"),
    ("menus", None, "Game menus", "Menus do jogo"),
    ("hud", None, "HUD", "HUD"),
    ("inventario", None, "Inventory", "Inventário"),
    ("minijogos", None, "Minigames", "Minijogos"),
    ("modo_foto", None, "Photo mode", "Modo foto"),
    ("camera_celular", None, "Phone camera", "Câmera do celular"),
    ("gestos", None, "Gestures", "Gestos"),
    ("outros", None, "Other", "Outros"),
];

/// The page's table (`pagina_teclas.tsv`): per binding its section and its
/// name: the title's `SETTINGS_CONTROLS_*` key (read in the game's language),
/// else the PC reference's `KMS_<action>` text (pt-BR / en, without the horse), else
/// ours.
const PAGE_TABLE: &str = include_str!("pagina_teclas.tsv");

struct PageEntry {
    section: &'static str,
    title_key: Option<&'static str>,
    pt: &'static str,
    en: &'static str,
}

static PAGE: LazyLock<HashMap<&'static str, PageEntry>> = LazyLock::new(|| {
    PAGE_TABLE
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut c = l.split('\t');
            let (id, section, key, pt, en) = (c.next()?, c.next()?, c.next()?, c.next()?, c.next()?);
            let section = SECTIONS.iter().find(|s| s.0 == section).map_or("outros", |s| s.0);
            Some((id, PageEntry { section, title_key: (!key.is_empty()).then_some(key), pt, en }))
        })
        .collect()
});

/// The section of a binding: the table's, else by its group and name (the
/// generator's rule), else "outros".
fn section_of(id: &str, group: &str) -> &'static str {
    if let Some(e) = PAGE.get(id) {
        return e.section;
    }
    let a = id.split(':').next().unwrap_or(id).trim_start_matches("INPUT_");
    let has = |words: &[&str]| words.iter().any(|w| a.contains(w));
    if has(&["MELEE"]) {
        return "combate";
    }
    if group == "PARACHUTE" || a.starts_with("PARACHUTE") {
        return "paraquedas";
    }
    if has(&["SWIM", "DIVE"]) {
        return "nadar";
    }
    if group == "InVehicle" || a.starts_with("VEH_") {
        return if has(&["FLY", "HELI", "PLANE"]) {
            "aeronaves"
        } else if has(&["PUSHBIKE", "BICYCLE"]) {
            "bicicletas"
        } else {
            "veiculo"
        };
    }
    match group {
        "MinigameFishing" => "minijogos",
        "FrontendMenu" | "GameMenu" | "map" | "DocumentMenus" | "InspectItem" => "menus",
        "OnFoot" | "InteractionLockOn" => {
            if has(&["ATTACK", "AIM", "RELOAD", "WEAPON", "THROW", "GRENADE", "SNIPER", "DETONATE", "HOLSTER", "SWITCH_SHOULDER", "INTERACT"]) {
                "combate"
            } else if has(&["LOOK", "CAM", "CINEMATIC"]) {
                "camera"
            } else {
                "a_pe"
            }
        }
        _ => "outros",
    }
}

/// A row of the page: a binding of `crate::keymap`.
#[derive(Clone)]
struct Row {
    /// `INPUT_JUMP`, `INPUT_MOVE_UD:UP`.
    id: String,
    /// Its section ([`SECTIONS`]).
    group: String,
}

/// The rows of the last build (the row's value in the title's row is the
/// index here; the same order every build).
static ROWS: Mutex<Vec<Row>> = Mutex::new(Vec::new());
/// The "restore defaults" row's value.
const RESTORE_ROW: u32 = 0xffff_fff0;
/// The title's own "Restaurar todas" (`MO_RDF`, the screen's restore hotkey).
const RESTORE_ALL_TEXT: u32 = 0xe3f7_6e0c;

static SHOW_ALL: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_KEYMAP_SCREEN_ALL").is_ok_and(|v| v.trim() == "1"));

/// The rows the page shows, section by section (named actions; with
/// `LARP_KEYMAP_SCREEN_ALL=1` every binding).
fn page_rows() -> Vec<Row> {
    let (all, _) = snapshot();
    let shown = |b: &&crate::keymap::Binding| {
        (GROUPS.contains(&b.group.as_str()) || (*SHOW_ALL && b.group == GROUP_OTHERS))
            && (*SHOW_ALL || !b.action.starts_with("0x"))
    };
    let mut out = Vec::new();
    for &(section, ..) in &SECTIONS {
        for b in all.iter().filter(shown) {
            if section_of(&b.id, &b.group) == section {
                out.push(Row { id: b.id.clone(), group: section.to_owned() });
            }
        }
    }
    out
}

/// A section's words (ours; the title's own text is used as the section's
/// key where it has one, [`section_text_key`]).
fn group_words(group: &str) -> String {
    SECTIONS.iter().find(|s| s.0 == group).map_or_else(|| group.to_owned(), |s| say(s.2, s.3))
}
fn portuguese() -> bool {
    match TITLE_LANGUAGE.load(Ordering::Acquire) {
        1 => true,
        2 => false,
        _ => larp_core::i18n::language().to_ascii_lowercase().starts_with("pt"),
    }
}

/// The title's language for our texts: 1 Portuguese, 2 another (English
/// texts), 0 not known yet (the layer's language then).
static TITLE_LANGUAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Learns the title's language from its own text of the `Display` tab
/// (`0xc399a717`: "Tela" in pt-BR). UI thread (the title's text lookup).
fn learn_title_language() {
    if TITLE_LANGUAGE.load(Ordering::Acquire) != 0 {
        return;
    }
    // SAFETY: the UI thread.
    let Some(display_word) = (unsafe { title_text(PROBE_TEXT_KEY) }) else { return };
    let pt = display_word.trim().eq_ignore_ascii_case("tela");
    TITLE_LANGUAGE.store(if pt { 1 } else { 2 }, Ordering::Release);
    tracing::info!(display_text = %display_word, portuguese = pt, "keymap screen: the title's language read from its own text of the Display tab (our texts follow it)");
}
fn say(en: &str, pt: &str) -> String {
    if portuguese() { pt.to_owned() } else { en.to_owned() }
}

/// An action's name made readable: `INPUT_VEH_CINEMATIC_UP_ONLY` ->
/// "Veh cinematic up only", a direction in brackets.
fn pretty(id: &str) -> String {
    let (action, dir) = id.split_once(':').map_or((id, None), |(a, d)| (a, Some(d)));
    let mut s = action.trim_start_matches("INPUT_").replace('_', " ").to_lowercase();
    if let Some(first) = s.get(0..1) {
        s = first.to_uppercase() + &s[1..];
    }
    match dir {
        Some("UP") => s + &say(" (up)", " (cima)"),
        Some("DOWN") => s + &say(" (down)", " (baixo)"),
        Some("LEFT") => s + &say(" (left)", " (esquerda)"),
        Some("RIGHT") => s + &say(" (right)", " (direita)"),
        _ => s,
    }
}

const RETURN: u32 = 0x0d;
const ESCAPE: u32 = 0x1b;
const DELETE: u32 = 0x2e;
const LSHIFT: u32 = 0xa0;
const RSHIFT: u32 = 0xa1;
const LCONTROL: u32 = 0xa2;

/// A key's name as the page shows it (`KEY_*` = the virtual key, `MOUSE_*`).
fn key_name(param: u32) -> String {
    let pt = portuguese();
    let fixed = match param {
        0x08 => Some("Backspace"),
        0x09 => Some("Tab"),
        0x0d => Some("Enter"),
        0x10 | 0xa0 => Some("Shift"),
        0x11 | 0xa2 => Some("Ctrl"),
        0x12 | 0xa4 => Some("Alt"),
        0xa1 => Some(if pt { "Shift dir." } else { "R Shift" }),
        0xa3 => Some(if pt { "Ctrl dir." } else { "R Ctrl" }),
        0xa5 => Some("AltGr"),
        0x14 => Some("Caps"),
        0x1b => Some("Esc"),
        0x20 => Some(if pt { "Espaço" } else { "Space" }),
        0x21 => Some("PgUp"),
        0x22 => Some("PgDn"),
        0x23 => Some("End"),
        0x24 => Some("Home"),
        0x25 => Some(if pt { "Seta esq." } else { "Left" }),
        0x26 => Some(if pt { "Seta cima" } else { "Up" }),
        0x27 => Some(if pt { "Seta dir." } else { "Right" }),
        0x28 => Some(if pt { "Seta baixo" } else { "Down" }),
        0x2d => Some("Insert"),
        0x2e => Some("Delete"),
        0x1000 => Some(if pt { "Botão esq." } else { "Left click" }),
        0x1001 => Some(if pt { "Botão dir." } else { "Right click" }),
        0x1002 => Some(if pt { "Botão meio" } else { "Middle click" }),
        0x1003 => Some(if pt { "Botão 4" } else { "Mouse 4" }),
        0x1004 => Some(if pt { "Botão 5" } else { "Mouse 5" }),
        0x1008 => Some(if pt { "Roda cima" } else { "Wheel up" }),
        0x1009 => Some(if pt { "Roda baixo" } else { "Wheel down" }),
        0x100a | 0x100b => Some("Mouse"),
        _ => None,
    };
    if let Some(f) = fixed {
        return f.to_owned();
    }
    match param {
        0x30..=0x39 | 0x41..=0x5a => char::from(param as u8).to_string(),
        0x60..=0x69 => format!("Num {}", param - 0x60),
        0x70..=0x87 => format!("F{}", param - 0x6f),
        0..=0xff => layout_key_name(param as u8)
            .or_else(|| param_name(param).map(|n| n.trim_start_matches("KEY_").to_owned()))
            .unwrap_or_else(|| format!("{param:#x}")),
        _ => param_name(param).map_or_else(|| format!("{param:#x}"), |n| n.trim_start_matches("KEY_").to_owned()),
    }
}

/// The key's name in the keyboard layout in use (Windows' own names: on
/// ABNT2 the key `KEY_OEM_4` is `´`), for the keys outside the table above.
fn layout_key_name(vk: u8) -> Option<String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW};
    // SAFETY: a plain query of the keyboard layout.
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) };
    if scan & 0xff == 0 {
        return None;
    }
    let extended = (scan & 0xff00) == 0xe000;
    let lparam = ((scan & 0xff) << 16) | if extended { 1 << 24 } else { 0 };
    let mut buffer = [0u16; 32];
    // SAFETY: our buffer and its length.
    let n = unsafe { GetKeyNameTextW(lparam as i32, buffer.as_mut_ptr(), buffer.len() as i32) };
    (n > 0).then(|| String::from_utf16_lossy(&buffer[..n as usize]).to_uppercase()).filter(|t| !t.trim().is_empty())
}

/// The keys of a slot pair, "R / Mouse 4", with "—" for an empty slot.
fn keys_text(keys: [Option<u32>; 2]) -> String {
    let one = |k: Option<u32>| k.map_or_else(|| "—".to_owned(), key_name);
    if keys[1].is_none() { one(keys[0]) } else { format!("{} / {}", one(keys[0]), one(keys[1])) }
}

/// `crate::keymap::bindings`, kept for a moment (the page reads it for
/// every row) and dropped at each change of ours.
struct Snapshot {
    at: Instant,
    all: Arc<Vec<crate::keymap::Binding>>,
    by_id: Arc<HashMap<String, usize>>,
}
static SNAPSHOT: Mutex<Option<Snapshot>> = Mutex::new(None);
const SNAPSHOT_FOR: Duration = Duration::from_millis(250);

fn snapshot() -> (Arc<Vec<crate::keymap::Binding>>, Arc<HashMap<String, usize>>) {
    let mut s = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(snap) = s.as_ref()
        && snap.at.elapsed() < SNAPSHOT_FOR
    {
        return (snap.all.clone(), snap.by_id.clone());
    }
    let all = Arc::new(crate::keymap::bindings());
    let by_id = Arc::new(all.iter().enumerate().map(|(i, b)| (b.id.clone(), i)).collect::<HashMap<_, _>>());
    *s = Some(Snapshot { at: Instant::now(), all: all.clone(), by_id: by_id.clone() });
    (all, by_id)
}

fn forget_snapshot() {
    *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn binding(id: &str) -> Option<crate::keymap::Binding> {
    let (all, by_id) = snapshot();
    by_id.get(id).map(|&i| all[i].clone())
}

fn row_id(i: usize) -> Option<String> {
    ROWS.lock().unwrap_or_else(|e| e.into_inner()).get(i).map(|r| r.id.clone())
}

fn keys_of(i: usize) -> [Option<u32>; 2] {
    row_id(i).and_then(|id| binding(&id)).map_or([None, None], |b| b.keys)
}

static SAVE_GEN: AtomicU64 = AtomicU64::new(0);

/// `crate::keymap::save` 1.5 s after the last change (as the PC reference writes its
/// `KeyMappings` after its screen), only the differences.
fn save_later() {
    let generation = SAVE_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        if SAVE_GEN.load(Ordering::Relaxed) != generation {
            return;
        }
        match crate::keymap::save() {
            Ok(path) => tracing::info!(file = %path.display(), "keymap screen: K4 keymappings.xml written by crate::keymap (only the differences, 1.5 s after the last change)"),
            Err(e) => tracing::warn!(error = %e, "keymap screen: K4 keymappings.xml not written"),
        }
    });
}

// ---------------------------------------------------------------------------
// Switches and state.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    Log,
    On,
}

static MODE: LazyLock<Mode> = LazyLock::new(|| match std::env::var("LARP_KEYMAP_SCREEN") {
    Ok(v) if v.trim() == "1" => Mode::On,
    Ok(v) if v.trim().eq_ignore_ascii_case("log") => Mode::Log,
    _ => Mode::Off,
});

fn sub_switch(var: &str) -> bool {
    *MODE == Mode::On && std::env::var(var).map_or(true, |v| v.trim() != "0")
}
static CELLS: LazyLock<bool> = LazyLock::new(|| sub_switch("LARP_KEYMAP_CELLS"));
/// The keyboard page (K4, as the PC reference): a native `Button` row "Mapeamento do
/// teclado" in the title's Controls tab ("CONTROL SCHEME"), above
/// "PRÉVIA", opens the page (`LARP_KEYMAP_ROWS=0` leaves it out).
static TAB_ON: LazyLock<bool> = LazyLock::new(|| sub_switch("LARP_KEYMAP_ROWS"));
/// A tab of its own ("Keyboard mapping"), as before: only with
/// `LARP_KEYMAP_TAB=1` (off by default).
static OWN_TAB: LazyLock<bool> =
    LazyLock::new(|| *MODE == Mode::On && std::env::var("LARP_KEYMAP_TAB").is_ok_and(|v| v.trim() == "1"));
/// The button as the PC reference shows its `keyMapping` item (`dependencyConditions`
/// `uiConditionIsEditingMouseKeyboardSettings`, hidden otherwise): only while
/// the keyboard or mouse is in use. `LARP_KEYMAP_BUTTON=always` (or `sempre`): with
/// the pad too.
static BUTTON_ALWAYS: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("LARP_KEYMAP_BUTTON").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "sempre" | "always"))
});
/// The Controls list was built with our button.
static ROWS_IN_CONTROLS: AtomicBool = AtomicBool::new(false);
/// The page is open: the Controls tab's list is built with [`TAB_ID`]
/// (`0x239d3de`). Opened by our button's link, closed by `back`, by another
/// tab, and when the screen opens again.
static PAGE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Asked by [`link_site`] (inside an activation), done by the screen's next
/// update: open, close.
static PAGE_OPEN: AtomicBool = AtomicBool::new(false);
static PAGE_CLOSE: AtomicBool = AtomicBool::new(false);

/// The columns of a row (`LARP_KEYMAP_COLS`). Unset or any other value:
/// [`Cols::Lines`] (the default). `b2`: the label is
/// the title's rich text with a Flash `TEXTFORMAT TABSTOPS` and a tab before
/// each cell (action | key 1 | key 2, the keys as their icons); `b1` the same
/// columns with the keys' names (the native "value" row the study proposed,
/// `0x239f460`, is measured to be the info panel's paragraphs row, not a
/// value column).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cols {
    /// Default (a test run): the action's name, then on the next line the
    /// two keys' icons, `E   ·   —` (the label's own `~n~`: the converter's
    /// token `n` writes a line break). The list is the left column (about a
    /// quarter of the screen): three columns do not fit.
    Lines,
    B2,
    B1,
}
static COLS: LazyLock<Cols> = LazyLock::new(|| match std::env::var("LARP_KEYMAP_COLS") {
    Ok(v) if v.trim().eq_ignore_ascii_case("b1") => Cols::B1,
    Ok(v) if v.trim().eq_ignore_ascii_case("b2") => Cols::B2,
    _ => Cols::Lines,
});
/// The two tab stops (text field units, `LARP_KEYMAP_TABSTOPS=560,800`).
static TABSTOPS: LazyLock<(u32, u32)> = LazyLock::new(|| {
    std::env::var("LARP_KEYMAP_TABSTOPS")
        .ok()
        .and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        })
        .filter(|&(a, b)| a < b && b < 4000)
        .unwrap_or((560, 800))
});
/// Where a click across a row goes to key 2 (`LARP_KEYMAP_CELL_SPLIT`, a
/// fraction of the row's width; [`slot_at`]).
static CELL_SPLIT: LazyLock<f32> = LazyLock::new(|| {
    std::env::var("LARP_KEYMAP_CELL_SPLIT")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|f| (0.05..0.95).contains(f))
        .unwrap_or(0.75)
});
/// The tab the screen shows (its id).
static CURRENT_TAB: AtomicU32 = AtomicU32::new(0);
/// The keyboard-or-pad state differs from the last build since (ms of the
/// screen's clock; 0: not differing).
static DEVICE_DIFFERS_SINCE: Mutex<Option<Instant>> = Mutex::new(None);
static REBUILD_ON_CHANGE: LazyLock<bool> = LazyLock::new(|| {
    !std::env::var("LARP_KEYMAP_SCREEN_REFRESH").is_ok_and(|v| v.trim().eq_ignore_ascii_case("live"))
});

static BASE: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIGINAL_FILL_CELL: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_SCREEN_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_RESTORE_STATE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_HOTKEY: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_ICON_DRAW: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_ICON_NUMBER: AtomicUsize = AtomicUsize::new(0);
/// `0x27f6c70(n)`: the icon numbers an inline `~INPUT_<n>~` token may name
/// (`n - 4 < 0x24`: the pad's icons 4..0x27); its one caller is the token's
/// icon lookup `0x1d87150`. Detoured: the native key icons the icon movie
/// has (`0x100 + VK`, `0x200 + mouse`) are accepted too.
const ICON_NUMBER: usize = 0x027f_6c70;
const ICON_NUMBER_PROLOGUE: [u8; 6] = [0x83, 0xc1, 0xfc, 0x83, 0xf9, 0x24];
const ICON_NUMBER_CODE: [u8; 0xa] = [0x83, 0xc1, 0xfc, 0x83, 0xf9, 0x24, 0x0f, 0x92, 0xc0, 0xc3];
/// `0x1d87150`'s call of it (its only caller).
const ICON_NUMBER_CALL: usize = 0x01d8_7266;
const ICON_NUMBER_CALL_CODE: [u8; 5] = [0xe8, 0x05, 0xfa, 0xa6, 0x00];
/// The input icons' draw (detoured, K3).
const ICON_DRAW: usize = 0x02a5_2d80;
const ICON_DRAW_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
const ICON_DRAW_CODE: [u8; 0x13] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xe8,
    0x00, 0x00, 0x00,
];
/// The screen's `restoreDefaultsHotkey` behaviour, seen by the hotkey
/// handler (0: not seen since the tab was shown).
static RESTORE_BEHAVIOUR: AtomicUsize = AtomicUsize::new(0);
/// The title's messages for the page (bits), taken by the next poll.
static NATIVE_MESSAGES: AtomicU32 = AtomicU32::new(0);
const NATIVE_CUSTOMIZE: u32 = 1;
const NATIVE_DELETE: u32 = 2;
const NATIVE_CANCEL: u32 = 4;
/// The warning screen is asked for (by the poll; opened by the screen's
/// update), failed to open, and says our texts.
static DIALOG_REQUEST: AtomicBool = AtomicBool::new(false);
static DIALOG_FAILED: AtomicBool = AtomicBool::new(false);
static WARNING_OURS: AtomicBool = AtomicBool::new(false);

/// Our tab is the one shown, and the action (or [`RESTORE_ROW`]) of the
/// focused row (-1: none of ours).
static TAB_SHOWN: AtomicBool = AtomicBool::new(false);
static FOCUSED: AtomicI64 = AtomicI64::new(NONE);
/// No row of ours is focused.
const NONE: i64 = -1;
/// The tab is to be rebuilt by the screen's next update.
static REBUILD: AtomicBool = AtomicBool::new(false);

fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

/// `len` bytes at `at` can be read now (`crate::memcheck`: committed,
/// readable, not a guard page, inside one region).
fn readable(at: usize, len: usize) -> bool {
    crate::memcheck::readable(at, len)
}

/// A value of the title's memory, read through `crate::memcheck` (checked,
/// and a copy that cannot fault).
fn peek<T: Copy>(at: usize) -> Option<T> {
    crate::memcheck::read::<T>(at)
}

/// A C string of the title's memory, up to 1024 bytes, each page checked.
fn peek_c_string(at: usize) -> Option<String> {
    let mut out = Vec::new();
    let mut p = at;
    while out.len() < 1024 {
        let page_end = (p | 0xfff) + 1;
        let n = (page_end - p).min(1024 - out.len());
        let mut bytes = vec![0u8; n];
        if !crate::memcheck::read_bytes(p, &mut bytes) {
            return None;
        }
        if let Some(z) = bytes.iter().position(|&b| b == 0) {
            out.extend_from_slice(&bytes[..z]);
            return Some(String::from_utf8_lossy(&out).into_owned());
        }
        out.extend_from_slice(&bytes);
        p += n;
    }
    None
}
fn say_once(what: &str) -> bool {
    static SAID: LazyLock<Mutex<std::collections::HashSet<String>>> = LazyLock::new(Default::default);
    SAID.lock().unwrap_or_else(|e| e.into_inner()).insert(what.to_owned())
}

// ---------------------------------------------------------------------------
// Texts: entries of the title's class with our words, answered at the two
// calls of the title's lookup when no database has the key.
// ---------------------------------------------------------------------------

type TextLookupFn = unsafe extern "C" fn(*mut u64, u32, u32, usize) -> usize;

/// Our entries `{vtable, char*}` by key (kept for good; the words pointer
/// is swapped when the text changes, the old words are leaked).
static ENTRIES: LazyLock<Mutex<HashMap<u32, usize>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static ENTRY_VTABLE: AtomicUsize = AtomicUsize::new(0);

/// The title's lookup as its callers make it: any loaded database.
///
/// # Safety
/// On a title thread that may take the text lock (the UI thread).
unsafe fn title_text_entry(key: u32) -> usize {
    let mut any_db: u64 = 0xffff_ffff_0000_0000;
    // SAFETY: the title's lookup (or the detour in front of it), with an
    // invalid database (every loaded one) and no database out, as its
    // callers pass them.
    unsafe { std::mem::transmute::<usize, TextLookupFn>(base() + TEXT_LOOKUP)(&mut any_db, key, 0, 0) }
}

/// The title's words for a text key, if a database has it.
///
/// # Safety
/// As [`title_text_entry`].
unsafe fn title_text(key: u32) -> Option<String> {
    // SAFETY: the caller's.
    let entry = unsafe { title_text_entry(key) };
    if entry == 0 || ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).values().any(|&e| e == entry) {
        return None;
    }
    // A text entry the title found: `{vtable, char*}`.
    let text = peek::<usize>(entry + 8)?;
    if text == 0 {
        return None;
    }
    peek_c_string(text)
}

/// Learns the class of the title's entries once.
///
/// # Safety
/// As [`title_text_entry`].
unsafe fn learn_entry_class() -> Option<usize> {
    let vt = ENTRY_VTABLE.load(Ordering::Acquire);
    if vt != 0 {
        return Some(vt);
    }
    // SAFETY: the caller's.
    let probe = unsafe { title_text_entry(PROBE_TEXT_KEY) };
    if probe == 0 {
        return None;
    }
    let base = base();
    let vt = peek::<usize>(probe).unwrap_or(0);
    if vt <= base || vt >= base + image_size(base) {
        if say_once("bad entry class") {
            tracing::warn!(vtable = format_args!("{vt:#x}"), "keymap screen: the title's text entry is not the class expected: no texts of ours");
        }
        return None;
    }
    ENTRY_VTABLE.store(vt, Ordering::Release);
    tracing::info!(vtable = format_args!("{:#x}", PREFERRED + vt - base), "keymap screen: the title's text entry class learnt");
    Some(vt)
}

fn leak_words(words: &str) -> usize {
    std::ffi::CString::new(words.replace('\0', "")).map_or(0, |c| c.into_raw() as usize)
}

/// Sets the words of our key `key`. Making a new entry needs the class
/// (`learn`: on the UI thread); an existing one only gets new words.
///
/// # Safety
/// With `learn`, as [`title_text_entry`].
unsafe fn set_text(key: u32, words: &str, learn: bool) -> bool {
    let entries = ENTRIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&entry) = entries.get(&key) {
        let new = leak_words(words);
        if new != 0 {
            // SAFETY: our entry; the words pointer is one aligned word.
            unsafe { (*((entry + 8) as *const AtomicUsize)).store(new, Ordering::Release) };
        }
        return true;
    }
    if !learn {
        return false;
    }
    drop(entries);
    // SAFETY: the caller's.
    let Some(vt) = (unsafe { learn_entry_class() }) else { return false };
    let words_at = leak_words(words);
    let entry = Box::leak(Box::new([AtomicUsize::new(vt), AtomicUsize::new(words_at)])) as *mut _ as usize;
    ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).insert(key, entry);
    true
}

/// At the title's two calls of its lookup: the lookup, then ours.
unsafe extern "C" fn text_site(db: *mut u64, key: u32, raw: u32, found_db: usize) -> usize {
    if WARNING_OURS.load(Ordering::Acquire)
        && (WARNING_TITLE_KEYS.contains(&key) || WARNING_BODY_KEYS.contains(&key))
        && let Some(&ours) = ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
    {
        return ours;
    }
    // SAFETY: the title's lookup with its own caller's arguments.
    let entry = unsafe { std::mem::transmute::<usize, TextLookupFn>(base() + TEXT_LOOKUP)(db, key, raw, found_db) };
    if entry != 0 || key == 0 {
        return entry;
    }
    ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).get(&key).copied().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// K3: the Controls tab's cells.
// ---------------------------------------------------------------------------

/// A cell's list as `0x238faa0` takes it.
#[repr(C)]
struct CellList {
    capacity: u32,
    count: u32,
    entries: [u64; CELL_MAX],
}

type FillCellFn = unsafe extern "C" fn(usize, usize, u32, usize) -> u64;
type SetCellFn = unsafe extern "C" fn(usize, *const CellList) -> u64;

/// The model's preview context (`model + 0x43c`, enum `0x61c2c70`) as a
/// group of `crate::keymap`.
const MODEL_CONTEXT: usize = 0x43c;
fn context_group(context: u32) -> &'static str {
    match context {
        3 => "PARACHUTE",
        4..=6 => "InVehicle",
        _ => "OnFoot",
    }
}

/// The virtual pad's keys of a pad source (`controls.ini`).
fn pad_keys(pad: u32) -> Vec<u32> {
    use larp_core::pad::PadControl as C;
    let controls: &[C] = match pad {
        0x3000 => &[C::Up],
        0x3001 => &[C::Right],
        0x3002 => &[C::Down],
        0x3003 => &[C::Left],
        0x3004 => &[C::Y],
        0x3005 => &[C::B],
        0x3006 => &[C::A],
        0x3007 => &[C::X],
        0x3008 => &[C::LeftShoulder],
        0x3009 => &[C::LeftTrigger],
        0x300a => &[C::LeftStick],
        0x300b => &[C::RightShoulder],
        0x300c => &[C::RightTrigger],
        0x300d => &[C::RightStick],
        0x300e => &[C::View],
        0x300f => &[C::Menu],
        0x3010 | 0x3011 => &[C::LeftStickUp, C::LeftStickLeft, C::LeftStickDown, C::LeftStickRight],
        0x3012 | 0x3013 => &[C::RightStickUp, C::RightStickLeft, C::RightStickDown, C::RightStickRight],
        _ => &[],
    };
    let bound = crate::modules::gameinput::mouse::bound_keys();
    let mut keys = Vec::new();
    for c in controls {
        if let Some((_, list)) = bound.iter().find(|(b, _)| b == c) {
            for &k in list {
                if !keys.contains(&u32::from(k)) {
                    keys.push(u32::from(k));
                }
            }
        }
    }
    keys
}


fn joaat_exact(name: &str) -> u32 {
    let mut h: u32 = 0;
    for &b in name.as_bytes() {
        h = h.wrapping_add(u32::from(b));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// A cell's keys: with the native keymap live (`crate::keymap`, the virtual
/// pad presses nothing then), the keys of the entry's action, else of the
/// bindings of the context's group on that pad button; without it, the
/// keys the virtual pad binds to that button (what really does it).
fn cell_keys(text: u32, pad: u32, group: &str) -> (Vec<u32>, &'static str) {
    if !crate::keymap::live() {
        return (pad_keys(pad).into_iter().take(1).collect(), "virtual pad (controls.ini, its first key)");
    }
    let (all, by_id) = snapshot();
    let first = |b: &crate::keymap::Binding| b.keys.iter().flatten().copied().next();
    // The action the title labels there (`SETTINGS_CONTROLS_*`), its main key.
    if let Some(ids) = label_actions(text) {
        // Looking around is the mouse's movement (`MOUSE_X`, its own icon).
        if ids.contains(&"INPUT_LOOK_LR") {
            return (vec![0x100a], "the mouse's movement (MOUSE_X)");
        }
        for id in ids {
            // An axis: the direction "up" (or "left") of the stick action.
            for candidate in [(*id).to_string(), format!("{id}:UP"), format!("{id}:LEFT")] {
                if let Some(&i) = by_id.get(&candidate)
                    && let Some(k) = first(&all[i])
                {
                    return (vec![k], "the action of the label (crate::keymap, its main key)");
                }
            }
        }
    }
    // A label without an action of its own: the first binding of the
    // context's group on that pad button, a named one first.
    let pad_name = param_name(pad).unwrap_or("");
    let on_pad = |b: &&crate::keymap::Binding| b.group == group && b.pad.split('/').next() == Some(pad_name);
    let named = all.iter().filter(on_pad).filter(|b| !b.action.starts_with("0x")).find_map(first);
    let any = all.iter().filter(on_pad).find_map(first);
    (named.or(any).into_iter().collect(), "the first binding of the pad button in the group (crate::keymap)")
}

/// The actions of a `SETTINGS_CONTROLS_*` label, best first: the title's
/// labels of `uiSettingsGamepadControlsData` and the `INPUT_*` that does it.
fn label_actions(text: u32) -> Option<&'static [&'static str]> {
    CELL_LABELS.iter().find_map(|&(label, ids)| {
        let key = format!("SETTINGS_CONTROLS_{label}");
        (joaat(&key) == text || joaat_exact(&key) == text).then_some(ids)
    })
}

/// `uiSettingsGamepadControlsData`'s labels and their actions (names read in
/// `crate::inputnames`; the labels without an action of that name fall to
/// the pad button's binding).
const CELL_LABELS: [(&str, &[&str]); 60] = [
    ("ACCURATE_AIM", &["INPUT_ACCURATE_AIM"]),
    ("AIM", &["INPUT_AIM"]),
    ("ATTACK", &["INPUT_ATTACK"]),
    ("CAMERA_DISTANCE", &["INPUT_NEXT_CAMERA"]),
    ("COVER", &["INPUT_COVER"]),
    ("DETONATE", &["INPUT_DETONATE"]),
    ("DUCK", &["INPUT_DUCK"]),
    ("DUCK_AIM", &["INPUT_DUCK"]),
    ("ENTER_INTERACT", &["INPUT_ENTER", "INPUT_CONTEXT_Y"]),
    ("HOLSTER", &["INPUT_TOGGLE_HOLSTER"]),
    ("HUD", &["INPUT_REVEAL_HUD", "INPUT_HUD_SPECIAL"]),
    ("HUD_NAVIGATE", &["INPUT_HUD_SPECIAL"]),
    ("JUMP", &["INPUT_JUMP"]),
    ("LOADOUT", &["INPUT_OPEN_WHEEL_MENU"]),
    ("LOOK", &["INPUT_LOOK_LR"]),
    ("LOOK_BEHIND", &["INPUT_LOOK_BEHIND"]),
    ("MAP", &["INPUT_MAP"]),
    ("MELEE", &["INPUT_MELEE_ATTACK", "INPUT_MELEE_ATTACK_LIGHT"]),
    ("MELEE_ATTACK", &["INPUT_MELEE_ATTACK", "INPUT_MELEE_ATTACK_LIGHT"]),
    ("MELEE_DODGE", &["INPUT_MELEE_BLOCK"]),
    ("MELEE_GRAPPLE", &["INPUT_MELEE_GRAPPLE"]),
    ("MELEE_LOCK_ON", &["INPUT_AIM"]),
    ("MOVE", &["INPUT_MOVE_UD"]),
    ("PAUSE", &["INPUT_FRONTEND_PAUSE"]),
    ("PHONE", &["INPUT_PHONE"]),
    ("PHONE_SCANNER", &["INPUT_PHONE"]),
    ("QUICK_SWAP", &["INPUT_SELECT_NEXT_WEAPON"]),
    ("RADIO_TOGGLE", &["INPUT_VEH_NEXT_RADIO"]),
    ("SCOPE_ZOOM_IN", &["INPUT_SNIPER_ZOOM_IN_ONLY", "INPUT_SNIPER_ZOOM"]),
    ("SCOPE_ZOOM_OUT", &["INPUT_SNIPER_ZOOM_OUT_ONLY"]),
    ("SPRINT", &["INPUT_SPRINT"]),
    ("SWIM_DIVE", &["INPUT_DIVE", "INPUT_DUCK"]),
    ("SWIM_SPEED", &["INPUT_SPRINT"]),
    ("SWIM_STRAFE", &["INPUT_MOVE_LR"]),
    ("SWIM_SURFACE", &["INPUT_JUMP"]),
    ("SWITCH_CHARACTER", &["INPUT_CHARACTER_WHEEL"]),
    ("SWITCH_SHOULDER", &["INPUT_SWITCH_SHOULDER"]),
    ("VEHICLE_ACCELERATE", &["INPUT_VEH_ACCELERATE"]),
    ("VEHICLE_BRAKE", &["INPUT_VEH_BRAKE"]),
    ("VEHICLE_DUCK", &["INPUT_VEH_DUCK"]),
    ("VEHICLE_EXIT", &["INPUT_VEH_EXIT"]),
    ("VEHICLE_HANDBRAKE", &["INPUT_VEH_HANDBRAKE"]),
    ("VEHICLE_HEADLIGHTS", &["INPUT_VEH_HEADLIGHT"]),
    ("VEHICLE_HORN", &["INPUT_VEH_HORN"]),
    ("VEHICLE_MENU", &["INPUT_VEH_SELECT_NEXT_WEAPON"]),
    ("VEHICLE_TURN", &["INPUT_VEH_MOVE_LR"]),
    ("AIRCRAFT_PITCH_ROLL", &["INPUT_VEH_FLY_PITCH_UD"]),
    ("AIRCRAFT_THROTTLE_DOWN", &["INPUT_VEH_FLY_THROTTLE_DOWN"]),
    ("AIRCRAFT_THROTTLE_UP", &["INPUT_VEH_FLY_THROTTLE_UP"]),
    ("AIRCRAFT_YAW_LEFT", &["INPUT_VEH_FLY_YAW_LEFT"]),
    ("AIRCRAFT_YAW_RIGHT", &["INPUT_VEH_FLY_YAW_RIGHT"]),
    ("CYCLE_BRAKE", &["INPUT_VEH_PUSHBIKE_REAR_BRAKE", "INPUT_VEH_BRAKE"]),
    ("CYCLE_BRAKE_BELL", &["INPUT_VEH_HORN"]),
    ("CYCLE_BRAKE_FRONT", &["INPUT_VEH_PUSHBIKE_FRONT_BRAKE"]),
    ("CYCLE_BRAKE_REAR", &["INPUT_VEH_PUSHBIKE_REAR_BRAKE"]),
    ("CYCLE_BUNNYHOP", &["INPUT_VEH_JUMP"]),
    ("CYCLE_DISMOUNT", &["INPUT_VEH_EXIT"]),
    ("CYCLE_PEDAL", &["INPUT_VEH_PUSHBIKE_PEDAL"]),
    ("CYCLE_SPRINT", &["INPUT_VEH_PUSHBIKE_SPRINT"]),
    ("PARACHUTE_OPEN", &["INPUT_PARACHUTE_DEPLOY"]),
];

static CELL_LINES: AtomicU64 = AtomicU64::new(0);

/// In place of `0x2390070`: the title's fill, then the cell's entries get
/// texts with the keys.
unsafe extern "C" fn fill_cell_hook(model: usize, context: usize, pad: u32, cell: usize) -> u64 {
    let original = ORIGINAL_FILL_CELL.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached.
    let r = unsafe { std::mem::transmute::<usize, FillCellFn>(original)(model, context, pad, cell) };
    if cell == 0 || model == 0 || !ACTIVE.load(Ordering::Acquire) {
        return r;
    }
    // Only one of the model's 18 cells (the layout `0x238fd00` fills), on the
    // UI thread that owns it (the title's own call).
    let offset = cell.wrapping_sub(model);
    if offset % CELL_SIZE != 0 || offset / CELL_SIZE >= CELLS_IN_MODEL {
        if say_once("cell outside the model") {
            tracing::warn!(
                model = format_args!("{model:#x}"),
                cell = format_args!("{cell:#x}"),
                "keymap screen: K3 a cell that is not one of the model's 18: left as the title made it"
            );
        }
        return r;
    }
    // The cell the title just filled (`0x238faa0`'s layout) and the model's
    // context (`0x23903c0` writes it), checked readable.
    if !readable(cell, CELL_SIZE) || !readable(model, CELL_SIZE * CELLS_IN_MODEL) {
        return r;
    }
    let Some(preview) = peek::<u32>(model + MODEL_CONTEXT) else { return r };
    let count = peek::<u32>(cell + CELL_COUNT).unwrap_or(0) as usize;
    let mut entries = [0u64; CELL_MAX];
    for (i, slot) in entries.iter_mut().enumerate().take(count.min(CELL_MAX)) {
        *slot = peek::<u64>(cell + CELL_ENTRIES + i * 8).unwrap_or(0);
    }
    if count == 0 || count > CELL_MAX {
        return r;
    }
    let group = context_group(preview);
    let mut list = CellList { capacity: CELL_MAX as u32, count: count as u32, entries };
    let icons_on = key_icons_on();
    let mut info = CellInfo { cell, icons: [None; CELL_MAX] };
    let mut said = Vec::new();
    let mut rewrote = false;
    let mut from = "";
    for (n, slot) in list.entries.iter_mut().enumerate().take(count) {
        let text = (*slot & 0xffff_ffff) as u32;
        let hold = (*slot >> 32) & 0xff;
        if text == 0 {
            continue;
        }
        let (keys, source) = cell_keys(text, pad, group);
        from = source;
        let Some(&key) = keys.first() else { continue };
        // As the PC reference's prompts: the key's own icon beside the title's text.
        let icon = larp_game::prompts::native_icon(key);
        info.icons[n] = icon;
        // SAFETY: the UI thread, inside the title's fill.
        let label = unsafe { title_text(text) }.unwrap_or_default();
        if icons_on && icon.is_some() {
            said.push(format!("[icon {:#x} {}] {label}", icon.unwrap_or(0), key_name(key)));
            continue;
        }
        // No icon for the key: the key's short name before the title's text.
        let words = format!("{} — {label}", key_name(key));
        let ours = joaat(&format!("larp_km_cell_{pad:x}_{hold}_{text:08x}"));
        if k3_live() {
            // SAFETY: the UI thread.
            if unsafe { set_text(ours, &words, true) } {
                *slot = (*slot & !0xffff_ffff) | u64::from(ours);
                rewrote = true;
            }
        }
        said.push(words);
    }
    if k3_live() && rewrote {
        // SAFETY: the title's function (bytes compared at install) with the
        // cell it just filled and a list of its own layout.
        unsafe { std::mem::transmute::<usize, SetCellFn>(base() + SET_CELL)(cell, &list) };
    }
    if let Some(index) = cell.checked_sub(model).map(|o| o / CELL_SIZE)
        && index < CELLS_IN_MODEL
    {
        CELLS_NOW.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(info);
    }
    if CELL_LINES.fetch_add(1, Ordering::Relaxed) < 54 {
        tracing::info!(
            pad = %crate::inputnames::param_label(pad),
            context = preview,
            group,
            entries = count,
            keys_from = from,
            key_icons = icons_on,
            rewritten = k3_live(),
            "keymap screen: K3 cell of the Controls tab: {}",
            said.join(" | ")
        );
    }
    r
}

/// What the cells' icons show with the keyboard: per cell (model order),
/// the cell and the key icon of each entry (`None`: no icon, the key is in
/// the text).
#[derive(Clone, Copy)]
struct CellInfo {
    cell: usize,
    icons: [Option<u32>; CELL_MAX],
}
static CELLS_NOW: Mutex<[Option<CellInfo>; CELLS_IN_MODEL]> = Mutex::new([None; CELLS_IN_MODEL]);
/// The pad icon each cell's token draws (`~INPUT_n~` of the prefab
/// `info_box_controller`), in the model's cell order (`0x238fd00`).
const CELL_ICONS: [u32; CELLS_IN_MODEL] = [39, 38, 35, 37, 34, 36, 4, 5, 6, 7, 33, 30, 32, 31, 17, 16, 26, 25];
/// A cell's current entry (`0x238fbc0` alternates it, `+0x34`).
const CELL_CURRENT: usize = 0x34;
/// The Controls tab is the one shown (the screen's update).
static CONTROLS_SHOWN: AtomicBool = AtomicBool::new(false);
const CONTROLS_TAB: u32 = 0x1b24_3adf;
/// The title's last input (`[0xab7b114]`, `{param << 8 | device}`).
const LAST_INPUT_FRAME: usize = 0x0ab7_b114;

/// The keyboard or mouse was used last, as the title's own device byte
/// says (`[0xab7b114]`), with the keyboard and mouse on (`LARP_CONTROLS`).
fn keyboard_in_use() -> bool {
    if !crate::modules::gameinput::mouse::mnk_enabled() {
        return false;
    }
    let last = peek::<u32>(base() + LAST_INPUT_FRAME).unwrap_or(0);
    last == 0 || (last >> 8) & 0xf000 != 0x3000
}

/// The keys' icons are drawn (`larp_game::prompts`' native icons in the
/// icon movie, `crate::prompticons` on) and the keyboard or mouse was used
/// last, as the title's own device byte says.
fn key_icons_on() -> bool {
    if !larp_game::prompts::native_requested() || !crate::prompticons::active() {
        return false;
    }
    let last = peek::<u32>(base() + LAST_INPUT_FRAME).unwrap_or(0);
    last == 0 || (last >> 8) & 0xf000 != 0x3000
}

/// The icon list the icon draw gets (`0x2a52d80` arg 2): `i32` icons at
/// `+0`, count `+0x18`, then the rest the draw reads up to `+0x2f`.
const ICON_LIST_SIZE: usize = 0x30;
const ICON_LIST_COUNT: usize = 0x18;
type IconNumberFn = unsafe extern "C" fn(u32) -> u8;
static ICON_NUMBER_LINES: AtomicU64 = AtomicU64::new(0);

/// The source parameter of a native key icon number (`0x100 + VK`,
/// `0x200 + mouse`).
fn icon_param(n: u32) -> Option<u32> {
    match n {
        0x100..=0x1ff => Some(n - 0x100),
        0x200..=0x20b => Some(0x1000 + n - 0x200),
        _ => None,
    }
}

/// In place of `0x27f6c70`: the title's answer, or a native key icon the
/// icon movie has (so `~INPUT_333~` draws the M key's icon in a text).
unsafe extern "C" fn icon_number_hook(n: u32) -> u8 {
    let original = ORIGINAL_ICON_NUMBER.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached.
    let title = unsafe { std::mem::transmute::<usize, IconNumberFn>(original)(n) };
    if title & 1 != 0 || !ACTIVE.load(Ordering::Acquire) {
        return title;
    }
    let Some(param) = icon_param(n) else { return title };
    if larp_game::prompts::native_icon(param) != Some(n) {
        return title;
    }
    if ICON_NUMBER_LINES.fetch_add(1, Ordering::Relaxed) < 24 {
        tracing::info!(
            icon = n,
            key = %crate::keymap::key_name(param),
            shows = %larp_game::prompts::native_icon_text(n),
            "keymap screen: K4 the title's text token ~INPUT_{n}~ drawn as the native key icon Main_Button_{n} (0x27f6c70 accepts it)"
        );
    }
    1
}

type IconDrawFn =
    unsafe extern "C" fn(usize, usize, usize, usize, u8, u8, u8, u8, u8, usize, usize) -> u64;

static ICON_LINES: AtomicU64 = AtomicU64::new(0);

/// In place of `0x2a52d80` (the input icons' draw, one caller `0x1be3da0`):
/// on the Controls tab with the keyboard, a cell's pad icon becomes the key
/// icon of the action the cell shows (a copy of the list goes to the title).
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn icon_draw_hook(
    a: usize,
    list: usize,
    c: usize,
    d: usize,
    e: u8,
    f: u8,
    g: u8,
    h: u8,
    i: u8,
    j: usize,
    k: usize,
) -> u64 {
    let original = ORIGINAL_ICON_DRAW.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached.
    let call = |l: usize| unsafe { std::mem::transmute::<usize, IconDrawFn>(original)(a, l, c, d, e, f, g, h, i, j, k) };
    if !k3_live() || !CONTROLS_SHOWN.load(Ordering::Acquire) || list == 0 || !key_icons_on() || !readable(list, ICON_LIST_SIZE) {
        return call(list);
    }
    let mut copy = [0u8; ICON_LIST_SIZE];
    // SAFETY: just checked readable.
    unsafe { std::ptr::copy_nonoverlapping(list as *const u8, copy.as_mut_ptr(), ICON_LIST_SIZE) };
    let count = u32::from_le_bytes(copy[ICON_LIST_COUNT..ICON_LIST_COUNT + 4].try_into().unwrap_or_default());
    if count != 1 {
        return call(list);
    }
    let pad_icon = u32::from_le_bytes(copy[0..4].try_into().unwrap_or_default());
    let Some(index) = CELL_ICONS.iter().position(|&n| n == pad_icon) else { return call(list) };
    let Some(info) = CELLS_NOW.lock().unwrap_or_else(|e| e.into_inner())[index] else { return call(list) };
    let current = peek::<u32>(info.cell + CELL_CURRENT).map_or(0, |n| n as usize).min(CELL_MAX - 1);
    let key_icon = info.icons[current].or(info.icons[0]);
    match key_icon {
        Some(icon) => copy[0..4].copy_from_slice(&icon.to_le_bytes()),
        // No key icon for the cell's action: no pad picture either (the key
        // is in the cell's text).
        None => copy[ICON_LIST_COUNT..ICON_LIST_COUNT + 4].copy_from_slice(&0u32.to_le_bytes()),
    }
    let key_icon = key_icon.unwrap_or(0);
    if ICON_LINES.fetch_add(1, Ordering::Relaxed) < 18 {
        tracing::info!(
            pad_icon,
            key_icon = format_args!("{key_icon:#x}"),
            shows = %larp_game::prompts::native_icon_text(key_icon),
            "keymap screen: K3 the cell's pad icon drawn as the key icon of its action (0x2a52d80, Main_Button_{key_icon})"
        );
    }
    call(copy.as_ptr() as usize)
}

// ---------------------------------------------------------------------------
// K4: the tab and its rows.
// ---------------------------------------------------------------------------

type RegisterAllFn = unsafe extern "C" fn(usize) -> u64;
type RegisterOneFn = unsafe extern "C" fn(usize, *const u32, u32, u32, u32) -> u64;
type SetCountFn = unsafe extern "C" fn(usize, u32) -> u64;
type SetSynthFn = unsafe extern "C" fn(usize, u32, u32) -> u64;
type AddSectionFn = unsafe extern "C" fn(usize, *const [u32; 2]) -> usize;
type AddPreviewRowFn = unsafe extern "C" fn(usize, u32, u32, u32) -> u64;
type GeneralInfoFn = unsafe extern "C" fn(usize, u32, u32) -> usize;
type RowCallFn = unsafe extern "C" fn(usize) -> u64;
type CountVisibleFn = unsafe extern "C" fn(usize) -> i32;
type RowAtFn = unsafe extern "C" fn(usize, u32, *mut usize, *mut u64, *mut u32) -> u8;
type BuildTabFn = unsafe extern "C" fn(usize) -> u64;
type ScreenUpdateFn = unsafe extern "C" fn(usize) -> u64;

/// At `0x23a551c`: the title's tabs, then ours, last.
unsafe extern "C" fn register_site(provider: usize) -> u64 {
    let base = base();
    // SAFETY: the title's function (or the detour in front of it) with its
    // own caller's argument.
    let r = unsafe { std::mem::transmute::<usize, RegisterAllFn>(base + REGISTER_ALL)(provider) };
    // The screen opens: the page is closed.
    PAGE_ACTIVE.store(false, Ordering::Release);
    PAGE_OPEN.store(false, Ordering::Release);
    PAGE_CLOSE.store(false, Ordering::Release);
    if *OWN_TAB && ACTIVE.load(Ordering::Acquire) && provider != 0 {
        learn_title_language();
        let words = say("Keyboard mapping", "Mapeamento do teclado");
        // SAFETY: the UI thread (the screen opens).
        unsafe {
            set_text(TAB_TEXT, &words, true);
        }
        let id = TAB_ID;
        // SAFETY: the title's function with the provider it just registered
        // its tabs on, arguments as its own calls pass them (it copies the id).
        unsafe { std::mem::transmute::<usize, RegisterOneFn>(base + REGISTER_ONE)(provider, &id, TAB_NAME, TAB_TEXT, STYLE_DEFAULT) };
        let placed = place_after_inputs(provider);
        tracing::info!(
            provider = format_args!("{provider:#x}"),
            id = format_args!("{TAB_ID:#010x}"),
            text = %words,
            keymap_live = crate::keymap::live(),
            "keymap screen: K4 tab \"keyboard mapping\" registered by the title's 0x23a5790; {placed}"
        );
    }
    r
}

/// The provider's tab vector (`0x23a5790` appends to it): capacity, count,
/// data (pointers to 0x48-byte tabs, the id at `+0x30`); the current tab's
/// index.
const TABS_CAPACITY: usize = 0xef0;
const TABS_COUNT: usize = 0xef4;
const TABS_DATA: usize = 0xef8;
const TAB_ENTRY_ID: usize = 0x30;
const TAB_ENTRY_SIZE: usize = 0x48;
const TAB_CURRENT: usize = 0x1b6c;
/// The tab ours goes after: `inputs` (`0x85556c49`, "CONTROLE"), the one after
/// `controls` ("CONTROL SCHEME").
const INPUTS_TAB: u32 = 0x8555_6c49;

/// Moves our tab (appended last) to right after the `inputs` tab: a
/// rotation of the provider's own pointer vector, nothing else changes (the
/// tabs' objects and flags stay theirs). UI thread, inside the screen's
/// opening (`0x23a5490`), before the tab bar reads the vector.
fn place_after_inputs(provider: usize) -> String {
    let (Some(capacity), Some(count), Some(data)) = (
        peek::<u32>(provider + TABS_CAPACITY),
        peek::<u32>(provider + TABS_COUNT),
        peek::<usize>(provider + TABS_DATA),
    ) else {
        return "left last (the provider's tab vector is not readable)".to_owned();
    };
    let count = count as usize;
    if data == 0 || count < 2 || count > capacity as usize || count > 64 || !crate::memcheck::writable(data, count * 8) {
        return format!("left last (tab vector count {count}, capacity {capacity}: not as expected)");
    }
    let mut tabs = vec![0usize; count];
    let mut ids = vec![0u32; count];
    for (n, (tab, id)) in tabs.iter_mut().zip(ids.iter_mut()).enumerate() {
        let Some(t) = peek::<usize>(data + n * 8) else { return "left last (a tab pointer is not readable)".to_owned() };
        if t == 0 || !readable(t, TAB_ENTRY_SIZE) {
            return "left last (a tab is not readable)".to_owned();
        }
        *tab = t;
        *id = peek::<u32>(t + TAB_ENTRY_ID).unwrap_or(0);
    }
    if ids[count - 1] != TAB_ID {
        return "left where it is (ours is not the last tab)".to_owned();
    }
    let Some(inputs) = ids.iter().position(|&id| id == INPUTS_TAB) else {
        return "left last (no inputs tab)".to_owned();
    };
    let to = inputs + 1;
    if to >= count - 1 {
        return "already after the inputs tab".to_owned();
    }
    let current = peek::<u32>(provider + TAB_CURRENT).unwrap_or(0) as usize;
    if current >= to && current < count {
        return format!("left last (the screen's current tab {current} is after the inputs tab)");
    }
    tabs[to..].rotate_right(1);
    for (n, &tab) in tabs.iter().enumerate() {
        // SAFETY: the provider's own vector (checked writable, its count
        // within its capacity), a permutation of the pointers it held, on
        // the UI thread that owns it.
        unsafe { ((data + n * 8) as *mut usize).write_unaligned(tab) };
    }
    let order: Vec<String> = {
        ids[to..].rotate_right(1);
        ids.iter().map(|id| format!("{id:08x}")).collect()
    };
    format!("placed at {to}, right after the inputs tab (\"CONTROLE\"); order {}", order.join(","))
}
/// What the last build of our list made (the count for `0x5a0eca0`).
static BUILT_VISIBLE: AtomicU32 = AtomicU32::new(u32::MAX);
static BUILDS: AtomicU64 = AtomicU64::new(0);
/// The title's own names of the page's actions (their `SETTINGS_CONTROLS_*`
/// keys in [`PAGE_TABLE`], looked up on the UI thread: the game's language).
static TITLE_LABELS: LazyLock<Mutex<HashMap<&'static str, String>>> = LazyLock::new(Default::default);
static TITLE_LABELS_READ: AtomicBool = AtomicBool::new(false);

fn row_key(i: u32) -> u32 {
    joaat(&format!("larp_km_row_{i}"))
}
fn desc_key(i: u32) -> u32 {
    joaat(&format!("larp_km_desc_{i}"))
}
fn section_key(g: &str) -> u32 {
    joaat(&format!("larp_km_section_{g}"))
}

/// An action's name: the title's own (`SETTINGS_CONTROLS_*`), else the
/// table's (the PC reference's `KMS_*`, or ours) in the title's language, else its
/// name made readable.
fn action_label(id: &str) -> String {
    if let Some(l) = TITLE_LABELS.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
        return l.clone();
    }
    PAGE.get(id).map_or_else(|| pretty(id), |e| say(e.en, e.pt))
}

/// The capture state (rows by index in [`ROWS`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Capture {
    Idle,
    /// "Press a key" for the row's `slot`; `armed` once every key is let go.
    Waiting { row: usize, slot: usize, armed: bool },
    /// `key` is on another binding on at the same time ([`CONFLICT_WITH`]):
    /// Enter keeps it here, Esc cancels.
    Conflict { row: usize, slot: usize, key: u32, armed: bool },
    /// Restore the defaults? Enter yes, Esc no (on the row: the title's
    /// warning screen could not be opened).
    ConfirmRestore { armed: bool },
    /// The title's warning screen asks (conflict: `Some((row, slot, key))`;
    /// restore: `None`); `armed` once the key that led here is let go (the
    /// screen gets the keys from then on).
    Dialog { conflict: Option<(usize, usize, u32)>, armed: bool, since: Instant },
    /// Done: every key is kept from the title until let go.
    Drain,
}

static CAPTURE: Mutex<Capture> = Mutex::new(Capture::Idle);
/// The other binding of a conflict (its id).
static CONFLICT_WITH: Mutex<String> = Mutex::new(String::new());

/// The bindings in conflict now (`crate::keymap::conflicts`: the same key
/// on two bindings that are on together), by id: the others' ids.
static CONFLICTS: LazyLock<Mutex<HashMap<String, Vec<String>>>> = LazyLock::new(Default::default);

fn compute_conflicts() -> usize {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let list = crate::keymap::conflicts();
    for c in &list {
        map.entry(c.first.clone()).or_default().push(c.second.clone());
        map.entry(c.second.clone()).or_default().push(c.first.clone());
    }
    let n = list.len();
    *CONFLICTS.lock().unwrap_or_else(|e| e.into_inner()) = map;
    n
}

fn conflicts_of_row(id: &str) -> Vec<String> {
    CONFLICTS.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned().unwrap_or_default()
}

/// The title's text colour tokens (its formatter `0x1b71426`: `~COLOR_<name>~`
/// by the colour table `main_colortable` (`COLOR_RED` = `0x333fc632`), `~s~`
/// back to the style's colour). `LARP_KEYMAP_CONFLICT_RED=0`: no colour.
const RED_ON: &str = "~COLOR_RED~";
const COLOR_OFF: &str = "~s~";
static CONFLICT_RED: LazyLock<bool> =
    LazyLock::new(|| std::env::var("LARP_KEYMAP_CONFLICT_RED").map_or(true, |v| v.trim() != "0"));

/// The selected slot's brackets: the screen's own selection colour (the
/// pink of the selected "PRÉVIA" option; `COLOR_PINK` = `0x561646e4` of
/// `main_colortable`), not the conflict's red.
const SELECT_ON: &str = "~COLOR_PINK~";

/// A key as the row shows it: the key's own icon by the title's inline
/// token `~INPUT_<icon number>~` (`0x1d87150`: a token that names no
/// action is an icon number, `Main_Button_<n>`; the native key icons are
/// `0x100 + VK` / `0x200 + mouse`, drawn by `larp_game::prompts`), else the
/// key's short name (no native icons).
fn key_token(key: u32) -> String {
    match larp_game::prompts::native_icon(key) {
        Some(n) => format!("~INPUT_{n}~"),
        None => key_name(key),
    }
}

/// The slot of the focused row the keys act on (0 = key 1, 1 = key 2):
/// the arrows (`INPUT_FRONTEND_LEFT`/`_RIGHT`) choose it, as the PC reference's columns.
static SELECTED_SLOT: AtomicUsize = AtomicUsize::new(0);

/// The row's columns: action | key 1 | key 2. The label is the title's rich
/// text (`IsRichText` of `settings_list_item_value`'s `TXT_Label`), which its
/// converter `0x1561fb0` turns into the text field's Flash HTML (it writes
/// `<TEXTFORMAT ...><P ALIGN ...><FONT ...>` itself and lets other `<` through):
/// a `TEXTFORMAT TABSTOPS` and a tab before each cell line the cells up.
///
/// A test run measured that the text field ignores the `TEXTFORMAT` and makes
/// each tab a line break: the default ([`Cols::Lines`]) is the name, a line
/// break and the two keys.
fn columns(name: &str, one: &str, two: &str) -> String {
    match *COLS {
        Cols::Lines => format!("{name}~n~{one}   ·   {two}"),
        Cols::B2 | Cols::B1 => {
            let (a, b) = *TABSTOPS;
            format!("<TEXTFORMAT TABSTOPS=\"[{a},{b}]\">{name}	{one}	{two}</TEXTFORMAT>")
        }
    }
}

/// A key in a cell: its icon (`b2`) or its name (`b1`, or no icon).
fn cell_key(key: u32) -> String {
    match *COLS {
        Cols::Lines | Cols::B2 => key_token(key),
        Cols::B1 => key_name(key),
    }
}

/// The selected cell, in the screen's selection colour.
fn selected(inner: &str, base: &str) -> String {
    format!("{SELECT_ON}[ {base}{inner}{SELECT_ON} ]{base}")
}

/// A row's label in the current state.
fn row_words(i: u32) -> String {
    let state = *CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    if i == RESTORE_ROW {
        return match state {
            Capture::ConfirmRestore { .. } => say(
                "Restore the default keys? Enter: yes   Esc: no",
                "Restaurar as teclas padrão? Enter: sim   Esc: não",
            ),
            // The title's own "Restaurar todas" (`MO_RDF`), read at build.
            _ => RESTORE_WORDS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| say("Restore all", "Restaurar todas")),
        };
    }
    let i = i as usize;
    let Some(id) = row_id(i) else { return String::new() };
    let label = action_label(&id);
    let k = keys_of(i);
    let others = conflicts_of_row(&id);
    let red = !others.is_empty() && *CONFLICT_RED;
    // The action's name: red with a mark in a conflict (the other action is
    // named in the description).
    let name = if others.is_empty() {
        label.clone()
    } else if red {
        format!("{RED_ON}{label}  (!){COLOR_OFF}")
    } else {
        format!("{label}  (!)")
    };
    let cell = |slot: usize| k[slot].map_or_else(|| "—".to_owned(), cell_key);
    match state {
        Capture::Waiting { row, slot, .. } if row == i => {
            let asking = selected(&say("Press a key  (Esc: cancel)", "Pressione uma tecla  (Esc: cancelar)"), COLOR_OFF);
            if slot == 0 { columns(&name, &asking, &cell(1)) } else { columns(&name, &cell(0), &asking) }
        }
        Capture::Dialog { conflict: Some((row, slot, key)), .. } if row == i => {
            let asking = selected(&format!("{} — {}", key_name(key), say("answer on screen", "responda na tela")), COLOR_OFF);
            if slot == 0 { columns(&name, &asking, &cell(1)) } else { columns(&name, &cell(0), &asking) }
        }
        Capture::Conflict { row, slot, key, .. } if row == i => {
            let asking = selected(
                &format!(
                    "{} {} {} — {}",
                    key_name(key),
                    say("is used by", "já é usada em"),
                    action_label(&CONFLICT_WITH.lock().unwrap_or_else(|e| e.into_inner())),
                    say("Enter: use here  Esc: cancel", "Enter: usar aqui  Esc: cancelar")
                ),
                COLOR_OFF,
            );
            if slot == 0 { columns(&name, &asking, &cell(1)) } else { columns(&name, &cell(0), &asking) }
        }
        _ => {
            let focused = FOCUSED.load(Ordering::Acquire) == i as i64;
            let sel = SELECTED_SLOT.load(Ordering::Acquire);
            let one = |slot: usize| if focused && slot == sel { selected(&cell(slot), COLOR_OFF) } else { cell(slot) };
            columns(&name, &one(0), &one(1))
        }
    }
}

/// The title's own words of "Restaurar todas" (looked up at build).
static RESTORE_WORDS: Mutex<Option<String>> = Mutex::new(None);

fn desc_words(i: u32) -> String {
    if i == RESTORE_ROW {
        return say(
            "Every action back to its default keys (only the differences are kept in keymappings.xml).",
            "Todas as ações voltam às teclas padrão (só as diferenças ficam no keymappings.xml).",
        );
    }
    let Some(b) = row_id(i as usize).and_then(|id| binding(&id)) else { return String::new() };
    let one = |k: Option<u32>| k.map_or_else(|| "—".to_owned(), key_name);
    let dflt = keys_text(b.defaults);
    let others = conflicts_of_row(&b.id);
    let conflict = if others.is_empty() {
        String::new()
    } else {
        format!(
            "{}(!) {}: {}{}   ·   ",
            if *CONFLICT_RED { RED_ON } else { "" },
            say("Same key as", "Mesma tecla de"),
            others.iter().map(|o| action_label(o)).collect::<Vec<_>>().join(", "),
            if *CONFLICT_RED { COLOR_OFF } else { "" }
        )
    };
    format!(
        "{conflict}{} 1: {}   ·   {} 2: {}   ·   {}: {}   ·   {} · {}   ·   {}{}",
        say("Key", "Tecla"),
        one(b.keys[0]),
        say("Key", "Tecla"),
        one(b.keys[1]),
        say("Default", "Padrão"),
        dflt,
        group_words(section_of(&b.id, &b.group)),
        b.id,
        say(
            "Enter or click: change the key · Left/Right: choose key 1 or 2 · Delete or right click: clear",
            "Enter ou clique: trocar a tecla · Setas: escolher a tecla 1 ou 2 · Delete ou botão direito: apagar"
        ),
        if crate::keymap::live() { String::new() } else { say("   (native keymap off: LARP_NATIVE_KEYMAP=1)", "   (mapa nativo desligado: LARP_NATIVE_KEYMAP=1)") }
    )
}

/// Our texts of a row, again, without a rebuild of the tab (the slot's
/// selection and the focus: the text objects read our entries' words).
fn refresh_text(i: u32) {
    // SAFETY: existing entries only (no lookup).
    unsafe {
        set_text(row_key(i), &row_words(i), false);
    }
}

/// Our texts of a row, again (after a change: the input thread).
fn refresh_row(i: u32) {
    // SAFETY: existing entries only (no lookup).
    unsafe {
        set_text(row_key(i), &row_words(i), false);
        set_text(desc_key(i), &desc_words(i), false);
    }
    if *REBUILD_ON_CHANGE {
        REBUILD.store(true, Ordering::Release);
    }
}

fn refresh_all() {
    let n = ROWS.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    for i in 0..n {
        refresh_row(i);
    }
    refresh_row(RESTORE_ROW);
}

/// The rows' pool has a free element.
fn pool_has_room() -> bool {
    peek::<usize>(base() + ROW_POOL).and_then(|pool| peek::<u32>(pool + 0x20)).is_some_and(|head| head != POOL_EMPTY)
}

fn pool_used() -> u32 {
    peek::<usize>(base() + ROW_POOL).and_then(|pool| peek::<u32>(pool + 0x10)).unwrap_or(0)
}

/// Our sections and rows into `list` (the title's functions); the rows
/// the list shows (a section counts 2, as the title counts its own), the
/// visible rows and the rows made.
///
/// # Safety
/// `list` is the list `0x239d470` is building, on the UI thread.
unsafe fn build_rows(list: usize) -> (u32, u32, u32) {
    let base = base();
    // SAFETY: the title's functions (bytes compared at install).
    let (add_section, add_row, general_info, count_visible) = unsafe {
        (
            std::mem::transmute::<usize, AddSectionFn>(base + ADD_SECTION),
            std::mem::transmute::<usize, AddPreviewRowFn>(base + ADD_PREVIEW_ROW),
            std::mem::transmute::<usize, GeneralInfoFn>(base + GENERAL_INFO),
            std::mem::transmute::<usize, CountVisibleFn>(base + COUNT_VISIBLE),
        )
    };
    let element = peek::<usize>(base + ROW_POOL).and_then(|pool| peek::<u32>(pool + POOL_ELEMENT)).unwrap_or(0);
    if element < POOL_ELEMENT_MIN {
        if say_once("pool element") {
            tracing::warn!(element, "keymap screen: K4 the rows' pool is not laid out as build 1.0.2.1's (element size): no rows");
        }
        return (0, 0, 0);
    }
    if !TITLE_LABELS_READ.swap(true, Ordering::AcqRel) {
        let mut labels = TITLE_LABELS.lock().unwrap_or_else(|e| e.into_inner());
        for (&id, e) in PAGE.iter() {
            if let Some(key) = e.title_key {
                // SAFETY: the UI thread.
                if let Some(t) = unsafe { title_text(joaat(key)).or_else(|| title_text(joaat_exact(key))) } {
                    labels.insert(id, t);
                }
            }
        }
        // SAFETY: the UI thread.
        *RESTORE_WORDS.lock().unwrap_or_else(|e| e.into_inner()) = unsafe { title_text(RESTORE_ALL_TEXT) };
        let from_table = PAGE.values().filter(|e| e.title_key.is_none()).count();
        tracing::info!(
            title_names = labels.len(),
            table = PAGE.len(),
            others = from_table,
            "keymap screen: K4 the page's names: the title's own SETTINGS_CONTROLS_* texts looked up; the others from pagina_teclas.tsv (the PC reference KMS_* or ours) in the title's language"
        );
    }
    let found = compute_conflicts();
    if say_once("conflicts first") || found > 0 {
        tracing::info!(conflicts = found, "keymap screen: K4 conflicts of the table (crate::keymap::conflicts): their rows in red (~COLOR_RED~)");
    }
    let rows = page_rows();
    if say_once("row tokens") {
        let sample: Vec<String> = rows
            .iter()
            .take(6)
            .filter_map(|r| binding(&r.id))
            .flat_map(|b| {
                (0..2).filter_map(move |slot| {
                    let key = b.keys[slot]?;
                    Some(format!("{} slot {} {} -> {}", b.id, slot + 1, crate::keymap::key_name(key), key_token(key)))
                })
            })
            .collect();
        tracing::info!(sample = %sample.join("; "), "keymap screen: K4 the rows' keys as the title's icon tokens (action, slot, key, token)");
    }
    *ROWS.lock().unwrap_or_else(|e| e.into_inner()) = rows.clone();
    // Sections in the rows' order, then the defaults row.
    let mut sections: Vec<(String, Vec<u32>)> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        match sections.last_mut() {
            Some((g, list)) if *g == r.group => list.push(i as u32),
            _ => sections.push((r.group.clone(), vec![i as u32])),
        }
    }
    sections.push((GROUP_DEFAULTS.to_owned(), vec![RESTORE_ROW]));
    let mut shown = 0u32;
    let mut visible_rows = 0u32;
    let mut made = 0u32;
    'sections: for (order, (g, members)) in sections.iter().enumerate() {
        // The section's title: the title's own text where it has one (the
        // Controls tab's preview contexts, its Camera tab), else ours.
        let key = section_text_key(g);
        let id = [key, order as u32];
        // SAFETY: the title's function with the list it is building.
        let section = unsafe { add_section(list, &id) };
        if section == 0 {
            continue;
        }
        let mut stop = false;
        for &i in members {
            if !pool_has_room() {
                if say_once("pool full") {
                    tracing::warn!(made, used = pool_used(), "keymap screen: K4 the rows' pool is full: the page stops here");
                }
                stop = true;
                break;
            }
            // SAFETY: the UI thread.
            unsafe {
                set_text(row_key(i), &row_words(i), true);
                set_text(desc_key(i), &desc_words(i), true);
            }
            if i != RESTORE_ROW && LABEL_LINES.fetch_add(1, Ordering::Relaxed) < 4 {
                tracing::info!(
                    cols = ?*COLS,
                    tabstops = ?*TABSTOPS,
                    "keymap screen: K4 row label built (rich text: TEXTFORMAT TABSTOPS, a tab before each cell): {:?}",
                    row_words(i)
                );
            }
            // SAFETY: the section the title just gave; the row is the
            // section's last after the call (`{capacity, count, rows*}`).
            // SAFETY: the title's function with the section it just gave.
            unsafe { add_row(section, row_key(i), 0, 0) };
            let n = peek::<u32>(section + 4).unwrap_or(0) as usize;
            let rows_at = peek::<usize>(section + 8).unwrap_or(0);
            let row = if n == 0 || rows_at == 0 { 0 } else { peek::<usize>(rows_at + (n - 1) * 8).unwrap_or(0) };
            let element = element as usize;
            if row == 0 || !readable(row, element) || peek::<usize>(row) != Some(base + PREVIEW_ROW_VTABLE) {
                if say_once("not a preview row") {
                    tracing::warn!(row = format_args!("{row:#x}"), "keymap screen: K4 the section's last row is not the preview row 0x239e1f0 makes: left as it is, no more rows");
                }
                stop = true;
                break;
            }
            // SAFETY: a row of the title's pool it just built; made again in
            // place as a `GeneralInfo` row by the title's constructor, its
            // vtable's `+0x38` and `+0x40` called as the title does after
            // building one, our kind where only `0x23acd20` reads.
            unsafe {
                general_info(row, row_key(i), desc_key(i));
                let vt = peek::<usize>(row).unwrap_or(0);
                if vt != base + GENERAL_INFO_VTABLE || peek::<u32>(row + ROW_TYPE) != Some(TYPE_GENERAL_INFO) {
                    if say_once("not general info") {
                        tracing::warn!(row = format_args!("{row:#x}"), "keymap screen: K4 0x239fb60 did not make a GeneralInfo row: no more rows");
                    }
                    stop = true;
                    break;
                }
                std::mem::transmute::<usize, RowCallFn>(((vt + 0x38) as *const usize).read())(row);
                std::mem::transmute::<usize, RowCallFn>(((vt + 0x40) as *const usize).read())(row);
                ((row + ROW_KIND) as *mut u32).write(KIND_OURS);
                ((row + ROW_VALUE) as *mut u32).write(i);
                // The panel: title and description, no picture box.
                ((row + ROW_INFO_BOX) as *mut u32).write(INFO_BOX_NONE);
            }
            made += 1;
        }
        // SAFETY: the section, counted as the title counts its own.
        let visible = unsafe { count_visible(section) }.max(0) as u32;
        visible_rows += visible;
        shown += 2 + visible;
        if stop {
            break 'sections;
        }
    }
    (shown, visible_rows, made)
}

static LABEL_LINES: AtomicU64 = AtomicU64::new(0);
/// The restore row's section.
const GROUP_DEFAULTS: &str = "padrao";

/// A section's text key: the title's own (looked up: it has the words) or
/// ours with our words. UI thread.
fn section_text_key(g: &str) -> u32 {
    if let Some(&(_, Some(native), ..)) = SECTIONS.iter().find(|s| s.0 == g)
        // SAFETY: the UI thread.
        && unsafe { title_text(native) }.is_some()
    {
        return native;
    }
    let words = if g == GROUP_DEFAULTS { say("Default keys", "Teclas padrão") } else { group_words(g) };
    // SAFETY: the UI thread.
    unsafe { set_text(section_key(g), &words.to_uppercase(), true) };
    section_key(g)
}

/// `0x239d470`'s Controls branch: `0x239e120(list, &{0x20718561 "PRÉVIA",
/// ..})` at `0x239d6f7`, the section of the 8 preview rows.
const PREVIEW_SECTION_SITE: usize = 0x0239_d6f7;
const PREVIEW_SECTION_SITE_CODE: [u8; 5] = [0xe8, 0x24, 0x0a, 0x00, 0x00];
const PREVIEW_SECTION_TEXT: u32 = 0x2071_8561;
/// A row's info box (`0x239ef50`).
const ROW_INFO_BOX: usize = 0x24;

/// What the Controls list got of ours in this build (shown, visible, made).
static CONTROLS_ADDED: Mutex<Option<(u32, u32, u32)>> = Mutex::new(None);
static BUTTON_LINES: AtomicU64 = AtomicU64::new(0);

type ButtonCtorFn = unsafe extern "C" fn(usize) -> usize;

/// Our `Button` row "Mapeamento do teclado" at the end of the list's last
/// section (the Controls tab's "CONTROL SCHEME" of the settings tree),
/// right above "PRÉVIA": a row of the title's pool (`0x239e1f0`) built again
/// in place by the title's `Button` constructor `0x239fa00`, its label,
/// description and info box ours, its `Transition` our link ([`PAGE_LINK`]).
/// The rows the list shows more (shown, visible, made).
///
/// # Safety
/// `list` is the list `0x239d470` is building, on the UI thread.
unsafe fn add_button(list: usize) -> (u32, u32, u32) {
    let base = base();
    learn_title_language();
    // The label: the title's own "Mouse e teclado" (one line;'s
    // "Mapeamento do teclado" took two), else ours. The description: the PC reference
    // PC's own words (`MO_KEY_MAPPING_DESC` of its `settings.yldb`).
    // SAFETY: the UI thread.
    let label = unsafe {
        set_text(BUTTON_DESC, &say("Customize keyboard and mouse mapping.", "Personalize o mapeamento do teclado e do mouse."), true);
        if title_text(BUTTON_TITLE_TEXT).is_some() {
            BUTTON_TITLE_TEXT
        } else {
            set_text(BUTTON_TEXT, &say("Keyboard and mouse", "Teclado e mouse"), true);
            BUTTON_TEXT
        }
    };
    let count = peek::<u32>(list + LIST_SECTION_COUNT).unwrap_or(0) as usize;
    let sections = peek::<usize>(list + LIST_SECTIONS).unwrap_or(0);
    let mut shown = 0;
    let section = if count == 0 || sections == 0 || count > 64 || !readable(sections, count * SECTION_SIZE) {
        // No section of the tree: one of ours.
        // SAFETY: the UI thread.
        let key = unsafe {
            set_text(section_key("teclado"), &say("KEYBOARD AND MOUSE", "TECLADO E MOUSE"), true);
            section_key("teclado")
        };
        shown += 2;
        // SAFETY: the title's function with the list it is building.
        unsafe { std::mem::transmute::<usize, AddSectionFn>(base + ADD_SECTION)(list, &[key, 0]) }
    } else {
        sections + (count - 1) * SECTION_SIZE
    };
    if section == 0 || !pool_has_room() {
        return (0, 0, 0);
    }
    // SAFETY: the title's function with a section of the list it is building.
    unsafe { std::mem::transmute::<usize, AddPreviewRowFn>(base + ADD_PREVIEW_ROW)(section, BUTTON_TEXT, 0, 0) };
    let n = peek::<u32>(section + 4).unwrap_or(0) as usize;
    let rows_at = peek::<usize>(section + 8).unwrap_or(0);
    let row = if n == 0 || rows_at == 0 { 0 } else { peek::<usize>(rows_at + (n - 1) * 8).unwrap_or(0) };
    let element = peek::<usize>(base + ROW_POOL).and_then(|pool| peek::<u32>(pool + POOL_ELEMENT)).unwrap_or(0) as usize;
    if row == 0 || element < POOL_ELEMENT_MIN as usize || !readable(row, element) || peek::<usize>(row) != Some(base + PREVIEW_ROW_VTABLE) {
        if say_once("button not a preview row") {
            tracing::warn!(row = format_args!("{row:#x}"), "keymap screen: K4 the button's row is not the preview row 0x239e1f0 makes: left as it is");
        }
        return (shown, 1, 0);
    }
    // SAFETY: a row of the title's pool it just built (class checked, the
    // pool's element holds the `Button` class, 0x58 bytes), built again by
    // the title's `Button` constructor; its vtable's `+0x38`/`+0x40` called
    // as the title does after building a row (`0x239e2f0`).
    unsafe {
        std::mem::transmute::<usize, ButtonCtorFn>(base + BUTTON_CTOR)(row);
        let vt = peek::<usize>(row).unwrap_or(0);
        if vt != base + BUTTON_VTABLE || peek::<u32>(row + ROW_TYPE) != Some(TYPE_BUTTON) {
            if say_once("not a button") {
                tracing::warn!(row = format_args!("{row:#x}"), "keymap screen: K4 0x239fa00 did not make a Button row");
            }
            return (shown, 1, 0);
        }
        ((row + ROW_LABEL) as *mut u32).write(label);
        ((row + ROW_DESCRIPTION) as *mut u32).write(BUTTON_DESC);
        ((row + ROW_INFO_BOX) as *mut u32).write(INFO_BOX_NONE);
        ((row + ROW_LOCK_CHECKS) as *mut u32).write(0);
        ((row + BUTTON_TRANSITION) as *mut u32).write(PAGE_LINK);
        std::mem::transmute::<usize, RowCallFn>(((vt + 0x38) as *const usize).read())(row);
        std::mem::transmute::<usize, RowCallFn>(((vt + 0x40) as *const usize).read())(row);
    }
    if BUTTON_LINES.fetch_add(1, Ordering::Relaxed) < 3 {
        tracing::info!(
            row = format_args!("{row:#x}"),
            label = format_args!("{label:#010x}"),
            state = peek::<u8>(row + 0x38).unwrap_or(0xff),
            enabled = peek::<u8>(row + 0x39).unwrap_or(0xff),
            section_index = count.saturating_sub(1),
            link = format_args!("{PAGE_LINK:#010x}"),
            "keymap screen: K4 button put in the Controls tab above PRÉVIA: the title's Button row (0x239fa00, vtable 0x61c5da0), Transition = our link, lock checks 0 (unlocked), no picture box"
        );
    }
    (shown + 1, 1, 1)
}

/// At `0x239d6f7`: in the Controls tab, our button goes in first, so it
/// comes before the title's "PRÉVIA" (after its "CONTROL SCHEME"
/// section of the tree); then the title's call. As the PC reference: only while the
/// keyboard or mouse is in use (`LARP_KEYMAP_BUTTON=sempre`: always).
unsafe extern "C" fn preview_section_site(list: usize, id: *const [u32; 2]) -> usize {
    let base = base();
    let ours = *TAB_ON
        && ACTIVE.load(Ordering::Acquire)
        && list != 0
        && peek::<u32>(list + LIST_TAB) == Some(CONTROLS_TAB)
        && peek::<u32>(id as usize) == Some(PREVIEW_SECTION_TEXT)
        && (*BUTTON_ALWAYS || keyboard_in_use());
    ROWS_IN_CONTROLS.store(ours, Ordering::Release);
    if ours {
        // SAFETY: the list `0x239d470` is building, on its thread.
        let added = unsafe { add_button(list) };
        *CONTROLS_ADDED.lock().unwrap_or_else(|e| e.into_inner()) = Some(added);
    }
    // SAFETY: the title's function with its caller's arguments.
    unsafe { std::mem::transmute::<usize, AddSectionFn>(base + ADD_SECTION)(list, id) }
}

/// At `0x239dc4f`: for our tab, our rows before the title sets the count.
unsafe extern "C" fn count_site(list: usize, count: u32) -> u64 {
    let base = base();
    let mut count = count;
    let controls_added = CONTROLS_ADDED.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((shown, visible, made)) = controls_added
        && peek::<u32>(list + LIST_TAB) == Some(CONTROLS_TAB)
    {
        // The title's count is its rows (preset, "PRÉVIA" and its 8) minus
        // one; ours (sections count 2 each) are added to it.
        let before = count;
        let title_rows = if count == 0 { 0 } else { count + 1 };
        let total = title_rows + shown;
        count = total.saturating_sub(1) + u32::from(total < 2);
        BUILT_VISIBLE.store(visible, Ordering::Release);
        let build = BUILDS.fetch_add(1, Ordering::Relaxed) + 1;
        if build <= 3 || build % 20 == 0 {
            tracing::info!(
                build,
                rows = made,
                visible,
                count_before = before,
                count,
                pool_used = pool_used(),
                keymap_live = crate::keymap::live(),
                "keymap screen: K4 the Controls tab's count with our button (0x230f020, 0x5a0eca0)"
            );
        }
    } else if (*OWN_TAB || PAGE_ACTIVE.load(Ordering::Acquire))
        && ACTIVE.load(Ordering::Acquire)
        && list != 0
        // SAFETY: the list being built (its tab id).
        && peek::<u32>(list + LIST_TAB) == Some(TAB_ID)
    {
        // SAFETY: the list `0x239d470` is building, on its thread.
        let (shown, visible, made) = unsafe { build_rows(list) };
        // The title's own sum for this tab is 0 (no tree node has its id).
        let before = count;
        count = shown.saturating_sub(1) + u32::from(shown < 2);
        BUILT_VISIBLE.store(visible, Ordering::Release);
        let build = BUILDS.fetch_add(1, Ordering::Relaxed) + 1;
        let sections = peek::<u32>(list + LIST_SECTION_COUNT).unwrap_or(0);
        if build <= 3 || build % 20 == 0 {
            tracing::info!(
                build,
                sections,
                rows = made,
                visible,
                count_before = before,
                count,
                pool_used = pool_used(),
                keymap_live = crate::keymap::live(),
                "keymap screen: K4 list of the keyboard page built: sections (subheaders) and GeneralInfo rows by the title's 0x239e120/0x239e1f0/0x239fb60"
            );
        }
    } else {
        BUILT_VISIBLE.store(u32::MAX, Ordering::Release);
    }
    // SAFETY: the title's function with its caller's list.
    unsafe { std::mem::transmute::<usize, SetCountFn>(base + SET_COUNT)(list, count) }
}

/// At `0x239dc63`: our tab's rows made in code, as the title passes its own.
unsafe extern "C" fn synth_site(at: usize, rows: u32, zero: u32) -> u64 {
    let ours = BUILT_VISIBLE.swap(u32::MAX, Ordering::AcqRel);
    let rows = if ours != u32::MAX { rows + ours } else { rows };
    // SAFETY: the title's function with its caller's arguments.
    unsafe { std::mem::transmute::<usize, SetSynthFn>(base() + SET_SYNTH)(at, rows, zero) }
}

type FlowLinkFn = unsafe extern "C" fn(usize, u32) -> u8;
type ListBuildFn = unsafe extern "C" fn(usize, *const u32) -> u64;

/// At `0x230bbba` (an activation's `FlowOp` sends its link): our button's
/// link opens the page, and the screen's `back` while the page is shown
/// closes it (back to the Controls tab, as the PC reference's page goes back to its
/// list); both done by the screen's next update. Any other link goes to the
/// title's `0x4043390`.
unsafe extern "C" fn link_site(ctx: usize, link: u32) -> u8 {
    if ACTIVE.load(Ordering::Acquire) {
        if link == PAGE_LINK {
            PAGE_OPEN.store(true, Ordering::Release);
            tracing::info!(link = format_args!("{link:#010x}"), "keymap screen: K4 the button's link (FlowOp at 0x230bbba): the page opens");
            return 1;
        }
        if link == BACK_LINK
            && PAGE_ACTIVE.load(Ordering::Acquire)
            && TAB_SHOWN.load(Ordering::Acquire)
            && matches!(*CAPTURE.lock().unwrap_or_else(|e| e.into_inner()), Capture::Idle | Capture::Drain)
        {
            PAGE_CLOSE.store(true, Ordering::Release);
            tracing::info!("keymap screen: K4 back on the page (FlowOp link back at 0x230bbba): back to the Controls tab, the settings stay open");
            return 1;
        }
    }
    // SAFETY: the title's function (or the detour in front of it) with its
    // caller's arguments.
    unsafe { std::mem::transmute::<usize, FlowLinkFn>(base() + FLOW_LINK)(ctx, link) }
}

/// At `0x239d3de` (the tab rebuild `0x239d1b0` builds the current tab's
/// list): with the page open, the Controls tab's list is built with our id
/// ([`count_site`] puts the page's sections and rows in it). The title's
/// own layout of the tab (`CONTROLS`) stays.
unsafe extern "C" fn tab_build_site(list: usize, tab: *const u32) -> u64 {
    let ours = PAGE_ACTIVE.load(Ordering::Acquire) && ACTIVE.load(Ordering::Acquire) && peek::<u32>(tab as usize) == Some(CONTROLS_TAB);
    let id = TAB_ID;
    let arg = if ours { &id as *const u32 } else { tab };
    // SAFETY: the title's function (or the detour in front of it) with its
    // caller's list and a tab id it reads.
    unsafe { std::mem::transmute::<usize, ListBuildFn>(base() + LIST_BUILD)(list, arg) }
}

static LAST_FOCUSED: AtomicI64 = AtomicI64::new(-2);

/// In place of `0x2350ff0`: the title's update, then the focused row of our
/// tab and a rebuild asked for.
unsafe extern "C" fn screen_update_hook(screen: usize) -> u64 {
    let original = ORIGINAL_SCREEN_UPDATE.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached.
    let r = unsafe { std::mem::transmute::<usize, ScreenUpdateFn>(original)(screen) };
    if screen == 0 || !ACTIVE.load(Ordering::Acquire) || !(*TAB_ON || *OWN_TAB) {
        return r;
    }
    let base = base();
    let provider = screen + SCREEN_PROVIDER;
    let list = provider + PROVIDER_LIST;
    // The screen's provider and list (fields the title reads the same way).
    let (Some(mut tab), Some(mut index)) = (peek::<u32>(list + LIST_TAB), peek::<u32>(provider + PROVIDER_FOCUSED)) else { return r };
    // The page: opened by our button's link, closed by `back` ([`link_site`]),
    // and left when the screen shows another tab (LB/RB).
    if PAGE_ACTIVE.load(Ordering::Acquire) && tab != TAB_ID && tab != CONTROLS_TAB {
        PAGE_ACTIVE.store(false, Ordering::Release);
        tracing::info!(tab = format_args!("{tab:#010x}"), "keymap screen: K4 page left: the screen shows another tab");
    }
    let open = PAGE_OPEN.swap(false, Ordering::AcqRel);
    let close = PAGE_CLOSE.swap(false, Ordering::AcqRel);
    if (open && tab == CONTROLS_TAB && !PAGE_ACTIVE.load(Ordering::Acquire)) || (close && PAGE_ACTIVE.load(Ordering::Acquire)) {
        PAGE_ACTIVE.store(open, Ordering::Release);
        REBUILD.store(false, Ordering::Release);
        // SAFETY: the title's rebuild of the current tab (Controls), with its
        // provider, on the UI thread inside the screen's update; its list
        // build at `0x239d3de` takes our id while the page is open.
        unsafe { std::mem::transmute::<usize, BuildTabFn>(base + BUILD_TAB)(provider) };
        let after = peek::<u32>(list + LIST_TAB).unwrap_or(0);
        tracing::info!(
            list_tab = format_args!("{after:#010x}"),
            focused = peek::<u32>(provider + PROVIDER_FOCUSED).unwrap_or(u32::MAX),
            rows = ROWS.lock().unwrap_or_else(|e| e.into_inner()).len(),
            "keymap screen: K4 page {} by the title's 0x239d1b0 ({})",
            if open { "opened" } else { "closed" },
            if open { "the Controls tab's list built with our id" } else { "the Controls tab again, with the button" }
        );
        tab = after;
        index = peek::<u32>(provider + PROVIDER_FOCUSED).unwrap_or(index);
    }
    let controls = tab == CONTROLS_TAB;
    CURRENT_TAB.store(tab, Ordering::Release);
    // The page keeps the Controls tab's preview on the right (its layout is
    // the tab's): its cells keep the keys' icons too (a test run: with the
    // page open they showed the pad's LB, D-pad and B again).
    CONTROLS_SHOWN.store(controls || (tab == TAB_ID && PAGE_ACTIVE.load(Ordering::Acquire)), Ordering::Release);
    // The Controls tab follows the device, as the PC reference's button: with the
    // keyboard or mouse, without it with the pad (a rebuild once the change
    // held for half a second, never during a capture).
    if controls && *TAB_ON && !*BUTTON_ALWAYS {
        let want = keyboard_in_use();
        let mut since = DEVICE_DIFFERS_SINCE.lock().unwrap_or_else(|e| e.into_inner());
        if want != ROWS_IN_CONTROLS.load(Ordering::Acquire) {
            let t = *since.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_millis(500) && matches!(*CAPTURE.lock().unwrap_or_else(|e| e.into_inner()), Capture::Idle) {
                *since = None;
                REBUILD.store(true, Ordering::Release);
                tracing::info!(keyboard = want, "keymap screen: K4 the device in use changed: the Controls tab is built again (button {})", if want { "in" } else { "out" });
            }
        } else {
            *since = None;
        }
    }
    let shown = tab == TAB_ID;
    if TAB_SHOWN.swap(shown, Ordering::AcqRel) != shown {
        tracing::info!(shown, "keymap screen: K4 the keyboard page is {}", if shown { "shown" } else { "left" });
    }
    if !shown {
        FOCUSED.store(NONE, Ordering::Release);
        RESTORE_BEHAVIOUR.store(0, Ordering::Release);
        if controls && REBUILD.swap(false, Ordering::AcqRel) {
            // SAFETY: the title's rebuild of the current tab, with its
            // provider, on the UI thread inside the screen's update.
            unsafe { std::mem::transmute::<usize, BuildTabFn>(base + BUILD_TAB)(provider) };
        }
        return r;
    }
    if DIALOG_REQUEST.swap(false, Ordering::AcqRel) {
        let conflict = match *CAPTURE.lock().unwrap_or_else(|e| e.into_inner()) {
            Capture::Dialog { conflict, .. } => conflict,
            _ => None,
        };
        if let Some((row, _, key)) = conflict {
            set_warning_texts(row, key);
            WARNING_OURS.store(true, Ordering::Release);
        }
        match open_warning(base) {
            Ok(()) => tracing::info!(
                conflict = conflict.is_some(),
                "keymap screen: K4 the title's warning screen opened by restoreDefaultsHotkey's own activation (0x2329e60)"
            ),
            Err(why) => {
                WARNING_OURS.store(false, Ordering::Release);
                DIALOG_FAILED.store(true, Ordering::Release);
                tracing::info!(why, "keymap screen: K4 the title's warning screen could not be opened: the question goes on the row");
            }
        }
    }
    if REBUILD.swap(false, Ordering::AcqRel) {
        // SAFETY: the title's rebuild of the current tab, with its provider,
        // on the UI thread inside the screen's update.
        unsafe { std::mem::transmute::<usize, BuildTabFn>(base + BUILD_TAB)(provider) };
        let after = peek::<u32>(provider + PROVIDER_FOCUSED).unwrap_or(u32::MAX);
        if say_once("rebuild") || after != index {
            tracing::info!(focused_before = index, focused_after = after, "keymap screen: K4 the tab was rebuilt by the title's 0x239d1b0 (focus kept if both are equal)");
        }
    }
    let mut row = 0usize;
    let mut a = 0u64;
    let mut b = 0u32;
    // SAFETY: the title's lookup of a list row by index, as `0x23acd20`.
    let found = unsafe { std::mem::transmute::<usize, RowAtFn>(base + ROW_AT)(list, index, &mut row, &mut a, &mut b) } != 0;
    let focused = if found
        && row != 0
        && peek::<usize>(row) == Some(base + GENERAL_INFO_VTABLE)
        && peek::<u32>(row + ROW_KIND) == Some(KIND_OURS)
    {
        peek::<u32>(row + ROW_VALUE).map_or(NONE, i64::from)
    } else {
        NONE
    };
    FOCUSED.store(focused, Ordering::Release);
    let before_focus = LAST_FOCUSED.swap(focused, Ordering::Relaxed);
    if before_focus != focused {
        SELECTED_SLOT.store(0, Ordering::Release);
        if before_focus >= 0 {
            refresh_text(before_focus as u32);
        }
        if focused >= 0 {
            refresh_text(focused as u32);
        }
    }
    if before_focus != focused && focused != NONE {
        let what = if focused == i64::from(RESTORE_ROW) { "restore defaults".to_owned() } else { row_id(focused as usize).unwrap_or_default() };
        tracing::info!(index, row = what, "keymap screen: K4 focused row");
    }
    r
}

type PoolSizeFn = unsafe extern "C" fn(usize, u32, u32, u32) -> u32;

/// At `0x5b03878`: the rows' pool's size from the game config, at least
/// [`ROW_POOL_WANTED`] (the title's own pool, made bigger at its creation)
/// while the keyboard rows are on (they do not fit in the config's 80 next
/// to another list).
unsafe extern "C" fn pool_size_site(table: usize, buckets: u32, hash: u32, default: u32) -> u32 {
    // SAFETY: the title's lookup with its caller's arguments.
    let size = unsafe { std::mem::transmute::<usize, PoolSizeFn>(base() + POOL_SIZE_LOOKUP)(table, buckets, hash, default) };
    if hash != POOL_SIZE_HASH || size >= ROW_POOL_WANTED {
        return size;
    }
    let because: Vec<&str> = [
        ("LARP_KEYMAP_ROWS", *TAB_ON),
        ("LARP_KEYMAP_TAB", *OWN_TAB),
        ("LARP_KEYMAP_SCREEN", *MODE != Mode::Off),
    ]
    .into_iter()
    .filter_map(|(var, on)| on.then_some(var))
    .collect();
    if because.is_empty() {
        return size;
    }
    tracing::info!("pool for settings rows: config={size} size={ROW_POOL_WANTED} because={}", because.join(","));
    ROW_POOL_WANTED
}

type StateFn = unsafe extern "C" fn(usize) -> u64;
type SetLinkFn = unsafe extern "C" fn(usize, u32) -> u64;

/// In place of `StateRestoreDefaultSettings`'s enter: with the keyboard tab
/// shown, the title's own flow (hotkey, warning screen, yes) restores the
/// page's bindings, then takes its link as the title does.
unsafe extern "C" fn restore_state_hook(state: usize) -> u64 {
    let base = base();
    let ours = state != 0
        && ACTIVE.load(Ordering::Acquire)
        && (*TAB_ON || *OWN_TAB)
        && TAB_SHOWN.load(Ordering::Acquire)
        // The state object the flow hands its own enter (its vtable).
        && peek::<usize>(state) == Some(base + RESTORE_STATE_VTABLE);
    if !ours {
        let original = ORIGINAL_RESTORE_STATE.load(Ordering::Acquire);
        // SAFETY: the detour stored the copy before the hook could be reached.
        return unsafe { std::mem::transmute::<usize, StateFn>(original)(state) };
    }
    let asked = {
        let mut state = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
        let asked = match *state {
            Capture::Dialog { conflict, .. } => Some(conflict),
            _ => None,
        };
        if asked.is_some() {
            *state = Capture::Drain;
        }
        asked
    };
    WARNING_OURS.store(false, Ordering::Release);
    match asked {
        Some(Some((row, slot, key))) => {
            let other = CONFLICT_WITH.lock().unwrap_or_else(|e| e.into_inner()).clone();
            tracing::info!(row = %row_id(row).unwrap_or_default(), key = %crate::keymap::key_name(key), other = %other, "keymap screen: K4 conflict answered yes on the title's warning screen");
            set_slot(row, slot, Some(key), Some(other));
        }
        _ => {
            crate::keymap::reset_all();
            tracing::info!("keymap screen: K4 every binding back to its default keys by the title's restore flow (warning screen TITLE_RESTORE_DEFAULT_SETTINGS, yes)");
            after_change();
            refresh_all();
            if CURRENT_TAB.load(Ordering::Acquire) == CONTROLS_TAB {
                // The Controls tab's own settings are restored by the title
                // as always (its event and its link).
                let original = ORIGINAL_RESTORE_STATE.load(Ordering::Acquire);
                // SAFETY: the detour stored the copy before the hook could be reached.
                return unsafe { std::mem::transmute::<usize, StateFn>(original)(state) };
            }
        }
    }
    // SAFETY: the title's function the state's enter ends with, on the
    // state the flow is in (vtable checked above), on the flow's thread.
    unsafe { std::mem::transmute::<usize, SetLinkFn>(base + STATE_SET_LINK)(state, RESTORE_STATE_NEXT) }
}

type HotkeyFn = unsafe extern "C" fn(usize, usize) -> u64;
type ActivateFn = unsafe extern "C" fn(usize, usize, u32) -> u64;

/// The last message seen (the same message goes to every hotkey behaviour).
static LAST_MESSAGE: Mutex<(usize, Option<Instant>)> = Mutex::new((0, None));

/// In place of the hotkey behaviours' message handler: notes the screen's
/// `restoreDefaultsHotkey` and, with the keyboard tab shown, the messages
/// `CustomizeInputs`/`DeleteInputMapping`/`CancelInputMapping` the title
/// makes and no behaviour of the screen takes (their handler, ours); then
/// the title's handler.
unsafe extern "C" fn hotkey_hook(behaviour: usize, message: usize) -> u64 {
    let base = base();
    if ACTIVE.load(Ordering::Acquire) && (*TAB_ON || *OWN_TAB) && peek::<usize>(behaviour) == Some(base + HOTKEY_VTABLE) {
        if peek::<u32>(behaviour + HOTKEY_MESSAGE_TYPE).is_some_and(|t| RESET_DEFAULTS_TYPES.contains(&t))
            && RESTORE_BEHAVIOUR.swap(behaviour, Ordering::AcqRel) != behaviour
        {
            tracing::info!(behaviour = format_args!("{behaviour:#x}"), "keymap screen: K4 the screen's restoreDefaultsHotkey seen (its warning screen asks the conflicts)");
        }
        if TAB_SHOWN.load(Ordering::Acquire)
            && let Some(vt) = peek::<usize>(message)
            && let Some(&(class, _)) = MSG_ISA.iter().find(|&&(v, _)| base + v == vt)
        {
            let mut last = LAST_MESSAGE.lock().unwrap_or_else(|e| e.into_inner());
            let fresh = last.0 != message || last.1.is_none_or(|t| t.elapsed() > Duration::from_millis(100));
            *last = (message, Some(Instant::now()));
            drop(last);
            if fresh {
                let (bit, name) = match class {
                    MSG_CUSTOMIZE_VTABLE => (NATIVE_CUSTOMIZE, "uiInputMessageCustomizeInputs"),
                    MSG_DELETE_VTABLE => (NATIVE_DELETE, "uiInputMessageDeleteInputMapping"),
                    _ => (NATIVE_CANCEL, "uiInputMessageCancelInputMapping"),
                };
                NATIVE_MESSAGES.fetch_or(bit, Ordering::AcqRel);
                tracing::info!(message = name, "keymap screen: K4 the title's message for the keyboard tab (input context SETTINGS)");
            }
        }
    }
    let original = ORIGINAL_HOTKEY.load(Ordering::Acquire);
    // SAFETY: the detour stored the copy before the hook could be reached.
    unsafe { std::mem::transmute::<usize, HotkeyFn>(original)(behaviour, message) }
}

/// Opens the title's warning screen of the restore flow, as the screen's
/// `restoreDefaultsHotkey` does (UI thread, the screen's update).
fn open_warning(base: usize) -> Result<(), &'static str> {
    let behaviour = RESTORE_BEHAVIOUR.load(Ordering::Acquire);
    if behaviour == 0 {
        return Err("the screen's restoreDefaultsHotkey not seen yet");
    }
    if peek::<usize>(behaviour) != Some(base + HOTKEY_VTABLE)
        || !peek::<u32>(behaviour + HOTKEY_MESSAGE_TYPE).is_some_and(|t| RESET_DEFAULTS_TYPES.contains(&t))
    {
        RESTORE_BEHAVIOUR.store(0, Ordering::Release);
        return Err("the restoreDefaultsHotkey seen is gone");
    }
    if peek::<u8>(behaviour + HOTKEY_ON) != Some(1) {
        return Err("the title has restoreDefaultsHotkey off on this tab (RestoreAllDefaultsEnabled)");
    }
    let owner = peek::<usize>(behaviour + HOTKEY_OWNER).ok_or("no owner")?;
    let screen = peek::<usize>(owner + OWNER_SCREEN).ok_or("no screen")?;
    if peek::<u8>(screen + SCREEN_ON) != Some(1) {
        return Err("the screen is not on");
    }
    // SAFETY: the title's activation of a hotkey behaviour (bytes compared
    // at install), with the arguments its own handler passes, on the UI
    // thread (the settings screen's update).
    unsafe { std::mem::transmute::<usize, ActivateFn>(base + ACTIVATE)(behaviour, screen, ACTIVATE_FLAGS) };
    Ok(())
}

/// The warning screen's texts for a conflict (UI thread).
fn set_warning_texts(row: usize, key: u32) {
    let other = CONFLICT_WITH.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let action = row_id(row).map_or_else(String::new, |id| action_label(&id));
    let title = say("Key already in use", "Tecla já em uso");
    let body = format!(
        "{} {} {}. {} {}? {}",
        key_name(key),
        say("is already used by", "já é usada em"),
        action_label(&other),
        say("Use it for", "Usar em"),
        action,
        say("It will be taken from the other action.", "Ela será tirada da outra ação.")
    );
    for k in WARNING_TITLE_KEYS {
        // SAFETY: the UI thread.
        unsafe { set_text(k, &title, true) };
    }
    for k in WARNING_BODY_KEYS {
        // SAFETY: the UI thread.
        unsafe { set_text(k, &body, true) };
    }
}

/// The page takes the keys now (capture, a question on the row, or until
/// they are let go): the menu cursor should not click either (for
/// `crate::menupointer`).
pub fn capturing() -> bool {
    !matches!(
        *CAPTURE.lock().unwrap_or_else(|e| e.into_inner()),
        Capture::Idle | Capture::Dialog { armed: true, .. }
    )
}

/// A click on one of the page's rows (`crate::menupointer`): `row` is the
/// row's value (`+0x4c` of our rows, [`row_of`]), `slot` 0 = key 1 (the left
/// half of the row), 1 = key 2 (the right half). Starts "press a key" for
/// that slot, as Enter / Shift+Enter; the restore row asks to restore. False
/// when the page is not shown or busy.
pub fn click(row: u32, slot: usize) -> bool {
    if !ACTIVE.load(Ordering::Acquire) || !TAB_SHOWN.load(Ordering::Acquire) || slot > 1 {
        return false;
    }
    let mut state = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    if *state != Capture::Idle {
        return false;
    }
    if row == RESTORE_ROW {
        DIALOG_FAILED.store(false, Ordering::Release);
        DIALOG_REQUEST.store(true, Ordering::Release);
        *state = Capture::Dialog { conflict: None, armed: false, since: Instant::now() };
    } else if (row as usize) < ROWS.lock().unwrap_or_else(|e| e.into_inner()).len() {
        *state = Capture::Waiting { row: row as usize, slot, armed: false };
    } else {
        return false;
    }
    drop(state);
    tracing::info!(row, slot = slot + 1, "keymap screen: K4 row clicked (crate::menupointer): press a key for that slot");
    refresh_row(row);
    true
}

/// The click on the focused row of ours (`fraction`: the cursor's place
/// across the row, 0 left .. 1 right): left half = key 1, right half = key 2.
pub fn click_focused(fraction: f32) -> bool {
    let focused = FOCUSED.load(Ordering::Acquire);
    if focused == NONE {
        return false;
    }
    click(focused as u32, slot_at(fraction))
}

/// The key a click across a row of the page goes to (`fraction`: 0 left ..
/// 1 right): the cells are at the label's tab stops, so key 2 from
/// `LARP_KEYMAP_CELL_SPLIT` (default 0.75) on, key 1 before. For
/// `crate::menupointer` in place of "the right half".
pub fn slot_at(fraction: f32) -> usize {
    usize::from(fraction >= *CELL_SPLIT)
}

/// A right click on one of the page's rows (`crate::menupointer`): clears
/// that slot (left half = key 1, right half = key 2), as Delete does on the
/// selected slot. False when the page is not shown or busy.
pub fn clear_click(row: u32, slot: usize) -> bool {
    if !ACTIVE.load(Ordering::Acquire) || !TAB_SHOWN.load(Ordering::Acquire) || slot > 1 || row == RESTORE_ROW {
        return false;
    }
    if *CAPTURE.lock().unwrap_or_else(|e| e.into_inner()) != Capture::Idle
        || row as usize >= ROWS.lock().unwrap_or_else(|e| e.into_inner()).len()
    {
        return false;
    }
    tracing::info!(row, slot = slot + 1, "keymap screen: K4 row right-clicked (crate::menupointer): that key cleared");
    set_slot(row as usize, slot, None, None);
    true
}

/// The right click on the focused row of ours (`fraction` across the row).
pub fn clear_click_focused(fraction: f32) -> bool {
    let focused = FOCUSED.load(Ordering::Acquire);
    focused != NONE && clear_click(focused as u32, slot_at(fraction))
}

/// The value of one of our rows (a list row object of the title's), for
/// [`click`]; `None` for any other row (class and kind checked).
pub fn row_of(row: usize) -> Option<u32> {
    let base = base();
    if base == 0 || peek::<usize>(row)? != base + GENERAL_INFO_VTABLE || peek::<u32>(row + ROW_KIND)? != KIND_OURS {
        return None;
    }
    peek::<u32>(row + ROW_VALUE)
}

/// The keys of an action in the native table (`crate::keymap`), else `fallback`.
fn action_keys(id: &str, fallback: u32) -> Vec<u32> {
    match binding(id) {
        Some(b) if b.keys.iter().any(Option::is_some) => b.keys.iter().flatten().copied().collect(),
        _ => vec![fallback],
    }
}

// ---------------------------------------------------------------------------
// K4: the keys (each input poll, `crate::modules::gameinput`).
// ---------------------------------------------------------------------------

static HELD: Mutex<[bool; 256]> = Mutex::new([false; 256]);
/// The mouse buttons held at the last poll (bit per `MOUSE_LEFT + i`).
static HELD_MOUSE: AtomicU32 = AtomicU32::new(0);
/// The mouse buttons as the engine names them: (virtual key, parameter).
const MOUSE_BUTTONS: [(i32, u32); 5] = [(0x01, 0x1000), (0x02, 0x1001), (0x04, 0x1002), (0x05, 0x1003), (0x06, 0x1004)];
const MOUSE_WHEEL_UP: u32 = 0x1008;
const MOUSE_WHEEL_DOWN: u32 = 0x1009;

/// The mouse buttons held now (the window's buttons, as Windows has them).
fn mouse_down() -> u32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    let mut bits = 0;
    for (i, &(vk, _)) in MOUSE_BUTTONS.iter().enumerate() {
        // SAFETY: a plain query of the key state.
        if unsafe { GetAsyncKeyState(vk) } < 0 {
            bits |= 1 << i;
        }
    }
    bits
}

fn normal(vk: u8) -> u32 {
    match vk {
        0x10 => LSHIFT,
        0x11 => LCONTROL,
        0x12 => 0xa4,
        k => u32::from(k),
    }
}

/// The input poll's keys (virtual keys held now). True while the page
/// takes the keys (capture, confirmation, until let go): the title gets
/// none from this poll.
pub fn poll(keys: impl Iterator<Item = u8>) -> bool {
    if *MODE != Mode::On || !(*TAB_ON || *OWN_TAB) || !ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let mut now = [false; 256];
    let mut any = false;
    for k in keys {
        now[normal(k) as usize & 0xff] = true;
        any = true;
    }
    let mut pressed: Vec<u32> = {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        let p = (0..256u32).filter(|&k| now[k as usize] && !held[k as usize]).collect();
        *held = now;
        p
    };
    // The mouse (the PC reference's "press a key" takes its buttons and wheel too).
    let mouse = mouse_down();
    let mouse_before = HELD_MOUSE.swap(mouse, Ordering::Relaxed);
    any |= mouse != 0;
    for (i, &(_, param)) in MOUSE_BUTTONS.iter().enumerate() {
        if mouse & !mouse_before & (1 << i) != 0 {
            pressed.push(param);
        }
    }
    let shift = now[LSHIFT as usize] || now[RSHIFT as usize];
    let native = NATIVE_MESSAGES.swap(0, Ordering::AcqRel);
    // The keys of the title's own actions (the native table): customize =
    // `INPUT_FRONTEND_ACCEPT` (or the title's `CustomizeInputs` message),
    // delete = `INPUT_FRONTEND_DELETE` (or `DeleteInputMapping`), cancel the
    // capture = `INPUT_FRONTEND_KEYMAPPING_CANCEL` (or `CancelInputMapping`),
    // the warning screen's no = `INPUT_FRONTEND_CANCEL`.
    let hit = |keys: &[u32]| pressed.iter().any(|k| keys.contains(k));
    let accept = hit(&action_keys("INPUT_FRONTEND_ACCEPT", RETURN));
    let delete = hit(&action_keys("INPUT_FRONTEND_DELETE", DELETE));
    let cancel_keys = action_keys("INPUT_FRONTEND_KEYMAPPING_CANCEL", ESCAPE);
    let back = hit(&action_keys("INPUT_FRONTEND_CANCEL", ESCAPE));
    let mut state = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    let before = *state;
    match *state {
        Capture::Idle => {
            let focused = FOCUSED.load(Ordering::Acquire);
            if !TAB_SHOWN.load(Ordering::Acquire) || focused == NONE || crate::settings::is_open() {
                return false;
            }
            let left = hit(&action_keys("INPUT_FRONTEND_LEFT", 0x25));
            let right = hit(&action_keys("INPUT_FRONTEND_RIGHT", 0x27));
            if (left || right) && focused != i64::from(RESTORE_ROW) {
                let slot = usize::from(right);
                if SELECTED_SLOT.swap(slot, Ordering::AcqRel) != slot {
                    drop(state);
                    refresh_text(focused as u32);
                    return false;
                }
            }
            let slot = if shift { 1 } else { SELECTED_SLOT.load(Ordering::Acquire) };
            let customize = accept || native & NATIVE_CUSTOMIZE != 0;
            if customize {
                if focused == i64::from(RESTORE_ROW) {
                    DIALOG_FAILED.store(false, Ordering::Release);
                    DIALOG_REQUEST.store(true, Ordering::Release);
                    *state = Capture::Dialog { conflict: None, armed: false, since: Instant::now() };
                } else {
                    *state = Capture::Waiting { row: focused as usize, slot, armed: false };
                }
            } else if (delete || native & NATIVE_DELETE != 0) && focused != i64::from(RESTORE_ROW) {
                drop(state);
                let row = focused as usize;
                set_slot(row, slot, None, None);
                return false;
            }
        }
        Capture::Waiting { row, slot, armed } => {
            if armed && pressed.is_empty() {
                // The wheel's notches only while waiting for the key.
                if crate::menucursor::take_notch(true) {
                    pressed.push(MOUSE_WHEEL_UP);
                } else if crate::menucursor::take_notch(false) {
                    pressed.push(MOUSE_WHEEL_DOWN);
                }
            }
            if !armed {
                if !any {
                    crate::menucursor::clear_notches();
                    *state = Capture::Waiting { row, slot, armed: true };
                }
            } else if native & NATIVE_CANCEL != 0 || pressed.first().is_some_and(|k| cancel_keys.contains(k)) {
                tracing::info!(row = %row_id(row).unwrap_or_default(), "keymap screen: K4 capture cancelled (INPUT_FRONTEND_KEYMAPPING_CANCEL)");
                *state = Capture::Drain;
            } else if let Some(&key) = pressed.first() {
                if let Some(other) = conflict(row, slot, key) {
                    tracing::info!(
                        row = %row_id(row).unwrap_or_default(),
                        key = %crate::keymap::key_name(key),
                        other = %other,
                        "keymap screen: K4 conflict: the key is on a binding that is on at the same time (crate::keymap::conflicts; asking on the title's warning screen)"
                    );
                    *CONFLICT_WITH.lock().unwrap_or_else(|e| e.into_inner()) = other;
                    DIALOG_FAILED.store(false, Ordering::Release);
                    DIALOG_REQUEST.store(true, Ordering::Release);
                    *state = Capture::Dialog { conflict: Some((row, slot, key)), armed: false, since: Instant::now() };
                } else {
                    *state = Capture::Drain;
                    drop(state);
                    set_slot(row, slot, Some(key), None);
                    return true;
                }
            }
        }
        Capture::Dialog { conflict, armed, since } => {
            if DIALOG_FAILED.swap(false, Ordering::AcqRel) {
                // No warning screen: the question goes on the row.
                *state = match conflict {
                    Some((row, slot, key)) => Capture::Conflict { row, slot, key, armed: false },
                    None => Capture::ConfirmRestore { armed: false },
                };
            } else if !armed {
                if !any {
                    *state = Capture::Dialog { conflict, armed: true, since };
                }
            } else if back || since.elapsed() > Duration::from_secs(120) {
                // The warning screen's no (its back key) or no answer: the
                // screen gets the key and closes; nothing changes.
                WARNING_OURS.store(false, Ordering::Release);
                tracing::info!(conflict = conflict.is_some(), "keymap screen: K4 the title's warning screen answered no: nothing changed");
                *state = Capture::Idle;
                drop(state);
                if let Some((row, ..)) = conflict {
                    refresh_row(row as u32);
                }
                return false;
            }
            // Yes: `restore_state_hook` (the flow's next state) does it.
        }
        Capture::Conflict { row, slot, key, armed } => {
            if !armed {
                if !any {
                    *state = Capture::Conflict { row, slot, key, armed: true };
                }
            } else if accept {
                *state = Capture::Drain;
                drop(state);
                let other = CONFLICT_WITH.lock().unwrap_or_else(|e| e.into_inner()).clone();
                set_slot(row, slot, Some(key), Some(other));
                return true;
            } else if back || pressed.iter().any(|k| cancel_keys.contains(k)) {
                tracing::info!(row = %row_id(row).unwrap_or_default(), "keymap screen: K4 conflict answered no on the row: nothing changed");
                *state = Capture::Drain;
            }
        }
        Capture::ConfirmRestore { armed } => {
            if !armed {
                if !any {
                    *state = Capture::ConfirmRestore { armed: true };
                }
            } else if accept {
                *state = Capture::Drain;
                drop(state);
                crate::keymap::reset_all();
                tracing::info!("keymap screen: K4 every binding back to its default keys (crate::keymap::reset_all, asked on the row)");
                after_change();
                refresh_all();
                return true;
            } else if back || pressed.iter().any(|k| cancel_keys.contains(k)) {
                *state = Capture::Drain;
            }
        }
        Capture::Drain => {
            if !any {
                *state = Capture::Idle;
                return false;
            }
        }
    }
    let after = *state;
    drop(state);
    if after != before {
        if let Capture::Waiting { row, slot, armed: false } = after {
            tracing::info!(row = %row_id(row).unwrap_or_default(), slot = slot + 1, "keymap screen: K4 press a key (every key and mouse button is kept from the title until let go)");
        }
        let rows: Vec<u32> = match (before, after) {
            (Capture::Waiting { row, .. } | Capture::Conflict { row, .. }, _)
            | (_, Capture::Waiting { row, .. } | Capture::Conflict { row, .. })
            | (Capture::Dialog { conflict: Some((row, ..)), .. }, _)
            | (_, Capture::Dialog { conflict: Some((row, ..)), .. }) => vec![row as u32],
            _ => vec![RESTORE_ROW],
        };
        for i in rows {
            refresh_row(i);
        }
    }
    !matches!(after, Capture::Idle | Capture::Dialog { armed: true, .. })
}

/// Another binding on at the same time with `key`, by `crate::keymap`'s
/// own rule (`conflicts`: same group, the context on, another pad button):
/// the key is put in for a moment and taken back.
fn conflict(row: usize, slot: usize, key: u32) -> Option<String> {
    let id = row_id(row)?;
    let before = binding(&id)?.keys;
    if before[slot] == Some(key) {
        return None;
    }
    let known: Vec<(String, String, String)> =
        crate::keymap::conflicts().into_iter().map(|c| (c.key, c.first, c.second)).collect();
    crate::keymap::set_key(&id, slot, Some(key)).ok()?;
    let name = crate::keymap::key_name(key);
    let other = crate::keymap::conflicts()
        .into_iter()
        .filter(|c| c.key == name && !known.contains(&(c.key.clone(), c.first.clone(), c.second.clone())))
        .find_map(|c| if c.first == id { Some(c.second) } else if c.second == id { Some(c.first) } else { None });
    let _ = crate::keymap::set_key(&id, slot, before[slot]);
    forget_snapshot();
    other
}

/// Puts `key` in the row's slot (`None`: clears it); with `take_from`, the
/// key leaves that row's slots.
fn set_slot(row: usize, slot: usize, key: Option<u32>, take_from: Option<String>) {
    let Some(id) = row_id(row) else { return };
    let before = binding(&id).map_or([None, None], |b| b.keys);
    // The key is in one slot of the binding only.
    if key.is_some() && before[1 - slot] == key {
        let _ = crate::keymap::set_key(&id, 1 - slot, None);
    }
    if let Err(e) = crate::keymap::set_key(&id, slot, key) {
        tracing::warn!(id, error = %e, "keymap screen: K4 crate::keymap refused the key");
        return;
    }
    let mut rows = vec![row as u32];
    let mut taken = String::new();
    if let (Some(oid), Some(k)) = (take_from, key)
        && let Some(ob) = binding(&oid)
    {
        for s in 0..2 {
            if ob.keys[s] == Some(k) {
                let _ = crate::keymap::set_key(&oid, s, None);
            }
        }
        if let Some(o) = ROWS.lock().unwrap_or_else(|e| e.into_inner()).iter().position(|r| r.id == oid) {
            rows.push(o as u32);
        }
        taken = oid;
    }
    forget_snapshot();
    tracing::info!(
        id,
        slot = slot + 1,
        key = %key.map_or_else(|| "none".to_owned(), crate::keymap::key_name),
        keys = %keys_text(keys_of(row)),
        taken_from = taken,
        "keymap screen: K4 key {}",
        if key.is_some() { "set" } else { "cleared" }
    );
    after_change();
    for i in rows {
        refresh_row(i);
    }
}

/// After a change: the mapper compiles again, the file 1.5 s later.
fn after_change() {
    forget_snapshot();
    let found = compute_conflicts();
    tracing::info!(conflicts = found, "keymap screen: K4 conflicts after the change (rows in red)");
    refresh_all();
    let applied = crate::keymap::apply();
    save_later();
    if applied {
        tracing::info!("keymap screen: K4 crate::keymap::apply: the mapper compiles the keys in its next update");
    } else if say_once("keymap off") {
        tracing::info!("keymap screen: K4 the native keymap is off (LARP_NATIVE_KEYMAP=1 with LARP_NATIVE_KBM=1): the table and keymappings.xml change, the game's input does not");
    }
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

/// A function another module may have detoured: its own entry, or a jump
/// with the rest of its code as it was.
fn function_matches(base: usize, rva: usize, code: &[u8]) -> bool {
    bytes_match(base, rva, code)
        || (bytes_match(base, rva, &[0xe9]) && bytes_match(base, rva + DETOURED_FROM, &code[DETOURED_FROM..]))
}

/// Places the hooks when `LARP_KEYMAP_SCREEN` is `log` or `1` and every
/// function and reference used is build 1.0.2.1's. After
/// another module.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    let mode = *MODE;
    if mode == Mode::Off {
        return;
    }
    let exact: [(&str, usize, &[u8]); 13] = [
        ("2390070 (fill a cell)", FILL_CELL, &FILL_CELL_CODE),
        ("238faa0 (set a cell)", SET_CELL, &SET_CELL_CODE),
        ("c3f5fb (text lookup call)", TEXT_SITE_A, &TEXT_SITE_A_CODE),
        ("375d28c (text lookup call)", TEXT_SITE_B, &TEXT_SITE_B_CODE),
        ("23a551c (tabs call)", REGISTER_SITE, &REGISTER_SITE_CODE),
        ("239dc4f (list count call)", COUNT_SITE, &COUNT_SITE_CODE),
        ("230f020 (list count)", SET_COUNT, &SET_COUNT_CODE),
        ("239dc63 (rows made in code call)", SYNTH_SITE, &SYNTH_SITE_CODE),
        ("5a0eca0 (rows made in code)", SET_SYNTH, &SET_SYNTH_CODE),
        ("239e120 (add a section)", ADD_SECTION, &ADD_SECTION_CODE),
        ("239e1f0 (add a row)", ADD_PREVIEW_ROW, &ADD_PREVIEW_ROW_CODE),
        ("239fb60 (GeneralInfo row)", GENERAL_INFO, &GENERAL_INFO_CODE),
        ("239c710 (visible rows)", COUNT_VISIBLE, &COUNT_VISIBLE_CODE),
    ];
    let more: [(&str, usize, &[u8]); 13] = [
        ("239c580 (row by index)", ROW_AT, &ROW_AT_CODE),
        ("239d1b0 (build the current tab)", BUILD_TAB, &BUILD_TAB_CODE),
        ("2350ff0 (settings screen update)", SCREEN_UPDATE, &SCREEN_UPDATE_CODE),
        ("5b03878 (rows' pool size call)", POOL_SIZE_SITE, &POOL_SIZE_SITE_CODE),
        ("50cef40 (pool size lookup)", POOL_SIZE_LOOKUP, &POOL_SIZE_LOOKUP_CODE),
        ("27db550 (restore defaults state)", RESTORE_STATE_ENTER, &RESTORE_STATE_CODE),
        ("864100 (state link)", STATE_SET_LINK, &STATE_SET_LINK_CODE),
        ("2331730 (hotkey message handler)", HOTKEY_HANDLER, &HOTKEY_HANDLER_CODE),
        ("2329e60 (activate a behaviour)", ACTIVATE, &ACTIVATE_CODE),
        ("2a52d80 (input icons' draw)", ICON_DRAW, &ICON_DRAW_CODE),
        ("239d6f7 (PRÉVIA section call)", PREVIEW_SECTION_SITE, &PREVIEW_SECTION_SITE_CODE),
        ("27f6c70 (icon number check)", ICON_NUMBER, &ICON_NUMBER_CODE),
        ("1d87266 (its one call)", ICON_NUMBER_CALL, &ICON_NUMBER_CALL_CODE),
    ];
    let page: [(&str, usize, &[u8]); 3] = [
        ("239fa00 (Button row)", BUTTON_CTOR, &BUTTON_CTOR_CODE),
        ("230bbba (FlowOp link call)", LINK_SITE, &LINK_SITE_CODE),
        ("239d3de (tab list build call)", TAB_BUILD_SITE, &TAB_BUILD_SITE_CODE),
    ];
    let detoured: [(&str, usize, &[u8]); 5] = [
        ("37580d0 (text lookup)", TEXT_LOOKUP, &TEXT_LOOKUP_CODE),
        ("23a5590 (register the tabs)", REGISTER_ALL, &REGISTER_ALL_CODE),
        ("23a5790 (register a tab)", REGISTER_ONE, &REGISTER_ONE_CODE),
        ("4043390 (flow link)", FLOW_LINK, &FLOW_LINK_CODE),
        ("239d470 (build a list)", LIST_BUILD, &LIST_BUILD_CODE),
    ];
    let bad = exact
        .iter()
        .chain(more.iter())
        .chain(page.iter())
        .find(|&&(_, rva, code)| !bytes_match(base, rva, code))
        .or_else(|| detoured.iter().find(|&&(_, rva, code)| !function_matches(base, rva, code)));
    if let Some(&(what, rva, _)) = bad {
        tracing::warn!(
            at = format_args!("{:#x}", PREFERRED + rva),
            function = what,
            "keymap screen: not build 1.0.2.1's code: no hooks (LARP_KEYMAP_SCREEN ignored)"
        );
        return;
    }
    // SAFETY: inside the image (its size checked first).
    let slot4 = (RESTORE_STATE_VTABLE + 0x28 <= image_size(base))
        .then(|| unsafe { ((base + RESTORE_STATE_VTABLE + 0x20) as *const usize).read() });
    // SAFETY: inside the image (its size checked first).
    let hotkey21 = (HOTKEY_VTABLE + 0xb0 <= image_size(base))
        .then(|| unsafe { ((base + HOTKEY_VTABLE + 21 * 8) as *const usize).read() });
    // The three messages' vtables: slot 0 is each one's IsA.
    let isa_ok = MSG_ISA.iter().all(|&(vt, isa)| {
        // SAFETY: inside the image (checked).
        vt + 8 <= image_size(base) && unsafe { ((base + vt) as *const usize).read() } == base + isa
    });
    if hotkey21 != Some(base + HOTKEY_HANDLER) || !isa_ok {
        tracing::warn!("keymap screen: the hotkey behaviour's or the messages' vtables are not build 1.0.2.1's: no hooks");
        return;
    }
    if slot4 != Some(base + RESTORE_STATE_ENTER) {
        tracing::warn!("keymap screen: the restore state's vtable is not build 1.0.2.1's: no hooks");
        return;
    }
    // The Button constructor's own vtable (its `lea rax, [rip + ..]` at
    // `0x239fa45`, 7 bytes) is the one this module checks rows against.
    // SAFETY: inside the image (the ctor's bytes were compared above).
    let button_vt = unsafe { ((base + 0x0239_fa48) as *const i32).read_unaligned() };
    if (0x0239_fa4c_i64 + i64::from(button_vt)) as usize != BUTTON_VTABLE {
        tracing::warn!("keymap screen: the Button row's vtable is not build 1.0.2.1's: no hooks");
        return;
    }
    if ROW_POOL + 8 > image_size(base) {
        tracing::warn!("keymap screen: the image is too small for build 1.0.2.1: no hooks");
        return;
    }
    BASE.store(base, Ordering::Release);
    LazyLock::force(&CELLS);
    LazyLock::force(&TAB_ON);
    LazyLock::force(&OWN_TAB);
    LazyLock::force(&CONFLICT_RED);
    LazyLock::force(&REBUILD_ON_CHANGE);
    LazyLock::force(&BUTTON_ALWAYS);
    LazyLock::force(&COLS);
    LazyLock::force(&TABSTOPS);
    LazyLock::force(&CELL_SPLIT);
    LazyLock::force(&PAGE);
    let mnk = crate::modules::gameinput::mouse::mnk_enabled();

    // Call sites (the calls go on to the title's function, or to the
    // detour another module put in front of it).
    let sites: [(&str, usize, &[u8; 5], usize); 9] = [
        ("230bbba (FlowOp link call)", LINK_SITE, &LINK_SITE_CODE, link_site as *const () as usize),
        ("239d3de (tab list build call)", TAB_BUILD_SITE, &TAB_BUILD_SITE_CODE, tab_build_site as *const () as usize),
        ("5b03878 (rows' pool size call)", POOL_SIZE_SITE, &POOL_SIZE_SITE_CODE, pool_size_site as *const () as usize),
        ("c3f5fb (text lookup call)", TEXT_SITE_A, &TEXT_SITE_A_CODE, text_site as *const () as usize),
        ("375d28c (text lookup call)", TEXT_SITE_B, &TEXT_SITE_B_CODE, text_site as *const () as usize),
        ("23a551c (tabs call)", REGISTER_SITE, &REGISTER_SITE_CODE, register_site as *const () as usize),
        ("239d6f7 (PRÉVIA section call)", PREVIEW_SECTION_SITE, &PREVIEW_SECTION_SITE_CODE, preview_section_site as *const () as usize),
        ("239dc4f (list count call)", COUNT_SITE, &COUNT_SITE_CODE, count_site as *const () as usize),
        ("239dc63 (rows made in code call)", SYNTH_SITE, &SYNTH_SITE_CODE, synth_site as *const () as usize),
    ];
    for (what, rva, old, hook) in sites {
        // SAFETY: the caller's promise; a direct call whose bytes were compared.
        if let Err(e) = unsafe { larp_loader::call_site(base + rva, old, hook) } {
            tracing::warn!(function = what, error = %e, "keymap screen: call site not patched: the rest left out");
            return;
        }
    }
    let detours: [(&str, usize, &[u8], usize, &AtomicUsize); 6] = [
        ("27f6c70 (icon number check)", ICON_NUMBER, &ICON_NUMBER_PROLOGUE, icon_number_hook as *const () as usize, &ORIGINAL_ICON_NUMBER),
        ("2a52d80 (input icons' draw)", ICON_DRAW, &ICON_DRAW_PROLOGUE, icon_draw_hook as *const () as usize, &ORIGINAL_ICON_DRAW),
        ("2331730 (hotkey message handler)", HOTKEY_HANDLER, &HOTKEY_HANDLER_PROLOGUE, hotkey_hook as *const () as usize, &ORIGINAL_HOTKEY),
        ("27db550 (restore defaults state)", RESTORE_STATE_ENTER, &RESTORE_STATE_PROLOGUE, restore_state_hook as *const () as usize, &ORIGINAL_RESTORE_STATE),
        ("2390070 (fill a cell)", FILL_CELL, &FILL_CELL_PROLOGUE, fill_cell_hook as *const () as usize, &ORIGINAL_FILL_CELL),
        ("2350ff0 (settings screen update)", SCREEN_UPDATE, &SCREEN_UPDATE_PROLOGUE, screen_update_hook as *const () as usize, &ORIGINAL_SCREEN_UPDATE),
    ];
    for (what, rva, prologue, hook, original) in detours {
        // SAFETY: the caller's promise; whole instructions without branches
        // or RIP-relative operands at the function's entry (read in 1.0.2.1).
        if let Err(e) = unsafe { larp_loader::detour(base + rva, prologue, &[], hook, original) } {
            tracing::warn!(function = what, error = %e, "keymap screen: hook not placed: the rest left out");
            return;
        }
    }
    // With `log` the hooks only log: K3 shows the texts it would give, K4
    // registers nothing.
    let on = mode == Mode::On;
    ACTIVE.store(true, Ordering::Release);
    tracing::info!(
        mode = ?mode,
        cells = on && *CELLS && mnk,
        button = on && *TAB_ON,
        own_tab = *OWN_TAB,
        button_always = *BUTTON_ALWAYS,
        cols = ?*COLS,
        tabstops = ?*TABSTOPS,
        cell_split = *CELL_SPLIT,
        page_table = PAGE.len(),
        refresh = if *REBUILD_ON_CHANGE { "rebuild (0x239d1b0)" } else { "live texts" },
        keyboard_and_mouse = mnk,
        keymap = crate::keymap::requested(),
        "keymap screen: hooks placed (K3 cells of the Controls tab, K4 button and keyboard page; build 1.0.2.1)"
    );
    if on && *CELLS && !mnk {
        tracing::info!("keymap screen: K3 off: LARP_CONTROLS=pad (the cells keep the pad)");
    }
    K3_LIVE.store(on && *CELLS && mnk, Ordering::Release);
}

/// K3 rewrites (not only logs) the cells.
static K3_LIVE: AtomicBool = AtomicBool::new(false);

fn k3_live() -> bool {
    K3_LIVE.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_table_parses_into_known_sections() {
        assert!(PAGE.len() > 300, "pagina_teclas.tsv has {} rows", PAGE.len());
        for (id, e) in PAGE.iter() {
            assert!(id.starts_with("INPUT_"), "{id}");
            assert!(SECTIONS.iter().any(|s| s.0 == e.section), "{id}: {}", e.section);
            assert!(!e.pt.is_empty() && !e.en.is_empty(), "{id}");
            assert!(!e.pt.contains('\t') && !e.pt.contains('<'), "{id}");
        }
        assert_eq!(PAGE.get("INPUT_SPRINT").and_then(|e| e.title_key), Some("SETTINGS_CONTROLS_SPRINT"));
        assert_eq!(PAGE.get("INPUT_SPRINT").map(|e| e.section), Some("a_pe"));
    }

    #[test]
    fn sections_are_distinct_and_fallback_works() {
        for (i, a) in SECTIONS.iter().enumerate() {
            assert!(SECTIONS.iter().skip(i + 1).all(|b| b.0 != a.0), "{}", a.0);
        }
        assert_eq!(section_of("INPUT_NOT_IN_TABLE_VEH_FLY_X", "InVehicle"), "aeronaves");
        assert_eq!(section_of("INPUT_NOT_IN_TABLE", "Nada"), "outros");
    }

    #[test]
    fn columns_have_two_tabs_and_the_stops() {
        let c = columns("Correr", "~INPUT_416~", "—");
        match *COLS {
            Cols::Lines => assert_eq!(c, "Correr~n~~INPUT_416~   ·   —"),
            _ => {
                assert!(c.starts_with("<TEXTFORMAT TABSTOPS=\"["));
                assert_eq!(c.matches('\t').count(), 2);
            }
        }
        assert_eq!(slot_at(0.1), 0);
        assert_eq!(slot_at(0.95), 1);
    }

    #[test]
    fn links_are_the_titles_hashes() {
        assert_eq!(BACK_LINK, joaat("back"));
        assert_eq!(TYPE_BUTTON, joaat_exact("Button"));
        assert_eq!(TYPE_GENERAL_INFO, joaat_exact("GeneralInfo"));
        assert_ne!(PAGE_LINK, BACK_LINK);
    }
}
