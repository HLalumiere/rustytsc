#!/usr/bin/env python3
"""A VNC server whose desktop is its own, for scripts/vnc-smoke.sh.

  rfb-fixed.py PORT

A 1440x500 desktop of two screens side by side, 800x500 at 0,0 and 640x400 at 800,0. It
tells of them (ExtendedDesktopSize) and lets nobody change them: a size or a layout asked
for is answered "prohibited", as a server showing a real desktop with two monitors does
when it may not change them (TigerVNC's x0vncserver with AcceptSetDesktopSize=0). Xvnc
can't stand in for that: it starts with one screen, and the one way to give it two is
the request it would then have to refuse.

The picture never changes: the first screen is blue with a red rectangle (300x200 at
200,150), the second grey with a green one (300x200 at 100,100 of the screen, 900,100
of the desktop), and what lies under the second screen is black.

"VNC authentication" is asked for and any answer is taken. Listens on 127.0.0.1, serves
one client at a time, and prints a line for each thing a check may want to see:

  client: signed in
  asked for WxH in N screen(s): refused
  button MASK at X,Y        (each time the buttons held change)
  key down|up KEYSYM
  client: gone
"""
import socket
import struct
import sys

W, H = 1440, 500
SCREENS = [(1, 0, 0, 800, 500), (2, 800, 0, 640, 400)]
BLUE, RED, GREY, GREEN, BLACK = (32, 80, 128), (160, 48, 32), (96, 96, 96), (32, 160, 64), (0, 0, 0)
EXTENDED_DESKTOP_SIZE = -308


def say(*words):
    print(*words, flush=True)


class Gone(Exception):
    pass


def read(conn, n):
    data = b""
    while len(data) < n:
        part = conn.recv(n - len(data))
        if not part:
            raise Gone()
        data += part
    return data


def colour_at(x, y):
    if x < 800:
        return RED if 200 <= x < 500 and 150 <= y < 350 else BLUE
    if y >= 400:
        return BLACK
    return GREEN if 900 <= x < 1200 and 100 <= y < 300 else GREY


def picture(fmt):
    """The whole desktop's pixels in the client's format (32 bits a pixel)."""
    big, shifts = fmt
    def pixel(rgb):
        value = sum(c << s for c, s in zip(rgb, shifts))
        return struct.pack(">I" if big else "<I", value)
    def row(y):
        # Runs of one colour: the edges are where the rectangles' are.
        edges = [0, 200, 500, 800, 900, 1200, W]
        return b"".join(pixel(colour_at(a, y)) * (b - a) for a, b in zip(edges, edges[1:]))
    rows = {}
    out = []
    for y in range(H):
        key = tuple(colour_at(x, y) for x in (0, 200, 800, 900))
        if key not in rows:
            rows[key] = row(y)
        out.append(rows[key])
    return b"".join(out)


def screens_rect(cause, status):
    body = struct.pack(">B3x", len(SCREENS)) + b"".join(struct.pack(">IHHHHI", i, x, y, w, h, 0) for i, x, y, w, h in SCREENS)
    return struct.pack(">HHHHi", cause, status, W, H, EXTENDED_DESKTOP_SIZE) + body


def serve(conn):
    conn.sendall(b"RFB 003.008\n")
    read(conn, 12)
    conn.sendall(b"\x01\x02")  # one security type: VNC authentication
    read(conn, 1)
    conn.sendall(bytes(range(16)))
    read(conn, 16)
    conn.sendall(struct.pack(">I", 0))  # whatever it answered
    read(conn, 1)  # shared or not
    name = b"two screens of its own"
    conn.sendall(struct.pack(">HHBBBBHHHBBB3xI", W, H, 32, 24, 0, 1, 255, 255, 255, 16, 8, 0, len(name)) + name)
    say("client: signed in")

    fmt = (False, (16, 8, 0))
    told = False       # of the screens, once the client says it understands
    understands = False
    waiting = False    # an update asked for and not yet sent
    due = []           # rectangles to send with the next update
    buttons = 0
    while True:
        kind = read(conn, 1)[0]
        if kind == 0:  # SetPixelFormat
            bpp, _depth, big, true_colour, _rm, _gm, _bm, rs, gs, bs = struct.unpack(">3xBBBBHHHBBB3x", read(conn, 19))
            if bpp != 32 or not true_colour:
                say("a pixel format this server doesn't do: %d bits" % bpp)
                return
            fmt = (bool(big), (rs, gs, bs))
        elif kind == 2:  # SetEncodings
            (count,) = struct.unpack(">xH", read(conn, 3))
            understands = EXTENDED_DESKTOP_SIZE in struct.unpack(">%di" % count, read(conn, 4 * count))
        elif kind == 3:  # FramebufferUpdateRequest
            (incremental,) = struct.unpack(">B8x", read(conn, 9))
            waiting = True
            if understands and not told:
                told = True
                due.append(screens_rect(0, 0))
            if not incremental:
                due.append(struct.pack(">HHHHi", 0, 0, W, H, 0) + picture(fmt))
        elif kind == 4:  # KeyEvent
            down, keysym = struct.unpack(">B2xI", read(conn, 7))
            say("key", "down" if down else "up", hex(keysym))
        elif kind == 5:  # PointerEvent
            mask, x, y = struct.unpack(">BHH", read(conn, 5))
            if mask != buttons:
                buttons = mask
                say("button %d at %d,%d" % (mask, x, y))
        elif kind == 6:  # ClientCutText
            (length,) = struct.unpack(">3xi", read(conn, 7))
            read(conn, abs(length))
        elif kind == 251:  # SetDesktopSize
            width, height, count = struct.unpack(">xHHBx", read(conn, 7))
            read(conn, 16 * count)
            say("asked for %dx%d in %d screen(s): refused" % (width, height, count))
            due.append(screens_rect(1, 1))  # asked by this client; prohibited
        else:
            say("a message this server doesn't know: %d" % kind)
            return
        if waiting and due:
            conn.sendall(struct.pack(">BxH", 0, len(due)) + b"".join(due))
            waiting, due = False, []


def main():
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", int(sys.argv[1])))
    listener.listen(1)
    say("listening")
    while True:
        conn, _ = listener.accept()
        try:
            serve(conn)
        except (Gone, ConnectionError):
            pass
        finally:
            conn.close()
        say("client: gone")


if __name__ == "__main__":
    main()
