#!/usr/bin/env bash
# Runs ReVIctory's victory.exe on Linux under the Wine of UMU-Proton, with the
# vkd3d-proton of your choice for Direct3D 12 and Proton's dxvk-nvapi for DLSS.
#
# Usage:
#   scripts/linux/victory-linux.sh                  victory.exe's own launcher window
#   scripts/linux/victory-linux.sh play [args]      the title: "victory run <title> --execute [args]"
#                                                   (LAUNCH_GAME names the title's executable;
#                                                   args such as "--console series-s" or
#                                                   "-- <title arguments>" follow)
#   scripts/linux/victory-linux.sh <command> ...    any other victory command as it is: shaders,
#                                                   warm --used, warm, config, verify, ...
#                                                   (paths given to these must be Windows paths,
#                                                   e.g. Z:\home\you\game\game_scarlett_master.exe)
#
# Every setting below is read from the environment first; an empty value
# (VAR=) turns off a default this script would otherwise set.
#
# Launcher-only variables (not read by victory.exe):
#   PROTON            Proton folder (default: the newest UMU-Proton-* under
#                     ~/.local/share/Steam/compatibilitytools.d or ~/.steam/root/compatibilitytools.d).
#                     A copy of UMU-Proton with the Wine patches of patches/wine/ goes here.
#   WINEPREFIX        Wine prefix (default: $HOME/Games/revictory/pfx; made with umu-run
#                     the first time when it ends in /pfx).
#   LAUNCH_VICTORY    victory.exe to run (default: the first of target/diag, target/release
#                     and target/x86_64-pc-windows-*/{diag,release} in this repository).
#   LAUNCH_GAME       the title's game_scarlett_master.exe, as a Linux path, for "play".
#   VKD3D_PROTON_DIR  folder holding a 64-bit d3d12.dll and d3d12core.dll of vkd3d-proton
#                     (or its x64/ or dll/x64/ subfolder). They are copied next to
#                     victory.exe, where Wine looks before the prefix's system32. Unset or
#                     empty: Proton's own vkd3d-proton, and earlier copies are removed.
#   LAUNCH_GPU_TRACE  1: vkd3d-proton breadcrumbs and fault reports, VKD3D_DEBUG=warn, and
#                     vkd3d-proton's log in the prefix (AppData\Local\revictory\logs).
#
# Tested only with one card: GeForce RTX 4090 (24 GB), NVIDIA's proprietary
# driver, UMU-Proton 11.0-2e, and a downstream fork of this project, not with
# this tree's victory.exe. Treat the defaults as a starting point.
#
# Note: victory.exe started without arguments (its launcher window) drops the
# VICTORY_* variables it inherits, except its path variables (VICTORY_CONFIG,
# VICTORY_CACHE_DIR, VICTORY_DATA_DIR, VICTORY_FIDELITYFX_DIR,
# VICTORY_STREAMLINE_DIR, VICTORY_D3D12_ADAPTER), and applies its own choices.
# The VICTORY_* defaults below therefore count for "play" and the other
# commands only. VKD3D_*, WINE* and the driver's variables count for all.
set -euo pipefail

HERE="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"

# A default for an environment variable: kept when the caller set it, removed
# when the caller set it empty, else set to the default.
set_default() {
    local name="$1" value="$2"
    if [ -z "${!name+x}" ]; then
        export "$name=$value"
    elif [ -z "${!name}" ]; then
        unset "$name"
    else
        export "${name?}"
    fi
}

# --- Proton and the prefix -------------------------------------------------

if [ -z "${PROTON:-}" ]; then
    shopt -s nullglob
    found=()
    for d in "$HOME/.local/share/Steam/compatibilitytools.d"/UMU-Proton-* \
        "$HOME/.steam/root/compatibilitytools.d"/UMU-Proton-*; do
        [ -x "$d/files/bin/wine" ] && found+=("$d")
    done
    shopt -u nullglob
    if [ "${#found[@]}" -gt 0 ]; then
        PROTON="$(printf '%s\n' "${found[@]}" | sort -V | tail -n 1)"
    fi
