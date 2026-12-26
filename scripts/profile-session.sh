#!/usr/bin/env bash
# Profile one release session through a few everyday scenarios, one after the other.
#
#   scripts/profile-session.sh FILE.rdp [rustytsc-session switches, e.g. /w:1600 /h:900]
#
# Starts the release build on the file (applied as written, --trust-file: use one you made
# yourself), waits for the sign-in, then runs the scenarios. What to do shows over the
# session, in the live tests' panel, so it can be followed in full screen: each scenario
# starts at a click on its Start button, and 5 s later (PROFILE_LEAD=) 15 s (PROFILE_SECS=)
# are recorded: CPU per thread (from /proc), a perf profile (user space, all threads) and
# the session's own frame rates, which tell whether it was the scenario it says.
# Ctrl+Alt+Shift+F11 moves the panel, or hides it.
# PROFILE_ONLY="drag video" runs those scenarios only (idle, typing, drag, video, scroll).
# Results go to local/profile/<stamp>/ (not committed): one report per scenario and the
# session's log. PERF= picks the perf binary; a --debug= switch adds log topics to the
# stats one the script sets.
# The perf data itself is kept in ~/.cache/rustytsc/profile/<stamp>/.
set -u
cd "$(dirname "$0")/.."
file=${1:?usage: scripts/profile-session.sh FILE.rdp [switches]}
shift
bin=${RUSTYTSC_BIN:-$HOME/.cache/rustytsc/target/release/rustytsc-session}
perf=${PERF:-$(ls /usr/lib/linux-tools/*/perf 2>/dev/null | tail -1)}
# Newer Ubuntu releases have it at /usr/bin/perf alone.
[ -n "$perf" ] || perf=$(command -v perf)
[ -x "$bin" ] || { echo "no release build at $bin (scripts/cargo.sh build --release -p rustytsc-session)"; exit 1; }
[ -x "$perf" ] || { echo "no perf (sudo apt-get install linux-tools-generic, or set PERF=)"; exit 1; }
# The kernel may refuse perf to a user (kernel.perf_event_paranoid, which a restart sets
# back): everything but the perf profile is measured then.
if ! "$perf" record -q -F 999 -e cpu-clock --all-user -o /dev/null -- true > /dev/null 2>&1; then
    echo "note: perf may not record here (kernel.perf_event_paranoid is $(cat /proc/sys/kernel/perf_event_paranoid)): no breakdown by function, the rest is measured"
    perf=
fi
stamp=$(date +%Y-%m-%d_%H%M%S)
out=local/profile/$stamp
# perf data stays on the Linux file system: on the Windows drive (/mnt/...) perf cannot
# finish its file and the profile comes out empty.
data=$HOME/.cache/rustytsc/profile/$stamp
mkdir -p "$out" "$data"
secs=${PROFILE_SECS:-15}
lead=${PROFILE_LEAD:-5}
hz=$(getconf CLK_TCK)

scenarios=(
    "idle|Close or pause anything that moves (video, animated pages).|Hands off the mouse and keyboard."
    "typing|Open Notepad and click in it once this has started.|Type without stopping (or hold a key down)."
    "drag|Have a window ready to drag, nothing else moving.|Drag it around in circles without stopping."
    "video|Start a video, full screen in the remote desktop.|Let it play; leave the mouse alone."
    "scroll|Pause the video and open a long web page.|Scroll it up and down without stopping."
)
if [ -n "${PROFILE_ONLY:-}" ]; then
    chosen=()
    for want in $PROFILE_ONLY; do
        found=
        for s in "${scenarios[@]}"; do [ "${s%%|*}" = "$want" ] && found=1 && chosen+=("$s"); done
        [ -n "$found" ] || { echo "PROFILE_ONLY: no scenario \"$want\""; exit 1; }
    done
    scenarios=("${chosen[@]}")
fi

# The panel over the session: lines to it, and its button's answers (crates/panelproto).
pipes=$(mktemp -d)
trap 'rm -rf "$pipes"' EXIT
mkfifo "$pipes/to" "$pipes/from"
exec {to}<>"$pipes/to" {from}<>"$pipes/from"
# panel TITLE PROGRESS BUTTON [LINE...]: a LINE starts with - (a step).
panel() {
    local title=$1 progress=$2 button=$3 lines
    shift 3
    lines=$(printf '%s\\n' "$@")
    printf 'case\tProfile\t%s\t%s\t%s\t%s\n' "$title" "$progress" "$button" "${lines%\\n}" >&"$to"
}
# clicked: wait for the panel's button (status 1 if the session ended first).
clicked() {
    local answer
    while kill -0 "$pid" 2>/dev/null; do
        read -r -t 1 -u "$from" answer && [ "$answer" = done ] && return 0
    done
    return 1
}

# User and kernel ticks of every thread: "tid comm user kernel" per line.
ticks() {
    for t in /proc/"$1"/task/*; do
        [ -r "$t/stat" ] || continue
        # comm may contain spaces: take the fields after the last ')'.
        local s rest
        s=$(cat "$t/stat" 2>/dev/null) || continue
        rest=${s##*) }
        set -- $rest
        local comm
        comm=$(cat "$t/comm")
        printf "%s %s %s %s\n" "${t##*/}" "${comm// /_}" "${12}" "${13}"
    done
}

echo "Results: $out"
"$bin" "$file" --trust-file --debug=stats --test-fd=4,5 "$@" \
    4<"$pipes/to" 5>"$pipes/from" {to}>&- {from}<&- >"$out/session.log" 2>&1 &
pid=$!
echo "Sign in when asked (the session's own prompts)."
until grep -q "signed in to the remote computer" "$out/session.log" 2>/dev/null; do
    kill -0 "$pid" 2>/dev/null || { echo "The session ended before signing in; see $out/session.log"; exit 1; }
    sleep 0.5
done
echo
echo "Signed in. What to do next shows over the session, top right (Ctrl+Alt+Shift+F11 moves"
echo "it): click its Start button when you are ready. Nothing to press here."

n=0
for s in "${scenarios[@]}"; do
    IFS='|' read -r name ready what <<<"$s"
    n=$((n + 1))
    echo
    echo "=== $n/${#scenarios[@]}: $name. $ready $what"
    panel "$name" "$n/${#scenarios[@]}" "Start" "-$ready" "-Click Start: recording begins ${lead} s later, for ${secs} s." "-$what"
    clicked || { echo "The session ended."; break; }
    # (Drawn once, not counted down: the panel must cost nothing while this is measured.)
    panel "$name" "$n/${#scenarios[@]}" "" "-$what" "-Keep going until this changes (about $((lead + secs)) s)."
    sleep "$lead"
    printf "\a  RECORDING %s for %d s\n" "$name" "$secs"
    from_line=$(($(wc -l <"$out/session.log") + 1))
    report="$out/$name.txt"
    before=$(ticks "$pid")
    # The time is the same whether perf records or not (it is refused at once, if at all).
    if [ -z "$perf" ] || ! "$perf" record -q -F 999 -e cpu-clock --all-user -p "$pid" -o "$data/$name.data" -- sleep "$secs" 2>"$out/$name.perf-errors"; then
        [ -z "$perf" ] || echo "  perf record failed: see $out/$name.perf-errors"
        sleep "$secs"
    fi
    after=$(ticks "$pid")
    printf "\a  done recording %s\n" "$name"
    panel "$name" "$n/${#scenarios[@]}" "" "-Recorded: you can stop."
    {
        echo "== $name: CPU per thread over ${secs} s (100% = one core; user + kernel)"
        join <(echo "$before" | sort) <(echo "$after" | sort) |
            awk -v hz="$hz" -v secs="$secs" 'function pc(t) { return 100 * t / hz / secs }
                { du = $6 - $3; dk = $7 - $4; tu += du; tk += dk
                  if (du + dk > 0) printf "  %-20s %5.1f%%  (%.1f + %.1f)\n", $2, pc(du + dk), pc(du), pc(dk) }
                END { printf "  %-20s %5.1f%%  (%.1f + %.1f)\n", "total", pc(tu + tk), pc(tu), pc(tk) }'
        echo "== frames and input meanwhile (every 5 s)"
        tail -n "+$from_line" "$out/session.log" | grep -a ' perf: ' | sed 's/, classic paints:.*//; s/^ */  /'
        if [ -n "$perf" ]; then
            echo "== by library"
            "$perf" report -i "$data/$name.data" --stdio -q --sort dso 2>/dev/null | head -15
            echo "== by function"
            "$perf" report -i "$data/$name.data" --stdio -q --sort dso,sym 2>/dev/null | head -40
        fi
    } >"$report"
    sed '/^== by library/,$d' "$report"
done

if kill -0 "$pid" 2>/dev/null; then
    echo
    echo "Done. Close the session (its panel has a button), then tell Claude the profile is finished."
    panel "all recorded" "" "Close the session" "-That was all of it, thank you."
    clicked && printf 'close\n' >&"$to"
    wait "$pid"
fi
echo "Results: $out"
