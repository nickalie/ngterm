"""The subcommands and options upstream added from v0.46.0 to v0.47.2 (`session progress`, `sidebar workspace-weight`,
`keymap check`, `remote list`, `phone`, `question`, `session close --expect-companions`, `ask --agent-question`), for
their help and for what each refuses before anything is sent. `session close --expect-companions` also runs against the
app, for what it closes and what the app refuses, and so does `sidebar workspace-weight`, for what it sets. `phone`
runs only for its help and its parse errors: a real run of upstream's reads and writes the ssh files of the user
(`test_phone_cli.py` runs it on a directory of the test's own)."""

import re

import pytest
from agterm_conformance.match import assert_ok, session_ids, window_ids
from agterm_conformance.ported_ahead import ported_ahead

NEVER_ISSUED = "6F1F3F0E-4A3B-4C58-9D0E-0D6F3C1F2A10"
WINDOW = "11111111-2222-4333-8444-555555555555"


def _usage(result, message=None):
    """Refused before anything is sent: exit 64, `Error: ...` and the usage line on stderr."""
    assert (result.returncode, result.stdout) == (64, ""), (result.argv, result.returncode, result.stderr)
    assert result.stderr.startswith(f"Error: {message}\n" if message else "Error: "), result.stderr
    assert f"\nUsage: {result.program} " in result.stderr, result.stderr


def _lists(cli, leaf):
    group, name = leaf.split()
    listing = cli.local(group, "--help")
    assert (listing.returncode, listing.stderr) == (0, ""), leaf
    assert re.search(rf"^  {name}\s", listing.stdout, re.MULTILINE), listing.stdout
    own = cli.local(group, name, "--help")
    assert (own.returncode, own.stderr) == (0, ""), leaf
    assert f"USAGE: {own.program} {leaf}" in own.stdout, own.stdout


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:session progress", "cli:phone pair", "cli:phone list", "cli:phone remove", "cli:phone push",
                    "cli:question answer", "cli:question presence")
def test_help_lists_the_v046_subcommands(cli):
    for leaf in ("session progress", "phone pair", "phone list", "phone remove", "phone push", "question answer",
                 "question presence"):
        _lists(cli, leaf)
    root = cli.local("--help").stdout
    assert re.search(r"^  phone\s", root, re.MULTILINE), root
    assert not re.search(r"^  question\s", root, re.MULTILINE), root


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:phone pair", "cli:phone list", "cli:phone remove", "cli:phone push")
@pytest.mark.parametrize(
    "argv", [["pair", "--socket", "/s"], ["list", "--socket", "/s"], ["remove"], ["push"]], ids=lambda argv: argv[0]
)
def test_the_phone_commands_are_local_and_need_their_arguments(cli, argv):
    _usage(cli.local("phone", *argv))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:phone pair")
@pytest.mark.parametrize(
    ("argv", "message"),
    [
        pytest.param(["--port", "65536"], "--port must be 1 to 65535", id="port"),
        pytest.param(["--address", "user@box"], "--address must be one IP address or DNS name", id="address"),
    ],
)
def test_phone_pair_refuses_what_no_phone_can_dial(cli, argv, message):
    _usage(cli.local("phone", "pair", *argv), message)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:question answer", "cli:question presence")
def test_the_question_commands_refuse_before_sending(cli):
    """The answer comes on standard input, never on the command line."""
    _usage(cli("question", "answer", "--pane-id", NEVER_ISSUED, input="yes"),
           "the answer must be a JSON presentation answer naming a button")
    _usage(cli("question", "answer", "--pane-id", NEVER_ISSUED, "--button", "send"))
    _usage(cli("question", "presence", "--pane-id", NEVER_ISSUED))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:ask")
@pytest.mark.parametrize(
    ("extra", "message"),
    [
        pytest.param(["--agent-token", "T"], "--agent-token requires --agent-question", id="token-alone"),
        pytest.param(["--agent-question"], "--agent-question requires --pane or --pane-id", id="no-pane"),
        pytest.param(["--agent-question", "--pane", "left", "--follow"], "--agent-question does not take --follow",
                     id="follow"),
        pytest.param(["--agent-question", "--pane-id", "T", "--style", "gui"],
                     "--agent-question takes only the terminal style", id="gui"),
    ],
)
def test_an_agent_question_refuses_the_options_that_do_not_go_with_it(cli, extra, message):
    _usage(cli("ask", "Where?", "--button", "a=A", *extra), message)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:ask", "cli:question answer", "cli:question presence", "ask.agent", "question.answer",
                    "question.presence")
