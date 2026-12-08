# VIctory-xmem Benchmarks

This directory holds the standardized benchmark procedure, reference hardware/software stack, published reference results, and the pull-request proof template for `lobomfz/VIctory-xmem`.

Performance and stability PRs should include a matched **Before (`main`) vs. After (PR branch)** benchmark run from the same machine and settings using the procedure below.

## Reference System Stack

All reference figures below are measured on one reference machine:

| Component | Version / Spec |
|---|---|
| CPU | AMD Ryzen 7 7800X3D (8 cores / 16 threads) |
| GPU | AMD Radeon RX 7900 XT 20 GB (`RADV NAVI31`, `0x1002:0x744c`, ReBAR on) |
| RAM | 32 GB (30.4 GiB usable) |
| OS & Kernel | Bazzite 45 (`bazzite-dx-gnome`, GNOME on Wayland), Linux `7.3.6-ogc4.1.fc45.x86_64` |
| Wine / Proton | `GE-Proton11-16-x86_64` |
| Vulkan Driver | Mesa `26.3.1` with [`patches/mesa.patch`](../patches/mesa.patch) (`RADV_LAZY_L2_WRITEBACK=3`, `radv_disable_dcc_stores=true`) |
| D3D12 Layer | `vkd3d-proton` (`71cae091`) with [`patches/vkd3d.patch`](../patches/vkd3d.patch) |
| Upscaler / Shaders | FidelityFX SDK `v2.4.0` + `amdxcffx64` `v4.1.1` (FSR 4), DXC `v1.9.2609`, pipeline cache `3b7ee3e07b4550ad` |
| Toolchain | Rust `1.98.1` (`x86_64-pc-windows-msvc`), built in Fedora `development` distrobox |

## Latest Reference Results

Full breakdown and raw `bench_stats.txt` blocks live in [`results/2026-12-07-rx7900xt-reference.md`](results/2026-12-07-rx7900xt-reference.md).

| Profile | Route & Window | Commit | Avg FPS | **1% Low** | Lowest / Highest | Draws/f | `gpu_wait` | Peak VRAM / RAM | Notes |
|---|---|---|---:|---:|---|---:|---:|---|---|
| **1440p FSR 4 Balanced, RT ON** (`BENCH_USE_CONF=1`) | `downtown` (330 s) | `cd7ed51` | **34.2** | **21.9** | 20.9 / 71.2 | 6,748 | 15.95 ms | 14.2 / 5.0 GB | Latest full 6-min RT baseline (`0` errors, `0` gaps `>1.4 s`) |
| 1440p FSR 4 Balanced, RT ON (`BENCH_USE_CONF=1`) | `downtown` (330 s) | `d50eae9` | 34.3 | 21.9 | 24.2 / 55.7 | 6,664 | 16.08 ms | 15.5 / 4.9 GB | Blank-texture guard (`picked_blank 6,205 → 429`) |
| 1440p FSR 4 Balanced, RT ON (`BENCH_USE_CONF=1`) | `downtown` (330 s) | `b2676d6` | 30.1 | 13.3 | — | — | — | 12.7 GB | Pre-stability baseline (`+4.1` avg / `+8.6` 1% low since) |
| **1440p FSR 4 Balanced, RT OFF** (`BENCH_USE_CONF=1`) | `downtown` (90 s) | `d50eae9` | **40.1** | **28.9** | 34.0 / 48.8 | — | — | 13.7 / 4.6 GB | Quick 2-min check (30 s skip + 90 s) |
| 4K FSR 4 Quality, RT ON (PortWatch standard) | `downtown` (330 s) | `69a1575` | 22.8 | 10.5 | 4.2 / 36.8 | — | — | 14.6 / 5.0 GB | Pre-stability 4K baseline (post-`732f275` refresh pending) |
| 4K FSR 4 Quality, RT OFF (PortWatch standard) | `downtown` (330 s) | `2560504` | 30.4 | 15.5 | 18.0 / 49.8 | — | — | 13.1 / 4.5 GB | Pre-stability 4K baseline (post-`732f275` refresh pending) |

Subsequent live driving on `443cac0` (VA-reuse invalidation + queued physical upload guard) eliminated the final 1-frame road texture flashes and cut `written_uploaded_again` from `34.99` to `3.25/frame` (`picked_textures pass_ms` `6.55 → 5.07 ms`); a fresh 6-min `downtown` run on `main` will update the table above.

## How to Run a Standardized Benchmark

All comparable benchmarks use the built-in deterministic **`downtown`** route (`VICTORY_BENCH_ROUTE=downtown`): a 2400 m noclip lap around the city (`-2600, -1000`) at fixed 12:00 sunny weather, no wanted level, and 30 m/s. One full lap takes ~5 min 20 s plus a 30 s warm-up skip, so always use **`VICTORY_BENCH_MINUTES=6`** (330 s measured).

> Do **not** submit `VICTORY_BENCH_ROUTE=drive` in PR comparisons: the AI driver chooses different traffic paths per run, so its numbers are not comparable.

### 1. Prepare a clean run

1. Build `victory.exe` from the exact commit under test (`PKG=victory ./build.sh build` in the `development` distrobox). If shaders, the translator, or Mesa changed, run `./run.sh shaders` and `./run.sh warm` first so shader compilation does not pollute the benchmark.
2. Confirm no leftover game process or scope is running:
   ```sh
   systemctl --user list-units --state=active 'um-*.scope'
   pgrep -af 'victory\.exe|game_scarlett_master'
   ```
