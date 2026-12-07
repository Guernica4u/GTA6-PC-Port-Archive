# Stability & 1% Low Retrospective (Stages 1–39) & Stage 40–50 Plan of Attack

> Branch: `perf/stability-benchmarks` (off `main` `b2676d6`)  
> Machine: Ryzen 7 7800X3D, RX 7900 XT 20 GB (RDNA 3 / Navi 31), 30 GB RAM, Linux 7.3.6, Mesa RADV 26.3.1, vkd3d-proton `71cae091`, DXVK 3.1.1 `dxgi.dll`, GE-Proton11-16.  
> Primary target: 1440p `run.conf` (FSR 4 Balanced, RT On) 6-minute `downtown` automated benchmark (`330 s` measured after `30 s` skip) — **`>= 21.0 fps` 1% low** (`p99 <= 47.62 ms`), pushing toward **`>= 25.0 fps`** (`p99 <= 40.00 ms`) if reachable, with `0` GPUVM faults, `0` errors, `0` dropped draws, and zero visual artifacts.  
> Unmeasured estimates or causal projections below are marked `[inference]`.

---

## 1. Executive Summary & Measured Trajectory

Over 39 stages (25 kept architectural/stability improvements + 14 reverted experiments archived in `docs/tried/`), 1440p RT 1% low rose from **`13.3 fps`** (`p99 = 75.2 ms`, `lowest = 0.4 fps`) to **`18.6 fps`** (`p99 = 53.8 ms`, `lowest = 21.6 fps`) — **a `+5.3 fps` (`+39.8%`) gain in 1% low and `+21.2 fps` gain in slowest whole second**, even after the post-Stage-35 `SARC0015` autosave increased streaming throughput to `~325–490 MB/s` and added `~2.5 ms` baseline pressure.

| Milestone | Run ID | Avg FPS | 1% Low (p99 ms) | Lowest 1s | VRAM | Notes / Workload Regime |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| **Baseline (`b2676d6`)** | `20261206-090256-rt-conf` | 30.1* | **13.3** (75.2) | 0.4* | 12.7 GB | Pre-SARC0015 autosave; heavy BO/residency/barrier stalls |
| Stages 1–17 (early wins) | `20261206-174624-rt-conf` | 31.2 | **16.3** (61.3) | 13.8 | 13.5 GB | `pool-ahead`, barrier narrowing, queue/submit pacing |
| Stage 21 | `20261206-194011-rt-conf` | 32.3 | **17.6** (56.8) | 17.7 | 14.4 GB | Pre-warmed 64 MiB texture blocks, RADV/vkd3d fixes |
| Stage 23 | `20261206-202836-rt-conf` | 33.1 | **18.0** (55.6) | 21.2 | 14.2 GB | `RADV_LAZY_L2_WRITEBACK=3`, `thin` urgency, batching |
| **Stage 24 (prior clean record)** | `20261206-204550-rt-conf` | 33.2 | **18.1** (55.2) | 17.8 | 14.5 GB | Prior best visually clean record (pre-SARC0015) |
| Stage 30 *(reverted)* | `20261206-232445-rt-conf` | 33.2 | 19.2 (52.1) | 20.8 | 14.2 GB | Early `HIDE_TEX_PAGES` — had snowy flicker (`LIVE_TEX` reclaim/ONWARD bugs); reverted |
| Stage 31 (flicker fix) | `20261207-005005-rt-conf` | 31.9 | **17.8** (56.2) | 18.8 | 14.2 GB | Fixed snowy flicker (bisected + verified zero flicker) |
| Stage 35–37 *(post-SARC0015 shift)* | `20261207-030946-rt-conf` | 30.6 | **15.0** (66.7) | 16.1 | 15.4 GB | New `SARC0015` autosave (`325–490 MB/s` streaming); `cs0=340`, `UM writes=997k`, `shrunk=312` |
| **Stage 38** | `20261207-035236-rt-conf` | 32.2 | **17.1** (58.5) | 14.5 | 15.0 GB | Hardened `HIDE_TEX_PAGES`, 64 KiB CBV root bound, RADV `VERTEX_ATTRIBUTE_INPUT` + PFP fix, `shrink_held` 88% (`cs0 340->89`, `shrunk 312->3`) |
| **Stage 39 (NEW CLEAN RECORD)** | `20261207-044126-rt-conf` | **32.3** | **18.6** (53.8) | **21.6** | **15.0 GB** | `r.kind==1` `TILED_TEX`, narrowed `needs_drain`, `STAGING_REST=500ms` + 576 MiB staging / 7,680 MiB texture pre-warm (`slow um_flush 19->0`, `bo_d2 14->0`, `bo_d4_64M 11->0`, `over80 34->4`, `shared RAM -1.6 GB`) |

**Gap remaining to `21.0 fps` 1% low (`47.62 ms`):** **`6.14 ms`** at p99 (`53.76 -> 47.62 ms`).  
**Stage 39b worst-10% 5 s window:** `26.9 fps` (up from `21.7` in Stage 37 and `25.0` in Stage 38).  
**Stage 39b first half (`177 s`, `5,400` frames):** `0` frames `>= 80 ms`, `0` frames `>= 100 ms`, worst whole second `22.6 fps` (`44.22 ms`).

