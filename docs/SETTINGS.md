# Settings reference

[Back to README](../README.md)

"Unset" means no value is defined by default. The "Values" column lists menu
choices or the accepted range.

### Display and performance

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_PANEL` | `full` | full, compact, fps, off | Performance panel: everything, graph and summary line, frame rate only, or off. `F3` hides it; `Shift+F3` steps through modes |
| `VICTORY_LOG` | `info` | info, warn, error, off | Log level (stderr and run log). Also accepts a filter such as `victory_gpu=warn,info` |
| `VICTORY_PRESET` | unset | potato, low, medium, high, ultra | Preset base (see [Presets](../README.md#presets)) |
| `CONSOLE` | `series-x` | series-x, series-s | Console profile |
| `VICTORY_OUTPUT` | `2560x1440` | 1280x720, 1664x936, 1920x1080, 2560x1440, 3840x2160 | Output size. With FSR 4, 3840x2160 unless set. Series S: 1920x1080 unless set; larger sizes stop the title while it starts ([#66](https://github.com/lobomfz/VIctory-xmem/issues/66)) |
| `VICTORY_FULLSCREEN` | unset | 0, 1 | `1`: borderless fullscreen |
| `VICTORY_FULLSCREEN_RES` | unset | Same sizes as `VICTORY_OUTPUT` | Fullscreen size, if not the screen's |
| `VICTORY_PILLARBOX` | unset | 0, 1 | With `VICTORY_FULLSCREEN=1`, black bars on non-16:9 screens. Uses a little more VRAM |
| `VICTORY_FRAME_INTERVAL_MS` | unset | 0, 16.667, 20, 33.333, 50, 100 | Frame interval in ms: 16.667 is 60 fps, 33.333 is 30 fps, 0 is no wait. Unset follows the title |

### Upscaling and frame generation

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_FSR_4K` | unset | quality, balanced, performance | FSR 4 (or FSR 3.1 fallback on RDNA 2/3) to the output size. **Requires `CONSOLE=series-x` and `./setup.sh fsr4`** |
| `VICTORY_FSR_PROVIDER` | unset | 3.1 | Use the analytic FSR 3.1 upscaler even where the FSR 4.1 network is offered. On an RX 6700 XT (RDNA 2, no matrix units) it measured about +7% fps (25.2 vs 23.5 at 5120x1440 from a 1706x480 render), with a softer image |
| `VICTORY_FSR_HOST` | unset | 0, 1 | FSR 4 for the title's own upscaling at its own sizes, any profile (`CONSOLE=series-s`: 720p to 1080p). **Requires `./setup.sh fsr4`** |
| `VICTORY_FSR_AUTO_EXPOSURE` | unset | 0 | `0`: the host upscaler without its own exposure, which the title asks for. With FSR 4's INT8 build (RDNA 3) the shade otherwise comes out at about half its brightness. Only the title's own temporal upscaling (`VICTORY_FSR_4K`, `VICTORY_FSR_HOST`), not frame generation. Other values are ignored with a warning |
| `VICTORY_FSR_PRE_EXPOSURE` | unset | a number above 0 | The pre-exposure each upscaling tells the host in place of the title's 1; the picture keeps its level. With FSR 4 INT8, `0.25` and `VICTORY_FSR_AUTO_EXPOSURE=0` give the shade as without FSR (measured without frame generation; with it, some runs still come out dark). Only the title's own temporal upscaling. `0`, negative or non-numbers are ignored with a warning and the title's value is kept |
| `VICTORY_FIDELITYFX_FRAMEGEN` | unset | 0, 1, 4 | AMD frame generation (FSR 3.1) over FSR 4. An interface presented on its own plane stays sharp; otherwise it is interpolated with the scene. `4`: experimental ML frame generation (FSR FG 4.x from the driver), always direct, never the proxy; when the driver's generator is missing or refuses, it falls back to the built-in FSR 3.1 generator on the direct path (as `1` with `VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`, HUD `FG:DIRECT`); with ML, frames without a matching camera are shown real only (HUD `FG:ML-NOCAM`). **Requires RDNA 4, a Windows 11 prefix (run `./setup.sh win11` once) and an amdxc64.dll shim with MLFG support from GE-Proton 11, Proton-EM 10.0-33+ or proton-cachyos (`./setup.sh fsr4` picks it)** |
| `VICTORY_FIDELITYFX_FRAMEGEN_DIRECT` | unset | 0, 1 | With `VICTORY_FIDELITYFX_FRAMEGEN=1`: no AMD proxy swap chain; frames are generated and presented on VIctory's own queue. The real frame is shown about half a frame after the generated one |
| `VICTORY_UI_PLANE` | unset | 3840x2160 | Separate 4K HUD plane, including with host FSR |
| `VICTORY_PRESENT_TIMING` | unset | 0, 1 | Logs Present time, successful render presents, generated frames and display timestamps where available |
| `VICTORY_LATE_FENCE` | unset | 0, 1 | Submits behind in-flight cross-queue fences instead of draining on the CPU. Helps some 1% lows (empirical) |
| `VICTORY_BAKE_SOURCES_ONLY` | unset | 0, 1 | Prepare a decoration bake's named textures and skip the broad pre-bake queue pass only for a complete recognized binding layout with successful preparation. Experimental. Missing inputs or failed preparation retain the broad pass |

