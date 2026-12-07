#!/usr/bin/env bash
# Opt-in helper for LLVM IR PGO (victory.exe) and post-link llvm-bolt (Mesa RADV).
# Writes only to separate build/output directories; never modifies target/ or deps/mesa-inst/.
set -euo pipefail

root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
dry_run=0

usage() {
  cat <<'EOF'
Usage: tools/pgo-bolt.sh <subcommand> [options]

Subcommands:
  pgo-gen        Build instrumented victory.exe (--cfg victory_pgo_gen -Cprofile-generate)
  pgo-merge      Merge *.profraw files into a .profdata file using rustup's llvm-profdata
  pgo-use        Build PGO-optimized victory.exe (-Cprofile-use)
  bolt-mesa      Build isolated pre-BOLT Mesa RADV (--emit-relocs, preserved radv-build-id)
  bolt-optimize  Run perf2bolt + llvm-bolt (without -use-gnu-stack) and write an ICD JSON

Common options:
  --dry-run                Print the resolved commands without executing them
  -h, --help               Show this help message

PGO options (pgo-gen / pgo-merge / pgo-use):
  --profile-dir <dir>      Directory for .profraw files (default: <repo>/local/pgo/raw)
  --win-profile-dir <path> Override Windows/Wine path passed to -Cprofile-generate
  --profdata <file>        Merged .profdata path (default: <repo>/local/pgo/merged.profdata)
  --target-dir <dir>       Cargo target directory (default: <repo>/target-pgo-{gen,use})
  --target-cpu <cpu>       LLVM target CPU (default: x86-64-v3)
  --lto <mode>             Cargo release LTO mode (default: fat)
  --cgu <n>                Cargo release codegen-units (default: 1)
  --jobs <n>               Cargo build jobs (default: nproc)
  --sdk <dir>              xwin MSVC SDK path (default: <repo>/deps/msvc)
  --llvm-profdata <bin>    Explicit llvm-profdata binary for pgo-merge

BOLT options (bolt-mesa / bolt-optimize):
  --mesa-src <dir>         Mesa source tree (default: <repo>/deps/mesa)
  --out-dir <dir>          Isolated output directory (default: <repo>/local/bolt)
  --incumbent-so <file>    Existing libvulkan_radeon.so to read NT_GNU_BUILD_ID from
                           (default: <repo>/deps/mesa-inst/lib/libvulkan_radeon.so)
  --radv-build-id <hex>    Explicit RADV build ID hex string (overrides --incumbent-so)
  --prebolt-so <file>      Pre-BOLT libvulkan_radeon.so (default: <out-dir>/mesa-prebolt/lib/libvulkan_radeon.so)
  --perf-data <file>       LBR perf.data input for bolt-optimize (default: <out-dir>/radv_lbr.perf.data)
  --jobs <n>               Ninja build jobs for bolt-mesa (default: nproc)
EOF
}

die() {
  echo "pgo-bolt.sh: $*" >&2
  exit 1
}

run_cmd() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
  if (( ! dry_run )); then
    "$@"
  fi
}

