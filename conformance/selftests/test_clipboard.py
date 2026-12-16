"""The marker and the lock of the tests that use a clipboard (agterm_conformance/clipboard.py)."""

import subprocess
import sys

import pytest
from agterm_conformance import clipboard
from agterm_conformance.wait import WaitTimeout
from agterm_conformance.windows_clipboard import CF_UNICODETEXT, WindowsClipboard, html_fragment

HOLD = """
import sys
from pathlib import Path
from agterm_conformance import clipboard
with clipboard.alone(Path(sys.argv[1])):
    print("held", flush=True)
    sys.stdin.read()
"""


@pytest.fixture
def other_run(tmp_path):
    """Another run that holds the lock at the path it returns, until its stdin closes or it is killed."""
    path = tmp_path / "lock"
    process = subprocess.Popen(
        [sys.executable, "-c", HOLD, str(path)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    assert process.stdout.readline() == "held\n"
    yield path, process
    process.kill()
    process.communicate()


def test_the_lock_waits_for_the_run_that_holds_it(other_run):
    path, process = other_run
    with pytest.raises(WaitTimeout, match="the clipboard lock, which another run holds"):
        with clipboard.alone(path, timeout=0.2):
            pytest.fail("two runs had the clipboard")
    process.communicate()
    with clipboard.alone(path, timeout=10):
        pass


def test_a_killed_run_lets_the_lock_go(other_run):
    path, process = other_run
    process.kill()
    process.wait()
    with clipboard.alone(path, timeout=10):
        pass


@pytest.mark.parametrize(
    ("platform", "environ", "runs"),
    [
        ("linux", {}, True),
        ("win32", {}, False),
        ("win32", {"CI": "true"}, True),
        ("win32", {clipboard.DESKTOP_VARIABLE: "1"}, True),
        ("win32", {clipboard.DESKTOP_VARIABLE: "0"}, False),
        ("darwin", {}, False),
    ],
)
def test_only_a_throwaway_desktop_gives_its_clipboard(platform, environ, runs):
    assert (clipboard.refusal(platform, environ) is None) is runs


def _shared_desktop(pytester, monkeypatch):
    """Runs in this process see a desktop with one clipboard, and report each hold of its lock in `order`."""
    import contextlib

    order = []

    @contextlib.contextmanager
    def alone():
        order.append("lock")
        yield
        order.append("free")

    monkeypatch.setattr(clipboard, "is_shared", lambda platform=sys.platform: True)
    monkeypatch.setattr(clipboard, "alone", alone)
    monkeypatch.setattr(pytest, "clipboard_order", order, raising=False)
    pytester.makepyfile(
        """
        import pytest

        @pytest.fixture
        def step():
            pytest.clipboard_order.append("setup")
            yield
            pytest.clipboard_order.append("teardown")

        @pytest.mark.clipboard
        def test_marked(step):
            pytest.clipboard_order.append("test")

        def test_plain(step):
            pass
        """
    )
    return order


def test_a_marked_test_holds_the_desktops_clipboard_around_its_fixtures(pytester, monkeypatch):
    order = _shared_desktop(pytester, monkeypatch)
    pytester.runpytest_inprocess().assert_outcomes(passed=2)
    assert order == ["lock", "setup", "test", "teardown", "free", "setup", "teardown"]


def test_a_marked_test_is_skipped_before_it_launches_on_a_desktop_in_use(pytester, monkeypatch, fake_bin):
    monkeypatch.setattr(clipboard, "refusal", lambda: "a desktop in use")
    pytester.makepyfile(
        """
        import pytest

        @pytest.mark.clipboard
        def test_marked(launch):
            pytest.fail("ran")
        """
    )
    result = pytester.runpytest_inprocess("--impl", "swift-macos", "--bin", str(fake_bin), "-rs")
    result.assert_outcomes(skipped=1)
    result.stdout.fnmatch_lines(["*a desktop in use*"])


@pytest.mark.parametrize(
    ("mark", "message"),
    [
        ("", "*needs the clipboard marker*"),
        ("@pytest.mark.clipboard('primary')", "*clipboard takes no arguments*"),
    ],
)
def test_the_fixture_needs_the_plain_marker(pytester, mark, message):
    pytester.makepyfile(f"import pytest\n{mark}\ndef test_it(clipboard): pass")
    result = pytester.runpytest_inprocess()
    assert result.ret == pytest.ExitCode.USAGE_ERROR
    result.stderr.fnmatch_lines([message])


def test_an_html_format_block_gives_the_fragment_alone():
    block = b"Version:0.9\r\nStartHTML:00\r\n<html><body><!--StartFragment--><b>x</b><!--EndFragment--></body></html>\0"
    assert html_fragment(block) == b"<b>x</b>"


def test_the_text_of_the_windows_clipboard_has_the_line_ends_of_the_other_platforms(monkeypatch):
    blocks = {CF_UNICODETEXT: "one\r\ntwo\0rest of the block".encode("utf-16-le")}
    monkeypatch.setattr(WindowsClipboard, "_read", lambda self, kind: blocks.get(kind))
    assert object.__new__(WindowsClipboard).text() == "one\ntwo"
