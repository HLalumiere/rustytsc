#!/usr/bin/env bash
# The live cases that need no one, as a smoke test: `livetest run --unattended` in the
# headless environment (tests/smoke/headless-env.sh), against the test server.
#
#   scripts/live-smoke.sh [--results-dir DIR] [--only IDS] [--area AREA]
#
# Runs the automatic cases that need no remote computer and no hands (docs/archive/SMOKE-PLAN.md),
# each judged from its log; exits 1 if one failed. Results go to DIR (default
# local/livetest), the logs to local/livetest/logs. Build first:
# scripts/cargo.sh build -p rustytsc-session -p rustytsc -p livetest.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
for f in "$BIN/livetest" "$BIN/rustytsc-session" "$BIN/rustytsc"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc-session -p rustytsc -p livetest"; exit 2; }
done
cd "$ROOT" || exit 2
exec bash tests/smoke/headless-env.sh "$BIN/livetest" run --unattended "$@"
