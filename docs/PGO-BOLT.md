# Opt-in LLVM PGO and RADV BOLT build workflow

[Back to Build and setup](BUILD.md)

This guide covers two strictly opt-in binary optimization workflows for CPU-bound
scenes:

1. **LLVM IR PGO for `victory.exe`** (`x86_64-pc-windows-msvc`), using a
   benchmark route run to guide function layout, inlining, and branch placement.
2. **Post-link `llvm-bolt` for Mesa RADV (`libvulkan_radeon.so`)**, using Linux
   `perf` LBR branch samples while keeping the existing Vulkan pipeline cache
   valid (`0` pipeline cache misses).

Default `./build.sh` and `./setup.sh` builds are completely unchanged. Both
workflows write to separate build/output directories and never overwrite
`target/` or `deps/mesa-inst/`.

## 1. LLVM IR PGO for `victory.exe`

### Why `--cfg victory_pgo_gen` exists

At the end of a benchmark run, `crates/victory-gpu/src/bench.rs` terminates with
`std::process::exit(0)`. On `x86_64-pc-windows-msvc`, `ExitProcess` bypasses CRT
`atexit` hooks, which otherwise drops LLVM's buffered `.profraw` counters.

Passing `--cfg victory_pgo_gen` alongside `-Cprofile-generate=...` enables two
opt-in hooks in `crates/victory-gpu/src/bench.rs`:

- **Exit flush**: calls `__llvm_profile_write_file()` right before
  `std::process::exit(0)` and logs `benchmark: flushed LLVM PGO profile`.
- **Disjoint-window counter reset (`VICTORY_PGO_RESET_AFTER_S`)**: when set to a
  positive number of seconds, calls `__llvm_profile_reset_counters()` once after
  that many seconds from benchmark/route start (`r.started`) and logs
  `benchmark: reset LLVM PGO counters`. This lets you capture later windows of a
  long route without double-counting the opening segment.

Without `--cfg victory_pgo_gen`, both hooks are compiled out completely (zero
instructions, zero runtime cost).

### Requirements

- The same `rustc` / LLVM toolchain used by `./build.sh` with the
  `llvm-tools` rustup component (`rustup component add llvm-tools`) so
  `llvm-profdata` matches the compiler's LLVM version.
- Completed `./setup.sh sdk` (`deps/msvc`).

### Step-by-step

Use `tools/pgo-bolt.sh` (pass `--dry-run` to inspect commands before running):

1. **Build the instrumented binary** into a separate target directory:

   ```sh
   ./tools/pgo-bolt.sh pgo-gen \
     --target-cpu x86-64-v3 \
     --profile-dir local/pgo/raw
   ```

   Pass `--target-cpu znver4` (or your host CPU) if you build your non-PGO
   baseline with the same `-C target-cpu=...`. Keep `--target-cpu`, `--lto`, and
   `--cgu` identical across control, `pgo-gen`, and `pgo-use` builds.

2. **Collect a training profile** on a representative route (distinct from the
   route or save you evaluate on):

   ```sh
   LLVM_PROFILE_FILE='Z:\path\to\repo\local\pgo\raw\victory_%p.profraw' \
   VICTORY_BENCH_ROUTE=drive VICTORY_BENCH_MINUTES=2 \
     ./run.sh
   ```

   Point your launcher or copy `target-pgo-gen/x86_64-pc-windows-msvc/release/victory.exe`
   into place for the training run, and verify the log prints
   `benchmark: flushed LLVM PGO profile` with `rc=0` and a non-empty `.profraw`
   file appears in `local/pgo/raw/`.

3. **Merge `.profraw` files** with the matching rustup `llvm-profdata`:

   ```sh
   ./tools/pgo-bolt.sh pgo-merge \
     --profile-dir local/pgo/raw \
     --profdata local/pgo/merged.profdata
   ```

   **Multi-segment disjoint capture & weighted merge:** to combine multiple
   routes or disjoint time windows (e.g. open-world drives plus the heavy later
   segment of a mixed route) without double-counting early frames, capture the
   later segment with `VICTORY_PGO_RESET_AFTER_S=<seconds>` (for example `90` s)
   and merge with explicit weights via `llvm-profdata merge` (such as `1:1:2:2`):

   ```sh
   llvm-profdata merge -o local/pgo/merged.profdata \
     --weighted-input=1,local/pgo/raw/route_a.profraw \
     --weighted-input=1,local/pgo/raw/route_b.profraw \
     --weighted-input=2,local/pgo/raw/window_early.profraw \
     --weighted-input=2,local/pgo/raw/window_late_reset90.profraw
   ```

4. **Build the PGO-optimized binary**:

   ```sh
   ./tools/pgo-bolt.sh pgo-use \
     --target-cpu x86-64-v3 \
     --profdata local/pgo/merged.profdata
   ```

   The resulting binary is written to
   `target-pgo-use/x86_64-pc-windows-msvc/release/victory.exe`.

### Verification notes

- `-Cllvm-args=-pgo-warn-missing-function` verifies profile consumption during
  `pgo-use`.
