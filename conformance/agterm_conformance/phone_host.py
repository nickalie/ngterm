"""A host that phones pair with: an unprivileged `sshd` of the test's own (`loopback_ssh`) that reads the keys file
which `ngtermctl phone` edits, and the ssh client of a phone.

`NGTERM_SSH_FIXTURE` names the host's directory. ngterm's CLI then takes that directory for the user's home and for
sshd's own, so no command reads or writes the account's `~/.ssh`. Upstream's release CLI has no such variable: a test
that runs a phone command requires `phone-fixture`."""

from __future__ import annotations

import base64
import contextlib
import json
import os
import re
import shlex
import signal
import struct
import subprocess
import sys
import urllib.parse
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path

import pytest

from agterm_conformance import clock, llvm_profiles
from agterm_conformance.loopback_ssh import LoopbackMachine, _config_word, new_key, require_openssh
from agterm_conformance.piped_process import PipedProcess
from agterm_conformance.plugin import Cli, CliResult
from agterm_conformance.wait import wait_until

FIXTURE_VARIABLE = "NGTERM_SSH_FIXTURE"
ANSWER_TIMEOUT = 30.0


def code_fields(url: str) -> dict[str, str]:
    """The fields of a pairing code."""
    return dict(urllib.parse.parse_qsl(url.split("?", 1)[1], strict_parsing=True))


class PhoneFiles:
    """The keys file alone, for the commands that need no sshd."""

    def __init__(self, cli: Cli, directory: Path) -> None:
        self.cli = cli
        self.directory = directory
        self.env = {**cli.instance.env, FIXTURE_VARIABLE: os.fspath(directory)}
        self.keys = directory / ".ssh" / "authorized_keys"

    def phone(self, *args: str, input: str | None = None) -> CliResult:
        return self.cli.local("phone", *args, env=self.env, input=input)

    def write(self, text: bytes) -> None:
        self.keys.parent.mkdir(mode=0o700, exist_ok=True)
        self.keys.write_bytes(text)


class _Sshd(LoopbackMachine):
    """The loopback machine with no forced command, so each key line of the phones' own file decides what a login
    runs."""

    def start(self, sshd: str, keygen: str) -> None:
        # from OpenSSH 9.8 on, sshd shuts out an address after some refused logins; an older one refuses the option
        probe = [sshd, "-G", "-f", os.devnull, "-o", "PerSourcePenalties=no"]
        self._penalizes = clock.run(probe, 60, stdin=subprocess.DEVNULL, capture_output=True).returncode == 0
        super().start(sshd, keygen)

    def _config_text(self, host_key: Path, authorized: Path, force: Path) -> str:
        keys = self.directory / ".ssh" / "authorized_keys"
        base = super()._config_text(host_key, keys, force)
        lines = [line for line in base.splitlines() if not line.startswith(("ForceCommand ", "SetEnv "))]
        variables = {"HOME": self.home, FIXTURE_VARIABLE: self.directory}
        words = " ".join(_config_word(f"{name}={value}") for name, value in variables.items())
        if self._penalizes:
            lines.append("PerSourcePenalties no")
        return "\n".join([*lines, f"SetEnv {words}", ""])


