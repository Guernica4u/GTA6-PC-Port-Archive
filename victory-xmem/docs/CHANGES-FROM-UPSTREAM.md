# What changed from upstream

This fork and [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) share
their history up to commit `37bb30f`. Since then this fork has about 160
commits of its own and has taken about 50 from upstream and from one other
fork. Upstream has moved on by about 130 commits in the same time, and most of
those are not here.

This page gives the differences in broad lines, as of 2026-12-02 (this fork at
`9f11223`, upstream at `32b136e`). The detail, with every measured run, is in
`docs/ARCHITECTURE-PERF.md`.

## Why the two differ

Upstream is developed on an RX 9070 XT. This fork is developed on an RX 7900
XT, one generation older, and only keeps a change after a measured run on that
card. Some of upstream's changes do nothing here or cost frame time here, so
`main` is never merged with upstream's `main`. Changes are picked one by one.

## Where the game's memory lives

This is the largest difference. Both projects share the game's memory with
the graphics card and both move pieces of it between RAM and the card while
the game runs. The code that does the moving is no longer shared.

- Memory moves between RAM and the card in the driver's own copies between
  fixed frames, a batch of pages at a time (`docs/DESIGN-UM-PAGE-MOVES.md`).
  The kernel's moves that this replaced stalled every thread for 20 to 47 ms
  on this card.
- A page the card reads gets a copy on the card and keeps its place in RAM.
  The processor keeps reading and writing the page where it always was, and
  taking the copy away again costs no copying (`docs/DESIGN-UM-COPIES.md`).
  Upstream has added copies in the other direction, for the processor's reads
  of the card (`pull.rs`). That part is not here, because here the processor
  reads RAM.
- A page the card writes stays in RAM once the processor has come back to it.

## Textures

- The pass that brings textures up to date runs on a thread of its own
  (`docs/DESIGN-TEXTURE-PASS.md`). It used to share a time allowance with the
  threads that record a frame, and textures appeared 1.6 s late on average.
- Host copies of textures are made on a separate thread, and a new texture no
  longer waits for the sweep that looks for idle ones.
- A write guard that the game keeps breaking is left open for a while before
  it is set again, up to 256 frames.

## Sending a frame to the card

- The parts of a joined submission go to the card in one call.
- The descriptor heap's records are read from a copy in the card's memory by
  default.
- RADV's `nosam` mode is off by default (`NOSAM=1` turns it on). The picture
  flickers less without it. Upstream's `run.sh` turns it on.
- Twelve commits come from
  [RDNA-proton-line](https://github.com/kroeeee-eeee/RDNA-proton-line): cheaper
  compares and scans on the recording and submitting threads, DirectStorage
  serving its oldest batch first, and four fixes. They took about 1 ms off a
  frame in the one run that compared them.

## Driver and build

- RADV's pipeline cache key is pinned (`RADV_BUILD_ID` in `setup.sh`). A
  rebuild of the driver keeps the prepared pipelines unless the Mesa version
  or the shader-compiling part of the patch changed. Upstream prepares all
  pipelines again after every driver rebuild, about ten minutes.
- The RADV patch carries the copy on the card
  (`VK_MEMORY_ALIAS_REPLICA_BIT_RADV`) and the batched page moves.
- FSR 4 upscales to the `VICTORY_OUTPUT` size in this fork's own way
  (`VICTORY_FSR`). Upstream has since built its own FSR and interface plane
  handling, which is not taken because the two overlap.
- The newest GE-Proton is found by version number.

## Measuring

Most of this fork's own commits are measurement and record.

- `tools/sample.sh` and `tools/analyze.py` measure a run. `AGENTS.md` says how
  a change is built, checked, run and recorded.
- Floor tests time single mechanisms on the card without the game
  (`crates/victory-gpu/src/indirect/floor.rs`).
- The log has counters added here: first touches of pages by kind, page
  copies given and taken away, and how the game orders its queues.
- `docs/PLAN.md` lists what was tried and dropped, each with its figures, and
  `docs/tried/` keeps the patches.

## Audio

- The audio DSP's convolutions are computed (`crates/victory-hle/src/modules/dsp/convolve.rs`).
  Upstream passes short ones through five times louder and hard-clipped, and
  gives silence for the rest. So radio and police chatter and phone callers
  came out as the clean voice, without their speaker filter, and reverbs were
  dry.
- The layout of the responses was read from the game's own (`VICTORY_DSP_DUMP=1`,
  `tools/dsp-ir.py`, 49 responses from one session on 2026-12-03). Partition
  `p` is the 2048-point FFT of the window `[s_(p-1), s_p]` of the response,
  bins 0 to 1023 interleaved, then a block that starts with `0xfffface1`.
  Each window's second half matched the next one's first half in all 49
  (correlation 0.990 to 1.000).
- What they are: one radio/phone speaker (a band-pass, about -36 dB below
  300 Hz, +13 to +18 dB from 600 Hz to 4 kHz, under -40 dB above 6 kHz),
  short rooms and car interiors of 0.04 to 0.5 s that upstream also passed
  through, and reverbs of 0.6 to 2.2 s that upstream left silent.
- Cost: 0.051 ms a block (of 21.3 ms) for the longest response, 103
  partitions, under Wine on this machine. About 25 streams were open at once
  early in the session: about 1.3 ms of every 21.3 ms on the game's audio
  thread [inference: from the time per stream].

## Defaults that differ

| Setting | Here | Upstream |
|---|---|---|
| `VICTORY_PAGE_COPIES` | on | does not exist |
| RADV `nosam` | off | on |
| `VICTORY_RECORDS_COPY` (records read from a copy on the card) | on | does not exist |
| F1 menu | not present | on |

The settings in `run.conf.example` are the ones this fork is measured with,
except FSR, which the example sets to `performance` and the runs to `quality`.
Upstream ships a `run.conf.default`, which this fork does not have.

## What upstream has that this fork does not

Looked at and left out, each for a reason given in the record (sections 9 and
11 of `docs/ARCHITECTURE-PERF.md`):

- The in-game settings menu on F1 and the panel entries for it.
- AMD frame generation.
- The switches for level of detail, culling and the RAGE 9 engine distances,
  and the pillarbox setting.
- Upstream's copies for processor reads of the card (`pull.rs`) and their
  tuning.
- `VICTORY_LATE_FENCE`. It speeds up one kind of wait between queues that
  this game does not make, as counted here.
- Native pipeline variants, the replay comparison, and a change that maps all
  lazily bound memory to the card at once.
- `run.sh` changes for PCs with 16 GB of RAM, and one that starts the game
  outside its own namespaces under Proton.

Taken from upstream so far: build and setup fixes, pipeline handling, card
memory and texture eviction changes, several picture fixes (beaches shaded
black, indoor dust and smoke, phone-camera photos), pad and mouse fixes,
`VICTORY_WARM=0` and `VICTORY_SKIP_INTRO=1`. Each keeps its author in the
commit log.

## Keeping up with upstream

When upstream has moved, its new commits are listed and each is tested alone
against `main`. What to take is decided in groups, picked with
`git cherry-pick -x`, built, tested and run once on the usual route. What was
taken and what was skipped is written into the record with the reason. The
steps are in `AGENTS.md` under "Other people's changes".
