"""Pure-Python dynamic hotkey scanner, conflict detector, and config editor.

Never imports `gi` so all key normalization, file scanning, conflict analysis,
and atomic rebinding helpers are fast and unit-testable without a display server.
"""

from __future__ import annotations

import json
import os
import re
from collections.abc import Collection, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from victory_launcher.core.mods import InstalledModRecord, ModEntry, ModHotkeySpec, ModsCatalog, mods_dir_path
from victory_launcher.core.run_conf import RunConfDocument

# Canonical modifier display/sort order.
_MODIFIER_ORDER: tuple[str, ...] = ("Ctrl", "Shift", "Alt")

_MODIFIER_ALIASES: dict[str, str] = {
    "ctrl": "Ctrl",
    "control": "Ctrl",
    "lctrl": "Ctrl",
    "rctrl": "Ctrl",
    "control_l": "Ctrl",
    "control_r": "Ctrl",
    "shift": "Shift",
    "lshift": "Shift",
    "rshift": "Shift",
    "shift_l": "Shift",
    "shift_r": "Shift",
    "alt": "Alt",
    "lalt": "Alt",
    "ralt": "Alt",
    "alt_l": "Alt",
    "alt_r": "Alt",
    "mod1": "Alt",
}

_LONE_GDK_MODIFIERS: frozenset[str] = frozenset(
    {
        "Control_L",
        "Control_R",
        "Shift_L",
        "Shift_R",
        "Alt_L",
        "Alt_R",
        "Super_L",
        "Super_R",
        "Meta_L",
        "Meta_R",
        "Hyper_L",
        "Hyper_R",
        "ISO_Level3_Shift",
        "Mode_switch",
    }
)


@dataclass(frozen=True)
class _KeyMeta:
    canonical: str
    display: str
    vk: int
    native_name: str | None = None
    radio_name: str | None = None
    aliases: tuple[str, ...] = ()


def _build_key_table() -> tuple[dict[str, _KeyMeta], dict[str, _KeyMeta], dict[int, _KeyMeta]]:
    metas: list[_KeyMeta] = [
        _KeyMeta("Backspace", "Backspace", 0x08, "Backspace", None, ("back", "vk_back")),
        _KeyMeta("Tab", "Tab", 0x09, "Tab", None, ("vk_tab", "iso_left_tab")),
        _KeyMeta("Enter", "Enter", 0x0D, "Enter", None, ("return", "vk_return", "kp_enter")),
        _KeyMeta("Pause", "Pause", 0x13, None, "PAUSE", ("break", "vk_pause")),
        _KeyMeta("CapsLock", "Caps Lock", 0x14, "CapsLock", None, ("caps_lock", "vk_capital")),
        _KeyMeta("Esc", "Esc", 0x1B, "Esc", None, ("escape", "vk_escape")),
        _KeyMeta("Space", "Space", 0x20, "Space", None, ("spacebar", "vk_space")),
        _KeyMeta("PageUp", "PgUp", 0x21, "PageUp", "PGUP", ("pgup", "prior", "kp_prior", "vk_prior")),
        _KeyMeta("PageDown", "PgDn", 0x22, "PageDown", "PGDN", ("pgdn", "next", "kp_next", "vk_next")),
        _KeyMeta("End", "End", 0x23, "End", "END", ("kp_end", "vk_end")),
        _KeyMeta("Home", "Home", 0x24, "Home", "HOME", ("kp_home", "vk_home")),
        _KeyMeta("ArrowLeft", "Left", 0x25, "ArrowLeft", None, ("left", "kp_left", "vk_left")),
        _KeyMeta("ArrowUp", "Up", 0x26, "ArrowUp", None, ("up", "kp_up", "vk_up")),
        _KeyMeta("ArrowRight", "Right", 0x27, "ArrowRight", None, ("right", "kp_right", "vk_right")),
        _KeyMeta("ArrowDown", "Down", 0x28, "ArrowDown", None, ("down", "kp_down", "vk_down")),
        _KeyMeta("Insert", "Insert", 0x2D, "Insert", "INSERT", ("ins", "kp_insert", "vk_insert")),
        _KeyMeta("Delete", "Delete", 0x2E, "Delete", "DELETE", ("del", "kp_delete", "vk_delete")),
        _KeyMeta("NumpadMultiply", "Num *", 0x6A, None, None, ("kp_multiply", "nummult", "vk_multiply")),
        _KeyMeta("NumpadAdd", "Num +", 0x6B, None, "NUMPLUS", ("kp_add", "numplus", "vk_add")),
        _KeyMeta("NumpadSubtract", "Num -", 0x6D, None, "NUMMINUS", ("kp_subtract", "numminus", "vk_subtract")),
        _KeyMeta("NumpadDecimal", "Num .", 0x6E, None, None, ("kp_decimal", "vk_decimal")),
        _KeyMeta("NumpadDivide", "Num /", 0x6F, None, None, ("kp_divide", "vk_divide")),
        _KeyMeta("NumLock", "Num Lock", 0x90, None, None, ("num_lock", "vk_numlock")),
        _KeyMeta("ScrollLock", "Scroll Lock", 0x91, None, None, ("scroll_lock", "scrlk", "vk_scroll")),
        _KeyMeta("Semicolon", ";", 0xBA, "Semicolon", None, (";", "vk_oem_1")),
        _KeyMeta("Equals", "=", 0xBB, "Equals", "=", ("=", "equal", "plus", "vk_oem_plus")),
        _KeyMeta("Comma", ",", 0xBC, "Comma", None, (",", "vk_oem_comma")),
        _KeyMeta("Minus", "-", 0xBD, "Minus", "-", ("-", "underscore", "vk_oem_minus")),
        _KeyMeta("Period", ".", 0xBE, "Period", None, (".", "vk_oem_period")),
        _KeyMeta("Slash", "/", 0xBF, "Slash", None, ("/", "question", "vk_oem_2")),
        _KeyMeta("Backquote", "`", 0xC0, "Backquote", None, ("`", "~", "grave", "asciitilde", "tilde", "oem_3", "vk_oem_3")),
        _KeyMeta("LeftBracket", "[", 0xDB, "LeftBracket", "[", ("[", "bracketleft", "braceleft", "vk_oem_4")),
        _KeyMeta("Backslash", "\\", 0xDC, "Backslash", None, ("\\", "bar", "vk_oem_5")),
        _KeyMeta("RightBracket", "]", 0xDD, "RightBracket", "]", ("]", "bracketright", "braceright", "vk_oem_6")),
        _KeyMeta("Quote", "'", 0xDE, "Quote", None, ("'", "apostrophe", "quotedbl", "vk_oem_7")),
        # Left/right modifiers used in native-keys.txt
        _KeyMeta("Shift", "Shift", 0xA0, "Shift", None, ("lshift", "vk_lshift")),
        _KeyMeta("RightShift", "Right Shift", 0xA1, "RightShift", None, ("rshift", "vk_rshift")),
        _KeyMeta("Ctrl", "Ctrl", 0xA2, "Ctrl", None, ("lctrl", "vk_lcontrol")),
        _KeyMeta("RightCtrl", "Right Ctrl", 0xA3, "RightCtrl", None, ("rctrl", "vk_rcontrol")),
        _KeyMeta("Alt", "Alt", 0xA4, "Alt", None, ("lalt", "vk_lmenu")),
        _KeyMeta("RightAlt", "Right Alt", 0xA5, "RightAlt", None, ("ralt", "vk_rmenu")),
        # Mouse bindings in native-keys.txt (pseudo-VKs matching keyboard_events.rs)
        _KeyMeta("LeftClick", "Left Click", 0x7C, "LeftClick", None, ()),
        _KeyMeta("RightClick", "Right Click", 0x7D, "RightClick", None, ()),
        _KeyMeta("MiddleClick", "Middle Click", 0x7E, "MiddleClick", None, ()),
        _KeyMeta("Mouse4", "Mouse 4", 0x7F, "Mouse4", None, ()),
        _KeyMeta("Mouse5", "Mouse 5", 0x80, "Mouse5", None, ()),
        _KeyMeta("WheelUp", "Wheel Up", 0x81, "WheelUp", None, ()),
        _KeyMeta("WheelDown", "Wheel Down", 0x82, "WheelDown", None, ()),
    ]

    for num in range(1, 13):
        name = f"F{num}"
        metas.append(_KeyMeta(name, name, 0x6F + num, name, name, (f"vk_f{num}",)))

    for digit in range(10):
        name = f"Numpad{digit}"
        metas.append(
            _KeyMeta(
                name,
                f"Num {digit}",
                0x60 + digit,
                name,
                None,
                (f"num{digit}", f"kp_{digit}", f"vk_numpad{digit}"),
            )
        )

    for code in range(ord("A"), ord("Z") + 1):
        ch = chr(code)
        metas.append(_KeyMeta(ch, ch, code, ch, ch, (f"vk_{ch.lower()}",)))

    for code in range(ord("0"), ord("9") + 1):
        ch = chr(code)
        metas.append(_KeyMeta(ch, ch, code, ch, ch, (f"key_{ch}", f"vk_{ch}")))

    by_canonical: dict[str, _KeyMeta] = {}
    by_alias: dict[str, _KeyMeta] = {}
    by_vk: dict[int, _KeyMeta] = {}
    for meta in metas:
        by_canonical[meta.canonical] = meta
        by_alias[meta.canonical.lower()] = meta
        by_alias[meta.display.lower()] = meta
        for alias in meta.aliases:
            by_alias[alias.lower()] = meta
        if meta.vk not in by_vk:
            by_vk[meta.vk] = meta
    return by_canonical, by_alias, by_vk


