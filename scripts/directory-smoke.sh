#!/usr/bin/env bash
# Smoke test for the connections directory in the app: exports and imports in the
# manager, settings trusted by hand, a directory changed elsewhere or that can't be
# saved, and the dialog's settings. No server and no remote computer: connections are made
# by the fake session (crates/launcher/examples/fakesession.rs), through a script that
# keeps the file and the arguments the app gave it. What a question says and its buttons
# are found through the accessibility bus (tests/smoke/dir-a11y.py), files are chosen by
# typing their path into GTK's own file dialog, and the results are read from
# `rustytsc --list`, the files written and the app's log. These are the live cases
# (tests/live/cases.toml) it stands in for:
#   U12  an entry and the whole directory exported with a password (what goes in is said,
#        its saved password too); imported again: a wrong password is refused and asked
#        again, the group whose settings differ is asked about (Use Imported), the entry
#        already there too (Replace: its computer and account are back; Keep Both), and a
#        group with the same settings joins with no question. Meanwhile an editor of that
#        group is open: its Save asks (review 2026-12-26 #3);
#   U25  the manager's part of it: a copy of an export, someone else's, asks "Allow what
#        these connections ask for?" and names the drives; Cancel Import adds nothing;
#        Don't Allow brings it in without the drive its original has (as the session gets
#        them). The rest of U25 is scripts/consent-smoke.sh's;
#   U26  Trust These Settings…: the banner, the question naming the drives, Cancel, Trust
#        and Allow, a connection given as the user's own with its drive, Save to Directory,
#        and Save, after which the file opens trusted. (What the session does with a file
#        given so: consent-smoke.sh.);
#   U29  the directory's password changed elsewhere: Save a Copy… or Reload, no Keep Mine;
#        the copy, which the keyring opens, brings the change back;
#   U6   its logic: search, a switch and its undo arrow, advanced settings and their pages,
#        what greys what (Proxy, Span), the picker of monitors, the file saved. Not its
#        looks (sizes, tooltips, drop-downs);
#   W1   changes that couldn't be saved (review 2026-12-26 #4, #5): asked about when the
#        last window closes, and the auto-lock waits for them, then saves and locks. Its
#        app is left alone on another workspace for its idle minute while the others run;
#   W2   a click on a monitor in "Arrange your monitors" with a place half typed (review
#        2026-12-26 #1). With the real session, which is only asked, not connected.
#   W3   (no live case) an open connection saved to the directory, from its window's menu
#        and from its tab's button: the user's own (/v: with switches) with no question,
#        someone else's file asked about; it is the entry's session from then on, and what
#        a session of the entry gets later. One that couldn't be saved can be saved again.
#
# Usage: scripts/directory-smoke.sh [--keep]
#   CASES="U12 U29" runs only those. It runs itself inside tests/smoke/headless-env.sh (a
#   private bus and a throwaway keyring: the directories' keys never reach yours). Build
#   first: scripts/cargo.sh build -p rustytsc --bins --examples -p rustytsc-session. Needs
#   at-spi2-core (the accessibility bus). Without CASES or --keep, three parts run at once
#   (some 100 s: W1's minute). Logs and pictures in /tmp/rt-directory (1, 2 and 3 in it,
#   for the parts). However it ends (interrupted, past 5 minutes, an early exit) it stops
#   everything it started, but with --keep after the last case.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# The whole run is three at once, each with an environment and a folder of its own: the
# parts' lines come as each ends.
if [ -z "${CASES:-}" ] && [ -z "${RT_HEADLESS_DIR:-}" ] && [ "${1:-}" != --keep ]; then
    W=${SMOKE_DIR:-/tmp/rt-directory}
    mkdir -p -m 700 "$W" && [ -O "$W" ] || { echo "$W is someone else's: set SMOKE_DIR"; exit 2; }
    PARTS=() FAILED=0
    # (Each stops what it started, and says so.)
    trap 'kill "${PARTS[@]}" 2> /dev/null; wait; cat "$W"/[123].log; exit 130' INT TERM HUP
    n=0
    for c in "U12 W3" "U25 U26 U29" "W1 U6 W2"; do
        n=$(( n + 1 ))
        CASES=$c SMOKE_DIR=$W/$n bash "$0" > "$W/$n.log" 2>&1 &
        PARTS+=($!)
    done
    for n in 2 1 3; do
        wait "${PARTS[n - 1]}" || FAILED=1
        grep -aE "^(PASS|FAIL|---|  |[a-z(])" "$W/$n.log"
    done
    [ $FAILED = 0 ] && echo "every part passed" || echo "a part failed"
    echo "$(cat "$W"/[123].log | grep -ac "^PASS") passed, $(cat "$W"/[123].log | grep -ac "^FAIL") failed (logs and pictures in $W)"
    exit $FAILED
fi
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
FAKE=$BIN/examples/fakesession
W=${SMOKE_DIR:-/tmp/rt-directory}
FAILED=0
source "$ROOT/tests/smoke/headless-sway.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
for f in "$BIN/rustytsc" "$BIN/rustytsc-session" "$FAKE"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc --bins --examples -p rustytsc-session"; exit 2; }
done

# This run's apps and sessions (see smoke_kill) and sway.
OURS="^($BIN/rustytsc|$BIN/rustytsc-session|$FAKE)( |$)"
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    # (A case that failed half-way may have left its folder without the right to write.)
    chmod -R u+w "$W" 2> /dev/null
    smoke_term "$OURS"
    smoke_kill KILL "$OURS"
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the app, the sessions and sway"; stop; exit 130' INT TERM HUP
# Any other way out (set -u on an unset name, an exit of a helper) stops them too.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
smoke_watchdog 300

# --- Helpers -----------------------------------------------------------------------------

MANAGER='^rustytsc - Connection Manager$'
DIALOG='^rustytsc - Remote Desktop Connection$'

