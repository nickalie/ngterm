"""`ngtermctl session paste --stdin` into an interactive shell (upstream #1091), as a script that hands a pane a block of
lines does it: the shell turned bracketed paste on, so the lines land at its prompt as one edit, none runs on its
newline, and the clipboard is not used. The lines run when the user presses Enter."""

import re
import shutil
import sys
import time

import pytest
from agterm_conformance.command_line import root_reads_no_ghostty_terminfo
from agterm_conformance.match import assert_ok
from agterm_conformance.plugin import Cli
from agterm_conformance.ported_ahead import ported_ahead

pytestmark = pytest.mark.requires("posix-command-line", reason="the panes run POSIX shells the host installs")

SHELL_START = 60.0
# How long a shell that ran a pasted line on its newline would take to write its file.
SETTLE = 1.0
PROMPT = "PASTE-PROMPT> "
# Each shell's prompt: a shell turns bracketed paste on only when it reads a line, so the paste waits for the prompt.
# Without a startup file, an interactive zsh starts its new-user menu instead of a prompt.
PROMPT_FILES = {
    ".bashrc": f"PS1='{PROMPT}'\n",
    ".zshrc": f"PS1='{PROMPT}'\n",
    ".config/fish/functions/fish_prompt.fish": f"function fish_prompt\n    printf '%s' '{PROMPT}'\nend\n",
}


def _shell(name):
    """The shell's path, skipped when this host has none or its line editor has no bracketed paste."""
    path = shutil.which(name, path="/usr/bin:/bin")
    if path is None:
        pytest.skip(f"no {name} on this machine")
    if name == "bash" and sys.platform == "darwin":
        pytest.skip("macOS's bash 3.2 keeps bracketed paste off (bash 5.1 turns it on)")
    if name == "bash" and root_reads_no_ghostty_terminfo():
        pytest.skip("as root, ncurses ignores TERMINFO and this host has no xterm-ghostty entry: bash cannot paste")
    return path


@pytest.mark.since("0.45.0")
@pytest.mark.covers("cli:session paste", "session.paste.text")
@pytest.mark.parametrize("shell", ["bash", "zsh", "fish"])
def test_a_multi_line_paste_lands_at_the_shell_prompt_and_runs_only_on_enter(launch, adapter, shell):
    ctl = launch(pane_shell=_shell(shell))
    for name, text in PROMPT_FILES.items():
        (ctl.instance.home / name).parent.mkdir(parents=True, exist_ok=True)
        (ctl.instance.home / name).write_text(text)
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    # the quotes split the marker in the typed line, so only the shell's output matches it; bash and zsh also get the
    # prompt here, since on macOS the pane's `login` sets HOME to the account's own and they read no file above
    prompt = "" if shell == "fish" else f"PS1='{PROMPT}'; "
    assert_ok(ctl.request("session.type", sid, text=f"{prompt}echo SHELL''READY\n"))
    ctl.wait_text(sid, rf"(?m)^SHELLREADY\s*\n{re.escape(PROMPT.strip())}", timeout=SHELL_START)
    ran = ctl.instance.root / f"pasted-line-ran-{shell}"
    pasted = f"echo first > {ran}\necho SECOND''LINE"
    result = Cli(adapter.ctl_path, ctl.instance, adapter.ctl_name)(
        "session", "paste", "--stdin", "--target", sid, input=pasted
    )
    assert (result.returncode, result.stdout, result.stderr) == (0, "ok\n", ""), result.argv
    ctl.wait_text(sid, re.escape("echo SECOND''LINE"))
    time.sleep(SETTLE)
    assert not ran.exists()
    assert not re.search(r"(?m)^SECONDLINE", assert_ok(ctl.request("session.text", sid))["text"])
    assert_ok(ctl.request("session.type", sid, text="\n"))
    ctl.wait_text(sid, r"(?m)^SECONDLINE")
    assert ran.read_text().strip() == "first"
    assert_ok(ctl.request("session.close", sid))


# -- ported ahead of the level: `session paste --stdin` below 0.45.0 (ported_ahead)

test_a_multi_line_paste_lands_at_the_shell_prompt_and_runs_only_on_enter_below_the_level = ported_ahead(
    test_a_multi_line_paste_lands_at_the_shell_prompt_and_runs_only_on_enter
)
