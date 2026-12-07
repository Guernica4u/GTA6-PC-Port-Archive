# Linux (Proton) on NVIDIA: setup, settings and findings

Notes for anyone who wants to run ReVIctory on Linux with an NVIDIA card.
Linux is not a supported platform of this project. Everything below comes
from a long series of measured runs on one machine, made with a downstream
fork of this project (same lineage, older code). This tree's own
`victory.exe` was not run on Linux. Read every figure as a measurement on that
machine, and the settings as a starting point.

What is in this folder:

- `victory-linux.sh`: runs `victory.exe` under the Wine of UMU-Proton, with a
  vkd3d-proton of your choice and the settings described below.
- `patches/`: two patches for vkd3d-proton and three for Proton's Wine, each a
  `git format-patch` file whose header says what it changes, what was measured
  and on which base. `patches/README.md` says how to build them.

Nothing here changes the Windows build or its defaults.

## Status

With the setup below, a new game's opening (470 s of scenes: interiors, a
crowded street with fast cuts, dusk exteriors) played from start to end with
the right picture, no GPU fault and no crash, on a GeForce RTX 4090 (24 GB) and
an i9-12900K, at 2560x1440, Series X profile, DLSS quality, NVIDIA driver
620.73.04, UMU-Proton 11.0-2e. Measured frame rates, without hardware ray
tracing or frame generation: 29-31 fps inside, 10-12 in the crowded street,
15-17 at dusk, 21.6-22.8 averaged over the first 240 s (14 control runs);
with the vkd3d-proton staggering patch, 32.6-32.9 inside and about +1 fps over
240 s. DLSS frame generation 2X works and doubles the displayed rate, at a cost
in rendered frames. Free play was tried by hand and not measured. Still wrong:
the crowded street is bound at 10-12 fps by the CPU-side write guards of the
translation layer (see "Open leads"); textures there still come in about 1 s
late at cuts; in about two runs of three a street sign shows flat gray or dark
for a fraction of a second at one cut; the title's hardware ray tracing gives a
large gain but a wrong picture. The last two settings adopted (small textures
with a window ceiling, and the staggering patch) were each measured against the
same base, and only played together by hand.

## Quick start

### Prerequisites

- NVIDIA's proprietary driver (measured: 620.73.04) and a card with enough
  memory: everything here was measured on 24 GB.
- UMU-Proton 11.0-2e (the Wine patches are based on it) in
  `~/.local/share/Steam/compatibilitytools.d`, and `umu-run` (used once, to make
  the prefix).
- `victory.exe` built for Windows as the main README says, under `target/` of
  this repository, and `victory.toml` (copied from `victory.example.toml`) with
  `[paths].game_dir` set to the Wine path of your own copy of the title, for
  example `Z:\path\to\the\title`.
- Microsoft's `d3dcompiler_47.dll` (x64; 10.0.20348.1 was used), taken from a
  Windows installation or the Windows SDK, next to `victory.exe`. The script
  sets `d3dcompiler_47=n,b`. Wine's builtin one rejects some of the layer's
  HLSL helpers (`InterlockedOr` on `RWByteAddressBuffer`, `GetDimensions` on
  `RWTexture2D`): the picture was black, with 3,000-5,000 indirect draws
  dropped a frame.
- A vkd3d-proton build of master 71cae091b or later (next section). The one
  shipped in UMU-Proton 11.0-2e (212991f) is not enough: some
  `victory-pipelines` worker threads overflowed their stack inside pipeline
  creation, some compute pipelines (traced shadows, screen probes) were never
  made, the scene was too dark and every frame waited out its 500 ms pipeline
  budget (3.7 fps). 71cae091b made all of them: 88,574 pipelines in a full warm
  of 48.5 minutes, none failing.

### vkd3d-proton with the patches

```sh
git clone https://github.com/HansKristian-Work/vkd3d-proton.git
cd vkd3d-proton
git checkout 71cae091b
git submodule update --init --recursive
git am /path/to/ReVIctory/scripts/linux/patches/vkd3d-proton/*.patch
meson setup --cross-file build-win64.txt --buildtype release -Denable_tests=false build64
ninja -C build64
mkdir -p ../vkd3d-out
cp build64/libs/d3d12/d3d12.dll build64/libs/d3d12core/d3d12core.dll ../vkd3d-out/
```

