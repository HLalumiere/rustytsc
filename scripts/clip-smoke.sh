#!/usr/bin/env bash
# Smoke test for the clipboard, without a remote computer: rustytsc-session against
# rt-server, our own test server on this machine (tests/smoke/rt-server.sh), whose
# clipboard (tests/testserver/rt-clip.c) logs every format list and every piece of data
# the session sends it, asks for the session's data on command, and offers known content
# of every kind. The local side is the headless sway's clipboard, through wl-copy and
# wl-paste. Checked from the server's log, what wl-paste gets, the session's log
# (--debug=clip), and a stand-in notification daemon on the run's private bus
# (tests/smoke/fake-notifications.py). These are the live cases (tests/live/cases.toml)
# it stands in for:
#   F1   text with accents and an emoji, both ways, exactly;
#   F2   about 1 MB of text each way, exactly, each in time, the clipboard still working
#        after; just over 64 MiB each way, past the client's limit, refused at once (the
#        server's paste fails, a local paste is empty), and the clipboard working after;
#   F3   an untrusted file without --allow: the session doesn't join the clipboard
#        channel, nothing crosses either way; the same file with --allow=clipboard (the
#        control) joins it and copies;
#   F4   a remote 3x2 bitmap (CF_DIB, 24 bits, bottom-up, padded rows) pastes locally as
#        image/png with the right colours and orientation; so does one as CF_DIBV5 (32
#        bits, BI_BITFIELDS, top-down, as Windows puts screenshots); offered as all three
#        (CF_DIB, CF_DIBV5 and "PNG", as Windows apps do), the session asks for "PNG" and
#        pastes it byte for byte; a local PNG reaches the server as "PNG" (whole) and as a
#        DIB with the same pixels;
#   F5   remote "HTML Format" and "Rich Text Format" paste locally as text/html and
#        text/rtf; local HTML and RTF reach the server, HTML with offsets that hold;
#   F6   two remote files (one with an accent in its name, one over 1 MB) list as
#        text/uri-list and read whole: through FreeRDP's FUSE mount, and copied first
#        where it can't be made (the session run with no new privileges, so the setuid
#        fusermount3 can't mount, as in the Flatpak's sandbox), where a notice pops up
#        once while they copy and goes; two local files reach the server's
#        FileGroupDescriptorW and are read whole from it; the mount goes with the session;
#   F7   (the clipboard's locks; rt-server started again with them) a paste of files that
#        is under way goes on when something else is copied, and the file arrives whole: a
#        remote file read slowly through FUSE while text, then another file, then something
#        local is copied; one copied first where there is no FUSE; a local file the server
#        reads while others are copied here. The same local files copied twice are read
#        both times. The locks go back: at once for what was never pasted, and for the rest
#        once nothing has been read for RUSTYTSC_TEST_CLIP_KEEP seconds (three here, five
#        minutes as shipped, ten for ours). With a server without locks: a remote file
#        being read ends with an error, and never with another file's bytes; the server
#        reads a local one on while text is copied here, or the same is offered again as the
#        focus comes back;
#   A11  --trust-file: the file's redirectclipboard works without --allow, and no
#        "redirections from this file are off";
#   R3   (review finding 32) two session processes on two connections, both running: text
#        copied in one pastes in the other, both ways, and neither takes its own copy for
#        the other's; and the same between a session of its own and the manager's tab
#        (with U17: the app passes the session's copy on to its tab, and back);
#   R4   (review findings 5 and 8) a remote file of a huge declared size, or with no size
#        and a huge one when asked: a paste (or a file manager's probe, the same read) is
#        refused for lack of space at once, with a notice, and not one byte is asked for
#        or written (the cache's pasted folder watched all along); so is one that would
#        fit on the disk but leave less than the 1 GB the copy keeps free; through FUSE,
#        listing it reads nothing;
#   U17  (in part) the manager (rustytsc --manager, the file imported with
#        --allow=clipboard): in its tab, local text reaches the server and a remote copy
#        pastes locally (wl-paste); then, the manager closed with Move to Windows, the same
#        in the session's own window.
# Not covered (live, Windows): what Notepad, Word, Paint and Explorer do with the formats,
# a real file manager's paste, U17's full screen and the manager's search field.
#
# Usage: scripts/clip-smoke.sh [--keep]
#   CASES="F1 R4" runs only those. It runs itself inside tests/smoke/headless-env.sh (its
#   private bus has the stand-in notification daemon; its cache folders are thrown away).
#   Build first: scripts/cargo.sh build -p rustytsc-session; rt-server builds itself.
#   Needs wl-clipboard (wl-copy, wl-paste) and setpriv. Logs in /tmp/rt-clip (SMOKE_DIR),
#   the server on 127.0.0.1:33893 (RT_PORT). Sessions keep FreeRDP's FUSE mount (TMPDIR)
#   and their copies of pasted files (XDG_CACHE_HOME) in it. Where a part can't run here
#   it says SKIP and why; on CI these turn a SKIP into a FAIL: SMOKE_REQUIRE_FUSE=1 (the
#   FUSE mount works), SMOKE_REQUIRE_NOFUSE=1 (a session with no new privileges can't
#   mount, so the copy without FUSE runs), SMOKE_REQUIRE_GI=1 (python3-gi, for the
#   notification daemon), SMOKE_REQUIRE_APP=1 (rustytsc is built, for U17).
#   CLIP_FLATPAK=1 runs the session of the installed Flatpak instead of the build (F6 and
#   R4, with no FUSE: its sandbox has no fusermount3), as `flatpak run` starts it, with a
#   throwaway home: the pasted copies must read from outside the sandbox, at the path the
#   paste names. It is taken as installed: 0.86.3, from before the copy, fails F6.
#   The controls: CLIP_BREAK=corrupt runs it with the server changing a byte of all it
#   sends and gets ("clip corrupt on"): the content checks must fail. CLIP_BREAK=r4 makes
#   R4's large files 20 MB (declared, or given when asked), which fit: the client copies
#   them (the server serves 16 MB at most) and R4's checks must fail.
#   Interrupted (INT, TERM, a hangup), past 10 minutes, or ended early by an error, it
#   stops the sessions, wl-copy, the stand-in daemon, the server and sway, and unmounts
#   what FUSE mounts a session killed outright leaves in its folder.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# The user's Flatpaks, from before headless-env's throwaway XDG_DATA_HOME.
[ -n "${CLIP_FLATPAK:-}" ] && export FLATPAK_USER_DIR=${FLATPAK_USER_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/flatpak}
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-clip}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33893}
source "$ROOT/tests/smoke/rt-server.sh"
source "$ROOT/tests/smoke/input.sh"
DATA="python3 $ROOT/tests/smoke/clipdata.py"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# skip_unless VAR WHAT: a SKIP, or a FAIL where VAR (SMOKE_REQUIRE_...) is 1.
skip_unless() { if [ "${!1:-}" = 1 ]; then fail "$2 ($1=1)"; else skip "$2"; fi; }
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
ALL_CASES="F1 F2 F3 F4 F5 F6 F7 A11 R3 R4 U17"
for c in ${CASES:-}; do
    [[ " $ALL_CASES " == *" $c "* ]] || { echo "CASES: no case $c here (these are: $ALL_CASES)"; exit 2; }
done
expect() {
    local what=$1
    shift
    if "$@"; then pass "$what"; else fail "$what"; fi
}
not() { ! "$@"; }

if [ -n "${CLIP_FLATPAK:-}" ]; then
    [ -n "${CASES:-}" ] || CASES="F6 R4"
    for c in $CASES; do [[ " F6 R4 " == *" $c "* ]] || { echo "CLIP_FLATPAK runs F6 and R4 only, not $c"; exit 2; }; done
    flatpak info "$APP_ID" > /dev/null 2>&1 || { echo "the Flatpak $APP_ID isn't installed"; exit 2; }
    echo "the session of the Flatpak: $(flatpak info "$APP_ID" | grep -E "^ *(Version|Subject):" | sed 's/^ *//' | tr '\n' ' ')"
elif [ ! -x "$BIN/rustytsc-session" ]; then
    echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2
fi
for tool in swaymsg python3 openssl gcc stdbuf wl-copy wl-paste setpriv; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# FUSE mounts in the run's folder (a session killed outright leaves its own: issue #23).
unmount_ours() {
    local m
    for m in $(awk -v w="$W/" 'index($2, w) == 1 { print $2 }' /proc/mounts); do
        fusermount3 -u -z "$m" 2> /dev/null || fusermount -u -z "$m" 2> /dev/null
    done
}
# Only this run's sessions (see smoke_kill), wl-copy's, the daemon, the keyboard and
# pointer, the server and sway. Once: the signal traps run it, then the exit trap again.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "^$BIN/rustytsc "
    [ -n "${CLIP_FLATPAK:-}" ] && smoke_kill TERM "^(bwrap |xdg-dbus-proxy|flatpak run |rustytsc-session )"
    smoke_kill TERM "^wl-(copy|paste)( |$)"
    smoke_kill TERM "tests/smoke/(fake-notifications|clipdata)\.py"
    kb_stop; drop_pointer
    smoke_kill TERM "^(timeout [0-9]+ )?$W/v[kp] "
    rt_stop_server
    unmount_ours
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

# A run killed outright may have left a mount here: rm can't remove it.
unmount_ours
rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
mkdir -p "$W/tmp" "$W/cache" "$W/home"
# What the session reads and writes: with the Flatpak, in its home, which the sandbox sees.
SEEN=$W; PASTED=$W/cache/rustytsc/pasted
[ -n "${CLIP_FLATPAK:-}" ] && { SEEN=$W/home; PASTED=$W/home/.var/app/$APP_ID/cache/rustytsc/pasted; }
smoke_build_helpers || exit 2
rt_build_server || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
SECS=600
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
rt_start_server --nla || { stop; exit 2; }
smoke_watchdog "$SECS"
# A keyboard and a pointer that stay: the focused session has the keyboard, so it hears
# of the selection (wl_data_device's selection goes to the focused client only); a click
# gives it the input serial its own selection needs, newer than wl-copy's.
kb_start || { echo "vk didn't start"; stop; exit 2; }
keep_pointer
# The file of the "windowed-desktop" group (F1, F2, F4-F6) and F3's: untrusted, asking for
# the clipboard; --allow=clipboard keeps it.
rt_rdp "$SEEN/rt.rdp" "redirectclipboard:i:1"

