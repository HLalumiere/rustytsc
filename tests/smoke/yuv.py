#!/usr/bin/env python3
"""A 4:2:0 picture's planes as the colours they mean, by the standards' own figures: the
reference a session's picture of H.264 is held against (scripts/vnc-smoke.sh).

  yuv.py RAW WIDTH HEIGHT 601|709 video|full OUT.ppm

RAW holds frames of WIDTH x HEIGHT as a decoder gives them (brightness, then the two
colour planes at half the size each way, rounded up); the last one is taken.
601 and 709 are ITU-R BT.601's and BT.709's weights; "video" is brightness from 16 to
235 and colour from 16 to 240, "full" every value from 0 to 255.

A colour sample stands on the left pixel of its two across, and between its two rows
(H.264's own placing, where a stream says nothing else). The pixels between samples
get their colours by distance; past the last sample, that sample's.
"""
import sys


def main():
    raw, width, height, standard, values, out = sys.argv[1:7]
    w, h = int(width), int(height)
    cw, ch = (w + 1) // 2, (h + 1) // 2
    size = w * h + 2 * cw * ch
    data = open(raw, "rb").read()
    if len(data) < size or len(data) % size:
        sys.exit(f"{raw}: {len(data)} bytes are no frames of {w}x{h}")
    frame = data[-size:]
    luma, u, v = frame[: w * h], frame[w * h : w * h + cw * ch], frame[w * h + cw * ch :]
    kr, kb = {"601": (0.299, 0.114), "709": (0.2126, 0.0722)}[standard]
    kg = 1 - kr - kb
    full = {"video": False, "full": True}[values]
    black, y_steps, c_steps = (0, 255, 255) if full else (16, 219, 224)

    def place(at, count, shift):
        # The sample at or before, the one after, and how far towards it.
        p = min(max((at + 0.5) / 2 - 0.5 + shift, 0), count - 1)
        first = int(p)
        return first, min(first + 1, count - 1), p - first

    across = [place(x, cw, 0.25) for x in range(w)]
    pixels = bytearray()
    for row in range(h):
        top, bottom, down = place(row, ch, 0)
        for x in range(w):
            left, right, along = across[x]

            def sample(plane):
                a = plane[top * cw + left] * (1 - along) + plane[top * cw + right] * along
                b = plane[bottom * cw + left] * (1 - along) + plane[bottom * cw + right] * along
                return (a * (1 - down) + b * down - 128) / c_steps

            y = (luma[row * w + x] - black) / y_steps
            cb, cr = sample(u), sample(v)
            r = y + (2 - 2 * kr) * cr
            b = y + (2 - 2 * kb) * cb
            g = (y - kr * r - kb * b) / kg
            pixels += bytes(min(max(round(c * 255), 0), 255) for c in (r, g, b))
    with open(out, "wb") as f:
        f.write(b"P6\n%d %d\n255\n" % (w, h) + bytes(pixels))


if __name__ == "__main__":
    main()
