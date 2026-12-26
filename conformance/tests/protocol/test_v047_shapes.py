"""The commands, fields and refusals upstream added from v0.46.0 to v0.47.2, as an app with windows answers them with
no second machine and no paired phone: what each new command checks before it acts, and what the tree and the events
carry. Each feature task of the v0.47.2 sync builds the rest of its command's cases beside these. The module shares one
instance; every test builds the sessions it needs."""

import time

import pytest
from agterm_conformance.loopback_ssh import loopback_stays_a_remote
from agterm_conformance.match import assert_absent, assert_error, assert_ok, find_session, session_ids, window_ids
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.wait import wait_remotes

NEVER_ISSUED = "6F1F3F0E-4A3B-4C58-9D0E-0D6F3C1F2A10"
BUTTONS = [{"id": "a", "label": "A"}]


@pytest.fixture
def session(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    yield sid
    if sid in session_ids(ctl.tree()):
        assert_ok(ctl.request("session.close", sid))


# -- session.progress


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress", "field:tree.session.progress", "event:progress")
def test_a_progress_write_shows_in_the_tree_and_emits_its_transitions(ctl, session):
    cursor = ctl.events_baseline()
    assert assert_ok(ctl.request("session.progress", session, mode="set", percent=42)) == {"id": session, "pane": "left"}
    assert find_session(ctl.tree(), session)["progress"] == [{"pane": "left", "state": "set", "percent": 42}]
    started = {"pane": "left", "state": "set", "transition": "started", "percent": 42}
    ctl.wait_event(cursor, "progress", {"session": session, "payload": started})

    assert_ok(ctl.request("session.progress", session, mode="clear"))
    assert_absent(find_session(ctl.tree(), session), "progress")
    ctl.wait_event(cursor, "progress", {"session": session, "payload": {"pane": "left", "transition": "cleared"}})


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "invalid mode:  (set|pause|error|indeterminate|clear)", id="no-mode"),
        pytest.param({"mode": "set"}, "set requires a percent", id="set-without-percent"),
        pytest.param({"mode": "set", "percent": 101}, "percent must be 0...100", id="over-100"),
        pytest.param({"mode": "clear", "percent": 1}, "clear takes no percent", id="clear-with-percent"),
        pytest.param({"mode": "clear", "pane": "middle"},
                     "invalid pane: middle (left|right|scratch|overlay|overlay-left|overlay-right)", id="pane"),
    ],
)
def test_a_progress_write_checks_its_arguments_first(ctl, session, args, error):
    assert_error(ctl.request("session.progress", session, **args), f"session.progress: {error}")
    assert_absent(find_session(ctl.tree(), session), "progress")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.progress")
def test_a_programs_progress_shows_in_the_tree_until_it_ends(ctl, session):
    """OSC 9;4 from a program in a real pane: each state with its percent, a removal, and a closed pane."""
    program = RecordingProgram(ctl, None)
    assert_ok(ctl.request("session.split", session, mode="on"))
    ctl.wait_mounted(session, "right")
    assert_ok(ctl.request("session.type", session, pane="right", text=program.shell_line))

    def wait_reported(expected):
        ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == expected)

    for sequence, report in (
        ("1;42", {"state": "set", "percent": 42}),
        ("2", {"state": "error"}),
        ("2;7", {"state": "error", "percent": 7}),
        ("3", {"state": "indeterminate"}),
        ("4;60", {"state": "pause", "percent": 60}),
    ):
        program.repeat(f"\x1b]9;4;{sequence}\x07")
        wait_reported([{"pane": "right", **report}])
    program.write("\x1b]9;4;0\x07")
    wait_reported(None)
    program.repeat("\x1b]9;4;3\x07")
    wait_reported([{"pane": "right", "state": "indeterminate"}])
    assert_ok(ctl.request("session.split.close", session))
    assert "progress" not in find_session(ctl.tree(), session)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.progress", "config.reload")
