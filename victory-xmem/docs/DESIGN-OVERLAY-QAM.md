# In-Game Overlay, Quick Access Menu (QAM), and GE-Proton Steam Overlay Architecture

**Status:** Research complete; Phase 1 prototype implemented and server-verified on `feat/overlay-qam-prototype` (pending live display-machine verification).  
**Scope:** (1) Steam Overlay accessibility across X11, Gamescope, and Native Wine-Wayland (`GE-Proton11-6`..`11-19`); (2) a universal, Pindu-inspired in-game Quick Access Menu (QAM) in `victory.exe` alongside classic `F1`; (3) a local file-IPC bridge to host XmemLauncher for PipeWire/MPRIS audio, atomic save backups, MangoApp/MangoHud, and Mod Profiles; and (4) a protocol-driven **Mod Hub & Open Overlay Bridge** that avoids per-mod maintenance lock-in.

All claims not directly read in source or executed offline on the server are explicitly marked `[inference]`.

---

## 1. Research Summary

### 1.1 `pindu-launcher` Overlay & Quick Access Architecture

Inspected `Tim-van-Oudheusden/pindu-launcher` (`main`):
- `crates/pindu-core/src/gamescope/overlay.rs`
- `crates/pindu-core/src/gamescope/mangoapp.rs`
- `crates/pindu-core/src/gamescope/session.rs`
- `crates/pindu-core/src/gamepad.rs`
- `crates/pindu-ui/src/game_overlay.rs` & `data/ui/game_overlay.blp`
- `crates/pindu-ui/src/gamescope_service.rs`
- `crates/pindu-ui/src/quick_access.rs`
- `docs/fullscreen-menus.md` & `docs/Research — Fullscreen designs and quick access menu.md`

**How Pindu composites over a running game:**
- Pindu opens a second undecorated, transparent GTK 4 / Libadwaita toplevel (`PinduGameOverlay`, `Adw.Window`): a `440 px` left `drawer_pane`, an expanding click-to-dismiss `shade`, and a `440 px` right `quick_access_pane`, each with a bottom controller `hint_bar`.
- Compositing is driven **strictly by gamescope's `--steam` X11 atom protocol** (`gamescope_service.rs:1180-1197`, `overlay.rs:12-32`):
  - `STEAM_OVERLAY = 1` (marks the window as an overlay, never a base-layer candidate).
  - `_NET_WM_WINDOW_OPACITY = 0` when closed (keeps gamescope direct scan-out active) or `0xFFFF_FFFF` when open.
  - `STEAM_INPUT_FOCUS = 1` when open (routes keyboard and pointer to the overlay) or `0` when closed.
  - No `STEAM_GAME` atom on the overlay, so `GAMESCOPE_FOCUSED_APP_GFX` stays on the game underneath.
