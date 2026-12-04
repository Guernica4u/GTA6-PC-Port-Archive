#!/usr/bin/env bash
# The environment a Windows-target cargo command needs, in one place.
#
#   ./.devcontainer/env.sh cargo check -p victory-gpu --tests
#   ./.devcontainer/env.sh cargo clippy -p victory-loader --all-targets
#   ./.devcontainer/env.sh bash                      # a shell that has it
#
# Rust's MSVC target is a cross target: `cargo build --target
# x86_64-pc-windows-msvc` needs a linker (lld-link), an archiver (llvm-lib) and
# a C compiler (clang-cl) that can find the MSVC headers and libraries, which on
# this project come from `setup.sh sdk` into deps/msvc. Each of those is one
# environment variable, and each one is easy to forget: forgetting
# `-Clink-arg=/winsysroot:` is how a build fails later with
# `failed to find tool "ml64.exe"`, from a crate's build script, in a step that
# has nothing to do with the file being edited.
#
# `devcontainer.json` already sets the three that never depend on the checkout
# (`CC_…`, `CXX_…`, `AR_…`, the target, the shared target directory). What is
# left is the sysroot, which lives in the checkout, so it is decided here.
#
# Sourcing it works too (`. .devcontainer/env.sh`): with no arguments it sets
# the variables and returns, so `set -u` in a caller is respected rather than
# fought.
set -euo pipefail

_devcontainer_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
_devcontainer_sdk="${MSVC_SYSROOT:-${_devcontainer_root}/deps/msvc}"

_say() { printf 'env.sh: %s\n' "$*" >&2; }

# setup.sh's own test, so "the sysroot is there" means the same thing in both.
if [ ! -d "${_devcontainer_sdk}/VC" ]; then
    _say "no MSVC sysroot at ${_devcontainer_sdk}"
    _say "run ./setup.sh sdk in the checkout first (about 700 MB, once)"
    if [ "${BASH_SOURCE[0]}" != "$0" ]; then return 1; else exit 1; fi
fi

# The rust feature installs into /usr/local/cargo, which the devcontainer CLI puts
# on PATH and a bare `podman run` does not; the environment a cargo command needs
# includes the cargo that is there.
export PATH="/usr/local/cargo/bin:${CARGO_HOME:-${HOME}/.cargo}/bin:${PATH}"

# The target's own flags, not RUSTFLAGS: a host-target build (a host-side test,
# a `cargo xtask run`) in the same shell keeps working.
export CARGO_BUILD_TARGET="${CARGO_BUILD_TARGET:-x86_64-pc-windows-msvc}"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER:-lld-link}"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS:-} -C target-cpu=x86-64-v3 -Clink-arg=/winsysroot:${_devcontainer_sdk}"
export CC_x86_64_pc_windows_msvc="${CC_x86_64_pc_windows_msvc:-clang-cl}"
export CXX_x86_64_pc_windows_msvc="${CXX_x86_64_pc_windows_msvc:-clang-cl}"
export AR_x86_64_pc_windows_msvc="${AR_x86_64_pc_windows_msvc:-llvm-lib}"
export CFLAGS_x86_64_pc_windows_msvc="${CFLAGS_x86_64_pc_windows_msvc:---target=x86_64-pc-windows-msvc -Wno-unused-command-line-argument -fuse-ld=lld-link -winsysroot ${_devcontainer_sdk}}"
export CXXFLAGS_x86_64_pc_windows_msvc="${CXXFLAGS_x86_64_pc_windows_msvc:-${CFLAGS_x86_64_pc_windows_msvc}}"

unset -f _say
unset _devcontainer_root _devcontainer_sdk

(( $# == 0 )) || exec "$@"
