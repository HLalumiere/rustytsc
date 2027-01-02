#!/usr/bin/env bash
# Every smoke test, from the one list below (docs/archive/SMOKE-PLAN.md): each script on a
# headless desktop of its own (tests/smoke/headless-env.sh), then a table of what each
# did. CI, when started by hand with its tests, runs the list in parallel jobs, one per
# shard; here --jobs runs several scripts at once.
#
#   scripts/smoke.sh [--jobs N] [--ci] [--no-build] [--shard NAME] [--logs DIR] [NAME...]
#   scripts/smoke.sh --list | --shards | --check
#
#   NAME...       only these (as --list names them); else the shard's, else all
#   --jobs N      N scripts at once (1: one after another, its output shown as it goes).
#                 Each has its own desktop, bus, keyring, scratch folder and port, so they
#                 don't meet; what they share is the machine, and a check that times
#                 something can fail on a busy one. Run such a script again alone. The
#                 longest start first, so that none is left running by itself at the end.
#   --ci          what CI's runner has is required, script by script (SMOKE_REQUIRE_*):
#                 a check that would skip for want of it fails instead
#   SMOKE_SOUND_SOAK=600  remote sound plays that many seconds (90), as SMOKE_SOAK does
#                 for sound-smoke.sh alone
#   --no-build    run what is built, as it is (CI's jobs build in a step of their own,
#                 and --ci implies it)
#   --shard NAME  the scripts of one of CI's parallel jobs
#   --logs DIR    each script's output goes to DIR/NAME.log (default /tmp/rt-smoke,
#                 which has to be yours)
#   --list        the list: name, shard, script
#   --shards      the shards, as JSON
#   --check       the list is whole: every scripts/*-smoke.sh is in it or left out with
#                 a reason, CI's matrix has every shard, and no two scripts listen on the
#                 same port
#
# The programs are built first (scripts/cargo.sh build --workspace --bins --examples):
# the app and the session refuse each other when one of them is older, and every script
# that starts both then fails for a reason that has nothing to do with what it checks.
# Exits 1 if a script failed, 2 if it couldn't run or the build failed.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)

# The list. A shard is one of CI's parallel jobs, whatever fits: they are filled to take
# about as long as each other (the seconds are CI's, 2026-12-28), none longer than the
# launcher's script alone, which ends with the last of the packages' jobs. Seven and not
# more: GitHub runs 20 jobs of ours at once, CodeQL's included. What CI requires: its runner
# has it, so with --ci a check can't skip for want of it.
#
# name        shard     CI requires     script                    seconds
SUITE='
launcher      launcher  XVNC            launcher-smoke.sh         394
directory     directory -               directory-smoke.sh        273
gfx           directory GPU,H264        gfx-smoke.sh              91
sound         sound     PIPEWIRE        sound-smoke.sh            225
classic       sound     -               classic-smoke.sh          99
reconnect     sound     PIPEWIRE,GI     reconnect-smoke.sh        220
live          live      XVNC            live-smoke.sh             224
clip          live      GI,NOFUSE,APP   clip-smoke.sh             59
test-server   live      -               test-server.sh            17
rt-server     live      -               rt-server-smoke.sh        8
rail          live      GPU,GI          rail-smoke.sh             130
input         app       PIPEWIRE        input-smoke.sh            120
session       app       GPU             session-smoke.sh          77
shortcut      app       -               shortcut-smoke.sh         71
tabs          app       -               tabs-smoke.sh             61
devices       app       -               devices-smoke.sh          25
gateway       app       -               gateway-smoke.sh          6
vnc           vnc       XVNC,GI,FFMPEG  vnc-smoke.sh              209
display       vnc       GPU             display-smoke.sh          116
proxmox       vnc       XVNC            proxmox-smoke.sh          25
prefs         vnc       -               prefs-smoke.sh            33
consent       vnc       PROMPTER        consent-smoke.sh          29
rfb-servers   servers   XVNC,X11VNC,GI,FFMPEG  rfb-servers.sh     255
outputs       servers   GPU             outputs-smoke.sh          120
'
# Smoke scripts that aren't in the list, each with its reason.
LEFT_OUT='
flatpak-smoke.sh   needs the Flatpak installed: CI runs it, when started with its tests, in the job that builds the bundle
spice-smoke.sh     needs QEMU with its SPICE module, which the CI jobs lack so far
'

fail() { echo "smoke: $*" >&2; exit 2; }

