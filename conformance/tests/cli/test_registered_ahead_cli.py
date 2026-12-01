"""What a build below 0.43.0 answers for the v0.43 to v0.45 commands and subcommands it registers ahead of their
features: the CLI lists each, a run with valid arguments reaches the app and prints its refusal, and nothing changes;
never a success, a hang or a crash. These are the build's own interim answers, so the module skips on a build at that
level (the reference too), which the since-marked tests hold instead (test_v045_cli.py and, in tests/protocol,
test_v045_shapes.py). The task that builds a command removes its case here with its id in the ratchet; the task that
raises the build's level removes the module."""

import re

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids, window_ids, workspace_ids

LEVEL = "0.43.0"

LEAVES = [
    "session undo",
    "session overlay files",
    "session overlay expand",
    "update check",
    "paste receive",
]


@pytest.fixture(autouse=True, scope="module")
def _below_the_level(adapter):
    if adapter.profile.at_level(LEVEL):
        level = adapter.profile.parity_level
        pytest.skip(f"{adapter.name} is at {level}: the since-marked v0.43 to v0.45 tests hold these commands")


@pytest.fixture
def row(ctl):
    """A workspace with a session and a companion of it, by the words the cases name them with."""
    wid = assert_ok(ctl.request("workspace.new", name="registered ahead"))["id"]
    sid = assert_ok(ctl.request("session.new", workspace=wid))["id"]
    other = assert_ok(ctl.request("session.new", workspace=wid))["id"]
    ctl.wait_mounted(sid, "left")
    companion = assert_ok(ctl.request("session.companion.new", sid, noSelect=True))["id"]
    yield {"SESSION": sid, "OTHER": other, "COMPANION": companion}
    assert_ok(ctl.request("workspace.delete", wid))


def _holds(ctl):
    tree = ctl.tree()
    rows = [
        (node["id"], node["name"], node.get("parent"), bool(node.get("htmlOverlays")))
        for node in (find_session(tree, sid) for sid in session_ids(tree))
    ]
    return workspace_ids(tree), rows, window_ids(ctl.request("window.list"))


def _refused(result, error):
    """A server refusal: exit 1, `error: <text>` on stderr, nothing on stdout."""
    assert (result.returncode, result.stdout, result.stderr) == (1, "", f"error: {error}\n"), result.argv


def _failed(result, message):
    """A local failure: exit 1, `Error: <message>` on stderr and no usage block under it."""
    assert (result.returncode, result.stdout, result.stderr) == (1, "", f"Error: {message}\n"), result.argv


def test_help_lists_the_v045_subcommands_and_options(cli):
    for leaf in LEAVES:
        *groups, name = leaf.split()
        listing = cli.local(*groups, "--help")
        assert (listing.returncode, listing.stderr) == (0, ""), leaf
        assert re.search(rf"^  {name}\s", listing.stdout, re.MULTILINE), listing.stdout
        own = cli.local(*groups, name, "--help")
        assert (own.returncode, own.stderr) == (0, ""), leaf
        assert f"USAGE: {own.program} {leaf}" in own.stdout, own.stdout
    root = cli.local("--help").stdout
    for group in ("update", "paste"):
        assert re.search(rf"^  {group}\s", root, re.MULTILINE), root
    for words, options in [
        (("session", "new"), ("--remote <remote>", "--origin-window <origin-window>")),
        (("session", "move"), ("--parent <parent>", "--index <index>", "--top-level")),
        (("session", "paste"), ("--stdin", "--pane-id <pane-id>")),
    ]:
        text = cli.local(*words, "--help").stdout
        for option in options:
            assert re.search(rf"^  {re.escape(option)}\s", text, re.MULTILINE), text


@pytest.mark.parametrize(
    ("argv", "command", "stdin"),
    [
        pytest.param(["session", "undo", "--target", "U1"], "session.undo", None, id="session-undo"),
        pytest.param(["session", "new", "--remote", "buildbox"], "session.remote.new", None, id="remote-new"),
        pytest.param(["session", "move", "--target", "COMPANION", "--parent", "OTHER"], "session.companion.move", None,
                     id="companion-move"),
        pytest.param(["session", "move", "--target", "COMPANION", "--top-level"], "session.companion.promote", None,
                     id="companion-promote"),
        pytest.param(["session", "paste", "--stdin", "--target", "SESSION"], "session.paste.text", "hi",
                     id="paste-text"),
        pytest.param(["session", "overlay", "files", "--go", "1", "--target", "SESSION"], "session.overlay.files",
                     None, id="overlay-files"),
        pytest.param(["session", "overlay", "expand", "on", "--target", "SESSION"], "session.overlay.expand", None,
                     id="overlay-expand"),
        pytest.param(["update", "check"], "update.check", None, id="update-check"),
    ],
)
def test_a_command_registered_ahead_of_its_feature_is_refused_by_name(cli, ctl, row, argv, command, stdin):
    argv = [row.get(word, word) for word in argv]
    before = _holds(ctl)
    refusal = f"{command} is not supported by this host"
    _refused(cli(*argv, input=stdin), refusal)
    raw = cli(*argv, "--json", input=stdin)
    assert (raw.returncode, raw.stderr) == (1, ""), raw
    assert raw.json() == {"ok": False, "error": refusal}
    assert _holds(ctl) == before


@pytest.mark.parametrize(
    ("command", "target", "args"),
    [
        pytest.param("session.terminate", "SESSION", {}, id="terminate"),
        pytest.param("live.kill.pane", "SESSION", {"pane": "left", "force": True, "paneID": "T"}, id="kill-pane"),
    ],
)
def test_a_wire_command_without_its_subcommand_yet_is_refused_by_name(ctl, row, command, target, args):
    before = _holds(ctl)
    response = ctl.request(command, row[target], **args)
    assert_error(response, f"{command} is not supported by this host")
    assert response.result is None, response.raw
    assert _holds(ctl) == before


def test_paste_receive_refuses_until_its_staging_lands(cli):
    """Local-only: nothing is connected to."""
    _failed(cli.local("paste", "receive", input=""), "paste receive is not supported by this build")
