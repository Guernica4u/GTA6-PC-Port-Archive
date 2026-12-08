# Upstream port list — what's left (2026-12-08)

Checked against **main `c57b0681`**. One file, no separate docs. Open PRs were diff-scanned (303 `refs/pull/*`), so
nothing below duplicates a branch.

## Open PRs — review, don't duplicate

| PR | Covers |
|---|---|
| **#285** `VICTORY_SKIP_EMPTY_LISTS` | empty-list elision — land it |
| **#254** PGO build | build pipeline — land it |
| **#283** Darner indoor lights + glass mask | glass/ambient after #304 — check only if glass is still wrong |
| **#269** TAA boot-DAG guard | content on main as `d24ada1`; can be closed |
| **#302/#301/#295/#293/#298/#279** (Zalthor) | VRS, barriers, ambient perf, VRAM reclaim, hostheap — open stack |
| **#278** | `v_mbcnt` in a lane-op list only; no overlap |
| larp **#3324/#3329/#3445/#3372/#3286** | FSR headers, wave64 fold, sampler order, wait_card, PIX skip — upstream only |

## Open visual issues — notes (ours, not ports)

Not in the port list and not from anyone's PR; seen in our own runs. Fix after the ports, each with a repro first.

- **Flicker** — the picture flickers (surfaces/frames alternate, worse while moving). Needs a repro: which spot, day/night, RT on/off, and whether it shows in a capture (`VICTORY_CAPTURE`) rather than only live. Could be ours (copy-back/landing order, stand-ins) or the title's TAA/upscaler; the repro decides.
- **White faces** — character faces come out white/over-bright. Needs a repro with RT off vs on and a capture; suspect the skin/ambient shading path rather than texturing.
- **Moving too fast: textures don't load in time** — at high travel speed (noclip glide, fast vehicles) the streaming/upload path cannot get textures to the card before they are shown: stand-in/grey or low-detail textures for a moment. Direction: streaming budget (`VICTORY_TITLE_STREAM`), upload-ahead (`VICTORY_UPLOAD_AHEAD`), async alias/soft pages; test with the bench glide at 20 vs 30 m/s and check `textures shown` / `picked_tex wait` in the log.
- **Stripes / artifacts on windows that are not glass** — horizontal stripes or banding seen on window surfaces where there is no glass (on real glass, stripes are fine/expected). This is the case to fix, not the glass itself. #304 only clamps an all-ones `v_mbcnt` lane number in wave32 programs (`MaskData::Host`), so if this survives, it is another lane/wave path — needs the spot and a capture, then check whether the program uses a different mask/ballot form.

## Performance — what's left

### T1

**To A/B** (harness: `scripts\ab.ps1` on `scripts\bench\downtown_city.toml`):
- Page-file growth #305 — needs an A/B on a **build that has #305** (the installed binary predates it, so the first attempt measured nothing): `VICTORY_COMMIT_GROWTH=1` vs `0`, watch valve engagement under memory pressure. Unit-tested arithmetic for now.
- Host float forms — wait for larp v1.3.0 (reverted in v1.2.5; longroad `630bdb4` is the reference).

**Code ports, deferred:**
- Timer max-step clamp (`VICTORY_MAX_STEP_MS`) — needs the title's clamp sites; foxhound keeps them in a title profile
  we don't have.
- Behind-line fence retention — `queue/behind.rs` still stores fence addresses (`VICTORY_ASYNC_SUBMIT`/`VICTORY_THIN`).
- Title-visible memory (`LARP_TITLE_MEMORY=title`) — 528-line larp PR #1491.
- Warm manifest, drawn-pipeline residency, wait budgets/backlog, frame-reset target release — each needs a
  measurement session before code.

*(`VICTORY_SUBMIT_SPLIT` was on an earlier list by mistake: our tree has no such switch.)*

### T2 — real work only

