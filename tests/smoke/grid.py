"""rt-server's grid (tests/testserver/rt-display.c, --display-grid) in a picture of the
output (grim -t ppm), for scripts/display-smoke.sh. Plain python3, no PIL.

The desktop of W x H pixels: 0xA0 grey, a 1-pixel green frame (0, 255, 0) at its edges,
and 1-pixel white lines at every multiple of 100 from its top left corner.

  grid.py FILE check BX BY BW BH W H [DX DY [CORNER]]
      the picture's box (BX, BY) BW x BH shows that desktop 1:1, from its point (DX, DY)
      (0, 0): every pixel within 12 of what the desktop has there, not one off. CORNER:
      the bottom left and bottom right CORNER x CORNER squares of the box are left out
      (a window's rounded corners drawn over its content). Prints the share that
      matches, and where those that don't are
  grid.py FILE same AX AY OTHER BX BY W H [TOL [MINFRAC]]
      the W x H box at (AX, AY) of the picture is the one at (BX, BY) of the picture
      OTHER, pixel for pixel (within TOL, 12 unless given; with MINFRAC, that share of
      them at least: for a lossy codec). Prints the count that match, and where the
      first that doesn't is
  grid.py FILE enlarged AX AY AW AH OTHER BX BY BW BH [TOL]
      the AW x AH box at (AX, AY) of the picture is the BW x BH box at (BX, BY) of the
      picture OTHER, enlarged: each of its pixels the mean, by area, of OTHER's pixels
      under it (within TOL, 4 unless given: a GPU blends in 256ths). Exact copies at
      twice the size; a picture enlarged by plain bilinear filtering isn't that
  grid.py FILE find X0 Y0 X1 Y1
      prints the box of the green frame's pixels in that part of the picture (X1, Y1
      left out) as "BX BY BW BH", or "none"

The checks exit 0 when they hold, 1 when they don't, 2 on a bad picture or arguments.
"""

import sys

GREY = (160, 160, 160)
WHITE = (255, 255, 255)
GREEN = (0, 255, 0)
TOL = 12


def die(message):
    print(f"grid.py: {message}", file=sys.stderr)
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
    if x == 0 or y == 0 or x == dw - 1 or y == dh - 1:
        return GREEN
    if x % 100 == 0 or y % 100 == 0:
        return WHITE
    return GREY


def check(w, h, px, args):
    bx, by, bw, bh, dw, dh = (int(a) for a in args[:6])
    dx, dy = (int(a) for a in args[6:8]) if len(args) >= 8 else (0, 0)
    corner = int(args[8]) if len(args) >= 9 else 0
    if bw <= 0 or bh <= 0 or bx < 0 or by < 0 or bx + bw > w or by + bh > h:
        die(f"box {bx},{by} {bw}x{bh} outside the {w}x{h} picture")
    if dx < 0 or dy < 0 or dx + bw > dw or dy + bh > dh:
        print(f"the box ({bw}x{bh} from {dx},{dy}) is larger than the {dw}x{dh} desktop")
        sys.exit(1)
    bad = 0
    first = None
    rows = {}
    cols = {}
    for j in range(bh):
        y = dy + j
        # A row as it should be, compared whole first (the grey is exact when nothing is
        # lost): pixel by pixel only where it differs.
        want = b"".join(bytes(expected(dx + i, y, dw, dh)) for i in range(bw))
        start = ((by + j) * w + bx) * 3
        got = px[start:start + bw * 3]
        if got == want:
            continue
        for i in range(bw):
            g = got[i * 3:i * 3 + 3]
            e = want[i * 3:i * 3 + 3]
            if any(abs(g[k] - e[k]) > TOL for k in range(3)):
                if j >= bh - corner and (i < corner or i >= bw - corner):
                    continue
                bad += 1
                rows[by + j] = rows.get(by + j, 0) + 1
                cols[bx + i] = cols.get(bx + i, 0) + 1
                if first is None:
                    first = (bx + i, by + j, tuple(g), tuple(e))
    total = bw * bh
    share = 1 - bad / total
    where = ""
    if first:
        top = lambda d: ", ".join(f"{k} ({v})" for k, v in sorted(d.items(), key=lambda kv: -kv[1])[:3])
        where = (f"; first at {first[0]},{first[1]}: {first[2]}, not {first[3]}; most in rows {top(rows)}"
                 f", columns {top(cols)}")
    print(f"{share:.4f} of {total} pixels as the {dw}x{dh} desktop has them from {dx},{dy}{where}")
    sys.exit(0 if bad == 0 else 1)


