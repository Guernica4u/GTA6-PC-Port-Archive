# Tuning ReVIctory on a Ryzen 7 9800X3D, RX 7900 XTX and 32 GB (2026-12-01)

> **A dated record** (2026-12-01 to 2026-12-02, at commit `925ac0a` and the changes below).
> Defaults and switches have changed since; the main [README](../../README.md) has the
> current ones and the 2026-12-04 locked-coordinate benchmark.

One afternoon of runs on one PC: what limits a frame on this hardware, what was
changed (in the code, in Windows, in the launcher and in the title's own
settings), and what each change did. Every figure is the layer's own log of a
run, read as described under [The logs](#the-logs-and-how-the-figures-were-made).

**Result, real frames in the city** (the title's frames, before frame generation):

| | First run (17:04) | Final settings, longest run (run 9, 18:08) |
|---|---|---|
| Median of 5-second samples | 20.1 fps | **24.4 fps** |
| Worst 5-second sample | 17.9 fps | **22.0 fps** |
| Best 5-second sample | 25.6 fps | **27.7 fps** (35.8 in run 8) |
| Submitting thread's work a frame (median) | 37.7 ms | **26.2 ms** |
| Waiting for the card in it (median) | 14.7 ms | **0.5 ms** |
| Card busy (median) | 87 % | **98 %** |

With FSR 3.1 frame generation on (from run 5), about twice as many frames reach
the screen; the logs count only the title's own. On the way, a setting that
looks faster (the most worker threads) made it far worse: drops to 3.7 to 10
fps for half a minute at a time. That is gone.

Read differences of 10 % between runs with care: each run drove through a
different part of the city (5,000 to 12,800 draws a frame).

**On screen, with the final settings** (the in-game overlay, F3, read off two
photos of the monitor taken after run 8; the photos are not in the repository,
which takes no screenshots of the title, [docs/asset-policy.md](../asset-policy.md)):

| Place | Shown fps (frame generation) | Real fps | Frame | GPU busy | Submit | VRAM | Late lists |
|---|---|---|---|---|---|---|---|
| Standing at a road junction, open view | **58** | 29 | 34.3 ms (p90 52, max 34) | 100 % | 12.9 ms | 13.1 / 23.2 GB (56 %) | 133.2, 21 ms |
| Standing at a shop front, dense props | **54** | 27 | 36.0 ms (p90 1, max 36) | 100 % | 12.8 ms | 11.6 / 23.2 GB (50 %) | 148.8, 15 ms |

Standing still, the card is the limit (100 % busy) and the frame is 34-36 ms:
27-29 real fps, 54-58 on screen. VRAM stays near half of the 23.2 GB budget.
(The overlay's "Submit" is a different measure from the log's "submitting
thread worked" in the tables below, which counts all of that thread's time
in a frame.)

- [The PC](#the-pc)
- [What limits a frame here](#what-limits-a-frame-here)
- [What was changed](#what-was-changed)
- [Every run](#every-run)
- [Charts](#charts)
- [What did not help](#what-did-not-help)
- [Next things to try](#next-things-to-try)
- [The logs and how the figures were made](#the-logs-and-how-the-figures-were-made)
- [Undoing it](#undoing-it)

## The PC

| | |
|---|---|
| CPU | AMD Ryzen 7 9800X3D: 8 cores, 16 threads, one core complex (all cores alike, one 96 MB L3), integrated Radeon graphics on |
| GPU | AMD Radeon RX 7900 XTX, 24 GB (RDNA 3), driver 32.0.32029.2010; Smart Access Memory on, Radeon Chill and Boost off |
| Memory | 32 GB DDR5 (2 x 16 GB) at 5600 MT/s, the kit's highest |
| Storage | game on an NVMe drive (D:); Windows, the page file and ReVIctory's caches on another NVMe drive (C:) |
| Page file | was automatic (17 GB, commit limit 47.9 GiB); now fixed 32-48 GB on C: (commit limit 62.9 GiB) |
| Windows | Windows 11 Pro 10.0.26300, a custom power plan with no core parking |
| Display | 3840 x 2160, 60 Hz |
| ReVIctory | this repository at 925ac0a plus the changes below, release build |

The project was developed on a Ryzen 9 9950X3D, an RX 9070 XT and 64 GB; three
of its defaults did not fit this PC (below).

## What limits a frame here

Two things take turns:

1. **The layer's submitting thread** (`victory-submit`), which prepares the
   title's command lists for the card. At the start it worked 37.7 ms a frame:
   on its own a limit of about 26 fps. Inside that: waiting for the card so the
   title can read memory the card wrote (8.6 ms), waiting for descriptor-heap
   records (7.2 ms), waiting for lists not yet translated (5.6 ms), and its own
   preparing.
2. **The card**, 87 to 99 % busy. Once the thread got faster (run 7), the card
   was the limit at 99 %; with FSR Performance (run 8) it fell to 89 % and the
   thread was the limit again.

So the last runs sit where both are about even, at about 23 to 28 real fps in
busy streets, the card slightly ahead as the limit (run 9: 98 % busy). The README of the project reports 25 to 30 fps on its own,
faster PC.

## What was changed

### In the code (this repository)

| File | Change | Why |
|---|---|---|
| [crates/victory-gpu/src/cores.rs](../../crates/victory-gpu/src/cores.rs) | Threads a frame waits for are counted on processors whose cores are all alike, and get their priority | On a one-complex CPU (7800X3D, 9800X3D) the submitting thread stayed at "above normal" and its helpers at "normal", under the title's eight job workers at "highest". `VICTORY_LANE_PRIORITY` (on by default) did nothing there. `VICTORY_LANE_CORE=1` now works there too |
| [crates/victory-gpu/src/residency.rs](../../crates/victory-gpu/src/residency.rs), [draw.rs](../../crates/victory-gpu/src/draw.rs) | The caches sized for 32 GB or less turn on by the RAM alone (`VICTORY_RESIDENCY_LIMITED=0` / `1` to force) | They were tied to `VICTORY_RESIDENCY=1`, which neither the launcher nor `play.ps1` sets: a 32 GB PC got the caches sized for 64 GB |
| [apps/victory/src/launcher/choices.rs](../../apps/victory/src/launcher/choices.rs) | "Auto" worker threads on 16 logical processors or fewer is "Medium" (8 list threads, 4 helpers) | Run 3 against run 4 below. **No longer in the code:** the upstream v0.5.0 merge (2026-12-04) brought back upstream's Auto (12 + 5 on 16 logical processors); choose *Medium* by hand on an 8-core CPU |

Tests: `cargo test -p victory-gpu --lib -- cores residency` and
`cargo test -p victory --bin victory launcher` pass.

### In Windows

- **Page file: fixed, 32,768 to 49,152 MB on C:** (was automatic, 17 GB).
  Everything the layer holds counts against the commit limit, the card's own
  memory too, and a run commits about 30 GB. In run 1 the layer had 1 GB of
  commit left and let go of every cache it could. Commit limit now 62.9 GiB.
- **A proxy DLL removed from the game folder.** A `winmm.dll` of another mod
  ("DLSS-NR on AMD" / NeuralHub) loaded into every run, hooked loading,
  every `ExecuteCommandLists`, every `Present` and FSR's calls, and did nothing
  on this card (its parts need NVIDIA files). Renamed to `winmm.dll.disabled`.
  Run 7 is the first without it.
- An old `revictory.exe` (an earlier build) deleted from the game folder, so
  that only the current `victory.exe` is started.
- Checked and left as they are: RAM at its highest speed, Smart Access Memory
  on, Chill and Boost off, no core parking, memory integrity off, both drives
  healthy, pipelines warmed ("Warm used" done; none made while playing).

### In the launcher (final)

| Setting | Value | Note |
|---|---|---|
| Upscaler | **FSR Performance** (1080p to 4K) | the card 99 % -> 89 % busy (run 7 -> 8) |
| FSR version | FSR 4, with the lossy beta below | AMD's own FSR 4 costs this card more (no FP8 units); FSR 3 is the safe choice |
| Frame generation | on (FSR 3.1.6, the one the SDK offers this card) | about twice the frames on screen |
| Frame cap | uncapped (30 fps is the recommendation: steadier, and menus stop running at 700-1,000 fps) | |
| Console | Xbox Series X | |
| Ray-traced lighting | off | halves the frame rate |
| Fast renderer, Larger streaming limits, Software page table | on | the recommended defaults; the last brings the measured card-side gains with it |
| Extra GPU optimizations | off | measured as neutral by the project |
| In-place memory | off | |
| Worker threads | **Medium (8 thin, 4 wide)** | Max: stutter (runs 2-3) |
| Write a log | off | |
| Launch overrides | `VICTORY_TITLE_QUALITY=directionalShadowQuality=1,localShadowQuality=0` | sun shadow cascades 2048 -> 1280 px, lamp shadow tiles 512 -> 384 px |

The saved files are in [settings/](settings/): `launcher.txt` and `overlay.txt`
as `%LOCALAPPDATA%\revictory` holds them.

### FSR 4 on RDNA 3: a third-party beta

AMD's SDK offers FSR 4.1.2 to the 7900 XTX, but its network is made for RDNA 4's
FP8 units. From run 6 on, `D:\game\fidelityfx\` (a folder ReVIctory prefers to
its own copy of AMD's files) holds AMD's loader and frame generation plus
`fsr4.1.2-lossy-beta1-cyboman` from
[zgauthier2000/fsr4-shader-performance-overrides](https://github.com/zgauthier2000/fsr4-shader-performance-overrides):
FSR 4's network on a smaller grid with the Lite model ([its settings](settings/fsr4-lossy-beta.ini.txt)).
It is unsigned, a beta, made for OptiScaler, and changes the picture (softer
fine detail, dimmer thin lines in motion, longer ghosts in some scenes). The
layer accepts it (`4.1.2-lossy-beta1-cyboman` is taken as FSR 4.1.2) and it ran
without faults; it costs the card about what FSR 3 does (run 5 against run 6).
AMD's file is kept beside it as `amd_fidelityfx_upscaler_dx12.dll.orig`.

### In the title's own settings

`%LOCALAPPDATA%\revictory\data\7952987A\storage\settings\settings.xml` is
read when the title starts ([`docs/title-patch-candidates.md`](https://github.com/VGLALALA/ReVictory-RDNA3/blob/98959f3677f75f9c7ed59f0764c4f51ec31e9bb0/docs/title-patch-candidates.md), C and D; since removed from the tree). Changed
(the file itself is the title's and stays out of the repository):

| Member | Was | Now |
|---|---|---|
| `lodScale` | 1.0 | 0.8 |
| `grassLod` | 1.0 | 0.5 |
| `shadowParticleShadows` | true | false |
| `shadowAlphaTintedShadows` | true | false |

The list calls a second stayed the same (72,100 against 71,900), so these did
not lower the CPU's work measurably; they may lower the card's.

The live quality levels of the Series X profile, from the log: sun shadows 2,
local shadows 2, volumetrics 4, water 4, tessellation 2, hair 2, mirrors 2.
Only the two shadow levels have a known meaning (section C of that document);
the F1 menu can change the others while playing, with the F3 overlay's card
load to judge by.

## Every run

Real frames (5-second samples in the world, entering it left out). "Submitting
thread" is its work a frame; "waits" are its waits a frame for the card and for
list translation; "a call" is one translated list call. Medians where the
per-second lines were kept, ranges where only readings during the session were.

| Run | Time | What changed from the run before | Real fps: low / median / high | Submitting thread | Waits: card / translation | Card busy | A call |
|---|---|---|---|---|---|---|---|
| 1 | 17:04 | Start: code changes 1-2 in; game's own upscaler (1440p), Auto threads (12 + 5), "Extra GPU optimizations" and log on, the proxy DLL loaded | 17.9 / **20.1** / 25.6 | 37.7 ms | 14.7 / 6.9 ms | 87 % | 3.73 us |
| 2 | 17:10 | Max threads (16 + 8), AMD FSR 4 Quality, streaming limits and software page table off | 7.8 / **18.4** / 21.9 | 40-45 ms | - / 6-56 ms | 87-94 % (30-45 % in the drops) | 5.7-6.8 us |
| 3 | 17:14 | FSR 3 Balanced | 3.7 / **10.8** / 23.0 | 31-51 ms | - / 30-95 ms in the drops | 30-50 % in the drops | 6-10 us |
| 4 | 17:16 | **Medium threads (8 + 4)**, streaming limits and software page table on | 18.1 / **25.2** / 36.5 | 20-35 ms | - / 4-15 ms | 85-99 % | 3.0-4.6 us |
| 5 | 17:24 | Frame generation on | 17.8 / **20.6** / 23.9 | 33-42 ms | - / about 7 ms | 75-94 % | 3.0-5.3 us |
| 6 | 17:30 | FSR 4 lossy beta (Balanced) | 18.0 / **21.7** / 24.7 | 36.6 ms | 4.3 / 7.9 ms | 87 % | 3.99 us |
| 7 | 17:50 | Proxy DLL out, page file, restart, title settings, shadow levels, no frame cap | 20.8 / **23.6** / 28.6 | 27.3 ms | 0.8 / 10.4 ms | 99 % | 3.48 us |
| 8 | 17:58 | FSR Performance (45 s in the world) | 20.5 / **23.6** / 35.8 | 27.2 ms | 0.5 / 10.8 ms | 89 % | 3.96 us |
| 9 | 18:08 | Nothing: run 8's settings again, 1.5 minutes in the world | 22.0 / **24.4** / 27.7 | 26.2 ms | 0.5 / 11.5 ms | 98 % | 3.78 us |

What the runs say:

- **Runs 2-4: worker threads.** With 16 + 8 of ours beside the title's ~34
  threads on 16 logical processors, a translated call took 6-10 us instead of
  3-4, the submitting thread waited up to 95 ms a frame for lists, and the
  title's own threads stood up to 140 ms: half-minute stretches at 4-10 fps.
  Medium removed them, nothing else changed. Hence code change 3.
- **Runs 2, 3, 5, 6: the upscaler did not move the frame rate** while the
  thread was the limit: AMD FSR 4 Quality, FSR 3 Balanced and the FSR 4 beta
  all ended near 20 fps in busy streets, and the beta cost the card no more
  than FSR 3.
- **Run 6 -> 7: the thread lost 9 ms a frame** (36.6 -> 27.3) and its waits
  for the card fell from 4.3 to 0.8 ms, with the same number of list calls. Of
  what changed then, the proxy DLL (in every submission and present) and the
  page file with the restart are the likely causes; the run does not tell
  them apart.
- **Run 7 -> 8: the card from 99 % to 89 %** with FSR Performance; the frame
  rate stayed, because the thread was the limit again.
- **Run 9: over a longer drive the card is the limit after all** (98 %, 100 %
  on the overlay photos), with the thread at 26 ms of a 41 ms frame. Run 8's
  89 % came from a short, lighter stretch. The steadiest run: 22 to 27.7 fps.

### After run 9 (2026-12-02)

| Run | What | Result |
|---|---|---|
| 10 | xmem's draw distance in settings.xml (`lodScale` 0.35, `smallCullThreshold` 2.5, `vehicleLodBias` 0.5), `VICTORY_CARD_AWAKE=0`, FSR Balanced | 23.4 / **26.9** / 32.6 fps; 7,420 draws a frame instead of about 9,300; card 96 % |
| 11-12 | scratch-VRAM experiment (later removed upstream) off / on, standing at the spawn | 31.55 -> 30.8 ms a frame at the same 5,300-5,450 draws (-0.75 ms); **left off**: a Windows bugcheck 0x1A (0x404, a mapping deleted at the game's exit) came at the end of a later run with it on |
| 13-14, A/B | clamp-covered-waits experiment (later removed upstream) | in one run, 27 pairs of 5-second phases: -0.26 ms (+-0.19); off |
| 15-17 | FSR 3 (3.1.5) / FSR 4 Lite beta / AMD's FSR 4 (4.1.2), Balanced with frame generation, standing at the spawn | at 5,200-5,650 draws: medians **31.7 / 31.3 / 28.3 fps** (about 31.5 / 31.9 / 35.3 ms); card 96 / 97 / 99 %; the submitting thread 26.2 / 25.8 / 25.5 ms. AMD's FSR 4 costs the card about 3.8 ms a frame on RDNA 3; the Lite beta about what FSR 3 does |

A replay of one recorded frame (`victory replay`, the frame recorded with
`VICTORY_PORT_CONSTANTS=0` so that it replays) put the card's 34 ms at: the title's
compute 10.9, mesh draws 5.4, draws 3.6, indirect dispatches 3.0, barriers 1.8; ours
about 4 (argument clamps 2.7 when left out, compare passes 1.1). Its gains for the two
switches above (1.0-1.2 and 1.2-2.1 ms) were three to five times what the game showed.

## Charts

Real frames per second, median of each run's 5-second samples:

```mermaid
xychart-beta
    title "Median real fps per run"
    x-axis "Run" ["1", "2", "3", "4", "5", "6", "7", "8", "9"]
    y-axis "fps" 0 --> 40
    bar [20.1, 18.4, 10.8, 25.2, 20.6, 21.7, 23.6, 23.6, 24.4]
```

The worst 5-second sample of each run (the stutter of runs 2 and 3):

```mermaid
xychart-beta
    title "Worst 5-second sample per run, real fps"
    x-axis "Run" ["1", "2", "3", "4", "5", "6", "7", "8", "9"]
    y-axis "fps" 0 --> 40
    bar [17.9, 7.8, 3.7, 18.1, 17.8, 18.0, 20.8, 20.5, 22.0]
```

The submitting thread's work a frame, median, in the runs whose per-second
lines were kept:

```mermaid
xychart-beta
    title "Submitting thread, ms of work a frame (median)"
    x-axis "Run" ["1", "6", "7", "8", "9"]
    y-axis "ms" 0 --> 40
    bar [37.7, 36.6, 27.3, 27.2, 26.2]
```

## What did not help

- **Max worker threads**: the stutter of runs 2-3.
- **AMD's FSR 4 on this card**: no frame-rate change while the CPU limits, and
  more card time than FSR 3 when the card limits.
- **Lower `lodScale` and `grassLod`**: the same list calls a second.
- **"Extra GPU optimizations"**: measured as neutral by the project
  ([`docs/card-time.md`](https://github.com/VGLALALA/ReVictory-RDNA3/blob/98959f3677f75f9c7ed59f0764c4f51ec31e9bb0/docs/card-time.md), since removed from the tree); left off. (Since 2026-12-04 it is on by default, retuned by locked A/B tests on this PC: see the main README.)
- **Faster RAM**: 5600 MT/s is the kit's highest.

## Next things to try

The card is the limit now (run 9), so first what costs it time, one per run:

- Frame generation off: what it costs the card at 4K, in real frames.
- FSR 3 instead of the FSR 4 beta, at Performance.
- Volumetrics and water (both at 4) lowered from the F1 menu, watching "GPU
  busy" on the F3 overlay.

Then the CPU side, one at a time, the same place each time, Launch overrides:

1. `VICTORY_LANE_CORE=1`: the submitting thread gets core 7 to itself, the
   one the title's own threads never use (they are given processors 0-13).
   Possible on this CPU since code change 1; not measured anywhere yet.
2. In-place memory "Windows (1)" with `VICTORY_INPLACE_MB=1024`: the log marks
   5.9 ms of the window copies a frame as able to be in place. Never measured
   for speed; the card then reads them from the PC's memory and they stay
   locked in RAM (hence the cap).
3. `VICTORY_THIN_THREADS=10`: list translation still waits 10 ms a frame.
4. The title's `asyncComputeEnabled` / `transferQueuesEnabled` in
   `settings.xml` set to false: fewer waits between queues, or more work on
   one; unknown.
5. Beyond settings: the two largest waits of the submitting thread (the card
   for title reads, descriptor-heap records) need code; a CPU profile of
   `victory-submit` with a `diag` build is the start.

## The logs and how the figures were made

| File | What |
|---|---|
| [logs/run1-1704-auto-threads-game-upscaler.txt](logs/run1-1704-auto-threads-game-upscaler.txt) | Run 1, from `play-1796162629.log` (5.2 MB) |
| [logs/run8-1758-fsr-performance.txt](logs/run8-1758-fsr-performance.txt) | Run 8, from `launcher-output.txt` (3.2 MB) |
| [logs/run9-1807-fsr-performance-long.txt](logs/run9-1807-fsr-performance-long.txt) | Run 9, from `launcher-output.txt` (6.2 MB) |
| [logs/run10-1238-draw-distance-card-awake-off.txt](logs/run10-1238-draw-distance-card-awake-off.txt) | Run 10 |
| [logs/run11-scratch-vram-off.txt](logs/run11-scratch-vram-off.txt), [logs/run12-scratch-vram-on.txt](logs/run12-scratch-vram-on.txt) | Runs 11-12 |
| [logs/run13-clamp-waits-off.txt](logs/run13-clamp-waits-off.txt), [logs/run14-clamp-waits-on.txt](logs/run14-clamp-waits-on.txt) | Runs 13-14 |
| [logs/run15-fsr3.txt](logs/run15-fsr3.txt), [logs/run16-fsr4-lite.txt](logs/run16-fsr4-lite.txt), [logs/run17-fsr4-full.txt](logs/run17-fsr4-full.txt) | Runs 15-17 |
| [extract-stats.ps1](extract-stats.ps1) | Makes such a file from any log |

Each file begins with a per-second table (card busy, the submitting thread's
work and waits, the cost of a call) and then the log's own lines it was made
from: the frame line every 5 seconds ("fps, ms/frame ... draws/frame"), the
card's clock, the submitting thread, list translation, and the setup (adapter,
FSR provider, quality levels, thread placement). The Windows user folder is
replaced by `%USERPROFILE%`.

The whole logs are not here: the repository takes text files of at most
640 KB (`cargo xtask policy`). Runs 2-7 have no file: the launcher writes
`launcher-output.txt` again at every start (and at "Warm used"), so each run's
output was gone by the next; their figures are the readings taken from it
during the session. To keep every run, turn **Write a log** on: each run then
gets its own `play-*.log`.

    .\docs\my-pc\extract-stats.ps1 -Log "$env:LOCALAPPDATA\revictory\logs\launcher-output.txt" -Out run.txt

## Undoing it

- Title settings: copy `settings.xml.before-lean` over `settings.xml` in the
  folder above.
- Launcher: clear Launch overrides; `launcher.txt.bak` beside `launcher.txt` is
  the file before them.
- FSR 4 beta: delete `D:\game\fidelityfx` (the launcher goes back to AMD's files).
- The proxy DLL: rename `D:\game\winmm.dll.disabled` back to `winmm.dll`.
- Page file: back to "Automatically manage" in Windows' virtual memory settings.
- Code: `git diff` shows the four files; `git checkout -- <file>` undoes one.
