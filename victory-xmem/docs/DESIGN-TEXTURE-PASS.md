# The passes over textures picked by index, off the threads that record the frame

Built on 2026-12-02 (`crates/victory-gpu/src/texture/pass.rs`); what was built and where it differs is in
`docs/ARCHITECTURE-PERF.md`, section 10. What the design rests on was read in source (`draw.rs` `heap_textures`,
`descriptor/host.rs` `TextureQueue`, `texture/ahead.rs`, `host.rs` `prelude`); what was not read is marked
`[inference]`.

## Why

The pass (`State::heap_textures`, `crates/victory-gpu/src/draw.rs`) brings the host copies of title textures up to
date for shaders that pick them by a computed index. It runs once a frame on a thread that records the frame, and the
card waits for what that thread records. So its time is held to an allowance (`INDEX_PASS_MS`, 5 ms for every 33 ms),
and what does not fit waits for later frames.

From `play-20261202-150300` (means of its last 26 frame lines):

| | |
|---|---|
| The pass | 5.0 ms a frame; 88 % of passes cut for time |
| Byte work in it (fingerprint, compare) | 1.4 ms |
| The rest: the queue's order, views, host copies, staging, slot bookkeeping, locks | 3.6 ms |
| Looks that found the texture as it was / changed | 41 / 0.24 a frame |
| Title textures, from the write to the screen | 1.48 s on average; half under 66 ms, a tenth over 8 s |
| The same before any bound on the pass (the control run of section 9 of the record) | 25 ms, at 36.3 ms a frame against 30.9 to 32.4 |

The machine has 16 hardware threads and the frame is limited by the card. The pass is CPU work that the frame does
not have to wait for.

## What the pass needs from its list

Read in `heap_textures`:

- It uses nothing of the title list's draw state: `self` appears once, for an associated function
  (`Self::card_accounting`). Its inputs are the list, the title's view heap and the host heap.
- The slot queue is behind a lock and already shared by passes on several threads: a slot is leased
  (`HostHeap::lease_texture`), handed out with the number of its write, and given back with what was done.
- The list is used for three things only:
  1. `readable(list, ..)`: the upload is deferred into the list (`HostList::defer_texture`); the bytes are read and
     detiled when the list is submitted, and copied in its prelude.
  2. `texture_slot_show_after(list, ..)` and `texture_slot_flip(list, ..)`: a closure deferred into the list notes the
     submission after which the slot shows the new texture.
  3. A diagnostics note.
- A prelude moves a texture to the copy state and "back to its real state if the list does not use it" (`host.rs`,
  `prelude`): a list that only uploads is a case the prelude already has.
- A pass before a bake (`PASS_BUDGET` with `bake`) must have run before the bake's draw: that one is tied to its
  list.

## The design

1. **A thread of its own, `texture pass`, with host lists of its own.** It runs `heap_textures` once for each frame
   that begins (woken by the frame count), with a list it took from a small pool of its own (two or three), and
   closes the list when the pass is done.
2. **Its list goes to the card with the next submission of the title, in the same `ExecuteCommandLists`, ahead of
   the title's lists.** No call of its own: on this stack every call ends in a full drain and a kernel job
   (`host.rs`, `one_execute`). The submitting thread takes the closed list, runs its deferred steps with the
   submission's (the texture reads and detiles, 0.14 ms a frame today), and puts its prelude and the list in front.
   When the flight has landed the list is reset and goes back to the pool. If the pool is empty the pass waits for a
   list: the card is behind, and uploads would only queue.
3. **The pass in the frame goes.** The two call sites that run it once a frame (`draw.rs`, at the first bind of a
   frame and in the heap pass) wake the thread instead. The pass before a bake stays where it is, in its list,
   within its own budget.
4. **The allowance goes for the thread's passes.** What bounds a pass is what bounds it today besides time: the
   bytes staged a frame (`staging_budget_per_frame`), the card's room, the staging the residency allows. A pass that
   is still running when the next frame begins is not started twice (`index_pass_frame`).
5. **Nothing else changes**: the queue's order, the looks and their spacing, which textures go to the copy queue
   ahead (`texture/ahead.rs`), what a slot shows until its upload has run.

What is deliberately not in it: a shader for the detile (0.14 ms a frame), fewer looks (they need to know who writes
texture memory; apart), a change to the looks' spacing.

## What can go wrong

| Risk | How it shows | What holds it |
|---|---|---|
| The pass and the recording threads take the same locks (the map of placed textures, a host slot's, a host copy's, the table of title textures: `LOCK_WAIT_LONGEST_US`, longest waits 4 to 38 ms in the last run) | recording threads wait; frame time up in the seconds with most uploads | the frame line's `longest_lock_wait_ms` beside the run before; if it shows, the pass yields between slots |
| A list that uploads into a texture a later list of the same submission samples | the new bytes a list early | as today: a pass in one list of a frame already changes what the frame's later lists sample |
| The thread's list taken by a submission while a slot it flips was written again | a slot shows a stale view | the write number handed out with the slot, as today (`lease_texture`, `texture_slot_done`) |
| Thread-local state the pass reads (`PASS_BUDGET`, `BAKING`, `PICKING`) | wrong budget | they are per thread and unset on the new thread, which is the case wanted |
| How a host list of ours joins a title submission | not read yet: `Host::execute` waits for its lists and settles everything in the air first, which this must not do [inference: a new entry beside `execute_late` is needed] | read `host.rs` submission code first; this is the first step of the build |

## Steps

1. Read the submission path (`execute_parts`, `run_deferred`, how preludes and joints are put in order) and write
   down how a list of ours rides with a title submission.
2. The thread, its lists, the hand-over to the submitting thread; the per-frame pass call sites wake it.
3. The allowance out of the thread's passes; the `picked_textures` line keeps its fields, with the pass's time now
   the thread's.
4. Offline: both test suites with the known failures only; `descriptor::host` and `ahead` tests cover slots and
   uploads.
5. One measured run.

## What the run should show

Beside `play-20261202-150300` (33.2 ms a frame at 9,354 draws; fit 32.3 / 33.5 / 34.7 ms at 8,000 / 9,000 / 10,000
draws in the run before it):

- `texture_late written_to_shown`: mean far below 1,483 ms, toward the control's 25 ms; the tenth over 8 s gone.
- `picked_textures`: `cut_for_time` near 0; the queue's "due" count without the backlog (21,791 due, most of them
  waiting for their memory, will stay; those not waiting should fall).
- Frame time at its draws: not above the run before. The control without a bound cost 4 to 5 ms a frame with the
  pass on a recording thread; off it that cost should not come back [inference].
- `longest_lock_wait_ms` not above the run before.
- Seen: fewer textures that arrive late or sharpen late. No new flicker.

If frame time goes up or lock waits do: the change comes out and is kept as `docs/tried/texture-pass-thread.patch`.