# --- Helpers -----------------------------------------------------------------------------

mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
# The server's lines since MARK; srv_wait MARK PATTERN [SECS]: until one matches (grep
# -E); srv_line MARK PATTERN: the last that does; srv_count MARK PATTERN: how many.
srv() { since "$W/rt-server.log" "$1"; }
srv_wait() {
    local i
    for i in $(seq $(( ${3:-10} * 5 ))); do srv "$1" | grep -aqE -- "$2" && return 0; sleep 0.2; done
    return 1
}
srv_line() { srv "$1" | grep -aE -- "$2" | tail -1; }
srv_count() { srv "$1" | grep -acE -- "$2"; }
# cmd CONN COMMAND ANSWER [SECS]: a clipboard command for that connection, answered by
# its line ANSWER (after "connection N: ").
cmd() { rt_command "@$1 $2" "^rt-server: connection $1: $3" "${4:-5}"; }
has() { grep -aqF -- "$1" "$LOG"; }
# log_wait MARK PATTERN [SECS]: until the session's log has a line since MARK matching it.
log_wait() {
    local i
    for i in $(seq $(( ${3:-10} * 5 ))); do since "$LOG" "$1" | grep -aqE -- "$2" && return 0; sleep 0.2; done
    return 1
}
has_re() { grep -aqE -- "$1" "$LOG"; }

# The session's window's centre, by its pid (any: the Flatpak's session has one of its own,
# under flatpak run's; it is the only one then).
cat > "$W/centre.py" <<'PY'
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1] and sys.argv[2] in ("any", str(n.get("pid"))):
        r = n["rect"]
        print(r["x"] + r["width"] // 2, r["y"] + r["height"] // 2)
        sys.exit(0)
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
sys.exit(1)
PY
centre() { swaymsg -t get_tree | python3 "$W/centre.py" "$APP_ID" "$([ -n "${CLIP_FLATPAK:-}" ] && echo any || echo "${1:-$SPID}")"; }
# focus [PID]: a click in the session's window (it takes the keyboard, and a fresh input
# serial: a remote copy can then become the local selection).
focus() {
    local xy
    xy=$(centre "$@") || { echo "no window for ${1:-$SPID}"; return 1; }
    # No second after it: what follows waits for the server's lines.
    # shellcheck disable=SC2086
    tap $xy
}

# session ID FILE [--nofuse] ARGS...: rustytsc-session on rt-server with the file, the
# account on descriptor 9, its FUSE mount and pasted copies in the run's folder; with
# --nofuse, with no new privileges (setpriv): the setuid fusermount3 can't mount, as in
# the Flatpak's sandbox. In the background: sets CASE, LOG ($W/ID.log), SPID, SMARK.
session() {
    local id=$1 rdp=$2 pre=()
    shift 2
    [ "${1:-}" = --nofuse ] && { pre=(setpriv --no-new-privs); shift; }
    CASE=$id
    LOG=$W/$id.log
    SMARK=$(mark "$W/rt-server.log")
    if [ -n "${CLIP_FLATPAK:-}" ]; then
        # (No document portal: it would mount one more FUSE folder, for files the app is
        # given through dialogs.)
        HOME=$W/home flatpak run --die-with-parent --no-documents-portal --command=rustytsc-session "$APP_ID" "$rdp" \
            --cert-fingerprint="$RT_FP" /w:1200 /h:800 --credentials-fd=9 "$@" \
            9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") > "$LOG" 2>&1 < /dev/null &
        SPID=$!
        return
    fi
    env TMPDIR="$W/tmp" XDG_CACHE_HOME="$W/cache" "${pre[@]}" "$BIN/rustytsc-session" "$rdp" \
        --cert-fingerprint="$RT_FP" /w:1200 /h:800 --credentials-fd=9 "$@" \
        9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") > "$LOG" 2>&1 < /dev/null &
    SPID=$!
}
stop_session() {
    kill "$SPID" 2> /dev/null && sleep 1
    kill -KILL "$SPID" 2> /dev/null
    wait "$SPID" 2> /dev/null
    unmount_ours
}
# signed_in [nochannel]: the session signs in (40 s at most), shows its window, and the
# server activates it (sets CONN, its connection's number); the clipboard channel opens
# and the session sends its first format list (unless nochannel).
signed_in() {
    if ! rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
        fail "$CASE: no sign-in"; tail -5 "$LOG"; stop_session; return 1
    fi
    local i
    for i in $(seq 50); do centre > /dev/null && break; sleep 0.2; done
    centre > /dev/null || { fail "$CASE: no window"; stop_session; return 1; }
    # The connection is the one that came in after the mark: another one's "activated" can
    # come after it too (the display module reactivates a session it resizes).
    srv_wait "$SMARK" "^rt-server: connection [0-9]+: from " 10 || { fail "$CASE: no connection"; stop_session; return 1; }
    CONN=$(srv "$SMARK" | grep -aoE "^rt-server: connection [0-9]+: from " | head -1 | grep -oE "[0-9]+")
    srv_wait "$SMARK" "^rt-server: connection $CONN: activated$" 10 || { fail "$CASE: not activated"; stop_session; return 1; }
    [ "${1:-}" = nochannel ] && return 0
    srv_wait "$SMARK" "^rt-server: connection $CONN: clip client formats: " 10 \
        || { fail "$CASE: the clipboard channel didn't start"; stop_session; return 1; }
}
# gone_ok HOW: the session ends within 10 s, exit 0.
gone_ok() {
    local i rc
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then fail "$CASE: still running 10 s after $1"; stop_session; return 1; fi
    wait "$SPID"; rc=$?
    [ "$rc" = 0 ] && pass "$CASE: ended after $1 (exit 0)" || fail "$CASE: exit $rc after $1"
}
# end_session: its window closed as its close button does.
end_session() {
    if [ -n "${CLIP_FLATPAK:-}" ]; then swaymsg "[app_id=$APP_ID] kill"; else swaymsg "[pid=$SPID] kill"; fi > /dev/null 2>&1
    gone_ok "closing the window"
}
no_panic() { has "panicked" && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))" || pass "$CASE: no panic"; }

# local_copy CONN WANT [wl-copy ARGS...]: stdin goes on the local clipboard; the session
# (focused) offers it: the server's next format list from CONN matches WANT (grep -E,
# after "formats: "). Nothing on stdin's end is added.
local_copy() {
    local conn=$1 want=$2 m
    shift 2
    m=$(mark "$W/rt-server.log")
    wl-copy "$@" || return 1
    srv_wait "$m" "^rt-server: connection $conn: clip client formats: $want" 10
}
# remote_copy CONN KINDS...: the server's clipboard holds KINDS ("clip offer"; text TEXT
# for "clip text"), after a click in the session's window; the session takes them.
remote_copy() {
    local conn=$1 m
    shift
    focus || return 1
    m=$(mark "$W/rt-server.log")
    if [ "$1" = text ]; then
        shift
        cmd "$conn" "clip text $*" "clip offered 1 formats" || return 1
    else
        [ "$1" = offer ] && shift
        cmd "$conn" "clip offer $*" "clip offered " || return 1
    fi
    srv_wait "$m" "^rt-server: connection $conn: clip client took our formats$" 10 || return 1
    # The session's selection now (wl-paste -l lists its owner mark).
    local i
    for i in $(seq 25); do wl-paste -l 2> /dev/null | grep -q "^application/x-rustytsc-remote-" && return 0; sleep 0.2; done
    echo "the session didn't take the selection: $(wl-paste -l 2>&1 | tr '\n' ' ')"
    return 1
}
# paste TYPE FILE [SECS]: the local clipboard as TYPE into FILE, within SECS (20).
paste() { timeout "${3:-20}" wl-paste -n -t "$1" > "$2" 2> "$2.err"; }
# pastes TEXT: the local clipboard's text becomes TEXT, tried for 5 s. PASTED: what it was
# last. Each try has its end: wl-paste waits for the selection's owner, which is the
# session under test, and the watchdog can't break a command the script waits on.
pastes() {
    local end=$(( SECONDS + 5 ))
    while :; do
        PASTED=$(timeout 5 wl-paste -n 2> /dev/null)
        [ "$PASTED" = "$1" ] && return 0
        [ "$SECONDS" -lt "$end" ] || return 1
        sleep 0.2
    done
}
# get CONN FORMAT [SECS]: the server asks for the session's data; its line is $GOT.
get() {
    local m
    m=$(mark "$W/rt-server.log")
    GOT=
    cmd "$1" "clip get $2" "clip data " "${3:-10}" || return 1
    GOT=$(srv_line "$m" "^rt-server: connection $1: clip data ")
}
GOT=
got_has() { grep -qF -- "$1" <<< "$GOT"; }
# sha FILE
sha() { sha256sum "$1" | cut -d' ' -f1; }
# The break (CLIP_BREAK=corrupt): on each connection, before its checks.
breakit() { [ "${CLIP_BREAK:-}" = corrupt ] && cmd "$1" "clip corrupt on" "clip corrupt on"; return 0; }

# Content both sides know (rt-clip.c makes the same).
OFFER_TEXT='Grüße, déjà vu — naïve café 你好 🦀'
LOCAL_TEXT='Hello from here: Ça va? Ünïcödé — 日本語 🚀 end'
PICTURE='3x2 rows=ff0000,00ff00,0000ff/ffff00,ff00ff,00ffff'
mkdir -p "$W/data"
$DATA big "$W/data/big.txt"
$DATA png "$W/data/picture.png"
$DATA content 0 70000 "$W/data/alpha.txt"
$DATA content 1 1500000 "$W/data/beta.bin"
printf '%s' "$LOCAL_TEXT" > "$W/data/local.txt"
# Local files for the server: one small, one over the server's 256 KB reads, an accent in
# its name.
mkdir -p "$SEEN/up"
$DATA content 3 5000 "$SEEN/up/one.txt"
$DATA content 4 1300000 "$SEEN/up/two é.bin"

