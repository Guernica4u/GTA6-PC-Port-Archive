#!/usr/bin/env python3
"""Summarises one perf-plan test run: the game log's 5 s `stats: frame`
windows and 1 s `stats: clock` lines, and the sampler's CSV, between `start`
(the user's signal, UTC) and the end of gameplay (last frame window with
draws > 1000). Usage: analyze.py <log> <samples.csv> <start UTC>

Frames, not only seconds:
- every second's frame time, from the `stats: clock` line (`frames`,
  `frame_ms`, `longest_ms`, `over45` .. `over100`); for a log of a build
  before those fields the frame count is worked out from the `stats: sender`
  line (its values are counts divided by the second's frames) and the long
  frames are counted by how far a second's line came late;
- every frame, when the run had `VICTORY_PRESENT_TIMING=1`: the time between
  presents, its percentiles and the 1 % and 0.1 % lows."""
import bisect
import csv
import re
import statistics as st
import sys

log, samples, start = sys.argv[1], sys.argv[2], sys.argv[3]
ansi = re.compile(r"\x1b\[[0-9;]*m")
kv = re.compile(r"(\w+)=([-0-9.]+)")

frames, clocks, residency, presents = [], [], [], []
sender = None
with open(log, errors="replace") as f:
    for line in f:
        line = ansi.sub("", line)
        ts = line[:26]
        if ts < start:
            continue
        if "INFO stats: frame " in line:
            frames.append((ts, {k: float(v) for k, v in kv.findall(line)}))
        elif "INFO stats: sender " in line:
            sender = (ts, line)
        elif "INFO stats: clock " in line:
            d = {k: float(v) for k, v in kv.findall(line)}
            # The sender line of the same second, written a moment before.
            if sender and sender[0][:21] == ts[:21]:
                d["_sender"] = sender[1]
            clocks.append((ts, d))
        elif "present timing" in line and 'kind="real"' in line and "status=0 " in line:
            # A rendered frame's present; with frame generation the line's
            # own interval counts generated presents too, so the lines'
            # times are taken.
            presents.append(ts)
        elif "page residency:" in line:
            residency.append(line.strip())

frames = [(t, d) for t, d in frames if d.get("draws", 0) > 1000]
if not frames:
    sys.exit("no gameplay frame windows after the start")
end = frames[-1][0]
clocks = [(t, d) for t, d in clocks if t <= end]
presents = [t for t in presents if t <= end]


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p * len(xs)))]


fps = [d["fps"] for _, d in frames]
print(f"window {start} .. {end}  ({len(frames)} frame windows of 5 s)")
print(f"fps mean {st.mean(fps):.1f}  median {st.median(fps):.1f}  worst-10% window {pct(fps, 0.1):.1f}")
for k in ("frame_ms", "gpu_wait_ms", "preparing_ms", "copy_ms", "draws", "dropped"):
    v = [d[k] for _, d in frames]
    print(f"{k:13s} mean {st.mean(v):8.2f}  median {st.median(v):8.2f}")
busy = [d["busy_percent"] for _, d in clocks]
print(f"card busy (log clock) mean {st.mean(busy):.1f} %")

rows = []
with open(samples) as f:
    for r in csv.DictReader(f):
        u = r["utc"]
        if start[:23] <= u <= end[:23]:
            rows.append({k: float(v) for k, v in r.items() if k != "utc"})
for k in ("gpu_busy", "mem_busy", "power_w", "sclk_mhz", "mclk_mhz"):
    v = [r[k] for r in rows]
    print(f"sysfs {k:9s} mean {st.mean(v):7.1f}  median {st.median(v):7.1f}  ({len(v)} samples)")

