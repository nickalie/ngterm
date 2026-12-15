"""The real agterm origin's harness (`agterm_conformance.agterm_server`) without the release: which one it asks for, a
release that is not there, and a stop that ends the server and what it left. The server and its zmx are stand-ins."""

import json
import sys
from pathlib import Path

import pytest
from agterm_conformance import agterm_server, clock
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


def _program(path: Path, body: str) -> str:
    path.write_text(f"#!{sys.executable}\n{body}")
    path.chmod(0o755)
    return str(path)


class _Release:
    def __init__(self, directory: Path, server: str) -> None:
        self.server = _program(directory / "agterm-server", server)
        self.zmx = _program(
            directory / "zmx",
            "import json, os, sys\n"
            f"with open({str(directory / 'zmx.jsonl')!r}, 'a') as calls:\n"
            "    print(json.dumps([os.environ['ZMX_DIR'], *sys.argv[1:]]), file=calls)\n"
            "os.unlink(os.path.join(os.environ['ZMX_DIR'], sys.argv[2]))\n",
        )


# Serves `version` and an empty tree, beside a zmx socket no session of it owns.
_SERVER = """
import json, os, signal, socket, sys
signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
directory = os.path.join(os.environ["XDG_RUNTIME_DIR"], "agterm-zmx-0")
os.mkdir(directory)
orphan = socket.socket(socket.AF_UNIX)
orphan.bind(os.path.join(directory, "agterm-orphan"))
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


def test_a_stop_kills_a_daemon_left_behind_and_fails_naming_it(
    tmp_path: Path, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(agterm_server, "STOP_TIMEOUT", 1.0)
    server = AgtermServer(tmp_path)
    server.release = _Release(tmp_path, _SERVER)
    server.instance = instance = server._new_instance()
    base.wait_for_socket(instance, 30)
    assert instance.env["HOME"] == str(instance.home) and instance.home.is_relative_to(instance.root)
    directory = Path(instance.env["XDG_RUNTIME_DIR"]) / "agterm-zmx-0"
    assert directory.is_relative_to(instance.root) and server.daemons() == ["agterm-orphan"]

    with pytest.raises(AssertionError):
        server.stop()
    calls = [json.loads(line) for line in (tmp_path / "zmx.jsonl").read_text().splitlines()]
    assert calls == [[str(directory), "kill", "agterm-orphan", "--force"]]
    clock.wait_process(instance.process, 10)
    assert not instance.root.exists()
