# Moving a unified memory page without stalling the others

Goal: a page move of unified memory blocks access to that page only. Today it blocks CPU faults on every unified memory page, and through `mmap_lock` and Wine's `virtual_mutex`, most title threads (`docs/ARCHITECTURE-PERF.md`, "What the trace run found").

Constraint: stock kernel 7.3.5. Only the patched RADV (`patches/mesa.patch`) and our Rust layer change.

## Sources and notation

- Kernel: linux-stable tag `v7.3.5`, `https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/<path>?h=v7.3.5`. Short paths:
  - `gem.c`, `object.c`, `vm.c`, `vm_pt.c`, `vm_sdma.c`, `cs.c`, `ttm.c`, `sync.c`, `bo_list.c`, `vram_mgr.c` are `drivers/gpu/drm/amd/amdgpu/amdgpu_*.c`.
  - `ttm_bo.c`, `ttm_bo_vm.c`, `ttm_bo_util.c` are in `drivers/gpu/drm/ttm/`.
  - `memory.c`, `gup.c` are in `mm/`. `dma-resv.h` is `include/linux/dma-resv.h`.
- Mesa: `patches/mesa.patch` by patch line (`patch:NNN`).
- Rust: `crates/victory-gpu/src/...` by file and line.
- `[inference]` marks a point not read in source or not measured.

## 1. Summary

Recommended design: **frame swap**. A pool page stops being one fixed buffer that the kernel migrates. It becomes a slot that points at a *frame*: a 64 KiB always-valid buffer that never changes placement. A frame is either in VRAM or in GTT for its whole life. To move a page, RADV takes a free frame of the other kind, points the page's GPU addresses at it, copies the bytes with its own GPU job, and points the page's CPU addresses at it. The old frame goes back to a free list once the copy is done.

Why this helps:

- The kernel never migrates a unified memory buffer, so it never adds a move fence. A move fence has `DMA_RESV_USAGE_KERNEL` usage (`ttm_bo_util.c:718`). Every always-valid buffer shares the root page directory's reservation (`gem.c:470-476`, `vm.c:191-194`). So today one page's move fence is seen by every page's fault. With frame swap, our copy is a normal command submission. Its fence is `WRITE` usage (`cs.c:1368`). A fault only waits for `KERNEL` fences (`ttm_bo_vm.c:52`, `ttm_bo_vm.c:66-68`). So faults on other pages no longer wait for a move.
- Command submissions no longer validate moved buffers while they hold the shared reservation (`vm.c:630-638` walks an empty list). So the hold that faults wait for in `ttm_bo_vm_reserve` gets short [inference: to be measured].
- The kick and its 38 ms wait go away. Only the residency thread waits for its own copy. A title thread waits only if it touches the page being moved.

Rejected: buffers with their own reservation in every submit's buffer list (the kernel caps a list at 131,072 entries, and each submit would lock every page). Pre-populating CPU page tables (the kernel refuses to populate these mappings). Details in section 4.

## 2. How a page moves today

### Pool create (`radv_amdgpu_um_pool_create`, patch:1134-1202)

1. `mmap(PROT_NONE, MAP_PRIVATE|MAP_ANONYMOUS|MAP_NORESERVE)` reserves a CPU window of the pool's size (patch:1157).
2. Per 64 KiB page: `GEM_CREATE` with domains `GTT` or `GTT|VRAM` and flags `CPU_ACCESS_REQUIRED|EXPLICIT_SYNC|VM_ALWAYS_VALID` (patch:1164-1173). `GEM_MMAP` gives its mmap offset. `mmap(MAP_SHARED|MAP_FIXED)` maps it into the window (patch:1183-1190).
3. The handle and mmap offset go into `um_page_handles[]` and `um_page_maps[]`. `um_page_card[]` records the domain.

Pool pages are always-valid, so they are never in a buffer list (`um_list_bo` is only called for non-paged buffers, patch:1418-1438).

### Title views

