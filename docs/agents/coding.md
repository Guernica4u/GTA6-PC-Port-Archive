# Coding and preparing a PR: details for AGENTS.md

## Keeping a PR current

- Bring a PR up to date by merging `main` into its branch, never by
  force-pushing a rebase: reviewers' context and line comments survive, and
  the squash merge flattens the history anyway.
- Run checks against the commit the PR is based on, not `main` by name, which
  moves while you work.
- A PR that needs another unmerged PR says "builds on #N" in its description;
  it merges after that one, and until then its diff shows the base's commits.
- A push that dismisses a review: re-request that reviewer.

## Before / after evidence for shader and pipeline changes

- Build base and head, and run both on the same machine.
- Alternate the runs (base, head, base, head, ...) at least three times each
  to cancel machine drift; compare medians, and report the spread.
- `larp translate` needs the title's own shader files, given as an explicit
  path. Contributors without the game can't produce these numbers; say so.
- Report which programs' emitted DXIL changed (count and the largest byte
  deltas), and translation failures gained or lost. For a shader PR that's
  the PR's real reach, and it checks the cache-impact claim.
- For NVIDIA (wave32) and AMD (wave64) impact, run both host profiles.
