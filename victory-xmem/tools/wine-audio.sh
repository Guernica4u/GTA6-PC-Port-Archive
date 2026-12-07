#!/bin/bash
# Builds Wine's spatial audio and PulseAudio driver with patches/wine-audio.patch
# for the Wine this checkout runs, and puts them in that Wine (the originals
# kept beside them as *.orig). `tools/wine-audio.sh undo` puts the originals
# back. See docs/AUDIO-STUTTER.md.
#
# Only for a plain Wine of an upstream release (`wine --version` is
# `wine-X.Y`), such as a wine-11.22 used as PROTON=: Proton's Wine is a fork,
# and these two files built from upstream may not match its other parts.
set -euo pipefail
source "$(dirname "$(readlink -f "$0")")/../env.sh"
deps=$root/deps
patch=$root/patches/wine-audio.patch
src=$deps/wine-audio-src
build=$deps/wine-audio-build

ver=$("$WINE_BIN" --version)
if [[ ! $ver =~ ^wine-[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
  echo "the Wine here is '$ver', not a plain upstream release: not patching it (see docs/AUDIO-STUTTER.md)"
  exit 1
fi
lib=$(cd "$(dirname "$WINE_BIN")/../lib/wine" 2>/dev/null && pwd) || { echo "no lib/wine beside $WINE_BIN"; exit 1; }
files=(x86_64-windows/mmdevapi.dll x86_64-unix/winepulse.so)

if [ "${1:-}" = undo ]; then
  for f in "${files[@]}"; do
    if [ -f "$lib/$f.orig" ]; then mv -f "$lib/$f.orig" "$lib/$f"; echo "restored $lib/$f"; fi
  done
  exit 0
fi
if pgrep -f 'victory\.exe' >/dev/null; then
  echo "the game is running: close it first (it has these files loaded)"
  exit 1
fi
for f in "${files[@]}"; do
  if [ ! -w "$lib/$f" ]; then echo "cannot write $lib/$f"; exit 1; fi
done

if [ ! -d "$src/.git" ]; then
  git init -q "$src"
  git -C "$src" remote add origin "${WINE_GIT:-https://gitlab.winehq.org/wine/wine.git}"
fi
stamp="$ver $(sha256sum < "$patch")"
if [ "$(cat "$src/.git/audio-stamp" 2>/dev/null)" != "$stamp" ]; then
  echo "fetching wine $ver"
  git -C "$src" fetch -q --depth 1 origin "$ver"
  git -C "$src" reset -q --hard
  git -C "$src" checkout -q --detach FETCH_HEAD
  git -C "$src" apply --index "$patch"
  echo "$stamp" > "$src/.git/audio-stamp"
  rm -rf "$build"
fi
mkdir -p "$build"
if [ ! -f "$build/Makefile" ]; then
  echo "configuring wine (a few minutes)"
  (cd "$build" && "$src/configure" --enable-win64 --without-x --without-wayland --without-freetype \
    --without-vulkan --without-gstreamer --without-cups --without-sane --without-v4l2 --without-gphoto \
    --without-krb5 --without-netapi --without-opencl --without-pcap --without-usb --without-oss \
    --without-alsa --without-ffmpeg --disable-tests > "$deps/wine-audio.log" 2>&1) || { tail -20 "$deps/wine-audio.log"; exit 1; }
fi
echo "building mmdevapi.dll and winepulse.so"
nice make -C "$build" -j"$(nproc)" dlls/mmdevapi/x86_64-windows/mmdevapi.dll dlls/winepulse.drv/winepulse.so \
  >> "$deps/wine-audio.log" 2>&1 || { tail -30 "$deps/wine-audio.log"; exit 1; }
built=("$build/dlls/mmdevapi/x86_64-windows/mmdevapi.dll" "$build/dlls/winepulse.drv/winepulse.so")
for i in 0 1; do
  f=${files[$i]}
  if [ ! -f "$lib/$f.orig" ]; then cp -a "$lib/$f" "$lib/$f.orig"; fi
  cp "${built[$i]}" "$lib/$f"
  echo "installed $lib/$f (original: $f.orig)"
done
