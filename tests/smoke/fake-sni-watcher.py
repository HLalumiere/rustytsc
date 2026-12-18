#!/usr/bin/env python3
"""A stand-in notification area for the smoke scripts: owns org.kde.StatusNotifierWatcher
on the session bus, says a host is there, and prints each item registered with it
("registered NAME") and each that goes ("gone NAME"). Run it on a private bus
(dbus-run-session): it would otherwise take the name from a real panel."""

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

items = []


def say(line):
    print(line, flush=True)


def call(conn, sender, path, iface, method, params, inv):
    if method == "RegisterStatusNotifierItem":
        name = params.unpack()[0]
        items.append(name)
        say(f"registered {name}")
        # Gone when its name goes, as a real watcher sees it.
        Gio.bus_watch_name_on_connection(conn, name, Gio.BusNameWatcherFlags.NONE, None, lambda c, n: (items.remove(n) if n in items else None, say(f"gone {n}")))
    inv.return_value(None)


def prop(conn, sender, path, iface, name):
    return {
        "RegisteredStatusNotifierItems": GLib.Variant("as", items),
        "IsStatusNotifierHostRegistered": GLib.Variant("b", True),
        "ProtocolVersion": GLib.Variant("i", 0),
    }[name]


def acquired(conn, name):
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    conn.register_object("/StatusNotifierWatcher", info, call, prop, None)
    say("watcher ready")


Gio.bus_own_name(Gio.BusType.SESSION, "org.kde.StatusNotifierWatcher", Gio.BusNameOwnerFlags.NONE, None, lambda c, n: None, lambda c, n: (say("name taken"), sys.exit(1)))
# Registered once the bus is ours.
Gio.bus_get(Gio.BusType.SESSION, None, lambda _, r: acquired(Gio.bus_get_finish(r), None))
GLib.MainLoop().run()
