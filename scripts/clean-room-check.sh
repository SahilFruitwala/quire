#!/usr/bin/env bash
# Run the clean-room provenance check (docs/CLEAN_ROOM.md) with no network and
# Python in isolated mode. It reads Quire files only and never opens MuPDF.
#   scripts/clean-room-check.sh [clean-room-check.py options]
set -euo pipefail
cd "$(dirname "$0")/.."
run=(python3 -I scripts/clean-room-check.py "$@")
if unshare -rn true 2>/dev/null; then
  exec unshare -rn "${run[@]}"   # new network namespace: no interfaces at all
fi
echo "note: unshare unavailable; running without a network namespace" >&2
exec "${run[@]}"
