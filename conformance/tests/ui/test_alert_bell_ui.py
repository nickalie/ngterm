"""On X11 every status sound and every refusal that sounds the alert rings the display's bell: the X server gets one
Bell for each, every time, not only some of them.

The Bells are counted on the instance's own private X display by agterm_conformance/x11_bell.py (Linux ui layer), as
the server dispatches them."""

import sys
import time

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import wait_until
from agterm_conformance.x11_bell import BellWatcher, NoRecord

RINGS = 20
STATUS_SOUNDS = 10
BELL_TIMEOUT = 5.0
# longer than the app's throttle of status sounds, so each sound rings on its own
SOUND_GAP = 0.4


@pytest.fixture(scope="module", autouse=True)
def _x11_host():
    if sys.platform != "linux":
        pytest.skip("the bell watcher is an X11 client on the private Xvfb")


@pytest.fixture
def bells(ctl, ui):
    try:
        watcher = BellWatcher(ctl.instance.ui.display)
    except NoRecord as error:
        pytest.skip(str(error))
    with watcher:
        yield watcher


def _assert_rang(bells, count):
    heard = bells.wait_bells(count, BELL_TIMEOUT)
    assert heard == count, f"the X server got {heard} of {count} Bells; watcher: {bells.problems()}"


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


@pytest.mark.covers("session.status")
def test_each_status_sound_rings_the_bell(ctl, bells):
    sid = _new(ctl)
    try:
        for played in range(1, STATUS_SOUNDS + 1):
            assert_ok(ctl.request("session.status", sid, status="active", sound="Glass"))
            _assert_rang(bells, played)
            time.sleep(SOUND_GAP)
        assert bells.bells == STATUS_SOUNDS
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.overlay.hide", "field:tree.session.hiddenOverlays")
def test_each_refused_edit_item_rings_the_bell(ctl, ui, bells):
    """File ▸ Edit Keymap… over a hidden session overlay is refused with the alert sound and shows the overlay again
    (test_hidden_overlay_edit_ui.py); each refusal is one Bell."""
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, command="exec cat"))
        for refused in range(1, RINGS + 1):
            assert_ok(ctl.request("session.overlay.hide", sid))
            wait_until(lambda: find_session(ctl.tree(), sid).get("hiddenOverlays", []) == ["session"])
            ui.menu("File", "Edit Keymap…")
            wait_until(lambda: find_session(ctl.tree(), sid).get("hiddenOverlays", []) == [])
            _assert_rang(bells, refused)
        assert bells.bells == RINGS
    finally:
        ctl.request("session.overlay.close", sid)
        ctl.request("session.close", sid)


# -- ported ahead of the level: the refusal's Bell below 0.45.0 (ported_ahead)

test_each_refused_edit_item_rings_the_bell_below_the_level = ported_ahead(test_each_refused_edit_item_rings_the_bell)
