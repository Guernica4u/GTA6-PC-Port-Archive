# VKtory vs VIctory-xmem: lineage, differences, merge options

Written 2026-11-30. Compared trees:

| Tree | Ref | Date | Commits |
|---|---|---|---|
| VKtory | https://github.com/vktory6/VKtory `8a3cb80a510cbf5c05b75c741db83943dcff98b2` | 2026-11-30 16:43 +0100 | 18 |
| Upstream VIctory | https://github.com/Marvisak/VIctory `63bcca43c6a00a758510398fa43096ce7e4f7df0` | 2026-11-26 00:27 +0100 | 692 |
| fxceless fork | https://github.com/fxceless/victory-fork `368967f8fea2a982cea134c5a051b2afe7d9fc8f` | 2026-11-28 | 385 |
| triippywhale fork | https://github.com/triippywhale/VIctory-7900XTX `e201e517c062a5b755d8da6dc3073db8e6ea58aa` | 2026-11-28 | 1,179 |
| Ours | working tree of this repo: branch `fsr-output` (3183686) with `main` `baf0468` merged | uncommitted merge; no unmerged paths left | 20 on `fsr-output` since 3d99785 |

The scratch clones are in `local/research/{VKtory,VIctory-upstream,fxceless}`. The VKtory clone also has these remotes fetched: upstream, fxceless, trustno1-coder/VIctory-NVIDIA, DexNom/VIctory, myokex/victory-amd, triippywhale/VIctory-7900XTX, and this repo. avatarmanz and Belobug needed credentials, so they weren't fetched.

`VK:<path>:<line>` means a VKtory path at the SHA above. Permalink: `https://github.com/vktory6/VKtory/blob/8a3cb80a510cbf5c05b75c741db83943dcff98b2/<path>#L<a>`.

A longer, performance-focused write-up of VKtory's architecture is in the session artifact `local://vktory-architecture.md`.

---

## 1. Summary and verdict

- **What VKtory is.**
  - A sibling fork from the same VIctory fork family (the triippywhale/VIctory-7900XTX integration line, around 2026-11-26), with a new history.
  - The title still runs as a Windows PE under Wine/Proton, with VIctory's loader and HLE.
  - **The D3D12 host path and vkd3d-proton are gone.** `victory-gpu` (now 22k lines, ours 106k) records the title's D3D12.X calls into an event stream. That stream goes to **vkback**, a raw-Vulkan (`ash`) renderer in a Wine unixlib.
  - Title memory is handled by **umem**: dma-buf BOs mmapped at the title's addresses, bound for the GPU into sparse buffers at `title address + constant`, on **stock RADV**.
  - Shaders still go through DXIL: victory-shader → DXIL → dxil-spirv.
- **It isn't based on xmem.** It has none of `um.rs`, `records.rs`, `inplace.rs` or `patches/`. It lists "Review lobomfz/VIctory-xmem for ideas" as an open roadmap item (VK:docs/ROADMAP.md:175-187).
- **Overlap with our tree.** 175 shared paths, of which 35 are byte-identical and 140 differ by +16,278 / −48,403 lines. There are 357 files only in VKtory (77k lines, mostly `greenfield/` and `docs/`) and 132 only in ours (89.5k lines, mostly `victory-gpu` host/um/indirect/replay, and `patches/`).
- **Merging is not realistic in either direction.** The two trees disagree at every layer below the HLE:
  - the renderer (host D3D12 through vkd3d vs vkback);
  - the memory model (patched-RADV aliases vs sparse windows on stock RADV);
  - the shader ABI (title view records plus vkd3d root signatures vs descriptor buffers, a t255 stride table and flat title views);
  - the build: patched Mesa, Wine and vkd3d vs a stock Proton plus unixlib.

  Taking VKtory's backend means **replacing** our victory-gpu, most of victory-shader's emit layer, and xmem.rs's memory half. That is **XL** (weeks). Porting our work into VKtory is a list of mostly **S–M cherry-picks of ideas**. Our core (um + Mesa patch + records) has no place there. FSR passthrough needs a rewrite (**L**).
