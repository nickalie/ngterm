"""Attaching the sessions of a real agterm origin (`agterm-peer`, a Rust-only extension): upstream's own `agterm-server`
release at the catalog's upstream tag, with its `agtermctl` and zmx, behind the harness's sshd
(`agterm_conformance.agterm_server`). test_agterm_peer.py reads what the viewer sends to a stand-in. Here each test
reads what a user sees at the two ends, so a wrong idea of agterm that the stand-in shares with the build shows.

The stand-in keeps what this origin cannot do: the Mac app (its restore mode, its desktop windows, its bundle's zmx
path), releases before the catalog's, and faults on request (a daemon gone between the listing and the attach, a
presenter role another viewer holds).

The typed lines are shell-neutral, as the server's panes run the account's login shell."""

import re
import shlex
from http.server import BaseHTTPRequestHandler
from urllib.parse import urlsplit

import pytest
from agterm_conformance.agterm_server import AgtermServer
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session, session_ids, sessions
from agterm_conformance.plugin import Cli, Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import SSH_BOUND_REPLY, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires(
        "agterm-peer",
        reason="attaching an upstream agterm is the Rust build's extension; agterm attaches only agterm",
    ),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
]

# A change that goes over ssh, with room for a loaded host.
OVER_SSH = 60.0
MISSING = "the agent chat view and Kitty clipboard paste are not available"
UNKNOWN = "AAAAAAAA-0000-0000-0000-000000000000"


@pytest.fixture(scope="module")
def server(tmp_path_factory):
    server = AgtermServer(tmp_path_factory.mktemp("agterm-server"))
    try:
        yield server.start()
    finally:
        server.stop()


@pytest.fixture(scope="module")
def origin(server):
    return Ctl(server.instance)


@pytest.fixture(scope="module")
def pinned(server):
    return f"agterm:{server.host}"


@pytest.fixture(scope="module")
def viewer(adapter, server, request):
    instance = adapter.launch(path_prefix=server.viewer_path, **launch_options(request))
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.fixture
def vcli(adapter, viewer):
    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    return lambda *args: cli(*args, timeout=SSH_BOUND_REPLY)


@pytest.fixture(autouse=True)
def tidy(viewer, origin):
    """Closes the rows a test attached, then the sessions it left on the server."""
    before = set(session_ids(viewer.tree()))
    yield
    for ctl, kept in ((viewer, before), (origin, set())):
        for sid in session_ids(ctl.tree()):
            if sid not in kept and sid in session_ids(ctl.tree()):
                assert_ok(ctl.request("session.close", sid))


def _served(origin, name, **args):
    return assert_ok(origin.request("session.new", name=name, **args))["id"]


def _left(tree, local):
    return next(surface for surface in find_session(tree, local)["surfaces"] if surface["kind"] == "left")


def _wait_lead(viewer, local):
    def leads(tree):
        left = _left(tree, local)
        assert left.get("lead") == "leader" and "reconnect" not in left, left
        return True

    leads.__qualname__ = f"the pane of {local} reads leader"
    viewer.wait_tree(leads, timeout=OVER_SSH)


def _attach(viewer, host, sid):
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=host))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    _wait_lead(viewer, local)
    return local


def _wait_presenter(viewer, local):
    """The row draws what the server's session shows: until then the server has no viewer to hand an overlay to."""
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("mode") == "presenter", timeout=OVER_SSH
    )


def _type(ctl, sid, line):
    assert_ok(ctl.request("session.type", sid, text=f"{line}\n"))


# -- the listing


