#!/usr/bin/env bash
# Play inside the container, over the host's Wayland socket.
#
#   ./.devcontainer/play.sh                  # ./run.sh play, in the container
#   ./.devcontainer/play.sh VERBOSE=1        # its arguments reach run.sh
#
# The build contract is `docs/BUILD.md` and the rest of this directory; this
# script is a convenience for the one thing the container was not designed for.
# It reads as a list of what playing needs:
#
#   the Wayland socket      the compositor's wayland-0, plus XDG_RUNTIME_DIR for
#                           it. Wine 11 from Proton has a Wayland driver, so no
#                           X11 and no XWayland copy is involved
#   /dev/dri                the card. deps/mesa-inst is the patched RADV build,
#                           so the driver is the container's and amdgpu is the
#                           host's
#   /dev/input              pads. run.sh sets SDL_JOYSTICK_DISABLE_UDEV=1 (the
#                           udev socket does not cross a network namespace), so
#                           SDL reads evdev directly
#   the PulseAudio socket   mmdevapi; PipeWire's pulse server is at
#                           $XDG_RUNTIME_DIR/pulse/native
#   the Proton tree, ro     PROTON: wine, wineserver and vkd3d-proton. Wine 11
#                           in it runs here as it is
#   the checkout            the dump run.conf names, local/ (prefix and caches)
#                           and the built artifacts, all through the bind mount
#
# `--memory` replaces what `run.sh` gets from `systemd-run --user --scope -p
# MemoryMax=`: a container has no user systemd, the stand-in drops the cap, and
# an uncapped run is how the desktop dies instead of the game. PLAY_MEMORY
# defaults to run.sh's WANT_RAM with headroom. PLAY_IMAGE names the image; the
# first run builds it from .devcontainer/Dockerfile.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${root}"

say() { printf 'play.sh: %s\n' "$*" >&2; }
die() { printf 'play.sh: %s\n' "$*" >&2; exit 1; }

engine="${PI_DEVCONTAINER_ENGINE:-}"
if [[ -z "${engine}" ]]; then
    if command -v podman >/dev/null; then engine=podman
    elif command -v docker >/dev/null; then engine=docker
    else die "no podman and no docker"; fi
fi
image="${PLAY_IMAGE:-victory-play}"
memory="${PLAY_MEMORY:-14336m}"
runtime="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

