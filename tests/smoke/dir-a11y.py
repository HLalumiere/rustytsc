#!/usr/bin/env python3
"""What an app's windows show, read (and pressed) through the accessibility bus, for the
smoke scripts (directory-smoke): a question's title, its text and its buttons are found by
what they say, wherever the version of libadwaita puts them.

    dir-a11y.py PID text                  what shows, a line each: ROLE|STATES|NAME|TEXT
    dir-a11y.py PID wait SECONDS TEXT     until some name or text has TEXT
    dir-a11y.py PID gone SECONDS TEXT     until none has it
    dir-a11y.py PID press [ROLE:]NAME     press (or switch) it: NAME is the whole name
    dir-a11y.py PID state [ROLE:]NAME     its STATES (of: greyed, off, on, selected)
    dir-a11y.py PID place [ROLE:]NAME     X Y W H in its window

Only what is showing counts; of several of the name, the last (a dialog comes after what
is under it). press, state and place wait up to 5 s for it. Exit 1: not there (or not
gone). It needs the accessibility bus of at-spi2-core, which the session bus starts.
"""
import re
import sys
import time

from gi.repository import Gio, GLib

ACC = "org.a11y.atspi.Accessible"
CHECKABLE = {"switch", "check box", "checkbox", "toggle button", "radio button", "check menu item"}


class App:
    def __init__(self, pid):
        session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        address = session.call_sync("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", None, None, 0, 5000, None).unpack()[0]
        flags = Gio.DBusConnectionFlags
        self.bus = Gio.DBusConnection.new_for_address_sync(address, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
        self.pid = pid

    def call(self, name, path, iface, method, args=None):
        return self.bus.call_sync(name, path, iface, method, args, None, 0, 3000, None).unpack()

    def roots(self):
        for name, path in self.call("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root", ACC, "GetChildren")[0]:
            pid = self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", GLib.Variant("(s)", (name,)))[0]
            if pid == self.pid:
                yield from self.call(name, path, ACC, "GetChildren")[0]

    def walk(self, node, out):
        name, path = node
        try:
            low = self.call(name, path, ACC, "GetState")[0][0]
            if not low & 1 << 25:
                return
            role = self.call(name, path, ACC, "GetRoleName")[0]
            label = self.call(name, path, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (ACC, "Name")))[0]
            text = ""
            if "text" in role or role in ("entry", "label", "spin button", "password text"):
                try:
                    text = self.call(name, path, "org.a11y.atspi.Text", "GetText", GLib.Variant("(ii)", (0, -1)))[0]
                except GLib.Error:
                    pass
            states = []
            if role in CHECKABLE:
                states.append("on" if low & (1 << 4 | 1 << 20) else "off")
            if not low & 1 << 24:
                states.append("greyed")
            if low & 1 << 23:
                states.append("selected")
            out.append((role, ",".join(states), label, "" if text == label else text, node))
            for child in self.call(name, path, ACC, "GetChildren")[0]:
                self.walk(child, out)
        except GLib.Error:
            pass  # Gone meanwhile.

    def shown(self):
        out = []
        try:
            for w in self.roots():
                self.walk(w, out)
        except GLib.Error:
            pass
        return out

    def find(self, what):
        role, name = what.split(":", 1) if re.match(r"[a-z ]+:", what) else (None, what)
        # (Without the underscore of an access key: GTK 4.24 leaves it out of a check box's name.)
        name = name.replace("_", "")
        return [n for n in self.shown() if n[2].replace("_", "") == name and (n[0] == role if role else n[0] != "label")]


def until(seconds, test):
    end = time.monotonic() + seconds
    while True:
        r = test()
        if r or time.monotonic() > end:
            return r
        time.sleep(0.1)


def main(args):
    if len(args) < 2:
        sys.exit(__doc__)
    app, what, rest = App(int(args[0])), args[1], args[2:]
    if what == "text":
        for role, states, name, text, _ in app.shown():
            if name or text:
                print("|".join((role, states, name, text)).replace("\n", " "))
        return 0
    if what in ("wait", "gone"):
        there = lambda: any(rest[1] in n[2] or rest[1] in n[3] for n in app.shown())
        return 0 if until(float(rest[0]), there if what == "wait" else lambda: not there()) else 1
    found = until(5, lambda: app.find(rest[0]))
    if not found:
        return 1
    n = found[-1]
    if what == "state":
        # (A row and the switch in it have one name: greyed is said of either.)
        print(",".join(sorted({s for f in found for s in f[1].split(",") if s})))
        return 0
    if what == "place":
        print(*app.call(*n[4], "org.a11y.atspi.Component", "GetExtents", GLib.Variant("(u)", (1,)))[0])
        return 0
    if what == "press":
        return 0 if app.call(*n[4], "org.a11y.atspi.Action", "DoAction", GLib.Variant("(i)", (0,)))[0] else 1
    sys.exit(__doc__)


sys.exit(main(sys.argv[1:]))
