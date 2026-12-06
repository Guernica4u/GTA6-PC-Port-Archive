# ReVictory-RDNA3

[![GitHub stars](https://img.shields.io/github/stars/VGLALALA/ReVictory-RDNA3?style=social)](https://github.com/VGLALALA/ReVictory-RDNA3/stargazers)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/X35VPawd8y)
[![QQ group](https://img.shields.io/badge/QQ%20group-711944749-12B7F5?logo=tencentqq&logoColor=white)](#community)

Runs the Xbox Series version of the game on a Windows PC from **your own copy** of it, tuned
for AMD Radeon RX 7000 cards (RDNA 3). This branch (`larp-base`) is built on
[larp](https://github.com/gamingwithhomie/larp) v1.1.6: larp's engine (its graphics layer,
shader translator, streaming memory, ray tracing and replacement shaders) with ReVictory's
launcher, overlay, cheats and tools on top, in **one program, `ReVictory-RDNA3.exe`**.
ReVictory's own engine, up to v2.1, is on `main`.

> **This repository contains no game files, code or assets.** You need your own copy of the
> game. The project is not affiliated with or endorsed by the game's developer or publisher.

- [What you get](#what-you-get)
- [Requirements](#requirements)
- [Playing](#playing)
- [In the game](#in-the-game)
- [The launcher](#the-launcher)
- [Settings and switches](#settings-and-switches)
- [Files and folders](#files-and-folders)
- [Building](#building)
- [Repository layout](#repository-layout)
- [Status](#status)
- [Community](#community) · [Credits](#credits) · [License](#license)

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
- Everything larp v1.1.6 has: FSR 4 / 3.1 and DLSS upscaling and frame generation, hardware
  ray tracing, streaming memory, mouse and keyboard, DualSense / DualShock, button prompts,
  HDR10, the phone-call audio fix, reverb, 7 languages and more ([larp's README](docs/larp-README.md)).

## Requirements

- Windows 10 or 11, x64
- A Direct3D 12 GPU with shader model 6.6. Tuned on an RX 7900 XTX (24 GB); other cards work
  as they do with larp.
- 32 GB of RAM (larger page file recommended: the launcher's **Pagefile setup** helps)
- Your own copy of the game (`game_scarlett_master.exe` and its files)

## Playing

1. Put `ReVictory-RDNA3.exe` in a folder of its own (not under Program Files).
2. Start it. The first start writes `D3D12\`, `fsr\`, `dlss\` and `shader-replace\` beside it
   (about a second).
3. In the launcher, **Browse** to your `game_scarlett_master.exe` (found by itself if the
   program sits in the game's folder).
4. Choose your settings and press **Play**.

The first run of a new build compiles shaders and pipelines as you play; later runs use the
cache.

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

## The launcher

| Tab | What is there |
|---|---|
| **Play** | Save profile, display and status at a glance, Play |
| **Settings → Display** | Output resolution (the sizes larp supports, 4K to 720p, 3440×1440), frame cap (30 / 40 / 60), borderless, console (Series X or S), hide cursor |
| **Settings → Upscaling** | Upscaler tier (Quality to Ultra Performance, Native), frame generation; on NVIDIA cards DLSS and its frame generation |
| **Settings → Engine** | Defaults for your GPU, logs folder, page file setup |
| **Settings → Game** | Game path, skip the intro, button prompts, clear caches |
| **Profiles** | Save profiles: new, duplicate, rename, delete, open folder |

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
[docs/MIGRATION.md](docs/MIGRATION.md). Open: re-measuring the RDNA 3 tuning on larp, the
Chinese README and changelog, and `victory-recomp` / `victory-replay` on larp's crates.

## Community

- Discord: https://discord.gg/X35VPawd8y
- QQ group (QQ 群): **711944749**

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
