import re
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from agterm_conformance.drivers import ax
from agterm_conformance.drivers import base as drivers
from agterm_conformance.drivers.base import (
    Chord,
    Driver,
    DriverError,
    Element,
    ElementNotFound,
    NoDriver,
    ReadFailed,
    UiIds,
    UnknownUiId,
    driver_class,
    driver_name,
    make_driver,
    parse_chord,
)
from agterm_conformance.drivers.palette import first_row_reads
from agterm_conformance.wait import WaitTimeout
from upstream_adapter import UpstreamVocabularyAdapter

IDS = UiIds(
    [
        "add-session",
        "ask-button-{choice}",
        "settings-status-{status}",
        "settings-status-shape-{status}",
        "settings-status-reset",
        "pane-lead-cover-{pane}",
        "htmlOverlay.back",
        "palette-item-{item}",
    ]
)


class FakeDriver(Driver):
    name = "fake"

    def __init__(self, elements: list[Element], **kwargs: Any) -> None:
        super().__init__(4242, IDS, timeout=0.2, **kwargs)
        self.elements = elements
        self.menu_items: list[Element] = []
        self.menu_bar: dict[tuple[str, ...], Element] = {}
        self.tabs: list[Element] = []
        self.pressed: list[Element] = []
        self.posted: list[Chord] = []
        self.typed: list[tuple[Element, str]] = []
        self.hovered: list[Element] = []
        self.focused: list[Element] = []
        self.events = []
        self.bounds = (10, 20, 100, 40)
        self.polls = 0

    def _elements(self, ui_id: str) -> list[Element]:
        self.polls += 1
        return [element for element in self.elements if element.ui_id == ui_id]

    def _identified(self) -> list[Element]:
        return [element for element in self.elements if element.ui_id]

    def _menu_item(self, name: str) -> Element | None:
        return next((item for item in self.menu_items if item.name == name), None)

    def _menu_command(self, path: tuple[str, ...]) -> Element | None:
        return self.menu_bar.get(path)

    def _tab(self, name: str) -> Element | None:
        return next((tab for tab in self.tabs if tab.name == name), None)

    def _live(self, element: Element) -> bool:
        return element.handle is None or any(element.handle == el.handle for el in self.elements)

    def _press_element(self, element: Element) -> None:
        self.pressed.append(element)

    def _text(self, element: Element) -> str:
        return str(element.value)

    def _post_chord(self, chord: Chord) -> None:
        self.posted.append(chord)

    def _set_text(self, element: Element, text: str) -> None:
        self.typed.append((element, text))

    def _hover(self, element: Element) -> None:
        self.hovered.append(element)

    def _focus(self, element: Element) -> None:
        self.focused.append(element)

    def _all_elements(self):
        return self.elements + self.menu_items + self.tabs

    def _bounds(self, element):
        return self.bounds

    def _pointer_move(self, x, y):
        self.events.append(("move", x, y))

    def _pointer_button(self, button, down):
        self.events.append((button, down))

    def _wheel(self, dx, dy):
        self.events.append(("wheel", dx, dy))

    def _type_text(self, text):
        self.events.append(("text", text))


# -- ids and templates


@pytest.mark.parametrize(
    ("ui_id", "key"),
    [
        ("add-session", "add-session"),
        ("ask-button-Yes", "ask-button-{choice}"),
        ("ask-button-Not now", "ask-button-{choice}"),
        ("settings-status-shape-idle", "settings-status-shape-{status}"),
        ("settings-status-idle", "settings-status-{status}"),
        ("settings-status-reset", "settings-status-reset"),
        ("htmlOverlay.back", "htmlOverlay.back"),
    ],
)
def test_key_for_maps_an_id_to_its_entry(ui_id: str, key: str) -> None:
    assert IDS.key_for(ui_id) == key


@pytest.mark.parametrize("ui_id", ["add-sessions", "ask-button-", "pane-lead-cover-{pane}", "htmlOverlayXback", ""])
def test_key_for_refuses_what_is_not_cataloged(ui_id: str) -> None:
    with pytest.raises(UnknownUiId):
        IDS.key_for(ui_id)


def test_expand_fills_every_placeholder() -> None:
    assert IDS.expand("ask-button-{choice}", choice="Yes") == "ask-button-Yes"
    assert IDS.expand("add-session") == "add-session"
    assert IDS.key_for(IDS.expand("pane-lead-cover-{pane}", pane="p1")) == "pane-lead-cover-{pane}"


@pytest.mark.parametrize(
    ("template", "values", "error", "message"),
    [
        ("ask-title", {}, UnknownUiId, "not in ui-ids.yaml"),
        ("ask-button-{choice}", {}, ValueError, "no value for choice"),
        ("ask-button-{choice}", {"choice": "Yes", "pane": "p"}, ValueError, "no placeholder pane"),
        ("add-session", {"choice": "Yes"}, ValueError, "no placeholder choice"),
        ("ask-button-{choice}", {"choice": ""}, ValueError, "non-empty string"),
        ("ask-button-{choice}", {"choice": 1}, ValueError, "non-empty string"),
    ],
)
def test_expand_refuses(template: str, values: dict[str, Any], error: type[Exception], message: str) -> None:
    with pytest.raises(error, match=message):
        IDS.expand(template, **values)


def test_the_committed_ui_ids_load_with_manual_ids_and_templates() -> None:
    ids = UiIds.load()
    assert {"add-session", "session-row", "htmlOverlay.close", "settings-interface-{element}"} <= ids.keys
    assert ids.key_for("settings-interface-sidebar") == "settings-interface-{element}"
    assert ids.key_for("settings-status-shape-working") == "settings-status-shape-{status}"


# -- chords


@pytest.mark.parametrize(
    ("spec", "chord"),
    [
        ("a", Chord("a")),
        ("return", Chord("return")),
        ("cmd+shift+t", Chord("t", frozenset({"cmd", "shift"}))),
        ("option+command+up", Chord("up", frozenset({"alt", "cmd"}))),
        ("ctrl+/", Chord("/", frozenset({"ctrl"}))),
        ("f12", Chord("f12")),
    ],
)
def test_parse_chord(spec: str, chord: Chord) -> None:
    assert parse_chord(spec) == chord


@pytest.mark.parametrize("spec", ["", "+", "cmd+", "hyper+a", "A", "cmd+shift", "ab", "f13", "é"])
def test_parse_chord_refuses(spec: str) -> None:
    with pytest.raises(ValueError, match="bad chord"):
        parse_chord(spec)


def test_ax_has_a_key_code_for_every_key_and_a_portable_name_for_every_role() -> None:
    assert drivers.NAMED_KEYS | drivers.PRINTABLE_KEYS <= ax.KEY_CODES.keys()
    assert set(ax.ROLES.values()) <= drivers.ROLES
    assert set(ax.FLAGS) == set(drivers.MODIFIERS.values())


@pytest.mark.parametrize(
    ("value", "plain"),
    [(None, None), (True, True), (3, 3), (0.5, 0.5), ("x", "x"), (b"raw", "b'raw'")],
)
def test_ax_values_become_plain_python(value: Any, plain: Any) -> None:
    assert ax._plain(value) == plain and type(ax._plain(value)) is type(plain)


# -- the driver interface


def test_find_returns_the_first_element_matching_id_and_attributes() -> None:
    menu = Element("add-session", "menu-button", "Add session")
    button = Element("add-session", "button", "Add session", enabled=True)
    driver = FakeDriver([menu, button])
    assert driver.find("add-session") is menu
    assert driver.find("add-session", role="button", enabled=True) is button


def test_find_waits_for_the_element() -> None:
    late = Element("ask-button-Yes", "button", "Yes")
    driver = FakeDriver([])

    def appear(ui_id: str) -> list[Element]:
        driver.polls += 1
        return [late] if driver.polls >= 3 else []

    driver._elements = appear  # type: ignore[method-assign]
    assert driver.find("ask-button-Yes") is late


def test_find_times_out_with_a_diagnosis() -> None:
    driver = FakeDriver([Element("add-session", "button")])
    with pytest.raises(ElementNotFound, match=r"no add-session \{'role': 'menu-button'\} in pid 4242"):
        driver.find("add-session", timeout=0.1, role="menu-button")


@pytest.mark.parametrize(
    ("ui_id", "attrs", "error", "message"),
    [
        ("session-row", {}, UnknownUiId, "session-row"),
        ("add-session", {"title": "x"}, ValueError, "unknown attribute title"),
        ("add-session", {"role": "AXButton"}, ValueError, "unknown role"),
    ],
)
def test_find_refuses_bad_queries_before_polling(
    ui_id: str, attrs: dict[str, Any], error: type[Exception], message: str
) -> None:
    driver = FakeDriver([])
    with pytest.raises(error, match=message):
        driver.find(ui_id, **attrs)
    assert driver.polls == 0


