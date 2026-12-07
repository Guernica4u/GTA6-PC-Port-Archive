# Unified memory on a discrete card: what the layers under VIctory allow

Status: research, 2026-12-02, on `main` after the run `play-20261202-150300`. Nothing here was built or run. Scope: the
layers under VIctory (Mesa/RADV with `patches/mesa.patch`, vkd3d-proton, Wine as GE-Proton11-16 ships it, and the
amdgpu/TTM side of Linux 7.3.5). VIctory's Rust side is described only as far as it says what the lower layers must
give. Another report covers changes inside the Rust crates.

## Sources and notation

- Kernel: linux-stable `v7.3.5` (the running kernel is `7.3.5-ogc3.1.fc45`),
  `https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/<path>?h=v7.3.5`. Short names: `gem.c`,
  `cs.c`, `vm.c`, `ttm.c`, `object.c`, `hmm.c`, `gmc.c`, `dma_buf.c`, `vram_mgr.c`, `bo_list.c`, `amdkfd_gpuvm.c`
  are `drivers/gpu/drm/amd/amdgpu/amdgpu_*.c`; `kfd_svm.c`, `kfd_migrate.c` are in `drivers/gpu/drm/amd/amdkfd/`;
  `ttm_bo_vm.c`, `ttm_module.c` in `drivers/gpu/drm/ttm/`; `udmabuf.c` in `drivers/dma-buf/`; `userfaultfd.c`,
  `mprotect.c` in `mm/`; `task_mmu.c` in `fs/proc/`; `amdgpu_drm.h`, `userfaultfd.h`, `fs.h` in `include/uapi/`.
- Mesa: `deps/mesa` (26.3.1, the tree `setup.sh` builds, with `patches/mesa.patch` applied), by path and line.
  `patch:NNN` is a line of `patches/mesa.patch`.
- vkd3d-proton: `deps/vkd3d` at `71cae09`, by path and line.
- Wine: Valve's tree at `0be231deb686bc9c9dd15dae836baa5b3b02150e` (the `wine` submodule of GE-Proton11-16),
  `https://github.com/ValveSoftware/wine/blob/0be231deb686bc9c9dd15dae836baa5b3b02150e/<path>`.
- The record: `ARCH:NNN` is a line of `docs/ARCHITECTURE-PERF.md`; `DESIGN:NNN` of `docs/DESIGN-UM-PAGE-MOVES.md`.
  `LOG` is `local/run/play-20261202-150300.log` (the last measured run, go at 14:06:54 UTC).
- Read today from this machine, read-only: `mem_info_vram_total` = `mem_info_vis_vram_total` = 21,458,059,264 B,
  `mem_info_gtt_total` = 16,341,909,504 B (sysfs of the card); `CONFIG_UDMABUF=y`, `CONFIG_HSA_AMD_SVM=y`,
  `CONFIG_DEVICE_PRIVATE=y`, `CONFIG_USERFAULTFD=y`, `CONFIG_PTE_MARKER_UFFD_WP=y`, `CONFIG_MEM_SOFT_DIRTY=y`
  (`/usr/lib/modules/$(uname -r)/config`); `/dev/udmabuf` is `root:kvm 0660` and the user is in `kvm`;
  transparent huge pages `madvise`, for shmem `never`; `vm.max_map_count` 2147483642; amdgpu `noretry` -1 (default).
- Other projects, pinned: Xenia `95a5c3ee`, shadPS4 `d3a794b5` (GitHub), and two VIctory forks cloned under
  `local/research/` (VKtory `8a3cb80`, measured on an RX 9070 XT; VIctory-Nvidia-Linux `c22bd6e`).
- `[inference]` marks a claim neither read in source nor measured in this repository's record. A figure measured by
  another project is said to be theirs.

## 1. Summary

- The card is the limit (busy 98 %, the host waits 14 ms of a 33.2 ms frame for it, `ARCH:682-685`), and its time goes
  to a long serial chain of small dispatches and draws with a full L2 writeback and invalidate at every barrier
  (section 4). Where title memory lives changes the latency of every load after such a barrier, but the measured
  bound of placement on the mean frame is small: 0.7 to 2.6 ms (`ARCH:41`), 0.85 ms for the records copy
  (`ARCH:399`). The memory layer's large measured cost is not the mean but the stalls: a title thread that touches a
  moving page waits 20 to 42 ms (`ARCH:686`), and the mover spends 26.9 s of its thread in 5.6 minutes (`LOG`).
- Root of those stalls: the console's contract lets the CPU and the GPU use the same page, and this title does it
  (3,740 of 4,790 pages that went up came down again at a CPU touch, `ARCH:686`). Today a page has one copy, so it
  must move, and a move has to wait for the card's queue: the kernel orders an unmap after all earlier work of the
  process's GPU address space (`vm.c:1596-1602`), and the copy runs on the graphics ring behind the queued frame
  (`patch:1572`).
- What the stack allows that VIctory does not use: CPU memory the kernel can watch for writes without a fault reaching
  Wine (userfaultfd write-protect in async mode and `PAGEMAP_SCAN`, which Wine already uses for its own write watches),
  and a GPU view of that same memory through `udmabuf`, so one page can have a CPU master in RAM and a VRAM replica
  for the GPU. Neither works on today's GEM mappings, which the kernel marks `VM_PFNMAP|VM_IO`
  (`ttm_bo_vm.c:511`, `userfaultfd.c:2181-2182`, `task_mmu.c:2735`).
- Verdicts on the alternatives (section 6): everything in VRAM does not fit and makes CPU reads uncached; everything in
  RAM costs the GPU latency it cannot afford; userptr makes every protection change wait for the whole GPU; KFD's
  SVM migration does not cover graphics work on RDNA 3; sparse binding is the same ioctl the mover already calls.
  The one change that removes the stall class is a CPU master plus GPU replica for pages the GPU only reads,
  chosen by the title's own memory attributes, with the lower layers giving a replica operation and a dirty upload
  in the submit (6.C with 6.F). Its correctness rests on one fact not measured yet: which touched pages the GPU writes.
- Every RADV change costs about 10 minutes of pipelines and 7-8 GB of cache because RADV keys its cache on its own
  build id. Mesa already has a build option to pin it (`deps/mesa/meson.options:755-761`).

## 2. How unified memory is emulated today

### 2.1 What the title allocates (run `play-20261202-150300`)

From the `title memory asked for` and `XMemAllocatePhysicalPages` lines of `LOG` (14:03:10-14:03:19 UTC) and the
residency line at the go mark:

| Title memory | Console attributes | Size | Where it lives | Moves |
|---|---|---|---|---|
| Committed heaps, cached, GPU-visible | protection 0x22004 | 1,735 MB | RAM pool, `VkDeviceMemory` of the cached host type | no (not paged) |
| Committed heap, write-combined | 0x2404 | 2,199 MB | paged pool `1w`, VRAM frames | yes |
| Physical pages, mapped write-combined | flags 0x280 | 710 MB | paged pool `5w`, moved to VRAM before first map | yes |
| Physical pages | flags 0x280 | 185 MB | paged pool `7`, RAM frames | yes |
| Physical pages, viewed through cached and GPU-only spaces | flags 0x380, views 0x2004 / 0x801 | 6,236 MB | paged pool `15`, RAM frames | yes |
| Small committed heaps | 0x4, 0x2004 | about 100 MB | RAM | no |

Paged title memory is 9,330 MB, the card's room for it 8,176 MB (`LOG`, residency line at 14:03:21). The room is what
the CPU reaches of the card less 12 GiB (`crates/victory-gpu/src/um.rs:246`, `:510-546`).

The rules that put them there: a committed read-write allocation is backed by a pool, paged and on the card when the
title asked for write-combining (`crates/victory-hle/src/modules/xmem.rs:112`, `:239-264`); physical pages are a paged
RAM pool (`xmem.rs:641`) moved to the card whole if their first view is write-combined (`xmem.rs:546-555`,
`um.rs:1157-1220`).

### 2.2 The layers

1. **HLE** (`victory-hle`, `xmem.rs`): the title's `XMemVirtualAlloc`, `XMemAllocatePhysicalPages` and mapping calls
   become Wine allocations and placeholders at the console's addresses, then pools (`xmem.rs:151-209`).
2. **VIctory's um layer** (`victory-gpu/src/um.rs`, `um/residency.rs`, `um/lazy.rs`, `watch.rs`): opens its own
   Vulkan device through `vulkan-1.dll` (`um.rs:548-701`) and talks to the patched RADV through one private
   structure on `vkMapMemory2`, `VkMemoryAliasInfoRADV` with sType `1000999001` (`patch:290-307`). Its bits create a
   pool (`PAGED`), move pages (`PLACE`), settle moves, show or hide a pool page at a title address, and query usage
   (`um.rs:39-46`, `:721-831`).
3. **RADV patch** (`radv_amdgpu_bo.c`, `patch:310-2436`): a pool is a CPU window plus one 64 KiB GEM buffer ("frame")
   per page, each `VM_ALWAYS_VALID|EXPLICIT_SYNC|CPU_ACCESS_REQUIRED`, in VRAM or GTT for its whole life
   (`patch:1212-1239`, `:1315-1382`). Title views are `mmap(MAP_SHARED|MAP_FIXED)` of each frame at the title address
   (`patch:1901-1917`).
4. **vkd3d-proton**: VIctory opens title memory as D3D12 heaps from addresses, in pieces of 3.75 GiB
   (`um.rs:1619-1662`, `crates/victory-gpu/src/inplace.rs:1-35`). vkd3d turns that into a buffer-only custom heap
   (`deps/vkd3d/libs/vkd3d/device.c:7555-7592`) imported with `VK_EXT_external_memory_host`
   (`deps/vkd3d/libs/vkd3d/memory.c:1226-1250`). RADV's host-pointer import is intercepted by the patch: inside the
   title's address space it makes a virtual buffer whose GPU pages point at the pool frames (`patch:2198-2306`,
   `:2360-2367`). vkd3d never decides placement.
5. **amdgpu/TTM**: frames are ordinary GEM buffers. All always-valid buffers share the reservation of the GPU address
   space's root page directory (`gem.c:469-476`). CPU mappings of them are `VM_PFNMAP|VM_IO|VM_DONTEXPAND|VM_DONTDUMP`
   (`ttm_bo_vm.c:511`), and a CPU fault on them always falls back to `mmap_lock` (`DESIGN:64`, `gem.c:152-157`).
6. **Wine**: owns the title's address space. RADV's `MAP_FIXED` maps replace the backing of Wine views behind Wine's
   bookkeeping. Every access fault in the process enters `virtual_handle_fault`, which takes `virtual_mutex`
   (`dlls/ntdll/unix/virtual.c:4882-4940`), before the exception reaches VIctory's vectored handler.

### 2.3 How the GPU reaches a page

The title's addresses are mirrored on the GPU in an arena (64 strides of 2 GiB, `patch:371-372`, `:832-850`) and in
mirror buffers (`patch:852-884`). Only aliases shown to the card are mapped (`keep` mode, `patch:475`, `:953-992`).
Each 64 KiB page is one `GEM_VA REPLACE` per GPU place it is shown (`patch:723-743`). Pages not shown read a 32 MiB
zero buffer (`patch:348`, `:677-721`).

### 2.4 How a CPU touch of a card page is seen and served

- A lazy title view of a pool page starts unmapped. A first touch faults; Wine's `segv_handler`
  (`dlls/ntdll/unix/signal_x86_64.c:2558-2614`) calls `virtual_handle_fault` under `virtual_mutex`; the exception goes
  to VIctory's vectored handler (`crates/victory-gpu/src/watch.rs:3015-3027`), which maps the page through RADV
  (`um/lazy.rs:650-690`, `:745-790`). The next access is a GEM fault, served under the root reservation
  (`DESIGN:62-75`).
- To learn whether the CPU uses a page the card reads, the residency takes the page's views from the CPU
  (`VirtualProtect(PAGE_NOACCESS)`, `um/lazy.rs:798-813`, called from `um/residency.rs:664-675`) for a probation of
  2 s (`residency.rs:12`). A touch faults again through Wine, marks the page `TOUCHED` (`residency.rs:432-451`), and
  the next wave moves every touched page on the card down, with no budget (`residency.rs:699-704`). A page that the
  CPU touched while its move up was in flight goes straight back (`residency.rs:895-913`).
- In the session of `LOG`: 28,633 views taken from the CPU to watch and 36,590 touches while watched or up (the
  residency line at 14:08:57). Each is a `VirtualProtect` and a fault through Wine. A protection change costs about
  5 µs in this title's process on the NVIDIA fork's measurement (`local/research/VIctory-Nvidia-Linux/crates/victory-gpu/src/titlewrite.rs:8-13`);
  not measured here.
- The card's reads are known only from VIctory's own bindings (`um::heat`, called from `draw.rs:2595`, `:2662`,
  `host.rs:5641-5681`, `memory.rs:773-808`), not from the hardware.

### 2.5 A move (frame swap, `DESIGN` section 5, commit adb0438 and after)

