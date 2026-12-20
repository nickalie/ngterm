"""`ngtermctl agent mail`: the pane's mailbox handed to its coding agent, a Rust-only extension (capability `agent-chat`).

The agent-status hooks run it with the hook's payload on stdin (conformance/docs/rust-build.md > Commands). It takes
the pane's mail over upstream's `msg.read --ack` and answers in the hook protocol Claude Code and Codex share: added
context on `PostToolUse` and `UserPromptSubmit`, a block with the mail as its reason on `Stop`. With `--wait` (Claude
Code's asyncRewake hook) it waits for mail, turns the session's status back to active and exits 2 with the mail on
stderr. Only the pane's interactive agent takes mail: a subagent's event, a Claude Code that is not the CLI, or a
Codex rollout not created by its TUI leave it in the mailbox.

Pi has no hooks: its extension runs `agent mail pi --wait`, which prints the mail as JSON and removes nothing, and
`--ack` with the ids when a model of Pi answers the message. The tests of the extension itself run the installed one in a
real `pi` (from PATH) with a model of the test's own, and are not collected where there is no `pi`.

A Codex payload's run is also refused by the argv of a headless Codex among the hook's ancestors (Linux and macOS):
the suite run under `codex exec` would see its Codex tests refuse."""

import json
import os
import shlex
import shutil
import threading
import uuid
from http.server import BaseHTTPRequestHandler
from pathlib import Path

import pytest
from agterm_conformance import adopted_process, clock, loopback, transport
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import CliProcess
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires(
    "agent-chat",
    reason="a Rust-only extension: `ngtermctl agent mail`, the agent-status hooks' delivery of the pane's mail",
)

# How long a waiter may take: it holds its first read a second and reads every half second.
WAITER_TIMEOUT = 20.0
# The most messages one read returns.
MAX_BATCH = 32
# How long a real Pi may take for one step. The default tool of the stub model runs for as long, so only an abort
# ends it.
PI_TIMEOUT = 60.0
# How long to look for a run that Pi must not start: more than a read of the waiter and the send take.
PI_SETTLE = 3.0
PI = shutil.which("pi")


class Pane:
    """A new session's left pane, its mail address and the env an agent's hook in it runs with."""

    def __init__(self, cli, ctl) -> None:
        self.cli = cli
        self.ctl = ctl
        self.sid = assert_ok(ctl.request("session.new"))["id"]
        tree = ctl.wait_mounted(self.sid, "left")
        pane = next(p for p in find_session(tree, self.sid)["surfaces"] if p["kind"] == "left")
        self.pane_id = pane["paneID"]
        self.address = f"{self.sid}:{self.pane_id}"

    def env(self, entrypoint: str | None = "cli", in_pane: bool = True) -> dict[str, str]:
        """The instance's env as a hook in this pane sees it: the pane's identity and Claude Code's entry point."""
        env = dict(self.cli.instance.env)
        for name in ("SESSION_ID", "PANE_ID", "PANE"):
            env.pop(self.cli.instance.variable(name), None)
        env.pop("CLAUDE_CODE_ENTRYPOINT", None)
        if in_pane:
            env[self.cli.instance.variable("SESSION_ID")] = self.sid
            env[self.cli.instance.variable("PANE_ID")] = self.pane_id
        if entrypoint is not None:
            env["CLAUDE_CODE_ENTRYPOINT"] = entrypoint
        return env

    def send(self, body: str, sender: str | None = None) -> None:
        args = ("msg", "send", body, "--to", self.address, *(("--as", sender) if sender else ()))
        sent = self.cli(*args)
        assert (sent.returncode, sent.stderr) == (0, ""), sent

    def mail(self, agent: str, payload: dict, *, env: dict[str, str] | None = None, extra: tuple[str, ...] = ()):
        return self.cli.local(
            "agent", "mail", agent, *extra, "--socket", str(self.cli.instance.socket),
            env=self.env() if env is None else env, input=json.dumps(payload),
        )

    def waiter(self, env: dict[str, str] | None = None) -> CliProcess:
        argv = [str(self.cli.ctl_path), "agent", "mail", "claude", "--wait", "--socket", str(self.cli.instance.socket)]
        payload = json.dumps({"hook_event_name": "Stop"})
        return CliProcess(argv, self.env() if env is None else env, self.cli.instance.home, payload, False,
                          self.cli.program)

    def waiting(self) -> list[str]:
        """The bodies still in the mailbox, read without taking them."""
        read = self.cli("msg", "read", "--as", self.address, "--json")
        assert read.returncode == 0, read
        return [message["body"] for message in read.json()["result"]["messages"]]

    def close(self) -> None:
        assert_ok(self.ctl.request("session.close", self.sid))


