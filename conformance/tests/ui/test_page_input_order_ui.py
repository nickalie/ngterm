"""The order of what a user gives a page that is busy: a click into a field, the keys and the pastes that follow it at
once. WPE WebKit keeps the pointer apart from the keys, so a key can overtake the click before it, and the engine
(`ngterm-wpe` `engine::order`) keeps the order. The pastes come from the instance's own X clipboard.

The keys after a click or a paste go through `press_in_front`: `press` looks at each X window first, and that of a
clipboard client can go away meanwhile. F9 goes through `press`, which first gives the app the keyboard."""

import json
import time

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.painted_pane import at
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.x11_keyboard import chord_click_chord

pytestmark = [
    pytest.mark.requires("private-clipboard", reason="the order is the WPE engine's, and the pastes use its clipboard"),
    pytest.mark.clipboard,
]

# F9 or a move of the pointer keeps the page busy; the title shows what the page has.
PAGE = """<!doctype html><title>waiting</title><body style="margin:0;height:100vh">
<textarea id="first" style="position:fixed;left:0;top:0;width:200px;height:80px"></textarea>
<textarea id="second" style="position:fixed;left:220px;top:0;width:200px;height:80px"></textarea><script>
const block = (ms) => { const end = performance.now() + ms; while (performance.now() < end); };
const show = () => {
  document.title = JSON.stringify({first: first.value, second: second.value, focused: document.activeElement.id});
};
addEventListener("mousemove", () => block(400));
addEventListener("focusin", show);
addEventListener("input", show);
addEventListener("keydown", (event) => {
  if (event.key === "F9") { document.title = "busy"; setTimeout(() => block(15000), 100); }
});
first.focus();
show();
</script>"""
SECOND = (320, 40)


