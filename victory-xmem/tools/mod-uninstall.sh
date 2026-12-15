#!/bin/bash
# Cleanly uninstall an open-source mod tracked in local/mods/manifests/.
# Preserves shared files still owned by other installed mods and user config files
# (unless --purge-config is passed).
#
# Usage:
#   ./tools/mod-uninstall.sh <mod-id> [--force] [--purge-config] [--dry-run]
set -euo pipefail

root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)

if [ "$#" -lt 1 ]; then
  echo "usage: mod-uninstall.sh <mod-id> [--force] [--purge-config] [--dry-run]" >&2
  exit 2
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "[mods] ERROR: python3 is required to uninstall mods." >&2
  exit 1
fi

exec python3 "$root/tools/mod_manager.py" uninstall \
  --catalog "$root/config/mods-catalog.json" \
  --mods-dir "$root/local/mods" \
  "$@"
