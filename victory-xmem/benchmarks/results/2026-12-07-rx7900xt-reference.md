# Reference Benchmark Results — RX 7900 XT (2026-12-07)

Baseline benchmark record for `lobomfz/VIctory-xmem` after the 50-stage stability campaign (`0627ba6`) and the RADV / barrier / texture-streaming visual fixes (`ff0213a` → `b6bfb70` → `d50eae9` → `cd7ed51` → `443cac0`). Detailed per-stage history remains in [`docs/ARCHITECTURE-PERF.md`](../../docs/ARCHITECTURE-PERF.md).

## System Stack

| Component | Details |
|---|---|
| CPU | AMD Ryzen 7 7800X3D (8C/16T) |
| GPU | AMD Radeon RX 7900 XT 20 GB (`RADV NAVI31`, `0x1002:0x744c`, ReBAR enabled) |
| RAM | 32 GB (30.4 GiB usable) |
| OS / Desktop | Bazzite 45 (`bazzite-dx-gnome`, GNOME on Wayland) |
| Kernel | `7.3.6-ogc4.1.fc45.x86_64` |
| Proton | `GE-Proton11-16-x86_64` |
| Mesa / RADV | `mesa-26.3.1` + [`patches/mesa.patch`](../../patches/mesa.patch) (`RADV_LAZY_L2_WRITEBACK=3`, `radv_disable_dcc_stores=true`) |
| vkd3d-proton | `71cae091` + [`patches/vkd3d.patch`](../../patches/vkd3d.patch) |
| FSR 4 / DXC | FidelityFX SDK `v2.4.0`, `amdxcffx64` `v4.1.1`, DXC `v1.9.2609` |
| Rust | `1.98.1` (`x86_64-pc-windows-msvc`) |
| Pipeline Cache | `3b7ee3e07b4550ad` |

### `run.conf` Used for `-conf` Runs (besides `GAME`)

```sh
CONSOLE=series-x
VICTORY_OUTPUT=2560x1440
VICTORY_FULLSCREEN=1
VICTORY_FULLSCREEN_RES=2560x1440
VICTORY_FSR=balanced
VICTORY_BVH_BUILDER=1
VICTORY_UI_PLANE=3840x2160
```

*(Automated benchmarks force `VICTORY_FRAME_INTERVAL_MS=0` uncapped and `VICTORY_BVH_BUILDER=1|0` per `VICTORY_BENCH=rt|nort`.)*

---

## 1. 1440p FSR 4 Balanced — Ray Tracing ON (`downtown`, 330 s measured)

Command:

```sh
./run.sh play VICTORY_BENCH=rt VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_USE_CONF=1 BENCH_NO_RESTART=1
```

### Progression Across Milestones

| Milestone | Run ID | Avg FPS | **1% Low** | Lowest / Highest | Draws/f | `fit@6500` (`gpu_wait`) | `>45 / >60 / >80 / >100 ms` | Peak VRAM / RAM | Errors / Gaps `>1.4 s` |
|---|---|---:|---:|---|---:|---:|---:|---|---|
| Pre-stability baseline (`b2676d6`) | `20261206-090256-rt-conf` | 30.1 | 13.3 | — | — | — | — | 12.7 GB / — | 0 / 0 |
| Stage 50 stability (`0627ba6`) | `20261207-100507-rt-conf` | 34.3 | 21.0 | 21.7 / 54.5 | 6,127 | 30.51 ms (16.21) | — / 17 / 3 / 1 | — | 0 / 0 |
| RDNA 3 L2 + DCC fix (`ff0213a`) | `20261207-125232-rt-conf` | 33.5 | 20.5 | 19.6 / 54.3 | 6,315 | 31.11 ms (17.09) | 202 / 27 / 9 / 2 | 15.4 / — GB | 0 / 0 |
| Descriptor & SDMA guard (`b6bfb70`) | `20261207-152935-rt-conf` | 33.5 | 20.7 | 20.2 / 59.8 | 6,620 | 30.92 ms (16.25) | — | 15.4 / 4.9 GB | 0 / 0 |
| Blank & sharp-mip guard (`d50eae9`) | `20261207-184703-rt-conf` | 34.3 | 21.9 | 24.2 / 55.7 | 6,664 | 29.84 ms (16.08) | 132 / 13 / 2 / 1 | 15.5 / 4.9 GB | 0 / 0 |
| **Barrier & CB/DB sync (`cd7ed51`)** | **`20261207-203350-rt-conf`** | **34.2** | **21.9** | **20.9 / 71.2** | **6,748** | **30.45 ms (15.95)** | **144 / 11 / 2 / 2** | **14.2 / 5.0 GB** | **0 / 0** |

