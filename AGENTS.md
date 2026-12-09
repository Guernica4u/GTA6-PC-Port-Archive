# Agent rules — ReVIctory

These are hard rules for any agent (or human) changing this repo. They encode
the process we lost the most time to in practice; follow them literally.

## 0. Say it, then do it. Stop it, then report.

1. **State first, act second.** Before starting any command batch, bench,
   A/B, worker, or long build, say in one short line what you are about to
   run and why. Only then run it. Never launch work silently and explain it
   afterwards.
2. **Halt every test when it finishes.** As soon as a bench, A/B, build, or
   worker is done (or abandoned), kill everything it started — the title,
   `victory.exe`, wrapper/scorer shells, and background jobs — before
   reporting. No test process or background job may outlive the step that
   started it, and none may keep running while you write the result. Report
   only after the machine is idle.
3. **When it doesn't work, research before retrying.** If an API call, fix,
   build, or test fails or behaves unexpectedly, stop and consult the official
   documentation for the exact function/API (Microsoft Learn / Win32 docs,
   Rust std and crate docs, the Windows SDK headers) **and** search for the
   same symptom (GitHub source, Stack Overflow, MS Q&A, similar projects) —
   always, before touching the code again. No guessing, no blind retries, no
   "try this and see". Act on what the docs and real implementations say; cite
   the sources in the commit/PR/notes.
4. **Inconclusive is not a conclusion.** If a measurement is inconclusive,
   negative, or the feature refuses to engage, that is when the real research
   starts: docs + Google/GitHub for the exact behavior, read our own code path
   again, instrument the missing fact. Only after that research may you close,
   defer, or mark something "inconclusive" — and the finding must be written
   down (proposal.md or research/*.md) with the evidence and the next test that
   would decide it. Quitting on "inconclusive" without that research is not
   allowed.

## 1. Performance / A/B testing gate

1. **Prove the treatment is applied BEFORE measuring.** Before starting any
   A/B, run the switch-on path once and confirm in its own log that the
   feature actually engaged: the "on" line, the counter (`merged_draws > 0`,
   `hot_locked_kib > 0`, `frame pipeline (depth N)`), etc. If the feature is
   inert, refuses at runtime, or the config/route failed to load, **stop** —
   fix the code or the path first. Never spend (or report) a run on a
   treatment that was not applied. "Inconclusive" is only for a genuine
   measurement limit, never for "the switch never did anything".
2. **Gate = one run per arm, on warm pipelines.** Defaults for a go/no-go
   A/B: `-Runs 1 -WarmTries 0 -WarmMinRuns 0` with a short route (one idle
   spot plus a ≤5 s cruise), but **only after** the shader/pipeline warm step
   from rule 9 has run or a warmed cache is reused. One run A, one run B. No
   warm-up marathon, no multi-pair runs unless the user explicitly asks for
   final numbers — but never a cold-process run as a measurement.
3. **Check every input before launching.** The route/config path must exist
   (pass an absolute path; never a guessed one), the built `victory.exe` must
   be the one you intend (print its SHA256), and no leftover `victory` /
   `game_scarlett_master` / wrapper process may hold the exe. Then confirm
   `BENCH_START ... steps=N` (or `BENCH_STEP`) appears in the log within
   ~30 s; a `BENCH_ERROR` means stop and fix, not wait.
4. **No hot-path debug logging while measuring.** `RUST_LOG=debug` (or
   verbose switch logging) is for a throwaway functional check only — it
   skews frame times and can inflate logs to tens of MB.
5. **Parse the artifacts, not the console.** A valid run writes
   `BENCH_SPOT_START` / `BENCH_SPOT_END` (and `BENCH_SCORECARD` with the
   fault/lock fields when available) plus the per-arm logs. A run without
   spot markers is **no data**; do not report it as a result.
6. **Verdict rules:** POSITIVE only when the claimed effect exceeds
   run-to-run noise and no metric regresses; otherwise NEGATIVE or
   INCONCLUSIVE. Ship a PR for a perf change only on POSITIVE (unless the
   user says otherwise). Name the exact counter/line that supports it.
7. **Cleanup:** kill `victory`/`game_scarlett_master` and wrapper processes,
   restore the `.victory-root` marker, and keep temporary routes/scripts
   under `runs/` (gitignored), never in tracked directories.
8. **Draw-matched / deterministic comparisons** for any perf claim; say
   plainly when the scene is not deterministic.
9. **Never test on cold shaders/pipelines.** This title builds host pipelines
   and compiles shaders per process; a fresh process run compiles thousands of
   them (`pipe_making>0`, `first bind pipeline` lines, a black screen while it
   warms). Such a run is **not a measurement**: compile waits distort avg fps,
   p95/p99/max and the spikes we chase, and a gate can sit on a black screen.
   Before any in-game A/B:
   - reuse the **warmed shared cache/data** (the `runs\bench-data\revictory\
     {cache,data}` pair the bench wrapper uses) via `-CacheDir`/`-DataDir`, or
     run the warm step (`victory.exe warm`, or a warm-up run);
   - verify in **both** arms' logs that pipelines are warm before using the
     numbers (`fresh=0`, `pipe_making=0`; runs with pipeline building are
     excluded, not averaged);
   - if a gate cannot get warm pipelines, record it as an engagement check
     only, never as a perf verdict.
   A cold-cache run is only acceptable for a pure "does the switch engage"
   smoke test, and must say so.

The quick-gate helpers live under `runs/ab/` (gitignored):
`runs\ab\auto-wrapper.ps1` (hide marker + scorer) and a short route like
`runs\ab\quick_gate.toml`. `scripts\bench.ps1` must be run through the wrapper
(or with `VICTORY_LOG_FILE` under `runs/`) or its log write is denied.

## 2. Change / PR rules

- One logical change per commit; imperative subject; no `.github/workflows`
  edits from a branch that cannot push them (workflow YAML goes in the PR
  body instead).
- Every new switch gets a README row and stays read by source
  (`cargo test -p xtask switches` must pass). Default off unless the switch
  is a pure refactor; default-on features need a measured reason.
- Off path must be the old behaviour, byte-for-byte, and tested.
- No game data, binaries, `.py`, or scratch files in a worktree; prose lives
  in README (or AGENTS.md), `docs/` is gitignored.
- Tests must be parallel-safe: no process-wide env mutation (edition 2024
  `env::set_var` is `unsafe`), no GPU/title dependency in the default suite.
- Verify before reporting: `cargo test -p <crate> --lib` for the touched
  crate, `cargo check -p victory`, and `cargo clippy` on the touched crates
  with the two known pre-existing lints allowed
  (`field_reassign_with_default`, `needless_option_as_deref`).
- A worker reports honest partial slices: what is live, what is scaffolded,
  what was measured and what is still owed. No fps/stutter claim without a
  gate that follows section 1.