# The current app's windows: "X Y W H|TITLE", one a line.
cat > "$W/windows.py" <<'PY'
import json, sys
def walk(n):
    if n.get("pid") == int(sys.argv[1]):
        r, w = n["rect"], n["window_rect"]
        print("%d %d %d %d|%s" % (r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"], n.get("name") or ""))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
PY
windows() { swaymsg -t get_tree | python3 "$W/windows.py" "$APP"; }
titles() { windows | cut -d'|' -f2-; }
# rect_of ERE: "X Y W H" of the first window whose title matches.
rect_of() { windows | awk -F'|' -v t="$1" '$2 ~ t { print $1; exit }'; }
front() { swaymsg "[pid=$APP title=\"$1\"] focus" > /dev/null; sleep 0.2; }
close_window() { swaymsg "[pid=$APP title=\"$1\"] kill" > /dev/null; }
# wait_title ERE SECS: a window whose title matches; wait_gone: none left.
wait_title() {
    local i
    for i in $(seq $(( $2 * 10 ))); do titles | grep -qE -- "$1" && return 0; sleep 0.1; done
    return 1
}
wait_gone() {
    local i
    for i in $(seq $(( $2 * 10 ))); do titles | grep -qE -- "$1" || return 0; sleep 0.1; done
    return 1
}
# wait_line TEXT SECS: the log has that text (fixed, not a pattern).
wait_line() {
    local i
    for i in $(seq $(( $2 * 10 ))); do grep -aqF -- "$1" "$LOG" && return 0; sleep 0.1; done
    return 1
}
has() { grep -aqF -- "$1" "$LOG"; }
want() { has "$1" && pass "$ID: '$1'" || fail "$ID: no '$1'"; }
never() { has "$1" && fail "$ID: '$1'" || pass "$ID: no '$1'"; }
clean_log() {
    has "panicked" && fail "$ID: a panic (see $LOG)"
    ! grep -aqE "CRITICAL|\[ERROR\]" "$LOG" && pass "$ID: no unexpected errors" \
        || { fail "$ID: unexpected errors:"; grep -aE "CRITICAL|\[ERROR\]" "$LOG" | head -5; }
}
picture() { grim -s 0.5 "$W/$ID/$1.png" 2> /dev/null; }
ctrl() { timeout 10 "$W/vk" m0 s100 +29 m4 s50 "+$1" "-$1" m0 -29 s100; }

# ui COMMAND...: what the app shows, and its buttons, by what they say (dir-a11y.py).
ui() { timeout 30 python3 "$ROOT/tests/smoke/dir-a11y.py" "$APP" "$@"; }
# asked TEXT WHAT: a question (or a message) with that text shows within 10 s.
asked() {
    if ui wait 10 "$1"; then pass "$ID: $2"; return 0; fi
    fail "$ID: $2: nothing says '$1'"; picture "no-$(tr -cd 'a-z' <<< "${1,,}" | head -c 20)"
    return 1
}
# not_asked TEXT WHAT: nothing with that text shows now.
not_asked() { ui gone 0 "$1" && pass "$ID: $2" || fail "$ID: $2: '$1' shows"; }
press() { ui press "$1" || { fail "$ID: nothing to press called '$1'"; picture "no-button"; return 1; }; }

# The app's actions over D-Bus. bus_path MARKER: "NAME PATH" of the app's first window
# that has that action (a dialog: save-directory; the manager: lock).
bus_path() {
    local n p
    for n in $(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.ListNames | grep -o "':[0-9.]*'" | tr -d "'"); do
        [ "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.GetConnectionUnixProcessID "$n" 2> /dev/null)" = "(uint32 $APP,)" ] || continue
        for p in $(seq 1 30); do
            gdbus call --session --dest "$n" --object-path "/io/github/hlalumiere/rustytsc/window/$p" \
                --method org.gtk.Actions.List 2> /dev/null | grep -q "'$1'" && { echo "$n /io/github/hlalumiere/rustytsc/window/$p"; return 0; }
        done
    done
    return 1
}
# act "NAME PATH" ACTION: run a window action, as its menu item does.
act() {
    gdbus call --session --dest "${1% *}" --object-path "${1#* }" --method org.gtk.Actions.Activate "$2" '@av []' '@a{sv} {}' > /dev/null
}
# enabled "NAME PATH" ACTION: the action can be used now.
enabled() {
    gdbus call --session --dest "${1% *}" --object-path "${1#* }" --method org.gtk.Actions.Describe "$2" | grep -q '^((true'
}

# case_dirs ID: a case's own folders and log.
case_dirs() {
    ID=$1
    mkdir -p "$W/$ID/config" "$W/$ID/data"
    LOG=$W/$ID/app.log
    : > "$LOG"
}
# in_case CMD...: a command with the case's folders. One that may ask the keyring goes
# through timeout: while the script waits on a command, the watchdog can't end it.
in_case() { env XDG_CONFIG_HOME="$W/$ID/config" XDG_DATA_HOME="$W/$ID/data" GDK_BACKEND=wayland timeout 20 "$@"; }
listed() { in_case "$BIN/rustytsc" --list 2>&1; }
# The session: the fake one, once the file and the arguments it got are kept (given.rdp,
# given.args in the case's folder).
cat > "$W/session.sh" <<SH
#!/bin/bash
for a in "\$@"; do [[ "\$a" == *.rdp ]] && cp "\$a" "\$GIVEN.rdp"; done
printf '%s\n' "\$@" > "\$GIVEN.args"
exec "$FAKE" "\$@"
SH
chmod +x "$W/session.sh"
# start_app ARGS...: the app for the current case, its connections made by that (or SESSION).
# (Without the portal: the file dialogs are then windows of the app's own, which take a
# typed path.)
start_app() {
    env XDG_CONFIG_HOME="$W/$ID/config" XDG_DATA_HOME="$W/$ID/data" GDK_BACKEND=wayland GDK_DEBUG=no-portals GIVEN="$W/$ID/given" \
        setsid "$BIN/rustytsc" --new-instance --session-binary="${SESSION:-$W/session.sh}" --session-output=inherit "$@" >> "$LOG" 2>&1 < /dev/null &
    APP=$!
}
# manager: the app with the manager alone, in M its actions.
manager() {
    start_app --manager
    wait_title "$MANAGER" 15 || { fail "$ID: no manager"; return 1; }
    sleep 0.5
    M=$(bus_path lock) || { fail "$ID: the manager's actions aren't on the bus"; return 1; }
}
# ends SECS: the app ends by itself within SECS, with status 0.
ends() {
    local i rc
    for i in $(seq $(( $1 * 10 ))); do kill -0 "$APP" 2> /dev/null || break; sleep 0.1; done
    if kill -0 "$APP" 2> /dev/null; then
        fail "$ID: the app still runs ${1} s on ($(titles | tr '\n' ';'))"
        kill "$APP" 2> /dev/null
        return 1
    fi
    wait "$APP"; rc=$?
    [ "$rc" = 0 ] && pass "$ID: the app ended (exit $rc)" || fail "$ID: the app ended with $rc"
}
# settle: nothing of the last case left running (a case that failed may leave some).
settle() {
    local p
    [ -n "$APP" ] && kill -0 "$APP" 2> /dev/null || return 0
    p=$(pgrep -P "$APP")
    kill -KILL "$APP" $p 2> /dev/null; wait "$APP" 2> /dev/null; sleep 0.3
}
# choose TITLE PATH: the file dialog of that title, answered with a typed path.
choose() {
    wait_title "^$1\$" 10 || { fail "$ID: no '$1' (windows: $(titles | tr '\n' ';'))"; return 1; }
    sleep 0.4
    # (One that opens a file takes a path after Ctrl+L.)
    [[ "$1" == Export* || "$1" == Save* ]] && ctrl 30 || ctrl 38
    type_text "$2"; key 28
    wait_gone "^$1\$" 10 || { fail "$ID: '$1' stays"; picture stays; return 1; }
}
# export_to ACTION FILE: that export of the manager, with the password abcd.
export_to() {
    act "$M" "$1"
    ui wait 10 "Export with a password" || { fail "$ID: the export asks for no password"; return 1; }
    ui text | grep -a "^label.*go into one file" > "$W/$ID/export-says"
    front "$MANAGER"; type_text abcd; key 15 15; type_text abcd; key 28
    choose "Export Connections" "$2" || return 1
    ui wait 10 "Exported to $2" && [ -f "$2" ] || { fail "$ID: no $2"; return 1; }
}
# import_from ACTION FILE [PASSWORD]: that import of the manager, up to the file's
# password and with it.
import_from() {
    act "$M" "$1"
    choose "Import Connection Files or Exported Directories" "$2" || return 1
    [ -n "${3:-}" ] || return 0
    ui wait 10 "Password of the exported" || { fail "$ID: the import asks for no password"; return 1; }
    front "$MANAGER"; type_text "$3"; key 28
}
# rdp FILE LINE...: a connection file, as another program would write it.
rdp() { local f=$1; shift; printf '%s\r\n' "$@" > "$f"; }
# decoded FILE: a connection file as UTF-8 without CRs, whatever its encoding.
decoded() {
    if [ "$(head -c 2 "$1" | od -An -tx1 | tr -d ' ')" = fffe ]; then iconv -f UTF-16 -t UTF-8 "$1"; else sed '1s/^\xef\xbb\xbf//' "$1"; fi | tr -d '\r'
}
# row N: the Nth row of the manager's tree, chosen by a click.
row() { front "$MANAGER"; click 100 $(( 76 + 38 * $1 )); sleep 0.2; }
# search ERE TEXT: TEXT in the box of a dialog's window that searches its settings, on the
# line of "Show advanced settings".
search() {
    local x y b h _
    read -r x y _ <<< "$(rect_of "$1")"
    read -r _ b _ h <<< "$(ui place "Show _advanced settings")"
    click $(( x + 200 )) $(( y + b + h / 2 )); ctrl 30; type_text "$2"; sleep 0.4
}
run() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }

# --- The cases ---------------------------------------------------------------------------

AVC="Full colour H.264 (AVC444)"

# computer ERE HOST: HOST in the Computer field of that editor, which it opens in.
computer() { front "$1"; ctrl 30; type_text "$2"; }
# set_password: the case's directory gets the password abcd, from a terminal.
set_password() {
    : > "$W/$ID/password.log"
    in_case python3 "$ROOT/tests/smoke/pty-run.py" "$W/$ID/password.log" 15 --answer "assword" abcd --answer "gain" abcd -- "$BIN/rustytsc" --directory-password
    cat "$W/$ID/password.log"
}
tree_is() { [ "$(listed)" = "$1" ] && pass "$ID: $2" || fail "$ID: $2: the directory has $(listed | tr '\n' ';')"; }

case_U12() {
    local all=$W/all.rtd one=$W/one.rtd
    case_dirs U12
    mkdir -p "$W/U12/Lab"
    rdp "$W/U12/Lab/U12.rdp" "full address:s:first.invalid" "redirectclipboard:i:0"
    in_case "$BIN/rustytsc" --import="$W/U12/Lab" < /dev/null > "$W/U12/import.log" 2>&1
    manager || return
    # The group's own setting, and the entry's account.
    row 1; act "$M" edit
    wait_title '^rustytsc - Lab$' 10 || { fail "U12: no editor of the group"; return; }
    sleep 0.5; search '^rustytsc - Lab$' avc444; press "$AVC"
    press Save; wait_gone '^rustytsc - Lab$' 10 || { fail "U12: the group's editor stays"; return; }
    # (Its arrow opens the group.)
    click 22 114; sleep 0.3; row 2; act "$M" edit
    wait_title '^rustytsc - U12$' 10 || { fail "U12: no editor of the entry"; picture no-editor; return; }
    sleep 0.5; key 15; type_text test; key 15; type_text test
    press Save; wait_gone '^rustytsc - U12$' 10 || { fail "U12: the entry's editor stays"; return; }
    ui wait 5 "test (password saved)" || fail "U12: the account isn't in the directory"

    export_to export "$one" || return
    grep -q "U12.*(1 connection).*The one saved password goes with them" "$W/U12/export-says" && pass "U12: the export says that the entry and its saved password go in" \
        || fail "U12: the export says $(cat "$W/U12/export-says")"
    export_to export-all "$all" || return
    grep -q "All your connections (1).*The one saved password" "$W/U12/export-says" && pass "U12: and so does the whole directory's" \
        || fail "U12: the export says $(cat "$W/U12/export-says")"
    grep -aqE "first\.invalid|avc444" "$one" "$all" && fail "U12: an export can be read" || pass "U12: neither file can be read without it"

    # Both changed here since.
    row 1; act "$M" edit; wait_title '^rustytsc - Lab$' 10; sleep 0.5
    search '^rustytsc - Lab$' avc444; press "Back to what it inherits"
    press Save; wait_gone '^rustytsc - Lab$' 10 || fail "U12: the group's editor stays"
    row 2; act "$M" edit; wait_title '^rustytsc - U12$' 10; sleep 0.5
    computer '^rustytsc - U12$' changed.invalid
    press Save; wait_gone '^rustytsc - U12$' 10 || fail "U12: the entry's editor stays"
    tree_is "Lab/"$'\n'"  U12  (changed.invalid)" "the entry changed since the export"
    # An editor of the group, open while the import changes it.
    row 1; act "$M" edit; wait_title '^rustytsc - Lab$' 10; sleep 0.5

    import_from import "$all" zz || return
    asked "That password doesn't open all.rtd. Try again." "a wrong password is refused and asked again"
    front "$MANAGER"; type_text abcd; key 28
    asked "Groups with other settings" "a group with other settings is asked about" || return
    ui text | grep -a "^label.*yours → the file's" | grep -qF "Lab" && pass "U12: it names the group, yours → the file's" || fail "U12: it doesn't name Lab"
    picture groups
    press "Use Imported"
    asked "Some entries are already there" "then the entry that is there" || return
    ui text | grep -a "^label.*already in your directory" | grep -qF "Lab/U12" && pass "U12: it names Lab/U12" || fail "U12: it doesn't name Lab/U12"
    press Replace
    ui wait 10 "1 connection imported (1 replaced)" && pass "U12: Replace replaces it" || { fail "U12: not '1 connection imported (1 replaced)'"; picture not-replaced; }
    tree_is "Lab/"$'\n'"  U12  (first.invalid)" "one Lab, and U12 has its first computer"

    # What the group's editor shows is no longer what the directory has. (It opened in its
    # user name.)
    front '^rustytsc - Lab$'; type_text other
    press Save
    if asked "This group changed meanwhile" "the group's editor, open since before: its Save asks"; then
        press Cancel; ui wait 5 "Not saved." || fail "U12: Cancel doesn't say 'Not saved'"
        press Save; ui wait 5 "This group changed meanwhile" || fail "U12: the second Save doesn't ask"
        press Reload; ui gone 5 "changed meanwhile"; sleep 0.8
        search '^rustytsc - Lab$' avc444
        [ "$(ui state "$AVC")" = off ] && ! ui text | grep -q "|User name|other" && pass "U12: Reload opens it on the directory's" || { fail "U12: the editor has $AVC $(ui state "$AVC")"; picture reload; }
    fi
    close_window '^rustytsc - Lab$'; wait_gone '^rustytsc - Lab$' 10 || fail "U12: the reloaded editor stays"
    row 2; ui wait 5 "test (password saved)" && pass "U12: its account and password are back" || { fail "U12: no saved account"; picture no-account; }
    row 1; ui wait 5 "1 set here, for everything in it" && pass "U12: the group has the imported setting" || fail "U12: the group's setting isn't back"

    # The entry's own editor, open while an import replaces the entry: it is the same entry
    # still, so its Save asks, and can keep what was typed.
    row 2; act "$M" edit; wait_title '^rustytsc - U12$' 10; sleep 0.5
    computer '^rustytsc - U12$' mine.invalid
    press Save; wait_gone '^rustytsc - U12$' 10 || fail "U12: the entry's editor stays"
    row 2; act "$M" edit; wait_title '^rustytsc - U12$' 10; sleep 0.5
    row 1; import_from import-here "$one" abcd || return
    asked "Some entries are already there" "the entry's editor open, the entry is asked about" || return
    press Replace; ui wait 10 "1 connection imported (1 replaced)" || fail "U12: not replaced again"
    computer '^rustytsc - U12$' typed.invalid
    press Save
    if asked "This entry changed meanwhile" "the replaced entry's editor, open since before: its Save asks"; then
        press "Keep Mine"; wait_gone '^rustytsc - U12$' 10 || fail "U12: the entry's editor stays after Keep Mine"
    fi
    tree_is "Lab/"$'\n'"  U12  (typed.invalid)" "and Keep Mine saves what was typed there"

    import_from import-here "$one" abcd || return
    # (The next question at once: none about the group, whose settings are the same.)
    asked "Some entries are already there" "Import Files Here: only the entry is asked about" || return
    press "Keep Both"
    ui wait 10 "1 connection imported (1 kept beside)" || fail "U12: not '1 connection imported (1 kept beside)'"
    tree_is "Lab/"$'\n'"  U12  (typed.invalid)"$'\n'"  U12 (2)  (first.invalid)" "Keep Both: U12 (2) in Lab"
    import_from import "$all" abcd || return
    asked "Some entries are already there" "the whole directory again: the same groups join without a question" || return
    press "Keep Both"; ui wait 10 "kept beside"
    [ "$(listed | grep -c "Lab/")" = 1 ] && listed | grep -q "U12 (3)" && pass "U12: one Lab, with U12 (3)" || fail "U12: the directory has $(listed | tr '\n' ';')"
    close_window "$MANAGER"; ends 10
    never "error shown:"
    clean_log
}

# given N TEXT: row N's connection, connected and closed; whether the drives the session
# got say TEXT.
given() {
    local n
    n=$(grep -ac ": connected$" "$LOG")
    row "$1"; act "$M" connect-window
    # (The file is kept before the session says so.)
    for _ in $(seq 100); do [ "$(grep -ac ": connected$" "$LOG")" -gt "$n" ] && break; sleep 0.1; done
    [ "$(grep -ac ": connected$" "$LOG")" -gt "$n" ] || { fail "$ID: row $1 doesn't connect"; return 2; }
    wait_title ' - rustytsc$' 10; close_window ' - rustytsc$'; wait_gone ' - rustytsc$' 10
    decoded "$W/$ID/given.rdp" > "$W/$ID/given-$1.txt"
    grep -a "^drivestoredirect:" "$W/$ID/given-$1.txt" | grep -qF "$2"
}
case_U25() {
    local f=$W/u25.rtd copy=$W/copy.rtd
    case_dirs U25
    rdp "$W/U25/U25.rdp" "full address:s:u25.invalid" "drivestoredirect:s:work(/tmp)" "redirectclipboard:i:0"
    in_case "$BIN/rustytsc" --import="$W/U25/U25.rdp" --allow=drives < /dev/null > "$W/U25/import.log" 2>&1
    manager || return
    row 1; export_to export "$f" || return
    cp "$f" "$copy"
    import_from import "$copy" abcd || return
    if asked "Allow what these connections ask for?" "someone else's copy is asked about"; then
        ui text | grep -a "^label.*ask for access to: [^.]*Drives" > /dev/null && pass "U25: it names the drives" || fail "U25: the question doesn't name the drives"
        picture allow
        press "Cancel Import"; sleep 0.5
        tree_is "U25  (u25.invalid)" "Cancel Import adds nothing"
    fi
    import_from import "$copy" abcd || return
    ui wait 10 "Allow what these connections ask for?" || { fail "U25: the second import doesn't ask"; return; }
    press "Don't Allow"
    ui wait 10 "Some entries are already there" && press "Keep Both"
    ui wait 10 "1 connection imported" || fail "U25: not imported"
    tree_is "U25  (u25.invalid)"$'\n'"U25 (2)  (u25.invalid)" "Don't Allow brings it in"
    # What a session gets of each.
    given 1 "work(/tmp)" && pass "U25: the original connects with its drive" || fail "U25: the original was given '$(grep -a "^drives" "$W/U25/given-1.txt")'"
    given 2 "work(/tmp)"
    case $? in
        0) fail "U25: Don't Allow left the drive" ;;
        1) pass "U25: the copy connects without it" ;;
    esac
    close_window "$MANAGER"; ends 10
    clean_log
}

