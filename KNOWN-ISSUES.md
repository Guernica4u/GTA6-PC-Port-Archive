# Known issues (community report)

Reports below come from users, not from the maintainer. They are collected here
because issue creation is disabled on this repository.

## 1. `shaders` (Translate Shaders) deadlocks at random positions around 19,000 translated programs

**Severity:** blocks a full shader pre-translation; the game itself still runs
(it compiles the rest on demand).

### What happens

`victory.exe shaders <game dir> --progress` (launcher: **Translate Shaders**)
translates roughly 19,000 programs and then stops making progress. The file
counter keeps advancing while the translated-shader counter freezes, and the
process stays alive with a growing working set (observed 5-13 GB).

`WARM USED` and `WARM ALL` on the same cache complete normally, so the hang is
specific to the translate/precompile path.

### Evidence that it is a race, not one bad program

Three runs on the same machine, same game data, same cache state:

| run | worker threads | per-program timeout | result |
|-----|----------------|---------------------|--------|
| 1 | default (16) | 120 s | reached 19,000, froze at **19,262** |
| 2 | default (16) | 45 s | froze at 19,262 while files advanced, exited 1 |
| 3 | 2 | 30 s | froze at **the very first file** |

A local build was instrumented to print `TRANSLATE-START <hash>` before each
program and to run each program on its own thread with a timeout. In run 1 the
last printed hashes had no matching completion, and different runs froze on
different hashes (for example `a5a6cb3b6bd8855b`, `21261d46723804e3`,
`71380d2c16ab74da` in one run, `b5552512a4220d1b` in another). Skipping the
recorded hashes and restarting the process only moves the freeze to a new
position, so a skip list never converges.

### Environment

- GPU: AMD Radeon RX 9070 XT (16 GB), driver from 2026-11
- CPU: Intel i7-13700K, 32 GB DDR5, 32 GB pagefile on NVMe
- OS: Windows 11 10.0.22000
- Builds affected: 2026-12-03 07:38, 2026-12-03 16:53, 2026-12-04 07:03 and 07:59
  (v0.2.0 and v0.5.0)
- Console mode: Xbox Series X, ray tracing off, PC FSR 4, output 2560x1440

### Suggested direction

The freeze looks like a lock that is held by a worker that never returns:
once one program stalls, the other workers block too, so a per-program timeout
cannot recover inside the same process (only killing the process does). If a
global lock is involved in `victory_hle::modules::d3d12x::precompile`, giving
each program its own state or releasing the lock around the translate call
would make the batch resumable.

### Workaround for users

Do not use **Translate Shaders**. Use **Warm Used** / **Warm All**; programs
that are still missing are translated on demand while playing and are cached.

## 2. Performance regression after 2026-12-03 16:53 on AMD (13-16 fps vs 30 fps)

**Severity:** makes the newer builds unplayable on this machine.

### What happens

A configuration that holds 30 fps on the 2026-12-03 07:38 build drops to
13-16 fps on the 2026-12-04 builds. The per-frame breakdown from the layer
itself shows where the time goes:

```
16.5 fps | 60.5 ms (prep 29.0 ms, gpu 26.8 ms, present 0.1 ms, readback 18.0 ms)
13.1 fps | 76.3 ms (prep 29.7 ms, gpu 43.5 ms, present 0.1 ms, readback 18.8 ms)
```

- `readback` is 18-26 ms on every frame even with frame generation disabled.
- `prep` is ~29 ms.
- Lowering every quality tier to its minimum and dropping the render resolution
  from 1920x1080 to 1280x720 did not move `prep` or `readback` at all.

Reverting the swap chain to two buffers and disabling `ALLOW_TEARING` in
`crates/victory-gpu/src/host/present.rs` did not change the numbers either.

### Environment

Same machine as above. Working build: 2026-12-03 07:38 (`0.2.0`), 30 fps,
frame time 33.3 ms, 1% low 29, GPU 25 ms, `readback` not measurable.
