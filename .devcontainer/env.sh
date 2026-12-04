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
# `devcontainer.json` already sets the tool overrides that never depend on the
# checkout (`CC_…`, `CXX_…`, `AR_…`, `CARGO_TARGET_…_LINKER`). What is left
# is `CARGO_BUILD_TARGET` and the sysroot, which lives in the checkout, so it
# is decided here. Keeping `CARGO_BUILD_TARGET` out of `containerEnv` lets
# host-target commands (`cargo xtask policy`, `.githooks/pre-commit`, host
# tests) work without flags in normal shells.
#
# Sourcing it works too (`. .devcontainer/env.sh`): with no arguments it sets
# the variables and returns, restoring the caller's shell options rather than
# leaving `set -euo pipefail` active.
_devcontainer_sourced=0
if [ "${BASH_SOURCE[0]}" != "$0" ]; then
    _devcontainer_sourced=1
    _devcontainer_old_opts="$(set +o)"
fi
set -euo pipefail

_devcontainer_restore_opts() {
    if (( _devcontainer_sourced )); then
        eval "${_devcontainer_old_opts}"
        unset _devcontainer_old_opts
    fi
    unset _devcontainer_sourced
}

_devcontainer_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
_devcontainer_sdk="${MSVC_SYSROOT:-${_devcontainer_root}/deps/msvc}"

_say() { printf 'env.sh: %s\n' "$*" >&2; }

# setup.sh's own test, so "the sysroot is there" means the same thing in both.
if [ ! -d "${_devcontainer_sdk}/VC" ]; then
    _say "no MSVC sysroot at ${_devcontainer_sdk}"
    _say "run ./setup.sh sdk in the checkout first (about 700 MB, once)"
    unset -f _say
    unset _devcontainer_root _devcontainer_sdk
    if (( _devcontainer_sourced )); then
        _devcontainer_restore_opts
        unset -f _devcontainer_restore_opts
        return 1
    fi
    exit 1
fi

# cargo and cc split RUSTFLAGS/CFLAGS on whitespace, so mirror build.sh's
# space-free alias when the checkout path contains whitespace.
if [[ "${_devcontainer_sdk}" == *[[:space:]]* ]]; then
    _devcontainer_link="${XDG_CACHE_HOME:-${HOME}/.cache}/victory-msvc-$(printf %s "${_devcontainer_sdk}" | sha1sum | cut -c1-8)"
    if [[ "${_devcontainer_link}" == *[[:space:]]* ]]; then
        _say "path to sdk contains spaces and no space-free alias is possible: ${_devcontainer_sdk}"
        unset -f _say
        unset _devcontainer_root _devcontainer_sdk _devcontainer_link
        if (( _devcontainer_sourced )); then
            _devcontainer_restore_opts
            unset -f _devcontainer_restore_opts
            return 1
        fi
        exit 1
    fi
    mkdir -p "$(dirname "${_devcontainer_link}")"
    ln -sfn "${_devcontainer_sdk}" "${_devcontainer_link}"
    _devcontainer_sdk="${_devcontainer_link}"
    unset _devcontainer_link
fi

# The rust feature installs into /usr/local/cargo, which the devcontainer CLI puts
# on PATH and a bare `podman run` does not; the environment a cargo command needs
# includes the cargo that is there.
_devcontainer_cargo_bin="${CARGO_HOME:-${HOME}/.cargo}/bin"
case ":${PATH}:" in
    *":${_devcontainer_cargo_bin}:"*) ;;
    *) export PATH="${_devcontainer_cargo_bin}:${PATH}" ;;
esac
case ":${PATH}:" in
    *":/usr/local/cargo/bin:"*) ;;
    *) export PATH="/usr/local/cargo/bin:${PATH}" ;;
esac
unset _devcontainer_cargo_bin

# The target's own flags, not RUSTFLAGS: a host-target build (`cargo xtask` or
# host tests with `--target x86_64-unknown-linux-gnu` / `CARGO_BUILD_TARGET=`)
# in the same shell keeps working.
export CARGO_BUILD_TARGET="${CARGO_BUILD_TARGET:-x86_64-pc-windows-msvc}"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER:-lld-link}"
case " ${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS:-} " in
    *" /winsysroot:"*|*"-Clink-arg=/winsysroot:"*) ;;
    *) export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS:+${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS} }-C target-cpu=x86-64-v3 -Clink-arg=/winsysroot:${_devcontainer_sdk}" ;;
esac
export CC_x86_64_pc_windows_msvc="${CC_x86_64_pc_windows_msvc:-clang-cl}"
export CXX_x86_64_pc_windows_msvc="${CXX_x86_64_pc_windows_msvc:-clang-cl}"
export AR_x86_64_pc_windows_msvc="${AR_x86_64_pc_windows_msvc:-llvm-lib}"
export CFLAGS_x86_64_pc_windows_msvc="${CFLAGS_x86_64_pc_windows_msvc:---target=x86_64-pc-windows-msvc -Wno-unused-command-line-argument -fuse-ld=lld-link -winsysroot ${_devcontainer_sdk}}"
export CXXFLAGS_x86_64_pc_windows_msvc="${CXXFLAGS_x86_64_pc_windows_msvc:-${CFLAGS_x86_64_pc_windows_msvc}}"

unset -f _say
unset _devcontainer_root _devcontainer_sdk
_devcontainer_restore_opts
unset -f _devcontainer_restore_opts

(( $# == 0 )) || exec "$@"
