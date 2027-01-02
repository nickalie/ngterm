"""Claude Code and Codex come back in their conversations after a reboot, in Live mode, and one that the user ended
stays ended, in Live and rerun mode. A reboot ends the session
server and every program with the app, so the next launch makes new live sessions, which run the `session.restore` pins
that the real hook scripts keep. The agents are stand-ins that run those scripts as the real ones do."""

import json
import os
import shlex
import shutil
import signal
import sys
import time
from contextlib import contextmanager, suppress
from pathlib import Path

import pytest
from agterm_conformance import clock, llvm_profiles
from agterm_conformance.command_line import read_written
from agterm_conformance.impls import base
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.nodejs import node_program
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import headless_program, launch_headless, relaunch_headless
from agterm_conformance.wait import WaitTimeout, wait_until

pytestmark = [
    pytest.mark.since("0.40.0"),
    pytest.mark.requires("posix-command-line", reason="the stand-ins are shell scripts, and the stop uses signals"),
    pytest.mark.requires("live-any-shell", reason="upstream reads no restore pin in Live mode, and has no Codex pin"),
    pytest.mark.usefixtures("stand_ins_end"),
]

# as the shell integration runs `codex`
COMMANDS = {"claude": "claude", "codex": "codex --no-daemon", "pi": "pi"}
SCRIPTS = ("claude", "codex", "pi.mjs", "typed", "remote")
HOOKS = Path(__file__).resolve().parents[3] / "resources" / "agent-status"
# Past `abnormal-command-exit-runtime` (250 ms): a pane whose shell fails before that stays open with a message.
OUTLIVE_ABNORMAL_EXIT = 0.3

# `exec -a python3 bash .../codex` reads in a process table as the script-hosted Codex that the hook looks for
LAUNCHER = """#!/usr/bin/env bash
exec -a python3 bash {agent} "$@"
"""

# Resumes only a conversation it knows, ends at `/exit`, and reports the end that a signal causes as the real ones do.
# A real Codex runs its SessionStart hook only in a turn, so one here runs none before its first prompt.
AGENT = """
name={name} dir={dir}
export NGTERMCTL={ctl} CLAUDE_CODE_ENTRYPOINT=cli TMPDIR=$dir/tmp
printf '%s\\n' "$name $*" >>"$dir/started"
# in one write: agents that start together share the file
words=$(printf '<%s>' "$name" "$@")
printf '%s\\n' "$words" >>"$dir/words"
hook() {{
  local payload="{{\\"session_id\\":\\"$id\\",\\"transcript_path\\":\\"$dir/$id.jsonl\\",\\"hook_event_name\\":\\"$1\\"$3}}"
  case "$name-$2" in
    claude-*) printf '%s' "$payload" | bash {hooks}/ngterm-agent-restore.sh claude "$2" ;;
    codex-start) printf '%s' "$payload" | bash {hooks}/ngterm-codex-status.sh session-start ;;
    codex-prompt) printf '%s' "$payload" | bash {hooks}/ngterm-codex-status.sh user-prompt-submit ;;
    codex-end) printf '%s' "$payload" | bash {hooks}/ngterm-codex-status.sh session-end ;;
  esac
}}
id= started= mode=
while [ $# -gt 0 ]; do
  case "$1" in --resume | resume) id=$2 ;; esac
  shift
done
if [ -n "$id" ]; then
  [ -e "$dir/$id" ] || exit 1
else
  id=$(uuidgen | tr A-Z a-z)
  : >"$dir/$id"
fi
trap 'hook SessionEnd end ",\\"reason\\":\\"other\\""; exit 143' TERM HUP
start() {{
  [ -n "$started" ] || hook SessionStart start ',"source":"startup"'
  started=1
}}
[ "$name" = codex ] || start
echo "$name $id $$ $NGTERM_SESSION_ID $NGTERM_PANE" >>"$dir/running"
while :; do
  line=
  read -r -t 1 line || {{
    # the bash 3.2 of macOS gives 1 for a timeout too
    [ $? -gt 128 ] || {{ [ "${{BASH_VERSINFO[0]}}" -lt 4 ] && [ -t 0 ]; }} || exit 1
    continue
  }}
  case "$line" in
    '') continue ;;
    /exit) ;;
    /clear)
      hook SessionEnd end ',"reason":"clear"'
      id=$(uuidgen | tr A-Z a-z)
      : >"$dir/$id"
      if [ "$name" = codex ]; then started=; else hook SessionStart start ',"source":"clear"'; fi
      continue
      ;;
    '/mode '*)
      mode=",\\"permission_mode\\":\\"${{line#* }}\\""
      continue
      ;;
    *)
      start
      hook UserPromptSubmit prompt "$mode"
      continue
      ;;
  esac
  case $name in claude) reason=prompt_input_exit ;; *) reason=other ;; esac
  hook SessionEnd end ",\\"reason\\":\\"$reason\\""
  exit 0
done
"""

# A program that is no agent: no hook reports its end, and no pin starts it again.
TYPED = """#!/usr/bin/env bash
echo "typed ${{1:--}} $$ $NGTERM_SESSION_ID $NGTERM_PANE" >>{running}
while read -r line; do
  [ "$line" != quit ] || exit 0
done
"""

# As ssh to a host whose shell has an integration: the pane gets the marks of the shell on the terminal behind it.
REMOTE = """
import os, pty, sys
shell, integration = sys.argv[1], os.environ["GHOSTTY_RESOURCES_DIR"] + "/shell-integration"
with open({running!r}, "a") as running:
    print("remote -", os.getpid(), os.environ["NGTERM_SESSION_ID"], os.environ["NGTERM_PANE"], file=running)
if shell == "bash":
    os.environ.update(ENV=integration + "/bash/ghostty.bash", GHOSTTY_BASH_INJECT="1")
    shell = "bash --posix"
else:
    os.environ["ZDOTDIR"] = integration + "/zsh"
pty.spawn(["sh", "-c", "stty rows 24 cols 80; exec " + shell])
"""

# The handlers of the real extension run as Pi runs them. Pi writes a session file at the first message, and starts an
# empty session at the path of one that is not there.
PI = """
import { appendFileSync, existsSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { basename } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
const { DIR: dir, EXTENSION: extension, NGTERM_SESSION_ID: pane, NGTERM_PANE: role } = process.env;
const args = process.argv.slice(2);
const named = args.indexOf('--session');
const file = named < 0 ? `${dir}/${randomUUID()}.jsonl` : args[named + 1];
const id = basename(file, '.jsonl');
const handlers = [];
const { default: load } = await import(pathToFileURL(extension).href);
load({
  on(event, handler) { handlers.push([event, handler]); },
  exec: () => Promise.resolve({ stdout: '', stderr: '', code: 0, killed: false }),
  sendUserMessage() {},
});
const ctx = {
  mode: 'tui', cwd: process.cwd(), isIdle: () => true, ui: { getEditorText: () => '' },
  sessionManager: { getSessionId: () => id, getSessionFile: () => file, getBranch: () => [] },
};
const emit = async (type, event) => {
  for (const [name, handler] of handlers) if (name === type) await handler({ type, ...event }, ctx);
};
const end = async code => {
  await emit('session_shutdown', { reason: 'quit' });
  process.exit(code);
};
appendFileSync(`${dir}/started`, `pi ${args.join(' ')}\\n`);
await emit('session_start', { reason: 'startup' });
// the extension does not wait for its hooks, and a test reads the pin that they leave
do await new Promise(resolve => setTimeout(resolve, 20));
while (process.getActiveResourcesInfo().includes('ProcessWrap'));
process.on('SIGTERM', () => end(143));
process.on('SIGHUP', () => end(143));
appendFileSync(`${dir}/running`, `pi ${id} ${process.pid} ${pane} ${role}\\n`);
const input = createInterface({ input: process.stdin, terminal: false });
input.on('close', () => process.exit(1));
input.on('line', async line => {
  if (line === '/exit') return end(0);
  if (!line) return;
  if (!existsSync(file)) appendFileSync(file, '{}\\n');
  await emit('agent_start');
  await emit('agent_settled');
});
"""