def test_progress_style_false_ends_the_reports_and_drops_later_ones(ctl, session):
    program = RecordingProgram(ctl, None)
    assert_ok(ctl.request("session.type", session, text=program.shell_line))
    # one time only: with the style off, a repeat would end the report in place of the reload
    program.write("\x1b]9;4;3\x07")
    reported = [{"pane": "left", "state": "indeterminate"}]
    ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == reported)
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    original = config.read_text(encoding="utf-8")
    try:
        config.write_text(f"{original}\nprogress-style = false\n", encoding="utf-8")
        assert_ok(ctl.request("config.reload"))
        assert "progress" not in find_session(ctl.tree(), session)
        program.write("\x1b]9;4;1;5\x07\x1b]2;after-the-report\x07")
        # the title comes after the report, so the report was read by then
        ctl.wait_tree(lambda tree: find_session(tree, session).get("title") == "after-the-report")
        assert_absent(find_session(ctl.tree(), session), "progress")
    finally:
        config.write_text(original, encoding="utf-8")
        assert_ok(ctl.request("config.reload"))
    program.write("\x1b]9;4;3\x07")
    ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == reported)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.progress", "session.swap")
def test_a_swap_and_a_promotion_move_a_report_with_its_pane(ctl, session):
    program = RecordingProgram(ctl, None)
    assert_ok(ctl.request("session.split", session, mode="on"))
    ctl.wait_mounted(session, "right")
    assert_ok(ctl.request("session.type", session, pane="right", text=program.shell_line))

    def reports_from(pane):
        program.write("\x1b]9;4;1;42\x07")
        reported = [{"pane": pane, "state": "set", "percent": 42}]
        ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == reported)

    reports_from("right")
    assert_ok(ctl.request("session.swap", session))
    assert find_session(ctl.tree(), session)["progress"] == [{"pane": "left", "state": "set", "percent": 42}]
    assert_ok(ctl.request("session.swap", session))
    reports_from("right")
    assert_ok(ctl.request("session.type", session, pane="left", text="exit\n"))
    promoted = [{"pane": "left", "state": "set", "percent": 42}]
    ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == promoted)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress", "field:tree.session.progress", "event:progress")
def test_each_mode_writes_the_pane_it_names_and_its_event_says_what_changed(ctl, session):
    assert_ok(ctl.request("session.split", session, mode="on"))
    ctl.wait_mounted(session, "right")
    cursor = ctl.events_baseline()
    for args, pane, transition in [
        ({"mode": "indeterminate", "pane": "bottom"}, "right", "started"),
        ({"mode": "pause", "percent": 40, "pane": "right"}, "right", "paused"),
        ({"mode": "set", "percent": 41, "pane": "split"}, "right", "resumed"),
        ({"mode": "error", "pane": "right"}, "right", "error"),
        ({"mode": "set", "percent": 0, "pane": "primary"}, "left", "started"),
    ]:
        assert assert_ok(ctl.request("session.progress", session, **args)) == {"id": session, "pane": pane}
        state = {key: args[key] for key in ("percent",) if key in args} | {"state": args["mode"]}
        payload = {"pane": pane, "transition": transition, **state}
        cursor = cursor.past(ctl.wait_event(cursor, "progress", {"session": session, "payload": payload}))
    assert find_session(ctl.tree(), session)["progress"] == [
        {"pane": "left", "state": "set", "percent": 0},
        {"pane": "right", "state": "error"},
    ]


@pytest.mark.since("0.46.0")
@pytest.mark.upstream_bug(
    "a-plain-shells-exit-runs-the-held-exit",
    reason="upstream's rules give `exited` to a held exit and `closed` to a shell whose exit closes its pane "
    "(docs/backlog/progress-exited-vs-closed-undefined.md), but libghostty reports each child exit and "
    "GhosttyCallbacks.swift:90 runs onExitHeld for each surface with no command, so agtermApp.swift:606 clears the "
    "report of a plain shell as `exited` before its pane closes",
)
@pytest.mark.covers("event:progress", "field:tree.session.progress")
def test_a_shell_that_exits_ends_its_report_as_closed(ctl, session):
    assert_ok(ctl.request("session.split", session, mode="on"))
    ctl.wait_mounted(session, "right")
    assert_ok(ctl.request("session.progress", session, mode="set", percent=0, pane="left"))
    cursor = ctl.events_baseline()
    assert_ok(ctl.request("session.progress", session, mode="error", pane="right"))
    assert_ok(ctl.request("session.type", session, text="exit\n", pane="right"))
    closed = {"pane": "right", "transition": "cleared", "reason": "closed"}
    ctl.wait_event(cursor, "progress", {"session": session, "payload": closed})
    assert find_session(ctl.tree(), session)["progress"] == [{"pane": "left", "state": "set", "percent": 0}]


