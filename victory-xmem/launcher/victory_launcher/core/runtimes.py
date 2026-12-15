"""Verified Linux runtime discovery & installer for GE-Proton, AMD FSR 4, and Intel XeSS.

Zero GTK dependencies. Mirrors `env.sh` and `setup.sh` runtime discovery paths,
verifies upstream GE-Proton releases against their published `.sha512sum` file
fail-closed before extraction, and installs atomically into
`~/.local/share/Steam/compatibilitytools.d/`.
"""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import re
import shutil
import tarfile
import tempfile
import urllib.error
import urllib.request
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from victory_launcher.core.run_conf import RunConfDocument

GE_PROTON_LATEST_API = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases/latest"
_USER_AGENT = "Xmemlauncher/1.0 (+https://github.com/lobomfz/VIctory-xmem)"
_SHA512_RE = re.compile(r"^[0-9a-fA-F]{128}$")
_VERSION_TOKEN_RE = re.compile(r"(\d+)")


@dataclass(frozen=True)
class ProtonInstall:
    """One detected Proton / GE-Proton runtime directory on the host."""

    name: str
    path: Path
    source: str
    has_bcryptprimitives: bool
    has_amdxc64: bool

    @property
    def compatible(self) -> bool:
        return self.has_bcryptprimitives


@dataclass(frozen=True)
class RuntimeInventory:
    """Summary of host Proton runtimes and checkout upscaler DLLs (FSR 4 & XeSS)."""

    protons: tuple[ProtonInstall, ...]
    selected_proton: ProtonInstall | None
    fsr4_installed: bool
    xess_installed: bool
    xefg_installed: bool = False
    apex_nr_installed: bool = False

    @property
    def has_compatible_proton(self) -> bool:
        return any(p.compatible for p in self.protons)


@dataclass(frozen=True)
class GeProtonRelease:
    """Resolved latest upstream GE-Proton release asset and checksum URL."""

    tag: str
    tarball_name: str
    tarball_url: str
    sha512_url: str
    size_bytes: int = 0


def default_compat_tools_dir(*, home: Path | None = None) -> Path:
    """Return the user Steam compatibilitytools.d directory (`~/.local/share/Steam/compatibilitytools.d`)."""
    base = (home or Path.home()).expanduser()
    return base / ".local" / "share" / "Steam" / "compatibilitytools.d"


def _natural_sort_key(name: str) -> tuple[tuple[int, object], ...]:
    parts = _VERSION_TOKEN_RE.split(name.lower())
    return tuple((0, int(p)) if p.isdigit() else (1, p) for p in parts if p)


def _inspect_proton_dir(path: Path, *, source: str) -> ProtonInstall | None:
    wine_bin = path / "files" / "bin" / "wine"
    if not wine_bin.is_file():
        return None
    x64 = path / "files" / "lib" / "wine" / "x86_64-windows"
    has_bcrypt = (x64 / "bcryptprimitives.dll").is_file()
    has_amdxc = (x64 / "amdxc64.dll").is_file()
    return ProtonInstall(
        name=path.name,
        path=path,
        source=source,
        has_bcryptprimitives=has_bcrypt,
        has_amdxc64=has_amdxc,
    )


def inspect_runtimes(
    repo: Path | None,
    *,
    doc: RunConfDocument | None = None,
    home: Path | None = None,
    include_system_paths: bool = True,
) -> RuntimeInventory:
    """Discover installed Proton builds plus checkout FSR 4 & XeSS DLL status."""
    base = (home or Path.home()).expanduser()
    candidates: list[tuple[str, Path]] = []

    if doc is not None:
        explicit_proton, _ = doc.effective_value("PROTON")
        if explicit_proton and explicit_proton.strip():
            candidates.append(("run.conf PROTON", Path(explicit_proton.strip()).expanduser()))

    search_roots: list[tuple[str, Path]] = [
        ("User Steam", base / ".local" / "share" / "Steam" / "compatibilitytools.d"),
        ("User Steam", base / ".steam" / "root" / "compatibilitytools.d"),
        (
            "Flatpak Steam",
            base
            / ".var"
            / "app"
            / "com.valvesoftware.Steam"
            / ".local"
            / "share"
            / "Steam"
            / "compatibilitytools.d",
        ),
    ]
    if include_system_paths:
        search_roots.append(("System", Path("/usr/share/steam/compatibilitytools.d")))

    for source, root in search_roots:
        if not root.is_dir():
            continue
        try:
            for child in root.iterdir():
                if child.is_dir() and ("proton" in child.name.lower()):
                    candidates.append((source, child))
        except OSError:
            continue

    # Steam's built-in Proton Experimental & Hotfix
    for steam_common in (
        base / ".local" / "share" / "Steam" / "steamapps" / "common",
        base / ".steam" / "root" / "steamapps" / "common",
    ):
        for name in ("Proton - Experimental", "Proton Hotfix"):
            p = steam_common / name
            if p.is_dir():
                candidates.append(("Steam", p))

    found: list[ProtonInstall] = []
    seen: set[Path] = set()
    for source, cand in candidates:
        try:
            resolved = cand.resolve()
        except OSError:
            continue
        if resolved in seen:
            continue
        inst = _inspect_proton_dir(resolved, source=source)
        if inst is not None:
            seen.add(resolved)
            found.append(inst)

    # Sort compatible + run.conf first, then GE-Proton newest version first
    found.sort(
        key=lambda p: (
            1 if p.source == "run.conf PROTON" else 0,
            1 if p.compatible else 0,
            1 if "ge-proton" in p.name.lower() else 0,
            _natural_sort_key(p.name),
        ),
        reverse=True,
    )

    fsr4_ok = False
    xess_ok = False
    xefg_ok = False
    apex_ok = False
    if repo is not None:
        fsr4_ok = (
            (repo / "deps" / "fsr4" / "amd_fidelityfx_upscaler_dx12.dll").is_file()
            and (repo / "deps" / "fsr4" / "system32" / "amdxcffx64.dll").is_file()
        )
        xess_ok = (repo / "deps" / "xess" / "libxess.dll").is_file()
        xefg_ok = (
            (repo / "deps" / "xefg" / "libxess_fg.dll").is_file()
            and (repo / "deps" / "xefg" / "libxell.dll").is_file()
        )
        apex_dir = repo / "deps" / "apex-nr" / "Apex Neural Rendering FG" / "dlssg"
        apex_ok = (apex_dir / "nvngx_dlssg.dll").is_file() and (apex_dir / "nr_fg.ini").is_file()

    return RuntimeInventory(
        protons=tuple(found),
        selected_proton=found[0] if found else None,
        fsr4_installed=fsr4_ok,
        xess_installed=xess_ok,
        xefg_installed=xefg_ok,
        apex_nr_installed=apex_ok,
    )


