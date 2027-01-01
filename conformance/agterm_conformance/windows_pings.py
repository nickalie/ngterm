"""Pings in the panes of Windows shells: each goes to a loopback address of its own, by which a test finds it, in the
foreground of its pane, in the background or on a console of its own."""

from __future__ import annotations

import os
import random
import shutil
from collections.abc import Sequence
from typing import Any

from . import winproc

# How long a pane's PowerShell may take to start on a loaded Windows: its first start in a fresh profile builds caches.
SHELL_START = 60.0


def windows_shell(name: str) -> str | None:
    """The full path of the Windows shell `name`, or None when this machine has none: `powershell` 5.1 and `cmd` from
    the system directory, `pwsh` 7 from `PATH` but not a packaged one, `pwsh-store` as the Store PowerShell's app
    execution alias."""
    system = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
    if name == "powershell":
        path = os.path.join(system, "WindowsPowerShell", "v1.0", "powershell.exe")
    elif name == "cmd":
        path = os.path.join(system, "cmd.exe")
    elif name == "pwsh-store":
        path = os.path.join(os.environ.get("LOCALAPPDATA", ""), "Microsoft", "WindowsApps", "pwsh.exe")
    else:
        # `PATH` can give the Store alias first: then this case would be the packaged one, as `pwsh-store`
        folders = os.environ.get("PATH", "").split(os.pathsep)
        unpackaged = os.pathsep.join(f for f in folders if f and "windowsapps" not in os.path.normcase(f))
        path = shutil.which("pwsh", path=unpackaged)
    return path if path and os.path.isfile(path) else None


def addresses(count: int) -> list[str]:
    """`count` loopback addresses that no other test pings."""
    second, third = random.randrange(1, 255), random.randrange(1, 255)
    return [f"127.{second}.{third}.{last}" for last in range(1, count + 1)]


def pings() -> dict[str, winproc.Process]:
    """The pings that run, by address."""
    found = {}
    for process in winproc.processes():
        if process.name.lower() != "ping.exe":
            continue
        if argv := winproc.command_line(process.pid):
            found[argv[-1]] = process
    return found


def running(wanted: Sequence[str]) -> set[str]:
    return set(wanted) & pings().keys()


def wait_prompt(ctl: Any, sid: str, shell: str) -> None:
    """Wait for `shell`'s first prompt: what is typed before PowerShell's line editor reads keys can be lost."""
    prompt = r"(?m)^[A-Z]:\\[^\n]*>\s*\Z" if shell == "cmd" else r"(?m)^PS [^\n]*>\s*\Z"
    ctl.wait_text(sid, prompt, timeout=SHELL_START)
