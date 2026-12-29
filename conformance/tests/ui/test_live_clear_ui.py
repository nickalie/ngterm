"""A clear of the screen in a Live pane: its rows are gone from the session too, so no reattach shows them again."""

import shlex

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_ok, find_session

CLEAR = "ctrl+shift+k"
# The prompt of sh, bash, zsh and fish, as a user and as root.
SHELL_PROMPT = r"[$#%>❯]\s*\Z"
CLEARED = r"\A(?![\s\S]*old-row)[\s\S]*echo half-typed\s*\Z"
ROWS = "i=0; while [ $i -lt 200 ]; do echo old-row-$i; i=$((i+1)); done"


def _session_rows(ctl, sid):
    """All the rows that the live session of `sid` holds, whatever its window shows."""
    listed = assert_ok(ctl.request(ctl.vocabulary.command("live.list")))[ctl.vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in listed if row.get("sessionID") == sid]
    return assert_ok(ctl.request(ctl.vocabulary.command("live.screen"), name=daemon, all=True))["text"]


@pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
@pytest.mark.requires("posix-command-line", reason="the typed line is a POSIX one")
@pytest.mark.upstream_bug(
    "live-cleared-rows-return-at-a-reattach",
    reason="`clear_screen` acts on the Ghostty surface alone (`Termio.clearScreen`), so zmx keeps the rows for "
    "`session text --all` and shows them at its next attach",
)
@pytest.mark.covers("live.screen", "behavior:pane.binding-actions", "behavior:restore.live-session-survives-relaunch")
def test_the_rows_of_a_cleared_screen_do_not_return_at_a_reattach(launch, ui_for):
    ctl = launch(settings={"restoreMode": "live"})
    with configured(ctl, f"keybind = {CLEAR}=clear_screen\n"):
        sid = assert_ok(ctl.request("session.new"))["id"]
        ctl.wait_mounted(sid, "left")
        ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
        ctl.wait_text(sid, SHELL_PROMPT)
        assert_ok(ctl.request("session.type", sid, text=f"sh -c {shlex.quote(ROWS)}\n"))
        ctl.wait_text(sid, rf"(?m)^old-row-199\s*$[\s\S]*{SHELL_PROMPT}")
        assert "old-row-0\n" in _session_rows(ctl, sid)
        assert_ok(ctl.request("session.type", sid, text="echo half-typed"))
        ctl.wait_text(sid, r"echo half-typed\s*\Z")

        ui_for(ctl).press(CLEAR)
        ctl.wait_text(sid, CLEARED, all=True)
        held = _session_rows(ctl, sid)
        assert "old-row" not in held, held

    ctl = launch.relaunch(ctl, user_quit=True)
    ctl.wait_mounted(sid, "left")
    # without `all` the text is what the window's own terminal shows after its attach
    ctl.wait_text(sid, CLEARED)
    ctl.wait_text(sid, CLEARED, all=True)
    assert_ok(ctl.request("session.type", sid, text="-command\n"))
    ctl.wait_text(sid, r"(?m)^half-typed-command\s*$")
