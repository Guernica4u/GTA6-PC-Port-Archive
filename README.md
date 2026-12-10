<p align="center">
  <img src=".github/assets/hero.svg" alt="ReVIctory — Native Windows x64 Compatibility Layer" width="880" />
</p>

> **Legal notice & asset policy:** This repository contains **no copyrighted game
> files, proprietary code, encryption keys, assets, or DRM circumvention tools**.
> You must supply your own lawfully obtained copy of the title. ReVIctory is an
> independent compatibility project and is not affiliated with, endorsed by, or
> sponsored by any console manufacturer, game developer, or publisher. All
> trademarks belong to their respective owners.

- [Status](#status)
- [Requirements](#requirements)
- [Quick start](#quick-start)
- [The launcher](#the-launcher)
- [Script options](#script-options)
- [Native `mods\` loader](#native-mods-loader)
- [PlayStation controllers](#playstation-controllers)
- [The in-game overlay](#the-in-game-overlay)
- [Upscaling and frame generation (AMD FSR & NVIDIA DLSS)](#upscaling-and-frame-generation-amd-fsr--nvidia-dlss)
- [HDR10 output](#hdr10-output)
- [Streaming & graphics memory](#streaming--graphics-memory)
- [Ray tracing](#ray-tracing)
- [Logs, profiles, captures and troubleshooting](#logs-profiles-captures-and-troubleshooting)
- [How it works](#how-it-works)
- [Repacks and third-party distributions](#repacks-and-third-party-distributions)
- [Credits](#credits) · [License](#license)

---

## Status

<p align="center">
  <img src=".github/assets/status-amd.svg" alt="AMD Primary Target Status" width="880" />
</p>

<p align="center">
  <img src=".github/assets/status-nvidia.svg" alt="NVIDIA RTX Work in Progress Status" width="880" />
</p>

<p align="center">
  <img src=".github/assets/status-systems.svg" alt="Working Well and Known Issues" width="880" />
</p>

---

## Requirements

- **OS & CPU:** Windows 10 or Windows 11 (x64) with an **AVX2**-capable CPU.
  - **Windows 10 users:** The in-box D3D12 runtime stops at Shader Model 6.5 and rejects
    directly indexed descriptor heaps. On startup, the launcher detects this automatically
    and offers a **one-click download and install** of the
    [D3D12 Agility SDK 1.621.0](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.621.0)
    into `D3D12\` next to `victory.exe` (`victory.exe` delay-loads `d3d12.dll` via
    `/DELAYLOAD:d3d12.dll` so Windows 10 uses the local SDK while Windows 11 keeps using
    the OS in-box runtime).
- **GPU:** Direct3D 12 with **Shader Model 6.6** and **Mesh Shaders**:
  - **AMD (Primary):** Radeon RX 9070 XT / RDNA 3 & 4 (16 GB recommended; built-in
    **8–12 GB VRAM tier scaling**, and GPUs with **≤ 8 GB VRAM automatically default
    to Series S** mode).
  - **NVIDIA (Work in Progress):** RTX 20+ (12 GB+ recommended; DLSS Super Resolution /
    DLAA requires RTX 20+, DLSS Frame Generation requires RTX 40+ for 2x or RTX 50+ for
    3x–6x Multi Frame Gen with Windows Hardware-Accelerated GPU Scheduling enabled).
- **System RAM:** 32 GB minimum (**64 GB recommended**; recent memory cuts reduced
  working set by ~10 GiB and private commit by ~7.5 GiB).
- **Windows Pagefile:** **32 GB+ recommended** to avoid commit-limit stutter spikes and
  out-of-memory crashes. The launcher inspects your active and configured pagefile
  (`REG_MULTI_SZ`, `REG_SZ`, and `REG_EXPAND_SZ`) and offers an automatic setup helper.
- **Build tools (if building from source):** [Rust](https://rustup.rs/) (version pinned
  in `rust-toolchain.toml`) and Visual Studio Build Tools (*Desktop development with C++*).
- **Title files:** Your own lawfully obtained copy of the title (no game files, keys, or
  assets are included or provided).

---

## Quick start

> **Before you start.** By using this project you confirm that you own or are lawfully
> authorised to use the copy of the title you point it at. This project does not help you
> obtain game files and does not support unlawfully obtained copies.

### Option A — Standalone Launcher (Recommended)

1. **Clone & configure:**

   ```powershell
   git clone https://github.com/ReTerryDavis/ReVIctory
   cd ReVIctory
   copy victory.example.toml victory.toml
   ```

   Set `[paths].game_dir` in `victory.toml` to your title folder (where the title's
   executable lives). All caches, logs, and saves are written outside the repo under
   `%LOCALAPPDATA%\revictory` by default.

2. **Build the release executable:**

   ```powershell
   cargo build --locked --release -p victory
   ```

3. **Launch `victory.exe`:** Drop `target\release\victory.exe` into your title folder
   and double-click it (no sidecar DLLs needed — AMD FidelityFX 2.4.0 and NVIDIA
   Streamline 2.14.1 are compressed inside the binary).
   - **Windows 10:** Accept the automatic Agility SDK 1.621.0 prompt if shown.
   - **Another `D3D12\D3D12Core.dll` already there:** if it is an Agility SDK runtime of another
     version (1.6xx/1.7xx), that version is used as it is instead of failing (the log names the
     version asked for); `VICTORY_AGILITY=0` runs on Windows' own D3D12 runtime instead, for
     bisecting device-removal (`0x887A0005`) problems that might be the Agility SDK runtime's.
   - **Pagefile < 32 GB:** Click the Home pagefile banner if you want the launcher to
     configure a 32 GB+ pagefile for you.
4. **Warm the cache:** Click **WARM FIRST** on the **Play** hub (or **Translate Shaders**
   → **Warm Used** under **Settings → Game & Cache**). This pre-translates shaders into
   the packed cache and compiles used pipelines in persistent worker processes.
5. **Click PLAY:** GPU vendor (AMD/NVIDIA) and VRAM tier defaults are applied
   automatically.

### Option B — PowerShell Script (`diag` / CLI)

```powershell
cargo build --locked --profile diag -p victory --features diagnostics
.\scripts\play.ps1 -Shaders
.\scripts\play.ps1 -WarmAll
.\scripts\play.ps1 -Exe "C:\path\to\your\title.exe" -Log
```

Use `-Build release` to run the release build from `play.ps1`. Always run from a normal
non-administrator window so your GPU driver keeps its shader cache in the standard
location. Re-translate only when the shader translator version changes; re-warm after a
new build or GPU driver update.

Each play **warms before it plays**, the script-side half of the launcher's WARM FIRST: runs
with `-Fast`/`-Cbv` keep a pipeline book (`VICTORY_PIPELINE_BOOK=1`) of what the title created
and drew with, and if those host pipelines are not in the driver's cache for the settings you
gave, `play.ps1` runs `victory warm --used` with them before starting the title, so the title
does not compile them while you play (`victory warm --check` answers whether the settings are
warm, on one machine-readable line; no book means no extra work at all). A new switch (e.g.
`-More @{VICTORY_SHADER_OPT='447'}`), build or driver warms once and later plays skip it; with
no book yet (no `-Fast`/`-Cbv` run before) nothing is asked. `-NoAutoWarm` plays without it,
`-Warm`/`-WarmAll`/`-Shaders` never recurse into it, and `VICTORY_BENCH` runs leave warming to
the benchmark.

**Tip:** Close GPU/RAM-heavy apps (many browser tabs, Discord hardware acceleration,
screen recorders) before playing, and ensure no previous `victory.exe` instance is still
running.

---

## The launcher

<p align="center">
  <img src=".github/assets/launcher-overview.svg" alt="ReVIctory Tactical Slate Launcher v0.9.0 Layout" width="880" />
</p>

Running `victory.exe` with no arguments opens the frameless **Tactical Slate** launcher
(`v0.9.0`), designed to match the in-game `F1`/`F3` overlay and kept strictly in sync
with `scripts\play.ps1` (enforced by unit tests). Navigate with `Q`/`E` (tabs), `Enter`
(launch), and `Esc` (return to Play or close).

- **Top command bar:** Displays `v0.9.0`, the 3 primary tabs (**Play**, **Settings**,
  **Profiles**), and a clickable **GPU selector pill** that auto-detects AMD vs NVIDIA,
  hides NVIDIA-only DLSS options on AMD, defaults **≤ 8 GB VRAM GPUs to Series S**, and
  switches `VICTORY_D3D12_ADAPTER` on multi-GPU systems.
- **Play (Hero Hub):** Full-bleed stage with a 4-column telemetry strip (**Active Save
  Profile** + quick manage, **Display & Upscaler** summary, **System Health** for pagefile
  & cache status, and an embedded progress bar with Cancel) above the **WARM FIRST / PLAY**
  action bar.
- **Settings (4-page left rail + inline contextual help + shared bottom launch dock):**
  - **Display & Output:** Output resolution presets (`720p` → `5K2K`, `16:10`, `21:9`,
    `32:9`, `Native`), Hor+ Ultrawide toggle, frame cap (`30`/`40`/`60`/Uncapped),
    borderless fullscreen, Series X / Series S profile, **HDR10 output** (on by default:
    follows Windows HDR) with an **HDR peak brightness** override, and a live 4-column
    **Active Output Summary** (`Output`, `Hor+ Patch`, `Render Target`, `HDR`).
  - **Upscaling & Quality:** Upscaler tier (`Off`, `Native AA`, `Quality`, `Balanced`,
    `Performance`, `Ultra Performance`), engine (`FSR 4`, `FSR 3.1`, and `NVIDIA DLSS` on
    NVIDIA), frame generation (`FSR 4`, `FSR 3.1`, `DLSS FG 2x–6x` on NVIDIA), hardware
    DXR 1.1 ray tracing (auto-armed in standby on DXR 1.1 GPUs for live `F5` toggling),
    and Performance / PC High quality presets — synced live with the in-game `F1` drawer.
  - **Engine & Memory:** Fast / Safe / Defaults presets, worker thread scaling, expandable
    advanced toggles (fast renderer, streaming limits, software page table, extra GPU
    optimizations, in-place memory `ID3D12Device13`, extra diagnostic logging), live
    **Windows Pagefile** health card + UAC-assisted 32 GB+ configurator, and
    semicolon-separated `VICTORY_*` **Launch Overrides**.
  - **Game & Cache:** Executable picker with `BINARY VERIFIED` badge, Skip Intro and
    auto-prepare toggles, live **Translated Shaders** & **Used Pipelines** cards,
    **Shader Pack** downloader with automatic GitHub Releases update checks, **Translate
    Shaders**, **Warm Used**, **Warm All**, and **Open Logs Folder**.
- **Profiles:** Create, switch, rename, and delete isolated local save profiles (also
  switchable in-game via the Account Picker).
- **Standalone & zero-setup helpers:** Embeds zlib-compressed AMD FidelityFX 2.4.0 and
  NVIDIA Streamline 2.14.1 DLLs (BLAKE3-verified on extract) and automatically probes
  **Windows 10 D3D12 Agility SDK 1.621.0** on startup/launch with a one-click installer.

Shared settings persist in `%LOCALAPPDATA%\revictory\overlay.txt`, launcher preferences in
`%LOCALAPPDATA%\revictory\launcher.txt`, and inherited `VICTORY_*` variables are cleared
before launch to match `play.ps1`.

---

## Script options

`scripts\play.ps1` applies the recommended defaults (`-Fast`, `-Stream`, `-SoftPages`,
`-GpuOpt`, `-PcQuality`, auto `-Nvidia` on NVIDIA GPUs, and a 30 fps cap unless overridden
in the `F1` menu).

| Option | What it does |
|---|---|
| `-Exe <path>` | Path to the title's executable |
| `-Build diag\|release` | Choose `target\diag\victory.exe` (default) or `target\release\victory.exe` |
| `-Log` | Write detailed logs to `%LOCALAPPDATA%\revictory\logs\play-*.log` |
| `-Safe` | Disable newer fast-path optimizations (first thing to try when troubleshooting) |
| `-Fsr4K <preset>` | PC FSR upscaler (`native`, `quality`, `balanced`, `performance`, `ultra-performance`); defaults to `-FsrVersion 4` (auto-falls back to FSR 3.1) |
| `-Fsr3 <preset>` | Force AMD FSR 3.1 explicitly (same presets; works in both Series X and Series S) |
| `-FrameGen` | Enable AMD FSR frame generation alongside `-Fsr4K` / `-Fsr3` |
| `-Dlss <preset>` | NVIDIA DLSS Super Resolution / DLAA (`native`, `quality`, `balanced`, `performance`, `ultra-performance`) |
| `-DlssFrameGen` (`-DlssFgMult 2\|3\|4\|5\|6`) | NVIDIA DLSS Frame Generation + Reflex (2x RTX 40+, 3x–6x MFG RTX 50+; clamped to the card's reported maximum) |
| `-DualSense` / `-DualShock` | Enable PS5 DualSense triggers, light bar & USB haptics (`-DualSense`) or DualShock 4 light bar (`-DualShock`) |
| `-Console series-x\|series-s` | Console model reported to the title (Series S caps output at 1920×1080 and supports PC FSR/FG) |
| `-Borderless` | Borderless fullscreen window at launch (`F12` toggles it at runtime) |
| `-NoHdr` | Always SDR. By default the title renders **HDR10** whenever Windows HDR is on for the primary monitor (`VICTORY_HDR10=auto`; see [HDR10 output](#hdr10-output)) |
| `-HdrPeak <nits>` / `-HdrPaperWhite <nits>` | HDR peak the title tone-maps to instead of the monitor's reported peak (`VICTORY_HDR_MAX_NITS`) / brightness of SDR white on HDR (`VICTORY_HDR_PAPER_WHITE`, 80–500, default 203) |
| `-SkipIntro` | Skip only the 4K startup intro movie (keeps in-game cutscenes, TVs, and menus) |
| `-RayTracing` | Enable the title's ray-traced lighting, reflections, and GI |
| `-NoSoftPages` | Fallback to the legacy non-soft-page-table streaming path |
| `-NoFast`, `-NoStream`, `-NoGpuOpt`, `-NoPcQuality` | Disable individual optimization or quality presets |
| `-Nvidia`, `-NoNvidia` | Force NVIDIA Wave32 compatibility overrides on/off |
| `-Shaders`, `-Warm`, `-WarmAll` | Pre-translate shaders or warm pipelines instead of playing |
| `-NoAutoWarm` | Play without warming the pipeline book first (see above) |
| `-Victory <path>` | Run a specific `victory.exe` binary with the same settings (A/B comparisons) |
| `-StreamLog` | Log every streaming request |
| `-More @{ NAME = 'value' }` | Pass extra `VICTORY_*` overrides cleanly (inherited env vars are cleared) |

Useful `-More` overrides:

| Setting | What it does |
|---|---|
| `VICTORY_FRAME_INTERVAL_MS = '0'` | Uncapped fps (`'16.667'` = 60 fps, `'25.000'` = 40 fps, `'33.333'` = 30 fps) |
| `VICTORY_OUTPUT = '2560x1440'` | Custom output resolution (or `'native'`; Series S caps at `1920x1080`) |
| `VICTORY_SPLIT_UI_4K = '1'` | Opt in to the title's 4K interface plane at 1080p/720p: the scene stays at the output size, the interface is drawn at 3840x2160 and composed down by the host. Off by default (the root-size UI path is the default fix; 1440p stays on it) |
| `VICTORY_ULTRAWIDE = '1'` | Force the Hor+ ultrawide aspect-ratio patch (auto-enabled for non-16:9 outputs) |
| `VICTORY_THIN_SPLIT = '0'` | Disable parallel splitting of large command lists across translating threads (on by default; ~40–50% faster thin translation) |
| `VICTORY_PIPELINE_WORKERS = 'high'` | Host pipeline compile workers: `low`, `medium`, `high`, `max`/`full`, or 1–64 (default: two thirds of the logical processors, 2–16, capped by installed RAM) |
| `VICTORY_BCPACK_FAST_BC7 = '1'` | Opt-in BMI2/SSE2 packed BC7 texture decoder (fast on Zen 3+ / Intel Haswell+) |
| `VICTORY_COPY_FILTER = '1'` | Opt-in: skip writing whole 256-byte blocks of a title-to-PC copy whose contents match what was last copied there; `'check'` also reads every skipped block back and verifies it (diagnostic) |
| `VICTORY_APU_ASYNC = '0'` / `VICTORY_DSP_ASYNC = '0'` | Disable multi-threaded Opus decoding (`VICTORY_APU_THREADS`, default 4) or reverb convolution (`VICTORY_DSP_THREADS`, default 2) |
| `VICTORY_AUDIO_MMCSS = '0'` | Leave the XMA decoder, Opus decoder and DSP threads out of Windows' "Pro Audio" multimedia class (`avrt.dll`); on by default, so a CPU whose cores are all busy does not delay them into a stutter |
| `VICTORY_LOW_WINDOW_MB = '0'` | Disable the `< 4 GiB` reserved placeholder stretch for the 32-bit graphics heap |
| `VICTORY_TILE_HEAP_MB = '3977'` | Series X streaming heap size in MiB (1,024-6,236; the title asks for 6,236, Series S for 3,977) - less pinned RAM on 16 GB hosts |
| `VICTORY_HID_PADS = '0'` / `VICTORY_HID_GENERIC = '1'` | Disable raw HID pad polling / opt in to non-Sony generic HID gamepads |
| `VICTORY_OCCLUSION_FAR = '0'` / `VICTORY_SNAPSHOT_UAV_TABLES = '0'` | A/B toggles for the CPU occlusion far-depth stand-in and record-time UAV table snapshots |
| `VICTORY_COMING_WAITS = '0'` | Disable deferring texture uploads whose pages are actively written by DirectStorage |
| `VICTORY_QUEUE_MARKS = '0'` / `VICTORY_QUEUE_BATCH = '0'` | Take the texture queue's lock every time, as before (on: its marks say which slots it holds without the lock), or tell it what the upload pass found slot by slot rather than in a batch (`VICTORY_QUEUE_BATCH_MAX`, 64, sets a batch) |
| `VICTORY_AMBIENT = '0'` / `VICTORY_REFLECT_STANDIN = '0'` | Disable the no-RT indirect light or reflection stand-ins |
| `VICTORY_AMBIENT_QUALITY = 'medium'` | Opt-in cheaper no-RT ambient/reflection stand-ins: `high` (default: exactly today's stand-ins), `medium` (7 AO depth taps instead of 12, every 2nd of the 64x36 cells the 160x90 gather loops over) or `low` (5 AO taps, every 4th gather cell, and the full-resolution diffuse/reflection stand-ins run on a half-size grid, each sample replicated over its 2x2 block with a depth guard). Read once at start: restart to change. `medium`/`low` are non-lossless and off by default — expect noisier AO, softer/blockier lighting and reflections, and 2x2 ghosting at silhouettes |
| `VICTORY_AIM_VIGNETTE = '0'` / `VICTORY_DARK_EDGES = '0'` | Leave out the title's darker vignette when aiming or moving fast, and the dark screen-edge gradient (restart the game after changing either) |
| `VICTORY_TINT_LOOP_FIX = '0'` | Disable the tint-lookup fix for the house-repairs freeze (on by default for the retail title build) |
| `VICTORY_KEEP_GAME_TAA = '1'` | Keep the title's own TAA when DLSS/FSR is active. Off by default: while an upscaler answers, the title's TAA is forced to 0 (no TAA, no jitter; the upscaler filters temporally), unless a `taa` level is set in the Graphics tab or by `VICTORY_TITLE_QUALITY` |
| `VICTORY_HEAP_FIRST_LANE = '0'` | Turn off the AMD workaround that reads a heap index as one value for the wave (on by default on AMD; RDNA 2 loses the device without it) |
| `VICTORY_KBM_GTA = '1'` | PC keyboard + mouse controls on the stand-in pad (`F2`/`` ` `` toggles mouse look; `VICTORY_MOUSE_SENS`, `VICTORY_MOUSE_INVERT_Y`); the keys are in `%LOCALAPPDATA%\revictory\bindings.txt` and the F1 menu's **Keyboard & Mouse** page rebinds them |
| `VICTORY_MOUSE_RAW = '0'` | Force the cursor-based mouse look for `VICTORY_KBM_GTA` (Raw Input is the default and removes pointer acceleration; a failed or silent sink falls back to the cursor automatically) |
| `VICTORY_MOUSE_CAMERA = 'direct'` | Native 1:1 mouse camera (`'native'` / `'1'` too): the mouse turns the look camera directly, no stick, dead zone or smoothing; requires `VICTORY_KBM_GTA = '1'`, and the weapon wheel, pause menu and map keep the mouse on the stick |
| `VICTORY_MOUSE_CAMERA_SENS = '0.0015'` | Radians per mouse count for `VICTORY_MOUSE_CAMERA` (default `0.0015`, clamped to `0.00005`–`0.05`) |
| `VICTORY_MAP_MOUSE = '1'` | The world map's mouse (build 1.0.2.1): while the map is open the pointer is let go (and taken back when it closes) and the map's cursor follows the Windows cursor; a left click drops or picks a waypoint, holding the left button and dragging pans (for the whole hold; letting go anywhere ends it), the wheel zooms around the cursor, and middle/right/side buttons press X/B/LB/RB (the middle button never pans). Off by default |
| `VICTORY_KEYBOARD_DRIVING = '1'` | At the wheel of a car, boat or bike (not an aircraft): W / S gas / brake, Shift / Ctrl lean, and the mouse's left / right buttons the shoulders; on foot and in aircraft nothing changes |
| `VICTORY_VEHICLE_AUTO_CENTER = '0'` | Hold the follow camera where the player left it while in a vehicle instead of auto-centering behind it (`'false'` / `'off'` too); `'auto'` holds it for 1.5 s after mouse motion and then lets the title center again (the GTA V PC feel); unset or `'1'` keeps the title's auto-center |
| `VICTORY_IME_DETACH = '0'` | Keep the Windows IME attached to the game window; unset, the IME is detached so CJK input methods cannot steal input from the title |
| `VICTORY_DARK_TITLE = '0'` | Leave the game window's title bar as Windows makes it; unset (or `'1'`), the window asks DWM for the dark title bar, and a Windows that rejects the attribute keeps its own title bar (said once in the log) |
| `VICTORY_D3D12_ADAPTER = 'NVIDIA'` | Select a GPU by index or name substring on multi-GPU systems |
| `VICTORY_EXIT_GAME = '0'` | Leave the pause menu's **Exit** item to the title (a console reloads the last save); unset, **Exit Game** quits to the desktop instead |
| `VICTORY_OWNED = '9PN4LLBR8RCH'` | Add-ons you own on your console account (comma-separated store ids) get a valid licence: only the ids listed are granted, and every id the game asks about is logged once (`9PN4LLBR8RCH` is the Ultimate Edition Upgrade) |
| `VICTORY_HDR10 = 'auto'` | **HDR10 output** on a Windows HDR display (the launcher and `play.ps1` set it by default; `'0'` or unset = SDR, unchanged): a 10-bit `R10G10B10A2` swap chain with the PQ / BT.2020 color space and HDR10 metadata, and the title told the display's HDR luminance so it renders HDR. Only when Windows HDR is on for the primary monitor. `VICTORY_HDR_PAPER_WHITE` (80–500 nits, default 203, live in F1) is where SDR white sits on the HDR output; `VICTORY_HDR_MAX_NITS` overrides the display's peak. See [HDR10 output](#hdr10-output) |
| `VICTORY_EXPOSURE = '0.5'` | Live brightness offset of the finished picture in EV (-2.0 to +2.0; `'0'`/`'off'` = no change). Also the Post-Processing **Exposure (EV)** slider in the F1 menu, remembered across runs. Works on SDR and HDR10 output |
| `VICTORY_HOST_FLOAT = '1'` | NVIDIA only, off by default: write the console's float max/min, legacy product and med3 as the card's own forms (as AMD hosts already get), with `16` making the legacy product's zero sign exact. `1` = every form; any other number (decimal or `0x` hex) selects bits: `1` max/min, `2` legacy product, `4` med3, `16` exact legacy zero sign (with `2`); never the host's Frc. Changes every translation, so the shader cache is rebuilt. From longroad's `LONGROAD_HOST_FLOAT` |
| `VICTORY_ACHIEVEMENTS = '0'` / `VICTORY_ACHIEVEMENT_SOUND = '0'` | Turn off the achievements kept on this PC (card, chime, tab) / keep them but silent (`VICTORY_ACHIEVEMENTS_DIR` moves the file) |

---

## Native `mods\` loader

The loader is **off unless a session opts in with `VICTORY_MODS=1`**. Then ReVIctory
loads `.dll` and `.asi` mods at start from `mods\` beside the title's executable, then
from `%LOCALAPPDATA%\revictory\mods`; a file of the same name in both is loaded once,
from the game folder:

```powershell
$env:VICTORY_MODS = '1'
```

Those files are arbitrary code: whatever is in them runs in the game's process, with the
game's privileges, which is why nothing loads without that switch. Each mod is opened
with `LoadLibraryExW` and
`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`, so its own
dependencies resolve beside it (and in the default system folders), and nowhere else.
Each loaded mod is named in the log and on the console; a mod that fails to load is
named with its Windows error, and the game starts without it.

`VICTORY_NO_MODS=1` turns every loader path off, and it wins over all of them: the
`mods\` scan, `VICTORY_LOAD_DLLS`, and the `victory_on_title_mapped` call below. Set
both when a session must run without mods even though the folders and the environment
would otherwise load some:

```powershell
$env:VICTORY_MODS = '1'
$env:VICTORY_LOAD_DLLS = 'C:\mods\shvi_core.dll'
$env:VICTORY_NO_MODS = '1'   # this session loads neither
```

The launcher's **Launch Overrides** field (`VICTORY_MODS=1`, `VICTORY_NO_MODS=1`) and
`play.ps1`'s `-More @{ VICTORY_MODS = '1' }` pass the switches through too.

Once the title is mapped and before its code runs, every loaded mod - and every DLL
named by full path in `VICTORY_LOAD_DLLS` (`;`-separated; upstream's `LARP_LOAD_DLLS` is
read too) - that exports `victory_on_title_mapped` is called with
`{ struct_size = 32, version = 1, image_base, image_size, exe_path }` (VIctory host ABI,
version 1). That is how [ScriptHook VI](https://github.com/modpapi/scripthook-vi)'s
`shvi_core.dll` finds the game; a mod that does not export it is simply left alone.
`VICTORY_LOAD_DLLS` names its paths itself, so it loads a DLL even without
`VICTORY_MODS=1`; `VICTORY_NO_MODS=1` still wins.

```powershell
$env:VICTORY_LOAD_DLLS = 'C:\mods\shvi_core.dll'
```

**Borderless at runtime:** `F12` switches the game's window to borderless fullscreen over
the primary screen (the same style and screen a `-Borderless` launch uses), and back to the
style and position it had before; the title never sees the key. `F11` is the diagnostics
build's single-frame recorder, so it is not the default. `VICTORY_BORDERLESS_KEY` rebinds
the toggle (`f11`, `alt+enter`, `ctrl+f9`, `space`, ...; `off` disables it); `-Borderless`
still sets the window borderless from the start.

---

## PlayStation controllers

A **DualSense**, **DualSense Edge**, or **DualShock 4** (USB or Bluetooth) works natively
without Steam Input or DS4Windows: Sony HID pads fill any slots XInput leaves empty, with
rumble (`VICTORY_HID_PADS = '0'` disables HID pad polling). Non-Sony HID gamepads can be
enabled with `VICTORY_HID_GENERIC = '1'` (`VICTORY_PAD_BUTTONS` remaps twelve HID button
numbers for A, B, X, Y, LB, RB, LT, RT, View, Menu, LS, RS).

`-DualSense` (`VICTORY_DUALSENSE = '1'`) adds the PS5 controller features:

- **Adaptive triggers:** Weapon resistance, feedback, vibration, and the R2 throttle notch
  in vehicles (USB and Bluetooth).
- **Light bar:** Dynamic light bar colours (USB and Bluetooth).
- **Haptics:** Routes the `PadHaptics` submix to the DualSense USB audio endpoint
  (*Speakers (DualSense Wireless Controller)*; USB required).
- **Speaker:** `VICTORY_DUALSENSE_SPEAKER = '1'` (off by default) recreates the PS5
  build's controller-speaker routing: the title's own controller-speaker effects
  (phone, GPS, cop radio, mini-game audio) play on the pad's built-in speaker, on
  the same USB audio endpoint (USB required). With no DualSense connected they stay
  on the TV; `VICTORY_DUALSENSE_SPEAKER_SCANNER = '1'` adds the cop scanner (the TV
  keeps it).
- **Rumble curve:** Splits single-strength rumble across the DualSense actuators.

`-DualShock` (`VICTORY_DUALSHOCK = '1'`) enables dynamic light bar colours on a DualShock 4.

| Setting | What it does |
|---|---|
| `VICTORY_HAPTICS_GAIN_DB = '8'` | Haptics gain in dB (default `8`) |
| `VICTORY_DUALSENSE_SPEAKER = '1'` | The title's controller-speaker effects play on the pad's speaker (off by default) |
| `VICTORY_DUALSENSE_SPEAKER_SCANNER = '1'` | The cop scanner also plays on the pad's speaker (the TV keeps it) |
| `VICTORY_DUALSENSE_SPEAKER_GAIN_DB = '10'` | Speaker gain in dB (default `10`) |
| `VICTORY_RUMBLE_GAIN = '2'` | Motor level multiplier for Sony HID pads (`0.5`–`8`, default `2`) |
| `VICTORY_DUALSENSE_RUMBLE = '0'` | Disable rumble output on Sony HID pads |
| `VICTORY_PAD_EFFECTS_LOG = '1'` / `VICTORY_HAPTICS_LOG = '1'` | Log pad effect events or the haptics audio stream |

**Note (DualSense speaker over USB):** The DualSense internal speaker requires USB with Bluetooth pairing disconnected — if the controller remains paired over Bluetooth, Windows keeps audio on Bluetooth even with USB plugged in (`route-6 -> pad-speaker` and `channels=4 usable=true` appear in logs, but nothing plays). Disconnect/remove the Bluetooth pairing, replug USB, and set Windows default playback back to your TV/desktop output so only controller-speaker effects route to the DualSense.

Hooks byte-check the title before patching and stay off if a build does not match.

---

## The in-game overlay

- **`F3`** toggles the live telemetry HUD: FPS, frame time (avg / p90 / max), GPU busy,
  submit-thread prep time, **game process RAM (working set)**, VRAM usage vs Windows
  budget, late command lists, and active pipeline compilations.
- **`F1`** opens/closes the **Tactical Slate** menu (`Q`/`E` switch tabs, `Esc` closes).
  While open, game input is paused and the right-hand inspector describes the focused item.

| Tab | What is in it |
|---|---|
| **Performance** | Live FPS history, per-stage frame breakdown, command translators, CPU, GPU VRAM & process RAM, texture queue, pipelines, and caches |
| **Game Settings** | Upscaling (**Native AA** → **Ultra Performance**) & frame generation, live **Hardware Ray Tracing** toggle (`F5`), **Performance mode**, **Vignette** and **Depth of Field** toggles, and the title's own quality knobs (Apply / Force apply / Revert / Restore all) |
| **Lighting** | No-RT indirect light stand-in, crease shading, and indoor reflections (`F6`/`F7` adjust light, `F8` toggles crease shading, `F9` resets) |
| **Runtime** | Live frame cap (30 / 40 / 60 / Uncapped), achievement toast style (Xbox / PS5 / Steam), texture, pipeline, and overlay switches, plus active `VICTORY_*` variables |
| **Keyboard & Mouse** | Every action of the PC keyboard and mouse layer with its keys; click an action, press a key or mouse button, and it is saved and used at once |
| **Tools** | In-game **Save Account Picker**, log counters / VRAM breakdown dump, pipeline library save, and `VICTORY_RECORD` frame capture trigger |
| **Cheats** | Opt-in story-mode tools and **Controller Mod Menu** (enable under *Runtime → Overlay & Interface* or `VICTORY_CHEATS=1`), byte-checked before calling |

Settings persist in `%LOCALAPPDATA%\revictory\overlay.txt`.

**Achievements are kept on this PC.** When the title reports one reached — its
`achievements.xboxlive.com` update, whose token this layer answers offline — ReVIctory stores
it in `%LOCALAPPDATA%\revictory\achievements.txt`, shows an animated toast (Xbox, PS5, or
Steam style with console chimes) at that moment, and lists it under the F1 menu's
**Achievements** tab. Nothing goes to any service and no achievement list ships with
ReVIctory: the names, points and descriptions come from your own `achievements-list.txt`
beside that file when you put one there (`<id>\t<points>\t<flags>\t<name>\t<about>` per line;
the `sixmoon` layer's seven-field file is read too). `VICTORY_ACHIEVEMENTS=0` turns it off,
and `VICTORY_ACHIEVEMENT_SOUND=0` keeps it silent.

### Keyboard & mouse bindings

With `VICTORY_KBM_GTA=1` the keyboard and mouse drive the stand-in gamepad through
`%LOCALAPPDATA%\revictory\bindings.txt` (written with the built-in GTA V keys on the first
run; `#` starts a comment):

```ini
# one action per line: `action = key, key`; the first key is the one prompts show
forward = W
sprint = Shift, Enter
jump = Space, X
enter_vehicle = F
camera = V
shoot = Mouse1
```

The actions are the game's own: `forward`, `back`, `left`, `right`, `look_up`, `look_down`,
`look_left`, `look_right`, `camera` (first and third person), `look_behind`, `sprint`,
`jump`, `crouch`, `enter_vehicle`, `interact`, `reload`, `cover`, `weapon_wheel`, `phone`,
`character_wheel`, `throw`, `pause`, `aim` and `shoot`. Keys are `A`-`Z`, `0`-`9`,
`Mouse1`-`Mouse5`, `Backspace`, `Tab`, `Enter`, `Shift`, `Ctrl`, `Alt`, `CapsLock`, `Esc`, `Space`,
the arrows, or a Windows virtual-key code such as `0x70`. A missing file is the built-in
table, an action a file leaves out keeps its built-in key, and a line that does not read is
logged once and skipped without stopping the run.

The **F1 → Keyboard & Mouse** page lists every action; click it, press the key or mouse
button, and the file is written and the new key used at once (also for keyboard driving).
Button prompts (`VICTORY_PROMPTS=auto`, default) automatically swap live mid-game between
Xbox, PlayStation, and keyboard/mouse icons as you switch input devices.

---

## Upscaling and frame generation (AMD FSR & NVIDIA DLSS)

<p align="center">
  <img src=".github/assets/upscaling.svg" alt="Upscaling and Frame Generation Matrix" width="880" />
</p>

Both **AMD FidelityFX SDK 2.4.0** (FSR 4 / FSR 3.1) and **NVIDIA Streamline SDK 2.14.1**
(DLSS Super Resolution / DLAA + DLSS Frame Generation + Reflex) are bundled inside
`victory.exe` and extracted to `%LOCALAPPDATA%\revictory\` on first use (override with
`VICTORY_FIDELITYFX_DIR` / `VICTORY_STREAMLINE_DIR` or `victory.toml`).

```powershell
# AMD FSR 4 (default, falls back to FSR 3.1 if unsupported) + Frame Generation
.\scripts\play.ps1 -Exe <exe> -Log -Fsr4K quality -FrameGen

# Force AMD FSR 3.1 explicitly (also works with -Console series-s at 1080p)
.\scripts\play.ps1 -Exe <exe> -Log -Fsr3 quality -FrameGen

# NVIDIA DLSS / DLAA + DLSS Frame Generation (2x / 3x / 4x / 5x / 6x)
.\scripts\play.ps1 -Exe <exe> -Log -Dlss quality -DlssFrameGen -DlssFgMult 2
```

- **HUD-less frame generation (`VICTORY_FRAMEGEN_HUDLESS`, on by default):** Keeps text
  and the minimap out of interpolation. In **Series S** mode, the UI sits on a separate
  overlay plane, so both FidelityFX and DLSS frame generation use the base display plane
  directly as the HUD-less source.
- **DLSS Frame Generation multiplier (`-DlssFgMult 2`..`6`,
  `VICTORY_DLSS_FG_MULT`):** 2x needs an RTX 40 or later; 3x–6x Multi Frame Gen needs
  an RTX 50. The runtime clamps the request to what the card reports it can do
  (`dlssg_max_gen + 1`), so on an RTX 40 a 3x–6x choice still runs at 2x. Raises the
  **shown** frame rate, not the title's own, and costs GPU time and VRAM.
- **Live changes (`F1`):** Frame generation on/off, the DLSS multiplier (2x–6x, while
  the run started with DLSS frame generation), FSR 3.1 ↔ 4, and frame cap apply
  immediately; changing upscaler profile (`native`..`ultra-performance` or `off`) takes
  effect on the next launch.
- **Clean exit (`VICTORY_DLSS_TEARDOWN`, on by default):** before the process ends its
  other threads (Streamline's and its NGX plugins' workers are still alive then) and
  before the process's own DLLs are detached, DLSS Frame Generation is turned off, the
  swap chain and frame generation are let go, submitted GPU work is waited for, and
  Streamline's `slShutdown` runs — so its NGX plugins release their feature handles while
  their instance managers are still alive, instead of failing at the process's very end.
  A removed D3D12 device skips the teardown; `=0` switches it off.
- **AMD Anti-Lag 2 (`VICTORY_ANTILAG2=1`, or `F1` → Performance & Frame Pacing; AMD
  Radeon only, off by default):** the driver starts each game tick as late as it can so
  the input it reads is fresher when the frame is shown. Live and remembered across runs.
  With FSR frame generation it marks each frame's end of rendering and gives FFX's
  swap chain its context (`IID_IFfxAntiLag2Data`), so only real frames are paced
  (`VICTORY_ANTILAG2_FG=0` pauses it while frames are generated instead). It hooks
  the title's in-game tick (`VICTORY_ANTILAG2_HOOK=0` skips the hook); menus and
  loading screens are not paced.
- **Pacing tip:** For smooth frame-gen pacing, cap the base frame rate at half your
  monitor's refresh rate (e.g. `VICTORY_FRAME_INTERVAL_MS = '16.667'` on 120 Hz).

---

## HDR10 output

The title renders HDR10 natively on the console; ReVIctory passes that through to a
Windows HDR display. **It is on by default in the launcher and `play.ps1`** and follows
Windows: turn on *Use HDR* for your monitor (Settings → System → Display, or
**Win+Alt+B**) **before launching**, and the game starts in HDR. With Windows HDR off,
nothing changes: the run is SDR exactly as before.

How it works:

1. When the title asks for HDR mode, it is told yes (with the primary monitor's peak,
   full-frame peak and black level from DXGI) only if that monitor is in Windows HDR
   mode. The title then tone-maps to your monitor and renders PQ / BT.2020.
2. Each `PresentX` names the colour space of every plane it presents; the presenter
   follows it, so the title's own in-game HDR switch is respected.
3. The swap chain gets `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` plus HDR10 static
   metadata (BT.2020 primaries, your monitor's peak as MaxCLL / mastering peak), so a
   TV or monitor that tone-maps by metadata leaves the game's own tone mapping alone.
4. The monitor is checked again every second and whenever the window moves. If Windows
   HDR is turned off mid-game, or the window is dragged to an SDR monitor, the HDR
   picture is **tone-mapped to SDR** (BT.2020 → BT.709, a soft shoulder from your peak
   to SDR white, hue-preserving) instead of appearing washed out. Turning HDR back on
   returns to HDR10 within a second.
5. The F1/F3 overlay and the Series S interface plane are SDR graphics; on HDR they are
   placed at the **paper white** (default 203 nits, BT.2408's reference).

| Setting | Where | What it does |
|---|---|---|
| HDR10 output | Launcher → Settings → Display & Output; `play.ps1 -NoHdr`; `VICTORY_HDR10` | On (`auto`): HDR when Windows HDR is on. Off (`0`): always SDR |
| HDR peak brightness | Launcher (same page); `-HdrPeak <nits>`; `VICTORY_HDR_MAX_NITS` | The peak the game tone-maps to. *Monitor's own* uses what Windows reads from the monitor; set it when that is wrong (e.g. an OLED in a *True Black 400* mode reporting 1000 nits) |
| HDR UI brightness | **F1 → Game Settings → HDR Output** (live); `-HdrPaperWhite`; `VICTORY_HDR_PAPER_WHITE` | Brightness of SDR white for the overlay, the Series S UI and the SDR fallback tone map (80–500 nits). The game's own HUD brightness is in its HDR menu |
| HDR10 metadata | `VICTORY_HDR_METADATA = '0'` | Sends no static metadata |
| Declared colour spaces | `VICTORY_HDR_PLANE_SPACE = '0'` | Ignores the per-frame colour space the title declares; a 10-bit picture is then HDR whenever HDR mode was granted |

**Check it:** F1 → Game Settings → *Session Summary* shows `HDR10 · peak … nits` while
HDR is live, or why it is SDR. With `-Log`, look for `HDR10:` lines (the display queried,
the colour space the title presents, and every change). The launcher's Display page
shows whether Windows HDR is on for your monitor right now.

**Tips:** calibrate with the *Windows HDR Calibration* app first, so Windows reports
the right peak; use **Borderless fullscreen** for the most reliable HDR presentation;
frame generation (FSR / DLSS) works on the HDR10 swap chain.

---

## Streaming & graphics memory

<p align="center">
  <img src=".github/assets/memory-tiers.svg" alt="VRAM Residency Tiers and Memory Architecture" width="880" />
</p>

- **Software page table (default):** Tracks the title's 64 KiB page remaps in user space
  and maps pages lazily on touch instead of paying up to 2 ms per Windows virtual-memory
  call. DirectStorage requests are served oldest batch first, and `VICTORY_COMING_WAITS`
  (on by default) tracks in-flight and just-completed DirectStorage write spans so texture
  uploads never sample half-written pages. (`-NoSoftPages` keeps the legacy fallback path.)
- **32-bit graphics heap guard:** Reserves a zero-commit placeholder stretch below 4 GiB
  early at startup (`VICTORY_LOW_WINDOW_MB`, default 256 MiB) so the title's 32-bit
  graphics heap always fits even when drivers or overlays fragment low virtual memory.
- **VRAM tiers & residency policy:** Adapts residency targets to your GPU's VRAM tier
  (8–12 GB, 12–16 GB, >16 GB; GPUs with ≤ 8 GB auto-default to Series S), keeps ReBAR
  mapped windows 5% below the residency sweep line so live bindless textures aren't
  evicted, repacks half-empty blocks, and uses neutral stand-ins (never stale textures or
  zeroed occlusion images) while a surface loads.
- **Opt-in small-card policy (`VICTORY_SMALL_CARD`):** for a card with little memory,
  `=auto` (dedicated VRAM ≤ 8 GiB) or `=1` runs it "as one": host copies of the title's
  textures are held to a third of the budget, 1 GiB of windows of title memory may live
  in the card's memory, texture pool blocks are 16 MiB, and the title's buffer copies
  take their place on the card before textures (`VICTORY_CARD_BUFFERS_FIRST=0` keeps the
  old ordering). Off unless asked for: cards above 8 GiB and runs without the switch keep
  the policy above. Ported from VIctory-8GB; measured on the author's 8 GB card, not yet
  A/B-measured here.
- **Shared-memory pressure (`VICTORY_SEGMENT_TIGHT`, off by default):** strictly
  opt-in. Set it to a percent of the adapter's shared (NON_LOCAL) aperture budget
  (`1`–`100`; `92` is the threshold it was designed around) to react when a card's
  own memory is oversubscribed and it spills into the PC's memory: while the
  system's use of that aperture is above the percent (it must fall below
  `percent − 10` to recover, sampled at most every 100 ms), submissions sent ahead
  trim the idle lists and preludes and settle the flights in the air — at most once
  per 250 ms and never twice for one submission, so the pipeline is not drained on
  every submit — so they do not hold command allocators the title's own allocations
  need. A crossing either way is logged once. Unset or `0` disables it with no
  sampling at all. On an 8 GB card whose own memory is oversubscribed, the fork
  community safe preset sets `VICTORY_SEGMENT_TIGHT=85` so the reaction starts
  earlier. This is still a candidate, not a verified win: it has not been soaked on
  a card that spills to `NON_LOCAL`, and real frame-time data on such a card is
  still the gate before it ships on by default.
- **Recent RAM cuts:** Reduced process working set by ~10 GiB and private commit by
  ~7.5 GiB via tighter backing pools, write-watched big-block allocation, and optional
  read-only page eviction.

---

## Ray tracing

- **Hardware DXR 1.1 ray tracing (`-RayTracing` / `VICTORY_HW_RT=1`, or `VICTORY_HW_RT=standby`):**
  Lifts the title's `bvh64` traversal loops directly into native DXR 1.1 `TraceRayInline`
  ray queries and builds/refits native D3D12 BLAS/TLAS acceleration structures on the GPU's
  RT cores (`~45 fps` median base / `~90 fps` with HUD-less FSR 4.0.2 Frame Gen at
  `5120×2160` Performance, and `60+ fps` base at `1080p` on RX 9070 XT). Features
  `O(1)` `RtBvhHeapFree` BLAS eviction, per-frame dynamic BLAS `PERFORM_UPDATE` refits,
  enhanced RT WAR/WAW barriers, zero-LDS `remap_fast` instance remapping, and a **live
  in-game toggle** (`F5` or *F1 → Game Settings*; auto-armed in `standby` by the launcher
  on DXR 1.1 GPUs).
- **Software BVH fallback (`-RayTracing` without `VICTORY_HW_RT`):** Traverses console
  acceleration structures in compute (~15 fps on RX 9070 XT); any loop not lifted by DXR
  1.1 falls back cleanly.
- **No-RT stand-in (`VICTORY_AMBIENT` / `VICTORY_REFLECT_STANDIN`):** Stencil-based
  interior masking (`place_ext` / `gather_ext` / `bound_alpha_ext`), GBuffer normal-aware
  shading, fixed `ProbeRayMiss` lookup, and night light pop-in fixes so outdoor lighting
  stays untouched while dark interiors and glass reflections remain cleanly lit without
  ray tracing.
  The stand-ins are always-on compute and cost a few ms a frame, so a **quality tier**
  can be opted into with `VICTORY_AMBIENT_QUALITY=high|medium|low`
  (also in the launcher's Launch Overrides picker). `high` is the default and leaves the
  stand-ins exactly as they were. `medium` compiles the two-ring horizon AO with 3 + 4
  depth taps instead of 5 + 7 and evaluates every second of the 64x36 cells the 160x90
  directional gather loops over (the depth-fallback `raise` spiral drops from 12 taps to
  8). `low` uses 2 + 3 AO taps, every fourth gather cell, and dispatches the
  full-resolution diffuse and reflection stand-ins (`raise_ext`, `mirror_ext`) on a
  half-size grid, where each sample is replicated over its 2x2 block unless a pixel's
  linear depth is more than 3% away from the sample's (5 cm floor), which leaves the
  title's own value at silhouettes. All of it is per-run codegen (the tier is compiled
  into the shaders), so a change needs a restart; `medium`/`low` are off by default and
  are not lossless: expect noisier AO, softer ambient detail, blockier lighting and
  reflections, and 2x2 ghosting along silhouettes, especially on glass/water where the
  alpha depth buffer can be coarser than the output. Temporal reuse of the previous
  frame's stand-in was deliberately left out for now: the live pass keeps no previous
  stand-in output or previous-frame depth to validate it against, and inventing one
  without that data would be a fake win.

### Verifying ambient tiers

`VICTORY_AMBIENT_QUALITY` is **experimental**. `high` is the baseline (exactly the
stand-ins that ran before the switch existed), and nothing measured so far justifies
`medium`/`low`: the PR's whole-spot numbers were idle +2.0 % and drag +0.2 %, which is
noise, and no visual-parity or per-pass GPU number was recorded. The low tier's 2x2
store has a known artifact — its linear-depth guard rejects some pixels, which keeps the
title's value and can leave a block half corrected, so thin geometry and silhouettes can
show alternating corrected/uncorrected pixels — and pipeline-build tests cannot see it.
A tier is a candidate only after the checks below pass; keep it opt-in until then.

1. **Capture the same frame at each tier.** The tier is compiled into the stand-in
   shaders and read once per run, so each tier is a separate title launch. Use the frame
   recorder, which writes `frame-<n>.png` at the presented resolution (the full-size path;
   `VICTORY_CAPTURE` and the F10 `VICTORY_MARK_FRAME_DIR` capture save at half size by
   taking every other pixel and row, and that hides the guard's per-pixel result
   entirely):

   ```powershell
   .\scripts\play.ps1 -Exe "C:\path\to\your\title.exe" -More @{ VICTORY_AMBIENT_QUALITY = 'high'; VICTORY_RECORD = 'D:\ambient\high'; VICTORY_RECORD_FRAMES = '1' }
   New-Item D:\ambient\high\go          # or F1 -> Tools; the capture goes to D:\ambient\high\capture-<n>\
   ```

   Repeat with `VICTORY_AMBIENT_QUALITY = 'medium'` and `'low'` into separate folders, and
   capture the same pose/frame in each (the capture's frame numbers and folder number vary
   per run; use the `frame-<m>.png` the log names as saved). Put the folders outside the
   repository. (Use the same `VICTORY_OUTPUT` and upscaler settings on all runs; a different
   presented size cannot be diffed.)

2. **Capture the scenes the tiers are risky in**, not a still of a wall: slow pans (so the
   camera moves through the block grid) past railings and chain-link, foliage, doorways and
   interior/exterior thresholds, and glass (windows, storefronts, vehicle glass). Add one
   still of thin geometry against the sky or a lit interior for the same pattern without
   motion, and one bright interior with dark silhouettes moving through it.

3. **Diff the captures offline** (the same frame, `high` vs the tier) with the harness,
   which is the ignored test `ambient::diff::tests::two_captures_from_pngs`:

   ```powershell
   $env:AMBIENT_DIFF_A = 'D:\ambient\high\capture-<n>\frame-<m>.png'
   $env:AMBIENT_DIFF_B = 'D:\ambient\low\capture-<n>\frame-<m>.png'
   cargo test -p victory-gpu --lib two_captures_from_pngs -- --ignored --nocapture
   ```

   It prints one parseable line:

   ```
   AMBIENT_DIFF size=2560x1440 mean=0.412 p99=6.000 gt2=9.37% gt8=1.02% gt16=0.11% gt32=0.00% mixed2x2=812 alt2x2=64 blocks2x2=921600 mixed4x4=203 alt4x4=11 blocks4x4=230400
   ```

   `mean`/`p99` are the mean absolute RGB delta and its 99th percentile (0–255); `gtN`
   is the share of pixels whose delta is at least N/255; `mixed2x2` counts 2x2 blocks the
   depth guard leaves partly corrected (1–3 of 4 pixels changed) and `alt2x2` its
   diagonal-pair form; `mixed4x4` counts 4x4 blocks with a partly corrected sub-block and
   `alt4x4` a checkerboard of corrected/uncorrected 2x2 sub-blocks. A tier that is
   otherwise acceptable has these near zero outside genuine depth discontinuities; a large
   `mean`/`p99` in a smooth region is visible shading loss, not a valid trade.

4. **Time the affected passes at every tier** in the same ambient-heavy scene, with the
   release-safe profiler and a log (`-Log`; the lines are info level):

   ```powershell
   .\scripts\play.ps1 -Exe "C:\path\to\your\title.exe" -Log -More @{ VICTORY_AMBIENT_QUALITY = 'low'; VICTORY_GPU_TIMINGS = '1' }
   ```

   Every 5 s it logs one line per ambient stand-in pass that ran in the window, with the
   run's tier, `ms`/frame and `calls`/frame:

   ```
   AMBIENT_PASS_GPU_MS pass=ambient_resolve_gather tier=low ms=0.214 calls=1.0
   AMBIENT_PASS_GPU_MS pass=ambient_resolve_raise tier=low ms=0.381 calls=1.0
   ```

   The tier-dependent passes are `ambient_resolve_prep` (AO taps), `ambient_resolve_gather`
   (gather stride), `ambient_resolve_raise` (`raise_ext`/`raise`) and
   `ambient_reflect_opaque`/`_glass`/`_water` (`mirror_ext`); compare each tier's number
   against `high` in the same scene, not the whole-spot fps. This profiler writes
   timestamps at pipeline transitions on the title's own lists and does **not** serialize
   them, so the frame is representative; do not use the per-command `VICTORY_GPU_TIMING`
   (singular) run for these numbers — that run records every list on its own and waits for
   it, which is slow and not the frame the game plays.

5. **Verdict:** a tier is a candidate only when (a) the ambient-heavy scene's per-pass
   total saves more than frame-to-frame noise versus `high`, and (b) no scene shows
   alternating blocks or a large mean/p99 delta outside real depth edges. Otherwise report
   the numbers, keep the tier experimental, and do not change the default (which is
   `high`).

---

## Logs, profiles, captures and troubleshooting

| What | Where |
|---|---|
| Run logs (`-Log`) | `%LOCALAPPDATA%\revictory\logs\play-*.log` |
| Bug-report bundle (`victory zip-logs`) | `%LOCALAPPDATA%\revictory\logs\victory-logs-<stamp>.zip`: the three newest play logs and the launcher log, overlay/launcher settings, `victory.toml`, the title's crash log and a system summary, with the Windows user name and user paths replaced by `<user>` (crash dumps are listed, not bundled; `--out <folder>` picks the folder; nothing is uploaded) |
| Crash records & minidumps (`VICTORY_HANG_DUMP`, `VICTORY_DUMP=0\|full`) | `%LOCALAPPDATA%\revictory\data\<title id>\` |
| Overlay & launcher settings | `%LOCALAPPDATA%\revictory\overlay.txt` / `launcher.txt` |
| Shader & pipeline caches | `cache_dir` in `victory.toml` (default `%LOCALAPPDATA%\revictory\cache`) |

**Troubleshooting checklist:**

1. Try `-Safe` (or **Safe settings** in the launcher).
2. Try `-NoSoftPages`.
3. Delete `%LOCALAPPDATA%\revictory\overlay.txt` to clear saved menu overrides.
4. Clearing the shader cache is **not** needed — caches are versioned by translator &
   settings hash automatically. The host pipeline library is checked against the same
   translator key: one written by another build starts empty (that run precompiles), and
   `VICTORY_LIBRARY_KEEP_OLD=1` loads it anyway if you would rather avoid the recompile.

**Game-file check:** `victory verify` (add `--dir <dump>` to check a folder without
configuring it, `--verbose` for every detail) audits the dump without changing anything:
the 14 top-level files, a complete `pack\`, links that resolve (a folder link that loops
back is skipped with a warning), truncated (0-byte) archives, every `.rpf`'s RPF9 header (the startup archive `appdata0.rpf` called out by
name, since a resumed download can leave a right-sized file with zeroed blocks), and the
dump's own `dump-manifest.log` for information. It prints one line per check and fails
when the game cannot boot.

**Diagnostics (`--features diagnostics` / `diag` build):**
- **Lightweight GPU crash tracing (DRED):** `VICTORY_D3D12_DRED=light` (low-overhead
  auto-breadcrumbs + faulting VA + bound pipelines, no per-command marker strings),
  `VICTORY_D3D12_DRED=faults` (near-zero overhead, page-fault VA + resource book only),
  or `VICTORY_D3D12_DRED=1` (full per-command DRED markers).
- **Glitch & stutter markers:** `-Log -More @{ VICTORY_PANEL_LOG = '1'; VICTORY_LOG = 'warn,victory_gpu::perf=info' }`
  and press `F4` for a `PLAYER_MARK` (`SLOW_PRESENT` logs gaps ≥ 150 ms; launcher
  *Extra diagnostic logging* enables >50 ms stutter logging).
- **Frame captures:** Launch with `-More @{ VICTORY_RECORD = 'D:\victory-captures'; VICTORY_RECORD_FRAMES = '1' }`,
  trigger via `F1 → Tools` (or `New-Item D:\victory-captures\go`), then trace any pixel
  offline with `victory replay <folder> --pixel x,y`.
- **Single-frame recordings:** Press `F11` to start/stop (`%LOCALAPPDATA%\revictory\captures`).
- **F10 issue capture:** Launch with `-More @{ VICTORY_MARK_FRAME_DIR = 'D:\issue-frames' }`
  (a folder outside the repository), then press `F10` while an issue is visible: the log
  timestamps it, and the next presented frame is saved there before the HUD is drawn as
  `marked-frame-<n>.png`.
- **Stack profiles:** `-More @{ VICTORY_PROFILE = '<from s>,<to s>,<ms>,<file>' }` (keep
  the matching `victory.pdb`).

---

## How it works

<p align="center">
  <img src=".github/assets/architecture.svg" alt="ReVIctory Architecture Pipeline" width="880" />
</p>

ReVIctory loads the title's executable directly into a Windows x64 process, answers its
console OS/runtime calls, and translates its graphics and shaders to native PC Direct3D 12:

- **`crates/victory-gpu`** — Console D3D12.X → PC D3D12 backend: multi-threaded thin
  command-list translation (with `VICTORY_THIN_SPLIT` on by default), DXR 1.1 hardware
  ray tracing (`hwrt`), enhanced barrier synchronization, synced direct `ExecuteIndirect`,
  64 KiB chunk dirty tracking, small-buffer `card_pool`, VRAM tier residency manager,
  FidelityFX/Streamline bridges, and the Tactical Slate `F1`/`F3` overlay.
- **`crates/victory-shader` + `crates/victory-dxil`** — Ahead-of-time RDNA 2 → DXIL
  compiler (translator v25) supporting native Wave64 (AMD) and Wave32 lowering (NVIDIA),
  DXR 1.1 `bvh64` ray-query lifting, native FP16 chains, pure CBV CSE, packed shader
  caching, and a two-tier PSO library.
- **`crates/victory-recomp`** — Surgical x86-64 recompilation of 30+ hot title functions
  (descriptor table binding, vertex stream binding, constant ring allocation, and
  AVX2/AVX-512 spatial culling).
- **`crates/victory-loader`** — Byte-checked load-time patches: custom/ultrawide
  resolutions, UI scaling, ring sizing, frame-rate limiter, settings menu hooks, and
  DualSense/DualShock 4 adaptive triggers, light bar, and USB haptics.
- **`crates/victory-hle`** — Runtime services: software page table & `< 4 GiB` heap
  guard, DirectStorage, multi-threaded Opus & reverb DSP offload, XInput + native Sony
  HID controllers, offline Xbox Live, and isolated save profiles.
- **`crates/victory-replay`** — Offline frame capture replayer, divergence analyzer, and
  pass-editing diagnostics.
- **`apps/victory`** — Standalone CLI and frameless Win32 launcher with embedded
  FidelityFX/Streamline DLLs, Windows 10 Agility SDK installer, and pagefile helper.

---

## Repacks and third-party distributions

ReVIctory **does not** create, endorse, link to, or support repacks or third-party
bundles that distribute copyrighted game files, proprietary assets, encryption keys, or
cracks. Issues originating from repacked or modified distributions are out of scope.

If you redistribute a build, distribute **only** binaries built from this repository's
source (alongside its GPL-3.0 licence) and require every user to supply their own
lawfully obtained title files. Never include game files or proprietary assets in any
release archive.

---

## Credits

Built on **[VIctory](https://github.com/Marvisak/VIctory)** (Marvisak & contributors) and
**[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**, with fixes and
improvements adapted from the wider community (full commit attribution is preserved in git history):

- **Upstream & community forks:** [DexNom/VIctory](https://github.com/DexNom/VIctory), [Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD), [myokex/victory-amd](https://github.com/myokex/victory-amd), [FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY), [TrustNo1/Darner](https://codefloe.com/TrustNo1/Darner) (Wave32/NVIDIA fixes), [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) (DualSense/DS4 effects), [monte-alt/vesper](https://github.com/monte-alt/vesper) (AMD hardware BVH4 RT, VRAM/RAM leak fixes, GPU timestamp profiler, and shader/CPU optimizations), and VIda / VIctory-AMD-UM.
- **Additional contributors & references:** RX 7900 XTX fork, romainhedouin, Spexivus, joroyt, tightfall, Joshua Odom, Geckomacabre, cxy0072019-sketch, and all ReVIctory PR contributors. ([XCL](https://github.com/ivall/xcl) was consulted as a reference only; no code from it is included.)

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE). Bundled third-party
redistributables (`bin/fidelityfx-2.4.0/` and `bin/streamline/`) and format tables
(`crates/victory-formats/src/bcpack-tables.bin`) remain under their respective terms.
