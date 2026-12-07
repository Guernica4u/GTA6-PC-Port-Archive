# Maintaining this fork, and merging with upstream: what can be done today

Research of 2026-12-04. Nothing was built, nothing was run in the game, no code was changed.
`main` is at ac988f8, upstream's `origin/main` at 1152b9c, their merge base is 37bb30f (2026-11-30).
Code was read in the frozen checkout of `main`; paths are relative to the repository root.

Every figure names its source. `[inference]` marks what was neither measured nor read in source.
How the counts were made is in section 9. Nothing here changes frame time: the gain of every step
is hours of hand work for each round of upstream's changes, fewer wrong merges, and a test run that
says something. Where a step changes what the game does, it says so.

## 1. In short

- The two trees differ in 138 files: 9,078 lines only upstream has, 22,485 only this fork has
  (`git diff --shortstat main origin/main`). A plain merge conflicts in 38 files, 158 hunks.
- Most of that is not design. Of the 59 commits that conflicted in round four, 27 conflict only on
  where a document lives, on a name, or on the translator's version line. 8 more only because they
  were tested alone and not after the commit before them. 24 touch code this fork has changed.
- The fork's own code in files it shares with upstream is small and scattered: 7,400 lines in 720
  separate places in the 31 most changed files (`git blame`, section 2). A conflict comes from the
  number of places, not from the number of lines. Tests, counters and log lines make most places.
- Upstream has not split `host.rs` (10,291 lines there, 10,269 here). Split here, every later pick
  that touches a moved function would be a hand port; upstream touched the file in 22 commits since
  the base. The steps below move fork-only code out and leave upstream's text where it is.
- 13 tests fail: the 11 known (6 in `victory-gpu`, 5 in `victory-hle`), the one that ends the run,
  and one in `victory-shader`. All 13 are tests of the merge base on code of the merge base: they
  are upstream's too. 11 causes are settled by reading, 1 by reading and a log of today, 1 is not.
- One finding is urgent for the work in progress on `perf-processing`: step 1.

Decisions taken here, since nobody answers today: rename `VICTORY_FSR` to upstream's
`VICTORY_FSR_4K` with the old name kept as an alias; hold upstream's document pages unchanged and
put this fork's words in pages of its own; keep `README.md` this fork's for now (step 10 is the
later choice); do not split shared files; do not remove the thread that makes pages ahead.

## 2. The divergence, measured

### Commits

| Figure | Count | Source |
|---|---|---|
| commits only on `main` / only on `origin/main`, merges included | 383 / 343 | `git rev-list --left-right --count main...origin/main` |
| the same without merges | 374 / 213 | `git rev-list --no-merges --count` each way |
| upstream's 213: picked here with `-x` | 118 | `cherry picked from commit` lines in `37bb30f..main`, matched against upstream's list |
| of those, patch-identical on `main` | 79 | `git cherry main origin/main` |
| upstream's 213: here in content without a `-x` line | 10 | a pick is a no-op (`git merge-tree` gives `main`'s tree) |
| upstream's 213: left out | 85 | the rest |
| left out: apply clean today / conflict | 8 / 77 | each tested alone, `git merge-tree --merge-base=<c>^ main <c>` |
| `main`'s 374: carry a `-x` line / own | 145 / 229 | the `-x` lines; 158 distinct commits are named, 118 of them upstream's, 40 of other forks |
| own commits: record only / code only / code and record in one commit | 126 / 28 / 75 | files of each of the 229 own commits |
| upstream since the local `origin/main` (not fetched here) | 22 commits to 0fd7614, 20 apply clean to `main` | fetched into a clone under `/tmp`, tested the same way |

Upstream's commits a day: 14 on 11-30, 54 on 12-01, 95 on 12-02, 47 on 12-03 (`git log --date=short`).
Its README says since 6b2ab79: "VIctory xmem is maintained. A rewrite is being developed in a separate
private repository." So changes keep coming for now, and a large redesign offered upstream has little
chance [inference]; small self-contained fixes have landed there from 12 and more outside authors
(`gh pr list -R lobomfz/VIctory-xmem --state merged`).

### By area

Lines only upstream has / lines only this fork has (`git diff --numstat main origin/main`, summed).

| Area | Files that differ | Upstream only | Fork only |
|---|---|---|---|
| `crates/victory-gpu` | 60 | 5,106 | 11,369 |
| `crates/victory-shader` | 13 | 2,246 | 267 |
| `crates/victory-hle` | 7 | 59 | 1,086 |
| `crates/victory-loader` | 2 | 173 | 102 |
| `apps/victory` | 5 | 201 | 229 |
| `crates/victory-core`, `-formats`, `-pipeline`, the rest | 0 | 0 | 0 |
| `patches/mesa.patch` | 1 | 269 | 1,311 |
| `docs/`, `reports/`, `.claude/`, `AGENTS.md` | 25 | 380 | 7,322 |
| `README.md` | 1 | 199 | 424 |
| `run.sh`, `setup.sh`, `build.sh`, `env.sh`, `update.sh` | 5 | 160 | 65 |
| `run.conf.default`, `run.conf.example`, `presets/` | 7 | 100 | 46 |
| `tools/`, `scripts/` | 7 | 107 | 233 |
| `Cargo.lock`, `Cargo.toml`, `.gitignore`, `victory.example.toml` | 4 | 78 | 31 |
| All | 138 | 9,078 | 22,485 |

- In `crates` and `apps`, 225 of 304 files are identical to upstream's, 70 differ, 8 exist only
  here, 8 only upstream, and one has another name (`git diff --name-status`).
- Of the 13,053 fork-only lines in `crates` and `apps`, 4,563 sit in 16 files where upstream has no
  line of its own: they cannot conflict.
