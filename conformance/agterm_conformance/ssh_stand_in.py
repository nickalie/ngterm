"""Two `ssh` stand-ins, first on a viewer's PATH (`Adapter.launch(path_prefix=[stand_in.bin])`), each of which notes
every call (`invocations`).

`SshStandIn` reaches no machine: it answers a remote command from the answers a test sets, so a remote window's ways of
not connecting run on any host, Windows included. A remote command with no answer set fails as ssh does when it cannot
connect: exit 255 and ssh's words on stderr. The answers are read on each call, so a test changes them while the viewer
runs.

`LocalOriginSsh` reaches one host, which is this machine: it gives the remote command to a POSIX shell (Git Bash on
Windows) with the login's environment, on ssh's own stdio, and exits with the command's status. It is the Windows
remote origin's ssh (`remote_origin`), as a Windows host runs no unprivileged sshd. It has no connection sharing (`-O`)
and no forwards (`-N`), as Windows' OpenSSH client shares no connections.

On Windows each stand-in is distlib's `ssh.exe` script launcher over a Python script, as pip makes console scripts:
the app finds a program by `.exe` alone. The launcher holds its Python in a job object that ends with it, so a
viewer that ends `ssh.exe` ends the remote command too.
"""

from __future__ import annotations

import json
import os
import stat
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Mapping

# The stand-in's body: `{answers}` and `{calls}` are filled in.
_SCRIPT = """\
import json
import sys

words = sys.argv[1:]
with open({calls!r}, "a", encoding="utf-8", newline="\\n") as out:
    out.write("\\t".join(words) + "\\n")
remote = words[-1] if words else ""
host = words[-2] if len(words) > 1 else ""
with open({answers!r}, encoding="utf-8") as source:
    answers = json.load(source)
for answer in answers:
    if answer["contains"] in remote:
        sys.stdout.write(answer["stdout"])
        sys.stdout.flush()
        sys.exit(answer["status"])
sys.stderr.write(f"ssh: connect to host {{host}} port 22: Connection refused\\r\\n")
sys.exit(255)
"""

# The relay's body: `{calls}` and `{config}` are filled in. The config holds the host, the shell and the environment.
_RELAY = """\
import json
import subprocess
import sys

# the options of ssh(1) that take a value
VALUED = set("BbcDEeFIiJLlmOoPpQRSWw")
words = sys.argv[1:]
with open({calls!r}, "a", encoding="utf-8", newline="\\n") as out:
    out.write("\\t".join(words) + "\\n")
with open({config!r}, encoding="utf-8") as source:
    config = json.load(source)
index, flags = 0, set()
while index < len(words) and words[index].startswith("-") and words[index] != "-":
    word = words[index]
    index += 1
    if word == "--":
        break
    for at, flag in enumerate(word[1:], 1):
        flags.add(flag)
        if flag in VALUED:
            index += at == len(word) - 1
            break
destination = words[index] if index < len(words) else ""
command = " ".join(words[index + 1:])
host = destination.rpartition("@")[2]
if host != config["host"]:
    sys.stderr.write(f"ssh: Could not resolve hostname {{host}}: No such host is known.\\r\\n")
    sys.exit(255)
if flags & {{"O", "N"}} or not command:
    sys.stderr.write(f"ssh stand-in: no remote command to run: {{words}}\\r\\n")
    sys.exit(255)
stdin = subprocess.DEVNULL if "n" in flags else None
debug = config.get("debug")
if not debug or "t" in flags or "catalog" in command:
    status = subprocess.run([config["shell"], "-c", command], env=config["env"], stdin=stdin).returncode
    sys.exit(status if status >= 0 else 255)
done = subprocess.run([config["shell"], "-c", command], env=config["env"], stdin=stdin, capture_output=True)
sys.stdout.buffer.write(done.stdout)
sys.stdout.flush()
sys.stderr.buffer.write(done.stderr)
record = {{"words": words, "status": done.returncode}}
record["stdout"] = done.stdout.decode(errors="replace")[:3000]
record["stderr"] = done.stderr.decode(errors="replace")[:3000]
with open(debug, "a", encoding="utf-8") as out:
    out.write(json.dumps(record) + "\\n")
sys.exit(done.returncode if done.returncode >= 0 else 255)
"""

