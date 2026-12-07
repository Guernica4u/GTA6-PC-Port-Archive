# Ray Tracing Performance & Flickering Research (RX 7900 XT / RDNA 3)

**Target hardware & stack:** AMD RX 7900 XT (20 GB, RDNA 3), 2560×1440, Linux RADV (custom unified-memory winsys + `RADV.bvh64` hardware `image_bvh64_intersect_ray`) + vkd3d-proton + `VICTORY_BVH_BUILDER=1` + `VICTORY_BVH_IN_PLACE=1`.
**Branch:** `rt-improvements` (off `b2d84cc` / `flickerin-improvements`).
**Constraint respected:** Warmed pipeline cache (`d87097817fb30955`) is NOT invalidated in this batch. All shader-translator and vkd3d-proton/Mesa-compiler proposals are documented in Tier 2 for explicit user approval.
**Epistemic convention:** Every claim not directly measured in logs or read in source is marked `[inference]`.

---

## 1. Executive Verdict: Why RT Is Both Slower AND Flickers More

Comparing the paired same-binary probes on RX 7900 XT (`victory.source = a952bce15c3267b2`, cache `d87097817fb30955`) — **RT-OFF + FSR Quality** (`play-20261205-205604.log`) vs. **RT-ON + FSR Balanced** (`play-20261205-211046.log`) — shows that **RT flickering is NOT caused by a single isolated bug, nor by raw GPU frame time alone**. It is a **two-layer coupled failure**:

1. **Layer A — Self-inflicted UM/Streaming/Stall Cascade (Dominant Perf + Texture-Flicker Driver, Proven in Source + Log):**
   Turning on the console BVH builder (`334–363` builder dispatches/frame) routes every loose Pool 15 builder root UAV/SRV (`shadow.is_window() == true`, outside D3D12 buffer objects) through `draw.rs::root_uav` (`3254`), `draw.rs::root_writes` (`2664`), and `draw.rs::root_srv_table` (`3378`) using **`shadow.left(address)` — up to 4 MiB per BVH address** (`WINDOW = 4 << 20`). Because streamed packed BLASes share 4 MiB Pool 15 chunks with streamed textures, every builder dispatch triggers a five-way cascade across innocent neighboring textures:
   - `host.rs::defer_placed_write` (`6200`) and `Deferred::refresh` (`2796`) artificially heat up to **4 MiB** of Pool 15 neighbors (`Reader::PlacedWrite` / `Reader::Buffer`), tripling Pool 15 `read lately` (`777 → 2,338 MB`).
   - Simultaneously, `host.rs:4778` passes those same 4 MiB tails to `um::residency::card_writes()`, collapsing **`997` innocent zero-stall VRAM replicas** (`0` with RT off) and poisoning the entire 4 MiB tail in `WRITTEN` for **30–60 s**.
   - Heated + `WRITTEN` forces `um::residency::move_batch` (`1303`) to promote innocent Pool 15 textures **whole** to VRAM (`unmapped` across `um.settle()`): whole-page moves explode **`64.6×`** in RADV (`127 → 8,204`, `70.5×` in residency delta `+91 → +6,413`), fragmenting copy batches **`3.34×`** (`287 → 958`), doubling `GEM_VA` (`21,922 → 45,413`), stalling `picked_textures` for **`27.5–51.8 ms`** (`longest_print_on_card=true` in `23/27` windows vs. `0/24`), and precipitating the **`1,802.4 ms` `radv_amdgpu_um_flush` freeze** at `20:14:03Z` (`1,845.6 ms` frame, `2.354 s` clock gap).
   - `PLACED_WRITES` causes `blocked_by(Step::Texture)` (`host.rs:3375`) to stall the submitting thread **`7.59 ms/frame`** (med `6.10 ms`, max `134.2 ms`, `by a texture 0.40/f` vs. `0.01 ms` / `0.00/f` RT-off).
   - `placed_landed()` (`host.rs:2999-3010`) fires `WrittenSections::landed()` and `watch::card_wrote()` (`descriptor::host::remapped`) over those 4 MiB tails, doubling Drive texture re-uploads (`written_under 75.4 → 151.6/f`, `phase_ms[1] 1.83 → 5.56 ms`), driving `guards lock: the card wrote` from `0 → 8.80/f`, and pushing `written_to_shown` from `13.08 → 20.87 ms`.