- CPU: `radv_amdgpu_winsys_bo_alias_map` (patch:1324-1478) maps each 64 KiB page of a view with its own `mmap(MAP_SHARED|MAP_FIXED, drm fd, um_page_maps[page])` at the title address (`radv_amdgpu_um_cpu_map`, patch:1306-1321). Untouched lazy pages get no CPU mapping (`lazy::bind` passes protection 0, `um/lazy.rs:496`).
- GPU: the title's addresses are mirrored on the GPU in the arena and in host-pointer mirrors. `radv_amdgpu_um_bo_va` (patch:645-664) maps each page's handle there with `GEM_VA REPLACE`. In `keep` mode (always on, patch:408) only aliases shown on the card are mapped, through `um->shown` (`radv_amdgpu_um_show`, patch:875-913). Mirror and arena updates go through `radv_amdgpu_um_mirrors_update` (patch:774-805).
- Our own CPU code reads and writes pages through the pool window (`lazy::through`, `um/lazy.rs:254-260`; `safecopy::through`, `safecopy.rs:146-183`).

### A move

1. The residency thread (`um/residency.rs`, `tick`, 200 ms) picks runs of pages (`runs`, `um/residency.rs:372-384`).
2. For each page it retires the CPU views it can (`watch::retire` → `lazy::retire`, `um/lazy.rs:722-743`: `VirtualProtect(PAGE_NOACCESS)`, entry `KEPT`) and marks every view `ZAPPED` (`lazy::moves`, `um/lazy.rs:745-759`). A page whose view cannot be retired (guarded by write watches, `watch.rs:1660-1667`) moves anyway.
3. It takes the global `MOVING` write lock (`lazy::moving`, `um/lazy.rs:656-658`) for a chunk of 16 pages (`um/residency.rs:645-667`). `materialize` waits on that lock (`um/lazy.rs:684-687`).
4. `place(..., later = true)` (`um/residency.rs:279-297`) → `Um::place` (`um.rs:760-778`) → `vkMapMemory2` with `PLACE|HIDDEN` → `radv_amdgpu_um_pool_place` (patch:1278-1303): one `GEM_OP SET_PLACEMENT` per page under `um->lock`. No kick yet.
5. After all chunks, `kick()` (`um/residency.rs:271-277`) → `PLACE` with no pool → `radv_amdgpu_um_kick(ws, um, true)` (patch:1205-1275): a 64-dword NOP IB on a private context, then `ac_drm_cs_query_fence_status` with a 1 s timeout (patch:1269).

### What the kernel does with it

- `SET_PLACEMENT` locks the buffer's reservation, which is the root's. It rewrites the domains and, for always-valid buffers, calls `amdgpu_vm_bo_invalidate(robj, true)` (`gem.c:1084-1112`). That puts the buffer on the VM's `always_valid.evicted` list (`vm.c:2313-2323`, `vm.c:204-212`). No data moves.
- The next submit of the VM, the kick or the title's, locks the root reservation (`cs.c:941-964`) and validates every buffer on that list (`cs.c:994-995` → `vm.c:630-638` → `amdgpu_cs_bo_validate`, `cs.c:828-881` → `ttm_bo_validate`). The data moves inside the submit ioctl, with the root reservation held.
- `ttm_bo_handle_move_mem` zaps the buffer's CPU page table entries (`ttm_bo.c:133`).
- `amdgpu_move_blit` queues the copy (`ttm.c:396-450`). The copy job depends on every fence of the root reservation up to `BOOKKEEP` (`ttm.c:2503-2507`), that is on all GPU work of the process in flight.
- The move fence is added to the root reservation with `KERNEL` usage (`ttm_bo_util.c:718`).
- Every later submit syncs to it: fences with owner `UNDEFINED` (moves) are always synced (`sync.c:188-190`).

## 3. What a CPU fault on a GEM page waits for today

