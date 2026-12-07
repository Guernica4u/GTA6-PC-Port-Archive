# Pages shown to the card at once: why, who reads them, what could be cut

Read-only research, 2026-12-03. Nothing edited, built or run. Sources: `crates/victory-gpu/src/um/lazy.rs`, `um.rs`,
`um/residency.rs`, `memory.rs`, `records.rs`, `shadow.rs`, `draw.rs`, `host.rs`, `descriptor.rs`,
`crates/victory-shader/src/emit/intersect.rs`, `crates/victory-hle/src/modules/xmem/bind.rs`, the patched winsys
`deps/mesa/src/amd/vulkan/winsys/amdgpu/radv_amdgpu_bo.c`, `docs/ARCHITECTURE-PERF.md` section 15, and the logs
`local/run/play-20261203-202114.log` and `play-20261203-193128.log`.

Line numbers of `radv_amdgpu_bo.c` are of the file as it stood at 20:30:15 (it changed under me at that time: the
thread that writes ahead, `radv_amdgpu_um_ahead_thread`, is no longer in the working tree; function names are the
stable reference). Anything not read in source or taken from a log is marked `[inference]`.

## Answer up front

A new mapping is shown at once if and only if its **title address** has its bit in the `WANT` bitmap
(`lazy.rs:514`, `:523`); `WANT` is set by anything of ours that says "the card reads here by address", is never
cleared by an unmap, and goes only when the whole reservation is freed (`lazy.rs:463`). `SEEN` is the per-mapping
copy of that fact and dies with the mapping (`lazy.rs:619`). In play the set of wanted addresses is saturated: the
runtime revealed **0 pages in the last 132 s of `play-20261203-202114`** and 29 in `193128`, while it showed 2,956 to
3,077 pages a second at once. The set is far wider than what the card reads: a root view wants up to 1 GiB onward
(`lazy.rs:200-201`), a one-byte lookup of an in-place buffer wants to the buffer's end (`shadow.rs:1711-1715`), and a
descriptor wants its range once, at creation, for good (`records.rs:714`, `descriptor.rs:1121`). No counter says how
many of the pages shown at once are read before the title unmaps them; two indirect figures say "few": the title's CPU
touches at most 12 % of them (23,123 first touches against 188,472 shows in 61 s), and the pages the card was asked
to read lately in the pool they come from are at most about 19 % of the pages shown at any moment `[inference from
the residency line]`. Dropping `SEEN`/`WANT` at unmap as such is not safe: four readers announce a range once and
then read it for ever (bindless view records, typed host views, the directory, and the card's own ray-tracing node
test, which announces nothing at all). The order I would take: (1) counters for one session, (2) show a page at a
wanted address when it first gets content rather than when it is mapped, (3) narrow the widest sources of `WANT`,
(4) only then age `WANT` out.

## 1. What decides "shown at once" against "hidden"

The decision, in `lazy::bind` (`lazy.rs:490-584`):

- `lazy.rs:514`: `let kind = |k| (was[k] & (BOUND | REAL) == BOUND | REAL, wanted(first + k));` The second member is
  the only input to "shown": `wanted(page)` reads `WANT[page / 64]` (`lazy.rs:145-147`).
- `lazy.rs:523`: `protection = if touched { READ_WRITE } else { 0 } | if seen { 0 } else { HIDDEN }`, passed to
  `um::map` (`um.rs:1280`, the driver call at `um.rs:1296`).
- `lazy.rs:526`: counted as `SEEN_AT_ONCE` or `NOT_SEEN`, per page. `lazy.rs:565`: the new entry carries `SEEN` if
  wanted.
- Runs are cut where either member changes (`lazy.rs:519-521`), so pages that alternate wanted/not wanted become
  separate driver calls.

The other flags do not take part in the decision:

| Flag | Role | Where |
|---|---|---|
| `BOUND` | a line in the table exists | set `lazy.rs:564`, cleared `:619` |
| `REAL` | the CPU has the page at the title's address | `materialize` `lazy.rs:767-806` (set at `:803`); a re-bind over a `REAL` page maps with `READ_WRITE` (`:523`); the log says this never happens (`replacements=0`, `xmem/bind.rs:70-79`) |
| `KEPT` / `ZAPPED` | a view retired from the CPU / taken by a move | `retire` `lazy.rs:821-845`, `moving_begin` `:712-742`; `bind` only frees the placeholder (`:503-513`) |
| `HELD` | the page lies in a reservation | `lazy.rs:442-450` |
| `EAGER` | a region committed whole: never lazy; `bind` refuses (`lazy.rs:496-501`) and it is mapped by `um::alias` with `READ_WRITE`, never hidden (`um.rs:1272-1278`) | set `lazy.rs:476-488` |
| `SEEN` | this mapping is shown to the card | set at `bind` (`:565`) or by `reveal` (`:160`); read by `make` so that a first CPU touch keeps the page hidden or shown as it was (`:684`) and by the residency (`untouched_seen`, `:307-310`) |
| `WANT` bitmap | per title page: something asked for the card to read it | set only in `want` (`lazy.rs:184`); cleared only in `released` (`:463`) |
| `ONWARD` bitmap | memo: `want_onward` was already done from this page | `lazy.rs:196-202`; cleared `:464` |

`SEEN` is a property of the **mapping**: `unbind` stores `e & (HELD | EAGER | MOVING)` (`lazy.rs:619`).
`WANT` is a property of the **title address** and survives unmap and remap: `unbind` does not touch it; only
`released` clears it, and that runs when a reservation goes (`um::span_gone`, `um.rs:1446-1463`, called from
`xmem.rs:491`, `:1326`). So "shown at once" means "this address was once asked for, in this reservation's life".

CPU spans and mirrors do not enter the decision either. `um::want` and `want_visible` (`um.rs:344-354`,
`:1407-1429`) are a different bitmap (`WANTED`): which 2 GiB chunks get a mirror on the card; `cpu_spans` only
keep CPU-only reservations out of that. They gate the callers of `lazy::want` (`cpu_ask`, `covers`), not `bind`.

What the driver does with the flag (`radv_amdgpu_winsys_bo_alias_map`):

- `radv_amdgpu_bo.c:2350-2351`: `alias->card = !(um->keep && (prot & HIDDEN)) || radv_amdgpu_um_plain_covers(...)`.
- Hidden (`:2355-2358`): counted ("maps not shown"), nothing noted for the flush. Shown (`:2359`): the range is
  noted (`radv_amdgpu_um_dirty`, `:927`) and written at the next flush.
- The flush (`radv_amdgpu_um_flush`, `:1234`, called before a submit at `radv_amdgpu_cs.c:1296`) sorts and merges
  the noted ranges (`:1207-1231`), `radv_amdgpu_um_sync_range` (`:1112`) walks the aliases that exist **then** and
  calls `radv_amdgpu_um_show` (`:1053`) for those with `card`; `radv_amdgpu_um_bo_va` (`:763-783`) makes one
  `GEM_VA REPLACE` for each 64 KB page of a paged pool.
- `radv_amdgpu_um_plain_covers` (`:1148-1156`) is true only under a mirror on the list `um->mirrors`. A mirror that
  is a window of the arena never gets on that list (`:2535-2545` jumps past `list_addtail` at `:2556`). The log has
  36 mirrors at card addresses exactly 2 GiB apart (`gpu=0xffff80119d400000`, `...121d400000`, ...), i.e. arena
  windows, so in these runs `HIDDEN` is honoured everywhere (the driver's own count agrees: 14,000 to 18,000
  "maps not shown" in every 10 s of the drive).

## 2. How the runtime learns that the card will read an address, and what is not covered

The path: a caller says `lazy::want(at, len)` (`lazy.rs:172-190`). For each word, if all bits are set it does
nothing (`:181`); for each **newly** set bit it calls `reveal(page)` (`:185-188`): if the page is bound, not eager
and not seen, one driver call `Um::reveal` (`um.rs:997-999`, `REVEAL` → `radv_amdgpu_bo.c:2212-2218` →
`radv_amdgpu_um_reveal`, `:1158-1169`: `alias->card = true`, the range noted for the next flush), then `SEEN` and
`SEEN_LATER` (`lazy.rs:159-163`). A page that is not bound yet only keeps its `WANT` bit and is shown at its bind.

Callers (all at recording or at creation, before the list that reads is submitted):

