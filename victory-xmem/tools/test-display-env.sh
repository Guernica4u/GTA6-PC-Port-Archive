#!/bin/bash
# Unit tests for tools/display-env.sh (Wayland, HDR, and VRR present mode).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/tools/display-env.sh"

pass=0
fail=0

assert_eq() {
  local name=$1 got=$2 want=$3
  if [ "$got" = "$want" ]; then
    pass=$((pass + 1))
  else
    echo "FAIL [$name]: got '$got', want '$want'" >&2
    fail=$((fail + 1))
  fi
}

# 1. Default (all unset): leaves X11/XWayland, DXVK_HDR, and VKD3D_SWAPCHAIN_PRESENT_MODE untouched.
(
  unset VICTORY_WAYLAND VICTORY_WAYLAND_MONITOR VICTORY_HDR VICTORY_PRESENT_MODE \
    PROTON_ENABLE_WAYLAND PROTON_USE_WAYLAND PROTON_WAYLAND_MONITOR \
    WINE_GRAPHICS_DRIVER WINE_USE_EGL WINE_DISABLE_FULLSCREEN_HACK WAYLANDDRV_PRIMARY_MONITOR \
    DXVK_HDR WINE_HDR_COLORSPACE_LAYER VKD3D_SWAPCHAIN_PRESENT_MODE GAMESCOPE_WAYLAND_DISPLAY
  export WAYLAND_DISPLAY=wayland-0
  export WINEDLLOVERRIDES='dxgi=n'
  display_env_apply play
  [ -z "${WINE_GRAPHICS_DRIVER:-}" ]
  [ -z "${DXVK_HDR:-}" ]
  [ -z "${VKD3D_SWAPCHAIN_PRESENT_MODE:-}" ]
  [ "$WINEDLLOVERRIDES" = "dxgi=n" ]
) && pass=$((pass + 1)) || { echo "FAIL [defaults]" >&2; fail=$((fail + 1)); }

# 2. Native Wayland + monitor + HDR + HDR colorspace layer + MAILBOX present mode.
tmp_proton=$(mktemp -d)
trap 'rm -rf "$tmp_proton"' EXIT
mkdir -p "$tmp_proton/files/share/hdr-colorspace/explicit_layer.d"
(
  unset WINE_GRAPHICS_DRIVER WINE_USE_EGL WINE_DISABLE_FULLSCREEN_HACK WINE_MOVE_HACK \
    WAYLANDDRV_PRIMARY_MONITOR DXVK_HDR VK_ADD_LAYER_PATH VK_LAYER_PATH \
    WINE_HDR_COLORSPACE_LAYER VKD3D_SWAPCHAIN_PRESENT_MODE GAMESCOPE_WAYLAND_DISPLAY
  export WAYLAND_DISPLAY=wayland-0
  export PROTON_DIR="$tmp_proton"
  export WINEDLLOVERRIDES='d3d12,dxgi=n'
  export VICTORY_WAYLAND=1
  export VICTORY_WAYLAND_MONITOR=DP-1
  export VICTORY_HDR=1
  export VICTORY_PRESENT_MODE=mailbox
  display_env_apply play
  [ "$WINE_GRAPHICS_DRIVER" = "wayland" ]
  [ "$WINE_USE_EGL" = "1" ]
  [ "$WINE_DISABLE_FULLSCREEN_HACK" = "1" ]
  [ "$WINE_MOVE_HACK" = "1" ]
  [ "$WAYLANDDRV_PRIMARY_MONITOR" = "DP-1" ]
  [ "$DXVK_HDR" = "1" ]
  [ "$WINE_HDR_COLORSPACE_LAYER" = "1" ]
  [ "$VK_ADD_LAYER_PATH" = "$tmp_proton/files/share/hdr-colorspace/explicit_layer.d" ]
  [ "$VKD3D_SWAPCHAIN_PRESENT_MODE" = "MAILBOX" ]
  [ "$WINEDLLOVERRIDES" = "d3d12,dxgi=n;winewayland.drv=b" ]
) && pass=$((pass + 1)) || { echo "FAIL [wayland+hdr+mailbox]" >&2; fail=$((fail + 1)); }

