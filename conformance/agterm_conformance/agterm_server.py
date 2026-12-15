"""A real agterm origin: upstream's `agterm-server` release for Linux, at the catalog's upstream tag, behind the
harness's own sshd and a proxy whose connections a test cuts (`remote_origin.SeveringProxy`). `fake_agterm` answers for
what only the agterm Mac app does, for older releases and for faults a real server does not make on request.

`tools/fetch_reference.py --server` puts the release in the cache; nothing here uses the network. The server runs
unprivileged on a private root: its HOME, its state directory and its `XDG_RUNTIME_DIR`, which holds its zmx sockets.
That directory has no user manager's socket, so the server starts its zmx daemons itself, never through `systemd-run`.

`instance` is the server as the harness's own `Instance`, so a test drives it over its control socket with `plugin.Ctl`.
A login gets the same HOME and state directory, with the release's `agtermctl` in `~/.local/bin`."""

from __future__ import annotations

import contextlib
import functools
import importlib.util
import os
import platform
import shutil
import signal
import subprocess
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest
import yaml

from agterm_conformance import clock
from agterm_conformance.loopback_ssh import LOGIN_PATH, LoopbackMachine, SshClient, find_openssh
from agterm_conformance.remote_origin import SeveringProxy, require
from agterm_conformance.wait import wait_until

if TYPE_CHECKING:
    from types import ModuleType

    from agterm_conformance.impls.base import Instance

SUITE = Path(__file__).resolve().parents[1]
SERVER_HOST = "agterm-origin"
CATALOG_NAME = "origin"
CTL = "agtermctl"
# a login's PATH with what the viewer appends to it (`peer::agterm::PATH_DIRECTORIES`)
SEARCHED_PATH = f"{LOGIN_PATH}:/usr/local/bin:/opt/homebrew/bin"
KILL_TIMEOUT = 10.0


@functools.cache
def _fetch_reference() -> ModuleType:
    spec = importlib.util.spec_from_file_location("fetch_reference", SUITE / "tools" / "fetch_reference.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules.setdefault(spec.name, module)  # dataclasses resolve their module by name
    spec.loader.exec_module(module)
    return module


def upstream_tag() -> str:
    """The release the suite holds the build to (`catalog.yaml`'s `upstream`)."""
    return yaml.safe_load((SUITE / "catalog.yaml").read_text())["upstream"]


def cached_release(cache: Path | None = None) -> tuple[Any, str | None]:
    """The fetched server of `upstream_tag` for this host, or None and why there is none."""
    fetch = _fetch_reference()
    tag = upstream_tag()
    try:
        arch = fetch.server_arch()
    except fetch.FetchError as error:
        return None, str(error)
    found = fetch.read_cached_server(cache or fetch.default_cache(), tag, arch)
    if found is None:
        return None, f"not in the cache: run conformance/tools/fetch_reference.py --server --tag {tag}"
    return found, None


def _kill_processes(runtime: Path) -> bool:
    """SIGKILL, by pid, to every process of the origin: the server, its zmx daemons and their shells all carry its
    private runtime directory."""
    from agterm_conformance.impls import base

    marker = f"XDG_RUNTIME_DIR={runtime}"
    left = {pid: command for pid, _, command, words in base.processes() if marker in words}
    for pid in left:
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGKILL)
    assert not left, f"processes of the agterm-server origin outlived SIGKILL: {left}"
    return True


