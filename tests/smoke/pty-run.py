#!/usr/bin/env python3
"""Run a command on a terminal of its own and answer its questions, much as the live test
runner does for a case's `answers` (crates/livetest/src/main.rs, fn answer).

    pty-run.py LOG SECONDS [--answer PROMPT REPLY]... -- COMMAND [ARGS...]

COMMAND gets a new session with a pseudo-terminal as its controlling terminal and its
stdin; its stdout and stderr go to LOG (appended). What it writes on the terminal goes to
LOG too, as `tty: LINE` lines. Each --answer is used once, strictly in the order given:
once the next one's PROMPT (part of the question) has appeared since the last answer,
REPLY and a newline are typed, and LOG gets `tty: QUESTION [typed "REPLY"]` (this
script's own format: the runner's is `[the runner typed "..."]`). A later answer's
question coming first is left unanswered, with `pty-run: out of order (expected
"PROMPT"): QUESTION` in LOG, so the command waits until SECONDS and the case fails, as
it would for a question nobody expected. Descriptor 9, when open, is passed on (the
session's --credentials-fd). Past SECONDS the command is sent TERM, then KILL 5 s later.
It exits with the command's status, or 128 + the signal that ended it.

Not `timeout` around the command: GNU timeout runs it in a process group of its own, in
the background of the terminal, and its first read of /dev/tty stops it (SIGTTIN).
"""
import fcntl, json, os, pty, select, signal, subprocess, sys, termios, time


def main():
    args = sys.argv[1:]
    if len(args) < 3:
        sys.exit("usage: pty-run.py LOG SECONDS [--answer PROMPT REPLY]... -- COMMAND [ARGS...]")
    log_path, seconds = args.pop(0), float(args.pop(0))
    answers = []
    while len(args) >= 3 and args[0] == "--answer":
        answers.append([args[1], args[2], False])
        del args[:3]
    if not args or args.pop(0) != "--" or not args:
        sys.exit("usage: pty-run.py LOG SECONDS [--answer PROMPT REPLY]... -- COMMAND [ARGS...]")
    log = open(log_path, "ab", buffering=0)
    master, slave = pty.openpty()
    try:
        os.fstat(9)
        keep = (9,)
    except OSError:
        keep = ()
    # setsid (start_new_session) runs before preexec_fn, and stdin is the terminal by then:
    # it becomes the controlling terminal, the command's group its foreground.
    child = subprocess.Popen(args, stdin=slave, stdout=log, stderr=log, start_new_session=True,
                             preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0), pass_fds=keep)
    os.close(slave)
    if keep:
        os.close(9)
    line, since, signalled = "", "", 0
    out_of_order = set()  # later answers whose question came first, said once
    deadline = time.monotonic() + seconds
    ended_at = None  # when the command was seen gone, the terminal still open

    def take(text):
        nonlocal line, since
        since += text
        for c in text:
            if c == "\n":
                log.write(("tty: %s\n" % line).encode())
                line = ""
            elif c != "\r":
                line += c
        nxt = next((a for a in answers if not a[2]), None)
        if nxt is None:
            return
        if nxt[0] in since:
            log.write(("tty: %s [typed %s]\n" % (line.rstrip(), json.dumps(nxt[1]))).encode())
            line, since, nxt[2] = "", "", True
            os.write(master, (nxt[1] + "\n").encode())
            return
        for i, a in enumerate(answers):
            if not a[2] and a is not nxt and a[0] != nxt[0] and a[0] in since and i not in out_of_order:
                out_of_order.add(i)
                log.write(("pty-run: out of order (expected %s): %s\n" % (json.dumps(nxt[0]), line.rstrip())).encode())

    while True:
        now = time.monotonic()
        if now >= deadline and signalled < 2 and child.poll() is None:
            child.send_signal(signal.SIGTERM if signalled == 0 else signal.SIGKILL)
            log.write(b"pty-run: past %d s, sent %s\n" % (seconds, b"TERM" if signalled == 0 else b"KILL"))
            signalled += 1
            deadline = now + 5
            continue
        if child.poll() is not None:
            # Gone: what it wrote last is read for a second at most (a process it left
            # behind may hold the terminal open).
            if ended_at is None:
                ended_at = now
            elif now - ended_at > 1:
                log.write(b"pty-run: the terminal stayed open after the command ended\n")
                break
        elif signalled == 2 and now >= deadline:
            log.write(b"pty-run: the command outlived KILL\n")
            break
        if not select.select([master], [], [], 0.1)[0]:
            continue
        try:
            data = os.read(master, 1024)
        except OSError:  # EIO: every descriptor on the terminal's side is closed
            break
        if not data:
            break
        take(data.decode(errors="replace"))
    if line:
        log.write(("tty: %s\n" % line).encode())
    try:
        rc = child.wait(timeout=10)
    except subprocess.TimeoutExpired:
        child.kill()
        rc = child.wait()
    sys.exit(128 - rc if rc < 0 else rc)


main()