case_U26() {
    local d f=$W/U26/U26.rdp banner="These settings come from a file rustytsc didn't save"
    case_dirs U26
    rdp "$f" "full address:s:u26.invalid" "drivestoredirect:s:work(/tmp)" "redirectclipboard:i:0"
    start_app "$f" /edit
    wait_title "$DIALOG" 15 || { fail "U26: no dialog"; return; }
    asked "$banner" "a banner says why Connect asks"
    d=$(bus_path save-directory) || { fail "U26: the dialog's actions aren't on the bus"; return; }
    press "Trust…"
    asked "Trust these settings?" "Trust… asks" || return
    ui text | grep -a "^label.*ask for access to: [^.]*Drives.*accounts of their own" > /dev/null && pass "U26: it names the drives, and says that they get accounts of their own" \
        || fail "U26: the question says $(ui text | grep -a "^label.*These settings come")"
    picture question
    press Cancel; ui gone 5 "Trust these settings?"
    ui wait 1 "$banner" && enabled "$d" trust && pass "U26: Cancel changes nothing" || fail "U26: after Cancel the banner or the action is gone"
    act "$d" trust; ui wait 5 "Trust these settings?"
    press "Trust and Allow"
    ui gone 5 "$banner" && pass "U26: Trust and Allow: the banner goes" || fail "U26: the banner stays"
    enabled "$d" trust && fail "U26: Trust These Settings… can still be used" || pass "U26: Trust These Settings… is greyed"
    act "$d" save; sleep 0.5
    press Connect
    if wait_line "fake u26.invalid: connected" 10; then
        grep -qx -- "--trust-file" "$W/U26/given.args" && pass "U26: the session is told that the file is the user's own" || fail "U26: no --trust-file: $(tr '\n' ' ' < "$W/U26/given.args")"
        decoded "$W/U26/given.rdp" | grep -qF "drivestoredirect:s:work(/tmp)" && pass "U26: and gets the drive" || fail "U26: the session's file has no drive"
        wait_title ' - rustytsc$' 10; close_window ' - rustytsc$'
    else
        fail "U26: it doesn't connect"
    fi
    ends 15
    # Saved, the answer is kept with the file: opened again, it is trusted.
    start_app "$f" /edit
    wait_title "$DIALOG" 15 || { fail "U26: no second dialog"; return; }
    ui wait 5 u26.invalid; not_asked "$banner" "opened again after Save, no banner"
    d=$(bus_path save-directory) && ! enabled "$d" trust && pass "U26: and nothing to trust" || fail "U26: opened again, Trust These Settings… can be used"
    act "$d" save-directory
    wait_title "$MANAGER" 10 && ui wait 5 "Asked when connecting" && pass "U26: Save to Directory: its account is asked for" || { fail "U26: the manager doesn't show it"; picture no-manager; }
    listed | grep -q "u26.invalid" && pass "U26: it is in the directory" || fail "U26: the directory has $(listed | tr '\n' ';')"
    # The dialog is back once the manager closes, or was there all along.
    close_window "$MANAGER"; wait_gone "$MANAGER" 10; wait_title "$DIALOG" 5 && close_window "$DIALOG"; ends 10
    clean_log
}