Both patches are off unless their variable is set, so the build behaves as
stock vkd3d-proton otherwise. The script sets the variables only when the
DLL it copies knows them.

One risk is not covered. The measured fork worked around a dxil-spirv bug in
its own shader translator (`i8` vertex ids of `attributeAtVertex`: NVIDIA's
compiler crashed in `vkCreate*Pipelines` and the title closed while loading).
This tree does not have that workaround. The fix landed in dxil-spirv on
2026-11-27, after the 694cc67 that vkd3d-proton 71cae091b carries. If the title
closes while loading with an exception inside pipeline creation, rebase the
patches on a vkd3d-proton whose dxil-spirv has that fix (not tried).

### Wine patches (optional, measured)

`patches/wine/0001` (Wine's own fix for bug 60868, backported) and the
equivalent of `0002` (a crash in `RtlWaitOnAddress`; measured as a one-byte
change of the stock `ntdll.dll`, the source patch was built and checked outside
the game only) were in every measured run after they were found. Build them as `patches/README.md` says and install them in a copy
of the Proton folder, then point `PROTON` at the copy. `0003` is experimental
and off; see "Open leads".

### Running the script

```sh
export PROTON=$HOME/.local/share/Steam/compatibilitytools.d/UMU-Proton-11.0-2e
export VKD3D_PROTON_DIR=$HOME/src/vkd3d-out
export LAUNCH_GAME=$HOME/games/title/game_scarlett_master.exe
scripts/linux/victory-linux.sh shaders     # translate every shader once
scripts/linux/victory-linux.sh warm        # make every pipeline once (long)
scripts/linux/victory-linux.sh play        # victory run <title> --execute
```

`victory-linux.sh` with no argument opens `victory.exe`'s launcher window
(not tried under Wine); any other argument is passed to `victory.exe` as it
is. The prefix defaults to `$HOME/Games/revictory/pfx` and is made with
`umu-run` the first time. The header of the script lists every variable it
reads. Note that the launcher window drops the `VICTORY_*` variables it
inherits (except its path variables) and applies its own choices, so the
`VICTORY_*` settings below count for `play` and the other commands only.

Run `wine` directly, as the script does: `umu-run` swallows the program's
output.

## Recommended settings and their measured effect

Set by `victory-linux.sh` (every one can be overridden from the environment;
an empty value removes it):

| Setting | Measured effect |
|---|---|
| `VKD3D_CONFIG=no_upload_hvv` | vkd3d-proton puts UPLOAD heaps in card memory behind the BAR, and the layer reads back what it wrote there, across PCIe: 300-600 ms a frame of preparation, copies at about 130 MB/s. With the option, about 25 ms. `force_host_cached` was slower. |
| `VKD3D_CONFIG=single_queue` | Without it the card hung (`Xid 109`, `CTX SWITCH TIMEOUT`) about 290 s into the game. |
| `VKD3D_UBO_TAIL=1` (patch 0001) | Workaround for an `Xid 31` card fault: 15 faults in 15 runs of a reproducer without it, none in 11 with it, same frame rate. |
| `VKD3D_STAGGER_DEPTH=3` (patch 0002) | Two A/B pairs: +2.4 and +2.2 fps inside (30.4 to 32.6-32.9), +1.0 and +1.2 over 240 s, no average loss elsewhere (-0.085 fps outdoors, one pair +0.64, the other -0.81), same picture. |
| `__GL_SHADER_DISK_CACHE=1`, `_PATH`, `_SIZE=4294967295`, `_SKIP_CLEANUP=1` | Outside Steam nothing sets up NVIDIA's shader disk cache; without it NVIDIA's compiler was 46 % of the CPU samples three minutes into play. The size is read in 32 bits: 16 GiB (2^34) left the cache unwritten. |
| `WINEDLLOVERRIDES=d3d12,d3d12core,dxgi,nvapi64,d3dcompiler_47=n,b` | vkd3d-proton's DLLs and Microsoft's `d3dcompiler_47.dll` next to `victory.exe`, DXVK's `dxgi` and dxvk-nvapi from Proton (DLSS). |
| `VICTORY_RELAY=2` | On, as this tree's default. With the relay, this tree always runs the card-side steps that needed `VKD3D_UBO_TAIL=1` above; without the patched vkd3d-proton, `VICTORY_RELAY=0` is the only way to leave them out. |
| `VICTORY_CARD_AWAKE=0` | Off, as this tree's default; kept explicit because every measured run had it off. |
| `VICTORY_FRAME_INTERVAL_MS=33.333` | What `scripts/play.ps1` asks for. 50 (20 a second) when `VKD3D_UBO_TAIL=1` is not in effect: the runs without a card fault all ran at 20 a second or less, and the reference fault came at about 25. |
| `VICTORY_FETCH_CHECK=1` | Only with `VICTORY_RELAY_COPY=1`: each piece fetched over the copy queue is checked and fetched again if a later submission was writing it. 17-29 pieces a frame were caught so, at a cost of 0.4-0.6 fps. |

About the frame interval: the measured runs used a 60 a second interval
applied only to frames of 500 draws or more, a guard this tree does not have.
At 33.333 ms the inside figures above are capped at 30.

Measured in the fork, and not set by the script because they do not carry
over as such:

- **Small textures at 4 KiB with a ceiling on card-side windows of title
  memory** (`VICTORY_POOL_SMALL=1` and `VICTORY_CARD_WINDOWS_MB=3072` there).
  In three pairs against the fork's default: the texture queue first ran out of
  room 6 to 10.5 s later in the crowded street, 766-2,247 textures were served small
  instead of 6,312-10,626, the card peak was 0.5 GB lower (22,876-22,914 MiB
  against 23,388-23,480), DXGI headroom 1,173-1,253 MB against 611-699, -0.37
  fps on average over 240 s, the picture right in 6 runs of 6. Small textures
  alone made it worse: the windows took 2.0 GB more at loading. In this tree
  small textures are always at 4 KiB, and `VICTORY_CARD_WINDOWS_MB` defaults to
  0 (the NVIDIA preset sets 0 too), so 3072 here would open 3 GiB of windows on
  the card instead of lowering a ceiling. That was never measured.
- **`VICTORY_HW_RT`**: leave it off on this setup (see below).

## Findings, most useful first

How it was measured: CachyOS, Linux 7.3.6, KDE Plasma on Wayland (Wine
through XWayland), the machine of the status above. Each run starts a new game and plays its opening, which
plays back the same way every time, for 470 s. Frame rates come from the
layer's per-frame log over fixed windows of the scene clock: "inside" (30 s of
an interior), "the crowded street" (23 s of fast cuts), "dusk" and "outdoors"
(the exteriors after it), and "240 s" (from 60 s to 300 s). Card memory comes
from `nvidia-smi` and DXGI's budget, faults from `journalctl -k`. Settings were
compared in alternated A/B pairs against the same build, with the criteria
written before the runs. Picture faults were judged on captures taken every
0.25 s around the cuts and compared with Fisher's exact test.