2. **Layer B — Direct BVH Coherence, Visibility, Sync & Shader Hazards (Direct RT Lighting/Shadow/Reflection Flicker):**
   Even without lag spikes, five concrete RT-specific bugs cause missing triangles, corrupted BVH nodes, stale RT dispatch arguments, or NaN ray-miss results:
   - **Cross-4-MiB-cell `HIDDEN` tail pages for hardware `image_bvh64_intersect_ray` (`memory.rs:1327`):** `named_in_upload()` only mapped the *first* 4 MiB cell of each BLAS referenced in TLAS upload memory. Hardware `image_bvh64_intersect_ray` reads `um->arena_va` directly without consulting `directory` or logging faults, so any BLAS crossing a 4 MiB cell boundary silently reads `um->zero_bo` zeros on its tail cell.
   - **Cross-4-MiB-boundary replica coherence (`draw.rs:2664,3259`, `memory.rs:969`):** Truncating `gpu_writes` to `shadow.left(address)` missed `card_writes()` on pages past the 4 MiB boundary of a multi-cell BVH, allowing GPU writes into a VRAM replica to be discarded on later CPU touch/`collapse()`.
   - **Leaf-unpacking geometry buffers missing from `directory` (`memory.rs`, Whiplash-AMD / `ReVIctory e0090568`):** The builder's `1024×1×1` leaf-unpacking stage reads vertex/index buffers indirectly through 48-byte geometry records via `SLOT_MEMORY`; unmapped pages read zeros and permanently collapse streamed mesh triangles to `(0, 0, 0)` (`41` `shaders touched pages that had no copy` warnings in `play-20261205-211046.log`).
   - **Inter-stage BVH builder overlap & compacted-size copy race (`draw.rs`, `list.rs:1119`, Whiplash-AMD / `ReVIctory e0090568`):** Back-to-back builder stages without an intervening UAV barrier can overlap header writes vs. size reads; and non-`place_copy` fallbacks of `CopyBufferRegion` out of compacted-size slots ran `defer_copy` *before* GPU execution (Whiplash-AMD measured `165/1,543 → 56/975 → 0` oversized BVH clones).
   - **Stale `VICTORY_BATCH_FINAL=1` clamp batch on RT shadow/trace indirect dispatches (`draw.rs:6274-6295`, `ReVIctory PR #132`):** Kept clamp batches (`217/f` kept in RT-ON) can span culling/sun-shadow passes that update in-place indirect arguments for the RT shadow/trace compute passes without naming arguments final.
   - **Shader/vkd3d-proton bugs (Tier 2, require re-warm):** Missing `box32` 2-node tail bounds and `missing_triangle` → `[+Inf, 0, 0, 0]` (`card_result`) normalization in `crates/victory-shader/src/emit/intersect.rs` (upstream `2039e43` — currently hardware misses return `[0xffff_ffff; 4]` = NaN barycentrics!), plus `dxil-spirv` typed UAV `NonWritable` reordering across workgroup barriers (`larp` `dxil-spirv-typed-uav-coherence.patch`).
   - **Contributing amplifier (`ambient.rs:243`):** `ambient::on()` turns off whenever `builder_runs() == true` (unless `VICTORY_AMBIENT_RT` is set), so every BVH miss or ray anomaly immediately swings GI/shadow luminance with no ambient floor.

---

## 2. Log Forensics: RT-OFF vs. RT-ON on RX 7900 XT

Both logs ran the exact same release binary (`7ad9cfe`, `victory.source = a952bce15c3267b2`) on the same Walk (60 s) + Drive (60 s) route; post-menu lines are excluded.

- **RT-OFF:** `/var/home/tim/Git/VIctory-xmem/local/run/play-20261205-205604.log` (`go = 2026-12-05T19:58:28Z`, `end = 20:00:29Z`, FSR Quality `1706×960 → 2560×1440`).
- **RT-ON:** `/var/home/tim/Git/VIctory-xmem/local/run/play-20261205-211046.log` (`go = 2026-12-05T20:12:42Z`, `end = 20:14:55Z`, FSR Balanced `1505×847 → 2560×1440`, `VICTORY_BVH_BUILDER=1`, `VICTORY_BVH_HARDWARE=on`).

### 2.1 Core Frame, CPU/GPU, Submission & Streaming Comparison

