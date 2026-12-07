#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
SCRIPT_PATH="$SCRIPT_DIR/$(basename "${BASH_SOURCE[0]}")"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/common.sh"

REPO_ROOT="$(larp_repo_root)"
larp_load_config "$REPO_ROOT"

CHECK_ONLY=0
SKIP_D3DCOMPILER=0
FORCE_D3DCOMPILER=0
DLSS_SOURCE_ARG=""

usage() {
  cat <<'EOF'
Usage: linux/setup.sh [options]

Prepare runtime directories, Proton prefix, native d3dcompiler_47.dll (for ray tracing),
and optional NVIDIA DLSS symlinks outside the larp repository.

Options:
  --check              Check current Linux setup status without modifying anything
  --dlss-dir <dir>     Copy/symlink user-provided nvngx_dlss.dll from <dir>
  --skip-d3dcompiler   Skip winetricks installation of native d3dcompiler_47.dll
  --force-d3dcompiler  Reinstall native d3dcompiler_47.dll via winetricks even if present
  -h, --help           Show this help message
EOF
}

ORIG_ARGS=("$@")
while [[ $# -gt 0 ]]; do
  case "$1" in
    --check)
      CHECK_ONLY=1
      shift
      ;;
    --dlss-dir)
      if [[ $# -lt 2 ]]; then
        printf 'error: --dlss-dir requires a directory argument.\n' >&2
        exit 1
      fi
      DLSS_SOURCE_ARG="$2"
      shift 2
      ;;
    --skip-d3dcompiler)
      SKIP_D3DCOMPILER=1
      shift
      ;;
    --force-d3dcompiler)
      FORCE_D3DCOMPILER=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'error: unknown option: %s\n' "$1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

GPU_VENDOR="$(larp_detect_gpu)"
PROTON_DIR="$(larp_find_proton || true)"
RELEASE_DLSS_DIR="$REPO_ROOT/bin/dlss"

# Prints <release> when the DLSS link $1 points to <release>/bin/dlss/<its own name> and <release> is a
# larp release (it has linux/setup.sh), i.e. a link setup made to a release's copy. Fails otherwise.
dlss_link_release() {
  local link="$1" target
  [[ -L "$link" ]] || return 1
  target="$(readlink "$link")"
  [[ "$target" == /*"/bin/dlss/${link##*/}" && -f "${target%/bin/dlss/*}/linux/setup.sh" ]] || return 1
  printf '%s\n' "${target%/bin/dlss/*}"
}

# True when the DLSS link $1 is one setup made to a release's copy: dlss_link_release, or, when the
# link no longer resolves, any <dir>/bin/dlss/<its own name> (that release deleted or moved since).
# A link to elsewhere that does not resolve is the user's own (on a drive not mounted, say).
dlss_link_to_release() {
  if [[ -e "$1" ]]; then
    dlss_link_release "$1" >/dev/null
  else
    [[ -L "$1" && "$(readlink "$1")" == /*"/bin/dlss/${1##*/}" ]]
  fi
}

# Warns when the DLSS link $1 does not resolve, as setup keeps it.
warn_unresolved_dlss() {
  [[ -L "$1" && ! -e "$1" ]] || return 0
  printf 'warning: %s links to %s, which does not exist; kept as your own (mount its drive, or delete the link and run setup again for this release'\''s copy)\n' "$1" "$(readlink "$1")" >&2
}

# Links this release's bin/dlss copy of DLL $1 unless the link already points to it.
link_release_dlss() {
  local src
  src="$(larp_abspath "$RELEASE_DLSS_DIR/$1")"
  [[ "$LARP_LINUX_DLSS_DIR/$1" -ef "$src" ]] && return 0
  ln -sfn "$src" "$LARP_LINUX_DLSS_DIR/$1"
  printf 'Linked %s -> %s\n' "$LARP_LINUX_DLSS_DIR/$1" "$src"
}

