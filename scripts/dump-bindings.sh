#!/usr/bin/env bash
# Copy the latest generated freerdp-sys bindings to the given path (for reading/grepping).
set -euo pipefail
target="${CARGO_TARGET_DIR:-$HOME/.cache/mstsc-linux/target}"
f=$(find "$target" -path '*freerdp-sys*/out/bindings.rs' -printf '%T@ %p\n' | sort -nr | head -1 | cut -d' ' -f2)
[ -n "$f" ] || { echo "no bindings found; build freerdp-sys first" >&2; exit 1; }
cp "$f" "${1:-bindings.rs}"
wc -l "${1:-bindings.rs}"
