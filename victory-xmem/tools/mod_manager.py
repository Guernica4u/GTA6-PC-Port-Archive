#!/usr/bin/env python3
"""Dynamic open-source mod installer, uninstaller, and manifest manager for VIctory-xmem.

Driven entirely by `config/mods-catalog.json` so adding or updating mods needs no
script changes. Supports:
- GitHub Releases API (stable latest with optional prerelease fallback)
- GitHub repository `git clone --depth 1` (for repos without published releases)
- Codefloe / Forgejo repository API + versioned archive auto-detection (with git fallback)
- Native Linux `truekeys-installer` CLI integration targeting the configured GAME folder
- SHA-256 verification when published alongside release assets
- Path-traversal & symlink rejection during archive extraction
- Automatic temporary-directory disposal (nothing leftover after install)
- Atomic per-mod manifests (`local/mods/manifests/<id>.json`) with shared-file
  reference counting so uninstalling one mod never removes files still owned by another
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
import zipfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

USER_AGENT = "VIctory-xmem-ModManager/1.0"
MANIFEST_DIR_NAME = "manifests"
HELPERS_DIR_NAME = ".helpers"


class ModError(RuntimeError):
    """Structured user-facing mod installation or removal error."""


def log(msg: str) -> None:
    print(f"[mods] {msg}", flush=True)


def load_catalog(catalog_path: Path) -> dict[str, Any]:
    if not catalog_path.is_file():
        raise ModError(f"Mod catalog not found: {catalog_path}")
    data = json.loads(catalog_path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("mods"), list):
        raise ModError(f"Invalid mod catalog schema in {catalog_path}")
    return data


def catalog_mod_map(catalog: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return {str(m["id"]): m for m in catalog.get("mods", []) if isinstance(m, dict) and m.get("id")}


def manifests_dir(mods_dir: Path) -> Path:
    return mods_dir / MANIFEST_DIR_NAME


def read_manifests(mods_dir: Path) -> dict[str, dict[str, Any]]:
    out: dict[str, dict[str, Any]] = {}
    mdir = manifests_dir(mods_dir)
    if not mdir.is_dir():
        return out
    for p in sorted(mdir.glob("*.json")):
        try:
            raw = json.loads(p.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        if isinstance(raw, dict) and raw.get("id"):
            out[str(raw["id"])] = raw
    return out


def detect_manual_installs(mods_dir: Path, game_dir: Path | None = None) -> set[str]:
    """Detect frameworks/mods placed manually outside the manifest system."""
    detected: set[str] = set()
    if (mods_dir / "vise" / "vise_core.dll").is_file():
        detected.add("vise")
    if (mods_dir / "Kerosene.asi").is_file():
        detected.add("kerosene")
    elif (mods_dir / "ViceHook.dll").is_file() or (mods_dir / "vicehook.dll").is_file():
        detected.add("vicehook")
    if game_dir is not None and (game_dir / "amd_fidelityfx_loader_xbox_original.dll").is_file():
        detected.add("truekeys")
    return detected


def effective_installed_ids(
    mods_dir: Path,
    game_dir: Path | None = None,
) -> set[str]:
    manifests = read_manifests(mods_dir)
    ids = set(manifests.keys()) | detect_manual_installs(mods_dir, game_dir)
    return ids


def satisfied_capabilities(
    catalog_map: dict[str, dict[str, Any]],
    installed_ids: set[str],
) -> set[str]:
    caps = set(installed_ids)
    for mid in installed_ids:
        entry = catalog_map.get(mid)
        if entry:
            for prov in entry.get("provides", []):
                caps.add(str(prov))
    return caps


def find_missing_dependencies(
    mod: dict[str, Any],
    catalog_map: dict[str, dict[str, Any]],
    installed_ids: set[str],
) -> list[str]:
    caps = satisfied_capabilities(catalog_map, installed_ids)
    missing: list[str] = []
    for dep in mod.get("dependencies", []):
        dep_id = str(dep)
        if dep_id not in caps and dep_id not in missing:
            missing.append(dep_id)
    return missing


def find_installed_conflicts(
    mod: dict[str, Any],
    catalog_map: dict[str, dict[str, Any]],
    installed_ids: set[str],
) -> list[str]:
    mod_id = str(mod["id"])
    direct = {str(c) for c in mod.get("conflicts", [])}
    conflicts: list[str] = []
    for other_id in sorted(installed_ids):
        if other_id == mod_id:
            continue
        other = catalog_map.get(other_id)
        other_conflicts = {str(c) for c in other.get("conflicts", [])} if other else set()
        if other_id in direct or mod_id in other_conflicts:
            conflicts.append(other_id)
    return conflicts


def find_dependents(
    mod_id: str,
    catalog_map: dict[str, dict[str, Any]],
    installed_ids: set[str],
) -> list[str]:
    """Return installed mod IDs that would lose a required dependency if `mod_id` is removed."""
    remaining = installed_ids - {mod_id}
    remaining_caps = satisfied_capabilities(catalog_map, remaining)
    broken: list[str] = []
    for other_id in sorted(remaining):
        other = catalog_map.get(other_id)
        if not other:
            continue
        for dep in other.get("dependencies", []):
            if str(dep) not in remaining_caps:
                broken.append(other_id)
                break
    return broken


def _http_headers(*, github: bool = False) -> dict[str, str]:
    headers = {"User-Agent": USER_AGENT}
    if github:
        headers["Accept"] = "application/vnd.github+json"
        token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
        if token:
            headers["Authorization"] = f"Bearer {token.strip()}"
    return headers


def http_get_json(url: str, *, github: bool = False, timeout: float = 25.0) -> Any:
    req = urllib.request.Request(url, headers=_http_headers(github=github))
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8", errors="replace"))
    except urllib.error.HTTPError as exc:
        raise ModError(f"HTTP {exc.code} fetching {url}: {exc.reason}") from exc
    except (urllib.error.URLError, TimeoutError, OSError, json.JSONDecodeError) as exc:
        raise ModError(f"Network error fetching {url}: {exc}") from exc


def http_download(url: str, dest: Path, *, github: bool = False, timeout: float = 120.0) -> Path:
    headers = {"User-Agent": USER_AGENT}
    if github:
        token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
        if token and "api.github.com" in url:
            headers["Authorization"] = f"Bearer {token.strip()}"
    req = urllib.request.Request(url, headers=headers)
    dest.parent.mkdir(parents=True, exist_ok=True)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp, dest.open("wb") as fh:
            shutil.copyfileobj(resp, fh, length=128 * 1024)
    except urllib.error.HTTPError as exc:
        raise ModError(f"HTTP {exc.code} downloading {url}: {exc.reason}") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise ModError(f"Download failed for {url}: {exc}") from exc
    return dest


def match_asset(assets: list[dict[str, Any]], patterns: list[str]) -> dict[str, Any] | None:
    """Pick the first asset matching patterns in priority order."""
    for pat in patterns:
        rx = re.compile(pat, re.IGNORECASE)
        for asset in assets:
            name = str(asset.get("name", ""))
            if rx.search(name):
                return asset
    return None


def parse_semver_tuple(raw: str) -> tuple[int, ...]:
    nums = [int(p) for p in re.findall(r"\d+", raw)]
    return tuple(nums) if nums else (0,)


def parse_sha256_file(text: str, target_filename: str) -> str | None:
    """Find an expected lowercase 64-hex SHA-256 digest for `target_filename`."""
    target_lower = target_filename.lower()
    hex_rx = re.compile(r"\b([0-9a-fA-F]{64})\b")
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        m = hex_rx.search(stripped)
        if not m:
            continue
        digest = m.group(1).lower()
        rest = stripped[m.end() :].strip().lstrip("*").strip()
        if not rest:
            # Single-hash `.sha256` file without filename.
            return digest
        base = Path(rest.replace("\\", "/")).name.lower()
        if base == target_lower or rest.lower().endswith(target_lower):
            return digest
    return None


def verify_sha256(file_path: Path, expected_hex: str) -> None:
    h = hashlib.sha256()
    with file_path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(128 * 1024), b""):
            h.update(chunk)
    actual = h.hexdigest().lower()
    if actual != expected_hex.lower():
        raise ModError(
            f"SHA-256 mismatch for {file_path.name}: expected {expected_hex[:16]}…, got {actual[:16]}…"
        )
    log(f"Verified SHA-256 for {file_path.name} ({actual[:12]}…)")


def _safe_rel_posix(member_name: str) -> str:
    norm = member_name.replace("\\", "/").lstrip("./")
    if not norm or norm.endswith("/"):
        return ""
    if norm.startswith("/") or re.match(r"^[A-Za-z]:", norm):
        raise ModError(f"Unsafe absolute archive path rejected: {member_name!r}")
    parts = [p for p in norm.split("/") if p]
    if any(p in ("..", ".") for p in parts):
        raise ModError(f"Unsafe relative archive path rejected: {member_name!r}")
    return "/".join(parts)


def safe_extract_archive(archive_path: Path, extract_dir: Path) -> Path:
    """Safely extract a `.zip` or `.tar.gz`/`.tgz` archive, rejecting traversal and symlinks."""
    extract_dir.mkdir(parents=True, exist_ok=True)
    name_lower = archive_path.name.lower()
    if name_lower.endswith(".zip"):
        with zipfile.ZipFile(archive_path) as zf:
            for info in zf.infolist():
                if info.is_dir():
                    continue
                # Reject symlinks encoded in Unix zip mode bits.
                unix_mode = (info.external_attr >> 16) & 0xFFFF
                if unix_mode and stat.S_ISLNK(unix_mode):
                    log(f"Skipping symlink in archive: {info.filename}")
                    continue
                rel = _safe_rel_posix(info.filename)
                if not rel:
                    continue
                out_path = extract_dir / rel
                out_path.parent.mkdir(parents=True, exist_ok=True)
                with zf.open(info, "r") as src, out_path.open("wb") as dst:
                    shutil.copyfileobj(src, dst)
    elif name_lower.endswith((".tar.gz", ".tgz")):
        with tarfile.open(archive_path, "r:gz") as tf:
            for member in tf.getmembers():
                if member.isdir():
                    continue
                if member.issym() or member.islnk():
                    log(f"Skipping link in archive: {member.name}")
                    continue
                if not member.isfile():
                    continue
                rel = _safe_rel_posix(member.name)
                if not rel:
                    continue
                out_path = extract_dir / rel
                out_path.parent.mkdir(parents=True, exist_ok=True)
                src = tf.extractfile(member)
                if src is not None:
                    with src, out_path.open("wb") as dst:
                        shutil.copyfileobj(src, dst)
    else:
        # Bare file asset (e.g. lightbar.luau, vi_radio.dll, truekeys-installer).
        shutil.copy2(archive_path, extract_dir / archive_path.name)
    return extract_dir


def maybe_strip_single_top_dir(root: Path, enabled: bool) -> Path:
    if not enabled:
        return root
    entries = [p for p in root.iterdir() if p.name != "__MACOSX"]
    if len(entries) == 1 and entries[0].is_dir():
        return entries[0]
    return root


def _glob_matches(rel_posix: str, pattern: str) -> bool:
    """Case-insensitive glob matching supporting `**` recursive prefixes."""
    rel_l = rel_posix.lower()
    pat_l = pattern.replace("\\", "/").lower()
    if pat_l.endswith("/**"):
        prefix = pat_l[:-3].rstrip("/")
        return rel_l == prefix or rel_l.startswith(prefix + "/")
    if "/**" in pat_l:
        # Translate `a/**/b` via regex.
        regex = re.escape(pat_l).replace(r"/\*\*/", r"/(?:.*/)?").replace(r"\*\*", r".*").replace(r"\*", r"[^/]*")
        return re.fullmatch(regex, rel_l) is not None
    return fnmatch.fnmatchcase(rel_l, pat_l)


def _resolve_dest_base(dest_key: str, mods_dir: Path) -> Path:
    mapping = {
        "mods": mods_dir,
        "vise": mods_dir / "vise",
        "vise_plugins": mods_dir / "vise" / "plugins",
        "vise_scripts": mods_dir / "vise" / "scripts",
    }
    if dest_key not in mapping:
        raise ModError(f"Unknown install destination key: {dest_key!r}")
    return mapping[dest_key]


def plan_file_copies(
    source_root: Path,
    mod: dict[str, Any],
    mods_dir: Path,
) -> list[tuple[Path, Path]]:
    """Evaluate `install_rules` over `source_root` and return `(src_file, dst_file)` pairs."""
    effective_root = maybe_strip_single_top_dir(source_root, bool(mod.get("strip_top_dir", False)))
    all_files: list[tuple[str, Path]] = []
    for p in sorted(effective_root.rglob("*")):
        if not p.is_file() or p.is_symlink():
            continue
        rel = p.relative_to(effective_root).as_posix()
        if rel.startswith(".git/"):
            continue
        all_files.append((rel, p))

    planned: list[tuple[Path, Path]] = []
    seen_dst: set[Path] = set()
    rules = mod.get("install_rules", [])
    for rule in rules:
        includes = [str(x) for x in rule.get("include", [])]
        excludes = [str(x) for x in rule.get("exclude", [])]
        strip_prefix = str(rule.get("strip_prefix", "")).replace("\\", "/").lstrip("/")
        dest_base = _resolve_dest_base(str(rule.get("dest", "mods")), mods_dir)
        rename = str(rule.get("rename", "")).strip()

        for rel, src_path in all_files:
            if includes and not any(_glob_matches(rel, pat) for pat in includes):
                continue
            if excludes and any(_glob_matches(rel, pat) for pat in excludes):
                continue
            out_rel = rel
            if strip_prefix:
                if out_rel.lower().startswith(strip_prefix.lower()):
                    out_rel = out_rel[len(strip_prefix) :].lstrip("/")
            if rename:
                parent = Path(out_rel).parent
                out_rel = (parent / rename).as_posix() if str(parent) != "." else rename
            if not out_rel:
                continue
            dst_path = (dest_base / out_rel).resolve()
            # Ensure destination stays strictly inside `mods_dir`.
            try:
                dst_path.relative_to(mods_dir.resolve())
            except ValueError as exc:
                raise ModError(f"Refusing to write outside mods directory: {dst_path}") from exc
            if dst_path not in seen_dst:
                seen_dst.add(dst_path)
                planned.append((src_path, dst_path))
    return planned


def fetch_github_release(mod: dict[str, Any], work_dir: Path) -> tuple[str, Path, str]:
    slug = str(mod["repo_slug"])
    allow_pre = bool(mod.get("allow_prerelease", False))
    release: dict[str, Any] | None = None
    try:
        release = http_get_json(f"https://api.github.com/repos/{slug}/releases/latest", github=True)
    except ModError as exc:
        if "HTTP 404" not in str(exc):
            raise
        log(f"No stable latest release for {slug}; checking all releases…")
    if release is None:
        releases = http_get_json(f"https://api.github.com/repos/{slug}/releases?per_page=10", github=True)
        if not isinstance(releases, list):
            raise ModError(f"Unexpected releases response from GitHub for {slug}")
        for cand in releases:
            if cand.get("draft"):
                continue
            if cand.get("prerelease") and not allow_pre:
                continue
            release = cand
            break
        if release is None:
            # Final fallback: accept non-draft prerelease if no stable release exists yet.
            for cand in releases:
                if not cand.get("draft"):
                    release = cand
                    break
    if not isinstance(release, dict):
        raise ModError(f"No downloadable release found for {slug}")

    tag = str(release.get("tag_name") or release.get("name") or "unknown")
    assets = release.get("assets") or []
    asset = match_asset(assets, [str(p) for p in mod.get("asset_patterns", [])])
    if asset is None:
        names = [a.get("name", "") for a in assets]
        raise ModError(f"Release {tag} of {slug} has no matching asset (available: {names})")

    asset_name = str(asset["name"])
    asset_url = str(asset["browser_download_url"])
    log(f"Found release {tag} — downloading {asset_name}…")
    dl_path = http_download(asset_url, work_dir / "download" / asset_name, github=True)

    checksum_patterns = [str(p) for p in mod.get("checksum_patterns", [])]
    if checksum_patterns:
        cs_asset = match_asset(assets, checksum_patterns)
        if cs_asset is not None and cs_asset.get("browser_download_url"):
            cs_path = http_download(
                str(cs_asset["browser_download_url"]),
                work_dir / "download" / str(cs_asset["name"]),
                github=True,
            )
            expected = parse_sha256_file(cs_path.read_text(encoding="utf-8", errors="replace"), asset_name)
            if expected:
                verify_sha256(dl_path, expected)

    return tag, dl_path, asset_url


def fetch_github_git(mod: dict[str, Any], work_dir: Path) -> tuple[str, Path, str]:
    slug = str(mod["repo_slug"])
    repo_url = f"https://github.com/{slug}.git"
    clone_dir = work_dir / "repo"
    log(f"Cloning {repo_url} (shallow)…")
    res = subprocess.run(
        ["git", "clone", "--depth", "1", "--single-branch", repo_url, str(clone_dir)],
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        raise ModError(f"git clone failed for {repo_url}: {res.stderr.strip() or res.stdout.strip()}")
    sha_res = subprocess.run(
        ["git", "-C", str(clone_dir), "rev-parse", "--short", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    tag_res = subprocess.run(
        ["git", "-C", str(clone_dir), "describe", "--tags", "--exact-match", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    version = (
        tag_res.stdout.strip()
        if tag_res.returncode == 0 and tag_res.stdout.strip()
        else f"git-{sha_res.stdout.strip() or 'head'}"
    )
    log(f"Cloned {slug} at {version}")
    return version, clone_dir, repo_url


def fetch_codefloe_repo(mod: dict[str, Any], work_dir: Path) -> tuple[str, Path, str]:
    slug = str(mod["repo_slug"])
    patterns = [str(p) for p in mod.get("asset_patterns", [])]
    api_url = f"https://codefloe.com/api/v1/repos/{slug}/contents"
    log(f"Checking latest package in Codefloe repo {slug}…")
    try:
        items = http_get_json(api_url, github=False)
        if isinstance(items, list):
            best: tuple[tuple[int, ...], str, str, str] | None = None
            for item in items:
                if item.get("type") != "file":
                    continue
                name = str(item.get("name", ""))
                for pat in patterns:
                    m = re.search(pat, name, re.IGNORECASE)
                    if m:
                        ver_str = m.group(1) if m.lastindex else name
                        ver_key = parse_semver_tuple(ver_str)
                        dl_url = str(item.get("download_url") or f"https://codefloe.com/{slug}/raw/branch/main/{name}")
                        cand = (ver_key, f"v{ver_str}" if not ver_str.startswith("v") else ver_str, name, dl_url)
                        if best is None or cand[0] > best[0]:
                            best = cand
            if best is not None:
                _, version, fname, dl_url = best
                log(f"Found {fname} ({version}) — downloading…")
                dl_path = http_download(dl_url, work_dir / "download" / fname, github=False)
                # Check for matching `<fname>.sha256` sibling in the repo root.
                sha_item = next((i for i in items if str(i.get("name", "")).lower() == (fname + ".sha256").lower()), None)
                if sha_item and sha_item.get("download_url"):
                    cs_path = http_download(str(sha_item["download_url"]), work_dir / "download" / f"{fname}.sha256")
                    expected = parse_sha256_file(cs_path.read_text(encoding="utf-8", errors="replace"), fname)
                    if expected:
                        verify_sha256(dl_path, expected)
                return version, dl_path, dl_url
    except ModError as exc:
        log(f"Codefloe API query failed ({exc}); falling back to shallow git clone…")

    # Fallback: shallow git clone and pick highest matching archive.
    repo_url = f"https://codefloe.com/{slug}.git"
    clone_dir = work_dir / "repo"
    res = subprocess.run(
        ["git", "clone", "--depth", "1", "--single-branch", repo_url, str(clone_dir)],
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        raise ModError(f"git clone failed for {repo_url}: {res.stderr.strip()}")
    best_file: tuple[tuple[int, ...], str, Path] | None = None
    for p in clone_dir.iterdir():
        if not p.is_file():
            continue
        for pat in patterns:
            m = re.search(pat, p.name, re.IGNORECASE)
            if m:
                ver_str = m.group(1) if m.lastindex else p.name
                cand = (parse_semver_tuple(ver_str), f"v{ver_str}" if not ver_str.startswith("v") else ver_str, p)
                if best_file is None or cand[0] > best_file[0]:
                    best_file = cand
    if best_file is None:
        raise ModError(f"No matching archive found in {repo_url}")
    return best_file[1], best_file[2], repo_url


def _write_manifest(mods_dir: Path, mod_id: str, payload: dict[str, Any]) -> Path:
    mdir = manifests_dir(mods_dir)
    mdir.mkdir(parents=True, exist_ok=True)
    target = mdir / f"{mod_id}.json"
    tmp = mdir / f"{mod_id}.json.tmp"
    tmp.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    os.replace(tmp, target)
    return target


def _prune_empty_dirs(start: Path, stop_root: Path) -> None:
    stop = stop_root.resolve()
    cur = start.resolve()
    while cur != stop:
        try:
            cur.relative_to(stop)
        except ValueError:
            break
        if cur.name in (MANIFEST_DIR_NAME, HELPERS_DIR_NAME):
            break
        try:
            if cur.is_dir() and not any(cur.iterdir()):
                cur.rmdir()
                cur = cur.parent
            else:
                break
        except OSError:
            break


def uninstall_mod(
    mod_id: str,
    *,
    catalog: dict[str, Any],
    mods_dir: Path,
    game_dir: Path | None = None,
    force: bool = False,
    purge_config: bool = False,
    dry_run: bool = False,
) -> dict[str, Any]:
    cat_map = catalog_mod_map(catalog)
    manifests = read_manifests(mods_dir)
    installed_ids = effective_installed_ids(mods_dir, game_dir)
    if mod_id not in installed_ids:
        raise ModError(f"Mod '{mod_id}' is not installed.")

    dependents = find_dependents(mod_id, cat_map, installed_ids)
    if dependents and not force:
        dep_names = ", ".join(cat_map[d]["name"] if d in cat_map else d for d in dependents)
        raise ModError(
            f"Cannot uninstall '{mod_id}' because other installed mods depend on it: {dep_names}. "
            "Uninstall those mods first or re-run with --force."
        )

    manifest = manifests.get(mod_id)
    mod_entry = cat_map.get(mod_id, {})
    install_mode = (manifest or {}).get("install_mode") or mod_entry.get("install_mode") or "files"

    removed: list[str] = []
    skipped_shared: list[str] = []
    kept_config: list[str] = []

    if install_mode == "truekeys_installer":
        target_game = game_dir
        if target_game is None and manifest and manifest.get("game_dir"):
            target_game = Path(str(manifest["game_dir"]))
        if target_game is None or not target_game.is_dir():
            raise ModError("Game dump folder (GAME) is required to uninstall True Keys cleanly.")
        helper = mods_dir / HELPERS_DIR_NAME / "truekeys-installer"
        log(f"Uninstalling True Keys from {target_game}…")
        if not dry_run:
            ran_helper = False
            if helper.is_file() and os.access(helper, os.X_OK):
                res = subprocess.run(
                    [str(helper), "--uninstall", str(target_game)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                if res.stdout.strip():
                    for line in res.stdout.strip().splitlines():
                        log(f"  {line}")
                if res.returncode == 0:
                    ran_helper = True
                else:
                    log(f"truekeys-installer --uninstall returned {res.returncode}; falling back to direct restore…")
            if not ran_helper:
                orig = target_game / "amd_fidelityfx_loader_xbox_original.dll"
                active = target_game / "amd_fidelityfx_loader_xbox.dll"
                if orig.is_file():
                    os.replace(orig, active)
                    removed.append(str(active))
                for fname in ("input_icons_truekeys.gfx", "truekeys.log"):
                    fp = target_game / fname
                    if fp.is_file():
                        fp.unlink()
                        removed.append(str(fp))
                if purge_config:
                    for fp in target_game.glob("truekeys.ini*"):
                        if fp.is_file():
                            fp.unlink()
                            removed.append(str(fp))
            if helper.is_file():
                helper.unlink()
            mpath = manifests_dir(mods_dir) / f"{mod_id}.json"
            if mpath.is_file():
                mpath.unlink()
        log("True Keys uninstalled cleanly.")
        return {"id": mod_id, "removed": removed, "skipped_shared": [], "kept_config": kept_config}

    # Build set of files still owned by OTHER installed manifests (shared-file refcounting).
    other_owned: set[str] = set()
    for oid, oman in manifests.items():
        if oid == mod_id:
            continue
        for rel in oman.get("files", []):
            other_owned.add(str(rel).lower())

    preserve_set = {
        str(p).replace("\\", "/").lstrip("/").lower()
        for p in ((manifest or {}).get("preserved_files") or mod_entry.get("preserve_files") or [])
    }
    files_to_remove: list[str] = list((manifest or {}).get("files", []))
    if not files_to_remove and mod_id in ("vise", "kerosene", "vicehook"):
        # Clean up manually installed frameworks if no manifest exists.
        if mod_id == "vise" and (mods_dir / "vise").is_dir():
            for p in sorted((mods_dir / "vise").rglob("*")):
                if p.is_file():
                    files_to_remove.append(p.relative_to(mods_dir).as_posix())
        elif mod_id == "vicehook":
            for fname in ("ViceHook.dll", "ViceMenu.asi"):
                if (mods_dir / fname).is_file():
                    files_to_remove.append(fname)
        elif mod_id == "kerosene":
            for fname in ("ViceHook.dll", "Kerosene.asi"):
                if (mods_dir / fname).is_file():
                    files_to_remove.append(fname)
            if (mods_dir / "Kerosene").is_dir():
                for p in sorted((mods_dir / "Kerosene").rglob("*")):
                    if p.is_file():
                        files_to_remove.append(p.relative_to(mods_dir).as_posix())

    mods_resolved = mods_dir.resolve()
    for rel in files_to_remove:
        rel_norm = str(rel).replace("\\", "/").lstrip("/")
        if rel_norm.lower() in other_owned:
            skipped_shared.append(rel_norm)
            continue
        if not purge_config and rel_norm.lower() in preserve_set:
            kept_config.append(rel_norm)
            continue
        target = (mods_dir / rel_norm).resolve()
        try:
            target.relative_to(mods_resolved)
        except ValueError:
            continue
        if target.is_file() or target.is_symlink():
            if not dry_run:
                target.unlink()
                _prune_empty_dirs(target.parent, mods_resolved)
            removed.append(rel_norm)

    if not dry_run:
        mpath = manifests_dir(mods_dir) / f"{mod_id}.json"
        if mpath.is_file():
            mpath.unlink()

    log(
        f"Uninstalled '{mod_id}': removed {len(removed)} file(s)"
        + (f", kept {len(skipped_shared)} shared file(s)" if skipped_shared else "")
        + (f", kept {len(kept_config)} config file(s)" if kept_config else "")
        + "."
    )
    return {
        "id": mod_id,
        "removed": removed,
        "skipped_shared": skipped_shared,
        "kept_config": kept_config,
    }


def install_mod(
    mod_id: str,
    *,
    catalog: dict[str, Any],
    mods_dir: Path,
    game_dir: Path | None = None,
    with_deps: bool = False,
    replace_conflicts: bool = False,
    dry_run: bool = False,
    local_source: Path | None = None,
    _visiting: set[str] | None = None,
) -> dict[str, Any]:
    cat_map = catalog_mod_map(catalog)
    if mod_id not in cat_map:
        raise ModError(f"Unknown mod ID: {mod_id!r}")
    mod = cat_map[mod_id]

    visiting = set(_visiting or set())
    if mod_id in visiting:
        raise ModError(f"Circular mod dependency detected involving '{mod_id}'")
    visiting.add(mod_id)

    if mod.get("requires_game_dir"):
        if game_dir is None or not (game_dir / "game_scarlett_master.exe").is_file():
            raise ModError(
                f"{mod['name']} requires a valid Game Dump Folder (GAME containing game_scarlett_master.exe). "
                "Set GAME= in run.conf or choose your Game Dump Folder on Play & Status first."
            )

    mods_dir.mkdir(parents=True, exist_ok=True)
    installed_ids = effective_installed_ids(mods_dir, game_dir)

    # 1. Check and optionally install missing dependencies first.
    missing_deps = find_missing_dependencies(mod, cat_map, installed_ids)
    if missing_deps:
        dep_names = ", ".join(cat_map[d]["name"] if d in cat_map else d for d in missing_deps)
        if not with_deps:
            raise ModError(
                f"{mod['name']} requires: {dep_names}. "
                "Install the required framework first, or pass --with-deps."
            )
        for dep_id in missing_deps:
            log(f"Installing required dependency '{dep_id}' for '{mod_id}'…")
            install_mod(
                dep_id,
                catalog=catalog,
                mods_dir=mods_dir,
                game_dir=game_dir,
                with_deps=True,
                replace_conflicts=replace_conflicts,
                dry_run=dry_run,
                _visiting=visiting,
            )
        installed_ids = effective_installed_ids(mods_dir, game_dir)

    # 2. Check and optionally replace conflicting installed mods.
    conflicts = find_installed_conflicts(mod, cat_map, installed_ids)
    if conflicts:
        conflict_names = ", ".join(cat_map[c]["name"] if c in cat_map else c for c in conflicts)
        if not replace_conflicts:
            raise ModError(
                f"{mod['name']} conflicts with installed mod(s): {conflict_names}. "
                "Uninstall them first or pass --replace-conflicts."
            )
        for cid in conflicts:
            log(f"Removing conflicting mod '{cid}' before installing '{mod_id}'…")
            uninstall_mod(
                cid,
                catalog=catalog,
                mods_dir=mods_dir,
                game_dir=game_dir,
                force=True,
                dry_run=dry_run,
            )

    # 3. Fetch latest release/repo inside an auto-disposed temporary directory.
    with tempfile.TemporaryDirectory(prefix=f"xmem-mod-{mod_id}-") as tmp_str:
        work_dir = Path(tmp_str)
        if local_source is not None:
            version = "local"
            fetched_path = local_source
            source_url = str(local_source)
            log(f"Using local source {local_source} for {mod['name']}…")
        else:
            source_type = str(mod.get("source_type", "github_release"))
            if source_type == "github_release":
                version, fetched_path, source_url = fetch_github_release(mod, work_dir)
            elif source_type == "github_git":
                version, fetched_path, source_url = fetch_github_git(mod, work_dir)
            elif source_type == "codefloe_repo":
                version, fetched_path, source_url = fetch_codefloe_repo(mod, work_dir)
            else:
                raise ModError(f"Unsupported source_type {source_type!r} for {mod_id}")

        install_mode = str(mod.get("install_mode", "files"))
        now_utc = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

        if install_mode == "truekeys_installer":
            assert game_dir is not None
            installer_bin = fetched_path
            if fetched_path.is_dir():
                cand = fetched_path / "truekeys-installer"
                if not cand.is_file():
                    raise ModError("truekeys-installer binary not found in source directory")
                installer_bin = cand
            os.chmod(installer_bin, 0o755)
            log(f"Running truekeys-installer --install {game_dir}…")
            if not dry_run:
                res = subprocess.run(
                    [str(installer_bin), "--install", str(game_dir)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                if res.stdout.strip():
                    for line in res.stdout.strip().splitlines():
                        log(f"  {line}")
                if res.returncode != 0:
                    raise ModError(
                        f"truekeys-installer failed (exit {res.returncode}): "
                        f"{res.stderr.strip() or res.stdout.strip()}"
                    )
                helpers = mods_dir / HELPERS_DIR_NAME
                helpers.mkdir(parents=True, exist_ok=True)
                helper_dst = helpers / "truekeys-installer"
                shutil.copy2(installer_bin, helper_dst)
                os.chmod(helper_dst, 0o755)
                manifest_payload = {
                    "id": mod_id,
                    "name": mod["name"],
                    "version": version,
                    "installed_at_utc": now_utc,
                    "source_url": source_url,
                    "repo_url": mod["repo_url"],
                    "install_mode": install_mode,
                    "game_dir": str(game_dir),
                    "files": [],
                    "preserved_files": [],
                }
                _write_manifest(mods_dir, mod_id, manifest_payload)
            log(f"Installed {mod['name']} ({version}) into {game_dir}. Temporary files discarded.")
            return {"id": mod_id, "version": version, "files": [], "game_dir": str(game_dir)}

        # Standard file-extraction install mode.
        if fetched_path.is_dir():
            extract_root = fetched_path
        else:
            log(f"Extracting {fetched_path.name}…")
            extract_root = safe_extract_archive(fetched_path, work_dir / "extracted")

        copies = plan_file_copies(extract_root, mod, mods_dir)
        if not copies:
            raise ModError(
                f"No installable files matched the rules for {mod['name']} ({version}). "
                "The upstream release layout may have changed."
            )

        preserve_set = {
            str(p).replace("\\", "/").lstrip("/").lower()
            for p in mod.get("preserve_files", [])
        }
        mods_resolved = mods_dir.resolve()
        installed_rel_files: list[str] = []
        preserved_hits: list[str] = []

        # If upgrading an existing manifest-managed mod, remember its previous file list
        # so obsolete files from older versions can be pruned cleanly.
        prev_manifest = read_manifests(mods_dir).get(mod_id)
        prev_files = set((prev_manifest or {}).get("files", []))

        for src_path, dst_path in copies:
            rel_to_mods = dst_path.relative_to(mods_resolved).as_posix()
            installed_rel_files.append(rel_to_mods)
            if rel_to_mods.lower() in preserve_set and dst_path.exists():
                preserved_hits.append(rel_to_mods)
                log(f"Preserving existing user file: {rel_to_mods}")
                continue
            if not dry_run:
                dst_path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src_path, dst_path)

        # Clean up obsolete files from a previous version of this same mod.
        if not dry_run and prev_files:
            all_manifests = read_manifests(mods_dir)
            other_owned = {
                str(f).lower()
                for oid, oman in all_manifests.items()
                if oid != mod_id
                for f in oman.get("files", [])
            }
            new_set_lower = {f.lower() for f in installed_rel_files}
            for old_rel in sorted(prev_files):
                if old_rel.lower() not in new_set_lower and old_rel.lower() not in other_owned and old_rel.lower() not in preserve_set:
                    old_path = (mods_dir / old_rel).resolve()
                    try:
                        old_path.relative_to(mods_resolved)
                    except ValueError:
                        continue
                    if old_path.is_file():
                        old_path.unlink()
                        _prune_empty_dirs(old_path.parent, mods_resolved)

        if not dry_run:
            manifest_payload = {
                "id": mod_id,
                "name": mod["name"],
                "version": version,
                "installed_at_utc": now_utc,
                "source_url": source_url,
                "repo_url": mod["repo_url"],
                "install_mode": install_mode,
                "files": installed_rel_files,
                "preserved_files": list(mod.get("preserve_files", [])),
            }
            _write_manifest(mods_dir, mod_id, manifest_payload)

        log(
            f"Installed {mod['name']} ({version}): {len(installed_rel_files)} file(s) placed in {mods_dir}"
            + (f" ({len(preserved_hits)} existing config file(s) kept)" if preserved_hits else "")
            + ". Temporary files discarded."
        )
        return {
            "id": mod_id,
            "version": version,
            "files": installed_rel_files,
            "preserved": preserved_hits,
        }


def default_repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def read_game_dir_from_run_conf(repo_root: Path) -> Path | None:
    env_game = os.environ.get("GAME", "").strip()
    if env_game:
        p = Path(env_game).expanduser()
        if p.is_dir():
            return p
    conf = repo_root / "run.conf"
    if not conf.is_file():
        return None
    for raw in conf.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or not line.startswith("GAME="):
            continue
        val = line[len("GAME=") :].strip().strip("'\"")
        if val:
            p = Path(val).expanduser()
            if p.is_dir():
                return p
    return None


def main(argv: list[str] | None = None) -> int:
    repo_root = default_repo_root()
    parser = argparse.ArgumentParser(description="VIctory-xmem dynamic mod manager")
    sub = parser.add_subparsers(dest="cmd", required=True)

    def _add_common(p: argparse.ArgumentParser) -> None:
        p.add_argument("--catalog", type=Path, default=repo_root / "config" / "mods-catalog.json")
        p.add_argument("--mods-dir", type=Path, default=repo_root / "local" / "mods")
        p.add_argument("--game-dir", type=Path, default=None)

    p_inst = sub.add_parser("install", help="Install or update a mod dynamically from upstream")
    _add_common(p_inst)
    p_inst.add_argument("mod_id", help="Mod ID from config/mods-catalog.json")
    p_inst.add_argument("--with-deps", action="store_true", help="Automatically install missing dependencies first")
    p_inst.add_argument("--replace-conflicts", action="store_true", help="Uninstall conflicting mods before installing")
    p_inst.add_argument("--dry-run", action="store_true", help="Fetch and plan files without modifying local/mods")
    p_inst.add_argument("--local-source", type=Path, default=None, help="Install from a local archive/folder (testing)")

    p_un = sub.add_parser("uninstall", help="Uninstall an installed mod cleanly")
    _add_common(p_un)
    p_un.add_argument("mod_id", help="Mod ID to uninstall")
    p_un.add_argument("--force", action="store_true", help="Uninstall even if other installed mods depend on it")
    p_un.add_argument("--purge-config", action="store_true", help="Also delete preserved user config files")
    p_un.add_argument("--dry-run", action="store_true", help="Preview files to remove without deleting")

    p_list = sub.add_parser("list", help="List available mods and install status")
    _add_common(p_list)
    p_list.add_argument("--json", dest="as_json", action="store_true")

    args = parser.parse_args(argv)
    try:
        catalog = load_catalog(args.catalog)
        game_dir = args.game_dir or read_game_dir_from_run_conf(repo_root)
        if args.cmd == "install":
            install_mod(
                args.mod_id,
                catalog=catalog,
                mods_dir=args.mods_dir,
                game_dir=game_dir,
                with_deps=args.with_deps,
                replace_conflicts=args.replace_conflicts,
                dry_run=args.dry_run,
                local_source=args.local_source,
            )
            return 0
        if args.cmd == "uninstall":
            uninstall_mod(
                args.mod_id,
                catalog=catalog,
                mods_dir=args.mods_dir,
                game_dir=game_dir,
                force=args.force,
                purge_config=args.purge_config,
                dry_run=args.dry_run,
            )
            return 0
        if args.cmd == "list":
            manifests = read_manifests(args.mods_dir)
            installed_ids = effective_installed_ids(args.mods_dir, game_dir)
            if args.as_json:
                rows = []
                for m in catalog["mods"]:
                    mid = m["id"]
                    man = manifests.get(mid)
                    rows.append(
                        {
                            "id": mid,
                            "name": m["name"],
                            "category": m["category"],
                            "status": m.get("status", "untested"),
                            "installed": mid in installed_ids,
                            "version": man.get("version") if man else ("manual" if mid in installed_ids else ""),
                            "dependencies": m.get("dependencies", []),
                            "conflicts": m.get("conflicts", []),
                        }
                    )
                print(json.dumps(rows, indent=2))
            else:
                for m in catalog["mods"]:
                    mid = m["id"]
                    man = manifests.get(mid)
                    status = m.get("status", "untested")
                    state = (
                        f"installed ({man['version']})"
                        if man
                        else ("installed (manual)" if mid in installed_ids else "available")
                    )
                    print(f"{mid:<26} {m['category']:<12} {status:<10} {state:<22} {m['name']}")
            return 0
    except ModError as exc:
        print(f"[mods] ERROR: {exc}", file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
