#!/usr/bin/env python3
"""High-speed driving, area-loading, texture, and flicker audit for VIctory logs.

Usage:
    tools/drive-audit.py <play.log> <samples.csv|-> <go-UTC>

Reads one gameplay session from <go-UTC> until the last gameplay frame window
(excluding the post-play menu where draws <= 1000 or fps > 75) and prints:
  1. High-speed driving & area-loading summary (1-min progression, steady vs
     area-load bursts, per-frame 1% / 0.1% lows when VICTORY_PRESENT_TIMING=1).
  2. Unified 5 s timeline (fps, norm@9500, gwait, prep, dstorage MB/s, host
     allocs/s, VRAM free, staging, written_to_shown, GPU/mem busy).
  3. Worst hitch seconds (longest_ms >= 60 ms) correlated with concurrent
     dstorage bursts, host list allocator churn, RADV lock holds & page moves,
     guards' lock waits, submission waits, and picked_textures stalls.
  4. Texture streaming & eviction audit (texture_late deltas + >50 ms windows,
     ahead uploads, queue backlog, VRAM eviction churn, picked_textures phases).
  5. Flickering & visual-integrity audit (lazy pages late reveals / unmapped
     reads, RADV demand reveals, zero-read texture uploads, unmapped/null slots,
     stand-in records, depth twin misses, missing pipelines, WARN/ERROR summary).
"""

from __future__ import annotations

import csv
import re
import statistics as st
import sys
from dataclasses import dataclass, field
from datetime import datetime
from typing import Dict, List, Optional, Tuple

ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
TS_RE = re.compile(r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z)")
KV_RE = re.compile(r"(\w+)=([-0-9.]+)")


def parse_ts(s: str) -> datetime:
    s = s.rstrip("Z")
    if "." in s:
        base, frac = s.split(".", 1)
        frac = (frac + "000000")[:6]
        s = f"{base}.{frac}"
    return datetime.fromisoformat(s)


def pct(vals: List[float], p: float) -> float:
    if not vals:
        return 0.0
    xs = sorted(vals)
    idx = min(len(xs) - 1, max(0, int(round((len(xs) - 1) * p / 100.0))))
    return xs[idx]


def fnum(m: Optional[re.Match], group: int = 1, default: float = 0.0) -> float:
    return float(m.group(group)) if m else default


def inum(m: Optional[re.Match], group: int = 1, default: int = 0) -> int:
    return int(m.group(group)) if m else default


@dataclass
class FrameWin:
    ts: str
    dt: datetime
    fps: float
    frame_ms: float
    prep_ms: float
    copy_ms: float
    tex_ms: float
    tex_mb: float
    gwait_ms: float
    draws: float
    dropped: float

    @property
    def norm9500(self) -> float:
        return self.frame_ms + (9500.0 - self.draws) * 0.0012


@dataclass
class ClockSec:
    ts: str
    dt: datetime
    idle_ms: float
    busy_pct: float
    idle_behind: float
    stood_ms: float
    frames: float
    frame_ms: float
    longest_ms: float
    over45: int
    over60: int
    over80: int
    over100: int


@dataclass
class RadvMove:
    ts: str
    dt: datetime
    secs: float
    pages: int
    copies: int
    frames_ms: float
    map_ms: float
    point_ms: float
    settle_ms: float
    gem_va: int
    replicated: int
    collapsed: int


@dataclass
class RadvLock:
    ts: str
    dt: datetime
    raw: str
    max_wait: Tuple[str, float]
    max_hold: Tuple[str, float]


@dataclass
class DstorageWin:
    ts: str
    dt: datetime
    secs: float
    requests: int
    mb_per_s: float
    busy_workers: float
    reading_workers: float
    staging_waits: int
    bcpack_mb: int
    bcpack_workers: float
    waiting: int


@dataclass
class Sample:
    dt: datetime
    gpu_busy: float
    mem_busy: float
    power_w: float
    sclk_mhz: float
    mclk_mhz: float


def load_samples(path: str, go_dt: datetime, end_dt: datetime) -> List[Sample]:
    if not path or path == "-":
        return []
    out: List[Sample] = []
    try:
        with open(path, newline="") as f:
            for row in csv.DictReader(f):
                try:
                    dt = parse_ts(row["utc"])
                except Exception:
                    continue
                if go_dt <= dt <= end_dt:
                    out.append(
                        Sample(
                            dt=dt,
                            gpu_busy=float(row.get("gpu_busy", 0)),
                            mem_busy=float(row.get("mem_busy", 0)),
                            power_w=float(row.get("power_w", 0)),
                            sclk_mhz=float(row.get("sclk_mhz", 0)),
                            mclk_mhz=float(row.get("mclk_mhz", 0)),
                        )
                    )
    except FileNotFoundError:
        pass
    return out


def parse_radv_lock(ts: str, dt: datetime, line: str) -> RadvLock:
    # e.g. "a map 50611 454.7 88.5 (36.2 1.2); an unmap ..."
    pat = re.compile(
        r"([a-zA-Z' ]+?)\s+\d+\s+[0-9.]+\s+[0-9.]+\s+\(([0-9.]+)\s+([0-9.]+)\)"
    )
    max_w = ("none", 0.0)
    max_h = ("none", 0.0)
    body = line.split("ms);", 1)[-1]
    body = body.split("; of the maps", 1)[0]
    for m in pat.finditer(body):
        who = m.group(1).strip(" ;")
        w, h = float(m.group(2)), float(m.group(3))
        if w > max_w[1]:
            max_w = (who, w)
        if h > max_h[1]:
            max_h = (who, h)
    return RadvLock(ts=ts, dt=dt, raw=line, max_wait=max_w, max_hold=max_h)


