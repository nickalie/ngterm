"""What an origin shows over a session that another machine attached (`live attach`), read at that machine: a program
overlay runs on the origin and shows here until either end closes it, a page follows the origin's resize, hide and
reload, and a HUD panel shows and goes. A page companion made on the row lives on the origin, a group attach names its
refusals, a rename on either end shows on both, and a relaunch while the origin does not answer shows the attached rows at once.

The overlay programs are shell-neutral, as the origin runs them in the account's login shell."""

import shlex

import pytest
from agterm_conformance.match import (
    active_session_id,
    assert_absent,
    assert_error,
    assert_ok,
    assert_subset,
    find_session,
    session_ids,
    sessions,
)
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import (
    BOTH_ORIGINS,
    DESKTOP_ORIGIN,
    HEADLESS_ORIGIN,
    ssh_bound_request,
    wait_hands_over,
)
from agterm_conformance.wait import wait_frame, wait_until

pytestmark = [
    pytest.mark.since("0.43.0"),
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
]

# A change that goes over ssh, and a pane that it mounts on the origin or attaches on the viewer, with room for a
# loaded host.
OVER_SSH = 30.0
# The viewer asks an origin that did not answer again on its reconnect schedule.
ANSWERED_LATER = 90.0


def _listed(origin, *sids):
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: set(sids) <= {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )


def _origin_session(origin, name):
    sid = assert_ok(origin.request("session.new", name=name))["id"]
    origin.wait_mounted(sid, "left")
    _listed(origin, sid)
    return sid


def _attach(viewer, remote_origin, sid, *panes):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host))["id"]
    viewer.wait_mounted(local, *(panes or ("left",)), timeout=OVER_SSH)
    viewer.wait_tree(
        lambda tree: find_session(tree, local).get("presentation", {}).get("state") == "connected", timeout=OVER_SSH
    )
    return local


def _close_if_open(ctl, *ids):
    for sid in ids:
        if sid is not None and sid in session_ids(ctl.tree()):
            assert_ok(ctl.request("session.close", sid))


@pytest.fixture
def presented(remote_origin, remote_viewer):
    """An origin session attached on the viewer, which the origin hands its overlays and pages: `(origin, viewer, sid,
    local)`. A desktop origin's window leads the session it shows, so it shows another one."""
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "presented")
    other = assert_ok(origin.request("session.new", name="shown-on-the-origin"))["id"]
    assert_ok(origin.request("session.select", other))
    local = None
    try:
        local = _attach(remote_viewer, remote_origin, sid)
        wait_hands_over(origin, sid)
        yield origin, remote_viewer, sid, local
    finally:
        _close_if_open(remote_viewer, local)
        _close_if_open(origin, sid, other)


def _covered(ctl, sid, shown=True):
    ctl.wait_tree(lambda tree: find_session(tree, sid)["overlay"] is shown, timeout=OVER_SSH)


def _handed_over(origin, sid):
    """The origin reserves the slot for the viewer and draws nothing itself."""
    node = find_session(origin.tree(), sid)
    assert len(node.get("remoteOverlays") or []) == 1 and node["overlay"] is False, node


def _released(origin, sid):
    origin.wait_tree(lambda tree: "remoteOverlays" not in find_session(tree, sid), timeout=OVER_SSH)


def _overlay_shows(viewer, local, needle, **args):
    viewer.wait_response(
        "session.overlay.text", local, lambda response: response.ok and needle in response.result["text"],
        timeout=OVER_SSH, **args,
    )


POINTS_REFUSED = (
    "--width/--height are not supported for an overlay this computer shows for another computer; "
    "resize it on that computer"
)
# The origin's home is not the viewer's, so the line tells where the program runs.
HOME_AND_HOLD = "printf 'home=%s=\\n' \"$HOME\"; cat"


