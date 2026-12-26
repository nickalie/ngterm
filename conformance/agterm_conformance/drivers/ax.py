"""The macOS driver: AX tree through pyobjc, AXPress for clicks, CGEvent keys/text posted to the pid by default.

Pointer events always use the HID tap, even with post="pid": they move the real cursor and make the app frontmost.

Needs the `ax` extra (pyobjc) and the accessibility grant for the process TCC holds responsible for the run
(conformance/docs/spike-macos.md, spike B).
"""

from __future__ import annotations

import time
from collections import deque
from collections.abc import Iterable, Iterator, Mapping
from typing import Any

from agterm_conformance.drivers.base import Chord, Driver, DriverError, Element, ReadFailed, UiIds
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until

ROLES: Mapping[str, str] = {
    "AXButton": "button",
    "AXMenuButton": "menu-button",
    "AXPopUpButton": "popup",
    "AXMenuItem": "menu-item",
    "AXCheckBox": "checkbox",
    "AXRadioButton": "radio",
    "AXTextField": "text-field",
    "AXTextArea": "text-field",
    "AXStaticText": "text",
    "AXSlider": "slider",
    "AXRow": "row",
    "AXCell": "row",
    "AXGroup": "group",
    "AXImage": "image",
    "AXWindow": "window",
}
# ANSI layout virtual key codes (HIToolbox Events.h).
KEY_CODES: Mapping[str, int] = {
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13,
    "e": 14, "r": 15, "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25,
    "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "return": 36,
    "l": 37, "j": 38, "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "tab": 48,
    "space": 49, "`": 50, "delete": 51, "escape": 53, "enter": 76, "f5": 96, "f6": 97, "f7": 98, "f3": 99,
    "f8": 100, "f9": 101, "f11": 103, "f10": 109, "f12": 111, "home": 115, "page-up": 116, "forward-delete": 117,
    "f4": 118, "end": 119, "f2": 120, "page-down": 121, "f1": 122, "left": 123, "right": 124, "down": 125,
    "up": 126,
}  # fmt: skip
FLAGS: Mapping[str, int] = {"shift": 1 << 17, "ctrl": 1 << 18, "alt": 1 << 19, "cmd": 1 << 20}
POST_MODES = ("pid", "hid")
AX_SUCCESS = 0
AX_FAILURE = -25200
AX_INVALID_ELEMENT = -25202
AX_CANNOT_COMPLETE = -25204
AX_ATTRIBUTE_UNSUPPORTED = -25205
AX_NO_VALUE = -25212
ACTIVATE_TIMEOUT = 5.0
# A click comes onto its point from this far beside it and rests at each step. The reference's pane pages, a click
# after a pause past a focus request: a move and a press together took 1 of 8, a rest first took 8 of 8.
POINTER_APPROACH = 4.0
POINTER_REST = 0.2
# The menu bar keeps every menu's items in the tree, closed or not; an open menu is found outside it.
MENU_BAR_ROLE = "AXMenuBar"
# kCGPopUpMenuWindowLevel: the window layer of an open menu.
MENU_LAYER = 101
# A Settings window's tabs are toolbar buttons.
TAB_ROLES = frozenset({"AXButton", "AXRadioButton", "AXToolbarButton"})
# What an element shows rather than where it sits: some SwiftUI elements (Settings' grouped forms) fail these reads
# outright and for good, which says nothing about the tree, so such a read counts as no value.
DISPLAY_ATTRIBUTES = frozenset({"AXTitle", "AXDescription", "AXTitleUIElement", "AXValue", "AXEnabled", "AXHelp"})
MAX_DEPTH = 64
MESSAGING_TIMEOUT = 2.0


def _bindings() -> tuple[Any, Any]:
    try:
        import ApplicationServices
        import Quartz
    except ImportError as error:
        raise DriverError(
            "the ax driver needs pyobjc-framework-ApplicationServices and pyobjc-framework-Quartz "
            f"(the conformance[ax] extra): {error}"
        ) from None
    return ApplicationServices, Quartz


def trust() -> dict[str, bool]:
    """What TCC grants this process: AX reads and actions, and CGEvent posting."""
    ax, quartz = _bindings()
    return {
        "accessibility": bool(ax.AXIsProcessTrusted()),
        "postEvent": bool(quartz.CGPreflightPostEventAccess()),
    }