fi
if [ -z "${PROTON:-}" ] || [ ! -x "$PROTON/files/bin/wine" ]; then
    echo "No Proton found: set PROTON to an UMU-Proton folder (the one holding files/bin/wine)." >&2
    exit 1
fi
WINE="$PROTON/files/bin/wine"

export WINEPREFIX="${WINEPREFIX:-$HOME/Games/revictory/pfx}"
# d3d12 and d3d12core: vkd3d-proton's (next to victory.exe, else the prefix's);
# dxgi: Proton's DXVK; nvapi64: dxvk-nvapi, for DLSS.
set_default WINEDLLOVERRIDES "d3d12,d3d12core,dxgi,nvapi64,d3dcompiler_47=n,b"
# dxvk-nvapi: DXVK_ENABLE_NVAPI is read by DXVK's dxgi (the card is reported as
# NVIDIA's); PROTON_ENABLE_NVAPI by Proton's own script, so it counts when the
# prefix is made through umu-run below, not when wine is started directly.
set_default DXVK_ENABLE_NVAPI 1
set_default PROTON_ENABLE_NVAPI 1
set_default WINEDEBUG "-all"

if [ ! -d "$WINEPREFIX/drive_c" ]; then
    case "$WINEPREFIX" in
        */pfx)
            if ! command -v umu-run >/dev/null 2>&1; then
                echo "No prefix at $WINEPREFIX and no umu-run to make one." >&2
                exit 1
            fi
            echo "No prefix at $WINEPREFIX: making it with umu-run once..."
            GAMEID=umu-default PROTONPATH="$PROTON" WINEPREFIX="${WINEPREFIX%/pfx}" umu-run wineboot -u || true
            ;;
        *)
            echo "No prefix at $WINEPREFIX: make it with umu-run (or point WINEPREFIX at a folder ending in /pfx)." >&2
            exit 1
            ;;
    esac
fi
# What %LOCALAPPDATA%\revictory is in the prefix (Proton's user is steamuser).
LOCAL="$WINEPREFIX/drive_c/users/steamuser/AppData/Local/revictory"
WIN_LOCAL='C:\users\steamuser\AppData\Local\revictory'

# --- victory.exe ------------------------------------------------------------

if [ -z "${LAUNCH_VICTORY:-}" ]; then
    shopt -s nullglob
    for f in "$REPO"/target/diag/victory.exe "$REPO"/target/release/victory.exe \
        "$REPO"/target/x86_64-pc-windows-*/diag/victory.exe \
        "$REPO"/target/x86_64-pc-windows-*/release/victory.exe; do
        LAUNCH_VICTORY="$f"
        break
    done
    shopt -u nullglob
fi
if [ -z "${LAUNCH_VICTORY:-}" ] || [ ! -f "$LAUNCH_VICTORY" ]; then
    echo "No victory.exe: build it (README.md) or set LAUNCH_VICTORY to its path." >&2
    exit 1
fi
LAUNCH_VICTORY="$(readlink -f "$LAUNCH_VICTORY")"
VICTORY_DIR="$(dirname "$LAUNCH_VICTORY")"
# victory.exe compiles a few HLSL helpers with D3DCompile at run time. Wine's
# builtin d3dcompiler_47 rejects some of them (black picture); Microsoft's
# d3dcompiler_47.dll (x64) next to victory.exe is taken first (=n,b below).
if [ ! -f "$VICTORY_DIR/d3dcompiler_47.dll" ]; then
    echo "Note: no d3dcompiler_47.dll next to victory.exe: Wine's builtin one will be used (scripts/linux/README.md)." >&2
fi

# --- vkd3d-proton -----------------------------------------------------------