case_U29() {
    local copy
    case_dirs U29
    rdp "$W/U29/U29.rdp" "full address:s:u29.invalid"
    in_case "$BIN/rustytsc" --import="$W/U29/U29.rdp" < /dev/null > "$W/U29/import.log" 2>&1
    manager || return
    set_password | grep -q "password is set" && pass "U29: --directory-password sets it" || { fail "U29: no password set: $(cat "$W/U29/password.log")"; return; }
    act "$M" new-group; ui wait 5 "OK" || fail "U29: New Group asks for no name"
    front "$MANAGER"; ctrl 30; type_text Mine; key 28
    asked "The directory's password changed meanwhile" "a change here then asks" || return
    ui text | grep -q "^button.*Keep Mine" && fail "U29: Keep Mine is offered" || pass "U29: no Keep Mine"
    picture question
    press "Save a Copy…"
    asked "which only your desktop keyring opens" "Save a Copy… says what opens the copy"
    press OK
    copy=$(ls "$W/U29/data/rustytsc/"connections.copy-*.rtd 2> /dev/null)
    [ -f "$copy" ] || { fail "U29: no copy"; return; }
    tree_is "U29  (u29.invalid)" "the directory is the other version"
    import_from import "$copy" || return
    asked "Some entries are already there" "the copy comes in without asking a password" || return
    press "Keep Both"; ui wait 10 "1 connection imported ("
    listed | grep -qx "Mine/" && pass "U29: its import brings the change back" || fail "U29: the directory has $(listed | tr '\n' ';')"
    close_window "$MANAGER"; ends 10
    clean_log
}

