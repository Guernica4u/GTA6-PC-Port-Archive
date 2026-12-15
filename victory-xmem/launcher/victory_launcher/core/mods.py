"""Pure-Python mod catalog, PE64 preflight census, install-state inspection & lifecycle.

Never imports `gi` so all mod discovery, PE32+ import/export inspection, filtering,
enable/disable toggling, local mod import, dependency/conflict planning, and update
checks are fast and unit-testable without a display server.
"""

from __future__ import annotations

import json
import re
import shutil
import struct
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from victory_launcher.core.diagnostics import ISSUES_NEW_URL, MAX_ISSUE_URL

_BUNDLED_CATALOG = Path(__file__).resolve().parent / "mods_catalog.json"
_MOD_ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]*$")
_DISABLED_SUFFIX = ".disabled"
_TOGGLEABLE_EXTS = frozenset({".dll", ".asi", ".luau"})
_LOCAL_MOD_EXTS = frozenset({".dll", ".asi", ".luau"})
_SIBLING_CONFIG_EXTS = (".ini", ".json", ".toml", ".cfg")

# PE32+ constants (pure-Python preflight census)
_IMAGE_FILE_MACHINE_AMD64 = 0x8664
_IMAGE_FILE_MACHINE_I386 = 0x014C
_IMAGE_NT_OPTIONAL_HDR64_MAGIC = 0x20B
_IMAGE_NT_OPTIONAL_HDR32_MAGIC = 0x10B
_MAX_PE_READ_BYTES = 32 * 1024 * 1024

VALID_MOD_STATUSES: tuple[str, ...] = ("verified", "tested", "untested")

MOD_STATUS_META: dict[str, tuple[str, str]] = {
    "verified": (
        "Verified",
        "Verified working on VIctory-xmem by maintainers.",
    ),
    "tested": (
        "Tested",
        "Reported working in playtesting on VIctory-xmem; minor quirks may remain.",
    ),
    "untested": (
        "Untested",
        "Not yet tested on VIctory-xmem; install at your own risk and report results.",
    ),
}


def normalize_mod_status(value: object) -> str:
    """Normalize a catalog status value to one of `VALID_MOD_STATUSES`."""
    raw = str(value or "").strip().lower()
    return raw if raw in MOD_STATUS_META else "untested"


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
class ModHotkeySpec:
    """Optional structured hotkey metadata for one mod action."""

    action: str
    default_key: str = ""
    context: str = "global"
    config_file: str = ""
    config_key: str = ""
    value_format: str = "auto"
    allow_unbind: bool = True
    allowed_keys: tuple[str, ...] = ()
    notes: str = ""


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
    status: str = "untested"
    hotkeys: tuple[ModHotkeySpec, ...] = ()

    @property
    def status_label(self) -> str:
        return MOD_STATUS_META.get(self.status, MOD_STATUS_META["untested"])[0]

    @property
    def status_description(self) -> str:
        return MOD_STATUS_META.get(self.status, MOD_STATUS_META["untested"])[1]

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
    """Observed on-disk installation state for one catalog mod."""

    id: str
    version: str
    installed_at_utc: str = ""
    source_url: str = ""
    file_count: int = 0
    install_mode: str = "files"
    game_dir: str = ""
    manual: bool = False
    enabled: bool = True
    files: tuple[str, ...] = ()

    @property
    def can_toggle(self) -> bool:
        """True when this mod can be disabled/re-enabled in place without uninstalling."""
        return self.install_mode != "truekeys_installer"


@dataclass(frozen=True)
class PeModInspection:
    """Pure-Python PE32+ header, import, and export preflight summary for a `.dll`/`.asi`."""

    valid: bool
    arch: str = ""
    error: str = ""
    imports: tuple[str, ...] = ()
    exports: tuple[str, ...] = ()
    inferred_framework: str = ""  # "", "vicehook", "vise", "kerosene", "framework"
    is_vise_plugin: bool = False
    supports_hot_reload: bool = False

    @property
    def badge_label(self) -> str:
        if not self.valid:
            return f"Invalid binary ({self.error or 'unreadable'})"
        parts = [self.arch or "PE64"]
        if self.inferred_framework == "framework":
            parts.append("Framework Core")
        elif self.is_vise_plugin:
            parts.append("VISE Plugin")
        elif self.inferred_framework == "vicehook":
            parts.append("Requires ViceHook")
        elif self.inferred_framework == "vise":
            parts.append("Requires VISE")
        elif self.inferred_framework == "kerosene":
            parts.append("Requires Kerosene")
        else:
            parts.append("Standalone Mod")
        return " · ".join(parts)


@dataclass(frozen=True)
class LocalModRecord:
    """An unmanaged local mod file discovered under `local/mods` (outside manifests)."""

    path: Path
    display_name: str
    location: str  # "mods", "vise/plugins", "vise/scripts"
    kind: str  # "asi", "dll", "luau"
    enabled: bool
    size_bytes: int
    inspection: PeModInspection | None = None
    missing_framework: str = ""


