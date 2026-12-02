#!/usr/bin/env bash
# Profile one release session through a few everyday scenarios, one after the other.
#
#   scripts/profile-session.sh FILE.rdp [rustytsc-session switches, e.g. /w:1600 /h:900]
#
# Starts the release build on the file (applied as written, --trust-file: use one you made
# yourself), waits for the sign-in, then runs each scenario on a timer (10 s to set it up,
# then 15 s recorded): CPU per thread (from /proc) and a perf profile (user space, all threads).
# Results go to local/profile/<stamp>/ (not committed): one report per scenario and the
# session's log. PERF= picks the perf binary; RUSTYTSC_DEBUG adds log topics to the
# stats one the script sets.
# The perf data itself is kept in ~/.cache/rustytsc/profile/<stamp>/.
set -u
cd "$(dirname "$0")/.."
file=${1:?usage: scripts/profile-session.sh FILE.rdp [switches]}
shift
bin=${RUSTYTSC_BIN:-$HOME/.cache/rustytsc/target/release/rustytsc-session}
perf=${PERF:-$(ls /usr/lib/linux-tools/*/perf 2>/dev/null | tail -1)}
[ -x "$bin" ] || { echo "no release build at $bin (scripts/cargo.sh build --release -p rustytsc-session)"; exit 1; }
[ -x "$perf" ] || { echo "no perf (sudo apt-get install linux-tools-generic, or set PERF=)"; exit 1; }
stamp=$(date +%Y-%m-%d_%H%M%S)
out=local/profile/$stamp
# perf data stays on the Linux file system: on the Windows drive (/mnt/...) perf cannot
# finish its file and the profile comes out empty.
data=$HOME/.cache/rustytsc/profile/$stamp
mkdir -p "$out" "$data"
secs=${PROFILE_SECS:-15}
lead=${PROFILE_LEAD:-10}
hz=$(getconf CLK_TCK)

scenarios=(
    "idle|Leave the desktop alone: nothing moving, no overlay, pointer outside the window."
    "typing|Type continuously in Notepad (hold a key down if you like)."
    "drag|Drag a remote window around continuously, in circles."
    "video|Play a YouTube video fullscreen inside the remote desktop."
    "scroll|Scroll a long web page or document up and down continuously."
)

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
RUSTYTSC_DEBUG=${RUSTYTSC_DEBUG:+$RUSTYTSC_DEBUG,}stats "$bin" "$file" --trust-file "$@" >"$out/session.log" 2>&1 &
pid=$!
echo "Sign in when asked (the session's own prompts)."
until grep -q "signed in to the remote computer" "$out/session.log" 2>/dev/null; do
    kill -0 "$pid" 2>/dev/null || { echo "The session ended before signing in; see $out/session.log"; exit 1; }
    sleep 0.5
done
sleep 2
echo
echo "Signed in. The scenarios run on a timer, nothing to press here (your keyboard stays"
echo "with the session): each one gives you ${lead} s to get it going, then records ${secs} s."
echo "A bell rings when recording starts and stops. Keep this terminal in view."

for s in "${scenarios[@]}"; do
    name=${s%%|*}
    what=${s#*|}
    kill -0 "$pid" 2>/dev/null || { echo "The session ended."; break; }
    echo
    echo "=== NEXT: $name. $what"
    for ((n = lead; n > 0; n--)); do
        printf "\r  recording starts in %2d s " "$n"
        sleep 1
    done
    printf "\r\a  RECORDING %s for %d s: keep going...        \n" "$name" "$secs"
    report="$out/$name.txt"
    before=$(ticks "$pid")
    "$perf" record -q -F 999 -e cpu-clock --all-user -p "$pid" -o "$data/$name.data" -- sleep "$secs" 2>"$out/$name.perf-errors" || echo "  perf record failed: see $out/$name.perf-errors"
    after=$(ticks "$pid")
    printf "\a  done recording %s\n" "$name"
    {
        echo "== $name: CPU per thread over ${secs} s (100% = one core; user + kernel)"
        join <(echo "$before" | sort) <(echo "$after" | sort) |
            awk -v hz="$hz" -v secs="$secs" 'function pc(t) { return 100 * t / hz / secs }
                { du = $6 - $3; dk = $7 - $4; tu += du; tk += dk
                  if (du + dk > 0) printf "  %-20s %5.1f%%  (%.1f + %.1f)\n", $2, pc(du + dk), pc(du), pc(dk) }
                END { printf "  %-20s %5.1f%%  (%.1f + %.1f)\n", "total", pc(tu + tk), pc(tu), pc(tk) }'
        echo "== by library"
        "$perf" report -i "$data/$name.data" --stdio -q --sort dso 2>/dev/null | head -15
        echo "== by function"
        "$perf" report -i "$data/$name.data" --stdio -q --sort dso,sym 2>/dev/null | head -40
    } >"$report"
    sed -n '1,/^== by library/p' "$report" | head -n -1
done

echo
echo "Done. Close the session window when you like, then tell Claude the profile is finished."
wait "$pid"
