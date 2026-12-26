#!/usr/bin/env python3
"""A stand-in for the desktop portal's Location, for devices-smoke (L5): it knows only the
places it is told, so no smoke test ever asks where this computer really is. It reads
lines from FIFO:

    at LAT LON [ALT]   the position from now on (no ALT: not known, as GeoClue says it):
                       told to every session started, and to those that start later
    answer CODE        how it answers Start from now on (0 yes, 1 the user said no, 2 it
                       couldn't start)

and says on its output what the client did:

    session PATH distance=N time=N
    start PATH answered CODE
    told PATH LAT LON
    close PATH         the client closed it (or left the bus: "gone PATH")

"ready" is said once it owns org.freedesktop.portal.Desktop. Run it on a private bus
(dbus-run-session) only.

    fake-location-portal.py FIFO
"""

import os
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

XML = """<node>
  <interface name="org.freedesktop.portal.Location">
    <method name="CreateSession">
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <method name="Start">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
  <interface name="org.freedesktop.portal.Session">
    <method name="Close"/>
  </interface>
</node>"""
DESKTOP = "/org/freedesktop/portal/desktop"
LOCATION = "org.freedesktop.portal.Location"

fifo = sys.argv[1] if len(sys.argv) == 2 else sys.exit(__doc__)
location, session_iface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
sessions = {}  # path: [sender, started, registration, watch]
place = None
answer = 0


def say(line):
    print(line, flush=True)


def tell(path):
    sender, started, *_ = sessions[path]
    if not started or place is None:
        return
    lat, lon, alt = place
    known = {"Latitude": lat, "Longitude": lon, "Altitude": alt, "Accuracy": 25.0, "Speed": -1.0, "Heading": -1.0}
    told = {k: GLib.Variant("d", v) for k, v in known.items()}
    bus.emit_signal(sender, DESKTOP, LOCATION, "LocationUpdated", GLib.Variant("(oa{sv})", (path, told)))
    say(f"told {path} {lat} {lon}")


def end(path, how):
    if path in sessions:
        _, _, registration, watch = sessions.pop(path)
        bus.unregister_object(registration)
        Gio.bus_unwatch_name(watch)
        say(f"{how} {path}")


def on_session(conn, sender, path, iface, method, params, inv):
    inv.return_value(None)
    end(path, "close")


def on_location(conn, sender, path, iface, method, params, inv):
    who = sender[1:].replace(".", "_")
    args = params.unpack()
    if method == "CreateSession":
        o = args[0]
        handle = f"{DESKTOP}/session/{who}/{o['session_handle_token']}"
        registration = bus.register_object(handle, session_iface, on_session, None, None)
        watch = Gio.bus_watch_name_on_connection(bus, sender, Gio.BusNameWatcherFlags.NONE, None, lambda *_: end(handle, "gone"))
        sessions[handle] = [sender, False, registration, watch]
        say(f"session {handle} distance={o.get('distance-threshold', 0)} time={o.get('time-threshold', 0)}")
        inv.return_value(GLib.Variant("(o)", (handle,)))
        return
    handle, _, o = args
    request = f"{DESKTOP}/request/{who}/{o['handle_token']}"
    inv.return_value(GLib.Variant("(o)", (request,)))
    bus.emit_signal(sender, request, "org.freedesktop.portal.Request", "Response", GLib.Variant("(ua{sv})", (answer, {})))
    say(f"start {handle} answered {answer}")
    if answer == 0:
        sessions[handle][1] = True
        tell(handle)


def on_line(channel, condition):
    global place, answer
    word, *rest = (channel.readline() or "ignore").split() or ["ignore"]
    if word == "at":
        lat, lon, alt = (*map(float, rest), -sys.float_info.max)[:3]
        place = (lat, lon, alt)
        for path in list(sessions):
            tell(path)
    elif word == "answer":
        answer = int(rest[0])
        say(f"answers {answer}")
    return True


bus.register_object(DESKTOP, location, on_location, lambda *_: GLib.Variant("u", 1), None)
Gio.bus_own_name_on_connection(bus, "org.freedesktop.portal.Desktop", Gio.BusNameOwnerFlags.NONE, lambda *_: say("ready"), None)
# Open both ways: it never ends when a writer goes.
lines = os.fdopen(os.open(fifo, os.O_RDWR), "r", buffering=1)
GLib.io_add_watch(lines, GLib.PRIORITY_DEFAULT, GLib.IO_IN, on_line)
GLib.MainLoop().run()
