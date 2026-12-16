"""A remote origin in another OS of this machine: the staged `ngterm-headless` of a Linux build in WSL 2, attached by a
Windows viewer through the inbox OpenSSH client, as a Windows user attaches a Linux host.

`CONFORMANCE_GUEST_ORIGIN` holds the command that runs this module in the guest
(`wsl.exe -d DISTRIBUTION -u USER -- env PYTHONPATH=... python3 -m agterm_conformance.guest_origin --stage DIR
--interface eth0`), and `remote_origin` is then a `GuestOrigin`. The command also runs on one Linux host, which is how the self-tests and a
developer run this route without Windows.

In the guest, `serve` runs the harness's own `RemoteOrigin`: the server on a private root, its sshd and its stop, which
reaps the sessions and requires no process left. It takes one JSON request per line on stdin and answers each with one
line on stdout. The end of stdin stops the origin, so an ended test run leaves nothing.

The viewer's side sees the guest through four things:

- two TCP relays on the guest's own address (`--interface`): one to the sshd, behind this side's `SeveringProxy`, and one
  to the control socket, which `transport.relay` puts behind a local socket path. WSL 2 also forwards the guest's
  127.0.0.1 ports to this machine's, but not a port that Windows holds or reserves, so nothing here uses that;
- `SshClient`, with a key made here, which the guest's sshd takes;
- `GuestPath`, a path in the guest whose file calls are requests to it, so a test writes the origin's files as it does on
  one machine;
- `GuestMachine.unanswered`, which stops the guest's sshd.
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import json
import os
import queue
import re
import shlex
import socket
import struct
import subprocess
import sys
import threading
from collections.abc import Iterator, Sequence
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from typing import IO, TYPE_CHECKING, Any

import pytest

from agterm_conformance import transport
from agterm_conformance.impls import base
from agterm_conformance.impls.rust import RustAdapter
from agterm_conformance.loopback_ssh import SshClient, find_openssh
from agterm_conformance.remote_origin import ORIGIN_HOST, RemoteOrigin, SeveringProxy, require

if TYPE_CHECKING:
    from agterm_conformance.client import Client

COMMAND_VARIABLE = base.GUEST_ORIGIN_VARIABLE
SIOCGIFADDR = 0x8915
CALL_TIMEOUT = 30.0
# The guest starts the server and its sshd, and logs in once. The stop reaps the sessions.
START_TIMEOUT = 120.0
STOP_TIMEOUT = 60.0
KEPT_LOGS = ("app.log", "state/ngterm.log")


class GuestError(OSError):
    """The guest refused a request, did not answer it in time, or ended."""


# -- in the guest


class _HeadlessAdapter(RustAdapter):
    def platform_env(self, env: dict[str, str]) -> None:
        """No window runs here, so no Vulkan driver is looked for, as `RustAdapter` does."""
        base.Adapter.platform_env(self, env)


class _Served:
    """The origin in the guest and what a request does to it."""

    def __init__(self, stage: Path, root: Path, address: str) -> None:
        self.address = address
        self.origin = RemoteOrigin(_HeadlessAdapter(stage / "bin" / "ngterm"), root, "headless")
        self.relays: list[SeveringProxy] = []
        self._frozen: contextlib.AbstractContextManager[None] | None = None

    def start(self, key: str) -> dict[str, Any]:
        self.origin.authorized = [key]
        self.origin.start()
        instance, machine = self.origin.instance, self.origin.machine
        assert instance is not None and machine is not None
        for target in (machine.port, instance.socket):
            self.relays.append(SeveringProxy(target, self.address))
        ssh, control = self.relays
        return {
            "address": self.address,
            "sshPort": ssh.port,
            "controlPort": control.port,
            "hostKey": machine.host_public,
            "user": machine.user,
            "root": os.fspath(instance.root),
            "home": os.fspath(instance.home),
            "state": os.fspath(instance.state_dir),
            "sshdLog": os.fspath(machine.log),
            "version": instance.version,
        }

    def stop(self) -> None:
        self.thaw()
        relays, self.relays = self.relays, []
        with contextlib.ExitStack() as undo:
            undo.callback(self.origin.stop)
            for relay in relays:
                undo.callback(relay.stop)

    def freeze(self) -> None:
        assert self.origin.machine is not None and self._frozen is None
        self._frozen = self.origin.machine.unanswered()
        self._frozen.__enter__()

    def thaw(self) -> None:
        frozen, self._frozen = self._frozen, None
        if frozen is not None:
            frozen.__exit__(None, None, None)

    def _inside(self, path: str) -> Path:
        assert self.origin.instance is not None
        resolved = Path(path).resolve()
        if not any(resolved.is_relative_to(root.resolve()) for root in (self.origin.instance.root, self.origin.root)):
            raise PermissionError(f"{path} is not under the origin's roots")
        return resolved

    def exists(self, path: str) -> bool:
        return self._inside(path).exists()

    def touch(self, path: str) -> None:
        self._inside(path).touch()

    def mkdir(self, path: str, parents: bool, exist_ok: bool) -> None:
        self._inside(path).mkdir(parents=parents, exist_ok=exist_ok)

    def read(self, path: str) -> str:
        return base64.b64encode(self._inside(path).read_bytes()).decode()

    def write(self, path: str, data: str) -> None:
        self._inside(path).write_bytes(base64.b64decode(data))


REQUESTS = ("start", "stop", "freeze", "thaw", "exists", "touch", "mkdir", "read", "write")


def _address_of(interface: str) -> str:
    import fcntl

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        reply = fcntl.ioctl(probe, SIOCGIFADDR, struct.pack("256s", interface.encode()[:15]))
    return socket.inet_ntoa(reply[20:24])


def serve(stage: Path, root: Path, address: str, requests: IO[str], replies: IO[str]) -> None:
    """Answers `requests` until `stop` or their end; the origin is stopped on every way out."""
    served = _Served(stage, root, address)
    stopped = False
    try:
        for line in requests:
            request = json.loads(line)
            name = request.pop("op")
            # a failed stop has run every step it has, so it is not run again
            stopped = name == "stop"
            try:
                if name not in REQUESTS:
                    raise ValueError(f"unknown request {name!r}")
                reply = {"value": getattr(served, name)(**request)}
            except pytest.skip.Exception as error:
                reply = {"skip": str(error)}
            except BaseException as error:  # noqa: BLE001 - pytest's exit is no Exception, and is told too
                reply = {"error": f"{type(error).__name__}: {error}"}
            replies.write(json.dumps(reply) + "\n")
            replies.flush()
            if stopped:
                return
    finally:
        if not stopped:
            served.stop()


def main(argv: Sequence[str] | None = None) -> None:
    import tempfile

    parser = argparse.ArgumentParser(description="Serve a remote origin to a viewer's harness on another OS.")
    parser.add_argument("--stage", type=Path, required=True, help="the staged Linux build (scripts/stage.sh)")
    parser.add_argument("--interface", default="lo", help="the network interface the viewer reaches (WSL 2: eth0)")
    args = parser.parse_args(argv)
    # the replies get a descriptor of their own, so nothing else this process prints lands among them
    replies = os.fdopen(os.dup(1), "w", encoding="utf-8")
    os.dup2(2, 1)
    with tempfile.TemporaryDirectory(prefix="agt-guest-", dir=base.TEMP_PARENT) as root:
        serve(args.stage.resolve(), Path(root), _address_of(args.interface), sys.stdin, replies)


# -- at the viewer


class Channel:
    """The guest's process and its requests, one at a time."""

    def __init__(self, command: Sequence[str], log: Path) -> None:
        self.log = log
        self._replies: queue.Queue[str | None] = queue.Queue()
        self._lock = threading.Lock()
        with open(log, "wb") as sink:
            self.process = subprocess.Popen(
                command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sink, encoding="utf-8"
            )
        threading.Thread(target=self._read, name="guest-origin", daemon=True).start()

    def _read(self) -> None:
        assert self.process.stdout is not None
        with contextlib.suppress(ValueError, OSError):
            for line in self.process.stdout:
                self._replies.put(line)
        self._replies.put(None)

    @property
    def open(self) -> bool:
        return self.process.poll() is None

    def call(self, op: str, timeout: float = CALL_TIMEOUT, **args: Any) -> Any:
        with self._lock:
            if not self.open:
                raise GuestError(f"{op}: the guest origin has ended: {self._log_tail()}")
            assert self.process.stdin is not None
            try:
                self.process.stdin.write(json.dumps({"op": op, **args}) + "\n")
                self.process.stdin.flush()
                line = self._replies.get(timeout=timeout)
            except queue.Empty:
                # a late reply would answer the next request
                self.process.kill()
                raise GuestError(f"{op}: no answer from the guest origin in {timeout:g} s: {self._log_tail()}") from None
            except OSError as error:
                raise GuestError(f"{op}: the guest origin takes no request ({error}): {self._log_tail()}") from error
            if line is None:
                raise GuestError(f"{op}: the guest origin ended: {self._log_tail()}")
        try:
            reply = json.loads(line)
        except json.JSONDecodeError:
            raise GuestError(f"{op}: the guest answered {line!r}: {self._log_tail()}") from None
        if "error" in reply:
            raise GuestError(f"{op}: {reply['error']}")
        require(f"{op} in the guest", reply.get("skip"))
        return reply["value"]

    def close(self) -> None:
        """Ends the guest's stdin, which stops an origin still there, and waits for its process."""
        if self.process.stdin is not None:
            with contextlib.suppress(OSError):
                self.process.stdin.close()
        try:
            self.process.wait(STOP_TIMEOUT)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def _log_tail(self) -> str:
        return self.log.read_text(encoding="utf-8", errors="replace")[-2000:]