def _lines(path):
    return path.read_text().splitlines() if path.exists() else []


class Machine:
    """One ngterm, on the desktop or headless, with the stand-in agents on its PATH, and its reboot."""

    def __init__(self, adapter, launch, directory, headless, mode="live", autosave_seconds=None, pane_shell=None):
        self.adapter, self.launch, self.directory, self.mode = adapter, launch, directory, mode
        self.program = headless_program(adapter) if headless else None
        if headless and self.program is None:
            pytest.skip("the stage has no ngterm-headless")
        (directory / "tmp").mkdir()
        binaries = directory / "bin"
        for name in ("claude", "codex"):
            agent = directory / "agents" / name
            agent.parent.mkdir(exist_ok=True)
            values = {"name": name, "dir": directory, "ctl": adapter.ctl_path, "hooks": HOOKS}
            agent.write_text(AGENT.format(**{key: shlex.quote(str(value)) for key, value in values.items()}))
            binaries.mkdir(exist_ok=True)
            (binaries / name).write_text(LAUNCHER.format(agent=shlex.quote(str(agent))))
            (binaries / name).chmod(0o755)
        options = {"path_prefix": [binaries], "autosave_seconds": autosave_seconds}
        if headless:
            self.ctl = Ctl(launch_headless(adapter, self.program, **options))
        else:
            self.ctl = launch(settings={"restoreMode": mode}, pane_shell=pane_shell, **options)

    def install_pi(self):
        """Puts the stand-in of Pi on the PATH, with the package of the hooks where its extension looks for it."""
        node = node_program()
        if node is None:
            pytest.skip("the extension of Pi runs in Node.js")
        package = self.ctl.instance.home / ".config" / "ngterm" / "agent-status"
        package.parent.mkdir(parents=True, exist_ok=True)
        package.symlink_to(HOOKS)
        script = self.directory / "agents" / "pi.mjs"
        script.write_text(PI)
        values = {"DIR": self.directory, "EXTENSION": HOOKS / "pi" / "ngterm-status.ts", "NGTERMCTL": self.adapter.ctl_path}
        exports = " ".join(f"{name}={shlex.quote(str(value))}" for name, value in values.items())
        program = self.directory / "bin" / "pi"
        program.write_text(
            f"#!/usr/bin/env bash\nexport {exports}\n"
            f'exec {shlex.quote(node)} --experimental-strip-types {shlex.quote(str(script))} "$@"\n'
        )
        program.chmod(0o755)

    def rows(self):
        return set(session_ids(self.ctl.tree()))

    def saved(self):
        """The sessions of the window files, by id."""
        return {
            session["id"].upper(): session
            for file in (self.ctl.instance.state_dir / "windows").glob("*.json")
            for workspace in json.loads(read_written(file))["workspaces"]
            for session in workspace["sessions"]
        }

    def show(self, sid):
        if self.program is None:
            assert_ok(self.ctl.request("session.select", sid))
            self.ctl.wait_mounted(sid, "left")

    def pin(self, sid, pane="left"):
        return find_session(self.ctl.tree(), sid).get("restoreCommand" if pane == "left" else "splitRestoreCommand")

    def agent(self, name, options=""):
        """A session with the agent `name` typed in its shell, once the agent runs: the session and the conversation."""
        sid = assert_ok(self.ctl.request("session.new", cwd=str(self.directory)))["id"]
        self.show(sid)
        return sid, self.start(sid, name, options=options)

    def command_agent(self, name, command=None):
        """`agent`, with the agent, or a `command` that starts it, as the command of the session."""
        count = len(_lines(self.directory / "running"))
        command = command or COMMANDS[name]
        sid = assert_ok(self.ctl.request("session.new", cwd=str(self.directory), command=command))["id"]
        self.show(sid)
        return sid, self.ready(sid, name, count)

    def start(self, sid, name, pane="left", options=""):
        """The conversation of the agent `name`, typed in the shell of the pane with `options`."""

        def enter(text):
            assert_ok(self.ctl.request("session.type", sid, text=text, pane=pane))

        count = len(_lines(self.directory / "running"))
        enter(f"printf '%s%s\\n' READY -{count}\n")
        self.ctl.wait_text(sid, rf"(?m)^READY-{count}$", pane=pane)
        enter(f"{COMMANDS[name]}{options}\n")
        return self.ready(sid, name, count, pane)

    def ready(self, sid, name, count, pane="left"):
        """The conversation of the start after the first `count`, once the pane is pinned."""
        wait_until(lambda: len(_lines(self.directory / "running")) > count, timeout=30)
        if name == "codex":
            assert self.pin(sid, pane) is None
            assert_ok(self.ctl.request("session.type", sid, text="hello\n", pane=pane))
        wait_until(lambda: self.pin(sid, pane), timeout=10)
        return _lines(self.directory / "running")[-1].split()[1]

    def quit_agent(self, sid):
        """The user ends the agent of the pane, whose shell comes back."""
        self.show(sid)
        assert_ok(self.ctl.request("session.type", sid, text="/exit\n"))
        wait_until(lambda: self.pin(sid) is None, timeout=15)
        self.at_shell(sid)

    def at_shell(self, sid, pane="left"):
        """Types a line until the shell of the pane prints it: one typed before a new shell is there is lost."""
        word = f"{time.monotonic_ns()}"

        def printed():
            if not self.ctl.request("session.type", sid, text=f"printf '%s%s\\n' SH {word}\n", pane=pane).ok:
                return False
            try:
                return self.ctl.wait_text(sid, rf"(?m)^SH{word}$", timeout=1, pane=pane)
            except AssertionError:
                return False

        wait_until(printed, timeout=15)

    def typed(self, shell=None):
        """A session with a program typed in its shell, once the program runs. It ends at the line `quit`. The line
        `shell` puts another shell in the place of the first one before that."""
        sid = assert_ok(self.ctl.request("session.new", cwd=str(self.directory)))["id"]
        self.show(sid)
        self.at_shell(sid)
        if shell:
            assert_ok(self.ctl.request("session.type", sid, text=f"{shell}\n"))
            self.at_shell(sid)
        self.type_program(sid)
        return sid

    def shell(self):
        """A session with its shell at the prompt, and the pid of that shell."""
        sid = assert_ok(self.ctl.request("session.new", cwd=str(self.directory)))["id"]
        self.show(sid)
        self.at_shell(sid)
        return sid, self.shell_pid(sid)

    def shell_pid(self, sid, pane="left"):
        """The pid of the shell of the pane, after the limit within which its failure keeps the pane open."""
        seen = time.monotonic()
        file = self.directory / f"shell-{sid}-{pane}"
        # fish, which can be the login shell, has no `$$`
        line = f"sh -c 'echo $PPID' >{shlex.quote(str(file))}\n"
        assert_ok(self.ctl.request("session.type", sid, text=line, pane=pane))
        wait_until(lambda: _lines(file), timeout=10)
        self.at_shell(sid, pane)
        time.sleep(max(0, seen + OUTLIVE_ABNORMAL_EXIT - time.monotonic()))
        return int(_lines(file)[0])

    def split_shell(self, sid):
        """The pid of the shell in a new right pane of the session."""
        self.show(sid)
        assert_ok(self.ctl.request("session.split", sid, mode="on", axis="horizontal"))
        if self.program is None:
            self.ctl.wait_mounted(sid, "right")
        self.at_shell(sid, "right")
        return self.shell_pid(sid, "right")

    def type_program(self, sid, pane="left", rest=""):
        """Types the program of `typed` and the `rest` of its line in the shell of the pane, and waits until it runs."""
        running = self.directory / "running"
        script = self.directory / "agents" / "typed"
        if not script.exists():
            script.write_text(TYPED.format(running=shlex.quote(str(running))))
            script.chmod(0o755)
        count = len(_lines(running))
        line = f"{shlex.quote(str(script))}{rest}\n"
        assert_ok(self.ctl.request("session.type", sid, text=line, pane=pane))
        wait_until(lambda: len(_lines(running)) > count, timeout=15)

    def type_remote(self, sid, shell):
        """Types the program of `REMOTE` in the shell of the session, and waits for the prompt of the `shell` in it."""
        running, script = self.directory / "running", self.directory / "agents" / "remote"
        script.write_text(REMOTE.format(running=str(running)))
        count = len(_lines(running))
        line = shlex.join([sys.executable, str(script), shell])
        assert_ok(self.ctl.request("session.type", sid, text=f"{line}\n"))
        wait_until(lambda: len(_lines(running)) > count, timeout=15)
        self.at_shell(sid)

    def saves_typed(self, *sids):
        """Waits until an autosave wrote the typed programs of the sessions."""
        wait_until(lambda: all(self.saved().get(sid.upper(), {}).get("foregroundCommand") for sid in sids), timeout=20)

    def runs_typed(self, sid):
        return any("typed" in Path(word).name for word in find_session(self.ctl.tree(), sid).get("foreground") or [])

    def running(self, skip):
        """The session, pane, agent and conversation of each start after the first `skip`."""
        rows = [line.split() for line in _lines(self.directory / "running")[skip:]]
        return sorted((sid, pane, name, conversation) for name, conversation, _, sid, pane in rows)

    def servers(self):
        return base.session_servers(str(self.ctl.instance.live_dir), self.ctl.vocabulary)

    def reboot(self, sig, lost=(), server_ended=False, server_last=False):
        """Ends the agents, the session server and the app with `sig`, removes the `lost` conversations, then starts the
        app on the same state. With `server_ended` the test ended the session server. With `server_last` it runs until the
        app is gone, so the panes answer the quit capture. The count of the agents that ran before the start."""
        instance = self.ctl.instance
        servers = [] if server_ended else self.servers()
        assert servers or server_ended or self.mode != "live", "no session server runs"
        agents = self.pids()
        self.end([*agents, *([] if server_last else servers), instance.process.pid], sig)
        clock.wait_process(instance.process, 20)
        if server_last:
            self.end(servers, sig)
        llvm_profiles.record_lost(instance.process.pid, instance.process.args[0], "a test ended the machine")
        self.adapter.reap_leftovers(instance)
        # the clear of the Codex hook runs 2s longer, and the shell of a killed agent can start its next command
        wait_until(self.nothing_runs, timeout=20)
        before = len(self.pids())
        # a reboot empties a TMPDIR in memory
        for left in (self.directory / "tmp").iterdir():
            left.unlink()
        for conversation in lost:
            (self.directory / conversation).unlink()
        for log in ("started", "words"):
            (self.directory / log).write_text("")
        if self.program is None:
            self.ctl = self.launch.relaunch(self.ctl)
        else:
            self.ctl = Ctl(relaunch_headless(self.adapter, instance, self.program))
        return before

    def nothing_runs(self):
        """No session server and no process of a pane runs, as after the end of the machine."""
        instance = self.ctl.instance
        # where macOS hides the environment of a process, its command line has a file or a conversation of the test
        names = {f"{instance.variable('SOCKET')}={instance.socket}"}
        names.update(line.split()[1] for line in _lines(self.directory / "running"))
        names.discard("-")
        files = f"{self.directory}/"
        # twice: a process has no words for a moment while it starts a program
        for _ in range(2):
            left = [words for *_, words in base.processes() if any(w in names or w.startswith(files) for w in words)]
            assert not left and not self.servers(), [" ".join(words)[:200] for words in left]
        return True

    def pids(self):
        return [int(line.split()[2]) for line in _lines(self.directory / "running")]

    @staticmethod
    def end(pids, sig):
        for pid in pids:
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                pass

    def started(self):
        return sorted(_lines(self.directory / "started"))

    def close(self):
        if self.program is not None:
            self.adapter.reap_leftovers(self.ctl.instance)
            self.adapter.stop(self.ctl.instance)