def test_live_tree_lists_the_servers_sessions_with_or_without_a_pin(server, origin, pinned, vcli):
    build, notes = _served(origin, "build"), _served(origin, "notes")
    assert_ok(origin.request("session.context", notes, mode="set", text="writing"))
    home = server.instance.home
    for host in (server.host, pinned):
        text = vcli("live", "tree", host)
        assert (text.returncode, text.stderr) == (0, ""), text
        header, *rows = text.stdout.splitlines()
        assert header == f"agterm on {host}: {MISSING}"
        assert any(f"/build  [{build}]  {home}" in row for row in rows), rows
        assert any(f"/notes  [{notes}]  {home}" in row and row.endswith("writing") for row in rows), rows

        remote = vcli("live", "tree", host, "--json").json()["result"]["remote"]
        assert (remote["host"], remote["endpoint"]["peer"], remote["headless"]) == (host, "agterm", True), remote
        assert {row["id"] for row in remote["sessions"]} == {build, notes}, remote


def test_a_server_with_no_sessions_lists_none(server, vcli):
    listed = vcli("live", "tree", server.host)
    assert (listed.returncode, listed.stderr) == (0, ""), listed
    assert listed.stdout == f"no attachable sessions on {server.host} (agterm)\n"


# -- attaching


def test_a_line_typed_at_either_end_runs_on_the_server_and_shows_at_both(origin, pinned, viewer):
    sid = _served(origin, "typed-both-ways")
    local = _attach(viewer, pinned, sid)
    row = find_session(viewer.tree(), local)
    assert (row["name"], row["remoteHost"], row["remoteSessionID"]) == ("typed-both-ways", pinned, sid)

    _type(viewer, local, "printf 'viewer-%s\\n' typed")
    origin.wait_text(sid, r"(?m)^viewer-typed$", timeout=OVER_SSH)
    viewer.wait_text(local, r"(?m)^viewer-typed$", timeout=OVER_SSH)

    _type(origin, sid, "printf 'origin-%s\\n' typed")
    viewer.wait_text(local, r"(?m)^origin-typed$", timeout=OVER_SSH)


def test_a_host_named_without_a_pin_attaches_through_agterm(server, origin, viewer):
    sid = _served(origin, "unpinned")
    local = _attach(viewer, server.host, sid)
    assert find_session(viewer.tree(), local)["remoteHost"] == server.host
    _type(viewer, local, "printf 'unpinned-%s\\n' typed")
    origin.wait_text(sid, r"(?m)^unpinned-typed$", timeout=OVER_SSH)


def test_a_split_session_attaches_with_each_pane_on_its_own_shell(origin, pinned, viewer):
    sid = _served(origin, "pair")
    assert_ok(origin.request("session.split", sid, mode="on"))
    local = _attach(viewer, pinned, sid)
    viewer.wait_mounted(local, "right", timeout=OVER_SSH)
    for pane in ("left", "right"):
        assert_ok(viewer.request("session.type", local, text=f"printf '%s-pane\\n' {pane}\n", pane=pane))
        origin.wait_text(sid, rf"(?m)^{pane}-pane$", timeout=OVER_SSH, pane=pane)
        viewer.wait_text(local, rf"(?m)^{pane}-pane$", timeout=OVER_SSH, pane=pane)
    assert "right-pane" not in assert_ok(origin.request("session.text", sid, pane="left"))["text"]


def test_a_row_closed_here_leaves_the_server_session_running_and_attaches_again_with_its_output(
    origin, pinned, viewer
):
    sid = _served(origin, "detach-reattach")
    first = _attach(viewer, pinned, sid)
    _type(viewer, first, "printf 'before-%s\\n' detach")
    origin.wait_text(sid, r"(?m)^before-detach$", timeout=OVER_SSH)

    assert_ok(viewer.request("session.close", first))
    _type(origin, sid, "printf 'while-%s\\n' detached")
    origin.wait_text(sid, r"(?m)^while-detached$", timeout=OVER_SSH)

    again = _attach(viewer, pinned, sid)
    assert [row["id"] for row in sessions(viewer.tree()) if row.get("remoteSessionID") == sid] == [again]
    viewer.wait_text(again, r"(?m)^before-detach$", timeout=OVER_SSH)
    viewer.wait_text(again, r"(?m)^while-detached$", timeout=OVER_SSH)
    _type(viewer, again, "printf 'after-%s\\n' reattach")
    origin.wait_text(sid, r"(?m)^after-reattach$", timeout=OVER_SSH)