@dataclass(frozen=True)
class ModUpdateInfo:
    """Result of checking one installed catalog mod against its upstream source."""

    mod_id: str
    installed_version: str
    latest_version: str
    has_update: bool
    release_url: str = ""
    error: str = ""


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
class EnablePlan:
    """Resolved conflict and missing-dependency check before enabling a disabled mod."""

    mod: ModEntry
    conflicts: tuple[ModEntry, ...]
    missing_dependencies: tuple[ModEntry, ...]


@dataclass(frozen=True)
class UninstallPlan:
    """Resolved dependent-mod check before uninstalling a mod."""

    mod: ModEntry
    dependents: tuple[ModEntry, ...]
    is_installed: bool


# ---------------------------------------------------------------------------
# Pure-Python PE32+ Preflight Census
# ---------------------------------------------------------------------------


def _read_c_string(data: bytes, offset: int, limit: int = 256) -> str:
    if offset < 0 or offset >= len(data):
        return ""
    end = data.find(b"\x00", offset, min(len(data), offset + limit))
    if end == -1:
        end = min(len(data), offset + limit)
    return data[offset:end].decode("ascii", errors="ignore")


def _rva_to_offset(rva: int, sections: Sequence[tuple[int, int, int, int]]) -> int | None:
    if rva == 0:
        return None
    for virt_addr, virt_size, raw_ptr, raw_size in sections:
        span = max(virt_size, raw_size)
        if virt_addr <= rva < virt_addr + span:
            delta = rva - virt_addr
            if delta < raw_size:
                return raw_ptr + delta
            return None
    return None


def inspect_pe_bytes(data: bytes, *, filename: str = "") -> PeModInspection:
    """Inspect PE32+ headers, imported DLL names, and exported symbols in memory."""
    if len(data) < 0x40 or data[:2] != b"MZ":
        return PeModInspection(valid=False, error="not a Windows PE binary (missing MZ header)")

    e_lfanew = struct.unpack_from("<I", data, 0x3C)[0]
    if e_lfanew + 24 > len(data) or data[e_lfanew : e_lfanew + 4] != b"PE\x00\x00":
        return PeModInspection(valid=False, error="corrupt or truncated PE signature")

    machine, num_sections, _, _, _, opt_size, _ = struct.unpack_from("<HHIIIHH", data, e_lfanew + 4)
    if machine == _IMAGE_FILE_MACHINE_I386:
        return PeModInspection(valid=False, arch="x86 (32-bit)", error="32-bit DLL/ASI is incompatible with 64-bit game")
    if machine != _IMAGE_FILE_MACHINE_AMD64:
        return PeModInspection(valid=False, arch=f"0x{machine:04x}", error=f"unsupported PE machine 0x{machine:04x}")

    opt_off = e_lfanew + 24
    if opt_size < 112 or opt_off + opt_size > len(data):
        return PeModInspection(valid=False, arch="PE64", error="truncated PE optional header")

    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic == _IMAGE_NT_OPTIONAL_HDR32_MAGIC:
        return PeModInspection(valid=False, arch="PE32", error="32-bit optional header")
    if magic != _IMAGE_NT_OPTIONAL_HDR64_MAGIC:
        return PeModInspection(valid=False, arch="PE64", error=f"unexpected PE magic 0x{magic:04x}")

    num_rva_and_sizes = struct.unpack_from("<I", data, opt_off + 108)[0]
    dir_base = opt_off + 112
    sec_off = opt_off + opt_size
    sections: list[tuple[int, int, int, int]] = []
    for i in range(min(num_sections, 96)):
        entry_off = sec_off + i * 40
        if entry_off + 40 > len(data):
            break
        virt_size, virt_addr, raw_size, raw_ptr = struct.unpack_from("<IIII", data, entry_off + 8)
        sections.append((virt_addr, virt_size, raw_ptr, raw_size))

    # Data directory 0 = Export Table, 1 = Import Table
    exports: list[str] = []
    if num_rva_and_sizes > 0 and dir_base + 8 <= opt_off + opt_size:
        exp_rva, exp_size = struct.unpack_from("<II", data, dir_base)
        exp_off = _rva_to_offset(exp_rva, sections) if exp_size > 0 else None
        if exp_off is not None and exp_off + 40 <= len(data):
            num_names = min(struct.unpack_from("<I", data, exp_off + 24)[0], 2048)
            names_rva = struct.unpack_from("<I", data, exp_off + 32)[0]
            names_off = _rva_to_offset(names_rva, sections)
            if names_off is not None:
                for i in range(num_names):
                    ptr_off = names_off + i * 4
                    if ptr_off + 4 > len(data):
                        break
                    name_rva = struct.unpack_from("<I", data, ptr_off)[0]
                    name_off = _rva_to_offset(name_rva, sections)
                    if name_off is not None:
                        sym = _read_c_string(data, name_off)
                        if sym:
                            exports.append(sym)

    imports: list[str] = []
    seen_imp: set[str] = set()
    if num_rva_and_sizes > 1 and dir_base + 16 <= opt_off + opt_size:
        imp_rva, imp_size = struct.unpack_from("<II", data, dir_base + 8)
        imp_off = _rva_to_offset(imp_rva, sections) if imp_size > 0 else None
        if imp_off is not None:
            for i in range(256):
                desc_off = imp_off + i * 20
                if desc_off + 20 > len(data):
                    break
                orig_first, _, _, name_rva, first_thunk = struct.unpack_from("<IIIII", data, desc_off)
                if orig_first == 0 and name_rva == 0 and first_thunk == 0:
                    break
                name_off = _rva_to_offset(name_rva, sections)
                if name_off is not None:
                    dll = _read_c_string(data, name_off).strip().lower()
                    if dll and dll not in seen_imp:
                        seen_imp.add(dll)
                        imports.append(dll)

    exp_lower = {e.lower() for e in exports}
    fname_lower = filename.lower()
    is_vise_plugin = "vise_plugin_init" in exp_lower
    supports_hot_reload = "vise_plugin_shutdown" in exp_lower

    inferred = ""
    if (
        "vise_core_bootstrap" in exp_lower
        or fname_lower in {"vicehook.dll", "vicehook.dll.disabled", "kerosene.asi", "kerosene.asi.disabled", "vise_core.dll", "vise_core.dll.disabled"}
    ):
        inferred = "framework"
    elif is_vise_plugin or any(dll.startswith("vise") for dll in imports):
        inferred = "vise"
    elif any("kerosene" in dll for dll in imports):
        inferred = "kerosene"
    elif any("vicehook" in dll for dll in imports):
        inferred = "vicehook"

    return PeModInspection(
        valid=True,
        arch="PE64",
        imports=tuple(imports),
        exports=tuple(exports),
        inferred_framework=inferred,
        is_vise_plugin=is_vise_plugin,
        supports_hot_reload=supports_hot_reload,
    )


