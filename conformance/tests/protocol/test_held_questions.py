"""An agent's question held for a paired phone (upstream's #1179 and #1197): `ask.agent` holds it while nobody can
answer it in its terminal, the phone's list gets it over the catalog stream, and `question.answer` answers it. The
question goes back to the terminal when the phone opens the pane, when a viewer hands it back, and when no phone is
paired.

The host is `ngterm-headless`, where nobody is at the machine: a desktop holds a question only after minutes with no
input. Its keys file is the test's own (`agterm_conformance.phone_host`)."""

import json
from pathlib import Path

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.phone_host import PhoneFiles
from agterm_conformance.piped_process import PipedProcess
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import headless_program, launch_headless, relaunch_headless
from agterm_conformance.wait import wait_frame, wait_until

pytestmark = [
    pytest.mark.requires("phone-fixture", reason="upstream's release build reads the keys file of the account"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
]

PHONE = (
    b"restrict,pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El "
    b"ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n"
)
BUTTONS = [{"id": "agent", "label": "In Claude"}, {"id": "send", "label": "Send"}]
CHOICES = [{"id": "0", "label": "Mac"}, {"id": "1", "label": "Linux"}]
# the host checks a held question again every 2 seconds
SWEEP = 20.0


class Host:
    """A headless host, its keys file and one session."""

    def __init__(self, adapter, program: Path, directory: Path) -> None:
        self.adapter = adapter
        self.instance = launch_headless(adapter, program, ssh_home=directory)
        self.ctl = Ctl(self.instance)
        self.cli = Cli(adapter.ctl_path, self.instance, adapter.ctl_name)
        self.files = PhoneFiles(self.cli, directory)
        self.files.write(PHONE)
        self.sid = assert_ok(self.ctl.request("session.new"))["id"]
        # an agent asks from inside its pane, so the pane's own client is attached by then
        tree = self.ctl.wait_own_lead(self.sid, "left")
        (self.pane,) = [node["paneID"] for node in find_session(tree, self.sid)["surfaces"] if node["kind"] == "left"]

    def relaunch(self):
        self.instance.process.terminate()
        clock.wait_process(self.instance.process, SWEEP)
        self.instance = relaunch_headless(self.adapter, self.instance, headless_program(self.adapter))
        self.ctl = Ctl(self.instance)

    def ask(self, **changes):
        args = {"title": "Where?", "buttons": BUTTONS, "defaultButton": "send", "cancelButton": "agent",
                "choices": CHOICES, "paneID": self.pane, "timeout": 60, **changes}
        return self.ctl.request("ask.agent", self.sid, **args)

    def result(self, question):
        return assert_ok(self.ctl.request("ask.result", question))["ask"]

    def handed_back(self, question):
        """Polls as the hook does until the question ends, and holds that no phone answered it."""
        wait_until(lambda: self.result(question)["result"] != "pending", timeout=SWEEP)
        assert self.result(question)["result"] == "cancelled"

    def shown(self):
        """The question that a phone's list shows for the session; `None` without one."""
        with self.ctl.stream("catalog.subscribe") as stream:
            stream.send({"kind": "hello", "hello": {"version": 1, "activity": True}})
            return _row(stream, "snapshot", self.sid).get("question")

    def hook(self, *questions, call=None, env=None):
        """Claude Code's hook in the pane, as it runs before an `AskUserQuestion` call with `questions`. `call` and
        `env` add to its payload and its environment."""
        env = {**self.files.env, "NGTERM_SESSION_ID": self.sid, "NGTERM_PANE_ID": self.pane, **(env or {})}
        call = {"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion",
                "tool_input": {"questions": questions}, **(call or {})}
        hook = PipedProcess(self.cli.argv("agent-question"), env)
        hook.send(json.dumps(call).encode())
        hook.process.stdin.close()
        return hook

    def reply(self, title, button, **answer):
        """Waits until the phone's list shows the question `title`, and answers it as the phone does."""
        def asked():
            question = self.shown()
            assert question and question["ask"]["title"] == title, question
            return question["ask"]

        ask = wait_until(asked, timeout=SWEEP)
        sent = self.cli("question", "answer", "--pane-id", self.pane,
                        input=json.dumps({"id": ask["id"], "owner": 0, "button": button, **answer}))
        assert (sent.returncode, sent.stderr) == (0, ""), sent
        return ask


@pytest.fixture
def host(adapter, tmp_path):
    program = headless_program(adapter)
    if program is None:
        pytest.skip("the stage has no ngterm-headless")
    host = Host(adapter, program, tmp_path)
    try:
        yield host
    finally:
        adapter.stop(host.instance)


def _row(stream, kind, sid):
    """The session in the next catalog frame of `kind`."""
    frame = wait_frame(stream.read, kind, lambda _: stream.send({"kind": "ack"}))
    if kind == "session.changed":
        assert frame["session"]["id"] == sid, frame
        return frame["session"]
    rows = [row for workspace in frame["snapshot"]["workspaces"] for row in workspace["sessions"]]
    (row,) = [row for row in rows if row["id"] == sid]
    return row


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "question.answer", "catalog.subscribe", "field:result.token",
                    streams=("catalog.subscribe",))