class PhoneHost(PhoneFiles):
    """The keys file behind a running sshd. Stop it with `stop`."""

    def __init__(self, cli: Cli, root: Path) -> None:
        if sys.platform == "win32":
            pytest.skip("the loopback machine is POSIX only: a Windows host runs no unprivileged sshd")
        sshd, self._ssh, self._keygen = require_openssh()
        self._sshd = sshd
        self._machine = _Sshd(root, "phones", "")
        super().__init__(cli, self._machine.directory)
        self._machine.start(sshd, self._keygen)
        self._known_hosts = root / "known_hosts"
        self._known_hosts.write_text(f"phones {self._machine.host_public}\n")

    @property
    def port(self) -> int:
        return self._machine.port

    @property
    def config(self) -> Path:
        return self.directory / "sshd_config"

    def sshd_without_rights(self) -> Path:
        """An sshd that may not read `config`, as for a user where only root reads it. The mode of the file is not
        enough: CI runs the suite as root."""
        self.config.chmod(0)
        program = self.directory / "sshd-without-rights"
        config = shlex.quote(os.fspath(self.config))
        program.write_text(
            "#!/bin/sh\n"
            f'if [ "$1" = -f ] && [ "$2" = {config} ]; then echo "$2: Permission denied" >&2; exit 1; fi\n'
            f'exec {shlex.quote(self._sshd)} "$@"\n'
        )
        program.chmod(0o755)
        return program

    def sshd_that_waits(self) -> SlowSshd:
        """An sshd whose answers a test can hold back, as those of a slow host."""
        return SlowSshd(self.directory, self._sshd, self.config, self.port)

    def as_administrator(self, command: Sequence[str]) -> str:
        """What `command`, a query of `sshd_without_rights`, prints for somebody who can read the config."""
        assert command[0] == os.fspath(self.directory / "sshd-without-rights"), command
        self.config.chmod(0o600)
        ran = clock.run([self._sshd, *command[1:]], 60, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        self.config.chmod(0)
        assert ran.returncode == 0, ran.stderr
        return ran.stdout

    def stop(self) -> None:
        self._machine.stop()

    def fingerprint(self) -> str:
        """The host key's, as `ssh-keygen -l` prints it."""
        listed = clock.run([self._keygen, "-l", "-f", os.fspath(self.directory / "host_ed25519.pub")], 60,
                           capture_output=True, text=True)
        return listed.stdout.split()[1]

    def scanned(self, code: Mapping[str, str], directory: Path) -> Path:
        """The identity file of the throwaway login that `code` carries."""
        seed = base64.b64decode(code["k"])
        (row,) = [line for line in self.keys.read_text(errors="replace").splitlines() if "ngterm-pairing:" in line]
        encoded = re.search(r" ssh-ed25519 (\S+) ", row)
        assert encoded, row
        path = directory / "scanned"
        path.write_text(_private_key(seed, base64.b64decode(encoded[1])))
        path.chmod(0o600)
        return path

    def pair(self, *args: str) -> Pairing:
        return Pairing(self, args)

    def login(self, identity: Path, *command: str) -> list[str]:
        return [
            self._ssh, "-F", os.devnull, "-T", "-p", str(self.port), "-i", os.fspath(identity),
            "-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none", "-o", "BatchMode=yes", "-o", "HostKeyAlias=phones",
            "-o", f"UserKnownHostsFile={self._known_hosts}", "-o", "StrictHostKeyChecking=yes",
            f"{self._machine.user}@127.0.0.1", *command,
        ]

    def run(self, identity: Path, *command: str) -> subprocess.CompletedProcess[str]:
        """`command` in a login with `identity`, to its end."""
        return clock.run(self.login(identity, *command), 60, input="", capture_output=True, text=True)


class SlowSshd:
    """The program and the config of a host's sshd. It reports a second listen address, `127.1`, and each query
    waits while `held()` runs."""

    def __init__(self, directory: Path, sshd: str, config: Path, port: int) -> None:
        self._hold = directory / "hold"
        self._waiting = directory / "waiting"
        program = directory / "slow-sshd"
        hold, waiting = (shlex.quote(os.fspath(path)) for path in (self._hold, self._waiting))
        program.write_text(
            "#!/bin/sh\n"
            f"if [ -e {hold} ]; then : > {waiting}; fi\n"
            f"while [ -e {hold} ]; do sleep 0.05; done\n"
            f'{shlex.quote(sshd)} "$@" || exit\n'
            f"echo listenaddress 127.1:{port}\n"
        )
        program.chmod(0o755)
        self.setting = {"enabled": True, "program": os.fspath(program), "config": os.fspath(config), "port": ""}

    @contextlib.contextmanager
    def held(self) -> Iterator[Callable[[], None]]:
        """Holds the queries back until the block ends. It gives a wait for a query that is held."""
        self._waiting.unlink(missing_ok=True)
        self._hold.touch()
        try:
            yield lambda: wait_until(self._waiting.exists)
        finally:
            self._hold.unlink()


class Pairing:
    """One `ngtermctl phone pair --show-code` on a terminal of its own; it ends with the block."""

    def __init__(self, host: PhoneHost, args: Sequence[str]) -> None:
        # it loads on POSIX only
        from agterm_conformance.pty_process import PtyProcess

        self.host = host
        argv = [os.fspath(host.cli.ctl_path), "phone", "pair", "--show-code", *args]
        self._process = PtyProcess(argv, llvm_profiles.with_profile(host.env))

    def __enter__(self) -> Pairing:
        return self

    def __exit__(self, *_: object) -> None:
        self._process.stop()

    def shows(self, text: str) -> str:
        """All output, once `text` is in it."""
        wait_until(lambda: text in self._process.output() or self._process.process.poll() is not None,
                   timeout=ANSWER_TIMEOUT)
        output = self._process.output()
        assert text in output, output
        return output.replace("\r\n", "\n")

    def type(self, text: str) -> None:
        self._process.send(text.encode())

    def interrupt(self) -> None:
        """What Ctrl-C sends: this terminal controls no process, so the character alone sends nothing."""
        self._process.process.send_signal(signal.SIGINT)

    def exit_code(self) -> int:
        return clock.wait_process(self._process.process, ANSWER_TIMEOUT)

    def code(self) -> dict[str, str]:
        """The fields of the code on the terminal."""
        url = re.search(r"^(ngterm://host\?\S+)$", self.shows("Ctrl-C cancels it."), re.MULTILINE)
        assert url, self._process.output()
        return code_fields(url[1])

    def scan(self, directory: Path) -> Path:
        return self.host.scanned(self.code(), directory)


class Phone:
    """A phone with a key of its own."""

    def __init__(self, directory: Path, name: str) -> None:
        self.name = name
        self.identity = directory / name.replace(" ", "-")
        self.public = new_key(self.identity, "ngterm")

    def request(self) -> str:
        return json.dumps({"key": self.public, "name": self.name})

    def asks(self, host: PhoneHost, scanned: Path) -> PipedProcess:
        """The login that asks the host to add this phone. It gives its request and ends its input."""
        asking = PipedProcess(host.login(scanned), os.environ)
        asking.send(self.request().encode())
        assert asking.process.stdin is not None
        asking.process.stdin.close()
        return asking


def answers(asking: PipedProcess) -> list[dict]:
    """The JSON lines that a phone's request got, once its login ended."""
    clock.wait_process(asking.process, ANSWER_TIMEOUT)
    asking.stop()
    return [json.loads(line) for line in asking.output().splitlines() if line.startswith("{")]


def _private_key(seed: bytes, public_blob: bytes) -> str:
    """An open `openssh-key-v1` file of the ed25519 key pair."""

    def string(data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + data

    public = public_blob[-32:]
    private = bytes(8) + string(b"ssh-ed25519") + string(public) + string(seed + public) + string(b"")
    private += bytes(range(1, 1 + -len(private) % 8))
    blob = b"openssh-key-v1\0" + string(b"none") + string(b"none") + string(b"") + struct.pack(">I", 1)
    body = base64.encodebytes(blob + string(public_blob) + string(private)).decode()
    return f"-----BEGIN OPENSSH PRIVATE KEY-----\n{body}-----END OPENSSH PRIVATE KEY-----\n"
