import os
import signal
import subprocess
import sys
from pathlib import Path

import pytest

from agterm_conformance import adopted_process, process_tree
from agterm_conformance.wait import wait_until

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


@pytest.mark.parametrize("proc", [True, False], ids=["proc", "signal"])
def test_a_process_is_alive_until_its_end(proc: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    if not proc:
        monkeypatch.setattr(adopted_process, "PROC_ROOT", tmp_path / "no-proc")
    elif not sys.platform.startswith("linux"):
        pytest.skip("only Linux has /proc")
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    try:
        assert adopted_process.alive(child.pid)
    finally:
        child.kill()
        child.wait()
    assert not adopted_process.alive(child.pid)


def test_identity_names_the_start_and_the_state_until_the_end() -> None:
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    try:
        started, state = process_tree.identity(child.pid)
        assert started and not state.startswith("T")
        os.kill(child.pid, signal.SIGSTOP)
        assert wait_until(lambda: process_tree.identity(child.pid)[1].startswith("T"))
        assert process_tree.identity(child.pid)[0] == started
        child.kill()
        assert wait_until(lambda: process_tree.identity(child.pid) is None), "a zombie is gone"
    finally:
        child.kill()
        child.wait()
    assert process_tree.identity(child.pid) is None