@pytest.mark.since("0.46.0")
@pytest.mark.covers("event:progress", "session.new")
def test_a_command_that_exits_ends_its_report_as_closed(ctl):
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        cursor = ctl.events_baseline()
        assert_ok(ctl.request("session.progress", sid, mode="error", pane="left"))
        program.end()
        closed = {"pane": "left", "transition": "cleared", "reason": "closed"}
        ctl.wait_event(cursor, "progress", {"session": sid, "payload": closed})
        assert_absent(find_session(ctl.tree(), sid), "progress")
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress", "field:tree.session.progress")
def test_a_programs_report_and_a_progress_write_replace_each_other(ctl, session):
    program = RecordingProgram(ctl, None)
    assert_ok(ctl.request("session.type", session, text=program.shell_line))

    def program_reports(sequence, expected):
        program.write(f"\x1b]9;4;{sequence}\x07")
        ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == expected)

    program_reports("1;20", [{"pane": "left", "state": "set", "percent": 20}])
    assert_ok(ctl.request("session.progress", session, mode="pause", percent=50))
    assert find_session(ctl.tree(), session)["progress"] == [{"pane": "left", "state": "pause", "percent": 50}]
    program_reports("2;30", [{"pane": "left", "state": "error", "percent": 30}])
    assert_ok(ctl.request("session.progress", session, mode="clear"))
    assert_absent(find_session(ctl.tree(), session), "progress")
    assert_ok(ctl.request("session.progress", session, mode="indeterminate"))
    program_reports("0", None)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress", "config.reload", "event:progress")
def test_a_progress_write_is_refused_while_the_bars_are_off(ctl, session):
    assert_ok(ctl.request("session.progress", session, mode="set", percent=42))
    cursor = ctl.events_baseline()
    config = ctl.instance.state_dir / "config" / "ghostty.conf"
    original = config.read_text(encoding="utf-8")
    try:
        config.write_text(f"{original}\nprogress-style = false\n", encoding="utf-8")
        assert_ok(ctl.request("config.reload"))
        cleared = {"pane": "left", "transition": "cleared", "reason": "disabled"}
        ctl.wait_event(cursor, "progress", {"session": session, "payload": cleared})
        for args in ({"mode": "set", "percent": 43}, {"mode": "clear"}):
            refused = ctl.request("session.progress", session, **args)
            assert_error(refused, "progress bars are off (progress-style = false)")
        assert_absent(find_session(ctl.tree(), session), "progress")
    finally:
        config.write_text(original, encoding="utf-8")
        assert_ok(ctl.request("config.reload"))
    assert_ok(ctl.request("session.progress", session, mode="set", percent=44))
    assert find_session(ctl.tree(), session)["progress"] == [{"pane": "left", "state": "set", "percent": 44}]


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.progress")
def test_a_progress_write_needs_a_running_terminal(ctl, session):
    for pane in ("overlay", "overlay-left", "overlay-right"):
        refused = ctl.request("session.progress", session, mode="clear", pane=pane)
        assert_error(refused, f"no running terminal in {pane}")
    stale = ctl.request("session.progress", session, mode="clear", paneID=NEVER_ISSUED)
    assert_error(stale, f"unknown pane id: {NEVER_ISSUED}")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.progress")
def test_a_report_ends_15_seconds_after_the_last_one(ctl, session):
    program = RecordingProgram(ctl, None)
    assert_ok(ctl.request("session.type", session, text=program.shell_line))
    reported = [{"pane": "left", "state": "set", "percent": 42}]
    program.write("\x1b]9;4;1;42\x07")
    ctl.wait_tree(lambda tree: find_session(tree, session).get("progress") == reported)
    time.sleep(9)
    repeated = time.monotonic()
    program.write("\x1b]9;4;1;42\x07\x1b]2;repeated\x07")
    # the title comes after the report, so the report was read by then
    ctl.wait_tree(lambda tree: find_session(tree, session).get("title") == "repeated")
    ctl.wait_tree(lambda tree: "progress" not in find_session(tree, session), timeout=19)
    # upstream measures the 15 s on the wall clock, which can step a little
    assert time.monotonic() - repeated >= 14.5


@pytest.mark.since("0.46.0")
@pytest.mark.covers("field:tree.session.progress", "session.new")
def test_a_held_panes_report_ends_with_its_program(ctl):
    """A `wait` session stays after its program ends, and the program's report does not."""
    program = RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command, wait=True))["id"]
    try:
        program.repeat("\x1b]9;4;1;42\x07")
        reported = [{"pane": "left", "state": "set", "percent": 42}]
        ctl.wait_tree(lambda tree: find_session(tree, sid).get("progress") == reported)
        program.end()
        # less than the 15 s after which any report ends
        ctl.wait_tree(lambda tree: "progress" not in find_session(tree, sid), timeout=8)
    finally:
        assert_ok(ctl.request("session.close", sid))


