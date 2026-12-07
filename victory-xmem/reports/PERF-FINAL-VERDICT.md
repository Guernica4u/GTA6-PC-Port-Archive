# Final verdict: improving performance on a split-memory PC

Written 2026-11-30 on branch `fsr-output` (merge `6feb2c5`, which includes main `baf0468`). This document compares three things:

1. **The earlier analysis:** `reports/PERF-SPLIT-MEMORY.md`, written against main `cd811c1`.
2. **The new main:** commits `cd811c1..baf0468`. The relevant ones are "hw rt" `90338ca` (page residency, hardware BVH node test) and four small correctness fixes. Evidence: session notes on the main delta, summarised in §2.
3. **VKtory:** https://github.com/vktory6/VKtory at `8a3cb80`. It replaces vkd3d-proton and the host D3D12 path with a raw-Vulkan renderer running inside Wine. Evidence: `reports/MERGE-ANALYSIS-VKTORY.md`, with VKtory paths cited as `VK:<path>:<line>` at that SHA.

**Status.** Nothing below has been built or measured. The numbers for our tree come from this session's play logs, which predate the merge. VKtory's numbers are its own, measured on an RX 9070 XT with a Ryzen 7 5800X. Estimates are marked [INFERENCE].

---

## 1. Verdict

**Stay on the xmem architecture (D3D12 through vkd3d-proton, patched RADV), and take three ideas from VKtory's direct-Vulkan approach.** Don't switch renderers now. The reasons:

- **VKtory is not faster today.**
  - By its own numbers: 22–23 fps in the prison cell, 17–19 fps standing at the house, 12.9 fps looking at the city (VK:docs/ROADMAP.md:22-26, 74-90). This session measured us at 24–28 fps with FSR at 1440p.
  - **It has two walls where we have one.** Its renderer CPU thread costs 33–65 ms a frame on top of 35–50 ms of GPU time (VK:docs/ROADMAP.md:28-29, 79-90). We are GPU-bound with the CPU half idle.
  - **It doesn't target our card or our features.** It aims at RDNA4. Its only 7900 XTX notes (VK:docs/findings.md) date from before VKtory, from the base fork. FSR output would need a Vulkan FidelityFX path (L effort, see the merge analysis §6).
- **Its gains don't come from Vulkan itself.** They come from a handful of design decisions, and each one can be re-implemented inside our tree:
  - descriptors resolved on the CPU into VRAM, so shaders don't chase title records in system RAM;
  - page-table edits batched once per reading submission, not at every kernel submit;
  - all indirect-argument clamps of an epoch sharing one barrier;
  - about 18 kernel jobs per frame against our 55–70.
- **It confirms our diagnosis.** VKtory measured the cost at the centre of `PERF-SPLIT-MEMORY.md` #1 directly:
  - A dependent random read ("chase step") over cached system RAM took **634 µs, against 13.9 µs in VRAM: about 45× slower**, while streaming bandwidth was 26 GB/s against 313 GB/s (VK:greenfield/README.md:71-79).
  - It ended up with the same placement as us: about 3 GB of title memory in VRAM and about 8.9 GB in system RAM (VK:greenfield/umem/src/lib.rs:53-60, VK:docs/ROADMAP.md:36).
  - Its "GTT master + VRAM replica" fix is planned but not built. Our new main already ships a version of that: `um/residency.rs`.
- **Merging in either direction is out of reach.** Taking their renderer means replacing our 106k-line `victory-gpu`, the shader output ABI and the memory half of `xmem.rs` (XL, weeks), and losing FSR output. Their tree can't take our core (patched RADV, records, in-place mirrors) by design ("stock RADV" rule). See the merge analysis §6.

**What to watch.** If VKtory gets its renderer thread under its GPU time, supports RDNA3, and has a Vulkan FSR path, look again. A direct ISA→SPIR-V translator, which it plans after its 30 fps work (VK:docs/ROADMAP.md:341-356), would mainly cut shader translation and warm-up time, not frame time [INFERENCE].

---

## 2. Each cost item across the three trees

Numbering follows `PERF-SPLIT-MEMORY.md` §1.