VKD3D_DLLS=""
if [ -n "${VKD3D_PROTON_DIR:-}" ]; then
    for d in "$VKD3D_PROTON_DIR" "$VKD3D_PROTON_DIR/x64" "$VKD3D_PROTON_DIR/dll/x64"; do
        if [ -f "$d/d3d12.dll" ] && [ -f "$d/d3d12core.dll" ]; then
            VKD3D_DLLS="$(cd "$d" && pwd)"
            break
        fi
    done
    if [ -z "$VKD3D_DLLS" ]; then
        echo "VKD3D_PROTON_DIR=$VKD3D_PROTON_DIR: no d3d12.dll and d3d12core.dll there (nor in x64/ or dll/x64/)." >&2
        exit 1
    fi
fi
# .vkd3d-proton-dir next to victory.exe says the DLLs there are this script's
# copies; DLLs that were there before are kept as *.before-vkd3d-proton.
MARK="$VICTORY_DIR/.vkd3d-proton-dir"
if [ -n "$VKD3D_DLLS" ]; then
    for f in d3d12.dll d3d12core.dll; do
        if [ -f "$VICTORY_DIR/$f" ] && [ ! -f "$MARK" ]; then
            mv -f "$VICTORY_DIR/$f" "$VICTORY_DIR/$f.before-vkd3d-proton"
        fi
        cmp -s "$VKD3D_DLLS/$f" "$VICTORY_DIR/$f" || cp -f "$VKD3D_DLLS/$f" "$VICTORY_DIR/$f"
    done
    echo "$VKD3D_DLLS" > "$MARK"
    VKD3D_ID="$(md5sum "$VKD3D_DLLS/d3d12core.dll" | cut -c1-12)"
elif [ -f "$MARK" ]; then
    rm -f "$VICTORY_DIR/d3d12.dll" "$VICTORY_DIR/d3d12core.dll" "$MARK"
    for f in d3d12.dll d3d12core.dll; do
        if [ -f "$VICTORY_DIR/$f.before-vkd3d-proton" ]; then
            mv -f "$VICTORY_DIR/$f.before-vkd3d-proton" "$VICTORY_DIR/$f"
        fi
    done
fi
VKD3D_ID="${VKD3D_ID:-proton}"
if [ -z "$VKD3D_DLLS" ]; then
    # UMU-Proton 11.0-2e ships vkd3d-proton 212991f: with it some pipeline
    # worker threads overflowed their stack and some compute pipelines were
    # never made (dark scenes, a few frames a second). 71cae091b made them all.
    echo "Note: no VKD3D_PROTON_DIR, so Proton's own vkd3d-proton; a build of master 71cae091b or later is needed (scripts/linux/README.md)." >&2
fi

# no_upload_hvv: D3D12 UPLOAD heaps in system memory, not in card memory
# through the BAR. victory.exe reads back what it writes there, and reads
# across PCIe cost 300 to 600 ms a frame on the RTX 4090.
# single_queue: all work on one Vulkan queue. Without it the card hung
# (kernel: "NVRM: Xid 109, CTX SWITCH TIMEOUT") about 290 s into the game.
set_default VKD3D_CONFIG "no_upload_hvv,single_queue"
VKD3D_DEBUG_GIVEN="${VKD3D_DEBUG:+1}"
set_default VKD3D_DEBUG err

# The patched vkd3d-proton of patches/vkd3d-proton/ is recognised by the names
# of its switches in its d3d12core.dll; other builds ignore these variables,
# so they are set only for a build that has them.
UBO_TAIL_BUILD=0
STAGGER_BUILD=0
if [ -n "$VKD3D_DLLS" ]; then
    grep -a -q -F VKD3D_UBO_TAIL "$VKD3D_DLLS/d3d12core.dll" && UBO_TAIL_BUILD=1
    grep -a -q -F VKD3D_STAGGER_DEPTH "$VKD3D_DLLS/d3d12core.dll" && STAGGER_BUILD=1
fi
# VKD3D_UBO_TAIL=1 (0001): the workaround for the card fault (Xid 31) on
# NVIDIA's descriptor heap path. It changes vkd3d-proton's pipeline cache key:
# the first start after switching it rebuilds the pipelines.
if [ "$UBO_TAIL_BUILD" = 1 ]; then
    set_default VKD3D_UBO_TAIL 1
