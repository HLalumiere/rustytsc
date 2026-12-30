#!/usr/bin/env python3
"""Stands in for ssh: takes the arguments rustytsc gives it, asks through SSH_ASKPASS as ssh
does (whether to go on where FAKE_SSH_NEW is set, then for the password FAKE_SSH_PASSWORD,
three times at most), and leads its -L sockets to where they say (where FAKE_SSH_UNMADE is
set it makes none, and stays). What it was told goes to FAKE_SSH_LOG."""
import os, signal, socket, subprocess, sys, threading

log = open(os.environ["FAKE_SSH_LOG"], "a", buffering=1)
print("args", *sys.argv[1:], file=log)
print("pid", os.getpid(), file=log)

def say(text):
    sys.stderr.write(text + "\r\n")
    sys.stderr.flush()

def ask(text):
    a = subprocess.run([os.environ["SSH_ASKPASS"], text], stdout=subprocess.PIPE, stdin=subprocess.DEVNULL)
    return a.stdout.decode().rstrip("\n") if a.returncode == 0 else None

if os.environ.get("SSH_ASKPASS_REQUIRE") != "force":
    say("ssh: no askpass"); sys.exit(255)
if "FAKE_SSH_NEW" in os.environ:
    if ask("The authenticity of host 'lab' can't be established.\nED25519 key fingerprint is SHA256:smoke.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ") != "yes":
        say("Host key verification failed."); sys.exit(255)
if "FAKE_SSH_PASSWORD" in os.environ:
    for _ in range(3):
        given = ask("ada@lab's password: ")
        print("answered", "nothing" if given is None else "right" if given == os.environ["FAKE_SSH_PASSWORD"] else "wrong", file=log)
        if given == os.environ["FAKE_SSH_PASSWORD"]:
            break
    else:
        say("ada@lab: Permission denied (publickey,password)."); sys.exit(255)

def copy(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass

def serve(listener, to):
    while True:
        ours, _ = listener.accept()
        try:
            theirs = socket.create_connection(to)
        except OSError as e:
            say("channel 2: open failed: connect failed: " + e.strerror)
            ours.close()
            continue
        for pair in ((ours, theirs), (theirs, ours)):
            threading.Thread(target=copy, args=pair, daemon=True).start()

if "FAKE_SSH_UNMADE" in os.environ:
    # (As ssh does without ExitOnForwardFailure: it says so, and stays.)
    say("Could not request local forwarding.")
    signal.pause()

args, threads = sys.argv[1:], []
os.umask(0o177)
for i, a in enumerate(args):
    if a == "-L":
        path, host, port = args[i + 1].rsplit(":", 2)
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(path)
        listener.listen()
        print("mode", oct(os.stat(os.path.dirname(path)).st_mode & 0o777), file=log)
        threads.append(threading.Thread(target=serve, args=(listener, (host, int(port))), daemon=True))
for t in threads: t.start()
for t in threads: t.join()