- Expect benign CFG hash mismatch warnings on `victory_gpu::bench::finish` and
  `victory_gpu::bench::presented` (because the `#[cfg(victory_pgo_gen)]` hooks
  are compiled in during `pgo-gen` and compiled out during `pgo-use`) and one
  benign partial-ignore warning on `victory::main` (no-return `exit(0)` path).
  Zero missing-function warnings confirms the profile matched the release build.
- Generated shader output is unaffected (`0 B` diff in `crates/victory-shader`).

## 2. Post-link `llvm-bolt` for Mesa RADV (`libvulkan_radeon.so`)

### Two critical pitfalls

1. **Preserve `radv-build-id` so pipeline caches stay 100% warm.**
   By default, RADV derives its Vulkan `pipelineCacheUUID` from the ELF
   `.note.gnu.build-id` of `libvulkan_radeon.so`. `llvm-bolt` flips the last bit
   of `.note.gnu.build-id` when rewriting the binary, which changes
   `pipelineCacheUUID` and forces full shader recompilation on the next launch.
   Configuring Mesa with `-Dradv-build-id=<incumbent_hex>` compiles
   `RADV_BUILD_ID_OVERRIDE` into RADV (`radv_physical_device.c`), keeping
   `pipelineCacheUUID` byte-identical after BOLT (`0` pipeline cache misses).
2. **Do not pass `-use-gnu-stack` to `llvm-bolt` on glibc Linux.**
   `-use-gnu-stack` repurposes the `PT_GNU_STACK` program header for BOLT's new
   load segment. On modern glibc, a shared object without a non-executable
   `PT_GNU_STACK` fails `dlopen` (`cannot enable executable stack as shared
   object requires`). Omitting `-use-gnu-stack` lets `llvm-bolt` allocate a new
   program header table while preserving `PT_GNU_STACK`.
3. **Match the presentation mode between profile capture and target runs.**
   Always capture PGO (`victory.exe`) and BOLT (`libvulkan_radeon.so`) profiles
   in the same presentation mode you plan to ship. Capturing RADV BOLT LBR
   profiles exclusively in Non-FG mode starved Direct Frame Generation
   (`VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`) present/wait paths
   (`x11_manage_present_queue` share `-82%`, `vk_common_WaitSemaphores` `-53%`),
   pushing them deeper into the hot text tail and regressing Direct FG indoor
   base FPS by `-0.97` FPS until re-matched with a Direct-FG-captured BOLT
   profile (`+0.97` indoor base / `+1.36` displayed Direct FG FPS recovery).
   When combining multiple LBR captures across disjoint windows, convert each
   recording with `perf2bolt --strict=false` and combine them with `merge-fdata`
   (repeating entries or scaling weights, e.g. `1:1:2:2`) before running
   `llvm-bolt`.

### Requirements

- Linux host with hardware LBR branch sampling (`perf record -e cycles:u -j any,u`),
  `perf2bolt`, `llvm-bolt`, and `readelf`.
- Existing Mesa source tree in `deps/mesa` (created by `./setup.sh mesa`).

### Step-by-step

1. **Build an isolated pre-BOLT RADV (`--emit-relocs`, unstripped, no LTO)**
   using the incumbent driver's build ID:

   ```sh
   ./tools/pgo-bolt.sh bolt-mesa \
     --out-dir local/bolt
   ```

   By default this reads the `NT_GNU_BUILD_ID` from
   `deps/mesa-inst/lib/libvulkan_radeon.so` (override with
   `--radv-build-id <hex>` if your cache was built against a different ID),
   compiles into `local/bolt/mesa-build` and `local/bolt/mesa-prebolt`, and
   writes `local/bolt/radeon_icd.prebolt.json`. `deps/mesa-inst/` is never
   modified.

2. **Capture an LBR profile while running the pre-BOLT driver**:

   Launch with `VK_DRIVER_FILES="$PWD/local/bolt/radeon_icd.prebolt.json"` on a
   training route, verify the process mapped the pre-BOLT `.so`:

   ```sh
   grep libvulkan_radeon.so "/proc/$VPID/maps"
   ```

   Then record user-space LBR branch samples for 30–60 s of steady gameplay:

   ```sh
   sudo perf record -e cycles:u -j any,u -F 1000 -m 4M \
     --proc-map-timeout=15000 \
     -o local/bolt/radv_lbr.perf.data \
     -p "$VPID" -- sleep 45
   ```

3. **Aggregate and BOLT-optimize `libvulkan_radeon.so`**:

   ```sh
   ./tools/pgo-bolt.sh bolt-optimize \
     --out-dir local/bolt \
     --perf-data local/bolt/radv_lbr.perf.data
   ```

   This runs `perf2bolt --strict=false` followed by `llvm-bolt` with
   `-reorder-blocks=ext-tsp -reorder-functions=cdsort -split-functions -split-all-cold -icf=all -dyno-stats`
   (without `-use-gnu-stack`), verifies `radv-build-id` is still present in the
   rewritten `.so`, and writes `local/bolt/radeon_icd.bolted.json`.

4. **Test with `VK_DRIVER_FILES`**:

   ```sh
   VK_DRIVER_FILES="$PWD/local/bolt/radeon_icd.bolted.json" ./run.sh
   ```

   Check that the run logs `0` live pipeline cache misses and verify
   `/proc/$VPID/maps` loads `libvulkan_radeon.bolted.so`.