case_U6() {
    local d x y a b w h f=$W/u6.rdp all="Use all my monitors for the remote session"
    case_dirs U6
    rdp "$W/U6/in.rdp" "full address:s:u6.invalid" "screen mode id:i:1"
    # (The picker asks the real session for the monitors. Nothing connects.)
    SESSION=$BIN/rustytsc-session start_app "$W/U6/in.rdp" /edit
    wait_title "$DIALOG" 15 || { fail "U6: no dialog"; return; }
    d=$(bus_path save-directory) || { fail "U6: the dialog's actions aren't on the bus"; return; }
    press "Show Options"; sleep 0.6
    [ "$(advanced_pages)" = 0 ] && pass "U6: no advanced pages at first" || fail "U6: $(advanced_pages) advanced pages at first"
    search "$DIALOG" avc444
    ui wait 5 "Graphics › Codecs" && [ "$(ui state "$AVC")" = on ] && pass "U6: search finds '$AVC' and its page" || { fail "U6: '$AVC' is $(ui state "$AVC")"; picture search; }
    not_asked "Back to the default" "no undo arrow at first"
    press "$AVC"
    ui wait 5 "Back to the default" && pass "U6: switched off, it shows an undo arrow" || fail "U6: no undo arrow"
    [ "$(ui state "AVC444 version 2")" = greyed,on ] && pass "U6: and greys AVC444 version 2" || fail "U6: AVC444 version 2 is $(ui state "AVC444 version 2")"
    press "Back to the default"; sleep 0.3
    [ "$(ui state "$AVC")" = on ] && pass "U6: the arrow undoes it" || fail "U6: after the arrow it is $(ui state "$AVC")"
    press "$AVC"

    search "$DIALOG" proxy
    [ "$(ui state "Proxy server")" = greyed ] && pass "U6: Proxy server greyed with No proxy" || fail "U6: Proxy server is '$(ui state "Proxy server")' with No proxy"
    press "toggle button:Proxy"; sleep 0.4; key 108 28; sleep 0.3
    ui text | grep -q "|HTTP|" && [ -z "$(ui state "Proxy server")" ] && pass "U6: not with HTTP" || { fail "U6: Proxy server is '$(ui state "Proxy server")' with HTTP"; picture proxy; }

    search "$DIALOG" monitors
    press "$all"; sleep 0.3
    press "Choose…"
    asked "HEADLESS-1" "the picker lists the monitors"
    picture picker
    key 1; ui gone 5 "HEADLESS-1" || fail "U6: the picker stays"
    press "$all"; press "Span the monitors"; sleep 0.3
    [[ "$(ui state "$all")" == *greyed* ]] && pass "U6: Span greys out '$all'" || fail "U6: with Span it is $(ui state "$all")"
    press "Span the monitors"

    search "$DIALOG" a; key 14; sleep 0.3
    read -r x y _ <<< "$(rect_of "$DIALOG")"; read -r a b w h <<< "$(ui place "Show _advanced settings")"
    click $(( x + a + w / 2 )) $(( y + b + h / 2 )); sleep 0.4
    [ "$(advanced_pages)" = 3 ] && pass "U6: advanced settings: Network, Graphics and Diagnostics" || { fail "U6: $(advanced_pages) of the three advanced pages"; picture advanced; }
    act "$d" save-as; choose "Save As" "$f"
    if [ -f "$f" ]; then
        decoded "$f" > "$W/U6/saved.txt"
        grep -qx "rustytsc avc444:i:0" "$W/U6/saved.txt" && pass "U6: the file saved has AVC444 off" || fail "U6: the file has $(grep -a "^rustytsc" "$W/U6/saved.txt" | tr '\n' ';')"
    else
        fail "U6: no file saved"
    fi
    close_window "$DIALOG"; ends 10
    clean_log
}
advanced_pages() { ui text | grep -cE "^list item\|[a-z,]*\|(Network|Graphics|Diagnostics)\|"; }