_KEYS_BY_CANONICAL, _KEYS_BY_ALIAS, _KEYS_BY_VK = _build_key_table()

_UNBOUND_TOKENS: frozenset[str] = frozenset({"", "0", "0x0", "0x00", "none", "off", "unbound", "disabled", "null"})

# Keys highlighted by default in the Native PC section (mod-prone function & special keys).
_IMPORTANT_NATIVE_KEYS: frozenset[str] = frozenset(
    {
        *(f"F{n}" for n in range(1, 13)),
        "Insert",
        "Delete",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Pause",
        "ScrollLock",
        "Backquote",
        "Minus",
        "Equals",
        "LeftBracket",
        "RightBracket",
        *(f"Numpad{n}" for n in range(10)),
    }
)

# Ergonomic free-key suggestion priority for mod menus & custom hotkeys.
_SUGGESTION_CANDIDATES: tuple[str, ...] = (
    "F11",
    "F12",
    "F7",
    "F5",
    "F4",
    "Insert",
    "Pause",
    "ScrollLock",
    "End",
    "Home",
    "PageUp",
    "PageDown",
    "Delete",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "NumpadAdd",
    "NumpadSubtract",
    "F8",
    "F9",
    "F10",
    "LeftBracket",
    "RightBracket",
)

# Curated friendly labels for well-known GTA VI native input actions.
_FRIENDLY_NATIVE_ACTIONS: dict[str, str] = {
    "INPUT_DROP_WEAPON": "Drop Weapon",
    "INPUT_DROP_AMMO": "Drop Ammo",
    "INPUT_FRONTEND_DELETE": "Delete Item (Menus)",
    "INPUT_FRONTEND_SOCIAL_CLUB": "Social Club (Menus)",
    "INPUT_FRONTEND_SOCIAL_CLUB_SECONDARY": "Social Club (Menus)",
    "INPUT_VEH_NEXT_RADIO_TRACK": "Next Radio Track",
    "INPUT_VEH_PREV_RADIO_TRACK": "Previous Radio Track",
    "INPUT_OPEN_PHOTO_MODE": "Photo Mode",
    "INPUT_PHOTO_MODE": "Photo Mode",
    "INPUT_CINEMATIC_CAM": "Cinematic Camera",
    "INPUT_INTERACT_LOCKON_ROB": "Lock-on Interact / Rob",
    "INPUT_INTERACT_LOCKON_STUDY_BINOCULARS": "Study Binoculars",
    "INPUT_SCRIPTED_FLY_ZUP": "Fly Up / Map Zoom",
    "INPUT_SCRIPTED_FLY_ZDOWN": "Fly Down / Menu Tab",
    "INPUT_SNIPER_ZOOM_OUT_SECONDARY": "Zoom Out / Prev Weapon",
    "INPUT_SNIPER_ZOOM_IN_SECONDARY": "Zoom In",
    "INPUT_VEH_FLY_ROLL_LEFT_ONLY": "Aircraft Roll Left",
    "INPUT_VEH_FLY_PITCH_DOWN_ONLY": "Aircraft Pitch Down",
    "INPUT_VEH_FLY_ROLL_RIGHT_ONLY": "Aircraft Roll Right",
    "INPUT_VEH_FLY_PITCH_UP_ONLY": "Aircraft Pitch Up",
    "INPUT_VEH_FLY_SELECT_TARGET_LEFT": "Aircraft Target Left",
    "INPUT_VEH_FLY_SELECT_TARGET_RIGHT": "Aircraft Target Right",
}


@dataclass(frozen=True)
class KeyCombo:
    """Canonical keyboard shortcut representation (optional modifiers + primary key)."""

    modifiers: tuple[str, ...]
    key: str

    @property
    def canonical(self) -> str:
        if self.modifiers:
            return "+".join((*self.modifiers, self.key))
        return self.key

    @property
    def display_parts(self) -> tuple[str, ...]:
        meta = _KEYS_BY_CANONICAL.get(self.key)
        key_disp = meta.display if meta is not None else self.key
        return (*self.modifiers, key_disp)

    @property
    def display(self) -> str:
        return " + ".join(self.display_parts)

    @property
    def vk_code(self) -> int | None:
        if self.modifiers:
            return None
        meta = _KEYS_BY_CANONICAL.get(self.key)
        return meta.vk if meta is not None else None

    @property
    def is_single_key(self) -> bool:
        return not self.modifiers


def parse_key_spec(raw: object, *, numeric_vk: bool = False) -> KeyCombo | None:
    """Parse a key name, chord (`Ctrl+Shift+F8`), or Win32 VK (`45`, `0x2D`) into `KeyCombo`.

    Returns `None` for empty / unbound (`0`, `none`, `off`) or unrecognized values.
    When `numeric_vk=True`, decimal integers `8..254` are treated as Win32 VK codes
    (e.g. `45` -> `Insert`, `115` -> `F4`) instead of digit keys.
    """
    if raw is None or isinstance(raw, bool):
        return None
    if isinstance(raw, int):
        if raw <= 0:
            return None
        meta = _KEYS_BY_VK.get(raw)
        return KeyCombo((), meta.canonical) if meta is not None else None

    text = str(raw).strip()
    if not text:
        return None
    low = text.lower()
    if low in _UNBOUND_TOKENS:
        return None

    # Hex VK code (always unambiguous: 0x73 -> F4, 0x2D -> Insert).
    if re.fullmatch(r"0x[0-9a-f]{1,4}", low):
        vk = int(low, 16)
        if vk <= 0:
            return None
        meta = _KEYS_BY_VK.get(vk)
        return KeyCombo((), meta.canonical) if meta is not None else None

    # Decimal VK code when requested (or > 9 so single digits 0-9 stay digits).
    if re.fullmatch(r"[0-9]{1,3}", text) and (numeric_vk or len(text) > 1):
        vk = int(text, 10)
        if vk <= 0:
            return None
        meta = _KEYS_BY_VK.get(vk)
        return KeyCombo((), meta.canonical) if meta is not None else None

    # Exact single-character punctuation (`=`, `-`, `[`, `]`, `` ` ``, etc.).
    if text in _KEYS_BY_ALIAS:
        return KeyCombo((), _KEYS_BY_ALIAS[text].canonical)

    # Chord splitting on `+` (preserving trailing `+` if someone writes `Ctrl++`).
    if "+" in text and len(text) > 1:
        raw_parts = [p.strip() for p in text.split("+") if p.strip()]
        if len(raw_parts) >= 2:
            mods: list[str] = []
            primary_token = raw_parts[-1]
            for mod_tok in raw_parts[:-1]:
                norm_mod = _MODIFIER_ALIASES.get(mod_tok.lower())
                if norm_mod is None:
                    return None
                if norm_mod not in mods:
                    mods.append(norm_mod)
            primary = parse_key_spec(primary_token, numeric_vk=numeric_vk)
            if primary is None or primary.modifiers:
                return None
            ordered_mods = tuple(m for m in _MODIFIER_ORDER if m in mods)
            return KeyCombo(ordered_mods, primary.key)

    meta = _KEYS_BY_ALIAS.get(low)
    if meta is not None:
        return KeyCombo((), meta.canonical)
    return None


def key_combo_from_gdk(keyval_name: str, modifiers: Sequence[str] = ()) -> KeyCombo | None:
    """Convert a GTK/GDK keyval name + active modifier names into a canonical `KeyCombo`."""
    if not keyval_name or keyval_name in _LONE_GDK_MODIFIERS:
        return None
    primary = parse_key_spec(keyval_name, numeric_vk=False)
    if primary is None or primary.modifiers:
        return None
    mods: list[str] = []
    for mod in modifiers:
        norm = _MODIFIER_ALIASES.get(str(mod).strip().lower())
        if norm and norm not in mods:
            mods.append(norm)
    ordered = tuple(m for m in _MODIFIER_ORDER if m in mods)
    return KeyCombo(ordered, primary.key)


def supports_value_format(combo: KeyCombo | None, value_format: str) -> bool:
    """Return True if `combo` can be serialized cleanly into `value_format`."""
    if combo is None:
        return True
    if value_format in ("vk_int", "vk_hex"):
        return combo.vk_code is not None
    if value_format == "native_keys":
        if not combo.is_single_key:
            return False
        meta = _KEYS_BY_CANONICAL.get(combo.key)
        return meta is not None and meta.native_name is not None
    if value_format == "radio_ini":
        return combo.is_single_key and combo.vk_code is not None
    return True