abs_path() {
  case "$1" in
    /*) printf '%s\n' "$1" ;;
    *)  printf '%s/%s\n' "$PWD" "$1" ;;
  esac
}

to_wine_path() {
  local p="$1"
  printf 'Z:%s\n' "${p//\//\\}"
}

find_llvm_profdata() {
  local explicit="$1"
  if [[ -n "$explicit" ]]; then
    printf '%s\n' "$explicit"
    return 0
  fi
  if command -v rustc >/dev/null 2>&1; then
    local sysroot host candidate
    sysroot=$(rustc --print sysroot)
    host=$(rustc -vV | awk '/^host:/{print $2}')
    candidate="$sysroot/lib/rustlib/$host/bin/llvm-profdata"
    if [[ -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  fi
  if command -v llvm-profdata >/dev/null 2>&1; then
    command -v llvm-profdata
    return 0
  fi
  die "llvm-profdata not found (install with: rustup component add llvm-tools)"
}

extract_gnu_build_id() {
  local so="$1"
  command -v readelf >/dev/null 2>&1 || die "readelf is required to inspect $so"
  [[ -f "$so" ]] || die "incumbent RADV library not found: $so (pass --radv-build-id <hex>)"
  local id
  id=$(readelf -n "$so" | awk '/Build ID:/{print $3; exit}')
  [[ -n "$id" ]] || die "could not read NT_GNU_BUILD_ID from $so (pass --radv-build-id <hex>)"
  printf '%s\n' "$id"
}

write_icd_json() {
  local icd_path="$1"
  local so_path="$2"
  local api_ver="${3:-1.4.363}"
  if (( dry_run )); then
    echo "+ write ICD JSON $icd_path -> $so_path"
    return 0
  fi
  mkdir -p "$(dirname "$icd_path")"
  cat > "$icd_path" <<EOF
{
    "ICD": {
        "api_version": "$api_ver",
        "library_arch": "64",
        "library_path": "$so_path"
    },
    "file_format_version": "1.0.1"
}
EOF
}

detect_icd_api_version() {
  local icd="$1"
  if [[ -f "$icd" ]]; then
    local ver
    ver=$(sed -n 's/.*"api_version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$icd" | head -n 1)
    if [[ -n "$ver" ]]; then
      printf '%s\n' "$ver"
      return 0
    fi
  fi
  printf '1.4.363\n'
}

cmd_pgo_build() {
  local mode="$1"
  shift
  local profile_dir="$root/local/pgo/raw"
  local win_profile_dir=""
  local profdata="$root/local/pgo/merged.profdata"
  local target_dir=""
  local target_cpu="x86-64-v3"
  local lto="fat"
  local cgu="1"
  local jobs
  jobs=$(nproc)
  local sdk="$root/deps/msvc"

  while (( $# > 0 )); do
    case "$1" in
      --profile-dir) profile_dir=$(abs_path "$2"); shift 2 ;;
      --win-profile-dir) win_profile_dir="$2"; shift 2 ;;
      --profdata) profdata=$(abs_path "$2"); shift 2 ;;
      --target-dir) target_dir=$(abs_path "$2"); shift 2 ;;
      --target-cpu) target_cpu="$2"; shift 2 ;;
      --lto) lto="$2"; shift 2 ;;
      --cgu) cgu="$2"; shift 2 ;;
      --jobs) jobs="$2"; shift 2 ;;
      --sdk) sdk=$(abs_path "$2"); shift 2 ;;
      --dry-run) dry_run=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) die "unknown option for $mode: $1" ;;
    esac
  done

  if [[ -z "$target_dir" ]]; then
    target_dir="$root/target-$mode"
  fi

  # shellcheck source=tools/sdk.sh
  source "$root/tools/sdk.sh"
  if (( ! dry_run )) && ! sdk_ready "$sdk"; then
    die "missing or incomplete MSVC SDK at $sdk (run $root/setup.sh sdk)"
  fi

  local extra_rustflags=""
  if [[ "$mode" == "pgo-gen" ]]; then
    if [[ -z "$win_profile_dir" ]]; then
      win_profile_dir=$(to_wine_path "$profile_dir")
    fi
    (( dry_run )) || mkdir -p "$profile_dir"
    extra_rustflags="--cfg victory_pgo_gen -Cprofile-generate=$win_profile_dir"
  else
    if (( ! dry_run )) && [[ ! -f "$profdata" ]]; then
      die "merged profile not found: $profdata (run pgo-merge first)"
    fi
    extra_rustflags="-Cprofile-use=$profdata -Cllvm-args=-pgo-warn-missing-function"
  fi

  local cflags="--target=x86_64-pc-windows-msvc -Wno-unused-command-line-argument -fuse-ld=lld-link -winsysroot $sdk"
  local rustflags="-C target-cpu=$target_cpu -Clink-arg=/winsysroot:$sdk $extra_rustflags"

  run_cmd env -C "$root" \
    CARGO_BUILD_TARGET=x86_64-pc-windows-msvc \
    CARGO_TARGET_DIR="$target_dir" \
    CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link \
    CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="$rustflags" \
    CC_x86_64_pc_windows_msvc=clang-cl \
    CXX_x86_64_pc_windows_msvc=clang-cl \
    AR_x86_64_pc_windows_msvc=llvm-lib \
    CFLAGS_x86_64_pc_windows_msvc="$cflags" \
    CXXFLAGS_x86_64_pc_windows_msvc="$cflags" \
    CARGO_PROFILE_RELEASE_LTO="$lto" \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS="$cgu" \
    cargo build --locked --release -j "$jobs" -p victory

  local bin="$target_dir/x86_64-pc-windows-msvc/release/victory.exe"
  echo "Built: $bin"
  if [[ "$mode" == "pgo-gen" ]]; then
    echo "Next: run a training route with:"
    echo "  LLVM_PROFILE_FILE='${win_profile_dir}\\victory_%p.profraw' VICTORY_BENCH_ROUTE=drive VICTORY_BENCH_MINUTES=2"
  fi
}

cmd_pgo_merge() {
  local profile_dir="$root/local/pgo/raw"
  local profdata="$root/local/pgo/merged.profdata"
  local llvm_profdata=""

  while (( $# > 0 )); do
    case "$1" in
      --profile-dir) profile_dir=$(abs_path "$2"); shift 2 ;;
      --profdata) profdata=$(abs_path "$2"); shift 2 ;;
      --llvm-profdata) llvm_profdata="$2"; shift 2 ;;
      --dry-run) dry_run=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) die "unknown option for pgo-merge: $1" ;;
    esac
  done

  local bin
  bin=$(find_llvm_profdata "$llvm_profdata")
  local raw_files=()
  if [[ -d "$profile_dir" ]]; then
    while IFS= read -r -d '' f; do
      raw_files+=("$f")
    done < <(find "$profile_dir" -maxdepth 1 -type f -name '*.profraw' -print0 | sort -z)
  fi
  if (( ${#raw_files[@]} == 0 )); then
    if (( dry_run )); then
      raw_files=("$profile_dir/victory.profraw")
    else
      die "no *.profraw files found in $profile_dir"
    fi
  fi

  (( dry_run )) || mkdir -p "$(dirname "$profdata")"
  run_cmd "$bin" merge -o "$profdata" "${raw_files[@]}"
  run_cmd "$bin" show --topn=10 "$profdata"
}

cmd_bolt_mesa() {
  local mesa_src="$root/deps/mesa"
  local out_dir="$root/local/bolt"
  local incumbent_so="$root/deps/mesa-inst/lib/libvulkan_radeon.so"
  local radv_build_id=""
  local jobs
  jobs=$(nproc)

  while (( $# > 0 )); do
    case "$1" in
      --mesa-src) mesa_src=$(abs_path "$2"); shift 2 ;;
      --out-dir) out_dir=$(abs_path "$2"); shift 2 ;;
      --incumbent-so) incumbent_so=$(abs_path "$2"); shift 2 ;;
      --radv-build-id) radv_build_id="$2"; shift 2 ;;
      --jobs) jobs="$2"; shift 2 ;;
      --dry-run) dry_run=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) die "unknown option for bolt-mesa: $1" ;;
    esac
  done

  if [[ -z "$radv_build_id" ]]; then
    if (( dry_run )) && [[ ! -f "$incumbent_so" ]]; then
      radv_build_id="<incumbent_gnu_build_id>"
    else
      radv_build_id=$(extract_gnu_build_id "$incumbent_so")
    fi
  fi
  echo "Preserving radv-build-id: $radv_build_id"

  local meson_bin="meson"
  if [[ -x "$root/deps/venv/bin/meson" ]]; then
    meson_bin="$root/deps/venv/bin/meson"
  elif (( ! dry_run )) && ! command -v meson >/dev/null 2>&1; then
    die "meson not found (run ./setup.sh mesa first)"
  fi

  if (( ! dry_run )) && [[ ! -d "$mesa_src" ]]; then
    die "Mesa source tree not found at $mesa_src (run ./setup.sh mesa first)"
  fi

  local build_dir="$out_dir/mesa-build"
  local prefix="$out_dir/mesa-prebolt"

  if [[ ! -f "$build_dir/build.ninja" ]]; then
    run_cmd "$meson_bin" setup "$build_dir" "$mesa_src" \
      --prefix="$prefix" \
      --libdir=lib \
      --buildtype=release \
      -Db_ndebug=true \
      -Dvulkan-drivers=amd \
      -Dgallium-drivers= \
      -Dplatforms=x11,wayland \
      -Dllvm=disabled \
      -Dgles1=disabled \
      -Dgles2=disabled \
      -Dopengl=false \
      -Dgbm=disabled \
      -Dglx=disabled \
      -Degl=disabled \
      -Dvideo-codecs= \
      -Dvulkan-layers= \
      -Dtools= \
      "-Dradv-build-id=$radv_build_id" \
      -Dstrip=false \
      -Db_lto=false \
      -Dc_link_args=-Wl,--emit-relocs \
      -Dcpp_link_args=-Wl,--emit-relocs
  fi

  run_cmd "$meson_bin" compile -C "$build_dir" -j "$jobs"
  run_cmd "$meson_bin" install -C "$build_dir"

  local prebolt_so="$prefix/lib/libvulkan_radeon.so"
  local installed_icd="$prefix/share/vulkan/icd.d/radeon_icd.x86_64.json"
  local api_ver
  api_ver=$(detect_icd_api_version "$installed_icd")
  local prebolt_icd="$out_dir/radeon_icd.prebolt.json"
  write_icd_json "$prebolt_icd" "$prebolt_so" "$api_ver"

  if (( ! dry_run )); then
    readelf -S "$prebolt_so" | grep -q '\.rela\.text' || die ".rela.text missing in $prebolt_so"
    grep -a -q "$radv_build_id" "$prebolt_so" || die "radv-build-id $radv_build_id not found in $prebolt_so"
  fi

  echo "Pre-BOLT RADV ready: $prebolt_so"
  echo "ICD JSON: $prebolt_icd"
  echo "Next: launch with VK_DRIVER_FILES='$prebolt_icd' and record LBR perf:"
  echo "  sudo perf record -e cycles:u -j any,u -F 1000 -m 4M --proc-map-timeout=15000 -o '$out_dir/radv_lbr.perf.data' -p \"\$VPID\" -- sleep 45"
}

cmd_bolt_optimize() {
  local out_dir="$root/local/bolt"
  local prebolt_so=""
  local perf_data=""
  local radv_build_id=""

  while (( $# > 0 )); do
    case "$1" in
      --out-dir) out_dir=$(abs_path "$2"); shift 2 ;;
      --prebolt-so) prebolt_so=$(abs_path "$2"); shift 2 ;;
      --perf-data) perf_data=$(abs_path "$2"); shift 2 ;;
      --radv-build-id) radv_build_id="$2"; shift 2 ;;
      --dry-run) dry_run=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) die "unknown option for bolt-optimize: $1" ;;
    esac
  done

  if [[ -z "$prebolt_so" ]]; then
    prebolt_so="$out_dir/mesa-prebolt/lib/libvulkan_radeon.so"
  fi
  if [[ -z "$perf_data" ]]; then
    perf_data="$out_dir/radv_lbr.perf.data"
  fi

  if (( ! dry_run )); then
    command -v perf2bolt >/dev/null 2>&1 || die "perf2bolt not found in PATH"
    command -v llvm-bolt >/dev/null 2>&1 || die "llvm-bolt not found in PATH"
    [[ -f "$prebolt_so" ]] || die "pre-BOLT library not found: $prebolt_so"
    [[ -f "$perf_data" ]] || die "perf data not found: $perf_data"
  fi

  local fdata="$out_dir/radv.fdata"
  local bolted_so="$out_dir/libvulkan_radeon.bolted.so"

  run_cmd perf2bolt --strict=false "$prebolt_so" "-p=$perf_data" -o "$fdata"
  # Deliberately omit -use-gnu-stack so PT_GNU_STACK stays non-executable for glibc dlopen.
  run_cmd llvm-bolt "$prebolt_so" \
    -o "$bolted_so" \
    "-data=$fdata" \
    -reorder-blocks=ext-tsp \
    -reorder-functions=cdsort \
    -split-functions \
    -split-all-cold \
    -icf=all \
    -dyno-stats

  if (( ! dry_run )) && [[ -n "$radv_build_id" ]]; then
    grep -a -q "$radv_build_id" "$bolted_so" || die "radv-build-id $radv_build_id missing in $bolted_so"
  fi

  local prebolt_icd="$out_dir/radeon_icd.prebolt.json"
  local api_ver
  api_ver=$(detect_icd_api_version "$prebolt_icd")
  local bolted_icd="$out_dir/radeon_icd.bolted.json"
  write_icd_json "$bolted_icd" "$bolted_so" "$api_ver"

  echo "BOLT-optimized RADV ready: $bolted_so"
  echo "ICD JSON: $bolted_icd"
  echo "Launch with: VK_DRIVER_FILES='$bolted_icd' ./run.sh"
}

if (( $# == 0 )); then
  usage
  exit 1
fi

subcmd="$1"
shift
case "$subcmd" in
  pgo-gen|pgo-use) cmd_pgo_build "$subcmd" "$@" ;;
  pgo-merge)       cmd_pgo_merge "$@" ;;
  bolt-mesa)       cmd_bolt_mesa "$@" ;;
  bolt-optimize)   cmd_bolt_optimize "$@" ;;
  -h|--help|help)  usage ;;
  *)               die "unknown subcommand: $subcmd (try --help)" ;;
esac