fi
# VKD3D_STAGGER_DEPTH=3 (0002): three staggered submission groups in flight
# instead of one. Measured with the 0001 build: +2.2 to +2.4 frames a second
# indoors, +1.0 to +1.2 over 240 s, picture unchanged. 1 is vkd3d-proton's
# own behaviour.
if [ "$STAGGER_BUILD" = 1 ]; then
    set_default VKD3D_STAGGER_DEPTH 3
fi
UBO_TAIL_ON=0
if [ "$UBO_TAIL_BUILD" = 1 ] && [ "${VKD3D_UBO_TAIL:-0}" = 1 ]; then
    UBO_TAIL_ON=1
fi

# vkd3d-proton's pipeline cache: one folder per vkd3d-proton build, in the
# prefix (outside this repository, as it is made from the title's shaders).
mkdir -p "$LOCAL/vkd3d-proton/$VKD3D_ID"
set_default VKD3D_SHADER_CACHE_PATH "$WIN_LOCAL\\vkd3d-proton\\$VKD3D_ID"

if [ "${LAUNCH_GPU_TRACE:-0}" != 0 ]; then
    for o in breadcrumbs fault; do
        case ",${VKD3D_CONFIG:-}," in
            *",$o,"*) ;;
            *) VKD3D_CONFIG="${VKD3D_CONFIG:+$VKD3D_CONFIG,}$o" ;;
        esac
    done
    export VKD3D_CONFIG
    if [ -z "$VKD3D_DEBUG_GIVEN" ]; then
        export VKD3D_DEBUG=warn
    fi
    mkdir -p "$LOCAL/logs"
    set_default VKD3D_LOG_FILE "$WIN_LOCAL\\logs\\vkd3d-$(date +%Y%m%d-%H%M%S).log"
    echo "GPU trace: VKD3D_CONFIG=$VKD3D_CONFIG, VKD3D_DEBUG=$VKD3D_DEBUG, log ${VKD3D_LOG_FILE:-none}"
fi

# --- NVIDIA's shader disk cache ----------------------------------------------

# A folder of the game's own: in the driver's default one, the first Vulkan
# program started without __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1 may clear the
# cache, and the game then compiles every pipeline again (seen twice).
# __GL_SHADER_DISK_CACHE_SIZE is what one process may write in its life; the
# driver reads it in 32 bits, so a value over 4 GiB left the cache unwritten.
# Offsets in a cache file are 32-bit too: once a file passes 3,500 MiB the
# folder is moved aside (delete it by hand) and the driver starts a new one.
GLC_OWN=1
[ -n "${__GL_SHADER_DISK_CACHE_PATH:-}" ] && GLC_OWN=0
GLC="${__GL_SHADER_DISK_CACHE_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/revictory/nvidia}"
mkdir -p "$GLC"
if [ "$GLC_OWN" = 1 ]; then
    big="$(find "$GLC" -name '*.bin' -size +3500M -print -quit 2>/dev/null || true)"
    if [ -n "$big" ]; then
        aside="$GLC.full-$(date +%Y%m%d-%H%M%S)"
        mv "$GLC" "$aside" && mkdir -p "$GLC"
        echo "NVIDIA shader cache: ${big##*/} is over 3,500 MiB; the old folder is $aside (delete it), programs are compiled again." >&2
    fi
fi
export __GL_SHADER_DISK_CACHE_PATH="$GLC"
set_default __GL_SHADER_DISK_CACHE 1
set_default __GL_SHADER_DISK_CACHE_SIZE 4294967295
set_default __GL_SHADER_DISK_CACHE_SKIP_CLEANUP 1

# --- victory.exe settings ----------------------------------------------------

