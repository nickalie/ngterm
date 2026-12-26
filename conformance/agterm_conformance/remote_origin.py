"""Another machine a viewer attaches remote sessions from, on loopback: a second instance of the build (`instance`, Live
on) or the staged `ngterm-headless` (`headless`), each on its own private root. On a POSIX host it is behind an
unprivileged `sshd` of the harness's own (`loopback_ssh.LoopbackMachine`) and a TCP proxy whose connections a test cuts,
as a lost network would (`SeveringProxy`).

A Windows host runs no unprivileged sshd, so there the viewer's `ssh` is a stand-in that runs the remote command on
this machine (`ssh_stand_in.LocalOriginSsh`): Git Bash runs it with the origin's environment, the staged CLI early on
PATH and the origin's state directory. The commands reach the origin as they reach a Windows origin over OpenSSH whose
login shell is Git Bash: they take the POSIX forms, so the viewer never learns the form of a cmd.exe or PowerShell
login (`ngtermctl origin-run`), which these tests do not cover. There is no connection to cut (`RemoteOrigin.sever`)
and no sshd to stop.

A login gets the origin's HOME and state directory. Its PATH starts with `~/.local/bin`, which holds the build's CLI.
This order keeps the account's installed CLI out of the test. A CLI on sshd's bare PATH still blocks the origin.
The login also gets the coverage profile destination.

The viewer reaches it as `ORIGIN_HOST` through `RemoteOrigin.client`: a private ssh directory (config, known_hosts and
identity, all generated here) and an `ssh` that reads nothing else, which a viewer takes first on its PATH
(`RemoteOrigin.viewer_path`). Nothing reads or writes the account's `~/.ssh`, its agent or the system's sshd.

`RemoteOrigin.stop` ends the proxy and the sshd first, so no login arrives during the reap, then stops the origin
through the adapter, which reaps its live sessions through the origin's own server and requires none left behind.

The sshd setup and the proxy are ported from the mobile e2e test's support code
(`crates/ngterm-mobile/tests/support/sshd.rs`).
"""

from __future__ import annotations

import getpass
import os
import shutil
import socket
import sys
import threading
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from agterm_conformance import llvm_profiles
from agterm_conformance.loopback_ssh import LOGIN_PATH, LoopbackMachine, SshClient, find_openssh
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.ssh_stand_in import LocalOriginSsh
from agterm_conformance.vocabulary import GROUP

if TYPE_CHECKING:
    from collections.abc import Sequence

    from agterm_conformance import winproc
    from agterm_conformance.client import Response
    from agterm_conformance.impls.base import Adapter, Instance

WINDOWS = sys.platform == "win32"
ORIGIN_HOST = "origin"
KINDS = ("instance", "headless")
HEADLESS_PROGRAM = "ngterm-headless"
# The origin desktop app restores its sessions as live ones: only those can be attached.
LIVE_SETTINGS = {"restoreMode": "live"}
ACCEPT_POLL = 0.2
CONNECT_TIMEOUT = 5.0
BUFFER = 16 * 1024
DESKTOP_ORIGIN = pytest.param(
    "instance", marks=pytest.mark.requires("desktop-origin", reason="the origin is the desktop app")
)
HEADLESS_ORIGIN = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)
# `@BOTH_ORIGINS` runs a test against each kind of origin.
BOTH_ORIGINS = pytest.mark.parametrize("remote_origin", [DESKTOP_ORIGIN, HEADLESS_ORIGIN], indirect=True)
# A request whose reply waits on ssh, past the client's default wait. The longest contracts: `window.remote.open`
# (20 s); `live.attach`, `live.attach.group` and a page outcome of a host (ssh's connect timeout and 10 s for the
# listing, then the connect timeout and 30 s for each page that they hand over, one after the other); a remote window's
# row action (the check and the start of the pooled master, 15 s each, a 30 s ssh run, then a lookup of a lost reply
# of up to 30 s); a companion made on another machine's row (its listing, a 30 s create and a 20 s ready wait). 120 s
# gives room for a loaded host.
SSH_BOUND_REPLY = 120.0


