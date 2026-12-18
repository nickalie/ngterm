"""Questions (`ask.*`) and the native picker (`pick.*`). No protocol command answers either one, so the outcomes
reached here are `pending` and `cancelled`; a button, a hotkey, a picked row and a custom answer need the GUI (the ui
layer). Every test cancels what it opened, because a pending GUI ask or pick holds its window's modal slot."""

import contextlib

import pytest
from agterm_conformance.match import assert_absent, assert_error, assert_ok, find_session
from agterm_conformance.wait import wait_response

UNKNOWN = "zzz"
TIMEOUT_REFUSAL = "timeout must be more than 0 and at most 86400 seconds"
YES_NO = [{"id": "yes", "label": "Yes", "hotkey": "Y"}, {"id": "no", "label": "No"}]
ITEMS = [{"id": "a", "label": "Alpha", "subtitle": "first"}, {"id": "b", "label": "Beta"}]
CHOICES = [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}]


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _split(ctl):
    sid = _new(ctl)
    assert_ok(ctl.request("session.split", sid, mode="on"))
    ctl.wait_mounted(sid, "right")
    return sid


def _node(ctl, sid):
    return find_session(ctl.tree(), sid)


def _top(ctl):
    return ctl.tree()["tree"]


def _ask(ctl, target=None, **args):
    args.setdefault("buttons", YES_NO)
    return assert_ok(ctl.request("ask.open", target, title="Proceed?", **args))


def _ask_result(ctl, ask_id):
    return assert_ok(ctl.request("ask.result", ask_id))["ask"]


def _pick_result(ctl, pick_id):
    return assert_ok(ctl.request("pick.result", pick_id))["pick"]


@contextlib.contextmanager
def _cancelled(ctl, cmd, opened_id):
    """Cancel what the block opened even when an assertion inside it fails."""
    try:
        yield opened_id
    finally:
        ctl.request(cmd, opened_id)


def _pane_id(node, kind):
    (surface,) = [surface for surface in node["surfaces"] if surface["kind"] == kind]
    return surface["paneID"]


# -- terminal asks


@pytest.mark.covers("ask.open", "ask.result", "ask.cancel", "field:tree.session.ask", "field:result.ask")
def test_terminal_ask_waits_on_its_session(ctl):
    sid = _new(ctl)
    opened = _ask(ctl, sid, message="Deploy to staging.", defaultButton="yes", align="center", width=50)
    ask_id = opened["id"]
    with _cancelled(ctl, "ask.cancel", ask_id):
        assert_absent(opened, "pane")
        assert _node(ctl, sid)["ask"] == {"id": ask_id}
        assert_absent(_top(ctl), "askPending")
        assert _ask_result(ctl, ask_id) == {"result": "pending"}
        assert_error(ctl.request("ask.open", sid, title="Again?", buttons=YES_NO), "ask already pending")

        assert_ok(ctl.request("ask.cancel", ask_id))
        assert _ask_result(ctl, ask_id) == {"result": "cancelled"}
        assert_absent(_node(ctl, sid), "ask")
        # A finished ask cancels as a no-op and keeps its result.
        assert_ok(ctl.request("ask.cancel", ask_id))
        assert _ask_result(ctl, ask_id) == {"result": "cancelled"}


@pytest.mark.covers("ask.open", "ask.cancel", "field:tree.session.ask", "field:result.ask")
def test_a_form_needs_no_buttons(ctl):
    sid = _new(ctl)
    forms = [
        {"input": "multiline", "value": "a\nb\tc", "placeholder": "type here"},
        {
            "choices": [{"id": "a", "label": "A", "subtitle": "one\ntwo"}, {"id": "b", "label": "B"}],
            "multiple": True,
            "checked": ["b"],
            "other": "Something else",
        },
    ]
    for form in forms:
        ask_id = assert_ok(ctl.request("ask.open", sid, title="Proceed?", **form))["id"]
        with _cancelled(ctl, "ask.cancel", ask_id):
            assert _node(ctl, sid)["ask"] == {"id": ask_id}
            assert _ask_result(ctl, ask_id) == {"result": "pending"}
            assert_ok(ctl.request("ask.cancel", ask_id))
            assert _ask_result(ctl, ask_id) == {"result": "cancelled"}
            assert_absent(_node(ctl, sid), "ask")


