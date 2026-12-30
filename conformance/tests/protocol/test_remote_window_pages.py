"""Page rows in a remote window (#978), against a real `ngterm-headless` behind the harness's own sshd on loopback, or
its stand-in ssh on Windows (`remote_origin`): a page session the server holds shows in the window's row through a view
the row claims from the server, a page row made from the window is made on the server and keeps its outcome there, and
closing that row's page closes the row on the server. The server refuses a page row of its own loopback, which no
viewer would reach, also when the window asks for it. A row whose view is cut shows why and then its page again;
terminal commands on a page row are refused in the window, and a custom command run there names the server's session
and host. A page row keeps its presentation stream up, a page companion the server makes shows in one row, and the
window's commands still answer beside more page rows than one ssh connection carries.

The remote window is upstream's v0.42.0 feature; these cases need a Live origin in any login shell, which only the Rust
build claims (`live-any-shell`), so the reference skips them, as test_remote_window_mirror.py's. The page's view rides
the window's ssh to the server: on Windows that is the harness's stand-in (`remote_origin`), which has no connection to
cut, no proxy that counts connections and no connection sharing. The cases that need one of these, or a POSIX command
line of their own, need a POSIX host (`POSIX_ORIGIN`): Windows skips them as unsupported, as its build claims no
`posix-command-line`. A row's view loads there too, its server's page on a Windows path.
"""

import os
import shlex
import time

import pytest
from agterm_conformance.command_line import read_written
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ORIGIN_HOST, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]

# A case that cuts the window's ssh, counts its connections, fills a shared connection or writes a POSIX command line:
# the Windows stand-in ssh holds no connection and shares none.
POSIX_ORIGIN = pytest.mark.requires(
    "posix-command-line",
    reason="the case needs the harness's sshd and its proxy, or a POSIX command line, which only a POSIX host has",
)
# The window's first snapshot comes after an ssh `version` probe and an ssh catalog stream.
CONNECT = 60.0
# A page row's view: the claim's ssh, then the page channel's, then the page's load.
VIEW = 60.0
SERVER_LOOPBACK = "a page on ngterm-headless's loopback cannot be a page session: no other machine would reach it"
# What a page row shows while it has no view of its server's page (upstream's `claimCatalogPage` and `onClose`).
NO_VIEW = {
    f"waiting for {ORIGIN_HOST}",
    f"{ORIGIN_HOST} cannot be reached, retrying",
    f"the page's connection to {ORIGIN_HOST} ended, reconnecting",
}


def _tree(viewer, window):
    return assert_ok(viewer.request("tree", window=window))


def _remote_state(viewer, window):
    for node in assert_ok(viewer.request("window.list"))["windows"]:
        if node["id"] == window:
            return (node.get("remote") or {}).get("state")
    return None


def _page_file(origin, name):
    """A static page titled `name` in a folder of its own under the origin's root."""
    folder = origin.instance.root / f"window-page-{name}"
    folder.mkdir()
    path = folder / f"{name}.html"
    path.write_text(f"<!doctype html><title>{name}</title><body><p>{name}</p></body>")
    return path


def _loaded(viewer, window, row, title):
    """Whether the window's row `row` shows its page `title` loaded."""
    tree = _tree(viewer, window)
    if row not in session_ids(tree):
        return False
    pages = find_session(tree, row).get("htmlOverlays") or []
    return any(page.get("state") == "loaded" and page.get("title") == title for page in pages)


def _no_view_reason(viewer, window, row):
    """Why row `row` shows no page, once its view is gone, else None."""
    tree = _tree(viewer, window)
    if row not in session_ids(tree):
        return None
    pages = find_session(tree, row).get("htmlOverlays") or []
    return next((page["error"] for page in pages if page.get("state") == "failed" and page.get("error")), None)


