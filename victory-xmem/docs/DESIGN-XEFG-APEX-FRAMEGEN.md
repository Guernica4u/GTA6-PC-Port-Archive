# Intel XeFG and Apex NR Frame Generation — Design & RX 7900 XT Live Verification

Status: **Live-verified and tuned on RX 7900 XT 20 GB (RDNA 3, 1440p FSR 4 Quality RT, DP-1 240 Hz Wayland) across AMD FSR Direct 2×, Apex NR 2×/4×/6×, and Intel XeFG 2× (`a52a10a3`); ready for user playtest and promotion review.**

Branch: `feat/xefg-apex-framegen` (merged with `origin/unstable` `497489c8`).

---

## 1. Architecture Overview

VIctory runs native Windows D3D12 under Wine + `vkd3d-proton`, which allows both **Intel XeSS Frame Generation (XeFG)** and **Apex Neural Rendering (Apex NR)** to bind directly to their native Windows D3D12 DLLs without Vulkan-layer translation or shader extraction:

| Provider | Switch | Setup Step | DLLs | Presentation Pipeline | Multiplier Range | Supported Formats |
| --- | --- | --- | --- | --- | --- | --- |
| AMD FSR FG | `VICTORY_FRAMEGEN_PROVIDER=fsr` (or `VICTORY_FIDELITYFX_FRAMEGEN=1`) | `./setup.sh fsr4` | `amd_fidelityfx_framegeneration_dx12.dll` | Proxy swap chain or Direct (`VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`) | 2× | RGBA8, BGRA8, R10G10B10A2 HDR10, RGBA16F scRGB |
| Intel XeFG | `VICTORY_FRAMEGEN_PROVIDER=xefg` | `./setup.sh xefg` | `libxess_fg.dll` + `libxell.dll` (`intel/xess@v3.0.2`) | Official Intel D3D12 proxy swap chain (`xefgSwapChainD3D12*` + `xellD3D12*`) | 2× on non-Intel SM 6.4+ GPUs (AMD RDNA 2/3/4, NVIDIA); up to `maxSupportedInterpolations` (2×–4×) on Intel Arc | RGBA8, BGRA8, R10G10B10A2 HDR10 (no FP16 scRGB per Intel SDK guide) |
| Apex NR | `VICTORY_FRAMEGEN_PROVIDER=apex` | `./setup.sh apex-nr` | `nvngx_dlssg.dll` + model packs (`apex-compute/ANR@FG-V.B20`) | VIctory's native Direct presentation pipeline (`host.rs:present_direct`) | 2×–6× (`1..=5` generated frames per real frame) | RGBA8, BGRA8 (`srgb8`), R10G10B10A2 HDR10 PQ (`pq10`) |

All three providers consume the exact same per-frame inputs captured from any active host upscaler (`VICTORY_FSR`, `VICTORY_XESS`, `VICTORY_FSR_HOST`, or `VICTORY_XESS_HOST`):
- Depth texture, motion vector texture, render size, jitter offsets, motion vector scale, frame delta time, reset flag, camera planes/FOV, and validated viewport camera basis (`[position, up, right, forward]`).
- Shared projection/reprojection math in `crates/victory-core/src/framegen.rs` orders inverted-depth planes strictly by positive distance (`planes(10000.0, 0.15) -> (0.15, 10000.0)`) so `world_to_view`, `view_to_clip`, `clip_to_view`, `clip_to_prev_clip`, and `prev_clip_to_clip` keep accurate parallax.

