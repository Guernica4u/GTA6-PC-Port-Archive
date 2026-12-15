"""Automatic play-session telemetry indexer, playtime tracker, and regression comparator.

Zero GTK dependencies. Scans `local/run/play-*.log` incrementally using a small
JSON index (`local/run/session-history.json`) keyed by file size and mtime,
extracts mean/median/1%-low FPS, frame times, hitches, runtime/Proton label, and
loaded mods, and compares consecutive gameplay sessions to highlight what changed.
"""

from __future__ import annotations

import json
import os
import re
import statistics
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

_ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
_PLAY_LOG_NAME_RE = re.compile(r"^play-(\d{8})-(\d{6})\.log$")
_ISO_TS_RE = re.compile(r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z)")
_KV_FLOAT_RE = re.compile(r"([a-z0-9_]+)=(-?\d+(?:\.\d+)?)")
_RUNTIME_RE = re.compile(r"^Runtime:\s*([^|]+)")
_MOD_LOADED_RE = re.compile(r"mod_name=([^\s,]+).*mod loaded")
_CRASH_HINTS_RE = re.compile(
    r"panicked at|fatal error|ring .* timeout|Out of memory|Killed process|unhandled exception",
    re.IGNORECASE,
)

HISTORY_INDEX_REL = Path("local/run/session-history.json")
GAMEPLAY_MIN_DRAWS = 1000.0
REGRESSION_MIN_GAMEPLAY_S = 20.0
REGRESSION_FPS_THRESHOLD = -3.0


@dataclass(frozen=True)
class PlaySession:
    """Indexed performance & context summary for one `local/run/play-*.log`."""

    session_id: str
    log_path: str
    started_ts: float
    duration_s: float
    gameplay_s: float
    mean_fps: float
    median_fps: float
    low_1pct_fps: float
    mean_frame_ms: float
    mean_draws: float
    hitches: int
    proton_label: str = ""
    git_commit: str = ""
    upscaler: str = ""
    preset: str = ""
    rt_mode: str = ""
    mods_loaded: tuple[str, ...] = ()
    crashed: bool = False
    log_mtime: float = 0.0
    log_size: int = 0

    def to_mapping(self) -> dict[str, object]:
        return {
            "session_id": self.session_id,
            "log_path": self.log_path,
            "started_ts": self.started_ts,
            "duration_s": self.duration_s,
            "gameplay_s": self.gameplay_s,
            "mean_fps": self.mean_fps,
            "median_fps": self.median_fps,
            "low_1pct_fps": self.low_1pct_fps,
            "mean_frame_ms": self.mean_frame_ms,
            "mean_draws": self.mean_draws,
            "hitches": self.hitches,
            "proton_label": self.proton_label,
            "git_commit": self.git_commit,
            "upscaler": self.upscaler,
            "preset": self.preset,
            "rt_mode": self.rt_mode,
            "mods_loaded": list(self.mods_loaded),
            "crashed": self.crashed,
            "log_mtime": self.log_mtime,
            "log_size": self.log_size,
        }

    @classmethod
    def from_mapping(cls, raw: Mapping[str, object]) -> PlaySession | None:
        sid = str(raw.get("session_id") or "").strip()
        if not sid:
            return None
        mods_raw = raw.get("mods_loaded")
        mods = tuple(str(m) for m in mods_raw) if isinstance(mods_raw, list) else ()
        return cls(
            session_id=sid,
            log_path=str(raw.get("log_path") or ""),
            started_ts=float(raw.get("started_ts") or 0.0),
            duration_s=float(raw.get("duration_s") or 0.0),
            gameplay_s=float(raw.get("gameplay_s") or 0.0),
            mean_fps=float(raw.get("mean_fps") or 0.0),
            median_fps=float(raw.get("median_fps") or 0.0),
            low_1pct_fps=float(raw.get("low_1pct_fps") or 0.0),
            mean_frame_ms=float(raw.get("mean_frame_ms") or 0.0),
            mean_draws=float(raw.get("mean_draws") or 0.0),
            hitches=int(raw.get("hitches") or 0),
            proton_label=str(raw.get("proton_label") or ""),
            git_commit=str(raw.get("git_commit") or ""),
            upscaler=str(raw.get("upscaler") or ""),
            preset=str(raw.get("preset") or ""),
            rt_mode=str(raw.get("rt_mode") or ""),
            mods_loaded=mods,
            crashed=bool(raw.get("crashed", False)),
            log_mtime=float(raw.get("log_mtime") or 0.0),
            log_size=int(raw.get("log_size") or 0),
        )