1. **The `Xid 31` card fault: cause located, workaround proven.** The fault
   (`GPCCLIENT_GCC`, `FAULT_PDE`, always the same address) comes on
   vkd3d-proton's `VK_EXT_descriptor_heap` path, its default on NVIDIA. A
   shader reads constants from a heap slot that holds a typed buffer view: read
   as a constant buffer handle, an `R8G8B8A8_UNORM` buffer view gives exactly
   the faulting address, high bits included. Patch 0001 puts the CBV's 8-byte
   handle at bytes 24-31 of its 32-byte slot, where a buffer view reads as a
   null handle. 15 faults in 15 runs became none in 11; a warm control with the
   handle back at byte 0 faulted again at the same address. It is outside the
   spec (vkd3d advertises a 32-byte alignment) and the reading shader is still
   not named. `VKD3D_CONFIG=no_descriptor_heap` also avoided the `Xid 31` (none
   in 9 runs), but an `Xid 109` came in 1 run of 2.
2. **Wine's server walks a list of all memory views on every map and unmap.**
   The title keeps tens of thousands of views; the wineserver thread sat at
   56-60 % of a core. With views in a tree (Wine bug 60868, fixed upstream in
   3217449b1f, not in Proton 11; patch wine/0001): 3 %, 16.5-16.8 fps over
   the first 240 s instead of 12.1-12.9, first 3D frame at 56 s instead of
   77-78, and dusk textures served 0.2 s late instead of 3-4 s (two runs each).
