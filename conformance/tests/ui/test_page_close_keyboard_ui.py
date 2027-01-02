"""The keyboard after an HTML page closes: text and keys go to the pane under it, or stay with whatever else has them.

Each check sends text first and keys after it. Text has no key on Windows (`VK_PACKET`), and a window that lost the
focus there still gets keys, but no text: a check with keys alone would miss that. The panes run `cat`, which echoes
what reaches it. The web page writes the text of its field and its focus into its title, which the tree shows.

An extension of ngterm's own: nobody ran these cases on the reference, so it skips them."""

import contextlib
import json
import re
import threading
import uuid
from http.server import BaseHTTPRequestHandler

import pytest
from agterm_conformance.command_line import login_shell_print
from agterm_conformance.link_clicks import shot
from agterm_conformance.loopback import serve
from agterm_conformance.match import active_session_id, assert_ok, find_session, session_ids
from agterm_conformance.other_app import OtherApp
from agterm_conformance.wait import WaitTimeout, wait_until

pytestmark = pytest.mark.since("0.45.0")

PAGE_TIMEOUT = 8.0
LOGS = {}
ROUNDS = 5
# How long another program must keep the keyboard after the close.
HOLD = 1.5
KEYS = "kjh"
# Text that goes on while a page closes: enough pieces that the close falls between two of them.
PIECES = 12

CLOSE_BUTTON = (0.5, 0.9)
PAGE = """<!doctype html><title>waiting</title><body style="margin:0">
<textarea id="field" style="position:fixed;left:0;top:0;width:100%;height:60%"></textarea>
<button id="close" style="position:fixed;left:0;bottom:0;width:100%;height:30%">Close</button><script>
let blurs = 0, log = [], last = performance.now(), count = 0, key = "", kind = "";
const note = (what) => {
  const now = performance.now();
  log.push(count + what + "@" + field.selectionStart + "," + field.selectionEnd + "/" + field.value.length + "+" + Math.round(now - last));
};
const show = () => {
  document.title = JSON.stringify({text: field.value, focused: document.hasFocus(), blurs, log: log.join(" ").slice(-700)});
};
field.addEventListener("keydown", (e) => {
  const now = "k" + (e.keyCode === 231 || e.keyCode === 229 ? e.keyCode : "");
  if (now !== key || field.selectionStart !== field.value.length || field.selectionEnd !== field.value.length) note(now + e.key);
  key = now;
});
field.addEventListener("input", (e) => {
  count += 1;
  if (e.inputType !== kind || field.selectionStart !== field.value.length || performance.now() - last > 60) note("i" + e.data + (e.inputType === kind ? "" : e.inputType));
  kind = e.inputType;
  last = performance.now();
});
field.addEventListener("selectionchange", () => {
  if (field.selectionStart !== field.value.length || field.selectionEnd !== field.value.length) note("s");
});
for (const kind of ["compositionstart", "compositionend"])
  field.addEventListener(kind, (e) => note(kind.slice(11) + e.data));
addEventListener("focus", () => note("focus"));
addEventListener("blur", () => note("blur"));
addEventListener("focus", show);
addEventListener("blur", () => { blurs += 1; show(); });
addEventListener("input", show);
document.getElementById("close").addEventListener("click", () => window.close());
if (location.protocol === "http:") fetch("/wait").then(() => window.close());
field.focus();
show();
</script>"""
CLOSES_ITSELF = "<!doctype html><title>closing</title><body><script>window.close()</script></body>"


@pytest.fixture(autouse=True)
def _ngterm_only(adapter):
    if adapter.name != "rust":
        pytest.skip("nobody ran these cases on the reference")


# -- the panes