@pytest.fixture(scope="module")
def window(remote_origin, remote_viewer):
    """The viewer's remote window of the origin, connected, and a terminal session of the origin's it shows."""
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    anchor = assert_ok(origin.request("session.new", name="anchor"))["id"]
    opened = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=ORIGIN_HOST))["id"]
    wait_until(lambda: _remote_state(viewer, opened) == "connected", timeout=CONNECT)
    wait_until(lambda: anchor in session_ids(_tree(viewer, opened)), timeout=CONNECT)
    return opened, anchor


@pytest.mark.covers("session.page", "session.companion.page", "window.remote.open")
def test_the_servers_page_session_shows_in_the_windows_row(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    row = assert_ok(origin.request("session.page", anchor, html=str(_page_file(origin, "server-board"))))["id"]
    try:
        wait_until(lambda: _loaded(viewer, opened, row, "server-board"), timeout=VIEW)
        node = find_session(_tree(viewer, opened), row)
        assert node.get("content") == "page", node
        assert "parent" not in node, node
        assert find_session(origin.tree(), row).get("content") == "page"
    finally:
        assert_ok(origin.request("session.close", row))
    wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)


@pytest.mark.covers("session.page")
def test_a_script_page_of_the_server_finds_the_ngterm_bridge_and_no_agterm_one(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    page = _page_file(origin, "bridge-names")
    page.write_text("<!doctype html><script>document.title = `${typeof ngterm} ${typeof window.agterm}`</script>")
    row = assert_ok(origin.request("session.page", anchor, html=str(page), javascript=True))["id"]
    try:
        wait_until(lambda: _loaded(viewer, opened, row, "object undefined"), timeout=VIEW)
    finally:
        assert_ok(origin.request("session.close", row))


@pytest.mark.covers("session.page", "session.companion.page")
def test_the_server_refuses_a_page_row_of_its_own_loopback(remote_origin, window):
    origin = Ctl(remote_origin.instance)
    _, anchor = window
    before = session_ids(origin.tree())
    assert_error(origin.request("session.page", anchor, url="http://127.0.0.1:9/"), SERVER_LOOPBACK)
    assert_error(origin.request("session.companion.page", anchor, url="http://localhost:9/"), SERVER_LOOPBACK)
    assert session_ids(origin.tree()) == before


@pytest.mark.covers("session.page", "session.companion.page")
def test_the_server_refuses_a_loopback_page_row_the_window_asks_for(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    before = session_ids(origin.tree())
    for cmd, url in (("session.page", "http://127.0.0.1:9/"), ("session.companion.page", "http://localhost:9/")):
        refused = ssh_bound_request(viewer, cmd, anchor, url=url, window=opened)
        assert_error(refused, SERVER_LOOPBACK)
        assert refused.result["receipt"]["outcome"] == "refused", refused.raw
    assert session_ids(origin.tree()) == before


@POSIX_ORIGIN
@pytest.mark.covers("session.page")
def test_a_page_row_with_no_view_shows_why_and_shows_its_page_again(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    row = assert_ok(origin.request("session.page", anchor, html=str(_page_file(origin, "cut-board"))))["id"]
    try:
        wait_until(lambda: _loaded(viewer, opened, row, "cut-board"), timeout=VIEW)
        remote_origin.sever()
        reason = wait_until(lambda: _no_view_reason(viewer, opened, row), timeout=CONNECT)
        assert reason in NO_VIEW, reason
        wait_until(lambda: _loaded(viewer, opened, row, "cut-board"), timeout=CONNECT + VIEW)
        assert row in session_ids(origin.tree())
    finally:
        assert_ok(origin.request("session.close", row))
    wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)


@pytest.mark.covers("session.split", "session.type", "session.scratch")
def test_terminal_commands_on_a_server_page_row_are_refused_in_the_window(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    row = assert_ok(origin.request("session.page", anchor, html=str(_page_file(origin, "still-board"))))["id"]
    try:
        wait_until(lambda: row in session_ids(_tree(viewer, opened)), timeout=CONNECT)
        for cmd, args in (("session.split", {"mode": "on"}), ("session.type", {"text": "x"}),
                          ("session.scratch", {"mode": "on"})):
            assert_error(viewer.request(cmd, row, window=opened, **args), f"{cmd}: not available on a page session")
        node = find_session(origin.tree(), row)
        assert node.get("content") == "page" and not node.get("split") and not node.get("scratch"), node
    finally:
        assert_ok(origin.request("session.close", row))
    wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)


@pytest.mark.covers("session.companion.page", "session.overlay.close")
def test_a_page_companion_made_from_the_window_lives_on_the_server_under_its_parent(
    remote_origin, remote_viewer, window
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    page = _page_file(origin, "window-companion")
    made = assert_ok(ssh_bound_request(viewer, "session.companion.page", anchor, html=str(page), window=opened))
    row = made["id"]
    try:
        assert made["parent"] == anchor, made
        node = find_session(origin.tree(), row)
        assert node.get("content") == "page" and node.get("parent") == anchor, node
        wait_until(lambda: _loaded(viewer, opened, row, "window-companion"), timeout=VIEW)
        assert _companions_while_quiet(viewer, opened, anchor) == [[row]]
        assert_ok(ssh_bound_request(viewer, "session.overlay.close", row, window=opened))
        wait_until(lambda: row not in session_ids(origin.tree()), timeout=CONNECT)
        wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)
        row = None
    finally:
        if row is not None and row in session_ids(origin.tree()):
            assert_ok(origin.request("session.close", row))


@pytest.mark.since("0.47.1")
@pytest.mark.covers("session.page", "session.companion.page")
@pytest.mark.parametrize("command", ["session.page", "session.companion.page"])
def test_a_markdown_page_row_made_from_the_window_shows_the_servers_file(remote_origin, remote_viewer, window, command):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    folder = origin.instance.root / f"notes-{command}"
    folder.mkdir()
    path = folder / "notes.md"
    path.write_text("# Notes\n\n[guide](guide.md)\n", encoding="utf-8")
    made = assert_ok(
        ssh_bound_request(viewer, command, anchor, markdownFile=str(path), navigation=True, window=opened)
    )
    row = made["id"]
    try:
        (page,) = find_session(origin.tree(), row)["htmlOverlays"]
        assert (page["markdown"], page["navigation"]) == (str(path), True), page

        def shown():
            tree = _tree(viewer, opened)
            if row not in session_ids(tree):
                return None
            pages = find_session(tree, row).get("htmlOverlays", [])
            return next((page for page in pages if page["state"] == "loaded"), None)

        view = wait_until(shown, timeout=VIEW)
        assert view["navigation"] is True, view
    finally:
        assert_ok(origin.request("session.close", row))


test_a_markdown_page_row_made_from_the_window_shows_the_servers_file_below_the_level = ported_ahead(
    test_a_markdown_page_row_made_from_the_window_shows_the_servers_file
)


def _page_companions(viewer, window, parent):
    """The window's page rows under row `parent`."""
    tree = _tree(viewer, window)
    return [row for row in session_ids(tree)
            if find_session(tree, row).get("parent") == parent and find_session(tree, row).get("content") == "page"]


# A second view of one server page, made by the server's handover beside the catalog's row, lasts until the catalog's
# next listing drops it.
QUIET = 5.0


def _companions_while_quiet(viewer, window, parent):
    """Every distinct list of page rows under `parent` the window shows over `QUIET` seconds."""
    seen = []
    deadline = time.monotonic() + QUIET
    while time.monotonic() < deadline:
        shown = _page_companions(viewer, window, parent)
        if shown not in seen:
            seen.append(shown)
        time.sleep(0.2)
    return seen


@POSIX_ORIGIN
@pytest.mark.covers("session.companion.page")
def test_a_page_companion_the_server_makes_under_a_shown_row_shows_once_in_the_window(
    remote_origin, remote_viewer, window
):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    page = _page_file(origin, "handed-board")
    before = remote_origin.proxy.opened()
    row = assert_ok(origin.request("session.companion.page", anchor, html=str(page)))["id"]
    try:
        wait_until(lambda: _loaded(viewer, opened, row, "handed-board"), timeout=VIEW)
        # the catalog's page row alone shows it, even if the server hands it over on the row's stream too, through a
        # view on the window's own ssh connection
        assert _companions_while_quiet(viewer, opened, anchor) == [[row]]
        assert remote_origin.proxy.opened() == before, "a second view of the page took an ssh connection of its own"
    finally:
        assert_ok(origin.request("session.close", row))
    wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)


@POSIX_ORIGIN
@pytest.mark.covers("keymap.run", "keymap.reload")
def test_a_custom_command_run_in_the_window_names_the_servers_session_and_host(remote_viewer, window):
    viewer = remote_viewer
    opened, anchor = window
    keymap = viewer.instance.state_dir / "config" / "keymap.conf"
    marker = viewer.instance.root / "window-command"
    tmp = shlex.quote(f"{marker}.tmp")
    keymap.parent.mkdir(parents=True, exist_ok=True)
    keymap.write_text(
        f"command \"where\" printf '%s|%s' \"$AGT_SESSION_ID\" \"$AGT_SESSION_HOST\" "
        f"> {tmp} && mv {tmp} {shlex.quote(os.fspath(marker))}\n"
    )
    try:
        assert assert_ok(viewer.request("keymap.reload")) == {"count": 0}
        assert assert_ok(viewer.request("keymap.run", anchor, name="where", window=opened)) == {"id": anchor}
        written = wait_until(lambda: marker.exists() and read_written(marker), timeout=CONNECT)
        assert written == f"{anchor}|{ORIGIN_HOST}", written
    finally:
        keymap.unlink(missing_ok=True)
        assert assert_ok(viewer.request("keymap.reload")) == {"count": 0}


@pytest.mark.covers("session.page", "session.overlay.result", "session.overlay.close", "field:result.pageOutcome")
def test_a_page_row_made_from_the_window_lives_on_the_server(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    page = _page_file(origin, "window-board")
    made = assert_ok(ssh_bound_request(viewer, "session.page", anchor, html=str(page), window=opened))
    row, page_id = made["id"], made["pageID"]
    try:
        assert find_session(origin.tree(), row).get("content") == "page"
        wait_until(lambda: _loaded(viewer, opened, row, "window-board"), timeout=VIEW)
        # the server holds the page's outcome; the window shows only a view of it
        outcome = assert_ok(ssh_bound_request(viewer, "session.overlay.result", page=page_id))["pageOutcome"]
        assert outcome == {"pageID": page_id, "outcome": "pending"}, outcome
        assert_ok(ssh_bound_request(viewer, "session.overlay.close", row, window=opened))
        wait_until(lambda: row not in session_ids(origin.tree()), timeout=CONNECT)
        wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)
        row = None
    finally:
        if row is not None and row in session_ids(origin.tree()):
            assert_ok(origin.request("session.close", row))


def _views(viewer, window, row):
    """The pages the window's row `row` shows; empty while it shows none or is not shown."""
    tree = _tree(viewer, window)
    if row not in session_ids(tree):
        return []
    return find_session(tree, row).get("htmlOverlays") or []


def _replica_view(viewer, window, row):
    """The window's row `row` shows one view of its server's page that did not fail; a refusal shows as a failed view
    that is not a replica, and the row claims again after it."""
    views = _views(viewer, window, row)
    assert len(views) == 1, views
    assert views[0].get("replica") is True and views[0].get("state") != "failed", views
    return views


@pytest.mark.parametrize("maker", ["server", "window"])
@pytest.mark.covers("session.page", "session.overlay.result", "session.overlay.close", "field:result.pageOutcome")
def test_a_page_row_shows_a_view_of_the_servers_page_whoever_made_it(remote_origin, remote_viewer, window, maker):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    page = str(_page_file(origin, f"viewed-{maker}"))
    made = assert_ok(
        origin.request("session.page", anchor, html=page)
        if maker == "server"
        else ssh_bound_request(viewer, "session.page", anchor, html=page, window=opened)
    )
    row, page_id = made["id"], made["pageID"]
    try:
        node = find_session(origin.tree(), row)
        assert node.get("content") == "page" and "parent" not in node, node
        # the claim hands the row a view of the server's page
        wait_until(lambda: _replica_view(viewer, opened, row), timeout=VIEW)
        assert find_session(_tree(viewer, opened), row).get("content") == "page"
        # the server holds the page's outcome, and a close in the window closes the page there
        outcome = assert_ok(origin.request("session.overlay.result", page=page_id))["pageOutcome"]
        assert outcome == {"pageID": page_id, "outcome": "pending"}, outcome
        assert_ok(ssh_bound_request(viewer, "session.overlay.close", row, window=opened))
        wait_until(lambda: row not in session_ids(origin.tree()), timeout=CONNECT)
        wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)
        row = None
    finally:
        if row is not None and row in session_ids(origin.tree()):
            assert_ok(origin.request("session.close", row))