# The relay (VICTORY_RELAY; 1 and 2 both mean on, 0 off) is on by default in
# this tree, and with it the steps done on the card in front of a submission
# (there is no separate switch for those any more). In a downstream fork the
# same steps (its VICTORY_CARD_STEPS=2) faulted the card (Xid 31) in 15 runs of
# 15 under vkd3d-proton without VKD3D_UBO_TAIL=1, and in none of 11 runs with
# it. Without the patched build, VICTORY_RELAY=0 is the way to leave them out.
set_default VICTORY_RELAY 2
# Off, as this tree's default: kept explicit because all the runs these
# settings come from had it off.
set_default VICTORY_CARD_AWAKE 0
# With VICTORY_RELAY_COPY=1 (fetches of what the card wrote over the copy
# queue, beside later submissions), check each fetched piece and fetch again
# the ones caught while a later submission was writing them: 17 to 29 pieces
# a frame were caught so in the downstream fork, at a cost of 0.4 to 0.6 frames
# a second.
# Without VICTORY_RELAY_COPY=1 it does nothing.
if [ "${VICTORY_RELAY_COPY:-}" = 1 ]; then
    set_default VICTORY_FETCH_CHECK 1
fi
# Frame interval in place of the title's (milliseconds; empty: the title's own
# 30 a second). 33.333 is what scripts/play.ps1 asks for. Without the patched
# vkd3d-proton (VKD3D_UBO_TAIL=1), 50 (20 a second): the runs without a card
# fault in the downstream fork all ran at 20 a second or less, and the fault
# they were checked against came at about 25.
if [ "$UBO_TAIL_ON" = 1 ]; then
    set_default VICTORY_FRAME_INTERVAL_MS 33.333
else
    set_default VICTORY_FRAME_INTERVAL_MS 50
    echo "Note: vkd3d-proton without VKD3D_UBO_TAIL=1 (see patches/vkd3d-proton/); frame interval ${VICTORY_FRAME_INTERVAL_MS:-unset, the title decides}." >&2
fi

echo "victory.exe: $LAUNCH_VICTORY"
echo "Proton: $PROTON; vkd3d-proton: ${VKD3D_DLLS:-the one in Proton} ($VKD3D_ID, UBO_TAIL ${VKD3D_UBO_TAIL:-unset}, STAGGER_DEPTH ${VKD3D_STAGGER_DEPTH:-unset}); VKD3D_CONFIG=${VKD3D_CONFIG:-}"

# --- the command -----------------------------------------------------------

if [ "${1:-}" = play ]; then
    shift
    if [ -z "${LAUNCH_GAME:-}" ] || [ ! -f "$LAUNCH_GAME" ]; then
        echo "play: set LAUNCH_GAME to the title's game_scarlett_master.exe (a Linux path)." >&2
        exit 1
    fi
    game_win="$("$WINE" winepath -w "$(readlink -f "$LAUNCH_GAME")" 2>/dev/null | tail -n 1 || true)"
    if [ -z "$game_win" ]; then
        echo "play: winepath could not convert $LAUNCH_GAME." >&2
        exit 1
    fi
    set -- run "$game_win" --execute "$@"
fi

# A prefix has one wineserver: one of another Wine already running there is
# the one the game talks to.
srv="/tmp/.wine-$(id -u)/$(stat -L -c '%d %i' "$WINEPREFIX" | { read -r d i; printf 'server-%x-%x' "$d" "$i"; })"
for w in $(pgrep -x wineserver || true); do
    if [ "$(readlink "/proc/$w/cwd" 2>/dev/null)" = "$srv" ] \
        && [ "$(readlink "/proc/$w/exe" 2>/dev/null)" != "$(readlink -f "$PROTON/files/bin/wineserver")" ]; then
        echo "Warning: the wineserver of $(readlink "/proc/$w/exe" 2>/dev/null) already runs in this prefix and the game will use it (stop it first with that Proton's files/bin/wineserver -k)." >&2
    fi
done

# victory.toml is looked for in the current folder, as scripts/play.ps1 has it.
cd "$REPO"
status=0
"$WINE" "$LAUNCH_VICTORY" "$@" || status=$?
"$PROTON/files/bin/wineserver" -w || true
exit $status