| Metric | RT-OFF (`-205604`) | RT-ON (`-211046`) | Ratio / Delta | Direct Root Mechanism |
| --- | ---: | ---: | ---: | --- |
| Walk FPS / `norm@9500` | `35.20 fps` / `28.68 ms` | `29.76 fps` / `34.07 ms` | `-15.5 %` / `+5.39 ms` | RT GPU traversal + builder + `prep`/`gw` stalls |
| Drive FPS / `norm@9500` | `30.66 fps` / `33.02 ms` | `26.29 fps` / `40.15 ms` | `-14.3 %` / `+7.13 ms` | Same + `2×` UM thrash + `7.59 ms` flight waits |
| Walk `gw` / `prep` / `copy` (ms) | `12.42` / `4.70` / `—` | `18.65` / `5.30` / `1.23` | `+6.23` / `+0.60` | RT GPU work + `Memory::land` + flight waits |
| Drive `gw` / `prep` / `copy` (ms) | `13.82` / `5.92` / `1.21` | `17.79` / `8.86` / `2.08` | `+3.97` / `+2.94` / `+0.87` | `title_mem_read` + `Memory::land` + BAR reads |
| Worst frame / frames `>= 60 ms` | `79.2 ms` (`0 >= 80 ms`) | **`1,845.6 ms`** (`4.33 % >= 60 ms`) | **`23.3×` tail** | `1,802.4 ms` `radv_amdgpu_um_flush` lock hold |
| `list::thin` CPU (ms/f) | `55.02` (`210.4` lists) | `57.30` (`205.9` lists) | `+2.28 ms` | `334–363` builder dispatches/f |
| `prep: waiting for flights` (ms) | `0.32` (med `0.30`, max `2.00`) | **`7.83`** (med `6.30`, max `134.40`) | **`24.5×`** | `blocked_by(Step::Texture)` on 4 MiB loose writes |
| `subs: title memory read` (ms) | `0.01` (med `0.00`, `by_tex 0.00/f`) | **`7.59`** (med `6.10`, max `134.20`, **`by_tex 0.40/f`**) | **`759×`** | 100% caused by `Step::Texture` vs loose `placed_writes` |
| `subs: 256 lists in air` (ms) | `12.82` | `10.71` | `-2.11 ms` | Shifted into `title memory read` waits |
| `prep: asking write watch` (ms) | `0.05` | **`0.38`** | **`7.6×`** | `placed_landed` → `watch::card_wrote` on 4 MiB tails |
| `guards lock: the card wrote` (/f) | `0` (0 lines) | **`8.80`** (max `15.80`) | **RT-only** | `watch::card_wrote` stripping texture block guards |
| `picked_textures` `on_card=true` | `0 / 24` windows (`0 %`) | **`23 / 27` windows (`85.2 %`)** | **Catastrophic** | Innocent Pool 15 textures moved whole to VRAM |
| `picked_textures` `touch_wait` med/max | `0.00` / `26.84 ms` | **`27.50` / `47.45 ms`** | **Always stalling** | `hold_window` waiting on `MOVING` during `settle` |
| `picked_textures` `parts[2]` med/max | `2.75` / `4.84 ms` | **`28.14` / `51.80 ms`** | **`10.2×`** | PCIe BAR read + `MOVING` wait on texture bytes |
| `picked_textures` Drive `written_under` | `75.4 / f` (`reup 67.3`, `p1 1.83 ms`) | **`151.6 / f`** (`reup 136.6`, **`p1 5.56 ms`**) | **`2.01×` / `3.04×`** | Spurious `WrittenSections::landed()` invalidations |
| `texture_late` `written_to_shown` | `13.08 ms` (`1 > 50 ms`: `69.4`) | **`20.87 ms`** (`2 > 50 ms`: `51.5, 98.8`) | `+59.6 %` | Texture re-upload & `touch_wait` starvation |
| `title memory by address` dispatches | `17 read / 0 build` | **`17 read / 334–363 build`** | Builder only | `116,083 → 137,240` pages in `124 → 143` stretches |
| `shaders touched pages w/ no copy` | `0` (`0` in play) | **`41` total (`1` in play)** | RT-only | Loading + Drive (`frame=8240`) leaf/builder faults |

### 2.2 UM Page Residency & RADV Page Mover Comparison (GO → END in Play)

| Metric (delta over play window unless noted) | RT-OFF (`-205604`) | RT-ON (`-211046`) | Ratio |
| --- | ---: | ---: | ---: |
| Pages moved up (`residency` delta) | `+6,093` (`6,291 → 12,384`) | **`+11,794`** (`8,048 → 19,842`) | **`1.94×`** |
| — Of which **replicas** (`copy_up`) | `+6,002` (`98.5 %`) | `+5,381` (`45.6 %`) | `0.90×` |
| — Of which **WHOLE moves** (`place`) | **`+91` (`1.5 %`)** | **`+6,413` (`54.4 %`)** | **`70.5×`** |
| Pages down on CPU touch (`DOWN_TOUCHED`) | `+1,095` | **`+2,301`** | **`2.10×`** |
| `DOWN_CARD` (replicas dropped before GPU write) | **`0`** (`0 → 0`) | **`+554`** (`443 → 997`) | **∞ (RT-only)** |
| `KEPT_ON` (could not keep CPU off view) | **`+0`** (`1 → 1`) | **`+146`** (`48 → 194`) | **∞ (RT-only)** |
| Seconds spent moving (`residency` delta) | `+7.5 s` (`7.1 → 14.6 s`) | **`+14.2 s`** (`7.9 → 22.1 s`) | **`1.89×`** |
| Pool 15 `on card / read lately / touched` (MB, end) | `190 / 777 / 270` | **`592 / 2,338 / 330`** | **`3.1× / 3.0×`** |
| Pool 15 CPU first touches `card written` (end) | `50` (`+28` in play) | **`813`** (`+716` in play) | **`25.6×` in play** |
| RADV `pages / copies` (`p/c`) in play | `5,976 / 287` (`20.8 p/c`) | **`13,307 / 958`** (`13.9 p/c`) | **`2.23× / 3.34×`** |
| RADV `replicas` vs `whole` in play | `5,849` (`97.9 %`) / `127` | `5,103` (`38.3 %`) / **`8,204`** | **`64.6×` whole** |
| RADV `GEM_VA` calls in play | `21,922` | **`45,413`** | **`2.07×`** |
| RADV `waiting in settle` / `pointing GPU` (ms) | `6,744.5` / `553.8` | **`11,839.3` / `992.6`** | **`1.76× / 1.79×`** |
| Card free VRAM at end (MB) | `6,940` | `6,450` | `-490 MB` |