# W1 in two parts: its app is left alone for its minute between them.
case_W1() {
    case_dirs W1
    rdp "$W/W1/W1.rdp" "full address:s:w1.invalid"
    in_case "$BIN/rustytsc" --import="$W/W1/W1.rdp" < /dev/null > "$W/W1/import.log" 2>&1
    set_password > /dev/null
    mkdir -p "$W/W1/config/rustytsc"; echo 'auto_lock_minutes = 1' > "$W/W1/config/rustytsc/app.toml"
    manager || return
    chmod a-w "$W/W1/data/rustytsc"
    act "$M" new-group; ui wait 5 "OK"; front "$MANAGER"; ctrl 30; type_text Later; key 28
    asked "Couldn't save the connections directory" "a directory that can't be saved says so" || return
    press OK; ui gone 5 "Couldn't save"
    close_window "$MANAGER"
    asked "Close without saving?" "closing the last window asks" || return
    press Cancel; ui gone 5 "Close without saving?"
    kill -0 "$APP" 2> /dev/null && [ -n "$(titles)" ] && pass "W1: Cancel keeps it open" || { fail "W1: it closed"; return; }
    swaymsg "[pid=$APP] move container to workspace 2" > /dev/null
    W1_APP=$APP W1_SINCE=$SECONDS
    APP=
}
rest_W1() {
    ID=W1 APP=$W1_APP LOG=$W/W1/app.log
    # The minute, and the 15 s after which it is looked at.
    while [ $(( SECONDS - W1_SINCE )) -lt 78 ]; do sleep 0.5; done
    kill -0 "$APP" 2> /dev/null || { fail "W1: the app is gone"; return; }
    has "directory: locked" && fail "W1: locked, its changes lost" || pass "W1: past its minute, not locked while the changes can't be saved"
    chmod u+w "$W/W1/data/rustytsc"
    wait_line "directory: locked" 20 && pass "W1: once they can be, it locks" || fail "W1: not locked"
    listed | grep -qx "Later/" && pass "W1: with the changes saved" || fail "W1: the directory has $(listed | tr '\n' ';')"
    close_window "$MANAGER"; ends 10
    clean_log
}