@pytest.fixture
def stand_ins_end(tmp_path):
    """Ends the stand-ins that a test left. The marks of the module set it up before the app, so it runs after the app and
    its shells are gone, which could start one more."""
    yield
    scripts = {str(tmp_path / "agents" / name) for name in SCRIPTS}

    def ended():
        left = [pid for pid, _, _, words in base.processes() if scripts.intersection(words)]
        Machine.end(left, signal.SIGKILL)
        return not left

    wait_until(ended, timeout=10)


@pytest.fixture(params=["desktop", "headless"])
def machine(request, adapter, launch, tmp_path):
    machine = Machine(adapter, launch, tmp_path, request.param == "headless")
    try:
        yield machine
    finally:
        machine.close()


@pytest.mark.covers("session.restore", "field:tree.session.restoreCommand")
# By name: the `signal` of Windows has no SIGKILL, and the module is collected there too.
@pytest.mark.parametrize("sig", ["SIGTERM", "SIGKILL"], ids=["shutdown", "power-loss"])
def test_agents_come_back_in_their_conversations_after_a_reboot(machine, sig):
    """An agent that the user ended before the reboot stays ended. A resumed one ends at its shell."""
    claude, claude_id = machine.agent("claude")
    codex, codex_id = machine.agent("codex")
    ended = [machine.agent(name)[0] for name in ("claude", "codex")]
    for sid in ended:
        machine.show(sid)
        assert_ok(machine.ctl.request("session.type", sid, text="/exit\n"))
        wait_until(lambda sid=sid: machine.pin(sid) is None, timeout=15)

    before = machine.reboot(getattr(signal, sig))
    for sid in (claude, codex, *ended):
        machine.show(sid)
    resumed = [f"claude --resume {claude_id}", f"codex resume {codex_id} --no-daemon"]
    wait_until(lambda: len(machine.started()) >= 2, timeout=30)
    for sid in ended:
        assert_ok(machine.ctl.request("session.type", sid, text="printf '%s%s\\n' SHE LL\n"))
        machine.ctl.wait_text(sid, r"(?m)^SHELL$")
    assert machine.started() == resumed

    wait_until(lambda: len(machine.running(before)) >= 2, timeout=30)
    for sid in (claude, codex):
        machine.show(sid)
        assert_ok(machine.ctl.request("session.type", sid, text="/exit\n"))
        wait_until(lambda sid=sid: machine.pin(sid) is None, timeout=15)
        assert_ok(machine.ctl.request("session.type", sid, text="printf '%s%s\\n' BA CK\n"))
        machine.ctl.wait_text(sid, r"(?m)^BACK$")


@pytest.mark.covers("session.restore")
def test_an_agent_whose_conversation_is_gone_starts_a_new_one_after_a_reboot(machine):
    """The end of the new one clears the pin, also of a Codex that got no prompt and so never pinned the pane."""
    agents = [machine.agent(name) for name in ("claude", "codex")]
    before = machine.reboot(signal.SIGKILL, lost=[conversation for _, conversation in agents])
    for sid, _ in agents:
        machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= 2, timeout=30)
    started = machine.started()
    assert started == sorted(
        ["claude ", f"claude --resume {agents[0][1]}", "codex --no-daemon", f"codex resume {agents[1][1]} --no-daemon"]
    )
    for sid, _ in agents:
        machine.show(sid)
        assert_ok(machine.ctl.request("session.type", sid, text="/exit\n"))
        wait_until(lambda sid=sid: machine.pin(sid) is None, timeout=15)