# -- ask.agent and the held questions


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "ask.agent requires a title", id="no-title"),
        pytest.param({"title": "t"}, "ask.agent requires buttons", id="no-buttons"),
        pytest.param({"title": "t", "buttons": BUTTONS, "style": "gui", "pane": "left"},
                     "ask.agent takes only the terminal style", id="gui"),
        pytest.param({"title": "t", "buttons": BUTTONS}, "ask.agent requires a pane", id="no-pane"),
    ],
)
def test_an_agent_question_checks_its_arguments_first(ctl, session, args, error):
    assert_error(ctl.request("ask.agent", session, **args), error)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("question.answer", "question.presence")
@pytest.mark.parametrize(
    ("command", "args", "error"),
    [
        pytest.param("question.answer", {}, "question.answer requires a pane id", id="answer-no-pane"),
        pytest.param("question.answer", {"paneID": NEVER_ISSUED}, "question.answer requires a question and a button",
                     id="answer-no-button"),
        pytest.param("question.answer", {"paneID": NEVER_ISSUED, "question": "q", "button": "b"}, "question ended",
                     id="answer-ended"),
        pytest.param("question.presence", {"paneID": "zzz"}, "question.presence requires a pane id",
                     id="presence-no-pane"),
        pytest.param("question.presence", {"paneID": NEVER_ISSUED}, "question.presence requires a viewer",
                     id="presence-no-viewer"),
    ],
)
def test_a_phones_question_command_checks_its_arguments_first(ctl, command, args, error):
    assert_error(ctl.request(command, **args), error)


# -- the window's history


@pytest.mark.since("0.46.1")
@pytest.mark.covers("field:tree.canGoBack", "field:tree.canGoForward")
def test_the_tree_says_where_the_history_can_go(ctl):
    tree = assert_ok(ctl.request("tree"))["tree"]
    assert (type(tree["canGoBack"]), type(tree["canGoForward"])) == (bool, bool), tree


# -- session.close.checked


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.close.checked")
def test_a_checked_close_closes_only_with_the_companions_it_names(ctl, session):
    (window,) = window_ids(ctl.request("window.list"))
    companion = assert_ok(ctl.request("session.companion.new", session, noSelect=True))["id"]
    stale = ctl.request("session.close.checked", session, window=window, expectCompanions=[])
    assert_error(stale, "session companions changed; read tree before retrying")
    assert {session, companion} <= set(session_ids(ctl.tree()))

    closed = assert_ok(ctl.request("session.close.checked", session, window=window, expectCompanions=[companion]))
    assert (closed["id"], closed["affected"], set(closed["closed"])) == (session, 2, {session, companion}), closed
    assert not {session, companion} & set(session_ids(ctl.tree()))


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.close.checked")
@pytest.mark.parametrize(
    ("target", "args", "error"),
    [
        pytest.param("active", {"expectCompanions": []}, "requires one full target UUID", id="target"),
        pytest.param(NEVER_ISSUED[:8], {"expectCompanions": []}, "requires one full target UUID", id="prefix"),
        pytest.param(NEVER_ISSUED, {}, "requires expectCompanions (use [] for none)", id="no-companions"),
        pytest.param(NEVER_ISSUED, {"expectCompanions": [], "undoable": True},
                     "does not support batch or undoable close", id="undoable"),
        pytest.param(NEVER_ISSUED, {"expectCompanions": [], "window": "active"}, "requires a full UUID for --window",
                     id="window"),
        pytest.param(NEVER_ISSUED, {"expectCompanions": ["zzz"], "window": NEVER_ISSUED},
                     "requires full UUIDs in expectCompanions", id="companions"),
    ],
)
def test_a_checked_close_checks_its_arguments_first(ctl, target, args, error):
    assert_error(ctl.request("session.close.checked", target, **args), f"session.close.checked {error}")


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.close.checked", "session.overlay.submit")
def test_a_page_must_name_the_session_of_its_checked_close(ctl, session):
    """The other commands of a page fill in its own session. The page submits the refusal that it gets."""
    path = ctl.instance.root / "checked-close.html"
    request = f"{ctl.vocabulary.page_object}.request"
    path.write_text(
        "<!doctype html><title>Close</title><script>"
        f"{request}('session.close.checked', {{args: {{expectCompanions: []}}}})"
        ".then(() => 'closed', (error) => error.message)"
        f".then((value) => {request}('session.overlay.submit', {{args: {{value}}}}))"
        "</script>",
        encoding="utf-8",
    )
    page = assert_ok(ctl.request("session.overlay.open", session, html=str(path), javascript=True))["pageID"]
    submitted = {
        "pageID": page, "outcome": "submitted", "value": "session.close.checked requires one full target UUID",
    }
    ctl.wait_response(
        "session.overlay.result", None,
        lambda response: assert_ok(response)["pageOutcome"] == submitted, page=page,
    )
    assert session in session_ids(ctl.tree())


