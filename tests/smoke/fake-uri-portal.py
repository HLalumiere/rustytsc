#!/usr/bin/env python3
"""A stand-in for the desktop portal's OpenURI, for the smoke scripts (launcher-smoke,
U11): GTK 4.14's gtk::UriLauncher hands every link to org.freedesktop.portal.OpenURI
when the session bus has one (GDK_DEBUG=no-portals doesn't change that), and with none,
fails. This one opens nothing: it appends each link to FILE as

    portal<TAB>PID<TAB>PARENT WINDOW<TAB>URI

(PID: the caller's, from the bus; PARENT WINDOW: the handle GTK gives, "wayland:…"), as
tests/smoke/fake-uri-handler.sh writes its lines, and answers as the portal does (a
request, then its Response). It prints "ready" once it owns org.freedesktop.portal.Desktop:
it queues for the name, so a real portal running on the bus must be stopped first. Run it
on a private bus (dbus-run-session) only.

    fake-uri-portal.py FILE
"""

import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

XML = """<node>
  <interface name="org.freedesktop.portal.OpenURI">
    <method name="OpenURI">
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="uri" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <method name="OpenFile">
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="h" name="fd" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"""

out = sys.argv[1] if len(sys.argv) == 2 else sys.exit(__doc__)


def say(line):
    print(line, flush=True)


def call(conn, sender, path, iface, method, params, inv):
    args = params.unpack()
    if method == "OpenURI":
        parent, uri = args[0], args[1]
        pid = conn.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                             "GetConnectionUnixProcessID", GLib.Variant("(s)", (sender,)), None,
                             Gio.DBusCallFlags.NONE, -1, None).unpack()[0]
        with open(out, "a") as f:
            f.write(f"portal\t{pid}\t{parent}\t{uri}\n")
        say(f"OpenURI from {pid}")
    else:
        say(f"{method}: not recorded")
    # The request's path, as the portal names it (the caller listens there).
    token = args[2].get("handle_token", "t")
    handle = f"/org/freedesktop/portal/desktop/request/{sender[1:].replace('.', '_')}/{token}"
    inv.return_value(GLib.Variant("(o)", (handle,)))
    conn.emit_signal(sender, handle, "org.freedesktop.portal.Request", "Response", GLib.Variant("(ua{sv})", (0, {})))


def prop(conn, sender, path, iface, name):
    return GLib.Variant("u", 4)


def acquired(conn, name):
    say("ready")


def bus(conn):
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    conn.register_object("/org/freedesktop/portal/desktop", info, call, prop, None)
    Gio.bus_own_name_on_connection(conn, "org.freedesktop.portal.Desktop", Gio.BusNameOwnerFlags.NONE, acquired, None)


bus(Gio.bus_get_sync(Gio.BusType.SESSION, None))
GLib.MainLoop().run()