# The stand-in notification daemon (F6's notice, R4's): on the run's private bus only.
NOTES=$W/notifications.log
if python3 -c 'import gi' 2> /dev/null; then
    python3 "$ROOT/tests/smoke/fake-notifications.py" > "$NOTES" 2>&1 < /dev/null &
    rt_wait "$NOTES" "^notifications ready$|^name taken$" 10
    grep -q "^notifications ready$" "$NOTES" || { echo "the stand-in notification daemon didn't start: $(cat "$NOTES")"; : > "$NOTES"; }
else
    : > "$NOTES"
fi
notifier() { grep -q "^notifications ready$" "$NOTES"; }

# notices MARK: the stand-in daemon's lines since MARK.
notices() { since "$NOTES" "$1"; }

# Expected: the remote text as a paste has it; sha256 and length of the local texts as
# CF_UNICODETEXT.
printf '%s' "$OFFER_TEXT" > "$W/data/offer.txt"
read -r LOCAL_SHA LOCAL_LEN < <($DATA unicode-sha "$W/data/local.txt")
read -r BIG_SHA BIG_LEN < <($DATA unicode-sha "$W/data/big.txt")
# The local file list (text/uri-list, encoded), and what the server should list and read.
python3 - "$SEEN/up" > "$W/data/up.uris" <<'PY'
import os, sys, urllib.parse
d = sys.argv[1]
for n in sorted(os.listdir(d)):
    sys.stdout.write("file://" + urllib.parse.quote(os.path.join(d, n)) + "\r\n")
PY
UP_LIST='files 2: 0 "one.txt" 5000 bytes, 1 "two é.bin" 1300000 bytes'
UP0=$(sha "$SEEN/up/one.txt")
UP1=$(sha "$SEEN/up/two é.bin")
# The remote files as they should arrive: name, size, sha256.
printf 'alpha.txt\t70000\t%s\nbeta é.bin\t1500000\t%s\n' "$(sha "$W/data/alpha.txt")" "$(sha "$W/data/beta.bin")" > "$W/data/files.want"

# check_remote_files URIS HOW: the pasted list names the two remote files, whole, and is a
# clean uri-list, through FUSE as in the copy without it (issue #29): a list not clean
# (spaces or non-ASCII not encoded, a NUL at the end) is a FAIL.
check_remote_files() {
    local uris=$1 how=$2
    if ! $DATA uris "$uris" > "$uris.got" 2> "$uris.err"; then
        fail "F6: $how: the pasted list doesn't read ($(cat "$uris.err"); list: $(head -c 300 "$uris" | tr '\0\r\n' '@  '))"
        return
    fi
    grep -v "^note: " "$uris.got" | awk -F'\t' '{ n = $1; sub(".*/", "", n); print n "\t" $2 "\t" $3 }' > "$uris.files"
    if diff -q "$W/data/files.want" "$uris.files" > /dev/null; then
        pass "F6: $how: the two remote files paste as text/uri-list and read whole (alpha.txt 70000 bytes, \"beta é.bin\" 1500000, sha256 as sent)"
    else
        fail "F6: $how: the pasted files: $(tr '\t\n' ' ;' < "$uris.files") (want $(tr '\t\n' ' ;' < "$W/data/files.want"))"
    fi
    local notes
    notes=$(grep "^note: " "$uris.got" | cut -c7- | tr '\n' ';')
    if [ -z "$notes" ]; then
        pass "F6: $how: the list is a clean text/uri-list (encoded, no NUL)"
    else
        fail "F6: $how: the list isn't a clean text/uri-list ($notes)"
    fi
}
# local_files: two local files reach the server's clipboard, and it reads them whole.
local_files() {
    local i l m want_sha
    focus
    if local_copy "$CONN" '.*0xc0f3 "FileGroupDescriptorW"' -t text/uri-list < "$W/data/up.uris"; then
        get "$CONN" FileGroupDescriptorW
        got_has "$UP_LIST" && pass "F6: two local files reach the server's FileGroupDescriptorW ($UP_LIST)" \
            || fail "F6: the local files at the server: $GOT (want $UP_LIST)"
        for i in 0 1; do
            m=$(mark "$W/rt-server.log")
            want_sha=$UP0; [ $i = 1 ] && want_sha=$UP1
            cmd "$CONN" "clip read $i" "clip file $i \"" 30
            l=$(srv_line "$m" "^rt-server: connection $CONN: clip file $i \"")
            grep -qE "bytes sha256=$want_sha$" <<< "$l" \
                && pass "F6: the server reads local file $i whole (${l#*: clip file $i })" \
                || fail "F6: the server's read of local file $i: ${l:-nothing} (want sha256=$want_sha)"
        done
    else
        fail "F6: local files aren't offered to the server as FileGroupDescriptorW"
    fi
}
# --- F7's: a remote file "file-N.bin" (rt-server's kind file=N:BYTES), pasted and read.

# remote_file N BYTES FILE: the server's clipboard holds it; FILE gets its bytes.
remote_file() { $DATA content "$1" "$2" "$3" && remote_copy "$CONN" offer "file=$1:$2"; }
# path_of URIS: the path of the list's first file.
path_of() { [ -s "$1" ] && python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(open(sys.argv[1]).readline().strip())[7:])' "$1"; }
# begun MARK N: the client has read into the remote file since MARK (past its start).
begun() { srv_wait "$1" "^rt-server: connection $CONN: clip client reads file 0 range at=[1-9]" 20; }
# arrived WHAT FILE WANT RC: FILE is the bytes WANT has, and what read it ended with RC 0.
arrived() {
    if [ "$4" = 0 ] && cmp -s "$2" "$3"; then pass "F7: $1 ($(stat -c %s "$3") bytes, as sent)"
    else fail "F7: $1: exit $4, $(stat -c %s "$2" 2> /dev/null || echo 0) bytes (want $(stat -c %s "$3")): $(cmp "$2" "$3" 2>&1 | head -1)"; fi
}
# Two local files, each copied by itself.
mkdir -p "$SEEN/up7"
$DATA content 7 3000000 "$SEEN/up7/seven.bin"
$DATA content 8 700000 "$SEEN/up7/eight.bin"
# local_file NAME: that file is copied here; the server is offered it and has its list.
local_file() {
    printf 'file://%s\r\n' "$SEEN/up7/$1" | local_copy "$CONN" '.*0xc0f3 "FileGroupDescriptorW"' -t text/uri-list \
        && get "$CONN" FileGroupDescriptorW && got_has "\"$1\""
}
# server_read NAME MARK: what the server had of it by the end is the file.
server_read() {
    local l
    srv_wait "$2" "^rt-server: connection $CONN: clip file 0 \"$1\": .*(sha256=|at [0-9]+ of)" 30
    l=$(srv_line "$2" "^rt-server: connection $CONN: clip file 0 \"$1\": ")
    grep -qE "bytes sha256=$(sha "$SEEN/up7/$1")$" <<< "$l"
}
# reading NAME: the file is copied here, and the server has read the start of it and waits
# ("clip pause off" has it go on).
reading() {
    cmd "$CONN" "clip pause on" "clip pause on" && local_file "$1" && cmd "$CONN" "clip read 0" "clip file 0 waits at" 10
}
mounted() { awk -v w="$W/tmp/" 'index($2, w) == 1' /proc/mounts | grep -q .; }
# fuse_state: whether the session's FUSE mount was made: "yes" (mounted in $W/tmp), "no"
# (FreeRDP said "cannot mount", from its own thread, so it is waited for), "none" (neither
# in 5 s: a FreeRDP without FUSE, or a mount made elsewhere).
fuse_state() {
    local i
    for i in $(seq 25); do
        has "cannot mount" && { echo no; return; }
        mounted && { echo yes; return; }
        sleep 0.2
    done
    echo none
}

# --- F1 F2 F4 F5 F6 (FUSE) R4 (FUSE): one session; the file untrusted, --allow=clipboard