# --- the host side of every mount ---------------------------------------------
wl_name="${WAYLAND_DISPLAY:-wayland-0}"
if [[ "${wl_name}" == /* ]]; then
    socket="${wl_name}"
else
    socket="${runtime}/${wl_name}"
fi
pulse="${runtime}/pulse"
[[ -S "${pulse}/native" ]] || say "no ${pulse}/native: the run will be silent"

read_run_conf() {
    local var="$1"
    [[ -f "${root}/run.conf" ]] || return 0
    bash -c 'set +e; source "$1" >/dev/null 2>&1 || true; printf "%s" "${!2:-}"' _ "${root}/run.conf" "${var}"
}

conf_proton="$(read_run_conf PROTON)"
proton="${PROTON:-${conf_proton}}"
if [[ -n "${PROTON:-}" && -n "${conf_proton}" && "${PROTON}" != "${conf_proton}" ]]; then
    say "note: run.conf sets PROTON=${conf_proton}, which overrides PROTON=${PROTON} inside run.sh"
    proton="${conf_proton}"
fi
if [[ -z "${proton}" ]]; then
    for candidate in "${HOME}/.local/share/Steam/steamapps/common/Proton 11.0" \
                     "${HOME}/.local/share/Steam/steamapps/common/Proton - Experimental" \
                     "${HOME}"/.local/share/Steam/steamapps/common/Proton*; do
        [[ -x "${candidate}/files/bin/wine" ]] && { proton="${candidate}"; break; }
    done
fi
[[ -n "${proton}" && -x "${proton}/files/bin/wine" ]] || die "no Proton: set PROTON=/path/to/Proton"
# run.conf is sourced, not overridden, so a PROTON it names has to be valid at
# the path it names: mount the tree where the file says it is.
mount_proton="${proton}"
say "Proton: ${proton} -> ${mount_proton}"

# run.conf is the file form of GAME=; read it to name the dump the container
# must be able to see, and to say so early when it cannot.
conf_game="$(read_run_conf GAME)"
game="${GAME:-${conf_game}}"
if [[ -n "${GAME:-}" && -n "${conf_game}" && "${GAME}" != "${conf_game}" ]]; then
    say "note: run.conf sets GAME=${conf_game}, which overrides GAME=${GAME} inside run.sh"
    game="${conf_game}"
fi
[[ -n "${game}" && -d "${game}" ]] || die "no game: write GAME=/path/to/your/dump in run.conf"
say "game: ${game}"

# --- which display the guest gets ---------------------------------------------
# One rule, so the same checkout behaves the same on every desktop: an X display
# when the host has one (Wine's X11 driver is the one that reliably holds the
# cursor), the compositor's own socket when it does not, and a headless
# compositor when there is neither. `PLAY_DISPLAY` overrides: auto, x11,
# wayland, both, headless. (`PLAY_X11=1` is kept as a legacy alias for x11.)
display="${PLAY_DISPLAY:-}"
if [[ -z "${display}" ]]; then
    if [[ -n "${PLAY_X11:-}" ]]; then display=x11
    else display=auto; fi
fi
have_x11=""
[[ -n "${DISPLAY:-}" && -d /tmp/.X11-unix ]] && have_x11=1
have_wayland=""
[[ -S "${socket}" ]] && have_wayland=1
if [[ "${display}" == auto ]]; then
    if [[ -n "${have_x11}" ]]; then display=x11
    elif [[ -n "${have_wayland}" ]]; then display=wayland
    else display=headless; fi
fi
case "${display}" in
    x11) [[ -n "${have_x11}" ]] || die "PLAY_DISPLAY=x11, but there is no DISPLAY and no /tmp/.X11-unix" ;;
    wayland) [[ -n "${have_wayland}" ]] || die "PLAY_DISPLAY=wayland, but no ${socket}" ;;
    both) [[ -n "${have_x11}" || -n "${have_wayland}" ]] || die "PLAY_DISPLAY=both, but neither an X nor a Wayland socket" ;;
    headless) ;;
    *) die "PLAY_DISPLAY=${display}: expected auto, x11, wayland, both or headless" ;;
esac
# The cookie the host session is using: mutter keeps it outside $HOME.
auth="${XAUTHORITY:-}"
if [[ -z "${auth}" ]]; then
    auth="$(ls -t "${runtime}"/.mutter-Xwaylandauth.* 2>/dev/null | head -1 || true)"
fi
[[ -z "${auth}" && -r "${HOME}/.Xauthority" ]] && auth="${HOME}/.Xauthority"

# --- the container -------------------------------------------------------------
# `--security-opt=label=disable` lets the container access host devices and
# sockets without `:z` relabeling host runtime sockets or external game dumps.
args=(run --rm --name "victory-play-$$" --security-opt=label=disable
      --device /dev/dri --memory "${memory}" -w /w
      -v "${root}":/w -v "${proton}":"${mount_proton}":ro
      -e XDG_RUNTIME_DIR=/run -e PROTON="${mount_proton}" -e GAME="${game}")
[[ -n "${PLAY_MEMORY_SWAP:-}" ]] && args+=(--memory-swap "${PLAY_MEMORY_SWAP}")
say "display: ${display}${auth:+ (X cookie ${auth})}"
case "${display}" in
    x11|both) args+=(-v /tmp/.X11-unix:/tmp/.X11-unix:ro -e "DISPLAY=${DISPLAY}")
              [[ -n "${auth}" && -r "${auth}" ]] \
                  && args+=(-v "${auth}":/run/xauthority:ro -e XAUTHORITY=/run/xauthority) ;;
esac
case "${display}" in
    wayland|both) args+=(-v "${socket}":/run/wayland-0 -e WAYLAND_DISPLAY=wayland-0) ;;
esac
if [[ "${engine}" == podman ]]; then
    args+=(--userns=keep-id:uid=1000,gid=1000)
elif [[ "${engine}" == docker ]]; then
    args+=(--user "$(id -u):$(id -g)")
    [[ "$(id -u)" == "1000" ]] || args+=(-e HOME=/tmp)
fi
[[ -e /dev/ntsync ]] && args+=(--device /dev/ntsync)
# `--device /dev/input` recreates the nodes without the host's ACLs, and the
# title reads the pointer through them; a read-only bind keeps the access the
# host already grants this uid.
[[ -d /dev/input ]] && args+=(-v /dev/input:/dev/input:ro)
[[ -d /run/udev ]] && args+=(-v /run/udev:/run/udev:ro)
[[ -e /dev/uinput ]] && args+=(--device /dev/uinput)
# The dump is named by an absolute path that winepath turns into Z:\…, so the
# container needs the same path, not a copy somewhere else.
[[ "${game}" == "${root}"/* ]] || args+=(-v "${game}":"${game}")
if [[ -n "${PLAY_ENV:-}" ]]; then
    set -f
    for kv in ${PLAY_ENV}; do args+=(-e "${kv}"); done
    set +f
fi
[[ -S "${pulse}/native" ]] && args+=(-v "${pulse}":/run/pulse -e PULSE_SERVER=unix:/run/pulse/native)

# `env.sh` points `VK_DRIVER_FILES` at the checkout's patched driver, and that
# JSON names its library by absolute path, so the driver has to be mounted where
# the JSON says it is: without it the loader finds no ICD at all and the title
# never creates its device (it does not fail, it waits).
[[ -f "${root}/deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json" ]] \
    && args+=(-v "${root}/deps/mesa-inst":"${root}/deps/mesa-inst":ro)

if [[ "${display}" == headless ]]; then
    # /run is root-owned in the image, so give headless weston a writable runtime dir.
    entry='mkdir -p /tmp/victory-runtime && chmod 700 /tmp/victory-runtime && export XDG_RUNTIME_DIR=/tmp/victory-runtime; weston --backend=headless-backend.so --width=1920 --height=1080 --socket=wayland-1 >/tmp/weston.log 2>&1 & wp=$!; for _ in $(seq 1 50); do [ -S "${XDG_RUNTIME_DIR}/wayland-1" ] && break; kill -0 "$wp" 2>/dev/null || { cat /tmp/weston.log >&2; exit 1; }; sleep 0.1; done; [ -S "${XDG_RUNTIME_DIR}/wayland-1" ] || { cat /tmp/weston.log >&2; exit 1; }; WAYLAND_DISPLAY=wayland-1 exec ./run.sh play "$@"'
else
    entry='exec ./run.sh play "$@"'
fi

# PLAY_DRY_RUN prints the container command instead of running it, so the list of
# mounts can be read (and tested) without a display.
if [[ -n "${PLAY_DRY_RUN:-}" ]]; then
    printf '%q ' "${engine}" "${args[@]}" "${image}" bash -lc "${entry}" play "$@"
    printf '\n'
    exit 0
fi

if [[ "${engine}" == podman ]]; then
    "${engine}" image exists "${image}" >/dev/null 2>&1 || {
        say "building ${image} from .devcontainer/Dockerfile (first run)"
        "${engine}" build -t "${image}" -f .devcontainer/Dockerfile .devcontainer
    }
else
    "${engine}" image inspect "${image}" >/dev/null 2>&1 || {
        say "building ${image} from .devcontainer/Dockerfile (first run)"
        "${engine}" build -t "${image}" -f .devcontainer/Dockerfile .devcontainer
    }
fi

# run.sh sources the repository's own env.sh (WINEPREFIX, VK_DRIVER_FILES, the
# Proton it plays with), so this container starts it directly: .devcontainer/env.sh
# is the *build* environment and has nothing to say about playing.
say "starting (memory cap ${memory}, ${engine})"
if [[ "${display}" == headless ]]; then
    say "no display on the host: starting a headless compositor (nothing to watch, frames still render)"
fi
exec "${engine}" "${args[@]}" "${image}" bash -lc "${entry}" play "$@"