def inspect_pe_mod(path: Path) -> PeModInspection:
    """Read and inspect a `.dll`/`.asi` file on disk (even if suffixed `.disabled`)."""
    try:
        size = path.stat().st_size
    except OSError as exc:
        return PeModInspection(valid=False, error=str(exc))
    if size == 0:
        return PeModInspection(valid=False, error="file is empty")
    if size > _MAX_PE_READ_BYTES:
        return PeModInspection(valid=False, error="file exceeds 32 MiB preflight limit")
    try:
        data = path.read_bytes()
    except OSError as exc:
        return PeModInspection(valid=False, error=str(exc))
    return inspect_pe_bytes(data, filename=path.name)


# ---------------------------------------------------------------------------
# Catalog Loading
# ---------------------------------------------------------------------------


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
        raw_hotkeys: list[ModHotkeySpec] = []
        for hk in item.get("hotkeys", []):
            if not isinstance(hk, dict) or not hk.get("action"):
                continue
            raw_hotkeys.append(
                ModHotkeySpec(
                    action=str(hk["action"]),
                    default_key=str(hk.get("default_key", "")),
                    context=str(hk.get("context", "global") or "global"),
                    config_file=str(hk.get("config_file", "")),
                    config_key=str(hk.get("config_key", "")),
                    value_format=str(hk.get("value_format", "auto") or "auto"),
                    allow_unbind=bool(hk.get("allow_unbind", True)),
                    allowed_keys=tuple(str(k) for k in hk.get("allowed_keys", []) if str(k).strip()),
                    notes=str(hk.get("notes", "")),
                )
            )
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
                status=normalize_mod_status(item.get("status")),
                hotkeys=tuple(raw_hotkeys),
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


# ---------------------------------------------------------------------------
# Installed & Local Mod Scanning + Enable / Disable Toggling
# ---------------------------------------------------------------------------


def _is_toggleable_file(rel: str) -> bool:
    name = rel.lower()
    if name.endswith(_DISABLED_SUFFIX):
        name = name[: -len(_DISABLED_SUFFIX)]
    return Path(name).suffix in _TOGGLEABLE_EXTS


def _disabled_path(path: Path) -> Path:
    return path.with_name(path.name + _DISABLED_SUFFIX)


def _enabled_path(path: Path) -> Path:
    name = path.name
    if name.lower().endswith(_DISABLED_SUFFIX):
        name = name[: -len(_DISABLED_SUFFIX)]
    if name.startswith("_") and len(name) > 1:
        name = name[1:]
    return path.with_name(name)


