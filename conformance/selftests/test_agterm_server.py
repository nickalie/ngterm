"""The real agterm origin's harness (`agterm_conformance.agterm_server`) without the release: which one it asks for, a
release that is not there, and a stop that ends the server and what it left. The server and its zmx are stand-ins."""

import os
import sys
from pathlib import Path

import pytest
from agterm_conformance import agterm_server
from agterm_conformance.agterm_server import AgtermServer, cached_release, upstream_tag
from agterm_conformance.impls import base

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="upstream releases agterm-server for Linux alone")


def test_the_server_is_the_catalogs_upstream_release(tmp_path: Path) -> None:
    release, reason = cached_release(tmp_path)
    assert release is None
    assert upstream_tag().startswith("v") and reason.endswith(f"fetch_reference.py --server --tag {upstream_tag()}")


@pytest.mark.parametrize(("ci", "outcome"), [("1", pytest.exit.Exception), ("", pytest.skip.Exception)])
def test_a_missing_release_ends_a_ci_run_and_skips_elsewhere(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, ci: str, outcome: type[BaseException]
) -> None:
    monkeypatch.setenv("CI", ci)
    monkeypatch.setattr(agterm_server, "find_openssh", lambda: ({}, None))
    monkeypatch.setattr(agterm_server, "cached_release", lambda: (None, "not in the cache"))
    server = AgtermServer(tmp_path)
    with pytest.raises(outcome, match="not in the cache"):
        server.start()
    server.stop()


@pytest.mark.parametrize("searched", ["LOGIN_PATH", "LISTING_PATH"])
def test_an_installed_ngtermctl_skips_the_origin_naming_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, searched: str
) -> None:
    monkeypatch.delenv("CI", raising=False)
    monkeypatch.setattr(agterm_server, "find_openssh", lambda: ({}, None))
    monkeypatch.setattr(agterm_server, "cached_release", lambda: (object(), None))
    for name in ("LOGIN_PATH", "LISTING_PATH"):
        (tmp_path / name).mkdir()
        monkeypatch.setattr(agterm_server, name, os.fspath(tmp_path / name))
    installed = _program(tmp_path / searched / "ngtermctl", "")
    with pytest.raises(pytest.skip.Exception, match=installed):
        AgtermServer(tmp_path).start()


def _program(path: Path, body: str) -> str:
    path.write_text(f"#!{sys.executable}\n{body}")
    path.chmod(0o755)
    return str(path)


class _Release:
    def __init__(self, directory: Path) -> None:
        self.server = _program(directory / "agterm-server", _SERVER)


# Serves `version` and an empty tree, beside two zmx daemons no session of it owns. Each daemon is a process of its own
# that ignores SIGTERM and records its pid in the directory of the server's program.
_SERVER = """
import json, os, signal, socket, subprocess, sys
DAEMON = '''
import os, signal, socket, sys
signal.signal(signal.SIGTERM, signal.SIG_IGN)
path, pids = sys.argv[1:]
listener = socket.socket(socket.AF_UNIX)
listener.bind(path)
with open(os.path.join(pids, os.path.basename(path) + ".pid"), "w") as file:
    file.write(str(os.getpid()))
print(flush=True)
signal.alarm(120)  # its own end, if the stop leaves it
signal.pause()
'''
signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
directory = os.path.join(os.environ["XDG_RUNTIME_DIR"], "agterm-zmx-0")
os.mkdir(directory)
for name in ("agterm-first", "agterm-second"):
    command = [sys.executable, "-c", DAEMON, os.path.join(directory, name), os.path.dirname(sys.argv[0])]
    daemon = subprocess.Popen(command, stdout=subprocess.PIPE, start_new_session=True)
    daemon.stdout.readline()
listener = socket.socket(socket.AF_UNIX)
listener.bind(os.path.join(sys.argv[sys.argv.index("--state-dir") + 1], "agterm.sock"))
listener.listen()
while True:
    client, _ = listener.accept()
    request = json.loads(client.makefile().readline())
    result = {"tree": {"workspaces": []}} if request["cmd"] == "tree" else {}
    client.sendall(json.dumps({"ok": True, "result": result}).encode() + b"\\n")
    client.close()
"""


@pytest.mark.parametrize("logs_fail", [False, True])
def test_a_stop_names_the_daemons_left_behind_and_ends_everything_past_a_step_that_fails(
    tmp_path: Path, roots: list[Path], monkeypatch: pytest.MonkeyPatch, logs_fail: bool
) -> None:
    kept = tmp_path / "kept"
    if logs_fail:
        kept.write_text("a file where the logs' directory goes")
    monkeypatch.setattr(agterm_server, "DAEMONS_TIMEOUT", 1.0)
    monkeypatch.setenv(base.KEEP_LOGS_VARIABLE, str(kept))
    server = AgtermServer(tmp_path)
    server.release = _Release(tmp_path)
    server.instance = instance = server._new_instance()
    base.wait_for_socket(instance, 30)
    assert instance.env["HOME"] == str(instance.home) and instance.home.is_relative_to(instance.root)
    assert Path(instance.env["XDG_RUNTIME_DIR"]).is_relative_to(instance.root)
    assert server.daemons() == ["agterm-first", "agterm-second"]
    daemons = {int(path.read_text()) for path in tmp_path.glob("*.pid")}
    assert len(daemons) == 2 and daemons <= _running()

    names = r"outlived the agterm-server origin: \['agterm-first', 'agterm-second'\]"
    with pytest.raises(AssertionError, match=names) as failure:
        server.stop()
    assert instance.process.poll() is not None
    assert not daemons & _running()
    assert not instance.root.exists()
    notes = getattr(failure.value, "__notes__", [])
    if logs_fail:
        assert len(notes) == 1 and str(kept) in notes[0]
    else:
        assert notes == [] and [path.name for path in kept.glob("*/*")] == ["server.log"]


def _running() -> set[int]:
    return {pid for pid, *_ in base.processes()}