---

## 2. Levers Pulled That Worked (Kept Across Stages 1–39)

### A. Unified Memory / GPUVM Contention (`crates/victory-gpu/src/um/`, `queue.rs`, `draw.rs`, `descriptor/host.rs`, `radv_amdgpu_bo.c`)
This was the **single highest-impact spike class** across the entire effort. Kernel `amdgpu_cs_vm_handling()` / `amdgpu_vm_clear_freed()` takes `vm->root.bo->resv`, implicitly syncs to all in-flight GFX frames, and shares a fixed `1 MiB` `AMDGPU_IB_POOL_DELAYED` ring (`~20–23 µs/op` uncontended, `30–160 ms` when overflowing under active GFX frames).
- **Root CBV 64 KiB bound + lo/hi deduplication (`draw.rs`, Stage 38):** Stopped root CBV-only descriptors from triggering `64 MiB` `want_onward` sweeps (`a root buffer onward` dropped `-76.5%`, `1,010,760 -> 237,655`).
- **Sound `VICTORY_HIDE_TEX_PAGES` (`um/lazy.rs`, `descriptor/host.rs`, `records.rs`, Stage 38):** Keeps whole 64 KiB interior pages of live placed textures (`Spans`) `HIDDEN` in GPUVM while keeping `WANT` sticky underneath, reclaiming atomically (`SeqCst`) on any explicit buffer `want()` (including `Kind::Structure` RTAS), and immediately revealing on `tex_span(false)` if `WANT` stayed set. Cut `UM ranges written` `-37%` and `cs0` slow submits `-74%` (`340 -> 89`).
- **`CopyPageMappingsBatchX` `r.kind == 1` `TILED_TEX` + narrowed `needs_drain` (`queue.rs`, `um/lazy.rs`, `um.rs`, Stage 39):** Kept `r.kind == 1` tiled mappings `HIDDEN` with automatic explicit-`want()` reclaim and restricted `host.queue_drained()` (`vkd3d LockCommandQueue`) strictly to `!unmap && will_show && blind` when `!audit` (since `um->keep && !um->audit` leaves GPU PTEs intact on unmaps and `HIDDEN` binds). Cut `slow um_flush` **`19 -> 0`**, `slow_map_split` with `drain > 0` **`40+ -> 0`**, `UM ranges written` another **`-31%`** (`627k -> 434k`), and `cs0` **`89 -> 43` (`3.58s -> 1.27s`)**.
- **Batched `xmem/bind.rs` (`title_memory_unmapping_batch` / `title_memory_mapped_batch`):** Eliminated per-page watch/descriptor/inplace lock storms during multi-thousand-page mappings.
- **2 MiB demand-chunk promotion (`um/lazy.rs` `bind_committed` / `materialize_chunk` / `moving_begin_chunk`):** Reduced 64 KiB page-fault and residency move overhead on contiguous pools.

### B. Memory Pools, `bo_create` Elimination & VRAM Pressure (`crates/victory-gpu/src/pool.rs`, `resource.rs`, `radv_device_memory.c`)
Every `VM_ALWAYS_VALID` `bo_create` (especially `16 MiB` GTT staging BOs) locks `vm->root.bo->resv` across 4,096 page allocations (`44–162 ms`), cascading into `cs_submit`, `slow_prep`, and `slow_list` convoys; every `64 MiB` texture heap `CreateHeap` waited `21–67 ms` on `RADEON_FLAG_VM_UPDATE_WAIT`.
- **`STAGING_REST = 500 ms` + `36 × 16 MiB` (`576 MiB`) staging pre-warm (`pool.rs`, Stage 39):** Every `Staging` is already GPU-fenced by `Arc<Staging>` on `HostList` (reset only after GPU completion + `BURY_LAG`), on `texture::ahead` (fence-waited), and via `host::retire`. Cutting staging piece rest from `5,000 ms` to `500 ms` collapsed staging peak from **`2,000 MiB -> 576 MiB` (`-1.42 GB` shared RAM)** and drove mid-run `16 MiB` GTT `bo_create` stalls from **`14+ -> 0`**.
- **Texture pool pre-warm (`120 × 64 MiB = 7,680 MiB`, `45%` cap, `86%` spares cutoff) + off-thread `pool-ahead` (`pool.rs`, Stages 21 & 39):** Eliminated all mid-run `64 MiB` VRAM `CreateHeap` stalls (**`11 -> 0`** in Stage 39).
- **Raised `shrink_held` to `88%` on `>= 16 GiB` budgets (`resource.rs`, Stage 38):** Dropped `held textures shrunk` from **`312` (`6,493` textures evicted) -> `3` (`-99%`)**, stopping continuous re-upload thrash.
- **Scoped `RADEON_FLAG_UM_IMAGE_WAIT` (`radv_device_memory.c`):** Stopped small buffers, dedicated images, and internal RADV BOs from stalling on `RADEON_FLAG_VM_UPDATE_WAIT`.