# -- remote.list


@pytest.mark.since("0.47.0")
@pytest.mark.covers("remote.list", "field:result.remotes")
def test_remote_list_is_empty_without_a_remotes_file(ctl):
    assert assert_ok(ctl.request("remote.list")) == {"remotes": {"entries": []}}
    for target, args in [("active", {}), (None, {"window": "active"})]:
        assert_error(ctl.request("remote.list", target, **args), "remote.list takes no target or --window")


@pytest.mark.since("0.47.0")
@pytest.mark.covers("remote.list", "field:result.remotes")
def test_remote_list_gives_the_file_in_order_and_marks_this_machine(ctl):
    """An address that no machine has, this machine by its loopback address, and the same address on a port that no ssh
    server of this machine has, as a container's forwarded port is. Where ssh does not reach the system's sshd on
    loopback, that entry stays a remote too."""
    here = {} if loopback_stays_a_remote(ctl.instance.env) else {"self": True}
    remotes = ctl.instance.state_dir / "config" / "remotes.conf"
    expected = [
        {"destination": "192.0.2.1", "label": "Studio"},
        {"destination": "127.0.0.1", "label": "Here", **here},
        {"destination": "ssh://127.0.0.1:1", "label": "ssh://127.0.0.1:1"},
    ]
    try:
        wait_remotes(ctl, remotes, "192.0.2.1 Studio\n127.0.0.1 Here\nssh://127.0.0.1:1\n", expected)
    finally:
        remotes.unlink()
    ctl.wait_response("remote.list", None, lambda response: assert_ok(response) == {"remotes": {"entries": []}})


# -- session.remote.new


@pytest.mark.since("0.47.0")
@pytest.mark.covers("session.remote.new")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({"workspace": "root", "workspaceName": "n"}, "use either --workspace or --workspace-name, not both",
                     id="two-workspaces"),
        pytest.param({"workspace": "a b"}, "--workspace must be a workspace id or root", id="no-workspace-id"),
    ],
)
def test_remote_new_checks_the_origin_workspace_before_any_ssh(ctl, args, error):
    before = session_ids(ctl.tree())
    assert_error(ctl.request("session.remote.new", host="buildbox", **args), error)
    assert session_ids(ctl.tree()) == before


# -- sidebar.workspace-weight


@pytest.mark.since("0.47.1")
@pytest.mark.covers("sidebar.workspace-weight", "field:tree.sidebarWorkspaceWeight")
def test_the_workspace_weight_is_set_and_read_back(ctl):
    before = assert_ok(ctl.request("tree"))["tree"]["sidebarWorkspaceWeight"]
    try:
        for weight in ("light", "regular", "medium", "semibold", "bold"):
            assert assert_ok(ctl.request("sidebar.workspace-weight", mode=weight)) == {"text": weight}
            assert assert_ok(ctl.request("tree"))["tree"]["sidebarWorkspaceWeight"] == weight
        for args, named in [({}, "none"), ({"mode": "heavy"}, "heavy")]:
            assert_error(ctl.request("sidebar.workspace-weight", **args),
                         f"invalid workspace weight: {named}, want light|regular|medium|semibold|bold")
    finally:
        assert_ok(ctl.request("sidebar.workspace-weight", mode=before))


test_the_workspace_weight_is_set_and_read_back_below_the_level = ported_ahead(
    test_the_workspace_weight_is_set_and_read_back
)
test_an_agent_question_checks_its_arguments_first_below_the_level = ported_ahead(
    test_an_agent_question_checks_its_arguments_first
)
test_a_phones_question_command_checks_its_arguments_first_below_the_level = ported_ahead(
    test_a_phones_question_command_checks_its_arguments_first
)
