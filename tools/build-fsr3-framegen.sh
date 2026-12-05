#!/bin/bash
# Builds the patched FSR 3 frame-generation passes that victory-gpu swaps in
# for AMD's (crates/victory-gpu/src/framegen/edge.rs), from the FidelityFX
# SDK source setup.sh fetches:
#   fg-edge/interpolation.dxil  the screen-edge fade (patches/fsr3-edge-fade.patch)
#   fg-vehicle/                 the player-vehicle correction
#                               (patches/fsr3-vehicle-mask.patch, on top of the
#                               edge fade), with or without the edge fade, and the
#                               passes that mark the vehicle
#                               (tools/fsr3-vehicle-mask.hlsl)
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

mkdir -p "$work/out/fg-vehicle"
patched vehicle fsr3-edge-fade fsr3-vehicle-mask
pass vehicle fg-vehicle/interpolation.dxil pass
pass vehicle fg-vehicle/interpolation-no-edge.dxil pass -DVICTORY_NO_EDGE_FADE=1
# The disocclusion pass compares depths by the depth's direction: one of
# each, the generator's flags pick one.
pass vehicle fg-vehicle/disocclusion.dxil disocclusion_mask_pass
pass vehicle fg-vehicle/disocclusion-inverted.dxil disocclusion_mask_pass -DFFX_FRAMEINTERPOLATION_OPTION_INVERTED_DEPTH=1
# Their root signature stays in: the host makes it from the bytecode.
for entry in Nearest:vehicle-nearest Mark:vehicle-mask Rows:vehicle-rows Columns:vehicle-columns Field:vehicle-field; do
  "$dxc" -T cs_6_0 -E "CS${entry%%:*}" -O3 -HV 2018 -Fo "$work/out/fg-vehicle/${entry#*:}.dxil" "$root/tools/fsr3-vehicle-mask.hlsl"
done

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