def require(step: str, reason: str | None) -> None:
    """Nothing when `reason` is None. Otherwise the step cannot run: under CI the run ends (exit 2, naming the step), as a
    runner that should carry what it needs must not pass by skipping; elsewhere the test is skipped with the reason."""
    if reason is None:
        return
    message = f"remote origin: {step}: {reason}"
    if os.environ.get("CI"):
        pytest.exit(message, returncode=2)
    pytest.skip(message)


def ssh_bound_request(ctl: Any, cmd: str, target: str | None = None, **args: Any) -> Response:
    """`ctl.request` given the wait of a request that waits on ssh (`SSH_BOUND_REPLY`). A `live.*` name goes through the
    instance's vocabulary, so the reference gets its own name."""
    if cmd.split(".", 1)[0] == GROUP:
        cmd = ctl.vocabulary.command(cmd)
    payload: dict[str, Any] = {"cmd": cmd}
    if target is not None:
        payload["target"] = target
    if args:
        payload["args"] = args
    return ctl.instance.client().send(payload, timeout=SSH_BOUND_REPLY)


def wait_hands_over(origin: Any, sid: str) -> None:
    """Waits until the origin hands the next work of `sid`'s primary pane to a viewer (`surfaces[].remote`, upstream's
    #1012). The pane reads `follower` from the live session a moment before the origin routes work to the viewer, and
    a page or overlay opened between the two stays on the origin."""

    def remote(tree: Any) -> bool:
        (left,) = [surface for surface in find_session(tree, sid)["surfaces"] if surface["kind"] == "left"]
        assert left.get("remote") is True, left
        return True

    remote.__qualname__ = f"the left pane of {sid} hands its work to a viewer"
    origin.wait_tree(remote)


def show_another(origin: Any, *sids: str) -> None:
    """A desktop origin's window leads the session it shows, so it shows another one than `sids`. A headless origin has no
    window, and can have no other session."""
    others = [other for other in session_ids(origin.tree()) if other not in sids]
    if others:
        assert_ok(origin.request("session.select", others[0]))


def _connect_target(target: int | tuple[str, int] | Path) -> socket.socket:
    if not isinstance(target, Path):
        endpoint = ("127.0.0.1", target) if isinstance(target, int) else target
        stream = socket.create_connection(endpoint, timeout=CONNECT_TIMEOUT)
    else:
        stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            stream.settimeout(CONNECT_TIMEOUT)
            stream.connect(os.fspath(target))
        except OSError:
            stream.close()
            raise
    stream.settimeout(None)
    return stream


def _shut(stream: socket.socket) -> None:
    try:
        stream.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass


class SeveringProxy:
    """A TCP proxy on a free port of `address` in front of `target`, which is a port of 127.0.0.1, an address with a
    port, or a Unix socket: `sever` cuts every connection open through it, while the target and later connections carry
    on. `stop` closes it."""

    def __init__(self, target: int | tuple[str, int] | Path, address: str = "127.0.0.1") -> None:
        self.target = target
        self._listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._listener.bind((address, 0))
        self._listener.listen()
        # polled, so `stop` ends the accept loop without relying on a close waking a blocked accept
        self._listener.settimeout(ACCEPT_POLL)
        self.port: int = self._listener.getsockname()[1]
        self._open: set[socket.socket] = set()
        self._opened = 0
        self._lock = threading.Lock()
        self._stopping = threading.Event()
        self._thread = threading.Thread(target=self._accept, name=f"proxy-{self.port}", daemon=True)
        self._thread.start()

    def connections(self) -> int:
        """How many connections are open through it."""
        with self._lock:
            return len(self._open) // 2

    def opened(self) -> int:
        """How many connections it has carried since it started, closed ones too."""
        with self._lock:
            return self._opened

    def sever(self) -> None:
        """Cuts every connection open now: both ends see the stream end, as on a lost network."""
        with self._lock:
            streams = list(self._open)
        for stream in streams:
            _shut(stream)

    def stop(self) -> None:
        self._stopping.set()
        self._thread.join(timeout=10)
        self._listener.close()
        self.sever()

    def _accept(self) -> None:
        while not self._stopping.is_set():
            try:
                client, _ = self._listener.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            client.settimeout(None)
            try:
                server = _connect_target(self.target)
            except OSError:
                client.close()
                continue
            with self._lock:
                self._open.update((client, server))
                self._opened += 1
            for source, sink in ((client, server), (server, client)):
                threading.Thread(target=self._pump, args=(source, sink), daemon=True).start()

    def _pump(self, source: socket.socket, sink: socket.socket) -> None:
        """Copies `source` into `sink` until either side ends, then ends both."""
        try:
            while data := source.recv(BUFFER):
                sink.sendall(data)
        except OSError:
            pass
        _shut(source)
        _shut(sink)
        with self._lock:
            self._open.discard(source)
            self._open.discard(sink)
        source.close()