3. **A race in Wine's `RtlWaitOnAddress` crashes the title.** A waiter whose
   timeout expires reads its entry without the queue's lock and returns while
   its waker is still unlinking it; the waker then writes a stale stack word
   into the queue. About one crash in 85 runs of the game. Outside the game the
   stock ntdll crashed 3 times in 3 within 10-33 s; with the waiter always
   taking the lock (patch wine/0002), no crash in 3 x 100 s and 11 million
   expired waits. With the one-byte equivalent the game then
   ran 540 s runs without a crash, at the same frame rate.
4. **Slow first start: the driver's cache keys changed at every start.** Under
   `VK_EXT_descriptor_heap` the NVIDIA driver places a static sampler when it
   first compiles a pipeline that samples through it, and the title makes its
   pipelines from 16 threads in no fixed order. About 900 programs were
   compiled again at each start and the cache grew 115 MB a start. Making one
   small compute pipeline per static sampler, in a fixed order, when the device
   is created brought the first 3D frame to 69 s (55-60 s with the tree
   server) from 90-175 s, the longest frame to 2.4-2.7 s from 52-76 s, and 0-27
   cache entries added per start. This was code of the fork's D3D12 layer and is
   not in this tree.
5. **Textures popping in at cuts come from a lack of room in the texture
   queue, not from the CPU.** The queue stops at 95 % of the card budget. In
   the crowded street the time from the title's first view of a texture to its
   upload is 1.0-1.7 s at the cuts against 0.1 s inside. Ruled out by
   measurement: the CPU (the game used 9.3-10.8 of 24 logical CPUs), Wine's
   address-space lock, the title's streaming pool (72-74 % of its budget at
   most), the DirectStorage scheduler's lock and the file reads. Proven by
   dose: 17 / 16 / 10 / 9 / 0 / 0 s without room gave a first upload after
   2,082 / 1,530 / 983 / 1,274 / 152 / 137 ms (over 14 probed runs, 6 s or more
   without room gave 601-2,082 ms, 0-1 s gave 137-185 ms). And by trial: room
   given before the scene made first uploads 2-4 times sooner (417-790 ms
   against 1,434-1,963).
6. **The card is full in the layer's accounts, not in fact.** At the worst
   instant `nvidia-smi` still showed 1,062-1,706 MB free (24 runs). Below the
   95 % line, 3.3-4.0 GB held nothing a shader read in that scene: textures of
   64 KiB or less each took a 64 KiB slot (33,299 textures, 2,225 MB, that
   would fit in 563 MB at 4 KiB), and 1.6-1.9 GB of title-memory windows were
   placed during loading and never asked for again before the idle timer let
   them go. This tree's 4 KiB placement already answers the first part.
7. **The window ceiling is a dial, not free room.** Windows asleep since
   loading are not dead weight. A ceiling of 1,344 MB took the cuts' first
   upload to 0.15 s (4 runs of 4) but cost 0.6-0.9 fps outdoors (4 pairs of 4):
   half of what was given back was made again within 250 s, and the title's
   command lists took 1.8-4.3 ms more card time a frame. At 3,072 MB the delay
   was about 0.9 s and nothing was lost. The idle timer's release (after 300 s,
   1.7-1.9 GB at once) is what pays for the next scene; releasing earlier
   helped one scene and starved the next (3 runs of 4).
8. **In the heaviest scene the wall is the submitting thread, and inside it
   the chain of write guards.** Physical-page views of title memory cannot be
   write-watched, so each 64 KiB block a host copy took is made read-only, the
   first write faults, and the block is protected again at the next refresh,
   one protection call per block (`crates/victory-gpu/src/watch.rs` describes
   the same mechanism in this tree). In the crowded street, per frame: 944
   write faults, 1,557 blocks, 1,283 protection calls at 30-37 µs each; the
   guards' lock held 30.6 ms, 78 % of it by the layer's own refreshes. The
   submitting thread waited 12.8 ms a frame for that lock and held it only
   2.2 ms. The card had nothing queued 27-39 ms a frame and kept up with the
   frame up to 16-17 fps. The title's streaming remaps in 64 KiB pieces and took
   the same lock 27,600 times a second.