if [[ "$CHECK_ONLY" -eq 1 ]]; then
  printf 'larp Linux setup check\n'
  printf '  repo:        %s\n' "$REPO_ROOT"
  printf '  data dir:    %s\n' "$LARP_LINUX_DATA"
  printf '  cache dir:   %s\n' "$LARP_LINUX_CACHE"
  printf '  wineprefix:  %s\n' "$WINEPREFIX"
  printf '  gpu:         %s\n' "$GPU_VENDOR"
  printf '  proton:      %s\n' "${PROTON_DIR:-MISSING}"
  printf '  umu-run:     %s\n' "$(command -v umu-run || echo MISSING)"
  printf '  winetricks:  %s\n' "$(command -v winetricks || echo MISSING)"
  if [[ -f "$WINEPREFIX/pfx/system.reg" ]]; then
    printf '  prefix init: yes\n'
  else
    printf '  prefix init: no\n'
  fi
  if larp_has_old_d3dcompiler; then
    printf '  d3dcompiler: outdated 2013 version (run setup to upgrade)\n'
  elif larp_has_native_d3dcompiler; then
    printf '  d3dcompiler: native d3dcompiler_47.dll present (version not checked)\n'
  else
    printf '  d3dcompiler: missing or Wine builtin (host ray tracing disabled)\n'
  fi
  if [[ "$GPU_VENDOR" == "nvidia" ]]; then
    for dll in nvngx_dlss.dll nvngx_dlssg.dll nvngx_dlssd.dll; do
      link="$LARP_LINUX_DLSS_DIR/$dll"
      if [[ -L "$link" && ! -e "$link" ]] && dlss_link_to_release "$link"; then
        printf '  %s: link to a release that is gone (%s -> %s); running setup links this release'\''s copy\n' "$dll" "$link" "$(readlink "$link")"
      elif [[ -L "$link" && ! -e "$link" ]]; then
        printf '  %s: link to a missing file (%s -> %s); setup keeps it as your own\n' "$dll" "$link" "$(readlink "$link")"
      elif [[ ! -e "$link" ]]; then
        printf '  %s: missing in %s\n' "$dll" "$LARP_LINUX_DLSS_DIR"
      elif [[ -L "$link" ]]; then
        printf '  %s: present (%s -> %s)\n' "$dll" "$link" "$(readlink "$link")"
      else
        printf '  %s: present (%s)\n' "$dll" "$link"
      fi
      release="$(dlss_link_release "$link" || true)"
      if [[ -n "$release" && ! "$release" -ef "$REPO_ROOT" ]]; then
        printf '  warning: %s comes from another release (%s); running setup links this release'\''s copy\n' "$dll" "$release"
      fi
    done
  fi
  exit 0
fi

missing_tools=()
if ! command -v umu-run >/dev/null 2>&1; then
  missing_tools+=(umu-run)
fi
if [[ "$SKIP_D3DCOMPILER" -eq 0 ]] && ! command -v winetricks >/dev/null 2>&1; then
  missing_tools+=(winetricks)
fi

if [[ "${#missing_tools[@]}" -gt 0 ]]; then
  larp_reexec_in_nix "$REPO_ROOT" "$SCRIPT_PATH" "${ORIG_ARGS[@]}" || true
  printf 'error: missing required runtime tool(s): %s\n' "${missing_tools[*]}" >&2
  printf 'Install them with your package manager or run: nix develop "path:%s"\n' "$REPO_ROOT" >&2
  exit 1
fi

if [[ -z "$PROTON_DIR" ]]; then
  printf 'error: no Steam Proton installation found.\n' >&2
  printf 'Install Proton Experimental via Steam, or set PROTONPATH=/path/to/proton.\n' >&2
  exit 1
fi

mkdir -p \
  "$LARP_LINUX_DATA/data" \
  "$LARP_LINUX_DLSS_DIR" \
  "$WINEPREFIX" \
  "$LARP_LINUX_CACHE/gl-shader-cache" \
  "$LARP_LINUX_CACHE/dstorage" \
  "$LARP_LINUX_CACHE/images" \
  "$LARP_LINUX_CACHE/pipelines" \
  "$LARP_LINUX_CACHE/shaders"

PV_RW="$(larp_collect_pv_paths "$REPO_ROOT" "$LARP_LINUX_DATA" "$LARP_LINUX_CACHE" "$WINEPREFIX")"
if [[ -n "$PV_RW" ]]; then
  export PRESSURE_VESSEL_FILESYSTEMS_RW="$PV_RW"
fi

export GAMEID="${GAMEID:-umu-default}"
export PROTONPATH="$PROTON_DIR"

if [[ ! -f "$WINEPREFIX/pfx/system.reg" ]]; then
  printf 'Initializing Proton prefix at %s...\n' "$WINEPREFIX"
  umu-run cmd /c exit 0
fi