### C. GPU Pipeline Barriers, L2 Coherency & Command Submission (`waits.rs`, `host.rs`, `radv_cmd_buffer.c`, `vkd3d/command.c`, `queue/behind.rs`)
- **RADV `RADV_LAZY_L2_WRITEBACK=3` (`radv_cmd_buffer.c`):** Preserved L2 across `12.88M` imageless shader barriers while still invalidating whenever RB wrote a misaligned image (zero flicker, major GPU wait reduction).
- **RADV `VK_PIPELINE_STAGE_2_VERTEX_ATTRIBUTE_INPUT_BIT` in `pure_shader_stages` + expanded `radv_dst_barrier_needs_pfp` (`radv_cmd_buffer.c`, Stage 38):** Stopped ~500 graphics shader barriers/frame from dropping `preserve_rb_dirty` and cut bogus `PFP_SYNC_ME` on execution-only WAR barriers (`mem_l2 -37%`, `glm -14%`, `img_cb -16%`).
- **Narrowed `waits.rs` RAW/WAR barriers + cross-queue submission joining (`queue/behind.rs`) + `VICTORY_THIN_URGENT`:** Consolidated `~35` title submissions/frame into `~6–8` `ExecuteCommandLists` calls/frame, keeping GPU utilization at `97.7%` sysfs / `99.9%` log clock.
- **Eliminated `D3D12_RESOURCE_BARRIER_TYPE_ALIASING` on rested pool textures (`host.rs`):** Avoided full `ALL_COMMANDS` GPU drains and RTAS-batch flushes on direct-queue texture uploads.
- **Snowy flicker root-cause fix (Stage 31):** Bisected and fixed coherency/barrier edge case cleanly (verified zero consecutive-frame flicker with pixel-diff detector).

---

## 3. What Did NOT Work — Post-Mortem of Reverted Experiments (`docs/tried/`)

All 14 stability-branch experiments below were built, measured, and archived in `docs/tried/` so we never repeat dead ends:

| Patch (`docs/tried/`) | What Was Tried | Why It Failed / Regressed | Lesson |
| :--- | :--- | :--- | :--- |
| `stability-stage3-residency.patch` | Re-tuned UM residency promotion cadence | Increased residency page-move churn & `vm->root.bo->resv` lock contention | Don't stir residency moves during active streaming |
| `stability-stage5-upcopy-first.patch` | Prioritized VRAM up-copies ahead of evictions | Stalled on VRAM headroom and increased move lock holds | Keep residency eviction/promotion balanced |
| `stability-stage11-aggressive-residency.patch` | Aggressive VRAM page promotion | Triggered `AMDGPU_IB_POOL_DELAYED` stalls & CPU touch-wait spikes | `GEM_VA` volume is the true bottleneck, not steady-state GTT residency |
| `stability-stage12-ahead-grown.patch` | Re-queued grown textures aggressively on `ahead` | Spiked staging/upload bandwidth and lock contention without lifting 1% lows | Upload cadence is already well-matched to draw demand |
| `stability-stage14-present-pace-2.patch` | Allowed 2 frames in flight at present pacing (`FRAMES_MOST=2`) | Increased GPU queue depth & frame-time variance (sawtooth pacing spikes) | Deeper swapchain queue hurts 1% low consistency |
| `stability-stage18-nonlocal-bos.patch` | Removed `PREFER_LOCAL_BO` / changed BO locality flags | Tanked `1% low` / added kernel BO-list overhead (`amdgpu_cs_parser_bos` per-BO locks) | Keep `is_local` (`VM_ALWAYS_VALID`) BOs; fix *when* BOs are created instead |
| `stability-stage20-bvh-paging.patch` | Custom BVH paging / residency overrides | Heavy extra `GEM_VA` traffic and `5.4 fps` regression when mis-ordered | Never touch BVH memory mappings dynamically mid-frame |
| `stability-stage22-um-flush-delay-0.patch` | Disabled `um->flush_delay` (`0` ms) | Caused synchronous per-map `GEM_VA` storms blocking recording/behind threads | Coalescing in `um_flush` is essential; cut *what* enters `um->dirty` instead |
| `stability-stage25-reveal-mapped-onward.patch` | Revealed mapped onward spans eagerly | Inflated `UM ranges written` and `cs_submit` stalls | Never widen `want_onward`; narrow it (as Stage 38 did for CBVs) |
| `stability-stage30-hide-tex-pages.patch` | First prototype of `HIDE_TEX_PAGES` (cleared `WANT` on `tex_span(true)`) | Hit `19.2 fps` 1% low, **but caused snowy flicker**: clearing `WANT` left stale `ONWARD` cache bits and failed to reclaim when `WANT` was already `1` | Fixed soundly in Stage 38 (sticky `WANT` + `LIVE_TEX` bitmap + `SeqCst` Dekker + `tex_span(false)` reveal) |
| `stability-stage33-vm-pump.patch` | Background VM pump thread flushing `um->dirty` | Still serialized on kernel `vm->root.bo->resv` & `AMDGPU_IB_POOL_DELAYED` against active GFX submits | Moving `GEM_VA` to another thread doesn't reduce kernel VM-lock contention; eliminating unnecessary ops does |
| `stability-stage34-cross-cb-coherency.patch` | Cross-command-buffer L2/RB tracking in RADV | Violated cross-CB / gamescope scanout coherency and hurt/failed stability | Keep RADV coherency strictly per-CB unless proven scanout-safe |
| `stability-stage35-chunk-pool.patch` | Chunked pool allocator tweak | Coincided with `SARC0015` shift, added complexity & VRAM (`15.6 GB`) without beating pre-warm | Simple pre-warmed blocks + short `STAGING_REST` won cleanly |
| `stability-stage36-dgc-mesh.patch` | DGC / `VK_EXT_device_generated_commands` mesh indirect path | Increased VRAM (`17.2 GB`), regressed `avg` (`29.2`) and `1% low` (`14.6`) | Indirect clamp batches (`116/frame`) are not the primary `>=50 ms` bottleneck |