def test_the_phone_list_gets_a_held_question_and_its_answer_reaches_the_agent(host):
    with host.ctl.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1, "activity": True}})
        assert "question" not in _row(stream, "snapshot", host.sid)
        opened = assert_ok(host.ask())
        shown = _row(stream, "session.changed", host.sid)["question"]
        assert (shown["pane"], shown["ask"]["id"], shown["ask"]["title"]) == (host.pane, opened["id"], "Where?"), shown
        assert [choice["label"] for choice in shown["ask"]["choices"]["choices"]] == ["Mac", "Linux"], shown
        assert host.result(opened["id"]) == {"result": "pending"}

        second = host.ask()
        assert_error(second, "not presented")
        unfit = host.ctl.request("question.answer", paneID=host.pane, question=opened["id"], button="send",
                                 selected=["7"])
        assert_error(unfit, "answer does not fit the question")
        assert_ok(host.ctl.request("question.answer", paneID=host.pane, question=opened["id"], button="send",
                                   selected=["1"]))
        assert "question" not in _row(stream, "session.changed", host.sid)
        answer = host.result(opened["id"])
        assert (answer["result"], answer["id"], answer["selected"]) == ("answered", "send", ["1"]), answer
        late = host.ctl.request("question.answer", paneID=host.pane, question=opened["id"], button="send",
                                selected=["1"])
        assert_error(late, "question ended")

    # the token of an answer is the way to the next question of the same call
    assert_error(host.ask(token="unknown"), "not presented")
    assert_ok(host.ask(token=opened["token"]))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "question.presence", "cli:question presence")
def test_a_phone_that_opens_the_pane_hands_the_question_back_until_it_closes_it(host):
    presence = ["question", "presence", "--pane-id", host.pane, "--viewer", "phone-1"]
    question = assert_ok(host.ask())["id"]
    assert host.cli(*presence).returncode == 0
    host.handed_back(question)
    assert_error(host.ask(), "not presented")
    assert host.cli(*presence, "--close").returncode == 0
    assert_ok(host.ask())


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent")
def test_no_question_is_held_without_a_paired_phone_and_the_last_one_that_goes_hands_it_back(host):
    question = assert_ok(host.ask())["id"]
    assert host.files.phone("remove", "Pocket").returncode == 0
    host.handed_back(question)
    assert_error(host.ask(), "not presented")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "live.present", streams=("live.present",))
