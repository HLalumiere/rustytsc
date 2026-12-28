#!/usr/bin/env python3
"""How many passwords the keyring holds for running sessions (crates/session/src/keyring.rs,
`hold`): the entries of kind "session", which a session puts in the keyring's memory for
its own length and removes when it has ended. Prints the number; nothing, and exit 1,
where Python's binding for the keyring (gir1.2-secret-1) is missing or no keyring answers.

    held.py             the number. As a program in a sandbox is (SNAP_NAME set, the Secret
                        portal on the bus), it is the number in the sandbox's file
    held.py leave N     first leave N there, as sessions to 1.8.2 did in a sandbox
"""
import sys

try:
    import gi

    gi.require_version("Secret", "1")
    from gi.repository import Secret

    STRING = Secret.SchemaAttributeType.STRING
    schema = Secret.Schema.new("io.github.rustytsc.Credentials", Secret.SchemaFlags.NONE, {"kind": STRING, "host": STRING, "user": STRING})
    for n in range(int(sys.argv[2]) if sys.argv[1:2] == ["leave"] else 0):
        Secret.password_store_sync(schema, {"kind": "session", "host": f"vnc:left.example:5900#{n}", "user": ""}, "session", "left", "left behind", None)
    print(len(Secret.password_search_sync(schema, {"kind": "session"}, Secret.SearchFlags.ALL, None)))
except Exception:  # no binding, no keyring: the caller skips its check
    sys.exit(1)