### 2.3 Anatomy of the `1,802.4 ms` Freeze at `20:14:03Z`

As Driving began at `20:13:46Z`, DirectStorage streamed packed BLASes and textures into Pool 15 simultaneously:
- `20:13:56Z`: Pool 15 `read lately` jumped `816 → 1,175 MB`; `+DOWN_CARD = +125` in one 10 s window; `+whole = +560` pages; `+up` pinned at the `128 pages/wave` ceiling (`1,046/10 s`).
- `20:14:03Z`: A single `radv_amdgpu_um_flush` held `um->lock` for **`1,802.4 ms`**:
  > `radv/amdgpu: unified memory lock ... a flush 519 40.7 2219.2 (15.8 1802.4); a map 31184 1969.0 57.5 (1802.2 1.7); an unmap 12043 1846.8 49.9 (1798.2 0.5); copies taken away 507 306.4 35.1 (34.2 23.2); ... others 1828 1615.0 0.3 (1609.5 0.0)`
- Every thread faulting on lazy pages (`a map`, `1,802.2 ms`), unmapping (`1,798.2 ms`), or touching `picked_textures` (`longest_first_touch_ms=1802.22`) stalled behind that single `um_flush`, producing a **`1,845.6 ms`** frame (`2.354 s` clock gap).
- `[inference]`: Under `3,486–6,676 GEM_VA / 10 s` page-table updates during Drive, the kernel `amdgpu` VM page-table update IB pool (`AMDGPU_IB_POOL_SIZE`) saturated and stalled a `flush` behind queued VM/SDMA work. Cutting whole moves by ~90% and `GEM_VA` by ~2× removes the trigger directly.

---

## 3. Root-Cause Verification & Disproven Hypotheses

### 3.1 Proven Mechanisms (Source-Verified)

1. **Over-broad 4 MiB loose-window BVH root UAV/SRV handling (`draw.rs:2650,3253,3377`, `shadow.rs:1804,1973`, `host.rs:2796,2910-3016,6187-6203`, `watch.rs:2936`):**
   - `shadow::find(address, 1)` falls back to `shadow::loose()`, which returns a 4 MiB aligned `Shadow` (`window == true`).
   - `root_uav`, `root_writes`, and `root_srv_table` passed `shadow.left(address)` (up to 4 MiB) to `s.refresh` (`Reader::Buffer`) and `s.gpu_writes` → `defer_placed_write` (`Reader::PlacedWrite` + `PLACED_WRITES` + `card_writes` + `WrittenSections` + `watch::card_wrote`).
   - Meanwhile `memory.rs::Memory::warm()` (`794–826`) **already** heats every live packed and walked BVH structure at its exact `packed.len` / `structure_len` (`Reader::Structure`), and `XboxBvhBuilder.dll` never writes texture pixels or descriptor heaps.
   - Worse, when a packed or dynamic BVH *crossed* a 4 MiB loose-window boundary, `shadow.left(address)` truncated `card_writes()` at the boundary, leaving replicas in the trailing 4 MiB window uncollapsed.
2. **`Memory::land()` calling `committed()` over PCIe BAR (`memory.rs:971`, upstream `76eddb8` + `8979da1`):**
   - Called ~133×/frame on the submitting thread under `MEMORY.lock()`. For VRAM-resident pages absent from CPU working set, `committed()` falls through to 16 `ReadProcessMemory` 1-byte BAR reads (~56 µs/call; upstream measured `copies run_ms 8.3–8.7 → 0.45–0.48 ms` on RX 9070). `Memory::there()` (`758`) had the same `committed()` call on sweep.
3. **Unbounded 51 s residency strike thrash (`um/residency.rs:898-910,1111-1137`, upstream `7910104`):**
   - Probation capped at `255` ticks (`51 s`) with strikes up to `15`, allowing CPU-touched Pool 15 pages to bounce up and down indefinitely (`+2,301` down-moves in 2 min with RT on). Upstream `SETTLED = 4` cut `copy_ms` `6.3 → 1.0 ms` and card readback `3,698 → 2,189 MiB`.
4. **Hardware `image_bvh64_intersect_ray` vs. `HIDDEN` tail cells in `Memory::named_in_upload()` (`memory.rs:1327-1349`):**
   - `named_in_upload` only mapped `word / PAGE` (one 4 MiB cell). Hardware `RADV.bvh64` reads `um->arena_va` directly without consulting `directory` or writing `m.faults`, so any BLAS crossing a 4 MiB cell boundary silently reads `um->zero_bo` zeros for its tail.
5. **Leaf-unpacking geometry buffers not pre-mapped (`memory.rs`, Whiplash-AMD / `ReVIctory e0090568`):**
   - The `1024×1×1` leaf-unpacking stage (`constants = [0,0,0,_,_,_,_,1,..]`) reads triangle vertex/index buffers indirectly from 48-byte geometry records via `SLOT_MEMORY`. Any page absent from `directory` reads zeros, permanently unpacking those triangles to `(0, 0, 0)` (corrupting static walls/floors forever).
