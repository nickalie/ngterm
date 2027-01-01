"""QA probe only: each case holds what a user must get. A red case is a fault of the product."""

import functools

import pytest
from agterm_conformance.match import assert_ok, find_session, program_argv
from agterm_conformance.wait import wait_until
from agterm_conformance.windows_pings import SHELL_START, addresses, running, wait_prompt


def _say(ctl, sid, text):
    print("PROBE", text, {k: v for k, v in find_session(ctl.tree(), sid).items() if k.startswith("foreground")})


@pytest.mark.parametrize("line", ["nohup ping -t {} >/dev/null 2>&1 &", "sleep 6543 &"], ids=["nohup", "sleep"])
def test_git_bash_background(launch, line):
    ctl = launch(settings={"restoreMode": "rerun"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"\$\s*\Z", timeout=SHELL_START)
    (behind,) = addresses(1)
    assert_ok(ctl.request("session.type", sid, text=line.format(behind) + "\n"))
    ctl.wait_text(sid, r"(?m)^\[1\] \d+")
    assert_ok(ctl.request("session.type", sid, text="sleep 3; printf 'DO%s\\n' NE\n"))
    ctl.wait_text(sid, r"(?m)^DONE$")
    _say(ctl, sid, f"{line}: at the prompt")
    try:
        wait_until(lambda: find_session(ctl.tree(), sid).get("foregroundShell"), timeout=5)
    except Exception as error:
        print("PROBE not the shell", str(error)[:80])
    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(sid, "left")
    ctl.wait_text(sid, r"\S", timeout=SHELL_START)
    wait_until(lambda: find_session(ctl.tree(), sid).get("foregroundShell") or find_session(ctl.tree(), sid).get("foreground"))
    try:
        wait_until(lambda: find_session(ctl.tree(), sid).get("foreground"), timeout=10)
    except Exception:
        pass
    _say(ctl, sid, f"{line}: after the relaunch")
    print("PROBE text", assert_ok(ctl.request("session.text", sid, all=True))["text"][-400:])
    assert not find_session(ctl.tree(), sid).get("foreground")


@pytest.mark.parametrize("how", ["import", "relaunch"])
def test_live_background_without_reports(launch, tmp_path, how):
    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    wait_prompt(ctl, sid, "pwsh")
    (behind,) = addresses(1)
    start = f"Start-Process -NoNewWindow ping -ArgumentList '-t','{behind}' -RedirectStandardOutput '{tmp_path}\\a.txt'"
    if how == "import":
        assert_ok(ctl.request("session.type", sid, text="Import-Module PSReadLine -Force; 'IM' + 'PORTED'\n"))
        ctl.wait_text(sid, r"(?m)^IMPORTED$", timeout=SHELL_START)
        wait_prompt(ctl, sid, "pwsh")
    assert_ok(ctl.request("session.type", sid, text=start + "\n"))
    wait_until(lambda: running([behind]), timeout=SHELL_START)
    assert_ok(ctl.request("session.type", sid, text="'DO' + 'NE'\n"))
    ctl.wait_text(sid, r"(?m)^DONE$", timeout=SHELL_START)
    if how == "relaunch":
        ctl = launch.relaunch(ctl)
        ctl.wait_mounted(sid, "left")
        ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)
    _say(ctl, sid, f"{how}: at the prompt")
    wait_until(lambda: find_session(ctl.tree(), sid).get("foregroundShell"), timeout=5)