def format_key_for_target(combo: KeyCombo | None, value_format: str) -> str:
    """Serialize `combo` (or `None` to unbind) for a specific config format."""
    if value_format == "vk_int":
        if combo is None:
            return "0"
        if combo.vk_code is None:
            raise ValueError(f"{combo.display} cannot be stored as a single Win32 VK code.")
        return str(combo.vk_code)
    if value_format == "vk_hex":
        if combo is None:
            return "0"
        if combo.vk_code is None:
            raise ValueError(f"{combo.display} cannot be stored as a single Win32 VK code.")
        return f"0x{combo.vk_code:02X}"
    if value_format == "native_keys":
        if combo is None:
            return ""
        meta = _KEYS_BY_CANONICAL.get(combo.key) if combo.is_single_key else None
        if meta is None or not meta.native_name:
            raise ValueError(f"{combo.display} is not a supported native-keys.txt key.")
        return meta.native_name
    if value_format == "radio_ini":
        if combo is None:
            return ""
        if not combo.is_single_key:
            raise ValueError(f"Custom Radio only supports single keys, not {combo.display}.")
        meta = _KEYS_BY_CANONICAL.get(combo.key)
        if meta is not None and meta.radio_name:
            return meta.radio_name
        if combo.vk_code is not None:
            return f"0x{combo.vk_code:02X}"
        raise ValueError(f"{combo.display} is not supported by radio.ini.")
    # Default: human/canonical key name (`F4`, `Insert`, `Ctrl+Shift+F8`, or `""` to unbind).
    return "" if combo is None else combo.canonical


@dataclass(frozen=True)
class HotkeyEditTarget:
    """Describes how the launcher can edit or disable one hotkey binding."""

    kind: str  # "json" | "ini" | "toml" | "native_keys" | "run_conf_vk" | "run_conf_switch"
    file_path: Path | None
    key_path: str
    value_format: str
    allow_rebind: bool = True
    allow_unbind: bool = True
    supports_chords: bool = False
    allowed_keys: tuple[str, ...] = ()
    hot_reload: bool = False
    disable_value: str | None = None
    disable_label: str = ""

    def allows_combo(self, combo: KeyCombo | None) -> bool:
        if combo is None:
            return self.allow_unbind
        if not self.supports_chords and not combo.is_single_key:
            return False
        if not supports_value_format(combo, self.value_format):
            return False
        if self.allowed_keys and combo.canonical not in self.allowed_keys:
            return False
        return True


def format_allowed_keys_summary(allowed_keys: Sequence[str]) -> str:
    """Format an allowlist concisely (collapsing F5..F12 or Numpad0..Numpad9 ranges)."""
    if not allowed_keys:
        return ""
    keys = [k for k in allowed_keys if k]
    f_nums: list[int] = []
    num_nums: list[int] = []
    others: list[str] = []
    for k in keys:
        if re.fullmatch(r"F([1-9]|1[0-2])", k):
            f_nums.append(int(k[1:]))
        elif re.fullmatch(r"Numpad[0-9]", k):
            num_nums.append(int(k[6:]))
        else:
            meta = _KEYS_BY_CANONICAL.get(k)
            others.append(meta.display if meta is not None else k)

    parts: list[str] = []
    if len(keys) <= 6:
        for k in keys:
            meta = _KEYS_BY_CANONICAL.get(k)
            parts.append(meta.display if meta is not None else k)
        return ", ".join(parts)

    parts.extend(others)
    if f_nums:
        f_sorted = sorted(set(f_nums))
        if len(f_sorted) >= 3 and f_sorted == list(range(f_sorted[0], f_sorted[-1] + 1)):
            parts.append(f"F{f_sorted[0]}–F{f_sorted[-1]}")
        else:
            parts.extend(f"F{n}" for n in f_sorted)
    if num_nums:
        n_sorted = sorted(set(num_nums))
        if len(n_sorted) >= 3 and n_sorted == list(range(n_sorted[0], n_sorted[-1] + 1)):
            parts.append(f"Num {n_sorted[0]}–Num {n_sorted[-1]}")
        else:
            parts.extend(f"Num {n}" for n in n_sorted)
    return ", ".join(parts)


@dataclass(frozen=True)
class HotkeyBinding:
    """One detected hotkey binding from VIctory-xmem, native-keys, or a mod."""

    id: str
    key: KeyCombo | None
    action: str
    owner_id: str
    owner_name: str
    owner_kind: str  # "victory" | "native" | "mod" | "catalog_preview"
    context: str = "global"  # "global" | "menu" | "modal"
    source_kind: str = "builtin"  # "builtin" | "run_conf" | "native_keys" | "config_file" | "catalog_default" | "discovered" | "catalog_preview"
    source_label: str = ""
    notes: str = ""
    unsupported_note: str = ""
    edit_target: HotkeyEditTarget | None = None
    config_file_hint: Path | None = None
    native_important: bool = True
    yields_to: str = ""

    @property
    def is_bound(self) -> bool:
        return self.key is not None

    @property
    def can_rebind(self) -> bool:
        return self.edit_target is not None and self.edit_target.allow_rebind

    @property
    def can_disable_switch(self) -> bool:
        return self.edit_target is not None and self.edit_target.kind == "run_conf_switch"


@dataclass(frozen=True)
class HotkeyConflict:
    """One detected key collision, context overlap, or auto-yielded binding group."""

    key: KeyCombo
    severity: str  # "conflict" | "overlap" | "yielded"
    bindings: tuple[HotkeyBinding, ...]
    summary: str
    suggestion: str

    @property
    def fingerprint(self) -> str:
        """Stable identifier for this exact key + colliding binding set."""
        ids = ",".join(sorted(b.id for b in self.bindings))
        return f"{self.key.canonical}|{ids}"


@dataclass(frozen=True)
class HotkeyReport:
    """Full dynamic scan result for the launcher's Hotkeys page."""

    bindings: tuple[HotkeyBinding, ...]
    conflicts: tuple[HotkeyConflict, ...]
    preview_conflicts: tuple[HotkeyConflict, ...]
    scanned_files: tuple[Path, ...]
    native_keys_path: Path | None
    native_keys_is_custom: bool
    mods_bypassed: bool
    suggested_free_keys: tuple[KeyCombo, ...]
    ignored_conflicts: tuple[HotkeyConflict, ...] = ()

    @property
    def hard_conflict_count(self) -> int:
        return sum(1 for c in self.conflicts if c.severity == "conflict")

    @property
    def overlap_count(self) -> int:
        return sum(1 for c in self.conflicts if c.severity == "overlap")

    @property
    def yielded_count(self) -> int:
        return sum(1 for c in self.conflicts if c.severity == "yielded")

    @property
    def ignored_count(self) -> int:
        return len(self.ignored_conflicts)

    @property
    def ignorable_fingerprints(self) -> tuple[str, ...]:
        return tuple(c.fingerprint for c in self.conflicts)

    @property
    def unsupported_bindings(self) -> tuple[HotkeyBinding, ...]:
        return tuple(
            b
            for b in self.bindings
            if b.unsupported_note and b.owner_kind != "catalog_preview"
        )

    @property
    def unsupported_count(self) -> int:
        return len(self.unsupported_bindings)

    @property
    def active_count(self) -> int:
        return sum(
            1 for b in self.bindings if b.is_bound and b.owner_kind != "catalog_preview"
        )

    @property
    def editable_count(self) -> int:
        return sum(
            1 for b in self.bindings if b.can_rebind and b.owner_kind != "catalog_preview"
        )

    def conflict_for_key(self, combo: KeyCombo | None) -> HotkeyConflict | None:
        if combo is None:
            return None
        for conflict in self.conflicts:
            if conflict.key.canonical == combo.canonical:
                return conflict
        return None

    def active_bindings_for_key(self, combo: KeyCombo | None, *, exclude_id: str = "") -> list[HotkeyBinding]:
        if combo is None:
            return []
        target = combo.canonical
        return [
            b
            for b in self.bindings
            if b.owner_kind != "catalog_preview"
            and b.key is not None
            and b.key.canonical == target
            and b.id != exclude_id
        ]


def _is_truthy(val: str | None) -> bool:
    return (val or "").strip().lower() in ("1", "true", "yes", "on")


def _is_falsy(val: str | None) -> bool:
    return (val or "").strip().lower() in ("0", "false", "no", "off", "none", "disabled")


def _doc_effective(doc: RunConfDocument | None, key: str, default: str = "") -> str:
    if doc is None:
        return default
    if key in doc.explicit:
        return doc.explicit[key]
    val, _ = doc.effective_value(key)
    return val if val else default


def _rel_display(path: Path, repo: Path | None) -> str:
    if repo is not None:
        try:
            return str(path.resolve().relative_to(repo.resolve()))
        except ValueError:
            pass
    return str(path)


def _humanize_native_actions(play_actions: list[str], menu_actions: list[str]) -> str:
    chosen = play_actions if play_actions else menu_actions
    labels: list[str] = []
    for raw in chosen:
        friendly = _FRIENDLY_NATIVE_ACTIONS.get(raw)
        if not friendly:
            cleaned = re.sub(r"^(INPUT|VERTEX)_", "", raw)
            cleaned = cleaned.replace("_ONLY", "").replace("_ALT", "")
            friendly = " ".join(w.capitalize() for w in cleaned.split("_") if w)
        if friendly and friendly not in labels:
            labels.append(friendly)
        if len(labels) >= 2 or (len(labels) == 1 and "/" in labels[0]):
            break
    summary = " / ".join(labels) if labels else "In-game Action"
    if not play_actions and menu_actions and "(Menus)" not in summary:
        summary = f"{summary} (Menus)"
    return summary