case_W2() {
    local i x y w h held fields SWAY_H=$SWAY_H same="Two monitors can't be in the same place."
    case_dirs W2
    rdp "$W/W2/W2.rdp" "full address:s:127.0.0.1:1" "use multimon:i:1"
    in_case "$BIN/rustytsc" --import="$W/W2/W2.rdp" < /dev/null > "$W/W2/import.log" 2>&1
    # Two monitors over each other: their places are asked for.
    swaymsg create_output > /dev/null; sleep 0.3
    swaymsg "output HEADLESS-1 pos 0 0; output HEADLESS-2 mode 1280x720; output HEADLESS-2 pos 0 900; focus output HEADLESS-1" > /dev/null
    SWAY_H=1620
    SESSION=$BIN/rustytsc-session start_app --connect=W2
    if asked "Arrange your monitors" "the app asks where the monitors are"; then
        sleep 0.7
        # To the first field, monitor 0's left edge: whichever Tab that is, 7 there puts it
        # over monitor 1.
        for i in $(seq 6); do
            key 15; type_text 7
            ui wait 0.3 "$same" && break
        done
        ui wait 0 "$same" && pass "W2: 7 as a left edge puts them over each other, and is refused" || fail "W2: no field takes a place"
        # Half typed: a minus alone. The keyboard stays meanwhile (once vk ends the seat has
        # none, and the field is left), so that it is the click that leaves the field.
        timeout 10 "$W/vk" m0 s200 +29 m4 s50 +30 -30 m0 -29 s50 +12 -12 s3000 > /dev/null &
        held=$!
        sleep 0.8; picture half
        fields=$(ui text | grep "^spin button")
        if grep -q "^[^|]*|[^|]*|0: HEADLESS-1.*|-$" <<< "$fields"; then pass "W2: a place half typed"
        # GTK 4.14's number fields don't say what is in them. That the 7 went shows below:
        # left in the field, the two monitors would stay over each other.
        elif [ -n "$fields" ] && ! grep -q "|[^|]\+$" <<< "$fields"; then echo "NOTE: W2: this GTK doesn't say what is typed in a field"
        else fail "W2: the fields have $(tr '\n' ';' <<< "$fields")"; fi
        # The second monitor, right of the first in the picture.
        read -r x y w h <<< "$(rect_of .)"
        click $(( x + w * 3 / 4 )) $(( y + 240 ))
        sleep 0.5; picture clicked
        kill -0 "$APP" 2> /dev/null && ! has panicked && pass "W2: a click on a monitor then: the app goes on" || fail "W2: the app died: $(grep -a panicked "$LOG")"
        ui gone 5 "$same" && pass "W2: the field left has its number again" || fail "W2: the half typed place stays"
        wait "$held"
        press "Use This"
        wait_line "monitors: HEADLESS-2 is the primary one, as you say" 10 && pass "W2: the monitor clicked is the answer" || fail "W2: no answer: $(grep -a "^monitors" "$LOG" | tail -1)"
    fi
    settle
    swaymsg "output HEADLESS-2 disable" > /dev/null
}

