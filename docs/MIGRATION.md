# ReVictory on larp: migration plan

This branch (`revictory`) starts from larp (gamingwithhomie/larp, `0f03265`, GPL-3.0-or-later) and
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

- [ ] **Launcher** (`apps/victory/src/launcher*`, Win32 GUI): tabs, save profiles, presets, GPU
      detection, Agility SDK check, page-file helper, single instance, clear caches, button prompts,
      progress jobs, log rotation. Its settings must map to larp's environment (`LARP_*`) and
      `options.ini` instead of `VICTORY_*`. larp has its own `.cmd` launchers and `configure.cmd`; the GUI
      replaces neither, it sits beside them.
- [ ] **Warm** (pipeline warming, `warm.rs`) and **Shaders** (translate everything up front): check what
      larp's pipeline library and `translate` already cover; port only the gap.
- [ ] **`rpf-scan`**, **`fsr-4k`** helpers, if larp lacks equivalents.
- [ ] **Scripts**: `play.ps1`, `bench.ps1` (benchmark spots, `VICTORY_BENCH`), `pr-check.ps1`,
      `rx7000-settings.ps1`, `shader-diff.ps1`, `shader-replace.ps1`, `portable\`.
- [ ] **CI**: `.github/workflows/lint.yml` (clippy + black), `claude-pr.yml` (PR review and guarded
      merge).
- [ ] **Repository policy**: `docs/asset-policy.md`, `cargo xtask policy` (no game files in the repo).
- [ ] **README / README.zh-CN / CHANGELOG**: community links (Discord, QQ group), star history, the
      DLSS 5 removal note, credits to larp and VIctory.
- [ ] **Chinese setup video project** (`video-zh/`, kept out of git as before).

## 3. Port with adaptation: ReVictory features inside the game layer

Each is checked against larp first; port only where larp lacks it.

- [ ] Tester fixes: 6-core CPUs, 1440p UI offset, F1 quality settings applying and persisting.
- [ ] AMD RX 9000: leave out the glass prepass program `cad3ecfdcdcf2a7d` (amdxc64 crash).
- [ ] RDNA 3 tuning (`rx7000-settings.ps1`, launcher presets): re-measure on larp before porting.
- [ ] Commit valve with page-file growth (memory headroom on 32 GB PCs).
- [ ] F1 overlay additions: cheats tabs (relationship, criminal profiles), benchmark tools (teleport,
      speed, fly, immunity, cash), live switches.
- [ ] Window haze fix, hide cursor, FSR exposure switches (merged PRs #63, #66, #67).
- [ ] Page budgets by card memory (PR #72, if merged upstream of this).
- [ ] Benchmark spots (`VICTORY_BENCH`, teleport and timed measurement).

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
