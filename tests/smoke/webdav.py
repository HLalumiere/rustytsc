#!/usr/bin/env python3
"""The machine's side of SPICE's shared folders, as spice-webdavd has it, at a socket that
the machine's serial port leads to (tests/smoke/ses-agent.S). Its channel carries several
HTTP connections: a number (8 bytes), a length (2, both little-endian) and that much of it.

  webdav.py SOCKET list PATH        the names in a folder, one a line
  webdav.py SOCKET get PATH         a file
  webdav.py SOCKET put PATH TEXT    writes one; prints the answer's status
"""
import re, socket, struct, sys, urllib.parse

where, what, path = sys.argv[1:4]
s = socket.socket(socket.AF_UNIX)
s.settimeout(8)
s.connect(where)
NUMBER = 7


def get(n):
    d = b""
    while len(d) < n:
        d += s.recv(n - len(d)) or sys.exit("closed")
    return d


def request(method, body=b"", **headers):
    head = f"{method} {urllib.parse.quote(path)} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {len(body)}\r\n"
    data = (head + "".join(f"{k}: {v}\r\n" for k, v in headers.items()) + "\r\n").encode() + body
    s.sendall(struct.pack("<qH", NUMBER, len(data)) + data)
    answer = b""
    while True:
        number, size = struct.unpack("<qH", get(10))
        part = get(size)
        if number == NUMBER:
            answer += part
        head, end, rest = answer.partition(b"\r\n\r\n")
        length = re.search(rb"(?i)content-length: *(\d+)", head)
        done = end and (len(rest) >= int(length[1]) if length else b"0\r\n\r\n" in rest or b"100 Continue" not in head and not re.search(rb"(?i)chunked", head))
        if done or (number == NUMBER and size == 0):
            return int(head.split()[1]), whole(rest) if re.search(rb"(?i)chunked", head) else rest


def whole(chunks):
    """What came in chunks, as newer libraries send a file."""
    body = b""
    while chunks:
        size, _, chunks = chunks.partition(b"\r\n")
        n = int(size.split(b";")[0], 16)
        if n == 0:
            break
        body, chunks = body + chunks[:n], chunks[n + 2:]
    return body


if what == "list":
    status, body = request("PROPFIND", Depth=1)
    names = [urllib.parse.urlparse(urllib.parse.unquote(h.decode())).path.rstrip("/") for h in re.findall(rb"href>([^<]*)<", body)]
    # (.spice-clipboard is the library's own, for files on the clipboard.)
    base = path.rstrip("/")
    names = [n for n in names if n != "/.spice-clipboard"]
    print("\n".join(sorted(n.rsplit("/", 1)[-1] for n in names if n != base)) if status == 207 else status)
elif what == "get":
    status, body = request("GET")
    sys.stdout.write(body.decode() if status == 200 else str(status))
else:
    print(request("PUT", sys.argv[4].encode())[0])