@pytest.mark.covers("ask.open", "field:tree.session.ask")
def test_terminal_ask_without_a_target_lands_on_the_selected_session(ctl):
    sid = _new(ctl)
    assert_ok(ctl.request("session.select", sid))
    with _cancelled(ctl, "ask.cancel", _ask(ctl)["id"]) as ask_id:
        assert _node(ctl, sid)["ask"] == {"id": ask_id}


@pytest.mark.covers("ask.open", "field:tree.session.ask")
def test_terminal_ask_waits_hidden_on_an_unselected_session(ctl):
    hidden, shown = _new(ctl), _new(ctl)
    with _cancelled(ctl, "ask.cancel", _ask(ctl, hidden)["id"]) as ask_id:
        assert _node(ctl, shown)["active"] is True
        assert _node(ctl, hidden)["ask"] == {"id": ask_id}


@pytest.mark.covers("ask.open", "field:tree.session.ask", "field:result.pane")
def test_terminal_ask_on_one_pane(ctl):
    sid = _split(ctl)
    opened = _ask(ctl, sid, pane="right")
    with _cancelled(ctl, "ask.cancel", opened["id"]) as ask_id:
        assert opened["pane"] == "right"
        assert _node(ctl, sid)["ask"] == {"id": ask_id, "pane": "right"}
    # A live pane id wins over the role beside it.
    left = _pane_id(_node(ctl, sid), "left")
    opened = _ask(ctl, sid, pane="right", paneID=left)
    with _cancelled(ctl, "ask.cancel", opened["id"]):
        assert opened["pane"] == "left"


@pytest.mark.covers("ask.open")
def test_terminal_ask_pane_must_be_laid_out(ctl):
    sid = _new(ctl)
    assert_error(ctl.request("ask.open", sid, title="Proceed?", buttons=YES_NO, pane="right"), "pane not visible")
    assert_error(
        ctl.request("ask.open", sid, title="Proceed?", buttons=YES_NO, paneID=UNKNOWN), f"unknown pane id: {UNKNOWN}"
    )
    assert_absent(_node(ctl, sid), "ask")


@pytest.mark.covers("ask.open", "ask.result")
def test_closing_the_session_cancels_its_ask(ctl):
    sid = _new(ctl)
    ask_id = _ask(ctl, sid)["id"]
    assert_ok(ctl.request("session.close", sid))
    assert _ask_result(ctl, ask_id) == {"result": "cancelled"}


# -- GUI asks and the modal slot


@pytest.mark.covers("ask.open", "ask.cancel", "field:tree.askPending", "field:tree.pickPending")
def test_gui_ask_holds_the_window_slot(ctl):
    sid = _new(ctl)
    with _cancelled(ctl, "ask.cancel", _ask(ctl, style="gui", destructiveButton="no")["id"]) as ask_id:
        assert _top(ctl)["askPending"] == ask_id
        assert_absent(_node(ctl, sid), "ask")
        assert _ask_result(ctl, ask_id) == {"result": "pending"}
        assert_error(ctl.request("ask.open", title="Second?", style="gui", buttons=YES_NO), "ask already pending")
        assert_error(ctl.request("pick.open", items=ITEMS), "ask already pending")
        assert_absent(_top(ctl), "pickPending")
        # A terminal ask has a slot of its own on its session.
        with _cancelled(ctl, "ask.cancel", _ask(ctl, sid)["id"]) as terminal_id:
            assert _node(ctl, sid)["ask"] == {"id": terminal_id}

        assert_ok(ctl.request("ask.cancel", ask_id))
        assert_absent(_top(ctl), "askPending")
        assert _ask_result(ctl, ask_id) == {"result": "cancelled"}