1. The residency thread plans every 200 ms (`residency.rs:6`, `:528-744`) and drains batches of up to 32 pages with
   8 ms a tick (`residency.rs:748-752`, `:760-789`). Pages with a view that cannot be kept off the CPU stay
   (`residency.rs:811-820`).
2. RADV takes a frame of the other kind (`patch:1245-1260`), maps both frames in a move aperture
   (`patch:1292-1313`), holds title submits off with `bo_lock` (`patch:1712`), points every GPU place of the page at
   the new frame with an immediate `GEM_VA REPLACE` each (`patch:1589-1630`), replaces an anchor mapping with a
   delayed update so the copy's own submit clears freed mappings, which waits for all earlier work of the address
   space (`patch:1649-1660`, `:1724-1726`, `vm.c:1596-1602`), and submits one GFX IB of CP DMA copies
   (`patch:1534-1583`, ring `AMDGPU_HW_IP_GFX` at `:1572`).
3. Every later title submit carries the copy as a dependency until it is known done (`patch:1424-1439`,
   `:2526-2533`).
4. A CPU map of a page whose copy is not done waits for that copy, on that thread alone (`patch:2012-2024`). Settle
   waits for the last copy and maps the new frames into the pool windows (`patch:1857-1899`).

### 2.6 What moving costs, measured

| Figure | Value | Run / source |
|---|---|---|
| Pages moved, go to end (132 s) | 4,790 up, 3,740 down at a CPU touch, 11.0 s of the residency thread moving | `play-20261202-150300`, `ARCH:686` |
| Whole session (about 5.6 min) | 14,838 up, 7,190 down at a CPU touch, 26.9 s moving, 606 kept (a view could not be kept off the CPU) | `LOG`, 14:08:57 |
| Pages a copy | 1,162-1,238 pages in 47-49 copies each 10 s (about 25) | `LOG`, driver lines |
| Driver time each 10 s | settle 1,012-1,122 ms; pointing GPU addresses 253-316 ms; taking frames 3-6 ms; aperture 4-7 ms; holding submits off 0.5-1 ms; submitting 5-6 ms; 3,683-3,912 `GEM_VA` calls | `LOG`, last three driver lines |
| A title thread touching a moving page | 20-42 ms at the longest in each window; 41.5 ms in the last frame line | `ARCH:686`, `LOG` |
| Settle, single place call | 45.9 ms, 11.1 ms at the longest in the last frame line | `LOG` |
| The fingerprint's read (48 KiB) | 17 ms and more in 4 of 26 windows | `ARCH:686` |
| Copies of a second and more, refused copies | none | `ARCH:650`, `:660`, `:682` |
| Waits for the shared reservation (older code, trace) | 121 in two minutes, median 10.0 ms | `play-20261202-021016`, `ARCH:616` |
| `GEM_VA` over 1 ms, creates over 1 ms (trace) | 247 (median 5.8 ms, longest 37), 151 | `ARCH:618` |
| Pools at the end: MB on the card / read by the card lately / touched by the CPU / all | `1w` 2,199/243/0/2,199; `5w` 710/250/0/710; `7` 54/120/79/185; `15` 423/595/563/6,236 | `LOG`, 14:08:57 |
| Card free at the end | 2,530 MB | `LOG` |

## 3. Where the frame time goes today

| What | Figure | Run / source |
|---|---|---|
| Frame | 30.4 fps, 33.2 ms at 9,354 draws; 5 s windows 24.0-34.4 fps | `play-20261202-150300`, `ARCH:682-684` |
| Who waits for whom | card busy about 98 %; the host waits for the card 14.0 ms a frame; preparing lists 4.28 ms, copies 1.48 ms | `README.md:27-30`, `ARCH:685` |
| Draw count | about 1.2 ms for each 1,000 draws | `ARCH:662`, `:684` |
| The card's work in one frame | title compute 11.8 ms in 2,840 dispatches, 560 of them behind a waiting barrier at 13 µs each (7.4 ms); mesh draws 13.3 ms in 8,550; other draws 3.5 ms in 1,420 | diagnostics run `play-20261201-153532`, `ARCH:358-359` |
| The card's command processor | held at a barrier's drain in 35.6 % of samples, at an end-of-pipe event in 12 %; a shader stage busy in 80 %; board power 57 % | step 12, `ARCH:34` |
| Translated shaders | wait for memory about 3.5 times as often as the title's own code | `ARCH:370-378` |
| Pipeline compiles in play | none | `ARCH:432` |
| Texture passes (CPU, recording threads) | 5.1 ms a frame over all threads; title textures reach the screen 1.3 s after their write | `play-20261201-215941`, `ARCH:500-502` |
| Page moves | section 2.6: stalls of 20-42 ms on title threads, 11 s of a thread in 132 s | `ARCH:686` |
| Where title memory lives, on the card's time | 0.7-2.6 ms a frame in each draw band between placements (one run each, within noise) | steps 2 and 6, `ARCH:41` |
| A dependent load behind a barrier | +0.27 µs from card memory, +0.60 to +0.83 µs from shared write-back memory | floor test, `ARCH:287-288` |
| Descriptor records read from a card copy instead of RAM | waiting dispatches 12 % cheaper, 0.85 ms of compute a frame | `play-20261201-164231`, `ARCH:399` |
| The 710 MB write-combined pool left in RAM (with four other settings) | about 2.5 ms a frame slower than expected | `play-20261202-145200`, `ARCH:672-675` |

## 4. Why the hardware advantage does not show

1. **The frame is a chain of small serial steps, not a wide load.** 2,840 dispatches and about 10,000 draws a frame,
   77 % of dispatches under a microsecond, and a third of the command processor's time held at barrier drains
   (`ARCH:34`, `:358-360`). A card with more units than the console does not run a one-group dispatch faster
   [inference from the measured profile: busy samples high, power at 57 %]. This is the main cause and lies outside
   the memory stack.