@pytest.mark.covers("session.restore")
def test_a_restored_agent_has_the_options_it_was_started_with(machine):
    """The second reboot reads them from the agent that the first one started, and starts new conversations. A prompt, a
    secret and an option that no list has do not come back, and a mode without its limits comes back as one that asks."""
    claude_options = [
        *("--settings", "/etc/it's my settings.json", "--disallowedTools", "Bash(git *)", "Edit"),
        *("--model", "opus[1m]", "--permission-mode", "plan"),
    ]
    codex_options = ["-m", "gpt-6", "-c", "model_reasoning_effort=high", "-p", "a b"]
    codex_asks = ["-a", "on-request", "-s", "read-only"]
    typed = {
        "claude": [
            *("--model", "sonnet", "--append-system-prompt", "--dangerously-skip-permissions", "--future", "x"),
            *("--mcp-config", '{"env":{"TOKEN":"hunter2"}}', "--permission-mode", "plan"),
            *(*claude_options[:-4], "--model=opus[1m]", "--", "--effort"),
        ],
        "codex": [
            *("--yolo", "-m", "gpt-6", "-c", "mcp_servers.x.env.TOKEN=hunter2", "--add-dir", "/a"),
            *(*codex_options[2:], "fix --search"),
        ],
    }
    agents = {name: machine.agent(name, f" {shlex.join(words)}") for name, words in typed.items()}
    assert all("hunter2" not in machine.pin(sid) for sid, _ in agents.values())

    def words(*line):
        return "".join(f"<{word}>" for word in line)

    resumed = [
        words("claude", "--resume", agents["claude"][1], *claude_options),
        words("codex", "resume", agents["codex"][1], "--no-daemon", *codex_options, *codex_asks),
    ]
    fresh = [words("claude", *claude_options), words("codex", "--no-daemon", *codex_options, *codex_asks)]
    for lost, expected in (
        ([], resumed),
        ([conversation for _, conversation in agents.values()], [*resumed, *fresh]),
    ):
        before = machine.reboot(signal.SIGKILL, lost=lost)
        for sid, _ in agents.values():
            machine.show(sid)
        wait_until(lambda before=before: len(machine.running(before)) >= len(agents), timeout=30)
        assert sorted(_lines(machine.directory / "words")) == sorted(expected)


@pytest.mark.covers("session.restore")
def test_a_restored_agent_has_the_permission_mode_of_its_last_prompt_and_never_more_access(machine):
    """A mode comes back as it was if no limit is lost. If one is lost, or if the user went to a mode that asks, the
    agent comes back in a mode that asks."""
    bypass = "--dangerously-skip-permissions"
    asks = ["-a", "on-request", "-s", "read-only"]
    cases = [
        ("claude", [bypass], None, [bypass]),
        ("claude", [bypass, "--settings", '{"env":{"TOKEN":"hunter2"}}'], None, ["--permission-mode", "default"]),
        ("claude", ["--permission-mode", "plan"], "acceptEdits", ["--permission-mode", "acceptEdits"]),
        ("codex", ["-s", "workspace-write", "-a", "never"], None, ["-s", "workspace-write", "-a", "never"]),
        ("codex", ["-s", "workspace-write", "-a", "never", "--disable", "x"], None, asks),
        ("codex", ["--yolo"], "default", asks),
    ]
    expected, sids = [], []
    for name, typed, mode, restored in cases:
        sid, conversation = machine.agent(name, f" {shlex.join(typed)}")
        if mode:
            pin = machine.pin(sid)
            assert_ok(machine.ctl.request("session.type", sid, text=f"/mode {mode}\nhello\n"))
            wait_until(lambda sid=sid, pin=pin: machine.pin(sid) != pin, timeout=15)
        assert "hunter2" not in machine.pin(sid)
        resume = ["--resume", conversation] if name == "claude" else ["resume", conversation, "--no-daemon"]
        expected.append("".join(f"<{word}>" for word in [name, *resume, *restored]))
        sids.append(sid)
    before = machine.reboot(signal.SIGKILL)
    for sid in sids:
        machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= len(sids), timeout=30)
    assert sorted(_lines(machine.directory / "words")) == sorted(expected)


@pytest.mark.covers("session.restore", "field:tree.session.splitRestoreCommand", "session.companion.new")
def test_each_pane_gets_its_own_conversation_back_after_two_reboots(machine):
    """A split with one agent of each kind and a companion. Claude Code went to a new conversation with /clear. The
    second reboot comes without a prompt in between."""
    parent, first = machine.agent("claude")
    assert_ok(machine.ctl.request("session.type", parent, text="/clear\n", pane="left"))
    wait_until(lambda: first not in machine.pin(parent), timeout=15)
    cleared = machine.pin(parent).split()[2]
    assert_ok(machine.ctl.request("session.split", parent, mode="on"))
    if machine.program is None:
        machine.ctl.wait_mounted(parent, "right")
    split = machine.start(parent, "codex", "right")
    companion = assert_ok(machine.ctl.request("session.companion.new", parent, cwd=str(machine.directory)))["id"]
    machine.show(companion)
    helper = machine.start(companion, "claude")
    expected = sorted(
        [
            (parent, "left", "claude", cleared),
            (parent, "right", "codex", split),
            (companion, "left", "claude", helper),
        ]
    )
    for _ in range(2):
        before = machine.reboot(signal.SIGKILL)
        for sid in (parent, companion):
            machine.show(sid)
        wait_until(lambda before=before: len(machine.running(before)) >= len(expected), timeout=30)
        assert machine.running(before) == expected
        assert len(machine.started()) == len(expected)


@pytest.mark.covers("session.restore", "behavior:restore.live-session-survives-relaunch")
def test_a_relaunch_of_only_the_app_starts_no_agent_again(launch, adapter, tmp_path):
    machine = Machine(adapter, launch, tmp_path, False)
    sids = [machine.agent(name)[0] for name in ("claude", "codex")]
    started = machine.started()
    machine.ctl = launch.relaunch(machine.ctl)
    for sid in sids:
        machine.show(sid)
        assert machine.pin(sid)
        # the agent that still runs reads the line and ends, and its shell comes back
        assert_ok(machine.ctl.request("session.type", sid, text="/exit\n"))
        wait_until(lambda sid=sid: machine.pin(sid) is None, timeout=15)
        assert_ok(machine.ctl.request("session.type", sid, text="printf '%s%s\\n' BA CK\n"))
        machine.ctl.wait_text(sid, r"(?m)^BACK$")
    assert machine.started() == started


@pytest.fixture(params=["desktop", "headless", "rerun"])
def any_mode(request, adapter, launch, tmp_path):
    mode = "rerun" if request.param == "rerun" else "live"
    machine = Machine(adapter, launch, tmp_path, request.param == "headless", mode)
    try:
        yield machine
    finally:
        machine.close()


@pytest.mark.covers("session.restore", "session.new")
def test_an_agent_the_user_ended_is_not_started_again_by_the_command_of_its_session(any_mode):
    """After the first reboot the agents run in the shells of their panes, where the user ends them."""
    machine = any_mode
    agents = [machine.command_agent(name) for name in ("claude", "codex")]
    before = machine.reboot(signal.SIGKILL)
    for sid, _ in agents:
        machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= 2, timeout=30)
    assert {row[3] for row in machine.running(before)} == {conversation for _, conversation in agents}
    for sid, _ in agents:
        machine.quit_agent(sid)
    for _ in range(2):
        machine.reboot(signal.SIGKILL)
        for sid, _ in agents:
            machine.show(sid)
            machine.at_shell(sid)
        assert machine.started() == []


@pytest.mark.covers("session.restore", "session.new")
def test_an_agent_the_user_ended_is_not_started_again_by_a_runner_in_the_command_of_its_session(machine):
    """The command names the npm package of the agent, and no word of it is the name of the agent."""
    # by path: the login shell of macOS puts the directory of an installed Node first
    binaries = machine.directory / "bin"
    for runner, name in (("node", "claude"), ("npx", "codex")):
        program = binaries / runner
        program.write_text(f'#!/usr/bin/env bash\nshift\nexec {shlex.quote(str(binaries / name))} "$@"\n')
        program.chmod(0o755)
    script = machine.directory / "lib" / "node_modules" / "@anthropic-ai" / "claude-code" / "cli.js"
    agents = [
        machine.command_agent("claude", f"{shlex.quote(str(binaries / 'node'))} {shlex.quote(str(script))}"),
        machine.command_agent("codex", f"{shlex.quote(str(binaries / 'npx'))} @openai/codex@latest"),
    ]
    before = machine.reboot(signal.SIGKILL)
    for sid, _ in agents:
        machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= 2, timeout=30)
    assert {row[3] for row in machine.running(before)} == {conversation for _, conversation in agents}
    for sid, _ in agents:
        machine.quit_agent(sid)
    machine.reboot(signal.SIGKILL)
    for sid, _ in agents:
        machine.show(sid)
        machine.at_shell(sid)
    assert machine.started() == []


