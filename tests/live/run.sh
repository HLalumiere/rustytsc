#!/usr/bin/env bash
# rustytsc live test suite (docs/LIVE-TESTS.md). Run in a terminal inside WSL/Linux:
#   bash tests/live/run.sh [--only A1,D2] [--area graphics] [--resume] [--force E6]
# Build the session first (scripts/cargo.sh build -p rustytsc-session, plus --release for D5).
set -euo pipefail
cd "$(dirname "$0")/../.."
exec bash scripts/cargo.sh run -q -p livetest -- run "$@"
