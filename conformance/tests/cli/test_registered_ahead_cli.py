"""What a build below 0.46.0 answers for the v0.46 and v0.47 commands and subcommands it registers ahead of their
features: the CLI lists each, a run with valid arguments prints the app's refusal, a local subcommand says that the
build lacks it, and nothing changes. These are the build's own interim answers, so the module skips on a build at that
level (the reference too), which the since-marked tests hold instead (test_v047_cli.py and, in tests/protocol,
test_v047_shapes.py). The task that builds a command removes its case here with its id in the ratchet; the task that
raises the build's level removes the module."""

import re

import pytest
from agterm_conformance.match import assert_ok, find_session, session_ids, window_ids, workspace_ids
from agterm_conformance.plugin import Cli, Ctl

LEVEL = "0.46.0"
ANSWER = '{"id":"q1","owner":0,"button":"send"}'

LEAVES = [
    "session progress",
    "sidebar workspace-weight",
    "keymap check",
    "remote list",
    "phone pair",
    "phone list",
    "phone remove",
    "phone push",
]
HIDDEN = ["question answer", "question presence"]


@pytest.fixture(autouse=True, scope="module")
def _below_the_level(adapter):
    if adapter.profile.at_level(LEVEL):
        level = adapter.profile.parity_level
        pytest.skip(f"{adapter.name} is at {level}: the since-marked v0.46 and v0.47 tests hold these commands")


@pytest.fixture
def row(ctl):
    """A workspace with one session, by the words the cases name them with."""
    (window,) = window_ids(ctl.request("window.list"))
    wid = assert_ok(ctl.request("workspace.new", name="registered ahead"))["id"]
    sid = assert_ok(ctl.request("session.new", workspace=wid))["id"]
    tree = ctl.wait_mounted(sid, "left")
    (pane,) = [node["paneID"] for node in find_session(tree, sid)["surfaces"] if node["kind"] == "left"]
    yield {"SESSION": sid, "WINDOW": window, "PANE": pane}
    assert_ok(ctl.request("workspace.delete", wid))


def _holds(ctl):
    tree = ctl.tree()
    rows = [(node["id"], node["name"]) for node in (find_session(tree, sid) for sid in session_ids(tree))]
    return workspace_ids(tree), rows, window_ids(ctl.request("window.list")), tree.get("askPending")


def _own_help(cli, leaf):
    own = cli.local(*leaf.split(), "--help")
    assert (own.returncode, own.stderr) == (0, ""), leaf
    assert f"USAGE: {own.program} {leaf}" in own.stdout, own.stdout
    return own.stdout


def test_help_lists_the_v047_subcommands_and_options(cli):
    for leaf in LEAVES:
        group, name = leaf.split()
        listing = cli.local(group, "--help")
        assert (listing.returncode, listing.stderr) == (0, ""), leaf
        assert re.search(rf"^  {name}\s", listing.stdout, re.MULTILINE), listing.stdout
        _own_help(cli, leaf)
    for leaf in HIDDEN:
        _own_help(cli, leaf)
    root = cli.local("--help").stdout
    for group in ("phone", "remote"):
        assert re.search(rf"^  {group}\s", root, re.MULTILINE), root
    assert not re.search(r"^  question\s", root, re.MULTILINE), root
    for words, options in [
        (("session", "close"), ("--expect-companions <expect-companions>",)),
        (("ask", "open"), ("--agent-question", "--agent-token <agent-token>")),
    ]:
        text = cli.local(*words, "--help").stdout
        for option in options:
            assert re.search(rf"^  {re.escape(option)}\s", text, re.MULTILINE), text