@pytest.fixture
def pane(cli, ctl):
    pane = Pane(cli, ctl)
    yield pane
    pane.close()


def _one(sender: str, body: str) -> str:
    return (
        "ngterm mail: a message arrived in this pane's mailbox (sent with `ngtermctl msg send`).\n\n"
        f"Message 1 of 1, from {sender} (answer with `ngtermctl msg send --to {sender} --stdin`):\n{body}"
    )


def test_a_tool_call_hands_the_mail_over_as_added_context(pane, ctl):
    sender = Pane(pane.cli, ctl)
    try:
        pane.send("rebuild the docs", sender=sender.address)
        result = pane.mail("claude", {"hook_event_name": "PostToolUse", "tool_name": "Bash"})
        assert (result.returncode, result.stderr) == (0, ""), result
        assert result.json() == {
            "hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": _one(sender.address, "rebuild the docs"),
            },
        }
        assert pane.waiting() == []
        # the mail went with that read: the next event finds none and prints nothing
        again = pane.mail("claude", {"hook_event_name": "UserPromptSubmit", "prompt": "go on"})
        assert (again.returncode, again.stdout, again.stderr) == (0, "", "")
    finally:
        sender.close()


def test_a_stop_keeps_the_turn_going_with_every_message_as_its_reason(pane):
    pane.send("first\n")
    pane.send("second")
    result = pane.mail("claude", {"hook_event_name": "Stop"})
    assert (result.returncode, result.stderr) == (0, ""), result
    assert result.json() == {
        "decision": "block",
        "reason": (
            "ngterm mail: 2 messages arrived in this pane's mailbox (sent with `ngtermctl msg send`).\n\n"
            "Message 1 of 2, from outside ngterm:\nfirst\n\n"
            "Message 2 of 2, from outside ngterm:\nsecond"
        ),
    }
    assert pane.waiting() == []


@pytest.mark.parametrize(
    ("payload", "entrypoint"),
    [
        pytest.param({"hook_event_name": "SessionStart"}, "cli", id="an event that hands nothing over"),
        pytest.param({"hook_event_name": "Stop", "agent_id": "a1"}, "cli", id="a subagent's event"),
        pytest.param({"hook_event_name": "Stop"}, "sdk-cli", id="a claude -p worker"),
        pytest.param({"hook_event_name": "Stop"}, None, id="no entry point"),
        pytest.param({}, "cli", id="no event"),
    ],
)
def test_a_claude_that_is_not_the_panes_agent_takes_nothing(pane, payload, entrypoint):
    pane.send("for the agent")
    result = pane.mail("claude", payload, env=pane.env(entrypoint=entrypoint))
    assert (result.returncode, result.stdout, result.stderr) == (0, "", "")
    assert pane.waiting() == ["for the agent"]


def test_a_hook_outside_a_pane_takes_nothing(pane):
    pane.send("for the agent")
    result = pane.mail("claude", {"hook_event_name": "Stop"}, env=pane.env(in_pane=False))
    assert (result.returncode, result.stdout, result.stderr) == (0, "", "")
    assert pane.waiting() == ["for the agent"]


def _rollout(directory: Path, source) -> Path:
    path = directory / "rollout.jsonl"
    meta = {"type": "session_meta", "payload": {"id": "s1", "source": source}}
    path.write_text(json.dumps(meta) + "\n" + json.dumps({"type": "event_msg"}) + "\n", encoding="utf-8")
    return path


def test_codexs_tui_takes_the_mail(pane, tmp_path):
    pane.send("for codex")
    payload = {"hook_event_name": "Stop", "transcript_path": str(_rollout(tmp_path, "cli"))}
    result = pane.mail("codex", payload)
    assert (result.returncode, result.stderr) == (0, ""), result
    assert result.json()["reason"].endswith("Message 1 of 1, from outside ngterm:\nfor codex")
    assert pane.waiting() == []