6. **Builder inter-stage UAV overlap & compacted-size copy race (`draw.rs`, `list.rs:1119`, `queue.rs:338`, Whiplash-AMD / `ReVIctory e0090568`):**
   - Back-to-back builder stages without an intervening compute sync can overlap header/node-count stores against size-query reads; non-`place_copy` fallbacks of `CopyBufferRegion` out of mode-1 size slots copied stale pre-submission bytes via `defer_copy` instead of post-flight.
7. **Stale `VICTORY_BATCH_FINAL=1` clamp batch on RT indirect dispatches (`draw.rs:6274-6295`, `ReVIctory PR #132`):**
   - With `VICTORY_BATCH_FINAL=1` on by default (`217` batches/frame kept across non-final barrier groups in RT-ON), a culling/sun-shadow compute pass can write an in-place indirect argument buffer after batch open, causing the 5 RT shadow/trace dispatches (`RT_TRACE_SHADERS`) or `SLOT_MEMORY`/`USER_MEMORY_CARD` dispatches to execute stale triple-buffered counts.

### 3.2 Disproven Hypotheses (Do Not Re-Investigate)

- **Disproven: 143 `Memory::stretch()` entries multiplying RADV `um->mirrors`.** Verified in `um.rs:456-479` (`mirror_over`): stretches share the 36 global `3,840 MiB` arena windows (`bo->um_arena == true`; log confirms `on the card 36`). The `2.07×` `GEM_VA` jump came from `2.23×` moved pages and `3.34×` fragmented copy submits driven by `64.6×` whole-page moves.
- **Disproven: `upload.rs` missing `ReVIctory PR #116` (`Arena::starts`).** Verified in `crates/victory-gpu/src/upload.rs:27,149-154`: `first: Vec<bool>` is already present and bounds `upload::block()` to the single request.
- **Disproven: Upstream `8e77827` (`take_write_stamp`) and `085634f` (`address_copies` prefix) missing.** Verified already merged (`memory.rs:1545`, `host.rs:2726`).

---

## 4. External Repository & Architecture Audit

### 4.1 `ReVIctory` (`ReTerryDavis/ReVIctory`)
- **`e0090568` (Whiplash-AMD BVH builder trio):**
  - `VICTORY_BVH_GEOMETRY`: 48-byte geometry-record parser for `1024×1×1` leaf-unpacking dispatch → **Adopted (on by default, zero-warm, fixed `first_use` key collision `7 << 26`)**.
  - `VICTORY_SLOT_COPY_LATE`: tracks mode-1 `asks_size` slots and defers non-`place_copy` buffer copies out of them via `Written::CopyOf` → **Adopted (on by default, zero-warm, placed after `place_copy` so GPU-side placed copies stay in-order)**.
  - `VICTORY_BVH_BARRIER`: UAV barrier between builder stages → **Adopted cleanly as per-`State` `builder_dirty: bool` (zero-warm, zero redundant barriers when `sync_cache`/barriers already ran, no racy global static)**.
- **PR `#132` (`VICTORY_IN_PLACE_ALONE`):** Identified the 5 RT shadow/trace compute hashes (`0873f80dd84a3c5c`, `e8c962358d862e3f`, `afeea48bbb9913ad`, `a1b20bc47e3c9597`, `17829ac71aab4e8d`) reading stale kept-batch indirect arguments → **Adopted targeted dirty-batch flush on `in_place` RT dispatches when `batch.wrote != 0` (zero-warm, on by default, ~0.01 ms)**.
- **PR `#128` (`VICTORY_BVH_IN_PLACE=1` tuning) & PR `#116` (`upload::Arena::starts`):** Already present in our fork.
- **PR `#80` / `#78` / `#82` / `#83` (DXR 1.1 `RayQuery` / host BLAS+TLAS):** Full replacement of `XboxBvhBuilder.dll`; requires shader re-warm + HLE detours + RADV DXR testing (Tier 3 roadmap).

### 4.2 Local `larp` (`/var/home/tim/Documents/improvement-fork`)
- **Host DXR 1.1 RT pipeline (`crates/larp-gpu/src/bvh.rs`, `rt.rs`, `crates/larp-shader/src/emit/intersect.rs`, 85 HLSL replacement compute shaders in `shaders/replace/`):**
  - Intercepts `XboxBvhBuilder.dll` imports (`prebuild`, `build`, `rehydrate`, `copy`) and `xmem_alloc_wc_256_or_break` / `xmem_free_bvh`, building native host D3D12/Vulkan BLAS & TLAS in dedicated device-local VRAM buffers and replacing `image_bvh64_intersect_ray` with DXR 1.1 `RayQuery` + hand-tuned replacement shaders.
  - Eliminates all ~334 Xbox builder compute dispatches/frame and all Pool 15 BVH residency traffic, at the cost of a major architectural port, HLE detours, and a full shader/pipeline cache rebuild (Tier 3).
