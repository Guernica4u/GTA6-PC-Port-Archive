#!/usr/bin/env bash
# One-time container setup, run by the devcontainer postCreateCommand as the
# container user (not root).
#
# The image carries everything `setup.sh` and `build.sh` look for; what is left
# is per-container state: the Rust toolchain `rust-toolchain.toml` names with
# its Windows target. This script also runs `setup.sh`'s own precondition checks
# against the image, so a missing tool shows up here and not ten minutes into a
# Mesa build.
#
# Re-running it is safe.
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${repo_root}"

export PATH="${CARGO_HOME:-${HOME}/.cargo}/bin:/usr/local/cargo/bin:${PATH}"
sudo=""
[[ "$(id -u)" == "0" ]] || sudo="sudo"

say() { printf '== %s\n' "$*"; }
fail() { printf 'DEVCONTAINER: %s\n' "$*" >&2; exit 1; }

# --- Rust --------------------------------------------------------------------
# The rust feature installs its toolchain as root; hand the trees to this user
# so rustup and cargo can write (rust-toolchain.toml then has what it names).
# Avoid recursing into mounted registry/git cache volumes unless non-writable.
${sudo} chown "$(id -u):$(id -g)" /usr/local/cargo 2>/dev/null || true
for dir in /usr/local/cargo/bin /usr/local/cargo/registry /usr/local/cargo/git /usr/local/rustup; do
  if [[ -e "${dir}" && ! -w "${dir}" ]]; then
    ${sudo} chown -R "$(id -u):$(id -g)" "${dir}" 2>/dev/null || true
  fi
done
toolchain="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)"
targets="$(sed -n 's/^targets *= *\[\(.*\)\]/\1/p' rust-toolchain.toml | tr -d ' "' | tr ',' ' ')"
components="$(sed -n 's/^components *= *\[\(.*\)\]/\1/p' rust-toolchain.toml | tr -d ' "' | tr ',' ' ')"
[[ -n "${toolchain}" ]] || fail "no channel in rust-toolchain.toml"

args=(--profile minimal)
for target in ${targets}; do args+=(--target "${target}"); done
for component in ${components}; do args+=(--component "${component}"); done
say "Rust ${toolchain} (rust-toolchain.toml)"
rustup toolchain install "${toolchain}" "${args[@]}" || fail "rustup could not install Rust ${toolchain}"
rustup default "${toolchain}" >/dev/null

# The feature's pin and the toolchain file are the same number said twice; if a
# Rust bump changes one of them, this is where it is noticed rather than in a
# build that behaves like the old compiler.
pin="$(sed -n 's/^ *"version": "\([0-9][0-9.]*\)",/\1/p' .devcontainer/devcontainer.json | head -1)"
if [[ -n "${pin}" && "${pin}" != "${toolchain}" ]]; then
  say "note: devcontainer.json's rust feature pins ${pin}, rust-toolchain.toml says ${toolchain}"
  say "      the toolchain file wins; change both in the same commit"
fi

# --- caches ------------------------------------------------------------------
# The named volumes are mounted over directories the image filled, and a fresh
# volume starts root-owned, so hand them to this user before cargo writes there.
for dir in "${SCCACHE_DIR:-${HOME}/.cache/sccache}"; do
  [[ -d "${dir}" ]] || ${sudo} mkdir -p "${dir}" 2>/dev/null || true
  [[ -w "${dir}" ]] || ${sudo} chown -R "$(id -u):$(id -g)" "${dir}" 2>/dev/null || true
done
if command -v sccache >/dev/null; then
  say "sccache: $(sccache --version | head -1) (${SCCACHE_DIR:-${HOME}/.cache/sccache})"
fi

# Fetching here means the first build is compilation only; a machine without a
# network still gets an image that builds what it already has.
say "fetching the crates Cargo.lock names"
cargo fetch --locked || cargo fetch || say "note: cargo fetch failed (offline?); the build fetches what it needs"

# --- setup.sh's preconditions ------------------------------------------------
# docs/BUILD.md lists these; the loop is setup.sh's own list, so the container is
# checked against the project rather than against a guess.
echo
missing=()
for tool in git curl unzip tar xz python3 pkg-config ninja glslangValidator \
            clang-cl lld-link llvm-lib x86_64-w64-mingw32-gcc x86_64-w64-mingw32-g++ \
            x86_64-w64-mingw32-strip widl cargo make flex bison unshare; do
  command -v "${tool}" >/dev/null || missing+=("${tool}")
done
pkg_missing=()
for package in "libdrm >= 2.4.133" "libdrm_amdgpu >= 2.4.133" xcb xcb-randr x11-xcb \
               "xcb-dri3 >= 1.13" "xcb-present >= 1.13" xcb-shm xcb-sync "xshmfence >= 1.1" xcb-xfixes \
               "xrandr >= 1.3" "wayland-client >= 1.18" "wayland-server >= 1.18" \
               "wayland-protocols >= 1.49"; do
  pkg-config --exists "${package}" 2>/dev/null || pkg_missing+=("${package}")
done
(( ${#missing[@]} == 0 )) || fail "not in the image: ${missing[*]}"
(( ${#pkg_missing[@]} == 0 )) || fail "not in the image (pkg-config): ${pkg_missing[*]}"

say "tools: $(clang-cl --version | head -1), $(lld-link --version), Rust $(rustc --version | cut -d' ' -f2)"
say "Mesa's dependencies: libdrm $(pkg-config --modversion libdrm), wayland-protocols $(pkg-config --modversion wayland-protocols)"

# --- what this container cannot do -------------------------------------------
# Two of the tools setup.sh checks for are only about RUNNING the game, and a
# container has neither: wine (the Wine that plays, or a Wine to build lifetimes
# into) and a user systemd (build.sh and run.sh put work under systemd-run
# --scope to cap its memory). /usr/local/bin has a stand-in for each; it says so
# when something that actually needs the real one calls it.
for stub in systemd-run wine; do
  if head -3 "/usr/local/bin/${stub}" 2>/dev/null | grep -q 'devcontainer stand-in'; then
    say "${stub}: a stand-in (see /usr/local/bin/${stub}): ${stub} is a run-time tool"
  fi
done

echo
say "build everything with: ./setup.sh sdk dlls mesa vkd3d victory"
echo "   then prefix Windows-target cargo commands with ./.devcontainer/env.sh:"
echo "     ./.devcontainer/env.sh cargo check -p victory-gpu --tests"
echo "   (host tools like \`cargo xtask policy\` work directly without env.sh;"
echo "    wine, prefix, fsr4 and playing itself stay on the host: deps/mesa-inst and"
echo "    target/ arrive there through the bind mount; ./.devcontainer/play.sh runs a"
echo "    play session in a container instead, see .devcontainer/README.md)"
if compgen -G '/dev/dri/renderD*' >/dev/null; then
  say "render nodes: $(ls /dev/dri | tr '\n' ' ')"
else
  say "no /dev/dri in here (the driver still builds; only vulkaninfo needs it)"
fi