# 3. VICTORY_WAYLAND=1 is skipped inside gamescope without --expose-wayland, while HDR still exports DXVK_HDR=1.
(
  unset WINE_GRAPHICS_DRIVER DXVK_HDR WINE_HDR_COLORSPACE_LAYER
  export WAYLAND_DISPLAY=wayland-0
  export GAMESCOPE_WAYLAND_DISPLAY=gamescope-0
  export VICTORY_WAYLAND=1
  export VICTORY_HDR=1
  export PROTON_DIR="$tmp_proton"
  display_env_apply play 2>/dev/null
  [ -z "${WINE_GRAPHICS_DRIVER:-}" ]
  [ "$DXVK_HDR" = "1" ]
  [ -z "${WINE_HDR_COLORSPACE_LAYER:-}" ]
) && pass=$((pass + 1)) || { echo "FAIL [gamescope-guard]" >&2; fail=$((fail + 1)); }

# 4. VICTORY_WAYLAND=0 overrides PROTON_ENABLE_WAYLAND=1; explicit DXVK_HDR=0 is respected.
(
  unset WINE_GRAPHICS_DRIVER WINE_HDR_COLORSPACE_LAYER
  export WAYLAND_DISPLAY=wayland-0
  export PROTON_ENABLE_WAYLAND=1
  export VICTORY_WAYLAND=0
  export VICTORY_HDR=1
  export DXVK_HDR=0
  display_env_apply play
  [ -z "${WINE_GRAPHICS_DRIVER:-}" ]
  [ "$DXVK_HDR" = "0" ]
) && pass=$((pass + 1)) || { echo "FAIL [explicit-overrides]" >&2; fail=$((fail + 1)); }

# 5. Non-play modes (shaders / warm) are a no-op.
(
  unset WINE_GRAPHICS_DRIVER DXVK_HDR VKD3D_SWAPCHAIN_PRESENT_MODE
  export WAYLAND_DISPLAY=wayland-0
  export VICTORY_WAYLAND=1 VICTORY_HDR=1 VICTORY_PRESENT_MODE=fifo
  display_env_apply shaders
  display_env_apply warm
  [ -z "${WINE_GRAPHICS_DRIVER:-}" ]
  [ -z "${DXVK_HDR:-}" ]
  [ -z "${VKD3D_SWAPCHAIN_PRESENT_MODE:-}" ]
) && pass=$((pass + 1)) || { echo "FAIL [non-play-noop]" >&2; fail=$((fail + 1)); }

