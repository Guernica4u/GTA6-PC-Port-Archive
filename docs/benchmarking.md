# Local Benchmark Harness

`scripts/bench.ps1` runs one larp session with a clean environment and writes a
repeatable JSON report plus a Markdown summary. It is meant for comparing larp
builds, cache states, and settings on the same PC. It is not a frame-rate
benchmark: the wall time includes startup and pipeline compilation.

The harness never edits `options.ini` or `settings.ini`. It hashes them before
and after the run so a settings change is visible.

## Requirements

- Windows with Windows PowerShell 5.1 or PowerShell 7+.
- A Larp runtime folder containing `bin\larp.exe` (or pass `-LarpExe`).
- A game dump containing `game_scarlett_master.exe`.
- The same GPU, driver, display mode, resolution, options, and background load
  for every run you intend to compare.

Real runtime validation needs the game. Without it you can still exercise the
report path with `-DryRun`, which uses synthetic logs and does not launch the
title.

## Usage

```powershell
# Warm cache, 3-minute window, default output folder
.\scripts\bench.ps1 `
  -RuntimeDir "D:\Larp" `
  -GameDir "D:\Games\Scarlett" `
  -Profile series-x `
  -Seconds 180 `
  -Label "warm-seriesx"

# Cold cache for this run only
.\scripts\bench.ps1 `
  -RuntimeDir "D:\Larp" `
  -GameDir "D:\Games\Scarlett" `
  -Profile series-s `
  -ColdCache `
  -Label "cold-series-s"

# Compare against an earlier report
.\scripts\bench.ps1 `
  -RuntimeDir "D:\Larp" `
  -GameDir "D:\Games\Scarlett" `
  -Profile series-x `
  -Baseline "D:\bench\20261206-120000-warm-seriesx\report.json" `
  -Label "after-change"

# Report-generation check without a game launch
.\scripts\bench.ps1 `
  -RuntimeDir "D:\Larp" `
  -GameDir "D:\Games\Scarlett" `
  -DryRun
```

## Parameters

| Parameter | Default | Meaning |
|---|---|---|
| `-RuntimeDir` | required | Larp folder with `bin\`, `cache\`, `data\`, and normally `options.ini`. |
| `-GameDir` | required | Folder containing `game_scarlett_master.exe`. |
| `-Profile` | `series-x` | `series-s` or `series-x`, passed as `--console <profile>`. |
| `-Seconds` | `180` | Longest run window. The harness asks the process to close when it ends. |
| `-OutDir` | `%LOCALAPPDATA%\larp\bench` | Where run folders and reports are written. Refused below any directory containing `.larp-root`. |
| `-Label` | profile name | Short label used in the run folder and report. |
| `-Baseline` | none | Earlier `report.json` to compare against. |
| `-ColdCache` | off | Use a new cache folder inside this run's output folder. The normal runtime cache is not read or written. |
| `-LarpExe` | `RuntimeDir\bin\larp.exe` | Override the larp executable. |
| `-DryRun` | off | Write synthetic logs and exercise report output without launching the title. Paths are still validated. |
| `-DryRunScenario` | `default` | Synthetic log variant for `-DryRun` (`startup-stopped`, `playable-first-frame`, `clean-no-markers`, `driver-cache`). Test-only; real runs ignore it. |

## Environment used for the run

The child process starts from the current environment with every inherited
`LARP_*` variable and `RUST_LOG` removed. The harness then sets:

| Variable | Value |
|---|---|
| `LARP_GAME_DIR` | `-GameDir` |
| `LARP_CACHE_DIR` | runtime `cache\`, or a run-specific folder with `-ColdCache` |
| `LARP_DATA_DIR` | runtime `data\` |
| `LARP_DISPLAY_MODE` | `windowed` |
| `LARP_LANGUAGE` | `en` |
| `LARP_PERF_OVERLAY` | `1` |
| `LARP_PIPELINE_CACHE_DIR` | `cache\pipelines` with `-ColdCache` or `-DryRun`; unset otherwise |

The command line is:

```text
larp.exe run "<GameDir>\game_scarlett_master.exe" --execute --console <profile>
```

After `-Seconds`, the harness tries `CloseMainWindow()` and falls back to
`Kill()` if the process does not exit. A run stopped this way is marked
`stopped_by_harness`, so it is not reported as a crash by itself.

## Output

Each run gets its own folder:

```text
%LOCALAPPDATA%\larp\bench\<timestamp>-<label>\
  report.json
  summary.md
  logs\play.log
  cache\                   # only with -ColdCache
  dry-run\                 # only with -DryRun
