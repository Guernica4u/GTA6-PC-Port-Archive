# Diagnostics and development

[Back to README](../README.md)

Build the diagnostics profile with:

```sh
PROFILE=diag ./build.sh
```

| Setting | Effect |
|---|---|
| `VICTORY_PAGE_SAMPLE=1`, `VICTORY_LOOP_PROBE=<shader hash prefix>` | Samples pages visited by a selected BVH traversal shader (diagnostics build) |
| `VICTORY_RT_STAMPS=1` | GPU dispatch timings for comparing runs (diagnostics build) |
| `VICTORY_RECORD`, `VICTORY_RECORD_FRAMES` | Diagnostics capture |
| `VICTORY_SHADER_OPT=63` or `191` | `63`: default shader optimization passes. `191`: adds the experimental pass |
| `VICTORY_NATIVE_GRAPHICS=1` | Native pipeline variants |
| `VICTORY_FIDELITYFX_FRAMEGEN_DEBUG=7` | Frame-generation overlay bits, summed: 1 tear lines, 2 reset indicators, 4 debug view, 16 pacing lines (proxy only) |

### Performance analysis

```sh
tools/session-fps.sh [log] [min-draws]
```

Replace or omit the bracketed arguments. The tool summarizes in-world
`stats: frame` samples: average, median, min, max, preparation time and copy
time.

- Compare runs with fixed paging settings, at the same save, output size and
  refresh rate.
- The residency log gives the last pass duration and the number of pages demoted
  after a CPU access within two seconds of promotion.
- BVH page samples locate shader accesses and report residency at readback.
- Present timing reports successful render presents, generated frames and
  optional display timestamps. One timestamp sample can cover several display
  presents.
- At 60 Hz with one generated frame per rendered frame, the target render
  interval is about 33.3 ms.
- With `VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`, the `stats: fg_direct` log line
  counts presents and shows where real frames landed.

### Guest-memory latency benchmark

Run the ignored GPU test with the Windows-target test runner and a Windows
SDK DXC. Under Wine, use the same patched vkd3d-proton and RADV as the game.

```sh
PKG=victory-gpu ./build.sh test --lib host::rtbench::bench_title_memory_reads -- --ignored --nocapture > guest-reads.log
grep '^{"benchmark":"rt_guest_reads"' guest-reads.log > guest-reads.jsonl
```

On Windows, use `cargo test --release -p victory-gpu --lib
 host::rtbench::bench_title_memory_reads -- --ignored --nocapture`.

The test uses the same deterministic node bytes and verifies the entire
output against the first case at each depth. It compares uniform and
nonuniform descriptor access, a root SRV without a directory lookup, and
device-local versus CPU-visible L0 allocations. Verify the actual heap
placement in a driver trace. The directory remains device-local on both
runs. Each timing row contains GPU timestamp milliseconds and elapsed host
milliseconds for recording, submitting and waiting. These intervals
overlap. The output validation pass is outside the timing samples.
A `not_run` record indicates that the GPU or DXC was unavailable.

For a gameplay baseline, record the exact revision, driver, GPU, Series X
profile, native render and output sizes, RT/FG state, cache state and save
or route. Use an instrumentation-off run for frame times and a separate
diagnostics run for timing attribution. `VICTORY_BENCH=rt` is the PortWatch
comparison preset with FSR at 4K output. Use `play` with verified internal
resolution for native comparisons.

### Native graphics and shader passes

With `VICTORY_NATIVE_GRAPHICS=1`, native `0x1c8` pipelines cache variants by
target format, depth, sample count and topology. The NGG translator accepts
fixed procedural triangles with 3 vertices, 1 primitive and connectivity 0,1,2.

Shader cache keys include `VICTORY_SHADER_OPT`. When comparing `63` with `191`,
use the same capture with warm pipelines and check both the image and the GPU
frame time.

### Find the commands that make bad or unstable texels

```sh
victory replay capture-1 --check [runs] [--shaders <folder>]
```

Looks for what a shader that reads undefined values leaves behind: texels of
float textures that are not numbers, infinite or larger in magnitude than
`--check-limit` (1e4; a half float's greatest is 65504), and texels that
differ between runs of the very same frame. It needs a GPU.

- Looked at: render targets, textures shaders write (those in the
  unordered-access state when a shader runs), and where copies, resolves and
  clears go.
- A pass of the replay's counts them on the card from a copy of the texture
  and keeps a bit for each texel that was bad when it last looked. Only texels
  that *became* bad count, so what was bad before a command is not laid on it.
- Three steps, each run `runs` times (3; at least 2):
  1. after each list, each texture the list may write;
  2. in the lists where bad texels turned up, or a part of a texture started
     to differ between runs, after each command that may write it;
  3. where parts of a texture start to differ (a grid of up to 64 by 64), the
     box of those parts is copied out and the runs are compared texel by
     texel: those apart by more than `--check-tolerance` (0.02) of the larger
     value, or finite in one run and not in another (at most 600 places,
     1.5 GB).
- The report names each command that made new bad texels (`<list>:<command>`
  as in `--listing`; `<list>:end` for a list's end) with the writing shader's
  hash and, where `containers` beside the capture has it, the program's name;
  the texture, the counts and where the first one lies. Then where parts start
  to differ, the textures whose last contents differ, and a summary by shader.
  It goes to `check.txt` in the capture, or to `--check-report <file>`.
- A texture with over 1% bad texels before the frame first writes it holds
  such values on purpose (far depth, misses): what goes there is marked and
  ranked last.
- A frame that takes bad texels over from the one before (history, feedback)
  writes them where they already are. `--check-clean` makes them zero where a
  texture is first looked at, so the commands that make them again are named.
- With `--shaders <folder>`, the shaders of `--retranslate`: what this build
  makes of them.

Not seen: textures of other formats (8- and 10-bit ones, depth), shaders'
writes to buffers, bad texels where a texel was bad already, a texture's
subresources past the 16th, differences within the tolerance, and parts that
differ already when a command makes them differ more. Textures in the
unordered-access state are taken as written by every shader command of a
list, so a list with many is slow to look into. The pass and its barriers
stand between the commands: runs are slower, and a race of the frame's own may
not show. Where a texture starts to differ, the cause may lie in what an
earlier command wrote into another one.

### Compare BVH arena update batching

The arena update prelude batches independent page updates by default.
Set `VICTORY_BVH_ARENA_BATCH=0` to restore one UAV barrier per update.

### Compare an Xbox frame with a VIctory recording

Compare a completed `VICTORY_RECORD` capture with Xbox frame PNGs:

```sh
victory replay compare-xbox capture-1 xbox-frames --out comparison
```

- Match game build, scene, camera, output dimensions, SDR color space and frame
  order.
- Supply one opaque 8-bit RGB PNG per recorded present, or a directory with
  `frame-1.png` to `frame-N.png`.
- **The report directory must be new.** Open `comparison/index.html` to see each
  Xbox reference, recorded VIctory image and difference mask.
- By default any RGB difference counts. `--threshold 3` highlights pixels where
  any channel differs by more than 3.
- The replay traces up to six regional peak differences per frame. Click an image
  for coordinates, or probe exact pixels on a new run with
  `--pixel 640,360 --pixel 900,500`.
- Probes observe the presented texture and show the last observed change. Use
  `replay --pixel` to follow a final copy back to an intermediate texture.
  Writes of identical values are not observable.
- Image comparison works from the PNGs even when GPU replay is unavailable.
