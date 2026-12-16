"""One running app per app id: a second launch gives its request to the running app and ends. A session link
(`ngterm://session/<id>`), which a click in another app starts the binary with, selects that session there.

Rust-only: macOS itself gives a second open of the reference's bundle, and its links, to the running process."""

import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, window_ids
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires(
    "live-any-shell", reason="a Rust-only extension: on macOS the system gives a second open to the running app"
)

FORWARDED = "instance: forwarded to the running instance"


def _selected(tree):
    return [
        session["id"]
        for workspace in tree["tree"]["workspaces"]
        for session in workspace["sessions"]
        if session.get("active")
    ]


def _log(ctl):
    return (ctl.instance.state_dir / "ngterm.log").read_text(errors="replace")


def _second_launch(adapter, ctl, *arguments):
    """A second launch ends with 0 and leaves the first as the only app, with its windows and sessions."""
    before = window_ids(ctl.request("window.list")), session_ids(ctl.tree()), _log(ctl).count(FORWARDED)
    second = adapter.launch_again(ctl.instance, *arguments)
    assert second.returncode == 0, (second.stdout, second.stderr)
    assert ctl.instance.process.poll() is None, "the second launch ended the running app"
    assert (window_ids(ctl.request("window.list")), session_ids(ctl.tree())) == before[:2]
    wait_until(lambda: _log(ctl).count(FORWARDED) == before[2] + 1)


@pytest.mark.covers("behavior:app.state-dir-owned")
def test_a_second_launch_raises_the_running_app_and_ends(launch, adapter):
    ctl = launch()
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    _second_launch(adapter, ctl)
    wait_until(lambda: "activation: window raised" in _log(ctl))


@pytest.mark.covers("behavior:app.state-dir-owned")
def test_a_second_launch_with_a_session_link_selects_that_session(launch, adapter):
    ctl = launch()
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second = assert_ok(ctl.request("session.new", name="linked"))["id"]
    ctl.wait_tree(lambda tree: _selected(tree) == [second])

    _second_launch(adapter, ctl, f"ngterm://session/{first}")
    ctl.wait_tree(lambda tree: _selected(tree) == [first])

    _second_launch(adapter, ctl, f"ngterm://session/{second.lower()}")
    ctl.wait_tree(lambda tree: _selected(tree) == [second])


@pytest.mark.covers("behavior:app.state-dir-owned")
def test_a_session_link_waits_for_its_session_and_leaves_the_selection(launch, adapter):
    """A link whose session is in no window is kept until it expires, and a later link replaces it."""
    ctl = launch()
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_tree(lambda tree: _selected(tree) == [second])

    _second_launch(adapter, ctl, f"ngterm://session/{uuid.uuid4()}")
    wait_until(lambda: _log(ctl).count("session link: opened from another app") == 1)
    assert _selected(ctl.tree()) == [second]

    _second_launch(adapter, ctl, f"ngterm://session/{first}")
    ctl.wait_tree(lambda tree: _selected(tree) == [first])
    assert find_session(ctl.tree(), second) is not None