@pytest.mark.parametrize(
    "source",
    [
        pytest.param("exec", id="codex exec"),
        pytest.param("vscode", id="an app-server client"),
        pytest.param({"subagent": "review"}, id="a subagent"),
        pytest.param(None, id="no readable rollout"),
    ],
)
def test_a_codex_run_not_created_by_its_tui_takes_nothing(pane, tmp_path, source):
    pane.send("for codex")
    rollout = _rollout(tmp_path, source) if source is not None else tmp_path / "missing.jsonl"
    result = pane.mail("codex", {"hook_event_name": "Stop", "transcript_path": str(rollout)})
    assert (result.returncode, result.stdout, result.stderr) == (0, "", "")
    assert pane.waiting() == ["for codex"]


def test_a_read_the_app_refuses_fails_the_hook(pane):
    env = pane.env(in_pane=False)
    result = pane.mail("claude", {"hook_event_name": "Stop"}, env=env, extra=("--as", f"{pane.sid}:no-such-pane"))
    assert result.returncode == 1 and result.stdout == "" and result.stderr.startswith("Error: "), result


def test_a_read_that_does_not_confirm_its_removal_hands_nothing_over(pane):
    """An app that ignored the ack (an older one) would leave the mail queued: the hook hands none of it over."""
    path = pane.cli.instance.root / f"m{uuid.uuid4().hex[:6]}.sock"
    server = transport.Listener(path)
    message = {"id": str(uuid.uuid4()), "to": "S:P", "ts": 1, "body": "must not reach the agent"}
    requests = []

    def serve():
        with server.accept() as connection:
            line = b""
            while not line.endswith(b"\n"):
                chunk = connection.recv(4096)
                if not chunk:
                    return
                line += chunk
            requests.append(json.loads(line))
            reply = {"ok": True, "result": {"messages": [message], "remaining": 0}}
            connection.sendall(json.dumps(reply).encode() + b"\n")

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        result = pane.cli.local(
            "agent", "mail", "claude", "--as", "S:P", "--socket", str(path),
            env=pane.env(in_pane=False), input=json.dumps({"hook_event_name": "UserPromptSubmit", "prompt": "go on"}),
        )
        expected = "Error: the app did not confirm which messages it removed\n"
        assert (result.returncode, result.stdout, result.stderr) == (1, "", expected)
    finally:
        server.close()
        ended = clock.join(thread, 5)
    assert ended
    assert requests == [{"cmd": "msg.read", "args": {"identity": "S:P", "ack": True}}]


def test_a_payload_that_is_not_json_fails_the_hook(pane):
    result = pane.cli.local(
        "agent", "mail", "claude", "--socket", str(pane.cli.instance.socket), env=pane.env(), input="not json",
    )
    assert result.returncode == 1 and result.stdout == "", result
    assert result.stderr.startswith("Error: the hook payload is not JSON: "), result


def test_codex_has_no_waiter(pane):
    result = pane.mail("codex", {"hook_event_name": "Stop"}, extra=("--wait",))
    assert result.returncode == 64 and result.stdout == "", result
    assert "--wait is Claude Code's asyncRewake hook: codex has no way to be woken" in result.stderr


def test_a_waiter_wakes_the_agent_with_its_mail_and_marks_it_active(pane, ctl):
    assert_ok(ctl.request("session.status", pane.sid, status="completed"))
    waiter = pane.waiter()
    try:
        pane.send("wake up")
        result = waiter.finish(timeout=WAITER_TIMEOUT)
    finally:
        waiter.close()
    assert (result.returncode, result.stdout, result.stderr) == (2, "", _one_outside("wake up") + "\n"), result
    assert pane.waiting() == []
    ctl.wait_tree(lambda tree: find_session(tree, pane.sid).get("status") == "active")


def _one_outside(body: str) -> str:
    return (
        "ngterm mail: a message arrived in this pane's mailbox (sent with `ngtermctl msg send`).\n\n"
        f"Message 1 of 1, from outside ngterm:\n{body}"
    )


def _claimed_by(claim: Path, waiter: CliProcess) -> bool:
    """Whether `waiter` holds the claim: the file names its pid (the claim may not be written yet)."""
    try:
        return claim.read_text(encoding="utf-8").startswith(f"{waiter.process.pid}-")
    except FileNotFoundError:
        return False


def _claim(pane: Pane) -> Path:
    stem = "".join(c if c.isascii() and (c.isalnum() or c == "-") else "_" for c in pane.address)
    return Path(pane.cli.instance.socket).parent / "agent-mail" / f"{stem}.waiter"


