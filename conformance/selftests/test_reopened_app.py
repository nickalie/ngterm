"""An app that quits and starts itself again, as a live sessions reset does: the harness finds the new process by the
instance's own state directory (by its own job on Windows) and ends it, with or without an `adopt`. The fake app
(fake_app.py) stands in for the Rust build."""

import os
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

import pytest
from agterm_conformance import adopted_process, clock, winproc
from agterm_conformance.impls import base
from agterm_conformance.impls.base import Adapter, Instance, LeftoverProcesses, NotServing, StopError
from agterm_conformance.impls.rust import RustAdapter
from agterm_conformance.plugin import Launcher
from agterm_conformance.wait import wait_until
from sleeper import install_sleeper

pytestmark = pytest.mark.skipif(sys.platform == "darwin", reason="no process adoption on macOS")

WINDOWS = sys.platform == "win32"


@pytest.fixture
def adapter(request: pytest.FixtureRequest) -> Adapter:
    if WINDOWS:
        from test_windows_launch import fake_rust

        return fake_rust(request)
    return RustAdapter(request.getfixturevalue("fake_bin"))


def _reset(instance: Instance, gate: Path | None = None) -> None:
    assert instance.request("fake.reset", **({"gate": os.fspath(gate)} if gate else {})).ok


def _of(instance: Instance) -> list[int]:
    """The pids that still hold the instance's state directory in their environment, or are in its job."""
    if WINDOWS:
        return instance.job.process_ids() if instance.job else []
    return [pid for pid, _, _, words in base.processes() if f"NGTERM_STATE_DIR={instance.state_dir}" in words]


def test_an_app_that_starts_again_is_adopted_and_stopped(adapter: Adapter, roots: list[Path]) -> None:
    first = adapter.launch()
    _reset(first)
    second = adapter.adopt(first)
    assert first.process.poll() == 0 and second.pid != first.pid
    assert second.request("version").ok and second.state_dir == first.state_dir
    adapter.stop(second)
    assert second.process.poll() == 0 and _of(second) == []
    assert not second.root.exists()


