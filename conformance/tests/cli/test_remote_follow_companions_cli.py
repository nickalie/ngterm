"""`ngtermctl tree` marks a row attached from another machine that follows its origin's companions (upstream's
`SocketClient`, #1044): the human tree ends the row's line with "follows companions", and the JSON has
followsCompanions: true."""

import json

import pytest
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.plugin import Cli, Ctl

pytestmark = [
    pytest.mark.since("0.45.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

NAME = "follows-in-tree"
# A pane that the attach mounts over ssh, with room for a loaded host.
OVER_SSH = 30.0


@pytest.mark.covers("cli:tree", "cli:live attach", "field:tree.session.followsCompanions")
def test_tree_shows_follows_companions_on_an_attached_row_and_its_json_has_the_field(
    adapter, remote_origin, remote_viewer
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    sid = assert_ok(origin.request("session.new", name=NAME))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        result = cli(*cli.vocabulary.cli("live", "attach", remote_origin.host, sid))
        assert result.returncode == 0, result

        def following(tree):
            rows = [node for node in sessions(tree) if node.get("remoteSessionID") == sid]
            return rows[0] if rows and rows[0].get("followsCompanions") is True else None

        local = following(viewer.wait_tree(following, timeout=OVER_SSH))["id"]

        listed = cli("tree", "--json")
        assert listed.returncode == 0, listed
        assert find_session(json.loads(listed.stdout)["result"]["tree"], local)["followsCompanions"] is True

        human = cli("tree")
        assert human.returncode == 0, human
        (line,) = [line for line in human.stdout.splitlines() if f"[{local}]" in line]
        assert line.endswith("  follows companions"), line
    finally:
        if local is not None:
            viewer.request("session.close", local)
        origin.request("session.close", sid)