def parse_ge_proton_release_json(payload: dict[str, object]) -> GeProtonRelease | None:
    """Parse a GitHub release JSON payload for GloriousEggroll/proton-ge-custom."""
    tag = str(payload.get("tag_name") or "").strip()
    assets = payload.get("assets")
    if not tag or not isinstance(assets, list):
        return None
    tarball_name = ""
    tarball_url = ""
    tarball_size = 0
    sha512_url = ""
    for asset in assets:
        if not isinstance(asset, dict):
            continue
        name = str(asset.get("name") or "")
        url = str(asset.get("browser_download_url") or "")
        if not name or not url:
            continue
        if name.endswith(".tar.gz"):
            tarball_name = name
            tarball_url = url
            tarball_size = int(asset.get("size") or 0)
        elif name.endswith(".sha512sum"):
            sha512_url = url
    if not (tarball_name and tarball_url and sha512_url):
        return None
    return GeProtonRelease(
        tag=tag,
        tarball_name=tarball_name,
        tarball_url=tarball_url,
        sha512_url=sha512_url,
        size_bytes=tarball_size,
    )


def parse_sha512sum(text: str, filename: str) -> str:
    """Extract the expected 128-char hex SHA-512 digest matching `filename` (or single-line sum)."""
    matches: list[str] = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line:
            continue
        parts = line.split(None, 1)
        if not parts:
            continue
        digest = parts[0].strip().lower()
        if not _SHA512_RE.match(digest):
            continue
        if len(parts) == 2:
            target = parts[1].strip().lstrip("*").strip()
            if Path(target).name == filename:
                return digest
        matches.append(digest)
    return matches[0] if len(matches) == 1 else ""


def verify_file_sha512(path: Path, expected_hex: str) -> bool:
    """Verify a local file against a 128-char SHA-512 hex digest fail-closed."""
    expected = expected_hex.strip().lower()
    if not _SHA512_RE.match(expected) or not path.is_file():
        return False
    h = hashlib.sha512()
    try:
        with path.open("rb") as fh:
            while chunk := fh.read(1024 * 1024):
                h.update(chunk)
    except OSError:
        return False
    return hmac.compare_digest(h.hexdigest().lower(), expected)


