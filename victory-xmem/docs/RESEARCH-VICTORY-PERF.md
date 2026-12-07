# Large changes in VIctory itself for frame rate

Status: research, 2026-12-02, written against `main` at the state of `.claude/session-summary.md` (run `play-20261202-150300`). Nothing here is built or measured by this report. Scope: the Rust crates of this repository (`victory-gpu`, `victory-shader`, `victory-hle`, `victory-formats`). Mesa/RADV, vkd3d-proton, Wine and the kernel are named only where a VIctory change depends on them; another report covers them.

Conventions:
- Local source as `path:line` (paths under `crates/` unless they start with `deps/`, `docs/` or `patches/`). Mesa is `deps/mesa` at `fec8830e` (26.3.1), vkd3d-proton `deps/vkd3d` at `71cae091`.
- "The record" is `docs/ARCHITECTURE-PERF.md`; `PERF-PLAN.md` is `git show 71955de:docs/PERF-PLAN.md` (the record names it as in the history).
- Figures from the latest log were read from `local/run/play-20261202-150300.log` between the go mark (14:06:54 UTC) and 14:09:10, 26 windows of 5 s; "latest run" below means that log.
- `[inference]` marks every claim that was neither measured in the record nor read in source.

## 1. The frame's path through VIctory

### 1.1 Threads and what each does per frame