def _collect_victory_bindings(
    doc: RunConfDocument | None,
    installed_mods: Mapping[str, InstalledModRecord],
) -> list[HotkeyBinding]:
    bindings: list[HotkeyBinding] = []

    menu_enabled = _doc_effective(doc, "VICTORY_MENU", "1").strip() != "0"
    panel_val = _doc_effective(doc, "VICTORY_PANEL", "full").strip().lower()
    panel_enabled = panel_val not in ("0", "off", "none", "false", "disabled")
    native_input_on = _doc_effective(doc, "VICTORY_NATIVE_INPUT", "1").strip() != "0"
    mouse_cam_val = _doc_effective(doc, "VICTORY_MOUSE_CAMERA", "direct").strip().lower()
    mouse_capture_on = native_input_on or mouse_cam_val not in ("0", "off", "false", "none")
    auto_center_val = _doc_effective(doc, "VICTORY_VEHICLE_AUTO_CENTER", "auto").strip().lower()
    mod_menu_on = menu_enabled and _is_truthy(_doc_effective(doc, "VICTORY_MOD_MENU", "0"))
    free_cam_val = _doc_effective(doc, "VICTORY_FREE_CAM", "").strip().lower()
    free_cam_on = free_cam_val in ("1", "live", "true", "on")
    rv_cheats_on = _is_truthy(_doc_effective(doc, "VICTORY_RV_CHEATS", ""))
    rv_undress_on = rv_cheats_on and _doc_effective(doc, "VICTORY_RV_UNDRESS", "1").strip() != "0"

    if menu_enabled:
        bindings.append(
            HotkeyBinding(
                id="victory:menu",
                key=parse_key_spec("F1"),
                action="In-game Settings Menu",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="builtin",
                source_label="Built-in (VICTORY_MENU)",
                notes="Opens the live settings overlay and releases the mouse cursor. Set VICTORY_MENU=0 to disable.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_MENU",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value="0",
                    disable_label="Disable F1 Menu",
                ),
            )
        )

    if panel_enabled:
        bindings.append(
            HotkeyBinding(
                id="victory:panel",
                key=parse_key_spec("F3"),
                action="Performance HUD Overlay",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="builtin",
                source_label="Built-in (VICTORY_PANEL)",
                notes="Tap F3 to hide/show, Shift+F3 to cycle layout, F3+Arrows to move corner, F3 +/-/0 to scale.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_PANEL",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value="off",
                    disable_label="Disable HUD",
                ),
            )
        )

    if mouse_capture_on:
        for key_name, bid in (
            ("F2", "victory:mouse_f2"),
            ("F6", "victory:mouse_f6"),
            ("Backquote", "victory:mouse_grave"),
        ):
            bindings.append(
                HotkeyBinding(
                    id=bid,
                    key=parse_key_spec(key_name),
                    action="Toggle Mouse Camera Capture",
                    owner_id="victory",
                    owner_name="VIctory-xmem",
                    owner_kind="victory",
                    context="global",
                    source_kind="builtin",
                    source_label="Built-in (Mouse Capture)",
                    notes="F2, F6, and ` (Backquote/Tilde) all toggle mouse lock during gameplay.",
                )
            )

    if not native_input_on:
        bindings.append(
            HotkeyBinding(
                id="victory:fallback_driving",
                key=parse_key_spec("F5"),
                action="Toggle On-Foot / Driving Fallback Layout",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="builtin",
                source_label="Built-in (VICTORY_NATIVE_INPUT=0)",
                notes="Only active while Native PC input is disabled; frees F5 when VICTORY_NATIVE_INPUT=1.",
            )
        )

    if native_input_on and auto_center_val != "off":
        bindings.append(
            HotkeyBinding(
                id="victory:auto_center",
                key=parse_key_spec("F8"),
                action="Cycle Vehicle Camera Auto-Center",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="builtin",
                source_label="Built-in (VICTORY_VEHICLE_AUTO_CENTER)",
                notes="Cycles auto → off → on while driving. Automatically yields to VICTORY_RV_CHEATS=1.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_VEHICLE_AUTO_CENTER",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value="off",
                    disable_label="Set Auto-Center Off",
                ),
                yields_to="victory:rv_cheats" if rv_cheats_on else "",
            )
        )

    if mod_menu_on:
        bindings.append(
            HotkeyBinding(
                id="victory:mod_menu",
                key=parse_key_spec("F10"),
                action="Mod & Scene Menu Noclip / Quick Toggle",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="run_conf",
                source_label="run.conf (VICTORY_MOD_MENU=1)",
                notes="Active when VICTORY_MOD_MENU=1 is enabled.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_MOD_MENU",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value="0",
                    disable_label="Disable Mod Menu",
                ),
            )
        )

    if free_cam_on:
        bindings.append(
            HotkeyBinding(
                id="victory:free_cam",
                key=parse_key_spec("F9"),
                action=f"Free Camera ({free_cam_val})",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="run_conf",
                source_label=f"run.conf (VICTORY_FREE_CAM={free_cam_val})",
                notes="Automatically suppresses Native PC F9 (Drop Weapon) while enabled.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_FREE_CAM",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value=None,
                    disable_label="Disable Free Cam",
                ),
            )
        )

    if rv_cheats_on:
        bindings.append(
            HotkeyBinding(
                id="victory:rv_cheats",
                key=parse_key_spec("F8"),
                action="ReVictory Cheats Menu",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="run_conf",
                source_label="run.conf (VICTORY_RV_CHEATS=1)",
                notes="Takes F8 over Vehicle Camera Auto-Center when enabled.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_RV_CHEATS",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value=None,
                    disable_label="Disable Cheats",
                ),
            )
        )
        if rv_undress_on:
            bindings.append(
                HotkeyBinding(
                    id="victory:rv_undress",
                    key=parse_key_spec("F4"),
                    action="ReVictory Undress / Redress Shortcut",
                    owner_id="victory",
                    owner_name="VIctory-xmem",
                    owner_kind="victory",
                    context="global",
                    source_kind="run_conf",
                    source_label="run.conf (VICTORY_RV_CHEATS=1)",
                    notes="Set VICTORY_RV_UNDRESS=0 to free F4 for mod menus while keeping the other cheats.",
                    edit_target=HotkeyEditTarget(
                        kind="run_conf_switch",
                        file_path=None,
                        key_path="VICTORY_RV_UNDRESS",
                        value_format="disable_switch",
                        allow_rebind=False,
                        allow_unbind=False,
                        disable_value="0",
                        disable_label="Disable F4 Undress",
                    ),
                )
            )
        bindings.append(
            HotkeyBinding(
                id="victory:rv_fly",
                key=parse_key_spec("F10"),
                action="ReVictory Fly Toggle",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="run_conf",
                source_label="run.conf (VICTORY_RV_CHEATS=1)",
                notes="Yields to VICTORY_MOD_MENU=1 when both are enabled.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_switch",
                    file_path=None,
                    key_path="VICTORY_RV_CHEATS",
                    value_format="disable_switch",
                    allow_rebind=False,
                    allow_unbind=False,
                    disable_value=None,
                    disable_label="Disable Cheats",
                ),
                yields_to="victory:mod_menu" if mod_menu_on else "",
            )
        )

    # VISE diagnostic overlay toggle (env var managed via run.conf)
    vise_status_raw = _doc_effective(doc, "VISE_STATUS_TOGGLE_VK", "")
    if "vise" in installed_mods or vise_status_raw:
        status_combo = parse_key_spec(vise_status_raw, numeric_vk=True) if vise_status_raw else None
        bindings.append(
            HotkeyBinding(
                id="victory:vise_status",
                key=status_combo,
                action="VISE Diagnostic Overlay Toggle",
                owner_id="victory",
                owner_name="VIctory-xmem",
                owner_kind="victory",
                context="global",
                source_kind="run_conf",
                source_label="run.conf (VISE_STATUS_TOGGLE_VK)",
                notes="Defaulted to 0 (disabled) by victory.exe so Home/End remain free for plugins like Custom Radio.",
                edit_target=HotkeyEditTarget(
                    kind="run_conf_vk",
                    file_path=None,
                    key_path="VISE_STATUS_TOGGLE_VK",
                    value_format="vk_int",
                    allow_rebind=True,
                    allow_unbind=True,
                    supports_chords=False,
                ),
            )
        )

    return bindings


def resolve_native_keys_path(
    repo: Path | None,
    doc: RunConfDocument | None,
) -> tuple[Path | None, bool]:
    """Return `(active_path, is_custom)` for `VICTORY_NATIVE_KEYS`."""
    custom_raw = _doc_effective(doc, "VICTORY_NATIVE_KEYS", "").strip()
    if custom_raw:
        candidate = Path(custom_raw).expanduser()
        if not candidate.is_absolute() and repo is not None:
            candidate = repo / candidate
        if candidate.is_file():
            return candidate, True
    if repo is not None:
        default_path = repo / "config" / "native-keys.default.txt"
        if default_path.is_file():
            return default_path, False
    return None, False


