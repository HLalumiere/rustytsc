#!/usr/bin/env python3
"""Stands in for a domain controller behind an SSH tunnel: fake-kdc.py KDC-PORT DNS-PORT.
Its Kerberos server answers every request that it knows nobody of that name, and its DNS
server (over TCP) that the one is dc1.corp.smoke.invalid, port 750. On 127.0.0.1 alone; what
was asked goes to its output."""
import socket, struct, sys, threading

def tlv(tag, *parts):
    body = b"".join(parts)
    n = len(body)
    return bytes([tag]) + (bytes([n]) if n < 128 else b"\x82" + struct.pack(">H", n)) + body

def error(realm):
    text = lambda s: tlv(0x1b, s)
    krbtgt = tlv(0x30, tlv(0xa0, tlv(2, b"\x02")), tlv(0xa1, tlv(0x30, text(b"krbtgt"), text(realm))))
    # KRB-ERROR: version 5, type 30, a time, KDC_ERR_C_PRINCIPAL_UNKNOWN (6), realm, server.
    return tlv(0x7e, tlv(0x30, tlv(0xa0, tlv(2, b"\x05")), tlv(0xa1, tlv(2, b"\x1e")), tlv(0xa4, tlv(0x18, b"20261231000000Z")),
        tlv(0xa5, tlv(2, b"\x00")), tlv(0xa6, tlv(2, b"\x06")), tlv(0xa9, text(realm)), tlv(0xaa, krbtgt)))

def whole(c, n):
    out = b""
    while len(out) < n:
        more = c.recv(n - len(out))
        if not more: raise EOFError
        out += more
    return out

def kdc(c):
    asked = whole(c, struct.unpack(">I", whole(c, 4))[0])
    realm = next((r for r in (b"CORP.SMOKE.INVALID", b"SMOKE.INVALID") if r in asked), b"?")
    print("kdc: asked for", realm.decode(), "about", "rustytsc-test" if b"rustytsc-test" in asked else "another", flush=True)
    answer = error(realm)
    c.sendall(struct.pack(">I", len(answer)) + answer)

def dns(c):
    q = whole(c, struct.unpack(">H", whole(c, 2))[0])
    at, labels = 12, []
    while q[at]: labels.append(q[at + 1:at + 1 + q[at]].decode()); at += 1 + q[at]
    print("dns: asked for", ".".join(labels), "type", struct.unpack(">H", q[at + 1:at + 3])[0], flush=True)
    target = b"".join(bytes([len(l)]) + l for l in (b"dc1", b"corp", b"smoke", b"invalid")) + b"\0"
    data = struct.pack(">HHH", 0, 100, 750) + target
    a = q[:2] + b"\x81\x80\0\1\0\1\0\0\0\0" + q[12:] + b"\xc0\x0c\0\x21\0\1\0\0\0\x3c" + struct.pack(">H", len(data)) + data
    c.sendall(struct.pack(">H", len(a)) + a)

def serve(port, one):
    l = socket.create_server(("127.0.0.1", port))
    while True:
        c, _ = l.accept()
        with c:
            try: one(c)
            except (EOFError, OSError, struct.error): pass

for port, one in ((int(sys.argv[1]), kdc), (int(sys.argv[2]), dns)):
    threading.Thread(target=serve, args=(port, one), daemon=True).start()
print("listening", flush=True)
threading.Event().wait()