# 6. Present modes: fifo, immediate, fifo_relaxed, fifo_latest_ready, auto.
for pair in "fifo:FIFO" "immediate:IMMEDIATE" "fifo_relaxed:FIFO_RELAXED" "fifo_latest_ready:FIFO_LATEST_READY" "auto:"; do
  in_val=${pair%%:*}
  want_val=${pair#*:}
  got_val=$(
    unset VKD3D_SWAPCHAIN_PRESENT_MODE VICTORY_WAYLAND VICTORY_HDR
    export VICTORY_PRESENT_MODE="$in_val"
    display_env_apply play
    printf '%s' "${VKD3D_SWAPCHAIN_PRESENT_MODE:-}"
  )
  assert_eq "present_mode=$in_val" "$got_val" "$want_val"
done

# 7. GE-Proton Steam Overlay Wayland layer + 64-bit gameoverlayrenderer.so resolution.
mkdir -p \
  "$tmp_proton/files/share/steam-overlay-wayland/implicit_layer.d" \
  "$tmp_proton/files/share/X11/locale" \
  "$tmp_proton/fake-steam/ubuntu12_32" \
  "$tmp_proton/fake-steam/ubuntu12_64"
touch "$tmp_proton/fake-steam/ubuntu12_32/gameoverlayrenderer.so"
touch "$tmp_proton/fake-steam/ubuntu12_64/gameoverlayrenderer.so"
(
  unset WINE_GRAPHICS_DRIVER WINE_WAYLAND_STEAM_OVERLAY_LAYER VK_ADD_IMPLICIT_LAYER_PATH \
    VK_IMPLICIT_LAYER_PATH WINE_DISABLE_VULKAN_FULLSCREEN_HACK XLOCALEDIR VICTORY_WINE_LD_PRELOAD \
    DISABLE_WINE_WAYLAND_STEAM_OVERLAY_LAYER DISABLE_VK_LAYER_VALVE_steam_overlay_1 \
    GAMESCOPE_WAYLAND_DISPLAY LD_PRELOAD STEAM_OVERLAY_PRELOAD
  export WAYLAND_DISPLAY=wayland-0
  export PROTON_DIR="$tmp_proton"
  export VICTORY_WAYLAND=1
  export SteamGameId=987654321
  export STEAM_OVERLAY_ROOT="$tmp_proton/fake-steam"
  display_env_apply play
  [ "$VICTORY_WINE_LD_PRELOAD" = "$tmp_proton/fake-steam/ubuntu12_64/gameoverlayrenderer.so" ]
  [ "$WINE_WAYLAND_STEAM_OVERLAY_LAYER" = "1" ]
  [ "$VK_ADD_IMPLICIT_LAYER_PATH" = "$tmp_proton/files/share/steam-overlay-wayland/implicit_layer.d" ]
  [ -z "${VK_IMPLICIT_LAYER_PATH:-}" ]
  [ "$WINE_DISABLE_VULKAN_FULLSCREEN_HACK" = "0" ]
  [ "$XLOCALEDIR" = "$tmp_proton/files/share/X11/locale" ]
) && pass=$((pass + 1)) || { echo "FAIL [wayland-steam-overlay-layer]" >&2; fail=$((fail + 1)); }

# 8. 32-bit gameoverlayrenderer.so in LD_PRELOAD is ignored in favour of 64-bit; opt-outs disable layer.
(
  unset WINE_WAYLAND_STEAM_OVERLAY_LAYER VK_ADD_IMPLICIT_LAYER_PATH VICTORY_WINE_LD_PRELOAD \
    DISABLE_WINE_WAYLAND_STEAM_OVERLAY_LAYER DISABLE_VK_LAYER_VALVE_steam_overlay_1 \
    GAMESCOPE_WAYLAND_DISPLAY STEAM_OVERLAY_ROOT
  export WAYLAND_DISPLAY=wayland-0
  export PROTON_DIR="$tmp_proton"
  export VICTORY_WAYLAND=1
  export LD_PRELOAD="$tmp_proton/fake-steam/ubuntu12_32/gameoverlayrenderer.so:$tmp_proton/fake-steam/ubuntu12_64/gameoverlayrenderer.so"
  display_env_apply play
  [ "$VICTORY_WINE_LD_PRELOAD" = "$tmp_proton/fake-steam/ubuntu12_64/gameoverlayrenderer.so" ]
  [ "$WINE_WAYLAND_STEAM_OVERLAY_LAYER" = "1" ]
) && pass=$((pass + 1)) || { echo "FAIL [ld-preload-64bit-filter]" >&2; fail=$((fail + 1)); }

(
  unset WINE_WAYLAND_STEAM_OVERLAY_LAYER VK_ADD_IMPLICIT_LAYER_PATH VICTORY_WINE_LD_PRELOAD \
    GAMESCOPE_WAYLAND_DISPLAY
  export WAYLAND_DISPLAY=wayland-0
  export PROTON_DIR="$tmp_proton"
  export VICTORY_WAYLAND=1
  export SteamGameId=987654321
  export STEAM_OVERLAY_ROOT="$tmp_proton/fake-steam"
  export DISABLE_VK_LAYER_VALVE_steam_overlay_1=1
  display_env_apply play
  [ -z "${VICTORY_WINE_LD_PRELOAD:-}" ]
  [ -z "${WINE_WAYLAND_STEAM_OVERLAY_LAYER:-}" ]
  [ -z "${VK_ADD_IMPLICIT_LAYER_PATH:-}" ]
) && pass=$((pass + 1)) || { echo "FAIL [steam-overlay-disable-optout]" >&2; fail=$((fail + 1)); }

echo "test-display-env.sh: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