def _collect_native_key_bindings(
    repo: Path | None,
    doc: RunConfDocument | None,
    *,
    free_cam_active: bool,
) -> tuple[list[HotkeyBinding], Path | None, bool]:
    if _doc_effective(doc, "VICTORY_NATIVE_INPUT", "1").strip() == "0":
        return [], None, False

    path, is_custom = resolve_native_keys_path(repo, doc)
    if path is None or not path.is_file():
        return [], None, False

    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return [], path, is_custom

    bindings: list[HotkeyBinding] = []
    seen_keys: set[str] = set()
    rel_src = _rel_display(path, repo)

    for raw_line in text.splitlines():
        clean = raw_line.split("#", 1)[0].strip()
        if not clean or "=" not in clean:
            continue
        raw_key, rhs = clean.split("=", 1)
        raw_key = raw_key.strip()
        combo = parse_key_spec(raw_key, numeric_vk=False)
        if combo is None or combo.canonical in seen_keys:
            continue
        if "|" in rhs:
            play_s, menu_s = rhs.split("|", 1)
        else:
            play_s, menu_s = rhs, ""
        play_actions = [a.strip() for a in play_s.split(",") if a.strip()]
        menu_actions = [a.strip() for a in menu_s.split(",") if a.strip()]
        if not play_actions and not menu_actions:
            continue
        seen_keys.add(combo.canonical)
        context = "menu" if (not play_actions and menu_actions) else "global"
        action_label = _humanize_native_actions(play_actions, menu_actions)
        raw_preview = ", ".join((play_actions or menu_actions)[:3])
        note_parts = [f"Maps to {raw_preview}."]
        if is_custom:
            note_parts.append("Hot-reloads within 1 s in-game.")
        else:
            note_parts.append("Editing creates local/native-keys.txt and enables VICTORY_NATIVE_KEYS automatically.")
        bindings.append(
            HotkeyBinding(
                id=f"native:{combo.canonical}",
                key=combo,
                action=action_label,
                owner_id="native-keys",
                owner_name="Native PC Layout",
                owner_kind="native",
                context=context,
                source_kind="native_keys",
                source_label=rel_src,
                notes=" ".join(note_parts),
                edit_target=HotkeyEditTarget(
                    kind="native_keys",
                    file_path=path,
                    key_path=raw_key,
                    value_format="native_keys",
                    allow_rebind=True,
                    allow_unbind=True,
                    supports_chords=False,
                    hot_reload=True,
                ),
                config_file_hint=path,
                native_important=combo.canonical in _IMPORTANT_NATIVE_KEYS,
                yields_to="victory:free_cam" if (free_cam_active and combo.canonical == "F9") else "",
            )
        )
    return bindings, path, is_custom


# --- Config File Parsing Helpers (JSON / INI / TOML) ---


def _read_json_dotted(data: Any, dotted_key: str) -> tuple[bool, Any]:
    cur = data
    for part in dotted_key.split("."):
        if isinstance(cur, Mapping) and part in cur:
            cur = cur[part]
        else:
            return False, None
    return True, cur


def _strip_ini_inline_comment(value: str) -> str:
    """Strip unquoted trailing `#` or `;` comments while keeping literal `=` / `-` values."""
    text = value.strip()
    if len(text) >= 2 and text[0] == text[-1] and text[0] in ('"', "'"):
        return text[1:-1].strip()
    for sep in (" ;", " #", "\t;", "\t#"):
        if sep in text:
            text = text.split(sep, 1)[0].strip()
    return text


def _parse_kv_file(path: Path) -> list[tuple[str, str, str]]:
    """Parse INI / TOML / CFG assignments into `[(section, key, clean_value), ...]`."""
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return []
    entries: list[tuple[str, str, str]] = []
    section = ""
    for raw in text.splitlines():
        stripped = raw.strip()
        if not stripped or stripped.startswith(("#", ";", "//")):
            continue
        if stripped.startswith("[") and stripped.endswith("]"):
            section = stripped[1:-1].strip().strip("[]").strip()
            continue
        if "=" not in stripped:
            continue
        key, rhs = stripped.split("=", 1)
        key = key.strip()
        if not key or " " in key:
            continue
        val = _strip_ini_inline_comment(rhs)
        entries.append((section, key, val))
    return entries


def _detect_format_from_raw(raw_val: Any, key_name: str, spec_format: str) -> str:
    if spec_format and spec_format != "auto":
        return spec_format
    low_key = key_name.lower()
    if isinstance(raw_val, int):
        return "vk_int"
    raw_str = str(raw_val or "").strip()
    if re.fullmatch(r"0x[0-9a-fA-F]{1,4}", raw_str):
        return "vk_hex"
    if re.fullmatch(r"[0-9]{1,3}", raw_str) and (
        low_key.endswith(("_vk", "vk", "keycode", "key_code")) or len(raw_str) > 1
    ):
        return "vk_int"
    if low_key.endswith(("_vk", "keycode", "key_code")):
        return "vk_int"
    if raw_str.upper() in ("PGUP", "PGDN", "NUMPLUS", "NUMMINUS"):
        return "radio_ini"
    return "key_name"


_IGNORED_KEY_NAMES: frozenset[str] = frozenset(
    {
        "api_key",
        "apikey",
        "public_key",
        "private_key",
        "secret_key",
        "license_key",
        "access_key",
        "auth_key",
        "cache_key",
        "sort_key",
        "primary_key",
        "foreign_key",
        "session_key",
        "encryption_key",
        "steam_key",
        "client_key",
        "key_id",
        "key_path",
        "key_file",
        "key_format",
    }
)

_HOTKEY_NAME_RE = re.compile(
    r"(?:^key_|^vk_|^hotkey_|_vk$|_hotkey$|_hotkey_vk$|_key$|_keycode$|_key_code$|^hotkey$|^toggle_?key$|^menu_?key$|^open_?key$|^keybind$)",
    re.IGNORECASE,
)

_GAMEPAD_KEY_RE = re.compile(r"(?:^pad_|^gamepad|^controller|^joy|^button_|_pad$|_combo$)", re.IGNORECASE)


def _looks_like_hotkey_field(key_name: str) -> bool:
    leaf = key_name.split(".")[-1].strip().lower()
    if not leaf or leaf in _IGNORED_KEY_NAMES:
        return False
    if _GAMEPAD_KEY_RE.search(leaf):
        return False
    return bool(_HOTKEY_NAME_RE.search(leaf))


def _humanize_config_key(key_path: str) -> str:
    leaf = key_path.split(".")[-1]
    cleaned = re.sub(r"^(key_|vk_|hotkey_)", "", leaf, flags=re.IGNORECASE)
    cleaned = re.sub(r"(_hotkey_vk|_hotkey|_vk|_keycode|_key_code|_key)$", "", cleaned, flags=re.IGNORECASE)
    words = [w for w in re.split(r"[_\-\s]+", cleaned) if w]
    if not words:
        return leaf.replace("_", " ").title()
    return " ".join(w.upper() if w.lower() in ("tp", "ui", "hud", "fpv", "gps") else w.capitalize() for w in words)


def _resolve_owner_for_file(
    rel_under_mods: str,
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    manifest_files: Mapping[str, set[str]],
) -> tuple[str, str]:
    norm_rel = rel_under_mods.replace("\\", "/").lstrip("./")
    # 1. Exact match in an installed mod's manifest file list
    for mod_id, files in manifest_files.items():
        if norm_rel in files:
            entry = catalog.mod_by_id(mod_id)
            return mod_id, entry.name if entry is not None else mod_id
    # 2. Match against catalog preserve_files for installed mods
    for mod in catalog.mods:
        if mod.id not in installed:
            continue
        for pfile in mod.preserve_files:
            if pfile.replace("\\", "/").lstrip("./").lower() == norm_rel.lower():
                return mod.id, mod.name
    # 3. Match by subdirectory / filename heuristic
    low = norm_rel.lower()
    for mod in catalog.mods:
        if mod.id not in installed:
            continue
        if mod.id != "vise" and (mod.id.lower() in low or mod.id.replace("-", "").lower() in low.replace("-", "")):
            return mod.id, mod.name
    if low.startswith("vise/") and "vise" in installed:
        entry = catalog.mod_by_id("vise")
        return "vise", entry.name if entry is not None else "VISE"
    stem = Path(norm_rel).stem
    return f"custom:{stem.lower()}", f"Custom Config ({Path(norm_rel).name})"