def test_the_question_commands_print_the_answer_of_the_app(cli, ctl):
    """No phone is paired, so the app holds no question."""
    session = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(session, "left")

    def refused(result, error):
        assert (result.returncode, result.stdout, result.stderr) == (1, "", f"error: {error}\n"), result.argv

    asked = ["ask", "Where?", "--button", "a=A", "--agent-question", "--target", session, "--pane", "left"]
    refused(cli(*asked), "not presented")
    assert cli(*asked, "--json").json() == {"ok": False, "error": "not presented"}
    answer = '{"id":"q1","owner":0,"button":"send"}'
    refused(cli("question", "answer", "--pane-id", NEVER_ISSUED, input=answer), "question ended")
    for extra in ([], ["--close"]):
        marked = cli("question", "presence", "--pane-id", NEVER_ISSUED, "--viewer", "phone-1", *extra)
        assert (marked.returncode, marked.stderr) == (0, ""), marked.argv
    assert_ok(ctl.request("session.close", session))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:keymap check")
def test_keymap_check_reads_a_file_without_the_app(cli, tmp_path):
    good, bad = tmp_path / "good.conf", tmp_path / "bad.conf"
    good.write_text("# nothing mapped\n")
    bad.write_text("bogus line\n")
    result = cli.local("keymap", "check", str(good))
    assert (result.returncode, result.stdout, result.stderr) == (0, "ok\n", ""), result.argv
    result = cli.local("keymap", "check", str(bad))
    assert (result.returncode, result.stderr) == (1, ""), result.argv
    assert "line 1: " in result.stdout, result.stdout
    _usage(cli.local("keymap", "check"))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:keymap check")
def test_keymap_check_refuses_a_missing_or_non_utf8_file(cli, tmp_path):
    """The path was named, so a missing file is an error, not a clean keymap."""
    missing, binary = tmp_path / "missing.conf", tmp_path / "binary.conf"
    binary.write_bytes(b"map\xff\xfe")
    for path in (missing, binary):
        result = cli.local("keymap", "check", str(path))
        assert (result.returncode, result.stdout) == (1, ""), result.argv
        assert result.stderr.startswith(f"Error: could not read {path}: "), result.stderr


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:keymap check")
def test_keymap_check_prints_each_diagnostic_on_its_own_line(cli, tmp_path):
    bad = tmp_path / "bad.conf"
    bad.write_text("# header\nmapp cmd+k clear\nmap cmd+shift+e no_such_action\n")
    result = cli.local("keymap", "check", str(bad))
    assert (result.returncode, result.stderr) == (1, ""), result.argv
    assert result.stdout.splitlines() == ["line 2: unknown verb 'mapp'", "line 3: unknown action 'no_such_action'"]


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:keymap check")
def test_keymap_check_takes_escapes_before_a_comment_and_refuses_a_socket(cli, tmp_path):
    escaped = tmp_path / "escaped.conf"
    escaped.write_text('map cmd+shift+e no_such\\ #42 # note\nmap cmd+shift+f "Fix \\"Open #42\\"" # note\n')
    result = cli.local("keymap", "check", str(escaped))
    assert (result.returncode, result.stderr) == (1, ""), result.argv
    assert result.stdout.splitlines() == [
        "line 1: unknown action 'no_such\\ #42'",
        "line 2: unknown action '\"Fix \\\"Open #42\\\"\"'",
    ]
    _usage(cli.local("keymap", "check", str(escaped), "--socket", str(tmp_path / "s")))


@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:remote list", "remote.list")
def test_remote_list_takes_no_window(cli):
    _lists(cli, "remote list")
    _usage(cli("remote", "list", "--window", "active"))


@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:remote list", "remote.list")
def test_remote_list_prints_that_the_file_lists_no_host(cli):
    result = cli("remote", "list")
    assert (result.returncode, result.stdout, result.stderr) == (0, "(no remotes)\n", ""), result.argv


@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:session close")
@pytest.mark.parametrize(
    ("argv", "message"),
    [
        pytest.param([], "--expect-companions requires one --target with a full session UUID", id="no-target"),
        pytest.param(["--target", NEVER_ISSUED], "--expect-companions requires a full UUID for --window", id="no-window"),
        pytest.param(["--target", NEVER_ISSUED, "--window", WINDOW, "--undoable"],
                     "--expect-companions cannot be combined with --undoable or --terminate", id="undoable"),
        pytest.param(["--target", NEVER_ISSUED, "--window", WINDOW, "--terminate"],
                     "--expect-companions cannot be combined with --undoable or --terminate", id="terminate"),
        pytest.param(["--target", NEVER_ISSUED, "--window", WINDOW, "--op-id", "op", "--epoch", "e"],
                     "--expect-companions cannot be combined with catalog operation options", id="operation"),
    ],
)
def test_a_checked_close_refuses_before_sending(cli, argv, message):
    _usage(cli("session", "close", "--expect-companions", "", *argv), message)


@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:session close", "session.close.checked")
def test_a_checked_close_prints_ok(cli, ctl):
    (window,) = window_ids(ctl.request("window.list"))
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    result = cli("session", "close", "--target", sid, "--window", window, "--expect-companions", "")
    assert (result.returncode, result.stdout, result.stderr) == (0, "ok\n", ""), result.argv
    assert sid not in session_ids(ctl.tree())


