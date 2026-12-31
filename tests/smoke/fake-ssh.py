#!/usr/bin/env python3
"""Stands in for ssh: takes the arguments rustytsc gives it, asks through SSH_ASKPASS as ssh
does (whether to go on where FAKE_SSH_NEW is set, then for the password FAKE_SSH_PASSWORD,
three times at most), and leads its -L sockets to where they say (where FAKE_SSH_UNMADE is
set it makes none, and stays). Told -M, further ones may run a command by its -S socket: they
run it here, with no perl and no awk to be found where FAKE_SSH_FEW is set (a folder that has
the rest), and not at all where FAKE_SSH_NOSHELL is (an account for tunnels alone). Told
-O forward, the one that runs leads on to another computer too. FAKE_SSH_HOSTS has the names it
knows and nobody else does ("NAME=ADDRESS ...", or "NAME:PORT=ADDRESS:PORT"). Where
FAKE_SSH_RESOLV is set, that is its /etc/resolv.conf, but it runs nothing ("no"). What it was told goes to FAKE_SSH_LOG."""
import os, signal, socket, subprocess, sys, threading

log = open(os.environ["FAKE_SSH_LOG"], "a", buffering=1)
print("args", *sys.argv[1:], file=log)
print("pid", os.getpid(), file=log)

args = sys.argv[1:]
control = args[args.index("-S") + 1]
command = args[args.index("--") + 2:]
if "-O" in args:
    with socket.socket(socket.AF_UNIX) as s:
        try:
            s.connect(control)
        except OSError as e:
            sys.exit(f"Control socket connect({control}): {e.strerror}")
        s.sendall(args[args.index("-L") + 1].encode())
        s.shutdown(socket.SHUT_WR)
        sys.exit(0 if s.recv(16) == b"ok" else "mux_client_forward: forwarding request failed: Port forwarding failed")
if command:
    if not os.path.exists(control):
        sys.exit(255)
    if "FAKE_SSH_NOSHELL" in os.environ:
        print("This account is currently not available."); sys.exit(1)
    if "FAKE_SSH_RESOLV" in os.environ and command == ["cat /etc/resolv.conf"]:
        print("ran", *command, file=log)
        if os.environ["FAKE_SSH_RESOLV"] == "no":
            print("This account is currently not available."); sys.exit(1)
        print(os.environ["FAKE_SSH_RESOLV"]); sys.exit(0)
    env = dict(os.environ)
    if "FAKE_SSH_FEW" in os.environ:
        env["PATH"] = os.environ["FAKE_SSH_FEW"]
    # (As sshd does: a session of its own, by the user's shell.)
    sys.exit(subprocess.run(["/bin/sh", "-c", " ".join(command)], env=env, start_new_session=True).returncode)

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

def known(host, port):
    if f"{host}:{port}" in hosts:
        to = hosts[f"{host}:{port}"].rsplit(":", 1)
        return to[0], int(to[1])
    return hosts.get(host, host), int(port)

hosts = dict(h.split("=") for h in os.environ.get("FAKE_SSH_HOSTS", "").split())

def lead(way):
    path, host, port = way.rsplit(":", 2)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(path)
    listener.listen()
    print("mode", oct(os.stat(os.path.dirname(path)).st_mode & 0o777), file=log)
    return threading.Thread(target=serve, args=(listener, known(host, port)), daemon=True)

def lead_on(master):
    while True:
        c, _ = master.accept()
        with c:
            way = b"".join(iter(lambda: c.recv(4096), b"")).decode()
            lead(way).start()
            c.sendall(b"ok")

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

threads = []
os.umask(0o177)
if "-M" in args:
    master = socket.socket(socket.AF_UNIX)
    master.bind(control)
    master.listen()
    threading.Thread(target=lead_on, args=(master,), daemon=True).start()
for i, a in enumerate(args):
    if a == "-L":
        threads.append(lead(args[i + 1]))
for t in threads: t.start()
for t in threads: t.join()
