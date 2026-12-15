"""Host-side local file-IPC daemon for VIctory's in-game Quick Access Menu (QAM).

Zero GTK dependencies (pure Python stdlib + XmemLauncher core modules). Bridges host-only
capabilities across `unshare -cnm` and Flatpak boundaries via atomic JSON files under
`<repo>/local/overlay/`:

- PipeWire / PulseAudio sink switching, master volume & mute (`pactl`)
- Spotify Radio / MPRIS track metadata and playback controls (`playerctl`)
- Wave 2 atomic Quick Save Backups & Save Profile status (`saves.py`)
- Wave 4 Mod Profiles, installed mod hotkey conflict census, safe `.ini`/`.json`/`.toml`
  live config editor, and VISE script reload marker (`mod_profiles.py`, `mods.py`)
- In-place inode-preserving MangoApp overlay toggle (`MANGOHUD_CONFIGFILE`, matching
  pindu-launcher's MangoApp protocol)
- Steam Overlay bridge status diagnostics

Can be executed directly alongside `./run.sh play`:
    PYTHONPATH=launcher python3 -m victory_launcher.core.overlay_ipc --repo <repo> --watch-pid <pid>
"""

from __future__ import annotations

import argparse
import json
import os
import re
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any

from victory_launcher.core import keybinds, mod_profiles, mods, saves, spotify_bridge

IPC_SCHEMA_V1 = 1
MAX_IPC_JSON_BYTES = 256 * 1024

_HOTKEY_RE = re.compile(
    r"\b(Ctrl\+Shift\+F(?:1[0-2]|[1-9])|Shift\+F(?:1[0-2]|[1-9])|Ctrl\+\d|F(?:1[0-2]|[1-9])|Insert|Delete|Home|End)\b",
    re.IGNORECASE,
)
_PCT_RE = re.compile(r"(\d{1,3})%")
_ALLOWED_MEDIA_ACTIONS = frozenset({"play-pause", "previous", "next"})
_SAFE_SINK_RE = re.compile(r"^[A-Za-z0-9._:@/-]{1,160}$")

CmdRunner = Callable[[Sequence[str], float], tuple[int, str]]