@pytest.mark.covers("ask.open")
def test_gui_ask_target_must_be_on_screen(ctl):
    shown = _new(ctl)
    hidden = _new(ctl)
    assert_ok(ctl.request("session.select", shown))
    assert_error(ctl.request("ask.open", hidden, title="Proceed?", buttons=YES_NO, style="gui"), "session not visible")
    assert_error(
        ctl.request("ask.open", title="Proceed?", buttons=YES_NO, style="gui", pane="left"), "--pane requires a session"
    )
    opened = _ask(ctl, shown, style="gui", pane="left")
    with _cancelled(ctl, "ask.cancel", opened["id"]) as ask_id:
        assert opened["pane"] == "left"
        assert _top(ctl)["askPending"] == ask_id
        assert_absent(_node(ctl, shown), "ask")


@pytest.mark.covers("ask.open", "field:tree.askPending")
def test_gui_ask_and_control_driven_covers(ctl):
    sid = _new(ctl)
    assert_ok(ctl.request("session.select", sid))
    with _cancelled(ctl, "ask.cancel", _ask(ctl, style="gui")["id"]) as ask_id:
        assert_error(ctl.request("session.search", sid, text="needle"), "ask pending")
        assert _top(ctl)["askPending"] == ask_id


# -- pick


@pytest.mark.covers("pick.open", "pick.result", "pick.cancel", "field:tree.pickPending", "field:result.pick")
def test_pick_waits_in_the_window_slot(ctl):
    opened = assert_ok(ctl.request("pick.open", items=ITEMS, prompt="Branch", query="", selection="b"))
    with _cancelled(ctl, "pick.cancel", opened["id"]) as pick_id:
        assert _top(ctl)["pickPending"] == pick_id
        assert _pick_result(ctl, pick_id) == {"result": "pending"}
        assert_error(ctl.request("pick.open", items=ITEMS), "pick already pending")
        assert_error(ctl.request("ask.open", title="Proceed?", buttons=YES_NO, style="gui"), "pick already pending")
        assert_absent(_top(ctl), "askPending")

        assert_ok(ctl.request("pick.cancel", pick_id))
        assert_absent(_top(ctl), "pickPending")
        assert _pick_result(ctl, pick_id) == {"result": "cancelled"}
        assert_ok(ctl.request("pick.cancel", pick_id))
        assert _pick_result(ctl, pick_id) == {"result": "cancelled"}


@pytest.mark.covers("pick.open", "field:tree.pickPending")
def test_pick_with_no_items_is_a_text_prompt(ctl):
    with _cancelled(ctl, "pick.cancel", assert_ok(ctl.request("pick.open", items=[], allowCustom=True))["id"]) as pid:
        assert _top(ctl)["pickPending"] == pid


@pytest.mark.covers("pick.open", "field:tree.pickPending")
def test_pick_accepts_item_status(ctl):
    items = [
        {"id": "one", "label": "One", "status": "completed", "statusColor": "#00aa00", "statusShape": "star"},
        {"id": "two", "label": "Two", "status": "idle"},
        {"id": "three", "label": "Three"},
    ]
    with _cancelled(ctl, "pick.cancel", assert_ok(ctl.request("pick.open", items=items))["id"]) as pick_id:
        assert _top(ctl)["pickPending"] == pick_id
        assert _pick_result(ctl, pick_id) == {"result": "pending"}


# -- refusals


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.open")
def test_an_ask_message_takes_eight_lines(ctl):
    sid = _new(ctl)
    with _cancelled(ctl, "ask.cancel", _ask(ctl, sid, message="\n".join("12345678"))["id"]) as ask_id:
        assert _node(ctl, sid)["ask"] == {"id": ask_id}


