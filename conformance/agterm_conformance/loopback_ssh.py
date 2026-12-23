"""Another machine on loopback: an unprivileged `sshd` of the test's own and the viewer side's ssh client set up to
reach it, so the instance under test runs its real ssh against a real server. The server is POSIX only. The client also
runs on Windows, with the inbox OpenSSH, against a server in a guest OS (`guest_origin`).

The server (`LoopbackMachine`) listens on 127.0.0.1 alone on a free port, takes one generated key and nothing else, and
reads only the files written here (its config, host key, `authorized_keys`), never the account's `~/.ssh` or the
system's sshd configuration. Every login runs the machine's forced command, which hands the client's command to the
account's login shell as sshd itself would, but with the machine's own HOME and the bare PATH sshd gives a command:
what that HOME's `.local/bin` holds is what the far side has installed. sshd gives the machine's HOME to the login shell
that starts the forced command as well, so that shell reads the machine's startup files, not the account's. It is
ported from the mobile e2e test's support code (`crates/ngterm-mobile/tests/support/sshd.rs`).

The client side (`SshClient`) is a directory holding an `ssh` first on the instance's PATH: OpenSSH reads the account's
`~/.ssh` from the password database, not from HOME, so the isolated HOME alone cannot hold its config. The stand-in runs
the system's ssh with `-F` and a config naming each machine by its alias, its known host key and its identity, with no
agent, no connection sharing and nothing read from the account's own files. On Windows it is the `.exe` that
`ssh_stand_in` makes, which ends its ssh when the viewer ends it.
"""

from __future__ import annotations

import contextlib
import getpass
import os
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import time
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Protocol

import pytest

from agterm_conformance import clock
from agterm_conformance.ssh_stand_in import install_program

WINDOWS = sys.platform == "win32"
# Windows' own OpenSSH client, not the one Git for Windows puts on PATH
INBOX_OPENSSH = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "OpenSSH")
SSHD_DIRECTORIES = ("/usr/sbin", "/usr/local/sbin", "/usr/bin", "/sbin")
# where the app looks for the system's sshd (`ngterm-core`'s `remote/this_machine.rs`), not on PATH as `find_program`
SYSTEM_SSHD = (
    (
        os.path.join(INBOX_OPENSSH, "sshd.exe"),
        os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "OpenSSH", "sshd.exe"),
    )
    if WINDOWS
    else ("/usr/sbin/sshd", "/usr/bin/sshd", "/run/current-system/sw/bin/sshd", "/usr/local/sbin/sshd")
)
READY_TIMEOUT = 15.0
# the PATH sshd gives a login
LOGIN_PATH = "/usr/bin:/bin"
# the PATH the viewer side runs its ssh stand-in with
CLIENT_PATH = "/usr/bin:/bin"


def find_program(name: str, extra: tuple[str, ...] = ()) -> str | None:
    """`name` on PATH, then in `extra`: an absolute path, as sshd re-executes itself."""
    found = shutil.which(name)
    if found:
        return os.path.abspath(found)
    for directory in extra:
        candidate = os.path.join(directory, name)
        if os.access(candidate, os.X_OK):
            return candidate
    return None


def _find_client(name: str) -> str | None:
    return shutil.which(name, path=INBOX_OPENSSH) if WINDOWS else find_program(name)


def find_openssh(server: bool = True) -> tuple[dict[str, str | None], str | None]:
    """sshd (with `server`), ssh and ssh-keygen by name (None where missing), and why the loopback machine cannot run,
    or None."""
    found = {name: _find_client(name) for name in ("ssh", "ssh-keygen")}
    if server:
        found = {"sshd": find_program("sshd", SSHD_DIRECTORIES), **found}
    missing = [name for name, path in found.items() if path is None]
    if not missing:
        return found, None
    needed = "server and client" if server else "client"
    return found, f"no {', '.join(missing)} on this machine: the loopback machine needs OpenSSH's {needed}"