class AgtermServer:
    """The origin, its sshd, the proxy in front of it and the viewer's ssh client (`client`). `start` brings them up;
    `stop` ends whatever started, also after a failed `start`."""

    def __init__(self, root: Path) -> None:
        self.ssh_root = root
        self.host = SERVER_HOST
        self.release: Any = None
        self.instance: Instance | None = None
        self.client: SshClient | None = None
        self.machine: LoopbackMachine | None = None
        self.proxy: SeveringProxy | None = None
        self._undo = contextlib.ExitStack()

    @property
    def viewer_path(self) -> list[Path]:
        assert self.client is not None, "the agterm-server origin has not started"
        return [self.client.bin]

    def start(self) -> AgtermServer:
        if platform.system() != "Linux":
            pytest.skip("upstream releases agterm-server for Linux alone")
        found, reason = find_openssh()
        require("start the agterm-server origin's sshd", reason)
        self.release, reason = cached_release()
        require("run upstream's agterm-server", reason)
        for name in (CTL, "ngtermctl"):
            installed = shutil.which(name, path=SEARCHED_PATH)
            reason = None if installed is None else f"a login also finds {installed}: uninstall it"
            require("run an origin whose only app is its own agterm", reason)

        sshd, ssh, keygen = found["sshd"], found["ssh"], found["ssh-keygen"]
        assert sshd and ssh and keygen
        self.client = SshClient(self.ssh_root, ssh, keygen)
        self.instance = self._new_instance()
        self._wait_serving()
        login = {"AGTERM_STATE_DIR": os.fspath(self.instance.state_dir)}
        login["PATH"] = os.pathsep.join((os.fspath(self.instance.home / ".local" / "bin"), LOGIN_PATH))
        self.machine = LoopbackMachine(
            self.ssh_root, self.host, self.client.public_key, env=login, home=self.instance.home
        )
        (self.machine.bin / CTL).symlink_to(self.release.ctl)
        self._undo.callback(self.machine.stop)
        self.machine.start(sshd, keygen)
        self.proxy = SeveringProxy(self.machine.port)
        self._undo.callback(self.proxy.stop)
        self.client.add(self.machine, port=self.proxy.port)
        self.client.warm(self.machine)
        return self

    def ctl(self, *args: str) -> subprocess.CompletedProcess[str]:
        """The release's own `agtermctl` on the origin."""
        assert self.instance is not None
        return clock.run([self.release.ctl, *args], 60, env=self.instance.env, capture_output=True, text=True)

    def sever(self) -> None:
        """Cuts every ssh connection open to the origin now; sshd, the server and later connections carry on."""
        assert self.proxy is not None, "the agterm-server origin has not started"
        self.proxy.sever()

    def stop_server(self) -> None:
        """Ends the server as a service manager does, and leaves its sessions' zmx daemons running."""
        from agterm_conformance.impls import base

        assert self.instance is not None
        if base._terminate(self.instance.process):
            raise AssertionError(f"agterm-server outlived SIGTERM:\n{self.instance.log_tail()}")

    def start_server(self) -> None:
        """Starts the server again on the state it left."""
        assert self.instance is not None and self.instance.process.poll() is not None, "the server still runs"
        self.instance.process = self._spawn(self.instance.env, self.instance.log)
        self._wait_serving()

    def stop(self) -> None:
        """Undoes what started, the last first, so no login arrives while the server ends. Every step runs, whatever
        an earlier one raised."""
        self._undo.close()

    def _new_instance(self) -> Instance:
        """The server started on a fresh root. `/tmp` keeps it short: zmx puts a 39-character name after its socket
        directory, within a socket path's limit."""
        from agterm_conformance.impls import base
        from agterm_conformance.impls.swift_macos import UPSTREAM

        root = base.make_root()
        self._undo.callback(shutil.rmtree, root, ignore_errors=True)
        home, state, runtime = root / "home", root / "state", root / "run"
        for directory in (home, state, runtime):
            directory.mkdir(mode=0o700)
        self._undo.callback(wait_until, lambda: _kill_processes(runtime), KILL_TIMEOUT)
        (home / ".profile").write_text(base.SHELL_PROFILE)
        account = {name: os.environ[name] for name in ("USER", "LOGNAME") if name in os.environ}
        env = {
            **account,
            "HOME": os.fspath(home),
            "PATH": base.MINIMAL_PATH,
            "LANG": "C.UTF-8",
            "XDG_RUNTIME_DIR": os.fspath(runtime),
            "AGTERM_STATE_DIR": os.fspath(state),
        }
        log = root / "server.log"
        process = self._spawn(env, log)
        instance = base.Instance(
            process=process,
            root=root,
            state_dir=state,
            home=home,
            socket=state / "agterm.sock",
            env=env,
            log=log,
            app_id=None,
            live_dir=os.fspath(runtime),
            vocabulary=UPSTREAM,
        )
        self._undo.callback(base.keep_logs, instance)
        self._undo.callback(self.stop_server)
        return instance

    def _spawn(self, env: dict[str, str], log: Path) -> subprocess.Popen[bytes]:
        from agterm_conformance.impls import base

        command = [os.fspath(self.release.server), "--state-dir", env["AGTERM_STATE_DIR"], "--name", CATALOG_NAME]
        return base._spawn(command, env, log, "ab")

    def _wait_serving(self) -> None:
        from agterm_conformance.impls import base

        assert self.instance is not None
        self.instance.version = base.wait_for_socket(self.instance, base.LAUNCH_TIMEOUT)