- `victory-shader` is the other way round: this fork is behind there, not different. Its one own
  commit is f8022f0 (the records' copy, 37 lines of `emit/lower.rs`).

### Files only one side has

| Only here | Only upstream |
|---|---|
| `apps/victory/src/memcmp.rs` (161) | `crates/victory-gpu/src/pull.rs` (638) |
| `crates/victory-gpu/src/indirect/floor.rs` (2,777, tests only) | `crates/victory-gpu/src/memory/card/batch.rs` |
| `crates/victory-gpu/src/indirect/merge.rs` (398) | `crates/victory-gpu/src/replay/play/visual.rs`, `visual/header.html`, `visual/tests.rs` |
| `crates/victory-gpu/src/host/rtstamps/tally.rs` (316), `stretch.rs` (255) | `crates/victory-gpu/src/resource/native_triangle_test.rs` |
| `crates/victory-gpu/src/texture/pass.rs` (190) | `crates/victory-shader/src/native/triangle.rs`, `examples/isa_probe.rs` |
| `crates/victory-gpu/src/replay/sleep.rs` (108) | `docs/SETTINGS.md`, `docs/DIAGNOSTICS.md`, `docs/BUILD.md`, `docs/RT-PARITY.md` |
| `crates/victory-hle/src/modules/dsp/convolve.rs` (335) | `update.sh`, `tools/rt-hit-parity.py` |
| `tools/analyze.py`, `tools/sample.sh`, `tools/built.sh`, `tools/dsp-ir.py`, `run.conf.example`, `AGENTS.md` | |
| `apps/victory/src/fsr.rs` | `apps/victory/src/fsr_4k.rs` (git sees a rename, 69 % alike) |

Upstream has split nothing that this fork holds whole: `host.rs`, `draw.rs`, `descriptor/host.rs`,
`watch.rs`, `resource.rs`, `indirect.rs`, `texture.rs` are single files on both sides, of nearly the
same length (`git ls-tree`, `wc -l` of both).

### The 15 largest files, and the 15 with the most fork-only lines

"Own lines" are lines of `main` that `git blame -w` gives to a commit that is not upstream's and not
a pick of upstream's (picks from other forks count as own). "Places" are separate runs of such lines:
each is a spot where a pick can conflict.

| Largest files | Lines | Own lines | Places | Upstream's commits since the base |
|---|---|---|---|---|
| `victory-shader/src/emit/lower.rs` | 21,116 | 37 | 6 | 17 |
| `victory-gpu/src/host.rs` | 10,269 | 506 | 80 | 22 |
| `victory-gpu/src/descriptor/host.rs` | 6,537 | 293 | 25 | 6 |
| `victory-gpu/src/draw.rs` | 6,469 | 495 | 110 | 14 |
| `victory-gpu/src/resource.rs` | 5,846 | 43 | 7 | 8 |
| `victory-shader/src/resource.rs` | 5,524 | 0 | 0 | |
| `victory-gpu/src/watch.rs` | 5,375 | 271 | 45 | 1 |
| `victory-gpu/src/indirect.rs` | 5,259 | 853 | 75 | 1 |
| `victory-shader/src/structure.rs` | 4,637 | 0 | 0 | |
| `victory-gpu/src/replay/play.rs` | 3,681 | not counted | | |
| `victory-formats/src/texture/patterns.rs` | 3,635 | 0 | 0 | |
| `victory-shader/src/emit/mod.rs` | 3,577 | not counted | | 14 |
| `victory-gpu/src/texture.rs` | 3,082 | 13 | 7 | 3 |
| `victory-shader/src/native.rs` | 2,968 | not counted | | |
| `victory-shader/src/emit/valu_tests.rs` | 2,881 | 0 | 0 | |

| Most own lines | Lines | Own lines | Places | What the own lines are |
|---|---|---|---|---|
| `um/residency.rs` | 1,715 | 1,029 | 47 | the mover by frame swap: `move_batch` 141, `tick` 73, `copy_up` 66, the lines `touches_line`, `reads_line` |
| `indirect.rs` | 5,259 | 853 | 75 | about 645 in three test blocks (lines 3460, 3871, 4383); `renew_budget`, `batch_tables` |
| `indirect/batch.rs` | 1,091 | 719 | 42 | the batched clamp (`checked_as` 153, `kept_line` 194) |
| `host/rtstamps.rs` | 773 | 566 | 50 | time stamps on the card: measuring only |
| `um.rs` | 2,349 | 532 | 19 | 428 in `mod tests` (line 1922 on); `placing`, `card_memory`, `own` |
| `host.rs` | 10,269 | 506 | 80 | the one-call submit for joined parts (140 lines at 1020, 1651 and 4617), `vram_keep` 33, the frame lines 81, tests |
| `draw.rs` | 6,469 | 495 | 110 | `execute_indirect` 86, `heap_textures` 73, `join` 61, `HeapRanges` 51, `batched` 73 |
| `victory-hle/.../dstorage.rs` | 2,755 | 436 | 30 | 405 from RDNA-proton-line: order, wake, libdeflate, their tests |
| `descriptor/host.rs` | 6,537 | 293 | 25 | the texture queue's handed order (`edit_wait`, `texture_slots_wanted`), tests 84 |
| `victory-hle/.../dsp.rs` | 619 | 290 | 14 | the convolutions and the dump (pull request 19) |
| `um/lazy.rs` | 1,139 | 276 | 33 | `Who` and the shown counts 62, the stretch onward 25, `moving_begin`/`end` 60 |
| `watch.rs` | 5,375 | 271 | 45 | the lock line by taker 151, `open_touched`, `make_ahead`; 26 call sites of `guards(Site::..)` |
| `list.rs` | 2,691 | 186 | 26 | `holds_for` 64, `host_barrier` 40, value counts |
| `records.rs` | 1,107 | 163 | 10 | the records' copy on the card (one block of 127) |
| `shadow.rs` | 2,178 | 127 | 14 | `word_runs_avx2`, `card_dirty` (RDNA-proton-line) |

### Changed on both sides since the base

Commits that touched the file: upstream's, and this fork's own (picks left out).

| File | Upstream | Fork's own |
|---|---|---|
| `README.md` | 54 | 33 |
| `crates/victory-gpu/src/host.rs` | 22 | 30 |
| `crates/victory-gpu/src/draw.rs` | 14 | 27 |
| `run.sh` | 21 | 5 |
| `run.conf.default` | 25 | 3 |
| `crates/victory-gpu/src/um.rs` | 7 | 10 |
| `crates/victory-gpu/src/um/residency.rs` | 5 | 11 |
| `crates/victory-gpu/src/descriptor/host.rs` | 6 | 9 |
| `patches/mesa.patch` | 3 | 14 |
| `crates/victory-gpu/src/resource.rs` | 8 | 4 |
| `crates/victory-gpu/src/host/panel.rs` | 22 | 1 |
| `crates/victory-shader/src/emit/lower.rs` | 17 | 1 |
| `apps/victory/src/run.rs` | 15 | 1 |

### What a plain merge would meet

`git merge-tree --write-tree main origin/main`: 38 files in conflict, 158 hunks. The most hunks:
`texture.rs` 15, `patches/mesa.patch` 12, `um/residency.rs` 12, `host.rs` 10, `draw.rs` 9,
`descriptor/host.rs` 9, `run.sh` 8, `run.conf.default` 8, `resolution.rs` 6, `run.rs` 6. With the FSR
names of step 4 applied to a copy of `main` first, 32 files conflict: the five presets,
`tools/bench-results.sh` and the file name go. A merge stays out of reach; the fork keeps picking.

## 3. The conflicts of the four rounds, by cause

### What the record says of rounds one to three

| Round | Record | Upstream's range | Taken | What had to be fitted by hand |
|---|---|---|---|---|
| 1 | section 9 | to d044248 | PRs 48, 49, 50, 56, 78, 81, 98, 99, 100, 101, 110, 114, 129, 132 and 13 single commits | d08da1a ported by hand into `patches/mesa.patch`; 2039e43 left out whole (31 conflict hunks); the old mover (518bc1b, PR 93) left out |
| 2 | section 11 | d044248 to 32b136e, 30 commits | 11 | `run.conf.default` did not exist here: its hunks left out; `pull.rs` commits left out; 5 README-only commits left out |
| 3 | section 12 | to 842767a | 65 and one port | FSR kept as `VICTORY_FSR` in `run.rs`, presets, menu, `bench-results.sh`; `run.conf.default` without rows of absent switches; the glass switches in the cache key only when set; 6624763 a hand port of part of 2039e43; README rows by hand |
| 4 | section 18 | 842767a to 1152b9c, 73 commits | 26 | README by hand in each pick; `docs/SETTINGS.md` removed in each pick; `run.conf.default` by hand; ba02ef7 ported around `guards_timed(Site::Came)` |

### Round four, replayed

The 73 commits were tested again, each alone, against `main` as it was before the round (40af083).
The result is the record's: 14 clean, 59 in conflict. Files in conflict, by number of commits:

| File | Commits | Kind |
|---|---|---|
| `docs/SETTINGS.md` | 17 | absent here |
| `README.md` | 10 | rewritten on both sides |
| `crates/victory-shader/src/lib.rs` | 9 | the version line (10 here, 12 to 20 upstream) |
| `emit/mod.rs`, `emit/lower.rs` | 4 each | behind upstream; the records' copy |
| `update.sh`, `run.sh`, `emit/node_probe.rs`, `keyboard_events.rs`, `pull.rs`, `draw.rs` | 3 each | see below |
| `run.conf.default`, `docs/DIAGNOSTICS.md`, `emit/shader.rs`, `emit/intersect.rs`, `dstorage.rs`, `shader_cache.rs`, `host/panel.rs`, `host.rs`, `.gitignore` | 2 each | |
| `patches/mesa.patch`, `resolution.rs`, `watch.rs`, `um/residency.rs`, `memory.rs`, `host/place.rs`, `node_test.rs`, `descriptor/host.rs`, `descriptor.rs`, `menu.rs`, `native-keys.default.txt`, `run.rs`, `fsr.rs` | 1 each | |

Then each cause was taken away in a copy and the 59 tested again. A file was "aligned" by giving the
copy of `main` the text the commit's parent has for that file, which is what holding the file
unchanged from upstream amounts to.

| Alignment | Commits made clean by it alone | Running total of 59 |
|---|---|---|
| `docs/SETTINGS.md` held as upstream's | 7 | 7 |
| and `README.md` in upstream's shape | 5 alone | 13 |
| and `docs/DIAGNOSTICS.md`, `docs/BUILD.md`, `update.sh`, `.gitignore` | 5 alone | 19 |
| and `run.conf.default` | 0 alone | 20 |
| and the version line no longer a conflict | 6 alone | 26 |
| and `VICTORY_FSR_4K`, `fsr_4k.rs` | 0 alone | 27 |

The 32 left were tested once more, each after the commits of the same round that touch the same
files: 8 are clean then (28c280c, 13d661b, 8dfd924, 50861c5, 83cfa8a, 9a4c8c6, e59b686, f0fc990).
They never were conflicts of a round taken in order.

The last 24, by cause:

| Cause | Class | Commits | Count |
|---|---|---|---|
| `pull.rs` is not here | essential: here a page with a copy is read in RAM | f6ca8d3, 9b660b7, 6064c04 | 3 |
| the ray tracing files are behind (2039e43, 8aec563 left out) | a choice: ray tracing is off on this PC | c7b4e1e, e7e7bb4, a5afe77 | 3 |
| `run.sh`: the `stop` wording on the line beside; the memory guard's base 89e407f left out | accidental | 62b6424, 5ea8221, 128cb86 | 3 |
| a counter or a taker's name on the line beside (`IN_PLACE_INDIRECT[0].fetch_add`, `Site::Came`) | measuring | 2951045, ba02ef7 | 2 |
| the records' copy and the cache key's "only when set" block beside upstream's new lines | essential, small (export lists, one block) | 34b9685, e09d42e, 18eab93, 44f5b82 | 4 |
| code rewritten here | essential | 085634f (`host.rs`, `lazy::want`), 0b3d415 (`residency::tick`), 00e353f (texture queue), 3c3c20e (`HeapRanges`), 294219a (`VICTORY_ONE_EXECUTE`), 3b73abe (`mesa.patch`), 7156c9e (FSR output), d094c72 and dfb517c (`dstorage` workers) | 9 |

So of 59: 27 accidental (46 %), 8 order only (14 %), 5 accidental or measuring (8 %), 19 by design or
by choice (32 %).

### The same for what is left out today

85 upstream commits are left out; 77 conflict against `main` today. Aligned the same way:
`SETTINGS.md` clears 4, `README.md` 12, the upstream-only pages and `update.sh` 5, the version line
8; together 29 of 77 (38 %). What then remains, by file: `draw.rs` 6, `pull.rs` 6, `host.rs` 5,
`um/residency.rs` 5, `emit/lower.rs` 4, `emit/mod.rs` 4, `run.sh` 3, the two BVH files 3 each.

## 4. The steps, ranked

Each step: files, the change, the evidence and its bound, the check without a play session, the
risk, the size. "Behaviour unchanged" means: the same translated shaders, the same calls to the
driver, the same switches read, the same log lines.

### 1. Bump the translator's key once, with the fork's own number on its own line

Not behaviour unchanged: every shader gets a new key (which the translator round costs anyway).

- Evidence: `crates/victory-shader/src/lib.rs:30` says `TRANSLATOR_VERSION: u32 = 10`, as at the
  merge base. Upstream went 10 to 20 in 9 commits and had to repair a doubled line three times
  (fdfc125, 966784d, 766997b): the line conflicts for upstream's own pull requests too.
  `crates/victory-gpu/src/shader_cache.rs:87` puts the number into the key of every cached
  translation. On `perf-processing` (5a7d978) the picks of e5243e4, 47f5223, 36df108, ca165e7,
  da45c04 and 8b4ec00 are in and the line still says 10: every cached translation would be taken as
  current. 9 of the 59 conflicts of round four are this line; 12 of today's 77.
- Change:
  1. `lib.rs:30`: set the number to upstream's, 20, so the line's text is upstream's. On every later
     pick that changes it, take upstream's line; never edit it otherwise.
  2. New file `crates/victory-shader/src/fork.rs`: `pub const FORK_TRANSLATOR_REVISION: u32 = 1;`
     with the rule of `lib.rs:20-29` as its comment. `lib.rs` gains `mod fork;` and
     `pub use fork::FORK_TRANSLATOR_REVISION;` away from line 30.
  3. `shader_cache.rs:87`: after the `version {}` bytes, append ` fork {n}` when the revision is not 0.
  4. `apps/victory/src/translate.rs:515` names the constant to bump: name the fork's.
  5. Rule for `AGENTS.md`: a change of this fork to what the translator makes, and every pick that
     does it, bumps `FORK_TRANSLATOR_REVISION`. Upstream's line is upstream's.
- Why two numbers: this fork's translator at upstream's number 20 is not upstream's translator at
  20 (the records' copy; picks left out). A cache moved between the two trees would be taken as
  current with one number [inference: nobody reported doing so].
- Check offline: `./run.sh shaders` says how many came out different (`translate.rs:515` warns when
  the number should have moved). The key folder under `local/cache/shaders` is new.
- A play session should show: nothing by this step itself.
- Risk: a forgotten bump, as today. The helper of step 3 can refuse a pick that touches
  `crates/victory-shader/src/emit` without a change of `fork.rs`.
- Size: 10 lines. Do it before `perf-processing` lands.

### 2. Make the suites green

Tests only, but for `net.rs` and the translator item. The causes and the exact fixes are in
section 7. 13 tests, about 60 lines.

- Evidence: `/tmp/t-gpu.log` and `/tmp/t-hle.log` of 2026-12-04 00:12 (350 passed, 6 failed; 166
  passed, 5 failed), `/tmp/t-shader.log` of 06:02 (415 passed, 1 failed).
- Why first: "the failing set is exactly these" (`AGENTS.md`) is checked by eye today, a new failure
  among 12 old ones is easy to miss, and one test stops the whole run unless skipped by name.
- Check offline: the suites as `AGENTS.md` runs them, without `--skip`; `test result: ok` three times.
- Risk: low. A test fitted to Wine no longer says what Windows does; each fix keeps the Windows
  expectation and names the host difference.

### 3. Hold upstream's pages unchanged, put the fork's words beside them, and pick with a helper

Behaviour unchanged.

- Files taken from `origin/main` as they are: `docs/SETTINGS.md`, `docs/DIAGNOSTICS.md`,
  `docs/BUILD.md`, `docs/RT-PARITY.md`, `update.sh`, `tools/rt-hit-parity.py`. `docs/CONTROLS.md` is
  already identical.
- New file `docs/SETTINGS-FORK.md`: (a) the switches only this fork documents (27 names, section 7),
  moved from the README's "All settings"; (b) the rows of upstream's page that do nothing here (19
  names, section 7). `README.md` links both pages.
- New file `docs/upstream-verbatim.txt`: first line the upstream commit the files were taken at,
  then one path a line. A file on the list is never edited here.
- New script `tools/pick.sh <commit>...`, about 40 lines:
  1. `git cherry-pick -x` the commit.
  2. For each file in conflict that is on the list: `git checkout HEAD -- <file>` (the file is
     already at the later text), or `git rm` when it is neither here nor on the list.
  3. `crates/victory-shader/src/lib.rs` in conflict in one hunk that holds only the version line:
     take theirs.
  4. `README.md` in conflict: keep ours, print the commit's README hunk for a row by hand.
  5. A file of the "ported by hand" list in conflict or touched (`um/residency.rs`,
     `patches/mesa.patch`, `pull.rs`): stop and say so.
  6. Nothing left in conflict: `git cherry-pick --continue`.
- At the start of a round: `git checkout origin/main -- $(tail -n +2 docs/upstream-verbatim.txt)`,
  one commit, and the new upstream commit on the first line.
- `update.sh` is safe for users: it merges `origin/main`, which in a clone of this fork is this
  fork (read: `update.sh`, `UPSTREAM=origin`, `BRANCH=main`). In the owner's checkout `origin` is
  upstream: do not run it there. It calls `./build.sh`, which writes `victory.source` here.
- Evidence and bound: 17 of the 59 conflicts of round four are `docs/SETTINGS.md`; 7 of them clean
  by this alone; with `DIAGNOSTICS.md`, `BUILD.md`, `update.sh` 12; 19 of 59 once the README is
  handled by rule 4 (which keeps a hand step: the row). Today: 9 of 77 without the README.
  Upstream touched `SETTINGS.md` in 32 of its last 73 commits.
- Check offline: replay round four in a throwaway clone: `git worktree add /tmp/r4 40af083`, take
  the files at 842767a, run `tools/pick.sh` over the 26 commits the round took; the count of stops
  is the measure (26 were fitted by hand in the round; expected 5 or fewer [inference]: ba02ef7
  and the picks with a README row).
- Risk: upstream's page names 19 switches that do nothing here. `SETTINGS-FORK.md` says so at its
  top and the README's link names both pages.
- Size: half a day with the replay.

### 4. FSR under upstream's names

Behaviour unchanged for users: the old name stays an alias.

- Evidence: `VICTORY_FSR` is read in 13 files, 20 lines (`apps/victory/src/fsr.rs` 2, `run.rs` 4,
  `host/panel.rs` 2, the five presets, `run.conf.default`, `run.conf.example` 2, `run.sh`,
  `scripts/play.ps1`, `tools/bench-results.sh` 2). Both names mean the same: FSR 4 to the
  `VICTORY_OUTPUT` size, 3840x2160 when unset (`fsr.rs:1-2`; upstream's `fsr_4k.rs`
  `requested_output`). A plain merge drops from 38 to 32 files in conflict with the rename; the
  `host/panel.rs` conflict of cacaae1 goes; the presets' hunks of every later pick apply.
- Change: `git mv apps/victory/src/fsr.rs apps/victory/src/fsr_4k.rs`; `mod fsr` and `fsr::` in
  `apps/victory/src/main.rs` and `run.rs`; the name in the 13 files; `-Fsr4K` in `scripts/play.ps1`
  with `-Fsr` kept as a second parameter. The alias, in `run.sh` after the lines that export
  `run.conf` and the command line (after line 132): if `VICTORY_FSR` is set and `VICTORY_FSR_4K` is
  not, export the new name from the old. README: one line under "Updating".
- The design stays this fork's: `resolution::apply_output` where upstream has `prepare_output` and
  `apply_ui_plane`. 7156c9e still conflicts in three files; that is essential.
- Check offline: `PKG=victory ./build.sh build`; the unit tests of `fsr_4k.rs`;
  `./run.sh play VICTORY_FSR=quality` and `VICTORY_FSR_4K=quality` print the same `Upscaler` line.
- A play session should show: the panel names FSR as before.
- Risk: a user's `run.conf` keeps `VICTORY_FSR=`; the `F1` menu then writes `VICTORY_FSR_4K=` beside
  it and the new name wins. Say so in the README line.
- Size: 2 hours.

### 5. Code and record in separate commits

A rule, no code. Behaviour unchanged.

- Evidence: 75 of this fork's 229 own commits carry code and its record in one commit
  (`AGENTS.md`: "One commit holds one change with its record in `docs/`"). Tested against
  `origin/main`, such a commit conflicts in `docs/ARCHITECTURE-PERF.md`, `AGENTS.md` or
  `.claude/session-summary.md`, which upstream does not have: 0064b66, 84c27eb, 9f11223 and
  f3acf7a conflict as commits and apply clean as code (section 6).
- Change, in `AGENTS.md` "Commits": the code in one commit, the record in the next
  (`docs(record): ...`), README rows with the record. A code commit then can be offered upstream
  as it is, and `git cherry` can tell what upstream took.
- Risk: a code commit without its record for a moment. The record commit follows in the same push.

### 6. Offer upstream what is self-contained

Section 6 has the list with the test of each against `origin/main`. Every piece upstream takes
leaves this fork's diff for good. Smallest first: the test fixes of step 2, `tools/analyze.py` and
`tools/sample.sh`, the pinned pipeline key, the staging blocks, the lock line of `watch.rs`.

### 7. Take upstream's newest 22 commits

- Evidence: upstream stands at 0fd7614 (2026-12-03 22:31 -0600), 22 commits past the local
  `origin/main`. 20 apply clean to `main`; 9b214b7 conflicts in `run.sh` (by its subject the GTT
  warning of 89e407f, see step 8 [inference]) and 69c0e6b in `indirect.rs`. They are fixes: 8b9df40 (`GAME` quoted in
  `run.conf`), 62bb91e, 5b4bfc6, 8f96ba9 (HDR peak by one rule), 2e73e8b, 0c361f6.
- Change: `git fetch origin`, then the procedure of `AGENTS.md`, with step 3's helper.
- Check offline: build, the suites. No measured run is due for fixes outside the frame [inference:
  none of the 20 names a frame path in its subject; read each before the pick].
- Size: 1 to 2 hours.

### 8. `run.sh`: take upstream's memory guard, which is off unless asked

Not behaviour unchanged on PCs of 18 GiB RAM and less: `KEEP_FREE` is 2048 there where 8192 was.

- Evidence: `run.sh` differs from upstream's by 108 lines there and 25 here; 3 of the last 24
  conflicts are it; upstream changed it in 21 commits. The guard was left out as "for 16 GiB hosts"
  (sections 11, 12, 18); since 128cb86 it runs only with `VICTORY_GPU_GUARD=1` or
  `VICTORY_STEAMDECK=1`. This PC has 31,169 MiB (`/proc/meminfo`), over the line of 18,432, so
  `keep_free` stays 8192 here (`run.sh` of upstream, `keep_free=${KEEP_FREE:-$(( total <= 18432 ? 2048 : 8192 ))}`).
- Change: pick 89e407f, 5ea8221, 128cb86, 1cc1cd7 in that order (89e407f applies clean today),
  then 9b214b7 of step 7. Keep `unshare -rnm` under Proton (1ddfa86 stays the user's call), `NOSAM`,
  `stop` and the `victory.source` check: 4 small blocks of this fork's in an otherwise upstream file.
- What it does for this fork's users: nothing known. The two reports from other PCs name 32 GB of
  RAM (issues 13 and 17). The gain is the file's text: `run.sh` is then upstream's but for four
  blocks.
- Check offline: `bash -n run.sh`; `./run.sh play` up to the `Runtime:` line prints no guard line
  and the same `MemoryMax` as before on this PC.
- Risk: low here. The guard's loop does not start unless set.
- Size: 1 hour.

### 9. `run.conf.default` as upstream's, with the rows of absent switches hidden by a list

Behaviour unchanged: the menu shows the same rows.

- Evidence: the file is upstream's minus 19 rows, with `VICTORY_FSR` and four comments reworded
  (`git diff origin/main main -- run.conf.default`). Upstream changed it in 25 commits; it was
  ported by hand in rounds three and four; a plain merge has 8 hunks in it.
- Change:
  1. The file becomes upstream's text (onto the list of step 3). The four reworded comments (frame
     generation's three settings, HDR) move to `docs/SETTINGS-FORK.md`.
  2. New file `run.conf.hidden`: one name a line, the switches not in this tree.
  3. `run.sh`: before `VICTORY_MENU_DEFS` is exported (line 131), write `run.conf.shown` in the
     repository's root (and into `.gitignore`) from `run.conf.default` without the paragraphs
     whose last line names a hidden switch (`awk` in paragraph mode: a row is its comment lines and
     one `NAME=` line, `crates/victory-core/src/menu.rs:27 parse_defs`), and export that path. It
     must lie beside `presets/`: the menu takes the presets' folder from the file's parent
     (`menu.rs:568`). The first-run block (lines 15-34) reads the same file.
  4. No Rust changes: `victory-core` stays identical to upstream's.
- Check offline: the test `every_real_setting_has_a_name_and_a_section` passes on upstream's file as
  it does upstream; `diff <(names of run.conf.shown) <(names of today's run.conf.default)` is
  empty but for the FSR name.
- Risk: a hidden name left on the list after its switch arrives: the row stays hidden. The check of
  section 7's lists (a name on the list that the code reads) catches it.
- Size: 2 hours. Worth it only with step 3; without the helper the file still conflicts in picks.

### 10. `README.md`: upstream's text with one block of this fork's, the rest in `docs/FORK.md`

Behaviour unchanged. The owner's call: it changes what a visitor reads first. Not decided here.

- Evidence: README conflicts in 10 of 59 (round four) and 19 of 77 (today), more than any other
  file. Upstream's README is 258 lines since its split (6b2ab79), this fork's 483 with other
  chapters ("What to expect", "How it runs here", "What has been measured on this card",
  "All settings"). Upstream touched its README in 12 of the last 73 commits.
- Change: `README.md` is upstream's text with one block under the title (what this fork is, the
  cards it is for, the measured frame rate, a link to `docs/FORK.md`); the fork's chapters move to
  `docs/FORK.md` unchanged. Needs steps 3, 4 and 8 first: upstream's text names `update.sh`,
  `VICTORY_FSR_4K` and the guard.
- Bound: 5 of 59 clean by it alone, 6 more together with step 3.
- Risk: upstream's text says things that are not so here (`VICTORY_CARD_PULL` in "Common
  settings", `nosam` on). Each needs a line in the block. Until decided, rule 4 of the helper keeps
  the README this fork's at the price of a row by hand.
- Size: 3 hours.

### 11. The fork's own tests out of the shared files

Behaviour unchanged.

- Evidence: about 1,070 of the 7,400 own lines in shared files are tests in three files.
- Change, each a move of text:
  - `crates/victory-gpu/src/um.rs`: the fork's tests in `mod tests` (line 1922 on, 428 own lines:
    `pages_move_between_ram_and_card_with_their_bytes`, `pages_get_a_copy_on_the_card_and_lose_it`
    and their helpers `card`, `title_range`, `cpu`, `fill`) to `um/tests_fork.rs`, declared
    `#[cfg(test)] mod tests_fork;`. `AGENTS.md` names the card test by path: change it there.
  - `crates/victory-gpu/src/indirect.rs`: the blocks at 3460 (123 lines), 3871 (435) and 4383 (87)
    to `indirect/batch_tests.rs`, beside `bench` and `floor` (lines 4557-4564).
  - `crates/victory-gpu/src/host.rs`: `run_joined` (line 1020, a helper "for tests") and the fork's
    tests after it (1050-1114) to `host/joined_tests.rs`.
  - `crates/victory-gpu/src/descriptor/host.rs`: the two test blocks at 5903 and 6002.
- Bound: `um.rs` 532 own lines to about 100, `indirect.rs` 853 to about 210. 69c0e6b of step 7
  conflicts in `indirect.rs` today; whether in a test block was not read.
- Check offline: the count of passed tests of `victory-gpu` is the same before and after (350).
- Risk: none for the game. A test that reaches private items needs `use super::*`.
- Size: 2 hours.

### 12. The fork's counters and lines behind thin calls

Behaviour unchanged: the same lines in the log.

- Evidence: 2 of the last 24 conflicts are a counter or a taker's name on the line beside
  upstream's change; `watch.rs` has 45 own places of which 26 are one word at a call
  (`guards(Site::X)` where upstream has `guards()`), `draw.rs` has 110 places of which 85 are
  shorter than 5 lines, `host.rs` 80 of which 46 are shorter than 3.
- Change:
  - `watch.rs:1276-1426` (the `Site` list at 1279, `SITES`, the timers, `guard_lock_line` at 1390)
    to a new `watch/lock_line.rs`. The 26 call sites keep `Site::X` until upstream takes the line
    (section 6); after that they are upstream's text.
  - `host.rs`, `Host::frame` (lines 7786-8214): the fork's two blocks at 8016-8088 (the
    `picked_textures` line: 28 fields) to `host/lines_fork.rs` as
    `pub(super) fn picked_textures(five_frames: f64, ...)`; one call stays. The same for the fork's
    part of `late_line` (3587-3595).
  - `host/rtstamps.rs` (566 own lines of 773): the fork's `line`, `queues_line`, `stretches_line`
    and `read` to `host/rtstamps/lines.rs`, beside `tally.rs` and `stretch.rs`.
  - `um/lazy.rs:51-112` (`Who` and the shown counts) to `um/lazy/shown.rs`; the call sites stay.
  - `draw.rs`: the time splits of `heap_textures` (lines 3580, 3591, 4164) into one
    `crate::texture::pass::timed(..)` call each.