3. Keep the disk and GPU idle (no builds, downloads, copies, or recording overlays unless kept identical between baseline and PR runs).

### 2. Arm system telemetry (recommended)

In a separate terminal (or background job), start the hardware sampler before launching the game:

```sh
./tools/sample.sh
```

It waits automatically for `victory.exe run`, logs GPU/CPU/clock/power samples to `local/perf/samples-<ts>.csv`, and exits when the benchmark closes.

### 3. Run the benchmark

Always pass **`BENCH_NO_RESTART=1`** so `run.sh` exits cleanly after writing `bench_stats.txt`, `bench_results.txt`, `buildwatch_report.txt`, `buildwatch_benchmark.json`, and `screenshot.png` under `local/benchmark/<ts>-<mode>/` instead of restarting into normal play.

**Standard 4K FSR 4 Quality profile ([PortWatch Lab](https://portwatch-vi.xyz/lab/#report)-compatible):**

```sh
# Ray tracing ON
./run.sh play VICTORY_BENCH=rt VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_NO_RESTART=1 > local/run/play-bench-rt.log 2>&1

# Ray tracing OFF
./run.sh play VICTORY_BENCH=nort VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_NO_RESTART=1 > local/run/play-bench-nort.log 2>&1
```

**1440p FSR 4 Quality profile ([BuildWatch](https://buildwatch.online/)-aligned, labeled `-buildwatch`):**

```sh
# Ray tracing OFF (matches BuildWatch's VIctory-xmem test spec: Series X, 2560x1440, FSR Quality, FG off)
./run.sh play VICTORY_BENCH=nort BENCH_PROFILE=buildwatch VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_NO_RESTART=1 > local/run/play-bench-nort-buildwatch.log 2>&1

# Ray tracing ON at 1440p FSR 4 Quality
./run.sh play VICTORY_BENCH=rt BENCH_PROFILE=buildwatch VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_NO_RESTART=1 > local/run/play-bench-rt-buildwatch.log 2>&1
```

Every `VICTORY_BENCH` run automatically generates both `bench_results.txt` (formatted for PortWatch Lab's form) and `buildwatch_report.txt` + `buildwatch_benchmark.json` (formatted for BuildWatch's Discord review submissions and `builds.js` benchmark telemetry, including `0.1%` low, `Min Equiv`, `median / p90 / p95 / p99 / longest` ms, `> 50 ms` / `> 100 ms` frame counts, and 6-point VRAM growth). On slow or cold-cache storage, pass `VICTORY_BENCH_GROUND_WAIT=120` (valid `60..300`, matching both A/B arms).

**Custom `run.conf` profile (e.g., 1440p FSR 4 Balanced, labeled `-conf`):**

```sh
# Ray tracing ON using your run.conf resolution, FSR preset, and CONSOLE
./run.sh play VICTORY_BENCH=rt VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_USE_CONF=1 BENCH_NO_RESTART=1 > local/run/play-bench-rt-conf.log 2>&1

# Ray tracing OFF using your run.conf settings
./run.sh play VICTORY_BENCH=nort VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_USE_CONF=1 BENCH_NO_RESTART=1 > local/run/play-bench-nort-conf.log 2>&1
```

### 4. Analyze the results

1. Inspect `local/benchmark/<ts>-<mode>/bench_stats.txt` and `bench_results.txt`. Verify:
   - `route=downtown`
   - `route_status=ran`
   - `seconds=330` (for a 6-minute run)
   - No `INVALID RUN` or `INCOMPLETE` banner in `bench_results.txt`.
2. Take the UTC route-start timestamp from the log (`grep -a 'bench_route:' local/run/play-bench-*.log`) and run `tools/analyze.py`:
   ```sh
   python3 tools/analyze.py local/run/play-bench-rt.log local/perf/samples-<ts>.csv <route-start-UTC>
   ```
   This reports draw-band FPS (`4-6k`, `6-8k`, `8-10k`), `gpu_wait_ms`, `preparing_ms`, GPU busy %, clocks, power, and 5-second windows.
3. Check for stability regressions in the log: `0` Vulkan/runtime errors and `0` gameplay gaps `> 1.4 s` between `stats: clock` lines.

## Submitting Benchmark Proof in a PR

For any PR that changes frame rate, memory residency, sync barriers, texture streaming, or RADV/vkd3d patches:

1. Run the same benchmark command on **both** the base `main` commit (Before) and your PR branch (After) on the **same machine** with identical `run.conf` and driver/Proton versions.
2. Copy [`PR-TEMPLATE.md`](PR-TEMPLATE.md) into your PR description and fill in both columns.
3. Drag `local/benchmark/<ts>-<mode>/screenshot.png` directly into the GitHub PR description if visual changes are involved. **Do not commit `.png`, `.csv`, or `.log` files to git** — the repository asset policy (`xtask/src/policy.rs`) only permits reviewed text formats (`.md`, `.txt`, `.json`).

## Archiving Published Results (`benchmarks/results/`)

When updating published reference baselines in this repository, add one Markdown report per milestone under `benchmarks/results/`:

```text
benchmarks/results/YYYY-MM-DD-<hardware-or-profile>.md
```

Include the exact hardware/software stack, commit SHA, command line, raw `bench_stats.txt` values, `tools/analyze.py` summary, and comparison against the previous baseline, then update the summary table at the top of this file.