def require_openssh() -> tuple[str, str, str]:
    """sshd, ssh and ssh-keygen, or the test is skipped with the missing one named; under CI it fails instead, as a
    runner that should carry them must not pass by skipping."""
    found, reason = find_openssh()
    if reason is not None:
        if os.environ.get("CI"):
            pytest.fail(reason)
        pytest.skip(reason)
    return found["sshd"], found["ssh"], found["ssh-keygen"]  # type: ignore[return-value]


def _printed_config(argv: Sequence[str], env: Mapping[str, str] | None = None) -> dict[str, list[str]] | None:
    """The values by lower-case key that `ssh -G` or `sshd -G` prints, or None when it fails."""
    printed = clock.run(argv, 60, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if printed.returncode != 0:
        return None
    config: dict[str, list[str]] = {}
    for line in printed.stdout.splitlines():
        key, _, value = line.strip().partition(" ")
        config.setdefault(key.lower(), []).append(value.strip())
    return config


def loopback_stays_a_remote(env: Mapping[str, str], sshd_paths: Sequence[str] = SYSTEM_SSHD) -> str | None:
    """Why an app with the environment `env` takes no entry `127.0.0.1` of `remotes.conf` for this machine, or None
    where it does: its ssh, by the config of the account and the system, must reach loopback with no proxy, on a port
    that the system's sshd listens on. An sshd that does not print its config, as an old one, counts as one on 22."""
    ssh = shutil.which("ssh", path=env["PATH"])
    if ssh is None:
        return "no ssh on the app's PATH"
    client = _printed_config([ssh, "-G", "127.0.0.1"], env)
    if client is None:
        return "ssh prints no config for 127.0.0.1"
    if any(value != "none" for key in ("proxyjump", "proxycommand") for value in client.get(key, [])):
        return "ssh reaches 127.0.0.1 through a proxy"
    host, port = (client.get(key, [""])[0] for key in ("hostname", "port"))
    if host not in ("127.0.0.1", "::1", "localhost"):
        return f"ssh takes 127.0.0.1 for {host or 'no host'}"
    sshd = next((path for path in sshd_paths if os.path.exists(path)), None)
    if sshd is None:
        return "no sshd of the system on this machine"
    ports = (_printed_config([sshd, "-G"]) or {}).get("port") or ["22"]
    return None if port in ports else f"the system's sshd listens on {', '.join(ports)}, and ssh uses {port}"


def _keygen(keygen: str, path: Path, comment: str) -> str:
    subprocess.run(
        [keygen, "-q", "-t", "ed25519", "-N", "", "-C", comment, "-f", os.fspath(path)],
        check=True,
        stdin=subprocess.DEVNULL,
        capture_output=True,
    )
    return path.with_suffix(".pub").read_text().strip()


def new_key(path: Path, comment: str) -> str:
    """A fresh ed25519 key pair at `path` (and `path`.pub) that no machine knows; its public line."""
    keygen = _find_client("ssh-keygen")
    if keygen is None:
        raise RuntimeError("no ssh-keygen on this machine")
    return _keygen(keygen, path, comment)


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def _banner(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=2) as stream:
            stream.settimeout(2)
            return stream.recv(4) == b"SSH-"
    except OSError:
        return False


def _account():
    """The account's password-database entry (`pwd` exists on POSIX hosts only)."""
    import pwd

    return pwd.getpwuid(os.getuid())


def _config_word(path: Path | str) -> str:
    text = os.fspath(path)
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def _lock_to_account(directory: Path) -> None:
    """Windows' ssh refuses a private key that others can read, and a file a test writes here inherits the directory's
    access list."""
    subprocess.run(
        ["icacls", os.fspath(directory), "/inheritance:r", "/grant:r", f"{getpass.getuser()}:(OI)(CI)F"],
        check=True, stdin=subprocess.DEVNULL, capture_output=True,
    )


class Machine(Protocol):
    """What the client's config names of a machine: one of this host's, or a guest's (`guest_origin.GuestMachine`)."""

    @property
    def alias(self) -> str: ...
    @property
    def port(self) -> int: ...
    @property
    def host_public(self) -> str: ...
    @property
    def user(self) -> str: ...


class LoopbackMachine:
    """One machine: its sshd, its HOME and what its forced command exports. Stop it with `stop`."""

    def __init__(
        self, root: Path, alias: str, client_key: str, env: Mapping[str, str] | None = None, home: Path | None = None
    ) -> None:
        """`home` is the HOME logins get, by default one of the machine's own: an app already running there passes
        its own, so a login sees what that app's user has."""
        self.alias = alias
        self.directory = root / f"machine-{alias}"
        self.directory.mkdir(parents=True, exist_ok=True)
        self.home = home if home is not None else self.directory / "home"
        self.bin = self.home / ".local" / "bin"
        self.bin.mkdir(parents=True, exist_ok=True)
        self.env = dict(env or {})
        self.port = 0
        self.host_public = ""
        self._client_key = client_key
        self._process: subprocess.Popen[bytes] | None = None

    @property
    def log(self) -> Path:
        return self.directory / "sshd.log"

    @property
    def user(self) -> str:
        return _account().pw_name

    def log_text(self) -> str:
        try:
            return self.log.read_text(errors="replace")
        except OSError:
            return ""

    def start(self, sshd: str, keygen: str) -> None:
        host_key = self.directory / "host_ed25519"
        self.host_public = _keygen(keygen, host_key, f"loopback-{self.alias}")
        authorized = self.directory / "authorized_keys"
        authorized.write_text(self._client_key + "\n")
        authorized.chmod(0o600)
        force = self._write_force_command()
        self._warm_login_shell()
        last = ""
        # a free port goes back to the kernel before sshd binds it, so another process may win it
        for _ in range(3):
            self.port = _free_port()
            config = self.directory / "sshd_config"
            config.write_text(self._config_text(host_key, authorized, force))
            self._process = subprocess.Popen(
                [sshd, "-D", "-f", os.fspath(config), "-E", os.fspath(self.log)],
                env={"PATH": "/usr/bin:/bin:/usr/sbin:/sbin"},
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            deadline = clock.monotonic() + READY_TIMEOUT
            while clock.monotonic() < deadline:
                if self._process.poll() is not None:
                    break
                if _banner(self.port):
                    return
                time.sleep(0.05)
            last = f"sshd for {self.alias} did not answer on {self.port}:\n{self.log_text()}"
            self.stop()
        raise RuntimeError(last)

    @contextlib.contextmanager
    def unanswered(self) -> Iterator[None]:
        """Inside the block sshd answers no new login, as a host that stopped answering: its listener is stopped
        (SIGSTOP). A connection already open runs in a process of its own and carries on."""
        assert self._process is not None, f"sshd for {self.alias} has not started"
        os.kill(self._process.pid, signal.SIGSTOP)
        try:
            yield
        finally:
            os.kill(self._process.pid, signal.SIGCONT)

    def stop(self) -> None:
        process, self._process = self._process, None
        if process is None:
            return
        # our own child by its handle; each connection's process ends with its client
        process.terminate()
        try:
            clock.wait_process(process, 10)
        except subprocess.TimeoutExpired:
            process.kill()
            clock.wait_process(process, 10)

    def _warm_login_shell(self) -> None:
        """Starts the account's shell once in this HOME, as a machine someone logs into has: a shell's first start in
        an empty HOME (fish writes its config and variables) can outlast a viewer's deadline on a loaded host."""
        shell = _account().pw_shell or "/bin/sh"
        clock.run(
            [shell, "-c", "true"],
            120,
            env={"HOME": os.fspath(self.home), "PATH": LOGIN_PATH, "USER": _account().pw_name},
            stdin=subprocess.DEVNULL,
            capture_output=True,
        )

    def _write_force_command(self) -> Path:
        """The command every login runs: the client's own through the account's login shell, as sshd runs it, with
        this machine's HOME, sshd's bare PATH and whatever the machine exports."""
        shell = _account().pw_shell or "/bin/sh"
        exports = {"HOME": os.fspath(self.home), "PATH": LOGIN_PATH, **self.env}
        assignments = " ".join(f"{name}={shlex.quote(value)}" for name, value in exports.items())
        script = self.directory / "force-command"
        script.write_text(
            "#!/bin/sh\n"
            # the variables sshd itself sets for a session, and nothing of the account's environment
            f'exec /usr/bin/env -i USER="$USER" LOGNAME="$LOGNAME" SHELL={shlex.quote(shell)} '
            'TERM="${TERM:-dumb}" SSH_CONNECTION="$SSH_CONNECTION" SSH_CLIENT="$SSH_CLIENT" '
            'SSH_TTY="${SSH_TTY:-}" '
            f'{assignments} {shlex.quote(shell)} -c "$SSH_ORIGINAL_COMMAND"\n'
        )
        script.chmod(0o755)
        return script

    def _config_text(self, host_key: Path, authorized: Path, force: Path) -> str:
        user = _account().pw_name
        return (
            "ListenAddress 127.0.0.1\n"
            f"Port {self.port}\n"
            f"HostKey {_config_word(host_key)}\n"
            f"PidFile {_config_word(self.directory / 'sshd.pid')}\n"
            # sshd expands %-tokens in it
            f"AuthorizedKeysFile {_config_word(authorized).replace('%', '%%')}\n"
            "AuthenticationMethods publickey\n"
            "PubkeyAuthentication yes\n"
            "PasswordAuthentication no\n"
            "KbdInteractiveAuthentication no\n"
            f"AllowUsers {user}\n"
            "StrictModes no\n"
            "PermitUserRC no\n"
            "PermitUserEnvironment no\n"
            "PermitTTY yes\n"
            "AllowTcpForwarding yes\n"
            "AllowAgentForwarding no\n"
            "X11Forwarding no\n"
            "PrintMotd no\n"
            "UsePAM no\n"
            # the login shell sshd starts the forced command with reads its startup files from HOME (fish's
            # config.fish, zsh's .zshenv, bash's .bashrc over ssh): this machine's, never the account's own
            f"SetEnv {_config_word(f'HOME={os.fspath(self.home)}')}\n"
            f"ForceCommand {force}\n"
            "LogLevel VERBOSE\n"
        )


# The Windows client's body: `{harness}`, `{calls}`, `{ssh}` and `{config}` are filled in.
_WINDOWS_SSH = """\
import os
import sys

sys.path.insert(0, {harness!r})
from agterm_conformance import winproc

words = sys.argv[1:]
with open({calls!r}, "a", encoding="utf-8", newline="\\n") as out:
    out.write("\\t".join(words) + "\\n")
sys.exit(winproc.run_held([{ssh!r}, "-F", {config!r}, *words], dict(os.environ), None))
"""


# Drops what a presentation stream tells of restarts (`SshClient.without_respawns`); every other line passes as it is.
_RESPAWN_FILTER = """\
import json
import sys

for line in sys.stdin.buffer:
    if b'"pane.respawn"' in line or b'"respawns"' in line:
        frame = json.loads(line)
        if frame.get("kind") == "pane.respawn":
            continue
        if respawns := (frame.get("snapshot") or {}).get("respawns"):
            respawns["generations"] = {}
            line = json.dumps(frame, separators=(",", ":")).encode() + b"\\n"
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
"""


class SshClient:
    """The viewer side: a key, a config naming each machine and an `ssh` stand-in that reads only that config."""

    def __init__(self, root: Path, ssh: str, keygen: str) -> None:
        self.directory = root / "ssh-client"
        self.bin = self.directory / "bin"
        if WINDOWS:
            self.directory.mkdir(parents=True)
            _lock_to_account(self.directory)
        else:
            self.bin.mkdir(parents=True)
        self.identity = self.directory / "id_ed25519"
        self.public_key = _keygen(keygen, self.identity, "loopback-viewer")
        self.config = self.directory / "config"
        self.known_hosts = self.directory / "known_hosts"
        self.calls = self.directory / "calls"
        self.respawns_hidden = self.directory / "respawns-hidden"
        self._machines: list[tuple[Machine, int | None]] = []
        self.program = self.bin / ("ssh.exe" if WINDOWS else "ssh")
        if WINDOWS:
            harness = os.fspath(Path(__file__).resolve().parents[1])
            install_program(self.directory, _WINDOWS_SSH.format(
                harness=harness, calls=os.fspath(self.calls), ssh=ssh, config=os.fspath(self.config)
            ))
        else:
            self._write_wrapper(ssh)
        self._write()

    def _write_wrapper(self, ssh: str) -> None:
        wrapper = self.program
        run = f"{shlex.quote(ssh)} -F {shlex.quote(os.fspath(self.config))} \"$@\""
        hidden = shlex.quote(os.fspath(self.respawns_hidden))
        respawn_filter = self.directory / "respawn-filter.py"
        respawn_filter.write_text(_RESPAWN_FILTER)
        hide = f"{shlex.quote(sys.executable)} -I {shlex.quote(os.fspath(respawn_filter))}"
        wrapper.write_text(
            "#!/bin/sh\n"
            # one line per invocation, its words tab-joined, so a test can tell what the app ran
            f"(IFS='\t'; printf '%s\\n' \"$*\") >> {shlex.quote(os.fspath(self.calls))}\n"
            f"if [ -f {hidden} ]; then case \"$*\" in *' present '*)\n"
            f"  {run} | {hide}; exit;;\n"
            "esac; fi\n"
            f"exec {run}\n"
        )
        wrapper.chmod(0o755)

    @contextlib.contextmanager
    def without_respawns(self) -> Iterator[None]:
        """The presentation streams started meanwhile tell of no restart, neither in a `pane.respawn` frame nor in the
        counts of a snapshot, as from an origin whose build does not count a `session.restart` (before ngterm
        v0.2.10)."""
        if WINDOWS:
            raise NotImplementedError("the Windows ssh stand-in filters no stream")
        self.respawns_hidden.touch()
        try:
            yield
        finally:
            self.respawns_hidden.unlink()

    def _environment(self) -> dict[str, str]:
        if WINDOWS:
            return dict(os.environ)
        return {"PATH": CLIENT_PATH, "HOME": os.fspath(self.directory)}

    def add(self, machine: Machine, port: int | None = None) -> None:
        """`port` reaches the machine through something in front of its sshd (a proxy), by default its sshd itself."""
        self._machines.append((machine, port))
        self._write()

    def warm(self, machine: Machine) -> None:
        """One login to `machine` before a test asks anything of it, so the first answer a test reads does not pay for
        the host's cold start of ssh, sshd and the account's shell."""
        clock.run(
            [os.fspath(self.program), "-T", "-o", "BatchMode=yes", machine.alias, "true"],
            120,
            env=self._environment(),
            stdin=subprocess.DEVNULL,
            capture_output=True,
        ).check_returncode()
        self.calls.unlink(missing_ok=True)

    def stop_master(self, host: str, control_path: str) -> subprocess.CompletedProcess[str]:
        """`ssh -O stop` on the master at `control_path`: it takes no new channels, its open ones run on."""
        return clock.run(
            [os.fspath(self.program), "-O", "stop", "-o", f"ControlPath={control_path}", host],
            30,
            env=self._environment(),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
        )

    def invocations(self) -> list[list[str]]:
        try:
            lines = self.calls.read_text().splitlines()
        except FileNotFoundError:
            return []
        return [line.split("\t") for line in lines]

    def _write(self) -> None:
        blocks = [
            f"Host {machine.alias}\n"
            "  HostName 127.0.0.1\n"
            f"  Port {port or machine.port}\n"
            f"  User {machine.user}\n"
            f"  HostKeyAlias {machine.alias}\n"
            f"  IdentityFile {_config_word(self.identity)}\n"
            "  IdentitiesOnly yes\n"
            "  IdentityAgent none\n"
            for machine, port in self._machines
        ]
        common = (
            "Host *\n"
            f"  UserKnownHostsFile {_config_word(self.known_hosts)}\n"
            f"  GlobalKnownHostsFile {os.devnull}\n"
            "  StrictHostKeyChecking yes\n"
            "  UpdateHostKeys no\n"
            "  ControlMaster no\n"
            "  ControlPath none\n"
            "  ForwardAgent no\n"
        )
        self.config.write_text("".join(blocks) + common)
        self.known_hosts.write_text(
            "".join(f"{machine.alias} {machine.host_public}\n" for machine, _ in self._machines)
        )
