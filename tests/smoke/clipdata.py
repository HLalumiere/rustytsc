#!/usr/bin/env python3
"""What scripts/clip-smoke.sh copies and expects: the same content rt-server's clipboard
(tests/testserver/rt-clip.c) knows, made or checked here. Plain python3.

  clipdata.py big FILE               the "big" text as a local paste has it (UTF-8, LF)
  clipdata.py content INDEX SIZE FILE  the bytes of rt-server's file INDEX (or a local
                                     file made the same way), SIZE of them
  clipdata.py png FILE               the 3x2 picture as a PNG (RGB, 8 bits, its zlib data
                                     stored: byte for byte rt-server's "png")
  clipdata.py pixels FILE            a PNG's size and pixels, top row first, as rt-server
                                     logs a DIB's: "3x2 rows=ff0000,00ff00,.../..." (with
                                     an "alpha=" part when a pixel isn't opaque)
  clipdata.py unicode-sha FILE       the sha256 of FILE's text as CF_UNICODETEXT (CR LF,
                                     UTF-16LE, a NUL at the end), and its length:
                                     "SHA LENGTH"
  clipdata.py uris [--stat] FILE     a text/uri-list: one line a file, "PATH<TAB>SIZE<TAB>SHA"
                                     (--stat: "PATH<TAB>SIZE", the files not read);
                                     before them, "note: ..." lines for what isn't a clean
                                     list: "note: a NUL in the list", "note: not encoded
                                     (WHAT): 'LINE'", WHAT naming each kind found (space,
                                     tab, control, non-ASCII, other: a character outside
                                     RFC 3986's)
  clipdata.py peak DIR STOP          until the file STOP exists, the most bytes seen in
                                     the files under DIR (looked at every 10 ms), printed
                                     at the end

Status 0, 1 when a file it reads isn't what it should be (said on stderr), 2 on bad
arguments.
"""

import hashlib
import os
import struct
import sys
import urllib.parse
import zlib

# The 3x2 picture: top row red, green, blue; bottom row yellow, magenta, cyan.
PICTURE = [[(0xFF, 0, 0), (0, 0xFF, 0), (0, 0, 0xFF)], [(0xFF, 0xFF, 0), (0xFF, 0, 0xFF), (0, 0xFF, 0xFF)]]
BIG_LINES = 15420


def die(msg, status=1):
    print(f"clipdata.py: {msg}", file=sys.stderr)
    sys.exit(status)


def big():
    return "".join(f"line {i:06d}: the quick brown fox jumps over the lazy dog 0123456789\n" for i in range(BIG_LINES)).encode()


def content(index, size):
    return bytes(((i * 31 + index * 17 + (i >> 8)) & 0xFF) for i in range(size))


def png(rows):
    h, w = len(rows), len(rows[0])
    raw = b"".join(b"\0" + bytes(c for px in row for c in px) for row in rows)

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 0)) + chunk(b"IEND", b"")


def unpng(data):
    """(width, height, rows of (r, g, b, a)) of an 8-bit, non-interlaced RGB or RGBA PNG."""
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        die("not a PNG")
    at, idat, head = 8, b"", None
    while at + 8 <= len(data):
        n, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + n]
        if kind == b"IHDR":
            head = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat += body
        at += 12 + n
    if not head:
        die("no IHDR")
    w, h, depth, colour, _, _, interlace = head
    if depth != 8 or colour not in (2, 6) or interlace:
        die(f"a PNG this can't read (depth {depth}, colour type {colour}, interlace {interlace})")
    bpp = 3 if colour == 2 else 4
    raw = zlib.decompress(idat)
    stride = w * bpp
    rows, prev, at = [], bytearray(stride), 0
    for _ in range(h):
        f, line = raw[at], bytearray(raw[at + 1:at + 1 + stride])
        at += 1 + stride
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + a) & 0xFF
            elif f == 2:
                line[i] = (line[i] + b) & 0xFF
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 0xFF
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 0xFF
        rows.append([tuple(line[x * bpp:x * bpp + 3]) + ((line[x * bpp + 3],) if bpp == 4 else (0xFF,)) for x in range(w)])
        prev = line
    return w, h, rows


# What a URI may hold as it is (RFC 3986: unreserved, reserved, and % for escapes).
URI_CHARS = set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~:/?#[]@!$&'()*+,;=%")


def unencoded(line):
    """The kinds of character in `line` a URI must encode, in a fixed order."""
    kinds = set()
    for ch in line:
        if ch in URI_CHARS:
            continue
        kinds.add("space" if ch == " " else "tab" if ch == "\t" else "control" if ord(ch) < 0x20 or ord(ch) == 0x7F else "non-ASCII" if ord(ch) > 0x7F else "other")
    return [k for k in ("space", "tab", "control", "non-ASCII", "other") if k in kinds]


def peak(top, stop):
    import time
    most = 0
    while True:
        done = os.path.exists(stop)
        total = 0
        for d, _, names in os.walk(top):
            for n in names:
                try:
                    total += os.lstat(os.path.join(d, n)).st_size
                except OSError:
                    pass
        most = max(most, total)
        if done:
            break
        time.sleep(0.01)
    print(most)


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    cmd = a[0]
    if cmd == "big" and len(a) == 2:
        open(a[1], "wb").write(big())
    elif cmd == "content" and len(a) == 4:
        open(a[3], "wb").write(content(int(a[1]), int(a[2])))
    elif cmd == "png" and len(a) == 2:
        open(a[1], "wb").write(png(PICTURE))
    elif cmd == "pixels" and len(a) == 2:
        w, h, rows = unpng(open(a[1], "rb").read())
        out = f"{w}x{h} rows=" + "/".join(",".join("%02x%02x%02x" % px[:3] for px in row) for row in rows)
        alpha = {px[3] for row in rows for px in row}
        print(out + ("" if alpha == {0xFF} else " alpha=" + ",".join("%02x" % v for v in sorted(alpha))))
    elif cmd == "peak" and len(a) == 3:
        peak(a[1], a[2])
    elif cmd == "unicode-sha" and len(a) == 2:
        text = open(a[1], "rb").read().decode()
        data = text.replace("\r\n", "\n").replace("\n", "\r\n").encode("utf-16-le") + b"\0\0"
        print(hashlib.sha256(data).hexdigest(), len(data))
    elif cmd == "uris" and (len(a) == 2 or (len(a) == 3 and a[1] == "--stat")):
        stat_only = a[1] == "--stat"
        raw = open(a[-1], "rb").read()
        if b"\0" in raw:
            print("note: a NUL in the list")
        for line in raw.replace(b"\0", b"").split(b"\n"):
            line = line.rstrip(b"\r").decode()
            if not line or line.startswith("#"):
                continue
            if not line.startswith("file://"):
                die(f"not a file URI: {line!r}")
            bad = unencoded(line)
            if bad:
                print(f"note: not encoded ({', '.join(bad)}): {line!r}")
            path = urllib.parse.unquote(line[7:])
            try:
                if stat_only:
                    print(f"{path}\t{os.stat(path).st_size}")
                    continue
                data = open(path, "rb").read()
            except OSError as e:
                die(f"{path}: {e.strerror}")
            print(f"{path}\t{os.path.getsize(path)}\t{hashlib.sha256(data).hexdigest()}")
    else:
        print(__doc__)
        sys.exit(2)


main()