1. The fault cannot run under the per-VMA lock. `vmf_can_call_fault` returns `VM_FAULT_RETRY` when `vm_ops->map_pages` is missing (`memory.c:3935-3943`, called at `memory.c:6039`, `6061`, `6103`), and amdgpu's `vm_ops` has no `map_pages` (`gem.c:152-157`). The fault is retried under `mmap_lock` for read.
2. `amdgpu_gem_fault` → `ttm_bo_vm_reserve` (`gem.c:126`). It trylocks the buffer's reservation, here the root's (`ttm_bo_vm.c:128`). On contention, a first attempt drops `mmap_lock`, sleeps on the lock and retries (`ttm_bo_vm.c:134-144`). A retried fault waits with `mmap_lock` held (`ttm_bo_vm.c:147`). Holders of the root reservation: every submit for its whole parse, validation and fencing (`cs.c:941-964`, `cs.c:1353-1369`), `GEM_VA` (`gem.c:928-942`), `GEM_OP` (`gem.c:1056-1069`), always-valid `GEM_CREATE` (`gem.c:470-476`), `GEM_CLOSE` (`gem.c:327-338`), other faults.
3. `ttm_bo_vm_fault_reserved` → `ttm_bo_vm_fault_idle` (`ttm_bo_vm.c:204`). It returns at once if the reservation has no unsignalled `KERNEL` fence (`ttm_bo_vm.c:52`). Else it waits with no timeout (`ttm_bo_vm.c:60-84`). Waits for `KERNEL` usage return only `KERNEL` fences: the usage order is `KERNEL < WRITE < READ < BOOKKEEP` (`dma-resv.h:71-110`), and an iteration returns "fences with this usage or lower" (`dma-resv.h:197-198`).
4. Then it inserts up to 16 PFNs (`ttm_bo_vm.c:246-280`, `TTM_BO_VM_NUM_PREFAULT`), which is the whole 64 KiB page.

So with the shared root reservation, a CPU fault on page Q waits for:

- (i) the move fence of any page P (`FAULT-IDLE`, median 27.7 ms in the trace);
- (ii) any submit holding the root reservation, including one that is moving pages inside validation (`RESV-WAIT`, median 15.4 ms);
- and the residency thread itself waits (iii) for its kick (`KICK`, median 38.4 ms).

Faults happen on: the first touch after any `MAP_FIXED` of a GEM page (alias map, `make`), and any page whose entries the move zapped.

## 4. Designs evaluated

### A. Buffers with their own reservation, listed in every submit

Each page is created without `VM_ALWAYS_VALID`, so it has its own reservation. A fault on Q then waits only for Q's moves and Q's lock.

Why it fails:

- **Hard limit.** A buffer list holds at most `AMDGPU_BO_LIST_MAX_ENTRIES` = 128 × 1024 = 131,072 entries (`bo_list.c:39`, checked at `bo_list.c:169` for the `BO_HANDLES` chunk, `cs.c:164-181`). 9.3 GB of 64 KiB pages is about 152,000.
- **Cost per submit, linear in pages.** For each entry: a handle lookup and reference (`bo_list.c:82-116`), a sort (`bo_list.c:118-120`), a ww-mutex lock with fence slots (`cs.c:947-955`), a reservation scan to sync (`cs.c:1236-1248`), a `bo_va` update call (`cs.c:1181-1194`), and two fence adds (`cs.c:1353-1369`). At a few hundred ns an entry that is tens of ms per submit [inference: not measured], for every title submit.
- **(ii) gets worse, not better.** Every submit locks every page's reservation for its whole parse, so every fault still meets every submit.
- **Leaving pages out is unsafe.** A buffer that is not always-valid gets no fence from submits that do not list it (`cs.c:1353-1369` fences only locked objects). The kernel may then evict it while the GPU uses it. If another thread holds its lock during a submit, its GPU entries are cleared (`vm.c:1683-1689`), and the GPU faults.
- **No grouping.** `GEM_CREATE` can share only the root reservation (`gem.c:470-476`). There is no way to give a group of pages one shared, non-root reservation [inference: no other field in `drm_amdgpu_gem_create_in`, `include/uapi/drm/amdgpu_drm.h`].

| | (i) other pages' moves | (ii) submit holds | (iii) kick wait |
|---|---|---|---|
| A | removed | worse | still needed |

Risk: high. Size: large. Not viable.

### B. Copy-and-swap (frame swap)

Allocate the target-domain buffer, copy with our own GPU job, switch GPU and CPU addresses, free or recycle the old one.

What fences the kernel adds, and where:

- **Create in GTT.** No fence: the create-time clear only runs for a VRAM resource (`object.c:721-722`). The create locks the root reservation briefly (`gem.c:470-476`, `gem.c:497-504`).
- **Create in VRAM.** `GEM_CREATE` forces `VRAM_CLEARED` (`gem.c:455`). If the new resource is in VRAM, `amdgpu_bo_create` clears it and adds the clear fence to the buffer's reservation, which is the root's, with **`KERNEL` usage** (`object.c:721-736`). The clear job depends on all root fences up to `BOOKKEEP` (`amdgpu_ttm_clear_buffer` → `amdgpu_ttm_fill_mem` → `amdgpu_ttm_prepare_job`, `ttm.c:2603-2604`, `ttm.c:2503-2507`). **So creating a VRAM buffer mid-game brings back the global stall for about one frame.** The clear is skipped for blocks the VRAM manager already marks cleared (`ttm.c:2657-2660`). The allocator asks for cleared blocks (`vram_mgr.c:504-505`), and freed and moved-out VRAM with `WIPE_ON_RELEASE` (forced, `gem.c:180`) is marked cleared (`object.c:1376`, `ttm.c:430-441`). Whether a given create hits cleared blocks is [inference]. The plan therefore recycles VRAM frames and creates them rarely.
- **Free (`GEM_CLOSE`).** `amdgpu_gem_object_close` clears the freed mappings and adds that fence with `READ` usage (`gem.c:355-363`, `amdgpu_bo_fence` with `shared = true` → `object.c:1456-1457`). On release, TTM first gives the buffer a private reservation with copies of the shared fences (`ttm_bo.c:192-217`, called at `ttm_bo.c:259-261`). The VRAM wipe fence then goes to that private reservation (`object.c:1356-1377`). **Nothing `KERNEL` lands on the root.**
- **`GEM_VA` map, replace, unmap.** Page table updates add their fence to the root with `BOOKKEEP` usage (`vm_sdma.c:125-133`). The TLB fence too (`vm.c:1105-1110`). New page table buffers are not created with `VRAM_CLEARED` (`vm_pt.c:459-460`); they are cleared by the same update path (`vm_pt.c:361-430`).
- **Our copy submit.** Its fence goes to the root with `WRITE` usage (`cs.c:1368`).

So in steady state, with no VRAM creates and no evictions, the root reservation never gets a `KERNEL` fence, and `ttm_bo_vm_fault_idle` returns at its first check (`ttm_bo_vm.c:52`).

How GPU work using the old address stays safe:

- `GEM_VA REPLACE` removes the old mapping into `vm->freed` (`vm.c:1941-1975`, `vm.c:2124`). `amdgpu_gem_va_update_vm` then runs `amdgpu_vm_clear_freed` (`gem.c:790`). It syncs to all fences of submits of the same VM on the root (`vm.c:1596-1602`; `sync.c:216-220` keeps same-owner fences; submit jobs are owned by the VM, `cs.c:308`; `amdgpu_sync_resv` scans up to `READ`, `sync.c:252-253`, which covers submit fences, `cs.c:1362-1368`). So the address switches only after every earlier submit is done.
- The new mapping of an always-valid buffer updates `vm->last_update` (`vm.c:1370-1371`). Every later submit syncs to `vm->last_update` (`cs.c:1204`). Our copy submit is such a later submit. So the copy runs after earlier work and after the switch.
- Later **title** submits are not ordered after our copy by the kernel: a submit skips implicit sync to fences of its own VM (`sync.c:210-213`, `cs.c:1242-1244`). RADV must add the copy as an explicit dependency (`AMDGPU_CHUNK_ID_DEPENDENCIES`, resolved by context id in the same file, `cs.c:449-461`) to every title submit until the copy is done. Between the switch and the copy submit, RADV blocks title submits with `um->bo_lock` held for write (title submits hold it for read, patch:1864-1866).
- The old frame is reused only after the copy's fence signals. By then every earlier submit is done too.

How CPU access stays safe:

- Before the swap, every CPU view of the page must be inaccessible: retired (`KEPT`, `PAGE_NOACCESS`) or never mapped. The residency already retires (`um/residency.rs:628-643`). It must now skip a page whose views cannot all be retired.
- At the swap, RADV maps the new frame `PROT_NONE` at every CPU alias of the page and at the pool window. No CPU mapping of the old frame is left.
- The title's next touch faults into our handler (`watch.rs:1550-1553`) → `materialize` → `make` → alias map. RADV waits there for this page's copy, outside `um->lock`, then maps the frame read-write. Only that thread waits, and only for that page.
- Our own window users check a per-page `MOVING` bit and wait for that page only.