if [ -z "${CLIP_FLATPAK:-}" ] && { want F1 || want F2 || want F4 || want F5 || want F6 || want F7 || want R4; }; then
    session F "$SEEN/rt.rdp" --connect-untrusted --allow=clipboard --debug=clip
    # Its checks are labelled with the cases run.
    CASE=$(for c in F1 F2 F4 F5 F6 F7 R4; do want $c && printf '%s,' $c; done); CASE=${CASE%,}
    if signed_in; then
        breakit "$CONN"
        expect "$CASE: the clipboard channel opens (the client's capabilities: long names, files)" \
            grep -aqE "^rt-server: connection $CONN: clip client capabilities flags=0x[0-9a-f]+ long-names=yes files=yes" "$W/rt-server.log"
        FUSE=$(fuse_state)
        FUSE_WHY=$(grep -a -m1 "cannot mount" "$LOG" | sed 's/.*\]: //')
        [ "$FUSE" = none ] && FUSE_WHY="neither a mount in $W/tmp nor \"cannot mount\" in 5 s"
        focus

        if want F1; then
            # Local to remote: the server pastes what wl-copy holds.
            if printf '%s' "$LOCAL_TEXT" | local_copy "$CONN" "0xd" && get "$CONN" 13; then
                got_has "$LOCAL_LEN bytes sha256=$LOCAL_SHA text=\"$LOCAL_TEXT\"" \
                    && pass "F1: local text reaches the server exactly (\"$LOCAL_TEXT\", $LOCAL_LEN bytes of UTF-16)" \
                    || fail "F1: local text at the server: $GOT (want $LOCAL_LEN bytes sha256=$LOCAL_SHA)"
            else
                fail "F1: the server didn't get local text: ${GOT:-no format list with 0xd}"
            fi
            # Remote to local.
            if remote_copy "$CONN" offer text && paste 'text/plain;charset=utf-8' "$W/F1.paste"; then
                cmp -s "$W/data/offer.txt" "$W/F1.paste" \
                    && pass "F1: remote text pastes locally exactly (\"$OFFER_TEXT\")" \
                    || fail "F1: remote text pasted as \"$(head -c 200 "$W/F1.paste")\" (want \"$OFFER_TEXT\")"
            else
                fail "F1: remote text didn't paste ($(cat "$W/F1.paste.err" 2> /dev/null))"
            fi
        fi

        if want F2; then
            focus
            t0=$(date +%s%N)
            if local_copy "$CONN" "0xd" < "$W/data/big.txt" && get "$CONN" 13 30; then
                t=$(( ($(date +%s%N) - t0) / 1000000 ))
                got_has "$BIG_LEN bytes sha256=$BIG_SHA" \
                    && pass "F2: 1 MB of local text reaches the server exactly ($BIG_LEN bytes of UTF-16, $t ms)" \
                    || fail "F2: the big local text at the server: $(cut -c1-160 <<< "$GOT") (want $BIG_LEN bytes sha256=$BIG_SHA)"
            else
                fail "F2: the server didn't get the big local text in 30 s: ${GOT:-no format list}"
            fi
            t0=$(date +%s%N)
            if remote_copy "$CONN" offer big && paste 'text/plain;charset=utf-8' "$W/F2.paste" 30; then
                t=$(( ($(date +%s%N) - t0) / 1000000 ))
                cmp -s "$W/data/big.txt" "$W/F2.paste" \
                    && pass "F2: 1 MB of remote text pastes locally exactly ($(stat -c %s "$W/F2.paste") bytes, $t ms)" \
                    || fail "F2: the big remote text pasted as $(stat -c %s "$W/F2.paste") bytes, not as sent ($(cmp "$W/data/big.txt" "$W/F2.paste" 2>&1 | head -1))"
            else
                fail "F2: the big remote text didn't paste in 30 s ($(cat "$W/F2.paste.err" 2> /dev/null))"
            fi
            # Still working after: a short text.
            if remote_copy "$CONN" text after the big one && paste 'text/plain;charset=utf-8' "$W/F2.after" \
                && [ "$(cat "$W/F2.after")" = "after the big one" ]; then
                pass "F2: the clipboard still works after (a short remote text pastes)"
            else
                fail "F2: after the big text, a short one pasted as \"$(cat "$W/F2.after" 2> /dev/null)\""
            fi
            # Past the client's limit (64 MiB either way): a clean refusal, at once. Local:
            # 64 MiB and a byte of text (wl-copy keeps it in the run's folder a moment).
            focus
            t0=$(date +%s%N)
            if head -c $(( (64 << 20) + 1 )) /dev/zero | tr '\0' x | TMPDIR=$W/tmp local_copy "$CONN" "0xd" \
                && get "$CONN" 13 30; then
                t=$(( ($(date +%s%N) - t0) / 1000000 ))
                [[ "$GOT" == *"clip data 0xd: failed" ]] \
                    && pass "F2: local text over 64 MiB is refused to the server (its paste fails, $t ms)" \
                    || fail "F2: local text over 64 MiB at the server: $(cut -c1-160 <<< "$GOT") (want a failed paste)"
            else
                fail "F2: no answer to the server's paste of local text over 64 MiB in 30 s: ${GOT:-no format list}"
            fi
            # Remote: the server's text of 64 MiB and 2 bytes (UTF-16) pastes as nothing.
            t0=$(date +%s%N)
            m=$(mark "$W/rt-server.log"); lm=$(mark "$LOG")
            if remote_copy "$CONN" offer toobig && paste 'text/plain;charset=utf-8' "$W/F2.toobig" 90; then
                t=$(( ($(date +%s%N) - t0) / 1000000 ))
                if [ -s "$W/F2.toobig" ]; then
                    fail "F2: remote text over 64 MiB pasted as $(stat -c %s "$W/F2.toobig") bytes (want none)"
                elif ! srv "$m" | grep -aq "clip client pastes 0xd: sent 67108866 bytes"; then
                    fail "F2: remote text over 64 MiB: the server didn't send it all ($(srv_line "$m" "clip client pastes"))"
                elif ! since "$LOG" "$lm" | grep -aq "remote Text data: failed"; then
                    fail "F2: remote text over 64 MiB: the session doesn't say it refused it"
                else
                    pass "F2: remote text over 64 MiB (all sent) pastes as nothing, refused ($t ms)"
                fi
            else
                fail "F2: the paste of remote text over 64 MiB: no end in 90 s, or it failed ($(cat "$W/F2.toobig.err" 2> /dev/null))"
            fi
            rm -f "$W/F2.toobig"
            if remote_copy "$CONN" text after the refusals && paste 'text/plain;charset=utf-8' "$W/F2.after2" \
                && [ "$(cat "$W/F2.after2")" = "after the refusals" ]; then
                pass "F2: the clipboard still works after the refusals (a short remote text pastes)"
            else
                fail "F2: after the refusals, a short remote text pasted as \"$(cat "$W/F2.after2" 2> /dev/null)\""
            fi
        fi

        if want F4; then
            if remote_copy "$CONN" offer dib && paste image/png "$W/F4.png"; then
                px=$($DATA pixels "$W/F4.png" 2>&1)
                [ "$px" = "$PICTURE" ] && pass "F4: a remote 3x2 DIB (24 bits, bottom-up, padded rows) pastes as image/png, its colours and orientation right ($px)" \
                    || fail "F4: the remote DIB pasted as $px (want $PICTURE)"
            else
                fail "F4: the remote picture didn't paste as image/png ($(cat "$W/F4.png.err" 2> /dev/null))"
            fi
            # CF_DIBV5 alone: 32 bits, BI_BITFIELDS masks, top-down.
            if remote_copy "$CONN" offer dibv5 && paste image/png "$W/F4v5.png"; then
                px=$($DATA pixels "$W/F4v5.png" 2>&1)
                [ "$px" = "$PICTURE" ] && pass "F4: a remote CF_DIBV5 (32 bits, BI_BITFIELDS, top-down) pastes as image/png, its colours and orientation right ($px)" \
                    || fail "F4: the remote CF_DIBV5 pasted as $px (want $PICTURE)"
            else
                fail "F4: the remote CF_DIBV5 didn't paste as image/png ($(cat "$W/F4v5.png.err" 2> /dev/null))"
            fi
            # All three, as Windows apps offer a picture: the session takes "PNG", whole.
            m=$(mark "$W/rt-server.log")
            if remote_copy "$CONN" offer dib dibv5 png && paste image/png "$W/F4p.png"; then
                asked=$(srv "$m" | grep -aoE "^rt-server: connection $CONN: clip client pastes 0x[0-9a-f]+" | grep -oE "0x[0-9a-f]+$" | sort -u | tr '\n' ' ')
                [ "$asked" = "0xc104 " ] && pass "F4: offered CF_DIB, CF_DIBV5 and \"PNG\", the session asks for \"PNG\" only" \
                    || fail "F4: offered CF_DIB, CF_DIBV5 and \"PNG\", the session asked for: ${asked:-nothing} (want 0xc104, \"PNG\")"
                cmp -s "$W/data/picture.png" "$W/F4p.png" \
                    && pass "F4: a remote \"PNG\" pastes as image/png byte for byte" \
                    || fail "F4: the remote \"PNG\" pasted as $(stat -c %s "$W/F4p.png") bytes, not as sent ($($DATA pixels "$W/F4p.png" 2>&1))"
            else
                fail "F4: the remote \"PNG\" didn't paste as image/png ($(cat "$W/F4p.png.err" 2> /dev/null))"
            fi
            focus
            if local_copy "$CONN" '.*0xc0f1 "PNG"' -t image/png < "$W/data/picture.png"; then
                get "$CONN" PNG
                got_has "$(stat -c %s "$W/data/picture.png") bytes sha256=$(sha "$W/data/picture.png") png 3x2" \
                    && pass "F4: a local PNG reaches the server as \"PNG\", whole" \
                    || fail "F4: the local PNG at the server: $GOT"
                get "$CONN" 8
                got_has "dib 3x2 32bpp bottom-up" && got_has "rows=${PICTURE#3x2 rows=}" \
                    && pass "F4: the local PNG reaches the server as a DIB too, the same pixels ($(grep -o 'dib .*' <<< "$GOT"))" \
                    || fail "F4: the local PNG as a DIB at the server: $GOT (want 3x2 32bpp bottom-up, $PICTURE)"
            else
                fail "F4: a local PNG isn't offered to the server as PNG"
            fi
            for l in "remote Image data:" "server pastes format 0xc0f1"; do
                expect "F4: the session logs \"$l\"" has "$l"
            done
        fi

        if want F5; then
            if remote_copy "$CONN" offer html rtf; then
                if paste text/html "$W/F5.html" && grep -qF '<!--StartFragment--><b>bold</b> <i>italic</i> café<!--EndFragment-->' "$W/F5.html" \
                    && ! grep -q "^Version:" "$W/F5.html"; then
                    pass "F5: remote \"HTML Format\" pastes as text/html, its header gone ($(tr -d '\r\n' < "$W/F5.html" | head -c 120))"
                else
                    fail "F5: remote HTML pasted as \"$(head -c 300 "$W/F5.html" | tr '\r\n' '  ')\""
                fi
                if paste text/rtf "$W/F5.rtf" && [ "$(cat "$W/F5.rtf")" = '{\rtf1\ansi{\b bold} {\i italic}}' ]; then
                    pass "F5: remote \"Rich Text Format\" pastes as text/rtf, exactly"
                else
                    fail "F5: remote RTF pasted as \"$(head -c 200 "$W/F5.rtf")\""
                fi
            else
                fail "F5: the session didn't take the remote HTML and RTF"
            fi
            focus
            if local_copy "$CONN" '.*0xc0f0 "HTML Format"' -t text/html '<b>local</b> <i>html</i> ü'; then
                get "$CONN" "HTML Format"
                got_has 'html fragment="<b>local</b> <i>html</i> ü"' \
                    && pass "F5: local HTML reaches the server as \"HTML Format\", its offsets holding the fragment" \
                    || fail "F5: local HTML at the server: $GOT"
            else
                fail "F5: local HTML isn't offered to the server as \"HTML Format\""
            fi
            focus
            if local_copy "$CONN" '.*0xc0f2 "Rich Text Format"' -t text/rtf '{\rtf1\ansi local {\b rtf}}'; then
                get "$CONN" "Rich Text Format"
                got_has 'rtf="{\\rtf1\\ansi local {\\b rtf}}"' \
                    && pass "F5: local RTF reaches the server as \"Rich Text Format\", exactly" \
                    || fail "F5: local RTF at the server: $GOT"
            else
                fail "F5: local RTF isn't offered to the server as \"Rich Text Format\""
            fi
            for l in "remote Rtf data:" "server pastes format 0xc0f0"; do
                expect "F5: the session logs \"$l\"" has "$l"
            done
        fi

        if want F6; then
            if [ "$FUSE" = yes ]; then
                if remote_copy "$CONN" offer files && paste text/uri-list "$W/F6.uris" 30; then
                    check_remote_files "$W/F6.uris" "through FUSE"
                else
                    fail "F6: the remote files didn't paste as text/uri-list ($(cat "$W/F6.uris.err" 2> /dev/null))"
                fi
            else
                skip_unless SMOKE_REQUIRE_FUSE "F6: no FUSE mount here ($FUSE_WHY): only the copy without it is checked"
            fi
            local_files
            for l in "remote Files data:" "server pastes format 0xc0f3"; do
                expect "F6: the session logs \"$l\"" has "$l"
            done
        fi

        if want F7 && [ "$FUSE" = yes ]; then
            # This server has no locks.
            m=$(mark "$W/rt-server.log")
            cmd "$CONN" "clip delay 150" "clip delay 150"
            if remote_file 2 3000000 "$W/data/file-2" && paste text/uri-list "$W/F7u.uris"; then
                cat "$(path_of "$W/F7u.uris")" > "$W/F7u.got" 2> "$W/F7u.err" &
                reader=$!
                begun "$m"
                remote_file 3 3000000 "$W/data/file-3"
                wait "$reader"; rc=$?
                n=$(stat -c %s "$W/F7u.got")
                if [ "$rc" != 0 ] && [ "$n" -lt 3000000 ] && cmp -s -n "$n" "$W/F7u.got" "$W/data/file-2"; then
                    pass "F7: without locks, a file being read ends with an error when another is copied ($n bytes of it, none of the other's)"
                else
                    fail "F7: without locks, a file being read when another was copied: exit $rc, $n bytes, $(cmp "$W/F7u.got" "$W/data/file-2" 2>&1 | head -1)"
                fi
            else
                fail "F7: the remote file didn't paste ($(cat "$W/F7u.uris.err" 2> /dev/null))"
            fi
            cmd "$CONN" "clip delay 0" "clip delay 0"
            # (FreeRDP's helper by itself locks each list of a server that has locks, whether or
            # not it announced them.)
            n=$(srv_count "$m" "clip client reads file 0 range")
            [ "$n" -gt 0 ] && [ "$(srv_count "$m" "clip client (un)?locks|of lock")" = 0 ] && pass "F7: no lock is asked of a server without them, in $n reads" \
                || fail "F7: a server without locks, $n reads: $(srv_line "$m" "clip client (un)?locks|of lock")"
        fi
        if want F7; then
            # Nor has it a lock on ours: it reads a local file on, whatever is offered since,
            # until it asks for the list of others.
            # goes_on WHAT: the server's read, which waited while WHAT happened.
            goes_on() {
                cmd "$CONN" "clip pause off" "clip pause off"
                server_read seven.bin "$m" && pass "F7: without locks, the server reads a local file on while $1" \
                    || fail "F7: without locks, a local file the server was reading while $1: $(srv_line "$m" "clip file 0 ")"
            }
            focus
            m=$(mark "$W/rt-server.log")
            if reading seven.bin; then
                printf 'text in between' | local_copy "$CONN" "0xd" && get "$CONN" 13
                got_has 'text="text in between"' || fail "F7: without locks, text copied here meanwhile: ${GOT:-not offered}"
                goes_on "text is copied here"
            else
                fail "F7: without locks, the local file isn't offered to the server: $GOT"
            fi
            m=$(mark "$W/rt-server.log")
            if reading seven.bin; then
                m2=$(mark "$W/rt-server.log")
                swaymsg workspace 2 > /dev/null; sleep 0.5; swaymsg workspace 1 > /dev/null
                focus
                srv_wait "$m2" "^rt-server: connection $CONN: clip client formats: .*FileGroupDescriptorW" 10 \
                    || fail "F7: the same isn't offered again as the focus comes back: this checks nothing"
                goes_on "the same is offered again"
            else
                fail "F7: without locks, the local file isn't offered to the server again: $GOT"
            fi
        fi

        if want R4 && [ "$FUSE" = yes ]; then
            # Through FUSE a huge file lists; nothing reads it until something opens it.
            m=$(mark "$W/rt-server.log")
            if remote_copy "$CONN" offer huge && paste text/uri-list "$W/R4f.uris" 20; then
                $DATA uris --stat "$W/R4f.uris" > "$W/R4f.got" 2>&1
                grep -qP "/huge\.bin\t1125899906842624$" "$W/R4f.got" \
                    && pass "R4: through FUSE, a remote file of 1 PiB lists at its size" \
                    || fail "R4: through FUSE, the huge file: $(tr '\t\n' ' ;' < "$W/R4f.got")"
                # (A read would follow the listing at once: a second for it to show.)
                sleep 1
                n=$(srv_count "$m" "^rt-server: connection $CONN: clip client reads file 0 range")
                [ "$n" = 0 ] && pass "R4: through FUSE, listing it reads none of it" \
                    || fail "R4: through FUSE, listing the huge file read $n ranges"
            else
                fail "R4: through FUSE, the huge file didn't list ($(cat "$W/R4f.uris.err" 2> /dev/null))"
            fi
        fi

        no_panic
        end_session
        if [ "$FUSE" = yes ] && { want F6 || want R4; }; then
            l=$(for c in F6 R4; do want $c && printf '%s,' $c; done)
            if mounted; then
                fail "${l%,}: the session's FUSE mount stays after it ends: $(awk -v w="$W/tmp/" 'index($2, w) == 1 { print $2 }' /proc/mounts)"
                unmount_ours
            else
                pass "${l%,}: the FUSE mount goes with the session"
            fi
        fi
    fi
