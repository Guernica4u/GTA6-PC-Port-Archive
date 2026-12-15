"""Named Mod Profiles (Vanilla, QOL Only, Full Modded, etc.) built atop in-place mod toggles.

Zero GTK dependencies. Stores profile definitions in `local/mods/profiles.json`
and applies them cleanly via `set_mod_enabled` / `set_local_mod_enabled` without
uninstalling mods or losing `.ini`/`.json` configs.
"""

from __future__ import annotations

import json
import os
import re
import time
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

from victory_launcher.core.mods import (
    InstalledModRecord,
    LocalModRecord,
    ModsCatalog,
    mods_dir_path,
    set_local_mod_enabled,
    set_mod_enabled,
)

MOD_PROFILES_FILENAME = "profiles.json"
_SLUG_RE = re.compile(r"[^a-z0-9]+")


@dataclass(frozen=True)
class ModProfile:
    """One saved set of enabled catalog and local mods."""

    slug: str
    name: str
    enabled_catalog_ids: tuple[str, ...]
    enabled_local_paths: tuple[str, ...]
    builtin: bool = False
    updated_ts: float = 0.0


def _profiles_path(repo: Path) -> Path:
    return mods_dir_path(repo) / MOD_PROFILES_FILENAME


def _slugify(name: str) -> str:
    return _SLUG_RE.sub("-", name.strip().lower()).strip("-")[:40] or "profile"