# field NAME N: column N (1-based) of NAME's line in the list.
field() { awk -v n="$1" -v c="$2" '$1 == n { print $c }' <<< "$SUITE"; }
names() { awk 'NF { print $1 }' <<< "$SUITE"; }
shards() { awk 'NF && !seen[$2]++ { print $2 }' <<< "$SUITE"; }

# What each script listens on unless told otherwise: "PORT WHO" lines. The scripts' own
# defaults, and the live runner's (the test server it starts). A VNC server's display N
# is port 5900 + N (and its X display, which two servers can't share either).
ports() {
    local name script f
    for name in $(names); do
        script=$(field "$name" 4)
        f=$ROOT/scripts/$script
        [ "$script" = live-smoke.sh ] && f=$ROOT/crates/livetest/src/testserver.rs
        sed -n -E -e 's/^(RT_|SAMPLE_|TONE_|GATEWAY_|FRONT_)?PORT=\$\{.*:-([0-9]+)\}+$/\2/p' \
            -e 's/^pub const (VNC_)?PORT: u16 = ([0-9]+);$/\2/p' "$f" | sed "s/\$/ $name/"
        sed -n -E 's/^(L?VNC_DISPLAY|display)="?\$\{[A-Z_]*DISPLAY:-([0-9]+)\}"?$/\2/p' "$f" | awk -v n="$name" '{ print 5900 + $1, n }'
    done
}