### 1.1 Intel XeFG (`crates/victory-gpu/src/framegen/xefg.rs`)
- Loads `libxell.dll` and `libxess_fg.dll` from `VICTORY_XEFG_DIR` (pinned to `intel/xess@v3.0.2`, matching `libxess.dll`).
- Compile-time `size_of` / `offset_of!` assertions verify all x64 `#pragma pack(push, 8)` layouts against Intel XeSS SDK v3.0.2 (`xefg_swapchain.h`, `xefg_swapchain_d3d12.h`, `xell.h`).
- Creates an XeLL context first (`xellD3D12CreateContext`), enables low-latency mode via `xellSetSleepMode` (`bLowLatencyMode = 1`, mandatory for XeFG to interpolate), binds it via `xefgSwapChainSetLatencyReduction`, queries `maxSupportedInterpolations` via `xefgSwapChainGetProperties`, initializes the proxy swap chain via `xefgSwapChainD3D12InitFromSwapChainDesc`, and retrieves `IDXGISwapChain3`.
- Each frame emits paired XeLL markers (`SIMULATION_START/END`, `RENDERSUBMIT_START/END`, `PRESENT_START` before `Present`, `PRESENT_END` after `Present`) using the same monotonic `present_id` (`>= 1`) passed to `xefgSwapChainD3D12TagFrameResource`, `xefgSwapChainTagFrameConstants`, and `xefgSwapChainSetPresentId`.
- Unlike AMD's proxy swap chain, Intel XeFG displays the composed back buffer directly for real frames and uses `RES_HUDLESS_COLOR` + `RES_UI` only for interpolated frames. `Presentation::proxy_composes_real_ui()` keeps real-frame UI composition intact in `host.rs` and tags both HUD-less scene and UI plane with non-overlapping composer descriptor slots (`compose_slot = base * 2`, `ui_compose_slot = base * 2 + 1`).
- Shutdown preserves Intel's strict destruction order: `Presenter::swap_chain` drops before `framegen`, and `XeFgProxy::drop` calls `xefgSwapChainDestroy` before `xellDestroyContext`.

### 1.2 Apex NR (`crates/victory-gpu/src/framegen/apex.rs`)
- Loads `nvngx_dlssg.dll` from `VICTORY_APEX_NR_DIR` (`deps/apex-nr/Apex Neural Rendering FG/dlssg/`), verifying `nr_fg.ini`, `path_table.json`, `size_table.json`, adapters/kernels packs, and all 10 `fg-lite-any-{portable,dp4a,packed,coopmat,portable-linalg}-{srgb8,pq10}/pack.nrx` bundles before loading.
- Imports only `USER32.dll` and `KERNEL32.dll` (zero MSVC runtime DLL dependencies).
- Implements the exact MSVC x64 `NVSDK_NGX_Parameter` vtable layout (reverse overload ordering: `set_ptr, set_d3d12, set_d3d11, set_i32, set_u32, set_f64, set_f32, set_u64`, followed by `get_*` and `reset`) and disassembly-verified `NVSDK_NGX_D3D12_*` entry points (`Init_Ext(app_id, data_path_utf16, device, sdk_version)`, `PopulateParameters_Impl`, `CreateFeature`, `EvaluateFeature`, `ReleaseFeature`, `Shutdown1`).
- Plugs directly into VIctory's direct presentation pipeline (`host.rs:present_direct`), keeping the HUD completely un-interpolated via `UiPlane` + `Composer` across all `1..=5` generated frames (`2×`–`6×`):
  - Allocates `generated[0..count]` (`UAV | RTV`) and `extra_composed[0..count-1]` (`RTV`, resting in `COPY_SOURCE`) plus `real` (`RTV`, resting in `COPY_SOURCE`), and scales `Composer` descriptor slots from 4 to 8 per `ahead` slot (`i * 8 + k`).
  - Evaluates `k = 0..count` in chronological order with `DLSSG.MultiFrameCount = count`, `DLSSG.MultiFrameIndex = k + 1`, `DLSSG.BackbufferFrameID`, and `DLSSG.BackbufferSubrectWidth/Height`; composes `generated[0] + ui -> gen_back` (presented immediately) and `generated[1..count] + ui -> extra_composed[0..count-1]` + `scene + ui -> real`, which `framegen/slot.rs` and `host.rs:step_deferred` pace across evenly spaced `step / (steps + 1)` sub-slots (`1/4, 2/4, 3/4` at `4×`; `1/6..5/6` at `6×`).
  - Expands DXGI `BufferCount` to `(multiplier + 1).clamp(3, 6)` and sets `VKD3D_SWAPCHAIN_LATENCY_FRAMES` to `(multiplier + 4).max(6)` when unset.