def headless_program(adapter: Adapter) -> Path | None:
    """The staged `ngterm-headless` beside the adapter's binary, or None."""
    if adapter.bin is None:
        return None
    program = Path(adapter.bin).parent / (HEADLESS_PROGRAM + (".exe" if sys.platform == "win32" else ""))
    return program if os.access(program, os.X_OK) else None


def launch_headless(
    adapter: Adapter,
    program: Path,
    path_prefix: Sequence[os.PathLike[str] | str] = (),
    autosave_seconds: int | None = None,
    ssh_fixture: Path | None = None,
) -> Instance:
    """`program` (the staged `ngterm-headless`) on a private root laid out and isolated as `Adapter.launch` lays out an
    instance's, without a display, `path_prefix` and `autosave_seconds` as there; the adapter stops it as it stops any
    instance. `ssh_fixture` is the directory whose keys file holds its paired phones (`phone_host.PhoneFiles`). On
    Windows it runs on a hidden console of its own, whose Ctrl+Break is its quit."""
    from agterm_conformance.impls import base

    root = base.make_root()
    job: winproc.Job | None = None
    try:
        env = adapter.build_env(root)
        llvm_profiles.apply_headless(env)
        if path_prefix:
            env["PATH"] = os.pathsep.join([*map(os.fspath, path_prefix), env["PATH"]])
        if autosave_seconds is not None:
            env[adapter.variable("UITEST_AUTOSAVE_SECONDS")] = str(autosave_seconds)
        if ssh_fixture is not None:
            env[adapter.variable("SSH_FIXTURE")] = os.fspath(ssh_fixture)
        state, home = Path(env[adapter.variable("STATE_DIR")]), Path(env["HOME"])
        base._prepare_tree(root, home, state, adapter.ghostty_config())
        if adapter.needs_runtime_dir:
            os.mkdir(env["XDG_RUNTIME_DIR"], 0o700)  # the XDG spec's mode
        log = root / "app.log"
        # the private home's shells stay as the harness set them up: no agent skill, no hooks
        job = base._new_job() if base.WINDOWS else None
        process = base._spawn([os.fspath(program), "--skip-agent-setup"], env, log, "wb", console=True, job=job)
    except BaseException:
        if job is not None:
            job.close()
        shutil.rmtree(root, ignore_errors=True)
        raise
    instance = base.Instance(
        process=process,
        root=root,
        state_dir=state,
        home=home,
        socket=Path(env[adapter.variable("CONTROL_SOCKET")]),
        env=env,
        log=log,
        app_id=None,
        live_dir=adapter.vocabulary.socket_directory(os.fspath(state), adapter.app_dir_name, env),
        vocabulary=adapter.vocabulary,
        env_prefix=adapter.env_prefix,
        console_quit=base.WINDOWS,
        launched=[(process, base.winproc.creation_time(process.pid) if base.WINDOWS else None)],
        job=job,
    )
    try:
        instance.version = base.wait_for_socket(instance, base.LAUNCH_TIMEOUT)
    except BaseException:
        adapter.stop(instance, cleanup=False)
        raise
    return instance


