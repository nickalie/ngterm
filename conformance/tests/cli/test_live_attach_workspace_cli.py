"""`ngtermctl live attach --workspace|--workspace-name|--create-workspace` (upstream's #1049): a row that stands alone
goes into that workspace of the window instead of its current one, with `session new`'s rules and wording. A
contradictory pair is refused before anything is sent, and the server refuses it again before the host is asked. A
missing name without `--create-workspace` fails after discovery with nothing created; with it, the workspace is added
once the row can be placed."""

import re
from typing import Any

import pytest
from agterm_conformance.match import assert_error, assert_ok, named_workspaces, session_ids, sessions, workspaces
from agterm_conformance.plugin import Cli, Ctl

pytestmark = pytest.mark.since("0.44.0")

UNUSED_HOST = "unused.invalid"
ATTACH_INTO_A_WORKSPACE_IS_REFUSED = pytest.mark.upstream_bug(
    "attach-into-a-workspace-is-refused",
    reason="since #1182 attachRemoteSession (ControlServer+Zmx.swift) and attachRemoteGroup "
    "(ControlServer+RemoteGroup.swift) take a `recordsHistory` too, so neither is the ControlActions requirement with "
    "a workspace, whose default in ControlActionsDefaults.swift refuses the option as not supported on this platform",
)
CONTRADICTIONS = [
    pytest.param(
        ["--workspace", "w", "--workspace-name", "api"],
        "use either --workspace or --workspace-name, not both",
        id="id-and-name",
    ),
    pytest.param(["--create-workspace"], "--create-workspace requires --workspace-name", id="create-alone"),
    pytest.param(
        ["--workspace", "w", "--create-workspace"], "--create-workspace requires --workspace-name", id="create-with-id"
    ),
]


def _usage(result, message: str) -> None:
    """Refused before anything is sent: exit 64, `Error: ...` and the usage line on stderr."""
    assert (result.returncode, result.stdout) == (64, ""), (result.argv, result.returncode, result.stderr)
    assert result.stderr.startswith(f"Error: {message}\n"), result.stderr
    assert f"\nUsage: {result.program} " in result.stderr, result.stderr


@pytest.mark.covers("cli:live attach")
def test_help_lists_the_workspace_options(cli):
    help_text = cli.local(*cli.vocabulary.cli("live", "attach", "--help")).stdout
    for option in ("--workspace <workspace>", "--workspace-name <workspace-name>", "--create-workspace"):
        assert re.search(rf"^  {re.escape(option)}\s", help_text, re.MULTILINE), help_text


@pytest.mark.parametrize("companions", [[], ["--companions"]], ids=["single", "group"])
@pytest.mark.parametrize(("flags", "message"), CONTRADICTIONS)
@pytest.mark.covers("cli:live attach")
def test_a_contradictory_workspace_is_refused_before_anything_is_sent(cli, flags, message, companions):
    _usage(cli(*cli.vocabulary.cli("live", "attach", UNUSED_HOST, "S", *companions, *flags)), message)


@pytest.mark.parametrize("name", ["live.attach", "live.attach.group"])
@pytest.mark.parametrize(
    ("fields", "message"),
    [
        ({"workspace": "w", "workspaceName": "api"}, "use either --workspace or --workspace-name, not both"),
        ({"createWorkspace": True}, "--create-workspace requires --workspace-name"),
        ({"workspace": "w", "createWorkspace": True}, "--create-workspace requires --workspace-name"),
        ({"workspaceName": " "}, "workspace name must not be blank"),
    ],
    ids=["id-and-name", "create-alone", "create-with-id", "blank-name"],
)
@pytest.mark.covers("live.attach", "live.attach.group")
def test_the_server_refuses_a_contradictory_workspace_before_the_host_is_asked(ctl, name, fields, message):
    """`unused.invalid` never resolves: a refusal that reached ssh would name the host instead."""
    assert_error(ctl.request(ctl.vocabulary.command(name), "S", host=UNUSED_HOST, **fields), message)