| # | Cost | xmem before (`cd811c1`) | xmem now (`baf0468`) | VKtory (`8a3cb80`) | What to do in our tree |
|---|---|---|---|---|---|
| 1a | Shaders read the title's descriptor records from system RAM | Yes. Each access starts with a record load from the 185 MB RAM pool (`lower.rs:11843-12059`) | **Still yes.** The pool is now movable, but the title rewrites heap pages on the CPU every frame. Residency withdraws those pages from the card and stops promoting them after repeated CPU touches, so they most likely stay in RAM (`um/residency.rs:296-356, 509-521`) [INFERENCE] | **No.** Descriptors are resolved on the CPU into a bindless `VK_EXT_descriptor_buffer` in VRAM; no record reads in shaders (VK:greenfield/vkback/src/layout.rs:1-62, `lib.rs:1695-1712`). Cost moved to its CPU: 11–25 ms/frame of slot resolution | **Build a VRAM twin of the records** (P1, §3) |
| 1b | Other GPU-hot data in RAM: indirect arguments, culling outputs, streaming pool | Placement fixed by the write-combined bit | **Partly fixed.** Pages the GPU uses and the CPU doesn't touch are promoted at ≤ 8 MiB/s while keeping 768 MB VRAM free (`residency.rs:488-569`). The committed `0x22004` heaps are not movable (`xmem.rs:239-240`) | Same fixed placement; title VRAM capped at 3,584 MiB (VK:crates/victory-hle/src/modules/umem.rs:127-130) | Measure residency first (P0); then make `0x22004` movable (P5) |
| 2 | Page-table edits drain the GPU and flush its TLB | Flush in every `cs_submit` (`mesa.patch`) | **Unchanged, slightly worse.** Still in every `cs_submit` (`mesa.patch:1818`), now one page-table edit per 64 KiB page in movable pools | Batched: one sparse-bind flush per reading submission, coalesced; still about 0.38 ms each, about 97k per boat run (VK:greenfield/umem/src/binds.rs:1-50; VK:docs/ROADMAP.md:101-107) | **Batch the flush** (P2) |
| 3 | Indirect-argument clamp barriers (`PFP_SYNC_ME`) | One per batch of ≤ 256, closed at most title barriers | Unchanged | One barrier per epoch for all its clamps (VK:greenfield/vkback/src/sync.rs:142-215) | **Clamp per epoch** (P3) |
| 4 | Placed copies wrapped in `SYNC_ALL` barriers | 2–3 per copy (`host/place.rs:177-191`) | Unchanged | Global barrier with narrowed source and `ALL_COMMANDS` destination (VK:greenfield/vkback/src/sync.rs:22-50) | Narrow barriers plus a compute copy (P4) |
| 5 | Kernel jobs per frame | 55–70 | Unchanged, plus ≤ 1 small job/s from page moves (`mesa.patch:1140-1210`) | about 18 per present (VK:greenfield/vkback/src/submit.rs:33-40) | One `ExecuteCommandLists` per flight (P4) |
| 6 | Texture refresh waits (RT on); uploads inside drained preludes | Yes | Unchanged | Uploads on the same queue in a setup buffer; refill bursts of 75–84 ms (VK:docs/ROADMAP.md:141-147) | Later (P6) |
| 7 | Coarse translation of the title's barriers | NULL UAV barriers, `SyncAfter=ALL_SHADING` | Unchanged | Source narrowed, destination always everything | Later (P6) |
| 8 | Early depth for one shader only; `discard` from loop limits | Yes | Unchanged | Not examined | Later (P6) |
| 9 | Async compute | None; one DIRECT queue | Unchanged | None; one queue (VK:docs/learnings/parity.md:482) | Last (P7) |
| RT | Software BVH node tests | Yes | **Fixed.** Hardware `image_bvh64_intersect_ray` through `RADV.bvh64` (`90338ca`; `intersect.rs:535-574`), on by default with RT | Software; hardware test is on its roadmap, citing our patch (VK:docs/ROADMAP.md:160-173) | Done. Next: check that BVH pages get promoted |
| CPU | Renderer CPU cost | Not a limit (card waits 0.2–1.5 ms/frame) | Unchanged | **33–65 ms/frame: a wall** | Keep it that way: P1 adds CPU work, so watch the sender thread |

Summary: the new main adds **page residency** and **hardware RT**, but leaves the biggest structural item (1a) and all the serialization items (2–5) as they were. VKtory solved 1a, 2 (partly), 3 and 5 in its own design, at a CPU cost we don't need to pay.

---

## 3. The plan, in order, with gates

Every step has a measurement gate. Don't start the next step until the gate is read.

### P0. Rebuild and measure the new main (one run, no code)