- Not to do: do not delete the fields of the `picked_textures` line by a search for their names.
  13 of its 28 fields are never named in the record, but issues 4, 5 and 7 are open and are read
  from the slot and phase times in prose.
- Bound: the places in `watch.rs` 45 to about 17 once upstream has the line; `host.rs` 80 to about
  70; the larger gain is that a pick's hunk in `Host::frame` meets one fork line where 81 are.
- Check offline: build; `diff` of the set of line shapes of a log before and after is out of reach
  without a session; compare the format strings moved, byte for byte, in the diff.
- A play session should show: the same `stats:` fields (`tools/analyze.py` reads `longest_ms`,
  `frame_ms` and the `over` fields).
- Size: 1 day. Lowest of the code steps: do it after 1 to 9.

### 13. The translator crate at upstream's text but for the records' copy (large)

Not behaviour unchanged. Under way on `perf-processing`.

- Evidence: `victory-shader` differs by 2,246 upstream-only lines and 267 own. 23 upstream commits
  to it were left out; `main`'s own change is one commit (f8022f0). 7 of the last 24 conflicts
  are in this crate or its key block in `shader_cache.rs`, besides the 6 of the version line.
  `perf-processing` (5a7d978) holds 14 of the 23; the three repairs of a doubled version line need
  no pick.