def relaunch_headless(adapter: Adapter, instance: Instance, program: Path) -> Instance:
    """`program` started again on the root, env and state directory of `instance`, whose process has already exited
    (a crash the test caused), and serving. The returned instance replaces `instance`: stop that one, never the old.
    POSIX only: a Windows relaunch would also need the process assigned to the instance's job and its creation time
    recorded, as `Adapter.relaunch` does."""
    import dataclasses

    from agterm_conformance.impls import base

    if instance.process.poll() is None:
        raise ValueError("relaunch_headless needs the old process to have exited")
    process = base._spawn([os.fspath(program), "--skip-agent-setup"], instance.env, instance.log, "ab", console=True)
    relaunched = dataclasses.replace(instance, process=process, launched=[*instance.launched, (process, None)])
    try:
        relaunched.version = base.wait_for_socket(relaunched, base.LAUNCH_TIMEOUT)
    except BaseException:
        adapter.stop(relaunched, cleanup=False)
        raise
    return relaunched


def attach_clients(home: Path) -> list[int]:
    """The pids of the origin's attach clients: processes of the origin's logins (HOME is the origin's) that run
    `<program> attach|attach-bridge <daemon> ...`. POSIX only: Windows gives no process's environment."""
    from agterm_conformance.impls.base import processes

    marker = f"HOME={home}"
    return [
        pid
        for pid, _, _, words in processes()
        if len(words) > 1 and words[1] in ("attach", "attach-bridge") and marker in words
    ]


