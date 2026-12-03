"""`root` names the top-level sessions (agterm v0.44.0) on the command line, as it does on the wire."""

import json

import pytest
from agterm_conformance.match import assert_ok, session_ids, workspace_ids, workspaces

pytestmark = pytest.mark.since("0.44.0")


def _root(ctl):
    *_, root = workspaces(ctl.tree())
    assert root.get("root") is True, root
    return root["id"]


def _ran(result):
    assert (result.returncode, result.stderr) == (0, ""), (result.argv, result.stderr)
    return result.stdout


def _result(result):
    """A `--json` reply's result: the server's own `{"ok": true, "result": ...}` line."""
    return json.loads(_ran(result))["result"]


@pytest.mark.covers("cli:session new", "cli:session move", "cli:workspace focus", "field:tree.workspace.root")
def test_the_cli_names_the_top_level_sessions_root(cli, ctl):
    (wid, *_) = workspace_ids(ctl.tree())
    top = _result(cli("session", "new", "--workspace", "root", "--no-select", "--json"))["id"]
    named = assert_ok(ctl.request("session.new", workspace=wid, noSelect=True))["id"]
    try:
        _ran(cli("session", "move", "root", "--target", named))
        assert session_ids(ctl.tree(), _root(ctl))[-2:] == [top, named]
        assert _result(cli("workspace", "focus", "on", "--target", "root", "--json")) == {"id": _root(ctl)}
        assert [node["id"] for node in workspaces(ctl.tree()) if node.get("focused")] == [_root(ctl)]
    finally:
        cli("workspace", "focus", "off", "--target", "root")
        for sid in (top, named):
            ctl.request("session.close", sid)
