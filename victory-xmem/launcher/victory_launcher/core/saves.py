"""Pure-Python game save inspector, atomic backups, profiles, cross-emulator import, and sync checks.

Zero GTK dependencies so every operation can be unit-tested thoroughly. Mirrors
`crates/victory-hle/src/modules/xgamesave.rs` for read-only slot inspection and
uses same-volume staging + atomic directory swaps with automatic rollback so
active saves are never left half-written.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import stat
import struct
import tarfile
import tempfile
import time
import zipfile
from dataclasses import dataclass
from pathlib import Path

from victory_launcher.core.run_conf import RunConfDocument

TITLE_ID = "7952987A"
DEFAULT_PROFILE_ID = "0009000000000001"
DEFAULT_SCID = "00000000-0000-0000-0000-00007952987a"

BACKUP_V1_PREFIX = "saves-backup-v1-"
BACKUP_LEGACY_PREFIX = "saves-backup-"
BACKUP_RECORD_NAME = "backup.json"
PROFILES_DIR_NAME = "saves-profiles"
PROFILES_INDEX_NAME = "profiles.json"

RETENTION_KEEP = 10
RETENTION_MIN_AGE_SECS = 24 * 60 * 60

_MANIFEST_FILENAME = "manifest"
_READABLE_MAX = 100
_STORY_SLOT_RE = re.compile(r"^SARC(\d+)$", re.IGNORECASE)
_VERSION_RE = re.compile(r"^v([1-9]\d*)$")
_VERSIONED_DIR_RE = re.compile(r"^(.+)~([0-9a-fA-F]{16})$")
_BACKUP_ID_RE = re.compile(r"^saves-backup-(?:v1-)?([0-9]+)$")
_SLUG_CLEAN_RE = re.compile(r"[^a-z0-9]+")


# ---------------------------------------------------------------------------
# Data models
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class SaveSlot:
    """One readable (or corrupt) story save slot container."""

    profile_id: str
    scid: str
    container_name: str
    slot_number: int | None
    display_name: str
    mtime: float
    size_bytes: int
    version: int | None
    integrity: str  # "ok", "fallback", "corrupt"
    is_legacy: bool
    rel_dir: str  # relative path inside saves/ (e.g. "0009.../0000.../SARC0000~...")

    @property
    def slot_key(self) -> tuple[str, str, str]:
        return (self.profile_id, self.scid, self.container_name)

    @property
    def friendly_slot_label(self) -> str:
        if self.slot_number == 0:
            return "Autosave (Slot 0)"
        if self.slot_number is not None:
            return f"Slot {self.slot_number}"
        return self.container_name


@dataclass(frozen=True)
class SavesInventory:
    """Read-only snapshot of a `saves/` tree."""

    saves_dir: Path
    exists: bool
    slots: tuple[SaveSlot, ...]
    other_containers: tuple[str, ...]
    corrupt_containers: tuple[str, ...]
    total_bytes: int
    newest_mtime: float

    @property
    def readable_slot_count(self) -> int:
        return sum(1 for s in self.slots if s.integrity != "corrupt")


@dataclass(frozen=True)
class SaveBackupInfo:
    """Metadata for one managed, legacy, or tar.gz save backup."""

    backup_id: str
    path: Path
    kind: str  # "managed_v1", "legacy_dir", "tar_gz"
    created_ts: float
    slots: int
    reason: str
    note: str = ""
    source_commit: str = ""
    size_bytes: int = 0


@dataclass(frozen=True)
class BackupResult:
    ok: bool
    message: str
    backup: SaveBackupInfo | None = None
    skipped: bool = False


@dataclass(frozen=True)
class RestoreResult:
    ok: bool
    message: str
    undo_backup_id: str = ""


@dataclass(frozen=True)
class SaveProfile:
    slug: str
    name: str
    is_active: bool
    slot_count: int
    newest_mtime: float
    size_bytes: int
    created_ts: float = 0.0


@dataclass(frozen=True)
class SaveProfilesState:
    active_slug: str
    profiles: tuple[SaveProfile, ...]


@dataclass(frozen=True)
class SaveProfileOpResult:
    ok: bool
    message: str
    active_slug: str = ""
    backup_id: str = ""


@dataclass(frozen=True)
class ExternalSaveSource:
    label: str
    source_path: Path
    saves_root: Path
    slot_count: int
    newest_mtime: float
    latest_label: str = ""


@dataclass(frozen=True)
class ImportPreview:
    ok: bool
    error: str
    source_path: Path
    source_label: str
    incoming_slots: tuple[SaveSlot, ...]
    overwrite_slots: tuple[SaveSlot, ...]
    new_slots: tuple[SaveSlot, ...]
    preserved_slots: tuple[SaveSlot, ...]
    other_containers: tuple[str, ...]
    validation_errors: tuple[str, ...]


@dataclass(frozen=True)
class ImportResult:
    ok: bool
    message: str
    undo_backup_id: str = ""
    imported_slots: int = 0


@dataclass(frozen=True)
class SyncFolderStatus:
    status: str  # "unconfigured", "missing", "in_sync", "sync_newer", "local_newer", "sync_empty", "local_empty", "overlap"
    summary: str
    sync_dir: Path | None = None
    sync_saves_dir: Path | None = None
    local_slots: int = 0
    sync_slots: int = 0
    local_newest: float = 0.0
    sync_newest: float = 0.0


# ---------------------------------------------------------------------------
# Path resolution
# ---------------------------------------------------------------------------


def resolve_data_dir(repo: Path, doc: RunConfDocument | None = None) -> Path:
    """Resolve `DATA_DIR` from `run.conf` (matching `tools/backup-saves.sh`) or `<repo>/local/data`."""
    raw = ""
    if doc is not None:
        val, _src = doc.effective_value("DATA_DIR")
        raw = (val or "").strip()
    if raw:
        candidate = Path(raw).expanduser()
        if not candidate.is_absolute():
            candidate = repo / candidate
        return candidate.resolve()
    return (repo / "local" / "data").resolve()


def resolve_title_dir(repo: Path, doc: RunConfDocument | None = None) -> Path:
    """Return `<data_dir>/7952987A`."""
    return resolve_data_dir(repo, doc) / TITLE_ID


def resolve_saves_dir(repo: Path, doc: RunConfDocument | None = None) -> Path:
    """Return `<data_dir>/7952987A/saves`."""
    return resolve_title_dir(repo, doc) / "saves"


# ---------------------------------------------------------------------------
# Exact XGameSave container & manifest parser (read-only)
# ---------------------------------------------------------------------------


def fnv1a_64(data: bytes) -> int:
    """64-bit FNV-1a hash matching `xgamesave::container_dir`."""
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def encode_container_filename(name: str) -> str:
    """Encode container name per `xgamesave::file_name` (safe ASCII + `%XX`)."""
    out: list[str] = []
    for b in name.encode("utf-8"):
        if (
            (0x41 <= b <= 0x5A)
            or (0x61 <= b <= 0x7A)
            or (0x30 <= b <= 0x39)
            or b in (0x2D, 0x5F)
        ):
            out.append(chr(b))
        else:
            out.append(f"%{b:02X}")
    return "".join(out)


def decode_legacy_name(filename: str) -> str | None:
    """Decode a legacy percent-encoded container directory name (`None` on invalid)."""
    if "." in filename or not filename:
        return None
    raw = bytearray()
    i = 0
    n = len(filename)
    while i < n:
        ch = filename[i]
        if ch == "%":
            if i + 2 >= n:
                return None
            try:
                raw.append(int(filename[i + 1 : i + 3], 16))
            except ValueError:
                return None
            i += 3
        else:
            raw.extend(ch.encode("utf-8"))
            i += 1
    try:
        return raw.decode("utf-8")
    except UnicodeDecodeError:
        return None


def canonical_container_dirname(name: str) -> str:
    """Return `<safe_prefix>~<fnv1a64_16hex>` matching `xgamesave::container_dir`."""
    digest = fnv1a_64(name.encode("utf-8"))
    readable = encode_container_filename(name)[:_READABLE_MAX]
    return f"{readable}~{digest:016x}"


def parse_version_number(name: str) -> int | None:
    """Return `N` for exact `v<N>` folder names (`v1`, `v2`, ...); else `None`."""
    m = _VERSION_RE.match(name)
    if not m:
        return None
    return int(m.group(1))


def encode_manifest_bytes(name: str, display: str, blobs: tuple[str, ...] | list[str]) -> bytes:
    """Encode a binary XGameSave manifest (primarily useful in tests)."""
    chunks: list[bytes] = []
    for text in (name, display, *blobs):
        encoded = text.encode("utf-8")
        chunks.append(struct.pack("<I", len(encoded)))
        chunks.append(encoded)
    return b"".join(chunks)


def parse_manifest_bytes(data: bytes) -> tuple[str, str, tuple[str, ...]] | None:
    """Parse XGameSave binary `manifest` (`u32 LE` length-prefixed UTF-8 strings)."""
    items: list[str] = []
    offset = 0
    total = len(data)
    while offset < total:
        if offset + 4 > total:
            return None
        (slen,) = struct.unpack_from("<I", data, offset)
        offset += 4
        if offset + slen > total:
            return None
        try:
            items.append(data[offset : offset + slen].decode("utf-8"))
        except UnicodeDecodeError:
            return None
        offset += slen
    if len(items) < 2:
        return None
    return items[0], items[1], tuple(items[2:])


def _is_plain_dir(path: Path) -> bool:
    try:
        st = os.lstat(path)
        return stat.S_ISDIR(st.st_mode)
    except OSError:
        return False


def _is_plain_file(path: Path) -> bool:
    try:
        st = os.lstat(path)
        return stat.S_ISREG(st.st_mode)
    except OSError:
        return False


def _dir_size_bytes(root: Path) -> int:
    total = 0
    stack = [root]
    while stack:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    try:
                        st = entry.stat(follow_symlinks=False)
                    except OSError:
                        continue
                    if stat.S_ISDIR(st.st_mode):
                        stack.append(Path(entry.path))
                    elif stat.S_ISREG(st.st_mode):
                        total += st.st_size
        except OSError:
            continue
    return total


def _inspect_version_dir(version_dir: Path) -> tuple[str, str, tuple[str, ...], int, float] | None:
    """Read one `v<N>` folder; return `(name, display, blobs, total_bytes, mtime)` if complete."""
    manifest_path = version_dir / _MANIFEST_FILENAME
    if not _is_plain_file(manifest_path):
        return None
    try:
        manifest_bytes = manifest_path.read_bytes()
        manifest_mtime = manifest_path.stat().st_mtime
    except OSError:
        return None
    parsed = parse_manifest_bytes(manifest_bytes)
    if parsed is None:
        return None
    cname, display, blobs = parsed
    total_bytes = len(manifest_bytes)
    newest_mtime = manifest_mtime
    for idx in range(len(blobs)):
        blob_path = version_dir / str(idx)
        if not _is_plain_file(blob_path):
            return None
        try:
            st = blob_path.stat()
            with blob_path.open("rb") as fh:
                fh.read(1)
        except OSError:
            return None
        total_bytes += st.st_size
        newest_mtime = max(newest_mtime, st.st_mtime)
    return cname, display, blobs, total_bytes, newest_mtime


def _sniff_story_header_label(blob0: Path) -> str:
    """Best-effort read-only display label extraction from blob 0 if manifest display is blank."""
    try:
        head = blob0.read_bytes()[:512]
    except OSError:
        return ""
    if not head:
        return ""
    # Some Rockstar RAGE/PSIN save headers store a UTF-16LE title string near the header.
    best = ""
    try:
        text16 = head.decode("utf-16-le", errors="ignore")
        for seg in re.findall(r"[A-Za-z][A-Za-z0-9 ':\-]{5,48}", text16):
            cleaned = " ".join(seg.split())
            if len(cleaned) > len(best) and any(ch.islower() for ch in cleaned):
                best = cleaned
    except Exception:  # noqa: BLE001
        best = ""
    return best


def _inspect_versioned_container(
    container_dir: Path,
) -> tuple[str, str, int | None, int, float, str, bool]:
    """Inspect a `<name>~<hash>` container.

    Returns `(container_name, display_name, version_num, size_bytes, mtime, integrity, has_blobs)`.
    """
    versions: list[tuple[int, Path]] = []
    try:
        for entry in container_dir.iterdir():
            if not _is_plain_dir(entry):
                continue
            ver = parse_version_number(entry.name)
            if ver is not None:
                versions.append((ver, entry))
    except OSError:
        return container_dir.name, "", None, 0, 0.0, "corrupt", False

    if not versions:
        # Uncommitted / empty directory (e.g. only `.new` staged)
        prefix = container_dir.name.rsplit("~", 1)[0]
        return decode_legacy_name(prefix) or prefix, "", None, 0, 0.0, "empty", False

    versions.sort(key=lambda pair: pair[0], reverse=True)
    for idx, (ver_num, ver_dir) in enumerate(versions):
        loaded = _inspect_version_dir(ver_dir)
        if loaded is not None:
            cname, display, blobs, size_bytes, mtime = loaded
            # Verify directory name matches canonical hash for the manifest's container name.
            if canonical_container_dirname(cname).lower() != container_dir.name.lower():
                continue
            label = display.strip()
            if not label and blobs:
                label = _sniff_story_header_label(ver_dir / "0")
            integrity = "ok" if idx == 0 else "fallback"
            has_blob0 = bool(blobs) and _is_plain_file(ver_dir / "0") and (ver_dir / "0").stat().st_size > 0
            return cname, label, ver_num, size_bytes, mtime, integrity, has_blob0

    prefix = container_dir.name.rsplit("~", 1)[0]
    return decode_legacy_name(prefix) or prefix, "", versions[0][0], 0, 0.0, "corrupt", False


def _inspect_legacy_container(container_dir: Path) -> tuple[str, str, int, float, bool] | None:
    """Inspect a pre-versioning container folder (`SARC0000/`, `Player/`)."""
    decoded = decode_legacy_name(container_dir.name)
    if not decoded:
        return None
    display = ""
    disp_file = container_dir / ".display"
    if _is_plain_file(disp_file):
        try:
            display = disp_file.read_text(encoding="utf-8", errors="replace").strip()
        except OSError:
            display = ""
    total_bytes = 0
    newest_mtime = 0.0
    non_empty_blobs = 0
    try:
        for entry in container_dir.iterdir():
            if entry.name.startswith("."):
                continue
            if not _is_plain_file(entry):
                continue
            st = entry.stat()
            total_bytes += st.st_size
            newest_mtime = max(newest_mtime, st.st_mtime)
            if st.st_size > 0:
                non_empty_blobs += 1
    except OSError:
        return None
    return decoded, display, total_bytes, newest_mtime, non_empty_blobs > 0


def _parse_slot_number(container_name: str) -> int | None:
    m = _STORY_SLOT_RE.match(container_name.strip())
    return int(m.group(1)) if m else None


def inspect_saves(saves_dir: Path) -> SavesInventory:
    """Read-only inspection of a `saves/` tree. Never mutates or prunes any file."""
    if not _is_plain_dir(saves_dir):
        return SavesInventory(
            saves_dir=saves_dir,
            exists=False,
            slots=(),
            other_containers=(),
            corrupt_containers=(),
            total_bytes=0,
            newest_mtime=0.0,
        )

    slots: list[SaveSlot] = []
    other_containers: list[str] = []
    corrupt_containers: list[str] = []
    total_bytes = 0
    newest_mtime = 0.0

    try:
        profiles = sorted(saves_dir.iterdir(), key=lambda p: p.name)
    except OSError:
        profiles = []

    for prof_dir in profiles:
        if not _is_plain_dir(prof_dir):
            continue
        try:
            scids = sorted(prof_dir.iterdir(), key=lambda p: p.name)
        except OSError:
            continue
        for scid_dir in scids:
            if not _is_plain_dir(scid_dir):
                continue
            try:
                children = sorted(scid_dir.iterdir(), key=lambda p: p.name)
            except OSError:
                continue

            # Track container names owned by a committed/torn versioned dir so legacy dirs don't duplicate them.
            versioned_names_present: set[str] = set()
            versioned_entries: list[Path] = []
            legacy_entries: list[Path] = []
            for entry in children:
                if not _is_plain_dir(entry):
                    continue
                if _VERSIONED_DIR_RE.match(entry.name):
                    versioned_entries.append(entry)
                elif "." not in entry.name:
                    legacy_entries.append(entry)

            for cdir in versioned_entries:
                cname, display, ver, sz, mtime, integrity, has_blob0 = _inspect_versioned_container(cdir)
                if integrity == "empty":
                    continue
                versioned_names_present.add(cname.lower())
                total_bytes += sz
                if integrity == "corrupt":
                    corrupt_containers.append(cname)
                if cname.upper().startswith("SARC"):
                    if integrity == "corrupt" or has_blob0:
                        newest_mtime = max(newest_mtime, mtime)
                        slots.append(
                            SaveSlot(
                                profile_id=prof_dir.name,
                                scid=scid_dir.name,
                                container_name=cname,
                                slot_number=_parse_slot_number(cname),
                                display_name=display,
                                mtime=mtime,
                                size_bytes=sz,
                                version=ver,
                                integrity=integrity,
                                is_legacy=False,
                                rel_dir=f"{prof_dir.name}/{scid_dir.name}/{cdir.name}",
                            )
                        )
                elif integrity != "corrupt":
                    other_containers.append(cname)

            for cdir in legacy_entries:
                legacy = _inspect_legacy_container(cdir)
                if legacy is None:
                    continue
                cname, display, sz, mtime, has_data = legacy
                if cname.lower() in versioned_names_present:
                    continue
                total_bytes += sz
                if cname.upper().startswith("SARC"):
                    if has_data:
                        newest_mtime = max(newest_mtime, mtime)
                        slots.append(
                            SaveSlot(
                                profile_id=prof_dir.name,
                                scid=scid_dir.name,
                                container_name=cname,
                                slot_number=_parse_slot_number(cname),
                                display_name=display,
                                mtime=mtime,
                                size_bytes=sz,
                                version=None,
                                integrity="ok",
                                is_legacy=True,
                                rel_dir=f"{prof_dir.name}/{scid_dir.name}/{cdir.name}",
                            )
                        )
                elif has_data:
                    other_containers.append(cname)

    slots.sort(key=lambda s: (s.slot_number is None, s.slot_number if s.slot_number is not None else 9999, -s.mtime, s.container_name))
    other_containers.sort()
    corrupt_containers = sorted(set(corrupt_containers))
    return SavesInventory(
        saves_dir=saves_dir,
        exists=True,
        slots=tuple(slots),
        other_containers=tuple(other_containers),
        corrupt_containers=tuple(corrupt_containers),
        total_bytes=total_bytes,
        newest_mtime=newest_mtime,
    )


def validate_staged_saves(saves_dir: Path) -> list[str]:
    """Validate every container in a staged `saves/` tree; return unusable container names."""
    inv = inspect_saves(saves_dir)
    errors = list(inv.corrupt_containers)
    if not _is_plain_dir(saves_dir):
        return ["saves directory missing"]
    # Also reject regular files occupying canonical versioned or legacy save container paths.
    try:
        for prof in saves_dir.iterdir():
            if not _is_plain_dir(prof):
                continue
            for scid in prof.iterdir():
                if not _is_plain_dir(scid):
                    continue
                for entry in scid.iterdir():
                    if _is_plain_file(entry):
                        m = _VERSIONED_DIR_RE.match(entry.name)
                        if m or entry.name.upper().startswith("SARC") or entry.name == "Player":
                            errors.append(entry.name)
    except OSError as exc:
        errors.append(str(exc))
    return sorted(set(errors))


# ---------------------------------------------------------------------------
# Safe filesystem helpers (plain copies, containment guards, atomic swaps)
# ---------------------------------------------------------------------------


def _paths_overlap(a: Path, b: Path) -> bool:
    """Return True if `a` and `b` are the same path or one contains the other."""
    try:
        ra = a.resolve()
        rb = b.resolve()
    except OSError:
        ra = a
        rb = b
    if ra == rb:
        return True
    try:
        ra.relative_to(rb)
        return True
    except ValueError:
        pass
    try:
        rb.relative_to(ra)
        return True
    except ValueError:
        pass
    if ra.exists() and rb.exists():
        try:
            if os.path.samefile(ra, rb):
                return True
        except OSError:
            pass
    return False


def _copy_tree_plain(src: Path, dst: Path, *, forbidden_names: set[str] | None = None) -> int:
    """Copy a directory tree strictly using regular files/dirs (no symlinks, writable outputs, preserved mtimes)."""
    skip = forbidden_names or set()
    copied = 0
    stack: list[tuple[Path, Path]] = [(src, dst)]
    while stack:
        cur_src, cur_dst = stack.pop()
        cur_dst.mkdir(parents=False, exist_ok=False)
        for entry in os.scandir(cur_src):
            st = entry.stat(follow_symlinks=False)
            if stat.S_ISLNK(st.st_mode) or not (stat.S_ISDIR(st.st_mode) or stat.S_ISREG(st.st_mode)):
                raise ValueError(
                    f"Refused symlink or special file inside saves tree: {entry.path}"
                )
            if stat.S_ISDIR(st.st_mode):
                if entry.name in skip:
                    raise ValueError("Source folder overlaps destination staging folder.")
                stack.append((Path(entry.path), cur_dst / entry.name))
            else:
                target = cur_dst / entry.name
                with open(entry.path, "rb") as fin, open(target, "wb") as fout:
                    shutil.copyfileobj(fin, fout, length=256 * 1024)
                written = target.stat().st_size
                if written != st.st_size:
                    raise OSError(f"Save file changed while copying: {entry.path}")
                os.chmod(target, 0o644)
                os.utime(target, (st.st_atime, st.st_mtime))
                copied += 1
    return copied


def _safe_atomic_swap(
    staged_saves: Path,
    title_dir: Path,
    *,
    backup_reason: str,
    backup_note: str = "",
    source_commit: str = "",
) -> tuple[bool, str, str]:
    """Atomically swap `staged_saves` into `title_dir/saves`, moving any active saves into a backup.

    If placing `staged_saves` fails after displacing the active `saves/`, rolls
    the backup back to `title_dir/saves` automatically.
    Returns `(ok, error_message, backup_id)`.
    """
    active = title_dir / "saves"
    displaced_backup_id = ""
    displaced_saves_path: Path | None = None
    displaced_root: Path | None = None

    if active.exists():
        if not _is_plain_dir(active):
            return False, f"Active saves path is not a regular directory: {active}", ""
        inv = inspect_saves(active)
        created_ns = _next_backup_timestamp_ns(title_dir)
        displaced_backup_id = f"{BACKUP_V1_PREFIX}{created_ns}"
        displaced_root = title_dir / displaced_backup_id
        stage_bak = Path(tempfile.mkdtemp(prefix=".saves-bak-meta-", dir=title_dir))
        try:
            record = {
                "id": displaced_backup_id,
                "reason": backup_reason,
                "note": backup_note,
                "slots": inv.readable_slot_count,
                "created": created_ns // 1_000_000_000,
                "source_commit": source_commit,
            }
            (stage_bak / BACKUP_RECORD_NAME).write_text(
                json.dumps(record, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            os.replace(stage_bak, displaced_root)
        except OSError as exc:
            shutil.rmtree(stage_bak, ignore_errors=True)
            return False, f"Could not prepare safety backup before swap: {exc}", ""

        displaced_saves_path = displaced_root / "saves"
        try:
            os.replace(active, displaced_saves_path)
        except OSError as exc:
            # No saves were displaced — discard empty backup container cleanly.
            shutil.rmtree(displaced_root, ignore_errors=True)
            return False, f"Could not move active saves into safety backup: {exc}", ""

    try:
        os.replace(staged_saves, active)
    except OSError as swap_exc:
        if displaced_saves_path is not None and displaced_saves_path.exists():
            try:
                os.replace(displaced_saves_path, active)
                if displaced_root is not None:
                    shutil.rmtree(displaced_root, ignore_errors=True)
                return False, f"Could not install replacement saves (original saves rolled back): {swap_exc}", ""
            except OSError as rb_exc:
                return (
                    False,
                    f"Swap failed ({swap_exc}) and rollback failed ({rb_exc}). "
                    f"Your previous saves are preserved safely at {displaced_saves_path}.",
                    displaced_backup_id,
                )
        return False, f"Could not install replacement saves: {swap_exc}", ""

    if displaced_backup_id:
        try:
            prune_backups(title_dir, protected_id=displaced_backup_id)
        except OSError:
            pass
    return True, "", displaced_backup_id


# ---------------------------------------------------------------------------
# Managed backups, listing, retention & restore
# ---------------------------------------------------------------------------


def _parse_backup_timestamp_ns(backup_id: str) -> int | None:
    m = _BACKUP_ID_RE.match(backup_id)
    if not m:
        return None
    val = int(m.group(1))
    return val if str(val) == m.group(1) else None


def _next_backup_timestamp_ns(title_dir: Path) -> int:
    ns = time.time_ns()
    while (title_dir / f"{BACKUP_V1_PREFIX}{ns}").exists():
        ns += 1
    return ns


def _lookup_dir_backup(title_dir: Path, backup_id: str) -> SaveBackupInfo | None:
    ns = _parse_backup_timestamp_ns(backup_id)
    if ns is None:
        return None
    root = title_dir / backup_id
    if not _is_plain_dir(root):
        return None
    if backup_id.startswith(BACKUP_V1_PREFIX):
        saves_path = root / "saves"
        rec_path = root / BACKUP_RECORD_NAME
        if not (_is_plain_dir(saves_path) and _is_plain_file(rec_path)):
            return None
        try:
            data = json.loads(rec_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return None
        if not isinstance(data, dict) or data.get("id") != backup_id:
            return None
        slots = int(data.get("slots", 0)) if isinstance(data.get("slots"), int) else 0
        created = float(data.get("created", ns / 1e9))
        return SaveBackupInfo(
            backup_id=backup_id,
            path=saves_path,
            kind="managed_v1",
            created_ts=created,
            slots=slots,
            reason=str(data.get("reason") or "Backup"),
            note=str(data.get("note") or ""),
            source_commit=str(data.get("source_commit") or ""),
            size_bytes=_dir_size_bytes(saves_path),
        )
    # Legacy directory layout: saves-backup-<ns>/ contains the tree directly
    inv = inspect_saves(root)
    return SaveBackupInfo(
        backup_id=backup_id,
        path=root,
        kind="legacy_dir",
        created_ts=ns / 1e9,
        slots=inv.readable_slot_count,
        reason="Legacy backup",
        size_bytes=inv.total_bytes,
    )


def list_backups(title_dir: Path, *, repo: Path | None = None) -> list[SaveBackupInfo]:
    """List all valid managed, legacy, and `tools/backup-saves.sh` backups (newest first)."""
    found: list[SaveBackupInfo] = []
    if _is_plain_dir(title_dir):
        try:
            for entry in title_dir.iterdir():
                if not _is_plain_dir(entry):
                    continue
                info = _lookup_dir_backup(title_dir, entry.name)
                if info is not None:
                    found.append(info)
        except OSError:
            pass

    if repo is not None:
        tar_dir = repo / "saves-backup"
        if _is_plain_dir(tar_dir):
            try:
                for entry in tar_dir.iterdir():
                    if not _is_plain_file(entry):
                        continue
                    if not (entry.name.startswith("victory-saves-") and entry.name.endswith(".tar.gz")):
                        continue
                    st = entry.stat()
                    found.append(
                        SaveBackupInfo(
                            backup_id=entry.name,
                            path=entry,
                            kind="tar_gz",
                            created_ts=st.st_mtime,
                            slots=-1,  # archive slots inspected on restore preview
                            reason="backup-saves.sh archive",
                            size_bytes=st.st_size,
                        )
                    )
            except OSError:
                pass

    found.sort(key=lambda b: b.created_ts, reverse=True)
    return found


def prune_backups(
    title_dir: Path,
    *,
    now_ts: float | None = None,
    protected_id: str = "",
    keep: int = RETENTION_KEEP,
    min_age_secs: int = RETENTION_MIN_AGE_SECS,
) -> list[str]:
    """Apply retention: keep newest `keep` managed v1 backups AND all backups younger than `min_age_secs`.

    Never touches legacy backups, backups with extra user files, damaged records,
    or `protected_id`. Returns removed backup IDs.
    """
    now = time.time() if now_ts is None else now_ts
    managed = [b for b in list_backups(title_dir) if b.kind == "managed_v1"]
    removed: list[str] = []
    for backup in managed[keep:]:
        if backup.backup_id == protected_id:
            continue
        age = now - backup.created_ts
        if age < min_age_secs:
            continue
        root = title_dir / backup.backup_id
        try:
            entries = list(root.iterdir())
        except OSError:
            continue
        # Only prune intact managed backups containing strictly `saves/` and `backup.json`
        names = {e.name for e in entries}
        if names != {"saves", BACKUP_RECORD_NAME}:
            continue
        shutil.rmtree(root, ignore_errors=True)
        if not root.exists():
            removed.append(backup.backup_id)
    return removed


def create_backup(
    title_dir: Path,
    *,
    reason: str = "Manual backup",
    note: str = "",
    source_commit: str = "",
    require_existing: bool = True,
    prune: bool = True,
) -> BackupResult:
    """Create a complete, atomic managed backup of `<title_dir>/saves`."""
    active = title_dir / "saves"
    if not active.exists():
        if require_existing:
            return BackupResult(ok=False, message=f"No saves folder found at {active}.")
        return BackupResult(ok=True, message="No active saves yet — skipped backup.", skipped=True)
    if not _is_plain_dir(active):
        return BackupResult(ok=False, message=f"Active saves path is not a regular directory: {active}")

    inv = inspect_saves(active)
    title_dir.mkdir(parents=True, exist_ok=True)
    created_ns = _next_backup_timestamp_ns(title_dir)
    backup_id = f"{BACKUP_V1_PREFIX}{created_ns}"
    dest_root = title_dir / backup_id
    stage_dir = Path(tempfile.mkdtemp(prefix=".saves-backup-stage-", dir=title_dir))
    try:
        _copy_tree_plain(active, stage_dir / "saves", forbidden_names={stage_dir.name})
        record = {
            "id": backup_id,
            "reason": reason.strip() or "Manual backup",
            "note": note.strip(),
            "slots": inv.readable_slot_count,
            "created": created_ns // 1_000_000_000,
            "source_commit": source_commit.strip(),
        }
        (stage_dir / BACKUP_RECORD_NAME).write_text(
            json.dumps(record, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        os.replace(stage_dir, dest_root)
    except (OSError, ValueError) as exc:
        shutil.rmtree(stage_dir, ignore_errors=True)
        return BackupResult(ok=False, message=f"Save backup failed: {exc}")

    if prune:
        try:
            prune_backups(title_dir, protected_id=backup_id)
        except OSError:
            pass

    info = _lookup_dir_backup(title_dir, backup_id)
    label = f"{reason} ({note})" if note.strip() else reason
    return BackupResult(
        ok=True,
        message=f"Saved backup ({inv.readable_slot_count} story slot(s)) — {label}.",
        backup=info,
    )


def delete_backup(title_dir: Path, backup_id: str) -> tuple[bool, str]:
    """Safely delete one managed v1 backup directory."""
    if not backup_id.startswith(BACKUP_V1_PREFIX) or _parse_backup_timestamp_ns(backup_id) is None:
        return False, "Only managed v1 backups can be deleted from the launcher."
    info = _lookup_dir_backup(title_dir, backup_id)
    if info is None:
        return False, f"Backup not found: {backup_id}"
    root = title_dir / backup_id
    try:
        shutil.rmtree(root)
    except OSError as exc:
        return False, f"Could not delete backup: {exc}"
    return True, f"Deleted backup ({info.reason})."


def _extract_archive_saves(archive_path: Path, extract_root: Path) -> Path:
    """Safely extract a `.tar.gz` or `.zip` save archive and return its `saves/` directory."""
    name_low = archive_path.name.lower()
    if name_low.endswith((".tar.gz", ".tgz", ".tar")):
        with tarfile.open(archive_path, "r:*") as tf:
            for member in tf.getmembers():
                if member.issym() or member.islnk() or member.isdev():
                    raise ValueError(f"Archive contains unsupported link/device entry: {member.name}")
                target = (extract_root / member.name).resolve()
                try:
                    target.relative_to(extract_root.resolve())
                except ValueError as exc:
                    raise ValueError(f"Archive entry escapes extraction folder: {member.name}") from exc
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                elif member.isfile():
                    target.parent.mkdir(parents=True, exist_ok=True)
                    src_fh = tf.extractfile(member)
                    if src_fh is not None:
                        with src_fh, target.open("wb") as out_fh:
                            shutil.copyfileobj(src_fh, out_fh, length=256 * 1024)
                        os.chmod(target, 0o644)
                        if member.mtime:
                            os.utime(target, (member.mtime, member.mtime))
    elif name_low.endswith(".zip"):
        with zipfile.ZipFile(archive_path, "r") as zf:
            for info in zf.infolist():
                # Reject Unix symlinks in zip external_attr
                mode = (info.external_attr >> 16) & 0xFFFF
                if stat.S_ISLNK(mode):
                    raise ValueError(f"Zip archive contains symlink: {info.filename}")
                target = (extract_root / info.filename).resolve()
                try:
                    target.relative_to(extract_root.resolve())
                except ValueError as exc:
                    raise ValueError(f"Zip entry escapes extraction folder: {info.filename}") from exc
                if info.is_dir():
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with zf.open(info, "r") as src_fh, target.open("wb") as out_fh:
                        shutil.copyfileobj(src_fh, out_fh, length=256 * 1024)
                    os.chmod(target, 0o644)
    else:
        raise ValueError(f"Unsupported archive format: {archive_path.name}")

    located, err = locate_saves_dir(extract_root)
    if located is None:
        raise ValueError(err or f"Archive {archive_path.name} does not contain a saves/ folder.")
    return located


def restore_backup(
    title_dir: Path,
    backup_id: str,
    *,
    archive_path: Path | None = None,
) -> RestoreResult:
    """Atomically restore a managed, legacy, or `.tar.gz` backup with automatic safety snapshot & rollback."""
    title_dir.mkdir(parents=True, exist_ok=True)
    stage_parent = Path(tempfile.mkdtemp(prefix=".saves-restore-stage-", dir=title_dir))
    try:
        staged_saves = stage_parent / "saves"
        expected_slots: int | None = None
        if archive_path is not None:
            if not _is_plain_file(archive_path):
                return RestoreResult(ok=False, message=f"Backup archive not found: {archive_path}")
            extract_dir = stage_parent / "extract"
            extract_dir.mkdir()
            src_saves = _extract_archive_saves(archive_path, extract_dir)
            _copy_tree_plain(src_saves, staged_saves, forbidden_names={stage_parent.name})
        else:
            info = _lookup_dir_backup(title_dir, backup_id)
            if info is None:
                return RestoreResult(ok=False, message=f"Backup not found or invalid: {backup_id}")
            expected_slots = info.slots
            _copy_tree_plain(info.path, staged_saves, forbidden_names={stage_parent.name})

        bad = validate_staged_saves(staged_saves)
        if bad:
            return RestoreResult(
                ok=False,
                message=f"Refused restore — backup contains damaged container(s): {', '.join(bad)}.",
            )
        staged_inv = inspect_saves(staged_saves)
        if expected_slots is not None and staged_inv.readable_slot_count != expected_slots:
            return RestoreResult(
                ok=False,
                message=(
                    f"Backup verification failed: expected {expected_slots} story slot(s), "
                    f"found {staged_inv.readable_slot_count}."
                ),
            )

        ok, err, undo_id = _safe_atomic_swap(
            staged_saves,
            title_dir,
            backup_reason="Before restore",
        )
        if not ok:
            return RestoreResult(ok=False, message=err, undo_backup_id=undo_id)
        return RestoreResult(
            ok=True,
            message=f"Restored {staged_inv.readable_slot_count} story slot(s). Previous saves backed up automatically.",
            undo_backup_id=undo_id,
        )
    except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile) as exc:
        return RestoreResult(ok=False, message=f"Restore failed: {exc}")
    finally:
        shutil.rmtree(stage_parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# Named Save Profiles (<title_dir>/saves-profiles/)
# ---------------------------------------------------------------------------


def _slugify_profile_name(name: str) -> str:
    slug = _SLUG_CLEAN_RE.sub("-", name.strip().lower()).strip("-")
    return slug[:40] or "profile"


def _load_profiles_index(title_dir: Path) -> tuple[str, dict[str, dict[str, object]]]:
    idx_path = title_dir / PROFILES_DIR_NAME / PROFILES_INDEX_NAME
    if _is_plain_file(idx_path):
        try:
            raw = json.loads(idx_path.read_text(encoding="utf-8"))
            if isinstance(raw, dict):
                active = str(raw.get("active_slug") or "default")
                profs = raw.get("profiles")
                if isinstance(profs, dict) and profs:
                    clean = {
                        str(k): dict(v)
                        for k, v in profs.items()
                        if isinstance(v, dict) and str(k)
                    }
                    if active not in clean:
                        active = next(iter(clean))
                    return active, clean
        except (OSError, json.JSONDecodeError):
            pass
    return "default", {"default": {"name": "Main Story", "created": time.time()}}


def _save_profiles_index(
    title_dir: Path,
    active_slug: str,
    profiles: dict[str, dict[str, object]],
) -> None:
    pdir = title_dir / PROFILES_DIR_NAME
    pdir.mkdir(parents=True, exist_ok=True)
    idx_path = pdir / PROFILES_INDEX_NAME
    tmp = idx_path.with_suffix(".json.tmp")
    tmp.write_text(
        json.dumps({"active_slug": active_slug, "profiles": profiles}, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    os.replace(tmp, idx_path)


def list_save_profiles(title_dir: Path) -> SaveProfilesState:
    """List named save profiles, inspecting active saves and stored profile trees."""
    active_slug, raw_profiles = _load_profiles_index(title_dir)
    active_saves = title_dir / "saves"
    pdir = title_dir / PROFILES_DIR_NAME
    out: list[SaveProfile] = []
    for slug, meta in raw_profiles.items():
        name = str(meta.get("name") or slug)
        created = float(meta.get("created") or 0.0)
        is_active = slug == active_slug
        tree = active_saves if is_active else (pdir / slug / "saves")
        inv = inspect_saves(tree)
        out.append(
            SaveProfile(
                slug=slug,
                name=name,
                is_active=is_active,
                slot_count=inv.readable_slot_count,
                newest_mtime=inv.newest_mtime,
                size_bytes=inv.total_bytes,
                created_ts=created,
            )
        )
    out.sort(key=lambda p: (not p.is_active, p.name.lower()))
    return SaveProfilesState(active_slug=active_slug, profiles=tuple(out))


def create_save_profile(
    title_dir: Path,
    name: str,
    *,
    clone_current: bool = False,
) -> SaveProfileOpResult:
    """Create a new named save profile (blank or cloned from current active saves)."""
    cleaned_name = name.strip()
    if not cleaned_name:
        return SaveProfileOpResult(ok=False, message="Enter a profile name first.")
    title_dir.mkdir(parents=True, exist_ok=True)
    active_slug, profiles = _load_profiles_index(title_dir)
    base_slug = _slugify_profile_name(cleaned_name)
    slug = base_slug
    suffix = 2
    while slug in profiles:
        slug = f"{base_slug}-{suffix}"
        suffix += 1

    prof_dir = title_dir / PROFILES_DIR_NAME / slug
    prof_saves = prof_dir / "saves"
    try:
        prof_dir.mkdir(parents=True, exist_ok=True)
        active_saves = title_dir / "saves"
        if clone_current and _is_plain_dir(active_saves):
            _copy_tree_plain(active_saves, prof_saves)
        else:
            prof_saves.mkdir(parents=True, exist_ok=True)
        profiles[slug] = {"name": cleaned_name, "created": time.time()}
        _save_profiles_index(title_dir, active_slug, profiles)
    except (OSError, ValueError) as exc:
        shutil.rmtree(prof_dir, ignore_errors=True)
        return SaveProfileOpResult(ok=False, message=f"Could not create profile: {exc}")
    mode_note = "cloned from active saves" if clone_current else "empty"
    return SaveProfileOpResult(
        ok=True,
        message=f"Created save profile “{cleaned_name}” ({mode_note}).",
        active_slug=active_slug,
    )


def switch_save_profile(title_dir: Path, target_slug: str) -> SaveProfileOpResult:
    """Atomically store current active saves into the active profile and activate `target_slug`."""
    active_slug, profiles = _load_profiles_index(title_dir)
    if target_slug not in profiles:
        return SaveProfileOpResult(ok=False, message=f"Unknown save profile: {target_slug}")
    if target_slug == active_slug:
        return SaveProfileOpResult(ok=True, message="That save profile is already active.", active_slug=active_slug)

    target_name = str(profiles[target_slug].get("name") or target_slug)
    active_saves = title_dir / "saves"
    pdir = title_dir / PROFILES_DIR_NAME
    current_store_root = pdir / active_slug
    target_store_saves = pdir / target_slug / "saves"

    # 1. Stage target profile saves on the same volume & validate before touching anything.
    stage_parent = Path(tempfile.mkdtemp(prefix=".saves-profile-stage-", dir=title_dir))
    try:
        staged_target = stage_parent / "saves"
        if _is_plain_dir(target_store_saves):
            _copy_tree_plain(target_store_saves, staged_target, forbidden_names={stage_parent.name})
            bad = validate_staged_saves(staged_target)
            if bad:
                return SaveProfileOpResult(
                    ok=False,
                    message=f"Profile “{target_name}” contains damaged containers: {', '.join(bad)}.",
                )
        else:
            staged_target.mkdir(parents=True, exist_ok=True)

        # 2. Persist current active saves cleanly into current profile storage (via staging copy).
        current_store_root.mkdir(parents=True, exist_ok=True)
        store_stage = Path(tempfile.mkdtemp(prefix=".profile-save-", dir=current_store_root))
        try:
            if _is_plain_dir(active_saves):
                _copy_tree_plain(active_saves, store_stage / "saves")
            else:
                (store_stage / "saves").mkdir(parents=True, exist_ok=True)
            old_store = current_store_root / "saves"
            old_store_prev = current_store_root / "saves.prev"
            if old_store_prev.exists():
                shutil.rmtree(old_store_prev, ignore_errors=True)
            if old_store.exists():
                os.replace(old_store, old_store_prev)
            os.replace(store_stage / "saves", old_store)
            if old_store_prev.exists():
                shutil.rmtree(old_store_prev, ignore_errors=True)
        finally:
            shutil.rmtree(store_stage, ignore_errors=True)

        # 3. Atomically swap staged target into `<title_dir>/saves` (creating a safety backup too).
        ok, err, backup_id = _safe_atomic_swap(
            staged_target,
            title_dir,
            backup_reason=f"Before switching profile to {target_name}",
        )
        if not ok:
            return SaveProfileOpResult(ok=False, message=err, active_slug=active_slug, backup_id=backup_id)

        _save_profiles_index(title_dir, target_slug, profiles)
        return SaveProfileOpResult(
            ok=True,
            message=f"Switched active save profile to “{target_name}”.",
            active_slug=target_slug,
            backup_id=backup_id,
        )
    except (OSError, ValueError) as exc:
        return SaveProfileOpResult(ok=False, message=f"Profile switch failed: {exc}", active_slug=active_slug)
    finally:
        shutil.rmtree(stage_parent, ignore_errors=True)


def delete_save_profile(title_dir: Path, slug: str) -> SaveProfileOpResult:
    """Delete an inactive save profile."""
    active_slug, profiles = _load_profiles_index(title_dir)
    if slug not in profiles:
        return SaveProfileOpResult(ok=False, message=f"Profile not found: {slug}", active_slug=active_slug)
    if slug == active_slug:
        return SaveProfileOpResult(
            ok=False,
            message="Cannot delete the active save profile. Switch to another profile first.",
            active_slug=active_slug,
        )
    name = str(profiles[slug].get("name") or slug)
    prof_dir = title_dir / PROFILES_DIR_NAME / slug
    try:
        if prof_dir.exists():
            shutil.rmtree(prof_dir)
        del profiles[slug]
        _save_profiles_index(title_dir, active_slug, profiles)
    except OSError as exc:
        return SaveProfileOpResult(ok=False, message=f"Could not delete profile: {exc}", active_slug=active_slug)
    return SaveProfileOpResult(ok=True, message=f"Deleted save profile “{name}”.", active_slug=active_slug)


# ---------------------------------------------------------------------------
# Cross-emulator Linux save discovery, preview & safe import
# ---------------------------------------------------------------------------


def locate_saves_dir(source_path: Path) -> tuple[Path | None, str]:
    """Resolve a user-picked folder (repo, data dir, title dir, or saves dir) to its `saves/` root."""
    src = source_path.expanduser()
    if not src.exists():
        return None, f"Folder does not exist: {src}"
    if not _is_plain_dir(src):
        return None, f"Expected a regular directory (not a symlink or file): {src}"

    candidates = [
        src / "local" / "data" / TITLE_ID / "saves",
        src / "data" / TITLE_ID / "saves",
        src / TITLE_ID / "saves",
        src / "saves",
        src,
    ]
    for cand in candidates:
        if not _is_plain_dir(cand):
            continue
        inv = inspect_saves(cand)
        if inv.slots or inv.other_containers or inv.corrupt_containers:
            return cand, ""
        # Also accept explicit `saves` directory containing a profile ID folder (e.g. `0009000000000001`)
        if cand.name == "saves" and (cand / DEFAULT_PROFILE_ID).is_dir():
            return cand, ""
    return None, f"No VIctory / Xbox title ({TITLE_ID}) saves found inside {src}."


def discover_external_save_sources(
    current_title_dir: Path,
    *,
    home: Path | None = None,
) -> list[ExternalSaveSource]:
    """Auto-detect Linux save trees from sibling checkouts and other compatible launchers."""
    base = (home or Path.home()).expanduser()
    if home is not None:
        xdg_data = base / ".local" / "share"
    else:
        xdg_data = Path(os.environ.get("XDG_DATA_HOME") or (base / ".local" / "share"))
        if "/.var/app/" in str(xdg_data):
            xdg_data = base / ".local" / "share"

    probe_candidates: list[tuple[str, Path]] = [
        ("VODKA Linux", xdg_data / "vodka" / "data"),
        ("VODKA Linux", xdg_data / "VODKA" / "data"),
        ("VODKA Linux", base / "Games" / "VODKA" / "data"),
        ("AmericasLauncher Linux", xdg_data / "AmericasLauncher" / "data"),
        ("AmericasLauncher Linux", xdg_data / "americaslauncher" / "data"),
        ("PengVIn", xdg_data / "pengvin" / "data"),
        ("PengVIn", base / "Games" / "PengVIn" / "local" / "data"),
        ("PengVIn", base / "stacks" / "PengVIn" / "local" / "data"),
        ("ReVictory", base / "Games" / "ReVictory" / "local" / "data"),
        ("ReVictory", base / "Games" / "ReVIctory" / "local" / "data"),
        ("Larp", base / "Games" / "larp" / "local" / "data"),
        ("Larp", xdg_data / "larp" / "data"),
    ]

    # Also check sibling checkouts in common directories (Games, Git, git, src, stacks)
    for parent_name in ("Games", "Git", "git", "src", "stacks"):
        parent = base / parent_name
        if not parent.is_dir():
            continue
        try:
            for child in sorted(parent.iterdir(), key=lambda p: p.name.lower()):
                if not child.is_dir():
                    continue
                data_dir = child / "local" / "data"
                if (data_dir / TITLE_ID / "saves").is_dir():
                    probe_candidates.append((f"Checkout ({child.name})", data_dir))
        except OSError:
            continue

    found: list[ExternalSaveSource] = []
    seen_roots: set[Path] = set()
    current_saves = current_title_dir / "saves"

    for label, cand in probe_candidates:
        if not cand.exists():
            continue
        saves_root, _err = locate_saves_dir(cand)
        if saves_root is None:
            continue
        try:
            resolved = saves_root.resolve()
        except OSError:
            continue
        if resolved in seen_roots:
            continue
        if _paths_overlap(resolved, current_saves) or _paths_overlap(resolved, current_title_dir):
            continue
        inv = inspect_saves(resolved)
        if inv.readable_slot_count <= 0:
            continue
        seen_roots.add(resolved)
        newest_slot = max((s for s in inv.slots if s.integrity != "corrupt"), key=lambda s: s.mtime, default=None)
        found.append(
            ExternalSaveSource(
                label=label,
                source_path=cand,
                saves_root=resolved,
                slot_count=inv.readable_slot_count,
                newest_mtime=inv.newest_mtime,
                latest_label=newest_slot.display_name if newest_slot else "",
            )
        )
    found.sort(key=lambda s: s.newest_mtime, reverse=True)
    return found


def preview_save_import(
    source_path: Path,
    target_title_dir: Path,
    *,
    source_label: str = "",
    merge_existing_story_slots: bool = True,
) -> ImportPreview:
    """Inspect a source folder or `.tar.gz`/`.zip` archive against current active saves (read-only)."""
    src = source_path.expanduser()
    label = source_label or src.name
    target_saves = target_title_dir / "saves"

    def _fail(msg: str) -> ImportPreview:
        return ImportPreview(
            ok=False,
            error=msg,
            source_path=src,
            source_label=label,
            incoming_slots=(),
            overwrite_slots=(),
            new_slots=(),
            preserved_slots=(),
            other_containers=(),
            validation_errors=(msg,),
        )

    temp_extract: Path | None = None
    try:
        if _is_plain_file(src) and src.name.lower().endswith((".tar.gz", ".tgz", ".tar", ".zip")):
            temp_extract = Path(tempfile.mkdtemp(prefix="xmem-save-preview-"))
            src_saves = _extract_archive_saves(src, temp_extract)
        else:
            src_saves, err = locate_saves_dir(src)
            if src_saves is None:
                return _fail(err)
            if _paths_overlap(src_saves, target_saves) or _paths_overlap(src_saves, target_title_dir):
                return _fail("Choose a save folder separate from the active VIctory saves.")

        val_errors = validate_staged_saves(src_saves)
        src_inv = inspect_saves(src_saves)
        tgt_inv = inspect_saves(target_saves)

        src_readable = [s for s in src_inv.slots if s.integrity != "corrupt"]
        tgt_by_key = {s.slot_key: s for s in tgt_inv.slots if s.integrity != "corrupt"}
        src_keys = {s.slot_key for s in src_readable}

        overwrite = [s for s in src_readable if s.slot_key in tgt_by_key]
        new_slots = [s for s in src_readable if s.slot_key not in tgt_by_key]
        preserved = (
            [s for k, s in tgt_by_key.items() if k not in src_keys]
            if merge_existing_story_slots
            else []
        )

        if not src_readable and not src_inv.other_containers:
            return _fail(f"No readable saves found in {src}.")

        return ImportPreview(
            ok=len(val_errors) == 0,
            error=(
                f"Source contains damaged containers: {', '.join(val_errors)}"
                if val_errors
                else ""
            ),
            source_path=src,
            source_label=label,
            incoming_slots=tuple(src_readable),
            overwrite_slots=tuple(overwrite),
            new_slots=tuple(new_slots),
            preserved_slots=tuple(preserved),
            other_containers=src_inv.other_containers,
            validation_errors=tuple(val_errors),
        )
    except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile) as exc:
        return _fail(str(exc))
    finally:
        if temp_extract is not None:
            shutil.rmtree(temp_extract, ignore_errors=True)


def execute_save_import(
    source_path: Path,
    target_title_dir: Path,
    *,
    source_label: str = "",
    merge_existing_story_slots: bool = True,
) -> ImportResult:
    """Stage, validate, safety-backup, and atomically import saves from a folder or archive."""
    src = source_path.expanduser()
    label = source_label or src.name
    target_title_dir.mkdir(parents=True, exist_ok=True)
    target_saves = target_title_dir / "saves"
    stage_parent = Path(tempfile.mkdtemp(prefix=".saves-import-stage-", dir=target_title_dir))
    try:
        if _is_plain_file(src) and src.name.lower().endswith((".tar.gz", ".tgz", ".tar", ".zip")):
            extract_dir = stage_parent / "extract"
            extract_dir.mkdir()
            src_saves = _extract_archive_saves(src, extract_dir)
        else:
            src_saves, err = locate_saves_dir(src)
            if src_saves is None:
                return ImportResult(ok=False, message=err)
            if _paths_overlap(src_saves, target_saves) or _paths_overlap(src_saves, target_title_dir):
                return ImportResult(
                    ok=False,
                    message="Choose a save folder separate from the active VIctory saves.",
                )

        staged_saves = stage_parent / "saves"
        _copy_tree_plain(src_saves, staged_saves, forbidden_names={stage_parent.name})

        # Retain untouched story slots from active saves when merging (mirroring VODKA SAVES.md).
        if merge_existing_story_slots and _is_plain_dir(target_saves):
            staged_inv = inspect_saves(staged_saves)
            staged_keys = {s.slot_key for s in staged_inv.slots if s.integrity != "corrupt"}
            active_inv = inspect_saves(target_saves)
            for slot in active_inv.slots:
                if slot.integrity == "corrupt" or slot.slot_key in staged_keys:
                    continue
                src_slot_dir = target_saves / slot.rel_dir
                dst_slot_dir = staged_saves / slot.rel_dir
                if _is_plain_dir(src_slot_dir) and not dst_slot_dir.exists():
                    dst_slot_dir.parent.mkdir(parents=True, exist_ok=True)
                    _copy_tree_plain(src_slot_dir, dst_slot_dir, forbidden_names={stage_parent.name})

        bad = validate_staged_saves(staged_saves)
        if bad:
            return ImportResult(
                ok=False,
                message=f"Refused import — damaged container(s): {', '.join(bad)}.",
            )

        final_inv = inspect_saves(staged_saves)
        ok, err, undo_id = _safe_atomic_swap(
            staged_saves,
            target_title_dir,
            backup_reason=f"Before import from {label}",
        )
        if not ok:
            return ImportResult(ok=False, message=err, undo_backup_id=undo_id)
        return ImportResult(
            ok=True,
            message=f"Imported saves from {label} ({final_inv.readable_slot_count} story slot(s) active).",
            undo_backup_id=undo_id,
            imported_slots=final_inv.readable_slot_count,
        )
    except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile) as exc:
        return ImportResult(ok=False, message=f"Save import failed: {exc}")
    finally:
        shutil.rmtree(stage_parent, ignore_errors=True)


# ---------------------------------------------------------------------------
# Optional Sync Folder Hook (Syncthing / Nextcloud / Custom Folder)
# ---------------------------------------------------------------------------


def check_sync_folder(active_saves_dir: Path, sync_dir_str: str) -> SyncFolderStatus:
    """Compare active saves against a user-configured sync folder (read-only)."""
    cleaned = (sync_dir_str or "").strip()
    if not cleaned:
        return SyncFolderStatus(
            status="unconfigured",
            summary="No sync folder configured (optional: point to a Syncthing or Nextcloud folder).",
        )
    sync_dir = Path(cleaned).expanduser()
    if not sync_dir.exists():
        return SyncFolderStatus(
            status="missing",
            summary=f"Sync folder does not exist: {sync_dir}",
            sync_dir=sync_dir,
        )
    if _paths_overlap(active_saves_dir, sync_dir):
        return SyncFolderStatus(
            status="overlap",
            summary="Sync folder overlaps your active saves folder — pick a separate sync folder.",
            sync_dir=sync_dir,
        )

    local_inv = inspect_saves(active_saves_dir)
    located, _err = locate_saves_dir(sync_dir)
    sync_saves = located if located is not None else (sync_dir / "saves")
    sync_inv = inspect_saves(sync_saves) if located is not None else SavesInventory(
        saves_dir=sync_saves,
        exists=False,
        slots=(),
        other_containers=(),
        corrupt_containers=(),
        total_bytes=0,
        newest_mtime=0.0,
    )

    if sync_inv.readable_slot_count == 0 and local_inv.readable_slot_count == 0:
        return SyncFolderStatus(
            status="in_sync",
            summary="Both local saves and sync folder are currently empty.",
            sync_dir=sync_dir,
            sync_saves_dir=sync_saves,
        )
    if sync_inv.readable_slot_count == 0:
        return SyncFolderStatus(
            status="sync_empty",
            summary=f"Sync folder has no saves yet (local has {local_inv.readable_slot_count} story slot(s)).",
            sync_dir=sync_dir,
            sync_saves_dir=sync_saves,
            local_slots=local_inv.readable_slot_count,
            local_newest=local_inv.newest_mtime,
        )
    if local_inv.readable_slot_count == 0:
        return SyncFolderStatus(
            status="sync_newer",
            summary=f"Sync folder has {sync_inv.readable_slot_count} story slot(s) ready to import (local is empty).",
            sync_dir=sync_dir,
            sync_saves_dir=sync_saves,
            sync_slots=sync_inv.readable_slot_count,
            sync_newest=sync_inv.newest_mtime,
        )

    # Allow 2-second filesystem timestamp granularity tolerance
    delta = sync_inv.newest_mtime - local_inv.newest_mtime
    if delta > 2.0:
        return SyncFolderStatus(
            status="sync_newer",
            summary=(
                f"Newer saves detected in sync folder ({sync_inv.readable_slot_count} slot(s)) — "
                "import before playing so you don't overwrite newer progress."
            ),
            sync_dir=sync_dir,
            sync_saves_dir=sync_saves,
            local_slots=local_inv.readable_slot_count,
            sync_slots=sync_inv.readable_slot_count,
            local_newest=local_inv.newest_mtime,
            sync_newest=sync_inv.newest_mtime,
        )
    if delta < -2.0:
        return SyncFolderStatus(
            status="local_newer",
            summary=(
                f"Local saves are newer than the sync folder ({local_inv.readable_slot_count} local vs "
                f"{sync_inv.readable_slot_count} synced). Push to sync folder to back up."
            ),
            sync_dir=sync_dir,
            sync_saves_dir=sync_saves,
            local_slots=local_inv.readable_slot_count,
            sync_slots=sync_inv.readable_slot_count,
            local_newest=local_inv.newest_mtime,
            sync_newest=sync_inv.newest_mtime,
        )
    return SyncFolderStatus(
        status="in_sync",
        summary=f"Local saves and sync folder match ({local_inv.readable_slot_count} story slot(s)).",
        sync_dir=sync_dir,
        sync_saves_dir=sync_saves,
        local_slots=local_inv.readable_slot_count,
        sync_slots=sync_inv.readable_slot_count,
        local_newest=local_inv.newest_mtime,
        sync_newest=sync_inv.newest_mtime,
    )


def push_saves_to_sync_folder(active_saves_dir: Path, sync_dir_str: str) -> tuple[bool, str]:
    """Atomically copy active saves into `<sync_dir>/saves` for Syncthing/Nextcloud sync."""
    cleaned = (sync_dir_str or "").strip()
    if not cleaned:
        return False, "No sync folder configured."
    if not _is_plain_dir(active_saves_dir):
        return False, "No active saves folder to push."
    sync_dir = Path(cleaned).expanduser()
    if _paths_overlap(active_saves_dir, sync_dir):
        return False, "Sync folder overlaps active saves — pick a separate folder."
    try:
        sync_dir.mkdir(parents=True, exist_ok=True)
        stage_parent = Path(tempfile.mkdtemp(prefix=".saves-sync-stage-", dir=sync_dir))
        try:
            staged = stage_parent / "saves"
            _copy_tree_plain(active_saves_dir, staged, forbidden_names={stage_parent.name})
            dest = sync_dir / "saves"
            prev = sync_dir / ".saves.prev"
            if prev.exists():
                shutil.rmtree(prev, ignore_errors=True)
            if dest.exists():
                os.replace(dest, prev)
            try:
                os.replace(staged, dest)
            except OSError:
                if prev.exists():
                    os.replace(prev, dest)
                raise
            if prev.exists():
                shutil.rmtree(prev, ignore_errors=True)
        finally:
            shutil.rmtree(stage_parent, ignore_errors=True)
        inv = inspect_saves(active_saves_dir)
        return True, f"Pushed {inv.readable_slot_count} story slot(s) to sync folder."
    except (OSError, ValueError) as exc:
        return False, f"Could not push saves to sync folder: {exc}"