def test_a_newer_waiter_supersedes_the_older_one(pane):
    older = pane.waiter()
    newer = None
    try:
        claim = _claim(pane)
        wait_until(lambda: _claimed_by(claim, older))
        newer = pane.waiter()
        wait_until(lambda: _claimed_by(claim, newer))
        superseded = older.finish(timeout=WAITER_TIMEOUT)
        assert (superseded.returncode, superseded.stdout, superseded.stderr) == (0, "", ""), superseded
        pane.send("for the newest")
        woken = newer.finish(timeout=WAITER_TIMEOUT)
        assert (woken.returncode, woken.stderr) == (2, _one_outside("for the newest") + "\n"), woken
        # the waiter that took the mail leaves no claim behind
        assert not claim.exists()
    finally:
        older.close()
        if newer is not None:
            newer.close()


def test_a_waiter_ends_quietly_once_its_pane_is_gone(cli, ctl):
    pane = Pane(cli, ctl)
    waiter = pane.waiter()
    try:
        wait_until(_claim(pane).exists)
        pane.close()
        result = waiter.finish(timeout=WAITER_TIMEOUT)
    finally:
        waiter.close()
    assert (result.returncode, result.stdout, result.stderr) == (0, "", ""), result


def _pi_waiter(pane: Pane, *extra: str, env: dict[str, str] | None = None) -> CliProcess:
    argv = [str(pane.cli.ctl_path), "agent", "mail", "pi", "--wait", *extra, "--socket", str(pane.cli.instance.socket)]
    return CliProcess(argv, pane.env(entrypoint=None) if env is None else env, pane.cli.instance.home, None, False,
                      pane.cli.program)


def test_pis_waiter_hands_the_mail_over_and_keeps_it_until_the_ack(pane, ctl):
    """Pi's extension reads with `--wait` and removes the mail with `--ack` only when a model of Pi
    answers the message."""
    sender = Pane(pane.cli, ctl)
    try:
        waiter = _pi_waiter(pane)
        try:
            pane.send("review the patch", sender=sender.address)
            result = waiter.finish(timeout=WAITER_TIMEOUT)
        finally:
            waiter.close()
        assert (result.returncode, result.stderr) == (0, ""), result
        delivery = json.loads(result.stdout)
        assert delivery["text"] == _one(sender.address, "review the patch")
        assert len(delivery["ids"]) == 1
        # No model has answered it yet: a stop or a refusal here must not lose it
        assert pane.waiting() == ["review the patch"]
        acked = pane.cli.local(
            "agent", "mail", "pi", "--ack", *delivery["ids"], "--socket", str(pane.cli.instance.socket),
            env=pane.env(entrypoint=None),
        )
        assert (acked.returncode, acked.stdout, acked.stderr) == (0, "", ""), acked
        assert pane.waiting() == []
        # a second ack of the same id, as after a reload of Pi, is no error
        again = pane.cli.local(
            "agent", "mail", "pi", "--ack", *delivery["ids"], "--socket", str(pane.cli.instance.socket),
            env=pane.env(entrypoint=None),
        )
        assert (again.returncode, again.stdout, again.stderr) == (0, "", ""), again
    finally:
        sender.close()


def test_pis_waiter_hands_over_every_waiting_message_at_once(pane):
    pane.send("first")
    pane.send("second")
    waiter = _pi_waiter(pane)
    try:
        result = waiter.finish(timeout=WAITER_TIMEOUT)
    finally:
        waiter.close()
    assert (result.returncode, result.stderr) == (0, ""), result
    delivery = json.loads(result.stdout)
    assert len(delivery["ids"]) == 2
    assert delivery["text"] == (
        "ngterm mail: 2 messages arrived in this pane's mailbox (sent with `ngtermctl msg send`).\n\n"
        "Message 1 of 2, from outside ngterm:\nfirst\n\n"
        "Message 2 of 2, from outside ngterm:\nsecond"
    )
    assert pane.waiting() == ["first", "second"]


def test_pis_waiter_leaves_out_the_messages_that_pi_has(pane):
    # a full batch: the app leaves the held messages out before it limits the batch
    recorded = [f"recorded {number}" for number in range(MAX_BATCH)]
    for body in recorded:
        pane.send(body)
    held = json.loads(_finished(_pi_waiter(pane)).stdout)["ids"]
    assert len(held) == MAX_BATCH
    waiter = _pi_waiter(pane, "--except", *held)
    wait_until(lambda: _claimed_by(_claim(pane), waiter))
    pane.send("new")
    delivery = json.loads(_finished(waiter).stdout)
    assert delivery["text"] == _one_outside("new")
    assert set(delivery["ids"]).isdisjoint(held)
    acked = pane.cli("msg", "ack", *delivery["ids"], "--as", pane.address)
    assert acked.returncode == 0, acked
    assert pane.waiting() == recorded