def _default_run_cmd(argv: Sequence[str], timeout: float = 2.0) -> tuple[int, str]:
    try:
        proc = subprocess.run(
            list(argv),
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        return proc.returncode, (proc.stdout or "")
    except (OSError, subprocess.SubprocessError):
        return 127, ""


def _atomic_write_json(path: Path, payload: Mapping[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.tmp")
    tmp.write_text(json.dumps(payload, separators=(",", ":")) + "\n", encoding="utf-8")
    os.replace(tmp, path)


# ---------------------------------------------------------------------------
# MangoApp in-place inode-preserving toggle (pindu-launcher protocol)
# ---------------------------------------------------------------------------


def mangoapp_config_file(environ: Mapping[str, str] | None = None) -> Path | None:
    """Return the writable `MANGOHUD_CONFIGFILE` path when MangoApp is active."""
    env = os.environ if environ is None else environ
    raw = env.get("MANGOHUD_CONFIGFILE", "").strip()
    if not raw:
        return None
    path = Path(raw)
    if not path.is_file() or path.is_symlink():
        return None
    if not os.access(path, os.W_OK):
        return None
    return path


def mangoapp_is_enabled(path: Path) -> bool:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False
    return "no_display" not in text.lower()


def mangoapp_set_enabled(path: Path, enabled: bool) -> bool:
    """Rewrite `MANGOHUD_CONFIGFILE` in place, preserving its inode for inotify."""
    content = "preset=2\n" if enabled else "no_display\n"
    try:
        with path.open("r+", encoding="utf-8") as fh:
            fh.seek(0)
            fh.write(content)
            fh.truncate()
        return True
    except OSError:
        return False


# ---------------------------------------------------------------------------
# PipeWire / PulseAudio & MPRIS / Spotify probing and control
# ---------------------------------------------------------------------------


def parse_pactl_sinks(raw: str) -> list[dict[str, str]]:
    sinks: list[dict[str, str]] = []
    for line in raw.splitlines():
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        name = parts[1].strip()
        if not name or not _SAFE_SINK_RE.match(name):
            continue
        # Produce a concise label from PipeWire/PulseAudio sink names.
        short = name.rsplit(".", 1)[-1].replace("_", " ").replace("-", " ").strip()
        label = short[:34] if short else name[:34]
        sinks.append({"name": name, "label": label})
    return sinks


def probe_audio_state(run_cmd: CmdRunner = _default_run_cmd) -> dict[str, Any]:
    rc_def, out_def = run_cmd(["pactl", "get-default-sink"], 1.5)
    active_sink = out_def.strip().splitlines()[0].strip() if rc_def == 0 and out_def.strip() else ""
    rc_list, out_list = run_cmd(["pactl", "list", "short", "sinks"], 1.5)
    sinks = parse_pactl_sinks(out_list) if rc_list == 0 else []

    volume_pct = 100
    muted = False
    if rc_def == 0:
        rc_vol, out_vol = run_cmd(["pactl", "get-sink-volume", "@DEFAULT_SINK@"], 1.5)
        if rc_vol == 0:
            m = _PCT_RE.search(out_vol)
            if m:
                volume_pct = max(0, min(150, int(m.group(1))))
        rc_mute, out_mute = run_cmd(["pactl", "get-sink-mute", "@DEFAULT_SINK@"], 1.5)
        if rc_mute == 0:
            muted = "yes" in out_mute.lower()

    rc_sp, out_sp = run_cmd(
        ["playerctl", "-p", "spotify", "metadata", "--format", "{{status}}\t{{artist}}\t{{title}}"],
        1.5,
    )
    if rc_sp != 0 or not out_sp.strip():
        rc_sp, out_sp = run_cmd(
            ["playerctl", "metadata", "--format", "{{status}}\t{{artist}}\t{{title}}"],
            1.5,
        )
    status, artist, title = spotify_bridge.parse_playerctl_metadata(out_sp if rc_sp == 0 else "")

    return {
        "available": rc_def == 0,
        "volume_pct": volume_pct,
        "muted": muted,
        "active_sink": active_sink,
        "sinks": sinks,
        "media_status": status,
        "media_artist": artist,
        "media_title": title,
    }


# ---------------------------------------------------------------------------
# Mod hotkey census & safe .ini / .json / .toml live config editor
# ---------------------------------------------------------------------------


def extract_primary_hotkey(controls_text: str) -> str:
    m = _HOTKEY_RE.search(controls_text or "")
    if not m:
        return ""
    tok = m.group(1)
    return tok.upper() if tok.lower().startswith("f") else tok


def _is_confined_plain_file(root: Path, candidate: Path) -> bool:
    try:
        resolved_root = root.resolve()
        if candidate.is_symlink() or not candidate.is_file():
            return False
        resolved_cand = candidate.resolve()
        resolved_cand.relative_to(resolved_root)
        return True
    except (OSError, ValueError):
        return False


def _parse_bool_choices(raw: str) -> tuple[str, list[str]] | None:
    low = raw.strip().lower()
    if low in ("true", "false"):
        return low, ["false", "true"]
    if low in ("on", "off"):
        return low, ["off", "on"]
    if low in ("yes", "no"):
        return low, ["no", "yes"]
    if low in ("0", "1"):
        return low, ["0", "1"]
    return None


_OPAQUE_HEX_KEY_RE = re.compile(r"^(?:0x)?[0-9a-fA-F]{7,16}$")


def _is_human_config_key(key: str) -> bool:
    if not key or len(key) > 40:
        return False
    # Skip opaque hash-only keys (e.g., HomeSweetHome.early.ini `[sets] b1944400 = 0`).
    if _OPAQUE_HEX_KEY_RE.match(key):
        return False
    return True


def _scan_ini_or_toml_configs(
    mod_id: str,
    mod_name: str,
    rel_path: str,
    path: Path,
    *,
    limit: int = 8,
) -> list[dict[str, Any]]:
    try:
        if path.stat().st_size > 64 * 1024:
            return []
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return []
    section = ""
    out: list[dict[str, Any]] = []
    for raw_line in lines:
        line = raw_line.strip()
        if not line or line.startswith(("#", ";", "//")):
            continue
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1].strip()
            continue
        if "=" not in line:
            continue
        key, rhs = line.split("=", 1)
        key = key.strip()
        # Strip inline comment outside quotes.
        val = rhs.split("#", 1)[0].split(";", 1)[0].strip().strip('"').strip("'")
        if not _is_human_config_key(key):
            continue
        parsed = _parse_bool_choices(val)
        if parsed is None:
            continue
        norm_val, choices = parsed
        out.append(
            {
                "mod_id": mod_id,
                "mod_name": mod_name,
                "rel_path": rel_path,
                "section": section,
                "key": key,
                "label": key.replace("_", " ").strip(),
                "value": norm_val,
                "choices": choices,
            }
        )
        if len(out) >= limit:
            break
    return out


def _scan_json_configs(
    mod_id: str,
    mod_name: str,
    rel_path: str,
    path: Path,
    *,
    limit: int = 8,
) -> list[dict[str, Any]]:
    try:
        if path.stat().st_size > 64 * 1024:
            return []
        data = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return []
    if not isinstance(data, dict):
        return []
    out: list[dict[str, Any]] = []
    for key, val in data.items():
        if not isinstance(key, str) or len(key) > 40:
            continue
        if isinstance(val, bool):
            out.append(
                {
                    "mod_id": mod_id,
                    "mod_name": mod_name,
                    "rel_path": rel_path,
                    "section": "",
                    "key": key,
                    "label": key.replace("_", " ").strip(),
                    "value": "true" if val else "false",
                    "choices": ["false", "true"],
                }
            )
            if len(out) >= limit:
                break
    return out


def set_mod_config_value(
    mods_root: Path,
    rel_path: str,
    section: str,
    key: str,
    value: str,
) -> tuple[bool, str]:
    """Safely update one key inside a preserved `.ini`/`.toml`/`.json` under `mods_root`."""
    if not rel_path or rel_path.startswith("/") or ".." in Path(rel_path).parts:
        return False, "Invalid config path"
    target = mods_root / rel_path
    if not _is_confined_plain_file(mods_root, target):
        return False, f"Config file not found or outside mods/: {rel_path}"

    ext = target.suffix.lower()
    if ext == ".json":
        try:
            data = json.loads(target.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            return False, f"Invalid JSON: {exc}"
        if not isinstance(data, dict) or key not in data:
            return False, f"Key {key!r} not found in {rel_path}"
        old = data[key]
        if isinstance(old, bool):
            data[key] = value.strip().lower() in ("true", "1", "yes", "on")
        elif isinstance(old, int):
            try:
                data[key] = int(value)
            except ValueError:
                return False, f"Expected integer for {key!r}"
        elif isinstance(old, float):
            try:
                data[key] = float(value)
            except ValueError:
                return False, f"Expected number for {key!r}"
        else:
            data[key] = value
        _atomic_write_json(target, data)
        return True, f"Updated {rel_path}: {key}={value}"

    if ext in (".ini", ".toml", ".cfg"):
        try:
            lines = target.read_text(encoding="utf-8", errors="replace").splitlines(keepends=True)
        except OSError as exc:
            return False, f"Could not read {rel_path}: {exc}"
        cur_section = ""
        replaced = False
        new_lines: list[str] = []
        for raw_line in lines:
            stripped = raw_line.strip()
            if stripped.startswith("[") and stripped.endswith("]"):
                cur_section = stripped[1:-1].strip()
                new_lines.append(raw_line)
                continue
            if (
                not replaced
                and cur_section == section
                and "=" in stripped
                and not stripped.startswith(("#", ";", "//"))
            ):
                lhs, rhs = raw_line.split("=", 1)
                if lhs.strip() == key:
                    ending = "\r\n" if raw_line.endswith("\r\n") else ("\n" if raw_line.endswith("\n") else "")
                    rhs_body = rhs[:-len(ending)] if ending else rhs
                    comment_suffix = ""
                    for marker in ("#", ";"):
                        c_idx = rhs_body.find(marker)
                        if c_idx != -1:
                            ws_start = c_idx
                            while ws_start > 0 and rhs_body[ws_start - 1] in (" ", "\t"):
                                ws_start -= 1
                            comment_suffix = rhs_body[ws_start:]
                            break
                    pad = " " if rhs.startswith(" ") else ""
                    new_lines.append(f"{lhs}={pad}{value}{comment_suffix}{ending}")
                    replaced = True
                    continue
            new_lines.append(raw_line)
        if not replaced:
            return False, f"Key {key!r} not found in {rel_path}"
        tmp = target.with_name(f".{target.name}.tmp")
        tmp.write_text("".join(new_lines), encoding="utf-8")
        os.replace(tmp, target)
        return True, f"Updated {rel_path}: {key}={value}"

    return False, f"Unsupported config type: {ext}"


def probe_mods_state(repo: Path) -> dict[str, Any]:
    mods_root = repo / "local" / "mods"
    catalog = mods.load_mods_catalog(repo)
    installed = mods.scan_installed_mods(repo)
    installed_ids = {mid for mid, rec in installed.items() if rec.enabled}

    installed_entries = [e for e in catalog.mods if e.id in installed_ids]
    hotkey_by_id: dict[str, str] = {}
    for entry in installed_entries:
        hk = extract_primary_hotkey(entry.controls)
        if hk:
            hotkey_by_id[entry.id] = hk
            for cap in entry.provides:
                hotkey_by_id.setdefault(cap, hk)

    hotkeys: list[dict[str, str]] = []
    configs: list[dict[str, Any]] = []
    seen_files: set[str] = set()

    for entry in installed_entries:
        hk = extract_primary_hotkey(entry.controls)
        # Skip submods/addons that share their parent dependency's menu hotkey
        # (e.g., Heavy Weight opens inside Kerosene's F7 Addons menu).
        inherited_from_dep = hk and any(
            hotkey_by_id.get(dep, "").upper() == hk.upper()
            for dep in entry.dependencies
        )
        if hk and not inherited_from_dep:
            hotkeys.append({"name": entry.name, "hotkey": hk})
        for rel in entry.preserve_files:
            if rel in seen_files:
                continue
            seen_files.add(rel)
            cand = mods_root / rel
            if not _is_confined_plain_file(mods_root, cand):
                continue
            ext = cand.suffix.lower()
            if ext == ".json":
                configs.extend(_scan_json_configs(entry.id, entry.name, rel, cand))
            elif ext in (".ini", ".toml", ".cfg"):
                configs.extend(_scan_ini_or_toml_configs(entry.id, entry.name, rel, cand))

    profiles = mod_profiles.list_mod_profiles(repo)
    profile_names = [p.name for p in profiles]
    return {
        "active_profile": "",
        "profiles": profile_names,
        "catalog_hotkeys": hotkeys,
        "configs": configs[:24],
    }


def probe_saves_state(repo: Path) -> dict[str, Any]:
    title_dir = saves.resolve_title_dir(repo)
    saves_dir = saves.resolve_saves_dir(repo)
    inv = saves.inspect_saves(saves_dir) if saves_dir.is_dir() else None
    prof_state = saves.list_save_profiles(title_dir)
    backups = saves.list_backups(title_dir, repo=repo)
    last_label = ""
    if backups:
        ts = backups[0].created_ts
        if ts > 0:
            last_label = datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M")
        else:
            last_label = backups[0].reason or backups[0].backup_id
    return {
        "active_profile": prof_state.active_slug or "default",
        "slot_count": inv.readable_slot_count if inv else 0,
        "backup_count": len(backups),
        "last_backup": last_label,
    }


def probe_steam_overlay_state(environ: Mapping[str, str] | None = None) -> dict[str, Any]:
    env = os.environ if environ is None else environ
    preload = bool(env.get("VICTORY_WINE_LD_PRELOAD", "").strip()) or (
        "gameoverlayrenderer.so" in env.get("LD_PRELOAD", "")
    )
    wayland_layer = env.get("WINE_WAYLAND_STEAM_OVERLAY_LAYER", "") == "1"
    disabled = env.get("DISABLE_VK_LAYER_VALVE_steam_overlay_1", "") == "1"
    steam_session = bool(
        env.get("SteamGameId") or env.get("SteamOverlayGameId") or env.get("SteamAppId")
    )
    if disabled:
        mode = "Disabled"
    elif wayland_layer:
        mode = "Wayland (GE vkroots layer)"
    elif preload or env.get("ENABLE_VK_LAYER_VALVE_steam_overlay_1") == "1":
        mode = "X11 / Gamescope Steam Overlay"
    elif steam_session:
        mode = "Steam (no gameoverlayrenderer.so)"
    else:
        mode = "Stand-alone (not via Steam)"
    return {
        "mode": mode,
        "wayland_layer": wayland_layer,
        "preload_active": preload,
    }


def probe_keybinds_state(repo: Path) -> dict[str, Any]:
    try:
        doc = keybinds.load_keybinds(repo)
        return {"file_exists": doc.is_custom, "override_count": len(doc.entries) if doc.is_custom else 0}
    except (OSError, ValueError):
        return {"file_exists": False, "override_count": 0}


# ---------------------------------------------------------------------------
# Main Host IPC Daemon
# ---------------------------------------------------------------------------


@dataclass
class OverlayIpcDaemon:
    repo: Path
    overlay_dir: Path
    run_cmd: CmdRunner = _default_run_cmd
    environ: Mapping[str, str] | None = None
    _last_host_payload: str = ""

    def build_host_state(self) -> dict[str, Any]:
        env = os.environ if self.environ is None else self.environ
        ma_file = mangoapp_config_file(env)
        return {
            "schema": IPC_SCHEMA_V1,
            "audio": probe_audio_state(self.run_cmd),
            "saves": probe_saves_state(self.repo),
            "mods": probe_mods_state(self.repo),
            "mangoapp": {
                "available": ma_file is not None,
                "enabled": mangoapp_is_enabled(ma_file) if ma_file is not None else False,
            },
            "steam_overlay": probe_steam_overlay_state(env),
            "keybinds": probe_keybinds_state(self.repo),
        }

    def publish_host_state(self, *, force: bool = False) -> bool:
        state = self.build_host_state()
        encoded = json.dumps(state, sort_keys=True, separators=(",", ":"))
        if not force and encoded == self._last_host_payload:
            return False
        _atomic_write_json(self.overlay_dir / "host_state.json", state)
        self._last_host_payload = encoded
        return True

    def handle_request(self, req: Mapping[str, Any]) -> tuple[bool, str]:
        kind = str(req.get("kind", "")).strip()
        env = os.environ if self.environ is None else self.environ

        if kind == "quick_backup":
            reason = str(req.get("reason", "qam-quick-backup")).strip() or "qam-quick-backup"
            title_dir = saves.resolve_title_dir(self.repo)
            res = saves.create_backup(title_dir, reason=reason)
            return res.ok, res.message

        if kind == "audio_set_volume":
            try:
                pct = max(0, min(120, int(req.get("volume_pct", 100))))
            except (TypeError, ValueError):
                return False, "Invalid volume_pct"
            rc, _ = self.run_cmd(["pactl", "set-sink-volume", "@DEFAULT_SINK@", f"{pct}%"], 1.5)
            return (rc == 0, f"Volume set to {pct}%" if rc == 0 else "pactl failed")

        if kind == "audio_set_mute":
            muted = bool(req.get("muted", False))
            rc, _ = self.run_cmd(["pactl", "set-sink-mute", "@DEFAULT_SINK@", "1" if muted else "0"], 1.5)
            return (rc == 0, ("Muted" if muted else "Unmuted") if rc == 0 else "pactl failed")

        if kind == "audio_set_sink":
            sink = str(req.get("sink", "")).strip()
            if not _SAFE_SINK_RE.match(sink):
                return False, "Invalid sink name"
            rc, _ = self.run_cmd(["pactl", "set-default-sink", sink], 1.5)
            return (rc == 0, f"Output -> {sink}" if rc == 0 else "Failed to switch output")

        if kind == "media_control":
            action = str(req.get("action", "")).strip()
            if action not in _ALLOWED_MEDIA_ACTIONS:
                return False, f"Unknown media action {action!r}"
            rc, _ = self.run_cmd(["playerctl", "-p", "spotify", action], 1.5)
            if rc != 0:
                rc, _ = self.run_cmd(["playerctl", action], 1.5)
            return (rc == 0, f"Media: {action}" if rc == 0 else "No active MPRIS player")

        if kind == "mangohud_toggle":
            ma_file = mangoapp_config_file(env)
            if ma_file is None:
                return False, "MangoApp not active in this session"
            enabled = bool(req.get("enabled", False))
            ok = mangoapp_set_enabled(ma_file, enabled)
            return ok, ("MangoApp ON" if enabled else "MangoApp OFF") if ok else "Could not write MangoApp config"

        if kind == "mod_profile_apply":
            name = str(req.get("name", "")).strip()
            profiles = mod_profiles.list_mod_profiles(self.repo)
            match = next((p for p in profiles if p.name == name or p.slug == name), None)
            if match is None:
                return False, f"Mod profile {name!r} not found"
            catalog = mods.load_mods_catalog(self.repo)
            installed = mods.scan_installed_mods(self.repo)
            local_mods = mods.scan_local_mods(self.repo, installed, catalog)
            ok, msg = mod_profiles.apply_mod_profile(
                self.repo, match.slug, catalog, installed, local_mods
            )
            return ok, f"{msg} (Save & Restart to activate)" if ok else msg

        if kind == "mod_config_set":
            return set_mod_config_value(
                self.repo / "local" / "mods",
                str(req.get("rel_path", "")),
                str(req.get("section", "")),
                str(req.get("key", "")),
                str(req.get("value", "")),
            )

        if kind == "vise_reload":
            vise_dir = self.repo / "local" / "mods" / "vise"
            if not vise_dir.is_dir():
                return False, "VISE is not installed in local/mods/vise"
            marker = vise_dir / ".reload"
            try:
                marker.write_text(f"{int(time.time())}\n", encoding="utf-8")
                return True, "Signalled VISE script reload"
            except OSError as exc:
                return False, f"VISE reload failed: {exc}"

        if kind == "screenshot":
            shot_dir = self.repo / "local" / "screenshots"
            shot_dir.mkdir(parents=True, exist_ok=True)
            out_path = shot_dir / f"victory-{datetime.now().strftime('%Y%m%d-%H%M%S')}.png"
            for tool in (
                ["grim", str(out_path)],
                ["gnome-screenshot", "-f", str(out_path)],
                ["spectacle", "-b", "-n", "-o", str(out_path)],
            ):
                rc, _ = self.run_cmd(tool, 3.0)
                if rc == 0 and out_path.is_file():
                    return True, f"Saved {out_path.name}"
            return False, "No desktop screenshot tool available (use Steam F12)"

        return False, f"Unknown IPC request kind {kind!r}"

    def process_requests(self) -> int:
        req_dir = self.overlay_dir / "requests"
        if not req_dir.is_dir():
            return 0
        resp_dir = self.overlay_dir / "responses"
        handled = 0
        files = sorted(
            p for p in req_dir.iterdir()
            if p.is_file() and not p.is_symlink() and p.name.endswith(".json") and not p.name.startswith(".")
        )
        for path in files:
            seq = 0
            ok = False
            msg = "Malformed request"
            try:
                if path.stat().st_size <= MAX_IPC_JSON_BYTES:
                    req = json.loads(path.read_text(encoding="utf-8"))
                    if isinstance(req, dict):
                        seq = int(req.get("seq", 0))
                        ok, msg = self.handle_request(req)
            except (OSError, ValueError) as exc:
                msg = f"IPC error: {exc}"
            finally:
                try:
                    path.unlink(missing_ok=True)
                except OSError:
                    pass
            if seq > 0:
                _atomic_write_json(
                    resp_dir / f"{seq:08d}.json",
                    {"schema": IPC_SCHEMA_V1, "seq": seq, "ok": ok, "message": msg},
                )
            handled += 1
        return handled

    def run_once(self, *, force_publish: bool = False) -> int:
        handled = self.process_requests()
        self.publish_host_state(force=force_publish or handled > 0)
        return handled

    def serve(self, *, watch_pid: int | None = None, poll_interval: float = 0.25) -> int:
        running = True

        def _stop(_signum: int, _frame: Any) -> None:
            nonlocal running
            running = False

        signal.signal(signal.SIGTERM, _stop)
        signal.signal(signal.SIGINT, _stop)

        self.overlay_dir.mkdir(parents=True, exist_ok=True)
        self.run_once(force_publish=True)
        last_probe = time.monotonic()

        while running:
            if watch_pid is not None and watch_pid > 1:
                try:
                    os.kill(watch_pid, 0)
                except ProcessLookupError:
                    break
                except PermissionError:
                    pass
            handled = self.process_requests()
            now = time.monotonic()
            if handled > 0 or (now - last_probe) >= 1.5:
                self.publish_host_state(force=handled > 0)
                last_probe = now
            time.sleep(poll_interval)
        return 0


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="overlay_ipc",
        description="Host local-file IPC bridge for VIctory's in-game Quick Access Menu.",
    )
    parser.add_argument("--repo", required=True, help="Path to VIctory-xmem repository root.")
    parser.add_argument("--overlay-dir", default="", help="Override local/overlay IPC directory.")
    parser.add_argument("--watch-pid", type=int, default=0, help="Exit automatically when this PID exits.")
    parser.add_argument("--once", action="store_true", help="Process pending requests once and exit.")
    ns = parser.parse_args(argv)

    repo = Path(ns.repo).expanduser().resolve()
    overlay_dir = (
        Path(ns.overlay_dir).expanduser().resolve()
        if ns.overlay_dir
        else repo / "local" / "overlay"
    )
    daemon = OverlayIpcDaemon(repo=repo, overlay_dir=overlay_dir)
    if ns.once:
        daemon.run_once(force_publish=True)
        return 0
    return daemon.serve(watch_pid=ns.watch_pid or None)


if __name__ == "__main__":
    raise SystemExit(main())