---

## 2. Files Added / Modified

- `crates/victory-core/src/framegen.rs`: `FrameGenProvider`, multiplier parser (`2..=6`), and shared distance-ordered camera/projection matrix math + unit tests.
- `crates/victory-core/src/config.rs`: `xefg_dir` (`VICTORY_XEFG_DIR` / `[paths].xefg_dir`) and `apex_nr_dir` (`VICTORY_APEX_NR_DIR` / `[paths].apex_nr_dir`) + unit test.
- `crates/victory-gpu/src/framegen/xefg.rs`: Intel XeSS-FG 1.3 + XeLL D3D12 proxy swap chain backend + compile-time ABI assertions.
- `crates/victory-gpu/src/framegen/apex.rs`: Apex NR FG-V.B20 D3D12 NGX backend + `NgxParams` MSVC vtable + unit tests.
- `crates/victory-gpu/src/framegen.rs`: multi-provider routing (`load_xefg`, `load_apex`, `active_provider`, `direct_buffers`, `hud_tag`, `generate_into_many`, XeFG/Apex `Presentation` paths).
- `crates/victory-gpu/src/host.rs`: multi-frame direct presentation (`2×`–`6×`), dynamic direct swap-chain buffer count, and XeFG real-vs-generated UI plane handling.
- `crates/victory-gpu/src/external.rs`, `crates/victory-hle/src/modules/fidelityfx.rs`, `apps/victory/src/run.rs`: provider wiring across all four host-upscaler entry points (`VICTORY_FSR`, `VICTORY_XESS`, `VICTORY_FSR_HOST`, `VICTORY_XESS_HOST`).
- `setup.sh`, `run.sh`, `run.conf.default`, `victory.example.toml`, `README.md`, `launcher/victory_launcher/core/settings_catalog.py`, `tools/test-setup-tools.sh`.

---

## 3. Offline Verification Completed on Headless Server

Verified before handoff:
- `cargo test -p victory-core` (70/70 Linux host tests passed, including `framegen::tests::*`, `config::tests::framegen_dirs_resolve_from_env_and_file`, `config::tests::example_config_parses`, and `menu::tests::all_real_defaults_choices_round_trip`).
- Windows MSVC cross-compile inside `development` container (`victory-gpu --lib --tests`, `victory-hle --lib --tests`, `victory` release binary) — compiles with zero errors and zero warnings in the new/modified frame-generation modules, and passes all `const _:` ABI layout assertions for AMD FFX, Intel XeFG, and XeLL.
- Windows `victory_gpu` unit tests under Wine (`framegen:: --test-threads=1`): 15/15 passed (`framegen::apex::tests::*`, `framegen::slot::tests::*`, `framegen::tests::*`).
- `bash -n setup.sh run.sh`, all 13 `tools/test-*.sh` scripts (including `step_tools xefg` and `step_tools apex-nr`), all 185 `launcher/tests` (`test_settings_catalog.py` validates every new `run.conf.default` key), and `cargo run -p xtask -- policy --staged`.

---

## 4. RX 7900 XT Live Verification & Tuning Results (`a52a10a3`)

Verified live on RX 7900 XT 20 GB (1440p FSR 4 Quality RT, `VICTORY_UI_PLANE=3840x2160`, `citysweep` 1 min, `BENCH_USE_CONF=1`, DP-1 240 Hz Wayland `mailbox`, zero HWRT losses / GPUVM faults / clock gaps `>1.4 s` / `>100 ms` frames across all 7 runs; full metrics in `docs/ARCHITECTURE-PERF.md`):

