#!/bin/bash
# Dynamically fetch and install (or update) an open-source mod into local/mods.
# Driven by config/mods-catalog.json and tools/mod_manager.py.
#
# Usage:
#   ./tools/mod-install.sh <mod-id> [--with-deps] [--replace-conflicts] [--dry-run]
#   ./tools/mod-install.sh --list [--json]
set -euo pipefail

root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)

if [ "$#" -lt 1 ]; then
  echo "usage: mod-install.sh <mod-id> [--with-deps] [--replace-conflicts] [--dry-run] | --list" >&2
  exit 2
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "[mods] ERROR: python3 is required to install mods." >&2
  exit 1
fi

if [ "$1" = "--list" ]; then
  shift
  exec python3 "$root/tools/mod_manager.py" list \
    --catalog "$root/config/mods-catalog.json" \
    --mods-dir "$root/local/mods" \
    "$@"
fi

exec python3 "$root/tools/mod_manager.py" install \
  --catalog "$root/config/mods-catalog.json" \
  --mods-dir "$root/local/mods" \
  "$@"