def test_a_stop_ends_the_app_that_started_again_and_no_test_adopted(
    adapter: Adapter, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    """A test that fails right after the reset: the teardown knows only the first process."""
    other = adapter.launch()
    launcher = Launcher(adapter)
    instance = launcher().instance
    _reset(instance)
    instance.process.wait(10)
    ended = _record_the_ends(monkeypatch)
    try:
        launcher.stop_all()
        assert [pid for pid in ended if pid != instance.pid] != [], "the stop ended no second process"
        assert not any(adopted_process.alive(pid) for pid in ended)
        assert _of(instance) == [] and not instance.root.exists()
        assert other.request("version").ok, "the stop ended another instance of the same program"
    finally:
        adapter.stop(other)


def _record_the_ends(monkeypatch: pytest.MonkeyPatch) -> list[int]:
    ended: list[int] = []
    terminate: Callable[[Instance], str | None] = base._terminate_app

    def recorded(instance: Instance) -> str | None:
        ended.append(instance.pid)
        return terminate(instance)

    monkeypatch.setattr(base, "_terminate_app", recorded)
    return ended


def test_a_stop_ends_the_helper_that_has_not_started_the_app_yet(
    adapter: Adapter, roots: list[Path], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(base, "LAUNCH_TIMEOUT", 0.5)
    monkeypatch.setattr("agterm_conformance.impls.rust.RELAUNCH_TIMEOUT", 0.5)
    instance = adapter.launch()
    _reset(instance, gate=tmp_path / "never")
    instance.process.wait(10)
    wait_until(lambda: _of(instance))
    adapter.stop(instance)
    assert _of(instance) == [] and not instance.root.exists()


@pytest.mark.skipif(WINDOWS, reason="the fake's quit window only ends it")
def test_a_stop_ends_the_app_that_its_own_quit_starts_again(
    adapter: Adapter, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    """A reset that still waits for its quit when the test ends: the stop's SIGTERM is that quit."""
    monkeypatch.setenv("FAKE_TERM", "reset")
    instance = adapter.launch()
    adapter.stop(instance)
    assert _of(instance) == [] and not instance.root.exists()


@pytest.mark.skipif(WINDOWS, reason="the fake's quit window only ends it")
def test_a_stop_kills_an_app_that_each_quit_starts_again_and_reports_it(
    adapter: Adapter, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FAKE_TERM", "reset-always")
    instance = adapter.launch()
    with pytest.raises(StopError, match=f"the app started again {base.REOPENS} times"):
        adapter.stop(instance)
    assert _of(instance) == []


def test_an_adopt_of_an_app_that_nothing_starts_again_fails_and_stops(adapter: Adapter, roots: list[Path]) -> None:
    instance = adapter.launch()
    if WINDOWS:
        winproc.ask_to_end(instance.pid, "ngterm-system-window")
    else:
        instance.process.terminate()
    clock.wait_process(instance.process, 30)
    with pytest.raises(NotServing, match="nothing opened .* again within 0.5s of the quit"):
        adapter.adopt(instance, timeout=0.5)
    assert _of(instance) == []


def test_a_second_launch_gets_the_environment_of_the_instance_and_its_arguments(
    adapter: Adapter, roots: list[Path]
) -> None:
    instance = adapter.launch()
    try:
        instance.env["FAKE_APP_MODE"] = "exit"
        second = adapter.launch_again(instance, "ngterm://session/x")
        assert (second.returncode, second.stderr.splitlines()) == (3, ["fake app: refusing to start"])
        assert second.socket == instance.socket
        assert (instance.state_dir / "fake-arguments").read_text() == "ngterm://session/x"
        assert instance.request("version").ok
    finally:
        adapter.stop(instance)


@pytest.mark.skipif(WINDOWS, reason="the stand-in server is a POSIX script")
def test_a_stop_ends_the_sessions_of_an_app_that_is_gone_through_their_server_and_reports_them(
    adapter: Adapter, roots: list[Path], fake_bin: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(base, "LEFTOVER_GRACE", 0)
    instance = adapter.launch()
    left = tmp_path / "left"
    session = subprocess.Popen(install_sleeper(left) + ["120"], env={**os.environ, "NGTERM_LIVE_DIR": instance.live_dir})
    server = fake_bin.with_name("ngterm-session")
    server.write_text(
        f'#!/bin/sh\n[ "$NGTERM_LIVE_DIR" = "{instance.live_dir}" ] || exit 1\n'
        f'case "$*" in "list --short") echo one;; "kill --force one") kill {session.pid}; echo killed session one;; esac\n'
    )
    server.chmod(0o755)
    try:
        instance.process.kill()
        instance.process.wait(10)
        with pytest.raises(LeftoverProcesses, match=rf"{session.pid} ") as raised:
            adapter.stop(instance)
        assert raised.value.__notes__ == ["killed session one"]
        assert session.wait(10) != 0
    finally:
        session.kill()
        session.wait()


@pytest.mark.skipif(WINDOWS, reason="the stand-in server is a POSIX script")
def test_a_stop_reports_why_the_server_did_not_end_the_sessions_of_an_app_that_is_gone(
    adapter: Adapter, roots: list[Path], fake_bin: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(base, "LEFTOVER_GRACE", 0)
    instance = adapter.launch()
    session = subprocess.Popen(
        install_sleeper(tmp_path / "left") + ["120"], env={**os.environ, "NGTERM_LIVE_DIR": instance.live_dir}
    )
    server = fake_bin.with_name("ngterm-session")
    server.write_text('#!/bin/sh\necho "the server refused the client" >&2\nexit 1\n')
    server.chmod(0o755)
    try:
        instance.process.kill()
        instance.process.wait(10)
        with pytest.raises(LeftoverProcesses, match=rf"{session.pid} ") as raised:
            adapter.stop(instance)
        assert raised.value.__notes__ == [
            "the session server did not end them: list exited with 1: the server refused the client"
        ]
    finally:
        session.kill()
        session.wait()
