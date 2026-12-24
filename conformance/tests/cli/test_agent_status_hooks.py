"""The agent status hooks of upstream v0.45.0, installed by the build: a Rust-only extension (capability `agent-chat`).

The installer bounds each Claude Code and Codex status hook with a 5 s timeout, and a rerun over an older install
adds it in place; a timeout the user set and the user's own hooks stay. A Stop of Claude Code with a running
background shell keeps the pane's session active, unless the shell that starts Claude Code exports
`NGTERM_CLAUDE_IGNORE_SHELLS=1`; a running subagent keeps it active either way. A `claude -p` that agy or copilot
starts in a pane leaves the pane's status alone. A cancelled turn's Interrupt hook makes the pane idle (v0.46.0); the
install adds it only beside a `claude` of 2.1.101 or later, and its report says when it did not.

Where `~/.copilot` (or the directory `COPILOT_HOME` names) exists, the install writes Copilot's
`hooks/ngterm-status.json`, moves the cookbook recipe's file under ngterm's names aside as `.bak` and leaves one with
agterm's paths alone; a hooks file of the user's or invalid JSON stays with a warning, and a file at the root is a
failed write. Copilot's prompt or tool makes the pane active, its permission prompt blocked, the end of its turn
completed and its exit idle; a subagent's tool changes only an idle row and its stop completes nothing. A copilot that
Claude Code or Codex starts posts nothing.

Where `~/.gemini/config` is a directory, the install merges its "ngterm-status" hook into agy's `hooks.json`, keeps
the other named hooks and the old file as `hooks.json.bak`, and leaves a foreign "ngterm-status" block or invalid JSON
untouched with a warning. agy's model call makes the pane active, its question or permission prompt blocked and the end
of its turn completed; a Stop while background work runs keeps it active unless `NGTERM_AGY_IGNORE_BACKGROUND=1`. The
activity of an agy subagent changes only an idle row (v0.46.0). An agy
that Claude Code or Codex starts posts nothing.

The hooks are the installed ones: the staged `ngterm-headless --install-agent-hooks` installs them into a home of the
test's own. Each runs in a real pane, by the command line its `settings.json`, `hooks.json` or `ngterm-status.json`
entry holds, the payload on standard input, so its ancestor walk meets the instance's own processes at the pane's
boundary. The agents are stand-ins: `claude`, `codex`, `agy` and `copilot` are bash under those names (the walk reads
each ancestor's argv[0])."""

import json
import re
import shutil
import tomllib
import uuid
from pathlib import Path

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import CliProcess
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("agent-chat", reason="a Rust-only extension: the build's installer and its status hooks"),
    pytest.mark.requires("posix-shell", reason="the pane's shell runs the stand-in agents' chain"),
    pytest.mark.requires(
        "posix-command-line",
        reason="the hooks run as POSIX lines, and their ancestor walk reads `ps -o ppid=,command=`, missing on Windows",
    ),
]

