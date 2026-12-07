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

Passing `--cfg victory_pgo_gen` alongside `-Cprofile-generate=...` enables a
single call to `__llvm_profile_write_file()` right before `std::process::exit(0)`
and logs `benchmark: flushed LLVM PGO profile`. Without `--cfg victory_pgo_gen`,
the hook is compiled out completely (zero instructions, zero runtime cost).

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
- Expect a single benign CFG hash mismatch warning on
  `victory_gpu::bench::finish` (because `flush_pgo_profile()` is compiled in
  during `pgo-gen` and compiled out during `pgo-use`) and one benign
  partial-ignore warning on `victory::main` (no-return `exit(0)` path). Zero
  missing-function warnings confirms the profile matched the release build.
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