1. **Rebuild the patched drivers.** Inside the `development` distrobox run `./setup.sh mesa vkd3d prefix`. The new Mesa patch and the new `vkd3d.dxil-spirv.patch` are needed for page moves and the hardware node test. Without them, paging logs that it can't move single pages and the node test stays in shader code.
2. **Expect a slow first start.** The shader cache is invalidated (translator version 7→10), so pipelines are prepared again.
3. **Measure.** At one fixed spot, FSR quality, RT off, play with `VICTORY_PAGES=1` and then with `VICTORY_PAGES=0`. Compare:
   - fps and `gpu_wait_ms`;
   - `gpu_busy_percent`, `mem_busy_percent` and board power;
   - the new `page residency:` log line: MB on the card per pool, and "struck" MB for the 185 MB heap pool.
4. **Gate.** If paging raises fps and `mem_busy_percent`, memory placement really is the lever, and P1 is the biggest remaining item. If the heap pool shows mostly "struck", P1 is required, not optional.
5. **If RT matters to you,** add one RT run with `VICTORY_BVH_HARDWARE=1` vs `0`.

### P1. Take the record reads in shaders off system RAM (largest expected gain)

**Approach, after VKtory, adapted to our design:**
- Keep the title's heap where it is, CPU-side in RAM. Keep a **VRAM twin of the 16-byte view records** and point the shaders' record base, mirror chunk 0 of `records()`, at it.
- Upload only the slots that changed since the last submission. `port_descriptors` already tracks them: 140–170k slot notifications per frame × 16 B ≈ 2–3 MB per frame, as one copy per submission.
- `records.rs` already keeps its own tables on the card this way (`records: … card=true`). This extends the same pattern to the title's records.

**Why not copy VKtory exactly** (resolving all descriptors on the CPU into a descriptor buffer): that moved 11–25 ms/frame onto VKtory's renderer thread (VK:docs/ROADMAP.md:81-87). Our twin only copies bytes the title already wrote. Shaders still do the record → table → descriptor chain, but every hop is in VRAM.

**Expected gain** [INFERENCE]: 10–30 % of GPU frame time. The basis is VKtory's 45× dependent-read latency penalty (VK:greenfield/README.md:77) applied to a load that starts most texture and buffer accesses.

**Gate.** RGP instruction timing on a heavy pixel shader: the first `s_buffer_load` chain gets shorter. fps rises, and `mem_busy_percent` rises.

**Risk.** Consistency: a record must be in the twin before any shader that reads it runs. Today's slot notification feeds the uploads; the risk is ordering, not correctness of content.

### P2. Batch the page-table flush (after VKtory's sparse-bind batching)

**Change.** Stop calling `radv_amdgpu_um_flush` in every `cs_submit` (`mesa.patch:1818`). Flush pending reveals only before a submission whose lists name a pending range; `um.rs` already knows these through `want`/`gpu_at`. Otherwise flush once per flight.
- Also skip edits that change nothing (extend the "already there" check).
- Merge per-64 KiB edits within a run where the buffer allows it.

**Why we can expect a gain.** VKtory runs its edits through the same kernel path (sparse binds become `AMDGPU_VA_OP_REPLACE` on RADV) and only gets away with it by flushing once per reading submission. Even so it measures about 0.38 ms per flush, and remaps are its worst stutter source during streaming (VK:docs/ROADMAP.md:30-33, 101-107). We flush more often than it does.

**Gate.** `trace-cmd` record of `amdgpu_vm_flush` and `amdgpu_sched_run_job` (command in `PERF-SPLIT-MEMORY.md` §4 E2), before and after. Goal: VM flushes per job fall from about 1 to ≪ 1. **Expected gain:** 2–15 ms/frame [INFERENCE].

### P3. Clamp indirect arguments per epoch (after VKtory)

- **First fix the counter** at `draw.rs:294`: it adds `u64::from(true)`. Then read the batch-pass count in a diagnostics build (`indirect/batch.rs:423-432`).
- **Then change the batching.** Collect all clamps between two title barriers into one prologue with **one** `COMPUTE→EXECUTE_INDIRECT` barrier, as VKtory does (VK:greenfield/vkback/src/sync.rs:142-215). Today we close a batch at any title barrier after a draw that *may* store.
- **Add a clamp-off experiment switch** to measure the upper bound.
- **Expected gain:** 0.5 to about 30 ms/frame, depending on the pass count. This is the widest uncertainty; the counter fix settles it cheaply.

### P4. Fewer, lighter barriers and jobs