print("fps by draws per frame:")
bands = {}
for _, d in frames:
    b = int(d["draws"] // 2000) * 2
    bands.setdefault(b, []).append(d["fps"])
for b in sorted(bands):
    print(f"  {b}-{b + 2}k draws: {st.median(bands[b]):5.1f} fps ({len(bands[b])} windows)")
print("per window: time fps gpu_wait_ms draws")
for t, d in frames:
    print(f"  {t[11:19]} {d['fps']:6.1f} {d['gpu_wait_ms']:6.2f} {d['draws']:8.0f}")
if residency:
    print("last page residency:", residency[-1][:400])


def seconds_of(t):
    return int(t[11:13]) * 3600 + int(t[14:16]) * 60 + float(t[17:26])


def frames_of(line, estimate):
    """The whole number of frames that makes a sender line's counts whole,
    nearest `estimate`: each value is a count divided by the frames and
    rounded to two places."""
    vals = [float(v) for k, v in kv.findall(line) if k in ("submissions", "joined")]
    fits = [
        n
        for n in range(2, 400)
        if all(abs(v * n - round(v * n)) <= 0.005 * n + 1e-6 for v in vals)
    ]
    return min(fits, key=lambda n: abs(n - estimate)) if fits else None


def frame_ms_near(d, i):
    """A second's frame time to look near: the clock line's own (its busy
    share is 1 - idle / frame time), else the frame line nearest in time."""
    if d["busy_percent"] <= 99.0 and d["idle_ms"] >= 0.3:
        return d["idle_ms"] / (1.0 - d["busy_percent"] / 100.0)
    return frames[i][1]["frame_ms"]


def low(xs, share):
    """Fps of the mean of the slowest `share` of frame times."""
    xs = sorted(xs, reverse=True)
    worst = xs[: max(1, int(len(xs) * share))]
    return 1000.0 / st.mean(worst)


def halves(rows):
    return (("all", rows), ("first half", rows[: len(rows) // 2]), ("second half", rows[len(rows) // 2 :]))


# Every second: its frame time, and the long frames in it.
frame_times = [t for t, _ in frames]
secs, worked_out, late = [], 0, []
for (t0, _), (t1, d) in zip(clocks, clocks[1:]):
    dt = (seconds_of(t1) - seconds_of(t0)) % 86400 * 1000.0
    if not 900.0 < dt < 3000.0:
        continue
    if "frames" in d:
        secs.append((t1, d["frame_ms"], d))
        continue
    late.append(dt - 1000.0)
    if "_sender" not in d:
        continue
    i = min(bisect.bisect_left(frame_times, t1), len(frames) - 1)
    n = frames_of(d["_sender"], dt / frame_ms_near(d, i))
    if n:
        worked_out += 1
        secs.append((t1, dt / n, d))
if secs:
    how = f"{worked_out} worked out from the sender line" if worked_out else "from the clock line"
    print(f"every second ({len(secs)} seconds, {how}): frame_ms mean, median, 95th, 99th, worst; fps of the worst")
    for name, rows in halves(secs):
        v = [ms for _, ms, _ in rows]
        if v:
            print(
                f"  {name:11s} {st.mean(v):6.2f} {st.median(v):6.2f} {pct(v, 0.95):6.2f} {pct(v, 0.99):6.2f} {max(v):6.2f}  {1000.0 / max(v):5.1f} fps"
            )
    counted = [d for _, _, d in secs if "longest_ms" in d]
    if counted:
        print("long frames (counted every frame): seconds, frames, longest ms; frames of 45 / 60 / 80 / 100 ms and more; seconds with one of 60")
        for name, rows in halves(counted):
            if rows:
                n = sum(d["frames"] for d in rows)
                over = [sum(d[k] for d in rows) for k in ("over45", "over60", "over80", "over100")]
                print(
                    f"  {name:11s} {len(rows):4d} {n:6.0f} {max(d['longest_ms'] for d in rows):7.1f}; "
                    + " / ".join(f"{o:.0f} ({100 * o / n:.2f} %)" for o in over)
                    + f"; {sum(d['over60'] > 0 for d in rows)}"
                )
if late:
    # A second's line is written at the first present a second after the
    # last: what it is late by is what was left of the frame that crossed
    # the second, so a frame of L ms is caught late by x with a chance of
    # about (L - x) / the second. A floor of the long frames, not their count.
    print(f"seconds whose line came late (a frame at least that long crossed it), of {len(late)}: ", end="")
    print(", ".join(f"{x} ms: {sum(v >= x for v in late)}" for x in (45, 60, 80, 100)) + f"; the latest {max(late):.0f} ms")

# Every frame, with VICTORY_PRESENT_TIMING=1.
presents = [
    (b, ms)
    for a, b in zip(presents, presents[1:])
    if (ms := (seconds_of(b) - seconds_of(a)) % 86400 * 1000.0) < 3000.0
]
if presents:
    print(f"every frame ({len(presents)} frames): mean, median, 95th, 99th, longest ms; fps mean, 1 % low, 0.1 % low; over 45 / 60 / 80 / 100 ms; share of the time in frames over 50 ms")
    for name, rows in halves(presents):
        v = [ms for _, ms in rows]
        if not v:
            continue
        over = [sum(x >= m for x in v) for m in (45, 60, 80, 100)]
        print(
            f"  {name:11s} {st.mean(v):6.2f} {st.median(v):6.2f} {pct(v, 0.95):6.2f} {pct(v, 0.99):6.2f} {max(v):7.2f}; "
            f"{1000.0 / st.mean(v):5.1f} {low(v, 0.01):5.1f} {low(v, 0.001):5.1f}; "
            + " / ".join(f"{100 * o / len(v):.2f} %" for o in over)
            + f"; {100 * sum(x for x in v if x > 50) / sum(v):.1f} %"
        )
else:
    print("every frame: no `present timing` lines (run with VICTORY_PRESENT_TIMING=1 for the 1 % low)")