def _manifest_files_disabled(mods_dir: Path, files: Sequence[str]) -> bool | None:
    """Inspect on-disk toggleable files to determine if all of them are currently disabled."""
    found_enabled = False
    found_disabled = False
    for rel in files:
        if not _is_toggleable_file(rel):
            continue
        p = mods_dir / rel
        if p.is_file():
            found_enabled = True
        elif _disabled_path(p).is_file():
            found_disabled = True
    if found_enabled:
        return False
    if found_disabled:
        return True
    return None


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
            raw_files = raw.get("files")
            files = tuple(str(x) for x in raw_files) if isinstance(raw_files, list) else ()
            manifest_enabled = bool(raw.get("enabled", True))
            disk_disabled = _manifest_files_disabled(mods_dir, files)
            enabled = (not disk_disabled) if disk_disabled is not None else manifest_enabled
            installed[mid] = InstalledModRecord(
                id=mid,
                version=str(raw.get("version", "") or "installed"),
                installed_at_utc=str(raw.get("installed_at_utc", "")),
                source_url=str(raw.get("source_url", "")),
                file_count=len(files),
                install_mode=str(raw.get("install_mode", "files")),
                game_dir=str(raw.get("game_dir", "")),
                manual=False,
                enabled=enabled,
                files=files,
            )

    # Detect manual installs (active OR disabled) outside manifests so dependency/conflict checks stay accurate.
    if "vise" not in installed:
        if (mods_dir / "vise" / "vise_core.dll").is_file():
            installed["vise"] = InstalledModRecord(
                id="vise", version="manual", manual=True, enabled=True, files=("vise/vise_core.dll",)
            )
        elif (mods_dir / "vise" / "vise_core.dll.disabled").is_file():
            installed["vise"] = InstalledModRecord(
                id="vise", version="manual", manual=True, enabled=False, files=("vise/vise_core.dll",)
            )
    if "kerosene" not in installed:
        if (mods_dir / "Kerosene.asi").is_file():
            installed["kerosene"] = InstalledModRecord(
                id="kerosene", version="manual", manual=True, enabled=True, files=("Kerosene.asi",)
            )
        elif (mods_dir / "Kerosene.asi.disabled").is_file():
            installed["kerosene"] = InstalledModRecord(
                id="kerosene", version="manual", manual=True, enabled=False, files=("Kerosene.asi",)
            )
    if "vicehook" not in installed and "kerosene" not in installed:
        for cand in ("ViceHook.dll", "vicehook.dll"):
            if (mods_dir / cand).is_file():
                installed["vicehook"] = InstalledModRecord(
                    id="vicehook", version="manual", manual=True, enabled=True, files=(cand,)
                )
                break
            if (mods_dir / (cand + _DISABLED_SUFFIX)).is_file():
                installed["vicehook"] = InstalledModRecord(
                    id="vicehook", version="manual", manual=True, enabled=False, files=(cand,)
                )
                break
    if game_dir and "truekeys" not in installed:
        gpath = Path(game_dir).expanduser()
        if (gpath / "amd_fidelityfx_loader_xbox_original.dll").is_file():
            installed["truekeys"] = InstalledModRecord(
                id="truekeys",
                version="manual",
                install_mode="truekeys_installer",
                game_dir=str(gpath),
                manual=True,
                enabled=True,
            )
    return installed


def set_mod_enabled(
    repo: Path,
    mod_id: str,
    enabled: bool,
    *,
    installed: Mapping[str, InstalledModRecord] | None = None,
) -> tuple[bool, str]:
    """Enable or disable an installed catalog mod in place without losing its config files."""
    if not is_valid_mod_id(mod_id):
        return False, f"Invalid mod id: {mod_id!r}"
    mods_dir = mods_dir_path(repo)
    records = installed if installed is not None else scan_installed_mods(repo)
    rec = records.get(mod_id)
    if rec is None:
        return False, f"Mod {mod_id!r} is not installed."
    if not rec.can_toggle:
        return False, f"{mod_id} patches the game folder directly — uninstall it to disable."

    toggled = 0
    for rel in rec.files:
        if not _is_toggleable_file(rel):
            continue
        active_p = mods_dir / rel
        dis_p = _disabled_path(active_p)
        try:
            if enabled:
                if dis_p.is_file() and not active_p.exists():
                    dis_p.rename(active_p)
                    toggled += 1
                elif active_p.is_file():
                    toggled += 1
            else:
                if active_p.is_file() and not dis_p.exists():
                    active_p.rename(dis_p)
                    toggled += 1
                elif dis_p.is_file():
                    toggled += 1
        except OSError as exc:
            return False, f"Failed to toggle {rel}: {exc}"

    manifest_path = mods_dir / "manifests" / f"{mod_id}.json"
    if manifest_path.is_file():
        try:
            raw = json.loads(manifest_path.read_text(encoding="utf-8"))
            if isinstance(raw, dict):
                raw["enabled"] = bool(enabled)
                tmp = manifest_path.with_suffix(".json.tmp")
                tmp.write_text(json.dumps(raw, indent=2) + "\n", encoding="utf-8")
                tmp.replace(manifest_path)
        except (OSError, json.JSONDecodeError) as exc:
            return False, f"Updated files, but failed to update manifest: {exc}"

    if toggled == 0 and not manifest_path.is_file():
        return False, f"No toggleable .dll/.asi/.luau files found for {mod_id}."
    verb = "Enabled" if enabled else "Disabled"
    return True, f"{verb} {mod_id} ({toggled} executable file(s))."


