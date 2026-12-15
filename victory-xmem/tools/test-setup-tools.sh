#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
deps=$(mktemp -d)
trap 'rm -rf "$deps"' EXIT
mkdir -p "$deps/venv/bin"
printf '#!/bin/sh\nexit 0\n' > "$deps/venv/bin/meson"
chmod +x "$deps/venv/bin/meson"

# load only the preflight function, not the installer
source <(sed -n '/^step_tools() {$/,/^}$/p' "$root/setup.sh")
find_clang_cl() { return 0; }
PROTON_DIR=mock
widl_name=widl
bad_pc=0

command() {
  if [ "$1" = -v ]; then
    case "$2" in
      widl|widl-stable|x86_64-w64-mingw32-widl) [ "$2" = "$widl_name" ];;
      *) return 0;;
    esac
  else
    builtin command "$@"
  fi
}

pkg-config() {
  case "$1:$2" in
    '--exists:wayland-protocols >= 1.49'|'--exists:xcb-dri3 >= 1.13') [ "$bad_pc" = 0 ];;
    '--modversion:wayland-protocols') echo 1.47;;
    '--modversion:xcb-dri3') return 1;;
    *) return 0;;
  esac
}

for widl_name in widl widl-stable x86_64-w64-mingw32-widl; do
  (step_tools mesa)
done
widl_name=missing
if output=$(step_tools mesa 2>&1); then
  echo "missing WIDL incorrectly accepted" >&2
  exit 1
fi
grep -q 'install first: widl' <<<"$output"
grep -q 'executable names' <<<"$output"

widl_name=x86_64-w64-mingw32-widl
bad_pc=1
if output=$(step_tools mesa 2>&1); then
  echo "missing or outdated packages incorrectly accepted" >&2
  exit 1
fi
grep -q 'wayland-protocols >= 1.49 (installed: 1.47; does not satisfy requirement)' <<<"$output"
grep -q 'xcb-dri3 >= 1.13 (not found by pkg-config)' <<<"$output"
# a non-Mesa step does not require the Mesa packages
(step_tools sdk)
grep -q 'libxcb-dri3-dev' <<<"$output"
grep -q 'Fedora Distrobox' <<<"$output"

# ~/.cargo/bin is added to PATH automatically in non-login shells (e.g. distrobox)
# and Fedora's rustup-init is bootstrapped non-interactively (#1174).
(
  unset -f command
  mkdir_bin=$(command -v mkdir)
  chmod_bin=$(command -v chmod)
  fake_bin="$deps/fake-bin"
  fake_cargo="$deps/fake-cargo"
  "$mkdir_bin" -p "$fake_bin" "$fake_cargo/bin"
  for tool in git curl unzip tar xz python3 pkg-config ninja glslangValidator \
              clang-cl lld-link llvm-lib x86_64-w64-mingw32-gcc x86_64-w64-mingw32-g++ \
              x86_64-w64-mingw32-strip make flex bison systemd-run unshare widl; do
    printf '#!/bin/sh\nexit 0\n' > "$fake_bin/$tool"
    "$chmod_bin" +x "$fake_bin/$tool"
  done
  # Case A: rustup/cargo already exist under CARGO_HOME/bin (off initial PATH).
  printf '#!/bin/sh\nexit 0\n' > "$fake_cargo/bin/rustup"
  printf '#!/bin/sh\nexit 0\n' > "$fake_cargo/bin/cargo"
  "$chmod_bin" +x "$fake_cargo/bin/rustup" "$fake_cargo/bin/cargo"
  (PATH="$fake_bin" CARGO_HOME="$fake_cargo" step_tools sdk)

  # Case B: only rustup-init exists; step_tools runs it with -y --default-toolchain none.
  rm -rf "$fake_cargo"
  cat > "$fake_bin/rustup-init" <<EOF
#!/bin/sh
set -e
"$mkdir_bin" -p "\$CARGO_HOME/bin"
printf '%s\n' "\$*" > "\$CARGO_HOME/init-args.txt"
printf '#!/bin/sh\nexit 0\n' > "\$CARGO_HOME/bin/rustup"
printf '#!/bin/sh\nexit 0\n' > "\$CARGO_HOME/bin/cargo"
"$chmod_bin" +x "\$CARGO_HOME/bin/rustup" "\$CARGO_HOME/bin/cargo"
EOF
  "$chmod_bin" +x "$fake_bin/rustup-init"
  (PATH="$fake_bin" CARGO_HOME="$fake_cargo" step_tools sdk >/dev/null)
  grep -Fq -- '-y --default-toolchain none' "$fake_cargo/init-args.txt"

  # Case C: if rustup-init fails, step_tools falls back to the actionable error.
  rm -rf "$fake_cargo"
  printf '#!/bin/sh\nexit 1\n' > "$fake_bin/rustup-init"
  "$chmod_bin" +x "$fake_bin/rustup-init"
  if out=$(PATH="$fake_bin" CARGO_HOME="$fake_cargo" step_tools sdk 2>&1); then
    echo "failed rustup-init was incorrectly accepted" >&2
    exit 1
  fi
  grep -Fq 'rustup is installed but not set up: run rustup-init once' <<<"$out"
)

# Host-only lightweight steps (prefix/fsr4/xess/xefg/apex-nr/dlls) do not require build tools.
(
  find_clang_cl() { return 1; }
  command() {
    if [ "$1" = -v ]; then
      case "$2" in
        curl|xz|unzip|tar) return 0;;
        *) return 1;;
      esac
    else
      builtin command "$@"
    fi
  }
  step_tools prefix
  step_tools fsr4
  step_tools xess
  step_tools xefg
  step_tools apex-nr
  step_tools dlls
)

echo "setup dependency checks passed"
