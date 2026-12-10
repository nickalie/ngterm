"""The app menu's Quit with a window open, as a user meets it: the alert, its "Don't ask again" check, and what a
relaunch does once the check went with Quit (upstream's `applicationShouldTerminate` and `QuitPrompt`)."""

import json
import os

import pytest
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.plugin import Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until

TITLE = "Quit Ngterm?"
BACK_ON = "You can turn this confirmation back on in Settings ▸ General."
UNCHECKED = "checkbox name=\"Don't ask again\" value=0"
CHECKED = "checkbox name=\"Don't ask again\" value=1"


@pytest.fixture
def quitter(adapter, request):
    if getattr(adapter, "launch_mode", None) == "uitest":
        pytest.skip("upstream quits at once under the XCUITest sentinel and shows no alert")
    instance = adapter.launch(**launch_options(request))
    box = {"instance": instance}
    try:
        ctl = Ctl(instance)
        (sid,) = session_ids(ctl.tree())
        ctl.wait_mounted(sid, "left")
        box["ctl"] = ctl
        yield adapter, box
    finally:
        adapter.stop(box["instance"])


def _shot(ui, name):
    """A screenshot of the step into the folder `QA_SHOTS` names, when it names one."""
    folder = os.environ.get("QA_SHOTS")
    if folder:
        with open(os.path.join(folder, f"{name}.png"), "wb") as out:
            out.write(ui.screenshot())


def _settings(instance):
    path = instance.state_dir / "settings.json"
    return json.loads(path.read_text()) if path.exists() else {}


def _quit(ui):
    if ui.name in ("atspi", "uia"):
        # Linux and Windows have no global menu bar: the window's app menu holds Quit.
        ui.menu("ngterm", "Quit")
    else:
        ui.press("cmd+q")


def _asked(ui):
    """The tree once the quit alert is up: its texts and its check carry no ui id."""
    return wait_until(lambda: BACK_ON in (text := ui.tree_dump()) and text, timeout=ui.timeout)


def _check_dont_ask_again(ui):
    # the ring starts on Quit, the default; back past Cancel onto the check, which Space ticks
    ui.press("shift+tab", "shift+tab", "space")
    wait_until(lambda: CHECKED in ui.tree_dump(), timeout=ui.timeout)


def _ended(instance):
    instance.process.wait(DEFAULT_TIMEOUT)


@pytest.mark.since("0.45.0")
def test_quit_asks_with_an_unchecked_dont_ask_again_and_cancel_ignores_the_check(quitter, ui_for):
    """The alert names what the quit closes and where the confirmation comes back on, over an unchecked check; Cancel
    with the check ticked keeps the app and the setting, and the next Quit asks again."""
    _, box = quitter
    instance = box["instance"]
    ui = ui_for(box["ctl"])
    _quit(ui)
    dump = _asked(ui)
    _shot(ui, "quit-alert")
    assert TITLE in dump, dump
    assert "This closes 1 window and 1 session" in dump, dump
    assert UNCHECKED in dump, dump

    _check_dont_ask_again(ui)
    _shot(ui, "quit-alert-checked")
    ui.press("escape")
    wait_until(lambda: TITLE not in ui.tree_dump(), timeout=ui.timeout)
    assert instance.process.poll() is None, "Cancel quit the app"
    assert "confirmQuit" not in _settings(instance)

    _quit(ui)
    assert UNCHECKED in _asked(ui), "the check does not keep its tick to the next alert"
    ui.press("escape")
    wait_until(lambda: TITLE not in ui.tree_dump(), timeout=ui.timeout)
    assert instance.process.poll() is None


@pytest.mark.since("0.45.0")
def test_dont_ask_again_with_quit_stores_it_and_the_relaunch_quits_without_asking(quitter, ui_for):
    """Quit with the check ticked ends the app and stores confirmQuit false; after a relaunch, Quit ends the app at
    once."""
    adapter, box = quitter
    instance = box["instance"]
    ui = ui_for(box["ctl"])
    _quit(ui)
    _asked(ui)
    _check_dont_ask_again(ui)
    ui.press("tab", "tab", "return")
    _ended(instance)
    assert _settings(instance).get("confirmQuit") is False

    instance = box["instance"] = adapter.relaunch(instance)
    ctl = Ctl(instance)
    ctl.wait_mounted(session_ids(ctl.tree())[0], "left")
    ui = ui_for(ctl)
    _quit(ui)
    _ended(instance)
    assert _settings(instance).get("confirmQuit") is False


@pytest.mark.since("0.45.0")
@pytest.mark.covers("window.close")
def test_closing_the_last_window_quits_without_asking(quitter, ui_for):
    """With no window left open the app quits, and no alert waits on the user."""
    _, box = quitter
    instance, ctl = box["instance"], box["ctl"]
    ui_for(ctl)
    (window,) = assert_ok(ctl.request("window.list"))["windows"]
    assert_ok(ctl.request("window.close", window["id"]))
    _ended(instance)
    assert "confirmQuit" not in _settings(instance)


test_quit_asks_with_an_unchecked_dont_ask_again_and_cancel_ignores_the_check_below_the_level = ported_ahead(
    test_quit_asks_with_an_unchecked_dont_ask_again_and_cancel_ignores_the_check
)
test_dont_ask_again_with_quit_stores_it_and_the_relaunch_quits_without_asking_below_the_level = ported_ahead(
    test_dont_ask_again_with_quit_stores_it_and_the_relaunch_quits_without_asking
)
test_closing_the_last_window_quits_without_asking_below_the_level = ported_ahead(
    test_closing_the_last_window_quits_without_asking
)