def test_a_severed_link_reconnects_to_the_same_shell_with_what_it_missed(server, origin, pinned, viewer):
    sid = _served(origin, "severed")
    local = _attach(viewer, pinned, sid)
    _type(viewer, local, "printf 'before-%s\\n' cut")
    viewer.wait_text(local, r"(?m)^before-cut$", timeout=OVER_SSH)

    with server.machine.unanswered():
        server.sever()
        viewer.wait_tree(lambda tree: "reconnect" in _left(tree, local), timeout=OVER_SSH)
        _type(origin, sid, "printf 'while-%s\\n' cut")
        origin.wait_text(sid, r"(?m)^while-cut$", timeout=OVER_SSH)
        assert_ok(origin.request("session.context", sid, mode="set", text="set while cut"))

    _wait_lead(viewer, local)
    viewer.wait_text(local, r"(?m)^while-cut$", timeout=OVER_SSH)
    viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "set while cut", timeout=OVER_SSH)
    _type(viewer, local, "printf 'after-%s\\n' cut")
    origin.wait_text(sid, r"(?m)^after-cut$", timeout=OVER_SSH)
    assert "before-cut" in assert_ok(origin.request("session.text", sid, all=True))["text"], "a new shell"


def test_a_restarted_server_keeps_the_attached_shell_and_mirrors_to_its_row_again(server, origin, pinned, viewer):
    sid = _served(origin, "upgraded")
    local = _attach(viewer, pinned, sid)
    server.stop_server()
    try:
        _type(viewer, local, "printf 'server-%s\\n' away")
        viewer.wait_text(local, r"(?m)^server-away$", timeout=OVER_SSH)
    finally:
        server.start_server()
    origin.wait_text(sid, r"(?m)^server-away$", timeout=OVER_SSH)
    assert_ok(origin.request("session.context", sid, mode="set", text="server is back"))
    viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "server is back", timeout=OVER_SSH)


def test_a_session_the_server_ends_closes_its_row_here(origin, pinned, viewer):
    sid = _served(origin, "ending")
    local = _attach(viewer, pinned, sid)
    _wait_presenter(viewer, local)
    assert_ok(origin.request("session.close", sid))
    viewer.wait_tree(lambda tree: local not in session_ids(tree), timeout=OVER_SSH)


# -- errors


def test_attach_refuses_a_session_the_server_does_not_have(origin, pinned, viewer):
    _served(origin, "other")
    before = session_ids(viewer.tree())
    refused = ssh_bound_request(viewer, "live.attach", UNKNOWN, host=pinned)
    assert not refused.ok and f"no attachable session {UNKNOWN} on {pinned}" in refused.error, refused.raw
    assert session_ids(viewer.tree()) == before


def test_a_host_whose_server_is_down_is_refused_with_agtermctls_reason(server, origin, pinned, viewer, vcli):
    sid = _served(origin, "unreachable")
    before = session_ids(viewer.tree())
    server.stop_server()
    try:
        own = server.ctl("zmx", "tree", "--json")
        assert own.returncode != 0 and own.stderr, own
        reason = own.stderr.strip().splitlines()[-1].removeprefix("error: ").removeprefix("Error: ")
        listed = vcli("live", "tree", pinned)
        assert listed.returncode == 1 and reason in listed.stderr, (listed, reason)
        refused = ssh_bound_request(viewer, "live.attach", sid, host=pinned)
        assert not refused.ok and reason in refused.error, (refused.raw, reason)
        assert session_ids(viewer.tree()) == before
    finally:
        server.start_server()


# -- what the session shows besides its terminal