@pytest.mark.covers("ask.open")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({"buttons": YES_NO}, "ask.open requires a title", id="no-title"),
        pytest.param({"title": "  ", "buttons": YES_NO}, "ask.open requires a title", id="blank-title"),
        pytest.param({"title": "Q"}, "ask.open requires buttons", id="no-buttons"),
        pytest.param({"title": "Q", "buttons": []}, "ask.open requires at least one button", id="empty-buttons"),
        pytest.param(
            {"title": "Q", "buttons": [{"id": str(n), "label": str(n)} for n in range(7)]},
            "too many buttons (max 6)",
            id="seven-buttons",
        ),
        pytest.param(
            {"title": "Q", "buttons": [{"id": "a", "label": ""}]}, "ask button label must not be empty", id="label"
        ),
        pytest.param(
            {"title": "Q", "buttons": [{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]},
            "ask button ids must be unique",
            id="ids",
        ),
        pytest.param(
            {"title": "Q\n", "buttons": YES_NO}, "ask text must not contain control characters", id="title-control"
        ),
        pytest.param(
            {"title": "Q", "message": "a\tb", "buttons": YES_NO},
            "ask text must not contain control characters",
            id="message-control",
        ),
        pytest.param(
            {"title": "Q", "message": "\n".join("123456789"), "buttons": YES_NO},
            "ask message must be at most 8 lines",
            id="message-nine-lines",
            marks=pytest.mark.since("0.46.0"),
        ),
        pytest.param(
            {"title": "Q", "defaultButton": "maybe", "buttons": YES_NO}, "unknown default button: maybe", id="default"
        ),
        pytest.param(
            {"title": "Q", "destructiveButton": "maybe", "buttons": YES_NO},
            "unknown destructive button: maybe",
            id="destructive",
        ),
        pytest.param(
            {"title": "Q", "defaultButton": "no", "destructiveButton": "no", "buttons": YES_NO},
            "default button must not be destructive",
            id="default-destructive",
        ),
        pytest.param({"title": "Q", "style": "web", "buttons": YES_NO}, "unknown style", id="style"),
        pytest.param({"title": "Q", "align": "top", "buttons": YES_NO}, "unknown align", id="align"),
        pytest.param({"title": "Q", "width": 9, "buttons": YES_NO}, "width must be 10 to 100", id="width-low"),
        pytest.param({"title": "Q", "width": 101, "buttons": YES_NO}, "width must be 10 to 100", id="width-high"),
        pytest.param(
            {"title": "Q", "buttons": [{"id": "a", "label": "A", "hotkey": "1"}]},
            "ask button hotkey must be one ASCII letter",
            id="hotkey-digit",
        ),
        pytest.param(
            {"title": "Q", "buttons": [{"id": "a", "label": "A", "hotkey": "ab"}]},
            "ask button hotkey must be one ASCII letter",
            id="hotkey-long",
        ),
        pytest.param(
            {
                "title": "Q",
                "buttons": [{"id": "a", "label": "A", "hotkey": "x"}, {"id": "b", "label": "B", "hotkey": "X"}],
            },
            "ask button hotkeys must be unique",
            id="hotkey-twice",
        ),
        pytest.param({"title": "Q", "pane": "scratch", "buttons": YES_NO}, "--pane must be left or right", id="pane"),
        pytest.param(
            {"title": "Q", "input": "line", "choices": CHOICES}, "input and choices are exclusive", id="input-choices"
        ),
        pytest.param({"title": "Q", "input": "wide"}, "unknown input", id="input-unknown"),
        pytest.param({"title": "Q", "buttons": YES_NO, "value": "x"}, "value requires input", id="value-alone"),
        pytest.param(
            {"title": "Q", "buttons": YES_NO, "placeholder": "x"}, "placeholder requires input", id="placeholder-alone"
        ),
        pytest.param(
            {"title": "Q", "input": "line", "checked": ["a"]}, "checked requires choices", id="checked-alone"
        ),
        pytest.param(
            {"title": "Q", "input": "line", "multiple": True}, "multiple requires choices", id="multiple-alone"
        ),
        pytest.param({"title": "Q", "input": "line", "other": "x"}, "other requires choices", id="other-input"),
        pytest.param({"title": "Q", "buttons": YES_NO, "other": "x"}, "other requires choices", id="other-buttons"),
        pytest.param({"title": "Q", "choices": []}, "ask choices must be 1 to 50", id="choices-empty"),
        pytest.param(
            {"title": "Q", "choices": [{"id": str(n), "label": str(n)} for n in range(51)]},
            "ask choices must be 1 to 50",
            id="choices-many",
        ),
        pytest.param(
            {"title": "Q", "choices": [{"id": "a", "label": ""}]},
            "ask choice label must not be empty",
            id="choice-label",
        ),
        pytest.param(
            {"title": "Q", "choices": [{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]},
            "ask choice ids must be unique",
            id="choice-ids",
        ),
        pytest.param(
            {"title": "Q", "choices": CHOICES, "multiple": True, "checked": ["a", "a"]},
            "ask checked ids must be unique",
            id="checked-twice",
        ),
        pytest.param(
            {"title": "Q", "choices": [{"id": "a", "label": "A"}], "checked": ["b"]},
            "unknown checked choice: b",
            id="checked-unknown",
        ),
        pytest.param(
            {"title": "Q", "choices": CHOICES, "checked": ["a", "b"]},
            "radio choices accept one checked id",
            id="radio-checked",
        ),
        pytest.param(
            {"title": "Q", "choices": CHOICES, "other": "  "},
            "ask other placeholder must not be blank",
            id="other-blank",
        ),
        pytest.param(
            {"title": "Q", "input": "line", "value": "a\tb"},
            "ask text must not contain control characters",
            id="value-line-tab",
        ),
        pytest.param(
            {"title": "Q", "input": "line", "value": "a\nb"},
            "ask text must not contain control characters",
            id="value-line-newline",
        ),
        pytest.param(
            {"title": "Q", "input": "multiline", "value": "a\x07b"},
            "ask text must not contain control characters",
            id="value-multiline-bell",
        ),
        pytest.param(
            {"title": "Q", "input": "multiline", "placeholder": "a\nb"},
            "ask text must not contain control characters",
            id="placeholder-newline",
        ),
        pytest.param(
            {"title": "Q", "choices": [{"id": "a", "label": "A\nB"}]},
            "ask text must not contain control characters",
            id="choice-label-newline",
        ),
        pytest.param(
            {"title": "Q", "choices": [{"id": "a", "label": "A", "subtitle": "x\ty"}]},
            "ask text must not contain control characters",
            id="choice-subtitle-tab",
        ),
        pytest.param(
            {"title": "Q", "choices": CHOICES, "other": "a\tb"},
            "ask text must not contain control characters",
            id="other-tab",
        ),
        pytest.param(
            {"title": "Q", "input": "line", "value": "\u00e9" * 32768 + "x"},
            "ask text too long (max 65536 bytes)",
            id="value-long",
        ),
        pytest.param(
            {"title": "Q", "input": "line", "cancelButton": "nope"}, "unknown cancel button: nope", id="cancel-unknown"
        ),
        pytest.param(
            {"title": "Q", "input": "line", "buttons": [{"id": "ok", "label": "OK", "hotkey": "o"}]},
            "ask input does not take hotkeys",
            id="input-hotkey",
        ),
    ],
)
def test_ask_refusals(ctl, args, error):
    sid = _new(ctl)
    assert_error(ctl.request("ask.open", sid, **args), error)
    assert_absent(_node(ctl, sid), "ask")
    assert_absent(_top(ctl), "askPending")


