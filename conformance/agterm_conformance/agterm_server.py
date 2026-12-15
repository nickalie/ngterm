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
NGTERM_CTL = "ngtermctl"
# what the viewer's listing appends to a login's PATH (`peer::agterm::PATH_DIRECTORIES`)
LISTING_PATH = "/usr/local/bin"
DAEMONS_TIMEOUT = 20.0
KILL_TIMEOUT = 30.0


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
        installed = shutil.which(CTL, path=LOGIN_PATH)
        shadow = None if installed is None else f"{installed} comes before the origin's own on a login's PATH"
        require(f"install {CTL} on the origin", shadow)
        ngterm = shutil.which(NGTERM_CTL, path=os.pathsep.join((LOGIN_PATH, LISTING_PATH)))
        answers = None if ngterm is None else f"a listing without a pin also asks {ngterm}: uninstall it"
        require("run an origin that has agterm alone", answers)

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
        self.machine.start(sshd, keygen)
        self.proxy = SeveringProxy(self.machine.port)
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
        """The proxy and the sshd first, so no login arrives meanwhile, then the sessions and the server."""
        proxy, self.proxy = self.proxy, None
        machine, self.machine = self.machine, None
        instance = self.instance
        try:
            if proxy is not None:
                proxy.stop()
        finally:
            try:
                if machine is not None:
                    machine.stop()
            finally:
                if instance is not None:
                    self._end(instance)
                    self.instance = None

    def daemons(self) -> list[str]:
        """The zmx daemons of the server's namespace, by the sockets they listen on."""
        return [path.name for path in self._daemon_sockets()]

    def _daemon_sockets(self) -> list[Path]:
        assert self.instance is not None
        directories = Path(self.instance.env["XDG_RUNTIME_DIR"]).glob("agterm-zmx-*")
        return sorted(path for directory in directories for path in directory.iterdir() if path.is_socket())

    def _no_daemons(self) -> bool:
        left = self.daemons()
        assert not left, f"zmx daemons outlived the agterm-server origin: {left}"
        return True

    def _end(self, instance: Instance) -> None:
        """Closes the sessions and requires that no daemon outlives them. Whatever fails, the server, the daemons and
        the root then go."""
        from agterm_conformance.impls import base
        from agterm_conformance.match import assert_ok, session_ids

        try:
            if instance.process.poll() is None:
                for session in session_ids(assert_ok(instance.request("tree"))):
                    instance.request("session.close", session)
                wait_until(self._no_daemons, timeout=DAEMONS_TIMEOUT)
            self.stop_server()
            self._no_daemons()
        finally:
            base._terminate(instance.process)
            self._kill_daemons(instance)
            base.keep_logs(instance)
            shutil.rmtree(instance.root, ignore_errors=True)

    def _kill_daemons(self, instance: Instance) -> None:
        for socket in self._daemon_sockets():
            env = {**instance.env, "ZMX_DIR": os.fspath(socket.parent)}
            command = [self.release.zmx, "kill", socket.name, "--force"]
            # a stop that still finds a daemon here has already failed
            with contextlib.suppress(subprocess.TimeoutExpired):
                clock.run(command, KILL_TIMEOUT, env=env, capture_output=True)

    def _new_instance(self) -> Instance:
        """The server started on a fresh root. `/tmp` keeps it short: zmx puts a 39-character name after its socket
        directory, within a socket path's limit."""
        from agterm_conformance.impls import base
        from agterm_conformance.impls.swift_macos import UPSTREAM

        root = base.make_root()
        try:
            home, state, runtime = root / "home", root / "state", root / "run"
            for directory in (home, state, runtime):
                directory.mkdir(mode=0o700)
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
        except BaseException:
            shutil.rmtree(root, ignore_errors=True)
            raise
        return base.Instance(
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

    def _spawn(self, env: dict[str, str], log: Path) -> subprocess.Popen[bytes]:
        from agterm_conformance.impls import base

        command = [os.fspath(self.release.server), "--state-dir", env["AGTERM_STATE_DIR"], "--name", CATALOG_NAME]
        return base._spawn(command, env, log, "ab")

    def _wait_serving(self) -> None:
        from agterm_conformance.impls import base

        assert self.instance is not None
        self.instance.version = base.wait_for_socket(self.instance, base.LAUNCH_TIMEOUT)
