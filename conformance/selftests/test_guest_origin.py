"""The guest origin (`agterm_conformance.guest_origin`) on one Linux host: the command that WSL runs on a Windows host
runs here as a plain child, so the requests, the relay to the control socket, the guest's files and the stop are the
real ones. The fake app stands in for `ngterm-headless`, behind the machine's own sshd."""

import os
import shlex
import subprocess
import sys
import time
from pathlib import Path

import pytest
from agterm_conformance import guest_origin, transport
from agterm_conformance.guest_origin import GuestError, GuestOrigin, GuestPath, configured_command, make_origin
from agterm_conformance.impls import base
from agterm_conformance.impls.rust import RustAdapter
from agterm_conformance.remote_origin import ORIGIN_HOST, RemoteOrigin

pytestmark = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the guest is Linux")

SUITE = Path(guest_origin.__file__).resolve().parents[1]
CTL = "#!/bin/sh\nprintf '%s\\n' \"ctl $*\" \"$NGTERM_STATE_DIR\"\n"


@pytest.fixture
def stage(tmp_path: Path, fake_bin: Path) -> Path:
    """A staged build whose server is the fake app; its CLI prints what it was asked."""
    programs = tmp_path / "stage" / "bin"
    programs.mkdir(parents=True)
    (programs / "ngterm-headless").symlink_to(fake_bin)
    (programs / "ngtermctl").write_text(CTL)
    (programs / "ngtermctl").chmod(0o755)
    return programs.parent


@pytest.fixture
def command(stage: Path) -> list[str]:
    return [
        "env", f"PYTHONPATH={SUITE}", sys.executable, "-m", "agterm_conformance.guest_origin", "--stage", str(stage),
    ]


