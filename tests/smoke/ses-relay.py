#!/usr/bin/env python3
"""A connection that can be cut and stay cut, for the smoke scripts: a relay on this
machine between a client and a server that knows nothing of it.

    ses-relay.py PORT SERVER-PORT [PORT SERVER-PORT]...

It listens on 127.0.0.1:PORT and passes each connection on to 127.0.0.1:SERVER-PORT, both
ways (each PORT to its own). A line on its standard input is a command, answered by a line
on its output:
    cut    every connection is closed, and PORT listens no more (a client's next try is
           refused, as by a computer that restarts): "cut N" (the connections closed)
    break  the same, but each connection is reset, as one that breaks on the way: "break N"
    back   PORT listens again: "back"
    cursor:N:HEX   those bytes go to the client on display N's SPICE cursor channel, as if
           the server had sent them (it says little there, and nothing in the middle):
           "cursor N", or "cursor N isn't there"
It says "listening" once it does, and ends with its standard input. Stopped (SIGSTOP), it is
a connection that stands still: new ones are taken by the kernel and never answered.
"""
import selectors
import socket
import struct
import sys


def main():
    numbers = [int(a) for a in sys.argv[1:]]
    ways = list(zip(numbers[::2], numbers[1::2]))
    sel = selectors.DefaultSelector()
    pairs = {}  # each socket's other side
    begun = {}  # each client that hasn't said yet which channel it wants, what it has sent
    cursors = {}  # each display's cursor channel: its client

    def listen():
        listeners = {}
        for port, target in ways:
            s = socket.socket()
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            s.bind(("127.0.0.1", port))
            s.listen(8)
            sel.register(s, selectors.EVENT_READ)
            listeners[s] = target
        return listeners

    def heard(client, data):
        """A SPICE client says first: "REDQ", two versions, a size, the connection's number,
        and the channel's kind (4: cursor) and number, a byte each."""
        if client in begun:
            begun[client] += data
            if len(begun[client]) >= 22:
                first = begun.pop(client)
                if first[:4] == b"REDQ" and first[20] == 4:
                    cursors[first[21]] = client

    def close(s):
        for one in (s, pairs.pop(s, None)):
            if one is not None:
                begun.pop(one, None)
                pairs.pop(one, None)
                sel.unregister(one)
                one.close()

    listeners = listen()
    sel.register(sys.stdin.buffer.raw, selectors.EVENT_READ)
    print("listening", flush=True)
    while True:
        for key, _ in sel.select():
            s = key.fileobj
            if s is sys.stdin.buffer.raw:
                words = s.read(4000).split()
                if not words:
                    return
                for word in words:
                    if word in (b"cut", b"break") and listeners:
                        if word == b"break":
                            for one in pairs:
                                one.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                        for one in listeners:
                            sel.unregister(one)
                            one.close()
                        listeners = {}
                        n = len(pairs) // 2
                        while pairs:
                            close(next(iter(pairs)))
                        print(f"{word.decode()} {n}", flush=True)
                    elif word == b"back" and not listeners:
                        listeners = listen()
                        print("back", flush=True)
                    elif word.startswith(b"cursor:"):
                        _, number, what = word.decode().split(":")
                        there = cursors.get(int(number)) in pairs
                        if there:
                            cursors[int(number)].sendall(bytes.fromhex(what))
                        print(f"cursor {number}" + ("" if there else " isn't there"), flush=True)
            elif s in listeners:
                client, _ = s.accept()
                try:
                    server = socket.create_connection(("127.0.0.1", listeners[s]), 5)
                except OSError:
                    client.close()
                    continue
                pairs[client], pairs[server] = server, client
                begun[client] = b""
                for one in (client, server):
                    sel.register(one, selectors.EVENT_READ)
            elif s in pairs:
                try:
                    data = s.recv(65536)
                    if data:
                        heard(s, data)
                        pairs[s].sendall(data)
                        continue
                except OSError:
                    pass
                close(s)


main()