def _finished(waiter: CliProcess):
    try:
        result = waiter.finish(timeout=WAITER_TIMEOUT)
    finally:
        waiter.close()
    assert (result.returncode, result.stderr) == (0, ""), result
    return result


def test_pis_waiter_ends_quietly_when_its_pi_ends(pane, ctl):
    other = Pane(pane.cli, ctl)
    # a stand-in for Pi: a process of the suite's own that runs until the suite stops it
    pi = other.waiter()
    waiter = _pi_waiter(pane, "--agent-pid", str(pi.process.pid))
    try:
        wait_until(_claim(pane).exists)
        pi.close()
        result = waiter.finish(timeout=WAITER_TIMEOUT)
    finally:
        waiter.close()
        pi.close()
        other.close()
    assert (result.returncode, result.stdout, result.stderr) == (0, "", ""), result
    assert not _claim(pane).exists()
    pane.send("after the end")
    assert pane.waiting() == ["after the end"]


def test_pis_waiter_outside_a_pane_takes_nothing(pane):
    pane.send("for the agent")
    waiter = _pi_waiter(pane, env=pane.env(entrypoint=None, in_pane=False))
    try:
        result = waiter.finish(timeout=WAITER_TIMEOUT)
    finally:
        waiter.close()
    assert (result.returncode, result.stdout, result.stderr) == (0, "", ""), result
    assert pane.waiting() == ["for the agent"]


@pytest.mark.parametrize(
    ("extra", "error"),
    [
        pytest.param((), "pi takes mail with --wait or --ack", id="no mode"),
        pytest.param(("--wait", "--ack", "x"), "--wait and --ack cannot be used together", id="both modes"),
    ],
)
def test_pi_mail_needs_one_mode(pane, extra, error):
    result = pane.cli.local(
        "agent", "mail", "pi", *extra, "--socket", str(pane.cli.instance.socket), env=pane.env(entrypoint=None),
    )
    assert result.returncode == 64 and result.stdout == "", result
    assert error in result.stderr, result


def test_the_ack_is_for_pi_only(pane):
    pane.send("for claude")
    result = pane.mail("claude", {"hook_event_name": "Stop"}, extra=("--ack", "x"))
    assert result.returncode == 64 and result.stdout == "", result
    assert "--ack, --agent-pid and --except are for pi only" in result.stderr, result
    assert pane.waiting() == ["for claude"]


class StubModel(BaseHTTPRequestHandler):
    """An OpenAI chat endpoint: a prompt that says SLOW gets a long tool call, any other request a short answer."""

    def do_POST(self) -> None:
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = [(m["role"], _text(m.get("content"))) for m in request["messages"] if m["role"] != "system"]
        self.server.requests.append(messages)
        role, text = messages[-1]
        if role == "user" and "SLOW" in text:
            call = {"name": "bash", "arguments": json.dumps({"command": self.server.tool})}
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": "call", "type": "function", "function": call}]}
            reason = "tool_calls"
        else:
            delta, reason = {"role": "assistant", "content": "stub answer"}, "stop"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for choice in ({"delta": delta}, {"delta": {}, "finish_reason": reason}):
            chunk = {"id": "c", "object": "chat.completion.chunk", "created": 0, "model": "stub",
                     "choices": [{"index": 0, **choice}]}
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def log_message(self, *_args) -> None:
        pass


def _text(content) -> str:
    return content if isinstance(content, str) else "".join(part.get("text", "") for part in content or [])