fi

# --- F6 (no FUSE) R4: the session with no new privileges -------------------------------

if want F6 || want R4; then
    session N "$SEEN/rt.rdp" --nofuse --connect-untrusted --allow=clipboard --debug=clip
    CASE=$(for c in F6 R4; do want $c && printf '%s,' $c; done); CASE=${CASE%,}
    if signed_in; then
        breakit "$CONN"
        NOFUSE=$(fuse_state)
        if [ "$NOFUSE" != no ]; then
            why="the session made its FUSE mount even with no new privileges (as root?)"
            [ "$NOFUSE" = none ] && why="neither a mount nor \"cannot mount\" in 5 s"
            skip_unless SMOKE_REQUIRE_NOFUSE "$CASE: $why: no copy without FUSE to check here"
        else
            pass "$CASE: $([ -n "${CLIP_FLATPAK:-}" ] && echo "in the Flatpak's sandbox" || echo "with no new privileges") the FUSE mount fails (\"cannot mount\"): files are copied to paste"
            if want F6; then
                # A delay on each range: the copy takes over a second, so its notice shows.
                cmd "$CONN" "clip delay 800" "clip delay 800"
                nm=$(mark "$NOTES")
                if remote_copy "$CONN" offer files && paste text/uri-list "$W/F6n.uris" 40; then
                    check_remote_files "$W/F6n.uris" "copied (no FUSE)"
                    grep -qF "$PASTED/" "$W/F6n.uris.got" && pass "F6: the copies are in the cache's pasted folder" \
                        || fail "F6: the copies aren't under $PASTED: $(cut -f1 "$W/F6n.uris.got" | tr '\n' ';')"
                else
                    fail "F6: the remote files weren't copied to paste ($(cat "$W/F6n.uris.err" 2> /dev/null))"
                fi
                expect "F6: the session logs its copy (\"copying 2 file(s), 1.6 MB\")" \
                    has_re "clipboard: copying 2 file\(s\), 1\.6 MB, from the remote computer to paste them \(no FUSE mount here\)"
                if notifier; then
                    # The notice and its close (the copy is done by the paste's end; its
                    # close may come a moment later).
                    id=
                    for _ in $(seq 50); do
                        id=$(notices "$nm" | grep -m1 'summary="Copying from the remote computer to paste"' | cut -d' ' -f2)
                        [ -n "$id" ] && notices "$nm" | grep -q "^close $id$" && break
                        sleep 0.2
                    done
                    shown=$(notices "$nm" | grep -c '^notify [0-9]* replaces=0 .*summary="Copying from the remote computer to paste"')
                    [ "$shown" = 1 ] && pass "F6: one notice while the files copy ($(notices "$nm" | grep -m1 'Copying from' | sed 's/.*body=//'))" \
                        || fail "F6: $shown notices for the copy (want one): $(notices "$nm" | tr '\n' ';')"
                    if [ -n "$id" ] && notices "$nm" | grep -q "^close $id$"; then
                        pass "F6: the notice goes when the copy is done"
                    else
                        fail "F6: the copy's notice stays ($(notices "$nm" | tr '\n' ';'))"
                    fi
                    notices "$nm" | grep -q "weren't pasted" && fail "F6: a failure notice: $(notices "$nm" | grep "weren't pasted")"
                else
                    skip_unless SMOKE_REQUIRE_GI "F6: the copy's notice: no python3-gi for the stand-in notification daemon"
                fi
                cmd "$CONN" "clip delay 0" "clip delay 0"
                # (In the other section too, for the build.)
                [ -n "${CLIP_FLATPAK:-}" ] && local_files
            fi
            if want R4; then
                R4_SIZE=
                [ "${CLIP_BREAK:-}" = r4 ] && R4_SIZE=$(( 20 << 20 ))
                # r4_refused HOW KIND: the remote clipboard holds KIND; a paste of it is
                # refused at once, not a byte asked for or written, a notice says why.
                r4_refused() {
                    local how=$1 kind=$2 m nm lm t0 t n bytes peak
                    m=$(mark "$W/rt-server.log"); nm=$(mark "$NOTES"); lm=$(mark "$LOG")
                    remote_copy "$CONN" offer "$kind" || { fail "R4: $how: the session didn't take it"; return; }
                    # A probe that lists the types reads nothing. (A copy would start at
                    # once: half a second for it to show.)
                    wl-paste -l > /dev/null 2>&1
                    sleep 0.5
                    since "$LOG" "$lm" | grep -aq "clipboard: copying" && fail "R4: $how: listing the types started a copy"
                    # The pasted folder watched from before the paste to its end: the most
                    # it ever held (a failed copy removes its folder after).
                    rm -f "$W/peak.stop"
                    $DATA peak "$PASTED" "$W/peak.stop" > "$W/peak.out" 2>&1 &
                    local peaker=$!
                    t0=$(date +%s)
                    paste text/uri-list "$W/R4.uris" 30
                    t=$(( $(date +%s) - t0 ))
                    log_wait "$lm" "pasting files failed|clipboard: copied" 10
                    : > "$W/peak.stop"; wait "$peaker"
                    if since "$LOG" "$lm" | grep -aq "pasting files failed: not enough disk space"; then
                        pass "R4: $how: refused for lack of space in $t s ($(since "$LOG" "$lm" | grep -a -m1 "not enough disk space" | sed 's/.*failed: //'))"
                    else
                        fail "R4: $how: not refused for lack of space ($(since "$LOG" "$lm" | grep -a "clipboard: \(copying\|copied\|pasting\)" | tr '\n' ';'))"
                    fi
                    [ -s "$W/R4.uris" ] && fail "R4: $how: the paste got a list: $(head -c 200 "$W/R4.uris")"
                    n=$(srv_count "$m" "^rt-server: connection $CONN: clip client reads file [0-9]+ range")
                    [ "$n" = 0 ] && pass "R4: $how: not a byte of it asked for" || fail "R4: $how: $n ranges asked for"
                    peak=$(cat "$W/peak.out")
                    [ "$peak" = 0 ] && pass "R4: $how: nothing written in the cache's pasted folder, all along (0 bytes at most)" \
                        || fail "R4: $how: up to ${peak:-?} bytes in $PASTED during the paste"
                    bytes=$(find "$PASTED" -type f -printf '%s\n' 2> /dev/null | awk '{ s += $1 } END { print s + 0 }')
                    [ "$bytes" = 0 ] && pass "R4: $how: nothing left in the cache's pasted folder" \
                        || fail "R4: $how: $bytes bytes left in $PASTED"
                    if notifier; then
                        local want_note="summary=\"Files from the remote computer weren't pasted\" body=\"Copying them failed: not enough disk space"
                        for _ in $(seq 25); do notices "$nm" | grep -qF "$want_note" && break; sleep 0.2; done
                        if notices "$nm" | grep -qF "$want_note"; then
                            pass "R4: $how: a notice says the files weren't pasted, for lack of space"
                        else
                            fail "R4: $how: no notice of the failure ($(notices "$nm" | tr '\n' ';'))"
                        fi
                    else
                        skip_unless SMOKE_REQUIRE_GI "R4: $how: the failure's notice: no python3-gi for the stand-in notification daemon"
                    fi
                }
                r4_refused "a file of 1 PiB declared" "huge${R4_SIZE:+=$R4_SIZE}"
                r4_refused "a file listed with no size, $([ -n "$R4_SIZE" ] && echo "$R4_SIZE bytes" || echo "1 PiB") when asked" "unsized${R4_SIZE:+=$R4_SIZE}"
                expect "R4: the unsized file's size was asked for" \
                    grep -aqE "^rt-server: connection $CONN: clip client reads file 0 size: ${R4_SIZE:-1125899906842624}$" "$W/rt-server.log"
                # One that fits on the disk but would leave less than the 1 GB kept free.
                free=$(df -B1 --output=avail "$W" | tail -1 | tr -d ' ')
                fits=$(( free - (512 << 20) ))
                [ -n "$R4_SIZE" ] && fits=$R4_SIZE
                if [ "$fits" -gt $(( 16 << 20 )) ]; then
                    r4_refused "a file that fits but would leave under 1 GB free ($(( fits / 1000000 )) MB, $(( free / 1000000 )) MB free)" "huge=$fits"
                else
                    skip "R4: under 1 GB free here: a file that fits but leaves less isn't checked"
                fi
            fi
        fi
        no_panic
        end_session
    fi
