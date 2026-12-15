"""Pure-Python mod catalog, install-state inspection, dependency & conflict planning.

Never imports `gi` so all mod discovery, filtering, dependency resolution, and
conflict checks are fast and unit-testable without a display server.
"""

from __future__ import annotations

import json
import re
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

_BUNDLED_CATALOG = Path(__file__).resolve().parent / "mods_catalog.json"
_MOD_ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]*$")


def is_valid_mod_id(mod_id: str) -> bool:
    """Return True when `mod_id` is a safe catalog identifier."""
    return bool(mod_id and _MOD_ID_RE.fullmatch(mod_id))


def mods_dir_path(repo: Path) -> Path:
    """Return the local mods folder inside a VIctory-xmem repository checkout."""
    return repo / "local" / "mods"


@dataclass(frozen=True)
class ModCategory:
    """One curated category section on the Mods page."""

    id: str
    title: str
    short_title: str
    subtitle: str
    icon: str
    accent: str
    order: int


@dataclass(frozen=True)
class ModEntry:
    """Catalog metadata for one open-source mod."""

    id: str
    name: str
    category: str
    author: str
    license: str
    language: str
    icon: str
    summary: str
    description: str
    controls: str
    compatibility_notes: str
    repo_url: str
    source_type: str
    repo_slug: str
    dependencies: tuple[str, ...]
    provides: tuple[str, ...]
    conflicts: tuple[str, ...]
    requires_game_dir: bool
    install_mode: str
    preserve_files: tuple[str, ...]
    tags: tuple[str, ...]

    @property
    def is_framework(self) -> bool:
        return self.category == "frameworks"

    @property
    def source_label(self) -> str:
        if self.source_type == "github_release":
            return "GitHub Release"
        if self.source_type == "github_git":
            return "Git Repository"
        if self.source_type == "codefloe_repo":
            return "Codefloe"
        return "Repository"

    @property
    def install_location_label(self) -> str:
        if self.install_mode == "truekeys_installer":
            return "Game dump folder (GAME)"
        if self.id == "vise":
            return "local/mods/vise/"
        if "vise" in self.dependencies:
            return "local/mods/vise/"
        return "local/mods/"


@dataclass(frozen=True)
class InstalledModRecord:
    """Observed on-disk installation state for one mod."""

    id: str
    version: str
    installed_at_utc: str = ""
    source_url: str = ""
    file_count: int = 0
    install_mode: str = "files"
    game_dir: str = ""
    manual: bool = False


@dataclass(frozen=True)
class ModsCatalog:
    """Loaded catalog of categories and open-source mods."""

    schema_version: int
    categories: tuple[ModCategory, ...]
    mods: tuple[ModEntry, ...]

    def mod_by_id(self, mod_id: str) -> ModEntry | None:
        for mod in self.mods:
            if mod.id == mod_id:
                return mod
        return None

    def category_by_id(self, category_id: str) -> ModCategory | None:
        for cat in self.categories:
            if cat.id == category_id:
                return cat
        return None

    def mods_in_category(self, category_id: str) -> list[ModEntry]:
        return [m for m in self.mods if m.category == category_id]


@dataclass(frozen=True)
class InstallPlan:
    """Resolved pre-flight dependency, conflict, and prerequisite check for installing a mod."""

    mod: ModEntry
    missing_dependencies: tuple[ModEntry, ...]
    conflicts: tuple[ModEntry, ...]
    requires_game_dir: bool
    game_dir_ready: bool
    already_installed: bool

    @property
    def has_blockers(self) -> bool:
        return self.requires_game_dir and not self.game_dir_ready

    @property
    def needs_confirmation(self) -> bool:
        return bool(self.missing_dependencies or self.conflicts)


@dataclass(frozen=True)
class UninstallPlan:
    """Resolved dependent-mod check before uninstalling a mod."""

    mod: ModEntry
    dependents: tuple[ModEntry, ...]
    is_installed: bool


