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
| `-DryRunScenario` | `default` | Synthetic log variant for `-DryRun` (`startup-stopped`, `playable-first-frame`, `clean-no-markers`). Test-only; real runs ignore it. |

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
- some replacement-shader counts.

The report calls these out under `missing`. They are not invented or filled
with zero.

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
- `-Baseline` comparison output, including a startup-phase baseline;
- refusal of an `OutDir` below `.larp-root`;
- that a dry run does not create or replace the runtime's cache/data files.
