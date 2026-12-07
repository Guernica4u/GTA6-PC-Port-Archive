# Where the frame time goes on a split-memory PC, and where to win it back

Analysis of VIctory-xmem running GPU-bound on an RX 7900 XTX (Navi31, 20 GB, PCIe 4.0 x16) with a Ryzen 7 7800X3D and 32 GB RAM, on Bazzite with GE-Proton11-15, Mesa 26.3.1 + `patches/mesa.patch`, and vkd3d-proton 71cae09 + `patches/vkd3d.patch`. Written 2026-11-30 against branch `fsr-output` (3183686).

**Status.** This is an analysis from code and from the counters VIctory already logs. **No optimization below has been built or measured.** Gains are estimates with the reasoning given; anything not confirmed in code, a log or a first-party source is marked [INFERENCE]. Section 4 lists the measurements that would confirm or kill each item, cheapest first.

Runtime evidence comes from this session's logs:
- `local/run/play-20261130-133411.log`: 1440p, game's own upscaler, RT on, about 30 min of play.
- `local/run/play-20261130-150959.log`: FSR 4 quality to 1440p, RT off.
- `local/run/play-20261130-151725.log`: FSR 4 balanced to 1440p, RT off.
- `local/perf-counters-snapshot.txt`: a steady-state counter snapshot.

Plus sysfs samples taken while playing. Line numbers refer to the tree at 3183686.

---

## 1. The short version

The game is bound by **fixed per-frame GPU cost**, not by pixels or by the CPU:

- **The GPU is always the limit.** `gpu_busy_percent` sat at 86–98 % in every run. The CPU was 50–60 % idle, the busiest thread was at most 76 %, and the card waited on the CPU only 0.2–1.5 ms per frame (`stats: clock idle_behind_us_ms`).
- **The GPU is busy but not working hard.** Board power was 100–210 W of a 330 W cap at full 2.5–2.7 GHz, and the VRAM controller (`mem_busy_percent`) was only 5–10 % busy.
- **Frame time doesn't track resolution.** FSR balanced renders 22 % fewer pixels than quality and ran at the same fps (27–28).
- **Time outside the title's own shaders.** The repo's own replay of one frame (the yard) measured about 18 ms in the title's dispatches and draws on this card (`crates/victory-shader/src/emit/mod.rs:214-219`). In game, GPU frames take 35–50 ms. The replay is a different scene, replayed "turn by turn", so treat this as an order of magnitude, not a subtraction.

Taken together this looks like a GPU that is **stalled, not saturated**. That fits two families of cost, both created by running a unified-memory console title on a split-memory PC:

1. **Latency of GPU reads from system RAM over PCIe.** 8.9–9.0 GB of title memory lives in RAM and only about 3 GB in VRAM. Some of it is on the dependency chain of nearly every shader.
2. **Serialization: drains, cache invalidations and front-end stalls inserted by the emulation.** These include page-table edits that make submissions drain the GPU, full barriers around placed copies, about 9 k indirect executions fed through clamp passes, and 60–80 kernel jobs per frame.

Each item is a fixed per-draw, per-submission or per-access cost. That explains why resolution changes don't move the frame rate.

### Ranked opportunities