# to_directory PLACE WHOSE: a connection open in a window or a tab, the user's own or
# someone else's, saved to the directory.
to_directory() {
    local host=$1-$2.invalid what="$2 in a $1" action=save-directory at entry f=$W/W3/$1-$2.rdp n
    : > "$LOG"
    echo "files_open = \"$1\"" > "$W/W3/config/rustytsc/app.toml"
    if [ "$2" = own ]; then
        start_app "/v:$host" --set=redirectclipboard:i:0 /admin
    else
        rdp "$f" "full address:s:$host" "drivestoredirect:s:work(/tmp)" "redirectclipboard:i:0"
        start_app "$f"
    fi
    wait_line "fake $host: connected" 15 || { fail "W3: $what doesn't connect"; return; }
    [ "$1" = tab ] && action=tab-save-directory
    if [ "$1" = tab ]; then wait_title "$MANAGER" 10; else wait_title "^$host - rustytsc\$" 10; fi
    sleep 0.5
    at=$(bus_path $action) && enabled "$at" $action && pass "W3: $what can be saved" || { fail "W3: $what can't be saved"; return; }
    if [ "$1" = tab ]; then ui state "Save to Directory" > /dev/null && pass "W3: its button shows" || fail "W3: no button for it"; fi
    act "$at" $action
    if [ "$2" = theirs ]; then
        asked "Allow what this file asks for?" "$what is asked about" || return
        ui text | grep -a "^label.*ask for access to: [^.]*Drives" > /dev/null && pass "W3: it names the drives" || fail "W3: the question doesn't name the drives"
        picture "$1-question"
        press Cancel; ui gone 5 "Allow what this file asks for?"
        ! listed | grep -q "$host" && enabled "$at" $action && pass "W3: Cancel saves nothing" || fail "W3: after Cancel the directory has $(listed | tr '\n' ';')"
        act "$at" $action; ui wait 5 "Allow what this file asks for?"
        press "Don't Allow"
    elif [ "$1" = tab ]; then
        # (Saved below once more: the first time, its folder can't be written.)
        asked "Couldn't save the connections directory" "a directory that can't be saved says so" || return
        press OK; ui gone 5 "Couldn't save"
        enabled "$at" $action && ! has "saved to the directory" && pass "W3: $what isn't the entry's then" || fail "W3: $what is taken for saved"
        chmod u+w "$W/W3/data/rustytsc"
        act "$at" $action
    fi
    wait_line "session 1: saved to the directory" 10 && wait_title "$MANAGER" 10 || { fail "W3: $what isn't saved"; picture "$1-$2-not-saved"; return; }
    sleep 0.5; picture "$1-$2-saved"
    n=$(listed | grep -c "$host")
    [ "$n" = 1 ] && pass "W3: $what is in the directory, once" || fail "W3: the directory has $(listed | tr '\n' ';')"
    enabled "$at" $action && fail "W3: $what can be saved again" || pass "W3: and can't be saved again"
    [ "$1" = tab ] && { ui state "Save to Directory" > /dev/null && fail "W3: its button stays" || pass "W3: its button goes"; }
    # The entry, chosen in the manager, has this session: Connect shows it, no second one.
    n=$(grep -ac "error shown:" "$LOG")
    M=$(bus_path lock); act "$M" connect; sleep 1
    [ "$(grep -ac "^fake .*: connected" "$LOG")" = 1 ] && [ "$(grep -ac "error shown:" "$LOG")" = "$n" ] && pass "W3: Connect on the entry shows the open session" || fail "W3: Connect on the entry: $(grep -a "connected\|error" "$LOG" | tr '\n' ';')"
    if [ "$1" = tab ]; then
        act "$M" tab-to-window; wait_title "^$host - rustytsc\$" 10
        entry=$(bus_path save-directory) && ! enabled "$entry" save-directory && pass "W3: nor from the window it moves to" || fail "W3: moved to a window it can be saved again"
    fi
    close_window "^$host - rustytsc\$"; wait_gone "^$host - rustytsc\$" 10; wait_line "fake $host: ended" 10; sleep 0.5
    # A session of the entry: what it gets.
    rm -f "$W/W3/given.rdp" "$W/W3/given.args"
    act "$M" connect-window
    for _ in $(seq 100); do [ "$(grep -ac "^fake .*: connected" "$LOG")" = 2 ] && break; sleep 0.1; done
    wait_title "^$host - rustytsc\$" 10
    decoded "$W/W3/given.rdp" > "$W/W3/given.txt"
    grep -qx "full address:s:$host" "$W/W3/given.txt" && grep -qx "redirectclipboard:i:0" "$W/W3/given.txt" && pass "W3: a session of the entry gets its computer and settings" || fail "W3: the entry gives $(tr '\n' ';' < "$W/W3/given.txt")"
    if [ "$2" = own ]; then
        grep -qx "administrative session:i:1" "$W/W3/given.txt" && ! grep -qx -- --from-elsewhere "$W/W3/given.args" && pass "W3: the switches' too, as the user's own" || fail "W3: given $(tr '\n' ';' < "$W/W3/given.txt") with $(tr '\n' ' ' < "$W/W3/given.args")"
    else
        ! grep -qF "work(/tmp)" "$W/W3/given.txt" && grep -qx -- --from-elsewhere "$W/W3/given.args" && pass "W3: without the drive, as someone else's" || fail "W3: given $(tr '\n' ';' < "$W/W3/given.txt") with $(tr '\n' ' ' < "$W/W3/given.args")"
    fi
    close_window "^$host - rustytsc\$"; wait_gone "^$host - rustytsc\$" 10
    close_window "$MANAGER"; ends 10
    clean_log
}
case_W3() {
    case_dirs W3
    mkdir -p "$W/W3/config/rustytsc"
    to_directory window own; settle
    to_directory window theirs; settle
    chmod a-w "$W/W3/data/rustytsc"
    to_directory tab own; settle
    chmod u+w "$W/W3/data/rustytsc"
    to_directory tab theirs
}

START=$SECONDS
for c in W1 U12 U25 U26 U29 U6 W2 W3; do
    run $c || continue
    echo "--- $c"
    APP= LOG=/dev/null
    "case_$c"
    settle
done
if [ -n "${W1_APP:-}" ]; then echo "--- W1, after its minute"; rest_W1; settle; fi
echo "($(( SECONDS - START )) s)"

if [ "$KEEP" = --keep ]; then
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY; logs and pictures in $W"
else
    stop
fi
kill "$WATCHDOG" 2> /dev/null
[ $FAILED = 0 ] && echo "all passed (logs and pictures in $W)" || echo "some failed (logs and pictures in $W)"
exit $FAILED
