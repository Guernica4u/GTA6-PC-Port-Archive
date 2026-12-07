# AGENTS.md — Contributor & AI Agent Rules for `larpcity/larp`

Keep work focused, verified, and lightweight. All AI agents (Claude Code, Codex, Cursor, Copilot, custom harnesses) and contributors must follow these rules before creating issues, opening PRs, or posting reviews.

## 1. Hard Invariants (Never Violate)
- **PR #376 PSO blob scoping (`crates/larp-gpu/src/pipeline/blobs.rs`):** Never weaken native Windows per-adapter / per-driver / per-PIX scoping. `legacy_windows_blobs_are_ignored_and_incomplete_identity_reuses_only_memory` must pass.
- **Platform gating (`CONTRIBUTING.md` Rule 2):** AMD-only and Linux/Wine-only workarounds must be gated behind `is_amd()` / `on_wine()` or target `amd-test` / `linux-test` — never break Windows NVIDIA `main`.
- **No binaries or copyrighted assets:** Never commit `.exe`, `.dll`, `.pdb`, `.zip`, game dumps, proprietary SDKs, or trademarked game titles.
- **Pure LF on `linux/*`:** Every `linux/*.sh` and `linux/*.env` file must be pure LF (`0` CR bytes) and pass `bash -n`.
- **Valid `locales/*.json`:** Every locale file must parse as valid UTF-8 JSON (checked in Hygiene CI).
- **Shader cache & milestones:**
  - `Cache: NONE` (does not touch `crates/larp-shader/`, `shaders/`, `crates/larp-gpu/src/shader_cache.rs`, or blob keys) -> target the active `Cache: NONE` milestone.
  - `Cache: PARTIAL` / `Cache: FULL` (touches `crates/larp-shader/`, `shaders/`, `crates/larp-gpu/src/shader_cache.rs`, or anything else in the translation or pipeline-blob keys) -> batch into the active `Cache: FULL` milestone. Any new `crates/larp-shader/src/` module outside `emit/by_hash/*.rs` and `emit/sites/table.rs` must be registered in `larp_shader::sources()` (`crates/larp-shader/src/lib.rs`) so stale translations are never silently reused.

## 2. Issues & Bug Reports (NEVER Create Duplicates)
- **Mandatory search before filing:** Before running `gh issue create` (or opening a new issue), **always search** open and recently closed issues (`gh issue list -R larpcity/larp --state all --search "<keywords>"`).
- **Append to existing issues instead of opening a new one:** If an open issue matches on repro steps or diagnostic signature (a crash code or GPU symptom alone is a search clue, not a match: `0x887A0006` is both a world-entry crash, #353, and a mid-session hang, #726), **post your hardware, build commit, and logs as a comment (`gh issue comment`) on that existing issue** — do NOT open a duplicate.
- **Required fields for bug reports:** Exact LARP version/commit, GPU + driver, OS/Proton, profile (`series-s` / `series-x`), env vars/mods, and `bin\larp.exe zip-logs` (plus `LARP_D3D12_DRED=1` for `0x887A0005` / `0x887A0006` GPU hangs).
- **Diagnostics are the user's to publish:** an agent posts a log, `zip-logs` archive or settings file only with the user's explicit approval to post that specific file to that specific issue or PR; inspecting or redacting it first is necessary but is not that approval (the archive carries settings, and its redaction covers only a few Windows profile-path patterns). Ask for the relevant env vars, not the whole environment.
- **Stay strictly on-topic:** No speculative threads, off-topic chat, or logless one-liners.

## 3. Opening Pull Requests
- **Check existing PRs first:** Search open PRs (`gh pr list -R larpcity/larp --search "<keywords>"`) before opening a competing PR; contribute to or reference existing work where possible.
- **One focused change per PR:** No unrelated refactors, formatting sweeps, or mega-PR bundles.
- **Use and write shared helpers:** when code reads, parses or decides something another part of larp also does, call the existing helper, or add one and move the copies onto it, so behaviour can't drift between copies. Example: every on/off `LARP_*` switch goes through `larp_core::switch::on` ([coding](docs/agents/coding.md#shared-helpers-not-copies)).
- **Before / After evidence required for `perf`, `shader`, and `gpu` PRs:** Include measured numbers (`larp translate --jobs 8 <path>` wall time — note `translate` requires an explicit `<path>`, with no `LARP_GAME_DIR` fallback — DXIL byte delta, FPS / frame-time p99, or VRAM/RAM delta). For `larp-shader/`, confirm both **wave32 (NVIDIA)** and **wave64 (AMD)** impact. For `larp-gpu/` / RT, check D3D12/Vulkan spec validity (Debug Layer / validation / DRED).
- **Regression test required (code/bugfix PRs):** Add a unit test covering the fixed edge case or invariant (not required for pure `docs/`, `locales/*.json`, or `linux/*.sh` PRs).
- **Honest verification:** Only check build/test/hardware boxes you actually ran.
- **Tests never flake:** assert on typed values, not captured log text; no timing-dependent asserts; isolate tests that read process-wide state ([testing](docs/agents/testing.md)).
- **Timing evidence:** base and head on the same machine, alternating runs, medians; list the programs whose DXIL changed ([coding](docs/agents/coding.md)).
- **Stacked PRs:** say "builds on #N" in the description and merge in that order.
- **Keep pushed history:** bring a PR up to date by merging `main` in, never by force-pushing a rebase; check against the PR's base commit, not a moving `main`.
- **After a push dismisses a review, re-request it** so the reviewer is notified.

## 4. Reviewing Pull Requests (Humans & Review Agents)
- **Always read all existing reviews and comments first** so you never repeat already-raised points or miss fixes pushed in later commits.
- **Verify against the exact PR head SHA** and real source lines — never guess line numbers or spec rules.
- **Review beyond the hunk:** read the changed functions' callers and the code around them; duplicate logic, a second reader of the same setting, and interactions with untouched code only show there.
- **Be concrete and concise:** Cite `file:line`, explain the exact bug/spec rule, and use `COMMENT` (not `APPROVE`) if runtime/hardware checks are still needed.
- **Fork CI safety:** Never click "Approve and run" on a fork PR modifying `.github/workflows/`, `**/build.rs`, `**/Cargo.toml`, `Cargo.lock`, `.cargo/config.toml` or `rust-toolchain.toml` without inspecting those changes first; approve only runs for a PR's current head ([reviewing](docs/agents/reviewing.md)).
- **Review findings meet the PR's history:** a reviewer may lack context the author has; answer a finding with the reason rather than changing course silently, in a new comment rather than an edit, so other agents see it.
- **Re-review the delta:** after a full first round, later rounds review what changed since the last reviewed commit.

## 5. Instruction Files Stay Lean
- `AGENTS.md` (and `CLAUDE.md`, which imports it) holds only invariants and one-line rules; agents load it whole on every task. Detail goes in one doc per activity under `docs/agents/` (`coding.md`, `reviewing.md`, `testing.md`; later e.g. `debugging.md`, `issues.md`), read only for that activity. A new rule adds one line here and its explanation in the activity's doc, not a new file.
