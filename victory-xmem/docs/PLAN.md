# Where the work stands

A short overview of what the research of 2026-12-02 found, what has been done since, and what is left, in order.
The figures and the reasoning are in `docs/ARCHITECTURE-PERF.md` (section 10), `docs/RESEARCH-VICTORY-PERF.md` and
`docs/RESEARCH-UNIFIED-MEMORY-STACK.md`. Keep this file to one screen: change a row when its state changes.

## What the research found

- The card is the limit, not the CPU: busy about 98 %, the host waits about 14 ms of a 33 ms frame for it.
- A frame is about 12,000 small draws and dispatches that run one after another, so the card's extra units sit idle
  (board power 57 %). Each piece is longer than the console's: translated shaders wait for memory 3.4 to 3.8 times as
  often.
- No single change gives a large gain for the mean frame. The bounded candidates add up to roughly 5 to 10 ms of
  33 ms, several of them by inference.
- Where title memory lives barely moves the mean frame (0.7 to 2.6 ms). What it costs is hitches: a title thread that
  touches a moving page waits 20 to 42 ms.

## Done

| What | State | Where |
|---|---|---|
| The two research reports | written, citations not checked line by line | `docs/RESEARCH-*.md` |
| RADV's pipeline cache key pinned | built, checked: a Mesa rebuild kept the key | `setup.sh` `RADV_BUILD_ID` |
| Counters: first touches by read or write, the audit of card writes, scopes of our own passes | built, one run (`play-20261202-170019`) | `docs/ARCHITECTURE-PERF.md` section 10 |
| Who writes pages on the card through the window | read in source: DirectStorage, and one fill of zeros | the same section |
| The audit's gap (writes it was not told of) | closed and run (`play-20261202-192011`): of 1,473 pages on the card the CPU reached, the card changed none | `um::window_written` |
| The passes over textures picked by index on a thread of their own (in place of the texture cache on the card, which the record does not carry) | built, one run (`play-20261202-191006`): textures 74 ms late where they were 1.6 s; the walk's frame time the same, the drive's 2.5 ms more | `docs/DESIGN-TEXTURE-PASS.md`, `crates/victory-gpu/src/texture/pass.rs` |
| A look leaves a broken write guard open for a while (`inplace::follow_texture`) | built, two runs (`play-20261202-194149`, diagnostics `play-20261202-195019`): guards set 27 times less often on the walk and 3 times less on the drive; the walk's preparing back to 4.7 ms a frame from 5.9; the drive's unchanged | `docs/ARCHITECTURE-PERF.md` section 10 |
| A copy on the card beside a page's own memory; a page the card writes stays in RAM once the CPU came back to it | built, two runs (`play-20261202-203523`, `play-20261202-204700`): the longest touch wait 3.4 ms on average where 30.7 was, none in 22 of 25 windows; moving 7.0 s in two minutes where 11 to 24 were; the walk's frame time the same. The drive's 36.8 ms at 9,000 draws of the second run was variance: 34.8 in the third (`play-20261202-211919`), where the touch wait was 14.0 ms. `written_to_shown` did not rise: the 68 ms was one line taken in the menu (23.5 to 45.9 ms without such lines, 33.0 before) | `docs/DESIGN-UM-COPIES.md` |

What the run showed:

- Of 1,986 audited pages on the card that the CPU reached, 8 were changed there: writes of ours the audit was not
  told of. With those told, the second run found none in 1,473.
- 3,396 pages of pool 15 were left out: DirectStorage wrote them while they were on the card.
- Pool 15's bouncing pages are read first (2,252 of 3,095); pool 7's are written first (806 of 811).
- The CPU reads the card at 27 MB/s with plain loads, 437 MB/s with streaming loads.
- Our own placed copies and joints take 0.13 ms of card time a frame; clamp passes 0.57 ms.

## To do, in order

| # | What | Targets | Fidelity | State |
|---|---|---|---|---|
| later | The drive's preparing (6.4 ms a frame against 4.3 before the texture thread) | the drive's 1.3 ms a frame | none | accepted by the user. Read and tried: it is not the bytes (0.2 ms), and holding a slot back while a DirectStorage request is on its way to its texture moved 13 slots a frame and no figure of the frame (`docs/tried/stream-uploads.patch`). Not read: what the other 65 slots a frame uploaded before a write are |