class RealPi:
    """The `pi` on PATH in a pane, with a home of the test's own that holds the installed extension."""

    def __init__(self, pane: Pane, root: Path, program: str, port: int) -> None:
        self.pane = pane
        self.home = root / "home"
        agent = self.home / ".pi" / "agent"
        agent.mkdir(parents=True)
        model = {"baseUrl": f"http://127.0.0.1:{port}/v1", "api": "openai-completions", "apiKey": "stub",
                 "models": [{"id": "stub"}]}
        (agent / "models.json").write_text(json.dumps({"providers": {"stub": model}}), encoding="utf-8")
        (agent / "settings.json").write_text(json.dumps({"defaultProvider": "stub", "defaultModel": "stub"}),
                                             encoding="utf-8")
        self._install()
        assert "ngterm-agent-mail" in (agent / "extensions" / "ngterm-status.ts").read_text(encoding="utf-8")
        work = root / "work"
        work.mkdir()
        self.start_script = root / "start-pi"
        self.start_script.write_text(
            f"cd {shlex.quote(str(work))}\n"
            f"export HOME={shlex.quote(str(self.home))} PATH={shlex.quote(os.environ['PATH'])} PI_OFFLINE=1\n"
            f"export NGTERMCTL={shlex.quote(str(pane.cli.ctl_path))}\n"
            "unset XDG_CONFIG_HOME PI_CODING_AGENT_DIR\n"
            f'{shlex.quote(program)} "$@"\n'
            "echo PI''-ENDED\n",
            encoding="utf-8",
        )

    def _install(self) -> None:
        ctl = Path(self.pane.cli.ctl_path)
        env = dict(self.pane.cli.instance.env, HOME=str(self.home), XDG_CONFIG_HOME=str(self.home / ".config"))
        process = CliProcess([str(ctl.with_name("ngterm-headless" + ctl.suffix)), "--install-agent-hooks"], env,
                             self.pane.cli.instance.home, None, False, self.pane.cli.program)
        try:
            done = process.finish(timeout=PI_TIMEOUT)
        finally:
            process.close()
        assert done.returncode == 0, done

    def type(self, text: str) -> None:
        assert_ok(self.pane.ctl.request("session.type", self.pane.sid, text=text))

    def screen(self) -> str:
        return assert_ok(self.pane.ctl.request("session.text", self.pane.sid))["text"]

    def start(self, *args: str) -> None:
        """Starts Pi and returns when its waiter reads the mailbox, which is after its editor takes text."""
        # The waiter of a Pi that quit leaves its claim file.
        _claim(self.pane).unlink(missing_ok=True)
        self.type(shlex.join(["sh", str(self.start_script), *args]) + "\n")
        wait_until(_claim(self.pane).exists, timeout=PI_TIMEOUT)

    def waiter_pid(self) -> int:
        """The process that the claim names, when the claim is written."""
        claim = _claim(self.pane)
        wait_until(lambda: claim.exists() and "-" in claim.read_text(encoding="utf-8"), timeout=PI_TIMEOUT)
        return int(claim.read_text(encoding="utf-8").split("-")[0])

    def quit(self) -> None:
        self.type("/quit\n")
        wait_until(lambda: "PI-ENDED" in self.screen(), timeout=PI_TIMEOUT)
        self.type("clear\n")
        wait_until(lambda: "PI-ENDED" not in self.screen(), timeout=PI_TIMEOUT)


@pytest.fixture
def stub_model():
    with loopback.serve(StubModel) as server:
        server.requests = []
        server.tool = f"sleep {PI_TIMEOUT:.0f}"
        yield server


def _pi_with_mail_in_a_turn(pane: Pane, root: Path, model) -> RealPi:
    """A Pi whose turn runs `model.tool` and holds mail. With the default tool, Pi records the mail only after the abort
    of that turn."""
    pi = RealPi(pane, root, PI, model.server_port)
    pi.start()
    pi.type("SLOW: run the tool\n")
    wait_until(lambda: model.requests, timeout=PI_TIMEOUT)
    pane.send("held mail")
    # Pi shows the first line of a steer in its queue
    wait_until(lambda: "ngterm mail:" in pi.screen(), timeout=PI_TIMEOUT)
    assert len(model.requests) == 1
    return pi


def _settle() -> None:
    settled = clock.monotonic() + PI_SETTLE
    wait_until(lambda: clock.monotonic() >= settled)


def _copies(messages: list[tuple[str, str]]) -> int:
    return sum(text.count("held mail") for role, text in messages if role == "user")


def _pin(pane: Pane) -> str | None:
    return find_session(pane.ctl.tree(), pane.sid).get("restoreCommand")


def _pinned_file(pane: Pane, other_than: str | None = None, flags: str = "") -> str:
    """The session file that the pane is pinned to with `flags`, once that is not `other_than`. The start script sets
    PI_OFFLINE, which each pin repeats as its flag."""
    flags += " --offline"

    def file() -> str | None:
        words = shlex.split(_pin(pane) or "")
        return words[2] if words[:2] == ["pi", "--session"] and words[2] != other_than else None

    wait_until(file, timeout=PI_TIMEOUT)
    assert _pin(pane) == f"pi --session '{file()}'{flags} || pi{flags}"
    return file()


