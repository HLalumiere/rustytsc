#!/usr/bin/env python3
"""A stand-in for the desktop portal's Secret, for vnc-smoke: with it on the bus, libsecret
takes a program for one in a sandbox (SNAP_NAME set, or a Flatpak's /.flatpak-info) and
keeps what secret_password_* is given in a file of the program's own, encrypted with the
secret the portal gives. This one gives everybody the same, which protects nothing.

"ready" is said once it owns org.freedesktop.portal.Desktop, "secret given to NAME" each
time it is asked. A real portal an earlier program started on the bus is ended first, so
run it on a private bus (dbus-run-session) only: it does nothing on another
(RT_HEADLESS_BUS, which tests/smoke/headless-env.sh sets).
"""

import os
import signal
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

XML = """<node>
  <interface name="org.freedesktop.portal.Secret">
    <method name="RetrieveSecret">
      <arg type="h" name="fd" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"""
DESKTOP = "/org/freedesktop/portal/desktop"
NAME = "org.freedesktop.portal.Desktop"

if not os.environ.get("RT_HEADLESS_BUS"):
    sys.exit("not on the headless environment's private bus")

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def say(line):
    print(line, flush=True)


def on_secret(conn, sender, path, iface, method, params, inv):
    index, options = params.unpack()
    fd = inv.get_message().get_unix_fd_list().get(index)
    os.write(fd, (b"smoke" * 13)[:64])  # (libsecret waits for 64 bytes)
    os.close(fd)
    request = f"{DESKTOP}/request/{sender[1:].replace('.', '_')}/{options['handle_token']}"
    inv.return_value(GLib.Variant("(o)", (request,)))
    bus.emit_signal(sender, request, "org.freedesktop.portal.Request", "Response", GLib.Variant("(ua{sv})", (0, {})))
    say(f"secret given to {sender}")


secret = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
bus.register_object(DESKTOP, secret, on_secret, lambda *_: GLib.Variant("u", 1), None)
Gio.bus_own_name_on_connection(bus, NAME, Gio.BusNameOwnerFlags.NONE, lambda *_: say("ready"), None)
# (We are next in line for the name.)
try:
    pid = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", GLib.Variant("(s)", (NAME,)), None, Gio.DBusCallFlags.NONE, -1, None).unpack()[0]
    if pid != os.getpid():
        os.kill(pid, signal.SIGTERM)
except GLib.Error:  # nobody has it
    pass
GLib.MainLoop().run()
