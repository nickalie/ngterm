"""The Rust adapter's Windows launch and stop, on a Windows host (the `windows-build` CI job, release, runs these):
the instance's environment and named pipe, the quit asked of its window, the kill and report of an app that does
not quit, and the process tree reaped by pid. The fake app (fake_app.py) stands in for the Rust build, run by this
Python."""

import json
import os
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace

import pytest
from agterm_conformance import transport, winproc
from agterm_conformance.impls import base
from agterm_conformance.impls.base import Instance, StopError
from agterm_conformance.impls.rust import RustAdapter
from agterm_conformance.vocabulary import LIVE, fnv1a64
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.skipif(sys.platform != "win32", reason="the Windows launch")

FAKE_APP = Path(__file__).with_name("fake_app.py")


# The interpreter itself: a venv's python.exe is a launcher that runs it as a child, which would leave the launched
# pid without the fake's window.
PYTHON = getattr(sys, "_base_executable", None) or sys.executable


class FakeRust(RustAdapter):
    """The Rust adapter running fake_app.py through this Python: Windows runs no script by its shebang."""

    def executable(self) -> list[str]:
        return [PYTHON, os.fspath(FAKE_APP)]


def fake_rust(request: pytest.FixtureRequest) -> FakeRust:
    tmp_path, monkeypatch = request.getfixturevalue("tmp_path"), request.getfixturevalue("monkeypatch")
    shell = tmp_path / "Git" / "bin" / "sh.exe"
    shell.parent.mkdir(parents=True)
    shell.write_bytes(b"")
    monkeypatch.setenv(base.POSIX_SHELL_VARIABLE, os.fspath(shell))
    monkeypatch.setenv("FAKE_LIVE_GROUP", "live")
    # the fake imports the harness's transport
    monkeypatch.setenv("PYTHONPATH", os.fspath(Path(__file__).resolve().parents[1]))
    fake = FakeRust(tmp_path / "stage" / "bin" / "ngterm.exe")
    fake._profile = base.NO_PROFILE
    return fake


@pytest.fixture
def adapter(request: pytest.FixtureRequest) -> FakeRust:
    return fake_rust(request)


@pytest.fixture
def launched(adapter: FakeRust, roots: list[Path]) -> Iterator[Instance]:
    instance = adapter.launch()
    yield instance
    if instance.process.poll() is None:
        adapter.stop(instance)


def fake_env(instance: Instance) -> dict[str, str]:
    return json.loads((instance.state_dir / "fake-env.json").read_text())


def test_the_instance_lives_under_its_root_and_serves_the_pipe_its_path_names(launched: Instance) -> None:
    env = fake_env(launched)
    root = launched.root.resolve()
    for name in ("HOME", "LOCALAPPDATA", "APPDATA", "NGTERM_STATE_DIR", "NGTERM_CONTROL_SOCKET"):
        assert Path(env[name]).resolve().is_relative_to(root), name
    # the system directories, then the POSIX tools beside the panes' sh, for a command line's `cmd.exe`
    tools = Path(os.environ[base.POSIX_SHELL_VARIABLE]).parents[1] / "usr" / "bin"
    assert env["PATH"] == f"{base.MINIMAL_PATH};{tools}"
    assert env["NGTERM_APP_ID"].startswith(base.DEFAULT_APP_ID + ".conformance.")
    assert not any(name.startswith("AGTERM_") for name in env)
    config = (launched.state_dir / "config" / "ghostty.conf").read_text()
    assert config.startswith(f"command = {os.environ[base.POSIX_SHELL_VARIABLE]}\n")
    # Git's sh is an interactive bash that is no login shell: its prompt comes from ~/.bashrc
    assert (launched.home / ".bashrc").read_text() == "PS1='$ '\n"
    assert not launched.socket.exists()
    assert launched.request("version").ok
    with transport.connect(launched.socket, 5) as conn:
        conn.sendall(b'{"cmd":"version"}\n')
        assert b'"ok": true' in conn.recv(65536)


def test_the_live_namespace_is_under_the_instances_local_app_data(launched: Instance) -> None:
    local = fake_env(launched)["LOCALAPPDATA"]
    digest = fnv1a64(os.path.realpath(launched.state_dir))
    assert launched.live_dir == f"{local}\\ngterm\\live\\{digest}"
    assert LIVE.socket_directory(launched.state_dir, "ngterm", launched.env) == launched.live_dir