class GuestPath(PurePosixPath):
    """A path in the guest: its text is the guest's, and its file calls go through the channel."""

    def __init__(self, *segments: str | os.PathLike[str], channel: Channel) -> None:
        super().__init__(*segments)
        self.channel = channel

    def with_segments(self, *segments: str | os.PathLike[str]) -> GuestPath:
        return GuestPath(*segments, channel=self.channel)

    def exists(self) -> bool:
        return self.channel.open and self.channel.call("exists", path=str(self))

    def touch(self) -> None:
        self.channel.call("touch", path=str(self))

    def mkdir(self, parents: bool = False, exist_ok: bool = False) -> None:
        self.channel.call("mkdir", path=str(self), parents=parents, exist_ok=exist_ok)

    def read_bytes(self) -> bytes:
        return base64.b64decode(self.channel.call("read", path=str(self)))

    def read_text(self) -> str:
        return self.read_bytes().decode("utf-8")

    def write_bytes(self, data: bytes) -> None:
        self.channel.call("write", path=str(self), data=base64.b64encode(data).decode())

    def write_text(self, text: str) -> None:
        self.write_bytes(text.encode("utf-8"))


@dataclass
class GuestInstance(base.Instance):
    """The server in the guest. `process` is the channel's. `socket` is a path here, under `socket_root`, which leads
    to the relay; the other paths are the guest's."""

    socket_root: Path = field(kw_only=True)

    def client(self, timeout: float | None = None) -> Client:
        from agterm_conformance.client import DEFAULT_TIMEOUT, Client
        from agterm_conformance.drivers.trace import remember

        remember(self)
        return Client(self.socket, self.socket_root, timeout=DEFAULT_TIMEOUT if timeout is None else timeout)

    def log_tail(self, lines: int = 20) -> str:
        return "\n".join(self.log.read_text().splitlines()[-lines:])