check() {
    local bad=0 f n name script want have dup
    for f in "$ROOT"/scripts/*-smoke.sh "$ROOT/scripts/test-server.sh"; do
        n=${f##*/}
        awk -v s="$n" '$4 == s { found = 1 } END { exit !found }' <<< "$SUITE" && continue
        awk -v s="$n" '$1 == s { found = 1 } END { exit !found }' <<< "$LEFT_OUT" && continue
        echo "check: scripts/$n is a smoke script, and it is neither in the list nor left out with a reason"
        bad=1
    done
    # The examples of all the crates are built into one folder: two of one name, and a
    # script starts whichever was built last (an example that plays a tone aloud, where
    # a test server of that name was meant: 2026-12-23).
    dup=$(for f in "$ROOT"/crates/*/examples/*.rs; do basename "$f" .rs; done | sort | uniq -d | tr '\n' ' ')
    [ -z "$dup" ] || { echo "check: more than one crate has an example named: $dup"; bad=1; }
    for name in $(names); do
        script=$(field "$name" 4)
        [ "$(wc -w <<< "$script")" = 1 ] || { echo "check: $name is in the list twice"; bad=1; continue; }
        [ -f "$ROOT/scripts/$script" ] || { echo "check: $name's scripts/$script isn't there"; bad=1; }
    done
    # CI's matrix names every shard, and nothing else.
    want=$(shards | sort | tr '\n' ' ')
    have=$(sed -n -E 's/^ *shard: \[(.*)\]$/\1/p' "$ROOT/.github/workflows/ci.yml" | tr ',' '\n' | tr -d ' ' | sort | tr '\n' ' ')
    [ "$want" = "$have" ] || { echo "check: the shards are [ $want] and ci.yml's matrix has [ $have]"; bad=1; }
    # A port of its own for each script that listens: two of them can then run at once.
    for name in $(names); do
        script=$(field "$name" 4)
        for f in sample-server:SAMPLE_PORT rt-server:RT_PORT; do
            grep -q "^source .*tests/smoke/${f%%:*}.sh" "$ROOT/scripts/$script" || continue
            grep -q -E "^${f##*:}="'\$\{.*:-[0-9]+\}+$' "$ROOT/scripts/$script" \
                || { echo "check: scripts/$script uses tests/smoke/${f%%:*}.sh without a ${f##*:} of its own"; bad=1; }
        done
    done
    dup=$(ports | sort -n | awk '{ who[$1] = who[$1] " " $2; n[$1]++ } END { for (p in n) if (n[p] > 1) print p ":" who[p] }')
    [ -z "$dup" ] || { echo "check: the same port for more than one script: $dup"; bad=1; }
    [ "$bad" = 0 ] && echo "check: $(names | wc -l) scripts in $(shards | wc -l) shards, $(ports | wc -l) ports, each its own"
    return "$bad"
}

JOBS=1 CI_MODE= NO_BUILD= SHARD= LOGS=/tmp/rt-smoke
ONLY=()
while [ $# -gt 0 ]; do
    case $1 in
        --list) awk 'NF { printf "%-12s %-8s scripts/%s\n", $1, $2, $4 }' <<< "$SUITE"; exit 0 ;;
        --shards) shards | awk 'BEGIN { printf "[" } { printf "%s\"%s\"", (NR > 1 ? "," : ""), $1 } END { print "]" }'; exit 0 ;;
        --check) check; exit $? ;;
        --ci) CI_MODE=1 NO_BUILD=1 ;;
        --no-build) NO_BUILD=1 ;;
        --jobs) JOBS=${2:-}; shift ;;
        --jobs=*) JOBS=${1#*=} ;;
        --shard) SHARD=${2:-}; shift ;;
        --shard=*) SHARD=${1#*=} ;;
        --logs) LOGS=${2:-}; shift ;;
        --logs=*) LOGS=${1#*=} ;;
        -h | --help) sed -n '2,/^set -u/{/^set -u/d;s/^# \{0,1\}//;p}' "$0"; exit 0 ;;
        -*) fail "no option $1 (see --help)" ;;
        *) ONLY+=("$1") ;;
    esac
    shift
done
[[ $JOBS =~ ^[1-9][0-9]*$ ]] || fail "--jobs takes a number, not '$JOBS'"
[ -n "$LOGS" ] || fail "--logs takes a folder"
if [ -n "$SHARD" ]; then
    shards | grep -q -x -- "$SHARD" || fail "no shard '$SHARD' (there are: $(shards | tr '\n' ' '))"
fi
TODO=()
for name in $(names); do
    [ -z "$SHARD" ] || [ "$(field "$name" 2)" = "$SHARD" ] || continue
    [ ${#ONLY[@]} -eq 0 ] || [[ " ${ONLY[*]} " == *" $name "* ]] || continue
    TODO+=("$name")
done
for name in ${ONLY[@]+"${ONLY[@]}"}; do
    [ -n "$(field "$name" 4)" ] || fail "no smoke test '$name' (see --list)"
done
[ ${#TODO[@]} -gt 0 ] || fail "nothing to run"
if [ -z "$NO_BUILD" ]; then
    bash "$ROOT/scripts/cargo.sh" build -q --workspace --bins --examples || fail "the build failed: nothing was run"
fi
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
for f in rustytsc rustytsc-session livetest examples/fakesession; do
    [ -x "$BIN/$f" ] || fail "$BIN/$f is missing: scripts/cargo.sh build --workspace --bins --examples"
done
# The default's name is known to everyone on the machine: one that someone else made
# first, or a link, is refused (the logs would be written where they say, and the results
# read from them).
if [ "$LOGS" = /tmp/rt-smoke ]; then
    mkdir -m 700 "$LOGS" 2> /dev/null || { [ ! -L "$LOGS" ] && [ -d "$LOGS" ] && [ -O "$LOGS" ] && chmod 700 "$LOGS"; } \
        || fail "$LOGS isn't a folder of yours: remove it, or name another with --logs"
fi
mkdir -p "$LOGS" || fail "can't make $LOGS"
LOGS=$(cd "$LOGS" && pwd)
rm -f "$LOGS"/*.result

# counts LOG: "PASS FAIL SKIP", from a script's lines or the live runner's last one.
counts() {
    local done
    done=$(grep -E '^Done: [0-9]+ passed, [0-9]+ failed, [0-9]+ skipped' "$1" | tail -1)
    if [ -n "$done" ]; then
        sed -E 's/^Done: ([0-9]+) passed, ([0-9]+) failed, ([0-9]+) skipped.*/\1 \2 \3/' <<< "$done"
    else
        echo "$(grep -c '^PASS' "$1") $(grep -c '^FAIL' "$1") $(grep -c '^SKIP' "$1")"
    fi
}