- For performance HUD control in `gamescope --steam --mangoapp`, Pindu rewrites the existing `MANGOHUD_CONFIGFILE` **in place** (`O_WRONLY | O_TRUNC`, preserving the inode so `mangoapp`'s `inotify` watch fires; `mangoapp.rs:46-52`) between `no_display\n` and `preset=2\n`.

**Hard limitations if copied verbatim into `VIctory-xmem`:**
1. **Compositor lock-in:** `gamescope_service.rs:12-13` is inert outside an X11 `gamescope --steam` session owned by the launcher. Plain GNOME Wayland (Mutter does not implement `zwlr_layer_shell_v1`), plain KDE/X11 desktops, and native `VICTORY_WAYLAND=1` sessions cannot composite `PinduGameOverlay` over a fullscreen game.
2. **Steam Gaming Mode collision:** Inside SteamOS / Steam Big Picture Gaming Mode, Steam itself owns app ID `769`, `GAMESCOPECTRL_BASELAYER_APPID`, and `STEAM_OVERLAY`.
3. **Controller bleed-through:** Because Pindu launches external arbitrary games, `game_overlay.rs:19-20` explicitly documents: *"The controller still reaches the game while a panel is open: only the OS can take it away from the game."*

**What transfers directly and cleanly to `VIctory-xmem`:**
- **Interaction grammar & layout:** Right-docked Quick Access drawer, top section strip switched via `LB`/`RB` (focus never trapped on the strip), per-section remembered focus, in-place `ChoiceRow` (`< value >` with Left/Right adjust and A wrap), contextual bottom button-hint bar, and non-conflicting controller chords (`Guide + A`, Steam Deck `Misc1` / `…`, `Ctrl+2`).
- **MangoApp live toggling:** In-place inode-preserving `MANGOHUD_CONFIGFILE` rewrite from host IPC.
- **Input suppression solved properly:** Unlike an external launcher, `VIctory-xmem` owns `victory.exe`'s D3D12 presenter ([panel.rs](file:///var/home/core/stacks/VIctory-xmem/crates/victory-gpu/src/host/panel.rs)) **and** its `gameinput.dll` HLE ([gameinput.rs](file:///var/home/core/stacks/VIctory-xmem/crates/victory-hle/src/modules/gameinput.rs)). We can suppress **all** gamepad, keyboard, and mouse input to the title while keeping the controller reported as connected (zero "controller disconnected" modal).

---

### 1.2 Latest `GE-Proton` (`11-6`..`11-19`) Steam Overlay on Native Wine-Wayland

Inspected `GloriousEggroll/proton-ge-custom` through **GE-Proton11-19** (released 2026-12-14):
- `vklayers/steam-overlay-wayland/{README.md, VkLayer_GE_wayland_steam_overlay.json.in, src/vulkan_layer.cpp}`
- `vklayers/build-steam-overlay-wayland.mk`
- `lsteamclient/overlay_bridge/{README.md, src/steam_overlay_bridge.c, src/wayland_input.c, src/focus_proxy.c}`
- `lsteamclient/steam_overlay_focus.h` & `patches/lsteamclient/0010-lsteamclient-maintain-wayland-overlay-controller-focus.patch`
- `proton` lines 2830–2955

**How GE-Proton 11-6..11-19 makes the Steam Overlay work on Wine-Wayland:**
1. **Implicit Vulkan Layer (`VK_LAYER_GE_wayland_steam_overlay`):** Built with `vkroots` and installed under `$PROTON_DIR/files/share/steam-overlay-wayland/implicit_layer.d/VkLayer_GE_wayland_steam_overlay.json`. Activated via `WINE_WAYLAND_STEAM_OVERLAY_LAYER=1` (disabled with `DISABLE_WINE_WAYLAND_STEAM_OVERLAY_LAYER=1`).
2. **Wayland Input & Subsurface Cursor Bridge (`liblsteamclient_overlay_bridge.so`):**
   - Intercepts `vkCreateWaylandSurfaceKHR` to obtain the game's `wl_display` and `wl_surface`, attaches private `wl_keyboard` / `wl_pointer` / `zwp_relative_pointer_v1` listeners on an isolated `wl_event_queue` pumped inside `vkQueuePresentKHR`, so Wine's event loop never drops events and locked pointers keep working.
   - Translates Wayland input into Steam's existing X11 hooks via an offscreen `InputOnly` XWayland window (`overlay_window`, depth 0, no visual) and a separate offscreen `InputOnly` X11 focus proxy (`steam_app_<SteamGameId>`). Using `InputOnly` prevents GNOME Mutter from deactivating the native Wayland game window (`proton-ge-custom#754`).
   - Renders a non-interactive Wayland subsurface cursor at Steam's synthetic X11 cursor position when the overlay is open, avoiding pointer-constraint races with `winewayland.drv`.
   - **Hard prerequisite in `steam_overlay_bridge.c:1052-1070`:** `resolve_overlay_renderer_hook()` checks `dladdr((void *)XCheckIfEvent, &info)` and **fails closed** unless `XCheckIfEvent` is interposed by `gameoverlayrenderer.so` in the Wine process (also resolving `VulkanSteamOverlaySetWindowType`, `BOverlayNeedsPresent`, and `IsOverlayEnabled` from that same module).
3. **Native-Resolution Overlay Scaling (GE-Proton 11-18+):** Sets `WINE_DISABLE_VULKAN_FULLSCREEN_HACK=0` alongside `WINE_DISABLE_FULLSCREEN_HACK=1` so the Steam Overlay and MangoHud stay at native display resolution when a Vulkan game renders below native resolution.
4. **HDR Compatibility:** Pairs with GE-Proton's `hdr-colorspace` explicit Vulkan layer (`WINE_HDR_COLORSPACE_LAYER=1`, already wired in `tools/display-env.sh:82-94`) so Wine hands `PASS_THROUGH` to RADV while the Steam Overlay and MangoHud still see the real HDR colorspace.
5. **Controller Focus Patch (`0010-lsteamclient-maintain-wayland-overlay-controller-focus.patch`, restored in GE-Proton 11-19):** Hooks `steamclient_Steam_BGetCallback` inside `lsteamclient/unixlib.cpp` to keep Steam Input's controller focus from bouncing to Desktop (`413080`) or desktop ClientUI (`769`) on compositors that reject `InputOnly` XWayland focus.
   - **Critical caveat for `VIctory-xmem`:** `victory.exe` is an Xbox Scarlett runner and does **not** load `steam_api64.dll` / `lsteamclient.dll`. Therefore `0010`'s `lsteamclient` callback hook will **not** execute inside `victory.exe`. Controller focus under Wine-Wayland relies on `overlay_bridge`'s `InputOnly` `steam_app_*` X11 proxy (`focus_proxy.c`) + Steam's `SteamVirtualGamepadInfo` / Steam Input routing `[inference — requires live verification on GNOME Mutter, KWin, and Gamescope]`.

**Two concrete Steam Overlay gaps found in `VIctory-xmem` before this branch:**
1. **`LD_PRELOAD` stripped permanently by Steam shortcut (`launcher/victory_launcher/core/steam.py:856`):**
   - Shortcuts run `/usr/bin/env -u LD_LIBRARY_PATH -u LD_PRELOAD ...` so Steam's runtime libraries never break host `flatpak` or `flatpak-spawn`.
   - Side effect: `gameoverlayrenderer.so` is never present in the `wine` process. While `VK_LAYER_VALVE_steam_overlay_64` can load via `ENABLE_VK_LAYER_VALVE_steam_overlay_1=1`, both X11 overlay input hooks and GE-Proton's `steam_overlay_bridge.c` (`dladdr(XCheckIfEvent)`) require 64-bit `gameoverlayrenderer.so` in Wine's `LD_PRELOAD`.
   - **Fix implemented in this branch:** Keep `Exe="/usr/bin/env"` (preserving Steam shortcut AppIDs and grid icons!), pass the host-resolved Steam root as `STEAM_OVERLAY_ROOT` (non-`VICTORY_*` so `run.sh`'s `VICTORY_*` scrub preserves it; forward `STEAM_OVERLAY_ROOT`, `STEAM_OVERLAY_PRELOAD`, `STEAM_COMPAT_CLIENT_INSTALL_PATH`, `SteamVirtualGamepadInfo`, `PROTON_ENABLE_WAYLAND`, and `DISABLE_WINE_WAYLAND_STEAM_OVERLAY_LAYER` through `cli.py`), extract/resolve only the verified 64-bit `gameoverlayrenderer.so` into `VICTORY_WINE_LD_PRELOAD` inside `tools/display-env.sh`, and inject it into `LD_PRELOAD` **exclusively on the `wine` invocation inside `tools/play-wine.sh`**. Host `flatpak`, `flatpak-spawn`, `systemd-run`, `bash`, and `unshare` remain 100% untouched.
2. **Missing GE-Proton `steam-overlay-wayland` layer wiring in `tools/display-env.sh`:**
   - Because `run.sh` launches `$PROTON_DIR/files/bin/wine` directly (bypassing GE-Proton's `proton` Python wrapper), `tools/display-env.sh` wired `hdr-colorspace` manually, but never wired `steam-overlay-wayland`.
   - **Fix implemented in this branch:** When `wayland_active=1` and a Steam overlay launch is active (64-bit `gameoverlayrenderer.so` present or `ENABLE_VK_LAYER_VALVE_steam_overlay_1=1`, not disabled by `DISABLE_VK_LAYER_VALVE_steam_overlay_1=1` or `DISABLE_WINE_WAYLAND_STEAM_OVERLAY_LAYER=1`) and `$PROTON_DIR/files/share/steam-overlay-wayland/implicit_layer.d` exists:
     - Append it to `VK_ADD_IMPLICIT_LAYER_PATH` (and `VK_IMPLICIT_LAYER_PATH` only if already set — never replacing default implicit layer paths!).
     - Export `WINE_WAYLAND_STEAM_OVERLAY_LAYER=1`.
     - Export `WINE_DISABLE_VULKAN_FULLSCREEN_HACK="${WINE_DISABLE_VULKAN_FULLSCREEN_HACK:-0}"`.
     - Export `XLOCALEDIR="${XLOCALEDIR:-$PROTON_DIR/files/share/X11/locale}"` when that directory exists.
3. **`unshare -cnm` interaction (`run.sh:381-404`):**
   - `STEAM_UID_MAP=auto` already switches `-rnm` to `-cnm` for Steam-launched Proton sessions so Steam's UID-keyed overlay pipes match.
   - The private network namespace (`-n`) keeps the Xbox title strictly offline while allowing filesystem-backed sockets/pipes/SHM (`/run/user/$UID/wayland-0`, `/tmp/.X11-unix/X0`, `/dev/shm/GameOverlay_*`, `/tmp/steam_overlay_*`). Abstract Unix sockets (`@...`) do not cross `-n`; libX11 falls back to `/tmp/.X11-unix/X*` filesystem sockets (already verified working on X11/XWayland runs) `[inference for Steam overlay bridge specifically until verified on display]`.

---

### 1.3 `VIctory-xmem` Current Overlay Surfaces & Mod Ecosystem Audit

- **Existing HUD & F1 menu (`crates/victory-gpu/src/host/panel.rs`, `crates/victory-core/src/menu.rs`):**
  - Renders anti-aliased `DejaVu Sans Mono` via GDI DIB → 4-slot upload ring → D3D12 texture → analytical SDF rounded-box obsidian-glass shader with red→orange brand bar and full **SDR / HDR10 PQ BT.2020 (203 nits) / scRGB** output.
  - Composites directly onto the **separate 4K UI plane** whenever `VICTORY_UI_PLANE` / FrameGen is active (`host.rs:10549-10560`) so frame interpolation never artifacts the overlay.
  - Classic `F1` (`MODE_MENU`) stays intact on `F1` as requested.
- **Input suppression gap (`crates/victory-hle/src/modules/gameinput.rs:2305-2341`):**
  - `victory_core::menu::is_open()` already suppressed keyboard (`gameinput.rs:2349`, `keyboard_events.rs:73`) and mouse (`mouse.rs`, `mapmouse.rs`, `mousehook.rs`), **but `Host::pad()` did not check `menu::is_open()`**. Real XInput/HID controllers bled straight through into the game.
  - Fixed in this branch: `Host::pad()` publishes a raw `PadSnapshot` to `victory-core::qam` before returning `Some(PadState::default())` whenever `menu::is_open()` (which now covers both `F1` and the QAM) is true.
- **Mod ecosystem reality check (`config/mods-catalog.json`, `letilav0/VISE`, `ACDevkit/Kerosene`, `0x000NULL/vicehook`):**
  - `Kerosene` (~70 C++ modules), `ViceMenu`, `vise-menu` (D3D11 ImDrawList overlay), `DriveLab` (DX12 menu), `Modmee`, and `Protagonist Swap` each own their own rendering, themes, and memory/native invocations, and already collide on hotkeys (`F4` shared by VISE Menu, ViceMenu, and LarpFPV; `F5` shared by Protagonist Swap, Vicki Mod, and Modmee; `F7` shared by Kerosene and GPS HUD).
  - **Why mirroring mod trainer UIs inside VIctory would be a maintenance nightmare:** every upstream release changes menu layouts, native hashes, and config keys.
  - **Why a Protocol-Driven Mod Hub + Open Overlay Bridge is strictly better and low-maintenance:**
    1. **Zero-maintenance built-in Mod Hub:** Shows live loaded `.dll`/`.asi`/VISE runtime status reported by `apps/victory/src/mods.rs`, displays a unified **hotkey cheat-sheet with automatic conflict badges** parsed from `mods-catalog.json`, lets players inspect and edit preserved `.ini`/`.toml`/`.json` mod configs live (via host IPC), switch Wave 4 **Mod Profiles** + Save & Restart, and trigger **VISE Luau script reload**.
    2. **Open VIctory Overlay Mod Bridge (v1):** Any C++, Rust, or VISE Luau mod can drop a tiny declarative JSON manifest into `$VICTORY_OVERLAY_DIR/mods/<mod_id>.json` (sections, toggles, choices, sliders, actions, badges) and poll `$VICTORY_OVERLAY_DIR/mods/<mod_id>.cmd.json` (or invoke the Phase 2 C ABI) to get a native, controller-friendly, HDR10-safe, FrameGen-safe QAM panel with zero DX12 hooking and zero hotkey collisions.

---

## 2. Target Hybrid Architecture

```mermaid
flowchart LR
    Steam["Steam Client (Native / Flatpak)"] -->|"SteamGameId, ENABLE_VK_LAYER_VALVE_steam_overlay_1, STEAM_OVERLAY_ROOT"| Launcher["XmemLauncher (--play --steam / GUI)"]
    Launcher -->|"env -u LD_PRELOAD (clean host) + STEAM_OVERLAY_ROOT"| RunSh["run.sh + display-env.sh"]
    RunSh -->|"VK_ADD_IMPLICIT_LAYER_PATH (GE steam-overlay-wayland) + VICTORY_WINE_LD_PRELOAD"| PlayWine["unshare -cnm -> play-wine.sh"]
    PlayWine -->|"Wine-only LD_PRELOAD=gameoverlayrenderer.so"| Wine["GE-Proton Wine + victory.exe"]

    subgraph Victory["victory.exe (In-Process — works on GNOME, KDE, X11, Wayland, Gamescope, HDR10, FrameGen)"]
        GameInput["gameinput.rs (XInput/HID/KB/M)"] -->|"Raw PadSnapshot + Input Gate"| QamCore["victory-core::qam (6-Tab State + Live Atomics + Mod Bridge)"]
        QamCore -->|"Live FPS Cap"| FrameClock["victory-gpu::frame.rs"]
        QamCore -->|"Live RCAS Sharpness"| Fsr["victory-hle::fidelityfx.rs"]
        QamCore -->|"HUD Mode / Scale / Corner"| Panel["victory-gpu::host::panel.rs (D3D12 SDF Glass Drawer + Classic F1)"]
        ModsLoader["apps/victory/src/mods.rs"] -->|"Runtime Mod Census"| QamCore
    end

    QamCore <-->|"Atomic JSON + Requests/Responses in local/overlay/ (survives unshare -cnm & Flatpak)"| HostDaemon["Host Overlay IPC Daemon (overlay_ipc.py)"]
    HostDaemon --> PipeWire["PipeWire / PulseAudio (pactl) + MPRIS / Spotify (playerctl)"]
    HostDaemon --> Saves["Wave 2 Atomic Saves Engine (saves.py)"]
    HostDaemon --> ModMgr["Wave 4 Mod Profiles & Safe Config Editor"]
    HostDaemon --> MangoApp["MangoApp MANGOHUD_CONFIGFILE (in-place inode write)"]
```

### 2.1 Trigger & Coexistence Contract

| Surface | Keyboard Trigger | Controller Trigger | Notes |
|---|---|---|---|
| **Steam Overlay** | `Shift+Tab` | `Guide` (Xbox / PS / Steam) | Untouched; fixed on X11 + Wine-Wayland via GE-Proton bridge |
| **VIctory QAM** | `F11` or `Ctrl+2` (configurable via `VICTORY_QAM_KEY`) | `LB + RB + View` (universal) or `Guide + A` / `Misc1` when exposed | Right-docked full-height slide-out drawer; suppresses all title input |
| **Classic F1 Menu** | `F1` | — (or navigate via QAM Settings) | **Preserved verbatim**; opening QAM closes F1 and vice versa |
| **F3 Diagnostics HUD** | `F3` / `Shift+F3` / `F3+Arrows/+/-/0/R` | Configurable live inside QAM → Quick | Both hotkeys and QAM write the same live atomics |
| **Third-party Mod Menus** | `F4` / `F5` / `F7` / `Delete` | Mod-defined | Documented + conflict-flagged inside QAM → Mods |

### 2.2 All Six QAM Sections (Pindu-Style Right Drawer)

Section navigation mirrors `pindu-launcher`: `LB`/`RB` (or `[`/`]` / `Q`/`E`) cycles tabs without trapping focus on the strip; `Up`/`Down` (D-pad or left stick with hold-repeat) moves rows; `Left`/`Right` adjusts ChoiceRows and sliders in place; `A`/`Enter` activates actions or cycles choices; `B`/`Esc` backs out of sub-levels or closes the drawer; bottom hint bar reflects the active device (controller vs keyboard).

1. **`Quick` (Performance & Actions):**
   - Live telemetry strip: FPS, 1% low, frame time, VRAM usage, draws/frame.
   - `F3 HUD Mode` (`Off` / `FPS Pill` / `Compact` / `Full`) — **LIVE**
   - `F3 HUD Corner` (`Top-Left` / `Top-Right` / `Bottom-Left` / `Bottom-Right`) — **LIVE**
   - `F3 HUD Scale` (`-` / `0` / `+` steps) & `Reset Lows / Hitches` — **LIVE**
   - `Frame Rate Cap` (`Uncapped` / `120` / `90` / `60` / `45` / `40` / `30` / `Title`) — **LIVE** (paces `victory-gpu::frame.rs` immediately; notes load-time ceiling if the title booted with a lower `VICTORY_FRAME_INTERVAL_MS` patch)
   - `FSR RCAS Sharpness` (`0.0`..`1.0` in `0.1` steps) — **LIVE** (applied on the very next `fidelityfx.rs` dispatch!)
   - `MangoApp Overlay` (`Off` / `On`) — **LIVE** via host IPC (when `MANGOHUD_CONFIGFILE` is writable)
   - Actions: `Save & Restart`, `Start Benchmark (RT / No-RT)`, `Quit Game`.
2. **`Settings` (Display & Game Settings):**
   - All `run.conf.default` settings grouped cleanly with Pindu-style `< value >` rows, `LIVE` vs `RESTART` badges, attention warnings from `local/attention`, and instant save to `run.conf` (sharing `victory-core::menu::Menu` so F1 and QAM stay 100% consistent!).
3. **`Mods` (Protocol-Driven Mod Hub):**
   - Runtime mod census from `apps/victory/src/mods.rs` (`Loaded`, `Host-delegated`, `Failed`, plus VISE active status).
   - Automatic **hotkey conflict detector** across installed catalog mods (e.g., warns when two active mods both bind `F4`, `F5`, or `F7`).
   - **Mod Profile switcher** (Wave 4 `mod_profiles.py` via host IPC; stages profile + offers 1-click Save & Restart).
   - **Live Mod Config Editor** for preserved user `.ini` / `.json` / `.toml` files (booleans, enums, numbers edited safely via host IPC without corrupting comments).
   - **VISE Script Reload** action (touches reload marker / signals VISE plugins).
   - **Dynamic Mod Bridge Panels:** renders any third-party mod that drops a v1 manifest in `$VICTORY_OVERLAY_DIR/mods/<mod_id>.json`.
4. **`Audio` (PipeWire & Media):**
   - Default output sink picker (`pactl list short sinks` / `pactl set-default-sink`).
   - Master volume slider (5% steps) & Mute toggle (`pactl set-sink-volume` / `set-sink-mute`).
   - Live Spotify Radio / MPRIS now-playing card (`status`, `artist`, `title`) with `Play/Pause`, `Previous`, `Next` (`playerctl`).
5. **`Saves` (Saves & Captures):**
   - Active Save Profile name, story slot count, and last backup timestamp (via Wave 2 `saves.py`).
   - `Quick Save Backup` button (runs atomic `saves.create_backup(reason="qam-quick-backup")` in the background without pausing or risking corruption).
   - `Take Screenshot` trigger (writes a capture request or signals desktop/overlay screenshot hook).
6. **`Controls` (Controller & Keybinds):**
   - Active controller status (slot 0 connected / stand-in KB/M) and Steam Overlay bridge status (`X11` / `Wayland GE Layer` / `Disabled`).
   - "What Each Button Does" chord & hotkey reference (QAM, F1, F3, Steam Overlay, Mouse Look, active mod hotkeys).
   - Live `native-keys.txt` status (`VICTORY_NATIVE_KEYS`, already hot-reloaded every 1 s) and reload confirmation.

---

## 3. Open VIctory Overlay Mod Bridge (v1 Specification)

To give mods a better, unified UI without turning `VIctory-xmem` into a maintenance nightmare, mods integrate through a **versioned, fail-closed JSON protocol** inside `$VICTORY_OVERLAY_DIR/mods/` (no unsafe hooking, works identically for C++, Rust, and VISE Luau scripts).

### 3.1 Mod Registration Manifest (`$VICTORY_OVERLAY_DIR/mods/<mod_id>.json`)

```json
{
  "schema": 1,
  "id": "gps-hud",
  "name": "GPS HUD",
  "version": "1.2.0",
  "hotkey": "F7",
  "controls": [
    { "id": "enabled", "kind": "toggle", "label": "Road Arrows", "value": true },
    { "id": "style", "kind": "choice", "label": "Arrow Style", "value": "glow", "choices": ["glow", "flat-led", "minimal"] },
    { "id": "opacity", "kind": "slider", "label": "Brightness", "value": 0.8, "min": 0.1, "max": 1.0, "step": 0.1 },
    { "id": "recalc", "kind": "action", "label": "Recalculate Route" },
    { "id": "route_len", "kind": "badge", "label": "Distance", "value": "1.4 km" }
  ]
}
```

### 3.2 Action / Edit Dispatch (`$VICTORY_OVERLAY_DIR/mods/<mod_id>.cmd.json`)

When the user flips a toggle, changes a choice/slider, or activates an action in the QAM, `victory.exe` atomically writes (temp + rename):

```json
{
  "schema": 1,
  "seq": 42,
  "mod_id": "gps-hud",
  "control_id": "style",
  "value": "flat-led"
}
```

Mods simply watch `seq` (polling once every ~250 ms or on tick) and update their manifest to confirm state.

### 3.3 Minimal VISE Luau Helper Example (15 lines, zero native hooks)

```lua
-- Example VISE Luau helper targeting $VICTORY_OVERLAY_DIR/mods/<id>.json
-- Write manifest once at startup; poll <id>.cmd.json every 0.25s in vise.on_tick:
--   if cmd.seq > last_seq then apply(cmd.control_id, cmd.value); last_seq = cmd.seq end
```

*(Phase 2 optional extension: export `victory_overlay_register_v1` / `victory_overlay_poll_event_v1` C ABI from `victory.exe` backed by the exact same `victory_core::qam::ModBridgeRegistry` so native DLLs can skip disk polling.)*

---

## 4. Local File-IPC Protocol (`local/overlay/`)

Because `run.sh` isolates the game in a private network namespace (`unshare -cnm`), TCP/UDP/abstract sockets cannot bridge `victory.exe` and host XmemLauncher. Atomic JSON files under `$root/local/overlay/` (exposed to Wine as `VICTORY_OVERLAY_DIR=Z:\...\local\overlay`) cross `unshare -cnm` and Flatpak cleanly with zero extra permissions:

- `host_state.json` (written atomically by `overlay_ipc.py` on change / 1 Hz): audio sinks/volume/mute, MPRIS/Spotify track, active save profile & backup summary, mod catalog hotkeys/conflicts, mod profiles, editable mod configs, MangoApp state, Steam Overlay bridge summary.
- `game_state.json` (written atomically by `victory.exe` on change / ~1 Hz): live telemetry, active HUD/FPS/FSR settings, runtime loaded mods, QAM open state.
- `requests/<seq>-<kind>.json` (written atomically by `victory.exe`) → processed FIFO by `overlay_ipc.py` → `responses/<seq>.json` (written atomically with `{ "seq", "ok", "message" }`, pruned after read).
- Security & bounds: all filenames validated strictly (`[A-Za-z0-9_.-]`, no path traversal, symlink refusal), JSON payload size capped (`<= 256 KiB`), and mod config edits restricted to allowlisted preserved config files under `local/mods/`.

---

## 5. Phased Implementation Plan & Prototype Status

| Phase | Scope | Status on `feat/overlay-qam-prototype` |
|---|---|---|
| **Phase 1A** | **GE-Proton Steam Overlay Bridge Fix:** preserve 64-bit `gameoverlayrenderer.so` cleanly for Wine (`steam.py`, `cli.py`, `display-env.sh`, `play-wine.sh`), wire GE-Proton `VK_LAYER_GE_wayland_steam_overlay` + `WINE_DISABLE_VULKAN_FULLSCREEN_HACK=0` + `XLOCALEDIR` under `VICTORY_WAYLAND=1`. | **Implemented & unit-tested** (`test-display-env.sh`, `test_steam.py`, `test_cli.py`). |
| **Phase 1B** | **QAM Core, Live Knobs, Input Suppression & Mod Bridge (`victory-core`, `victory-hle`, `victory-gpu`, `apps/victory`):** 6-tab Pindu-style QAM state machine, controller chord + navigation decoder, real XInput/HID suppression in `gameinput.rs`, live FPS cap (`frame.rs`), live FSR RCAS sharpness (`fidelityfx.rs`), runtime mod census (`mods.rs`), Mod Bridge v1 loader/dispatcher, D3D12 right-docked drawer (`MODE_QAM` in `panel.rs`), keeping `F1` untouched. | **Implemented, unit-tested & cross-compiled to `x86_64-pc-windows-msvc`**. |
| **Phase 1C** | **Host Overlay IPC Daemon (`overlay_ipc.py` + `cli.py --overlay-daemon` + `run.sh` hook):** PipeWire/MPRIS (`pactl`/`playerctl`), Wave 2 atomic `quick_backup`, Wave 4 `mod_profiles` + safe `.ini`/`.json`/`.toml` config editor, hotkey conflict detection, inode-preserving MangoApp toggle. | **Implemented & unit-tested** (`test_overlay_ipc.py`). |
| **Phase 2** | **Display-Machine Visual Polish & Live Verification:** Wine test verification + 7-tab BMP visual audit, `F11` default key (avoiding `F8` auto-center/cheats collision) + modifier guard, keyboard hold-repeat, full mouse hit-testing (tabs/rows/outside dismiss), centered tab strip + scrollbar, IPC hex-key & addon-hotkey filtering, and live-switchable **PC / Console (`VICTORY_OVERLAY_STYLE=pc\|console`)** Pindu Lobby theme across QAM, F1 menu, and F3 HUD. | **PC + Console themes, mouse/repeat UX & Wine tests implemented**; live playtest & Steam Overlay verification ready. |

---

## 6. Display-Machine Agent Hand-Off Checklist

Everything below requires a physical display, GPU, Wine/GE-Proton, and/or Steam client and could not be executed on the headless server:

1. **Rebuild & Offline Preview BMP Check:**
   - Build `victory.exe` (`PKG=victory ./build.sh build`) and run Wine unit tests (`victory-gpu`, `victory-hle`, `victory-loader`) + `um` card test.
   - Run `VICTORY_PANEL_PREVIEW=/tmp/qam-preview "$WINE_BIN" target/x86_64-pc-windows-msvc/release/deps/victory_gpu-*.exe panel::tests::preview --ignored --nocapture --test-threads=1` and visually inspect the rendered `qam-*.bmp` + `menu.bmp` + `full.bmp` layouts for typography, spacing, and truncation.
2. **GE-Proton 11-19 Steam Overlay Verification (X11 + Native Wayland + Gamescope):**
   - Regenerate/update the Steam shortcut via XmemLauncher's **Add to Steam** dialog so `shortcuts.vdf` carries `STEAM_OVERLAY_ROOT` (verify Steam AppID and custom grid art stayed identical!).
   - Test **X11 / XWayland** (`VICTORY_WAYLAND=0`): confirm `Shift+Tab` and `Guide` open Steam Overlay, mouse/keyboard/controller navigate it cleanly, and game input does not bleed.
   - Test **Native Wine-Wayland** (`VICTORY_WAYLAND=1` with `GE-Proton11-19`, optionally `GE_WAYLAND_STEAM_OVERLAY_DEBUG=1`): confirm `VK_LAYER_GE_wayland_steam_overlay` loads, `gameoverlayrenderer.so` is preloaded only in Wine, `Shift+Tab` opens the overlay at native resolution with visible subsurface cursor, and check whether controller `Guide` focus holds on GNOME Mutter / KWin without `lsteamclient` (record exact behavior — if Mutter drops controller focus on non-Steam `victory.exe`, evaluate whether an optional minimal `lsteamclient` shim or Gamescope recommendation is needed).
   - Test **HDR10 + Wayland** (`VICTORY_WAYLAND=1 VICTORY_HDR=1`): confirm both `hdr-colorspace` and `steam-overlay-wayland` layers coexist cleanly without color washout or crashes.
3. **In-Game QAM + Classic F1 Live Verification:**
   - Verify `F1` still opens/saves the classic settings menu identically.
   - Verify `F11`, `Ctrl+2`, and `LB+RB+View` open/close the right-docked QAM cleanly (and never collide with `Shift+Tab`, `F3`, `F8`, or `Ctrl+Shift+F11`).
   - Verify **zero controller, keyboard, or mouse bleed-through** into the game while QAM or F1 is open, and zero "controller disconnected" dialog from the title.
   - Verify live knobs without restart: F3 HUD mode/corner/scale/reset, live FPS cap (boot with `VICTORY_FRAME_INTERVAL_MS=0` or `10`, step down to `60`/`40`/`30` and back up, confirm frametimes match), and live FSR RCAS sharpening (`0.0` ↔ `1.0`).
   - Verify QAM compositing under **SDR**, **HDR10 PQ**, and **FrameGen + 4K UI plane** (`VICTORY_FIDELITYFX_FRAMEGEN=1 VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1 VICTORY_UI_PLANE=3840x2160`).
4. **Host Overlay IPC & Mod Hub Live Verification:**
   - Confirm `local/overlay/host_state.json` and `game_state.json` update cleanly while playing with `overlay_ipc.py` running alongside `run.sh play`.
   - Test from inside the game: PipeWire volume/mute/sink switch, Spotify MPRIS Play/Pause/Next, 1-click Quick Save Backup (verify new backup appears in XmemLauncher Saves tab), Mod Profile switch + Save & Restart, live `.ini` mod config toggle, and a sample Mod Bridge JSON manifest in `local/overlay/mods/demo.json`.
   - Confirm zero FPS regression when QAM is closed (1 measured run vs baseline per `AGENTS.md` once Phase 2 visual polish is complete).