@pytest.mark.covers("pick.open")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "pick.open requires items", id="no-items"),
        pytest.param({"items": []}, "pick.open requires at least one item", id="empty"),
        pytest.param(
            {"items": [{"id": str(n), "label": str(n)} for n in range(1001)]}, "too many items (max 1000)", id="many"
        ),
        pytest.param({"items": [{"id": "a", "label": ""}]}, "pick item label must not be empty", id="label"),
        pytest.param(
            {"items": [{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]}, "pick item ids must be unique", id="ids"
        ),
        pytest.param(
            {"items": [{"id": "a", "label": "A\x07"}]}, "item text must not contain control characters", id="label-bell"
        ),
        pytest.param(
            {"items": [{"id": "a", "label": "A", "subtitle": "x\ny"}]},
            "item text must not contain control characters",
            id="subtitle-newline",
        ),
        pytest.param({"items": ITEMS, "selection": "c"}, "pick select must name an item id", id="selection"),
        pytest.param(
            {"items": [], "allowCustom": True, "selection": "a"}, "pick select must name an item id", id="prompt-select"
        ),
        pytest.param(
            {"items": [{"id": "a", "label": "A", "status": "busy"}]},
            "invalid pick item status (idle|active|completed|blocked)",
            id="status-unknown",
        ),
        pytest.param(
            {"items": [{"id": "a", "label": "A", "status": "blocked", "statusColor": "red"}]},
            "invalid pick item color (expected #rrggbb)",
            id="status-color",
        ),
        pytest.param(
            {"items": [{"id": "a", "label": "A", "status": "active", "statusShape": "hexagon"}]},
            "invalid pick item shape (circle|square|triangle|triangle-down|play|diamond|capsule|seal|star|bolt|bell|checkmark)",
            id="status-shape",
        ),
    ],
)
def test_pick_refusals(ctl, args, error):
    assert_error(ctl.request("pick.open", **args), error)
    assert_absent(_top(ctl), "pickPending")