def _parse_catalog(raw: Mapping[str, Any]) -> ModsCatalog:
    cats: list[ModCategory] = []
    for item in raw.get("categories", []):
        if not isinstance(item, dict) or not item.get("id"):
            continue
        cats.append(
            ModCategory(
                id=str(item["id"]),
                title=str(item.get("title", item["id"])),
                short_title=str(item.get("short_title", item.get("title", item["id"]))),
                subtitle=str(item.get("subtitle", "")),
                icon=str(item.get("icon", "application-x-addon-symbolic")),
                accent=str(item.get("accent", "blue")),
                order=int(item.get("order", len(cats))),
            )
        )
    cats.sort(key=lambda c: c.order)

    mods: list[ModEntry] = []
    for item in raw.get("mods", []):
        if not isinstance(item, dict) or not item.get("id"):
            continue
        mods.append(
            ModEntry(
                id=str(item["id"]),
                name=str(item.get("name", item["id"])),
                category=str(item.get("category", "world")),
                author=str(item.get("author", "")),
                license=str(item.get("license", "Open Source")),
                language=str(item.get("language", "")),
                icon=str(item.get("icon", "application-x-addon-symbolic")),
                summary=str(item.get("summary", "")),
                description=str(item.get("description", "")),
                controls=str(item.get("controls", "")),
                compatibility_notes=str(item.get("compatibility_notes", "")),
                repo_url=str(item.get("repo_url", "")),
                source_type=str(item.get("source_type", "github_release")),
                repo_slug=str(item.get("repo_slug", "")),
                dependencies=tuple(str(x) for x in item.get("dependencies", [])),
                provides=tuple(str(x) for x in item.get("provides", [])),
                conflicts=tuple(str(x) for x in item.get("conflicts", [])),
                requires_game_dir=bool(item.get("requires_game_dir", False)),
                install_mode=str(item.get("install_mode", "files")),
                preserve_files=tuple(str(x) for x in item.get("preserve_files", [])),
                tags=tuple(str(x) for x in item.get("tags", [])),
            )
        )
    return ModsCatalog(
        schema_version=int(raw.get("schema_version", 1)),
        categories=tuple(cats),
        mods=tuple(mods),
    )


def load_mods_catalog(repo: Path | None = None) -> ModsCatalog:
    """Load the mod catalog from `<repo>/config/mods-catalog.json`, falling back to bundled data."""
    candidates: list[Path] = []
    if repo is not None:
        candidates.append(repo / "config" / "mods-catalog.json")
    candidates.append(_BUNDLED_CATALOG)
    for path in candidates:
        if path.is_file():
            try:
                raw = json.loads(path.read_text(encoding="utf-8"))
                if isinstance(raw, dict) and isinstance(raw.get("mods"), list):
                    return _parse_catalog(raw)
            except (OSError, json.JSONDecodeError):
                continue
    return ModsCatalog(schema_version=1, categories=(), mods=())


def scan_installed_mods(
    repo: Path | None,
    *,
    game_dir: str = "",
) -> dict[str, InstalledModRecord]:
    """Read manifest-tracked mods in `local/mods/manifests/` plus manual installs on disk."""
    if repo is None:
        return {}
    mods_dir = mods_dir_path(repo)
    installed: dict[str, InstalledModRecord] = {}

    mdir = mods_dir / "manifests"
    if mdir.is_dir():
        for p in sorted(mdir.glob("*.json")):
            try:
                raw = json.loads(p.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError):
                continue
            if not isinstance(raw, dict) or not raw.get("id"):
                continue
            mid = str(raw["id"])
            files = raw.get("files")
            installed[mid] = InstalledModRecord(
                id=mid,
                version=str(raw.get("version", "") or "installed"),
                installed_at_utc=str(raw.get("installed_at_utc", "")),
                source_url=str(raw.get("source_url", "")),
                file_count=len(files) if isinstance(files, list) else 0,
                install_mode=str(raw.get("install_mode", "files")),
                game_dir=str(raw.get("game_dir", "")),
                manual=False,
            )

    # Detect manual installs outside the manifest directory so dependency/conflict checks stay accurate.
    if "vise" not in installed and (mods_dir / "vise" / "vise_core.dll").is_file():
        installed["vise"] = InstalledModRecord(id="vise", version="manual", manual=True)
    if "kerosene" not in installed and (mods_dir / "Kerosene.asi").is_file():
        installed["kerosene"] = InstalledModRecord(id="kerosene", version="manual", manual=True)
    elif (
        "vicehook" not in installed
        and "kerosene" not in installed
        and ((mods_dir / "ViceHook.dll").is_file() or (mods_dir / "vicehook.dll").is_file())
    ):
        installed["vicehook"] = InstalledModRecord(id="vicehook", version="manual", manual=True)
    if game_dir and "truekeys" not in installed:
        gpath = Path(game_dir).expanduser()
        if (gpath / "amd_fidelityfx_loader_xbox_original.dll").is_file():
            installed["truekeys"] = InstalledModRecord(
                id="truekeys",
                version="manual",
                install_mode="truekeys_installer",
                game_dir=str(gpath),
                manual=True,
            )
    return installed


