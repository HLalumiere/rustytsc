#!/usr/bin/env python3
"""The rustytsc app's end of a session's two sockets, for the smoke tests: it starts the
session with --prompt-fd and --host-fd, answers the question whether a RemoteApp program can
be started in an open session, and asks for more programs.

    stand-in-app.py FIFO LOG connect|joined|cancelled|failed:WHY -- SESSION [ARG...]

What the session says goes to LOG: a "prompt: " line for each of the prompt socket's (crate
promptproto; a join's settings by name only, no digests), and "host: started ID",
"host: failed ID WHY", "host: over ID" (crate hostproto's ProgramStarted, ProgramEnded). FIFO
takes "start ID PROGRAM [ARGUMENTS]". It ends with the session, with its status."""

import os
import select
import socket
import struct
import subprocess
import sys

START_PROGRAM, PROGRAM_STARTED, PROGRAM_ENDED = 26, 24, 25


def text(b, at):
    n = struct.unpack_from("<I", b, at)[0]
    return b[at + 4 : at + 4 + n].decode()


def main():
    fifo, log, answer = sys.argv[1:4]
    command = sys.argv[sys.argv.index("--") + 1 :]
    out = open(log, "w", buffering=1)
    prompt, theirs = socket.socketpair()
    host, theirs2 = socket.socketpair()
    fds = [theirs.fileno(), theirs2.fileno()]
    # (9: the credentials, as rail-smoke.sh gives them.)
    child = subprocess.Popen(command + [f"--prompt-fd={fds[0]}", f"--host-fd={fds[1]}"], pass_fds=fds + [9])
    theirs.close()
    theirs2.close()
    orders = os.open(fifo, os.O_RDWR)
    buf = {prompt: b"", host: b"", orders: b""}
    open_ones = {prompt, host}
    while open_ones:
        for s in select.select([*open_ones, orders], [], [])[0]:
            got = os.read(orders, 65536) if s == orders else s.recv(65536)
            if not got:
                open_ones.discard(s)
                continue
            buf[s] += got
            while s != host and b"\n" in buf[s]:
                line, buf[s] = buf[s].split(b"\n", 1)
                if s == orders:
                    _, number, program, *arguments = line.decode().split(" ", 3)
                    strings = [program.encode(), "".join(arguments).encode()]
                    p = struct.pack("<I", int(number)) + b"".join(struct.pack("<I", len(t)) + t for t in strings)
                    host.sendall(struct.pack("<IBB", len(p) + 2, START_PROGRAM, 0) + p)
                    continue
                f = line.decode().split("\t")
                if f[0] == "join":
                    print("prompt: join", *f[2:8], "settings:", *f[8::2], sep="|", file=out)
                    what, _, why = answer.partition(":")
                    prompt.sendall("\t".join(["join", f[1], what, why]).encode() + b"\n")
                else:
                    print("prompt:", *f, file=out)
            while s == host and len(buf[s]) >= 6:
                n, tag = struct.unpack_from("<IB", buf[s])
                if len(buf[s]) < n + 4:
                    break
                p, buf[s] = buf[s][6 : n + 4], buf[s][n + 4 :]
                if tag == PROGRAM_STARTED:
                    number, well = struct.unpack_from("<IB", p)
                    print(f"host: started {number}" if well else f"host: failed {number} {text(p, 5)}", file=out)
                elif tag == PROGRAM_ENDED:
                    print("host: over", struct.unpack("<I", p)[0], file=out)
    sys.exit(child.wait())


main()
