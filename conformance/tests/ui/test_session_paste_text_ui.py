"""`ngtermctl session paste --stdin` (upstream #1091) leaves the desktop's clipboard alone: the text goes into the pane,
the program that copied keeps the clipboard, and a later clipboard paste gives what that program copied.

The clipboard owner comes from agterm_conformance/x11_transfer.py on the instance's own X display (Linux ui layer), so
nothing reaches the desktop's clipboard. It exits when another client takes the clipboard from it."""

import re
import sys

import pytest
from agterm_conformance.match import assert_ok
from agterm_conformance.plugin import Cli
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.x11_transfer import TEXT, ClipboardOwner

pytestmark = pytest.mark.requires("posix-command-line", reason="the pane's POSIX shell shows the pasted text")


# Not a skipif marker: those run before `requires`, and `--must-pass` excuses only a skip for a lacking capability.
@pytest.fixture(scope="module", autouse=True)
def _x11_host():
    if sys.platform != "linux":
        pytest.skip("the clipboard owner is an X11 client on the private Xvfb")


@pytest.mark.since("0.45.0")
@pytest.mark.covers("cli:session paste", "session.paste.text", "session.paste")
@pytest.mark.requires(
    "private-clipboard",
    reason="the test's clipboard owner would replace the clipboard the desktop shares with the user's session",
)
def test_a_stdin_paste_leaves_the_clipboard_to_the_program_that_copied(launch, adapter, tmp_path):
    ctl = launch()
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.select", sid))
    with ClipboardOwner(ctl.instance.ui.display, {TEXT[0]: b"copied-before"}, tmp_path) as owner:
        result = Cli(adapter.ctl_path, ctl.instance, adapter.ctl_name)(
            "session", "paste", "--stdin", "--target", sid, input="from-stdin"
        )
        assert (result.returncode, result.stdout, result.stderr) == (0, "ok\n", ""), result.argv
        ctl.wait_text(sid, "from-stdin")
        assert_ok(ctl.request("session.paste", sid))
        ctl.wait_text(sid, re.escape("from-stdincopied-before"))
        assert owner.process.poll() is None, "the app took the clipboard from the program that copied"


# -- ported ahead of the level: `session paste --stdin` below 0.45.0 (ported_ahead)

test_a_stdin_paste_leaves_the_clipboard_to_the_program_that_copied_below_the_level = ported_ahead(
    test_a_stdin_paste_leaves_the_clipboard_to_the_program_that_copied
)