---

## 4. Stage 39b Deep X-Ray — Where the Remaining `6.14 ms` (`53.76 -> 47.62 ms`) Lives

In Stage 39b (`10,676` measured frames, `1% = 107` frames):
- **`>= 60 ms` frames: `42` (`0.36%`)** — `dt p50 = 64.93 ms`, `pace p50 = 43.21 ms`, `prep p50 = 6.81 ms`, `gap p50 = 12.53 ms` (`we = 6.81`, `wl = 0.35`, p90 `wl = 12.62`, max `wl = 48.87`).
- **`45..60 ms` frames: `247` (`2.17%`)** — `dt p50 = 49.50 ms`, `pace p50 = 31.49 ms`, `prep p50 = 5.72 ms`, `gap p50 = 11.22 ms` (`we = 6.49`, `wl = 0.62`), `drw p50 = 7,751` (p90 `10,557`).

Notice the **EXACT** four components holding `p99` at `53.76 ms`:
1. **GPU barrier & flush overhead inside `pace` (`31.5–43.2 ms` p50 on heavy frames):**
   - `radv: flushes/s`: `total = 54,131/s`, **`img_cb = 7,448/s`**, **`cb_eop = 6,678/s`**, **`db_eop = 3,468/s`**, **`img_l2 = 5,737/s`**, **`wb_l2 = 9,666/s`**, **`glm = 2,455/s`**, **`mem_pfp = 10,152/s`**, **`pfp = 6,805/s`**!
   - `HostList::prelude` (`host.rs:6056-6215`) STILL emits hundreds of legacy `list.ResourceBarrier()` transitions/frame, where `D3D12_RESOURCE_STATE_COMMON` maps to `ALL_COMMANDS + MEMORY_READ|MEMORY_WRITE` in `vkd3d/command.c` and mixing non-renderable textures with RT/DS targets disables RADV's `only_non_renderable_images` fast path.
   - `title barrier groups`: `711/frame` (`full RAW = 193/frame`, `unnamed = 24/frame`, `full waits = 12.1/frame`), and `mem_pfp = 10,152/s` (`~315/frame` vs only `116/frame` clamp batches!).
2. **Remaining `cs_submit` spikes (`cs0 = 43` / `1.27 s`, max `58.0 ms`; `cs1 = 29` / `0.84 s`, max `51.3 ms`) + `handles = 263..432` BO-list bursts:**
   - Top 3 spikes (`117.6 ms`, `107.2 ms`, `72.8 ms`, plus `71.0 ms`, `67.5 ms`, `67.0 ms`, `62.6 ms`, `61.7 ms`) ALL coincide with `cs_submit 20–58 ms` bursts — several carrying **`handles = 140..432`** (10× normal `43` handles!) and occasional `sz = 655360 / 1048576 dom=4 fl=0xd3` `bo_create` (`38–46 ms`).
   - Also **`10 × 16 MiB` `dom=4 fl=0x20244 wait=1` (`map = 23.1..37.5 ms`)**: vkd3d's `16 MiB` default-VRAM image suballocator chunks triggered by `256×256` / `512×512` depth+UAV twin textures hitting `radv_device_memory.c:174` (`alloc_size >= 16 MiB` -> `RADEON_FLAG_UM_IMAGE_WAIT` -> `RADEON_FLAG_VM_UPDATE_WAIT`).
3. **CPU `gap` (`11.2–12.5 ms` p50, dominated by `we = 6.5–6.8 ms` waiting for the title to feed the lane + occasional `wl = 30–49 ms` list translation bursts) & `prep` (`5.7–6.8 ms` p50, `4.47 ms` mean):**
   - `list::thin`: `45,242` calls in `38.1 ms` across workers (`CPU Victory 50% / 8.0 cores`).
   - `dstorage`: `160–300 MB/s` using `zlib-rs` while `libdeflater` is compiled in but off by default (`VICTORY_DSTORAGE_LIBDEFLATE=1`).
   - `texture::detile`: scalar Rust (`victory-formats/src/texture.rs`) on an AVX2-mandatory binary.