class RemoteOrigin:
    """The origin (`kind`: one of `KINDS`), its sshd, the proxy in front of it and the viewer's ssh client, under
    `root`. `start` brings them up; `stop` ends whatever started, also after a failed `start`. An instance origin
    launches with `launch_options` (a ui module's, so a test can drive the origin's window too)."""

    def __init__(
        self, adapter: Adapter, root: Path, kind: str = "instance", launch_options: dict[str, Any] | None = None
    ) -> None:
        if kind not in KINDS:
            raise ValueError(f"remote origin kind {kind!r}: one of {', '.join(KINDS)}")
        self.adapter = adapter
        self.root = root
        self.kind = kind
        self.launch_options = launch_options or {}
        self.host = ORIGIN_HOST
        # public keys a login is also taken with: a viewer's on another OS (`guest_origin`)
        self.authorized: list[str] = []
        self.instance: Instance | None = None
        self.client: SshClient | LocalOriginSsh | None = None
        self.machine: LoopbackMachine | None = None
        self.proxy: SeveringProxy | None = None

    @property
    def viewer_path(self) -> list[Path]:
        """What a viewer puts first on its PATH (`Adapter.launch(path_prefix=...)`): the client's `ssh` alone."""
        assert self.client is not None, "the remote origin has not started"
        return [self.client.bin]

    def start(self) -> RemoteOrigin:
        shell = self._git_bash() if WINDOWS else None
        found: dict[str, str | None] = {}
        if not WINDOWS:
            found, reason = find_openssh()
            require("start the origin's sshd", reason)
        ctl = self.adapter.ctl_path
        require(
            f"install {self.adapter.ctl_name} on the origin",
            None if ctl is not None else f"{self.adapter.name} has no {self.adapter.ctl_name}: pass --ctl",
        )
        assert ctl
        if not WINDOWS:
            installed = shutil.which(self.adapter.ctl_name, path=LOGIN_PATH)
            shadowed = f"{installed} comes before the origin's ~/.local/bin on a login's PATH: uninstall it to test {ctl}"
            require(f"install {self.adapter.ctl_name} on the origin", None if installed is None else shadowed)
        program = None
        if self.kind == "headless":
            program = headless_program(self.adapter)
            require(
                f"launch the staged {HEADLESS_PROGRAM}",
                None if program is not None else f"no executable {HEADLESS_PROGRAM} beside {self.adapter.bin}",
            )
        if shell is not None:
            self._launch(program)
            self.client = LocalOriginSsh(self.root, ORIGIN_HOST, shell, self.login_env())
        else:
            self._serve_over_sshd(found, ctl, program)
        return self

    def _launch(self, program: Path | None) -> None:
        if program is not None:
            self.instance = launch_headless(self.adapter, program)
        else:
            self.instance = self.adapter.launch(settings=LIVE_SETTINGS, **self.launch_options)

    def _serve_over_sshd(self, found: dict[str, str | None], ctl: Path, program: Path | None) -> None:
        sshd, ssh, keygen = found["sshd"], found["ssh"], found["ssh-keygen"]
        assert sshd and ssh and keygen
        self.client = SshClient(self.root, ssh, keygen)
        self._launch(program)
        assert self.instance is not None
        self.machine = LoopbackMachine(
            self.root,
            ORIGIN_HOST,
            "\n".join([self.client.public_key, *self.authorized]),
            env=self.login_env(),
            home=self.instance.home,
        )
        self._install_ctl(ctl)
        self.machine.start(sshd, keygen)
        self.proxy = SeveringProxy(self.machine.port)
        self.client.add(self.machine, port=self.proxy.port)
        self.client.warm(self.machine)

    @staticmethod
    def _git_bash() -> str:
        """Git for Windows' `bin\\bash.exe` beside the panes' `sh.exe`: the shell of the Windows origin's logins."""
        from agterm_conformance.impls.base import LaunchError, posix_shell

        try:
            bash = os.path.join(os.path.dirname(posix_shell()), "bash.exe")
        except LaunchError as error:
            bash, reason = "", str(error)
        else:
            reason = None if os.path.isfile(bash) else f"no Git Bash beside the panes' sh: {bash}"
        require("run the origin's logins in Git Bash", reason)
        return bash

    def login_env(self) -> dict[str, str]:
        """The login gets the private CLI first, the origin's state directory, and the coverage profile destination.
        On Windows this is the whole environment of the stand-in's shell: the origin's own without the app's variables,
        the staged CLI's directory early on PATH, and Git Bash's path conversion off, so the CLI gets its words as
        they are."""
        assert self.instance is not None
        login_bin = os.fspath(self.instance.home / ".local" / "bin")
        env = {
            self.adapter.variable("STATE_DIR"): os.fspath(self.instance.state_dir),
            "PATH": os.pathsep.join((login_bin, LOGIN_PATH)),
        }
        if WINDOWS:
            env.update(self._windows_login(login_bin))
        if (profile := self.instance.env.get(llvm_profiles.PROFILE_VARIABLE)) is not None:
            env[llvm_profiles.PROFILE_VARIABLE] = profile
        return env

    def _windows_login(self, login_bin: str) -> dict[str, str]:
        assert self.instance is not None and self.adapter.ctl_path is not None
        prefix = self.adapter.env_prefix
        env = {name: value for name, value in self.instance.env.items() if not name.startswith(prefix)}
        env["PATH"] = os.pathsep.join((login_bin, os.fspath(self.adapter.ctl_path.parent), env.get("PATH", "")))
        return {**env, "MSYS_NO_PATHCONV": "1", "MSYS2_ARG_CONV_EXCL": "*"}

    @property
    def user(self) -> str:
        """The account a destination `USER@HOST` names to reach the origin."""
        if WINDOWS:
            return getpass.getuser()
        import pwd

        return pwd.getpwuid(os.getuid()).pw_name

    def sever(self) -> None:
        """Cuts every ssh connection open to the origin now; sshd, the origin and later connections carry on. Not on
        Windows: the stand-in ssh holds no connection to cut."""
        assert self.proxy is not None, "the remote origin has no proxy: it has not started over an sshd"
        self.proxy.sever()

    def stop(self) -> None:
        """The proxy, then the sshd, then the origin (its live sessions reaped through its own server); every step runs
        whatever an earlier one raised."""
        proxy, self.proxy = self.proxy, None
        machine, self.machine = self.machine, None
        instance, self.instance = self.instance, None
        try:
            if proxy is not None:
                proxy.stop()
        finally:
            try:
                if machine is not None:
                    machine.stop()
            finally:
                if instance is not None:
                    self.adapter.stop(instance)

    def _install_ctl(self, ctl: Path) -> None:
        assert self.machine is not None
        link = self.machine.bin / self.adapter.ctl_name
        link.unlink(missing_ok=True)
        link.symlink_to(ctl)