fi

# --- F3: the untrusted file without --allow; the control with it -----------------------

if want F3; then
    session F3 "$SEEN/rt.rdp" --connect-untrusted --debug=clip /w:1600 /h:900
    if signed_in nochannel; then
        expect "F3: the session says redirections from this file are off" has "redirections from this file are off"
        expect "F3: the session doesn't join the clipboard channel" \
            srv_wait "$SMARK" "^rt-server: connection $CONN: clip not joined$" 5
        focus
        m=$(mark "$W/rt-server.log")
        printf 'F3 local' | wl-copy
        focus; sleep 3
        n=$(srv_count "$m" "^rt-server: connection $CONN: clip client formats")
        [ "$n" = 0 ] && pass "F3: local text doesn't reach the server" || fail "F3: the session sent $n format lists"
        if cmd "$CONN" "clip offer text" "clip: no channel" && ! wl-paste -l 2> /dev/null | grep -q "^application/x-rustytsc-remote-" \
            && [ "$(timeout 5 wl-paste -n 2> /dev/null)" = "F3 local" ]; then
            pass "F3: the server has no clipboard to offer from; the local clipboard keeps its text"
        else
            fail "F3: the local clipboard after the server's try: $(wl-paste -l 2>&1 | tr '\n' ' ')"
        fi
        has "clipboard: remote offers" && fail "F3: the session took remote offers"
        no_panic
        end_session
    fi
    # The control: the same file with --allow=clipboard joins and copies.
    session F3c "$SEEN/rt.rdp" --connect-untrusted --allow=clipboard --debug=clip
    if signed_in; then
        breakit "$CONN"
        expect "F3: with --allow=clipboard (the control) the session says it is allowed" has "allowed from this file: [Clipboard]"
        if remote_copy "$CONN" text F3 control && paste 'text/plain;charset=utf-8' "$W/F3c.paste" && [ "$(cat "$W/F3c.paste")" = "F3 control" ]; then
            pass "F3: with --allow=clipboard (the control) remote text pastes"
        else
            fail "F3: with --allow=clipboard, remote text pasted as \"$(cat "$W/F3c.paste" 2> /dev/null)\""
        fi
        end_session
    fi
fi

# --- A11: --trust-file -------------------------------------------------------------------

if want A11; then
    session A11 "$SEEN/rt.rdp" --trust-file --debug=clip /w:1600 /h:900
    if signed_in; then
        breakit "$CONN"
        expect "A11: no \"redirections from this file are off\"" not has "redirections from this file are off"
        focus
        if printf 'A11 local é' | local_copy "$CONN" 0xd && get "$CONN" 13 && got_has 'text="A11 local é"'; then
            pass "A11: the file's redirectclipboard works without --allow: local text reaches the server"
        else
            fail "A11: local text at the server: ${GOT:-no format list}"
        fi
        if remote_copy "$CONN" text A11 remote && paste 'text/plain;charset=utf-8' "$W/A11.paste" && [ "$(cat "$W/A11.paste")" = "A11 remote" ]; then
            pass "A11: remote text pastes locally"
        else
            fail "A11: remote text pasted as \"$(cat "$W/A11.paste" 2> /dev/null)\""
        fi
        no_panic
        end_session
    fi
fi

# --- R3: two session processes, two connections -----------------------------------------

if want R3; then
    session R3a "$SEEN/rt.rdp" --connect-untrusted --allow=clipboard --debug=clip
    if signed_in; then
        A_PID=$SPID A_CONN=$CONN A_LOG=$LOG
        session R3b "$SEEN/rt.rdp" --connect-untrusted --allow=clipboard --debug=clip
        if signed_in; then
            B_PID=$SPID B_CONN=$CONN B_LOG=$LOG
            breakit "$A_CONN"; breakit "$B_CONN"
            # r3 FROM_PID FROM_CONN TO_PID TO_CONN TEXT: copied on FROM's server, pasted
            # on TO's: TO offers it like any local copy (it isn't its own).
            r3() {
                local m
                SPID=$1
                remote_copy "$2" text "$5" || { fail "R3: connection $2's remote copy wasn't taken"; return; }
                m=$(mark "$W/rt-server.log")
                SPID=$3
                focus
                if srv_wait "$m" "^rt-server: connection $4: clip client formats: 0xd" 10 && get "$4" 13 && got_has "text=\"$5\""; then
                    pass "R3: text copied on connection $2's server pastes on connection $4's (\"$5\")"
                else
                    fail "R3: connection $4 didn't get connection $2's copy: ${GOT:-no format list}"
                fi
            }
            GOT=
            r3 "$A_PID" "$A_CONN" "$B_PID" "$B_CONN" "from A's server"
            GOT=
            r3 "$B_PID" "$B_CONN" "$A_PID" "$A_CONN" "from B's server"
            # Both were there all along: two processes, two connections, neither ended.
            if kill -0 "$A_PID" 2> /dev/null && kill -0 "$B_PID" 2> /dev/null \
                && ! grep -aqE "^rt-server: connection ($A_CONN|$B_CONN): ended" "$W/rt-server.log"; then
                pass "R3: both sessions ran at once throughout (connections $A_CONN and $B_CONN)"
            else
                fail "R3: a session or its connection ended during the copies ($(grep -aE "^rt-server: connection ($A_CONN|$B_CONN): ended" "$W/rt-server.log" | tr '\n' ';'))"
            fi
            SPID=$B_PID LOG=$B_LOG CASE=R3b
            no_panic; end_session
        fi
        SPID=$A_PID LOG=$A_LOG CASE=R3a
        no_panic; end_session
    fi
fi

# --- U17: the clipboard in the manager's tab, then in the session's own window -----------
# (and R3's other path: a session of its own and the tab, through the app)