### Offline user

Set `VICTORY_GAMERTAG` in `run.conf` to change the local display name returned by the user API. The value accepts 1–15 printable ASCII bytes (quote it if it contains spaces); unset, empty or invalid values use `Player`. This does not change the local user ID or an Xbox account. Restart the game after changing it.

### Input and audio

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_KBM_PC` | unset | 0, 1 | PC-style keyboard and mouse (see [Controls](CONTROLS.md)) |
| `VICTORY_DUALSENSE` | unset | 0, 1 | DualSense on USB: light bar, adaptive triggers and haptics |
| `VICTORY_DUALSHOCK` | unset | 0, 1 | DualShock 4 on USB or Bluetooth: light bar colours only |
| `VICTORY_RUMBLE_GAIN` | `2` | 0.5 to 8 | Controller motor strength |
| `VICTORY_DUALSENSE_RUMBLE` | unset | 0, 1 | `0`: leaves the motors of either Sony controller alone. The name is historical; it applies to both |
| `VICTORY_HAPTICS_GAIN_DB` | `8` | 0, 4, 8, 12, 14 | DualSense haptics gain in dB |
| `MUTE` | unset | 0, 1 | `1`: no sound |

The audio coprocessor's convolutions (reverbs) are not computed. A convolution whose impulse response has at least 98% of its energy in its first ~64 ms (a speaker filter, such as the phone) passes its input through; room reverbs give silence, so rooms sound dry. The log line "audio DSP stream shape first activated" appears once for each response shape, with `passes` and `early_share` (that energy share).

### Ray tracing, memory and paging

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_BVH_BUILDER` | `1` | 0, 1 | Ray tracing; `0` turns it off |
| `VICTORY_BVH_HARDWARE` | unset | 0, 1 | Ray tracing with the card's own node test; `0` runs without it |
| `VICTORY_BVH_LOOKAHEAD` | `0` | 0, 1 | After serving shader faults, try to show up to four adjacent 4 MiB cells in existing in-place mirrors. Compare page faults, frame times and rendering against `0` |
| `VICTORY_UNIFORM_GUEST_LOADS` | `0` | 0, 1 | Opt in to uniform descriptor selection for scalar guest loads with a proven dispatch-uniform address |
| `VICTORY_AMBIENT_ALPHA` | `1` | 0, 0.5, 1, 2, 4 | Holds the light volume of indoor dust and particles to this multiple of the surrounding light. `0`: the title's own |
| `VICTORY_PAGES` | unset | 0, 1 | `0`: no title-memory paging; memory stays where it starts (RAM or card) |
| `VICTORY_PAGE_PASS_MS` | `400` | 200, 400, 800 | Paging interval in ms |
| `VICTORY_PAGE_MOVE_MB` | `32` | 16, 32, 64, 128 | Paging pass budget in MiB |
| `VICTORY_PAGE_ADAPTIVE` | unset | 0, 1 | Adjusts the paging budget using migration time and present intervals |
| `VICTORY_CLUSTER_GUEST_LOADS` | `0` | 0, 1 | Opt in to grouping up to eight consecutive global loads with a shared, available guard and a proven common directory page |
| `VICTORY_REUSE_GUEST_PAGES` | `0` | 0, 1 | Opt in to reusing immutable guest page-directory lookups across provably in-page offsets. Fault reporting and payload accesses keep their original ordering. |
| `VICTORY_POOL_MOVE` | unset | 0, 1 | Drains occupied texture blocks under VRAM pressure |
| `VICTORY_HEAP_SPAN_INDEX` | `0` | 0, 1 | Maintain buffer-copy bounds as descriptor slots change. Compare against the default full fold on the same streaming route |
| `VICTORY_CARD_PULL` | unset | 0, 1 | How title memory on the card is read (details below) |
| `VICTORY_CARD_PULL_BATCH` | `1` | 0, 1 | Groups GPU readback of title memory up to 16 MiB when one mirror covers the whole group. `0` uses the original 4 MiB copy size |
| `VICTORY_PAGES_SEEN` | unset | 0, 1 | Also moves pages that were shown but never read hot to the GPU. Off by default because they filled VRAM at 8 MB/s (empirical) |
| `VICTORY_GPU_GUARD` | unset | 0, 1 | Stop a play run before the card driver's GTT limit on 16 GB APUs, instead of letting the kernel freeze the desktop when it is reached. Off by default; `VICTORY_STEAMDECK=1` is its Steam Deck name |
| `VICTORY_GPU_GUARD_PERCENT` | `85` | 80, 85, 90 | GTT percentage at which `VICTORY_GPU_GUARD` stops the run |
| `VICTORY_RAM_GUARD_STALL` | `40` | 0, 20, 30, 40, 50 | With the guard on: RAM-pressure `full` percentage over 10 s that stops the run; 0 turns this off |
| `KEEP_FREE` | `8192` | 2048, 4096, 8192, 12288 | MiB of RAM left to the system. 2048 by default on hosts with 18 GiB or less |
| `VICTORY_TILE_HEAP_MB` | unset | 3977, 4500, 5000, 5500 | Series X streaming heap in MiB (the title's own is 6236). 3977 is Series S's size: much less pinned RAM, for PCs with 16 GB. Series X may stream more and count on the larger heap, so it can show late or blurry textures or other issues. See [16 GB of RAM](../README.md#16-gb-of-ram) |

`VICTORY_CARD_PULL`:

- `0`: the CPU reads GPU memory.
- `1`: the GPU copies it.
- Unset: copies are used only where the CPU reads under 1000 MB/s. The runtime
  also disables copies after 64 MiB if they run below 1.25x CPU speed.
- The log line `unified memory: the CPU reads` reports the CPU speed.

### Detail and scene

These are all optional. Where the default is unset, the title's own setting is
kept.

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_LOD_SCALE` | `1.0` | 0.05 to 1.0 | Model detail distance. Lower: fewer draws, more pop-in. Empirical examples: 1.0 is 1,000 m, 0.1 is 145 m |
| `VICTORY_SMALL_CULL` | `1.0` | 0.25 to 128 (menu: 1.0 to 16.0) | Small-object cull threshold. Higher removes small objects sooner |
| `VICTORY_VEHICLE_LOD_BIAS` | `0.0` | -2 to 4 (menu: -1.0 to 4.0) | Higher simplifies distant vehicles sooner |
| `VICTORY_LOW_SHADOWS` | unset | 512, 768, 1024, 1280, 1536, 2048 | Shadow map resolution |
| `VICTORY_SHADOW_CASCADES` | unset | 1, 2, 3 | Active shadow cascades |
| `VICTORY_SHADOW_DIST` | unset | low | Shorter extended and four-cascade shadow distances |
| `VICTORY_GRASS_SHADOWS` | unset | 0 | Grass shadows off |
| `VICTORY_SHADOW_EXTRAS` | unset | 0 | Alpha-tinted and particle shadows off |
| `VICTORY_LOW_VOLUMETRIC` | unset | 1 | Forces the 128px, 7-mip volumetric/reflection map |
| `VICTORY_VOLUMETRIC_QUALITY` | unset | 0 to 3 | Volumetric raymarch and lighting quality |
| `VICTORY_TREE_QUALITY` | unset | 0 to 3 | Tree LOD quality |
| `VICTORY_TREE_TESS` | unset | 0 | Tree tessellation off |
| `VICTORY_FOLIAGE_TIER` | unset | 0 | Low foliage distance tier |
| `VICTORY_TESS_LOW` | unset | 1 | Low tessellation and deep-surface quality |
| `VICTORY_ITER_TIER` | unset | 0 | Low subsystem iteration count tier |
| `VICTORY_WORLD_DIST_SCALE` | unset | 0.05 to 1.0 | Scales the squared world LOD0/LOD1/LOD2 distances |

### Startup and cache

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_SKIP_BINK` | unset | 1, all | `1`: skips one-time movies. `all`: also skips looping menu backgrounds, which stay dark |
| `VICTORY_SKIP_INTRO` | unset | 0, 1 | Skips only the intro movie |
| `VICTORY_WARM` | unset | 0, 1 | `0`: no pipeline preparation before start |
| `VICTORY_WARM_JOBS` | unset | 1 to 64 | Pipeline preparation processes. Unset: half the logical processors, at least 1 and at most 16, limited by memory |
| `VICTORY_WARM_SYNC` | unset | 0, 1 | `1`: syncs each prepared pipeline file to disk (slower) |

A preparation worker can use two CPU threads. Too many processes can stall
preparation on some systems; if workers stop making progress, lower
`VICTORY_WARM_JOBS` (for example, to 10). An explicit value overrides the CPU
and memory limits of the default. For standalone `victory warm`, `--jobs`
takes precedence over `VICTORY_WARM_JOBS`.

### Textures and glass

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_PLACED_COPIED` | unset | 0, 1 | Shares GPU-written mips with compatible placed views, including views made after a copy |
| `VICTORY_KEEP_GPU_WRITTEN` | unset | 0, 1 | Keeps GPU-written mips through deferred uploads. `VICTORY_PLACED_COPIED=1` enables it unless this is set to `0` |
| `VICTORY_GLASS_DITHER_OFF` | unset | 0, 1 | Stops blinking stripes on house window glass |
| `VICTORY_GLASS_DIRT_OPACITY` | unset | 0.2 to 0.6 | Removes grey vertical drips on house window glass; 0.4 keeps average brightness |
| `VICTORY_QUAD_GUARD` | unset | 1, 2 | Gives 0 for a pixel quad read from a neighbour that did not run the block, against noise; 2 also covers pixel swizzle quad reads |
| `VICTORY_KILL_CONTINUE` | unset | 0, 1 | Keeps killed pixels in their quad, for blinking frosted-glass lines |

### Experimental speed switches

Listed in the menu under Performance.

| Setting | Effect |
|---|---|
| `VICTORY_RECORD_PLACES=1` | Shaders find a texture's view at the places its record in the title's heap carries instead of hashing its key every wave (`2`: typed buffers too). Off by default; changes the translations, so shaders are prepared again once (`./run.sh shaders` and a warm) |
| `VICTORY_RECORD_RANGES=1` | Shaders read a buffer they read as raw bytes (constant buffers among them) by its record in the title's heap alone: a constant buffer by the address and size its record names, any other buffer by the range the host writes into its record, instead of looking it up in the host's table (one load less in the chain before the data, some 15 scalar instructions less per buffer). Typed buffers then hash their places at any `VICTORY_RECORD_PLACES` level. Off by default; changes the translations, so shaders are prepared again once |
| `VICTORY_PARTS_ONE_CALL=1` | A submission's joined parts go to the queue in one `ExecuteCommandLists` call, with a global barrier between each two parts, instead of one call each (fewer kernel submissions a frame). Needs enhanced barriers. Off by default; the per-second "calls to the queue per frame by submissions sent ahead" line counts them |
| `VICTORY_KEEP_HOST_BUFFERS=1` | Host lists' and preludes' command allocators are kept instead of made anew every 60 s, and idle host lists are not let go for age, while the card's memory is within its budget: the driver's command memory (command and upload blocks, in the card's memory) stays at the largest a list recorded instead of being freed and grown back block by block, each free an unmap whose page-table update waits for all queued work. Off by default; the per-second "host command allocators a second" line counts what is made and let go |
| `VICTORY_SWEEP_SETTLE=1` | With submissions sent ahead, the once-a-second sweep (idle shadow windows, staging buffers, host copies, pool blocks) waits for the card to drain every 1.5 s, as before. Off by default: the sweep runs behind flights, as all it frees is retired or held by no list |
| `VICTORY_LONG_FRAMES=<n>` | How many frames of 50 ms or more get a "long frame" line (50,000 by default; was 5,000) |

### Hardware ray tracing (experimental)

Off by default, and nothing of it runs without `VICTORY_HW_RT=1`: the other
switches here do nothing alone. "Default" is what applies under
`VICTORY_HW_RT=1` when the switch is not set; some are on by default there.

| Setting | Default | Values | Effect |
|---|---|---|---|
| `VICTORY_HW_RT` | unset | 0, 1 | `1`: hardware ray tracing. The translator lifts the traversal loops of the title's ray-tracing programs (its walks of its own structures) to DXR 1.1 ray queries, and the host builds a DXR structure for each structure the title's builder is asked for and binds them to the lifted programs. Needs a card and driver with DXR 1.1 (said in the log, and an error there if not) and ray tracing on (`VICTORY_BVH_BUILDER=1`, the default: the title's builder keeps running). Uses more of the card's memory, growing over a session. Checked by the `hardware RT losses` log line, where every count should be 0; not yet compared hit for hit with the software walk (see [RT parity](RT-PARITY.md)). Changes the translations, so shaders are prepared again once (`./run.sh shaders VICTORY_HW_RT=1` and a warm). `victory translate` with it prints how many programs and loops were lifted and why the others were not |
| `VICTORY_HW_RT_LIFT` | `1` | 0, 1 | Diagnostic. `0`: the traversal loops are found and counted but none is lifted, and every program keeps its software walk; the host structures are built as usual. Changes the translations when `0` |
| `VICTORY_HW_RT_REFIT` | `1` | 0, 1 | `0`: a bottom-level structure the title asks to update is built again each time instead of refitted on the host (DXR `PERFORM_UPDATE`, used when its geometry's layout is the same) |
| `VICTORY_HW_RT_ARENA` | `1` | 0, 1 | `0`: every host bottom-level structure gets a buffer of its own, as before. By default they are cut from shared 64 MiB blocks, in one set of blocks for the short-lived (built in full, then compacted or replaced) and one for those that stay, so far fewer buffers are made and emptied blocks go back to the card |
| `VICTORY_HW_RT_DEMOTE` | unset | 0, 1 | `1`: an updatable bottom-level structure the title has stopped updating is built again without `ALLOW_UPDATE` and compacted, from a kept copy of what its last build was given; it becomes updatable again when the title updates it twice within a second. Updatable structures do not shrink when compacted, so the idle ones hold most of the structure memory (one nine-minute drive on an RX 9070 XT: 448 put to sleep, 1,695 MB to 455 MB). With it, spare build memory nobody takes for 10 s is also let go. The `hardware RT updatable structures the title stopped updating` log line counts what was built again, compacted and made updatable again |
| `VICTORY_HW_RT_PACK` | unset | 0, 1 | `1`: the sparsest blocks of long-lived structures are marked, what still lies in them is moved into fuller blocks a little at each submission, and the emptied blocks are given back to the card; updatable structures, which are never moved, are then cut from blocks of their own. Has nothing to work on with `VICTORY_HW_RT_ARENA=0` (no blocks). It returns space that is free and does not stop structure memory from growing. In its one measured play (36 minutes, RX 9070 XT) 17 blocks, 1,088 MB, went back; that play ended in a device loss whose cause is not known, 17 minutes after the last move. The `hardware RT sparse blocks of long-lived structures emptied` log line counts the blocks, the moves and what could not be moved |
| `VICTORY_HW_RT_REUSE` | unset | 0, 1 | `1`: the title bounds its structures' memory by writing new ones over old ones with no call, so nothing tells the host when one is gone and its host structure stays for good. With the switch, the header the title's builder leaves at each structure it writes is copied back from the card, and the host structures of the ones whose bytes a later write covers are dropped. Without it structure memory grows for as long as the play lasts. In its one measured play (11 minutes, RX 9070 XT, before this stack was split) structure memory stayed at 483 to 695 MB where it had grown to 2,548 MB, with no structure dropped that was asked for after. Not tried with `VICTORY_HW_RT_LEAN_BUILDER=1`, where the builds the builder skips get no header of their own. The `hardware RT title bytes written again` log line counts what was dropped and its checks, which must be 0 |
| `VICTORY_HW_RT_NAMED` | unset | 0, 1 | Diagnostic. `1`: counts, for the structures kept, which the title has written over and when a top-level structure last named each (the `hardware RT dead on the console` and `hardware RT structures kept` log lines). Nothing is built, dropped or sent otherwise |
| `VICTORY_HW_RT_NAMED_DUMP` | unset | 0, 1 | Diagnostic, with `VICTORY_HW_RT_NAMED=1`: the structures kept, by address, written to the log once a minute. Long |
| `VICTORY_HW_RT_LEAN_BUILDER` | unset | 0, 1 | `1`: the title's own structure builder runs on the card only for the builds whose compacted size the title reads back, and for copies of those; its other builds, updates, top-level builds, rehydrates and copies are skipped, since the lifted programs trace the host's structures. Ignored, with an error in the log, without `VICTORY_HW_RT=1`. A program that was not lifted then walks structures nobody made (a wrong picture): the `lean builder:` log line counts such dispatches and the requests it could not keep, and both should be 0; if not, run without the switch |
| `VICTORY_HW_RT_WHY` | unset | 1, 2, 3 | Diagnostic, for `victory translate`. Any value but `0` prints to stderr each traversal loop lifted or left on the software walk and why, and where a lifted loop could not be emitted. `2` adds the values that leave a loop, the proofs tried for them and the structure loads not handled; `3` adds the lane-mask joins filled in after a lift |

### Runtime-only settings

These are not in `run.conf.default`, apart from `VICTORY_MENU=0`, which is
mentioned in its header. Diagnostics settings are listed under
[Diagnostics](DIAGNOSTICS.md).

| Setting | Effect |
|---|---|
| `VICTORY_MENU=0` | Disables the settings menu |
| `VICTORY_MOUSE_SENS` | Scales mouse look |
| `VICTORY_MOUSE_INVERT_Y=1` | Inverts mouse Y |
| `VICTORY_HAPTICS_LOG=1` | Logs haptic levels |
| `VICTORY_BENCH_MINUTES` | Benchmark length: 1 to 240, default 5 |
| `VICTORY_HW_RT_FREED_GATHERED=0` | Disables batched address invalidation during physical page-mapping copies. Batching defaults to on with hardware RT. An intervening RT operation publishes pending frees first. |
| `VICTORY_HW_RT_FREED_INDEX=0` | Disables automatic RT table partition selection. Hardware RT defaults to partitioning clustered tables and uses flat hash tables for dispersed addresses. |
| `VICTORY_HW_RT_REMAP_SNAPSHOTS=1` | Enables immutable GPU-readable BLAS remap snapshot reuse across unmarked TLAS remaps with an unchanged ledger version. Off by default. `VICTORY_HW_RT_NAMED=1` keeps each remap's own table and stamp. |
| `VICTORY_METER_OCCLUDED=1` | The frame meter also counts frames the swap chain did not show because the window is covered, for timing runs behind other windows. Off by default |
| `VICTORY_BENCH_ROUTE` | `downtown`, or the experimental `drive`: a route for benchmark runs; see [Benchmark routes](../README.md#benchmark-routes). Off without it |
| `LSFGVK_PROFILE=<profile>` | [lsfg-vk](https://lsfg-vk.dev) 2.x frame generation with that profile from its `conf.toml`. Off by default |
| `LSFG_PROCESS=<entry>` | The equivalent for lsfg-vk 1.0 |
| `VERBOSE=1` | Turns Wine, vkd3d-proton and DXVK log lines back on |
