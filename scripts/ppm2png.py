#!/usr/bin/env python3
"""Convert a binary PPM (P6) to PNG with only the standard library.
Usage: python3 scripts/ppm2png.py in.ppm out.png [max_width]"""
import struct
import sys
import zlib


def read_ppm(path):
    data = open(path, "rb").read()
    fields, pos = [], 0
    while len(fields) < 4:
        while data[pos:pos + 1].isspace():
            pos += 1
        start = pos
        while not data[pos:pos + 1].isspace():
            pos += 1
        fields.append(data[start:pos])
    assert fields[0] == b"P6", "not a P6 PPM"
    w, h = int(fields[1]), int(fields[2])
    return w, h, data[pos + 1:pos + 1 + w * h * 3]


def downscale(w, h, px, max_w):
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
    raw = b"".join(b"\x00" + px[y * w * 3:(y + 1) * w * 3] for y in range(h))

    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")
    open(path, "wb").write(png)


if __name__ == "__main__":
    w, h, px = read_ppm(sys.argv[1])
    if len(sys.argv) > 3:
        w, h, px = downscale(w, h, px, int(sys.argv[3]))
    write_png(sys.argv[2], w, h, px)
    print(f"{sys.argv[2]}: {w}x{h}")
