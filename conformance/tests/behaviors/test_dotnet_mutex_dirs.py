"""What a pane leaves in the user's runtime directory for .NET's named mutexes: a Rust-only fix, Linux here.

.NET 10.0.13 to 10.0.15 make `$XDG_RUNTIME_DIR/.dotnet` and `.dotnet/shm` by a rename that can replace the directory
another PowerShell made a moment before (dotnet/runtime#136236). PowerShell panes that start at once on a fresh runtime
directory, as sessions opened together or a headless restore after a login start them, can then leave one pane whose
line editor fails at every prompt. The build makes the directories, owner-only, before a PowerShell pane starts; a pane
of another shell gets none.

Linux only: the instance's runtime directory is the harness's private one there (on macOS .NET uses `TMPDIR`, which the
harness shares with the host). The PowerShell test needs a `pwsh` on PATH and skips without one."""

import os
import re
import shutil
import stat
import sys
import uuid

import pytest
from agterm_conformance.match import assert_ok, session_ids

pytestmark = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the private runtime directory is Linux's")

MUTEX_DIRECTORIES = (".dotnet", ".dotnet/shm", ".dotnet/lockfiles")
# A first PowerShell start in a fresh home builds its caches.
SHELL_START = 60.0
POWERSHELL_PANES = 4


def _marker():
    return f"DN{uuid.uuid4().hex[:8].upper()}"


def _runtime_dir(ctl):
    return ctl.instance.env["XDG_RUNTIME_DIR"]


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _runs_a_typed_line(ctl, sid, line, marker, prompt=None):
    if prompt is not None:
        # what is typed before PowerShell's line editor reads keys can be lost
        ctl.wait_text(sid, prompt, timeout=SHELL_START)
    assert_ok(ctl.request("session.type", sid, text=line))
    ctl.wait_text(sid, rf"(?m)^{marker}$", timeout=SHELL_START)


@pytest.mark.requires("posix-shell", reason="the panes run /bin/sh")
def test_panes_of_another_shell_make_no_dotnet_directory(launch):
    ctl = launch()
    sids = [*session_ids(ctl.tree()), _new(ctl), _new(ctl)]
    for sid in sids:
        ctl.wait_mounted(sid, "left")
        marker = _marker()
        _runs_a_typed_line(ctl, sid, f"printf '%s%s\\n' {marker[:4]} {marker[4:]}\n", marker)
    assert not os.path.lexists(os.path.join(_runtime_dir(ctl), ".dotnet"))


def test_powershell_panes_opened_at_once_each_read_typed_lines(launch):
    pwsh = shutil.which("pwsh")
    if pwsh is None:
        pytest.skip("no pwsh on PATH")
    ctl = launch(pane_shell=os.path.realpath(pwsh))
    runtime = _runtime_dir(ctl)
    # a session made at runtime starts its shell at once: these start together on the launch's new runtime directory
    created = [assert_ok(ctl.request("session.new"))["id"] for _ in range(POWERSHELL_PANES)]
    sids = list(dict.fromkeys([*session_ids(ctl.tree()), *created]))
    for sid in sids:
        ctl.wait_mounted(sid, "left", timeout=SHELL_START)
        marker = _marker()
        line = f"Write-Output ('{marker[:4]}' + '{marker[4:]}')\n"
        _runs_a_typed_line(ctl, sid, line, marker, prompt=r"(?m)^PS [^\n]*>\s*\Z")
    text = "\n".join(assert_ok(ctl.request("session.text", sid, all=True))["text"] for sid in sids)
    assert not re.search(r"ENOENT|Oops, something went wrong", text), text
    for below in MUTEX_DIRECTORIES:
        mode = os.lstat(os.path.join(runtime, below)).st_mode
        assert stat.S_ISDIR(mode) and stat.S_IMODE(mode) == 0o700, (below, oct(mode))