@pytest.mark.parametrize(
    ("argv", "command", "stdin"),
    [
        pytest.param(["session", "progress", "set", "42", "--target", "SESSION"], "session.progress", None,
                     id="progress"),
        pytest.param(["session", "close", "--target", "SESSION", "--window", "WINDOW", "--expect-companions", ""],
                     "session.close.checked", None, id="checked-close"),
        pytest.param(["sidebar", "workspace-weight", "bold"], "sidebar.workspace-weight", None, id="workspace-weight"),
        pytest.param(["ask", "Where?", "--button", "a=A", "--agent-question", "--target", "SESSION", "--pane", "left"],
                     "ask.agent", None, id="agent-question"),
        pytest.param(["remote", "list"], "remote.list", None, id="remote-list"),
        pytest.param(["question", "answer", "--pane-id", "PANE"], "question.answer", ANSWER, id="question-answer"),
        pytest.param(["question", "presence", "--pane-id", "PANE", "--viewer", "v"], "question.presence", None,
                     id="question-presence"),
    ],
)
def test_a_command_registered_ahead_of_its_feature_is_refused_by_name(cli, ctl, row, argv, command, stdin):
    argv = [row.get(word, word) for word in argv]
    before = _holds(ctl)
    refusal = f"{command} is not supported by this host"
    plain = cli(*argv, input=stdin)
    assert (plain.returncode, plain.stdout, plain.stderr) == (1, "", f"error: {refusal}\n"), plain.argv
    raw = cli(*argv, "--json", input=stdin)
    assert (raw.returncode, raw.stderr) == (1, ""), raw
    assert raw.json() == {"ok": False, "error": refusal}
    assert _holds(ctl) == before


@pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell")
@pytest.mark.parametrize("remote_origin", ["headless"], indirect=True)
def test_a_server_with_no_window_refuses_each_command_by_name_and_keeps_its_session(adapter, remote_origin):
    """A script on a server runs the same commands against `ngterm-headless`. A command that the server never serves
    names the server; the others give the desktop's answer."""
    cli, origin = Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name), Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    tree = origin.wait_mounted(sid, "left")
    (pane,) = [node["paneID"] for node in find_session(tree, sid)["surfaces"] if node["kind"] == "left"]
    unserved = "is not available on ngterm-headless"
    unbuilt = "is not supported by this host"
    window = "11111111-2222-4333-8444-555555555555"
    before = session_ids(tree)
    for argv, refusal, stdin in (
        (["sidebar", "workspace-weight", "bold"],
         f"sidebar.workspace-weight {unserved}: it drives a window on the machine showing it", None),
        (["session", "close", "--target", sid, "--window", window, "--expect-companions", ""],
         f"session.close.checked {unserved}", None),
        (["remote", "list"], f"remote.list {unserved}", None),
        (["session", "progress", "set", "42", "--target", sid], f"session.progress {unbuilt}", None),
        (["ask", "Where?", "--button", "a=A", "--agent-question", "--pane-id", pane], f"ask.agent {unbuilt}", None),
        (["question", "answer", "--pane-id", pane], f"question.answer {unbuilt}", ANSWER),
        (["question", "presence", "--pane-id", pane, "--viewer", "v"], f"question.presence {unbuilt}", None),
    ):
        plain = cli(*argv, input=stdin)
        assert (plain.returncode, plain.stdout, plain.stderr) == (1, "", f"error: {refusal}\n"), plain.argv
        raw = cli(*argv, "--json", input=stdin)
        assert (raw.returncode, raw.stderr) == (1, ""), raw
        assert raw.json() == {"ok": False, "error": refusal}
    assert session_ids(origin.tree()) == before
    assert_ok(origin.request("session.close", sid))


@pytest.mark.parametrize(
    "argv",
    [
        pytest.param(["keymap", "check", "keymap.conf"], id="keymap-check"),
        pytest.param(["phone", "pair"], id="phone-pair"),
        pytest.param(["phone", "list"], id="phone-list"),
        pytest.param(["phone", "remove", "Pixel"], id="phone-remove"),
        pytest.param(["phone", "push", "--key", "ssh-ed25519 AAAA"], id="phone-push"),
    ],
)
def test_a_local_subcommand_without_its_feature_says_that_the_build_lacks_it(cli, argv):
    """Local-only: nothing is connected to."""
    result = cli.local(*argv, input="")
    error = f"Error: {argv[0]} {argv[1]} is not supported by this build\n"
    assert (result.returncode, result.stdout, result.stderr) == (1, "", error), result.argv