def same(w, h, px, args):
    ax, ay = int(args[0]), int(args[1])
    tol = int(args[7]) if len(args) >= 8 else TOL
    minfrac = float(args[8]) if len(args) >= 9 else 1.0
    w2, h2, px2 = load(args[2])
    bx, by, bw, bh = (int(a) for a in args[3:7])
    if bw <= 0 or bh <= 0 or min(ax, ay, bx, by) < 0 or ax + bw > w or ay + bh > h \
            or bx + bw > w2 or by + bh > h2:
        die(f"box {bw}x{bh} at {ax},{ay} / {bx},{by} outside the pictures")
    bad = 0
    first = None
    for j in range(bh):
        a = px[((ay + j) * w + ax) * 3:((ay + j) * w + ax + bw) * 3]
        b = px2[((by + j) * w2 + bx) * 3:((by + j) * w2 + bx + bw) * 3]
        if a == b:
            continue
        for i in range(bw):
            g, e = a[i * 3:i * 3 + 3], b[i * 3:i * 3 + 3]
            if any(abs(g[k] - e[k]) > tol for k in range(3)):
                bad += 1
                if first is None:
                    first = (i, j, tuple(g), tuple(e))
    where = f"; first at +{first[0]},+{first[1]}: {first[2]}, not {first[3]}" if first else ""
    within = f" (within {tol})" if tol != TOL else ""
    print(f"{bw * bh - bad} of {bw * bh} pixels the same{within}{where}")
    sys.exit(0 if bad == 0 or (minfrac < 1.0 and bw * bh - bad >= minfrac * bw * bh) else 1)


def enlarged(w, h, px, args):
    ax, ay, aw, ah = (int(a) for a in args[:4])
    w2, h2, px2 = load(args[4])
    bx, by, bw, bh = (int(a) for a in args[5:9])
    tol = int(args[9]) if len(args) >= 10 else 4
    if min(ax, ay, bx, by) < 0 or ax + aw > w or ay + ah > h or bx + bw > w2 or by + bh > h2 or aw < bw or ah < bh or min(bw, bh) <= 0:
        die(f"boxes {aw}x{ah} at {ax},{ay} / {bw}x{bh} at {bx},{by}: outside the pictures, or not enlarged")

    def spans(out, src):
        # For each pixel drawn: the source pixel it starts in, and the share of it that
        # lies in the next one.
        result = []
        for i in range(out):
            start, end = i * src / out, (i + 1) * src / out
            first = int(start)
            edge = first + 1
            result.append((first, max(end - edge, 0.0) / (end - start) if edge < src else 0.0))
        return result

    columns, rows = spans(aw, bw), spans(ah, bh)
    bad = 0
    first = None
    for j in range(ah):
        r0, down = rows[j]
        top = px2[((by + r0) * w2 + bx) * 3:((by + r0) * w2 + bx + bw) * 3]
        below = px2[((by + r0 + 1) * w2 + bx) * 3:((by + r0 + 1) * w2 + bx + bw) * 3] if down > 0 else top
        got = px[((ay + j) * w + ax) * 3:((ay + j) * w + ax + aw) * 3]
        for i in range(aw):
            c0, along = columns[i]
            c1 = c0 + 1 if along > 0 else c0
            for k in range(3):
                a = top[c0 * 3 + k] * (1 - along) + top[c1 * 3 + k] * along
                b = below[c0 * 3 + k] * (1 - along) + below[c1 * 3 + k] * along
                want = a * (1 - down) + b * down
                if abs(got[i * 3 + k] - want) > tol + 0.5:
                    bad += 1
                    if first is None:
                        first = (i, j, tuple(got[i * 3:i * 3 + 3]), k, round(want))
                    break
    where = f"; first at +{first[0]},+{first[1]}: {first[2]}, where channel {first[3]} should be {first[4]}" if first else ""
    print(f"{aw * ah - bad} of {aw * ah} pixels the mean of the {bw}x{bh} picture's under them (within {tol}){where}")
    sys.exit(0 if bad == 0 else 1)


def find(w, h, px, args):
    x0, y0, x1, y1 = (int(a) for a in args[:4])
    x0, y0, x1, y1 = max(x0, 0), max(y0, 0), min(x1, w), min(y1, h)
    xs, ys = [], []
    for y in range(y0, y1):
        row = px[(y * w + x0) * 3:(y * w + x1) * 3]
        for i in range(0, len(row), 3):
            if row[i] < 40 and row[i + 1] > 215 and row[i + 2] < 40:
                xs.append(x0 + i // 3)
                ys.append(y)
    if not xs:
        print("none")
        return
    print(min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1)


def main():
    if len(sys.argv) < 3:
        print(__doc__)
        sys.exit(2)
    w, h, px = load(sys.argv[1])
    cmd, args = sys.argv[2], sys.argv[3:]
    if cmd == "check" and len(args) in (6, 8, 9):
        check(w, h, px, args)
    elif cmd == "same" and len(args) in (7, 8, 9):
        same(w, h, px, args)
    elif cmd == "enlarged" and len(args) in (9, 10):
        enlarged(w, h, px, args)
    elif cmd == "find" and len(args) == 4:
        find(w, h, px, args)
    else:
        die(f"bad arguments: {sys.argv[2:]}")


try:
    main()
except (OSError, ValueError, IndexError) as e:
    die(e)