| Caller | What it wants | How often |
|---|---|---|
| `um::gpu_at` (`um.rs:376`) from `draw.rs:1765`, `:1798` | a vertex or index buffer bound where it lies, exact size | each binding in a list |
| `draw.rs:2584` | a descriptor table read where it lies, exact length | each table of a draw |
| `draw.rs:2260` `want_onward` | a root view's address **to the end of its span, up to 1 GiB** (`lazy.rs:200-201`, `um::reach` `um.rs:1604-1620`) | once per first page (`ONWARD` memo) |
| `shadow::card_reads` (`shadow.rs:1707-1719`), from `find` (`:1704`) and `peek` (`:1730`) | an in-place title buffer: the asked length; **for an ask of length 0 or 1 the rest of the buffer, or onward for a window** | every lookup, 26 call sites, also lookups that are only ours (`host/place.rs:220-236`, `memory.rs:600`, `um/residency.rs:1568`) |
| `host.rs:5724`, `:5746`, `:5764` | a buffer used in place, pages the card writes, a placed write | once per list and range |
| `records::describe` (`records.rs:714`), from `descriptor.rs:1121` | a buffer view's whole range | **once, when the descriptor is written** |
| `records::row` (`records.rs:348`) | the same for a records row | once, when the row is made |
| `um::mirror_at` (`um.rs:388`) from `descriptor/host.rs:4201`, `:4259`, `records.rs:193`, `:975`, `memory/card.rs:74`, `probe.rs:102` | a typed host view's range; tables and copies of ours | once, at creation |
| `memory::put_in_place` (`memory.rs:505`) | all 64 pages of the 4 MiB cell around a page a shader reads through the directory | **once, when the directory entry is filled** (entries only ever fill, `memory.rs:16-18`) |
| `memory::put_whole` (`memory.rs:529`) | memory the title committed whole | once; these ranges are eager, so it does not act on lazy pages |

Readers of title memory by address and whether a `want` stands behind each read:

| Reader | Covered? |
|---|---|
| Vertex/index buffers in place, tables, in-place buffers, copies, indirect arguments (through `shadow::find`), card writes | yes, at each use |
| Buffers reached through a view record by a shader-computed index (bindless) | only by the one `want` at descriptor creation; nothing at use |
| Typed host views over the mirror | only at view creation |
| Shader loads and stores by raw address through the directory (`SLOT_MEMORY`) | only when the directory entry is first filled |
| **The card's own node test** (`bvh_hardware`, `intersect.rs:535-575`; on in these runs: log "the ray-tracing node test by the card's own instruction on=true") | **not covered at all.** With the instruction on, the shader makes no directory look and writes no fault note (`intersect.rs:186-188`: `read = None`); the instruction reads any node inside what `um::card_words` spans, which is every mirror (`um.rs:1099-1129`). Its pages are shown today only as a side effect: the dispatch's root views go through `want_onward` (1 GiB onward), its address constants through `memory::ready` → `put_in_place` (a 4 MiB cell), or the memory is eager. `memory::walks` only heats (`memory.rs:773`). Upstream met this and showed everything (`8aec563`, "non-hidden lazy mapping for hardware BVH64", PR 33, not an ancestor of `HEAD`): it removed `HIDDEN` from `bind` and `make`. This tree keeps `HIDDEN`. |

What the card gets from a hidden page today (read in the driver): no fault and no device loss.

- An address never shown reads zeros: the arena is mapped onto a 32 MiB read-only zero buffer when its chunk is
  made (`radv_amdgpu_um_arena_fill`, `:847-856`; `radv_amdgpu_um_zero_bo`, `:717-739`).
- An address shown before reads **the pool page last shown there**: an unmap changes nothing on the card
  (`:2419-2420`, "unmaps left as they were"), and a hidden remap notes nothing (`:2355-2358`). So a hidden remap
  leaves the card on the old frame, stale but mapped.
- A write by the card to a never-shown address goes to a read-only mapping `[inference: dropped or a GPU fault; the
  kernel side was not read]`.
- With `RADV_VUM_AUDIT=1` such ranges are cleared instead (`radv_amdgpu_um_blank`, `:1093-1110`); not set here.