@pytest.fixture
def origin(command: list[str], tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    monkeypatch.delenv("CI", raising=False)
    started = GuestOrigin(RustAdapter(None), tmp_path / "viewer", command)
    try:
        yield started.start()
    finally:
        started.stop()


def _login(origin: GuestOrigin, command: str, *options: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [origin.viewer_path[0] / "ssh", *options, "-o", "BatchMode=yes", ORIGIN_HOST, command],
        capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=60,
    )


def _processes_of(root: Path) -> list[int]:
    return [pid for pid, _, _, words in base.processes() if any(str(root) in word for word in words)]


def test_a_request_reaches_the_guests_server_and_a_login_its_cli(origin: GuestOrigin) -> None:
    reply = origin.instance.request("version")
    assert reply.ok and reply.result == origin.instance.version
    assert not origin.instance.socket.exists(), "the socket is the guest's"
    done = _login(origin, "ngtermctl version")
    assert done.stdout.splitlines() == ["ctl version", str(origin.instance.state_dir)], done


def test_a_severed_link_ends_an_open_login_and_a_later_one_connects(origin: GuestOrigin) -> None:
    ssh = [origin.viewer_path[0] / "ssh", "-o", "BatchMode=yes", ORIGIN_HOST, "echo in; sleep 60"]
    with subprocess.Popen(ssh, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True) as process:
        assert process.stdout.readline() == "in\n"
        origin.sever()
        assert process.wait(20) == 255
    assert _login(origin, "echo again").stdout == "again\n"


def test_an_unanswered_sshd_takes_no_login_until_the_block_ends(origin: GuestOrigin) -> None:
    with origin.machine.unanswered():
        assert _login(origin, "true", "-o", "ConnectTimeout=2").returncode == 255
        assert origin.instance.request("version").ok, "the server still answers"
    assert _login(origin, "true").returncode == 0


def test_a_test_writes_and_reads_the_origins_files_by_the_guests_paths(origin: GuestOrigin) -> None:
    folder = origin.instance.root / "pages"
    assert isinstance(folder, GuestPath) and not folder.exists()
    folder.mkdir()
    folder.mkdir(exist_ok=True)
    page = folder / "page.html"
    page.write_text("<p>é\n")
    assert page.read_text() == "<p>é\n" and _login(origin, f"cat {page}").stdout == "<p>é\n"
    (folder / "flag").touch()
    assert (folder / "flag").exists()
    with pytest.raises(GuestError, match="FileExistsError"):
        folder.mkdir()


def test_the_guest_refuses_a_path_outside_the_origins_roots(origin: GuestOrigin, tmp_path: Path) -> None:
    outside = GuestPath(str(tmp_path / "outside"), channel=origin.channel)
    with pytest.raises(GuestError, match="not under the origin's roots"):
        outside.write_text("x")
    with pytest.raises(GuestError, match="not under the origin's roots"):
        (origin.instance.root / ".." / "outside").touch()
    assert not (tmp_path / "outside").exists()


def test_the_stop_ends_the_server_and_its_relay_and_keeps_the_logs(
    origin: GuestOrigin, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(base.KEEP_LOGS_VARIABLE, str(tmp_path / "kept"))
    root, socket = origin.instance.root, origin.instance.socket
    assert _processes_of(root)
    origin.stop()
    assert not Path(root).exists() and not root.exists()
    assert _processes_of(root) == []
    with pytest.raises(OSError):
        transport.connect(socket, 1)
    assert {path.name for path in (tmp_path / "kept").rglob("*.log")} >= {"app.log", "sshd.log"}


def test_an_ended_viewer_leaves_no_origin_and_an_ended_guest_fails_the_stop(origin: GuestOrigin) -> None:
    root = Path(str(origin.instance.root))
    assert root.exists() and _processes_of(root)
    origin.channel.close()
    assert not root.exists() and _processes_of(root) == []
    with pytest.raises(GuestError, match="stop: the guest origin has ended"):
        origin.stop()


@pytest.mark.parametrize(("ci", "ends"), [(None, pytest.skip.Exception), ("1", pytest.exit.Exception)])
def test_a_guest_that_lacks_a_program_skips_the_viewers_test_and_ends_a_ci_run(
    origin: GuestOrigin, tmp_path: Path, command: list[str], stage: Path, monkeypatch: pytest.MonkeyPatch, ci, ends
) -> None:
    """`origin` has started, so this host lacks nothing else. The guest has no `CI`, as in WSL."""
    (stage / "bin" / "ngterm-headless").unlink()
    if ci is not None:
        monkeypatch.setenv("CI", ci)
    started = GuestOrigin(RustAdapter(None), tmp_path / "second-viewer", ["env", "-u", "CI", *command])
    try:
        with pytest.raises(ends, match="no executable ngterm-headless"):
            started.start()
    finally:
        started.stop()


def test_a_guest_that_does_not_answer_is_ended(tmp_path: Path) -> None:
    channel = guest_origin.Channel(["sh", "-c", "echo lost >&2; exec sleep 60"], tmp_path / "log")
    started = time.monotonic()
    with pytest.raises(GuestError, match="no answer from the guest origin in 0.5 s: lost"):
        channel.call("start", timeout=0.5)
    with pytest.raises(GuestError):
        channel.call("stop")
    channel.close()
    assert time.monotonic() - started < 20 and channel.process.returncode is not None


def test_the_configured_command_chooses_the_guest_and_its_capabilities(monkeypatch: pytest.MonkeyPatch, tmp_path: Path):
    words = ["wsl.exe", "-d", "a distribution", "--", "python3"]
    environ = {base.GUEST_ORIGIN_VARIABLE: shlex.join(words)}
    assert base.origin_capabilities(environ) == {"posix-origin"}
    assert base.origin_capabilities({}) == {"posix-origin", "desktop-origin"}
    monkeypatch.setattr(base, "WINDOWS", True)
    assert base.origin_capabilities({}) == frozenset()

    monkeypatch.setenv(base.GUEST_ORIGIN_VARIABLE, environ[base.GUEST_ORIGIN_VARIABLE])
    assert configured_command() == words
    adapter = RustAdapter(None)
    assert isinstance(make_origin(adapter, tmp_path, "headless", {}, words), GuestOrigin)
    assert isinstance(make_origin(adapter, tmp_path, "instance", {}, None), RemoteOrigin)
    with pytest.raises(ValueError, match="requires desktop-origin"):
        make_origin(adapter, tmp_path, "instance", {}, words)
    monkeypatch.delenv(base.GUEST_ORIGIN_VARIABLE)
    assert configured_command() is None and os.environ.get(base.GUEST_ORIGIN_VARIABLE) is None