## Might be worth a look

Each needs reading or one count before anyone builds; the issue has what is known and how to go about it.

| What | Why it might pay | Issue |
|---|---|---|
| The rule that lets texture copies go from 80 % of the card's budget on | the bursts of late textures on the drive are its waves | #2 |
| Title memory the card reads that sits in RAM (pools 7 and 15) | looked at, section 13 of the record: pool 15 is not where the card is sent (one buffer use in 9,000). Pool 7 is, for data the CPU writes each frame: 0.3 to 1.4 ms a frame by the floor [inference], and nothing designed would take it away for less than it costs. The tables' false marks of pool 7 are out (`play-20261203-170336`: no figure of the frame moved). Nothing more proposed | #3 |
| The 65 slots a frame on the drive uploaded before a write | the drive's 1.3 ms a frame of preparing | #4 |
| A pass upload copies every level; the skip for unchanged levels is lost at `unstage` | 9.5 MB of texture bytes a frame on the drive | #5 |
| Who holds the guards' lock on the drive | 6.3 ms a frame of all threads waiting for it | #6 |
| Single slots of 30 to 60 ms on the texture pass thread | textures queued behind them | #7 |
| Run lengths of mesh executions; what the direct queue records while a compute run is out | would reopen two dropped items | #8 |
| 1.6 GB of staging blocks kept in RAM for 56 MB in use | RAM on a 30 GB PC. Since issue 18 the blocks stay 120 s on purpose (2.2 to 2.8 GB in play): made in play they stalled every GPU memory call | #9 |
| How far a shader reads past a root view's address | half of the pages shown to the card (1,300 to 1,600 a second on the drive) are covered by that 64 MB stretch alone; bursts of 300 such pages fill the kernel's pool and stall every GPU memory call for up to a frame, 45 times on a drive (section 15 of the record) | #20 |

## Dropped

| What | Why |
|---|---|
| Resolved records in the card's copy of the descriptor heap | sized on the floor (`floor_records`): 0.18 microseconds a waiting dispatch with the skipped lines cached, 0.81 if both probes miss; 0.1 to 0.67 ms a frame for one to two weeks, a retranslation of every pipeline and the risk of a wrong texture |
| Indirect mesh draws as state-template executions | tried on the floor (`floor_mesh`): a template execution costs 0.55 microseconds and 0.04 a record, today's 0.195; it wins from 3.5 records on, and the game's runs are 2.25 long on average. Open again only if a count of runs by length shows most in runs of 8 and more |
| The title's compute queues on a host compute queue | two queues overlap in full on the floor (`floor_queues`), but the title's queues take turns: 13 compute runs a frame, each started by the direct queue and 12 of them waited for by it (`play-20261202-213857`). Weeks of work on the whole submit path for what is left of 2.7 ms |
| Holding a texture's upload back while a DirectStorage request is on its way to its memory (failed attempt, do not build again) | run `play-20261202-215841`: 13 slots a frame on the drive, 12 fewer repeat uploads of 78, preparing and frame time unchanged. Kept as `docs/tried/stream-uploads.patch` |
| Title memory off the card to give the textures room (`VICTORY_TITLE_VRAM_MB=1536`; failed trial, do not repeat) | run `play-20261202-221522`: 6 to 7 ms a frame more (the card read pool 1 from RAM), and the textures filled the 2.5 GB and hit their line again within the drive |
| Fewer full waits of our own | the run: 0.13 ms a frame |
| Pages kept on the card by touch kind | fits pool 7 only; pool 15's pages are read first, at 27 MB/s |
| All title memory in VRAM, or all in RAM | about 5 GB too much for the card; or the card pays PCIe latency after every barrier |
| userptr, the kernel's own buffer moves, sparse binding | each waits for all GPU work, was measured at 20 to 47 ms stalls, or is the call the mover already makes |
| Sampling title textures in place | not shown possible on this card's tiling |

## Not measured yet

- What a title mesh draw's 1.56 microseconds is made of (decides 5 and how far 4 reaches the draws).
- How much of the 12 ms of compute is the translation's and how much the title's (sizes 4).
- Context rolls a frame.
- DirectStorage's CPU time and its share of late textures.