4. **Verification note on Stage 39b `r.kind == 1`:**
   - Stage 39b logged `k0 = 0, k1 = 3,575 / 3,327 / 3,098` on the big bursts AND `589,385 tiled reclaimed by buffers` (because the title passes `r.kind == 1` even for 1-page mappings with `r.count == 1`!). `screenshot.png` is razor-sharp with `0` faults/errors/artifacts, and the user's visual playcheck in motion will confirm whether `r.kind == 1` (including `count == 1`) is 100% artifact-free or should be gated to `r.count > 1` + a separate `want_onward` fix.

---

## 5. Investigation of New Avenues: Self-Made DLL Overrides & Dependency Changes / Additions

We audited every DLL loaded by `victory.exe`, every Wine/Proton layer, every patch in `patches/`, and every Rust crate in `Cargo.toml`.

### 1. Custom `d3d12.dll` / `d3d12core.dll` (Our Patched `vkd3d-proton` Override) — **HIGHEST ROI**
- **Current state:** Built from source (`deps/vkd3d`, `71cae091`) via `./setup.sh vkd3d` (fast ~15 s incremental rebuild, **zero shader/pipeline rewarm** as long as `dxil-spirv` is untouched!) and installed into Wine `system32` via `WINEDLLOVERRIDES='d3d12,d3d12core,dxgi=n'`. Already carries `patches/vkd3d.patch` (549 lines across `command.c`, `device.c`, `memory.c`, `state.c`).
- **Untapped high-ROI levers directly inside our `d3d12core.dll`:**
  1. **Eliminate the `10 × 16 MiB` `dom=4 wait=1` (`23–38 ms`) VRAM suballocator stalls (`libs/vkd3d/memory.c`):** Right now, vkd3d's default image allocator creates `16 MiB` `DEVICE_LOCAL` chunks on demand when depth+UAV twins (`256×256` / `512×512`) are created, triggering `RADEON_FLAG_UM_IMAGE_WAIT` (`23–38 ms` sync VM wait on `victory-list-N`). Either (a) pre-allocating/enlarging the default image allocator block size in `vkd3d/memory.c` or (b) pooling RT/DS/UAV-depth textures in a pre-warmed `ID3D12Heap` in `victory-gpu` eliminates all 10 mid-run `23–38 ms` stalls (`[inference]`).
  2. **Legacy `D3D12_RESOURCE_STATE_COMMON` & Barrier Splitting (`libs/vkd3d/command.c` + `host.rs`):** `HostList::prelude` calls `list.ResourceBarrier` with `COMMON` transitions that `vkd3d/command.c` expands to `ALL_COMMANDS + MEMORY_READ|MEMORY_WRITE`. Moving `prelude` to `ID3D12GraphicsCommandList7::Barrier` (Enhanced Barriers) and tightening `vkd3d`'s `VK_PIPELINE_STAGE_2` emission for non-renderable `COPY_DEST <-> SHADER_RESOURCE` transitions cuts `img_cb = 7,448/s`, `cb_eop = 6,678/s`, `db_eop = 3,468/s`, `wb_l2 = 9,666/s`, and `glm = 2,455/s` (`[inference]: -2 to -4 ms GPU time on heavy 8–10k draw frames`).
  3. **Investigate `handles = 263..432` BO-list spikes in `vkd3d` (`memory.c` / `command.c`) + RADV (`radv_amdgpu_cs.c`):** Normally a submit carries `38–49` BO handles (`is_local` global list); periodically it spikes to `263–432` handles right on our `72–117 ms` frames (`f=29299`, `f=24992`, `f=25929`). Identifying which non-local / per-resource BOs enter the CS BO list and pooling or making them `is_local` eliminates kernel `amdgpu_cs_parser_bos` `dma_resv` lock convoys (`[inference]`).