def _group(ctl, companions):
    parent = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(parent, "left")
    return parent, [assert_ok(ctl.request("session.companion.new", parent, noSelect=True))["id"]
                    for _ in range(companions)]


def _checked_close(cli, window, parent, companions):
    return cli("session", "close", "--target", parent, "--window", window, "--expect-companions", ",".join(companions))


def _refused(result, error):
    assert (result.returncode, result.stdout, result.stderr) == (1, "", f"error: {error}\n"), result.argv


@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:session close", "session.close.checked", "recent.list")
@pytest.mark.parametrize("companions", [0, 1, 2])
def test_a_checked_close_closes_the_group_only_with_its_exact_companions(cli, ctl, companions):
    """A short or a long list closes nothing; the exact list in any order closes the group into one Open Recent
    entry."""
    (window,) = window_ids(ctl.request("window.list"))
    parent, group = _group(ctl, companions)
    members = {parent, *group}
    for wrong in ([*group, NEVER_ISSUED], *([group[1:]] if group else [])):
        _refused(_checked_close(cli, window, parent, wrong), "session companions changed; read tree before retrying")
        assert members <= set(session_ids(ctl.tree()))

    before = {entry["id"] for entry in assert_ok(ctl.request("recent.list"))["recent"]}
    result = _checked_close(cli, window, parent, group[::-1])
    printed = f"{len(members)} sessions\n" if group else "ok\n"
    assert (result.returncode, result.stdout, result.stderr) == (0, printed, ""), result.argv
    assert not members & set(session_ids(ctl.tree()))
    added = [entry for entry in assert_ok(ctl.request("recent.list"))["recent"] if entry["id"] not in before]
    assert [set(entry["sessionIDs"]) for entry in added] == [members], added


@pytest.mark.since("0.47.0")
@pytest.mark.covers("cli:session close", "session.close.checked", "session.undo")
def test_a_checked_close_refuses_a_group_whose_companion_waits_for_undo(cli, ctl):
    (window,) = window_ids(ctl.request("window.list"))
    parent, (pending, kept) = _group(ctl, 2)
    undo = assert_ok(ctl.request("session.close", pending, undoable=True))["undoID"]
    _refused(_checked_close(cli, window, parent, [kept]), "session group has companions pending undo")
    assert {parent, kept} <= set(session_ids(ctl.tree()))

    assert_ok(ctl.request("session.undo", undo))
    result = _checked_close(cli, window, parent, [kept, pending])
    assert (result.returncode, result.stdout, result.stderr) == (0, "3 sessions\n", ""), result.argv
    assert not {parent, pending, kept} & set(session_ids(ctl.tree()))


@pytest.mark.since("0.47.1")
@pytest.mark.covers("cli:sidebar workspace-weight")
def test_workspace_weight_refuses_an_unknown_weight_before_sending(cli):
    _lists(cli, "sidebar workspace-weight")
    _usage(cli("sidebar", "workspace-weight", "heavy"),
           "weight must be light, regular, medium, semibold, or bold")


@pytest.mark.since("0.47.1")
@pytest.mark.covers("cli:sidebar workspace-weight", "sidebar.workspace-weight")
def test_workspace_weight_prints_the_weight_it_set(cli, ctl):
    before = ctl.tree()["tree"]["sidebarWorkspaceWeight"]
    try:
        result = cli("sidebar", "workspace-weight", "semibold")
        assert (result.returncode, result.stdout, result.stderr) == (0, "semibold\n", ""), result.argv
        assert ctl.tree()["tree"]["sidebarWorkspaceWeight"] == "semibold"
        assert cli("sidebar", "workspace-weight", "bold", "--json").json() == {"ok": True, "result": {"text": "bold"}}
        assert ctl.tree()["tree"]["sidebarWorkspaceWeight"] == "bold"
        _usage(cli("sidebar", "workspace-weight"))
        _usage(cli("sidebar", "workspace-weight", "bold", "--window", "active"))
        assert ctl.tree()["tree"]["sidebarWorkspaceWeight"] == "bold"
    finally:
        assert_ok(ctl.request("sidebar.workspace-weight", mode=before))


test_workspace_weight_prints_the_weight_it_set_below_the_level = ported_ahead(
    test_workspace_weight_prints_the_weight_it_set
)
test_the_phone_commands_are_local_and_need_their_arguments_below_the_level = ported_ahead(
    test_the_phone_commands_are_local_and_need_their_arguments
)
test_phone_pair_refuses_what_no_phone_can_dial_below_the_level = ported_ahead(
    test_phone_pair_refuses_what_no_phone_can_dial
)
test_the_question_commands_refuse_before_sending_below_the_level = ported_ahead(
    test_the_question_commands_refuse_before_sending
)
test_an_agent_question_refuses_the_options_that_do_not_go_with_it_below_the_level = ported_ahead(
    test_an_agent_question_refuses_the_options_that_do_not_go_with_it
)
test_the_question_commands_print_the_answer_of_the_app_below_the_level = ported_ahead(
    test_the_question_commands_print_the_answer_of_the_app
)
