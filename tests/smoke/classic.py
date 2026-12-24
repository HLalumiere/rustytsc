"""rt-server's classic drawing (tests/testserver/rt-classic.c) in a picture of the output
(grim -t ppm), for scripts/classic-smoke.sh. Plain python3, no PIL. Find the desktop's
place with grid.py's find (the same green frame).

The desktop of W x H pixels: a 1-pixel green frame (0, 255, 0) at its edges (its bottom
line black where x % 4 is 3: rt-classic.c says why), and at (x, y) inside red = (x + W) %
256, green = (y + H) % 256, blue = 128 + (x // 256 + 3 * (y // 256)) % 128. While it
animates, the box at (64, 64), 512x256: a frame counter in its top 32 rows (16 cells of
32x32, the frame number's bits from the highest, white for 1, black for 0), and a magenta
bar (255, 0, 255) under it.

  classic.py FILE check BX BY BW BH W H TOL [--no-box]
      the picture's box (BX, BY) BW x BH is that desktop 1:1, from its top left corner:
      every pixel within TOL of the pattern on each channel (0 where nothing is lost; 16
      bits a pixel needs 8). --no-box leaves the animation's box out. Prints the share
      that matches, and where those that don't are
  classic.py FILE counter BX BY
      the frame number the counter shows, with the desktop's top left corner at (BX, BY)
      in the picture: printed, or "none" (a cell neither white nor black)

The checks exit 0 when they hold, 1 when they don't, 2 on a bad picture or arguments.
"""

import sys

BOX = (64, 64, 512, 256)
CELL = 32


def die(message):
    print(f"classic.py: {message}", file=sys.stderr)
    sys.exit(2)


def load(path):
    data = open(path, "rb").read()
    magic, size, _, pixels = data.split(b"\n", 3)
    if magic != b"P6":
        die(f"{path}: not a binary PPM")
    w, h = map(int, size.split())
    if len(pixels) < w * h * 3:
        die(f"{path}: short")
    return w, h, pixels


def expected(x, y, dw, dh):
    if x == 0 or y == 0 or x == dw - 1 or (y == dh - 1 and x % 4 != 3):
        return (0, 255, 0)
    if y == dh - 1:
        return (0, 0, 0)
    return ((x + dw) & 0xFF, (y + dh) & 0xFF, 0x80 | (((x >> 8) + 3 * (y >> 8)) & 0x7F))


def in_box(x, y):
    bx, by, bw, bh = BOX
    return bx <= x < bx + bw and by <= y < by + bh


def check(w, h, px, args):
    if len(args) < 7:
        die("check BX BY BW BH W H TOL [--no-box]")
    bx, by, bw, bh, dw, dh, tol = (int(a) for a in args[:7])
    no_box = "--no-box" in args[7:]
    if bw <= 0 or bh <= 0 or bx < 0 or by < 0 or bx + bw > w or by + bh > h:
        die(f"box {bx},{by} {bw}x{bh} outside the {w}x{h} picture")
    if bw > dw or bh > dh:
        print(f"the {bw}x{bh} box is larger than the {dw}x{dh} desktop")
        sys.exit(1)
    bad = 0
    first = None
    rows = {}
    cols = {}
    total = 0
    for y in range(bh):
        want = b"".join(bytes(expected(x, y, dw, dh)) for x in range(bw))
        start = ((by + y) * w + bx) * 3
        got = px[start:start + bw * 3]
        if got == want and not no_box:
            total += bw
            continue
        for x in range(bw):
            if no_box and in_box(x, y):
                continue
            total += 1
            g = got[x * 3:x * 3 + 3]
            e = want[x * 3:x * 3 + 3]
            if any(abs(g[k] - e[k]) > tol for k in range(3)):
                bad += 1
                rows[y] = rows.get(y, 0) + 1
                cols[x] = cols.get(x, 0) + 1
                if first is None:
                    first = (x, y, tuple(g), tuple(e))
    share = 1 - bad / max(total, 1)
    where = ""
    if first:
        top = lambda d: ", ".join(f"{k} ({v})" for k, v in sorted(d.items(), key=lambda kv: -kv[1])[:3])
        where = (f"; first at {first[0]},{first[1]} of the desktop: {first[2]}, not {first[3]}; most in"
                 f" rows {top(rows)}, columns {top(cols)}")
    print(f"{share:.4f} of {total} pixels as the {dw}x{dh} desktop has them (within {tol}){where}")
    sys.exit(0 if bad == 0 else 1)


def counter(w, h, px, args):
    if len(args) < 2:
        die("counter BX BY")
    bx, by = int(args[0]), int(args[1])
    n = 0
    for i in range(16):
        x = bx + BOX[0] + i * CELL + CELL // 2
        y = by + BOX[1] + CELL // 2
        if not (0 <= x < w and 0 <= y < h):
            die(f"the counter's cell {i} at {x},{y} is outside the {w}x{h} picture")
        p = px[(y * w + x) * 3:(y * w + x) * 3 + 3]
        if all(c > 215 for c in p):
            n = n * 2 + 1
        elif all(c < 40 for c in p):
            n = n * 2
        else:
            print("none")
            sys.exit(1)
    print(n)


def main():
    if len(sys.argv) < 3:
        die("usage: classic.py FILE check|counter ...")
    # A status of its own (Python's for an exception is 1, "compared, and not the same").
    try:
        w, h, px = load(sys.argv[1])
    except (OSError, ValueError) as e:
        die(f"{sys.argv[1]}: {e}")
    {"check": check, "counter": counter}.get(sys.argv[2], lambda *a: die(f"no command {sys.argv[2]}"))(
        w, h, px, sys.argv[3:])


main()