**Large, deferred:** page pool `From::Section` → `OpenExistingHeapFromAddress` (AMD section leak), low-4 GB
descriptor alias, GPU-backed fence completion, 1-sample A2C emulation, D3D12X ABI audit, list memoisation, heap
twin + list keeps, LDS ping-pong, barrier narrowing, partial-page GPU pages, wave64 policy, tombstones, literal
samplers, late-CB learning, bottom-of-pipe writes, descriptor-table exhaustion, glass specular controls.

**Small, worth doing next:** copy-back invariant counter (`VICTORY_MERGE_RACE`), refuse at startup when
`mesh_shaders()` is false (the check exists but is only logged), GPU capability-gate message, F3 three-state RT
indicator.

## QOL — remaining

### Q0 — trivial

- Support-bundle summary header (sixmoon `7a533c0`/`8386bac`).
- `build-info.json` exe verification (bogdy `c62403c`).
- Log rotation caps (Arbor-mix `fddcfab`).
- `STALL_REPORT` freeze diagnosis (Darner).
- RAM speed / XMP diagnostic (Darner).
- Per-version + per-mode prep tracking (bogdy).
- Quick start / README progress (vilocity).
- **[LEGAL] XCL decoder provenance** — `console_insn.rs:5` vs `README.md:435`.

### Q1 — small

- Switch inventory test (palmetto `8dfdb0f`).
- JSONL D3D12 trace + boot report (palmetto).
- Console slot map with per-slot status (palmetto `026035c`).
- Cache-impact gate + fingerprint hygiene (larp `#464`/`#475`/`#484`).
- Bench protocol: noise floor + soak (Darner `#791`/`#808`).
- Translator digest as cache key (SCARAB `abb3f6a`).
- Strict-vs-compat corpus report (scarlett-layer `f4f0d7e`).
- Per-import trace ledger with caller RVA (scarlett-layer `#4`).
- Hang stacks + GPU queue waits (keylime `2af5bee`).
- Numpad 1-9 typed marks (edupode 0.3.52).
- Stop-report schema (AnyBox `f8b7f30`).
- On-demand translation from a run log (GTA6-BootTest).
- Self-test that files a prefilled issue (PercyScarlett).
- Read-only package drive / overlay writes (Leonida, palmetto).
- Preflight + version by file sizes (Leonida).
- Raw Input retarget on capture (larp `#2772`).
- Dead-upstream notice policy (Arbor-mix `220b6f3`).
- PE sections beyond `SizeOfImage` (larp `#3180`).
- DRED 48-bit fault sign-extension (larp `#2484`).
- `zip-logs` exact profile redaction (larp `#3202`).
- NumElements-0 view null without a warning (larp `#2493`).
- `SpatialInitFn` fallback (larp `#3179`).
- Flight-trigger isolation (larp `#3212`).

### Q2 — medium

- Installer + verified update/rollback (sixmoon, RDNA3 `#115`).
- Launcher/F1 localisation — rebuild from closed PR `#247` (7 languages).
- First-run wizard: pagefile + driver age (RDNA3 `#115`).
- Corpus split: RT 0.25 % vs mesh 33 % (SCARAB).
- XG ABI asserts + vendor oracle (SCARAB `695650e`).
- Non-vacuous CI gates (SCARAB).
- Fixed shader corpus gate (Leonida).
- Hardware write watchpoints (GTA6-BootTest).
- Profile share codes (anyxboxseries).

### Q3 — major

- Title profile `profile.toml` + tables (foxhound).
- Achievements with honest gating (sixmoon).
- Shader selftest + scheduling simulation (keylime).
- Launcher multi-build comparator (longroad).

## Ours — landed or inherited, do not port

Glass lane clamp **#304**, page-file growth headroom **#305**, card-wait timeout **#306**, AMD leave-out **#307**,
queue fence refs **#308**, bench city route + A/B runner **#310**. Inherited from the fork base and already ours:
mimalloc global allocator, FSR 3.1-only frame-gen pin, command-list IID `{c3827890-…}`, CBV 128→256 rounding.

CI note: `main` at `c57b0681` is already red (Clippy in `victory-dxil`); these PRs inherit that, tests still run.