@pytest.mark.covers("ask.result", "ask.cancel", "pick.result", "pick.cancel")
@pytest.mark.parametrize("cmd", ["ask.result", "ask.cancel", "pick.result", "pick.cancel"])
def test_result_and_cancel_need_a_known_id(ctl, cmd):
    noun = cmd.split(".")[0]
    assert_error(ctl.request(cmd), f"{cmd} requires {'an ask' if noun == 'ask' else 'a pick'} id")
    assert_error(ctl.request(cmd, UNKNOWN), f"unknown {noun}: {UNKNOWN}")


# -- a session-bound pick


@pytest.mark.since("0.42.0")
@pytest.mark.covers("pick.open", "pick.result", "pick.cancel", "field:tree.session.pick")
def test_a_pick_bound_to_a_session_waits_on_its_session(ctl):
    """A pick opened with a session as its target shows wherever that session is presented: it is the session's, not
    the window's."""
    sid = _new(ctl)
    assert_absent(_node(ctl, sid), "pick")
    opened = assert_ok(ctl.request("pick.open", sid, items=ITEMS, prompt="Branch"))
    with _cancelled(ctl, "pick.cancel", opened["id"]) as pick_id:
        assert _node(ctl, sid)["pick"] == {"id": pick_id}
        assert _pick_result(ctl, pick_id) == {"result": "pending"}

        assert_ok(ctl.request("pick.cancel", pick_id))
        assert_absent(_node(ctl, sid), "pick")
        assert _pick_result(ctl, pick_id) == {"result": "cancelled"}
    assert_error(ctl.request("pick.open", UNKNOWN, items=ITEMS), f"no such session: {UNKNOWN}")
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.42.0")
@pytest.mark.covers("pick.open", "pick.result", "pick.cancel", "field:tree.session.pick")
def test_a_session_pick_holds_the_session_and_its_window_slot(ctl):
    """A second pick on the session is refused while the first waits, and the window's own pick slot shows it too."""
    sid = _new(ctl)
    with _cancelled(ctl, "pick.cancel", assert_ok(ctl.request("pick.open", sid, items=ITEMS))["id"]) as pick_id:
        assert _top(ctl)["pickPending"] == pick_id
        assert_error(ctl.request("pick.open", sid, items=ITEMS), "pick already pending")
    assert_absent(_top(ctl), "pickPending")


def _active(ctl, wid):
    def active(response):
        (node,) = [node for node in assert_ok(response)["windows"] if node["id"] == wid]
        assert node.get("active") is True, node
        return True

    active.__qualname__ = f"window {wid} active"
    ctl.wait_response("window.list", None, active)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("pick.open", "pick.cancel", "field:tree.session.pick")
def test_a_session_pick_opens_in_its_own_window_while_another_is_frontmost(ctl):
    first = assert_ok(ctl.request("window.list"))["windows"][0]["id"]
    sid = assert_ok(ctl.request("session.new", window=first))["id"]
    ctl.wait_mounted(sid, "left")
    second = assert_ok(ctl.request("window.new", name="frontmost"))["id"]
    try:
        assert_ok(ctl.request("window.select", second))
        _active(ctl, second)
        with _cancelled(ctl, "pick.cancel", assert_ok(ctl.request("pick.open", sid, items=ITEMS))["id"]) as pick_id:
            own = assert_ok(ctl.request("tree", window=first))
            assert own["tree"]["pickPending"] == pick_id
            assert find_session(own, sid)["pick"] == {"id": pick_id}
            assert_absent(assert_ok(ctl.request("tree", window=second))["tree"], "pickPending")
    finally:
        assert_ok(ctl.request("window.delete", second))
        assert_ok(ctl.request("session.close", sid))