| Provider & Mode | Real avg (`~disp`) | 1% / 0.1% low | Med / p99 / max ms (`>50 ms`) | `fg_interp` / `present` / `pmax` med | Peak VRAM |
| --- | ---: | ---: | ---: | ---: | ---: |
| AMD FSR Direct 2× (`a52a10a3`) | `49.7` (`~99.4`) | `30.9` / `24.1` | `19.7` / `32.4` / `44.3` (`0`) | `0.60` / `0.01` / `0.02 ms` | `15.4 GB` |
| Apex NR 2× (`4b5de668`) | `48.3` (`~96.6`) | `29.9` / `25.3` | `20.3` / `33.4` / `44.7` (`0`) | `1.32` / `0.01` / `0.02 ms` | `15.2 GB` |
| Apex NR 4× sub-slot (`a52a10a3`) | `44.1` (`~176.4`) | `27.5` / `24.0` | `22.0` / `36.4` / `43.9` (`0`) | `2.46` / `0.01` / `0.68 ms` | `15.4 GB` |
| Apex NR 6× sub-slot (`a52a10a3`) | `41.7` (`~250.2`) | `26.7` / `20.0` | `23.3` / `37.4` / `59.4` (`3`) | `3.63` / `0.66` / `8.49 ms` | `15.3 GB` |
| Intel XeFG 2× `SI=0` (`a52a10a3`) | `34.2` (`~68.4`) | `23.2` / `19.3` | `28.6` / `43.2` / `63.7` (`3`) | proxy (`frames_presented=2`) | `15.6 GB` |

Key findings from live testing and fixes landed in `a52a10a3`:
1. **Apex NR sub-slot pacing (`3×–6×`):** Replacing Stage 1's single-burst flush with `step / (steps + 1)` sub-slots in `slot.rs` / `host.rs` cut `4×` median `present_ms` from `0.31 → 0.01 ms`, median `present_max_ms` from `9.22 → 0.68 ms`, and max frame time from `46.9 → 43.9 ms` (`0` frames `>= 45 ms` in the second half). At `6×` (`~250` displayed FPS), `15,600` frames generated with `0` errors (`0.71 ms` pair + `0.54 ms`/generated frame on `fg-lite-any-portable-srgb8`), with `present_max_ms` only bounded by DP-1's 240 Hz ceiling.
2. **Apex NR parameters & scene cuts:** Fixed `DLSSG.BackbufferSubrectWidth/Height` (was `InputBackbuffer*`, which logged `backbuffer 0,0 0x0`) and wired monotonic `DLSSG.BackbufferFrameID`. Verified `nr_fg.ini`'s built-in `scene_cut = 1` already drops interpolation across luma cuts internally without needing a CPU readback of the GPU `DLSSG.OutputDisableInterpolation` buffer. Note: `nvngx_dlssg.dll`'s VEH logs VIctory's first normal UM page fault and writes one `nr_fg-*.dmp` beside the DLL before continuing normally.
3. **Intel XeFG (`XeSS-FG 1.3.1` + `libxell.dll`):** Loaded cleanly under GE-Proton Wine + `vkd3d-proton` with zero VC++ DLL errors and zero `xefg`/`xell` callback warnings (`max_supported_generated=1`, `frames_presented=2`, crisp un-interpolated UI & telemetry panel). Switching XeFG proxy to `SyncInterval = 0` (`Presentation::proxy_sync_interval()`) improved `1%` low (`21.2 → 23.2`), `0.1%` low (`16.8 → 19.3`), `p99` (`47.1 → 43.2 ms`), max (`71.2 → 63.7 ms`), and `>50 ms` spikes (`12 → 3`). Real FPS remains `~34.2` (`sender_busy ≈ 26.8 ms`) due to Intel's proxy internal synchronization plus non-XMX SM 6.4 fallback compute overhead on RDNA 3.
4. **Remaining `[inference]` checks:** HDR10 (`VICTORY_HDR=1`, `R10G10B10A2_UNORM` `pq10` / XeFG HDR10), Intel Arc (`3×–4×` XeFG), and interactive slow-pan visual sign/motion-vector inspection during manual playtesting.