# centre_of TITLE: the centre of the window with that title.
centre_of() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("name") == sys.argv[1] and n.get("pid"):
        r = n["rect"]; print(r["x"] + r["width"] // 2, r["y"] + r["height"] // 2); sys.exit(0)
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin)); sys.exit(1)' "$1"
}
# app_text WHERE CONN XY: text both ways with the app's session on CONN, shown at XY (a
# tab or its window): a click there, local text reaches the server; a click (the app's
# input serial, newer than wl-copy's), a remote copy pastes locally.
app_text() {
    local where=$1 conn=$2 xy=$3 m
    # shellcheck disable=SC2086
    click $xy
    GOT=
    if printf '%s local ü' "$where" | local_copy "$conn" 0xd && get "$conn" 13 && got_has "text=\"$where local ü\""; then
        pass "U17: in the $where, local text reaches the server"
    else
        fail "U17: in the $where, local text at the server: ${GOT:-no format list}"
    fi
    # shellcheck disable=SC2086
    click $xy
    m=$(mark "$W/rt-server.log")
    if cmd "$conn" "clip text $where remote 🦀" "clip offered 1 formats" \
        && srv_wait "$m" "^rt-server: connection $conn: clip client took our formats$" 10; then
        if pastes "$where remote 🦀"; then
            pass "U17: in the $where, remote text pastes locally (wl-paste)"
        else
            fail "U17: in the $where, remote text pasted as \"$(head -c 100 <<< "$PASTED")\""
        fi
    else
        fail "U17: the $where's session didn't take the remote text"
    fi
}

# app_tab ID [--nofuse]: the app's manager with the server's connection open in a tab
# (--nofuse: with no new privileges, as in `session`), its config and data in $W/ID. Sets
# CASE, LOG, APP_LOG, APP (to be ended by end_app) and T_CONN, the tab's connection.
MANAGER="rustytsc - Connection Manager"
manager() { smoke_windows | grep -qxF "$MANAGER"; }
in_app() { env XDG_CONFIG_HOME="$U/config" XDG_DATA_HOME="$U/data" TMPDIR="$W/tmp" XDG_CACHE_HOME="$W/cache" GDK_BACKEND=wayland "$@"; }
app_tab() {
    local pre=()
    [ "${2:-}" = --nofuse ] && pre=(setpriv --no-new-privs)
    U=$W/$1 APP=
    CASE=${1%-*}
    mkdir -p "$U/config/freerdp/server" "$U/data"
    cp "$W/rt.crt" "$U/config/freerdp/server/127.0.0.1_$RT_PORT.pem"
    rt_rdp "$U/$1.rdp" "redirectclipboard:i:1"
    if [ ! -x "$BIN/rustytsc" ]; then
        skip_unless SMOKE_REQUIRE_APP "$CASE: $BIN/rustytsc isn't built (scripts/cargo.sh build -p rustytsc)"
        return 1
    elif ! in_app timeout 20 "$BIN/rustytsc" --import="$U/$1.rdp" --allow=clipboard < /dev/null > "$U/import.log" 2>&1 \
        || ! grep -aq "1 connection added." "$U/import.log"; then
        fail "$CASE: the import: $(tr '\n' ';' < "$U/import.log")"
        return 1
    fi
    LOG=$U/app.log SMARK=$(mark "$W/rt-server.log")
    APP_LOG=$LOG
    in_app "${pre[@]}" "$BIN/rustytsc" --new-instance --session-binary="$BIN/rustytsc-session" --session-output=inherit --manager \
        --credentials-fd=3 3< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") > "$LOG" 2>&1 < /dev/null &
    APP=$!
    for _ in $(seq 75); do manager && break; sleep 0.2; done
    manager || { fail "$CASE: no manager"; return 1; }
    sleep 1
    click 100 114 2
    # The tab asks for the password (the file has the user name), as in
    # launcher-smoke's R7.
    rt_wait "$LOG" "session 1: asks for credentials|session 1: connected" 30
    if ! grep -aq "session 1: connected" "$LOG" && grep -aq "session 1: asks for credentials" "$LOG"; then
        sleep 0.5; type_text "$RT_PASSWORD"; key 28
    fi
    if ! rt_wait "$LOG" "session 1: connected" 40; then
        fail "$CASE: the tab's session didn't connect ($(tail -3 "$LOG" | tr '\n' ';'))"
        return 1
    elif ! srv_wait "$SMARK" "^rt-server: connection [0-9]+: clip client formats: " 15; then
        fail "$CASE: the tab's session didn't start the clipboard channel"
        return 1
    fi
    T_CONN=$(srv "$SMARK" | grep -aoE "^rt-server: connection [0-9]+: from " | head -1 | grep -oE "[0-9]+")
    breakit "$T_CONN"
    pass "$CASE: the connection opens in the manager's tab, with the clipboard"
}
end_app() {
    [ -n "$APP" ] || return 0
    no_panic
    kill "$APP" 2> /dev/null; sleep 1
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc( |-session )"
    wait "$APP" 2> /dev/null
    unmount_ours
}

if want U17; then
    if app_tab U17; then
        # The tab's content, right of the tree, while the manager fills the output.
        TAB_XY="800 600"
        app_text tab "$T_CONN" "$TAB_XY"

        if want R3; then
            # A session of its own, on workspace 2 (the manager keeps its size).
            swaymsg workspace 2 > /dev/null
            session R3d "$SEEN/rt.rdp" --connect-untrusted --allow=clipboard --debug=clip
            if signed_in; then
                D_CONN=$CONN
                breakit "$D_CONN"
                # Its copy: the app, focused, passes it on to its tab.
                if remote_copy "$D_CONN" text from the session of its own; then
                    m=$(mark "$W/rt-server.log")
                    swaymsg workspace 1 > /dev/null
                    # shellcheck disable=SC2086
                    click $TAB_XY
                    GOT=
                    if srv_wait "$m" "^rt-server: connection $T_CONN: clip client formats: 0xd" 10 && get "$T_CONN" 13 \
                        && got_has 'text="from the session of its own"'; then
                        pass "R3: text copied in a session of its own pastes in the manager's tab (connection $D_CONN to $T_CONN)"
                    else
                        fail "R3: the tab didn't get the copy of the session of its own: ${GOT:-no format list}"
                    fi
                else
                    fail "R3: the session of its own didn't take its server's copy"
                fi
                # The tab's copy: the session of its own, focused, takes it.
                swaymsg workspace 1 > /dev/null
                # shellcheck disable=SC2086
                click $TAB_XY
                m=$(mark "$W/rt-server.log")
                if cmd "$T_CONN" "clip text from the tab" "clip offered 1 formats" \
                    && srv_wait "$m" "^rt-server: connection $T_CONN: clip client took our formats$" 10; then
                    pastes "from the tab"
                    m=$(mark "$W/rt-server.log")
                    swaymsg workspace 2 > /dev/null
                    focus
                    GOT=
                    if srv_wait "$m" "^rt-server: connection $D_CONN: clip client formats: 0xd" 10 && get "$D_CONN" 13 \
                        && got_has 'text="from the tab"'; then
                        pass "R3: text copied in the manager's tab pastes in a session of its own (connection $T_CONN to $D_CONN)"
                    else
                        fail "R3: the session of its own didn't get the tab's copy: ${GOT:-no format list}"
                    fi
                else
                    fail "R3: the tab's session didn't take its server's copy"
                fi
                no_panic; end_session
            fi
            swaymsg workspace 1 > /dev/null
            CASE=U17 LOG=$APP_LOG
            sleep 0.5
        fi

        # The manager closed with Move to Windows: the session goes on in a window
        # of its own (the app's), with the same clipboard.
        am=$(mark "$LOG")
        click "$(( SWAY_W - 24 ))" 22
        if ! since "$LOG" "$am" | grep -aq "manager: closing with 1 tab(s) open asks first"; then
            fail "U17: closing the manager didn't ask (its close button at $(( SWAY_W - 24 )),22)"
        else
            alt 50
            sleep 1
            title=$(smoke_windows | grep -E " - rustytsc$" | grep -vxF "$MANAGER" | head -1)
            if ! since "$LOG" "$am" | grep -aq "manager: closing answered: windows" || manager || [ -z "$title" ]; then
                fail "U17: Move to Windows: windows are [$(smoke_windows | tr '\n' ';')]"
            else
                pass "U17: Move to Windows: the session goes on in its own window (\"$title\")"
                WIN_XY=$(centre_of "$title")
                app_text window "$T_CONN" "$WIN_XY"
            fi
        fi
    fi
    end_app
fi

# --- F7: a server with the clipboard's locks ----------------------------------------------

