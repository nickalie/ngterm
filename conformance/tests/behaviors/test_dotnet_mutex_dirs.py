"""What a pane leaves in the user's runtime directory for .NET's named mutexes: a Rust-only fix, Linux here.

.NET 10.0.13 to 10.0.15 make `$XDG_RUNTIME_DIR/.dotnet` and `.dotnet/shm` by a rename that can replace the directory
another PowerShell made a moment before (dotnet/runtime#136236). PowerShell panes that start at once on a fresh runtime
directory, as sessions opened together or a headless restore after a login start them, can then leave one pane whose
line editor fails at every prompt. The build makes the directories, owner-only, before a PowerShell pane starts; a pane
of another shell gets none.

Linux only: the instance's runtime directory is the harness's private one there (on macOS .NET uses `TMPDIR`, which the
harness shares with the host). CI has no PowerShell on Linux, so a program named `pwsh` that runs `/bin/sh` holds the
directories there. The test with a real PowerShell needs a `pwsh` on PATH and skips without one, so it is a local
check: without the fix it fails on the missing `.dotnet/lockfiles` on x86-64, and on the pane that loses the race on
any architecture."""

import os
import re
import shlex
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


def _fake_pwsh(directory):
    """A program named `pwsh` that runs /bin/sh: the build knows PowerShell only by its name."""
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "pwsh"
    path.write_text("#!/bin/sh\nexec /bin/sh\n")
    path.chmod(0o755)
    return str(path)


def _assert_owner_only_directories(runtime):
    for below in MUTEX_DIRECTORIES:
        mode = os.lstat(os.path.join(runtime, below)).st_mode
        assert stat.S_ISDIR(mode) and stat.S_IMODE(mode) == 0o700, (below, oct(mode))


@pytest.mark.requires("posix-shell", reason="the panes run /bin/sh")
def test_panes_of_another_shell_make_no_dotnet_directory(launch):
    ctl = launch()
    sids = [*session_ids(ctl.tree()), _new(ctl), _new(ctl)]
    for sid in sids:
        ctl.wait_mounted(sid, "left")
        marker = _marker()
        _runs_a_typed_line(ctl, sid, f"printf '%s%s\\n' {marker[:4]} {marker[4:]}\n", marker)
    assert not os.path.lexists(os.path.join(_runtime_dir(ctl), ".dotnet"))


@pytest.mark.requires("posix-shell", reason="the fake pwsh runs /bin/sh")
def test_panes_of_a_program_named_pwsh_get_owner_only_dotnet_directories(launch, tmp_path):
    ctl = launch(pane_shell=_fake_pwsh(tmp_path / "shells"))
    sids = [*session_ids(ctl.tree()), _new(ctl), _new(ctl)]
    for sid in sids:
        ctl.wait_mounted(sid, "left")
        marker = _marker()
        _runs_a_typed_line(ctl, sid, f"printf '%s%s\\n' {marker[:4]} {marker[4:]}\n", marker)
    _assert_owner_only_directories(_runtime_dir(ctl))


@pytest.mark.requires("posix-shell", reason="the launch's own pane runs /bin/sh")
def test_powershell_panes_opened_at_once_each_read_typed_lines(launch):
    pwsh = shutil.which("pwsh")
    if pwsh is None:
        pytest.skip("no pwsh on PATH")
    ctl = launch()
    runtime = _runtime_dir(ctl)
    assert not os.path.lexists(os.path.join(runtime, ".dotnet"))
    # the launch's own pane runs /bin/sh, so these start together on a runtime directory with no .dotnet yet
    command = shlex.quote(pwsh)
    sids = [assert_ok(ctl.request("session.new", command=command))["id"] for _ in range(POWERSHELL_PANES)]
    for sid in sids:
        ctl.wait_mounted(sid, "left", timeout=SHELL_START)
        marker = _marker()
        line = f"Write-Output ('{marker[:4]}' + '{marker[4:]}')\n"
        _runs_a_typed_line(ctl, sid, line, marker, prompt=r"(?m)^PS [^\n]*>\s*\Z")
    text = "\n".join(assert_ok(ctl.request("session.text", sid, all=True))["text"] for sid in sids)
    assert not re.search(r"ENOENT|Oops, something went wrong", text), text
    _assert_owner_only_directories(runtime)