def satisfied_capabilities(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
) -> set[str]:
    """Return installed mod IDs plus every capability they provide (e.g. Kerosene provides ViceHook)."""
    caps = set(installed.keys())
    for mid in installed:
        mod = catalog.mod_by_id(mid)
        if mod is not None:
            caps.update(mod.provides)
    return caps


def active_frameworks(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
) -> list[ModEntry]:
    """Return currently installed framework mods in catalog order."""
    return [m for m in catalog.mods if m.is_framework and m.id in installed]


def _collect_missing_deps(
    mod: ModEntry,
    catalog: ModsCatalog,
    caps: set[str],
    out: list[ModEntry],
    seen: set[str],
) -> None:
    for dep_id in mod.dependencies:
        if dep_id in caps or dep_id in seen:
            continue
        dep = catalog.mod_by_id(dep_id)
        if dep is None:
            continue
        seen.add(dep_id)
        _collect_missing_deps(dep, catalog, caps, out, seen)
        out.append(dep)


def plan_mod_install(
    mod_id: str,
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    *,
    game_dir_valid: bool = False,
) -> InstallPlan:
    """Compute transitive missing dependencies and conflicts before installing `mod_id`."""
    mod = catalog.mod_by_id(mod_id)
    if mod is None:
        raise ValueError(f"Unknown mod id: {mod_id!r}")

    caps = satisfied_capabilities(catalog, installed)
    missing_deps: list[ModEntry] = []
    _collect_missing_deps(mod, catalog, caps, missing_deps, set())

    # Check conflicts for BOTH the requested mod AND any dependencies that would be installed.
    to_install = [*missing_deps, mod]
    to_install_ids = {m.id for m in to_install}
    conflict_ids: list[str] = []
    for candidate in to_install:
        for other_id in installed:
            if other_id in to_install_ids or other_id in conflict_ids:
                continue
            other = catalog.mod_by_id(other_id)
            other_conflicts = set(other.conflicts) if other is not None else set()
            if other_id in candidate.conflicts or candidate.id in other_conflicts:
                conflict_ids.append(other_id)

    conflicts = tuple(m for cid in conflict_ids if (m := catalog.mod_by_id(cid)) is not None)
    return InstallPlan(
        mod=mod,
        missing_dependencies=tuple(missing_deps),
        conflicts=conflicts,
        requires_game_dir=mod.requires_game_dir,
        game_dir_ready=(not mod.requires_game_dir) or game_dir_valid,
        already_installed=mod.id in installed,
    )


def plan_mod_uninstall(
    mod_id: str,
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
) -> UninstallPlan:
    """Determine which other installed mods depend on `mod_id` before uninstalling it."""
    mod = catalog.mod_by_id(mod_id)
    if mod is None:
        raise ValueError(f"Unknown mod id: {mod_id!r}")

    remaining = {k: v for k, v in installed.items() if k != mod_id}
    remaining_caps = satisfied_capabilities(catalog, remaining)
    dependents: list[ModEntry] = []
    for other_id in remaining:
        other = catalog.mod_by_id(other_id)
        if other is None:
            continue
        if any(dep not in remaining_caps for dep in other.dependencies):
            dependents.append(other)
    return UninstallPlan(
        mod=mod,
        dependents=tuple(dependents),
        is_installed=mod_id in installed,
    )


def filter_mods(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    *,
    query: str = "",
    category: str = "all",
    installed_only: bool = False,
) -> list[ModEntry]:
    """Filter catalog mods by search query, category ID, and installed-only toggle."""
    tokens = [t for t in query.strip().lower().split() if t]
    out: list[ModEntry] = []
    for mod in catalog.mods:
        if installed_only and mod.id not in installed:
            continue
        if category and category != "all" and mod.category != category:
            continue
        if tokens:
            haystack = " ".join(
                (
                    mod.id,
                    mod.name,
                    mod.author,
                    mod.category,
                    mod.summary,
                    mod.description,
                    mod.language,
                    mod.license,
                    " ".join(mod.dependencies),
                    " ".join(mod.tags),
                )
            ).lower()
            if not all(tok in haystack for tok in tokens):
                continue
        out.append(mod)
    return out