# run_one NAME: the script, its output in $LOGS/NAME.log (shown too when they go one
# after another), and "status seconds" in $LOGS/NAME.result.
run_one() {
    local name=$1 script requires r rc t0=$SECONDS
    local -a vars=() cmd
    script=$(field "$name" 4)
    requires=$(field "$name" 3)
    if [ -n "$CI_MODE" ] && [ "$requires" != - ]; then
        for r in ${requires//,/ }; do vars+=("SMOKE_REQUIRE_$r=1"); done
    fi
    # Remote sound's long playback, for it alone: SMOKE_SOAK is also the hidden tab's
    # (classic), which keeps its own length.
    [ "$name" != sound ] || [ -z "${SMOKE_SOUND_SOAK:-}" ] || vars+=("SMOKE_SOAK=$SMOKE_SOUND_SOAK")
    if [ "$script" = live-smoke.sh ]; then
        # The live runner makes its own headless desktop.
        cmd=(bash "$ROOT/scripts/live-smoke.sh")
        [ -z "$CI_MODE" ] || cmd+=(--results-dir "$LOGS/live")
    else
        cmd=(bash "$ROOT/tests/smoke/headless-env.sh" bash "$ROOT/scripts/$script")
    fi
    if [ "$JOBS" = 1 ]; then
        [ -z "${GITHUB_ACTIONS:-}" ] || echo "::group::$name (scripts/$script)"
        env ${vars[@]+"${vars[@]}"} "${cmd[@]}" 2>&1 | tee "$LOGS/$name.log"
        rc=${PIPESTATUS[0]}
        [ -z "${GITHUB_ACTIONS:-}" ] || echo "::endgroup::"
    else
        env ${vars[@]+"${vars[@]}"} "${cmd[@]}" > "$LOGS/$name.log" 2>&1
        rc=$?
    fi
    echo "$rc $((SECONDS - t0))" > "$LOGS/$name.result"
    # One write, so lines of scripts ending together don't mix.
    local line
    line="$name: $([ "$rc" = 0 ] && echo passed || echo "FAILED (exit $rc)"), $(counts "$LOGS/$name.log" | awk '{ printf "%s passed, %s failed, %s skipped", $1, $2, $3 }'), $((SECONDS - t0)) s"
    if [ "$rc" != 0 ] && [ "$JOBS" != 1 ]; then
        line+=$'\n'$(grep -E '^FAIL' "$LOGS/$name.log" | head -20 | sed 's/^/    /')
        line+=$'\n'"    (the rest: $LOGS/$name.log)"
    fi
    echo "$line"
}

T0=$SECONDS
echo "smoke: ${#TODO[@]} script(s)${SHARD:+ of shard $SHARD}, $JOBS at once${CI_MODE:+, with the requirements of CI}; logs in $LOGS"
# Ended with us (an interrupt, a TERM, a hangup: a cancelled CI job): passed on to each
# script's headless environment, which stops what the script started; then we wait for
# them. Not to tee, which a script's last lines still go through.
pass_on() {
    local job p
    trap '' INT TERM HUP
    for job in $(jobs -p); do
        for p in $(pgrep -P "$job"); do
            [ "$(cat "/proc/$p/comm" 2> /dev/null)" = tee ] || kill -TERM "$p" 2> /dev/null
        done
    done
    wait
    echo "smoke: interrupted"
    exit 130
}
trap pass_on INT TERM HUP
# Several at once: by the list's seconds, the longest first (the table keeps the list's order).
ORDER=("${TODO[@]}")
[ "$JOBS" = 1 ] || mapfile -t ORDER < <(for name in "${TODO[@]}"; do echo "$(field "$name" 5) $name"; done | sort -s -k1,1nr | cut -d' ' -f2)
# In the background and waited for, also one at a time: a wait is what a trap can break.
running=0
for name in "${ORDER[@]}"; do
    while [ "$running" -ge "$JOBS" ]; do
        wait -n
        running=$((running - 1))
    done
    run_one "$name" &
    running=$((running + 1))
done
wait
trap - INT TERM HUP

# The table, here and on the run's page in CI.
failed=0 sum=0
table="| Script | Result | Passed | Failed | Skipped | Seconds |"$'\n'"|---|---|---:|---:|---:|---:|"
echo
printf '%-12s %-8s %7s %7s %8s %8s\n' script result passed failed skipped seconds
for name in "${TODO[@]}"; do
    read -r rc secs < "$LOGS/$name.result" 2> /dev/null || { rc=2 secs=0; }
    read -r p f s <<< "$(counts "$LOGS/$name.log")"
    [ "$rc" = 0 ] && result=passed || { result=FAILED; failed=$((failed + 1)); }
    sum=$((sum + secs))
    printf '%-12s %-8s %7s %7s %8s %8s\n' "$name" "$result" "$p" "$f" "$s" "$secs"
    table+=$'\n'"| $name | $result | $p | $f | $s | $secs |"
done
echo "smoke: $((${#TODO[@]} - failed)) of ${#TODO[@]} passed in $((SECONDS - T0)) s (the scripts' own time: $sum s)"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    { echo "### Smoke tests${SHARD:+: $SHARD}"; echo; echo "$table"; echo; } >> "$GITHUB_STEP_SUMMARY"
fi
[ "$failed" = 0 ]
