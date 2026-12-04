#!/bin/bash
# Builds the patched FSR 3 frame-generation passes that victory-gpu swaps in
# for AMD's (crates/victory-gpu/src/framegen/edge.rs), from the FidelityFX
# SDK source setup.sh fetches:
#   fg-edge/interpolation.dxil  the screen-edge fade (patches/fsr3-edge-fade.patch)
# usage: build-fsr3-framegen.sh <dxc> <fidelityfx-sdk> <output-directory>
set -euo pipefail

root=$(dirname "$(readlink -f "$0")")/..
if (( $# != 3 )); then
  echo "usage: $0 <dxc> <fidelityfx-sdk> <output-directory>" >&2
  exit 1
fi
dxc=$1
source_sdk=$(realpath -e -- "$2")
out=$(realpath -m -- "$3")
kit=Kits/FidelityFX
fi_dir=$kit/framegeneration/fsr3
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

# A copy of the SDK's api and fsr3 folders in $work/<name>, with the patches given.
patched() {
  local sdk=$work/$1; shift
  mkdir -p "$sdk/$kit/framegeneration"
  cp -R -- "$source_sdk/$kit/api" "$sdk/$kit/"
  cp -R -- "$source_sdk/$fi_dir" "$sdk/$kit/framegeneration/"
  chmod -R u+w "$sdk"
  for p in "$@"; do
    patch --directory="$sdk" --strip=1 --batch --forward --fuzz=0 --quiet --input="$root/patches/$p.patch"
  done
}

# One of the SDK's passes, from the copy $1, into $out/$2.
pass() {
  local sdk=$work/$1 name=$2 shader=$3; shift 3
  "$dxc" -T cs_6_2 -E CS -O3 -HV 2018 \
    -DFFX_GPU=1 -DFFX_HLSL=1 -DFFX_HALF=0 "$@" \
    -I "$sdk/$fi_dir/include/gpu" -Qstrip_rootsignature \
    -Fo "$work/out/$name" "$sdk/$fi_dir/internal/shaders/ffx_frameinterpolation_$shader.hlsl"
}

mkdir -p "$work/out/fg-edge"
patched edge fsr3-edge-fade
pass edge fg-edge/interpolation.dxil pass

for f in "$work"/out/*/*.dxil; do
  if [[ $(head -c 4 "$f") != DXBC ]]; then
    echo "dxc did not write a DXBC container for ${f#"$work/out/"}" >&2
    exit 1
  fi
done
for d in "$work"/out/*; do
  rm -rf -- "${out:?}/${d##*/}"
  mkdir -p -- "$out"
  mv -T -- "$d" "$out/${d##*/}"
done
echo "built the patched frame-generation passes in $out"