2. **Every barrier empties the L2 on this card, so every load after it goes to memory.** RADV marks the RX 7900 XT's
   render backends as not coherent with its L2 (`deps/mesa/src/amd/common/ac_gpu_info.c:1243`; 20 channels against 24
   render backends), so `can_skip_buffer_l2_flushes` is false (`deps/mesa/src/amd/vulkan/radv_cmd_buffer.c:7934`)
   and a barrier writes back and invalidates the whole L2 (`git show 71955de:docs/RESEARCH-PERF-DEEP-DIVE.md`,
   lines 83-87). The patch's mode that keeps the L2 across buffer barriers on such cards is off unless
   `RADV_LAZY_L2_WRITEBACK=2` (`patch:9-42`); `run.sh` does not set it. Title buffers are read in place by address,
   so where a page lives sets the latency of the first loads after every barrier: from RAM over PCIe they cost 2-3
   times those from VRAM (`ARCH:287-288`). Checked since: with the mode on in play the L2 was kept across 95 % of
   the barriers and the frame was no shorter (step 14, `git show 71955de:docs/PERF-PLAN.md`), and the floor run
   under the mode on 2026-12-03 (`docs/ARCHITECTURE-PERF.md`, section 6, "The floor with
   `RADV_LAZY_L2_WRITEBACK=2`") splits the cost. A line read again from RAM behind a barrier is a refill (0.60
   microseconds, 0.01 with the L2 kept); a line read for the first time costs the same in both modes (0.27 from
   VRAM, 0.79 from RAM), and a refill from VRAM costs 0.01. So the title, not the flush, sets most of this point:
   the refill is at most about 0.75 ms a frame [inference], and where a page lives matters for first reads with or
   without the flush.
3. **The console contract shares pages; a split machine must pick one side.** On the console a page is fast for both
   processors. Here a page in RAM is slow for the card (point 2), a page in VRAM is uncached for the CPU (VKtory
   measured CPU reads of VRAM through the BAR at 0.02 GB/s against 25-28 GB/s from cached RAM on its machine,
   `local/research/VKtory/docs/learnings/memory-placement.md:44-53`; not measured here). This title uses the same
   pages from both: 3,740 of 4,790 pages moved up came down at a CPU touch (`ARCH:686`), and the 6.2 GB physical pool
   has 595 MB read by the card lately and 563 MB touched by the CPU (`LOG`).
4. **A move waits for the card's queue.** The new frame's GPU address takes effect only after every earlier submit of
   the address space is done (`vm.c:1596-1602`), and the copy goes on the GFX ring behind the queued frame
   (`patch:1572`). So a title thread that touches a moving page waits about one frame (20-42 ms, `ARCH:686`), and
   each batch puts one drain into the card's stream [inference: the drain's cost was never measured].
5. **The CPU side of title memory is not ordinary memory.** GEM mappings are `VM_PFNMAP|VM_IO` (`ttm_bo_vm.c:511`),
   so the kernel's cheap write tracking (userfaultfd, `PAGEMAP_SCAN`) cannot be used on them
   (`userfaultfd.c:2181-2182`, `task_mmu.c:2735`), faults on them cannot use the per-VMA lock (`DESIGN:64`), and
   every touch VIctory must see is a signal through Wine's `virtual_mutex` (`virtual.c:4890`) and a
   `VirtualProtect` (`mprotect`, which holds `mmap_lock` for write; `git show 71955de:docs/RESEARCH-WINE-MEMORY-KERNEL.md`,
   section 1).
6. **Textures are duplicated, not shared.** A D3D12 heap opened from title memory takes only buffers; a texture in it
   must be row-major with one level (`inplace.rs:27-31`, measured by VIctory on the software adapter;
   `deps/vkd3d/libs/vkd3d/device.c:7572` sets `ALLOW_ONLY_BUFFERS`). So every title texture is a host copy in VRAM,
   made on the CPU's recording threads (5.1 ms a frame, `ARCH:502`), and late (1.3 s, `ARCH:500`). This costs VRAM
   that title memory could use (8 GiB room on a 20 GB card, `um.rs:246`). The console's tiled layouts are RDNA 2's;
   RDNA 3's swizzle modes depend on the card's pipe and bank configuration, so sharing tiled bytes is not generally
   possible [inference].

## 5. What this card, kernel and driver allow

