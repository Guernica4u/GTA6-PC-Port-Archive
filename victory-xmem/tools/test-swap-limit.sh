#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source <(sed -n '/^swap_limit() {$/,/^}$/p' "$root/run.sh")
unset SWAP_MAX_MB
[[ $(swap_limit) == 2048M ]]
for mb in 0 2048 6144 12288 999999999; do
  [[ $(SWAP_MAX_MB=$mb swap_limit) == "${mb}M" ]]
done
for mb in -1 1.5 2G infinity 001 1000000000 '2 3'; do
  if SWAP_MAX_MB=$mb swap_limit 2>/dev/null; then
    echo "invalid swap limit accepted: $mb" >&2
    exit 1
  fi
done
# Both Proton and system Wine scopes must use the validated value.
[[ $(grep -Fc -- '-p "MemorySwapMax=$swap_max"' "$root/run.sh") == 2 ]]
echo "swap limit checks passed"