| # | Opportunity | Evidence strength | Expected gain [INFERENCE unless measured] | Effort | Risk |
|---|---|---|---|---|---|
| 1 | Put GPU-hot title memory in VRAM, starting with the title's descriptor view heap (the 185 MB physical pool in the 32-bit range) | Placement rule and pool sizes confirmed in code and log; read rate per pool not measured | Large: 10–30 % of GPU frame time from the heap alone, more if other hot pools follow | Low for an A/B experiment, medium for a robust version | Medium: CPU reads and atomics on BAR memory are slow |
| 2 | Stop page-table edits from draining the GPU at nearly every submission | Code path confirmed (RADV patch → kernel REPLACE → `flush_tlb` → VM flush + pipeline sync); rate estimated from a stderr counter | Medium: 2–15 ms/frame | Medium (RADV patch + Rust batching) | Medium: must still reveal before first GPU read |
| 3 | Indirect-draw emulation: about 9 k executions/frame through clamp passes with front-end-stalling barriers | Counts measured; number of clamp passes unknown (counter bug, §3.3) | Medium to large: 0.5–30 ms/frame, very uncertain | Low to measure, medium to fix | TDR safety is why the clamp exists |
| 4 | Placed title-buffer copies use `SYNC_ALL/ACCESS_COMMON` barriers (2–3 per copy, 30–64 copies/frame) | Code confirmed; counts measured | Medium: 1–5 ms/frame | Low | Low to medium |
| 5 | One `ExecuteCommandLists` per flight, not one per cut part (60–80 kernel jobs/frame → about 17) | Code confirmed; counts measured | Medium: 1–8 ms/frame, overlaps with #2 | Low to medium | Medium: cuts need explicit barriers (arguably needed for correctness already) |
| 6 | Texture refresh drains (RT on) and in-queue PCIe uploads inside drained preludes | Measured: RT 0.38 waits/frame, 3.3 ms/frame CPU wait; 84–116 uploads/frame | Small to medium: 0.5–4 ms/frame | Medium | Medium: GPU detile must match CPU detile |
| 7 | Narrow the title's barriers (pipeline syncs, buffer barriers, `SyncAfter=ALL_SHADING`) | Code confirmed; counts need a diagnostics build | Small to medium: 0.2–2 ms/frame | Low | Low to medium |
| 8 | Early depth honoured for one shader only; loop-limit `discard` in pixel shaders | Code confirmed; number of affected shaders unknown | Small to medium | Low | Visual regressions possible |
| 9 | Async compute: the title's compute queue is merged into the one host DIRECT queue | Code confirmed | 5–15 % of GPU time | High | High |
| 10 | Readbacks by kind (about 16/frame, about 2 needed); VRAM sweep on the submit thread (up to 28.7 ms hitches) | Measured | Small on average; removes hitches | Low | Low |

The gains overlap. #2 and #5 partly attack the same drain. #1 makes the cache invalidations in #2, #4 and #5 cheaper, because after each invalidation the refill comes from VRAM instead of over PCIe. **Do not add these up.**

---

## 2. How the split-memory emulation works today (what matters for performance)

**Where title memory lives.**
- `um.rs` opens its own Vulkan device. It uses two memory types: RAM is `HOST_VISIBLE|HOST_COHERENT|HOST_CACHED` (`crates/victory-gpu/src/um.rs:559-561`) and VRAM is device-local and host-visible through resizable BAR (`um.rs:562`).
- A pool goes to VRAM only if the title's allocation asked for write-combined memory (`um.rs:667-673`; `combined = asked & 0x400 != 0` at `crates/victory-hle/src/modules/xmem.rs:112`).
- `XMemAllocatePhysicalPages` always creates a RAM pool: `um::pool(size, false)` at `xmem.rs:641`. Such a pool moves to the card only if its first mapping lands in a write-combined reservation before first use. The log shows exactly one such move: `a pool of physical pages moved to the card … id=5 mb=710`.
- Result in both runs: `unified memory: 8922–8986 MB in RAM, 3053 MB in VRAM in 29–30 pools`.
- The VRAM room for title memory, `card_mb_for_title=8176`, is never reached; `write-combined title memory left in RAM` never appears. **The placement rule keeps memory in RAM, not lack of room.** Real free VRAM is the tighter limit: 16.8–17.5 of 20 GB was in use.