HOOK_TIMEOUT = 60.0
STATUS_TIMEOUT = 5
CLAUDE_STATUS_EVENTS = ("UserPromptSubmit", "PostToolUse", "Stop", "PermissionRequest", "Notification", "SessionEnd")
CODEX_STATUS_EVENTS = ("SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "Stop")
CLAUDE_SCRIPT = "ngterm-claude-status."
INTERRUPT_SKIPPED = (
    "Claude Code hooks merged into ~/.claude/settings.json; the interrupt hook was not added, since it needs Claude Code "
    "2.1.101 or later on your PATH. Run this again after upgrading Claude Code or putting it on PATH."
)
CODEX_SCRIPT = "ngterm-codex-status"
USER_MODEL = 'model = "user-model"\n'
USER_HOOK = {"type": "command", "command": "echo user-hook"}
# The script the stand-in Claude Code runs: its Stop hook, by the command of the `settings.json` entry.
STOP = """sh -c "$(cat "$NAMES/Stop.cmd")" <"$NAMES/$PAYLOAD.json" >/dev/null 2>&1
: >"$DONE"
"""
# An agent runs the rest of its line as its child; the trailing `:` keeps bash from replacing itself with it.
UNDER = '"$NAMES/$1" "${@:2}"\n:\n'
BACKGROUND = {
    "none": [],
    "shell": [{"type": "shell", "status": "running"}],
    "subagent": [{"type": "subagent", "status": "running"}],
    "done-shell": [{"type": "shell", "status": "completed"}],
}


AGY_SCRIPT = "ngterm-agy-status.sh"
AGY_HOOK = "ngterm-status"
AGY_USER_HOOKS = {"user-hook": {"Stop": [{"type": "command", "command": "echo mine"}]}}
AGY_MERGED = "agy hooks merged into ~/.gemini/config/hooks.json. Restart agy to load them."
AGY_CURRENT = "agy hooks are already present in ~/.gemini/config/hooks.json."
AGY_ABSENT = "No ~/.gemini/config found, so agy hooks were skipped. Start agy once, then run this again."
AGY_FOREIGN = '~/.gemini/config/hooks.json has its own "ngterm-status" hook, so ngterm left it untouched.'
AGY_INVALID = (
    "Your ~/.gemini/config/hooks.json isn't valid JSON, so ngterm left it untouched. Fix it and run this again."
)
AGY_WRITE_FAILED = (
    "agy hooks couldn't be written to ~/.gemini/config/hooks.json (check its permissions, or its link's target), so "
    "they were skipped."
)
WARNING_TITLE = "Agent Status Hooks Installed — with a warning"
# agy runs a hook with its payload on standard input and reads one JSON object from its standard output.
AGY_HOOK_RUN = """: >"$DONE.ready"
[ -z "${GATED:-}" ] || while [ ! -e "$DONE.go" ]; do sleep 0.05; done
sh -c "$(cat "$NAMES/agy-$ACTION.cmd")" <"$NAMES/$PAYLOAD.json" >"$DONE.reply" 2>/dev/null
: >"$DONE"
"""
AGY_STOP = {"hookEventName": "Stop", "lastUserInput": "done", "terminationReason": "NO_TOOL_CALL"}
AGY_PAYLOADS = {
    "agy-invocation": {"hookEventName": "PreInvocation"},
    "agy-ask-question": {"hookEventName": "PreToolUse", "toolCall": {"name": "ask_question"}},
    "agy-ask-permission": {"hookEventName": "PreToolUse", "toolCall": {"name": "ask_permission"}},
    "agy-idle": {**AGY_STOP, "fullyIdle": True},
    "agy-busy": {**AGY_STOP, "fullyIdle": False},
    "agy-subagent-invocation": {"hookEventName": "PreInvocation", "lastUserInput": ""},
    "agy-subagent-busy": {**AGY_STOP, "lastUserInput": "", "fullyIdle": False},
}

COPILOT_SCRIPT = "ngterm-copilot-status.sh"
COPILOT_FILE = "hooks/ngterm-status.json"
COPILOT_COOKBOOK = "hooks/copilot-status-hooks.json"
COPILOT_INSTALLED = "Copilot CLI hooks installed to {root}/hooks/ngterm-status.json. Restart Copilot to load them."
COPILOT_CURRENT = "Copilot CLI hooks are already present in {root}/hooks/ngterm-status.json."
COPILOT_ABSENT = "No ~/.copilot found, so Copilot CLI hooks were skipped. Start Copilot once, then run this again."
COPILOT_HOME_ABSENT = (
    "No {root} found (your COPILOT_HOME), so Copilot CLI hooks were skipped. Create it or fix COPILOT_HOME, then run "
    "this again."
)
COPILOT_REPLACED = (
    "Copilot CLI hooks are set up in {root}/hooks/ngterm-status.json, and the cookbook recipe's "
    "{root}/hooks/copilot-status-hooks.json was moved to a .bak file beside it. Restart Copilot to load them."
)
COPILOT_KEPT = (
    "Copilot CLI hooks are set up in {root}/hooks/ngterm-status.json, but {root}/hooks/copilot-status-hooks.json was "
    "left in place because it differs from the published recipe, is read-only or could not be read or moved; remove "
    "ngterm's hooks from it, then restart Copilot."
)
COPILOT_USER_OWNED = "{root}/hooks/ngterm-status.json holds hooks ngterm did not write, so ngterm left it untouched."
COPILOT_INVALID = (
    "Your {root}/hooks/ngterm-status.json isn't valid JSON, so ngterm left it untouched. Fix or remove it and run this "
    "again."
)
COPILOT_WRITE_FAILED = (
    "Copilot CLI hooks couldn't be written to {root}/hooks/ (check the permissions of that directory and its "
    "ngterm-status.json, or its link's target), so they were skipped."
)
COPILOT_EVENTS = {
    "userPromptSubmitted": "work",
    "postToolUse": "work",
    "postToolUseFailure": "work",
    "notification": "ask",
    "agentStop": "stop",
    "sessionEnd": "end",
}
# Copilot runs a handler's `bash` line with the payload on standard input and parses its standard output as JSON. The
# line waits for the test's seed: the keystroke that typed it clears a seeded completed or blocked badge.
COPILOT_HOOK_RUN = """: >"$DONE.ready"
while [ ! -e "$DONE.go" ]; do sleep 0.05; done
bash -c "$(cat "$NAMES/copilot-$ACTION.cmd")" <"$NAMES/$PAYLOAD.json" >"$DONE.reply" 2>/dev/null
: >"$DONE"
"""
COPILOT_PAYLOADS = {
    "copilot-prompt": {"timestamp": 1, "cwd": "/", "prompt": "hello"},
    "copilot-tool": {"timestamp": 1, "cwd": "/", "toolName": "bash", "toolArgs": "{}"},
    "copilot-subagent-tool": {"timestamp": 1, "cwd": "/", "toolName": "bash", "agentId": "sub-1"},
    "copilot-permission": {"timestamp": 1, "cwd": "/", "notificationType": "permission_prompt"},
    "copilot-stop": {"timestamp": 1, "cwd": "/", "stopReason": "end_turn"},
    "copilot-subagent-stop": {"timestamp": 1, "cwd": "/", "agentId": "sub-1"},
    "copilot-exit": {"timestamp": 1, "cwd": "/", "reason": "user_exit"},
    "copilot-prompt-run-end": {"timestamp": 1, "cwd": "/", "reason": "complete"},
}


def _cookbook_recipe(directory: str, script: str) -> dict:
    """The cookbook's `copilot-status-hooks.json` as published, under the names of `directory` and `script`."""

    def handler(arguments: str) -> list[dict]:
        return [{"type": "command", "bash": f"$HOME/.config/{directory}/agent-status/{script} {arguments}",
                 "timeoutSec": 5}]

    return {
        "version": 1,
        "hooks": {
            "userPromptSubmitted": handler("active --blink"),
            "postToolUse": handler("active --blink"),
            "agentStop": handler("completed --auto-reset"),
            "notification": [{"matcher": "permission_prompt", **handler("blocked")[0]}],
        },
    }


NGTERM_COOKBOOK = _cookbook_recipe("ngterm", "ngterm-agent-status.sh")
AGTERM_COOKBOOK = _cookbook_recipe("agterm", "agterm-agent-status.sh")


class Install:
    """The build's agent hooks in a home under the test's directory; `prepare` sets the home up before the install."""

    def __init__(self, cli, home: Path, prepare=None, copilot_home: str | None = None, shell: Path | None = None) -> None:
        self.cli = cli
        self.home = home
        self.copilot_home = copilot_home
        self.shell = shell
        (home / ".claude").mkdir(parents=True)
        (home / ".codex").mkdir()
        self.codex.write_text(USER_MODEL, encoding="utf-8")
        if prepare:
            prepare(home)
        self.report = self.run()

    @property
    def settings(self) -> Path:
        return self.home / ".claude" / "settings.json"

    @property
    def codex(self) -> Path:
        return self.home / ".codex" / "config.toml"

    def run(self) -> str:
        ctl = Path(self.cli.ctl_path)
        installer = ctl.with_name("ngterm-headless" + ctl.suffix)
        assert installer.is_file(), f"the stage holds no {installer.name} beside {ctl.name}"
        env = dict(self.cli.instance.env, HOME=str(self.home), XDG_CONFIG_HOME=str(self.home / ".config"))
        env.pop("CODEX_HOME", None)
        env.pop("COPILOT_HOME", None)
        if self.copilot_home is not None:
            env["COPILOT_HOME"] = self.copilot_home
        if self.shell is not None:
            env["SHELL"] = str(self.shell)
        process = CliProcess([str(installer), "--install-agent-hooks"], env, self.cli.instance.home, None, False,
                             self.cli.program)
        try:
            done = process.finish(timeout=HOOK_TIMEOUT)
        finally:
            process.close()
        assert done.returncode == 0 and "Agent Status Hooks Installed" in done.stdout, done
        return done.stdout

    def claude_hooks(self) -> dict:
        return json.loads(self.settings.read_text(encoding="utf-8"))["hooks"]

    def codex_hooks(self) -> dict:
        return tomllib.loads(self.codex.read_text(encoding="utf-8"))["hooks"]

    @property
    def agy(self) -> Path:
        return self.home / ".gemini" / "config" / "hooks.json"

    @property
    def agy_adapter(self) -> Path:
        return self.home / ".config" / "ngterm" / "agent-status" / AGY_SCRIPT

    @property
    def copilot_adapter(self) -> Path:
        return self.home / ".config" / "ngterm" / "agent-status" / COPILOT_SCRIPT


def _commands(hooks: dict, event: str) -> list[dict]:
    return [hook for group in hooks.get(event, []) for hook in group["hooks"]]


def _status_hook(hooks: dict, event: str, script: str) -> dict:
    found = [hook for hook in _commands(hooks, event) if script in hook["command"]]
    assert len(found) == 1, (event, found)
    return found[0]


@pytest.fixture
def install(cli, tmp_path):
    return Install(cli, tmp_path / "home")


def test_the_install_bounds_each_status_hook_and_only_those(install):
    claude = install.claude_hooks()
    for event in CLAUDE_STATUS_EVENTS:
        assert _status_hook(claude, event, CLAUDE_SCRIPT).get("timeout") == STATUS_TIMEOUT, event
    others = [
        (event, hook) for event in claude for hook in _commands(claude, event) if CLAUDE_SCRIPT not in hook["command"]
    ]
    assert others, "the install wrote no restore or mail hook"
    for event, hook in others:
        # Claude Code holds the prompt until its hooks end
        assert (hook.get("timeout") == STATUS_TIMEOUT) == (event == "UserPromptSubmit"), (event, hook)
    codex = install.codex_hooks()
    assert set(codex) >= set(CODEX_STATUS_EVENTS), codex
    for event in CODEX_STATUS_EVENTS:
        assert _status_hook(codex, event, CODEX_SCRIPT).get("timeout") == STATUS_TIMEOUT, event
    assert install.codex.read_text(encoding="utf-8").startswith(USER_MODEL)


def test_a_rerun_bounds_an_older_install_and_keeps_the_users_timeout_and_hooks(install):
    settings = json.loads(install.settings.read_text(encoding="utf-8"))
    for event in CLAUDE_STATUS_EVENTS:
        del _status_hook(settings["hooks"], event, CLAUDE_SCRIPT)["timeout"]
    _status_hook(settings["hooks"], "Stop", CLAUDE_SCRIPT)["timeout"] = 30
    settings["hooks"]["Stop"].append({"hooks": [dict(USER_HOOK)]})
    install.settings.write_text(json.dumps(settings, indent=2), encoding="utf-8")
    older = re.sub(r"(?m)^timeout = 5\n", "", install.codex.read_text(encoding="utf-8"))
    install.codex.write_text(older, encoding="utf-8")
    older_hooks = [hook for event in CODEX_STATUS_EVENTS for hook in _commands(install.codex_hooks(), event)]
    assert older_hooks and all("timeout" not in hook for hook in older_hooks)

    install.run()

    claude = install.claude_hooks()
    for event in CLAUDE_STATUS_EVENTS:
        expected = 30 if event == "Stop" else STATUS_TIMEOUT
        assert _status_hook(claude, event, CLAUDE_SCRIPT).get("timeout") == expected, event
    assert [hook for hook in _commands(claude, "Stop") if hook["command"] == USER_HOOK["command"]] == [USER_HOOK]
    codex = install.codex_hooks()
    for event in CODEX_STATUS_EVENTS:
        assert _status_hook(codex, event, CODEX_SCRIPT).get("timeout") == STATUS_TIMEOUT, event
    assert install.codex.read_text(encoding="utf-8").startswith(USER_MODEL)


def test_the_install_copies_the_owner_walk_and_the_agy_and_copilot_adapters(install):
    package = install.home / ".config" / "ngterm" / "agent-status"
    for name in ("agent-owner.sh", "ngterm-agy-status.sh", "ngterm-copilot-status.sh"):
        assert (package / name).is_file(), name


@pytest.fixture
def names(install, tmp_path):
    """The stand-ins' directory: the agents, the scripts they run, the Stop hook's command and its payloads."""
    names = tmp_path / "names"
    names.mkdir()
    bash = shutil.which("bash")
    assert bash, "no bash on PATH"
    for name in ("claude", "agy", "copilot", "codex"):
        (names / name).symlink_to(bash)
    (names / "stop").write_text(STOP, encoding="utf-8")
    (names / "under").write_text(UNDER, encoding="utf-8")
    (names / "agy-hook").write_text(AGY_HOOK_RUN, encoding="utf-8")
    for label, payload in AGY_PAYLOADS.items():
        (names / f"{label}.json").write_text(json.dumps(payload), encoding="utf-8")
    (names / "Stop.cmd").write_text(_status_hook(install.claude_hooks(), "Stop", CLAUDE_SCRIPT)["command"],
                                    encoding="utf-8")
    for label, tasks in BACKGROUND.items():
        payload = {"session_id": str(uuid.uuid4()), "hook_event_name": "Stop", "stop_hook_active": False,
                   "cwd": str(tmp_path)}
        if tasks:
            payload["background_tasks"] = tasks
        (names / f"{label}.json").write_text(json.dumps(payload), encoding="utf-8")
    return names


def _run_in_a_pane(
    ctl, names: Path, chain: str, payload: str, seed: str, exports: str = "", replies=None, gated: bool = False
) -> dict:
    """Runs `chain` in a new pane's shell, its hook given `payload`, over the status `seed`; the session's node.

    An agy or Copilot hook's reply on standard output goes into `replies`. A `gated` chain waits for the seed, which
    comes after the keystrokes that typed it."""
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.status", sid, status=seed))
        done = names / f"done-{uuid.uuid4().hex}"
        agent, *words = chain.split()
        line = (
            f"cd '{names}' && {exports} NAMES='{names}' PAYLOAD={payload} DONE='{done}' "
            f"env -u CLAUDE_JOB_DIR '{names / agent}' {' '.join(words)}\n"
        )
        assert_ok(ctl.request("session.type", sid, text=line))
        if gated:
            wait_until(Path(f"{done}.ready").exists, timeout=HOOK_TIMEOUT)
            assert_ok(ctl.request("session.status", sid, status=seed))
            Path(f"{done}.go").touch()
        wait_until(done.exists, timeout=HOOK_TIMEOUT)
        if replies is not None:
            replies.append(Path(f"{done}.reply").read_text(encoding="utf-8"))
        return find_session(ctl.tree(), sid)
    finally:
        assert_ok(ctl.request("session.close", sid))


def _shell_with_claude(directory: Path, version: str) -> Path:
    """A login shell that finds a `claude` of `version` first on its PATH."""
    directory.mkdir()
    claude = directory / "claude"
    claude.write_text(f"#!/bin/sh\necho '{version} (Claude Code)'\n", encoding="utf-8")
    shell = directory / "login-shell"
    shell.write_text(f'#!/bin/sh\nPATH=\'{directory}\':$PATH\nexport PATH\nexec /bin/sh -c "$2"\n', encoding="utf-8")
    for script in (claude, shell):
        script.chmod(0o755)
    return shell


@pytest.mark.since("0.46.0")
def test_the_interrupt_hook_waits_for_a_claude_that_takes_it(cli, tmp_path):
    install = Install(cli, tmp_path / "home", shell=_shell_with_claude(tmp_path / "old", "2.1.100"))
    assert INTERRUPT_SKIPPED in install.report and WARNING_TITLE not in install.report, install.report
    assert "Interrupt" not in install.claude_hooks()

    install.shell = _shell_with_claude(tmp_path / "new", "2.1.101")
    report = install.run()

    assert "interrupt hook" not in report, report
    hook = _status_hook(install.claude_hooks(), "Interrupt", CLAUDE_SCRIPT)
    assert hook["command"].endswith(" idle") and hook["timeout"] == STATUS_TIMEOUT, hook


@pytest.mark.since("0.46.0")
def test_a_claude_interrupt_makes_the_pane_idle(cli, ctl, names, tmp_path):
    install = Install(cli, tmp_path / "interrupt-home", shell=_shell_with_claude(tmp_path / "bin", "2.1.335"))
    command = _status_hook(install.claude_hooks(), "Interrupt", CLAUDE_SCRIPT)["command"]
    (names / "Stop.cmd").write_text(command, encoding="utf-8")
    payload = {"session_id": str(uuid.uuid4()), "hook_event_name": "Interrupt", "cwd": str(tmp_path)}
    (names / "interrupt.json").write_text(json.dumps(payload), encoding="utf-8")
    node = _run_in_a_pane(ctl, names, "claude stop", "interrupt", "active")
    assert node.get("status") in (None, "idle"), node


@pytest.mark.parametrize(
    ("payload", "exports", "status", "blink"),
    [
        pytest.param("none", "", "completed", False, id="no-background-task-completes"),
        pytest.param("shell", "", "active", True, id="a-running-shell-keeps-it-active"),
        pytest.param("done-shell", "", "completed", False, id="a-finished-shell-completes"),
        pytest.param("shell", "NGTERM_CLAUDE_IGNORE_SHELLS=1", "completed", False, id="an-ignored-shell-completes"),
        pytest.param("subagent", "NGTERM_CLAUDE_IGNORE_SHELLS=1", "active", True,
                     id="a-running-subagent-keeps-it-active-with-shells-ignored"),
    ],
)
def test_a_claude_stop_with_background_tasks(ctl, names, payload, exports, status, blink):
    node = _run_in_a_pane(ctl, names, "claude stop", payload, "blocked", exports)
    assert node.get("status") == status, node
    assert bool(node.get("statusBlink")) == blink, node


@pytest.mark.parametrize(
    ("chain", "status"),
    [
        pytest.param("claude stop", "completed", id="the-panes-own-claude-reports"),
        pytest.param("agy under claude stop", "active", id="a-claude-agy-started-is-silent"),
        pytest.param("copilot under claude stop", "active", id="a-claude-copilot-started-is-silent"),
    ],
)
def test_a_claude_another_agent_started_leaves_the_panes_status_alone(ctl, names, chain, status):
    node = _run_in_a_pane(ctl, names, chain, "none", "active")
    assert node.get("status") == status, (chain, node)


def _agy_block(adapter: Path) -> dict:
    def handler(action: str) -> dict:
        return {"type": "command", "command": f"'{adapter}' {action}", "timeout": STATUS_TIMEOUT}

    return {
        "PreInvocation": [handler("invocation")],
        "PreToolUse": [{"matcher": "ask_question|ask_permission", "hooks": [handler("ask")]}],
        "Stop": [handler("stop")],
    }


def _with_agy(text: str | None):
    def prepare(home: Path) -> None:
        config = home / ".gemini" / "config"
        config.mkdir(parents=True)
        if text is not None:
            (config / "hooks.json").write_text(text, encoding="utf-8")

    return prepare


@pytest.fixture
def agy_install(cli, tmp_path):
    # a home of its own: the stand-ins' `names` fixture installs into "home" for Claude Code's Stop hook
    return Install(cli, tmp_path / "agy-home", _with_agy(json.dumps(AGY_USER_HOOKS)))


def test_the_agy_install_merges_its_named_hook_and_keeps_the_others_and_a_backup(agy_install):
    original = json.dumps(AGY_USER_HOOKS)
    assert AGY_MERGED in agy_install.report and WARNING_TITLE not in agy_install.report, agy_install.report
    hooks = json.loads(agy_install.agy.read_text(encoding="utf-8"))
    assert hooks == {**AGY_USER_HOOKS, AGY_HOOK: _agy_block(agy_install.agy_adapter)}, hooks
    assert agy_install.agy_adapter.is_file()
    assert agy_install.agy.with_name("hooks.json.bak").read_text(encoding="utf-8") == original

    merged = agy_install.agy.read_text(encoding="utf-8")
    rerun = agy_install.run()

    assert AGY_CURRENT in rerun and AGY_MERGED not in rerun, rerun
    assert agy_install.agy.read_text(encoding="utf-8") == merged
    assert agy_install.agy.with_name("hooks.json.bak").read_text(encoding="utf-8") == original


def test_an_empty_agy_config_gets_the_hooks_file_with_no_backup(cli, tmp_path):
    install = Install(cli, tmp_path / "home", _with_agy(None))
    assert AGY_MERGED in install.report, install.report
    assert json.loads(install.agy.read_text(encoding="utf-8")) == {AGY_HOOK: _agy_block(install.agy_adapter)}
    assert not install.agy.with_name("hooks.json.bak").exists()


def test_without_an_agy_config_directory_the_agy_hooks_are_skipped(cli, tmp_path):
    install = Install(cli, tmp_path / "home")
    assert AGY_ABSENT in install.report and WARNING_TITLE not in install.report, install.report
    assert not (install.home / ".gemini").exists()


def test_an_agy_config_that_is_a_file_warns_that_the_write_failed(cli, tmp_path):
    def prepare(home: Path) -> None:
        (home / ".gemini").mkdir()
        (home / ".gemini" / "config").write_text("not a directory\n", encoding="utf-8")

    install = Install(cli, tmp_path / "home", prepare)
    assert AGY_WRITE_FAILED in install.report and WARNING_TITLE in install.report, install.report
    assert (install.home / ".gemini" / "config").read_text(encoding="utf-8") == "not a directory\n"


@pytest.mark.parametrize(
    ("text", "line"),
    [
        pytest.param('{"ngterm-status": {"Stop": [{"type": "command", "command": "/usr/local/bin/my-status stop"}]}}',
                     AGY_FOREIGN, id="its-own-command"),
        pytest.param('{"ngterm-status": {"enabled": false, "Stop": [{"command": "ADAPTER stop"}]}}', AGY_FOREIGN,
                     id="disabled"),
        pytest.param('{"ngterm-status": {"Stop": [{"command": "ADAPTER stop; notify-send done"}]}}', AGY_FOREIGN,
                     id="chained"),
        pytest.param('{"ngterm-status": {', AGY_INVALID, id="invalid-json"),
    ],
)
def test_the_agy_install_leaves_a_users_hooks_file_untouched_with_a_warning(cli, tmp_path, text, line):
    home = tmp_path / "home"
    adapter = home / ".config" / "ngterm" / "agent-status" / AGY_SCRIPT
    text = text.replace("ADAPTER", f"'{adapter}'")
    install = Install(cli, home, _with_agy(text))
    assert WARNING_TITLE in install.report and line in install.report, install.report
    assert install.agy.read_text(encoding="utf-8") == text
    assert not install.agy.with_name("hooks.json.bak").exists()


@pytest.fixture
def agy_names(agy_install, names):
    block = json.loads(agy_install.agy.read_text(encoding="utf-8"))[AGY_HOOK]
    commands = {
        "invocation": block["PreInvocation"][0]["command"],
        "ask": block["PreToolUse"][0]["hooks"][0]["command"],
        "stop": block["Stop"][0]["command"],
    }
    for action, command in commands.items():
        (names / f"agy-{action}.cmd").write_text(command, encoding="utf-8")
    return names


@pytest.mark.parametrize(
    ("action", "payload", "exports", "seed", "status", "blink", "reply"),
    [
        pytest.param("invocation", "agy-invocation", "", "blocked", "active", True, {}, id="a-model-call-is-active"),
        pytest.param("ask", "agy-ask-question", "", "active", "blocked", False, {"decision": "allow"},
                     id="a-question-is-blocked"),
        pytest.param("ask", "agy-ask-permission", "", "active", "blocked", False, {"decision": "allow"},
                     id="a-permission-prompt-is-blocked"),
        pytest.param("stop", "agy-idle", "", "active", "completed", False, {"decision": "stop"},
                     id="the-end-of-a-turn-completes"),
        pytest.param("stop", "agy-busy", "", "blocked", "active", True, {"decision": "stop"},
                     id="a-stop-with-background-work-stays-active"),
        pytest.param("stop", "agy-busy", "NGTERM_AGY_IGNORE_BACKGROUND=1", "blocked", "completed", False,
                     {"decision": "stop"}, id="ignored-background-work-completes"),
    ],
)
def test_an_agy_hook_posts_the_panes_status(ctl, agy_names, action, payload, exports, seed, status, blink, reply):
    replies = []
    node = _run_in_a_pane(ctl, agy_names, "agy agy-hook", payload, seed, f"ACTION={action} {exports}", replies)
    assert node.get("status") == status, node
    assert bool(node.get("statusBlink")) == blink, node
    assert json.loads(replies[0]) == reply, replies


@pytest.mark.since("0.46.0")
@pytest.mark.parametrize(
    ("action", "payload"),
    [
        pytest.param("invocation", "agy-subagent-invocation", id="model-call"),
        pytest.param("stop", "agy-subagent-busy", id="stop-with-background-work"),
    ],
)
@pytest.mark.parametrize(("seed", "status"), [("blocked", "blocked"), ("completed", "completed"), ("idle", "active")])
def test_an_agy_subagents_activity_changes_only_an_idle_row(ctl, agy_names, action, payload, seed, status):
    node = _run_in_a_pane(ctl, agy_names, "agy agy-hook", payload, seed, f"ACTION={action} GATED=1", gated=True)
    assert node.get("status") == status, node


@pytest.mark.parametrize("spawner", ["claude", "codex"])
@pytest.mark.parametrize(
    ("action", "payload"),
    [
        pytest.param("invocation", "agy-invocation", id="model-call"),
        pytest.param("ask", "agy-ask-question", id="question"),
        pytest.param("stop", "agy-idle", id="end-of-turn"),
    ],
)
def test_an_agy_another_agent_started_posts_nothing(ctl, agy_names, spawner, action, payload):
    replies = []
    node = _run_in_a_pane(ctl, agy_names, f"{spawner} under agy agy-hook", payload, "idle", f"ACTION={action}", replies)
    assert node.get("status") in (None, "idle"), node
    assert replies[0].strip(), "agy got no reply"


def _copilot_file(adapter: Path) -> dict:
    def handler(action: str, matcher: str | None = None) -> list[dict]:
        entry = {"type": "command", "bash": f"'{adapter}' {action}", "timeoutSec": STATUS_TIMEOUT}
        if matcher:
            entry["matcher"] = matcher
        return [entry]

    hooks = {event: handler(action) for event, action in COPILOT_EVENTS.items()}
    hooks["notification"] = handler("ask", "permission_prompt")
    return {"version": 1, "hooks": hooks}


def _with_copilot(cookbook: dict | None = None, hooks: str | None = None):
    def prepare(home: Path) -> None:
        directory = home / ".copilot"
        directory.mkdir(parents=True)
        if cookbook is not None or hooks is not None:
            (directory / "hooks").mkdir()
        if cookbook is not None:
            (directory / COPILOT_COOKBOOK).write_text(json.dumps(cookbook, indent=2), encoding="utf-8")
        if hooks is not None:
            (directory / COPILOT_FILE).write_text(hooks, encoding="utf-8")

    return prepare


@pytest.fixture
def copilot_install(cli, tmp_path):
    # a home of its own: the stand-ins' `names` fixture installs into "home" for Claude Code's Stop hook
    return Install(cli, tmp_path / "copilot-home", _with_copilot())


def test_the_copilot_install_writes_its_hooks_file_and_a_rerun_keeps_it(copilot_install):
    root = copilot_install.home / ".copilot"
    assert COPILOT_INSTALLED.format(root="~/.copilot") in copilot_install.report, copilot_install.report
    assert WARNING_TITLE not in copilot_install.report, copilot_install.report
    written = (root / COPILOT_FILE).read_text(encoding="utf-8")
    assert json.loads(written) == _copilot_file(copilot_install.copilot_adapter), written
    assert copilot_install.copilot_adapter.is_file()
    assert sorted(path.name for path in (root / "hooks").iterdir()) == ["ngterm-status.json"]

    rerun = copilot_install.run()

    assert COPILOT_CURRENT.format(root="~/.copilot") in rerun, rerun
    assert COPILOT_INSTALLED.format(root="~/.copilot") not in rerun, rerun
    assert (root / COPILOT_FILE).read_text(encoding="utf-8") == written


def test_without_a_copilot_directory_the_copilot_hooks_are_skipped(install):
    assert COPILOT_ABSENT in install.report and WARNING_TITLE not in install.report, install.report
    assert not (install.home / ".copilot").exists()


def test_copilot_home_selects_the_root_and_the_alert_names_it(cli, tmp_path):
    home = tmp_path / "home"
    custom = tmp_path / "copilot root"

    def prepare(home: Path) -> None:
        _with_copilot()(home)
        custom.mkdir()

    install = Install(cli, home, prepare, copilot_home=str(custom))
    assert COPILOT_INSTALLED.format(root=custom) in install.report, install.report
    assert json.loads((custom / COPILOT_FILE).read_text(encoding="utf-8")) == _copilot_file(install.copilot_adapter)
    assert list((home / ".copilot").iterdir()) == []


def test_a_missing_copilot_home_skips_with_no_fallback_to_the_default_root(cli, tmp_path):
    home = tmp_path / "home"
    custom = tmp_path / "no such root"
    install = Install(cli, home, _with_copilot(), copilot_home=str(custom))
    assert COPILOT_HOME_ABSENT.format(root=custom) in install.report, install.report
    assert WARNING_TITLE not in install.report, install.report
    assert not custom.exists()
    assert list((home / ".copilot").iterdir()) == []


def test_the_cookbook_recipe_under_ngterms_names_moves_to_a_backup(cli, tmp_path):
    install = Install(cli, tmp_path / "home", _with_copilot(cookbook=NGTERM_COOKBOOK))
    root = install.home / ".copilot"
    assert COPILOT_REPLACED.format(root="~/.copilot") in install.report, install.report
    assert WARNING_TITLE not in install.report, install.report
    assert not (root / COPILOT_COOKBOOK).exists()
    backup = root / f"{COPILOT_COOKBOOK}.bak"
    assert json.loads(backup.read_text(encoding="utf-8")) == NGTERM_COOKBOOK
    assert json.loads((root / COPILOT_FILE).read_text(encoding="utf-8")) == _copilot_file(install.copilot_adapter)


def test_a_changed_cookbook_recipe_stays_with_a_warning(cli, tmp_path):
    changed = json.loads(json.dumps(NGTERM_COOKBOOK))
    changed["hooks"]["agentStop"][0]["timeoutSec"] = 10
    install = Install(cli, tmp_path / "home", _with_copilot(cookbook=changed))
    root = install.home / ".copilot"
    assert COPILOT_KEPT.format(root="~/.copilot") in install.report, install.report
    assert WARNING_TITLE in install.report, install.report
    assert json.loads((root / COPILOT_COOKBOOK).read_text(encoding="utf-8")) == changed
    assert not (root / f"{COPILOT_COOKBOOK}.bak").exists()
    assert json.loads((root / COPILOT_FILE).read_text(encoding="utf-8")) == _copilot_file(install.copilot_adapter)


def test_the_cookbook_recipe_with_agterm_paths_is_left_alone(cli, tmp_path):
    install = Install(cli, tmp_path / "home", _with_copilot(cookbook=AGTERM_COOKBOOK))
    root = install.home / ".copilot"
    assert COPILOT_INSTALLED.format(root="~/.copilot") in install.report, install.report
    assert WARNING_TITLE not in install.report, install.report
    assert json.loads((root / COPILOT_COOKBOOK).read_text(encoding="utf-8")) == AGTERM_COOKBOOK
    assert not (root / f"{COPILOT_COOKBOOK}.bak").exists()


@pytest.mark.parametrize("selected", [False, True], ids=["default-root", "copilot-home"])
def test_a_copilot_root_that_is_a_file_warns_that_the_write_failed(cli, tmp_path, selected):
    home = tmp_path / "home"
    root = tmp_path / "copilot-file" if selected else home / ".copilot"

    def prepare(home: Path) -> None:
        root.write_text("not a directory\n", encoding="utf-8")

    install = Install(cli, home, prepare, copilot_home=str(root) if selected else None)
    shown = root if selected else "~/.copilot"
    assert COPILOT_WRITE_FAILED.format(root=shown) in install.report, install.report
    assert WARNING_TITLE in install.report, install.report
    assert root.read_text(encoding="utf-8") == "not a directory\n"


@pytest.mark.parametrize(
    ("text", "line"),
    [
        pytest.param('{"version": 1, "hooks": {"agentStop": [{"type": "command", "bash": "notify-send done"}]}}',
                     COPILOT_USER_OWNED, id="a-user-hook"),
        pytest.param('{"version": 1, "hooks": {"agentStop": [{"type": "command", "bash": "ADAPTER stop", '
                     '"env": {"A": "1"}}]}}', COPILOT_USER_OWNED, id="a-shape-ngterm-does-not-write"),
        pytest.param('{"version": 1, "hooks": {', COPILOT_INVALID, id="invalid-json"),
    ],
)
def test_the_copilot_install_leaves_a_users_hooks_file_untouched_with_a_warning(cli, tmp_path, text, line):
    home = tmp_path / "home"
    adapter = home / ".config" / "ngterm" / "agent-status" / COPILOT_SCRIPT
    text = text.replace("ADAPTER", f"'{adapter}'")
    install = Install(cli, home, _with_copilot(hooks=text))
    assert WARNING_TITLE in install.report, install.report
    assert line.format(root="~/.copilot") in install.report, install.report
    assert (home / ".copilot" / COPILOT_FILE).read_text(encoding="utf-8") == text


def test_an_older_copilot_hooks_file_of_ngterms_is_rewritten(cli, tmp_path):
    home = tmp_path / "home"
    adapter = home / ".config" / "ngterm" / "agent-status" / COPILOT_SCRIPT
    older = json.dumps({"version": 1, "hooks": {"agentStop": [{"type": "command", "bash": f"'{adapter}' stop"}]}})
    install = Install(cli, home, _with_copilot(hooks=older))
    assert COPILOT_INSTALLED.format(root="~/.copilot") in install.report, install.report
    assert WARNING_TITLE not in install.report, install.report
    assert json.loads((home / ".copilot" / COPILOT_FILE).read_text(encoding="utf-8")) == _copilot_file(adapter)


@pytest.fixture
def copilot_names(copilot_install, names):
    hooks = json.loads((copilot_install.home / ".copilot" / COPILOT_FILE).read_text(encoding="utf-8"))["hooks"]
    for event in COPILOT_EVENTS:
        (names / f"copilot-{event}.cmd").write_text(hooks[event][0]["bash"], encoding="utf-8")
    (names / "copilot-hook").write_text(COPILOT_HOOK_RUN, encoding="utf-8")
    for label, payload in COPILOT_PAYLOADS.items():
        (names / f"{label}.json").write_text(json.dumps(payload), encoding="utf-8")
    return names


@pytest.mark.parametrize(
    ("event", "payload", "seed", "status", "blink"),
    [
        pytest.param("userPromptSubmitted", "copilot-prompt", "idle", "active", True, id="a-prompt-is-active"),
        pytest.param("postToolUse", "copilot-tool", "blocked", "active", True, id="a-tool-is-active"),
        pytest.param("postToolUseFailure", "copilot-tool", "completed", "active", True, id="a-failed-tool-is-active"),
        pytest.param("notification", "copilot-permission", "active", "blocked", False,
                     id="a-permission-prompt-is-blocked"),
        pytest.param("agentStop", "copilot-stop", "active", "completed", False, id="the-end-of-a-turn-completes"),
        pytest.param("sessionEnd", "copilot-exit", "completed", None, False, id="an-exit-is-idle"),
        pytest.param("sessionEnd", "copilot-prompt-run-end", "completed", "completed", False,
                     id="a-prompt-run-keeps-its-completed-status"),
        pytest.param("postToolUse", "copilot-subagent-tool", "blocked", "blocked", False,
                     id="a-subagents-tool-keeps-a-permission-prompt"),
        pytest.param("postToolUse", "copilot-subagent-tool", "idle", "active", True,
                     id="a-subagents-tool-makes-an-idle-row-active"),
        pytest.param("agentStop", "copilot-subagent-stop", "active", "active", False,
                     id="a-subagents-stop-does-not-complete-the-turn"),
    ],
)
def test_a_copilot_hook_posts_the_panes_status(ctl, copilot_names, event, payload, seed, status, blink):
    replies = []
    node = _run_in_a_pane(ctl, copilot_names, "copilot copilot-hook", payload, seed, f"ACTION={event}", replies,
                          gated=True)
    assert node.get("status") in ((None, "idle") if status is None else (status,)), node
    assert bool(node.get("statusBlink")) == blink, node
    assert replies[0] == "", replies


@pytest.mark.parametrize("spawner", ["claude", "codex"])
@pytest.mark.parametrize(
    ("event", "payload"),
    [
        pytest.param("userPromptSubmitted", "copilot-prompt", id="prompt"),
        pytest.param("notification", "copilot-permission", id="permission"),
        pytest.param("agentStop", "copilot-stop", id="end-of-turn"),
    ],
)
def test_a_copilot_another_agent_started_posts_nothing(ctl, copilot_names, spawner, event, payload):
    node = _run_in_a_pane(ctl, copilot_names, f"{spawner} under copilot copilot-hook", payload, "idle",
                          f"ACTION={event}", gated=True)
    assert node.get("status") in (None, "idle"), node