def _transcript(pane: Pane) -> str | None:
    response = pane.ctl.request("agent.get", pane.sid, pane="left")
    if not response.ok:
        return None
    record = assert_ok(response)["agent"]
    assert record["agent"] == "pi", record
    return record["transcriptPath"]


@pytest.mark.requires("posix-shell", reason="the pane's shell starts pi")
class TestRealPiSession:
    """The pane's restore pin and agent record follow the session of the Pi in it."""

    # Not a skip, as for TestRealPi.
    __test__ = PI is not None

    def test_the_pin_and_the_record_follow_the_session_until_the_user_quits(self, pane, tmp_path, stub_model):
        pi = RealPi(pane, tmp_path, PI, stub_model.server_port)
        pi.start()
        first = _pinned_file(pane)
        wait_until(lambda: _transcript(pane) == first, timeout=PI_TIMEOUT)
        pi.type("remember this\n")
        wait_until(lambda: Path(first).exists(), timeout=PI_TIMEOUT)
        wait_until(lambda: "stub answer" in pi.screen(), timeout=PI_TIMEOUT)
        pi.type("/new\n")
        second = _pinned_file(pane, other_than=first)
        wait_until(lambda: _transcript(pane) == second, timeout=PI_TIMEOUT)

        # A signal ends Pi in a turn, as the close of its terminal does: the pin stays.
        stub_model.tool = "kill -HUP $PPID; sleep 60"
        pi.type("SLOW: end\n")
        wait_until(lambda: "PI-ENDED" in pi.screen(), timeout=PI_TIMEOUT)
        _settle()
        assert _pinned_file(pane) == second

        pi.type("clear\n")
        wait_until(lambda: "PI-ENDED" not in pi.screen(), timeout=PI_TIMEOUT)
        pi.start("--session", first, "--no-tools")
        assert _pinned_file(pane, other_than=second, flags=" --no-tools") == first
        sent = len(stub_model.requests)
        pi.type("and now\n")
        wait_until(lambda: len(stub_model.requests) > sent, timeout=PI_TIMEOUT)
        users = [text for role, text in stub_model.requests[-1] if role == "user"]
        assert users == ["remember this", "and now"]
        pi.quit()
        wait_until(lambda: _pin(pane) is None, timeout=PI_TIMEOUT)