- What is left after that branch: 8aec563, the translator part of 2039e43, 1704446, c7b4e1e,
  e7e7bb4, a5afe77 (the native BVH64 pointer and the native variants). They need their host side
  (`host/node_test.rs`, `memory.rs`, `device.rs`): issue 21 says taken half, host and shader no
  longer agree. Ray tracing is off on this PC, so no run here can judge them.
- Steps: (1) land the round with step 1; (2) list `git diff origin/main -- crates/victory-shader`
  after it: it should be the records' copy and the six commits above; (3) take the six with their
  host parts in a round of its own, tested by someone who plays with ray tracing on (issue 17's
  reporter has an RX 6900 XT), or leave them and put `emit/node_probe.rs` and `emit/intersect.rs` on
  the "behind by choice" list of the helper.
- Size: (3) is 2 to 3 days with a tester. Not for today.

### 14. One rounding for the translated multiply-add

Not behaviour unchanged: changes translated code. See test 13 of section 7. With the next bump.

### 15. The stale pages

- `docs/CHANGES-FROM-UPSTREAM.md` is of 2026-12-02 ("about 160 commits of its own"; the session
  summary notes that it says the menu is not here). The counts of section 2 come from six
  commands; put them in `tools/divergence.sh` and let the page hold the script's output and the
  prose.