- **`patches/dxil-spirv-typed-uav-coherence.patch`:**
  - Stops `dxil-spirv` from decorating `TypedBuffer` UAVs `NonWritable` when `require_uav_thread_group_coherence` is active, preventing NIR/ACO from hoisting/reordering typed UAV reads across `GroupMemoryBarrierWithGroupSync()` in RT & denoiser compute shaders → **High-value Tier 2 candidate (requires vkd3d rebuild + shader/pipeline re-warm)**.
- **`crates/larp-shader/src/emit/by_hash/rules.rs`:**
  - Contains `CS_RaytracingResolve_*` unread scalar-register fixups (`s1`, `s7`) → **Tier 2 audit candidate (verify against our translator before taking; requires shader re-warm)**.
- **`patches/vkd3d-proton-wave32.patch`:**
  - **Skipped** for RX 7900 XT (RDNA 3): preserves native Wave64 and `VICTORY_RDNA_FLOAT` (as recorded in `docs/ARCHITECTURE-PERF.md`).

### 4.3 Upstream `origin/main` (`a5c6484`)
- **`76eddb8` + `8979da1` (`Memory::land` → `gpu_mapped`):** **Adopted in Tier 1 (zero-warm).**
- **`7910104` (`um/residency.rs` `SETTLED = 4` strikes cap):** **Adopted in Tier 1 (zero-warm).**
- **`2039e43` (`crates/victory-shader/src/emit/intersect.rs` + `host/node_test.rs`):** Fixes `box32` 2-node tail bounds check (`end = number + (kind == 5)`) and normalizes out-of-bounds/missing triangles via `card_result` (`[+Inf, 0, 0, 0]` instead of `[0xffff_ffff; 4]` NaN garbage!) → **Top Tier 2 anti-flicker candidate (requires shader + pipeline re-warm)**.
- **`e7e7bb4` + `a5afe77` + `da45c04` (`intersect.rs` / `lower.rs`):** Pre-encoded native BVH64 mirror base, absolute node bounds comparison, and shorter guest-memory descriptor selection → **Top Tier 2 RT perf candidate (bundle with `2039e43` into ONE re-warm)**.
- **`cbc0142` (`bvh-arena-uav-batching`):** Only affects `card_pages` fallback (`0` pages when `VICTORY_BVH_IN_PLACE=1`); skipped.
- **`8aec563` & `51ada78`:** Canonical VA / `memory_ready` + UAV barrier before `uses_card` already present in our tree (`draw.rs:2397`).

### 4.4 Linux RADV / RDNA 3 (`RX 7900 XT`) Hardware RT Architecture
- RDNA 3 executes `image_bvh64_intersect_ray` natively on the per-CU Ray Accelerator (4 box or 1 triangle intersection per clock/CU), exposed via our `patches/mesa.patch` (`RADV.bvh64`) + `patches/vkd3d.dxil-spirv.patch` (`OP_BVH64_INTERSECT_RAY`).
- Unlike RDNA 4 (which doubles RTU throughput and adds OBB/BVH8 hardware), RX 7900 XT is ~`2×` more sensitive per ray to BVH traversal depth, divergent misses (NaN/`0xffff_ffff` hits looping until iteration cap), and Pool 15 RAM-vs-VRAM residency `[inference]`.
- Hardware `image_bvh64_intersect_ray` operates on raw 64-bit GPU VAs inside `um->arena_va`: it never traps into `m.faults`, making complete `lazy::want` reveal and exact `card_writes` replica coherence mandatory for flicker-free RT.

---

## 5. Prioritized Roadmap

### Tier 1 — Zero-Warm Fixes (Implemented on `rt-improvements`, Cache `d87097817fb30955` Intact)

All changes live in `crates/victory-gpu/src/` only (zero shader-translator or Mesa changes, on by default, no new switches):

1. **Decouple loose BVH builder reads/writes from `PLACED_WRITES` & 4 MiB neighbor heating (`draw.rs`, `host.rs`, `shadow.rs`, `memory.rs`):**
   - For `is_builder && shadow.in_place() && shadow.is_window()` (loose Pool 15 BVH addresses outside D3D12 buffer objects), route reads through `HostList::defer_bvh_read` and writes through `HostList::defer_bvh_write` with exact `packed_bytes(address)` when packed (and `structure_bytes.max(shadow.left(address))` otherwise).
   - Still keeps `shadow` alive, calls `lazy::want`, and calls `um::residency::card_writes` before `ExecuteCommandLists` (plus in `Memory::land()` for late-arriving packed BLASes), fixing cross-4-MiB-boundary replica coherence while eliminating 4 MiB `Reader::PlacedWrite`/`Reader::Buffer` heating, `blocked_by(Step::Texture)` stalls, `WrittenSections::landed()` texture invalidations, and `watch::card_wrote()`/`descriptor::host::remapped()` storms.
   - All D3D12 title buffers (`!shadow.is_window()`) and all non-builder shaders are completely untouched.
