# Community hardware benchmarks (2026-12-12)

Standardized 6-minute (`330 s` measured after `30 s` warm-up) `downtown` benchmark reports shared by community contributors across RDNA 2, RDNA 3 (8 GB), and RDNA 4, along with the automated CPU-bound watcher on Core i5-10400 + RX 9060 XT 16 GB.

These runs use different builds, CPUs, kernels, and settings, so check each section's stack and `run.conf` notes before comparing FPS across cards.

## Summary across devices

| GPU (generation) | CPU & RAM | Profile & mode | Build | Avg FPS | 1% low | 0.1% low | Median / max ms | Peak VRAM / RAM | Source |
|---|---|---|---|---:|---:|---:|---|---|---|
| RX 9070 XT 16 GB (RDNA 4) | Ryzen 9 7900X3D, 32 GB | 1440p FSR 4.1.2 Quality, HWRT on (stock BuildWatch) | `fea0f4e` + PRs `#1076` to `#1081` | 54.2 to 55.4 | (min 1s 35.4) | n/a | 18.7 / 72.9 (63.2) | 12.6 to 12.9 GB | [@ModifyMe (#1092)](https://github.com/lobomfz/VIctory-xmem/issues/1092) |
| RX 9070 XT 16 GB (RDNA 4) | Ryzen 9 7900X3D, 32 GB | 1440p 0.60 scale + draw trims, HWRT on (full horizon) | `--release` + PRs `#1019`, `#1059`, `#1096`, `#1097`, `#1101`, `#1104` | 53.2 | 31.4 | 22.6 | 18.6 / 88.9 | 12.7 GB | [@ModifyMe (#1092)](https://github.com/lobomfz/VIctory-xmem/issues/1092) |
| RX 9070 XT 16 GB (RDNA 4) | Ryzen 9 7900X3D, 32 GB | 1440p + Direct MLFG 4.0.2, HWRT on (full horizon) | Same as above | 49.8 base (~99.6 disp) | 29.3 base | 21.7 base | 19.8 / 73.3 | 12.8 GB | [@ModifyMe (#1092)](https://github.com/lobomfz/VIctory-xmem/issues/1092) |
| RX 6900 XT 16 GB (RDNA 2) | Ryzen 9 7900X, 64 GB | 1440p FSR 4 Quality, HWRT on (`BENCH_PROFILE=buildwatch`) | `unstable` (`4c130877`) | 41.8 | 30.1 | 21.9 | 24.3 / 57.8 | 12.7 / 4.3 GB | [@DrArroway (#1029)](https://github.com/lobomfz/VIctory-xmem/issues/1029) |
| RX 6900 XT 16 GB (RDNA 2) | Ryzen 9 7900X, 64 GB | 1440p FSR 4 Quality, HWRT on (`BENCH_PROFILE=buildwatch`, `VRS=off`) | `unstable` (`b4f8667e`) | 41.5 | 28.1 | 19.0 | 24.3 / 88.5 | 13.4 / 6.7 GB | [@DrArroway (#1029)](https://github.com/lobomfz/VIctory-xmem/issues/1029) |
| RX 7600 8 GB (RDNA 3) | Ryzen 7 5700X, 32 GB | 1080p Series S, FSR 4 Host, HWRT on (`VICTORY_MIP_DROP=1`) | `main` (`fb940ae`) | 34.7 | 21.1 | 15.7 | 28.1 / 76.0 | 8.00 / 4.3 GB | [@rianterra2005129-dotcom (#996)](https://github.com/lobomfz/VIctory-xmem/issues/996) |
| RX 9060 XT 16 GB (RDNA 4, CPU-bound) | Core i5-10400, 16 GB | 1080p FSR 4 Quality, HWRT on (watcher Run #27) | `unstable` (`f5dd478`) | 21.4 | 10.7 | 8.5 | 45.9 / 139.8 | 12.6 / 3.2 GB | [#1036](https://github.com/lobomfz/VIctory-xmem/issues/1036) |
| RX 9060 XT 16 GB (RDNA 4, CPU-bound) | Core i5-10400, 16 GB | 1080p FSR 4 Quality, RT off (watcher Run #27) | `unstable` (`f5dd478`) | 22.5 | 11.2 | 8.8 | 41.9 / 133.0 | 12.5 / 3.0 GB | [#1036](https://github.com/lobomfz/VIctory-xmem/issues/1036) |

## AMD Radeon RX 9070 XT 16 GB (RDNA 4)

Reported by [@ModifyMe](https://github.com/ModifyMe) in [#1092](https://github.com/lobomfz/VIctory-xmem/issues/1092).

| Component | Spec |
|---|---|
| CPU | AMD Ryzen 9 7900X3D (12C/24T, `amd_x3d_mode=cache`, THP `defrag=never`) |
| GPU | AMD Radeon RX 9070 XT 16 GB (`RADV GFX1201`, `0x1002:0x7550`, ReBAR on, mild core undervolt) |
| RAM | 32 GB (30.5 GiB usable) |
| OS & display | CachyOS Linux `7.3.5`, KDE Plasma 6 Wayland, `2560x1440` at 144 Hz VRR |
| Runtime | `proton-cachyos-slr` native Wayland (`winewayland.drv=b`, `ntsync`), patched Mesa `26.3.1`, patched `vkd3d-proton` (`71cae091`), FSR `4.1.2` + Direct MLFG `4.0.2` |

### Results (330 s `downtown`, 1440p, HWRT on)

- Stock BuildWatch FSR 4.1.2 Quality (`fea0f4e` plus PRs `#1076` to `#1081`, `VICTORY_CROSS_QUEUE_JOIN=0`, No-FG): `54.2` avg FPS on Lap 1 and `55.4` on Lap 2 (`min 1s 35.4`), `18.7 ms` median, `22.2 ms` p90, `72.9 / 63.2 ms` max (`0` frames over `80 ms` across `36,113` frames), `12.6 to 12.9 GB` peak VRAM.
- Tuned No-FG (`0.60` scale + draw trims, full-horizon skyline, `--release` plus PRs `#1019`, `#1059`, `#1096`, `#1097`, `#1101`, `#1104`): `53.2` avg FPS, `31.4` 1% low, `22.6` 0.1% low, `18.6 ms` median, `31.9 ms` p99, `88.9 ms` max (`0` frames over `100 ms`), `12.7 GB` peak VRAM, `0` HWRT losses. (An earlier `56.6` tuned run from the same thread had a lower-draw camera pitch and is excluded here.)
- Tuned Direct MLFG `4.0.2` (full-horizon skyline): `49.8` base FPS (`~99.6` displayed, `93.8` base peak), `29.3` base 1% low, `21.7` base 0.1% low, `19.8 ms` median, `73.3 ms` max (`0` frames over `100 ms`), `present_max 0.02 ms`, `interp 0.68 ms`, `12.8 GB` peak VRAM.

### RDNA 4 tuning notes from telemetry

- `VICTORY_CROSS_QUEUE_JOIN=0` gave the largest frame-rate and pacing improvement on RX 9000.
- Under `VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`, keep `VKD3D_SWAPCHAIN_LATENCY_FRAMES=6` (default). Lowering it to `4` introduced `4 to 6 ms` present stalls because Direct FG issues two DXGI presents per real frame. Capping base FPS inside the monitor's VRR ceiling (for example `VICTORY_FRAME_INTERVAL_MS=14.5` on 144 Hz) prevents menus and interiors from overshooting VRR under `MAILBOX`.
- `VICTORY_HW_RT_PACK=0` avoided water and streaming page faults on RDNA 4. `VICTORY_VRS=off` kept cleaner image quality with almost no speed difference because the GPU sits at `99%` busy with `6 to 8%` memory controller activity (front-end and barrier bound).
- Follow-up comments in `#1092` also explore local experimental Mesa RADV patches; those numbers are kept out of the table above so the summary reflects repository builds.

## AMD Radeon RX 6900 XT 16 GB (RDNA 2)

Reported by [@DrArroway](https://github.com/DrArroway) in [#1029](https://github.com/lobomfz/VIctory-xmem/issues/1029).

| Component | Spec |
|---|---|
| CPU | AMD Ryzen 9 7900X |
| GPU | AMD Radeon RX 6900 XT 16 GB (`RADV NAVI21`, `0x1002:0x73bf`, ReBAR on) |
| RAM | 64 GB DDR5-6000 (`62 GB` usable) |
| OS & runtime | CachyOS (`Linux 7.3.7-1-cachyos`), `GE-Proton11-15`, patched Mesa `26.3.1`, patched `vkd3d-proton` (`71cae091b065`) |

### Results (1440p, HWRT on, `VICTORY_PAGES=0`)

- 6-minute BuildWatch `downtown` (`unstable` `4c130877`, 1440p FSR 4.1.2 Quality, `330 s` / `13,790` frames, mean `6,767` draws): `41.8` avg FPS, `30.1` 1% low, `21.9` 0.1% low, `24.3 ms` median, `28.5 ms` p90, `29.8 ms` p95, `33.3 ms` p99, `57.8 ms` max (`7` frames over `50 ms`, `0` over `100 ms`), `12.7 GB` peak VRAM, `4.3 GB` peak RAM, `0` errors, `0` GPUVM faults, `0` HWRT losses.
- 6-minute BuildWatch `downtown` (`unstable` `b4f8667e`, `330 s` / `13,685` frames, `VICTORY_VRS=off`): `41.5` avg FPS, `28.1` 1% low, `19.0` 0.1% low, `24.3 ms` median, `35.6 ms` p99, `88.5 ms` max (`15` frames over `50 ms`, `0` over `100 ms`), `13.4 GB` peak VRAM, `6.7 GB` peak RAM, `0` GPUVM faults, `0` HWRT losses across `68.28M` BLAS lookups.
- Paired VRS test on `b4f8667e`: `VICTORY_VRS=opaque_1x2` dropped average frame rate to `39.0` FPS (`-2.5` FPS, `28.0` 1% low, `127.4 ms` max) and added shimmer on glossy car paint, confirming `VICTORY_VRS=off` as the right default for RDNA 2 HWRT.
- 76-minute Act 1 soak at native `2560x1440` (`4c130877`, `VICTORY_FSR=0`, `VICTORY_RENDER_SCALE=1.0`, HWRT on): `36.8` median FPS (`37.0` mean, `29.7` p10, `44.5` p90), `27.2 ms` median, `42.4 ms` p99, `0` HWRT losses across `1,145,451,765` BLAS lookups (`655 MB` HWRT memory), `262` texture blocks returned to the GPU, `0` crashes, `0` GPUVM faults.

## AMD Radeon RX 7600 8 GB (RDNA 3)

Reported by [@rianterra2005129-dotcom](https://github.com/rianterra2005129-dotcom) in [#996](https://github.com/lobomfz/VIctory-xmem/issues/996).

| Component | Spec |
|---|---|
| CPU | AMD Ryzen 7 5700X (8C/16T) |
| GPU | AMD Radeon RX 7600 8 GB (`RADV`, `0x1002:0x7480`, ReBAR on) |
| RAM | 32 GB (`31.3 GiB`) |
| OS & runtime | CachyOS (`Linux 7.3.8-1-cachyos`), `proton-cachyos-slr` (`ntsync`) |

### Results (1080p, `CONSOLE=series-s`, `VICTORY_MIP_DROP=1`)

- 6-minute `downtown` HWRT on (`main` `fb940ae`, `1920x1080`, `VICTORY_FSR_HOST=1`, Frame Gen off, `330 s` / `11,436` frames): `34.7` avg FPS, `21.1` 1% low, `15.7` 0.1% low, `13.2` Min Equiv, `28.1 ms` median, `36.9 ms` p90, `40.0 ms` p95, `47.4 ms` p99, `76.0 ms` max (`71` frames over `50 ms`, `0` over `100 ms`), `8.00 GB` peak VRAM (`+0.26 GB` growth across the window), `4.3 GB` peak RAM, `92%` GPU load at `87 W`, `0` crashes.
- 1080p RT off playtest with 30 FPS cap (`main` `d8fd79b`, `1280x720` to `1920x1080` FSR 4 Host, `VICTORY_FRAME_INTERVAL_MS=33.333`): steady `30.0` FPS (`33.3 ms` median, `28.9` 1% low, `28.5` 0.1% low, `35 ms` max, `0` hitches, `6.5 / 7.0 GB` VRAM).

### 8 GB VRAM notes

- Running `CONSOLE=series-s` with `VICTORY_MIP_DROP=1` keeps an 8 GB card crash-free across a full 330 s HWRT lap with zero spikes over `100 ms`.
- Setting `VICTORY_MIP_DROP=0` on 8 GB cards exhausts VRAM (`textures picked by index: the card has no room for more`) and stops large areas of water from loading.

## Core i5-10400 + RX 9060 XT 16 GB (CPU-bound watcher)

Automated `unstable` regression watcher tracked in [#1036](https://github.com/lobomfz/VIctory-xmem/issues/1036) on an Intel Core i5-10400 (6C/12T), 16 GB RAM, and AMD Radeon RX 9060 XT 16 GB (RDNA 4) at 1080p FSR 4 Quality (`downtown`, `330 s`).

- Run #27 (`unstable` `f5dd478`), HWRT on: `21.4` avg FPS (`7,050` frames, `5,877` mean draws), `10.7` 1% low, `8.5` 0.1% low, `45.9 ms` median, `93.7 ms` p99, `139.8 ms` max, `12.6 GB` peak VRAM, `3.2 GB` peak RAM, `0` errors, `0` HWRT losses across `31.48M` lookups.
- Run #27 (`unstable` `f5dd478`), RT off (`nort`): `22.5` avg FPS (`7,416` frames, `5,409` mean draws), `11.2` 1% low, `8.8` 0.1% low, `41.9 ms` median, `89.6 ms` p99, `133.0 ms` max, `12.5 GB` peak VRAM, `3.0 GB` peak RAM, `0` errors, `0` clock gaps over `1.4 s`.
- On both runs the RX 9060 XT sits at `66 to 68%` sysfs GPU busy (`39 to 40 W`) with `15 to 18 ms` `preparing_ms` per frame, showing how strongly a 6-core older CPU bottlenecks submission prep even when the GPU has headroom.