def _load_manifest_file_map(mdir: Path) -> dict[str, set[str]]:
    out: dict[str, set[str]] = {}
    manifests_dir = mdir / "manifests"
    if not manifests_dir.is_dir():
        return out
    for mf in sorted(manifests_dir.glob("*.json")):
        try:
            raw = json.loads(mf.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        mod_id = str(raw.get("id") or mf.stem)
        files = {
            str(f).replace("\\", "/").lstrip("./")
            for f in raw.get("files", [])
            if isinstance(f, str)
        }
        out[mod_id] = files
    return out


def _collect_mod_bindings(
    repo: Path | None,
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    *,
    include_catalog_preview: bool = False,
) -> tuple[list[HotkeyBinding], list[Path]]:
    bindings: list[HotkeyBinding] = []
    scanned_files: list[Path] = []
    scanned_set: set[Path] = set()
    covered_file_keys: set[tuple[Path, str]] = set()
    mdir = mods_dir_path(repo) if repo is not None else None

    def _note_scanned(path: Path) -> None:
        resolved = path.resolve()
        if resolved not in scanned_set:
            scanned_set.add(resolved)
            scanned_files.append(path)

    # 1. Process catalog mods (installed first; optionally uninstalled as preview).
    for mod in catalog.mods:
        is_installed = mod.id in installed
        if not is_installed and not include_catalog_preview:
            continue
        owner_kind = "mod" if is_installed else "catalog_preview"

        for idx, spec in enumerate(mod.hotkeys):
            cfg_path = (mdir / spec.config_file) if (mdir is not None and spec.config_file) else None
            allowed_canonical = tuple(
                c.canonical
                for raw_k in spec.allowed_keys
                if (c := parse_key_spec(raw_k, numeric_vk=False)) is not None
            )
            if is_installed and cfg_path is not None and cfg_path.is_file() and spec.config_key:
                loaded, combo, fmt, kind = _read_spec_from_file(cfg_path, spec)
                if loaded:
                    _note_scanned(cfg_path)
                    covered_file_keys.add((cfg_path.resolve(), spec.config_key.lower()))
                    unsupported_note = ""
                    if allowed_canonical:
                        allowed_desc = format_allowed_keys_summary(allowed_canonical)
                        fallback_label = spec.default_key or "Off"
                        if combo is not None and combo.canonical not in allowed_canonical:
                            unsupported_note = (
                                f"{combo.display} is not supported by {mod.name} "
                                f"(resets to {fallback_label} on launch). Allowed: {allowed_desc}."
                            )
                        elif combo is None and not spec.allow_unbind:
                            unsupported_note = (
                                f"Cannot be unbound in {mod.name} "
                                f"(resets to {fallback_label} on launch). Allowed: {allowed_desc}."
                            )
                    bindings.append(
                        HotkeyBinding(
                            id=f"mod:{mod.id}:{spec.config_key}",
                            key=combo,
                            action=spec.action,
                            owner_id=mod.id,
                            owner_name=mod.name,
                            owner_kind=owner_kind,
                            context=spec.context,
                            source_kind="config_file",
                            source_label=_rel_display(cfg_path, repo),
                            notes=spec.notes,
                            unsupported_note=unsupported_note,
                            edit_target=HotkeyEditTarget(
                                kind=kind,
                                file_path=cfg_path,
                                key_path=spec.config_key,
                                value_format=fmt,
                                allow_rebind=True,
                                allow_unbind=spec.allow_unbind,
                                supports_chords=(fmt == "key_name"),
                                allowed_keys=allowed_canonical,
                            ),
                            config_file_hint=cfg_path,
                        )
                    )
                    continue

            # Fallback to catalog default (skip optional empty defaults when config file isn't present).
            default_combo = parse_key_spec(spec.default_key, numeric_vk=False)
            if default_combo is None:
                continue
            source_kind = "catalog_default" if is_installed else "catalog_preview"
            if not is_installed:
                src_label = "Not installed · Catalog default"
            elif cfg_path is not None and cfg_path.is_file():
                src_label = f"Catalog default ({_rel_display(cfg_path, repo)})"
            elif spec.config_file:
                src_label = f"Catalog default (creates local/mods/{spec.config_file} on first run)"
            else:
                src_label = "Mod default"
            bindings.append(
                HotkeyBinding(
                    id=f"{'mod' if is_installed else 'preview'}:{mod.id}:{idx}",
                    key=default_combo,
                    action=spec.action,
                    owner_id=mod.id,
                    owner_name=mod.name,
                    owner_kind=owner_kind,
                    context=spec.context,
                    source_kind=source_kind,
                    source_label=src_label,
                    notes=spec.notes,
                    edit_target=None,
                    config_file_hint=cfg_path,
                )
            )

    # 2. Dynamic disk discovery scan across local/mods/ for any other .ini/.toml/.json/.cfg hotkey configs.
    if mdir is not None and mdir.is_dir():
        manifest_files = _load_manifest_file_map(mdir)
        skip_dirs = {"profiles", "licenses", "manifests", "scripts", ".disabled", "mods"}
        for root_dir, dirnames, filenames in os.walk(mdir):
            root_path = Path(root_dir)
            rel_dir = root_path.relative_to(mdir)
            depth = len(rel_dir.parts)
            # Prune non-config directories and deep trees.
            dirnames[:] = sorted(
                d for d in dirnames if d not in skip_dirs and not d.startswith(".") and depth < 3
            )
            for fname in sorted(filenames):
                fpath = root_path / fname
                suffix = fpath.suffix.lower()
                if suffix not in (".ini", ".toml", ".json", ".cfg"):
                    continue
                if fname.lower() in ("vise-bundle.json",):
                    continue
                rel_under_mods = str(fpath.relative_to(mdir)).replace("\\", "/")
                owner_id, owner_name = _resolve_owner_for_file(
                    rel_under_mods, catalog, installed, manifest_files
                )
                discovered = _discover_hotkeys_in_file(
                    fpath,
                    repo=repo,
                    owner_id=owner_id,
                    owner_name=owner_name,
                    covered_file_keys=covered_file_keys,
                )
                if discovered:
                    _note_scanned(fpath)
                    bindings.extend(discovered)

    return bindings, scanned_files


def _read_spec_from_file(
    cfg_path: Path,
    spec: ModHotkeySpec,
) -> tuple[bool, KeyCombo | None, str, str]:
    """Read one known `ModHotkeySpec` from a JSON, INI, or TOML file on disk."""
    suffix = cfg_path.suffix.lower()
    if suffix == ".json":
        try:
            data = json.loads(cfg_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return False, None, "vk_int", "json"
        found, raw_val = _read_json_dotted(data, spec.config_key)
        if not found:
            return False, None, "vk_int", "json"
        fmt = _detect_format_from_raw(raw_val, spec.config_key, spec.value_format)
        combo = parse_key_spec(raw_val, numeric_vk=(fmt == "vk_int"))
        return True, combo, fmt, "json"

    kind = "toml" if suffix == ".toml" else "ini"
    entries = _parse_kv_file(cfg_path)
    target = spec.config_key.lower()
    for section, key, val in entries:
        full = f"{section}.{key}".lower() if section else key.lower()
        if key.lower() == target or full == target:
            fmt = _detect_format_from_raw(val, key, spec.value_format)
            combo = parse_key_spec(val, numeric_vk=(fmt == "vk_int"))
            return True, combo, fmt, kind
    return False, None, "key_name", kind


def _iter_json_leaves(obj: Any, prefix: str = "") -> list[tuple[str, Any]]:
    out: list[tuple[str, Any]] = []
    if isinstance(obj, Mapping):
        for k, v in obj.items():
            full = f"{prefix}.{k}" if prefix else str(k)
            if isinstance(v, Mapping):
                out.extend(_iter_json_leaves(v, full))
            elif not isinstance(v, list):
                out.append((full, v))
    return out


def _discover_hotkeys_in_file(
    fpath: Path,
    *,
    repo: Path | None,
    owner_id: str,
    owner_name: str,
    covered_file_keys: set[tuple[Path, str]],
) -> list[HotkeyBinding]:
    resolved = fpath.resolve()
    suffix = fpath.suffix.lower()
    found: list[HotkeyBinding] = []
    rel_src = _rel_display(fpath, repo)

    if suffix == ".json":
        try:
            data = json.loads(fpath.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return []
        for dotted, raw_val in _iter_json_leaves(data):
            if (resolved, dotted.lower()) in covered_file_keys:
                continue
            if not _looks_like_hotkey_field(dotted):
                continue
            fmt = _detect_format_from_raw(raw_val, dotted, "auto")
            combo = parse_key_spec(raw_val, numeric_vk=(fmt == "vk_int"))
            if combo is None and str(raw_val or "").strip().lower() not in _UNBOUND_TOKENS:
                continue
            covered_file_keys.add((resolved, dotted.lower()))
            found.append(
                HotkeyBinding(
                    id=f"discovered:{owner_id}:{fpath.name}:{dotted}",
                    key=combo,
                    action=_humanize_config_key(dotted),
                    owner_id=owner_id,
                    owner_name=owner_name,
                    owner_kind="mod",
                    context="global",
                    source_kind="discovered",
                    source_label=rel_src,
                    notes=f"Auto-detected from {fpath.name} ({dotted}).",
                    edit_target=HotkeyEditTarget(
                        kind="json",
                        file_path=fpath,
                        key_path=dotted,
                        value_format=fmt,
                        allow_rebind=True,
                        allow_unbind=True,
                        supports_chords=(fmt == "key_name"),
                    ),
                    config_file_hint=fpath,
                )
            )
        return found

    kind = "toml" if suffix == ".toml" else "ini"
    for section, key, raw_val in _parse_kv_file(fpath):
        full_key = f"{section}.{key}" if section else key
        if (resolved, key.lower()) in covered_file_keys or (resolved, full_key.lower()) in covered_file_keys:
            continue
        if not _looks_like_hotkey_field(key):
            continue
        fmt = _detect_format_from_raw(raw_val, key, "auto")
        combo = parse_key_spec(raw_val, numeric_vk=(fmt == "vk_int"))
        if combo is None and raw_val.strip().lower() not in _UNBOUND_TOKENS:
            continue
        covered_file_keys.add((resolved, key.lower()))
        found.append(
            HotkeyBinding(
                id=f"discovered:{owner_id}:{fpath.name}:{full_key}",
                key=combo,
                action=_humanize_config_key(key),
                owner_id=owner_id,
                owner_name=owner_name,
                owner_kind="mod",
                context="global",
                source_kind="discovered",
                source_label=rel_src,
                notes=f"Auto-detected from {fpath.name} ({full_key}).",
                edit_target=HotkeyEditTarget(
                    kind=kind,
                    file_path=fpath,
                    key_path=key,
                    value_format=fmt,
                    allow_rebind=True,
                    allow_unbind=True,
                    supports_chords=(fmt == "key_name"),
                ),
                config_file_hint=fpath,
            )
        )
    return found


def suggest_free_keys(
    used_canonicals: set[str],
    *,
    value_format: str = "key_name",
    allowed_keys: Sequence[str] = (),
    limit: int = 8,
) -> tuple[KeyCombo, ...]:
    """Return ergonomic conflict-free keys compatible with `value_format` and `allowed_keys`."""
    pool = tuple(allowed_keys) if allowed_keys else _SUGGESTION_CANDIDATES
    suggestions: list[KeyCombo] = []
    for name in pool:
        combo = parse_key_spec(name, numeric_vk=False)
        if combo is None or combo.canonical in used_canonicals:
            continue
        if not supports_value_format(combo, value_format):
            continue
        suggestions.append(combo)
        if len(suggestions) >= limit:
            break
    return tuple(suggestions)


def _build_conflict_for_group(
    combo: KeyCombo,
    group: list[HotkeyBinding],
    used_canonicals: set[str],
    free_keys: tuple[KeyCombo, ...],
) -> HotkeyConflict:
    group_ids = {b.id for b in group}
    active_non_yielding = [b for b in group if not (b.yields_to and b.yields_to in group_ids)]
    owners_summary = " and ".join(
        f"{b.owner_name} ({b.action})" for b in group[:3]
    )
    if len(group) > 3:
        owners_summary += f" (+{len(group) - 3} more)"

    default_free_hint = free_keys[0].display if free_keys else "an unused function key"

    def _free_hint_for(binding: HotkeyBinding) -> str:
        target = binding.edit_target
        if target is None:
            return default_free_hint
        sugs = suggest_free_keys(
            used_canonicals,
            value_format=target.value_format,
            allowed_keys=target.allowed_keys,
            limit=1,
        )
        if sugs:
            return sugs[0].display
        if target.allowed_keys:
            return format_allowed_keys_summary(target.allowed_keys)
        return default_free_hint

    if len(active_non_yielding) <= 1:
        winner = active_non_yielding[0] if active_non_yielding else group[0]
        yielded = [b for b in group if b.id != winner.id]
        yielded_names = ", ".join(f"{b.owner_name} ({b.action})" for b in yielded)
        return HotkeyConflict(
            key=combo,
            severity="yielded",
            bindings=tuple(group),
            summary=f"{winner.owner_name} ({winner.action}) takes priority over {yielded_names}.",
            suggestion="Handled automatically by VIctory-xmem — no action required unless you want the yielded binding back.",
        )

    def _prefer_mod_first(items: Sequence[HotkeyBinding]) -> list[HotkeyBinding]:
        rank = {"mod": 0, "catalog_preview": 1, "native": 2, "victory": 3}
        return sorted(items, key=lambda b: rank.get(b.owner_kind, 9))

    global_count = sum(1 for b in active_non_yielding if b.context == "global")
    if global_count >= 2:
        editable_bindings = [b for b in _prefer_mod_first(active_non_yielding) if b.can_rebind]
        if editable_bindings:
            best = editable_bindings[0]
            suggestion = f"Rebind {best.owner_name} ({best.action}) to a free key such as {_free_hint_for(best)}."
        else:
            switch_names = [b.edit_target.disable_label for b in active_non_yielding if b.can_disable_switch and b.edit_target]
            if switch_names:
                suggestion = f"Use '{switch_names[0]}' or rebind the mod in its config file to {default_free_hint}."
            else:
                suggestion = f"Open one mod's config file and rebind it to {default_free_hint}."
        return HotkeyConflict(
            key=combo,
            severity="conflict",
            bindings=tuple(group),
            summary=f"{owners_summary} both trigger on {combo.display}.",
            suggestion=suggestion,
        )

    # One global binding + one or more menu/modal bindings -> softer context overlap.
    editable_bindings = [b for b in _prefer_mod_first(active_non_yielding) if b.can_rebind]
    if editable_bindings:
        best = editable_bindings[0]
        suggestion = (
            f"Only overlaps in menus or modal wheels; rebind {best.owner_name} ({best.action}) to {_free_hint_for(best)} for zero overlap."
        )
    else:
        suggestion = f"Only overlaps in menus or modal screens; rebind one binding to {default_free_hint} if it triggers unexpectedly."
    return HotkeyConflict(
        key=combo,
        severity="overlap",
        bindings=tuple(group),
        summary=f"{owners_summary} share {combo.display} in different contexts.",
        suggestion=suggestion,
    )


def detect_conflicts(
    bindings: Sequence[HotkeyBinding],
    *,
    include_preview: bool = False,
) -> tuple[list[HotkeyConflict], set[str]]:
    """Group bound keys and return `(ordered_conflicts, used_canonical_keys)`."""
    by_key: dict[str, list[HotkeyBinding]] = {}
    used: set[str] = set()

    for b in bindings:
        if b.key is None:
            continue
        if not include_preview and b.owner_kind == "catalog_preview":
            continue
        used.add(b.key.canonical)
        by_key.setdefault(b.key.canonical, []).append(b)

    free_keys = suggest_free_keys(used)
    conflicts: list[HotkeyConflict] = []
    for canonical, group in by_key.items():
        if len(group) < 2:
            continue
        # If include_preview=True, only emit preview conflicts that involve at least one preview binding.
        if include_preview and not any(b.owner_kind == "catalog_preview" for b in group):
            continue
        conflicts.append(_build_conflict_for_group(group[0].key, group, used, free_keys))  # type: ignore[arg-type]

    severity_rank = {"conflict": 0, "overlap": 1, "yielded": 2}
    conflicts.sort(key=lambda c: (severity_rank.get(c.severity, 9), c.key.canonical))
    return conflicts, used


def scan_hotkeys(
    repo: Path | None,
    doc: RunConfDocument | None,
    catalog: ModsCatalog,
    installed_mods: Mapping[str, InstalledModRecord],
    *,
    include_catalog_preview: bool = False,
    ignored_conflicts: Collection[str] = (),
) -> HotkeyReport:
    """Scan VIctory-xmem settings, native-keys, and installed mod configs into a `HotkeyReport`."""
    mods_bypassed = _is_truthy(_doc_effective(doc, "VICTORY_NO_MODS", "0"))
    victory_bindings = _collect_victory_bindings(doc, installed_mods)
    free_cam_active = any(b.id == "victory:free_cam" for b in victory_bindings)

    native_bindings, native_path, native_custom = _collect_native_key_bindings(
        repo,
        doc,
        free_cam_active=free_cam_active,
    )

    mod_bindings, scanned_files = _collect_mod_bindings(
        repo,
        catalog,
        installed_mods,
        include_catalog_preview=include_catalog_preview,
    )

    # When VICTORY_NO_MODS=1, still list installed mods for inspection so users can fix overlaps before re-enabling.
    all_bindings: list[HotkeyBinding] = [*victory_bindings, *native_bindings, *mod_bindings]
    raw_conflicts, used_canonicals = detect_conflicts(all_bindings, include_preview=False)
    ignored_set = {str(x).strip() for x in ignored_conflicts if str(x).strip()}
    active_conflicts = [c for c in raw_conflicts if c.fingerprint not in ignored_set]
    muted_conflicts = [c for c in raw_conflicts if c.fingerprint in ignored_set]

    preview_conflicts: list[HotkeyConflict] = []
    if include_catalog_preview:
        preview_conflicts, _ = detect_conflicts(all_bindings, include_preview=True)

    # Promote any native key involved in a conflict or overlap (active or ignored) so it stays visible.
    conflicting_keys = {c.key.canonical for c in raw_conflicts}
    promoted: list[HotkeyBinding] = []
    for b in all_bindings:
        if (
            b.owner_kind == "native"
            and not b.native_important
            and b.key is not None
            and b.key.canonical in conflicting_keys
        ):
            promoted.append(
                HotkeyBinding(
                    id=b.id,
                    key=b.key,
                    action=b.action,
                    owner_id=b.owner_id,
                    owner_name=b.owner_name,
                    owner_kind=b.owner_kind,
                    context=b.context,
                    source_kind=b.source_kind,
                    source_label=b.source_label,
                    notes=b.notes,
                    unsupported_note=b.unsupported_note,
                    edit_target=b.edit_target,
                    config_file_hint=b.config_file_hint,
                    native_important=True,
                    yields_to=b.yields_to,
                )
            )
        else:
            promoted.append(b)

    if native_path is not None and native_path.is_file():
        scanned_files = [native_path, *scanned_files]

    return HotkeyReport(
        bindings=tuple(promoted),
        conflicts=tuple(active_conflicts),
        preview_conflicts=tuple(preview_conflicts),
        scanned_files=tuple(scanned_files),
        native_keys_path=native_path,
        native_keys_is_custom=native_custom,
        mods_bypassed=mods_bypassed,
        suggested_free_keys=suggest_free_keys(used_canonicals),
        ignored_conflicts=tuple(muted_conflicts),
    )


# --- Atomic Format-Preserving Rebind Writers ---


def _atomic_write_text(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.tmp.{os.getpid()}")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, path)


def rebind_json_key(
    path: Path,
    dotted_key: str,
    new_combo: KeyCombo | None,
    value_format: str,
) -> None:
    """Atomically update one dotted key in a JSON mod config file."""
    data = json.loads(path.read_text(encoding="utf-8"))
    parts = dotted_key.split(".")
    cur: Any = data
    for part in parts[:-1]:
        if not isinstance(cur, dict) or part not in cur:
            raise KeyError(f"Key path {dotted_key!r} not found in {path.name}")
        cur = cur[part]
    leaf = parts[-1]
    if not isinstance(cur, dict) or leaf not in cur:
        raise KeyError(f"Key path {dotted_key!r} not found in {path.name}")

    rendered = format_key_for_target(new_combo, value_format)
    if value_format == "vk_int":
        cur[leaf] = int(rendered, 10)
    else:
        cur[leaf] = rendered

    _atomic_write_text(path, json.dumps(data, indent=2, ensure_ascii=False) + "\n")


def rebind_kv_file_key(
    path: Path,
    key_name: str,
    new_combo: KeyCombo | None,
    value_format: str,
) -> None:
    """Atomically update one key in an INI/TOML/CFG file, preserving comments, quotes, and CRLF."""
    raw_bytes = path.read_bytes()
    eol = "\r\n" if b"\r\n" in raw_bytes else "\n"
    text = raw_bytes.decode("utf-8", errors="replace")
    lines = text.splitlines()
    rendered = format_key_for_target(new_combo, value_format)
    target_low = key_name.strip().lower()
    is_toml = path.suffix.lower() == ".toml"

    updated = False
    for idx, line in enumerate(lines):
        stripped = line.lstrip()
        if not stripped or stripped.startswith(("#", ";", "//", "[")):
            continue
        if "=" not in line:
            continue
        lhs, rhs = line.split("=", 1)
        if lhs.strip().lower() != target_low:
            continue

        # Preserve spacing around `=`, quoting style, and any inline comment.
        leading_rhs = rhs[: len(rhs) - len(rhs.lstrip())]
        rhs_body = rhs.lstrip()
        comment = ""
        for sep in (" ;", " #", "\t;", "\t#"):
            if sep in rhs_body:
                pos = rhs_body.index(sep)
                comment = rhs_body[pos:]
                rhs_body = rhs_body[:pos].rstrip()
                break

        quote = ""
        if len(rhs_body) >= 2 and rhs_body[0] == rhs_body[-1] and rhs_body[0] in ('"', "'"):
            quote = rhs_body[0]
        elif is_toml and value_format not in ("vk_int",):
            quote = '"'

        formatted_val = f"{quote}{rendered}{quote}" if quote else rendered
        lines[idx] = f"{lhs}={leading_rhs}{formatted_val}{comment}"
        updated = True
        break

    if not updated:
        raise KeyError(f"Key {key_name!r} not found in {path.name}")

    out_text = eol.join(lines) + (eol if text.endswith(("\n", "\r")) or lines else "")
    _atomic_write_text(path, out_text)


def rebind_native_keys_entry(
    repo: Path,
    doc: RunConfDocument,
    old_key_name: str,
    new_combo: KeyCombo | None,
) -> tuple[Path, bool]:
    """Rebind or unbind a key in `VICTORY_NATIVE_KEYS`, creating `local/native-keys.txt` if needed.

    Returns `(edited_file_path, created_custom_file)`.
    """
    active_path, is_custom = resolve_native_keys_path(repo, doc)
    if active_path is None or not active_path.is_file():
        raise FileNotFoundError("Could not find config/native-keys.default.txt in this repository.")

    created_custom = False
    target_path = active_path
    if not is_custom:
        target_path = repo / "local" / "native-keys.txt"
        if not target_path.is_file():
            target_path.parent.mkdir(parents=True, exist_ok=True)
            _atomic_write_text(target_path, active_path.read_text(encoding="utf-8"))
        doc.save_changes({"VICTORY_NATIVE_KEYS": "local/native-keys.txt"})
        created_custom = True

    old_combo = parse_key_spec(old_key_name, numeric_vk=False)
    if old_combo is None:
        raise ValueError(f"Unrecognized native key: {old_key_name!r}")

    new_native_token = format_key_for_target(new_combo, "native_keys") if new_combo is not None else ""
    lines = target_path.read_text(encoding="utf-8", errors="replace").splitlines()

    # Check if new_combo is already actively bound in target_path.
    if new_combo is not None and new_combo.canonical != old_combo.canonical:
        for line in lines:
            clean = line.split("#", 1)[0].strip()
            if "=" not in clean:
                continue
            k_part = clean.split("=", 1)[0].strip()
            parsed = parse_key_spec(k_part, numeric_vk=False)
            if parsed is not None and parsed.canonical == new_combo.canonical:
                raise ValueError(
                    f"{new_combo.display} is already bound in {target_path.name}. Pick a free key or unbind it first."
                )

    replaced = False
    for idx, line in enumerate(lines):
        clean = line.split("#", 1)[0].strip()
        if "=" not in clean:
            continue
        k_part, _ = clean.split("=", 1)
        parsed = parse_key_spec(k_part.strip(), numeric_vk=False)
        if parsed is None or parsed.canonical != old_combo.canonical:
            continue
        if new_combo is None:
            lines[idx] = f"# {line}  # unbound via Xmemlauncher"
        else:
            _, rhs = line.split("=", 1)
            lines[idx] = f"{new_native_token} ={rhs}"
        replaced = True
        break

    if not replaced:
        raise KeyError(f"Active binding for {old_key_name!r} not found in {target_path.name}")

    _atomic_write_text(target_path, "\n".join(lines) + "\n")
    return target_path, created_custom


def apply_hotkey_edit(
    repo: Path | None,
    doc: RunConfDocument | None,
    binding: HotkeyBinding,
    new_combo: KeyCombo | None,
) -> str:
    """Apply a rebind, unbind, or switch-disable action for `binding`. Returns a short status message."""
    target = binding.edit_target
    if target is None:
        raise ValueError(f"{binding.action} is not directly editable.")

    if target.kind == "run_conf_switch":
        if doc is None:
            raise ValueError("Repository run.conf is not loaded.")
        doc.save_changes({target.key_path: target.disable_value})
        label = target.disable_label or f"Updated {target.key_path}"
        return f"{label} saved to run.conf."

    if new_combo is None and not target.allow_unbind:
        raise ValueError(f"{binding.action} cannot be unbound in {binding.owner_name}.")

    if new_combo is not None and not target.allows_combo(new_combo):
        if target.allowed_keys:
            allowed_desc = format_allowed_keys_summary(target.allowed_keys)
            raise ValueError(
                f"{new_combo.display} is not supported by {binding.owner_name} (allowed: {allowed_desc})."
            )
        raise ValueError(f"{new_combo.display} is not supported by this configuration format.")

    if target.kind == "run_conf_vk":
        if doc is None:
            raise ValueError("Repository run.conf is not loaded.")
        val = None if new_combo is None else format_key_for_target(new_combo, target.value_format)
        doc.save_changes({target.key_path: val})
        if new_combo is None:
            return f"Disabled {binding.action} in run.conf."
        return f"Bound {binding.action} to {new_combo.display} in run.conf."

    if target.kind == "native_keys":
        if repo is None or doc is None:
            raise ValueError("Select a VIctory-xmem repository first.")
        edited_path, created = rebind_native_keys_entry(repo, doc, target.key_path, new_combo)
        suffix = " (created local/native-keys.txt)" if created else ""
        if new_combo is None:
            return f"Unbound {binding.action} in {edited_path.name}{suffix}."
        return f"Rebound {binding.action} to {new_combo.display} in {edited_path.name}{suffix}."

    if target.file_path is None or not target.file_path.is_file():
        raise FileNotFoundError("Target config file no longer exists on disk.")

    if target.kind == "json":
        rebind_json_key(target.file_path, target.key_path, new_combo, target.value_format)
    elif target.kind in ("ini", "toml"):
        rebind_kv_file_key(target.file_path, target.key_path, new_combo, target.value_format)
    else:
        raise ValueError(f"Unsupported edit target kind: {target.kind!r}")

    if new_combo is None:
        return f"Unbound {binding.action} in {target.file_path.name}."
    return f"Rebound {binding.action} to {new_combo.display} in {target.file_path.name}."
