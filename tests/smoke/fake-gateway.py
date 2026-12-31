#!/usr/bin/env python3
"""A stand-in for an RD Gateway, for scripts/gateway-smoke.sh: what FreeRDP's client needs
of one ([MS-TSGU] over a WebSocket: vendor/FreeRDP/libfreerdp/core/gateway/rdg.c) and no
more. It checks the password (NTLMv2, the one thing the client offers a gateway besides
Kerberos), then passes the connection through to the run's own test server.

    fake-gateway.py --port PORT --cert FILE --key FILE --accounts FILE --computer NAME --to PORT

It listens on 127.0.0.1 only, and connects to 127.0.0.1:TO only, for whoever asks for
NAME: any other computer is refused as a gateway's policy would. The name needs no
address (one ending in .invalid has none), so a session that reached NAME came through
here. FILE has an account a line, `user:password`, read again at each sign-in: a changed
line is a changed password.

While FILE.together is there, what the computer sends right after its TLS handshake (the
session tickets and its answer to the sign-in) comes to the client in one packet, behind a
keep-alive: a gateway may put them so, and they do come so by themselves now and then.

What it says, a line each, never a password (N counts the connections):
    gateway: listening on 127.0.0.1:PORT
    gateway: connection N: open
    gateway: connection N: sign-in as USER accepted
    gateway: connection N: sign-in as USER refused
    gateway: connection N: asked for NAME:PORT
    gateway: connection N: passed through
    gateway: connection N: computer refused
    gateway: connection N: SIZE bytes behind a keep-alive
    gateway: connection N: closed
and "gateway: connection N: trouble: WHY" for what it didn't expect.
"""
import argparse, asyncio, base64, hashlib, hmac, os, ssl, struct, sys

GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"  # RFC 6455
# [MS-TSGU] 2.2.5.3.3's packet types.
HANDSHAKE, HANDSHAKE_RESPONSE = 0x1, 0x2
TUNNEL_CREATE, TUNNEL_RESPONSE = 0x4, 0x5
TUNNEL_AUTH, TUNNEL_AUTH_RESPONSE = 0x6, 0x7
CHANNEL_CREATE, CHANNEL_RESPONSE = 0x8, 0x9
DATA, KEEPALIVE, CLOSE_CHANNEL, CLOSE_CHANNEL_RESPONSE = 0xA, 0xD, 0x10, 0x11
E_PROXY_TS_CONNECTFAILED = 0x000059DD
# What a packet or a frame may hold at most: this server's one client sends far less.
LIMIT = 1 << 20


class Trouble(Exception):
    pass


def md4(data):
    """RFC 1320: OpenSSL 3 has MD4 only in its legacy provider, and NTLM needs it."""
    rol = lambda x, n: ((x << n) | (x & 0xFFFFFFFF) >> (32 - n)) & 0xFFFFFFFF
    msg = data + b"\x80" + bytes((55 - len(data)) % 64) + struct.pack("<Q", len(data) * 8)
    state = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476]
    rounds = (
        (lambda x, y, z: (x & y) | (~x & z), 0, (3, 7, 11, 19), range(16)),
        (lambda x, y, z: (x & y) | (x & z) | (y & z), 0x5A827999, (3, 5, 9, 13), (0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15)),
        (lambda x, y, z: x ^ y ^ z, 0x6ED9EBA1, (3, 9, 11, 15), (0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15)),
    )
    for at in range(0, len(msg), 64):
        x = struct.unpack("<16I", msg[at:at + 64])
        a, b, c, d = state
        for f, add, shifts, order in rounds:
            for i, k in enumerate(order):
                a, b, c, d = d, rol((a + (f(b, c, d) & 0xFFFFFFFF) + x[k] + add) & 0xFFFFFFFF, shifts[i % 4]), b, c
        state = [(s + v) & 0xFFFFFFFF for s, v in zip(state, (a, b, c, d))]
    return struct.pack("<4I", *state)


