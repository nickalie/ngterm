"""What `ngtermctl live attach` takes from the origin beside its panes (upstream's #1243): an attached row has the
directory the origin lists, so a session with no manual name shows its folder there and not the viewer's home. A group
attach that leaves out a companion the origin does not list as attachable ends its error with one hint."""

from typing import Any

import pytest
from agterm_conformance.match import assert_ok, sessions
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.ported_ahead import ported_ahead

pytestmark = [
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

HINT = "; if a split is hidden there, show it and attach that companion on its own"
# A program that reports no directory, so only the origin's list can name one.
SILENT = "sleep 600"


def _cli(adapter: Any, viewer: Ctl) -> Cli:
    return Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)


def _listed(origin: Ctl, sid: str) -> dict[str, Any]:
    def row(response: Any) -> Any:
        return next((row for row in assert_ok(response)["remote"]["sessions"] if row["id"] == sid), None)

    return row(origin.wait_response(origin.vocabulary.command("live.tree"), None, row))


def _row(viewer: Ctl, origin_sid: str) -> dict[str, Any]:
    def found(tree: dict[str, Any]) -> Any:
        return next((node for node in sessions(tree) if node.get("remoteSessionID") == origin_sid), None)

    return found(viewer.wait_tree(found))


@pytest.mark.since("0.47.1")
@pytest.mark.covers("cli:live attach", "field:tree.session.cwd", "field:tree.session.name")
def test_an_unnamed_session_attaches_under_its_origin_folder(adapter, remote_origin, remote_viewer, tmp_path):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    folder = tmp_path / "origin-folder"
    folder.mkdir()
    sid = assert_ok(origin.request("session.new", cwd=str(folder), command=SILENT))["id"]
    rows: list[str] = []
    try:
        origin.wait_mounted(sid, "left")
        assert _listed(origin, sid)["cwd"] == str(folder)
        cli = _cli(adapter, viewer)
        result = cli(*cli.vocabulary.cli("live", "attach", remote_origin.host, sid))
        assert result.returncode == 0, result
        row = _row(viewer, sid)
        rows.append(row["id"])
        assert (row["name"], row["cwd"]) == ("origin-folder", str(folder))
    finally:
        for row_id in rows:
            viewer.request("session.close", row_id)
        origin.request("session.close", sid)


@pytest.mark.since("0.47.1")
@pytest.mark.covers("cli:live attach", "live.attach.group")
def test_a_companion_the_origin_does_not_list_ends_the_error_with_the_hint(adapter, remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    parent = assert_ok(origin.request("session.new", name="hint-parent"))["id"]
    rows: list[str] = []
    try:
        origin.wait_mounted(parent, "left")
        # its program ends at once and its pane stays, so the origin names it as a member and offers no live session
        companion = assert_ok(
            origin.request("session.companion.new", parent, name="hint-gone", command="true", wait=True, noSelect=True)
        )["id"]
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: any(
                row["id"] == parent and companion in {member["id"] for member in row.get("companions") or []}
                for row in assert_ok(response)["remote"]["sessions"]
            ) and companion not in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        cli = _cli(adapter, viewer)
        result = cli(*cli.vocabulary.cli("live", "attach", remote_origin.host, parent, "--companions"))
        row = _row(viewer, parent)["id"]
        rows.append(row)
        assert result.returncode == 1, result
        assert result.stderr == (
            f"error: kept hint-parent ({row}) and 0 companion(s); not attached: "
            f"hint-gone (unavailable on {remote_origin.host}){HINT}\n"
        ), result
    finally:
        for row_id in rows:
            viewer.request("session.close", row_id)
        origin.request("session.close", parent)


test_an_unnamed_session_attaches_under_its_origin_folder_below_the_level = ported_ahead(
    test_an_unnamed_session_attaches_under_its_origin_folder
)
test_a_companion_the_origin_does_not_list_ends_the_error_with_the_hint_below_the_level = ported_ahead(
    test_a_companion_the_origin_does_not_list_ends_the_error_with_the_hint
)