def main() -> None:
    if len(sys.argv) < 4:
        sys.exit(f"usage: {sys.argv[0]} <play.log> <samples.csv|-> <go-UTC>")

    log_path, samples_path, go_arg = sys.argv[1], sys.argv[2], sys.argv[3]
    go_ts = go_arg if go_arg.endswith("Z") else go_arg + "Z"
    go_dt = parse_ts(go_ts)

    with open(log_path, errors="replace") as f:
        raw_lines = [ANSI_RE.sub("", l.rstrip("\n")) for l in f]

    # Attach timestamp to every line (un-timestamped radv/stderr lines inherit last UTC ts)
    dated: List[Tuple[int, Optional[str], Optional[datetime], str]] = []
    last_ts: Optional[str] = None
    last_dt: Optional[datetime] = None
    for lineno, line in enumerate(raw_lines, 1):
        m = TS_RE.match(line)
        if m:
            last_ts = m.group(1)
            last_dt = parse_ts(last_ts)
        dated.append((lineno, last_ts, last_dt, line))

    # First pass: collect gameplay frame windows after go (stop before menu: draws <= 1000 or fps > 75)
    frames: List[FrameWin] = []
    for _, ts, dt, line in dated:
        if not dt or dt < go_dt:
            continue
        if "INFO stats: frame " in line:
            kv = {k: float(v) for k, v in KV_RE.findall(line)}
            draws = kv.get("draws", 0.0)
            fps = kv.get("fps", 0.0)
            if draws <= 1000.0 or fps > 75.0:
                if frames:
                    break
                continue
            frames.append(
                FrameWin(
                    ts=ts or "",
                    dt=dt,
                    fps=fps,
                    frame_ms=kv.get("frame_ms", 0.0),
                    prep_ms=kv.get("preparing_ms", 0.0),
                    copy_ms=kv.get("copy_ms", 0.0),
                    tex_ms=kv.get("texture_ms", 0.0),
                    tex_mb=kv.get("texture_mb", 0.0),
                    gwait_ms=kv.get("gpu_wait_ms", 0.0),
                    draws=draws,
                    dropped=kv.get("dropped", 0.0),
                )
            )

    if not frames:
        sys.exit(f"no gameplay frame windows found after {go_arg}")

    end_dt = frames[-1].dt
    end_ts = frames[-1].ts
    dur_s = (end_dt - go_dt).total_seconds()

    # Second pass: collect all telemetry (both pre-go baselines for cumulative counters & in-play events)
    startup_notes: List[str] = []
    clocks: List[ClockSec] = []
    presents_us: List[Tuple[datetime, float, float]] = []  # (dt, interval_ms, blocked_ms)
    dstorage: List[DstorageWin] = []
    allocs: List[Tuple[datetime, float, float, float]] = []  # (dt, made, new_lists, dropped)
    thin_cpu: List[Tuple[datetime, float, float]] = []  # (dt, ms, lists)
    prep_split: List[Tuple[datetime, float, float, float, float, float]] = []  # (dt, flights, steps, refreshes, heaps, send)
    sub_waits: List[Tuple[datetime, float, float, float]] = []  # (dt, wait_ms, air256_ms, read_ms)
    guards_max: List[Tuple[datetime, float, float]] = []  # (dt, max_wait, max_make)
    vram_pts: List[Tuple[datetime, int, int, int, int, int, int, float, float]] = []  # (dt, free_blk, pool, stg, vram, vbud, sh, look_mean, look_max)
    tex_blocks: List[Tuple[datetime, int, int, int, int, int, int]] = []  # (dt, alive, given_back, ev_cnt, ev_mb, in_free, found_none)
    tex_queue: List[Tuple[datetime, int, int, int, int, int, int, int, int, int]] = []  # (dt, slots, due, oldest_f, wait_mem, partial, not_all_mapped, no_first_page, stale, made_null)
    draws_line: List[Tuple[datetime, int, int, int, int, int, int]] = []  # (dt, being_made, uploaded_mb, unmapped_pass, zero_reads, zero_filled, depth_not_back)
    ahead_pts: List[Tuple[datetime, int, int, float, int, int, int]] = []  # (dt, n, mb, mean_ms, longest, turned_down, waited)
    picked_pts: List[Tuple[datetime, Dict[str, float], List[float], List[float], List[float]]] = []
    records_pts: List[Tuple[datetime, float, float, float, float, float]] = []  # (dt, given_away, stood_in, not_made, outside_reach, no_mem)
    residency_pre: Optional[str] = None
    residency_end: Optional[str] = None
    residency_pts: List[Tuple[datetime, int, int, int, int, float]] = []  # (dt, free_mb, up, seen_only, down_touch, move_s)
    radv_moves: List[RadvMove] = []
    radv_locks: List[RadvLock] = []
    radv_card: List[Tuple[datetime, int, int, int, int]] = []  # (dt, written, not_shown, shown_read, unmaps_left)
    lazy_pts: List[Tuple[datetime, int, int, int, int, int, int, int, int]] = []  # (dt, mapped, shown_now, at_once, not_shown, first_read, unmap_neither, under15ms, stop_unmapped)
    tex_late: Dict[str, List[Tuple[datetime, str, int, float]]] = {}
    placed_other_view: List[Tuple[datetime, int]] = []
    slots_while_ran: List[Tuple[datetime, int]] = []
    unripe_count = 0
    warns: Dict[str, List[Tuple[str, str]]] = {}
    errors: List[Tuple[str, str]] = []
    slow_copies: List[str] = []

    for lineno, ts, dt, line in dated:
        if any(
            k in line
            for k in [
                "staging pool: emptied blocks linger policy",
                "pipelines known,",
                "tight alignment tier",
                "contiguous VRAM (2 MiB pages)",
                "card_mb_for_title=",
                "range allocator:",
                "VICTORY_SSBO_VECTORIZE",
                "VICTORY_ONWARD_MB",
                "onward of a root view",
            ]
        ):
            if "mb=0" not in line:
                startup_notes.append(f"L{lineno}: {line}")

        if "a second and more" in line:
            slow_copies.append(f"L{lineno}: {line}")

        if not dt or dt > end_dt:
            continue

        in_play = dt >= go_dt

        if in_play and " ERROR " in line:
            errors.append((ts or "", line))
        elif in_play and " WARN " in line:
            sig = re.sub(r"0x[0-9a-fA-F]+|\d+", "N", line[30:130])
            warns.setdefault(sig, []).append((ts or "", line))

        if "textures cut from blocks made while lists ran" in line and in_play:
            m = re.search(r":\s*(\d+)", line)
            if m:
                unripe_count = max(unripe_count, int(m.group(1)))

        # Cumulative counters: record both pre-go (for baseline) and in-play
        if "stats: texture_late " in line:
            m = re.search(r'kind="([^"]+)"\s+n=(\d+)\s+mean_ms=([0-9.]+)', line)
            if m:
                tex_late.setdefault(m.group(1), []).append(
                    (dt, ts or "", int(m.group(2)), float(m.group(3)))
                )
            continue

        if "page residency:" in line:
            if not in_play:
                residency_pre = line
            else:
                residency_end = line
            m_free = re.search(r"(\d+) MB of the card free", line)
            m_up = re.search(r"since the start (\d+) pages moved up \((\d+) of them seen", line)
            m_dt = re.search(r"(\d+) down when the processor touched", line)
            m_mv = re.search(r"([0-9.]+) s moving", line)
            residency_pts.append(
                (dt, inum(m_free), inum(m_up, 1), inum(m_up, 2), inum(m_dt), fnum(m_mv))
            )
            continue

        if "victory_gpu::um: lazy pages:" in line:
            m1 = re.search(r"(\d+) mapped in the table.*?(\d+) of the mapped shown to the card, since the start (\d+) at once, (\d+) not, (\d+) of those when first read", line)
            m2 = re.search(r"(\d+) neither, and (\d+) were mapped under 15 ms", line)
            m3 = re.search(r"(\d+) copies stopped at an unmapped page", line)
            if m1:
                lazy_pts.append(
                    (dt, int(m1.group(1)), int(m1.group(2)), int(m1.group(3)), int(m1.group(4)), int(m1.group(5)), inum(m2, 1), inum(m2, 2), inum(m3))
                )
            continue

        if "radv/amdgpu: unified memory on the card:" in line:
            m = re.search(r"(\d+) ranges written, \d+ already there, (\d+) unmaps left as they were, (\d+) maps not shown, (\d+) of them shown when read", line)
            if m:
                radv_card.append((dt, int(m.group(1)), int(m.group(3)), int(m.group(4)), int(m.group(2))))
            continue

        if "textures picked by index, the queue:" in line:
            m1 = re.search(r"the queue: (\d+) slots, (\d+) of them due \(the oldest written (\d+) frames ago\), (\d+) waiting for their memory, (\d+) uploaded in part", line)
            m2 = re.search(r"(\d+) uploads of textures not all mapped \((\d+) of them without their first page\)", line)
            m3 = re.search(r"(\d+) slots made stale", line)
            m4 = re.search(r"(\d+) made slots found unmapped and made null", line)
            if m1:
                tex_queue.append(
                    (dt, int(m1.group(1)), int(m1.group(2)), int(m1.group(3)), int(m1.group(4)), int(m1.group(5)), inum(m2, 1), inum(m2, 2), inum(m3), inum(m4))
                )
            continue

        if "draws without a host pipeline:" in line:
            m1 = re.search(r"draws without a host pipeline: (\d+) being made", line)
            m2 = re.search(r"uploaded so far \((\d+) MB\), \d+ waiting, (\d+) passed over unmapped, (\d+) uploaded from memory that read all zeros \((\d+) of them filled later\)", line)
            m3 = re.search(r"(\d+) times not given back to a twin", line)
            if m1 and m2:
                draws_line.append(
                    (dt, int(m1.group(1)), int(m2.group(1)), int(m2.group(2)), int(m2.group(3)), int(m2.group(4)), inum(m3))
                )
            continue

        if "texture blocks:" in line and "host copies let go" in line:
            m1 = re.search(r"texture blocks: (\d+) alive.*?(\d+) given back to the card", line)
            m2 = re.search(r"(\d+) for room or age \((\d+) MB\)", line)
            m3 = re.search(r"since the start (\d+) textures put in free space of blocks already made, (\d+) found none", line)
            if m1 and m2:
                tex_blocks.append(
                    (dt, int(m1.group(1)), int(m1.group(2)), int(m2.group(1)), int(m2.group(2)), inum(m3, 1), inum(m3, 2))
                )
            continue

        if "textures uploaded ahead of the lists, since the start:" in line:
            m = re.search(r"since the start: (\d+), (\d+) MB, ([0-9.]+) ms from the asking until they were there, the longest (\d+); (\d+) turned down, (\d+) waited for by lists", line)
            if m:
                ahead_pts.append(
                    (dt, int(m.group(1)), int(m.group(2)), float(m.group(3)), int(m.group(4)), int(m.group(5)), int(m.group(6)))
                )
            continue

        if "slots of textures made while lists sent before them ran" in line:
            m = re.search(r"since the start: (\d+)", line)
            if m:
                slots_while_ran.append((dt, int(m.group(1))))
            continue

        if "placed texture views:" in line and "writes of another view" in line:
            m = re.search(r"placed texture views: (\d+) writes of another view", line)
            if m:
                placed_other_view.append((dt, int(m.group(1))))
            continue

        # In-play only periodic lines below
        if not in_play:
            continue

        if "INFO stats: clock " in line:
            kv = {k: float(v) for k, v in KV_RE.findall(line)}
            clocks.append(
                ClockSec(
                    ts=ts or "",
                    dt=dt,
                    idle_ms=kv.get("idle_ms", 0.0),
                    busy_pct=kv.get("busy_percent", 0.0),
                    idle_behind=kv.get("idle_behind_us_ms", 0.0),
                    stood_ms=kv.get("stood_ms", 0.0),
                    frames=kv.get("frames", 0.0),
                    frame_ms=kv.get("frame_ms", 0.0),
                    longest_ms=kv.get("longest_ms", 0.0),
                    over45=int(kv.get("over45", 0)),
                    over60=int(kv.get("over60", 0)),
                    over80=int(kv.get("over80", 0)),
                    over100=int(kv.get("over100", 0)),
                )
            )
        elif "present timing" in line and 'kind="real"' in line and "status=0 " in line:
            m_iv = re.search(r"interval_us=Some\((\d+)\)", line)
            m_bl = re.search(r"blocked_us=(\d+)", line)
            if m_iv:
                presents_us.append((dt, int(m_iv.group(1)) / 1000.0, inum(m_bl) / 1000.0))
        elif "dstorage: last " in line:
            m_s = re.search(r"last ([0-9.]+) s", line)
            kv = {k: float(v) for k, v in KV_RE.findall(line)}
            dstorage.append(
                DstorageWin(
                    ts=ts or "",
                    dt=dt,
                    secs=fnum(m_s),
                    requests=int(kv.get("requests", 0)),
                    mb_per_s=kv.get("mb_per_s", 0.0),
                    busy_workers=kv.get("busy_workers", 0.0),
                    reading_workers=kv.get("reading_workers", 0.0),
                    staging_waits=int(kv.get("staging_waits", 0)),
                    bcpack_mb=int(kv.get("bcpack_mb", 0)),
                    bcpack_workers=kv.get("bcpack_workers", 0.0),
                    waiting=int(kv.get("waiting", 0)),
                )
            )
        elif "host command allocators a second" in line:
            m = re.search(r"made ([0-9.]+) \(new host lists ([0-9.]+).*?host lists dropped ([0-9.]+)", line)
            if m:
                allocs.append((dt, float(m.group(1)), float(m.group(2)), float(m.group(3))))
        elif "list calls translated by threads of ours per frame:" in line:
            m = re.search(r"in ([0-9.]+) ms \(all threads\), ([0-9.]+) lists", line)
            if m:
                thin_cpu.append((dt, float(m.group(1)), float(m.group(2))))
        elif "preparing per frame, the submitting thread:" in line:
            m = re.search(
                r"([0-9.]+) waiting for flights.*?([0-9.]+) in the lists' steps \(refreshes ([0-9.]+).*?([0-9.]+) waiting for the heaps' records, ([0-9.]+) sending the lists",
                line,
            )
            if m:
                prep_split.append(
                    (dt, float(m.group(1)), float(m.group(2)), float(m.group(3)), float(m.group(4)), float(m.group(5)))
                )
        elif "submissions sent ahead per frame:" in line:
            m = re.search(
                r"waits for their landing [0-9.]+ \(([0-9.]+) ms\).*?title memory read [0-9.]+ \(([0-9.]+) ms.*?256 lists in the air [0-9.]+ \(([0-9.]+) ms\)",
                line,
            )
            if m:
                sub_waits.append((dt, float(m.group(1)), float(m.group(3)), float(m.group(2))))
        elif "the guards' lock per frame," in line:
            waits = [float(x) for x in re.findall(r"\(([0-9.]+)\s+[0-9.]+\)", line)]
            m_mk = re.search(r"making the page before it \(longest ([0-9.]+)\)", line)
            guards_max.append((dt, max(waits) if waits else 0.0, fnum(m_mk)))
        elif "textures from the first level viewed, since the start:" in line:
            m = re.search(
                r"(\d+) MB of texture blocks free \(pool (\d+) MB, staging (\d+) MB, vram (\d+)/(\d+) MB, shared (\d+) MB\); \d+ looks for textures to let go, ([0-9.]+) ms each, the longest ([0-9.]+)",
                line,
            )
            if m:
                vram_pts.append(
                    (
                        dt,
                        int(m.group(1)),
                        int(m.group(2)),
                        int(m.group(3)),
                        int(m.group(4)),
                        int(m.group(5)),
                        int(m.group(6)),
                        float(m.group(7)),
                        float(m.group(8)),
                    )
                )
        elif "stats: picked_textures " in line:
            kv = {k: float(v) for k, v in KV_RE.findall(line)}
            m_lw = re.search(r"longest_lock_wait_ms=([0-9.,]+)", line)
            m_pp = re.search(r"longest_print_parts_ms=([0-9.,]+)", line)
            m_ph = re.search(r"phase_longest_ms=([0-9.,]+)", line)
            lw = [float(x) for x in m_lw.group(1).split(",")] if m_lw else []
            pp = [float(x) for x in m_pp.group(1).split(",")] if m_pp else []
            ph = [float(x) for x in m_ph.group(1).split(",")] if m_ph else []
            picked_pts.append((dt, kv, lw, pp, ph))
        elif "records per frame:" in line:
            m = re.search(
                r"([0-9.]+) named a view slot given away.*?([0-9.]+) stood in for by what their slot showed.*?(\d+) not made yet.*?outside the card's reach: (\d+) copied.*?([0-9.]+) views by number not made for want of their memory",
                line,
            )
            if m:
                records_pts.append(
                    (dt, float(m.group(1)), float(m.group(2)), float(m.group(3)), float(m.group(4)), float(m.group(5)))
                )
        elif "radv/amdgpu: unified memory page moves in " in line:
            m = re.search(
                r"in ([0-9.]+) s: (\d+) pages in (\d+) copies; ms taking frames ([0-9.]+), waiting for a copy slot [0-9.]+, mapping frames in the aperture ([0-9.]+), waiting to hold off title submits [0-9.]+, pointing GPU addresses at the new frames ([0-9.]+), submitting copies [0-9.]+, waiting in settle ([0-9.]+); (\d+) GEM_VA calls; (\d+) pages given a copy on the card beside their own frame, (\d+) such copies taken away",
                line,
            )
            if m:
                radv_moves.append(
                    RadvMove(
                        ts=ts or "",
                        dt=dt,
                        secs=float(m.group(1)),
                        pages=int(m.group(2)),
                        copies=int(m.group(3)),
                        frames_ms=float(m.group(4)),
                        map_ms=float(m.group(5)),
                        point_ms=float(m.group(6)),
                        settle_ms=float(m.group(7)),
                        gem_va=int(m.group(8)),
                        replicated=int(m.group(9)),
                        collapsed=int(m.group(10)),
                    )
                )
        elif "radv/amdgpu: unified memory lock, by who takes it:" in line:
            radv_locks.append(parse_radv_lock(ts or "", dt, line))

    samples = load_samples(samples_path, go_dt, end_dt)

    # Helper: nearest event within +/- window_s seconds
    def within(seq, target_dt: datetime, half_s: float):
        return [x for x in seq if abs((x.dt - target_dt).total_seconds()) <= half_s]

    def within_t(seq, target_dt: datetime, half_s: float):
        return [x for x in seq if abs((x[0] - target_dt).total_seconds()) <= half_s]

    # Compute per-5s-interval written_to_shown means for timeline & burst tagging
    wts_intervals: List[Tuple[datetime, str, int, float]] = []
    if "written_to_shown" in tex_late:
        all_wts = tex_late["written_to_shown"]
        pre = [x for x in all_wts if x[0] < go_dt]
        in_w = [x for x in all_wts if x[0] >= go_dt]
        prev = pre[-1] if pre else (in_w[0] if in_w else None)
        for cur in in_w:
            if prev is None or cur is prev:
                prev = cur
                continue
            dn = cur[2] - prev[2]
            dm = (cur[2] * cur[3] - prev[2] * prev[3]) / dn if dn > 0 else 0.0
            wts_intervals.append((cur[0], cur[1], dn, dm))
            prev = cur

    print("=" * 84)
    print(f"HIGH-SPEED DRIVE & STREAMING AUDIT: {log_path}")
    print(f"Window: {go_ts} .. {end_ts} ({dur_s:.1f} s, {len(frames)} x 5s windows, {len(clocks)} clock secs)")
    print("=" * 84)

    if startup_notes:
        print("\n[0] STARTUP CONFIG & POLICIES")
        for note in startup_notes[:12]:
            print(f"  {note}")

    # --- SECTION 1: PERFORMANCE SUMMARY & 1-MINUTE PROGRESSION ---
    print("\n[1] PERFORMANCE & AREA-LOAD SUMMARY")
    fps_all = [f.fps for f in frames]
    fms_all = [f.frame_ms for f in frames]
    nrm_all = [f.norm9500 for f in frames]
    drw_all = [f.draws for f in frames]
    prp_all = [f.prep_ms for f in frames]
    gw_all = [f.gwait_ms for f in frames]
    w10_n = max(1, len(frames) // 10)
    worst10 = st.mean(sorted(fps_all)[:w10_n])
    print(
        f"  Overall ({len(frames)} w): fps mean {st.mean(fps_all):.2f} / med {st.median(fps_all):.2f} "
        f"(worst-10% {worst10:.1f}, min {min(fps_all):.1f}, max {max(fps_all):.1f})"
    )
    print(
        f"  frame_ms: mean {st.mean(fms_all):.2f} / med {st.median(fms_all):.2f} | "
        f"norm@9500: mean {st.mean(nrm_all):.2f} / med {st.median(nrm_all):.2f} | "
        f"draws {st.mean(drw_all):.0f} | prep {st.mean(prp_all):.2f} ms | gwait {st.mean(gw_all):.2f} ms"
    )
    if samples:
        print(
            f"  GPU sysfs ({len(samples)}): busy {st.mean(s.gpu_busy for s in samples):.1f}% "
            f"(med {st.median(s.gpu_busy for s in samples):.0f}%), mem {st.mean(s.mem_busy for s in samples):.1f}%, "
            f"power {st.mean(s.power_w for s in samples):.1f} W, sclk {st.mean(s.sclk_mhz for s in samples):.0f} MHz"
        )

    # Clock-line frame counts & gaps
    tot_f = sum(int(round(c.frames)) for c in clocks)
    o45 = sum(c.over45 for c in clocks)
    o60 = sum(c.over60 for c in clocks)
    o80 = sum(c.over80 for c in clocks)
    o100 = sum(c.over100 for c in clocks)
    max_long = max((c.longest_ms for c in clocks), default=0.0)
    gaps = []
    max_gap = 0.0
    for a, b in zip(clocks, clocks[1:]):
        g = (b.dt - a.dt).total_seconds()
        if g > max_gap:
            max_gap = g
        if g > 1.4:
            gaps.append((b.ts[11:19], g))
    print(
        f"  Long frames ({tot_f} f): >=45ms {o45} ({100*o45/max(1,tot_f):.2f}%) | "
        f">=60ms {o60} ({100*o60/max(1,tot_f):.2f}%) | >=80ms {o80} ({100*o80/max(1,tot_f):.2f}%) | "
        f">=100ms {o100} ({100*o100/max(1,tot_f):.2f}%) | max {max_long:.1f} ms"
    )
    print(
        f"  Clock health: busy {st.mean(c.busy_pct for c in clocks):.1f}%, "
        f"idle_behind mean {st.mean(c.idle_behind for c in clocks):.3f} / max {max((c.idle_behind for c in clocks), default=0):.2f} ms, "
        f"max gap {max_gap:.2f} s, gaps>1.4s={len(gaps)} {gaps[:5]}"
    )

    if presents_us:
        ivs = [p[1] for p in presents_us]
        ivs_s = sorted(ivs, reverse=True)
        n1 = max(1, len(ivs) // 100)
        n01 = max(1, len(ivs) // 1000)
        low1 = 1000.0 / st.mean(ivs_s[:n1])
        low01 = 1000.0 / st.mean(ivs_s[:n01])
        print(
            f"  Present timing ({len(ivs)} real frames): p50 {pct(ivs,50):.2f} | p95 {pct(ivs,95):.2f} | "
            f"p99 {pct(ivs,99):.2f} | p99.9 {pct(ivs,99.9):.2f} | max {max(ivs):.1f} ms | "
            f"1% low {low1:.1f} fps | 0.1% low {low01:.1f} fps"
        )
    else:
        print("  Present timing: off (pass VICTORY_PRESENT_TIMING=1 for exact 1% / 0.1% lows)")

    # Draw buckets
    buckets = [(6000, 8000), (8000, 10000), (10000, 12000), (12000, 15000)]
    b_parts = []
    for lo, hi in buckets:
        xs = [f.fps for f in frames if lo <= f.draws < hi]
        if xs:
            b_parts.append(f"[{lo//1000}-{hi//1000}k]: {st.mean(xs):.1f} fps ({len(xs)}w)")
    if b_parts:
        print("  Draw buckets: " + " | ".join(b_parts))

    # 1-minute progression (catches progressive degradation / VRAM pressure / throttling over 4 min)
    print("\n  1-minute progression (detects escalating streaming / VRAM / thermal pressure):")
    print("  Min | Win |   fps | norm9500 | draws | prep  | gwait | >=60 | max_ms | dsto MB/s | alloc/s | wts ms | VRAM free")
    n_mins = max(1, int((dur_s + 59) // 60))
    for m_idx in range(n_mins):
        lo_s, hi_s = m_idx * 60.0, (m_idx + 1) * 60.0
        mf = [f for f in frames if lo_s <= (f.dt - go_dt).total_seconds() < hi_s]
        if not mf:
            continue
        mc = [c for c in clocks if lo_s <= (c.dt - go_dt).total_seconds() < hi_s]
        md = [d for d in dstorage if lo_s <= (d.dt - go_dt).total_seconds() < hi_s]
        ma = [a for a in allocs if lo_s <= (a[0] - go_dt).total_seconds() < hi_s]
        mw = [w for w in wts_intervals if lo_s <= (w[0] - go_dt).total_seconds() < hi_s]
        mr = [r for r in residency_pts if lo_s <= (r[0] - go_dt).total_seconds() < hi_s]
        d_mb = st.mean(d.mb_per_s for d in md) if md else 0.0
        a_rt = st.mean(a[1] for a in ma) if ma else 0.0
        wts_m = (sum(w[2] * w[3] for w in mw) / sum(w[2] for w in mw)) if sum(w[2] for w in mw) > 0 else 0.0
        vfree = f"{mr[-1][1]}M" if mr else "-"
        print(
            f"   M{m_idx+1} | {len(mf):3d} | {st.mean(f.fps for f in mf):5.1f} | "
            f"{st.mean(f.norm9500 for f in mf):8.2f} | {st.mean(f.draws for f in mf):5.0f} | "
            f"{st.mean(f.prep_ms for f in mf):5.2f} | {st.mean(f.gwait_ms for f in mf):5.2f} | "
            f"{sum(c.over60 for c in mc):4d} | {max((c.longest_ms for c in mc), default=0):6.1f} | "
            f"{d_mb:9.1f} | {a_rt:7.1f} | {wts_m:6.1f} | {vfree:>9s}"
        )

    # Steady vs Area-Load Burst classification per 5s window
    steady_w, burst_w = [], []
    timeline_rows = []
    for idx, f in enumerate(frames, 1):
        ds_near = within(dstorage, f.dt, 3.0)
        al_near = within_t(allocs, f.dt, 2.6)
        ck_near = within(clocks, f.dt, 2.6)
        wt_near = within_t(wts_intervals, f.dt, 2.6)
        vr_near = within_t(vram_pts, f.dt, 3.0)
        sp_near = within(samples, f.dt, 2.6)

        d_mb = max((d.mb_per_s for d in ds_near), default=0.0)
        a_pk = max((a[1] for a in al_near), default=0.0)
        o60_w = sum(c.over60 for c in ck_near)
        mx_w = max((c.longest_ms for c in ck_near), default=0.0)
        wts_w = wt_near[-1][3] if wt_near else 0.0
        v_str = f"{vr_near[-1][4]}/{vr_near[-1][5]}" if vr_near else "-"
        stg_mb = vr_near[-1][3] if vr_near else 0
        g_busy = st.mean(s.gpu_busy for s in sp_near) if sp_near else 0.0

        reasons = []
        if d_mb >= 200.0:
            reasons.append("DSTO")
        if a_pk >= 1000.0:
            reasons.append("ALLOC")
        if wts_w >= 50.0:
            reasons.append("TEX")
        if o60_w >= 2 or mx_w >= 80.0:
            reasons.append("HITCH")

        if reasons:
            burst_w.append(f)
        else:
            steady_w.append(f)

        timeline_rows.append(
            (idx, f.ts[11:19], f.fps, f.norm9500, f.draws, f.prep_ms, f.gwait_ms, o60_w, mx_w, d_mb, a_pk, wts_w, v_str, stg_mb, g_busy, ",".join(reasons))
        )

    print("\n  Steady driving vs Area-load burst windows:")
    for label, grp in [("STEADY", steady_w), ("BURST ", burst_w)]:
        if not grp:
            continue
        print(
            f"    {label} ({len(grp):2d}w): fps {st.mean(f.fps for f in grp):.1f} | "
            f"norm9500 {st.mean(f.norm9500 for f in grp):.2f} ms (med {st.median(f.norm9500 for f in grp):.2f}) | "
            f"prep {st.mean(f.prep_ms for f in grp):.2f} ms | gwait {st.mean(f.gwait_ms for f in grp):.2f} ms | "
            f"draws {st.mean(f.draws for f in grp):.0f}"
        )

    # --- SECTION 2: UNIFIED 5s TIMELINE ---
    print("\n[2] UNIFIED 5s TIMELINE (area-load bursts tagged: DSTO/ALLOC/TEX/HITCH)")
    print("  Win  UTC      |  fps | n9500 | draws | prep | gwait |>=60| max_ms| dsto | alloc| wts_ms| vram_used/bud | stgM | gpu% | tag")
    for r in timeline_rows:
        print(
            f"  W{r[0]:02d} {r[1]} | {r[2]:4.1f} | {r[3]:5.2f} | {r[4]:5.0f} | "
            f"{r[5]:4.2f} | {r[6]:5.2f} | {r[7]:2d} | {r[8]:6.1f} | {r[9]:4.0f} | "
            f"{r[10]:5.0f} | {r[11]:6.1f} | {r[12]:>13s} | {r[13]:4d} | {r[14]:4.0f} | {r[15]}"
        )

    # --- SECTION 3: WORST HITCH SECONDS CORRELATOR ---
    hitches = sorted([c for c in clocks if c.longest_ms >= 60.0], key=lambda c: -c.longest_ms)
    print(f"\n[3] HITCH FORENSICS (seconds with longest_ms >= 60 ms: {len(hitches)} total, top 12 shown)")
    for c in hitches[:12]:
        ds = within(dstorage, c.dt, 5.0)
        al = within_t(allocs, c.dt, 2.0)
        rl = within(radv_locks, c.dt, 6.0)
        rm = within(radv_moves, c.dt, 6.0)
        pk = within_t(picked_pts, c.dt, 4.0)
        sw = within_t(sub_waits, c.dt, 1.5)
        gl = within_t(guards_max, c.dt, 1.5)
        th = within_t(thin_cpu, c.dt, 1.5)
        ps = within_t(prep_split, c.dt, 1.5)

        bits = []
        if ds:
            dmax = max(ds, key=lambda x: x.mb_per_s)
            bits.append(f"dstorage={dmax.mb_per_s:.0f}MB/s(req={dmax.requests},wait={dmax.waiting},bcpack={dmax.bcpack_mb}M)")
        if al:
            amax = max(al, key=lambda x: x[1])
            bits.append(f"allocs={amax[1]:.0f}/s(new={amax[2]:.0f},drop={amax[3]:.0f})")
        if th:
            tmax = max(th, key=lambda x: x[1])
            bits.append(f"thin={tmax[1]:.1f}ms")
        if ps:
            pmax = max(ps, key=lambda x: x[2] + x[4])
            bits.append(f"prep(steps={pmax[2]:.1f},ref={pmax[3]:.1f},heaps={pmax[4]:.1f},flt={pmax[1]:.1f})")
        if sw:
            smax = max(sw, key=lambda x: x[1])
            if smax[1] > 0.5:
                bits.append(f"sub_wait={smax[1]:.1f}ms(air256={smax[2]:.1f},read={smax[3]:.1f})")
        if gl:
            gmax = max(gl, key=lambda x: max(x[1], x[2]))
            if max(gmax[1], gmax[2]) >= 2.0:
                bits.append(f"guards(wait={gmax[1]:.1f},make={gmax[2]:.1f}ms)")
        if rl:
            r_w = max(rl, key=lambda x: x.max_wait[1])
            r_h = max(rl, key=lambda x: x.max_hold[1])
            bits.append(f"radv_lock(wait={r_w.max_wait[1]:.1f}ms[{r_w.max_wait[0]}],hold={r_h.max_hold[1]:.1f}ms[{r_h.max_hold[0]}])")
        if rm:
            rmx = max(rm, key=lambda x: x.pages)
            bits.append(f"radv_move({rmx.pages}p/{rmx.copies}c,settle={rmx.settle_ms:.0f}ms,va={rmx.gem_va})")
        if pk:
            pmx = max(pk, key=lambda x: x[1].get("longest_pass_ms", 0.0))
            bits.append(
                f"tex(pass={pmx[1].get('longest_pass_ms',0):.1f},settle={pmx[1].get('longest_settle_ms',0):.1f},"
                f"pmove={pmx[1].get('longest_page_move_ms',0):.1f},touch={pmx[1].get('longest_touch_wait_ms',0):.1f}ms)"
            )
        print(
            f"  {c.ts[11:19]} | longest={c.longest_ms:5.1f}ms fms={c.frame_ms:5.2f} "
            f"(>=60:{c.over60}, >=100:{c.over100}, stood={c.stood_ms:.1f}, ib={c.idle_behind:.2f})"
        )
        print("             " + " | ".join(bits[:5]))
        if len(bits) > 5:
            print("             " + " | ".join(bits[5:]))

    # --- SECTION 4: TEXTURE STREAMING & EVICTION AUDIT ---
    print("\n[4] TEXTURE ISSUES & STREAMING PIPELINE AUDIT")
    print("  texture_late deltas (go -> end, excluding post-play menu):")
    for kind in ["written_to_shown", "new_texture", "sharper_level", "after_memory", "part_to_whole", "away_to_upload"]:
        items = tex_late.get(kind, [])
        if not items:
            continue
        pre = [x for x in items if x[0] < go_dt]
        inp = [x for x in items if x[0] >= go_dt]
        if not inp:
            continue
        start = pre[-1] if pre else inp[0]
        end = inp[-1]
        dn = end[2] - start[2]
        dm = (end[2] * end[3] - start[2] * start[3]) / dn if dn > 0 else 0.0
        over50 = []
        prev = start
        for cur in inp:
            sn = cur[2] - prev[2]
            if sn > 0:
                sm = (cur[2] * cur[3] - prev[2] * prev[3]) / sn
                if sm > 50.0:
                    over50.append((cur[1][11:19], sn, round(sm, 1)))
            prev = cur
        extra = f" | >50ms ({len(over50)}): {over50[:10]}" if kind in ("written_to_shown", "new_texture", "sharper_level") else ""
        print(f"    {kind:18s}: n={dn:8d}  mean={dm:8.2f} ms{extra}")

    if ahead_pts:
        a0 = [x for x in ahead_pts if x[0] < go_dt]
        a_in = [x for x in ahead_pts if x[0] >= go_dt]
        if a_in:
            s = a0[-1] if a0 else a_in[0]
            e = a_in[-1]
            print(
                f"  Uploaded ahead (delta): {e[1]-s[1]} textures, {e[2]-s[2]} MB "
                f"(end mean {e[3]:.1f} ms, longest {e[4]} ms, turned down +{e[5]-s[5]}, waited +{e[6]-s[6]})"
            )

    if tex_queue:
        q0 = [x for x in tex_queue if x[0] < go_dt]
        q_in = [x for x in tex_queue if x[0] >= go_dt]
        if q_in:
            s = q0[-1] if q0 else q_in[0]
            e = q_in[-1]
            print(
                f"  Texture queue (in-play peaks): max slots={max(x[1] for x in q_in)}, "
                f"max due={max(x[2] for x in q_in)}, oldest={max(x[3] for x in q_in)} frames, "
                f"max wait_mem={max(x[4] for x in q_in)}, max partial={max(x[5] for x in q_in)}"
            )
            print(
                f"  Queue deltas (go -> end): not-all-mapped +{e[6]-s[6]} (no first page +{e[7]-s[7]}), "
                f"stale +{e[8]-s[8]}, made-slots-unmapped-null +{e[9]-s[9]}"
            )

    if tex_blocks:
        b0 = [x for x in tex_blocks if x[0] < go_dt]
        b_in = [x for x in tex_blocks if x[0] >= go_dt]
        if b_in:
            s = b0[-1] if b0 else b_in[0]
            e = b_in[-1]
            print(
                f"  VRAM texture blocks: alive {s[1]}->{e[1]} (max {max(x[1] for x in b_in)}), "
                f"given back +{e[2]-s[2]}, evicted for room/age +{e[3]-s[3]} (+{e[4]-s[4]} MB), "
                f"put in free holes +{e[5]-s[5]}, found none +{e[6]-s[6]}"
            )
    if vram_pts:
        print(
            f"  VRAM & staging (in-play): vram {vram_pts[0][4]}->{vram_pts[-1][4]} (max {max(x[4] for x in vram_pts)}/{vram_pts[-1][5]} MB), "
            f"pool max {max(x[2] for x in vram_pts)} MB, staging {vram_pts[0][3]}->{vram_pts[-1][3]} (max {max(x[3] for x in vram_pts)} MB), "
            f"shared max {max(x[6] for x in vram_pts)} MB, evict-look longest {max(x[8] for x in vram_pts):.1f} ms"
        )

    if picked_pts:
        def pk_max(k):
            return max((p[1].get(k, 0.0) for p in picked_pts), default=0.0)

        def pk_mean(k):
            return st.mean(p[1].get(k, 0.0) for p in picked_pts)

        cuts_w = sum(1 for p in picked_pts if p[1].get("cut_for_time", 0.0) > 0.0)
        allow_vals = [p[1]["allowance_low_ms"] for p in picked_pts if "allowance_low_ms" in p[1] and abs(p[1]["allowance_low_ms"]) < 1e9]
        neg_allow = sum(1 for v in allow_vals if v < 0.0)
        lw_max = [round(max(c), 2) for c in zip(*(p[2] for p in picked_pts if p[2]))] if any(p[2] for p in picked_pts) else []
        pp_max = [round(max(c), 2) for c in zip(*(p[3] for p in picked_pts if p[3]))] if any(p[3] for p in picked_pts) else []
        print(
            f"  picked_textures ({len(picked_pts)}w): pass mean {pk_mean('pass_ms'):.2f} / max {pk_max('longest_pass_ms'):.1f} ms, "
            f"cut_for_time in {cuts_w}/{len(picked_pts)}w (max {pk_max('cut_for_time'):.1f}), "
            f"allowance<0 in {neg_allow}w (min {min(allow_vals, default=0.0):.1f} ms)"
        )
        print(
            f"    longest: slot={pk_max('longest_slot_ms'):.1f}, touch_wait={pk_max('longest_touch_wait_ms'):.2f}, "
            f"settle={pk_max('longest_settle_ms'):.1f}, page_move={pk_max('longest_page_move_ms'):.1f}, "
            f"print_parts={pp_max}, lock_waits={lw_max} ms"
        )

    # --- SECTION 5: FLICKERING & VISUAL-INTEGRITY AUDIT ---
    print("\n[5] FLICKERING & VISUAL-INTEGRITY AUDIT")
    if lazy_pts:
        l0 = [x for x in lazy_pts if x[0] < go_dt]
        l_in = [x for x in lazy_pts if x[0] >= go_dt]
        if l_in:
            s = l0[-1] if l0 else l_in[0]
            e = l_in[-1]
            print(
                f"  lazy pages (go -> end): mapped {s[1]}->{e[1]}, shown_now {s[2]}->{e[2]} | "
                f"shown at once +{e[3]-s[3]}, not shown +{e[4]-s[4]}, REVEALED ON FIRST READ +{e[5]-s[5]}"
            )
            print(
                f"    unmapped without reader +{e[6]-s[6]}, mapped <15 ms +{e[7]-s[7]}, "
                f"copies stopped at unmapped page +{e[8]-s[8]}"
            )
    if radv_card:
        c0 = [x for x in radv_card if x[0] < go_dt]
        c_in = [x for x in radv_card if x[0] >= go_dt]
        if c_in:
            s = c0[-1] if c0 else c_in[0]
            e = c_in[-1]
            print(
                f"  RADV card VA (go -> end): ranges written +{e[1]-s[1]}, maps not shown +{e[2]-s[2]}, "
                f"SHOWN WHEN READ +{e[3]-s[3]}, unmaps left +{e[4]-s[4]}"
            )
    if draws_line:
        d0 = [x for x in draws_line if x[0] < go_dt]
        d_in = [x for x in draws_line if x[0] >= go_dt]
        if d_in:
            s = d0[-1] if d0 else d_in[0]
            e = d_in[-1]
            print(
                f"  Texture/pipeline integrity (go -> end): uploaded +{e[2]-s[2]} MB, "
                f"PASSED OVER UNMAPPED +{e[3]-s[3]}, ZERO-READ UPLOADS +{e[4]-s[4]} (filled later +{e[5]-s[5]}), "
                f"max missing pipelines={max(x[1] for x in d_in)}, depth not back to twin +{e[6]-s[6]}"
            )
    if records_pts:
        print(
            f"  records/frame (in-play mean / max): view slot given away {st.mean(x[1] for x in records_pts):.2f}/{max(x[1] for x in records_pts):.1f}, "
            f"STOOD-IN SLOTS {st.mean(x[2] for x in records_pts):.1f}/{max(x[2] for x in records_pts):.1f}, "
            f"not made yet max {max(x[3] for x in records_pts):.0f}, outside reach max {max(x[4] for x in records_pts):.0f}, "
            f"no-mem max {max(x[5] for x in records_pts):.1f}"
        )
    if slots_while_ran or placed_other_view:
        sw_delta = 0
        if slots_while_ran:
            s0 = [x for x in slots_while_ran if x[0] < go_dt]
            si = [x for x in slots_while_ran if x[0] >= go_dt]
            if si:
                sw_delta = si[-1][1] - (s0[-1][1] if s0 else si[0][1])
        pv_delta = 0
        if placed_other_view:
            p0 = [x for x in placed_other_view if x[0] < go_dt]
            pi = [x for x in placed_other_view if x[0] >= go_dt]
            if pi:
                pv_delta = pi[-1][1] - (p0[-1][1] if p0 else pi[0][1])
        print(
            f"  Deferred/unripe slots: made while earlier lists ran +{sw_delta}, "
            f"placed view replaced +{pv_delta}, unripe texture blocks={unripe_count}"
        )

    # Page residency & RADV page move summary
    if residency_pts:
        r0 = [x for x in residency_pts if x[0] < go_dt]
        r_in = [x for x in residency_pts if x[0] >= go_dt]
        if r_in:
            s = r0[-1] if r0 else r_in[0]
            e = r_in[-1]
            print(
                f"  Page residency (go -> end): free VRAM {s[1]}->{e[1]} MB (min {min(x[1] for x in r_in)} MB), "
                f"moved up +{e[2]-s[2]} (seen-only +{e[3]-s[3]}), down touched +{e[4]-s[4]}, moving +{e[5]-s[5]:.1f} s"
            )
    if radv_moves:
        tp = sum(m.pages for m in radv_moves)
        tc = sum(m.copies for m in radv_moves)
        print(
            f"  RADV moves ({len(radv_moves)}x10s): {tp} pages / {tc} copies ({tp/max(1,tc):.1f} p/c), "
            f"settle {sum(m.settle_ms for m in radv_moves):.0f} ms, point {sum(m.point_ms for m in radv_moves):.0f} ms, "
            f"GEM_VA {sum(m.gem_va for m in radv_moves)}, replicated {sum(m.replicated for m in radv_moves)}, "
            f"collapsed {sum(m.collapsed for m in radv_moves)}"
        )
    if radv_locks:
        w_all = max(radv_locks, key=lambda x: x.max_wait[1])
        h_all = max(radv_locks, key=lambda x: x.max_hold[1])
        print(
            f"  RADV um->lock peaks: max wait {w_all.max_wait[1]:.1f} ms ({w_all.max_wait[0]} @ {w_all.ts[11:19]}), "
            f"max hold {h_all.max_hold[1]:.1f} ms ({h_all.max_hold[0]} @ {h_all.ts[11:19]})"
        )

    print(f"  Errors in play: {len(errors)} | Copies >= 1s: {len(slow_copies)} | Distinct WARN kinds in play: {len(warns)}")
    for ts, e in errors[:10]:
        print(f"    ERR  {ts[11:19]}: {e[:170]}")
    for sc in slow_copies[:5]:
        print(f"    SLOW {sc[:170]}")
    for sig, occs in sorted(warns.items(), key=lambda kv: -len(kv[1]))[:10]:
        msg = occs[0][1]
        pos = msg.find("WARN ")
        short = msg[pos : pos + 150] if pos >= 0 else msg[28:175]
        print(f"    WARN x{len(occs):3d} ({occs[0][0][11:19]}..{occs[-1][0][11:19]}): {short}")


if __name__ == "__main__":
    main()