def _stream_state(viewer, window, row):
    """The state of the presentation stream of the window's row `row`."""
    return (find_session(_tree(viewer, window), row).get("presentation") or {}).get("state")


@pytest.mark.covers("session.page", "field:tree.session.presentation")
def test_a_page_rows_presentation_stream_stays_up(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    row = assert_ok(origin.request("session.page", anchor, html=str(_page_file(origin, "streamed-board"))))["id"]
    try:
        wait_until(lambda: _loaded(viewer, opened, row, "streamed-board"), timeout=VIEW)
        # a refused stream is retried with a new ssh channel each time, for as long as the row lives
        wait_until(lambda: _stream_state(viewer, opened, row) == "connected", timeout=CONNECT)
        pages = find_session(_tree(viewer, opened), row).get("htmlOverlays") or []
        assert [page.get("title") for page in pages] == ["streamed-board"], pages
    finally:
        assert_ok(origin.request("session.close", row))
    wait_until(lambda: row not in session_ids(_tree(viewer, opened)), timeout=CONNECT)


# More page rows than one ssh connection carries (the pool's 8 channels, under stock sshd's MaxSessions 10).
MANY_ROWS = 9
# A command the window sends its server answers well inside the window's 30 s wait for an unanswered one.
ANSWER = 10.0


@POSIX_ORIGIN
@pytest.mark.covers("session.page", "session.companion.page", "session.overlay.close")
def test_the_windows_commands_work_beside_many_page_rows(remote_origin, remote_viewer, window):
    origin, viewer = Ctl(remote_origin.instance), remote_viewer
    opened, anchor = window
    client = viewer.instance.client(40)

    def answered(cmd, *target, **args):
        started = time.monotonic()
        result = assert_ok(client.request(cmd, *target, window=opened, **args))
        took = time.monotonic() - started
        assert took < ANSWER, (cmd, took)
        return result

    rows = []
    try:
        for index in range(MANY_ROWS):
            name = f"many-{index}"
            made = answered("session.companion.page", anchor, html=str(_page_file(origin, name)))
            rows.append(made["id"])
            wait_until(lambda: _loaded(viewer, opened, made["id"], name), timeout=VIEW)
        for row in rows:
            wait_until(lambda: _stream_state(viewer, opened, row) == "connected", timeout=CONNECT)
        last = answered("session.page", anchor, html=str(_page_file(origin, "many-last")))["id"]
        rows.append(last)
        wait_until(lambda: _loaded(viewer, opened, last, "many-last"), timeout=VIEW)
        answered("session.overlay.close", last)
        wait_until(lambda: last not in session_ids(origin.tree()), timeout=CONNECT)
    finally:
        for row in rows:
            if row in session_ids(origin.tree()):
                assert_ok(origin.request("session.close", row))
    wait_until(lambda: not set(rows) & set(session_ids(_tree(viewer, opened))), timeout=CONNECT)