def _cli(adapter: Any, viewer: Ctl) -> Cli:
    return Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)


def _workspace_named(tree: Any, name: str) -> Any:
    return next((node for node in named_workspaces(tree) if node.get("name") == name), None)


@pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell")
@pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live")
@pytest.mark.covers("cli:live attach", "field:tree.workspace.name")
@ATTACH_INTO_A_WORKSPACE_IS_REFUSED
def test_an_attach_lands_in_the_named_workspace_created_only_when_asked(adapter, remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    cli = _cli(adapter, viewer)
    name = "attach-into-named"
    sid = assert_ok(origin.request("session.new", name="attach-into-named"))["id"]
    rows: list[str] = []
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        current = viewer.tree()

        missing = cli(*cli.vocabulary.cli("live", "attach", remote_origin.host, sid, "--workspace-name", name))
        assert (missing.returncode, missing.stdout) == (1, ""), missing
        assert missing.stderr == f'error: no workspace named "{name}" (pass --create-workspace to add it)\n', missing
        assert _workspace_named(viewer.tree(), name) is None
        assert [n["id"] for n in sessions(viewer.tree())] == [n["id"] for n in sessions(current)]

        created = cli(*cli.vocabulary.cli(
            "live", "attach", remote_origin.host, sid, "--workspace-name", name, "--create-workspace"
        ))
        assert created.returncode == 0, created
        row = created.stdout.strip()
        rows.append(row)
        tree = viewer.wait_tree(lambda tree: (_workspace_named(tree, name) or {}).get("sessions"))
        assert [node["id"] for node in _workspace_named(tree, name)["sessions"]] == [row]
        assert next(n for n in sessions(viewer.tree()) if n["id"] == row)["remoteSessionID"] == sid
    finally:
        for row in rows:
            viewer.request("session.close", row)
        origin.request("session.close", sid)
        if (workspace := _workspace_named(viewer.tree(), name)) is not None:
            viewer.request("workspace.delete", workspace["id"])


def _served(origin: Ctl, sids: list[str], name: str, parent: str | None = None) -> str:
    """A session the origin runs and lists for viewers: top-level, or a companion of `parent`. Its id goes into `sids`
    before the waits, so the caller's cleanup closes it when a wait fails."""
    if parent is None:
        sid = assert_ok(origin.request("session.new", name=name, noSelect=True))["id"]
    else:
        sid = assert_ok(origin.request("session.companion.new", parent, name=name, noSelect=True))["id"]
    sids.append(sid)
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _workspace_of(tree: Any, row: str) -> Any:
    return next((node for node in workspaces(tree) if row in {s["id"] for s in node["sessions"]}), None)


def _attached(cli: Cli, host: str, sid: str, *flags: str) -> str:
    """The row the attach answers with: the first line, before a group's `companion -> row` lines."""
    result = cli(*cli.vocabulary.cli("live", "attach", host, sid, *flags))
    assert result.returncode == 0, result
    return result.stdout.splitlines()[0]


def _close_rows_of(viewer: Ctl, sids: set[str]) -> None:
    """Every viewer row that shows one of `sids`, wherever it landed."""
    for node in sessions(viewer.tree()):
        if node.get("remoteSessionID") in sids:
            viewer.request("session.close", node["id"])


def _delete_workspaces_named(viewer: Ctl, *names: str) -> None:
    for name in names:
        if (workspace := _workspace_named(viewer.tree(), name)) is not None:
            viewer.request("workspace.delete", workspace["id"])


@pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell")
@pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live")
@pytest.mark.covers("cli:live attach", "field:tree.workspace.root")
@ATTACH_INTO_A_WORKSPACE_IS_REFUSED
def test_an_attach_lands_in_the_workspace_an_id_or_root_names(adapter, remote_origin, remote_viewer):
    """Not the window's current workspace, which is the newest one here."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    cli = _cli(adapter, viewer)
    sids: list[str] = []
    try:
        named = assert_ok(viewer.request("workspace.new", name="attach-by-id"))["id"]
        target = assert_ok(viewer.request("workspace.new", name="attach-current"))["id"]
        assert next(node for node in workspaces(viewer.tree()) if node["id"] == target).get("active") is True
        _served(origin, sids, "attach-by-id")
        _served(origin, sids, "attach-root")

        by_id = _attached(cli, remote_origin.host, sids[0], "--workspace", named[:8])
        tree = viewer.wait_tree(lambda tree: _workspace_of(tree, by_id))
        assert _workspace_of(tree, by_id)["id"] == named

        at_root = _attached(cli, remote_origin.host, sids[1], "--workspace", "root")
        tree = viewer.wait_tree(lambda tree: _workspace_of(tree, at_root))
        assert _workspace_of(tree, at_root).get("root") is True
        assert session_ids(tree, target) == []
    finally:
        _close_rows_of(viewer, set(sids))
        for sid in sids:
            origin.request("session.close", sid)
        _delete_workspaces_named(viewer, "attach-by-id", "attach-current")


@pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell")
@pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live")
@pytest.mark.covers("cli:live attach", "field:tree.workspace.name", "field:tree.session.parent")
@ATTACH_INTO_A_WORKSPACE_IS_REFUSED
def test_a_group_lands_in_the_named_workspace_and_a_late_companion_joins_it(adapter, remote_origin, remote_viewer):
    """The parent and its companion go into the new workspace. A companion that joins its parent's row stays in that
    workspace and adds none."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    cli = _cli(adapter, viewer)
    name, unused = "attach-group-named", "attach-never-made"
    sids: list[str] = []
    try:
        parent = _served(origin, sids, "attach-group-parent")
        member = _served(origin, sids, "attach-group-member", parent)
        row = _attached(
            cli, remote_origin.host, parent, "--companions", "--workspace-name", name, "--create-workspace"
        )
        tree = viewer.wait_tree(
            lambda tree: len((_workspace_named(tree, name) or {}).get("sessions", [])) == 2
        )
        shown = {s["remoteSessionID"]: s for s in _workspace_named(tree, name)["sessions"]}
        assert set(shown) == {parent, member}
        assert shown[parent]["id"] == row
        assert shown[member]["parent"] == row

        late = _served(origin, sids, "attach-group-late", parent)
        joined = _attached(cli, remote_origin.host, late, "--workspace-name", unused, "--create-workspace")
        tree = viewer.wait_tree(lambda tree: _workspace_of(tree, joined))
        assert _workspace_of(tree, joined)["name"] == name
        assert next(s for s in sessions(tree) if s["id"] == joined)["parent"] == row
        assert _workspace_named(tree, unused) is None
    finally:
        _close_rows_of(viewer, set(sids))
        for sid in reversed(sids):
            origin.request("session.close", sid)
        _delete_workspaces_named(viewer, name, unused)


@pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell")
@pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live")
@pytest.mark.requires("live-attach-one-row", reason="upstream's live attach adds a second row for a shown session")
@pytest.mark.covers("cli:live attach", "field:tree.workspace.name")
def test_a_shown_session_answers_with_its_row_and_adds_no_workspace(adapter, remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    cli = _cli(adapter, viewer)
    name, unused = "attach-shown-named", "attach-shown-never-made"
    sids: list[str] = []
    try:
        sid = _served(origin, sids, "attach-shown")
        row = _attached(cli, remote_origin.host, sid, "--workspace-name", name, "--create-workspace")
        viewer.wait_tree(lambda tree: _workspace_of(tree, row))

        assert _attached(cli, remote_origin.host, sid, "--workspace-name", unused, "--create-workspace") == row
        assert _workspace_named(viewer.tree(), unused) is None
    finally:
        _close_rows_of(viewer, set(sids))
        for sid in sids:
            origin.request("session.close", sid)
        _delete_workspaces_named(viewer, name, unused)
