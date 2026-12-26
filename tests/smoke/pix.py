"""Pixel checks on a picture of the output (grim -t ppm), for the smoke scripts. Plain
python3, no PIL. Boxes are X0 Y0 X1 Y1 in the picture's pixels, X1 and Y1 left out.

  pix.py FILE near X0 Y0 X1 Y1 R G B TOL MINFRAC [--not X0 Y0 X1 Y1]...
      the share of pixels within TOL of (R, G, B) on every channel is MINFRAC or more
  pix.py FILE far X0 Y0 X1 Y1 R G B TOL MINCOUNT
      at least MINCOUNT pixels differ from (R, G, B) by more than TOL on some channel
  pix.py FILE icon X0 Y0 X1 Y1
      prints the count and box of the test server's icon pixels there (teal: B - R > 40),
      as "COUNT X0 Y0 X1 Y1" (X1, Y1 included), or "0" with none
  pix.py FILE black X0 Y0 X1 Y1 MAXFRAC
      the share of black pixels (every channel under 16) is MAXFRAC or less
  pix.py FILE at X Y
      prints the pixel there as "R G B"
  pix.py FILE vivid X0 Y0 X1 Y1 SPREAD MINFRAC
      the share of pixels with a colour (the channels SPREAD or more apart, so no grey) is
      MINFRAC or more: an accent colour, whichever the desktop's theme has
  pix.py FILE green X0 Y0 X1 Y1 SPREAD MINFRAC
      the share of pixels greener than red and than blue by SPREAD is MINFRAC or more
  pix.py FILE band X Y
      prints "Y0 Y1", the rows (Y1 included) above and below (X, Y) in its colour
  pix.py FILE find X0 Y0 X1 Y1 R G B TOL
      prints the box of the pixels there within TOL of (R, G, B), as "X0 Y0 X1 Y1" (X1,
      Y1 included), or nothing with none
  pix.py FILE differs X0 Y0 X1 Y1 OTHER TOL MINCOUNT
      at least MINCOUNT pixels of the box differ from the same ones of the picture OTHER
      (of the same size) by more than TOL on some channel

The checks exit 0 when they hold, 1 when they don't (printing what they found), 2 on a
bad picture or arguments.
"""

import sys


def die(message):
    """A picture or arguments it can't use: status 2 (1 is a check that doesn't hold)."""
    print(f"pix.py: {message}", file=sys.stderr)
    sys.exit(2)


def load(path):
    data = open(path, "rb").read()
    # P6, then width and height, then the maximum value, then the pixels; grim writes one
    # field a line, with no comments.
    magic, size, _, pixels = data.split(b"\n", 3)
    if magic != b"P6":
        die(f"{path}: not a binary PPM")
    w, h = map(int, size.split())
    return w, h, pixels


def boxes_from(args):
    """The --not boxes after the main arguments."""
    out = []
    while args:
        if args[0] != "--not" or len(args) < 5:
            die(f"unexpected arguments: {args}")
        out.append(tuple(int(a) for a in args[1:5]))
        args = args[5:]
    return out


def main():
    if len(sys.argv) < 3:
        print(__doc__)
        sys.exit(2)
    w, h, px = load(sys.argv[1])
    cmd, args = sys.argv[2], sys.argv[3:]

    def pixel(x, y):
        i = (y * w + x) * 3
        return px[i], px[i + 1], px[i + 2]

    def box(a):
        x0, y0, x1, y1 = (int(v) for v in a[:4])
        x0, y0 = max(x0, 0), max(y0, 0)
        x1, y1 = min(x1, w), min(y1, h)
        if x0 >= x1 or y0 >= y1:
            die(f"empty box {a[:4]} in a {w}x{h} picture")
        return x0, y0, x1, y1

    def inside(x, y, skip):
        return any(a <= x < c and b <= y < d for a, b, c, d in skip)

    if cmd == "at":
        print(*pixel(int(args[0]), int(args[1])))
        return
    if cmd == "band":
        x, y = int(args[0]), int(args[1])
        ref = pixel(x, y)

        def alike(j):
            return 0 <= j < h and all(abs(a - b) <= 2 for a, b in zip(pixel(x, j), ref))

        y0 = y1 = y
        while alike(y0 - 1):
            y0 -= 1
        while alike(y1 + 1):
            y1 += 1
        print(y0, y1)
        return
    x0, y0, x1, y1 = box(args)
    if cmd in ("vivid", "green"):
        spread = int(args[4])
        total = (x1 - x0) * (y1 - y0)
        found = 0
        for y in range(y0, y1):
            for x in range(x0, x1):
                r, g, b = pixel(x, y)
                found += max(r, g, b) - min(r, g, b) >= spread if cmd == "vivid" else g - max(r, b) >= spread
        print(f"{found / total:.3f} of {total} pixels {cmd} by {spread}")
        sys.exit(0 if found / total >= float(args[5]) else 1)
    if cmd in ("near", "far"):
        ref = tuple(int(v) for v in args[4:7])
        tol = int(args[7])
        skip = boxes_from(args[9:]) if cmd == "near" else []
        total = close = 0
        for y in range(y0, y1):
            for x in range(x0, x1):
                if skip and inside(x, y, skip):
                    continue
                total += 1
                p = pixel(x, y)
                close += all(abs(p[i] - ref[i]) <= tol for i in range(3))
        if cmd == "near":
            share = close / total if total else 0
            ok = share >= float(args[8])
            print(f"{share:.3f} of {total} pixels within {tol} of {ref}")
        else:
            ok = total - close >= int(args[8])
            print(f"{total - close} of {total} pixels differ from {ref} by more than {tol}")
        sys.exit(0 if ok else 1)
    if cmd == "differs":
        w2, h2, other = load(args[4])
        if (w2, h2) != (w, h):
            die(f"{args[4]} is {w2}x{h2}, not {w}x{h}")
        tol = int(args[5])
        count = 0
        for y in range(y0, y1):
            for x in range(x0, x1):
                i = (y * w + x) * 3
                count += any(abs(px[i + c] - other[i + c]) > tol for c in range(3))
        print(f"{count} of {(x1 - x0) * (y1 - y0)} pixels differ by more than {tol}")
        sys.exit(0 if count >= int(args[6]) else 1)
    if cmd == "find":
        ref, tol = [int(v) for v in args[4:7]], int(args[7])
        found = [(x, y) for y in range(y0, y1) for x in range(x0, x1) if all(abs(a - b) <= tol for a, b in zip(pixel(x, y), ref))]
        if found:
            xs, ys = [p[0] for p in found], [p[1] for p in found]
            print(min(xs), min(ys), max(xs), max(ys))
        return
    if cmd == "icon":
        found = [(x, y) for y in range(y0, y1) for x in range(x0, x1) if pixel(x, y)[2] - pixel(x, y)[0] > 40]
        if not found:
            print(0)
            return
        xs, ys = [p[0] for p in found], [p[1] for p in found]
        print(len(found), min(xs), min(ys), max(xs), max(ys))
        return
    if cmd == "black":
        total = (x1 - x0) * (y1 - y0)
        black = sum(max(pixel(x, y)) < 16 for y in range(y0, y1) for x in range(x0, x1))
        print(f"{black / total:.4f} of {total} pixels black")
        sys.exit(0 if black / total <= float(args[4]) else 1)
    die(f"unknown command {cmd}")


try:
    main()
except (OSError, ValueError, IndexError) as e:
    die(e)