# -- timeouts


@pytest.mark.since("0.42.0")
@pytest.mark.covers("pick.open", "ask.open")
@pytest.mark.parametrize("cmd", ["pick.open", "ask.open"])
@pytest.mark.parametrize("timeout", [0, -1, 86400.5], ids=["zero", "negative", "over-a-day"])
def test_a_timeout_out_of_range_is_refused(ctl, cmd, timeout):
    args = {"items": ITEMS} if cmd == "pick.open" else {"title": "Proceed?", "buttons": YES_NO}
    assert_error(ctl.request(cmd, timeout=timeout, **args), TIMEOUT_REFUSAL)
    assert_absent(_top(ctl), "pickPending")
    assert_absent(_top(ctl), "askPending")


def _ends_cancelled(ctl, cmd, opened_id):
    noun = cmd.split(".")[0]
    reply = wait_response(ctl, cmd, opened_id, lambda response: response.result[noun]["result"] != "pending")
    assert reply.result[noun] == {"result": "cancelled"}


@pytest.mark.since("0.42.0")
@pytest.mark.covers("pick.open", "pick.result", "field:tree.session.pick")
def test_a_timed_pick_ends_cancelled(ctl):
    """`--timeout` cancels a pick left unanswered, a window's own and one bound to a session."""
    pick_id = assert_ok(ctl.request("pick.open", items=ITEMS, timeout=0.5))["id"]
    with _cancelled(ctl, "pick.cancel", pick_id):
        _ends_cancelled(ctl, "pick.result", pick_id)
        assert_absent(_top(ctl), "pickPending")
    sid = _new(ctl)
    pick_id = assert_ok(ctl.request("pick.open", sid, items=ITEMS, timeout=0.5))["id"]
    with _cancelled(ctl, "pick.cancel", pick_id):
        _ends_cancelled(ctl, "pick.result", pick_id)
        assert_absent(_node(ctl, sid), "pick")


@pytest.mark.since("0.42.0")
@pytest.mark.covers("ask.open", "ask.result", "field:tree.session.ask")
def test_a_timed_ask_ends_cancelled(ctl):
    sid = _new(ctl)
    with _cancelled(ctl, "ask.cancel", _ask(ctl, sid, timeout=0.5)["id"]) as ask_id:
        _ends_cancelled(ctl, "ask.result", ask_id)
        assert_absent(_node(ctl, sid), "ask")


@pytest.mark.covers("pick.open", "pick.result", "pick.cancel")
@pytest.mark.parametrize("bound", ["window", pytest.param("session", marks=pytest.mark.since("0.42.0"))])
def test_a_pick_named_with_a_window_is_known_only_in_its_own(ctl, bound):
    """A pick, pending or ended, answers under `--window` of the window it is in, and no other."""
    first = assert_ok(ctl.request("window.list"))["windows"][0]["id"]
    sid = _new(ctl)
    second = assert_ok(ctl.request("window.new", name="other"))["id"]
    try:
        args = {"window": first} if bound == "window" else {}
        target = sid if bound == "session" else None
        pick_id = assert_ok(ctl.request("pick.open", target, items=ITEMS, **args))["id"]
        for expected in ("pending", "cancelled"):
            assert assert_ok(ctl.request("pick.result", pick_id, window=first))["pick"] == {"result": expected}
            for cmd in ("pick.result", "pick.cancel"):
                assert_error(ctl.request(cmd, pick_id, window=second), f"unknown pick: {pick_id}")
            assert assert_ok(ctl.request("pick.result", pick_id))["pick"] == {"result": expected}
            if expected == "pending":
                assert_ok(ctl.request("pick.cancel", pick_id, window=first))
    finally:
        assert_ok(ctl.request("window.delete", second))
        assert_ok(ctl.request("session.close", sid))
