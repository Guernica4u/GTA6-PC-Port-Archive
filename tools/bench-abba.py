#!/usr/bin/env python3
"""Portable A-B-B-A benchmark scorer, bottleneck analyzer, and runner for VIctory-xmem.

Zero external dependencies (Python 3.10+ stdlib only). Works on any Linux or
Windows host without compositor, GPU-vendor, or machine-specific assumptions.

Subcommands:
  score  Score a single victory.exe run log (FPS, p50/p95/p99, lf100/lf250,
         Direct FG pacing, CPU vs GPU bottleneck split, live PSO misses).
  abba   Compare four logs in A1 / B1 / B2 / A2 order, reporting paired deltas,
         control drift (E_ctrl = |A2 - A1|), and per-stratum bottleneck shifts.
  run    Run a 4-arm A-B-B-A benchmark around arbitrary control/candidate
         commands with optional read-only directory SHA-256 verification and
         fail-closed B1 hard-invariant early-abort.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import math
import os
import re
import shlex
import statistics
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Sequence, Tuple

ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
ISO_TS_RE = re.compile(r"(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2}))")
KV_FLOAT_RE = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)=([+-]?\d+(?:\.\d+)?)\b")
KV_STR_RE = re.compile(r'\b([A-Za-z_][A-Za-z0-9_]*)=(?:"([^"]*)"|([^\s,]+))')
MADE_PSO_RE = re.compile(r"host pipelines all made\b.*\bmade=(\d+)")
WAIT_PSO_RE = re.compile(r"a dispatch waited for its host pipeline")

REAL_PRESENT_KINDS = {"real", "direct", "swapchain", "title", "present", "base"}
GEN_PRESENT_KINDS = {"gen", "generated", "fg", "interp", "interpolated"}


@dataclass(frozen=True)
class StratumSpec:
    name: str
    start_s: float
    end_s: Optional[float]


def strip_ansi(line: str) -> str:
    return ANSI_RE.sub("", line).strip()


def parse_iso_timestamp(line: str) -> Optional[float]:
    m = ISO_TS_RE.search(line)
    if not m:
        return None
    raw = m.group(1)
    if raw.endswith("Z"):
        raw = raw[:-1] + "+00:00"
    try:
        return dt.datetime.fromisoformat(raw).timestamp()
    except ValueError:
        return None


def parse_kv_floats(line: str) -> Dict[str, float]:
    out: Dict[str, float] = {}
    for k, v in KV_FLOAT_RE.findall(line):
        try:
            out[k] = float(v)
        except ValueError:
            continue
    return out


def parse_kv_strings(line: str) -> Dict[str, str]:
    out: Dict[str, str] = {}
    for k, quoted, bare in KV_STR_RE.findall(line):
        out[k] = quoted if quoted != "" else bare
    return out


def percentile(values: Sequence[float], pct: float) -> Optional[float]:
    if not values:
        return None
    ordered = sorted(values)
    if len(ordered) == 1:
        return ordered[0]
    rank = (pct / 100.0) * (len(ordered) - 1)
    lo = int(math.floor(rank))
    hi = min(len(ordered) - 1, int(math.ceil(rank)))
    if lo == hi:
        return ordered[lo]
    frac = rank - lo
    return ordered[lo] * (1.0 - frac) + ordered[hi] * frac


def parse_strata_arg(raw: Optional[str]) -> List[StratumSpec]:
    if not raw:
        return []
    strata: List[StratumSpec] = []
    for item in raw.split(","):
        part = item.strip()
        if not part:
            continue
        fields = part.split(":")
        if len(fields) not in (2, 3):
            raise ValueError(f"invalid stratum spec {part!r}; expected name:start[:end]")
        name = fields[0].strip()
        start_s = float(fields[1])
        end_s = float(fields[2]) if len(fields) == 3 and fields[2].strip() != "" else None
        if not name or start_s < 0 or (end_s is not None and end_s <= start_s):
            raise ValueError(f"invalid stratum bounds in {part!r}")
        strata.append(StratumSpec(name=name, start_s=start_s, end_s=end_s))
    return strata


def classify_bottleneck(gpu_busy_pct: Optional[float]) -> Optional[str]:
    if gpu_busy_pct is None:
        return None
    if gpu_busy_pct >= 94.0:
        return "gpu-bound"
    if gpu_busy_pct >= 75.0:
        return "mixed"
    return "cpu-bound"


def _in_window(tw: float, lo: float, hi: Optional[float]) -> bool:
    return tw >= lo and (hi is None or tw < hi)


def _summarize_intervals(
    real_dts_ms: List[float],
    disp_dts_ms: List[float],
    frame_rows: List[Tuple[float, Dict[str, float]]],
    sender_rows: List[Tuple[float, Dict[str, float]]],
    clock_rows: List[Tuple[float, Dict[str, float]]],
) -> Dict[str, Any]:
    out: Dict[str, Any] = {
        "real_samples": len(real_dts_ms),
        "displayed_samples": len(disp_dts_ms),
    }
    if real_dts_ms:
        total_s = sum(real_dts_ms) / 1000.0
        base_fps = len(real_dts_ms) / total_s if total_s > 0 else None
        lf100 = [x for x in real_dts_ms if x >= 100.0]
        lf250 = [x for x in real_dts_ms if x >= 250.0]
        p99 = percentile(real_dts_ms, 99.0)
        out.update(
            {
                "base_fps": round(base_fps, 4) if base_fps is not None else None,
                "p50_ms": round(percentile(real_dts_ms, 50.0) or 0.0, 3),
                "p95_ms": round(percentile(real_dts_ms, 95.0) or 0.0, 3),
                "p99_ms": round(p99, 3) if p99 is not None else None,
                "low_1pct_fps": round(1000.0 / p99, 3) if p99 and p99 > 0 else None,
                "lf100_count": len(lf100),
                "lf100_ms": round(sum(lf100), 2),
                "lf250_count": len(lf250),
                "lf250_ms": round(sum(lf250), 2),
                "span_s": round(total_s, 3),
            }
        )
    elif frame_rows:
        fps_vals = [r["fps"] for _, r in frame_rows if "fps" in r and r["fps"] > 0]
        fms_vals = [r["frame_ms"] for _, r in frame_rows if "frame_ms" in r and r["frame_ms"] > 0]
        mean_fps = statistics.fmean(fps_vals) if fps_vals else None
        p99 = percentile(fms_vals, 99.0)
        out.update(
            {
                "base_fps": round(mean_fps, 4) if mean_fps is not None else None,
                "p50_ms": round(percentile(fms_vals, 50.0), 3) if fms_vals else None,
                "p95_ms": round(percentile(fms_vals, 95.0), 3) if fms_vals else None,
                "p99_ms": round(p99, 3) if p99 is not None else None,
                "low_1pct_fps": round(1000.0 / p99, 3) if p99 and p99 > 0 else None,
                "lf100_count": sum(1 for x in fms_vals if x >= 100.0),
                "lf100_ms": round(sum(x for x in fms_vals if x >= 100.0), 2),
                "lf250_count": sum(1 for x in fms_vals if x >= 250.0),
                "lf250_ms": round(sum(x for x in fms_vals if x >= 250.0), 2),
            }
        )
    else:
        out["base_fps"] = None

    if disp_dts_ms:
        disp_s = sum(disp_dts_ms) / 1000.0
        out["displayed_fg_fps"] = round(len(disp_dts_ms) / disp_s, 4) if disp_s > 0 else None
        out["d1_obs_p95_ms"] = round(percentile(disp_dts_ms, 95.0) or 0.0, 3)
    else:
        out["displayed_fg_fps"] = out.get("base_fps")
        out["d1_obs_p95_ms"] = out.get("p95_ms")

    # CPU vs GPU attribution from periodic stats lines
    prep_vals = [r["preparing_ms"] for _, r in frame_rows if "preparing_ms" in r]
    gpuw_vals = [r["gpu_wait_ms"] for _, r in frame_rows if "gpu_wait_ms" in r]
    draw_vals = [r["draws"] for _, r in frame_rows if "draws" in r]
    sender_vals = [r["busy_ms"] for _, r in sender_rows if "busy_ms" in r]
    busy_pcts = [r["busy_percent"] for _, r in clock_rows if "busy_percent" in r]
    idle_vals = [r["idle_ms"] for _, r in clock_rows if "idle_ms" in r]

    prep_mean = statistics.fmean(prep_vals) if prep_vals else None
    gpuw_mean = statistics.fmean(gpuw_vals) if gpuw_vals else None
    sender_mean = statistics.fmean(sender_vals) if sender_vals else None
    busy_pct_mean = statistics.fmean(busy_pcts) if busy_pcts else None
    idle_mean = statistics.fmean(idle_vals) if idle_vals else None
    sender_minus_gpu = (
        sender_mean - gpuw_mean
        if sender_mean is not None and gpuw_mean is not None
        else None
    )

    out["telemetry"] = {
        "stats_frame_samples": len(frame_rows),
        "draws_mean": round(statistics.fmean(draw_vals), 1) if draw_vals else None,
        "preparing_ms_mean": round(prep_mean, 3) if prep_mean is not None else None,
        "gpu_wait_ms_mean": round(gpuw_mean, 3) if gpuw_mean is not None else None,
        "sender_busy_ms_mean": round(sender_mean, 3) if sender_mean is not None else None,
        "sender_minus_gpu_wait_ms": (
            round(sender_minus_gpu, 3) if sender_minus_gpu is not None else None
        ),
        "gpu_busy_percent_mean": round(busy_pct_mean, 2) if busy_pct_mean is not None else None,
        "gpu_idle_ms_mean": round(idle_mean, 3) if idle_mean is not None else None,
        "bottleneck": classify_bottleneck(busy_pct_mean),
    }
    return out


def parse_bench_stats_txt(path: Path) -> Dict[str, str]:
    if not path.is_file():
        return {}
    out: Dict[str, str] = {}
    for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if "=" in raw:
            k, v = raw.split("=", 1)
            k = k.strip()
            if re.match(r"^[a-z0-9_]+$", k):
                out[k] = v.strip()
    return out


def score_log(
    log_path: Path,
    warmup_s: float = 15.0,
    max_world_s: Optional[float] = None,
    strata: Sequence[StratumSpec] = (),
    world_draw_threshold: float = 500.0,
) -> Dict[str, Any]:
    """Parse a victory.exe run log into structured performance & bottleneck metrics."""
    if not log_path.is_file():
        raise FileNotFoundError(f"log not found: {log_path}")

    t_first: Optional[float] = None
    t_last: Optional[float] = None
    t_world_0: Optional[float] = None
    world_start_source: Optional[str] = None

    real_presents: List[float] = []
    disp_presents: List[float] = []
    fg_generated_count = 0
    frame_rows: List[Tuple[float, Dict[str, float]]] = []
    sender_rows: List[Tuple[float, Dict[str, float]]] = []
    clock_rows: List[Tuple[float, Dict[str, float]]] = []

    live_pso_misses = 0
    pipeline_waits = 0
    post_world_pso_made = 0

    with log_path.open("r", encoding="utf-8", errors="replace") as f:
        for raw in f:
            line = strip_ansi(raw)
            if not line:
                continue
            ts = parse_iso_timestamp(line)
            if ts is not None:
                if t_first is None:
                    t_first = ts
                t_last = ts

            if t_world_0 is None and "benchmark: world_start" in line and ts is not None:
                t_world_0 = ts
                world_start_source = "benchmark_world_start"

            if "stats: frame" in line or "stats: world" in line:
                kvs = parse_kv_floats(line)
                if t_world_0 is None and ts is not None and kvs.get("draws", 0.0) >= world_draw_threshold:
                    t_world_0 = ts
                    world_start_source = "stats_draws_threshold"
                if ts is not None:
                    frame_rows.append((ts, kvs))
            elif "stats: sender" in line and ts is not None:
                sender_rows.append((ts, parse_kv_floats(line)))
            elif "stats: clock" in line and ts is not None:
                clock_rows.append((ts, parse_kv_floats(line)))
            elif "present timing" in line and ts is not None:
                kvs = parse_kv_floats(line)
                strs = parse_kv_strings(line)
                status = kvs.get("status")
                if status is not None and int(status) != 0:
                    continue
                kind = strs.get("kind", "real").strip().lower()
                is_gen = kind in GEN_PRESENT_KINDS or (
                    strs.get("generated", "").lower() == "true" and kind not in REAL_PRESENT_KINDS
                )
                disp_presents.append(ts)
                if is_gen:
                    fg_generated_count += 1
                else:
                    real_presents.append(ts)

            m_made = MADE_PSO_RE.search(line)
            if m_made:
                made = int(m_made.group(1))
                if t_world_0 is not None:
                    post_world_pso_made += made
                else:
                    live_pso_misses = max(live_pso_misses, made)
            if WAIT_PSO_RE.search(line):
                pipeline_waits += 1

    total_pso_misses = post_world_pso_made if post_world_pso_made > 0 else live_pso_misses

    if t_world_0 is None:
        return {
            "log_path": str(log_path),
            "valid": False,
            "fail_reasons": ["no_world_start_detected"],
            "world_start_source": None,
            "live_pso_misses": total_pso_misses,
            "pipeline_waits": pipeline_waits,
        }

    # Build relative world-time intervals (tw, dt_ms)
    def build_intervals(events: List[float]) -> List[Tuple[float, float]]:
        out: List[Tuple[float, float]] = []
        prev: Optional[float] = None
        for ts in events:
            tw = ts - t_world_0
            if prev is not None and ts > prev and tw >= 0.0:
                out.append((tw, (ts - prev) * 1000.0))
            prev = ts
        return out

    real_iv = build_intervals(real_presents)
    disp_iv = build_intervals(disp_presents)
    rel_frames = [(ts - t_world_0, kvs) for ts, kvs in frame_rows if ts >= t_world_0]
    rel_senders = [(ts - t_world_0, kvs) for ts, kvs in sender_rows if ts >= t_world_0]
    rel_clocks = [(ts - t_world_0, kvs) for ts, kvs in clock_rows if ts >= t_world_0]

    def eval_window(lo: float, hi: Optional[float]) -> Dict[str, Any]:
        r_dts = [dt_ms for tw, dt_ms in real_iv if _in_window(tw, lo, hi)]
        d_dts = [dt_ms for tw, dt_ms in disp_iv if _in_window(tw, lo, hi)]
        f_sub = [(tw, kv) for tw, kv in rel_frames if _in_window(tw, lo, hi)]
        s_sub = [(tw, kv) for tw, kv in rel_senders if _in_window(tw, lo, hi)]
        c_sub = [(tw, kv) for tw, kv in rel_clocks if _in_window(tw, lo, hi)]
        return _summarize_intervals(r_dts, d_dts, f_sub, s_sub, c_sub)

    full = eval_window(warmup_s, max_world_s)
    strata_out: Dict[str, Any] = {}
    for st in strata:
        strata_out[st.name] = eval_window(st.start_s, st.end_s)

    bench_stats = parse_bench_stats_txt(log_path.parent / "bench_stats.txt")
    world_span_s = (t_last - t_world_0) if (t_last is not None and t_last >= t_world_0) else 0.0
    boot_to_world_s = (t_world_0 - t_first) if (t_first is not None and t_world_0 >= t_first) else 0.0

    fail_reasons: List[str] = []
    if full.get("base_fps") is None:
        fail_reasons.append("no_scored_frames_after_warmup")
    if max_world_s is not None and world_span_s < (max_world_s - 15.0):
        fail_reasons.append(f"truncated_world_span:{world_span_s:.1f}s<{max_world_s - 15.0:.1f}s")

    return {
        "log_path": str(log_path),
        "valid": len(fail_reasons) == 0,
        "fail_reasons": fail_reasons,
        "world_start_source": world_start_source,
        "boot_to_world_s": round(boot_to_world_s, 2),
        "world_span_s": round(world_span_s, 2),
        "warmup_s": warmup_s,
        "fg_detected": fg_generated_count > 0,
        "live_pso_misses": total_pso_misses,
        "pipeline_waits": pipeline_waits,
        "bench_stats": bench_stats,
        "full": full,
        "strata": strata_out,
    }


def _extract_metric(score: Dict[str, Any], section: str, key: str) -> Optional[float]:
    if section == "full":
        blk = score.get("full") or {}
    else:
        blk = (score.get("strata") or {}).get(section) or {}
    if key in blk and isinstance(blk[key], (int, float)):
        return float(blk[key])
    tel = blk.get("telemetry") or {}
    if key in tel and isinstance(tel[key], (int, float)):
        return float(tel[key])
    return None


def compute_abba_metric(
    a1: Optional[float],
    b1: Optional[float],
    b2: Optional[float],
    a2: Optional[float],
    higher_is_better: bool = True,
) -> Optional[Dict[str, Any]]:
    if any(v is None for v in (a1, b1, b2, a2)):
        return None
    assert a1 is not None and b1 is not None and b2 is not None and a2 is not None
    ctrl_mean = 0.5 * (a1 + a2)
    cand_mean = 0.5 * (b1 + b2)
    pair1_d = b1 - a1
    pair2_d = b2 - a2
    mean_d = 0.5 * (pair1_d + pair2_d)
    e_ctrl = abs(a2 - a1)
    pct_d = (mean_d / ctrl_mean * 100.0) if ctrl_mean != 0 else None
    if higher_is_better:
        both_improve = pair1_d > 0 and pair2_d > 0
        both_regress = pair1_d < 0 and pair2_d < 0
    else:
        both_improve = pair1_d < 0 and pair2_d < 0
        both_regress = pair1_d > 0 and pair2_d > 0
    both_agree = (pair1_d > 0 and pair2_d > 0) or (pair1_d < 0 and pair2_d < 0)
    clears_e_ctrl = abs(mean_d) > e_ctrl
    return {
        "a1": round(a1, 4),
        "b1": round(b1, 4),
        "b2": round(b2, 4),
        "a2": round(a2, 4),
        "ctrl_mean": round(ctrl_mean, 4),
        "cand_mean": round(cand_mean, 4),
        "pair1_d": round(pair1_d, 4),
        "pair2_d": round(pair2_d, 4),
        "mean_d": round(mean_d, 4),
        "pct_d": round(pct_d, 3) if pct_d is not None else None,
        "e_ctrl": round(e_ctrl, 4),
        "clears_e_ctrl": clears_e_ctrl,
        "both_pairs_agree": both_agree,
        "both_pairs_improve": both_improve,
        "both_pairs_regress": both_regress,
    }


def compute_abba_summary(
    a1: Dict[str, Any],
    b1: Dict[str, Any],
    b2: Dict[str, Any],
    a2: Dict[str, Any],
) -> Dict[str, Any]:
    metrics = [
        ("base_fps", True),
        ("displayed_fg_fps", True),
        ("p95_ms", False),
        ("p99_ms", False),
        ("d1_obs_p95_ms", False),
        ("lf100_ms", False),
        ("lf250_ms", False),
        ("preparing_ms_mean", False),
        ("sender_busy_ms_mean", False),
        ("sender_minus_gpu_wait_ms", False),
        ("gpu_busy_percent_mean", True),
        ("gpu_idle_ms_mean", False),
    ]
    sections = ["full"] + sorted(
        set((a1.get("strata") or {}).keys())
        & set((b1.get("strata") or {}).keys())
        & set((b2.get("strata") or {}).keys())
        & set((a2.get("strata") or {}).keys())
    )
    summary: Dict[str, Any] = {}
    for sec in sections:
        sec_out: Dict[str, Any] = {}
        for key, higher_is_better in metrics:
            res = compute_abba_metric(
                _extract_metric(a1, sec, key),
                _extract_metric(b1, sec, key),
                _extract_metric(b2, sec, key),
                _extract_metric(a2, sec, key),
                higher_is_better=higher_is_better,
            )
            if res is not None:
                sec_out[key] = res
        summary[sec] = sec_out

    all_valid = all(arm.get("valid", False) for arm in (a1, b1, b2, a2))
    total_pso_misses = sum(int(arm.get("live_pso_misses", 0)) for arm in (a1, b1, b2, a2))
    return {
        "all_arms_valid": all_valid,
        "total_live_pso_misses": total_pso_misses,
        "sections": summary,
    }


def compute_dir_manifest(root: Path) -> Dict[str, str]:
    """Return relative-path -> SHA-256 hex for every regular file under root."""
    if not root.exists():
        raise FileNotFoundError(f"read-only directory not found: {root}")
    manifest: Dict[str, str] = {}
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        filenames.sort()
        for fn in filenames:
            p = Path(dirpath) / fn
            if not p.is_file() or p.is_symlink():
                continue
            rel = p.relative_to(root).as_posix()
            h = hashlib.sha256()
            with p.open("rb") as f:
                while True:
                    chunk = f.read(1 << 20)
                    if not chunk:
                        break
                    h.update(chunk)
            manifest[rel] = h.hexdigest()
    return manifest


def diff_manifests(before: Dict[str, str], after: Dict[str, str]) -> List[str]:
    diffs: List[str] = []
    for k in sorted(set(before) | set(after)):
        if k not in before:
            diffs.append(f"added:{k}")
        elif k not in after:
            diffs.append(f"removed:{k}")
        elif before[k] != after[k]:
            diffs.append(f"modified:{k}")
    return diffs


def check_b1_hard_invariants(
    rc: int,
    score: Dict[str, Any],
    max_pso_misses: int,
    ro_diffs: Sequence[str],
) -> List[str]:
    reasons: List[str] = []
    if rc != 0:
        reasons.append(f"nonzero_exit:{rc}")
    if not score.get("valid", False):
        reasons.append(f"invalid_score:{','.join(score.get('fail_reasons') or ['unknown'])}")
    misses = int(score.get("live_pso_misses", 0))
    if misses > max_pso_misses:
        reasons.append(f"pso_misses:{misses}>{max_pso_misses}")
    if ro_diffs:
        reasons.append(f"ro_dir_modified:{len(ro_diffs)}")
    return reasons


def format_score_report(score: Dict[str, Any]) -> str:
    lines = [
        f"Log: {score['log_path']}  valid={score['valid']}  "
        f"boot_to_world={score.get('boot_to_world_s')}s  world_span={score.get('world_span_s')}s  "
        f"pso_misses={score.get('live_pso_misses')}",
    ]
    if score.get("fail_reasons"):
        lines.append(f"  fail_reasons: {', '.join(score['fail_reasons'])}")

    def fmt_blk(name: str, blk: Dict[str, Any]) -> str:
        tel = blk.get("telemetry") or {}
        bn = tel.get("bottleneck") or "n/a"
        busy = tel.get("gpu_busy_percent_mean")
        idle = tel.get("gpu_idle_ms_mean")
        busy_s = f"gpu_busy={busy:.1f}% idle={idle:.1f}ms ({bn})" if busy is not None and idle is not None else f"bottleneck={bn}"
        return (
            f"  [{name:10s}] base_fps={blk.get('base_fps')}  fg_fps={blk.get('displayed_fg_fps')}  "
            f"p95={blk.get('p95_ms')}ms  p99={blk.get('p99_ms')}ms  "
            f"lf100={blk.get('lf100_count')}({blk.get('lf100_ms')}ms)  {busy_s}"
        )

    if "full" in score:
        lines.append(fmt_blk("full", score["full"]))
    for name, blk in (score.get("strata") or {}).items():
        lines.append(fmt_blk(name, blk))
    return "\n".join(lines)


def format_abba_report(abba: Dict[str, Any]) -> str:
    lines = [
        f"ABBA Summary: all_arms_valid={abba['all_arms_valid']}  "
        f"total_live_pso_misses={abba['total_live_pso_misses']}"
    ]
    for sec, metrics in (abba.get("sections") or {}).items():
        lines.append(f"  === {sec} ===")
        for key in (
            "base_fps",
            "displayed_fg_fps",
            "p95_ms",
            "d1_obs_p95_ms",
            "lf100_ms",
            "preparing_ms_mean",
            "sender_busy_ms_mean",
            "sender_minus_gpu_wait_ms",
            "gpu_busy_percent_mean",
            "gpu_idle_ms_mean",
        ):
            m = metrics.get(key)
            if not m:
                continue
            tag = "CLEAR" if (m["clears_e_ctrl"] and m["both_pairs_agree"]) else "NOISE"
            lines.append(
                f"    {key:24s}: ctrl={m['ctrl_mean']:8.3f}  cand={m['cand_mean']:8.3f}  "
                f"delta={m['mean_d']:+8.3f} ({m['pct_d']:+6.2f}%)  "
                f"E_ctrl={m['e_ctrl']:6.3f}  [{tag}]"
            )
    return "\n".join(lines)


def _cmd_score(args: argparse.Namespace) -> int:
    strata = parse_strata_arg(args.strata)
    result = score_log(
        Path(args.log),
        warmup_s=args.warmup_s,
        max_world_s=args.max_world_s,
        strata=strata,
    )
    print(format_score_report(result))
    if args.json:
        Path(args.json).write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    return 0 if result["valid"] else 1


def _cmd_abba(args: argparse.Namespace) -> int:
    strata = parse_strata_arg(args.strata)
    arms = {}
    for label, path in (("A1", args.a1), ("B1", args.b1), ("B2", args.b2), ("A2", args.a2)):
        arms[label] = score_log(
            Path(path),
            warmup_s=args.warmup_s,
            max_world_s=args.max_world_s,
            strata=strata,
        )
    abba = compute_abba_summary(arms["A1"], arms["B1"], arms["B2"], arms["A2"])
    payload = {"arms": arms, "abba": abba}
    print(format_abba_report(abba))
    if args.json:
        Path(args.json).write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return 0 if abba["all_arms_valid"] else 1


def _run_arm_command(
    cmd: str,
    log_path: Path,
    extra_env: Dict[str, str],
    timeout_s: Optional[int],
) -> Tuple[int, float]:
    env = os.environ.copy()
    env.update(extra_env)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    t0 = time.monotonic()
    with log_path.open("wb") as out:
        proc = subprocess.run(
            shlex.split(cmd),
            stdout=out,
            stderr=subprocess.STDOUT,
            env=env,
            timeout=timeout_s,
        )
    return proc.returncode, time.monotonic() - t0


def _cmd_run(args: argparse.Namespace) -> int:
    strata = parse_strata_arg(args.strata)
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    ro_dirs = [Path(p) for p in (args.ro_dir or [])]
    baseline_manifests = {str(p): compute_dir_manifest(p) for p in ro_dirs}

    schedule = [
        ("A1", args.ctrl_cmd),
        ("B1", args.cand_cmd),
        ("B2", args.cand_cmd),
        ("A2", args.ctrl_cmd),
    ]
    arm_results: Dict[str, Any] = {}
    early_aborted = False
    abort_reasons: List[str] = []

    for label, cmd in schedule:
        arm_dir = out_dir / label
        log_path = arm_dir / "run.log"
        extra_env: Dict[str, str] = {"VICTORY_BENCH_DIR": str(arm_dir)}
        if args.world_seconds is not None:
            extra_env["VICTORY_BENCH_WORLD_SECONDS"] = str(args.world_seconds)
        if args.fast_enter:
            extra_env["VICTORY_BENCH_FAST_ENTER"] = "1"

        rc, wall_s = _run_arm_command(cmd, log_path, extra_env, args.timeout_s)
        ro_diffs: List[str] = []
        for p in ro_dirs:
            diffs = diff_manifests(baseline_manifests[str(p)], compute_dir_manifest(p))
            ro_diffs.extend(f"{p.name}:{d}" for d in diffs)

        sc = score_log(
            log_path,
            warmup_s=args.warmup_s,
            max_world_s=args.world_seconds,
            strata=strata,
        )
        sc["exit_code"] = rc
        sc["wall_s"] = round(wall_s, 2)
        sc["ro_diffs"] = ro_diffs
        arm_results[label] = sc
        print(f"[{label}] rc={rc} wall={wall_s:.1f}s")
        print(format_score_report(sc))

        if ro_diffs:
            abort_reasons = [f"ro_dir_modified_on_{label}:{','.join(ro_diffs[:5])}"]
            early_aborted = True
            break

        if label == "B1" and not args.no_early_abort:
            reasons = check_b1_hard_invariants(rc, sc, args.max_pso_misses, ro_diffs)
            if reasons:
                early_aborted = True
                abort_reasons = reasons
                print(
                    f"[EARLY ABORT] B1 failed hard invariant(s): {', '.join(reasons)}; "
                    "skipping B2 and A2.",
                    file=sys.stderr,
                )
                break

    payload: Dict[str, Any] = {
        "early_aborted": early_aborted,
        "abort_reasons": abort_reasons,
        "arms": arm_results,
        "abba": None,
    }
    if not early_aborted and all(k in arm_results for k in ("A1", "B1", "B2", "A2")):
        abba = compute_abba_summary(
            arm_results["A1"], arm_results["B1"], arm_results["B2"], arm_results["A2"]
        )
        payload["abba"] = abba
        print(format_abba_report(abba))

    summary_path = out_dir / "abba_summary.json"
    summary_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    if early_aborted:
        return 2
    return 0 if (payload["abba"] and payload["abba"]["all_arms_valid"]) else 1


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Portable A-B-B-A benchmark scorer, bottleneck analyzer, and runner."
    )
    sub = p.add_subparsers(dest="subcmd", required=True)

    p_score = sub.add_parser("score", help="Score a single victory.exe run log.")
    p_score.add_argument("log", help="Path to victory.exe log file.")
    p_score.add_argument("--warmup-s", type=float, default=15.0, help="Initial world seconds skipped.")
    p_score.add_argument("--max-world-s", type=float, default=None, help="Optional upper world-time cap.")
    p_score.add_argument(
        "--strata",
        default=None,
        help="Comma-separated name:start[:end] windows in world seconds (e.g. indoor:15:105,storm:105:150).",
    )
    p_score.add_argument("--json", default=None, help="Write structured JSON result to this path.")
    p_score.set_defaults(func=_cmd_score)

    p_abba = sub.add_parser("abba", help="Compute A1/B1/B2/A2 paired deltas and E_ctrl noise floor.")
    p_abba.add_argument("--a1", required=True, help="Control arm A1 log.")
    p_abba.add_argument("--b1", required=True, help="Candidate arm B1 log.")
    p_abba.add_argument("--b2", required=True, help="Candidate arm B2 log.")
    p_abba.add_argument("--a2", required=True, help="Control arm A2 log.")
    p_abba.add_argument("--warmup-s", type=float, default=15.0)
    p_abba.add_argument("--max-world-s", type=float, default=None)
    p_abba.add_argument("--strata", default=None)
    p_abba.add_argument("--json", default=None)
    p_abba.set_defaults(func=_cmd_abba)

    p_run = sub.add_parser("run", help="Execute a 4-arm A-B-B-A run with fail-closed guards.")
    p_run.add_argument("--ctrl-cmd", required=True, help="Shell command for control arms A1/A2.")
    p_run.add_argument("--cand-cmd", required=True, help="Shell command for candidate arms B1/B2.")
    p_run.add_argument("--out-dir", required=True, help="Directory for arm logs and abba_summary.json.")
    p_run.add_argument("--world-seconds", type=int, default=None, help="Pass VICTORY_BENCH_WORLD_SECONDS.")
    p_run.add_argument("--fast-enter", action="store_true", help="Pass VICTORY_BENCH_FAST_ENTER=1.")
    p_run.add_argument("--warmup-s", type=float, default=15.0)
    p_run.add_argument("--strata", default=None)
    p_run.add_argument("--timeout-s", type=int, default=900)
    p_run.add_argument("--max-pso-misses", type=int, default=0)
    p_run.add_argument("--no-early-abort", action="store_true")
    p_run.add_argument(
        "--ro-dir",
        action="append",
        help="Read-only directory (e.g. saves or shader cache) verified via SHA-256 before/after each arm.",
    )
    p_run.set_defaults(func=_cmd_run)
    return p


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