### Raw `bench_stats.txt` (`20261207-203350-rt-conf`, `cd7ed51`)

```ini
width=2560
height=1440
route=downtown
route_status=ran
route_skip=30
seconds=330
frames=11293
average=34.2
low_1pct=21.9
lowest=20.9
highest=71.2
vram_gb=14.2
ram_gb=5.0
```

- **Telemetry (`samples-20261207-203351.csv`, `go 19:36:05Z..19:41:35Z`):** `card busy 99.9%`, `sysfs gpu_busy 97.6%`, `mem_busy 7.3%`, `power 191.5 W`, `sclk 2,755.5 MHz`, `mclk 1,249 MHz`, `picked_textures` max `touch_wait / settle / page_move = 0.0 ms`, `slots shown = 1.12 f`, `picked_blank / filled later = 447 / 15`, `waits` `skipped 4 / full RAW 209`.

---

## 2. 1440p FSR 4 Balanced — Ray Tracing OFF (`downtown`, 90 s quick check)

Command:

```sh
./run.sh play VICTORY_BENCH=nort VICTORY_BENCH_MINUTES=2 VICTORY_BENCH_ROUTE=downtown BENCH_USE_CONF=1 BENCH_NO_RESTART=1
```

### Raw `bench_stats.txt` (`20261207-201920-nort-conf`, `d50eae9`)

```ini
width=2560
height=1440
route=downtown
route_status=ran
route_skip=30
seconds=90
frames=3614
average=40.1
low_1pct=28.9
lowest=34.0
highest=48.8
vram_gb=13.7
ram_gb=4.6
```

*(Short 2-minute check — 30 s skip + 90 s measured — rather than a full 6-minute lap; a full 6-minute `nort` lap on current `main` will replace this entry.)*

---

## 3. 4K FSR 4 Quality — PortWatch Standard (`downtown`, 330 s measured, Pre-Stability)

Commands:

```sh
./run.sh play VICTORY_BENCH=nort VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_NO_RESTART=1
./run.sh play VICTORY_BENCH=rt   VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_NO_RESTART=1
```

| Mode | Commit & Run ID | Avg FPS | **1% Low** | Lowest / Highest | Frames | Peak VRAM / RAM |
|---|---|---:|---:|---|---:|---|
| 4K FSR 4 Quality, **RT OFF** | `2560504` (`20261206-013849-nort`) | 30.4 | 15.5 | 18.0 / 49.8 | 10,025 | 13.1 / 4.5 GB |
| 4K FSR 4 Quality, **RT ON** | `69a1575` (`20261206-085515-rt`) | 22.8 | 10.5 | 4.2 / 36.8 | 7,538 | 14.6 / 5.0 GB |

*(Both 4K runs predate the Dec 7 stability campaign and visual fixes; re-running 6-min 4K `nort`/`rt` on `main` is the next reference refresh.)*

---

## 4. Post-`cd7ed51` Visual & Streaming Fix (`443cac0`, Live Driving Verification)

Commit `443cac0` (VA-reuse invalidation + byte-exact/physical `watch::queued` guard) was verified via live driving (`play-20261207-221742.log` + `samples-20261207-221744.csv`, 24 × 5 s windows vs. `play-20261207-214131.log`, 31 × 5 s windows):

- **Visuals:** 1-frame road wrong-texture / dark-blotch flashes eliminated.
- **`written_uploaded_again`:** `34.99` (max `93.67`) → **`3.25/frame`** (max `13.50`, `-90.7%` / 10.8× less).
- **`written_under`:** `42.15` (max `110.30`) → **`8.80/frame`** (max `52.47`, `-79.1%`).
- **`picked_textures pass_ms`:** `6.55 ms` (max `13.76`) → **`5.07 ms`** (max `10.24`, `-1.48 ms`).
- **Framerate / stability:** `32.79 fps` avg (`7,266` draws/f, `gpu_wait 16.40 ms`, `worst-10% 29.4 fps`, `0` errors, `0` gameplay clock gaps `> 1.4 s`).
