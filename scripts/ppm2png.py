#!/usr/bin/env python3
"""Convert a binary PPM (P6) to PNG with only the standard library.
Usage: python3 scripts/ppm2png.py in.ppm out.png [max_width] [--crop X,Y,W,H]"""
import struct
import sys
import zlib


def read_ppm(path):
    """Return (width, height, rgb_bytes) of a binary P6 PPM with maxval 255.
    Comments in the header aren't supported; other formats fail the assert. A file cut
    short (its writer was stopped) is a ValueError."""
    data = open(path, "rb").read()
    fields, pos = [], 0
    while len(fields) < 4:
        while data[pos:pos + 1].isspace():
            pos += 1
        start = pos
        while pos < len(data) and not data[pos:pos + 1].isspace():
            pos += 1
        if pos == len(data):
            raise ValueError(f"{path}: cut short in its header")
        fields.append(data[start:pos])
    assert fields[0] == b"P6", "not a P6 PPM"
    w, h = int(fields[1]), int(fields[2])
    pixels = data[pos + 1:pos + 1 + w * h * 3]
    if len(pixels) < w * h * 3:
        raise ValueError(f"{path}: cut short, {len(pixels)} of {w * h * 3} bytes of pixels")
    return w, h, pixels


def downscale(w, h, px, max_w):
    """Shrink by an integer factor (nearest pixel) until width <= max_w; unchanged if it fits."""
    if w <= max_w:
        return w, h, px
    f = -(-w // max_w)
    nw, nh = w // f, h // f
    out = bytearray()
    for y in range(nh):
        row = (y * f) * w * 3
        for x in range(nw):
            i = row + x * f * 3
            out += px[i:i + 3]
    return nw, nh, bytes(out)


def write_png(path, w, h, px):
    """Write w*h RGB bytes as an 8-bit truecolour PNG (no filtering, zlib level 6)."""
    raw = b"".join(b"\x00" + px[y * w * 3:(y + 1) * w * 3] for y in range(h))

    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")
    open(path, "wb").write(png)


def crop(w, px, x, y, cw, ch):
    """Cut a cw*ch rectangle at (x, y) from an image w pixels wide. The box must fit."""
    return b"".join(px[((y + r) * w + x) * 3:((y + r) * w + x + cw) * 3] for r in range(ch))


if __name__ == "__main__":
    args = sys.argv[1:]
    box = None
    if "--crop" in args:
        i = args.index("--crop")
        box = [int(v) for v in args[i + 1].split(",")]
        del args[i:i + 2]
    w, h, px = read_ppm(args[0])
    if box:
        x, y, cw, ch = box
        px, w, h = crop(w, px, x, y, cw, ch), cw, ch
    if len(args) > 2:
        w, h, px = downscale(w, h, px, int(args[2]))
    write_png(args[1], w, h, px)
    print(f"{args[1]}: {w}x{h}")