- `docs/PLAN.md`, "Might be worth a look": the rows of issues 3, 6 are closed issues
  (`gh issue list`: 3, 6, 14, 18 closed); issues 15, 16, 21 have no row.
- `README.md` "How it runs here (2026-12-02)" is two days of runs behind section 18's figures.
- `run.conf.example` is current (0ce5fb0) but is a second way to a `run.conf` beside the first-run
  block of `run.sh` (lines 15-34), which copies `run.conf.default`. It is a file only this fork
  has and cannot conflict: leave it. It cannot become a preset without a change of upstream's
  `VICTORY_PRESET` row, whose choices name the presets (`menu.rs:564-577`).

## 5. The essential differences, and where their seams are

Not to be aligned. For each: what a pick meets, and how to keep that small. The rule for all of
them: upstream's file keeps its name and its order of functions; this fork's larger pieces live in
files upstream does not have; no shared file is split.

| Design of this fork | Where | What a pick meets | Seam |
|---|---|---|---|
| Page moves by frame swap, copies on the card | `um/residency.rs` (1,029 own of 1,715), `um.rs` `placing`, `patches/mesa.patch` | every upstream change of the mover (5 commits) | ported by hand, as `AGENTS.md` says; on the helper's stop list. Do not keep upstream's mover beside it: a clean pick into dead code hides a port that is due |
| No `pull.rs` | absent | 6 commits left out | on the stop list. `VICTORY_CARD_PULL` rows hidden (step 9) |
| The stretch onward, who wanted a page | `um/lazy.rs` | 1 upstream commit since the base | step 12 moves the counts; `want_as` (lines 261-285) stays |
| Texture passes on a thread | `texture/pass.rs` (own file), `draw.rs` `join` (791-851), `heap_textures` | 00e353f, a2c8b12 | already its own file; the call in `join` stays |
| The texture queue's handed order | `descriptor/host.rs` `edit_wait`, `texture_slots_wanted` (293 own) | 00e353f | essential; upstream's index by due frame does the same job another way. One of the two should go upstream or be dropped here after one run that compares them [inference: section 10 measured this fork's only] |
| The packed index of the view heap | `draw.rs` `HeapRanges` (574-666) | 3c3c20e (`VICTORY_HEAP_SPAN_INDEX`) | the same: two answers to one problem. Could move to `draw/heap_ranges.rs` only if upstream splits too |
| Joined parts in one call | `host.rs` `run_joined`, `preludes_sent`, `submit` 4617-4638 | 294219a (`VICTORY_PARTS_ONE_CALL`) | both do it; this fork's is on by default since 552c9f0. Upstream's 9f41d4f (step 7) changes theirs again (its subject: "drop the one_call guard that is always None"). Take upstream's name and code and keep this fork's default, in one round with one run |
| The batched clamp | `indirect/batch.rs` (719 own), `indirect/merge.rs` | 1 upstream commit | own files mostly; `indirect.rs` after step 11 |
| The records' copy | `records.rs` 888-1014, `emit/lower.rs` `records_copied` | 34b9685, e09d42e, 18eab93 | small; `perf-processing` has the port (d48a983) |
| `nosam` off | `run.sh` 3 lines | each `run.sh` pick near it | offer `NOSAM=0` upstream (section 6); the default is then one word |
| FSR's output path | `resolution.rs` `apply_output`, `fsr_4k.rs` | 7156c9e | essential after step 4; 23 own lines in `resolution.rs` |

Where both designs could sit behind one switch: the one-call submit (take upstream's switch name),
the view heap's index (`VICTORY_HEAP_SPAN_INDEX` upstream, the packed index here), the texture
queue's order. Each is a round with one measured run, not a job for today.

## 6. What this fork can offer upstream

Tested against `origin/main` (1152b9c): the code part of each commit alone, its record files left
out, picked in order onto a copy of upstream's tree.

| # | Piece | Commits | Applies to upstream | What would have to change |
|---|---|---|---|---|
| 1 | The test fixes of section 7 | to be written | the tests are identical upstream | nothing; they fail there for the same reasons under Wine |
| 2 | `tools/analyze.py`, `tools/sample.sh` | 9f11223 | clean | the README row; `analyze.py` reads this fork's `longest_ms` fields only where a log has them |
| 3 | RADV's pipeline key pinned, and its hash the same under any git | 0064b66, 0e9a395 | clean, in this order | `RADV_BUILD_ID` in `setup.sh:16` needs upstream's own id and the hash of upstream's patch (`radv_compiler` prints it). `-Dradv-build-id` is Mesa's own option (`deps/mesa/meson.options:756`) |
| 4 | The newest GE-Proton by version | a9ab027 | clean | nothing |
| 5 | Staging blocks that stay 120 s and are 16 MB | 84c27eb, 0b3ecee | clean, in this order | upstream to judge the RAM it holds (issue 9: 2.2 to 2.8 GB in play); the gain measured here is stalls 13 to 3 on a drive (section 15) |
| 6 | The audio DSP's convolutions | 337661e, e942fb1 (JoshuaO22, pull request 19) | `dsp.rs`, `convolve.rs`, `tools/dsp-ir.py` clean (upstream has not touched `dsp.rs` since the base); 1 hunk in `run.sh` | the author's to offer; the `run.sh` hunk is the `VICTORY_DSP_DUMP` line |
| 7 | `run.sh` stops on a binary older than the checkout, with a desktop notification | c03dc54 (`tools/built.sh`, `build.sh`, `run.sh`) | `build.sh`, `tools/built.sh` clean; 1 hunk in `run.sh` | two offers: `stop` (the notification) first, 3 lines of `run.sh` changed; then `victory.source`. Tried on GNOME only (session summary) |
| 8 | `NOSAM=0` | 50c0d97 | 3 hunks in `run.sh` | rewrite on upstream's line `export RADV_PERFTEST=...nosam`: one `if`. Default stays upstream's |
| 9 | The guards' lock by who takes it; a fault makes its page before the lock | c51443a, 70575d5 | 1 hunk in `watch.rs`, 1 in `um/lazy.rs` | port onto upstream's `guards_timed`. Upstream measured this lock itself (ba02ef7: 3,027 to 907 ms a minute), so the line has a reader there. 70575d5's figures: waits 3.3 to 0.21 ms a frame (section 14) |
| 10 | `VICTORY_ONWARD_MB`, 64 MB where 1 GiB | 116c143, 5ca839f | 2 hunks in `um/lazy.rs` | depends on this fork's `Who` counts (95953f2), which conflict in `draw.rs`, `host.rs`, `um.rs`. Offer the constant alone: about 10 lines by hand. Figures of section 15: a copy taken away holds the driver's lock 0.05 ms where 1 |
| 11 | The driver's lock by who takes it | c1f60c8 | `patches/mesa.patch` 20 hunks | not offerable as a commit: a patch of a patch. By hand in upstream's Mesa tree; only if upstream asks |
| 12 | libdeflate for DirectStorage; the SSE2 `memcmp` | f3acf7a (kroeeee-eeee), df9d93d (PedroRBC) | clean | not this fork's to offer: their authors' |

Not on the list:

- The frame-length fields on the `stats: clock` line are not on `main`: `host.rs:665` prints
  `idle_ms`, `busy_percent`, `idle_behind_us_ms`, `stood_ms`. They are on `perf-processing` since
  today (e68f3af, 42 lines of `host.rs`; 5d159ee for `tools/analyze.py`). Against `origin/main`
  e68f3af conflicts in `host.rs`, and 5d159ee needs `tools/analyze.py` (piece 2) first: an offer
  after a port of the one hunk.
- `tools/session-fps.sh` is upstream's (a570d04 is a pick).
- The glass switches named in the cache key only when set: upstream names them always; the change
  there would give every upstream user new keys.

Order: 1, 2, 4, 3, 5, 8, 7, 9, 10. Each as a branch off `origin/main` with the code commit alone
(step 5 of section 4 makes that the normal case).

## 7. Code health

### The 13 failing tests

All 13 tests, and the code they test, are the same at the merge base and in `origin/main`
(`git show 37bb30f:<file>`, `git show origin/main:<file>`): none is from this fork's changes.

| # | Test | Why it fails | Kind | Fix |
|---|---|---|---|---|
| 1-3 | `victory-hle` `gameinput::tests::a_host_pad_feeds_the_one_pad_which_never_goes`, `keys_feed_the_keyboard_and_the_stand_in_pad`, `pc_kbm_maps_pc_style_keys_and_smooths_mouse_look` | `gameinput/mouse.rs:40-43`: `native_input()` is on unless `VICTORY_NATIVE_INPUT=0`. Then `State::poll` (`gameinput.rs:933-1033`) builds the stand-in pad from `mouse::read_native()` and `keyboard_events::held_axes()` and never reads the fake host's keys or mouse; the tests expect the other branch (`merged(fallback(&keys), mouse)`, line 1037). Got an empty pad, 0.0 for 1.0, buttons 0 for 8192 (`/tmp/t-hle.log`) | a wrong expectation of the test's surroundings | `mouse.rs:40`: first line `if cfg!(test) { return false; }` with a comment. Check before building: run the test binary there is with `VICTORY_NATIVE_INPUT=0`; the three should pass [inference until run] |
| 4 | `victory-hle` `net::tests::only_loopback_is_reachable` | "ws2_32.dll lacks WSAConnectByList" (`net.rs:1126`). Wine's `ws2_32.dll` of GE-Proton11-16 exports `WSAConnect`, `WSAConnectByNameA`, `WSAConnectByNameW` and no `WSAConnectByList` (its export table, read here). The test allows one absent name (`NEWER_WINDOWS_ONLY`, line 1115) | a Wine difference, and a real fault behind it: `net.rs:323` calls the host's function through `host!`, which panics when it is absent (`files.rs:27-37`). A title call with only loopback candidates would end the game [inference: no log shows the title calling it] | `net.rs:323`: look the function up with `crate::host::function`; absent, return 0 (the call failed). Add the name to the test's list |
| 5 | `victory-hle` `xgamesave::tests::a_kept_blob_past_the_link_limit_is_copied` | `xgamesave.rs:1161`: the 1,024th hard link is expected to fail. The prefix is on btrfs (`stat -f local/prefix`), which allows more | a Wine difference; the code under test (`xgamesave.rs:297`, link or else copy) is right | at 1161: `let Err(full) = ... else { eprintln!("skipped: this file system allows more than 1024 links"); return; };` |
| 6-7 | `victory-gpu` `indirect::tests::host_list_reuses_and_grows_scratch_across_submissions`, `host_list_window_executions_need_no_barrier_of_their_own` | They assert the scratch buffer's tracked state is `INDIRECT_ARGUMENT` (512) after a clamp; got 0 (`/tmp/t-gpu.log`). `indirect.rs:51-60 around` returns `Around::Named` when the list has enhanced barriers, and `clamp_into` (lines 503-519) notes the state only for `Around::States`. This host has enhanced barriers (the value 0 can come no other way after a clamp that succeeded) | a wrong expectation on hosts with enhanced barriers | `indirect.rs:2881`: `let args = if list.list.precise().is_some() { D3D12_RESOURCE_STATE_COMMON } else { D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT };` and the same value in the assertion at lines 3308-3311. The rest of both tests then runs on the card, which it does not today: watch for a second failure behind the first |
| 8-10 | `victory-gpu` `watch::many_askers_tests::holes_are_known_until_the_runtime_tells`, `no_mapping_is_lost_between_askers`, `watch::tests::what_is_left_alone_is_no_known_hole` | `watch.rs:1874 placeholder` asks `NtQueryVirtualMemory` for class 7 (`MemoryRegionInformationEx`). Wine answers `STATUS_INVALID_INFO_CLASS` for it: its `NtQueryVirtualMemory` handles `MemoryBasicInformation`, `MemoryWorkingSetExInformation`, `MemoryMappedFilenameInformation`, `MemoryRegionInformation`, `MemoryImageInformation` and its own classes (`dlls/ntdll/unix/virtual.c`, lines 6088-6153 of master, read 2026-12-04; GE-Proton's own tree was not read). So `placeholder` is always false, no hole is `held` (`watch.rs:2681-2684`) and none is published. Test 8 asserts `placeholder` itself (line 4762); test 10 that three holes are known (3639); test 9 that the bits answered once (4940) [inference for 9: by the same path] | a Wine difference, without a cost in play: the diagnostics runs `play-20261202-170019` and `-195019` count 0 questions about holes a frame in 232 and 224 lines, and 280 view ranges a frame answered by their bits | at the top of each of the three: make a placeholder, ask `super::placeholder` of it, and return with a printed "skipped: this host cannot tell a placeholder" when it says no. A helper `fn host_tells_placeholders() -> bool` in `watch::tests` |
| 11 | `victory-gpu` `watch::tests::the_rest_of_the_one_asking_has_a_number_of_its_own` | `watch.rs:3834`: `writes(p, .., false)` gives `None` for fresh write-watched memory. Not settled by reading. The other write-watch tests pass, so `GetWriteWatch` works. What is left: `refused_as_view` (`watch.rs:749`) finds a bit of `PROTECTED` or `VIEWS` at that address. The test before it that takes memory (`other_memory_at_a_guarded_address_keeps_its_protection`, line 3710) guards three blocks and frees them; Wine may hand the same address out again [inference] | not determined | run it alone: `--exact watch::tests::the_rest_of_the_one_asking_has_a_number_of_its_own`. Passes alone: a bit left by the earlier test; clear the blocks at the start of this test (`title_memory_freed(p, 0)` after the `VirtualAlloc`). Fails alone: print `GetLastError` after `GetWriteWatch` in `kernel_written` |
| 12 | `victory-gpu` `descriptor::tests::views_die_with_their_resource` (ends the run) | It hands `0x7777_0000` in as a resource (`descriptor.rs:1754`). `create_srv` goes to `record` (1110), `records::describe` (`records.rs:706`), `kind` (690-700), `resource::buffer_bytes` (`resource.rs:3152`), which reads the address as a `Resource`: an access violation. Every other test of the module hands in null | a wrong test, since the first commit (3d99785) | `let resource = crate::resource::test_buffer(64);` (`resource.rs:3961`), and compare with `resource as usize` at lines 1756, 1757, 1760. Then take `--skip` out of `AGENTS.md` |
| 13 | `victory-shader` `emit::valu_tests::legacy_multiply_adds_fuse_their_product_and_flush_their_sources` | Not what the record assumed. `/tmp/t-shader.log` of 06:02 is from `perf-processing` at 5a7d978, which has ca165e7, and still fails: "hardware: v_mad_legacy_f32 case 0", got 0, wanted 0xa8800000. Case 0 is the single rounding of a fused multiply-add. `lower.rs:5820 fmad` emits DXIL `FMad`; dxil-spirv makes it `GLSLstd450Fma` and marks it `NoContraction` only with `dx.precise` (`deps/vkd3d/subprojects/dxil-spirv/opcodes/dxil/dxil_arithmetic.cpp:55-71`); Mesa 26.3.1 reads that as `ffma_weak` (`deps/mesa/src/compiler/spirv/vtn_glsl450.c:155`) and splits one that may be contracted into a multiply and an add, to fuse again later where it sees fit (`src/compiler/nir/nir_opt_algebraic.py:419-420`); one that may not be contracted becomes `ffma` on this card (line 423; `has_mad32` is false from GFX 10.3 on, `src/amd/common/ac_gpu_info.c:335`). The translator writes no `dx.precise` (no metadata attachment in `emit/bitcode.rs`) | a real difference from the console on this driver, shown for the test's program: the product is rounded before the add. `v_fma_f32` goes the same way (`lower.rs:13372`, "FMad lets the driver fuse"). How many of the game's programs come out split, and what that does to a picture, is not known | today: in the test, skip case 0 on "hardware" when the result is the twice-rounded 0, with a line naming Mesa's split, as WARP is skipped at line 2512. For good (step 14): attach `dx.precise` to the `FMad` call in `fmad`: the metadata kind and one attachment record per call in `emit/bitcode.rs`, about 100 lines, a bump of the fork's revision, one measured run (the driver can then no longer split where it gained from it [inference]) |

That is 6 and the one that ends the run in `victory-gpu`, 5 in `victory-hle`, 1 in
`victory-shader`.

### Switches read in the code and documented nowhere here

Method: every `VICTORY_[A-Z0-9_]+` in `crates/**/*.rs` and `apps/**/*.rs` outside comment-only
lines, against `README.md`, `run.conf.default` and `presets/`.

- 334 names are read in Rust code, 39 in the scripts. 84 are in the README, 58 in
  `run.conf.default`, 19 in the presets.
- 249 names read in code are in none of the three. Upstream is the same: 329 names in its code, 78
  in its `docs/SETTINGS.md`. They are diagnostics (`VICTORY_WHY_*` 20, `VICTORY_AMBIENT_*` 11,
  `VICTORY_NATIVE_*` 11, `VICTORY_PROBE*` 6, `VICTORY_CAPTURE*` 5, test and bench switches).
  Of the 249, 6 are in upstream's `docs/DIAGNOSTICS.md` and other pages, which step 3 brings.
- The ones that are this fork's own and are in neither README nor `run.conf.default`:

| Switch | Read at | In `docs/` |
|---|---|---|
| `VICTORY_ONE_EXECUTE` | `victory-gpu/src/host.rs:1660` | the record only |
| `VICTORY_RECORDS_COPY` | `victory-gpu/src/records.rs:898` | the record only |
| `VICTORY_INDIRECT_MERGE` | `victory-gpu/src/indirect/merge.rs:56` | the record only |
| `VICTORY_INDIRECT_BATCH_WIDE` | `victory-gpu/src/indirect/batch.rs:91` | the record only |
| `VICTORY_CLAMP_SCAN` | `victory-gpu/src/indirect/batch.rs:95` | the record only |
| `VICTORY_BATCH_FINAL` | `victory-gpu/src/indirect/batch.rs:134` | nowhere |
| `VICTORY_DXCOMPILER` | `victory-gpu/src/indirect/floor.rs:139` (tests) | the record only |
| `VICTORY_DXIL_LISTING` | `victory-gpu/src/indirect/floor.rs:2754` (tests) | nowhere |

  The first six change what a frame does and belong in `docs/SETTINGS-FORK.md`.
- The fork's 22 own names in code: the 8 above and `VICTORY_CARD_DIRTY_SCAN`, `VICTORY_DSP_DUMP`,
  `VICTORY_DSTORAGE_LIBDEFLATE`, `VICTORY_DSTORAGE_ORDER`, `VICTORY_DSTORAGE_WAKE`, `VICTORY_FSR`,
  `VICTORY_LATE_MOST`, `VICTORY_ONWARD_MB`, `VICTORY_PAGE_AUDIT`, `VICTORY_PAGE_COPIES`,
  `VICTORY_PAGE_READS`, `VICTORY_TEXTURE_KEEP`, `VICTORY_THIN_URGENT`, `VICTORY_TITLE_VRAM_MB` (all in
  the README).
- In a script only: `VICTORY_WINE_VIEW_TREE`.

### Switches documented and read nowhere

- None. Every name in `README.md`, `run.conf.default` and `presets/` is read in the code or in a
  script. `run.conf.example` names nothing that is not read.
- In `run.conf.default` and not in the README: `VICTORY_KEEP_GPU_WRITTEN`.
- Documented here and not in upstream's `docs/SETTINGS.md` (27, the content of `SETTINGS-FORK.md`):
  `VICTORY_ARROWS_DPAD`, `VICTORY_BENCH`, `VICTORY_CARD_DIRTY_SCAN`, `VICTORY_DSP_DUMP`,
  `VICTORY_DSTORAGE_LIBDEFLATE`, `VICTORY_DSTORAGE_ORDER`, `VICTORY_DSTORAGE_WAKE`,
  `VICTORY_FIDELITYFX_FRAMEGEN_DEBUG`, `VICTORY_FSR`, `VICTORY_HDR`, `VICTORY_HDR_NITS`,
  `VICTORY_KEYS_FILE`, `VICTORY_LATE_MOST`, `VICTORY_LSFG_V1_BRIDGE`, `VICTORY_MESH_ONE_DIM`,
  `VICTORY_ONWARD_MB`, `VICTORY_PAD_EFFECTS_LOG`, `VICTORY_PAGE_AUDIT`, `VICTORY_PAGE_COPIES`,
  `VICTORY_PAGE_READS`, `VICTORY_SHADER_OPT`, `VICTORY_TEXTURE_KEEP`,
  `VICTORY_TEXTURE_ROOM_CAP_PERCENT`, `VICTORY_TEXTURE_ROOM_PERCENT`, `VICTORY_THIN_URGENT`,
  `VICTORY_TITLE_VRAM_MB`, `VICTORY_UPSCALER`. 13 of them are switches upstream's code reads too.
  Upstream documents 8 of those on no page (`VICTORY_ARROWS_DPAD`, `VICTORY_KEYS_FILE`,
  `VICTORY_LSFG_V1_BRIDGE`, `VICTORY_MESH_ONE_DIM`, `VICTORY_PAD_EFFECTS_LOG`,
  `VICTORY_TEXTURE_ROOM_CAP_PERCENT`, `VICTORY_TEXTURE_ROOM_PERCENT`, `VICTORY_UPSCALER`) and 2 only
  in `run.conf.default` (`VICTORY_HDR`, `VICTORY_HDR_NITS`): an offer of rows.
- In upstream's `docs/SETTINGS.md` and not in this tree (19, the content of `run.conf.hidden`):
  `VICTORY_BAKE_SOURCES_ONLY`, `VICTORY_BVH_LOOKAHEAD`, `VICTORY_CARD_PULL`,
  `VICTORY_CARD_PULL_BATCH`, `VICTORY_CLUSTER_GUEST_LOADS`, `VICTORY_FSR_4K`, `VICTORY_GPU_GUARD`,
  `VICTORY_GPU_GUARD_PERCENT`, `VICTORY_HEAP_SPAN_INDEX`, `VICTORY_LATE_FENCE`,
  `VICTORY_PAGE_ADAPTIVE`, `VICTORY_PAGE_MOVE_MB`, `VICTORY_PAGE_PASS_MS`, `VICTORY_PARTS_ONE_CALL`,
  `VICTORY_RAM_GUARD_STALL`, `VICTORY_RECORD_PLACES`, `VICTORY_RECORD_RANGES`, `VICTORY_STEAMDECK`,
  `VICTORY_UNIFORM_GUEST_LOADS`. `perf-processing` brings several of them; steps 4 and 8 five more.

### The clean-ups the session summary names

- The thread that makes pages ahead of a first touch (7c7e524, `watch.rs:1789 make_ahead`): do not
  take it out as a clean-up. It is not idle: in `play-20261204-002052` the last `lazy pages:` line
  counts 66,228 pages touched by the title and 39,097 "beside those", which is this thread's count
  (`um/lazy.rs:492 touched_ahead`): 37 % of the pages made at a touch. Without it they are made in
  the fault (up to 15 a fault, as before 7c7e524) or each by a fault of its own. The record says the
  thread gained nothing for the fault's wait (section 9, line 591); it does not say what its
  removal costs. A removal is a change with a run.
- The measuring-only fields of the `picked_textures` line: step 12 moves them; see there why not
  to delete by name.

### Warnings

- The build of `main` for round four printed no `warning` line (`/tmp/build-1204.log`, 00:12: the
  game and the test binaries of four crates).
- Clippy was not run and cannot be judged by reading 256,000 lines. `Cargo.toml:55-61` warns on
  `clippy::all` and lets three lints through "until the newer code is tidied".

### Scripts

`run.sh` 248 lines, `setup.sh` 293, `build.sh` 52, `env.sh` 58. Little is doubled:

- The `WINEDLLOVERRIDES` string is written twice, `build.sh:19` and `run.sh:110`, and `AGENTS.md`
  tells the test run to set it "as `run.sh` sets it". Put it in `env.sh` as `UM_DLL_OVERRIDES` and
  use it in both. Both lines are upstream's text too: offer it, do not change it here alone.
- `stop` and `source_id` are in `tools/built.sh`, sourced by both scripts: no doubling.
- The test command of `AGENTS.md` (Wine, the overrides, a memory scope, `--test-threads=1`) is not a
  script. `tools/test.sh <crate>` of 10 lines would make "the suites are green" one command, and is
  the place for `VICTORY_NATIVE_INPUT=0` should test 1-3's fix be the variable.

## 8. Looked at and rejected

| Idea | Why not |
|---|---|
| Split `host.rs` (10,269 lines) into modules | Upstream holds it whole and changed it in 22 commits since the base. Git does not follow moved code into another file: every later pick of a moved function is a hand port. A split is worth it only as upstream's own change |
| Keep upstream's `um/residency.rs` and `pull.rs` in the tree, compiled out, so their picks apply | Dead code; and a pick that applies clean to dead code hides that `residency::tick` here needs the same change by hand (0b3d415) |
| `patches/mesa.patch` as upstream's patch plus a patch of this fork's on top | Upstream changed the patch in 3 of 213 commits; 1 of 59 conflicts. The pinned key's hash (`radv_compiler`, `setup.sh:157`) is taken from the diff against Mesa's `HEAD`: a second patch layer risks a new hash and ten minutes of pipelines for every user |
| `#[track_caller]` in `watch::guards()` so the 26 call sites read as upstream's | The line would name takers by file and line, not by what they do, and needs a table keyed by caller address. Offering the line upstream (section 6, 9) removes the difference at its source |
| A hide list for menu rows in `victory-core/src/menu.rs` | `victory-core` is identical to upstream's today. The filter in `run.sh` (step 9) does it without a Rust line |
| Remove the measuring fields of `picked_textures` | Issues 4, 5 and 7 are open and are read from them |
| Remove `make_ahead` as a clean-up | 37 % of pages made at a touch go through it (section 7) |
| Rename `tools/built.sh`, move `AGENTS.md` | Fork-only files cannot conflict |
| A `merge=union` driver for the version line or the settings table | Two version lines after a union are a build error, which upstream met three times |
| Merge `origin/main` instead of picking | 38 files, 158 hunks today; `AGENTS.md` rules it out by design, and the mover and `pull.rs` cannot both stand |

## 9. How the figures were made

- All `git` commands on `main` and `origin/main` were read-only. Trial trees were built in a clone
  under `/tmp/vx-sim` (`git clone --no-checkout`), where upstream's newest `main` was also fetched.
- A commit "alone": `git merge-tree --write-tree --name-only --merge-base=<c>^ <base> <c>`.
- An alignment: an index made from the base's tree, the aligned files replaced by the blobs of the
  commit's parent, `git write-tree`, `git commit-tree`, then the same test. For the version line:
  the base's `lib.rs` with its one line replaced by the parent's.
- Order: before a commit's test, the earlier commits of the round that touch its conflicting files
  were merged into the trial tree where they applied clean.
- Own lines: `git blame -w --line-porcelain main -- <file>`; a commit counts as upstream's when it
  is an ancestor of the merge base or carries a `cherry picked from commit` line that names a commit
  of upstream's history. Function names are the last `fn` line above; inside `mod tests` they name
  the test or helper.
- An offer's code part: a tree with only the commit's files outside `docs/`, `.claude/`,
  `AGENTS.md`, `README.md`, `reports/`, picked onto `origin/main` in a worktree under `/tmp`.
- Switch lists: a Python scan of the frozen checkout, and `git grep` on `origin/main`.
- Test failures: `/tmp/t-gpu.log`, `/tmp/t-hle.log`, `/tmp/t-core.log`, `/tmp/t-loader.log` (the
  round-four check of 00:12) and `/tmp/t-shader.log` (06:02, another agent's run of
  `perf-processing`). No test was run for this report.
- Wine's `ws2_32.dll` exports: the PE export table of
  `~/.steam/steam/compatibilitytools.d/GE-Proton11-16-x86_64/files/lib/wine/x86_64-windows/ws2_32.dll`.
- Wine's `NtQueryVirtualMemory`: https://gitlab.winehq.org/wine/wine/-/blob/master/dlls/ntdll/unix/virtual.c

## 10. What could not be determined

- Why `watch::tests::the_rest_of_the_one_asking_has_a_number_of_its_own` fails: two candidates and
  the run that tells them apart are in section 7.
- Whether tests 1 to 3 pass with `VICTORY_NATIVE_INPUT=0`, and whether tests 6 and 7 pass to their
  end once the first assertion is fitted: read, not run.
- Whether GE-Proton11-16's Wine differs from Wine's master in `NtQueryVirtualMemory`: its source
  was not read; the failing assertion agrees with master.
- What the twice-rounded multiply-add changes in a picture, and what `dx.precise` on it costs.
- Whether the title ever calls `WSAConnectByList`.
- Whether upstream would take any offer: no pull request of this fork's has been sent there. Its
  README announces a private rewrite, which bounds how long merging matters at all.
- Whether upstream's own tests fail as these 12 do: upstream documents `cargo test` on Windows for
  one benchmark (`docs/DIAGNOSTICS.md:53`) and has no CI in the tree; where it runs its suites is
  not written down.
- Clippy's findings.
- How many of round four's 26 picks the helper of step 3 would have let through untouched: the
  replay named there was planned, not run. The per-commit counts of section 3 are its bound.