def test_status_context_hud_and_notifications_set_on_the_server_show_on_the_row(origin, pinned, viewer):
    sid = _served(origin, "watched")
    assert_ok(origin.request("session.context", sid, mode="set", text="set before"))
    local = _attach(viewer, pinned, sid)

    def row(key):
        return lambda tree: find_session(tree, local).get(key)

    viewer.wait_tree(lambda tree: row("context")(tree) == "set before", timeout=OVER_SSH)
    assert_ok(origin.request("session.status", sid, status="blocked", shape="checkmark"))
    viewer.wait_tree(lambda tree: (row("status")(tree), row("statusShape")(tree)) == ("blocked", "checkmark"), OVER_SSH)
    assert_ok(origin.request("session.hud.open", sid, message="deploying"))
    viewer.wait_tree(lambda tree: (row("hud")(tree) or {}).get("message") == "deploying", timeout=OVER_SSH)
    assert_ok(origin.request("session.hud.close", sid))
    viewer.wait_tree(lambda tree: not row("hud")(tree), timeout=OVER_SSH)

    baseline = viewer.events_baseline()
    assert_ok(origin.request("notify", sid, title="Build", body="done on the server"))
    viewer.wait_event(baseline, "notify", lambda event: "done on the server" in str(event), timeout=OVER_SSH)


@pytest.mark.since("0.47.0")
def test_a_name_given_or_cleared_at_either_end_shows_at_both(origin, pinned, viewer):
    sid = assert_ok(origin.request("session.new"))["id"]
    automatic = find_session(origin.tree(), sid)["name"]
    local = _attach(viewer, pinned, sid)
    _wait_presenter(viewer, local)

    def shown(name):
        viewer.wait_tree(lambda tree: find_session(tree, local)["name"] == name, timeout=OVER_SSH)
        assert find_session(origin.tree(), sid)["name"] == name

    shown(automatic)
    for end, row in ((origin, sid), (viewer, local)):
        for name, expected in (("given", "given"), ("", automatic)):
            assert_ok(ssh_bound_request(end, "session.rename", row, name=name))
            shown(expected)


test_a_name_given_or_cleared_at_either_end_shows_at_both_below_the_level = ported_ahead(
    test_a_name_given_or_cleared_at_either_end_shows_at_both
)


def test_a_program_overlay_opened_on_the_server_runs_there_and_shows_here(server, origin, pinned, viewer):
    sid = _served(origin, "overlaid")
    local = _attach(viewer, pinned, sid)
    _wait_presenter(viewer, local)
    ran = server.instance.home / "overlay-ran"
    command = f"printf %s \"$AGTERM_SESSION_ID\" > '{ran}'; printf 'overlay-%s\\n' shown; read -r answer"
    assert_ok(origin.request("session.overlay.open", sid, command=f"/bin/sh -c {shlex.quote(command)}"))
    viewer.wait_response(
        "session.overlay.text", local, lambda reply: "overlay-shown" in assert_ok(reply)["text"], timeout=OVER_SSH
    )
    assert ran.read_text() == sid, "the program ran on the server, in its session"
    assert_ok(origin.request("session.overlay.close", sid))
    viewer.wait_tree(lambda tree: not find_session(tree, local).get("overlay"), timeout=OVER_SSH)


PAGE_TITLE = "Server Board"