if [[ "$SKIP_D3DCOMPILER" -eq 0 ]]; then
  if [[ "$FORCE_D3DCOMPILER" -eq 1 ]] || ! larp_has_native_d3dcompiler; then
    printf 'Installing native Microsoft d3dcompiler_47.dll into %s/pfx (for host ray tracing)...\n' "$WINEPREFIX"
    WINEPREFIX="$WINEPREFIX/pfx" winetricks -q d3dcompiler_47
  else
    printf 'Native d3dcompiler_47.dll already present in %s/pfx.\n' "$WINEPREFIX"
  fi
  if larp_has_old_d3dcompiler; then
    (
      set -e
      for tool in curl cabextract sha256sum; do
        if ! command -v "$tool" >/dev/null 2>&1; then
          printf 'error: %s is required to update the outdated d3dcompiler_47.dll.\n' "$tool" >&2
          exit 1
        fi
      done
      tmp="$(mktemp -d)"
      trap 'rm -rf "$tmp"' EXIT
      printf 'Updating the 2013 d3dcompiler_47.dll to the Microsoft Windows SDK version...\n'
      curl -fsSL 'https://download.microsoft.com/download/38ab8f6d-3676-4860-ae84-3361308b9d7f/KIT_BUNDLE_WINDOWSSDK_MEDIACREATION/Installers/61d57a7a82309cd161a854a6f4619e52.cab' -o "$tmp/compiler.cab"
      cabextract -q -L -F fil3585cb2ea5db13cc0838f8d06b5c9679 -d "$tmp" "$tmp/compiler.cab"
      printf '%s  %s\n' '3e56c1a0867aa04cbca948b3664fcac5d51275865cd044a45a3fd6ce636ee914' "$tmp/fil3585cb2ea5db13cc0838f8d06b5c9679" | sha256sum -c -
      dll="$(larp_wine_system32_dir)/d3dcompiler_47.dll"
      cp -n "$dll" "$dll.old-2013"
      cp "$tmp/fil3585cb2ea5db13cc0838f8d06b5c9679" "$dll"
    )
  fi
fi

if [[ "$GPU_VENDOR" == "nvidia" ]]; then
  # Frame generation and ray reconstruction: the release's own copies in bin/dlss when it has them,
  # as they match its nvngx_dlss.dll (the driver's Wine copies can be older: 310.2.1 next to
  # 310.9.16 failed every DLSS-G evaluation with 0xbad00005, invalid parameter). An earlier link
  # to the driver's copy or to another release's bin/dlss (a new release unpacked beside the old
  # one, or the old one deleted since) is replaced; one to elsewhere (the user's own) is kept, also
  # when it does not resolve (a drive not mounted).
  nv_wine_dir="$(larp_find_nvidia_wine_dir || true)"
  for dll in nvngx_dlssg.dll nvngx_dlssd.dll; do
    link="$LARP_LINUX_DLSS_DIR/$dll"
    if [[ -f "$RELEASE_DLSS_DIR/$dll" ]]; then
      if [[ ! -e "$link" && ! -L "$link" ]] || dlss_link_to_release "$link" \
        || { [[ -L "$link" && -n "$nv_wine_dir" ]] && [[ "$(readlink "$link")" == "$nv_wine_dir/"* ]]; }; then
        link_release_dlss "$dll"
      fi
    elif [[ -n "$nv_wine_dir" && ! -e "$link" && ! -L "$link" && -e "$nv_wine_dir/$dll" ]]; then
      ln -s "$nv_wine_dir/$dll" "$link"
      printf 'Linked %s -> %s\n' "$link" "$nv_wine_dir/$dll"
    fi
    warn_unresolved_dlss "$link"
  done

  dlss_src="${DLSS_SOURCE_ARG:-${LARP_DLSS_SOURCE_DIR:-}}"
  if [[ -n "$dlss_src" ]]; then
    if [[ -f "$dlss_src/nvngx_dlss.dll" ]]; then
      ln -sf "$(larp_abspath "$dlss_src/nvngx_dlss.dll")" "$LARP_LINUX_DLSS_DIR/nvngx_dlss.dll"
      printf 'Linked user-supplied nvngx_dlss.dll from %s\n' "$dlss_src"
    else
      printf 'warning: --dlss-dir / LARP_DLSS_SOURCE_DIR (%s) does not contain nvngx_dlss.dll\n' "$dlss_src" >&2
    fi
  elif [[ -f "$RELEASE_DLSS_DIR/nvngx_dlss.dll" ]] && dlss_link_to_release "$LARP_LINUX_DLSS_DIR/nvngx_dlss.dll"; then
    # A link to another release's copy follows this release too, so it stays matched with dlssg/dlssd.
    link_release_dlss nvngx_dlss.dll
  fi
  warn_unresolved_dlss "$LARP_LINUX_DLSS_DIR/nvngx_dlss.dll"

  if [[ ! -e "$LARP_LINUX_DLSS_DIR/nvngx_dlss.dll" && ! -L "$LARP_LINUX_DLSS_DIR/nvngx_dlss.dll" ]]; then
    cat <<EOF
note: nvngx_dlss.dll was not found in $LARP_LINUX_DLSS_DIR.
NVIDIA DLSS upscaling requires you to supply your own nvngx_dlss.dll (not included with drivers or larp).
Copy or symlink nvngx_dlss.dll into $LARP_LINUX_DLSS_DIR, or re-run with --dlss-dir /path/to/dir.
EOF
  fi
fi

printf 'Setup complete.\n'
