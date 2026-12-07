# AGENTS.md — Contributor & AI Agent Rules for `larpcity/larp`

Read this file in full before writing code, opening an issue, or posting a PR review. All automated agents (Claude Code, Codex, Cursor, Copilot, custom harnesses) and human contributors are expected to follow these rules strictly.

## 1. Hard Invariants (Never Violate)
- **PR #376 PSO blob scoping (`crates/larp-gpu/src/pipeline/blobs.rs`):** Never weaken or bypass native Windows per-adapter / per-driver / per-PIX blob scoping. `legacy_windows_blobs_are_ignored_and_incomplete_identity_reuses_only_memory` must always pass.
- **No copyrighted material or binaries:** Never commit `.exe`, `.dll`, `.pdb`, `.zip`, game dumps, proprietary SDK files, or trademarked game titles anywhere in code, tests, docs, or release notes.
- **Pure LF on `linux/*`:** Every `linux/*.sh` and `linux/*.env` file must use pure LF line endings (`0` CR bytes) and pass `bash -n`.
- **Valid `locales/*.json`:** Every locale file must parse as valid UTF-8 JSON with consistent key formatting.
- **Shader cache discipline:**
  - `Cache: NONE` PRs must **not** touch `crates/larp-shader/`, `shaders/`, or blob cache keys. Target Milestone `v1.2.1 (Cache: NONE)`.
  - `Cache: PARTIAL` / `Cache: FULL` PRs (anything modifying `crates/larp-shader/` or `shaders/`) must be batched into the active `Cache: FULL` milestone (e.g., `v1.2.2 (Cache: FULL)`) so users do not suffer back-to-back full shader cache rebuilds.

## 2. Opening Pull Requests (Stay Strictly On-Task)
- **One focused change per PR:** Do not bundle unrelated refactors, formatting sweeps, or multi-feature mega-PRs. Keep diffs minimal and bisectable.
- **Required Before / After Evidence:**
  - `perf(...)` and `crates/larp-shader/` PRs **must** include measured before/after numbers (e.g., `larp translate --jobs 8` wall time, DXIL byte delta, FPS / frame-time p99, or VRAM/RAM delta). Unmeasured "should be faster" PRs will be held.
  - `crates/larp-shader/` PRs must state whether output DXIL is bit-exact or intentional `Cache: PARTIAL/FULL`, and confirm both **wave32 (NVIDIA)** and **wave64 (AMD)** impact.
  - `crates/larp-gpu/` / RT / descriptor PRs must check D3D12/DXR & Vulkan spec validity (and report D3D12 Debug Layer, Vulkan validation, or `LARP_D3D12_DRED=1` results where applicable).
- **Regression tests required:** Every bugfix or perf PR must add a unit/regression test covering the exact edge case or invariant.
- **Be honest about verification:** Only check `cargo test --workspace`, `cargo check --workspace --features diagnostics`, `cargo build --release -p larp`, and hardware testing boxes that you actually executed. Never claim hardware testing you did not run.
- **Check `Cargo.toml` / `Cargo.lock`:** Avoid adding dependencies unless strictly necessary; verify no duplicate keys exist after rebasing.

## 3. Reviewing Pull Requests (For Reviewers & Review Agents)
- **Always read existing reviews and comments first** before posting, so you do not duplicate already-raised feedback or miss fixes pushed in follow-up commits.
- **Verify against the exact PR head SHA** and real file contents — never guess line numbers, function behavior, or VUID/D3D12 spec rules without checking.
- **Be concrete and concise:** Cite exact `file:line`, explain the failure mode or spec rule, and state clearly whether the verdict is `APPROVE`, `REQUEST_CHANGES`, or `COMMENT` (use `COMMENT` if you cannot verify runtime/hardware behavior).
- **Check security before approving fork CI:** Never click "Approve and run" on a first-time fork PR that modifies `.github/workflows/`, `**/build.rs`, or `**/Cargo.toml` without reading those exact changes first.

## 4. Issue Filing & Triage (Cut Duplicates & Noise)
- **Search open and recently closed issues first** before filing a new bug report or feature request. If an existing issue matches, comment on it with your hardware, build commit, and `bin\larp.exe zip-logs` instead of opening a duplicate.
- **Required for bug reports:** Exact LARP version/commit, GPU + driver version, OS/Proton version, console profile (`series-s` / `series-x`), active env vars/mods, and `play.log` / `zip-logs` (with `LARP_D3D12_DRED=1` for `0x887A0005` / `0x887A0006` GPU hangs).
- **Triage workflow (`@larpcity/triage`):**
  - Mark duplicates with `duplicate` + link the canonical issue (`Duplicate of #<N>`) and close cleanly.
  - Label reports missing logs with `needs-logs` and ask for `bin\larp.exe zip-logs` on the latest release.
  - Stay strictly on-topic: keep issues focused on reproducible technical bugs, verified regressions, or concrete feature proposals.