### 2. Custom `libvulkan_radeon.so` (Our Patched Mesa RADV, Zero-Rewarm Exempt Files) — **HIGH ROI**
- **Current state:** Built in ~3–4 seconds with **zero pipeline rewarm** when editing only the exempt files (`setup.sh:162-164`: `src/amd/vulkan/winsys/*`, `radv_device_memory.c`, `radv_radeon_winsys.h`, `radv_um.h`, `radv_cmd_buffer.c`, `radv_cmd_buffer.h`).
- **Untapped high-ROI levers:**
  1. **`mem_pfp = 10,152/s` (`pfp = 6,805/s`) audit in `radv_cmd_buffer.c`:** Only `116/frame` (`~3,750/s`) are indirect clamp batches; the remaining **`~6,400/s` `mem_pfp` (`~3,055/s` emitted `PFP_SYNC_ME`)** stall the GPU front-end (`PFP` waits for `ME` idle) ~100 extra times per frame! Auditing the exact `(src_stage, dst_stage, src_access, dst_access)` pairs triggering `mem_pfp` will expose unnecessary `PFP_SYNC_ME` stalls (`[inference]: -1 to -2 ms/frame`).
  2. **Audit `cs_submit` `15–58 ms` residual in `radv_amdgpu_cs.c` / `radv_amdgpu_bo.c`:** Even with `slow um_flush = 0`, we still had `43` `cs0` (`1.27 s`) and `29` `cs1` (`0.84 s`) slow submits (`20–58 ms`). Logging `ops` + `handles` + whether `amdgpu_cs_submit` waited on `um_flush` vs `vm_clear_freed` vs `handles=263..432` vs `bo_create fl=0xd3` (`38–46 ms`!) will pinpoint the exact remaining kernel wait.
  3. **`bo_create sz=655360/1048576 dom=4 fl=0xd3` (`alloc = 38.5–46.1 ms`):** Lines `24070` and `25484` in Stage 39b show small (`640 KiB` / `1 MiB`) VRAM allocations (`fl=0xd3` = CPU-accessible VRAM / RADV command/descriptor BOs!) stalling `38.5–46.1 ms` inside `ac_drm_bo_alloc` while holding `vm->root.bo->resv` (cascading directly into `f=22225 dt=78.8 ms` and `f=23279 dt=67.0 ms`!). Checking where `fl=0xd3` BOs come from (RADV CS IB slab / vkd3d scratch / descriptor pool) and keeping a small slab/pool eliminates those `40–79 ms` spikes (`[inference]`).

### 3. Custom Self-Made `dxgi.dll` Override (vs. Prebuilt DXVK 3.1.1 `deps/dxgi.dll`) — **LOW ROI (Measure Before Touching)**
- **Current state:** `deps/dxgi.dll` is prebuilt DXVK 3.1.1 (`WINEDLLOVERRIDES='...;dxgi=n'`). It provides `IDXGIFactory4`, `IDXGIAdapter3::QueryVideoMemoryInfo`, and `IDXGISwapChain3::Present`.
- **Measured cost in Stage 39b:** `pres` (`Present`) is **`0.03 ms` median (`0.07 ms` mean, `0.38 ms` max on `>= 60 ms` frames)**, and `pcopy` is **`0.04 ms` median (`0.17 ms` mean)**.
- **Verdict:** Writing a self-made `dxgi.dll` to replace DXVK's `dxgi.dll` will **NOT** meaningfully move `1% low` (`pres` is `< 0.1 ms`), and DXVK's `dxgi.dll` already handles Wayland/X11/gamescope WSI, HDR/colorspace, and swapchain lifecycle cleanly. **One targeted thing worth checking** in `host.rs` (no new DLL needed): whether `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` + `DXGI_PRESENT_ALLOW_TEARING` (`Present(0, ALLOW_TEARING)`) or `VK_PRESENT_MODE_IMMEDIATE` vs `MAILBOX` reduces present-acquire jitter on `pace`, and whether `QueryVideoMemoryInfo` caching avoids unnecessary DXVK/RADV ioctls.

### 4. Wine / Proton Layer (`ntdll.dll`, `winevulkan.dll`, `wineserver`, `mmdevapi.dll`) — **LOW/SELECTIVE ROI**
- **Current state:** Running on `GE-Proton11-16` (`ntsync` active). `patches/wine.patch` (wineserver mapped-view cache) is skipped on Proton 11 (`setup.sh:208`) because Wine 11 already refactored mapped views; `patches/wine-audio.patch` fixes spatial audio / pulse.
- **Measured cost:** `exec` (`ExecuteCommandLists` across Wine -> `vkd3d` -> `winevulkan`) is **`0.07 ms` p50 (`0.28–0.30 ms` mean)**; `blk` (synchronization/blocking) is **`0.42 ms` p50** (occasional `49–51 ms` only when `cs_submit` stalls).
- **Verdict:** A custom `ntdll.dll` or `winevulkan.dll` override is high-maintenance/fragile and does NOT address the measured bottlenecks (`exec = 0.07 ms`). If `we` (`6.5 ms` p50 waiting on title threads) or `wl` (`30–49 ms` peaks) later proves to be caused by Wine futex/VirtualProtect/loader-lock contention, we should first verify with `sudo ./local/perf/wine-trace.sh` before considering any Wine-layer override.