9. **Wine's address-space lock (`virtual_mutex`) was measured and is not the
   lever.** A `VirtualProtect` bench on 64 KiB blocks of a section: 2.4 µs a
   call alone, 7.7 µs with 20 busy threads, 0.38 µs a block in runs of 256;
   all calls serialised (553,000 to 348,000 a second in total from 1 to 8
   threads); the lock is not fair (a thread protecting back to back made the
   title's map and unmap wait 445 + 483 µs on average, 48 ms at most; a 1 µs
   pause between calls let them in). In the game, an instrumented ntdll showed
   the lock costing the title's streaming 10-16 % of its time everywhere, no
   more at the cuts, the layer's protections holding about a third of it.
10. **DLSS frame generation 2X works under Proton, at a cost.** Streamline
    reports it supported and `presented=2`. The on-screen counter read 26.8 /
    53.6 in an interior and 16.2 / 32.4 in a busy scene. Rendered frames drop by
    5-37 %: 20.4-21.5 fps over 240 s against 22.5-22.9. Each run logs about
    12,500 Streamline `setDynamicMFGParams failed` errors, with nothing visible.
    Generated frames across cuts and subtitles were not checked frame by frame.
11. **Inside, the card is the limit.** The title's command lists take 24-25 ms
    of compute passes that do not scale with pixels: DLSS balanced (24 % fewer
    pixels) only brought them to 23.5 ms (+4 %).

### Launch traps under Wine

- `Z:\proc\self` is the wineserver's entry, not the reading process's.
- A process holding the X pointer grab (for example an ImageMagick `import`
  waiting for a click) blocks Wine's window creation, and the title's watchdog
  then ends the run.
- The layer's built-in sampling profiler suspends threads and stopped the title
  under Wine; use `perf record -p <pid>` instead.
- There is no Windows PowerShell in the prefix: `scripts/play.ps1` does not
  run, and in the fork a warm-up restart done through PowerShell never started
  the game again.
- One prefix has one wineserver: a wineserver of another Proton already running
  there is the one the game talks to. The script warns about it.

## What was tried and does not work