@pytest.mark.covers("session.restore", "session.new")
def test_a_clear_in_codex_does_not_bring_back_the_claude_that_the_user_ended_before_it(machine):
    """Claude Code is the command of the session. The /clear drops the pin of Codex, which has no new one before its next
    prompt."""
    sid, _ = machine.command_agent("claude")
    before = machine.reboot(signal.SIGKILL)
    machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= 1, timeout=30)
    machine.quit_agent(sid)
    machine.start(sid, "codex")
    assert_ok(machine.ctl.request("session.type", sid, text="/clear\n"))
    wait_until(lambda: machine.pin(sid) is None, timeout=15)
    machine.reboot(signal.SIGKILL)
    machine.show(sid)
    machine.at_shell(sid)
    assert machine.started() == []


@pytest.mark.covers("session.restore", "session.new")
def test_the_end_of_an_agent_keeps_the_command_of_a_session_that_runs_another_program(any_mode):
    """The command gives a shell, as `nix develop` does. The user runs an agent in it and ends it."""
    machine = any_mode
    made = machine.directory / "made"
    develop = machine.directory / "bin" / "develop"
    develop.write_text(f'#!/usr/bin/env bash\necho "$NGTERM_SESSION_ID" >>{shlex.quote(str(made))}\nexec bash --norc -i\n')
    develop.chmod(0o755)
    sids = []
    for name in ("claude", "codex"):
        sid = assert_ok(machine.ctl.request("session.new", cwd=str(machine.directory), command="develop"))["id"]
        machine.show(sid)
        machine.start(sid, name)
        machine.quit_agent(sid)
        sids.append(sid)
    assert _lines(made) == sids
    machine.reboot(signal.SIGKILL)
    for sid in sids:
        machine.show(sid)
        machine.at_shell(sid)
    assert sorted(_lines(made)) == sorted([*sids, *sids])
    assert machine.started() == []


@pytest.mark.covers("session.restore", "restore.capture")
def test_an_agent_the_user_ended_is_not_started_again_by_its_saved_command(adapter, launch, tmp_path):
    machine = Machine(adapter, launch, tmp_path, False, "rerun")
    agents = [machine.agent(name)[0] for name in ("claude", "codex")]
    assert assert_ok(machine.ctl.request("restore.capture"))["count"] == len(agents)
    for sid in agents:
        machine.quit_agent(sid)
    machine.reboot(signal.SIGKILL)
    for sid in agents:
        machine.show(sid)
        machine.at_shell(sid)
        # the saved command names the script of the stand-in, which its replay types
        assert "/agents/" not in assert_ok(machine.ctl.request("session.text", sid))["text"]


@pytest.mark.covers("session.restore")
def test_a_resumed_claude_that_a_signal_ended_keeps_its_conversation(any_mode):
    """The fallback of the pin starts a new conversation, which takes the pin only at its first prompt."""
    _keeps_its_conversation(any_mode, "claude")


@pytest.mark.covers("session.restore")
def test_a_resumed_pi_that_a_signal_ended_keeps_its_conversation(any_mode):
    """The fallback of the pin starts a new session, which takes the pin only at its first prompt."""
    any_mode.install_pi()
    _keeps_its_conversation(any_mode, "pi")


def _keeps_its_conversation(machine, name):
    sid, conversation = machine.agent(name)
    if name == "pi":
        assert_ok(machine.ctl.request("session.type", sid, text="hello\n"))
        wait_until((machine.directory / f"{conversation}.jsonl").exists, timeout=15)
    for _ in range(2):
        before = machine.reboot(signal.SIGKILL)
        machine.show(sid)
        wait_until(lambda before=before: len(machine.running(before)) == 1, timeout=30)
        assert machine.running(before)[0][3] == conversation
        os.kill(machine.pids()[-1], signal.SIGTERM)
        wait_until(lambda before=before: len(machine.running(before)) == 2, timeout=30)
        assert conversation in machine.pin(sid)
    new = _lines(machine.directory / "running")[-1].split()[1]
    assert_ok(machine.ctl.request("session.type", sid, text="hello\n"))
    wait_until(lambda: new in machine.pin(sid), timeout=15)


@pytest.mark.covers("session.restore", "behavior:restore.live-session-survives-relaunch")
def test_a_headless_server_brings_a_running_program_back_after_a_power_loss(adapter, launch, tmp_path):
    """The saved command of an agent waits behind its pin."""
    machine = Machine(adapter, launch, tmp_path, True, autosave_seconds=2)
    try:
        agent, conversation = machine.agent("claude")
        sid = assert_ok(machine.ctl.request("session.new", cwd=str(tmp_path)))["id"]
        assert_ok(machine.ctl.request("session.type", sid, text="sleep 600\n"))

        def runs(tree):
            return find_session(tree, sid).get("foreground") == ["sleep", "600"]

        machine.ctl.wait_tree(runs)

        def saves_both():
            saved = machine.saved()
            return all(saved.get(row.upper(), {}).get("foregroundCommand") for row in (agent, sid))

        wait_until(saves_both, timeout=20)
        machine.reboot(signal.SIGKILL)
        machine.ctl.wait_tree(runs)
        wait_until(machine.started, timeout=30)
        assert machine.started() == [f"claude --resume {conversation}"]
    finally:
        machine.close()


@pytest.mark.covers("session.restore", "session.new")
@pytest.mark.parametrize("sig", ["SIGTERM", "SIGKILL"], ids=["shutdown", "power-loss"])
def test_an_agent_that_a_shutdown_ended_before_the_app_keeps_its_row(any_mode, sig):
    """Each agent is the command of its session, so its end closes the row. The one that the user ended stays closed."""
    machine = any_mode
    agents = [machine.command_agent(name) for name in ("claude", "codex")]
    ended, _ = machine.command_agent("claude")
    assert_ok(machine.ctl.request("session.type", ended, text="/exit\n"))
    wait_until(lambda: ended not in machine.rows(), timeout=15)
    # a power loss loses a change that still waits for the disk
    wait_until(lambda: ended.upper() not in machine.saved(), timeout=20)

    machine.end(machine.pids(), signal.SIGTERM)
    wait_until(lambda: machine.rows().isdisjoint(sid for sid, _ in agents), timeout=10)
    before = machine.reboot(getattr(signal, sig))
    assert machine.rows().issuperset(sid for sid, _ in agents)
    assert ended not in machine.rows()
    for sid, _ in agents:
        machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= 2, timeout=30)
    assert {(row[0], row[3]) for row in machine.running(before)} == set(agents)


@pytest.mark.covers("session.restore", "session.new")
def test_a_shutdown_that_ends_the_session_server_first_keeps_every_row(machine):
    """The program of the shell row does not end by itself, so only the lost server ends its row."""
    agent, conversation = machine.command_agent("claude")
    shell = assert_ok(machine.ctl.request("session.new", cwd=str(machine.directory)))["id"]
    machine.show(shell)
    machine.at_shell(shell)
    machine.end(machine.servers(), signal.SIGKILL)

    def lost(sid):
        tree = machine.ctl.tree()
        return sid not in session_ids(tree) or not find_session(tree, sid).get("backedByLive")

    wait_until(lambda: lost(agent) and lost(shell), timeout=10)
    before = machine.reboot(signal.SIGTERM, server_ended=True)
    assert machine.rows().issuperset({agent, shell})
    for sid in (agent, shell):
        machine.show(sid)
    machine.at_shell(shell)
    wait_until(lambda: machine.running(before), timeout=30)
    assert [(row[0], row[3]) for row in machine.running(before)] == [(agent, conversation)]