def _load_raw_profiles(repo: Path) -> dict[str, dict[str, object]]:
    p = _profiles_path(repo)
    if not p.is_file():
        return {}
    try:
        raw = json.loads(p.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return {}
    profs = raw.get("profiles") if isinstance(raw, dict) else None
    if not isinstance(profs, dict):
        return {}
    return {str(k): dict(v) for k, v in profs.items() if isinstance(v, dict) and str(k)}


def _save_raw_profiles(repo: Path, profiles: Mapping[str, Mapping[str, object]]) -> None:
    p = _profiles_path(repo)
    p.parent.mkdir(parents=True, exist_ok=True)
    tmp = p.with_suffix(".json.tmp")
    tmp.write_text(
        json.dumps({"version": 1, "profiles": profiles}, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    os.replace(tmp, p)


def list_mod_profiles(repo: Path) -> list[ModProfile]:
    """Return built-in `Vanilla (All Off)` plus all user-saved mod profiles."""
    out: list[ModProfile] = [
        ModProfile(
            slug="vanilla",
            name="Vanilla (All Mods Off)",
            enabled_catalog_ids=(),
            enabled_local_paths=(),
            builtin=True,
        )
    ]
    raw = _load_raw_profiles(repo)
    for slug, meta in sorted(raw.items(), key=lambda kv: str(kv[1].get("name", kv[0])).lower()):
        if slug == "vanilla":
            continue
        cat_ids = meta.get("enabled_catalog_ids")
        loc_paths = meta.get("enabled_local_paths")
        out.append(
            ModProfile(
                slug=slug,
                name=str(meta.get("name") or slug),
                enabled_catalog_ids=tuple(str(x) for x in cat_ids) if isinstance(cat_ids, list) else (),
                enabled_local_paths=tuple(str(x) for x in loc_paths) if isinstance(loc_paths, list) else (),
                builtin=False,
                updated_ts=float(meta.get("updated_ts") or 0.0),
            )
        )
    return out


def _local_mod_key(lmod: LocalModRecord) -> str:
    """Stable identifier for a local mod regardless of `.disabled` suffix."""
    return f"{lmod.location}/{lmod.display_name}"


def save_mod_profile(
    repo: Path,
    name: str,
    installed: Mapping[str, InstalledModRecord],
    local_mods: Sequence[LocalModRecord],
) -> tuple[bool, str, ModProfile | None]:
    """Save the currently enabled catalog + local mods as a named Mod Profile."""
    cleaned = name.strip()
    if not cleaned:
        return False, "Enter a mod profile name first.", None
    slug = _slugify(cleaned)
    if slug == "vanilla":
        return False, "“Vanilla” is reserved for the built-in All Mods Off preset.", None

    enabled_cat = sorted(mid for mid, rec in installed.items() if rec.enabled)
    enabled_loc = sorted(_local_mod_key(m) for m in local_mods if m.enabled)

    raw = _load_raw_profiles(repo)
    now = time.time()
    raw[slug] = {
        "name": cleaned,
        "enabled_catalog_ids": enabled_cat,
        "enabled_local_paths": enabled_loc,
        "updated_ts": now,
    }
    try:
        _save_raw_profiles(repo, raw)
    except OSError as exc:
        return False, f"Could not save mod profile: {exc}", None

    prof = ModProfile(
        slug=slug,
        name=cleaned,
        enabled_catalog_ids=tuple(enabled_cat),
        enabled_local_paths=tuple(enabled_loc),
        builtin=False,
        updated_ts=now,
    )
    return True, f"Saved mod profile “{cleaned}” ({len(enabled_cat) + len(enabled_loc)} enabled mod(s)).", prof


def delete_mod_profile(repo: Path, slug: str) -> tuple[bool, str]:
    """Delete a user-created mod profile."""
    if slug == "vanilla":
        return False, "Cannot delete the built-in Vanilla profile."
    raw = _load_raw_profiles(repo)
    if slug not in raw:
        return False, f"Mod profile not found: {slug}"
    name = str(raw[slug].get("name") or slug)
    del raw[slug]
    try:
        _save_raw_profiles(repo, raw)
    except OSError as exc:
        return False, f"Could not delete mod profile: {exc}"
    return True, f"Deleted mod profile “{name}”."


def apply_mod_profile(
    repo: Path,
    slug: str,
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    local_mods: Sequence[LocalModRecord],
) -> tuple[bool, str]:
    """Switch enabled/disabled states in place to match the selected Mod Profile."""
    profiles = {p.slug: p for p in list_mod_profiles(repo)}
    profile = profiles.get(slug)
    if profile is None:
        return False, f"Unknown mod profile: {slug}"

    want_cat = set(profile.enabled_catalog_ids)
    want_loc = set(profile.enabled_local_paths)

    # Guard against mutually incompatible frameworks inside a hand-edited profile.
    want_frameworks: list[str] = []
    for mid in sorted(want_cat):
        entry = catalog.mod_by_id(mid)
        if entry is not None and entry.is_framework and mid in installed:
            want_frameworks.append(mid)
    if len(want_frameworks) > 1:
        return (
            False,
            f"Profile “{profile.name}” enables incompatible frameworks simultaneously: {', '.join(want_frameworks)}.",
        )

    changed = 0
    errors: list[str] = []

    # 1. Disable everything NOT wanted first so framework exclusivity never collides.
    for mid, rec in sorted(installed.items()):
        if mid not in want_cat and rec.enabled:
            ok, msg = set_mod_enabled(repo, mid, enabled=False)
            if ok:
                changed += 1
            else:
                errors.append(msg)
    for lmod in local_mods:
        if _local_mod_key(lmod) not in want_loc and lmod.enabled:
            ok, msg, _ = set_local_mod_enabled(lmod.path, enabled=False)
            if ok:
                changed += 1
            else:
                errors.append(msg)

    # 2. Enable wanted mods (frameworks first, then plugins).
    enable_order = sorted(
        (mid for mid in want_cat if mid in installed),
        key=lambda mid: (0 if (catalog.mod_by_id(mid) and catalog.mod_by_id(mid).is_framework) else 1, mid),
    )
    for mid in enable_order:
        if not installed[mid].enabled:
            ok, msg = set_mod_enabled(repo, mid, enabled=True)
            if ok:
                changed += 1
            else:
                errors.append(msg)
    for lmod in local_mods:
        if _local_mod_key(lmod) in want_loc and not lmod.enabled:
            ok, msg, _ = set_local_mod_enabled(lmod.path, enabled=True)
            if ok:
                changed += 1
            else:
                errors.append(msg)

    if errors:
        return False, f"Applied “{profile.name}” with errors: {errors[0]}"
    return True, f"Applied mod profile “{profile.name}” ({changed} mod(s) toggled)."