@BOTH_ORIGINS
@pytest.mark.covers(
    "session.overlay.open", "session.overlay.resize", "session.overlay.close", "session.overlay.text",
    "field:tree.session.overlay", "field:tree.session.overlaySizePercent", "field:tree.session.remoteOverlays",
)
def test_a_program_overlay_runs_on_the_origin_and_shows_on_the_viewer_until_the_origin_closes_it(presented):
    origin, viewer, sid, local = presented
    assert_ok(origin.request("session.overlay.open", sid, command=HOME_AND_HOLD, sizePercent=60))
    _covered(viewer, local)
    _handed_over(origin, sid)
    _overlay_shows(viewer, local, f"home={origin.instance.home}=")
    assert find_session(viewer.tree(), local)["overlaySizePercent"] == 60

    assert_ok(origin.request("session.overlay.resize", sid, sizePercent=40))
    viewer.wait_tree(lambda tree: find_session(tree, local).get("overlaySizePercent") == 40, timeout=OVER_SSH)
    assert_ok(origin.request("session.overlay.resize", sid, full=True))
    viewer.wait_tree(lambda tree: "overlaySizePercent" not in find_session(tree, local), timeout=OVER_SSH)

    # the origin owns the panel's size, so points asked for here are refused
    refused = viewer.request("session.overlay.resize", local, sizePercent=40, height=360)
    assert_error(refused, viewer.vocabulary.text(POINTS_REFUSED))

    assert_ok(origin.request("session.overlay.close", sid))
    _covered(viewer, local, shown=False)
    _released(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers("session.overlay.open", "session.overlay.result", "field:result.exitCode")
def test_a_program_that_ends_gives_the_origin_its_status_and_closes_on_the_viewer(presented):
    origin, viewer, sid, local = presented
    go = origin.instance.root / f"go-{sid}"
    script = f"until test -e {shlex.quote(str(go))}; do sleep 0.2; done; exit 7"
    assert_ok(origin.request("session.overlay.open", sid, command=f"sh -c {shlex.quote(script)}"))
    _covered(viewer, local)
    assert_error(origin.request("session.overlay.result", sid), "overlay still running")

    go.touch()
    _covered(viewer, local, shown=False)
    origin.wait_response(
        "session.overlay.result", sid,
        lambda response: response.ok and response.result == {"id": sid, "exitCode": 7}, timeout=OVER_SSH,
    )
    _released(origin, sid)


@BOTH_ORIGINS
@pytest.mark.parametrize("ending", ["overlay", "row"])
@pytest.mark.covers("session.overlay.open", "session.overlay.close", "session.close",
                    "field:tree.session.remoteOverlays")
def test_a_program_overlay_or_its_row_closed_on_the_viewer_ends_the_program_on_the_origin(
    presented, ending
):
    origin, viewer, sid, local = presented
    ended = origin.instance.root / f"ended-{sid}"
    script = f"trap 'touch {shlex.quote(str(ended))}; exit 0' HUP TERM; echo shown; while :; do sleep 0.2; done"
    assert_ok(origin.request("session.overlay.open", sid, command=f"sh -c {shlex.quote(script)}"))
    _covered(viewer, local)
    _overlay_shows(viewer, local, "shown")

    assert_ok(viewer.request("session.overlay.close" if ending == "overlay" else "session.close", local))
    _released(origin, sid)
    wait_until(ended.exists, timeout=OVER_SSH)
    assert sid in session_ids(origin.tree()), "the origin's session outlives the overlay"


@BOTH_ORIGINS
@pytest.mark.covers("session.overlay.open", "session.overlay.close", "session.overlay.result", "session.overlay.text",
                    "field:tree.session.active")
def test_an_overlay_that_follows_and_waits_selects_the_row_and_keeps_the_ended_program_on_the_viewer(presented):
    origin, viewer, sid, local = presented
    own = assert_ok(viewer.request("session.new", name="selected-here"))["id"]
    try:
        assert_ok(viewer.request("session.select", own))
        assert_ok(origin.request("session.overlay.open", sid, command="echo held-text; exit 3", wait=True, follow=True))
        viewer.wait_tree(lambda tree: find_session(tree, local)["active"] is True, timeout=OVER_SSH)
        origin.wait_response(
            "session.overlay.result", sid,
            lambda response: response.ok and response.result == {"id": sid, "exitCode": 3}, timeout=OVER_SSH,
        )
        _overlay_shows(viewer, local, "held-text")
        assert find_session(viewer.tree(), local)["overlay"] is True, "the ended program waits for the user"

        assert_ok(viewer.request("session.overlay.close", local))
        _covered(viewer, local, shown=False)
        _released(origin, sid)
    finally:
        _close_if_open(viewer, own)


@BOTH_ORIGINS
@pytest.mark.covers("session.overlay.open", "session.overlay.close", "session.overlay.text",
                    "field:tree.session.paneOverlays")
def test_a_pane_overlay_on_the_origin_covers_the_same_pane_on_the_viewer(remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _origin_session(origin, "pane-overlay")
    other = local = None
    try:
        assert_ok(origin.request("session.split", sid, mode="on"))
        origin.wait_mounted(sid, "left", "right")
        other = assert_ok(origin.request("session.new", name="shown-on-the-origin"))["id"]
        assert_ok(origin.request("session.select", other))
        local = _attach(viewer, remote_origin, sid, "left", "right")

        def right_hands_over(tree):
            return any(s["kind"] == "right" and s.get("remote") is True for s in find_session(tree, sid)["surfaces"])

        origin.wait_tree(right_hands_over, timeout=OVER_SSH)
        assert_ok(origin.request("session.overlay.open", sid, command=HOME_AND_HOLD, pane="right"))
        viewer.wait_tree(lambda tree: find_session(tree, local).get("paneOverlays") == ["right"], timeout=OVER_SSH)
        _overlay_shows(viewer, local, f"home={origin.instance.home}=", pane="right")
        assert find_session(viewer.tree(), local)["overlay"] is False

        assert_ok(origin.request("session.overlay.close", sid, pane="right"))
        viewer.wait_tree(lambda tree: "paneOverlays" not in find_session(tree, local), timeout=OVER_SSH)
        _released(origin, sid)
    finally:
        _close_if_open(viewer, local)
        _close_if_open(origin, sid, other)


@pytest.mark.parametrize(
    ("remote_origin", "style"),
    [
        pytest.param("instance", "terminal", marks=DESKTOP_ORIGIN.marks),
        pytest.param("instance", "gui", marks=DESKTOP_ORIGIN.marks),
        pytest.param("headless", "gui", marks=HEADLESS_ORIGIN.marks),
    ],
    indirect=["remote_origin"],
)
@pytest.mark.covers("ask.open", "ask.result", "session.close", "field:tree.session.ask")
def test_an_ask_on_the_viewer_goes_back_to_the_origin_when_its_row_closes(presented, remote_origin, style):
    """A desktop origin draws a terminal ask itself from then on, and ends a GUI one that it has no place for, as its
    window shows another session. An origin with no window keeps the ask for the next viewer."""
    origin, viewer, sid, local = presented
    asked = assert_ok(
        origin.request("ask.open", sid, title="Proceed?", style=style, buttons=[{"id": "yes", "label": "Yes"}])
    )["id"]
    assert_ok(viewer.request("session.select", local))
    viewer.wait_tree(
        lambda tree: find_session(tree, local).get("ask") == {"id": asked, "replica": True}, timeout=OVER_SSH
    )
    assert find_session(origin.tree(), sid)["ask"].get("remote") is True

    assert_ok(viewer.request("session.close", local))
    if remote_origin.kind == "instance" and style == "gui":
        lost = {"result": "cancelled", "reason": "presentation-lost"}
        origin.wait_response(
            "ask.result", asked, lambda response: assert_ok(response)["ask"] == lost, timeout=OVER_SSH
        )
        return
    origin.wait_tree(
        lambda tree: "remote" not in find_session(tree, sid).get("ask", {"remote": None}), timeout=OVER_SSH
    )
    assert assert_ok(origin.request("ask.result", asked))["ask"] == {"result": "pending"}
    if remote_origin.kind == "headless":
        again = _attach(viewer, remote_origin, sid)
        try:
            viewer.wait_tree(lambda tree: (find_session(tree, again).get("ask") or {}).get("id") == asked,
                             timeout=OVER_SSH)
        finally:
            _close_if_open(viewer, again)
    assert_ok(origin.request("ask.cancel", asked))


def _page_file(origin, name, title=None):
    folder = origin.instance.root / f"presented-{name}"
    folder.mkdir(exist_ok=True)
    path = folder / f"{name}.html"
    path.write_text(f"<!doctype html><title>{title or name}</title><p>{name}</p>")
    return path


def _page_loaded(viewer, local, title, timeout=OVER_SSH):
    def loaded(tree):
        pages = find_session(tree, local).get("htmlOverlays") or []
        return len(pages) == 1 and pages[0]["state"] == "loaded" and pages[0].get("title") == title

    loaded.__qualname__ = f"the page {title} loaded in {local}"
    viewer.wait_tree(loaded, timeout=timeout)


def _outcome(origin, page_id, outcome):
    origin.wait_response(
        "session.overlay.result", None,
        lambda response: assert_ok(response)["pageOutcome"] == {"pageID": page_id, "outcome": outcome},
        timeout=OVER_SSH, page=page_id,
    )


@BOTH_ORIGINS
@pytest.mark.covers(
    "session.overlay.open", "session.overlay.resize", "session.overlay.hide", "session.overlay.show",
    "session.overlay.reload", "session.overlay.close", "field:tree.session.hiddenOverlays",
    "field:tree.session.htmlOverlays", "field:result.pageOutcome",
)
def test_a_page_on_the_viewer_follows_the_origins_resize_hide_and_reload_until_the_origin_closes_it(presented):
    origin, viewer, sid, local = presented
    page = _page_file(origin, "commanded", "first")
    page_id = assert_ok(origin.request("session.overlay.open", sid, html=str(page), sizePercent=70))["pageID"]
    _page_loaded(viewer, local, "first")
    _handed_over(origin, sid)

    assert_ok(origin.request("session.overlay.resize", sid, sizePercent=50))
    viewer.wait_tree(lambda tree: find_session(tree, local).get("overlaySizePercent") == 50, timeout=OVER_SSH)
    assert_ok(origin.request("session.overlay.hide", sid))
    viewer.wait_tree(lambda tree: find_session(tree, local).get("hiddenOverlays") == ["session"], timeout=OVER_SSH)
    assert_ok(origin.request("session.overlay.show", sid))
    viewer.wait_tree(lambda tree: "hiddenOverlays" not in find_session(tree, local), timeout=OVER_SSH)

    _page_file(origin, "commanded", "second")
    assert_ok(origin.request("session.overlay.reload", sid))
    _page_loaded(viewer, local, "second")

    _outcome(origin, page_id, "pending")
    assert_ok(origin.request("session.overlay.close", sid))
    _covered(viewer, local, shown=False)
    _outcome(origin, page_id, "dismissed")


@BOTH_ORIGINS
@pytest.mark.covers("session.overlay.open", "session.overlay.close", "field:result.pageOutcome")
def test_a_page_closed_on_the_viewer_is_dismissed_on_the_origin(presented):
    origin, viewer, sid, local = presented
    page = _page_file(origin, "dismissed")
    page_id = assert_ok(origin.request("session.overlay.open", sid, html=str(page)))["pageID"]
    _page_loaded(viewer, local, "dismissed")
    assert_ok(viewer.request("session.overlay.close", local))
    _released(origin, sid)
    _outcome(origin, page_id, "dismissed")


@BOTH_ORIGINS
@pytest.mark.covers("session.hud.open", "session.hud.update", "session.hud.close", "field:tree.session.hud")
def test_a_hud_of_the_origin_shows_changes_and_goes_on_the_viewer(presented):
    origin, viewer, sid, local = presented

    def reads(message):
        viewer.wait_tree(
            lambda tree: (find_session(tree, local).get("hud") or {}).get("message") == message, timeout=OVER_SSH
        )

    assert_ok(origin.request("session.hud.open", sid, message="building"))
    reads("building")
    assert_ok(origin.request("session.hud.update", sid, message="built"))
    reads("built")
    assert_ok(origin.request("session.hud.close", sid))
    reads(None)


def _page_companion(presented, name):
    """A page companion made on the attached row: its row here, its session on the origin and its page's id there."""
    origin, viewer, sid, local = presented
    made = assert_ok(
        ssh_bound_request(viewer, "session.companion.page", local, html=str(_page_file(origin, name)))
    )
    assert made["parent"] == local, made
    _page_loaded(viewer, made["id"], name)
    node = find_session(viewer.tree(), made["id"])
    assert_subset(node, {"content": "page", "parent": local})
    (member,) = [node for node in sessions(origin.tree()) if node.get("parent") == sid]
    assert_subset(member, {"content": "page", "id": node["remoteSessionID"]})
    page_id = member["htmlOverlays"][0]["id"]
    _outcome(origin, page_id, "pending")
    return made["id"], member["id"], page_id


@BOTH_ORIGINS
@pytest.mark.covers(
    "session.companion.page", "session.overlay.close", "behavior:companion.remote-page", "field:tree.session.content",
    "field:tree.session.parent", "field:result.pageOutcome",
)
def test_a_page_companion_made_on_the_row_is_the_origins_and_its_close_there_closes_the_row(presented):
    origin, viewer, sid, local = presented
    row, member, page_id = _page_companion(presented, "companion-ended")
    assert_ok(origin.request("session.overlay.close", member))
    viewer.wait_tree(lambda tree: row not in session_ids(tree), timeout=OVER_SSH)
    _outcome(origin, page_id, "dismissed")
    assert local in session_ids(viewer.tree()) and sid in session_ids(origin.tree())


@BOTH_ORIGINS
@pytest.mark.covers("session.companion.page", "session.overlay.close", "live.attach", "field:result.pageOutcome")
def test_a_page_companion_closed_on_the_viewer_stays_on_the_origin_and_attaches_again(presented, remote_origin):
    origin, viewer, _, local = presented
    row, member, page_id = _page_companion(presented, "companion-kept")
    assert_ok(viewer.request("session.overlay.close", row))
    viewer.wait_tree(lambda tree: row not in session_ids(tree), timeout=OVER_SSH)

    again = assert_ok(ssh_bound_request(viewer, "live.attach", member, host=remote_origin.host))["id"]
    _page_loaded(viewer, again, "companion-kept")
    assert find_session(viewer.tree(), again).get("parent") == local
    assert member in session_ids(origin.tree())
    _outcome(origin, page_id, "pending")


@BOTH_ORIGINS
@pytest.mark.covers("live.attach.group")
def test_a_group_attach_of_a_companion_or_of_an_unknown_session_names_the_refusal(remote_origin, remote_viewer):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    sid = _origin_session(origin, "group-refused")
    try:
        member = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
        origin.wait_mounted(member, "left")
        _listed(origin, member)
        before = session_ids(viewer.tree())
        refused = ssh_bound_request(viewer, "live.attach.group", member, host=remote_origin.host)
        assert_error(refused, f"{member} is a companion, not a group's parent")
        unknown = "00000000-0000-4000-8000-000000000000"
        refused = ssh_bound_request(viewer, "live.attach.group", unknown, host=remote_origin.host)
        assert_error(refused, f"no attachable session {unknown} on {remote_origin.host}")
        assert session_ids(viewer.tree()) == before
    finally:
        _close_if_open(origin, sid)


@BOTH_ORIGINS
@pytest.mark.covers(
    "live.attach.group", "field:tree.session.remoteSessionID", "field:tree.session.parent",
    "field:tree.session.presentation", "field:tree.session.content",
)
def test_a_relaunch_shows_the_attached_rows_in_their_places_before_the_origin_answers(remote_origin, launch):
    """The origin answers no ssh while the viewer relaunches: the viewer shows each attached row at once, with the id,
    the place and the selection it had. The rows connect by themselves when the origin answers."""
    viewer = launch(path_prefix=remote_origin.viewer_path, settings={"restoreMode": "live"})
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin, "relaunch-unreached")
    try:
        member = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
        origin.wait_mounted(member, "left")
        page = assert_ok(
            origin.request("session.companion.page", sid, html=str(_page_file(origin, "relaunch-page")), noSelect=True)
        )["id"]
        _listed(origin, member, page)
        local = assert_ok(ssh_bound_request(viewer, "live.attach.group", sid, host=remote_origin.host))["id"]
        wanted = {sid, member, page}

        def rows(tree):
            return {node["remoteSessionID"]: node for node in sessions(tree) if node.get("remoteSessionID") in wanted}

        shown = rows(viewer.wait_tree(lambda tree: len(rows(tree)) == 3, timeout=OVER_SSH))
        _page_loaded(viewer, shown[page]["id"], "relaunch-page")
        assert_ok(viewer.request("session.new", name="below", noSelect=True))
        assert_ok(viewer.request("session.select", local))
        viewer.wait_tree(lambda tree: active_session_id(tree) == local)
        before = [(node["id"], node.get("parent")) for node in sessions(viewer.tree())]

        with remote_origin.machine.unanswered():
            remote_origin.sever()
            viewer = launch.relaunch(viewer)
            tree = viewer.tree()
            assert [(node["id"], node.get("parent")) for node in sessions(tree)] == before
            assert active_session_id(tree) == local
            # a loaded host can reach ssh's connect timeout before the read
            states = {node["presentation"]["state"] for node in rows(tree).values()}
            assert states <= {"connecting", "failed"}, states
            assert rows(tree)[page]["content"] == "page"

        viewer.wait_tree(
            lambda tree: {find_session(tree, shown[row]["id"])["presentation"]["state"] for row in (sid, member)}
            == {"connected"},
            timeout=ANSWERED_LATER,
        )
        _page_loaded(viewer, shown[page]["id"], "relaunch-page", timeout=ANSWERED_LATER)
        assert [(node["id"], node.get("parent")) for node in sessions(viewer.tree())] == before
        viewer.wait_mounted(local, "left", timeout=OVER_SSH)
        assert_ok(origin.request("session.type", sid, text="printf 'back-%s\\n' again\n"))
        viewer.wait_text(local, r"(?m)^back-again$", timeout=ANSWERED_LATER)
    finally:
        _close_if_open(origin, sid)


# -- a rename of the attached session (#1196)

# `RenameError`
NOT_CONNECTED = "the origin of this session is not connected"
NOT_PRESENTER = "another computer presents this session"


def _named(ctl, sid, name):
    ctl.wait_tree(lambda tree: find_session(tree, sid)["name"] == name, timeout=OVER_SSH)


@pytest.mark.since("0.47.0")
@BOTH_ORIGINS
@pytest.mark.covers("session.rename", "field:tree.session.name")
def test_a_rename_on_the_viewer_names_the_session_on_its_origin(presented):
    origin, viewer, sid, local = presented
    # the origin hands work over from its own grant on, which the viewer reads later
    viewer.wait_tree(
        lambda tree: find_session(tree, local)["presentation"]["mode"] == "presenter", timeout=OVER_SSH
    )
    assert ssh_bound_request(viewer, "session.rename", local, name="  from-the-viewer  ").result == {"id": local}
    assert find_session(viewer.tree(), local)["name"] == "from-the-viewer", "the reply waits for the origin's answer"
    assert find_session(origin.tree(), sid)["name"] == "from-the-viewer"

    assert_ok(origin.request("session.rename", sid, name="from-the-origin"))
    _named(viewer, local, "from-the-origin")

    assert_ok(ssh_bound_request(viewer, "session.rename", local, name=""))
    automatic = find_session(origin.tree(), sid)["name"]
    assert automatic != "from-the-origin", "a blank name brings back the automatic one"


@pytest.mark.since("0.47.0")
@BOTH_ORIGINS
@pytest.mark.covers("session.rename")
def test_a_rename_while_the_origin_is_not_connected_is_refused_and_changes_nothing(presented, remote_origin):
    origin, viewer, sid, local = presented
    before = find_session(viewer.tree(), local)["name"]
    with remote_origin.machine.unanswered():
        remote_origin.sever()
        viewer.wait_tree(
            lambda tree: find_session(tree, local)["presentation"]["state"] != "connected", timeout=OVER_SSH
        )
        assert_error(ssh_bound_request(viewer, "session.rename", local, name="lost"), NOT_CONNECTED)
        assert find_session(viewer.tree(), local)["name"] == before
    assert find_session(origin.tree(), sid)["name"] == before


@pytest.mark.since("0.47.0")
@BOTH_ORIGINS
@pytest.mark.covers("live.present", "session.rename", streams=("live.present",))
def test_a_viewer_that_does_not_present_the_session_cannot_rename_it(presented):
    origin, _, sid, _ = presented
    stream = origin.stream(origin.vocabulary.command("live.present"), sid)
    assert stream.reply.ok, stream.reply.raw
    hello = {"version": 1, "kinds": ["name"], "mode": "mirror"}
    stream.send({"kind": "hello", "gen": 0, "rev": 0, "hello": hello})
    answer = wait_frame(stream.read, "hello", stream.send)
    assert answer["hello"]["kinds"] == ["name"]
    assert wait_frame(stream.read, "snapshot", stream.send)["snapshot"]["name"] == "presented"

    stream.send({"kind": "rename", "gen": answer["gen"], "rev": 1, "rename": {"id": 7, "name": "mirror"}})
    refused = wait_frame(stream.read, "rename.result", stream.send)
    assert refused["rename"] == {"id": 7, "error": origin.vocabulary.text(NOT_PRESENTER)}
    assert find_session(origin.tree(), sid)["name"] == "presented"

    assert_ok(origin.request("session.rename", sid, name="renamed"))
    assert wait_frame(stream.read, "name", stream.send)["name"] == "renamed"


test_a_rename_on_the_viewer_names_the_session_on_its_origin_below_the_level = ported_ahead(
    test_a_rename_on_the_viewer_names_the_session_on_its_origin
)
test_a_rename_while_the_origin_is_not_connected_is_refused_below_the_level = ported_ahead(
    test_a_rename_while_the_origin_is_not_connected_is_refused_and_changes_nothing
)
test_a_viewer_that_does_not_present_the_session_cannot_rename_it_below_the_level = ported_ahead(
    test_a_viewer_that_does_not_present_the_session_cannot_rename_it
)


@BOTH_ORIGINS
@pytest.mark.parametrize("again", range(80))
def test_cut_natural(remote_origin, launch, again):
    test_a_relaunch_shows_the_attached_rows_in_their_places_before_the_origin_answers(remote_origin, launch)


@BOTH_ORIGINS
@pytest.mark.parametrize("again", range(5))
def test_cut_forced(remote_origin, launch, again):
    test_a_relaunch_shows_the_attached_rows_in_their_places_before_the_origin_answers(remote_origin, launch)