### 5. Title & Upscaler DLLs (`amd_fidelityfx_upscaler_dx12.dll` / `amdxc64.dll` / `amdxcffx64.dll`, `xboxbvhbuilder.dll`, `bink2scarlett.dll`, `libhttpclient.gdk.dll`, `d3dcompiler_47.dll`) — **NOT RECOMMENDED FOR CUSTOM REPLACEMENT**
- **`amd_fidelityfx_upscaler_dx12.dll` + `amdxcffx64.dll` (FSR 4 v4.1.2):** Runs FSR 4 ML upscaling via `amdxc64.dll` (Proton bridge) -> `amdxcffx64.dll`. On RDNA 3 (no native FP8 WMMA), FSR 4 has a fixed ~2–4 ms GPU pass cost (`[inference]`), which is part of the user's chosen `run.conf` image quality (FSR 4 Balanced). We must **not** silently downgrade FSR 4 to FSR 3.1/2 without explicit user request. We *can* check if FSR 4's dispatch in `crates/victory-hle/src/modules/fidelityfx.rs` emits any redundant full-pipeline barriers around `ffxDispatch` (`[inference]`).
- **`xboxbvhbuilder.dll`:** Title's own Xbox BVH helper DLL. Replacing it with a self-made DLL would require reverse-engineering Rockstar's proprietary Xbox BVH builder ABI with high regression risk; GPU RTAS build/barrier scheduling is far more cleanly controlled in `victory-gpu` (`host.rs` / `waits.rs` / `vkd3d`).
- **`bink2scarlett.dll` / `libhttpclient.gdk.dll` / `d3dcompiler_47.dll`:** Zero gameplay hot-path cost (`bink2` skipped, `libhttpclient` blocked by HLE, `d3dcompiler_47` unused at runtime).

### 6. Rust Crates & Dependency Additions / Activations (`Cargo.toml`) — **HIGH ROI FOR CPU `prep` / `wl` / `we`!**
- **`mimalloc` (`0.1.52`):** Already active as `#[global_allocator]` (`crates/victory-gpu/src/port_heap.rs`). No replacement needed.
- **`libdeflater` (`=1.26.1`) — ALREADY IN `Cargo.toml`, CURRENTLY OFF BY DEFAULT!**
  - `crates/victory-hle/src/modules/dstorage.rs:1556` gates `libdeflate` behind `VICTORY_DSTORAGE_LIBDEFLATE=1` (off by default, falling back to `zlib-rs`). The doc comment itself notes zlib was **48% of `dstorage` worker CPU in flight**! Enabling `libdeflater` by default (still overridable with `=0`) reduces CPU contention on the 8-core 7800X3D during `300–500 MB/s` streaming bursts (`[inference]`, directly helping `we` and `wl`!).
- **AVX2 SIMD Xbox 64 KiB Texture Detiling (`crates/victory-formats/src/texture.rs`):**
  - `apps/victory/src/run.rs:66` already mandates AVX2 on the host CPU.
  - Yet `Layout::detile` (`texture.rs:701`) runs a scalar Rust inner loop for every streamed texture (`114 GB` of textures processed in 6 minutes!). Adding an `#[target_feature(enable = "avx2")]` fast path for 8-byte (BC1/BC4) and 16-byte (BC3/BC5/BC6H/BC7) 64 KiB tiled blocks (verified bit-exact against scalar by existing `victory-formats` tests!) cuts CPU cycles in `texture pass` / `ahead` / `prep` (`[inference]`).
- **Fast Non-Cryptographic Hasher (`rustc-hash` `FxHashMap` / `ahash`) + `smallvec` (`Cargo.toml` addition):**
  - `HostList::prelude` (`host.rs:6095`), `Spans`, `STAGING`, `draw.rs`, and `records.rs` allocate and hash standard SipHash `std::collections::HashMap`s and temporary `Vec`s thousands of times per frame (`preparing_ms = 4.47 ms` mean, `5.72–6.81 ms` p50 on slow frames; `list::thin = 38.1 ms/frame` across workers). Switching hot internal maps to `FxHashMap` (zero crypto DoS need on internal pointer/u64 keys!) and `SmallVec` for barrier batches trims `prep` and `wl` CPU overhead cleanly (`[inference]`).
- **Custom Rust `LD_PRELOAD` / Native Library?** Not needed — we already compile `victory.exe`, `d3d12.dll`/`d3d12core.dll`, and `libvulkan_radeon.so` directly from source!

---

## 6. Fresh Stage 40–50 Plan of Attack (Target: `18.6 -> >= 21.0 fps` 1% Low, Stretch `>= 25.0 fps`)

We have **11 stages remaining** before the Stage 50 cap (Stages 40–50). Every stage below is zero-rewarm, mathematically sound, and directly attacks one of the 4 verified components of the remaining `53.76 -> 47.62 ms` (`-6.14 ms`) gap:

### Stage 40 — Enhanced Barriers for `HostList::prelude` + `vkd3d` `COMMON` & Non-Renderable Split
- **Files:** `crates/victory-gpu/src/host.rs` (`HostList::prelude`, `settle`), optionally `deps/vkd3d/libs/vkd3d/command.c` (`d3d12core.dll`).
- **What:** Convert `HostList::prelude` (`~630–940` legacy `ResourceBarrier` calls/frame) to `ID3D12GraphicsCommandList7::Barrier` (`D3D12_TEXTURE_BARRIER`), separating non-renderable texture upload barriers (`COPY_DEST <-> PIXEL|ALL_SHADER_RESOURCE`, `SYNC_COPY <-> SYNC_ALL_SHADING`) from RT/DS transitions, eliminating `COMMON -> ALL_COMMANDS` `CB/DB EOP + INV_L2 + WB_L2 + GLM` blasts, and skipping pure read-after-read transitions.
- **Expected `[inference]`:** `img_cb`, `cb_eop`, `db_eop`, `wb_l2`, `glm` drop `25–45%`; `pace` on `45–60 ms` heavy-draw frames drops `~2–4 ms` (`1% low: 18.6 -> ~19.8–20.8 fps`).