def test_the_stop_asks_the_quit_of_the_apps_window(adapter: FakeRust, roots: list[Path]) -> None:
    instance = adapter.launch()
    adapter.stop(instance)
    assert instance.process.returncode == 0
    assert not instance.root.exists()


def test_an_app_ignoring_the_sessions_end_is_ended_and_reported(
    adapter: FakeRust, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_APP_MODE", "ignore-term")
    monkeypatch.setattr(base, "STOP_TIMEOUT", 1.0)
    instance = adapter.launch()
    with pytest.raises(StopError, match="did not exit within 1.0s of the session's end; ended by its pid; thread stacks in"):
        adapter.stop(instance)
    assert instance.process.poll() is not None
    assert (instance.state_dir / "fake-signals").read_text() == "ENDSESSION\n"
    log = instance.log.read_text(errors="replace")
    assert f"--- conformance: pid {instance.pid} did not exit within 1.0s of the session's end; its threads:" in log
    # the runner images carry the SDK's debugger; a machine without it says so in the log
    assert ("ntdll!" in log) if winproc.cdb_path() else ("cdb.exe is not installed" in log)


def test_an_app_without_its_quit_window_is_ended_and_reported(
    adapter: FakeRust, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_APP_MODE", "no-window")
    monkeypatch.setattr(base, "QUIT_WINDOW_WAIT", 0.3)
    instance = adapter.launch()
    with pytest.raises(StopError, match="showed no ngterm-system-window window to ask the quit of"):
        adapter.stop(instance)
    assert instance.process.poll() is not None


def test_the_stop_reaps_the_apps_process_tree_by_pid(
    adapter: FakeRust, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_CHILD", "1")
    monkeypatch.setattr(base, "REAP_TREE_GRACE", 0.3)
    instance = adapter.launch()
    pid = int((instance.state_dir / "fake-child").read_text())
    child = winproc.Process(pid, instance.pid, "python.exe", winproc.creation_time(pid))
    assert child in winproc.descendants([winproc.Process(instance.pid, 0, "", instance.launched[0][1])])
    adapter.stop(instance)
    assert not winproc.alive(child)


def test_the_stop_reaps_a_program_whose_launcher_left(
    adapter: FakeRust, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_CHILD", "orphan")
    monkeypatch.setattr(base, "REAP_TREE_GRACE", 0.3)
    instance = adapter.launch()
    pid = int((instance.state_dir / "fake-grandchild").read_text())
    orphan = winproc.Process(pid, 0, "python.exe", winproc.creation_time(pid))
    # its parent is gone: the process table no longer leads from the app to it
    app = winproc.Process(instance.pid, 0, "", instance.launched[0][1])
    assert orphan.pid not in {process.pid for process in winproc.descendants([app])}
    adapter.stop(instance)
    assert not winproc.alive(orphan)


def test_a_relaunch_runs_again_and_the_stop_reaps_both_trees(
    adapter: FakeRust, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_CHILD", "1")
    monkeypatch.setattr(base, "REAP_TREE_GRACE", 0.3)
    first = adapter.launch()
    first_child = int((first.state_dir / "fake-child").read_text())
    relaunched = adapter.relaunch(first)
    assert first.process.returncode == 0
    assert [process.pid for process, _ in relaunched.launched] == [first.pid, relaunched.pid]
    second_child = int((relaunched.state_dir / "fake-child").read_text())
    children = [winproc.Process(pid, 0, "", winproc.creation_time(pid)) for pid in (first_child, second_child)]
    adapter.stop(relaunched)
    assert not any(winproc.alive(child) for child in children)


def test_a_launch_beside_outliving_its_timeout_is_ended_by_pid(
    launched: Instance, adapter: FakeRust, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_APP_MODE", "silent")
    beside = adapter.launch_beside(launched, timeout=2)
    assert beside.returncode is None


def test_the_leftover_check_finds_a_session_server_by_its_argv_and_its_sessions(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    live_dir = r"C:\Users\u\AppData\Local\ngterm\live\0123456789abcdef"
    table = [
        winproc.Process(10, 1, "ngterm-session.exe", 100),
        winproc.Process(11, 10, "conhost.exe", 101),
        winproc.Process(12, 10, "sh.exe", 102),
        winproc.Process(13, 12, "cat.exe", 103),
        # a pid reused after the server started: not its child
        winproc.Process(14, 10, "other.exe", 50),
        winproc.Process(20, 1, "NGTERM-SESSION.EXE", 100),
        winproc.Process(30, 1, "ngterm-session.exe", 100),
    ]
    argv = {
        10: [r"C:\stage\bin\ngterm-session.exe", "server", live_dir],
        20: [r"C:\stage\bin\NGTERM-SESSION.EXE", "server", live_dir.upper()],
        30: [r"C:\stage\bin\ngterm-session.exe", "server", live_dir + "0"],
    }
    monkeypatch.setattr(winproc, "processes", lambda: table)
    monkeypatch.setattr(winproc, "command_line", argv.get)
    found = sorted(pid for pid, _, _ in base.find_leftovers(live_dir, LIVE))
    assert found == [10, 11, 12, 13, 20]


def test_posix_shell_is_found_and_a_missing_one_refused(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    shell = tmp_path / "sh.exe"
    shell.write_bytes(b"")
    assert base.posix_shell({base.POSIX_SHELL_VARIABLE: os.fspath(shell), "PATH": ""}) == os.fspath(shell)
    monkeypatch.setattr(base, "GIT_SHELL_DEFAULT", os.fspath(tmp_path / "none" / "sh.exe"))
    with pytest.raises(base.LaunchError, match="no POSIX sh for the panes"):
        base.posix_shell({"PATH": os.fspath(tmp_path / "empty")})


# A console program that quits on Ctrl+Break and says so; it notes when its handler is in place.
CTRL_BREAK_PROGRAM = """\
import signal
import sys
import time
from pathlib import Path


def quit(*_):
    Path(sys.argv[1]).write_text("ctrl-break")
    sys.exit(0)


signal.signal(signal.SIGBREAK, quit)
Path(sys.argv[2]).write_text("ready")
while True:
    time.sleep(0.1)
"""


def test_an_app_on_a_console_of_its_own_quits_on_that_consoles_ctrl_break(tmp_path: Path) -> None:
    quit, ready = tmp_path / "quit", tmp_path / "ready"
    env = {**os.environ, "HOME": os.fspath(tmp_path)}
    command = [PYTHON, "-I", "-c", CTRL_BREAK_PROGRAM, os.fspath(quit), os.fspath(ready)]
    process = base._spawn(command, env, tmp_path / "app.log", "wb", console=True)
    try:
        assert wait_until(ready.exists, timeout=30)
        app = SimpleNamespace(process=process, console_quit=True, quit_window_class=None)
        assert base._end_windows_app(app) is None
        assert quit.read_text() == "ctrl-break"
        assert process.returncode == 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(10)


def test_a_ctrl_break_whose_helper_hangs_is_reported_unsent(monkeypatch: pytest.MonkeyPatch) -> None:
    from agterm_conformance import clock

    def hang(argv, timeout, **options):
        raise subprocess.TimeoutExpired(argv, timeout)

    monkeypatch.setattr(clock, "run", hang)
    assert winproc.console_ctrl_break(4, 0.5) == "its helper still ran after 0.5s"


def test_an_app_that_ended_before_its_ctrl_break_is_not_reported(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    env = {**os.environ, "HOME": os.fspath(tmp_path)}
    process = base._spawn([PYTHON, "-I", "-c", "pass"], env, tmp_path / "app.log", "wb", console=True)
    process.wait(30)
    monkeypatch.setattr(winproc, "console_ctrl_break", lambda pid, timeout: "AttachConsole: error 31")
    app = SimpleNamespace(process=process, console_quit=True, quit_window_class=None)
    assert base._end_windows_app(app) is None


def test_a_headless_origin_taking_no_ctrl_break_is_ended_by_pid_and_its_tree_reaped(
    adapter: FakeRust, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    from agterm_conformance import remote_origin

    monkeypatch.setenv("FAKE_CHILD", "1")
    monkeypatch.setattr(base, "REAP_TREE_GRACE", 0.3)
    spawn = base._spawn

    def as_fake(command, *rest, **options):
        return spawn([PYTHON, os.fspath(FAKE_APP), *command[1:]], *rest, **options)

    monkeypatch.setattr(base, "_spawn", as_fake)
    monkeypatch.setattr(winproc, "console_ctrl_break", lambda pid, timeout: "AttachConsole: error 5")
    instance = remote_origin.launch_headless(adapter, Path("ngterm-headless.exe"))
    pid = int((instance.state_dir / "fake-child").read_text())
    child = winproc.Process(pid, instance.pid, "python.exe", winproc.creation_time(pid))
    with pytest.raises(StopError, match="took no Ctrl\\+Break"):
        adapter.stop(instance)
    assert not winproc.alive(child)