@pytest.mark.covers("session.restore", "session.new")
def test_a_row_that_a_signal_ended_long_before_the_shutdown_stays_closed(machine):
    sid, _ = machine.command_agent("claude")
    machine.end(machine.pids(), signal.SIGTERM)
    wait_until(lambda: sid not in machine.rows(), timeout=10)
    wait_until(lambda: sid.upper() not in machine.saved(), timeout=20)
    # past the limit within which the shutdown keeps the row
    time.sleep(6)
    machine.reboot(signal.SIGTERM)
    assert sid not in machine.rows()


@pytest.mark.covers("session.restore", "session.split", "field:tree.session.splitCwd")
def test_each_pane_of_a_split_that_a_shutdown_ended_comes_back(machine):
    """The left pane runs its agent as the command of the session, and the right one in a shell. A pane that its user
    ended stays closed, before and after the end of the other one."""

    def split(name):
        """The session, its two conversations, its two directories and the shell of its right pane."""
        directories = [str(machine.directory / f"{name}-{side}") for side in ("left", "right")]
        for directory in directories:
            os.mkdir(directory)
        count = len(_lines(machine.directory / "running"))
        sid = assert_ok(machine.ctl.request("session.new", cwd=directories[0], command="claude"))["id"]
        machine.show(sid)
        claude = machine.ready(sid, "claude", count)
        assert_ok(machine.ctl.request("session.split", sid, mode="on", axis="horizontal"))
        if machine.program is None:
            machine.ctl.wait_mounted(sid, "right")
        shell = machine.directory / f"{name}-shell"
        # `sh` reads the parent: fish, which can be the login shell, has no `$$`
        line = f"cd {shlex.quote(directories[1])}; sh -c 'echo $PPID' >{shell}; "
        line += "printf '\\033]7;file://localhost%s\\007' \"$PWD\"\n"
        assert_ok(machine.ctl.request("session.type", sid, text=line, pane="right"))
        machine.ctl.wait_tree(lambda tree: find_session(tree, sid).get("splitCwd") == directories[1])
        codex = machine.start(sid, "codex", "right")
        return sid, (claude, codex), directories, int(shell.read_text())

    def one_pane(*sids):
        machine.ctl.wait_tree(lambda tree: not any(find_session(tree, sid).get("hasSplit") for sid in sids))

    both, right, left = rows = [split(name) for name in ("both", "right", "left")]
    pids = dict(zip([row[1][0] for row in rows], machine.pids()[::2], strict=True))
    # the user ends the left agent of `right` and the right one of `left`, before the time limit of the shutdown starts
    assert_ok(machine.ctl.request("session.type", right[0], text="/exit\n", pane="left"))
    assert_ok(machine.ctl.request("session.type", left[0], text="/exit\n", pane="right"))
    one_pane(right[0])
    machine.at_shell(left[0], "right")
    machine.end([pids[both[1][0]], pids[left[1][0]]], signal.SIGTERM)
    one_pane(both[0], left[0])
    # the last pane of each row, which is the left one now
    machine.end([both[3], right[3]], signal.SIGKILL)
    assert_ok(machine.ctl.request("session.type", left[0], text="exit\n", pane="left"))
    wait_until(lambda: machine.rows().isdisjoint(row[0] for row in rows), timeout=10)

    before = machine.reboot(signal.SIGTERM)
    for sid, *_ in rows:
        machine.show(sid)
    expected = [
        (both[0], "left", "claude", both[1][0]),
        (both[0], "right", "codex", both[1][1]),
        (right[0], "left", "codex", right[1][1]),
        (left[0], "left", "claude", left[1][0]),
    ]
    wait_until(lambda: len(machine.running(before)) >= len(expected), timeout=30)
    assert machine.running(before) == sorted(expected)
    tree = machine.ctl.tree()
    cwds = [[find_session(tree, row[0]).get(key) for key in ("cwd", "splitCwd")] for row in rows]
    assert cwds == [both[2], [right[2][1], None], [left[2][0], None]]


@pytest.mark.covers("session.restore", "session.companion.new")
def test_a_parent_and_its_companion_that_a_shutdown_ended_come_back(machine):
    """The end of its program gives the parent a new shell, and closes the row of the companion."""
    parent, first = machine.command_agent("claude")
    count = len(_lines(machine.directory / "running"))
    args = {"cwd": str(machine.directory), "command": COMMANDS["codex"]}
    companion = assert_ok(machine.ctl.request("session.companion.new", parent, **args))["id"]
    machine.show(companion)
    second = machine.ready(companion, "codex", count)

    claude, codex = machine.pids()
    machine.show(parent)
    # the parent gets a new shell only while it has a companion
    machine.end([claude], signal.SIGTERM)
    machine.at_shell(parent)
    machine.end([codex], signal.SIGTERM)
    wait_until(lambda: companion not in machine.rows(), timeout=10)
    before = machine.reboot(signal.SIGTERM)
    for sid in (parent, companion):
        machine.show(sid)
    wait_until(lambda: len(machine.running(before)) >= 2, timeout=30)
    assert machine.running(before) == sorted([(parent, "left", "claude", first), (companion, "left", "codex", second)])
    assert find_session(machine.ctl.tree(), companion)["parent"] == parent
    assert machine.saved()[parent.upper()]["initialCommand"] == "claude"


@contextmanager
def shell_machine(kind, adapter, launch, directory, shell, autosave_seconds=2):
    """A machine whose panes run a shell with its integration, which reports how each command ended. The panes of the
    kind `rerun` run `shell`, the others the login shell."""
    rerun = kind == "rerun"
    program = shutil.which(shell) if rerun else None
    if rerun and program is None:
        pytest.skip(f"no {shell} on this host")
    mode = "rerun" if rerun else "live"
    machine = Machine(adapter, launch, directory, kind == "headless", mode, autosave_seconds, pane_shell=program)
    try:
        yield machine
    finally:
        machine.close()


@pytest.fixture(params=["desktop", "headless", "rerun"])
def typing_machine(request, adapter, launch, tmp_path):
    # Ghostty has no integration for the bash 3.2 of macOS
    shell = "zsh" if sys.platform == "darwin" else "bash"
    with shell_machine(request.param, adapter, launch, tmp_path, shell) as machine:
        yield machine


@pytest.fixture(params=["desktop", "headless", "rerun"])
def hangup_machine(request, adapter, launch, tmp_path):
    """zsh exits with 1 after a hangup, where bash and fish end by the signal."""
    with shell_machine(request.param, adapter, launch, tmp_path, "zsh") as machine:
        yield machine


@pytest.mark.covers("session.restore")
@pytest.mark.parametrize("first", [True, False], ids=["before-the-app", "with-the-app"])
def test_a_typed_program_that_a_shutdown_ended_runs_again(typing_machine, first):
    """The program ends before the quit capture, whose shell is at its prompt then. The second shutdown ends the program
    that the restore started."""
    machine = typing_machine
    sid = machine.typed()
    for _ in range(2):
        machine.saves_typed(sid)
        if first:
            machine.end(machine.pids(), signal.SIGTERM)
            wait_until(lambda: not machine.runs_typed(sid), timeout=4)
        before = machine.reboot(signal.SIGTERM, server_last=True)
        machine.show(sid)
        wait_until(lambda before=before: machine.running(before), timeout=30)
        assert machine.running(before) == [(sid, "left", "typed", "-")]