def test_a_viewer_learns_which_pane_holds_a_question_and_hands_it_back(host):
    with host.ctl.stream(host.ctl.vocabulary.command("live.present"), host.sid) as stream:
        assert stream.reply.ok, stream.reply.raw
        kinds = ["status", "context", "layout", "question.held", "question.handback"]
        stream.send({"kind": "hello", "gen": 0, "rev": 0,
                     "hello": {"version": 1, "kinds": kinds, "mode": "mirror"}})
        gen = wait_frame(stream.read, "hello", stream.send)["gen"]
        wait_frame(stream.read, "snapshot", stream.send)
        question = assert_ok(host.ask())["id"]
        assert wait_frame(stream.read, "question.held", stream.send)["held"] == {"panes": [host.pane]}
        stream.send({"kind": "question.handback", "gen": gen, "rev": 1, "handback": {"pane": host.pane}})
        assert wait_frame(stream.read, "question.held", stream.send)["held"] == {"panes": []}
        host.handed_back(question)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "question.answer", "cli:question answer")
def test_claudes_hook_prints_the_answers_of_the_phone_after_a_review(host):
    where = {"question": "Where?", "header": "Host", "options": CHOICES, "multiSelect": False}
    checks = {"question": "Which checks?", "options": [{"label": "Unit", "description": "Fast"}, {"label": "E2E"}],
              "multiSelect": True}
    with host.hook(where, checks) as hook:
        host.reply("Where?", "next", selected=["1"])
        first = host.reply("Which checks?", "next", selected=[])
        again = wait_until(lambda: (ask := (host.shown() or {}).get("ask")) and ask["id"] != first["id"] and ask,
                           timeout=SWEEP)
        assert again["message"].endswith("Pick at least one, or choose In Claude."), again
        host.reply("Which checks?", "next", selected=["0", "1"], text="Smoke")
        review = host.reply("Send both answers?", "send")
        assert review["message"] == "Host: Linux\nWhich checks?: Unit, E2E, Smoke", review
        assert clock.wait_process(hook.process, SWEEP) == 0
    decision = json.loads(hook.output())["hookSpecificOutput"]
    assert decision["permissionDecision"] == "allow", decision
    assert decision["updatedInput"] == {
        "questions": [where, checks], "answers": {"Where?": "Linux", "Which checks?": "Unit, E2E, Smoke"},
    }


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "question.answer", "cli:question answer")
def test_claudes_hook_prints_nothing_for_a_question_that_the_phone_leaves_to_claude(host):
    with host.hook({"question": "Where?", "options": CHOICES}) as hook:
        host.reply("Where?", "agent")
        assert clock.wait_process(hook.process, SWEEP) == 0
    assert hook.output() == ""
    assert host.shown() is None


@pytest.mark.since("0.46.0")
@pytest.mark.requires("posix-command-line", reason="the stopped hook gets a SIGTERM")
@pytest.mark.covers("ask.agent", "ask.cancel")
def test_claudes_hook_takes_its_question_back_when_it_is_stopped(host):
    with host.hook({"question": "Where?", "options": CHOICES}) as hook:
        wait_until(host.shown, timeout=SWEEP)
        hook.process.terminate()
        assert clock.wait_process(hook.process, SWEEP) == 0
    assert hook.output() == ""
    wait_until(lambda: host.shown() is None, timeout=SWEEP)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent")
def test_a_question_ends_with_a_hook_that_was_killed(host):
    with host.hook({"question": "Where?", "options": CHOICES}) as hook:
        wait_until(host.shown, timeout=SWEEP)
        hook.process.kill()
    # nobody polls it now, so the host gives it up after 10 seconds
    wait_until(lambda: host.shown() is None, timeout=SWEEP)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "session.close", "session.restart")
@pytest.mark.parametrize("command", ["session.close", "session.restart"])
def test_a_question_ends_with_the_program_that_asked_and_its_hook_prints_nothing(host, command):
    args = {"paneID": host.pane, "command": "cat"} if command == "session.restart" else {}
    with host.hook({"question": "Where?", "options": CHOICES}) as hook:
        question = wait_until(host.shown, timeout=SWEEP)["ask"]["id"]
        assert_ok(host.ctl.request(command, host.sid, **args))
        assert clock.wait_process(hook.process, SWEEP) == 0
    assert hook.output() == ""
    late = host.ctl.request("question.answer", paneID=host.pane, question=question, button="send", selected=["1"])
    assert_error(late, "question ended")


