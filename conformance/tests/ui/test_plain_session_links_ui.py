"""Plain-text session links in a pane's output, as a user Ctrl-clicks them (upstream's
`0004-agterm-session-link-scheme.patch`, #1041): an agent such as Codex prints a session link's Markdown as plain
`label (url).` text, and the link is found with its `)` and `.` left out, so the click selects that session. A session
link of the agterm peer's scheme in a local pane selects nothing. Clicks are XTest input on the private Xvfb
(`agterm_conformance.link_clicks`)."""

import sys

import pytest
from agterm_conformance.link_clicks import active, ctrl_click, fill, shot
from agterm_conformance.match import assert_ok, find_session

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the pane runs a POSIX sh script"),
]

# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _xtest_host():
    if sys.platform != "linux":
        pytest.skip("the clicks are XTest input on the private Xvfb")


@pytest.mark.parametrize("tail", [").", "),", ")"])
@pytest.mark.covers("session.new", "session.text", "session.type", "tree")
def test_ctrl_click_on_a_plain_text_session_link_selects_its_session(ctl, ui, tail):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    source = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(source, "left")
        fill(ctl, ui, source, f"api (ngterm://session/{target.upper()}{tail}")
        assert not active(ctl, target)
        ctrl_click(ui)
        ctl.wait_tree(lambda tree: find_session(tree, target).get("active") is True)
        shot(ui, f"plain-link-selected{tail}")
    finally:
        ctl.request("session.close", source)
        ctl.request("session.close", target)


@pytest.mark.covers("session.new", "session.text", "session.type", "tree")
def test_ctrl_click_on_an_agterm_session_link_in_a_local_pane_selects_nothing(ctl, ui):
    target = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    witness = assert_ok(ctl.request("session.new", noSelect=True))["id"]
    source = assert_ok(ctl.request("session.new"))["id"]
    sessions = [source, target, witness]
    try:
        ctl.wait_mounted(source, "left")
        fill(ctl, ui, source, f"api (agterm://session/{target}).")
        ctrl_click(ui)
        shot(ui, "agterm-link-local")
        # a click on the build's own link, handled after the first one, proves the first one arrived and was dropped
        second = assert_ok(ctl.request("session.new"))["id"]
        sessions.append(second)
        ctl.wait_mounted(second, "left")
        fill(ctl, ui, second, f"api (ngterm://session/{witness}).")
        ctrl_click(ui)
        ctl.wait_tree(lambda tree: find_session(tree, witness).get("active") is True)
        assert not active(ctl, target)
    finally:
        for sid in sessions:
            ctl.request("session.close", sid)