@pytest.mark.covers("session.restore")
def test_a_typed_program_that_ended_before_the_shutdown_stays_ended(typing_machine):
    """The user ends one with Ctrl-C and two with their own command, one of them in a shell that replaced the first one. A
    signal ends the last one long before the quit."""
    machine = typing_machine
    interrupted, left, replaced, stopped = sids = [machine.typed(line) for line in (None, None, "exec $SHELL", None)]
    machine.saves_typed(*sids)
    machine.end(machine.pids()[3:], signal.SIGTERM)
    wait_until(lambda: not machine.runs_typed(stopped), timeout=10)
    # past the limit within which a signal counts as the shutdown
    time.sleep(6)
    for sid, text in ((interrupted, "\x03"), (left, "quit\n"), (replaced, "quit\n")):
        machine.show(sid)
        assert_ok(machine.ctl.request("session.type", sid, text=text))
        wait_until(lambda sid=sid: not machine.runs_typed(sid), timeout=10)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    for sid in sids:
        machine.show(sid)
        machine.at_shell(sid)
    assert machine.running(before) == []


@pytest.mark.covers("session.restore", "session.split")
def test_a_shutdown_brings_back_the_typed_programs_of_both_panes_but_not_over_a_pin(typing_machine):
    machine = typing_machine
    split, pinned = machine.typed(), machine.typed()
    machine.show(split)
    assert_ok(machine.ctl.request("session.split", split, mode="on", axis="horizontal"))
    if machine.program is None:
        machine.ctl.wait_mounted(split, "right")
    machine.at_shell(split, "right")
    machine.type_program(split, "right")
    pin = f"{shlex.quote(str(machine.directory / 'agents' / 'typed'))} pinned"
    assert_ok(machine.ctl.request("session.restore", pinned, command=pin, mode="set"))
    machine.saves_typed(split, pinned)
    wait_until(lambda: machine.saved()[split.upper()].get("splitForegroundCommand"), timeout=20)

    machine.end(machine.pids(), signal.SIGTERM)
    wait_until(lambda: not any(machine.runs_typed(sid) for sid in (split, pinned)), timeout=4)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    for sid in (split, pinned):
        machine.show(sid)
    expected = [(split, "left", "typed", "-"), (split, "right", "typed", "-"), (pinned, "left", "typed", "pinned")]
    wait_until(lambda: len(machine.running(before)) >= len(expected), timeout=30)
    # time for a second start in a pane
    time.sleep(1)
    assert machine.running(before) == sorted(expected)


@pytest.mark.covers("session.restore")
def test_a_shell_that_a_hangup_ended_before_the_quit_comes_back_with_its_program(hangup_machine):
    machine = hangup_machine
    idle, idle_pid = machine.shell()
    busy, busy_pid = machine.shell()
    machine.type_program(busy)
    machine.saves_typed(busy)
    machine.end([idle_pid, busy_pid], signal.SIGHUP)
    wait_until(lambda: machine.rows().isdisjoint((idle, busy)), timeout=4)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    assert {idle, busy} <= machine.rows()
    for sid in (idle, busy):
        machine.show(sid)
    machine.at_shell(idle)
    wait_until(lambda: machine.running(before), timeout=30)
    assert machine.running(before) == [(busy, "left", "typed", "-")]


@pytest.mark.covers("session.restore")
def test_a_shell_that_the_user_left_with_the_code_1_stays_closed(hangup_machine):
    """The user leaves one with `exit 1`, and one with Ctrl-D after a failed command."""
    machine = hangup_machine
    failed, _ = machine.shell()
    typed, _ = machine.shell()
    machine.show(failed)
    assert_ok(machine.ctl.request("session.type", failed, text="false\n"))

    def left():
        # a key that comes before the prompt can be lost
        machine.ctl.request("session.type", failed, text="\x04")
        return failed not in machine.rows()

    wait_until(left, timeout=10)
    machine.show(typed)
    assert_ok(machine.ctl.request("session.type", typed, text="exit 1\n"))
    wait_until(lambda: typed not in machine.rows(), timeout=4)
    machine.reboot(signal.SIGTERM, server_last=True)
    assert machine.rows().isdisjoint((typed, failed))


@pytest.mark.covers("session.restore", "session.split")
def test_a_hangup_before_the_quit_keeps_the_row_in_each_state_of_its_shell(hangup_machine):
    """The user left the right shell of `single` before that."""
    machine = hangup_machine
    rows = [machine.shell() for _ in range(5)]
    half, piped, stopped, double, single = [sid for sid, _ in rows]
    shells = [pid for _, pid in rows]
    shells.append(machine.split_shell(double))
    machine.split_shell(single)
    assert_ok(machine.ctl.request("session.type", single, text="exit 1\n", pane="right"))
    machine.ctl.wait_tree(lambda tree: not find_session(tree, single).get("hasSplit"))
    machine.show(half)
    assert_ok(machine.ctl.request("session.type", half, text="echo half a li"))
    machine.show(piped)
    machine.type_program(piped, rest=" | cat")
    machine.show(stopped)
    machine.type_program(stopped)
    assert_ok(machine.ctl.request("session.type", stopped, text="\x1a"))
    machine.at_shell(stopped)
    machine.show(double)
    machine.type_program(double)
    machine.type_program(double, "right")
    machine.saves_typed(piped, double)
    wait_until(lambda: machine.saved()[double.upper()].get("splitForegroundCommand"), timeout=20)

    machine.end(shells, signal.SIGHUP)
    wait_until(lambda: machine.rows().isdisjoint(sid for sid, _ in rows), timeout=4)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    assert machine.rows().issuperset(sid for sid, _ in rows)
    tree = machine.ctl.tree()
    assert [bool(find_session(tree, sid).get("hasSplit")) for sid in (double, single)] == [True, False]
    for sid, _ in rows:
        machine.show(sid)
    machine.at_shell(half)
    machine.at_shell(stopped)
    expected = [(sid, pane, "typed", "-") for sid, pane in ((piped, "left"), (double, "left"), (double, "right"))]
    wait_until(lambda: len(machine.running(before)) >= len(expected), timeout=30)
    assert machine.running(before) == sorted(expected)


# Each line can stop the report of the integration, or can show an error of it.
ZSH_SETTINGS = """
stty tostop
setopt posix_traps err_return no_unset ksh_arrays
trap 'echo $? >>~/failed' ZERR
alias builtin=nope exec=nope trap=nope emulate=nope
bye() { echo $? >>~/codes }
zshexit_functions+=(bye)
"""


@pytest.mark.covers("session.restore")
def test_the_zsh_settings_of_the_user_change_nothing_at_a_hangup_and_at_an_exit(adapter, launch, tmp_path):
    """The hook of the integration runs before the one of the user, which must get the exit code of the shell. The panes
    of the other modes run the login shell, which can be bash or fish."""
    with shell_machine("rerun", adapter, launch, tmp_path, "zsh") as machine:
        home = machine.ctl.instance.home
        (home / ".zshrc").write_text(ZSH_SETTINGS)
        left, _ = machine.shell()
        busy, busy_pid = machine.shell()
        machine.show(left)
        assert_ok(machine.ctl.request("session.type", left, text="exit 1\n"))
        wait_until(lambda: left not in machine.rows(), timeout=4)
        assert _lines(home / "codes") == ["1"]
        assert _lines(home / "failed") == []
        machine.show(busy)
        machine.type_program(busy)
        machine.saves_typed(busy)
        machine.end([busy_pid], signal.SIGHUP)
        wait_until(lambda: busy not in machine.rows(), timeout=4)
        before = machine.reboot(signal.SIGTERM, server_last=True)
        assert left not in machine.rows()
        assert busy in machine.rows()
        machine.show(busy)
        wait_until(lambda: machine.running(before), timeout=30)
        assert machine.running(before) == [(busy, "left", "typed", "-")]


# The job ends after the report of the integration, and the hook of the user waits for that end: zsh draws its prompt then.
LATE_JOB = """sh -c 'trap "until test -e ~/reported; do sleep 0.01; done; exit" HUP
echo >~/started; while :; do sleep 0.01; done' &"""
WAITS_FOR_THE_JOB = """
zmodload zsh/zselect
bye() { : >~/reported; while (( $! )) && kill -0 $! 2>/dev/null; do zselect -t 1; done; echo >~/ended }
zshexit_functions+=(bye)
"""