| Facility | What the source says | Consequence here |
|---|---|---|
| CPU-visible VRAM (resizable BAR) | All 21,458,059,264 B are visible (sysfs). RADV then exposes one device-local heap that is host-visible (`deps/mesa/src/amd/vulkan/radv_physical_device.c:476-513`, `:539-556`). CPU mappings of VRAM are write-combined unless the card is cache-coherent with the CPU (`vram_mgr.c:610-613`, `ttm_module.c:62-75`) | CPU writes stream; CPU reads are uncached PCIe reads (0.02 GB/s in VKtory's measurement, `memory-placement.md:48`) |
| GTT, cached (today's RAM frames) | A GTT buffer without `CPU_GTT_USWC` is cached for the CPU (`ttm.c:1212-1215`) and snooped by the GPU (`ttm.c:1453-1459`). The frames use no USWC flag (`patch:1220-1222`). The GTT manager's size is the TTM page limit, half of RAM (`ttm.c:2189-2195`; 16.3 GB here) | Coherent both ways; GPU reads cross PCIe |
| GTT, write-combined | `CPU_GTT_USWC` gives a WC CPU mapping (`ttm.c:1212-1213`) | CPU reads 0.16 GB/s (VKtory, `memory-placement.md:49`); no use for shared pages |
| userptr (`AMDGPU_GEM_USERPTR`) | A writable userptr needs an MMU notifier (`gem.c:546-550`); it is not always-valid and is parented to the root (`gem.c:552-566`). Every submit re-reads its pages with `hmm_range_fault` (`cs.c:913-939`). The notifier, run for any change of the range's mapping or protection (`mprotect.c:600-601`), waits for every fence of the root reservation with no timeout (`hmm.c:64-87`) | Any `mprotect`, write-protect or `PAGEMAP_SCAN` reset over such a range waits for all of the process's GPU work, with `mmap_lock` held |
| `VK_EXT_external_memory_host` | RADV exposes it when the kernel has userptr (`radv_physical_device.c:867`) and imports through userptr. The patch intercepts imports inside the title's space (`patch:2198-2220`, `:2360-2367`) | Title memory never becomes userptr today |
| dma-buf | The patch exports non-paged pools as dma-buf to map them at title addresses (`patch:2026-2038`). A foreign dma-buf import is created cached in GTT (`dma_buf.c:463-485`). `udmabuf` turns a memfd range into a dma-buf if the memfd is shmem or hugetlbfs and sealed against shrinking (`udmabuf.c:269-284`), and pins its pages (`udmabuf.c:316`) | A memfd page can be both a normal CPU page and a GPU page, with no copy. Wine's own memfds are not sealable (`server/mapping.c:388-395`, no `MFD_ALLOW_SEALING`) |
| Sparse binding | RADV binds sparse ranges with one `GEM_VA` per range (`deps/mesa/src/amd/vulkan/winsys/amdgpu/radv_amdgpu_bo.c:259-285`, PRT flag `amdgpu_drm.h:888`), on the CPU in the submit thread, after a CPU wait for the bind's semaphores (`deps/mesa/src/amd/vulkan/radv_queue.c:1863-1878`) | The same primitive as the mover's address switch (`patch:1589-1616`) |
| `GEM_VA` | Unmaps sync to every submit of the address space (`vm.c:1596-1602`). In 7.3.5 the ioctl can return the page-table fence in a syncobj and take input fences (`amdgpu_drm.h:906-933`), which it waits for on the CPU (`gem.c:60-87`, `DESIGN:125`) | One ioctl per page and GPU place (3,683-3,912 calls each 10 s, `LOG`) |
| TTM migration (`GEM_OP SET_PLACEMENT`) | Validation moves the buffer in the next submit, with the shared reservation held; the move fence has `KERNEL` usage and every fault waits for it (`DESIGN` section 2-3) | Measured: 20-47 ms stalls of every thread (`ARCH:569-588`); replaced by frame swap |
| `VK_EXT_memory_priority` | RADV maps priority to the buffer-list priority (`deps/mesa/src/amd/vulkan/radv_device_memory.c:106-119`), used to order validation (`bo_list.c:109`). TTM's eviction priority is fixed at create (`object.c:700-703`) | No effect on always-valid frames, which are in no list |
| `VK_EXT_pageable_device_local_memory` | Not exposed by RADV (extension table, `radv_physical_device.c:861-895`); vkd3d would use it (`deps/vkd3d/libs/vkd3d/device.c:135`, `:7096`) | Nothing to gain: placement is RADV's patch's job here |
| `VK_EXT_memory_budget` | RADV computes it from the kernel's heap usage (`radv_physical_device.c:3318-3345`); the patch counts frames in its tally (`patch:388-398`, commit d08da1a) | Works; vkd3d sees title frames as used |
| HMM / SVM | Only through KFD. A graphics address space becomes a compute one only while it has no buffers (`vm.c:2699-2752`, `amdkfd_gpuvm.c:1579-1595`). GPU retry faults are off by default from GFX 10.1 on (`gmc.c:1000-1020`), so there is no migration on a GPU fault; with retry off an invalidation stops only KFD's queues (`kfd_svm.c:2074-2108`). CPU-fault migration from VRAM exists for SVM ranges (`kfd_migrate.c:951-1038`, `:1069-1076`) | RADV's graphics work is not a KFD queue: it would not be stopped. Not usable |
| User queues | amdgpu has them (`amdgpu_drv.c:1095-1104`); RADV 26.3.1 does not use them (no `userq` under `deps/mesa/src/amd/vulkan`) | Not available |
| userfaultfd write-protect, async | Allowed on any VMA that is not `VM_SPECIAL` (`userfaultfd.c:2173-2191`); a write is resolved in the kernel without a message. Wine uses it with `PAGEMAP_SCAN` for its write watches (`virtual.c:414-548`) | Works on anonymous and memfd memory; not on GEM mappings |
| userfaultfd read-write-protect, async | `UFFD_FEATURE_RWP`, `RWP_ASYNC`, `UFFDIO_RWPROTECT` are in 7.3.5's uapi (`userfaultfd.h:276-277`, `:293`); `PAGEMAP_SCAN` reports `PAGE_IS_ACCESSED` (`fs.h:474`) | An exact census of CPU reads and writes of RAM pages, without signals |
| Soft-dirty | `CONFIG_MEM_SOFT_DIRTY=y`; `PAGEMAP_SCAN` reports `PAGE_IS_SOFT_DIRTY` (`fs.h:472`) | No advantage over uffd-wp, and also skipped on `VM_PFNMAP` (`task_mmu.c:2735`) [inference for the advantage] |
| GPU write detection | No dirty bit is read back, and with retry faults off a write to a read-only GPU page is not recoverable (above) [inference: write dropped and reported] | Which pages the GPU writes can only come from VIctory's bindings |
| Huge pages | TTM's CPU fault inserts 4 KiB PFNs, 16 at a time (`ttm_bo_vm.c:267`, `:316`, `:336`). THP for shmem is `never` here. `udmabuf` accepts hugetlbfs memfds (`udmabuf.c:276`) | The title maps physical pages at 64 KiB, so 2 MiB CPU mappings cannot follow its views [inference]; GPU frames are 64 KiB aligned (`patch:1219`) |

## 6. Candidate large changes

### A. All title memory in CPU-visible VRAM, no moves

- **What**: every pool's frames in VRAM at create; no residency.
- **Replaces**: `um/residency.rs`, the patch's move path (`patch:1534-1899`), RAM frames.
- **Evidence it is feasible**: all of VRAM is CPU-visible (section 5). Capacity is not: title memory is about
  11.1 GB (section 2.1); at the end of `LOG` the card had 2,530 MB free with 3,387 MB of title memory on it, so
  everything else (host resources, desktop) took about 14.5 GB [arithmetic on `LOG`]. About 5 GB would not fit.
- **CPU side**: every CPU read of title memory becomes an uncached PCIe read. The 1,735 MB cached heaps and the
  563 MB of pool `15` the CPU touched would be read so. VKtory found its CPU-side DirectStorage decode, which reads
  back its own output, ran at 0.02 GB/s with the pool in VRAM and did not reach the menu in minutes
  (`memory-placement.md:152-162`). VIctory's DirectStorage decodes on the CPU too [inference: same title, same HLE
  design].
- **Expected effect**: would remove 26.9 s of moving a session and the 20-42 ms touch waits; would add CPU read
  stalls of unknown size; does not fit.
- **Fidelity**: unchanged.
- **Verdict: no as a whole.** Yes for memory the title asked write-combined or GPU-only and the CPU never reads: that
  is already done (pools `1w` and `5w`: 0 MB touched by the CPU, `LOG`).

### B. All title memory in RAM (GTT or userptr), the GPU reads over PCIe

- **What**: all frames in GTT; no VRAM title memory.
- **Replaces**: VRAM frames, the residency.
- **Evidence**: GTT is cached and snooped (section 5); 11.1 GB fits the 16.3 GB GTT limit with the host's own GTT
  use [inference].
- **Expected effect**: the card pays PCIe latency on every first load after a barrier: +0.33 to +0.56 µs a
  dependent load behind a barrier (`ARCH:287-288`), 0.85 ms a frame for the records alone (`ARCH:399`), and VKtory
  measured −5.6 to −6.5 ms of GPU time a present when the title's 2.2 GB write-combined heaps moved from GTT-WC to
  VRAM, repeated and interleaved (`local/research/VKtory/docs/learnings/prison30.md:13-16`, `:34-36`). Here the
  20 GB profile run, with the 710 MB pool left in RAM among four other changes, was about 2.5 ms slower
  (`ARCH:672-675`).
- **Textures against buffers**: title textures are host copies in VRAM (section 4, point 6), so sampling never reads
  title memory; only the copy that makes them reads it once per change. Buffers (vertex, index, constants, descriptor
  records, indirect arguments, shader-written data) are read in place by address, and they take the latency.
- **userptr variant**: every submit re-reads the pages (`cs.c:913-939`), and every `VirtualProtect`, write watch
  reset or `PAGEMAP_SCAN` with write-protect over such memory waits for all GPU work of the process inside the
  kernel (`hmm.c:64-87`, `gem.c:562`). VIctory's touch detection is made of exactly those calls (section 2.4).
- **Fidelity**: unchanged.
- **Verdict: no.** A GPU that is the limit cannot take more latency on the buffers it reads after every barrier.

### C. One CPU master in RAM, one GPU replica in VRAM, with dirty tracking instead of moves

- **What**: a page the card reads often and the CPU also uses keeps its CPU mapping on a RAM master at all times. A
  VRAM replica is shown at the page's GPU addresses. Pages the CPU wrote since the last upload are copied master to
  replica by a copy that RADV puts at the head of the next title submit. The CPU never loses its mapping, so it never
  waits for a move.
- **Replaces**: down moves at a CPU touch (`residency.rs:699-704`, `:895-913`), the probation watch
  (`residency.rs:664-675`, `um/lazy.rs:798-813`), CPU waits for page copies (`patch:2012-2024`), and settle for those
  pages.
- **What the lower layers must give**:
  1. A master the kernel can watch. GEM mappings cannot be watched (`userfaultfd.c:2181-2182`, `task_mmu.c:2735`).
     A memfd can: userfaultfd write-protect in async mode resolves the write in the kernel with no signal
     (`userfaultfd.c:2186-2191`), and `PAGEMAP_SCAN` with `PM_SCAN_WP_MATCHING` returns and re-arms the written
     4 KiB pages in one call (`fs.h:466-489`; Wine's use of it, `virtual.c:439-548`). This removes the Wine fault
     path for these pages (36,590 touches while watched or up and 28,633 watches in the session of `LOG`).
  2. A GPU view of the master for pages without a replica: `udmabuf` over the same memfd, imported into amdgpu as
     cached GTT (`udmabuf.c:269-316`, `dma_buf.c:463-485`). Such a buffer is not always-valid, so it goes in every
     submit's buffer list; at one import per pool or per 64 MiB window that is far below the 131,072-entry limit
     (`bo_list.c:39`). Its reservation is its own, so CPU faults on the memfd never touch amdgpu.
  3. In RADV: a "replica" operation (show a VRAM frame at the page's GPU addresses while the CPU stays on the master;
     today's swap moves both, `patch:1714-1728`) and a "sync" operation (CP DMA of dirty runs, in an IB prepended to
     the next title submit on the same ring, so it runs after earlier title work and before the submit's own,
     with no CPU wait; the copy packet code exists, `patch:1534-1583`; the submit hook exists, `patch:2526-2533`).
  4. Either RADV creates and seals the memfds itself, or the wineserver creates section memfds with
     `MFD_ALLOW_SEALING` and seals them against shrinking (`server/mapping.c:395`; this repository already patches
     the wineserver, `patches/wine.patch`).
- **What Wine and vkd3d allow or prevent**: Wine's views stay Wine's; RADV maps the memfd over them as it maps GEM
  frames today. Wine's sections are memfds already (`server/mapping.c:388-395`). vkd3d is not involved: it sees
  title memory as imported host memory (`memory.c:1226-1250`), and the patch decides what is behind it.
- **The correctness condition**: a replica is only right for a page the GPU does not write; a GPU write to the
  replica is never seen by the CPU master. The hardware gives no per-page write detection on this card (section 5),
  so the class must come from VIctory: the title's attributes and what it binds for writing (6.F). Pages the GPU
  writes keep one copy (master in GTT, read by the card over PCIe, as pool `7` and `15` pages are today).
- **Expected effect**: for pages in the class, no down move at a CPU touch (7,190 in the session, 3,740 in 132 s),
  no 20-42 ms touch wait, no `VirtualProtect` per watch, and most of the 11-27 s of moving gone. The card keeps reading
  hot pages from VRAM. The new cost is the dirty upload: VKtory measured about 3 MB of CPU writes a frame into the
  title's write-combined memory (`memory-placement.md:58-66`); at PCIe 4.0 rates that is about 0.1-0.2 ms of copy a
  frame [inference]. The volume for pool `15` is not known.
- **Fidelity**: the same picture as today if the class is right. A wrong class shows as stale GPU data (flicker). An
  audit mode is cheap: on a CPU touch of a replicated page, copy the replica back to scratch and compare with the
  master; a difference means the GPU wrote it.
- **Size and risk**: large. RADV 600-1,000 lines, the residency's plan rewritten, a wineserver change if Wine's
  memfds are used [inference]. Medium-high risk: ordering of the sync IB against every submit path, and the class.
- **One run to confirm**: the same route with the trace off. Expected beside `play-20261202-150300`: down moves at a
  CPU touch near 0; `longest_touch_wait_ms` under 1 ms in every window; seconds moving well under 11 in 132 s; a new
  per-frame figure of bytes uploaded; the fingerprint's read never over 17 ms; the mean frame at its draws within
  the run-to-run spread or better; the user sees no new flicker.
- **Verdict: yes, with 6.F deciding which pages.** It is the only option that removes the stall class instead of
  shortening it, and the one the other projects converged on (section 7).

### D. Migration in the kernel or the driver instead of user space

- **D1, TTM domains (`SET_PLACEMENT`)**: built and measured. Every always-valid buffer shares the root reservation,
  the move fence has `KERNEL` usage, and every CPU fault on any page waited for it: 132 waits of 27.7 ms median and
  the `mmap_lock` convoy (`ARCH:569-588`, `DESIGN` section 3). Taken out for frame swap. **No.**
- **D2, KFD SVM / HMM migration**: see section 5. It needs a compute address space converted while empty
  (`vm.c:2699-2752`), has no GPU-fault migration on this card by default (`gmc.c:1000-1020`), and on an invalidation
  stops only KFD queues (`kfd_svm.c:2074-2108`), not RADV's graphics submits. **No**: graphics work could use pages
  being migrated.
- **D3, new amdgpu interfaces for the user-space mover**. Two are small and match the kernel's direction
  (`GEM_VA` already has syncobj in and out, `amdgpu_drm.h:906-933`):
  1. A batched `GEM_VA`: many ranges, one page-table job. Today 3,683-3,912 calls and 253-316 ms of "pointing GPU
     addresses" each 10 s (`LOG`), and `GEM_VA` calls over 1 ms were 247 in two minutes (`ARCH:618`).
  2. An unmap that does not sync implicitly to every submit of the address space (`vm.c:1596-1602`) when the caller
     supplies the fence after which the old mapping is unused. This removes the drain each batch puts into the card's
     stream [inference: that drain is not measured] and lets a copy of a page the GPU only reads run on another ring
     at once.
  - **Expected effect**: residency thread time down by the address part (about a quarter of the driver's time,
    `LOG`); title-visible effect only through the drain [inference].
  - **Fidelity**: unchanged.
  - **Size and risk**: a kernel patch of a few hundred lines [inference]; this machine runs Bazzite's kernel, so a
    local kernel is a heavy dependency; proposable upstream (section 8).
  - **One run**: the wine trace (`local/perf/wine-trace.sh`) plus the driver line: `GEM_VA` calls a batch near one,
    the "pointing GPU addresses" time near zero.
  - **Verdict: worth proposing upstream, not first.**

### E. Sparse residency with rebinding in the driver

- RADV's sparse binding is `GEM_VA` per range on the CPU, after a CPU wait (`radv_queue.c:1863-1878`,
  `radv_amdgpu_bo.c:259-285`): the same ioctl and the same implicit sync of unmaps (`vm.c:1596-1602`) as the mover's
  address switch. The driver keeps no residency of its own. vkd3d's tiled resources over a heap opened from title
  memory are refused, and the call removes the device (`inplace.rs:30-31`).
- **Verdict: no.** Nothing it offers is not already used.

### F. Classify memory by use so most pages never move

- **What**: place each page by the console's own attributes at creation, and keep it there: memory the title asked
  write-combined or GPU-only → VRAM; memory it maps cached for the CPU → RAM; memory with both kinds of views and read
  often by the card → C's master plus replica if the GPU does not write it, else RAM.
- **Evidence the classes are real, in this title**: pools `1w` and `5w` (write-combined) were never touched by the CPU
  and are on the card; pool `15` (physical pages viewed through both a cached and a GPU-only space) is where the
  touches are (563 MB touched, 595 MB read by the card lately, `LOG`). VKtory measured per kind, in MB a frame:
  GPU-only 0x801 about 680 read by the GPU and 0 written by the CPU; write-combined 0x2404 291 (+406 through pool
  views) read, about 3 written, 0.06 read back; cached kinds about 2 read by the GPU (`memory-placement.md:56-66`).
- **What the lower layers must expose**: a frame kind per page at create (exists, `patch:1212-1239`); C's replica and
  sync operations; nothing from vkd3d. What VIctory must hand down: which views a physical page has (the HLE knows,
  `xmem.rs:570-596`) and which ranges the GPU may write.
- **Expected effect**: as C, limited to pool `15`'s shared pages, plus no plan or probation for pages whose class
  never changes.
- **Fidelity**: unchanged where the attributes hold. The title's contract can be broken by VIctory's own CPU stand-ins
  for console hardware (DirectStorage decode, texture fills): VKtory found its decoder reading back GPU-only memory
  (`memory-placement.md:152-170`). Those must write once and never read such pages.
- **Size and risk**: medium on its own (much of it is Rust); the RADV side is C's.
- **One run**: as C.
- **Verdict: yes, as C's rule.**

### G. A move that does not wait for the queue, for pages the GPU only reads (a first step toward C)

- **What**: for a page known GPU-read-only, a down move copies old to new on another ring (or by the CPU with
  streaming loads) without ordering after queued title work, maps the CPU views on the new frame at once, and switches
  the GPU addresses before the next title submit; the old frame is retired after the queue passes. Today's design
  forbids reads from the old frame because a later submit could write the new one (`ARCH:623`); that reason does not
  hold for a page the GPU never writes.
- **Replaces**: the CPU wait at `patch:2012-2024` for such pages.
- **Expected effect**: those touch waits from about one frame (20-42 ms) to the copy time, about 0.1 ms
  [inference]. The card's drain per batch stays (D3 removes it).
- **Fidelity**: as C.
- **Size and risk**: medium; needs the same class as C and teaches whether the class holds.
- **One run**: `longest_touch_wait_ms` under 1 ms where the class applies; touches that still wait counted apart.
- **Verdict: yes, as C's first step.**

### H. Pin RADV's pipeline cache key across driver-only rebuilds

- **What**: build Mesa with `-Dradv-build-id=<hex>` (`deps/mesa/meson.options:755-761`,
  `src/amd/vulkan/meson.build:271`), which replaces the build id that RADV hashes into its cache UUID
  (`radv_physical_device.c:316-345`). Bump it by hand whenever a change touches the compiler.
- **Replaces**: today's re-key on every rebuild: vkd3d checks the pipeline cache UUID (`deps/vkd3d/libs/vkd3d/cache.c:405-411`)
  and VIctory's own key includes the serialized library (`crates/victory-gpu/src/pipeline/known.rs:523-543`).
- **Expected effect**: about 10 minutes and 7-8 GB of cache saved per winsys-only RADV build (`AGENTS.md`, Build).
  Every change in this report is winsys-side.
- **Risk**: a stale cache if the compiler changed and the id was not bumped. `patches/mesa.patch` does change the
  compiler (`patch:243-274`, `:2683-2763`), so the id must change with those parts.
- **One run**: none needed; `./run.sh warm` after a winsys-only rebuild compiles nothing.
- **Verdict: yes.** Not a frame-rate change, but it makes the others cheap to iterate.

## 7. How other projects do it

- **Xenia** (Xbox 360, 512 MiB of unified memory): one device-local buffer mirrors all of the guest's physical memory
  (`src/xenia/gpu/shared_memory.h:29-30`), sparse where the driver allows
  (`src/xenia/gpu/vulkan/vulkan_shared_memory.cc:25-119`). The CPU's copy is the master. A GPU use requests its range
  and invalid pages are uploaded (`src/xenia/gpu/shared_memory.cc:339-360`); CPU writes invalidate pages through
  physical-memory access callbacks (`shared_memory.cc:309-312`, `:424-474`); ranges the GPU wrote are marked
  (`shared_memory.cc:249-264`, `:300-304`). That is design C for all memory.
- **shadPS4** (PS4, unified GDDR5 on an AMD APU): guest memory is host RAM; the GPU uses a device-local sparse arena
  over the 40-bit guest space with a GPU page table and a fault buffer
  (`src/video_core/buffer_cache/buffer_cache.h:50-55`, `buffer_cache.cpp:72-110`); dirty pages go through staging
  copies (`buffer_cache.cpp:224-250`); writes are tracked by userfaultfd write-protect in synchronous mode with a
  handler thread, or by signals (`src/video_core/page_manager.cpp:296-413`). Design C.
- **VIctory-Nvidia-Linux** (this title, NVIDIA): host copies of title buffers, refreshed from the 64 KiB pages the
  title wrote, with shader writes copied back after the submission
  (`local/research/VIctory-Nvidia-Linux/crates/victory-gpu/src/shadow.rs:1-11`). Design C with copy-back. It measured
  about 5 µs a protection change and 590 write faults a frame (`titlewrite.rs:8-13`).
- **VKtory** (this title, native Vulkan, RX 9070 XT): places title memory by the title's attributes
  (`local/research/VKtory/docs/learnings/memory-placement.md:235-301`), measured the gains of the write-combined
  heaps in VRAM (`prison30.md:13-16`), and plans a RAM master with a VRAM replica for pages both processors use
  (`memory-placement.md:255-263`). It also read in kernel source that userfaultfd and `PAGEMAP_SCAN` cannot see TTM
  mappings (`prior-art.md:171-177`), which agrees with section 5.
- **AnyPS5**: imports guest memfd memory in place through `udmabuf` and tracks writes with userfaultfd write-protect in
  async mode, by VKtory's reading (`prior-art.md:152-166`). Its source was not read here (GPL-2.0-only); a pointer
  only.
- Not reached: Ryujinx and the yuzu line (the Switch's unified memory), and any layer that runs unified-memory software
  on discrete PC cards in the Apple Silicon direction; their sources were not read.

None of these keeps the only copy of shared memory in VRAM behind CPU views, and none moves single pages back and
forth; the ones that run a GPU-heavy title keep a CPU master and give the GPU copies.

## 8. Upstream or local, and what a rebuild costs

| Change | Where | Upstream? | Cost at rebuild |
|---|---|---|---|
| The unified memory winsys (`VkMemoryAliasInfoRADV`, pools, frames, moves) | RADV | Local: a private sType (`patch:290`) and semantics only this runtime needs | A Mesa rebuild: about 10 minutes of pipelines and a 7-8 GB cache folder, unless H |
| C's replica and sync operations, G's ordering | RADV | Local (part of the above) | As above |
| H, `-Dradv-build-id` | `setup.sh` | Already upstream as a build option | Nothing after the first build with it |
| D3, batched `GEM_VA` and explicit-sync unmap | amdgpu | Proposable upstream (amd-gfx); fits the syncobj fields `GEM_VA` gained (`amdgpu_drm.h:920-932`) [inference on reception] | No pipeline cost; a custom kernel on this machine |
| Sealable wineserver memfds (`MFD_ALLOW_SEALING`, `F_SEAL_SHRINK`) | wineserver | Small enough to propose [inference]; local in `patches/wine.patch` meanwhile | No pipeline cost |
| `VK_EXT_pageable_device_local_memory` in RADV | RADV | Upstreamable, no gain here | A rebuild |
| Anything in vkd3d-proton | vkd3d | Nothing in this report needs it | A vkd3d rebuild re-keys too: its build id is checked (`cache.c:380-401`) |

## 9. Ranked shortlist

1. **C with F, G first**: CPU master plus VRAM replica for pages the GPU only reads, chosen by the title's attributes;
   start with G (no queue wait for such pages) to prove the class. Targets the 20-42 ms touch waits, the 3,740 down
   moves in 132 s and the 11-27 s of moving; the mean frame is expected to hold, not to gain much.
2. **H**: pin RADV's cache key for winsys-only rebuilds. Saves 10 minutes and 7-8 GB per iteration of 1.
3. **D3**: batched and explicit-sync `GEM_VA`, proposed upstream. Cuts the driver's address time (253-316 ms each
   10 s) and the per-batch drain.

## 10. Ruled out, and why

- **A, everything in VRAM**: about 5 GB too much for the card, and uncached CPU reads (section 6.A).
- **B, everything in RAM**: the card is the limit and pays PCIe latency after every barrier (section 6.B).
- **userptr in any form**: re-read pages in every submit, and a wait for all GPU work on every protection change
  (`cs.c:913-939`, `hmm.c:64-87`).
- **D1, TTM placement**: measured, 20-47 ms stalls of every thread (`ARCH:569-588`).
- **D2, KFD SVM**: graphics submits are not stopped on invalidation; no GPU-fault migration on RDNA 3 by default.
- **E, sparse residency**: the same `GEM_VA` the mover calls.
- **Memory priority and pageable memory**: no effect on always-valid frames; not exposed by RADV.
- **Huge pages for title memory**: TTM maps 4 KiB, and the title's 64 KiB views cannot use 2 MiB CPU pages.
- **Soft-dirty**: nothing over uffd write-protect, which Wine already uses.
- **Textures in title memory**: D3D12 allows only row-major single-level textures in such heaps (`inplace.rs:27-31`),
  and the console's tiling is not this card's [inference].
- **Already tried and taken out** (`docs/tried/watch-before-down.patch`): watching a touched page on the card before
  its down move. C differs: the CPU never loses its mapping, so there is no watch and no move.

## 11. Open questions that need a measurement

1. **Of the pages that bounce, how many does the GPU write?** C, F and G stand on it. One diagnostics run: at each CPU
   touch of a page on the card, before its down move, copy the VRAM frame to scratch and compare with what the
   console wrote last, or count pages whose bytes differ from the RAM copy kept at the move up.
2. **Are those CPU touches reads or writes, and how many bytes?** The exception record says which
   (`watch.rs:3019-3024`); count per pool and per kind. Writes only would let a page stay in VRAM with a WC CPU view
   (6.A for that class).
3. **What does one move batch cost the card?** The trace with `drm_sched` job events around the page-table job and the
   copy: the gap in the title's GPU work per batch.
4. **CPU read rate from this card's BAR on this CPU**, with plain loads and with streaming loads. VKtory's 0.02 GB/s is
   another machine.
5. **How much card reading of title memory still lands in RAM a frame**: pool `15` had 595 MB read lately and 423 MB
   on the card at the end of `LOG`. A per-pool census of heat against placement each frame.
6. **The dirty volume per frame of pool `15`'s shared pages**, which sets C's upload cost: userfaultfd's async
   write-protect census on a memfd copy, or the write watch on the RAM frames.
