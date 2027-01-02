"""A second client of one of the Rust build's live sessions: the local stand-in for a viewer attached over ssh.

The sessions run in one session server per instance (`ngterm-session`), so the viewer is `ngterm-session attach`,
started as `ngterm_core::remote::ssh::attach_command` starts the viewer's on the origin, minus ssh: the attach
contract's variables (`NGTERM_LIVE_*`, empty meaning unset), explicit leadership claimed, and the create-only guard
after the session's name. On Windows, which has no pty to give it, it runs on pipes, as `attach` reads a piped input
there (`crates/ngterm-session/src/attach_tty/windows.rs`) and detaches at its end.

`print_output` is the other way into a session: `ngterm-session print`, by which `ngtermctl clipboard set` writes what
Windows' pseudoconsole would drop from the output of a program.
"""

from __future__ import annotations

import os
import subprocess
import sys
import uuid
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any, Protocol

from agterm_conformance import llvm_profiles
from agterm_conformance.impls.base import MINIMAL_PATH
from agterm_conformance.piped_process import PipedProcess

if TYPE_CHECKING:
    from agterm_conformance.pty_process import PtyProcess

# `ngterm_core::remote::ssh`'s `GONE_GUARD`: the viewer's program when the session is gone, in the Rust build's name.
GONE_GUARD = "printf '%s\\n' 'ngterm: remote session is gone'; exit 1"
# The same guard in Windows' own command interpreter, which every Windows has (`remote::origin`'s
# `WINDOWS_GONE_GUARD`): the Rust build's attach knows each form only as it is written there.
WINDOWS_GONE_GUARD = ("cmd.exe", "/d", "/s", "/c", "echo ngterm: remote session is gone& exit 1")
# A print of megabytes, on a loaded host.
PRINT_TIMEOUT = 60.0


class LiveInstance(Protocol):
    """What a leading client reads of the instance whose session it attaches."""

    live_dir: str
    home: Path
    env: dict[str, str]


def leading_client(
    instance: LiveInstance,
    endpoint: Mapping[str, Any],
    session: str,
    *,
    nonce: str | None = None,
    claim: bool = True,
    reclaim: str | None = None,
    detach_key: bool = False,
    program: Sequence[str] | None = None,
    terminal: Mapping[str, Any] | None = None,
) -> PtyProcess | PipedProcess:
    """`ngterm-session attach <session>` claiming the lead, so the pane's own client in `instance` follows.

    `endpoint` is the `live.tree` read-back; one naming another instance's namespace is refused. `nonce` is the attach's
    token (a fresh one by default); without `claim` it does not claim, and `reclaim` names the token of an attach whose
    lead it takes back as a viewer's reconnect after a dropped link does. With `detach_key` Ctrl+\\ detaches, as it
    does for a person who attaches from a terminal; the app's own viewer sends it to the program. A session that does
    not exist is created to run an explicit `program`. With the default guard the attach creates nothing: it prints the
    guard's line and exits 1. `terminal` gives the size of the client's terminal (`PtyProcess`'s `columns`, `rows` and
    `cell`); the pipes of Windows have none.
    """
    executable = _executable(instance, endpoint)
    env = _environment(instance) | {
        "NGTERM_LIVE_NO_DETACH_KEY": "" if detach_key else "1",
        "NGTERM_LIVE_MANAGED": nonce or uuid.uuid4().hex,
        "NGTERM_LIVE_MANAGED_CLAIM": "1" if claim else "",
        "NGTERM_LIVE_MANAGED_RECLAIM": reclaim or "",
    }
    if sys.platform == "win32":
        return PipedProcess([executable, "attach", session, *(program or WINDOWS_GONE_GUARD)], env)
    # Late: POSIX-only, and this module loads on Windows too.
    from agterm_conformance.pty_process import PtyProcess

    argv = [executable, "attach", session, *(program or ("/bin/sh", "-c", GONE_GUARD))]
    return PtyProcess(argv, env, **(terminal or {}))


def print_output(
    instance: LiveInstance, endpoint: Mapping[str, Any], session: str, data: bytes, timeout: float = PRINT_TIMEOUT
) -> None:
    """Writes `data` into the output of `session` as if its program printed it, and returns once the session has it."""
    argv = [_executable(instance, endpoint), "print", session]
    done = subprocess.run(
        argv, input=data, env=_environment(instance), stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        timeout=timeout, check=False,
    )
    if done.returncode != 0:
        raise RuntimeError(f"{argv} exited {done.returncode}: {done.stdout.decode(errors='replace')}")


def _executable(instance: LiveInstance, endpoint: Mapping[str, Any]) -> str:
    executable, directory = endpoint["executable"], endpoint["socketDirectory"]
    if directory != instance.live_dir:
        raise ValueError(f"endpoint socket directory {directory!r} is not this instance's {instance.live_dir!r}")
    if not os.path.isabs(executable):
        raise ValueError(f"endpoint executable {executable!r} is not absolute")
    return executable


def _environment(instance: LiveInstance) -> dict[str, str]:
    """The environment of `ngterm-session`'s commands in the namespace of `instance`."""
    env = {
        # Windows: the instance's own profile directories and system variables, without its app's variables.
        **({k: v for k, v in instance.env.items() if not k.startswith("NGTERM_")} if sys.platform == "win32" else {}),
        "PATH": MINIMAL_PATH,
        "HOME": os.fspath(instance.home),
        "TERM": "xterm-256color",
        # The variables the origin's own pane sets (`ngterm_core::live::support`), empty meaning unset.
        "NGTERM_LIVE_SESSION": "",
        "NGTERM_LIVE_SESSION_PREFIX": "",
        "NGTERM_LIVE_DIR": instance.live_dir,
    }
    # the run's coverage profile, as every process of the build under test gets (`llvm_profiles`), in the instance's pool
    if (profile := instance.env.get(llvm_profiles.PROFILE_VARIABLE)) is not None:
        env[llvm_profiles.PROFILE_VARIABLE] = profile
    llvm_profiles.apply(env)
    return env