def _strip_local_name(name: str) -> tuple[str, str, bool]:
    """Return `(display_name, kind_ext_without_dot, is_enabled)` or `('', '', False)` if not a mod."""
    enabled = True
    clean = name
    if clean.lower().endswith(_DISABLED_SUFFIX):
        enabled = False
        clean = clean[: -len(_DISABLED_SUFFIX)]
    if clean.startswith("_") and len(clean) > 1:
        enabled = False
        clean = clean[1:]
    ext = Path(clean).suffix.lower()
    if ext not in _LOCAL_MOD_EXTS:
        return "", "", False
    return clean, ext.lstrip("."), enabled


def scan_local_mods(
    repo: Path | None,
    installed: Mapping[str, InstalledModRecord],
    catalog: ModsCatalog | None = None,
) -> list[LocalModRecord]:
    """Discover unmanaged `.asi`, `.dll`, and `.luau` files under `local/mods` outside manifests."""
    if repo is None:
        return []
    mods_dir = mods_dir_path(repo)
    if not mods_dir.is_dir():
        return []

    # Collect every file owned by a manifest or detected manual framework so we never double-list.
    owned_rel: set[str] = set()
    for rec in installed.values():
        for rel in rec.files:
            norm = rel.replace("\\", "/").lstrip("./").lower()
            owned_rel.add(norm)
            owned_rel.add(norm + _DISABLED_SUFFIX)

    caps = satisfied_capabilities(catalog, installed) if catalog is not None else set(installed.keys())

    scan_roots: tuple[tuple[Path, str, str], ...] = (
        (mods_dir, "mods", ""),
        (mods_dir / "vise" / "plugins", "vise/plugins", "vise/plugins/"),
        (mods_dir / "vise" / "scripts", "vise/scripts", "vise/scripts/"),
    )
    results: list[LocalModRecord] = []
    for root, loc_label, rel_prefix in scan_roots:
        if not root.is_dir():
            continue
        try:
            entries = sorted(root.iterdir(), key=lambda p: p.name.lower())
        except OSError:
            continue
        for entry in entries:
            try:
                if entry.is_symlink() or not entry.is_file():
                    continue
            except OSError:
                continue
            rel_key = (rel_prefix + entry.name).lower()
            if rel_key in owned_rel:
                continue
            display_name, kind, is_enabled = _strip_local_name(entry.name)
            if not display_name:
                continue
            try:
                size_bytes = entry.stat().st_size
            except OSError:
                size_bytes = 0

            inspection: PeModInspection | None = None
            missing_fw = ""
            if kind in {"asi", "dll"}:
                inspection = inspect_pe_mod(entry)
                if inspection.valid and inspection.inferred_framework in {"vicehook", "vise", "kerosene"}:
                    if inspection.inferred_framework not in caps:
                        missing_fw = inspection.inferred_framework
            elif kind == "luau" and "vise" not in caps:
                missing_fw = "vise"

            results.append(
                LocalModRecord(
                    path=entry,
                    display_name=display_name,
                    location=loc_label,
                    kind=kind,
                    enabled=is_enabled,
                    size_bytes=size_bytes,
                    inspection=inspection,
                    missing_framework=missing_fw,
                )
            )
    return results


def set_local_mod_enabled(path: Path, enabled: bool) -> tuple[bool, str, Path]:
    """Toggle an unmanaged local mod file on disk without deleting configs."""
    if not path.exists() or path.is_symlink():
        return False, f"Mod file not found: {path.name}", path
    target = _enabled_path(path) if enabled else (
        path if path.name.lower().endswith(_DISABLED_SUFFIX) else _disabled_path(path)
    )
    if target == path:
        return True, f"{path.name} is already {'enabled' if enabled else 'disabled'}.", path
    if target.exists():
        return False, f"Cannot rename: {target.name} already exists.", path
    try:
        path.rename(target)
    except OSError as exc:
        return False, f"Failed to rename {path.name}: {exc}", path
    verb = "Enabled" if enabled else "Disabled"
    return True, f"{verb} {target.name}.", target


def delete_local_mod(path: Path) -> tuple[bool, str]:
    """Delete an unmanaged local mod file from `local/mods`."""
    try:
        if path.is_symlink() or not path.is_file():
            return False, f"Refused to remove non-regular file: {path.name}"
        path.unlink()
    except OSError as exc:
        return False, f"Failed to remove {path.name}: {exc}"
    return True, f"Removed {path.name}."