@pytest.mark.since("0.46.0")
@pytest.mark.requires("posix-command-line", reason="a headless host is started again on POSIX only")
@pytest.mark.covers("ask.agent", "ask.result")
def test_a_question_ends_with_its_host_and_its_hook_prints_nothing(host):
    with host.hook({"question": "Where?", "options": CHOICES}) as hook:
        wait_until(host.shown, timeout=SWEEP)
        host.relaunch()
        assert clock.wait_process(hook.process, SWEEP) == 0
    assert hook.output() == ""
    assert host.shown() is None


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "question.answer")
def test_a_question_ends_at_its_deadline(host):
    question = assert_ok(host.ask(timeout=3))["id"]
    host.handed_back(question)
    late = host.ctl.request("question.answer", paneID=host.pane, question=question, button="send", selected=["1"])
    assert_error(late, "question ended")
    assert host.shown() is None


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent")
@pytest.mark.parametrize("call, env", [({"agent_id": "a1"}, {}), ({}, {"CLAUDE_JOB_DIR": "job"})],
                         ids=["subagent", "background-job"])
def test_a_subagent_and_a_background_job_ask_in_the_terminal(host, call, env):
    with host.hook({"question": "Where?", "options": CHOICES}, call=call, env=env) as hook:
        # a hook that held the question would wait for its answer
        assert clock.wait_process(hook.process, SWEEP) == 0
    assert hook.output() == ""


test_the_phone_list_gets_a_held_question_and_its_answer_reaches_the_agent_below_the_level = ported_ahead(
    test_the_phone_list_gets_a_held_question_and_its_answer_reaches_the_agent
)
test_a_phone_that_opens_the_pane_hands_the_question_back_until_it_closes_it_below_the_level = ported_ahead(
    test_a_phone_that_opens_the_pane_hands_the_question_back_until_it_closes_it
)
test_no_question_is_held_without_a_paired_phone_and_the_last_one_that_goes_hands_it_back_below_the_level = ported_ahead(
    test_no_question_is_held_without_a_paired_phone_and_the_last_one_that_goes_hands_it_back
)
test_a_viewer_learns_which_pane_holds_a_question_and_hands_it_back_below_the_level = ported_ahead(
    test_a_viewer_learns_which_pane_holds_a_question_and_hands_it_back
)
test_claudes_hook_prints_the_answers_of_the_phone_after_a_review_below_the_level = ported_ahead(
    test_claudes_hook_prints_the_answers_of_the_phone_after_a_review
)
test_claudes_hook_prints_nothing_for_a_question_that_the_phone_leaves_to_claude_below_the_level = ported_ahead(
    test_claudes_hook_prints_nothing_for_a_question_that_the_phone_leaves_to_claude
)
test_claudes_hook_takes_its_question_back_when_it_is_stopped_below_the_level = ported_ahead(
    test_claudes_hook_takes_its_question_back_when_it_is_stopped
)
test_a_question_ends_with_a_hook_that_was_killed_below_the_level = ported_ahead(
    test_a_question_ends_with_a_hook_that_was_killed
)
test_a_question_ends_with_the_program_that_asked_and_its_hook_prints_nothing_below_the_level = ported_ahead(
    test_a_question_ends_with_the_program_that_asked_and_its_hook_prints_nothing
)
test_a_question_ends_at_its_deadline_below_the_level = ported_ahead(
    test_a_question_ends_at_its_deadline
)
test_a_subagent_and_a_background_job_ask_in_the_terminal_below_the_level = ported_ahead(
    test_a_subagent_and_a_background_job_ask_in_the_terminal
)
test_a_question_ends_with_its_host_and_its_hook_prints_nothing_below_the_level = ported_ahead(
    test_a_question_ends_with_its_host_and_its_hook_prints_nothing
)