@dataclass(frozen=True)
class SessionComparison:
    """Delta and configuration changes between two gameplay sessions."""

    current: PlaySession
    previous: PlaySession
    fps_delta: float
    low_1pct_delta: float
    changes: tuple[str, ...]
    is_regression: bool


@dataclass(frozen=True)
class SessionHistorySummary:
    """Aggregated history across all indexed play logs."""

    sessions: tuple[PlaySession, ...]
    total_playtime_s: float
    total_sessions: int
    latest_comparison: SessionComparison | None


def format_playtime(seconds: float) -> str:
    """Format total playtime concisely (e.g. `14h 22m`, `38m`, `4m 10s`)."""
    secs = max(0, int(round(seconds)))
    if secs < 60:
        return f"{secs}s"
    mins, rem_s = divmod(secs, 60)
    hours, rem_m = divmod(mins, 60)
    if hours > 0:
        return f"{hours}h {rem_m}m" if rem_m else f"{hours}h"
    if mins < 10 and rem_s:
        return f"{mins}m {rem_s}s"
    return f"{mins}m"


def _parse_iso_epoch(token: str) -> float | None:
    try:
        dt = datetime.fromisoformat(token.replace("Z", "+00:00"))
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        return dt.timestamp()
    except ValueError:
        return None


def _parse_filename_ts(name: str) -> float | None:
    m = _PLAY_LOG_NAME_RE.match(name)
    if not m:
        return None
    try:
        dt = datetime.strptime(f"{m.group(1)}{m.group(2)}", "%Y%m%d%H%M%S")
        return dt.timestamp()
    except ValueError:
        return None


def _friendly_proton_label(raw_runtime: str) -> str:
    cleaned = raw_runtime.strip()
    if not cleaned:
        return ""
    p = Path(cleaned)
    parts = p.parts
    for part in reversed(parts):
        if "proton" in part.lower() or "wine" in part.lower():
            if part.lower() not in ("wine", "wine64", "bin", "files"):
                return part
    return p.name or cleaned


def _low_1pct_from_samples(frame_ms_samples: list[float]) -> float:
    if not frame_ms_samples:
        return 0.0
    ordered = sorted(frame_ms_samples, reverse=True)
    take = max(1, int(round(len(ordered) * 0.01)))
    avg_worst = statistics.mean(ordered[:take])
    return round(1000.0 / avg_worst, 1) if avg_worst > 0 else 0.0


