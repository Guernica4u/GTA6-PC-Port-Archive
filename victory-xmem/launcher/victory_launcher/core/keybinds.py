"""Pure-Python parser, conflict detector, and serializer for `native-keys.txt` KB/M bindings.

Zero GTK dependencies. Matches `crates/victory-loader/src/keyboard_events.rs`
exact key names (`key_code()`) and `KEY = play_actions | menu_actions` syntax
so every customized layout hot-reloads cleanly via `VICTORY_NATIVE_KEYS`.
"""

from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path

from victory_launcher.core.run_conf import RunConfDocument

LOCAL_NATIVE_KEYS_REL = Path("local/native-keys.txt")
DEFAULT_NATIVE_KEYS_REL = Path("config/native-keys.default.txt")

# Exact named keys accepted by `keyboard_events::key_code()` (canonical display case).
NAMED_KEYS: dict[str, str] = {
    "space": "Space",
    "shift": "Shift",
    "rightshift": "RightShift",
    "ctrl": "Ctrl",
    "rightctrl": "RightCtrl",
    "alt": "Alt",
    "rightalt": "RightAlt",
    "tab": "Tab",
    "esc": "Esc",
    "enter": "Enter",
    "backspace": "Backspace",
    "capslock": "CapsLock",
    "insert": "Insert",
    "delete": "Delete",
    "home": "Home",
    "end": "End",
    "pageup": "PageUp",
    "pagedown": "PageDown",
    "arrowup": "ArrowUp",
    "arrowdown": "ArrowDown",
    "arrowleft": "ArrowLeft",
    "arrowright": "ArrowRight",
    "comma": "Comma",
    "period": "Period",
    "minus": "Minus",
    "equals": "Equals",
    "leftbracket": "LeftBracket",
    "rightbracket": "RightBracket",
    "semicolon": "Semicolon",
    "quote": "Quote",
    "slash": "Slash",
    "backslash": "Backslash",
    "backquote": "Backquote",
    "leftclick": "LeftClick",
    "rightclick": "RightClick",
    "middleclick": "MiddleClick",
    "mouse4": "Mouse4",
    "mouse5": "Mouse5",
    "wheelup": "WheelUp",
    "wheeldown": "WheelDown",
}

# GDK keyval name -> canonical `native-keys.txt` key name.
GDK_KEYNAME_MAP: dict[str, str] = {
    "space": "Space",
    "Shift_L": "Shift",
    "Shift_R": "RightShift",
    "Control_L": "Ctrl",
    "Control_R": "RightCtrl",
    "Alt_L": "Alt",
    "Alt_R": "RightAlt",
    "Tab": "Tab",
    "ISO_Left_Tab": "Tab",
    "Escape": "Esc",
    "Return": "Enter",
    "KP_Enter": "Enter",
    "BackSpace": "Backspace",
    "Caps_Lock": "CapsLock",
    "Insert": "Insert",
    "Delete": "Delete",
    "Home": "Home",
    "End": "End",
    "Page_Up": "PageUp",
    "Page_Down": "PageDown",
    "Up": "ArrowUp",
    "Down": "ArrowDown",
    "Left": "ArrowLeft",
    "Right": "ArrowRight",
    "comma": "Comma",
    "period": "Period",
    "minus": "Minus",
    "equal": "Equals",
    "bracketleft": "LeftBracket",
    "bracketright": "RightBracket",
    "semicolon": "Semicolon",
    "apostrophe": "Quote",
    "slash": "Slash",
    "backslash": "Backslash",
    "grave": "Backquote",
}