| Thread | Where | Per frame |
|---|---|---|
| The title's recording threads | `list.rs:1-10`, `list/thin.rs:94-101` | Call list methods (59,000-74,000 a frame, latest run). Each call only appends its words to a stream (`Front::put`); every 1,024 words (`CHUNK`, `list/thin.rs:40`) go to the translating threads. |
| `victory-list-N`, the translating threads | `list/thin.rs:342-385` | `min(available_parallelism, 10)` threads (`list/thin.rs:41,346`) run the streams through the list methods onto host D3D12 lists: draw state, bindings, descriptor scans, texture states, clamps (`draw.rs`, `indirect.rs`). Latest run: "59,073 [calls] in 48.1 ms (all threads), 212.2 lists" a frame, 57.5 ms at 73,833. |
| The title's submitting threads | `queue.rs:159-170`, `queue/behind.rs:1-45` | `ExecuteCommandLists`, fence signals and waits, presents go into one line (`Lane`). A submit returns when at most 64 runs are queued (`RUNS_MOST`, `queue/behind.rs:798`), a present when the previous one was shown (`FRAMES_MOST = 1`, `queue/behind.rs:802`). |
| `victory-submit` | `queue/behind.rs:815-838`, `host.rs:4279-4455` | Serves the line in order. Per submission: one write-watch asking (`watch::ask_once`), refreshes of host copies, each list's deferred steps and a prelude list (texture uploads, first-use transitions), copies in card memory, the wait for the heaps' records, `descriptor::make_waiting`, `records::before_send`, then `ExecuteCommandLists` on the one direct queue with joints between parts, and a fence signal. Latest run: `preparing_ms` 4.28, `copy_ms` 1.48, `gpu_wait_ms` 14.02 a frame; 17.8 `ExecuteCommandLists` calls, 21 joints. |
| `victory-relay`, `victory-late-wait`, `victory-…-N` job pool | `host.rs:3213-3222`, `jobs.rs:35-60` | Land flights when the card has run them: copy what shaders wrote back into title memory, texture read-backs, reset lists. Latest run: 17.9 flights landed a frame, 0.8-1.2 ms of landing, 28-33 ms waiting for the card. |
| `page residency` | `um/residency.rs:241-247` | Plans and runs page moves between RAM and card frames, a batch a tick (`docs/DESIGN-UM-PAGE-MOVES.md`). Latest run: 19.4 s moving since start; 11.0 s in the 132 s window (record, section 9). |
| `lazy title memory ahead`, `pool warm` | `watch.rs:1625-1640`, `um/lazy.rs:910-925` | Makes lazy title pages ahead of a first touch; warms pools. |
| `victory-heap-sync` | `descriptor.rs:198-215` | Rounds that bring the heaps' records up to date (port 7 line: the lane waited 0.56-1.14 ms a frame for them). |
| `victory-aside` | `host/aside.rs:46-80` | The pass over the heap's buffer views for a list. |
| `uploads ahead 0/1` + a copy queue | `texture/ahead.rs:195-215` | First uploads of textures picked by index, on a host copy queue. |
| `victory-wide-N` | `shadow.rs:298-320` | Wide copies of host copies. |
| Pipeline workers, `victory-pipeline-watch`, library threads | `pipeline/make.rs:1-22,217,769`, `pipeline/library.rs:15-23` | Translate and compile pipelines off the recording threads. No pipeline was made in play in the runs of section 9 of the record. |
| `card accounting`, `placed texture collection`, `texture ledger`, `victory-meter`, window and caption threads | `resource.rs:2172,3516`, `texture/ledger.rs:167`, `host.rs:7348,7826,8713` | Bookkeeping and logging. |
| DirectStorage workers (`victory-hle`) | `victory-hle/src/modules/dstorage.rs:11-20,540` | Read, inflate zlib and unpack BCPack on the CPU: "zlib 860 MB/s out; BCPack BC1 244, BC5 224, BC7 141, BC6 135 MB/s out" per thread (`dstorage.rs:758-760`). The console does this in hardware ([Xbox Wire, Velocity Architecture](https://news.xbox.com/en-us/2020/07/14/a-closer-look-at-xbox-velocity-architecture/)). |

### 1.2 Where threads block on each other

- The title's thread blocks at a present until the frame before was shown (`FRAMES_MOST`), and at the frame wait (`frame.rs:200-240`; a blocking wait that missed its tick ends at once on the passed tick, `frame.rs:209-218`).
- `victory-submit` waits for the translating threads to finish a submission's lists, and for the card when 256 host lists are in the air (`late_most`, `host.rs:2488-2496`). Latest run: "256 lists in the air 2.7 (14.1 ms)" a frame and `stood_ms` 13-15 in the clock line. The card is the limit: `busy_percent` 98-99.9 % in the latest run's clock lines, 98 % in the README run.
- Translating threads wait on the placed textures' map, a host slot's lock, and the textures table (`longest_lock_wait_ms` up to 15.9 ms in the latest run's `picked_textures` line; record section 9 for the chains behind them).
- Title threads that touch a page being moved wait for its batch's copy: `longest_touch_wait_ms` 20-42 ms in every window of `play-20261202-150300` (record, section 9). These are hitches of a frame or more.

### 1.3 Work per draw or dispatch (translating threads)

`draw::State::bind` (`draw.rs:1878-2236`), for every draw and dispatch:

1. `early_textures` and, once per frame and heap, `heap_textures` (`draw.rs:1888-1899`): the pass over textures picked by index (section 1.5).
2. Heaps, root signature, pipeline: set only when changed (`draw.rs:1902-1956`).
3. For each stage: `record_tables` (`draw.rs:2545-2602`) scans every descriptor table the shader reads: reads the title's 32-byte records from title memory, resolves each to a canonical host slot (`records::resolve`, `records.rs:750-762`), mirrors a changed slot into the host heap (`HostHeap::mirror`), and asks for the texture state each view needs (`table_readable`, which ends in `list::ensure_state`). A scan is cached per list epoch only when the table has no UAV and no index picked by constant (`draw.rs:2634-2643`).
4. The user-data block (up to 64 words) is assembled and set with `SetGraphics/ComputeRoot32BitConstants` on every draw, without comparing with the last (`draw.rs:2042-2113`); root CBV/SRV/UAV views likewise (`draw.rs:2114-2227`).
5. Vertex and index buffers, render-target and depth states: cached by stamp and epoch (`draw.rs:1763-1867`).
6. An indirect execution goes through the batch clamp (`indirect/batch.rs:1-13`, `indirect.rs:1-33`): its record is copied and bounded on the card into a scratch buffer by a pass of ours, before the execution reads it.

Latest run, per frame: 33,376 tables looked at by draws, 11,337 of their views brought up to date; 9,975 indirect executions, of them 5,476 after the title changed their binding, 2,444 of another kind or pipeline, 1,462 kept alone, 0 joinable by the existing merge rule; 172 clamp passes, 112.5 of them ended by a title barrier group.

### 1.4 Work per descriptor

- Every descriptor slot the title writes is told to us: patched stores and the title's `memcpy`s into the heap (`port_descriptors.rs`; latest run "196,536 slots told … 12,365 memcpy/memmove calls into the heap" a frame, 0.73 ms taking).
- `records.rs` keeps a canonical host slot per distinct record (`Canon`, `records.rs:33-45`): latest run "293,145 title slots told, 48,373 changed what they name … 58.1 view slots made, 38.4 put to rest" a frame.
- A copy of the marked view heap is kept on the card and updated per round (`records.rs:887-899`, `855-875`; on unless `VICTORY_RECORDS_COPY=0`).
- In every translated shader, each resource access walks a chain (`crates/victory-shader/src/emit/lower.rs`):
  - `record_load` (`lower.rs:11977-11991`): a 16-byte raw load of the title's record, from the card copy when the heap has one (`records_copied`, `lower.rs:11997-12016`).
  - Textures and typed views: `record_slot` (`lower.rs:12114-12164`) hashes the record twice and loads two entries of the places table, then `heap_handle_at(slot)` fetches the host descriptor (`lower.rs:12166-12189`), then the sample.
  - Raw buffers: `record_range` (`lower.rs:12036-12094`) loads a row of the records table, `address_view` picks one of 64 chunk views (`lower.rs:12197-12229`), then the data load with a bounds select (`lower.rs:12244-12258`).
  - So a texel is three dependent memory levels away from the shader's table address (record, places entry, descriptor). The console's code loads the descriptor from heap memory with `s_load_dword*` and samples (`crates/victory-shader/src/resource.rs:4-13`): one level.

### 1.5 Work per texture

- A title texture lives tiled in title memory. Before a submission samples it, its memory is detiled on the CPU into a staging buffer and copied into a host texture (`texture.rs:1-16`, `Staging::detile` `texture.rs:1863-1906`, `victory-formats/src/texture.rs:701-712`). Memory that cannot be write-watched is hashed at every submission that samples it (`texture.rs:8-11`). "A change detiles the whole texture" (`texture.rs:13`).
- Textures picked by a computed index are handled by the per-frame pass `heap_textures` (`draw.rs:3395-3409`), on the translating threads, under an allowance of 5 ms per 33 ms of clock, at most 9 ms saved (`INDEX_PASS_MS`, `INDEX_PASS_MOST_MS`, `draw.rs:796-850`). Its phases (`texture/action_memory.rs:182-186`): 0 queue setup, 1 fingerprint, 4 compare the entire source, 6 stage the read (detile and upload), 3/9/10 views and host copies. Latest run: `pass_ms` 5.15 a frame, longest pass 11.3 ms, phases 0/1/4/6 at 0.52/0.90/0.60/0.89 ms a frame; the queue held 26,380 slots, 24,492 due, the oldest written 10,814 frames before.
- Latest run, `texture_late kind="written_to_shown"`: mean 1,483 ms from the title's write to the screen, p90 under 8 s.

### 1.6 Work per submission and per frame on the card

Latest run, per frame: 38-41 title submissions, 17.8 host `ExecuteCommandLists` calls with 21 joints; host barriers: 90-93 full waits (`place::wait_for_all`, joints among them, `host.rs:1467-1472`, `host/place.rs:157-193`: a `SYNC_ALL`/`ACCESS_COMMON` global barrier), 927-945 prelude transitions; 30.1 title buffer copies placed in the lists; 172 clamp passes. All of it goes to one host direct queue (`host.rs:885-888`); the title's queues of every kind are created as plain queues (`queue.rs:124-143`) and served in one line.

## 2. Where the frame time goes today

The frame is card-bound: the card is busy 96.5-99.9 % of the time in every run of record section 9 and in the latest run, and the submitting thread waits 13-15 ms a frame for it. So frame time is the card's time, and the CPU figures matter for hitches and for the day the card gets faster.

### 2.1 The card

| Work, per frame | Count | Card time | Source run |
|---|---|---|---|
| Title compute, all queues | 3,050 dispatches | 12.16 ms | run Q `play-20261201-161748`, stamps resolved once per list (record §9) |
| of it behind a waiting barrier | 586 | 7.7 ms (13.1 µs each) | run Q |
| of it the others | 2,460 | 4.5 ms (1.81 µs each) | run Q |
| of it on the title's four compute queues | about 1,140 | 2.7 ms | run Q |
| Title mesh draws (sampled one in 32) | 8,550 | 13.3 ms (1.56 µs each) | run 5 `play-20261201-153532` (record §9) |
| Title ordinary draws (sampled) | 1,420 | 3.5 ms | run 5 |
| FSR | 1 | 1.25 ms | step 11 (record §1) |
| Sum | | about 30 ms | against 33.2 ms a frame at 9,354 draws (`play-20261202-150300`) |

- The slope: about 1.2 ms a frame for each 1,000 draws (record §9, every fit; README).
- What holds the command processor, from step 12 (`PERF-PLAN.md` step 12, 27,638 samples): a barrier's drain 35.6 % (about 11 ms of 32), an end-of-pipe event 13.7 %, a context roll 7.5 %, the parser waiting for argument data 2.7 %, memory reads 0.0 %. Shader launch busy 83.9 %, board power 57 %.
- The floor of the stack, on this card with held clocks (`indirect/floor.rs`, record §6): a one-group dispatch behind a precise barrier 0.42 µs, without 0.04; indirect `DispatchMesh` of one group 0.198 µs back to back, direct 0.017; 16-64 words loaded from shared write-back memory add 0.60-0.83 µs behind a barrier, from card memory 0.27; a record chain four times adds 0.49.
- Light waiting dispatches: about 3.5 ms a frame against a floor of about 0.2 for them (record §9, option B) [inference in the record: scaled from session totals].
- The three most frequent light waiting pipelines, translated against native code (record §9): instructions 2,106→3,664, 7,366→13,828, 8,859→27,331; waits for memory (`s_waitcnt`) 75→259, 227→855, 520→1,747.
- `VICTORY_RECORDS_COPY=1` (the first link of the descriptor chain read from a card copy, now on by default): waiting dispatches 12 % cheaper, 0.85 ms of compute a frame (record §9).

### 2.2 The CPU

| Work, per frame | Time | Source |
|---|---|---|
| Translating title list calls (10 threads) | 48-58 ms of CPU, 59,000-74,000 calls | latest run, `list::thin` line |
| Preparing submissions (`victory-submit`) | 4.28 ms; copies 1.48 ms | latest run, `stats: frame` mean over 26 windows |
| Waiting for the card (`victory-submit`) | 14.0 ms | same |
| Landing flights (relay) | 0.8-1.2 ms | latest run, relay line |
| Texture passes over textures picked by index | 5.15 ms (allowance-bound), longest pass 11.3 ms | latest run, `picked_textures` |
| Descriptor telling | 0.73 ms taking | latest run, port 2 line |
| Page moves (residency thread) | 11.0 s of 132 s | record §9, `play-20261202-150300` |

### 2.3 Hitches

- A title thread touching a moving page: 20-42 ms at the longest in every window; the settle 27-45 ms; a fingerprint read of 17 ms and more in 4 of 26 windows (record §9, `play-20261202-150300`).
- Windows ranged from 24.0 to 34.4 fps in that run (record §9).
- In the first run of the "set" the card was idle 11.3 ms a frame in slow seconds against 0.4 in fast ones, with texture looks doubling (record §9, hitches table).

### 2.4 What the record cannot attribute, and what would

| Gap | Measurement that closes it |
|---|---|
| What a title mesh draw's 1.56 µs is made of (indirect fetch, binding change, pipeline change and context roll, the mesh and pixel shaders' own work); the floor's indirect mesh draw is 0.198 µs | A `floor_mesh` variant per suspect (state set per draw as `State::bind` does, a pipeline change per draw, two pipelines with different render state), and the translated title mesh shader of the most frequent mesh pipeline in the harness, the way option B step 5 of the record times compute shaders |
| The 3 ms between the stamped sum (about 30 ms) and the frame | The `VICTORY_CARD_TILES` timeline (`host/tiles.rs:87-93`) stamps every draw and dispatch without a wait; it has no analysis script yet (record §6) |
| Card time of the host's own passes: clamp passes, placed copies and the full waits around them, joints | `VICTORY_PORT_TIMES=1` gives `port:` scopes for preludes, uploads, alias copies, twins (`host.rs:5411-5437`, `texture.rs:298`) but none for `indirect/batch.rs` passes or `host/place.rs` copies; add scopes there and read one diagnostics run |
| Context rolls per frame (7.5 % of samples) | `MESA_VK_TRACE=ctxroll` for one frame (record §4) |
| How much of the 12 ms of compute is the translation's and how much the title's | Time the three named pipelines translated in the harness, then the same with the chain shortened (candidate A); a frame replay does not fit this PC's memory (record §9) |
| Which first touches of up pages are reads and which writes | Count `ExceptionInformation[0]` (0 read, 1 write) in the fault handler for pages that are up (`watch.rs`, the handler behind `lazy::materialize`) |
| DirectStorage's CPU and its share of late textures | Per-worker busy time and bytes by kind (the `bcpack` and zlib counters exist, `dstorage.rs:465,828-843`) beside `texture_late` |

## 3. Why the hardware advantage does not show

The console's GPU: 52 CUs at 1.825 GHz, 10 GB at 560 GB/s ([Xbox Wire, 2020-03-16](https://news.xbox.com/en-us/2020/03/16/xbox-series-x-tech/)). This card: 84 CUs at about 2.75 GHz in play (shader clock 2,600-2,790 MHz, record §6). The frame does not use what the card has more of. Root causes, each with its evidence:

1. **The frame is a chain of about 12,000 small, latency-bound pieces.** 59 % of the small dispatches whose size the title gives ask for one thread group, 83 % for 64 or fewer (record §6). The command processor is held at a drain 35.6 % of the time with board power at 57 % (step 12). More CUs do nothing for a one-group dispatch; only clock and latency help, and the clock advantage is about 1.5x [inference: 2.75/1.825].
2. **Each piece is longer than the console's.** The translated culling passes carry 1.7-3.1 times the instructions and 3.4-3.8 times the memory waits of the native code (record §9). The descriptor chain adds two dependent memory levels to every resource access (section 1.4). A waiting light dispatch costs 7-13 µs against a floor of 0.42 µs.
3. **Title memory the card reads partly lies across PCIe.** Of the 9,330 MB of paged title memory, 3,327 MB was on the card in the latest run; pool 15 had 363 MB of 6,236 MB on the card while the card had read 353 MB of it lately (latest run, residency line). Loads from shared write-back memory cost 2-3 times loads from card memory on the floor (0.60-0.83 against 0.27 µs). Moving only the first link of the chain onto the card took 12 % off waiting dispatches. The console reads everything from GDDR6.
4. **Work the console runs side by side runs in a row here.** The title has four compute queues carrying 1,140 dispatches and 2.7 ms a frame (run Q); every title queue goes to one host direct queue (`host.rs:885-888`, `queue.rs:124-143`).
5. **Work the console never has.** 172 clamp passes, about 93 full waits, 945 prelude transitions, 21 joints, 30 placed copies a frame (latest run); 8,200 indirect mesh draws whose records are first copied by our pass. On the card, a full wait is a drain with nothing allowed to overlap (step 12).
6. **CPU emulation stalls frames instead of the card.** Page moves make title threads wait 20-42 ms; the texture pass is held to an allowance so as not to delay frames, and textures come 1.5 s late on average for it (section 1.5). The CPU's 2-3x advantage is spent on re-interpreting 59,000-74,000 list calls (48-58 ms of CPU a frame) and on detiling, hashing, decompressing and telling descriptors; off the critical path today because the card is the limit.

What is not a cause, from the record: pipeline compiles in play (none made in play, record §9); the barrier's own cache flush (0.76 ms a frame, step 11); a cold L2 after barriers (step 14, no gain; the floor under the mode bounds it at about 0.75 ms a frame, record §6); root constants set every draw (0.054 against 0.041 µs on the floor without `nosam`, record §6); argument fetch (parser waiting 2.7 %, step 12).

## 4. Candidate large changes

Each names the figure it targets. Ranked in section 5.

### A. Resolved records: one load from a shader's table to the host descriptor

**What.** The card copy of the marked view heap (`records.rs:887-899`) stops being a byte copy of the title's records. When a slot is told (`records.rs:855-875`, `told_at`), the copy gets a resolved record: for a view, the canonical host slot (`records::resolve` already computes it, `records.rs:750-762`); for a raw buffer, its final address and length (what `record_range` now computes from the records table on the card). The translator's `record_slot` and `record_range` (`lower.rs:12036-12164`) then read the slot or the range straight from the record they already load, when `records_copied` found the record in the copy (`lower.rs:11997-12016`). The two places-table probes and the records-table row stay only as the path for records outside the copy (`beside` copies, unmarked heaps). A shader's texel is then two dependent levels away instead of three.

**Replaces.** The places-table probes and records-table row in the common path; the verbatim byte copy of `told_at`. Keeps `Canon` as the place where slots are given.

**Feasibility, from source.** The CPU already resolves every record it sees (`records::resolve`), already sees every write (196,536 slots told a frame, `port_descriptors.rs`), and already writes the card copy in rounds that end before a submission is sent (`records::before_send`, `host.rs:4352`; the port 7 line counts the rounds). The copy is ours, so its format is free. What must be added: when a canonical slot is given to another record (2.4 a frame) or a buffer entry's row changes, the records in the copy that name it are resolved again; that needs an index from canonical slot to heap index, which `Heap::named` cells (`records.rs:781-790`) hold the reverse of.

**Expected effect.** Targets the light waiting dispatches, about 3.5 ms a frame above their floor, and the memory waits that are 3.4-3.8 times the native code's. The first link alone gave 0.85 ms (12 %); the second link is of the same kind [inference: similar or smaller, as the places and records tables are already on the card, so the saving is latency and not bus]. It applies to every resource access of mesh and pixel shaders too (16.8 ms of draws), at an unknown share.

**Fidelity.** No change to what is drawn when correct. It also gives the records copy, a suspect of the texture flicker of record §9 ("a slot changed without a mark is read stale until the audit"), a defined update point: the copy changes only in rounds, and a resolved record that cannot be resolved falls back to the probes.

**Size and risk.** Translator (`lower.rs` record paths), `records.rs` copy and reverse index: one to two weeks [inference]. Every pipeline is translated again (shader cache key changes; about 10 minutes, record §9). Risk medium and visual: a stale resolved record shows the wrong texture.

**One run.** Before it, offline: `s_waitcnt` of the three named pipelines (`RADV_DEBUG=shaders` as in record §9) should fall below 259/855/1,747. Then a diagnostics run with `VICTORY_RT_STAMPS=1` against run Q: dispatches behind a waiting barrier below 13.1 µs (11.5 with the copy), `3b471c…` below 8.7 µs; then a normal run: the fit at 9,000 draws below 33.2 ms.

### B. The title's compute queues on a host compute queue

**What.** Record option A, first form. `queue::create_x` (`queue.rs:124-143`) keeps the title's queue kind; a title compute queue gets a host `D3D12_COMMAND_LIST_TYPE_COMPUTE` queue. The line (`queue/behind.rs`) keeps the title's order within each queue and turns a title fence wait between queues into a host queue wait on a host fence, instead of ordering everything on one CPU thread and one host queue.

**Replaces.** The single direct queue as the only target (`host.rs:885-888`, `execute_late`/`execute_parts`); the per-host fence landing (`Host::fence`) becomes one per host queue.

**Feasibility, from source.** vkd3d-proton gives D3D12 compute queues a Vulkan family with compute and without graphics (`deps/vkd3d/libs/vkd3d/device.c:3022-3026`); RADV exposes such a family on its compute rings (`deps/mesa/src/amd/vulkan/radv_physical_device.c:3054-3060`). The page-move ordering this fork added is ring-agnostic: every submission through `radv_amdgpu_cs_submit` gets the move dependency (`patches/mesa.patch:2505-2537`, `radv_amdgpu_um_move_dep` at `patches/mesa.patch:1425-1440`). What does not carry over by itself: the batch clamp's scratch buffers and tables, placed copies (`host/place.rs`), preludes and the descriptor rounds assume one queue; each needs a per-queue instance or a cross-queue fence.

**Expected effect.** At most the 2.7 ms a frame the four compute queues take (run Q), less hand-overs: about 15 runs a frame, each behind the title's fence waits (record §9) [inference: each hand-over is a kernel round trip]. The proxy of record §9 says how much the next draw depends on.

**Fidelity.** None if the title's fences are kept exactly. An ordering mistake reads arguments early; the clamp bounds them, so the expected failure is a wrong picture, and the record names hangs from such mistakes before (record §3 A).

**Size and risk.** Weeks; high (record §3 A). Needs a verify mode from the first day: the same submissions on one queue with a check of the bytes the compute queue writes.

**One run.** Diagnostics with `VICTORY_RT_STAMPS=1`: the per-queue time stays about 2.7 ms while the frame shortens; `local/perf/gpu-status.py`: the drain share below 35.6 %; normal run: fit at 9,000 draws.

### C. A texture cache on the card: detile and compare on the GPU

**What.** The bytes of a title texture are detiled by a compute shader of ours that reads title memory in place through its GPU address (`um::gpu_at`, as vertex and index buffers already are, `draw.rs:1775-1783`) and writes linear rows into the staging buffer on the card; the existing copy into the host texture stays. The swizzle code of `victory-formats/src/texture.rs` (addrlib's equations, `texture.rs:10-18`) becomes the shader's address function. Where memory cannot be write-watched, the per-submission content hash (`texture.rs:8-11`) and the pass's phase 4 compare become a GPU hash of the same bytes, read back with the flight. The allowance (`INDEX_PASS_MS`) then bounds only bookkeeping.

**Replaces.** `Staging::detile` (`texture.rs:1863-1906`) and the CPU halves of phases 1, 4 and 6 of `heap_textures` (`draw.rs:3409-4180`); the 5 ms allowance as the brake on texture latency.

**Feasibility, from source.** Title memory has GPU addresses (`crate::um`, `draw.rs:1775`), and translated shaders already read title memory by address through chunk views (`lower.rs:12197-12229`) and the directory (`memory.rs:1-27`), so the shader's read path exists. Xenia does the same for its console: texture data are loaded by compute shaders, one per format family (`src/xenia/gpu/d3d12/d3d12_texture_cache.cc:39-69` includes `texture_load_*_cs`, dispatched at `:1888` from `LoadTextureDataFromResidentMemoryImpl` `:1597`), with ranges watched for writes (`src/xenia/gpu/shared_memory.cc:142`, `src/xenia/gpu/texture_cache.cc:471-490,607-674`; xenia `95a5c3ee`). RPCS3's texture cache invalidates sections by page protection the same way (`rpcs3/Emu/RSX/Common/texture_cache.h:63-118`, `26c0f450`). Sampling the title's tiled memory directly instead is not shown to be possible: `victory-formats` decodes the console's `256B_S/D`, `4KB_S/D`, `64KB_S/D` and `64KB_Z_X` (`victory-formats/src/texture.rs:40-57`, the RB+ tables of `gfx10SwizzlePattern.h`), while GFX11's pattern file carries 2D tables only for `D`, `D_X` and `ZR_X` modes (`deps/mesa/src/amd/addrlib/src/gfx11/gfx11SwizzlePattern.h:24-1130`), although its mode table still names `64KB_S` (`gfx11/gfx11addrlib.cpp:63`) [inference: whether any GFX11 mode reproduces a console pattern bit for bit was not established; the `X` modes' pipe XOR depends on the console's pipe count, which no source here gives].

**Expected effect.** CPU: phases 1, 4, 6 are 2.4 ms a frame of the 5.15 and most of the longest pass (11.3 ms) in the latest run; those leave the translating threads. Fidelity and frame time together: the control run, before any bound on the passes existed, showed textures 25 ms late and a fit of 36.3 ms at 9,000 draws; the runs with the allowance 30.9-32.4 ms and 1.3-2.7 s late (record §9). Other changes landed between those runs, so the 3-5 ms is not the allowance's alone [inference]. C aims at the allowance's frame time with the control's texture latency. Card: `texture_mb` 5 MB a frame (latest run) detiled on the card is small [inference].

**Fidelity.** Reverts the late textures that the allowance brought (section 6). Also covers the shortcut "a change detiles the whole texture" (`texture.rs:13`) cheaply on the card.

**Size and risk.** Compute shaders for the detile per element size and block-compressed formats, the staging path, GPU hash and read-back: two to three weeks [inference]. Risk low to medium, visual (wrong swizzle shows as garbled textures; the CPU detiler stays as the reference, and the existing test `the_small_texture_of_runs_72_and_73_detiles_the_same_both_ways` `texture.rs:2476` shows how to compare both ways).

**One run.** `picked_textures`: `pass_ms` far below 5.15 and `cut_for_time` near 0; `texture_late written_to_shown` mean far below 1,483 ms; frame fit at 9,000 draws not above 33.2 ms.

### D. Indirect mesh draws as state-template executions

**What.** Runs of indirect mesh executions with the same pipeline, which today differ only in binding (5,476 of 9,975 a frame, latest run), are recorded as one `ExecuteIndirect` whose command signature carries, per record, the user-data constants and root views that `bind` would set (`draw.rs:2042-2194`). In the translation, a title table change is a change of user-data words (the table offsets `record_tables` returns, `draw.rs:2074-2080`) and of root views, which D3D12 indirect arguments can set per command. The per-record argument block is written by our batch clamp pass, which already reads every record of the batch (`indirect/batch.rs:1-13`).

**What differs from the merge already tried** (`VICTORY_INDIRECT_MERGE`, `indirect/merge.rs:1-28`; step 15 of `PERF-PLAN.md`: 0 of 7,516 could join): that rule required identical bindings and counted "root constants only" changes (11 a frame) as the only extendable case; it did not count that, translated, the title's table and view changes are also per-command constants and views.

**Feasibility, from source.** vkd3d-proton sends a signature that needs a state template through device-generated commands (`deps/vkd3d/libs/vkd3d/command.c:18855-18862`, `d3d12_command_list_execute_indirect_state_template_dgc` at `:18295`) and batches such executions (`vkd3d_dgc_batch`, `deps/vkd3d/libs/vkd3d/vkd3d_private.h:3419-3445`). RADV's generated commands for a task-less mesh draw on GFX11 are `DISPATCH_MESH_DIRECT` packets, and a record with a zero count emits nothing (`deps/mesa/src/amd/vulkan/radv_dgc.c:2310-2345`). On the floor a direct mesh draw costs 0.017 µs against 0.198 indirect (record §6). Bindings that change texture states (`table_readable`) or the list's epoch still break a run, as in `merge.rs`.

**Expected effect.** Bounded by the floor's indirect-against-direct gap: about 0.18 µs times 8,200 executions, 1.5 ms a frame [inference], less one preprocess dispatch and barrier per batch, which vkd3d adds. Whether the gap carries over to the title's 1.56 µs mesh draws is the open question of section 2.4.

**Fidelity.** None when the template carries exactly the words `bind` would set.

**Size and risk.** One to two weeks [inference]. Medium: it moves the title's hottest draw path onto vkd3d's and RADV's DGC path, which this project has not used; device loss would show at once.

**One run.** First, no game: a `floor_mesh` variant with state-template executions of 1, 4 and 16 records with per-record constants, against the indirect and direct rows. If it does not beat the indirect row, stop there. Then the game: the `indirect executions per frame` line counts runs joined; fit at 9,000 draws.

### E. Pages placed by how the CPU touches them

**What.** The residency (`um/residency.rs`) brings a page down when the CPU touches it, whatever the touch. With the fault kind recorded (read or write, from the exception record in the handler that ends in `lazy::materialize`), a page that the CPU only writes and the card reads stays on the card, and the CPU writes it through the BAR mapping it already has (pools are created `CPU_ACCESS_REQUIRED`, `docs/DESIGN-UM-PAGE-MOVES.md` §2). Only pages the CPU reads go down.

**Replaces.** "Down when the processor touched them" as one rule (`um/residency.rs`, the `tick` that sends touched pages down; open item 1 of `.claude/session-summary.md`).

**Feasibility.** The fault path and the per-page state exist (`DESIGN-UM-PAGE-MOVES.md` §5-6). x86 has no write-only protection: once a page is open for writing it is open for reading, so a page misjudged as write-only is read from the BAR without a fault [inference: uncached reads over PCIe, slow but correct]. That is the risk to measure first (section 2.4).

**Expected effect.** Targets the hitches, not the mean: touch waits of 20-42 ms in every window, and 3,740 of 4,790 pages that went up came down at a CPU touch (record §9). The card would read those pages from its own memory [inference: part of root cause 3].

**Fidelity.** None.

**Size and risk.** Days for the count; one to two weeks for the policy [inference]. Medium: a CPU that reads a page kept up slows silently.

**One run.** First the count of read against write first touches of up pages. Then: `longest_touch_wait_ms` and pages "down when the processor touched them" in the residency line against 20-42 ms and 3,740.

### F. Fewer drains of our own

**What.** (1) Placed title buffer copies (30 a frame, `host/place.rs`) done by a compute dispatch of ours that writes the destination through a UAV, so the barrier after the copy is a compute-to-all barrier and not a transfer write; `wait_for_all` (`host/place.rs:157-193`, `SYNC_ALL`) before and after is replaced by barriers naming compute and copy only. (2) Joints (21 a frame, `host.rs:1484-1495`) only where a part's wait is not already met by what is before it in the same call.

**Feasibility.** The record notes that after a transfer write that names no image RADV flushes colour and depth (`PERF-PLAN.md` step 15, `radv_src_access_flush`); a compute write does not go through that path [inference: from that note, not re-read here]. Joints exist because a call per part ends in a full drain on this stack (`host.rs:1450-1457`).

**Expected effect.** Unknown until timed: about 93 full waits a frame (latest run) in a frame held at drains 35.6 % of the time. Section 2.4 names the scopes to add first.

**Fidelity.** None if the barriers cover what the copy touches.

**Size and risk.** Days; low to medium.

**One run.** Diagnostics with the new `port:` scopes before and after; normal run: `host barriers per frame: full waits` from about 93 to about 30, and the fit.

### G. BCPack and zlib on the card

**What.** DirectStorage requests with BCPack payloads decoded by a compute shader into their destination (title memory has GPU addresses) instead of on the CPU workers (`dstorage.rs:11-20`, `victory-formats/src/bcpack.rs`).

**Expected effect.** Not tied to a frame figure yet: the record has no measurement of DirectStorage's CPU share or of its part in late textures. CPU rates per thread are 135-244 MB/s for BCPack (`dstorage.rs:758-760`).

**Size and risk.** Weeks; medium. Kept as a candidate only behind the measurement of section 2.4.

## 5. Ranked shortlist

| Rank | Candidate | Figure it targets | Gain | Risk |
|---|---|---|---|---|
| 1 | C. Texture cache on the card | Texture passes 5.15 ms a frame of CPU, textures 1.48 s late; up to 3-5 ms at 9,000 draws between the runs without and with the allowance [inference: not the allowance's alone] | The allowance's frame time without its texture latency; reverts a fidelity regression | Low-medium |
| 2 | A. Resolved records | Light waiting dispatches 3.5 ms above floor; memory waits 3.4-3.8x native | Of the order of the 0.85 ms the first link gave, plus an unknown share of 16.8 ms of draws [inference] | Medium |
| 3 | B. Title compute queues on a host compute queue | 2.7 ms of compute on the title's compute queues | Up to 2.7 ms, less hand-overs | High |
| 4 | D. Mesh draws as state-template executions | 8,200 indirect mesh draws; floor gap 0.18 µs each | Up to about 1.5 ms [inference]; the floor test decides before any game run | Medium |
| 5 | E. Pages by touch kind | Touch waits 20-42 ms; 3,740 of 4,790 up pages down at a touch | Fewer hitches | Medium |
| 6 | F. Fewer drains of our own | About 93 full waits a frame | Unknown until timed | Low-medium |
| 7 | G. BCPack on the card | Not measured | Unknown | Medium |

C first because it is the one change the record already shows the price of from both sides (frame time with and without the allowance, texture latency with and without it), and because it gives back fidelity instead of taking it. A and B are the largest card-time levers that the record bounds. D is decided by a floor test that costs no game run.

## 6. Fidelity regressions the record ties to performance work

| Regression | Patch the record ties it to | Candidate that lets it be reverted or made correct |
|---|---|---|
| Textures 1.3-2.7 s late on average (control 25 ms); "the steadiest run so far, with more visual faults" | The allowance for passes over textures picked by index (`INDEX_PASS_MS`, record §8 and §9) | C: with detile and compare on the card the pass no longer needs an allowance against frame time |
| Much more texture flicker in the second "set" run | Suspects named by the record: the records copy (stale until the audit), one `ExecuteCommandLists` per joined submission, `nosam` (record §9) | Records copy: A gives it a defined update point. `nosam`: already off by default (`run.sh`, record §8). One call per submission: no candidate here; the record's switch `VICTORY_ONE_EXECUTE=0` is the user's control to ask for |
| Flicker with stage-tracked waits | `VICTORY_WAIT_FOR_WRITERS` (step 13), reverted | None needed; reverted |
| Missing geometry and lamps after a translation change | Draws dropped past the per-frame pipeline budget (`pipeline/make.rs:10-22`) | Already met by `run.sh warm` (no pipeline made in play, record §9) |
| Vegetation at its farthest detail for a frame | `VICTORY_THIN_ORDER` (not taken, record §9) | Not in the tree |
| Directly indexed textures and buffers not brought up to date per draw | Shortcuts in `texture.rs:13-16` and `shadow.rs:13-16` | C covers textures uniformly by write watch on the card side |

## 7. How mature layers solve the same problems, and where VIctory stands

| Problem | Mature layer, from source | VIctory today |
|---|---|---|
| Command stream work off the application thread | DXVK records on a CS thread (`src/dxvk/dxvk_cs.h:513`, `DxvkCsThread`, dxvk `c5a1e635`) | Ahead of it: ten translating threads over streams written at the call (`list/thin.rs`) |
| Redundant state | DXVK dirty flags (`src/dxvk/dxvk_context_state.h:26-38`); xenia `current_graphics_root_up_to_date_` (`src/xenia/gpu/d3d12/d3d12_command_processor.h:598`) | Pipeline, root signature, heaps, vertex and index buffers cached; user data and root views set every draw (`draw.rs:2042-2194`). The floor shows this costs nothing measurable on the card (0.054 against 0.041 µs), so no candidate |
| Bindless descriptors | xenia's bindless mode (`d3d12_command_processor.cc:781-783`) puts descriptor indices in constants | Bindless (SM 6.6 heaps) with a translation chain per access (section 1.4): candidate A |
| Many indirect draws | vkd3d-proton DGC with batching (`command.c:18855-18862`, `vkd3d_private.h:3419-3445`); RADV emits direct mesh packets (`radv_dgc.c:2310-2345`) | One `ExecuteIndirect` per title execution after a clamp pass: candidate D |
| Async pipeline compilation | Dolphin's async compiler and ubershaders (`Source/Core/VideoCommon/ShaderCache.cpp:51,69-70`, dolphin `c241bf33`) | Workers and `warm` ahead of play; nothing made in play. No candidate |
| Texture cache with dirty tracking | xenia: GPU texture load shaders and memory watches (section 4 C); RPCS3: protection-based invalidation (`texture_cache.h:63-118`) | Write watch and guards (`watch.rs:1-25`), CPU detile: candidate C |
| Multiple hardware queues | vkd3d-proton maps D3D12 compute queues to a compute family (`device.c:3022-3026`) | One direct queue for all: candidate B |

## 8. Ruled out, and why

| Idea | Why |
|---|---|
| Joining indirect executions with identical bindings | Tried: 0 of 7,516 joinable (`PERF-PLAN.md` step 15). D differs by carrying the bindings per record |
| Waits narrowed by stage | Tried: drain share unchanged, flicker (step 13) |
| Keeping the L2 across barriers | Tried: no gain (step 14) |
| Barriers by resource | The card's drain is by stage in RADV's barrier translation [inference from step 13's reading that a dispatch precedes nearly every barrier]; no source here shows a resource-specific drain |
| Skipping unchanged root constants and views | Floor: 0.054 against 0.041 µs per dispatch without `nosam` (record §6); CPU is not the limit while the card is busy 98 % or more |
| A second submitting thread | The submitting thread works 4.3 ms and waits 14 ms a frame for the card (latest run) |
| A native Vulkan backend | VKtory's capture shows the same row of small pieces (record §3 C); months |
| Sampling title textures in place | Not shown possible: GFX11's pattern tables do not carry the console's 64 KiB `S`/`Z_X` 2D patterns as such, and the `X` modes depend on the console's pipe count (section 4 C) [inference]; it would also need a Mesa change |
| A native GFX10→GFX11 recompiler instead of DXIL | Months; its gain is bounded by the translation's share of card time, which section 2.4 says is not measured. A and the harness timing come first |
| Moving the watch before a move down | Tried, no gain (`docs/tried/watch-before-down.patch`, record §9). E differs by deciding on the fault's kind, not on a second touch within 2 s |
| Frame pacing as a cause of instability | A blocking frame wait that missed its tick ends at once (`frame.rs:209-218`); the windows' spread (24-34 fps) follows draws and hitches |

## 9. Open questions that need a measurement

1. What a title mesh draw's 1.56 µs is made of (section 2.4, first row). Decides D and how much of A reaches the draws.
2. Card time of the clamp passes, placed copies and their full waits, and joints. Decides F.
3. Context rolls per frame behind the 7.5 % of step 12.
4. Translated against shortened chain, in the harness, for the three named pipelines. Sizes A before the translator is changed.
5. Reads against writes among first touches of up pages. Decides E.
6. DirectStorage's CPU time and its share of late textures. Decides G.
7. Whether the remaining 3 ms between the stamped sum and the frame is idle, host passes or present (`VICTORY_CARD_TILES` with an analysis script).
