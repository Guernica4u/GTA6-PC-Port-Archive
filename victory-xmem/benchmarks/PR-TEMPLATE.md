## Benchmark Proof

### Command & Profile
```sh
./run.sh play VICTORY_BENCH=rt VICTORY_BENCH_MINUTES=6 VICTORY_BENCH_ROUTE=downtown BENCH_USE_CONF=1 BENCH_NO_RESTART=1
```
- **Profile:** `1440p FSR 4 Balanced (BENCH_USE_CONF=1)` / `4K FSR 4 Quality (standard)` *(pick one)*
- **Route:** `downtown` (`route_status=ran`, `30 s` skip + `330 s` measured)

### System Stack
- **CPU / GPU / RAM:** `<e.g. Ryzen 7 7800X3D / RX 7900 XT 20 GB (ReBAR on) / 32 GB>`
- **OS / Kernel:** `<e.g. Bazzite 45, Linux 7.3.6>`
- **Proton / Mesa / vkd3d:** `<e.g. GE-Proton11-16 / Mesa 26.3.1 (repo patch) / vkd3d-proton 71cae091>`
- **`run.conf` overrides (besides `GAME`):** `<e.g. CONSOLE=series-x, VICTORY_OUTPUT=2560x1440, VICTORY_FSR=balanced, VICTORY_BVH_BUILDER=1>`

### Before (`main`) vs. After (PR)

| Metric | Before (`<base-sha>`) | After (`<pr-sha>`) | Delta |
|---|---:|---:|---:|
| Average FPS | | | |
| **1% Low FPS** | | | |
| 0.1% Low / Min Equiv FPS | | | |
| Lowest / Highest (1 s) | | | |
| Frame times (`med / p99 / longest` ms) | | | |
| Slow frames (`>50 ms / >100 ms`) | | | |
| Draws / frame (`analyze.py`) | | | |
| `gpu_wait_ms` mean | | | |
| `preparing_ms` mean | | | |
| Peak VRAM / RAM (GB) | | | |
| Runtime errors / clock gaps `> 1.4 s` | `0 / 0` | `0 / 0` | |

### Verification Checklist
- [ ] Built cleanly with `victory.source` matching tested commits (`0` stale-binary overrides).
- [ ] Same machine, save, `run.conf`, driver, and Proton across Before and After runs.
- [ ] `route_status=ran` and `seconds=330` in both `bench_stats.txt` files (no `INVALID RUN` / `INCOMPLETE`).
- [ ] Visual sanity check clean (attach `screenshot.png` below in the GitHub PR comment if relevant; do not commit binaries).
