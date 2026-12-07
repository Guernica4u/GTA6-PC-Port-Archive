# Where the Rust core spends processor time, and what of it can be made cheaper

Status: research, 2026-12-04, read against `main` in the frozen checkout (`crates/...:line` below are its
lines). Nothing was built and no game was run. What was done: the source read, the logs under `local/run`
and `local/perf` counted, Wine's and the kernel's source read, and six small native programs timed on this
machine. It builds on `docs/RESEARCH-WEAK-POINTS-AND-OPPORTUNITIES.md` (branch `research-weak-points`, "the
weak-points report" below) and does not repeat it.

Conventions:

- A run is `play-YYYYMMDD-HHMMSS`. "The two runs" are `play-20261204-002052` (go 23:22:26 UTC) and
  `play-20261204-002810` (go 23:29:56, `VICTORY_KEEP_HOST_BUFFERS=1`). "The 15 runs" are the weak-points
  report's comparable set. Walk and drive are the first and second half of a run's seconds.
- "Computed here" is a figure taken from the logs for this report; section 8 says how. "Timed here" is a
  native program on this PC (Ryzen 7 7800X3D, kernel 7.3.5, rustc 1.98.1, `-O -C target-cpu=x86-64-v3`, one
  thread held on one core with `taskset`, the PC otherwise idle); section 8 has each program's core.
- `[inference]` marks what was neither measured nor read in source.
- A new switch is named here without its prefix (`LIST_THREADS`): `xtask`'s test fails on a prefixed name
  in a Markdown file that no Rust source reads (`xtask/src/switches.rs:45`). The prefix is added when the
  switch is built.

## 1. In short

1. **The mean frame is not waiting for our processor time.** The card stands without work 0.13 to 0.22 ms a
   frame on the walk and 0.73 to 0.91 ms on the drive; 0.11 to 0.21 and 0.50 to 0.63 ms of that while our
   submitting thread is at work (`stats: clock`, the two runs). That is the most any change to the submit
   side can give the mean frame here. What is left for list translation and the title together is 0.02 and
   0.2 to 0.3 ms.
2. **New: nine tenths of that idle time is one thing, and it is periodic.** Every 1.5 s the submitting
   thread waits until the card has run everything in the air, then walks the table of title textures to let
   idle host copies go (`host.rs:4494-4498`, `resource::let_go_idle`). The walk takes 6.1 ms on the walk and
   14.7 ms on the drive, 22 to 36 ms at the longest (1,206 looks in the 15 runs). Over 368 intervals of 5 s
   the card's idle time behind our thread is 3.7 ms plus 1.46 times the walk's time, correlation +0.90. In the
   one log with every frame, 35 of the 38 walk seconds with such a full wait hold a frame of 50 ms and more
   (12 of the 26 without). It is the first change of section 4.
3. **Thread priorities ask for nothing under this runtime.** The hard limit for nice is 0 on this PC. With
   it GE-Proton11-16's wineserver applies a priority only to a thread that lowers itself to 8 or under; the
   process runs in the class above normal (base 10), so "below normal" is 9 and is left out, and "lowest" is 8
   and maps to nice 0. Every thread of the game runs at nice 0. The one affinity call in the tree is an empty
   function in Wine.
4. **`rep movsb` has a weak case on this processor, measured.** When the destination lies 1 to 15 bytes
   after the source modulo 4,096 it copies 4.7 GB/s at every size where it does 57 to 130 otherwise; 16 to 31
   bytes halve it. A loop of 32-byte loads and aligned stores has no such case; it is within 6 % of the
   instruction at its best and 1.2 to 3 times faster up to 4 KiB.
5. **The Rust paths the logs name are already lean.** A translated list call costs 0.72 to 0.81 microseconds
   and does not rise in slow seconds; the texture look is its digest and a cold read; hashing, allocation and
   the report lines are not on a frame's path. What is missing is measurement: no log has processor time per
   thread, the submit thread's time is split only in the diagnostics build, and DirectStorage's line is
   compiled out of a release build.

The ten changes, in order (section 4 has each in full):

| # | Change | Bound | Changes behaviour |
|---|---|---|---|
| 1 | The sweep on a thread of its own, without the full wait | one frame of 50 ms and more every 1.5 s; 0.15 / 0.55 ms a frame of card idle | yes |
| 2 | The submitting thread's time split in every build, the sweep timed | none itself; splits 2.8 / 5.3 ms a frame nothing names | no |
| 3 | A sampler of every thread's processor time and run-queue wait | none itself; decides 7 and 8 | no |
| 4 | DirectStorage's 5 s line at `info` | none itself; the only figure for zone loads | no |
| 5 | The safe copy as a loop of 32-byte loads and aligned stores | at most the copies' 1.4 / 2.4 ms a frame over all threads; copies up to 4 KiB 1.2 to 3 times faster | no |
| 6 | The sweep's walk in parts, the table's lock let go between | waits for the table up to 17.5 ms on the texture pass | no (same choices) |
| 7 | Priorities that reach the kernel: the limit said at start, one run with the class normal | unknown; nothing is applied today | yes |
| 8 | A switch for the number of list threads | unknown; 10 threads carry 1.5 cores of work | only when set |
| 9 | Residency candidates only on the ticks that use them | 3 ms of processor time a second | no |
| 10 | `memcmp` 32 bytes a step | 1.2 to 1.6 times on compares of 128 bytes and more; no counted load today | no |

## 2. The per-frame budget

Milliseconds a frame unless said. The two runs give a range.

| Thread or stage | Walk | Drive | Source |
|---|---|---|---|
| Frame | 31.1 | 35.2 to 35.4 | `stats: frame`, 24 lines a run |
| **List threads** (10), translating, all together | 48.1 to 48.6 | 51.2 to 53.2 | `list::thin` line, every second |
| calls; microseconds a call | 65,700 to 66,500; 0.72 to 0.74 | 65,300 to 66,700; 0.77 to 0.81 | the same |
| lists; pieces of 1,024 words | 212; 425 to 428 | 210 to 211; 420 to 427 | the same |
| submitted lists found waiting and moved ahead | 7.4 to 7.5 | 8.0 to 8.3 (19.6 at the most) | the same (`VICTORY_THIN_URGENT`) |
| one list thread | 5 to 6 (4 to 6 over 24 lines) | the same | diagnostics run `play-20261202-195019`, `list calls by thread` |
| **`victory-submit`**, inside the line's jobs | 22.6 | 26.0 to 26.4 | `stats: sender busy_ms` |
| standing for the card (256 lists in the air; the sweep's wait) | 14.8 to 15.3 | 14.6 to 14.9 | `stats: clock stood_ms` |
| preparing | 4.9 to 5.1 | 6.5 to 6.7 (13.1 at the most) | `preparing_ms` |
| of it: refreshes of title buffers | 1.45 to 1.51 for 0.11 MB | 2.03 to 2.13 for 0.12 MB | `copy_ms`, `copy_mb` |
| of it: waiting for the heaps' records | 1.30 to 1.32 | 1.17 to 1.20 | `port_journal` line |
| of it: detile and hash of textures | 0.07 to 0.09 | 0.26 to 0.27 | `texture_ms` |
| of it: heap buffer passes | 0.0 | 0.0 | `heap_buffer_ms` |
| the rest: the submission lock, flights, the sweep, sending, landing, presents | 2.8 | 5.2 to 5.4 (11.0 at the most) | computed here: `busy_ms` less `stood_ms` less `preparing_ms` at the frame lines |
| of it: the sweep's look for textures | 0.13 (6.1 ms a look) | 0.32 (14.7 ms a look) | 5 s line, the 15 runs |
| its processor time, user and kernel | 7.1 | 10.0 | diagnostics run `-195019`, `thread 740 submitted` (Wine's thread times) |
| **`victory-relay`**, landing | 1.14 to 1.28 | 0.87 to 1.13 | `the relay per frame` |
| **Heaps' records** (`victory-heap-sync`, `victory-records`): slots told; takings; ms taking | 169,000; 16.1; 0.55 to 0.56 | 172,000 to 176,000; 17.3 to 17.7; 0.59 to 0.60 | `port_descriptors` |
| title slots told; changed | 265,500 to 265,800; 42,600 to 44,300 | 273,900 to 275,100; 37,100 to 39,100 | `records` |
| **`texture pass`** | 4.8 to 5.2 in 1.5 to 1.6 passes | 10.7 to 11.1 in 2.7 passes | `picked_textures pass_ms`, 5 s |
| of it: fingerprints (165 / 290 to 330 looks) | 1.1 to 1.2 | 2.0 to 2.1 | `phase_ms`, second value |
| of it: compare with the source; stage the read | 0.73 to 0.76; 0.61 to 0.64 | 1.8 to 1.9; 1.9 to 2.05 | fifth and seventh |
| Texture refreshes, all threads | 2.15 to 2.28 | 4.25 to 4.33 | `stats: refresh all_ms` |
| Guards' lock, waits of all threads | 0.02 to 0.06 | 0.12 to 0.17 | `the guards' lock`, "our write through the kernel" |
| Pages made; in the driver's mapping call | 3.4 to 4.2; 0.06 to 0.07 | 15.4 to 15.6; 0.60 to 0.96 (one call 144 ms) | the same line's tail |
| `page residency`, a tick of 200 ms | 0.84 a tick: 0.14 a frame's time | the same | timed here, a stand-in (section 8) |
| Audio DSP, a block of a stream | 0.04 to 0.10 a block of 21.3 ms | the same | timed here; 0.058 under Wine (record, section 16) |
| DirectStorage's 8 workers | not known | not known | its line is `debug` (`dstorage.rs:837`) |
| The title's own threads | not known | not known | nothing counts them |
| Card idle; of it behind our submitting thread | 0.13 to 0.22; 0.11 to 0.21 | 0.73 to 0.91; 0.50 to 0.63 | `stats: clock` |

Read with it:

- The threads of ours that a line counts run about 2 of the 16 logical processors on average: lists 1.5 to
  1.6, submit 0.2 to 0.3, texture pass 0.15 to 0.3, the relay 0.04 (the rows above over the frame's time).
  The records' helpers, the wide threads and DirectStorage are not counted. The average does not say what
  happens in a burst; nothing in any log does (section 6).
- The pools that can run in play: 10 list threads (`list/thin.rs:42`), 8 DirectStorage workers
  (`dstorage.rs:47`), 4 wide (`shadow.rs:292`), 5 + 5 + 3 helpers (`jobs.rs:148`, `:158`), 2 for uploads ahead
  (`texture/ahead.rs:206`): 37. Beside them 10 pipeline workers, idle in play (`pipeline/make.rs:752`), and
  about 20 single threads.

## 3. What was found, by area

### 3.1 The sweep on the submitting thread

What the code does:

- `Host::submit` calls `sweep()` before a submission counts as started (`host.rs:4483-4499`). With flights in
  the air it does so once 1,500 ms have passed since the last, after `self.settle(WHY_SYNC)`: a wait until
  nothing flies. The comment gives the reason: before presents were sent ahead there was a moment with
  nothing in the air at every present; "one is made for the sweep".
- `sweep()` (`host.rs:361-380`) runs at most once a second: `pool::room`, `pipeline::trim_library`,
  `shadow::let_go_idle`, `texture::let_go_idle`, `resource::let_go_idle`.
- `resource::let_go_idle` (`resource.rs:2464`) holds the table of title textures (`textures()`) for its
  whole length. While the card has room it looks at 8,192 textures a look or returns early. Near the card's
  line it walks every texture with a host copy (`sweep_members`), takes each one's lock and reference
  counts, sorts the idle ones and decides by block (`resource.rs:2548-2640`). That is the drive: the room line
  reads 92 % of the budget there.
- Its time is on the 5 s line: "N looks for textures to let go, X ms each, the longest Y" (`host.rs:7961`,
  counters `resource.rs:2677-2679`), since the start.

What the logs say (computed here):

| | Walk | Drive |
|---|---|---|
| Looks in two minutes, each of the 15 runs | 75 to 88 a run, one every 1.5 s | |
| A look, mean over the 15 runs | 6.1 ms (591 looks) | 14.7 ms (615 looks) |
| A look, by run | 1.9 to 9.3 ms | 11.1 to 18.0 ms |
| The longest look of a run | 22.0 to 35.8 ms | |
| The look's time in 5 s | 6 to 30 ms | 38 to 59 ms |
| Card idle behind our thread in 5 s | 14 to 40 ms | 69 to 95 ms |
| Correlation of the two over a run's 5 s intervals | +0.83 to +0.96 in each of the 15 runs | |

- All 368 intervals together: idle behind us in 5 s = 3.7 ms + 1.46 x the look's ms, correlation +0.90. The
  50 intervals with under 5 ms of look have 8.7 ms of idle; the 115 with 50 ms and more have 99.1 ms.
- So the look, with the wait before it, is about nine tenths of the time the card stands idle behind our
  thread (53.9 ms in 5 s on average, 3.7 without it).
- The wait itself is on the line `submissions sent ahead`: "for a synchronous submission or present 0.0
  (0.9 ms)". Its count rounds to 0.0 a frame; its time is 0.5 to 1.6 ms a frame in 81 of the 199 lines of
  `-002052`, 28 to 33 ms in such a second. A second with one has `stood_ms` 0.6 to 1.5 ms higher.
- In the one log with every present (`play-20261203-155525`, frame generation without the proxy):

| `-155525` | Walk | Drive |
|---|---|---|
| Frames of 50 ms and more | 57 | 159 |
| Of them followed by another 1.48 to 1.64 s later | 60 % | 45 % |
| The same after any frame; in windows as wide at seven other delays | 13 %; 11 % | 33 %; 40 % |
| Seconds with a full wait; of them with a frame of 50 ms and more; their longest frame at the median | 38; 35 (92 %); 62.7 ms | 18; 17 (94 %); 74.7 ms |
| Seconds without; with such a frame; longest frame at the median | 26; 12 (46 %); 45.9 ms | 45; 39 (87 %); 77.5 ms |

- Of the 215 intervals between consecutive frames of 50 ms and more, 27 are 1.5 s and 8 are 1.6 s; the
  bins from 1.0 to 1.4 s hold 1 to 4 each.
- On the walk the long frames are the sweep's. On the drive long frames are too dense to separate by their
  spacing; the looks are there every 1.5 s and take twice as long.
- It fits what the weak-points report found and did not explain: a long frame is followed by a short one
  (16.9 ms at the median), and in seconds with a long frame the card stands idle. A present waits in the line
  behind the wait and the look, and the next frame was ready.
- Under the cap the card is often idle at a submission, so the sweep runs without the wait; a second with a
  full wait is a heavy one. `play-20261203-215039`: 35 such seconds of 832, 31 % of them under 28 fps where
  5.8 % of the others are; the look's time is 57 ms in 5 s intervals with a second under 28 fps and 33 ms in
  the others. That is a coincidence in heavy seconds, not a measured cause.
- The record met this walk once as a lock (section 9: "about 7 ms a walk, 26 ms at the longest, some 0.6
  walks a second") and took new textures out of its way. That it runs on the submitting thread behind a full
  wait is not in the record.
- Another machine: issue 11's tester (RX 7900 XTX, Ryzen 7 5700X3D, card busy 55 to 70 %) ran a build with a
  switch `SWEEP_NO_SETTLE` beside one for retiring and the detail switches: 24.5 to 27.5 fps, preparing 13.5
  to 10.1 ms. The three cannot be told apart in that report, and the code is not in this tree or in
  `origin/main`.

Why the wait is not needed for safety, by the code's own rules [read in source, not tried]:

- What the sweep lets go is held by nothing else: a window copy with `Arc::strong_count == 1` and one
  reference on its buffer (`shadow.rs:955-957`), a staging buffer no list holds (`texture.rs:831-832`), a host
  copy held by its resource alone, no list and no slot (`resource.rs:2356-2363`), each idle for 4 frames and
  the idle time. A list holds what it names until it is reset, and a flight's lists are reset 128 submissions
  after they landed (`host.rs:416`, `BURY_LAG`).
- `host::retire` drops an object only when every submission begun or in the line has finished and 128 more
  (`host.rs:393-433`).
- The recording and list threads and the texture pass already run beside the sweep and take the same
  locks. Only the submitting thread's own preparing does not, because it is the same thread.
- One place drops at once: `texture::let_go_idle` drops a staging buffer under the table's lock
  (`texture.rs:830-840`). Its comment gives the rule above. It is the place to read again before the change.

### 3.2 The submit side otherwise

- `victory-submit` serves one line for all queues (`queue/behind.rs:291`, `:354`). A job's time is
  `busy_ms`. It stands 14.6 to 15.3 ms a frame because 256 lists are in the air (`host.rs:2700`,
  `VICTORY_LATE_MOST`): it is ahead of the card, by design.
- On the drive the frame follows what it does besides standing (computed here, the two runs, per second):
  `busy_ms` less `stood_ms` is 7.4 to 7.8 ms on the walk, 11.4 to 11.5 on the drive, 18 to 19 at the 95th
  second, 22 at the most; correlation with the second's frame time +0.73 to +0.77 on the drive, +0.24 to
  +0.28 on the walk. On the walk the frame follows the calls (+0.71 to +0.80).
- Half of that is not split in a release build. At the frame lines, the rest beside preparing is 2.8 ms on
  the walk and 5.2 to 5.4 on the drive (11.0 at the most), and it follows the drive's frame time at +0.87 and
  +0.95 where preparing does at +0.87 and +0.66 (12 lines a half; computed here). The split exists only under
  `diagnostics` (`host.rs:6582-6639`, the line at `:6665`). The last diagnostics run (`-195019`, 2026-12-02)
  read: lock 1.2, flights 0.8, records and sweep 0.65, asking 0.1 to 0.4, steps 3.5 / 5.5, heaps 1.2 / 1.9,
  sending 0.5 / 0.75 ms. It has no part for landing (`land()` resets about 210 host lists a frame,
  `host.rs:3394`, `list.rs:312`) nor for presents and signals.
- `ExecuteCommandLists`: 18.2 to 18.5 calls a frame with 21 joints; full waits 86 to 88 on the walk, 102 to
  104 on the drive; prelude transitions 920 and 1,040 to 1,050 (`ExecuteCommandLists calls per frame`). These
  are the card's cost, not processor time of ours.
- The flush of ranges at a submit is the driver's (`patches/mesa.patch`, `radv_amdgpu_um_flush`). In the
  trace of `play-20261203-211406` the submitting thread has 80 flushes over the trace's threshold, 1,276 ms
  together, 47.5 ms at the longest (`local/perf/wine-trace-20261203-201408.log`, counted here). Issue 20 has
  it; nothing here adds to it.
- The relay lands 17.6 to 18.3 flights a frame in 0.9 to 1.3 ms and waits 29 to 33 ms for the card. Nothing
  to gain.
- The heaps' records: the lane waits 1.2 to 1.3 ms a frame for a round that was asked for at the title's
  submit in 17.1 of 18.1 preparings (`port_journal`). A round compares 265,000 to 275,000 told slots and
  works on 37,000 to 44,000 changed ones. No part of it is timed alone; change 2 would show if it grows.

### 3.3 List translation

- The title's call writes words (`Front::put`, `list/thin.rs:93`); every 1,024 words go to the list threads
  (`hand_over`, `:131`). A recording is run by one thread at a time (`Recording::run`, `:264`).
- Locks in it: per piece one take of `WORDS`, of the recording's `inner` and of `READY`, and a wake
  (`:138-151`); the worker takes `READY` and `URGENT` (`:361-371`). That is 430 pieces a frame, not 66,000
  calls. Per call there is no lock and no allocation in `translate` (`:875-900`).
- A call is 0.72 to 0.81 microseconds on average. It does not rise in slow seconds: 0.74 to 0.90 in the
  slowest eight seconds of each of the two runs (one second at 1.89) against 0.77 to 0.81 for the drive's
  mean. Over the 15 runs 0 to 3 seconds a run reach 1.2 and more.
- What a call's time is made of is not known. `State::bind` (`draw.rs:1872`) does the tables, the user
  words and the root views, then calls the host list; the host's own recording (vkd3d-proton, RADV) is inside
  the same 0.72 microseconds. No log and no profile splits ours from theirs. Section 6 has the measurement.
- The threads are evenly and lightly used: the six busiest take 4 to 6 ms each of a 33 ms frame
  (`-195019`). Ten threads carry 1.5 cores of work.
- Latency: 7 to 8 lists of 212 a frame are submitted while still waiting for a thread, up to 19.6 in a
  second. The submitting thread stands at the first of them. So translation is sometimes behind, by a few
  lists.
- The idle part of the card that is not behind our submitting thread is 0.02 ms a frame on the walk and 0.2
  to 0.3 on the drive. It is the bound for faster translation and for the title together.

### 3.4 Preparing, the texture pass, guards, pages, residency

- Preparing: the rows of section 2. `copy_ms` is 1.5 to 2.1 ms for 0.11 to 0.12 MB: it is not copying. The
  diagnostics run named it: asking the write watch and the guards (0.15 / 1.10 ms in 7 / 23 askings), waits
  for the guards on the drive (6.2 ms a frame over all threads then; issue 6 took that to 0.21). Nothing new.
- Texture pass: the thread is bounded at 4 ms a pass and is not on the frame's path. A look is 6.3 to 7.5
  microseconds (`phase_ms` over the looks). Timed here, the parts of a look of 48 KiB: zero fill 0.6, copy 0.8
  (3.5 with the source out of the cache), all-zero test 0.07, digest 3.5 microseconds. No fat: section 5.
- Its long calls are phase 6 (36 to 48 ms, issue 7) and waits for locks: the host slot's up to 33.8 ms, the
  table of title textures up to 17.5 ms on the drive (`longest_lock_wait_ms`). The table is held by the
  sweep's look: changes 1 and 6.
- Guards: all waits together are 0.02 to 0.17 ms a frame. Closed by section 14 of the record.
- Pages: 15.5 a frame on the drive, 0.6 to 0.96 ms in the driver's call, one call of 144 ms. The driver's and
  the kernel's (record, section 15).
- Residency: a tick loops over every page of every pool (149,280 pages of 64 KiB here: 9,330 MB paged, 3,113
  MB on the card, `page residency:` line) and builds four lists that four ticks of five drop
  (`um/residency.rs:1034-1139`). Timed here on a stand-in of that size: 0.84 ms a tick with the lists, 0.07 ms
  looking only. So upstream's 0b3d415 saves about 0.77 ms on four ticks a second: 3 ms of a background
  thread's time a second.

### 3.5 DirectStorage and the audio DSP

- DirectStorage: 8 workers at priority -1 (`dstorage.rs:537`). Their figures (`busy_workers`,
  `bcpack_workers`, `waiting`) are a `tracing::debug!` (`dstorage.rs:837`), and a release build logs nothing
  under `info` (`crates/victory-core/src/logging.rs:14`). No play log has a line of it, the diagnostics logs
  included (their filter was `info`). So what a zone load costs our processors is not known.
- Audio DSP: one block is two FFTs of 2n points and a product for each partition
  (`dsp/convolve.rs:168-217`). Timed here: 96 microseconds for 103 partitions of 1,024, 39 for 20, 36 to 46 for
  blocks of 512; the two FFTs alone are 31 to 72 microseconds, so they are most of a short response's cost. A
  block is 21.3 ms of sound. With 25 streams that is 1 to 2.4 ms of every 21.3 ms on the title's audio thread
  [inference for the count of streams, as the record's]. It is not on the frame's path.

### 3.6 Copies and compares

`rep movsb` (`safecopy.rs:31`) against a loop of 32-byte loads and aligned stores (the first and last 32
bytes as they lie, the destination on 32 bytes between), GB/s, timed here. The skew is (destination - source)
modulo 4,096; the source starts a page.

| Size | Method | Skew 0 | 1 and 8 | 16 | 32 | 48, 63, 65 | 64 | 2,048 |
|---|---|---|---|---|---|---|---|---|
| 8 bytes | `rep movsb` | 2.8 | 0.3 | 0.5 | 2.8 | 2.8 | 2.8 | 2.8 |
| 8 bytes | the loop | 3.9 | 3.9 | 3.9 | 3.9 | 3.9 | 3.9 | 3.9 |
| 64 bytes | `rep movsb` | 21.5 | 1.8 | 4.2 | 22.7 | 20.8 to 22.3 | 22.3 | 22.3 |
| 64 bytes | the loop | 28.7 | 28.1 | 28.5 | 28.7 | 28.5 to 28.7 | 28.7 | 28.7 |
| 256 bytes | `rep movsb` | 35.4 | 3.4 | 11.6 | 36.3 | 25.3 to 25.5 | 36.1 | 36.1 |
| 256 bytes | the loop | 107.7 | 110.5 | 101.1 | 100.1 | 92.2 to 97.4 | 98.3 | 93.6 |
| 4 KiB | `rep movsb` | 128.2 | 4.8 | 57.5 | 121.3 | 114.9 to 122.8 | 121.6 | 133.6 |
| 4 KiB | the loop | 154.4 | 108.0 | 108.2 | 155.2 | 153.6 | 153.6 | 154.4 |
| 64 KiB | `rep movsb` | 75.7 | 4.7 | 50.2 | 75.3 | 54.9 to 60.9 | 76.7 | 75.6 |
| 64 KiB | the loop | 73.8 | 74.6 | 75.0 | 74.7 | 67.4 to 75.2 | 74.8 | 74.9 |
| 1 MiB | `rep movsb` | 64.1 | 4.7 | 47.4 | 63.6 | 52.4 to 56.1 | 64.5 | 65.0 |
| 1 MiB | the loop | 63.3 | 64.0 | 64.0 | 63.2 | 60.1 to 63.8 | 63.3 | 63.0 |
| 4 MiB | `rep movsb` | 33.1 to 60.1 | 4.7 | 47.2 | 29.5 | 16.4 to 17.3 | 32.0 | 33.3 |
| 4 MiB | the loop | 63.6 | 64.0 | 64.3 | 63.8 | 58.2 to 64.2 | 63.8 | 63.2 |

- The weak case of issue 15, draft 2, is real here and narrow: skews 1 to 15 (1, 4, 8, 12 and 15 timed) run
  4.7 GB/s at every size from 4 KiB. An 8-byte copy takes 27 ns there where 2.9. Skews 16 to 31 cost half.
  A skew that is no multiple of 32 costs a quarter from 256 bytes up. At 4 MiB every skew from 32 on costs
  half and more.
- The loop is within 6 % of the instruction where that is at its best (64 KiB and 1 MiB at skews that are
  multiples of 64; 61.3 against 65.0 GB/s at the worst, 1 MiB with the source 1,000 bytes into its page), and
  1.2 to 3 times faster from 8 bytes to 4 KiB. A plain loop of unaligned stores was timed too: it is up to a
  quarter slower than the instruction at skews 32 to 256 from 4 KiB to 1 MiB, so the destination is to be
  aligned. glibc's `memcpy` reads as the aligned loop does.
- Whether the game's large reads sit there cannot be seen offline. The read buffers come from mimalloc
  (`port_heap.rs:182`), whose blocks of 48 KiB and more start on a multiple of their size in a page of their
  own [inference: from its layout, not read here], and textures start on 64 KiB. Then the skew is 0, or a
  multiple of 16 for the third window of a fingerprint (`texture.rs:1978`).
- Small copies into locals (`memory.rs:743`, `:755`, `:942`, `:1798`, `um/lazy.rs:160`, `:192`: 8 bytes each)
  have any skew that is a multiple of 8: 1 in 512 hits skew 8 and 2 in 512 skew 16 or 24 [inference: evenly
  spread addresses].
- How many copies a frame there are is not counted. Their time over all threads was 1.43 ms a frame on the
  walk and 2.41 on the drive in the diagnostics run (`move_ms`, `-195019`), for 4.3 and 12.8 MB: 3.0 and 5.3
  GB/s. That rate is far under the table's, and reads of the card through the bus are in it (a hundredth of
  memory's speed, `texture/action_memory.rs:151`), so it does not show the weak case.

`memcmp` (`apps/victory/src/memcmp.rs:72`, SSE2) against a 32-byte form and glibc's, equal buffers, timed here:

| Size | The fork's, ns | 32-byte form, ns | glibc, ns | The fork's, GB/s | 32-byte form, GB/s |
|---|---|---|---|---|---|
| 16 | 3.6 | 3.7 | 3.3 | 4.5 | 4.3 |
| 64 | 5.0 | 4.8 | 3.7 | 12.9 | 13.4 |
| 128 | 6.4 | 5.7 | 4.8 | 20.0 | 22.6 |
| 512 | 15.9 | 11.3 | 10.4 | 32.1 | 45.4 |
| 4 KiB | 106 | 67 | 52 | 38.6 | 61.3 |
| 64 KiB | 1,646 | 1,189 | 1,088 | 39.8 | 55.1 |
| 8 MiB | 208,817 | 170,387 | 160,003 | 40.2 | 49.2 |

- 1.2 to 1.6 times from 128 bytes up, nothing under.
- No counted load uses it today: "pages taken for the card: 0.0 MB compared" in every second of the
  diagnostics run (`asking about title memory per frame`). The 12 MB a frame of `shadow.rs:586`'s comment is
  from before unified memory. The 6.7 % of the file's header is from another machine and build.

### 3.7 Hashing, allocation, locks, logging, the report lines

- Hashing: blake3 is used for pipelines and shader keys, not per frame (`pipeline.rs:113`,
  `pipeline/known.rs`, `shader_cache.rs:133`). Textures use a digest of four multiplying lanes
  (`texture.rs:1010`), 13.9 GB/s timed here; `texture_ms` is 0.07 to 0.27 ms a frame.
- Allocation: mimalloc behind `PortHeap` (`port_heap.rs:182`). The per-draw path keeps its lists inline
  (`Few<_, 16>`, `draw.rs:2545`). A submission makes about a dozen `Vec`s, 18 times a frame. No log and no
  count shows allocation as hot; nothing proposed.
- Locks, where a log shows waiting: the guards' lock (0.02 to 0.17 ms a frame, closed); `Um::state` (0.11 to
  0.20 ms a frame on the drive, 14.8 to 17.5 ms at the longest; the holder is in the driver's call, not the
  lock's code); the table of title textures (up to 17.5 ms; the holder is the sweep's look); a host slot's
  lock (up to 33.8 ms; holder not known). None is a case for another kind of lock: each is held long by work.
- The report lines: made on `victory-meter` (`host.rs:7713`, `:7818`), not on the presenting thread, which
  only boxes a closure. They are 40 lines a second in play (4,773 lines in 121 s of `-002052`, 1.46 MB).
- Logging at `VICTORY_LOG=info`: one write to stderr an event, through a pipe to `tee` (`run.sh`). Event
  lines from hot threads in two minutes: 731 `first bind`, 613 from `draw`, 425 from `texback`: 15 a second.
  At 20 microseconds a line [inference] that is 0.3 ms a second. Not a cost.
- Clock reads: `clock::Instant::now` is `rdtsc` and a multiply (`clock.rs:64`), 7.3 ns timed here. Timers in
  the hot paths are not a cost.

### 3.8 Thread priorities and affinity under Wine

Read in source (Valve's Wine, branch `bleeding-edge`, `server/thread.c:241-279`; GE-Proton11-16's
`wineserver` binary holds that branch's two messages word for word, the `proton_11.0` branch has others):

- `init_threading` tries nice -20 for itself. If that fails, `nice_limit` is 20 less the hard `RLIMIT_NICE`.
- `apply_thread_priority`: with `nice_limit > 0` it returns unless the thread's base priority is under 0
  and its effective priority is 8 or under. Else it sets nice by `get_unix_niceness`: priorities 1 to 8 map
  to 19 down to 0, priorities 8 to 15 to 0 down to `nice_limit`.
- A process's base is 8 in the class normal and 10 above normal (`server/process.c:1706-1710`).
- Negative nice needs `RLIMIT_NICE` or `CAP_SYS_NICE` in the first user namespace
  (`kernel/sched/syscalls.c`, `can_nice`); `run.sh` starts the game under `unshare -r`, which gives neither.

Read on this PC:

- `ulimit -He` is 0; `Max nice priority 0 0` in `/proc/<pid>/limits` of the user's shell and of
  `systemd --user`; `DefaultLimitNICE=0`. So `nice_limit` is 20.
- The process sets the class above normal (`runtime.rs:296`; `VICTORY_PROCESS_PRIORITY=normal` leaves it).

What follows for each priority the tree asks for:

| Thread | Asked | Windows priority | Applied |
|---|---|---|---|
| `victory-submit` (`queue/behind.rs:912`) | above normal | 11 | nothing (base not under 0) |
| List threads (`list/thin.rs:347`), DirectStorage workers (`dstorage.rs:537`), residency (`um/residency.rs:936`), `pool warm` (`um/lazy.rs:1062`) | below normal | 9 | nothing (over 8) |
| Pipeline workers (`pipeline/make.rs:781`) | lowest | 8 | nice 0 |
| The title's threads, any priority but idle | | 8 to 12 | nothing, or nice 0 |
| A thread at idle priority | | 1 | nice 19 |

- So every thread of the game runs at nice 0, and the kernel shares the processors evenly between the
  title's threads and our 37 pooled ones. With the class normal the same requests would give nice 3 for
  below normal and nice 6 for lowest, also for the title's own threads.
- Affinity: `SetThreadSelectedCpuSets` is a stub that returns TRUE (`dlls/kernelbase/memory.c:1589`), so
  `keep_on_fast_cores` (`cores.rs:189`) does nothing and logs that it did. On this processor it asks for
  nothing anyway (one cache for all). `SetThreadAffinityMask` reaches `sched_setaffinity`
  (`server/thread.c`, `set_thread_affinity`); it is a hard mask.
- Linux thread names are ours: the traces show `victory-submit`, `victory-list-3`, `victory-late-wa`
  (15 characters). A helper outside the game can find threads by name.
- Tried here on a process started with `unshare -rnm`: the same user can raise its nice from outside
  (`renice -n 3`) and set its affinity (`taskset -pc`); lowering nice again is refused. Nothing more needs a
  privilege. The user's cgroup has no `cpuset` controller (`cpu io memory pids dmem`), so `AllowedCPUs` on
  the scope is not available.
- This processor: 8 cores, logical processors n and n + 8 share a core
  (`cpu0/topology/thread_siblings_list` reads `0,8`).
- Whether any of it matters is not known: no log has a thread's processor time or how long it waited for a
  processor. `/proc/<pid>/task/<tid>/schedstat` gives both, without a privilege (tried here: two programs held
  on one processor each read 497 ms run and 501 ms waited a second). Change 3.

### 3.9 Hitches at crashes and at zone loads: how far the data goes

- No run has a crash or a zone change marked, so no log line can be put beside one.
- What of ours grows in the drive's slow seconds (the two runs, per second, correlation with the frame's
  time on the drive): the submitting thread's own work (+0.73 to +0.77), memory mapped or unmapped (31 to 41
  takings of the guards' lock a frame on the walk, 123 to 141 on the drive, +0.66 to +0.74), full waits (+0.51
  to +0.70), refreshes (+0.58), faults (+0.43 to +0.59). List calls do not (-0.04 to +0.17), nor their cost.
- What grows with streaming, so with a new zone: the sweep's look (0.1 to 0.3 ms while the card has room, 9
  to 21 ms near its line: `-002052`, 23:22:29 to 23:22:59 against 23:23:40 on), pages made (4 to 15.5 a
  frame), the texture pass (4.8 to 10.7 ms), DirectStorage (no figure).
- A crash: nothing of ours is known to scale with it. More debris is more draws (1.2 ms of card for 1,000)
  and more list calls at 0.8 microseconds. Physics is the title's own threads; ours matter only if processors
  are short at that moment, which the sampler of change 3 answers.

## 4. Changes, ranked

### 1. The sweep on a thread of its own, without the full wait

1. Files: `crates/victory-gpu/src/host.rs` (`sweep`, `:361`; the call in `Host::submit`, `:4483-4499`;
   `late_threads`, `:3429`), `crates/victory-gpu/src/resource.rs` (`let_go_idle`, `:2464`).
2. What:
   - A thread `victory-sweep`, started with the relay's threads, a 16 MiB stack as `victory-aside` has. It
     calls `sweep()` once a second, inside `catch_unwind` as the list threads do (`list/thin.rs:374`).
   - `Host::submit` no longer calls `sweep()` and no longer settles for it. `SWEPT` goes.
   - A switch for the control run, off by default, that keeps today's path (proposed `SWEEP_ON_SUBMIT`).
   - Read first: `texture::let_go_idle` drops a staging buffer at once (`texture.rs:830`). If a staging
     block can be handed to another texture while a flight still copies from it, send that drop through
     `host::retire` as the other two members do.
3. Evidence and bound: section 3.1. Mean: the card's idle behind our thread, 0.11 to 0.21 ms a frame on the
   walk and 0.50 to 0.63 on the drive, falls toward the fit's 3.7 ms in 5 s (0.02 ms a frame). Long frames:
   at most one frame of 50 ms and more every 1.5 s, 78 to 80 in two minutes. In `-155525` that is up to 35 of
   the walk's 57 [inference for a run without frame generation]. Not more: the drive's other long frames
   (flushes in the kernel's pool, new shadow maps, bakes, first binds) stay.
4. Offline: it builds; the suites fail their known sets only; the card test passes. No test runs a
   submission, so the first use is a session. That session, with `VICTORY_PRESENT_TIMING=1`: the share of
   frames of 50 ms and more that have another 1.48 to 1.64 s later falls from 60 % to the 11 to 13 % of other
   delays on the walk; "for a synchronous submission or present" reads 0.0 ms in every line of play;
   `idle_behind_us_ms` under 0.05 on the walk and under 0.2 on the drive; the count of looks rises to 1 a
   second; fourth `longest_lock_wait_ms` unchanged (change 6 is for that).
5. Risk: an object let go while a list in the air names it is a page fault on the card and a lost device
   (the losses of 2026-11-25, `host.rs:412`). The rules of 3.1 say it cannot happen; they were written for a
   sweep with nothing in the air and are now relied on. The switch gives the old path back. Memory: nothing
   changes in what is let go, only when.
6. Size: half a day with the reading. One measured run.

### 2. The submitting thread's time split in every build, the sweep timed

1. Files: `crates/victory-gpu/src/host.rs` (`SPLIT`, `mod split`, `Split`, `:6582-6639`; `split_line`,
   `:6643`; the `#[cfg(feature = "diagnostics")]` lines of `Host::submit`, `:4437-4690`; `send_late`, `:4341`;
   `sweep`, `:361`), `crates/victory-gpu/src/queue/behind.rs` (`Job::go`, `:714`).
2. What:
   - Take `diagnostics` off `SPLIT`, `split`, `Split` and their calls in `submit`. Cut `split_line` in two:
     the first line for every build, the second (`watch::asks`, `HEAP_SPLIT`, `send_stats`) stays as it is.
   - New parts: the sweep apart from the heaps' records (today one part, `split::RECORDS`); landing
     (`land()` in `send_late`); and in `Job::go` the time by kind of job (a run, a present, a signal or
     mapping).
   - In `sweep()`: the time of the wait before it and of each of its five calls, summed for the line; one
     `info` line for a sweep of 10 ms and more, with the frame and the parts.
3. Evidence and bound: 2.8 ms a frame on the walk and 5.2 to 5.4 on the drive are named by no line of a
   release build, and that part follows the drive's frame time at +0.87 and +0.95 (section 3.2). No gain by
   itself. Its cost: about 14 clock reads a submission, 250 a frame at 7.3 ns: 2 microseconds a frame (timed
   here).
4. Offline: it builds in both profiles; the line `preparing per frame, the submitting thread` appears in a
   release log; its parts and the new ones sum to `busy_ms` less `stood_ms` within 0.3 ms. A session shows
   which part carries the drive's 5 ms.
5. Risk: none to the frame. One more line a second.
6. Size: two to three hours.

### 3. A sampler of every thread's processor time and run-queue wait

1. Files: `tools/threads.py` (new), `tools/sample.sh` (starts and stops it), `tools/analyze.py` (a table).
2. What: every 0.5 s, for each thread of `victory.exe`, read `/proc/<pid>/task/<tid>/schedstat` (ns run, ns
   waited for a processor, time slices) and `stat` (name, nice, last processor); write the differences to
   `local/perf/threads-<start>.csv`. `analyze.py` prints, from the go mark: the 20 threads with the most
   processor time and the 10 with the most waiting, walk and drive apart, and both again for the seconds 4 ms
   over the run's line. Section 8 has the program as it was tried.
3. Evidence and bound: no log has processor time per thread; issue 15's drafts 3 and 4, the title's own
   threads and the crash question all wait for it (weak-points report, section 10). No gain by itself.
4. Offline: run it on any process. Tried here: two programs on one processor read 497 ms run and 501 ms
   waited a second each. Reading costs 32 microseconds a thread (timed here): 4 ms a sample for 120 threads,
   on a processor of its own.
5. Risk: none to the game. The title's threads may share one name; then they are told apart by thread id
   and by what they run beside.
6. Size: two hours.

### 4. DirectStorage's 5 s line at `info`

1. File: `crates/victory-hle/src/modules/dstorage.rs:837`, in `Lanes::count`.
2. What: `tracing::debug!` becomes `tracing::info!`. Nothing else.
3. Evidence and bound: the line holds requests, MB/s, `busy_workers`, `reading_workers`, `bcpack_workers`
   and the reads waiting; a release build never prints it (`logging.rs:14`). It is the only figure there
   would be for a zone load and for issue 15's draft 7. No gain by itself.
4. Offline: the line is in any log with streaming, the loading before the go mark included.
5. Risk: one line every 5 s while streaming.
6. Size: one word.

### 5. The safe copy as a loop of 32-byte loads and aligned stores

1. File: `crates/victory-gpu/src/safecopy.rs` (`victory_safe_copy`, `:16-41`; `copy_costs`, `:320`).
2. What: between the labels `victory_safe_copy_at` and `victory_safe_copy_after`, in place of `rep movsb`:
   under 32 bytes, a byte loop; else the first 32 bytes as they lie (`vmovdqu`), then from the first
   destination address on 32 bytes four loads and four aligned stores a turn (`vmovdqa`, 128 bytes), single
   32-byte steps, and the last 32 bytes as they lie, loaded before the loop; `vzeroupper` before both exits,
   as `victory_safe_changed` has. The fault handler knows the copy by that range of addresses alone
   (`failing_exit`, `:234`; `watch.rs:3215`) and a fault restarts the instruction, so nothing else changes.
   Add destination skews 0, 1, 8, 16, 48, 64 and 2,048 to `copy_costs` for 8 bytes, 4 KiB, 64 KiB and 4 MiB,
   so the table of 3.6 can be read under Wine.
3. Evidence and bound: section 3.6. Within 6 % of `rep movsb` at its best, 3 times faster at 256 bytes, 1.2
   to 1.4 at 8 to 64 bytes and at 4 KiB, no weak case. Bound: all copies together were 1.4 / 2.4 ms a frame
   over all threads in the diagnostics run, reads of the card included. Expected here: tenths of a
   millisecond a frame at most [inference: the large reads sit at skew 0]. Zen 3 has the same weak case
   (glibc's report, issue 15), so the 5700X3D and 5900X of issues 11 and 17 gain the same.
4. Offline: `safecopy::tests::copies_every_length_and_alignment` and the tests of a failing copy pass under
   Wine; `copy_costs --ignored` prints the table. No session needed: the bytes copied are the same. The form
   timed here copied the same bytes as the instruction at every length to 700 and four skews.
5. Risk: a fault inside the loop must leave by the failing exit with `rsi` and `rdi` given back: keep the
   two volatile registers as now. A partly copied destination on failure is allowed today ("some of the
   bytes may have been copied"). The last 32 bytes are read before the loop: a source whose end is not
   mapped then fails before anything is copied, which the same rule allows. Source and destination must not
   overlap; no caller copies within one buffer [inference: callers read here pass two buffers].
6. Size: two to three hours.

### 6. The sweep's walk in parts

1. File: `crates/victory-gpu/src/resource.rs`, `let_go_idle`, the branch from `:2547`.
2. What: after change 1. Walk `sweep_members` 4,096 at a time: take the table, build the `Idle` entries of
   that part (every dereference of a `Resource` inside the hold), let the table go, go on from the last
   address (`BTreeSet::range`). Then take the table once more for the fates and `take_idle`, skipping an entry
   that is no longer in `sweep_members`. `take_idle` checks everything again under the texture's own lock, so
   an entry that went stale is passed over.
3. Evidence and bound: the texture pass waits for the table up to 17.5 ms in a 5 s line on the drive, 7.1 to
   10.2 ms at the mean of the lines' longest (the two runs); a look holds it 14.7 ms on average there. Bound:
   those waits, on a thread that is not on the frame's path; issue 7's long slots are phase 6, of which this
   is one candidate.
4. Offline: a unit test that the parts give the same idle list as one walk for a made-up table. In a
   session: fourth `longest_lock_wait_ms` under 3 ms.
5. Risk: a texture freed between parts. It leaves the table first (`Drop for Resource`), so the membership
   check covers it.
6. Size: half a day.

### 7. Priorities that reach the kernel

1. Files: `run.sh`, `README.md`; later, only if the sampler shows waiting, `tools/threads.py` or a small
   helper beside it.
2. What, in steps:
   - `run.sh` prints one line at start: the hard nice limit and what follows ("thread priorities are not
     applied"). `README.md` gets the table of 3.8 and how to raise the limit: a drop-in for `user@.service`
     with `LimitNICE=30`, then a new login [inference: not tried here; it needs the user's sudo once]. With a
     limit of 30 Wine maps the class above normal to nice -2, `victory-submit` to -4, our below-normal threads
     to -1 and the pipeline workers to 0 (`get_unix_niceness`).
   - One session with `VICTORY_PROCESS_PRIORITY=normal` and the sampler: list threads, DirectStorage
     workers and residency then run at nice 3, pipeline workers at 6. No build.
   - Only if a frame thread is shown waiting for a processor: a helper that raises the nice of threads by
     name from outside (pipeline workers, `victory-meter`, `page residency`, `pool warm`), set by a `run.conf`
     line (proposed `THREAD_NICE=1`, off by default).
3. Evidence and bound: section 3.8, read in source and on this PC. The gain is not known: the counted load
   of our threads is about 2 processors of 16 on average.
4. Offline: `ulimit -He`; in any session `ps -L -o tid,ni,comm -p <pid>` shows every nice at 0 today.
5. Risk: with the class normal the title's own below-normal threads are niced too; the class was raised
   because a busy PC starved the title's streaming thread (`runtime.rs:280-286`). List threads at nice 3 are on
   the frame's path. So it is one run to look at, not a default.
6. Size: an hour for the first step.

### 8. A switch for the number of list threads

1. File: `crates/victory-gpu/src/list/thin.rs` (`THREADS`, `:42`; `start`, `:345`), `README.md`.
2. What: read a number, 2 to 16, in `start` (proposed `LIST_THREADS`); unset, 10 as now. Add to the
   `list::thin` line the most lists that waited in `READY` at once since the last line.
3. Evidence and bound: ten threads carry 1.5 cores of work, each busy 4 to 6 ms of 33 (section 3.3); 7 to 8
   lists a frame are submitted while still waiting. Whether fewer threads on whole cores or more threads
   serve the submitting thread better is not known. Bound: the card's idle time that is not behind our
   thread, 0.02 / 0.2 to 0.3 ms a frame, the title's share included.
4. Offline: the start line prints the number. One session each for 6 and 16, with the sampler.
5. Risk: none unset.
6. Size: half an hour.

### 9. Residency candidates only on the ticks that use them

1. File: `crates/victory-gpu/src/um/residency.rs` (`tick`, `:946`; `runs`, `:918`). Issue 21, item 4.
2. What: `let pass = ticks.is_multiple_of(WAVE)` before the loop. On other ticks an on-card page is passed
   over after the `hot` tally, and the pushes to `up` and `seen` are left out; `strike`, the retiring and
   `quiet` stay on every tick. In `runs`: return at once for `most == 0`, sort by weight only if there are
   more moves than `most`.
3. Evidence and bound: timed here on a stand-in of this run's size: 0.84 ms a tick now, 0.07 looking only:
   3 ms of a background thread a second.
4. Offline: a unit test that `runs` gives the same runs as before for the same moves (upstream checked
   33,408 pairs); the card test.
5. Risk: a `hot` tally that changes (it is counted before the early `continue`: keep that order).
6. Size: an hour.

### 10. `memcmp` 32 bytes a step

1. File: `apps/victory/src/memcmp.rs` (`sse2`, `:72`). Issue 15, draft 6.
2. What: a second function with `#[target_feature(enable = "avx2")]`: 128 bytes a turn, then 32, then one
   16-byte step, then bytes read volatile. `memcmp` calls it under Wine (`apps/victory/src/run.rs:20-25` refuses a processor
   without AVX2). The SSE2 form stays as the test's reference.
3. Evidence and bound: section 3.6: 1.2 to 1.6 times from 128 bytes up. No counted load today.
4. Offline: the existing test (`agrees_with_a_byte_at_a_time_at_every_length_and_place`) on the new form,
   lengths to 300; a timing test of 512 bytes, 4 KiB and 64 KiB. Section 8 has the form that was timed.
5. Risk: a read past the end. The form reads only whole steps inside `n`.
6. Size: an hour.

### Further, smaller

- `keep_on_fast_cores` (`cores.rs:189`): the log line says a thread is kept on the fast cores when Wine did
  nothing. Under Wine say that it was not, or use `SetThreadAffinityMask` behind a switch for processors
  with two caches. It needs a tester with such a processor; nothing changes here.
- The module split of a list call (section 6): one session with a profile. Not a change to the tree.

## 5. Looked at and rejected

| What | Why not |
|---|---|
| A faster texture digest | 3.5 of a look's 4.9 to 7.6 microseconds (timed here), 0.6 to 1.0 ms a frame on a thread bounded at 4 ms a pass and not on the frame's path |
| The all-zero test 64 bytes a step | 934 to 159 ns for 16 KiB of zeros, 2 ns either way for bytes that are not zero (timed here); a look of a blank texture is rare |
| The fingerprint's zero fill before each read | 0.6 of 4.9 microseconds; it is what makes a missing page read as zeros |
| A faster FFT for the audio DSP | 31 to 72 microseconds a block of 21.3 ms a stream (timed here), on the title's audio thread, which no log shows short |
| blake3 replaced | not used per frame |
| Another allocator, arenas for a submission's `Vec`s | no log or count shows allocation; mimalloc is already there |
| Another kind of lock (`parking_lot`, spin) | every wait a log shows is behind work that holds the lock for milliseconds |
| The report lines made cheaper | already off the presenting thread; 40 lines a second |
| A lower log level for measured runs | 15 event lines a second from hot threads |
| The line's wake-up every millisecond (`queue/behind.rs:304`) | a fall-back; the line is woken by `line_moved` |
| `VICTORY_KEEP_HOST_BUFFERS` on by default | the record's run found no figure of the frame moved; here: the one second at 1.89 microseconds a call went, and 5 of the 13 runs without the switch have no such second either |
| `VICTORY_LATE_MOST` raised | the thread stands 14.5 ms a frame behind the card already; more lists in the air give it nothing to do |
| The heaps' records made faster | the lane waits 1.2 to 1.3 ms for a round asked for early; bound is the idle time behind us, which the sweep already explains |
| Fewer copies in preparing | `copy_mb` is 0.11 MB a frame; the time is asking, not copying |
| A patched wineserver for priorities (`PATCHED_WINESERVER`) | it must match GE-Proton's own protocol; the limit and a helper do the same from outside |
| Linux calls from our own code for nice or affinity | a `syscall` from PE code is caught by Wine on current versions [inference: not tried]; the helper needs none |
| Fewer DirectStorage workers, a wider BCPack | no figure of their load exists (change 4 first) |
| Transparent huge pages | cannot be timed offline; issue 15's draft 5 stands as a one-run trial |

## 6. What could not be determined

| Question | Why not | What would |
|---|---|---|
| How much of a list call's 0.72 to 0.81 microseconds is ours, vkd3d-proton's and RADV's | no profile; one counter for all | a profile by module: `perf record -p <pid>` from the distrobox (`perf_event_paranoid` is 2: user samples of one's own processes are allowed; `perf` is not installed on the host), or `profile:hz:499` in `local/perf/wine-trace.bt` counting by `comm` and by the instruction pointer's mapping from `/proc/<pid>/maps` |
| Whether threads wait for a processor, at a crash or anywhere | no per-thread data | change 3, one session with crashes and a zone marked |
| The title's own processor time | nothing counts it | the same |
| What the sweep's look costs once it is off the submitting thread on the drive's other long frames | the drive's long frames cannot be separated by spacing | change 1's run with every present timed |
| What the 2.8 / 5.3 ms of unsplit submit time are | split is diagnostics-only | change 2 |
| DirectStorage's load | line compiled out | change 4 |
| The skew of the game's own copies | addresses are not logged | `copy_costs` with skews under Wine (change 5); not needed if the loop replaces the instruction |
| Whether every thread is at nice 0 in play | read in source, not seen on a running game | `ps -L -o tid,ni,comm` in any session |
| The count of open DSP streams | not logged | a count on `XDspActivate`'s line, if the audio thread is ever shown short |

## 7. Order to implement

Today, no session needed to finish them, results identical (pure processor work or measurement):

1. Change 2 (the split and the sweep's timing): it measures change 1 before and after.
2. Change 4 (one word).
3. Change 3 (the sampler): outside the game.
4. Change 5 (the copy loop), change 9 (residency), change 10 (`memcmp`): each with its unit test, no order
   between them.
5. Change 8 (the switch, unset: as now) and the first step of change 7 (`run.sh`'s line, the README's table).

Today, built behind its switch, confirmed by one session:

6. Change 1 (the sweep's thread). It is the only change here with a measured effect on frames. Its session
   is the one the weak-points report asks for anyway: `VICTORY_PRESENT_TIMING=1`, the sampler armed, 60 s on
   foot, 60 s driving, three crashes and a new zone marked by the user. It answers change 1, splits the
   submit time (change 2), gives the threads' load at the marks (change 3) and DirectStorage's (change 4).

After that session:

7. Change 6 (the walk in parts), if the table's lock still shows waits.
8. Change 7's second step and change 8's two settings, one run each, only if the sampler shows a frame
   thread waiting for a processor.

## 8. Sources and how the figures were made

Logs (colour codes stripped, from the go mark to the last `stats: frame` line with over 1,000 draws and under
60 fps):

- Per second: `list::thin`, `stats: sender`, `stats: clock`, `the relay per frame`, `the guards' lock`,
  `port_journal`, `port_descriptors`, `records`, `submissions sent ahead`. A second's frame time is the relay
  line's waited plus landing plus 0.45 ms (the weak-points report's M1, its second choice).
- Per 5 s: `stats: frame` (one second), `picked_textures`, the line with "looks for textures to let go".
- The sweep: a look's time in an interval is the difference of (looks x ms each) between two 5 s lines; the
  card's idle time behind us in it is the sum over its seconds of `idle_behind_us_ms` x 1,000 / the
  second's frame time. The fit is a least-squares line over the 368 intervals of the 15 runs.
- Cadence in `-155525`: times of `present timing` lines with `kind="real"`; a frame's length is the time to
  the one before; for each frame of 50 ms and more, whether another lies 1.48 to 1.64 s later, against the
  same for every frame and for windows of 0.16 s at delays of 0.9, 1.1, 1.25, 1.8, 2.0, 2.2 and 2.5 s. A second
  has a full wait when its "for a synchronous submission or present" time is 0.3 ms a frame and more.
- Diagnostics run `play-20261202-195019` (go 18:52:17): the lines `preparing per frame, the submitting
  thread`, `asking about title memory per frame`, `stats: copies`, `thread 740 submitted`, `list calls by
  thread`.
- Trace: `local/perf/wine-trace-20261203-201408.log`, `FLUSH` lines by thread name.

Programs timed here (each compiled with `rustc -O -C target-cpu=x86-64-v3`, run under `taskset -c 2` or
`-c 3`, best of 5 to 7 rounds):

- Copies. Two buffers aligned to 2 MiB; the destination offset by the skew; 8 bytes to 4 MiB, 17 skews, the
  source at the start of a page and 1,000 bytes into it.

  ```rust
  unsafe fn rep_movsb(dst: *mut u8, src: *const u8, len: usize) {
      asm!("rep movsb", inout("rcx") len => _, inout("rdi") dst => _, inout("rsi") src => _);
  }
  #[target_feature(enable = "avx2")]
  unsafe fn avx2_aligned(dst: *mut u8, src: *const u8, len: usize) {
      if len < 32 { /* bytes, read volatile */ return; }
      let head = _mm256_loadu_si256(src.cast());
      let tail = _mm256_loadu_si256(src.add(len - 32).cast());
      _mm256_storeu_si256(dst.cast(), head);
      let mut i = 32 - (dst as usize & 31);
      while i + 128 <= len {            // four loads, then four aligned stores
          let a = _mm256_loadu_si256(src.add(i).cast());      /* b, c, d at +32, +64, +96 */
          _mm256_store_si256(dst.add(i).cast(), a);           /* b, c, d */
          i += 128;
      }
      while i + 32 <= len { /* one load, one aligned store */ i += 32; }
      _mm256_storeu_si256(dst.add(len - 32).cast(), tail);
  }
  ```

- Compares. The fork's `sse2` copied as it is; the 32-byte form is the same shape with `_mm256_cmpeq_epi8`
  and `_mm256_movemask_epi8` over 128 bytes a turn, then 32, then one 16-byte step, then bytes. All three
  were checked to agree in sign for every length to 300 and every place of the first difference.
- A texture look: `digest` and `all_zero` copied from `texture.rs:1010` and `:2009`; three windows of 16
  KiB, each zero-filled, copied, tested and digested; the source one of 2,048 made-up textures of 256 KiB in
  turn (cold) or the same one (warm). Cold: fill 0.57, copy 3.54, test 0.07, digest 3.46 microseconds. Warm:
  0.59, 0.76, 0.07, 3.48.
- The audio DSP: `dsp/convolve.rs` to its tests, with a `main` that calls `Convolver::process` 1,000 times
  on noise; and `Fft::run` forward and inverse alone.
- Residency: arrays of `AtomicU8` for flags, age and hits of 149,280 pages, four `AtomicU32` views a page,
  a table of 2^21 `AtomicU64`; every third page of the first 49,808 x 3 on the card; one loop as `tick`'s,
  with and without the pushes. 841 against 73 microseconds.
- The clock: `rdtsc` less a base, times a 64-bit factor, shifted: 7.3 ns a read.
- The sampler, as tried:

  ```python
  for tid in os.listdir(f"/proc/{pid}/task"):
      run, wait, slices = map(int, open(f"/proc/{pid}/task/{tid}/schedstat").read().split())
      stat = open(f"/proc/{pid}/task/{tid}/stat").read()
      comm = stat[stat.index("(") + 1:stat.rindex(")")]
      f = stat[stat.rindex(")") + 2:].split()          # f[16] nice, f[36] last processor
      # written each interval: differences of run and wait in ms, slices, nice, processor
  ```

Read: `crates/victory-gpu/src` `list/thin.rs`, `queue/behind.rs`, `jobs.rs`, `cores.rs`, `safecopy.rs`,
`clock.rs`, `um/residency.rs` (`tick`), whole; `host.rs` (`sweep`, `submit`, `send_late`, the relay, the
meter, `copy_mapped`, `read`), `resource.rs:2190-2700`, `shadow.rs:520-650` and `:925-1500`, `texture.rs`
(`with_read`, `digest`, `fingerprint_blank`, `let_go_idle`), `draw.rs` (`State::bind`, `record_tables`),
`descriptor.rs:196-320`, `pool.rs:52-100`, `texture/action_memory.rs:100-200`, in parts.
`crates/victory-hle/src/modules/dsp/convolve.rs`, `dsp.rs:225-325`, `dstorage.rs:40-70`, `:520-560`,
`:735-870`; `runtime.rs:280-300`; `crates/victory-core/src/logging.rs`; `apps/victory/src/memcmp.rs`;
`run.sh`, `env.sh`, `setup.sh:205-240`, `tools/play-wine.sh`, `tools/sample.sh`, `xtask/src/switches.rs`.
Not read: `watch.rs` beyond its lines' makers and the fault handler's use of the copy; `indirect.rs`;
`descriptor/host.rs`; `records.rs`; the loader.

The record: `docs/ARCHITECTURE-PERF.md` sections 9, 10, 16 and 18 in the parts named; `AGENTS.md`;
`.claude/session-summary.md`. Issues of the fork: 7, 11, 15 and 21 whole; 13 and 17 in part.

Outside: Valve's Wine, [`server/thread.c` on `bleeding-edge`](https://github.com/ValveSoftware/wine/blob/bleeding-edge/server/thread.c)
(`init_threading`, `get_unix_niceness`, `apply_thread_priority`, `set_thread_affinity`),
[`server/process.c`](https://github.com/ValveSoftware/wine/blob/bleeding-edge/server/process.c) (the classes'
bases), [`dlls/kernelbase/memory.c` on `proton_11.0`](https://github.com/ValveSoftware/wine/blob/proton_11.0/dlls/kernelbase/memory.c)
(`SetThreadSelectedCpuSets`), fetched 2026-12-04; the strings of
`GE-Proton11-16-x86_64/files/bin/wineserver`. The kernel's
[`can_nice`](https://github.com/torvalds/linux/blob/v7.3/kernel/sched/syscalls.c) and
[`/proc/<pid>/schedstat`](https://docs.kernel.org/scheduler/sched-stats.html). glibc's report of the weak
case is in issue 15's sources.
