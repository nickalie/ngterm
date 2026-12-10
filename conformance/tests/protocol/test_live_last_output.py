"""A Live pane's command that prints and ends at once keeps its last output (upstream `603e53f0`, zmx patch 0007): the
session server sends its clients what they were not sent yet before it lets the session go, and the attach client
writes it to the pane's terminal before it leaves."""

import sys
import uuid

import pytest
from agterm_conformance.match import assert_ok, session_ids

WINDOWS = sys.platform == "win32"
# The line a `--wait` pane holds on once its command ended (Ghostty's `wait-after-command`).
HELD_PROMPT = r"Process exited\. Press any key to close the terminal\."
# Lines ahead of the last one: more than the terminal and the session's connection hold at once.
LINES = 20000

pytestmark = [
    pytest.mark.since("0.44.0"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the pane must be Live"),
]


def _command(marker):
    """Prints the numbers 1 to `LINES`, then `marker`, in two halves so no echo matches, and ends at once; valid in zsh,
    bash and fish alike."""
    head, tail = marker[:4], marker[4:]
    if WINDOWS:
        return f"1..{LINES}; Write-Output ('{head}' + '{tail}')"
    return f"seq 1 {LINES}; printf '%s%s\\n' {head} {tail}"


@pytest.mark.covers("session.new")
def test_a_live_command_that_prints_and_ends_at_once_keeps_its_last_output(launch):
    ctl = launch(settings={"restoreMode": "live"})
    marker = f"LO{uuid.uuid4().hex[:8].upper()}"
    sid = assert_ok(ctl.request("session.new", command=_command(marker), wait=True))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, HELD_PROMPT)
    ctl.wait_text(sid, rf"(?m)^{marker}$", all=True)
    ctl.wait_text(sid, rf"(?m)^{LINES}$", all=True)
    assert sid in session_ids(ctl.tree())
