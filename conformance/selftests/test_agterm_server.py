"""The real agterm origin's harness (`agterm_conformance.agterm_server`) without the release: which one it asks for, a
release that is not there, and a stop that ends the server and what it left. The server and its zmx are stand-ins."""

import json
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
    def __init__(self, directory: Path, server: str) -> None:
        self.server = _program(directory / "agterm-server", server)
        self.zmx = _program(
            directory / "zmx",
            "import json, os, sys, time\n"
            f"with open({str(directory / 'zmx.jsonl')!r}, 'a') as calls:\n"
            "    print(json.dumps([os.environ['ZMX_DIR'], *sys.argv[1:]]), file=calls)\n"
            "if sys.argv[2] == 'agterm-hung':\n"
            "    time.sleep(60)\n"
            "os.unlink(os.path.join(os.environ['ZMX_DIR'], sys.argv[2]))\n",
        )


# Serves `version` and an empty tree, beside two zmx sockets no session of it owns.
_SERVER = """
import json, os, signal, socket, sys
signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
directory = os.path.join(os.environ["XDG_RUNTIME_DIR"], "agterm-zmx-0")
os.mkdir(directory)
orphans = [socket.socket(socket.AF_UNIX) for _ in range(2)]
for orphan, name in zip(orphans, ("agterm-hung", "agterm-orphan")):
    orphan.bind(os.path.join(directory, name))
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


def test_a_stop_names_the_daemons_left_behind_and_ends_everything_past_a_kill_that_hangs(
    tmp_path: Path, roots: list[Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(agterm_server, "DAEMONS_TIMEOUT", 1.0)
    monkeypatch.setattr(agterm_server, "KILL_TIMEOUT", 5.0)
    monkeypatch.setenv(base.KEEP_LOGS_VARIABLE, str(tmp_path / "kept"))
    server = AgtermServer(tmp_path)
    server.release = _Release(tmp_path, _SERVER)
    server.instance = instance = server._new_instance()
    base.wait_for_socket(instance, 30)
    assert instance.env["HOME"] == str(instance.home) and instance.home.is_relative_to(instance.root)
    directory = Path(instance.env["XDG_RUNTIME_DIR"]) / "agterm-zmx-0"
    assert directory.is_relative_to(instance.root) and server.daemons() == ["agterm-hung", "agterm-orphan"]

    with pytest.raises(AssertionError, match=r"outlived the agterm-server origin: \['agterm-hung', 'agterm-orphan'\]"):
        server.stop()
    calls = [json.loads(line) for line in (tmp_path / "zmx.jsonl").read_text().splitlines()]
    assert calls == [[str(directory), "kill", name, "--force"] for name in ("agterm-hung", "agterm-orphan")]
    assert instance.process.poll() is not None
    assert not instance.root.exists()
    assert [path.name for path in (tmp_path / "kept").glob("*/*")] == ["server.log"]