def import_local_mod(
    repo: Path,
    src_path: Path,
) -> tuple[bool, str, Path | None, PeModInspection | None]:
    """Fail-closed import of a local `.asi`, `.dll`, or `.luau` mod into `local/mods/`.

    Validates `.asi`/`.dll` binaries with `inspect_pe_mod()` before copying, routes
    VISE plugins to `local/mods/vise/plugins/` and `.luau` scripts to `local/mods/vise/scripts/`,
    and copies any matching same-stem config file (`.ini`, `.json`, `.toml`, `.cfg`).
    """
    src = Path(src_path).expanduser()
    if not src.is_file() or src.is_symlink():
        return False, f"Selected mod file does not exist: {src}", None, None

    ext = src.suffix.lower()
    if ext not in _LOCAL_MOD_EXTS:
        return (
            False,
            f"Unsupported mod file type '{ext or '(none)'}'. Supported: .asi, .dll, .luau.",
            None,
            None,
        )

    inspection: PeModInspection | None = None
    if ext in {".asi", ".dll"}:
        inspection = inspect_pe_mod(src)
        if not inspection.valid:
            return (
                False,
                f"Rejected {src.name}: {inspection.error}.",
                None,
                inspection,
            )

    mods_dir = mods_dir_path(repo)
    if ext == ".luau":
        dest_dir = mods_dir / "vise" / "scripts"
    elif inspection is not None and inspection.is_vise_plugin:
        dest_dir = mods_dir / "vise" / "plugins"
    else:
        dest_dir = mods_dir

    try:
        dest_dir.mkdir(parents=True, exist_ok=True)
        dest = dest_dir / src.name
        shutil.copy2(src, dest)
        # Copy same-stem sibling config files if present (e.g., foo.ini next to foo.asi).
        copied_cfg: list[str] = []
        for cfg_ext in _SIBLING_CONFIG_EXTS:
            sib = src.with_suffix(cfg_ext)
            if sib.is_file() and not sib.is_symlink():
                target_sib = dest_dir / sib.name
                if not target_sib.exists():
                    shutil.copy2(sib, target_sib)
                    copied_cfg.append(sib.name)
    except OSError as exc:
        return False, f"Failed to import {src.name}: {exc}", None, inspection

    note = f" (also copied {', '.join(copied_cfg)})" if copied_cfg else ""
    rel = dest.relative_to(repo)
    return True, f"Imported {src.name} to {rel}{note}.", dest, inspection


# ---------------------------------------------------------------------------
# Dependency, Conflict & Enable Planning
# ---------------------------------------------------------------------------


def satisfied_capabilities(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
) -> set[str]:
    """Return ENABLED mod IDs plus every capability they provide (e.g. Kerosene provides ViceHook)."""
    caps: set[str] = set()
    for mid, rec in installed.items():
        if not rec.enabled:
            continue
        caps.add(mid)
        mod = catalog.mod_by_id(mid)
        if mod is not None:
            caps.update(mod.provides)
    return caps


def active_frameworks(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
) -> list[ModEntry]:
    """Return currently installed and ENABLED framework mods in catalog order."""
    return [
        m
        for m in catalog.mods
        if m.is_framework and m.id in installed and installed[m.id].enabled
    ]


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
    """Compute transitive missing dependencies and active conflicts before installing `mod_id`."""
    mod = catalog.mod_by_id(mod_id)
    if mod is None:
        raise ValueError(f"Unknown mod id: {mod_id!r}")

    caps = satisfied_capabilities(catalog, installed)
    missing_deps: list[ModEntry] = []
    _collect_missing_deps(mod, catalog, caps, missing_deps, set())

    # Check conflicts against currently enabled mods (for both the target mod and its dependencies).
    to_install = [*missing_deps, mod]
    to_install_ids = {m.id for m in to_install}
    conflict_ids: list[str] = []
    for candidate in to_install:
        for other_id, other_rec in installed.items():
            if not other_rec.enabled or other_id in to_install_ids or other_id in conflict_ids:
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


