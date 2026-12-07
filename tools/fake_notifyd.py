#!/usr/bin/env python3
"""A stand-in freedesktop notification server for UI tests on Xvfb (inside dbus-run-session).

Usage: fake_notifyd.py <action to press (e.g. default), or -> <log file>. Every notification goes to the log as one
JSON line (summary, body, actions); if it offers the action, it is pressed a second later.
Needs python3-dbus and python3-gi."""
import sys, json, dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
PRESS = sys.argv[1]; LOG = sys.argv[2]
class N(dbus.service.Object):
    nid = 0
    @dbus.service.method('org.freedesktop.Notifications', in_signature='susssasa{sv}i', out_signature='u')
    def Notify(self, app, rid, icon, summary, body, actions, hints, timeout):
        N.nid += 1; i = N.nid
        acts = list(map(str, actions))
        with open(LOG, 'a') as f: f.write(json.dumps({'id': i, 'summary': str(summary), 'body': str(body), 'actions': acts}) + '\n')
        if PRESS in acts[0::2]:
            GLib.timeout_add(1000, lambda: (self.ActionInvoked(i, PRESS), self.NotificationClosed(i, 2), False)[-1])
        return i
    @dbus.service.method('org.freedesktop.Notifications', out_signature='as')
    def GetCapabilities(self): return ['actions', 'body']
    @dbus.service.method('org.freedesktop.Notifications', out_signature='ssss')
    def GetServerInformation(self): return ('fake', 'test', '1', '1.2')
    @dbus.service.method('org.freedesktop.Notifications', in_signature='u')
    def CloseNotification(self, i): self.NotificationClosed(i, 3)
    @dbus.service.signal('org.freedesktop.Notifications', signature='us')
    def ActionInvoked(self, i, key): pass
    @dbus.service.signal('org.freedesktop.Notifications', signature='uu')
    def NotificationClosed(self, i, reason): pass
bus = dbus.SessionBus()
name = dbus.service.BusName('org.freedesktop.Notifications', bus)
N(bus, '/org/freedesktop/Notifications')
GLib.MainLoop().run()
