# ReVictory on larp: migration plan

This branch (`larp-base`) starts from larp v1.1.6-amd (gamingwithhomie/larp, `b7ab1fd`, GPL-3.0-or-later) and
brings over everything ReVictory-RDNA3 has that larp does not. larp's GPU layer, shader translator,
streaming memory, textures, hardware ray tracing and replacement shaders are the base; ReVictory's own
versions of those are not carried over.

"Everything we have" means every feature a user or contributor sees, rebuilt on larp's code where
needed, not ReVictory's code copied in: about 375k lines of ReVictory are a different implementation of
what larp's 205k lines already do (translator, DXIL optimiser, GPU layer, replay).

Status: `[ ]` to do, `[~]` in progress, `[x]` done, `[=]` larp already has it (check, keep larp's).

## 1. larp already has it: keep larp's, check nothing is lost

- [=] Hardware ray tracing (DXR structures, per-program ray queries, structure memory) — `larp-gpu rt.rs`,
      `larp-shader sites.rs`. Our port (`hw-rt-v2`, `stream-port`) is retired.
- [=] Streaming memory, pieces, final chunks, textures under handles — `pager.rs`, `pieces.rs`,
      `streamed.rs`, `finals.rs`, `mips.rs`, `texevents.rs`.
- [=] Replacement shaders (`bin\shader-replace`, `.views`, `.interface`).
- [=] `zip-logs` (larp has `ZipLogs`): compare with ours; merge our extras (known-crash table, crash
      records, launcher outputs, PC-name scrubbing) if larp's lacks them.
- [=] Phone-call audio conversion, DualSense/DualShock, button prompts, trainer, FSR 2/3/4 and frame
      generation, NVIDIA profile tool, localisation (7 languages), overlay with performance view.
- [=] Commands `inspect`, `census`, `lib-exports`, `shader-info`, `translate`, `run`, `config`.

## 2. Port: ReVictory's front end and tooling (independent of the GPU core)

- [~] **Launcher** (`apps/larp/src/launcher*`): ported with the same window,
      tabs and look, inside the one program, `ReVictory-RDNA3.exe` (larp's front end, renamed): started
      without arguments it is the launcher, with them larp's commands. Play starts `run <game> --execute`
      with larp's switches, as larp's `launch.ps1` does (`LARP_DATA_DIR` = ReVictory's data folder, so
      saves carry over; `LARP_FSR_PATH`/`LARP_DLSS_PATH` = `fsr\`/`dlss\` beside it; trainer and
      DualSense triggers on). Save profiles work through `LARP_SAVES_DIR` (a one-line addition to
      larp-hle `runtime.rs`). Agility check: SDK 1.620.2 beside the program, needed on every Windows.
      Controls with nothing on larp are hidden: ultrawide, ray tracing (both), PC High quality, the
      Engine tab's presets, threads, in-place memory and renderer flags, run logs, auto-warm and the
      Translate/Warm buttons; DLSS-or-FSR choices show on NVIDIA cards only. The resolution list has
      the title's own sizes only (what `LARP_RESOLUTION` takes). "Uncapped" leaves larp's own cap.
- [=] **Warm** and **Shaders**: not needed. larp makes pipelines from its own library as the game runs
      and has `translate --pipelines` for translating up front; the launcher's buttons are hidden.
- [ ] **`rpf-scan`** (inflating the title's RPF9 archives, a research tool on `victory-game` `rpf9`):
      later, as a command of `ReVictory-RDNA3.exe`, if it is still wanted. (`fsr-4k` was a switch value,
      `VICTORY_FSR_4K`, now `LARP_UPSCALER` / `LARP_UPSCALER_SCALE`.)
- [~] **Scripts** (`scripts\`): `play.ps1` rewritten (runs `ReVictory-RDNA3.exe` with larp's switches, as the
      launcher does); `shader-replace.ps1` (`LARP_SHADER_REPLACE`, copies `.views` and `.interface`),
      `rx7000-settings.ps1` and `pr-check.ps1` ported. Not carried: `shader-diff.ps1` (tests ReVictory's
      translator) and `portable\` (`victory-*.cmd`; larp's own `.cmd` files and the launcher do it).
      `bench.ps1` waits for the benchmark spots (section 3).
- [x] **CI**: `lint.yml` (clippy failing on correctness lints, black, and the asset policy) and
      `claude-pr.yml`.
- [x] **Repository policy**: `docs/asset-policy.md`, `cargo xtask policy` (and the pre-commit hook,
      `cargo xtask install-hooks`), with larp's own C++ sources, examples and BCPack tables allowed and a
      listed exception for larp's table of code addresses (`apps/larp/src/hud_virtual.rs`). The
      documented-switches test lists two switches larp's documents name but its code does not read
      (`LARP_DISPLAY_REFRESH`, `LARP_DS_TRIGGER_RUMBLE`).
- [ ] **README / README.zh-CN / CHANGELOG**: community links (Discord, QQ group), star history, the
      DLSS 5 removal note, credits to larp and VIctory.
- [ ] **Chinese setup video project** (`video-zh/`, kept out of git as before).

### The launcher: what each control drives on larp

The launcher comes over as its own app (`apps/revictory`, `ReVictory-RDNA3.exe`) with the same window,
tabs, layout and look; it starts `larp.exe run <game> --execute` instead of `victory.exe run`, and its
settings drive larp's options instead of ReVictory's ~130 `VICTORY_*` switches. larp's options are the
game's graphics settings it offers (`larp-game` `settings.rs`, stored in larp's `settings.ini` and each
also an environment switch), its `run` flags and its other `LARP_*` switches. A control with nothing on
larp to drive is kept only if larp gets the feature (section 3); otherwise it is removed, not left
doing nothing.

| Tab / control | ReVictory drove | On larp |
|---|---|---|
| Display: output resolution | `VICTORY_OUTPUT` | `LARP_RESOLUTION` (settings `video.resolutionFullscreen`) |
| Display: ultrawide Hor+ | `VICTORY_ULTRAWIDE` | `LARP_STRETCH` if it fits; else section 3 |
| Display: frame cap | `VICTORY_FRAME_INTERVAL_MS` | `LARP_FRAME_RATE` |
| Display: borderless | `VICTORY_BORDERLESS` | `LARP_DISPLAY_MODE=borderless` (also `fullscreen`) |
| Display: console target | `VICTORY_CONSOLE` | `run --console series-x\|series-s` |
| Upscaling: tier | `VICTORY_FSR_4K` / `_SCALE` | `LARP_UPSCALER_SCALE` |
| Upscaling: engine (DLSS / FSR 4 / FSR 3.1) | `VICTORY_DLSS`, `VICTORY_FSR_VERSION` | `LARP_UPSCALER` (`dlss`, `fsr`, title's own) |
| Upscaling: frame generation, generated by | `VICTORY_FSR_FRAMEGEN`, `VICTORY_DLSS_FRAMEGEN`, `_MULT` | `LARP_FRAME_GENERATION` (0-3), `LARP_FRAME_GENERATOR` |
| Upscaling: ray-traced lighting | `VICTORY_BVH_BUILDER` | the game's RT setting (settings field); larp traces on the GPU |
| Upscaling: hardware ray tracing | `VICTORY_HW_RT` | removed: larp always uses hardware RT |
| Upscaling: PC High quality preset | title quality patches | the game's settings fields larp exposes |
| Engine: presets, renderer flags, worker threads, in-place memory | `VICTORY_FAST`, `_THIN`, `_SOFT`, ... | replaced by larp's: `LARP_DSTORAGE_WORKERS`, `LARP_PRELOAD_THREADS`, `LARP_SUBRENDER_WORKERS`, `LARP_PIPELINE_WAIT_MS`, `run --stream-budget`, `run --card-budget`, `LARP_TEXTURE_DETAIL` |
| Game: game path, skip intro, button prompts | `VICTORY_SKIP_BINK`, `VICTORY_PROMPTS` | `LARP_GAME_DIR`; skip intro section 3; `LARP_PROMPTS` |
| Game: translate / warm used / warm all, auto-warm | `victory shaders`, `victory warm` | larp makes pipelines from its library at start: replaced by a "rebuild pipeline library" action if larp supports one, else removed |
| Game: clear caches | ReVictory cache folders | larp's `LARP_CACHE_DIR` folders |
| Profiles: save profiles | `VICTORY_SAVE_PROFILE` | `LARP_DATA_DIR` per profile (larp's saves live under it) |
| Input: DualSense / DualShock | `VICTORY_DUALSENSE`, `_DUALSHOCK` | larp detects them (`LARP_DUALSENSE`, `LARP_DS_TRIGGERS`, `LARP_DS_LIGHTBAR`) |
| (new) mods, trainer, HDR, language, sharpening, exposure, Reflex | - | `LARP_NO_MODS`, `LARP_TRAINER`, `LARP_HDR*`, `LARP_LANGUAGE`, `LARP_SHARPENING`, `LARP_EXPOSURE`, `LARP_REFLEX` |

What the launcher's code needs from ReVictory's crates, rebuilt in the app: save profiles
(`victory_hle::profiles`), output sizes (`victory_loader::resolution`), the Agility SDK check, and two
`victory_core` helpers (restart code, repository guard).

## 3. Port with adaptation: ReVictory features inside the game layer

Each is checked against larp first; port only where larp lacks it.

- [x] Tester fixes (ReVictory `7e9c772`): "native" reads the display mode (EnumDisplaySettingsW), not
      the DPI-scaled metrics (2048x1152 on a 1440p monitor at 125 %), in the launcher's `resolution.rs`.
      Covered by larp: 6-core CPUs (larp's `LARP_CORES=fast` binds nothing where the cores are alike and
      does not pass the title's console masks on) and the quality levels (larp's settings menu applies
      them and keeps them in its `settings.ini`).
- [=] AMD RX 9000: leave out the glass prepass program `cad3ecfdcdcf2a7d` (amdxc64 crash): larp does
      it on AMD cards (`LARP_AMD_GLASS_PREPASS=1` keeps it).
- [ ] RDNA 3 tuning (`rx7000-settings.ps1`, launcher presets): re-measure on larp before porting.
- [~] Commit valve with page-file growth: `larp-gpu` `commit.rs` measures the commit left with what the
      page files can still grow by (`LARP_COMMIT_GROWTH=0`: today's limit only); larp's idle windows of
      title memory (`shadow.rs`, the cache larp times by free memory) now go by the lesser of free memory
      and that. ReVictory's valve also let go of its other caches under a floor; larp's caches differ,
      so that part waits for a measured case.
- [x] F1 overlay (ReVictory's drawer, egui): `larp-gpu` `rv` (its painter, input, feed and drawer),
      drawn in both of larp's presents; F1 opens it, the title then gets no input. Its Cheats tab
      (`larp-hle` `rv/cheats.rs`: vehicles, cash, god mode, weather, clock, wardrobe, relationship and
      criminal profiles, ...) and benchmark tools (`rv/bench.rs`: teleport, speed, fly, immunity,
      cash, reset) run the game's own functions on its task queue (larp's `hook_entry` on the queue
      function) and on its update thread (larp's `frame_settings_mgr_needs_update` hook); each is
      checked against the game's code bytes first. Not carried: the drawer's other tabs (Display,
      Graphics, Lighting, Overlay, Dev), which were ReVictory's engine's; larp has F10 and F9.
- [x] Hide cursor (PR #66): `LARP_HIDE_CURSOR=1` in larp-hle `lifecycle.rs` (no cursor over the picture
      except while the settings menu is open), the launcher's Display tab switch.
- [=] FSR exposure switches (PR #63): larp sets the upscaler's exposure itself (`larp-gpu` `dlss.rs`) and
      has `LARP_EXPOSURE`.
- [-] Window haze fix (PR #67): a fix to ReVictory's own ambient-light pass, which larp does not have.
- [ ] Page budgets by card memory (PR #72, if merged upstream of this).
- [x] Benchmark spots: `LARP_BENCH=<file.toml>` or `builtin:smoke`/`builtin:cruise`, `LARP_BENCH_COORDS=1`
      (`larp-hle` `rv/bench.rs`, with its scripted pad input in larp's `gameinput.rs`).

## 4. Not carried over

- ReVictory's translator, DXIL optimiser (`victory-dxil`), GPU layer and their ~576 `VICTORY_*` tuning
  switches that have no meaning on larp's code.
- Our partial ports of larp (`hw-rt-v2`, `stream-port`).
(`victory-recomp` and `victory-replay` are kept: section 5.)

## 5. Port: ReVictory's own tools with no larp counterpart (kept, decided 2026-12-05)

- [ ] **`victory-recomp`** (~6.6k lines): the title's code recompilation. Rebuilt as a crate of this
      workspace on larp's loader and HLE (`larp-loader`, `larp-hle`) in place of `victory-loader` and
      `victory-hle`; its hooks into the run go where larp's `run.rs` prepares the image.
- [ ] **`victory-replay`** (~12.5k lines) and the `replay` command: recording and replaying the title's
      GPU work. Rebuilt on larp's GPU layer (`larp-gpu`): its capture points move to larp's list and
      submission code. larp has capture code of its own (`capture.rs`); compare first and keep what
      ours adds.

## Order

1. Confirm larp builds and runs here unchanged (baseline: ~38 fps, 2.5 ms CPU per frame).
2. Repository basics: README, credits, asset policy, CI.
3. Launcher (largest user-facing piece), mapped onto larp's settings.
4. Game-layer features (section 3), one per commit, each measured against the baseline.
5. Scripts and benchmark spots.
6. `victory-recomp` and `victory-replay` on larp's crates.
7. Release as the next ReVictory version.

## Decisions to make

- Where it lives on GitHub: the fork's `main` replaced (history kept on a branch), or a new repository.
- Naming of switches: keep larp's `LARP_*` (simplest for merging larp updates later) or rename.
- Keeping larp's upstream mergeable: prefer additions in new files over edits to larp's own, so later
  larp updates merge cleanly.

## One file

`ReVictory-RDNA3.exe` is the whole release: the C and C++ runtimes are linked in (`+crt-static`,
`.cargo/config.toml`), and a release build packs `D3D12\`, `fsr\`, `dlss\` and `shader-replace\` into it
(`REVICTORY_BUNDLE_DIR=<a folder holding them>`, outside the repository; `apps/larp/build.rs` `bundle`).
At start it writes them beside itself when missing or different (`src/bundle.rs`; a stamp file skips the
look afterwards). A build without that folder packs nothing.

## One overlay

- F1: ReVictory's drawer, with a Settings tab (larp's F10 options, changed through larp's own menu path
  and saved to its `settings.ini`) and the Cheats tab.
- F3: larp's performance panel (also F9).
- larp's panels (F10 menu, F9 panel, pipelines' progress) are drawn in ReVictory's look by the overlay
  (`larp-gpu` `rv/larp_panels.rs`); `LARP_RV_STYLE=0` leaves them in larp's own.