def test_click_and_text_resolve_an_id_or_take_an_element() -> None:
    element = Element("add-session", "button", value="label")
    driver = FakeDriver([element])
    driver.click("add-session")
    driver.click(element)
    assert driver.pressed == [element, element]
    assert driver.text("add-session") == "label"


def test_click_presses_the_live_element_behind_a_stale_snapshot() -> None:
    old = Element("add-session", "button", "New Session", handle="old")
    new = Element("add-session", "button", "New Session", handle="new")
    driver = FakeDriver([old, new])
    driver.click(old)
    driver.elements = [new]
    driver.click(old)
    assert [element.handle for element in driver.pressed] == ["old", "new"]
    assert driver.frame(old) == (10, 20, 100, 40), "the press and the frame take one element"
    driver.elements = []
    with pytest.raises(ElementNotFound):
        driver.click(old)
    assert len(driver.pressed) == 2


def test_texts_resolve_an_id_and_leave_out_blanks() -> None:
    shown = Element("add-session", "group", value="Disconnected: box. Retrying.")
    blank = Element("session-row", "group", value="")
    driver = FakeDriver([shown, blank])
    assert driver.texts("add-session") == ["Disconnected: box. Retrying."]
    assert driver.texts(blank) == []


def test_set_text_hover_and_focus_resolve_an_id_or_take_an_element() -> None:
    field = Element("add-session", "text-field")
    driver = FakeDriver([field])
    driver.set_text("add-session", "needle")
    driver.hover(field)
    driver.focus("add-session")
    assert driver.typed == [(field, "needle")] and driver.hovered == driver.focused == [field]


def test_press_validates_every_chord_before_posting_any() -> None:
    driver = FakeDriver([])
    with pytest.raises(ValueError, match="bad chord"):
        driver.press("a", "nope")
    assert driver.posted == []
    driver.press("a", "cmd+n")
    assert driver.posted == [Chord("a"), Chord("n", frozenset({"cmd"}))]


def test_menu_item_waits_by_title() -> None:
    driver = FakeDriver([])
    item = Element(None, "menu-item", "New Session")
    driver.menu_items = [item]
    assert driver.menu_item("New Session") is item
    with pytest.raises(ElementNotFound, match="menu item 'Open'"):
        driver.menu_item("Open", timeout=0.1)


