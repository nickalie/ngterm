"""The login session of a Linux ui instance, as logind (`org.freedesktop.login1`) tells it, on the instance's own bus.

The harness gives an instance the address of a system bus that is not there, so its machine always counts as in use.
`LoginSession` puts the instance's own bus at that address and answers as logind there. The test says when the screen is
locked: then the user is not at the computer. The app reads the session every 2 seconds."""

from __future__ import annotations

import threading
from pathlib import Path
from typing import Any

NAME = "org.freedesktop.login1"
MANAGER_PATH, SESSION_PATH = "/org/freedesktop/login1", "/org/freedesktop/login1/session/_31"
XML = f"""<node>
  <interface name="{NAME}.Manager">
    <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  </interface>
  <interface name="{NAME}.Session">
    <property name="Type" type="s" access="read"/>
    <property name="IdleHint" type="b" access="read"/>
    <property name="IdleSinceHint" type="t" access="read"/>
    <property name="LockedHint" type="b" access="read"/>
  </interface>
</node>"""
START_TIMEOUT = 10.0



class LoginSession:
    def __init__(self, instance: Any, locked: bool = False) -> None:
        self.locked = locked
        self._address = instance.env["DBUS_SESSION_BUS_ADDRESS"]
        own, system = (Path(instance.env[name].removeprefix("unix:path="))
                       for name in ("DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"))
        system.symlink_to(own)
        self._failure: BaseException | None = None
        self._ready = threading.Event()
        self._thread = threading.Thread(target=self._serve, name="login-session", daemon=True)
        self._thread.start()
        if not self._ready.wait(START_TIMEOUT) or self._failure is not None:
            raise RuntimeError("the login session did not start") from self._failure

    def _serve(self) -> None:
        from gi.repository import Gio, GLib

        self._glib = GLib
        context = GLib.MainContext.new()
        context.push_thread_default()
        self._loop = GLib.MainLoop.new(context, False)
        flags = Gio.DBusConnectionFlags
        try:
            connection = Gio.DBusConnection.new_for_address_sync(
                self._address, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
            manager, session = Gio.DBusNodeInfo.new_for_xml(XML).interfaces
            connection.register_object(MANAGER_PATH, manager, self._called, None, None)
            connection.register_object(SESSION_PATH, session, None, self._read, None)
            owned = connection.call_sync(
                "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                GLib.Variant("(su)", (NAME, 4)), GLib.VariantType.new("(u)"), Gio.DBusCallFlags.NONE, 5000, None)
            if owned.unpack() != (1,):
                raise RuntimeError(f"{NAME} has an owner on the instance's bus")
        except BaseException as error:  # noqa: BLE001 - raised in the thread that started the session
            self._failure = error
            return
        finally:
            self._ready.set()
        self._loop.run()
        connection.close_sync(None)
        context.pop_thread_default()

    def _called(self, _connection, _sender, _path, _interface, _method, _arguments, invocation) -> None:
        invocation.return_value(self._glib.Variant("(o)", (SESSION_PATH,)))

    def _read(self, _connection, _sender, _path, _interface, name) -> Any:
        kinds = {"Type": ("s", "x11"), "IdleHint": ("b", False), "IdleSinceHint": ("t", 0),
                 "LockedHint": ("b", self.locked)}
        return self._glib.Variant(*kinds[name])

    def close(self) -> None:
        self._loop.quit()
        self._thread.join(START_TIMEOUT)

    def __enter__(self) -> LoginSession:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()