class ElementGone(ReadFailed):
    """The app dropped the element: it has no attributes to read, unlike one that lives and has no such value."""


class AxDriver(Driver):
    name = "ax"

    def __init__(
        self, pid: int, ui_ids: UiIds | None = None, timeout: float = DEFAULT_TIMEOUT, post: str = "pid"
    ) -> None:
        if post not in POST_MODES:
            raise ValueError(f"post must be one of {POST_MODES}, got {post!r}")
        super().__init__(pid, ui_ids, timeout)
        self.ax, self.quartz = _bindings()
        if not self.ax.AXIsProcessTrusted():
            raise DriverError("accessibility is not granted to the process responsible for this run")
        self._pointer_position = (0.0, 0.0)
        self._held_button = None
        self._held_flags = 0
        self.post = post
        self.app = self.ax.AXUIElementCreateApplication(pid)
        # AXPress on a menu button returns only once its menu closes; a short timeout keeps the run going.
        self.ax.AXUIElementSetMessagingTimeout(self.app, MESSAGING_TIMEOUT)

    def attribute(self, handle: Any, name: str) -> Any:
        """None when the element has no such value; ElementGone when the app dropped it, ReadFailed when the app did not
        answer."""
        error, value = self.ax.AXUIElementCopyAttributeValue(handle, name, None)
        if error == AX_SUCCESS:
            return value
        if error in (AX_ATTRIBUTE_UNSUPPORTED, AX_NO_VALUE):
            return None
        if handle is not self.app and error == AX_FAILURE and name in DISPLAY_ATTRIBUTES:
            return None
        kind = ElementGone if handle is not self.app and error == AX_INVALID_ELEMENT else ReadFailed
        raise kind(f"{self.name}: reading {name} in pid {self.pid} failed: AXError {error}")

    def _walked(self, handle: Any, name: str) -> Any:
        """`attribute` of a handle from `walk`, None also for one that went after its parent listed it: it is no longer
        in the tree, so no search finds it."""
        try:
            return self.attribute(handle, name)
        except ElementGone:
            return None

    def perform(self, element: Element, action: str) -> int:
        """The AXError of `action`; a menu-opening press reports cannot-complete once the timeout passes."""
        return int(self.ax.AXUIElementPerformAction(element.handle, action))

    def activate(self) -> None:
        """Make the app frontmost for HID input (pointer events always use the HID tap), and wait until it is: a
        click that comes while the activation runs only activates the window, and a view that does not take the
        first mouse, such as a web view, never gets it."""
        asked = False

        def frontmost() -> bool:
            nonlocal asked
            if self.attribute(self.app, "AXFrontmost"):
                return True
            if not asked:
                self.ask_frontmost()
                asked = True
            return False

        frontmost.__qualname__ = f"pid {self.pid} frontmost"
        wait_until(frontmost, timeout=ACTIVATE_TIMEOUT)

    def ask_frontmost(self) -> None:
        """Asks the app to come to the front, and does not wait for it."""
        self.ax.AXUIElementSetAttributeValue(self.app, "AXFrontmost", True)

    def walk(self) -> Iterator[Any]:
        """Breadth first from the application element, skipping the menu bar. ReadFailed at the end when the app itself
        went: its elements then read as gone, and the walk would pass for a whole one."""
        queue: deque[tuple[Any, int]] = deque([(self.app, 0)])
        while queue:
            handle, depth = queue.popleft()
            yield handle
            if depth >= MAX_DEPTH or self._walked(handle, "AXRole") == MENU_BAR_ROLE:
                continue
            queue.extend((child, depth + 1) for child in self._walked(handle, "AXChildren") or ())
        self.attribute(self.app, "AXRole")

    def snapshot(self, handle: Any) -> Element:
        role = self.attribute(handle, "AXRole")
        name = self._name(handle)
        enabled = self.attribute(handle, "AXEnabled")
        return Element(
            ui_id=self.attribute(handle, "AXIdentifier") or None,
            role=ROLES.get(str(role), "other"),
            name=None if name is None else str(name),
            value=_plain(self.attribute(handle, "AXValue")),
            enabled=None if enabled is None else bool(enabled),
            handle=handle,
            # AccessKit's description is AppKit's help
            description=_plain(self._help(handle)) or None,
        )

    def _help(self, handle: Any) -> Any:
        """Its own help, else that of the label it links to: SwiftUI leaves the help of a form row on its label."""
        if own := self.attribute(handle, "AXHelp"):
            return own
        label = self.attribute(handle, "AXTitleUIElement")
        return None if label is None else self.attribute(label, "AXHelp")

    def _name(self, handle: Any) -> Any:
        own = self.attribute(handle, "AXTitle") or self.attribute(handle, "AXDescription")
        if own:
            return own
        # A SwiftUI Form row's control has no title of its own: its label is a separate text it links to.
        label = self.attribute(handle, "AXTitleUIElement")
        if label is None:
            return None
        return self.attribute(label, "AXValue") or self.attribute(label, "AXTitle") or None

    def _elements(self, ui_id: str) -> list[Element]:
        """Walks once more when the app drops an element during its read: `all` has no wait that tries again, and the
        new tree holds the element that replaced it."""
        try:
            return self._carrying(ui_id)
        except ElementGone:
            return self._carrying(ui_id)

    def _carrying(self, ui_id: str) -> list[Element]:
        return [self.snapshot(handle) for handle in self.walk() if self._walked(handle, "AXIdentifier") == ui_id]

    def _snapshots(self, handles: Iterable[Any]) -> list[Element]:
        """The elements of `handles`, without those that the app drops before they are read. ElementGone when only the
        label of a control went: the list never leaves out a control that lives."""
        elements: list[Element] = []
        for handle in handles:
            try:
                elements.append(self.snapshot(handle))
            except ElementGone:
                if self.ax.AXUIElementCopyAttributeValue(handle, "AXRole", None)[0] != AX_INVALID_ELEMENT:
                    raise
        return elements

    def _all_elements(self) -> list[Element]:
        return self._snapshots(self.walk())

    def _identified(self) -> list[Element]:
        return self._snapshots(handle for handle in self.walk() if self._walked(handle, "AXIdentifier"))

    def _menu_item(self, name: str) -> Element | None:
        for handle in self.walk():
            if self._walked(handle, "AXRole") == "AXMenuItem" and self._walked(handle, "AXTitle") == name:
                return self.snapshot(handle)
        return self._detached_menu_item(name)

    def _detached_menu_item(self, name: str) -> Element | None:
        """An item of a menu that no element of the app lists: `NSMenu.popUp(positioning:at:in:)` with no view, as the
        reference's "+" opens its menu, shows one only on the screen, so it is found by what lies at its window's
        middle."""
        for x, y in self._menu_middles():
            menu = self._menu_at(x, y)
            for item in (self._walked(menu, "AXChildren") or ()) if menu is not None else ():
                if self._walked(item, "AXTitle") == name:
                    return self.snapshot(item)
        return None

    def _menu_middles(self) -> list[tuple[float, float]]:
        windows = self.quartz.CGWindowListCopyWindowInfo(
            self.quartz.kCGWindowListOptionOnScreenOnly, self.quartz.kCGNullWindowID
        )
        bounds = [
            window["kCGWindowBounds"]
            for window in windows or ()
            if window["kCGWindowOwnerPID"] == self.pid and window["kCGWindowLayer"] == MENU_LAYER
        ]
        return [(box["X"] + box["Width"] / 2, box["Y"] + box["Height"] / 2) for box in bounds]

    def _menu_at(self, x: float, y: float) -> Any:
        error, handle = self.ax.AXUIElementCopyElementAtPosition(self.ax.AXUIElementCreateSystemWide(), x, y, None)
        if error != AX_SUCCESS:
            return None
        return next((node for node in self._ancestry(handle) if self._walked(node, "AXRole") == "AXMenu"), None)

    def _ancestry(self, handle: Any) -> Iterator[Any]:
        """`handle` and what holds it, up to the application or to an element that the app dropped."""
        for _ in range(MAX_DEPTH):
            if handle is None:
                return
            yield handle
            handle = self._walked(handle, "AXParent")

    def _menu_command(self, path: tuple[str, ...]) -> Element | None:
        """The command. One that reads as off is read again once its menu opened: SwiftUI turns an item on only then."""
        item = self._menu_bar_item(path)
        if item is not None and item.enabled is False and len(path) > 1:
            self._refresh_menu(path[0])
            return self._menu_bar_item(path)
        return item

    def _refresh_menu(self, title: str) -> None:
        self.activate()
        top = self._menu_bar_item((title,))
        if top is None:
            return
        self._press_element(top)
        errors = [
            self.ax.AXUIElementPerformAction(menu, "AXCancel")
            for menu in self.attribute(top.handle, "AXChildren") or ()
        ]
        self._wait(lambda: self._menu_closed(top), f"closed menu {title!r} (AXCancel gave AXError {errors})", None)

    def _menu_closed(self, item: Element) -> bool:
        """An open native menu has a window: the tree keeps a closed main menu, and never lists a detached one. The tree
        shows the state of a menu that the app draws in its own window, as ngterm does."""
        return not self._menu_middles() and not self._lists_menu_of(item)

    def _lists_menu_of(self, item: Element) -> bool:
        held = [handle for handle in self._ancestry(item.handle) if self._walked(handle, "AXRole") == "AXMenu"]
        return bool(held) and any(handle in held for handle in self.walk())

    def _menu_bar_item(self, path: tuple[str, ...]) -> Element | None:
        """Down the menu bar by title; each level's items sit under its one AXMenu child."""
        level = self.attribute(self.app, "AXMenuBar")
        for depth, title in enumerate(path):
            if level is None:
                return None
            children = self.attribute(level, "AXChildren") or ()
            found = next((child for child in children if self.attribute(child, "AXTitle") == title), None)
            if found is None:
                return None
            if depth == len(path) - 1:
                return self.snapshot(found)
            level = next(iter(self.attribute(found, "AXChildren") or ()), None)
        return None

    def _tab(self, name: str) -> Element | None:
        for handle in self.walk():
            if self._walked(handle, "AXRole") in TAB_ROLES and self._walked(handle, "AXTitle") == name:
                return self.snapshot(handle)
        return None

    def _press_element(self, element: Element) -> None:
        error = self.perform(element, "AXPress")
        if error not in (AX_SUCCESS, AX_CANNOT_COMPLETE):
            raise DriverError(f"AXPress on {element} failed: AXError {error}")

    def _text(self, element: Element) -> str:
        value = element.value
        return value if isinstance(value, str) else element.name or ""

    def _texts(self, element: Element) -> list[str]:
        texts: list[str] = []
        queue: deque[tuple[Any, int]] = deque([(element.handle, 0)])
        while queue:
            handle, depth = queue.popleft()
            text = self._text(self.snapshot(handle))
            if text:
                texts.append(text)
            if depth < MAX_DEPTH:
                queue.extend((child, depth + 1) for child in self.attribute(handle, "AXChildren") or ())
        return texts

    def _set_text(self, element: Element, text: str) -> None:
        error = self.ax.AXUIElementSetAttributeValue(element.handle, "AXValue", text)
        if error != AX_SUCCESS:
            raise DriverError(f"setting AXValue of {element} failed: AXError {error}")

    def _focus(self, element: Element) -> None:
        """Frontmost first: a field takes focus only in the key window."""
        self.activate()
        error = self.ax.AXUIElementSetAttributeValue(element.handle, "AXFocused", True)
        if error != AX_SUCCESS:
            raise DriverError(f"focusing {element} failed: AXError {error}")

    def _hover(self, element: Element) -> None:
        """A real pointer move through the HID tap, to the element's center: tracking areas ignore events posted to
        a pid. The app is made frontmost first, since hover tracking runs only in the key window."""
        origin = self._geometry(element, "AXPosition", self.ax.kAXValueCGPointType)
        size = self._geometry(element, "AXSize", self.ax.kAXValueCGSizeType)
        center = (origin.x + size.width / 2, origin.y + size.height / 2)
        self.activate()
        q = self.quartz
        for point in ((center[0] - 2, center[1]), center):
            self._post_pointer(q.CGEventCreateMouseEvent(None, q.kCGEventMouseMoved, point, 0))

    def _bounds(self, element: Element) -> tuple[float, float, float, float]:
        origin = self._geometry(element, "AXPosition", self.ax.kAXValueCGPointType, ReadFailed)
        size = self._geometry(element, "AXSize", self.ax.kAXValueCGSizeType, ReadFailed)
        return origin.x, origin.y, size.width, size.height

    def _post_pointer(self, event: Any) -> None:
        """The flags are set also when no modifier is held: a new event can take over those of the last one."""
        q = self.quartz
        q.CGEventSetFlags(event, self._held_flags)
        q.CGEventPost(q.kCGHIDEventTap, event)

    def _modifier(self, modifier: str, down: bool) -> None:
        """Held as the flags of the events that follow, with no key event of its own, as in `_post_chord`."""
        if down:
            self._held_flags |= FLAGS[modifier]
        else:
            self._held_flags &= ~FLAGS[modifier]

    def _pointer_move(self, x: float, y: float) -> None:
        self.activate()
        q = self.quartz
        kind = {"left": q.kCGEventLeftMouseDragged, "right": q.kCGEventRightMouseDragged}.get(
            self._held_button, q.kCGEventMouseMoved
        )
        button = q.kCGMouseButtonRight if self._held_button == "right" else q.kCGMouseButtonLeft
        self._post_pointer(q.CGEventCreateMouseEvent(None, kind, (x, y), button))
        self._pointer_position = (x, y)

    def _settle_pointer(self) -> None:
        """Comes onto the point from beside it and rests there, as a hand does: a web view can drop a press that comes
        in the same instant as the pointer."""
        x, y = self._pointer_position
        self._pointer_move(x - POINTER_APPROACH, y)
        time.sleep(POINTER_REST)
        self._pointer_move(x, y)
        time.sleep(POINTER_REST)

    def _mouse_button(self, button: str, down: bool, clicks: int) -> None:
        q = self.quartz
        if button == "left":
            kind = q.kCGEventLeftMouseDown if down else q.kCGEventLeftMouseUp
            number = q.kCGMouseButtonLeft
        else:
            kind = q.kCGEventRightMouseDown if down else q.kCGEventRightMouseUp
            number = q.kCGMouseButtonRight
        event = q.CGEventCreateMouseEvent(None, kind, self._pointer_position, number)
        q.CGEventSetIntegerValueField(event, q.kCGMouseEventClickState, clicks)
        self._post_pointer(event)
        self._held_button = button if down else None

    def _pointer_button(self, button: str, down: bool) -> None:
        self._mouse_button(button, down, 1)

    def _multi_click(self, button: str, count: int) -> None:
        for clicks in range(1, count + 1):
            self._mouse_button(button, True, clicks)
            self._mouse_button(button, False, clicks)

    def _wheel(self, dx: int, dy: int) -> None:
        q = self.quartz
        event = q.CGEventCreateScrollWheelEvent(None, q.kCGScrollEventUnitLine, 2, -dy, -dx)
        self._post_pointer(event)

    def _type_text(self, text: str) -> None:
        q = self.quartz
        # One Unicode scalar per pair avoids CGEvent's fixed-size string limit, including surrogate pairs.
        for char in text:
            length = len(char.encode("utf-16-le")) // 2
            for down in (True, False):
                event = q.CGEventCreateKeyboardEvent(None, 0, down)
                q.CGEventKeyboardSetUnicodeString(event, length, char)
                if self.post == "pid":
                    q.CGEventPostToPid(self.pid, event)
                else:
                    q.CGEventPost(q.kCGHIDEventTap, event)

    def _geometry(self, element: Element, name: str, kind: int, error_type: type[Exception] = DriverError) -> Any:
        value = self.attribute(element.handle, name)
        ok, unpacked = (False, None) if value is None else self.ax.AXValueGetValue(value, kind, None)
        if not ok:
            raise error_type(f"{element} has no {name}")
        return unpacked

    def _post_chord(self, chord: Chord) -> None:
        q = self.quartz
        flags = self._held_flags
        for modifier in chord.modifiers:
            flags |= FLAGS[modifier]
        for down in (True, False):
            event = q.CGEventCreateKeyboardEvent(None, KEY_CODES[chord.key], down)
            q.CGEventSetFlags(event, flags)
            if self.post == "pid":
                q.CGEventPostToPid(self.pid, event)
            else:
                q.CGEventPost(q.kCGHIDEventTap, event)


def _plain(value: Any) -> Any:
    """pyobjc hands NSString/NSNumber over as str/int/float subclasses; an AXValue struct or element as text."""
    if value is None or isinstance(value, bool):
        return value
    for kind in (str, int, float):
        if isinstance(value, kind):
            return kind(value)
    return str(value)
