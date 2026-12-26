# Several outputs in the headless sway (tests/smoke/headless-sway.sh), for
# scripts/outputs-smoke.sh: sourced after headless-sway.sh, with W set and sway running.
#
# wlroots names a headless output from a counter that only goes up (HEADLESS-2, -3, ...,
# never one unplugged before), so nothing here assumes a name: smoke_outputs records the
# names create_output makes in the variables the layout names (OUT2, OUT3), as C1 in
# session-smoke.sh does, and every later step uses those variables.

# smoke_outputs ROLE:WxH@X,Y[*SCALE]...: that layout. ROLE is MAIN (HEADLESS-1, the one
# sway starts with) or a variable's name: an output is made for it if it names none, and
# its name is put there. W H are the mode (device pixels), X Y the logical position.
# Then waits until sway shows every rect (logical: the mode over the scale), and sets the
# pointer's box (smoke_box). Status 2, saying what sway has, when it doesn't.
smoke_outputs() {
    local s role name mode pos k before made want=
    for s in "$@"; do
        role=${s%%:*}; s=${s#*:}
        mode=${s%%@*}; s=${s#*@}
        pos=${s%%\**}; k=1
        [[ $s == *\** ]] && k=${s#*\*}
        if [ "$role" = MAIN ]; then
            name=HEADLESS-1
        else
            name=${!role:-}
            if [ -z "$name" ] || ! smoke_output_names | grep -qx -- "$name"; then
                before=$(smoke_output_names | tr '\n' ' ')
                swaymsg create_output > /dev/null || { echo "smoke_outputs: create_output failed"; return 2; }
                made=
                for _ in $(seq 25); do
                    made=$(smoke_output_names | grep -vxF -f <(printf '%s\n' $before) | head -1)
                    [ -n "$made" ] && break
                    sleep 0.2
                done
                [ -n "$made" ] || { echo "smoke_outputs: create_output made no output (there are: $before)"; return 2; }
                printf -v "$role" '%s' "$made"
                name=$made
            fi
        fi
        # enable: an output disabled before (unplug failed) takes its new place too.
        swaymsg "output $name enable resolution $mode position ${pos/,/ } scale $k" > /dev/null \
            || { echo "smoke_outputs: sway refused 'output $name enable resolution $mode position ${pos/,/ } scale $k'"; return 2; }
        want+="$name ${pos/,/ } ${mode/x/ } $k;"
    done
    smoke_wait_rects "$want" || return 2
    smoke_box
}

# The names of sway's outputs, one a line.
smoke_output_names() { swaymsg -t get_outputs -r | python3 -c 'import json, sys; [print(o["name"]) for o in json.load(sys.stdin)]'; }

# smoke_wait_rects "NAME X Y W H SCALE;...": up to 5 s until each output is active with
# that logical rect (W H the mode, over the scale) and scale.
smoke_wait_rects() {
    local i got
    for i in $(seq 25); do
        got=$(swaymsg -t get_outputs -r | python3 -c '
import json, sys
outs = {o["name"]: o for o in json.load(sys.stdin)}
bad = []
for spec in filter(None, sys.argv[1].split(";")):
    n, x, y, w, h, k = spec.split()
    o = outs.get(n)
    want = (int(x), int(y), round(int(w) / float(k)), round(int(h) / float(k)))
    r = o and o["rect"]
    if not o or not o.get("active") or (r["x"], r["y"], r["width"], r["height"]) != want or abs(o["scale"] - float(k)) > 0.001:
        bad.append("%s: %s, not %s at scale %s" % (n, "active %s %s scale %s" % (o.get("active"), r, o.get("scale")) if o else "missing", want, k))
print("; ".join(bad))
sys.exit(1 if bad else 0)' "$1") && return 0
        sleep 0.2
    done
    echo "smoke_outputs: the outputs didn't take their places: $got"
    return 1
}

# smoke_box: SWAY_X0 SWAY_Y0 SWAY_W SWAY_H, the active outputs' bounding box (logical).
# wlroots maps a virtual pointer made without an output to that whole box, so vp's W H
# must be its size, and X Y are from its corner (hover and click below do that).
smoke_box() {
    read -r SWAY_X0 SWAY_Y0 SWAY_W SWAY_H < <(swaymsg -t get_outputs -r | python3 -c '
import json, sys
r = [o["rect"] for o in json.load(sys.stdin) if o.get("active")]
x, y = min(a["x"] for a in r), min(a["y"] for a in r)
print(x, y, max(a["x"] + a["width"] for a in r) - x, max(a["y"] + a["height"] for a in r) - y)')
}

# smoke_remove_output NAME: turned off, which takes it from the clients as unplugging does
# (its wl_output goes). Not sway's `unplug`: sway 1.11 then uses memory it has freed, and
# crashes or sends the clients rubbish (a plain GTK window on that output ends too, with
# "Argument list too long"). The output stays in sway's own list, off, under its name.
smoke_remove_output() { swaymsg "output $1 disable" > /dev/null; }

# smoke_unplug VAR...: take away the outputs those variables name, and empty them.
smoke_unplug() {
    local v
    for v in "$@"; do
        [ -n "${!v:-}" ] || continue
        smoke_remove_output "${!v}"
        printf -v "$v" '%s' ''
    done
    smoke_box
}

# smoke_one_output: back to HEADLESS-1 alone, 1600x1000 at scale 1.
smoke_one_output() {
    local o
    for o in $(smoke_output_names | grep -vx HEADLESS-1); do
        smoke_remove_output "$o"
    done
    OUT2= OUT3=
    swaymsg "output HEADLESS-1 enable resolution 1600x1000 position 0 0 scale 1" > /dev/null
    smoke_wait_rects "HEADLESS-1 0 0 1600 1000 1;"
    smoke_box
}

# hover X Y / click X Y [CLICKS]: the pointer there, in the layout's logical pixels.
hover() { timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(( $1 - SWAY_X0 )) $(( $2 - SWAY_Y0 )) 272 0; }
click() {
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(( $1 - SWAY_X0 )) $(( $2 - SWAY_Y0 )) 272 "${3:-1}"
    sleep 1
}

# smoke_shot NAME OUTPUT SCALE: that output's picture in device pixels, $W/NAME.ppm
# (grim's own default is the greatest output scale).
smoke_shot() { grim -t ppm -s "$3" -o "$2" "$W/$1.ppm"; }

# wins_out [APP_ID]: the windows (with that app_id), one a line:
# "OUTPUT|NAME|FULLSCREEN|X Y W H|PID|FOCUSED|CON_ID", the rect the content's (logical).
cat > "$W/wins_out.py" <<'PY'
import json, sys
app = sys.argv[1] if len(sys.argv) > 1 else None
def walk(n, out):
    if n.get("type") == "output":
        out = n.get("name")
    if n.get("pid") and (app is None or n.get("app_id") == app):
        r, w = n["rect"], n["window_rect"]
        print("%s|%s|%s|%d %d %d %d|%s|%d|%s" % (out, n.get("name"), n.get("fullscreen_mode", 0),
              r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"], n["pid"], n.get("focused", False), n["id"]))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c, out)
walk(json.load(sys.stdin), None)
PY
wins_out() { swaymsg -t get_tree | python3 "$W/wins_out.py" "$@"; }

# wait_wins N ERE SECS [APP_ID]: until exactly N windows (with that app_id) and all of
# them match.
wait_wins() {
    local i all
    for i in $(seq $(( $3 * 5 ))); do
        all=$(wins_out ${4:+"$4"})
        [ "$(printf '%s' "$all" | grep -c .)" = "$1" ] && [ "$(printf '%s' "$all" | grep -cE -- "$2")" = "$1" ] && return 0
        sleep 0.2
    done
    return 1
}
