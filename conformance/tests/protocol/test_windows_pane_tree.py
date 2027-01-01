"""Windows: a pane's end ends the programs its shell started, also a hidden one on a console of its own, and nothing
else (capability `windows-shells`).

Each Windows pane child joins a kill-on-close job of its own before it runs (`ngterm-pty`'s `windows` module). A
program that the shell starts outside the pane's console (`Start-Process -WindowStyle Hidden`, `start ""`) does not
end with the console: only the job ends it. The close of one session must not end another session's programs, nor a
program that was not started in a pane (issue 19: the first pane's job once took the shells of the later ones).

The `pwsh-store` case is PowerShell from the Microsoft Store (a packaged app, issue 19). Windows starts the programs of
a packaged shell outside every job, so only the pass that takes them back into the pane's job ends its hidden ping.
That case alone fails when the pass is gone. The other cases are not packaged: their pings stay in the job. CI has no
Store PowerShell, so that case skips there, and its id is not in the Windows ratchet."""

import sys

import pytest
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.wait import wait_until

WINDOWS = sys.platform == "win32"
if WINDOWS:
    from agterm_conformance import winproc
    from agterm_conformance.windows_pings import SHELL_START, addresses, pings, wait_prompt, windows_shell

WINDOWS_SHELLS = pytest.mark.requires(
    "windows-shells", reason="Rust-only, Windows: a pane's tree is a job that its PowerShell or cmd.exe shell is in"
)
# How long the end of a pane's tree may take: the job's end, after the pass that takes back what escaped it.
TREE_END = 15.0


def _lines(shell, hidden, console):
    """What a user types to start a ping to `hidden` outside the pane's console, then one to `console` on it."""
    if shell == "cmd":
        return [f'start "" /min ping -n 600 {hidden}\n', f"ping -n 600 {console}\n"]
    return [
        f"Start-Process -WindowStyle Hidden ping -ArgumentList '-n','600','{hidden}'\n",
        f"ping -n 600 {console}\n",
    ]


def _start_pings(ctl, sid, shell, hidden, console):
    wait_prompt(ctl, sid, shell)
    first, second = _lines(shell, hidden, console)
    assert_ok(ctl.request("session.type", sid, text=first))
    wait_until(lambda: hidden in pings(), timeout=SHELL_START)
    assert_ok(ctl.request("session.type", sid, text=second))
    wait_until(lambda: console in pings(), timeout=SHELL_START)


@WINDOWS_SHELLS
@pytest.mark.covers("session.close")
@pytest.mark.parametrize("shell", ["powershell", "pwsh", "pwsh-store", "cmd"])
def test_a_session_close_ends_its_hidden_programs_and_leaves_the_others(launch, shell):
    path = windows_shell(shell)
    if path is None:
        pytest.skip(f"no {shell} on this machine")
    ctl = launch(pane_shell=path)
    (first,) = session_ids(ctl.tree())
    ctl.wait_mounted(first, "left")
    second = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(second, "left")
    hidden_a, console_a, hidden_b, console_b, outside = addresses(5)
    # a program that no pane started, as one from the Start menu
    with winproc.outside_program(["ping", "-n", "600", outside]) as elsewhere:
        _start_pings(ctl, first, shell, hidden_a, console_a)
        _start_pings(ctl, second, shell, hidden_b, console_b)
        others = {address: pings()[address] for address in (hidden_b, console_b)}

        assert_ok(ctl.request("session.close", first))

        def first_tree_ended():
            running = pings()
            assert hidden_a not in running and console_a not in running, sorted(running)
            return True

        wait_until(first_tree_ended, timeout=TREE_END)
        # the other session, its programs and the program outside ngterm run on
        assert session_ids(ctl.tree()) == [second]
        for address, process in others.items():
            assert winproc.alive(process), f"the ping to {address} of the other session ended with the first one"
        assert winproc.alive(elsewhere), "a ping that no pane started ended with the first session"

        assert_ok(ctl.request("session.close", second))

        def second_tree_ended():
            running = pings()
            assert hidden_b not in running and console_b not in running, sorted(running)
            return True

        wait_until(second_tree_ended, timeout=TREE_END)
        assert winproc.alive(elsewhere), "a ping that no pane started ended with the last session"
