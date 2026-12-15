"""A followed companion made top-level here starts following its own companions (upstream's `remoteRowPromoted`,
#1073): the row a viewer attached under its origin parent becomes top-level on both machines, and a companion its origin
adds to it afterwards attaches under it."""

import pytest
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.plugin import Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request

pytestmark = [
    pytest.mark.since("0.44.0"),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's session must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0


def _listed(origin, *sids):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: set(sids) <= {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _mounted(origin, sid):
    origin.wait_mounted(sid, "left")
    _listed(origin, sid)
    return sid


def _row_of(viewer, origin_sid):
    def shown(tree):
        rows = [node for node in sessions(tree) if (node.get("remoteSessionID") or "").lower() == origin_sid.lower()]
        assert len(rows) <= 1, rows
        return rows[0] if rows else None

    shown.__qualname__ = f"a row for origin session {origin_sid}"
    return shown(viewer.wait_tree(shown, timeout=OVER_SSH))


@BOTH_ORIGINS
@pytest.mark.covers(
    "live.attach", "session.companion.new", "session.companion.promote", "field:tree.session.followsCompanions",
    "field:tree.session.parent",
)
def test_a_followed_companion_made_top_level_here_follows_the_companions_its_origin_adds_to_it(
    remote_origin, remote_viewer
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _mounted(origin, assert_ok(origin.request("session.new"))["id"])
    local = row = member = None
    try:
        local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
        viewer.wait_tree(lambda tree: find_session(tree, local).get("followsCompanions") is True, timeout=OVER_SSH)
        member = _mounted(origin, assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"])
        row = _row_of(viewer, member)["id"]
        viewer.wait_tree(lambda tree: find_session(tree, row).get("parent") == local, timeout=OVER_SSH)

        promoted = assert_ok(ssh_bound_request(viewer, "session.companion.promote", row))
        assert promoted["id"] == row, promoted
        origin.wait_tree(lambda tree: find_session(tree, member).get("parent") is None)
        viewer.wait_tree(
            lambda tree: find_session(tree, row).get("parent") is None
            and find_session(tree, row).get("followsCompanions") is True,
            timeout=OVER_SSH,
        )

        added = _mounted(origin, assert_ok(origin.request("session.companion.new", member, noSelect=True))["id"])
        assert _row_of(viewer, added).get("parent") == row
    finally:
        for ctl, ids in ((viewer, (local, row)), (origin, (sid, member))):
            for each in ids:
                if each is not None:
                    ctl.request("session.close", each)


def _page_file(origin, name):
    """A static page titled `name` in a folder of its own under the origin's root."""
    folder = origin.instance.root / f"promoted-page-{name}"
    folder.mkdir()
    path = folder / f"{name}.html"
    path.write_text(f"<!doctype html><title>{name}</title><body><p>{name}</p></body>")
    return path


@BOTH_ORIGINS
@pytest.mark.covers(
    "live.attach", "session.companion.page", "session.companion.new", "session.companion.promote",
    "field:tree.session.parent",
)
def test_a_followed_page_companion_made_top_level_here_takes_the_companions_its_origin_adds_to_it(
    remote_origin, remote_viewer
):
    """A desktop origin's page row runs its full stream while it is a companion: made top-level here, it switches that
    stream to the membership observer, so a companion its origin adds to the page afterwards attaches under its row."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _mounted(origin, assert_ok(origin.request("session.new"))["id"])
    local = row = page = None
    try:
        local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
        viewer.wait_tree(lambda tree: find_session(tree, local).get("followsCompanions") is True, timeout=OVER_SSH)
        page = assert_ok(origin.request("session.companion.page", sid, html=str(_page_file(origin, "board"))))["id"]
        _listed(origin, page)
        row = _row_of(viewer, page)["id"]
        viewer.wait_tree(lambda tree: find_session(tree, row).get("parent") == local, timeout=OVER_SSH)
        assert find_session(viewer.tree(), row).get("content") == "page"

        assert_ok(ssh_bound_request(viewer, "session.companion.promote", row))
        origin.wait_tree(lambda tree: find_session(tree, page).get("parent") is None)
        viewer.wait_tree(lambda tree: find_session(tree, row).get("parent") is None, timeout=OVER_SSH)

        added = _mounted(origin, assert_ok(origin.request("session.companion.new", page, noSelect=True))["id"])
        assert _row_of(viewer, added).get("parent") == row
    finally:
        for ctl, ids in ((viewer, (local, row)), (origin, (sid, page))):
            for each in ids:
                if each is not None:
                    ctl.request("session.close", each)
