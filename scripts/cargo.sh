#!/usr/bin/env bash
# Run cargo in WSL with the target dir on the Linux filesystem: building FreeRDP on
# /mnt/d (9p) is several times slower. Usage: scripts/cargo.sh test --workspace
set -euo pipefail
source "$HOME/.cargo/env"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/mstsc-linux/target}"
cd "$(dirname "$0")/.."
exec cargo "$@"
