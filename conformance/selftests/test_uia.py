"""UIA mappings and SendInput structures: no comtypes, no Windows."""

import ctypes
import subprocess
import sys
from types import SimpleNamespace

import pytest
from agterm_conformance.drivers import uia
from agterm_conformance.drivers.base import (
    NAMED_KEYS,
    PRINTABLE_KEYS,
    ROLES,
    Chord,
    DriverError,
    Element,
    TerminalText,
)


def test_lazy_import():
    result = subprocess.run(
        [sys.executable, "-c",
         "import sys; import agterm_conformance.drivers.uia; assert 'comtypes' not in sys.modules"],
        capture_output=True, text=True,
    )  # fmt: skip
    assert result.returncode == 0, result.stderr


def test_without_windows_or_comtypes_is_a_driver_error(monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")
    with pytest.raises(DriverError, match="runs on Windows"):
        uia.UiaDriver(1)
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setitem(sys.modules, "comtypes", None)
    with pytest.raises(DriverError, match="needs comtypes"):
        uia.UiaDriver(1)


def test_control_types_map_to_portable_roles():
    assert set(uia.CONTROL_TYPES.values()) <= ROLES
    assert uia.CONTROL_TYPES[50000] == "button"
    assert uia.CONTROL_TYPES[50002] == "checkbox"
    assert uia.CONTROL_TYPES[50004] == "text-field"
    assert uia.CONTROL_TYPES[50011] == "menu-item"
    assert uia.CONTROL_TYPES[50020] == "text"
    assert uia.CONTROL_TYPES[50032] == "window"


def _props(**named):
    ids = {
        "control_type": uia.CONTROL_TYPE, "name": uia.NAME, "id": uia.AUTOMATION_ID, "enabled": uia.IS_ENABLED,
        "value_available": uia.IS_VALUE_AVAILABLE, "value": uia.VALUE_VALUE, "read_only": uia.VALUE_IS_READ_ONLY,
        "toggle_available": uia.IS_TOGGLE_AVAILABLE, "toggle": uia.TOGGLE_STATE,
        "selection_available": uia.IS_SELECTION_ITEM_AVAILABLE, "selected": uia.SELECTION_ITEM_IS_SELECTED,
        "range_available": uia.IS_RANGE_VALUE_AVAILABLE, "range": uia.RANGE_VALUE_VALUE,
        "expand_available": uia.IS_EXPAND_COLLAPSE_AVAILABLE, "description": uia.FULL_DESCRIPTION,
    }  # fmt: skip
    return {ids[key]: value for key, value in named.items()}


@pytest.mark.parametrize(
    ("props", "expected"),
    [
        (_props(control_type=50000, id="add", name="Add", enabled=True), ("add", "button", "Add", None, True, None)),
        (_props(control_type=50000, id="menu", expand_available=True), ("menu", "menu-button", None, None, None, None)),
        (_props(control_type=50000, id="split-toggle", value_available=True, value="none", enabled=False),
         ("split-toggle", "button", None, "none", False, None)),
        (_props(control_type=50002, id="c", toggle_available=True, toggle=1), ("c", "checkbox", None, 1, None, None)),
        (_props(control_type=50002, id="c", toggle_available=True, toggle=0), ("c", "checkbox", None, 0, None, None)),
        (_props(control_type=50013, id="r", selection_available=True, selected=True),
         ("r", "radio", None, 1, None, None)),
        (_props(control_type=50004, id="f", value_available=True, value="typed"),
         ("f", "text-field", None, "typed", None, None)),
        (_props(control_type=50004, id="f", value_available=True, value="path", read_only=True),
         ("f", "text", None, "path", None, None)),
        (_props(control_type=50020, id="t", name="Hello"), ("t", "text", "Hello", "Hello", None, None)),
        (_props(control_type=50020, name="agterm", description="Attached from agterm"),
         (None, "text", "agterm", "agterm", None, "Attached from agterm")),
        (_props(control_type=50015, id="s", range_available=True, range=3.0), ("s", "slider", None, 3.0, None, None)),
        (_props(control_type=50025, id="", name=""), (None, "other", None, None, None, None)),
    ],
)
def test_snapshot_values_read_the_portable_vocabulary(props, expected):
    assert uia.snapshot_values(props) == expected


def test_plain_drops_the_not_supported_sentinel():
    assert uia.plain(object()) is None
    assert uia.plain([1, 2]) == (1, 2)
    assert uia.plain("x") == "x"


def test_every_chord_key_has_a_virtual_key():
    assert all(uia.virtual_key(key) for key in NAMED_KEYS | PRINTABLE_KEYS)
    assert uia.virtual_key("a") == 0x41
    assert uia.virtual_key("7") == 0x37
    assert uia.virtual_key("delete") == 0x08
    assert uia.virtual_key("forward-delete") == 0x2E
    assert uia.virtual_key(",") == 0xBC
    assert uia.virtual_key("f12") == 0x7B
    with pytest.raises(KeyError):
        uia.virtual_key("A")


def _keys(inputs):
    assert all(item.type == uia.INPUT_KEYBOARD for item in inputs)
    return [(item.ki.wVk, item.ki.wScan, item.ki.dwFlags) for item in inputs]


def test_input_structure_has_the_win32_layout():
    if ctypes.sizeof(ctypes.c_void_p) == 8:
        assert ctypes.sizeof(uia.INPUT) == 40
    else:
        assert ctypes.sizeof(uia.INPUT) == 28


def test_chord_presses_modifiers_around_the_key():
    up = uia.KEYEVENTF_KEYUP
    assert _keys(uia.chord_inputs(Chord("t", frozenset({"cmd", "shift"})))) == [
        (0x10, 0, 0), (0x11, 0, 0), (0x54, 0, 0), (0x54, 0, up), (0x11, 0, up), (0x10, 0, up),
    ]
    # cmd and ctrl are one Control
    assert len(uia.chord_inputs(Chord("a", frozenset({"cmd", "ctrl"})))) == 4
    ext = uia.KEYEVENTF_EXTENDEDKEY
    assert _keys(uia.chord_inputs(Chord("left"))) == [(0x25, 0, ext), (0x25, 0, ext | up)]


def test_text_is_unicode_code_units():
    down, up = uia.KEYEVENTF_UNICODE, uia.KEYEVENTF_UNICODE | uia.KEYEVENTF_KEYUP
    assert _keys(uia.text_inputs("A!é")) == [
        (0, ord("A"), down), (0, ord("A"), up), (0, ord("!"), down), (0, ord("!"), up),
        (0, 0xE9, down), (0, 0xE9, up),
    ]
    # outside the BMP: both surrogates, each down and up
    assert [scan for _, scan, _ in _keys(uia.text_inputs("😀"))] == [0xD83D, 0xD83D, 0xDE00, 0xDE00]


def test_absolute_normalizes_over_the_virtual_desktop():
    desk = (0, 0, 1025, 769)
    assert uia.absolute(0, 0, desk) == (0, 0)
    assert uia.absolute(1024, 768, desk) == (65535, 65535)
    assert uia.absolute(512, 384, desk) == (32768, 32768)
    # a monitor left of the primary moves the desktop's origin
    assert uia.absolute(-100, 0, (-100, 0, 201, 101)) == (0, 0)


class _User32:
    """user32 as the driver's input reaches it: SendInput records each event, the virtual desktop is fixed."""

    METRICS = {uia.SM_XVIRTUALSCREEN: 0, uia.SM_YVIRTUALSCREEN: 0, uia.SM_CXVIRTUALSCREEN: 1001,
               uia.SM_CYVIRTUALSCREEN: 1001}  # fmt: skip

    def __init__(self):
        self.sent = []

    def SendInput(self, count, array, size):  # noqa: N802 (user32's name)
        assert size == ctypes.sizeof(uia.INPUT)
        for item in array[:count]:
            assert item.type == uia.INPUT_MOUSE
            self.sent.append((item.mi.dwFlags, item.mi.dx, item.mi.dy))
        return count

    def GetSystemMetrics(self, index):  # noqa: N802
        return self.METRICS[index]

    def GetDoubleClickTime(self):  # noqa: N802
        return 700


def _bare_driver(**stubs):
    """A UiaDriver without UI Automation behind it: its own code with `stubs` in place of the tree reads."""
    driver = object.__new__(uia.UiaDriver)
    driver.pid, driver.timeout, driver.user32 = 1, 1.0, _User32()
    for name, stub in stubs.items():
        setattr(driver, name, stub)
    return driver


def test_a_held_modifier_goes_to_the_apps_window_and_comes_up_after_a_failure():
    activated, keys = [], []
    driver = _bare_driver(_key_window=lambda: 0x50, _activate=activated.append,
                          _send=lambda inputs: keys.extend((item.ki.wVk, item.ki.dwFlags) for item in inputs))
    with pytest.raises(RuntimeError), driver.holding("ctrl"):
        assert keys == [(0x11, 0)]
        raise RuntimeError
    assert keys == [(0x11, 0), (0x11, uia.KEYEVENTF_KEYUP)] and set(activated) == {0x50}


def test_a_held_modifier_comes_up_when_another_window_took_the_foreground():
    activated, keys = [], []
    driver = _bare_driver(_key_window=lambda: 0x50, _activate=activated.append,
                          _send=lambda inputs: keys.extend((item.ki.wVk, item.ki.dwFlags) for item in inputs))
    with driver.holding("ctrl"):
        driver._activate = lambda hwnd: pytest.fail("the release waits for the app's window")
    assert activated == [0x50] and keys[-1] == (0x11, uia.KEYEVENTF_KEYUP)


def test_a_modifier_held_in_front_leaves_the_foreground_where_it_is():
    keys = []
    driver = _bare_driver(_key_window=lambda: 0x50,
                          _activate=lambda hwnd: pytest.fail("a hold in front moves no foreground"),
                          _send=lambda inputs: keys.extend((item.ki.wVk, item.ki.dwFlags) for item in inputs))
    with pytest.raises(RuntimeError), driver.holding_in_front("alt"):
        assert keys == [(0x12, 0)]
        raise RuntimeError
    assert keys == [(0x12, 0), (0x12, uia.KEYEVENTF_KEYUP)]


def test_only_a_press_gives_the_app_the_foreground():
    activated, sent = [], []
    driver = _bare_driver(_key_window=lambda: 0x50, _activate=activated.append, _send=sent.append)
    driver.press_in_front("a")
    assert activated == [] and len(sent) == 1
    driver.press("a")
    assert activated == [0x50] and len(sent) == 2


def test_drag_moves_presses_steps_and_releases():
    driver = _bare_driver(_point=lambda target, offset: (100.0, 100.0))
    driver.drag_by("src", 100, 200, steps=2)
    desk = (0, 0, 1001, 1001)
    move = uia.MOUSEEVENTF_MOVE | uia.MOUSEEVENTF_ABSOLUTE | uia.MOUSEEVENTF_VIRTUALDESK
    assert driver.user32.sent == [
        (move, *uia.absolute(100, 100, desk)),
        (uia.MOUSEEVENTF_LEFTDOWN, 0, 0),
        (move, *uia.absolute(150, 200, desk)),
        (move, *uia.absolute(200, 300, desk)),
        (uia.MOUSEEVENTF_LEFTUP, 0, 0),
    ]
    assert uia.button_input("right", True).mi.dwFlags == uia.MOUSEEVENTF_RIGHTDOWN


def test_a_click_waits_out_the_systems_double_click_time_after_the_last_press(monkeypatch):
    from agterm_conformance.drivers import base
    slept = []
    monkeypatch.setattr(base.time, "monotonic", lambda: 50.0)
    monkeypatch.setattr(base.time, "sleep", slept.append)
    earlier = _bare_driver(_point=lambda target, offset: (100.0, 100.0))
    earlier.pid = 6
    earlier.mouse_click("row")
    later = _bare_driver(_point=lambda target, offset: (100.0, 100.0))
    later.pid = 6
    later.mouse_click("row")
    assert slept == [pytest.approx(0.7 + base.MULTI_CLICK_MARGIN)]


def _pointer_targeted(monkeypatch, foreground):
    slept, activated = [], []
    monkeypatch.setattr(uia.time, "sleep", slept.append)

    def activate(hwnd):
        activated.append(hwnd)
        return foreground != hwnd

    driver = _bare_driver(_activate=activate)
    driver._pointer_target(uia.Element("pane", "window", handle=uia.Node(None, (1,), {}, 0x50)))
    return activated, slept


def test_pointer_input_settles_after_the_foreground_moves(monkeypatch):
    """A wheel sent right after the driver took the foreground may never reach the window: pointer input waits."""
    assert _pointer_targeted(monkeypatch, foreground=0x70) == ([0x50], [uia.POINTER_SETTLE])


def test_pointer_input_goes_at_once_to_the_foreground_window(monkeypatch):
    assert _pointer_targeted(monkeypatch, foreground=0x50) == ([0x50], [])


def test_menu_reveals_each_item_before_the_pointer_reaches_it():
    """A scrolled menu may hold a submenu's trigger below its viewport: it is wheeled into view before the hover."""
    calls = []
    opened = ["app"]
    shown = []

    def menus(hwnd):
        assert hwnd == 7
        return set(shown)

    def click(button):
        calls.append(("click", button))
        shown.append(opened.pop(0))

    def reveal(scope, item):
        calls.append(("reveal", scope, item))
        return f"{item} in view"

    def hover(item):
        calls.append(("hover", item))
        shown.append(f"{item} submenu")

    button = uia.Node(element=object(), runtime_id=(1,), props={uia.AUTOMATION_ID: "app-menu-button"}, hwnd=7)
    driver = _bare_driver(
        _menu_path=None, _menu_depth=0, _menu_hwnd=0, _menu_scope=None, _menu_pending=None,
        _key_window=lambda: 7, _nodes=lambda: [button], snapshot=lambda node: "app-menu-button", _menus=menus,
        mouse_click=click, _scoped_menu_item=lambda scope, name: f"{scope}/{name}", _reveal=reveal, _hover=hover,
    )  # fmt: skip
    found = driver._menu_command(("File", "Open Recent", "Recent"))
    file_item = "app/File"
    recent_item = f"{file_item} in view submenu/Open Recent"
    assert calls == [
        ("click", "app-menu-button"),
        ("reveal", "app", file_item), ("hover", f"{file_item} in view"),
        ("reveal", f"{file_item} in view submenu", recent_item), ("hover", f"{recent_item} in view"),
        ("reveal", f"{recent_item} in view submenu", f"{recent_item} in view submenu/Recent"),
    ]  # fmt: skip
    assert found == f"{recent_item} in view submenu/Recent in view"


def test_wheel_ticks_are_notches_down_and_right_positive():
    inputs = uia.wheel_inputs(dx=-1, dy=2)
    deltas = [(item.mi.dwFlags, ctypes.c_int32(item.mi.mouseData).value) for item in inputs]
    assert deltas == [
        (uia.MOUSEEVENTF_WHEEL, -120), (uia.MOUSEEVENTF_WHEEL, -120), (uia.MOUSEEVENTF_HWHEEL, -120),
    ]


def test_nodes_compare_by_runtime_id():
    first = uia.Node(element=object(), runtime_id=(42, 1), props={}, hwnd=1)
    again = uia.Node(element=object(), runtime_id=(42, 1), props={}, hwnd=1)
    other = uia.Node(element=object(), runtime_id=(42, 2), props={}, hwnd=1, parent=first)
    assert first == again and hash(first) == hash(again)
    assert first != other
    assert list(other.ancestors()) == [first]


def test_texts_reads_the_container_and_its_descendants_only_leaving_out_blanks():
    def node(rid, text, parent=None):
        return uia.Node(element=text, runtime_id=(rid,), props={}, hwnd=1, parent=parent)

    container = node(1, "")
    child = node(2, "Disconnected: box.", container)
    grandchild = node(3, "Retrying.", child)
    blank = node(4, "", container)
    outside = node(5, "elsewhere")
    nodes = [outside, container, child, blank, grandchild]
    driver = _bare_driver(_nodes=lambda: nodes, snapshot=lambda n: Element(None, "text", value=n.element))
    assert driver._texts(Element("remote-connection", "group", handle=container)) == [
        "Disconnected: box.",
        "Retrying.",
    ]


class _TextRange:
    """A UIA text range over `content`, whose unit is a character."""

    def __init__(self, content, start, end):
        self.content, self.start, self.end = content, start, end

    def Clone(self):  # noqa: N802
        return _TextRange(self.content, self.start, self.end)

    def MoveEndpointByRange(self, endpoint, other, other_endpoint):  # noqa: N802
        assert (endpoint, other_endpoint) == (uia.TEXT_ENDPOINT_END, uia.TEXT_ENDPOINT_END)
        self.end = other.end

    def GetText(self, length):  # noqa: N802
        assert length == -1
        return self.content[self.start : self.end]


@pytest.mark.parametrize(("chosen", "caret", "selected"), [((6, 6), (1, 2), ""), ((4, 6), (1, 2), "日本")])
def test_the_terminal_text_is_lines_a_caret_and_the_selected_text(chosen, caret, selected):
    content = "one\n日本 two\n"
    pattern = SimpleNamespace(
        DocumentRange=_TextRange(content, 0, len(content)),
        GetSelection=lambda: SimpleNamespace(Length=1, GetElement=lambda index: _TextRange(content, *chosen)),
    )
    node = SimpleNamespace(GetCurrentPattern=lambda _: SimpleNamespace(QueryInterface=lambda interface: pattern))
    terminal = Element(None, "text-field", "Terminal", handle=SimpleNamespace(element=node))
    driver = _bare_driver(
        uia=SimpleNamespace(IUIAutomationTextPattern=object()), timeout=0.05, _com_error=OSError,
        _all_elements=lambda: [terminal],
    )  # fmt: skip
    assert driver.terminal_text() == TerminalText(["one", "日本 two", ""], caret, selected)


class _Element:
    """A UIA element whose cached subtree is itself alone."""

    def __init__(self, props):
        self.props = props

    def BuildUpdatedCache(self, request):  # noqa: N802 (UIA's name)
        return self

    def GetCachedPropertyValue(self, prop):  # noqa: N802
        return self.props.get(prop)

    def GetCachedChildren(self):  # noqa: N802
        return None


class _Desktop:
    """UI Automation where a stalled window of another process holds a search of the desktop's children: after
    UIA's minute it answers with no window at all. Opening a window by its handle asks that window alone."""

    def __init__(self, windows):
        self.windows = windows

    def GetRootElement(self):  # noqa: N802
        return self

    def FindAllBuildCache(self, scope, condition, request):  # noqa: N802
        return None

    def ElementFromHandle(self, hwnd):  # noqa: N802
        return self.windows[hwnd]


class _Windows(_User32):
    """user32's top-level windows: (hwnd, pid, visible) in z-order."""

    def __init__(self, listed, foreground):
        super().__init__()
        self.listed, self.foreground = listed, foreground

    def EnumWindows(self, callback, lparam):  # noqa: N802
        for hwnd, _, _ in self.listed:
            if not callback(hwnd, lparam):
                break
        return True

    def GetWindowThreadProcessId(self, hwnd, pid):  # noqa: N802
        pid._obj.value = next(owner for listed, owner, _ in self.listed if listed == hwnd)
        return 1

    def IsWindowVisible(self, hwnd):  # noqa: N802
        return next(visible for listed, _, visible in self.listed if listed == hwnd)

    def GetForegroundWindow(self):  # noqa: N802
        return self.foreground


def test_the_app_windows_read_while_another_process_stalls_the_desktop_search():
    """Another app's window that stalls UIA (as on a runner right after a title bar drag) does not hide the app's
    own windows: the driver reads them, foreground first, and no window of another process and no hidden one."""
    window = {uia.RUNTIME_ID: (42, 0x30), uia.CONTROL_TYPE: 50032, uia.NAME: "home"}
    popup = {uia.RUNTIME_ID: (42, 0x40), uia.CONTROL_TYPE: 50009, uia.NAME: "System"}
    driver = _bare_driver(_com_error=OSError, _request=None, _windows_request=None, _pid_condition=None,
                          automation=_Desktop({0x30: _Element(window), 0x40: _Element(popup)}))  # fmt: skip
    driver.user32 = _Windows([(0x10, 2, True), (0x20, 1, False), (0x30, 1, True), (0x40, 1, True)], foreground=0x40)
    assert [hwnd for _, hwnd in driver._windows()] == [0x40, 0x30]
    found = driver.window(timeout=0.2)
    assert (found.role, found.name, found.handle.hwnd) == ("window", "home", 0x30)


def test_a_menu_command_returns_once_its_menu_is_closed():
    """Invoke only queues the app's action, and the menu takes the keys while it stays open: `menu` returns once the
    menu that held the command is gone, so text typed next reaches the app."""
    menu = uia.Node(element=object(), runtime_id=(1,), props={uia.CONTROL_TYPE: uia.MENU_CONTROL_TYPE}, hwnd=7)
    item = uia.Node(element=object(), runtime_id=(2,), props={uia.CONTROL_TYPE: uia.MENU_ITEM_CONTROL_TYPE}, hwnd=7,
                    parent=menu)  # fmt: skip
    trees = [[menu, item], [menu, item], []]
    pressed = []
    driver = _bare_driver(_menu_command=lambda path: uia.Element(None, "menu-item", "Open", handle=item),
                          _press_element=lambda element: pressed.append(element.name),
                          _nodes=lambda: trees.pop(0) if len(trees) > 1 else trees[0])  # fmt: skip
    driver.menu("File", "Open")
    assert pressed == ["Open"]
    assert trees == [[]], "menu returned while the menu was still open"