@pytest.mark.covers("session.restore")
def test_a_background_job_that_ends_during_a_hangup_does_not_close_the_row(adapter, launch, tmp_path):
    with shell_machine("rerun", adapter, launch, tmp_path, "zsh") as machine:
        home = machine.ctl.instance.home
        (home / ".zshrc").write_text(WAITS_FOR_THE_JOB)
        sid, pid = machine.shell()
        assert_ok(machine.ctl.request("session.type", sid, text=f"{LATE_JOB}\n"))
        wait_until((home / "started").exists, timeout=10)
        machine.at_shell(sid)
        machine.end([pid], signal.SIGHUP)
        wait_until(lambda: sid not in machine.rows(), timeout=4)
        assert (home / "ended").exists()
        machine.reboot(signal.SIGTERM, server_last=True)
        assert sid in machine.rows()


@pytest.mark.covers("session.restore")
@pytest.mark.parametrize("kind", ["desktop", "headless", "rerun"])
def test_a_typed_program_that_ended_long_before_the_hangup_of_its_shell_stays_ended(kind, adapter, launch, tmp_path):
    """No autosave comes between the end of the program and the quit: by default, one comes each 5 minutes."""
    with shell_machine(kind, adapter, launch, tmp_path, "zsh", autosave_seconds=15) as machine:
        ended, ended_pid = machine.shell()
        busy, busy_pid = machine.shell()
        for sid in (ended, busy):
            machine.show(sid)
            machine.type_program(sid)
        machine.saves_typed(ended, busy)
        machine.show(ended)
        assert_ok(machine.ctl.request("session.type", ended, text="quit\n"))
        # past the limit within which the end counts as the shutdown
        time.sleep(6)
        assert machine.saved()[ended.upper()].get("foregroundCommand"), "an autosave came first"
        machine.end([ended_pid, busy_pid], signal.SIGHUP)
        wait_until(lambda: machine.rows().isdisjoint((ended, busy)), timeout=4)
        before = machine.reboot(signal.SIGTERM, server_last=True)
        assert {ended, busy} <= machine.rows()
        for sid in (ended, busy):
            machine.show(sid)
        machine.at_shell(ended)
        wait_until(lambda: machine.running(before), timeout=30)
        assert machine.running(before) == [(busy, "left", "typed", "-")]
        # the restored program ends too, whose start came with other marks than that of a typed one
        witness, _ = machine.shell()
        machine.type_program(witness)
        machine.saves_typed(busy, witness)
        machine.show(busy)
        assert_ok(machine.ctl.request("session.type", busy, text="quit\n"))
        busy_pid = machine.shell_pid(busy)
        time.sleep(6)
        assert machine.saved()[busy.upper()].get("foregroundCommand"), "an autosave came first"
        machine.end([busy_pid], signal.SIGHUP)
        wait_until(lambda: busy not in machine.rows(), timeout=4)
        before = machine.reboot(signal.SIGTERM, server_last=True)
        for sid in (busy, witness):
            machine.show(sid)
        machine.at_shell(busy)
        wait_until(lambda: machine.running(before), timeout=30)
        assert machine.running(before) == [(witness, "left", "typed", "-")]


@pytest.fixture(params=["zsh", "bash"])
def marking_machine(request, adapter, launch, tmp_path):
    """The shell reports each command line. No autosave comes between the end of a program and the hangup."""
    if request.param == "bash" and sys.platform == "darwin":
        pytest.skip("Ghostty has no integration for the bash 3.2 of macOS")
    with shell_machine("rerun", adapter, launch, tmp_path, request.param, autosave_seconds=20) as machine:
        machine.pane_shell = request.param
        yield machine


@pytest.mark.covers("session.restore")
def test_a_typed_program_that_ended_before_one_more_command_and_a_hangup_stays_ended(marking_machine):
    machine = marking_machine
    ended, ended_pid = machine.shell()
    busy, busy_pid = machine.shell()
    for sid in (ended, busy):
        machine.show(sid)
        machine.type_program(sid)
    machine.saves_typed(ended, busy)
    machine.show(ended)
    assert_ok(machine.ctl.request("session.type", ended, text="quit\n"))
    machine.at_shell(ended)
    # past the limit within which the end counts as the shutdown
    time.sleep(6)
    assert machine.saved()[ended.upper()].get("foregroundCommand"), "an autosave came first"
    machine.end([ended_pid, busy_pid], signal.SIGHUP)
    wait_until(lambda: machine.rows().isdisjoint((ended, busy)), timeout=4)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    assert {ended, busy} <= machine.rows()
    for sid in (ended, busy):
        machine.show(sid)
    machine.at_shell(ended)
    wait_until(lambda: machine.running(before), timeout=30)
    assert machine.running(before) == [(busy, "left", "typed", "-")]


@pytest.mark.covers("session.restore")
def test_the_commands_of_a_shell_in_a_program_do_not_end_that_program(marking_machine):
    """The autosave sees one program while the shell in it waits at its prompt, and one while that shell runs a command.
    That command ends before the hangup, with no command after it."""
    machine = marking_machine
    waiting, waiting_pid = machine.shell()
    working, working_pid = machine.shell()
    for sid in (waiting, working):
        machine.show(sid)
        machine.type_remote(sid, machine.pane_shell)
    machine.type_program(working)
    # its save proves an autosave after the start of the command
    witness, _ = machine.shell()
    machine.type_program(witness)
    machine.saves_typed(waiting, working, witness)
    machine.show(working)
    assert_ok(machine.ctl.request("session.type", working, text="quit\n"))
    machine.show(waiting)
    for _ in range(2):
        machine.at_shell(waiting)
    # past the limit within which the end counts as the shutdown
    time.sleep(6)
    machine.end([waiting_pid, working_pid], signal.SIGHUP)
    wait_until(lambda: machine.rows().isdisjoint((waiting, working)), timeout=4)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    for sid in (waiting, working, witness):
        machine.show(sid)
    # the comparison names a program that did not come back
    with suppress(WaitTimeout):
        wait_until(lambda: len(machine.running(before)) >= 3, timeout=30)
    expected = [(waiting, "left", "remote", "-"), (working, "left", "remote", "-"), (witness, "left", "typed", "-")]
    assert machine.running(before) == sorted(expected)


@pytest.mark.covers("session.restore", "session.split")
def test_a_program_that_fg_continued_comes_back_and_the_ended_one_beside_it_does_not(marking_machine):
    machine = marking_machine
    sid, left_pid = machine.shell()
    right_pid = machine.split_shell(sid)
    for pane in ("left", "right"):
        machine.type_program(sid, pane)

    def saved():
        row = machine.saved().get(sid.upper(), {})
        return row.get("foregroundCommand") and row.get("splitForegroundCommand")

    def type_right(text):
        assert_ok(machine.ctl.request("session.type", sid, text=text, pane="right"))

    wait_until(saved, timeout=30)
    assert_ok(machine.ctl.request("session.type", sid, text="quit\n", pane="left"))
    machine.at_shell(sid, "left")
    type_right("\x1a")
    machine.at_shell(sid, "right")
    type_right("fg\n")
    wait_until(lambda: find_session(machine.ctl.tree(), sid).get("splitForeground"), timeout=10)
    # past the limit within which the end counts as the shutdown
    time.sleep(6)
    assert saved(), "an autosave came first"
    machine.end([left_pid, right_pid], signal.SIGHUP)
    wait_until(lambda: sid not in machine.rows(), timeout=4)
    before = machine.reboot(signal.SIGTERM, server_last=True)
    machine.show(sid)
    machine.at_shell(sid, "left")
    wait_until(lambda: machine.running(before), timeout=30)
    assert machine.running(before) == [(sid, "right", "typed", "-")]
