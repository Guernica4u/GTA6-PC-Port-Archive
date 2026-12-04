# Agent Instructions

`CONTRIBUTING.md` defines the rules reviewers apply to every pull request here.
Automated and AI-assisted contributors follow the exact same rules — never invent
shortcuts, bypass checks, or claim unverified results.

## Non-negotiable boundaries

- **Asset policy (Rule #1):** Never commit game files, proprietary shaders, assets,
  binaries, captures, dumps, or large hex/base64 blobs. Runtime outputs belong under
  git-ignored `local/` or outside the checkout. Run `cargo xtask policy --staged`
  before committing and `cargo xtask policy` over the tree.
- **No fork-only clutter or unrelated cleanup:** Do not commit version bumps,
  changelogs, personal config (`run.conf`, `victory.toml`), `deps/`, `local/`, or
  unrelated reformatting, renames, and dead-code removal. Never run whole-tree
  formatting; it conflicts with every open PR in the queue.
- **Switch documentation sync:** `xtask` checks every environment switch named in
  `.md` files against quoted string literals in non-`xtask` `.rs` files
  (`xtask/src/switches.rs`). Do not write placeholder switch names in docs.

## Pull-request workflow

- **One subject per PR:** Keep each PR to one fix, one feature, or one refactor.
- **Off-by-default switches:** Put new behaviour beyond bug fixes behind a switch that
  is off by default, verify that output with the switch off matches `main`, and update
  `docs/SETTINGS.md` or `docs/DIAGNOSTICS.md` (plus `run.conf.default` if
  menu-exposed) with matching numbers.
- **Check the queue and stack cleanly:** Check open PRs before touching contested
  files. If your change depends on unmerged PRs, keep it a **draft**, list them under
  `## Needs merged first`, and branch from `main` whenever your files do not depend
  on their commits so you never carry unmerged commits into a `main`-based PR.

## Build, test, and verification honesty

- **Prove the test exercises the change:** Name or write a test that fails before the
  change and passes after it, or state explicitly why no test can exercise it here.
- **Know what runs where:**
  - Native Linux (`cargo test -p <crate>`): `victory-core`, `victory-pe`,
    `victory-formats`, `victory-pipeline`, `victory-game`, `victory-shader` (without
    the `host` feature), and `xtask`.
  - Windows MSVC target (`x86_64-pc-windows-msvc`): `victory`, `victory-loader`,
    `victory-hle`, `victory-gpu`, and `victory-shader --features host`. Use
    `./build.sh` (`PKG=<crate> ./build.sh test`, defaulting to `victory`), and set
    `PROFILE=diag` when touching `diagnostics`-gated modules or tests. Pure-Rust crates
    without C dependencies (such as `victory-loader`) also pass
    `cargo check -p <crate> --target x86_64-pc-windows-msvc` without the SDK.
- **Report only what you actually ran after your final edit:** State exact commands
  and counts, and state clearly what could not be verified (Windows/D3D12/RADV
  hardware, Wine, or game runtime). A clean `clippy` or `cargo check` is not a
  passing test.
