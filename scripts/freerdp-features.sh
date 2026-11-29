#!/usr/bin/env bash
# Print the FreeRDP features and client channels the vendored build actually enabled.
set -euo pipefail
target="${CARGO_TARGET_DIR:-$HOME/.cache/mstsc-linux/target}"
cache=$(find "$target" -name CMakeCache.txt -path '*freerdp-sys*' -printf '%T@ %p\n' | sort -nr | head -1 | cut -d' ' -f2)
[ -n "$cache" ] || { echo "no FreeRDP build found under $target" >&2; exit 1; }
echo "# $cache"
grep -E '^(WITH_[A-Z0-9_]+|CHANNEL_[A-Z0-9_]+_CLIENT):BOOL=' "$cache" \
  | grep -vE 'DEBUG|SERVER|SHADOW|PROXY|SAMPLE|TEST' | sed 's/:BOOL=/=/' | sort | column -c 160
