"""A desktop's notification server (`org.freedesktop.Notifications`) on a Linux instance's own session bus.

It keeps each banner that the app posts and each one that the app withdraws. `click` says what a server says when the
user clicks a banner. The bus is the instance's (`DBUS_SESSION_BUS_ADDRESS` of its launch environment), so no banner
reaches the desktop of the run."""

from __future__ import annotations

import threading
from dataclasses import dataclass
from typing import Any

from agterm_conformance.wait import wait_until

NAME = INTERFACE = "org.freedesktop.Notifications"
PATH = "/org/freedesktop/Notifications"
XML = f"""<node><interface name="{INTERFACE}">
  <method name="Notify">
    <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
    <arg type="a{{sv}}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/>
  </method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
  <method name="GetCapabilities"><arg type="as" direction="out"/></method>
  <method name="GetServerInformation">
    <arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/>
    <arg type="s" direction="out"/>
  </method>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
  <signal name="ActivationToken"><arg type="u"/><arg type="s"/></signal>
  <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>"""
DISMISSED, CLOSED_BY_CALL = 2, 3
START_TIMEOUT = 10.0


@dataclass(frozen=True)
class Banner:
    id: int
    replaces: int
    app: str
    title: str
    body: str
    actions: tuple[str, ...]
    hints: dict[str, Any]


class NotificationServer:
    def __init__(self, instance: Any) -> None:
        self._address = instance.env["DBUS_SESSION_BUS_ADDRESS"]
        self._lock = threading.Lock()
        self._posted: list[Banner] = []
        self._withdrawn: list[int] = []
        self._ids = 0
        self._failure: BaseException | None = None
        self._ready = threading.Event()
        self._thread = threading.Thread(target=self._serve, name="notification-server", daemon=True)
        self._thread.start()
        if not self._ready.wait(START_TIMEOUT):
            raise RuntimeError("the notification server did not start")
        if self._failure is not None:
            raise RuntimeError("the notification server did not start") from self._failure

    def _serve(self) -> None:
        from gi.repository import Gio, GLib

        self._glib = GLib
        self._context = GLib.MainContext.new()
        self._context.push_thread_default()
        self._loop = GLib.MainLoop.new(self._context, False)
        flags = Gio.DBusConnectionFlags
        try:
            self._connection = Gio.DBusConnection.new_for_address_sync(
                self._address, flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
            (interface,) = Gio.DBusNodeInfo.new_for_xml(XML).interfaces
            self._connection.register_object(PATH, interface, self._called, None, None)
            owned = self._connection.call_sync(
                "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                GLib.Variant("(su)", (NAME, 4)), GLib.VariantType.new("(u)"), Gio.DBusCallFlags.NONE, 5000, None)
            if owned.unpack() != (1,):
                raise RuntimeError(f"{NAME} has an owner on the instance's bus")
        except BaseException as error:  # noqa: BLE001 - raised in the thread that started the server
            self._failure = error
            return
        finally:
            self._ready.set()
        self._loop.run()
        self._connection.close_sync(None)
        self._context.pop_thread_default()

    def _called(self, _connection, _sender, _path, _interface, method, arguments, invocation) -> None:
        values = arguments.unpack()
        if method == "Notify":
            app, replaces, _icon, title, body, actions, hints, _timeout = values
            with self._lock:
                if replaces == 0:
                    self._ids += 1
                banner = Banner(replaces or self._ids, replaces, app, title, body, tuple(actions), hints)
                self._posted.append(banner)
            invocation.return_value(self._glib.Variant("(u)", (banner.id,)))
        elif method == "CloseNotification":
            with self._lock:
                self._withdrawn.append(values[0])
            invocation.return_value(None)
            self._emit("NotificationClosed", "(uu)", (values[0], CLOSED_BY_CALL))
        elif method == "GetCapabilities":
            invocation.return_value(self._glib.Variant("(as)", (["body", "actions"],)))
        else:
            invocation.return_value(self._glib.Variant("(ssss)", ("recorder", "ngterm", "1", "1.2")))

    def _emit(self, signal: str, kind: str, values: tuple[Any, ...]) -> None:
        self._connection.emit_signal(None, PATH, INTERFACE, signal, self._glib.Variant(kind, values))

    @property
    def posted(self) -> list[Banner]:
        with self._lock:
            return list(self._posted)

    @property
    def withdrawn(self) -> list[int]:
        with self._lock:
            return list(self._withdrawn)

    def wait_banner(self, body: str) -> Banner:
        """The last banner with `body`, once the app posted one."""

        def posted() -> Banner:
            found = [banner for banner in self.posted if banner.body == body]
            assert found, f"the app posted {self.posted}"
            return found[-1]

        posted.__qualname__ = f"a banner with the body {body!r}"
        return wait_until(posted)

    def wait_withdrawn(self, banner: Banner) -> None:
        def withdrawn() -> bool:
            assert banner.id in self.withdrawn, f"the app withdrew {self.withdrawn}, not {banner}"
            return True

        withdrawn.__qualname__ = f"the banner {banner.body!r} withdrawn"
        wait_until(withdrawn)

    def click(self, banner: Banner) -> None:
        """The user clicks the banner: its default action runs, and the banner closes."""
        assert "default" in banner.actions[::2], f"a click does nothing on a banner with the actions {banner.actions}"
        self._emit("ActionInvoked", "(us)", (banner.id, "default"))
        self._emit("NotificationClosed", "(uu)", (banner.id, DISMISSED))

    def close(self) -> None:
        self._loop.quit()
        self._thread.join(START_TIMEOUT)

    def __enter__(self) -> NotificationServer:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()
