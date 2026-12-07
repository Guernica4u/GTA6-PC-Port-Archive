# A copy on the card beside a page's own memory

Branch `um-replica`. The record of its runs is in `docs/ARCHITECTURE-PERF.md`, section 10.

## What was wrong

A page of title memory that the card reads often moved to the card whole: its bytes were copied up, its GPU
addresses pointed at the card's frame, and its frame in RAM was given back. At the CPU's next touch it moved back the
same way. On `main` (`play-20261202-194149`):

- a title thread that touched a page of a batch on the move waited for the card's queue, 20 to 42 ms at the longest
  in every 5 s;
- about 3,600 of 5,500 pages moved up came down again at a CPU touch, each a copy down;
- the residency thread spent 11 to 24 s of two minutes moving;
- our own reads of a page on the card ran at 27 MB/s plain, about 400 MB/s streamed.

The audit of 2026-12-02 found that the card changed none of 1,473 such pages. A page the card only reads does not
have to leave RAM.

## What is built

A page that goes up keeps its own frame in RAM and gets a second frame on the card with the same bytes (the copy).
The GPU addresses show the copy; the CPU's views and the pool window stay on the page's own frame and never change.

- Up: the driver takes a frame on the card, copies the page into it on its own queue, and points the GPU addresses at
  it. Title submissions after that wait for the copy, as for any move. The CPU waits for nothing: its frame is the
  one it always had.
- Down ("the copy is taken away"): the GPU addresses point at the page's own frame again. Nothing is copied and
  nothing is waited for. The frame on the card goes to the driver's free list; it is used again only by a copy that
  the queue orders after all work sent before.
- Whoever is about to write the page takes the copy away first, so the card never reads stale bytes:
  - the CPU's first touch (`residency::reaching`, from `lazy::materialize`, before the view opens);
  - a write of ours through the pool window (`residency::window_written`: DirectStorage, `safecopy`, the fill of
    zeros), with the page held;
  - a submission that may write the range on the card (`residency::card_writes`, from `Host::submit` with the ranges
    of `placed_sent`, before the lists are sent);
  - the driver itself, when a CPU mapping of the page is made by any other way (`radv_amdgpu_um_cpu_map`).
- A page the card may have written in the last 30 to 60 s (`WRITTEN`) gets no copy: it moves whole, as before. So do
  pages of pools that start on the card. `VICTORY_PAGE_COPIES=0` moves every page whole; so does the audit.

The driver's side is `VK_MEMORY_ALIAS_REPLICA_BIT_RADV` in `patches/mesa.patch` (`um_page_rep`, `um_frame_keep`,
`um_collapse`); ours is `Um::replicate_runs`, `Um::collapse_runs` and `copy_up`/`collapse` in
`crates/victory-gpu/src/um/residency.rs`.

## What it rests on

- Read in source: every in-place write of the card to title memory is declared before its submission
  (`Shadow::gpu_writes` to `defer_placed_write`, and the page writes of culling), and `placed_sent` returns them.
  [inference] that no other path lets the card write title memory in place. If one exists, the CPU reads old bytes
  of such a page after its copy is taken away: the sign would be wrong culling or stale buffers, with
  `VICTORY_PAGE_COPIES=0` as the control.
- Read in source: the CPU cannot write a page that has a copy without one of the four calls above. A view kept off
  the CPU opens only in `lazy::materialize`; a view made any other way goes through the driver's mapping call.
  [inference] that the title does not change the protection of a view we keep off by a path that misses
  `materialize`; the moves before rested on the same.
- Tested on the card (`um::tests::pages_get_a_copy_on_the_card_and_lose_it`): the card reads the copy (a write
  nobody declared is not seen by it), reads the page's own frame after the copy is taken away, a copy given again
  holds the new bytes, and the pool window is readable at RAM speed during the copies (16 MiB in 6 ms).
- Not tested offline: the residency's part (`copy_up`, `reaching`, `card_writes`). The first run is its test.

## Runs

Two for the item.

1. This stage: the CPU is still kept off a page that has a copy, and its first touch, read or write, takes the copy
   away. Shows whether touch waits go and whether anything turns stale.
2. Only if 1 holds and pages still bounce at a cost: a read by the CPU leaves the copy (only writes are kept off),
   and a write through the pool window is copied to the card instead of taking the copy away. Pool 15's bouncing
   pages are first read (2,252 of 3,095).