```

`logs\play.log` is the captured stdout and stderr of this run. It is separate
from any log the user already has in the runtime's `logs\` folder. Old run
folders are not pruned automatically; delete them when they are no longer
needed, especially cold-cache runs.

The report includes local paths so runs can be rerun. Do not publish
`report.json` without checking those paths. Log excerpts in the summary have
usernames and absolute paths replaced with `<user>` and `<path>`.

`summary.md` starts with the run phase. For `startup` it shows a prominent
warning that the window ended during startup/compilation and that wall time and
cache/pipeline counts are not playable-state performance. For `unknown` it says
the first-frame and input-released markers were missing and the phase could not
be classified.

## What the metrics mean

### Run

- `run.wall_seconds`: process start to exit, including startup and compilation.
- `run.exit_code`: the process exit code. On Windows this may be negative.
- `run.timed_out`, `run.stopped_by_harness`: whether the window ended and how
  the process was stopped.
- `run.phase`: `playable`, `startup`, or `unknown`. See below.
- `run.phase_reason`: a short explanation of how the phase was chosen.
- `run.launched`: false for `-DryRun`.

### Run phase

`run.phase` separates "the title reached gameplay" from "the window ended
during startup", because a `stopped` crash status alone can look like a
completed benchmark. A field report of two 85-second warm/cold runs that were
both stopped during pipeline compilation is the motivating case: both reported
`crash.status = stopped`, but neither had reached a playable frame.

- `playable`: a first-frame or input-released marker was found. The
  input-released marker is the stronger signal and is preferred when both are
  present. Wall time and cache/pipeline counts from this run describe a run
  that reached gameplay.
- `startup`: there was no first-frame or input-released marker, and either the
  harness stopped/timed out the run, or the process did not exit normally while
  pipeline or shader activity was logged. The window ended during startup or
  compilation.
- `unknown`: there was no first-frame or input-released marker and not enough
  evidence to call it startup. A clean exit with no markers is the usual case.
  The markers were missing, so the phase cannot be classified.

A startup-phase run does **not** measure playable performance. Its wall time
includes unfinished compilation, and its cache/pipeline counts are partial.
Do not compare them with a playable run. The Markdown summary prints a warning
for `startup` and a note for `unknown`; it prints nothing for `playable`.

`run.phase` is additive: reports from before the field existed still parse, and
`-Baseline` deltas are unchanged.

### Build, console, title

Parsed from `logs\play.log`:

- `build.hash` and `build.label`: the title executable hash and known build
  label printed by larp.
- `console.value`: the console model larp reports.
- `title.id`: the title ID used for `data\<id>\`.
- `time_markers.title_start` and `time_markers.first_frame`: only present if
  such a line exists in the log. Current release logs may not have an explicit
  start or first-frame line, so these are often reported as absent.
- `time_markers.first_present`: the first `present:` line, when the log has one.
- `time_markers.input_released`: the first line saying the title gets its input.

### Pipeline compilation

The harness records only fields actually found in the log:

- `pipeline.listed`: pipelines listed from earlier runs, queued, quad-mask
  variants, and the time to walk the list.
- `pipeline.workers`: worker and logical processor counts.
- `pipeline.render_phases`: the wait while the title's render phases are built.
- `pipeline.input_released`: pipelines made, loaded from cached blobs, skipped
  with a blob, and created without a blob when input is released.
- `pipeline.blobs`: detailed blob counts and times. These are debug-build lines,
  so release builds normally report this section as absent.
- `pipeline.left_out` and `pipeline.refused`: pipelines skipped by policy and
  host pipelines the driver refused.

`created_without_blob` is the closest simple "did this run compile pipelines
that the cache did not have" count. A warm run normally has a low number; a
cold run has a high number.

### Frame-report samples (`logs.play_log.frames`)

The frame line is logged about every **5 seconds** and aggregates every second
since the previous line. The report stores each line's `fps`, `ms`, `draws`,
`making`, `dropped` and `busy` values, plus `min`, `max`, `mean`, `p95` and
`p99`
for each series.

**Caveat:** those percentiles are over 5-second report samples, not per-frame
times. A 5-sample run cannot produce a real per-frame p99. Use the sample
percentiles only to compare runs with the same window and the same number of
reported lines. The report says this explicitly with
`frames.kind = "frame_report_samples"`, `frames.sample_seconds = 5`, and a
`frames.caveat` string.

The line comes from the `larp_gpu::host` target:

```text
61.0 fps, 16.4 ms/frame (...), 11 draws/frame; dropped per frame: 0 without a
host pipeline (89338 being made), 0 indirect executions; the card about 12% busy
```

A card busy percent is left `null` when the line says the busy share is
unknown (no card clock). Nothing is invented.

### Pipeline waits in play (`logs.play_log.pipeline_waits`)

Two lines are parsed:

- `pipeline: a draw or dispatch waited for its pipeline in play` (a long wait
  after input is released). Fields include `ms`, `made_by_this_thread`,
  `compute`, `lasting`, `nth`, `frame`, `pso`, `quad`, `created_in_play`,
  `created_in_play_from_blob`, `from_blob_driver_ms`,
  `from_blob_longest_ms`, `created_in_play_compiled`, `compiled_driver_ms`,
  `compiled_longest_ms`, and `blocked_ms_total`.
- `pipelines: title threads waited for pipelines being made` (an episode of
  one or more title-thread waits). Fields include `waits`, `longest_s`,
  `still_being_made`, `pipelines_made_meanwhile`, `made_by_title_threads`, and
  `blocked_ms_total`.

The report keeps `count`, summed `total_ms`, `longest_ms`, first/last redacted
excerpts, and every per-sample record under `samples`, `draw_waits.samples`,
and `title_waits.samples`. Title episodes are logged at debug level, so release
runs may only have draw/dispatch waits.

### Shader translation (`logs.play_log.translation`)

The parser recognizes:

- a `shader translation cache` line with `entries`, `bytes`, `capacity_mib`,
  `unbounded`, `hits`, `misses`, `evictions`, and `reloads`;
- report/drain fields `shader_cache_entries`, `shader_cache_mb`,
  `shader_cache_capacity_mb`, `shader_cache_unbounded`, `shader_cache_hits`,
  `shader_cache_misses`, `shader_cache_evictions`, `shader_cache_reloads`,
  `translating_s`, and `waiting_for_translations_s`.

These are debug-build fields. If none is present the section reports
`found = false`, `status = "missing"`, and a reason; values stay `null` instead
of becoming zero. The `shader translation cache` line is not emitted by every
build at this head, so the parser accepts either form independently.

### Memory (`logs.play_log.memory`)

- `memory: process {private} MB private and resident` lines are sampled. The
  report keeps all samples and the maximum private/resident MB. On this build
  the single number is the process's private working set (private memory that is
  resident), so both peaks use it. A future two-number
  `... MB private and {resident} MB resident` form is also accepted.
- `Windows commit headroom fell below ...` and `resident graphics pipelines:
  Windows commit headroom is low ...` are counted as `commit_events`, with
  first/last excerpts and the numeric fields each line provides.
- There is **no continuous commit-headroom series** in this build. The report
  marks `continuous_commit_headroom.status = "needs-instrumentation"` and does
  not interpolate or guess a curve.

### Threads (`logs.play_log.threads`)

`host pipeline workers: started` is copied from the existing pipeline section.
`thread placement:` lines are summarized as `bound`, `none`, `reasons`,
`bound_mask`/`free_mask`, bound `title_threads`/`frame_threads`,
`binds_refused`, and `LARP_CORES`/`LARP_BG_CORES`/`priority` **only when the
line actually contains them**. No priority or core setting is invented.

### Driver cache (`logs.play_log.driver_cache`)

Lines containing `driver cache`, `driver-cache`, `PSO precompile`, or
`LARP_PSO_PRECOMPILE` are captured. PR #966 is not merged in this build, so
without such a line the section is `found = false`, `status = "needs-pr"`, and
the evidence matrix says so.

### Adapter context (`context`)

The first `host device: selected ... adapter=... vendor=... vram_mb=...` line is
added to the report `context` beside build, console, settings and cache mode.
The adapter name may contain spaces, so it is parsed up to the `vendor=` field.


### Shader cache and replacements

- `shaders.cache.hits` / `misses`: translated shaders found on disk versus
  translated during the run. These are debug-build lines and are absent from a
  normal release log.
- `shaders.replacements`: replacement shaders used, refused, or untranslated.
  Again, the count line is a debug-build line.
- `shaders.replacement_refused`: warning lines, which release builds can show.

### Cache snapshot

Before and after the run the harness records:

- total cache files and bytes;
- files and bytes under `cache\pipelines`;
- the sizes of `created-pipelines.bin`, `created-shaders.bin`,
  `quad-pipelines.txt`, and `drawn-pipelines.txt`;
- per-folder counts for `blobs-*` directories.

With `-ColdCache`, the "before" snapshot is an empty run-specific cache and the
"after" snapshot shows what the run wrote. The harness also points
`LARP_PIPELINE_CACHE_DIR` at that run's `cache\pipelines`, so a
`pipeline_cache_dir` value in `settings.ini` cannot pull in warm pipelines.

Without `-ColdCache`, a `pipeline_cache_dir` override in `settings.ini` is
honored. The snapshot still counts `RuntimeDir\cache\pipelines`; if the
override points elsewhere, snapshot the other folder yourself when comparing
disk use.

### Settings hash

`settings.files` contains `options.ini` and every
`data\<id>\settings.ini`, with SHA-256 before and after. A non-empty `changed`
means the run changed a file. The harness itself never writes these files.

### Crash status

`crash.status` is one of:

- `ok`: no crash, stall, or device-removal evidence and exit code 0.
- `crashed`: `crashes.log` changed during the run, or a device removal was
  logged.
- `stalled`: a `stall:` warning was logged, with no stronger crash evidence.
- `stopped`: the harness stopped the process after the window.
- `error`: the process exited nonzero without crash evidence.
- `unknown`: not enough was logged to decide.

`logs.crashes_log` records the selected `crashes.log`, its entry count,
exception codes, last exception excerpt, and whether it changed during the run.

## Performance evidence matrix

`performance_evidence.matrix` maps each relevant PR to the report fields that
support it and gives it one status:

- `captured`: the relevant log line or report value was found.
- `missing`: the field was absent. This is common for debug-only lines in
  release runs. Absence is not filled with zero.
- `needs-pr`: the feature is not merged yet (currently #966, driver cache).
- `needs-hardware`: the harness cannot validate it without the title on real
  hardware.

The default mapping is:

| PR | Evidence | How status is decided |
|---|---|---|
| #1880 | phase/build/settings/cache | `captured` when the build line is found; phase, settings and cache mode always come from the harness |
| #2056 | startup-wait env, input release, pipeline waits | `captured` with an input-released marker or any pipeline-wait sample |
| #2469 | commit-low events, memory peaks | `captured` with memory lines or commit-low events; continuous headroom remains `needs-instrumentation` |
| #2457 | frame samples p99/max, pipeline waits | `captured` with frame samples or pipeline waits |
| #2072 | workers/placement | `captured` with a worker or thread-placement line |
| #2016 | translation stats/reloads/retranslation time | `captured` with any translation cache/stat/timing field |
| #966 | driver cache | `captured` only if a driver-cache/precompile line exists; otherwise `needs-pr` |
| #2514 | needs restart scenario | always `missing`: the harness runs one launch and does not restart |
| #1945 | memory peaks/startup | `captured` with a memory line |
| #2505 | frame samples p99/max (supporting) | `captured` with frame samples |
| #2416, #2256, #1983 | placement/frame samples (supporting) | `captured` with placement lines or frame samples |
| #627, #1956, #1883 | hardware-only validation | always `needs-hardware`; no game run is performed |

`summary.md` renders the matrix with counted `captured`/`missing`/`needs-pr`/
`needs-hardware` entries. The statuses describe whether evidence was captured
by this run, not whether the underlying PR is correct or merged.

## Warm versus cold cache

- A **warm** run uses the runtime's normal `cache\`. It measures the state the
  user actually plays with, but it depends on everything already cached.
- A **cold** run sets `LARP_CACHE_DIR` to a fresh folder inside the run output.
  It shows first-run compilation, but it is not comparable to a warm run.
- `-ColdCache` does not clear the normal runtime cache and does not move saves.
  `LARP_DATA_DIR` stays on the runtime's `data\` folder.
- If you want to compare warm runs, leave the cache alone between them. If you
  want cold runs, use a new output folder or a new label each time.

## Baseline deltas

`-Baseline report.json` adds a `baseline` block to the JSON and a table to the
summary. It compares:

- wall time;
- pipeline compile counts (`made`, `loaded_with_blob`,
  `created_without_blob`, listed pipelines);
- compile times (`render_phases`, blob create-without, and listed queue time);
- cache size and file counts;
- crash status.

The harness prints the main deltas in the console as well. Missing metrics on
either side are reported as `n/a`, not as zero.

## What is missing and why

Release builds cap logging at info level. That means some useful fields are
often absent:

- shader cache hits and misses;
- the detailed pipeline blob report and its timings;
- explicit title start or first-frame lines;
- some replacement-shader counts;
- the shader translation cache line and `shader_cache_*` fields;
- title-thread pipeline-wait episodes (`pipelines: title threads waited ...`);
- thread-placement detail lines (diagnostics builds).

The report calls these out under `missing`, and the performance evidence matrix
uses `missing` or `needs-instrumentation` rather than inventing a value. In
particular, frame p95/p99 are sample-based, and continuous commit headroom is
not available at this head.

`-DryRun` writes synthetic info-level and debug-level lines so report generation
and parsing can be checked without a game. Its numbers are fixtures, not
measurements.

## Limitations

- Results are only comparable on the **same hardware, GPU driver, Windows
  build, display mode, resolution, options, and background load**.
- The wall time is a whole-session time, not a frame-rate result.
- The harness always runs in a windowed mode with the performance overlay on.
  Do not mix those runs with borderless/fullscreen runs or overlay-off runs.
- The title is stopped after the window; the last few frames may not flush
  pipeline blobs or log lines. A window that ends while compilation is still
  running produces partial metrics and a `stopped` crash status; check
  `run.phase = startup` before treating the numbers as playable performance.
- Compilation workers use the machine's normal defaults. Changing
  `LARP_PRELOAD_THREADS` or other compile switches invalidates comparisons.
- Mods in `mods\`, replacement shaders in `bin\shader-replace\`, and any
  `options.ini`/`settings.ini` values affect the result. Keep them constant
  between runs you compare.
- Saves and title state stay in `LARP_DATA_DIR` (`RuntimeDir\data`). A title
  that starts from different save data may not reach the same screens in the
  same order.
- A release build does not log debug metrics even if the harness asks for
  them.
- `-DryRun` never validates actual rendering, shader compilation, or crash
  behavior. Real runtime validation needs the game.

## Tests

The checks use plain PowerShell and do not require Pester:

```powershell
.\scripts\bench.tests.ps1
```

They cover:

- the PowerShell parser and the documented parameter names;
- `-DryRun` JSON and summary output;
- stable JSON schema and metric values across two dry runs;
- `run.phase` classification for a stopped startup run, a first-frame run, and
  a clean exit with no markers;
- frame-report sample parsing and sample-based p95/p99 statistics;
- pipeline draw/dispatch and title-thread wait parsing;
- translation, memory, thread-placement, driver-cache and adapter context
  parsing;
- the performance evidence matrix, including `missing`/`needs-pr`/
  `needs-hardware` statuses and no false `captured` when a line is absent;
- `-Baseline` comparison output, including a startup-phase baseline;
- refusal of an `OutDir` below `.larp-root`;
- that a dry run does not create or replace the runtime's cache/data files.
