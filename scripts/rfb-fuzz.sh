#!/usr/bin/env bash
# Fuzz the RFB crate with `cargo fuzz` (libFuzzer): bytes no server would send, looked
# for by what they reach in the code. Each target (crates/rfb/fuzz/fuzz_targets) hands
# its bytes to the crate as a server's side of a session; a panic, a hang, memory past
# the limit or a drawing step outside the surface is a finding.
#
#   scripts/rfb-fuzz.sh                  every target, 60 seconds each
#   scripts/rfb-fuzz.sh tight zrle 600   these targets, ten minutes each
#   scripts/rfb-fuzz.sh --list
#
# Needs nightly Rust and cargo-fuzz, which the project's own builds don't:
#   rustup toolchain install nightly --profile minimal && cargo install cargo-fuzz
# What the fuzzer learned is kept between runs (~/.cache/rustytsc/fuzz/corpus); the
# whole-session target starts from the recorded streams (crates/rfb/tests/streams).
# A finding is written to crates/rfb/fuzz/artifacts/TARGET/, and the script fails:
# `cargo +nightly fuzz run --fuzz-dir crates/rfb/fuzz TARGET FILE` plays it again, and
# once fixed its bytes belong in a test (src/replay_tests.rs).
# `cargo test -p rfb` rolls dice over the same ways in, on stable Rust: this is the
# longer look, run by hand.
set -u
cd "$(dirname "$0")/.."
fuzz=crates/rfb/fuzz
cache="${XDG_CACHE_HOME:-$HOME/.cache}/rustytsc/fuzz"
export CARGO_TARGET_DIR="$cache/target"
mapfile -t all < <(sed -n 's/^name = "\(.*\)"$/\1/p' "$fuzz/Cargo.toml" | grep -v '^rfb-fuzz$')

[ "${1:-}" = "--list" ] && { printf '%s\n' "${all[@]}"; exit 0; }
seconds=60
chosen=()
for arg in "$@"; do
    if [[ "$arg" =~ ^[0-9]+$ ]]; then
        seconds="$arg"
    elif printf '%s\n' "${all[@]}" | grep -qx -- "$arg"; then
        chosen+=("$arg")
    else
        echo "no target named $arg (--list names them)"; exit 2
    fi
done
[ ${#chosen[@]} -eq 0 ] && chosen=("${all[@]}")
cargo +nightly fuzz --version >/dev/null 2>&1 || {
    echo "needs nightly Rust and cargo-fuzz: rustup toolchain install nightly --profile minimal && cargo install cargo-fuzz"
    exit 2
}

cargo +nightly fuzz build --fuzz-dir "$fuzz" || exit 1
failed=0
for target in "${chosen[@]}"; do
    corpus="$cache/corpus/$target"
    mkdir -p "$corpus" "$fuzz/artifacts/$target"
    if [ "$target" = session ]; then
        for stream in $(find crates/rfb/tests/streams -name '*.bin' -size -64k); do
            [ -e "$corpus/$(basename "$stream")" ] || cp "$stream" "$corpus/"
        done
    fi
    log="$(mktemp)"
    cargo +nightly fuzz run --fuzz-dir "$fuzz" "$target" "$corpus" -- -max_total_time="$seconds" -max_len=65536 -timeout=20 -rss_limit_mb=3072 \
        -artifact_prefix="$fuzz/artifacts/$target/" -print_final_stats=1 >"$log" 2>&1
    status=$?
    runs="$(sed -n 's/^stat::number_of_executed_units: //p' "$log")"
    if [ "$status" = 0 ]; then
        echo "ok    $target: ${runs:-?} inputs in $seconds s, $(find "$corpus" -type f | wc -l) kept"
    else
        failed=$((failed + 1))
        echo "FAIL  $target: a finding (or the fuzzer didn't run)"
        grep -E "panicked|ERROR|SUMMARY|Test unit written|artifact_prefix" "$log" | head -8 | sed 's/^/        /'
        tail -5 "$log" | sed 's/^/        | /'
    fi
    rm -f "$log"
done
echo
echo "${#chosen[@]} targets, $failed with a finding"
[ "$failed" = 0 ]