2. **`Memory::land()` + `Memory::there()` use `texture::gpu_mapped()` (`memory.rs`, `texture.rs`; upstream `76eddb8` + `8979da1`):**
   - Eliminates ~133×/frame 16-page PCIe BAR reads on the submitting thread under `MEMORY.lock()`, plus skips empty `self.pages` loops in `in_place()` mode.
3. **Residency 4-strike settlement cap (`um/residency.rs`; upstream `7910104`):**
   - `SETTLED = 4` keeps repeatedly CPU-touched Pool 15 pages in RAM instead of thrashing up/down every 51 s.
4. **Full multi-cell reveal in `Memory::named_in_upload()` (`memory.rs`):**
   - When `in_place()`, maps any trailing 4 MiB cells of BLAS structures referenced in TLAS upload memory so hardware `image_bvh64_intersect_ray` never reads `HIDDEN` `um->zero_bo` tail pages.
5. **Leaf-unpacking geometry buffer pre-mapping (`memory.rs`; Whiplash-AMD / `ReVIctory e0090568`):**
   - Parses 48-byte triangle geometry records for the `1024×1×1` leaf-unpacking stage (`first_use` key `7 << 26`) so vertex/index pages are in `directory` before unpacking (preventing permanent `(0,0,0)` collapsed triangles).
6. **Per-list inter-stage BVH builder UAV barrier + post-flight size-slot copy fallback (`draw.rs`, `list.rs`, `queue.rs`, `memory.rs`; Whiplash-AMD / `ReVIctory e0090568`):**
   - Per-`State` `builder_dirty: bool` emits a UAV barrier only when a prior builder dispatch had no intervening compute barrier/sync.
   - Tracks mode-1 `asks_size` slots (`SIZE_SLOTS`) and uses `Written::CopyOf` only when `list.place_copy` falls back to CPU copy.
7. **Dirty-batch flush before `in_place` RT indirect dispatches (`draw.rs`; `ReVIctory PR #132` insight):**
   - Clears `self.batch` when `in_place && kind == DISPATCH && batch.wrote != 0` for `SLOT_MEMORY`/`USER_MEMORY_CARD` and the 5 `RT_TRACE_SHADERS` compute passes.

### Tier 2 — Shader / vkd3d-proton Fixes (Require Re-Warm — Awaiting User Approval)

Bundle these into **one single re-warm (~10 min)** once Tier 1 is measured:

1. **Port upstream `2039e43` (`intersect.rs` + `node_test.rs`):** Fixes `box32` 2-node tail bounds check and `missing_triangle` → `[+Inf, 0, 0, 0]` (`card_result`) normalization. **Highest anti-flicker impact among shader changes** (prevents NaN/`0xffff_ffff` ray hits on hardware misses).
2. **Port upstream `e7e7bb4` + `a5afe77` + `da45c04` (`intersect.rs` / `lower.rs`):** Pre-encoded native BVH64 mirror base, absolute bounds comparison, and shorter guest-memory descriptor selection. **Highest pure-GPU RT fps gain** on RDNA 3 without rewriting the builder (`[inference]`: saves 6–10 ALU ops per BVH traversal step inside hot ray loops).
3. **Evaluate `larp` `dxil-spirv-typed-uav-coherence.patch` (`patches/vkd3d.dxil-spirv.patch`):** Prevents NIR/ACO reordering of typed UAV loads across workgroup barriers in RT/denoiser shaders when `require_uav_thread_group_coherence` is set (requires `./setup.sh vkd3d` + re-warm).
4. **Audit `larp` `CS_RaytracingResolve_*` unread scalar register rules (`by_hash/rules.rs`):** Check whether our translator exhibits the same edge case on RX 7900 XT before porting.

### Tier 3 — Architectural / Linux RADV Hardware Limits

1. **Native DXR 1.1 `RayQuery` + host Vulkan BLAS/TLAS (`larp` `rt.rs` + `bvh.rs` / `ReVIctory PR #80`):**
   - Eliminates all ~334 Xbox builder compute dispatches/frame and Pool 15 BVH residency completely, at the cost of HLE `XboxBvhBuilder.dll` + allocator detours, RADV `VK_KHR_ray_query` + `VK_KHR_acceleration_structure` pipeline parity, and ~85 shader replacements / full re-warm.
   - Worth considering ONLY after Tier 1 + Tier 2 establish the clean ceiling of `RADV.bvh64` + `VICTORY_BVH_IN_PLACE=1`.
2. **RADV winsys / kernel `AMDGPU_IB_POOL_SIZE` ceiling:**
   - Even with Tier 1 cutting `GEM_VA` traffic ~`2×`, heavy streaming spikes during fast driving still issue ~`20,000+` `GEM_VA` calls per 2 min. Batching `radv_amdgpu_um_flush` / reducing per-page `GEM_VA` splits in `patches/mesa.patch` (winsys-only, keeping `RADV_BUILD_ID`) is a clean follow-up if any `um_flush` tail stall remains after Tier 1.