def test_choose_presses_an_item_by_title_or_the_found_one_and_waits_for_its_menu_to_close(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    found = Element(None, "menu-item", "Disabled", handle="found")
    driver = FakeDriver([found])
    driver.menu_items = [Element(None, "menu-item", "Disabled", handle="open menu")]
    polls: list[Element] = []

    def closed(item: Element) -> bool:
        polls.append(item)
        return len(polls) > 2

    monkeypatch.setattr(driver, "_menu_closed", closed)
    driver.choose(found)
    assert [e.handle for e in driver.pressed] == ["found"]
    assert [e.handle for e in polls] == ["found"] * 3
    driver.choose("Disabled")
    assert driver.pressed[-1] is driver.menu_items[0]
    monkeypatch.setattr(driver, "_menu_closed", lambda item: False)
    with pytest.raises(ElementNotFound, match="closed menu of 'Disabled'"):
        driver.choose(found, timeout=0.1)


def test_choose_presses_the_live_item_behind_a_dropped_one(monkeypatch: pytest.MonkeyPatch) -> None:
    driver = FakeDriver([])
    dropped = Element(None, "menu-item", "Disabled", handle="dropped")
    live = Element(None, "menu-item", "Disabled", handle="live")
    driver.menu_items = [live]
    monkeypatch.setattr(driver, "_live", lambda element: element.handle != "dropped")
    closed: list[Element] = []
    monkeypatch.setattr(driver, "_menu_closed", lambda item: closed.append(item) or True)
    driver.choose(dropped)
    assert [e.handle for e in driver.pressed] == [e.handle for e in closed] == ["live"]


def test_dismiss_presses_escape_and_waits_for_the_menu_to_close(monkeypatch: pytest.MonkeyPatch) -> None:
    driver = FakeDriver([])
    item = Element(None, "menu-item", "Command Prompt", handle="open menu")
    driver.menu_items = [item]
    polls: list[Element] = []
    monkeypatch.setattr(driver, "_menu_closed", lambda shown: polls.append(shown) or len(polls) > 1)
    driver.dismiss("Command Prompt")
    assert driver.posted == [Chord("escape")] and polls == [item, item] and driver.pressed == []
    monkeypatch.setattr(driver, "_menu_closed", lambda shown: False)
    with pytest.raises(ElementNotFound, match="closed menu of 'Command Prompt'"):
        driver.dismiss(item, timeout=0.1)


def test_menu_presses_the_command_at_the_end_of_its_path() -> None:
    driver = FakeDriver([])
    find = Element(None, "menu-item", "Find…")
    driver.menu_bar = {("View", "Find…"): find}
    driver.menu("View", "Find…")
    assert driver.pressed == [find]
    with pytest.raises(ElementNotFound, match="menu command 'Edit > Find…'"):
        driver.menu("Edit", "Find…", timeout=0.1)
    with pytest.raises(ValueError, match="needs a path"):
        driver.menu()


def test_tab_waits_by_title() -> None:
    driver = FakeDriver([])
    general = Element(None, "button", "General")
    driver.tabs = [general]
    assert driver.tab("General") is general
    with pytest.raises(ElementNotFound, match="tab 'Interface'"):
        driver.tab("Interface", timeout=0.1)


def test_all_lists_every_element_of_an_id_without_waiting() -> None:
    rows = [Element("add-session", "button", value=str(n)) for n in range(3)]
    driver = FakeDriver([*rows, Element("htmlOverlay.back", "button")])
    assert driver.all("add-session") == rows
    assert driver.all("ask-button-No") == []
    with pytest.raises(UnknownUiId):
        driver.all("session-row")


def test_a_miss_lists_what_carries_an_identifier() -> None:
    driver = FakeDriver(
        [Element("add-session", "popup", "Add session"), Element("htmlOverlay.back", "button", enabled=False)]
    )
    with pytest.raises(
        ElementNotFound,
        match=r"identified now: add-session\(popup name='Add session'\), htmlOverlay.back\(button disabled\)$",
    ):
        driver.find("ask-button-Yes", timeout=0.1)


def test_a_miss_says_when_the_inventory_could_not_be_read() -> None:
    driver = FakeDriver([])

    def unread() -> list[Element]:
        raise ReadFailed("AXError -25204")

    driver._identified = unread  # type: ignore[method-assign]
    with pytest.raises(ElementNotFound, match="inventory unread: AXError -25204"):
        driver.find("add-session", timeout=0.1)


def test_absent_waits_until_no_element_carries_the_id() -> None:
    driver = FakeDriver([Element("add-session", "button")])
    driver.absent("htmlOverlay.back")
    with pytest.raises(AssertionError, match="fake: add-session still present in pid 4242"):
        driver.absent("add-session", timeout=0.1)


class FakeAx:
    """ApplicationServices and Quartz for one app whose AXChildren answers each read with the next queued AXError.

    The child also answers `shown` (its own display attributes), and `label`, a text it names by AXTitleUIElement.
    """

    kCGWindowListOptionOnScreenOnly = 1
    kCGNullWindowID = 0

    def __init__(
        self,
        children_errors: list[int],
        child_error: int = ax.AX_SUCCESS,
        failing: frozenset[str] = frozenset(),
        shown: dict[str, Any] | None = None,
        label: dict[str, Any] | None = None,
    ) -> None:
        self.app, self.dialog, self.label = object(), object(), object()
        self.children_errors = children_errors
        self.child_error = child_error
        self.failing = failing
        self.shown = dict(shown or {})
        self.label_attributes = label
        if label is not None:
            self.shown["AXTitleUIElement"] = self.label

    def AXIsProcessTrusted(self) -> bool:
        return True

    def AXUIElementCreateApplication(self, pid: int) -> object:
        return self.app

    def AXUIElementSetMessagingTimeout(self, handle: object, seconds: float) -> int:
        return ax.AX_SUCCESS

    def CGWindowListCopyWindowInfo(self, option: int, window: int) -> list[dict[str, Any]]:
        return []

    def AXUIElementCopyAttributeValue(self, handle: object, name: str, out: None) -> tuple[int, Any]:
        if handle is self.app:
            if name != "AXChildren":
                return ax.AX_ATTRIBUTE_UNSUPPORTED, None
            error = self.children_errors.pop(0) if self.children_errors else ax.AX_SUCCESS
            return error, [self.dialog] if error == ax.AX_SUCCESS else None
        if handle is self.label:
            value = (self.label_attributes or {}).get(name)
            return (ax.AX_SUCCESS, value) if value is not None else (ax.AX_NO_VALUE, None)
        if self.child_error != ax.AX_SUCCESS:
            return self.child_error, None
        if name in self.failing:
            return ax.AX_FAILURE, None
        if name in self.shown:
            return ax.AX_SUCCESS, self.shown[name]
        return {"AXIdentifier": (ax.AX_SUCCESS, "add-session"), "AXRole": (ax.AX_SUCCESS, "AXButton")}.get(
            name, (ax.AX_NO_VALUE, None)
        )


class ActivatingAx(FakeAx):
    """An app that reads frontmost only after `reads_until_front` reads once it was asked to be frontmost."""

    def __init__(self, front: bool, reads_until_front: int, failed_reads: int = 0) -> None:
        super().__init__([])
        self.front, self.reads_until_front, self.sets = front, reads_until_front, 0
        self.failed_reads = failed_reads

    def AXUIElementSetAttributeValue(self, handle: object, name: str, value: Any) -> int:
        assert (handle, name, value) == (self.app, "AXFrontmost", True)
        self.sets += 1
        return ax.AX_SUCCESS

    def AXUIElementCopyAttributeValue(self, handle: object, name: str, out: None) -> tuple[int, Any]:
        if handle is not self.app or name != "AXFrontmost":
            return super().AXUIElementCopyAttributeValue(handle, name, out)
        if self.failed_reads:
            self.failed_reads -= 1
            return ax.AX_CANNOT_COMPLETE, None
        if self.sets and not self.front:
            self.reads_until_front -= 1
            self.front = self.reads_until_front <= 0
        return ax.AX_SUCCESS, self.front


def test_ax_activate_returns_only_once_the_app_reads_frontmost(monkeypatch: pytest.MonkeyPatch) -> None:
    bindings = ActivatingAx(front=False, reads_until_front=3)
    fake_ax_driver(monkeypatch, bindings).activate()
    assert (bindings.sets, bindings.front) == (1, True)


def test_ax_activate_leaves_a_frontmost_app_alone(monkeypatch: pytest.MonkeyPatch) -> None:
    bindings = ActivatingAx(front=True, reads_until_front=0)
    fake_ax_driver(monkeypatch, bindings).activate()
    assert bindings.sets == 0


def test_ax_activate_times_out_when_the_app_never_comes_to_the_front(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ax, "ACTIVATE_TIMEOUT", 0.2)
    bindings = ActivatingAx(front=False, reads_until_front=10**9)
    with pytest.raises(WaitTimeout, match="pid 4242 frontmost"):
        fake_ax_driver(monkeypatch, bindings).activate()
    assert bindings.sets == 1


def test_ax_activate_reads_again_after_a_read_the_app_did_not_answer(monkeypatch: pytest.MonkeyPatch) -> None:
    bindings = ActivatingAx(front=False, reads_until_front=1, failed_reads=2)
    fake_ax_driver(monkeypatch, bindings).activate()
    assert (bindings.sets, bindings.front) == (1, True)


def fake_ax_driver(monkeypatch: pytest.MonkeyPatch, bindings: FakeAx) -> ax.AxDriver:
    monkeypatch.setattr(ax, "_bindings", lambda: (bindings, bindings))
    return ax.AxDriver(4242, IDS, timeout=0.2)


def test_ax_absent_never_accepts_a_read_the_app_did_not_answer(monkeypatch: pytest.MonkeyPatch) -> None:
    driver = fake_ax_driver(monkeypatch, FakeAx([ax.AX_CANNOT_COMPLETE] * 1000))
    with pytest.raises(AssertionError, match="still present.*AXChildren in pid 4242 failed: AXError -25204"):
        driver.absent("add-session", timeout=0.1)
    with pytest.raises(ReadFailed):
        driver.attribute(driver.app, "AXChildren")


def test_ax_retries_a_failed_read(monkeypatch: pytest.MonkeyPatch) -> None:
    bindings = FakeAx([ax.AX_CANNOT_COMPLETE, ax.AX_CANNOT_COMPLETE])
    element = fake_ax_driver(monkeypatch, bindings).find("add-session")
    assert (element.ui_id, element.role, element.name) == ("add-session", "button", None)
    assert bindings.children_errors == []


def test_ax_treats_a_vanished_child_as_absent_but_not_a_vanished_app(monkeypatch: pytest.MonkeyPatch) -> None:
    fake_ax_driver(monkeypatch, FakeAx([], child_error=ax.AX_INVALID_ELEMENT)).absent("add-session")
    driver = fake_ax_driver(monkeypatch, FakeAx([ax.AX_INVALID_ELEMENT] * 1000))
    with pytest.raises(AssertionError, match="still present.*AXError -25202"):
        driver.absent("add-session", timeout=0.1)


class VanishingAx(FakeAx):
    """The app drops `gone` (the control, the label it links, "both", or with "app" everything) after `gone_after` reads
    of it. A sibling after the control lives on. With `replaced`, the tree then lists a new control in its place."""

    def __init__(self, gone: str, gone_after: int, replaced: bool = False, **attributes: Any) -> None:
        super().__init__([], **attributes)
        self.sibling = object()
        self.gone = {
            "both": (self.dialog, self.label),
            "app": (self.app, self.dialog, self.label, self.sibling),
        }.get(gone) or (getattr(self, gone),)
        self.reads_left = gone_after
        self.replacement = object() if replaced else self.dialog

    def AXUIElementCopyAttributeValue(self, handle: object, name: str, out: None) -> tuple[int, Any]:
        if handle in self.gone:
            if self.reads_left == 0:
                return ax.AX_INVALID_ELEMENT, None
            self.reads_left -= 1
        if handle is self.app and name == "AXChildren":
            return ax.AX_SUCCESS, [self.dialog if self.reads_left else self.replacement, self.sibling]
        if handle is self.sibling:
            role = self.shown.get("AXRole", "AXButton")
            value = {"AXIdentifier": "sibling", "AXRole": role, "AXTitle": "Sibling"}.get(name)
            return (ax.AX_SUCCESS, value) if value is not None else (ax.AX_NO_VALUE, None)
        return super().AXUIElementCopyAttributeValue(handle, name, out)


SHOWN = {"AXTitle": "Add session", "AXValue": "1", "AXEnabled": True, "AXHelp": "Opens a session"}
WHOLE = Element("add-session", "button", "Add session", "1", True, description="Opens a session")


def outcomes_by_reads(monkeypatch: pytest.MonkeyPatch, read: Any, gone: str = "dialog", **attributes: Any) -> list[Any]:
    """What `read(driver)` gives when the element goes after 0, 1, 2... reads, up to one that outlives the read."""
    outcomes: list[Any] = []
    for gone_after in range(50):
        bindings = VanishingAx(gone, gone_after, **attributes)
        try:
            outcomes.append(read(fake_ax_driver(monkeypatch, bindings)))
        except ReadFailed:
            outcomes.append("retry")
        if bindings.reads_left:
            return outcomes
    raise AssertionError("the read never ends")


@pytest.mark.parametrize(("replaced", "dropped"), [(False, []), (True, [WHOLE])])
def test_ax_all_reads_the_tree_again_when_an_element_is_dropped_while_it_is_read(
    monkeypatch: pytest.MonkeyPatch, replaced: bool, dropped: list[Element]
) -> None:
    outcomes = outcomes_by_reads(monkeypatch, lambda driver: driver.all("add-session"), shown=SHOWN, replaced=replaced)
    assert outcomes[0] == dropped
    assert outcomes[-1] == [WHOLE]
    assert all(outcome in (dropped, [WHOLE]) for outcome in outcomes), outcomes


@pytest.mark.parametrize("read", [ax.AxDriver.tree_dump, lambda driver: driver.all("add-session")])
def test_ax_a_walk_that_the_app_does_not_outlive_is_never_a_whole_tree(
    monkeypatch: pytest.MonkeyPatch, read: Any
) -> None:
    outcomes = outcomes_by_reads(monkeypatch, read, gone="app", shown=SHOWN)
    assert outcomes[0] == "retry"
    assert all(outcome in ("retry", outcomes[-1]) for outcome in outcomes), outcomes


def test_ax_a_dropped_title_element_is_retryable_not_a_control_without_a_name(monkeypatch: pytest.MonkeyPatch) -> None:
    def names(driver: ax.AxDriver) -> list[str | None]:
        return [element.name for element in driver.all("add-session")]

    label = {"AXTitle": "Confirm before quitting"}
    outcomes = outcomes_by_reads(monkeypatch, names, gone="label", label=label)
    assert outcomes[0] == "retry"
    assert all(outcome in ("retry", ["Confirm before quitting"]) for outcome in outcomes), outcomes
    assert outcomes[-1] == ["Confirm before quitting"]


def test_ax_texts_of_a_dropped_element_are_retryable_not_empty(monkeypatch: pytest.MonkeyPatch) -> None:
    def texts(driver: ax.AxDriver) -> list[str]:
        return driver.texts(Element("add-session", "button", handle=driver.ax.dialog))

    outcomes = outcomes_by_reads(monkeypatch, texts, shown=SHOWN)
    assert set(map(str, outcomes)) == {"retry", "['1']"}


@pytest.mark.parametrize(("role", "search"), [("AXMenuItem", "menu_item"), ("AXButton", "tab")])
def test_ax_a_search_by_title_passes_a_dropped_element(monkeypatch: pytest.MonkeyPatch, role: str, search: str) -> None:
    def found(driver: ax.AxDriver) -> str | None:
        return getattr(driver, search)("Sibling").ui_id

    outcomes = outcomes_by_reads(monkeypatch, found, shown={**SHOWN, "AXRole": role})
    assert set(outcomes) == {"sibling"}


class DetachedMenuAx(FakeAx):
    """An app whose open menu no element lists: only a hit test at its window's middle finds one of its two items."""

    def __init__(self, layer: int = ax.MENU_LAYER, pid: int = 4242) -> None:
        super().__init__([])
        self.layer, self.owner = layer, pid
        self.system, self.menu, self.items = object(), object(), {object(): "New Session", object(): "Open Directory…"}

    def CGWindowListCopyWindowInfo(self, option: int, window: int) -> list[dict[str, Any]]:
        box = {"X": 10.0, "Y": 20.0, "Width": 100.0, "Height": 40.0}
        return [{"kCGWindowOwnerPID": self.owner, "kCGWindowLayer": self.layer, "kCGWindowBounds": box}]

    def AXUIElementCreateSystemWide(self) -> object:
        return self.system

    def AXUIElementCopyElementAtPosition(self, handle: object, x: float, y: float, out: None) -> tuple[int, Any]:
        assert handle is self.system
        return (ax.AX_SUCCESS, next(iter(self.items))) if (x, y) == (60.0, 40.0) else (ax.AX_NO_VALUE, None)

    def AXUIElementCopyAttributeValue(self, handle: object, name: str, out: None) -> tuple[int, Any]:
        if handle is self.menu:
            values = {"AXRole": "AXMenu", "AXChildren": list(self.items)}
        elif handle in self.items:
            values = {"AXRole": "AXMenuItem", "AXTitle": self.items[handle], "AXParent": self.menu}
        else:
            return super().AXUIElementCopyAttributeValue(handle, name, out)
        return (ax.AX_SUCCESS, values[name]) if name in values else (ax.AX_NO_VALUE, None)


@pytest.mark.parametrize("title", ["New Session", "Open Directory…"])
def test_ax_finds_an_item_of_an_open_menu_that_the_tree_does_not_list(
    monkeypatch: pytest.MonkeyPatch, title: str
) -> None:
    item = fake_ax_driver(monkeypatch, DetachedMenuAx()).menu_item(title)
    assert (item.role, item.name) == ("menu-item", title)


@pytest.mark.parametrize(
    ("bindings", "title"),
    [(DetachedMenuAx(), "Rename"), (DetachedMenuAx(layer=0), "New Session"), (DetachedMenuAx(pid=7), "New Session")],
    ids=["another-title", "no-menu-window", "another-app"],
)
def test_ax_takes_no_detached_item_but_the_apps_own_of_that_title(
    monkeypatch: pytest.MonkeyPatch, bindings: DetachedMenuAx, title: str
) -> None:
    with pytest.raises(ElementNotFound):
        fake_ax_driver(monkeypatch, bindings).menu_item(title, timeout=0.05)


class LazyMenuAx(FakeAx):
    """An app that turns its menu's item on only as the menu opens, when `ready`."""

    def __init__(self, ready: bool = True) -> None:
        super().__init__([])
        self.ready, self.enabled, self.actions = ready, False, []
        self.bar, self.top, self.menu, self.item = object(), object(), object(), object()

    def AXUIElementCopyAttributeValue(self, handle: object, name: str, out: None) -> tuple[int, Any]:
        nodes: dict[object, dict[str, Any]] = {
            self.app: {"AXMenuBar": self.bar, "AXFrontmost": True, "AXChildren": [self.bar]},
            self.bar: {"AXRole": "AXMenuBar", "AXParent": self.app, "AXChildren": [self.top]},
            self.top: {"AXTitle": "Navigate", "AXParent": self.bar, "AXChildren": [self.menu]},
            self.menu: {"AXRole": "AXMenu", "AXParent": self.top, "AXChildren": [self.item]},
            self.item: {"AXTitle": "Back", "AXParent": self.menu, "AXEnabled": self.enabled},
        }
        value = nodes[handle].get(name)
        return (ax.AX_SUCCESS, value) if value is not None else (ax.AX_NO_VALUE, None)

    def AXUIElementPerformAction(self, handle: object, action: str) -> int:
        self.actions.append((handle, action))
        if handle is self.top:
            self.enabled = self.ready
        return ax.AX_SUCCESS


@pytest.mark.parametrize("ready", [True, False])
def test_ax_opens_the_menu_of_a_command_that_reads_as_off_before_it_presses_it(
    monkeypatch: pytest.MonkeyPatch, ready: bool
) -> None:
    app = LazyMenuAx(ready)
    driver = fake_ax_driver(monkeypatch, app)
    driver.menu("Navigate", "Back")
    assert app.actions == [(app.top, "AXPress"), (app.menu, "AXCancel"), (app.item, "AXPress")]
    assert app.enabled is ready
    if ready:
        app.actions.clear()
        driver.menu("Navigate", "Back")
        assert app.actions == [(app.item, "AXPress")], "a command that is on needs no open menu"


class StayingMenuAx(LazyMenuAx):
    """An app that refuses the cancel of its menu, whose window stays for `reads` reads after the menu opened."""

    def __init__(self, reads: float) -> None:
        super().__init__()
        self.reads = reads

    def CGWindowListCopyWindowInfo(self, option: int, window: int) -> list[dict[str, Any]]:
        self.reads -= 1
        box = {"X": 10.0, "Y": 20.0, "Width": 100.0, "Height": 40.0}
        shown = {"kCGWindowOwnerPID": 4242, "kCGWindowLayer": ax.MENU_LAYER, "kCGWindowBounds": box}
        return [shown] if self.reads >= 0 else []

    def AXUIElementPerformAction(self, handle: object, action: str) -> int:
        super().AXUIElementPerformAction(handle, action)
        return ax.AX_FAILURE if action == "AXCancel" else ax.AX_SUCCESS


def test_ax_a_menu_refresh_ends_only_once_the_menu_is_closed(monkeypatch: pytest.MonkeyPatch) -> None:
    app = StayingMenuAx(reads=2)
    fake_ax_driver(monkeypatch, app).refresh_menu("Navigate")
    assert app.reads < 0, "it waited for the menu"

    driver = fake_ax_driver(monkeypatch, StayingMenuAx(reads=float("inf")))
    driver.timeout = 0.05
    with pytest.raises(ElementNotFound, match=r"closed menu 'Navigate' \(AXCancel gave AXError \[-25200\]\)"):
        driver.refresh_menu("Navigate")


def test_ax_dismiss_waits_until_the_menu_is_off_the_screen(monkeypatch: pytest.MonkeyPatch) -> None:
    app = StayingMenuAx(reads=2)
    driver = fake_ax_driver(monkeypatch, app)
    monkeypatch.setattr(driver, "_post_chord", lambda chord: None)
    item = Element(None, "menu-item", "New Session")
    driver.dismiss(item)
    assert app.reads < 0, "it waited for the menu"

    app.reads = float("inf")
    with pytest.raises(ElementNotFound, match="closed menu of 'New Session'"):
        driver.dismiss(item, timeout=0.05)


class InWindowMenuAx(FakeAx):
    """An app that draws its menu in its own window, as ngterm does: no menu window, and the tree lists the menu until
    `reads` more reads of the window's children. The app then drops the item, or (`kept`) still answers for it."""

    def __init__(self, reads: float = float("inf"), kept: bool = False) -> None:
        super().__init__([])
        self.reads, self.kept, self.pressed = reads, kept, False
        self.window, self.menu, self.item = object(), object(), object()

    def AXUIElementCopyAttributeValue(self, handle: object, name: str, out: None) -> tuple[int, Any]:
        if handle is self.window and name == "AXChildren" and self.pressed:
            self.reads -= 1
        listed = self.reads >= 0
        if handle in (self.menu, self.item) and not listed and not self.kept:
            return ax.AX_INVALID_ELEMENT, None
        nodes: dict[object, dict[str, Any]] = {
            self.app: {"AXRole": "AXApplication", "AXChildren": [self.window]},
            self.window: {"AXRole": "AXWindow", "AXParent": self.app, "AXChildren": [self.menu] if listed else []},
            self.menu: {"AXRole": "AXMenu", "AXParent": self.window, "AXChildren": [self.item]},
            self.item: {"AXRole": "AXMenuItem", "AXTitle": "Flag", "AXParent": self.menu},
        }
        value = nodes[handle].get(name)
        return (ax.AX_SUCCESS, value) if value is not None else (ax.AX_NO_VALUE, None)

    def AXUIElementPerformAction(self, handle: object, action: str) -> int:
        assert (handle, action) == (self.item, "AXPress")
        self.pressed = True
        return ax.AX_SUCCESS


@pytest.mark.parametrize("kept", [False, True], ids=["item-dropped", "item-kept"])
@pytest.mark.parametrize("close", ["choose", "dismiss"])
def test_ax_waits_until_the_tree_drops_a_menu_that_the_app_draws_in_its_window(
    monkeypatch: pytest.MonkeyPatch, close: str, kept: bool
) -> None:
    def driver_of(app: InWindowMenuAx) -> ax.AxDriver:
        driver = fake_ax_driver(monkeypatch, app)
        monkeypatch.setattr(driver, "_post_chord", lambda chord: setattr(app, "pressed", True))
        return driver

    app = InWindowMenuAx(reads=2, kept=kept)
    getattr(driver_of(app), close)("Flag")
    assert app.reads < 0, "it waited for the menu"

    with pytest.raises(ElementNotFound, match="closed menu of 'Flag'"):
        getattr(driver_of(InWindowMenuAx(kept=kept)), close)("Flag", timeout=0.05)


@pytest.mark.parametrize(
    ("own", "label", "description"),
    [({}, {"AXHelp": "Of the label"}, "Of the label"), ({"AXHelp": "Its own"}, {"AXHelp": "Of the label"}, "Its own"),
     ({}, {}, None)],
    ids=["label", "own", "none"],
)
def test_ax_describes_a_control_with_no_help_by_the_help_of_its_label(
    monkeypatch: pytest.MonkeyPatch, own: dict[str, Any], label: dict[str, Any], description: str | None
) -> None:
    driver = fake_ax_driver(monkeypatch, FakeAx([], shown=own, label=label))
    assert driver.find("add-session").description == description


@pytest.mark.parametrize("read", [ax.AxDriver.tree_dump, ax.AxDriver._present])
@pytest.mark.parametrize(
    ("gone", "attributes"), [("dialog", {"shown": SHOWN}), ("both", {"label": {"AXTitle": "Add session"}})]
)
def test_ax_the_dump_and_the_list_of_a_miss_leave_out_only_a_dropped_element(
    monkeypatch: pytest.MonkeyPatch, gone: str, attributes: dict[str, Any], read: Any
) -> None:
    outcomes = outcomes_by_reads(monkeypatch, read, gone=gone, **attributes)
    rest, whole = outcomes[0], outcomes[-1]
    assert "Sibling" in rest and "Add session" not in rest
    assert "Sibling" in whole and "Add session" in whole
    assert all(outcome in (rest, whole) for outcome in outcomes), outcomes


def test_ax_a_dump_never_leaves_out_a_control_whose_title_element_is_dropped(monkeypatch: pytest.MonkeyPatch) -> None:
    label = {"AXTitle": "Confirm before quitting"}
    outcomes = outcomes_by_reads(monkeypatch, lambda driver: driver.tree_dump(), gone="label", label=label)
    assert outcomes[0] == "retry"
    assert all(outcome == "retry" or "Confirm before quitting" in outcome for outcome in outcomes), outcomes


def test_ax_reads_a_failing_display_attribute_as_no_value_but_not_a_failing_identifier(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    failing = frozenset({"AXDescription", "AXTitle"})
    element = fake_ax_driver(monkeypatch, FakeAx([], failing=failing)).find("add-session")
    assert (element.ui_id, element.name) == ("add-session", None)
    driver = fake_ax_driver(monkeypatch, FakeAx([], failing=frozenset({"AXIdentifier"})))
    with pytest.raises(AssertionError, match="still present.*AXIdentifier.*-25200"):
        driver.absent("add-session", timeout=0.1)


def test_ax_names_a_control_with_no_title_by_the_text_its_title_element_links(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # Upstream's Settings switches (SwiftUI Form rows) have no AXTitle; AXTitleUIElement is their label.
    label = {"AXRole": "AXStaticText", "AXValue": "Confirm before quitting"}
    failing = frozenset({"AXTitle"})
    element = fake_ax_driver(monkeypatch, FakeAx([], failing=failing, label=label)).find("add-session")
    assert element.name == "Confirm before quitting"
    titled = FakeAx([], label={"AXTitle": "Quit"})
    assert fake_ax_driver(monkeypatch, titled).find("add-session").name == "Quit"
    own = FakeAx([], shown={"AXTitle": "Add Session"}, label=label)
    assert fake_ax_driver(monkeypatch, own).find("add-session").name == "Add Session"
    described = FakeAx([], shown={"AXDescription": "New session"}, label=label)
    assert fake_ax_driver(monkeypatch, described).find("add-session").name == "New session"
    assert fake_ax_driver(monkeypatch, FakeAx([], label={})).find("add-session").name is None


def test_ax_reads_a_failing_title_element_as_no_name(monkeypatch: pytest.MonkeyPatch) -> None:
    failing = frozenset({"AXTitle", "AXDescription", "AXTitleUIElement"})
    assert fake_ax_driver(monkeypatch, FakeAx([], failing=failing)).find("add-session").name is None


# -- selection


@pytest.mark.parametrize(
    ("impl", "platform", "name"),
    [
        ("swift-macos", "linux", "ax"),
        ("swift-macos", "win32", "ax"),
        ("rust", "darwin", "ax"),
        ("rust", "linux", "atspi"),
        ("rust", "win32", "uia"),
    ],
)
def test_driver_name_follows_the_reference_platform_else_the_host(impl: str, platform: str, name: str) -> None:
    assert driver_name(impl, platform) == name


def test_driver_name_refuses_an_unknown_platform() -> None:
    with pytest.raises(NoDriver, match="'sunos5'"):
        driver_name("rust", "sunos5")


@pytest.mark.parametrize(
    ("impl", "platform", "message"),
    [
        ("swift-macos", "linux", "needs darwin, this host is linux"),
        ("swift-macos", "win32", "needs darwin, this host is win32"),
    ],
)
def test_driver_class_says_why_there_is_none(impl: str, platform: str, message: str) -> None:
    with pytest.raises(NoDriver, match=message):
        driver_class(impl, platform)


def test_uia_is_the_driver_for_windows() -> None:
    from agterm_conformance.drivers import uia

    assert driver_class("rust", "win32") is uia.UiaDriver


def test_ax_is_the_driver_for_macos() -> None:
    assert driver_class("swift-macos", "darwin") is ax.AxDriver
    assert driver_class("rust", "darwin") is ax.AxDriver


def test_make_driver_hands_the_pid_and_ids_over(monkeypatch: pytest.MonkeyPatch) -> None:
    created: list[tuple[int, UiIds | None, dict[str, Any]]] = []

    class Recording:
        def __init__(self, pid: int, ui_ids: UiIds | None, **kwargs: Any) -> None:
            created.append((pid, ui_ids, kwargs))

    monkeypatch.setattr(drivers, "driver_class", lambda impl, platform: Recording)
    make_driver("swift-macos", 42, IDS, platform="darwin", timeout=3.0)
    assert created == [(42, IDS, {"timeout": 3.0})]


def test_ax_without_pyobjc_is_a_driver_error(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setitem(sys.modules, "ApplicationServices", None)
    with pytest.raises(DriverError, match="pyobjc-framework-ApplicationServices"):
        ax.AxDriver(1, IDS)
    with pytest.raises(DriverError):
        ax.trust()


def test_ax_refuses_an_unknown_post_mode() -> None:
    with pytest.raises(ValueError, match="post must be one of"):
        ax.AxDriver(1, IDS, post="tap")


# -- the `ui` fixture


@pytest.fixture(autouse=True)
def _upstream_impl(upstream_impl: str) -> str:
    """The ui fixture's suite runs go through the self-test double, which names no platform of its own."""
    return upstream_impl


def run_ui_suite(pytester: pytest.Pytester, fake_bin: Path, *args: str) -> pytest.RunResult:
    return pytester.runpytest(
        "-p", "no:cacheprovider", "-rs", "--impl", UpstreamVocabularyAdapter.name, "--bin", str(fake_bin), *args
    )  # fmt: skip


def test_ui_fixture_skips_as_unsupported_before_anything_launches(
    pytester: pytest.Pytester, roots: list[Path], fake_bin: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(drivers, "IMPLEMENTED", {"ax": "agterm_conformance.drivers.ax:AxDriver"})
    pytester.makepyfile(
        """
        def test_ui(ui):
            raise AssertionError("must not run")

        def test_ui_after_ctl(ctl, ui):
            raise AssertionError("must not run")
        """
    )
    result = run_ui_suite(pytester, fake_bin)
    result.assert_outcomes(skipped=2)
    result.stdout.fnmatch_lines_random(
        ["*unsupported: the atspi ui driver is not written yet*", "*2 skip(unsupported)*"]
    )
    assert roots == []


def test_ui_fixture_drives_the_ctl_instance(
    pytester: pytest.Pytester, roots: list[Path], fake_bin: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    class Recording:
        def __init__(self, pid: int, ui_ids: UiIds | None, instance=None) -> None:
            self.pid, self.ui_ids = pid, ui_ids
            self.instance = instance

    monkeypatch.setattr(drivers, "driver_class", lambda impl, platform=sys.platform: Recording)
    pytester.makepyfile(
        """
        def test_ui(ctl, ui):
            assert ui.pid == ctl.instance.pid
            assert ui.instance is ctl.instance
            assert ui.ui_ids.keys == {"next-to-the-catalog"}
        """
    )
    (pytester.path / "spec").mkdir()
    (pytester.path / "spec" / "ui-ids.yaml").write_text("ids:\n  next-to-the-catalog: {}\n")
    run_ui_suite(pytester, fake_bin, "--catalog", "spec/catalog.yaml").assert_outcomes(passed=1)


def test_ui_for_skips_as_unsupported_before_anything_launches(
    pytester: pytest.Pytester, roots: list[Path], fake_bin: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(drivers, "IMPLEMENTED", {"ax": "agterm_conformance.drivers.ax:AxDriver"})
    pytester.makepyfile(
        """
        def test_ui_for(launch, ui_for):
            raise AssertionError("must not run")
        """
    )
    result = run_ui_suite(pytester, fake_bin)
    result.assert_outcomes(skipped=1)
    result.stdout.fnmatch_lines(["*unsupported: the atspi ui driver is not written yet*"])
    assert roots == []


def test_ui_for_drives_the_instance_it_is_given(
    pytester: pytest.Pytester, roots: list[Path], fake_bin: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    class Recording:
        def __init__(self, pid: int, ui_ids: UiIds | None, instance=None) -> None:
            self.pid = pid

    monkeypatch.setattr(drivers, "driver_class", lambda impl, platform=sys.platform: Recording)
    pytester.makepyfile(
        """
        def test_ui_for(launch, ui_for):
            first, second = launch(), launch()
            assert ui_for(second).pid == second.instance.pid != first.instance.pid
            assert ui_for(first.instance).pid == first.instance.pid
        """
    )
    (pytester.path / "spec").mkdir()
    (pytester.path / "spec" / "ui-ids.yaml").write_text("ids: {}\n")
    run_ui_suite(pytester, fake_bin, "--catalog", "spec/catalog.yaml").assert_outcomes(passed=1)


@pytest.mark.parametrize("button", ["left", "right"])
def test_pointer_click_double_click_and_triple_click(button):
    el = Element("add-session", "button", enabled=True)
    driver = FakeDriver([el])
    driver.mouse_click(el, button=button, offset=(0, 1))
    assert driver.events == [("move", 10, 60), (button, True), (button, False)]
    driver.events.clear()
    driver.mouse_double_click(el, button=button)
    assert driver.events == [("move", 60, 40), (button, True), (button, False),
                             (button, True), (button, False)]
    driver.events.clear()
    driver.mouse_triple_click(el, button=button)
    assert driver.events == [("move", 60, 40), *[(button, True), (button, False)] * 3]


def test_pointer_bounds_are_read_at_action_time_and_stale_identity_is_preserved():
    old = Element("add-session", "button", "Second", handle="old")
    first = Element("add-session", "button", "First", handle="first")
    new = Element("add-session", "button", "Second", handle="new")
    driver = FakeDriver([first, new])
    seen = []
    def bounds(el):
        seen.append(el.handle)
        return driver.bounds
    driver._bounds = bounds
    driver.move(old)
    driver.bounds = (100, 200, 40, 20)
    driver.move(old, offset=(1, 0))
    assert seen == ["new", "new"]
    assert driver.events == [("move", 60, 40), ("move", 140, 200)]
    driver.elements = [first]
    with pytest.raises(ElementNotFound):
        driver.move(old)
    assert len(driver.events) == 2


def test_pointer_without_id_matches_role_and_name():
    el = Element(None, "menu-item", "Open", handle="old")
    replacement = Element(None, "menu-item", "Open", handle="new")
    driver = FakeDriver([Element(None, "button", "Open"), replacement])
    seen = []
    driver._bounds = lambda current: (seen.append(current.handle) or driver.bounds)
    driver.move(el)
    assert seen == ["new"]
    driver.elements = []
    driver.events.clear()
    with pytest.raises(ElementNotFound):
        driver.move(el)
    assert driver.events == []


def test_pointer_waits_for_enabled_and_never_inputs_on_timeout():
    driver = FakeDriver([Element("add-session", "button", enabled=False)])
    with pytest.raises(ElementNotFound, match="enabled"):
        driver.mouse_click("add-session")
    assert driver.events == []
    count = 0
    def appears(ui_id):
        nonlocal count
        count += 1
        return [Element(ui_id, "button", enabled=count >= 3)]
    driver._elements = appears
    driver.mouse_click("add-session")
    assert count >= 3
    assert driver.events[-1] == ("left", False)


def test_drag_scroll_and_typing():
    driver = FakeDriver([Element("add-session", "button")])
    driver.drag_by("add-session", 20, -10, steps=2)
    assert driver.events == [("move", 60, 40), ("left", True), ("move", 70, 35),
                             ("move", 80, 30), ("left", False)]
    driver.events.clear()
    driver.drag("add-session", "add-session", src_offset=(0, 0), dst_offset=(1, 1), steps=1)
    assert driver.events == [("move", 10, 20), ("left", True), ("move", 110, 60), ("left", False)]
    driver.scroll("add-session", -3, dx=2)
    driver.type_text("Hello, Я! 😀")
    assert driver.events[-3:] == [("move", 60, 40), ("wheel", 2, -3), ("text", "Hello, Я! 😀")]


def test_wheel_turns_where_the_pointer_rests_with_no_move_or_target():
    driver = FakeDriver([Element("add-session", "button")])
    driver._pointer_target = lambda element: driver.events.append(("target", element.handle))
    driver.wheel(-5, dx=1)
    assert driver.events == [("wheel", 1, -5)]
    with pytest.raises(ValueError):
        driver.wheel(1.5)
    assert driver.events == [("wheel", 1, -5)]


def test_drag_paces_the_gesture_when_asked(monkeypatch):
    """A press held still, moves spread over the duration, a hold before the release: a native drag's shape."""
    driver = FakeDriver([Element("add-session", "button")])
    monkeypatch.setattr(drivers.time, "sleep", lambda seconds: driver.events.append(("sleep", seconds)))
    driver.drag_by("add-session", 20, 0, steps=2, press_for=0.5, duration=0.2, hold_for=0.25)
    assert driver.events == [("move", 60, 40), ("left", True), ("sleep", 0.5), ("move", 70, 40), ("sleep", 0.1),
                             ("move", 80, 40), ("sleep", 0.1), ("sleep", 0.25), ("left", False)]
    driver.events.clear()
    driver.drag("add-session", "add-session", steps=1)
    assert not [event for event in driver.events if event[0] == "sleep"]


@pytest.mark.parametrize("pacing", [{"press_for": -1}, {"duration": float("inf")}, {"hold_for": float("nan")}])
def test_drag_pacing_must_be_finite_and_nonnegative(pacing):
    driver = FakeDriver([Element("add-session", "button")])
    with pytest.raises(ValueError):
        driver.drag_by("add-session", 1, 1, **pacing)
    assert driver.events == []


def test_frame_reads_live_bounds_of_the_current_element():
    old = Element("add-session", "button", "Add", handle="old")
    new = Element("add-session", "button", "Add", handle="new")
    driver = FakeDriver([new])
    seen = []
    driver._bounds = lambda element: (seen.append(element.handle) or driver.bounds)
    assert driver.frame(old) == (10, 20, 100, 40)
    assert driver.frame("add-session") == (10, 20, 100, 40)
    assert seen == ["new", "new"]
    assert driver.events == []
    driver.elements = []
    with pytest.raises(ElementNotFound):
        driver.frame(old)


def test_frame_with_a_zero_timeout_reads_a_dropped_element_once():
    driver = FakeDriver([])
    driver.timeout = 60
    with pytest.raises(ElementNotFound, match="frame of add-session"):
        driver.frame(Element("add-session", "button", "Add", handle="old"), timeout=0)
    assert driver.polls == 1


def test_window_is_the_first_window_element():
    window = Element(None, "window", "ngterm", handle="w")
    driver = FakeDriver([Element("add-session", "button"), window, Element(None, "window", "other")])
    assert driver.window() == window
    driver.elements = [Element("add-session", "button")]
    with pytest.raises(ElementNotFound, match="window"):
        driver.window(timeout=0)


@pytest.mark.parametrize(("action", "handle"), [
    (lambda d: d.move("add-session"), "add"),
    (lambda d: d.mouse_click("add-session", button="right"), "add"),
    (lambda d: d.mouse_double_click("add-session"), "add"),
    (lambda d: d.scroll("add-session", 2), "add"),
    (lambda d: d.drag_by("add-session", 5, 5, steps=1), "add"),
    (lambda d: d.drag("add-session", "settings-status-reset", steps=1), "add"),
    (lambda d: d.drag("settings-status-reset", "add-session", steps=1), "reset"),
])
def test_pointer_actions_target_the_live_element_before_the_first_move(action, handle):
    """Positional input reaches the window on top: every pointer action names its target first."""
    driver = FakeDriver([Element("add-session", "button", handle="add"),
                         Element("settings-status-reset", "button", handle="reset")])
    driver._pointer_target = lambda element: driver.events.append(("target", element.handle))
    action(driver)
    assert driver.events[0] == ("target", handle)
    assert [event for event in driver.events if event[0] == "target"] == [driver.events[0]]


def test_pointer_target_is_not_raised_for_bad_arguments_or_missing_targets():
    driver = FakeDriver([Element("add-session", "button", enabled=False)])
    driver._pointer_target = lambda element: driver.events.append(("target", element.handle))
    with pytest.raises(ValueError):
        driver.move("add-session", offset=(2, 0))
    with pytest.raises(ElementNotFound):
        driver.mouse_click("add-session")
    assert driver.events == []


def test_drag_releases_button_on_failure_without_retry():
    driver = FakeDriver([Element("add-session", "button")])
    def move(x, y):
        driver.events.append(("move", x, y))
        if len(driver.events) > 1:
            raise DriverError("injection failed")
    driver._pointer_move = move
    with pytest.raises(DriverError, match="injection failed"):
        driver.drag_by("add-session", 20, 0)
    assert driver.events[-1] == ("left", False)
    assert driver.events.count(("left", True)) == 1


@pytest.mark.parametrize("action", [
    lambda d: d.move("add-session", offset=(2, 0)),
    lambda d: d.mouse_click("add-session", button="middle"),
    lambda d: d.drag_by("add-session", 1, 2, steps=0),
    lambda d: d.drag_by("add-session", float("nan"), 2),
    lambda d: d.type_text("hello\n"),
])
def test_pointer_bad_arguments_send_nothing(action):
    driver = FakeDriver([Element("add-session", "button")])
    with pytest.raises(ValueError):
        action(driver)
    assert driver.events == []


def test_count_and_regex_name():
    driver = FakeDriver([Element("add-session", "button", "Session 12")])
    assert driver.find("add-session", name=re.compile(r"Session \d+")) == driver.elements[0]
    assert driver.count("add-session", 1) == driver.elements
    assert driver.count("htmlOverlay.back", 0) == []
    with pytest.raises(ElementNotFound, match="count.*2.*last count.*1"):
        driver.count("add-session", 2, timeout=0)
    with pytest.raises(ElementNotFound):
        driver.find("add-session", name=re.compile("Workspace"), timeout=0)


def test_wait_cursor_returns_readback_and_timeout_has_last_value():
    from agterm_conformance.client import decode_response
    from agterm_conformance.wait import wait_cursor, WaitTimeout
    class Client:
        def request(self, command, target, **args):
            assert (command, target, args) == ("surface.cursor", "sid", {"paneID": "right"})
            return decode_response(b'{"ok":true,"result":{"cursor":{"column":7}}}')
    assert wait_cursor(Client(), "sid", 7, paneID="right") == {"cursor": {"column": 7}}
    with pytest.raises(WaitTimeout, match='column.*7'):
        wait_cursor(Client(), "sid", 8, timeout=0, paneID="right")


def test_wait_cursor_polls_until_column_matches():
    from agterm_conformance.client import Response
    from agterm_conformance.wait import wait_cursor
    class Client:
        columns = iter([1, 3, 7])
        def request(self, command, target, **args):
            result = {"cursor": {"column": next(self.columns)}}
            return Response(True, result, None, {"ok": True, "result": result})
    assert wait_cursor(Client(), "surface:sid:left", 7) == {"cursor": {"column": 7}}


class FakeQuartz:
    kCGEventLeftMouseDragged = "left-drag"
    kCGEventRightMouseDragged = "right-drag"
    kCGEventMouseMoved = "move"
    kCGMouseButtonRight = "right"
    kCGMouseButtonLeft = "left"
    kCGEventLeftMouseDown = "left-down"
    kCGEventLeftMouseUp = "left-up"
    kCGEventRightMouseDown = "right-down"
    kCGEventRightMouseUp = "right-up"
    kCGMouseEventClickState = "clicks"
    kCGHIDEventTap = "hid"
    kCGScrollEventUnitLine = "line"

    def __init__(self):
        self.events = []

    def CGEventCreateMouseEvent(self, source, kind, point, button):
        return {"kind": kind, "point": point, "button": button}

    def CGEventSetIntegerValueField(self, event, field, value):
        event[field] = value

    def CGEventSetFlags(self, event, flags):
        event["flags"] = flags

    def CGEventPost(self, tap, event):
        self.events.append((tap, event))

    def CGEventPostToPid(self, pid, event):
        self.events.append((pid, event))

    def CGEventCreateScrollWheelEvent(self, source, units, count, dy, dx):
        return {"units": units, "count": count, "dy": dy, "dx": dx}

    def CGEventCreateKeyboardEvent(self, source, code, down):
        return {"code": code, "down": down}

    def CGEventKeyboardSetUnicodeString(self, event, length, text):
        event.update(length=length, text=text)


def test_ax_pointer_primitives_emit_drag_click_counts_and_scroll(monkeypatch):
    driver = fake_ax_driver(monkeypatch, FakeAx([]))
    driver.quartz = q = FakeQuartz()
    driver.activate = lambda: None
    driver._pointer_move(10, 20)
    driver._pointer_button("left", True)
    driver._pointer_move(30, 40)
    driver._pointer_button("left", False)
    driver._multi_click("right", 2)
    driver._wheel(2, -3)
    assert [event["kind"] for _, event in q.events[:4]] == ["move", "left-down", "left-drag", "left-up"]
    assert q.events[3][1]["point"] == (30, 40)
    assert [event["clicks"] for _, event in q.events[4:8]] == [1, 1, 2, 2]
    assert [event["kind"] for _, event in q.events[4:8]] == [
        "right-down", "right-up", "right-down", "right-up",
    ]
    assert all(event["button"] == "right" for _, event in q.events[4:8])
    assert all(tap == "hid" for tap, _ in q.events)
    assert q.events[-1][1] == {"units": "line", "count": 2, "dy": 3, "dx": -2, "flags": 0}
    assert driver._held_button is None


def test_ax_held_modifier_is_on_every_pointer_event_and_chord_of_the_block_and_off_after_a_failure(monkeypatch):
    bindings = FakeAx([], shown={
        "AXPosition": SimpleNamespace(x=10, y=20),
        "AXSize": SimpleNamespace(width=30, height=40),
    })
    bindings.kAXValueCGPointType = 1
    bindings.kAXValueCGSizeType = 2
    bindings.AXValueGetValue = lambda value, kind, out: (True, value)
    driver = fake_ax_driver(monkeypatch, bindings)
    driver.quartz = q = FakeQuartz()
    driver.activate = lambda: None
    monkeypatch.setattr(ax, "POINTER_REST", 0)
    driver.move = lambda target, offset=(0.5, 0.5): driver._pointer_move(10, 20)

    def flags(act):
        q.events.clear()
        act()
        assert q.events
        return {event["flags"] for _, event in q.events}

    def click():
        driver.mouse_click("add-session")

    def hover():
        driver.hover("add-session")

    assert flags(click) == {0}
    with pytest.raises(RuntimeError), driver.holding("cmd"):
        assert flags(click) == {ax.FLAGS["cmd"]}
        assert flags(hover) == {ax.FLAGS["cmd"]}
        assert flags(lambda: driver.wheel(1)) == {ax.FLAGS["cmd"]}
        with driver.holding("shift"):
            assert flags(lambda: driver.press("a")) == {ax.FLAGS["cmd"] | ax.FLAGS["shift"]}
        assert flags(click) == {ax.FLAGS["cmd"]}
        raise RuntimeError
    assert flags(click) == {0}
    assert flags(hover) == {0}
    assert flags(lambda: driver.press("a")) == {0}


def test_ax_click_comes_onto_its_point_from_beside_it_and_rests_before_the_press(monkeypatch):
    driver = fake_ax_driver(monkeypatch, FakeAx([]))
    driver.quartz = q = FakeQuartz()
    driver.activate = lambda: None
    monkeypatch.setattr(ax.time, "sleep", lambda seconds: q.events.append(("sleep", seconds)))
    driver.move = lambda target, offset: driver._pointer_move(10, 20)
    driver.mouse_click("htmlOverlay.page")
    driver.mouse_double_click("htmlOverlay.page")
    rest = ("sleep", ax.POINTER_REST)
    moves = [("move", (10, 20)), ("move", (10 - ax.POINTER_APPROACH, 20)), rest, ("move", (10, 20)), rest]
    assert [(kind, event) if kind == "sleep" else (event["kind"], event["point"]) for kind, event in q.events] == [
        *moves, ("left-down", (10, 20)), ("left-up", (10, 20)),
        *moves, ("left-down", (10, 20)), ("left-up", (10, 20)), ("left-down", (10, 20)), ("left-up", (10, 20)),
    ]


@pytest.mark.parametrize("post", ["pid", "hid"])
def test_ax_unicode_includes_utf16_surrogate_pairs(monkeypatch, post):
    driver = fake_ax_driver(monkeypatch, FakeAx([]))
    driver.quartz = q = FakeQuartz()
    driver.post = post
    driver.type_text("Я😀")
    assert [event["length"] for _, event in q.events] == [1, 1, 2, 2]
    assert [event["text"] for _, event in q.events] == ["Я", "Я", "😀", "😀"]
    assert [event["down"] for _, event in q.events] == [True, False, True, False]
    assert all(destination == (4242 if post == "pid" else "hid") for destination, _ in q.events)


@pytest.mark.parametrize("target_kind", ["id", "snapshot", "no-id-snapshot"])
def test_pointer_wait_follows_live_control_name_changes(target_kind):
    ui_id = None if target_kind == "no-id-snapshot" else "add-session"
    old = Element(ui_id, "button", "Saving…", enabled=False, handle="same")
    new = Element(ui_id, "button", "Save", enabled=True, handle="same")
    driver = FakeDriver([old])
    polls = 0
    def elements(*args):
        nonlocal polls
        polls += 1
        return [old if polls == 1 else new]
    driver._elements = elements
    driver._all_elements = elements
    driver.mouse_click("add-session" if target_kind == "id" else old)
    assert polls >= 2
    assert driver.events == [("move", 60, 40), ("left", True), ("left", False)]


def test_pointer_id_wait_can_follow_a_rebuilt_and_renamed_control():
    driver = FakeDriver([])
    polls = 0
    def elements(ui_id):
        nonlocal polls
        polls += 1
        if polls == 1:
            return [Element(ui_id, "button", "Saving…", enabled=False, handle="old")]
        return [Element(ui_id, "button", "Save", enabled=True, handle="new")]
    driver._elements = elements
    driver.mouse_click("add-session")
    assert driver.events[-1] == ("left", False)


@pytest.mark.parametrize("ui_id", ["add-session", None])
def test_pointer_same_named_controls_use_handle_and_reject_stale_ambiguity(ui_id):
    first = Element(ui_id, "button", "Same", handle="first")
    second = Element(ui_id, "button", "Same", handle="second")
    driver = FakeDriver([first, second])
    seen = []
    driver._bounds = lambda el: (seen.append(el.handle) or driver.bounds)
    driver.move(second)
    assert seen == ["second"]
    driver.events.clear()
    with pytest.raises(ElementNotFound, match="ambiguous"):
        driver.move(Element(ui_id, "button", "Same", handle="stale"))
    assert driver.events == []


@pytest.mark.parametrize("recovers", [True, False])
def test_pointer_retries_failed_bounds_without_input(recovers):
    el = Element("add-session", "button", handle="old")
    driver = FakeDriver([el])
    reads = 0
    def bounds(current):
        nonlocal reads
        reads += 1
        assert driver.events == []
        if reads == 1 or not recovers:
            raise ReadFailed("bounds vanished")
        return driver.bounds
    driver._bounds = bounds
    if recovers:
        driver.mouse_click(el)
        assert reads == 2
        assert driver.events[-1] == ("left", False)
    else:
        with pytest.raises(ElementNotFound, match="bounds vanished"):
            driver.mouse_click(el)
        assert driver.events == []


@pytest.mark.parametrize("source_change", ["moves", "disappears", "disabled"])
def test_drag_refreshes_source_while_destination_becomes_ready(source_change):
    source = Element("add-session", "button", "Source", enabled=True, handle="source")
    dest = Element("htmlOverlay.back", "button", "Destination", enabled=False, handle="dest")
    driver = FakeDriver([source, dest])
    dest_polls = 0
    def elements(ui_id):
        nonlocal dest_polls
        if ui_id == dest.ui_id:
            dest_polls += 1
            return [Element(dest.ui_id, dest.role, dest.name, enabled=dest_polls > 1, handle="dest")]
        if dest_polls and source_change == "disappears":
            return []
        return [Element(source.ui_id, source.role, source.name,
                        enabled=not (dest_polls and source_change == "disabled"), handle="source")]
    driver._elements = elements
    def bounds(el):
        if el.handle == "dest":
            return (400, 0, 100, 40)
        return (100 if dest_polls else 0, 0, 100, 40)
    driver._bounds = bounds
    if source_change == "moves":
        driver.drag(source, dest, steps=1)
        assert driver.events[0] == ("move", 150, 20)
    else:
        with pytest.raises(ElementNotFound):
            driver.drag(source, dest, steps=1)
        assert driver.events == []


@pytest.mark.parametrize("missing", ["AXPosition", "AXSize"])
def test_ax_missing_pointer_geometry_is_retryable_but_hover_error_unchanged(monkeypatch, missing):
    bindings = FakeAx([])
    bindings.kAXValueCGPointType = 1
    bindings.kAXValueCGSizeType = 2
    bindings.AXValueGetValue = lambda value, kind, out: (True, value)
    driver = fake_ax_driver(monkeypatch, bindings)
    driver.attribute = lambda handle, name: None if name == missing else SimpleNamespace(
        x=10, y=20, width=100, height=40,
    )
    el = Element("add-session", "button", handle=bindings.dialog)
    with pytest.raises(ReadFailed, match=missing):
        driver._bounds(el)
    with pytest.raises(DriverError, match=missing):
        driver._hover(el)


# -- the palette's first row


def _palette_row(item: str, title: str) -> Element:
    return Element(f"palette-item-{item}", "row", title, title)


class FilteringDriver(FakeDriver):
    """Its filter removes every row but `kept` right after the first dump."""

    def __init__(self, elements: list[Element], kept: Element) -> None:
        super().__init__(elements)
        self.kept = kept

    def tree_dump(self) -> str:
        dump = super().tree_dump()
        self.elements = [self.kept]
        return dump


def test_a_palette_row_that_the_filter_removes_after_the_dump_is_not_waited_for() -> None:
    close = _palette_row("closeSplit", "Close Split")
    driver = FilteringDriver([_palette_row("resetFontSize", "Reset Font Size"), close], kept=close)
    assert first_row_reads(driver, "Close Split") is False
    assert first_row_reads(driver, "Close Split") is True


def test_the_palettes_first_row_is_read_by_place() -> None:
    new, root = _palette_row("New Session", "New Session"), _palette_row("newRoot", "New Top-Level Session")
    assert first_row_reads(FakeDriver([]), "New Session") is False
    assert first_row_reads(FakeDriver([new, root]), "New Top-Level Session") is False
    assert first_row_reads(FakeDriver([root, new]), "New Top-Level Session") is True


def test_a_palette_badge_with_its_rows_id_does_not_hide_the_row() -> None:
    row = _palette_row("closeSplit", "Close Split")
    badge = Element("palette-item-closeSplit", "text", "custom", "custom")
    assert first_row_reads(FakeDriver([row, badge]), "Close Split") is True