- **Performance [INFERENCE, from VKtory's own numbers].**
  - VKtory is **not faster today**: 22–23 fps in the prison cell (RT on), 17–19 fps at the house, 12.9 fps in the city view, on RX 9070 XT + 5800X (VK:docs/ROADMAP.md:22-26, 81-84).
  - Its renderer **CPU thread is a 33–65 ms/frame wall**, besides 35–50 ms of GPU.
  - Architecturally it does fix two of the costs ranked in `reports/PERF-SPLIT-MEMORY.md`: there is no title-heap record read in shaders, and page-table edits are batched per submission instead of per `cs_submit`. It also sends about 3× fewer kernel jobs.
  - It keeps the same RAM/VRAM placement split (~8.9 GB GTT), one queue, and global barriers.
- **Recommendation.** Don't merge. Mine VKtory for three ideas to try in our tree:
  - descriptors resolved on the CPU into a VRAM bindless buffer, instead of shaders reading title view records;
  - epoch-level clamp batching;
  - sparse-bind-style batching of um flushes.

  Offer VKtory our hardware node test, which they already plan to evaluate.

---

## 2. Lineage

**History.** VKtory's 18 commits start from five squashed import commits, all dated 2026-11-30 12:00 UTC (`a9b1784` workspace/loader/HLE, `756afbf` translator, `4562e19` vkback+umem, `82d10c1` tools, `d0d2860` docs). `git merge-base` against upstream, fxceless and xmem finds nothing. CREDITS says: "The VKtory history starts fresh" (VK:CREDITS.md). Our repo also has a squashed root (`3d99785`). So lineage can only be judged by content.

**Content method.** For every commit since 2026-11-20/24 in upstream (all branches), fxceless (4 branches), trustno1-coder, DexNom, myokex, triippywhale (44 branches) and our two branches (4,183 + 1,099 commits), I computed `git diff --numstat <candidate> VKtory/HEAD -- crates apps`. The ranking metric is "lines VKtory has that the candidate lacks". I also counted byte-identical blobs.

| Candidate | Lines only in VKtory | Lines only in candidate | Identical files of VKtory's 197 under crates/ and apps/ |
|---|---|---|---|
| triippywhale/VIctory-7900XTX `0cb13721` (2026-11-26) | **16,201** | 86,527 | **77** |
| any triippywhale commit of 2026-11-26 | 16,201–16,338 | 86–98 k | — |
| xmem root `3d99785` (2026-11-27) | 16,754 | 107,485 | 66 |
| xmem `baf0468` (main) | 24,949 | 134,005 | 25 |
| fxceless/main `368967f8` | 18,239 | 104,423 | 70 |
| fxceless `b8994e13` (named in VK:docs/README-fxceless.md:1) | 41,072 | 54,211 | 37 |
| upstream best `25b1bf3` | 47,837–50,976 | 52–55 k | 38 |

The large "only in candidate" side is VKtory's deletion of the host-D3D12 renderer.

- **VKtory's base** is the triippywhale/VIctory-7900XTX integration line. That line merges fxceless, trustno1-coder/VIctory-NVIDIA, avatarmanz, Belobug, DexNom and upstream PRs; it is where the "Renderer port N" and `port_descriptors.rs` work lives.
  - The docs name the fork point indirectly: `ffe310eb2` (2026-11-24, in fxceless/DexNom history) is the start of "every fork commit since ffe310eb2 against greenfield/main" (VK:docs/learnings/upstream-review-1129.md:1).
  - The maintainer developed on a private `greenfield/main`, whose SHAs (`2d4f44a9`, `f24af8d79`, `f258a8dc3`) aren't in any public remote, and then squashed it.
  - Five VKtory files are byte-identical only to triippywhale and/or xmem blobs: `victory-hle/src/host.rs`, `victory-shader/src/{emit/container.rs, emit/diff_tests.rs, native.rs, resource.rs}`.
- **Our base.** `3d99785` is closest to triippywhale `014d52de` (2026-11-26 16:33), at +10,519 / −1,266 lines in `crates apps`. **VKtory and xmem are siblings with a common ancestor in triippywhale/VIctory-7900XTX of 2026-11-26.** Neither descends from the other.
- **Credits overlap.** Both credit Marvisak, fxceless, avatarmanz, Belobug, DexNom, trustno1-coder and myokex (VK:CREDITS.md; `README.md:52-64`). We also credit FQY55kai, triippywhale, PastiiJay and coasting.

---

## 3. File comparison

### 3a. VKtory vs its base (triippywhale `0cb13721`), `crates/` + `apps/` only

| Group | only VKtory | only base | identical | modified | lines + (VKtory) | lines − (base) |
|---|---|---|---|---|---|---|
| apps | 1 | 4 | 3 | 5 | 56 | 1,084 |
| victory-core | 0 | 0 | 5 | 0 | 0 | 0 |
| victory-formats | 1 | 1 | 4 | 3 | 457 | 14 |
| victory-game | 0 | 0 | 3 | 0 | 0 | 0 |
| victory-gpu/descriptor | 5 | 1 | 0 | 1 | 1,270 | 7,235 |
| victory-gpu/host (host.rs + host/) | 0 | 15 | 0 | 0 | 0 | 16,277 |
| victory-gpu/indirect | 0 | 3 | 0 | 0 | 0 | 4,727 |
| victory-gpu/inplace | 0 | 1 | 0 | 0 | 0 | 1,525 |
| victory-gpu/list | 1 | 1 | 0 | 1 | 407 | 2,556 |
| victory-gpu/memory | 0 | 1 | 0 | 0 | 0 | 1,304 |
| victory-gpu/other | 8 | 34 | 5 | 20 | 3,145 | 40,164 |
| victory-gpu/pipeline | 0 | 3 | 0 | 3 | 226 | 3,496 |
| victory-gpu/port_* | 0 | 0 | 0 | 1 | 1 | 1 |
| victory-gpu/queue | 0 | 1 | 0 | 1 | 282 | 1,958 |
| victory-gpu/safecopy | 0 | 0 | 0 | 1 | 17 | 508 |
| victory-gpu/texture | 0 | 2 | 0 | 0 | 0 | 2,618 |
| victory-gpu/watch | 2 | 0 | 0 | 1 | 927 | 1,516 |
| victory-hle | 9 | 0 | 20 | 16 | 3,878 | 504 |
| victory-loader | 1 | 0 | 11 | 7 | 505 | 58 |
| victory-pe | 0 | 0 | 5 | 0 | 0 | 0 |
| victory-pipeline | 0 | 0 | 3 | 0 | 0 | 0 |
| victory-shader | 9 | 0 | 18 | 23 | 5,030 | 982 |
| **total** | 37 | 67 | 77 | 83 | 16,201 | 86,527 |

Everything under `greenfield/` (222 files: vkback 114, frame 46, umem 21, vicrec 12, tools 14, wine 11, plus 4 workspace files) and `docs/` (83 files) is new in VKtory.

### 3b. VKtory vs ours (whole tree)

"+" means lines on the VKtory side; "−" means lines on our side, from `git diff --no-index --numstat ours VKtory`.

| Group | only VKtory (files / lines) | only ours (files / lines) | identical | modified | + VKtory | − ours |
|---|---|---|---|---|---|---|
| greenfield/vkback | 114 / 33,027 | 0 | 0 | 0 | | |
| greenfield/frame | 46 / 8,496 | 0 | 0 | 0 | | |
| greenfield/umem | 21 / 5,639 | 0 | 0 | 0 | | |
| greenfield/wine | 11 / 2,006 | 0 | 0 | 0 | | |
| greenfield/vicrec | 12 / 1,456 | 0 | 0 | 0 | | |
| greenfield/tools + workspace | 18 / 1,962 | 0 | 0 | 0 | | |
| docs | 83 / 15,031 | 0 | 0 | 0 | | |
| patches | 0 | 4 / 2,276 | 0 | 0 | | |
| apps | 1 / 17 | 6 / 1,707 | 2 | 6 | 100 | 472 |
| victory-gpu/host | 0 | 17 / 14,373 | 0 | 0 | | |
| victory-gpu/um | 0 | 4 / 3,517 | 0 | 0 | | |
| victory-gpu/memory | 0 | 4 / 2,431 | 0 | 0 | | |
| victory-gpu/records | 0 | 1 / 956 | 0 | 0 | | |
| victory-gpu/inplace | 0 | 1 / 808 | 0 | 0 | | |
| victory-gpu/indirect | 0 | 3 / 5,424 | 0 | 0 | | |
| victory-gpu/texture | 0 | 4 / 3,659 | 0 | 0 | | |
| victory-gpu/descriptor | 5 / 1,073 | 1 / 6,189 | 0 | 1 | 248 | 1,056 |
| victory-gpu/list | 1 / 80 | 1 / 1,114 | 0 | 1 | 331 | 1,677 |
| victory-gpu/queue | 0 | 1 / 1,353 | 0 | 1 | 288 | 406 |
| victory-gpu/pipeline | 0 | 5 / 2,426 | 0 | 3 | 259 | 2,851 |
| victory-gpu/port_* | 0 | 3 / 462 | 0 | 1 | 235 | 205 |
| victory-gpu/watch | 2 / 395 | 0 | 0 | 1 | 1,454 | 2,910 |
| victory-gpu/safecopy | 0 | 0 | 0 | 1 | 198 | 263 |
| victory-gpu/other | 12 / 3,394 | 42 / 29,475 | 0 | 21 | 1,318 | 11,175 |
| victory-hle | 9 / 1,783 | 4 / 2,439 | 3 | 33 | 4,667 | 3,053 |
| victory-shader | 9 / 1,355 | 15 / 3,375 | 4 | 37 | 5,779 | 21,345 |
| victory-loader | 2 / 667 | 3 / 2,318 | 6 | 11 | 553 | 1,167 |
| victory-formats | 1 / 236 | 3 / 4,047 | 2 | 5 | 608 | 1,654 |
| victory-core/-pe/-game/-pipeline | 0 | 0 | 8 | 8 | 34 | 34 |
| root, scripts, tools, tests, xtask | 10 / 441 | 10 / 1,201 | 10 | 10 | 206 | 135 |
| **total** | **357 / 77,058** | **132 / 89,550** | **35** | **140** | **16,278** | **48,403** |

Rust only: 229,830 lines in our tree, 169,301 in VKtory's (117,567 in `crates/`, 48,699 in `greenfield/`). `victory-gpu` is 105,677 vs 22,221; `victory-shader` is 71,780 vs 54,192.

The biggest modified files:
- `victory-shader/src/emit/lower.rs`: +2,146 / −8,591 (VKtory 14,481 lines, ours 20,926).
- `victory-gpu/src/draw.rs`: +283 / −5,837.
- `victory-gpu/src/resource.rs`: +275 / −3,612.
- `victory-shader/src/structure.rs`: +314 / −2,904.
- `victory-gpu/src/watch.rs`: +1,454 / −2,910.
- `victory-hle/src/modules/xmem.rs`: **+2,557 / −541**. This is VKtory's umem pool path.
- `victory-shader/src/native.rs`: +19 / −1,713.

**Only ours, by subsystem:**
- **victory-gpu:**
  - `host.rs` + `host/*` (17 files, 14.4k lines);
  - `um.rs`, `um/{lazy, residency, cpu_reservation}.rs` (3.5k);
  - `memory.rs` + `memory/*` (2.4k);
  - `records.rs` (956), `inplace.rs` (808);
  - `indirect.rs` + `indirect/*` (5.4k);
  - `texture.rs` + `texture/*` (3.7k);
  - `descriptor/host.rs` (6.2k);
  - `queue/behind.rs`, `list/thin.rs`;
  - `pipeline/{known, library, prepared, variants}.rs`;
  - `replay/*` (15 files, 16.9k);
  - `shadow.rs`, `ambient.rs`, `lightprobe.rs`, `capture.rs`, `copystat.rs`, `pool.rs`, `waits.rs`, `port_{cbv, heap, journal}.rs`.
- **victory-hle:** `fidelityfx.rs` (+ test), `gameinput/mouse.rs`, `xmem/bind.rs`.
- **victory-loader:** `resolution.rs`, `frame_rate.rs`, `keyboard_events.rs`.
- **apps:** `fsr.rs`, `warm.rs`, `replay.rs`.
- **victory-formats:** `bcpack-tables.bin`, `texture/{patterns, generate}.rs`.
- **Repo:** `patches/{mesa, wine, vkd3d, vkd3d.dxil-spirv}.patch`, `setup.sh`, `build.sh`, `run.sh`, `env.sh`.

**Only VKtory, outside greenfield/docs:**
- **victory-gpu:** `record.rs`, `vklive.rs`, `unixgate.rs`, `sections.rs`, `titlewrite{, /decode}.rs`, `descriptor/{sync, sent, views, copied, range}.rs`, `deserialize.rs`, `upload_wait.rs`, `maporder.rs`, `spread.rs`, `watch/{live, umemranges}.rs`.
- **victory-hle:** `modules/{umem, viewspace, memoutside, cpuprobe, savelog}.rs`, `dstorage/stream_log.rs`.
- **victory-loader:** `hooks.rs`, `write_sites.rs`.
- **victory-shader:** `emit/{memory_flat, lds_init, lds_flags, dispatch_threads}.rs` + tests.
- **victory-formats:** `xor.rs`.

---

## 4. Subsystem-by-subsystem mapping (our xmem-specific parts)

| Ours | What it does | VKtory counterpart | Status there |
|---|---|---|---|
| `crates/victory-gpu/src/um.rs` (1,801), `um/lazy.rs` (917), `um/residency.rs` (700), `um/cpu_reservation.rs` (99) | Own Vulkan device; title memory placed RAM/VRAM by WC bit; mirror chunks; lazy reveal; page moves RAM↔VRAM (`VICTORY_PAGES`) | `greenfield/umem` (5.6k lines; `lib.rs` 1,283, `binds.rs` 620, `lookup.rs` 362) + `victory-hle/src/modules/umem.rs` (634) + `greenfield/wine/umem-*` | **Replaced.** Same idea (title memory is GPU memory at title addresses), different mechanism: dma-buf BOs + sparse windows + capture-replay BDA on stock RADV (VK:greenfield/umem/src/lib.rs:96-105, 927-942). Same placement rule (VK:greenfield/umem/src/lib.rs:53-60). No page moves between RAM and VRAM; VRAM over budget spills new commits to GTT-WC. |
| `patches/mesa.patch` (1,966 lines): `radv_um.h`, `radv_amdgpu_bo.c` aliasing (`VkMemoryAliasInfoRADV`), `um_flush` in `cs_submit` (`mesa.patch:1427`), hardware BVH node test in `vtn_amd.c` (`mesa.patch:1917-1966`) | Lets the GPU see title aliases; hardware node test | None. VKtory needs stock RADV only: "players never need a patched Mesa" (VK:docs/ROADMAP.md:160-173) | **Removed/avoided.** Aliasing is replaced by sparse binds. The node test is on their roadmap, naming our patch as the reference. |
| `crates/victory-gpu/src/records.rs` (956) + `lower.rs:11843-12059` | Shaders read the title's own 16-byte view records from title memory, then tables, then descriptors | `greenfield/vkback` descriptor buffer (VK:greenfield/vkback/src/layout.rs:1-62, `lib.rs:704-722, 1695-1712`), `descjob.rs`, `slotwrite.rs`, `live/slots.rs` | **Replaced.** Descriptors are resolved on the CPU and written into a bindless `VK_EXT_descriptor_buffer` indexed by the title's slot. No record read on the GPU. |
| `crates/victory-gpu/src/inplace.rs` (808) | Mirror chunks: D3D12 heaps opened from title addresses with placed buffers | `greenfield/vkback/src/flatviews.rs` (64 views over the sparse title window) | **Replaced** (VK:greenfield/vkback/src/flatviews.rs:1-20; flatimpl 2026-11-29). |
| `crates/victory-gpu/src/memory.rs` (2,032) + `memory/{card, loop_probe, ray_probe}.rs` | Host copies / windows of title memory, in-place classification, probes | Gone with the D3D12 path; the console-address model is in umem | **Removed.** The equivalents of the loop/ray probes are vkback's `flatviews.rs` "past window" counters. |
| `crates/victory-gpu/src/watch.rs` (+ `watch/`) | Write watching / guards over title pages | `watch.rs` kept, +1,454 / −2,910, plus `watch/live.rs`, `watch/umemranges.rs` | **Kept, diverged.** Guards umem ranges like views (`title_umem_mapped`). |
| `crates/victory-gpu/src/port_descriptors.rs`, `port_cbv.rs`, `port_heap.rs`, `port_journal.rs` | Descriptor port helpers for host heaps | `port_descriptors.rs` only (+235 / −205), "opt-in paths nobody enables (519 lines)" (VK:docs/ROADMAP.md:430-435) | **Mostly removed.** The other three are absent. |
| `crates/victory-gpu/src/indirect.rs` + `indirect/batch.rs` | Clamp passes per batch (≤256) | `greenfield/vkback/shaders/clamp.comp` + epoch prologue (VK:greenfield/vkback/src/sync.rs:142-215, 300) | **Replaced.** Same clamp, batched per epoch. |
| `crates/victory-gpu/src/queue/behind.rs`, `host.rs` submission | One sender thread, one host DIRECT queue through vkd3d | `vkback/src/submit.rs` submission thread, `tape.rs` record threads, one Vulkan queue | **Replaced.** Same single-queue model. |
| `crates/victory-hle/src/modules/xmem.rs` (1,541) + `xmem/bind.rs` | XMem → um pools | `xmem.rs` +2,557 / −541 (pool views over umem, placeholders, `MEM_REPLACE_PLACEHOLDER`) | **Rewritten** for umem. |
| `patches/wine.patch` (205): wineserver view rb-tree | Faster view lookup in wineserver | None. VKtory uses stock Proton | **Not needed or absent.** VKtory's pool views avoid `MapViewOfFile3` per title view (VK:greenfield/README.md "The title's page pool on umem"); not measured whether wineserver view lookups matter there. |
| `patches/vkd3d.patch` (15), `patches/vkd3d.dxil-spirv.patch` (90; `RADV.bvh64` ext-inst) | vkd3d descriptor-heap size; hardware node test in dxil-spirv | No vkd3d. dxil-spirv is used standalone through `dxil-probe` (VK:tools/build.sh:9) | **vkd3d patch obsolete.** The dxil-spirv part would apply to their `dxil-probe` build. |
| FSR output: `apps/victory/src/fsr.rs` (217), `victory-hle/src/modules/fidelityfx.rs` (837), `victory-loader/src/resolution.rs` (556) | Title's FidelityFX dispatch served by the PC FidelityFX DLL on the **host D3D12 device** (fidelityfx.rs:1-15) at `VICTORY_OUTPUT` size | None. VKtory has `vkback/src/present/scale.rs` (area downscale) and no D3D12 device | **Absent; can't port as is** (needs a Vulkan FidelityFX backend). |
| `apps/victory/src/warm.rs`, `pipeline/known.rs`, `library.rs`, `prepared.rs` | Pipelines prepared before start from a dump | `vkback/src/shaderstore.rs`, `shaderdb.rs` (SQLite), `vk-store`, `tools/store-warm.sh` | **Replaced** by their own store. |
| Ambient / light stand-ins (`ambient.rs`, `lightprobe.rs`) | Estimated indirect light, garbage-probe filter | None; VKtory runs the title's RT at console wave sizes | **Removed.** |

---

## 5. VKtory architecture (performance-relevant)

Details and more citations are in `local://vktory-architecture.md`.

- **Process.**
  - Windows PE `victory.exe` under Proton, built with `--profile diag --features diagnostics` (VK:tools/build.sh:30).
  - The renderer is the Linux `.so` loaded through Wine's unixlib ABI (VK:greenfield/wine/vkback-unix/src/lib.rs:1-8).
  - The title's calls become vicrec events (VK:crates/victory-gpu/src/record.rs:1-15), sent in 256 KiB batches (VK:crates/victory-gpu/src/vklive.rs:20-27).
  - They are decoded on a renderer thread (VK:greenfield/vkback/src/live.rs:1-17), recorded into Vulkan on 3 tape threads (VK:greenfield/vkback/src/tape.rs:1-14, 41), and submitted on a submission thread (VK:greenfield/vkback/src/submit.rs:9-18).
- **GPU API.**
  - Raw Vulkan 1.3 through `ash` 0.38, discrete GPU only (VK:greenfield/vkback/src/dev.rs:47-64).
  - Required: dma-buf external memory, sparse binding + residency, BDA capture/replay, timeline semaphores (VK:greenfield/umem/src/lib.rs:493-516, 597-599).
  - Used when available: descriptor buffer, mesh shader, robustness2, maintenance5 and others (VK:greenfield/umem/src/lib.rs:546-571).
- **Shaders.**
  - Console ISA → victory-shader → DXIL → dxil-spirv → SPIR-V (VK:docs/ROADMAP.md:339). Host wave64.
  - A direct SPIR-V translator is planned, not started (VK:docs/ROADMAP.md:341-356).
  - Shaders are translated twice, on the PE side and in vkback (VK:docs/ROADMAP.md:400-407).
- **Title memory.**
  - Sparse windows at `title + 0xffff_e000_0000_0000`; shaders read through 64 × 2 GiB views (VK:greenfield/vkback/src/flatviews.rs:1-40).
  - Placement by attribute, title VRAM capped at 3,584 MiB (VK:crates/victory-hle/src/modules/umem.rs:127-130).
  - Measured: ~3 GB of ~11 GB title memory in VRAM (VK:docs/ROADMAP.md:36, 188-198).
  - Their own test: random-chase latency from GTT is 634 µs per step vs 13.9 µs in VRAM (VK:greenfield/README.md).
- **Remaps.**
  - `vkQueueBindSparse` on a dedicated queue, ordered by timelines, coalesced, flushed once per reader submission (VK:greenfield/umem/src/binds.rs:1-50).
  - RADV implements binds as `AMDGPU_VA_OP_REPLACE`, so the kernel VM-flush cost remains [INFERENCE].
  - ~97k flushes / 37 s per boat run (VK:docs/ROADMAP.md:101-107).
- **Submission.**
  - One queue for everything, plus the sparse queue (VK:greenfield/umem/src/lib.rs:518-525). No async compute (VK:docs/learnings/parity.md:482).
  - ~18 submissions a present (VK:greenfield/vkback/src/submit.rs:33-40).
  - One global queue mutex (VK:greenfield/vkback/src/dev.rs:265-272).
- **Barriers.**
  - Epoch model; global `VkMemoryBarrier2` with narrowed source and `ALL_COMMANDS` destination (VK:greenfield/vkback/src/sync.rs:22-35).
  - Copies are always bracketed (VK:greenfield/vkback/src/sync.rs:44-50). Images stay in `GENERAL`.
- **Descriptors.**
  - `VK_EXT_descriptor_buffer`, fully bindless, indexed by the title's slot. Sizes are 2^21 / 2^22 (VK:docs/learnings/vkback-descriptors-and-hangs.md).
  - The buffer is in VRAM, then BAR, with direct CPU writes (VK:greenfield/vkback/src/lib.rs:1695-1712).
  - Descriptor bytes are made on a helper thread (VK:greenfield/vkback/src/descjob.rs:1-20).
- **Indirect draws.** Per-record clamp compute pass into scratch. The clamps of an epoch share one prologue and one barrier (VK:greenfield/vkback/src/sync.rs:142-215).
- **Ray tracing.**
  - The title's own builder and walkers are translated; the node test is emulated in DXIL (VK:crates/victory-shader/src/emit/intersect.rs:1-27). The hardware test is planned (VK:docs/ROADMAP.md:160-173).
  - Prison cell GPU: RT/GI compute 11.4 ms; RT programs spill 120–160 registers (VK:docs/ROADMAP.md:149-158).
- **Where its frame goes.**
  - Renderer thread 33–65 ms a frame: index-slot resolution 11–25 ms, recording 7.5–14.5 ms.
  - GPU 35–50 ms; title thread ~50 ms in the city.
  - "Serial frame chain" adds 8–9 ms (VK:docs/ROADMAP.md:74-139).

---

## 6. Merge options, effort and risk

### (a) VKtory's Vulkan backend into our tree

This is not a merge but a renderer swap. Pieces and their effort:

| Area | What changes | Effort | Risk |
|---|---|---|---|
| greenfield/ (vkback, umem, frame, vicrec, wine): 48.7k lines | Add as is (own Cargo workspace) | S (copy) | Low by itself |
| victory-gpu | Replace our 105.7k lines (host D3D12 path, um, records, inplace, indirect, replay, shadow/ambient) with VKtory's 22.2k recorder (`record.rs`, `vklive.rs`, `descriptor/sync.rs` …). Our renderer-side fixes would be lost or need re-doing in vkback | XL | High: every renderer fix since 11-26 on our side is D3D12-path code |
| victory-shader | vkback expects VKtory's ABI: the t255 stride-table layout (VK:greenfield/vkback/src/lib.rs:3320, `t255_tests`), `memory_flat.rs` + `TITLE_ADDRESS_BITS`/`FLAT_SLICE_BITS`, raw twins at slot + 2^21, pixel push-base 32. Ours emits records reads, `node_probe`, `write_pages`, host-wave options. `lower.rs` alone differs by +2,146 / −8,591 | L–XL: take theirs, then re-apply our translator fixes case by case | High: silent-semantics differences (their upstream-review shows a port changing 13,920 DXIL files) |
| victory-hle xmem/umem | Take their `xmem.rs` (+2,557) and `umem.rs`; drop `xmem/bind.rs` and our um calls | M | Medium |
| apps/loader | `run.rs` (+20 / −200), `main.rs`; keep our `resolution.rs`, `frame_rate.rs`, `keyboard_events.rs` | S–M | Low |
| patches + setup.sh | Mesa/vkd3d/Wine patches no longer needed for rendering (except an optional Mesa node-test patch) | S | Low |
| FSR output | No D3D12 device. Needs the FidelityFX SDK's Vulkan backend wired to vkback images, or a vkback-native upscaler pass | L | Medium–high. [Open] FSR 4 on Vulkan availability not checked; FSR 3.1 has a Vulkan backend in the FidelityFX SDK [INFERENCE] |

Net: **XL**, weeks, and the result *is* VKtory with our HLE/loader extras. It is cheaper to start from VKtory and port into it (b).

### (b) Our xmem work into VKtory

| Our item | Fit in VKtory | Effort | Notes |
|---|---|---|---|
| Unified memory (um + mesa.patch aliasing + records + inplace) | Superseded by umem; conflicts with their "stock RADV" rule | — (don't port) | The *ideas* that carry over are below |
| Page moves RAM↔VRAM (`VICTORY_PAGES`, `um/residency.rs` 700 lines) | Their open item "GTT master plus VRAM replica" (VK:docs/ROADMAP.md:188-198) | M | Re-implement on umem: allocate a VRAM BO, GPU copy, rebind the sparse range |
| WC pool capped to VRAM, title memory below 4 GiB reachable ("rt fix", cd811c1) | Already there (`TITLE_VRAM_MAX`, window covers 2^37) | — | Verify only |
| Hardware BVH node test (`mesa.patch:1917-1966`, `vkd3d.dxil-spirv.patch` 90 lines, `emit/node_probe.rs`, `host/node_test.rs`) | Exactly their roadmap item (VK:docs/ROADMAP.md:160-173) | S–M | The dxil-spirv part applies to their `dxil-probe` build; the translator hook goes into their `intersect.rs`. Their rule allows it only as an experiment until upstreamed to Mesa |
| FSR 4 output (`fsr.rs`, `fidelityfx.rs`) | Needs a Vulkan path | L | See (a) |
| `VICTORY_OUTPUT` resolution sites (`victory-loader/src/resolution.rs` 556) | Loader-level, renderer-independent; their loader has `descriptor_sites.rs`/`write_sites.rs` and present scaling | S–M | Check against their present path (`vkback/src/present/scale.rs`) |
| Keyboard/mouse input (`keyboard_events.rs` 1,370, `gameinput/mouse.rs` 857), `frame_rate.rs` 392 | HLE/loader-level | S each | Their `gameinput.rs` diverged (+153 / −1,010) |
| Wine patch (view rb-tree) | Not needed by design; stock Proton is a project rule | — | Measure first |
| Shader translator fixes since 11-26 | Case by case against their `lower.rs` | M | Need their DXIL store diff method |
| `bcpack-tables.bin` | **Blocked** by their asset policy (VK:README.md "BCPack tables"; `cargo xtask policy`) | — | Must not be contributed |

**Conflicts by interface.** Below the HLE, every interface differs:
- D3D12 host objects vs a vicrec event stream.
- `um::pool`/`um::reveal` vs umem ops over a unixlib.
- Records / root signatures vs descriptor buffer + t255 + flat views.
- vkd3d `ID3D12CommandQueue` vs vkback's submission thread and timeline.

The HLE (`victory-hle`: 33 modified files, +4,667 / −3,053) and the loader (11 modified, +553 / −1,167) are the only layers where patches cross with ordinary conflicts.

**Licensing.** Both are GPL-3.0-or-later (VK:README.md:183; GitHub API `license: GPL-3.0` for both repos; our `README.md:66-68`). Code can move either way with notices kept.

**Maturity.**
- **History:** 18 commits, 15 by the maintainer and 3 merged external PRs (#4 RDNA2 64-byte descriptors, #7, #8). Repo created 2026-11-29 23:45 UTC; 263 stars, 41 forks, 7 open issues, 4 open PRs (GitHub API, 2026-11-30).
- **Claims:** "work in progress for developers… not ready to play". The game boots and runs its world through vkback, with no crash in 45 minutes. Fps is above in §5.
- **Hardware:** the target is RDNA4 (RX 9070 XT) only (VK:README.md:15-30, 88-100). An RX 6800 boots after PR #4 (commit `015c85a`). **RDNA3 (7900 XTX) is not mentioned anywhere.**
- **Process:** very fast-moving, and AI-assisted (commits co-authored by Claude). Their contribution rules require A-B-B-A measurements and screenshots, one topic per PR, no patched Mesa for players, and no vendor branches in hot paths (VK:README.md "Contributing", "Target system").

---

## 7. Open questions

1. **VKtory on a 7900 XTX.** Does it boot and render on RDNA3? RADV's descriptor sizes on GFX11 are unchecked; PR #4 only covers 64-byte RDNA2 descriptors. What fps does it reach with a 7800X3D, given that its renderer thread is the wall?
2. **Sparse-bind drains.** How many of VKtory's ~97k sparse-bind flushes per boat run cost a VM flush plus pipeline sync on gfx? The same ftrace as PERF-SPLIT-MEMORY.md E2 would tell, and would show whether its batching really avoids our #2 cost.
3. **FSR 4 over Vulkan.** Is there an FSR 4 (ML) Vulkan backend in the current FidelityFX SDK, or only DX12? This decides whether our FSR output can exist on a Vulkan-only renderer.
4. **Descriptor timing.** Does snapshotting descriptors at record time (VKtory) vs reading them at execution (console, our records mode) matter for this title (VK:docs/ROADMAP.md:289-293)? If not, CPU-resolved descriptors in VRAM are a candidate fix for our #1 item without adopting vkback.
5. **Private history.** VKtory's private `greenfield/main` history isn't published. Commits cited in its docs (`2d4f44a9`, `f24af8d79`, `f258a8dc3`) can't be checked.
6. **Missing forks.** avatarmanz/VIctory-7900XTX and Belobug/VIctory-Belobug-AMD couldn't be fetched (authentication prompt), so they weren't scored in §2. triippywhale merges both, so the conclusion is unlikely to change.
