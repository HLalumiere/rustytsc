#!/usr/bin/env python3
"""A computer that can't reach its domain, in front of rt-server (run without --nla): it
answers a sign-in by NLA as Windows does then, with STATUS_NO_LOGON_SERVERS, whatever the
account. A connection that doesn't offer NLA is rt-server's, or refused with --insist.
With --locked the answer is STATUS_ACCOUNT_LOCKED_OUT.

  no-logon-servers.py [--insist] [--locked] PORT SERVER-PORT CERT KEY SECONDS
"""
import socket, ssl, struct, sys, threading, time

args = sys.argv[1:]
insist, locked = "--insist" in args, "--locked" in args
port, server, cert, key, seconds = [a for a in args if not a.startswith("--")]
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(cert, key)
TLS, NLA = 1, 2
# TSRequest: version 6, errorCode 0xC000005E, or 0xC0000234.
ANSWER = bytes.fromhex("300da003020106a40602" + ("04c0000234" if locked else "04c000005e"))


def exactly(s, n):
    data = b""
    while len(data) < n:
        part = s.recv(n - len(data))
        if not part:
            raise EOFError
        data += part
    return data


def confirm(kind, value):
    return bytes([3, 0, 0, 19, 14, 0xD0, 0, 0, 0, 0, 0]) + struct.pack("<BBHI", kind, 0, 8, value)


def pump(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    for s in (a, b):
        try:
            s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def serve(c):
    try:
        head = exactly(c, 4)
        request = head + exactly(c, struct.unpack(">H", head[2:])[0] - 4)
        kind, _, size, offered = struct.unpack("<BBHI", request[-8:])
        if (kind, size) != (1, 8):
            offered = 0
        if offered & NLA:
            c.sendall(confirm(2, NLA))
            t = context.wrap_socket(c, server_side=True)
            t.recv(65536)
            t.sendall(ANSWER)
            print("front: NLA answered: " + ("locked out" if locked else "no logon servers"), flush=True)
            t.recv(1)
            return t.close()
        if insist:
            print("front: refused: NLA required", flush=True)
            c.sendall(confirm(3, 5))
            c.recv(1)
            return c.close()
        print(f"front: passed on (offers {offered})", flush=True)
        s = socket.create_connection(("127.0.0.1", int(server)))
        s.sendall(request)
        threading.Thread(target=pump, args=(s, c), daemon=True).start()
        pump(c, s)
    except (OSError, EOFError) as e:
        print(f"front: a connection ended: {e}", flush=True)


listener = socket.create_server(("127.0.0.1", int(port)))
print("front: listening", flush=True)
threading.Timer(float(seconds), lambda: __import__("os")._exit(0)).start()
while True:
    threading.Thread(target=serve, args=(listener.accept()[0],), daemon=True).start()