def _shown(ctl, sid, wanted):
    """Waits until `wanted(title)` holds for `sid`'s page."""

    def reached(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        title = page.get("title") or ""
        assert wanted(title), title
        return True

    ctl.wait_tree(reached, timeout=20.0)


def _fields(ctl, sid, first, second):
    def wanted(title):
        fields = json.loads(title) if title.startswith("{") else {}
        return (fields.get("first"), fields.get("second")) == (first, second)

    _shown(ctl, sid, wanted)


@pytest.fixture
def page(ctl):
    """A session with the page on it, whose first field has the keyboard."""
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        path = ctl.instance.root / "input-order.html"
        path.write_text(PAGE, encoding="utf-8")
        assert_ok(ctl.request("session.overlay.open", sid, html=str(path), javascript=True))
        _shown(ctl, sid, lambda title: '"focused":"first"' in title)
        yield sid
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open")
def test_a_key_and_a_paste_right_after_a_click_go_into_the_clicked_field_of_a_busy_page(ctl, ui, page, clipboard):
    clipboard(ctl).set_text("pasted")
    _, _, width, height = ui.frame("htmlOverlay.page")
    ui.mouse_click("htmlOverlay.page", offset=(SECOND[0] / width, SECOND[1] / height))
    ui.press_in_front("k", "ctrl+v", "m")
    _fields(ctl, page, "", "kpastedm")


@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open")
def test_two_texts_pasted_into_a_page_that_hangs_come_once_each_and_the_app_takes_its_chords(
    ctl, ui, page, clipboard
):
    """The app's palette shows that the app read the first text before the second one replaces it. The hang is longer
    than the wait for the palette, so a chord that waits for the page fails the test."""
    desktop = clipboard(ctl)
    desktop.set_text("one,")
    ui.press("f9")
    _shown(ctl, page, lambda title: title == "busy")
    # the page shows its title 0.1 s before it hangs, and a paste in that time would not wait
    time.sleep(0.5)
    ui.press_in_front("ctrl+v", "ctrl+p")
    ui.find("command-palette")
    ui.press_in_front("escape")
    ui.absent("command-palette")
    desktop.set_text("two")
    # the key after the paste shows that no second copy of the text comes
    ui.press_in_front("ctrl+v", "m")
    _fields(ctl, page, "one,twom", "")


# A page with its text selected, which takes 0.5 s for each press of Control before the key that follows.
COPY_PAGE = """<!doctype html><title>waiting</title><body style="margin:0;height:100vh">
<textarea id="field" style="position:fixed;inset:0;width:100%%;height:100%%">%s</textarea><script>
const show = () => { document.title = JSON.stringify({pane: "%s", text: field.value, focused: document.hasFocus()}); };
addEventListener("keydown", (event) => {
  const end = performance.now() + (event.key === "Control" ? %d : 0);
  while (performance.now() < end);
});
addEventListener("focus", show);
addEventListener("blur", show);
addEventListener("input", show);
field.select();
show();
</script>"""


def _pane_page(ctl, sid, pane, **wanted):
    """Waits until the page of `pane` shows `wanted`."""

    def reached(tree):
        titles = [page.get("title") or "" for page in find_session(tree, sid)["htmlOverlays"]]
        states = [json.loads(title) for title in titles if title.startswith("{")]
        shown = [{key: state[key] for key in wanted} for state in states if state["pane"] == pane]
        assert shown == [wanted], titles
        return True

    ctl.wait_tree(reached, timeout=20.0)


@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open")
def test_a_paste_right_after_a_copy_in_another_page_gets_the_text_of_the_copy(ctl, ui, clipboard):
    """The page of the copy is busy, so the paste into the other page comes first, while the desktop has an older text."""
    desktop = clipboard(ctl)
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        for pane, text, busy in (("right", "", 0), ("left", "copied", 500)):
            path = ctl.instance.root / f"copy-{pane}.html"
            path.write_text(COPY_PAGE % (text, pane, busy), encoding="utf-8")
            assert_ok(ctl.request("session.overlay.open", sid, pane=pane, html=str(path), javascript=True))
            _pane_page(ctl, sid, pane, text=text)
        assert_ok(ctl.request("session.focus", sid, pane="left"))
        ui.press("f9")
        _pane_page(ctl, sid, "left", focused=True)
        desktop.set_text("old")
        right = max(ui.all("htmlOverlay.page"), key=ui.frame)
        ui.press_in_front("ctrl+c")
        ui.mouse_click(right)
        ui.press_in_front("ctrl+v", "k")
        _pane_page(ctl, sid, "right", text="copiedk")
        desktop.wait_text("copied")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("ui:htmlOverlay.page", "session.overlay.open", "behavior:pane.mouse-selection")
def test_a_paste_in_a_page_right_after_a_copy_in_a_pane_gets_the_text_of_the_copy(ctl, ui, clipboard):
    """The click and the paste wait in the app's input queue while it takes the copy."""
    desktop = clipboard(ctl)
    program = RecordingProgram(ctl, ui)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        program.show(f"{at(4, 6)}copied")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        path = ctl.instance.root / "copy-page.html"
        path.write_text(COPY_PAGE % ("", "right", 0), encoding="utf-8")
        assert_ok(ctl.request("session.overlay.open", sid, pane="right", html=str(path), javascript=True))
        _pane_page(ctl, sid, "right", text="")
        ui.mouse_double_click(ui.window(), offset=program.offset(6, 6))

        def selected(response):
            assert assert_ok(response) == {"text": "copied"}
            return True

        ctl.wait_response("session.copy", sid, selected, pane="left")
        desktop.set_text("old")
        left, top, width, height = ui.frame("htmlOverlay.page")
        chord_click_chord(ui, "ctrl+shift+c", (left + width / 2, top + height / 2), "ctrl+v")
        ui.press_in_front("k")
        _pane_page(ctl, sid, "right", text="copiedk")
        desktop.wait_text("copied")
    finally:
        ctl.request("session.close", sid)
