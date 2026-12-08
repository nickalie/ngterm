"""The agent status hooks of upstream v0.45.0, installed by the build: a Rust-only extension (capability `agent-chat`).

The installer bounds each Claude Code and Codex status hook with a 5 s timeout, and a rerun over an older install
adds it in place; a timeout the user set and the user's own hooks stay. A Stop of Claude Code with a running
background shell keeps the pane's session active, unless the shell that starts Claude Code exports
`NGTERM_CLAUDE_IGNORE_SHELLS=1`; a running subagent keeps it active either way. A `claude -p` that agy or copilot
starts in a pane leaves the pane's status alone.

The hooks are the installed ones: the staged `ngterm-headless --install-agent-hooks` installs them into a home of the
test's own. Each runs in a real pane, by the command line its `settings.json` entry holds, the payload on standard
input, so its ancestor walk meets the instance's own processes at the pane's boundary. The agents are stand-ins:
`claude`, `agy` and `copilot` are bash under those names (the walk reads each ancestor's argv[0])."""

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


class Install:
    """The build's agent hooks in a home under the test's directory."""

    def __init__(self, cli, home: Path) -> None:
        self.cli = cli
        self.home = home
        (home / ".claude").mkdir(parents=True)
        (home / ".codex").mkdir()
        self.codex.write_text(USER_MODEL, encoding="utf-8")
        self.run()

    @property
    def settings(self) -> Path:
        return self.home / ".claude" / "settings.json"

    @property
    def codex(self) -> Path:
        return self.home / ".codex" / "config.toml"

    def run(self) -> None:
        ctl = Path(self.cli.ctl_path)
        installer = ctl.with_name("ngterm-headless" + ctl.suffix)
        assert installer.is_file(), f"the stage holds no {installer.name} beside {ctl.name}"
        env = dict(self.cli.instance.env, HOME=str(self.home), XDG_CONFIG_HOME=str(self.home / ".config"))
        env.pop("CODEX_HOME", None)
        process = CliProcess([str(installer), "--install-agent-hooks"], env, self.cli.instance.home, None, False,
                             self.cli.program)
        try:
            done = process.finish(timeout=HOOK_TIMEOUT)
        finally:
            process.close()
        assert done.returncode == 0 and "Agent Status Hooks Installed" in done.stdout, done

    def claude_hooks(self) -> dict:
        return json.loads(self.settings.read_text(encoding="utf-8"))["hooks"]

    def codex_hooks(self) -> dict:
        return tomllib.loads(self.codex.read_text(encoding="utf-8"))["hooks"]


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
        assert hook.get("timeout") != STATUS_TIMEOUT, (event, hook)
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
    for name in ("claude", "agy", "copilot"):
        (names / name).symlink_to(bash)
    (names / "stop").write_text(STOP, encoding="utf-8")
    (names / "under").write_text(UNDER, encoding="utf-8")
    (names / "Stop.cmd").write_text(_status_hook(install.claude_hooks(), "Stop", CLAUDE_SCRIPT)["command"],
                                    encoding="utf-8")
    for label, tasks in BACKGROUND.items():
        payload = {"session_id": str(uuid.uuid4()), "hook_event_name": "Stop", "stop_hook_active": False,
                   "cwd": str(tmp_path)}
        if tasks:
            payload["background_tasks"] = tasks
        (names / f"{label}.json").write_text(json.dumps(payload), encoding="utf-8")
    return names


def _run_in_a_pane(ctl, names: Path, chain: str, payload: str, seed: str, exports: str = "") -> dict:
    """Runs `chain` in a new pane's shell, its Stop hook given `payload`, over the status `seed`; the session's node."""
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
        wait_until(done.exists, timeout=HOOK_TIMEOUT)
        return find_session(ctl.tree(), sid)
    finally:
        assert_ok(ctl.request("session.close", sid))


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
