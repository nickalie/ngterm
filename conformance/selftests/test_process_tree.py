import os
import subprocess
import sys

import pytest

from agterm_conformance import process_tree

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="reads the POSIX process tree")


@pytest.fixture(params=[True, False], ids=["proc", "ps"])
def reader(request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch) -> None:
    if request.param and not sys.platform.startswith("linux"):
        pytest.skip("only Linux has /proc")
    monkeypatch.setattr(process_tree, "LINUX", request.param)


@pytest.mark.usefixtures("reader")
def test_a_child_is_listed_under_its_parent_and_names_it() -> None:
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    try:
        assert child.pid in process_tree.children(os.getpid())
        assert process_tree.parent(child.pid) == os.getpid()
        assert process_tree.children(child.pid) == set()
    finally:
        child.kill()
        child.wait()
    assert child.pid not in process_tree.children(os.getpid())


@pytest.mark.usefixtures("reader")
def test_a_gone_process_has_no_children() -> None:
    child = subprocess.Popen([sys.executable, "-c", "pass"])
    child.wait()
    assert process_tree.children(child.pid) == set()


SLEEP = "__import__('time').sleep(30)"


def _row(pid: int) -> process_tree.Process:
    (row,) = [process for process in process_tree.table() if process.pid == pid]
    return row


def _take_terminal() -> None:
    import fcntl
    import termios

    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


@pytest.mark.usefixtures("reader")
def test_the_table_lists_a_child_with_its_parent_and_argv_and_no_terminal() -> None:
    child = subprocess.Popen(
        [sys.executable, "-c", SLEEP, "table-probe"], stdin=subprocess.DEVNULL, start_new_session=True
    )
    try:
        row = _row(child.pid)
        assert (row.parent, row.argv[1:], row.terminal) == (os.getpid(), ("-c", SLEEP, "table-probe"), False)
    finally:
        child.kill()
        child.wait()
    assert child.pid not in {process.pid for process in process_tree.table()}


@pytest.mark.usefixtures("reader")
def test_the_table_marks_a_process_that_has_a_controlling_terminal() -> None:
    controller, follower = os.openpty()
    try:
        child = subprocess.Popen(
            [sys.executable, "-c", SLEEP],
            stdin=follower,
            stdout=follower,
            stderr=follower,
            start_new_session=True,
            preexec_fn=_take_terminal,
        )
        try:
            assert _row(child.pid).terminal is True
        finally:
            child.kill()
            child.wait()
    finally:
        os.close(controller)
        os.close(follower)