# Plain-English primary descriptions matched against action lists.
_ACTION_LABELS: tuple[tuple[str, str, str], ...] = (
    ("INPUT_MOVE_UP_ONLY", "Movement", "Move Forward / Accelerate"),
    ("INPUT_MOVE_DOWN_ONLY", "Movement", "Move Backward / Brake"),
    ("INPUT_MOVE_LEFT_ONLY", "Movement", "Move Left / Steer Left"),
    ("INPUT_MOVE_RIGHT_ONLY", "Movement", "Move Right / Steer Right"),
    ("INPUT_JUMP", "Movement", "Jump / Handbrake"),
    ("INPUT_SPRINT", "Movement", "Sprint / Vehicle Boost"),
    ("INPUT_DUCK", "Movement", "Crouch / Dive"),
    ("VERTEX_WALK_TOGGLE", "Movement", "Walk Toggle / Push to Talk"),
    ("VERTEX_WALK_HOLD", "Movement", "Walk (Hold)"),
    ("INPUT_ATTACK", "Combat", "Fire / Primary Attack"),
    ("INPUT_AIM", "Combat", "Aim / Lock-On"),
    ("INPUT_RELOAD", "Combat", "Reload / Melee Attack"),
    ("INPUT_OPEN_WHEEL_MENU", "Combat", "Weapon Wheel / Quick Equip"),
    ("INPUT_COVER", "Combat", "Take Cover / Radio Next"),
    ("INPUT_TOGGLE_HOLSTER", "Combat", "Holster / Headlights"),
    ("INPUT_TOGGLE_WEAPON_SCOPE", "Combat", "Weapon Scope / Firing Mode"),
    ("INPUT_DETONATE", "Combat", "Detonate / Quick Use / Pickup"),
    ("INPUT_DROP_WEAPON", "Combat", "Drop Weapon"),
    ("INPUT_DROP_AMMO", "Combat", "Drop Ammo"),
    ("INPUT_ENTER", "Vehicle & World", "Enter / Exit Vehicle & Interact"),
    ("INPUT_VEH_HORN", "Vehicle & World", "Vehicle Horn / Context Action"),
    ("INPUT_LOOK_BEHIND", "Camera", "Look Behind / Focus Camera"),
    ("INPUT_OPEN_PHOTO_MODE", "Camera", "Photo Mode / Cinematic Cam"),
    ("INPUT_SWITCH_CHARACTER", "World", "Switch Character / Chat"),
    ("INPUT_PHONE", "World", "Phone / Accurate Aim"),
    ("INPUT_MAP", "Menus & HUD", "Map / Player Menu"),
    ("INPUT_REVEAL_HUD", "Menus & HUD", "Reveal HUD / Radar Mode"),
    ("INPUT_FRONTEND_PAUSE", "Menus & HUD", "Pause / Menu Back"),
    ("INPUT_FRONTEND_ACCEPT", "Menus & HUD", "Confirm / Skip Cutscene"),
    ("INPUT_SPECIAL_ABILITY", "Combat", "Special Ability"),
    ("INPUT_VEH_PREV_RADIO", "Radio", "Previous Radio Station"),
    ("INPUT_VEH_NEXT_RADIO", "Radio", "Next Radio Station"),
    ("INPUT_VEH_PREV_RADIO_TRACK", "Radio", "Previous Radio Track"),
    ("INPUT_VEH_NEXT_RADIO_TRACK", "Radio", "Next Radio Track"),
    ("INPUT_PREV_WEAPON", "Combat", "Previous Weapon / Zoom In"),
    ("INPUT_NEXT_WEAPON", "Combat", "Next Weapon / Zoom Out"),
    ("INPUT_VEH_HEADLIGHT", "Vehicle & World", "Headlights / Cover (Mouse)"),
    ("INPUT_SWITCH_SHOULDER", "Combat", "Switch Shoulder / Vehicle Duck"),
)


@dataclass(frozen=True)
class KeybindEntry:
    """One `KEY = play | menu` binding entry."""

    index: int
    key: str
    play_actions: tuple[str, ...]
    menu_actions: tuple[str, ...]
    category: str
    label: str
    default_key: str = ""

    @property
    def summary_actions(self) -> str:
        shown = list(self.play_actions[:3])
        if not shown:
            shown = list(self.menu_actions[:3])
        extra = max(0, len(self.play_actions) + len(self.menu_actions) - len(shown))
        base = ", ".join(shown)
        return f"{base} (+{extra} more)" if extra else base


@dataclass(frozen=True)
class KeybindDocument:
    """Parsed keybinds file with preserved header comments and conflict analysis."""

    source_path: Path | None
    is_custom: bool
    header_comments: tuple[str, ...]
    entries: tuple[KeybindEntry, ...]

    @property
    def duplicate_keys(self) -> dict[str, tuple[int, ...]]:
        """Map lowercased key -> indices of entries sharing that same key (len >= 2)."""
        by_key: dict[str, list[int]] = {}
        for entry in self.entries:
            norm = normalize_key_name(entry.key)
            if norm:
                by_key.setdefault(norm.lower(), []).append(entry.index)
        return {k: tuple(v) for k, v in by_key.items() if len(v) > 1}


def normalize_key_name(name: str) -> str | None:
    """Validate and canonicalize a `native-keys.txt` key name matching `keyboard_events::key_code`."""
    cleaned = name.strip()
    if not cleaned:
        return None
    low = cleaned.lower()
    if low in NAMED_KEYS:
        return NAMED_KEYS[low]
    up = cleaned.upper()
    if len(up) == 1 and up.isascii() and up.isalnum():
        return up
    if up.startswith("F") and up[1:].isdigit():
        num = int(up[1:])
        if 1 <= num <= 12:
            return f"F{num}"
    if up.startswith("NUMPAD") and up[6:].isdigit():
        num = int(up[6:])
        if 0 <= num <= 9:
            return f"Numpad{num}"
    return None


def gdk_keyname_to_native_key(gdk_name: str) -> str | None:
    """Map a GDK keyval name (from `Gdk.keyval_name`) into a valid `native-keys.txt` key name."""
    if not gdk_name:
        return None
    if gdk_name in GDK_KEYNAME_MAP:
        return GDK_KEYNAME_MAP[gdk_name]
    if gdk_name.startswith("KP_") and len(gdk_name) == 4 and gdk_name[3].isdigit():
        return f"Numpad{gdk_name[3]}"
    return normalize_key_name(gdk_name)


def _describe_entry(key: str, play: tuple[str, ...], menu: tuple[str, ...]) -> tuple[str, str]:
    action_set = set(play) | set(menu)
    for token, category, label in _ACTION_LABELS:
        if token in action_set:
            return category, label
    primary = play[0] if play else (menu[0] if menu else key)
    pretty = primary.removeprefix("INPUT_").removeprefix("VERTEX_").replace("_", " ").title()
    return "Other", pretty