`GEM_VA` with an input fence cannot replace the explicit dependency: the kernel waits for input fences on the CPU inside the ioctl (`gem.c:68-83`).

| | (i) | (ii) | (iii) |
|---|---|---|---|
| B | removed in steady state (back for one frame when a VRAM frame is created on uncleared blocks, or on eviction) | holds get short: no buffer is on `always_valid.evicted`, so validation moves nothing [inference: measure] | removed for title threads; only the residency thread waits for its copy |

Risk: medium. GPU ordering and CPU coherence are now ours to get right. Size: RADV about 400-600 lines, Rust about 150-250 lines [inference].

### C1. Pre-populate CPU page tables so title threads never fault

- `MAP_POPULATE` skips `VM_IO|VM_PFNMAP` areas (`gup.c:1958`), and GEM mappings are both (`ttm_bo_mmap_obj`, `ttm_bo_vm.c:489-512` per `RESEARCH-WINE-MEMORY-KERNEL.md (in the history, commit 71955de)`).
- `MADV_POPULATE_READ/WRITE` fail on them (`check_vma_flags`, `gup.c:1211-1212`).
- Only a touch fills them: one touch fills the whole 64 KiB page (`ttm_bo_vm.c:246-280`). A helper thread could touch each page after each `MAP_FIXED`. The helper's fault then waits instead of the title's. It still holds `mmap_lock` on its retry (`ttm_bo_vm.c:147`), so the convoy can still form.
- Today every move zaps the page's entries again (`ttm_bo.c:133`).

| | (i) | (ii) | (iii) |
|---|---|---|---|
| C1 | moved to a helper, not removed | moved to a helper | no |

Risk: low. Size: small. Partial; useful only as an addition to B.

### C2. No page moves at all (`VICTORY_PAGES=0`, `um/residency.rs:705-708`)

Removes (i), the validation part of (ii), and (iii). Card pools still create VRAM buffers (create-time clears). The earlier runs showed no frame rate gain from moves (27.0 fps with moves, 28.8 without; `docs/ARCHITECTURE-PERF.md:587`). This is the control for the next run, not the fix the user chose.

### C3. Other ways to keep CPU faults off the shared reservation