def accounts(path):
    with open(path, encoding="utf-8") as f:
        return dict(line.rstrip("\n").split(":", 1) for line in f if ":" in line)


def shown(text):
    """What a client sent, fit for a line of the log."""
    return "".join(c if c.isprintable() else "?" for c in text)[:100]


# --- NTLM ([MS-NLMP]) ------------------------------------------------------------------

UNICODE, REQUEST_TARGET, SIGN, SEAL, NTLM = 0x1, 0x4, 0x10, 0x20, 0x200
ALWAYS_SIGN, TARGET_TYPE_SERVER, EXTENDED, TARGET_INFO = 0x8000, 0x20000, 0x80000, 0x800000
KEY_128, KEY_EXCHANGE, KEY_56 = 0x20000000, 0x40000000, 0x80000000


def ntlm_type(token):
    if token[:8] != b"NTLMSSP\0" or len(token) < 12:
        raise Trouble("the sign-in isn't NTLM on its own (token begins %s)" % token[:8].hex())
    return struct.unpack_from("<I", token, 8)[0]


def ntlm_challenge(negotiate, challenge):
    """CHALLENGE_MESSAGE, without a time in its target info (so no MIC is due back)."""
    flags = struct.unpack_from("<I", negotiate, 12)[0]
    flags = flags & (UNICODE | SIGN | SEAL | ALWAYS_SIGN | EXTENDED | KEY_128 | KEY_EXCHANGE | KEY_56)
    flags |= UNICODE | REQUEST_TARGET | NTLM | TARGET_TYPE_SERVER | TARGET_INFO
    name = "GATEWAY".encode("utf-16-le")
    info = b"".join(struct.pack("<HH", kind, len(name)) + name for kind in (2, 1)) + bytes(4)
    return (b"NTLMSSP\0" + struct.pack("<IHHII", 2, len(name), len(name), 48, flags) + challenge + bytes(8)
            + struct.pack("<HHI", len(info), len(info), 48 + len(name)) + name + info)


def ntlm_check(message, challenge, path):
    """AUTHENTICATE_MESSAGE: (account named, whether its password is right)."""
    def field(at):
        size, _, offset = struct.unpack_from("<HHI", message, at)
        if offset + size > len(message):
            raise Trouble("a field outside the NTLM message")
        return message[offset:offset + size]
    response, domain, user = field(20), field(28), field(36).decode("utf-16-le")
    password = next((p for u, p in accounts(path).items() if u.lower() == user.lower()), None)
    if password is None or len(response) < 40:
        return user, False
    key = hmac.new(md4(password.encode("utf-16-le")), user.upper().encode("utf-16-le") + domain, "md5").digest()
    proof = hmac.new(key, challenge + response[16:], "md5").digest()
    return user, hmac.compare_digest(proof, response[:16])


# --- HTTP, the WebSocket and the packets in it -------------------------------------------