def parse_play_log(
    log_path: Path,
    *,
    metadata: Mapping[str, object] | None = None,
) -> PlaySession:
    """Parse one `local/run/play-*.log` file into a `PlaySession` summary."""
    meta = dict(metadata) if metadata else {}
    try:
        st = log_path.stat()
        log_mtime = st.st_mtime
        log_size = st.st_size
    except OSError:
        log_mtime = 0.0
        log_size = 0

    first_ts: float | None = None
    last_ts: float | None = None
    last_clock_ts: float | None = None
    gameplay_fps: list[float] = []
    gameplay_ms: list[float] = []
    gameplay_draws: list[float] = []
    clock_ms: list[float] = []
    hitches = 0
    proton_label = str(meta.get("proton_label") or "")
    mods_seen: list[str] = []
    crashed = bool(meta.get("crashed", False))
    if isinstance(meta.get("exit_code"), int) and int(meta["exit_code"]) != 0:
        crashed = True

    try:
        with log_path.open("r", encoding="utf-8", errors="replace") as fh:
            for raw_line in fh:
                line = _ANSI_RE.sub("", raw_line).strip()
                if not line:
                    continue
                m_ts = _ISO_TS_RE.match(line)
                cur_ts: float | None = None
                if m_ts:
                    cur_ts = _parse_iso_epoch(m_ts.group(1))
                    if cur_ts is not None:
                        if first_ts is None:
                            first_ts = cur_ts
                        last_ts = cur_ts

                if not proton_label and line.startswith("Runtime:"):
                    m_rt = _RUNTIME_RE.match(line)
                    if m_rt:
                        proton_label = _friendly_proton_label(m_rt.group(1))
                elif "INFO stats: frame " in line:
                    fields = {k: float(v) for k, v in _KV_FLOAT_RE.findall(line)}
                    draws = fields.get("draws", 0.0)
                    fps = fields.get("fps", 0.0)
                    fms = fields.get("frame_ms", 0.0)
                    if draws > GAMEPLAY_MIN_DRAWS and fps > 0.0:
                        gameplay_fps.append(fps)
                        if fms > 0.0:
                            gameplay_ms.append(fms)
                        gameplay_draws.append(draws)
                elif "INFO stats: clock " in line:
                    fields = {k: float(v) for k, v in _KV_FLOAT_RE.findall(line)}
                    fms = fields.get("frame_ms", 0.0)
                    if fms > 0.0:
                        clock_ms.append(fms)
                    longest = fields.get("longest_ms", 0.0)
                    over100 = int(fields.get("over100", 0.0))
                    if over100 > 0:
                        hitches += over100
                    elif longest >= 100.0:
                        hitches += 1
                    if cur_ts is not None:
                        if last_clock_ts is not None and (cur_ts - last_clock_ts) > 1.4:
                            hitches += 1
                        last_clock_ts = cur_ts
                elif "mod loaded" in line:
                    m_mod = _MOD_LOADED_RE.search(line)
                    if m_mod:
                        mod_name = m_mod.group(1).strip('"')
                        if mod_name and mod_name not in mods_seen:
                            mods_seen.append(mod_name)
                elif not crashed and _CRASH_HINTS_RE.search(line):
                    crashed = True
    except OSError:
        pass

    started_ts = first_ts or _parse_filename_ts(log_path.name) or log_mtime
    if first_ts is not None and last_ts is not None and last_ts >= first_ts:
        duration_s = last_ts - first_ts
    else:
        duration_s = float(len(gameplay_fps) * 5)
    gameplay_s = float(len(gameplay_fps) * 5)

    mean_fps = round(statistics.mean(gameplay_fps), 1) if gameplay_fps else 0.0
    median_fps = round(statistics.median(gameplay_fps), 1) if gameplay_fps else 0.0
    mean_frame_ms = round(statistics.mean(gameplay_ms), 2) if gameplay_ms else (
        round(1000.0 / mean_fps, 2) if mean_fps > 0 else 0.0
    )
    mean_draws = round(statistics.mean(gameplay_draws), 0) if gameplay_draws else 0.0
    low_1pct = _low_1pct_from_samples(clock_ms if clock_ms else gameplay_ms)

    meta_mods = meta.get("mods_loaded")
    if isinstance(meta_mods, list) and not mods_seen:
        mods_seen = [str(m) for m in meta_mods if str(m)]

    return PlaySession(
        session_id=log_path.stem,
        log_path=str(log_path),
        started_ts=started_ts,
        duration_s=round(duration_s, 1),
        gameplay_s=round(gameplay_s, 1),
        mean_fps=mean_fps,
        median_fps=median_fps,
        low_1pct_fps=low_1pct,
        mean_frame_ms=mean_frame_ms,
        mean_draws=mean_draws,
        hitches=hitches,
        proton_label=proton_label,
        git_commit=str(meta.get("git_commit") or ""),
        upscaler=str(meta.get("upscaler") or ""),
        preset=str(meta.get("preset") or ""),
        rt_mode=str(meta.get("rt_mode") or ""),
        mods_loaded=tuple(mods_seen),
        crashed=crashed,
        log_mtime=log_mtime,
        log_size=log_size,
    )


def compare_sessions(current: PlaySession, previous: PlaySession) -> SessionComparison:
    """Compare two sessions, highlighting FPS deltas and configuration changes."""
    fps_delta = round(current.mean_fps - previous.mean_fps, 1)
    low_delta = round(current.low_1pct_fps - previous.low_1pct_fps, 1)
    changes: list[str] = []

    if current.git_commit and previous.git_commit and current.git_commit != previous.git_commit:
        changes.append(f"Commit: {previous.git_commit} → {current.git_commit}")
    if current.proton_label and previous.proton_label and current.proton_label != previous.proton_label:
        changes.append(f"Runtime: {previous.proton_label} → {current.proton_label}")
    if current.upscaler and previous.upscaler and current.upscaler != previous.upscaler:
        changes.append(f"Upscaler: {previous.upscaler} → {current.upscaler}")
    if current.preset and previous.preset and current.preset != previous.preset:
        changes.append(f"Preset: {previous.preset} → {current.preset}")
    if current.rt_mode and previous.rt_mode and current.rt_mode != previous.rt_mode:
        changes.append(f"Ray Tracing: {previous.rt_mode} → {current.rt_mode}")

    prev_mods = set(previous.mods_loaded)
    cur_mods = set(current.mods_loaded)
    added = sorted(cur_mods - prev_mods)
    removed = sorted(prev_mods - cur_mods)
    if added or removed:
        diff_parts = [*(f"+{m}" for m in added), *(f"-{m}" for m in removed)]
        changes.append(f"Mods: {', '.join(diff_parts)}")

    comparable = (
        current.gameplay_s >= REGRESSION_MIN_GAMEPLAY_S
        and previous.gameplay_s >= REGRESSION_MIN_GAMEPLAY_S
        and current.mean_fps > 0
        and previous.mean_fps > 0
    )
    is_regression = comparable and fps_delta <= REGRESSION_FPS_THRESHOLD
    return SessionComparison(
        current=current,
        previous=previous,
        fps_delta=fps_delta,
        low_1pct_delta=low_delta,
        changes=tuple(changes),
        is_regression=is_regression,
    )