def parse_native_keys_text(
    text: str,
    *,
    source_path: Path | None = None,
    is_custom: bool = False,
    defaults_by_actions: dict[tuple[tuple[str, ...], tuple[str, ...]], str] | None = None,
) -> KeybindDocument:
    """Parse `native-keys.txt` content into a structured `KeybindDocument`."""
    headers: list[str] = []
    entries: list[KeybindEntry] = []
    in_header = True
    def_map = defaults_by_actions or {}

    for raw in text.splitlines():
        stripped = raw.strip()
        if not stripped:
            if in_header and headers:
                in_header = False
            continue
        if stripped.startswith("#"):
            if in_header:
                headers.append(raw)
            continue
        in_header = False
        code_part = raw.split("#", 1)[0]
        if "=" not in code_part:
            continue
        key_raw, actions_raw = code_part.split("=", 1)
        canonical = normalize_key_name(key_raw)
        if canonical is None:
            continue
        if "|" in actions_raw:
            play_raw, menu_raw = actions_raw.split("|", 1)
        else:
            play_raw, menu_raw = actions_raw, ""
        play = tuple(tok.strip() for tok in play_raw.split(",") if tok.strip())
        menu = tuple(tok.strip() for tok in menu_raw.split(",") if tok.strip())
        if not play and not menu:
            continue
        cat, label = _describe_entry(canonical, play, menu)
        default_k = def_map.get((play, menu), canonical)
        entries.append(
            KeybindEntry(
                index=len(entries),
                key=canonical,
                play_actions=play,
                menu_actions=menu,
                category=cat,
                label=label,
                default_key=default_k,
            )
        )

    return KeybindDocument(
        source_path=source_path,
        is_custom=is_custom,
        header_comments=tuple(headers),
        entries=tuple(entries),
    )


def render_native_keys_text(doc: KeybindDocument, overrides: dict[int, str] | None = None) -> str:
    """Serialize a `KeybindDocument` (with optional index -> new_key overrides) to `native-keys.txt`."""
    ov = overrides or {}
    lines: list[str] = list(doc.header_comments) or [
        "# VIctory-xmem custom keyboard & mouse bindings (re-read within 1 s while playing).",
        "# Format: KEY = play actions | menu actions",
    ]
    lines.append("")
    for entry in doc.entries:
        key = ov.get(entry.index, entry.key)
        canonical = normalize_key_name(key) or entry.key
        play_str = ", ".join(entry.play_actions)
        if entry.menu_actions:
            menu_str = ", ".join(entry.menu_actions)
            lines.append(f"{canonical} = {play_str} | {menu_str}")
        else:
            lines.append(f"{canonical} = {play_str}")
    lines.append("")
    return "\n".join(lines)


def resolve_native_keys_path(repo: Path, doc: RunConfDocument | None = None) -> tuple[Path, bool]:
    """Return `(active_path, is_custom)` for `VICTORY_NATIVE_KEYS` or built-in defaults."""
    if doc is not None:
        val, _ = doc.effective_value("VICTORY_NATIVE_KEYS")
        cleaned = (val or "").strip()
        if cleaned:
            p = Path(cleaned).expanduser()
            if not p.is_absolute():
                p = repo / p
            if p.is_file():
                return p, True
    local_file = repo / LOCAL_NATIVE_KEYS_REL
    if local_file.is_file():
        return local_file, True
    return repo / DEFAULT_NATIVE_KEYS_REL, False


def load_keybinds(repo: Path, doc: RunConfDocument | None = None) -> KeybindDocument:
    """Load active keybinds (falling back cleanly to `config/native-keys.default.txt`)."""
    default_path = repo / DEFAULT_NATIVE_KEYS_REL
    def_map: dict[tuple[tuple[str, ...], tuple[str, ...]], str] = {}
    if default_path.is_file():
        def_doc = parse_native_keys_text(default_path.read_text(encoding="utf-8", errors="replace"))
        def_map = {(e.play_actions, e.menu_actions): e.key for e in def_doc.entries}

    active_path, is_custom = resolve_native_keys_path(repo, doc)
    if not active_path.is_file():
        return KeybindDocument(source_path=None, is_custom=False, header_comments=(), entries=())
    text = active_path.read_text(encoding="utf-8", errors="replace")
    return parse_native_keys_text(
        text,
        source_path=active_path,
        is_custom=is_custom,
        defaults_by_actions=def_map,
    )


def save_custom_keybinds(
    repo: Path,
    kb_doc: KeybindDocument,
    overrides: dict[int, str],
) -> Path:
    """Atomically write customized bindings to `local/native-keys.txt`."""
    dest = repo / LOCAL_NATIVE_KEYS_REL
    dest.parent.mkdir(parents=True, exist_ok=True)
    rendered = render_native_keys_text(kb_doc, overrides)
    tmp = dest.with_suffix(".txt.tmp")
    tmp.write_text(rendered, encoding="utf-8")
    os.replace(tmp, dest)
    return dest