def plan_mod_enable(
    mod_id: str,
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
) -> EnablePlan:
    """Compute conflicts and missing enabled dependencies before re-enabling a disabled mod."""
    mod = catalog.mod_by_id(mod_id)
    if mod is None:
        raise ValueError(f"Unknown mod id: {mod_id!r}")

    caps = satisfied_capabilities(catalog, installed)
    missing_deps: list[ModEntry] = []
    _collect_missing_deps(mod, catalog, caps, missing_deps, set())

    conflict_ids: list[str] = []
    for other_id, other_rec in installed.items():
        if not other_rec.enabled or other_id == mod.id:
            continue
        other = catalog.mod_by_id(other_id)
        other_conflicts = set(other.conflicts) if other is not None else set()
        if other_id in mod.conflicts or mod.id in other_conflicts:
            conflict_ids.append(other_id)

    conflicts = tuple(m for cid in conflict_ids if (m := catalog.mod_by_id(cid)) is not None)
    return EnablePlan(
        mod=mod,
        conflicts=conflicts,
        missing_dependencies=tuple(missing_deps),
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
    for other_id, other_rec in remaining.items():
        if not other_rec.enabled:
            continue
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


# ---------------------------------------------------------------------------
# Upstream Update Checking
# ---------------------------------------------------------------------------


def _default_json_fetcher(url: str, timeout: float = 8.0) -> Any:
    req = urllib.request.Request(
        url,
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": "Xmemlauncher",
        },
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:  # noqa: S310
        return json.loads(resp.read().decode("utf-8", errors="replace"))


def _normalize_ver(ver: str) -> str:
    return ver.strip().lstrip("vV").lower()


def check_mod_updates(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    *,
    fetcher: Callable[[str], Any] | None = None,
) -> dict[str, ModUpdateInfo]:
    """Compare installed catalog mods against upstream latest release/commit."""
    fetch = fetcher or _default_json_fetcher
    results: dict[str, ModUpdateInfo] = {}
    for mid, rec in installed.items():
        mod = catalog.mod_by_id(mid)
        if mod is None or not mod.repo_slug:
            continue
        if mod.source_type == "github_release":
            url = f"https://api.github.com/repos/{mod.repo_slug}/releases/latest"
            try:
                data = fetch(url)
                tag = str(data.get("tag_name") or data.get("name") or "").strip() if isinstance(data, dict) else ""
                html_url = str(data.get("html_url") or mod.repo_url) if isinstance(data, dict) else mod.repo_url
                if not tag:
                    results[mid] = ModUpdateInfo(mid, rec.version, "", False, html_url, "No release tag found")
                    continue
                has_upd = bool(rec.version) and rec.version != "manual" and _normalize_ver(tag) != _normalize_ver(rec.version)
                results[mid] = ModUpdateInfo(mid, rec.version, tag, has_upd, html_url)
            except (urllib.error.URLError, TimeoutError, OSError, ValueError) as exc:
                results[mid] = ModUpdateInfo(mid, rec.version, "", False, mod.repo_url, str(exc))
        elif mod.source_type == "github_git":
            url = f"https://api.github.com/repos/{mod.repo_slug}/commits?per_page=1"
            try:
                data = fetch(url)
                sha = ""
                html_url = mod.repo_url
                if isinstance(data, list) and data and isinstance(data[0], dict):
                    sha = str(data[0].get("sha", ""))[:10]
                    html_url = str(data[0].get("html_url") or mod.repo_url)
                if not sha:
                    results[mid] = ModUpdateInfo(mid, rec.version, "", False, html_url, "No commit found")
                    continue
                inst_norm = _normalize_ver(rec.version)
                sha_norm = sha.lower()
                # Match either prefix (7-10 chars) to avoid false positives on short SHAs.
                same = bool(inst_norm) and (sha_norm.startswith(inst_norm) or inst_norm.startswith(sha_norm))
                has_upd = bool(inst_norm) and rec.version != "manual" and not same
                results[mid] = ModUpdateInfo(mid, rec.version, sha, has_upd, html_url)
            except (urllib.error.URLError, TimeoutError, OSError, ValueError) as exc:
                results[mid] = ModUpdateInfo(mid, rec.version, "", False, mod.repo_url, str(exc))
    return results


# ---------------------------------------------------------------------------
# Diagnostics Summary & Filtering
# ---------------------------------------------------------------------------


def format_mods_for_diagnostics(
    catalog: ModsCatalog,
    installed: Mapping[str, InstalledModRecord],
    local_mods: Sequence[LocalModRecord] = (),
    *,
    bypassed: bool = False,
) -> list[str]:
    """Build concise, privacy-safe lines describing installed and local mods for diagnostic reports."""
    lines: list[str] = []
    if bypassed:
        lines.append("VICTORY_NO_MODS=1 (mod loading bypassed in run.conf)")
    if not installed and not local_mods:
        lines.append("None installed")
        return lines
    for mid in sorted(installed):
        rec = installed[mid]
        entry = catalog.mod_by_id(mid)
        name = entry.name if entry is not None else mid
        state = "enabled" if rec.enabled else "disabled"
        src = "manual" if rec.manual else rec.version
        lines.append(f"catalog: {mid} ({name}) — {state}, version={src}, files={rec.file_count}")
    for loc in local_mods:
        state = "enabled" if loc.enabled else "disabled"
        pe = f", {loc.inspection.badge_label}" if loc.inspection is not None else ""
        miss = f", MISSING framework={loc.missing_framework}" if loc.missing_framework else ""
        lines.append(f"local: {loc.location}/{loc.display_name} — {state}, {loc.kind}{pe}{miss}")
    return lines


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
                    mod.status,
                    mod.status_label,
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


# ---------------------------------------------------------------------------
# Mod Catalog Request (GitHub Issue Form & Clipboard Markdown)
# ---------------------------------------------------------------------------

MOD_REQUEST_TEMPLATE = "mod-request.yml"
MOD_REQUEST_LABEL = "mod-request"

MOD_REQUEST_CATEGORIES: tuple[str, ...] = (
    "Frameworks & Trainers",
    "Player & Character",
    "Gameplay & Features",
    "World & Activities",
)

MOD_REQUEST_FRAMEWORKS: tuple[str, ...] = (
    "Standalone (no framework required)",
    "VISE (VI Script Extender)",
    "ViceHook",
    "Kerosene",
    "Game Dump Folder (GAME)",
    "Other / Unsure",
)

MOD_REQUEST_TESTED_OPTIONS: tuple[str, ...] = (
    "Untested",
    "Tested — works cleanly",
    "Tested — works with quirks",
)


@dataclass(frozen=True)
class ModRequest:
    """User-submitted request to add an open-source mod to the catalog."""

    name: str
    repo_url: str
    category: str
    framework: str
    tested_status: str
    summary: str
    notes: str = ""
    launcher_version: str = ""


def _normalize_repo_url(url: str) -> str:
    cleaned = url.strip().rstrip("/")
    if cleaned.lower().endswith(".git"):
        cleaned = cleaned[:-4]
    return cleaned.lower()


def find_duplicate_catalog_mod(
    name: str,
    repo_url: str,
    catalog: ModsCatalog | None,
) -> ModEntry | None:
    """Return an existing catalog mod matching `repo_url` or `name` (case-insensitive), if any."""
    if catalog is None:
        return None
    norm_url = _normalize_repo_url(repo_url)
    norm_name = name.strip().lower()
    for mod in catalog.mods:
        if norm_url and mod.repo_url and _normalize_repo_url(mod.repo_url) == norm_url:
            return mod
        if norm_name and (mod.name.strip().lower() == norm_name or mod.id.lower() == norm_name):
            return mod
    return None


def validate_mod_request(
    req: ModRequest,
    catalog: ModsCatalog | None = None,
) -> list[str]:
    """Return human-readable validation issues for `req` (empty list means ready to submit)."""
    issues: list[str] = []
    name = req.name.strip()
    repo_url = req.repo_url.strip()
    summary = req.summary.strip()

    if not name:
        issues.append("Enter the mod's name.")
    if not repo_url:
        issues.append("Enter the public source repository URL (e.g. https://github.com/author/mod).")
    else:
        parsed = urllib.parse.urlparse(repo_url)
        if parsed.scheme not in ("https", "http") or not parsed.netloc or "." not in parsed.netloc:
            issues.append("Repository URL must be a valid https:// link to a public repository.")
    if not summary:
        issues.append("Add a short description of what the mod does.")

    dup = find_duplicate_catalog_mod(name, repo_url, catalog)
    if dup is not None:
        issues.append(f"'{dup.name}' is already in the Community Mods catalog.")
    return issues


def format_mod_request_markdown(req: ModRequest) -> str:
    """Render a clean Markdown summary of `req` for clipboard copy or manual posting."""
    lines = [
        f"## Mod Request: {req.name.strip()}",
        "",
        f"- **Repository:** {req.repo_url.strip()}",
        f"- **Category:** {req.category.strip()}",
        f"- **Framework / Requirement:** {req.framework.strip()}",
        f"- **Testing Status:** {req.tested_status.strip()}",
        "",
        "### What does this mod do?",
        req.summary.strip(),
    ]
    notes = req.notes.strip()
    if notes:
        lines += ["", "### Install notes, conflicts, or test details", notes]
    if req.launcher_version:
        lines += ["", f"_Submitted via Xmemlauncher {req.launcher_version}._"]
    else:
        lines += ["", "_Submitted via Xmemlauncher._"]
    return "\n".join(lines)


def build_mod_request_issue_url(req: ModRequest) -> str:
    """Build a GitHub Issue Form URL prefilling `.github/ISSUE_TEMPLATE/mod-request.yml`."""
    name = req.name.strip()
    repo_url = req.repo_url.strip()
    title = f"Mod request: {name}" if name else "Mod request: "
    notes = req.notes.strip()
    footer = (
        f"_Submitted via Xmemlauncher {req.launcher_version}._"
        if req.launcher_version
        else "_Submitted via Xmemlauncher._"
    )
    full_notes = f"{notes}\n\n{footer}" if notes else footer
    summary = req.summary.strip()

    for max_summary, max_notes in ((2000, 1500), (1000, 600), (400, 200), (200, 0)):
        s_val = summary[:max_summary]
        n_val = full_notes[:max_notes] if max_notes else ""
        params = {
            "template": MOD_REQUEST_TEMPLATE,
            "labels": MOD_REQUEST_LABEL,
            "title": title,
            "mod_name": name,
            "repo_url": repo_url,
            "category": req.category,
            "framework": req.framework,
            "tested_status": req.tested_status,
            "summary": s_val,
        }
        if n_val:
            params["notes"] = n_val
        url = f"{ISSUES_NEW_URL}?" + urllib.parse.urlencode(params, quote_via=urllib.parse.quote)
        if len(url) <= MAX_ISSUE_URL:
            return url

    return f"{ISSUES_NEW_URL}?" + urllib.parse.urlencode(
        {"template": MOD_REQUEST_TEMPLATE, "labels": MOD_REQUEST_LABEL, "title": title},
        quote_via=urllib.parse.quote,
    )
