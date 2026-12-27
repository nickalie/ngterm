"""`agent-question`, the hook that Claude Code runs before its `AskUserQuestion` tool (upstream's #1179,
`AgentQuestion.swift`): the asks that it sends to the app, and what it prints for each answer.

The app is a stand-in in this process, as a real desktop holds a question only while nobody uses it. The whole path
through a real host is in tests/protocol/test_held_questions.py and tests/ui/test_held_questions_ui.py."""

import json
import threading

import pytest
from agterm_conformance import clock, transport
from agterm_conformance.phone_host import PhoneFiles
from agterm_conformance.piped_process import PipedProcess
from agterm_conformance.ported_ahead import ported_ahead

pytestmark = [
    pytest.mark.requires("phone-fixture", reason="upstream's release build reads the keys file of the account"),
]

PHONE = (
    b"restrict,pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El "
    b"ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n"
)
SESSION, PANE = "11111111-2222-4333-8444-555555555555", "6F1F3F0E-4A3B-4C58-9D0E-0D6F3C1F2A10"
WHERE = {"question": "Where?", "header": "Host", "multiSelect": False,
         "options": [{"label": "Mac", "description": "Here"}, {"label": "Linux"}]}
CHECKS = {"question": "Which checks?", "multiSelect": True, "options": [{"label": "Unit"}, {"label": "E2E"}]}
ENDS = 20.0


def _answered(button, **answer):
    return {"result": "answered", "id": button, "label": button, "index": 1, **answer}


class StandInApp:
    """Holds each `ask.agent` and gives the next of `results` for it, after one `pending`; refuses an ask past them."""

    def __init__(self, path, results):
        self.requests = []
        self._path = path
        self._results = list(results)
        self._polls = 0
        self._server = transport.Listener(path)
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self):
        while True:
            try:
                connection = self._server.accept()
            except OSError:
                return
            with connection:
                data = b""
                while not data.endswith(b"\n") and (chunk := connection.recv(65536)):
                    data += chunk
                if data:
                    connection.sendall(json.dumps(self._answer(json.loads(data))).encode() + b"\n")

    def _answer(self, request):
        self.requests.append(request)
        command = request["cmd"]
        asked = len(self.sent("ask.agent"))
        if command == "ask.agent":
            self._polls = 0
            if asked > len(self._results):
                return {"ok": False, "error": "not presented"}
            return {"ok": True, "result": {"id": f"ask-{asked}", "token": "lead"}}
        if command == "ask.result":
            self._polls += 1
            result = {"result": "pending"} if self._polls == 1 else self._results[asked - 1]
            return {"ok": True, "result": {"ask": result}}
        return {"ok": True, "result": {}}

    def sent(self, command):
        return [request for request in self.requests if request["cmd"] == command]

    def close(self):
        self._server.close()
        self._thread.join(5)
        self._path.unlink(missing_ok=True)


@pytest.fixture
def ask(cli, tmp_path):
    """Runs the hook for a call with `questions` against an app that gives `results`: `(its output, the app)`."""
    files = PhoneFiles(cli, tmp_path)
    files.write(PHONE)
    socket = cli.instance.root / "hook.sock"
    apps = []

    def run(questions, results):
        app = StandInApp(socket, results)
        apps.append(app)
        env = {**files.env, "NGTERM_SESSION_ID": SESSION, "NGTERM_PANE_ID": PANE}
        call = {"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {"questions": questions}}
        with PipedProcess([str(cli.ctl_path), "agent-question", "--socket", str(socket)], env) as hook:
            hook.send(json.dumps(call).encode())
            hook.process.stdin.close()
            assert clock.wait_process(hook.process, ENDS) == 0
        app.close()
        return hook.output(), app

    yield run
    for app in apps:
        app.close()


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result")
def test_the_hook_asks_each_question_then_a_review_and_prints_the_answers(ask):
    output, app = ask([WHERE, CHECKS], [
        _answered("next", selected=["1"]),
        _answered("next", selected=[]),
        _answered("next", selected=["0", "1"], text="Smoke"),
        _answered("send"),
    ])
    decision = json.loads(output)["hookSpecificOutput"]
    assert (decision["hookEventName"], decision["permissionDecision"]) == ("PreToolUse", "allow")
    assert decision["updatedInput"] == {
        "questions": [WHERE, CHECKS], "answers": {"Where?": "Linux", "Which checks?": "Unit, E2E, Smoke"},
    }
    where, checks, again, review = [request["args"] for request in app.sent("ask.agent")]
    assert {request["target"] for request in app.sent("ask.agent")} == {SESSION}
    assert {args["paneID"] for args in (where, checks, again, review)} == {PANE}
    assert where["choices"] == [{"id": "0", "label": "Mac", "subtitle": "Here"}, {"id": "1", "label": "Linux"}]
    assert (where["title"], where["message"], where["other"]) == ("Where?", "Claude Code · 1 of 2", "Other")
    assert "token" not in where and {args["token"] for args in (checks, again, review)} == {"lead"}
    assert checks["multiple"] is True
    assert again["message"] == "Claude Code · 2 of 2\nPick at least one, or choose In Claude."
    assert (review["title"], review["message"]) == (
        "Send both answers?", "Host: Linux\nWhich checks?: Unit, E2E, Smoke")
    (blocked,) = app.sent("session.status")
    assert (blocked["target"], blocked["args"]) == (SESSION, {"paneID": PANE, "status": "blocked"})
    assert not app.sent("ask.cancel")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "ask.cancel")
@pytest.mark.parametrize(
    ("results", "cancelled"),
    [
        pytest.param([], [], id="not-held"),
        pytest.param([{"result": "cancelled"}], ["ask-1"], id="handed-back"),
        pytest.param([_answered("next", selected=["1"])], [], id="second-not-held"),
    ],
)
def test_the_hook_prints_nothing_when_a_question_goes_back(ask, results, cancelled):
    """With no output Claude asks all questions in its terminal, so no phone may answer one after that."""
    output, app = ask([WHERE, CHECKS], results)
    assert output == ""
    assert [request["target"] for request in app.sent("ask.cancel")] == cancelled


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent")
@pytest.mark.parametrize(
    "questions",
    [
        pytest.param([], id="none"),
        pytest.param([WHERE] * 2, id="repeated"),
        pytest.param([{**WHERE, "question": " "}], id="no-text"),
        pytest.param([{**WHERE, "options": [{"label": "Mac", "preview": "a picture"}]}], id="preview"),
        pytest.param([{**CHECKS, "options": [{"label": "Unit, fast"}]}], id="label-with-the-separator"),
    ],
)
def test_the_hook_leaves_a_call_that_a_phone_cannot_show_whole_to_claude(ask, questions):
    output, app = ask(questions, [_answered("send", selected=["0"])])
    assert output == ""
    assert app.requests == []


test_the_hook_asks_each_question_then_a_review_and_prints_the_answers_below_the_level = ported_ahead(
    test_the_hook_asks_each_question_then_a_review_and_prints_the_answers
)
test_the_hook_prints_nothing_when_a_question_goes_back_below_the_level = ported_ahead(
    test_the_hook_prints_nothing_when_a_question_goes_back
)
test_the_hook_leaves_a_call_that_a_phone_cannot_show_whole_to_claude_below_the_level = ported_ahead(
    test_the_hook_leaves_a_call_that_a_phone_cannot_show_whole_to_claude
)