class _Board(BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"<!doctype html><title>{PAGE_TITLE}</title><p>on the server's loopback</p>".encode()
        self.send_response(200 if self.path == "/board" else 404)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def _wait_page(viewer, find, title):
    def loaded(tree):
        pages = find(tree).get("htmlOverlays", [])
        assert [(page["state"], page.get("title")) for page in pages] == [("loaded", title)], pages
        return True

    loaded.__qualname__ = f"the page {title!r} loaded"
    (page,) = find(viewer.wait_tree(loaded, timeout=OVER_SSH))["htmlOverlays"]
    return page


def test_a_page_on_the_servers_loopback_loads_here_through_a_forward(origin, pinned, viewer):
    sid = _served(origin, "site")
    local = _attach(viewer, pinned, sid)
    _wait_presenter(viewer, local)
    with serve(_Board) as board:
        assert_ok(origin.request("session.overlay.open", sid, url=f"http://127.0.0.1:{board.server_port}/board"))
        page = _wait_page(viewer, lambda tree: find_session(tree, local), PAGE_TITLE)
        shown = urlsplit(page["url"])
        assert (shown.hostname, shown.path) == ("127.0.0.1", "/board"), page
        assert shown.port != board.server_port, "the page came past the forward"


def test_companions_made_on_the_server_attach_under_the_row(server, origin, pinned, viewer):
    sid = _served(origin, "parent")
    local = _attach(viewer, pinned, sid)
    _wait_presenter(viewer, local)

    def follower(remote):
        def find(tree):
            row = next((row for row in sessions(tree) if row.get("remoteSessionID") == remote), None)
            assert row is not None and row.get("parent") == local, row
            return row

        return find

    shell = assert_ok(origin.request("session.companion.new", sid, noSelect=True))["id"]
    row = follower(shell)(viewer.wait_tree(follower(shell), timeout=OVER_SSH))
    viewer.wait_mounted(row["id"], "left", timeout=OVER_SSH)
    _wait_lead(viewer, row["id"])
    _type(viewer, row["id"], "printf 'companion-%s\\n' typed")
    origin.wait_text(shell, r"(?m)^companion-typed$", timeout=OVER_SSH)

    file = server.instance.home / "notes.html"
    file.write_text("<!doctype html><title>Server Notes</title><p>a file on the server</p>\n")
    page = assert_ok(origin.request("session.companion.page", sid, html=str(file)))["id"]
    viewer.wait_tree(follower(page), timeout=OVER_SSH)
    _wait_page(viewer, follower(page), "Server Notes")


# A page as people write it for agterm: `window.agterm` is the bridge, the theme is in `--agterm-*`, and ngterm's names
# are not there.
SUBMITS = """<!doctype html><title>Asks</title><script>
addEventListener("load", () => {
  const style = getComputedStyle(document.documentElement);
  const [agterm_, ngterm_] = ["agterm", "ngterm"].map((app) => style.getPropertyValue(`--${app}-background`).trim());
  const value = `ngterm: ${typeof window.ngterm} "${ngterm_}", background: ${agterm_}`;
  agterm.request("session.overlay.submit", {args: {value}});
});
</script>"""
SUBMITTED = re.compile(r'ngterm: undefined "", background: #[0-9a-fA-F]{6}')


def _submits(server, name):
    file = server.instance.home / f"{name}.html"
    file.write_text(SUBMITS)
    return str(file)


def _wait_submitted(origin, page):
    reply = origin.wait_response(
        "session.overlay.result", None,
        lambda reply: assert_ok(reply)["pageOutcome"]["outcome"] != "pending", timeout=OVER_SSH, page=page,
    )
    outcome = assert_ok(reply)["pageOutcome"]
    assert outcome["outcome"] == "submitted" and SUBMITTED.fullmatch(outcome["value"]), outcome


@pytest.mark.covers("session.overlay.submit", "field:result.pageOutcome")
@pytest.mark.parametrize("opened", ["session.overlay.open", "session.companion.page"])
def test_a_script_page_of_an_attached_row_submits_through_agterms_bridge(server, origin, pinned, viewer, opened):
    sid = _served(origin, "asks")
    _wait_presenter(viewer, _attach(viewer, pinned, sid))
    page = assert_ok(origin.request(opened, sid, html=_submits(server, "attached"), javascript=True))["pageID"]
    _wait_submitted(origin, page)


# -- making a session there, and a window onto the server


def test_new_remote_session_runs_its_command_on_the_server_once_attached(origin, pinned, viewer, vcli):
    made = vcli("session", "new", "--remote", pinned, "--command", "printf 'command-%s\\n' ran; exec cat")
    assert (made.returncode, made.stderr) == (0, ""), made
    local = made.stdout.strip()
    (sid,) = session_ids(origin.tree())
    assert find_session(viewer.tree(), local)["remoteSessionID"] == sid
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    viewer.wait_text(local, r"(?m)^command-ran$", timeout=OVER_SSH)
    _wait_lead(viewer, local)
    _type(viewer, local, "to-the-command")
    origin.wait_text(sid, r"(?m)^to-the-command$", timeout=OVER_SSH)


@pytest.fixture
def window(pinned, viewer):
    opened = assert_ok(ssh_bound_request(viewer, "window.remote.open", host=pinned))["id"]
    try:
        yield opened
    finally:
        assert_ok(viewer.request("window.close", opened))


def test_a_remote_window_mirrors_the_server_and_changes_it(origin, viewer, window):
    def state():
        (node,) = [node for node in assert_ok(viewer.request("window.list"))["windows"] if node["id"] == window]
        return node["remote"]["state"]

    def tree():
        return assert_ok(viewer.request("tree", window=window))

    def named(sid, name):
        return lambda: sid in session_ids(tree()) and find_session(tree(), sid)["name"] == name

    wait_until(lambda: state() == "connected", timeout=OVER_SSH)
    sid = _served(origin, "made-there")
    wait_until(named(sid, "made-there"), timeout=OVER_SSH)

    assert_ok(ssh_bound_request(viewer, "session.rename", sid, name="renamed-here", window=window))
    assert find_session(origin.tree(), sid)["name"] == "renamed-here"
    wait_until(named(sid, "renamed-here"), timeout=OVER_SSH)
    assert_ok(origin.request("session.rename", sid, name="renamed-there"))
    wait_until(named(sid, "renamed-there"), timeout=OVER_SSH)

    assert_ok(ssh_bound_request(viewer, "session.close", sid, window=window))
    wait_until(lambda: sid not in session_ids(origin.tree()), timeout=OVER_SSH)
    wait_until(lambda: sid not in session_ids(tree()), timeout=OVER_SSH)


def test_a_page_made_from_a_remote_window_loads_there_and_the_server_keeps_its_outcome(server, origin, viewer, window):
    def pages(row):
        tree = assert_ok(viewer.request("tree", window=window))
        shown = find_session(tree, row).get("htmlOverlays", []) if row in session_ids(tree) else []
        return [(page["state"], page.get("title")) for page in shown]

    def outcome(page):
        return assert_ok(ssh_bound_request(viewer, "session.overlay.result", page=page))["pageOutcome"]

    sid = _served(origin, "site")
    wait_until(lambda: sid in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=OVER_SSH)
    file = server.instance.home / "window.html"
    file.write_text("<!doctype html><title>Made Here</title><p>a file on the server</p>\n")
    made = assert_ok(ssh_bound_request(viewer, "session.page", sid, html=str(file), window=window))
    row, page = made["id"], made["pageID"]
    wait_until(lambda: pages(row) == [("loaded", "Made Here")], timeout=OVER_SSH)
    assert find_session(origin.tree(), row)["content"] == "page"
    assert outcome(page) == {"pageID": page, "outcome": "pending"}

    assert_ok(ssh_bound_request(viewer, "session.overlay.close", row, window=window))
    wait_until(lambda: row not in session_ids(origin.tree()), timeout=OVER_SSH)
    assert outcome(page) == {"pageID": page, "outcome": "dismissed"}


@pytest.mark.covers("session.overlay.submit", "field:result.pageOutcome")
def test_a_script_page_in_a_remote_window_submits_through_agterms_bridge(server, origin, viewer, window):
    sid = _served(origin, "asks")
    wait_until(lambda: sid in session_ids(assert_ok(viewer.request("tree", window=window))), timeout=OVER_SSH)
    page = assert_ok(origin.request("session.page", sid, html=_submits(server, "window"), javascript=True))["pageID"]
    _wait_submitted(origin, page)