def fetch_latest_ge_proton_release(*, timeout: float = 15.0) -> tuple[GeProtonRelease | None, str]:
    """Query GitHub API for the latest GE-Proton release tarball and `.sha512sum`."""
    req = urllib.request.Request(
        GE_PROTON_LATEST_API,
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": _USER_AGENT,
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            payload = json.loads(resp.read().decode("utf-8", errors="replace"))
    except (urllib.error.URLError, OSError, json.JSONDecodeError) as exc:
        return None, f"Could not query latest GE-Proton release: {exc}"
    if not isinstance(payload, dict):
        return None, "Unexpected response from GitHub releases API."
    rel = parse_ge_proton_release_json(payload)
    if rel is None:
        return None, "Latest GE-Proton release is missing a .tar.gz or .sha512sum asset."
    return rel, ""


def install_ge_proton_archive(
    archive_path: Path,
    expected_sha512: str,
    *,
    dest_root: Path,
) -> tuple[bool, str, Path | None]:
    """Verify SHA-512 and safely extract a GE-Proton `.tar.gz` into `dest_root` atomically."""
    if not verify_file_sha512(archive_path, expected_sha512):
        return False, "SHA-512 verification failed — refusing to extract GE-Proton archive.", None

    dest_root.mkdir(parents=True, exist_ok=True)
    stage_dir = Path(tempfile.mkdtemp(prefix=".ge-proton-stage-", dir=dest_root))
    try:
        stage_resolved = stage_dir.resolve()
        with tarfile.open(archive_path, "r:gz") as tf:
            members = tf.getmembers()
            for member in members:
                if member.isdev():
                    return False, f"Refused device entry in archive: {member.name}", None
                target = (stage_dir / member.name).resolve()
                try:
                    target.relative_to(stage_resolved)
                except ValueError:
                    return False, f"Refused path traversal entry in archive: {member.name}", None
                if member.issym() or member.islnk():
                    link_target = Path(member.linkname)
                    if link_target.is_absolute():
                        return False, f"Refused absolute symlink in archive: {member.name}", None
                    resolved_link = (target.parent / link_target).resolve()
                    try:
                        resolved_link.relative_to(stage_resolved)
                    except ValueError:
                        return False, f"Refused escaping symlink in archive: {member.name} -> {member.linkname}", None
            tf.extractall(path=stage_dir, members=members, filter="tar")

        top_dirs = [p for p in stage_dir.iterdir() if p.is_dir()]
        if len(top_dirs) != 1:
            return False, "Unexpected GE-Proton archive layout (expected a single top-level folder).", None
        extracted = top_dirs[0]
        if not (extracted / "files" / "bin" / "wine").is_file():
            return False, f"Extracted folder {extracted.name} is missing files/bin/wine.", None

        final_dest = dest_root / extracted.name
        if final_dest.exists():
            backup_old = dest_root / f".{extracted.name}.old"
            if backup_old.exists():
                shutil.rmtree(backup_old, ignore_errors=True)
            os.replace(final_dest, backup_old)
            try:
                os.replace(extracted, final_dest)
            except OSError:
                os.replace(backup_old, final_dest)
                raise
            shutil.rmtree(backup_old, ignore_errors=True)
        else:
            os.replace(extracted, final_dest)
        return True, f"Installed {final_dest.name} (SHA-512 verified) to {dest_root}.", final_dest
    except (OSError, tarfile.TarError, ValueError) as exc:
        return False, f"Failed extracting GE-Proton archive: {exc}", None
    finally:
        shutil.rmtree(stage_dir, ignore_errors=True)


def download_and_install_ge_proton(
    release: GeProtonRelease,
    *,
    dest_root: Path | None = None,
    on_progress: Callable[[str], None] | None = None,
    timeout: float = 60.0,
) -> tuple[bool, str, Path | None]:
    """Download GE-Proton tarball + `.sha512sum`, verify SHA-512, and install into compatibilitytools.d."""
    target_root = dest_root or default_compat_tools_dir()
    if on_progress:
        on_progress(f"Fetching SHA-512 checksum for {release.tag}…")
    try:
        sum_req = urllib.request.Request(release.sha512_url, headers={"User-Agent": _USER_AGENT})
        with urllib.request.urlopen(sum_req, timeout=20.0) as resp:
            sum_text = resp.read().decode("utf-8", errors="replace")
    except (urllib.error.URLError, OSError) as exc:
        return False, f"Could not download SHA-512 checksum: {exc}", None

    expected_sha = parse_sha512sum(sum_text, release.tarball_name)
    if not expected_sha:
        return False, f"Could not parse SHA-512 checksum for {release.tarball_name}.", None

    target_root.mkdir(parents=True, exist_ok=True)
    tmp_dir = Path(tempfile.mkdtemp(prefix=".ge-proton-dl-", dir=target_root))
    archive_path = tmp_dir / release.tarball_name
    try:
        dl_req = urllib.request.Request(release.tarball_url, headers={"User-Agent": _USER_AGENT})
        downloaded = 0
        total_mb = release.size_bytes / (1024 * 1024) if release.size_bytes else 0.0
        last_reported_mb = -1
        with urllib.request.urlopen(dl_req, timeout=timeout) as resp, archive_path.open("wb") as out:
            while chunk := resp.read(512 * 1024):
                out.write(chunk)
                downloaded += len(chunk)
                cur_mb = downloaded // (1024 * 1024)
                if on_progress and cur_mb >= last_reported_mb + 25:
                    last_reported_mb = cur_mb
                    if total_mb > 0:
                        on_progress(f"Downloading {release.tag}: {cur_mb} / {int(total_mb)} MiB…")
                    else:
                        on_progress(f"Downloading {release.tag}: {cur_mb} MiB…")
        if on_progress:
            on_progress(f"Verifying SHA-512 & extracting {release.tag}…")
        return install_ge_proton_archive(archive_path, expected_sha, dest_root=target_root)
    except (urllib.error.URLError, OSError) as exc:
        return False, f"Download failed for {release.tag}: {exc}", None
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)