# How long `answer` waits for the calls that have the answers open to close them.
_REPLACE_PATIENCE = 2.0


def _install(directory: Path, body: str) -> Path:
    """`body` as the `ssh` in `directory / "bin"`, which it makes: a script on POSIX, distlib's launcher on Windows."""
    folder = directory / "bin"
    folder.mkdir(parents=True)
    if sys.platform != "win32":
        script = folder / "ssh"
        script.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        script.chmod(script.stat().st_mode | stat.S_IXUSR)
        return folder
    from distlib.scripts import ScriptMaker

    source = directory / "source"
    source.mkdir()
    (source / "ssh.py").write_text(f"#!python\n{body}", encoding="utf-8")
    maker = ScriptMaker(os.fspath(source), os.fspath(folder))
    maker.executable = sys.executable
    maker.make("ssh.py")
    if not (folder / "ssh.exe").is_file():
        raise RuntimeError(f"distlib made no ssh.exe: {sorted(os.listdir(folder))}")
    return folder


def _invocations(calls: Path) -> list[list[str]]:
    try:
        lines = calls.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return []
    return [line.split("\t") for line in lines]


class SshStandIn:
    """The stand-in under `root`: `bin` holds the `ssh` a viewer takes first, `answer` sets what a remote command
    gets, and `invocations` lists each call's words."""

    def __init__(self, root: Path) -> None:
        self.directory = root / "ssh-stand-in"
        self.directory.mkdir(parents=True)
        self.calls = self.directory / "calls"
        self.answers = self.directory / "answers.json"
        self.answer()
        body = _SCRIPT.format(calls=os.fspath(self.calls), answers=os.fspath(self.answers))
        self.bin = _install(self.directory, body)

    def answer(self, *answers: tuple[str, str, int]) -> None:
        """Each `(contains, stdout, status)`: a remote command holding `contains` prints `stdout` and exits with
        `status`; the first match wins, and any other command fails to connect. No answers: every call fails."""
        rules = [{"contains": contains, "stdout": stdout, "status": status} for contains, stdout, status in answers]
        temporary = self.answers.with_name(f".{self.answers.name}.tmp")
        temporary.write_text(json.dumps(rules), encoding="utf-8")
        # a call never reads a half-written file; on Windows a call that has the file open blocks the replace
        deadline = time.monotonic() + _REPLACE_PATIENCE
        while True:
            try:
                os.replace(temporary, self.answers)
                return
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.02)

    def invocations(self) -> list[list[str]]:
        return _invocations(self.calls)


class LocalOriginSsh:
    """The relay under `root`: `bin` holds the `ssh` a viewer takes first. A call to `host` or `USER@host` runs its
    remote command as `shell -c COMMAND` with `env` alone; a call to another host fails as an unknown host does.
    `invocations` lists each call's words."""

    def __init__(self, root: Path, host: str, shell: str, env: Mapping[str, str]) -> None:
        self.directory = root / "local-origin-ssh"
        self.directory.mkdir(parents=True)
        self.host = host
        self.calls = self.directory / "calls"
        config = self.directory / "config.json"
        keep = os.environ.get("CONFORMANCE_KEEP_LOGS")
        debug = os.path.join(keep, f"relay-{os.getpid()}-{id(self)}.jsonl") if keep else None
        if keep:
            os.makedirs(keep, exist_ok=True)
        settings = {"host": host, "shell": shell, "env": dict(env), "debug": debug}
        config.write_text(json.dumps(settings), encoding="utf-8")
        self.bin = _install(self.directory, _RELAY.format(calls=os.fspath(self.calls), config=os.fspath(config)))

    def invocations(self) -> list[list[str]]:
        return _invocations(self.calls)