- Map pages through an exported dma-buf instead of the GEM offset: same TTM fault handler [inference: amdgpu dma-buf mmap goes to the GEM object's `mmap`, `gem.c:371-390`]. No gain.
- Back CPU memory with anonymous memory and `userptr` buffers for GTT pages: `userptr` buffers cannot be always-valid and must be in the buffer list (`cs.c:917-939`), so this hits the limits of design A. No gain.

## 5. The recommended design: frame swap

### Model

- **Frame**: one 64 KiB `GEM_CREATE` buffer, flags `CPU_ACCESS_REQUIRED|EXPLICIT_SYNC|VM_ALWAYS_VALID` as today, domain fixed at create: `VRAM` or `GTT`. Never `SET_PLACEMENT`. It gets one private GPU address in a frame aperture (one `GEM_VA MAP` at create), used only by our copies.
- **Slot**: pool page `i`. `um_page_handles[i]`, `um_page_maps[i]` and `um_page_card[i]` now describe the slot's current frame. New per slot: `um_page_seq[i]`, the copy sequence number that must signal before the frame's bytes are valid.
- **Free lists**: VRAM frames freed by down moves are kept for up moves. GTT frames are closed when free, or a small list is kept [inference: GTT create is fence-free and cheap].
- **Retiring list**: old frames with the copy sequence after which they are free.

### One batch of moves (residency tick)

Rust, per page in the plan:

1. Take the page's lazy lock. Retire every CPU view (`watch::retire`). If one cannot be retired, skip the page. Set `MOVING` on the page's lazy entries. Set `ZAPPED` on its views (`lazy::moves`).

RADV, `PLACE` call (`radv_amdgpu_um_pool_place`):

2. Under `um->lock`: for each page whose domain differs, take a frame of the target domain from the free list, or create one (GTT: no fence; VRAM: see section 6). Remember (page, old frame).
3. Take `um->bo_lock` for write. No title submit can start.
4. For each page: set the slot to the new frame. For every GPU place the page is shown (arena, mirrors: the `um->shown` entries of this pool covering the page), redo `radv_amdgpu_um_mirrors_update`. That issues `GEM_VA REPLACE` with `AMDGPU_VM_DELAY_UPDATE`: the mapping change is recorded (`vm.c:1828-1829` puts the always-valid `bo_va` on `needs_update`) but the page table work is left to the next submit (`gem.c:999`).
5. Build one copy IB: per page, `PKT3_DMA_DATA` from the old frame's aperture address to the new one's (64 KiB), then a cache flush so CPU reads of GTT frames see the data [inference: confirm the fence's end-of-pipe flush is enough or add a `RELEASE_MEM` with L2 writeback]. Submit it on the kick context. That submit's VM handling runs `amdgpu_vm_clear_freed` (`cs.c:1149`, sync to all earlier submits, `vm.c:1596-1602`) and `amdgpu_vm_handle_moved` (`cs.c:1196`, `vm.c:1658-1664`) for all pages at once, then syncs to `vm->last_update` (`cs.c:1204`). Order on the GPU: earlier title work → address switch → copy.
6. Record the submit's sequence in `um->move_seq` and in `um_page_seq[i]`. Mark a move pending.
7. Map the new frame `PROT_NONE` at each CPU alias of the page (`um->aliases` with this pool, `cpu`) and at the pool window. Drop `um->bo_lock`, then `um->lock`.
8. Put the old frames on the retiring list with `move_seq`.

Title submits while a move is pending (`radv_amdgpu_cs_submit`, deps/mesa `radv_amdgpu_cs.c:1752`): add one `AMDGPU_CHUNK_ID_DEPENDENCIES` entry `{ctx = kick context, ip = GFX, ring = 0, handle = move_seq}`. Once the fence is known to be signalled, stop adding it.

RADV, settle call (today's `PLACE` with no pool, which is the kick):

9. Without any lock, wait for `move_seq` (`ac_drm_cs_query_fence_status`). Only the residency thread waits.
10. Under `um->lock`: `mprotect` the window pages of the moved slots read-write. Move retiring frames with a signalled sequence to the free list (VRAM) or close them (GTT). Clear the pending mark.

Rust:

11. Clear `MOVING` on the pages and wake waiters.

### The title's touch of a moving page

`materialize` → `make` → `show_as` → alias map with CPU access. RADV sees `um_page_seq[page]` not yet signalled. It drops `um->lock`, waits for that sequence, takes the lock again and maps the frame read-write. The fault on the new mapping then goes through `amdgpu_gem_fault`, finds no `KERNEL` fence on the root, and takes the root lock for microseconds.

### Why faults on other pages no longer wait for a move

- Sources of `KERNEL` fences on the root reservation in 7.3.5: TTM moves of always-valid buffers (`ttm_bo_util.c:718`, reached only from validation or eviction), and VRAM clears at create (`object.c:721-736`). Page table work is `BOOKKEEP` (`vm_sdma.c:131-132`, `vm.c:1108-1110`). Submits are `WRITE`/`READ` (`cs.c:1362-1368`). Close is `READ` (`gem.c:362`, `object.c:1456`). Release wipes go to a private reservation (`ttm_bo.c:192-217`, `object.c:1377`).
- Frame swap never calls `SET_PLACEMENT`, so validation has nothing to move (`vm.c:630-638`), and it creates VRAM frames only when the free list is empty.
- So `ttm_bo_vm_fault_idle` on page Q returns at `ttm_bo_vm.c:52` while page P moves.
- `ttm_bo_vm_reserve` on Q still trylocks the root (`ttm_bo_vm.c:128`). Its holders are now submits that validate nothing, our `GEM_VA` ioctls (microseconds each, with `DELAY_UPDATE` no page table job per ioctl), and other faults [inference: hold lengths to be measured].
- No title thread waits for the copy unless it touches P itself.

### What still waits, and for how long

- **The GPU.** Later title submits wait for earlier ones to finish, then the copy (`vm.c:1596-1602` and the added dependency). That is the same pipeline drain as today's moves (`ttm.c:2503-2507` plus `sync.c:188-190`). One drain per batch.
- **A VRAM frame create** on uncleared blocks puts a `KERNEL` fence on the root for about one frame (`object.c:721-736`).
- **Eviction** of an always-valid buffer under VRAM pressure is a TTM move with a `KERNEL` fence, as today. The card budget keeps 12 GiB for the host (`CARD_KEPT_FOR_HOST`, `um.rs:246`).
- **Pool creation** of card pools creates VRAM buffers, as today.

## 6. Implementation plan

### RADV (`patches/mesa.patch`)

1. `struct radv_amdgpu_winsys_bo` (patch:1781-1803): add `uint64_t *um_page_seq`. `struct radv_amdgpu_um` (patch:1930-1969): add the VRAM free list, the retiring list (frame handle, mmap offset, aperture address, domain, sequence), `move_seq`, `move_done_seq`, the frame aperture (`amdgpu_va_handle` and a bump/free allocator of 64 KiB addresses), and `free_card_bytes`.
2. New `radv_amdgpu_um_frame_create(ws, um, card, &frame)`: the `GEM_CREATE`/`GEM_MMAP` code from `radv_amdgpu_um_pool_create` (patch:1164-1190) with domain `VRAM` or `GTT` alone, plus one `GEM_VA MAP` at an aperture address. `radv_amdgpu_um_frame_take(ws, um, card)` takes from the free list first. `radv_amdgpu_um_frame_put` returns or closes (unmap aperture, `GEM_CLOSE`).
3. `radv_amdgpu_um_pool_create` (patch:1134-1202): use `frame_create` per page. Allocate `um_page_seq`.
4. `radv_amdgpu_bo_va_op` callers: let `radv_amdgpu_um_bo_va` (patch:645-664) and `radv_amdgpu_um_mirrors_update` (patch:774-805) take a "delay" flag that sets `AMDGPU_VM_DELAY_UPDATE`.
5. Rewrite `radv_amdgpu_um_pool_place` (patch:1278-1303) as the swap of section 5 steps 2-8. Remove `AMDGPU_GEM_OP_SET_PLACEMENT`.
6. Replace `radv_amdgpu_um_kick` (patch:1205-1275) by `radv_amdgpu_um_copy_submit` (builds the `PKT3_DMA_DATA` IB in the existing kick IB buffer, grown to fit a batch; packet layout as in `src/amd/vulkan/radv_cp_dma.c`) and `radv_amdgpu_um_settle` (steps 9-10). The `PLACE` branch of `radv_amdgpu_winsys_bo_alias_map` (patch:1374-1392) calls the swap; with no pool it calls `settle`.
7. `radv_amdgpu_um_cpu_map` (patch:1306-1321) and its caller (patch:1440): if a page's sequence is not done, drop `um->lock`, wait, retake and recheck.
8. `radv_amdgpu_cs_submit` (deps/mesa `radv_amdgpu_cs.c:1752`): add the dependency chunk while a move is pending. It runs under `um->bo_lock` read (patch:1864-1876). Lock order stays `um->lock` → `um->bo_lock`, as in the alias map, which calls `radv_amdgpu_um_list_bo` (write lock, patch:482-503) with `um->lock` held (patch:1405, 1432) [inference: no title path takes `um->lock` with `bo_lock` held; `radv_amdgpu_um_flush` runs before the submit takes it, patch:1883].
9. `USAGE` query (patch:1356-1370): report `card_bytes + free_card_bytes`, and moves instead of kicks.
10. Pool free (`radv_amdgpu_winsys_bo_alias_unmap` with `POOL`, patch:1490-1506, and `radv_amdgpu_um_pool_free`, patch:372-385): settle first, then close all frames of the pool.

### Rust

1. `um/lazy.rs`: add a `MOVING` bit to the table entry. Add `moving_begin(page)` and `moving_end(page)` (wake with `WakeByAddressAll` on the entry). Remove the global `MOVING` lock and `moving()` (`um/lazy.rs:23`, `656-662`). In `materialize` (`um/lazy.rs:664-720`), drop the wait on the global lock; RADV now waits per page. In `run`/`through` (`um/lazy.rs:254-260`, `294-340`), a `MOVING` page waits (`WaitOnAddress`) and retries.
2. `safecopy.rs:146-183`: hold the page's lazy lock while copying a `Through` piece, so `moving_begin` never runs under a copy in flight.
3. `um/residency.rs` `tick` (`um/residency.rs:600-676`): skip and count a page whose views do not all retire; call `moving_begin` for each page before `place`; remove the 16-page `MOVING` chunks (`HELD_PAGES`, `MOVING_HELD_LONGEST_US`); after the last `place`, call settle (the old `kick`, `um/residency.rs:271-277`), then `moving_end`. The immediate down move of a page the CPU touched (`um/residency.rs:656-664`) stays; RADV orders the second copy after the first (same context and ring) [inference: confirm FIFO per entity].
4. `um.rs`: `Um::place` (`um.rs:760-778`) keeps its call; add `Um::settle` with the same struct and no pool. Frame line: replace the `MOVING` lock times by per-page move waits.

### Order

1. RADV frames and aperture, with pool create using them. No behaviour change. Check one run.
2. RADV swap and settle, with title submits blocked for the whole move (hold `bo_lock` write until settle). Simple and safe; measures (i).
3. The explicit dependency in `radv_amdgpu_cs_submit`; release `bo_lock` right after the copy submit.
4. Per-page waits in RADV alias map and Rust; remove the global `MOVING` lock.
5. VRAM free list and batched VRAM frame creation.

## 7. What to measure in the next run

With `local/perf/wine-trace.bt`, the same scene, two minutes, moves on; then the same with `VICTORY_PAGES=0` as control.

- `FAULT-IDLE`: expect near zero. Any left must line up with a VRAM frame create or an eviction.
- `RESV-WAIT`: count and median should fall well below 435 and 15.4 ms. `SLOW-CS` (140, median 21.8 ms) should fall with it.
- `GEM-FAULT`: count about the same (first touches), median well below 17.6 ms.
- `MM-HOLD` by faults and `MM-WAIT`: should drop with the above. `VM-HOLD` and `FAULT-VM-WAIT` from Wine should no longer overlap moves.
- `KICK`: gone. Change the `radv_amdgpu_um_kick` probe (`wine-trace.bt:325`) to `radv_amdgpu_um_settle` and add one on `radv_amdgpu_um_pool_place`, both with durations, to line stalls up with moves.
- Add `kprobe:amdgpu_ttm_clear_buffer` (count, with duration of the caller `amdgpu_bo_create`) and keep `tracepoint:amdgpu:amdgpu_bo_move` (`wine-trace.bt:301`): bo moves should be near zero in steady state; clears show the VRAM-create cost.
- Frame line: `longest_first_touch_ms`, `longest_page_move_ms`, the per-page move wait, moves up and down, pages skipped because a view could not be retired.

## 8. Risks

- **GPU ordering.** A title submit that is not under `bo_lock` or misses the dependency could read the new frame before the copy, or write the old frame after it. Every submit path must go through `radv_amdgpu_cs_submit` [inference: check sparse binds and empty submits; empty submits touch no memory].
- **Same file for the dependency.** The kick context id must be valid in the file of every winsys sharing `um` (`cs.c:449-461` looks the context up in the submitting file) [inference: `um` is shared by device cookie, patch:387-421; confirm one fd].
- **Title `VirtualProtect` on a retired page during a move** turns the `PROT_NONE` mapping of the new frame read-write before the copy is done. Our memory hooks must call `materialize` or wait on `MOVING` first [inference: check `victory-hle/src/modules/xmem.rs`].
- **Pages that cannot be retired** (write-watched blocks) no longer move. Fewer moves; check the counter.
- **VRAM frame creation** can still add a `KERNEL` fence on the root for a frame. Batch it, and measure with the clear probe.
- **VRAM accounting.** Free VRAM frames hold VRAM. The budget must count them.
- **Cache coherence** of CP DMA writes into GTT frames before the CPU reads them [inference: verify the end-of-IB flush].
- **More GEM objects.** Up to the pool pages plus the free VRAM frames, plus one aperture mapping per frame (page table memory).
