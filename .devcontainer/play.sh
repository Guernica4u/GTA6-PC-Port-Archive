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
socket="${runtime}/wayland-0"
[[ -S "${socket}" ]] || die "no Wayland socket at ${socket}; is this a Wayland session?"
pulse="${runtime}/pulse"
[[ -S "${pulse}/native" ]] || say "no ${pulse}/native: the run will be silent"

proton="${PROTON:-}"
if [[ -z "${proton}" && -f "${root}/run.conf" ]]; then
    proton="$(sed -n 's/^PROTON=//p' "${root}/run.conf" | tail -1)"
    proton="${proton%\"}"; proton="${proton#\"}"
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
# the path it names: mount the tree where the file says it is. A Proton named
# only in the environment can live at /proton instead.
mount_proton="${proton}"
if [[ "${proton}" != "${root}"/* && ! -f "${root}/run.conf" ]]; then
    : # nothing names it in the container, keep the host path anyway
fi
say "Proton: ${proton} -> ${mount_proton}"

# run.conf is the file form of GAME=; read it to name the dump the container
# must be able to see, and to say so early when it cannot.
game="${GAME:-}"
if [[ -z "${game}" && -f "${root}/run.conf" ]]; then
    game="$(sed -n 's/^GAME=//p' "${root}/run.conf" | tail -1)"
    game="${game%\'}"; game="${game#\'}"        # run.sh writes it with printf %q
fi
[[ -n "${game}" && -d "${game}" ]] || die "no game: write GAME=/path/to/your/dump in run.conf"
say "game: ${game}"

# --- the container -------------------------------------------------------------
args=(run --rm --name "victory-play-$$" --security-opt=label=disable
      --device /dev/dri --memory "${memory}" --memory-swap "${memory}" -w /w
      -v "${root}":/w:z -v "${socket}":/run/wayland-0:z -v "${proton}":"${mount_proton}":ro
      -e XDG_RUNTIME_DIR=/run -e WAYLAND_DISPLAY=wayland-0 -e PROTON="${mount_proton}" -e GAME="${game}")
[[ "${engine}" == podman ]] && args+=(--userns=keep-id)
[[ "${engine}" == docker ]] && args+=(--user "$(id -u):$(id -g)")
[[ -d /dev/input ]] && args+=(--device /dev/input)
# The dump is named by an absolute path that winepath turns into Z:\…, so the
# container needs the same path, not a copy somewhere else.
[[ "${game}" == "${root}"/* ]] || args+=(-v "${game}":"${game}":z)
[[ -S "${pulse}/native" ]] && args+=(-v "${pulse}":/run/pulse:z -e PULSE_SERVER=unix:/run/pulse/native)

# `env.sh` points `VK_DRIVER_FILES` at the checkout's patched driver, and that
# JSON names its library by absolute path, so the driver has to be mounted where
# the JSON says it is: without it the loader finds no ICD at all and the title
# never creates its device (it does not fail, it waits).
[[ -f "${root}/deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json" ]] \
    && args+=(-v "${root}/deps/mesa-inst":"${root}/deps/mesa-inst":ro)

# PLAY_DRY_RUN prints the container command instead of running it, so the list of
# mounts can be read (and tested) without a display.
if [[ -n "${PLAY_DRY_RUN:-}" ]]; then
    printf '%q ' "${engine}" "${args[@]}" "${image}"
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
exec "${engine}" "${args[@]}" "${image}" \
    bash -lc 'exec ./run.sh play "$@"' play "$@"