@pytest.mark.requires("posix-shell", reason="the pane's shell starts pi")
class TestRealPi:
    """Mail that wakes an idle Pi or goes into its turn, and mail that Pi records after the abort of a turn, so that no
    model answers it in that session."""

    # Not a skip: CI has no pi, and `--must-pass agent-chat` fails a run for each skipped test of this module.
    __test__ = PI is not None

    def test_mail_wakes_an_idle_pi_one_time(self, pane, ctl, tmp_path, stub_model):
        sender = Pane(pane.cli, ctl)
        try:
            pi = RealPi(pane, tmp_path, PI, stub_model.server_port)
            pi.start()
            pane.send("wake up", sender=sender.address)
            wait_until(lambda: stub_model.requests, timeout=PI_TIMEOUT)
            assert stub_model.requests[0] == [("user", _one(sender.address, "wake up"))]
            wait_until(lambda: pane.waiting() == [], timeout=PI_TIMEOUT)
            _settle()
            assert len(stub_model.requests) == 1
            waiter = pi.waiter_pid()
            assert adopted_process.alive(waiter)
            pi.quit()
            wait_until(lambda: not adopted_process.alive(waiter), timeout=PI_TIMEOUT)
        finally:
            sender.close()

    def test_mail_goes_into_the_turn_of_pi_after_the_tool_call(self, pane, tmp_path, stub_model):
        gate = tmp_path / "gate"
        stub_model.tool = f"until [ -e {shlex.quote(str(gate))} ]; do sleep 0.1; done; echo tool ended"
        pi = _pi_with_mail_in_a_turn(pane, tmp_path, stub_model)
        assert pane.waiting() == ["held mail"]
        gate.touch()
        wait_until(lambda: len(stub_model.requests) > 1, timeout=PI_TIMEOUT)
        tool, mail = stub_model.requests[1][-2:]
        assert (tool[0], tool[1].strip()) == ("tool", "tool ended")
        assert mail == ("user", _one_outside("held mail"))
        assert _copies(stub_model.requests[1]) == 1
        wait_until(lambda: pane.waiting() == [], timeout=PI_TIMEOUT)
        pi.type("go on\n")
        wait_until(lambda: len(stub_model.requests) > 2, timeout=PI_TIMEOUT)
        assert _copies(stub_model.requests[2]) == 1
        pi.quit()

    @pytest.mark.parametrize("args", [("-p",), ("--mode", "json")], ids=["print", "json"])
    def test_a_pi_that_is_not_interactive_takes_no_mail(self, pane, tmp_path, stub_model, args):
        gate = tmp_path / "gate"
        stub_model.tool = f"until [ -e {shlex.quote(str(gate))} ]; do sleep 0.1; done"
        pi = RealPi(pane, tmp_path, PI, stub_model.server_port)
        pi.type(shlex.join(["sh", str(pi.start_script), *args, "SLOW: run the tool"]) + "\n")
        wait_until(lambda: stub_model.requests, timeout=PI_TIMEOUT)
        _settle()
        # A waiter that takes mail removes its claim file, so the mailbox is empty until this check.
        assert not _claim(pane).exists()
        pane.send("for the interactive pi")
        _settle()
        gate.touch()
        wait_until(lambda: "PI-ENDED" in pi.screen(), timeout=PI_TIMEOUT)
        assert len(stub_model.requests) == 2
        assert all("ngterm mail:" not in text for request in stub_model.requests for _, text in request)
        assert pane.waiting() == ["for the interactive pi"]

    def test_a_new_session_of_pi_gets_the_mail_that_no_model_answered(self, pane, tmp_path, stub_model):
        pi = _pi_with_mail_in_a_turn(pane, tmp_path, stub_model)
        pi.type("/new\n")
        wait_until(lambda: len(stub_model.requests) > 1, timeout=PI_TIMEOUT)
        assert stub_model.requests[1] == [("user", _one_outside("held mail"))]
        wait_until(lambda: pane.waiting() == [], timeout=PI_TIMEOUT)
        pi.type("go on\n")
        wait_until(lambda: len(stub_model.requests) > 2, timeout=PI_TIMEOUT)
        assert _copies(stub_model.requests[2]) == 1
        pi.quit()

    def test_a_pi_that_continues_its_session_has_the_unanswered_mail_one_time(self, pane, tmp_path, stub_model):
        pi = _pi_with_mail_in_a_turn(pane, tmp_path, stub_model)
        pi.quit()
        assert pane.waiting() == ["held mail"]
        pi.start("-c")
        pi.type("go on\n")
        wait_until(lambda: len(stub_model.requests) > 1, timeout=PI_TIMEOUT)
        assert _copies(stub_model.requests[1]) == 1
        assert stub_model.requests[1][-1] == ("user", "go on")
        wait_until(lambda: pane.waiting() == [], timeout=PI_TIMEOUT)
        assert len(stub_model.requests) == 2
        pi.quit()

    def test_mail_that_the_user_selects_in_the_tree_waits_in_the_editor(self, pane, tmp_path, stub_model):
        pi = _pi_with_mail_in_a_turn(pane, tmp_path, stub_model)
        pi.quit()
        pi.start("-c")
        pi.type("/tree\n")
        wait_until(lambda: "Session Tree" in pi.screen(), timeout=PI_TIMEOUT)
        pi.type("\x1b[A")
        pi.type("\n")
        wait_until(lambda: "Summarize branch?" in pi.screen(), timeout=PI_TIMEOUT)
        pi.type("\n")
        wait_until(lambda: "Navigated to selected point" in pi.screen(), timeout=PI_TIMEOUT)
        _settle()
        assert len(stub_model.requests) == 1
        pi.type("\n")
        wait_until(lambda: len(stub_model.requests) > 1, timeout=PI_TIMEOUT)
        assert _copies(stub_model.requests[1]) == 1
        wait_until(lambda: pane.waiting() == [], timeout=PI_TIMEOUT)
        assert len(stub_model.requests) == 2
        pi.quit()

    def test_a_pi_that_starts_a_fresh_session_gets_the_unanswered_mail(self, pane, tmp_path, stub_model):
        pi = _pi_with_mail_in_a_turn(pane, tmp_path, stub_model)
        pi.quit()
        pi.start()
        wait_until(lambda: len(stub_model.requests) > 1, timeout=PI_TIMEOUT)
        assert stub_model.requests[1] == [("user", _one_outside("held mail"))]
        wait_until(lambda: pane.waiting() == [], timeout=PI_TIMEOUT)
        pi.quit()
