## What this does

<!-- One or two sentences, one subject. Title it `<kind>(<scope>): <what>` —
     feat, fix, perf, docs, test, refactor, chore — see CONTRIBUTING.md. -->

## Needs merged first

<!-- List PRs this depends on as `- [ ] #123`. Delete this section if none.
     Target `main` and keep this PR a draft until every box here is merged and checked.
     Branch from `main` whenever your files are independent; if you stacked on unmerged
     commits locally, note them here and strip them (`git rebase --onto main <their-branch>`)
     before marking ready. -->

- [ ] #

## Checks

<!-- `- [ ]` signifies an open TODO (an unfinished PR): tick what applies as `- [x]`,
     and replace `- [ ]` with `- N/A: <reason>` (or remove the line) on items that do
     not apply (e.g. docs-only PRs or plain bug fixes) instead of ticking blindly. -->

- [ ] New behaviour (beyond bug fixes) is behind a switch that is off by default, and
      with the switch off the output is what `main` produces today. Say how the two were
      compared.
- [ ] Docs move with the code: a new, changed, or removed switch is updated in docs
      (`docs/SETTINGS.md` or `docs/DIAGNOSTICS.md`, and `run.conf.default` if
      menu-exposed), and numbers in the docs match the code.
- [ ] No unrelated cleanup: reformatting, renames and dead-code removal belong in
      their own PR; whole-tree formatting is the owner's pass over `main`, because it
      rewrites files every other open PR touches.
- [ ] A test that would pass without the change does not test the change — name the
      test that fails before it and passes after it, or say why no test can exercise it
      here.
- [ ] Check the queue before opening: if an open PR already touches the same code or
      problem, say whether this replaces it, follows it, or is independent of it.
- [ ] Nothing that only exists in your fork: `cargo xtask policy` passes (no
      game/proprietary files or binaries), and version bumps, changelogs, personal
      configuration and build output stay out.

## Verified

<!-- Exact commands run and numbers measured: `cargo xtask policy`, `cargo test -p <crate>`,
     `PKG=<crate> ./build.sh test` (use `PROFILE=diag` when touching `diagnostics`-gated
     code). Say what could not be verified and why — Windows/D3D12/RADV hardware, Wine, or
     no game title. A clean `clippy` or `cargo check` is not a passing test. -->

## Cost

<!-- Memory, frame time (before/after with hardware and settings), new warnings, or a
     switch that is now on by default. Say "None" if none. -->