Why the rule exists: no document records a bug that motivated it. `docs/` holds only "The pages are still shown to
the card (`lazy::want`), as the copy can go" (`ARCHITECTURE-PERF.md:1865`), and the residency's own comment that
"shown" is much wider than read: "`shown` takes in whole stretches from what the card reads by address to the end
of its span (`lazy::want_onward`, up to 1 GiB), far more than the card reads. Here they were 6,800 of 10,900 up
moves in two minutes" (`um/residency.rs:1636-1642`). `[inference: the address-sticky bit is there because of the
once-only announcers above; with them a per-mapping bit would lose reads.]`

## 3. If `SEEN` were dropped at unmap (every remap hidden, shown at first read)

In today's code that means clearing `WANT` (and `ONWARD`) in `unbind`, since `bind` reads only `WANT`.

What breaks:

1. **Once-only announcers never ask again.** A buffer view's record (`records.rs:714`), a typed host view
   (`descriptor/host.rs:4201`), a directory entry (`memory.rs:505`) and the `ONWARD` memo (`lazy.rs:196-198`) all
   outlive the mapping below them. After a remap the card would read the old frame or zeros through them, with no
   warning. Each would have to become a per-use announcer or a pin (a count of live readers per page).
2. **The node test announces nothing** (section 2). If any structure it walks lies in lazy memory that the title
   remaps while streaming, its nodes go stale or zero: rays miss or hit garbage `[inference: where the structures
   lie was not measured; the title opens `*_bvh4.rpf` packs while driving, and "0 dispatches that build" in the
   memory line says its structures come streamed, not built]`.
3. **A list recorded before the remap.** Record (`want` reveals mapping 1) → the title unmaps and maps a new page
   at the address → submit. Today the new page is shown at once and the flush before that submit writes it. With
   the bit dropped the remap is hidden and the card reads mapping 1's frame. The console's card would read the new
   page.

What it costs where it works:

- A reveal is one driver call for each page (`lazy.rs:185-188`, `reveal` takes one page) on the **recording**
  thread, and the call takes `um->lock` (`radv_amdgpu_bo.c:2215`). A flush holds that lock 28 to 71 ms at the
  longest in a 10 s line of the drive (`ARCHITECTURE-PERF.md`, section 15). Today there are no reveals in play, so
  this would be a new stall on the threads that record. It needs a batched reveal (the driver's
  `radv_amdgpu_um_reveal` already takes a range).
- The `GEM_VA` at the flush is the same as for a page shown at once. So a page that **is** read costs one driver
  call more than today; a page that is not read saves its `GEM_VA` (two askings of the kernel's pool).
- Ordering is sound for per-use announcers: `want` runs at recording, the reveal notes the range, and every submit
  flushes first (`radv_amdgpu_cs.c:1296`), so the list that needs the page finds it written. Lists already
  submitted never depend on a later reveal.
- Pages under a plain mirror (`radv_amdgpu_um_plain_covers`) are shown whatever is asked; none in these runs (all
  mirrors are arena windows). If the arena could not be made (`:882-888`), hiding would do nothing at all.
- The residency reads `SEEN` through `untouched_seen` only for the "seen, never touched" up moves, which are off
  unless `VICTORY_PAGES_SEEN=1` (`um/residency.rs:1636-1646`).

## 4. Is there a counter for "shown at once and read before the unmap"? Figures of the two logs

No. Nothing counts reads against the life of a mapping. `page reads:` lines: **0 in both logs**
(`VICTORY_PAGE_READS=1` was not set, `um/residency.rs:694-701`). `picked_textures` lines exist (46 and 44) but
hold no page figure. No line contains "heat".

`lazy pages:` lines, the last 61 s of each log (differences of the totals; the first 10 s are the walk's end):

| | `play-20261203-202114` (19:24:16.9 to 19:25:18.2) | `play-20261203-193128` (18:34:20.9 to 18:35:22.0) |
|---|---|---|
| Mappings | 284,991 (4,652/s) | 272,526 (4,461/s) |
| Shown at once | 188,472 (3,077/s, 66 %) | 180,562 (2,956/s, 66 %) |
| Not shown | 96,519 (1,576/s) | 91,964 (1,505/s) |
| Of those shown when first read | **0** | 29 |
| Unmappings | 287,392 (4,691/s) | 276,123 (4,520/s) |
| Pages first touched by the title | 23,123 (377/s) | 22,329 (366/s) |
| Written by us through pool windows | 5,711 MiB (93 MiB/s) | 5,397 MiB (88 MiB/s) |
| Mapped in the table; of them shown | 203,800 to 221,841; 49,670 to 61,883 (24 to 28 %) | 205,369 to 217,978; 49,929 to 59,442 |
| Mapped for the CPU | 18,252 to 19,727 | 18,258 to 20,123 |

In the drive's five 10 s intervals of `202114`: 4,453 to 5,977 mappings/s, 2,904 to 4,168 shown at once/s.
Since the start, `202114`: 475,320 at once, 470,425 not, 41,671 shown when first read, and that last figure stands
unchanged from 19:23:05 to the end (all reveals happened in loading).

The driver's line, last six 10 s lines: `202114`: 122,787 ranges written (2,046/s), 67 already there, 50,333
unmaps left as they were, 83,703 maps not shown, 0 shown when read. `193128`: 115,765, 119, 49,870, 79,096, 7.
(These count calls and ranges, not pages.)

The residency line, "read by the card lately" (pages some reader `heat`ed in the last 150 busy ticks, about 30 s):
pool 15 (6,236 MB, where the lazy pages are `[inference]`) 345 → 563 MB over the last minute of `202114`, 353 →
567 MB in `193128`; pool 7 115 to 122 MB. That is 7,400 to 11,000 pages against 50,000 to 62,000 mapped pages
shown: **13 to 19 %**. It undercounts what the card reads: root views, records and the directory do not heat, and
`heat` leaves out asks of 64 MiB and more (`um/residency.rs:724-727`) and caps others at 2 MiB (`um.rs:1822-1824`).

What the figures allow:

- The wanted set does not grow in play (0 and 29 reveals), so every address the runtime announced was already
  wanted: `WANT` is a wide, saturated superset, not a record of recent reads.
- At most 12 % of the pages shown at once are touched by the title's CPU at that address (23,123 / 188,472). The
  rest get their bytes some other way (our writes through pool windows, 88 to 93 MiB/s, about 1,450 pages' worth a
  second; pages that arrive already filled; the card) or never get any.
- 27 % of the mapped pages are shown, but 66 % of the mappings are: the remapping is concentrated on wanted
  addresses.

Where a counter must go so that one session answers the question (all in `lazy.rs` unless said):

1. `ASKED`: a bitmap like `WANT`, set by `want` for the exact range of **every** call, before the early `continue`
   at `:181` (not for the stretch `want_onward` adds beyond its first cell). Cleared for a page when `bind` shows
   it at once (`:526`).
2. In `unbind`, where `e & (BOUND | SEEN) == BOUND | SEEN` (`:604`): count the page as "asked while mapped",
   "touched by the CPU only" (`e & (REAL | KEPT)`), or "neither". Print the three in `line` (`:996-999`). "Neither"
   plus "CPU only" is the upper bound of what a show at first read would save; "neither" alone is what showing at
   first content would save.
3. A source tag for each wanted page (`[AtomicU8; PAGES]`, written at `:184` for the new bits; `want` takes a
   `who`, as `heat` takes a `Reader`): onward, in-place buffer lookup, record, typed view, directory, geometry,
   table, list write. `bind` counts `SEEN_AT_ONCE` by tag. This names the source to narrow.
4. The age of a shown mapping at its unmap in three bands (under one flush, about 15 ms; under 1 s; longer), from
   a stamp taken at `bind` (`[AtomicU32; PAGES]`).
5. In the driver: a `written` bit on an alias, set in `radv_amdgpu_um_sync_range` when `radv_amdgpu_um_show` runs
   for it; `radv_amdgpu_um_drop` counts aliases with `card` and without `written` (shown and gone before any
   flush), in pages. And pages, not ranges, for `counts[0]`.
6. For the node test: one session with `VICTORY_BVH_HARDWARE=0`. The walkers then go through the directory and note
   faults; "different pages faulted" in the `title memory by address:` line says whether rays reach lazy pages at
   all (with the instruction on that line reads 0 by construction).

## 5. Other avoidable shows

- **Remaps of the same pool page at the same address** ("already there", `radv_amdgpu_um_show`, `:1063-1066`): 67
  and 119 in the last minute against about 120,000 ranges written. Nothing to gain.
- **Shown and unmapped before any flush**: already free in kernel calls. The unmap drops the alias (`:2418`), and
  the flush writes only aliases that still exist (`radv_amdgpu_um_sync_range`, `:1115-1145`; nothing is cleared
  without the audit). Not counted anywhere (counter 5). `[inference: few; the trace's 1,800 to 5,600 `GEM_VA` a
  second on the drive is about the 3,320 pages shown at once plus 190 to 200 moved pages at 2.7 calls each.]` Note
  that writing ranges sooner (the thread that wrote ahead) gives this saving away.
- **Pages outside every arena window**: none for long. A mapping marks its 2 GiB chunk as wanted
  (`want_visible`, `um.rs:1407-1429`) and the chunk's window is made before the next send (`mirror_wanted`,
  `um.rs:435-452`); `radv_amdgpu_um_mirrors_update` (`:893-925`) writes only what lies inside windows.
- **Stale ranges pointed again at every move** `[inference for the size]`: since unmaps are left as they were, a
  range stays in `um->shown` after its mapping is gone, until something else is shown over it. When the pool page
  moves or loses its copy, `radv_amdgpu_um_reshow_pool` (`:1709-1740`) points **every** shown range of the page at
  the new frame, live or stale. Section 15 measured 2.7 to 3.2 `GEM_VA` for one page pointed, at 190 to 200 pages a
  second: some of the calls above one a page may be stale ranges. A count of ranges re-pointed that have no live
  alias would say.
- **A first CPU touch of a shown page** (`make`, `lazy.rs:684-686`) maps again and is noted again, but the flush
  finds the range already there: no kernel call.
- Hidden maps still take `um->lock` and `Um::state` (1,400 calls a second on the drive, 1.1 pages a call because
  runs are cut at wanted/not wanted): lock traffic, not `GEM_VA`.

## Candidate changes, ranked

Rates are for the drive (about 3,000 to 3,400 pages shown at once a second). No reduction below is measured.

| # | Change | Expected reduction of pages shown/s | Correctness risk | Measure first |
|---|---|---|---|---|
| 1 | Counters only (section 4, items 1 to 6) | none | none | — |
| 2 | **Show at first content, not at bind.** A bind at a wanted address is hidden; the page is shown by the driver call that already happens at its first CPU touch (`make`, drop `HIDDEN` when the address is wanted: no extra call), by a hook where we write it through a pool window (`safecopy.rs:147`, `lazy::wrote_through`), and by `want` as today. `WANT` stays sticky. | up to about 2,700/s (the 88 % never touched by the CPU), less what we write through windows (up to about 1,450 pages' worth/s) and what is asked for: `[inference]` somewhere between 1,000 and 2,500/s | a page that has its bytes without any of the three: a pool page mapped in already filled (moved by remapping, or a second view written elsewhere), or written by the card through an unannounced path. A once-only reader (bindless record, directory, node test) then reads stale bytes or zeros. Closable with a "holds bytes" bit per pool page, if the title's sections tell when a page is fresh. | counter 2 ("neither" share); how many binds bring a pool page that was written before under another address; counter 6 |
| 3 | **Narrow the widest sources of `WANT`**: `want_onward` (1 GiB from a root view) to the in-place buffer's extent or a few MiB; `shadow::card_reads` not from lookups that are ours alone (`peek` from the residency and `host/place.rs`); a length-1 ask not to the buffer's end | unknown until counter 3; all of it if onward is the main source, as the residency's comment suggests (6,800 of 10,900 "seen" moves) | a root buffer read past the window reads zeros or stale bytes; the node test loses the accidental cover onward gives it today | counter 3 (shows by source), counter 6 |
| 4 | **Age `WANT` out**: clear bits not asked for in N seconds, except pages pinned by live once-only readers (a count per page for records, typed views, directory entries; released when the descriptor is overwritten) | up to the "never asked" share of counter 2; `[inference]` 2,000 to 2,700/s if the heat figure (13 to 19 % read) holds | the pins must be complete; record → remap → submit inside N is safe, outside N it reads the old frame; reveals return to play and need a batched driver call so that recording threads do not wait on `um->lock` page by page | counters 2 and 4; reveal cost under a flush |
| 5 | **Drop `SEEN`/`WANT` at unmap** (the question as put) | the same ceiling as 4 | all of section 3: the four once-only readers, the node test, and a remap between record and submit; highest of the list | not before 4 is shown safe |
| 6 | Do not re-point stale shown ranges at a move (clear them once at the unmap of a page that later moves, or drop them from `um->shown` when their alias goes and nothing reads them) | not pages shown, but `GEM_VA` calls: up to 1.7 to 2.2 calls for each of 190 to 200 pages/s `[inference]` | a list in flight that still reads the old address through a stale range sees zeros instead of old bytes | count of re-pointed ranges without a live alias |

Checks to run after any of 2 to 5: the two card tests (`pages_move_between_ram_and_card_with_their_bytes`,
`pages_get_a_copy_on_the_card_and_lose_it`), a session with `RADV_VUM_AUDIT=1` (hidden ranges read as cleared, so a
missed reader shows at once instead of reading a stale frame), and the user's eyes on ray-traced shadows and
streamed geometry during the drive.
