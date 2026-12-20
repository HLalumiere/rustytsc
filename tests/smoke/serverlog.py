"""What reached FreeRDP's Sample server, from its debug log (WLOG_FILTER
com.freerdp.server.sample:DEBUG), for the smoke scripts. Plain python3.

  serverlog.py LOG MARK events [KIND...] [--moves]
      the input events after line MARK, one a line, as the server logged them:
        key FLAGS CODE        a scancode (flags 0x8000 release, 0x0100 extended, 0x0200 E1)
        unicode FLAGS CODE
        mouse FLAGS X Y       (0x8000 down; 0x1000 left, 0x2000 right, 0x4000 middle;
                              0x0200 wheel, 0x0400 horizontal wheel, 0x0100 negative)
        ext FLAGS X Y         the X buttons (0x8000 down; 0x0001 X1 back, 0x0002 X2 forward)
        rel FLAGS DX DY       relative motion and buttons (flags as mouse)
        sync FLAGS            the lock keys (hex as logged: 2 Num Lock, 4 Caps Lock)
        desktop WxHxBPP       a connection's desktop (once a connection)
        autologon DOMAIN\\USER a connection that signs in by itself
      KINDs pick (all by default). Pointer moves alone (mouse 0800) are left out unless
      --moves. FreeRDP sends a focus-in as Tab up, synchronize, Tab up: those Tab-ups
      (key 8000 000F next to a sync) are left out.
  serverlog.py LOG MARK held
      replays the keys and buttons after MARK and prints what is still down (a
      synchronize sets every key up, MS-RDPBCGR 2.2.8.1.1.3.1.1.5); status 1 if any.

Status 0 when it holds, 1 when it doesn't, 2 on bad arguments or a log it can't read.
"""

import re
import sys

PATTERNS = [
    ("key", re.compile(r"Client sent a keyboard event \(flags:0x([0-9A-F]{4}) code:0x([0-9A-F]{4})\)")),
    ("unicode", re.compile(r"Client sent a unicode keyboard event \(flags:0x([0-9A-F]{4}) code:0x([0-9A-F]{4})\)")),
    ("mouse", re.compile(r"Client sent a mouse event \(flags:0x([0-9A-F]{4}) pos:(\d+),(\d+)\)")),
    ("ext", re.compile(r"Client sent an extended mouse event \(flags:0x([0-9A-F]{4}) pos:(\d+),(\d+)\)")),
    ("rel", re.compile(r"Client sent a relative mouse event \(flags:0x([0-9A-F]{4}) pos:(-?\d+),(-?\d+)\)")),
    ("sync", re.compile(r"Client sent a synchronize event \(flags:0x([0-9A-F]+)\)")),
    ("desktop", re.compile(r"Client requested desktop: (\d+x\d+x\d+)")),
    ("autologon", re.compile(r" and wants to login automatically as (\S*)")),
]
TAB_UP = "key 8000 000F"


def die(message):
    print(f"serverlog.py: {message}", file=sys.stderr)
    sys.exit(2)


def read_events(path, mark):
    try:
        lines = open(path, encoding="utf-8", errors="replace").read().splitlines()[mark:]
    except OSError as e:
        die(str(e))
    events = []
    for line in lines:
        for kind, pattern in PATTERNS:
            m = pattern.search(line)
            if m:
                events.append(" ".join((kind,) + m.groups()))
                break
    # The focus-in's Tab-ups, on either side of its synchronize.
    drop = set()
    for i, e in enumerate(events):
        if e.startswith("sync "):
            if i > 0 and events[i - 1] == TAB_UP:
                drop.add(i - 1)
            if i + 1 < len(events) and events[i + 1] == TAB_UP:
                drop.add(i + 1)
    return [e for i, e in enumerate(events) if i not in drop]


def held(events):
    keys, buttons = {}, {}
    for e in events:
        kind, *f = e.split()
        if kind == "sync":
            keys.clear()
        elif kind == "key":
            flags, code = int(f[0], 16), int(f[1], 16)
            k = (flags & 0x0300, code)
            if flags & 0x8000:
                keys.pop(k, None)
            else:
                keys[k] = e
        elif kind in ("mouse", "rel"):
            flags = int(f[0], 16)
            for bit, name in ((0x1000, "left"), (0x2000, "right"), (0x4000, "middle")):
                if flags & bit and not flags & 0x0200 and not flags & 0x0400:
                    if flags & 0x8000:
                        buttons[name] = e
                    else:
                        buttons.pop(name, None)
        elif kind == "ext":
            flags = int(f[0], 16)
            for bit, name in ((0x0001, "back"), (0x0002, "forward")):
                if flags & bit:
                    if flags & 0x8000:
                        buttons[name] = e
                    else:
                        buttons.pop(name, None)
    return list(keys.values()) + [f"{n} button ({e})" for n, e in buttons.items()]


def main():
    if len(sys.argv) < 4:
        print(__doc__)
        sys.exit(2)
    path, cmd, args = sys.argv[1], sys.argv[3], sys.argv[4:]
    try:
        mark = int(sys.argv[2])
    except ValueError:
        die(f"not a line number: {sys.argv[2]}")
    events = read_events(path, mark)
    if cmd == "events":
        moves = "--moves" in args
        kinds = [a for a in args if a != "--moves"]
        bad = [k for k in kinds if k not in dict(PATTERNS)]
        if bad:
            die(f"unknown kinds {bad}")
        for e in events:
            kind = e.split()[0]
            if kinds and kind not in kinds:
                continue
            if not moves and kind == "mouse" and e.split()[1] == "0800":
                continue
            print(e)
    elif cmd == "held":
        if args:
            die(f"unexpected arguments: {args}")
        down = held(events)
        for d in down:
            print(d)
        sys.exit(1 if down else 0)
    else:
        die(f"unknown command {cmd}")


if __name__ == "__main__":
    main()