- **The title's hardware ray tracing (`VICTORY_HW_RT`).** +5.5 to +6.4 fps over
  240 s and +4 to +5 in the crowded street, but that crowd was drawn as flat
  figures (the detailed figures' shaders never bound) in 11 to 13 runs of 44,
  against 0 in 46 controls. Capped at 10-12 fps the crowd held, but another
  scene's neon went dark in 6 runs of 10. The card peaked at 24,050-24,086 MiB
  with the dangerous NVRM lines below, and textures were seen flickering in
  free play. The lateness of characters' pieces at cuts grew with the frame
  rate (0 of 13 runs below 10.5 fps, 10 of 16 under hardware rays at
  13.3-18.2 fps): the title's streaming shares the address-space queue with the
  guards. No measure taken before the crowd shot predicted a flat crowd (best
  p = 0.23).
- **Reordering access to the guards' lock: seven attempts.** Changing how
  often blocks are guarded (`VICTORY_GUARD_HOT=200`: -32 %), when (guarding
  ahead, a pause between protections), in what order (yielding, serving the
  title's streaming first) or in what groups (by region or by run of blocks:
  no effect, and one freeze). None removed the one protection call per block
  made under the lock, so the waits only moved.
- **Raising the 95 % line of the texture queue.** The 1-1.7 GB the card keeps
  free is the margin against the driver (see below), not a lever.
- **Residency hints** (`VK_EXT_memory_priority`,
  `VK_EXT_pageable_device_local_memory`, already used by vkd3d-proton
  71cae091b) do nothing while the card never overflows.
- **Evicting textures no shader reads** halved the delay (765 against
  1,584 ms), but 17 % were made again within 2 s and foliage was wrong in 5
  captures of 6. With a 60 s delay nothing was left to evict when it mattered.
- **Unmapping unused texture levels** (1.8-3.6 GB) would cost 1,783 tile
  bindings a second on the thread that already bounds the heaviest scene.
- **Other programs on the card.** With a browser (its GPU process at
  281-646 MB), a game store's client and a settings window open, the card at
  rest held 1,996-2,284 MiB instead of 1,314-1,490, the DXGI budget was
  630-890 MB lower, and the crowd came out flat in 2 runs of 3 against 0 in
  46 with them closed (one-sided Fisher p = 0.003; an association, the
  counter-trial was not run). Close them. `nvidia-smi pmon` names Chromium's
  GPU process after the tail of its command line; check `/proc/<pid>/exe`.

## Open leads

1. **Ask the kernel which pages were written, instead of guarding 64 KiB
   blocks.** This is the one direction that removes the per-block protection
   call rather than moving it. Patch wine/0003 lets `NtGetWriteWatch` take a
   private flag for shared section views: the views are registered with Wine's
   userfaultfd and reset by reading first, then `UFFDIO_WRITEPROTECT`. In the
   game it missed no write (0 in 509 checked report lines); an asking cost
   0.65 µs for a clean block and 1.4 µs for a written one, against 30-37 µs for
   a protection call, and write faults fell by a factor of 2 to 2.5. The
   game-side use built on it still lost 11-12 % of the frame rate, for another
   reason: blocks the kernel could not follow (3,596 of 8,124 a frame at dusk)
   were reported written at every asking, and their copies doubled. The
   narrower form was never run: ask the kernel only for the blocks it can
   follow, and keep the protection call for the rest. Deduced upper bound if
   the guard work (about 24 ms a frame) fell to a few ms: the crowded street at
   13-16 fps, from 10-12. The same queue of address-space changes also carries
   the title's streaming, so this may help the hardware ray tracing picture too
   (not shown). A false alarm to avoid: an apparent loss of writes with
   `PAGEMAP_SCAN` and `PM_SCAN_WP_MATCHING` came from the check itself; checked
   by content, nothing was lost (260 million writes natively, 364 million under
   Wine).
2. **Name the shader behind the `Xid 31`.** `VKD3D_UBO_TAIL` hides the read, it
   does not explain it. A reader that takes a typed buffer view's slot for a
   constant buffer is a translation or binding mistake somewhere.
3. **Port the fixed static-sampler order** (finding 4) to this tree's D3D12
   layer, or report the driver behaviour to vkd3d-proton.
4. **Rebase the vkd3d-proton patches** on a current vkd3d-proton (see the
   dxil-spirv risk above) and measure this tree's own `victory.exe`; none of
   the figures here were taken with it.
5. **Measure this tree's window settings on a 24 GB NVIDIA card**
   (`VICTORY_CARD_WINDOWS_MB` 0 against a few values), with the delay of first
   uploads at cuts and the frame rate of the scene after.

## Driver safety notes

- **Harmless:** three NVRM "Out of memory" lines (`mem_desc.c:1196`,
  `system_mem.c:555`, `nv_gpu_ops.c:5152`) in the first seconds, with about
  2 GiB of card memory in use. They are a system-memory allocation for the
  driver's fault buffer, retried with small pages, never followed by anything,
  and not an Xid.
- **Dangerous:** `intermapRegisterDmaMapping: Failed to insert new mapping
  node` followed by `nvAssertFailedNoLog ... gpu_vaspace.c:4155` and `:1846`.
  They came at the card's memory peak (`nvidia-smi` 23,908 to 24,086 MiB of
  24,564 within 1.5 s). The same family came before a driver hang when a frame
  replay filled the card: under vkd3d-proton the NVIDIA driver did not move
  memory out to system RAM, the killed process looped in the kernel, the
  compositor and `nvidia-smi` sat in state D, and only a reboot ended it.
- A rule of peak at most 23,655 MiB and DXGI headroom of at least 600 MB held
  in every later measured run without one such line. Keep the card about
  1 GiB below its size, close other programs that use it, and watch
  `journalctl -k -f` for NVRM lines other than the start-up trio, with
  `nvidia-smi --query-gpu=memory.used --format=csv -lms 500` beside it.
- `Xid 31` and `Xid 109` were the card faults met. With the settings above,
  the last measured series had none.