def _load_index(repo: Path) -> tuple[dict[str, dict[str, object]], dict[str, dict[str, object]]]:
    idx_path = repo / HISTORY_INDEX_REL
    if not idx_path.is_file():
        return {}, {}
    try:
        raw = json.loads(idx_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return {}, {}
    if not isinstance(raw, dict):
        return {}, {}
    sessions = raw.get("sessions")
    meta = raw.get("metadata")
    return (
        {str(k): dict(v) for k, v in sessions.items() if isinstance(v, dict)} if isinstance(sessions, dict) else {},
        {str(k): dict(v) for k, v in meta.items() if isinstance(v, dict)} if isinstance(meta, dict) else {},
    )


def _save_index(
    repo: Path,
    sessions: Mapping[str, Mapping[str, object]],
    metadata: Mapping[str, Mapping[str, object]],
) -> None:
    idx_path = repo / HISTORY_INDEX_REL
    idx_path.parent.mkdir(parents=True, exist_ok=True)
    tmp = idx_path.with_suffix(".json.tmp")
    tmp.write_text(
        json.dumps({"version": 1, "sessions": sessions, "metadata": metadata}, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    os.replace(tmp, idx_path)


def record_session_metadata(
    repo: Path,
    session_id: str,
    meta: Mapping[str, object],
) -> None:
    """Attach launcher context (commit, upscaler, preset, RT, exit code) to a play log stem."""
    if not session_id.strip():
        return
    sessions, metadata = _load_index(repo)
    existing = dict(metadata.get(session_id, {}))
    existing.update(dict(meta))
    metadata[session_id] = existing
    # Force re-parse of this session on next scan so new metadata is folded in.
    sessions.pop(session_id, None)
    try:
        _save_index(repo, sessions, metadata)
    except OSError:
        pass


def latest_play_log_stem(repo: Path) -> str:
    """Return the newest `local/run/play-*.log` stem, or `""` if none exist."""
    run_dir = repo / "local" / "run"
    if not run_dir.is_dir():
        return ""
    logs = sorted(
        (p for p in run_dir.iterdir() if p.is_file() and _PLAY_LOG_NAME_RE.match(p.name)),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )
    return logs[0].stem if logs else ""


def scan_play_sessions(repo: Path, *, max_sessions: int = 40) -> SessionHistorySummary:
    """Incrementally index `local/run/play-*.log` and return aggregated playtime & latest comparison."""
    run_dir = repo / "local" / "run"
    if not run_dir.is_dir():
        return SessionHistorySummary(sessions=(), total_playtime_s=0.0, total_sessions=0, latest_comparison=None)

    cached_sessions, metadata = _load_index(repo)
    log_files = sorted(
        (p for p in run_dir.iterdir() if p.is_file() and _PLAY_LOG_NAME_RE.match(p.name)),
        key=lambda p: p.name,
        reverse=True,
    )

    updated_cache = dict(cached_sessions)
    dirty = False
    parsed_list: list[PlaySession] = []

    for log_path in log_files[:max_sessions]:
        sid = log_path.stem
        try:
            st = log_path.stat()
            mtime, size = st.st_mtime, st.st_size
        except OSError:
            continue

        cached_raw = cached_sessions.get(sid)
        session: PlaySession | None = None
        if cached_raw is not None:
            cand = PlaySession.from_mapping(cached_raw)
            if cand is not None and abs(cand.log_mtime - mtime) < 0.01 and cand.log_size == size:
                session = cand

        if session is None:
            session = parse_play_log(log_path, metadata=metadata.get(sid))
            updated_cache[sid] = session.to_mapping()
            dirty = True

        parsed_list.append(session)

    if dirty:
        try:
            _save_index(repo, updated_cache, metadata)
        except OSError:
            pass

    parsed_list.sort(key=lambda s: s.started_ts, reverse=True)
    total_playtime = sum(s.duration_s for s in parsed_list)

    # Find the two most recent sessions with real gameplay for automatic comparison.
    gameplay_sessions = [s for s in parsed_list if s.gameplay_s >= 5.0 and s.mean_fps > 0.0]
    comparison = (
        compare_sessions(gameplay_sessions[0], gameplay_sessions[1])
        if len(gameplay_sessions) >= 2
        else None
    )
    return SessionHistorySummary(
        sessions=tuple(parsed_list),
        total_playtime_s=round(total_playtime, 1),
        total_sessions=len(parsed_list),
        latest_comparison=comparison,
    )