- **Placed copies:** replace the 2–3 `SYNC_ALL/ACCESS_COMMON` barriers per copy (`host/place.rs:177-191, 257, 276, 294`) with one narrow pair per run of copies, done as a compute copy. **About 1–5 ms/frame.**
- **One `ExecuteCommandLists` per flight** (today one per cut part, `host.rs:4120-4131`), with an explicit barrier at each cut. VKtory's about 18 jobs per present shows the title's structure doesn't need 55–70. **About 1–8 ms/frame,** overlapping with P2.

### P5. Movable `0x22004` heaps; residency tuning

- Pass `paged=true` for non-write-combined committed allocations (`xmem.rs:239-240`), behind `VICTORY_PAGES`. The safeguards for pages the CPU touches already exist in `residency.rs`.
- Raise the 8 MiB/s move cap (`MOST`/`WAVE`, `residency.rs:18`) if P0 shows promotion lagging behind the scene.
- **Watch:** pages the title touches with locked CPU operations while they sit in VRAM. The bus-lock window is bounded to about 1 s per page (`residency.rs:310-312, 479-480`), but it isn't zero.

### P6. Remaining items from `PERF-SPLIT-MEMORY.md`

Texture-refresh waits with RT on, uploads through the copy queue, narrow translation of the title's barriers, early depth and loop-limit `discard`, readbacks by texture instead of by kind, and moving the VRAM sweep off the submit thread. Order and evidence are as in that document, §3.6–3.10.

### P7. Async compute

Neither tree has it, and neither has measured what it would win. Do it last, once P1–P4 have shown what's left.

**Cross-cutting: the sender thread.** P1 adds per-submission work on the CPU (twin uploads). VKtory shows how quickly the renderer CPU thread becomes the wall. Split the sender's `busy_ms` with `VICTORY_TIMELINE` (diagnostics build) after P1, before expecting later GPU wins to show up as fps.

---

## 4. If the direct-Vulkan approach is revisited later

These are the advantages a renderer like VKtory's has over ours **by design**, and how much of each we can get without switching:

| Advantage | VKtory | Can we get it inside the D3D12/vkd3d path? |
|---|---|---|
| Descriptor layout under our control (descriptor buffer, bindless) | Yes | Mostly: P1's VRAM twin gives the latency benefit. The layout stays vkd3d's |
| Batched, ordered memory remaps on stock RADV | Yes (sparse queue + timelines) | Yes, through P2 in our RADV patch. We keep a patched Mesa |
| Barriers built from what actually ran | Epoch model, narrowed source | Partly: D3D12 enhanced barriers already let us express narrow scopes (P3, P4, P6) |
| Few kernel jobs | about 18/present | Yes (P4) |
| Async compute | Possible but not done | Possible through a second D3D12 queue; same difficulty either way |
| No vkd3d translation cost | Yes | No, but vkd3d's CPU cost isn't our limit (card waits 0.2–1.5 ms/frame on the CPU) |
| No patched Mesa or Wine for players | Yes | No. This is a distribution advantage, not a speed one |

What a switch would cost: FSR 4 output (needs a Vulkan FidelityFX path), our renderer-side fixes since 2026-11-26, RDNA3 validation, and inheriting VKtory's CPU renderer wall. Switch only once VKtory beats us at the same scene on comparable hardware.

---

## 5. Sources

- `reports/PERF-SPLIT-MEMORY.md`: the earlier analysis, with per-item code citations and the measurement plan (E1–E8).
- `reports/MERGE-ANALYSIS-VKTORY.md`: lineage, file comparison, VKtory's architecture, merge cost.
- New main: commits `90338ca` (hw rt: `um/residency.rs`, `mesa.patch` +506/−54, `patches/vkd3d.dxil-spirv.patch`, `emit/intersect.rs`, `host/node_test.rs`), `245c4a7`, `d9b983d`, `65a32a8`, `6c1d053`, `b0bc827`, `baf0468`.
- VKtory at `8a3cb80`: `docs/ROADMAP.md`, `greenfield/README.md`, `greenfield/umem/src/{lib.rs, binds.rs}`, `greenfield/vkback/src/{sync.rs, submit.rs, layout.rs, lib.rs}`, `crates/victory-hle/src/modules/umem.rs`. Scratch clone in `local/research/VKtory`.
- Kernel and driver paths: as cited in `PERF-SPLIT-MEMORY.md` §3.2 and §3.5, from the upstream Linux and Mesa sources.
