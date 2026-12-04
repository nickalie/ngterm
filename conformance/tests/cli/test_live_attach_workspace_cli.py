"""`ngtermctl live attach --workspace|--workspace-name|--create-workspace` (upstream's #1049): a row that stands alone
goes into that workspace of the window instead of its current one, with `session new`'s rules and wording. A
contradictory pair is refused before anything is sent, and the server refuses it again before the host is asked. A
missing name without `--create-workspace` fails after discovery with nothing created; with it, the workspace is added
once the row can be placed."""

import re
from typing import Any

import pytest
from agterm_conformance.match import assert_error, assert_ok, named_workspaces, sessions
from agterm_conformance.plugin import Cli, Ctl

pytestmark = pytest.mark.since("0.44.0")

UNUSED_HOST = "unused.invalid"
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