def _cat(ctl):
    sid = assert_ok(ctl.request("session.new", command="cat"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.type", sid, pane="left", text="cat-reads\n"))
    ctl.wait_text(sid, r"cat-reads[\s\S]*cat-reads", all=True, pane="left")
    return sid


def _window_in_front(ui):
    """A window manager gives a new window the keyboard, and Xvfb has none."""
    if ui.name == "atspi":
        ui._activate(ui.window())


@pytest.fixture
def cat(ctl, ui):
    """A session whose left pane runs `cat`."""
    _window_in_front(ui)
    sid = _cat(ctl)
    try:
        yield sid
    finally:
        ctl.request("session.close", sid)


def _split(ctl, sid, runs_cat=True):
    """Splits the session: the right pane has the focus."""
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    marker = f"up-{uuid.uuid4().hex[:8]}"
    line = login_shell_print(marker, powershell=False)
    if runs_cat:
        line = line.rstrip("\n") + "; cat\n"
    assert_ok(ctl.request("session.type", sid, pane="right", text=line))
    ctl.wait_text(sid, marker, all=True, pane="right")


def _focus(ctl, sid, pane):
    assert_ok(ctl.request("session.focus", sid, pane=pane))
    _split_focused(ctl, sid, pane)


def _split_focused(ctl, sid, pane):
    ctl.wait_tree(lambda tree: (find_session(tree, sid).get("splitFocused") is True) == (pane == "right"))


def _word():
    return f"t{uuid.uuid4().hex[:7]}-"


def _typed(ui):
    """Text with no key, then real keys. Returns what the one that has the keyboard gets."""
    word = _word()
    ui.type_text(word)
    ui.press(*KEYS)
    return word + KEYS


def _pane_has(ctl, sid, pane, text):
    ctl.wait_text(sid, re.escape(text), pane=pane, all=True)


def _pane_gets_the_keyboard(ctl, ui, sid, pane="left"):
    _pane_has(ctl, sid, pane, _typed(ui))
    ui.press("return")


def _typed_across(ui, action):
    """Types without a stop while `action` closes a page, and returns the whole text."""
    pieces = [_word(), *(f"{number:x}" for number in range(PIECES))]
    ui.type_text(pieces[0])
    action()
    for piece in pieces[1:]:
        ui.type_text(piece)
    ui.press(*KEYS)
    return "".join(pieces) + KEYS


# -- the pages


def _pages(tree, sid):
    return find_session(tree, sid).get("htmlOverlays") or []


def _page_of(tree, sid, pane):
    (page,) = [page for page in _pages(tree, sid) if page.get("pane") == pane]
    return page


def _shows(ctl, sid, pane, check):
    """Waits until the state that the page of `pane` wrote into its title passes `check`, and returns that state."""
    states = []

    def reached(tree):
        title = _page_of(tree, sid, pane).get("title") or ""
        assert title.startswith("{"), title
        states[:] = [json.loads(title)]
        LOGS[pane] = states[0].pop("log", None)
        assert check(states[0]), title
        return True

    ctl.wait_tree(reached, timeout=PAGE_TIMEOUT)
    return states[0]


def _page_gets_the_keyboard(ctl, ui, sid, pane=None):
    """The page has the focus, and its field gets text and keys."""
    _shows(ctl, sid, pane, lambda state: state["focused"])
    typed = _typed(ui)
    _shows(ctl, sid, pane, lambda state: state["text"].endswith(typed))


def _slot(pane):
    return {} if pane is None else {"pane": pane}


def _file(ctl, name, text):
    path = ctl.instance.root / name
    path.write_text(text, encoding="utf-8")
    return str(path)


def _open(ctl, sid, pane=None, html=PAGE):
    path = _file(ctl, f"keyboard-{pane}.html", html)
    return assert_ok(ctl.request("session.overlay.open", sid, html=path, javascript=True, **_slot(pane)))["pageID"]


def _close(ctl, sid, pane=None):
    assert_ok(ctl.request("session.overlay.close", sid, **_slot(pane)))


def _gone(ctl, sid, pane=None, **window):
    def closed():
        tree = assert_ok(ctl.request("tree", **window))
        assert not [page for page in _pages(tree, sid) if page.get("pane") == pane]
        return True

    wait_until(closed)


@contextlib.contextmanager
def _page_that_closes_on_demand(ctl, sid, pane):
    """A page on a web address. Its own script closes it when the test calls the value of this block."""
    asked = threading.Event()

    class Served(BaseHTTPRequestHandler):
        def do_GET(self):
            waits = self.path == "/wait"
            if waits:
                asked.wait(PAGE_TIMEOUT * 3)
            body = b"" if waits else PAGE.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    with serve(Served) as server:
        url = f"http://127.0.0.1:{server.server_port}/"
        try:
            assert_ok(ctl.request("session.overlay.open", sid, url=url, javascript=True, **_slot(pane)))
            yield asked.set
        finally:
            asked.set()


# -- a page with the keyboard closes


def _by_the_control(ctl, ui, sid, pane):
    _close(ctl, sid, pane)


def _by_the_close_chord(ctl, ui, sid, pane):
    actions = assert_ok(ctl.request("keymap.list"))["keymap"]["actions"]
    ui.press(next(action["chord"] for action in actions if action["action"] == "close_session"))


def _by_the_strip(ctl, ui, sid, pane):
    ui.mouse_click("htmlOverlay.close")


def _by_its_own_script(ctl, ui, sid, pane):
    ui.mouse_click("htmlOverlay.page", offset=CLOSE_BUTTON)


@pytest.mark.parametrize("pane", [None, "right"], ids=["session", "pane"])
@pytest.mark.parametrize(
    "closes",
    [_by_the_control, _by_the_close_chord, _by_the_strip, _by_its_own_script],
    ids=["control", "close-chord", "strip", "script"],
)
@pytest.mark.covers(
    "behavior:pane.typing", "ui:htmlOverlay.page", "ui:htmlOverlay.close", "session.overlay.open",
    "session.overlay.close", "field:tree.session.htmlOverlays",
)  # fmt: skip
def test_a_page_with_the_keyboard_closes_and_its_pane_gets_the_typed_text(ctl, ui, cat, closes, pane):
    if pane:
        _split(ctl, cat)
    _open(ctl, cat, pane)
    _page_gets_the_keyboard(ctl, ui, cat, pane)
    closes(ctl, ui, cat, pane)
    _gone(ctl, cat, pane)
    _pane_gets_the_keyboard(ctl, ui, cat, pane or "left")
    shot(ui, f"page-closed-{closes.__name__.strip('_')}-{pane}")


@pytest.mark.parametrize("pane", [None, "right"], ids=["session", "pane"])
@pytest.mark.covers("behavior:pane.typing", "ui:htmlOverlay.page", "session.overlay.open")
def test_escape_closes_a_viewer_page_and_its_pane_gets_the_typed_text(ctl, ui, cat, pane):
    if pane:
        _split(ctl, cat)
    path = _file(ctl, "keyboard.txt", "".join(f"line {number}\n" for number in range(40)))
    assert_ok(ctl.request("session.overlay.open", cat, textFile=path, **_slot(pane)))
    ctl.wait_tree(lambda tree: _page_of(tree, cat, pane)["state"] == "loaded")
    ui.mouse_click("htmlOverlay.page", offset=(0.5, 0.8))
    ui.press("escape")
    _gone(ctl, cat, pane)
    _pane_gets_the_keyboard(ctl, ui, cat, pane or "left")


# -- the end of what holds the page


def _by_split_close(ctl, sid):
    assert_ok(ctl.request("session.split.close", sid))


def _by_the_end_of_its_shell(ctl, sid):
    assert_ok(ctl.request("session.type", sid, pane="right", text="exit\n"))


@pytest.mark.parametrize("ends", [_by_split_close, _by_the_end_of_its_shell], ids=["split-close", "shell-exit"])
@pytest.mark.covers(
    "behavior:pane.typing", "ui:htmlOverlay.page", "session.split.close", "field:tree.session.htmlOverlays"
)
def test_a_split_ends_with_the_page_that_has_the_keyboard_and_the_other_pane_gets_it(ctl, ui, cat, ends):
    _split(ctl, cat, runs_cat=False)
    _open(ctl, cat, "right")
    _page_gets_the_keyboard(ctl, ui, cat, "right")
    ends(ctl, cat)
    ctl.wait_tree(lambda tree: not _pages(tree, cat) and find_session(tree, cat)["split"] is False)
    _pane_gets_the_keyboard(ctl, ui, cat)


def _ends_by_control(ctl, ui, sid):
    assert_ok(ctl.request("session.close", sid))


def _ends_by_its_script(ctl, ui, sid):
    ui.mouse_click("htmlOverlay.page", offset=CLOSE_BUTTON)


@pytest.mark.parametrize(
    ("kind", "ends"),
    [("overlay", _ends_by_control), ("row", _ends_by_control), ("row", _ends_by_its_script)],
    ids=["session-with-a-page", "page-row", "page-row-script"],
)
@pytest.mark.covers(
    "behavior:pane.typing", "ui:htmlOverlay.page", "session.close", "session.page", "field:tree.session.htmlOverlays"
)
def test_a_session_ends_with_the_page_that_has_the_keyboard_and_the_next_session_gets_it(ctl, ui, cat, kind, ends):
    """A closed session can come back for some seconds, and its page lives on for that time."""
    if kind == "overlay":
        ending = _cat(ctl)
        _open(ctl, ending)
    else:
        path = _file(ctl, "keyboard-row.html", PAGE)
        ending = assert_ok(ctl.request("session.page", cat, html=path, javascript=True))["id"]
    try:
        assert_ok(ctl.request("session.select", ending))
        _page_gets_the_keyboard(ctl, ui, ending)
        ends(ctl, ui, ending)
        ctl.wait_tree(lambda tree: ending not in session_ids(tree) and active_session_id(tree) == cat)
        _pane_gets_the_keyboard(ctl, ui, cat)
    finally:
        ctl.request("session.close", ending)


# -- a page that closes early


@pytest.mark.parametrize("moment", ["at-once", "loaded", "by-itself"])
@pytest.mark.covers("behavior:pane.typing", "session.overlay.open", "session.overlay.close")
def test_a_page_that_closes_before_it_reports_its_focus_leaves_the_keyboard_with_the_pane(ctl, ui, cat, moment):
    for _ in range(ROUNDS):
        _open(ctl, cat, html=CLOSES_ITSELF if moment == "by-itself" else PAGE)
        if moment == "loaded":
            ctl.wait_tree(lambda tree: _page_of(tree, cat, None)["state"] == "loaded", timeout=PAGE_TIMEOUT)
        if moment != "by-itself":
            _close(ctl, cat)
        _gone(ctl, cat)
        _pane_gets_the_keyboard(ctl, ui, cat)


# -- a page without the keyboard closes


@pytest.mark.parametrize("closes", ["control", "script"])
@pytest.mark.covers(
    "behavior:pane.typing", "session.overlay.open", "session.overlay.close", "session.focus",
    "field:tree.session.splitFocused",
)  # fmt: skip
def test_text_typed_into_the_other_pane_loses_nothing_while_a_page_closes(ctl, ui, cat, closes):
    _split(ctl, cat)
    with _page_that_closes_on_demand(ctl, cat, "right") as close_itself:
        _page_gets_the_keyboard(ctl, ui, cat, "right")
        _focus(ctl, cat, "left")
        _shows(ctl, cat, "right", lambda state: not state["focused"])
        _pane_gets_the_keyboard(ctl, ui, cat)
        typed = _typed_across(ui, close_itself if closes == "script" else lambda: _close(ctl, cat, "right"))
        _gone(ctl, cat, "right")
        _pane_has(ctl, cat, "left", typed)
        ui.press("return")
        _pane_gets_the_keyboard(ctl, ui, cat)
        assert not find_session(ctl.tree(), cat).get("splitFocused"), "the close moved the split focus"


@pytest.mark.parametrize("closes", ["control", "script"])
@pytest.mark.parametrize("closing", ["left", "right"])
@pytest.mark.covers(
    "behavior:pane.typing", "ui:htmlOverlay.page", "session.overlay.open", "session.overlay.close",
    "field:tree.session.htmlOverlays",
)  # fmt: skip
def test_the_page_of_one_pane_closes_and_the_page_of_the_other_keeps_the_keyboard(ctl, ui, cat, closing, closes):
    staying = "left" if closing == "right" else "right"
    _split(ctl, cat)
    with _page_that_closes_on_demand(ctl, cat, closing) as close_itself:
        _focus(ctl, cat, closing)
        _page_gets_the_keyboard(ctl, ui, cat, closing)
        _open(ctl, cat, staying)
        _focus(ctl, cat, staying)
        _page_gets_the_keyboard(ctl, ui, cat, staying)
        before = _shows(ctl, cat, staying, lambda state: state["focused"])
        typed = _typed_across(ui, close_itself if closes == "script" else lambda: _close(ctl, cat, closing))
        _gone(ctl, cat, closing)
        typed += _typed(ui)
        after = _shows(ctl, cat, staying, lambda state: state["text"].endswith(typed))
        assert after == {"text": before["text"] + typed, "focused": True, "blurs": before["blurs"]}
        shot(ui, f"other-page-keeps-{staying}-{closes}")
        _close(ctl, cat, staying)
        _gone(ctl, cat, staying)
        _pane_gets_the_keyboard(ctl, ui, cat, staying)


# -- a layer of the app over the page


@contextlib.contextmanager
def _palette(ctl, ui, sid):
    ui.press("ctrl+shift+p")
    ui.find("command-palette", role="text-field")

    def holds(text):
        wait_until(lambda: ui.text(ui.find("command-palette", role="text-field")) == text)
        ui.press("escape")
        ui.absent("command-palette")

    try:
        yield holds
    finally:
        if ui.all("command-palette"):
            ui.press("escape")


@contextlib.contextmanager
def _dialog(ctl, ui, sid):
    ask = assert_ok(ctl.request("ask.open", sid, title="Name?", input="line", style="gui"))["id"]

    def holds(text):
        ui.press("return")
        assert wait_until(lambda: assert_ok(ctl.request("ask.result", ask))["ask"].get("text")) == text
        ui.absent("ask-dialog")

    try:
        ui.find("ask-input")
        yield holds
    finally:
        ctl.request("ask.cancel", ask)


@pytest.mark.parametrize("layer", [_palette, _dialog], ids=["palette", "dialog"])
@pytest.mark.covers(
    "behavior:pane.typing", "ui:command-palette", "ui:ask-dialog", "ui:ask-input", "session.overlay.close"
)
def test_a_page_closes_under_a_layer_that_keeps_the_keyboard(ctl, ui, cat, layer):
    _open(ctl, cat)
    _page_gets_the_keyboard(ctl, ui, cat)
    with layer(ctl, ui, cat) as holds:
        typed = _typed_across(ui, lambda: _close(ctl, cat))
        _gone(ctl, cat)
        typed += _typed(ui)
        holds(typed)
    _pane_gets_the_keyboard(ctl, ui, cat)
    assert typed[:8] not in assert_ok(ctl.request("session.text", cat, all=True))["text"]


def _add_session_menu(ui):
    ui.mouse_click("add-session")
    return ui.menu_item("New Session")


def _main_menu(ui):
    if ui.name == "ax":
        pytest.skip("macOS has its own menu bar")
    ui.mouse_click(next(shown for shown in ui._all_elements() if shown.ui_id == "app-menu-button"))
    return ui.menu_item("File")


def _row(ui, name):
    return wait_until(lambda: next((row for row in ui.all("session-row") if ui.text(row) == name), None))


def _row_menu(ui):
    ui.mouse_click(_row(ui, "page-row"), button="right")
    return ui.menu_item("Flag")


@pytest.mark.parametrize("menu", [_add_session_menu, _main_menu, _row_menu], ids=["add-session", "main", "row"])
@pytest.mark.covers("behavior:pane.typing", "ui:add-session", "ui:session-row", "session.overlay.close")
def test_a_page_closes_under_an_open_menu_and_escape_still_closes_the_menu(ctl, ui, cat, menu):
    assert_ok(ctl.request("session.rename", cat, name="page-row"))
    _open(ctl, cat)
    _page_gets_the_keyboard(ctl, ui, cat)
    item = menu(ui)
    _close(ctl, cat)
    _gone(ctl, cat)
    ui.dismiss(item)
    _pane_gets_the_keyboard(ctl, ui, cat)


# -- a page that was out of sight


@contextlib.contextmanager
def _hidden(ctl, ui, sid):
    assert_ok(ctl.request("session.overlay.hide", sid))
    ctl.wait_tree(lambda tree: find_session(tree, sid).get("hiddenOverlays") == ["session"])
    _pane_gets_the_keyboard(ctl, ui, sid)
    yield sid
    if _pages(ctl.tree(), sid):
        assert_ok(ctl.request("session.overlay.show", sid))


@contextlib.contextmanager
def _behind_another_session(ctl, ui, sid):
    other = _cat(ctl)
    try:
        assert_ok(ctl.request("session.select", other))
        ctl.wait_tree(lambda tree: active_session_id(tree) == other)
        _pane_gets_the_keyboard(ctl, ui, other)
        yield other
        assert_ok(ctl.request("session.select", sid))
        ctl.wait_tree(lambda tree: active_session_id(tree) == sid)
    finally:
        ctl.request("session.close", other)


@pytest.mark.parametrize("away", [_hidden, _behind_another_session], ids=["hidden", "other-session"])
@pytest.mark.parametrize("closes", ["when-shown-again", "out-of-sight"])
@pytest.mark.covers(
    "behavior:pane.typing", "session.overlay.hide", "session.overlay.show", "session.select", "session.overlay.close",
    "field:tree.session.hiddenOverlays",
)  # fmt: skip
def test_a_page_that_went_out_of_sight_closes_and_the_keyboard_is_in_the_pane(ctl, ui, cat, away, closes):
    _open(ctl, cat)
    _page_gets_the_keyboard(ctl, ui, cat)
    with away(ctl, ui, cat) as shown:
        if closes == "out-of-sight":
            typed = _typed_across(ui, lambda: _close(ctl, cat))
            _gone(ctl, cat)
            _pane_has(ctl, shown, "left", typed)
            return
    _page_gets_the_keyboard(ctl, ui, cat)
    _close(ctl, cat)
    _gone(ctl, cat)
    _pane_gets_the_keyboard(ctl, ui, cat)


# -- another window has the keyboard


@pytest.mark.covers("behavior:pane.typing", "session.overlay.open", "session.overlay.close")
def test_a_page_closes_behind_another_program_that_keeps_the_keyboard(ctl, ui, cat):
    if ui.name == "ax":
        pytest.skip("ax: no window of another program")
    _open(ctl, cat)
    _page_gets_the_keyboard(ctl, ui, cat)
    with OtherApp(ui) as other:
        other.take_keyboard()
        wait_until(other.has_keyboard)
        _shows(ctl, cat, None, lambda state: not state["focused"])
        _close(ctl, cat)
        _gone(ctl, cat)
        with pytest.raises(WaitTimeout):
            wait_until(lambda: not other.has_keyboard(), HOLD)
        # the driver brings the app to the front again, as a person's click on its title bar does
        _pane_gets_the_keyboard(ctl, ui, cat)


@pytest.mark.covers("behavior:pane.typing", "window.new", "window.close", "session.overlay.close")
def test_a_page_closes_in_a_window_behind_the_one_with_the_keyboard(launch, ui_for):
    ctl = launch()
    ui = ui_for(ctl)

    _window_in_front(ui)
    first = _cat(ctl)
    assert_ok(ctl.request("session.rename", first, name="first-row"))
    _open(ctl, first)
    _page_gets_the_keyboard(ctl, ui, first)
    (behind,) = [window["id"] for window in assert_ok(ctl.request("window.list"))["windows"]]
    window = assert_ok(ctl.request("window.new"))["id"]
    second = assert_ok(ctl.request("session.new", command="cat", name="second-row", window=window))["id"]
    ctl.wait_mounted(second, "left")
    # a click on its row brings a window to the front
    ui.mouse_click(_row(ui, "second-row"))
    _pane_gets_the_keyboard(ctl, ui, second)
    typed = _typed_across(ui, lambda: _close(ctl, first))
    _gone(ctl, first, window=behind)
    _pane_has(ctl, second, "left", typed)
    ui.press("return")
    _pane_gets_the_keyboard(ctl, ui, second)
    ui.mouse_click(_row(ui, "first-row"))
    _pane_gets_the_keyboard(ctl, ui, first)


# -- PROBE 2940: rounds of the cases that type across a close, and controls with no close


def _round_staying(ctl, ui, sid, closing, closes):
    test_the_page_of_one_pane_closes_and_the_page_of_the_other_keeps_the_keyboard(ctl, ui, sid, closing, closes)


def _round_pane(ctl, ui, sid, closes):
    test_text_typed_into_the_other_pane_loses_nothing_while_a_page_closes(ctl, ui, sid, closes)


def _round_layer(ctl, ui, sid, layer):
    test_a_page_closes_under_a_layer_that_keeps_the_keyboard(ctl, ui, sid, layer)


def _one_page(ctl, ui, sid, how):
    """One page, and nothing closes."""
    _open(ctl, sid)
    _page_gets_the_keyboard(ctl, ui, sid)
    before = _shows(ctl, sid, None, lambda state: state["focused"])
    if how == "pieces":
        typed = _typed_across(ui, lambda: None) + _typed(ui)
    else:
        text = "".join([_word(), *(f"{number:x}" for number in range(PIECES))]).replace("-", "x")
        typed = text + KEYS
        if how == "keys":
            ui.press(*text)
        else:
            ui.type_text(text)
        ui.press(*KEYS)
    after = _shows(ctl, sid, None, lambda state: len(state["text"]) >= len(before["text"] + typed))
    assert after == {"text": before["text"] + typed, "focused": True, "blurs": before["blurs"]}


ROUND_CASES = {
    "left-control": lambda *a: _round_staying(*a, "left", "control"),
    "left-script": lambda *a: _round_staying(*a, "left", "script"),
    "right-control": lambda *a: _round_staying(*a, "right", "control"),
    "right-script": lambda *a: _round_staying(*a, "right", "script"),
    "pane-control": lambda *a: _round_pane(*a, "control"),
    "pane-script": lambda *a: _round_pane(*a, "script"),
    "palette": lambda *a: _round_layer(*a, _palette),
    "dialog": lambda *a: _round_layer(*a, _dialog),
    "one-page-pieces": lambda *a: _one_page(*a, "pieces"),
    "one-page-batch": lambda *a: _one_page(*a, "batch"),
    "one-page-keys": lambda *a: _one_page(*a, "keys"),
}


@pytest.mark.parametrize("case", list(ROUND_CASES))
@pytest.mark.covers("behavior:pane.typing")
def test_probe_rounds(ctl, ui, case):
    import datetime
    import os
    import time
    import traceback

    now = lambda: datetime.datetime.now(datetime.UTC).strftime("%H:%M:%S.%f")
    failed = 0
    rounds = int(os.environ.get("PROBE_ROUNDS", "40"))
    limit = time.monotonic() + float(os.environ.get("PROBE_LIMIT", "600"))
    for number in range(rounds):
        if time.monotonic() > limit:
            break
        LOGS.clear()
        record = {"case": case, "round": number, "start": now(), "ok": True}
        sid = None
        try:
            _window_in_front(ui)
            sid = _cat(ctl)
            ROUND_CASES[case](ctl, ui, sid)
        except BaseException as error:
            failed += 1
            record |= {"ok": False, "error": f"{type(error).__name__}: {error}"[:1500],
                       "at": [f"{f.name}:{f.lineno}" for f in traceback.extract_tb(error.__traceback__)][-8:]}
            if isinstance(error, KeyboardInterrupt):
                raise
        finally:
            record |= {"end": now(), "logs": dict((str(k), v) for k, v in LOGS.items())}
            with open(os.environ["PROBE_OUT"], "a", encoding="utf-8") as out:
                out.write(json.dumps(record) + "\n")
            if sid:
                ctl.request("session.close", sid)
    assert not failed, f"{failed} rounds failed"