@dataclass
class GuestMachine:
    """The guest's sshd, as `loopback_ssh.LoopbackMachine` shows one of this machine."""

    alias: str
    port: int
    host_public: str
    user: str
    home: GuestPath
    log: GuestPath

    @contextlib.contextmanager
    def unanswered(self) -> Iterator[None]:
        """`LoopbackMachine.unanswered`, in the guest."""
        self.home.channel.call("freeze")
        try:
            yield
        finally:
            self.home.channel.call("thaw")


def configured_command() -> list[str] | None:
    command = os.environ.get(COMMAND_VARIABLE)
    return shlex.split(command) if command else None


class GuestOrigin:
    """`RemoteOrigin`'s surface over an origin in the guest."""

    kind = "headless"

    def __init__(self, adapter: base.Adapter, root: Path, command: Sequence[str]) -> None:
        self.adapter = adapter
        self.root = root
        self.command = list(command)
        self.host = ORIGIN_HOST
        self.channel: Channel | None = None
        self.instance: GuestInstance | None = None
        self.client: SshClient | None = None
        self.machine: GuestMachine | None = None
        self.proxy: SeveringProxy | None = None

    @property
    def viewer_path(self) -> list[Path]:
        assert self.client is not None, "the guest origin has not started"
        return [self.client.bin]

    @property
    def user(self) -> str:
        assert self.machine is not None
        return self.machine.user

    def start(self) -> GuestOrigin:
        found, reason = find_openssh(server=False)
        require("reach the guest's sshd", reason)
        ssh, keygen = found["ssh"], found["ssh-keygen"]
        assert ssh and keygen
        self.root.mkdir(parents=True, exist_ok=True)
        self.client = SshClient(self.root, ssh, keygen)
        self.channel = Channel(self.command, self.root / "guest.log")
        facts = self.channel.call("start", START_TIMEOUT, key=self.client.public_key)
        self.instance = self._instance(self.channel, facts)
        self.machine = GuestMachine(
            ORIGIN_HOST, facts["sshPort"], facts["hostKey"], facts["user"], self.instance.home,
            GuestPath(facts["sshdLog"], channel=self.channel),
        )
        self.proxy = SeveringProxy((facts["address"], facts["sshPort"]))
        self.client.add(self.machine, port=self.proxy.port)
        self.client.warm(self.machine)
        return self

    def _instance(self, channel: Channel, facts: dict[str, Any]) -> GuestInstance:
        root = GuestPath(facts["root"], channel=channel)
        control = self.root / "control.sock"
        transport.relay(control, (facts["address"], facts["controlPort"]))
        return GuestInstance(
            process=channel.process,
            root=root,
            state_dir=GuestPath(facts["state"], channel=channel),
            home=GuestPath(facts["home"], channel=channel),
            socket=control,
            env={},
            log=root / "app.log",
            app_id=None,
            live_dir="",
            version=facts["version"],
            vocabulary=self.adapter.vocabulary,
            env_prefix=self.adapter.env_prefix,
            socket_root=self.root,
        )

    def sever(self) -> None:
        """Cuts every ssh connection open to the origin now; sshd, the origin and later connections carry on."""
        assert self.proxy is not None, "the guest origin has not started"
        self.proxy.sever()

    def stop(self) -> None:
        """As `RemoteOrigin.stop`: no login arrives while the origin ends. Every step runs, whatever an earlier one
        raised."""
        proxy, self.proxy = self.proxy, None
        channel, self.channel = self.channel, None
        instance, self.instance = self.instance, None
        with contextlib.ExitStack() as undo:
            if channel is not None:
                undo.callback(channel.close)
                if instance is not None:
                    undo.callback(transport.relay, instance.socket, None)
                    undo.callback(channel.call, "stop", STOP_TIMEOUT)
                    undo.callback(self._keep_logs, instance)
            if proxy is not None:
                undo.callback(proxy.stop)

    def _keep_logs(self, instance: GuestInstance) -> None:
        """The guest's logs into `CONFORMANCE_KEEP_LOGS`, as `base.keep_logs` keeps an instance's."""
        target = os.environ.get(base.KEEP_LOGS_VARIABLE)
        if not target or self.machine is None:
            return
        test = os.environ.get("PYTEST_CURRENT_TEST", "outside-a-test").partition("::")[0]
        directory = Path(target) / f"{re.sub(r'[^A-Za-z0-9_.-]+', '_', test)[-120:]}.guest-{instance.root.name}"
        for log in (*(instance.root / name for name in KEPT_LOGS), self.machine.log):
            if log.exists():
                directory.mkdir(parents=True, exist_ok=True)
                (directory / log.name).write_bytes(log.read_bytes())


def make_origin(
    adapter: base.Adapter, root: Path, kind: str, launch_options: dict[str, Any], command: Sequence[str] | None
) -> RemoteOrigin | GuestOrigin:
    """The origin of the `remote_origin` fixture: with a guest, the server there."""
    if command is None:
        return RemoteOrigin(adapter, root, kind, launch_options)
    if kind != GuestOrigin.kind:
        raise ValueError(f"a guest origin is {GuestOrigin.kind!r}, not {kind!r}: the test requires desktop-origin")
    return GuestOrigin(adapter, root, command)


if __name__ == "__main__":
    main()
