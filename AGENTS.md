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
5. **Announce every single title launch.** Before **each** launch of
   `victory.exe` / `game_scarlett_master.exe` — including every run inside a
   multi-run script, bench, A/B, gate, or warm step — say in one line: (a) why
   it is launched, (b) which arm/switch/route/cache it uses, (c) what it is
   expected to produce, and (d) that it will be stopped afterwards. If a tool
   would launch N times, state all N launches up front, one line each. Never
   launch the title silently, never trust a script's internal launches, and
   never give a single blanket statement for a batch of launches. If the user
   doesn't know a launch was coming, that is a rule violation.
6. **Don't give up right away — debug extensively first.** When something does
   not work (a switch never engages, a value is wrong, a gate is invalid, an
   API refuses, a build breaks), do **not** abandon it, close it, or label it
   "inconclusive" right away. First instrument the exact failure: log the raw
   input/output, the stage, the error code and the value the code actually
   saw; read the whole code path end to end; compare against a known-good
   process; bisect what changed; then check docs and Google. The biggest time
   sink here was exactly this: P3-3's feature "never engaged" looked like an OS
   refusal for hours, and was ultimately a one-character bug in our own code
   (`GetEnvironmentVariableW` returns the length **excluding** the NUL; we
   stored `n - 1`, so every switch value read as empty and `VICTORY_LOCK_HOT=0`
   was treated as ON). It was only found by adding value/stage diagnostics and
   reading the Win32 docs. Exhaust debugging first, then docs/web research,
   then decide. A cheap debug line beats hours of speculation.

## 1. Performance / A/B testing gate

1. **Prove the treatment is applied BEFORE measuring.** Before starting any
   A/B, run the switch-on path once and confirm in its own log that the
   feature actually engaged: the "on" line, the counter (`merged_draws > 0`,
   `hot_locked_kib > 0`, `frame pipeline (depth N)`), etc. If the feature is
   inert, refuses at runtime, or the config/route failed to load, **stop** —
   fix the code or the path first. Never spend (or report) a run on a
   treatment that was not applied. "Inconclusive" is only for a genuine
   measurement limit, never for "the switch never did anything".
2. **Gate = one run per arm. No warm-up runs — ever.** Defaults for a
   go/no-go A/B: `-Runs 1 -WarmRuns 0 -WarmTries 0 -WarmMinRuns 0` with a
   checked-in full street route (`scripts\bench\street_route.toml`, the same
   five-spot route `-Street` plays; its unmeasured warm lap is part of the route
   file, not an extra launch). Exactly one run A and one run B: no warm-up
   runs, no warm-up loops, no extra "settle" launches.
   Reuse whatever cache/data already exists; do **not** launch runs to warm
   pipelines. If the logs show pipeline building (`pipe_making>0`), report
   the gate as cold/invalid — that is a caveat, never a reason to run a
   warm-up.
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
9. **No warm-up runs. Period.** This is a hard rule from the user: a test is
   one run per arm and nothing else. Warm-up runs are banned (`-WarmRuns 0`,
   `-WarmTries 0`, no "first launch to settle"/"warm the cache" loops, no
   extra title launches around a gate). The title builds host pipelines per
   process; if a run carries compile waits (`pipe_making>0`, `first bind
   pipeline`) say the run was cold and give the numbers with that caveat —
   never launch another run to fix it. Reusing an already-warmed cache/data
   directory is fine and preferred; creating warm runs is not.

The quick-gate helpers live under `runs/ab/` (gitignored):
`runs\ab\auto-wrapper.ps1` (hide marker + scorer) the checked-in full street route
`scripts\bench\street_route.toml` (streaming/perf realism) and the walking-speed
`scripts\bench\steady_route.toml` (low-variance gates for non-streaming features). `scripts\bench.ps1` must be run through the wrapper
(or with `VICTORY_LOG_FILE` under `runs/`) or its log write is denied.

## 2. Change / PR rules

- **Never ship a feature default-off.** New player-visible behaviour ships
  **on by default**, with an opt-out switch (`VICTORY_X=0`/`off`) — not
  silently disabled behind a default-off switch. Default-off is only allowed
  for a pure refactor, or a switch the user has explicitly agreed is opt-in.
  (This rule was violated and corrected on P3-3 #436: hot-page locking is now
  on by default, opt-out, and the PR stays a draft until independently
  confirmed.)
- **If unsure, ship as a draft and ask for independent testing.** When a PR
  ships behaviour whose benefit is not proven (a mixed, inconclusive, or
  single-host measurement), open it as a **draft**, say explicitly what is
  unproven, and request an independent test with the exact protocol — route,
  switches (`-Runs 1 -WarmRuns 0`, no warm-ups), the log lines that prove the
  treatment engaged, and the metrics to record. It may be marked ready only
  after someone else confirms it. A single-host result, positive or negative,
  is not the final word.
- One logical change per commit; imperative subject; no `.github/workflows`
  edits from a branch that cannot push them (workflow YAML goes in the PR
  body instead).
- Every new switch gets a README row and stays read by source
  (`cargo test -p xtask switches` must pass). New behaviour defaults **on**
  (opt-out switch) per the default-on rule above; only a pure refactor or an
  explicitly agreed opt-in may default off, and an unproven change ships as a
  **draft** with the independent-test request from the rule above.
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