| Title allocation (from the log) | Size | Where |
|---|---|---|
| committed, protect 0x2404 (WC) at `0xf00400000` | 2,199 MB | VRAM |
| physical pool id=5, mapped write-combined | 710 MB | VRAM |
| physical pool flags 0x380 (streaming pages) | 6,236 MB | RAM |
| physical pool flags 0x280 in the 32-bit range (holds the title's descriptor view heap) | 185 MB | RAM |
| committed GPU heaps, protection 0x22004 | ≥ 2.3 GB | RAM |

(The table follows the UnifiedMemory research notes; the `XMemAllocatePhysicalPages mb=710/185/6236` and `moved to the card … id=5` lines were re-checked in `play-20261130-150959.log`.)

**How the GPU sees it.**
- The title's 40-bit address space is covered by 3,840 MB "mirror" chunks, each a D3D12 heap opened from the address with a placed buffer over it (`um.rs:1267-1309`, `crates/victory-gpu/src/inplace.rs:1-35`).
- The patched RADV backs each chunk with an arena VA and maps every title alias into it with `AMDGPU_VA_OP_REPLACE`. Pending changes are flushed at **every** `cs_submit`, before the CS ioctl (`patches/mesa.patch:1427`, `radv_amdgpu_um_flush`). "Keep" mode is hard-coded on (`patches/mesa.patch:261`).
- Pages appear to the CPU on first touch (a fault, then `mmap`). They appear to the GPU on first GPU want, `lazy::want` → `reveal` (`crates/victory-gpu/src/um/lazy.rs:139-184`, `598-657`).

**How shaders reach descriptors.** With "records" on (log: `records: the card reads the title's view records and its memory by address`):
- every buffer or texture access in a translated shader first loads a 16-byte record from the title's **own** view heap, through mirror chunk 0 (`crates/victory-shader/src/emit/lower.rs:11843-11886`, `crates/victory-gpu/src/records.rs:456-469`);
- buffers then do one more dependent table load, and textures do two hashed probes, before the actual descriptor load (`lower.rs:11906-12059`);
- the records/slots tables themselves are in VRAM (`card=true` in the log);
- the title's view heap is in title memory. In this run it starts at `0x9400000` (`port_descriptors … start=0x9400000`), in the 32-bit range backed by the 185 MB RAM pool.

So the **first** load in that dependency chain is from system RAM, and that latency is paid per wave, per draw. Note that vkd3d's own shader-visible heaps are VRAM (`deps/vkd3d/libs/vkd3d/resource.c:11021-11039`); the RAM hop is the title-heap record read, not the host descriptor fetch.

**How submissions flow.**
- Title lists are translated on 10 threads while the title records (`crates/victory-gpu/src/list/thin.rs:40-41`).
- A title memory-value wait **cuts** the host list (`crates/victory-gpu/src/list.rs:321-384`).
- One sender thread serves all title queues in one ordered line (`crates/victory-gpu/src/queue/behind.rs:1-45`) onto **one** host DIRECT queue (`crates/victory-gpu/src/host.rs:843-846`).
- Each cut part is sent with its own `ExecuteCommandLists` (`host.rs:4120-4131`). vkd3d turns each call into one `vkQueueSubmit2`, so one kernel job (`deps/vkd3d/libs/vkd3d/command.c:25771-25912`).

Measured per frame:

| Counter | Value |
|---|---|
| sender submissions | 55–70 |
| flights | about 17 |
| host lists | about 240 |
| list calls translated | 58–78 k, in 55–100 ms summed over threads |
| draws | 6–12 k |
| indirect executions with arguments in place | 4.5–12 k |
| placed buffer copies | 30–64 |

---

## 3. Opportunities in detail

### 3.1 Put GPU-hot title memory in VRAM (ranked #1)

**Problem.**
- Placement is decided once, at allocation, from the console's write-combined bit. On the console, cached memory is just as fast for the GPU. Here every GPU read of it crosses PCIe.
- PCIe 4.0 x16 carries about 31.5 GB/s per direction ([PCI-SIG](https://pcisig.com/specifications/pciexpress/)), against 960 GB/s for this card's GDDR6 ([AMD RX 7900 XTX specs](https://www.amd.com/en/products/graphics/desktops/radeon/7000-series/amd-radeon-rx-7900xtx.html)). Each miss is a round trip of the order of a microsecond.
- The kernel maps cached GTT as snooped (`AMDGPU_PTE_SNOOPED`; [amdgpu_ttm.c](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/amdgpu_ttm.c)). Infinity Cache sits in front of local GDDR6, so it doesn't help reads of system memory [INFERENCE from AMD's description of the cache].
- Small dependent loads, like the record → table → descriptor chain above, are latency-bound. This pattern matches the measurements: CUs "busy" waiting on loads, low power, an idle VRAM controller, and no sensitivity to resolution [INFERENCE].

**What's hot and in RAM.**
- **The title's descriptor view heap** (185 MB pool). Every translated shader reads it.
- **In-place indirect-argument ranges.** Several of the busiest 1 MiB ranges (about 800–1,100 mesh executions per frame each) are in the same RAM pool. Others (`0xf11100000`, `0xf49b00000`) are in the VRAM pool. These are culling outputs that GPU compute writes and GPU mesh shaders read: two PCIe crossings for data the CPU never needs.
- **At least 2.3 GB of committed GPU read/write heaps (`0x22004`).** Buffers in them are used in place (`73973 title buffers and windows in place` in the RT log).

**Proposed changes, cheapest first:**
1. **Experiment: force the 185 MB physical pool to VRAM.** Create it with `combined=true` at `xmem.rs:641` when it is the 32-bit-range pool. This is one flag behind an environment switch (none exists in `um.rs` today), e.g. `VICTORY_UM_CARD=low`. It answers the main question of this document in one run.
2. **Robust version: a VRAM twin of the view heap's records.** Keep the CPU copy in RAM and upload only the slots that changed since the last submission; `port_descriptors` already counts them, about 140–170 k slots per frame × 16 B ≈ 2–3 MB/frame. Point `records()` chunk 0 at the twin. `records.rs` already does this for its own tables.
   - This avoids the risk of option 1: the title also memcpys and memmoves descriptor tables inside its heap on the CPU (`memcpy/memmove calls into the heap 8–10 k/frame`). With the heap in BAR VRAM those become uncached CPU reads.
3. **Same treatment for GPU-produced, GPU-consumed ranges** (culling outputs, indirect sources): VRAM backing, with a copy back only when the CPU actually reads them.
4. **Placement by telemetry for the `0x22004` heaps** once §4 E5 exists. Promote within real free VRAM. The texture pool holds about 4.7 GB of host copies that nothing showed at the last look, plus about 2 GB of free blocks (RT log, 13:06), so room can be made by evicting by age instead of waiting for pressure.

**What breaks if you overdo it.**
- **CPU reads of BAR VRAM are uncached.** The code already has a streaming-read path for that case (`host.rs:6784-6791`, `crates/victory-gpu/src/safecopy.rs:184-220`).
- **Locked CPU operations on non-write-back memory are bus locks** ([kernel docs, buslock](https://github.com/torvalds/linux/blob/master/Documentation/arch/x86/buslock.rst)). Any title lock-free structure in promoted memory becomes a severe CPU stall.
- Rule of thumb: promote memory the CPU writes but rarely reads. Never promote memory that holds CPU atomics.
- **VRAM overcommit makes TTM evict,** which is worse than PCIe reads. Free VRAM is only about 2.5–3 GB today.

**How to know it worked.** fps up and `gpu_wait_ms` down at the same spot. `mem_busy_percent` and board power up. **Resolution sensitivity returns**, i.e. FSR balanced becomes faster than quality. The log's `MB in VRAM` grows by about 185 MB.

### 3.2 Page-table edits drain the GPU at (nearly) every submission (ranked #2)

**Mechanism** (verified in the patch, kernel path from upstream source):
- RADV maps title aliases with `AMDGPU_VA_OP_REPLACE` onto ranges that are always mapped already, either to the zero BO or to an older page. The flush runs inside `radv_amdgpu_winsys_cs_submit` before every CS (`patches/mesa.patch:1427`).
- In the kernel, REPLACE moves the overlapped mappings to `vm->freed` ([amdgpu_vm.c](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/amdgpu_vm.c)). `amdgpu_vm_clear_freed` then syncs to the VM's earlier submissions and calls `amdgpu_vm_update_range(…, flush_tlb=true)`.
- The next CS sees a newer `tlb_seq`, gets `vm_needs_flush`, and emits a VM flush plus `emit_pipeline_sync`: a wait for the ring to drain ([amdgpu_ids.c](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/amdgpu_ids.c), [gfx_v11_0.c](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/gfx_v11_0.c)).

**Evidence.** RADV's stderr counter `unified memory on the card: N ranges written` advances by about 8–12 k per 10 s in game, i.e. **30–90 ranges per frame**, against about 60 submissions per frame. So most submissions may start behind a drain and a TLB flush. [INFERENCE: the counter prints at most every 10 s and counts ranges, not ioctls; ftrace (§4 E2) gives the real VM-flush-per-job ratio.]

**Why it hurts more here.** The drain empties the pipe at each job boundary: a ramp-down/ramp-up bubble at low occupancy, which fits the "busy at low power" pattern. The TLB flush then forces page walks over 64 KiB, and in RAM often 4 KiB, title mappings.

**Proposed changes.**
1. **Don't flush in every `cs_submit`.** Flush pending reveals only before a submission that actually names a pending range. `um.rs` already knows which ranges lists ask for (`want`/`gpu_at`). Otherwise batch them to once per flight or per frame. Fewer, larger REPLACEs don't avoid the sync; batching so one sync covers many changes does.
2. **Skip REPLACEs that change nothing.** The "already there" check (`mesa.patch:704-708`) almost never hits; extend it to whole runs and check on the Rust side before `show_as`/`reveal`.
3. **Longer term:** with a VRAM twin of hot ranges (3.1), the GPU reads through stable VAs, and title remaps become copies instead of page-table changes.

**Gain** about 2–15 ms/frame [INFERENCE]. **Risk:** a reveal delayed past the submission that reads the page shows zeros or stale data, so keep "flush before any CS that names the range".

### 3.3 Indirect-draw emulation (ranked #3)

**Mechanism.**
- Every title `ExecuteIndirect` reads its arguments from a scratch buffer that a compute clamp pass wrote, so garbage arguments can't cause a TDR (`crates/victory-gpu/src/indirect.rs:1-8`).
- Each clamp pass or batch ends with `COMPUTE_SHADING → EXECUTE_INDIRECT` (`crates/victory-gpu/src/waits.rs:157-163`). RADV lowers that to a CS partial flush plus `PFP_SYNC_ME`, which stops the command processor's prefetch (`deps/mesa/src/amd/vulkan/radv_cmd_buffer.c:7877-7925`).
- Batches hold up to 256 jobs (`crates/victory-gpu/src/indirect/batch.rs:17`). A batch is closed whenever a title barrier follows any draw whose shaders *can* store to buffers; unknown code counts as storing (`crates/victory-gpu/src/draw.rs:5120-5158`, `crates/victory-gpu/src/pipeline.rs:226`).
- Each title execution remains its own one-record `ExecuteIndirect`.

**Evidence.**
- `indirect executions with arguments or count in place per frame: 7–11 k`, about as many as draws. The busiest ranges are mesh dispatches, with `~36–44 k groups asked per frame`, so about 5 groups per dispatch: tiny executions where the fixed cost dominates.
- **The log can't say how many clamp passes there are.** The "of them N clamped after every shader write" figure always equals the total, because the counter adds `true` unconditionally (`draw.rs:292-294`). The real batch counter is in diagnostics builds only (`indirect/batch.rs:423-432`).

**Proposed changes.**
1. **Measure first:** passes per frame (diagnostics build), and a `port: indirect clamp` GPU timestamp label next to the existing ones in `host/rtstamps.rs`.
2. **An experiment switch that skips the clamp** for in-place arguments gives the upper bound in one run.
3. **Keep batches open across barriers whose draws didn't write the batch's source range:** track writes per range, not per list.
4. **Merge consecutive one-record executions with identical state** into one `ExecuteIndirect` with `MaxCommandCount=n`. The window logic already detects fixed-stride walks (`draw.rs:5344-5369`).

**Gain.** Anywhere from 0.5 to about 30 ms/frame depending on the pass count [INFERENCE]. This is the widest uncertainty in the report and the cheapest to resolve.

### 3.4 Placed buffer copies wrapped in full barriers (ranked #4)

**Mechanism** (verified):
- `wait_for_all` issues a global `SYNC_ALL→SYNC_ALL`, `ACCESS_COMMON→ACCESS_COMMON` barrier (`crates/victory-gpu/src/host/place.rs:177-191`). `place_copy` calls it 2–3 times per copy (`place.rs:257, 276, 294`).
- vkd3d maps that to `ALL_COMMANDS` + `MEMORY_READ|WRITE`. RADV then drains PS/VS/CS, syncs PFP to ME, flushes and invalidates CB/DB, and **invalidates GL2**, because a global barrier names no image (`radv_cmd_buffer.c:8019-8044`).

**Evidence.** `title buffer copies at their place in the lists, per frame: 30–64 of 136–306 KB, all of them out of what shaders wrote` → about 65–190 full drains with an L2 invalidate per frame. After each L2 invalidate, data in system RAM (3.1) is fetched again over PCIe.

**Change.**
- Do placed copies with a small compute UAV copy, bracketed **per run of copies** with one narrow barrier pair: before, `ALL_SHADING/UNORDERED_ACCESS → COMPUTE_SHADING/UNORDERED_ACCESS`; after, `COMPUTE_SHADING/UNORDERED_ACCESS → ALL_SHADING|EXECUTE_INDIRECT|INDEX_INPUT`.
- Keep `ALL/COMMON` only where a copy feeds a texture copy (`place_source`).
- **Gain** about 1–5 ms/frame [INFERENCE]. **Effort** low: one file plus a shader.

### 3.5 Kernel jobs per frame: one `ExecuteCommandLists` per flight (ranked #5)

**Mechanism.**
- Parts cut at memory-value waits are submitted "in calls of their own" (`host.rs:4120-4131`, verified), plus a `card_before` list when host copies changed (`host.rs:3633`). That makes about 60–80 kernel jobs per frame against about 17 flights.
- Every job starts with a GL2 write-back and invalidate twice: once in RADV's GFX11 preamble (`deps/mesa/src/amd/vulkan/radv_queue.c:1076-1090`) and once in the kernel's `emit_mem_sync` ([gfx_v11_0.c](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/gfx_v11_0.c)).
- Jobs that follow a page-table edit also drain (3.2).

**Change.**
- Send one `ExecuteCommandLists` per flight and put an explicit global barrier at each cut.
- That barrier is arguably needed for correctness anyway. Today a part waiting on a "met" memory value is ordered after its producer only by queue position, and RADV notes that amdgpu doesn't wait between jobs on one ring unless asked (`radv_queue.c:1684-1686`) [INFERENCE: whether the CP's in-order IB execution already covers it depends on what the producer writes].
- **Gain** about 1–8 ms/frame, overlapping with 3.2 [INFERENCE].

### 3.6 Texture refreshes: drains (RT on) and uploads inside drained preludes

**What is cheap already.**
- No title texture is ever sampled across PCIe. Every sampled texture is a detiled host copy in VRAM.
- CPU detile and change detection run in about 0.02 ms/frame median. Version stamps skip about 2.9–4.2 GB/s and read about 9–11 MB/s, with 0 audit misses.

**F1, RT on only.**
- A texture whose title memory overlaps an in-flight GPU write makes the submitter wait for **all** flights to land, then detile on the CPU (`host.rs:2409-2413`, `2744-2753`).
- RT run: 0.38 waits/frame, 3.3 ms/frame of waiting (p90 6.4 ms), all booked to "a texture". The FSR (RT off) run has none.
- Fix: refresh these on the GPU timeline, with a compute detile reading title memory through the unified mapping, or a plain buffer→texture copy for linear ones.

**F2.**
- Re-uploads (84–116 per frame, 4.8–8 MB) are recorded in a per-list prelude on the graphics queue. They sit between transitions that drain all shader stages (`host.rs:4986-5160`), and their source is cached system RAM, so the drained pipe waits on PCIe.
- Only first uploads use the copy queue (`crates/victory-gpu/src/texture/ahead.rs:1-13`).
- Fix: send all re-uploads through that path, with one prelude per submission.

**Gain** about 0.5–4 ms/frame combined [INFERENCE]. `VICTORY_PORT_TIMES=1` in a diagnostics build already has `port: texture uploads` and the `port: prelude barriers before/after` stamps to settle it.

### 3.7 Narrower translation of title barriers

**Today.**
- Title "pipeline syncs", barriers that name a buffer, and "unnamed" barrier groups all become a legacy NULL UAV barrier (`list.rs:826-834`, `1601-1643`). vkd3d widens that to all shader stages plus acceleration-structure builds, and RADV adds `PFP_SYNC_ME`.
- On the precise path `SyncAfter` is always `ALL_SHADING` (`waits.rs:140-155`). That throws away the title's consumer stage: a pixel-only consumer could otherwise acquire later (`radv_cmd_buffer.c:8049-8076`).

**Fix.** Decode the console sync flags into precise global barriers and pass the title's `sync_after` through. **Gain** about 0.2–2 ms [INFERENCE]; counts come from the diagnostics line `waits per frame (precise …)` (`waits.rs:228-285`).

### 3.8 Shader-side items

- **Early depth.**
  - The console's `DEPTH_BEFORE_SHADER` bit is honoured for exactly one shader hash (`crates/victory-shader/src/emit/mod.rs:864-877`, verified). Every other memory-writing pixel shader runs late-Z with HiZ rejection disabled (`deps/mesa/src/amd/vulkan/radv_shader.c:2024-2034`).
  - Proposal: honour the bit generally behind a switch. It's part of the translation, so the shader cache must key on it.
  - Note: **`VICTORY_EARLY_DEPTH` in `run.conf` is read by nothing** (no match in `crates/` or `apps/`).
- **Loop-limit `discard`.** Loops with an unconditional back edge exit through `discard` in pixel shaders (`lower.rs:18080-18084`, `18343-18356`). That turns on kill for shaders the title compiled without it, which weakens early-Z. Exit without `discard`, and skip counters on provably bounded loops.
- **Hoist record lookups** to a common dominator. Today they're memoised only per (block, locator) (`lower.rs:11878-11880`).
- **Mesh output counts** are always declared at the maxima instead of the console's allocated counts (`lower.rs:6937-6970`, `2496-2500`).

Gains are small to medium each and unmeasured. A shader census (`VICTORY_SHADER_CENSUS`) can count the affected shaders first.

### 3.9 Async compute (high effort)

**Today.** All title queues run in one order on one host DIRECT queue (`host.rs:843-846`, `queue/behind.rs:9-12`). The roughly 45 per-frame "waits for memory values met by a flight's bottom-of-pipe write" are cross-queue dependencies resolved by that serialization, which costs no GPU time but rules out overlap.

**Change.** Giving title compute its own host COMPUTE queue, with fences at those dependencies, would let culling and depth-pyramid work fill graphics bubbles ([AMD GPUOpen on concurrent queues](https://gpuopen.com/learn/concurrent-execution-asynchronous-queues/)). **Gain** 5–15 % [INFERENCE]. It touches flights, the relay and the memory-model assumptions in `host.rs`, so it should wait until 3.1–3.5 have shown what's left.

### 3.10 Smaller items

- **Readbacks by kind.** `texback` copies back every texture of four kinds (`crates/victory-gpu/src/texback.rs:27-56`): about 15–16 GPU→RAM copies per frame, each with barriers. The module docs name two textures the CPU actually reads (`texback.rs:4-7`). Learn the set and copy those only. About 0.1–0.5 ms/frame.
- **VRAM-pressure sweep on the submitting thread** (`crates/victory-gpu/src/resource.rs:2292-2496`). In the RT run under pressure, a look took 1.13 ms on average and up to 28.7 ms, once a second. That's a lost frame for the only thread feeding the GPU, and a candidate for the 6–11 fps dips (not yet correlated per frame). Move it to a helper thread or bound its work per call.
- **Depth twins:** 5–9 copies into depth and 4–8 into twins per frame. These come from the host not giving depth textures unordered access, not from split memory. Skip copies that aren't needed; the existing checks are at `host.rs:4917-4920`.

### Not worth chasing now

- **CPU list translation:** 58–78 k calls in 55–100 ms across 10 threads, and the card waits on it only 0.2–1.5 ms per frame.
- **The 256-lists-in-the-air cap:** its waits are backpressure from a busy GPU; raising it only adds latency.
- **Descriptor-slot translation:** about 0.5–0.7 ms/frame of CPU, 0 pages scanned. Host descriptor heaps are in VRAM.
- **CPU detiling and DirectStorage decode:** these affect texture pop-in latency, not fps.
- **Wave size, `VICTORY_SHADER_OPT` WIDE:** the repo measured both as worth nothing (`emit/mod.rs:214-219`, `emit/bitcode/opt.rs:55-61`).
- **The NaN guard and bounds selects:** a few ALU operations each.
- **"Native" pipelines** (`VICTORY_NATIVE_COMPUTE`): they restore missing title work, which adds GPU time.

**Watch the sender thread.** It reports 32–50 ms of `busy_ms` per frame, part of which is waiting. If the GPU items above cut more than about 15 %, the sender may become the limit. Split its time with `VICTORY_TIMELINE` before relying on GPU wins turning into fps.

---

## 4. Measurements that settle this, cheapest first

| ID | Question | How | Decides |
|---|---|---|---|
| E1 | Is PCIe read latency of RAM-resident title memory the main stall? | Add the `VICTORY_UM_CARD=low` experiment switch (3.1 step 1). Same spot, compare fps, `gpu_wait_ms`, `gpu_busy_percent`, `power1_average` and `mem_busy_percent`, at FSR quality and at balanced. | 3.1. If fps rises and balanced pulls ahead of quality, this is the lever. |
| E2 | How many jobs start behind a VM flush and drain? | `sudo trace-cmd record -e amdgpu:amdgpu_vm_flush -e amdgpu:amdgpu_sched_run_job -e amdgpu:amdgpu_cs_ioctl -e amdgpu:amdgpu_vm_bo_update sleep 5` in game ([tracepoints](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/amdgpu_trace.h)). Ratio of `vm_flush` to `run_job` on gfx. | 3.2, 3.5 |
| E3 | Front end or shader/memory bound? | `umr --top` while playing ([umr](https://gitlab.freedesktop.org/tomstdenis/umr)). High CP/PFP busy with low SPI/SQ busy means serialization (3.2–3.5, 3.7); high TA/TCP means memory latency (3.1). | Ordering of everything |
| E4 | Where in the frame is the time? | RGP capture through RADV: `MESA_VK_TRACE=rgp MESA_VK_TRACE_TRIGGER=/tmp/trigger`, then `touch /tmp/trigger` (`deps/mesa/docs/envvars.rst:382-426`). Look at the barrier list (CB/DB flush, L2 invalidate, PFP sync ME and their durations), gaps between IBs, occupancy in mesh/indirect phases, and instruction timing of the record-load chain. | 3.1, 3.3, 3.4, 3.7, 3.8 |
| E5 | Counts the release build hides | `PROFILE=diag ./build.sh` (inside the `development` distrobox), then read: `sized indirect batches per frame: N passes` (`indirect/batch.rs:429`); `waits per frame (precise …)` (`waits.rs:228-285`); `waited for flights, per frame … for a texture` (`host.rs:2659-2700`); with `VICTORY_PORT_TIMES=1`, the `port:` GPU stamps for uploads, prelude barriers and twin copies (`host/rtstamps.rs:168-200`). | 3.3, 3.6, 3.7 |
| E6 | Clamp upper bound | Experiment switch that executes in-place records without the clamp. | 3.3 |
| E7 | Sender headroom | `VICTORY_TIMELINE` on the diagnostics build; split the sender's `busy_ms` into Present, the 256-list waits, submit stages and `ExecuteCommandLists`. | Whether GPU wins become fps |
| E8 | Free A/Bs available today | `RADV_LAZY_L2_WRITEBACK=0` against the default. `RADV_DEBUG=info` to confirm `tcc_rb_non_coherent=0` on Navi31 (the premise that narrow barriers skip the L2 invalidate). | 3.4, 3.7 |

Notes on tooling:
- **`pcie_bw` doesn't exist on this card.** amdgpu doesn't implement it for Navi31 ([amdgpu_pm.c](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/pm/amdgpu_pm.c)), and I confirmed the file is absent on this machine. PCIe traffic has to be inferred from CPU-side DRAM counters (the Zen 4 `amd_umc` PMU in `perf stat`) or from E1.
- **No switch exists today** for joins/parts, the clamp, placed copies or um placement. Every A/B above except E2–E4 and E8 needs a small code change first. Adding those switches is the best first investment.

---

## 5. Bugs and misleading telemetry found along the way

- `draw.rs:292-294`: `IN_PLACE_INDIRECT[1]` adds `u64::from(true)`, so "N clamped after every shader write" always equals the total and carries no information.
- `memory.rs:1299-1322`: "copies … in the PC's memory" classifies by D3D12 heap type. In-place mirrors are always custom L0 heaps, even over VRAM pools, so the line mixes VRAM and RAM. It should use `um::touches_card`/`um::resident` before anyone uses it to decide placement.
- `run.conf`'s commented `VICTORY_EARLY_DEPTH=1` is read by no code.
- `um.rs:644`'s error text names `RADV_VUM_KEEP`, which the RADV patch no longer reads: keep is hard-coded at `patches/mesa.patch:261`.

---

## 6. Suggested order of work

1. Add the experiment switches: um placement class, clamp off, one ECL per flight, narrow placed-copy barriers. Fix the indirect counter.
2. Run E1, E2 and E3 at one fixed spot, with FSR quality and RT off. That decides between "memory latency" (3.1) and "serialization" (3.2–3.5) as the dominant cost.
3. Do whichever wins, then E4 (RGP) to see what's left.
4. Re-check the sender thread (E7) before expecting more fps from GPU work.
5. RT-specific items (3.6 F1, hardware BVH intersection) only once the non-RT frame is under control.

Detailed per-subsystem notes, with more line references, were produced during this analysis and are summarised above. Their raw versions are session artifacts, not part of the repo.