if [ -z "${CLIP_FLATPAK:-}" ] && want F7; then
    export RUSTYTSC_TEST_CLIP_KEEP=3
    smoke_end "$RT_PID"; RT_PID=
    rt_start_server --nla --clip-locks || { stop; exit 2; }
    rt_rdp "$SEEN/rt.rdp" "redirectclipboard:i:1"

    session L "$SEEN/rt.rdp" --connect-untrusted --allow=clipboard --debug=clip
    CASE=F7
    if signed_in; then
        breakit "$CONN"
        expect "F7: the client announces the locks to a server that has them" \
            grep -aqE "^rt-server: connection $CONN: clip client capabilities .*lock=yes" "$W/rt-server.log"
        FUSE=$(fuse_state)
        if [ "$FUSE" = yes ]; then
            # A file read slowly, as a file manager copies it, and meanwhile: text is copied
            # there, another file, which is pasted and read as well, and something here.
            m=$(mark "$W/rt-server.log")
            cmd "$CONN" "clip delay 150" "clip delay 150"
            if remote_file 2 9000000 "$W/data/file-2" && paste text/uri-list "$W/F7a.uris"; then
                cat "$(path_of "$W/F7a.uris")" > "$W/F7a.got" 2> "$W/F7a.err" &
                reader=$!
                begun "$m"
                remote_copy "$CONN" text "something else"
                pastes "something else" && pass "F7: text copied there meanwhile pastes" || fail "F7: text copied there meanwhile pastes as \"$PASTED\""
                if remote_file 3 400000 "$W/data/file-3" && paste text/uri-list "$W/F7b.uris"; then
                    cat "$(path_of "$W/F7b.uris")" > "$W/F7b.got" 2> "$W/F7b.err"
                    arrived "another file copied there meanwhile arrives whole" "$W/F7b.got" "$W/data/file-3" $?
                else
                    fail "F7: another file copied there meanwhile didn't paste"
                fi
                printf 'here' | local_copy "$CONN" "0xd"
                kill -0 "$reader" 2> /dev/null && pass "F7: the first file is still being read by then" || fail "F7: the first file was read before the copies were made"
                wait "$reader"
                arrived "a remote file being read arrives whole, whatever is copied meanwhile" "$W/F7a.got" "$W/data/file-2" $?
            else
                fail "F7: the remote file didn't paste ($(cat "$W/F7a.uris.err" 2> /dev/null))"
            fi
            n=$(srv_count "$m" "clip client reads file")
            [ "$n" -gt 0 ] && [ "$(srv_count "$m" "clip client reads file .*of lock")" = "$n" ] && pass "F7: each of $n reads names its lock" \
                || fail "F7: of $n reads, $(srv_count "$m" "clip client reads file .*of lock") name a lock"
            srv_wait "$m" "clip client unlocks clip data [0-9]+ \(0 locked\)$" 20 \
                && pass "F7: both locks go back once nothing is read any more" || fail "F7: locks stay: $(srv_line "$m" "clip client (un)?locks")"
            cmd "$CONN" "clip delay 0" "clip delay 0"
            # More copies than are held, one pasted after the other, and some never pasted.
            m=$(mark "$W/rt-server.log")
            for n in 11 12 13 14 15 16 17; do remote_file $n 1000 "$W/data/file-n" && paste text/uri-list "$W/F7n.uris"; done
            cat "$(path_of "$W/F7n.uris")" > "$W/F7n.got"
            arrived "the last of seven files copied one after the other" "$W/F7n.got" "$W/data/file-n" $?
            most=$(srv "$m" | grep -aoE "\([0-9]+ locked\)" | tr -dc '0-9\n' | sort -n | tail -1)
            [ "${most:-0}" -gt 1 ] && [ "$most" -le 6 ] && pass "F7: no more than five of them are held ($most locks at the most, one on its way back)" || fail "F7: ${most:-no} locks at once"
            remote_copy "$CONN" text "something else"
            srv_wait "$m" "clip client unlocks clip data [0-9]+ \(0 locked\)$" 20 || fail "F7: their locks stay: $(srv_line "$m" "clip client (un)?locks")"
            m=$(mark "$W/rt-server.log")
            for n in 21 22 23; do remote_file $n 1000 "$W/data/file-n"; done
            remote_copy "$CONN" text "the end"
            srv_wait "$m" "clip client unlocks clip data [0-9]+ \(0 locked\)$" 1
            # (The next one is locked before the last is let go of.)
            [ "$(srv "$m" | grep -aoE "client (un)?locks clip data [0-9]+ \([0-9]" | sed 's/.*(//' | tr -d '\n')" = 121210 ] \
                && pass "F7: what is never pasted is let go of as soon as something else is copied" \
                || fail "F7: files never pasted: $(srv "$m" | grep -aoE "client (un)?locks clip data .*" | tr '\n' ';')"
        else
            skip_unless SMOKE_REQUIRE_FUSE "F7: no FUSE mount here: only the copy without it is checked"
        fi

        # The server reads a local file; while it waits with more to read, text is copied
        # here, then another file.
        focus
        m=$(mark "$W/rt-server.log")
        if reading seven.bin; then
            printf 'text in between' | local_copy "$CONN" "0xd" && get "$CONN" 13
            expect "F7: text copied here meanwhile reaches the server" got_has 'text="text in between"'
            local_file eight.bin || fail "F7: another local file isn't offered: $GOT"
            cmd "$CONN" "clip pause off" "clip pause off"
            expect "F7: a local file the server is reading arrives whole, whatever is copied meanwhile" server_read seven.bin "$m"
            srv_wait "$m" "clip we unlock clip data" 5 || fail "F7: the test server kept its lock"
            cmd "$CONN" "clip read 0" "clip reading file 0"
            expect "F7: and the file copied after it" server_read eight.bin "$m"
            # The same file again, by another lock.
            m=$(mark "$W/rt-server.log")
            printf 'text' | local_copy "$CONN" "0xd"
            if local_file eight.bin && cmd "$CONN" "clip read 0" "clip reading file 0"; then
                expect "F7: the same local file copied again is read again" server_read eight.bin "$m"
            else
                fail "F7: the same local file isn't offered again: $GOT"
            fi
            # A server that keeps its lock and reads nothing doesn't keep the file for ever.
            m=$(mark "$W/rt-server.log")
            if reading seven.bin; then
                printf 'text' | local_copy "$CONN" "0xd"
                sleep 8
                cmd "$CONN" "clip pause off" "clip pause off"
                srv_wait "$m" "clip file 0 \"seven.bin\": failed at" 10 \
                    && pass "F7: a local file not on the clipboard any more goes once nothing is read of it" \
                    || fail "F7: a local file nobody read for 8 s: $(srv_line "$m" "clip file 0 ")"
            else
                fail "F7: the local file isn't offered once more: $GOT"
            fi
        else
            fail "F7: the local file isn't offered to the server: $GOT"
        fi
        no_panic
        end_session
        mounted && { fail "F7: a FUSE mount stays after the session"; unmount_ours; } || pass "F7: the FUSE mounts go with the session"
    fi

    session M "$SEEN/rt.rdp" --nofuse --connect-untrusted --allow=clipboard --debug=clip
    CASE=F7
    if signed_in; then
        breakit "$CONN"
        if [ "$(fuse_state)" != no ]; then
            skip_unless SMOKE_REQUIRE_NOFUSE "F7: no copy without FUSE to check here"
        else
            m=$(mark "$W/rt-server.log")
            cmd "$CONN" "clip delay 500" "clip delay 500"
            if remote_file 2 14000000 "$W/data/file-2"; then
                paste text/uri-list "$W/F7c.uris" 40 &
                paster=$!
                begun "$m"
                remote_copy "$CONN" text "something else"
                pastes "something else" && pass "F7: no FUSE: text copied there meanwhile pastes" || fail "F7: no FUSE: text copied there meanwhile pastes as \"$PASTED\""
                kill -0 "$paster" 2> /dev/null && pass "F7: no FUSE: the file is still on its way by then" || fail "F7: no FUSE: the paste ended before the other copy"
                wait "$paster"; rc=$?
                [ "$rc" = 0 ] && cp "$(path_of "$W/F7c.uris")" "$W/F7c.got" 2> /dev/null
                arrived "no FUSE: a remote file being copied for a paste arrives whole, whatever is copied meanwhile" "$W/F7c.got" "$W/data/file-2" "$rc"
                srv_wait "$m" "clip client unlocks clip data [0-9]+ \(0 locked\)$" 5 \
                    && pass "F7: no FUSE: its lock goes back once it is here" || fail "F7: no FUSE: its lock stays: $(srv_line "$m" "clip client (un)?locks")"
            else
                fail "F7: no FUSE: the session didn't take the remote file"
            fi
            # Who asked for the files has gone when something else is copied: nobody wants
            # the rest.
            m=$(mark "$W/rt-server.log"); lm=$(mark "$LOG")
            remote_file 3 9000000 "$W/data/file-3"
            paste text/uri-list "$W/F7d.uris" 1
            begun "$m"
            remote_copy "$CONN" text "the end"
            log_wait "$lm" "clipboard: copying files stopped" 10 && srv_wait "$m" "clip client unlocks clip data [0-9]+ \(0 locked\)$" 5 \
                && pass "F7: no FUSE: a copy nobody waits for stops when something else is copied" \
                || fail "F7: no FUSE: a copy nobody waits for goes on ($(srv_line "$m" "clip client"))"
        fi
        no_panic
        end_session
    fi

    # In the app's tab (the app passes pastes on, and by their numbers it knows which an
    # answer is for): a file on its way, something else copied, and a second file, which is
    # there before the first.
    if app_tab F7-tab --nofuse; then
        CONN=$T_CONN
        if ! has "cannot mount"; then
            skip_unless SMOKE_REQUIRE_NOFUSE "F7: no copy without FUSE in the tab to check here"
        else
            m=$(mark "$W/rt-server.log")
            cmd "$CONN" "clip delay 250" "clip delay 250"
            # tab_file N BYTES: as remote_file, with the click in the tab.
            tab_file() {
                local m
                $DATA content "$1" "$2" "$W/data/file-$1"
                click 800 600
                m=$(mark "$W/rt-server.log")
                cmd "$CONN" "clip offer file=$1:$2" "clip offered " && srv_wait "$m" "clip client took our formats$" 20
            }
            tab_file 2 32000000
            for _ in $(seq 25); do wl-paste -l 2> /dev/null | grep -qx "text/uri-list" && break; sleep 0.2; done
            paste text/uri-list "$W/F7e.uris" 40 &
            paster=$!
            begun "$m"
            tab_file 3 600000
            # (The first file's list is offered until the app has the second's.)
            sleep 1
            paste text/uri-list "$W/F7f.uris" 20; rc=$?
            [ "$rc" = 0 ] && cp "$(path_of "$W/F7f.uris")" "$W/F7f.got" 2> /dev/null
            arrived "in the app's tab: a second file pastes while the first is on its way" "$W/F7f.got" "$W/data/file-3" "$rc"
            kill -0 "$paster" 2> /dev/null && pass "F7: in the app's tab: which it still is by then" || fail "F7: in the app's tab: the first paste ended before the second"
            wait "$paster"; rc=$?
            [ "$rc" = 0 ] && cp "$(path_of "$W/F7e.uris")" "$W/F7e.got" 2> /dev/null
            arrived "in the app's tab: and the first arrives whole" "$W/F7e.got" "$W/data/file-2" "$rc"
        fi
    fi
    end_app
    unset RUSTYTSC_TEST_CLIP_KEEP
fi

# --- The end ------------------------------------------------------------------------------

if [ "$KEEP" = --keep ]; then
    # The watchdog goes: a kept run lasts until Ctrl+C (or the server's RT_LIFETIME).
    kill "$WATCHDOG" 2> /dev/null
    echo "kept: the server on 127.0.0.1:$RT_PORT (fingerprint $RT_FP), logs in $W; Ctrl+C ends it"
    wait "$RT_PID"
fi
stop
if [ "$FAILED" = 0 ]; then
    echo "clip smoke: all passed${CLIP_BREAK:+ (CLIP_BREAK=$CLIP_BREAK: the controls should have failed)}"
    exit 0
fi
echo "clip smoke: FAILED (logs in $W)"
exit 1