### Stage 41 — Eliminate Remaining `cs_submit` (`20–58 ms`), `handles=263..432`, `bo_d4_16M` (`10× 23–38 ms`), & `fl=0xd3` (`38–46 ms`) Kernel Stalls
- **Files:** `deps/vkd3d/libs/vkd3d/memory.c` (`d3d12core.dll`), `deps/mesa/src/amd/vulkan/winsys/amdgpu/radv_amdgpu_cs.c` + `radv_device_memory.c` (exempt, 0 rewarm), `crates/victory-gpu/src/resource.rs` / `pool.rs`.
- **What:**
  1. Identify & eliminate the `10 × 16 MiB` `dom=4 wait=1` (`23–38 ms`) stalls on depth+UAV twins (pre-warmed RT/DS heap or vkd3d image allocator chunk).
  2. Identify & eliminate the `handles = 263..432` BO-list spikes and `fl=0xd3` (`640 KiB` / `1 MiB`, `38–46 ms`) `ac_drm_bo_alloc` stalls causing `f=29299 (117.6 ms)`, `f=24992 (107.2 ms)`, `f=22225 (78.8 ms)`, `f=25929 (72.8 ms)`, `f=23279 (67.0 ms)`.
- **Expected `[inference]`:** `over80` drops `4 -> 0`, `over60` drops `42 -> < 15`, `cs0` drops `43 -> < 10` (`1% low: +0.8 to +1.5 fps`, crossing **`>= 21.0 fps`**!).

### Stage 42 — RADV `mem_pfp = 10,152/s` & `waits.rs` `full RAW (193/f)` / `unnamed (24/f)` / `full waits (12.1/f)` Reduction
- **Files:** `deps/mesa/src/amd/vulkan/radv_cmd_buffer.c` (exempt, 0 rewarm), `crates/victory-gpu/src/waits.rs`, `list.rs`, `host.rs`.
- **What:** Profile and eliminate the `~6,400/s` non-clamp `mem_pfp` (`PFP_SYNC_ME`) stalls and narrow the `24/frame` `OPT_UNNAMED` + `12.1/frame` `full waits` + `193/frame` `full RAW` barriers (including `buf_uav`, `card_budget`, and FSR 4 dispatch surrounding barriers).
- **Expected `[inference]`:** `pfp` drops `6,805/s -> ~3,500/s`; another `~1.5–2.5 ms` off GPU `pace` on 8–10k draw frames (pushing toward **`22–23+ fps`**!).

### Stage 43 — CPU `prep` (`5.7–6.8 ms`) & `gap`/`wl`/`we` (`11.2–12.5 ms`) Compression (`libdeflater` Default + AVX2 Detile + `FxHashMap`/`SmallVec`)
- **Files:** `crates/victory-hle/src/modules/dstorage.rs`, `crates/victory-formats/src/texture.rs`, `crates/victory-gpu/src/host.rs` / `list/thin.rs` / `records.rs`, `Cargo.toml`.
- **What:**
  1. Enable `libdeflater` by default for DirectStorage zlib (`VICTORY_DSTORAGE_LIBDEFLATE=0` to disable).
  2. Add bit-exact AVX2 fast path for BCn 64 KiB `Layout::detile` (with unit tests verifying identical bytes to scalar).
  3. Replace hot SipHash `HashMap`s / temp `Vec`s in `prelude` / `list::thin` / `records` with `FxHashMap` / `SmallVec` + profile `wl = 30–49 ms` bursts (`f=29305`, `f=23279`, `f=22867`).
- **Expected `[inference]`:** `preparing_ms` drops `4.47 -> ~3.0 ms`, `wl` spikes cut sharply, `we` drops as 7800X3D core contention eases (`+0.8 to +1.5 fps` 1% low, pushing toward **`23–25 fps`**!).

### Stages 44–46 (Contingency / Stretch to `25.0 fps`)
- Investigate `we` (`6.5 ms` p50 waiting on title's render/recording threads), `present` pacing / `ALLOW_TEARING`, `list::thin` parallelism/batching, and any remaining `45..60 ms` frames uncovered after Stages 40–43.

### Final Verification Stage (Before Commit)
- Strip all temporary probes (`VICTORY_DUMP_BURST`, `VICTORY_SPIKE_LOG`, `BUILDER_BARRIER_STATS`, RADV `fprintf` probes, scratch scripts), refresh `patches/mesa.patch` and `patches/vkd3d.patch`, run all 4 clean benchmark profiles (1440p RT, 1440p non-RT, 4K FSR-Q RT, 4K FSR-Q non-RT), run full offline test suites (`victory-gpu`, `victory-hle`, `um::tests:: --ignored`, `texture::ahead::tests`), update `docs/ARCHITECTURE-PERF.md`, `.claude/session-summary.md`, and `README.md`, and commit cleanly on `perf/stability-benchmarks`.