class Connection:
    def __init__(self, reader, writer, number, args):
        self.reader, self.writer, self.args = reader, writer, args
        self.number = number
        self.packets = b""

    def say(self, what):
        print("gateway: connection %d: %s" % (self.number, what), flush=True)

    async def request(self):
        """One request: (method, headers); None at the end of the connection."""
        try:
            head = await self.reader.readuntil(b"\r\n\r\n")
        except asyncio.IncompleteReadError as e:
            if e.partial:
                raise Trouble("the connection ended within a request")
            return None
        first, *lines = head.decode("latin-1").split("\r\n")
        headers = {}
        for line in lines:
            name, colon, value = line.partition(":")
            if colon:
                headers[name.strip().lower()] = value.strip()
        if headers.get("content-length", "0") != "0" or "transfer-encoding" in headers:
            raise Trouble("a request with a body")
        return first.split(" ")[0], headers

    async def answer(self, status, *headers, length=True):
        lines = ["HTTP/1.1 " + status, *headers] + (["Content-Length: 0"] if length else [])
        self.writer.write(("\r\n".join(lines) + "\r\n\r\n").encode())
        await self.writer.drain()

    async def signed_in(self):
        """Requests until one comes with a right password: its headers. None otherwise."""
        challenge = None
        while (request := await self.request()) is not None:
            method, headers = request
            scheme, _, token = headers.get("authorization", "").partition(" ")
            if scheme.lower() != "negotiate" or not token:
                self.say("a %s request without a sign-in" % shown(method))
                await self.answer("401 Unauthorized", "WWW-Authenticate: Negotiate")
                continue
            token = base64.b64decode(token)
            if ntlm_type(token) == 1:
                challenge = os.urandom(8)
                back = base64.b64encode(ntlm_challenge(token, challenge)).decode()
                await self.answer("401 Unauthorized", "WWW-Authenticate: Negotiate " + back)
                continue
            if challenge is None:
                raise Trouble("an NTLM answer without a challenge")
            user, right = ntlm_check(token, challenge, self.args.accounts)
            challenge = None
            self.say("sign-in as %s %s" % (shown(user), "accepted" if right else "refused"))
            if right:
                return headers
            await self.answer("401 Unauthorized", "WWW-Authenticate: Negotiate")
        return None

    async def frame(self):
        """One WebSocket frame's opcode and payload."""
        first, second = await self.reader.readexactly(2)
        size = second & 0x7F
        if size == 126:
            size = struct.unpack(">H", await self.reader.readexactly(2))[0]
        elif size == 127:
            size = struct.unpack(">Q", await self.reader.readexactly(8))[0]
        if not second & 0x80 or size > LIMIT:
            raise Trouble("a frame that isn't masked, or of %d bytes" % size)
        mask = await self.reader.readexactly(4)
        data = await self.reader.readexactly(size)
        key = (mask * (size // 4 + 1))[:size]
        return first & 0xF, (int.from_bytes(data, "big") ^ int.from_bytes(key, "big")).to_bytes(size, "big")

    def send_frame(self, opcode, data):
        size = len(data)
        head = bytes([size]) if size < 126 else struct.pack(">BH", 126, size) if size < 1 << 16 else struct.pack(">BQ", 127, size)
        self.writer.write(bytes([0x80 | opcode]) + head + data)

    async def packet(self):
        """The next packet's type and body; None once the client closed."""
        while True:
            if len(self.packets) >= 8:
                kind, _, size = struct.unpack_from("<HHI", self.packets)
                if not 8 <= size <= LIMIT:
                    raise Trouble("a packet of %d bytes" % size)
                if len(self.packets) >= size:
                    body, self.packets = self.packets[8:size], self.packets[size:]
                    return kind, body
            try:
                opcode, data = await self.frame()
            except (asyncio.IncompleteReadError, ConnectionError, ssl.SSLError):
                return None
            if opcode == 8:
                return None
            if opcode == 9:
                self.send_frame(10, data)
            elif opcode in (0, 2):
                self.packets += data

    async def send(self, kind, body):
        self.send_frame(2, struct.pack("<HHI", kind, 0, 8 + len(body)) + body)
        await self.writer.drain()

    async def expect(self, wanted):
        got = await self.packet()
        if got is None or got[0] != wanted:
            raise Trouble("expected packet %#x, got %s" % (wanted, got and hex(got[0])))
        return got[1]

    async def tunnel(self):
        """The handshake, the tunnel and the channel: the test server's streams, or None."""
        await self.expect(HANDSHAKE)
        await self.send(HANDSHAKE_RESPONSE, struct.pack("<IBBHH", 0, 1, 0, 0, 0))
        await self.expect(TUNNEL_CREATE)
        await self.send(TUNNEL_RESPONSE, struct.pack("<HIHHII", 0, 0, 0x1 | 0x2, 0, self.number, 0))
        await self.expect(TUNNEL_AUTH)
        await self.send(TUNNEL_AUTH_RESPONSE, struct.pack("<IHH", 0, 0, 0))
        body = await self.expect(CHANNEL_CREATE)
        port, _, size = struct.unpack_from("<HHH", body, 2)
        name = body[8:8 + size].decode("utf-16-le").rstrip("\0")
        self.say("asked for %s:%d" % (shown(name), port))
        if name.lower() != self.args.computer.lower():
            self.say("computer refused")
            await self.send(CHANNEL_RESPONSE, struct.pack("<IHH", E_PROXY_TS_CONNECTFAILED, 0, 0))
            return None
        streams = await asyncio.open_connection("127.0.0.1", self.args.to)
        await self.send(CHANNEL_RESPONSE, struct.pack("<IHHI", 0, 0x1, 0, self.number))
        self.say("passed through")
        return streams

    async def upstream(self, writer):
        while (got := await self.packet()) is not None:
            kind, body = got
            if kind == DATA:
                size = struct.unpack_from("<H", body)[0]
                writer.write(body[2:2 + size])
                await writer.drain()
            elif kind == CLOSE_CHANNEL:
                await self.send(CLOSE_CHANNEL_RESPONSE, bytes(4))
                return
            elif kind != KEEPALIVE:
                return

    async def downstream(self, reader):
        together, reads = os.path.exists(self.args.accounts + ".together"), 0
        while True:
            # The third read is the first after the handshake (the fourth, where that took two).
            gather = together and reads in (2, 3)
            if gather:
                await asyncio.sleep(0.3)
            data = await reader.read(16384)
            if not data:
                break
            reads += 1
            if gather:
                self.say("%d bytes behind a keep-alive" % len(data))
                self.send_frame(2, struct.pack("<HHI", KEEPALIVE, 0, 8) + struct.pack("<HHIH", DATA, 0, 10 + len(data), len(data)) + data)
                await self.writer.drain()
            else:
                await self.send(DATA, struct.pack("<H", len(data)) + data)
        await self.send(CLOSE_CHANNEL, bytes(4))

    async def run(self):
        headers = await self.signed_in()
        if headers is None:
            return
        key = headers.get("sec-websocket-key")
        if not key:
            raise Trouble("no WebSocket asked for: only that transport is here")
        accept = base64.b64encode(hashlib.sha1(key.encode() + GUID).digest()).decode()
        await self.answer("101 Switching Protocols", "Upgrade: websocket", "Connection: Upgrade",
                          "Sec-WebSocket-Accept: " + accept, length=False)
        streams = await self.tunnel()
        if streams is None:
            return
        reader, writer = streams
        ways = [asyncio.ensure_future(self.upstream(writer)), asyncio.ensure_future(self.downstream(reader))]
        try:
            await asyncio.wait(ways, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for w in ways:
                w.cancel()
            await asyncio.gather(*ways, return_exceptions=True)
            writer.close()


async def main():
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, required=True)
    p.add_argument("--to", type=int, required=True)
    for name in ("cert", "key", "accounts", "computer"):
        p.add_argument("--" + name, required=True)
    args = p.parse_args()
    accounts(args.accounts)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(args.cert, args.key)
    count = 0

    async def serve(reader, writer):
        nonlocal count
        count += 1
        c = Connection(reader, writer, count, args)
        c.say("open")
        try:
            await c.run()
        except (ConnectionError, ssl.SSLError):
            pass  # the client went away
        except (Trouble, asyncio.IncompleteReadError, asyncio.LimitOverrunError, struct.error, ValueError, OSError) as e:
            c.say("trouble: %s" % shown(str(e) or type(e).__name__))
        finally:
            writer.close()
            c.say("closed")

    server = await asyncio.start_server(serve, "127.0.0.1", args.port, ssl=context)
    print("gateway: listening on 127.0.0.1:%d" % args.port, flush=True)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    # RFC 1320's test: a wrong MD4 would refuse every password.
    assert md4(b"abc").hex() == "a448017aaf21d8525fc10ae87aa6729d"
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        sys.exit(130)
