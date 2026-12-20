#!/usr/bin/env python3
"""A stand-in notification daemon for the smoke scripts: owns org.freedesktop.Notifications
on the session bus and prints each call, one line each:
  notify ID replaces=N urgency=U summary="..." body="..." [value=P]
  close ID
Run it on a private bus (dbus-run-session, as tests/smoke/headless-env.sh makes): it would
otherwise take the name from your desktop's own daemon. "name taken" and status 1 if
another has it; "notifications ready" once it is on the bus."""

import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

XML = """<node>
  <interface name="org.freedesktop.Notifications">
    <method name="Notify">
      <arg name="app_name" type="s" direction="in"/>
      <arg name="replaces_id" type="u" direction="in"/>
      <arg name="app_icon" type="s" direction="in"/>
      <arg name="summary" type="s" direction="in"/>
      <arg name="body" type="s" direction="in"/>
      <arg name="actions" type="as" direction="in"/>
      <arg name="hints" type="a{sv}" direction="in"/>
      <arg name="expire_timeout" type="i" direction="in"/>
      <arg name="id" type="u" direction="out"/>
    </method>
    <method name="CloseNotification"><arg name="id" type="u" direction="in"/></method>
    <method name="GetCapabilities"><arg name="caps" type="as" direction="out"/></method>
    <method name="GetServerInformation">
      <arg name="name" type="s" direction="out"/>
      <arg name="vendor" type="s" direction="out"/>
      <arg name="version" type="s" direction="out"/>
      <arg name="spec_version" type="s" direction="out"/>
    </method>
    <signal name="NotificationClosed"><arg name="id" type="u"/><arg name="reason" type="u"/></signal>
  </interface>
</node>"""

last = 0


def say(line):
    print(line, flush=True)


def quoted(s):
    """A string on one line: backslashes, quotes and line ends escaped."""
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\r", "\\r") + '"'


def call(conn, sender, path, iface, method, params, inv):
    global last
    if method == "Notify":
        _, replaces, _, summary, body, _, hints, _ = params.unpack()
        nid = replaces if replaces else last + 1
        last = max(last, nid)
        extra = f" value={hints['value']}" if "value" in hints else ""
        say(f"notify {nid} replaces={replaces} urgency={hints.get('urgency', '-')} summary={quoted(summary)} body={quoted(body)}{extra}")
        inv.return_value(GLib.Variant("(u)", (nid,)))
    elif method == "CloseNotification":
        nid = params.unpack()[0]
        say(f"close {nid}")
        conn.emit_signal(None, path, iface, "NotificationClosed", GLib.Variant("(uu)", (nid, 3)))
        inv.return_value(None)
    elif method == "GetCapabilities":
        inv.return_value(GLib.Variant("(as)", (["body"],)))
    else:
        inv.return_value(GLib.Variant("(ssss)", ("fake-notifications", "rustytsc", "1", "1.2")))


def acquired(conn, name):
    say("notifications ready")


def bus_ready(conn, name):
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    conn.register_object("/org/freedesktop/Notifications", info, call, None, None)


def lost(conn, name):
    say("name taken")
    sys.exit(1)


Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.Notifications", Gio.BusNameOwnerFlags.NONE, bus_ready, acquired, lost)
GLib.MainLoop().run()
