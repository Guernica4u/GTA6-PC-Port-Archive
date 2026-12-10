# ReVictory-RDNA3

[![GitHub stars](https://img.shields.io/github/stars/VGLALALA/ReVictory-RDNA3?style=social)](https://github.com/VGLALALA/ReVictory-RDNA3/stargazers)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/X35VPawd8y)
[![QQ group](https://img.shields.io/badge/QQ%20group-1137057759-12B7F5?logo=tencentqq&logoColor=white)](#community)

**English** · [简体中文](README.zh-CN.md)

Runs the Xbox Series version of the game on a Windows PC from **your own copy** of it, **tuned for
AMD Radeon RX 7000 cards (RDNA 3)**. It is built on [larp](https://github.com/gamingwithhomie/larp)
v1.3.0: larp's engine with ReVictory's launcher, overlay, cheats, tools and AMD performance work on
top, in **one program, `ReVictory-RDNA3.exe`**. Releases from v3 on are built on larp; ReVictory's own
engine is the v1 and v2 releases.

> **This repository contains no game files, code or assets.** You need your own copy of the
> game. The project is not affiliated with or endorsed by the game's developer or publisher.

- [Performance](#performance)
- [What you get](#what-you-get)
- [What we changed in larp](#what-we-changed-in-larp)
- [Requirements](#requirements)
- [Playing](#playing)
- [In the game](#in-the-game)
- [Co-op](#co-op)
- [The launcher](#the-launcher)
- [Settings and switches](#settings-and-switches)
- [Files and folders](#files-and-folders)
- [Building](#building)
- [Repository layout](#repository-layout)
- [Status](#status)
- [Community](#community) · [Credits](#credits) · [License](#license)

## Performance

Measured on an RX 7900 XTX with a Ryzen 7 9800X3D and 32 GB, Series X, 60 fps cap, frame generation
off, with the same warm shader cache for every build. Each build ran the same scripted route.

**Smooth where stock larp stutters.** On a route sprinting into the story while the camera turns
(FSR 4 Performance, 4K output, ray tracing on):

| Build | Avg fps | 1% low | 0.1% low | Longest frame | Frames over 100 ms |
|---|---:|---:|---:|---:|---:|
| larp v1.1.6-amd (2 runs) | 38.2 / 40.1 | 6.1 / 3.7 | 1.4 / 0.7 | 1524 / 2860 ms | 22 / 21 |
| **ReVictory-RDNA3 v3 (2 runs)** | **41.4 / 40.7** | **32.0 / 32.0** | **20.6 / 22.9** | **51 / 48 ms** | **0 / 0** |

The 1% lows are 5 to 8 times higher and no frame takes longer than about 50 ms. Stock larp waits up
to 3 s whenever a draw needs a pipeline it released; we keep the pipelines you have drawn with
before. Full tables: [docs/bench-2026-12-06.md](docs/bench-2026-12-06.md).

**Faster than stock larp v1.3.0** (FSR 3.1, 1440p rendered for a 4K output, standing in the world,
three alternating rounds each on 2026-12-09, both release builds as downloaded: ReVictory-RDNA3
v3.8.1 and larp's [v1.3.0 AMD FULL](https://github.com/larpcity/larp/releases/tag/v1.3.0) package):

| Build | Avg fps, rounds 1 / 2 / 3 | Mean | Slowest 5 s |
|---|---:|---:|---:|
| **ReVictory-RDNA3 v3.8.1** | **40.8 / 40.2 / 40.0** | **40.3** | **37.8** |
| larp v1.3.0 AMD | 37.5 / 38.0 / 37.4 | 37.7 | 35.4 |

**+7% average fps**, and the slowest ReVictory round beat the fastest larp round. One earlier round
(2026-12-07, same settings): ReVictory-RDNA3 v3.7 39.7 fps against larp v1.2.4 36.9.

Against [larp-amd](https://github.com/iceboerg00/larp-amd) 4.2 on the run route, v3 was faster in
both alternating runs (+3% and +17% average, +12% and +179% on the 1% lows) with no hitch over
112 ms, where larp-amd's first run had a 2.2 s one. See [Results](#results).

**More than twice our own old engine.** Standing in the same spot, ReVictory v2 averaged 18.1 fps
and v3 43.8 fps.

**v3.8: cheaper shaders.** The console's "legacy" multiply (0 × anything = 0) costs two tests and a
select in every shader that uses it. v3.8 drops the tests wherever the translator can prove a factor
is never an infinity or NaN (`LARP_LEGACY_MUL`, on by default; `exact` turns it off). Same spot, three
rounds each: **+3.5% average fps** (42.1 to 42.7 against 40.7 to 41.3), 0.5 ms less GPU time a frame,
and every round faster than every round without it.

Where the time goes now: the GPU, not the CPU. A frame is about 18 to 21 ms of fixed GPU work plus
0.5 to 0.9 ms per 1000 draws, so settings that cut draws (lower LOD, crowd and traffic density) and
the upscaler's render size matter most.

## What you get

- **One file.** `ReVictory-RDNA3.exe` holds everything: the launcher, larp's runtime and its
  commands, and (in a release) the D3D12 Agility SDK runtime, AMD FidelityFX, NVIDIA DLSS and
  larp's replacement shaders, which it writes beside itself on its first start. No Visual C++
  runtime to install.
- **The launcher**: ReVictory's window, with save profiles, GPU detection, the Agility SDK
  check, a page-file helper and larp's options as plain choices.
- **One overlay** in ReVictory's look:
  - **F1**: the drawer, with a **Settings** tab (larp's options, changed while you play) and a
    **Cheats** tab (vehicles, cash, god mode, never wanted, weather, time, wardrobe,
    relationship and criminal profiles, and benchmark tools: teleport, speed, fly, damage
    immunity).
  - **F3** (or larp's F9): the performance panel.
  - larp's F10 menu and panels are drawn in the same look.
- **Co-op** (new in v3.8.1): play in one lobby with friends, see them on a radar and in name tags,
  chat, teleport to them, and see copies of their cars. See [Co-op](#co-op).
- Everything larp v1.3.0 has: FSR 4 / 3.1 and DLSS upscaling and frame generation, hardware
  ray tracing, streaming memory, mouse and keyboard, DualSense / DualShock, button prompts,
  HDR10, the phone-call audio fix, reverb, 7 languages and more ([larp's README](docs/larp-README.md)).

## What we changed in larp

The engine is larp v1.3.0 (AMD). Our changes to larp's own files are small and kept apart, so larp's
updates still merge in.

### Speed

- **Legacy multiplies without needless tests** (`larp-shader` `emit/bitcode/opt.rs`): see
  [Performance](#performance). Ported from our v2 engine.
- **Empty command lists are left out** (`host.rs`): a list the game opened but recorded no work,
  barrier or query into is not sent. Each costs the card about 6 µs to start and end, a few hundred
  times a frame. `LARP_SKIP_EMPTY_LISTS=0` turns it off.
- **The FSR version is passed on AMD too.** The launcher's FSR 4 / FSR 3.1 choice reaches the game
  (`LARP_FSR_VERSION`); FSR 3.1 is the faster one on RX 7000 cards.
- **The cheats cost nothing when unused.** Their hook in the game's task queue returns at once
  unless a cheat that needs it is on or the F1 drawer is open.
- **A 60 fps cap by default**, so cards that run above 30 are not held back.

### Fewer hitches (the biggest difference you feel)

- **Pipelines drawn with before stay made** (`pipeline/used.rs`, `make.rs`). Stock larp makes every
  pipeline from its disk blob at the start, then releases the ones no draw has asked for yet, to
  save memory. The first draw that needs one again waits while it is rebuilt on the drawing
  thread: 70 to 300 ms each on AMD's driver, up to several seconds when many come at once (entering
  the world asks for thousands). larp notes each pipeline a draw asks for in `drawn-pipelines.txt`,
  and from the next start those are made and **kept**. Only pipelines never drawn in an earlier
  session can still cause a hitch, once.
- **A quicker warm start** (`pipeline/host.rs`, `blobs.rs`). A root signature is made once per
  distinct one and shared. Shader code is hashed where it lies instead of copied first. The list of
  pipelines is saved after the menu's and the world's batches, so a crash no longer means compiling
  again at the next start.
- **Build pipelines** in the launcher (Settings → Game): makes every listed pipeline once and
  exits, for after a driver or program update.

### Memory

- **Commit headroom counts page-file growth** (`commit.rs`, `shadow.rs`). larp lets go of idle game
  memory by how much physical memory is free. On a PC whose commit limit runs out first (one run
  had 216 MB left to commit and 43 GB free), every allocation failed. Idle memory is now let go of
  by the lesser of free memory and the commit left, counting how far the page files can still
  grow.

### Measuring tools

- `LARP_FRAMETIMES=<file>`: every time between presents, for exact 1% and 0.1% lows.
- `LARP_CARD_TIMES=1`: the GPU time of every kind of work, per frame.
- A wait log by kind (pipeline made here or elsewhere, card fence, locks) beside the frame times,
  and the line `pipeline: made on the drawing thread (a hitch)` for each pipeline a frame had to
  wait for.
- `scripts\bench-larp.ps1`, `bench-v2.ps1`, `bench-stats.ps1`: scripted runs with fixed settings.

### Results

Run route against [larp-amd](https://github.com/iceboerg00/larp-amd) 4.2 (its latest stable release
then, built from its source with only the frame-time log added). The runs alternated, and the
character starts running at 120 s:

| Build | Avg fps | 1% low | 0.1% low | p99 | Longest frame | Frames > 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| larp-amd 4.2, run 1 | 38.4 | 10.1 | 1.8 | 34.8 ms | 2193 ms | 3 |
| larp-amd 4.2, run 2 | 35.9 | 23.6 | 17.4 | 36.3 ms | 67 ms | 0 |
| **ReVictory-RDNA3 v3, run 1** | **39.6** | **28.2** | **20.9** | **32.3 ms** | **51 ms** | **0** |
| **ReVictory-RDNA3 v3, run 2** | **42.1** | **26.4** | **15.8** | **32.2 ms** | **112 ms** | **1** |

On this card larp-amd also turns on its RX 6000 workaround (its log calls the card "RDNA 2"), which
costs it some speed, and its first attempt closed by itself while loading into the story.

### Tried and dropped

All measured on the same route; none helped on this card:

- **Shader rewrites.**
  - Replacements compiled without `precise`: no change in fps.
  - A hand-written version of the heaviest draw (2.8 ms a frame): 2.82 against 2.84 ms. Its cost isn't in its arithmetic.
- **Async compute** (more recording threads, so compute runs on its own queue): 1 to 4% slower,
  because the queues wait on each other.
- **Skipping a draw once instead of waiting for its pipeline:** worse spikes, because the skipped draws come back with long waits.
- **Making every pipeline in the background:** fewer than 10,000 of ~80,000 made in three minutes, and the average fell from 45 to 39 fps. AMD's driver makes them one at a time. It was left off, and the switch was removed in v3.7.

## Requirements

- Windows 10 or 11, x64
- A Direct3D 12 GPU with shader model 6.6. Tuned on an RX 7900 XTX (24 GB); other cards work
  as they do with larp.
- 32 GB of RAM (larger page file recommended: the launcher's **Pagefile setup** helps)
- Your own copy of the game (`game_scarlett_master.exe` and its files)

## Playing

### One-click setup

Download `ReVictory-RDNA3.exe` and double-click it. On its first start a **setup wizard** (English
and 中文) does the rest:

1. **Checks your PC**: Windows, graphics card and driver (version and age), memory, page file,
   processor, disk. It has a **Fix** button for the page file, and links to the driver page and
   AMD Software.
2. **Finds your game**: `game_scarlett_master.exe` of your own copy.
3. **Installs** to a folder of its own (default `C:\Games\ReVictory-RDNA3`). It adds desktop and
   Start-menu shortcuts, sets the high-performance graphics card for it, and points the launcher
   at the game.
4. **Writes the full guide** beside it: hardware, AMD Software and Windows settings, the first
   start, recommended settings, troubleshooting. The same guide is
   [apps/larp/assets/guide.html](apps/larp/assets/guide.html) in this repository.

Run it again any time with `ReVictory-RDNA3.exe setup`. The steps below are the same by hand.

### First-time setup

1. **Have your own copy of the game** as a folder holding `game_scarlett_master.exe` and its
   files, for example `D:\game\`. Nothing of the game comes with this program.
2. **Update your graphics driver.** For AMD that means the latest Adrenalin driver. A driver
   update makes the driver compile its shaders again, so update before the first start, not
   after.
3. **Download `ReVictory-RDNA3.exe`** from
   [Releases](https://github.com/VGLALALA/ReVictory-RDNA3/releases/latest). That one file is all
   you need.
4. **Put it in a folder of its own**, for example `C:\Games\ReVictory\`. Avoid Program Files
   (it writes files beside itself) and avoid the game's folder unless you want it to find the
   game automatically.
5. **Start it.** Windows SmartScreen may warn because the program is not signed: choose
   **More info → Run anyway**. The first start writes `D3D12\`, `fsr\`, `dlss\` and
   `shader-replace\` beside it, which takes about a second.
6. **Point it at the game.** In **Settings → Game**, press **Browse** and pick your
   `game_scarlett_master.exe`.
7. **Set up the page file** (recommended). In **Settings → Engine**, press **Pagefile setup**
   and follow it. The game expects a console's 16 GB of shared memory, and a small page file
   is the most common cause of crashes after some time.
8. **Choose your settings.** For an RX 7000 card:

   | Setting | Recommended |
   |---|---|
   | Console | Series X |
   | Output | Your monitor's resolution (4K, 1440p, 3440×1440, ...) |
   | Frame cap | 60 |
   | Upscaler | Quality or Balanced |
   | Upscaler engine | FSR 3.1 (the default, fastest) or FSR 4 (sharper, about 11% slower on RX 7000) |
   | Frame generation | Off for the lowest input delay; on (FSR 2x) for a smoother picture above ~40 fps |

9. **Press Play.** The first start compiles the game's shaders and pipelines. This can take 20
   to 30 minutes on a cold cache: leave the window open and let it finish. Later starts use
   the cache and reach the menu in a minute or two.

### FSR 3, FSR 4 or FSR 4 Lite?

**FSR 3.1 is the default** on AMD cards; FSR 4 is a choice in the launcher (Upscaler engine).

Measured on the RX 7900 XTX: FSR Balanced, frame generation off, run route, 2 runs each.

| Upscaler | Avg fps | 1% low | Median frame | vs FSR 3.1 |
|---|---|---|---|---|
| **FSR 3.1** (default) | **44.8** | **34.2** | 22.4 ms | — |
| **FSR 4 Lite** (a third-party beta, not included) | **43.6** | 33.7 | 23.0 ms | −2.6% |
| **FSR 4** (AMD's 4.1.2) | 39.9 | 26.2 | 25.2 ms | −11% |

- **FSR 4** looks better but costs about 11% of your frames on RX 7000, which have no FP8 units.
- **FSR 4 Lite** looks close to FSR 4 at about FSR 3's cost.
  - It's a beta by someone else ([fsr4-shader-performance-overrides](https://github.com/zgauthier2000/fsr4-shader-performance-overrides), file `fsr4.1.2-lossy-beta1`), unsigned.
  - Its picture is not exactly AMD's: thin lines can look dimmer while the camera turns, and fast cars can leave ghosts.
- **To use FSR 4 Lite:**
  1. Make a folder named **`fidelityfx`** in your game's folder (beside `game_scarlett_master.exe`).
  2. Copy into it the files of the **`fsr\`** folder beside `ReVictory-RDNA3.exe`.
  3. Replace `amd_fidelityfx_upscaler_dx12.dll` with the beta's file.
  4. In the launcher, choose **Upscaler engine: FSR 4**. The summary then says "FSR 4 (own build)".

  Delete the folder to go back to the bundled FSR.

### The first hour

- In the first session, a place you enter for the first time can hitch once while its
  pipelines are built. These pipelines are noted (`drawn-pipelines.txt`) and kept made from the
  next start on, so the same place does not hitch again.
- After a **driver update or a new release**, press **Build pipelines** in **Settings → Game**
  once. It starts the game, makes every known pipeline and exits, so the first real session is
  smooth.

### Updating

Replace `ReVictory-RDNA3.exe` with the new one. Saves, settings and caches live under
`%LOCALAPPDATA%` and stay. The folders beside the exe are rewritten if the new release changed
them.

### If something goes wrong

- **It crashes or closes:** run `ReVictory-RDNA3.exe zip-logs` and send the zip (your user name
  is taken out) on Discord or in a GitHub issue, with your GPU and driver version.
- **Stuck on the first start:** shader compiling can look idle. Check that the CPU is busy in
  Task Manager before closing it.
- **Out of memory / crashes after some minutes:** check the page file (step 7), and lower the
  output resolution or the upscaler tier.
- **Hitches after an update:** use **Build pipelines** (above).

From a command line the program is larp's: `ReVictory-RDNA3.exe run <game exe> --execute`
(also `inspect`, `census`, `translate`, `zip-logs`, `nv-profile`, ...; see
[larp's reference](docs/environment-variables.md)). `scripts\play.ps1 -Exe <game exe>` starts
it the way the launcher does.

## In the game

| Key | What it does |
|---|---|
| **F1** | ReVictory's drawer: Settings and Cheats tabs (Esc closes; the game gets no input while it is open) |
| **F3** / **F9** | Performance panel |
| **F10** | larp's settings menu |
| **Alt+Enter** | Borderless full screen |
| **Left click** in the window | Mouse look (mouse and keyboard); **F10** or **Alt+Tab** lets the mouse go |

The drawer's **Quit game** and **Restart game** go through the game's own shutdown, so it saves
first; restart starts it again from the launcher.

## Co-op

New in v3.8.1. Open **F1 → Online**. Nothing connects and no port opens until you host or join.

- **With a room code (easiest).** Someone runs a relay: **Local relay** in the Online tab, or
  `ReVictory-RDNA3.exe relay` on any PC or server (UDP 27019). The host presses **Create room**
  and shares the 6-letter code; friends use **Join by room code** with the same relay address. A host
  behind a router can point a UDP tunnel (for example Playit.gg) at port 27019; only the host
  needs it. Rooms marked **Public** show in **Browse public lobbies**.
- **On the same network or a VPN** (Tailscale, ZeroTier, Hamachi): the host presses **Host** under **Host on LAN / VPN**;
  friends pick it under **Nearby LAN hosts** or join by the host's address (UDP 7788).
- **Over the internet without a relay:** the host forwards UDP 7788 and friends join by address.

In a lobby: a session bar at the top, friends on a radar, name tags over them, **T** for chat,
**Teleport to** a friend, and the host can **Kick**. A friend in a car shows as a copy of that car
moving with them (no driver inside). Everyone needs the same game version.

Not synced yet: friends on foot are shown on the radar and in name tags only (no character in the
world yet), and missions, traffic, weather and damage are each player's own.

## The launcher

| Tab | What is there |
|---|---|
| **Play** | Save profile, display and status at a glance, Play |
| **Settings → Display** | Output resolution (the sizes larp supports, 4K to 720p, 3440×1440), frame cap (30 / 40 / 60), borderless, console (Series X or S), hide cursor |
| **Settings → Upscaling** | Upscaler tier (Quality to Ultra Performance, Native), FSR 4 or FSR 3.1, frame generation (FSR 2x; on NVIDIA cards DLSS 2x to 4x) |
| **Settings → Engine** | Defaults for your GPU, logs folder, page file setup |
| **Settings → Game** | Game path, skip the intro, button prompts, clear caches, build pipelines |
| **Settings → Keyboard & Mouse** | Controls (auto, mouse and keyboard, controller), mouse sensitivity, invert Y, invert wheel, vehicle camera auto-center, keyboard driving, and every key binding (click a key, press the new one) |
| **Profiles** | Save profiles: new, duplicate, rename, delete, open folder; **Saves folder** puts saves, profiles and settings in a folder of your choice (the current ones can be copied there); **Import Xbox save** brings in saves copied off an Xbox (a save tool's export, its `.zip` or the `container-index.json` in its folder) into the active profile, after backing its saves up |
| **中文 / EN** (top bar) | The launcher in Simplified Chinese or English |

The frame cap, upscaler and frame generation chosen here start the game but stay changeable in game
(F1 or F10); a change made there shows in the launcher next time. Key bindings and mouse settings are
kept in `%LOCALAPPDATA%\revictory\controls.ini`, which the game's F10 Controls page edits too.

The launcher turns your choices into larp's own switches for each run (`LARP_UPSCALER`,
`LARP_FRAME_GENERATION`, `LARP_RESOLUTION`, ...); anything else can be typed in as
lines such as `LARP_HDR=1`.

## Settings and switches

- larp's settings live in `settings.ini` beside your saves; the F1 Settings tab, the F10 menu
  and the launcher change the same ones. Every `LARP_*` switch:
  [environment-variables.md](docs/environment-variables.md).
- ReVictory's own:

| Switch | Default | What it does |
|---|---|---|
| `LARP_RV_OVERLAY=0` | on | Turns the F1 drawer (and F3) off |
| `LARP_RV_OVERLAY_SCALE` | 1 | Scales the drawer |
| `LARP_RV_STYLE=0` | on | Leaves larp's panels in larp's own look |
| `LARP_RV_CHEATS=0` | on | Turns the cheats (and their hook in the game) off |
| `LARP_HIDE_CURSOR=1` | off | No cursor over the picture (the launcher's switch) |
| `LARP_SAVES_DIR` | | Another saves folder (the launcher's save profiles) |
| `LARP_COMMIT_GROWTH=0` | on | Memory headroom without counting page-file growth |
| `LARP_BENCH` | | A benchmark run: a file of steps or spots, or `builtin:smoke` / `builtin:cruise` |
| `LARP_BENCH_COORDS=1` | off | Logs your position and bookmarks spots |

## Files and folders

| Where | What |
|---|---|
| Beside `ReVictory-RDNA3.exe` | `D3D12\`, `fsr\`, `dlss\`, `shader-replace\` (written by it; deleting them is safe) |
| `%LOCALAPPDATA%\revictory\data\<TitleId>\saves` | Your saves (save profiles under `save-profiles\`) |
| `%LOCALAPPDATA%\revictory\data\<TitleId>\settings.ini` | larp's settings |
| `%LOCALAPPDATA%\revictory\launcher.txt`, `overlay.txt` | The launcher's and the drawer's choices |
| `%LOCALAPPDATA%\revictory\logs\launcher-output.txt` | The last run's output (earlier ones `.1` to `.5`) |
| `%LOCALAPPDATA%\larp\cache` | Shader and pipeline caches (the launcher's **Clear caches**) |

For a bug report: `ReVictory-RDNA3.exe zip-logs` packs the logs and crash records (your user
name taken out).

## Building

Requirements: Windows 10/11 x64, [Rust](https://rustup.rs/) (pinned in `rust-toolchain.toml`),
Visual Studio 2022 C++ Build Tools and the Windows SDK.

```powershell
cargo build --release -p larp
```

This makes `target\release\ReVictory-RDNA3.exe`. On its own it uses the `D3D12\`, `fsr\`,
`dlss\` and `shader-replace\` folders beside it. To pack them into it (a release build), put
them in a folder outside the repository and name it:

```powershell
$env:REVICTORY_BUNDLE_DIR = 'C:\path\to\bundle'
cargo build --release -p larp
```

Checks: `cargo clippy --workspace --all-targets` (CI fails on correctness lints),
`cargo test`, and `cargo xtask policy` (nothing from the game in the repository; install the
pre-commit hook with `cargo xtask install-hooks`).

## Repository layout

| Path | What |
|---|---|
| `apps/larp` | The program: `main.rs`, the launcher (`launcher/`, `support/`), the packed folders (`bundle.rs`, `build.rs`), larp's commands and hooks |
| `crates/larp-gpu/src/rv*` | ReVictory's overlay: drawing, input, the drawer, larp's panels in its look |
| `crates/larp-hle/src/rv*` | The cheats and benchmark tools |
| `crates/larp-*` | larp's engine (loader, HLE, GPU layer, shader translator, formats, game knowledge) |
| `scripts/` | `play.ps1`, `shader-replace.ps1`, `rx7000-settings.ps1`, `pr-check.ps1` |
| `docs/` | [MIGRATION.md](docs/MIGRATION.md) (what came over from ReVictory and what is left), [asset policy](docs/asset-policy.md), larp's guides |

Changes to larp's own files are kept small, so larp's updates merge in.

## Status

The move onto larp (December 2026) is described item by item in
[docs/MIGRATION.md](docs/MIGRATION.md). Open: the changelog, the GPU's idle time between
command lists (about 2.3 ms a frame), and `victory-recomp` / `victory-replay` on larp's crates.

## Community

- Discord: https://discord.gg/X35VPawd8y
- QQ group (QQ 群): **1137057759**

[![Star History Chart](https://api.star-history.com/svg?repos=VGLALALA/ReVictory-RDNA3&type=Date)](https://star-history.com/#VGLALALA/ReVictory-RDNA3&Date)

## Credits

- **[larp](https://github.com/gamingwithhomie/larp)** by gamingwithhomie and contributors
  (GPL-3.0-or-later): the engine this is built on.
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and contributors
  (GPL-3.0-or-later), which larp and ReVictory come from.
- **[Darner](https://github.com/tyr0nsur/Darner)** and **[XCL](https://github.com/ivall/xcl)**, as
  larp credits them.
- ReVictory contributors, and the testers who report what breaks.
- Third-party components (AMD FidelityFX, NVIDIA DLSS, the D3D12 Agility SDK, egui, ...):
  [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## License

GPL-3.0-or-later, as larp and VIctory. See [LICENSE](LICENSE).