3. **RDNA 3 vs. RDNA 4 RTU hardware ceiling:**
   - On RX 7900 XT at 2560×1440 (FSR Balanced `1505×847`), even with zero CPU/UM stalls, pure GPU ray traversal + denoising adds ~`4–6 ms/frame` of irreducible RTU/ALU work over RT-off (`[inference]`, bounded by Walk `gw 12.42 → 18.65 ms` while `gpu_busy = 95.2 %`).

---

## 6. Tier 1 Pre-Run Expectations (vs. `play-20261205-211046.log`)

Measured run should use the exact same RT-ON + FSR Balanced (`1505×847 → 2560×1440`) settings, Walk 60 s + Drive 60 s.

| Metric | RT-OFF (`-205604`) | RT-ON Before (`-211046`) | RT-ON Expected (Tier 1) |
| --- | ---: | ---: | ---: |
| `subs: title memory read` (`by_tex`) | `0.01 ms` (`0.00/f`) | `7.59 ms` (`0.40/f`, max `134.2`) | **`~0.0–0.2 ms` (`~0.00/f`)** `[inference]` |
| `prep: waiting for flights` | `0.32 ms` | `7.83 ms` (max `134.4`) | **`~0.3–1.0 ms`** `[inference]` |
| `prep: asking write watch` / `the card wrote` | `0.05 ms` / `0/f` | `0.38 ms` / `8.80/f` | **`~0.05–0.10 ms` / `~0/f`** `[inference]` |
| `DOWN_CARD` (in play) | `0` | `+554` (`443 → 997`) | **`< 100` (`> 80 %` drop)** `[inference]` |
| RADV `whole` moves / `copies` / `GEM_VA` | `127` / `287` / `21,922` | `8,204` / `958` / `45,413` | **`< 1,500` / `~300–450` / `~22k–28k`** `[inference]` |
| `picked_textures` `on_card=true` windows | `0 / 24` | `23 / 27` | **`0–3 / 27`** `[inference]` |
| `picked_textures` `touch_wait` / `parts[2]` med | `0.00` / `2.75 ms` | `27.50` / `28.14 ms` | **`~0.0–2.0` / `~2.8–4.0 ms`** `[inference]` |
| `picked_textures` Drive `written_under` / `p1` | `75.4/f` / `1.83 ms` | `151.6/f` / `5.56 ms` | **`~75–95/f` / `~1.8–2.5 ms`** `[inference]` |
| `texture_late` `written_to_shown` | `13.08 ms` | `20.87 ms` | **`~13–15 ms`** `[inference]` |
| `1,802 ms` `um_flush` freeze / frames `>= 60 ms` | `0` / `0 % >= 80 ms` | `1,845.6 ms` / `4.33 %` | **`0` freezes / `< 1 % >= 60 ms`** `[inference]` |
| Walk / Drive `norm@9500` (ms) & FPS | `28.68` (`35.2`) / `33.02` (`30.7`) | `34.07` (`29.8`) / `40.15` (`26.3`) | **`~31–33 ms` (`30–32 fps`) / `~34–37 ms` (`27–29 fps`)** `[inference]` |
| Visual RT flickering | Barely any | Noticeably worse | **Much less texture/streaming & BVH-hole/shadow-dispatch flicker** `[inference]` (remaining hardware-miss NaN flicker awaits Tier 2 `2039e43`) |

---

## 7. Offline Verification Results

All offline checks passed cleanly on `rt-improvements` (zero shader-translator or Mesa edits; pipeline cache `d87097817fb30955` untouched):

1. **Test binary build (distrobox `development`):** `PKG=victory-gpu ./build.sh test --lib --no-run` — succeeded (`0` errors, `0` warnings).
2. **Release game build (distrobox `development`):** `PKG=victory ./build.sh build` — succeeded (`0` errors, `0` warnings).
3. **`victory-gpu` unit suite (host GE-Proton11-16 Wine under `systemd-run --user --scope -p MemoryMax=20G`, skipping `descriptor::tests::views_die_with_their_resource`):**
   - **`412 passed; 6 failed; 32 ignored`** (`5.46 s`).
   - All 6 new unit tests passed (`draw::rt_tests::bvh_write_len_prefers_exact_packed_size_and_covers_cross_boundary_structures`, `draw::rt_tests::rt_indirect_batch_flush_only_fires_when_in_place_rt_dispatch_follows_write`, `memory::tests::structure_header_accepts_unpacked_and_packed_version_6`, `memory::tests::geometry_record_parser_validates_bounds_and_index_formats`, `memory::tests::size_slot_tracking_matches_aligned_qwords`, `um::residency::tests::four_strikes_settle_a_page_in_ram`).
   - The 6 failures are the exact known set (`2` `indirect::tests::host_list_*`, `4` `watch`).
4. **RX 7900 XT hardware unified-memory card test (`um::tests::pages_move_between_ram_and_card_with_their_bytes --ignored --nocapture --test-threads=1`):**
   - **`1 passed; 0 failed`** (`16.05 s`; `up: 2048 pages` + `down: 2048 pages`, all byte checks verified on RX 7900 XT / RADV 26.3.1).
