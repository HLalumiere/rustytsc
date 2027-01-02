#!/usr/bin/env bash
# The checks before a merge, on this computer: GitHub runs none of them by itself
# (.github/workflows/ci.yml has them for when they are started there by hand).
#
#   scripts/check.sh [PART...]    all, if none is named
#
#   test      the unit tests, and the decoder's with the system's FFmpeg too
#   clippy    clippy, whose warnings are errors, both ways
#   smoke     every smoke test (scripts/smoke.sh), JOBS at once (4)
#   audit     known flaws in the crates we use (needs cargo-audit)
#   newer     whether FreeRDP has a newer release than ours (asks its repository)
#
# A smoke test that fails on a busy computer is run again alone, and counts by that. What
# each part said is in LOGS (/tmp/rt-check, which has to be yours). A part that can't run
# here is named at the end, and counts as not checked.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
ALL=(test clippy smoke audit newer)
parts=("$@"); [ $# -gt 0 ] || parts=("${ALL[@]}")
for part in "${parts[@]}"; do
    [[ " ${ALL[*]} " == *" $part "* ]] || { sed -n '2,/^set/p' "$0" | grep '^#'; exit 2; }
done
LOGS=${LOGS:-/tmp/rt-check}; mkdir -p "$LOGS" && [ -O "$LOGS" ] || { echo "$LOGS isn't yours"; exit 2; }
cargo() { bash scripts/cargo.sh "$@"; }

test() { cargo test --workspace --locked && cargo test -p media --features system-ffmpeg --locked; }
clippy() {
    cargo clippy --no-deps --workspace --all-targets --locked -- -D warnings &&
        cargo clippy --no-deps -p media --features system-ffmpeg --all-targets --locked -- -D warnings
}
smoke() {
    local name failed=0
    bash scripts/smoke.sh --check || return 1
    bash scripts/smoke.sh --jobs "${JOBS:-4}" --logs "$LOGS/smoke" && return
    # (By the table at its end: a line for each, with what became of it.)
    while read -r name; do
        echo "again, alone: $name"
        bash scripts/smoke.sh --no-build --logs "$LOGS/smoke" "$name" || failed=1
    done < <(grep -lE '^(FAIL|FAILED)' "$LOGS"/smoke/*.log | xargs -rn1 basename -s .log)
    return "$failed"
}
audit() { command -v cargo-audit > /dev/null || { echo "cargo-audit isn't installed: cargo install --locked cargo-audit" > "$LOGS/audit.why"; return 77; }; cargo audit; }
newer() { bash scripts/newer-releases.sh; }

begun=$SECONDS
run() {
    local part=$1 since=$SECONDS how=0
    rm -f "$LOGS/$part.why"
    "$part" > "$LOGS/$part.log" 2>&1 || how=$?
    echo "$how $((SECONDS - since))" > "$LOGS/$part.how"
}
echo "the logs are in $LOGS"
# The smoke tests measure time and start the programs that are built: they come after the
# rest, which is side by side.
late=
for part in "${parts[@]}"; do if [ "$part" = smoke ]; then late=1; else run "$part" & fi; done
wait
[ -z "$late" ] || run smoke

failed=0 left=()
for part in "${parts[@]}"; do
    read -r how took < "$LOGS/$part.how"
    case $how in
        0) printf '  good     %-7s %5s s\n' "$part" "$took" ;;
        77) left+=("$(cat "$LOGS/$part.why")") ;;
        *) printf '  FAILED   %-7s %5s s  %s\n' "$part" "$took" "$LOGS/$part.log"; failed=1 ;;
    esac
done
for one in "${left[@]}"; do printf '  NOT RUN  %s\n' "$one"; done
echo "in $((SECONDS - begun)) s"
exit "$failed"
