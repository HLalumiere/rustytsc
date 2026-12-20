#!/usr/bin/env python3
"""A stand-in notification area for the smoke scripts: owns org.kde.StatusNotifierWatcher
on the session bus, says a host is there, and prints each item registered with it
("registered NAME") and each that goes ("gone NAME"). Run it on a private bus
(dbus-run-session): it would otherwise take the name from a real panel.

Options (scripts/flatpak-smoke.sh):
  --probe   on each registration, read the item's properties back over the bus as a
            panel does: "item NAME answers: id ID, icon WxH" or "item NAME doesn't
            answer: ERROR";
  --names   print each well-known name the bus gives an owner ("owner NAME UNIQUE") or
            takes back ("released NAME"), whoever it is: an item's
            org.kde.StatusNotifierItem-PID-N among them;
  --refuse  refuse every item ("refused NAME"), as a broken panel would: the control
            that an app with no icon is seen as one."""

import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

XML = """<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method>
    <method name="RegisterStatusNotifierHost"><arg name="service" type="s" direction="in"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
  </interface>
</node>"""

PROBE = "--probe" in sys.argv[1:]
NAMES = "--names" in sys.argv[1:]
REFUSE = "--refuse" in sys.argv[1:]
items = []


def say(line):
    print(line, flush=True)


def probe(conn, name):
    def done(c, r):
        try:
            props = c.call_finish(r).unpack()[0]
        except GLib.Error as e:
            say(f"item {name} doesn't answer: {e.message}")
            return
        pix = props.get("IconPixmap") or []
        size = f"{pix[0][0]}x{pix[0][1]}" if pix else "none"
        say(f"item {name} answers: id {props.get('Id', '')}, icon {size}")

    args = GLib.Variant("(s)", ("org.kde.StatusNotifierItem",))
    conn.call(name, "/StatusNotifierItem", "org.freedesktop.DBus.Properties", "GetAll", args, GLib.VariantType("(a{sv})"), Gio.DBusCallFlags.NONE, 3000, None, done)


def call(conn, sender, path, iface, method, params, inv):
    if method == "RegisterStatusNotifierItem":
        name = params.unpack()[0]
        if REFUSE:
            say(f"refused {name}")
            inv.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "refused (fake-sni-watcher.py --refuse)")
            return
        items.append(name)
        say(f"registered {name}")
        # Gone when its name goes, as a real watcher sees it.
        Gio.bus_watch_name_on_connection(conn, name, Gio.BusNameWatcherFlags.NONE, None, lambda c, n: (items.remove(n) if n in items else None, say(f"gone {n}")))
        if PROBE:
            probe(conn, name)
    inv.return_value(None)


def prop(conn, sender, path, iface, name):
    return {
        "RegisteredStatusNotifierItems": GLib.Variant("as", items),
        "IsStatusNotifierHostRegistered": GLib.Variant("b", True),
        "ProtocolVersion": GLib.Variant("i", 0),
    }[name]


def owner_changed(conn, sender, path, iface, signal, params):
    name, old, new = params.unpack()
    if name.startswith(":"):
        return
    say(f"owner {name} {new}" if new else f"released {name}")


def acquired(conn, name):
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    conn.register_object("/StatusNotifierWatcher", info, call, prop, None)
    if NAMES:
        conn.signal_subscribe("org.freedesktop.DBus", "org.freedesktop.DBus", "NameOwnerChanged", "/org/freedesktop/DBus", None, Gio.DBusSignalFlags.NONE, owner_changed)
    say("watcher ready")


Gio.bus_own_name(Gio.BusType.SESSION, "org.kde.StatusNotifierWatcher", Gio.BusNameOwnerFlags.NONE, None, lambda c, n: None, lambda c, n: (say("name taken"), sys.exit(1)))
# Registered once the bus is ours.
Gio.bus_get(Gio.BusType.SESSION, None, lambda _, r: acquired(Gio.bus_get_finish(r), None))
GLib.MainLoop().run()
